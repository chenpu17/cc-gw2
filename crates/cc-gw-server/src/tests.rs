use super::*;
use axum::extract::{Json as AxumJson, Query};
use axum::http::{HeaderName, HeaderValue};
use axum::routing::get;
use futures_util::StreamExt;
use std::collections::BTreeMap;
use std::fs as stdfs;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::task::JoinHandle;
use tokio::time::{Duration, sleep};

#[test]
fn payload_storage_resolution_honors_new_defaults_legacy_configs_and_alias() {
    // New installs persist explicit false values.
    let config = GatewayConfig::default();
    assert!(!request_payload_storage_enabled(&config));
    assert!(!response_payload_storage_enabled(&config));

    // Legacy configs written before the fields existed deserialize to None
    // and must keep the historical capture-on behavior.
    let legacy: GatewayConfig = serde_json::from_value(json!({ "providers": [] }))
        .expect("legacy config without payload fields");
    assert!(request_payload_storage_enabled(&legacy));
    assert!(response_payload_storage_enabled(&legacy));

    // Explicit false/true values are honored independently.
    let explicit = GatewayConfig {
        store_request_payloads: Some(false),
        store_response_payloads: Some(true),
        ..GatewayConfig::default()
    };
    assert!(!request_payload_storage_enabled(&explicit));
    assert!(response_payload_storage_enabled(&explicit));

    // The legacy `storePayloads` alias still controls both directions when the
    // per-direction flags are absent.
    let alias: GatewayConfig = serde_json::from_value(json!({
        "providers": [],
        "storePayloads": true
    }))
    .expect("legacy alias config");
    assert!(request_payload_storage_enabled(&alias));
    assert!(response_payload_storage_enabled(&alias));

    let alias_off: GatewayConfig = serde_json::from_value(json!({
        "providers": [],
        "storePayloads": false
    }))
    .expect("legacy alias config");
    assert!(!request_payload_storage_enabled(&alias_off));
    assert!(!response_payload_storage_enabled(&alias_off));
}

#[test]
fn extract_session_id_prefers_session_fields_over_user_fields() {
    let payload = json!({
        "metadata": {
            "user_id": "user-fallback",
            "session_id": "session-from-metadata",
            "conversation_id": "conversation-fallback"
        },
        "session_id": "session-from-body",
        "user": "user-from-body"
    });

    assert_eq!(
        extract_session_id(&payload),
        Some("session-from-metadata".to_string())
    );

    let payload_without_user_id = json!({
        "metadata": {
            "session_id": "session-from-metadata",
            "conversation_id": "conversation-fallback"
        },
        "session_id": "session-from-body",
        "user": "user-from-body"
    });

    assert_eq!(
        extract_session_id(&payload_without_user_id),
        Some("session-from-metadata".to_string())
    );

    let payload_with_body_session = json!({
        "session_id": "session-from-body",
        "user": "user-from-body"
    });

    assert_eq!(
        extract_session_id(&payload_with_body_session),
        Some("session-from-body".to_string())
    );

    let payload_with_only_user = json!({
        "metadata": {
            "user_id": "user-fallback"
        },
        "user": "user-from-body"
    });

    assert_eq!(
        extract_session_id(&payload_with_only_user),
        Some("user-fallback".to_string())
    );
}

#[test]
fn normalize_path_trims_trailing_slashes_except_root() {
    assert_eq!(normalize_path("test/"), "/test");
    assert_eq!(normalize_path("/test/"), "/test");
    assert_eq!(normalize_path("/"), "/");
}

#[test]
fn extract_request_session_id_uses_stable_headers_before_user_fallbacks() {
    let payload_with_user_only = json!({
        "metadata": {
            "user_id": "user-fallback"
        }
    });
    let mut headers = HeaderMap::new();
    headers.insert(
        HeaderName::from_static("x-opencode-session-id"),
        HeaderValue::from_static("opencode-session"),
    );
    headers.insert(
        HeaderName::from_static("x-request-id"),
        HeaderValue::from_static("single-request-id"),
    );

    assert_eq!(
        extract_request_session_id(&payload_with_user_only, &headers),
        Some("opencode-session".to_string())
    );

    let payload_with_body_session = json!({
        "metadata": {
            "session_id": "body-session"
        },
        "user": "user-fallback"
    });

    assert_eq!(
        extract_request_session_id(&payload_with_body_session, &headers),
        Some("body-session".to_string())
    );
}

#[test]
fn extract_request_session_id_supports_provider_conversation_fields() {
    let headers = HeaderMap::new();

    let openai_responses_payload = json!({
        "conversation": "conv_openai_123",
        "input": "hello",
        "prompt_cache_key": "cache-bucket"
    });
    assert_eq!(
        extract_request_session_id(&openai_responses_payload, &headers),
        Some("conv_openai_123".to_string())
    );

    let openai_responses_object_payload = json!({
        "conversation": {
            "id": "conv_openai_object_123"
        },
        "input": "hello"
    });
    assert_eq!(
        extract_request_session_id(&openai_responses_object_payload, &headers),
        Some("conv_openai_object_123".to_string())
    );

    let anthropic_container_payload = json!({
        "container": "container_anthropic_123",
        "messages": [{ "role": "user", "content": "hello" }]
    });
    assert_eq!(
        extract_request_session_id(&anthropic_container_payload, &headers),
        Some("container_anthropic_123".to_string())
    );

    let cache_only_payload = json!({
        "prompt_cache_key": "cache-bucket",
        "messages": [{ "role": "user", "content": "hello" }]
    });
    assert_eq!(
        extract_request_session_id(&cache_only_payload, &headers),
        None
    );
}

#[test]
fn extract_header_session_id_supports_cc_gw_standard_header() {
    let payload = json!({});
    let mut headers = HeaderMap::new();
    headers.insert(
        HeaderName::from_static("x-cc-gw-session-id"),
        HeaderValue::from_static("gateway-session"),
    );

    assert_eq!(
        extract_request_session_id(&payload, &headers),
        Some("gateway-session".to_string())
    );
}

#[test]
fn extract_header_session_id_supports_bare_codex_session_header() {
    // Codex CLI sends a bare `session_id` header (no x- prefix).
    let payload = json!({});
    let mut headers = HeaderMap::new();
    headers.insert(
        HeaderName::from_static("session_id"),
        HeaderValue::from_static("0197b32e-codex-live-session"),
    );

    assert_eq!(
        extract_request_session_id(&payload, &headers),
        Some("0197b32e-codex-live-session".to_string())
    );
}

#[test]
fn claude_code_user_id_embeds_session_suffix() {
    let headers = HeaderMap::new();
    // Claude Code metadata.user_id = "user_<hash>_session_<uuid>": the
    // session suffix must be extracted so sessions of one user stay distinct.
    let payload = json!({
        "metadata": {
            "user_id": "user_a1b2c3_session_11111111-2222-3333-4444-555555555555"
        }
    });
    assert_eq!(
        extract_request_session_id(&payload, &headers),
        Some("11111111-2222-3333-4444-555555555555".to_string())
    );

    // Two sessions of the same user resolve to different session ids.
    let other = json!({
        "metadata": {
            "user_id": "user_a1b2c3_session_99999999-8888-7777-6666-555555555555"
        }
    });
    assert_eq!(
        extract_request_session_id(&other, &headers),
        Some("99999999-8888-7777-6666-555555555555".to_string())
    );

    // Non Claude Code user ids keep the raw value as before.
    let plain = json!({ "metadata": { "user_id": "plain-user" } });
    assert_eq!(
        extract_request_session_id(&plain, &headers),
        Some("plain-user".to_string())
    );
}

#[test]
fn infer_client_kind_sniffs_common_agent_user_agents() {
    let headers = HeaderMap::new();
    for (user_agent, expected) in [
        ("GeminiCLI/0.8.1 (Mac OS X; arm64)", "gemini-cli"),
        ("cline/3.4.5 (VS Code)", "cline"),
        ("RooCode/2.1.0", "roo-code"),
        ("cursor/0.48.0", "cursor"),
        ("crush/0.6.0 (darwin)", "crush"),
        ("aider/0.74.2", "aider"),
        ("KiloCode/1.9.0", "kilo-code"),
        ("factory-droid/1.2.3", "droid"),
        ("GitHub Copilot/1.0", "copilot"),
    ] {
        assert_eq!(
            infer_client_kind(
                &headers,
                Some(user_agent),
                ProviderProtocol::OpenAiChatCompletions
            ),
            expected,
            "user agent {user_agent} must classify as {expected}"
        );
    }

    // Unknown UA falls back to the protocol-derived kind.
    assert_eq!(
        infer_client_kind(
            &headers,
            Some("curl/8.4.0"),
            ProviderProtocol::AnthropicMessages
        ),
        "anthropic-compatible"
    );
    assert_eq!(
        infer_client_kind(
            &headers,
            Some("curl/8.4.0"),
            ProviderProtocol::OpenAiChatCompletions
        ),
        "openai-compatible"
    );
}

#[test]
fn infer_client_kind_reads_codex_originator_header() {
    let mut headers = HeaderMap::new();
    headers.insert(
        HeaderName::from_static("originator"),
        HeaderValue::from_static("codex_cli_rs"),
    );
    assert_eq!(
        infer_client_kind(&headers, None, ProviderProtocol::OpenAiResponses),
        "codex"
    );
}

#[test]
fn infer_client_kind_prefers_known_cli_markers() {
    let mut claude_headers = HeaderMap::new();
    claude_headers.insert(
        HeaderName::from_static("x-app"),
        HeaderValue::from_static("claude-code"),
    );
    assert_eq!(
        infer_client_kind(
            &claude_headers,
            Some("claude-cli/1.0.0"),
            ProviderProtocol::AnthropicMessages
        ),
        "claude-code"
    );

    let mut codex_headers = HeaderMap::new();
    codex_headers.insert(
        HeaderName::from_static("x-codex-session-id"),
        HeaderValue::from_static("codex-session"),
    );
    assert_eq!(
        infer_client_kind(
            &codex_headers,
            Some("OpenAI Codex CLI"),
            ProviderProtocol::OpenAiResponses
        ),
        "codex"
    );

    let mut opencode_headers = HeaderMap::new();
    opencode_headers.insert(
        HeaderName::from_static("x-opencode-session-id"),
        HeaderValue::from_static("opencode-session"),
    );
    assert_eq!(
        infer_client_kind(
            &opencode_headers,
            Some("opencode/0.1.0"),
            ProviderProtocol::OpenAiChatCompletions
        ),
        "opencode"
    );
}

fn test_paths(label: &str) -> GatewayPaths {
    let root = std::env::temp_dir().join(format!(
        "cc-gw2-tests-{label}-{}",
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
    ));
    let data_dir = root.join("data");
    let log_dir = root.join("logs");
    stdfs::create_dir_all(&data_dir).expect("create data dir");
    stdfs::create_dir_all(&log_dir).expect("create log dir");
    GatewayPaths {
        home_dir: root.clone(),
        config_path: root.join("config.json"),
        data_dir: data_dir.clone(),
        db_path: data_dir.join("gateway.db"),
        log_dir,
    }
}

fn build_test_state(
    config: GatewayConfig,
    paths: GatewayPaths,
    ui_root: Option<PathBuf>,
) -> AppState {
    let upgrade = UpgradeContext::disabled(&paths.home_dir, &paths.log_dir);
    let blocking = crate::blocking::BlockingWork::new();
    let telemetry = crate::blocking::TelemetryWriter::new(blocking.clone());
    AppState {
        config: Arc::new(RwLock::new(ConfigState {
            config,
            revision: 1,
        })),
        config_write_lock: Arc::new(Mutex::new(())),
        paths: Arc::new(paths),
        reasoning_signature_key: Arc::new([7_u8; 32]),
        ui_root: ui_root.map(Arc::new),
        openai_compatibility_modes: Arc::new(Mutex::new(HashMap::new())),
        active_requests: Arc::new(AtomicU64::new(0)),
        active_client_addresses: Arc::new(Mutex::new(HashMap::new())),
        active_client_sessions: Arc::new(Mutex::new(HashMap::new())),
        active_requests_by_endpoint: Arc::new(Mutex::new(HashMap::new())),
        active_client_addresses_by_endpoint: Arc::new(Mutex::new(HashMap::new())),
        active_client_sessions_by_endpoint: Arc::new(Mutex::new(HashMap::new())),
        active_requests_by_api_key: Arc::new(Mutex::new(HashMap::new())),
        active_requests_by_client_kind: Arc::new(Mutex::new(BTreeMap::new())),
        active_requests_by_client_kind_by_endpoint: Arc::new(Mutex::new(HashMap::new())),
        provider_balances: Arc::new(Mutex::new(HashMap::new())),
        network_ingress_bytes: Arc::new(AtomicU64::new(0)),
        network_egress_bytes: Arc::new(AtomicU64::new(0)),
        network_ingress_bytes_by_endpoint: Arc::new(Mutex::new(HashMap::new())),
        network_egress_bytes_by_endpoint: Arc::new(Mutex::new(HashMap::new())),
        runtime_metrics: Arc::new(Mutex::new(RuntimeMetricsSampler::new())),
        provider_rate_limiter: Arc::new(ProviderRateLimiter::new()),
        backend_health: Arc::new(BackendHealthRegistry::new()),
        http_client: reqwest::Client::builder().build().expect("client"),
        version_check_registry_base_url: "https://registry.npmjs.org".to_string(),
        version_check_package_name: "@chenpu17/cc-gw".to_string(),
        sessions: auth::SessionStore::default(),
        login_limiter: auth::LoginAttemptLimiter::new(),
        login_verify_permits: Arc::new(tokio::sync::Semaphore::new(LOGIN_VERIFY_CONCURRENCY)),
        event_bus: tokio::sync::broadcast::channel(256).0,
        upgrade: Arc::new(upgrade),
        server_started_at_ms: 0,
        upgrade_instance_token: "test-instance".to_string(),
        draining: Arc::new(AtomicBool::new(false)),
        upgrade_start_lock: Arc::new(tokio::sync::Mutex::new(())),
        shutdown_tx: tokio::sync::watch::channel(false).0,
        blocking,
        telemetry,
        maintenance_lock: Arc::new(tokio::sync::Mutex::new(())),
    }
}

async fn spawn_router(app: Router) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind listener");
    let addr = listener.local_addr().expect("listener addr");
    let handle = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .expect("serve router");
    });
    (addr, handle)
}

async fn spawn_bad_chunked_anthropic_upstream_after_terminal() -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind bad chunked listener");
    let addr = listener.local_addr().expect("bad chunked listener addr");
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept bad chunked request");
        let mut request_buf = [0_u8; 4096];
        let _ = socket.read(&mut request_buf).await;
        let stream_payload = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_stream\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-test\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":0,\"output_tokens\":0}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"input_tokens\":11,\"output_tokens\":2,\"cache_read_input_tokens\":1}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        let response_head = concat!(
            "HTTP/1.1 200 OK\r\n",
            "content-type: text/event-stream\r\n",
            "transfer-encoding: chunked\r\n",
            "connection: close\r\n",
            "\r\n"
        );
        let response = format!(
            "{response_head}{:x}\r\n{stream_payload}\r\nnot-a-chunk-size\r\n",
            stream_payload.len()
        );
        socket
            .write_all(response.as_bytes())
            .await
            .expect("write bad chunked response");
        let _ = socket.shutdown().await;
    });
    (addr, handle)
}

async fn spawn_anthropic_upstream_without_usage() -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind no-usage listener");
    let addr = listener.local_addr().expect("no-usage listener addr");
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept no-usage request");
        let mut request_buf = [0_u8; 4096];
        let _ = socket.read(&mut request_buf).await;
        // A well-formed Anthropic SSE stream that never carries any usage
        // object — the case the NULL-token persistence must distinguish
        // from "upstream reported zero tokens".
        let stream_payload = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_no_usage\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-test\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        let response_head = concat!(
            "HTTP/1.1 200 OK\r\n",
            "content-type: text/event-stream\r\n",
            "transfer-encoding: chunked\r\n",
            "connection: close\r\n",
            "\r\n"
        );
        let response = format!(
            "{response_head}{:x}\r\n{stream_payload}\r\n0\r\n\r\n",
            stream_payload.len()
        );
        socket
            .write_all(response.as_bytes())
            .await
            .expect("write no-usage response");
        let _ = socket.shutdown().await;
    });
    (addr, handle)
}

async fn mock_openai_test(
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    match query.get("mode").map(String::as_str) {
        Some("text") => (StatusCode::OK, "plain text ok").into_response(),
        Some("cred") => (
            StatusCode::FORBIDDEN,
            "this key is only authorized for use with Claude Code",
        )
            .into_response(),
        _ => Json(json!({
            "choices": [{
                "message": {
                    "content": format!(
                        "query={}; ua={}",
                        query.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&"),
                        header_value(&headers, "x-test-header").unwrap_or_default()
                    )
                }
            }]
        }))
        .into_response(),
    }
}

async fn mock_openai_responses_test() -> Response {
    Json(json!({
        "id": "resp_test",
        "object": "response",
        "status": "completed",
        "output_text": "responses diagnostic ok",
        "output": [{
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "output_text", "text": "responses diagnostic ok" }]
        }]
    }))
    .into_response()
}

async fn mock_anthropic_test(Query(query): Query<HashMap<String, String>>) -> Response {
    match query.get("mode").map(String::as_str) {
        Some("badjson") => (StatusCode::OK, "not-json").into_response(),
        _ => Json(json!({
            "content": [{
                "type": "text",
                "text": format!(
                    "anthropic query={}",
                    query.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&")
                )
            }]
        }))
        .into_response(),
    }
}

async fn mock_anthropic_stream() -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(
            "event: message_start\n\
             data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_stream\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-test\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":0,\"output_tokens\":0}}}\n\n\
             event: content_block_start\n\
             data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
             event: content_block_delta\n\
             data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n\
             event: message_delta\n\
             data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"input_tokens\":11,\"output_tokens\":2,\"cache_read_input_tokens\":1}}\n\n\
             event: message_stop\n\
             data: {\"type\":\"message_stop\"}\n\n",
        ))
        .expect("build anthropic stream response")
}

async fn mock_anthropic_slow_stream() -> Response {
    let stream = stream! {
        yield Ok::<Bytes, std::convert::Infallible>(Bytes::from(
            "event: message_start\n\
             data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_stream\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-test\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":0,\"output_tokens\":0}}}\n\n\
             event: content_block_start\n\
             data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        ));
        sleep(Duration::from_millis(200)).await;
        yield Ok::<Bytes, std::convert::Infallible>(Bytes::from(
            "event: content_block_delta\n\
             data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
        ));
        sleep(Duration::from_millis(400)).await;
        yield Ok::<Bytes, std::convert::Infallible>(Bytes::from(
            "event: message_delta\n\
             data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"input_tokens\":11,\"output_tokens\":2,\"cache_read_input_tokens\":1}}\n\n\
             event: message_stop\n\
             data: {\"type\":\"message_stop\"}\n\n",
        ));
    };

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(stream))
        .expect("build slow anthropic stream response")
}

async fn mock_anthropic_ttft_stream() -> Response {
    let stream = stream! {
        yield Ok::<Bytes, std::convert::Infallible>(Bytes::from(
            "event: message_start\n\
             data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_stream\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-test\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":0,\"output_tokens\":0}}}\n\n\
             event: content_block_start\n\
             data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        ));
        // A slow prefill: nothing is generated for 200ms after the handshake.
        sleep(Duration::from_millis(200)).await;
        yield Ok::<Bytes, std::convert::Infallible>(Bytes::from(
            "event: content_block_delta\n\
             data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"a\"}}\n\n",
        ));
        sleep(Duration::from_millis(100)).await;
        yield Ok::<Bytes, std::convert::Infallible>(Bytes::from(
            "event: content_block_delta\n\
             data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"b\"}}\n\n\
             event: message_delta\n\
             data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"input_tokens\":11,\"output_tokens\":3}}\n\n\
             event: message_stop\n\
             data: {\"type\":\"message_stop\"}\n\n",
        ));
    };

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(stream))
        .expect("build anthropic ttft stream response")
}

async fn mock_anthropic_failing_stream() -> Response {
    let stream = stream! {
        yield Ok::<Bytes, std::io::Error>(Bytes::from(
            "event: message_start\n\
             data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_stream\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-test\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":0,\"output_tokens\":0}}}\n\n\
             event: content_block_start\n\
             data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
             event: content_block_delta\n\
             data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
        ));
        yield Err::<Bytes, std::io::Error>(std::io::Error::other("mock upstream stream failure"));
    };

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(stream))
        .expect("build failing anthropic stream response")
}

fn record_payload(recorder: &Arc<Mutex<Vec<Value>>>, payload: &Value) {
    recorder
        .lock()
        .expect("lock recorder")
        .push(payload.clone());
}

fn exact_json_body(total_size: usize) -> String {
    let prefix = "{\"model\":\"x\",\"input\":\"";
    let suffix = "\"}";
    assert!(total_size > prefix.len() + suffix.len());
    format!(
        "{prefix}{}{suffix}",
        "a".repeat(total_size - prefix.len() - suffix.len())
    )
}

async fn spawn_test_gateway(
    config: GatewayConfig,
    label: &str,
) -> (PathBuf, SocketAddr, JoinHandle<()>) {
    let paths = test_paths(label);
    initialize_database(&paths.db_path).expect("init db");
    let state = build_test_state(config, paths.clone(), None);
    let (addr, handle) = spawn_router(build_router(state)).await;
    (paths.home_dir, addr, handle)
}

/// Like [`spawn_test_gateway`], but also hands back the telemetry writer so a
/// test can flush fire-and-forget payload persistence before asserting on
/// `request_payloads`. Diagnostic bodies are compressed off the request path.
async fn spawn_test_gateway_tracked(
    config: GatewayConfig,
    label: &str,
) -> (
    PathBuf,
    SocketAddr,
    JoinHandle<()>,
    crate::blocking::TelemetryWriter,
) {
    let paths = test_paths(label);
    initialize_database(&paths.db_path).expect("init db");
    let state = build_test_state(config, paths.clone(), None);
    let telemetry = state.telemetry.clone();
    let (addr, handle) = spawn_router(build_router(state)).await;
    (paths.home_dir, addr, handle, telemetry)
}

#[tokio::test]
async fn provider_test_matches_key_node_behaviors() {
    let upstream = Router::new()
        .route("/v1/chat/completions", post(mock_openai_test))
        .route("/v1/responses", post(mock_openai_responses_test))
        .route("/v1/messages", post(mock_anthropic_test));
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![
        cc_gw_core::config::ProviderConfig {
            id: "mock-openai".to_string(),
            label: "Mock OpenAI".to_string(),
            base_url: format!("http://{upstream_addr}"),
            provider_type: Some("openai".to_string()),
            default_model: Some("gpt-test".to_string()),
            models: vec![cc_gw_core::config::ProviderModelConfig {
                id: "gpt-test".to_string(),
                label: Some("GPT Test".to_string()),
                ..Default::default()
            }],
            ..cc_gw_core::config::ProviderConfig::default()
        },
        cc_gw_core::config::ProviderConfig {
            id: "mock-anthropic".to_string(),
            label: "Mock Anthropic".to_string(),
            base_url: format!("http://{upstream_addr}"),
            provider_type: Some("anthropic".to_string()),
            default_model: Some("claude-test".to_string()),
            models: vec![cc_gw_core::config::ProviderModelConfig {
                id: "claude-test".to_string(),
                label: Some("Claude Test".to_string()),
                ..Default::default()
            }],
            ..cc_gw_core::config::ProviderConfig::default()
        },
        cc_gw_core::config::ProviderConfig {
            id: "mock-openai-responses".to_string(),
            label: "Mock OpenAI Responses".to_string(),
            base_url: format!("http://{upstream_addr}"),
            provider_type: Some("openai-responses".to_string()),
            default_model: Some("gpt-responses-test".to_string()),
            models: vec![cc_gw_core::config::ProviderModelConfig {
                id: "gpt-responses-test".to_string(),
                label: Some("GPT Responses Test".to_string()),
                ..Default::default()
            }],
            ..cc_gw_core::config::ProviderConfig::default()
        },
        cc_gw_core::config::ProviderConfig {
            id: "mock-no-model".to_string(),
            label: "Mock No Model".to_string(),
            base_url: format!("http://{upstream_addr}"),
            provider_type: Some("openai".to_string()),
            ..cc_gw_core::config::ProviderConfig::default()
        },
    ];

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "provider-test").await;
    let client = reqwest::Client::new();

    let success: Value = client
        .post(format!(
            "http://{gateway_addr}/api/providers/mock-openai/test"
        ))
        .json(&json!({
            "headers": { "X-Test-Header": "abc" },
            "query": "mode=json&via=test"
        }))
        .send()
        .await
        .expect("send success request")
        .json()
        .await
        .expect("decode success response");
    assert_eq!(success.get("ok").and_then(Value::as_bool), Some(true));
    assert_eq!(
        success.get("statusText").and_then(Value::as_str),
        Some("OK")
    );
    let success_sample = success
        .get("sample")
        .and_then(Value::as_str)
        .expect("success sample");
    assert!(success_sample.contains("mode=json"));
    assert!(success_sample.contains("via=test"));
    assert!(success_sample.ends_with("ua=abc"));

    let empty_body_success: Value = client
        .post(format!(
            "http://{gateway_addr}/api/providers/mock-openai/test"
        ))
        .send()
        .await
        .expect("send empty body request")
        .json()
        .await
        .expect("decode empty body response");
    assert_eq!(
        empty_body_success.get("ok").and_then(Value::as_bool),
        Some(true)
    );

    let no_model_response = client
        .post(format!(
            "http://{gateway_addr}/api/providers/mock-no-model/test"
        ))
        .json(&json!({}))
        .send()
        .await
        .expect("send no model request");
    assert_eq!(no_model_response.status(), StatusCode::OK);
    let no_model: Value = no_model_response
        .json()
        .await
        .expect("decode no model response");
    assert_eq!(no_model.get("ok").and_then(Value::as_bool), Some(false));
    assert_eq!(
        no_model.get("statusText").and_then(Value::as_str),
        Some("No model configured for provider")
    );

    let text_fallback: Value = client
        .post(format!(
            "http://{gateway_addr}/api/providers/mock-openai/test"
        ))
        .json(&json!({ "query": "mode=text" }))
        .send()
        .await
        .expect("send text fallback request")
        .json()
        .await
        .expect("decode text fallback response");
    assert_eq!(text_fallback.get("ok").and_then(Value::as_bool), Some(true));
    assert_eq!(
        text_fallback.get("statusText").and_then(Value::as_str),
        Some("OK (text response)")
    );
    assert_eq!(
        text_fallback.get("sample").and_then(Value::as_str),
        Some("plain text ok")
    );

    let responses_success: Value = client
        .post(format!(
            "http://{gateway_addr}/api/providers/mock-openai-responses/test"
        ))
        .json(&json!({}))
        .send()
        .await
        .expect("send responses success request")
        .json()
        .await
        .expect("decode responses success response");
    assert_eq!(
        responses_success.get("ok").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        responses_success.get("sample").and_then(Value::as_str),
        Some("responses diagnostic ok")
    );

    let restricted: Value = client
        .post(format!(
            "http://{gateway_addr}/api/providers/mock-openai/test"
        ))
        .json(&json!({ "query": "mode=cred" }))
        .send()
        .await
        .expect("send restricted request")
        .json()
        .await
        .expect("decode restricted response");
    assert_eq!(restricted.get("ok").and_then(Value::as_bool), Some(false));
    assert_eq!(restricted.get("status").and_then(Value::as_u64), Some(403));
    assert!(
        restricted
            .get("statusText")
            .and_then(Value::as_str)
            .is_some_and(|text| text.contains("Claude Code"))
    );

    let invalid_json: Value = client
        .post(format!(
            "http://{gateway_addr}/api/providers/mock-anthropic/test"
        ))
        .json(&json!({ "query": "mode=badjson" }))
        .send()
        .await
        .expect("send anthropic invalid json request")
        .json()
        .await
        .expect("decode anthropic invalid json response");
    assert_eq!(invalid_json.get("ok").and_then(Value::as_bool), Some(false));
    assert_eq!(
        invalid_json.get("statusText").and_then(Value::as_str),
        Some("Invalid JSON response")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

async fn mock_openai_models() -> Response {
    Json(json!({
        "object": "list",
        "data": [
            { "id": "gpt-b", "object": "model", "display_name": "GPT B" },
            { "id": "gpt-a", "object": "model" }
        ]
    }))
    .into_response()
}

async fn mock_draft_chat() -> Response {
    Json(json!({
        "id": "chatcmpl_draft",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": "draft test ok" },
            "finish_reason": "stop"
        }],
        "usage": { "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 }
    }))
    .into_response()
}

#[tokio::test]
async fn provider_models_probe_returns_normalized_list() {
    let upstream = Router::new()
        .route("/v1/models", get(mock_openai_models))
        .route("/absolute/v1/models", get(mock_openai_models))
        .route("/v1/chat/completions", post(mock_draft_chat));
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![
        cc_gw_core::config::ProviderConfig {
            id: "probe-openai".to_string(),
            label: "Probe OpenAI".to_string(),
            base_url: format!("http://{upstream_addr}"),
            provider_type: Some("openai".to_string()),
            ..cc_gw_core::config::ProviderConfig::default()
        },
        cc_gw_core::config::ProviderConfig {
            id: "probe-absolute".to_string(),
            label: "Probe Absolute".to_string(),
            base_url: format!("http://{upstream_addr}/absolute/v1/chat/completions"),
            use_absolute_url: Some(true),
            provider_type: Some("openai".to_string()),
            ..cc_gw_core::config::ProviderConfig::default()
        },
        cc_gw_core::config::ProviderConfig {
            id: "probe-unsupported".to_string(),
            label: "Probe Unsupported".to_string(),
            base_url: format!("http://{upstream_addr}/custom/endpoint"),
            use_absolute_url: Some(true),
            provider_type: Some("openai".to_string()),
            ..cc_gw_core::config::ProviderConfig::default()
        },
        cc_gw_core::config::ProviderConfig {
            id: "probe-missing".to_string(),
            label: "Probe Missing".to_string(),
            // No /v1/models on this upstream path → 404 from the mock router.
            base_url: format!("http://{upstream_addr}/nowhere"),
            provider_type: Some("openai".to_string()),
            ..cc_gw_core::config::ProviderConfig::default()
        },
    ];

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "provider-models-probe").await;
    let client = reqwest::Client::new();

    let success: Value = client
        .post(format!(
            "http://{gateway_addr}/api/providers/probe-openai/models/probe"
        ))
        .send()
        .await
        .expect("send probe request")
        .json()
        .await
        .expect("decode probe response");
    assert_eq!(success.get("ok").and_then(Value::as_bool), Some(true));
    assert_eq!(
        success
            .get("models")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(2)
    );
    // Sorted by id; label picked up from display_name.
    assert_eq!(
        success.pointer("/models/0/id").and_then(Value::as_str),
        Some("gpt-a")
    );
    assert_eq!(
        success.pointer("/models/1/id").and_then(Value::as_str),
        Some("gpt-b")
    );
    assert_eq!(
        success.pointer("/models/1/label").and_then(Value::as_str),
        Some("GPT B")
    );

    let absolute: Value = client
        .post(format!(
            "http://{gateway_addr}/api/providers/probe-absolute/models/probe"
        ))
        .send()
        .await
        .expect("send absolute probe request")
        .json()
        .await
        .expect("decode absolute probe response");
    assert_eq!(absolute.get("ok").and_then(Value::as_bool), Some(true));

    let unsupported: Value = client
        .post(format!(
            "http://{gateway_addr}/api/providers/probe-unsupported/models/probe"
        ))
        .send()
        .await
        .expect("send unsupported probe request")
        .json()
        .await
        .expect("decode unsupported probe response");
    assert_eq!(unsupported.get("ok").and_then(Value::as_bool), Some(false));
    assert_eq!(unsupported.get("status").and_then(Value::as_u64), Some(0));

    let missing: Value = client
        .post(format!(
            "http://{gateway_addr}/api/providers/probe-missing/models/probe"
        ))
        .send()
        .await
        .expect("send missing probe request")
        .json()
        .await
        .expect("decode missing probe response");
    assert_eq!(missing.get("ok").and_then(Value::as_bool), Some(false));
    assert_eq!(missing.get("status").and_then(Value::as_u64), Some(404));

    // Draft provider in the request body wins over the (missing) path id —
    // this is how the create-mode console probes unsaved configs.
    let draft = json!({
        "id": "unsaved-draft",
        "label": "Unsaved Draft",
        "type": "openai",
        "baseUrl": format!("http://{upstream_addr}"),
        "apiKey": "draft-key",
        "defaultModel": "gpt-a"
    });
    let draft_probe: Value = client
        .post(format!(
            "http://{gateway_addr}/api/providers/unsaved-draft/models/probe"
        ))
        .json(&json!({ "provider": draft }))
        .send()
        .await
        .expect("send draft probe request")
        .json()
        .await
        .expect("decode draft probe response");
    assert_eq!(draft_probe.get("ok").and_then(Value::as_bool), Some(true));
    assert_eq!(
        draft_probe
            .get("models")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(2)
    );

    let draft_test: Value = client
        .post(format!(
            "http://{gateway_addr}/api/providers/unsaved-draft/test"
        ))
        .json(&json!({ "provider": draft }))
        .send()
        .await
        .expect("send draft test request")
        .json()
        .await
        .expect("decode draft test response");
    assert_eq!(draft_test.get("ok").and_then(Value::as_bool), Some(true));
    assert_eq!(
        draft_test.get("sample").and_then(Value::as_str),
        Some("draft test ok")
    );

    // Without a draft, an unknown id still 404s.
    let unknown = client
        .post(format!(
            "http://{gateway_addr}/api/providers/unsaved-draft/models/probe"
        ))
        .send()
        .await
        .expect("send unknown probe request");
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn provider_test_and_probe_apply_named_keys() {
    // The v0.15 panel manages keys only via the named `keys` array (no legacy
    // `apiKey`), so the console test/probe must authenticate with the active
    // named key exactly like proxied traffic — otherwise a keys-only provider
    // would show misleading test/probe failures while real requests succeed.
    let chat_auth = Arc::new(Mutex::new(Vec::<Value>::new()));
    let models_auth = Arc::new(Mutex::new(Vec::<Value>::new()));
    let hits_for_chat = Arc::clone(&chat_auth);
    let hits_for_models = Arc::clone(&models_auth);
    let upstream = Router::new()
        .route(
            "/v1/chat/completions",
            post(move |headers: HeaderMap| {
                let hits = Arc::clone(&hits_for_chat);
                async move {
                    record_payload(
                        &hits,
                        &json!({
                            "auth": headers
                                .get(header::AUTHORIZATION)
                                .and_then(|value| value.to_str().ok()),
                        }),
                    );
                    mock_draft_chat().await
                }
            }),
        )
        .route(
            "/v1/models",
            get(move |headers: HeaderMap| {
                let hits = Arc::clone(&hits_for_models);
                async move {
                    record_payload(
                        &hits,
                        &json!({
                            "auth": headers
                                .get(header::AUTHORIZATION)
                                .and_then(|value| value.to_str().ok()),
                        }),
                    );
                    mock_openai_models().await
                }
            }),
        );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let keys_only_provider = |key_a_active: Option<bool>, key_b_active: Option<bool>| {
        cc_gw_core::config::ProviderConfig {
            id: "keys-only".to_string(),
            label: "Keys Only".to_string(),
            base_url: format!("http://{upstream_addr}"),
            provider_type: Some("openai".to_string()),
            default_model: Some("gpt-a".to_string()),
            models: vec![cc_gw_core::config::ProviderModelConfig {
                id: "gpt-a".to_string(),
                label: None,
                ..Default::default()
            }],
            keys: vec![
                cc_gw_core::config::ProviderKeyConfig {
                    id: "a".to_string(),
                    label: None,
                    value: "sk-a".to_string(),
                    active: key_a_active,
                    ..Default::default()
                },
                cc_gw_core::config::ProviderKeyConfig {
                    id: "b".to_string(),
                    label: None,
                    value: "sk-b".to_string(),
                    active: key_b_active,
                    ..Default::default()
                },
            ],
            ..cc_gw_core::config::ProviderConfig::default()
        }
    };

    let mut config = GatewayConfig::default();
    config.providers = vec![keys_only_provider(Some(false), Some(true))];
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "provider-named-keys").await;
    let client = reqwest::Client::new();

    // active 的 b 生效：连通性测试与模型探测都带 Bearer sk-b。
    let test_result: Value = client
        .post(format!(
            "http://{gateway_addr}/api/providers/keys-only/test"
        ))
        .send()
        .await
        .expect("send test request")
        .json()
        .await
        .expect("decode test response");
    assert_eq!(test_result.get("ok").and_then(Value::as_bool), Some(true));
    {
        let hits = chat_auth.lock().expect("lock chat hits");
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].get("auth").and_then(Value::as_str),
            Some("Bearer sk-b")
        );
    }

    let probe: Value = client
        .post(format!(
            "http://{gateway_addr}/api/providers/keys-only/models/probe"
        ))
        .send()
        .await
        .expect("send probe request")
        .json()
        .await
        .expect("decode probe response");
    assert_eq!(probe.get("ok").and_then(Value::as_bool), Some(true));
    {
        let hits = models_auth.lock().expect("lock models hits");
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].get("auth").and_then(Value::as_str),
            Some("Bearer sk-b")
        );
    }

    // 清空 active 标记 → 回落第一把 key（a）。
    let mut updated: Value = client
        .get(format!("http://{gateway_addr}/api/config"))
        .send()
        .await
        .expect("send config request")
        .json()
        .await
        .expect("decode config response");
    for key in updated["providers"][0]["keys"]
        .as_array_mut()
        .expect("keys array")
    {
        key["active"] = Value::Null;
    }
    let put = client
        .put(format!("http://{gateway_addr}/api/config"))
        .json(&updated)
        .send()
        .await
        .expect("send config update");
    assert_eq!(put.status(), StatusCode::OK);

    let fallback: Value = client
        .post(format!(
            "http://{gateway_addr}/api/providers/keys-only/test"
        ))
        .send()
        .await
        .expect("send fallback test request")
        .json()
        .await
        .expect("decode fallback test response");
    assert_eq!(fallback.get("ok").and_then(Value::as_bool), Some(true));
    {
        let hits = chat_auth.lock().expect("lock chat hits");
        assert_eq!(hits.len(), 2);
        assert_eq!(
            hits[1].get("auth").and_then(Value::as_str),
            Some("Bearer sk-a")
        );
    }

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn direct_proxy_responses_do_not_forward_upstream_set_cookie() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Response::builder()
                .status(StatusCode::OK)
                .header(header::SET_COOKIE, "provider_session=abc; Path=/; HttpOnly")
                .header("x-request-id", "req_123")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "choices": [{
                            "message": { "content": "ok" }
                        }],
                        "usage": {
                            "prompt_tokens": 1,
                            "completion_tokens": 1
                        }
                    })
                    .to_string(),
                ))
                .expect("build upstream response")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("gpt-test".to_string());
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("gpt-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "proxy-response-header-filter").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .json(&json!({
            "model": "gpt-test",
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send openai request");
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get(header::SET_COOKIE).is_none());
    assert_eq!(
        response
            .headers()
            .get("x-request-id")
            .and_then(|value| value.to_str().ok()),
        Some("req_123")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn non_stream_response_logging_does_not_store_compressed_payload_gibberish() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|headers: HeaderMap| async move {
            if headers.get(header::ACCEPT_ENCODING).is_some() {
                return Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::CONTENT_ENCODING, "gzip")
                    .body(Body::from(vec![0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00]))
                    .expect("build compressed response");
            }

            Json(json!({
                "id": "chatcmpl_plain",
                "object": "chat.completion",
                "model": "gpt-test",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": "plain response" },
                    "finish_reason": "stop"
                }],
                "usage": {
                    "prompt_tokens": 1,
                    "completion_tokens": 2,
                    "total_tokens": 3
                }
            }))
            .into_response()
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.store_response_payloads = Some(true);
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("mock-openai:gpt-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle, telemetry) =
        spawn_test_gateway_tracked(config, "non-stream-response-logging-encoding").await;
    let client = reqwest::Client::builder()
        .no_gzip()
        .no_brotli()
        .no_zstd()
        .no_deflate()
        .build()
        .expect("client");

    let response: Value = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .header(header::ACCEPT_ENCODING, "gzip")
        .json(&json!({
            "model": "gpt-test",
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send non-stream request")
        .json()
        .await
        .expect("decode response");
    assert_eq!(
        response["choices"][0]["message"]["content"].as_str(),
        Some("plain response")
    );

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs response");
    let log_id = logs["items"]
        .as_array()
        .and_then(|items| items.first())
        .and_then(|item| item["id"].as_i64())
        .expect("log id");
    telemetry
        .flush()
        .await
        .expect("flush pending payload persistence");
    let detail: Value = client
        .get(format!("http://{gateway_addr}/api/logs/{log_id}"))
        .send()
        .await
        .expect("request log detail")
        .json()
        .await
        .expect("decode log detail");
    let response_payload = detail["payload"]["client_response"]
        .as_str()
        .expect("client response payload");
    let response_payload_json: Value =
        serde_json::from_str(response_payload).expect("response payload is plain json");
    assert_eq!(
        response_payload_json["choices"][0]["message"]["content"].as_str(),
        Some("plain response")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn billing_overrides_flow_into_logs_and_stats() {
    // 整数价 + 整数 tokens 的手算口径：in ¥1/M、out ¥2/M →
    // 1M×1 + 0.5M×2 = 2.0 CNY，logs/stats 五处一致。
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Json(json!({
                "id": "chatcmpl_billing",
                "object": "chat.completion",
                "model": "gpt-test",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": "ok" },
                    "finish_reason": "stop"
                }],
                "usage": {
                    "prompt_tokens": 1_000_000,
                    "completion_tokens": 500_000,
                    "total_tokens": 1_500_000,
                    "prompt_tokens_details": {
                        "cached_tokens": 200_000,
                        "cache_write_tokens": 300_000,
                        "cache_write_tokens_details": {
                            "ttl_30m_tokens": 200_000,
                            "ttl_12h_tokens": 100_000
                        }
                    },
                    "completion_tokens_details": { "reasoning_tokens": 100_000 }
                }
            }))
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("mock-openai:gpt-test".to_string());
    }
    config.billing.model_prices.insert(
        "gpt-test".to_string(),
        cc_gw_core::config::ModelPriceOverride {
            currency: "CNY".to_string(),
            input: 1.0,
            output: 2.0,
            cache_read: 0.5,
            cache_creation: 0.75,
            cache_write_30m: Some(1.5),
            cache_write_12h: Some(3.0),
            label: Some("集成测试价".to_string()),
        },
    );

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "billing-overrides").await;
    let client = reqwest::Client::new();

    let _: Value = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .json(&json!({
            "model": "gpt-test",
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send billing request")
        .json()
        .await
        .expect("decode billing response");

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=5"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs");
    assert_eq!(logs["cost_currency"], "CNY");
    let item = logs["items"]
        .as_array()
        .and_then(|items| items.first())
        .expect("log item");
    // 可计费输入 = 1M − 200k read − 300k write = 500k；TTL 分档是写总量的
    // 拆分，不得再按 legacy 写价重复计价。
    assert_eq!(item["cache_write_30m_tokens"].as_i64(), Some(200_000));
    assert_eq!(item["cache_write_12h_tokens"].as_i64(), Some(100_000));
    assert_eq!(item["reasoning_tokens"].as_i64(), Some(100_000));
    assert_eq!(item["cost"].as_f64(), Some(2.2));
    assert_eq!(item["cost_breakdown"]["input"].as_f64(), Some(0.5));
    assert_eq!(item["cost_breakdown"]["output"].as_f64(), Some(1.0));
    assert_eq!(item["cost_breakdown"]["cacheRead"].as_f64(), Some(0.1));
    assert_eq!(item["cost_breakdown"]["cacheCreation"].as_f64(), Some(0.0));
    assert_eq!(item["cost_breakdown"]["cacheWrite30m"].as_f64(), Some(0.3));
    assert_eq!(item["cost_breakdown"]["cacheWrite12h"].as_f64(), Some(0.3));
    let log_id = item["id"].as_i64().expect("log id");

    let detail: Value = client
        .get(format!("http://{gateway_addr}/api/logs/{log_id}"))
        .send()
        .await
        .expect("request log detail")
        .json()
        .await
        .expect("decode log detail");
    assert_eq!(detail["cost"].as_f64(), Some(2.2));
    assert_eq!(detail["cost_currency"], "CNY");

    let overview: Value = client
        .get(format!("http://{gateway_addr}/api/stats/overview"))
        .send()
        .await
        .expect("request overview")
        .json()
        .await
        .expect("decode overview");
    assert_eq!(overview["costCurrency"], "CNY");
    assert_eq!(overview["totals"]["cost"].as_f64(), Some(2.2));
    assert_eq!(
        overview["totals"]["cacheWrite30mTokens"].as_i64(),
        Some(200_000)
    );
    assert_eq!(
        overview["totals"]["cacheWrite12hTokens"].as_i64(),
        Some(100_000)
    );
    assert_eq!(
        overview["totals"]["reasoningTokens"].as_i64(),
        Some(100_000)
    );
    assert_eq!(overview["totals"]["unpricedRequests"].as_i64(), Some(0));

    let providers: Value = client
        .get(format!("http://{gateway_addr}/api/stats/providers"))
        .send()
        .await
        .expect("request provider stats")
        .json()
        .await
        .expect("decode provider stats");
    assert_eq!(providers[0]["key"], "mock-openai");
    assert_eq!(providers[0]["cost"].as_f64(), Some(2.2));
    assert_eq!(providers[0]["unpricedRequests"].as_i64(), Some(0));

    let models: Value = client
        .get(format!("http://{gateway_addr}/api/stats/model"))
        .send()
        .await
        .expect("request model stats")
        .json()
        .await
        .expect("decode model stats");
    assert_eq!(models[0]["model"], "gpt-test");
    assert_eq!(models[0]["cost"].as_f64(), Some(2.2));
    for key in [
        "okRequests",
        "rateLimitedRequests",
        "failedRequests",
        "pendingRequests",
    ] {
        assert!(
            models[0].get(key).is_some_and(Value::is_number),
            "model stats row missing numeric `{key}`"
        );
    }

    let prices: Value = client
        .get(format!("http://{gateway_addr}/api/billing/prices"))
        .send()
        .await
        .expect("request prices")
        .json()
        .await
        .expect("decode prices");
    assert_eq!(prices["displayCurrency"], "CNY");
    let entries = prices["entries"].as_array().expect("price entries");
    assert!(entries.iter().any(|entry| {
        entry["key"] == "gpt-test"
            && entry["source"] == "override"
            && entry["input"].as_f64() == Some(1.0)
            && entry["currency"] == "CNY"
    }));
    assert!(
        entries
            .iter()
            .any(|entry| entry["key"] == "claude-opus-4-5" && entry["source"] == "builtin")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn billing_without_prices_reports_null_costs() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Json(json!({
                "id": "chatcmpl_unpriced",
                "object": "chat.completion",
                "model": "gpt-test",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": "ok" },
                    "finish_reason": "stop"
                }],
                "usage": { "prompt_tokens": 100, "completion_tokens": 10, "total_tokens": 110 }
            }))
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("mock-openai:gpt-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "billing-unpriced").await;
    let client = reqwest::Client::new();

    let _: Value = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .json(&json!({
            "model": "gpt-test",
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send request")
        .json()
        .await
        .expect("decode response");

    // 未配置任何价格：cost 为 null（不是 0），unpricedRequests 计满。
    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=5"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs");
    assert_eq!(logs["cost_currency"], "CNY");
    let item = logs["items"]
        .as_array()
        .and_then(|items| items.first())
        .expect("log item");
    assert!(item["cost"].is_null());
    assert!(item["cost_breakdown"].is_null());

    let overview: Value = client
        .get(format!("http://{gateway_addr}/api/stats/overview"))
        .send()
        .await
        .expect("request overview")
        .json()
        .await
        .expect("decode overview");
    assert!(overview["totals"]["cost"].is_null());
    assert_eq!(overview["totals"]["unpricedRequests"].as_i64(), Some(1));

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn openai_root_routes_match_openai_prefixed_routes() {
    let upstream = Router::new()
        .route("/v1/chat/completions", post(mock_openai_test))
        .route(
            "/v1/responses",
            post(|| async {
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "id": "resp_test",
                            "object": "response",
                            "output": [{
                                "type": "message",
                                "content": [{ "type": "output_text", "text": "ok" }]
                            }],
                            "usage": {
                                "input_tokens": 1,
                                "output_tokens": 1
                            }
                        })
                        .to_string(),
                    ))
                    .expect("build responses response")
            }),
        );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("gpt-test".to_string());
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("gpt-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "openai-root-routes").await;
    let client = reqwest::Client::new();

    let models = client
        .get(format!("http://{gateway_addr}/v1/models"))
        .send()
        .await
        .expect("send models request");
    assert_eq!(models.status(), StatusCode::OK);

    let chat = client
        .post(format!("http://{gateway_addr}/v1/chat/completions"))
        .json(&json!({
            "model": "gpt-test",
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send root chat request");
    assert_eq!(chat.status(), StatusCode::OK);

    let responses = client
        .post(format!("http://{gateway_addr}/v1/responses"))
        .json(&json!({
            "model": "gpt-test",
            "input": "hello"
        }))
        .send()
        .await
        .expect("send root responses request");
    assert_eq!(responses.status(), StatusCode::OK);

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_messages_forward_query_and_identity_headers_to_anthropic_provider() {
    let captures = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captures_for_route = Arc::clone(&captures);
    let upstream = Router::new().route(
        "/v1/messages",
        post(
            move |headers: HeaderMap, Query(query): Query<HashMap<String, String>>, AxumJson(payload): AxumJson<Value>| {
                let captures = Arc::clone(&captures_for_route);
                async move {
                    captures.lock().expect("lock captures").push(json!({
                        "query": query,
                        "accept": headers.get("accept").and_then(|value| value.to_str().ok()),
                        "anthropic_beta": headers.get("anthropic-beta").and_then(|value| value.to_str().ok()),
                        "anthropic_version": headers.get("anthropic-version").and_then(|value| value.to_str().ok()),
                        "authorization": headers.get("authorization").and_then(|value| value.to_str().ok()),
                        "cookie": headers.get("cookie").and_then(|value| value.to_str().ok()),
                        "x_api_key": headers.get("x-api-key").and_then(|value| value.to_str().ok()),
                        "x_app": headers.get("x-app").and_then(|value| value.to_str().ok()),
                        "payload": payload,
                    }));
                    Json(json!({
                        "id": "msg_query",
                        "type": "message",
                        "role": "assistant",
                        "model": "claude-test",
                        "content": [{
                            "type": "text",
                            "text": "query-ok"
                        }],
                        "stop_reason": "end_turn",
                        "stop_sequence": Value::Null,
                        "usage": {
                            "input_tokens": 5,
                            "output_tokens": 2
                        }
                    }))
                }
            },
        ),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-anthropic".to_string(),
        label: "Mock Anthropic".to_string(),
        api_key: Some("provider-secret".to_string()),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("anthropic".to_string()),
        default_model: Some("claude-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-test".to_string(),
            label: Some("Claude Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("claude-test".to_string());
    if let Some(anthropic_routing) = config.endpoint_routing.get_mut("anthropic") {
        anthropic_routing.defaults.completion = Some("claude-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-query-forward").await;
    let client = reqwest::Client::new();

    let response: Value = client
        .post(format!(
            "http://{gateway_addr}/v1/messages?trace=1&source=cli"
        ))
        .header("accept", "application/json")
        .header("authorization", "Bearer caller-key")
        .header("anthropic-beta", "fine-grained-tool-streaming-2025-05-14")
        .header("cookie", "session=abc")
        .header("x-app", "claude-code")
        .json(&json!({
            "model": "claude-test",
            "max_tokens": 64,
            "metadata": {
                "session_id": "session-1",
                "trace_id": "trace-1"
            },
            "system": [{
                "type": "text",
                "text": "system prompt"
            }],
            "tools": [{
                "name": "echo",
                "description": "Echo input",
                "input_schema": {
                    "type": "object",
                    "properties": {
                        "value": { "type": "string" }
                    }
                }
            }],
            "tool_choice": {
                "type": "tool",
                "name": "echo"
            },
            "temperature": 0.2,
            "messages": [{
                "role": "user",
                "content": [{ "type": "text", "text": "hello" }]
            }]
        }))
        .send()
        .await
        .expect("send anthropic request with query")
        .json()
        .await
        .expect("decode anthropic response");

    assert_eq!(
        response
            .get("content")
            .and_then(Value::as_array)
            .and_then(|items| items.first())
            .and_then(|item| item.get("text"))
            .and_then(Value::as_str),
        Some("query-ok")
    );

    let recorded = captures.lock().expect("lock captures");
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0]["query"]["trace"].as_str(), Some("1"));
    assert_eq!(recorded[0]["query"]["source"].as_str(), Some("cli"));
    assert_eq!(
        recorded[0]["anthropic_beta"].as_str(),
        Some("fine-grained-tool-streaming-2025-05-14")
    );
    assert_eq!(recorded[0]["accept"].as_str(), Some("application/json"));
    assert_eq!(
        recorded[0]["anthropic_version"].as_str(),
        Some("2023-06-01")
    );
    assert_eq!(
        recorded[0]["authorization"].as_str(),
        Some("Bearer provider-secret")
    );
    assert_eq!(recorded[0]["cookie"], Value::Null);
    assert_eq!(recorded[0]["x_api_key"], Value::Null);
    assert_eq!(recorded[0]["x_app"].as_str(), Some("claude-code"));
    assert_eq!(
        recorded[0]["payload"]["metadata"]["session_id"].as_str(),
        Some("session-1")
    );
    assert_eq!(
        recorded[0]["payload"]["metadata"]["trace_id"].as_str(),
        Some("trace-1")
    );
    assert_eq!(
        recorded[0]["payload"]["system"][0]["text"].as_str(),
        Some("system prompt")
    );
    assert_eq!(
        recorded[0]["payload"]["tools"][0]["name"].as_str(),
        Some("echo")
    );
    assert_eq!(
        recorded[0]["payload"]["tool_choice"]["name"].as_str(),
        Some("echo")
    );
    assert_eq!(recorded[0]["payload"]["temperature"].as_f64(), Some(0.2));
    assert_eq!(
        recorded[0]["payload"]["messages"][0]["content"][0]["text"].as_str(),
        Some("hello")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn openai_chat_non_stream_routes_model_and_records_rewritten_upstream_payload() {
    let captures = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captures_for_route = Arc::clone(&captures);
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let captures = Arc::clone(&captures_for_route);
            async move {
                record_payload(&captures, &payload);
                Json(json!({
                    "id": "chatcmpl_route",
                    "object": "chat.completion",
                    "model": payload.get("model").cloned().unwrap_or(Value::Null),
                    "choices": [{
                        "index": 0,
                        "message": {
                            "role": "assistant",
                            "content": "routed"
                        },
                        "finish_reason": "stop"
                    }],
                    "usage": {
                        "prompt_tokens": 3,
                        "completion_tokens": 1,
                        "total_tokens": 4
                    }
                }))
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.store_request_payloads = Some(true);
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.model_routes.insert(
            "client-model-a".to_string(),
            "mock-openai:upstream-model-b".to_string(),
        );
    }

    let (home_dir, gateway_addr, gateway_handle, telemetry) =
        spawn_test_gateway_tracked(config, "openai-route-model-rewrite").await;
    let client = reqwest::Client::new();

    let response: Value = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .json(&json!({
            "model": "client-model-a",
            "stream": false,
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send non-stream openai request")
        .json()
        .await
        .expect("decode openai response");

    assert_eq!(response["model"].as_str(), Some("upstream-model-b"));

    let captured = captures.lock().expect("lock captures");
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0]["model"].as_str(), Some("upstream-model-b"));
    assert_eq!(captured[0]["stream"].as_bool(), Some(false));
    drop(captured);

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs response");
    let item = logs["items"]
        .as_array()
        .and_then(|items| items.first())
        .expect("log item");
    assert_eq!(item["model"].as_str(), Some("upstream-model-b"));
    assert_eq!(item["client_model"].as_str(), Some("client-model-a"));
    assert_eq!(item["stream"].as_bool(), Some(false));

    let log_id = item["id"].as_i64().expect("log id");
    telemetry
        .flush()
        .await
        .expect("flush pending payload persistence");
    let detail: Value = client
        .get(format!("http://{gateway_addr}/api/logs/{log_id}"))
        .send()
        .await
        .expect("request log detail")
        .json()
        .await
        .expect("decode log detail");
    let payload = detail.get("payload").expect("payload object");
    let client_request_json: Value = serde_json::from_str(
        payload["client_request"]
            .as_str()
            .expect("client request payload"),
    )
    .expect("decode client request");
    let upstream_request_json: Value = serde_json::from_str(
        payload["upstream_request"]
            .as_str()
            .expect("upstream request payload"),
    )
    .expect("decode upstream request");

    assert_eq!(
        client_request_json["model"].as_str(),
        Some("client-model-a")
    );
    assert_eq!(
        upstream_request_json["model"].as_str(),
        Some("upstream-model-b")
    );
    assert_eq!(upstream_request_json["stream"].as_bool(), Some(false));

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn openai_chat_routes_model_for_stream_and_non_stream_requests() {
    let captures = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captures_for_route = Arc::clone(&captures);
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let captures = Arc::clone(&captures_for_route);
            async move {
                record_payload(&captures, &payload);
                if payload
                    .get("stream")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "text/event-stream")
                        .body(Body::from(
                            "data: {\"id\":\"chatcmpl_route\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\n\
data: {\"id\":\"chatcmpl_route\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
data: [DONE]\n\n",
                        ))
                        .expect("build stream response")
                } else {
                    Json(json!({
                        "id": "chatcmpl_route",
                        "object": "chat.completion",
                        "model": payload.get("model").cloned().unwrap_or(Value::Null),
                        "choices": [{
                            "index": 0,
                            "message": { "role": "assistant", "content": "ok" },
                            "finish_reason": "stop"
                        }]
                    }))
                    .into_response()
                }
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("glm-5.1".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "glm-5.1".to_string(),
            label: Some("GLM 5.1".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.model_routes.insert(
            "glm-5.1".to_string(),
            "mock-openai:maas-glm-5.1".to_string(),
        );
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "openai-chat-route-stream-non-stream").await;
    let client = reqwest::Client::new();

    let stream_response = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .json(&json!({
            "model": "glm-5.1",
            "stream": true,
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send stream chat request");
    assert_eq!(stream_response.status(), StatusCode::OK);
    let _ = stream_response
        .text()
        .await
        .expect("read stream chat response");

    let non_stream_response: Value = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .json(&json!({
            "model": "glm-5.1",
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send non-stream chat request")
        .json()
        .await
        .expect("decode non-stream chat response");
    assert_eq!(non_stream_response["model"].as_str(), Some("maas-glm-5.1"));

    let captured = captures.lock().expect("lock captures");
    assert_eq!(captured.len(), 2);
    assert_eq!(captured[0]["model"].as_str(), Some("maas-glm-5.1"));
    assert_eq!(captured[0]["stream"].as_bool(), Some(true));
    assert_eq!(captured[1]["model"].as_str(), Some("maas-glm-5.1"));
    assert!(captured[1].get("stream").is_none());
    drop(captured);

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn openai_chat_non_stream_via_stream_materializes_response_when_model_enabled() {
    let captures = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captures_for_route = Arc::clone(&captures);
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let captures = Arc::clone(&captures_for_route);
            async move {
                record_payload(&captures, &payload);
                assert_eq!(payload["stream"].as_bool(), Some(true));
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(
                        "data: {\"id\":\"chatcmpl_via_stream\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-stream-only\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"hel\"},\"finish_reason\":null}]}\n\n\
data: {\"id\":\"chatcmpl_via_stream\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-stream-only\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"lo\"},\"finish_reason\":null}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5}}\n\n\
data: {\"id\":\"chatcmpl_via_stream\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-stream-only\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5}}\n\n\
data: [DONE]\n\n",
                    ))
                    .expect("build stream response")
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.store_request_payloads = Some(true);
    config.store_response_payloads = Some(true);
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-stream-only".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-stream-only".to_string(),
            label: Some("GPT Stream Only".to_string()),
            non_stream_via_stream: Some(true),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("mock-openai:gpt-stream-only".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle, telemetry) =
        spawn_test_gateway_tracked(config, "openai-chat-non-stream-via-stream").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .json(&json!({
            "model": "gpt-stream-only",
            "stream": false,
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send non-stream request");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(|value| value.starts_with("application/json")),
        Some(true)
    );
    let response_json: Value = response.json().await.expect("decode materialized response");
    assert_eq!(
        response_json["choices"][0]["message"]["content"].as_str(),
        Some("hello")
    );
    assert_eq!(
        response_json["choices"][0]["finish_reason"].as_str(),
        Some("stop")
    );
    assert_eq!(response_json["usage"]["total_tokens"].as_u64(), Some(5));

    let captured = captures.lock().expect("lock captures");
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0]["model"].as_str(), Some("gpt-stream-only"));
    assert_eq!(captured[0]["stream"].as_bool(), Some(true));
    drop(captured);

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs response");
    let item = logs["items"]
        .as_array()
        .and_then(|items| items.first())
        .expect("log item");
    assert_eq!(item["stream"].as_bool(), Some(false));
    assert_eq!(item["input_tokens"].as_i64(), Some(3));
    assert_eq!(item["output_tokens"].as_i64(), Some(2));

    let log_id = item["id"].as_i64().expect("log id");
    telemetry
        .flush()
        .await
        .expect("flush pending payload persistence");
    let detail: Value = client
        .get(format!("http://{gateway_addr}/api/logs/{log_id}"))
        .send()
        .await
        .expect("request log detail")
        .json()
        .await
        .expect("decode log detail");
    let payload = detail.get("payload").expect("payload object");
    let upstream_request_json: Value = serde_json::from_str(
        payload["upstream_request"]
            .as_str()
            .expect("upstream request payload"),
    )
    .expect("decode upstream request");
    assert_eq!(upstream_request_json["stream"].as_bool(), Some(true));

    let client_response_json: Value = serde_json::from_str(
        payload["client_response"]
            .as_str()
            .expect("client response payload"),
    )
    .expect("decode client response");
    assert_eq!(
        client_response_json["choices"][0]["message"]["content"].as_str(),
        Some("hello")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn openai_chat_non_stream_via_stream_surfaces_sse_error_event() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|AxumJson(payload): AxumJson<Value>| async move {
            assert_eq!(payload["stream"].as_bool(), Some(true));
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from(
                    "data:{\"text\":\"[DONE]\",\"error\":{\"error_msg\":\"Inference request route failed, try again later or request other model\",\"error_code\":\"InferHub.002002001.429\"},\"error_code\":\"InferHub.002002001.429\",\"error_msg\":\"Inference request route failed, try again later or request other model\"}\n\n",
                ))
                .expect("build sse error response")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.store_request_payloads = Some(true);
    config.store_response_payloads = Some(true);
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-stream-only".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-stream-only".to_string(),
            label: Some("GPT Stream Only".to_string()),
            non_stream_via_stream: Some(true),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("mock-openai:gpt-stream-only".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle, telemetry) =
        spawn_test_gateway_tracked(config, "openai-chat-non-stream-via-stream-sse-error").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .json(&json!({
            "model": "gpt-stream-only",
            "stream": false,
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send non-stream request");
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: Value = response.json().await.expect("decode error response");
    assert_eq!(
        body["error"]["message"].as_str(),
        Some("Inference request route failed, try again later or request other model")
    );
    assert_eq!(
        body["error"]["code"].as_str(),
        Some("InferHub.002002001.429")
    );
    assert!(
        !serde_json::to_string(&body)
            .expect("serialize body")
            .contains("failed to decode upstream JSON")
    );

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs response");
    let item = logs["items"]
        .as_array()
        .and_then(|items| items.first())
        .expect("log item");
    assert_eq!(item["status_code"].as_i64(), Some(429));

    let log_id = item["id"].as_i64().expect("log id");
    telemetry
        .flush()
        .await
        .expect("flush pending payload persistence");
    let detail: Value = client
        .get(format!("http://{gateway_addr}/api/logs/{log_id}"))
        .send()
        .await
        .expect("request log detail")
        .json()
        .await
        .expect("decode log detail");
    let payload = detail.get("payload").expect("payload object");
    assert!(
        payload["upstream_response"]
            .as_str()
            .is_some_and(|value| value.contains("data:{\"text\":\"[DONE]\""))
    );
    let client_response_json: Value = serde_json::from_str(
        payload["client_response"]
            .as_str()
            .expect("client response payload"),
    )
    .expect("decode client response payload");
    assert_eq!(
        client_response_json["error"]["message"].as_str(),
        Some("Inference request route failed, try again later or request other model")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn openai_chat_non_stream_via_stream_preserves_utf8_split_across_chunks() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|AxumJson(payload): AxumJson<Value>| async move {
            assert_eq!(payload["stream"].as_bool(), Some(true));

            let first = "data: {\"id\":\"chatcmpl_utf8\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-stream-only\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\""
                .as_bytes();
            let text = "你好".as_bytes();
            let second = "\"},\"finish_reason\":null}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5}}\n\n\
data: {\"id\":\"chatcmpl_utf8\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-stream-only\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5}}\n\n\
data: [DONE]\n\n"
                .as_bytes();

            let stream = stream! {
                let mut chunk = Vec::new();
                chunk.extend_from_slice(first);
                chunk.extend_from_slice(&text[..1]);
                yield Ok::<Bytes, std::convert::Infallible>(Bytes::from(chunk));

                let mut chunk = Vec::new();
                chunk.extend_from_slice(&text[1..]);
                chunk.extend_from_slice(second);
                yield Ok::<Bytes, std::convert::Infallible>(Bytes::from(chunk));
            };

            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from_stream(stream))
                .expect("build split utf8 stream response")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-stream-only".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-stream-only".to_string(),
            label: Some("GPT Stream Only".to_string()),
            non_stream_via_stream: Some(true),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("mock-openai:gpt-stream-only".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "openai-chat-non-stream-via-stream-utf8").await;
    let client = reqwest::Client::new();

    let response_json: Value = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .json(&json!({
            "model": "gpt-stream-only",
            "stream": false,
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send split utf8 non-stream request")
        .json()
        .await
        .expect("decode split utf8 response");
    assert_eq!(
        response_json["choices"][0]["message"]["content"].as_str(),
        Some("你好")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn openai_chat_non_stream_via_stream_latency_includes_full_upstream_stream() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|AxumJson(payload): AxumJson<Value>| async move {
            assert_eq!(payload["stream"].as_bool(), Some(true));
            let stream = stream! {
                yield Ok::<Bytes, std::convert::Infallible>(Bytes::from(
                    "data: {\"id\":\"chatcmpl_latency\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-stream-only\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"slow\"},\"finish_reason\":null}]}\n\n",
                ));
                sleep(Duration::from_millis(120)).await;
                yield Ok::<Bytes, std::convert::Infallible>(Bytes::from(
                    "data: {\"id\":\"chatcmpl_latency\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-stream-only\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5}}\n\n\
data: [DONE]\n\n",
                ));
            };

            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from_stream(stream))
                .expect("build slow stream response")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-stream-only".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-stream-only".to_string(),
            label: Some("GPT Stream Only".to_string()),
            non_stream_via_stream: Some(true),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("mock-openai:gpt-stream-only".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "openai-chat-non-stream-via-stream-latency").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .json(&json!({
            "model": "gpt-stream-only",
            "stream": false,
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send slow non-stream request");
    assert_eq!(response.status(), StatusCode::OK);
    let _: Value = response.json().await.expect("decode slow response");

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs response");
    let item = logs["items"]
        .as_array()
        .and_then(|items| items.first())
        .expect("log item");
    assert!(
        item["latency_ms"].as_i64().unwrap_or_default() >= 100,
        "latency_ms should include delayed upstream stream, got {:?}",
        item["latency_ms"]
    );
    let latency_ms = item["latency_ms"].as_i64().expect("latency_ms");
    let ttft_ms = item["ttft_ms"]
        .as_i64()
        .expect("materialized stream ttft_ms");
    let tpot_ms = item["tpot_ms"]
        .as_f64()
        .expect("materialized stream tpot_ms");
    assert!(
        ttft_ms < latency_ms - 100,
        "ttft should land on the first content chunk, before the 120ms tail: ttft={ttft_ms} latency={latency_ms}"
    );
    // completion_tokens = 2 → one inter-token interval spanning the 120ms tail.
    assert!(
        tpot_ms >= 100.0,
        "tpot should cover the delayed tail, got {tpot_ms}"
    );
    let expected_tpot = ((latency_ms - ttft_ms) as f64 * 100.0).round() / 100.0;
    assert!((tpot_ms - expected_tpot).abs() < 0.01);

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn openai_chat_non_stream_latency_includes_body_read() {
    // Headers arrive immediately; the JSON body is delayed. Latency must be
    // recorded after the body is consumed, not at the handshake.
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let stream = stream! {
                sleep(Duration::from_millis(120)).await;
                yield Ok::<Bytes, std::convert::Infallible>(Bytes::from(
                    "{\"id\":\"chatcmpl_slow_body\",\"object\":\"chat.completion\",\"model\":\"gpt-slow-body\",\"choices\":[{\"index\":0,\"message\":{\"role\":\"assistant\",\"content\":\"ok\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":2,\"completion_tokens\":1,\"total_tokens\":3}}",
                ));
            };

            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from_stream(stream))
                .expect("build slow body response")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-slow-body".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-slow-body".to_string(),
            label: Some("GPT Slow Body".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("mock-openai:gpt-slow-body".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "openai-chat-non-stream-slow-body").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .json(&json!({
            "model": "gpt-slow-body",
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send slow body request");
    assert_eq!(response.status(), StatusCode::OK);
    let _: Value = response.json().await.expect("decode slow body response");

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs response");
    let item = logs["items"]
        .as_array()
        .and_then(|items| items.first())
        .expect("log item");
    assert!(
        item["latency_ms"].as_i64().unwrap_or_default() >= 100,
        "latency_ms should include the delayed response body, got {:?}",
        item["latency_ms"]
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn openai_chat_non_stream_body_read_failure_logs_bad_gateway() {
    // A 200 handshake whose body fails to read must be logged as the 502 the
    // client actually received, not as the upstream 200.
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let stream = stream! {
                yield Err::<Bytes, std::io::Error>(std::io::Error::other("body broke"));
            };

            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from_stream(stream))
                .expect("build broken body response")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-broken-body".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-broken-body".to_string(),
            label: Some("GPT Broken Body".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("mock-openai:gpt-broken-body".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "openai-chat-broken-body").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .json(&json!({
            "model": "gpt-broken-body",
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send broken body request");
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs response");
    let item = logs["items"]
        .as_array()
        .and_then(|items| items.first())
        .expect("log item");
    assert_eq!(
        item["status_code"].as_i64(),
        Some(502),
        "body-read failure should be logged as 502, got {:?}",
        item["status_code"]
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_to_openai_non_stream_via_stream_materializes_and_converts_response() {
    let captures = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captures_for_route = Arc::clone(&captures);
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let captures = Arc::clone(&captures_for_route);
            async move {
                record_payload(&captures, &payload);
                assert_eq!(payload["stream"].as_bool(), Some(true));
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(
                        "data: {\"id\":\"chatcmpl_cross_via_stream\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-stream-only\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"cross\"},\"finish_reason\":null}]}\n\n\
data: {\"id\":\"chatcmpl_cross_via_stream\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-stream-only\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":2,\"total_tokens\":6}}\n\n\
data: [DONE]\n\n",
                    ))
                    .expect("build stream response")
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-stream-only".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-stream-only".to_string(),
            label: Some("GPT Stream Only".to_string()),
            non_stream_via_stream: Some(true),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(anthropic_routing) = config.endpoint_routing.get_mut("anthropic") {
        anthropic_routing.model_routes.insert(
            "claude-client".to_string(),
            "mock-openai:gpt-stream-only".to_string(),
        );
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-non-stream-via-stream").await;
    let client = reqwest::Client::new();

    let response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-client",
            "max_tokens": 64,
            "stream": false,
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send anthropic non-stream request")
        .json()
        .await
        .expect("decode anthropic materialized response");

    assert_eq!(response["type"].as_str(), Some("message"));
    assert_eq!(response["model"].as_str(), Some("claude-client"));
    assert_eq!(response["content"][0]["text"].as_str(), Some("cross"));
    assert_eq!(response["usage"]["input_tokens"].as_u64(), Some(4));
    assert_eq!(response["usage"]["output_tokens"].as_u64(), Some(2));

    let captured = captures.lock().expect("lock captures");
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0]["model"].as_str(), Some("gpt-stream-only"));
    assert_eq!(captured[0]["stream"].as_bool(), Some(true));
    drop(captured);

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_to_openai_non_stream_via_stream_surfaces_sse_error_event() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|AxumJson(payload): AxumJson<Value>| async move {
            assert_eq!(payload["stream"].as_bool(), Some(true));
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from(
                    "data:{\"text\":\"[DONE]\",\"error\":{\"error_msg\":\"Inference request route failed, try again later or request other model\",\"error_code\":\"InferHub.002002001.429\"},\"error_code\":\"InferHub.002002001.429\",\"error_msg\":\"Inference request route failed, try again later or request other model\"}\n\n",
                ))
                .expect("build sse error response")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("glm-stream-only".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "glm-stream-only".to_string(),
            label: Some("GLM Stream Only".to_string()),
            non_stream_via_stream: Some(true),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(anthropic_routing) = config.endpoint_routing.get_mut("anthropic") {
        anthropic_routing.model_routes.insert(
            "claude-sonnet-4-6".to_string(),
            "mock-openai:glm-stream-only".to_string(),
        );
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-non-stream-via-stream-sse-error").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 64,
            "stream": false,
            "messages": [{ "role": "user", "content": "Bash touch ../auto-mode-test.txt" }]
        }))
        .send()
        .await
        .expect("send anthropic non-stream request");
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: Value = response.json().await.expect("decode anthropic error");
    assert_eq!(body["type"].as_str(), Some("error"));
    assert_eq!(body["error"]["type"].as_str(), Some("api_error"));
    assert_eq!(
        body["error"]["message"].as_str(),
        Some("Inference request route failed, try again later or request other model")
    );
    assert!(
        !serde_json::to_string(&body)
            .expect("serialize body")
            .contains("failed to decode upstream JSON")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn claude_code_auto_mode_classifier_non_stream_via_stream_strips_thinking_blocks() {
    let captures = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captures_for_route = Arc::clone(&captures);
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let captures = Arc::clone(&captures_for_route);
            async move {
                record_payload(&captures, &payload);
                assert_eq!(payload["stream"].as_bool(), Some(true));
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(
                        "data: {\"id\":\"chatcmpl_classifier\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"glm-stream-only\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"reasoning_content\":\"hidden reasoning \"},\"finish_reason\":null}]}\n\n\
data: {\"id\":\"chatcmpl_classifier\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"glm-stream-only\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"must not leak\"},\"finish_reason\":null}]}\n\n\
data: {\"id\":\"chatcmpl_classifier\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"glm-stream-only\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"<block>no\"},\"finish_reason\":null}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":1,\"total_tokens\":11}}\n\n\
data: {\"id\":\"chatcmpl_classifier\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"glm-stream-only\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":1,\"total_tokens\":11}}\n\n\
data: [DONE]\n\n",
                    ))
                    .expect("build stream response")
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.store_request_payloads = Some(true);
    config.store_response_payloads = Some(true);
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("glm-stream-only".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "glm-stream-only".to_string(),
            label: Some("GLM Stream Only".to_string()),
            non_stream_via_stream: Some(true),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(anthropic_routing) = config.endpoint_routing.get_mut("anthropic") {
        anthropic_routing.model_routes.insert(
            "claude-sonnet-4-6".to_string(),
            "mock-openai:glm-stream-only".to_string(),
        );
    }

    let (home_dir, gateway_addr, gateway_handle, telemetry) =
        spawn_test_gateway_tracked(config, "claude-code-classifier-non-stream-via-stream").await;
    let client = reqwest::Client::new();

    let response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 64,
            "stream": false,
            "thinking": { "type": "disabled" },
            "stop_sequences": ["</block>"],
            "system": [{
                "type": "text",
                "text": "You are a security monitor for autonomous AI coding agents."
            }],
            "messages": [{ "role": "user", "content": "Bash touch ../auto-mode-test.txt" }]
        }))
        .send()
        .await
        .expect("send classifier request")
        .json()
        .await
        .expect("decode classifier response");

    assert_eq!(response["type"].as_str(), Some("message"));
    assert_eq!(response["model"].as_str(), Some("claude-sonnet-4-6"));
    let content = response["content"].as_array().expect("content blocks");
    assert_eq!(content.len(), 1);
    assert_eq!(content[0]["type"].as_str(), Some("text"));
    assert_eq!(content[0]["text"].as_str(), Some("<block>no"));
    assert!(
        !serde_json::to_string(&response)
            .expect("serialize response")
            .contains("hidden reasoning")
    );

    let captured = captures.lock().expect("lock captures");
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0]["model"].as_str(), Some("glm-stream-only"));
    assert_eq!(captured[0]["stream"].as_bool(), Some(true));
    // An unknown third-party model gets its original `max_tokens` back:
    // `max_completion_tokens` is only for confirmed reasoning families.
    assert_eq!(
        captured[0]["max_tokens"].as_u64(),
        Some(64),
        "unknown models must not receive a guessed max_completion_tokens rename"
    );
    assert!(captured[0].get("max_completion_tokens").is_none());
    drop(captured);

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs response");
    let item = logs["items"]
        .as_array()
        .and_then(|items| items.first())
        .expect("log item");
    assert_eq!(item["stream"].as_bool(), Some(false));

    let log_id = item["id"].as_i64().expect("log id");
    telemetry
        .flush()
        .await
        .expect("flush pending payload persistence");
    let detail: Value = client
        .get(format!("http://{gateway_addr}/api/logs/{log_id}"))
        .send()
        .await
        .expect("request log detail")
        .json()
        .await
        .expect("decode log detail");
    let payload = detail.get("payload").expect("payload object");
    let upstream_request_json: Value = serde_json::from_str(
        payload["upstream_request"]
            .as_str()
            .expect("upstream request payload"),
    )
    .expect("decode upstream request");
    assert_eq!(upstream_request_json["stream"].as_bool(), Some(true));

    let client_response_json: Value = serde_json::from_str(
        payload["client_response"]
            .as_str()
            .expect("client response payload"),
    )
    .expect("decode client response");
    assert_eq!(client_response_json["content"].as_array().unwrap().len(), 1);
    assert_eq!(
        client_response_json["content"][0]["text"].as_str(),
        Some("<block>no")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn claude_code_auto_mode_classifier_does_not_fallback_to_reasoning_text() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|AxumJson(payload): AxumJson<Value>| async move {
            assert_eq!(payload["stream"].as_bool(), Some(true));
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from(
                    "data: {\"id\":\"chatcmpl_classifier\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"glm-stream-only\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"reasoning_content\":\"classifier scratchpad\"},\"finish_reason\":null}]}\n\n\
data: {\"id\":\"chatcmpl_classifier\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"glm-stream-only\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
data: [DONE]\n\n",
                ))
                .expect("build stream response")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("glm-stream-only".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "glm-stream-only".to_string(),
            label: Some("GLM Stream Only".to_string()),
            non_stream_via_stream: Some(true),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(anthropic_routing) = config.endpoint_routing.get_mut("anthropic") {
        anthropic_routing.model_routes.insert(
            "claude-sonnet-4-6".to_string(),
            "mock-openai:glm-stream-only".to_string(),
        );
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "claude-code-classifier-no-reasoning-fallback").await;
    let client = reqwest::Client::new();

    let response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 64,
            "stream": false,
            "thinking": { "type": "disabled" },
            "stop_sequences": ["</block>"],
            "system": [{
                "type": "text",
                "text": "You are a security monitor for autonomous AI coding agents."
            }],
            "messages": [{ "role": "user", "content": "Bash touch ../auto-mode-test.txt" }]
        }))
        .send()
        .await
        .expect("send classifier request")
        .json()
        .await
        .expect("decode classifier response");

    assert_eq!(response["type"].as_str(), Some("message"));
    assert_eq!(response["content"].as_array().map(Vec::len), Some(0));
    assert!(
        !serde_json::to_string(&response)
            .expect("serialize response")
            .contains("classifier scratchpad")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_openai_chat_without_thinking_strips_reasoning_content() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|AxumJson(payload): AxumJson<Value>| async move {
            assert_eq!(payload["model"].as_str(), Some("glm-test"));
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "id": "chatcmpl_reasoning",
                        "object": "chat.completion",
                        "created": 1700000000,
                        "model": "glm-test",
                        "choices": [{
                            "index": 0,
                            "finish_reason": null,
                            "message": {
                                "role": "assistant",
                                "reasoning_content": "hidden reasoning",
                                "content": "正在生成 HTML 页面。"
                            }
                        }],
                        "usage": {
                            "prompt_tokens": 12,
                            "completion_tokens": 3,
                            "total_tokens": 15
                        }
                    })
                    .to_string(),
                ))
                .expect("build upstream response")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("glm-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "glm-test".to_string(),
            label: Some("GLM Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(anthropic_routing) = config.endpoint_routing.get_mut("anthropic") {
        anthropic_routing.model_routes.insert(
            "claude-sonnet-4-6".to_string(),
            "mock-openai:glm-test".to_string(),
        );
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-chat-strip-reasoning").await;
    let client = reqwest::Client::new();

    let response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 128,
            "messages": [{ "role": "user", "content": "create the html" }]
        }))
        .send()
        .await
        .expect("send anthropic request")
        .json()
        .await
        .expect("decode response");

    let content = response["content"].as_array().expect("content blocks");
    assert_eq!(content.len(), 1);
    assert_eq!(content[0]["type"].as_str(), Some("text"));
    assert_eq!(content[0]["text"].as_str(), Some("正在生成 HTML 页面。"));
    assert_eq!(response["stop_reason"].as_str(), Some("end_turn"));
    assert!(
        !serde_json::to_string(&response)
            .expect("serialize response")
            .contains("hidden reasoning")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_openai_chat_without_thinking_falls_back_when_only_reasoning_content_remains() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "id": "chatcmpl_reasoning_only",
                        "object": "chat.completion",
                        "created": 1700000000,
                        "model": "glm-test",
                        "choices": [{
                            "index": 0,
                            "finish_reason": null,
                            "message": {
                                "role": "assistant",
                                "reasoning_content": "I should create the HTML file now."
                            }
                        }],
                        "usage": {
                            "prompt_tokens": 0,
                            "completion_tokens": 0,
                            "total_tokens": 0
                        }
                    })
                    .to_string(),
                ))
                .expect("build upstream response")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("glm-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "glm-test".to_string(),
            label: Some("GLM Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(anthropic_routing) = config.endpoint_routing.get_mut("anthropic") {
        anthropic_routing.model_routes.insert(
            "claude-sonnet-4-6".to_string(),
            "mock-openai:glm-test".to_string(),
        );
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-chat-reasoning-only-fallback").await;
    let client = reqwest::Client::new();

    let response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 128,
            "messages": [{ "role": "user", "content": "create the html" }]
        }))
        .send()
        .await
        .expect("send anthropic request")
        .json()
        .await
        .expect("decode response");

    let content = response["content"].as_array().expect("content blocks");
    assert_eq!(content.len(), 1);
    assert_eq!(content[0]["type"].as_str(), Some("text"));
    assert_eq!(
        content[0]["text"].as_str(),
        Some("I should create the HTML file now.")
    );
    assert_eq!(response["stop_reason"].as_str(), Some("end_turn"));

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_openai_chat_non_stream_via_stream_without_thinking_strips_reasoning_content() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|AxumJson(payload): AxumJson<Value>| async move {
            assert_eq!(payload["stream"].as_bool(), Some(true));
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from(
                    "data: {\"id\":\"chatcmpl_reasoning\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"glm-stream-only\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"reasoning_content\":\"hidden stream reasoning\"},\"finish_reason\":null}]}\n\n\
data: {\"id\":\"chatcmpl_reasoning\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"glm-stream-only\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"正在生成 HTML 页面。\"},\"finish_reason\":null}],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":3,\"total_tokens\":15}}\n\n\
data: {\"id\":\"chatcmpl_reasoning\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"glm-stream-only\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
data: [DONE]\n\n",
                ))
                .expect("build upstream stream")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("glm-stream-only".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "glm-stream-only".to_string(),
            label: Some("GLM Stream Only".to_string()),
            non_stream_via_stream: Some(true),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(anthropic_routing) = config.endpoint_routing.get_mut("anthropic") {
        anthropic_routing.model_routes.insert(
            "claude-sonnet-4-6".to_string(),
            "mock-openai:glm-stream-only".to_string(),
        );
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-chat-materialized-strip-reasoning").await;
    let client = reqwest::Client::new();

    let response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 128,
            "stream": false,
            "messages": [{ "role": "user", "content": "create the html" }]
        }))
        .send()
        .await
        .expect("send anthropic request")
        .json()
        .await
        .expect("decode response");

    let content = response["content"].as_array().expect("content blocks");
    assert_eq!(content.len(), 1);
    assert_eq!(content[0]["type"].as_str(), Some("text"));
    assert_eq!(content[0]["text"].as_str(), Some("正在生成 HTML 页面。"));
    assert!(
        !serde_json::to_string(&response)
            .expect("serialize response")
            .contains("hidden stream reasoning")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_openai_chat_non_stream_via_stream_without_thinking_falls_back_when_only_reasoning_content_remains()
 {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|AxumJson(payload): AxumJson<Value>| async move {
            assert_eq!(payload["stream"].as_bool(), Some(true));
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from(
                    "data: {\"id\":\"chatcmpl_reasoning_only\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"glm-stream-only\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"reasoning_content\":\"I should create the HTML file now.\"},\"finish_reason\":null}]}\n\n\
data: {\"id\":\"chatcmpl_reasoning_only\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"glm-stream-only\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":0,\"completion_tokens\":0,\"total_tokens\":0}}\n\n\
data: [DONE]\n\n",
                ))
                .expect("build upstream stream")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("glm-stream-only".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "glm-stream-only".to_string(),
            label: Some("GLM Stream Only".to_string()),
            non_stream_via_stream: Some(true),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(anthropic_routing) = config.endpoint_routing.get_mut("anthropic") {
        anthropic_routing.model_routes.insert(
            "claude-sonnet-4-6".to_string(),
            "mock-openai:glm-stream-only".to_string(),
        );
    }

    let (home_dir, gateway_addr, gateway_handle) = spawn_test_gateway(
        config,
        "anthropic-openai-chat-materialized-reasoning-only-fallback",
    )
    .await;
    let client = reqwest::Client::new();

    let response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 128,
            "stream": false,
            "messages": [{ "role": "user", "content": "create the html" }]
        }))
        .send()
        .await
        .expect("send anthropic request")
        .json()
        .await
        .expect("decode response");

    let content = response["content"].as_array().expect("content blocks");
    assert_eq!(content.len(), 1);
    assert_eq!(content[0]["type"].as_str(), Some("text"));
    assert_eq!(
        content[0]["text"].as_str(),
        Some("I should create the HTML file now.")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_openai_chat_with_thinking_preserves_reasoning_content() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "id": "chatcmpl_reasoning",
                        "object": "chat.completion",
                        "created": 1700000000,
                        "model": "glm-test",
                        "choices": [{
                            "index": 0,
                            "finish_reason": "stop",
                            "message": {
                                "role": "assistant",
                                "reasoning_content": "visible reasoning",
                                "content": "done"
                            }
                        }],
                        "usage": {
                            "prompt_tokens": 12,
                            "completion_tokens": 3,
                            "total_tokens": 15
                        }
                    })
                    .to_string(),
                ))
                .expect("build upstream response")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("glm-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "glm-test".to_string(),
            label: Some("GLM Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(anthropic_routing) = config.endpoint_routing.get_mut("anthropic") {
        anthropic_routing.model_routes.insert(
            "claude-sonnet-4-6".to_string(),
            "mock-openai:glm-test".to_string(),
        );
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-chat-preserve-reasoning").await;
    let client = reqwest::Client::new();

    let response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 128,
            "thinking": { "type": "enabled", "budget_tokens": 1024 },
            "messages": [{ "role": "user", "content": "create the html" }]
        }))
        .send()
        .await
        .expect("send anthropic request")
        .json()
        .await
        .expect("decode response");

    let content = response["content"].as_array().expect("content blocks");
    assert!(
        content
            .iter()
            .any(|block| block["type"].as_str() == Some("thinking")
                && block["thinking"].as_str() == Some("visible reasoning"))
    );
    assert!(
        content
            .iter()
            .any(|block| block["type"].as_str() == Some("text")
                && block["text"].as_str() == Some("done"))
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn openai_responses_non_stream_routes_unregistered_target_model() {
    let captures = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captures_for_route = Arc::clone(&captures);
    let upstream = Router::new().route(
        "/v1/responses",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let captures = Arc::clone(&captures_for_route);
            async move {
                record_payload(&captures, &payload);
                Json(json!({
                    "id": "resp_route",
                    "object": "response",
                    "status": "completed",
                    "model": payload.get("model").cloned().unwrap_or(Value::Null),
                    "output_text": "routed",
                    "output": [{
                        "type": "message",
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": "routed" }]
                    }],
                    "usage": {
                        "input_tokens": 3,
                        "output_tokens": 1,
                        "total_tokens": 4
                    }
                }))
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai-responses".to_string(),
        label: "Mock OpenAI Responses".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai-responses".to_string()),
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.model_routes.insert(
            "client-model-a".to_string(),
            "mock-openai-responses:upstream-model-b".to_string(),
        );
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "openai-responses-route-model-rewrite").await;
    let client = reqwest::Client::new();

    let response: Value = client
        .post(format!("http://{gateway_addr}/openai/v1/responses"))
        .json(&json!({
            "model": "client-model-a",
            "stream": false,
            "input": "hello"
        }))
        .send()
        .await
        .expect("send non-stream responses request")
        .json()
        .await
        .expect("decode responses response");

    assert_eq!(response["model"].as_str(), Some("upstream-model-b"));

    let captured = captures.lock().expect("lock captures");
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0]["model"].as_str(), Some("upstream-model-b"));
    assert_eq!(captured[0]["stream"].as_bool(), Some(false));
    drop(captured);

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

/// Strict upstream gate for the P0 wire-shape bug: the official Responses API
/// rejects Chat-Completions-style nested function tools and tool choices. This
/// mock validates the outbound JSON rather than returning a canned 200, so a
/// regression fails the proxy request itself.
#[tokio::test]
async fn anthropic_to_openai_responses_sends_flat_function_tools() {
    let captures = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captures_for_route = Arc::clone(&captures);
    let upstream = Router::new().route(
        "/v1/responses",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let captures = Arc::clone(&captures_for_route);
            async move {
                record_payload(&captures, &payload);
                let tools_valid =
                    payload
                        .get("tools")
                        .and_then(Value::as_array)
                        .is_some_and(|tools| {
                            tools.iter().all(|tool| {
                                tool.get("type").and_then(Value::as_str) == Some("function")
                                    && tool.get("name").and_then(Value::as_str).is_some()
                                    && tool.get("function").is_none()
                                    && tool.get("strict") == Some(&Value::Bool(false))
                                    && tool
                                        .get("parameters")
                                        .and_then(|parameters| parameters.get("type"))
                                        .and_then(Value::as_str)
                                        == Some("object")
                            })
                        });
                let choice_valid = payload.get("tool_choice")
                    == Some(&json!({ "type": "function", "name": "lookup" }));
                if !tools_valid || !choice_valid {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": "invalid Responses tool wire shape" })),
                    )
                        .into_response();
                }
                Json(json!({
                    "id": "resp_tools",
                    "object": "response",
                    "status": "completed",
                    "output_text": "tool ok",
                    "output": [{
                        "type": "message",
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": "tool ok" }]
                    }],
                    "usage": { "input_tokens": 5, "output_tokens": 2, "total_tokens": 7 }
                }))
                .into_response()
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai-responses".to_string(),
        label: "Mock OpenAI Responses".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai-responses".to_string()),
        default_model: Some("gpt-responses-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-responses-test".to_string(),
            label: Some("GPT Responses Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(anthropic) = config.endpoint_routing.get_mut("anthropic") {
        anthropic.defaults.completion =
            Some("mock-openai-responses:gpt-responses-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "responses-flat-tools").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/anthropic/v1/messages"))
        .json(&json!({
            "model": "claude-test",
            "max_tokens": 128,
            "messages": [{ "role": "user", "content": "Call lookup with query hello." }],
            "tools": [{
                "name": "lookup",
                "description": "Look up a value",
                "input_schema": {
                    "type": "object",
                    "properties": { "query": { "type": "string" } },
                    "required": ["query"]
                }
            }],
            "tool_choice": { "type": "tool", "name": "lookup" },
            "stream": false
        }))
        .send()
        .await
        .expect("send anthropic request to responses provider");
    assert_eq!(response.status(), StatusCode::OK);

    let captured = captures.lock().expect("lock captures");
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0]["tools"][0]["type"], json!("function"));
    assert_eq!(captured[0]["tools"][0]["name"], json!("lookup"));
    assert_eq!(captured[0]["tools"][0]["strict"], json!(false));
    assert!(captured[0]["tools"][0].get("function").is_none());
    assert_eq!(
        captured[0]["tool_choice"],
        json!({ "type": "function", "name": "lookup" })
    );
    drop(captured);

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_endpoint_accepts_bearer_auth_for_gateway_api_keys() {
    let upstream = Router::new().route("/v1/messages", post(mock_anthropic_test));
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-anthropic".to_string(),
        label: "Mock Anthropic".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("anthropic".to_string()),
        default_model: Some("claude-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-test".to_string(),
            label: Some("Claude Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("claude-test".to_string());
    if let Some(anthropic) = config.endpoint_routing.get_mut("anthropic") {
        anthropic.defaults.completion = Some("claude-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-bearer-auth").await;
    let client = reqwest::Client::new();

    let created_key: Value = client
        .post(format!("http://{gateway_addr}/api/keys"))
        .json(&json!({ "name": "anthropic-bearer" }))
        .send()
        .await
        .expect("create api key")
        .json()
        .await
        .expect("decode created api key");
    let api_key = created_key
        .get("key")
        .and_then(Value::as_str)
        .expect("created key");

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("authorization", format!("Bearer {api_key}"))
        .json(&json!({
            "model": "claude-test",
            "max_tokens": 64,
            "messages": [{
                "role": "user",
                "content": [{ "type": "text", "text": "hello" }]
            }]
        }))
        .send()
        .await
        .expect("send bearer-auth anthropic request");
    assert_eq!(response.status(), StatusCode::OK);

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_count_tokens_accounts_for_schema_keys_and_structure() {
    let config = GatewayConfig::default();
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-count-tokens-schema-keys").await;
    let client = reqwest::Client::new();

    let base_request = json!({
        "model": "claude-client",
        "messages": [{ "role": "user", "content": "hello" }]
    });
    let tool_request = json!({
        "model": "claude-client",
        "messages": [{ "role": "user", "content": "hello" }],
        "tools": [{
            "name": "Write",
            "description": "Write text to a file.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": {
                        "type": "string",
                        "description": "The path where the file should be written."
                    },
                    "content": {
                        "type": "string",
                        "description": "The full file content."
                    }
                },
                "required": ["file_path", "content"]
            }
        }]
    });

    let base_response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages/count_tokens"))
        .json(&base_request)
        .send()
        .await
        .expect("send base count_tokens request")
        .json()
        .await
        .expect("decode base count_tokens response");
    let tool_response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages/count_tokens"))
        .json(&tool_request)
        .send()
        .await
        .expect("send tool count_tokens request")
        .json()
        .await
        .expect("decode tool count_tokens response");

    let base_tokens = base_response["input_tokens"]
        .as_u64()
        .expect("base token estimate");
    let tool_tokens = tool_response["input_tokens"]
        .as_u64()
        .expect("tool token estimate");
    assert!(
        tool_tokens > base_tokens + 50,
        "tool schema keys and structure should materially increase token estimate: base={base_tokens}, tool={tool_tokens}"
    );

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_count_tokens_does_not_count_base64_attachment_payloads() {
    let config = GatewayConfig::default();
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-count-tokens-attachments").await;
    let client = reqwest::Client::new();

    // A single screenshot-sized base64 payload would otherwise be counted at
    // len/3 — hundreds of thousands of tokens — and force clients such as
    // Claude Code to compact long before the real context is full.
    let image_data = "A".repeat(600_000);
    let request = json!({
        "model": "claude-client",
        "messages": [{
            "role": "user",
            "content": [
                { "type": "text", "text": "look at this" },
                {
                    "type": "image",
                    "source": {
                        "type": "base64",
                        "media_type": "image/png",
                        "data": image_data
                    }
                }
            ]
        }]
    });

    let response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages/count_tokens"))
        .json(&request)
        .send()
        .await
        .expect("send image count_tokens request")
        .json()
        .await
        .expect("decode image count_tokens response");
    let tokens = response["input_tokens"]
        .as_u64()
        .expect("image token estimate");

    assert!(
        tokens < 10_000,
        "base64 attachment payload must not inflate count_tokens: {tokens}"
    );

    // A multi-page PDF must scale with its payload instead of collapsing to
    // the small-document floor, otherwise clients with long PDFs skip
    // compaction and then hit the upstream context limit.
    let pdf_document = json!({
        "model": "claude-client",
        "messages": [{
            "role": "user",
            "content": [{
                "type": "document",
                "source": {
                    "type": "base64",
                    "media_type": "application/pdf",
                    "data": "A".repeat(4_000_000)
                }
            }]
        }]
    });
    let pdf_response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages/count_tokens"))
        .json(&pdf_document)
        .send()
        .await
        .expect("send pdf count_tokens request")
        .json()
        .await
        .expect("decode pdf count_tokens response");
    let pdf_tokens = pdf_response["input_tokens"]
        .as_u64()
        .expect("pdf token estimate");
    assert!(
        (40_000..200_000).contains(&pdf_tokens),
        "multi-page PDF should scale with payload size: {pdf_tokens}"
    );

    // A text document keeps its body in `source.data` — it must be counted as
    // text, not charged the flat document estimate.
    let text_document = json!({
        "model": "claude-client",
        "messages": [{
            "role": "user",
            "content": [{
                "type": "document",
                "source": {
                    "type": "text",
                    "media_type": "text/plain",
                    "data": "x".repeat(9_000)
                }
            }]
        }]
    });
    let text_document_response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages/count_tokens"))
        .json(&text_document)
        .send()
        .await
        .expect("send text document count_tokens request")
        .json()
        .await
        .expect("decode text document count_tokens response");
    let text_document_tokens = text_document_response["input_tokens"]
        .as_u64()
        .expect("text document token estimate");
    assert!(
        text_document_tokens >= 3_000,
        "text document body must be counted as text: {text_document_tokens}"
    );

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_count_tokens_does_not_count_reasoning_envelopes_as_text() {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};

    let config = GatewayConfig::default();
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-count-tokens-reasoning-envelope").await;
    let client = reqwest::Client::new();

    let envelope = |encrypted_len: usize| {
        let payload = json!({
            "v": 1,
            "item": {
                "type": "reasoning",
                "encrypted_content": "A".repeat(encrypted_len),
                "summary": [{ "type": "summary_text", "text": "brief" }]
            }
        });
        format!(
            "ccgw-r1.{}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap())
        )
    };
    let messages: Vec<Value> = (0..30)
        .map(|_| {
            json!({
                "role": "assistant",
                "content": [{
                    "type": "thinking",
                    "thinking": "",
                    "signature": envelope(7_000)
                }]
            })
        })
        .collect();

    let response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages/count_tokens"))
        .json(&json!({ "model": "claude-client", "messages": messages }))
        .send()
        .await
        .expect("send reasoning-envelope count_tokens request")
        .json()
        .await
        .expect("decode reasoning-envelope count_tokens response");
    let tokens = response["input_tokens"]
        .as_u64()
        .expect("reasoning-envelope token estimate");

    assert!(
        tokens < 60_000,
        "opaque envelopes must not alone clear the default compaction threshold: {tokens}"
    );
    assert!(
        tokens > 1_000,
        "opaque reasoning still carries a bounded cost: {tokens}"
    );

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn custom_count_tokens_does_not_count_reasoning_envelopes_as_text() {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};

    let mut config = GatewayConfig::default();
    config.custom_endpoints = vec![cc_gw_core::config::CustomEndpointConfig {
        id: "team".to_string(),
        label: "Team".to_string(),
        paths: vec![cc_gw_core::config::EndpointPathConfig {
            path: "/team".to_string(),
            protocol: "anthropic".to_string(),
        }],
        enabled: Some(true),
        ..cc_gw_core::config::CustomEndpointConfig::default()
    }];
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "custom-count-tokens-reasoning-envelope").await;
    let client = reqwest::Client::new();

    let envelope = |encrypted_len: usize| {
        let payload = json!({
            "v": 1,
            "item": {
                "type": "reasoning",
                "encrypted_content": "A".repeat(encrypted_len),
                "summary": []
            }
        });
        format!(
            "ccgw-r1.{}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap())
        )
    };
    let messages: Vec<Value> = (0..30)
        .map(|_| {
            json!({
                "role": "assistant",
                "content": [{
                    "type": "thinking",
                    "thinking": "",
                    "signature": envelope(7_000)
                }]
            })
        })
        .collect();

    let response: Value = client
        .post(format!(
            "http://{gateway_addr}/team/v1/messages/count_tokens"
        ))
        .json(&json!({ "model": "claude-client", "messages": messages }))
        .send()
        .await
        .expect("send custom reasoning-envelope count_tokens request")
        .json()
        .await
        .expect("decode custom reasoning-envelope count_tokens response");
    let tokens = response["input_tokens"]
        .as_u64()
        .expect("custom reasoning-envelope token estimate");

    assert!(
        tokens < 60_000,
        "custom count_tokens must not charge opaque envelopes as text: {tokens}"
    );
    assert!(
        tokens > 1_000,
        "opaque reasoning still carries a bounded cost: {tokens}"
    );

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn api_version_check_reports_update_state_from_registry() {
    let current_version = env!("CARGO_PKG_VERSION");
    let latest_version = "999.0.0";
    let registry = Router::new().fallback(get(move || async move {
        Json(json!({
            "dist-tags": {
                "latest": latest_version
            },
            "time": {
                latest_version: "2026-03-30T03:45:32.000Z"
            }
        }))
    }));
    let (registry_addr, registry_handle) = spawn_router(registry).await;

    let paths = test_paths("version-check");
    initialize_database(&paths.db_path).expect("init db");
    let mut state = build_test_state(GatewayConfig::default(), paths.clone(), None);
    state.version_check_registry_base_url = format!("http://{registry_addr}");

    let (gateway_addr, gateway_handle) = spawn_router(build_router(state)).await;
    let client = reqwest::Client::new();

    let response: Value = client
        .get(format!("http://{gateway_addr}/api/version/check"))
        .send()
        .await
        .expect("request version check")
        .json()
        .await
        .expect("decode version check");

    assert_eq!(
        response.get("currentVersion").and_then(Value::as_str),
        Some(current_version)
    );
    assert_eq!(
        response.get("latestVersion").and_then(Value::as_str),
        Some(latest_version)
    );
    // Channel reflects the running build's prerelease identifier (e.g. a
    // 0.9.0-beta.0 build reports "beta"); assert the derived value rather than
    // a hardcoded "latest" so the test holds across release/ prerelease builds.
    let expected_channel = admin_routes::update_channel_for_version(current_version);
    assert_eq!(
        response.get("channel").and_then(Value::as_str),
        Some(expected_channel.as_str())
    );
    assert_eq!(
        response.get("updateAvailable").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        response.get("publishedAt").and_then(Value::as_str),
        Some("2026-03-30T03:45:32.000Z")
    );

    gateway_handle.abort();
    registry_handle.abort();
    let _ = stdfs::remove_dir_all(paths.home_dir);
}

#[tokio::test]
async fn api_version_check_reports_manual_upgrade_for_unmanaged_installs() {
    let latest_version = "999.0.0";
    let registry = Router::new().fallback(get(move || async move {
        Json(json!({
            "dist-tags": { "latest": latest_version },
            "time": { latest_version: "2026-03-30T03:45:32.000Z" }
        }))
    }));
    let (registry_addr, registry_handle) = spawn_router(registry).await;

    let paths = test_paths("version-check-manual");
    initialize_database(&paths.db_path).expect("init db");
    let mut state = build_test_state(GatewayConfig::default(), paths.clone(), None);
    state.version_check_registry_base_url = format!("http://{registry_addr}");

    let (gateway_addr, gateway_handle) = spawn_router(build_router(state)).await;
    let client = reqwest::Client::new();
    let response: Value = client
        .get(format!("http://{gateway_addr}/api/version/check"))
        .send()
        .await
        .expect("request version check")
        .json()
        .await
        .expect("decode version check");

    assert_eq!(
        response.get("upgradeMode").and_then(Value::as_str),
        Some("unsupported")
    );
    assert_eq!(
        response.get("upgradeReason").and_then(Value::as_str),
        Some("not-launched-by-cli")
    );
    let manual_command = response
        .get("manualCommand")
        .and_then(Value::as_str)
        .expect("manual command");
    assert!(
        manual_command.contains(&format!("npm install -g @chenpu17/cc-gw@{latest_version}")),
        "unexpected manual command: {manual_command}"
    );
    assert!(
        manual_command.ends_with("&& cc-gw restart"),
        "manual command must restart the service: {manual_command}"
    );

    let upgrade_response = client
        .post(format!("http://{gateway_addr}/api/version/upgrade"))
        .send()
        .await
        .expect("request upgrade");
    assert_eq!(upgrade_response.status(), reqwest::StatusCode::CONFLICT);

    let status: Value = client
        .get(format!("http://{gateway_addr}/api/version/upgrade/status"))
        .send()
        .await
        .expect("request upgrade status")
        .json()
        .await
        .expect("decode upgrade status");
    assert_eq!(status.get("phase").and_then(Value::as_str), Some("idle"));
    assert_eq!(status.get("stale").and_then(Value::as_bool), Some(false));
    assert_eq!(
        status.get("upgradeMode").and_then(Value::as_str),
        Some("unsupported")
    );

    gateway_handle.abort();
    registry_handle.abort();
    let _ = stdfs::remove_dir_all(paths.home_dir);
}

#[cfg(unix)]
fn write_fake_upgrade_helper(paths: &GatewayPaths) -> std::path::PathBuf {
    let helper_script = paths.home_dir.join("fake-upgrade-helper.sh");
    stdfs::write(
        &helper_script,
        r#"#!/bin/sh
state=""
target=""
from=""
home=""
id=""
server_pid=""
probe_port=""
protocol=""
for arg in "$@"; do
  case "$arg" in
    --from-server) from_server=1 ;;
  esac
done
while [ $# -gt 0 ]; do
  case "$1" in
    --state-file) shift; state="$1" ;;
    --target) shift; target="$1" ;;
    --from-version) shift; from="$1" ;;
    --home) shift; home="$1" ;;
    --id) shift; id="$1" ;;
    --server-pid) shift; server_pid="$1" ;;
    --port) shift; probe_port="$1" ;;
    --protocol) shift; protocol="$1" ;;
  esac
  shift
done
# The server must pass the full helper contract; fail loudly otherwise so a
# regression (dropped flag, wrong env) cannot pass these tests vacuously.
[ -n "$from_server" ] || { echo "missing --from-server" >&2; exit 2; }
[ -n "$state" ] || { echo "missing --state-file" >&2; exit 3; }
[ -n "$target" ] || { echo "missing --target" >&2; exit 4; }
[ -n "$from" ] || { echo "missing --from-version" >&2; exit 5; }
[ -n "$id" ] || { echo "missing --id" >&2; exit 6; }
[ -n "$home" ] && [ -n "$CC_GW_HOME" ] || { echo "missing --home/CC_GW_HOME" >&2; exit 7; }
case "$server_pid" in
  ''|*[!0-9]*) echo "missing or invalid --server-pid" >&2; exit 8 ;;
esac
case "$probe_port" in
  ''|*[!0-9]*) echo "missing or invalid --port" >&2; exit 9 ;;
esac
case "$protocol" in
  http|https) ;;
  *) echo "missing or invalid --protocol" >&2; exit 10 ;;
esac
# Keep the run "in progress" long enough for concurrency assertions.
sleep 1
printf '{"id":"%s","phase":"succeeded","fromVersion":"%s","toVersion":"%s","updatedAt":%s}\n' "$id" "$from" "$target" "$(date +%s000)" > "$state"
"#,
    )
    .expect("write helper script");
    helper_script
}

#[cfg(unix)]
fn test_upgrade_context(paths: &GatewayPaths, helper_script: std::path::PathBuf) -> UpgradeContext {
    UpgradeContext {
        cli_path: Some(helper_script),
        node_bin: Some(std::path::PathBuf::from("/bin/sh")),
        service_mode: "daemon".to_string(),
        install_method: Some("npm-global".to_string()),
        install_writable: true,
        state_path: paths.home_dir.join("upgrade-state.json"),
        log_dir: paths.log_dir.clone(),
        drain_timeout: std::time::Duration::from_millis(500),
        shutdown_grace: std::time::Duration::from_millis(100),
    }
}

#[test]
fn upgrade_state_requests_drain_only_for_fresh_draining_phase() {
    let now = 1_760_000_000_000_i64;
    let pid = 4321_u32;
    let token = "instance-token";
    assert!(upgrade_state_requests_drain(
        &json!({ "phase": "draining", "updatedAt": now }),
        now,
        pid,
        token
    ));
    assert!(upgrade_state_requests_drain(
        &json!({ "phase": "draining", "updatedAt": now + 500 }),
        now,
        pid,
        token
    ));
    // A leftover state file from before this process started must be ignored.
    assert!(!upgrade_state_requests_drain(
        &json!({ "phase": "draining", "updatedAt": now - 1 }),
        now,
        pid,
        token
    ));
    assert!(!upgrade_state_requests_drain(
        &json!({ "phase": "installing", "updatedAt": now }),
        now,
        pid,
        token
    ));
    assert!(!upgrade_state_requests_drain(
        &json!({ "updatedAt": now }),
        now,
        pid,
        token
    ));
    assert!(!upgrade_state_requests_drain(
        &json!({ "phase": "draining", "updatedAt": "bad" }),
        now,
        pid,
        token
    ));
    // When the state names its gateway instance, the instance token wins over
    // wall-clock checks: a run started before a backward clock step still
    // drains, and another gateway sharing the same home directory is never
    // stopped even if its PID happens to match.
    assert!(upgrade_state_requests_drain(
        &json!({ "phase": "draining", "updatedAt": now - 1, "instanceToken": token }),
        now,
        pid,
        token
    ));
    assert!(!upgrade_state_requests_drain(
        &json!({ "phase": "draining", "updatedAt": now, "instanceToken": "other" }),
        now,
        pid,
        token
    ));
    assert!(!upgrade_state_requests_drain(
        &json!({ "phase": "draining", "updatedAt": now, "instanceToken": "other", "serverPid": pid }),
        now,
        pid,
        token
    ));
    // Token-less states (e.g. written by an older helper) fall back to the PID.
    assert!(upgrade_state_requests_drain(
        &json!({ "phase": "draining", "updatedAt": now - 1, "serverPid": pid }),
        now,
        pid,
        token
    ));
    assert!(!upgrade_state_requests_drain(
        &json!({ "phase": "draining", "updatedAt": now, "serverPid": pid + 1 }),
        now,
        pid,
        token
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn api_version_upgrade_ignores_stale_state_and_reports_it() {
    let latest_version = "999.0.0";
    let registry = Router::new().fallback(get(move || async move {
        Json(json!({
            "dist-tags": { "latest": latest_version },
            "time": {}
        }))
    }));
    let (registry_addr, registry_handle) = spawn_router(registry).await;

    let paths = test_paths("version-upgrade-stale");
    initialize_database(&paths.db_path).expect("init db");
    let helper_script = write_fake_upgrade_helper(&paths);
    let state_path = paths.home_dir.join("upgrade-state.json");
    let stale_updated_at = chrono::Utc::now().timestamp_millis() - 11 * 60 * 1000;
    stdfs::write(
        &state_path,
        serde_json::to_vec(&json!({
            "id": "crashed-run",
            "phase": "preparing",
            "updatedAt": stale_updated_at
        }))
        .expect("encode stale state"),
    )
    .expect("write stale state");

    let mut state = build_test_state(GatewayConfig::default(), paths.clone(), None);
    state.version_check_registry_base_url = format!("http://{registry_addr}");
    state.upgrade = Arc::new(test_upgrade_context(&paths, helper_script));
    let (gateway_addr, gateway_handle) = spawn_router(build_router(state)).await;
    let client = reqwest::Client::new();

    let status: Value = client
        .get(format!("http://{gateway_addr}/api/version/upgrade/status"))
        .send()
        .await
        .expect("request upgrade status")
        .json()
        .await
        .expect("decode upgrade status");
    assert_eq!(
        status.get("phase").and_then(Value::as_str),
        Some("preparing")
    );
    assert_eq!(status.get("stale").and_then(Value::as_bool), Some(true));

    // A stuck helper must not block a fresh upgrade attempt.
    let response = client
        .post(format!("http://{gateway_addr}/api/version/upgrade"))
        .send()
        .await
        .expect("request upgrade after stale state");
    assert_eq!(response.status(), reqwest::StatusCode::ACCEPTED);

    gateway_handle.abort();
    registry_handle.abort();
    let _ = stdfs::remove_dir_all(paths.home_dir);
}

#[cfg(unix)]
#[tokio::test]
async fn api_version_upgrade_spawns_helper_and_tracks_state() {
    let latest_version = "999.0.0";
    let registry = Router::new().fallback(get(move || async move {
        Json(json!({
            "dist-tags": { "latest": latest_version },
            "time": {}
        }))
    }));
    let (registry_addr, registry_handle) = spawn_router(registry).await;

    let paths = test_paths("version-upgrade");
    initialize_database(&paths.db_path).expect("init db");
    let helper_script = write_fake_upgrade_helper(&paths);

    let mut state = build_test_state(GatewayConfig::default(), paths.clone(), None);
    state.version_check_registry_base_url = format!("http://{registry_addr}");
    state.upgrade = Arc::new(test_upgrade_context(&paths, helper_script));

    let (gateway_addr, gateway_handle) = spawn_router(build_router(state)).await;
    let client = reqwest::Client::new();

    // A bodyless cross-site POST must not be able to install code and restart
    // the gateway (web auth is disabled in the default config).
    let cross_site = client
        .post(format!("http://{gateway_addr}/api/version/upgrade"))
        .header("sec-fetch-site", "cross-site")
        .send()
        .await
        .expect("send cross-site upgrade request");
    assert_eq!(cross_site.status(), StatusCode::FORBIDDEN);
    let cross_origin = client
        .post(format!("http://{gateway_addr}/api/version/upgrade"))
        .header(header::ORIGIN, "http://evil.example")
        .send()
        .await
        .expect("send cross-origin upgrade request");
    assert_eq!(cross_origin.status(), StatusCode::FORBIDDEN);

    let response = client
        .post(format!("http://{gateway_addr}/api/version/upgrade"))
        .send()
        .await
        .expect("request upgrade");
    assert_eq!(response.status(), reqwest::StatusCode::ACCEPTED);
    let started: Value = response.json().await.expect("decode upgrade start");
    assert_eq!(
        started.get("toVersion").and_then(Value::as_str),
        Some(latest_version)
    );
    assert_eq!(
        started.get("fromVersion").and_then(Value::as_str),
        Some(env!("CARGO_PKG_VERSION"))
    );

    let mut phase = String::new();
    for _ in 0..100 {
        let status: Value = client
            .get(format!("http://{gateway_addr}/api/version/upgrade/status"))
            .send()
            .await
            .expect("request upgrade status")
            .json()
            .await
            .expect("decode upgrade status");
        phase = status
            .get("phase")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if phase == "succeeded" {
            assert_eq!(
                status.get("upgradeMode").and_then(Value::as_str),
                Some("auto")
            );
            let state = status.get("state").expect("upgrade state");
            assert_eq!(
                state.get("fromVersion").and_then(Value::as_str),
                Some(env!("CARGO_PKG_VERSION"))
            );
            assert_eq!(
                state.get("toVersion").and_then(Value::as_str),
                Some(latest_version)
            );
            assert_eq!(state.get("error").and_then(Value::as_str), None);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(phase, "succeeded", "helper did not report success");

    gateway_handle.abort();
    registry_handle.abort();
    let _ = stdfs::remove_dir_all(paths.home_dir);
}

#[cfg(unix)]
#[tokio::test]
async fn api_version_upgrade_rejects_concurrent_start() {
    let registry = Router::new().fallback(get(|| async {
        Json(json!({
            "dist-tags": { "latest": "999.0.0" },
            "time": {}
        }))
    }));
    let (registry_addr, registry_handle) = spawn_router(registry).await;

    let paths = test_paths("version-upgrade-concurrent");
    initialize_database(&paths.db_path).expect("init db");
    let helper_script = write_fake_upgrade_helper(&paths);
    let mut state = build_test_state(GatewayConfig::default(), paths.clone(), None);
    state.version_check_registry_base_url = format!("http://{registry_addr}");
    state.upgrade = Arc::new(test_upgrade_context(&paths, helper_script));
    let (gateway_addr, gateway_handle) = spawn_router(build_router(state)).await;
    let client = reqwest::Client::new();

    let post = || {
        let client = client.clone();
        let url = format!("http://{gateway_addr}/api/version/upgrade");
        async move {
            client
                .post(url)
                .send()
                .await
                .expect("request upgrade")
                .status()
        }
    };
    let (first, second) = tokio::join!(post(), post());
    let mut statuses = [first, second];
    statuses.sort_by_key(|status| status.as_u16());
    assert_eq!(
        statuses,
        [reqwest::StatusCode::ACCEPTED, reqwest::StatusCode::CONFLICT],
        "exactly one concurrent upgrade request must win"
    );

    gateway_handle.abort();
    registry_handle.abort();
    let _ = stdfs::remove_dir_all(paths.home_dir);
}

#[cfg(unix)]
#[tokio::test]
async fn api_version_upgrade_rejects_when_already_current() {
    let current_version = env!("CARGO_PKG_VERSION");
    let registry = Router::new().fallback(get(move || async move {
        Json(json!({
            "dist-tags": { "latest": current_version },
            "time": {}
        }))
    }));
    let (registry_addr, registry_handle) = spawn_router(registry).await;

    let paths = test_paths("version-upgrade-current");
    initialize_database(&paths.db_path).expect("init db");
    let helper_script = write_fake_upgrade_helper(&paths);
    let mut state = build_test_state(GatewayConfig::default(), paths.clone(), None);
    state.version_check_registry_base_url = format!("http://{registry_addr}");
    state.upgrade = Arc::new(test_upgrade_context(&paths, helper_script));
    let (gateway_addr, gateway_handle) = spawn_router(build_router(state)).await;

    let response = reqwest::Client::new()
        .post(format!("http://{gateway_addr}/api/version/upgrade"))
        .send()
        .await
        .expect("request upgrade when current");
    assert_eq!(response.status(), reqwest::StatusCode::CONFLICT);
    let body: Value = response.json().await.expect("decode conflict body");
    assert_eq!(
        body.get("error").and_then(Value::as_str),
        Some("already up to date")
    );
    assert!(!paths.home_dir.join("upgrade-state.json").exists());

    gateway_handle.abort();
    registry_handle.abort();
    let _ = stdfs::remove_dir_all(paths.home_dir);
}

#[cfg(unix)]
#[tokio::test]
async fn api_version_upgrade_reports_helper_spawn_failure() {
    let registry = Router::new().fallback(get(|| async {
        Json(json!({
            "dist-tags": { "latest": "999.0.0" },
            "time": {}
        }))
    }));
    let (registry_addr, registry_handle) = spawn_router(registry).await;

    let paths = test_paths("version-upgrade-spawn-failure");
    initialize_database(&paths.db_path).expect("init db");
    let helper_script = write_fake_upgrade_helper(&paths);
    // `upgrade_mode` only checks that the configured node binary exists; a
    // non-executable file forces the spawn itself to fail.
    let unusable_node = paths.home_dir.join("node-without-exec");
    stdfs::write(&unusable_node, b"not executable").expect("write fake node");
    let mut context = test_upgrade_context(&paths, helper_script);
    context.node_bin = Some(unusable_node);
    let mut state = build_test_state(GatewayConfig::default(), paths.clone(), None);
    state.version_check_registry_base_url = format!("http://{registry_addr}");
    state.upgrade = Arc::new(context);
    let (gateway_addr, gateway_handle) = spawn_router(build_router(state)).await;

    let response = reqwest::Client::new()
        .post(format!("http://{gateway_addr}/api/version/upgrade"))
        .send()
        .await
        .expect("request upgrade with broken helper");
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let saved: Value = serde_json::from_str(
        &stdfs::read_to_string(paths.home_dir.join("upgrade-state.json"))
            .expect("read failed upgrade state"),
    )
    .expect("decode failed upgrade state");
    assert_eq!(saved.get("phase").and_then(Value::as_str), Some("failed"));
    assert!(
        saved
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .contains("failed to start upgrade helper"),
        "unexpected state: {saved}"
    );

    gateway_handle.abort();
    registry_handle.abort();
    let _ = stdfs::remove_dir_all(paths.home_dir);
}

#[test]
fn upgrade_mode_and_manual_command_cover_every_install_method() {
    use crate::admin_routes::{manual_upgrade_command, upgrade_mode};

    let paths = test_paths("upgrade-mode-matrix");
    let cli_path = paths.home_dir.join("cli.js");
    let node_bin = paths.home_dir.join("node");
    stdfs::write(&cli_path, b"// cli").expect("write fake cli");
    stdfs::write(&node_bin, b"// node").expect("write fake node");

    let with_context = |service_mode: &str, method: Option<&str>, writable: bool| {
        let mut state = build_test_state(GatewayConfig::default(), paths.clone(), None);
        state.upgrade = Arc::new(UpgradeContext {
            cli_path: Some(cli_path.clone()),
            node_bin: Some(node_bin.clone()),
            service_mode: service_mode.to_string(),
            install_method: method.map(ToString::to_string),
            install_writable: writable,
            state_path: paths.home_dir.join("upgrade-state.json"),
            log_dir: paths.log_dir.clone(),
            drain_timeout: std::time::Duration::from_millis(50),
            shutdown_grace: std::time::Duration::from_millis(50),
        });
        state
    };

    // Not launched by the CLI: no helper paths are known.
    let mut unmanaged = build_test_state(GatewayConfig::default(), paths.clone(), None);
    assert_eq!(
        upgrade_mode(&unmanaged),
        ("unsupported", Some("not-launched-by-cli"))
    );
    unmanaged.upgrade = Arc::new(UpgradeContext {
        cli_path: Some(paths.home_dir.join("missing.js")),
        node_bin: Some(node_bin.clone()),
        service_mode: "daemon".to_string(),
        install_method: Some("npm-global".to_string()),
        install_writable: true,
        state_path: paths.home_dir.join("upgrade-state.json"),
        log_dir: paths.log_dir.clone(),
        drain_timeout: std::time::Duration::from_millis(50),
        shutdown_grace: std::time::Duration::from_millis(50),
    });
    assert_eq!(
        upgrade_mode(&unmanaged),
        ("unsupported", Some("not-launched-by-cli"))
    );

    assert_eq!(
        upgrade_mode(&with_context("foreground", Some("npm-global"), true)),
        ("manual", Some("foreground"))
    );
    assert_eq!(
        upgrade_mode(&with_context("daemon", Some("npm-global"), true)),
        ("auto", None)
    );
    assert_eq!(
        upgrade_mode(&with_context("daemon", Some("npm-global"), false)),
        ("manual", Some("not-writable"))
    );
    assert_eq!(
        upgrade_mode(&with_context("daemon", Some("npx"), true)),
        ("manual", Some("npx"))
    );
    assert_eq!(
        upgrade_mode(&with_context("daemon", Some("local"), true)),
        ("manual", Some("local-build"))
    );
    // Windows cannot spawn pnpm/yarn/bun shims from Node.
    let (pnpm_mode, pnpm_reason) = upgrade_mode(&with_context("daemon", Some("pnpm-global"), true));
    if cfg!(windows) {
        assert_eq!(
            (pnpm_mode, pnpm_reason),
            ("manual", Some("package-manager"))
        );
    } else {
        assert_eq!((pnpm_mode, pnpm_reason), ("auto", None));
    }

    assert_eq!(
        manual_upgrade_command(&with_context("daemon", Some("npm-global"), true), "9.9.9"),
        "npm install -g @chenpu17/cc-gw@9.9.9 && cc-gw restart"
    );
    assert_eq!(
        manual_upgrade_command(&with_context("daemon", Some("pnpm-global"), false), "9.9.9"),
        "sudo pnpm add -g @chenpu17/cc-gw@9.9.9 && cc-gw restart"
    );
    assert_eq!(
        manual_upgrade_command(&with_context("daemon", Some("yarn-global"), true), "9.9.9"),
        "yarn global add @chenpu17/cc-gw@9.9.9 && cc-gw restart"
    );
    assert_eq!(
        manual_upgrade_command(&with_context("daemon", Some("bun-global"), true), "9.9.9"),
        "bun add -g @chenpu17/cc-gw@9.9.9 && cc-gw restart"
    );

    let _ = stdfs::remove_dir_all(paths.home_dir);
}

#[tokio::test]
async fn draining_gateway_rejects_proxy_traffic_with_503() {
    let paths = test_paths("draining-proxy");
    initialize_database(&paths.db_path).expect("init db");
    let state = build_test_state(GatewayConfig::default(), paths.clone(), None);
    state.draining.store(true, Ordering::SeqCst);

    let (gateway_addr, gateway_handle) = spawn_router(build_router(state)).await;
    let client = reqwest::Client::new();

    for path in [
        "/v1/messages",
        "/openai/v1/chat/completions",
        "/v1/responses",
    ] {
        let response = client
            .post(format!("http://{gateway_addr}{path}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(r#"{"model":"x","max_tokens":1,"messages":[]}"#)
            .send()
            .await
            .expect("send proxy request while draining");
        assert_eq!(
            response.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "{path} must be rejected while draining"
        );
        assert_eq!(
            response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok()),
            Some("5"),
            "{path} must ask the client to retry"
        );
    }

    // Admin/status traffic must keep working so the UI can follow the upgrade.
    let status = client
        .get(format!("http://{gateway_addr}/api/version/upgrade/status"))
        .send()
        .await
        .expect("request upgrade status while draining");
    assert_eq!(status.status(), StatusCode::OK);

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(paths.home_dir);
}

#[tokio::test]
async fn openai_responses_stream_from_anthropic_provider_emits_richer_events() {
    let upstream = Router::new().route("/v1/messages", post(mock_anthropic_stream));
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-anthropic".to_string(),
        label: "Mock Anthropic".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("anthropic".to_string()),
        default_model: Some("claude-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-test".to_string(),
            label: Some("Claude Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("claude-test".to_string());
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("claude-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "responses-stream").await;
    let client = reqwest::Client::new();

    let body = client
        .post(format!("http://{gateway_addr}/openai/v1/responses"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(
            json!({
                "model": "claude-test",
                "stream": true,
                "input": "hello"
            })
            .to_string(),
        )
        .send()
        .await
        .expect("send streaming responses request")
        .text()
        .await
        .expect("read streaming responses response");

    assert!(body.contains("\"type\":\"response.created\""));
    assert!(body.contains("\"type\":\"response.output_item.added\""));
    assert!(body.contains("\"type\":\"response.content_part.added\""));
    assert!(body.contains("\"type\":\"response.output_text.delta\""));
    assert!(body.contains("\"type\":\"response.output_text.done\""));
    assert!(body.contains("\"type\":\"response.output_item.done\""));
    assert!(body.contains("\"type\":\"response.completed\""));
    assert!(!body.contains("\"type\":\"response.output_item.content_part.delta\""));
    assert!(body.contains("\"output_text\":\"hello\""));
    assert!(body.contains("data: [DONE]"));

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn cross_protocol_non_stream_responses_preserve_observability_headers() {
    let upstream = Router::new().route(
        "/v1/messages",
        post(|| async {
            Response::builder()
                .status(StatusCode::OK)
                .header("x-request-id", "anth_req_123")
                .header("anthropic-ratelimit-remaining", "42")
                .header("retry-after", "3")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "id": "msg_headers",
                        "type": "message",
                        "role": "assistant",
                        "model": "claude-test",
                        "content": [{
                            "type": "text",
                            "text": "headers-ok"
                        }],
                        "stop_reason": "end_turn",
                        "stop_sequence": Value::Null,
                        "usage": {
                            "input_tokens": 5,
                            "output_tokens": 2
                        }
                    })
                    .to_string(),
                ))
                .expect("build anthropic response")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-anthropic".to_string(),
        label: "Mock Anthropic".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("anthropic".to_string()),
        default_model: Some("claude-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-test".to_string(),
            label: Some("Claude Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("claude-test".to_string());
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("claude-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "responses-header-forward").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/openai/v1/responses"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(
            json!({
                "model": "claude-test",
                "input": "hello"
            })
            .to_string(),
        )
        .send()
        .await
        .expect("send non-stream responses request");

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("x-request-id")
            .and_then(|value| value.to_str().ok()),
        Some("anth_req_123")
    );
    assert_eq!(
        response
            .headers()
            .get("anthropic-ratelimit-remaining")
            .and_then(|value| value.to_str().ok()),
        Some("42")
    );
    assert_eq!(
        response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok()),
        Some("3")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn cross_protocol_stream_responses_preserve_observability_headers() {
    let upstream = Router::new().route(
        "/v1/messages",
        post(|| async {
            Response::builder()
                .status(StatusCode::OK)
                .header("request-id", "anth_req_stream")
                .header("anthropic-ratelimit-remaining", "41")
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from(
                    "event: message_start\n\
                     data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_stream\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-test\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":0,\"output_tokens\":0}}}\n\n\
                     event: content_block_start\n\
                     data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
                     event: content_block_delta\n\
                     data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n\
                     event: message_delta\n\
                     data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"input_tokens\":11,\"output_tokens\":2}}\n\n\
                     event: message_stop\n\
                     data: {\"type\":\"message_stop\"}\n\n",
                ))
                .expect("build anthropic stream response")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-anthropic".to_string(),
        label: "Mock Anthropic".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("anthropic".to_string()),
        default_model: Some("claude-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-test".to_string(),
            label: Some("Claude Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("claude-test".to_string());
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("claude-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "responses-stream-header-forward").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/openai/v1/responses"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(
            json!({
                "model": "claude-test",
                "stream": true,
                "input": "hello"
            })
            .to_string(),
        )
        .send()
        .await
        .expect("send streaming responses request");

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("request-id")
            .and_then(|value| value.to_str().ok()),
        Some("anth_req_stream")
    );
    assert_eq!(
        response
            .headers()
            .get("anthropic-ratelimit-remaining")
            .and_then(|value| value.to_str().ok()),
        Some("41")
    );

    let body = response
        .text()
        .await
        .expect("read streaming responses response");
    assert!(body.contains("\"type\":\"response.completed\""));

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn streaming_logs_store_materialized_response_instead_of_raw_sse_chunks() {
    let upstream = Router::new().route("/v1/messages", post(mock_anthropic_stream));
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-anthropic".to_string(),
        label: "Mock Anthropic".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("anthropic".to_string()),
        default_model: Some("claude-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-test".to_string(),
            label: Some("Claude Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("claude-test".to_string());
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("claude-test".to_string());
    }

    config.store_request_payloads = Some(true);
    config.store_response_payloads = Some(true);

    let (home_dir, gateway_addr, gateway_handle, telemetry) =
        spawn_test_gateway_tracked(config, "responses-stream-logs").await;
    let client = reqwest::Client::new();

    let _body = client
        .post(format!("http://{gateway_addr}/openai/v1/responses"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(
            json!({
                "model": "claude-test",
                "stream": true,
                "input": "hello"
            })
            .to_string(),
        )
        .send()
        .await
        .expect("send streaming responses request")
        .text()
        .await
        .expect("read streaming responses response");

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs response");
    let log_id = logs
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .and_then(|item| item.get("id"))
        .and_then(Value::as_i64)
        .expect("stream log id");
    telemetry
        .flush()
        .await
        .expect("flush pending payload persistence");
    let detail: Value = client
        .get(format!("http://{gateway_addr}/api/logs/{log_id}"))
        .send()
        .await
        .expect("request log detail")
        .json()
        .await
        .expect("decode log detail");
    let response_payload = detail
        .get("payload")
        .and_then(|payload| payload.get("client_response"))
        .and_then(Value::as_str)
        .expect("response payload");
    assert!(!response_payload.contains("data:"));
    assert!(!response_payload.contains("response.output_text.delta"));

    let response_payload_json: Value =
        serde_json::from_str(response_payload).expect("materialized response payload");
    assert_eq!(
        response_payload_json.get("object").and_then(Value::as_str),
        Some("response")
    );
    assert_eq!(
        response_payload_json
            .get("output_text")
            .and_then(Value::as_str),
        Some("hello")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn streaming_logs_record_ttft_and_tpot() {
    let upstream = Router::new().route("/v1/messages", post(mock_anthropic_ttft_stream));
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-anthropic".to_string(),
        label: "Mock Anthropic".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("anthropic".to_string()),
        default_model: Some("claude-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-test".to_string(),
            label: Some("Claude Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("claude-test".to_string());

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "stream-ttft-tpot").await;
    let client = reqwest::Client::new();

    let body = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header(header::CONTENT_TYPE, "application/json")
        .json(&json!({
            "model": "claude-test",
            "max_tokens": 16,
            "stream": true,
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send streaming request")
        .text()
        .await
        .expect("read streaming response");
    assert!(body.contains("text_delta"));

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs response");
    let item = logs["items"]
        .as_array()
        .and_then(|items| items.first())
        .expect("log item");

    let ttft = item["ttft_ms"].as_i64().expect("ttft must be recorded");
    assert!(
        ttft >= 150,
        "ttft must include the 200ms prefill pause, got {ttft}"
    );
    let latency = item["latency_ms"]
        .as_i64()
        .expect("latency must be recorded");
    assert!(latency >= ttft);
    let tpot = item["tpot_ms"].as_f64().expect("tpot must be recorded");
    // output_tokens = 3 → three tokens span two inter-token intervals.
    let expected = (latency - ttft) as f64 / 2.0;
    assert!(
        (tpot - expected).abs() < 0.01,
        "tpot {tpot} should equal (latency {latency} - ttft {ttft}) / (output_tokens - 1) = {expected}"
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn cross_protocol_logs_capture_four_payload_blocks_on_one_record() {
    let upstream = Router::new().route("/v1/messages", post(mock_anthropic_test));
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-anthropic".to_string(),
        label: "Mock Anthropic".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("anthropic".to_string()),
        default_model: Some("claude-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-test".to_string(),
            label: Some("Claude Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("claude-test".to_string());
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("claude-test".to_string());
    }

    config.store_request_payloads = Some(true);
    config.store_response_payloads = Some(true);

    let (home_dir, gateway_addr, gateway_handle, telemetry) =
        spawn_test_gateway_tracked(config, "cross-protocol-payloads").await;
    let client = reqwest::Client::new();

    let response: Value = client
        .post(format!("http://{gateway_addr}/openai/v1/responses"))
        .header(header::CONTENT_TYPE, "application/json")
        .json(&json!({
            "model": "claude-test",
            "input": "hello"
        }))
        .send()
        .await
        .expect("send non-stream responses request")
        .json()
        .await
        .expect("decode non-stream responses response");
    assert_eq!(
        response.get("object").and_then(Value::as_str),
        Some("response")
    );

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs response");
    let log_id = logs
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .and_then(|item| item.get("id"))
        .and_then(Value::as_i64)
        .expect("cross protocol log id");

    telemetry
        .flush()
        .await
        .expect("flush pending payload persistence");
    let detail: Value = client
        .get(format!("http://{gateway_addr}/api/logs/{log_id}"))
        .send()
        .await
        .expect("request log detail")
        .json()
        .await
        .expect("decode log detail");
    let payload = detail.get("payload").expect("payload object");

    let client_request = payload
        .get("client_request")
        .and_then(Value::as_str)
        .expect("client request payload");
    let upstream_request = payload
        .get("upstream_request")
        .and_then(Value::as_str)
        .expect("upstream request payload");
    let upstream_response = payload
        .get("upstream_response")
        .and_then(Value::as_str)
        .expect("upstream response payload");
    let client_response = payload
        .get("client_response")
        .and_then(Value::as_str)
        .expect("client response payload");

    assert_ne!(client_request, upstream_request);
    assert_ne!(upstream_response, client_response);

    let client_request_json: Value =
        serde_json::from_str(client_request).expect("decode client request");
    let upstream_request_json: Value =
        serde_json::from_str(upstream_request).expect("decode upstream request");
    let upstream_response_json: Value =
        serde_json::from_str(upstream_response).expect("decode upstream response");
    let client_response_json: Value =
        serde_json::from_str(client_response).expect("decode client response");

    assert_eq!(
        client_request_json.get("input").and_then(Value::as_str),
        Some("hello")
    );
    assert!(upstream_request_json.get("messages").is_some());
    assert_eq!(
        upstream_response_json
            .get("content")
            .and_then(Value::as_array)
            .and_then(|items| items.first())
            .and_then(|item| item.get("text"))
            .and_then(Value::as_str),
        Some("anthropic query=")
    );
    assert_eq!(
        client_response_json.get("object").and_then(Value::as_str),
        Some("response")
    );
    assert_eq!(
        client_response_json
            .get("output_text")
            .and_then(Value::as_str),
        Some("anthropic query=")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn logs_export_archive_includes_four_payload_fields() {
    let upstream = Router::new().route("/v1/messages", post(mock_anthropic_test));
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-anthropic".to_string(),
        label: "Mock Anthropic".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("anthropic".to_string()),
        default_model: Some("claude-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-test".to_string(),
            label: Some("Claude Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("claude-test".to_string());
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("claude-test".to_string());
    }

    config.store_request_payloads = Some(true);
    config.store_response_payloads = Some(true);

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "logs-export-payloads").await;
    let client = reqwest::Client::new();

    let _: Value = client
        .post(format!("http://{gateway_addr}/openai/v1/responses"))
        .header(header::CONTENT_TYPE, "application/json")
        .json(&json!({
            "model": "claude-test",
            "input": "hello"
        }))
        .send()
        .await
        .expect("send request")
        .json()
        .await
        .expect("decode response");

    let archive_bytes = client
        .post(format!("http://{gateway_addr}/api/logs/export"))
        .header(header::CONTENT_TYPE, "application/json")
        .json(&json!({
            "limit": 10
        }))
        .send()
        .await
        .expect("export logs")
        .bytes()
        .await
        .expect("read archive bytes");

    let cursor = std::io::Cursor::new(archive_bytes.to_vec());
    let mut archive = zip::ZipArchive::new(cursor).expect("open zip archive");
    let mut logs_file = archive.by_name("logs.json").expect("find logs.json");
    let mut logs_json = String::new();
    std::io::Read::read_to_string(&mut logs_file, &mut logs_json).expect("read logs.json");

    let exported: Value = serde_json::from_str(&logs_json).expect("decode logs.json");
    let records = exported
        .get("records")
        .and_then(Value::as_array)
        .expect("records array");
    let payload = records
        .first()
        .and_then(|record| record.get("payload"))
        .expect("payload object");

    assert!(payload.get("client_request").is_some());
    assert!(payload.get("upstream_request").is_some());
    assert!(payload.get("upstream_response").is_some());
    assert!(payload.get("client_response").is_some());
    assert_eq!(
        records
            .first()
            .and_then(|record| record.get("api_key_value"))
            .unwrap_or(&Value::Null),
        &Value::Null
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn logs_export_timeout_returns_504_and_cleans_temp_files() {
    let mut config = GatewayConfig::default();
    // A zero budget makes the timeout fire before the blocking export can
    // finish, exercising the abandoned-task cleanup path deterministically.
    config.log_export_timeout_seconds = Some(0);
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "logs-export-timeout").await;

    let db_path = home_dir.join("data").join("gateway.db");
    let now = chrono::Utc::now().timestamp_millis();
    for index in 0..50 {
        let log_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: now + index,
                session_id: None,
                source_ip: None,
                client_kind: None,
                user_agent: None,
                endpoint: "anthropic".to_string(),
                provider: "mock".to_string(),
                model: "mock-model".to_string(),
                client_model: None,
                stream: false,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert log");
        upsert_request_payload(
            &db_path,
            log_id,
            &LogPayloadUpdate {
                client_response: Some("timed out export payload"),
                ..LogPayloadUpdate::default()
            },
        )
        .expect("upsert payload");
    }

    let temp_prefix = format!("cc-gw-logs-export-{}-", std::process::id());
    let temp_exports = || {
        std::fs::read_dir(std::env::temp_dir())
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(&temp_prefix))
            })
            .collect::<Vec<_>>()
    };
    let baseline = temp_exports();

    let response = reqwest::Client::new()
        .post(format!("http://{gateway_addr}/api/logs/export"))
        .header(header::CONTENT_TYPE, "application/json")
        .json(&json!({ "limit": 50 }))
        .send()
        .await
        .expect("export logs");
    assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);

    let mut leftover = Vec::new();
    for _ in 0..100 {
        leftover = temp_exports()
            .into_iter()
            .filter(|path| !baseline.contains(path))
            .collect();
        if leftover.is_empty() {
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    assert!(
        leftover.is_empty(),
        "timed-out export left temp files behind: {leftover:?}"
    );

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn standard_proxy_routes_accept_payloads_larger_than_two_mib() {
    let config = GatewayConfig::default();
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "standard-body-limit").await;
    let client = reqwest::Client::new();
    let payload = exact_json_body(2 * 1024 * 1024 + 1);

    for path in [
        "/openai/v1/responses",
        "/openai/v1/chat/completions",
        "/v1/messages",
    ] {
        let response = client
            .post(format!("http://{gateway_addr}{path}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(payload.clone())
            .send()
            .await
            .expect("send large standard request");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        let text = response.text().await.expect("read standard response");
        assert!(
            text.contains("未配置任何模型提供商"),
            "unexpected response for {path}: {text}"
        );
    }

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn custom_proxy_routes_accept_payloads_larger_than_two_mib() {
    let mut config = GatewayConfig::default();
    config.custom_endpoints = vec![cc_gw_core::config::CustomEndpointConfig {
        id: "team".to_string(),
        label: "Team".to_string(),
        path: Some("/team".to_string()),
        protocol: Some("openai-responses".to_string()),
        enabled: Some(true),
        ..cc_gw_core::config::CustomEndpointConfig::default()
    }];
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "custom-body-limit").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/team/v1/responses"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(exact_json_body(2 * 1024 * 1024 + 1))
        .send()
        .await
        .expect("send large custom request");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let text = response.text().await.expect("read custom response");
    assert!(text.contains("未配置任何模型提供商"));

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn custom_models_route_uses_custom_endpoint_routing() {
    let mut config = GatewayConfig::default();
    if let Some(openai) = config.endpoint_routing.get_mut("openai") {
        openai.model_routes.insert(
            "openai-visible".to_string(),
            "mock-openai:openai-upstream".to_string(),
        );
    }
    config.endpoint_routing.insert(
        "test".to_string(),
        cc_gw_core::config::EndpointRoutingConfig {
            model_routes: [(
                "test-visible".to_string(),
                "mock-openai:test-upstream".to_string(),
            )]
            .into_iter()
            .collect(),
            ..cc_gw_core::config::EndpointRoutingConfig::default()
        },
    );
    config.custom_endpoints = vec![cc_gw_core::config::CustomEndpointConfig {
        id: "test".to_string(),
        label: "Test".to_string(),
        path: Some("/test/".to_string()),
        protocol: Some("openai-chat".to_string()),
        enabled: Some(true),
        ..cc_gw_core::config::CustomEndpointConfig::default()
    }];
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        provider_type: Some("openai".to_string()),
        default_model: Some("provider-model".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "provider-model".to_string(),
            label: Some("Provider Model".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "custom-models-route").await;
    let client = reqwest::Client::new();

    let response: Value = client
        .get(format!("http://{gateway_addr}/test/v1/models"))
        .send()
        .await
        .expect("request custom models route")
        .json()
        .await
        .expect("decode custom models response");
    let model_ids: Vec<&str> = response
        .get("data")
        .and_then(Value::as_array)
        .expect("models data")
        .iter()
        .filter_map(|model| model.get("id").and_then(Value::as_str))
        .collect();

    assert_eq!(model_ids, vec!["test-visible"]);
    // The provider inventory and other endpoints' routes must not leak into
    // an endpoint-scoped listing.
    assert!(!model_ids.contains(&"provider-model"));
    assert!(!model_ids.contains(&"openai-visible"));

    let response: Value = client
        .get(format!("http://{gateway_addr}/openai/v1/models"))
        .send()
        .await
        .expect("request openai models route")
        .json()
        .await
        .expect("decode openai models response");
    let model_ids: Vec<&str> = response
        .get("data")
        .and_then(Value::as_array)
        .expect("models data")
        .iter()
        .filter_map(|model| model.get("id").and_then(Value::as_str))
        .collect();

    assert_eq!(model_ids, vec!["openai-visible"]);

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn configured_body_limit_rejects_requests_over_boundary() {
    let mut config = GatewayConfig::default();
    config.body_limit = Some(1024 * 1024);
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "configured-body-limit").await;
    let client = reqwest::Client::new();

    let within_limit = client
        .post(format!("http://{gateway_addr}/openai/v1/responses"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(exact_json_body(1024 * 1024))
        .send()
        .await
        .expect("send boundary request");
    assert_eq!(within_limit.status(), StatusCode::BAD_REQUEST);

    let over_limit = client
        .post(format!("http://{gateway_addr}/openai/v1/responses"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(exact_json_body(1024 * 1024 + 1))
        .send()
        .await
        .expect("send oversized request");
    assert_eq!(over_limit.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        over_limit.text().await.expect("read oversized response"),
        "Failed to buffer the request body: length limit exceeded"
    );

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn web_auth_requires_session_for_api_routes() {
    let (password_hash, password_salt) = auth::create_password_record("secret123");
    let mut config = GatewayConfig::default();
    config.web_auth = Some(cc_gw_core::config::WebAuthConfig {
        enabled: true,
        username: Some("admin".to_string()),
        password_hash: Some(password_hash),
        password_salt: Some(password_salt),
    });

    let (home_dir, gateway_addr, gateway_handle) = spawn_test_gateway(config, "web-auth").await;
    let client = reqwest::Client::new();

    let unauthorized = client
        .get(format!("http://{gateway_addr}/api/status"))
        .send()
        .await
        .expect("request unauthorized api status");
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    // Installing a package and restarting the gateway must never be reachable
    // without a session when web auth is enabled.
    let unauthorized_upgrade = client
        .post(format!("http://{gateway_addr}/api/version/upgrade"))
        .send()
        .await
        .expect("request unauthorized upgrade");
    assert_eq!(unauthorized_upgrade.status(), StatusCode::UNAUTHORIZED);

    let public_health = client
        .get(format!("http://{gateway_addr}/health"))
        .send()
        .await
        .expect("request public health");
    assert_eq!(public_health.status(), StatusCode::OK);

    let login = client
        .post(format!("http://{gateway_addr}/auth/login"))
        .json(&json!({ "username": "admin", "password": "secret123" }))
        .send()
        .await
        .expect("login request");
    assert_eq!(login.status(), StatusCode::OK);
    let session_cookie = login
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .expect("session cookie")
        .to_string();
    // Local plain-HTTP must keep working: no Secure attribute by default.
    assert!(
        !session_cookie.to_ascii_lowercase().contains("; secure"),
        "local HTTP login must not set Secure: {session_cookie}"
    );
    let cookie_header = session_cookie
        .split(';')
        .next()
        .expect("cookie pair")
        .to_string();

    let authenticated = client
        .get(format!("http://{gateway_addr}/api/status"))
        .header(header::COOKIE, &cookie_header)
        .send()
        .await
        .expect("authenticated api status");
    assert_eq!(authenticated.status(), StatusCode::OK);

    let session: Value = client
        .get(format!("http://{gateway_addr}/auth/session"))
        .header(header::COOKIE, &cookie_header)
        .send()
        .await
        .expect("auth session request")
        .json()
        .await
        .expect("decode auth session");
    assert_eq!(
        session.get("authenticated").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        session.get("username").and_then(Value::as_str),
        Some("admin")
    );

    let logout = client
        .post(format!("http://{gateway_addr}/auth/logout"))
        .header(header::COOKIE, &cookie_header)
        .send()
        .await
        .expect("logout request");
    assert_eq!(logout.status(), StatusCode::OK);

    let after_logout = client
        .get(format!("http://{gateway_addr}/api/status"))
        .header(header::COOKIE, &cookie_header)
        .send()
        .await
        .expect("api status after logout");
    assert_eq!(after_logout.status(), StatusCode::UNAUTHORIZED);

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn web_auth_login_rate_limits_after_repeated_failures() {
    let (password_hash, password_salt) = auth::create_password_record("secret123");
    let mut config = GatewayConfig::default();
    config.web_auth = Some(cc_gw_core::config::WebAuthConfig {
        enabled: true,
        username: Some("admin".to_string()),
        password_hash: Some(password_hash),
        password_salt: Some(password_salt),
    });

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "web-auth-rate-limit").await;
    let client = reqwest::Client::new();

    for attempt in 1..auth::LOGIN_MAX_FAILURES {
        let response = client
            .post(format!("http://{gateway_addr}/auth/login"))
            .json(&json!({ "username": "admin", "password": "wrong-password" }))
            .send()
            .await
            .expect("failed login request");
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "attempt {attempt} below the threshold must be a normal failure"
        );
    }

    let blocked = client
        .post(format!("http://{gateway_addr}/auth/login"))
        .json(&json!({ "username": "admin", "password": "wrong-password" }))
        .send()
        .await
        .expect("threshold login request");
    assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry_after = blocked
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .expect("Retry-After header")
        .parse::<u64>()
        .expect("Retry-After seconds");
    assert!(retry_after > 0);

    // The lockout applies even to correct credentials until it expires.
    let blocked_correct = client
        .post(format!("http://{gateway_addr}/auth/login"))
        .json(&json!({ "username": "admin", "password": "secret123" }))
        .send()
        .await
        .expect("blocked correct login request");
    assert_eq!(blocked_correct.status(), StatusCode::TOO_MANY_REQUESTS);

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn web_auth_malformed_login_requests_count_toward_limit() {
    let (password_hash, password_salt) = auth::create_password_record("secret123");
    let mut config = GatewayConfig::default();
    config.web_auth = Some(cc_gw_core::config::WebAuthConfig {
        enabled: true,
        username: Some("admin".to_string()),
        password_hash: Some(password_hash),
        password_salt: Some(password_salt),
    });

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "web-auth-malformed-limit").await;
    let client = reqwest::Client::new();

    for _ in 1..auth::LOGIN_MAX_FAILURES {
        let response = client
            .post(format!("http://{gateway_addr}/auth/login"))
            .json(&json!({}))
            .send()
            .await
            .expect("malformed login request");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    let blocked = client
        .post(format!("http://{gateway_addr}/auth/login"))
        .json(&json!({}))
        .send()
        .await
        .expect("threshold malformed login request");
    assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(blocked.headers().contains_key(header::RETRY_AFTER));

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn web_auth_secure_cookie_when_gateway_terminates_https() {
    let (password_hash, password_salt) = auth::create_password_record("secret123");
    let mut config = GatewayConfig::default();
    config.http = Some(cc_gw_core::config::HttpConfig {
        enabled: false,
        ..Default::default()
    });
    config.https = Some(cc_gw_core::config::HttpsConfig {
        enabled: true,
        key_path: "/tmp/gateway-key.pem".to_string(),
        cert_path: "/tmp/gateway-cert.pem".to_string(),
        ..Default::default()
    });
    config.web_auth = Some(cc_gw_core::config::WebAuthConfig {
        enabled: true,
        username: Some("admin".to_string()),
        password_hash: Some(password_hash),
        password_salt: Some(password_salt),
    });

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "web-auth-secure-cookie").await;
    let client = reqwest::Client::new();

    // The test listener itself is plain HTTP; the config only declares HTTPS,
    // which is how the handler infers gateway-terminated TLS.
    let login = client
        .post(format!("http://{gateway_addr}/auth/login"))
        .json(&json!({ "username": "admin", "password": "secret123" }))
        .send()
        .await
        .expect("login over test listener");
    assert_eq!(login.status(), StatusCode::OK);
    let cookie = login
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .expect("session cookie");
    assert!(
        cookie.to_ascii_lowercase().contains("; secure"),
        "HTTPS deployment must set Secure: {cookie}"
    );
    assert!(cookie.contains("HttpOnly"));
    assert!(cookie.contains("SameSite=Strict"));

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[test]
fn insecure_deployment_warnings_only_fire_for_exposed_insecure_setups() {
    let mut config = GatewayConfig::default();
    // Defaults: loopback HTTP, auth disabled, wildcard enabled -> no warning.
    assert!(insecure_deployment_warnings(&config, true).is_empty());

    config.http = Some(cc_gw_core::config::HttpConfig {
        enabled: true,
        port: 4100,
        host: Some("0.0.0.0".to_string()),
    });
    let warnings = insecure_deployment_warnings(&config, true);
    assert_eq!(warnings.len(), 2, "auth off + wildcard on: {warnings:?}");
    assert!(
        warnings
            .iter()
            .any(|warning| warning.contains("login is disabled"))
    );
    assert!(
        warnings
            .iter()
            .any(|warning| warning.contains("wildcard API key"))
    );

    // Enabling auth removes the login warning; disabling the wildcard key
    // removes the other.
    config.web_auth = Some(cc_gw_core::config::WebAuthConfig {
        enabled: true,
        ..Default::default()
    });
    let warnings = insecure_deployment_warnings(&config, true);
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("wildcard API key"));

    let warnings = insecure_deployment_warnings(&config, false);
    assert!(warnings.is_empty());

    // A hostname (not a loopback IP) counts as exposed.
    config.http = Some(cc_gw_core::config::HttpConfig {
        enabled: true,
        port: 4100,
        host: Some("gateway.internal".to_string()),
    });
    config.web_auth = Some(cc_gw_core::config::WebAuthConfig::default());
    assert_eq!(
        insecure_deployment_warnings(&config, true).len(),
        2,
        "non-loopback hostname must be treated as exposed"
    );
}

#[test]
fn binding_is_loopback_recognizes_local_hosts() {
    assert!(binding_is_loopback(None));
    assert!(binding_is_loopback(Some("")));
    assert!(binding_is_loopback(Some("localhost")));
    assert!(binding_is_loopback(Some("127.0.0.1")));
    assert!(binding_is_loopback(Some("127.10.0.5")));
    assert!(binding_is_loopback(Some("::1")));
    assert!(binding_is_loopback(Some("[::1]")));
    assert!(!binding_is_loopback(Some("0.0.0.0")));
    assert!(!binding_is_loopback(Some("::")));
    assert!(!binding_is_loopback(Some("10.0.0.2")));
    assert!(!binding_is_loopback(Some("gateway.internal")));
}

#[tokio::test]
async fn legacy_public_routes_remain_available() {
    let config = GatewayConfig::default();
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "legacy-public-routes").await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");

    let root = client
        .get(format!("http://{gateway_addr}/"))
        .send()
        .await
        .expect("request root");
    assert_eq!(root.status(), StatusCode::FOUND);
    assert_eq!(
        root.headers()
            .get(header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/ui/")
    );

    let event_batch = client
        .post(format!(
            "http://{gateway_addr}/anthropic/api/event_logging/batch"
        ))
        .json(&json!({ "events": [] }))
        .send()
        .await
        .expect("request event logging batch");
    assert_eq!(event_batch.status(), StatusCode::NO_CONTENT);

    let favicon = client
        .get(format!("http://{gateway_addr}/favicon.ico"))
        .send()
        .await
        .expect("request favicon");
    assert_eq!(favicon.status(), StatusCode::NO_CONTENT);

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn custom_endpoint_and_api_key_restrictions_work_end_to_end() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Json(json!({
                "choices": [{
                    "message": { "content": "team-ok" }
                }],
                "usage": {
                    "prompt_tokens": 5,
                    "completion_tokens": 2
                }
            }))
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.defaults.completion = Some("gpt-test".to_string());
    if let Some(anthropic) = config.endpoint_routing.get_mut("anthropic") {
        anthropic.defaults.completion = Some("gpt-test".to_string());
    }
    if let Some(openai) = config.endpoint_routing.get_mut("openai") {
        openai.defaults.completion = Some("gpt-test".to_string());
    }
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "custom-endpoint-api-key").await;
    let client = reqwest::Client::new();

    let create_endpoint = client
        .post(format!("http://{gateway_addr}/api/custom-endpoints"))
        .json(&json!({
            "id": "team",
            "label": "Team",
            "path": "/team",
            "protocol": "openai-chat",
            "enabled": true,
            // Custom endpoints no longer inherit the global routing table, so
            // this endpoint needs its own explicit routing config.
            "routing": {
                "defaults": { "completion": "gpt-test" },
                "modelRoutes": {}
            }
        }))
        .send()
        .await
        .expect("create custom endpoint");
    assert_eq!(create_endpoint.status(), StatusCode::OK);

    let create_key: Value = client
        .post(format!("http://{gateway_addr}/api/keys"))
        .json(&json!({
            "name": "team-only",
            "allowedEndpoints": ["team"]
        }))
        .send()
        .await
        .expect("create api key")
        .json()
        .await
        .expect("decode api key create");
    let team_key = create_key
        .get("key")
        .and_then(Value::as_str)
        .expect("created api key")
        .to_string();
    let team_key_id = create_key
        .get("id")
        .and_then(Value::as_i64)
        .expect("created api key id");

    let custom_ok: Value = client
        .post(format!("http://{gateway_addr}/team/v1/chat/completions"))
        .header("x-api-key", &team_key)
        .json(&json!({
            "model": "gpt-test",
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("request custom endpoint")
        .json()
        .await
        .expect("decode custom endpoint response");
    assert_eq!(
        custom_ok
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .and_then(|choice| choice.get("message"))
            .and_then(|message| message.get("content"))
            .and_then(Value::as_str),
        Some("team-ok")
    );

    let forbidden = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .header("x-api-key", &team_key)
        .json(&json!({
            "model": "gpt-test",
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("request forbidden openai endpoint");
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    let forbidden_body: Value = forbidden.json().await.expect("decode forbidden response");
    assert_eq!(
        forbidden_body
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(Value::as_str),
        Some("endpoint_forbidden")
    );

    let logs: Value = client
        .get(format!(
            "http://{gateway_addr}/api/logs?apiKey={team_key_id}"
        ))
        .send()
        .await
        .expect("request api logs")
        .json()
        .await
        .expect("decode logs response");
    assert_eq!(logs.get("total").and_then(Value::as_i64), Some(1));

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn disabled_custom_endpoint_is_not_exposed() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Json(json!({
                "choices": [{
                    "message": { "content": "should-not-reach" }
                }]
            }))
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    if let Some(openai) = config.endpoint_routing.get_mut("openai") {
        openai.defaults.completion = Some("gpt-test".to_string());
    }
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "disabled-custom-endpoint").await;
    let client = reqwest::Client::new();

    let create_endpoint = client
        .post(format!("http://{gateway_addr}/api/custom-endpoints"))
        .json(&json!({
            "id": "disabled-team",
            "label": "Disabled Team",
            "path": "/disabled-team",
            "protocol": "openai-chat",
            "enabled": false
        }))
        .send()
        .await
        .expect("create disabled endpoint");
    assert_eq!(create_endpoint.status(), StatusCode::OK);

    let response = client
        .post(format!(
            "http://{gateway_addr}/disabled-team/v1/chat/completions"
        ))
        .json(&json!({
            "model": "gpt-test",
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("request disabled endpoint");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn api_key_admin_reveal_and_stats_work_end_to_end() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Json(json!({
                "choices": [{
                    "message": { "content": "ok" }
                }],
                "usage": {
                    "prompt_tokens": 7,
                    "completion_tokens": 3
                }
            }))
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.defaults.completion = Some("gpt-test".to_string());
    if let Some(openai) = config.endpoint_routing.get_mut("openai") {
        openai.defaults.completion = Some("gpt-test".to_string());
    }
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "api-key-admin").await;
    let client = reqwest::Client::new();

    let create: Value = client
        .post(format!("http://{gateway_addr}/api/keys"))
        .json(&json!({
            "name": "ops-key",
            "description": "ops access"
        }))
        .send()
        .await
        .expect("create api key")
        .json()
        .await
        .expect("decode create api key");
    let key_id = create.get("id").and_then(Value::as_i64).expect("key id");
    let key_value = create
        .get("key")
        .and_then(Value::as_str)
        .expect("key value")
        .to_string();

    let reveal: Value = client
        .get(format!("http://{gateway_addr}/api/keys/{key_id}/reveal"))
        .send()
        .await
        .expect("reveal api key")
        .json()
        .await
        .expect("decode reveal api key");
    assert_eq!(
        reveal.get("key").and_then(Value::as_str),
        Some(key_value.as_str())
    );

    let proxy_response = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .header("x-api-key", &key_value)
        .json(&json!({
            "model": "gpt-test",
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("proxy request with api key");
    assert_eq!(proxy_response.status(), StatusCode::OK);

    let overview: Value = client
        .get(format!(
            "http://{gateway_addr}/api/stats/api-keys/overview?days=7"
        ))
        .send()
        .await
        .expect("api key overview")
        .json()
        .await
        .expect("decode api key overview");
    assert_eq!(overview.get("activeKeys").and_then(Value::as_i64), Some(1));

    let usage: Value = client
        .get(format!(
            "http://{gateway_addr}/api/stats/api-keys/usage?days=7&limit=10"
        ))
        .send()
        .await
        .expect("api key usage")
        .json()
        .await
        .expect("decode api key usage");
    let first_usage = usage
        .as_array()
        .and_then(|items| items.first())
        .expect("usage row");
    assert_eq!(
        first_usage.get("apiKeyId").and_then(Value::as_i64),
        Some(key_id)
    );
    assert_eq!(first_usage.get("requests").and_then(Value::as_i64), Some(1));
    assert_eq!(
        first_usage.get("inputTokens").and_then(Value::as_i64),
        Some(7)
    );
    assert_eq!(
        first_usage.get("outputTokens").and_then(Value::as_i64),
        Some(3)
    );

    let patch = client
        .patch(format!("http://{gateway_addr}/api/keys/{key_id}"))
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .expect("disable api key");
    assert_eq!(patch.status(), StatusCode::OK);

    let disabled_response = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .header("x-api-key", &key_value)
        .json(&json!({
            "model": "gpt-test",
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("request with disabled api key");
    assert_eq!(disabled_response.status(), StatusCode::UNAUTHORIZED);

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn api_status_reports_live_and_recent_client_activity() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            sleep(Duration::from_millis(600)).await;
            Json(json!({
                "choices": [{
                    "message": { "content": "ok" }
                }],
                "usage": {
                    "prompt_tokens": 4,
                    "completion_tokens": 2
                }
            }))
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.defaults.completion = Some("gpt-test".to_string());
    if let Some(openai) = config.endpoint_routing.get_mut("openai") {
        openai.defaults.completion = Some("gpt-test".to_string());
    }
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "api-status-activity").await;
    let client = reqwest::Client::new();

    let create_key: Value = client
        .post(format!("http://{gateway_addr}/api/keys"))
        .json(&json!({ "name": "status-test" }))
        .send()
        .await
        .expect("create api key")
        .json()
        .await
        .expect("decode api key create");
    let api_key = create_key
        .get("key")
        .and_then(Value::as_str)
        .expect("created api key")
        .to_string();

    let request_client = client.clone();
    let request_url = format!("http://{gateway_addr}/openai/v1/chat/completions");
    let in_flight = tokio::spawn(async move {
        request_client
            .post(request_url)
            .header("x-api-key", api_key)
            .header("x-forwarded-for", "203.0.113.10")
            .json(&json!({
                "model": "gpt-test",
                "user": "session-live",
                "messages": [{ "role": "user", "content": "hello" }]
            }))
            .send()
            .await
            .expect("send in-flight request")
    });

    sleep(Duration::from_millis(150)).await;

    let live_status: Value = client
        .get(format!("http://{gateway_addr}/api/status?endpoint=openai"))
        .send()
        .await
        .expect("request live status")
        .json()
        .await
        .expect("decode live status");
    assert_eq!(
        live_status.get("activeRequests").and_then(Value::as_u64),
        Some(1)
    );
    assert_eq!(
        live_status
            .get("activeClientAddresses")
            .and_then(Value::as_u64),
        Some(1)
    );
    assert_eq!(
        live_status
            .get("activeClientSessions")
            .and_then(Value::as_u64),
        Some(1)
    );
    assert_eq!(
        live_status.get("requestsPerMinute").and_then(Value::as_u64),
        Some(1)
    );
    assert_eq!(
        live_status
            .get("outputTokensPerMinute")
            .and_then(Value::as_u64),
        Some(0)
    );
    assert!(
        live_status
            .get("cpuUsagePercent")
            .and_then(Value::as_f64)
            .is_some()
    );
    assert!(
        live_status
            .get("networkIngressBytesPerSecond")
            .and_then(Value::as_f64)
            .is_some()
    );
    assert!(
        live_status
            .get("networkEgressBytesPerSecond")
            .and_then(Value::as_f64)
            .is_some()
    );

    let response = in_flight.await.expect("join in-flight request");
    assert_eq!(response.status(), StatusCode::OK);

    for (source_ip, session_id) in [
        ("203.0.113.11", "session-live"),
        ("203.0.113.12", "session-b"),
    ] {
        let follow_up = client
            .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
            .header(
                "x-api-key",
                create_key
                    .get("key")
                    .and_then(Value::as_str)
                    .expect("created api key"),
            )
            .header("x-forwarded-for", source_ip)
            .json(&json!({
                "model": "gpt-test",
                "user": session_id,
                "messages": [{ "role": "user", "content": "follow up" }]
            }))
            .send()
            .await
            .expect("send follow up request");
        assert_eq!(follow_up.status(), StatusCode::OK);
    }

    let settled_status: Value = client
        .get(format!("http://{gateway_addr}/api/status?endpoint=openai"))
        .send()
        .await
        .expect("request settled status")
        .json()
        .await
        .expect("decode settled status");
    assert_eq!(
        settled_status.get("activeRequests").and_then(Value::as_u64),
        Some(0)
    );
    assert_eq!(
        settled_status
            .get("activeClientAddresses")
            .and_then(Value::as_u64),
        Some(0)
    );
    assert_eq!(
        settled_status
            .get("activeClientSessions")
            .and_then(Value::as_u64),
        Some(0)
    );
    assert_eq!(
        settled_status
            .get("requestsPerMinute")
            .and_then(Value::as_u64),
        Some(3)
    );
    assert_eq!(
        settled_status
            .get("outputTokensPerMinute")
            .and_then(Value::as_u64),
        Some(6)
    );
    assert_eq!(
        settled_status
            .get("uniqueClientAddressesLastHour")
            .and_then(Value::as_u64),
        Some(3)
    );
    assert_eq!(
        settled_status
            .get("uniqueClientSessionsLastHour")
            .and_then(Value::as_u64),
        Some(2)
    );
    assert!(
        settled_status
            .get("cpuUsagePercent")
            .and_then(Value::as_f64)
            .is_some()
    );
    assert!(
        settled_status
            .get("networkIngressBytesPerSecond")
            .and_then(Value::as_f64)
            .is_some_and(|value| value > 0.0)
    );
    assert!(
        settled_status
            .get("networkEgressBytesPerSecond")
            .and_then(Value::as_f64)
            .is_some_and(|value| value > 0.0)
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn dropped_streams_finalize_logs_as_interrupted() {
    let upstream = Router::new().route("/v1/messages", post(mock_anthropic_slow_stream));
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-anthropic".to_string(),
        label: "Mock Anthropic".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("anthropic".to_string()),
        default_model: Some("claude-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-test".to_string(),
            label: Some("Claude Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("claude-test".to_string());
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("claude-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "stream-drop-finalize").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/openai/v1/responses"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(
            json!({
                "model": "claude-test",
                "stream": true,
                "input": "hello"
            })
            .to_string(),
        )
        .send()
        .await
        .expect("send streaming request");

    let mut stream = response.bytes_stream();
    let first_chunk = stream
        .next()
        .await
        .expect("first chunk available")
        .expect("first chunk bytes");
    assert!(!first_chunk.is_empty());
    drop(stream);

    sleep(Duration::from_millis(250)).await;

    let status: Value = client
        .get(format!("http://{gateway_addr}/api/status?endpoint=openai"))
        .send()
        .await
        .expect("request status after dropped stream")
        .json()
        .await
        .expect("decode status after dropped stream");
    assert_eq!(
        status.get("activeRequests").and_then(Value::as_u64),
        Some(0)
    );

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs after dropped stream")
        .json()
        .await
        .expect("decode logs after dropped stream");
    let item = logs
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .expect("stream log item");
    assert_eq!(item.get("status_code").and_then(Value::as_i64), Some(499));
    assert_eq!(
        item.get("error").and_then(Value::as_str),
        Some("stream terminated before completion")
    );
    assert_eq!(
        item.get("error_source").and_then(Value::as_str),
        Some("client")
    );
    assert!(item.get("latency_ms").and_then(Value::as_i64).is_some());

    let success_logs: Value = client
        .get(format!(
            "http://{gateway_addr}/api/logs?status=success&limit=10"
        ))
        .send()
        .await
        .expect("request success logs")
        .json()
        .await
        .expect("decode success logs");
    assert_eq!(success_logs.get("total").and_then(Value::as_u64), Some(0));

    let error_logs: Value = client
        .get(format!(
            "http://{gateway_addr}/api/logs?status=error&limit=10"
        ))
        .send()
        .await
        .expect("request error logs")
        .json()
        .await
        .expect("decode error logs");
    assert_eq!(error_logs.get("total").and_then(Value::as_u64), Some(1));

    // `q` free-text search spans provider/model/error for the same row.
    let keyword_logs: Value = client
        .get(format!(
            "http://{gateway_addr}/api/logs?q=terminated&limit=10"
        ))
        .send()
        .await
        .expect("request keyword logs")
        .json()
        .await
        .expect("decode keyword logs");
    assert_eq!(keyword_logs.get("total").and_then(Value::as_u64), Some(1));

    let provider_logs: Value = client
        .get(format!(
            "http://{gateway_addr}/api/logs?q=mock-anthropic&limit=10"
        ))
        .send()
        .await
        .expect("request provider keyword logs")
        .json()
        .await
        .expect("decode provider keyword logs");
    assert_eq!(provider_logs.get("total").and_then(Value::as_u64), Some(1));

    // A bare `%` is a literal, not a match-all wildcard.
    let percent_logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?q=%25&limit=10"))
        .send()
        .await
        .expect("request percent keyword logs")
        .json()
        .await
        .expect("decode percent keyword logs");
    assert_eq!(percent_logs.get("total").and_then(Value::as_u64), Some(0));

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn upstream_stream_failures_are_logged_as_upstream_errors() {
    let upstream = Router::new().route("/v1/messages", post(mock_anthropic_failing_stream));
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-anthropic".to_string(),
        label: "Mock Anthropic".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("anthropic".to_string()),
        default_model: Some("claude-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-test".to_string(),
            label: Some("Claude Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("claude-test".to_string());
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("claude-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "upstream-stream-failure").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/openai/v1/responses"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(
            json!({
                "model": "claude-test",
                "stream": true,
                "input": "hello"
            })
            .to_string(),
        )
        .send()
        .await
        .expect("send streaming request");

    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        if chunk.is_err() {
            break;
        }
    }

    sleep(Duration::from_millis(250)).await;

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs after upstream stream failure")
        .json()
        .await
        .expect("decode logs after upstream stream failure");
    let item = logs
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .expect("stream log item");
    assert_eq!(item.get("status_code").and_then(Value::as_i64), Some(502));
    assert_eq!(
        item.get("error_source").and_then(Value::as_str),
        Some("upstream")
    );
    assert!(
        item.get("error")
            .and_then(Value::as_str)
            .is_some_and(|error| error.contains("error sending request")
                || error.contains("upstream stream read failed"))
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn upstream_failures_do_not_leak_url_to_client() {
    // Point the provider at a port that is allocated-then-released so the
    // upstream connect fails fast with a reqwest error whose Display embeds the
    // URL. The client (holding only a gateway key) must see a generic category,
    // never the upstream host/port.
    let closed_addr = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind closed port");
        listener.local_addr().expect("local addr")
    };

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "unreachable".to_string(),
        label: "Unreachable".to_string(),
        base_url: format!("http://{closed_addr}"),
        provider_type: Some("anthropic".to_string()),
        default_model: Some("claude-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-test".to_string(),
            label: Some("Claude Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("claude-test".to_string());
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("claude-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "upstream-url-leak").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/openai/v1/responses"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(
            json!({
                "model": "claude-test",
                "input": "hello"
            })
            .to_string(),
        )
        .send()
        .await
        .expect("send request to unreachable upstream");

    assert_eq!(response.status().as_u16(), 502);
    let body: Value = response.json().await.expect("decode error body");
    let message = body
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .expect("error.message present");
    assert!(
        !message.contains(&closed_addr.to_string()),
        "client error leaked upstream address: {message}"
    );
    assert!(
        message.contains("upstream"),
        "expected a generic upstream category, got: {message}"
    );

    // error_detail keeps the diagnostic depth the sanitized client message
    // drops: full transport chain (including the upstream address), staged
    // as transport, with no failover chain on a single-candidate route.
    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs after transport failure")
        .json()
        .await
        .expect("decode logs after transport failure");
    let row = logs
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .expect("transport failure log row");
    let error_detail: Value = serde_json::from_str(
        row.get("error_detail")
            .and_then(Value::as_str)
            .expect("error_detail present"),
    )
    .expect("error_detail is valid JSON");
    assert_eq!(
        error_detail.get("stage").and_then(Value::as_str),
        Some("transport")
    );
    assert_eq!(
        error_detail.get("upstreamStatus").and_then(Value::as_i64),
        Some(502)
    );
    assert!(
        error_detail
            .get("message")
            .and_then(Value::as_str)
            .is_some_and(|message| message.contains(&closed_addr.to_string())),
        "error_detail must retain the full chain with the upstream address"
    );
    assert!(error_detail.get("failoverAttempts").is_none());

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn trailing_upstream_stream_errors_after_terminal_event_are_logged_as_success() {
    let (upstream_addr, upstream_handle) =
        spawn_bad_chunked_anthropic_upstream_after_terminal().await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-anthropic".to_string(),
        label: "Mock Anthropic".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("anthropic".to_string()),
        default_model: Some("claude-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-test".to_string(),
            label: Some("Claude Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("claude-test".to_string());
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("claude-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "trailing-upstream-stream-failure").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/openai/v1/responses"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(
            json!({
                "model": "claude-test",
                "stream": true,
                "input": "hello"
            })
            .to_string(),
        )
        .send()
        .await
        .expect("send streaming request");

    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        if chunk.is_err() {
            break;
        }
    }

    sleep(Duration::from_millis(250)).await;

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs after trailing upstream stream failure")
        .json()
        .await
        .expect("decode logs after trailing upstream stream failure");
    let item = logs
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .expect("stream log item");
    assert_eq!(item.get("status_code").and_then(Value::as_i64), Some(200));
    assert_eq!(item.get("error").and_then(Value::as_str), None);
    assert_eq!(item.get("error_source").and_then(Value::as_str), None);

    let success_logs: Value = client
        .get(format!(
            "http://{gateway_addr}/api/logs?status=success&limit=10"
        ))
        .send()
        .await
        .expect("request success logs")
        .json()
        .await
        .expect("decode success logs");
    assert_eq!(success_logs.get("total").and_then(Value::as_u64), Some(1));

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn codex_originator_headers_persist_client_kind_and_session() {
    let (upstream_addr, upstream_handle, _hits) = spawn_failover_upstream().await;
    let mut config = GatewayConfig::default();
    let backend = anthropic_backend_config(
        "codex-target",
        "claude-backup",
        format!("http://{upstream_addr}"),
    );
    config.providers = vec![backend];
    config.defaults.completion = Some("claude-backup".to_string());

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "codex-client-kind").await;
    let client = reqwest::Client::new();
    let api_key = create_gateway_api_key(&client, gateway_addr).await;

    let response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .header("originator", "codex_cli_rs")
        .header("session_id", "0197-live-codex-session")
        .header("user-agent", "codex_cli_rs/0.42.0")
        .json(&json!({
            "model": "claude-backup",
            "max_tokens": 64,
            "messages": [{ "role": "user", "content": [{ "type": "text", "text": "hello" }] }]
        }))
        .send()
        .await
        .expect("send codex-style request")
        .json()
        .await
        .expect("decode response");
    assert!(
        response.get("content").is_some(),
        "expected a successful anthropic message response"
    );

    sleep(Duration::from_millis(250)).await;
    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs");
    let row = logs
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .expect("log row");
    assert_eq!(
        row.get("client_kind").and_then(Value::as_str),
        Some("codex")
    );
    assert_eq!(
        row.get("session_id").and_then(Value::as_str),
        Some("0197-live-codex-session")
    );
    assert_eq!(
        row.get("user_agent").and_then(Value::as_str),
        Some("codex_cli_rs/0.42.0")
    );

    // clientKind query filter narrows to the codex rows only.
    let filtered: Value = client
        .get(format!(
            "http://{gateway_addr}/api/logs?clientKind=codex&limit=10"
        ))
        .send()
        .await
        .expect("request filtered logs")
        .json()
        .await
        .expect("decode filtered logs");
    assert_eq!(filtered.get("total").and_then(Value::as_i64), Some(1));
    let miss: Value = client
        .get(format!(
            "http://{gateway_addr}/api/logs?clientKind=claude-code&limit=10"
        ))
        .send()
        .await
        .expect("request miss logs")
        .json()
        .await
        .expect("decode miss logs");
    assert_eq!(miss.get("total").and_then(Value::as_i64), Some(0));

    // Dashboard summary surfaces the per-client-kind 1h usage rollup.
    let summary: Value = client
        .get(format!("http://{gateway_addr}/api/dashboard/summary"))
        .send()
        .await
        .expect("request summary")
        .json()
        .await
        .expect("decode summary");
    let activity = summary
        .get("clientActivity")
        .and_then(Value::as_array)
        .expect("clientActivity array");
    let codex_row = activity
        .iter()
        .find(|entry| entry.get("clientKind").and_then(Value::as_str) == Some("codex"))
        .expect("codex row in clientActivity");
    assert_eq!(codex_row.get("requests").and_then(Value::as_i64), Some(1));
    assert_eq!(codex_row.get("sessions").and_then(Value::as_i64), Some(1));
    assert_eq!(
        summary.get("hasTraffic").and_then(Value::as_bool),
        Some(true),
        "summary should report served traffic"
    );
    // Guard-drained state: no in-flight requests at poll time.
    let status = summary
        .get("status")
        .expect("status object")
        .get("activeByClientKind")
        .expect("activeByClientKind present");
    assert!(
        status.as_object().map(|map| map.is_empty()).unwrap_or(true),
        "expected empty activeByClientKind, got {status}"
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn upstream_stream_without_usage_records_null_tokens() {
    let (upstream_addr, upstream_handle) = spawn_anthropic_upstream_without_usage().await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-anthropic".to_string(),
        label: "Mock Anthropic".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("anthropic".to_string()),
        default_model: Some("claude-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-test".to_string(),
            label: Some("Claude Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("claude-test".to_string());

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "upstream-stream-without-usage").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(
            json!({
                "model": "claude-test",
                "stream": true,
                "max_tokens": 16,
                "messages": [{"role": "user", "content": "hello"}]
            })
            .to_string(),
        )
        .send()
        .await
        .expect("send streaming request");

    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        if chunk.is_err() {
            break;
        }
    }

    sleep(Duration::from_millis(250)).await;

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs after usage-less stream")
        .json()
        .await
        .expect("decode logs after usage-less stream");
    let item = logs
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .expect("stream log item");
    assert_eq!(item.get("status_code").and_then(Value::as_i64), Some(200));
    // No usage ever reported by the upstream → NULL, not misleading zeros.
    assert_eq!(item.get("input_tokens"), Some(&Value::Null));
    assert_eq!(item.get("output_tokens"), Some(&Value::Null));
    assert_eq!(item.get("cache_read_tokens"), Some(&Value::Null));

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn non_stream_via_stream_without_usage_records_null_tokens() {
    let (upstream_addr, upstream_handle) = spawn_anthropic_upstream_without_usage().await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-anthropic".to_string(),
        label: "Mock Anthropic".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("anthropic".to_string()),
        default_model: Some("claude-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-test".to_string(),
            label: Some("Claude Test".to_string()),
            non_stream_via_stream: Some(true),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("claude-test".to_string());

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "non-stream-via-stream-without-usage").await;
    let client = reqwest::Client::new();

    // Non-stream client request; the model's non_stream_via_stream flag makes
    // the gateway consume the upstream SSE and materialize a JSON response.
    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(
            json!({
                "model": "claude-test",
                "max_tokens": 16,
                "messages": [{"role": "user", "content": "hello"}]
            })
            .to_string(),
        )
        .send()
        .await
        .expect("send materialized request");
    assert_eq!(response.status(), StatusCode::OK);
    let response_json: Value = response.json().await.expect("decode materialized response");
    assert_eq!(
        response_json["content"][0]["text"].as_str(),
        Some("hello"),
        "materialized client response keeps the streamed text"
    );

    sleep(Duration::from_millis(250)).await;

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs after usage-less materialized stream")
        .json()
        .await
        .expect("decode logs");
    let item = logs
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .expect("materialized log item");
    assert_eq!(item.get("status_code").and_then(Value::as_i64), Some(200));
    // The materialized envelope carries a zero-filled usage object for client
    // compatibility, but the upstream stream never reported usage → the log
    // must still record NULL tokens, matching the passthrough-stream path.
    assert_eq!(item.get("input_tokens"), Some(&Value::Null));
    assert_eq!(item.get("output_tokens"), Some(&Value::Null));

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn non_stream_via_stream_error_detail_keeps_upstream_body() {
    let upstream = Router::new().route(
        "/v1/messages",
        post(|| async {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "type": "error",
                    "error": {"type": "overloaded_error", "message": "upstream exploded with details"}
                })),
            )
                .into_response()
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-anthropic-503".to_string(),
        label: "Mock Anthropic 503".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("anthropic".to_string()),
        default_model: Some("claude-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-test".to_string(),
            label: Some("Claude Test".to_string()),
            non_stream_via_stream: Some(true),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("claude-test".to_string());

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "non-stream-via-stream-error-body").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(
            json!({
                "model": "claude-test",
                "max_tokens": 16,
                "messages": [{"role": "user", "content": "hello"}]
            })
            .to_string(),
        )
        .send()
        .await
        .expect("send materialized error request");
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let response_json: Value = response
        .json()
        .await
        .expect("decode passthrough error body");
    assert_eq!(
        response_json["error"]["message"].as_str(),
        Some("upstream exploded with details")
    );

    sleep(Duration::from_millis(250)).await;

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs after upstream 503")
        .json()
        .await
        .expect("decode logs");
    let item = logs
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .expect("error log item");
    assert_eq!(item.get("status_code").and_then(Value::as_i64), Some(503));
    let detail_raw = item
        .get("error_detail")
        .and_then(Value::as_str)
        .expect("error_detail present on materialized error path");
    let detail: Value = serde_json::from_str(detail_raw).expect("parse error_detail");
    assert_eq!(
        detail.get("stage").and_then(Value::as_str),
        Some("upstream")
    );
    assert_eq!(
        detail.get("upstreamStatus").and_then(Value::as_i64),
        Some(503)
    );
    let body = detail
        .get("upstreamBody")
        .and_then(Value::as_str)
        .expect("upstreamBody embedded even without payload storage");
    assert!(
        body.contains("upstream exploded with details"),
        "upstreamBody should carry the upstream error message, got: {body}"
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn materialized_non_success_body_read_failure_logs_bad_gateway() {
    // An upstream 500 whose body cannot be read becomes a 502 for the client;
    // the log must reflect the client-visible 502, not the upstream status.
    let upstream = Router::new().route(
        "/v1/messages",
        post(|| async {
            let stream = stream! {
                yield Err::<Bytes, std::io::Error>(std::io::Error::other("error body broke"));
            };
            Response::builder()
                .status(StatusCode::INTERNAL_SERVER_ERROR)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from_stream(stream))
                .expect("build broken error body")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-anthropic-broken".to_string(),
        label: "Mock Anthropic Broken".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("anthropic".to_string()),
        default_model: Some("claude-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-test".to_string(),
            label: Some("Claude Test".to_string()),
            non_stream_via_stream: Some(true),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("claude-test".to_string());

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "materialized-broken-error-body").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(
            json!({
                "model": "claude-test",
                "max_tokens": 16,
                "messages": [{"role": "user", "content": "hello"}]
            })
            .to_string(),
        )
        .send()
        .await
        .expect("send materialized broken error request");
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs after broken upstream body")
        .json()
        .await
        .expect("decode logs");
    let item = logs
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .expect("log item");
    assert_eq!(
        item.get("status_code").and_then(Value::as_i64),
        Some(502),
        "log should record the client-visible 502"
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn multi_surface_provider_routes_native_protocol_and_active_key() {
    use cc_gw_core::config::{AggregateMemberConfig, ProviderKeyConfig, ProviderModelConfig};

    // One stub upstream exposing two protocol surfaces at different paths,
    // recording every hit's Authorization header and request body.
    let hits: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let hits_for_anthropic = Arc::clone(&hits);
    let hits_for_openai = Arc::clone(&hits);
    let upstream = Router::new()
        .route(
            "/anthropic-surface/v1/messages",
            post(
                move |headers: HeaderMap, AxumJson(payload): AxumJson<Value>| {
                    let hits = Arc::clone(&hits_for_anthropic);
                    async move {
                        record_payload(
                            &hits,
                            &json!({
                                "surface": "anthropic",
                                "auth": headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok()),
                                "hasMessagesField": payload.get("messages").is_some(),
                            }),
                        );
                        Json(json!({
                            "id": "msg_surface",
                            "type": "message",
                            "role": "assistant",
                            "model": "m",
                            "content": [{"type": "text", "text": "hi"}],
                            "stop_reason": "end_turn",
                            "usage": {"input_tokens": 3, "output_tokens": 2}
                        }))
                    }
                },
            ),
        )
        .route(
            "/openai-surface/v1/chat/completions",
            post(
                move |headers: HeaderMap, AxumJson(payload): AxumJson<Value>| {
                    let hits = Arc::clone(&hits_for_openai);
                    async move {
                        record_payload(
                            &hits,
                            &json!({
                                "surface": "openai",
                                "auth": headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok()),
                                "hasMessagesField": payload.get("messages").is_some(),
                            }),
                        );
                        Json(json!({
                            "id": "chatcmpl_surface",
                            "object": "chat.completion",
                            "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi"}, "finish_reason": "stop"}],
                            "usage": {"prompt_tokens": 3, "completion_tokens": 2}
                        }))
                    }
                },
            ),
        );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let dual_surface_provider = |active_key_id: &str| cc_gw_core::config::ProviderConfig {
        id: "dual-surface".to_string(),
        label: "Dual Surface".to_string(),
        base_url: format!("http://{upstream_addr}/openai-surface"),
        provider_type: Some("openai".to_string()),
        default_model: Some("m".to_string()),
        models: vec![ProviderModelConfig {
            id: "m".to_string(),
            label: Some("M".to_string()),
            ..Default::default()
        }],
        endpoints: vec![
            cc_gw_core::config::ProviderEndpointConfig {
                id: "anthropic".to_string(),
                label: None,
                protocol: "anthropic".to_string(),
                base_url: format!("http://{upstream_addr}/anthropic-surface"),
            },
            cc_gw_core::config::ProviderEndpointConfig {
                id: "openai".to_string(),
                label: None,
                protocol: "openai".to_string(),
                base_url: format!("http://{upstream_addr}/openai-surface"),
            },
        ],
        keys: vec![
            ProviderKeyConfig {
                id: "a".to_string(),
                label: Some("备用".to_string()),
                value: "sk-a".to_string(),
                active: Some(active_key_id == "a"),
                ..Default::default()
            },
            ProviderKeyConfig {
                id: "b".to_string(),
                label: Some("主力".to_string()),
                value: "sk-b".to_string(),
                active: Some(active_key_id == "b"),
                ..Default::default()
            },
        ],
        ..cc_gw_core::config::ProviderConfig::default()
    };

    let build_config = |active_key_id: &str| {
        let mut config = GatewayConfig::default();
        config.providers = vec![
            dual_surface_provider(active_key_id),
            cc_gw_core::config::ProviderConfig {
                id: "team".to_string(),
                label: "Team".to_string(),
                provider_type: Some(cc_gw_core::config::AGGREGATE_PROVIDER_TYPE.to_string()),
                models: vec![ProviderModelConfig {
                    id: "team-model".to_string(),
                    label: None,
                    members: Some(vec![AggregateMemberConfig {
                        target: "dual-surface:m".to_string(),
                    }]),
                    ..Default::default()
                }],
                ..cc_gw_core::config::ProviderConfig::default()
            },
        ];
        for endpoint in ["anthropic", "openai"] {
            let routing = config.endpoint_routing.get_mut(endpoint).unwrap();
            routing
                .model_routes
                .insert("m".to_string(), "dual-surface:m".to_string());
            routing
                .model_routes
                .insert("team-model".to_string(), "team:team-model".to_string());
        }
        config
    };

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(build_config("b"), "multi-surface-provider").await;
    let client = reqwest::Client::new();

    // 1) Anthropic request → native anthropic surface, no conversion, active
    //    named key b authenticates.
    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(
            json!({
                "model": "m",
                "max_tokens": 16,
                "messages": [{"role": "user", "content": "hello"}]
            })
            .to_string(),
        )
        .send()
        .await
        .expect("send anthropic request");
    assert_eq!(response.status(), StatusCode::OK);
    let response_json: Value = response.json().await.expect("decode anthropic response");
    assert_eq!(response_json["type"].as_str(), Some("message"));

    // 2) OpenAI request → native openai surface.
    let response = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .json(&json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .send()
        .await
        .expect("send openai request");
    assert_eq!(response.status(), StatusCode::OK);

    // 3) Aggregate member pointing at the dual-surface provider also resolves
    //    through the matching anthropic surface.
    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(
            json!({
                "model": "team-model",
                "max_tokens": 16,
                "messages": [{"role": "user", "content": "hello"}]
            })
            .to_string(),
        )
        .send()
        .await
        .expect("send aggregate request");
    assert_eq!(response.status(), StatusCode::OK);

    sleep(Duration::from_millis(150)).await;
    {
        let hits = hits.lock().expect("lock hits");
        let anthropic_hits: Vec<&Value> = hits
            .iter()
            .filter(|hit| hit["surface"].as_str() == Some("anthropic"))
            .collect();
        assert_eq!(anthropic_hits.len(), 2, "direct + aggregate anthropic hits");
        for hit in &anthropic_hits {
            assert_eq!(hit["auth"].as_str(), Some("Bearer sk-b"));
            assert_eq!(hit["hasMessagesField"].as_bool(), Some(true));
        }
        let openai_hits: Vec<&Value> = hits
            .iter()
            .filter(|hit| hit["surface"].as_str() == Some("openai"))
            .collect();
        assert_eq!(openai_hits.len(), 1);
        assert_eq!(openai_hits[0]["auth"].as_str(), Some("Bearer sk-b"));
        assert_eq!(openai_hits[0]["hasMessagesField"].as_bool(), Some(true));
    }

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);

    // 4) Flipping the active named key changes the upstream credential.
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(build_config("a"), "multi-surface-provider-key-a").await;
    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(
            json!({
                "model": "m",
                "max_tokens": 16,
                "messages": [{"role": "user", "content": "hello"}]
            })
            .to_string(),
        )
        .send()
        .await
        .expect("send request with flipped key");
    assert_eq!(response.status(), StatusCode::OK);
    sleep(Duration::from_millis(150)).await;
    {
        let hits = hits.lock().expect("lock hits");
        let last = hits.last().expect("hit recorded after key flip");
        assert_eq!(last["surface"].as_str(), Some("anthropic"));
        assert_eq!(last["auth"].as_str(), Some("Bearer sk-a"));
    }

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

fn gemini_native_provider(base_url: String) -> cc_gw_core::config::ProviderConfig {
    cc_gw_core::config::ProviderConfig {
        id: "gemini-native".to_string(),
        label: "Gemini Native".to_string(),
        base_url,
        api_key: Some("provider-secret".to_string()),
        provider_type: Some("gemini".to_string()),
        default_model: Some("gemini-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gemini-test".to_string(),
            label: Some("Gemini Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }
}

fn gemini_routing_config(provider: cc_gw_core::config::ProviderConfig) -> GatewayConfig {
    let mut config = GatewayConfig::default();
    config.providers = vec![provider];
    config
        .endpoint_routing
        .get_mut("gemini")
        .expect("built-in gemini routing")
        .model_routes
        .insert(
            "gemini-test".to_string(),
            "gemini-native:gemini-test".to_string(),
        );
    config
}

#[tokio::test]
async fn gemini_native_generate_content_passes_through_unchanged() {
    // The upstream records the exact path, query and credential headers so we
    // can prove the gateway neither rewrites the payload nor leaks the
    // client's Gemini key.
    let hits: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let hits_for_upstream = Arc::clone(&hits);
    let upstream = Router::new().route(
        "/v1beta/{*path}",
        post(
            move |AxumPath(path): AxumPath<String>,
                  uri: axum::http::Uri,
                  headers: HeaderMap,
                  AxumJson(payload): AxumJson<Value>| {
                let hits = Arc::clone(&hits_for_upstream);
                async move {
                    record_payload(
                        &hits,
                        &json!({
                            "path": path,
                            "query": uri.query(),
                            "xGoogApiKey": headers
                                .get("x-goog-api-key")
                                .and_then(|value| value.to_str().ok()),
                            "authorization": headers
                                .get(header::AUTHORIZATION)
                                .and_then(|value| value.to_str().ok()),
                            "xApiKey": headers
                                .get("x-api-key")
                                .and_then(|value| value.to_str().ok()),
                            "body": payload,
                        }),
                    );
                    Json(json!({
                        "candidates": [{
                            "content": {
                                "role": "model",
                                "parts": [{"text": "gemini says hi"}]
                            },
                            "finishReason": "STOP"
                        }],
                        "usageMetadata": {
                            "promptTokenCount": 4,
                            "candidatesTokenCount": 2,
                            "totalTokenCount": 6
                        }
                    }))
                }
            },
        ),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let config = gemini_routing_config(gemini_native_provider(format!("http://{upstream_addr}")));
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "gemini-generate-content").await;
    let client = reqwest::Client::new();

    // The caller supplies its Gemini credential via `?key=`, plus an unrelated
    // query parameter that must survive the hop. Antigravity-style clients may
    // also send their own Google OAuth bearer; the gateway key must still win.
    let response = client
        .post(format!(
            "http://{gateway_addr}/v1beta/models/gemini-test:generateContent?key=client-key&foo=bar"
        ))
        .header("authorization", "Bearer google-oauth-token")
        .json(&json!({
            "contents": [{
                "role": "user",
                "parts": [{"text": "hello"}]
            }]
        }))
        .send()
        .await
        .expect("send gemini generateContent request");
    assert_eq!(response.status(), StatusCode::OK);
    let response_json: Value = response.json().await.expect("decode gemini response");
    assert_eq!(
        response_json["candidates"][0]["content"]["parts"][0]["text"].as_str(),
        Some("gemini says hi")
    );

    sleep(Duration::from_millis(150)).await;
    let hits = hits.lock().expect("lock hits");
    assert_eq!(hits.len(), 1);
    let hit = &hits[0];
    // Model and action come from the URL path; the body has no `model` field
    // and the proxy must not inject one for native Gemini passthrough.
    assert_eq!(
        hit["path"].as_str(),
        Some("models/gemini-test:generateContent")
    );
    assert_eq!(hit["query"].as_str(), Some("foo=bar"));
    assert_eq!(hit["xGoogApiKey"].as_str(), Some("provider-secret"));
    assert_eq!(hit["authorization"].as_str(), None);
    assert_eq!(hit["xApiKey"].as_str(), None);
    assert_eq!(
        hit["body"],
        json!({
            "contents": [{
                "role": "user",
                "parts": [{"text": "hello"}]
            }]
        })
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn gemini_ingress_treats_an_empty_goog_key_as_absent() {
    let upstream = Router::new().route(
        "/v1beta/{*path}",
        post(|| async {
            Json(json!({
                "candidates": [{
                    "content": {
                        "role": "model",
                        "parts": [{"text": "ok"}]
                    },
                    "finishReason": "STOP"
                }]
            }))
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let config = gemini_routing_config(gemini_native_provider(format!("http://{upstream_addr}")));
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "gemini-empty-goog-key").await;
    let client = reqwest::Client::new();

    // Disable the auto-created wildcard key so a missing credential really
    // fails; otherwise the wildcard would mask the header-handling bug.
    let keys: Value = client
        .get(format!("http://{gateway_addr}/api/keys"))
        .send()
        .await
        .expect("list api keys")
        .json()
        .await
        .expect("decode api keys");
    let wildcard_id = keys
        .as_array()
        .expect("api keys array")
        .iter()
        .find(|key| key["isWildcard"].as_bool().unwrap_or(false))
        .and_then(|key| key["id"].as_i64())
        .expect("wildcard key");
    let disable = client
        .patch(format!("http://{gateway_addr}/api/keys/{wildcard_id}"))
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .expect("disable wildcard key");
    assert_eq!(disable.status(), StatusCode::OK);

    let api_key = create_gateway_api_key(&client, gateway_addr).await;

    // Some SDKs emit an empty `x-goog-api-key` while authenticating with a
    // bearer. An empty header is not a credential, so the bearer must win.
    let response = client
        .post(format!(
            "http://{gateway_addr}/v1beta/models/gemini-test:generateContent"
        ))
        .header("x-goog-api-key", "")
        .header("authorization", format!("Bearer {api_key}"))
        .json(&json!({
            "contents": [{
                "role": "user",
                "parts": [{"text": "hi"}]
            }]
        }))
        .send()
        .await
        .expect("send gemini request");
    assert_eq!(response.status(), StatusCode::OK);

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn gemini_native_stream_adds_alt_sse_and_logs_usage() {
    let hits: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let hits_for_upstream = Arc::clone(&hits);
    let upstream = Router::new().route(
        "/v1beta/{*path}",
        post(
            move |AxumPath(path): AxumPath<String>,
                  uri: axum::http::Uri,
                  AxumJson(payload): AxumJson<Value>| {
                let hits = Arc::clone(&hits_for_upstream);
                async move {
                    record_payload(
                        &hits,
                        &json!({
                            "path": path,
                            "query": uri.query(),
                            "body": payload,
                        }),
                    );
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "text/event-stream")
                        .body(Body::from(
                            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"hi\"}]}}]}\n\n\
                             data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\" there\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":10,\"candidatesTokenCount\":5,\"thoughtsTokenCount\":3,\"cachedContentTokenCount\":4,\"totalTokenCount\":18}}\n\n",
                        ))
                        .expect("build gemini stream response")
                }
            },
        ),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let config = gemini_routing_config(gemini_native_provider(format!("http://{upstream_addr}")));
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "gemini-stream-generate-content").await;
    let client = reqwest::Client::new();

    // No `alt=sse` from the client: the gateway must add it for the streaming
    // action, and `key=` must stay local.
    let response = client
        .post(format!(
            "http://{gateway_addr}/v1beta/models/gemini-test:streamGenerateContent?key=client-key"
        ))
        .json(&json!({
            "contents": [{
                "role": "user",
                "parts": [{"text": "hello"}]
            }]
        }))
        .send()
        .await
        .expect("send gemini stream request");
    let status = response.status();
    let body = response.text().await.expect("read gemini stream body");
    assert_eq!(status, StatusCode::OK, "unexpected stream failure: {body}");
    assert_eq!(
        body.contains("usageMetadata"),
        true,
        "stream is passed through: {body}"
    );

    sleep(Duration::from_millis(150)).await;
    {
        let hits = hits.lock().expect("lock hits");
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0]["path"].as_str(),
            Some("models/gemini-test:streamGenerateContent")
        );
        assert_eq!(hits[0]["query"].as_str(), Some("alt=sse"));
    }

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs response");
    let item = logs["items"]
        .as_array()
        .and_then(|items| items.first())
        .expect("log item");
    assert_eq!(item["stream"].as_bool(), Some(true));
    assert_eq!(item["input_tokens"].as_i64(), Some(10));
    // Gemini reports "candidates + thoughts" as the billable output.
    assert_eq!(item["output_tokens"].as_i64(), Some(8));
    assert_eq!(item["reasoning_tokens"].as_i64(), Some(3));
    assert_eq!(item["cache_read_tokens"].as_i64(), Some(4));

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn gemini_models_list_and_get_come_from_the_routing_surface() {
    let config = gemini_routing_config(gemini_native_provider(
        "https://generativelanguage.googleapis.com".to_string(),
    ));
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "gemini-models-list").await;
    let client = reqwest::Client::new();

    let list: Value = client
        .get(format!(
            "http://{gateway_addr}/v1beta/models?key=client-key"
        ))
        .send()
        .await
        .expect("list gemini models")
        .json()
        .await
        .expect("decode gemini models");
    let models = list["models"].as_array().expect("models array");
    let entry = models
        .iter()
        .find(|entry| entry["name"] == "models/gemini-test")
        .expect("routed model is listed");
    let methods: Vec<&str> = entry["supportedGenerationMethods"]
        .as_array()
        .expect("generation methods")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(methods.contains(&"generateContent"));
    assert!(methods.contains(&"streamGenerateContent"));
    assert!(methods.contains(&"countTokens"));

    let single: Value = client
        .get(format!("http://{gateway_addr}/v1beta/models/gemini-test"))
        .send()
        .await
        .expect("get gemini model")
        .json()
        .await
        .expect("decode gemini model");
    assert_eq!(single["name"].as_str(), Some("models/gemini-test"));

    let missing = client
        .get(format!("http://{gateway_addr}/v1beta/models/not-routed"))
        .send()
        .await
        .expect("get missing gemini model");
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let missing_json: Value = missing.json().await.expect("decode gemini error");
    assert_eq!(missing_json["error"]["status"].as_str(), Some("NOT_FOUND"));

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn custom_endpoint_gemini_protocol_routes_native_requests() {
    let hits: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let hits_for_upstream = Arc::clone(&hits);
    let upstream = Router::new().route(
        "/v1beta/{*path}",
        post(
            move |AxumPath(path): AxumPath<String>, uri: axum::http::Uri, headers: HeaderMap| {
                let hits = Arc::clone(&hits_for_upstream);
                async move {
                    record_payload(
                        &hits,
                        &json!({
                            "path": path,
                            "query": uri.query(),
                            "xGoogApiKey": headers
                                .get("x-goog-api-key")
                                .and_then(|value| value.to_str().ok()),
                        }),
                    );
                    Json(json!({ "totalTokens": 7 }))
                }
            },
        ),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![gemini_native_provider(format!("http://{upstream_addr}"))];
    config
        .custom_endpoints
        .push(cc_gw_core::config::CustomEndpointConfig {
            id: "team-gemini".to_string(),
            label: "Team Gemini".to_string(),
            enabled: Some(true),
            paths: vec![cc_gw_core::config::EndpointPathConfig {
                path: "/team-gemini".to_string(),
                protocol: "gemini".to_string(),
            }],
            routing: Some(cc_gw_core::config::EndpointRoutingConfig {
                model_routes: [(
                    "gemini-test".to_string(),
                    "gemini-native:gemini-test".to_string(),
                )]
                .into_iter()
                .collect(),
                ..cc_gw_core::config::EndpointRoutingConfig::default()
            }),
            ..cc_gw_core::config::CustomEndpointConfig::default()
        });
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "custom-gemini-endpoint").await;
    let client = reqwest::Client::new();

    // Custom-endpoint model discovery is served from its own routing surface.
    let list: Value = client
        .get(format!("http://{gateway_addr}/team-gemini/v1beta/models"))
        .send()
        .await
        .expect("list custom gemini models")
        .json()
        .await
        .expect("decode custom gemini models");
    assert_eq!(
        list["models"][0]["name"].as_str(),
        Some("models/gemini-test")
    );

    // Token counting forwards as a real native action (the gateway does not
    // fabricate a count locally for Gemini).
    let count: Value = client
        .post(format!(
            "http://{gateway_addr}/team-gemini/v1beta/models/gemini-test:countTokens"
        ))
        .json(&json!({
            "contents": [{"role": "user", "parts": [{"text": "hi"}]}]
        }))
        .send()
        .await
        .expect("send gemini countTokens request")
        .json()
        .await
        .expect("decode countTokens response");
    assert_eq!(count["totalTokens"].as_i64(), Some(7));

    sleep(Duration::from_millis(150)).await;
    let hits = hits.lock().expect("lock hits");
    assert_eq!(hits.len(), 1);
    assert_eq!(
        hits[0]["path"].as_str(),
        Some("models/gemini-test:countTokens")
    );
    assert_eq!(hits[0]["xGoogApiKey"].as_str(), Some("provider-secret"));

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn provider_models_probe_merges_all_surfaces() {
    // Primary surface lists one model; the anthropic endpoint lists another
    // (plus a duplicate of the primary's); the openai endpoint has no
    // models route at all (404) and must not fail the whole probe.
    let upstream = Router::new()
        .route(
            "/primary-surface/v1/models",
            get(|| async { Json(json!({"data": [{"id": "primary-model"}]})) }),
        )
        .route(
            "/anthropic-surface/v1/models",
            get(|| async {
                Json(json!({"data": [{"id": "anthropic-model"}, {"id": "primary-model"}]}))
            }),
        );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "multi-probe".to_string(),
        label: "Multi Probe".to_string(),
        base_url: format!("http://{upstream_addr}/primary-surface"),
        provider_type: Some("openai".to_string()),
        default_model: Some("primary-model".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "primary-model".to_string(),
            label: None,
            ..Default::default()
        }],
        endpoints: vec![
            cc_gw_core::config::ProviderEndpointConfig {
                id: "anthropic".to_string(),
                label: None,
                protocol: "anthropic".to_string(),
                base_url: format!("http://{upstream_addr}/anthropic-surface"),
            },
            cc_gw_core::config::ProviderEndpointConfig {
                id: "openai".to_string(),
                label: None,
                protocol: "openai".to_string(),
                // No /v1/models route on this surface — probe failure tolerated.
                base_url: format!("http://{upstream_addr}/openai-surface"),
            },
        ],
        ..cc_gw_core::config::ProviderConfig::default()
    }];

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "multi-surface-probe").await;
    let client = reqwest::Client::new();

    let probe: Value = client
        .post(format!(
            "http://{gateway_addr}/api/providers/multi-probe/models/probe"
        ))
        .send()
        .await
        .expect("request models probe")
        .json()
        .await
        .expect("decode models probe");
    assert_eq!(probe["ok"].as_bool(), Some(true), "probe response: {probe}");
    let models: Vec<String> = probe["models"]
        .as_array()
        .expect("models array")
        .iter()
        .map(|model| model["id"].as_str().expect("model id").to_string())
        .collect();
    assert!(models.contains(&"primary-model".to_string()), "{models:?}");
    assert!(
        models.contains(&"anthropic-model".to_string()),
        "{models:?}"
    );
    assert_eq!(models.len(), 2, "duplicate ids must be merged: {models:?}");

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_to_openai_retry_drops_metadata_and_tool_choice() {
    let attempts = Arc::new(Mutex::new(Vec::<Value>::new()));
    let attempts_for_route = Arc::clone(&attempts);
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let attempts = Arc::clone(&attempts_for_route);
            async move {
                record_payload(&attempts, &payload);
                if payload.get("metadata").is_some() || payload.get("tool_choice").is_some() {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": "unsupported metadata/tool_choice" })),
                    )
                        .into_response()
                } else {
                    Json(json!({
                        "choices": [{
                            "message": { "content": "retry-ok" }
                        }],
                        "usage": {
                            "prompt_tokens": 4,
                            "completion_tokens": 2
                        }
                    }))
                    .into_response()
                }
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "retry-openai".to_string(),
        label: "Retry OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("retry-openai:gpt-test".to_string());
    if let Some(anthropic) = config.endpoint_routing.get_mut("anthropic") {
        anthropic.defaults.completion = Some("retry-openai:gpt-test".to_string());
        anthropic.compatibility =
            Some(cc_gw_core::config::EndpointCompatibilityConfig { enabled: true });
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-retry").await;
    let client = reqwest::Client::new();

    let response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-test",
            "max_tokens": 128,
            "metadata": { "user_id": "user-1" },
            "tool_choice": { "type": "tool", "name": "lookup" },
            "messages": [{
                "role": "user",
                "content": [{ "type": "text", "text": "hello" }]
            }]
        }))
        .send()
        .await
        .expect("send anthropic request")
        .json()
        .await
        .expect("decode anthropic response");

    assert_eq!(
        response
            .get("content")
            .and_then(Value::as_array)
            .and_then(|items| items.first())
            .and_then(|item| item.get("text"))
            .and_then(Value::as_str),
        Some("retry-ok")
    );

    let recorded = attempts.lock().expect("lock attempts");
    assert_eq!(recorded.len(), 2);
    assert!(recorded[0].get("metadata").is_some());
    assert!(recorded[0].get("tool_choice").is_some());
    assert!(recorded[1].get("metadata").is_none());
    assert!(recorded[1].get("tool_choice").is_none());
    drop(recorded);

    // The successful structural retry was learned: the next request starts in
    // the downgraded mode instead of probing the standard body again.
    let cached_response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-test",
            "max_tokens": 128,
            "metadata": { "user_id": "user-1" },
            "tool_choice": { "type": "tool", "name": "lookup" },
            "messages": [{
                "role": "user",
                "content": [{ "type": "text", "text": "hello" }]
            }]
        }))
        .send()
        .await
        .expect("send cached anthropic request");
    assert_eq!(cached_response.status(), StatusCode::OK);

    let recorded = attempts.lock().expect("lock attempts");
    assert_eq!(recorded.len(), 3);
    assert!(recorded[2].get("metadata").is_none());
    assert!(recorded[2].get("tool_choice").is_none());
    drop(recorded);

    let db_path = home_dir.join("data").join("gateway.db");
    let events = list_events(
        &db_path,
        10,
        None,
        None,
        Some("openai_compatibility_mode_learned"),
        None,
    )
    .expect("list compatibility mode events");
    assert_eq!(events.events.len(), 1);
    assert_eq!(
        events.events[0].mode.as_deref(),
        Some("strip-metadata-tool-choice")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

/// Auth/billing/rate-limit/server failures are not body-shape errors: the
/// compatibility retry must not fire, nothing may be learned, and the upstream
/// response passes through unchanged.
#[tokio::test]
async fn anthropic_to_openai_does_not_retry_non_structural_statuses() {
    let attempts = Arc::new(Mutex::new(Vec::<Value>::new()));
    let attempts_for_route = Arc::clone(&attempts);
    let upstream_status = Arc::new(Mutex::new(StatusCode::TOO_MANY_REQUESTS));
    let status_for_route = Arc::clone(&upstream_status);
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let attempts = Arc::clone(&attempts_for_route);
            let status = Arc::clone(&status_for_route);
            async move {
                record_payload(&attempts, &payload);
                let status = *status.lock().expect("lock upstream status");
                (
                    status,
                    Json(json!({ "error": { "message": "transient upstream failure" } })),
                )
                    .into_response()
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "flaky-openai".to_string(),
        label: "Flaky OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("flaky-openai:gpt-test".to_string());
    if let Some(anthropic) = config.endpoint_routing.get_mut("anthropic") {
        anthropic.defaults.completion = Some("flaky-openai:gpt-test".to_string());
        anthropic.compatibility =
            Some(cc_gw_core::config::EndpointCompatibilityConfig { enabled: true });
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-non-structural-statuses").await;
    let client = reqwest::Client::new();
    let request_body = json!({
        "model": "claude-test",
        "max_tokens": 128,
        "metadata": { "user_id": "user-1" },
        "tool_choice": { "type": "tool", "name": "lookup" },
        "messages": [{
            "role": "user",
            "content": [{ "type": "text", "text": "hello" }]
        }]
    });

    for (index, upstream_code) in [429_u16, 401, 503].into_iter().enumerate() {
        *upstream_status.lock().expect("lock upstream status") =
            StatusCode::from_u16(upstream_code).expect("valid status");
        let response = client
            .post(format!("http://{gateway_addr}/v1/messages"))
            .json(&request_body)
            .send()
            .await
            .expect("send anthropic request");
        assert_eq!(
            response.status().as_u16(),
            upstream_code,
            "upstream status must pass through unchanged"
        );

        let recorded = attempts.lock().expect("lock attempts");
        assert_eq!(
            recorded.len(),
            index + 1,
            "status {upstream_code} must produce exactly one upstream attempt"
        );
        let attempt = recorded.last().expect("attempt payload");
        assert!(
            attempt.get("metadata").is_some(),
            "status {upstream_code} must not downgrade the request body"
        );
        assert!(
            attempt.get("tool_choice").is_some(),
            "status {upstream_code} must not downgrade the request body"
        );
    }

    let db_path = home_dir.join("data").join("gateway.db");
    let events = list_events(
        &db_path,
        10,
        None,
        None,
        Some("openai_compatibility_mode_learned"),
        None,
    )
    .expect("list compatibility mode events");
    assert!(
        events.events.is_empty(),
        "transient failures must not learn a compatibility mode"
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_to_openai_does_not_retry_when_compatibility_disabled() {
    let attempts = Arc::new(Mutex::new(Vec::<Value>::new()));
    let attempts_for_route = Arc::clone(&attempts);
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let attempts = Arc::clone(&attempts_for_route);
            async move {
                record_payload(&attempts, &payload);
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "unsupported metadata/tool_choice" })),
                )
                    .into_response()
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "strict-openai".to_string(),
        label: "Strict OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("strict-openai:gpt-test".to_string());
    if let Some(anthropic) = config.endpoint_routing.get_mut("anthropic") {
        anthropic.defaults.completion = Some("strict-openai:gpt-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-compat-disabled").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-test",
            "max_tokens": 128,
            "metadata": { "user_id": "user-1" },
            "tool_choice": { "type": "tool", "name": "lookup" },
            "messages": [{
                "role": "user",
                "content": [{ "type": "text", "text": "hello" }]
            }]
        }))
        .send()
        .await
        .expect("send anthropic request");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let recorded = attempts.lock().expect("lock attempts");
    assert_eq!(recorded.len(), 1);
    assert!(recorded[0].get("metadata").is_some());
    assert!(recorded[0].get("tool_choice").is_some());

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_to_openai_retry_summarizes_tool_roundtrip_and_normalizes_tokens() {
    let attempts = Arc::new(Mutex::new(Vec::<Value>::new()));
    let attempts_for_route = Arc::clone(&attempts);
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let attempts = Arc::clone(&attempts_for_route);
            async move {
                record_payload(&attempts, &payload);
                let has_unsupported_tooling = payload
                    .get("messages")
                    .and_then(Value::as_array)
                    .is_some_and(|messages| {
                        messages.iter().any(|message| {
                            message.get("role").and_then(Value::as_str) == Some("tool")
                                || message.get("tool_calls").is_some()
                        })
                    });
                let has_unsupported_tokens = payload.get("max_completion_tokens").is_some();
                if has_unsupported_tooling || has_unsupported_tokens {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({
                            "error": {
                                "message": "未正常接收到prompt参数。",
                                "type": "invalid_request_error"
                            }
                        })),
                    )
                        .into_response()
                } else {
                    Json(json!({
                        "choices": [{
                            "message": {
                                "content": "我继续看核心 crate。",
                                "tool_calls": [{
                                    "id": "call_read_lib",
                                    "type": "function",
                                    "function": {
                                        "name": "Read",
                                        "arguments": "{\"file_path\":\"/Users/chenpu/workspace/claude-code/cc-gw2/crates/cc-gw-core/src/lib.rs\"}"
                                    }
                                }]
                            },
                            "finish_reason": "tool_calls"
                        }],
                        "usage": {
                            "prompt_tokens": 4,
                            "completion_tokens": 2
                        }
                    }))
                    .into_response()
                }
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "compat-openai".to_string(),
        label: "Compat OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        // A confirmed reasoning model: the gateway authoritatively renames
        // `max_tokens` to `max_completion_tokens`, and the compatibility retry
        // ladder has to undo it when the upstream rejects the rename.
        default_model: Some("gpt-5.2".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-5.2".to_string(),
            label: Some("GPT 5.2".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("compat-openai:gpt-5.2".to_string());
    if let Some(anthropic) = config.endpoint_routing.get_mut("anthropic") {
        anthropic.defaults.completion = Some("compat-openai:gpt-5.2".to_string());
        anthropic.compatibility =
            Some(cc_gw_core::config::EndpointCompatibilityConfig { enabled: true });
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-tool-roundtrip-compat").await;
    let client = reqwest::Client::new();
    let request_body = json!({
        "model": "claude-test",
        "max_tokens": 128,
        "thinking": true,
        "metadata": { "user_id": "user-1" },
        "tools": [{
            "name": "lookup",
            "description": "Lookup data",
            "input_schema": { "type": "object", "properties": {} }
        }],
        "messages": [
            {
                "role": "assistant",
                "content": [{
                    "type": "tool_use",
                    "id": "toolu_1",
                    "name": "lookup",
                    "input": { "q": "weather" }
                }]
            },
            {
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "toolu_1",
                    "content": [{ "type": "text", "text": "sunny" }]
                }]
            }
        ]
    });

    let response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&request_body)
        .send()
        .await
        .expect("send anthropic request")
        .json()
        .await
        .expect("decode anthropic response");

    assert!(
        response
            .get("content")
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().any(|item| {
                item.get("type").and_then(Value::as_str) == Some("tool_use")
                    && item.get("name").and_then(Value::as_str) == Some("Read")
                    && item.get("id").and_then(Value::as_str) == Some("call_read_lib")
            }))
    );

    let recorded = attempts.lock().expect("lock attempts");
    assert_eq!(recorded.len(), 3);
    assert!(recorded[0].get("tools").is_some());
    assert!(recorded[0].get("max_completion_tokens").is_some());
    assert!(
        recorded[0]
            .get("messages")
            .and_then(Value::as_array)
            .is_some_and(|messages| {
                messages.iter().any(|message| {
                    message.get("role").and_then(Value::as_str) == Some("tool")
                        || message.get("tool_calls").is_some()
                })
            })
    );
    assert!(recorded[1].get("metadata").is_none());
    assert!(recorded[1].get("tools").is_some());
    assert!(recorded[1].get("max_completion_tokens").is_some());
    assert!(recorded[2].get("tools").is_some());
    assert!(recorded[2].get("max_completion_tokens").is_none());
    assert_eq!(recorded[2].get("max_tokens"), Some(&json!(128)));
    assert!(
        recorded[2]
            .get("messages")
            .and_then(Value::as_array)
            .is_some_and(|messages| {
                messages.iter().all(|message| {
                    message.get("role").and_then(Value::as_str) != Some("tool")
                        && message.get("tool_calls").is_none()
                })
            })
    );
    drop(recorded);

    let cached_response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&request_body)
        .send()
        .await
        .expect("send cached anthropic request")
        .json()
        .await
        .expect("decode cached anthropic response");
    assert!(
        cached_response
            .get("content")
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().any(|item| {
                item.get("type").and_then(Value::as_str) == Some("tool_use")
                    && item.get("name").and_then(Value::as_str) == Some("Read")
                    && item.get("id").and_then(Value::as_str) == Some("call_read_lib")
            }))
    );
    let recorded = attempts.lock().expect("lock attempts");
    assert_eq!(recorded.len(), 4);
    assert!(recorded[3].get("tools").is_some());
    assert!(recorded[3].get("max_completion_tokens").is_none());
    assert_eq!(recorded[3].get("max_tokens"), Some(&json!(128)));
    assert!(
        recorded[3]
            .get("messages")
            .and_then(Value::as_array)
            .is_some_and(|messages| {
                messages.iter().all(|message| {
                    message.get("role").and_then(Value::as_str) != Some("tool")
                        && message.get("tool_calls").is_none()
                })
            })
    );
    drop(recorded);

    let no_tools_response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-test",
            "max_tokens": 128,
            "thinking": true,
            "metadata": { "user_id": "user-1" },
            "messages": [{
                "role": "user",
                "content": [{ "type": "text", "text": "hello" }]
            }]
        }))
        .send()
        .await
        .expect("send no-tools anthropic request")
        .json()
        .await
        .expect("decode no-tools anthropic response");
    assert!(
        no_tools_response
            .get("content")
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().any(|item| {
                item.get("type").and_then(Value::as_str) == Some("tool_use")
                    && item.get("id").and_then(Value::as_str) == Some("call_read_lib")
            }))
    );
    let recorded = attempts.lock().expect("lock attempts");
    assert_eq!(recorded.len(), 7);
    assert!(recorded[4].get("tools").is_none());
    assert!(recorded[4].get("max_completion_tokens").is_some());
    assert!(recorded[5].get("tools").is_none());
    assert!(recorded[5].get("max_completion_tokens").is_some());
    assert!(recorded[6].get("tools").is_none());
    assert!(recorded[6].get("max_completion_tokens").is_none());
    assert_eq!(recorded[6].get("max_tokens"), Some(&json!(128)));
    drop(recorded);

    let db_path = home_dir.join("data").join("gateway.db");
    let events = list_events(
        &db_path,
        10,
        None,
        None,
        Some("openai_compatibility_mode_learned"),
        None,
    )
    .expect("list compatibility mode events");
    assert_eq!(events.events.len(), 2);
    assert_eq!(events.events[0].mode.as_deref(), Some("compatibility"));
    assert_eq!(
        events.events[1].mode.as_deref(),
        Some("tool-history-compatibility")
    );
    assert_eq!(
        events.events[0]
            .details
            .as_ref()
            .and_then(|details| details.get("provider"))
            .and_then(Value::as_str),
        Some("compat-openai")
    );
    assert_eq!(
        events.events[0]
            .details
            .as_ref()
            .and_then(|details| details.get("targetProtocol"))
            .and_then(Value::as_str),
        Some("openai-chat")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn openai_responses_same_protocol_does_not_retry_or_strip_metadata() {
    let attempts = Arc::new(Mutex::new(Vec::<Value>::new()));
    let attempts_for_route = Arc::clone(&attempts);
    let upstream = Router::new().route(
        "/v1/responses",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let attempts = Arc::clone(&attempts_for_route);
            async move {
                record_payload(&attempts, &payload);
                if payload.get("metadata").is_some() || payload.get("tool_choice").is_some() {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": "unsupported metadata/tool_choice" })),
                    )
                        .into_response()
                } else {
                    Json(json!({
                        "object": "response",
                        "output": [{
                            "id": "out_1",
                            "type": "output_message",
                            "role": "assistant",
                            "content": [{
                                "type": "output_text",
                                "text": "retry-ok"
                            }]
                        }],
                        "output_text": "retry-ok",
                        "usage": {
                            "input_tokens": 4,
                            "output_tokens": 2
                        }
                    }))
                    .into_response()
                }
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "retry-openai-responses".to_string(),
        label: "Retry OpenAI Responses".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("retry-openai-responses:gpt-test".to_string());
    if let Some(openai) = config.endpoint_routing.get_mut("openai") {
        openai.defaults.completion = Some("retry-openai-responses:gpt-test".to_string());
        // Even with compatibility enabled, a same-protocol request keeps the
        // standard body and never enters the lossy retry ladder.
        openai.compatibility =
            Some(cc_gw_core::config::EndpointCompatibilityConfig { enabled: true });
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "responses-retry").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/openai/v1/responses"))
        .json(&json!({
            "model": "gpt-test",
            "metadata": { "user_id": "user-1" },
            "tool_choice": "auto",
            "input": "hello"
        }))
        .send()
        .await
        .expect("send responses request");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let recorded = attempts.lock().expect("lock attempts");
    assert_eq!(recorded.len(), 1);
    assert!(recorded[0].get("metadata").is_some());
    assert!(recorded[0].get("tool_choice").is_some());

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn openai_responses_from_anthropic_provider_emits_function_call_items() {
    let upstream = Router::new().route(
        "/v1/messages",
        post(|| async {
            Json(json!({
                "id": "msg_tool",
                "type": "message",
                "role": "assistant",
                "model": "claude-test",
                "content": [{
                    "type": "tool_use",
                    "id": "tool_1",
                    "name": "weather",
                    "input": { "city": "Paris" }
                }],
                "stop_reason": "tool_use",
                "stop_sequence": Value::Null,
                "usage": {
                    "input_tokens": 9,
                    "output_tokens": 2
                }
            }))
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-anthropic".to_string(),
        label: "Mock Anthropic".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("anthropic".to_string()),
        default_model: Some("claude-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-test".to_string(),
            label: Some("Claude Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("claude-test".to_string());
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("claude-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "responses-function-call-shape").await;
    let client = reqwest::Client::new();

    let response: Value = client
        .post(format!("http://{gateway_addr}/openai/v1/responses"))
        .header(header::CONTENT_TYPE, "application/json")
        .json(&json!({
            "model": "claude-test",
            "input": "hello"
        }))
        .send()
        .await
        .expect("send non-stream responses request")
        .json()
        .await
        .expect("decode non-stream responses response");

    assert_eq!(
        response["output"][0]["type"].as_str(),
        Some("function_call")
    );
    assert_eq!(response["output"][0]["call_id"].as_str(), Some("tool_1"));
    assert_eq!(
        response["output"][0]["arguments"].as_str(),
        Some("{\"city\":\"Paris\"}")
    );
    assert_eq!(response["output"][0]["status"].as_str(), Some("completed"));
    assert!(response["output"][0].get("content").is_none());
    assert_eq!(response["status"].as_str(), Some("completed"));

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_messages_can_target_anthropic_compatible_custom_provider() {
    let captures = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captures_for_route = Arc::clone(&captures);
    let upstream = Router::new().route(
        "/anthropic/v1/messages",
        post(move |headers: HeaderMap, AxumJson(payload): AxumJson<Value>| {
            let captures = Arc::clone(&captures_for_route);
            async move {
                captures.lock().expect("lock captures").push(json!({
                    "anthropic_version": headers.get("anthropic-version").and_then(|value| value.to_str().ok()),
                    "authorization": headers.get("authorization").and_then(|value| value.to_str().ok()),
                    "payload": payload,
                }));
                Json(json!({
                    "id": "msg_custom",
                    "type": "message",
                    "role": "assistant",
                    "model": "claude-compatible",
                    "content": [{
                        "type": "text",
                        "text": "anthropic-compatible-ok"
                    }],
                    "stop_reason": "end_turn",
                    "stop_sequence": Value::Null,
                    "usage": {
                        "input_tokens": 4,
                        "output_tokens": 2
                    }
                }))
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "custom-anthropic".to_string(),
        label: "Custom Anthropic Compatible".to_string(),
        api_key: Some("provider-secret".to_string()),
        base_url: format!("http://{upstream_addr}/anthropic"),
        provider_type: Some("custom".to_string()),
        extra_headers: [("anthropic-version".to_string(), "2023-06-01".to_string())]
            .into_iter()
            .collect(),
        default_model: Some("claude-compatible".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-compatible".to_string(),
            label: Some("Claude Compatible".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("custom-anthropic:claude-compatible".to_string());
    if let Some(anthropic_routing) = config.endpoint_routing.get_mut("anthropic") {
        anthropic_routing.defaults.completion =
            Some("custom-anthropic:claude-compatible".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-compatible-custom-provider").await;
    let client = reqwest::Client::new();

    let response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-compatible",
            "max_tokens": 32,
            "messages": [{
                "role": "user",
                "content": [{ "type": "text", "text": "hello" }]
            }]
        }))
        .send()
        .await
        .expect("send anthropic request")
        .json()
        .await
        .expect("decode anthropic response");

    assert_eq!(
        response["content"][0]["text"].as_str(),
        Some("anthropic-compatible-ok")
    );

    let captures = captures.lock().expect("lock captures");
    assert_eq!(captures.len(), 1);
    assert_eq!(
        captures[0]["anthropic_version"].as_str(),
        Some("2023-06-01")
    );
    assert_eq!(
        captures[0]["authorization"].as_str(),
        Some("Bearer provider-secret")
    );
    assert_eq!(
        captures[0]["payload"]["messages"][0]["content"][0]["text"].as_str(),
        Some("hello")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_to_openai_maps_required_tool_choice_and_stop_sequences() {
    let attempts = Arc::new(Mutex::new(Vec::<Value>::new()));
    let attempts_for_route = Arc::clone(&attempts);
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let attempts = Arc::clone(&attempts_for_route);
            async move {
                record_payload(&attempts, &payload);
                Json(json!({
                    "choices": [{
                        "message": { "content": "ok" },
                        "finish_reason": "stop"
                    }],
                    "usage": {
                        "prompt_tokens": 4,
                        "completion_tokens": 2
                    }
                }))
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mapped-openai".to_string(),
        label: "Mapped OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("mapped-openai:gpt-test".to_string());
    if let Some(anthropic) = config.endpoint_routing.get_mut("anthropic") {
        anthropic.defaults.completion = Some("mapped-openai:gpt-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-stop-mapping").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-test",
            "max_tokens": 128,
            "tool_choice": { "type": "any" },
            "stop_sequences": ["END"],
            "messages": [{
                "role": "user",
                "content": [{ "type": "text", "text": "hello" }]
            }]
        }))
        .send()
        .await
        .expect("send anthropic request");
    assert_eq!(response.status(), StatusCode::OK);

    let recorded = attempts.lock().expect("lock attempts");
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].get("tool_choice"), Some(&json!("required")));
    assert_eq!(recorded[0].get("stop"), Some(&json!(["END"])));
    assert!(recorded[0].get("stop_sequences").is_none());

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_to_openai_tool_result_image_is_forwarded_as_attachment_not_text() {
    let attempts = Arc::new(Mutex::new(Vec::<Value>::new()));
    let attempts_for_route = Arc::clone(&attempts);
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let attempts = Arc::clone(&attempts_for_route);
            async move {
                record_payload(&attempts, &payload);
                Json(json!({
                    "choices": [{
                        "message": { "content": "ok" },
                        "finish_reason": "stop"
                    }],
                    "usage": {
                        "prompt_tokens": 4,
                        "completion_tokens": 2
                    }
                }))
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "image-openai".to_string(),
        label: "Image OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(anthropic) = config.endpoint_routing.get_mut("anthropic") {
        anthropic.defaults.completion = Some("image-openai:gpt-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-tool-result-image").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-test",
            "max_tokens": 128,
            "messages": [
                {
                    "role": "assistant",
                    "content": [{
                        "type": "tool_use",
                        "id": "call_1",
                        "name": "screenshot",
                        "input": {}
                    }]
                },
                {
                    "role": "user",
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": "call_1",
                        "content": [{
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": "image/png",
                                "data": "QUJDREVGR0g="
                            }
                        }]
                    }]
                }
            ]
        }))
        .send()
        .await
        .expect("send anthropic tool_result image request");
    assert_eq!(response.status(), StatusCode::OK);

    let recorded = attempts.lock().expect("lock attempts");
    assert_eq!(recorded.len(), 1);
    let messages = recorded[0]["messages"]
        .as_array()
        .expect("upstream messages");
    let tool_message = messages
        .iter()
        .find(|message| message["role"] == json!("tool"))
        .expect("tool message present");
    assert!(
        !tool_message["content"]
            .as_str()
            .unwrap_or_default()
            .contains("QUJDREVGR0g="),
        "base64 image must not be serialized into tool text: {tool_message}"
    );
    let image_part = messages
        .iter()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .find(|part| part["type"] == json!("image_url"))
        .expect("image attachment forwarded as a content part");
    assert_eq!(
        image_part["image_url"]["url"],
        json!("data:image/png;base64,QUJDREVGR0g=")
    );

    drop(recorded);
    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_to_openai_routes_thinking_requests_to_explicit_responses_provider() {
    let attempts = Arc::new(Mutex::new(Vec::<Value>::new()));
    let attempts_for_route = Arc::clone(&attempts);
    let upstream = Router::new().route(
        "/v1/responses",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let attempts = Arc::clone(&attempts_for_route);
            async move {
                record_payload(&attempts, &payload);
                Json(json!({
                    "id": "resp_123",
                    "object": "response",
                    "model": "gpt-test",
                    "status": "completed",
                    "output": [{
                        "id": "out_1",
                        "type": "output_message",
                        "role": "assistant",
                        "content": [{
                            "type": "output_text",
                            "text": "ok"
                        }]
                    }],
                    "usage": {
                        "input_tokens": 4,
                        "output_tokens": 2
                    }
                }))
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "responses-openai".to_string(),
        label: "Responses OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai-responses".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("responses-openai:gpt-test".to_string());
    if let Some(anthropic) = config.endpoint_routing.get_mut("anthropic") {
        anthropic.defaults.completion = Some("responses-openai:gpt-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-responses-thinking-route").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-test",
            "max_tokens": 128,
            "thinking": { "type": "enabled", "budget_tokens": 2048 },
            "messages": [{
                "role": "assistant",
                "content": [{ "type": "thinking", "thinking": "considering options" }]
            }, {
                "role": "user",
                "content": [{ "type": "text", "text": "hello" }]
            }]
        }))
        .send()
        .await
        .expect("send anthropic request");
    assert_eq!(response.status(), StatusCode::OK);

    let recorded = attempts.lock().expect("lock attempts");
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        recorded[0].get("reasoning"),
        Some(&json!({ "effort": "medium", "summary": "auto" }))
    );
    // Native Responses targets get stateless encrypted reasoning so the next
    // turn can replay the model's actual reasoning item.
    assert_eq!(
        recorded[0].get("include"),
        Some(&json!(["reasoning.encrypted_content"]))
    );
    assert_eq!(recorded[0].get("store"), Some(&json!(false)));
    // An unsigned Anthropic thinking block has no replayable
    // `encrypted_content`; inventing a reasoning item would make strict
    // Responses upstreams reject the request.
    assert_eq!(recorded[0]["input"][0]["role"].as_str(), Some("user"));
    assert!(
        recorded[0]["input"]
            .as_array()
            .expect("input array")
            .iter()
            .all(|item| item["type"].as_str() != Some("reasoning"))
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_openai_responses_reasoning_signature_round_trips() {
    let attempts = Arc::new(Mutex::new(Vec::<Value>::new()));
    let attempts_for_route = Arc::clone(&attempts);
    let upstream = Router::new().route(
        "/v1/responses",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let attempts = Arc::clone(&attempts_for_route);
            async move {
                record_payload(&attempts, &payload);
                Json(json!({
                    "id": "resp_reasoning_round_trip",
                    "object": "response",
                    "model": "gpt-test",
                    "status": "completed",
                    "output": [
                        {
                            "id": "rs_original",
                            "type": "reasoning",
                            "encrypted_content": "enc_original",
                            "summary": [{
                                "type": "summary_text",
                                "text": "plan"
                            }]
                        },
                        {
                            "id": "msg_original",
                            "type": "message",
                            "role": "assistant",
                            "content": [{ "type": "output_text", "text": "done" }]
                        }
                    ],
                    "usage": {
                        "input_tokens": 4,
                        "output_tokens": 2
                    }
                }))
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "responses-openai".to_string(),
        label: "Responses OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai-responses".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("responses-openai:gpt-test".to_string());
    if let Some(anthropic) = config.endpoint_routing.get_mut("anthropic") {
        anthropic.defaults.completion = Some("responses-openai:gpt-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-responses-reasoning-round-trip").await;
    let client = reqwest::Client::new();

    let first = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-test",
            "max_tokens": 128,
            "thinking": { "type": "enabled", "budget_tokens": 2048 },
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send first anthropic request");
    assert_eq!(first.status(), StatusCode::OK);
    let first_body: Value = first.json().await.expect("first response json");
    let signature = first_body["content"]
        .as_array()
        .expect("content array")
        .iter()
        .find(|block| block["type"] == "thinking")
        .and_then(|block| block["signature"].as_str())
        .expect("thinking signature")
        .to_string();
    assert!(
        signature.starts_with(cc_gw_core::convert::REASONING_SIGNATURE_PREFIX_V2),
        "gateway must return its own authenticated replayable signature"
    );

    let second = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-test",
            "max_tokens": 128,
            "thinking": { "type": "enabled", "budget_tokens": 2048 },
            "messages": [
                { "role": "user", "content": "hello" },
                {
                    "role": "assistant",
                    "content": [
                        { "type": "thinking", "thinking": "plan", "signature": signature },
                        { "type": "text", "text": "done" }
                    ]
                },
                { "role": "user", "content": "continue" }
            ]
        }))
        .send()
        .await
        .expect("send second anthropic request");
    assert_eq!(second.status(), StatusCode::OK);

    let recorded = attempts.lock().expect("lock attempts");
    assert_eq!(recorded.len(), 2);
    let second_request = &recorded[1];
    assert_eq!(
        second_request.get("include"),
        Some(&json!(["reasoning.encrypted_content"]))
    );
    assert_eq!(second_request.get("store"), Some(&json!(false)));

    let reasoning_items: Vec<&Value> = second_request["input"]
        .as_array()
        .expect("input array")
        .iter()
        .filter(|item| item["type"] == "reasoning")
        .collect();
    assert_eq!(
        reasoning_items,
        vec![&json!({
            "type": "reasoning",
            "id": "rs_original",
            "encrypted_content": "enc_original",
            "summary": [{ "type": "summary_text", "text": "plan" }]
        })],
        "the original reasoning item must be replayed exactly once"
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_to_openai_non_stream_error_is_converted_to_anthropic_shape() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": {
                        "message": "bad openai request",
                        "type": "invalid_request_error",
                        "code": "bad_request"
                    }
                })),
            )
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mapped-openai".to_string(),
        label: "Mapped OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("mapped-openai:gpt-test".to_string());
    if let Some(anthropic) = config.endpoint_routing.get_mut("anthropic") {
        anthropic.defaults.completion = Some("mapped-openai:gpt-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-error-conversion").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-test",
            "max_tokens": 64,
            "messages": [{
                "role": "user",
                "content": [{ "type": "text", "text": "hello" }]
            }]
        }))
        .send()
        .await
        .expect("send anthropic request");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let body: Value = response.json().await.expect("decode anthropic error");
    assert_eq!(body.get("type").and_then(Value::as_str), Some("error"));
    assert_eq!(
        body.get("error")
            .and_then(|error| error.get("type"))
            .and_then(Value::as_str),
        Some("invalid_request_error")
    );
    assert_eq!(
        body.get("error")
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str),
        Some("bad openai request")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_to_openai_non_json_error_uses_anthropic_error_fallback() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            (
                StatusCode::BAD_GATEWAY,
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                "<html><body>Internal gateway error</body></html>",
            )
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mapped-openai".to_string(),
        label: "Mapped OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("mapped-openai:gpt-test".to_string());
    if let Some(anthropic) = config.endpoint_routing.get_mut("anthropic") {
        anthropic.defaults.completion = Some("mapped-openai:gpt-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-non-json-error-fallback").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-test",
            "max_tokens": 64,
            "messages": [{
                "role": "user",
                "content": [{ "type": "text", "text": "hello" }]
            }]
        }))
        .send()
        .await
        .expect("send anthropic request");
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);

    let body: Value = response
        .json()
        .await
        .expect("decode anthropic fallback error");
    assert_eq!(body.get("type").and_then(Value::as_str), Some("error"));
    assert_eq!(
        body.get("error")
            .and_then(|error| error.get("type"))
            .and_then(Value::as_str),
        Some("api_error")
    );
    let message = body
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(message.contains("upstream returned non-JSON error"));
    assert!(message.contains("Internal gateway error"));
    assert!(!message.contains("failed to decode upstream JSON"));

    let db_path = home_dir.join("data").join("gateway.db");
    let events = list_events(
        &db_path,
        10,
        None,
        None,
        Some("non_json_upstream_error_fallback"),
        None,
    )
    .expect("list non-json fallback events");
    assert_eq!(events.events.len(), 1);
    assert!(
        events.events[0]
            .message
            .as_deref()
            .is_some_and(|message| message.contains("upstream returned non-JSON error"))
    );
    assert_eq!(
        events.events[0]
            .details
            .as_ref()
            .and_then(|details| details.get("provider"))
            .and_then(Value::as_str),
        Some("mapped-openai")
    );
    assert_eq!(
        events.events[0]
            .details
            .as_ref()
            .and_then(|details| details.get("status"))
            .and_then(Value::as_u64),
        Some(502)
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_to_openai_stream_handshake_error_is_converted_to_anthropic_shape() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": {
                        "message": "bad openai stream request",
                        "type": "invalid_request_error"
                    }
                })),
            )
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mapped-openai".to_string(),
        label: "Mapped OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("mapped-openai:gpt-test".to_string());
    if let Some(anthropic) = config.endpoint_routing.get_mut("anthropic") {
        anthropic.defaults.completion = Some("mapped-openai:gpt-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-stream-error-conversion").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-test",
            "max_tokens": 64,
            "stream": true,
            "messages": [{
                "role": "user",
                "content": [{ "type": "text", "text": "hello" }]
            }]
        }))
        .send()
        .await
        .expect("send anthropic streaming request");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let body: Value = response
        .json()
        .await
        .expect("decode anthropic stream error");
    assert_eq!(body.get("type").and_then(Value::as_str), Some("error"));
    assert_eq!(
        body.get("error")
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str),
        Some("bad openai stream request")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn openai_to_anthropic_error_is_converted_to_openai_shape() {
    let upstream = Router::new().route(
        "/v1/messages",
        post(|| async {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "type": "error",
                    "error": {
                        "type": "invalid_request_error",
                        "message": "bad anthropic request"
                    }
                })),
            )
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-anthropic".to_string(),
        label: "Mock Anthropic".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("anthropic".to_string()),
        default_model: Some("claude-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "claude-test".to_string(),
            label: Some("Claude Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("claude-test".to_string());
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("claude-test".to_string());
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "openai-anthropic-error-conversion").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .json(&json!({
            "model": "claude-test",
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send openai request");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let body: Value = response.json().await.expect("decode openai error");
    assert_eq!(
        body.get("error")
            .and_then(|error| error.get("type"))
            .and_then(Value::as_str),
        Some("invalid_request_error")
    );
    assert_eq!(
        body.get("error")
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str),
        Some("bad anthropic request")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn anthropic_to_custom_provider_strips_tooling_and_metadata() {
    let attempts = Arc::new(Mutex::new(Vec::<Value>::new()));
    let attempts_for_route = Arc::clone(&attempts);
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let attempts = Arc::clone(&attempts_for_route);
            async move {
                record_payload(&attempts, &payload);
                Json(json!({
                    "choices": [{
                        "message": { "content": "custom-ok" }
                    }],
                    "usage": {
                        "prompt_tokens": 8,
                        "completion_tokens": 3
                    }
                }))
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "custom-openai".to_string(),
        label: "Custom OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("custom".to_string()),
        default_model: Some("custom-model".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "custom-model".to_string(),
            label: Some("Custom Model".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("custom-openai:custom-model".to_string());
    if let Some(anthropic) = config.endpoint_routing.get_mut("anthropic") {
        anthropic.defaults.completion = Some("custom-openai:custom-model".to_string());
        anthropic.compatibility =
            Some(cc_gw_core::config::EndpointCompatibilityConfig { enabled: true });
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-custom-provider").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-test",
            "max_tokens": 128,
            "metadata": { "user_id": "user-2" },
            "tools": [{
                "name": "lookup",
                "description": "Lookup data",
                "input_schema": { "type": "object", "properties": {} }
            }],
            "tool_choice": { "type": "tool", "name": "lookup" },
            "messages": [
                {
                    "role": "assistant",
                    "content": [{
                        "type": "tool_use",
                        "id": "toolu_1",
                        "name": "lookup",
                        "input": { "q": "weather" }
                    }]
                },
                {
                    "role": "user",
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": "toolu_1",
                        "content": [{ "type": "text", "text": "sunny" }]
                    }]
                }
            ]
        }))
        .send()
        .await
        .expect("send anthropic request");
    assert_eq!(response.status(), StatusCode::OK);

    let recorded = attempts.lock().expect("lock attempts");
    assert_eq!(recorded.len(), 1);
    let forwarded = &recorded[0];
    assert!(forwarded.get("metadata").is_none());
    assert!(forwarded.get("tools").is_none());
    assert!(forwarded.get("tool_choice").is_none());
    assert!(
        forwarded
            .get("messages")
            .and_then(Value::as_array)
            .is_some_and(|messages| {
                messages.iter().all(|message| {
                    message.get("role").and_then(Value::as_str) != Some("tool")
                        && message.get("tool_calls").is_none()
                })
            })
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn openai_responses_to_custom_provider_preserves_same_protocol_tooling() {
    let attempts = Arc::new(Mutex::new(Vec::<Value>::new()));
    let attempts_for_route = Arc::clone(&attempts);
    let upstream = Router::new().route(
        "/v1/responses",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let attempts = Arc::clone(&attempts_for_route);
            async move {
                record_payload(&attempts, &payload);
                Json(json!({
                    "object": "response",
                    "output": [{
                        "id": "out_1",
                        "type": "output_message",
                        "role": "assistant",
                        "content": [{
                            "type": "output_text",
                            "text": "custom-ok"
                        }]
                    }],
                    "output_text": "custom-ok",
                    "usage": {
                        "input_tokens": 4,
                        "output_tokens": 2
                    }
                }))
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "custom-responses".to_string(),
        label: "Custom Responses".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("custom".to_string()),
        default_model: Some("custom-model".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "custom-model".to_string(),
            label: Some("Custom Model".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    config.defaults.completion = Some("custom-responses:custom-model".to_string());

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "responses-custom-provider").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/openai/v1/responses"))
        .json(&json!({
            "model": "custom-model",
            "metadata": { "user_id": "user-2" },
            "tools": [{
                "type": "function",
                "function": {
                    "name": "lookup",
                    "parameters": { "type": "object", "properties": {} }
                }
            }],
            "tool_choice": "auto",
            "input": [
                {
                    "type": "function_call",
                    "call_id": "call_1",
                    "name": "lookup",
                    "arguments": "{\"q\":\"weather\"}"
                },
                {
                    "type": "function_call_output",
                    "call_id": "call_1",
                    "output": "sunny"
                }
            ]
        }))
        .send()
        .await
        .expect("send responses request");
    assert_eq!(response.status(), StatusCode::OK);

    let recorded = attempts.lock().expect("lock attempts");
    assert_eq!(recorded.len(), 1);
    let forwarded = &recorded[0];
    assert_eq!(
        forwarded.get("metadata"),
        Some(&json!({ "user_id": "user-2" }))
    );
    assert!(
        forwarded
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|tools| !tools.is_empty())
    );
    assert_eq!(forwarded.get("tool_choice"), Some(&json!("auto")));
    assert!(
        forwarded
            .get("input")
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item.get("type").and_then(Value::as_str) == Some("function_call"))
                    && items.iter().any(|item| {
                        item.get("type").and_then(Value::as_str) == Some("function_call_output")
                    })
            })
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn api_status_responses_disable_http_caching() {
    let config = GatewayConfig::default();
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "api-status-cache-headers").await;
    let client = reqwest::Client::new();

    let response = client
        .get(format!("http://{gateway_addr}/api/status"))
        .send()
        .await
        .expect("request api status");

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store, no-cache, must-revalidate, max-age=0")
    );
    assert_eq!(
        response
            .headers()
            .get(header::PRAGMA)
            .and_then(|value| value.to_str().ok()),
        Some("no-cache")
    );
    assert_eq!(
        response
            .headers()
            .get(header::EXPIRES)
            .and_then(|value| value.to_str().ok()),
        Some("0")
    );

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn ui_html_is_not_cached_but_hashed_assets_are_cacheable() {
    let paths = test_paths("ui-cache-headers");
    initialize_database(&paths.db_path).expect("init db");

    let ui_root = paths.home_dir.join("ui-dist");
    let assets_dir = ui_root.join("assets");
    stdfs::create_dir_all(&assets_dir).expect("create assets dir");
    stdfs::write(
        ui_root.join("landing.html"),
        "<!doctype html><html><body>landing</body></html>",
    )
    .expect("write landing");
    stdfs::write(
        ui_root.join("index.html"),
        "<!doctype html><html><body>ok</body></html>",
    )
    .expect("write index");
    stdfs::write(
        ui_root.join("cc-gw-social-card.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\"><text>cc-gw</text></svg>",
    )
    .expect("write social card");
    stdfs::write(
        ui_root.join("site.webmanifest"),
        "{\"name\":\"cc-gw\",\"start_url\":\"/\"}",
    )
    .expect("write manifest");
    stdfs::write(assets_dir.join("app-123.js"), "console.log('ok');").expect("write asset");

    let state = build_test_state(GatewayConfig::default(), paths.clone(), Some(ui_root));
    let (gateway_addr, gateway_handle) = spawn_router(build_router(state)).await;
    let client = reqwest::Client::new();

    let landing = client
        .get(format!("http://{gateway_addr}/"))
        .send()
        .await
        .expect("request root landing");
    assert_eq!(landing.status(), StatusCode::OK);
    assert_eq!(
        landing
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store, no-cache, must-revalidate, max-age=0")
    );
    let landing_body = landing.text().await.expect("read root landing body");
    assert!(landing_body.contains("landing"));

    let html = client
        .get(format!("http://{gateway_addr}/ui/"))
        .send()
        .await
        .expect("request ui index");
    assert_eq!(html.status(), StatusCode::OK);
    assert_eq!(
        html.headers()
            .get(header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store, no-cache, must-revalidate, max-age=0")
    );

    let asset = client
        .get(format!("http://{gateway_addr}/assets/app-123.js"))
        .send()
        .await
        .expect("request asset");
    assert_eq!(asset.status(), StatusCode::OK);
    assert_eq!(
        asset
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("public, max-age=31536000, immutable")
    );

    let social = client
        .get(format!("http://{gateway_addr}/cc-gw-social-card.svg"))
        .send()
        .await
        .expect("request root social asset");
    assert_eq!(social.status(), StatusCode::OK);
    assert_eq!(
        social
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("public, max-age=31536000, immutable")
    );

    let manifest = client
        .get(format!("http://{gateway_addr}/site.webmanifest"))
        .send()
        .await
        .expect("request manifest asset");
    assert_eq!(manifest.status(), StatusCode::OK);
    assert_eq!(
        manifest
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("public, max-age=31536000, immutable")
    );

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(paths.home_dir);
}

#[tokio::test]
async fn root_falls_back_to_ui_redirect_when_landing_html_is_missing() {
    let paths = test_paths("root-entry-fallback");
    initialize_database(&paths.db_path).expect("init db");

    let ui_root = paths.home_dir.join("ui-dist");
    stdfs::create_dir_all(&ui_root).expect("create ui dir");
    stdfs::write(
        ui_root.join("index.html"),
        "<!doctype html><html><body>console</body></html>",
    )
    .expect("write index");

    let state = build_test_state(GatewayConfig::default(), paths.clone(), Some(ui_root));
    let (gateway_addr, gateway_handle) = spawn_router(build_router(state)).await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");

    let root = client
        .get(format!("http://{gateway_addr}/"))
        .send()
        .await
        .expect("request root");
    assert_eq!(root.status(), StatusCode::FOUND);
    assert_eq!(
        root.headers()
            .get(header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/ui/")
    );

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(paths.home_dir);
}

#[tokio::test]
async fn root_seo_files_are_served() {
    let config = GatewayConfig::default();
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "root-seo-files").await;
    let client = reqwest::Client::new();

    let robots = client
        .get(format!("http://{gateway_addr}/robots.txt"))
        .send()
        .await
        .expect("request robots");
    assert_eq!(robots.status(), StatusCode::OK);
    let robots_body = robots.text().await.expect("read robots body");
    assert!(robots_body.contains("Sitemap: /sitemap.xml"));

    let sitemap = client
        .get(format!("http://{gateway_addr}/sitemap.xml"))
        .send()
        .await
        .expect("request sitemap");
    assert_eq!(sitemap.status(), StatusCode::OK);
    let sitemap_body = sitemap.text().await.expect("read sitemap body");
    assert!(sitemap_body.contains(&format!("http://{gateway_addr}/")));
    assert!(sitemap_body.contains(&format!("http://{gateway_addr}/ui/")));

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn api_key_concurrency_limit_returns_429_and_records_event() {
    // Upstream sleeps so the first request stays in-flight while the second arrives
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            sleep(Duration::from_millis(800)).await;
            Json(json!({
                "choices": [{
                    "message": { "content": "ok" }
                }],
                "usage": {
                    "prompt_tokens": 4,
                    "completion_tokens": 2
                }
            }))
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.defaults.completion = Some("gpt-test".to_string());
    if let Some(openai) = config.endpoint_routing.get_mut("openai") {
        openai.defaults.completion = Some("gpt-test".to_string());
    }
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "concurrency-429").await;
    let client = reqwest::Client::new();

    // Create a key with maxConcurrency=1
    let create: Value = client
        .post(format!("http://{gateway_addr}/api/keys"))
        .json(&json!({
            "name": "concurrency-test",
            "maxConcurrency": 1
        }))
        .send()
        .await
        .expect("create api key")
        .json()
        .await
        .expect("decode api key create");
    let api_key = create
        .get("key")
        .and_then(Value::as_str)
        .expect("created api key")
        .to_string();

    // Launch first request (will sleep at upstream, keeping the concurrency slot occupied)
    let first_client = client.clone();
    let first_url = format!("http://{gateway_addr}/openai/v1/chat/completions");
    let first_key = api_key.clone();
    let in_flight = tokio::spawn(async move {
        first_client
            .post(first_url)
            .header("x-api-key", &first_key)
            .json(&json!({
                "model": "gpt-test",
                "messages": [{ "role": "user", "content": "first" }]
            }))
            .send()
            .await
            .expect("send first request")
    });

    // Wait for the first request to be registered in the concurrency tracker
    sleep(Duration::from_millis(200)).await;

    // Second request should get 429
    let rejected = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .header("x-api-key", &api_key)
        .json(&json!({
            "model": "gpt-test",
            "messages": [{ "role": "user", "content": "second" }]
        }))
        .send()
        .await
        .expect("send second request");
    assert_eq!(rejected.status(), StatusCode::TOO_MANY_REQUESTS);

    let rejected_body: Value = rejected.json().await.expect("decode rejected response");
    assert_eq!(
        rejected_body
            .get("error")
            .and_then(|e| e.get("code"))
            .and_then(Value::as_str),
        Some("concurrency_limit_exceeded")
    );
    assert!(
        rejected_body
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .is_some_and(|msg| msg.contains("maximum concurrency limit of 1"))
    );

    // Wait for the first request to complete
    let first_response = in_flight.await.expect("join first request");
    assert_eq!(first_response.status(), StatusCode::OK);

    // Verify the concurrency rejection event was recorded
    let events: Value = client
        .get(format!("http://{gateway_addr}/api/events?limit=10"))
        .send()
        .await
        .expect("request events")
        .json()
        .await
        .expect("decode events");
    let event_items = events
        .get("events")
        .and_then(Value::as_array)
        .expect("events array");
    let rejection_event = event_items
        .iter()
        .find(|e| e.get("type").and_then(Value::as_str) == Some("api_key_concurrency_rejected"))
        .expect("find concurrency rejection event");
    assert_eq!(
        rejection_event.get("level").and_then(Value::as_str),
        Some("warn")
    );
    assert_eq!(
        rejection_event.get("source").and_then(Value::as_str),
        Some("auth")
    );

    // After the first request completes, a third request should succeed
    let third = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .header("x-api-key", &api_key)
        .json(&json!({
            "model": "gpt-test",
            "messages": [{ "role": "user", "content": "third" }]
        }))
        .send()
        .await
        .expect("send third request");
    assert_eq!(third.status(), StatusCode::OK);

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn provider_rpm_limit_returns_429_with_retry_after_and_records_event() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Json(json!({
                "choices": [{
                    "message": { "content": "ok" }
                }],
                "usage": {
                    "prompt_tokens": 4,
                    "completion_tokens": 2
                }
            }))
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.defaults.completion = Some("gpt-test".to_string());
    if let Some(openai) = config.endpoint_routing.get_mut("openai") {
        openai.defaults.completion = Some("gpt-test".to_string());
    }
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        // Cap of 1 RPM with no queue wait: the second request must be
        // rejected synchronously instead of being held or forwarded.
        rpm_limit: Some(1),
        rpm_max_wait_seconds: Some(0),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];

    let (home_dir, gateway_addr, gateway_handle) = spawn_test_gateway(config, "rpm-429").await;
    let client = reqwest::Client::new();

    let create: Value = client
        .post(format!("http://{gateway_addr}/api/keys"))
        .json(&json!({ "name": "rpm-test" }))
        .send()
        .await
        .expect("create api key")
        .json()
        .await
        .expect("decode api key create");
    let api_key = create
        .get("key")
        .and_then(Value::as_str)
        .expect("created api key")
        .to_string();

    let request_body = json!({
        "model": "gpt-test",
        "messages": [{ "role": "user", "content": "hello" }]
    });

    // First request consumes the only RPM slot for the window.
    let first = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .header("x-api-key", &api_key)
        .json(&request_body)
        .send()
        .await
        .expect("send first request");
    assert_eq!(first.status(), StatusCode::OK);

    // Second request within the same window is rejected with 429 + Retry-After.
    let rejected = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .header("x-api-key", &api_key)
        .json(&request_body)
        .send()
        .await
        .expect("send second request");
    assert_eq!(rejected.status(), StatusCode::TOO_MANY_REQUESTS);
    // Retry-After is the remaining RPM window: 60s minus however much of it
    // the first request already consumed. Assert a sane range rather than an
    // exact second, which races on serialized/slow CI runners.
    let retry_after = rejected
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .expect("retry-after header present");
    let retry_after: u64 = retry_after.parse().expect("retry-after is an integer");
    assert!(
        (1..=60).contains(&retry_after),
        "retry-after out of range: {retry_after}"
    );

    let rejected_body: Value = rejected.json().await.expect("decode rejected response");
    assert_eq!(
        rejected_body
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(Value::as_str),
        Some("provider_rate_limit_exceeded")
    );
    assert!(
        rejected_body
            .get("error")
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str)
            .is_some_and(|message| message.contains("RPM limit"))
    );

    // The rejection is visible in the event log with the RPM context.
    let events: Value = client
        .get(format!("http://{gateway_addr}/api/events?limit=10"))
        .send()
        .await
        .expect("request events")
        .json()
        .await
        .expect("decode events");
    let rejection_event = events
        .get("events")
        .and_then(Value::as_array)
        .expect("events array")
        .iter()
        .find(|event| {
            event.get("type").and_then(Value::as_str) == Some("provider_rate_limit_rejected")
        })
        .expect("find provider rate limit rejection event");
    assert_eq!(
        rejection_event.get("level").and_then(Value::as_str),
        Some("warn")
    );
    assert_eq!(
        rejection_event.get("source").and_then(Value::as_str),
        Some("proxy")
    );
    assert_eq!(
        rejection_event
            .get("details")
            .and_then(|details| details.get("rpmLimit"))
            .and_then(Value::as_i64),
        Some(1)
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn provider_without_rpm_limit_is_not_throttled() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Json(json!({
                "choices": [{
                    "message": { "content": "ok" }
                }],
                "usage": {
                    "prompt_tokens": 4,
                    "completion_tokens": 2
                }
            }))
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.defaults.completion = Some("gpt-test".to_string());
    if let Some(openai) = config.endpoint_routing.get_mut("openai") {
        openai.defaults.completion = Some("gpt-test".to_string());
    }
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "rpm-unlimited").await;
    let client = reqwest::Client::new();

    let create: Value = client
        .post(format!("http://{gateway_addr}/api/keys"))
        .json(&json!({ "name": "rpm-unlimited-test" }))
        .send()
        .await
        .expect("create api key")
        .json()
        .await
        .expect("decode api key create");
    let api_key = create
        .get("key")
        .and_then(Value::as_str)
        .expect("created api key")
        .to_string();

    for _ in 0..3 {
        let response = client
            .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
            .header("x-api-key", &api_key)
            .json(&json!({
                "model": "gpt-test",
                "messages": [{ "role": "user", "content": "hello" }]
            }))
            .send()
            .await
            .expect("send request");
        assert_eq!(response.status(), StatusCode::OK);
    }

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn dashboard_summary_returns_all_sections() {
    let paths = test_paths("dashboard-summary");
    initialize_database(&paths.db_path).expect("init db");

    // Seed one error event and one warn event so recentErrors has content.
    record_event(
        &paths.db_path,
        &RecordEventInput {
            event_type: "provider_proxy_failure".to_string(),
            level: Some("error".to_string()),
            source: Some("proxy".to_string()),
            title: Some("Provider request failed".to_string()),
            message: Some("boom".to_string()),
            ..RecordEventInput::default()
        },
    )
    .expect("record error event");
    record_event(
        &paths.db_path,
        &RecordEventInput {
            event_type: "web_auth_login_failure".to_string(),
            level: Some("warn".to_string()),
            source: Some("web-auth".to_string()),
            title: Some("Web login failed".to_string()),
            ..RecordEventInput::default()
        },
    )
    .expect("record warn event");

    let state = build_test_state(GatewayConfig::default(), paths.clone(), None);
    let (addr, gateway_handle) = spawn_router(build_router(state)).await;
    let client = reqwest::Client::new();

    for url in [
        format!("http://{addr}/api/dashboard/summary"),
        format!("http://{addr}/api/dashboard/summary?endpoint=anthropic"),
    ] {
        let response = client.get(&url).send().await.expect("request summary");
        assert_eq!(response.status(), StatusCode::OK, "url: {url}");
        let body: Value = response.json().await.expect("decode summary");

        for key in [
            "status",
            "overview",
            "daily",
            "modelStats",
            "recentRequests",
            "recentErrors",
            "dbInfo",
            "hasTraffic",
        ] {
            assert!(body.get(key).is_some(), "missing `{key}` in {url}");
        }
        // Fresh database: no request has ever been logged, even though the
        // events above exist. The endpoint-scoped variant must agree.
        assert_eq!(
            body.get("hasTraffic").and_then(Value::as_bool),
            Some(false),
            "unexpected hasTraffic in {url}"
        );
        assert!(
            body.pointer("/status/uniqueClientAddressesLastHour")
                .is_some(),
            "status should reuse the /api/status shape"
        );
        assert!(
            body.pointer("/overview/totals").is_some(),
            "overview should reuse the /api/stats/overview shape"
        );
        assert!(body.get("daily").is_some_and(Value::is_array));
        assert!(body.get("modelStats").is_some_and(Value::is_array));
        assert!(
            body.pointer("/recentRequests/items").is_some(),
            "recentRequests should reuse the /api/logs shape"
        );
        assert!(body.get("recentErrors").is_some_and(Value::is_array));
        assert!(
            body.pointer("/dbInfo/path").is_some() || body.pointer("/dbInfo/sizeBytes").is_some(),
            "dbInfo should reuse the /api/db/info shape"
        );
    }

    // The unfiltered summary surfaces both seeded events in recentErrors.
    let body: Value = client
        .get(format!("http://{addr}/api/dashboard/summary"))
        .send()
        .await
        .expect("request summary")
        .json()
        .await
        .expect("decode summary");
    let recent_errors = body
        .get("recentErrors")
        .and_then(Value::as_array)
        .expect("recentErrors array");
    let levels: Vec<&str> = recent_errors
        .iter()
        .filter_map(|event| event.get("level").and_then(Value::as_str))
        .collect();
    assert!(levels.contains(&"error"));
    assert!(levels.contains(&"warn"));
    assert!(
        recent_errors
            .iter()
            .all(|event| event.get("type").and_then(Value::as_str).is_some()),
        "recentErrors items should reuse the /api/events item shape"
    );

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(paths.home_dir);
}

#[tokio::test]
async fn events_stats_aggregates_by_level_and_respects_days_window() {
    let paths = test_paths("events-stats");
    initialize_database(&paths.db_path).expect("init db");

    let now = chrono::Utc::now().timestamp_millis();
    // Seed: 2 recent errors, 1 warn, 1 info, plus 1 error a week old.
    for (event_type, level, timestamp) in [
        ("provider_proxy_failure", Some("error"), now),
        ("provider_proxy_failure", Some("error"), now),
        ("web_auth_login_failure", Some("warn"), now),
        ("openai_compatibility_mode_learned", Some("info"), now),
        (
            "provider_proxy_failure",
            Some("error"),
            now - 7 * 24 * 60 * 60 * 1000,
        ),
    ] {
        record_event(
            &paths.db_path,
            &RecordEventInput {
                timestamp: Some(timestamp),
                event_type: event_type.to_string(),
                level: level.map(|value| value.to_string()),
                ..RecordEventInput::default()
            },
        )
        .expect("record event");
    }

    let state = build_test_state(GatewayConfig::default(), paths.clone(), None);
    let (addr, gateway_handle) = spawn_router(build_router(state)).await;
    let client = reqwest::Client::new();

    // No days param → all-time aggregation.
    let body: Value = client
        .get(format!("http://{addr}/api/events/stats"))
        .send()
        .await
        .expect("request stats")
        .json()
        .await
        .expect("decode stats");
    assert_eq!(body.get("total").and_then(Value::as_i64), Some(5));
    assert_eq!(body.get("error").and_then(Value::as_i64), Some(3));
    assert_eq!(body.get("warn").and_then(Value::as_i64), Some(1));
    assert_eq!(body.get("info").and_then(Value::as_i64), Some(1));

    // ?days=1 → the week-old error falls outside the window.
    let windowed: Value = client
        .get(format!("http://{addr}/api/events/stats?days=1"))
        .send()
        .await
        .expect("request windowed stats")
        .json()
        .await
        .expect("decode windowed stats");
    assert_eq!(windowed.get("total").and_then(Value::as_i64), Some(4));
    assert_eq!(windowed.get("error").and_then(Value::as_i64), Some(2));
    assert_eq!(windowed.get("warn").and_then(Value::as_i64), Some(1));
    assert_eq!(windowed.get("info").and_then(Value::as_i64), Some(1));

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(paths.home_dir);
}

#[tokio::test]
async fn events_stream_serves_sse_and_pushes_recorded_events() {
    let paths = test_paths("events-stream");
    initialize_database(&paths.db_path).expect("init db");
    let state = build_test_state(GatewayConfig::default(), paths.clone(), None);
    let event_state = state.clone();
    let (addr, gateway_handle) = spawn_router(build_router(state)).await;
    let client = reqwest::Client::new();

    let mut response = client
        .get(format!("http://{addr}/api/events/stream?level=error"))
        .send()
        .await
        .expect("open event stream");
    assert_eq!(response.status(), StatusCode::OK);
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .expect("content-type header")
        .to_string();
    assert!(
        content_type.starts_with("text/event-stream"),
        "unexpected content-type: {content_type}"
    );

    // Give the server a moment to register the broadcast subscriber.
    sleep(Duration::from_millis(100)).await;

    // A warn event must be filtered out server-side; an error event must arrive.
    record_and_broadcast_event(
        &event_state,
        RecordEventInput {
            event_type: "stream_filtered_warn".to_string(),
            level: Some("warn".to_string()),
            ..RecordEventInput::default()
        },
    );
    record_and_broadcast_event(
        &event_state,
        RecordEventInput {
            event_type: "stream_expected_error".to_string(),
            level: Some("error".to_string()),
            title: Some("Stream test".to_string()),
            ..RecordEventInput::default()
        },
    );

    let mut received = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !received.contains("stream_expected_error") {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for SSE event, received: {received}"
        );
        let chunk = tokio::time::timeout(Duration::from_secs(5), response.chunk())
            .await
            .expect("stream chunk timeout")
            .expect("stream chunk error")
            .expect("stream closed before event arrived");
        received.push_str(&String::from_utf8_lossy(&chunk));
    }

    assert!(received.contains("data: {"));
    assert!(received.contains("stream_expected_error"));
    assert!(
        !received.contains("stream_filtered_warn"),
        "level=error filter should drop warn events, received: {received}"
    );

    drop(response);
    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(paths.home_dir);
}

/// Cross-protocol streaming (Anthropic client ← OpenAI chat upstream) with the
/// standard `stream_options.include_usage` chunk ordering: finish_reason in
/// chunk N, real usage in a separate trailing chunk N+1 (`choices: []`), then
/// [DONE]. Regression guard for the deferred-termination fix: the terminal
/// message_delta must carry the trailing usage, not the 0/0 snapshot known at
/// chunk N, and the event tail must stay well-formed (single terminal pair).
#[tokio::test]
async fn anthropic_to_openai_stream_carries_trailing_usage_chunk() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from(
                    "data: {\"id\":\"chatcmpl_std\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-test\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"hi\"},\"finish_reason\":null}]}\n\n\
data: {\"id\":\"chatcmpl_std\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-test\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"length\"}]}\n\n\
data: {\"id\":\"chatcmpl_std\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-test\",\"choices\":[],\"usage\":{\"prompt_tokens\":13,\"completion_tokens\":5,\"total_tokens\":18}}\n\n\
data: [DONE]\n\n",
                ))
                .expect("build stream response")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(anthropic_routing) = config.endpoint_routing.get_mut("anthropic") {
        anthropic_routing.model_routes.insert(
            "claude-client".to_string(),
            "mock-openai:gpt-test".to_string(),
        );
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-trailing-usage").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-client",
            "max_tokens": 64,
            "stream": true,
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send streaming request");
    assert_eq!(response.status(), StatusCode::OK);

    let body = response.text().await.expect("read stream body");
    assert!(
        body.contains("\"usage\":{\"input_tokens\":13,\"output_tokens\":5}"),
        "trailing usage chunk must reach the client message_delta, got: {body}"
    );
    assert!(
        body.contains("\"stop_reason\":\"max_tokens\""),
        "finish_reason=length must map to max_tokens, got: {body}"
    );
    assert_eq!(
        body.matches("\"type\":\"message_delta\"").count(),
        1,
        "exactly one message_delta expected, got: {body}"
    );
    assert_eq!(
        body.matches("\"type\":\"message_stop\"").count(),
        1,
        "exactly one message_stop expected, got: {body}"
    );

    // The gateway's own telemetry must record the same real counts.
    sleep(Duration::from_millis(250)).await;
    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs");
    let item = logs
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .expect("stream log item");
    assert_eq!(item.get("status_code").and_then(Value::as_i64), Some(200));
    assert_eq!(item.get("input_tokens").and_then(Value::as_i64), Some(13));
    assert_eq!(item.get("output_tokens").and_then(Value::as_i64), Some(5));

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

/// The LIVE cross-protocol conversion loop must reassemble multi-byte UTF-8
/// characters split across raw byte chunks — per-chunk lossy decoding turns
/// the split halves into U+FFFD replacement characters for the client.
#[tokio::test]
async fn anthropic_to_openai_live_stream_preserves_utf8_split_across_chunks() {
    let prefix = "data: {\"id\":\"chatcmpl_utf8\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-test\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"";
    let text = "你好".as_bytes();
    let suffix = "\"},\"finish_reason\":null}]}\n\n\
data: {\"id\":\"chatcmpl_utf8\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-test\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
data: [DONE]\n\n";

    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(move || async move {
            // Split 你好 mid-character (byte 1 of 3) across two body chunks.
            let mut first = Vec::new();
            first.extend_from_slice(prefix.as_bytes());
            first.extend_from_slice(&text[..1]);
            let mut second = Vec::new();
            second.extend_from_slice(&text[1..]);
            second.extend_from_slice(suffix.as_bytes());

            let stream = stream! {
                yield Ok::<Bytes, std::convert::Infallible>(Bytes::from(first));
                yield Ok::<Bytes, std::convert::Infallible>(Bytes::from(second));
            };
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from_stream(stream))
                .expect("build split utf8 stream response")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(anthropic_routing) = config.endpoint_routing.get_mut("anthropic") {
        anthropic_routing.model_routes.insert(
            "claude-client".to_string(),
            "mock-openai:gpt-test".to_string(),
        );
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-live-utf8").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-client",
            "max_tokens": 64,
            "stream": true,
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send streaming request");
    assert_eq!(response.status(), StatusCode::OK);

    let body = response.text().await.expect("read stream body");
    assert!(
        body.contains("你好"),
        "multi-byte characters split across upstream chunks must reach the client intact, got: {body}"
    );
    assert!(
        !body.contains('\u{FFFD}'),
        "no U+FFFD replacement characters may leak from chunk-boundary decoding, got: {body}"
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

/// A mid-stream upstream SSE error must reach the LIVE cross-protocol client
/// as a protocol-correct error event (the transformer drops error chunks)
/// and must finalize the log as a failed request, not a clean success.
#[tokio::test]
async fn anthropic_client_receives_error_event_from_openai_upstream_sse_error() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from(
                    "data: {\"id\":\"chatcmpl_err\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-test\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"partial\"},\"finish_reason\":null}]}\n\n\
data: {\"error\":{\"message\":\"quota exhausted\",\"type\":\"insufficient_quota\",\"code\":\"429\"}}\n\n",
                ))
                .expect("build error stream response")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(anthropic_routing) = config.endpoint_routing.get_mut("anthropic") {
        anthropic_routing.model_routes.insert(
            "claude-client".to_string(),
            "mock-openai:gpt-test".to_string(),
        );
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-live-sse-error").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-client",
            "max_tokens": 64,
            "stream": true,
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send streaming request");
    assert_eq!(response.status(), StatusCode::OK);

    let body = response.text().await.expect("read stream body");
    assert!(
        body.contains("event: error"),
        "client must receive a terminal Anthropic error event, got: {body}"
    );
    assert!(
        body.contains("quota exhausted"),
        "the upstream error message must be converted into the client event, got: {body}"
    );
    assert!(
        !body.contains("\"type\":\"message_stop\""),
        "no synthesized happy ending after an upstream error event, got: {body}"
    );

    sleep(Duration::from_millis(250)).await;
    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs");
    let item = logs
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .expect("stream log item");
    assert_eq!(item.get("status_code").and_then(Value::as_i64), Some(429));
    assert!(
        item.get("error")
            .and_then(Value::as_str)
            .is_some_and(|error| error.contains("quota exhausted")),
        "log must carry the upstream error, got: {item}"
    );
    assert_eq!(
        item.get("error_source").and_then(Value::as_str),
        Some("upstream")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

/// An upstream that goes silent mid-stream (sends a chunk, then nothing —
/// never EOF) must be terminated by the per-chunk idle timeout instead of
/// holding the request slot forever. The client gets the bytes that arrived
/// plus a terminated connection, and the log records the failure.
#[tokio::test]
async fn hung_upstream_stream_is_terminated_by_idle_timeout() {
    let first_chunk = "data: {\"id\":\"chatcmpl_hung\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-test\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"partial\"},\"finish_reason\":null}]}\n\n";
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(move || async move {
            let stream = stream! {
                yield Ok::<Bytes, std::convert::Infallible>(Bytes::from(first_chunk));
                // Go silent forever: no further events, no EOF.
                std::future::pending::<()>().await;
            };
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from_stream(stream))
                .expect("build hung stream response")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.upstream_stream_idle_timeout_seconds = Some(1);
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(anthropic_routing) = config.endpoint_routing.get_mut("anthropic") {
        anthropic_routing.model_routes.insert(
            "claude-client".to_string(),
            "mock-openai:gpt-test".to_string(),
        );
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "hung-upstream-idle-timeout").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-client",
            "max_tokens": 64,
            "stream": true,
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send streaming request");
    assert_eq!(response.status(), StatusCode::OK);

    // Fail fast if the idle timeout ever regresses: without it this never
    // resolves and the outer timeout fails the test instead of hanging CI.
    // The abrupt chunked-EOF from terminating the stream surfaces as a decode
    // error client-side — expected, so map it to an empty chunk and fold.
    let received = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        response
            .bytes_stream()
            .map(|item| item.unwrap_or_default())
            .fold(String::new(), |mut acc, chunk| async move {
                acc.push_str(&String::from_utf8_lossy(&chunk));
                acc
            }),
    )
    .await
    .expect("idle timeout must terminate a hung upstream stream");
    assert!(
        received.contains("partial"),
        "bytes sent before the hang must still reach the client, got: {received}"
    );

    sleep(Duration::from_millis(250)).await;
    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs");
    let item = logs
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .expect("stream log item");
    assert_eq!(item.get("status_code").and_then(Value::as_i64), Some(502));
    assert!(
        item.get("error")
            .and_then(Value::as_str)
            .is_some_and(|error| error.contains("idle timeout")),
        "log must record the idle timeout failure, got: {item}"
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

/// Same-protocol passthrough: the raw error bytes already reach the client;
/// the fix is that the log records the stream as failed, not clean success.
#[tokio::test]
async fn openai_passthrough_stream_sse_error_is_logged_as_failure() {
    let upstream = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from(
                    "data: {\"id\":\"chatcmpl_err\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-test\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"partial\"},\"finish_reason\":null}]}\n\n\
data: {\"error\":{\"message\":\"upstream exploded\",\"type\":\"server_error\",\"code\":null}}\n\n",
                ))
                .expect("build error stream response")
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "openai-passthrough-sse-error").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .json(&json!({
            "model": "gpt-test",
            "stream": true,
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send streaming request");
    assert_eq!(response.status(), StatusCode::OK);

    let body = response.text().await.expect("read stream body");
    assert!(
        body.contains("upstream exploded"),
        "passthrough clients keep receiving the raw error bytes, got: {body}"
    );

    sleep(Duration::from_millis(250)).await;
    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs");
    let item = logs
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .expect("stream log item");
    assert_eq!(
        item.get("status_code").and_then(Value::as_i64),
        Some(502),
        "SSE error passthrough must be recorded as a failed stream, got: {item}"
    );
    assert!(
        item.get("error")
            .and_then(Value::as_str)
            .is_some_and(|error| error.contains("upstream exploded")),
        "log must carry the upstream error, got: {item}"
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

/// Guard the deferred-termination edge the fix widens: an upstream that dies
/// right after the finish_reason chunk — before the trailing usage chunk and
/// [DONE] — must still yield a well-formed Anthropic stream (terminal
/// message_delta + message_stop synthesized at EOF), not a truncated one.
#[tokio::test]
async fn anthropic_to_openai_stream_upstream_dies_after_finish_reason() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind raw upstream listener");
    let upstream_addr = listener.local_addr().expect("listener addr");
    let upstream_handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept request");
        let mut request_buf = [0_u8; 4096];
        let _ = socket.read(&mut request_buf).await;
        let stream_payload = concat!(
            "data: {\"id\":\"chatcmpl_cut\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-test\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"partial\"},\"finish_reason\":null}]}\n\n",
            "data: {\"id\":\"chatcmpl_cut\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-test\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n"
        );
        let response_head = concat!(
            "HTTP/1.1 200 OK\r\n",
            "content-type: text/event-stream\r\n",
            "transfer-encoding: chunked\r\n",
            "connection: close\r\n",
            "\r\n"
        );
        let response = format!(
            "{response_head}{:x}\r\n{stream_payload}\r\n0\r\n\r\n",
            stream_payload.len()
        );
        socket
            .write_all(response.as_bytes())
            .await
            .expect("write cut stream response");
        let _ = socket.shutdown().await;
    });

    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "mock-openai".to_string(),
        label: "Mock OpenAI".to_string(),
        base_url: format!("http://{upstream_addr}"),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: Some("GPT Test".to_string()),
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    }];
    if let Some(anthropic_routing) = config.endpoint_routing.get_mut("anthropic") {
        anthropic_routing.model_routes.insert(
            "claude-client".to_string(),
            "mock-openai:gpt-test".to_string(),
        );
    }

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "anthropic-openai-cut-after-finish").await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .json(&json!({
            "model": "claude-client",
            "max_tokens": 64,
            "stream": true,
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send streaming request");
    assert_eq!(response.status(), StatusCode::OK);

    let body = response.text().await.expect("read stream body");
    assert!(
        body.contains("\"type\":\"message_delta\""),
        "EOF after finish_reason must still synthesize message_delta, got: {body}"
    );
    assert!(
        body.contains("\"type\":\"message_stop\""),
        "EOF after finish_reason must still synthesize message_stop, got: {body}"
    );
    assert!(
        body.contains("\"stop_reason\":\"end_turn\""),
        "finish_reason=stop must map to end_turn, got: {body}"
    );
    assert_eq!(
        body.matches("\"type\":\"message_stop\"").count(),
        1,
        "exactly one message_stop expected, got: {body}"
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

// ---------------------------------------------------------------------------
// Aggregated-model failover
// ---------------------------------------------------------------------------

fn aggregate_provider_config(
    id: &str,
    model: &str,
    targets: &[&str],
    failover: Option<cc_gw_core::config::FailoverPolicyConfig>,
) -> cc_gw_core::config::ProviderConfig {
    cc_gw_core::config::ProviderConfig {
        id: id.to_string(),
        label: id.to_string(),
        provider_type: Some("aggregate".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: model.to_string(),
            label: None,
            members: Some(
                targets
                    .iter()
                    .map(|target| cc_gw_core::config::AggregateMemberConfig {
                        target: target.to_string(),
                    })
                    .collect(),
            ),
            failover,
            ..Default::default()
        }],
        ..Default::default()
    }
}

fn anthropic_backend_config(
    id: &str,
    model: &str,
    base_url: String,
) -> cc_gw_core::config::ProviderConfig {
    cc_gw_core::config::ProviderConfig {
        id: id.to_string(),
        label: id.to_string(),
        base_url,
        provider_type: Some("anthropic".to_string()),
        default_model: Some(model.to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: model.to_string(),
            label: None,
            ..Default::default()
        }],
        ..Default::default()
    }
}

/// Upstream stub for failover tests: every request is recorded with the model
/// name it carried; `claude-primary` answers 500 (the "dead" backend),
/// `claude-backup` answers a normal Anthropic message.
async fn spawn_failover_upstream() -> (SocketAddr, JoinHandle<()>, Arc<Mutex<Vec<String>>>) {
    let hits = Arc::new(Mutex::new(Vec::<String>::new()));
    let hits_for_route = Arc::clone(&hits);
    let upstream = Router::new().route(
        "/v1/messages",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let hits = Arc::clone(&hits_for_route);
            async move {
                let model = payload
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                hits.lock().expect("lock hits").push(model.clone());
                if model == "claude-primary" {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "type": "error", "error": { "type": "api_error", "message": "primary is dead" } })),
                    )
                        .into_response()
                } else {
                    Json(json!({
                        "id": "msg_backup",
                        "type": "message",
                        "role": "assistant",
                        "model": model,
                        "content": [{ "type": "text", "text": "backup-ok" }],
                        "stop_reason": "end_turn",
                        "usage": { "input_tokens": 5, "output_tokens": 3 }
                    }))
                    .into_response()
                }
            }
        }),
    );
    let (addr, handle) = spawn_router(upstream).await;
    (addr, handle, hits)
}

fn failover_gateway_config(
    upstream_addr: SocketAddr,
    failover: Option<cc_gw_core::config::FailoverPolicyConfig>,
) -> GatewayConfig {
    let mut config = GatewayConfig::default();
    let base_url = format!("http://{upstream_addr}");
    config.providers = vec![
        aggregate_provider_config(
            "team",
            "team-claude",
            &["primary:claude-primary", "backup:claude-backup"],
            failover,
        ),
        anthropic_backend_config("primary", "claude-primary", base_url.clone()),
        anthropic_backend_config("backup", "claude-backup", base_url),
    ];
    config
}

async fn create_gateway_api_key(client: &reqwest::Client, gateway_addr: SocketAddr) -> String {
    let create: Value = client
        .post(format!("http://{gateway_addr}/api/keys"))
        .json(&json!({ "name": "failover-test" }))
        .send()
        .await
        .expect("create api key")
        .json()
        .await
        .expect("decode api key create");
    create
        .get("key")
        .and_then(Value::as_str)
        .expect("created api key")
        .to_string()
}

async fn fetch_events(client: &reqwest::Client, gateway_addr: SocketAddr) -> Vec<Value> {
    let events: Value = client
        .get(format!("http://{gateway_addr}/api/events?limit=50"))
        .send()
        .await
        .expect("request events")
        .json()
        .await
        .expect("decode events");
    events
        .get("events")
        .and_then(Value::as_array)
        .expect("events array")
        .clone()
}

#[tokio::test]
async fn aggregate_failover_switches_to_next_backend_and_records_event() {
    let (upstream_addr, upstream_handle, _hits) = spawn_failover_upstream().await;
    let config = failover_gateway_config(upstream_addr, None);
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "agg-failover-basic").await;
    let client = reqwest::Client::new();
    let api_key = create_gateway_api_key(&client, gateway_addr).await;

    let response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&json!({
            "model": "team-claude",
            "max_tokens": 64,
            "messages": [{ "role": "user", "content": [{ "type": "text", "text": "hello" }] }]
        }))
        .send()
        .await
        .expect("send aggregated request")
        .json()
        .await
        .expect("decode aggregated response");
    assert_eq!(
        response
            .get("content")
            .and_then(Value::as_array)
            .and_then(|items| items.first())
            .and_then(|item| item.get("text"))
            .and_then(Value::as_str),
        Some("backup-ok")
    );

    // The log row reports the backend that actually served the request, while
    // client_model preserves the requested aggregate name.
    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=10"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs");
    let row = logs
        .get("items")
        .and_then(Value::as_array)
        .expect("log items")
        .iter()
        .find(|item| item.get("client_model").and_then(Value::as_str) == Some("team-claude"))
        .expect("find aggregated request log row");
    assert_eq!(row.get("provider").and_then(Value::as_str), Some("backup"));
    assert_eq!(
        row.get("model").and_then(Value::as_str),
        Some("claude-backup")
    );

    // The failover chain is visible in the event log.
    let failover_event = fetch_events(&client, gateway_addr)
        .await
        .into_iter()
        .find(|event| event.get("type").and_then(Value::as_str) == Some("provider_failover"))
        .expect("find provider_failover event");
    let attempts = failover_event
        .get("details")
        .and_then(|details| details.get("attempts"))
        .and_then(Value::as_array)
        .expect("attempts array");
    assert_eq!(attempts.len(), 2);
    assert_eq!(
        attempts[0].get("provider").and_then(Value::as_str),
        Some("primary")
    );
    assert_eq!(
        attempts[0].get("outcome").and_then(Value::as_str),
        Some("failed:status")
    );
    assert_eq!(attempts[0].get("status").and_then(Value::as_i64), Some(500));
    assert_eq!(
        attempts[1].get("provider").and_then(Value::as_str),
        Some("backup")
    );
    assert_eq!(
        attempts[1].get("outcome").and_then(Value::as_str),
        Some("selected")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn aggregate_failover_skips_backend_after_consecutive_failures() {
    let (upstream_addr, upstream_handle, hits) = spawn_failover_upstream().await;
    let config = failover_gateway_config(
        upstream_addr,
        Some(cc_gw_core::config::FailoverPolicyConfig {
            consecutive_failures: Some(2),
            cooldown_seconds: Some(60),
            failure_window_seconds: Some(600),
            trigger_status_codes: None,
        }),
    );
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "agg-failover-skip").await;
    let client = reqwest::Client::new();
    let api_key = create_gateway_api_key(&client, gateway_addr).await;

    let request_body = json!({
        "model": "team-claude",
        "max_tokens": 64,
        "messages": [{ "role": "user", "content": [{ "type": "text", "text": "hello" }] }]
    });
    for _ in 0..2 {
        let response = client
            .post(format!("http://{gateway_addr}/v1/messages"))
            .header("x-api-key", &api_key)
            .json(&request_body)
            .send()
            .await
            .expect("send aggregated request");
        assert_eq!(response.status(), StatusCode::OK);
    }
    assert_eq!(
        hits.lock()
            .expect("lock hits")
            .iter()
            .filter(|m| *m == "claude-primary")
            .count(),
        2,
        "primary hit once per request before tripping"
    );

    // Two consecutive failures tripped the primary: state shows cooling and
    // the third request skips it entirely.
    let health: Value = client
        .get(format!(
            "http://{gateway_addr}/api/providers/backends/health"
        ))
        .send()
        .await
        .expect("request backends health")
        .json()
        .await
        .expect("decode backends health");
    let primary = health
        .get("backends")
        .and_then(Value::as_array)
        .expect("backends array")
        .iter()
        .find(|backend| {
            backend.get("key").and_then(Value::as_str) == Some("primary:claude-primary")
        })
        .expect("find primary health entry");
    assert_eq!(
        primary.get("state").and_then(Value::as_str),
        Some("cooling")
    );
    assert!(
        primary
            .get("cooldownRemainingSeconds")
            .and_then(Value::as_i64)
            .is_some_and(|seconds| seconds > 0 && seconds <= 60)
    );

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&request_body)
        .send()
        .await
        .expect("send third aggregated request");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        hits.lock()
            .expect("lock hits")
            .iter()
            .filter(|m| *m == "claude-primary")
            .count(),
        2,
        "cooling primary must not receive a third attempt"
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn aggregate_failover_retrips_on_single_recovery_failure() {
    let (upstream_addr, upstream_handle, hits) = spawn_failover_upstream().await;
    let config = failover_gateway_config(
        upstream_addr,
        Some(cc_gw_core::config::FailoverPolicyConfig {
            consecutive_failures: Some(1),
            cooldown_seconds: Some(1),
            failure_window_seconds: Some(600),
            trigger_status_codes: None,
        }),
    );
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "agg-failover-recover").await;
    let client = reqwest::Client::new();
    let api_key = create_gateway_api_key(&client, gateway_addr).await;

    let request_body = json!({
        "model": "team-claude",
        "max_tokens": 64,
        "messages": [{ "role": "user", "content": [{ "type": "text", "text": "hello" }] }]
    });
    let send = || async {
        let response = client
            .post(format!("http://{gateway_addr}/v1/messages"))
            .header("x-api-key", &api_key)
            .json(&request_body)
            .send()
            .await
            .expect("send aggregated request");
        assert_eq!(response.status(), StatusCode::OK);
    };

    // First request fails on the primary and trips it (threshold 1).
    send().await;
    // Cooldown (1s) expires -> the primary is probed again, fails once more,
    // and re-trips immediately because the counter survived the cooldown.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    send().await;

    assert_eq!(
        hits.lock()
            .expect("lock hits")
            .iter()
            .filter(|m| *m == "claude-primary")
            .count(),
        2,
        "primary probed once per cooldown cycle"
    );
    let health: Value = client
        .get(format!(
            "http://{gateway_addr}/api/providers/backends/health"
        ))
        .send()
        .await
        .expect("request backends health")
        .json()
        .await
        .expect("decode backends health");
    let primary_state = health
        .get("backends")
        .and_then(Value::as_array)
        .expect("backends array")
        .iter()
        .find(|backend| {
            backend.get("key").and_then(Value::as_str) == Some("primary:claude-primary")
        })
        .expect("find primary health entry")
        .get("state")
        .and_then(Value::as_str)
        .expect("state")
        .to_string();
    assert_eq!(primary_state, "cooling");

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn aggregate_failover_stream_handshake_failure_falls_through() {
    let hits = Arc::new(Mutex::new(Vec::<String>::new()));
    let hits_for_route = Arc::clone(&hits);
    let upstream = Router::new().route(
        "/v1/messages",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let hits = Arc::clone(&hits_for_route);
            async move {
                let model = payload
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                hits.lock().expect("lock hits").push(model.clone());
                if model == "claude-primary" {
                    // Handshake failure before any SSE byte is written.
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({ "type": "error", "error": { "message": "overloaded" } })),
                    )
                        .into_response()
                } else {
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "text/event-stream")
                        .body(Body::from(concat!(
                            "event: message_start\n",
                            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_stream\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-backup\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\n",
                            "event: content_block_delta\n",
                            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"stream-failover-ok\"}}\n\n",
                            "event: message_delta\n",
                            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"input_tokens\":1,\"output_tokens\":3}}\n\n",
                            "event: message_stop\n",
                            "data: {\"type\":\"message_stop\"}\n\n"
                        )))
                        .expect("build SSE response")
                }
            }
        }),
    );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    let config = failover_gateway_config(upstream_addr, None);
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "agg-failover-stream").await;
    let client = reqwest::Client::new();
    let api_key = create_gateway_api_key(&client, gateway_addr).await;

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&json!({
            "model": "team-claude",
            "max_tokens": 64,
            "stream": true,
            "messages": [{ "role": "user", "content": [{ "type": "text", "text": "hello" }] }]
        }))
        .send()
        .await
        .expect("send streaming aggregated request");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.text().await.expect("read stream body");
    assert!(
        body.contains("stream-failover-ok"),
        "stream should be served by the backup backend, got: {body}"
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn aggregate_single_backend_failure_passes_error_through() {
    let (upstream_addr, upstream_handle, hits) = spawn_failover_upstream().await;
    let mut config = failover_gateway_config(upstream_addr, None);
    // Single-member aggregate: the last (and only) candidate's error is
    // passed through to the client unchanged — same as a direct route.
    config.providers[0] =
        aggregate_provider_config("team", "team-claude", &["primary:claude-primary"], None);
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "agg-failover-last").await;
    let client = reqwest::Client::new();
    let api_key = create_gateway_api_key(&client, gateway_addr).await;

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&json!({
            "model": "team-claude",
            "max_tokens": 64,
            "messages": [{ "role": "user", "content": [{ "type": "text", "text": "hello" }] }]
        }))
        .send()
        .await
        .expect("send aggregated request");
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body: Value = response.json().await.expect("decode error body");
    assert_eq!(
        body.pointer("/error/message").and_then(Value::as_str),
        Some("primary is dead")
    );
    assert_eq!(hits.lock().expect("lock hits").len(), 1);

    // Single-candidate routes never emit provider_failover events.
    let has_failover_event = fetch_events(&client, gateway_addr)
        .await
        .iter()
        .any(|event| event.get("type").and_then(Value::as_str) == Some("provider_failover"));
    assert!(
        !has_failover_event,
        "single-candidate routes must not emit provider_failover"
    );

    // The upstream error body is captured into error_detail even though no
    // payload storage is involved — stage/upstreamStatus/upstreamBody, and no
    // failover chain (single candidate).
    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=5"))
        .send()
        .await
        .expect("request logs after upstream 500")
        .json()
        .await
        .expect("decode logs after upstream 500");
    let row = logs
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .expect("upstream 500 log row");
    let error_detail: Value = serde_json::from_str(
        row.get("error_detail")
            .and_then(Value::as_str)
            .expect("error_detail present"),
    )
    .expect("error_detail is valid JSON");
    assert_eq!(
        error_detail.get("stage").and_then(Value::as_str),
        Some("upstream")
    );
    assert_eq!(
        error_detail.get("upstreamStatus").and_then(Value::as_i64),
        Some(500)
    );
    assert!(
        error_detail
            .get("upstreamBody")
            .and_then(Value::as_str)
            .is_some_and(|body| body.contains("primary is dead")),
        "error_detail must capture the upstream error body"
    );
    assert!(error_detail.get("failoverAttempts").is_none());

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn aggregate_all_candidates_fail_records_failover_chain_in_error_detail() {
    let (upstream_addr, upstream_handle, hits) = spawn_failover_upstream().await;
    let mut config = failover_gateway_config(upstream_addr, None);
    // Both members resolve to the dead model: the final candidate's error is
    // passed through AND the full attempt chain lands in error_detail.
    config.providers[0] = aggregate_provider_config(
        "team",
        "team-claude",
        &["primary:claude-primary", "backup:claude-primary"],
        None,
    );
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "agg-failover-all-dead").await;
    let client = reqwest::Client::new();
    let api_key = create_gateway_api_key(&client, gateway_addr).await;

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&json!({
            "model": "team-claude",
            "max_tokens": 64,
            "messages": [{ "role": "user", "content": [{ "type": "text", "text": "hello" }] }]
        }))
        .send()
        .await
        .expect("send aggregated request");
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(hits.lock().expect("lock hits").len(), 2);

    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=5"))
        .send()
        .await
        .expect("request logs after all-dead failover")
        .json()
        .await
        .expect("decode logs after all-dead failover");
    let row = logs
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .expect("all-dead failover log row");
    let error_detail: Value = serde_json::from_str(
        row.get("error_detail")
            .and_then(Value::as_str)
            .expect("error_detail present"),
    )
    .expect("error_detail is valid JSON");
    assert_eq!(
        error_detail.get("stage").and_then(Value::as_str),
        Some("upstream")
    );
    assert_eq!(
        error_detail.get("upstreamStatus").and_then(Value::as_i64),
        Some(500)
    );
    let attempts = error_detail
        .get("failoverAttempts")
        .and_then(Value::as_array)
        .expect("failoverAttempts array");
    assert_eq!(attempts.len(), 2);
    assert_eq!(
        attempts[0].get("provider").and_then(Value::as_str),
        Some("primary")
    );
    assert_eq!(
        attempts[0].get("outcome").and_then(Value::as_str),
        Some("failed:status")
    );
    assert_eq!(
        attempts[1].get("provider").and_then(Value::as_str),
        Some("backup")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn aggregate_failover_all_backends_cooling_returns_429_unavailable() {
    let (upstream_addr, upstream_handle, hits) = spawn_failover_upstream().await;
    // Both members hit the always-failing model (each under its own provider
    // id, so they carry distinct backend health keys). Threshold 1 means the
    // first request cools both candidates down.
    let mut config = failover_gateway_config(
        upstream_addr,
        Some(cc_gw_core::config::FailoverPolicyConfig {
            consecutive_failures: Some(1),
            cooldown_seconds: Some(60),
            failure_window_seconds: Some(600),
            trigger_status_codes: None,
        }),
    );
    config.providers[0] = aggregate_provider_config(
        "team",
        "team-claude",
        &["primary:claude-primary", "backup:claude-primary"],
        Some(cc_gw_core::config::FailoverPolicyConfig {
            consecutive_failures: Some(1),
            cooldown_seconds: Some(60),
            failure_window_seconds: Some(600),
            trigger_status_codes: None,
        }),
    );
    config.providers[2] = anthropic_backend_config(
        "backup",
        "claude-primary",
        format!("http://{upstream_addr}"),
    );
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "agg-failover-all-cooling").await;
    let client = reqwest::Client::new();
    let api_key = create_gateway_api_key(&client, gateway_addr).await;

    let request_body = json!({
        "model": "team-claude",
        "max_tokens": 64,
        "messages": [{ "role": "user", "content": [{ "type": "text", "text": "hello" }] }]
    });

    // First request: both candidates fail the trigger check; the last one's
    // raw error is passed through, and both backends enter cooldown.
    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&request_body)
        .send()
        .await
        .expect("send first aggregated request");
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(hits.lock().expect("lock hits").len(), 2);

    // Second request: every candidate is skipped by cooldown, so the gateway
    // answers the aggregate_backends_unavailable 429 (with Retry-After set to
    // the shortest remaining cooldown) without forwarding anything upstream.
    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&request_body)
        .send()
        .await
        .expect("send second aggregated request");
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok()),
        Some("60")
    );
    let body: Value = response.json().await.expect("decode 429 body");
    assert_eq!(
        body.pointer("/error/code").and_then(Value::as_str),
        Some("aggregate_backends_unavailable")
    );
    assert_eq!(hits.lock().expect("lock hits").len(), 2);

    // The all-cooling attempt chain is recorded in the failover event.
    let cooling_event = fetch_events(&client, gateway_addr)
        .await
        .into_iter()
        .filter(|event| event.get("type").and_then(Value::as_str) == Some("provider_failover"))
        .find(|event| {
            event
                .get("details")
                .and_then(|details| details.get("attempts"))
                .and_then(Value::as_array)
                .map(|attempts| {
                    attempts.iter().any(|attempt| {
                        attempt.get("outcome").and_then(Value::as_str) == Some("skipped:cooldown")
                    })
                })
                .unwrap_or(false)
        })
        .expect("find all-cooling provider_failover event");
    let attempts = cooling_event
        .get("details")
        .and_then(|details| details.get("attempts"))
        .and_then(Value::as_array)
        .expect("attempts array");
    assert_eq!(attempts.len(), 2);
    for attempt in attempts {
        assert_eq!(
            attempt.get("outcome").and_then(Value::as_str),
            Some("skipped:cooldown")
        );
        assert!(
            attempt.get("status").is_none(),
            "cooldown-skipped attempts must not carry an upstream status"
        );
    }

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn aggregate_failover_rpm_rejection_moves_to_next_candidate_without_health_hit() {
    let (upstream_addr, upstream_handle, _hits) = spawn_failover_upstream().await;
    // Both members are healthy upstream models; the preferred candidate's
    // provider carries a 1-RPM cap with no queue wait, so admission (not the
    // backend) is what fails.
    let mut config = failover_gateway_config(upstream_addr, None);
    config.providers[0] = aggregate_provider_config(
        "team",
        "team-claude",
        &["primary:claude-backup", "backup:claude-backup"],
        None,
    );
    config.providers[1].rpm_limit = Some(1);
    config.providers[1].rpm_max_wait_seconds = Some(0);
    // A direct route to the capped provider to burn its only RPM slot.
    if let Some(anthropic_routing) = config.endpoint_routing.get_mut("anthropic") {
        anthropic_routing
            .model_routes
            .insert("warm-up".to_string(), "primary:claude-backup".to_string());
    }
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "agg-failover-rpm").await;
    let client = reqwest::Client::new();
    let api_key = create_gateway_api_key(&client, gateway_addr).await;

    let request_body = json!({
        "model": "team-claude",
        "max_tokens": 64,
        "messages": [{ "role": "user", "content": [{ "type": "text", "text": "hello" }] }]
    });

    // Warm-up request consumes the preferred provider's only RPM slot.
    let warm_up = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&json!({
            "model": "warm-up",
            "max_tokens": 64,
            "messages": [{ "role": "user", "content": [{ "type": "text", "text": "hello" }] }]
        }))
        .send()
        .await
        .expect("send warm-up request");
    assert_eq!(warm_up.status(), StatusCode::OK);

    // Aggregate request: the preferred candidate is rejected by local RPM
    // admission (immediately, thanks to the clamped max-wait), so the chain
    // moves on and the backup serves the client transparently.
    let response: Value = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&request_body)
        .send()
        .await
        .expect("send aggregated request")
        .json()
        .await
        .expect("decode aggregated response");
    assert_eq!(
        response
            .get("content")
            .and_then(Value::as_array)
            .and_then(|items| items.first())
            .and_then(|item| item.get("text"))
            .and_then(Value::as_str),
        Some("backup-ok")
    );

    // The RPM rejection is an admission decision, not a backend failure: the
    // preferred backend must not appear in the health registry as failed.
    let health: Value = client
        .get(format!(
            "http://{gateway_addr}/api/providers/backends/health"
        ))
        .send()
        .await
        .expect("request backend health")
        .json()
        .await
        .expect("decode backend health");
    let has_preferred_entry = health
        .get("backends")
        .and_then(Value::as_array)
        .map(|backends| {
            backends.iter().any(|backend| {
                backend.get("key").and_then(Value::as_str) == Some("primary:claude-backup")
            })
        })
        .unwrap_or(false);
    assert!(
        !has_preferred_entry,
        "RPM rejection must not feed the backend health registry: {health}"
    );

    // The attempt chain records the rate-limited hop followed by the backup.
    let failover_event = fetch_events(&client, gateway_addr)
        .await
        .into_iter()
        .find(|event| {
            event.get("type").and_then(Value::as_str) == Some("provider_failover")
                && event
                    .get("details")
                    .and_then(|details| details.get("attempts"))
                    .and_then(Value::as_array)
                    .map(|attempts| {
                        attempts.iter().any(|attempt| {
                            attempt.get("outcome").and_then(Value::as_str) == Some("rate-limited")
                        })
                    })
                    .unwrap_or(false)
        })
        .expect("find rate-limited provider_failover event");
    let attempts = failover_event
        .get("details")
        .and_then(|details| details.get("attempts"))
        .and_then(Value::as_array)
        .expect("attempts array");
    assert_eq!(attempts.len(), 2);
    assert_eq!(
        attempts[0].get("provider").and_then(Value::as_str),
        Some("primary")
    );
    assert_eq!(
        attempts[0].get("outcome").and_then(Value::as_str),
        Some("rate-limited")
    );
    assert!(
        attempts[0].get("status").is_none(),
        "rate-limited attempts must not carry an upstream status"
    );
    assert_eq!(
        attempts[1].get("provider").and_then(Value::as_str),
        Some("backup")
    );
    assert_eq!(
        attempts[1].get("outcome").and_then(Value::as_str),
        Some("selected")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn provider_balance_refresh_stores_snapshot_and_records_failures() {
    // Stub dashboard endpoints: deepseek balance OK on one path; the second
    // provider's upstream rejects the key with 401.
    let upstream = Router::new()
        .route(
            "/ok/user/balance",
            get(|headers: HeaderMap| async move {
                if headers
                    .get(header::AUTHORIZATION)
                    .and_then(|value| value.to_str().ok())
                    != Some("Bearer sk-live")
                {
                    return (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({"error": {"message": "Invalid API key"}})),
                    )
                        .into_response();
                }
                Json(json!({
                    "is_available": true,
                    "balance_infos": [{"total_balance": "110.00", "currency": "CNY"}]
                }))
                .into_response()
            }),
        )
        .route(
            "/broken/user/balance",
            get(|| async {
                (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({"error": {"message": "Invalid API key"}})),
                )
                    .into_response()
            }),
        );
    let (upstream_addr, upstream_handle) = spawn_router(upstream).await;

    // DeepSeek's dashboard route sits on the bare host: base `/ok/v1` strips
    // its version segment down to `/ok/user/balance`.
    let balance_provider = |id: &str, base_path: &str| cc_gw_core::config::ProviderConfig {
        id: id.to_string(),
        label: id.to_string(),
        base_url: format!("http://{upstream_addr}/{base_path}/v1"),
        provider_type: Some("openai".to_string()),
        balance_adapter: Some("deepseek".to_string()),
        default_model: Some("m".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "m".to_string(),
            label: None,
            ..Default::default()
        }],
        ..cc_gw_core::config::ProviderConfig::default()
    };
    let mut config = GatewayConfig::default();
    // Named keys: the active one authenticates the balance call.
    let mut provider = balance_provider("funded", "ok");
    provider.api_key = Some("sk-wrong".to_string());
    provider.keys = vec![cc_gw_core::config::ProviderKeyConfig {
        id: "k1".to_string(),
        label: None,
        value: "sk-live".to_string(),
        active: Some(true),
        ..Default::default()
    }];
    config.providers = vec![provider, balance_provider("broken", "broken")];
    config
        .endpoint_routing
        .get_mut("openai")
        .unwrap()
        .defaults
        .completion = Some("funded:m".to_string());

    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "provider-balance-refresh").await;
    let client = reqwest::Client::new();

    // Successful refresh stores the snapshot (active named key used).
    let response = client
        .post(format!(
            "http://{gateway_addr}/api/providers/funded/balance/refresh"
        ))
        .send()
        .await
        .expect("refresh funded balance");
    assert_eq!(response.status(), StatusCode::OK);
    let snapshot: Value = response.json().await.expect("decode snapshot");
    assert_eq!(snapshot["adapter"].as_str(), Some("deepseek"));
    assert_eq!(snapshot["providerId"].as_str(), Some("funded"));
    assert_eq!(snapshot["display"].as_str(), Some("110.00 CNY"));

    // Snapshot is served by the listing route.
    let balances: Value = client
        .get(format!("http://{gateway_addr}/api/providers/balances"))
        .send()
        .await
        .expect("list balances")
        .json()
        .await
        .expect("decode balances");
    assert_eq!(balances["balances"].as_array().map(Vec::len), Some(1));

    // Failed refresh → 502 + gateway event, no snapshot stored.
    let response = client
        .post(format!(
            "http://{gateway_addr}/api/providers/broken/balance/refresh"
        ))
        .send()
        .await
        .expect("refresh broken balance");
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let balances: Value = client
        .get(format!("http://{gateway_addr}/api/providers/balances"))
        .send()
        .await
        .expect("list balances after failure")
        .json()
        .await
        .expect("decode balances");
    assert_eq!(balances["balances"].as_array().map(Vec::len), Some(1));

    let events: Value = client
        .get(format!(
            "http://{gateway_addr}/api/events?level=warn&limit=5"
        ))
        .send()
        .await
        .expect("request events")
        .json()
        .await
        .expect("decode events");
    let listed = events["events"].as_array().cloned().unwrap_or_default();
    assert!(
        listed
            .iter()
            .any(|event| event["type"].as_str() == Some("provider_balance_refresh_failed")),
        "expected balance refresh failure event, got {listed:?}"
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn provider_presets_route_serves_complete_catalog() {
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(GatewayConfig::default(), "provider-presets").await;
    let client = reqwest::Client::new();

    let payload: Value = client
        .get(format!("http://{gateway_addr}/api/provider-presets"))
        .send()
        .await
        .expect("request presets")
        .json()
        .await
        .expect("decode presets");

    let presets = payload["presets"].as_array().cloned().unwrap_or_default();
    assert_eq!(presets.len(), 10, "catalog size pinned: {payload:?}");
    for preset in &presets {
        for field in ["id", "label", "description", "type", "baseUrl"] {
            assert!(
                preset[field]
                    .as_str()
                    .is_some_and(|value| !value.is_empty()),
                "preset {:?} missing {field}",
                preset["id"]
            );
        }
        assert!(
            preset["baseUrl"]
                .as_str()
                .is_some_and(|url| url.starts_with("https://")),
            "preset {:?} baseUrl must be https",
            preset["id"]
        );
    }
    let by_id = |id: &str| {
        presets
            .iter()
            .find(|preset| preset["id"].as_str() == Some(id))
            .unwrap_or_else(|| panic!("preset {id} missing"))
            .clone()
    };
    // Template metadata the create dialog depends on.
    assert_eq!(
        by_id("aliyun-bailian")["noModelProbe"].as_bool(),
        Some(true),
        "bailian is the known no-probe preset"
    );
    assert_eq!(
        by_id("openrouter")["balanceAdapter"].as_str(),
        Some("openrouter")
    );
    // Official OpenAI is the Anthropic-client -> Responses entry point and also
    // exposes a native Chat Completions surface sharing the same key.
    let openai = by_id("openai");
    assert_eq!(openai["type"].as_str(), Some("openai-responses"));
    assert_eq!(
        openai["baseUrl"].as_str(),
        Some("https://api.openai.com/v1")
    );
    assert_eq!(
        openai["endpoints"][0]["protocol"].as_str(),
        Some("openai"),
        "preset adds a native chat surface"
    );
    // Optional metadata is omitted, not null, when absent.
    assert!(by_id("zhipu").get("balanceAdapter").is_none());
    assert!(by_id("zhipu").get("noModelProbe").is_none());

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

async fn config_revision(client: &reqwest::Client, addr: SocketAddr) -> u64 {
    let response = client
        .get(format!("http://{addr}/api/config"))
        .send()
        .await
        .expect("send config request");
    let etag = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let body: Value = response.json().await.expect("decode config response");
    let revision = body["revision"].as_u64().expect("config revision");
    if let Some(etag) = etag {
        assert_eq!(etag, format!("\"{revision}\""));
    }
    revision
}

#[tokio::test]
async fn config_update_with_matching_revision_succeeds() {
    let paths = test_paths("config-cas-match");
    let state = build_test_state(GatewayConfig::default(), paths.clone(), None);
    let (addr, gateway_handle) = spawn_router(build_router(state)).await;
    let client = reqwest::Client::new();

    let revision = config_revision(&client, addr).await;
    let mut payload: Value = client
        .get(format!("http://{addr}/api/config"))
        .send()
        .await
        .expect("send config request")
        .json()
        .await
        .expect("decode config response");
    payload["logRetentionDays"] = json!(11);

    let response = client
        .put(format!("http://{addr}/api/config"))
        .header(reqwest::header::IF_MATCH, format!("\"{revision}\""))
        .json(&payload)
        .send()
        .await
        .expect("send config update");
    assert_eq!(response.status(), StatusCode::OK);
    let response_etag = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    assert_eq!(response_etag, Some(format!("\"{}\"", revision + 1)));
    let body: Value = response.json().await.expect("decode update response");
    assert_eq!(body["success"].as_bool(), Some(true));
    assert_eq!(body["revision"].as_u64(), Some(revision + 1));

    let after: Value = client
        .get(format!("http://{addr}/api/config"))
        .send()
        .await
        .expect("send config request")
        .json()
        .await
        .expect("decode config response");
    assert_eq!(after["revision"].as_u64(), Some(revision + 1));
    assert_eq!(after["logRetentionDays"].as_u64(), Some(11));

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(&paths.home_dir);
}

#[tokio::test]
async fn config_update_with_stale_revision_conflicts_without_writing() {
    let paths = test_paths("config-cas-conflict");
    let state = build_test_state(GatewayConfig::default(), paths.clone(), None);
    let (addr, gateway_handle) = spawn_router(build_router(state)).await;
    let client = reqwest::Client::new();

    let mut payload: Value = client
        .get(format!("http://{addr}/api/config"))
        .send()
        .await
        .expect("send config request")
        .json()
        .await
        .expect("decode config response");
    let base_revision = payload["revision"].as_u64().expect("config revision");

    payload["logRetentionDays"] = json!(7);
    let first = client
        .put(format!("http://{addr}/api/config"))
        .header(reqwest::header::IF_MATCH, format!("\"{base_revision}\""))
        .json(&payload)
        .send()
        .await
        .expect("send first config update");
    assert_eq!(first.status(), StatusCode::OK);
    let first_body: Value = first.json().await.expect("decode first response");
    let latest_revision = first_body["revision"].as_u64().expect("new revision");
    assert_eq!(latest_revision, base_revision + 1);

    payload["logRetentionDays"] = json!(99);
    payload["expectedRevision"] = json!(base_revision);
    let stale = client
        .put(format!("http://{addr}/api/config"))
        .json(&payload)
        .send()
        .await
        .expect("send stale config update");
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let stale_body: Value = stale.json().await.expect("decode conflict response");
    assert_eq!(stale_body["revision"].as_u64(), Some(latest_revision));

    let after: Value = client
        .get(format!("http://{addr}/api/config"))
        .send()
        .await
        .expect("send config request")
        .json()
        .await
        .expect("decode config response");
    assert_eq!(after["revision"].as_u64(), Some(latest_revision));
    assert_eq!(after["logRetentionDays"].as_u64(), Some(7));

    let disk: Value =
        serde_json::from_str(&stdfs::read_to_string(&paths.config_path).expect("read config file"))
            .expect("parse config file");
    assert_eq!(disk["logRetentionDays"].as_u64(), Some(7));

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(&paths.home_dir);
}

#[tokio::test]
async fn config_update_without_revision_still_overwrites() {
    let paths = test_paths("config-legacy-write");
    let state = build_test_state(GatewayConfig::default(), paths.clone(), None);
    let (addr, gateway_handle) = spawn_router(build_router(state)).await;
    let client = reqwest::Client::new();

    let revision = config_revision(&client, addr).await;
    let mut payload: Value = client
        .get(format!("http://{addr}/api/config"))
        .send()
        .await
        .expect("send config request")
        .json()
        .await
        .expect("decode config response");
    // Simulate an older client that never saw the additive revision field.
    payload
        .as_object_mut()
        .expect("config object")
        .remove("revision");
    payload["logRetentionDays"] = json!(3);

    let response = client
        .put(format!("http://{addr}/api/config"))
        .json(&payload)
        .send()
        .await
        .expect("send legacy config update");
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await.expect("decode update response");
    assert_eq!(body["revision"].as_u64(), Some(revision + 1));

    let after = config_revision(&client, addr).await;
    assert_eq!(after, revision + 1);

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(&paths.home_dir);
}

/// Provider secrets are write-only through the admin config API:
/// `GET /api/config` redacts them (with `*Configured` hints), and PUT merges
/// omitted/blank/redacted values against what is stored instead of treating
/// them as deletions or real credentials.
#[tokio::test]
async fn config_redacts_provider_secrets_and_merges_write_only_updates() {
    let mut config = GatewayConfig::default();
    config.providers = vec![cc_gw_core::config::ProviderConfig {
        id: "secret-provider".to_string(),
        label: "Secret Provider".to_string(),
        base_url: "http://127.0.0.1:9/v1".to_string(),
        provider_type: Some("openai".to_string()),
        default_model: Some("gpt-test".to_string()),
        api_key: Some("sk-live-legacy".to_string()),
        models: vec![cc_gw_core::config::ProviderModelConfig {
            id: "gpt-test".to_string(),
            label: None,
            ..Default::default()
        }],
        keys: vec![
            cc_gw_core::config::ProviderKeyConfig {
                id: "main".to_string(),
                label: None,
                value: "sk-live-named".to_string(),
                active: Some(true),
                ..Default::default()
            },
            cc_gw_core::config::ProviderKeyConfig {
                id: "backup".to_string(),
                label: None,
                value: "sk-live-backup".to_string(),
                active: None,
                ..Default::default()
            },
        ],
        extra_headers: std::collections::HashMap::from([
            ("Authorization".to_string(), "Bearer hdr-secret".to_string()),
            ("X-Trace".to_string(), "trace-visible".to_string()),
        ]),
        ..Default::default()
    }];
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "config-redaction").await;
    let client = reqwest::Client::new();
    let config_url = format!("http://{gateway_addr}/api/config");
    let config_path = home_dir.join("config.json");
    let disk_config = || -> Value {
        serde_json::from_str(&stdfs::read_to_string(&config_path).expect("read persisted config"))
            .expect("parse persisted config")
    };

    // GET never returns cleartext, advertises the hints, and is not cacheable.
    let response = client
        .get(&config_url)
        .send()
        .await
        .expect("send config get");
    assert_eq!(response.status(), StatusCode::OK);
    let cache_control = response
        .headers()
        .get(reqwest::header::CACHE_CONTROL)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(
        cache_control.contains("no-store"),
        "config GET must not be cacheable: {cache_control}"
    );
    assert_eq!(
        response
            .headers()
            .get(reqwest::header::PRAGMA)
            .and_then(|value| value.to_str().ok()),
        Some("no-cache")
    );
    let body = response.text().await.expect("config body");
    for secret in [
        "sk-live-legacy",
        "sk-live-named",
        "sk-live-backup",
        "hdr-secret",
    ] {
        assert!(!body.contains(secret), "GET leaked {secret}: {body}");
    }
    assert!(body.contains(cc_gw_core::config::REDACTED_SECRET));
    assert!(!body.contains("clearApiKey"));
    let mut web: Value = serde_json::from_str(&body).expect("parse config body");
    assert_eq!(
        web["providers"][0]["apiKeyConfigured"].as_bool(),
        Some(true)
    );
    assert_eq!(
        web["providers"][0]["keys"][0]["configured"].as_bool(),
        Some(true)
    );

    // Echoing the redacted document back keeps every stored secret, including
    // after the client cleared fields.
    web["providers"][0]["apiKey"] = Value::Null;
    web["providers"][0]["keys"][0]["value"] = json!("");
    web["providers"][0]["keys"][1]["value"] = json!("");
    let put = client
        .put(&config_url)
        .json(&web)
        .send()
        .await
        .expect("send config put");
    assert_eq!(put.status(), StatusCode::OK);
    let disk = disk_config();
    assert_eq!(
        disk["providers"][0]["apiKey"].as_str(),
        Some("sk-live-legacy")
    );
    assert_eq!(
        disk["providers"][0]["keys"][0]["value"].as_str(),
        Some("sk-live-named")
    );
    assert_eq!(
        disk["providers"][0]["keys"][1]["value"].as_str(),
        Some("sk-live-backup")
    );
    assert_eq!(
        disk["providers"][0]["extraHeaders"]["Authorization"].as_str(),
        Some("Bearer hdr-secret")
    );
    let disk_text = stdfs::read_to_string(&config_path).expect("read config text");
    assert!(!disk_text.contains(cc_gw_core::config::REDACTED_SECRET));
    assert!(!disk_text.contains("clearApiKey"));
    assert!(!disk_text.contains("apiKeyConfigured"));

    // A genuinely new value replaces; untouched/blank entries keep values;
    // non-sensitive headers stay plain values.
    web["providers"][0]["apiKey"] = json!("sk-browser-new");
    web["providers"][0]["keys"][0]["value"] = json!("sk-named-new");
    web["providers"][0]["keys"][1]["value"] = json!("");
    web["providers"][0]["extraHeaders"]["X-Trace"] = json!("trace-updated");
    let put = client
        .put(&config_url)
        .json(&web)
        .send()
        .await
        .expect("send config put");
    assert_eq!(put.status(), StatusCode::OK);
    let disk = disk_config();
    assert_eq!(
        disk["providers"][0]["apiKey"].as_str(),
        Some("sk-browser-new")
    );
    assert_eq!(
        disk["providers"][0]["keys"][0]["value"].as_str(),
        Some("sk-named-new")
    );
    assert_eq!(
        disk["providers"][0]["keys"][1]["value"].as_str(),
        Some("sk-live-backup")
    );
    assert_eq!(
        disk["providers"][0]["extraHeaders"]["X-Trace"].as_str(),
        Some("trace-updated")
    );

    // Explicit clear deletes the legacy key; deleting a named key row removes
    // it; a blank remaining row keeps its stored value.
    web["providers"][0]["apiKey"] = Value::Null;
    web["providers"][0]["clearApiKey"] = json!(true);
    web["providers"][0]["keys"][0]["value"] = json!("");
    web["providers"][0]["keys"]
        .as_array_mut()
        .expect("keys array")
        .pop();
    let put = client
        .put(&config_url)
        .json(&web)
        .send()
        .await
        .expect("send config put");
    assert_eq!(put.status(), StatusCode::OK);
    let disk = disk_config();
    assert!(disk["providers"][0]["apiKey"].is_null());
    assert_eq!(
        disk["providers"][0]["keys"]
            .as_array()
            .expect("keys array")
            .len(),
        1
    );
    assert_eq!(disk["providers"][0]["keys"][0]["id"].as_str(), Some("main"));
    assert_eq!(
        disk["providers"][0]["keys"][0]["value"].as_str(),
        Some("sk-named-new")
    );
    assert!(!disk.to_string().contains("sk-live-backup"));

    // A fresh GET reflects the clear without exposing anything.
    let mut web: Value = client
        .get(&config_url)
        .send()
        .await
        .expect("send config get")
        .json()
        .await
        .expect("decode config get");
    assert_ne!(
        web["providers"][0]["apiKeyConfigured"].as_bool(),
        Some(true)
    );
    assert!(web["providers"][0]["apiKey"].is_null());
    assert_eq!(
        web["providers"][0]["keys"][0]["configured"].as_bool(),
        Some(true)
    );
    assert_eq!(
        web["providers"][0]["keys"][0]["value"].as_str(),
        Some(cc_gw_core::config::REDACTED_SECRET)
    );

    // Deleting the provider does not resurrect any of its credentials.
    web["providers"] = json!([]);
    let put = client
        .put(&config_url)
        .json(&web)
        .send()
        .await
        .expect("send config put");
    assert_eq!(put.status(), StatusCode::OK);
    let disk_text = stdfs::read_to_string(&config_path).expect("read config text");
    assert!(!disk_text.contains("sk-live-"));
    assert!(!disk_text.contains("sk-named-new"));
    assert!(!disk_text.contains("hdr-secret"));

    gateway_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

// ---------------------------------------------------------------------------
// Terminal-state semantics (issues #20/#21): a 200 handshake is not a success,
// and only a protocol terminal event finalizes a stream as healthy.
// ---------------------------------------------------------------------------

const PARTIAL_ANTHROPIC_STREAM: &str = concat!(
    "event: message_start\n",
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_partial\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-partial\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":7,\"output_tokens\":0}}}\n\n",
    "event: content_block_start\n",
    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "event: content_block_delta\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"half a sent\"}}\n\n",
);

const ERROR_ANTHROPIC_STREAM: &str = concat!(
    "event: message_start\n",
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_error\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-error\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null}}\n\n",
    "event: error\n",
    "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"upstream overloaded\"}}\n\n",
);

const TERMINAL_ANTHROPIC_STREAM: &str = concat!(
    "event: message_start\n",
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_ok\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-backup\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":5,\"output_tokens\":0}}}\n\n",
    "event: content_block_start\n",
    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "event: content_block_delta\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"complete\"}}\n\n",
    "event: message_delta\n",
    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"input_tokens\":5,\"output_tokens\":2}}\n\n",
    "event: message_stop\n",
    "data: {\"type\":\"message_stop\"}\n\n",
);

fn sse_response(body: &'static str) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(body))
        .expect("build SSE response")
}

fn anthropic_message_json(model: &str) -> Response {
    Json(json!({
        "id": "msg_backup",
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": [{ "type": "text", "text": "backup-ok" }],
        "stop_reason": "end_turn",
        "usage": { "input_tokens": 5, "output_tokens": 3 }
    }))
    .into_response()
}

/// Upstream stub for terminal-semantics tests. The request's model and stream
/// flag decide the response shape:
///
/// - `claude-partial`  -> 200 SSE with a couple of deltas and NO terminal event
/// - `claude-error`    -> 200 SSE carrying an upstream `error` event
/// - `claude-flaky`    -> first hit 500, every later hit 400
/// - `claude-recovering` -> first hit 500, later hits a valid terminal stream
/// - anything else     -> a valid terminal stream (or a JSON message when the
///   client did not ask for streaming)
async fn spawn_terminal_state_upstream() -> (SocketAddr, JoinHandle<()>, Arc<Mutex<Vec<String>>>) {
    let hits = Arc::new(Mutex::new(Vec::<String>::new()));
    let hits_for_route = Arc::clone(&hits);
    let flaky_hits = Arc::new(AtomicU64::new(0));
    let recovering_hits = Arc::new(AtomicU64::new(0));
    let upstream = Router::new().route(
        "/v1/messages",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let hits = Arc::clone(&hits_for_route);
            let flaky_hits = Arc::clone(&flaky_hits);
            let recovering_hits = Arc::clone(&recovering_hits);
            async move {
                let model = payload
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let wants_stream = payload
                    .get("stream")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                hits.lock().expect("lock hits").push(model.clone());

                match model.as_str() {
                    "claude-partial" => return sse_response(PARTIAL_ANTHROPIC_STREAM),
                    "claude-error" => return sse_response(ERROR_ANTHROPIC_STREAM),
                    "claude-flaky" => {
                        let hit = flaky_hits.fetch_add(1, Ordering::SeqCst);
                        return if hit == 0 {
                            (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                Json(json!({ "type": "error", "error": { "type": "api_error", "message": "flaky is dead" } })),
                            )
                                .into_response()
                        } else {
                            (
                                StatusCode::BAD_REQUEST,
                                Json(json!({ "type": "error", "error": { "type": "invalid_request_error", "message": "bad request" } })),
                            )
                                .into_response()
                        };
                    }
                    "claude-recovering" => {
                        if recovering_hits.fetch_add(1, Ordering::SeqCst) == 0 {
                            return (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                Json(json!({ "type": "error", "error": { "type": "api_error", "message": "recovering is dead" } })),
                            )
                                .into_response();
                        }
                    }
                    _ => {}
                }

                if wants_stream {
                    sse_response(TERMINAL_ANTHROPIC_STREAM)
                } else {
                    anthropic_message_json(&model)
                }
            }
        }),
    );
    let (addr, handle) = spawn_router(upstream).await;
    (addr, handle, hits)
}

/// Aggregate route whose primary is `primary_model` and whose backup answers a
/// valid terminal stream.
fn terminal_failover_config(
    upstream_addr: SocketAddr,
    primary_model: &str,
    failover: Option<cc_gw_core::config::FailoverPolicyConfig>,
) -> GatewayConfig {
    let base_url = format!("http://{upstream_addr}");
    GatewayConfig {
        providers: vec![
            aggregate_provider_config(
                "team",
                "team-claude",
                &[&format!("primary:{primary_model}"), "backup:claude-backup"],
                failover,
            ),
            anthropic_backend_config("primary", primary_model, base_url.clone()),
            anthropic_backend_config("backup", "claude-backup", base_url),
        ],
        ..GatewayConfig::default()
    }
}

async fn backend_health_entry(
    client: &reqwest::Client,
    gateway_addr: SocketAddr,
    key: &str,
) -> Option<Value> {
    let health: Value = client
        .get(format!(
            "http://{gateway_addr}/api/providers/backends/health"
        ))
        .send()
        .await
        .expect("request backends health")
        .json()
        .await
        .expect("decode backends health");
    health
        .get("backends")
        .and_then(Value::as_array)
        .and_then(|backends| {
            backends
                .iter()
                .find(|backend| backend.get("key").and_then(Value::as_str) == Some(key))
                .cloned()
        })
}

async fn latest_log_item(client: &reqwest::Client, gateway_addr: SocketAddr) -> Value {
    let logs: Value = client
        .get(format!("http://{gateway_addr}/api/logs?limit=1"))
        .send()
        .await
        .expect("request logs")
        .json()
        .await
        .expect("decode logs");
    logs.get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .cloned()
        .expect("log item")
}

/// Drain a client body, reporting whether the transport aborted mid-stream.
async fn drain_stream(response: reqwest::Response) -> (String, bool) {
    let mut body = Vec::new();
    let mut aborted = false;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(bytes) => body.extend_from_slice(&bytes),
            Err(_) => {
                aborted = true;
                break;
            }
        }
    }
    (String::from_utf8_lossy(&body).to_string(), aborted)
}

fn streaming_request(model: &str) -> Value {
    json!({
        "model": model,
        "max_tokens": 64,
        "stream": true,
        "messages": [{ "role": "user", "content": [{ "type": "text", "text": "hello" }] }]
    })
}

#[tokio::test]
async fn passthrough_stream_without_terminal_event_aborts_and_marks_backend_failed() {
    let (upstream_addr, upstream_handle, hits) = spawn_terminal_state_upstream().await;
    let config = terminal_failover_config(
        upstream_addr,
        "claude-partial",
        Some(cc_gw_core::config::FailoverPolicyConfig {
            consecutive_failures: Some(1),
            cooldown_seconds: Some(60),
            failure_window_seconds: Some(600),
            trigger_status_codes: None,
        }),
    );
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "terminal-partial-passthrough").await;
    let client = reqwest::Client::new();
    let api_key = create_gateway_api_key(&client, gateway_addr).await;

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&streaming_request("team-claude"))
        .send()
        .await
        .expect("send streaming request");
    assert_eq!(response.status(), StatusCode::OK);
    let (body, aborted) = drain_stream(response).await;
    assert!(
        aborted,
        "a truncated passthrough stream must abort the client body instead of ending cleanly: {body}"
    );

    sleep(Duration::from_millis(250)).await;
    let log = latest_log_item(&client, gateway_addr).await;
    assert_eq!(log.get("status_code").and_then(Value::as_i64), Some(502));
    assert_eq!(
        log.get("error_source").and_then(Value::as_str),
        Some("upstream")
    );
    assert!(
        log.get("error")
            .and_then(Value::as_str)
            .is_some_and(|error| error.contains("without terminal event")),
        "log must record the truncation: {log}"
    );

    let primary = backend_health_entry(&client, gateway_addr, "primary:claude-partial")
        .await
        .expect("primary health entry");
    assert_eq!(
        primary.get("state").and_then(Value::as_str),
        Some("cooling"),
        "a truncated stream must count as a backend failure: {primary}"
    );

    // The next request skips the tripped backend entirely.
    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&streaming_request("team-claude"))
        .send()
        .await
        .expect("send second streaming request");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.text().await.expect("read stream body");
    assert!(body.contains("complete"), "backup should serve: {body}");
    assert_eq!(
        hits.lock()
            .expect("lock hits")
            .iter()
            .filter(|model| *model == "claude-partial")
            .count(),
        1,
        "cooling primary must not be retried"
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn converted_stream_without_terminal_event_emits_error_frame_and_fails() {
    let (upstream_addr, upstream_handle, _hits) = spawn_terminal_state_upstream().await;
    let config = terminal_failover_config(
        upstream_addr,
        "claude-partial",
        Some(cc_gw_core::config::FailoverPolicyConfig {
            consecutive_failures: Some(1),
            cooldown_seconds: Some(60),
            failure_window_seconds: Some(600),
            trigger_status_codes: None,
        }),
    );
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "terminal-partial-converted").await;
    let client = reqwest::Client::new();
    let api_key = create_gateway_api_key(&client, gateway_addr).await;

    let response = client
        .post(format!("http://{gateway_addr}/openai/v1/chat/completions"))
        .header("authorization", format!("Bearer {api_key}"))
        .json(&json!({
            "model": "team-claude",
            "stream": true,
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .expect("send converted streaming request");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.text().await.expect("read converted stream body");
    assert!(
        body.contains("upstream stream ended without terminal event"),
        "client must receive an explicit error frame: {body}"
    );
    assert!(
        !body.contains("[DONE]"),
        "a truncated stream must not synthesize a happy OpenAI finish: {body}"
    );

    sleep(Duration::from_millis(250)).await;
    let log = latest_log_item(&client, gateway_addr).await;
    assert_eq!(log.get("status_code").and_then(Value::as_i64), Some(502));
    assert_eq!(
        log.get("error_source").and_then(Value::as_str),
        Some("upstream")
    );

    let primary = backend_health_entry(&client, gateway_addr, "primary:claude-partial")
        .await
        .expect("primary health entry");
    assert_eq!(
        primary.get("state").and_then(Value::as_str),
        Some("cooling")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn non_stream_via_stream_without_terminal_event_returns_502() {
    let (upstream_addr, upstream_handle, _hits) = spawn_terminal_state_upstream().await;
    let base_url = format!("http://{upstream_addr}");
    let mut config = GatewayConfig::default();
    let mut provider = anthropic_backend_config("partial", "claude-partial", base_url);
    provider.models[0].non_stream_via_stream = Some(true);
    config.providers = vec![provider];
    config.defaults.completion = Some("claude-partial".to_string());
    if let Some(openai_routing) = config.endpoint_routing.get_mut("openai") {
        openai_routing.defaults.completion = Some("claude-partial".to_string());
    }
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "terminal-partial-materialized").await;
    let client = reqwest::Client::new();
    let api_key = create_gateway_api_key(&client, gateway_addr).await;

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&json!({
            "model": "claude-partial",
            "max_tokens": 64,
            "messages": [{ "role": "user", "content": [{ "type": "text", "text": "hello" }] }]
        }))
        .send()
        .await
        .expect("send materialized request");
    assert_eq!(
        response.status(),
        StatusCode::BAD_GATEWAY,
        "a truncated upstream stream must not materialize into a partial 200"
    );
    let body: Value = response
        .json()
        .await
        .expect("decode materialized error body");
    assert_eq!(
        body.pointer("/error/message").and_then(Value::as_str),
        Some("upstream stream ended without terminal event")
    );

    sleep(Duration::from_millis(250)).await;
    let log = latest_log_item(&client, gateway_addr).await;
    assert_eq!(log.get("status_code").and_then(Value::as_i64), Some(502));
    assert_eq!(
        log.get("error_source").and_then(Value::as_str),
        Some("upstream"),
        "a truncated upstream stream is an upstream failure, not a gateway one"
    );
    assert!(
        log.get("error")
            .and_then(Value::as_str)
            .is_some_and(|error| error.contains("without terminal event"))
    );

    let backend = backend_health_entry(&client, gateway_addr, "partial:claude-partial")
        .await
        .expect("partial health entry");
    assert_eq!(
        backend.get("consecutiveFailures").and_then(Value::as_u64),
        Some(1)
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn sse_error_event_marks_backend_failed_and_next_request_skips_it() {
    let (upstream_addr, upstream_handle, hits) = spawn_terminal_state_upstream().await;
    let config = terminal_failover_config(
        upstream_addr,
        "claude-error",
        Some(cc_gw_core::config::FailoverPolicyConfig {
            consecutive_failures: Some(1),
            cooldown_seconds: Some(60),
            failure_window_seconds: Some(600),
            trigger_status_codes: None,
        }),
    );
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "terminal-sse-error").await;
    let client = reqwest::Client::new();
    let api_key = create_gateway_api_key(&client, gateway_addr).await;

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&streaming_request("team-claude"))
        .send()
        .await
        .expect("send streaming request");
    assert_eq!(response.status(), StatusCode::OK);
    let (body, _aborted) = drain_stream(response).await;
    assert!(
        body.contains("overloaded_error"),
        "passthrough keeps upstream error bytes: {body}"
    );

    sleep(Duration::from_millis(250)).await;
    let log = latest_log_item(&client, gateway_addr).await;
    assert_eq!(log.get("status_code").and_then(Value::as_i64), Some(502));
    let primary = backend_health_entry(&client, gateway_addr, "primary:claude-error")
        .await
        .expect("primary health entry");
    assert_eq!(
        primary.get("state").and_then(Value::as_str),
        Some("cooling")
    );

    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&streaming_request("team-claude"))
        .send()
        .await
        .expect("send second streaming request");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.text().await.expect("read stream body");
    assert!(body.contains("complete"), "backup should serve: {body}");
    assert_eq!(
        hits.lock()
            .expect("lock hits")
            .iter()
            .filter(|model| *model == "claude-error")
            .count(),
        1
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn valid_terminal_stream_records_success_and_clears_cooldown() {
    let (upstream_addr, upstream_handle, hits) = spawn_terminal_state_upstream().await;
    let config = terminal_failover_config(
        upstream_addr,
        "claude-recovering",
        Some(cc_gw_core::config::FailoverPolicyConfig {
            consecutive_failures: Some(1),
            cooldown_seconds: Some(1),
            failure_window_seconds: Some(600),
            trigger_status_codes: None,
        }),
    );
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "terminal-success-clears").await;
    let client = reqwest::Client::new();
    let api_key = create_gateway_api_key(&client, gateway_addr).await;

    // First request: the primary 500s, tripping the cooldown; the backup
    // answers without streaming.
    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&json!({
            "model": "team-claude",
            "max_tokens": 64,
            "messages": [{ "role": "user", "content": [{ "type": "text", "text": "hello" }] }]
        }))
        .send()
        .await
        .expect("send first request");
    assert_eq!(response.status(), StatusCode::OK);
    let primary = backend_health_entry(&client, gateway_addr, "primary:claude-recovering")
        .await
        .expect("primary health entry");
    assert_eq!(
        primary.get("state").and_then(Value::as_str),
        Some("cooling")
    );

    // Cooldown expires; the primary is probed and answers a complete stream.
    sleep(Duration::from_millis(1100)).await;
    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&streaming_request("team-claude"))
        .send()
        .await
        .expect("send recovery request");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.text().await.expect("read recovery stream");
    assert!(body.contains("complete"), "primary should serve: {body}");

    sleep(Duration::from_millis(250)).await;
    let primary = backend_health_entry(&client, gateway_addr, "primary:claude-recovering")
        .await
        .expect("primary health entry");
    assert_eq!(
        primary.get("state").and_then(Value::as_str),
        Some("healthy"),
        "a natural terminal event must clear the failure/cooldown: {primary}"
    );
    assert_eq!(
        primary.get("consecutiveFailures").and_then(Value::as_u64),
        Some(0)
    );

    // Recovery is real: the primary keeps serving.
    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&streaming_request("team-claude"))
        .send()
        .await
        .expect("send post-recovery request");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        hits.lock()
            .expect("lock hits")
            .iter()
            .filter(|model| *model == "claude-recovering")
            .count(),
        3
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}

#[tokio::test]
async fn non_trigger_400_does_not_clear_existing_backend_failure() {
    let (upstream_addr, upstream_handle, _hits) = spawn_terminal_state_upstream().await;
    let config = terminal_failover_config(
        upstream_addr,
        "claude-flaky",
        Some(cc_gw_core::config::FailoverPolicyConfig {
            consecutive_failures: Some(2),
            cooldown_seconds: Some(60),
            failure_window_seconds: Some(600),
            trigger_status_codes: None,
        }),
    );
    let (home_dir, gateway_addr, gateway_handle) =
        spawn_test_gateway(config, "terminal-400-neutral").await;
    let client = reqwest::Client::new();
    let api_key = create_gateway_api_key(&client, gateway_addr).await;

    let request_body = json!({
        "model": "team-claude",
        "max_tokens": 64,
        "messages": [{ "role": "user", "content": [{ "type": "text", "text": "hello" }] }]
    });

    // First hit fails with 500 -> one recorded failure (below the threshold).
    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&request_body)
        .send()
        .await
        .expect("send failing request");
    assert_eq!(response.status(), StatusCode::OK);
    let primary = backend_health_entry(&client, gateway_addr, "primary:claude-flaky")
        .await
        .expect("primary health entry");
    assert_eq!(
        primary.get("consecutiveFailures").and_then(Value::as_u64),
        Some(1)
    );

    // Second hit is a non-trigger 400: neutral, so the previous failure count
    // (and any cooldown) must survive instead of being reset by a handshake.
    let response = client
        .post(format!("http://{gateway_addr}/v1/messages"))
        .header("x-api-key", &api_key)
        .json(&request_body)
        .send()
        .await
        .expect("send 400 request");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let primary = backend_health_entry(&client, gateway_addr, "primary:claude-flaky")
        .await
        .expect("primary health entry");
    assert_eq!(
        primary.get("consecutiveFailures").and_then(Value::as_u64),
        Some(1),
        "a client-side 400 must neither clear nor add a backend failure: {primary}"
    );
    assert_eq!(
        primary.get("state").and_then(Value::as_str),
        Some("degraded")
    );

    gateway_handle.abort();
    upstream_handle.abort();
    let _ = stdfs::remove_dir_all(home_dir);
}
