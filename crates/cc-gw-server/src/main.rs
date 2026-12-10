use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::{
    Arc, Mutex, RwLock,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use anyhow::{Context, Result, anyhow};
use async_stream::stream;
use axum::{
    Json, Router,
    body::{Body, Bytes, to_bytes},
    extract::{ConnectInfo, Path as AxumPath, Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
};
use axum_server::tls_rustls::RustlsConfig;
use cc_gw_core::{
    api_keys::{
        ApiKeyError, AuthFailureCode, create_api_key, decrypt_log_api_key_value, delete_api_key,
        encrypt_secret, get_api_key_overview_metrics, get_api_key_usage_metrics, list_api_keys,
        mask_revealed_key, normalize_allowed_endpoints, resolve_api_key, reveal_api_key,
        update_api_key_settings,
    },
    balance::{BalanceSnapshot, fetch_balance},
    config::{
        CustomEndpointConfig, DEFAULT_BODY_LIMIT, EndpointPathConfig, EndpointRoutingConfig,
        GatewayConfig, GatewayPaths, ProviderConfig, RoutingPreset, load_or_init_config,
        save_config,
    },
    convert::{
        OpenAiResponsesRequestOptions, OpenAiTargetPolicy, ReasoningSignatureContext,
        anthropic_error_to_openai, anthropic_request_to_openai_chat,
        anthropic_request_to_openai_response_with_options, anthropic_response_to_openai_chat,
        anthropic_response_to_openai_response, normalize_openai_request_for_target,
        openai_chat_request_to_anthropic, openai_chat_response_to_anthropic,
        openai_error_to_anthropic, openai_responses_request_to_anthropic,
        openai_responses_response_to_anthropic_with_context,
    },
    events::{RecordEventInput, get_event_stats, list_events, record_event},
    export::{
        DEFAULT_EXPORT_TOTAL_PAYLOAD_BYTES, DEFAULT_LOG_EXPORT_TIMEOUT_SECONDS, ExportOptions,
        discard_abandoned_export, export_logs_to_zip,
    },
    health::{BackendHealthRegistry, FailoverPolicy},
    models::{build_models_response, build_models_response_for_endpoint},
    observability::{
        LogPayloadUpdate, LogQuery, RequestLogFinalizeBundle, RequestLogInput, RequestLogUpdate,
        RuntimeMetricsSampler, UsageDimension, UsageSort, UsageStats, cleanup_logs_before,
        clear_all_logs, compact_database, finalize_request_log, finalize_request_log_bundle,
        finalize_stale_request_logs, get_daily_metrics, get_database_info,
        get_dimension_usage_metrics, get_dimension_usage_page, get_log_detail,
        get_metrics_overview, get_metrics_window, get_model_usage_metrics,
        get_model_usage_page, get_recent_client_activity, get_recent_client_kind_metrics,
        get_recent_throughput_metrics, get_recent_token_throughput_totals, has_any_request_log,
        insert_request_log, mask_log_record_api_key, query_logs, upsert_request_payload,
    },
    provider::{
        ProviderModelsError, ProviderProtocol, ProxyRequest, fetch_provider_models,
        forward_request, prepare_proxy_payload, provider_prefers_anthropic_protocol,
        provider_prefers_openai_responses_protocol,
    },
    ratelimit::{AcquireOutcome, DEFAULT_RPM_MAX_WAIT_SECONDS, ProviderRateLimiter},
    routing::{GatewayEndpoint, resolve_route_plan},
    storage::initialize_database,
    stream::{
        CrossProtocolStreamTransformer, SseStreamObserver, Utf8StreamDecoder,
        materialize_stream_response, observe_buffered_stream_usage,
        usage_stats_option_from_payload,
    },
    ui::resolve_web_dist,
};
use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use tokio::{fs, net::TcpListener, task::JoinSet};
use tracing::{info, warn};

mod admin_routes;
mod auth;
mod auth_routes;
mod blocking;
mod dashboard_routes;
mod proxy_routes;
mod ui_routes;
mod web_middleware;

/// Concurrent password verifications allowed. Scrypt with N=2^14 is CPU-heavy;
/// two permits keep a login flood from monopolizing every worker while still
/// allowing a few legitimate concurrent sign-ins.
const LOGIN_VERIFY_CONCURRENCY: usize = 2;

#[derive(Clone)]
struct ConfigState {
    config: GatewayConfig,
    /// Monotonic revision bumped on every successful config write. It is
    /// process-local (not persisted) and is the CAS token exposed to clients.
    revision: u64,
}

#[derive(Clone)]
struct AppState {
    config: Arc<RwLock<ConfigState>>,
    /// Serializes config writers so read-current → validate → persist →
    /// publish is one critical section. A plain std mutex is enough: no
    /// `.await` is held across the guard.
    config_write_lock: Arc<Mutex<()>>,
    paths: Arc<GatewayPaths>,
    /// HMAC key authenticating `ccgw-r2.` reasoning-state envelopes. Loaded
    /// from `~/.cc-gw/reasoning.key` (or ephemeral if that fails).
    reasoning_signature_key: Arc<[u8; 32]>,
    ui_root: Option<Arc<PathBuf>>,
    openai_compatibility_modes: Arc<Mutex<HashMap<String, OpenAiCompatibilityMode>>>,
    active_requests: Arc<AtomicU64>,
    active_client_addresses: Arc<Mutex<HashMap<String, u64>>>,
    active_client_sessions: Arc<Mutex<HashMap<String, u64>>>,
    active_requests_by_endpoint: Arc<Mutex<HashMap<String, u64>>>,
    active_client_addresses_by_endpoint: Arc<Mutex<HashMap<String, HashMap<String, u64>>>>,
    active_client_sessions_by_endpoint: Arc<Mutex<HashMap<String, HashMap<String, u64>>>>,
    active_requests_by_api_key: Arc<Mutex<HashMap<i64, u64>>>,
    active_requests_by_client_kind: Arc<Mutex<BTreeMap<String, u64>>>,
    active_requests_by_client_kind_by_endpoint: Arc<Mutex<HashMap<String, HashMap<String, u64>>>>,
    /// Latest manual balance refresh per provider id (runtime state only).
    provider_balances: Arc<Mutex<HashMap<String, BalanceSnapshot>>>,
    network_ingress_bytes: Arc<AtomicU64>,
    network_egress_bytes: Arc<AtomicU64>,
    network_ingress_bytes_by_endpoint: Arc<Mutex<HashMap<String, u64>>>,
    network_egress_bytes_by_endpoint: Arc<Mutex<HashMap<String, u64>>>,
    runtime_metrics: Arc<Mutex<RuntimeMetricsSampler>>,
    provider_rate_limiter: Arc<ProviderRateLimiter>,
    backend_health: Arc<BackendHealthRegistry>,
    http_client: reqwest::Client,
    version_check_registry_base_url: String,
    version_check_package_name: String,
    sessions: auth::SessionStore,
    /// Failed-login limiter keyed by client IP; see `auth::LoginAttemptLimiter`.
    login_limiter: auth::LoginAttemptLimiter,
    /// Caps concurrent scrypt verifications so login floods stay off the async
    /// workers without spawning unbounded blocking tasks.
    login_verify_permits: Arc<tokio::sync::Semaphore>,
    event_bus: tokio::sync::broadcast::Sender<cc_gw_core::events::GatewayEvent>,
    /// Self-upgrade wiring: who launched this process, how cc-gw was installed,
    /// and where the upgrade helper writes its progress.
    upgrade: Arc<UpgradeContext>,
    /// Wall-clock start time; a stale `draining` state file must not stop a
    /// freshly started server, so only states newer than this are honored.
    server_started_at_ms: i64,
    /// Random per-process token written into upgrade state. The drain watcher
    /// only honors state addressed to this instance, which is immune to PID
    /// reuse and to wall-clock steps.
    upgrade_instance_token: String,
    /// Set once an upgrade asked us to stop accepting proxy traffic.
    draining: Arc<AtomicBool>,
    /// Serializes "check no upgrade is running → write state → spawn helper" so
    /// two concurrent POSTs cannot both start a helper.
    upgrade_start_lock: Arc<tokio::sync::Mutex<()>>,
    /// Flipped to `true` once in-flight requests have drained (or timed out).
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    /// Shared, capped offload pool for SQLite/Brotli/file work. Axum handlers
    /// and the proxy hot path never touch those APIs directly.
    blocking: blocking::BlockingWork,
    /// Bounded FIFO writer for terminal telemetry that is produced where we
    /// cannot `.await` (finalizer `Drop` paths) or where latency must not be
    /// added (diagnostic payload persistence). Drained on shutdown.
    telemetry: blocking::TelemetryWriter,
    /// Serializes destructive database maintenance (VACUUM / cleanup / clear)
    /// so two admin operations cannot pile up on the blocking pool. A busy
    /// lock answers `409 Conflict` instead of queueing indefinitely.
    maintenance_lock: Arc<tokio::sync::Mutex<()>>,
}

/// Everything the server needs to trigger a self-upgrade. Populated from the
/// environment the CLI passes when it spawns the Rust binary; empty for direct
/// `cargo run` / hand-launched binaries, which fall back to manual upgrades.
#[derive(Clone)]
struct UpgradeContext {
    cli_path: Option<PathBuf>,
    node_bin: Option<PathBuf>,
    service_mode: String,
    install_method: Option<String>,
    install_writable: bool,
    state_path: PathBuf,
    log_dir: PathBuf,
    drain_timeout: std::time::Duration,
    shutdown_grace: std::time::Duration,
}

impl UpgradeContext {
    fn from_env(home_dir: &Path, log_dir: &Path) -> Self {
        let non_empty = |key: &str| {
            std::env::var(key)
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        let duration_from_env = |key: &str, default_ms: u64| {
            std::time::Duration::from_millis(
                non_empty(key)
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(default_ms),
            )
        };
        Self {
            cli_path: non_empty("CC_GW_CLI_PATH").map(PathBuf::from),
            node_bin: non_empty("CC_GW_NODE_BIN").map(PathBuf::from),
            service_mode: non_empty("CC_GW_SERVICE_MODE").unwrap_or_else(|| "unknown".to_string()),
            install_method: non_empty("CC_GW_INSTALL_METHOD"),
            install_writable: non_empty("CC_GW_INSTALL_WRITABLE")
                .map(|value| value != "0")
                .unwrap_or(true),
            state_path: home_dir.join("upgrade-state.json"),
            log_dir: log_dir.to_path_buf(),
            drain_timeout: duration_from_env("CC_GW_UPGRADE_DRAIN_TIMEOUT_MS", 15_000),
            shutdown_grace: duration_from_env("CC_GW_UPGRADE_SHUTDOWN_GRACE_MS", 8_000),
        }
    }

    #[cfg(test)]
    fn disabled(home_dir: &Path, log_dir: &Path) -> Self {
        Self {
            cli_path: None,
            node_bin: None,
            service_mode: "unknown".to_string(),
            install_method: None,
            install_writable: false,
            state_path: home_dir.join("upgrade-state.json"),
            log_dir: log_dir.to_path_buf(),
            drain_timeout: std::time::Duration::from_millis(15_000),
            shutdown_grace: std::time::Duration::from_millis(8_000),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenAiCompatibilityMode {
    Standard,
    StripMetadataAndToolChoice,
    ToolHistoryCompatibility,
    Compatibility,
}

#[derive(Serialize)]
struct StatusResponse {
    port: Option<u16>,
    host: Option<String>,
    providers: usize,
    #[serde(rename = "activeRequests")]
    active_requests: u64,
    #[serde(rename = "activeClientAddresses")]
    active_client_addresses: u64,
    #[serde(rename = "activeClientSessions")]
    active_client_sessions: u64,
    #[serde(rename = "activeByClientKind")]
    active_by_client_kind: BTreeMap<String, u64>,
    #[serde(rename = "uniqueClientAddressesLastHour")]
    unique_client_addresses_last_hour: u64,
    #[serde(rename = "uniqueClientSessionsLastHour")]
    unique_client_sessions_last_hour: u64,
    #[serde(rename = "requestsPerMinute")]
    requests_per_minute: u64,
    #[serde(rename = "outputTokensPerMinute")]
    output_tokens_per_minute: u64,
    #[serde(rename = "runtime")]
    runtime: &'static str,
    #[serde(rename = "backendVersion")]
    backend_version: &'static str,
    #[serde(rename = "platform")]
    platform: String,
    #[serde(rename = "cpuUsagePercent")]
    cpu_usage_percent: Option<f64>,
    #[serde(rename = "networkIngressBytesPerSecond")]
    network_ingress_bytes_per_second: Option<f64>,
    #[serde(rename = "networkEgressBytesPerSecond")]
    network_egress_bytes_per_second: Option<f64>,
    pid: u32,
}

#[derive(Serialize)]
struct ConfigInfoResponse {
    config: ConfigWebResponse,
    path: String,
    revision: u64,
}

#[derive(Debug, Deserialize)]
struct CreateApiKeyBody {
    name: Option<String>,
    description: Option<String>,
    #[serde(rename = "allowedEndpoints")]
    allowed_endpoints: Option<Vec<String>>,
    #[serde(rename = "maxConcurrency")]
    max_concurrency: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct UpdateWebAuthBody {
    enabled: bool,
    username: Option<String>,
    password: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CustomEndpointBody {
    id: Option<String>,
    label: Option<String>,
    deletable: Option<bool>,
    paths: Option<Vec<EndpointPathConfig>>,
    path: Option<String>,
    protocol: Option<String>,
    enabled: Option<bool>,
    routing: Option<EndpointRoutingConfig>,
}

#[derive(Debug, Deserialize)]
struct PresetNameBody {
    name: Option<String>,
}

/// Apply-preset response. Typed (not `json!`) so `config` serializes through
/// GatewayConfig's own serde impl: `json!` funnels the value through
/// `serde_json::Map` (BTreeMap), which alphabetizes every nested object key.
/// The web console keeps server responses as its local config draft baseline
/// and compares them with `JSON.stringify` — a key-order flip reads as a
/// phantom unsaved-draft diff there.
#[derive(Debug, Serialize)]
struct ApplyPresetResponse {
    success: bool,
    config: ConfigWebResponse,
}

#[derive(Debug, Deserialize)]
struct ProviderTestBody {
    headers: Option<HashMap<String, String>>,
    query: Option<String>,
    /// Unsaved provider draft from the console: when present, the test probes
    /// this config directly instead of looking up the saved provider by id.
    provider: Option<ProviderConfig>,
}

#[derive(Debug, Deserialize)]
struct ProviderModelsProbeBody {
    /// Unsaved provider draft; takes precedence over the path id lookup.
    provider: Option<ProviderConfig>,
}

#[derive(Debug, Deserialize, Default)]
struct StatusQuery {
    endpoint: Option<String>,
}

#[derive(Clone)]
struct StreamingLogContext {
    db_path: PathBuf,
    log_id: i64,
    endpoint_id: String,
    api_key_id: i64,
    /// Monotonic request start. TTFT/TPOT and stream latency deliberately use
    /// `Instant` instead of wall-clock deltas so an NTP step (or a
    /// suspend/resume) mid-stream cannot produce negative or wildly inflated
    /// timings.
    started_instant: std::time::Instant,
    store_response_payload: bool,
    /// Backend that actually served the request; rewritten into the log row
    /// at finalize time when failover picked a later aggregate candidate.
    backend_provider: Option<String>,
    backend_model: Option<String>,
    /// Serialized failover attempt chain for aggregate models (None for
    /// single-candidate requests); folded into `error_detail` on failures.
    failover_attempts: Option<Value>,
    /// Offload pool for the terminal SQLite write. Streaming finalization runs
    /// it on a blocking worker instead of the Tokio thread that polls the
    /// stream.
    blocking: blocking::BlockingWork,
    /// Queue used when a finalizer is dropped before `.finish().await` runs
    /// (client disconnect). The bundle and response payload are enqueued in
    /// that order, preserving insert → finalize → payload ordering.
    telemetry: blocking::TelemetryWriter,
}

fn join_non_empty_texts(texts: Vec<String>) -> Option<String> {
    let joined = texts
        .into_iter()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join("\n");

    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

fn extract_openai_responses_sample(payload: &Value) -> Option<String> {
    if let Some(output_text) = payload
        .get("output_text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return Some(output_text.to_string());
    }

    let output = payload.get("output").and_then(Value::as_array)?;
    let mut texts = Vec::new();
    for item in output {
        if let Some(text) = item.get("text").and_then(Value::as_str) {
            texts.push(text.to_string());
        }

        if let Some(content) = item.get("content").and_then(Value::as_array) {
            for part in content {
                if let Some(text) = part.as_str() {
                    texts.push(text.to_string());
                } else if let Some(text) = part.get("text").and_then(Value::as_str) {
                    texts.push(text.to_string());
                }
            }
        }
    }

    join_non_empty_texts(texts)
}

fn extract_provider_test_sample(protocol: ProviderProtocol, payload: &Value) -> Option<String> {
    let sample = match protocol {
        ProviderProtocol::AnthropicMessages => payload
            .get("content")
            .and_then(Value::as_array)
            .map(|blocks| {
                blocks
                    .iter()
                    .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                    .filter_map(|block| block.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n")
            }),
        ProviderProtocol::OpenAiResponses => extract_openai_responses_sample(payload),
        ProviderProtocol::Gemini => payload
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|candidates| candidates.first())
            .map(|candidate| {
                candidate
                    .get("content")
                    .and_then(|content| content.get("parts"))
                    .and_then(Value::as_array)
                    .map(|parts| {
                        parts
                            .iter()
                            .filter_map(|part| part.get("text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default()
            }),
        ProviderProtocol::OpenAiChatCompletions => payload
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .and_then(|choice| {
                if let Some(content) = choice
                    .get("message")
                    .and_then(|message| message.get("content"))
                {
                    if let Some(text) = content.as_str() {
                        return Some(text.to_string());
                    }
                    if let Some(parts) = content.as_array() {
                        let joined = parts
                            .iter()
                            .filter_map(|part| {
                                if let Some(text) = part.as_str() {
                                    return Some(text.to_string());
                                }
                                part.get("text")
                                    .and_then(Value::as_str)
                                    .map(ToString::to_string)
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        if !joined.trim().is_empty() {
                            return Some(joined);
                        }
                    }
                }
                choice
                    .get("text")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
            }),
    };

    sample
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            std::env::var("RUST_LOG").unwrap_or_else(|_| "cc_gw_server=info,axum=info".to_string()),
        )
        .init();

    let port_override = std::env::var("PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok());

    let (paths, config) = load_or_init_config(port_override)?;
    initialize_database(&paths.db_path)?;
    let stale_finalized = finalize_stale_request_logs(&paths.db_path)?;
    if stale_finalized > 0 {
        info!(
            "finalized {} request logs left in progress by a previous run",
            stale_finalized
        );
    }

    let ui_root = resolve_web_dist().map(Arc::new);
    if let Some(path) = ui_root.as_ref() {
        info!("serving web ui from {}", path.display());
    } else {
        warn!("web ui dist not found; /ui will return 404 until frontend is built");
    }

    let upgrade = UpgradeContext::from_env(&paths.home_dir, &paths.log_dir);
    let server_started_at_ms = chrono::Utc::now().timestamp_millis();
    let (shutdown_tx, _) = tokio::sync::watch::channel(false);

    let reasoning_signature_key =
        match cc_gw_core::reasoning_key::load_or_init_reasoning_key(&paths.home_dir) {
            Ok(key) => Arc::new(key),
            Err(error) => {
                // An ephemeral key is safe: envelopes signed by the previous
                // process simply fail authentication and reasoning state falls
                // back to text/tool history. Never fail startup over this.
                warn!(
                    "failed to load or create reasoning signature key: {error}; \
                     using an ephemeral key for this process"
                );
                let mut key = [0_u8; 32];
                {
                    use rand::RngCore;
                    rand::rng().fill_bytes(&mut key);
                }
                Arc::new(key)
            }
        };

    let blocking_work = blocking::BlockingWork::new();
    let state = AppState {
        config: Arc::new(RwLock::new(ConfigState {
            config: config.clone(),
            revision: 1,
        })),
        config_write_lock: Arc::new(Mutex::new(())),
        paths: Arc::new(paths),
        reasoning_signature_key,
        ui_root,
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
        http_client: reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(30))
            .build()
            .context("failed to build reqwest client")?,
        version_check_registry_base_url: std::env::var("CC_GW_VERSION_CHECK_REGISTRY_BASE_URL")
            .unwrap_or_else(|_| "https://registry.npmjs.org".to_string()),
        version_check_package_name: std::env::var("CC_GW_VERSION_CHECK_PACKAGE_NAME")
            .unwrap_or_else(|_| "@chenpu17/cc-gw".to_string()),
        sessions: auth::SessionStore::default(),
        login_limiter: auth::LoginAttemptLimiter::new(),
        login_verify_permits: Arc::new(tokio::sync::Semaphore::new(LOGIN_VERIFY_CONCURRENCY)),
        event_bus: tokio::sync::broadcast::channel(256).0,
        upgrade: Arc::new(upgrade),
        server_started_at_ms,
        upgrade_instance_token: generate_upgrade_instance_token(),
        draining: Arc::new(AtomicBool::new(false)),
        upgrade_start_lock: Arc::new(tokio::sync::Mutex::new(())),
        shutdown_tx,
        telemetry: blocking::TelemetryWriter::new(blocking_work.clone()),
        blocking: blocking_work,
        maintenance_lock: Arc::new(tokio::sync::Mutex::new(())),
    };

    emit_insecure_deployment_warnings(&state, &config);

    spawn_upgrade_drain_watcher(state.clone());

    let app = build_router(state.clone());
    let mut tasks = JoinSet::new();

    if let Some(http) = config.effective_http() {
        let addr = socket_addr(http.host.as_deref(), http.port)?;
        let app = app.clone();
        let mut shutdown_rx = state.shutdown_tx.subscribe();
        tasks.spawn(async move {
            info!("http listening on http://{}", addr);
            let listener = TcpListener::bind(addr).await?;
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.wait_for(|value| *value).await;
            })
            .await?;
            Result::<()>::Ok(())
        });
    }

    if let Some(https) = config.effective_https() {
        let addr = socket_addr(https.host.as_deref(), https.port)?;
        let app = app.clone();
        let handle = axum_server::Handle::new();
        let mut shutdown_rx = state.shutdown_tx.subscribe();
        let handle_for_shutdown = handle.clone();
        tasks.spawn(async move {
            info!("https listening on https://{}", addr);
            let tls = RustlsConfig::from_pem_file(&https.cert_path, &https.key_path).await?;
            tokio::spawn(async move {
                let _ = shutdown_rx.wait_for(|value| *value).await;
                handle_for_shutdown.graceful_shutdown(Some(std::time::Duration::from_secs(2)));
            });
            axum_server::bind_rustls(addr, tls)
                .handle(handle)
                .serve(app.into_make_service_with_connect_info::<SocketAddr>())
                .await
                .map_err(|error| anyhow!(error))?;
            Result::<()>::Ok(())
        });
    }

    if tasks.is_empty() {
        return Err(anyhow!("没有可用的监听端口配置"));
    }

    while let Some(result) = tasks.join_next().await {
        result??;
    }

    // The listeners only finish once shutdown was requested. Drain any
    // terminal telemetry queued by dropped/cancelled requests before this
    // process disappears; never let it block exit indefinitely.
    if let Err(error) = state.telemetry.flush().await {
        warn!(error = %error, "failed to drain telemetry queue on shutdown");
    }

    Ok(())
}

fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(ui_routes::root_entry))
        .route("/health", get(ui_routes::health))
        .route("/robots.txt", get(ui_routes::robots_txt))
        .route("/sitemap.xml", get(ui_routes::sitemap_xml))
        .route("/site.webmanifest", get(ui_routes::manifest))
        .route("/auth/session", get(auth_routes::auth_session))
        .route("/auth/login", post(auth_routes::auth_login))
        .route("/auth/logout", post(auth_routes::auth_logout))
        .route("/api/status", get(admin_routes::api_status))
        .route(
            "/api/config",
            get(admin_routes::api_config).put(admin_routes::api_config_update),
        )
        .route("/api/config/info", get(admin_routes::api_config_info))
        .route(
            "/api/auth/web",
            get(auth_routes::api_auth_web).post(auth_routes::api_auth_web_update),
        )
        .route("/api/providers", get(admin_routes::api_providers))
        .route(
            "/api/providers/{id}/test",
            post(admin_routes::api_provider_test),
        )
        .route(
            "/api/providers/{id}/models/probe",
            post(admin_routes::api_provider_models_probe),
        )
        .route(
            "/api/providers/{id}/balance/refresh",
            post(admin_routes::api_provider_balance_refresh),
        )
        .route(
            "/api/providers/balances",
            get(admin_routes::api_provider_balances),
        )
        .route(
            "/api/provider-presets",
            get(admin_routes::api_provider_presets),
        )
        .route(
            "/api/providers/backends/health",
            get(admin_routes::api_backends_health),
        )
        .route(
            "/api/custom-endpoints",
            get(admin_routes::api_custom_endpoints).post(admin_routes::api_custom_endpoints_create),
        )
        .route(
            "/api/custom-endpoints/{id}",
            axum::routing::put(admin_routes::api_custom_endpoints_update)
                .delete(admin_routes::api_custom_endpoints_delete),
        )
        .route(
            "/api/routing-presets/{endpoint}",
            post(admin_routes::api_routing_presets_create),
        )
        .route(
            "/api/routing-presets/{endpoint}/apply",
            post(admin_routes::api_routing_presets_apply),
        )
        .route(
            "/api/routing-presets/{endpoint}/{name}",
            axum::routing::delete(admin_routes::api_routing_presets_delete),
        )
        .route(
            "/api/routing/simulate",
            post(admin_routes::api_routing_simulate),
        )
        .route("/api/events", get(admin_routes::api_events))
        .route("/api/events/stats", get(admin_routes::api_events_stats))
        .route(
            "/api/events/stream",
            get(dashboard_routes::api_events_stream),
        )
        .route(
            "/api/dashboard/summary",
            get(dashboard_routes::api_dashboard_summary),
        )
        .route(
            "/api/keys",
            get(admin_routes::api_keys_list).post(admin_routes::api_keys_create),
        )
        .route(
            "/api/keys/{id}",
            patch(admin_routes::api_keys_patch).delete(admin_routes::api_keys_delete),
        )
        .route("/api/keys/{id}/reveal", get(admin_routes::api_keys_reveal))
        .route("/api/logs", get(admin_routes::api_logs))
        .route("/api/sessions", get(admin_routes::api_sessions))
        .route("/api/logs/export", post(admin_routes::api_logs_export))
        .route("/api/logs/cleanup", post(admin_routes::api_logs_cleanup))
        .route("/api/logs/clear", post(admin_routes::api_logs_clear))
        .route("/api/logs/{id}", get(admin_routes::api_log_detail))
        .route("/api/db/info", get(admin_routes::api_db_info))
        .route("/api/db/compact", post(admin_routes::api_db_compact))
        .route("/api/version/check", get(admin_routes::api_version_check))
        .route(
            "/api/version/upgrade",
            post(admin_routes::api_version_upgrade),
        )
        .route(
            "/api/version/upgrade/status",
            get(admin_routes::api_version_upgrade_status),
        )
        .route("/api/stats/overview", get(admin_routes::api_stats_overview))
        .route("/api/stats/daily", get(admin_routes::api_stats_daily))
        .route("/api/stats/model", get(admin_routes::api_stats_model))
        .route(
            "/api/stats/providers",
            get(admin_routes::api_stats_providers),
        )
        .route(
            "/api/stats/endpoints",
            get(admin_routes::api_stats_endpoints),
        )
        .route("/api/stats/clients", get(admin_routes::api_stats_clients))
        .route(
            "/api/stats/api-keys/overview",
            get(admin_routes::api_stats_api_keys_overview),
        )
        .route(
            "/api/stats/api-keys/usage",
            get(admin_routes::api_stats_api_keys_usage),
        )
        .route("/api/billing/prices", get(admin_routes::api_billing_prices))
        .route(
            "/anthropic/api/event_logging/batch",
            post(ui_routes::anthropic_event_logging_batch),
        )
        .route("/v1/messages", post(proxy_routes::anthropic_messages))
        .route(
            "/anthropic/v1/messages",
            post(proxy_routes::anthropic_messages),
        )
        .route(
            "/anthropic/v1/v1/messages",
            post(proxy_routes::anthropic_messages),
        )
        .route(
            "/v1/messages/count_tokens",
            post(proxy_routes::anthropic_count_tokens),
        )
        .route(
            "/anthropic/v1/messages/count_tokens",
            post(proxy_routes::anthropic_count_tokens),
        )
        .route(
            "/anthropic/v1/v1/messages/count_tokens",
            post(proxy_routes::anthropic_count_tokens),
        )
        .route("/openai/v1/models", get(proxy_routes::openai_models))
        .route("/openai/models", get(proxy_routes::openai_models))
        .route("/v1/models", get(proxy_routes::openai_models))
        .route(
            "/openai/v1/chat/completions",
            post(proxy_routes::openai_chat_completions),
        )
        .route(
            "/openai/chat/completions",
            post(proxy_routes::openai_chat_completions),
        )
        .route(
            "/v1/chat/completions",
            post(proxy_routes::openai_chat_completions),
        )
        .route("/openai/v1/responses", post(proxy_routes::openai_responses))
        .route("/openai/responses", post(proxy_routes::openai_responses))
        .route("/v1/responses", post(proxy_routes::openai_responses))
        .route(
            "/v1beta/{*path}",
            get(proxy_routes::gemini_dispatch).post(proxy_routes::gemini_dispatch),
        )
        .route(
            "/gemini/v1beta/{*path}",
            get(proxy_routes::gemini_dispatch).post(proxy_routes::gemini_dispatch),
        )
        .route("/ui", get(ui_routes::ui_redirect))
        .route("/ui/", get(ui_routes::ui_index))
        .route("/favicon.ico", get(ui_routes::favicon))
        .route("/{filename}", get(ui_routes::root_public_file))
        .route("/ui/{*path}", get(ui_routes::ui_path))
        .route("/assets/{*path}", get(ui_routes::asset_path))
        .fallback(dynamic_fallback)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            web_middleware::web_auth_middleware,
        ))
        .with_state(state)
}

fn socket_addr(host: Option<&str>, port: u16) -> Result<SocketAddr> {
    let host = host.unwrap_or("127.0.0.1");
    format!("{host}:{port}")
        .parse::<SocketAddr>()
        .with_context(|| format!("无效监听地址: {host}:{port}"))
}

fn config_snapshot(state: &AppState) -> GatewayConfig {
    state
        .config
        .read()
        .expect("config lock poisoned")
        .config
        .clone()
}

/// Reads the config and its revision under one guard so callers never pair a
/// config snapshot with a revision that belongs to a different write.
fn config_snapshot_with_revision(state: &AppState) -> (GatewayConfig, u64) {
    let guard = state.config.read().expect("config lock poisoned");
    (guard.config.clone(), guard.revision)
}

/// Web-safe config plus the revision token. `flatten` keeps the existing
/// top-level camelCase contract (and modelRoutes key order) while adding the
/// additive `revision` field existing clients ignore.
#[derive(Debug, Serialize)]
struct ConfigWebResponse {
    #[serde(flatten)]
    config: GatewayConfig,
    revision: u64,
}

impl ConfigWebResponse {
    fn new(config: GatewayConfig, revision: u64) -> Self {
        Self {
            config: config.sanitize_for_web(),
            revision,
        }
    }
}

/// A config write either applied (new revision) or was rejected because the
/// caller's expected revision no longer matches.
enum ConfigWriteError {
    Conflict { current_revision: u64 },
    Other(anyhow::Error),
}

impl ConfigWriteError {
    fn into_response(self) -> Response {
        match self {
            ConfigWriteError::Conflict { current_revision } => (
                StatusCode::CONFLICT,
                [(header::ETAG, format!("\"{current_revision}\""))],
                Json(json!({
                    "error": "配置已被其他会话修改，请刷新后重试",
                    "revision": current_revision,
                })),
            )
                .into_response(),
            ConfigWriteError::Other(error) => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": error.to_string() })),
            )
                .into_response(),
        }
    }
}

/// Single transaction entry for config writes: takes the write gate, checks
/// the caller's revision against the live one, applies `mutate`, validates,
/// persists atomically, and only then publishes the new in-memory snapshot.
fn write_config<F>(
    state: &AppState,
    expected_revision: Option<u64>,
    mutate: F,
) -> Result<u64, ConfigWriteError>
where
    F: FnOnce(&GatewayConfig) -> Result<GatewayConfig>,
{
    let _gate = state
        .config_write_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let (current, revision) = {
        let guard = state.config.read().expect("config lock poisoned");
        (guard.config.clone(), guard.revision)
    };

    if let Some(expected) = expected_revision {
        if expected != revision {
            return Err(ConfigWriteError::Conflict {
                current_revision: revision,
            });
        }
    }

    let mut next = mutate(&current).map_err(ConfigWriteError::Other)?;
    // Every write path funnels through here: a browser round-trip can contain
    // redacted secrets (GET /api/config returns sentinels), so merge omitted/
    // blank/sentinel values with the stored config before validating/saving.
    // Mutations derived from `current` are unaffected.
    next.merge_redacted_secrets(&current);
    // Built-in endpoints always exist. A full-config write that omits the
    // Gemini slot keeps the stored routing (draft editors only send what they
    // own); a from-scratch config gets a freshly materialized slot.
    if !next.endpoint_routing.contains_key("gemini") {
        match current.endpoint_routing.get("gemini") {
            Some(existing) => {
                next.endpoint_routing
                    .insert("gemini".to_string(), existing.clone());
            }
            None => next.ensure_builtin_endpoint_routing(),
        }
    }
    next.validate_for_save().map_err(ConfigWriteError::Other)?;
    save_config(&state.paths, &next).map_err(ConfigWriteError::Other)?;

    let new_revision = revision.wrapping_add(1);
    {
        let mut guard = state.config.write().expect("config lock poisoned");
        guard.config = next;
        guard.revision = new_revision;
    }
    Ok(new_revision)
}

/// CAS config write used by the full-config endpoint and by handlers that
/// captured a base revision alongside their snapshot.
fn replace_config_cas(
    state: &AppState,
    config: GatewayConfig,
    expected_revision: Option<u64>,
) -> Result<u64, ConfigWriteError> {
    write_config(state, expected_revision, |_| Ok(config))
}

/// Like `replace_config_cas` but maps a conflict/validation failure directly
/// to the HTTP response handlers return, so internal CRUD endpoints cannot
/// silently overwrite a concurrent change.
fn replace_config_at_revision(
    state: &AppState,
    config: GatewayConfig,
    revision: u64,
) -> Result<(), Response> {
    replace_config_cas(state, config, Some(revision))
        .map(|_| ())
        .map_err(ConfigWriteError::into_response)
}

/// True when `host` binds only to the local machine. Empty/absent means the
/// `127.0.0.1` default.
fn binding_is_loopback(host: Option<&str>) -> bool {
    let Some(host) = host.map(str::trim).filter(|value| !value.is_empty()) else {
        return true;
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let unbracketed = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(host);
    unbracketed
        .parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

/// Security warnings for a deployment exposed beyond the local machine.
///
/// Returns an empty vector for loopback-only listeners and for hardened remote
/// deployments (web auth enabled, wildcard key disabled). We only warn here —
/// startup never refuses an explicit advanced configuration.
fn insecure_deployment_warnings(config: &GatewayConfig, wildcard_key_enabled: bool) -> Vec<String> {
    let mut exposed_listeners = Vec::new();
    if let Some(http) = config.effective_http()
        && !binding_is_loopback(http.host.as_deref())
    {
        exposed_listeners.push(format!(
            "http://{}:{}",
            http.host.as_deref().unwrap_or("0.0.0.0"),
            http.port
        ));
    }
    if let Some(https) = config.effective_https()
        && !binding_is_loopback(https.host.as_deref())
    {
        exposed_listeners.push(format!(
            "https://{}:{}",
            https.host.as_deref().unwrap_or("0.0.0.0"),
            https.port
        ));
    }
    if exposed_listeners.is_empty() {
        return Vec::new();
    }

    let endpoints = exposed_listeners.join(", ");
    let auth_enabled = config
        .web_auth
        .as_ref()
        .map(|auth| auth.enabled)
        .unwrap_or(false);
    let mut warnings = Vec::new();
    if !auth_enabled {
        warnings.push(format!(
            "web console login is disabled while listening on non-loopback address {endpoints}; \
             anyone who can reach this port can change gateway configuration"
        ));
    }
    if wildcard_key_enabled {
        warnings.push(format!(
            "the wildcard API key is enabled while listening on non-loopback address {endpoints}; \
             requests without an API key are accepted"
        ));
    }
    warnings
}

/// Logs (and records as a gateway event) the security warnings for `config`.
fn emit_insecure_deployment_warnings(state: &AppState, config: &GatewayConfig) {
    let wildcard_enabled =
        cc_gw_core::api_keys::wildcard_key_enabled(&state.paths.db_path).unwrap_or(false);
    let warnings = insecure_deployment_warnings(config, wildcard_enabled);
    if warnings.is_empty() {
        return;
    }
    for warning in &warnings {
        warn!("SECURITY: {warning}");
    }
    record_and_broadcast_event(
        state,
        RecordEventInput {
            event_type: "security_insecure_deployment".to_string(),
            level: Some("warn".to_string()),
            source: Some("security".to_string()),
            title: Some("Insecure remote deployment detected".to_string()),
            message: Some(warnings.join("; ")),
            ..RecordEventInput::default()
        },
    );
}

/// Random per-process identifier written into upgrade state so a helper run can
/// be addressed to exactly one gateway instance without relying on PIDs (which
/// can be reused) or wall-clock timestamps (which can step backwards).
fn generate_upgrade_instance_token() -> String {
    use rand::RngCore;

    let mut bytes = [0_u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Decide whether a state-file snapshot asks this process to drain. Kept pure so
/// the phase/timestamp rules (the part that can strand a freshly restarted
/// gateway) are unit-testable.
fn upgrade_state_requests_drain(
    value: &Value,
    server_started_at_ms: i64,
    server_pid: u32,
    instance_token: &str,
) -> bool {
    if value.get("phase").and_then(Value::as_str) != Some("draining") {
        return false;
    }
    // Prefer the instance the run was started for: a concurrently running
    // gateway sharing `CC_GW_HOME` (or a backward clock step) must not stop the
    // wrong process.
    if let Some(addressed_token) = value.get("instanceToken").and_then(Value::as_str) {
        return addressed_token == instance_token;
    }
    if let Some(addressed_pid) = value.get("serverPid").and_then(Value::as_u64) {
        return addressed_pid == u64::from(server_pid);
    }
    let updated_at = value
        .get("updatedAt")
        .and_then(Value::as_i64)
        .unwrap_or_default();
    // Ignore a stale state file left behind by a previous run.
    updated_at >= server_started_at_ms
}

/// The upgrade helper signals "stop now" by writing `phase: "draining"` into
/// the shared state file. A local file is used instead of a signal or an HTTP
/// call so the same mechanism works on Windows (where SIGTERM is a hard kill),
/// with HTTPS-only listeners, and with web auth enabled.
fn spawn_upgrade_drain_watcher(state: AppState) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_millis(500));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            if state.draining.load(Ordering::SeqCst) {
                continue;
            }
            let Ok(raw) = tokio::fs::read_to_string(&state.upgrade.state_path).await else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            if !upgrade_state_requests_drain(
                &value,
                state.server_started_at_ms,
                std::process::id(),
                &state.upgrade_instance_token,
            ) {
                continue;
            }
            if state.draining.swap(true, Ordering::SeqCst) {
                continue;
            }

            let active = state.active_requests.load(Ordering::Relaxed);
            info!("upgrade requested; draining {active} active request(s) before shutdown");
            record_and_broadcast_event(
                &state,
                RecordEventInput {
                    event_type: "upgrade_draining".to_string(),
                    level: Some("info".to_string()),
                    source: Some("upgrade".to_string()),
                    title: Some("Gateway restarting for upgrade".to_string()),
                    message: Some(format!("{active} active request(s) before shutdown")),
                    ..Default::default()
                },
            );

            let state = state.clone();
            tokio::spawn(async move {
                let deadline = tokio::time::Instant::now() + state.upgrade.drain_timeout;
                while state.active_requests.load(Ordering::Relaxed) > 0 {
                    if tokio::time::Instant::now() >= deadline {
                        warn!(
                            "drain timeout reached with {} active request(s); shutting down anyway",
                            state.active_requests.load(Ordering::Relaxed)
                        );
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                // Requests that were cancelled by the drain finalize their
                // logs/metrics through the bounded telemetry queue (Drop
                // paths cannot await). Flush before the grace timer is allowed
                // to force `process::exit`, so terminal usage is not silently
                // lost. `flush` is itself bounded.
                if let Err(error) = state.telemetry.flush().await {
                    warn!(error = %error, "failed to drain telemetry queue before upgrade shutdown");
                }
                let _ = state.shutdown_tx.send(true);
                tokio::time::sleep(state.upgrade.shutdown_grace).await;
                warn!("shutdown grace elapsed; forcing process exit");
                std::process::exit(0);
            });
        }
    });
}

/// Reject new proxy traffic once an upgrade starts draining. The admin UI and
/// `/health` stay reachable so the browser can follow the restart.
fn draining_response() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::RETRY_AFTER, "5")],
        Json(json!({
            "error": {
                "type": "service_unavailable",
                "message": "cc-gw is restarting for an upgrade; retry in a few seconds"
            }
        })),
    )
        .into_response()
}

fn effective_body_limit(config: &GatewayConfig) -> usize {
    usize::try_from(config.body_limit.unwrap_or(DEFAULT_BODY_LIMIT).max(1)).unwrap_or(usize::MAX)
}

async fn read_request_body_with_limit(state: &AppState, body: Body) -> Result<Bytes, Response> {
    let limit = effective_body_limit(&config_snapshot(state));
    to_bytes(body, limit).await.map_err(|error| {
        let message = error.to_string();
        if message.contains("length limit exceeded") {
            (
                StatusCode::PAYLOAD_TOO_LARGE,
                "Failed to buffer the request body: length limit exceeded",
            )
                .into_response()
        } else {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("failed to read request body: {message}") })),
            )
                .into_response()
        }
    })
}

async fn read_json_request_with_size(
    state: &AppState,
    body: Body,
) -> Result<(Value, usize), Response> {
    let body = read_request_body_with_limit(state, body).await?;
    let body_len = body.len();
    let value = serde_json::from_slice(&body).map_err(|error| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("invalid JSON body: {error}") })),
        )
            .into_response()
    })?;
    Ok((value, body_len))
}

fn json_response_with_network(
    state: &AppState,
    endpoint: &str,
    status: StatusCode,
    payload: &Value,
) -> Response {
    let body = serde_json::to_vec(payload)
        .unwrap_or_else(|_| b"{\"error\":\"serialization failed\"}".to_vec());
    record_network_egress(state, endpoint, body.len());
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap_or_else(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to build JSON response",
            )
                .into_response()
        })
}

fn normalize_path(path: &str) -> String {
    let trimmed = path.trim();
    let with_leading_slash = if trimmed.starts_with('/') {
        trimmed.to_string()
    } else {
        format!("/{trimmed}")
    };
    if with_leading_slash == "/" {
        with_leading_slash
    } else {
        with_leading_slash.trim_end_matches('/').to_string()
    }
}

fn validate_endpoint_protocol(protocol: &str) -> bool {
    matches!(
        protocol,
        "anthropic" | "openai-chat" | "openai-responses" | "openai-auto" | "gemini"
    )
}

fn custom_endpoint_effective_paths(endpoint: &CustomEndpointConfig) -> Vec<EndpointPathConfig> {
    if !endpoint.paths.is_empty() {
        endpoint.paths.clone()
    } else if let (Some(path), Some(protocol)) = (&endpoint.path, &endpoint.protocol) {
        vec![EndpointPathConfig {
            path: path.clone(),
            protocol: protocol.clone(),
        }]
    } else {
        Vec::new()
    }
}

fn parse_preset_endpoint(config: &GatewayConfig, endpoint: &str) -> Option<String> {
    if matches!(endpoint, "anthropic" | "openai" | "gemini") {
        return Some(endpoint.to_string());
    }
    config
        .custom_endpoints
        .iter()
        .find(|item| item.id == endpoint)
        .map(|item| item.id.clone())
}

#[derive(Clone)]
enum CustomRouteMatch {
    AnthropicMessages(String),
    AnthropicCountTokens(String),
    OpenAiModels(String, ProviderProtocol),
    OpenAiChat(String),
    OpenAiResponses(String),
    /// Gemini native ingress path remainder after the custom base path and
    /// its `/v1beta` version segment (e.g. `models/gemini-2.5-pro:generateContent`).
    GeminiIngress(String, String),
}

fn match_custom_route(config: &GatewayConfig, path: &str) -> Option<CustomRouteMatch> {
    for endpoint in &config.custom_endpoints {
        if endpoint.enabled == Some(false) {
            continue;
        }
        for item in custom_endpoint_effective_paths(endpoint) {
            let base = normalize_path(&item.path);
            match item.protocol.as_str() {
                "anthropic" => {
                    if path == format!("{base}/v1/messages")
                        || path == format!("{base}/v1/v1/messages")
                    {
                        return Some(CustomRouteMatch::AnthropicMessages(endpoint.id.clone()));
                    }
                    if path == format!("{base}/v1/messages/count_tokens")
                        || path == format!("{base}/v1/v1/messages/count_tokens")
                    {
                        return Some(CustomRouteMatch::AnthropicCountTokens(endpoint.id.clone()));
                    }
                }
                "openai-chat" => {
                    if path == format!("{base}/v1/models") {
                        return Some(CustomRouteMatch::OpenAiModels(
                            endpoint.id.clone(),
                            ProviderProtocol::OpenAiChatCompletions,
                        ));
                    }
                    if path == format!("{base}/v1/chat/completions") {
                        return Some(CustomRouteMatch::OpenAiChat(endpoint.id.clone()));
                    }
                }
                "openai-responses" => {
                    if path == format!("{base}/v1/models") {
                        return Some(CustomRouteMatch::OpenAiModels(
                            endpoint.id.clone(),
                            ProviderProtocol::OpenAiResponses,
                        ));
                    }
                    if path == format!("{base}/v1/responses") {
                        return Some(CustomRouteMatch::OpenAiResponses(endpoint.id.clone()));
                    }
                }
                "openai-auto" => {
                    if path == format!("{base}/v1/models") {
                        return Some(CustomRouteMatch::OpenAiModels(
                            endpoint.id.clone(),
                            ProviderProtocol::OpenAiChatCompletions,
                        ));
                    }
                    if path == format!("{base}/v1/chat/completions") {
                        return Some(CustomRouteMatch::OpenAiChat(endpoint.id.clone()));
                    }
                    if path == format!("{base}/v1/responses") {
                        return Some(CustomRouteMatch::OpenAiResponses(endpoint.id.clone()));
                    }
                }
                "gemini" => {
                    // The dispatcher expects the remainder after `/v1beta/`
                    // (e.g. `models/gemini-2.5-pro:generateContent`), so the
                    // version segment is stripped here alongside the base path.
                    let prefix = format!("{base}/v1beta/");
                    if let Some(rest) = path.strip_prefix(&prefix)
                        && (rest == "models" || rest.starts_with("models/"))
                    {
                        return Some(CustomRouteMatch::GeminiIngress(
                            endpoint.id.clone(),
                            rest.to_string(),
                        ));
                    }
                }
                _ => {}
            }
        }
    }
    None
}

async fn dynamic_fallback(
    State(state): State<AppState>,
    ConnectInfo(connect_info): ConnectInfo<SocketAddr>,
    request: Request,
) -> Response {
    let method = request.method().clone();
    let uri = request.uri().clone();
    let headers = request.headers().clone();
    let config = config_snapshot(&state);
    let Some(route_match) = match_custom_route(&config, uri.path()) else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };

    if state.draining.load(Ordering::Relaxed) && method != Method::GET {
        return draining_response();
    }

    match (method, route_match) {
        (Method::GET, CustomRouteMatch::OpenAiModels(endpoint_id, protocol)) => {
            if let Err(response) = authorize_request(&state, &headers, &endpoint_id) {
                return response;
            }
            Json(json!({
                "object": "list",
                "data": build_models_response_for_endpoint(
                    &config,
                    GatewayEndpoint::Custom(endpoint_id.as_str()),
                    protocol
                )
            }))
            .into_response()
        }
        (Method::POST, CustomRouteMatch::AnthropicCountTokens(endpoint_id)) => {
            if let Err(response) = authorize_request(&state, &headers, &endpoint_id) {
                return response;
            }
            let (payload, body_len) =
                match read_json_request_with_size(&state, request.into_body()).await {
                    Ok(result) => result,
                    Err(response) => return response,
                };
            record_network_ingress(&state, &endpoint_id, body_len);
            // Mirror the built-in Anthropic count_tokens endpoint: shared
            // traversal that charges media and opaque reasoning envelopes by
            // their real context cost rather than raw Base64/HMAC bytes.
            let input_tokens = cc_gw_core::tokens::estimate_request_tokens(
                &payload,
                cc_gw_core::tokens::TokenEstimateOptions::count_tokens(),
            );
            json_response_with_network(
                &state,
                &endpoint_id,
                StatusCode::OK,
                &json!({ "input_tokens": input_tokens }),
            )
        }
        (Method::POST, CustomRouteMatch::AnthropicMessages(endpoint_id))
        | (Method::POST, CustomRouteMatch::OpenAiChat(endpoint_id))
        | (Method::POST, CustomRouteMatch::OpenAiResponses(endpoint_id)) => {
            let gateway_endpoint = GatewayEndpoint::Custom(endpoint_id.as_str());
            let query = uri.query().map(ToString::to_string);
            let protocol = if uri.path().ends_with("/v1/messages")
                || uri.path().ends_with("/v1/v1/messages")
            {
                ProviderProtocol::AnthropicMessages
            } else if uri.path().ends_with("/v1/chat/completions") {
                ProviderProtocol::OpenAiChatCompletions
            } else {
                ProviderProtocol::OpenAiResponses
            };
            let api_key_context =
                match authorize_request_with_context(&state, &headers, &endpoint_id) {
                    Ok(context) => context,
                    Err(response) => return response,
                };
            let (payload, body_len) =
                match read_json_request_with_size(&state, request.into_body()).await {
                    Ok(result) => result,
                    Err(response) => return response,
                };
            record_network_ingress(&state, &endpoint_id, body_len);
            let source_ip = extract_client_ip(&headers, Some(connect_info));
            proxy_routes::proxy_standard_request(
                state,
                api_key_context,
                headers,
                source_ip,
                payload,
                query,
                gateway_endpoint,
                protocol,
                None,
                None,
            )
            .await
        }
        (Method::GET | Method::POST, CustomRouteMatch::GeminiIngress(endpoint_id, rest)) => {
            proxy_routes::dispatch_gemini_ingress(state, connect_info, endpoint_id, rest, request)
                .await
        }
        _ => (StatusCode::METHOD_NOT_ALLOWED, "method not allowed").into_response(),
    }
}

fn header_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

fn normalize_forwarded_ip(value: &str) -> Option<String> {
    value
        .split(',')
        .next()
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(ToString::to_string)
}

fn extract_client_ip(headers: &HeaderMap, connect_info: Option<SocketAddr>) -> Option<String> {
    header_value(headers, "x-forwarded-for")
        .as_deref()
        .and_then(normalize_forwarded_ip)
        .or_else(|| header_value(headers, "x-real-ip"))
        .or_else(|| connect_info.map(|info| info.ip().to_string()))
}

fn increment_network_bytes(entries: &Mutex<HashMap<String, u64>>, endpoint: &str, bytes: u64) {
    if bytes == 0 {
        return;
    }
    if let Ok(mut entries) = entries.lock() {
        entries
            .entry(endpoint.to_string())
            .and_modify(|total| *total = total.saturating_add(bytes))
            .or_insert(bytes);
    }
}

fn record_network_ingress(state: &AppState, endpoint: &str, bytes: usize) {
    let bytes = bytes as u64;
    state
        .network_ingress_bytes
        .fetch_add(bytes, Ordering::Relaxed);
    increment_network_bytes(&state.network_ingress_bytes_by_endpoint, endpoint, bytes);
}

fn record_network_egress(state: &AppState, endpoint: &str, bytes: usize) {
    let bytes = bytes as u64;
    state
        .network_egress_bytes
        .fetch_add(bytes, Ordering::Relaxed);
    increment_network_bytes(&state.network_egress_bytes_by_endpoint, endpoint, bytes);
}

/// Persist a gateway event and, on success, fan it out to SSE subscribers.
/// Sending on a broadcast channel with no receivers returns `Err`, which is
/// expected and intentionally ignored.
fn record_and_broadcast_event(state: &AppState, input: RecordEventInput) {
    let created_at = input
        .timestamp
        .unwrap_or_else(|| chrono::Utc::now().timestamp_millis());
    let input = RecordEventInput {
        timestamp: Some(created_at),
        ..input
    };
    let Ok(id) = record_event(&state.paths.db_path, &input) else {
        return;
    };
    let event = cc_gw_core::events::GatewayEvent {
        id,
        created_at,
        event_type: input.event_type,
        level: input.level.unwrap_or_else(|| "info".to_string()),
        source: input.source,
        title: input.title,
        message: input.message,
        endpoint: input.endpoint,
        ip_address: input.ip_address,
        api_key_id: input.api_key_id,
        api_key_name: input.api_key_name,
        api_key_value: input.api_key_value,
        user_agent: input.user_agent,
        mode: input.mode,
        details: input.details,
    };
    let _ = state.event_bus.send(event);
}

fn extract_api_key_from_headers(headers: &HeaderMap) -> Option<String> {
    let authorization = header_value(headers, header::AUTHORIZATION.as_str()).map(|value| {
        if value.len() >= 7 && value[..7].eq_ignore_ascii_case("bearer ") {
            value[7..].to_string()
        } else {
            value
        }
    });
    authorization
        .or_else(|| header_value(headers, "x-api-key"))
        .or_else(|| header_value(headers, "x-goog-api-key"))
}

fn auth_error_response(error: ApiKeyError) -> Response {
    let status = match error.code {
        AuthFailureCode::Forbidden => StatusCode::FORBIDDEN,
        AuthFailureCode::Missing | AuthFailureCode::Invalid | AuthFailureCode::Disabled => {
            StatusCode::UNAUTHORIZED
        }
    };
    let code = match error.code {
        AuthFailureCode::Forbidden => "endpoint_forbidden",
        AuthFailureCode::Missing | AuthFailureCode::Invalid | AuthFailureCode::Disabled => {
            "invalid_api_key"
        }
    };
    (
        status,
        Json(json!({
            "error": {
                "code": code,
                "message": error.message
            }
        })),
    )
        .into_response()
}

fn authorize_request(
    state: &AppState,
    headers: &HeaderMap,
    endpoint_id: &str,
) -> Result<(), Response> {
    authorize_request_with_context(state, headers, endpoint_id).map(|_| ())
}

fn authorize_request_with_context(
    state: &AppState,
    headers: &HeaderMap,
    endpoint_id: &str,
) -> Result<cc_gw_core::api_keys::ResolvedApiKey, Response> {
    resolve_api_key(
        &state.paths.db_path,
        extract_api_key_from_headers(headers).as_deref(),
        Some(endpoint_id),
        header_value(headers, "x-forwarded-for").as_deref(),
        header_value(headers, header::USER_AGENT.as_str()).as_deref(),
    )
    .map_err(auth_error_response)
}

fn parse_api_key_ids(value: Option<&str>) -> Option<Vec<i64>> {
    value.and_then(|value| {
        let ids = value
            .split(',')
            .filter_map(|item| item.trim().parse::<i64>().ok())
            .filter(|item| *item > 0)
            .collect::<Vec<_>>();
        if ids.is_empty() { None } else { Some(ids) }
    })
}

fn value_to_api_key_ids(value: &Value) -> Option<Vec<i64>> {
    match value {
        Value::Array(values) => {
            let ids = values
                .iter()
                .filter_map(|item| item.as_i64().or_else(|| item.as_str()?.parse::<i64>().ok()))
                .filter(|item| *item > 0)
                .collect::<Vec<_>>();
            if ids.is_empty() { None } else { Some(ids) }
        }
        Value::String(value) => parse_api_key_ids(Some(value.as_str())),
        Value::Number(value) => value.as_i64().map(|id| vec![id]).filter(|ids| ids[0] > 0),
        _ => None,
    }
}

fn request_payload_storage_enabled(config: &GatewayConfig) -> bool {
    config
        .store_request_payloads
        .or(config.store_payloads)
        // `None` only comes from configs written before these fields existed
        // (new installs persist an explicit `false`). Keep the historical
        // capture-on behavior for those upgrades instead of silently turning
        // payload storage off.
        .unwrap_or(true)
}

fn response_payload_storage_enabled(config: &GatewayConfig) -> bool {
    config
        .store_response_payloads
        .or(config.store_payloads)
        // Same backward-compatibility fallback as request payloads.
        .unwrap_or(true)
}

fn extract_string(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

fn extract_string_or_object_id(value: Option<&Value>) -> Option<String> {
    value.and_then(|value| match value {
        Value::String(_) => extract_string(Some(value)),
        Value::Object(object) => extract_string(object.get("id")),
        _ => None,
    })
}

fn extract_body_session_id(body: &Value) -> Option<String> {
    let metadata = body.get("metadata");
    extract_string(metadata.and_then(|value| value.get("session_id")))
        .or_else(|| extract_string(metadata.and_then(|value| value.get("conversation_id"))))
        .or_else(|| extract_string(body.get("session_id")))
        .or_else(|| extract_string_or_object_id(body.get("conversation")))
        .or_else(|| extract_string_or_object_id(body.get("container")))
}

fn extract_body_user_session_id(body: &Value) -> Option<String> {
    let metadata = body.get("metadata");
    let raw = extract_string(metadata.and_then(|value| value.get("user_id")))
        .or_else(|| extract_string(body.get("user")));
    // Claude Code's `metadata.user_id` embeds the live session as
    // "user_<hash>_session_<uuid>". Extract the session suffix so different
    // sessions of the same user get distinct session ids (row colors, active
    // counts); anything else keeps the raw value as before.
    raw.map(|value| match value.strip_prefix("user_") {
        Some(rest) => rest
            .rsplit_once("_session_")
            .map(|(_, session)| session.to_string())
            .unwrap_or(value),
        None => value,
    })
}

fn extract_header_session_id(headers: &HeaderMap) -> Option<String> {
    [
        "x-cc-gw-session-id",
        "x-session-id",
        "x-conversation-id",
        "x-app-session-id",
        "x-client-session-id",
        "x-claude-session-id",
        "x-claude-code-session-id",
        "x-codex-session-id",
        "x-opencode-session-id",
        // Bare `session_id` is what OpenAI's Codex CLI actually sends (no
        // x- prefix); kept last so clients sending both flavors still resolve
        // to the explicit header names above.
        "session_id",
    ]
    .into_iter()
    .find_map(|name| header_value(headers, name))
    .map(|value| value.trim().to_string())
    .filter(|value| !value.is_empty())
}

fn extract_request_session_id(body: &Value, headers: &HeaderMap) -> Option<String> {
    extract_body_session_id(body)
        .or_else(|| extract_header_session_id(headers))
        .or_else(|| extract_body_user_session_id(body))
}

fn infer_client_kind(
    headers: &HeaderMap,
    user_agent: Option<&str>,
    protocol: ProviderProtocol,
) -> String {
    let x_app = header_value(headers, "x-app")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let user_agent = user_agent.unwrap_or_default().to_ascii_lowercase();

    if x_app == "claude-code"
        || user_agent.contains("claude-cli")
        || user_agent.contains("claude code")
    {
        return "claude-code".to_string();
    }
    // Codex CLI identifies itself via the `originator` header
    // (codex_cli_rs / codex_vscode / ...), not only through its UA.
    let originator = header_value(headers, "originator")
        .unwrap_or_default()
        .to_ascii_lowercase();
    if headers.contains_key("x-codex-session-id")
        || originator.starts_with("codex")
        || user_agent.contains("codex")
    {
        return "codex".to_string();
    }
    if headers.contains_key("x-opencode-session-id") || user_agent.contains("opencode") {
        return "opencode".to_string();
    }
    // User-agent sniffing for the remaining common agent clients. Markers are
    // chosen to avoid generic words ("continue" would match prose in curl
    // UAs, so Continue.dev is deliberately not listed).
    for (marker, kind) in [
        ("gemini-cli", "gemini-cli"),
        ("geminicli", "gemini-cli"),
        ("cline", "cline"),
        ("roocode", "roo-code"),
        ("roo-code", "roo-code"),
        ("roo code", "roo-code"),
        ("cursor", "cursor"),
        ("crush", "crush"),
        ("aider", "aider"),
        ("kilo-code", "kilo-code"),
        ("kilocode", "kilo-code"),
        ("droid", "droid"),
        ("copilot", "copilot"),
    ] {
        if user_agent.contains(marker) {
            return kind.to_string();
        }
    }

    match protocol {
        ProviderProtocol::AnthropicMessages => "anthropic-compatible".to_string(),
        ProviderProtocol::OpenAiChatCompletions | ProviderProtocol::OpenAiResponses => {
            "openai-compatible".to_string()
        }
        ProviderProtocol::Gemini => "gemini-compatible".to_string(),
    }
}

#[cfg(test)]
fn extract_session_id(body: &Value) -> Option<String> {
    extract_body_session_id(body).or_else(|| extract_body_user_session_id(body))
}

#[cfg(test)]
mod tests;
