use super::*;
use cc_gw_core::convert::ReasoningSignatureScope;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

const ERROR_SOURCE_CLIENT: &str = "client";
const ERROR_SOURCE_GATEWAY: &str = "gateway";
const ERROR_SOURCE_UPSTREAM: &str = "upstream";

/// Whole-request timeout (connect through response body fully read) applied to
/// upstream requests whose body the gateway waits for in full. Streaming
/// passthrough requests must not use it — it would kill legitimate long streams.
const UPSTREAM_NON_STREAM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// Response-header (time-to-first-byte) budget for streaming upstream attempts.
/// It bounds connect/TLS plus the wait for response headers, so one backend that
/// accepts the connection but never answers cannot stall the serial aggregate
/// failover chain. It intentionally does not bound the SSE body lifetime; that
/// is covered by the per-chunk idle timeout below. 120s leaves room for long
/// prompts to begin generating while failing fast enough to matter for failover.
/// Override with `CC_GW_UPSTREAM_RESPONSE_HEADER_TIMEOUT_SECS`; `0` disables the
/// header budget entirely.
const DEFAULT_UPSTREAM_RESPONSE_HEADER_TIMEOUT_SECONDS: u64 = 120;
const UPSTREAM_RESPONSE_HEADER_TIMEOUT_ENV: &str = "CC_GW_UPSTREAM_RESPONSE_HEADER_TIMEOUT_SECS";

/// Parse the response-header budget. Unset/invalid values fall back to the
/// default; `0` (or any value that yields a zero duration) disables it.
fn upstream_response_header_timeout_from_value(raw: Option<&str>) -> Option<std::time::Duration> {
    let seconds = raw
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(DEFAULT_UPSTREAM_RESPONSE_HEADER_TIMEOUT_SECONDS);
    (seconds > 0).then(|| std::time::Duration::from_secs(seconds))
}

fn upstream_response_header_timeout() -> Option<std::time::Duration> {
    let raw = std::env::var(UPSTREAM_RESPONSE_HEADER_TIMEOUT_ENV).ok();
    upstream_response_header_timeout_from_value(raw.as_deref())
}

/// Default for the per-chunk idle timeout on streaming forwards: an upstream
/// that stops sending bytes mid-stream for this long is treated as hung and
/// the stream is terminated (override via `upstreamStreamIdleTimeoutSeconds`).
const DEFAULT_UPSTREAM_STREAM_IDLE_TIMEOUT_SECONDS: u64 = 300;

/// Hard cap (per side) for diagnostic SSE text captured into `request_payloads`
/// while forwarding a stream. Capture stops once the cap is reached and the
/// stored payload is marked truncated; bytes sent to the client are never
/// affected because forwarding yields the original chunks.
const STREAM_DIAGNOSTIC_CAPTURE_LIMIT_BYTES: usize = 4 * 1024 * 1024;

/// Suffix appended to a truncated diagnostic payload before it is persisted, so
/// readers of `request_payloads` can recognize an incomplete capture. The
/// fallback to a text marker (instead of an additive boolean column) keeps the
/// payload schema backward compatible.
const STREAM_DIAGNOSTIC_TRUNCATED_MARKER: &str =
    "\n[cc-gw: stream diagnostic truncated at 4 MiB capture limit]\n";

/// Hard cap when a non-streaming client request must fully buffer a streamed
/// upstream body for protocol conversion. Unlike diagnostic capture this
/// cannot degrade gracefully: exceeding the cap fails the request with 502
/// instead of growing memory without bound.
const NON_STREAM_MATERIALIZATION_LIMIT_BYTES: usize = 32 * 1024 * 1024;

fn upstream_stream_idle_timeout(state: &AppState) -> std::time::Duration {
    let configured = state
        .config
        .read()
        .expect("config lock poisoned")
        .config
        .upstream_stream_idle_timeout_seconds;
    std::time::Duration::from_secs(
        configured.unwrap_or(DEFAULT_UPSTREAM_STREAM_IDLE_TIMEOUT_SECONDS),
    )
}

fn upstream_error_source_for_status(status_code: i64) -> Option<String> {
    (status_code >= 400).then(|| ERROR_SOURCE_UPSTREAM.to_string())
}

/// The upstream `Err` arm receives an `anyhow::Error` whose `Display` chain
/// embeds the full upstream URL. Surface only a generic category so the gateway
/// doesn't leak routing topology (upstream host / path) to callers that only
/// hold a gateway key. The full error stays in tracing.
/// Cap stored User-Agent strings — longer UAs add row weight for no value.
fn truncate_user_agent(user_agent: &str) -> String {
    user_agent.chars().take(256).collect()
}

fn sanitize_upstream_error(error: &anyhow::Error) -> String {
    let reqwest_error = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<reqwest::Error>());
    match reqwest_error {
        Some(e) if e.is_timeout() => "upstream timed out".to_string(),
        Some(e) if e.is_connect() => "upstream connection failed".to_string(),
        _ => "upstream request failed".to_string(),
    }
}

/// Cap for upstream bodies persisted in `request_logs.error_detail` — enough
/// to diagnose, small enough to keep rows light.
const ERROR_DETAIL_BODY_MAX_CHARS: usize = 2048;

/// Serialize the failover attempt chain for `error_detail`. Only meaningful
/// when more than one candidate was tried; single-candidate failures already
/// carry their provider/status in the row itself.
fn failover_attempts_value(attempts: &[FailoverAttempt]) -> Option<Value> {
    (attempts.len() > 1).then(|| {
        json!(
            attempts
                .iter()
                .map(FailoverAttempt::to_json)
                .collect::<Vec<_>>()
        )
    })
}

/// Build the JSON blob persisted in `request_logs.error_detail`: failure
/// stage, the full (unsanitized) error chain, truncated upstream body, and
/// the aggregate failover attempt chain. Returns None when serialization
/// fails — the column stays NULL, never fatal.
fn build_error_detail(
    stage: &str,
    message: Option<String>,
    upstream_status: Option<i64>,
    upstream_body: Option<&str>,
    failover_attempts: Option<Value>,
) -> Option<String> {
    let mut detail = serde_json::Map::new();
    detail.insert("stage".to_string(), json!(stage));
    if let Some(message) = message {
        detail.insert("message".to_string(), json!(message));
    }
    if let Some(status) = upstream_status {
        detail.insert("upstreamStatus".to_string(), json!(status));
    }
    if let Some(body) = upstream_body {
        let truncated: String = body.chars().take(ERROR_DETAIL_BODY_MAX_CHARS).collect();
        detail.insert("upstreamBody".to_string(), json!(truncated));
    }
    if let Some(attempts) = failover_attempts {
        detail.insert("failoverAttempts".to_string(), attempts);
    }
    serde_json::to_string(&Value::Object(detail)).ok()
}

#[derive(Clone)]
struct NetworkByteRecorder {
    state: AppState,
    endpoint_id: String,
}

impl NetworkByteRecorder {
    fn new(state: &AppState, endpoint_id: &str) -> Self {
        Self {
            state: state.clone(),
            endpoint_id: endpoint_id.to_string(),
        }
    }

    fn record_egress(&self, bytes: usize) {
        record_network_egress(&self.state, &self.endpoint_id, bytes);
    }
}

/// Records the `provider_rate_limit_rejected` gateway event when a request is
/// turned away because the provider's RPM cap is full and its queue wait would
/// exceed the configured max wait.
#[allow(clippy::too_many_arguments)]
fn record_provider_rate_limit_rejected(
    state: &AppState,
    api_key_context: &cc_gw_core::api_keys::ResolvedApiKey,
    provider_id: &str,
    rpm_limit: u32,
    retry_after_seconds: u64,
    endpoint_id: &str,
    source_ip: Option<String>,
    user_agent: Option<String>,
) {
    record_and_broadcast_event(
        state,
        RecordEventInput {
            event_type: "provider_rate_limit_rejected".to_string(),
            level: Some("warn".to_string()),
            source: Some("proxy".to_string()),
            title: Some("Provider RPM limit exceeded".to_string()),
            message: Some(format!(
                "Request rejected: provider {provider_id} exceeded RPM limit of {rpm_limit}; retry after {retry_after_seconds}s"
            )),
            api_key_id: Some(api_key_context.id),
            api_key_name: Some(api_key_context.name.clone()),
            endpoint: Some(endpoint_id.to_string()),
            ip_address: source_ip,
            user_agent,
            details: Some(json!({
                "provider": provider_id,
                "rpmLimit": rpm_limit,
                "retryAfterSeconds": retry_after_seconds
            })),
            ..RecordEventInput::default()
        },
    );
}

/// 429 response for RPM-capped providers, with `Retry-After` so clients back
/// off instead of immediately retrying into the same cap.
fn provider_rate_limited_response(
    state: &AppState,
    endpoint_id: &str,
    retry_after_seconds: u64,
) -> Response {
    let mut response = json_response_with_network(
        state,
        endpoint_id,
        StatusCode::TOO_MANY_REQUESTS,
        &json!({
            "error": {
                "code": "provider_rate_limit_exceeded",
                "message": format!(
                    "Provider RPM limit exceeded; retry after {retry_after_seconds}s"
                )
            }
        }),
    );
    if let Ok(value) = HeaderValue::from_str(&retry_after_seconds.to_string()) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response
}

fn now_millis() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn backend_key(provider_id: &str, model_id: &str) -> String {
    format!("{provider_id}:{model_id}")
}

/// Aggregated routes only wait a short RPM grace on non-final candidates so a
/// busy preferred backend fails over quickly instead of queueing the request
/// for its full configured max-wait; the final candidate keeps the full
/// hold-and-wait contract.
const FAILOVER_CANDIDATE_RPM_MAX_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

const FAILOVER_SELECTED: &str = "selected";
const FAILOVER_FAILED_STATUS: &str = "failed:status";
const FAILOVER_FAILED_TRANSPORT: &str = "failed:transport";
const FAILOVER_RATE_LIMITED: &str = "rate-limited";
const FAILOVER_SKIPPED_COOLDOWN: &str = "skipped:cooldown";

/// One candidate attempt in a failover chain, serialized into the
/// `provider_failover` event's `details.attempts` array.
struct FailoverAttempt {
    provider_id: String,
    model_id: String,
    outcome: &'static str,
    status: Option<u16>,
    error: Option<String>,
    latency_ms: i64,
    detail: Option<Value>,
}

impl FailoverAttempt {
    fn to_json(&self) -> Value {
        let mut object = json!({
            "provider": self.provider_id,
            "model": self.model_id,
            "outcome": self.outcome,
            "latencyMs": self.latency_ms,
        });
        if let Some(status) = self.status {
            object["status"] = json!(status);
        }
        if let Some(error) = &self.error {
            object["error"] = json!(error);
        }
        if let Some(detail) = &self.detail {
            object["detail"] = detail.clone();
        }
        object
    }
}

struct RateRejection {
    provider_id: String,
    rpm_limit: u32,
    retry_after_seconds: u64,
}

struct TransportFailure {
    error: anyhow::Error,
    provider_id: String,
    model_id: String,
}

/// The candidate the request settled on, carrying everything the dispatch
/// paths need — recomputed per candidate so a failover switch swaps provider
/// protocol/conversion context along with the target.
struct SelectedCandidate {
    provider_id: String,
    model_id: String,
    target_protocol: ProviderProtocol,
    cross_protocol: bool,
    upstream_stream: bool,
    backend_key: String,
    policy: FailoverPolicy,
    /// When the forwarded attempt behind this response began. Success is only
    /// allowed to clear failures that predate it, so a late-completing stream
    /// cannot wipe a cooldown another request just tripped.
    attempt_started_at_ms: i64,
    /// Signed identity of the backend this response came from, reused for
    /// request-side signature decoding and response-side signature encoding so
    /// a round-trip validates even after failover.
    reasoning_context: ReasoningSignatureContext,
}

/// Backend-health side effects for one streaming attempt. Kept separate from
/// logging so the health state tracks the request's real terminal state:
/// a dropped (client-cancelled) stream records neither success nor failure,
/// and a completed stream records exactly one terminal outcome.
#[derive(Clone)]
struct StreamBackendHealth {
    registry: Arc<BackendHealthRegistry>,
    backend_key: String,
    policy: FailoverPolicy,
    attempt_started_at_ms: i64,
    /// The handshake status that let this attempt through. If the policy counts
    /// it as a failure the loop already recorded one, so the completion path
    /// must not clear it. This only matters for configured 2xx/3xx triggers.
    handshake_status: u16,
}

impl StreamBackendHealth {
    fn new(state: &AppState, candidate: &SelectedCandidate, handshake_status: u16) -> Self {
        Self {
            registry: state.backend_health.clone(),
            backend_key: candidate.backend_key.clone(),
            policy: candidate.policy,
            attempt_started_at_ms: candidate.attempt_started_at_ms,
            handshake_status,
        }
    }

    fn record_success(&self) {
        if handshake_status_suppresses_success(&self.policy, self.handshake_status) {
            return;
        }
        self.registry.record_success_for_attempt(
            &self.backend_key,
            self.attempt_started_at_ms,
            now_millis(),
        );
    }

    fn record_failure(&self) {
        self.registry
            .record_failure(&self.backend_key, &self.policy, now_millis());
    }
}

/// Whether the failover loop already recorded a failure for this attempt's
/// handshake status. A configured trigger on a 2xx/3xx makes the "success"
/// completion path a double record that would immediately undo the failure.
fn handshake_status_suppresses_success(policy: &FailoverPolicy, handshake_status: u16) -> bool {
    policy.triggers.contains(handshake_status)
}

/// Decide the backend-health consequence of a completed non-stream attempt.
///
/// The handshake status was already judged by the failover loop, which records
/// a failure for trigger statuses and never selects them otherwise. So only a
/// failure that shows up after the body was consumed is new information — and
/// only for statuses the policy counts. A non-trigger 4xx stays neutral: it
/// says nothing about backend health and must not clear an existing failure
/// count. Only a fully successful body counts as a success, and a
/// gateway-sourced failure (e.g. the non-stream materialization cap) must never
/// blame the backend.
fn record_non_stream_backend_health(
    registry: &BackendHealthRegistry,
    candidate: &SelectedCandidate,
    upstream_status: u16,
    final_status: u16,
    detected_error_source: Option<&str>,
    now_ms: i64,
) {
    if upstream_status >= 400 {
        return;
    }
    if final_status < 400 {
        if !handshake_status_suppresses_success(&candidate.policy, upstream_status) {
            registry.record_success_for_attempt(
                &candidate.backend_key,
                candidate.attempt_started_at_ms,
                now_ms,
            );
        }
    } else if detected_error_source == Some(ERROR_SOURCE_GATEWAY) {
        // The gateway failed while buffering/converting, so the backend's
        // health is unknown — do not trip its cooldown.
    } else if candidate.policy.triggers.contains(final_status) {
        registry.record_failure(&candidate.backend_key, &candidate.policy, now_ms);
    }
}

/// Emit the `provider_failover` gateway event documenting a degraded chain:
/// either a successful switch to a later candidate (`final_candidate` set) or
/// every candidate being unavailable. Only sent for multi-candidate routes,
/// so direct single-provider traffic never produces these events.
#[allow(clippy::too_many_arguments)]
fn emit_provider_failover_event(
    state: &AppState,
    api_key_context: &cc_gw_core::api_keys::ResolvedApiKey,
    endpoint_id: &str,
    source_ip: Option<&str>,
    user_agent: Option<&str>,
    requested_model: Option<&str>,
    attempts: &[FailoverAttempt],
    final_candidate: Option<&SelectedCandidate>,
) {
    let model = requested_model.unwrap_or_default();
    let attempts_json: Vec<Value> = attempts.iter().map(FailoverAttempt::to_json).collect();
    let message = match final_candidate {
        Some(candidate) => format!(
            "模型 {model} 的首选后端不可用，已自动切换到 Provider {}（共 {} 次尝试）",
            candidate.provider_id,
            attempts.len()
        ),
        None => format!(
            "模型 {model} 的全部聚合后端当前不可用（共 {} 次尝试）",
            attempts.len()
        ),
    };
    record_and_broadcast_event(
        state,
        RecordEventInput {
            event_type: "provider_failover".to_string(),
            level: Some("warn".to_string()),
            source: Some("proxy".to_string()),
            title: Some("Provider failover".to_string()),
            message: Some(message),
            endpoint: Some(endpoint_id.to_string()),
            ip_address: source_ip.map(ToString::to_string),
            api_key_id: Some(api_key_context.id),
            api_key_name: Some(api_key_context.name.clone()),
            user_agent: user_agent.map(ToString::to_string),
            details: Some(json!({
                "model": model,
                "provider": final_candidate.map(|candidate| candidate.provider_id.clone()),
                "finalModel": final_candidate.map(|candidate| candidate.model_id.clone()),
                "attempts": attempts_json,
            })),
            ..RecordEventInput::default()
        },
    );
}

/// Target upstream protocol for a provider, extracted from the proxy flow so
/// the failover loop can recompute it per candidate.
fn infer_target_protocol(
    provider: &cc_gw_core::config::ProviderConfig,
    protocol: ProviderProtocol,
) -> ProviderProtocol {
    if cc_gw_core::provider::provider_prefers_gemini_protocol(provider) {
        ProviderProtocol::Gemini
    } else if provider_prefers_anthropic_protocol(provider) {
        ProviderProtocol::AnthropicMessages
    } else {
        match protocol {
            ProviderProtocol::AnthropicMessages => {
                if provider_prefers_openai_responses_protocol(provider) {
                    ProviderProtocol::OpenAiResponses
                } else {
                    ProviderProtocol::OpenAiChatCompletions
                }
            }
            ProviderProtocol::OpenAiChatCompletions => ProviderProtocol::OpenAiChatCompletions,
            ProviderProtocol::OpenAiResponses => ProviderProtocol::OpenAiResponses,
            // Gemini upstreams are passthrough-only; a non-Gemini request must
            // never be converted into Gemini.
            ProviderProtocol::Gemini => ProviderProtocol::Gemini,
        }
    }
}

#[derive(Debug)]
struct RequestActivityGuard {
    active_requests: Arc<AtomicU64>,
    active_client_addresses: Arc<Mutex<HashMap<String, u64>>>,
    active_client_sessions: Arc<Mutex<HashMap<String, u64>>>,
    active_requests_by_endpoint: Arc<Mutex<HashMap<String, u64>>>,
    active_client_addresses_by_endpoint: Arc<Mutex<HashMap<String, HashMap<String, u64>>>>,
    active_client_sessions_by_endpoint: Arc<Mutex<HashMap<String, HashMap<String, u64>>>>,
    active_requests_by_api_key: Arc<Mutex<HashMap<i64, u64>>>,
    active_requests_by_client_kind: Arc<Mutex<BTreeMap<String, u64>>>,
    active_requests_by_client_kind_by_endpoint: Arc<Mutex<HashMap<String, HashMap<String, u64>>>>,
    endpoint_id: String,
    source_ip: Option<String>,
    session_id: Option<String>,
    api_key_id: Option<i64>,
    client_kind: String,
}

impl RequestActivityGuard {
    fn new(
        state: &AppState,
        endpoint_id: String,
        source_ip: Option<String>,
        session_id: Option<String>,
        api_key_id: Option<i64>,
        client_kind: String,
    ) -> Self {
        state.active_requests.fetch_add(1, Ordering::Relaxed);
        increment_endpoint_counter(&state.active_requests_by_endpoint, &endpoint_id);
        if let Some(source_ip) = source_ip.as_deref() {
            increment_active_entry(&state.active_client_addresses, source_ip);
            increment_active_entry_for_endpoint(
                &state.active_client_addresses_by_endpoint,
                &endpoint_id,
                source_ip,
            );
        }
        if let Some(session_id) = session_id.as_deref() {
            increment_active_entry(&state.active_client_sessions, session_id);
            increment_active_entry_for_endpoint(
                &state.active_client_sessions_by_endpoint,
                &endpoint_id,
                session_id,
            );
        }
        if let Some(api_key_id) = api_key_id {
            increment_api_key_counter(&state.active_requests_by_api_key, api_key_id);
        }
        increment_client_kind_counter(&state.active_requests_by_client_kind, client_kind.as_str());
        increment_active_entry_for_endpoint(
            &state.active_requests_by_client_kind_by_endpoint,
            &endpoint_id,
            client_kind.as_str(),
        );
        Self {
            active_requests: Arc::clone(&state.active_requests),
            active_client_addresses: Arc::clone(&state.active_client_addresses),
            active_client_sessions: Arc::clone(&state.active_client_sessions),
            active_requests_by_endpoint: Arc::clone(&state.active_requests_by_endpoint),
            active_client_addresses_by_endpoint: Arc::clone(
                &state.active_client_addresses_by_endpoint,
            ),
            active_client_sessions_by_endpoint: Arc::clone(
                &state.active_client_sessions_by_endpoint,
            ),
            active_requests_by_api_key: Arc::clone(&state.active_requests_by_api_key),
            active_requests_by_client_kind: Arc::clone(&state.active_requests_by_client_kind),
            active_requests_by_client_kind_by_endpoint: Arc::clone(
                &state.active_requests_by_client_kind_by_endpoint,
            ),
            endpoint_id,
            source_ip,
            session_id,
            api_key_id,
            client_kind,
        }
    }

    /// Atomically check the per-key concurrency limit and reserve a slot.
    /// Returns `Ok(guard)` on success, `Err(current_count)` if the limit would be exceeded.
    fn try_new_with_concurrency_check(
        state: &AppState,
        endpoint_id: String,
        source_ip: Option<String>,
        session_id: Option<String>,
        api_key_id: Option<i64>,
        max_concurrency: Option<i64>,
        client_kind: String,
    ) -> Result<Self, u64> {
        // Atomically check and increment the API key counter in one lock scope
        if let (Some(api_key_id), Some(max)) = (api_key_id, max_concurrency) {
            if max > 0 {
                if let Ok(mut entries) = state.active_requests_by_api_key.lock() {
                    let current = *entries.get(&api_key_id).unwrap_or(&0);
                    if current >= max as u64 {
                        return Err(current);
                    }
                    // Reserve the slot immediately while still holding the lock
                    entries
                        .entry(api_key_id)
                        .and_modify(|c| *c += 1)
                        .or_insert(1);
                } else {
                    // Lock poisoned — fail open
                    return Ok(Self::new(
                        state,
                        endpoint_id,
                        source_ip,
                        session_id,
                        Some(api_key_id),
                        client_kind,
                    ));
                }
                // Counter already incremented; build the guard without re-incrementing
                return Ok(Self::build_without_api_key_increment(
                    state,
                    endpoint_id,
                    source_ip,
                    session_id,
                    Some(api_key_id),
                    client_kind,
                ));
            }
        }
        // No concurrency limit or no API key — use the normal path
        Ok(Self::new(
            state,
            endpoint_id,
            source_ip,
            session_id,
            api_key_id,
            client_kind,
        ))
    }

    /// Build a guard assuming the API key counter was already incremented by the caller.
    fn build_without_api_key_increment(
        state: &AppState,
        endpoint_id: String,
        source_ip: Option<String>,
        session_id: Option<String>,
        api_key_id: Option<i64>,
        client_kind: String,
    ) -> Self {
        state.active_requests.fetch_add(1, Ordering::Relaxed);
        increment_endpoint_counter(&state.active_requests_by_endpoint, &endpoint_id);
        if let Some(source_ip) = source_ip.as_deref() {
            increment_active_entry(&state.active_client_addresses, source_ip);
            increment_active_entry_for_endpoint(
                &state.active_client_addresses_by_endpoint,
                &endpoint_id,
                source_ip,
            );
        }
        if let Some(session_id) = session_id.as_deref() {
            increment_active_entry(&state.active_client_sessions, session_id);
            increment_active_entry_for_endpoint(
                &state.active_client_sessions_by_endpoint,
                &endpoint_id,
                session_id,
            );
        }
        // NOTE: api_key_id counter is NOT incremented here — already done by caller
        increment_client_kind_counter(&state.active_requests_by_client_kind, client_kind.as_str());
        increment_active_entry_for_endpoint(
            &state.active_requests_by_client_kind_by_endpoint,
            &endpoint_id,
            client_kind.as_str(),
        );
        Self {
            active_requests: Arc::clone(&state.active_requests),
            active_client_addresses: Arc::clone(&state.active_client_addresses),
            active_client_sessions: Arc::clone(&state.active_client_sessions),
            active_requests_by_endpoint: Arc::clone(&state.active_requests_by_endpoint),
            active_client_addresses_by_endpoint: Arc::clone(
                &state.active_client_addresses_by_endpoint,
            ),
            active_client_sessions_by_endpoint: Arc::clone(
                &state.active_client_sessions_by_endpoint,
            ),
            active_requests_by_api_key: Arc::clone(&state.active_requests_by_api_key),
            active_requests_by_client_kind: Arc::clone(&state.active_requests_by_client_kind),
            active_requests_by_client_kind_by_endpoint: Arc::clone(
                &state.active_requests_by_client_kind_by_endpoint,
            ),
            endpoint_id,
            source_ip,
            session_id,
            api_key_id,
            client_kind,
        }
    }
}

impl Drop for RequestActivityGuard {
    fn drop(&mut self) {
        self.active_requests.fetch_sub(1, Ordering::Relaxed);
        decrement_endpoint_counter(&self.active_requests_by_endpoint, &self.endpoint_id);
        if let Some(source_ip) = self.source_ip.as_deref() {
            decrement_active_entry(&self.active_client_addresses, source_ip);
            decrement_active_entry_for_endpoint(
                &self.active_client_addresses_by_endpoint,
                &self.endpoint_id,
                source_ip,
            );
        }
        if let Some(session_id) = self.session_id.as_deref() {
            decrement_active_entry(&self.active_client_sessions, session_id);
            decrement_active_entry_for_endpoint(
                &self.active_client_sessions_by_endpoint,
                &self.endpoint_id,
                session_id,
            );
        }
        if let Some(api_key_id) = self.api_key_id {
            decrement_api_key_counter(&self.active_requests_by_api_key, api_key_id);
        }
        decrement_client_kind_counter(
            &self.active_requests_by_client_kind,
            self.client_kind.as_str(),
        );
        decrement_active_entry_for_endpoint(
            &self.active_requests_by_client_kind_by_endpoint,
            &self.endpoint_id,
            self.client_kind.as_str(),
        );
    }
}

fn increment_client_kind_counter(entries: &Mutex<BTreeMap<String, u64>>, kind: &str) {
    if let Ok(mut entries) = entries.lock() {
        let counter = entries.entry(kind.to_string()).or_insert(0);
        *counter += 1;
    }
}

fn decrement_client_kind_counter(entries: &Mutex<BTreeMap<String, u64>>, kind: &str) {
    if let Ok(mut entries) = entries.lock() {
        if let Some(counter) = entries.get_mut(kind) {
            *counter = counter.saturating_sub(1);
            if *counter == 0 {
                entries.remove(kind);
            }
        }
    }
}

fn increment_endpoint_counter(entries: &Mutex<HashMap<String, u64>>, endpoint: &str) {
    if let Ok(mut entries) = entries.lock() {
        let counter = entries.entry(endpoint.to_string()).or_insert(0);
        *counter += 1;
    }
}

fn decrement_endpoint_counter(entries: &Mutex<HashMap<String, u64>>, endpoint: &str) {
    if let Ok(mut entries) = entries.lock() {
        if let Some(counter) = entries.get_mut(endpoint) {
            if *counter > 1 {
                *counter -= 1;
            } else {
                entries.remove(endpoint);
            }
        }
    }
}

fn increment_active_entry(entries: &Mutex<HashMap<String, u64>>, key: &str) {
    if let Ok(mut entries) = entries.lock() {
        let counter = entries.entry(key.to_string()).or_insert(0);
        *counter += 1;
    }
}

fn decrement_active_entry(entries: &Mutex<HashMap<String, u64>>, key: &str) {
    if let Ok(mut entries) = entries.lock() {
        if let Some(counter) = entries.get_mut(key) {
            if *counter > 1 {
                *counter -= 1;
            } else {
                entries.remove(key);
            }
        }
    }
}

fn increment_active_entry_for_endpoint(
    entries: &Mutex<HashMap<String, HashMap<String, u64>>>,
    endpoint: &str,
    key: &str,
) {
    if let Ok(mut entries) = entries.lock() {
        let bucket = entries.entry(endpoint.to_string()).or_default();
        let counter = bucket.entry(key.to_string()).or_insert(0);
        *counter += 1;
    }
}

fn decrement_active_entry_for_endpoint(
    entries: &Mutex<HashMap<String, HashMap<String, u64>>>,
    endpoint: &str,
    key: &str,
) {
    if let Ok(mut entries) = entries.lock() {
        if let Some(bucket) = entries.get_mut(endpoint) {
            if let Some(counter) = bucket.get_mut(key) {
                if *counter > 1 {
                    *counter -= 1;
                } else {
                    bucket.remove(key);
                }
            }
            if bucket.is_empty() {
                entries.remove(endpoint);
            }
        }
    }
}

fn increment_api_key_counter(entries: &Mutex<HashMap<i64, u64>>, api_key_id: i64) {
    if let Ok(mut entries) = entries.lock() {
        let counter = entries.entry(api_key_id).or_insert(0);
        *counter += 1;
    }
}

fn decrement_api_key_counter(entries: &Mutex<HashMap<i64, u64>>, api_key_id: i64) {
    if let Ok(mut entries) = entries.lock() {
        if let Some(counter) = entries.get_mut(&api_key_id) {
            if *counter > 1 {
                *counter -= 1;
            } else {
                entries.remove(&api_key_id);
            }
        }
    }
}

pub(super) async fn openai_models(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = authorize_request(&state, &headers, "openai") {
        return response;
    }
    let config = config_snapshot(&state);
    Json(json!({
        "object": "list",
        "data": build_models_response(&config, "openai")
    }))
    .into_response()
}

pub(super) async fn anthropic_count_tokens(
    State(state): State<AppState>,
    request: Request,
) -> Response {
    if state.draining.load(Ordering::Relaxed) {
        return draining_response();
    }
    let headers = request.headers().clone();
    if let Err(response) = authorize_request(&state, &headers, "anthropic") {
        return response;
    }
    let (body, body_len) = match read_json_request_with_size(&state, request.into_body()).await {
        Ok(result) => result,
        Err(response) => return response,
    };
    record_network_ingress(&state, "anthropic", body_len);

    let input_tokens = cc_gw_core::tokens::estimate_request_tokens(
        &body,
        cc_gw_core::tokens::TokenEstimateOptions::count_tokens(),
    );

    json_response_with_network(
        &state,
        "anthropic",
        StatusCode::OK,
        &json!({ "input_tokens": input_tokens }),
    )
}

pub(super) async fn anthropic_messages(
    State(state): State<AppState>,
    ConnectInfo(connect_info): ConnectInfo<SocketAddr>,
    request: Request,
) -> Response {
    if state.draining.load(Ordering::Relaxed) {
        return draining_response();
    }
    let query = request.uri().query().map(ToString::to_string);
    let headers = request.headers().clone();
    let api_key_context = match authorize_request_with_context(&state, &headers, "anthropic") {
        Ok(context) => context,
        Err(response) => return response,
    };
    let (body, body_len) = match read_json_request_with_size(&state, request.into_body()).await {
        Ok(result) => result,
        Err(response) => return response,
    };
    record_network_ingress(&state, "anthropic", body_len);
    let source_ip = extract_client_ip(&headers, Some(connect_info));
    proxy_standard_request(
        state,
        api_key_context,
        headers,
        source_ip,
        body,
        query,
        GatewayEndpoint::Anthropic,
        ProviderProtocol::AnthropicMessages,
        None,
        None,
    )
    .await
}

pub(super) async fn openai_chat_completions(
    State(state): State<AppState>,
    ConnectInfo(connect_info): ConnectInfo<SocketAddr>,
    request: Request,
) -> Response {
    if state.draining.load(Ordering::Relaxed) {
        return draining_response();
    }
    let query = request.uri().query().map(ToString::to_string);
    let headers = request.headers().clone();
    let api_key_context = match authorize_request_with_context(&state, &headers, "openai") {
        Ok(context) => context,
        Err(response) => return response,
    };
    let (body, body_len) = match read_json_request_with_size(&state, request.into_body()).await {
        Ok(result) => result,
        Err(response) => return response,
    };
    record_network_ingress(&state, "openai", body_len);
    let source_ip = extract_client_ip(&headers, Some(connect_info));
    proxy_standard_request(
        state,
        api_key_context,
        headers,
        source_ip,
        body,
        query,
        GatewayEndpoint::OpenAi,
        ProviderProtocol::OpenAiChatCompletions,
        None,
        None,
    )
    .await
}

pub(super) async fn openai_responses(
    State(state): State<AppState>,
    ConnectInfo(connect_info): ConnectInfo<SocketAddr>,
    request: Request,
) -> Response {
    if state.draining.load(Ordering::Relaxed) {
        return draining_response();
    }
    let query = request.uri().query().map(ToString::to_string);
    let headers = request.headers().clone();
    let api_key_context = match authorize_request_with_context(&state, &headers, "openai") {
        Ok(context) => context,
        Err(response) => return response,
    };
    let (body, body_len) = match read_json_request_with_size(&state, request.into_body()).await {
        Ok(result) => result,
        Err(response) => return response,
    };
    record_network_ingress(&state, "openai", body_len);
    let source_ip = extract_client_ip(&headers, Some(connect_info));
    proxy_standard_request(
        state,
        api_key_context,
        headers,
        source_ip,
        body,
        query,
        GatewayEndpoint::OpenAi,
        ProviderProtocol::OpenAiResponses,
        None,
        None,
    )
    .await
}

/// Built-in Gemini ingress (`/v1beta/{*path}` and `/gemini/v1beta/{*path}`).
pub(super) async fn gemini_dispatch(
    State(state): State<AppState>,
    ConnectInfo(connect_info): ConnectInfo<SocketAddr>,
    AxumPath(rest): AxumPath<String>,
    request: Request,
) -> Response {
    dispatch_gemini_ingress(state, connect_info, "gemini".to_string(), rest, request).await
}

/// Shared Gemini ingress dispatcher for the built-in endpoint and custom
/// endpoints that declare a `gemini` path protocol. Gemini is passthrough-only:
/// models/list/get are served locally from the endpoint's routing surface, and
/// model actions are forwarded to a Gemini-native upstream.
pub(super) async fn dispatch_gemini_ingress(
    state: AppState,
    connect_info: SocketAddr,
    endpoint_id: String,
    rest: String,
    request: Request,
) -> Response {
    if state.draining.load(Ordering::Relaxed) && request.method() != Method::GET {
        return draining_response();
    }
    let method = request.method().clone();
    let uri = request.uri().clone();
    let mut headers = request.headers().clone();
    // Gemini clients mix credential styles: `?key=` / `x-goog-api-key` carry
    // the gateway key, while an `Authorization` bearer may be the client's own
    // Google OAuth token (Antigravity). Prefer the Gemini-native credentials so
    // the OAuth token cannot shadow the gateway key during authorization. An
    // empty `x-goog-api-key` is treated as absent, so a valid bearer still
    // authenticates. Every client credential header is stripped before
    // forwarding upstream.
    let has_goog_api_key = headers
        .get("x-goog-api-key")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| !value.trim().is_empty());
    if !has_goog_api_key
        && let Some(key) = query_param(uri.query(), "key")
        && let Ok(value) = HeaderValue::from_str(&key)
    {
        headers.insert(header::HeaderName::from_static("x-goog-api-key"), value);
    }
    if headers
        .get("x-goog-api-key")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| !value.trim().is_empty())
    {
        headers.remove(header::AUTHORIZATION);
        headers.remove("x-api-key");
    }
    let rest = rest.trim_matches('/');

    match method {
        Method::GET if rest == "models" => {
            if let Err(response) = authorize_request(&state, &headers, &endpoint_id) {
                return response;
            }
            let config = config_snapshot(&state);
            let endpoint = gemini_endpoint(&endpoint_id);
            let models = gemini_models_json(&config, endpoint);
            Json(json!({ "models": models })).into_response()
        }
        Method::GET => {
            let Some(model) = rest
                .strip_prefix("models/")
                .filter(|model| !model.is_empty() && !model.contains(':') && !model.contains('/'))
            else {
                return gemini_error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "not found");
            };
            if let Err(response) = authorize_request(&state, &headers, &endpoint_id) {
                return response;
            }
            let config = config_snapshot(&state);
            let endpoint = gemini_endpoint(&endpoint_id);
            match gemini_models_json(&config, endpoint)
                .into_iter()
                .find(|entry| entry["name"] == format!("models/{model}"))
            {
                Some(entry) => Json(entry).into_response(),
                None => gemini_error_response(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    &format!("models/{model} not found"),
                ),
            }
        }
        Method::POST => {
            let Some((model, action)) = split_gemini_model_action(rest) else {
                return gemini_error_response(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "unsupported Gemini model action",
                );
            };
            let api_key_context =
                match authorize_request_with_context(&state, &headers, &endpoint_id) {
                    Ok(context) => context,
                    Err(response) => return response,
                };
            let query = uri.query().map(ToString::to_string);
            let (body, body_len) =
                match read_json_request_with_size(&state, request.into_body()).await {
                    Ok(result) => result,
                    Err(response) => return response,
                };
            record_network_ingress(&state, &endpoint_id, body_len);
            let source_ip = extract_client_ip(&headers, Some(connect_info));
            let endpoint = gemini_endpoint(&endpoint_id);
            proxy_standard_request(
                state,
                api_key_context,
                headers,
                source_ip,
                body,
                query,
                endpoint,
                ProviderProtocol::Gemini,
                Some(&model),
                Some(action),
            )
            .await
        }
        _ => (StatusCode::METHOD_NOT_ALLOWED, "method not allowed").into_response(),
    }
}

fn gemini_endpoint(endpoint_id: &str) -> GatewayEndpoint<'_> {
    if endpoint_id == "gemini" {
        GatewayEndpoint::Gemini
    } else {
        GatewayEndpoint::Custom(endpoint_id)
    }
}

/// Splits `models/{model}:{action}` as it appears under `/v1beta/`.
fn split_gemini_model_action(rest: &str) -> Option<(String, &'static str)> {
    let model_part = rest.strip_prefix("models/")?;
    let (model, action) = model_part.rsplit_once(':')?;
    if model.is_empty() || model.contains('/') {
        return None;
    }
    let action = match action {
        "generateContent" => "generateContent",
        "streamGenerateContent" => "streamGenerateContent",
        "countTokens" => "countTokens",
        _ => return None,
    };
    Some((model.to_string(), action))
}

fn gemini_models_json(config: &GatewayConfig, endpoint: GatewayEndpoint<'_>) -> Vec<Value> {
    cc_gw_core::models::build_models_response_for_endpoint(
        config,
        endpoint,
        ProviderProtocol::Gemini,
    )
    .into_iter()
    .map(|entry| {
        json!({
            "name": format!("models/{}", entry.id),
            "displayName": entry.id,
            "supportedGenerationMethods": [
                "generateContent",
                "streamGenerateContent",
                "countTokens"
            ]
        })
    })
    .collect()
}

fn gemini_error_response(status: StatusCode, status_text: &str, message: &str) -> Response {
    (
        status,
        Json(json!({
            "error": {
                "code": status.as_u16(),
                "message": message,
                "status": status_text
            }
        })),
    )
        .into_response()
}

fn query_param(query: Option<&str>, name: &str) -> Option<String> {
    query?.trim_start_matches('?').split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim().to_string())
            .filter(|value| !value.is_empty())
    })
}

fn extract_requested_model(body: &Value) -> Option<&str> {
    body.get("model").and_then(Value::as_str)
}

fn extract_thinking(body: &Value) -> bool {
    match body.get("thinking") {
        Some(Value::Bool(value)) => *value,
        Some(Value::Object(map)) => !map.is_empty(),
        Some(Value::String(text)) => !text.trim().is_empty(),
        _ => false,
    }
}

fn thinking_explicitly_enabled(body: &Value) -> bool {
    match body.get("thinking") {
        Some(Value::Bool(value)) => *value,
        Some(Value::Object(map)) => map
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|value| value == "enabled"),
        Some(Value::String(text)) => text.trim().eq_ignore_ascii_case("enabled"),
        _ => false,
    }
}

fn provider_type_name(provider: &cc_gw_core::config::ProviderConfig) -> &str {
    provider.provider_type.as_deref().unwrap_or("openai")
}

fn provider_supports_tools(provider_type: &str) -> bool {
    provider_type != "custom"
}

fn provider_supports_metadata(provider_type: &str) -> bool {
    provider_type != "custom"
}

/// Official OpenAI is identified by the upstream host — not by
/// `provider_type == "openai"`, which third-party compatible providers also
/// use. Only the official host (and its regional subdomains) gets the strict
/// model-capability contract; everything else may implement its own rules.
fn is_official_openai_base_url(base_url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(base_url) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    host.eq_ignore_ascii_case("api.openai.com")
        || host.to_ascii_lowercase().ends_with(".api.openai.com")
}

/// Rollback switch for the GPT-6.2+ system-prompt placement change. Enabled by
/// default; set `CC_GW_RESPONSES_DEVELOPER_INSTRUCTIONS=0` to fall back to
/// top-level `instructions` without rebuilding.
fn responses_developer_instructions_enabled() -> bool {
    match std::env::var("CC_GW_RESPONSES_DEVELOPER_INSTRUCTIONS") {
        Ok(value) => !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        ),
        Err(_) => true,
    }
}

/// Opt-in override for compatible third-party Responses endpoints (for example
/// a relay that forwards official GPT-6.2). Official OpenAI hosts enable the
/// developer-message placement automatically; this switch exists so an
/// operator can test/verify the cache path against a known-compatible proxy
/// without pretending its base URL is `api.openai.com`. Default off.
fn responses_developer_instructions_forced() -> bool {
    matches!(
        std::env::var("CC_GW_RESPONSES_DEVELOPER_INSTRUCTIONS_FORCE")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "on" | "yes"
    )
}

/// Classify an OpenAI-protocol target for capability normalization. The
/// gateway learns nothing about third-party upstreams that receive a native
/// same-protocol request, so those pass through untouched; converted bodies
/// carry a reasoning parameter the gateway authored and are normalized.
fn openai_target_policy(
    base_url: &str,
    request_protocol: ProviderProtocol,
    target_protocol: ProviderProtocol,
) -> OpenAiTargetPolicy {
    if target_protocol == ProviderProtocol::AnthropicMessages {
        return OpenAiTargetPolicy::Converted;
    }
    if is_official_openai_base_url(base_url) {
        return OpenAiTargetPolicy::Official;
    }
    if request_protocol == target_protocol {
        OpenAiTargetPolicy::NativePassthrough
    } else {
        OpenAiTargetPolicy::Converted
    }
}

fn remove_top_level_key(body: &mut Value, key: &str) {
    if let Some(object) = body.as_object_mut() {
        object.remove(key);
    }
}

fn append_text_with_spacing(target: &mut String, text: &str) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    if !target.is_empty() {
        target.push_str("\n\n");
    }
    target.push_str(trimmed);
}

fn stringify_value(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        _ => serde_json::to_string(value).unwrap_or_default(),
    }
}

fn summarize_tool_messages_for_custom_provider(body: &mut Value) {
    let Some(messages) = body.get("messages").and_then(Value::as_array).cloned() else {
        return;
    };

    let mut next_messages = Vec::with_capacity(messages.len());
    for message in messages {
        let Some(object) = message.as_object() else {
            next_messages.push(message);
            continue;
        };
        let role = object.get("role").and_then(Value::as_str).unwrap_or("");
        let mut next = object.clone();

        match role {
            "tool" => {
                let mut content = String::new();
                if let Some(name) = object.get("name").and_then(Value::as_str) {
                    append_text_with_spacing(&mut content, name);
                }
                if let Some(tool_output) = object.get("content") {
                    append_text_with_spacing(&mut content, &stringify_value(tool_output));
                }
                next_messages.push(json!({
                    "role": "user",
                    "content": content
                }));
            }
            "assistant" => {
                let mut content = object
                    .get("content")
                    .map(stringify_value)
                    .unwrap_or_default();
                for tool_call in object
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let name = tool_call
                        .get("function")
                        .and_then(|value| value.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("tool");
                    let args = tool_call
                        .get("function")
                        .and_then(|value| value.get("arguments"))
                        .and_then(Value::as_str)
                        .unwrap_or("{}");
                    let summary = format!("Requested tool {name}\n{args}");
                    append_text_with_spacing(&mut content, &summary);
                }
                next.remove("tool_calls");
                next.remove("reasoning_content");
                next.insert("content".to_string(), Value::String(content));
                next_messages.push(Value::Object(next));
            }
            _ => next_messages.push(Value::Object(next)),
        }
    }

    if let Some(object) = body.as_object_mut() {
        object.insert("messages".to_string(), Value::Array(next_messages));
    }
}

fn downgrade_openai_chat_body_for_compatibility(body: &mut Value) {
    downgrade_openai_chat_body_for_tool_history_compatibility(body);
    remove_top_level_key(body, "tools");
}

fn downgrade_openai_chat_body_for_tool_history_compatibility(body: &mut Value) {
    remove_top_level_key(body, "tool_choice");
    remove_top_level_key(body, "metadata");
    remove_top_level_key(body, "parallel_tool_calls");
    if let Some(object) = body.as_object_mut() {
        if object.get("max_tokens").is_none() {
            if let Some(value) = object.get("max_completion_tokens").cloned() {
                object.insert("max_tokens".to_string(), value);
            }
        }
        object.remove("max_completion_tokens");
    }
    summarize_tool_messages_for_custom_provider(body);
}

fn downgrade_openai_chat_body_for_custom_provider(body: &mut Value) {
    downgrade_openai_chat_body_for_compatibility(body);
}

fn summarize_response_input_items_for_custom_provider(body: &mut Value) {
    let Some(items) = body.get("input").and_then(Value::as_array).cloned() else {
        return;
    };

    let mut next_items = Vec::with_capacity(items.len());
    for item in items {
        let Some(object) = item.as_object() else {
            next_items.push(item);
            continue;
        };

        match object.get("type").and_then(Value::as_str) {
            Some("function_call_output") => {
                let mut content = String::new();
                if let Some(call_id) = object.get("call_id").and_then(Value::as_str) {
                    append_text_with_spacing(&mut content, call_id);
                }
                if let Some(output) = object.get("output") {
                    append_text_with_spacing(&mut content, &stringify_value(output));
                }
                next_items.push(json!({
                    "type": "message",
                    "role": "user",
                    "content": [{
                        "type": "input_text",
                        "text": content
                    }]
                }));
            }
            Some("function_call") => {
                let name = object.get("name").and_then(Value::as_str).unwrap_or("tool");
                let arguments = object
                    .get("arguments")
                    .map(stringify_value)
                    .unwrap_or_else(|| "{}".to_string());
                next_items.push(json!({
                    "type": "message",
                    "role": "assistant",
                    "content": [{
                        "type": "output_text",
                        "text": format!("Requested tool {name}\n{arguments}")
                    }]
                }));
            }
            Some("message") => {
                let role = object.get("role").and_then(Value::as_str).unwrap_or("user");
                let mut content = String::new();
                for part in object
                    .get("content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    match part.get("type").and_then(Value::as_str) {
                        Some("input_text") | Some("output_text") | Some("text") => {
                            let text = part.get("text").and_then(Value::as_str).unwrap_or_default();
                            append_text_with_spacing(&mut content, text);
                        }
                        Some("function_call") | Some("tool_use") => {
                            let name = part.get("name").and_then(Value::as_str).unwrap_or("tool");
                            let arguments = part
                                .get("arguments")
                                .or_else(|| part.get("input"))
                                .map(stringify_value)
                                .unwrap_or_else(|| "{}".to_string());
                            append_text_with_spacing(
                                &mut content,
                                &format!("Requested tool {name}\n{arguments}"),
                            );
                        }
                        Some("function_call_output") => {
                            let output =
                                part.get("output").map(stringify_value).unwrap_or_default();
                            append_text_with_spacing(&mut content, &output);
                        }
                        _ => {}
                    }
                }
                next_items.push(json!({
                    "type": "message",
                    "role": role,
                    "content": [{
                        "type": if role == "assistant" { "output_text" } else { "input_text" },
                        "text": content
                    }]
                }));
            }
            _ => next_items.push(Value::Object(object.clone())),
        }
    }

    if let Some(object) = body.as_object_mut() {
        object.insert("input".to_string(), Value::Array(next_items));
    }
}

fn downgrade_openai_responses_body_for_custom_provider(body: &mut Value) {
    remove_top_level_key(body, "tools");
    remove_top_level_key(body, "tool_choice");
    remove_top_level_key(body, "metadata");
    remove_top_level_key(body, "parallel_tool_calls");
    summarize_response_input_items_for_custom_provider(body);
}

fn downgrade_openai_responses_body_for_tool_history_compatibility(body: &mut Value) {
    remove_top_level_key(body, "tool_choice");
    remove_top_level_key(body, "metadata");
    remove_top_level_key(body, "parallel_tool_calls");
    summarize_response_input_items_for_custom_provider(body);
}

/// Insert the gateway-derived cache key without ever overriding a key the
/// client authored. Only the Responses API defines this field.
fn apply_prompt_cache_key(
    body: &mut Value,
    target_protocol: ProviderProtocol,
    prompt_cache_key: Option<&str>,
) {
    if target_protocol != ProviderProtocol::OpenAiResponses {
        return;
    }
    let Some(prompt_cache_key) = prompt_cache_key else {
        return;
    };
    if let Some(object) = body.as_object_mut() {
        object
            .entry("prompt_cache_key".to_string())
            .or_insert_with(|| json!(prompt_cache_key));
    }
}

fn build_request_body_for_target(
    original_body: &Value,
    request_protocol: ProviderProtocol,
    target_protocol: ProviderProtocol,
    // Provider identity now travels inside `reasoning_context`; kept in the
    // signature for call-site readability and future non-signature uses.
    _provider_id: &str,
    provider_type: &str,
    provider_base_url: &str,
    target_model: &str,
    compatibility_enabled: bool,
    stream_usage: bool,
    reasoning_context: Option<&ReasoningSignatureContext>,
) -> Value {
    let native_responses = provider_type == "openai-responses";
    let target_policy = openai_target_policy(&provider_base_url, request_protocol, target_protocol);
    let mut converted = match (request_protocol, target_protocol) {
        (ProviderProtocol::AnthropicMessages, ProviderProtocol::OpenAiChatCompletions) => {
            anthropic_request_to_openai_chat(original_body)
        }
        (ProviderProtocol::AnthropicMessages, ProviderProtocol::OpenAiResponses) => {
            // Only the official wire format is guaranteed to understand
            // `include`/`store`; compatible providers opt out so we never inject
            // unknown fields upstream.
            anthropic_request_to_openai_response_with_options(
                original_body,
                &OpenAiResponsesRequestOptions {
                    // The caller supplies the same signed context used on the
                    // response side; provider/model alone is not a credential
                    // scope when endpoint keys can switch the effective key.
                    reasoning_context: reasoning_context.cloned(),
                    include_encrypted_reasoning: native_responses,
                    store: native_responses.then_some(false),
                    // GPT-6.2+ bills top-level `instructions` as uncached
                    // input; keep reusable system prompts in the cacheable
                    // prefix. Limited to confirmed official targets.
                    system_as_developer_message: (target_policy == OpenAiTargetPolicy::Official
                        || responses_developer_instructions_forced())
                        && cc_gw_core::convert::openai_model_uses_cached_developer_instructions(
                            target_model,
                        )
                        && responses_developer_instructions_enabled(),
                },
            )
        }
        (ProviderProtocol::OpenAiChatCompletions, ProviderProtocol::AnthropicMessages) => {
            openai_chat_request_to_anthropic(original_body)
        }
        (ProviderProtocol::OpenAiResponses, ProviderProtocol::AnthropicMessages) => {
            openai_responses_request_to_anthropic(original_body)
        }
        // OpenAI Chat Completions and OpenAI Responses are not converted into
        // each other. Routing keeps an OpenAI client inside its own protocol
        // family, so these pairs are unreachable; if that invariant changes,
        // forwarding the original body is safer than a half conversion (the
        // streaming transformer already rejects them explicitly).
        (ProviderProtocol::OpenAiChatCompletions, ProviderProtocol::OpenAiResponses)
        | (ProviderProtocol::OpenAiResponses, ProviderProtocol::OpenAiChatCompletions) => {
            original_body.clone()
        }
        _ => original_body.clone(),
    };

    let same_protocol = request_protocol == target_protocol;

    // Applies to converted and same-protocol OpenAI traffic alike: normalize
    // metadata to the string map the API accepts, and drop fixed sampling when
    // an OpenAI reasoning model is asked to reason. Third-party native
    // passthrough is not rewritten — its capabilities are unknown and the
    // gateway did not author its reasoning parameter.
    //
    // Runs before the compatibility downgrades so their deliberate rewrites
    // (e.g. `max_completion_tokens` back to `max_tokens`) win instead of being
    // undone here.
    // Cross-protocol conversion authors the reasoning parameter. If the target
    // model has no confirmed ladder (third-party names, fine-tunes, Azure
    // deployment aliases), forwarding it would guess at an unsupported field;
    // drop it and keep the client's sampling parameters intact.
    if !same_protocol
        && target_protocol == ProviderProtocol::OpenAiChatCompletions
        && target_policy != OpenAiTargetPolicy::NativePassthrough
        && !cc_gw_core::convert::openai_model_supports_reasoning_effort(
            target_model,
            target_protocol,
        )
    {
        remove_top_level_key(&mut converted, "reasoning_effort");
        remove_top_level_key(&mut converted, "reasoning");
        // The converter also renames `max_tokens` to
        // `max_completion_tokens` for anything carrying `thinking`. Without a
        // confirmed reasoning model that rename is a guess too, and most
        // OpenAI-compatible endpoints only accept `max_tokens`; restore what
        // the client sent.
        if let Some(object) = converted.as_object_mut()
            && let Some(value) = object.remove("max_completion_tokens")
        {
            object.entry("max_tokens".to_string()).or_insert(value);
        }
    }
    normalize_openai_request_for_target(
        &mut converted,
        target_model,
        target_protocol,
        target_policy,
    );

    if compatibility_enabled && !same_protocol && !provider_supports_metadata(provider_type) {
        remove_top_level_key(&mut converted, "metadata");
    }

    if compatibility_enabled && !same_protocol && !provider_supports_tools(provider_type) {
        match target_protocol {
            ProviderProtocol::OpenAiChatCompletions => {
                downgrade_openai_chat_body_for_custom_provider(&mut converted);
            }
            ProviderProtocol::OpenAiResponses => {
                downgrade_openai_responses_body_for_custom_provider(&mut converted);
            }
            ProviderProtocol::AnthropicMessages => {}
            ProviderProtocol::Gemini => {}
        }
    }

    // `stream_options.include_usage` makes an OpenAI upstream emit a terminal
    // usage chunk so streamed tokens can be accounted for. It's an OpenAI-specific
    // extension though — some OpenAI-compatible upstreams (Aliyun MaaS, internal
    // proxies) reject or truncate the stream on seeing it, returning an empty
    // response. Default off (restores pre-0.9.0 behavior); providers whose
    // upstream supports it opt in via `streamUsage`.
    if stream_usage
        && request_protocol == ProviderProtocol::AnthropicMessages
        && matches!(target_protocol, ProviderProtocol::OpenAiChatCompletions)
        && converted.get("stream").and_then(Value::as_bool) == Some(true)
    {
        if let Some(obj) = converted.as_object_mut() {
            obj.insert(
                "stream_options".to_string(),
                serde_json::json!({ "include_usage": true }),
            );
        }
    }

    converted
}

fn retry_body_without_metadata_or_tool_choice(body: &Value) -> Option<Value> {
    let mut retry = body.clone();
    let before = serde_json::to_string(&retry).ok()?;
    remove_top_level_key(&mut retry, "metadata");
    remove_top_level_key(&mut retry, "tool_choice");
    let after = serde_json::to_string(&retry).ok()?;
    if before == after { None } else { Some(retry) }
}

/// Only structural request errors can be repaired by rewriting the request
/// body. Auth/billing/not-found/rate-limit responses and 5xx outages are
/// unrelated to the body shape, so a downgraded retry would add upstream cost
/// and latency; worse, a transient failure that recovers on the retry would
/// permanently cache the lossy mode. Those statuses fall through to the
/// existing aggregate trigger/failover handling untouched.
fn is_openai_compatibility_retryable_status(status: u16) -> bool {
    matches!(status, 400 | 422)
}

fn openai_compatibility_cache_key(
    provider_id: &str,
    base_url: &str,
    target_protocol: ProviderProtocol,
    model_id: &str,
    declares_tools: bool,
    uses_reasoning_tokens: bool,
    config_revision: u64,
) -> String {
    let protocol = provider_protocol_name(target_protocol);
    let tools = if declares_tools { "tools" } else { "no-tools" };
    let reasoning = if uses_reasoning_tokens {
        "reasoning"
    } else {
        "no-reasoning"
    };
    // The base URL and config revision are part of the identity: a learned
    // mode must not leak across providers that happen to share an id, and a
    // provider edit (new URL/credentials/model) must invalidate it immediately.
    format!(
        "{provider_id}:{base_url}:{protocol}:{model_id}:{tools}:{reasoning}:rev{config_revision}"
    )
}

/// Build the signed reasoning-signature context for one resolved candidate.
/// The request converter and the response converter must receive the exact
/// same context, otherwise a signature issued on the response cannot be
/// replayed (scope mismatch) on the next request.
fn reasoning_signature_context_for(
    state: &AppState,
    target: &cc_gw_core::routing::RouteTarget,
    target_protocol: ProviderProtocol,
    client_key_id: i64,
) -> ReasoningSignatureContext {
    let scope = ReasoningSignatureScope::new(
        &target.provider_id,
        &target.model_id,
        provider_protocol_name(target_protocol),
        target.provider.api_key.as_deref(),
        client_key_id,
        &target.provider.base_url,
    );
    ReasoningSignatureContext::signed(Arc::clone(&state.reasoning_signature_key), scope)
}

fn provider_protocol_name(protocol: ProviderProtocol) -> &'static str {
    match protocol {
        ProviderProtocol::OpenAiChatCompletions => "openai-chat",
        ProviderProtocol::OpenAiResponses => "openai-responses",
        ProviderProtocol::AnthropicMessages => "anthropic",
        ProviderProtocol::Gemini => "gemini",
    }
}

fn cached_openai_compatibility_mode(
    state: &AppState,
    provider_id: &str,
    base_url: &str,
    target_protocol: ProviderProtocol,
    model_id: &str,
    declares_tools: bool,
    uses_reasoning_tokens: bool,
    config_revision: u64,
) -> OpenAiCompatibilityMode {
    let key = openai_compatibility_cache_key(
        provider_id,
        base_url,
        target_protocol,
        model_id,
        declares_tools,
        uses_reasoning_tokens,
        config_revision,
    );
    state
        .openai_compatibility_modes
        .lock()
        .ok()
        .and_then(|entries| entries.get(&key).copied())
        .unwrap_or(OpenAiCompatibilityMode::Standard)
}

fn remember_openai_compatibility_mode(
    state: &AppState,
    provider_id: &str,
    base_url: &str,
    target_protocol: ProviderProtocol,
    model_id: &str,
    declares_tools: bool,
    uses_reasoning_tokens: bool,
    config_revision: u64,
    mode: OpenAiCompatibilityMode,
) {
    if mode == OpenAiCompatibilityMode::Standard {
        return;
    }
    let key = openai_compatibility_cache_key(
        provider_id,
        base_url,
        target_protocol,
        model_id,
        declares_tools,
        uses_reasoning_tokens,
        config_revision,
    );
    if let Ok(mut entries) = state.openai_compatibility_modes.lock() {
        entries.insert(key, mode);
    }
}

fn openai_compatibility_mode_rank(mode: OpenAiCompatibilityMode) -> usize {
    match mode {
        OpenAiCompatibilityMode::Standard => 0,
        OpenAiCompatibilityMode::StripMetadataAndToolChoice => 1,
        OpenAiCompatibilityMode::ToolHistoryCompatibility => 2,
        OpenAiCompatibilityMode::Compatibility => 3,
    }
}

fn openai_compatibility_mode_name(mode: OpenAiCompatibilityMode) -> &'static str {
    match mode {
        OpenAiCompatibilityMode::Standard => "standard",
        OpenAiCompatibilityMode::StripMetadataAndToolChoice => "strip-metadata-tool-choice",
        OpenAiCompatibilityMode::ToolHistoryCompatibility => "tool-history-compatibility",
        OpenAiCompatibilityMode::Compatibility => "compatibility",
    }
}

fn openai_request_declares_tools(body: &Value, target_protocol: ProviderProtocol) -> bool {
    match target_protocol {
        ProviderProtocol::OpenAiChatCompletions | ProviderProtocol::OpenAiResponses => body
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|tools| !tools.is_empty()),
        ProviderProtocol::AnthropicMessages => false,
        ProviderProtocol::Gemini => false,
    }
}

fn openai_request_uses_reasoning_tokens(body: &Value, target_protocol: ProviderProtocol) -> bool {
    match target_protocol {
        ProviderProtocol::OpenAiChatCompletions => body.get("max_completion_tokens").is_some(),
        ProviderProtocol::OpenAiResponses => {
            body.get("reasoning").is_some()
                || body
                    .get("input")
                    .and_then(Value::as_array)
                    .is_some_and(|items| {
                        items.iter().any(|item| {
                            item.get("type").and_then(Value::as_str) == Some("reasoning")
                                || item
                                    .get("summary")
                                    .and_then(Value::as_array)
                                    .is_some_and(|summary| !summary.is_empty())
                                || item.get("content").and_then(Value::as_array).is_some_and(
                                    |content| {
                                        content.iter().any(|part| {
                                            part.get("type").and_then(Value::as_str)
                                                == Some("reasoning_text")
                                        })
                                    },
                                )
                                || item.get("reasoning_content").is_some()
                                || item.get("content").and_then(Value::as_array).is_some_and(
                                    |content| {
                                        content.iter().any(|part| {
                                            part.get("type").and_then(Value::as_str)
                                                == Some("reasoning")
                                        })
                                    },
                                )
                        })
                    })
        }
        ProviderProtocol::AnthropicMessages => false,
        ProviderProtocol::Gemini => false,
    }
}

fn apply_openai_compatibility_mode(
    body: &Value,
    target_protocol: ProviderProtocol,
    mode: OpenAiCompatibilityMode,
) -> Value {
    match mode {
        OpenAiCompatibilityMode::Standard => body.clone(),
        OpenAiCompatibilityMode::StripMetadataAndToolChoice => {
            retry_body_without_metadata_or_tool_choice(body).unwrap_or_else(|| body.clone())
        }
        OpenAiCompatibilityMode::ToolHistoryCompatibility => {
            let mut retry = body.clone();
            match target_protocol {
                ProviderProtocol::OpenAiChatCompletions => {
                    downgrade_openai_chat_body_for_tool_history_compatibility(&mut retry);
                }
                ProviderProtocol::OpenAiResponses => {
                    downgrade_openai_responses_body_for_tool_history_compatibility(&mut retry);
                }
                ProviderProtocol::AnthropicMessages => {}
                ProviderProtocol::Gemini => {}
            }
            retry
        }
        OpenAiCompatibilityMode::Compatibility => {
            let mut retry = body.clone();
            match target_protocol {
                ProviderProtocol::OpenAiChatCompletions => {
                    downgrade_openai_chat_body_for_compatibility(&mut retry);
                }
                ProviderProtocol::OpenAiResponses => {
                    downgrade_openai_responses_body_for_custom_provider(&mut retry);
                }
                ProviderProtocol::AnthropicMessages => {}
                ProviderProtocol::Gemini => {}
            }
            retry
        }
    }
}

fn retry_bodies_for_openai_compatibility(
    body: &Value,
    target_protocol: ProviderProtocol,
    current_mode: OpenAiCompatibilityMode,
    current_body: &Value,
) -> Vec<(OpenAiCompatibilityMode, Value)> {
    let mut retries = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let declares_tools = openai_request_declares_tools(body, target_protocol);
    if let Ok(serialized) = serde_json::to_string(current_body) {
        seen.insert(serialized);
    }

    let mut modes = vec![OpenAiCompatibilityMode::StripMetadataAndToolChoice];
    if declares_tools {
        modes.push(OpenAiCompatibilityMode::ToolHistoryCompatibility);
    }
    if !declares_tools {
        modes.push(OpenAiCompatibilityMode::Compatibility);
    }

    for mode in modes {
        if openai_compatibility_mode_rank(mode) <= openai_compatibility_mode_rank(current_mode) {
            continue;
        }
        let retry = apply_openai_compatibility_mode(body, target_protocol, mode);
        if let Ok(serialized) = serde_json::to_string(&retry) {
            if seen.insert(serialized) {
                retries.push((mode, retry));
            }
        }
    }

    retries
}

fn routing_config_for_endpoint<'a>(
    config: &'a GatewayConfig,
    endpoint: GatewayEndpoint<'_>,
    protocol: ProviderProtocol,
) -> Option<&'a cc_gw_core::config::EndpointRoutingConfig> {
    let _ = protocol;
    match endpoint {
        GatewayEndpoint::Anthropic => config.endpoint_routing.get("anthropic"),
        GatewayEndpoint::OpenAi => config.endpoint_routing.get("openai"),
        GatewayEndpoint::Gemini => config.endpoint_routing.get("gemini"),
        // Keep in sync with cc_gw_core::routing::endpoint_routing: custom
        // endpoints never inherit the global protocol routing table.
        GatewayEndpoint::Custom(id) => config
            .custom_endpoints
            .iter()
            .find(|item| item.id == id)
            .and_then(|item| item.routing.as_ref())
            .or_else(|| config.endpoint_routing.get(id)),
    }
}

fn openai_compatibility_enabled_for_endpoint(
    config: &GatewayConfig,
    endpoint: GatewayEndpoint<'_>,
    protocol: ProviderProtocol,
) -> bool {
    routing_config_for_endpoint(config, endpoint, protocol)
        .and_then(|routing| routing.compatibility.as_ref())
        .is_some_and(|compatibility| compatibility.enabled)
}

fn target_uses_non_stream_via_stream(provider: &ProviderConfig, model_id: &str) -> bool {
    provider
        .models
        .iter()
        .find(|model| model.id == model_id)
        .and_then(|model| model.non_stream_via_stream)
        .or(provider.non_stream_via_stream)
        .unwrap_or(false)
}

fn is_claude_code_auto_mode_classifier_request(protocol: ProviderProtocol, body: &Value) -> bool {
    if protocol != ProviderProtocol::AnthropicMessages {
        return false;
    }
    let max_tokens = body.get("max_tokens").and_then(Value::as_u64);
    if max_tokens != Some(64) {
        return false;
    }
    if body
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| !tools.is_empty())
    {
        return false;
    }
    if body
        .get("thinking")
        .and_then(|thinking| thinking.get("type"))
        .and_then(Value::as_str)
        != Some("disabled")
    {
        return false;
    }
    let stops_at_block = body
        .get("stop_sequences")
        .and_then(Value::as_array)
        .is_some_and(|items| items.iter().any(|item| item.as_str() == Some("</block>")));
    if !stops_at_block {
        return false;
    }
    match body.get("system") {
        Some(Value::String(text)) => {
            text.contains("security monitor for autonomous AI coding agents")
        }
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .any(|text| text.contains("security monitor for autonomous AI coding agents")),
        _ => false,
    }
}

fn strip_anthropic_thinking_blocks(response: &mut Value, allow_text_fallback: bool) {
    let Some(content) = response.get_mut("content").and_then(Value::as_array_mut) else {
        return;
    };
    let mut fallback_text = Vec::new();
    if allow_text_fallback {
        for block in content.iter() {
            match block.get("type").and_then(Value::as_str) {
                Some("thinking") => {
                    if let Some(text) = block.get("thinking").and_then(Value::as_str) {
                        if !text.trim().is_empty() {
                            fallback_text.push(text.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
    }
    content.retain(|block| {
        !matches!(
            block.get("type").and_then(Value::as_str),
            Some("thinking" | "redacted_thinking")
        )
    });
    if content.is_empty() && allow_text_fallback && !fallback_text.is_empty() {
        content.push(json!({
            "type": "text",
            "text": fallback_text.join("\n")
        }));
    }
}

pub(super) async fn proxy_standard_request(
    state: AppState,
    api_key_context: cc_gw_core::api_keys::ResolvedApiKey,
    headers: HeaderMap,
    source_ip: Option<String>,
    body: Value,
    query: Option<String>,
    endpoint: GatewayEndpoint<'_>,
    protocol: ProviderProtocol,
    // Gemini carries the requested model and action in the URL path rather
    // than the body; other protocols pass `None`.
    requested_model_override: Option<&str>,
    gemini_action: Option<&str>,
) -> Response {
    let started_at = chrono::Utc::now().timestamp_millis();
    let started_instant = std::time::Instant::now();
    let endpoint_id = endpoint_name(endpoint, protocol);
    let network_recorder = NetworkByteRecorder::new(&state, &endpoint_id);
    let user_agent = header_value(&headers, header::USER_AGENT.as_str());
    let client_kind = infer_client_kind(&headers, user_agent.as_deref(), protocol);
    let session_id = extract_request_session_id(&body, &headers);

    // Atomically check per-key concurrency limit and create the activity guard
    let activity_guard = match RequestActivityGuard::try_new_with_concurrency_check(
        &state,
        endpoint_id.clone(),
        source_ip.clone(),
        session_id.clone(),
        Some(api_key_context.id),
        api_key_context.max_concurrency,
        client_kind.clone(),
    ) {
        Ok(guard) => guard,
        Err(current) => {
            let max = api_key_context.max_concurrency.unwrap();
            record_and_broadcast_event(
                &state,
                RecordEventInput {
                    event_type: "api_key_concurrency_rejected".to_string(),
                    level: Some("warn".to_string()),
                    source: Some("auth".to_string()),
                    title: Some("API key concurrency limit exceeded".to_string()),
                    message: Some(format!(
                        "Request rejected: API key {} exceeded max concurrency of {}",
                        api_key_context.name, max
                    )),
                    api_key_id: Some(api_key_context.id),
                    api_key_name: Some(api_key_context.name.clone()),
                    endpoint: Some(endpoint_id.clone()),
                    ip_address: source_ip.clone(),
                    user_agent: user_agent.clone(),
                    details: Some(json!({
                        "maxConcurrency": max,
                        "currentCount": current
                    })),
                    ..RecordEventInput::default()
                },
            );
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({
                    "error": {
                        "code": "concurrency_limit_exceeded",
                        "message": format!(
                            "API key has reached its maximum concurrency limit of {}",
                            max
                        )
                    }
                })),
            )
                .into_response();
        }
    };
    let encrypted_api_key_value = if api_key_context.provided_key.is_empty() {
        None
    } else {
        encrypt_secret(&state.paths.home_dir, &api_key_context.provided_key).ok()
    };
    let (config, config_revision) = config_snapshot_with_revision(&state);
    let request_payload_storage = request_payload_storage_enabled(&config);
    let mut client_request_payload = if request_payload_storage {
        serde_json::to_string(&body).ok()
    } else {
        None
    };

    let requested_model = requested_model_override.or_else(|| extract_requested_model(&body));
    let plan = match resolve_route_plan(
        &config,
        endpoint,
        protocol,
        &body,
        requested_model,
        extract_thinking(&body),
    ) {
        Ok(plan) => plan,
        Err(error) => {
            return json_response_with_network(
                &state,
                &endpoint_id,
                StatusCode::BAD_REQUEST,
                &json!({
                    "error": {
                        "message": error.to_string()
                    }
                }),
            );
        }
    };

    // Request-wide values that do not depend on the resolved candidate.
    // Gemini's body carries no `stream` field; the route action decides.
    let stream = match gemini_action {
        Some("streamGenerateContent") => true,
        Some(_) => false,
        None => body.get("stream").and_then(Value::as_bool).unwrap_or(false),
    };
    let endpoint_compatibility_enabled =
        openai_compatibility_enabled_for_endpoint(&config, endpoint, protocol);
    let sanitize_classifier_response = is_claude_code_auto_mode_classifier_request(protocol, &body);
    let emit_anthropic_reasoning =
        protocol != ProviderProtocol::AnthropicMessages || thinking_explicitly_enabled(&body);
    let allow_anthropic_reasoning_fallback = !sanitize_classifier_response;
    let upstream_timeout = (!stream).then_some(UPSTREAM_NON_STREAM_TIMEOUT);
    // Streaming attempts get a separate time-to-first-byte guard: headers are
    // expected before generation starts, and the aggregate failover loop is
    // serial. Non-streaming attempts (including non-stream-via-stream) keep
    // only the whole-request timeout above because their headers legitimately
    // arrive after the full body has been generated.
    let upstream_response_header_timeout = stream.then(upstream_response_header_timeout).flatten();
    let upstream_query = query.clone();

    // Serial failover across the route's candidate chain. Non-aggregated
    // routes always carry exactly one candidate and hit the `is_last` path
    // everywhere, so their behavior matches the previous single-target flow:
    // trigger statuses pass through untouched, RPM rejections answer 429
    // immediately, and only the health-registry bookkeeping is new (and
    // invisible to the direct request itself).
    let total_candidates = plan.candidates.len();
    let failover_policy = plan.failover;
    let direct_policy = FailoverPolicy::default();

    let mut attempts: Vec<FailoverAttempt> = Vec::new();
    let mut last_rate_rejection: Option<RateRejection> = None;
    let mut shortest_cooldown_ms: Option<i64> = None;
    let mut terminal_transport: Option<TransportFailure> = None;
    let mut terminal_response: Option<(SelectedCandidate, reqwest::Response)> = None;
    let mut selected: Option<(SelectedCandidate, reqwest::Response)> = None;

    // Created lazily before the first forwarded attempt so requests turned
    // away before any forward (RPM / all-cooling) keep having no log row,
    // matching the pre-failover RPM rejection behavior.
    let mut request_log_id: Option<i64> = None;
    let mut request_log_finalizer: Option<RequestLogFinalizer> = None;

    for (index, target) in plan.candidates.iter().enumerate() {
        let is_last = index + 1 == total_candidates;
        let policy = failover_policy.as_ref().unwrap_or(&direct_policy);
        let backend_key = backend_key(&target.provider_id, &target.model_id);

        // Cooling backends are skipped on aggregated routes only; direct
        // routes never skip, though their failures still feed the registry.
        if failover_policy.is_some()
            && let Some(remaining_ms) = state
                .backend_health
                .cooldown_remaining(&backend_key, now_millis())
        {
            shortest_cooldown_ms = Some(shortest_cooldown_ms.unwrap_or(i64::MAX).min(remaining_ms));
            attempts.push(FailoverAttempt {
                provider_id: target.provider_id.clone(),
                model_id: target.model_id.clone(),
                outcome: FAILOVER_SKIPPED_COOLDOWN,
                status: None,
                error: None,
                latency_ms: 0,
                detail: Some(json!({ "cooldownRemainingMs": remaining_ms })),
            });
            continue;
        }

        // Hold-and-wait RPM admission: queue the request when the provider's
        // per-minute cap is reached instead of letting the upstream answer 429
        // (which clients tend to retry immediately, feeding a 429 storm).
        // Non-final candidates only wait a short grace so a busy preferred
        // backend fails over quickly instead of queueing for its full
        // max-wait; the final candidate keeps the full hold-and-wait contract.
        // A rejection is a local admission decision, not a backend failure,
        // so it never feeds the health registry.
        let rpm_limit = target.provider.rpm_limit.unwrap_or(0);
        let configured_wait = std::time::Duration::from_secs(
            target
                .provider
                .rpm_max_wait_seconds
                .unwrap_or(DEFAULT_RPM_MAX_WAIT_SECONDS),
        );
        let rpm_max_wait = if is_last {
            configured_wait
        } else {
            configured_wait.min(FAILOVER_CANDIDATE_RPM_MAX_WAIT)
        };
        if rpm_limit > 0
            && let AcquireOutcome::Rejected { retry_after } = state
                .provider_rate_limiter
                .acquire(&target.provider_id, rpm_limit, rpm_max_wait)
                .await
        {
            let retry_after_seconds =
                (retry_after.as_secs() + u64::from(retry_after.subsec_millis() > 0)).max(1);
            attempts.push(FailoverAttempt {
                provider_id: target.provider_id.clone(),
                model_id: target.model_id.clone(),
                outcome: FAILOVER_RATE_LIMITED,
                status: None,
                error: None,
                latency_ms: 0,
                detail: Some(json!({
                    "rpmLimit": rpm_limit,
                    "retryAfterSeconds": retry_after_seconds
                })),
            });
            last_rate_rejection = Some(RateRejection {
                provider_id: target.provider_id.clone(),
                rpm_limit,
                retry_after_seconds,
            });
            continue;
        }

        // The first candidate that actually forwards creates the request log
        // row (carrying that first attempted backend), so every later fail
        // path has a row to finalize. The actually-serving backend is
        // rewritten at finalize time via `RequestLogUpdate`.
        if request_log_id.is_none() {
            // The row insert is on the hot path but must complete before the
            // request is forwarded: later finalization and payload writes key
            // off this id. Run it on the shared blocking pool and keep the
            // request flowing even if logging fails (telemetry must never
            // change the client-visible outcome).
            let db_path = state.paths.db_path.clone();
            let input = RequestLogInput {
                timestamp: started_at,
                session_id: session_id.clone(),
                source_ip: source_ip.clone(),
                client_kind: Some(client_kind.clone()),
                user_agent: user_agent.as_deref().map(truncate_user_agent),
                endpoint: endpoint_id.clone(),
                provider: target.provider_id.clone(),
                model: target.model_id.clone(),
                client_model: requested_model.map(ToString::to_string),
                stream,
                api_key_id: Some(api_key_context.id),
                api_key_name: Some(api_key_context.name.clone()),
                api_key_value: encrypted_api_key_value.clone(),
            };
            match state
                .blocking
                .run("insert_request_log", move || {
                    insert_request_log(&db_path, &input)
                })
                .await
            {
                Ok(Ok(log_id)) => request_log_id = Some(log_id),
                Ok(Err(error)) => {
                    tracing::warn!(error = %error, "failed to insert request log");
                }
                Err(error) => {
                    tracing::warn!(error = %error, "failed to insert request log");
                }
            }
            request_log_finalizer = request_log_id.map(|log_id| {
                RequestLogFinalizer::new(
                    state.paths.db_path.clone(),
                    log_id,
                    started_instant,
                    state.blocking.clone(),
                    state.telemetry.clone(),
                )
            });
            if let (Some(log_id), true) = (request_log_id, request_payload_storage) {
                // Diagnostic body capture: compress in the background so the
                // request is not delayed and max payload size stays bounded.
                let db_path = state.paths.db_path.clone();
                let payload = client_request_payload.take();
                let _ = state
                    .telemetry
                    .enqueue("upsert_client_request_payload", move || {
                        upsert_request_payload(
                            &db_path,
                            log_id,
                            &LogPayloadUpdate {
                                client_request: payload.as_deref(),
                                ..LogPayloadUpdate::default()
                            },
                        )
                        .map_err(|error| error.to_string())
                    });
            }
        }

        // Per-candidate derivation: protocol inference, request conversion
        // and compat-mode learning are all keyed to the provider.
        let provider_type = provider_type_name(&target.provider);
        let target_protocol = infer_target_protocol(&target.provider, protocol);
        // Gemini is native-passthrough-only: no request converter produces or
        // consumes it, so a mixed pair must fail loudly instead of forwarding
        // a body the upstream cannot parse.
        if (protocol == ProviderProtocol::Gemini) != (target_protocol == ProviderProtocol::Gemini) {
            return json_response_with_network(
                &state,
                &endpoint_id,
                StatusCode::BAD_REQUEST,
                &json!({
                    "error": {
                        "message": format!(
                            "Gemini 原生透传仅支持 Gemini 上游：请求协议 {} 无法路由到 Provider {}",
                            provider_protocol_name(protocol),
                            target.provider_id
                        ),
                        "status": "FAILED_PRECONDITION"
                    }
                }),
            );
        }
        // One signed context per candidate: failover may land on a different
        // provider/model/upstream credential, so signatures must not validate
        // across candidates.
        let reasoning_context =
            reasoning_signature_context_for(&state, target, target_protocol, api_key_context.id);
        // Scoped to the downstream key, provider, model, target protocol and
        // effective upstream credential so tenants never share a cache
        // namespace. Opt-in per provider: unknown upstreams may reject the
        // field.
        let prompt_cache_key = (target_protocol == ProviderProtocol::OpenAiResponses
            && target.provider.prompt_cache_key_enabled())
        .then(|| {
            cc_gw_core::convert::prompt_cache_key_for_scope(
                api_key_context.id,
                &target.provider_id,
                &target.model_id,
                provider_protocol_name(target_protocol),
                target.provider.api_key.as_deref(),
                &target.provider.base_url,
            )
        });
        let mut converted_request_body = build_request_body_for_target(
            &body,
            protocol,
            target_protocol,
            &target.provider_id,
            provider_type,
            &target.provider.base_url,
            &target.model_id,
            endpoint_compatibility_enabled,
            target.provider.stream_usage.unwrap_or(false),
            Some(&reasoning_context),
        );
        apply_prompt_cache_key(
            &mut converted_request_body,
            target_protocol,
            prompt_cache_key.as_deref(),
        );
        let cross_protocol = !matches!(
            (protocol, target_protocol),
            (
                ProviderProtocol::AnthropicMessages,
                ProviderProtocol::AnthropicMessages
            ) | (
                ProviderProtocol::OpenAiChatCompletions,
                ProviderProtocol::OpenAiChatCompletions
            ) | (
                ProviderProtocol::OpenAiResponses,
                ProviderProtocol::OpenAiResponses
            ) | (ProviderProtocol::Gemini, ProviderProtocol::Gemini)
        );
        let request_declares_tools =
            openai_request_declares_tools(&converted_request_body, target_protocol);
        let request_uses_reasoning_tokens =
            openai_request_uses_reasoning_tokens(&converted_request_body, target_protocol);
        let openai_compatibility_enabled = endpoint_compatibility_enabled && cross_protocol;
        let openai_compatibility_mode = if openai_compatibility_enabled
            && matches!(
                target_protocol,
                ProviderProtocol::OpenAiChatCompletions | ProviderProtocol::OpenAiResponses
            ) {
            let cached = cached_openai_compatibility_mode(
                &state,
                &target.provider_id,
                &target.provider.base_url,
                target_protocol,
                &target.model_id,
                request_declares_tools,
                request_uses_reasoning_tokens,
                config_revision,
            );
            if request_declares_tools && cached == OpenAiCompatibilityMode::Compatibility {
                OpenAiCompatibilityMode::ToolHistoryCompatibility
            } else {
                cached
            }
        } else {
            OpenAiCompatibilityMode::Standard
        };
        let initial_request_body = apply_openai_compatibility_mode(
            &converted_request_body,
            target_protocol,
            openai_compatibility_mode,
        );
        let upstream_stream = if protocol == ProviderProtocol::Gemini {
            // The Gemini action alone decides streaming (`:streamGenerateContent`).
            stream
        } else {
            stream || target_uses_non_stream_via_stream(&target.provider, &target.model_id)
        };
        let initial_upstream_body = if target_protocol == ProviderProtocol::Gemini {
            // Native passthrough sends the body unchanged: model/action live in
            // the URL, and injecting `model`/`stream` would be rejected upstream.
            initial_request_body.clone()
        } else {
            prepare_proxy_payload(
                initial_request_body.clone(),
                &target.model_id,
                upstream_stream,
            )
        };
        let upstream_request_payload = if request_payload_storage && initial_upstream_body != body {
            serde_json::to_string(&initial_upstream_body).ok()
        } else {
            None
        };
        if let (Some(log_id), true) = (request_log_id, request_payload_storage) {
            let db_path = state.paths.db_path.clone();
            let payload = upstream_request_payload;
            let _ = state
                .telemetry
                .enqueue("upsert_upstream_request_payload", move || {
                    upsert_request_payload(
                        &db_path,
                        log_id,
                        &LogPayloadUpdate {
                            upstream_request: payload.as_deref(),
                            ..LogPayloadUpdate::default()
                        },
                    )
                    .map_err(|error| error.to_string())
                });
        }

        let attempt_started_at = now_millis();
        let mut response = match forward_request(
            &state.http_client,
            &target.provider,
            target_protocol,
            ProxyRequest {
                model: target.model_id.clone(),
                body: initial_request_body.clone(),
                stream: upstream_stream,
                incoming_headers: headers.clone(),
                passthrough_headers: HeaderMap::new(),
                query: upstream_query.clone(),
                gemini_action: gemini_action.map(ToString::to_string),
            },
            upstream_timeout,
            upstream_response_header_timeout,
        )
        .await
        {
            Ok(response) => response,
            Err(error) => {
                state
                    .backend_health
                    .record_failure(&backend_key, policy, now_millis());
                attempts.push(FailoverAttempt {
                    provider_id: target.provider_id.clone(),
                    model_id: target.model_id.clone(),
                    outcome: FAILOVER_FAILED_TRANSPORT,
                    status: None,
                    error: Some(sanitize_upstream_error(&error)),
                    latency_ms: now_millis() - attempt_started_at,
                    detail: None,
                });
                terminal_transport = Some(TransportFailure {
                    error,
                    provider_id: target.provider_id.clone(),
                    model_id: target.model_id.clone(),
                });
                continue;
            }
        };

        // OpenAI compatibility retry stays inside the candidate: it repairs
        // body compatibility against the same provider while the outer loop
        // switches providers. Each compat retry is a fresh upstream request
        // and must respect the provider's RPM cap; on rejection stop
        // retrying and keep the already-captured >=400 response so the outer
        // failover check still sees it.
        if openai_compatibility_enabled
            && matches!(
                target_protocol,
                ProviderProtocol::OpenAiChatCompletions | ProviderProtocol::OpenAiResponses
            )
            && is_openai_compatibility_retryable_status(response.status().as_u16())
        {
            for (retry_mode, retry_body) in retry_bodies_for_openai_compatibility(
                &converted_request_body,
                target_protocol,
                openai_compatibility_mode,
                &initial_request_body,
            ) {
                if rpm_limit > 0
                    && matches!(
                        state
                            .provider_rate_limiter
                            .acquire(&target.provider_id, rpm_limit, rpm_max_wait)
                            .await,
                        AcquireOutcome::Rejected { .. }
                    )
                {
                    tracing::warn!(
                        provider = %target.provider_id,
                        "OpenAI compatibility retry skipped: provider RPM limit reached"
                    );
                    break;
                }
                if let Ok(retry_response) = forward_request(
                    &state.http_client,
                    &target.provider,
                    target_protocol,
                    ProxyRequest {
                        model: target.model_id.clone(),
                        body: retry_body.clone(),
                        stream: upstream_stream,
                        incoming_headers: headers.clone(),
                        passthrough_headers: HeaderMap::new(),
                        query: upstream_query.clone(),
                        gemini_action: gemini_action.map(ToString::to_string),
                    },
                    upstream_timeout,
                    upstream_response_header_timeout,
                )
                .await
                {
                    if retry_response.status().as_u16() < 400 {
                        response = retry_response;
                        remember_openai_compatibility_mode(
                            &state,
                            &target.provider_id,
                            &target.provider.base_url,
                            target_protocol,
                            &target.model_id,
                            request_declares_tools,
                            request_uses_reasoning_tokens,
                            config_revision,
                            retry_mode,
                        );
                        record_and_broadcast_event(
                            &state,
                            RecordEventInput {
                                event_type: "openai_compatibility_mode_learned".to_string(),
                                level: Some("info".to_string()),
                                source: Some("proxy".to_string()),
                                title: Some("OpenAI compatibility mode learned".to_string()),
                                message: Some(format!(
                                    "Provider {} accepted {} requests after retrying in {} mode",
                                    target.provider_id,
                                    provider_protocol_name(target_protocol),
                                    openai_compatibility_mode_name(retry_mode)
                                )),
                                endpoint: Some(endpoint_id.clone()),
                                ip_address: source_ip.clone(),
                                api_key_id: Some(api_key_context.id),
                                api_key_name: Some(api_key_context.name.clone()),
                                api_key_value: encrypted_api_key_value.clone(),
                                user_agent: user_agent.clone(),
                                mode: Some(openai_compatibility_mode_name(retry_mode).to_string()),
                                details: Some(json!({
                                    "provider": target.provider_id,
                                    "model": target.model_id,
                                    "requestProtocol": provider_protocol_name(protocol),
                                    "targetProtocol": provider_protocol_name(target_protocol)
                                })),
                                ..RecordEventInput::default()
                            },
                        );
                        let retry_upstream_body = if target_protocol == ProviderProtocol::Gemini {
                            retry_body.clone()
                        } else {
                            prepare_proxy_payload(
                                retry_body.clone(),
                                &target.model_id,
                                upstream_stream,
                            )
                        };
                        let retry_payload =
                            if request_payload_storage && retry_upstream_body != body {
                                serde_json::to_string(&retry_upstream_body).ok()
                            } else {
                                None
                            };
                        if let (Some(log_id), true) = (request_log_id, request_payload_storage) {
                            let db_path = state.paths.db_path.clone();
                            let payload = retry_payload;
                            let _ = state.telemetry.enqueue(
                                "upsert_retried_upstream_request_payload",
                                move || {
                                    upsert_request_payload(
                                        &db_path,
                                        log_id,
                                        &LogPayloadUpdate {
                                            upstream_request: payload.as_deref(),
                                            ..LogPayloadUpdate::default()
                                        },
                                    )
                                    .map_err(|error| error.to_string())
                                },
                            );
                        }
                        break;
                    }
                }
            }
        }

        let candidate = SelectedCandidate {
            provider_id: target.provider_id.clone(),
            model_id: target.model_id.clone(),
            target_protocol,
            cross_protocol,
            upstream_stream,
            backend_key,
            policy: *policy,
            attempt_started_at_ms: attempt_started_at,
            reasoning_context: reasoning_context.clone(),
        };
        let status = response.status().as_u16();
        let attempt_latency = now_millis() - attempt_started_at;
        if policy.triggers.contains(status) {
            // The trigger-status check runs before any into_* consumer touches
            // the response — the last moment a candidate switch is possible
            // without having written a byte to the client. The final
            // candidate passes its upstream error through unchanged instead
            // (exactly the pre-failover single-target behavior).
            state
                .backend_health
                .record_failure(&candidate.backend_key, policy, now_millis());
            attempts.push(FailoverAttempt {
                provider_id: target.provider_id.clone(),
                model_id: target.model_id.clone(),
                outcome: FAILOVER_FAILED_STATUS,
                status: Some(status),
                error: None,
                latency_ms: attempt_latency,
                detail: None,
            });
            if is_last {
                selected = Some((candidate, response));
                break;
            }
            terminal_response = Some((candidate, response));
            continue;
        }

        // A non-trigger status only means the handshake did not fail. Success
        // is recorded once the response body reaches a real terminal state
        // (see the dispatch below / the streaming closures), so a 200 that is
        // followed by a truncated or failed stream cannot clear a cooldown.
        attempts.push(FailoverAttempt {
            provider_id: target.provider_id.clone(),
            model_id: target.model_id.clone(),
            outcome: FAILOVER_SELECTED,
            status: Some(status),
            error: None,
            latency_ms: attempt_latency,
            detail: None,
        });
        selected = Some((candidate, response));
        break;
    }

    let (candidate, response) = match selected {
        Some(pair) => pair,
        None if attempts.iter().all(|attempt| {
            matches!(
                attempt.outcome,
                FAILOVER_RATE_LIMITED | FAILOVER_SKIPPED_COOLDOWN
            )
        }) =>
        {
            // Every candidate was turned away before any forward: keep the
            // existing RPM-rejection contract when a rate limit is the cause,
            // or answer an all-cooling 429 so clients back off until the
            // shortest cooldown expires.
            if let Some(rejection) = last_rate_rejection {
                record_provider_rate_limit_rejected(
                    &state,
                    &api_key_context,
                    &rejection.provider_id,
                    rejection.rpm_limit,
                    rejection.retry_after_seconds,
                    &endpoint_id,
                    source_ip.clone(),
                    user_agent.clone(),
                );
                return provider_rate_limited_response(
                    &state,
                    &endpoint_id,
                    rejection.retry_after_seconds,
                );
            }
            let retry_after_seconds = shortest_cooldown_ms
                .map(|millis| ((millis + 999) / 1000).max(1) as u64)
                .unwrap_or(1);
            emit_provider_failover_event(
                &state,
                &api_key_context,
                &endpoint_id,
                source_ip.as_deref(),
                user_agent.as_deref(),
                requested_model,
                &attempts,
                None,
            );
            let mut response = json_response_with_network(
                &state,
                &endpoint_id,
                StatusCode::TOO_MANY_REQUESTS,
                &json!({
                    "error": {
                        "code": "aggregate_backends_unavailable",
                        "message": "All aggregate backends are cooling down after repeated failures; retry later"
                    }
                }),
            );
            if let Ok(value) = HeaderValue::from_str(&retry_after_seconds.to_string()) {
                response.headers_mut().insert(header::RETRY_AFTER, value);
            }
            return response;
        }
        None => {
            // At least one real upstream attempt failed. A transport failure
            // keeps the classic 502 + provider_proxy_failure contract; a
            // captured trigger-status response is passed through unchanged.
            if let Some(failure) = terminal_transport {
                tracing::warn!(
                    error = %failure.error,
                    provider = %failure.provider_id,
                    "upstream request failed"
                );
                let latency_ms = elapsed_millis_since(started_instant, std::time::Instant::now());
                if let Some(finalizer) = request_log_finalizer.as_mut() {
                    let update = RequestLogUpdate {
                        latency_ms: Some(latency_ms),
                        status_code: Some(502),
                        error: Some(failure.error.to_string()),
                        error_source: Some(ERROR_SOURCE_UPSTREAM.to_string()),
                        error_detail: build_error_detail(
                            "transport",
                            Some(format!("{:#}", failure.error)),
                            Some(502),
                            None,
                            failover_attempts_value(&attempts),
                        ),
                        provider: Some(failure.provider_id.clone()),
                        model: Some(failure.model_id.clone()),
                        ..RequestLogUpdate::default()
                    };
                    // Transport failures were never attributed to an API key.
                    finalizer
                        .finish_bundle(
                            &endpoint_id,
                            latency_ms,
                            &UsageStats::default(),
                            None,
                            &update,
                        )
                        .await;
                }
                if total_candidates > 1 {
                    emit_provider_failover_event(
                        &state,
                        &api_key_context,
                        &endpoint_id,
                        source_ip.as_deref(),
                        user_agent.as_deref(),
                        requested_model,
                        &attempts,
                        None,
                    );
                }
                record_and_broadcast_event(
                    &state,
                    RecordEventInput {
                        event_type: "provider_proxy_failure".to_string(),
                        level: Some("error".to_string()),
                        source: Some("proxy".to_string()),
                        title: Some("Provider request failed".to_string()),
                        message: Some(failure.error.to_string()),
                        endpoint: Some(endpoint_id.clone()),
                        api_key_id: Some(api_key_context.id),
                        api_key_name: Some(api_key_context.name),
                        api_key_value: encrypted_api_key_value,
                        user_agent,
                        details: Some(json!({ "provider": failure.provider_id })),
                        ..RecordEventInput::default()
                    },
                );
                return json_response_with_network(
                    &state,
                    &endpoint_id,
                    StatusCode::BAD_GATEWAY,
                    &json!({
                        "error": {
                            "message": sanitize_upstream_error(&failure.error),
                            "provider": failure.provider_id
                        }
                    }),
                );
            }
            match terminal_response {
                Some(pair) => pair,
                None => unreachable!("failover loop ended without a selection or terminal failure"),
            }
        }
    };

    if total_candidates > 1
        && attempts
            .iter()
            .any(|attempt| attempt.outcome != FAILOVER_SELECTED)
    {
        emit_provider_failover_event(
            &state,
            &api_key_context,
            &endpoint_id,
            source_ip.as_deref(),
            user_agent.as_deref(),
            requested_model,
            &attempts,
            Some(&candidate),
        );
    }

    {
        let target_protocol = candidate.target_protocol;
        let cross_protocol = candidate.cross_protocol;
        let upstream_stream = candidate.upstream_stream;
        let streaming_log_context = request_log_id.map(|log_id| StreamingLogContext {
            db_path: state.paths.db_path.clone(),
            log_id,
            endpoint_id: endpoint_id.clone(),
            api_key_id: api_key_context.id,
            started_instant,
            store_response_payload: response_payload_storage_enabled(&config),
            backend_provider: Some(candidate.provider_id.clone()),
            backend_model: Some(candidate.model_id.clone()),
            failover_attempts: failover_attempts_value(&attempts),
            blocking: state.blocking.clone(),
            telemetry: state.telemetry.clone(),
        });
        if stream {
            // Log ownership moves to the streaming finalizer inside the
            // response stream; disarm the synchronous guard.
            if let Some(finalizer) = request_log_finalizer.take() {
                finalizer.disarm();
            }
        }
        // The handshake status is judged before consuming the body; the
        // dispatch paths record health from the real terminal state.
        let upstream_status = response.status().as_u16();
        let stream_backend_health = StreamBackendHealth::new(&state, &candidate, upstream_status);
        if upstream_stream && !stream {
            let (
                result,
                usage,
                upstream_response_payload,
                client_response_payload,
                response_status,
                ttft_ms,
                materialization_error,
                detected_error_source,
            ) = into_materialized_stream_response(
                response,
                protocol,
                target_protocol,
                &candidate.provider_id,
                requested_model.unwrap_or(""),
                &candidate.reasoning_context,
                sanitize_classifier_response,
                emit_anthropic_reasoning,
                allow_anthropic_reasoning_fallback,
                network_recorder.clone(),
                started_instant,
            )
            .await;
            let latency_ms = elapsed_millis_since(started_instant, std::time::Instant::now());
            let status_code = response_status.as_u16() as i64;
            // A 200 handshake whose stream turned out to be truncated or to
            // carry an error event still means the backend is unhealthy —
            // record it so the next request skips this backend (in-request
            // failover is not attempted here; the error is passed through as
            // today). Only a complete, successful materialization counts as
            // a success.
            record_non_stream_backend_health(
                &state.backend_health,
                &candidate,
                upstream_status,
                response_status.as_u16(),
                detected_error_source.as_deref(),
                now_millis(),
            );
            if let Some(log_id) = request_log_id {
                // A materialization cap breach is a gateway-side failure, not
                // an upstream status; record the message and blame the gateway
                // so the truncation is unmistakable in the logs UI. A
                // truncated upstream stream blames the upstream instead.
                let error_source =
                    detected_error_source.or_else(|| upstream_error_source_for_status(status_code));
                let update = RequestLogUpdate {
                    latency_ms: Some(latency_ms),
                    status_code: Some(status_code),
                    error: materialization_error,
                    error_source,
                    error_detail: if status_code >= 400 {
                        build_error_detail(
                            "upstream",
                            None,
                            Some(status_code),
                            upstream_response_payload.as_deref(),
                            failover_attempts_value(&attempts),
                        )
                    } else {
                        None
                    },
                    input_tokens: usage.as_ref().map(|stats| stats.input_tokens),
                    output_tokens: usage.as_ref().map(|stats| stats.output_tokens),
                    cached_tokens: usage.as_ref().map(|stats| stats.cached_tokens),
                    cache_read_tokens: usage.as_ref().map(|stats| stats.cache_read_tokens),
                    cache_creation_tokens: usage.as_ref().map(|stats| stats.cache_creation_tokens),
                    cache_write_30m_tokens: usage
                        .as_ref()
                        .and_then(|stats| stats.cache_write_30m_tokens),
                    cache_write_12h_tokens: usage
                        .as_ref()
                        .and_then(|stats| stats.cache_write_12h_tokens),
                    reasoning_tokens: usage.as_ref().and_then(|stats| stats.reasoning_tokens),
                    ttft_ms,
                    tpot_ms: compute_tpot_ms(
                        latency_ms,
                        usage.as_ref().map(|stats| stats.output_tokens).unwrap_or(0),
                        ttft_ms,
                    ),
                    provider: Some(candidate.provider_id.clone()),
                    model: Some(candidate.model_id.clone()),
                    ..RequestLogUpdate::default()
                };
                let usage_totals = usage.clone().unwrap_or_default();
                if let Some(finalizer) = request_log_finalizer.as_mut() {
                    finalizer
                        .finish_bundle(
                            &endpoint_id,
                            latency_ms,
                            &usage_totals,
                            Some(api_key_context.id),
                            &update,
                        )
                        .await;
                }
                let store_response_payload = response_payload_storage_enabled(&config);
                if store_response_payload {
                    // Compression happens on the blocking worker; the
                    // response is already built, so forwarding does not wait.
                    let db_path = state.paths.db_path.clone();
                    let upstream_payload = upstream_response_payload;
                    let client_payload = client_response_payload;
                    let _ = state.telemetry.enqueue("upsert_response_payload", move || {
                        let upstream = upstream_payload
                            .filter(|payload| Some(payload.as_str()) != client_payload.as_deref());
                        upsert_request_payload(
                            &db_path,
                            log_id,
                            &LogPayloadUpdate {
                                upstream_response: upstream.as_deref(),
                                client_response: client_payload.as_deref(),
                                ..LogPayloadUpdate::default()
                            },
                        )
                        .map_err(|error| error.to_string())
                    });
                }
            }
            result
        } else if cross_protocol && stream {
            into_streaming_converted_response(
                response,
                protocol,
                target_protocol,
                &candidate.provider_id,
                requested_model.unwrap_or(""),
                candidate.reasoning_context.clone(),
                emit_anthropic_reasoning,
                allow_anthropic_reasoning_fallback,
                network_recorder.clone(),
                streaming_log_context,
                stream_backend_health,
                Some(activity_guard),
            )
            .await
        } else if stream {
            into_streaming_proxy_response(
                response,
                target_protocol,
                network_recorder.clone(),
                streaming_log_context,
                stream_backend_health,
                Some(activity_guard),
            )
            .await
        } else if cross_protocol {
            let (result, usage, upstream_response_payload, client_response_payload) =
                into_converted_response(
                    response,
                    protocol,
                    target_protocol,
                    &candidate.provider_id,
                    requested_model.unwrap_or(""),
                    &candidate.reasoning_context,
                    emit_anthropic_reasoning,
                    allow_anthropic_reasoning_fallback,
                    network_recorder.clone(),
                )
                .await;
            let status_code = result.status().as_u16() as i64;
            record_non_stream_backend_health(
                &state.backend_health,
                &candidate,
                upstream_status,
                status_code as u16,
                None,
                now_millis(),
            );
            let latency_ms = elapsed_millis_since(started_instant, std::time::Instant::now());
            if let Some(log_id) = request_log_id {
                let update = RequestLogUpdate {
                    latency_ms: Some(latency_ms),
                    status_code: Some(status_code),
                    error_source: upstream_error_source_for_status(status_code),
                    error_detail: if status_code >= 400 {
                        build_error_detail(
                            "upstream",
                            None,
                            Some(status_code),
                            upstream_response_payload.as_deref(),
                            failover_attempts_value(&attempts),
                        )
                    } else {
                        None
                    },
                    input_tokens: usage.as_ref().map(|stats| stats.input_tokens),
                    output_tokens: usage.as_ref().map(|stats| stats.output_tokens),
                    cached_tokens: usage.as_ref().map(|stats| stats.cached_tokens),
                    cache_read_tokens: usage.as_ref().map(|stats| stats.cache_read_tokens),
                    cache_creation_tokens: usage.as_ref().map(|stats| stats.cache_creation_tokens),
                    cache_write_30m_tokens: usage
                        .as_ref()
                        .and_then(|stats| stats.cache_write_30m_tokens),
                    cache_write_12h_tokens: usage
                        .as_ref()
                        .and_then(|stats| stats.cache_write_12h_tokens),
                    reasoning_tokens: usage.as_ref().and_then(|stats| stats.reasoning_tokens),
                    provider: Some(candidate.provider_id.clone()),
                    model: Some(candidate.model_id.clone()),
                    ..RequestLogUpdate::default()
                };
                let usage_totals = usage.clone().unwrap_or_default();
                if let Some(finalizer) = request_log_finalizer.as_mut() {
                    finalizer
                        .finish_bundle(
                            &endpoint_id,
                            latency_ms,
                            &usage_totals,
                            Some(api_key_context.id),
                            &update,
                        )
                        .await;
                }
                let store_response_payload = response_payload_storage_enabled(&config);
                if store_response_payload {
                    // Compression happens on the blocking worker; the
                    // response is already built, so forwarding does not wait.
                    let db_path = state.paths.db_path.clone();
                    let upstream_payload = upstream_response_payload;
                    let client_payload = client_response_payload;
                    let _ = state.telemetry.enqueue("upsert_response_payload", move || {
                        let upstream = upstream_payload
                            .filter(|payload| Some(payload.as_str()) != client_payload.as_deref());
                        upsert_request_payload(
                            &db_path,
                            log_id,
                            &LogPayloadUpdate {
                                upstream_response: upstream.as_deref(),
                                client_response: client_payload.as_deref(),
                                ..LogPayloadUpdate::default()
                            },
                        )
                        .map_err(|error| error.to_string())
                    });
                }
            }
            result
        } else {
            let (result, usage, response_payload) =
                into_proxy_response(response, !stream, network_recorder.clone()).await;
            let status_code = result.status().as_u16() as i64;
            record_non_stream_backend_health(
                &state.backend_health,
                &candidate,
                upstream_status,
                status_code as u16,
                None,
                now_millis(),
            );
            let latency_ms = elapsed_millis_since(started_instant, std::time::Instant::now());
            if let Some(log_id) = request_log_id {
                let update = RequestLogUpdate {
                    latency_ms: Some(latency_ms),
                    status_code: Some(status_code),
                    error_source: upstream_error_source_for_status(status_code),
                    error_detail: if status_code >= 400 {
                        build_error_detail(
                            "upstream",
                            None,
                            Some(status_code),
                            response_payload.as_deref(),
                            failover_attempts_value(&attempts),
                        )
                    } else {
                        None
                    },
                    input_tokens: usage.as_ref().map(|stats| stats.input_tokens),
                    output_tokens: usage.as_ref().map(|stats| stats.output_tokens),
                    cached_tokens: usage.as_ref().map(|stats| stats.cached_tokens),
                    cache_read_tokens: usage.as_ref().map(|stats| stats.cache_read_tokens),
                    cache_creation_tokens: usage.as_ref().map(|stats| stats.cache_creation_tokens),
                    cache_write_30m_tokens: usage
                        .as_ref()
                        .and_then(|stats| stats.cache_write_30m_tokens),
                    cache_write_12h_tokens: usage
                        .as_ref()
                        .and_then(|stats| stats.cache_write_12h_tokens),
                    reasoning_tokens: usage.as_ref().and_then(|stats| stats.reasoning_tokens),
                    provider: Some(candidate.provider_id.clone()),
                    model: Some(candidate.model_id.clone()),
                    ..RequestLogUpdate::default()
                };
                let usage_totals = usage.clone().unwrap_or_default();
                if let Some(finalizer) = request_log_finalizer.as_mut() {
                    finalizer
                        .finish_bundle(
                            &endpoint_id,
                            latency_ms,
                            &usage_totals,
                            Some(api_key_context.id),
                            &update,
                        )
                        .await;
                }
                let store_response_payload = response_payload_storage_enabled(&config);
                if store_response_payload {
                    let db_path = state.paths.db_path.clone();
                    let client_payload = response_payload;
                    let _ = state.telemetry.enqueue("upsert_response_payload", move || {
                        upsert_request_payload(
                            &db_path,
                            log_id,
                            &LogPayloadUpdate {
                                client_response: client_payload.as_deref(),
                                ..LogPayloadUpdate::default()
                            },
                        )
                        .map_err(|error| error.to_string())
                    });
                }
            }
            result
        }
    }
}

async fn into_converted_response(
    response: reqwest::Response,
    request_protocol: ProviderProtocol,
    target_protocol: ProviderProtocol,
    provider_id: &str,
    requested_model: &str,
    reasoning_context: &ReasoningSignatureContext,
    emit_anthropic_reasoning: bool,
    allow_anthropic_reasoning_fallback: bool,
    network_recorder: NetworkByteRecorder,
) -> (Response, Option<UsageStats>, Option<String>, Option<String>) {
    let status = response.status();
    let headers = response.headers().clone();
    let body_bytes = match response.bytes().await {
        Ok(bytes) => bytes,
        Err(error) => {
            let payload = protocol_error_payload(
                request_protocol,
                &format!("failed to read upstream response: {error}"),
            );
            let (result, client_payload) = build_json_response(
                StatusCode::BAD_GATEWAY,
                &headers,
                &payload,
                &network_recorder,
            );
            return (result, None, None, client_payload);
        }
    };
    let upstream_payload = Some(String::from_utf8_lossy(&body_bytes).to_string());

    let payload: Value = match serde_json::from_slice(&body_bytes) {
        Ok(payload) => payload,
        Err(error) => {
            if let Some((payload, fallback_status)) = extract_sse_upstream_error_payload(
                target_protocol,
                upstream_payload.as_deref().unwrap_or_default(),
            ) {
                let converted = convert_error_payload(&payload, request_protocol, target_protocol);
                let (result, client_payload) =
                    build_json_response(fallback_status, &headers, &converted, &network_recorder);
                return (result, None, upstream_payload, client_payload);
            }
            if !status.is_success() {
                let payload = non_json_upstream_error_payload(
                    request_protocol,
                    status,
                    &headers,
                    &body_bytes,
                );
                record_non_json_upstream_error_fallback(
                    &network_recorder,
                    provider_id,
                    request_protocol,
                    target_protocol,
                    status,
                    &headers,
                    &error,
                    &payload,
                );
                let (result, client_payload) =
                    build_json_response(status, &headers, &payload, &network_recorder);
                return (result, None, upstream_payload, client_payload);
            }
            let payload = protocol_error_payload(
                request_protocol,
                &format!("failed to decode upstream JSON: {error}"),
            );
            let (result, client_payload) = build_json_response(
                StatusCode::BAD_GATEWAY,
                &headers,
                &payload,
                &network_recorder,
            );
            return (result, None, upstream_payload, client_payload);
        }
    };

    let model = if requested_model.is_empty() {
        payload
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("unknown-model")
    } else {
        requested_model
    };

    let usage = extract_usage_stats(&payload);
    let mut converted = if status.is_success() {
        match (request_protocol, target_protocol) {
            (ProviderProtocol::AnthropicMessages, ProviderProtocol::OpenAiChatCompletions) => {
                openai_chat_response_to_anthropic(&payload, model)
            }
            (ProviderProtocol::AnthropicMessages, ProviderProtocol::OpenAiResponses) => {
                openai_responses_response_to_anthropic_with_context(
                    &payload,
                    model,
                    Some(reasoning_context),
                )
            }
            (ProviderProtocol::OpenAiChatCompletions, ProviderProtocol::AnthropicMessages) => {
                anthropic_response_to_openai_chat(&payload, model)
            }
            (ProviderProtocol::OpenAiResponses, ProviderProtocol::AnthropicMessages) => {
                anthropic_response_to_openai_response(&payload, model)
            }
            _ => payload.clone(),
        }
    } else {
        convert_error_payload(&payload, request_protocol, target_protocol)
    };
    if status.is_success()
        && request_protocol == ProviderProtocol::AnthropicMessages
        && !emit_anthropic_reasoning
    {
        strip_anthropic_thinking_blocks(&mut converted, allow_anthropic_reasoning_fallback);
    }

    let (result, response_payload) =
        build_json_response(status, &headers, &converted, &network_recorder);
    (result, usage, upstream_payload, response_payload)
}

/// Outcome of draining a streamed upstream body for non-stream
/// materialization. The body must be complete for cross-protocol conversion,
/// so an over-limit body is rejected rather than silently truncated.
enum MaterializeCollectOutcome {
    Complete(Vec<u8>),
    LimitExceeded { truncated: Vec<u8> },
    StreamFailed { partial: Vec<u8>, error: String },
}

/// Read an upstream byte stream into memory with a hard byte cap. Each chunk is
/// handed to `on_chunk` only after it fits inside the cap, so observers keep the
/// exact bytes that were actually collected.
async fn collect_upstream_sse_bytes<S, E>(
    stream: S,
    limit: usize,
    mut on_chunk: impl FnMut(&[u8]),
) -> MaterializeCollectOutcome
where
    S: futures_util::Stream<Item = Result<Bytes, E>>,
    E: std::fmt::Display,
{
    use futures_util::StreamExt;
    let mut stream = std::pin::pin!(stream);
    let mut collected: Vec<u8> = Vec::new();
    while let Some(item) = stream.next().await {
        match item {
            Ok(chunk) => {
                if collected.len().saturating_add(chunk.len()) > limit {
                    return MaterializeCollectOutcome::LimitExceeded {
                        truncated: collected,
                    };
                }
                collected.extend_from_slice(&chunk);
                on_chunk(&chunk);
            }
            Err(error) => {
                return MaterializeCollectOutcome::StreamFailed {
                    partial: collected,
                    error: error.to_string(),
                };
            }
        }
    }
    MaterializeCollectOutcome::Complete(collected)
}

/// Whether a stream that failed mid-read already delivered a complete terminal
/// event. The streaming paths tolerate a tail read error after the terminal
/// event (upstream closed without the HTTP chunk terminator, or the idle
/// timeout fired during close); materialization must do the same instead of
/// returning a 502 for a body it can fully reconstruct.
fn partial_stream_counts_as_complete(protocol: ProviderProtocol, partial: &[u8]) -> bool {
    let mut observer = SseStreamObserver::new(protocol);
    observer.push(&String::from_utf8_lossy(partial));
    observer.finish();
    observer.is_complete() && observer.error_event().is_none()
}

async fn into_materialized_stream_response(
    response: reqwest::Response,
    request_protocol: ProviderProtocol,
    target_protocol: ProviderProtocol,
    provider_id: &str,
    requested_model: &str,
    reasoning_context: &ReasoningSignatureContext,
    sanitize_classifier_response: bool,
    emit_anthropic_reasoning: bool,
    allow_anthropic_reasoning_fallback: bool,
    network_recorder: NetworkByteRecorder,
    started_instant: std::time::Instant,
) -> (
    Response,
    Option<UsageStats>,
    Option<String>,
    Option<String>,
    StatusCode,
    Option<i64>,
    Option<String>,
    // Error source for the log row when the failure was detected on the
    // gateway side (materialization cap); `None` means "derive from status".
    Option<String>,
) {
    let status = response.status();
    let headers = response.headers().clone();
    if !status.is_success() {
        if request_protocol == target_protocol {
            let (result, usage, response_payload) =
                into_proxy_response(response, true, network_recorder).await;
            let result_status = result.status();
            // Same protocol: the client payload IS the upstream body verbatim.
            // Surface it as the upstream payload too so error_detail can embed
            // the upstream error body even when response-payload storage is
            // off (the payload-storage upsert dedupes identical views).
            return (
                result,
                usage,
                response_payload.clone(),
                response_payload,
                result_status,
                None,
                None,
                None,
            );
        }
        let (result, usage, upstream_payload, response_payload) = into_converted_response(
            response,
            request_protocol,
            target_protocol,
            provider_id,
            requested_model,
            reasoning_context,
            emit_anthropic_reasoning,
            allow_anthropic_reasoning_fallback,
            network_recorder,
        )
        .await;
        let result_status = result.status();
        return (
            result,
            usage,
            upstream_payload,
            response_payload,
            result_status,
            None,
            None,
            None,
        );
    }

    let mut utf8 = Utf8StreamDecoder::new();
    let mut observer = SseStreamObserver::new(target_protocol);
    let first_token_ms = |first_token_at: Option<std::time::Instant>| {
        first_token_at.map(|at| elapsed_millis_since(started_instant, at))
    };
    let mut first_token_at: Option<std::time::Instant> = None;

    let outcome = collect_upstream_sse_bytes(
        response.bytes_stream(),
        NON_STREAM_MATERIALIZATION_LIMIT_BYTES,
        |chunk| {
            // Observe the upstream SSE frames as they arrive so the
            // materialized path reports the same TTFT as streaming
            // passthrough; the whole body is consumed here before the
            // client sees anything.
            let text = utf8.push(chunk);
            if !text.is_empty() {
                let observation = observer.push(&text);
                if observation.saw_first_token && first_token_at.is_none() {
                    first_token_at = Some(std::time::Instant::now());
                }
            }
        },
    )
    .await;
    let raw_stream_bytes = match outcome {
        MaterializeCollectOutcome::Complete(bytes) => bytes,
        MaterializeCollectOutcome::LimitExceeded { truncated } => {
            let message = format!(
                "upstream streamed response exceeds {} MiB buffering limit for non-stream conversion",
                NON_STREAM_MATERIALIZATION_LIMIT_BYTES / (1024 * 1024)
            );
            tracing::error!(
                limit_bytes = NON_STREAM_MATERIALIZATION_LIMIT_BYTES,
                provider = provider_id,
                model = requested_model,
                "non-stream materialization limit exceeded"
            );
            let raw_stream = String::from_utf8_lossy(&truncated).to_string();
            let payload = protocol_error_payload(request_protocol, &message);
            let (result, client_payload) = build_json_response(
                StatusCode::BAD_GATEWAY,
                &headers,
                &payload,
                &network_recorder,
            );
            return (
                result,
                None,
                Some(raw_stream),
                client_payload,
                StatusCode::BAD_GATEWAY,
                first_token_ms(first_token_at),
                Some(message),
                Some(ERROR_SOURCE_GATEWAY.to_string()),
            );
        }
        MaterializeCollectOutcome::StreamFailed { partial, error } => {
            // A read error after the protocol terminal event is only a
            // transport tail failure (no chunk terminator, or the idle timeout
            // during close). The body is already complete, so materialize it
            // and record the warning exactly like the streaming paths do.
            if partial_stream_counts_as_complete(target_protocol, &partial) {
                tracing::warn!(
                    provider = provider_id,
                    model = requested_model,
                    error = %error,
                    "ignoring upstream stream read error after terminal SSE event"
                );
                partial
            } else {
                let raw_stream = String::from_utf8_lossy(&partial).to_string();
                let message = format!("failed to read upstream stream: {error}");
                let payload = protocol_error_payload(request_protocol, &message);
                let (result, client_payload) = build_json_response(
                    StatusCode::BAD_GATEWAY,
                    &headers,
                    &payload,
                    &network_recorder,
                );
                // The observer already consumed every collected byte, so any
                // usage the upstream reported before the read failure is
                // available — log it instead of pretending no tokens arrived.
                return (
                    result,
                    observer.observed_usage_stats(),
                    Some(raw_stream),
                    client_payload,
                    StatusCode::BAD_GATEWAY,
                    first_token_ms(first_token_at),
                    Some(message),
                    None,
                );
            }
        }
    };

    let leftover = utf8.flush();
    if !leftover.is_empty() {
        let observation = observer.push(&leftover);
        if observation.saw_first_token && first_token_at.is_none() {
            first_token_at = Some(std::time::Instant::now());
        }
    }
    let observation = observer.finish();
    if observation.saw_first_token && first_token_at.is_none() {
        first_token_at = Some(std::time::Instant::now());
    }

    let raw_stream = String::from_utf8_lossy(&raw_stream_bytes).to_string();
    if let Some((payload, error_status)) =
        extract_sse_upstream_error_payload(target_protocol, &raw_stream)
    {
        let converted = convert_error_payload(&payload, request_protocol, target_protocol);
        let (result, client_payload) =
            build_json_response(error_status, &headers, &converted, &network_recorder);
        return (
            result,
            None,
            Some(raw_stream),
            client_payload,
            error_status,
            first_token_ms(first_token_at),
            None,
            None,
        );
    }

    // A clean EOF without a protocol terminal event is a truncated upstream
    // stream. Materializing it would fabricate a complete non-stream response
    // out of partial deltas (and tool arguments), so reject it instead.
    let mut terminal_probe = SseStreamObserver::new(target_protocol);
    terminal_probe.push(&raw_stream);
    terminal_probe.finish();
    if !terminal_probe.is_complete() {
        let message = "upstream stream ended without terminal event".to_string();
        let payload = protocol_error_payload(request_protocol, &message);
        let (result, client_payload) = build_json_response(
            StatusCode::BAD_GATEWAY,
            &headers,
            &payload,
            &network_recorder,
        );
        return (
            result,
            observer.observed_usage_stats(),
            Some(raw_stream),
            client_payload,
            StatusCode::BAD_GATEWAY,
            first_token_ms(first_token_at),
            Some(message),
            None,
        );
    }

    let Some(materialized) = materialize_stream_response(target_protocol, &raw_stream) else {
        let payload = protocol_error_payload(
            request_protocol,
            "failed to materialize upstream streaming response",
        );
        let (result, client_payload) = build_json_response(
            StatusCode::BAD_GATEWAY,
            &headers,
            &payload,
            &network_recorder,
        );
        return (
            result,
            None,
            Some(raw_stream),
            client_payload,
            StatusCode::BAD_GATEWAY,
            first_token_ms(first_token_at),
            None,
            None,
        );
    };

    let payload: Value = match serde_json::from_str(&materialized) {
        Ok(payload) => payload,
        Err(error) => {
            let payload = protocol_error_payload(
                request_protocol,
                &format!("failed to decode materialized upstream response: {error}"),
            );
            let (result, client_payload) = build_json_response(
                StatusCode::BAD_GATEWAY,
                &headers,
                &payload,
                &network_recorder,
            );
            return (
                result,
                None,
                Some(raw_stream),
                client_payload,
                StatusCode::BAD_GATEWAY,
                first_token_ms(first_token_at),
                None,
                None,
            );
        }
    };

    // The materialized envelope always carries a (zero-filled) usage object
    // for client-shape compatibility; only trust it when the upstream stream
    // actually reported usage — otherwise log NULL tokens, exactly like the
    // passthrough-stream path does for the same upstream.
    let usage = observe_buffered_stream_usage(target_protocol, &raw_stream);
    let mut converted = if status.is_success() {
        match (request_protocol, target_protocol) {
            (ProviderProtocol::AnthropicMessages, ProviderProtocol::OpenAiChatCompletions) => {
                openai_chat_response_to_anthropic(&payload, requested_model)
            }
            (ProviderProtocol::AnthropicMessages, ProviderProtocol::OpenAiResponses) => {
                openai_responses_response_to_anthropic_with_context(
                    &payload,
                    requested_model,
                    Some(reasoning_context),
                )
            }
            (ProviderProtocol::OpenAiChatCompletions, ProviderProtocol::AnthropicMessages) => {
                anthropic_response_to_openai_chat(&payload, requested_model)
            }
            (ProviderProtocol::OpenAiResponses, ProviderProtocol::AnthropicMessages) => {
                anthropic_response_to_openai_response(&payload, requested_model)
            }
            _ => payload,
        }
    } else {
        convert_error_payload(&payload, request_protocol, target_protocol)
    };
    if request_protocol == ProviderProtocol::AnthropicMessages
        && (sanitize_classifier_response || !emit_anthropic_reasoning)
    {
        strip_anthropic_thinking_blocks(&mut converted, allow_anthropic_reasoning_fallback);
    }

    let (result, response_payload) =
        build_json_response(status, &headers, &converted, &network_recorder);
    (
        result,
        usage,
        Some(materialized),
        response_payload,
        status,
        first_token_ms(first_token_at),
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
async fn into_streaming_converted_response(
    response: reqwest::Response,
    request_protocol: ProviderProtocol,
    target_protocol: ProviderProtocol,
    provider_id: &str,
    requested_model: &str,
    reasoning_context: ReasoningSignatureContext,
    emit_anthropic_reasoning: bool,
    allow_anthropic_reasoning_fallback: bool,
    network_recorder: NetworkByteRecorder,
    log_context: Option<StreamingLogContext>,
    backend_health: StreamBackendHealth,
    activity_guard: Option<RequestActivityGuard>,
) -> Response {
    let status = response.status();
    if !status.is_success() {
        let (result, usage, upstream_response_payload, client_response_payload) =
            into_converted_response(
                response,
                request_protocol,
                target_protocol,
                provider_id,
                requested_model,
                &reasoning_context,
                emit_anthropic_reasoning,
                allow_anthropic_reasoning_fallback,
                network_recorder,
            )
            .await;
        let status_code = result.status().as_u16() as i64;
        let latency_ms = log_context
            .as_ref()
            .map(|context| elapsed_millis_since(context.started_instant, std::time::Instant::now()))
            .unwrap_or_default();
        let error_detail = if status_code >= 400 {
            build_error_detail(
                "upstream",
                None,
                Some(status_code),
                upstream_response_payload.as_deref(),
                None,
            )
        } else {
            None
        };
        finalize_stream_logging(
            log_context,
            request_protocol,
            status_code,
            latency_ms,
            usage,
            None,
            Some(target_protocol),
            upstream_response_payload,
            false,
            client_response_payload,
            false,
            None,
            upstream_error_source_for_status(status_code),
            error_detail,
            None,
        )
        .await;
        drop(activity_guard);
        return result;
    }

    let model = if requested_model.is_empty() {
        "unknown-model".to_string()
    } else {
        requested_model.to_string()
    };

    let headers = response.headers().clone();
    let mut upstream = response.bytes_stream();
    let mut transformer =
        match CrossProtocolStreamTransformer::new(request_protocol, target_protocol, model)
            .map(|transformer| transformer.with_anthropic_reasoning(emit_anthropic_reasoning))
            .map(|transformer| {
                transformer.with_anthropic_reasoning_fallback(allow_anthropic_reasoning_fallback)
            })
            .map(|transformer| transformer.with_reasoning_context(reasoning_context))
        {
            Ok(transformer) => transformer,
            Err(error) => {
                let latency_ms = log_context
                    .as_ref()
                    .map(|context| {
                        elapsed_millis_since(context.started_instant, std::time::Instant::now())
                    })
                    .unwrap_or_default();
                let payload = protocol_error_payload(
                    request_protocol,
                    &format!("failed to initialize streaming transformer: {error}"),
                );
                let (result, client_response_payload) = build_json_response(
                    StatusCode::BAD_GATEWAY,
                    &headers,
                    &payload,
                    &network_recorder,
                );
                finalize_stream_logging(
                    log_context,
                    request_protocol,
                    StatusCode::BAD_GATEWAY.as_u16() as i64,
                    latency_ms,
                    None,
                    None,
                    Some(target_protocol),
                    None,
                    false,
                    client_response_payload,
                    false,
                    Some(error.to_string()),
                    Some(ERROR_SOURCE_GATEWAY.to_string()),
                    build_error_detail(
                        "gateway",
                        Some(error.to_string()),
                        Some(StatusCode::BAD_GATEWAY.as_u16() as i64),
                        None,
                        None,
                    ),
                    None,
                )
                .await;
                drop(activity_guard);
                return result;
            }
        };
    let mut observer = SseStreamObserver::new(target_protocol);
    let status_code = status.as_u16() as i64;
    let capture_response = log_context
        .as_ref()
        .is_some_and(|context| context.store_response_payload);
    let mut finalizer = StreamingResponseFinalizer::new(
        log_context,
        request_protocol,
        status_code,
        capture_response,
        capture_response,
        capture_response.then_some(target_protocol),
        upstream_error_source_for_status(status_code),
    );

    let stream = stream! {
        let _activity_guard = activity_guard;
        let mut utf8 = Utf8StreamDecoder::new();
        let mut error_forwarded = false;
        let idle_timeout = upstream_stream_idle_timeout(&network_recorder.state);
        loop {
            let next_chunk = match tokio::time::timeout(idle_timeout, upstream.try_next()).await {
                Ok(outcome) => outcome,
                Err(_elapsed) => {
                    let message = format!(
                        "upstream stream idle timeout after {}s",
                        idle_timeout.as_secs()
                    );
                    // A tail network error after a NATURAL terminal event is
                    // still a success; an explicit SSE error event is not.
                    if observer.is_complete() && observer.error_event().is_none() {
                        backend_health.record_success();
                        finalizer.record_usage(observer.observed_usage_stats());
                        finalizer.finish().await;
                        tracing::warn!(error = %message, "ignoring idle timeout after terminal SSE event");
                        return;
                    }
                    backend_health.record_failure();
                    finalizer.record_error_detail(build_error_detail(
                        "upstream",
                        Some(message.clone()),
                        Some(StatusCode::BAD_GATEWAY.as_u16() as i64),
                        None,
                        None,
                    ));
                    finalizer.fail(
                        StatusCode::BAD_GATEWAY.as_u16() as i64,
                        message.clone(),
                        ERROR_SOURCE_UPSTREAM.to_string(),
                    ).await;
                    yield Err::<Bytes, std::io::Error>(std::io::Error::other(message));
                    return;
                }
            };
            match next_chunk {
                Ok(Some(chunk)) => {
                    let text = utf8.push(&chunk);
                    if text.is_empty() {
                        // A multi-byte character is split across chunks; wait
                        // for its remaining bytes before decoding anything.
                        continue;
                    }
                    let observation = observer.push(&text);
                    finalizer.record_usage(observer.observed_usage_stats());
                    if observation.saw_first_token {
                        let seen_at = std::time::Instant::now();
                        finalizer.record_first_token_at(seen_at);
                    }
                    finalizer.push_upstream_response(&text);
                    // The transformer has no shape for upstream error events,
                    // so convert one into the client's protocol by hand —
                    // once — or the client would only see the stream end.
                    if observation.saw_error_event && !error_forwarded {
                        error_forwarded = true;
                        if let Some(event) = observer.error_event() {
                            if let Some((message, error_type, code)) =
                                extract_upstream_error_fields(event)
                            {
                                let frame = sse_error_frame(
                                    request_protocol,
                                    &upstream_error_payload(
                                        request_protocol,
                                        &message,
                                        &error_type,
                                        code.as_deref(),
                                    ),
                                );
                                network_recorder.record_egress(frame.len());
                                finalizer.push_client_response(&frame);
                                yield Ok::<Bytes, std::io::Error>(Bytes::from(frame));
                            }
                        }
                    }
                    for transformed in transformer.push(&text) {
                        network_recorder.record_egress(transformed.len());
                        finalizer.push_client_response(&transformed);
                        yield Ok::<Bytes, std::io::Error>(Bytes::from(transformed));
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    let message = format!("upstream stream read failed: {error}");
                    // A tail network error after a NATURAL terminal event is
                    // still a success; an explicit SSE error event is not.
                    if observer.is_complete() && observer.error_event().is_none() {
                        backend_health.record_success();
                        finalizer.record_usage(observer.observed_usage_stats());
                        finalizer.finish().await;
                        tracing::warn!(error = %message, "ignoring upstream stream read error after terminal SSE event");
                        return;
                    }
                    backend_health.record_failure();
                    finalizer.record_error_detail(build_error_detail(
                        "upstream",
                        Some(message.clone()),
                        Some(StatusCode::BAD_GATEWAY.as_u16() as i64),
                        None,
                        None,
                    ));
                    finalizer.fail(
                        StatusCode::BAD_GATEWAY.as_u16() as i64,
                        message.clone(),
                        ERROR_SOURCE_UPSTREAM.to_string(),
                    ).await;
                    yield Err::<Bytes, std::io::Error>(std::io::Error::other(message));
                    return;
                }
            }
        }

        let leftover = utf8.flush();
        if !leftover.is_empty() {
            let observation = observer.push(&leftover);
            if observation.saw_first_token {
                let seen_at = std::time::Instant::now();
                finalizer.record_first_token_at(seen_at);
            }
            finalizer.push_upstream_response(&leftover);
            for transformed in transformer.push(&leftover) {
                network_recorder.record_egress(transformed.len());
                finalizer.push_client_response(&transformed);
                yield Ok::<Bytes, std::io::Error>(Bytes::from(transformed));
            }
        }

        let observation = observer.finish();
        if observation.saw_first_token {
            let seen_at = std::time::Instant::now();
            finalizer.record_first_token_at(seen_at);
        }

        // An upstream SSE error event ends the stream as a failed request —
        // no synthesized happy ending, the log records what actually happened.
        if let Some(event) = observer.error_event() {
            let (message, _error_type, code) = extract_upstream_error_fields(event)
                .unwrap_or_else(|| {
                    (
                        "upstream stream error event".to_string(),
                        "api_error".to_string(),
                        None,
                    )
                });
            let status = upstream_error_status(code.as_deref(), &message);
            backend_health.record_failure();
            finalizer.record_usage(observer.observed_usage_stats());
            finalizer.record_error_detail(build_error_detail(
                "upstream",
                Some(format!("upstream stream error event: {message}")),
                Some(status.as_u16() as i64),
                Some(&event.to_string()),
                None,
            ));
            finalizer.fail(
                status.as_u16() as i64,
                format!("upstream stream error event: {message}"),
                ERROR_SOURCE_UPSTREAM.to_string(),
            ).await;
            return;
        }

        // A clean EOF without any protocol terminal event (message_stop,
        // finish_reason, response.completed, …) is a truncated upstream
        // stream, not a success: the transformer's finish() would synthesize
        // a happy ending for partial text / tool arguments. Emit exactly one
        // protocol-appropriate error frame and record the failure instead.
        if !observer.is_complete() {
            let message = "upstream stream ended without terminal event".to_string();
            backend_health.record_failure();
            finalizer.record_usage(observer.observed_usage_stats());
            finalizer.record_error_detail(build_error_detail(
                "upstream",
                Some(message.clone()),
                Some(StatusCode::BAD_GATEWAY.as_u16() as i64),
                None,
                None,
            ));
            let frame = sse_error_frame(
                request_protocol,
                &upstream_error_payload(request_protocol, &message, "api_error", None),
            );
            network_recorder.record_egress(frame.len());
            finalizer.push_client_response(&frame);
            finalizer.fail(
                StatusCode::BAD_GATEWAY.as_u16() as i64,
                message.clone(),
                ERROR_SOURCE_UPSTREAM.to_string(),
            ).await;
            yield Ok::<Bytes, std::io::Error>(Bytes::from(frame));
            return;
        }

        for transformed in transformer.finish() {
            network_recorder.record_egress(transformed.len());
            finalizer.push_client_response(&transformed);
            yield Ok::<Bytes, std::io::Error>(Bytes::from(transformed));
        }

        backend_health.record_success();
        finalizer.record_usage(observer.observed_usage_stats());
        finalizer.finish().await;
    };

    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache");
    for (name, value) in headers.iter() {
        if should_forward_upstream_observability_header(name) {
            builder = builder.header(name, value);
        }
    }

    match builder.body(Body::from_stream(stream)) {
        Ok(response) => response,
        Err(_) => (StatusCode::BAD_GATEWAY, "invalid transformed stream").into_response(),
    }
}

async fn into_proxy_response(
    response: reqwest::Response,
    inspect_body: bool,
    network_recorder: NetworkByteRecorder,
) -> (Response, Option<UsageStats>, Option<String>) {
    let status = response.status();
    let headers = response.headers().clone();
    if inspect_body {
        let body_bytes = match response.bytes().await {
            Ok(bytes) => bytes,
            Err(_) => {
                return (
                    (StatusCode::BAD_GATEWAY, "failed to read upstream response").into_response(),
                    None,
                    None,
                );
            }
        };
        let response_payload = Some(String::from_utf8_lossy(&body_bytes).to_string());
        network_recorder.record_egress(body_bytes.len());
        let usage = serde_json::from_slice::<Value>(&body_bytes)
            .ok()
            .and_then(|value| extract_usage_stats(&value));
        let mut builder = Response::builder().status(status);
        for (name, value) in headers.iter() {
            if !should_forward_upstream_response_header(name) {
                continue;
            }
            builder = builder.header(name, value);
        }
        return (
            match builder.body(Body::from(body_bytes)) {
                Ok(response) => response,
                Err(_) => (StatusCode::BAD_GATEWAY, "invalid upstream response").into_response(),
            },
            usage,
            response_payload,
        );
    }
    let network_recorder_stream = network_recorder.clone();
    let stream = response
        .bytes_stream()
        .map_ok(move |chunk| {
            network_recorder_stream.record_egress(chunk.len());
            chunk
        })
        .map_err(|error| std::io::Error::other(error.to_string()));
    let body = Body::from_stream(stream);

    let mut builder = Response::builder().status(status);
    for (name, value) in headers.iter() {
        if !should_forward_upstream_response_header(name) {
            continue;
        }
        builder = builder.header(name, value);
    }

    (
        match builder.body(body) {
            Ok(response) => response,
            Err(_) => (StatusCode::BAD_GATEWAY, "invalid upstream response").into_response(),
        },
        None,
        None,
    )
}

fn protocol_error_payload(protocol: ProviderProtocol, message: &str) -> Value {
    match protocol {
        ProviderProtocol::AnthropicMessages => json!({
            "type": "error",
            "error": {
                "type": "api_error",
                "message": message
            }
        }),
        ProviderProtocol::OpenAiChatCompletions | ProviderProtocol::OpenAiResponses => json!({
            "error": {
                "message": message,
                "type": "api_error",
                "code": Value::Null,
                "param": Value::Null
            }
        }),
        ProviderProtocol::Gemini => json!({
            "error": {
                "code": 500,
                "message": message,
                "status": "INTERNAL"
            }
        }),
    }
}

fn extract_sse_upstream_error_payload(
    protocol: ProviderProtocol,
    sse_stream: &str,
) -> Option<(Value, StatusCode)> {
    for event in sse_json_data_events(sse_stream) {
        let Some((message, error_type, code)) = extract_upstream_error_fields(&event) else {
            continue;
        };
        let status = upstream_error_status(code.as_deref(), &message);
        let payload = upstream_error_payload(protocol, &message, &error_type, code.as_deref());
        return Some((payload, status));
    }
    None
}

fn sse_json_data_events(sse_stream: &str) -> Vec<Value> {
    let normalized = sse_stream.replace("\r\n", "\n");
    let mut events = Vec::new();
    for block in normalized.split("\n\n") {
        if block.trim().is_empty() {
            continue;
        }

        let data = block
            .lines()
            .filter_map(|line| line.strip_prefix("data:").map(str::trim))
            .collect::<Vec<_>>()
            .join("\n");
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        if let Ok(event) = serde_json::from_str::<Value>(&data) {
            events.push(event);
        }
    }
    events
}

fn extract_upstream_error_fields(event: &Value) -> Option<(String, String, Option<String>)> {
    let nested = event.get("error");
    let message = nested
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .or_else(|| {
            nested
                .and_then(|error| error.get("error_msg"))
                .and_then(Value::as_str)
        })
        .or_else(|| event.get("message").and_then(Value::as_str))
        .or_else(|| event.get("error_msg").and_then(Value::as_str))
        .or_else(|| nested.and_then(Value::as_str))?
        .trim()
        .to_string();
    if message.is_empty() {
        return None;
    }

    let error_type = nested
        .and_then(|error| error.get("type"))
        .and_then(Value::as_str)
        .or_else(|| event.get("type").and_then(Value::as_str))
        .unwrap_or("api_error")
        .to_string();
    let code = nested
        .and_then(|error| error.get("code").or_else(|| error.get("error_code")))
        .or_else(|| event.get("code").or_else(|| event.get("error_code")))
        .and_then(|value| {
            value
                .as_str()
                .map(ToString::to_string)
                .or_else(|| value.as_i64().map(|number| number.to_string()))
        });

    Some((message, error_type, code))
}

fn upstream_error_status(code: Option<&str>, message: &str) -> StatusCode {
    let code = code.unwrap_or_default();
    if code == "429"
        || code.ends_with(".429")
        || message.to_ascii_lowercase().contains("rate limit")
    {
        StatusCode::TOO_MANY_REQUESTS
    } else {
        StatusCode::BAD_GATEWAY
    }
}

fn upstream_error_payload(
    protocol: ProviderProtocol,
    message: &str,
    error_type: &str,
    code: Option<&str>,
) -> Value {
    match protocol {
        ProviderProtocol::AnthropicMessages => json!({
            "type": "error",
            "error": {
                "type": error_type,
                "message": message
            }
        }),
        ProviderProtocol::OpenAiChatCompletions => json!({
            "error": {
                "message": message,
                "type": error_type,
                "code": code.map(|value| Value::String(value.to_string())).unwrap_or(Value::Null),
                "param": Value::Null
            }
        }),
        // Responses clients dispatch on the top-level `type` discriminator, not
        // the chat-style nested `error` object.
        ProviderProtocol::OpenAiResponses => {
            let message = if message.trim().is_empty() {
                "upstream stream error"
            } else {
                message
            };
            json!({
                "type": "error",
                "code": code.map(|value| Value::String(value.to_string())).unwrap_or(Value::Null),
                "message": message,
                "param": Value::Null
            })
        }
        ProviderProtocol::Gemini => json!({
            "error": {
                "code": code
                    .and_then(|value| value.parse::<i64>().ok())
                    .unwrap_or(502),
                "message": message,
                "status": error_type.to_ascii_uppercase()
            }
        }),
    }
}

fn compact_upstream_text(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(500)
        .collect()
}

/// Frame an error payload as an SSE event in the CLIENT's protocol. Live
/// streaming clients must receive a terminal error event instead of a
/// silently truncated stream — the cross-protocol transformer drops upstream
/// error chunks (they carry no choices/delta structure to convert).
fn sse_error_frame(protocol: ProviderProtocol, payload: &Value) -> String {
    match protocol {
        ProviderProtocol::AnthropicMessages => format!("event: error\ndata: {payload}\n\n"),
        ProviderProtocol::OpenAiChatCompletions | ProviderProtocol::OpenAiResponses => {
            format!("data: {payload}\n\n")
        }
        // Gemini SSE clients consume plain `data:` frames; an error frame
        // wrapped in `{"error": ...}` matches the REST error envelope.
        ProviderProtocol::Gemini => format!("data: {payload}\n\n"),
    }
}

fn protocol_error_message(payload: &Value) -> Option<&str> {
    payload
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
}

fn non_json_upstream_error_payload(
    protocol: ProviderProtocol,
    status: StatusCode,
    headers: &HeaderMap,
    body: &[u8],
) -> Value {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("unknown");
    let body_text = String::from_utf8_lossy(body);
    let summary = compact_upstream_text(&body_text);
    let message = if summary.is_empty() {
        format!(
            "upstream returned non-JSON error (status {}, content-type {content_type}): empty body",
            status.as_u16()
        )
    } else {
        format!(
            "upstream returned non-JSON error (status {}, content-type {content_type}): {summary}",
            status.as_u16()
        )
    };
    protocol_error_payload(protocol, &message)
}

fn record_non_json_upstream_error_fallback(
    network_recorder: &NetworkByteRecorder,
    provider_id: &str,
    request_protocol: ProviderProtocol,
    target_protocol: ProviderProtocol,
    status: StatusCode,
    headers: &HeaderMap,
    decode_error: &serde_json::Error,
    payload: &Value,
) {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("unknown");
    record_and_broadcast_event(
        &network_recorder.state,
        RecordEventInput {
            event_type: "non_json_upstream_error_fallback".to_string(),
            level: Some("warn".to_string()),
            source: Some("proxy".to_string()),
            title: Some("Non-JSON upstream error fallback".to_string()),
            message: protocol_error_message(payload).map(ToString::to_string),
            endpoint: Some(network_recorder.endpoint_id.clone()),
            details: Some(json!({
                "provider": provider_id,
                "status": status.as_u16(),
                "contentType": content_type,
                "decodeError": decode_error.to_string(),
                "requestProtocol": provider_protocol_name(request_protocol),
                "targetProtocol": provider_protocol_name(target_protocol)
            })),
            ..RecordEventInput::default()
        },
    );
}

fn convert_error_payload(
    payload: &Value,
    request_protocol: ProviderProtocol,
    target_protocol: ProviderProtocol,
) -> Value {
    match (request_protocol, target_protocol) {
        (ProviderProtocol::AnthropicMessages, ProviderProtocol::OpenAiChatCompletions)
        | (ProviderProtocol::AnthropicMessages, ProviderProtocol::OpenAiResponses) => {
            openai_error_to_anthropic(payload)
        }
        (ProviderProtocol::OpenAiChatCompletions, ProviderProtocol::AnthropicMessages)
        | (ProviderProtocol::OpenAiResponses, ProviderProtocol::AnthropicMessages) => {
            anthropic_error_to_openai(payload)
        }
        _ => payload.clone(),
    }
}

fn build_json_response(
    status: StatusCode,
    headers: &HeaderMap,
    payload: &Value,
    network_recorder: &NetworkByteRecorder,
) -> (Response, Option<String>) {
    let response_payload = serde_json::to_string(payload).ok();
    if let Some(serialized) = response_payload.as_deref() {
        network_recorder.record_egress(serialized.len());
    }

    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json");
    for (name, value) in headers.iter() {
        if should_forward_upstream_observability_header(name) {
            builder = builder.header(name, value);
        }
    }

    let response = match builder.body(Body::from(response_payload.clone().unwrap_or_default())) {
        Ok(response) => response,
        Err(_) => (StatusCode::BAD_GATEWAY, "invalid converted response").into_response(),
    };

    (response, response_payload)
}

async fn into_streaming_proxy_response(
    response: reqwest::Response,
    protocol: ProviderProtocol,
    network_recorder: NetworkByteRecorder,
    log_context: Option<StreamingLogContext>,
    backend_health: StreamBackendHealth,
    activity_guard: Option<RequestActivityGuard>,
) -> Response {
    let status = response.status();
    if !status.is_success() {
        let (result, usage, response_payload) =
            into_proxy_response(response, true, network_recorder).await;
        let status_code = result.status().as_u16() as i64;
        let latency_ms = log_context
            .as_ref()
            .map(|context| elapsed_millis_since(context.started_instant, std::time::Instant::now()))
            .unwrap_or_default();
        let error_detail = if status_code >= 400 {
            build_error_detail(
                "upstream",
                None,
                Some(status_code),
                response_payload.as_deref(),
                None,
            )
        } else {
            None
        };
        finalize_stream_logging(
            log_context,
            protocol,
            status_code,
            latency_ms,
            usage,
            None,
            None,
            None,
            false,
            response_payload,
            false,
            None,
            upstream_error_source_for_status(status_code),
            error_detail,
            None,
        )
        .await;
        drop(activity_guard);
        return result;
    }

    let headers = response.headers().clone();
    let status_code = status.as_u16() as i64;
    let capture_response = log_context
        .as_ref()
        .is_some_and(|context| context.store_response_payload);
    let mut upstream = response.bytes_stream();
    let mut observer = SseStreamObserver::new(protocol);
    let mut finalizer = StreamingResponseFinalizer::new(
        log_context,
        protocol,
        status_code,
        false,
        capture_response,
        None,
        upstream_error_source_for_status(status_code),
    );

    let stream = stream! {
        let _activity_guard = activity_guard;
        let mut utf8 = Utf8StreamDecoder::new();
        let idle_timeout = upstream_stream_idle_timeout(&network_recorder.state);
        loop {
            let next_chunk = match tokio::time::timeout(idle_timeout, upstream.try_next()).await {
                Ok(outcome) => outcome,
                Err(_elapsed) => {
                    let message = format!(
                        "upstream stream idle timeout after {}s",
                        idle_timeout.as_secs()
                    );
                    // A tail network error after a NATURAL terminal event is
                    // still a success; an explicit SSE error event is not.
                    if observer.is_complete() && observer.error_event().is_none() {
                        backend_health.record_success();
                        finalizer.record_usage(observer.observed_usage_stats());
                        finalizer.finish().await;
                        tracing::warn!(error = %message, "ignoring idle timeout after terminal SSE event");
                        return;
                    }
                    backend_health.record_failure();
                    finalizer.record_error_detail(build_error_detail(
                        "upstream",
                        Some(message.clone()),
                        Some(StatusCode::BAD_GATEWAY.as_u16() as i64),
                        None,
                        None,
                    ));
                    finalizer.fail(
                        StatusCode::BAD_GATEWAY.as_u16() as i64,
                        message.clone(),
                        ERROR_SOURCE_UPSTREAM.to_string(),
                    ).await;
                    yield Err::<Bytes, std::io::Error>(std::io::Error::other(message));
                    return;
                }
            };
            match next_chunk {
                Ok(Some(chunk)) => {
                    // The client receives the raw bytes untouched; the decoder
                    // only feeds the observer/finalizer a correct string view
                    // of a stream whose characters may split across chunks.
                    let text = utf8.push(&chunk);
                    if !text.is_empty() {
                        let observation = observer.push(&text);
                        finalizer.record_usage(observer.observed_usage_stats());
                        if observation.saw_first_token {
                            let seen_at = std::time::Instant::now();
                            finalizer.record_first_token_at(seen_at);
                        }
                        finalizer.push_client_response(&text);
                    }
                    network_recorder.record_egress(chunk.len());
                    yield Ok::<Bytes, std::io::Error>(chunk);
                }
                Ok(None) => break,
                Err(error) => {
                    let message = format!("upstream stream read failed: {error}");
                    // A tail network error after a NATURAL terminal event is
                    // still a success; an explicit SSE error event is not.
                    if observer.is_complete() && observer.error_event().is_none() {
                        backend_health.record_success();
                        finalizer.record_usage(observer.observed_usage_stats());
                        finalizer.finish().await;
                        tracing::warn!(error = %message, "ignoring upstream stream read error after terminal SSE event");
                        return;
                    }
                    backend_health.record_failure();
                    finalizer.record_error_detail(build_error_detail(
                        "upstream",
                        Some(message.clone()),
                        Some(StatusCode::BAD_GATEWAY.as_u16() as i64),
                        None,
                        None,
                    ));
                    finalizer.fail(
                        StatusCode::BAD_GATEWAY.as_u16() as i64,
                        message.clone(),
                        ERROR_SOURCE_UPSTREAM.to_string(),
                    ).await;
                    yield Err::<Bytes, std::io::Error>(std::io::Error::other(message));
                    return;
                }
            }
        }

        let leftover = utf8.flush();
        if !leftover.is_empty() {
            let observation = observer.push(&leftover);
            if observation.saw_first_token {
                let seen_at = std::time::Instant::now();
                finalizer.record_first_token_at(seen_at);
            }
            finalizer.push_client_response(&leftover);
        }

        let observation = observer.finish();
        if observation.saw_first_token {
            let seen_at = std::time::Instant::now();
            finalizer.record_first_token_at(seen_at);
        }

        // Passthrough clients already received the raw upstream error bytes;
        // here only the log must tell the truth about how the stream ended.
        if let Some(event) = observer.error_event() {
            let (message, _error_type, code) = extract_upstream_error_fields(event)
                .unwrap_or_else(|| {
                    (
                        "upstream stream error event".to_string(),
                        "api_error".to_string(),
                        None,
                    )
                });
            let status = upstream_error_status(code.as_deref(), &message);
            backend_health.record_failure();
            finalizer.record_usage(observer.observed_usage_stats());
            finalizer.record_error_detail(build_error_detail(
                "upstream",
                Some(format!("upstream stream error event: {message}")),
                Some(status.as_u16() as i64),
                Some(&event.to_string()),
                None,
            ));
            finalizer.fail(
                status.as_u16() as i64,
                format!("upstream stream error event: {message}"),
                ERROR_SOURCE_UPSTREAM.to_string(),
            ).await;
            return;
        }

        // A clean EOF with no terminal event means the upstream truncated the
        // stream. Passthrough must stay byte-faithful (no synthetic frames),
        // so abort the client body and record the upstream failure.
        if !observer.is_complete() {
            let message = "upstream stream ended without terminal event".to_string();
            backend_health.record_failure();
            finalizer.record_usage(observer.observed_usage_stats());
            finalizer.record_error_detail(build_error_detail(
                "upstream",
                Some(message.clone()),
                Some(StatusCode::BAD_GATEWAY.as_u16() as i64),
                None,
                None,
            ));
            finalizer.fail(
                StatusCode::BAD_GATEWAY.as_u16() as i64,
                message.clone(),
                ERROR_SOURCE_UPSTREAM.to_string(),
            ).await;
            yield Err::<Bytes, std::io::Error>(std::io::Error::other(message));
            return;
        }

        backend_health.record_success();
        finalizer.record_usage(observer.observed_usage_stats());
        finalizer.finish().await;
    };

    let mut builder = Response::builder().status(status);
    for (name, value) in headers.iter() {
        if !should_forward_upstream_response_header(name) {
            continue;
        }
        builder = builder.header(name, value);
    }

    match builder.body(Body::from_stream(stream)) {
        Ok(response) => response,
        Err(_) => (StatusCode::BAD_GATEWAY, "invalid upstream response").into_response(),
    }
}

fn endpoint_name(endpoint: GatewayEndpoint<'_>, _protocol: ProviderProtocol) -> String {
    match endpoint {
        GatewayEndpoint::Anthropic => "anthropic".to_string(),
        GatewayEndpoint::OpenAi => "openai".to_string(),
        GatewayEndpoint::Gemini => "gemini".to_string(),
        GatewayEndpoint::Custom(id) => id.to_string(),
    }
}

fn should_forward_upstream_response_header(name: &header::HeaderName) -> bool {
    name != header::CONTENT_LENGTH
        && name != header::CONNECTION
        && name != header::SET_COOKIE
        && !name.as_str().eq_ignore_ascii_case("transfer-encoding")
}

fn should_forward_upstream_observability_header(name: &header::HeaderName) -> bool {
    matches!(
        name.as_str(),
        "x-request-id" | "request-id" | "openai-processing-ms" | "retry-after"
    ) || name.as_str().starts_with("anthropic-ratelimit-")
        || name.as_str().starts_with("x-ratelimit-")
}

fn extract_usage_stats(payload: &Value) -> Option<UsageStats> {
    usage_stats_option_from_payload(payload)
}

fn elapsed_millis_since(start: std::time::Instant, end: std::time::Instant) -> i64 {
    end.saturating_duration_since(start)
        .as_millis()
        .min(i64::MAX as u128) as i64
}

fn compute_tpot_ms(total_latency_ms: i64, output_tokens: i64, ttft_ms: Option<i64>) -> Option<f64> {
    // TPOT is the mean interval *between* output tokens: N tokens span N-1
    // intervals, so a single-token response has no TPOT to report.
    if output_tokens <= 1 {
        return None;
    }
    let ttft_ms = ttft_ms?;
    let effective_latency_ms = (total_latency_ms - ttft_ms).max(0) as f64;
    let raw = effective_latency_ms / (output_tokens - 1) as f64;
    Some((raw * 100.0).round() / 100.0)
}

/// Everything the terminal bundle needs, owned so it can be handed to a
/// blocking worker or the telemetry queue without borrowing the handler.
struct RequestFinalizeOwned {
    db_path: std::path::PathBuf,
    log_id: i64,
    endpoint: String,
    latency_ms: i64,
    usage: UsageStats,
    api_key_id: Option<i64>,
    update: RequestLogUpdate,
}

impl RequestFinalizeOwned {
    fn write(&self) -> anyhow::Result<()> {
        finalize_request_log_bundle(
            &self.db_path,
            &RequestLogFinalizeBundle {
                id: self.log_id,
                update: &self.update,
                endpoint: &self.endpoint,
                latency_ms: self.latency_ms,
                usage: &self.usage,
                api_key_id: self.api_key_id,
            },
        )
    }
}

/// RAII counterpart of `StreamingResponseFinalizer` for requests that are
/// finalized synchronously inside the handler (non-streaming and
/// materialized-stream paths). If the handler future is dropped before an
/// explicit finish/fail (client disconnect, cancellation), the request log is
/// closed as interrupted instead of being left "in progress" forever.
struct RequestLogFinalizer {
    db_path: std::path::PathBuf,
    log_id: i64,
    started_instant: std::time::Instant,
    blocking: crate::blocking::BlockingWork,
    telemetry: crate::blocking::TelemetryWriter,
    /// Shared with the spawned bundle so cancellation between "job queued" and
    /// "join returned" does not make `Drop` write a second time.
    completed: Arc<AtomicBool>,
}

impl RequestLogFinalizer {
    fn new(
        db_path: std::path::PathBuf,
        log_id: i64,
        started_instant: std::time::Instant,
        blocking: crate::blocking::BlockingWork,
        telemetry: crate::blocking::TelemetryWriter,
    ) -> Self {
        Self {
            db_path,
            log_id,
            started_instant,
            blocking,
            telemetry,
            completed: Arc::new(AtomicBool::new(false)),
        }
    }

    #[cfg(test)]
    fn finish(&mut self, update: &RequestLogUpdate) {
        self.complete_with(update);
    }

    /// Disarm without writing: ownership of the request log moved to a
    /// `StreamingResponseFinalizer` for streaming passthrough responses.
    fn disarm(self) {
        self.completed.store(true, Ordering::SeqCst);
    }

    #[cfg(test)]
    fn complete_with(&mut self, update: &RequestLogUpdate) {
        self.completed.store(true, Ordering::SeqCst);
        if let Err(error) = finalize_request_log(&self.db_path, self.log_id, update) {
            tracing::warn!(
                error = %error,
                log_id = self.log_id,
                "failed to finalize request log"
            );
        }
    }

    /// Finalize the request log, daily metrics, and API-key usage in one
    /// transaction on the blocking pool. Telemetry failures stay warnings:
    /// they must never change the client-visible response for a request the
    /// upstream already served.
    ///
    /// Cancellation safety: the once-only flag is armed by `on_spawn`, i.e.
    /// after the blocking job is queued. If this future is dropped while the
    /// join is pending, the job still commits and `Drop` stays silent. If the
    /// slot acquire itself is cancelled/fails first, the same job is enqueued
    /// on the bounded writer instead so terminal usage is not lost.
    async fn finish_bundle(
        &mut self,
        endpoint: &str,
        latency_ms: i64,
        usage: &UsageStats,
        api_key_id: Option<i64>,
        update: &RequestLogUpdate,
    ) {
        let log_id = self.log_id;
        let job = Arc::new(RequestFinalizeOwned {
            db_path: self.db_path.clone(),
            log_id,
            endpoint: endpoint.to_string(),
            latency_ms,
            usage: usage.clone(),
            api_key_id,
            update: update.clone(),
        });
        let completed = self.completed.clone();
        let armed = completed.clone();
        let bundle = job.clone();
        let result = self
            .blocking
            .clone()
            .run_with_start_hook(
                "finalize_request_log_bundle",
                move || bundle.write(),
                move || armed.store(true, Ordering::SeqCst),
            )
            .await;
        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!(
                    error = %error,
                    log_id,
                    "failed to finalize request log bundle"
                );
            }
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    log_id,
                    "failed to finalize request log bundle; queueing instead"
                );
                let fallback = job.clone();
                if self
                    .telemetry
                    .enqueue("finalize_request_log_bundle", move || {
                        fallback.write().map_err(|error| error.to_string())
                    })
                {
                    completed.store(true, Ordering::SeqCst);
                } else {
                    // Both the pool and the queue are unavailable. Still mark
                    // the finalizer complete: a later 499 write would report a
                    // served request as cancelled, which is worse than losing
                    // telemetry that the operator was already warned about.
                    completed.store(true, Ordering::SeqCst);
                    tracing::error!(
                        log_id,
                        "dropped terminal request log bundle: blocking pool and telemetry queue unavailable"
                    );
                }
            }
        }
    }
}

impl Drop for RequestLogFinalizer {
    fn drop(&mut self) {
        if self.completed.load(Ordering::SeqCst) {
            return;
        }
        let db_path = self.db_path.clone();
        let log_id = self.log_id;
        let update = RequestLogUpdate {
            latency_ms: Some(elapsed_millis_since(
                self.started_instant,
                std::time::Instant::now(),
            )),
            status_code: Some(499),
            error: Some("request cancelled before completion".to_string()),
            error_source: Some(ERROR_SOURCE_CLIENT.to_string()),
            ..RequestLogUpdate::default()
        };
        // Drop runs on whatever thread owns the handler future — often a
        // Tokio worker. It cannot `.await`, and a synchronous SQLite write here
        // would reintroduce exactly the worker-thread blocking this module
        // exists to remove. Enqueue instead; the single FIFO worker preserves
        // insert → finalize ordering and the shutdown drain flushes before
        // exit. If the bounded queue is full we log an error (never silently)
        // and make one non-blocking attempt on the pool directly.
        let enqueued = self.telemetry.enqueue("finalize_cancelled_request", {
            let db_path = db_path.clone();
            let update = update.clone();
            move || {
                finalize_request_log(&db_path, log_id, &update).map_err(|error| error.to_string())
            }
        });
        if !enqueued {
            let db_path = self.db_path.clone();
            let log_id = self.log_id;
            self.blocking
                .try_run_detached("finalize_cancelled_request", move || {
                    if let Err(error) = finalize_request_log(&db_path, log_id, &update) {
                        tracing::warn!(
                            error = %error,
                            log_id,
                            "failed to record cancelled request"
                        );
                    }
                });
        }
    }
}

struct StreamingResponseFinalizer {
    log_context: Option<StreamingLogContext>,
    client_response_protocol: ProviderProtocol,
    status_code: i64,
    usage: Option<UsageStats>,
    ttft_ms: Option<i64>,
    upstream_response_protocol: Option<ProviderProtocol>,
    upstream_response_payload: Option<String>,
    client_response_payload: Option<String>,
    upstream_response_truncated: bool,
    client_response_truncated: bool,
    error_source: Option<String>,
    error_detail: Option<String>,
    /// Shared with the spawned terminal bundle see
    /// [`RequestLogFinalizer::completed`].
    completed: Arc<AtomicBool>,
}

/// Append forwarded text to a diagnostic capture buffer without exceeding the
/// per-side cap. The truncated flag is sticky: after the first overflow the
/// buffer is frozen (and a marker appended) so memory stays bounded even for
/// hours-long streams. Forwarding is handled by the caller and never touches
/// this buffer.
fn push_bounded_capture(
    payload: &mut Option<String>,
    truncated: &mut bool,
    chunk: &str,
    side: &'static str,
    log_id: Option<i64>,
) {
    let Some(buffer) = payload.as_mut() else {
        return;
    };
    if *truncated {
        return;
    }
    let remaining = STREAM_DIAGNOSTIC_CAPTURE_LIMIT_BYTES.saturating_sub(buffer.len());
    if chunk.len() <= remaining {
        buffer.push_str(chunk);
        return;
    }
    if remaining > 0 {
        let mut end = remaining.min(chunk.len());
        while end > 0 && !chunk.is_char_boundary(end) {
            end -= 1;
        }
        buffer.push_str(&chunk[..end]);
    }
    *truncated = true;
    tracing::warn!(
        log_id = ?log_id,
        side,
        limit_bytes = STREAM_DIAGNOSTIC_CAPTURE_LIMIT_BYTES,
        "stream diagnostic capture truncated"
    );
}

impl StreamingResponseFinalizer {
    fn new(
        log_context: Option<StreamingLogContext>,
        client_response_protocol: ProviderProtocol,
        status_code: i64,
        capture_upstream_response: bool,
        capture_client_response: bool,
        upstream_response_protocol: Option<ProviderProtocol>,
        error_source: Option<String>,
    ) -> Self {
        Self {
            log_context,
            client_response_protocol,
            status_code,
            usage: None,
            ttft_ms: None,
            upstream_response_protocol: if capture_upstream_response {
                upstream_response_protocol
            } else {
                None
            },
            upstream_response_payload: capture_upstream_response.then(String::new),
            client_response_payload: capture_client_response.then(String::new),
            upstream_response_truncated: false,
            client_response_truncated: false,
            error_source,
            error_detail: None,
            completed: Arc::new(AtomicBool::new(false)),
        }
    }

    fn record_usage(&mut self, usage: Option<UsageStats>) {
        self.usage = usage;
    }

    /// Attach extended error context (see `build_error_detail`) to the row
    /// this finalizer will write. Call before `fail`/drop.
    fn record_error_detail(&mut self, error_detail: Option<String>) {
        if self.error_detail.is_none() {
            self.error_detail = error_detail;
        }
    }

    fn record_first_token_at(&mut self, first_token_at: std::time::Instant) {
        if self.ttft_ms.is_some() {
            return;
        }
        if let Some(context) = self.log_context.as_ref() {
            self.ttft_ms = Some(elapsed_millis_since(
                context.started_instant,
                first_token_at,
            ));
        }
    }

    fn push_upstream_response(&mut self, chunk: &str) {
        let log_id = self.log_context.as_ref().map(|context| context.log_id);
        push_bounded_capture(
            &mut self.upstream_response_payload,
            &mut self.upstream_response_truncated,
            chunk,
            "upstream",
            log_id,
        );
    }

    fn push_client_response(&mut self, chunk: &str) {
        let log_id = self.log_context.as_ref().map(|context| context.log_id);
        push_bounded_capture(
            &mut self.client_response_payload,
            &mut self.client_response_truncated,
            chunk,
            "client",
            log_id,
        );
    }

    async fn finish(mut self) {
        let latency_ms = self
            .log_context
            .as_ref()
            .map(|context| elapsed_millis_since(context.started_instant, std::time::Instant::now()))
            .unwrap_or_default();
        finalize_stream_logging(
            self.log_context.take(),
            self.client_response_protocol,
            self.status_code,
            latency_ms,
            self.usage.clone(),
            self.ttft_ms,
            self.upstream_response_protocol,
            self.upstream_response_payload.take(),
            self.upstream_response_truncated,
            self.client_response_payload.take(),
            self.client_response_truncated,
            None,
            self.error_source.take(),
            self.error_detail.take(),
            Some(self.completed.clone()),
        )
        .await;
    }

    async fn fail(mut self, status_code: i64, error: String, error_source: String) {
        let latency_ms = self
            .log_context
            .as_ref()
            .map(|context| elapsed_millis_since(context.started_instant, std::time::Instant::now()))
            .unwrap_or_default();
        finalize_stream_logging(
            self.log_context.take(),
            self.client_response_protocol,
            status_code,
            latency_ms,
            self.usage.clone(),
            self.ttft_ms,
            self.upstream_response_protocol,
            self.upstream_response_payload.take(),
            self.upstream_response_truncated,
            self.client_response_payload.take(),
            self.client_response_truncated,
            Some(error),
            Some(error_source),
            self.error_detail.take(),
            Some(self.completed.clone()),
        )
        .await;
    }
}

impl Drop for StreamingResponseFinalizer {
    fn drop(&mut self) {
        if self.completed.load(Ordering::SeqCst) {
            return;
        }

        let latency_ms = self
            .log_context
            .as_ref()
            .map(|context| elapsed_millis_since(context.started_instant, std::time::Instant::now()))
            .unwrap_or_default();
        // Drop cannot await. The terminal bundle (log row + daily metrics +
        // API-key counters in one transaction) and the diagnostic payload are
        // enqueued on the bounded FIFO writer, which preserves ordering; the
        // shutdown drain flushes them before exit. Surfacing any drop is the
        // writer's job (rate-limited `error!`), so a saturated queue is never
        // silent.
        finalize_stream_logging_detached(
            self.log_context.take(),
            self.client_response_protocol,
            499,
            latency_ms,
            self.usage.clone(),
            self.ttft_ms,
            self.upstream_response_protocol,
            self.upstream_response_payload.take(),
            self.upstream_response_truncated,
            self.client_response_payload.take(),
            self.client_response_truncated,
            Some("stream terminated before completion".to_string()),
            Some(ERROR_SOURCE_CLIENT.to_string()),
            self.error_detail.take(),
        );
    }
}

/// Owned snapshot of everything a stream's terminal write needs. Owning it
/// lets the bundle run through `spawn_blocking` (and lets `Drop` hand it to
/// the telemetry queue) without borrowing the handler future.
struct StreamFinalizeOwned {
    db_path: std::path::PathBuf,
    log_id: i64,
    endpoint: String,
    api_key_id: Option<i64>,
    update: RequestLogUpdate,
    latency_ms: i64,
    usage: UsageStats,
    store_response_payload: bool,
    client_response_protocol: ProviderProtocol,
    upstream_response_protocol: Option<ProviderProtocol>,
    client_response_payload: Option<String>,
    client_response_truncated: bool,
    upstream_response_payload: Option<String>,
    upstream_response_truncated: bool,
    blocking: crate::blocking::BlockingWork,
    telemetry: crate::blocking::TelemetryWriter,
}

impl StreamFinalizeOwned {
    /// One transaction: request log row + daily metrics + API-key usage.
    fn write_bundle(&self) -> anyhow::Result<()> {
        finalize_request_log_bundle(
            &self.db_path,
            &RequestLogFinalizeBundle {
                id: self.log_id,
                update: &self.update,
                endpoint: &self.endpoint,
                latency_ms: self.latency_ms,
                usage: &self.usage,
                api_key_id: self.api_key_id,
            },
        )
    }

    /// Brotli/JSON work for stored stream diagnostics. Runs after the bundle
    /// (or independently when a Drop happened); errors are logged by the
    /// writer instead of propagating.
    fn write_payload(&self) -> Result<(), String> {
        if !self.store_response_payload {
            return Ok(());
        }
        let client_response_payload = self.client_response_payload.as_ref().map(|payload| {
            let materialized =
                materialize_stream_response(self.client_response_protocol, payload.as_str())
                    .unwrap_or_else(|| payload.clone());
            // Append after materialization so the marker cannot be dropped by
            // the SSE-to-JSON conversion of an otherwise complete prefix.
            if self.client_response_truncated {
                format!("{materialized}{STREAM_DIAGNOSTIC_TRUNCATED_MARKER}")
            } else {
                materialized
            }
        });
        let upstream_response_payload = self
            .upstream_response_payload
            .as_ref()
            .zip(self.upstream_response_protocol)
            .map(|(payload, protocol)| {
                let materialized = materialize_stream_response(protocol, payload.as_str())
                    .unwrap_or_else(|| payload.clone());
                if self.upstream_response_truncated {
                    format!("{materialized}{STREAM_DIAGNOSTIC_TRUNCATED_MARKER}")
                } else {
                    materialized
                }
            })
            .filter(|payload| Some(payload.as_str()) != client_response_payload.as_deref());
        upsert_request_payload(
            &self.db_path,
            self.log_id,
            &LogPayloadUpdate {
                upstream_response: upstream_response_payload.as_deref(),
                client_response: client_response_payload.as_deref(),
                ..LogPayloadUpdate::default()
            },
        )
        .map_err(|error| error.to_string())
    }
}

fn build_stream_finalize(
    log_context: Option<StreamingLogContext>,
    client_response_protocol: ProviderProtocol,
    status_code: i64,
    latency_ms: i64,
    usage: Option<UsageStats>,
    ttft_ms: Option<i64>,
    upstream_response_protocol: Option<ProviderProtocol>,
    upstream_response_payload: Option<String>,
    upstream_response_truncated: bool,
    client_response_payload: Option<String>,
    client_response_truncated: bool,
    error: Option<String>,
    error_source: Option<String>,
    mut error_detail: Option<String>,
) -> Option<StreamFinalizeOwned> {
    let context = log_context?;

    // On failures, fold the aggregate failover attempt chain into the
    // persisted detail — the row itself only names the final backend.
    if error.is_some() || status_code >= 400 {
        if let Some(attempts) = context.failover_attempts.clone() {
            let mut base = error_detail
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .and_then(|value| value.as_object().cloned())
                .unwrap_or_default();
            base.insert("failoverAttempts".to_string(), attempts);
            if let Some(serialized) = serde_json::to_string(&Value::Object(base)).ok() {
                error_detail = Some(serialized);
            }
        }
    }

    let update = RequestLogUpdate {
        latency_ms: Some(latency_ms),
        status_code: Some(status_code),
        input_tokens: usage.as_ref().map(|stats| stats.input_tokens),
        output_tokens: usage.as_ref().map(|stats| stats.output_tokens),
        cached_tokens: usage.as_ref().map(|stats| stats.cached_tokens),
        cache_read_tokens: usage.as_ref().map(|stats| stats.cache_read_tokens),
        cache_creation_tokens: usage.as_ref().map(|stats| stats.cache_creation_tokens),
        cache_write_30m_tokens: usage
            .as_ref()
            .and_then(|stats| stats.cache_write_30m_tokens),
        cache_write_12h_tokens: usage
            .as_ref()
            .and_then(|stats| stats.cache_write_12h_tokens),
        reasoning_tokens: usage.as_ref().and_then(|stats| stats.reasoning_tokens),
        ttft_ms,
        tpot_ms: compute_tpot_ms(
            latency_ms,
            usage.as_ref().map(|stats| stats.output_tokens).unwrap_or(0),
            ttft_ms,
        ),
        error,
        error_source,
        error_detail,
        provider: context.backend_provider.clone(),
        model: context.backend_model.clone(),
        ..RequestLogUpdate::default()
    };
    // Aggregate counters keep their historical semantics: a request whose
    // upstream reported no usage contributes zeros, exactly like before.
    let usage_totals = usage.unwrap_or_default();
    Some(StreamFinalizeOwned {
        db_path: context.db_path,
        log_id: context.log_id,
        endpoint: context.endpoint_id,
        api_key_id: Some(context.api_key_id),
        update,
        latency_ms,
        usage: usage_totals,
        store_response_payload: context.store_response_payload,
        client_response_protocol,
        upstream_response_protocol,
        client_response_payload,
        client_response_truncated,
        upstream_response_payload,
        upstream_response_truncated,
        blocking: context.blocking,
        telemetry: context.telemetry,
    })
}

/// Async terminal path used by explicit `finish`/`fail` and the non-success
/// early returns. Awaits only the transactional bundle — the diagnostic
/// payload is enqueued so forwarding/stream termination is not delayed by
/// Brotli/JSON work.
///
/// `completed` is the finalizer's one-shot flag (None on early returns that
/// have no finalizer). It is armed by the blocking pool's start hook, after
/// the transaction has been queued, so dropping this future mid-join cannot
/// cause `Drop` to write a second terminal bundle.
#[allow(clippy::too_many_arguments)]
async fn finalize_stream_logging(
    log_context: Option<StreamingLogContext>,
    client_response_protocol: ProviderProtocol,
    status_code: i64,
    latency_ms: i64,
    usage: Option<UsageStats>,
    ttft_ms: Option<i64>,
    upstream_response_protocol: Option<ProviderProtocol>,
    upstream_response_payload: Option<String>,
    upstream_response_truncated: bool,
    client_response_payload: Option<String>,
    client_response_truncated: bool,
    error: Option<String>,
    error_source: Option<String>,
    error_detail: Option<String>,
    completed: Option<Arc<AtomicBool>>,
) {
    let Some(job) = build_stream_finalize(
        log_context,
        client_response_protocol,
        status_code,
        latency_ms,
        usage,
        ttft_ms,
        upstream_response_protocol,
        upstream_response_payload,
        upstream_response_truncated,
        client_response_payload,
        client_response_truncated,
        error,
        error_source,
        error_detail,
    ) else {
        return;
    };
    let job = std::sync::Arc::new(job);
    let log_id = job.log_id;
    let armed = completed.clone();
    let bundle_job = job.clone();
    let result = job
        .blocking
        .clone()
        .run_with_start_hook(
            "finalize_streamed_request",
            move || bundle_job.write_bundle(),
            move || {
                if let Some(flag) = armed {
                    flag.store(true, Ordering::SeqCst);
                }
            },
        )
        .await;
    match result {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            tracing::warn!(
                error = %error,
                log_id,
                "failed to finalize streamed request log bundle"
            );
        }
        Err(error) => {
            tracing::warn!(
                error = %error,
                log_id,
                "failed to finalize streamed request log bundle; queueing instead"
            );
            let fallback = job.clone();
            let enqueued = job.telemetry.enqueue("finalize_streamed_request", move || {
                fallback.write_bundle().map_err(|error| error.to_string())
            });
            if let Some(flag) = completed {
                flag.store(true, Ordering::SeqCst);
            }
            if !enqueued {
                tracing::error!(
                    log_id,
                    "dropped terminal streamed log bundle: blocking pool and telemetry queue unavailable"
                );
            }
        }
    }
    let payload_job = job.clone();
    let _ = job.telemetry.enqueue("stream_response_payload", move || {
        payload_job.write_payload()
    });
}

/// `Drop` counterpart of [`finalize_stream_logging`]: cannot await, so both
/// writes go through the bounded writer. The shutdown drain flushes them.
fn finalize_stream_logging_detached(
    log_context: Option<StreamingLogContext>,
    client_response_protocol: ProviderProtocol,
    status_code: i64,
    latency_ms: i64,
    usage: Option<UsageStats>,
    ttft_ms: Option<i64>,
    upstream_response_protocol: Option<ProviderProtocol>,
    upstream_response_payload: Option<String>,
    upstream_response_truncated: bool,
    client_response_payload: Option<String>,
    client_response_truncated: bool,
    error: Option<String>,
    error_source: Option<String>,
    error_detail: Option<String>,
) {
    let Some(job) = build_stream_finalize(
        log_context,
        client_response_protocol,
        status_code,
        latency_ms,
        usage,
        ttft_ms,
        upstream_response_protocol,
        upstream_response_payload,
        upstream_response_truncated,
        client_response_payload,
        client_response_truncated,
        error,
        error_source,
        error_detail,
    ) else {
        return;
    };
    let job = std::sync::Arc::new(job);
    let log_id = job.log_id;
    let bundle_job = job.clone();
    let enqueued = job.telemetry.enqueue("finalize_streamed_request", move || {
        bundle_job.write_bundle().map_err(|error| error.to_string())
    });
    if !enqueued {
        // Queue full or worker gone: make one non-blocking attempt so a
        // terminal bundle is not lost merely because the queue was saturated.
        let detached_job = job.clone();
        job.blocking
            .try_run_detached("finalize_streamed_request", move || {
                if let Err(error) = detached_job.write_bundle() {
                    tracing::warn!(
                        error = %error,
                        log_id,
                        "failed to finalize streamed request log bundle"
                    );
                }
            });
    }
    let payload_job = job.clone();
    let _ = job.telemetry.enqueue("stream_response_payload", move || {
        payload_job.write_payload()
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn make_test_state() -> AppState {
        // Never point the upgrade state at a machine-global path: a leftover
        // file would leak between test runs (and processes).
        let home_dir = std::env::temp_dir().join(format!(
            "cc-gw-proxy-tests-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        let log_dir = home_dir.join("logs");
        let blocking = crate::blocking::BlockingWork::new();
        let telemetry = crate::blocking::TelemetryWriter::new(blocking.clone());
        AppState {
            config: Arc::new(RwLock::new(ConfigState {
                config: GatewayConfig::default(),
                revision: 1,
            })),
            config_write_lock: Arc::new(Mutex::new(())),
            paths: Arc::new(GatewayPaths {
                home_dir: home_dir.clone(),
                db_path: home_dir.join("test.db"),
                config_path: home_dir.join("config.json"),
                data_dir: home_dir.join("data"),
                log_dir: log_dir.clone(),
            }),
            reasoning_signature_key: Arc::new([7_u8; 32]),
            ui_root: None,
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
            upgrade: Arc::new(UpgradeContext::disabled(&home_dir, &log_dir)),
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

    #[tokio::test]
    async fn dropped_request_log_finalizer_marks_log_interrupted() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-request-log-finalizer-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");

        let started_at = chrono::Utc::now().timestamp_millis();
        let log_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: started_at,
                session_id: None,
                source_ip: None,
                client_kind: None,
                user_agent: None,
                endpoint: "openai".to_string(),
                provider: "mock".to_string(),
                model: "mock-model".to_string(),
                client_model: None,
                stream: false,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert request log");

        let blocking = crate::blocking::BlockingWork::new();
        let telemetry = crate::blocking::TelemetryWriter::new(blocking.clone());
        drop(RequestLogFinalizer::new(
            db_path.clone(),
            log_id,
            std::time::Instant::now(),
            blocking,
            telemetry.clone(),
        ));
        telemetry.flush().await.expect("flush telemetry");

        let logs = query_logs(&db_path, &LogQuery::default()).expect("query logs");
        let record = logs
            .items
            .iter()
            .find(|item| item.id == log_id)
            .expect("log exists");
        assert_eq!(record.status_code, Some(499));
        assert_eq!(
            record.error.as_deref(),
            Some("request cancelled before completion")
        );
        assert_eq!(record.error_source.as_deref(), Some(ERROR_SOURCE_CLIENT));
        assert!(record.latency_ms.is_some());

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn finished_request_log_finalizer_does_not_overwrite_on_drop() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-request-log-finalizer-finish-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");

        let started_at = chrono::Utc::now().timestamp_millis();
        let log_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: started_at,
                session_id: None,
                source_ip: None,
                client_kind: None,
                user_agent: None,
                endpoint: "openai".to_string(),
                provider: "mock".to_string(),
                model: "mock-model".to_string(),
                client_model: None,
                stream: false,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert request log");

        let blocking = crate::blocking::BlockingWork::new();
        let telemetry = crate::blocking::TelemetryWriter::new(blocking.clone());
        let mut finalizer = RequestLogFinalizer::new(
            db_path.clone(),
            log_id,
            std::time::Instant::now(),
            blocking,
            telemetry.clone(),
        );
        finalizer.finish(&RequestLogUpdate {
            latency_ms: Some(120),
            status_code: Some(200),
            ..RequestLogUpdate::default()
        });
        drop(finalizer);
        telemetry.flush().await.expect("flush telemetry");

        let logs = query_logs(&db_path, &LogQuery::default()).expect("query logs");
        let record = logs
            .items
            .iter()
            .find(|item| item.id == log_id)
            .expect("log exists");
        assert_eq!(record.status_code, Some(200));
        assert_eq!(record.error, None);
        assert_eq!(record.error_source, None);

        let _ = std::fs::remove_dir_all(root);
    }

    /// (request_logs row, daily_metrics totals, api_keys counters) for the
    /// exactly-once finalization tests. The tables are queried through the
    /// same connection helper production uses so these assertions cannot drift
    /// from the schema.
    fn finalization_snapshot(
        db_path: &std::path::Path,
        log_id: i64,
        api_key_id: i64,
    ) -> (
        (Option<i64>, Option<i64>, Option<i64>, Option<String>),
        (i64, i64, i64),
        (i64, i64, i64),
    ) {
        let conn = cc_gw_core::storage::open_connection(db_path).expect("open db");
        let log_row = conn
            .query_row(
                &format!(
                    "SELECT status_code, input_tokens, output_tokens, error
                     FROM request_logs WHERE id = {log_id}"
                ),
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .expect("query request log");
        let daily = conn
            .query_row(
                "SELECT COALESCE(SUM(request_count), 0),
                        COALESCE(SUM(total_input_tokens), 0),
                        COALESCE(SUM(total_output_tokens), 0)
                 FROM daily_metrics",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("query daily metrics");
        let key = conn
            .query_row(
                &format!(
                    "SELECT request_count, total_input_tokens, total_output_tokens
                     FROM api_keys WHERE id = {api_key_id}"
                ),
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("query api key counters");
        (log_row, daily, key)
    }

    fn seed_finalization_test() -> (std::path::PathBuf, i64, i64) {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-finalize-once-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");
        let created = cc_gw_core::api_keys::create_api_key(
            &db_path,
            &root,
            "exactly-once-key",
            None,
            None,
            None,
            None,
        )
        .expect("create api key");
        let log_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: chrono::Utc::now().timestamp_millis(),
                session_id: None,
                source_ip: None,
                client_kind: None,
                user_agent: None,
                endpoint: "anthropic".to_string(),
                provider: "mock".to_string(),
                model: "mock-model".to_string(),
                client_model: None,
                stream: true,
                api_key_id: Some(created.id),
                api_key_name: Some(created.name.clone()),
                api_key_value: None,
            },
        )
        .expect("insert request log");
        (root, log_id, created.id)
    }

    fn streaming_finalizer_for_test(
        root: &std::path::Path,
        log_id: i64,
        api_key_id: i64,
    ) -> (StreamingResponseFinalizer, crate::blocking::TelemetryWriter) {
        let db_path = root.join("gateway.db");
        let blocking = crate::blocking::BlockingWork::new();
        let telemetry = crate::blocking::TelemetryWriter::new(blocking.clone());
        let context = StreamingLogContext {
            db_path,
            log_id,
            endpoint_id: "anthropic".to_string(),
            api_key_id,
            started_instant: std::time::Instant::now(),
            store_response_payload: false,
            backend_provider: None,
            backend_model: None,
            failover_attempts: None,
            blocking,
            telemetry: telemetry.clone(),
        };
        let mut finalizer = StreamingResponseFinalizer::new(
            Some(context),
            ProviderProtocol::AnthropicMessages,
            200,
            false,
            false,
            Some(ProviderProtocol::AnthropicMessages),
            None,
        );
        finalizer.record_usage(Some(UsageStats {
            input_tokens: 11,
            output_tokens: 2,
            ..UsageStats::default()
        }));
        (finalizer, telemetry)
    }

    #[tokio::test]
    async fn streaming_finish_finalizes_log_metrics_and_key_once() {
        let (root, log_id, api_key_id) = seed_finalization_test();
        let (finalizer, telemetry) = streaming_finalizer_for_test(&root, log_id, api_key_id);

        finalizer.finish().await;
        telemetry.flush().await.expect("flush telemetry");

        let expected_log = (Some(200), Some(11), Some(2), None);
        let expected_daily = (1, 11, 2);
        let expected_key = (1, 11, 2);
        assert_eq!(
            finalization_snapshot(&root.join("gateway.db"), log_id, api_key_id),
            (expected_log.clone(), expected_daily, expected_key)
        );

        // A second drain must not duplicate the rollup: `finish` consumed the
        // finalizer and the bundle is one transaction.
        telemetry.flush().await.expect("flush telemetry again");
        assert_eq!(
            finalization_snapshot(&root.join("gateway.db"), log_id, api_key_id),
            (expected_log.clone(), expected_daily, expected_key)
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn dropped_streaming_finalizer_finalizes_log_metrics_and_key_once() {
        let (root, log_id, api_key_id) = seed_finalization_test();
        let (finalizer, telemetry) = streaming_finalizer_for_test(&root, log_id, api_key_id);

        // Client disconnected mid-stream: Drop cannot await, so the bundle
        // goes through the bounded FIFO writer and the shutdown-style flush
        // below is what makes it observable.
        drop(finalizer);
        telemetry.flush().await.expect("flush telemetry");

        let expected_log = (
            Some(499),
            Some(11),
            Some(2),
            Some("stream terminated before completion".to_string()),
        );
        let expected_daily = (1, 11, 2);
        let expected_key = (1, 11, 2);
        assert_eq!(
            finalization_snapshot(&root.join("gateway.db"), log_id, api_key_id),
            (expected_log.clone(), expected_daily, expected_key)
        );

        telemetry.flush().await.expect("flush telemetry again");
        assert_eq!(
            finalization_snapshot(&root.join("gateway.db"), log_id, api_key_id),
            (expected_log.clone(), expected_daily, expected_key)
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn concurrency_allows_when_under_limit() {
        let state = make_test_state();
        let result = RequestActivityGuard::try_new_with_concurrency_check(
            &state,
            "test-endpoint".to_string(),
            None,
            None,
            Some(42),
            Some(3),
            "claude-code".to_string(),
        );
        assert!(result.is_ok(), "should succeed when under limit");
    }

    #[test]
    fn concurrency_rejects_when_at_limit() {
        let state = make_test_state();
        {
            let mut entries = state.active_requests_by_api_key.lock().unwrap();
            entries.insert(42, 3);
        }
        let result = RequestActivityGuard::try_new_with_concurrency_check(
            &state,
            "test-endpoint".to_string(),
            None,
            None,
            Some(42),
            Some(3),
            "claude-code".to_string(),
        );
        assert!(result.is_err(), "should reject when at limit");
        assert_eq!(result.unwrap_err(), 3);
    }

    #[test]
    fn concurrency_allows_when_no_limit() {
        let state = make_test_state();
        let result = RequestActivityGuard::try_new_with_concurrency_check(
            &state,
            "test-endpoint".to_string(),
            None,
            None,
            Some(42),
            None,
            "claude-code".to_string(),
        );
        assert!(result.is_ok());
    }

    #[test]
    fn concurrency_allows_when_limit_is_zero() {
        let state = make_test_state();
        let result = RequestActivityGuard::try_new_with_concurrency_check(
            &state,
            "test-endpoint".to_string(),
            None,
            None,
            Some(42),
            Some(0),
            "claude-code".to_string(),
        );
        assert!(result.is_ok());
    }

    #[test]
    fn concurrency_releases_slot_on_drop() {
        let state = make_test_state();
        {
            let guard = RequestActivityGuard::try_new_with_concurrency_check(
                &state,
                "test-endpoint".to_string(),
                None,
                None,
                Some(42),
                Some(1),
                "claude-code".to_string(),
            );
            assert!(guard.is_ok());

            let second = RequestActivityGuard::try_new_with_concurrency_check(
                &state,
                "test-endpoint".to_string(),
                None,
                None,
                Some(42),
                Some(1),
                "claude-code".to_string(),
            );
            assert!(second.is_err(), "should reject while slot is held");
        }
        // guard dropped — slot released

        let third = RequestActivityGuard::try_new_with_concurrency_check(
            &state,
            "test-endpoint".to_string(),
            None,
            None,
            Some(42),
            Some(1),
            "claude-code".to_string(),
        );
        assert!(third.is_ok(), "should succeed after slot released");
    }

    #[test]
    fn concurrency_check_increments_atomically() {
        let state = make_test_state();
        {
            let mut entries = state.active_requests_by_api_key.lock().unwrap();
            entries.insert(42, 0);
        }
        let _guard = RequestActivityGuard::try_new_with_concurrency_check(
            &state,
            "test-endpoint".to_string(),
            None,
            None,
            Some(42),
            Some(1),
            "claude-code".to_string(),
        );
        {
            let entries = state.active_requests_by_api_key.lock().unwrap();
            assert_eq!(
                *entries.get(&42).unwrap(),
                1,
                "counter should be 1 after acquiring slot"
            );
        }
    }

    #[test]
    fn client_kind_counter_maintained_symmetrically() {
        let state = make_test_state();
        {
            let _first = RequestActivityGuard::try_new_with_concurrency_check(
                &state,
                "test-endpoint".to_string(),
                None,
                None,
                Some(42),
                None,
                "codex".to_string(),
            );
            let _second = RequestActivityGuard::new(
                &state,
                "test-endpoint".to_string(),
                None,
                None,
                None,
                "codex".to_string(),
            );
            let _other = RequestActivityGuard::new(
                &state,
                "test-endpoint".to_string(),
                None,
                None,
                None,
                "claude-code".to_string(),
            );
            let entries = state.active_requests_by_client_kind.lock().unwrap();
            assert_eq!(*entries.get("codex").unwrap(), 2);
            assert_eq!(*entries.get("claude-code").unwrap(), 1);
        }
        // All guards dropped — the map empties again instead of leaking zeros.
        let entries = state.active_requests_by_client_kind.lock().unwrap();
        assert!(
            entries.is_empty(),
            "client kind counters should drain to empty, got {entries:?}"
        );
        let by_endpoint = state
            .active_requests_by_client_kind_by_endpoint
            .lock()
            .unwrap();
        assert!(
            by_endpoint.is_empty(),
            "per-endpoint client kind counters should drain to empty, got {by_endpoint:?}"
        );
    }

    #[test]
    fn client_kind_active_counts_honor_endpoint_filter() {
        let state = make_test_state();
        {
            let _openai_codex = RequestActivityGuard::new(
                &state,
                "openai".to_string(),
                None,
                None,
                None,
                "codex".to_string(),
            );
            let _anthropic_codex = RequestActivityGuard::new(
                &state,
                "anthropic".to_string(),
                None,
                None,
                None,
                "codex".to_string(),
            );

            let unfiltered = crate::admin_routes::build_status_response(&state, None);
            assert_eq!(
                unfiltered.active_by_client_kind.get("codex"),
                Some(&2),
                "unfiltered view aggregates every endpoint"
            );
            let openai = crate::admin_routes::build_status_response(&state, Some("openai"));
            assert_eq!(
                openai.active_by_client_kind.get("codex"),
                Some(&1),
                "endpoint-filtered view counts only that endpoint's traffic"
            );
            let anthropic = crate::admin_routes::build_status_response(&state, Some("anthropic"));
            assert_eq!(anthropic.active_by_client_kind.get("codex"), Some(&1));
            let other = crate::admin_routes::build_status_response(&state, Some("other-endpoint"));
            assert!(
                other.active_by_client_kind.is_empty(),
                "endpoint with no traffic reports an empty map, got {:?}",
                other.active_by_client_kind
            );
        }
        let drained = crate::admin_routes::build_status_response(&state, None);
        assert!(drained.active_by_client_kind.is_empty());
    }

    #[test]
    fn extract_usage_stats_keeps_cached_tokens_as_cache_read_only() {
        let usage = extract_usage_stats(&json!({
            "usage": {
                "input_tokens": 11,
                "output_tokens": 7,
                "cache_read_input_tokens": 3,
                "cache_creation_input_tokens": 2
            }
        }))
        .expect("usage expected");

        assert_eq!(usage.input_tokens, 16);
        assert_eq!(usage.output_tokens, 7);
        assert_eq!(usage.cache_read_tokens, 3);
        assert_eq!(usage.cache_creation_tokens, 2);
        assert_eq!(usage.cached_tokens, 3);
    }

    #[test]
    fn extract_usage_stats_normalizes_anthropic_input_tokens_with_cache_breakdown() {
        let usage = extract_usage_stats(&json!({
            "usage": {
                "input_tokens": 5,
                "output_tokens": 7,
                "cache_read_input_tokens": 3,
                "cache_creation_input_tokens": 2
            }
        }))
        .expect("usage expected");

        assert_eq!(usage.input_tokens, 10);
        assert_eq!(usage.output_tokens, 7);
        assert_eq!(usage.cache_read_tokens, 3);
        assert_eq!(usage.cache_creation_tokens, 2);
        assert_eq!(usage.cached_tokens, 3);
    }

    #[test]
    fn extract_usage_stats_reads_nested_response_usage() {
        let usage = extract_usage_stats(&json!({
            "response": {
                "usage": {
                    "input_tokens": 9,
                    "output_tokens": 4,
                    "input_tokens_details": {
                        "cached_tokens": 6
                    }
                }
            }
        }))
        .expect("usage expected");

        assert_eq!(usage.input_tokens, 9);
        assert_eq!(usage.output_tokens, 4);
        assert_eq!(usage.cache_read_tokens, 6);
        assert_eq!(usage.cache_creation_tokens, 0);
        assert_eq!(usage.cached_tokens, 6);
    }

    #[test]
    fn extract_usage_stats_returns_none_without_usage_fields() {
        let usage = extract_usage_stats(&json!({
            "id": "chatcmpl-1",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi"}}]
        }));
        assert!(usage.is_none());
    }

    #[test]
    fn gpt_6_2_official_responses_puts_system_in_cached_input_prefix() {
        let body = json!({
            "system": "Stable instructions",
            "max_tokens": 16,
            "messages": [{"role": "user", "content": "hi"}]
        });
        let converted = build_request_body_for_target(
            &body,
            ProviderProtocol::AnthropicMessages,
            ProviderProtocol::OpenAiResponses,
            "openai",
            "openai",
            "https://api.openai.com/v1",
            "gpt-6.2-sol",
            false,
            false,
            None,
        );
        assert!(converted.get("instructions").is_none());
        assert_eq!(converted["input"][0]["role"], json!("developer"));
        assert_eq!(
            converted["input"][0]["content"][0]["text"],
            json!("Stable instructions")
        );
        assert_eq!(converted["input"][1]["role"], json!("user"));
    }

    #[test]
    fn prompt_cache_key_is_added_only_for_responses_without_client_value() {
        let mut responses = json!({"input": "hi"});
        apply_prompt_cache_key(
            &mut responses,
            ProviderProtocol::OpenAiResponses,
            Some("ccgw-derived"),
        );
        assert_eq!(responses["prompt_cache_key"], json!("ccgw-derived"));

        let mut client_key = json!({"input": "hi", "prompt_cache_key": "client-chosen"});
        apply_prompt_cache_key(
            &mut client_key,
            ProviderProtocol::OpenAiResponses,
            Some("ccgw-derived"),
        );
        assert_eq!(
            client_key["prompt_cache_key"],
            json!("client-chosen"),
            "the client's own key wins"
        );

        for protocol in [
            ProviderProtocol::OpenAiChatCompletions,
            ProviderProtocol::AnthropicMessages,
        ] {
            let mut body = json!({"input": "hi"});
            apply_prompt_cache_key(&mut body, protocol, Some("ccgw-derived"));
            assert!(
                body.get("prompt_cache_key").is_none(),
                "{protocol:?} must not receive a Responses-only field"
            );
        }

        let mut disabled = json!({"input": "hi"});
        apply_prompt_cache_key(&mut disabled, ProviderProtocol::OpenAiResponses, None);
        assert!(disabled.get("prompt_cache_key").is_none());
    }

    #[test]
    fn older_or_third_party_responses_targets_keep_instructions() {
        for (base_url, model) in [
            ("https://api.openai.com/v1", "gpt-5.6"),
            ("https://api.openai.com/v1", "gpt-6.1-terra"),
            ("https://relay.example.com/v1", "gpt-6.2-sol"),
        ] {
            let body = json!({
                "system": "Stable instructions",
                "max_tokens": 16,
                "messages": [{"role": "user", "content": "hi"}]
            });
            let converted = build_request_body_for_target(
                &body,
                ProviderProtocol::AnthropicMessages,
                ProviderProtocol::OpenAiResponses,
                "test-provider",
                "openai",
                base_url,
                model,
                false,
                false,
                None,
            );
            assert_eq!(
                converted.get("instructions"),
                Some(&json!("Stable instructions")),
                "{model} at {base_url} must keep legacy instructions"
            );
            assert_ne!(converted["input"][0]["role"], json!("developer"));
        }
    }

    #[test]
    fn stream_options_include_usage_omitted_by_default() {
        // Regression guard: a streamed Anthropic→OpenAI request must NOT carry
        // stream_options.include_usage unless the provider opted in. Some
        // OpenAI-compatible upstreams (Aliyun MaaS et al.) reject/truncate the
        // stream on seeing it, yielding an empty response.
        let body = json!({
            "model": "claude-sonnet-5",
            "max_tokens": 16,
            "stream": true,
            "messages": [{"role": "user", "content": "hi"}]
        });
        let converted = build_request_body_for_target(
            &body,
            ProviderProtocol::AnthropicMessages,
            ProviderProtocol::OpenAiChatCompletions,
            "test-provider",
            "openai",
            "https://api.openai.com/v1",
            "gpt-test",
            false,
            false,
            None,
        );
        assert!(
            converted.get("stream_options").is_none(),
            "stream_options must be absent when stream_usage is disabled (default)"
        );
    }

    #[test]
    fn stream_options_include_usage_injected_when_opted_in() {
        let body = json!({
            "model": "claude-sonnet-5",
            "max_tokens": 16,
            "stream": true,
            "messages": [{"role": "user", "content": "hi"}]
        });
        let converted = build_request_body_for_target(
            &body,
            ProviderProtocol::AnthropicMessages,
            ProviderProtocol::OpenAiChatCompletions,
            "test-provider",
            "openai",
            "https://api.openai.com/v1",
            "gpt-test",
            false,
            true,
            None,
        );
        assert_eq!(
            converted.get("stream_options"),
            Some(&json!({ "include_usage": true })),
            "stream_options.include_usage must be injected when opted in"
        );
    }

    #[test]
    fn stream_options_not_injected_for_non_streaming_or_same_protocol() {
        // Non-streaming request: opt-in must not add stream_options.
        let non_stream = json!({
            "model": "claude-sonnet-5",
            "max_tokens": 16,
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}]
        });
        let converted = build_request_body_for_target(
            &non_stream,
            ProviderProtocol::AnthropicMessages,
            ProviderProtocol::OpenAiChatCompletions,
            "test-provider",
            "openai",
            "https://api.openai.com/v1",
            "gpt-test",
            false,
            true,
            None,
        );
        assert!(
            converted.get("stream_options").is_none(),
            "stream_options must be absent for non-streaming requests"
        );

        // Same-protocol passthrough: opt-in must not add stream_options.
        let converted_same = build_request_body_for_target(
            &non_stream,
            ProviderProtocol::AnthropicMessages,
            ProviderProtocol::AnthropicMessages,
            "test-provider",
            "anthropic",
            "https://api.anthropic.com/v1",
            "claude-test",
            false,
            true,
            None,
        );
        assert!(
            converted_same.get("stream_options").is_none(),
            "stream_options must be absent on same-protocol passthrough"
        );
    }

    #[test]
    fn official_openai_base_url_is_detected_by_host() {
        for url in [
            "https://api.openai.com/v1",
            "https://api.openai.com",
            "https://us.api.openai.com/v1",
        ] {
            assert!(is_official_openai_base_url(url), "{url} should be official");
        }
        for url in [
            "https://api.deepseek.com/v1",
            "https://openai-compatible.example.com/v1",
            "https://notapi.openai.com/v1",
            "https://api.openai.com.evil.example/v1",
            "not a url",
        ] {
            assert!(
                !is_official_openai_base_url(url),
                "{url} should not be official"
            );
        }
    }

    #[test]
    fn build_request_body_does_not_rewrite_third_party_native_passthrough() {
        let body = json!({
            "model": "gpt-6.2-astra",
            "reasoning_effort": "max",
            "temperature": 0.3,
            "messages": [{"role": "user", "content": "hi"}]
        });
        let converted = build_request_body_for_target(
            &body,
            ProviderProtocol::OpenAiChatCompletions,
            ProviderProtocol::OpenAiChatCompletions,
            "third-party",
            "openai",
            "https://api.example.com/v1",
            "gpt-6.2-astra",
            false,
            false,
            None,
        );
        assert_eq!(converted["reasoning_effort"], json!("max"));
        assert_eq!(converted["temperature"], json!(0.3));
    }

    #[test]
    fn build_request_body_normalizes_official_openai_targets() {
        let astra = json!({
            "model": "gpt-6.2-astra",
            "reasoning_effort": "max",
            "temperature": 0.3,
            "messages": [{"role": "user", "content": "hi"}]
        });
        let converted = build_request_body_for_target(
            &astra,
            ProviderProtocol::OpenAiChatCompletions,
            ProviderProtocol::OpenAiChatCompletions,
            "openai",
            "openai",
            "https://api.openai.com/v1",
            "gpt-6.2-astra",
            false,
            false,
            None,
        );
        // GPT-6.2 on Chat Completions tops out at `xhigh`; sampling is
        // incompatible with active reasoning.
        assert_eq!(converted["reasoning_effort"], json!("xhigh"));
        assert!(converted.get("temperature").is_none());

        let legacy = json!({
            "model": "gpt-5.2",
            "reasoning_effort": "xhigh",
            "temperature": 0.3,
            "messages": [{"role": "user", "content": "hi"}]
        });
        let converted_legacy = build_request_body_for_target(
            &legacy,
            ProviderProtocol::OpenAiChatCompletions,
            ProviderProtocol::OpenAiChatCompletions,
            "openai",
            "openai",
            "https://api.openai.com/v1",
            "gpt-5.2",
            false,
            false,
            None,
        );
        assert_eq!(converted_legacy["reasoning_effort"], json!("high"));
        assert!(converted_legacy.get("temperature").is_none());
    }

    #[test]
    fn build_request_body_normalizes_converted_third_party_reasoning() {
        let body = json!({
            "model": "claude-x",
            "max_tokens": 256,
            "temperature": 0.5,
            "thinking": { "type": "enabled", "effort": "max" },
            "messages": [{"role": "user", "content": "hi"}]
        });
        let converted = build_request_body_for_target(
            &body,
            ProviderProtocol::AnthropicMessages,
            ProviderProtocol::OpenAiResponses,
            "third-party",
            "openai",
            "https://api.example.com/v1",
            "gpt-6.2-astra",
            false,
            false,
            None,
        );
        assert_eq!(converted["reasoning"]["effort"], json!("max"));
        assert!(converted.get("temperature").is_none());
    }

    #[test]
    fn build_request_body_maps_anthropic_thinking_to_chat_reasoning_effort() {
        let astra = json!({
            "model": "claude-x",
            "max_tokens": 256,
            "temperature": 0.5,
            "thinking": { "type": "enabled", "effort": "max" },
            "messages": [{"role": "user", "content": "hi"}]
        });
        let converted = build_request_body_for_target(
            &astra,
            ProviderProtocol::AnthropicMessages,
            ProviderProtocol::OpenAiChatCompletions,
            "third-party",
            "openai",
            "https://api.example.com/v1",
            "gpt-6.2-astra",
            false,
            false,
            None,
        );
        // Chat Completions takes the flat effort and GPT-6.2 tops out at xhigh.
        assert_eq!(converted["reasoning_effort"], json!("xhigh"));
        assert!(converted.get("reasoning").is_none());
        assert!(converted.get("temperature").is_none());
        // Reasoning models on Chat require `max_completion_tokens`.
        assert_eq!(converted["max_completion_tokens"], json!(256));
        assert!(converted.get("max_tokens").is_none());

        // `none` survives so callers can pair tools with a model that rejects
        // reasoning + function tools on Chat Completions.
        let terra = json!({
            "model": "claude-x",
            "output_config": { "effort": "none" },
            "messages": [{"role": "user", "content": "hi"}]
        });
        let converted_terra = build_request_body_for_target(
            &terra,
            ProviderProtocol::AnthropicMessages,
            ProviderProtocol::OpenAiChatCompletions,
            "third-party",
            "openai",
            "https://api.example.com/v1",
            "gpt-6.1-terra",
            false,
            false,
            None,
        );
        assert_eq!(converted_terra["reasoning_effort"], json!("none"));
    }

    #[test]
    fn build_request_body_drops_gateway_authored_effort_for_unknown_chat_model() {
        // The gateway authored `reasoning_effort` during conversion, but a
        // third-party/fine-tuned model has no confirmed ladder. Forwarding a
        // guessed effort would make the upstream reject the request, so the
        // parameter is dropped and the client's sampling stays intact.
        let body = json!({
            "model": "claude-x",
            "max_tokens": 256,
            "temperature": 0.5,
            "thinking": { "type": "enabled", "effort": "max" },
            "messages": [{"role": "user", "content": "hi"}]
        });
        for target_model in ["qwen3-max", "ft:gpt-4o:acme:custom:123", "my-deployment"] {
            let converted = build_request_body_for_target(
                &body,
                ProviderProtocol::AnthropicMessages,
                ProviderProtocol::OpenAiChatCompletions,
                "third-party",
                "openai",
                "https://api.example.com/v1",
                target_model,
                false,
                false,
                None,
            );
            assert!(
                converted.get("reasoning_effort").is_none(),
                "{target_model} must not receive a guessed reasoning_effort"
            );
            assert!(converted.get("reasoning").is_none());
            assert_eq!(converted["temperature"], json!(0.5));
            assert_eq!(
                converted["max_tokens"],
                json!(256),
                "{target_model}: {converted}"
            );
            assert!(converted.get("max_completion_tokens").is_none());
        }
    }

    #[test]
    fn build_request_body_keeps_gateway_authored_effort_for_known_chat_model() {
        let body = json!({
            "model": "claude-x",
            "max_tokens": 256,
            "thinking": { "type": "enabled", "effort": "max" },
            "messages": [{"role": "user", "content": "hi"}]
        });
        let converted = build_request_body_for_target(
            &body,
            ProviderProtocol::AnthropicMessages,
            ProviderProtocol::OpenAiChatCompletions,
            "third-party",
            "openai",
            "https://api.example.com/v1",
            "gpt-6.1-terra",
            false,
            false,
            None,
        );
        assert_eq!(converted["reasoning_effort"], json!("xhigh"));
        assert_eq!(converted["max_completion_tokens"], json!(256));
    }

    #[test]
    fn compatibility_retry_status_is_limited_to_structural_errors() {
        for status in [400, 422] {
            assert!(
                is_openai_compatibility_retryable_status(status),
                "{status} should trigger a body-compatibility retry"
            );
        }
        for status in [401, 402, 403, 404, 408, 409, 429, 500, 502, 503, 504] {
            assert!(
                !is_openai_compatibility_retryable_status(status),
                "{status} must not trigger a body-compatibility retry"
            );
        }
    }

    #[test]
    fn compatibility_cache_key_includes_base_url_and_revision() {
        let protocol = ProviderProtocol::OpenAiChatCompletions;
        let key = |base_url: &str, revision: u64| {
            openai_compatibility_cache_key(
                "provider-a",
                base_url,
                protocol,
                "model-a",
                true,
                false,
                revision,
            )
        };
        assert_eq!(
            key("https://a.example/v1", 7),
            key("https://a.example/v1", 7)
        );
        assert_ne!(
            key("https://a.example/v1", 7),
            key("https://b.example/v1", 7),
            "a different base URL is a different provider identity"
        );
        assert_ne!(
            key("https://a.example/v1", 7),
            key("https://a.example/v1", 8),
            "a config write must invalidate learned modes"
        );
    }

    #[test]
    fn build_request_body_compatibility_downgrade_wins_over_token_rename() {
        // Compat downgrades run after normalization: a reasoning model's
        // `max_tokens` is renamed for the API, then a custom provider that
        // cannot take `max_completion_tokens` gets `max_tokens` back. The
        // normalization must not undo that rewrite.
        let body = json!({
            "model": "claude-x",
            "max_tokens": 256,
            "thinking": { "type": "enabled", "effort": "high" },
            "messages": [{"role": "user", "content": "hi"}]
        });
        let converted = build_request_body_for_target(
            &body,
            ProviderProtocol::AnthropicMessages,
            ProviderProtocol::OpenAiChatCompletions,
            "custom-provider",
            "custom",
            "https://api.example.com/v1",
            "gpt-5.2",
            true,
            false,
            None,
        );
        assert_eq!(converted["max_tokens"], json!(256));
        assert!(converted.get("max_completion_tokens").is_none());
        assert_eq!(converted["reasoning_effort"], json!("high"));
    }

    #[test]
    fn tpot_uses_inter_token_intervals_and_needs_two_tokens() {
        // A single output token spans no interval, so there is no TPOT.
        assert_eq!(compute_tpot_ms(1_000, 0, Some(400)), None);
        assert_eq!(compute_tpot_ms(1_000, 1, Some(400)), None);
        // Without a first-token timestamp the generation phase is unknown.
        assert_eq!(compute_tpot_ms(1_000, 10, None), None);
        // Two tokens span one interval.
        assert_eq!(compute_tpot_ms(1_000, 2, Some(400)), Some(600.0));
        // Eleven tokens span ten intervals.
        assert_eq!(compute_tpot_ms(1_000, 11, Some(400)), Some(60.0));
        // A clock step that makes TTFT exceed total latency must clamp to 0.
        assert_eq!(compute_tpot_ms(500, 10, Some(600)), Some(0.0));
    }

    #[test]
    fn streaming_diagnostic_capture_is_bounded_per_side() {
        let mut finalizer = StreamingResponseFinalizer::new(
            None,
            ProviderProtocol::AnthropicMessages,
            200,
            true,
            true,
            Some(ProviderProtocol::AnthropicMessages),
            None,
        );

        // Small responses are captured verbatim and stay unmarked.
        finalizer.push_upstream_response("small upstream");
        finalizer.push_client_response("small client");
        assert!(!finalizer.upstream_response_truncated);
        assert!(!finalizer.client_response_truncated);
        assert_eq!(
            finalizer.upstream_response_payload.as_deref(),
            Some("small upstream")
        );
        assert_eq!(
            finalizer.client_response_payload.as_deref(),
            Some("small client")
        );

        // One oversized chunk stops capture at the cap and marks the payload.
        let oversized = "a".repeat(STREAM_DIAGNOSTIC_CAPTURE_LIMIT_BYTES + 1);
        finalizer.push_upstream_response(&oversized);
        assert!(finalizer.upstream_response_truncated);
        let captured = finalizer
            .upstream_response_payload
            .as_deref()
            .expect("captured payload");
        assert!(captured.len() <= STREAM_DIAGNOSTIC_CAPTURE_LIMIT_BYTES);
        // Further chunks are ignored once the buffer is frozen.
        let frozen_len = captured.len();
        finalizer.push_upstream_response(&oversized);
        assert_eq!(
            finalizer.upstream_response_payload.as_deref().map(str::len),
            Some(frozen_len)
        );
        // The other side is independent.
        assert!(!finalizer.client_response_truncated);
        assert_eq!(
            finalizer.client_response_payload.as_deref(),
            Some("small client")
        );
    }

    #[tokio::test]
    async fn truncated_stream_payload_marker_is_persisted_in_database() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-stream-capture-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");
        let log_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: chrono::Utc::now().timestamp_millis(),
                session_id: None,
                source_ip: None,
                client_kind: None,
                user_agent: None,
                endpoint: "anthropic".to_string(),
                provider: "mock".to_string(),
                model: "mock-model".to_string(),
                client_model: None,
                stream: true,
                api_key_id: Some(0),
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert log");

        let blocking = crate::blocking::BlockingWork::new();
        let telemetry = crate::blocking::TelemetryWriter::new(blocking.clone());
        let context = StreamingLogContext {
            db_path: db_path.clone(),
            log_id,
            endpoint_id: "anthropic".to_string(),
            api_key_id: 0,
            started_instant: std::time::Instant::now(),
            store_response_payload: true,
            backend_provider: None,
            backend_model: None,
            failover_attempts: None,
            blocking: blocking.clone(),
            telemetry: telemetry.clone(),
        };
        let mut finalizer = StreamingResponseFinalizer::new(
            Some(context),
            ProviderProtocol::AnthropicMessages,
            200,
            true,
            true,
            Some(ProviderProtocol::AnthropicMessages),
            None,
        );
        // Start with a valid SSE prefix (so materialization would otherwise
        // succeed) then overflow the capture cap.
        finalizer.push_client_response(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"model\":\"m\"}}\n\n",
        );
        finalizer.push_client_response(&"a".repeat(STREAM_DIAGNOSTIC_CAPTURE_LIMIT_BYTES));
        finalizer.finish().await;
        telemetry.flush().await.expect("flush telemetry");

        let detail = get_log_detail(&db_path, log_id)
            .expect("read detail")
            .expect("log exists");
        let client_response = detail
            .payload
            .and_then(|payload| payload.client_response)
            .expect("stored client payload");
        assert!(client_response.ends_with(STREAM_DIAGNOSTIC_TRUNCATED_MARKER));

        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn non_stream_materialization_over_limit_returns_502() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fake upstream");
        let addr = listener.local_addr().expect("fake upstream addr");
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut request = [0u8; 4096];
            let _ = socket.read(&mut request).await;
            let body_len = NON_STREAM_MATERIALIZATION_LIMIT_BYTES + 1;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {body_len}\r\n\r\n"
            );
            let _ = socket.write_all(header.as_bytes()).await;
            let chunk = vec![b'a'; 64 * 1024];
            let mut remaining = body_len;
            while remaining > 0 {
                let take = remaining.min(chunk.len());
                if socket.write_all(&chunk[..take]).await.is_err() {
                    break;
                }
                remaining -= take;
            }
        });

        let client = reqwest::Client::new();
        let response = client
            .get(format!("http://{addr}/v1/messages"))
            .send()
            .await
            .expect("fetch fake upstream");
        let state = make_test_state();
        let recorder = NetworkByteRecorder::new(&state, "anthropic");
        let (result, usage, upstream_payload, client_payload, status, _ttft, error, error_source) =
            into_materialized_stream_response(
                response,
                ProviderProtocol::AnthropicMessages,
                ProviderProtocol::OpenAiChatCompletions,
                "mock-provider",
                "mock-model",
                &ReasoningSignatureContext::new("mock-provider", "mock-model"),
                false,
                true,
                true,
                recorder,
                std::time::Instant::now(),
            )
            .await;

        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(result.status(), StatusCode::BAD_GATEWAY);
        assert!(usage.is_none());
        let error = error.expect("limit error must be observable");
        assert!(
            error.contains("buffering limit"),
            "unexpected error: {error}"
        );
        assert_eq!(error_source.as_deref(), Some(ERROR_SOURCE_GATEWAY));
        assert!(
            client_payload
                .as_deref()
                .is_some_and(|payload| payload.contains("buffering limit"))
        );
        assert!(
            upstream_payload
                .as_deref()
                .is_some_and(|payload| payload.len() <= NON_STREAM_MATERIALIZATION_LIMIT_BYTES)
        );
        server.abort();
    }

    #[test]
    fn response_header_timeout_env_parsing_defaults_and_disables() {
        let default = Some(std::time::Duration::from_secs(120));
        assert_eq!(upstream_response_header_timeout_from_value(None), default);
        assert_eq!(
            upstream_response_header_timeout_from_value(Some("")),
            default
        );
        assert_eq!(
            upstream_response_header_timeout_from_value(Some("not-a-number")),
            default
        );
        assert_eq!(
            upstream_response_header_timeout_from_value(Some(" 45 ")),
            Some(std::time::Duration::from_secs(45))
        );
        assert_eq!(upstream_response_header_timeout_from_value(Some("0")), None);
    }

    #[test]
    fn upstream_error_payload_matches_each_client_protocol() {
        let chat = upstream_error_payload(
            ProviderProtocol::OpenAiChatCompletions,
            "overloaded",
            "api_error",
            Some("503"),
        );
        assert_eq!(
            chat.pointer("/error/message").and_then(Value::as_str),
            Some("overloaded")
        );
        assert_eq!(
            chat.pointer("/error/code").and_then(Value::as_str),
            Some("503")
        );
        assert!(chat.get("type").is_none(), "chat keeps the nested shape");

        let responses = upstream_error_payload(
            ProviderProtocol::OpenAiResponses,
            "overloaded",
            "api_error",
            Some("503"),
        );
        assert_eq!(responses.get("type").and_then(Value::as_str), Some("error"));
        assert_eq!(
            responses.get("message").and_then(Value::as_str),
            Some("overloaded")
        );
        assert_eq!(responses.get("code").and_then(Value::as_str), Some("503"));
        assert!(responses.get("error").is_none(), "Responses must not nest");
    }

    #[test]
    fn partial_stream_with_terminal_event_counts_as_complete() {
        let complete = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\"}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        assert!(partial_stream_counts_as_complete(
            ProviderProtocol::AnthropicMessages,
            complete.as_bytes()
        ));

        let truncated = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"half\"}}\n\n",
        );
        assert!(!partial_stream_counts_as_complete(
            ProviderProtocol::AnthropicMessages,
            truncated.as_bytes()
        ));

        let error_after_complete = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\"}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
            "event: error\n",
            "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"busy\"}}\n\n",
        );
        assert!(
            !partial_stream_counts_as_complete(
                ProviderProtocol::AnthropicMessages,
                error_after_complete.as_bytes()
            ),
            "an explicit error event must still fail"
        );
    }

    /// Raw-TCP upstream that writes `body` with a Content-Length differing from
    /// the bytes actually sent, then closes. `extra` bytes beyond the body make
    /// the client stream end with a read error after `body` was delivered;
    /// `body` must fit in the response exactly otherwise.
    async fn spawn_raw_sse_upstream(
        body: &'static str,
        content_length_delta: i64,
    ) -> std::net::SocketAddr {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fake upstream");
        let addr = listener.local_addr().expect("fake upstream addr");
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut request = [0u8; 4096];
            let _ = socket.read(&mut request).await;
            let length = body.len() as i64 + content_length_delta;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {length}\r\n\r\n"
            );
            let _ = socket.write_all(header.as_bytes()).await;
            let _ = socket.write_all(body.as_bytes()).await;
        });
        addr
    }

    async fn materialize_from_addr(
        addr: std::net::SocketAddr,
    ) -> (
        Response,
        Option<UsageStats>,
        Option<String>,
        Option<String>,
        StatusCode,
        Option<String>,
        Option<String>,
    ) {
        let client = reqwest::Client::new();
        let response = client
            .get(format!("http://{addr}/v1/messages"))
            .send()
            .await
            .expect("fetch fake upstream");
        let state = make_test_state();
        let recorder = NetworkByteRecorder::new(&state, "anthropic");
        let (result, usage, _upstream, client_payload, status, _ttft, error, error_source) =
            into_materialized_stream_response(
                response,
                ProviderProtocol::AnthropicMessages,
                ProviderProtocol::AnthropicMessages,
                "mock-provider",
                "mock-model",
                &ReasoningSignatureContext::new("mock-provider", "mock-model"),
                false,
                true,
                true,
                recorder,
                std::time::Instant::now(),
            )
            .await;
        (
            result,
            usage,
            _upstream,
            client_payload,
            status,
            error,
            error_source,
        )
    }

    #[tokio::test]
    async fn materialization_tolerates_tail_read_error_after_terminal_event() {
        let terminal = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_tail\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"mock-model\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":5,\"output_tokens\":0}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"tail-ok\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"input_tokens\":5,\"output_tokens\":2}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        // Promise 64 more bytes than the body: the body stream reports a read
        // error after the complete terminal event was already delivered.
        let addr = spawn_raw_sse_upstream(terminal, 64).await;
        let (result, usage, _upstream, client_payload, status, error, error_source) =
            materialize_from_addr(addr).await;

        assert_eq!(
            status,
            StatusCode::OK,
            "a tail read error after the terminal event must not fail materialization"
        );
        assert_eq!(result.status(), StatusCode::OK);
        assert!(error.is_none());
        assert!(error_source.is_none());
        assert!(
            usage.is_some(),
            "observed usage must survive the tail error"
        );
        let payload: Value = serde_json::from_str(&client_payload.expect("client payload"))
            .expect("decode materialized body");
        assert_eq!(
            payload.pointer("/content/0/text").and_then(Value::as_str),
            Some("tail-ok")
        );
    }

    #[tokio::test]
    async fn truncated_materialization_logs_observed_usage() {
        let truncated = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_trunc\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"mock-model\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":7,\"output_tokens\":0}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"half\"}}\n\n",
        );
        let addr = spawn_raw_sse_upstream(truncated, 0).await;
        let (_result, usage, _upstream, _client_payload, status, error, _error_source) =
            materialize_from_addr(addr).await;

        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(
            error.is_some_and(|error| error.contains("without terminal event")),
            "truncation must still be reported"
        );
        let usage = usage.expect("tokens observed before truncation must be logged");
        assert_eq!(usage.input_tokens, 7);
    }

    #[tokio::test]
    async fn materialization_read_failure_without_terminal_logs_observed_usage() {
        let partial = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_read_fail\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"mock-model\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":9,\"output_tokens\":0}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"half\"}}\n\n",
        );
        // Promise more bytes than the body: the read fails mid-body with no
        // terminal event, so the request must fail but keep the observed usage.
        let addr = spawn_raw_sse_upstream(partial, 64).await;
        let (_result, usage, _upstream, _client_payload, status, error, _error_source) =
            materialize_from_addr(addr).await;

        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(
            error
                .as_deref()
                .is_some_and(|error| error.contains("failed to read upstream stream")),
            "a mid-body read failure must be reported: {error:?}"
        );
        let usage = usage.expect("tokens observed before the read failure must be logged");
        assert_eq!(usage.input_tokens, 9);
    }

    fn health_test_candidate(consecutive_failures: u32) -> SelectedCandidate {
        SelectedCandidate {
            provider_id: "mock-provider".to_string(),
            model_id: "mock-model".to_string(),
            target_protocol: ProviderProtocol::AnthropicMessages,
            cross_protocol: false,
            upstream_stream: false,
            backend_key: "mock-provider:mock-model".to_string(),
            policy: FailoverPolicy {
                consecutive_failures,
                ..FailoverPolicy::default()
            },
            attempt_started_at_ms: 100,
            reasoning_context: ReasoningSignatureContext::new("mock-provider", "mock-model"),
        }
    }

    #[test]
    fn gateway_sourced_materialization_failure_does_not_trip_backend_health() {
        let candidate = health_test_candidate(1);
        let registry = BackendHealthRegistry::new();
        record_non_stream_backend_health(
            &registry,
            &candidate,
            200,
            502,
            Some(ERROR_SOURCE_GATEWAY),
            1_000,
        );
        assert!(
            registry.snapshot().is_empty(),
            "a gateway-side cap breach must not blame the backend"
        );

        // The same status blamed on the upstream does trip the cooldown.
        record_non_stream_backend_health(&registry, &candidate, 200, 502, None, 1_000);
        let snapshot = registry.snapshot();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].consecutive_failures, 1);
    }

    #[test]
    fn handshake_trigger_suppresses_completion_success() {
        let policy = FailoverPolicy {
            triggers: cc_gw_core::health::StatusTriggerSet::from_codes(&["200".to_string()])
                .expect("valid trigger"),
            ..FailoverPolicy::default()
        };
        assert!(handshake_status_suppresses_success(&policy, 200));
        assert!(!handshake_status_suppresses_success(&policy, 201));
    }
}
