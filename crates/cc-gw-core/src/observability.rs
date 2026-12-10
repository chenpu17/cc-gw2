use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::time::Instant;

use anyhow::Result;
use brotli::{CompressorWriter, Decompressor};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, RefreshKind, System};

use crate::billing::{CostFold, PricingEngine, UsageTotals};
use crate::convert::{REASONING_SIGNATURE_PREFIX, REASONING_SIGNATURE_PREFIX_V2};

#[derive(Debug, Clone)]
pub struct RequestLogInput {
    pub timestamp: i64,
    pub session_id: Option<String>,
    pub source_ip: Option<String>,
    /// Identified agent client kind (claude-code / codex / opencode / ...),
    /// or the protocol fallback when no known client signature matched.
    pub client_kind: Option<String>,
    /// Raw User-Agent, truncated by the caller; kept for future
    /// re-classification of unknown clients.
    pub user_agent: Option<String>,
    pub endpoint: String,
    pub provider: String,
    pub model: String,
    pub client_model: Option<String>,
    pub stream: bool,
    pub api_key_id: Option<i64>,
    pub api_key_name: Option<String>,
    pub api_key_value: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct RequestLogUpdate {
    pub latency_ms: Option<i64>,
    pub status_code: Option<i64>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cached_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_creation_tokens: Option<i64>,
    pub cache_write_30m_tokens: Option<i64>,
    pub cache_write_12h_tokens: Option<i64>,
    pub reasoning_tokens: Option<i64>,
    pub ttft_ms: Option<i64>,
    pub tpot_ms: Option<f64>,
    pub error: Option<String>,
    pub error_source: Option<String>,
    /// Extended error context as JSON: failure stage, the full (unsanitized)
    /// error chain, truncated upstream body, and the aggregate failover
    /// attempt chain. Null on success or when nothing extra was captured.
    pub error_detail: Option<String>,
    /// Rewrite the row's provider/model to the backend that actually served
    /// the request. Set when aggregated-model failover picked a later
    /// candidate than the one the row was inserted with; `client_model`
    /// already preserves the requested (aggregate) model name.
    pub provider: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct LogRecord {
    pub id: i64,
    pub timestamp: i64,
    pub session_id: Option<String>,
    pub client_kind: Option<String>,
    pub user_agent: Option<String>,
    pub endpoint: String,
    pub provider: String,
    pub model: String,
    pub client_model: Option<String>,
    pub stream: bool,
    pub latency_ms: Option<i64>,
    pub status_code: Option<i64>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cached_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_creation_tokens: Option<i64>,
    pub cache_write_30m_tokens: Option<i64>,
    pub cache_write_12h_tokens: Option<i64>,
    pub reasoning_tokens: Option<i64>,
    pub ttft_ms: Option<i64>,
    pub tpot_ms: Option<f64>,
    pub error: Option<String>,
    pub error_source: Option<String>,
    pub error_detail: Option<String>,
    pub api_key_id: Option<i64>,
    pub api_key_name: Option<String>,
    pub api_key_value: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct LogListResult {
    pub total: i64,
    pub items: Vec<LogRecord>,
}

/// Strip the encrypted `api_key_value` from a serialized log record, replacing
/// it with a decrypted `api_key_value_masked` preview + `api_key_value_available`
/// flag. Applied everywhere log records leave the server so the AES ciphertext
/// is never shipped to clients (only a masked preview when it can be decrypted).
pub fn mask_log_record_api_key(value: &mut serde_json::Value, home_dir: &std::path::Path) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    let decrypted = object
        .get("api_key_value")
        .and_then(serde_json::Value::as_str)
        .and_then(|value| crate::api_keys::decrypt_log_api_key_value(home_dir, Some(value)));
    object.insert(
        "api_key_value_available".to_string(),
        serde_json::Value::Bool(decrypted.is_some()),
    );
    object.insert(
        "api_key_value_masked".to_string(),
        decrypted
            .map(|value| serde_json::Value::String(crate::api_keys::mask_revealed_key(&value)))
            .unwrap_or(serde_json::Value::Null),
    );
    object.insert("api_key_value".to_string(), serde_json::Value::Null);
}

#[derive(Debug, Serialize)]
pub struct LogPayload {
    pub client_request: Option<String>,
    pub upstream_request: Option<String>,
    pub upstream_response: Option<String>,
    pub client_response: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct LogPayloadUpdate<'a> {
    pub client_request: Option<&'a str>,
    pub upstream_request: Option<&'a str>,
    pub upstream_response: Option<&'a str>,
    pub client_response: Option<&'a str>,
}

#[derive(Debug, Serialize)]
pub struct LogDetail {
    #[serde(flatten)]
    pub record: LogRecord,
    pub payload: Option<LogPayload>,
}

#[derive(Debug, Serialize)]
pub struct ExportLogRecord {
    #[serde(flatten)]
    pub record: LogRecord,
    pub payload: Option<LogPayload>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricsOverviewSection {
    pub requests: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_creation_tokens: i64,
    pub cache_write_30m_tokens: i64,
    pub cache_write_12h_tokens: i64,
    pub reasoning_tokens: i64,
    pub avg_latency_ms: i64,
    /// 任意错误信号（error 非空或 status_code >= 400）的请求数，保留给日志入口。
    pub error_count: i64,
    /// 已观测到的 2xx 成功请求数（与模型工作台 `okRequests` 同口径）。
    pub ok_requests: i64,
    /// 已观测到的 429 限流请求数（与模型工作台 `rateLimitedRequests` 同口径）。
    pub rate_limited_requests: i64,
    /// 终态失败：4xx/5xx 非 429，或无状态码但有 error（与模型工作台同口径）。
    pub failed_requests: i64,
    /// 无状态码且无 error 的请求：仍在进行中或未回写，不计入成功率分母。
    pub pending_requests: i64,
    /// 完成态成功率 = ok / (ok + rate_limited + failed)，取值 0.0–1.0。
    /// pending 被排除；没有任何可判定终态的请求时为 null（而不是 100%）。
    pub success_rate: Option<f64>,
    /// 缓存读取比例 = cache_read_tokens / input_tokens，取值 0.0–1.0。
    /// `input_tokens` 是已包含 cache read/write 的规范总输入，因此不再把
    /// cache read 加回分母；总输入为 0（无 usage 或空窗口）时为 null。
    /// 不做 clamp：异常数据（read > input）保留 > 1.0 暴露问题，而不是掩盖。
    pub cache_read_ratio: Option<f64>,
    /// 范围内已计价请求的成本和（展示货币）；无任何已计价请求时为 null。
    pub cost: Option<f64>,
    /// 范围内未计价（无价模型 / input 未知）的请求数。
    pub unpriced_requests: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricsOverview {
    pub totals: MetricsOverviewSection,
    pub today: MetricsOverviewSection,
    /// Previous local day; drives the today-card delta pills (vs yesterday).
    pub yesterday: MetricsOverviewSection,
    /// Rolling local-day window requested via `?days=`; `None` for callers
    /// that only need the all-time / today / yesterday split.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<MetricsOverviewSection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_days: Option<i64>,
    /// 成本展示货币（"CNY"/"USD"），成本字段均以此币种计。
    pub cost_currency: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyMetric {
    pub date: String,
    pub request_count: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_creation_tokens: i64,
    pub cache_write_30m_tokens: i64,
    pub cache_write_12h_tokens: i64,
    pub reasoning_tokens: i64,
    pub avg_latency_ms: i64,
    /// 当日已计价请求的成本和（展示货币）；全未计价为 null。
    pub cost: Option<f64>,
    pub unpriced_requests: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsageMetric {
    pub model: String,
    pub provider: String,
    pub requests: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    /// Sum of cache-read input over the window; the Usage workspace shows the
    /// cache split per model, while the Models page keeps its own columns.
    pub cache_read_tokens: i64,
    pub cache_creation_tokens: i64,
    pub avg_latency_ms: i64,
    pub avg_ttft_ms: Option<f64>,
    pub avg_tpot_ms: Option<f64>,
    /// 该 (model, provider) 行的成本（展示货币）；未计价为 null。
    pub cost: Option<f64>,
    /// 未计价请求数（该行 compute 无价时等于 requests，否则 0）。
    pub unpriced_requests: i64,
    /// 同一 `days` 窗口内、按 status_code / error 归类的成功请求数（2xx）。
    /// 这些是观测到的真实流量状态，不是主动健康探测。
    pub ok_requests: i64,
    /// 窗口内被限流（status_code = 429）的请求数；同时命中 failed_requests 的排除条件。
    pub rate_limited_requests: i64,
    /// 窗口内失败请求数（4xx/5xx 非 429，或无状态码但有 error）。
    pub failed_requests: i64,
    /// 窗口内仍无定论（无状态码且无 error，视为进行中/未回写）的请求数。
    pub pending_requests: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseInfo {
    pub page_count: i64,
    pub page_size: i64,
    pub freelist_pages: i64,
    pub size_bytes: i64,
    pub file_size_bytes: i64,
    pub wal_size_bytes: i64,
    pub total_bytes: i64,
    pub memory_rss_bytes: Option<i64>,
}

pub struct RuntimeMetricsSampler {
    pid: Pid,
    system: System,
    cpu_count: f32,
    bandwidth_samples: HashMap<String, RuntimeBandwidthSample>,
}

struct RuntimeBandwidthSample {
    captured_at: Instant,
    ingress_bytes: u64,
    egress_bytes: u64,
}

#[derive(Debug, Serialize, Clone, Copy, Default)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeBandwidthMetrics {
    pub ingress_bytes_per_second: f64,
    pub egress_bytes_per_second: f64,
}

impl RuntimeMetricsSampler {
    pub fn new() -> Self {
        let pid = Pid::from_u32(std::process::id());
        let refresh =
            RefreshKind::nothing().with_processes(ProcessRefreshKind::nothing().with_cpu());
        let system = System::new_with_specifics(refresh);
        let cpu_count = std::thread::available_parallelism()
            .map(|count| count.get() as f32)
            .unwrap_or(1.0);

        Self {
            pid,
            system,
            cpu_count,
            bandwidth_samples: HashMap::new(),
        }
    }

    pub fn current_process_cpu_usage_percent(&mut self) -> Option<f64> {
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[self.pid]),
            false,
            ProcessRefreshKind::nothing().with_cpu(),
        );

        self.system.process(self.pid).map(|process| {
            let normalized = process.cpu_usage() / self.cpu_count.max(1.0);
            normalized.clamp(0.0, 100.0) as f64
        })
    }

    pub fn current_bandwidth_metrics(
        &mut self,
        key: &str,
        ingress_bytes: u64,
        egress_bytes: u64,
    ) -> RuntimeBandwidthMetrics {
        let now = Instant::now();
        let previous = self.bandwidth_samples.insert(
            key.to_string(),
            RuntimeBandwidthSample {
                captured_at: now,
                ingress_bytes,
                egress_bytes,
            },
        );

        let Some(previous) = previous else {
            return RuntimeBandwidthMetrics::default();
        };

        let elapsed = now
            .saturating_duration_since(previous.captured_at)
            .as_secs_f64();
        if elapsed <= f64::EPSILON {
            return RuntimeBandwidthMetrics::default();
        }

        RuntimeBandwidthMetrics {
            ingress_bytes_per_second: ingress_bytes.saturating_sub(previous.ingress_bytes) as f64
                / elapsed,
            egress_bytes_per_second: egress_bytes.saturating_sub(previous.egress_bytes) as f64
                / elapsed,
        }
    }
}

#[derive(Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ClientActivityMetrics {
    pub unique_source_ips: i64,
    pub unique_session_ids: i64,
}

#[derive(Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RecentThroughputMetrics {
    pub requests_per_minute: i64,
    pub output_tokens_per_minute: i64,
}

/// Raw request/token sums over an arbitrary window — the caller derives
/// per-minute rates by dividing by the window length, so a 10-minute TPM is
/// not conflated with the 1-minute `RecentThroughputMetrics` semantics.
#[derive(Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RecentTokenThroughputTotals {
    pub requests: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
}

#[derive(Debug, Default)]
pub struct LogQuery {
    pub limit: i64,
    pub offset: i64,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub endpoint: Option<String>,
    pub status: Option<String>,
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub api_key_ids: Option<Vec<i64>>,
    pub client_kind: Option<String>,
    /// Exact session id — isolates one client conversation across turns.
    pub session: Option<String>,
    /// Free-text keyword matched (substring) across provider, model,
    /// client_model, session_id, error, and endpoint.
    pub q: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct UsageStats {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_creation_tokens: i64,
    /// OpenAI GPT-5.6+/GPT-6 cache-write TTL split. `None` = not reported.
    pub cache_write_30m_tokens: Option<i64>,
    pub cache_write_12h_tokens: Option<i64>,
    /// Reasoning subset of `output_tokens`; never billed separately.
    pub reasoning_tokens: Option<i64>,
}

fn compress_payload(value: &str) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    {
        let mut writer = CompressorWriter::new(&mut output, 4096, 1, 22);
        writer.write_all(value.as_bytes())?;
        writer.flush()?;
    }
    Ok(output)
}

fn decompress_payload(value: Option<Vec<u8>>) -> Option<String> {
    let value = value?;
    if value.is_empty() {
        return Some(String::new());
    }

    let mut decompressed = Vec::new();
    let mut reader = Decompressor::new(value.as_slice(), 4096);
    if reader.read_to_end(&mut decompressed).is_ok() {
        return String::from_utf8(decompressed).ok();
    }

    String::from_utf8(value).ok()
}

fn open_db(db_path: &Path) -> Result<Connection> {
    // Every connection must enable `foreign_keys` (it is per-connection), which
    // the shared helper guarantees; this is also where the busy timeout and
    // WAL-friendly `synchronous=NORMAL` are applied.
    crate::storage::open_connection(db_path)
}

fn current_process_memory_rss_bytes() -> Option<i64> {
    let pid = Pid::from_u32(std::process::id());
    let refresh =
        RefreshKind::nothing().with_processes(ProcessRefreshKind::nothing().with_memory());
    let mut system = System::new_with_specifics(refresh);
    system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    system.process(pid).map(|process| process.memory() as i64)
}

fn today_key() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

fn local_datetime_millis(value: chrono::NaiveDateTime) -> i64 {
    match value.and_local_timezone(chrono::Local) {
        chrono::LocalResult::Single(value) => value.timestamp_millis(),
        chrono::LocalResult::Ambiguous(earliest, _) => earliest.timestamp_millis(),
        chrono::LocalResult::None => value.and_utc().timestamp_millis(),
    }
}

fn local_day_bounds_millis(date: chrono::NaiveDate) -> (i64, i64) {
    let start = date
        .and_hms_opt(0, 0, 0)
        .expect("midnight is a valid local time");
    let next_start = date
        .succ_opt()
        .expect("local date has a next day")
        .and_hms_opt(0, 0, 0)
        .expect("midnight is a valid local time");
    (
        local_datetime_millis(start),
        local_datetime_millis(next_start),
    )
}

fn local_today_bounds_millis() -> (i64, i64) {
    local_day_bounds_millis(chrono::Local::now().date_naive())
}

fn local_daily_range_start_millis(days: i64) -> i64 {
    let days = days.max(1) as u64;
    let today = chrono::Local::now().date_naive();
    let start_date = today
        .checked_sub_days(chrono::Days::new(days.saturating_sub(1)))
        .unwrap_or(today);
    local_day_bounds_millis(start_date).0
}

pub fn insert_request_log(db_path: &Path, input: &RequestLogInput) -> Result<i64> {
    let conn = open_db(db_path)?;
    conn.execute(
        "INSERT INTO request_logs (
          timestamp, session_id, source_ip, client_kind, user_agent,
          endpoint, provider, model, client_model, stream,
          api_key_id, api_key_name, api_key_value
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            input.timestamp,
            input.session_id,
            input.source_ip,
            input.client_kind,
            input.user_agent,
            input.endpoint,
            input.provider,
            input.model,
            input.client_model,
            if input.stream { 1 } else { 0 },
            input.api_key_id,
            input.api_key_name,
            input.api_key_value
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

fn update_request_log_row(conn: &Connection, id: i64, update: &RequestLogUpdate) -> Result<()> {
    conn.execute(
        "UPDATE request_logs
         SET latency_ms = ?2,
             status_code = ?3,
             input_tokens = ?4,
             output_tokens = ?5,
             cached_tokens = ?6,
             cache_read_tokens = ?7,
             cache_creation_tokens = ?8,
             cache_write_30m_tokens = ?9,
             cache_write_12h_tokens = ?10,
             reasoning_tokens = ?11,
             ttft_ms = ?12,
             tpot_ms = ?13,
             error = ?14,
             error_source = ?15,
             provider = COALESCE(?16, provider),
             model = COALESCE(?17, model),
             error_detail = ?18
         WHERE id = ?1",
        params![
            id,
            update.latency_ms,
            update.status_code,
            update.input_tokens,
            update.output_tokens,
            update.cached_tokens,
            update.cache_read_tokens,
            update.cache_creation_tokens,
            update.cache_write_30m_tokens,
            update.cache_write_12h_tokens,
            update.reasoning_tokens,
            update.ttft_ms,
            update.tpot_ms,
            update.error,
            update.error_source,
            update.provider,
            update.model,
            update.error_detail
        ],
    )?;
    Ok(())
}

pub fn finalize_request_log(db_path: &Path, id: i64, update: &RequestLogUpdate) -> Result<()> {
    let conn = open_db(db_path)?;
    update_request_log_row(&conn, id, update)
}

/// Finalize request logs left "in progress" by a previous process that exited
/// before it could finalize them. Returns the number of rows updated.
pub fn finalize_stale_request_logs(db_path: &Path) -> Result<u64> {
    let conn = open_db(db_path)?;
    let updated = conn.execute(
        "UPDATE request_logs
         SET status_code = 499,
             error = 'gateway restarted before request completed',
             error_source = 'gateway'
         WHERE status_code IS NULL",
        [],
    )?;
    Ok(updated as u64)
}

fn redact_prefixed_tokens(input: &str, prefix: &str, replacement: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(position) = rest.find(prefix) {
        output.push_str(&rest[..position]);
        output.push_str(replacement);
        let tail = &rest[position + prefix.len()..];
        // Base64URL plus the `.` that separates the v2 payload from its MAC.
        let end = tail
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.'))
            .unwrap_or(tail.len());
        rest = &tail[end..];
    }
    output.push_str(rest);
    output
}

fn redact_json_string_field(input: &str, field: &str, replacement: &str) -> String {
    let needle = format!("\"{field}\"");
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(position) = rest.find(&needle) {
        output.push_str(&rest[..position]);
        let after = &rest[position..];
        let Some(colon) = after.find(':') else {
            output.push_str(after);
            return output;
        };
        let (before_value, value_and_after) = after.split_at(colon + 1);
        output.push_str(before_value);

        let trimmed_start = value_and_after.len() - value_and_after.trim_start().len();
        output.push_str(&value_and_after[..trimmed_start]);
        let value = &value_and_after[trimmed_start..];
        let Some(value) = value.strip_prefix('"') else {
            rest = value_and_after;
            continue;
        };

        let mut escaped = false;
        let mut end = None;
        for (index, character) in value.char_indices() {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                end = Some(index);
                break;
            }
        }
        let Some(end) = end else {
            rest = value_and_after;
            continue;
        };
        output.push('"');
        output.push_str(replacement);
        output.push('"');
        rest = &value[end + 1..];
    }
    output.push_str(rest);
    output
}

/// Reasoning continuity state is replayable credential material: a stored
/// signature or `encrypted_content` blob lets anyone who can read the log
/// database reconstruct the model's private reasoning. Redact both before
/// payloads are compressed into `request_payloads`; the live proxy path still
/// forwards them untouched.
fn redact_replayable_reasoning_state(payload: &str) -> String {
    let payload = redact_prefixed_tokens(
        payload,
        REASONING_SIGNATURE_PREFIX,
        "[cc-gw reasoning state]",
    );
    let payload = redact_prefixed_tokens(
        &payload,
        REASONING_SIGNATURE_PREFIX_V2,
        "[cc-gw reasoning state]",
    );
    redact_json_string_field(&payload, "encrypted_content", "[redacted]")
}

pub fn upsert_request_payload(
    db_path: &Path,
    request_id: i64,
    payload: &LogPayloadUpdate<'_>,
) -> Result<()> {
    if payload.client_request.is_none()
        && payload.upstream_request.is_none()
        && payload.upstream_response.is_none()
        && payload.client_response.is_none()
    {
        return Ok(());
    }
    let conn = open_db(db_path)?;
    let client_request_blob = payload
        .client_request
        .map(redact_replayable_reasoning_state)
        .map(|payload| compress_payload(&payload))
        .transpose()?;
    let upstream_request_blob = payload
        .upstream_request
        .map(redact_replayable_reasoning_state)
        .map(|payload| compress_payload(&payload))
        .transpose()?;
    let upstream_response_blob = payload
        .upstream_response
        .map(redact_replayable_reasoning_state)
        .map(|payload| compress_payload(&payload))
        .transpose()?;
    let client_response_blob = payload
        .client_response
        .map(redact_replayable_reasoning_state)
        .map(|payload| compress_payload(&payload))
        .transpose()?;
    conn.execute(
        "INSERT INTO request_payloads (
           request_id, client_request, upstream_request, upstream_response, client_response
         )
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(request_id) DO UPDATE SET
           client_request = COALESCE(excluded.client_request, request_payloads.client_request),
           upstream_request = COALESCE(excluded.upstream_request, request_payloads.upstream_request),
           upstream_response = COALESCE(excluded.upstream_response, request_payloads.upstream_response),
           client_response = COALESCE(excluded.client_response, request_payloads.client_response)",
        params![
            request_id,
            client_request_blob,
            upstream_request_blob,
            upstream_response_blob,
            client_response_blob
        ],
    )?;
    Ok(())
}

fn upsert_daily_metrics_row(
    conn: &Connection,
    endpoint: &str,
    latency_ms: i64,
    usage: &UsageStats,
) -> Result<()> {
    let date = today_key();
    conn.execute(
        "INSERT INTO daily_metrics (
           date, endpoint, request_count, total_input_tokens, total_output_tokens,
           total_cached_tokens, total_cache_read_tokens, total_cache_creation_tokens,
           total_cache_write_30m_tokens, total_cache_write_12h_tokens, total_reasoning_tokens,
           total_latency_ms
         ) VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(date, endpoint) DO UPDATE SET
           request_count = daily_metrics.request_count + 1,
           total_input_tokens = daily_metrics.total_input_tokens + excluded.total_input_tokens,
           total_output_tokens = daily_metrics.total_output_tokens + excluded.total_output_tokens,
           total_cached_tokens = daily_metrics.total_cached_tokens + excluded.total_cached_tokens,
           total_cache_read_tokens = daily_metrics.total_cache_read_tokens + excluded.total_cache_read_tokens,
           total_cache_creation_tokens = daily_metrics.total_cache_creation_tokens + excluded.total_cache_creation_tokens,
           total_cache_write_30m_tokens = daily_metrics.total_cache_write_30m_tokens + excluded.total_cache_write_30m_tokens,
           total_cache_write_12h_tokens = daily_metrics.total_cache_write_12h_tokens + excluded.total_cache_write_12h_tokens,
           total_reasoning_tokens = daily_metrics.total_reasoning_tokens + excluded.total_reasoning_tokens,
           total_latency_ms = daily_metrics.total_latency_ms + excluded.total_latency_ms",
        params![
            date,
            endpoint,
            usage.input_tokens,
            usage.output_tokens,
            usage.cached_tokens,
            usage.cache_read_tokens,
            usage.cache_creation_tokens,
            usage.cache_write_30m_tokens.unwrap_or(0),
            usage.cache_write_12h_tokens.unwrap_or(0),
            usage.reasoning_tokens.unwrap_or(0),
            latency_ms
        ],
    )?;
    Ok(())
}

pub fn increment_daily_metrics(
    db_path: &Path,
    endpoint: &str,
    latency_ms: i64,
    usage: &UsageStats,
) -> Result<()> {
    let conn = open_db(db_path)?;
    upsert_daily_metrics_row(&conn, endpoint, latency_ms, usage)
}

/// One request's terminal telemetry write, applied atomically.
#[derive(Debug, Clone, Copy)]
pub struct RequestLogFinalizeBundle<'a> {
    pub id: i64,
    pub update: &'a RequestLogUpdate,
    pub endpoint: &'a str,
    pub latency_ms: i64,
    pub usage: &'a UsageStats,
    /// `None` keeps the historical behavior for terminal paths that never
    /// attributed usage to an API key (e.g. transport failures).
    pub api_key_id: Option<i64>,
}

/// Finalize a request and roll up its usage in a single transaction so the
/// request log, daily metrics, and API-key counters cannot disagree after a
/// partial failure. A mid-transaction error rolls back all three writes.
pub fn finalize_request_log_bundle(
    db_path: &Path,
    bundle: &RequestLogFinalizeBundle<'_>,
) -> Result<()> {
    let mut conn = open_db(db_path)?;
    let tx = conn.transaction()?;
    update_request_log_row(&tx, bundle.id, bundle.update)?;
    upsert_daily_metrics_row(&tx, bundle.endpoint, bundle.latency_ms, bundle.usage)?;
    if let Some(api_key_id) = bundle.api_key_id {
        crate::api_keys::record_api_key_usage_on(&tx, api_key_id, bundle.usage)?;
    }
    tx.commit()?;
    Ok(())
}

fn build_log_filters(query: &LogQuery) -> (String, Vec<String>) {
    let mut conditions: Vec<String> = Vec::new();
    let mut params = Vec::new();

    if let Some(provider) = &query.provider {
        conditions.push("provider = ?".to_string());
        params.push(provider.clone());
    }
    if let Some(endpoint) = &query.endpoint {
        conditions.push("endpoint = ?".to_string());
        params.push(endpoint.clone());
    }
    if let Some(client_kind) = &query.client_kind {
        conditions.push("client_kind = ?".to_string());
        params.push(client_kind.clone());
    }
    if let Some(model) = &query.model {
        // The table shows the model the client *requested* (client_model),
        // while `model` holds the routed target. Filtering by what the user
        // sees should match either side instead of silently returning zero.
        conditions.push("(model = ? OR client_model = ?)".to_string());
        params.push(model.clone());
        params.push(model.clone());
    }
    if let Some(session) = &query.session {
        conditions.push("session_id = ?".to_string());
        params.push(session.clone());
    }
    if let Some(status) = &query.status {
        if status == "success" {
            conditions.push("status_code IS NOT NULL".to_string());
            conditions.push("status_code < 400".to_string());
            conditions.push("error IS NULL".to_string());
        } else if status == "error" {
            conditions.push("(error IS NOT NULL OR status_code >= 400)".to_string());
        }
    }
    if let Some(from) = query.from {
        conditions.push("timestamp >= ?".to_string());
        params.push(from.to_string());
    }
    if let Some(to) = query.to {
        conditions.push("timestamp <= ?".to_string());
        params.push(to.to_string());
    }
    if let Some(keyword) = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        // Treat LIKE wildcards in user input as literals: without escaping,
        // searching `%` would match every row. SQLite's LIKE is
        // case-insensitive for ASCII by default, which is what we want here.
        let escaped = keyword
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let pattern = format!("%{escaped}%");
        conditions.push(
            "(provider LIKE ? ESCAPE '\\' OR model LIKE ? ESCAPE '\\' OR \
             client_model LIKE ? ESCAPE '\\' OR session_id LIKE ? ESCAPE '\\' OR \
             error LIKE ? ESCAPE '\\' OR endpoint LIKE ? ESCAPE '\\')"
                .to_string(),
        );
        for _ in 0..6 {
            params.push(pattern.clone());
        }
    }
    if let Some(api_key_ids) = query
        .api_key_ids
        .as_ref()
        .filter(|values| !values.is_empty())
    {
        let placeholders = std::iter::repeat_n("?", api_key_ids.len())
            .collect::<Vec<_>>()
            .join(", ");
        conditions.push(format!("api_key_id IN ({placeholders})"));
        for api_key_id in api_key_ids {
            params.push(api_key_id.to_string());
        }
    }

    let where_clause = if conditions.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conditions.join(" AND "))
    };

    (where_clause, params)
}

fn bind_strings<'a>(
    mut stmt: rusqlite::Statement<'a>,
    string_params: &[String],
    limit: Option<i64>,
    offset: Option<i64>,
) -> Result<Vec<LogRecord>> {
    let mut values: Vec<rusqlite::types::Value> = string_params
        .iter()
        .cloned()
        .map(rusqlite::types::Value::from)
        .collect();
    if let Some(limit) = limit {
        values.push(rusqlite::types::Value::from(limit));
    }
    if let Some(offset) = offset {
        values.push(rusqlite::types::Value::from(offset));
    }

    let rows = stmt.query_map(rusqlite::params_from_iter(values.iter()), |row| {
        Ok(LogRecord {
            id: row.get(0)?,
            timestamp: row.get(1)?,
            session_id: row.get(2)?,
            endpoint: row.get(3)?,
            provider: row.get(4)?,
            model: row.get(5)?,
            client_model: row.get(6)?,
            stream: row.get::<_, i64>(7)? != 0,
            latency_ms: row.get(8)?,
            status_code: row.get(9)?,
            input_tokens: row.get(10)?,
            output_tokens: row.get(11)?,
            cached_tokens: row.get(12)?,
            cache_read_tokens: row.get(13)?,
            cache_creation_tokens: row.get(14)?,
            cache_write_30m_tokens: row.get(15)?,
            cache_write_12h_tokens: row.get(16)?,
            reasoning_tokens: row.get(17)?,
            ttft_ms: row.get(18)?,
            tpot_ms: row.get(19)?,
            error: row.get(20)?,
            error_source: row.get(21)?,
            error_detail: row.get(22)?,
            api_key_id: row.get(23)?,
            api_key_name: row.get(24)?,
            api_key_value: row.get(25)?,
            client_kind: row.get(26)?,
            user_agent: row.get(27)?,
        })
    })?;

    let mut items = Vec::new();
    for row in rows {
        items.push(row?);
    }
    Ok(items)
}

fn build_log_payload(
    legacy_prompt: Option<Vec<u8>>,
    legacy_response: Option<Vec<u8>>,
    client_request: Option<Vec<u8>>,
    upstream_request: Option<Vec<u8>>,
    upstream_response: Option<Vec<u8>>,
    client_response: Option<Vec<u8>>,
) -> Option<LogPayload> {
    let client_request =
        decompress_payload(client_request).or_else(|| decompress_payload(legacy_prompt));
    let client_response =
        decompress_payload(client_response).or_else(|| decompress_payload(legacy_response));
    let upstream_request = decompress_payload(upstream_request);
    let upstream_response = decompress_payload(upstream_response);

    if client_request.is_none()
        && upstream_request.is_none()
        && upstream_response.is_none()
        && client_response.is_none()
    {
        None
    } else {
        Some(LogPayload {
            client_request,
            upstream_request,
            upstream_response,
            client_response,
        })
    }
}

pub fn query_logs(db_path: &Path, query: &LogQuery) -> Result<LogListResult> {
    let conn = open_db(db_path)?;
    let limit = query.limit.clamp(1, 200);
    let offset = query.offset.max(0);
    let (where_clause, params) = build_log_filters(query);

    let count_sql = format!("SELECT COUNT(*) FROM request_logs {where_clause}");
    let total: i64 = conn.query_row(
        &count_sql,
        rusqlite::params_from_iter(params.iter()),
        |row| row.get(0),
    )?;

    let sql = format!(
        "SELECT id, timestamp, session_id, endpoint, provider, model, client_model,
                stream, latency_ms, status_code, input_tokens, output_tokens,
                cached_tokens, cache_read_tokens, cache_creation_tokens,
                cache_write_30m_tokens, cache_write_12h_tokens, reasoning_tokens,
                ttft_ms, tpot_ms,
                error, error_source, error_detail, api_key_id, api_key_name, api_key_value,
                client_kind, user_agent
         FROM request_logs
         {where_clause}
         ORDER BY timestamp DESC
         LIMIT ? OFFSET ?"
    );
    let stmt = conn.prepare(&sql)?;
    let items = bind_strings(stmt, &params, Some(limit), Some(offset))?;

    Ok(LogListResult { total, items })
}

/// Filters for the session rollup. Sessions without any recorded id (single
/// one-shot requests, clients that never sent a session header) are excluded:
/// aggregating them under a synthetic id would invent conversations.
#[derive(Debug, Default)]
pub struct SessionQuery {
    pub limit: i64,
    pub offset: i64,
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub endpoint: Option<String>,
    pub client_kind: Option<String>,
    /// Substring matched against the session id only.
    pub q: Option<String>,
}

/// One conversation rolled up from `request_logs`. Token sums stay `None`
/// when no row in the group reported usage, so the UI can render `—` instead
/// of a misleading zero; `unpriced_requests` counts rows the pricing engine
/// could not price.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    pub session_id: String,
    /// Downstream API key that owns the session. `None` covers rows recorded
    /// before the column existed (and the wildcard key). Together with
    /// `session_id` this is the identity: two named keys that happen to send
    /// the same client session id are different conversations.
    pub api_key_id: Option<i64>,
    pub api_key_name: Option<String>,
    pub requests: i64,
    pub failures: i64,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_creation_tokens: Option<i64>,
    pub cache_write_30m_tokens: Option<i64>,
    pub cache_write_12h_tokens: Option<i64>,
    pub reasoning_tokens: Option<i64>,
    pub first_seen: i64,
    pub last_seen: i64,
    pub clients: Vec<String>,
    pub models: Vec<String>,
    pub endpoints: Vec<String>,
    pub cost: Option<f64>,
    pub unpriced_requests: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionListResult {
    pub total: i64,
    pub items: Vec<SessionSummary>,
}

/// SQL conditions shared by every pass of the session rollup. The same
/// predicates must apply to the page-selection query and the aggregation
/// query, otherwise a session admitted by its in-window activity would drag
/// its out-of-window turns back into the rollup.
fn build_session_conditions(query: &SessionQuery) -> (Vec<String>, Vec<Box<dyn rusqlite::ToSql>>) {
    let mut conditions = vec![
        "session_id IS NOT NULL".to_string(),
        "session_id <> ''".to_string(),
    ];
    let mut params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();

    if let Some(from) = query.from {
        conditions.push("timestamp >= ?".to_string());
        params.push(Box::new(from));
    }
    if let Some(to) = query.to {
        conditions.push("timestamp <= ?".to_string());
        params.push(Box::new(to));
    }
    if let Some(endpoint) = query.endpoint.as_deref().filter(|value| !value.is_empty()) {
        conditions.push("endpoint = ?".to_string());
        params.push(Box::new(endpoint.to_string()));
    }
    if let Some(client_kind) = query
        .client_kind
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        conditions.push("client_kind = ?".to_string());
        params.push(Box::new(client_kind.to_string()));
    }
    if let Some(keyword) = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let escaped = keyword
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        conditions.push("session_id LIKE ? ESCAPE '\\'".to_string());
        params.push(Box::new(format!("%{escaped}%")));
    }

    (conditions, params)
}

fn build_session_filters(query: &SessionQuery) -> (String, Vec<Box<dyn rusqlite::ToSql>>) {
    let (conditions, params) = build_session_conditions(query);
    (format!(" WHERE {}", conditions.join(" AND ")), params)
}

/// Composite identity. Named API keys keep independent sessions even when a
/// client reuses the same session header; rows without a key (legacy, or the
/// shared wildcard) use 0 so they stay comparable in SQL.
type SessionIdentity = (i64, String);

fn session_identity_token(api_key_id: i64, session_id: &str) -> String {
    format!("{api_key_id}\u{1f}{session_id}")
}


fn add_optional_sum(target: &mut Option<i64>, value: Option<i64>) {
    if let Some(value) = value {
        *target = Some(target.unwrap_or(0) + value);
    }
}

/// Roll request logs up by session id over the selected window.
///
/// Two passes keep the page boundary at the session level: the first page
/// selects the N most recent session ids, the second aggregates every
/// (model, provider, endpoint, client) group belonging to those ids. Costs
/// are folded per group so mixed-model sessions sum exact per-model prices
/// instead of pricing an aggregate token blob. `session_id` is the only
/// supported identity — gateway gaps are not presented as tool spans.
pub fn query_sessions(
    db_path: &Path,
    query: &SessionQuery,
    pricing: &PricingEngine,
) -> Result<SessionListResult> {
    let conn = open_db(db_path)?;
    let limit = query.limit.clamp(1, 100);
    let offset = query.offset.max(0);

    let (where_clause, params) = build_session_filters(query);
    // Distinct *pairs*: the same client session id under two named keys is
    // two conversations, so counting DISTINCT session_id alone undercounts.
    let total: i64 = conn.query_row(
        &format!(
            "SELECT COUNT(*) FROM (
                 SELECT session_id, COALESCE(api_key_id, 0)
                 FROM request_logs {where_clause}
                 GROUP BY session_id, COALESCE(api_key_id, 0)
             )"
        ),
        rusqlite::params_from_iter(params.iter().map(|value| value.as_ref())),
        |row| row.get(0),
    )?;

    let (where_clause, mut page_params) = build_session_filters(query);
    page_params.push(Box::new(limit));
    page_params.push(Box::new(offset));
    let mut ids_stmt = conn.prepare(&format!(
        "SELECT session_id, COALESCE(api_key_id, 0) AS key_id, MAX(timestamp) AS last_seen
         FROM request_logs
         {where_clause}
         GROUP BY session_id, COALESCE(api_key_id, 0)
         ORDER BY last_seen DESC, session_id ASC, key_id ASC
         LIMIT ? OFFSET ?"
    ))?;
    let ids: Vec<SessionIdentity> = ids_stmt
        .query_map(
            rusqlite::params_from_iter(page_params.iter().map(|value| value.as_ref())),
            |row| Ok((row.get(1)?, row.get(0)?)),
        )?
        .collect::<rusqlite::Result<_>>()?;

    if ids.is_empty() {
        return Ok(SessionListResult {
            total,
            items: Vec::new(),
        });
    }

    // Re-apply the same window/endpoint/client filters to the aggregation
    // pass, then restrict to the page's composite identities. Without the
    // first half a session seen today would contribute its older turns too.
    let identity_rows = std::iter::repeat("(?, ?)")
        .take(ids.len())
        .collect::<Vec<_>>()
        .join(",");
    let (filter_conditions, filter_params) = build_session_conditions(query);
    let sql = format!(
        "SELECT session_id, COALESCE(api_key_id, 0), MAX(api_key_name),
                model, provider, endpoint, client_kind,
                COUNT(*),
                SUM(CASE WHEN status_code IS NOT NULL AND status_code >= 400 THEN 1 ELSE 0 END),
                SUM(input_tokens), SUM(output_tokens), SUM(cached_tokens),
                SUM(cache_read_tokens), SUM(cache_creation_tokens),
                SUM(cache_write_30m_tokens), SUM(cache_write_12h_tokens),
                SUM(reasoning_tokens),
                SUM(CASE WHEN input_tokens IS NULL THEN 1 ELSE 0 END),
                {},
                {},
                MIN(timestamp), MAX(timestamp)
         FROM request_logs
         WHERE {} AND (COALESCE(api_key_id, 0), session_id) IN (VALUES {identity_rows})
         GROUP BY session_id, COALESCE(api_key_id, 0), model, provider, endpoint, client_kind",
        crate::billing::BILLABLE_INPUT_SUM_SQL,
        crate::billing::LEGACY_WRITE_SUM_SQL,
        filter_conditions.join(" AND ")
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut group_params: Vec<Box<dyn rusqlite::ToSql>> = filter_params;
    for (key_id, session_id) in &ids {
        group_params.push(Box::new(*key_id));
        group_params.push(Box::new(session_id.clone()));
    }
    let mut rows = stmt.query(rusqlite::params_from_iter(
        group_params.iter().map(|value| value.as_ref()),
    ))?;

    let mut sessions: HashMap<String, SessionSummary> = HashMap::new();
    let mut folds: HashMap<String, CostFold> = HashMap::new();
    while let Some(row) = rows.next()? {
        let session_id: String = row.get(0)?;
        let api_key_id: i64 = row.get(1)?;
        let api_key_name: Option<String> = row.get(2)?;
        let model: String = row.get(3)?;
        let provider: String = row.get(4)?;
        let endpoint: String = row.get(5)?;
        let client_kind: Option<String> = row.get(6)?;
        let requests: i64 = row.get(7)?;
        let failures: i64 = row.get(8)?;
        let unknown_usage: i64 = row.get(17)?;
        let first_seen: i64 = row.get(20)?;
        let last_seen: i64 = row.get(21)?;

        let identity = session_identity_token(api_key_id, &session_id);
        let summary = sessions
            .entry(identity.clone())
            .or_insert_with(|| SessionSummary {
                session_id: session_id.clone(),
                api_key_id: (api_key_id != 0).then_some(api_key_id),
                api_key_name: api_key_name.clone().filter(|value| !value.is_empty()),
                requests: 0,
                failures: 0,
                input_tokens: None,
                output_tokens: None,
                cache_read_tokens: None,
                cache_creation_tokens: None,
                cache_write_30m_tokens: None,
                cache_write_12h_tokens: None,
                reasoning_tokens: None,
                first_seen,
                last_seen,
                clients: Vec::new(),
                models: Vec::new(),
                endpoints: Vec::new(),
                cost: None,
                unpriced_requests: 0,
            });
        if summary.api_key_name.is_none() {
            summary.api_key_name = api_key_name.filter(|value| !value.is_empty());
        }
        summary.requests += requests;
        summary.failures += failures;
        summary.first_seen = summary.first_seen.min(first_seen);
        summary.last_seen = summary.last_seen.max(last_seen);
        if !model.is_empty() && !summary.models.contains(&model) {
            summary.models.push(model.clone());
        }
        if !endpoint.is_empty() && !summary.endpoints.contains(&endpoint) {
            summary.endpoints.push(endpoint.clone());
        }
        if let Some(client) = client_kind.filter(|value| !value.is_empty()) {
            if !summary.clients.contains(&client) {
                summary.clients.push(client);
            }
        }

        let usage = UsageTotals {
            input: row.get(9)?,
            output: row.get(10)?,
            cache_read: row.get(12)?,
            cache_creation: row.get(13)?,
            cache_write_30m: row.get(14)?,
            cache_write_12h: row.get(15)?,
            legacy_write: row.get(19)?,
            billable_input: row.get(18)?,
        };
        add_optional_sum(&mut summary.input_tokens, usage.input);
        add_optional_sum(&mut summary.output_tokens, usage.output);
        add_optional_sum(&mut summary.cache_read_tokens, usage.cache_read);
        add_optional_sum(&mut summary.cache_creation_tokens, usage.cache_creation);
        add_optional_sum(&mut summary.cache_write_30m_tokens, usage.cache_write_30m);
        add_optional_sum(&mut summary.cache_write_12h_tokens, usage.cache_write_12h);
        add_optional_sum(&mut summary.reasoning_tokens, row.get(16)?);

        let breakdown = pricing.compute(&model, Some(&provider), &usage);
        folds
            .entry(identity)
            .or_default()
            .add(breakdown, requests, unknown_usage);
    }

    let mut items = Vec::with_capacity(ids.len());
    for (key_id, session_id) in ids {
        let identity = session_identity_token(key_id, &session_id);
        let Some(mut summary) = sessions.remove(&identity) else {
            continue;
        };
        summary.clients.sort();
        summary.models.sort();
        summary.endpoints.sort();
        if let Some(fold) = folds.remove(&identity) {
            let (cost, unpriced_requests) = fold.finish();
            summary.cost = cost;
            summary.unpriced_requests = unpriced_requests;
        }
        items.push(summary);
    }

    Ok(SessionListResult { total, items })
}

/// Whether the gateway has ever recorded a request. Deliberately unfiltered:
/// the dashboard uses it to decide whether onboarding guidance may stay
/// collapsed, and an endpoint-scoped summary must not make an idle filter look
/// like a fresh install.
pub fn has_any_request_log(db_path: &Path) -> Result<bool> {
    let conn = open_db(db_path)?;
    let exists: i64 = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM request_logs LIMIT 1)",
        [],
        |row| row.get(0),
    )?;
    Ok(exists != 0)
}

pub fn get_log_detail(db_path: &Path, id: i64) -> Result<Option<LogDetail>> {
    let conn = open_db(db_path)?;
    let mut stmt = conn.prepare(
        "SELECT id, timestamp, session_id, endpoint, provider, model, client_model,
                stream, latency_ms, status_code, input_tokens, output_tokens,
                cached_tokens, cache_read_tokens, cache_creation_tokens,
                cache_write_30m_tokens, cache_write_12h_tokens, reasoning_tokens,
                ttft_ms, tpot_ms,
                error, error_source, error_detail, api_key_id, api_key_name, api_key_value,
                client_kind, user_agent
         FROM request_logs WHERE id = ?1",
    )?;
    let result: Option<LogRecord> = stmt
        .query_row(params![id], |row| {
            Ok(LogRecord {
                id: row.get(0)?,
                timestamp: row.get(1)?,
                session_id: row.get(2)?,
                endpoint: row.get(3)?,
                provider: row.get(4)?,
                model: row.get(5)?,
                client_model: row.get(6)?,
                stream: row.get::<_, i64>(7)? != 0,
                latency_ms: row.get(8)?,
                status_code: row.get(9)?,
                input_tokens: row.get(10)?,
                output_tokens: row.get(11)?,
                cached_tokens: row.get(12)?,
                cache_read_tokens: row.get(13)?,
                cache_creation_tokens: row.get(14)?,
                cache_write_30m_tokens: row.get(15)?,
                cache_write_12h_tokens: row.get(16)?,
                reasoning_tokens: row.get(17)?,
                ttft_ms: row.get(18)?,
                tpot_ms: row.get(19)?,
                error: row.get(20)?,
                error_source: row.get(21)?,
                error_detail: row.get(22)?,
                api_key_id: row.get(23)?,
                api_key_name: row.get(24)?,
                api_key_value: row.get(25)?,
                client_kind: row.get(26)?,
                user_agent: row.get(27)?,
            })
        })
        .optional()?;
    let Some(record) = result else {
        return Ok(None);
    };
    let payload = conn
        .query_row(
            "SELECT prompt, response, client_request, upstream_request, upstream_response, client_response
             FROM request_payloads WHERE request_id = ?1",
            params![id],
            |row| {
                Ok(build_log_payload(
                    row.get::<_, Option<Vec<u8>>>(0)?,
                    row.get::<_, Option<Vec<u8>>>(1)?,
                    row.get::<_, Option<Vec<u8>>>(2)?,
                    row.get::<_, Option<Vec<u8>>>(3)?,
                    row.get::<_, Option<Vec<u8>>>(4)?,
                    row.get::<_, Option<Vec<u8>>>(5)?,
                ))
            },
        )
        .optional()?;
    Ok(Some(LogDetail {
        record,
        payload: payload.flatten(),
    }))
}

pub fn export_logs(db_path: &Path, query: &LogQuery) -> Result<Vec<ExportLogRecord>> {
    let conn = open_db(db_path)?;
    let limit = query.limit.clamp(1, 5000);
    let (where_clause, params) = build_log_filters(query);
    let sql = format!(
        "SELECT l.id, l.timestamp, l.session_id, l.endpoint, l.provider, l.model, l.client_model,
                l.stream, l.latency_ms, l.status_code, l.input_tokens, l.output_tokens,
                l.cached_tokens, l.cache_read_tokens, l.cache_creation_tokens,
                l.cache_write_30m_tokens, l.cache_write_12h_tokens, l.reasoning_tokens,
                l.ttft_ms, l.tpot_ms,
                l.error, l.error_source, l.error_detail, l.api_key_id, l.api_key_name, l.api_key_value,
                l.client_kind, l.user_agent,
                p.prompt, p.response, p.client_request, p.upstream_request, p.upstream_response, p.client_response
         FROM request_logs l
         LEFT JOIN request_payloads p ON p.request_id = l.id
         {where_clause}
         ORDER BY l.timestamp DESC
         LIMIT ?"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut values: Vec<rusqlite::types::Value> = params
        .iter()
        .cloned()
        .map(rusqlite::types::Value::from)
        .collect();
    values.push(limit.into());
    let rows = stmt.query_map(rusqlite::params_from_iter(values.iter()), |row| {
        Ok(ExportLogRecord {
            record: LogRecord {
                id: row.get(0)?,
                timestamp: row.get(1)?,
                session_id: row.get(2)?,
                endpoint: row.get(3)?,
                provider: row.get(4)?,
                model: row.get(5)?,
                client_model: row.get(6)?,
                stream: row.get::<_, i64>(7)? != 0,
                latency_ms: row.get(8)?,
                status_code: row.get(9)?,
                input_tokens: row.get(10)?,
                output_tokens: row.get(11)?,
                cached_tokens: row.get(12)?,
                cache_read_tokens: row.get(13)?,
                cache_creation_tokens: row.get(14)?,
                cache_write_30m_tokens: row.get(15)?,
                cache_write_12h_tokens: row.get(16)?,
                reasoning_tokens: row.get(17)?,
                ttft_ms: row.get(18)?,
                tpot_ms: row.get(19)?,
                error: row.get(20)?,
                error_source: row.get(21)?,
                error_detail: row.get(22)?,
                api_key_id: row.get(23)?,
                api_key_name: row.get(24)?,
                api_key_value: row.get(25)?,
                client_kind: row.get(26)?,
                user_agent: row.get(27)?,
            },
            payload: build_log_payload(
                row.get::<_, Option<Vec<u8>>>(28)?,
                row.get::<_, Option<Vec<u8>>>(29)?,
                row.get::<_, Option<Vec<u8>>>(30)?,
                row.get::<_, Option<Vec<u8>>>(31)?,
                row.get::<_, Option<Vec<u8>>>(32)?,
                row.get::<_, Option<Vec<u8>>>(33)?,
            ),
        })
    })?;
    let mut items = Vec::new();
    for row in rows {
        items.push(row?);
    }
    Ok(items)
}

fn request_log_metrics_section(
    conn: &Connection,
    range: Option<(i64, i64)>,
    endpoint: Option<&str>,
    pricing: &PricingEngine,
) -> Result<MetricsOverviewSection> {
    let select = "SELECT
       COUNT(*),
       COALESCE(SUM(COALESCE(input_tokens, 0)), 0),
       COALESCE(SUM(COALESCE(output_tokens, 0)), 0),
       COALESCE(SUM(COALESCE(cached_tokens, 0)), 0),
       COALESCE(SUM(COALESCE(cache_read_tokens, 0)), 0),
       COALESCE(SUM(COALESCE(cache_creation_tokens, 0)), 0),
       COALESCE(SUM(COALESCE(cache_write_30m_tokens, 0)), 0),
       COALESCE(SUM(COALESCE(cache_write_12h_tokens, 0)), 0),
       COALESCE(SUM(COALESCE(reasoning_tokens, 0)), 0),
       COALESCE(SUM(COALESCE(latency_ms, 0)), 0),
       COUNT(latency_ms),
       COALESCE(SUM(CASE WHEN (error IS NOT NULL OR status_code >= 400) THEN 1 ELSE 0 END), 0),
       COALESCE(SUM(CASE WHEN status_code BETWEEN 200 AND 299 THEN 1 ELSE 0 END), 0),
       COALESCE(SUM(CASE WHEN status_code = 429 THEN 1 ELSE 0 END), 0),
       COALESCE(SUM(CASE WHEN (status_code >= 400 AND status_code != 429)
                          OR (status_code IS NULL AND error IS NOT NULL)
                    THEN 1 ELSE 0 END), 0)
     FROM request_logs";
    let map_row = |row: &rusqlite::Row<'_>| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, i64>(5)?,
            row.get::<_, i64>(6)?,
            row.get::<_, i64>(7)?,
            row.get::<_, i64>(8)?,
            row.get::<_, i64>(9)?,
            row.get::<_, i64>(10)?,
            row.get::<_, i64>(11)?,
            row.get::<_, i64>(12)?,
            row.get::<_, i64>(13)?,
            row.get::<_, i64>(14)?,
        ))
    };
    let row = match (range, endpoint) {
        (Some((since, until)), Some(endpoint)) => conn.query_row(
            &format!("{select} WHERE timestamp >= ?1 AND timestamp < ?2 AND endpoint = ?3"),
            params![since, until, endpoint],
            map_row,
        )?,
        (Some((since, until)), None) => conn.query_row(
            &format!("{select} WHERE timestamp >= ?1 AND timestamp < ?2"),
            params![since, until],
            map_row,
        )?,
        (None, Some(endpoint)) => conn.query_row(
            &format!("{select} WHERE endpoint = ?1"),
            params![endpoint],
            map_row,
        )?,
        (None, None) => conn.query_row(select, [], map_row)?,
    };
    let (cost, unpriced_requests) =
        request_log_metrics_section_cost(conn, range, endpoint, pricing)?;
    let requests = row.0;
    let ok_requests = row.12;
    let rate_limited_requests = row.13;
    let failed_requests = row.14;
    // Three buckets are mutually exclusive (2xx / 429 / terminal failure);
    // whatever remains has neither status nor error and is still pending.
    let pending_requests =
        (requests - ok_requests - rate_limited_requests - failed_requests).max(0);
    let completed_requests = ok_requests + rate_limited_requests + failed_requests;
    let success_rate =
        (completed_requests > 0).then(|| ok_requests as f64 / completed_requests as f64);
    // input_tokens is canonical total input (already includes cache read/write);
    // adding cache_read_tokens back would count cached tokens twice.
    let cache_read_ratio = (row.1 > 0).then(|| row.4 as f64 / row.1 as f64);
    Ok(MetricsOverviewSection {
        requests,
        input_tokens: row.1,
        output_tokens: row.2,
        cached_tokens: row.3,
        cache_read_tokens: row.4,
        cache_creation_tokens: row.5,
        cache_write_30m_tokens: row.6,
        cache_write_12h_tokens: row.7,
        reasoning_tokens: row.8,
        avg_latency_ms: if row.10 > 0 { row.9 / row.10 } else { 0 },
        error_count: row.11,
        ok_requests,
        rate_limited_requests,
        failed_requests,
        pending_requests,
        success_rate,
        cache_read_ratio,
        cost,
        unpriced_requests,
    })
}

/// 范围内按 (model, provider) 分组的成本子行查询 —— SUM 不做 COALESCE，
/// 让「整组 input 未知」自然落成未计价，而不是把未知当 0 冒充免费。
fn request_log_metrics_section_cost(
    conn: &Connection,
    range: Option<(i64, i64)>,
    endpoint: Option<&str>,
    pricing: &PricingEngine,
) -> Result<(Option<f64>, i64)> {
    // GROUP BY 不可省：空范围下无分组的聚合会吐出一行裸 NULL model，
    // 而分组查询空集返回零行 → cost None / unpriced 0，语义正确。
    // unknown_usage 列独立统计 input_tokens IS NULL 的请求数：SUM 忽略
    // NULL，混合用量组的 input 非空会掩盖同组无 usage 的请求。
    let select = format!(
        "SELECT model, provider, COUNT(*),
       SUM(input_tokens), SUM(output_tokens), SUM(cache_read_tokens), SUM(cache_creation_tokens),
       SUM(cache_write_30m_tokens), SUM(cache_write_12h_tokens),
       SUM(CASE WHEN input_tokens IS NULL THEN 1 ELSE 0 END),
       {},
       {}
     FROM request_logs",
        crate::billing::BILLABLE_INPUT_SUM_SQL,
        crate::billing::LEGACY_WRITE_SUM_SQL
    );
    let group_by = " GROUP BY model, provider";
    let (sql, param_values): (String, Vec<Box<dyn rusqlite::ToSql>>) = match (range, endpoint) {
        (Some((since, until)), Some(endpoint)) => (
            format!(
                "{select} WHERE timestamp >= ?1 AND timestamp < ?2 AND endpoint = ?3{group_by}"
            ),
            vec![
                Box::new(since),
                Box::new(until),
                Box::new(endpoint.to_string()),
            ],
        ),
        (Some((since, until)), None) => (
            format!("{select} WHERE timestamp >= ?1 AND timestamp < ?2{group_by}"),
            vec![Box::new(since), Box::new(until)],
        ),
        (None, Some(endpoint)) => (
            format!("{select} WHERE endpoint = ?1{group_by}"),
            vec![Box::new(endpoint.to_string())],
        ),
        (None, None) => (format!("{select}{group_by}"), Vec::new()),
    };
    let mut stmt = conn.prepare(sql.as_str())?;
    let mut rows = stmt.query(rusqlite::params_from_iter(
        param_values.iter().map(|value| value.as_ref()),
    ))?;
    let mut fold = CostFold::default();
    while let Some(row) = rows.next()? {
        let model: String = row.get(0)?;
        let provider: String = row.get(1)?;
        let requests: i64 = row.get(2)?;
        let usage = UsageTotals {
            input: row.get(3)?,
            output: row.get(4)?,
            cache_read: row.get(5)?,
            cache_creation: row.get(6)?,
            cache_write_30m: row.get(7)?,
            cache_write_12h: row.get(8)?,
            legacy_write: row.get(11)?,
            // 逐行钳零后的可计费输入之和（异常 cache>input 不抵扣他行）
            billable_input: row.get(10)?,
        };
        let unknown_usage: i64 = row.get(9)?;
        fold.add(
            pricing.compute(&model, Some(&provider), &usage),
            requests,
            unknown_usage,
        );
    }
    Ok(fold.finish())
}

pub fn get_metrics_overview(
    db_path: &Path,
    endpoint: Option<&str>,
    pricing: &PricingEngine,
) -> Result<MetricsOverview> {
    let conn = open_db(db_path)?;
    let totals = request_log_metrics_section(&conn, None, endpoint, pricing)?;
    let (today_start, tomorrow_start) = local_today_bounds_millis();
    let today_section = request_log_metrics_section(
        &conn,
        Some((today_start, tomorrow_start)),
        endpoint,
        pricing,
    )?;
    // Yesterday = the prior local calendar day, computed DST-aware. A naive
    // `today_start - 86_400_000` drifts by ~1h around DST transitions (days can
    // be 23 or 25h); `local_day_bounds_millis` resolves midnight in local time,
    // so `(yesterday_start, today_start)` is exactly the prior day.
    let today = chrono::Local::now().date_naive();
    let yesterday = today.pred_opt().unwrap_or(today);
    let (yesterday_start, _) = local_day_bounds_millis(yesterday);
    let yesterday_section = request_log_metrics_section(
        &conn,
        Some((yesterday_start, today_start)),
        endpoint,
        pricing,
    )?;

    Ok(MetricsOverview {
        totals,
        today: today_section,
        yesterday: yesterday_section,
        window: None,
        window_days: None,
        cost_currency: pricing.display_currency().code().to_string(),
    })
}

/// Rolling window section for `/api/stats/overview?days=N`: sums request_logs
/// from the start of the local day `days - 1` days ago through today. It uses
/// the same local-day alignment as [`get_daily_metrics`] so a 1/7/30-day page
/// and its trend chart describe exactly the same rows.
pub fn get_metrics_window(
    db_path: &Path,
    days: i64,
    endpoint: Option<&str>,
    pricing: &PricingEngine,
) -> Result<MetricsOverviewSection> {
    let conn = open_db(db_path)?;
    let since = local_daily_range_start_millis(days.clamp(1, 90));
    // No upper bound: today's in-flight and completed rows both belong to the
    // window, mirroring the all-time section's inclusive end.
    request_log_metrics_section(&conn, Some((since, i64::MAX)), endpoint, pricing)
}

pub fn get_daily_metrics(
    db_path: &Path,
    days: i64,
    endpoint: Option<&str>,
    pricing: &PricingEngine,
) -> Result<Vec<DailyMetric>> {
    let conn = open_db(db_path)?;
    let since = local_daily_range_start_millis(days);
    let sql = if endpoint.is_some() {
        "SELECT
           strftime('%Y-%m-%d', timestamp / 1000, 'unixepoch', 'localtime') AS date,
           COUNT(*),
           COALESCE(SUM(COALESCE(input_tokens, 0)), 0),
           COALESCE(SUM(COALESCE(output_tokens, 0)), 0),
           COALESCE(SUM(COALESCE(cached_tokens, 0)), 0),
           COALESCE(SUM(COALESCE(cache_read_tokens, 0)), 0),
           COALESCE(SUM(COALESCE(cache_creation_tokens, 0)), 0),
           COALESCE(SUM(COALESCE(cache_write_30m_tokens, 0)), 0),
           COALESCE(SUM(COALESCE(cache_write_12h_tokens, 0)), 0),
           COALESCE(SUM(COALESCE(reasoning_tokens, 0)), 0),
           COALESCE(SUM(COALESCE(latency_ms, 0)), 0),
           COUNT(latency_ms)
         FROM request_logs
         WHERE timestamp >= ?1 AND endpoint = ?2
         GROUP BY date
         ORDER BY date DESC
         LIMIT ?3"
    } else {
        "SELECT
           strftime('%Y-%m-%d', timestamp / 1000, 'unixepoch', 'localtime') AS date,
           COUNT(*),
           COALESCE(SUM(COALESCE(input_tokens, 0)), 0),
           COALESCE(SUM(COALESCE(output_tokens, 0)), 0),
           COALESCE(SUM(COALESCE(cached_tokens, 0)), 0),
           COALESCE(SUM(COALESCE(cache_read_tokens, 0)), 0),
           COALESCE(SUM(COALESCE(cache_creation_tokens, 0)), 0),
           COALESCE(SUM(COALESCE(cache_write_30m_tokens, 0)), 0),
           COALESCE(SUM(COALESCE(cache_write_12h_tokens, 0)), 0),
           COALESCE(SUM(COALESCE(reasoning_tokens, 0)), 0),
           COALESCE(SUM(COALESCE(latency_ms, 0)), 0),
           COUNT(latency_ms)
         FROM request_logs
         WHERE timestamp >= ?1
         GROUP BY date
         ORDER BY date DESC
         LIMIT ?2"
    };
    let mut stmt = conn.prepare(sql)?;
    let mut rows = if let Some(endpoint) = endpoint {
        stmt.query(params![since, endpoint, days])?
    } else {
        stmt.query(params![since, days])?
    };
    let mut items = Vec::new();
    let cost_by_date = daily_cost_by_date(&conn, since, endpoint, pricing)?;
    while let Some(row) = rows.next()? {
        let request_count: i64 = row.get(1)?;
        let total_latency: i64 = row.get(10)?;
        let latency_count: i64 = row.get(11)?;
        let date: String = row.get(0)?;
        let (cost, unpriced_requests) = cost_by_date.get(&date).copied().unwrap_or((None, 0));
        items.push(DailyMetric {
            date,
            request_count,
            input_tokens: row.get(2)?,
            output_tokens: row.get(3)?,
            cached_tokens: row.get(4)?,
            cache_read_tokens: row.get(5)?,
            cache_creation_tokens: row.get(6)?,
            cache_write_30m_tokens: row.get(7)?,
            cache_write_12h_tokens: row.get(8)?,
            reasoning_tokens: row.get(9)?,
            avg_latency_ms: if latency_count > 0 {
                total_latency / latency_count
            } else {
                0
            },
            cost,
            unpriced_requests,
        });
    }
    items.reverse();
    Ok(items)
}

/// 日维度成本子行：GROUP BY (date, model, provider)（无 LIMIT —— LIMIT 会截
/// 断模型的子行污染当日成本），在 Rust 折叠成 date → (cost, unpriced)。
fn daily_cost_by_date(
    conn: &Connection,
    since: i64,
    endpoint: Option<&str>,
    pricing: &PricingEngine,
) -> Result<HashMap<String, (Option<f64>, i64)>> {
    let select = format!(
        "SELECT strftime('%Y-%m-%d', timestamp / 1000, 'unixepoch', 'localtime') AS date,
           model, provider, COUNT(*),
           SUM(input_tokens), SUM(output_tokens), SUM(cache_read_tokens), SUM(cache_creation_tokens),
           SUM(cache_write_30m_tokens), SUM(cache_write_12h_tokens),
           SUM(CASE WHEN input_tokens IS NULL THEN 1 ELSE 0 END),
           {},
           {}
     FROM request_logs",
        crate::billing::BILLABLE_INPUT_SUM_SQL,
        crate::billing::LEGACY_WRITE_SUM_SQL
    );
    let (sql, params_vec): (String, Vec<Box<dyn rusqlite::ToSql>>) = match endpoint {
        Some(endpoint) => (
            format!(
                "{select} WHERE timestamp >= ?1 AND endpoint = ?2 GROUP BY date, model, provider"
            ),
            vec![Box::new(since), Box::new(endpoint.to_string())],
        ),
        None => (
            format!("{select} WHERE timestamp >= ?1 GROUP BY date, model, provider"),
            vec![Box::new(since)],
        ),
    };
    let mut stmt = conn.prepare(sql.as_str())?;
    let mut rows = stmt.query(rusqlite::params_from_iter(
        params_vec.iter().map(|value| value.as_ref()),
    ))?;
    let mut folds: HashMap<String, CostFold> = HashMap::new();
    while let Some(row) = rows.next()? {
        let date: String = row.get(0)?;
        let model: String = row.get(1)?;
        let provider: String = row.get(2)?;
        let requests: i64 = row.get(3)?;
        let usage = UsageTotals {
            input: row.get(4)?,
            output: row.get(5)?,
            cache_read: row.get(6)?,
            cache_creation: row.get(7)?,
            cache_write_30m: row.get(8)?,
            cache_write_12h: row.get(9)?,
            legacy_write: row.get(12)?,
            // 逐行钳零后的可计费输入之和（异常 cache>input 不抵扣他行）
            billable_input: row.get(11)?,
        };
        let unknown_usage: i64 = row.get(10)?;
        folds.entry(date).or_default().add(
            pricing.compute(&model, Some(&provider), &usage),
            requests,
            unknown_usage,
        );
    }
    Ok(folds
        .into_iter()
        .map(|(date, fold)| (date, fold.finish()))
        .collect())
}

/// Sort key for the Usage page's top-N tables. The server always aggregates
/// every group in the window first — truncating by request count before cost
/// is known would drop low-volume/high-price models from a cost ranking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageSort {
    Requests,
    Cost,
    InputTokens,
    OutputTokens,
    CacheReadTokens,
}

impl UsageSort {
    pub fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("cost") => Self::Cost,
            Some("input") | Some("inputtokens") => Self::InputTokens,
            Some("output") | Some("outputtokens") => Self::OutputTokens,
            Some("cacheread") | Some("cache") => Self::CacheReadTokens,
            _ => Self::Requests,
        }
    }
}

fn cost_desc(a: &Option<f64>, b: &Option<f64>) -> std::cmp::Ordering {
    // Priced rows first (descending), unpriced last; ties fall through to the
    // caller's request-count ordering.
    match (a, b) {
        (Some(x), Some(y)) => y.partial_cmp(x).unwrap_or(std::cmp::Ordering::Equal),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

/// Window-wide totals for the group tables. `total_cost` is `None` only when
/// nothing in the window could be priced, so the UI never presents an unknown
/// window as free.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageTotalsSummary {
    pub total_group_count: i64,
    pub total_requests: i64,
    pub total_input_tokens: i64,
    pub total_output_tokens: i64,
    pub total_cache_read_tokens: i64,
    pub total_cost: Option<f64>,
    pub unpriced_requests: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsagePage {
    pub items: Vec<ModelUsageMetric>,
    pub totals: UsageTotalsSummary,
}

pub fn get_model_usage_page(
    db_path: &Path,
    days: i64,
    limit: i64,
    endpoint: Option<&str>,
    pricing: &PricingEngine,
    sort: UsageSort,
) -> Result<ModelUsagePage> {
    let mut rows = query_model_usage_rows(db_path, days, endpoint, pricing)?;
    let totals = summarize_model_usage(&rows);
    sort_model_usage(&mut rows, sort);
    rows.truncate(limit.clamp(1, 500) as usize);
    Ok(ModelUsagePage { items: rows, totals })
}

pub fn get_model_usage_metrics(
    db_path: &Path,
    days: i64,
    limit: i64,
    endpoint: Option<&str>,
    pricing: &PricingEngine,
) -> Result<Vec<ModelUsageMetric>> {
    let mut rows = query_model_usage_rows(db_path, days, endpoint, pricing)?;
    sort_model_usage(&mut rows, UsageSort::Requests);
    rows.truncate(limit.clamp(1, 500) as usize);
    Ok(rows)
}

fn sort_model_usage(rows: &mut [ModelUsageMetric], sort: UsageSort) {
    rows.sort_by(|a, b| {
        let primary = match sort {
            UsageSort::Requests => b.requests.cmp(&a.requests),
            UsageSort::Cost => cost_desc(&a.cost, &b.cost),
            UsageSort::InputTokens => b.input_tokens.cmp(&a.input_tokens),
            UsageSort::OutputTokens => b.output_tokens.cmp(&a.output_tokens),
            UsageSort::CacheReadTokens => b.cache_read_tokens.cmp(&a.cache_read_tokens),
        };
        primary
            .then_with(|| b.requests.cmp(&a.requests))
            .then_with(|| a.provider.cmp(&b.provider))
            .then_with(|| a.model.cmp(&b.model))
    });
}

fn summarize_model_usage(rows: &[ModelUsageMetric]) -> UsageTotalsSummary {
    let mut totals = UsageTotalsSummary {
        total_group_count: rows.len() as i64,
        ..UsageTotalsSummary::default()
    };
    let mut priced_cost = 0.0;
    let mut has_cost = false;
    for row in rows {
        totals.total_requests += row.requests;
        totals.total_input_tokens += row.input_tokens;
        totals.total_output_tokens += row.output_tokens;
        totals.total_cache_read_tokens += row.cache_read_tokens;
        totals.unpriced_requests += row.unpriced_requests;
        if let Some(cost) = row.cost {
            has_cost = true;
            priced_cost += cost;
        }
    }
    totals.total_cost = has_cost.then_some(priced_cost);
    totals
}

fn query_model_usage_rows(
    db_path: &Path,
    days: i64,
    endpoint: Option<&str>,
    pricing: &PricingEngine,
) -> Result<Vec<ModelUsageMetric>> {
    let conn = open_db(db_path)?;
    // Local-day alignment, shared with `get_daily_metrics` and
    // `get_metrics_window`: a Usage page's KPI, trend and model split must
    // describe the same rows instead of drifting by the current time of day.
    let since = local_daily_range_start_millis(days.clamp(1, 90));
    // SUM 保持可空：整组 input 未知 → 该行未计价（而不是 0 tokens 冒充免费）。
    // cache 两列只为成本计算新增，展示口径不变；billable 列逐行钳零后求和。
    // 末尾三列是窗口内的观测状态计数（成功/限流/失败），新列必须追加在最后，
    // 以保持既有 row.get 下标不变；pending 在 Rust 侧用总数减去三者推导。
    let columns = format!(
        "SELECT model, provider, COUNT(*), SUM(input_tokens), SUM(output_tokens),
                SUM(cache_read_tokens), SUM(cache_creation_tokens),
                SUM(cache_write_30m_tokens), SUM(cache_write_12h_tokens),
                COALESCE(SUM(latency_ms), 0), AVG(ttft_ms), AVG(tpot_ms),
                SUM(CASE WHEN input_tokens IS NULL THEN 1 ELSE 0 END), {},
                {},
                SUM(CASE WHEN status_code BETWEEN 200 AND 299 THEN 1 ELSE 0 END),
                SUM(CASE WHEN status_code = 429 THEN 1 ELSE 0 END),
                SUM(CASE WHEN (status_code >= 400 AND status_code != 429)
                          OR (status_code IS NULL AND error IS NOT NULL)
                    THEN 1 ELSE 0 END)
     FROM request_logs",
        crate::billing::BILLABLE_INPUT_SUM_SQL,
        crate::billing::LEGACY_WRITE_SUM_SQL
    );
    let sql = if endpoint.is_some() {
        format!(
            "{columns}
         WHERE timestamp >= ?1 AND endpoint = ?2
         GROUP BY provider, model
         ORDER BY COUNT(*) DESC"
        )
    } else {
        format!(
            "{columns}
         WHERE timestamp >= ?1
         GROUP BY provider, model
         ORDER BY COUNT(*) DESC"
        )
    };
    let mut stmt = conn.prepare(sql.as_str())?;
    let mut rows = if let Some(endpoint) = endpoint {
        stmt.query(params![since, endpoint])?
    } else {
        stmt.query(params![since])?
    };
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        let requests: i64 = row.get(2)?;
        let total_latency: i64 = row.get(9)?;
        let usage = UsageTotals {
            input: row.get(3)?,
            output: row.get(4)?,
            cache_read: row.get(5)?,
            cache_creation: row.get(6)?,
            cache_write_30m: row.get(7)?,
            cache_write_12h: row.get(8)?,
            legacy_write: row.get(14)?,
            // 逐行钳零后的可计费输入之和（异常 cache>input 不抵扣他行）
            billable_input: row.get(13)?,
        };
        let model: String = row.get(0)?;
        let provider: String = row.get(1)?;
        let unknown_usage: i64 = row.get(12)?;
        let breakdown = pricing.compute(&model, Some(&provider), &usage);
        let (cost, unpriced_requests) = match breakdown {
            // 已计价行仍可能有缺 usage 的请求（SQL SUM 忽略 NULL）
            Some(breakdown) => (Some(breakdown.total), unknown_usage),
            None => (None, requests),
        };
        let ok_requests: i64 = row.get(15)?;
        let rate_limited_requests: i64 = row.get(16)?;
        let failed_requests: i64 = row.get(17)?;
        // 三类互斥：2xx / 429 / 其余失败；剩余即无状态码且无 error 的进行中请求。
        let pending_requests =
            (requests - ok_requests - rate_limited_requests - failed_requests).max(0);
        items.push(ModelUsageMetric {
            model,
            provider,
            requests,
            input_tokens: usage.input.unwrap_or(0),
            output_tokens: usage.output.unwrap_or(0),
            cache_read_tokens: usage.cache_read.unwrap_or(0),
            cache_creation_tokens: usage.cache_creation.unwrap_or(0),
            avg_latency_ms: if requests > 0 {
                total_latency / requests
            } else {
                0
            },
            avg_ttft_ms: row.get(10)?,
            avg_tpot_ms: row.get(11)?,
            cost,
            unpriced_requests,
            ok_requests,
            rate_limited_requests,
            failed_requests,
            pending_requests,
        });
    }
    Ok(items)
}

/// Aggregation axis for [`get_dimension_usage_metrics`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageDimension {
    Provider,
    Endpoint,
    ClientKind,
}

impl UsageDimension {
    fn group_expression(&self) -> &'static str {
        match self {
            UsageDimension::Provider => "provider",
            UsageDimension::Endpoint => "endpoint",
            // Rows recorded before the column existed group under "unknown".
            UsageDimension::ClientKind => "COALESCE(NULLIF(TRIM(client_kind), ''), 'unknown')",
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DimensionUsageMetric {
    pub key: String,
    pub requests: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_creation_tokens: i64,
    pub avg_latency_ms: i64,
    /// 该维度行已计价部分成本和（展示货币）；全未计价为 null。
    pub cost: Option<f64>,
    pub unpriced_requests: i64,
}

/// Usage grouped by provider / endpoint / client kind over the last `days`
/// days — the data behind the dashboard's usage-distribution tabs. Same shape
/// as the model metrics table so the frontend renders one component per tab.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DimensionUsagePage {
    pub items: Vec<DimensionUsageMetric>,
    pub totals: UsageTotalsSummary,
}

pub fn get_dimension_usage_page(
    db_path: &Path,
    dimension: UsageDimension,
    days: i64,
    limit: i64,
    endpoint: Option<&str>,
    pricing: &PricingEngine,
    sort: UsageSort,
) -> Result<DimensionUsagePage> {
    let mut rows = query_dimension_usage_rows(db_path, dimension, days, endpoint, pricing)?;
    let totals = summarize_dimension_usage(&rows);
    sort_dimension_usage(&mut rows, sort);
    rows.truncate(limit.clamp(1, 500) as usize);
    Ok(DimensionUsagePage { items: rows, totals })
}

pub fn get_dimension_usage_metrics(
    db_path: &Path,
    dimension: UsageDimension,
    days: i64,
    limit: i64,
    endpoint: Option<&str>,
    pricing: &PricingEngine,
) -> Result<Vec<DimensionUsageMetric>> {
    let mut rows = query_dimension_usage_rows(db_path, dimension, days, endpoint, pricing)?;
    sort_dimension_usage(&mut rows, UsageSort::Requests);
    rows.truncate(limit.clamp(1, 500) as usize);
    Ok(rows)
}

fn sort_dimension_usage(rows: &mut [DimensionUsageMetric], sort: UsageSort) {
    rows.sort_by(|a, b| {
        let primary = match sort {
            UsageSort::Requests => b.requests.cmp(&a.requests),
            UsageSort::Cost => cost_desc(&a.cost, &b.cost),
            UsageSort::InputTokens => b.input_tokens.cmp(&a.input_tokens),
            UsageSort::OutputTokens => b.output_tokens.cmp(&a.output_tokens),
            UsageSort::CacheReadTokens => b.cache_read_tokens.cmp(&a.cache_read_tokens),
        };
        primary
            .then_with(|| b.requests.cmp(&a.requests))
            .then_with(|| a.key.cmp(&b.key))
    });
}

fn summarize_dimension_usage(rows: &[DimensionUsageMetric]) -> UsageTotalsSummary {
    let mut totals = UsageTotalsSummary {
        total_group_count: rows.len() as i64,
        ..UsageTotalsSummary::default()
    };
    let mut priced_cost = 0.0;
    let mut has_cost = false;
    for row in rows {
        totals.total_requests += row.requests;
        totals.total_input_tokens += row.input_tokens;
        totals.total_output_tokens += row.output_tokens;
        totals.total_cache_read_tokens += row.cache_read_tokens;
        totals.unpriced_requests += row.unpriced_requests;
        if let Some(cost) = row.cost {
            has_cost = true;
            priced_cost += cost;
        }
    }
    totals.total_cost = has_cost.then_some(priced_cost);
    totals
}

fn query_dimension_usage_rows(
    db_path: &Path,
    dimension: UsageDimension,
    days: i64,
    endpoint: Option<&str>,
    pricing: &PricingEngine,
) -> Result<Vec<DimensionUsageMetric>> {
    let conn = open_db(db_path)?;
    // Same local-day window as the daily series and the overview window.
    let since = local_daily_range_start_millis(days.clamp(1, 90));
    let group = dimension.group_expression();
    let cost_by_key = dimension_cost_by_key(&conn, group, since, endpoint, pricing)?;
    let sql = if endpoint.is_some() {
        format!(
            "SELECT {group}, COUNT(*), COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0),
                    COALESCE(SUM(cache_read_tokens), 0), COALESCE(SUM(cache_creation_tokens), 0),
                    COALESCE(SUM(latency_ms), 0)
             FROM request_logs
             WHERE timestamp >= ?1 AND endpoint = ?2
             GROUP BY {group}
             ORDER BY COUNT(*) DESC"
        )
    } else {
        format!(
            "SELECT {group}, COUNT(*), COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0),
                    COALESCE(SUM(cache_read_tokens), 0), COALESCE(SUM(cache_creation_tokens), 0),
                    COALESCE(SUM(latency_ms), 0)
             FROM request_logs
             WHERE timestamp >= ?1
             GROUP BY {group}
             ORDER BY COUNT(*) DESC"
        )
    };
    let mut stmt = conn.prepare(sql.as_str())?;
    let mut rows = if let Some(endpoint) = endpoint {
        stmt.query(params![since, endpoint])?
    } else {
        stmt.query(params![since])?
    };
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        let requests: i64 = row.get(1)?;
        let total_latency: i64 = row.get(6)?;
        let key: String = row.get(0)?;
        let (cost, unpriced_requests) = cost_by_key.get(&key).copied().unwrap_or((None, 0));
        items.push(DimensionUsageMetric {
            key,
            requests,
            input_tokens: row.get(2)?,
            output_tokens: row.get(3)?,
            cache_read_tokens: row.get(4)?,
            cache_creation_tokens: row.get(5)?,
            avg_latency_ms: if requests > 0 {
                total_latency / requests
            } else {
                0
            },
            cost,
            unpriced_requests,
        });
    }
    Ok(items)
}

/// 维度行成本子行：GROUP BY ({group}, model, provider) 无 LIMIT（维度行聚合
/// 多模型，SQL LIMIT 截断的是展示行，但子行截断会污染成本），Rust 折叠成
/// group-key → (cost, unpricedRequests)。
fn dimension_cost_by_key(
    conn: &Connection,
    group: &str,
    since: i64,
    endpoint: Option<&str>,
    pricing: &PricingEngine,
) -> Result<HashMap<String, (Option<f64>, i64)>> {
    let select = format!(
        "SELECT {group}, model, provider, COUNT(*),
                SUM(input_tokens), SUM(output_tokens), SUM(cache_read_tokens), SUM(cache_creation_tokens),
                SUM(cache_write_30m_tokens), SUM(cache_write_12h_tokens),
                SUM(CASE WHEN input_tokens IS NULL THEN 1 ELSE 0 END),
                {},
                {}
         FROM request_logs",
        crate::billing::BILLABLE_INPUT_SUM_SQL,
        crate::billing::LEGACY_WRITE_SUM_SQL
    );
    let (sql, params_vec): (String, Vec<Box<dyn rusqlite::ToSql>>) = match endpoint {
        Some(endpoint) => (
            format!(
                "{select} WHERE timestamp >= ?1 AND endpoint = ?2 GROUP BY {group}, model, provider"
            ),
            vec![Box::new(since), Box::new(endpoint.to_string())],
        ),
        None => (
            format!("{select} WHERE timestamp >= ?1 GROUP BY {group}, model, provider"),
            vec![Box::new(since)],
        ),
    };
    let mut stmt = conn.prepare(sql.as_str())?;
    let mut rows = stmt.query(rusqlite::params_from_iter(
        params_vec.iter().map(|value| value.as_ref()),
    ))?;
    let mut folds: HashMap<String, CostFold> = HashMap::new();
    while let Some(row) = rows.next()? {
        let key: String = row.get(0)?;
        let model: String = row.get(1)?;
        let provider: String = row.get(2)?;
        let requests: i64 = row.get(3)?;
        let usage = UsageTotals {
            input: row.get(4)?,
            output: row.get(5)?,
            cache_read: row.get(6)?,
            cache_creation: row.get(7)?,
            cache_write_30m: row.get(8)?,
            cache_write_12h: row.get(9)?,
            legacy_write: row.get(12)?,
            // 逐行钳零后的可计费输入之和（异常 cache>input 不抵扣他行）
            billable_input: row.get(11)?,
        };
        let unknown_usage: i64 = row.get(10)?;
        folds.entry(key).or_default().add(
            pricing.compute(&model, Some(&provider), &usage),
            requests,
            unknown_usage,
        );
    }
    Ok(folds
        .into_iter()
        .map(|(key, fold)| (key, fold.finish()))
        .collect())
}

pub fn get_database_info(db_path: &Path) -> Result<DatabaseInfo> {
    let conn = open_db(db_path)?;
    let (page_count, page_size, freelist_pages): (i64, i64, i64) = conn.query_row(
        "SELECT
           (SELECT page_count FROM pragma_page_count),
           (SELECT page_size FROM pragma_page_size),
           (SELECT freelist_count FROM pragma_freelist_count)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let main_bytes = fs::metadata(db_path)
        .map(|meta| meta.len() as i64)
        .unwrap_or(0);
    let wal_bytes = fs::metadata(format!("{}-wal", db_path.display()))
        .map(|meta| meta.len() as i64)
        .unwrap_or(0);
    Ok(DatabaseInfo {
        page_count,
        page_size,
        freelist_pages,
        size_bytes: page_count * page_size,
        file_size_bytes: main_bytes,
        wal_size_bytes: wal_bytes,
        total_bytes: main_bytes + wal_bytes,
        memory_rss_bytes: current_process_memory_rss_bytes(),
    })
}

pub fn get_recent_client_activity(
    db_path: &Path,
    since: i64,
    endpoint: Option<&str>,
) -> Result<ClientActivityMetrics> {
    let conn = open_db(db_path)?;
    let (unique_source_ips, unique_session_ids): (i64, i64) = if let Some(endpoint) = endpoint {
        conn.query_row(
            "SELECT
               COUNT(DISTINCT NULLIF(TRIM(source_ip), '')),
               COUNT(DISTINCT NULLIF(TRIM(session_id), ''))
             FROM request_logs
             WHERE timestamp >= ?1 AND endpoint = ?2",
            params![since, endpoint],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?
    } else {
        conn.query_row(
            "SELECT
               COUNT(DISTINCT NULLIF(TRIM(source_ip), '')),
               COUNT(DISTINCT NULLIF(TRIM(session_id), ''))
             FROM request_logs
             WHERE timestamp >= ?1",
            params![since],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?
    };
    Ok(ClientActivityMetrics {
        unique_source_ips,
        unique_session_ids,
    })
}

pub fn get_recent_throughput_metrics(
    db_path: &Path,
    since: i64,
    endpoint: Option<&str>,
) -> Result<RecentThroughputMetrics> {
    let conn = open_db(db_path)?;
    let (requests_per_minute, output_tokens_per_minute): (i64, i64) =
        if let Some(endpoint) = endpoint {
            conn.query_row(
                "SELECT
                   COUNT(*),
                   COALESCE(SUM(COALESCE(output_tokens, 0)), 0)
                 FROM request_logs
                 WHERE timestamp >= ?1 AND endpoint = ?2",
                params![since, endpoint],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
        } else {
            conn.query_row(
                "SELECT
                   COUNT(*),
                   COALESCE(SUM(COALESCE(output_tokens, 0)), 0)
                 FROM request_logs
                 WHERE timestamp >= ?1",
                params![since],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
        };

    Ok(RecentThroughputMetrics {
        requests_per_minute,
        output_tokens_per_minute,
    })
}

/// Raw sums over the window starting at `since` — input and output tokens
/// separately. Rows whose upstream never reported usage contribute nothing
/// (COALESCE NULL → 0), matching the aggregate counters' semantics.
pub fn get_recent_token_throughput_totals(
    db_path: &Path,
    since: i64,
    endpoint: Option<&str>,
) -> Result<RecentTokenThroughputTotals> {
    let conn = open_db(db_path)?;
    let (requests, input_tokens, output_tokens): (i64, i64, i64) = if let Some(endpoint) = endpoint
    {
        conn.query_row(
            "SELECT
               COUNT(*),
               COALESCE(SUM(COALESCE(input_tokens, 0)), 0),
               COALESCE(SUM(COALESCE(output_tokens, 0)), 0)
             FROM request_logs
             WHERE timestamp >= ?1 AND endpoint = ?2",
            params![since, endpoint],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?
    } else {
        conn.query_row(
            "SELECT
               COUNT(*),
               COALESCE(SUM(COALESCE(input_tokens, 0)), 0),
               COALESCE(SUM(COALESCE(output_tokens, 0)), 0)
             FROM request_logs
             WHERE timestamp >= ?1",
            params![since],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?
    };
    Ok(RecentTokenThroughputTotals {
        requests,
        input_tokens,
        output_tokens,
    })
}

/// Per-client-kind usage over the window starting at `since` — the data
/// behind the dashboard's agent-client card. Rows recorded before the
/// `client_kind` column existed group under `"unknown"`.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ClientKindUsageMetric {
    pub client_kind: String,
    pub requests: i64,
    pub sessions: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
}

pub fn get_recent_client_kind_metrics(
    db_path: &Path,
    since: i64,
    endpoint: Option<&str>,
) -> Result<Vec<ClientKindUsageMetric>> {
    let conn = open_db(db_path)?;
    let mut statement = if endpoint.is_some() {
        conn.prepare(
            "SELECT
               COALESCE(NULLIF(TRIM(client_kind), ''), 'unknown') AS kind,
               COUNT(*) AS requests,
               COUNT(DISTINCT NULLIF(TRIM(session_id), '')) AS sessions,
               COALESCE(SUM(COALESCE(input_tokens, 0)), 0),
               COALESCE(SUM(COALESCE(output_tokens, 0)), 0)
             FROM request_logs
             WHERE timestamp >= ?1 AND endpoint = ?2
             GROUP BY kind
             ORDER BY requests DESC",
        )?
    } else {
        conn.prepare(
            "SELECT
               COALESCE(NULLIF(TRIM(client_kind), ''), 'unknown') AS kind,
               COUNT(*) AS requests,
               COUNT(DISTINCT NULLIF(TRIM(session_id), '')) AS sessions,
               COALESCE(SUM(COALESCE(input_tokens, 0)), 0),
               COALESCE(SUM(COALESCE(output_tokens, 0)), 0)
             FROM request_logs
             WHERE timestamp >= ?1
             GROUP BY kind
             ORDER BY requests DESC",
        )?
    };
    let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<ClientKindUsageMetric> {
        Ok(ClientKindUsageMetric {
            client_kind: row.get(0)?,
            requests: row.get(1)?,
            sessions: row.get(2)?,
            input_tokens: row.get(3)?,
            output_tokens: row.get(4)?,
        })
    };
    let metrics = if let Some(endpoint) = endpoint {
        statement
            .query_map(params![since, endpoint], map_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?
    } else {
        statement
            .query_map(params![since], map_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?
    };
    Ok(metrics)
}

pub fn compact_database(db_path: &Path) -> Result<()> {
    let conn = open_db(db_path)?;
    conn.execute_batch("VACUUM;")?;
    Ok(())
}

/// Delete payload rows whose request log no longer exists. Returns the number
/// of deleted rows. Idempotent: running it again deletes nothing.
pub(crate) fn cleanup_orphan_request_payloads_on(conn: &Connection) -> Result<usize> {
    let deleted = conn.execute(
        "DELETE FROM request_payloads
         WHERE NOT EXISTS (
           SELECT 1 FROM request_logs WHERE request_logs.id = request_payloads.request_id
         )",
        [],
    )?;
    Ok(deleted)
}

pub fn cleanup_orphan_request_payloads(db_path: &Path) -> Result<usize> {
    let conn = open_db(db_path)?;
    cleanup_orphan_request_payloads_on(&conn)
}

pub fn cleanup_logs_before(db_path: &Path, timestamp: i64) -> Result<i64> {
    let mut conn = open_db(db_path)?;
    let tx = conn.transaction()?;
    // Delete children explicitly as well as relying on the FK cascade: legacy
    // databases predate the FK constraint and would otherwise leave orphans.
    tx.execute(
        "DELETE FROM request_payloads
         WHERE request_id IN (SELECT id FROM request_logs WHERE timestamp < ?1)",
        params![timestamp],
    )?;
    let deleted = tx.execute(
        "DELETE FROM request_logs WHERE timestamp < ?1",
        params![timestamp],
    )?;
    tx.commit()?;
    Ok(deleted as i64)
}

pub fn clear_all_logs(db_path: &Path) -> Result<(i64, i64)> {
    let mut conn = open_db(db_path)?;
    let tx = conn.transaction()?;
    // See cleanup_logs_before: explicit payload cleanup covers legacy schemas
    // without the FK, and both DELETEs commit (or roll back) together.
    tx.execute("DELETE FROM request_payloads", [])?;
    let deleted_logs = tx.execute("DELETE FROM request_logs", [])?;
    let deleted_metrics = tx.execute("DELETE FROM daily_metrics", [])?;
    tx.commit()?;
    Ok((deleted_logs as i64, deleted_metrics as i64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::initialize_database;

    fn test_pricing() -> crate::billing::PricingEngine {
        crate::billing::PricingEngine::from_config(&crate::config::BillingConfig::default())
    }

    #[test]
    fn payload_redaction_removes_replayable_reasoning_state() {
        let payload = concat!(
            "{\"signature\":\"ccgw-r1.eyJ2IjoxfQ\",\"encrypted_content\":\"enc_secret\",",
            "\"data\":\"ccgw-r2.eyJ2IjoyfQ.c2ln\",",
            "\"text\":\"mention encrypted_content but keep me\"}"
        );
        let redacted = redact_replayable_reasoning_state(payload);

        assert!(!redacted.contains("ccgw-r1."));
        assert!(!redacted.contains("ccgw-r2."));
        assert!(!redacted.contains("c2ln"), "v2 MAC must be redacted too");
        assert!(redacted.contains("\"signature\":\"[cc-gw reasoning state]\""));
        assert!(redacted.contains("\"data\":\"[cc-gw reasoning state]\""));
        assert!(!redacted.contains("enc_secret"));
        assert!(redacted.contains("\"encrypted_content\":\"[redacted]\""));
        assert!(redacted.contains("mention encrypted_content but keep me"));
    }

    #[test]
    fn has_any_request_log_ignores_endpoint_scope() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-has-traffic-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");

        assert!(!has_any_request_log(&db_path).expect("empty db"));
        insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: chrono::Utc::now().timestamp_millis(),
                session_id: None,
                source_ip: None,
                client_kind: None,
                user_agent: None,
                endpoint: "anthropic".to_string(),
                provider: "mock".to_string(),
                model: "stub-model".to_string(),
                client_model: None,
                stream: false,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert request log");

        // No endpoint argument exists on purpose: traffic to one endpoint keeps
        // onboarding collapsed while the dashboard is scoped to another.
        assert!(has_any_request_log(&db_path).expect("after insert"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn query_sessions_rolls_up_usage_cost_and_failures() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-sessions-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");
        let now = chrono::Utc::now().timestamp_millis();

        let insert = |session: Option<&str>, model: &str, timestamp: i64| {
            insert_request_log(
                &db_path,
                &RequestLogInput {
                    timestamp,
                    session_id: session.map(str::to_string),
                    source_ip: None,
                    client_kind: Some("claude-code".to_string()),
                    user_agent: None,
                    endpoint: "anthropic".to_string(),
                    provider: "mock".to_string(),
                    model: model.to_string(),
                    client_model: None,
                    stream: false,
                    api_key_id: None,
                    api_key_name: None,
                    api_key_value: None,
                },
            )
            .expect("insert request log")
        };

        let alpha_first = insert(Some("session-alpha"), "claude-sonnet-4-5", now - 4_000);
        finalize_request_log(
            &db_path,
            alpha_first,
            &RequestLogUpdate {
                status_code: Some(200),
                input_tokens: Some(1_000),
                output_tokens: Some(100),
                cache_read_tokens: Some(400),
                ..Default::default()
            },
        )
        .expect("finalize priced row");
        // An unpriced model in the same session must not hide the priced rows'
        // cost, but the request is still counted as unpriced.
        let alpha_failed = insert(Some("session-alpha"), "legacy-unpriced", now - 3_000);
        finalize_request_log(
            &db_path,
            alpha_failed,
            &RequestLogUpdate {
                status_code: Some(429),
                ..Default::default()
            },
        )
        .expect("finalize failed row");

        let beta = insert(Some("session-beta"), "claude-haiku-4-5", now - 1_000);
        finalize_request_log(
            &db_path,
            beta,
            &RequestLogUpdate {
                status_code: Some(200),
                input_tokens: Some(50),
                output_tokens: Some(5),
                ..Default::default()
            },
        )
        .expect("finalize beta row");
        // No session id: a one-shot request is not a conversation.
        insert(None, "claude-haiku-4-5", now - 500);

        let result = query_sessions(
            &db_path,
            &SessionQuery {
                limit: 20,
                ..Default::default()
            },
            &test_pricing(),
        )
        .expect("query sessions");

        assert_eq!(
            result.total, 2,
            "requests without a session id are excluded"
        );
        assert_eq!(result.items.len(), 2);
        assert_eq!(result.items[0].session_id, "session-beta");
        assert_eq!(result.items[0].requests, 1);

        let alpha = &result.items[1];
        assert_eq!(alpha.session_id, "session-alpha");
        assert_eq!(alpha.requests, 2);
        assert_eq!(alpha.failures, 1);
        assert_eq!(alpha.input_tokens, Some(1_000));
        assert_eq!(alpha.output_tokens, Some(100));
        assert_eq!(alpha.cache_read_tokens, Some(400));
        assert_eq!(alpha.clients, vec!["claude-code".to_string()]);
        assert_eq!(
            alpha.models,
            vec![
                "claude-sonnet-4-5".to_string(),
                "legacy-unpriced".to_string()
            ]
        );
        assert!(alpha.cost.expect("priced rows still produce a cost") > 0.0);
        assert_eq!(alpha.unpriced_requests, 1);

        let recent = query_sessions(
            &db_path,
            &SessionQuery {
                from: Some(now - 2_000),
                limit: 20,
                ..Default::default()
            },
            &test_pricing(),
        )
        .expect("filtered query");
        assert_eq!(recent.total, 1);
        assert_eq!(recent.items[0].session_id, "session-beta");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn query_sessions_applies_window_to_aggregates_and_scopes_by_key() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-sessions-scope-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");
        let now = chrono::Utc::now().timestamp_millis();

        let insert = |session: &str, key_id: i64, key_name: &str, timestamp: i64, input: i64| {
            let id = insert_request_log(
                &db_path,
                &RequestLogInput {
                    timestamp,
                    session_id: Some(session.to_string()),
                    source_ip: None,
                    client_kind: Some("claude-code".to_string()),
                    user_agent: None,
                    endpoint: "anthropic".to_string(),
                    provider: "mock".to_string(),
                    model: "claude-sonnet-4-5".to_string(),
                    client_model: None,
                    stream: false,
                    api_key_id: Some(key_id),
                    api_key_name: Some(key_name.to_string()),
                    api_key_value: None,
                },
            )
            .expect("insert request log");
            finalize_request_log(
                &db_path,
                id,
                &RequestLogUpdate {
                    status_code: Some(200),
                    input_tokens: Some(input),
                    output_tokens: Some(1),
                    ..Default::default()
                },
            )
            .expect("finalize row");
        };

        // Same client session id under two named keys: two conversations.
        insert("shared-session", 1, "key-a", now - 500, 10);
        insert("shared-session", 2, "key-b", now - 400, 20);
        // A long conversation seen today, with an old turn outside the window.
        insert("long-session", 1, "key-a", now - 10 * 24 * 60 * 60 * 1000, 1_000);
        insert("long-session", 1, "key-a", now - 100, 5);

        let all = query_sessions(
            &db_path,
            &SessionQuery {
                limit: 20,
                ..Default::default()
            },
            &test_pricing(),
        )
        .expect("query all sessions");
        assert_eq!(all.total, 3, "same id under two keys counts twice");

        let scoped = query_sessions(
            &db_path,
            &SessionQuery {
                from: Some(now - 60_000),
                limit: 20,
                ..Default::default()
            },
            &test_pricing(),
        )
        .expect("query window");
        assert_eq!(scoped.total, 3);
        let shared: Vec<_> = scoped
            .items
            .iter()
            .filter(|item| item.session_id == "shared-session")
            .collect();
        assert_eq!(shared.len(), 2);
        assert_eq!(shared[0].api_key_id, Some(2));
        assert_eq!(shared[0].api_key_name.as_deref(), Some("key-b"));
        assert_eq!(shared[1].api_key_id, Some(1));
        assert_eq!(shared[1].api_key_name.as_deref(), Some("key-a"));

        let long = scoped
            .items
            .iter()
            .find(|item| item.session_id == "long-session")
            .expect("long session in window");
        assert_eq!(long.requests, 1, "old turn must not leak into the window");
        assert_eq!(
            long.input_tokens,
            Some(5),
            "aggregation must reuse the window filter"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn model_usage_page_ranks_full_window_by_cost_before_truncating() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-usage-cost-rank-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");
        let now = chrono::Utc::now().timestamp_millis();

        let insert = |model: &str, input: i64| {
            let id = insert_request_log(
                &db_path,
                &RequestLogInput {
                    timestamp: now,
                    session_id: None,
                    source_ip: None,
                    client_kind: None,
                    user_agent: None,
                    endpoint: "openai".to_string(),
                    provider: "mock".to_string(),
                    model: model.to_string(),
                    client_model: None,
                    stream: false,
                    api_key_id: None,
                    api_key_name: None,
                    api_key_value: None,
                },
            )
            .expect("insert request log");
            finalize_request_log(
                &db_path,
                id,
                &RequestLogUpdate {
                    status_code: Some(200),
                    input_tokens: Some(input),
                    output_tokens: Some(1),
                    ..Default::default()
                },
            )
            .expect("finalize row");
        };

        // "cheap" wins on request count; "pricey" is rare but 1000x the cost.
        for _ in 0..5 {
            insert("cheap-model", 100);
        }
        insert("pricey-model", 100_000);

        let mut billing = crate::config::BillingConfig::default();
        for (model, input_price) in [("cheap-model", 1.0), ("pricey-model", 1_000.0)] {
            billing.model_prices.insert(
                model.to_string(),
                crate::config::ModelPriceOverride {
                    currency: "USD".to_string(),
                    input: input_price,
                    output: input_price,
                    cache_read: 0.0,
                    cache_creation: 0.0,
                    ..Default::default()
                },
            );
        }
        let pricing = crate::billing::PricingEngine::from_config(&billing);

        let page = get_model_usage_page(&db_path, 7, 1, None, &pricing, UsageSort::Cost)
            .expect("query page");
        assert_eq!(page.totals.total_group_count, 2);
        assert_eq!(page.totals.total_requests, 6);
        assert_eq!(page.items.len(), 1);
        assert_eq!(
            page.items[0].model, "pricey-model",
            "cost ranking must consider every model, not just the busiest 50"
        );
        assert!(
            page.items[0].cost.unwrap_or_default() > 0.0,
            "pricey model must be priced"
        );

        let by_requests = get_model_usage_metrics(&db_path, 7, 1, None, &pricing)
            .expect("legacy request ranking");
        assert_eq!(by_requests[0].model, "cheap-model");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn usage_metrics_cost_null_when_nothing_priced() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-cost-unpriced-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");
        let now = chrono::Utc::now().timestamp_millis();
        let insert = |model: &str| {
            insert_request_log(
                &db_path,
                &RequestLogInput {
                    timestamp: now,
                    session_id: None,
                    source_ip: None,
                    client_kind: None,
                    user_agent: None,
                    endpoint: "openai".to_string(),
                    provider: "mock".to_string(),
                    model: model.to_string(),
                    client_model: None,
                    stream: false,
                    api_key_id: None,
                    api_key_name: None,
                    api_key_value: None,
                },
            )
            .expect("insert request log")
        };
        // 一条已 finalize 但模型无价（stub-model 不在内置表），一条 pending
        // （input 未知）—— 两种未计价来源都计入 unpricedRequests。
        let done = insert("stub-model");
        finalize_request_log(
            &db_path,
            done,
            &RequestLogUpdate {
                latency_ms: Some(10),
                status_code: Some(200),
                input_tokens: Some(100),
                output_tokens: Some(10),
                ..RequestLogUpdate::default()
            },
        )
        .expect("finalize request log");
        let _pending = insert("stub-model");

        let pricing = test_pricing();
        let overview = get_metrics_overview(&db_path, None, &pricing).expect("query overview");
        assert_eq!(overview.cost_currency, "CNY");
        assert_eq!(overview.today.cost, None);
        assert_eq!(overview.today.unpriced_requests, 2);
        assert_eq!(overview.totals.cost, None);
        assert_eq!(overview.totals.unpriced_requests, 2);

        let providers =
            get_dimension_usage_metrics(&db_path, UsageDimension::Provider, 7, 10, None, &pricing)
                .expect("query provider metrics");
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].key, "mock");
        assert_eq!(providers[0].cost, None);
        assert_eq!(providers[0].unpriced_requests, 2);

        let models =
            get_model_usage_metrics(&db_path, 7, 10, None, &pricing).expect("query model metrics");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].model, "stub-model");
        assert_eq!(models[0].cost, None);
        assert_eq!(models[0].unpriced_requests, 2);

        let keys = crate::api_keys::get_api_key_usage_metrics(&db_path, 7, 10, None, &pricing)
            .expect("query api key metrics");
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].cost, None);
        assert_eq!(keys[0].unpriced_requests, 2);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn metrics_window_rolls_up_only_the_requested_local_days() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-window-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");
        let now = chrono::Utc::now().timestamp_millis();
        let day = 24 * 60 * 60 * 1000;

        let insert = |timestamp: i64| {
            insert_request_log(
                &db_path,
                &RequestLogInput {
                    timestamp,
                    session_id: None,
                    source_ip: None,
                    client_kind: None,
                    user_agent: None,
                    endpoint: "openai".to_string(),
                    provider: "mock".to_string(),
                    model: "claude-sonnet-4-5".to_string(),
                    client_model: None,
                    stream: false,
                    api_key_id: None,
                    api_key_name: None,
                    api_key_value: None,
                },
            )
            .expect("insert request log")
        };
        let finalize = |id: i64, status: i64, input: i64| {
            finalize_request_log(
                &db_path,
                id,
                &RequestLogUpdate {
                    latency_ms: Some(120),
                    status_code: Some(status),
                    input_tokens: Some(input),
                    output_tokens: Some(10),
                    cache_read_tokens: Some(40),
                    ..RequestLogUpdate::default()
                },
            )
            .expect("finalize request log")
        };

        let recent_ok = insert(now);
        finalize(recent_ok, 200, 100);
        let recent_limited = insert(now);
        finalize(recent_limited, 429, 20);
        // Outside a 1-day window, still part of the all-time totals.
        let old_ok = insert(now - 3 * day);
        finalize(old_ok, 200, 500);

        let pricing = test_pricing();
        let window = get_metrics_window(&db_path, 1, None, &pricing).expect("query window");
        assert_eq!(window.requests, 2);
        assert_eq!(window.ok_requests, 1);
        assert_eq!(window.rate_limited_requests, 1);
        assert_eq!(window.failed_requests, 0);
        assert_eq!(window.success_rate, Some(0.5));
        assert_eq!(window.input_tokens, 120);
        assert_eq!(window.cache_read_tokens, 80);
        assert!(window.cost.expect("priced rows produce a cost") > 0.0);

        let weekly = get_metrics_window(&db_path, 7, None, &pricing).expect("query weekly window");
        assert_eq!(weekly.requests, 3);

        let overview = get_metrics_overview(&db_path, None, &pricing).expect("query overview");
        assert!(overview.window.is_none());
        assert_eq!(overview.totals.requests, 3);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn model_usage_metrics_count_observed_request_statuses() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-model-status-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");
        let now = chrono::Utc::now().timestamp_millis();
        let insert = || {
            insert_request_log(
                &db_path,
                &RequestLogInput {
                    timestamp: now,
                    session_id: None,
                    source_ip: None,
                    client_kind: None,
                    user_agent: None,
                    endpoint: "openai".to_string(),
                    provider: "mock".to_string(),
                    model: "stub-model".to_string(),
                    client_model: None,
                    stream: false,
                    api_key_id: None,
                    api_key_name: None,
                    api_key_value: None,
                },
            )
            .expect("insert request log")
        };
        // 四条同窗口记录：成功 / 限流 / 服务端失败 / 未定论（无状态码且无 error）。
        let ok = insert();
        finalize_request_log(
            &db_path,
            ok,
            &RequestLogUpdate {
                status_code: Some(200),
                ..RequestLogUpdate::default()
            },
        )
        .expect("finalize ok log");
        let limited = insert();
        finalize_request_log(
            &db_path,
            limited,
            &RequestLogUpdate {
                status_code: Some(429),
                ..RequestLogUpdate::default()
            },
        )
        .expect("finalize limited log");
        let failed = insert();
        finalize_request_log(
            &db_path,
            failed,
            &RequestLogUpdate {
                status_code: Some(500),
                error: Some("upstream error".to_string()),
                ..RequestLogUpdate::default()
            },
        )
        .expect("finalize failed log");
        let _pending = insert();

        let models = get_model_usage_metrics(&db_path, 7, 10, None, &test_pricing())
            .expect("query model metrics");
        assert_eq!(models.len(), 1);
        let row = &models[0];
        assert_eq!(row.requests, 4);
        assert_eq!(row.ok_requests, 1);
        assert_eq!(row.rate_limited_requests, 1);
        assert_eq!(row.failed_requests, 1);
        assert_eq!(row.pending_requests, 1);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn usage_metrics_cost_folds_override_prices_across_models() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-cost-fold-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");
        let now = chrono::Utc::now().timestamp_millis();
        let insert = |model: &str| {
            insert_request_log(
                &db_path,
                &RequestLogInput {
                    timestamp: now,
                    session_id: None,
                    source_ip: None,
                    client_kind: None,
                    user_agent: None,
                    endpoint: "openai".to_string(),
                    provider: "mock".to_string(),
                    model: model.to_string(),
                    client_model: None,
                    stream: false,
                    api_key_id: Some(7),
                    api_key_name: Some("team-a".to_string()),
                    api_key_value: None,
                },
            )
            .expect("insert request log")
        };
        let finalize = |log_id: i64, input: i64, output: i64, cache_read: i64| {
            finalize_request_log(
                &db_path,
                log_id,
                &RequestLogUpdate {
                    latency_ms: Some(10),
                    status_code: Some(200),
                    input_tokens: Some(input),
                    output_tokens: Some(output),
                    cache_read_tokens: Some(cache_read),
                    cache_creation_tokens: Some(0),
                    ..RequestLogUpdate::default()
                },
            )
            .expect("finalize request log")
        };
        // A: stub-model（全局覆盖 ¥1/¥2/读¥0.5/写¥0）→ 0.8 + 1.0 + 0.1 = 1.9
        finalize(insert("stub-model"), 1_000_000, 500_000, 200_000);
        // B: other-model（范围覆盖 mock:other-model ¥4/¥8）→ 4.0
        finalize(insert("other-model"), 1_000_000, 0, 0);
        // C: mystery-model 无价 → unpriced 1
        finalize(insert("mystery-model"), 100_000, 0, 0);

        let mut billing = crate::config::BillingConfig::default();
        billing.model_prices.insert(
            "stub-model".to_string(),
            crate::config::ModelPriceOverride {
                currency: "CNY".to_string(),
                input: 1.0,
                output: 2.0,
                cache_read: 0.5,
                cache_creation: 0.0,
                cache_write_30m: None,
                cache_write_12h: None,
                label: None,
            },
        );
        billing.model_prices.insert(
            "mock:other-model".to_string(),
            crate::config::ModelPriceOverride {
                currency: "CNY".to_string(),
                input: 4.0,
                output: 8.0,
                cache_read: 1.0,
                cache_creation: 4.0,
                cache_write_30m: None,
                cache_write_12h: None,
                label: None,
            },
        );
        let pricing = crate::billing::PricingEngine::from_config(&billing);

        let overview = get_metrics_overview(&db_path, None, &pricing).expect("query overview");
        assert_eq!(overview.today.cost, Some(5.9));
        assert_eq!(overview.today.unpriced_requests, 1);
        assert_eq!(overview.totals.cost, Some(5.9));

        let daily = get_daily_metrics(&db_path, 14, None, &pricing).expect("query daily");
        assert_eq!(daily.len(), 1);
        assert_eq!(daily[0].cost, Some(5.9));
        assert_eq!(daily[0].unpriced_requests, 1);

        let providers =
            get_dimension_usage_metrics(&db_path, UsageDimension::Provider, 7, 10, None, &pricing)
                .expect("query provider metrics");
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].key, "mock");
        assert_eq!(providers[0].cost, Some(5.9));
        assert_eq!(providers[0].unpriced_requests, 1);

        let models =
            get_model_usage_metrics(&db_path, 7, 10, None, &pricing).expect("query model metrics");
        let stub = models.iter().find(|m| m.model == "stub-model").unwrap();
        assert_eq!(stub.cost, Some(1.9));
        assert_eq!(stub.unpriced_requests, 0);
        let other = models.iter().find(|m| m.model == "other-model").unwrap();
        assert_eq!(other.cost, Some(4.0));
        let mystery = models.iter().find(|m| m.model == "mystery-model").unwrap();
        assert_eq!(mystery.cost, None);
        assert_eq!(mystery.unpriced_requests, 1);

        let keys = crate::api_keys::get_api_key_usage_metrics(&db_path, 7, 10, None, &pricing)
            .expect("query api key metrics");
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].api_key_name.as_deref(), Some("team-a"));
        assert_eq!(keys[0].cost, Some(5.9));
        assert_eq!(keys[0].unpriced_requests, 1);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn usage_metrics_cost_mixed_null_usage_counts_unpriced() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-cost-mixed-null-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");
        let now = chrono::Utc::now().timestamp_millis();
        let insert = || {
            insert_request_log(
                &db_path,
                &RequestLogInput {
                    timestamp: now,
                    session_id: None,
                    source_ip: None,
                    client_kind: None,
                    user_agent: None,
                    endpoint: "openai".to_string(),
                    provider: "mock".to_string(),
                    model: "stub-model".to_string(),
                    client_model: None,
                    stream: false,
                    api_key_id: Some(1),
                    api_key_name: Some("team-a".to_string()),
                    api_key_value: None,
                },
            )
            .expect("insert request log")
        };
        let finalize = |log_id: i64, input: Option<i64>, output: Option<i64>| {
            finalize_request_log(
                &db_path,
                log_id,
                &RequestLogUpdate {
                    latency_ms: Some(10),
                    status_code: Some(200),
                    input_tokens: input,
                    output_tokens: output,
                    cache_read_tokens: Some(0),
                    cache_creation_tokens: Some(0),
                    ..RequestLogUpdate::default()
                },
            )
            .expect("finalize request log")
        };
        // 同一 (provider, model) 组内混合：一条有 usage（¥1/1M input → 1.0），
        // 一条成功但上游未报 usage（input NULL）。SQL SUM 忽略 NULL 曾把整组
        // 当成已计价，unpricedRequests 漏报为 0。
        finalize(insert(), Some(1_000_000), Some(0));
        finalize(insert(), None, None);

        let mut billing = crate::config::BillingConfig::default();
        billing.model_prices.insert(
            "stub-model".to_string(),
            crate::config::ModelPriceOverride {
                currency: "CNY".to_string(),
                input: 1.0,
                output: 1.0,
                cache_read: 0.0,
                cache_creation: 0.0,
                cache_write_30m: None,
                cache_write_12h: None,
                label: None,
            },
        );
        let pricing = crate::billing::PricingEngine::from_config(&billing);

        let overview = get_metrics_overview(&db_path, None, &pricing).expect("query overview");
        assert_eq!(overview.today.requests, 2);
        assert_eq!(overview.today.cost, Some(1.0));
        assert_eq!(overview.today.unpriced_requests, 1);
        assert_eq!(overview.totals.cost, Some(1.0));
        assert_eq!(overview.totals.unpriced_requests, 1);

        let daily = get_daily_metrics(&db_path, 14, None, &pricing).expect("query daily");
        assert_eq!(daily.len(), 1);
        assert_eq!(daily[0].request_count, 2);
        assert_eq!(daily[0].cost, Some(1.0));
        assert_eq!(daily[0].unpriced_requests, 1);

        let providers =
            get_dimension_usage_metrics(&db_path, UsageDimension::Provider, 7, 10, None, &pricing)
                .expect("query provider metrics");
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].requests, 2);
        assert_eq!(providers[0].cost, Some(1.0));
        assert_eq!(providers[0].unpriced_requests, 1);

        let models =
            get_model_usage_metrics(&db_path, 7, 10, None, &pricing).expect("query model metrics");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].requests, 2);
        assert_eq!(models[0].cost, Some(1.0));
        assert_eq!(models[0].unpriced_requests, 1);

        let keys = crate::api_keys::get_api_key_usage_metrics(&db_path, 7, 10, None, &pricing)
            .expect("query api key metrics");
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].requests, 2);
        assert_eq!(keys[0].cost, Some(1.0));
        assert_eq!(keys[0].unpriced_requests, 1);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn usage_metrics_cost_anomalous_cache_clamps_per_request() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-cost-anomaly-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");
        let now = chrono::Utc::now().timestamp_millis();
        let finalize =
            |log_id: i64, input: Option<i64>, output: Option<i64>, cache_read: Option<i64>| {
                finalize_request_log(
                    &db_path,
                    log_id,
                    &RequestLogUpdate {
                        latency_ms: Some(10),
                        status_code: Some(200),
                        input_tokens: input,
                        output_tokens: output,
                        cache_read_tokens: cache_read,
                        cache_creation_tokens: Some(0),
                        ..RequestLogUpdate::default()
                    },
                )
                .expect("finalize request log")
            };
        let insert = || {
            insert_request_log(
                &db_path,
                &RequestLogInput {
                    timestamp: now,
                    session_id: None,
                    source_ip: None,
                    client_kind: None,
                    user_agent: None,
                    endpoint: "openai".to_string(),
                    provider: "mock".to_string(),
                    model: "stub-model".to_string(),
                    client_model: None,
                    stream: false,
                    api_key_id: Some(1),
                    api_key_name: Some("team-a".to_string()),
                    api_key_value: None,
                },
            )
            .expect("insert request log")
        };
        // 覆盖价：输入 ¥1M/M（=¥1/token）、缓存读 ¥0.1M/M（=¥0.1/token）。
        // 异常行 cache_read(20) > input(10)：逐条口径 input 钳零 + 缓存照计
        // → ¥2；正常行 → ¥100。聚合必须等于逐条之和 ¥102 —— 聚合后钳零
        // （max(0, 110−20)=90 → ¥92）会让异常行的多余缓存抵扣正常行输入费。
        finalize(insert(), Some(10), Some(0), Some(20));
        finalize(insert(), Some(100), Some(0), Some(0));

        let mut billing = crate::config::BillingConfig::default();
        billing.model_prices.insert(
            "stub-model".to_string(),
            crate::config::ModelPriceOverride {
                currency: "CNY".to_string(),
                input: 1_000_000.0,
                output: 0.0,
                cache_read: 100_000.0,
                cache_creation: 0.0,
                cache_write_30m: None,
                cache_write_12h: None,
                label: None,
            },
        );
        let pricing = crate::billing::PricingEngine::from_config(&billing);

        let overview = get_metrics_overview(&db_path, None, &pricing).expect("query overview");
        assert_eq!(overview.today.cost, Some(102.0));
        assert_eq!(overview.totals.cost, Some(102.0));

        let daily = get_daily_metrics(&db_path, 14, None, &pricing).expect("query daily");
        assert_eq!(daily[0].cost, Some(102.0));

        let providers =
            get_dimension_usage_metrics(&db_path, UsageDimension::Provider, 7, 10, None, &pricing)
                .expect("query provider metrics");
        assert_eq!(providers[0].cost, Some(102.0));

        let models =
            get_model_usage_metrics(&db_path, 7, 10, None, &pricing).expect("query model metrics");
        assert_eq!(models[0].cost, Some(102.0));

        let keys = crate::api_keys::get_api_key_usage_metrics(&db_path, 7, 10, None, &pricing)
            .expect("query api key metrics");
        assert_eq!(keys[0].cost, Some(102.0));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn error_detail_round_trips_through_finalize_and_queries() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-tests-{}",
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
                client_kind: Some("codex".to_string()),
                user_agent: Some("codex_cli_rs/0.42.0".to_string()),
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
        .expect("insert request log");

        let detail = r#"{"stage":"upstream","upstreamStatus":500,"upstreamBody":"boom"}"#;
        finalize_request_log(
            &db_path,
            log_id,
            &RequestLogUpdate {
                latency_ms: Some(42),
                status_code: Some(502),
                error: Some("upstream request failed".to_string()),
                error_source: Some("upstream".to_string()),
                error_detail: Some(detail.to_string()),
                ..RequestLogUpdate::default()
            },
        )
        .expect("finalize request log");

        let list = query_logs(
            &db_path,
            &LogQuery {
                limit: 10,
                offset: 0,
                provider: None,
                model: None,
                endpoint: None,
                status: None,
                from: None,
                to: None,
                api_key_ids: None,
                client_kind: None,
                session: None,
                q: None,
            },
        )
        .expect("query logs");
        let row = list.items.first().expect("log row");
        assert_eq!(row.error_detail.as_deref(), Some(detail));
        assert_eq!(row.client_kind.as_deref(), Some("codex"));
        assert_eq!(row.user_agent.as_deref(), Some("codex_cli_rs/0.42.0"));

        // clientKind filter matches the stored kind.
        let filtered = query_logs(
            &db_path,
            &LogQuery {
                limit: 10,
                offset: 0,
                provider: None,
                model: None,
                endpoint: None,
                status: None,
                from: None,
                to: None,
                api_key_ids: None,
                client_kind: Some("claude-code".to_string()),
                session: None,
                q: None,
            },
        )
        .expect("query filtered logs");
        assert_eq!(filtered.total, 0);
        let filtered_codex = query_logs(
            &db_path,
            &LogQuery {
                limit: 10,
                offset: 0,
                provider: None,
                model: None,
                endpoint: None,
                status: None,
                from: None,
                to: None,
                api_key_ids: None,
                client_kind: Some("codex".to_string()),
                session: None,
                q: None,
            },
        )
        .expect("query codex logs");
        assert_eq!(filtered_codex.total, 1);

        let detail_record = get_log_detail(&db_path, log_id)
            .expect("log detail")
            .expect("row exists");
        assert_eq!(detail_record.record.error_detail.as_deref(), Some(detail));

        let exported = export_logs(
            &db_path,
            &LogQuery {
                limit: 10,
                offset: 0,
                provider: None,
                model: None,
                endpoint: None,
                status: None,
                from: None,
                to: None,
                api_key_ids: None,
                client_kind: None,
                session: None,
                q: None,
            },
        )
        .expect("export logs");
        assert_eq!(
            exported.first().expect("exported row").record.error_detail,
            Some(detail.to_string())
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn token_throughput_totals_sum_window_and_split_endpoint() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");

        let now = chrono::Utc::now().timestamp_millis();
        let mut seed = |offset: i64, endpoint: &str, input: Option<i64>, output: Option<i64>| {
            let log_id = insert_request_log(
                &db_path,
                &RequestLogInput {
                    timestamp: now + offset,
                    session_id: None,
                    source_ip: None,
                    client_kind: None,
                    user_agent: None,
                    endpoint: endpoint.to_string(),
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
            finalize_request_log(
                &db_path,
                log_id,
                &RequestLogUpdate {
                    latency_ms: Some(10),
                    status_code: Some(200),
                    input_tokens: input,
                    output_tokens: output,
                    ..RequestLogUpdate::default()
                },
            )
            .expect("finalize request log");
        };
        seed(0, "anthropic", Some(100), Some(40));
        seed(-1000, "anthropic", Some(50), Some(10));
        seed(-2000, "openai", Some(7), Some(3));
        // NULL tokens (upstream never reported usage) contribute nothing.
        seed(-3000, "anthropic", None, None);
        // Outside the window entirely.
        seed(-20 * 60 * 1000, "anthropic", Some(999), Some(999));

        let totals = get_recent_token_throughput_totals(&db_path, now - 10 * 60 * 1000, None)
            .expect("query totals");
        assert_eq!(totals.requests, 4);
        assert_eq!(totals.input_tokens, 157);
        assert_eq!(totals.output_tokens, 53);

        let anthropic =
            get_recent_token_throughput_totals(&db_path, now - 10 * 60 * 1000, Some("anthropic"))
                .expect("query anthropic totals");
        assert_eq!(anthropic.requests, 3);
        assert_eq!(anthropic.input_tokens, 150);
        assert_eq!(anthropic.output_tokens, 50);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recent_client_kind_metrics_groups_and_counts_sessions() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");

        let now = chrono::Utc::now().timestamp_millis();
        let mut seed = |offset: i64,
                        client_kind: Option<&str>,
                        session_id: Option<&str>,
                        endpoint: &str,
                        input: Option<i64>| {
            let log_id = insert_request_log(
                &db_path,
                &RequestLogInput {
                    timestamp: now + offset,
                    session_id: session_id.map(ToString::to_string),
                    source_ip: None,
                    client_kind: client_kind.map(ToString::to_string),
                    user_agent: None,
                    endpoint: endpoint.to_string(),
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
            finalize_request_log(
                &db_path,
                log_id,
                &RequestLogUpdate {
                    latency_ms: Some(10),
                    status_code: Some(200),
                    input_tokens: input,
                    output_tokens: None,
                    ..RequestLogUpdate::default()
                },
            )
            .expect("finalize request log");
        };
        seed(0, Some("codex"), Some("s1"), "anthropic", Some(10));
        seed(-1000, Some("codex"), Some("s2"), "anthropic", Some(20));
        seed(-1500, Some("codex"), Some("s1"), "anthropic", Some(1));
        // Blank kind groups under "unknown" together with pre-column NULL rows.
        seed(-2000, Some(""), Some("s3"), "openai", Some(5));
        seed(-3000, None, None, "openai", None);
        // Outside the 1h window.
        seed(
            -2 * 60 * 60 * 1000,
            Some("codex"),
            Some("s1"),
            "anthropic",
            Some(999),
        );

        let metrics = get_recent_client_kind_metrics(&db_path, now - 60 * 60 * 1000, None)
            .expect("query client kind metrics");
        assert_eq!(metrics.len(), 2);
        assert_eq!(metrics[0].client_kind, "codex");
        assert_eq!(metrics[0].requests, 3);
        assert_eq!(metrics[0].sessions, 2);
        assert_eq!(metrics[0].input_tokens, 31);
        assert_eq!(metrics[1].client_kind, "unknown");
        assert_eq!(metrics[1].requests, 2);
        assert_eq!(metrics[1].sessions, 1);

        let anthropic_only =
            get_recent_client_kind_metrics(&db_path, now - 60 * 60 * 1000, Some("anthropic"))
                .expect("query anthropic client kind metrics");
        assert_eq!(anthropic_only.len(), 1);
        assert_eq!(anthropic_only[0].client_kind, "codex");
        assert_eq!(anthropic_only[0].requests, 3);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn dimension_usage_metrics_group_each_axis() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");

        let now = chrono::Utc::now().timestamp_millis();
        let mut seed = |provider: &str,
                        endpoint: &str,
                        client_kind: Option<&str>,
                        input: i64,
                        cache_read: i64,
                        latency: i64| {
            let log_id = insert_request_log(
                &db_path,
                &RequestLogInput {
                    timestamp: now,
                    session_id: None,
                    source_ip: None,
                    client_kind: client_kind.map(ToString::to_string),
                    user_agent: None,
                    endpoint: endpoint.to_string(),
                    provider: provider.to_string(),
                    model: "m".to_string(),
                    client_model: None,
                    stream: false,
                    api_key_id: None,
                    api_key_name: None,
                    api_key_value: None,
                },
            )
            .expect("insert request log");
            finalize_request_log(
                &db_path,
                log_id,
                &RequestLogUpdate {
                    latency_ms: Some(latency),
                    status_code: Some(200),
                    input_tokens: Some(input),
                    output_tokens: None,
                    cache_read_tokens: Some(cache_read),
                    ..RequestLogUpdate::default()
                },
            )
            .expect("finalize request log");
        };
        seed("alpha", "anthropic", Some("codex"), 100, 30, 100);
        seed("alpha", "anthropic", Some("codex"), 50, 10, 300);
        seed("beta", "openai", None, 7, 0, 60);

        let providers = get_dimension_usage_metrics(
            &db_path,
            UsageDimension::Provider,
            7,
            10,
            None,
            &test_pricing(),
        )
        .expect("provider metrics");
        assert_eq!(providers.len(), 2);
        assert_eq!(providers[0].key, "alpha");
        assert_eq!(providers[0].requests, 2);
        assert_eq!(providers[0].input_tokens, 150);
        assert_eq!(providers[0].cache_read_tokens, 40);
        assert_eq!(providers[0].avg_latency_ms, 200);
        assert_eq!(providers[1].key, "beta");

        let endpoints = get_dimension_usage_metrics(
            &db_path,
            UsageDimension::Endpoint,
            7,
            10,
            None,
            &test_pricing(),
        )
        .expect("endpoint metrics");
        assert_eq!(endpoints.len(), 2);
        assert_eq!(endpoints[0].key, "anthropic");

        // NULL client_kind groups under "unknown"; endpoint filter narrows.
        let clients = get_dimension_usage_metrics(
            &db_path,
            UsageDimension::ClientKind,
            7,
            10,
            None,
            &test_pricing(),
        )
        .expect("client metrics");
        assert_eq!(clients.len(), 2);
        assert_eq!(clients[0].key, "codex");
        assert_eq!(clients[0].requests, 2);
        assert_eq!(clients[1].key, "unknown");

        let anthropic_clients = get_dimension_usage_metrics(
            &db_path,
            UsageDimension::ClientKind,
            7,
            10,
            Some("anthropic"),
            &test_pricing(),
        )
        .expect("client metrics for endpoint");
        assert_eq!(anthropic_clients.len(), 1);
        assert_eq!(anthropic_clients[0].key, "codex");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recent_client_activity_counts_distinct_ips_and_sessions() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");

        let now = chrono::Utc::now().timestamp_millis();
        for (session_id, source_ip, timestamp) in [
            (
                Some("session-a".to_string()),
                Some("10.0.0.1".to_string()),
                now,
            ),
            (
                Some("session-a".to_string()),
                Some("10.0.0.1".to_string()),
                now - 1000,
            ),
            (
                Some("session-b".to_string()),
                Some("10.0.0.2".to_string()),
                now - 2000,
            ),
            (None, Some("10.0.0.3".to_string()), now - 3000),
            (
                Some("stale-session".to_string()),
                Some("10.0.0.9".to_string()),
                now - 2 * 60 * 60 * 1000,
            ),
        ] {
            insert_request_log(
                &db_path,
                &RequestLogInput {
                    timestamp,
                    session_id,
                    source_ip,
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
            .expect("insert request log");
        }

        let metrics = get_recent_client_activity(&db_path, now - 60 * 60 * 1000, None)
            .expect("query client activity");
        assert_eq!(metrics.unique_source_ips, 3);
        assert_eq!(metrics.unique_session_ids, 2);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn metrics_overview_today_uses_local_request_logs() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-metrics-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");

        // Seed a stale aggregate that should not affect the live "today" section.
        increment_daily_metrics(
            &db_path,
            "anthropic",
            999,
            &UsageStats {
                input_tokens: 999,
                output_tokens: 999,
                ..UsageStats::default()
            },
        )
        .expect("increment stale metrics");

        let now = chrono::Utc::now().timestamp_millis();
        let anthropic_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: now,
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
        .expect("insert anthropic request log");
        finalize_request_log(
            &db_path,
            anthropic_id,
            &RequestLogUpdate {
                latency_ms: Some(120),
                status_code: Some(200),
                input_tokens: Some(10),
                output_tokens: Some(5),
                cached_tokens: Some(3),
                cache_read_tokens: Some(3),
                cache_creation_tokens: Some(1),
                ..RequestLogUpdate::default()
            },
        )
        .expect("finalize anthropic request log");

        let openai_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: now,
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
        .expect("insert openai request log");
        finalize_request_log(
            &db_path,
            openai_id,
            &RequestLogUpdate {
                latency_ms: Some(80),
                status_code: Some(200),
                input_tokens: Some(6),
                output_tokens: Some(4),
                cached_tokens: Some(4),
                cache_read_tokens: Some(4),
                cache_creation_tokens: Some(2),
                ..RequestLogUpdate::default()
            },
        )
        .expect("finalize openai request log");

        insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: now,
                session_id: None,
                source_ip: None,
                client_kind: None,
                user_agent: None,
                endpoint: "openai".to_string(),
                provider: "mock".to_string(),
                model: "pending-model".to_string(),
                client_model: None,
                stream: true,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert pending openai request log");

        let overview =
            get_metrics_overview(&db_path, None, &test_pricing()).expect("query overview");
        assert_eq!(overview.totals.requests, 3);
        assert_eq!(overview.totals.input_tokens, 16);
        assert_eq!(overview.totals.output_tokens, 9);
        assert_eq!(overview.totals.avg_latency_ms, 100);
        assert_eq!(overview.today.requests, 3);
        assert_eq!(overview.today.input_tokens, 16);
        assert_eq!(overview.today.output_tokens, 9);
        assert_eq!(overview.today.cached_tokens, 7);
        assert_eq!(overview.today.cache_read_tokens, 7);
        assert_eq!(overview.today.cache_creation_tokens, 3);
        assert_eq!(overview.today.avg_latency_ms, 100);

        let openai = get_metrics_overview(&db_path, Some("openai"), &test_pricing())
            .expect("query openai overview");
        assert_eq!(openai.totals.requests, 2);
        assert_eq!(openai.today.requests, 2);
        assert_eq!(openai.today.input_tokens, 6);
        assert_eq!(openai.today.output_tokens, 4);
        assert_eq!(openai.today.avg_latency_ms, 80);

        let today_date = chrono::Local::now().format("%Y-%m-%d").to_string();
        let daily =
            get_daily_metrics(&db_path, 14, None, &test_pricing()).expect("query daily metrics");
        assert_eq!(daily.len(), 1);
        assert_eq!(daily[0].date, today_date);
        assert_eq!(daily[0].request_count, 3);
        assert_eq!(daily[0].input_tokens, 16);
        assert_eq!(daily[0].output_tokens, 9);
        assert_eq!(daily[0].avg_latency_ms, 100);

        let openai_daily = get_daily_metrics(&db_path, 14, Some("openai"), &test_pricing())
            .expect("query openai daily metrics");
        assert_eq!(openai_daily.len(), 1);
        assert_eq!(openai_daily[0].request_count, 2);
        assert_eq!(openai_daily[0].input_tokens, 6);
        assert_eq!(openai_daily[0].output_tokens, 4);
        assert_eq!(openai_daily[0].avg_latency_ms, 80);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn metrics_overview_yesterday_section_respects_local_day_boundary() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-yesterday-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");

        // Use the DST-aware day bounds (the same helper the production query uses)
        // instead of a naive 24h subtraction, then plant rows at every boundary.
        let today = chrono::Local::now().date_naive();
        let yesterday = today.pred_opt().unwrap_or(today);
        let (yesterday_start, today_start) = local_day_bounds_millis(yesterday);
        let (_, tomorrow_start) = local_day_bounds_millis(today);

        // (timestamp, endpoint): each boundary verifies a different inclusion rule.
        for (timestamp, endpoint) in [
            (yesterday_start - 1, "anthropic"), // day before yesterday → excluded from yesterday & today
            (yesterday_start, "anthropic"),     // start of yesterday → counts in yesterday
            (today_start - 1, "openai"),        // last ms of yesterday → counts in yesterday
            (today_start, "openai"),            // start of today → counts in today
            (tomorrow_start - 1, "openai"),     // last ms of today → counts in today
        ] {
            let request_id = insert_request_log(
                &db_path,
                &RequestLogInput {
                    timestamp,
                    session_id: None,
                    source_ip: None,
                    client_kind: None,
                    user_agent: None,
                    endpoint: endpoint.to_string(),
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
            finalize_request_log(
                &db_path,
                request_id,
                &RequestLogUpdate {
                    latency_ms: Some(100),
                    status_code: Some(200),
                    input_tokens: Some(10),
                    output_tokens: Some(5),
                    ..RequestLogUpdate::default()
                },
            )
            .expect("finalize request log");
        }

        let overview =
            get_metrics_overview(&db_path, None, &test_pricing()).expect("query overview");
        // yesterday window = [yesterday_start, today_start) → 2 rows.
        assert_eq!(overview.yesterday.requests, 2);
        assert_eq!(overview.yesterday.input_tokens, 20);
        assert_eq!(overview.yesterday.avg_latency_ms, 100);
        // today window = [today_start, tomorrow_start) → 2 rows.
        assert_eq!(overview.today.requests, 2);
        // totals = all 5 rows.
        assert_eq!(overview.totals.requests, 5);

        // Endpoint filter keeps yesterday scoped to that endpoint.
        let anthropic = get_metrics_overview(&db_path, Some("anthropic"), &test_pricing())
            .expect("query anthropic");
        // anthropic yesterday rows: only the one at yesterday_start
        // (the yesterday_start-1 row is anthropic but falls before yesterday).
        assert_eq!(anthropic.yesterday.requests, 1);
        assert_eq!(anthropic.today.requests, 0);
        assert_eq!(anthropic.totals.requests, 2);

        let openai =
            get_metrics_overview(&db_path, Some("openai"), &test_pricing()).expect("query openai");
        // openai yesterday: today_start-1 only; openai today: today_start + tomorrow_start-1.
        assert_eq!(openai.yesterday.requests, 1);
        assert_eq!(openai.today.requests, 2);
        assert_eq!(openai.totals.requests, 3);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn metrics_overview_error_count_counts_failures_and_skips_pending() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-error-count-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");

        let now = chrono::Utc::now().timestamp_millis();

        // success — status 200, no error → not counted as an error
        let ok_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: now,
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
        .expect("insert success request log");
        finalize_request_log(
            &db_path,
            ok_id,
            &RequestLogUpdate {
                latency_ms: Some(50),
                status_code: Some(200),
                input_tokens: Some(10),
                output_tokens: Some(5),
                ..RequestLogUpdate::default()
            },
        )
        .expect("finalize success request log");

        // failure — status >= 400 and error set → counted as an error
        let err_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: now,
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
        .expect("insert failure request log");
        finalize_request_log(
            &db_path,
            err_id,
            &RequestLogUpdate {
                latency_ms: Some(20),
                status_code: Some(500),
                error: Some("upstream error".to_string()),
                ..RequestLogUpdate::default()
            },
        )
        .expect("finalize failure request log");

        // pending — no status, no error → not counted as an error (still in request count)
        insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: now,
                session_id: None,
                source_ip: None,
                client_kind: None,
                user_agent: None,
                endpoint: "anthropic".to_string(),
                provider: "mock".to_string(),
                model: "pending-model".to_string(),
                client_model: None,
                stream: true,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert pending request log");

        let overview =
            get_metrics_overview(&db_path, None, &test_pricing()).expect("query overview");
        // 3 rows total (success + failure + pending); pending stays in the request count
        assert_eq!(overview.totals.requests, 3);
        assert_eq!(overview.today.requests, 3);
        // only the finalized failure counts; success and pending do not
        assert_eq!(overview.totals.error_count, 1);
        assert_eq!(overview.today.error_count, 1);

        let _ = std::fs::remove_dir_all(root);
    }

    /// Insert one request row without finalizing it (no status, no error):
    /// the "still pending" shape the success-rate denominator must exclude.
    fn insert_pending_log(db_path: &std::path::Path) {
        insert_request_log(
            db_path,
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
                stream: false,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert pending request log");
    }

    /// Insert a finalized request row with the status/error/usage fields the
    /// dashboard formulas depend on.
    fn insert_finalized_log(
        db_path: &std::path::Path,
        status_code: Option<i64>,
        error: Option<&str>,
        input_tokens: Option<i64>,
        cache_read_tokens: Option<i64>,
        cache_creation_tokens: Option<i64>,
    ) {
        let id = insert_request_log(
            db_path,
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
                stream: false,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert request log");
        finalize_request_log(
            db_path,
            id,
            &RequestLogUpdate {
                latency_ms: Some(10),
                status_code,
                input_tokens,
                cache_read_tokens,
                cache_creation_tokens,
                error: error.map(ToString::to_string),
                ..RequestLogUpdate::default()
            },
        )
        .expect("finalize request log");
    }

    #[test]
    fn metrics_overview_cache_read_ratio_uses_canonical_input_once() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-cache-ratio-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let ratio_for = |name: &str,
                         input_tokens: Option<i64>,
                         cache_read: Option<i64>,
                         cache_write: Option<i64>| {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).expect("create scenario dir");
            let db_path = dir.join("gateway.db");
            initialize_database(&db_path).expect("init database");
            insert_finalized_log(
                &db_path,
                Some(200),
                None,
                input_tokens,
                cache_read,
                cache_write,
            );
            get_metrics_overview(&db_path, None, &test_pricing())
                .expect("query overview")
                .today
                .cache_read_ratio
        };

        // 100k canonical input = 90k cache read + 5k cache write + 5k uncached.
        // Numerator: cache read (90k). Denominator: canonical input (100k),
        // which already contains the cached tokens — reading 90.0%.
        let mixed =
            ratio_for("mixed", Some(100_000), Some(90_000), Some(5_000)).expect("metered ratio");
        assert!(
            (mixed - 0.9).abs() < 1e-9,
            "expected 0.9 from 90k/100k, got {mixed}"
        );
        // The old buggy denominator did `read + input` = 190k → 47.4%.
        assert!((mixed - 90_000.0 / 190_000.0).abs() > 1e-6);

        // 100% and genuine 0% are both reported as metered values.
        assert_eq!(
            ratio_for("full-hit", Some(10_000), Some(10_000), Some(0)),
            Some(1.0)
        );
        assert_eq!(
            ratio_for("no-hit", Some(10_000), Some(0), Some(0)),
            Some(0.0)
        );

        // No usage at all → unknown, not a made-up 0%.
        assert_eq!(ratio_for("unmetered", None, None, None), None);

        // Anomalous read > input is surfaced (>100%), never clamped away.
        let anomalous =
            ratio_for("anomalous", Some(10_000), Some(12_000), Some(0)).expect("anomalous ratio");
        assert!(
            (anomalous - 1.2).abs() < 1e-9,
            "expected the anomalous 1.2 ratio, got {anomalous}"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn metrics_overview_success_rate_counts_only_completed_requests() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-success-rate-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");

        // Only in-flight requests → no determinate outcome, so the rate is
        // unknown rather than a misleading 100%.
        insert_pending_log(&db_path);
        let overview =
            get_metrics_overview(&db_path, None, &test_pricing()).expect("query overview");
        assert_eq!(overview.today.requests, 1);
        assert_eq!(overview.today.pending_requests, 1);
        assert_eq!(overview.today.success_rate, None);

        // Add 2xx, 429, 5xx, cancelled (499) and one more pending row.
        insert_finalized_log(&db_path, Some(200), None, Some(10), None, None);
        insert_finalized_log(
            &db_path,
            Some(429),
            Some("rate limited"),
            Some(10),
            None,
            None,
        );
        insert_finalized_log(
            &db_path,
            Some(500),
            Some("upstream failed"),
            Some(10),
            None,
            None,
        );
        insert_finalized_log(
            &db_path,
            Some(499),
            Some("request cancelled before completion"),
            Some(10),
            None,
            None,
        );
        insert_pending_log(&db_path);

        let overview =
            get_metrics_overview(&db_path, None, &test_pricing()).expect("query overview");
        assert_eq!(overview.today.requests, 6);
        assert_eq!(overview.today.ok_requests, 1);
        assert_eq!(overview.today.rate_limited_requests, 1);
        // 5xx and 499 are completed but unsuccessful.
        assert_eq!(overview.today.failed_requests, 2);
        // The two in-flight rows stay out of the numerator and denominator.
        assert_eq!(overview.today.pending_requests, 2);
        let success_rate = overview.today.success_rate.expect("completed success rate");
        // numerator = 1 ok; denominator = 1 ok + 1 rate-limited + 2 failed = 4
        assert!(
            (success_rate - 0.25).abs() < 1e-9,
            "expected 1/4, got {success_rate}"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn metrics_overview_today_respects_local_day_boundary() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-local-day-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");

        let (today_start, tomorrow_start) = local_today_bounds_millis();
        for (timestamp, model) in [
            (today_start - 1, "previous-local-day"),
            (today_start, "today-start"),
            (tomorrow_start - 1, "today-end"),
            (tomorrow_start, "next-local-day"),
        ] {
            let request_id = insert_request_log(
                &db_path,
                &RequestLogInput {
                    timestamp,
                    session_id: None,
                    source_ip: None,
                    client_kind: None,
                    user_agent: None,
                    endpoint: "anthropic".to_string(),
                    provider: "mock".to_string(),
                    model: model.to_string(),
                    client_model: None,
                    stream: false,
                    api_key_id: None,
                    api_key_name: None,
                    api_key_value: None,
                },
            )
            .expect("insert request log");
            finalize_request_log(
                &db_path,
                request_id,
                &RequestLogUpdate {
                    latency_ms: Some(10),
                    status_code: Some(200),
                    output_tokens: Some(1),
                    ..RequestLogUpdate::default()
                },
            )
            .expect("finalize request log");
        }

        let overview =
            get_metrics_overview(&db_path, None, &test_pricing()).expect("query overview");
        assert_eq!(overview.today.requests, 2);
        assert_eq!(overview.today.output_tokens, 2);
        assert_eq!(overview.today.avg_latency_ms, 10);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recent_throughput_metrics_counts_recent_requests_and_output_tokens() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-throughput-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");

        let now = chrono::Utc::now().timestamp_millis();
        for (timestamp, endpoint, output_tokens) in [
            (now, "openai", Some(12)),
            (now - 5_000, "openai", Some(8)),
            (now - 15_000, "anthropic", Some(3)),
            (now - 120_000, "openai", Some(100)),
            (now - 30_000, "openai", None),
        ] {
            let request_id = insert_request_log(
                &db_path,
                &RequestLogInput {
                    timestamp,
                    session_id: None,
                    source_ip: None,
                    client_kind: None,
                    user_agent: None,
                    endpoint: endpoint.to_string(),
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

            if let Some(output_tokens) = output_tokens {
                finalize_request_log(
                    &db_path,
                    request_id,
                    &RequestLogUpdate {
                        status_code: Some(200),
                        output_tokens: Some(output_tokens),
                        ..RequestLogUpdate::default()
                    },
                )
                .expect("finalize request log");
            }
        }

        let all_metrics = get_recent_throughput_metrics(&db_path, now - 60_000, None)
            .expect("query all throughput metrics");
        assert_eq!(all_metrics.requests_per_minute, 4);
        assert_eq!(all_metrics.output_tokens_per_minute, 23);

        let openai_metrics = get_recent_throughput_metrics(&db_path, now - 60_000, Some("openai"))
            .expect("query openai throughput metrics");
        assert_eq!(openai_metrics.requests_per_minute, 3);
        assert_eq!(openai_metrics.output_tokens_per_minute, 20);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn log_status_filters_exclude_unfinished_records() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-status-filter-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");

        let now = chrono::Utc::now().timestamp_millis();
        let pending_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: now,
                session_id: None,
                source_ip: None,
                client_kind: None,
                user_agent: None,
                endpoint: "openai".to_string(),
                provider: "mock".to_string(),
                model: "pending-model".to_string(),
                client_model: None,
                stream: true,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert pending request log");

        let success_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: now - 1,
                session_id: None,
                source_ip: None,
                client_kind: None,
                user_agent: None,
                endpoint: "openai".to_string(),
                provider: "mock".to_string(),
                model: "success-model".to_string(),
                client_model: None,
                stream: false,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert success request log");
        finalize_request_log(
            &db_path,
            success_id,
            &RequestLogUpdate {
                status_code: Some(200),
                ..RequestLogUpdate::default()
            },
        )
        .expect("finalize success request log");

        let failure_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: now - 2,
                session_id: None,
                source_ip: None,
                client_kind: None,
                user_agent: None,
                endpoint: "openai".to_string(),
                provider: "mock".to_string(),
                model: "failure-model".to_string(),
                client_model: None,
                stream: false,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert failure request log");
        finalize_request_log(
            &db_path,
            failure_id,
            &RequestLogUpdate {
                status_code: Some(499),
                error: Some("stream terminated before completion".to_string()),
                ..RequestLogUpdate::default()
            },
        )
        .expect("finalize failure request log");

        let success_logs = query_logs(
            &db_path,
            &LogQuery {
                status: Some("success".to_string()),
                limit: 20,
                ..LogQuery::default()
            },
        )
        .expect("query success logs");
        assert_eq!(success_logs.total, 1);
        assert_eq!(success_logs.items[0].id, success_id);
        assert_ne!(success_logs.items[0].id, pending_id);

        let error_logs = query_logs(
            &db_path,
            &LogQuery {
                status: Some("error".to_string()),
                limit: 20,
                ..LogQuery::default()
            },
        )
        .expect("query error logs");
        assert_eq!(error_logs.total, 1);
        assert_eq!(error_logs.items[0].id, failure_id);
        assert_ne!(error_logs.items[0].id, pending_id);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn log_filters_match_requested_model_and_session() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-model-session-filter-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");

        let now = chrono::Utc::now().timestamp_millis();
        let requested_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: now,
                session_id: Some("sess-alpha".to_string()),
                source_ip: None,
                client_kind: Some("claude-code".to_string()),
                user_agent: None,
                endpoint: "anthropic".to_string(),
                provider: "mock".to_string(),
                model: "upstream-routed".to_string(),
                client_model: Some("claude-sonnet-4".to_string()),
                stream: false,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert requested-model log");

        let other_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: now - 1,
                session_id: Some("sess-beta".to_string()),
                source_ip: None,
                client_kind: Some("codex".to_string()),
                user_agent: None,
                endpoint: "openai".to_string(),
                provider: "mock".to_string(),
                model: "other-routed".to_string(),
                client_model: Some("gpt-4o".to_string()),
                stream: false,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert other log");

        // Filtering by the model the client asked for (what the table shows)
        // must find the row even though it was routed elsewhere.
        let by_client_model = query_logs(
            &db_path,
            &LogQuery {
                model: Some("claude-sonnet-4".to_string()),
                limit: 20,
                ..LogQuery::default()
            },
        )
        .expect("query by client model");
        assert_eq!(by_client_model.total, 1);
        assert_eq!(by_client_model.items[0].id, requested_id);

        // The routed model stays searchable too.
        let by_routed_model = query_logs(
            &db_path,
            &LogQuery {
                model: Some("other-routed".to_string()),
                limit: 20,
                ..LogQuery::default()
            },
        )
        .expect("query by routed model");
        assert_eq!(by_routed_model.total, 1);
        assert_eq!(by_routed_model.items[0].id, other_id);

        let by_session = query_logs(
            &db_path,
            &LogQuery {
                session: Some("sess-alpha".to_string()),
                limit: 20,
                ..LogQuery::default()
            },
        )
        .expect("query by session");
        assert_eq!(by_session.total, 1);
        assert_eq!(by_session.items[0].id, requested_id);

        let missing_session = query_logs(
            &db_path,
            &LogQuery {
                session: Some("sess-missing".to_string()),
                limit: 20,
                ..LogQuery::default()
            },
        )
        .expect("query by missing session");
        assert_eq!(missing_session.total, 0);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn log_text_search_matches_fields_and_escapes_like_wildcards() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-text-search-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");

        let now = chrono::Utc::now().timestamp_millis();
        let alpha_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: now,
                session_id: Some("sess-abc".to_string()),
                source_ip: None,
                client_kind: None,
                user_agent: None,
                endpoint: "anthropic".to_string(),
                provider: "alpha-provider".to_string(),
                model: "routed-alpha".to_string(),
                client_model: Some("claude-sonnet-4".to_string()),
                stream: false,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert alpha log");
        finalize_request_log(
            &db_path,
            alpha_id,
            &RequestLogUpdate {
                status_code: Some(200),
                ..RequestLogUpdate::default()
            },
        )
        .expect("finalize alpha log");

        let beta_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: now - 1,
                session_id: Some("sess-def".to_string()),
                source_ip: None,
                client_kind: None,
                user_agent: None,
                endpoint: "openai".to_string(),
                provider: "beta-provider".to_string(),
                model: "routed-beta".to_string(),
                client_model: Some("gpt-4o".to_string()),
                stream: false,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert beta log");
        finalize_request_log(
            &db_path,
            beta_id,
            &RequestLogUpdate {
                status_code: Some(502),
                error: Some("upstream boom".to_string()),
                ..RequestLogUpdate::default()
            },
        )
        .expect("finalize beta log");

        // Underscore and percent are real characters in this row; they must be
        // matched literally rather than as LIKE wildcards.
        let gamma_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: now - 2,
                session_id: Some("sess-ghi".to_string()),
                source_ip: None,
                client_kind: None,
                user_agent: None,
                endpoint: "openai".to_string(),
                provider: "gamma_provider".to_string(),
                model: "routed-gamma".to_string(),
                client_model: Some("share%model".to_string()),
                stream: false,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert gamma log");

        let search = |keyword: &str| {
            query_logs(
                &db_path,
                &LogQuery {
                    q: Some(keyword.to_string()),
                    limit: 20,
                    ..LogQuery::default()
                },
            )
            .expect("query logs by keyword")
        };
        let ids =
            |result: &LogListResult| result.items.iter().map(|item| item.id).collect::<Vec<_>>();

        // Each searchable column resolves to the row that owns the keyword.
        assert_eq!(ids(&search("alpha-provider")), vec![alpha_id]);
        assert_eq!(ids(&search("routed-beta")), vec![beta_id]);
        assert_eq!(ids(&search("gpt-4o")), vec![beta_id]);
        assert_eq!(ids(&search("sess-def")), vec![beta_id]);
        assert_eq!(ids(&search("boom")), vec![beta_id]);
        assert_eq!(ids(&search("anthropic")), vec![alpha_id]);

        // SQLite LIKE is ASCII case-insensitive, so a case-only variant works.
        assert_eq!(search("PROVIDER").total, 3);

        // Blank input must not filter anything.
        assert_eq!(search("").total, 3);
        assert_eq!(search("   ").total, 3);

        // `%` is a literal here: only the row that actually contains `%`.
        assert_eq!(ids(&search("%")), vec![gamma_id]);
        // `_` is a literal too: only the provider with an underscore.
        assert_eq!(ids(&search("_")), vec![gamma_id]);
        // A backslash matches nothing (and must not corrupt the escape clause).
        assert_eq!(search("\\").total, 0);

        // Exports share the same filter semantics as the list endpoint.
        let exported = export_logs(
            &db_path,
            &LogQuery {
                q: Some("boom".to_string()),
                limit: 20,
                ..LogQuery::default()
            },
        )
        .expect("export logs by keyword");
        assert_eq!(exported.len(), 1);
        assert_eq!(exported[0].record.id, beta_id);

        let exported_percent = export_logs(
            &db_path,
            &LogQuery {
                q: Some("%".to_string()),
                limit: 20,
                ..LogQuery::default()
            },
        )
        .expect("export logs by percent literal");
        assert_eq!(exported_percent.len(), 1);
        assert_eq!(exported_percent[0].record.id, gamma_id);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn log_detail_falls_back_to_legacy_prompt_and_response_payloads() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-legacy-payload-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");

        let request_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: chrono::Utc::now().timestamp_millis(),
                session_id: Some("legacy-session".to_string()),
                source_ip: Some("127.0.0.1".to_string()),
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

        let conn = open_db(&db_path).expect("open db");
        conn.execute(
            "INSERT INTO request_payloads (request_id, prompt, response) VALUES (?1, ?2, ?3)",
            params![
                request_id,
                compress_payload("{\"legacy\":\"request\"}").expect("compress legacy request"),
                compress_payload("{\"legacy\":\"response\"}").expect("compress legacy response")
            ],
        )
        .expect("insert legacy payload row");

        let detail = get_log_detail(&db_path, request_id)
            .expect("get log detail")
            .expect("detail exists");
        let payload = detail.payload.expect("payload exists");
        assert_eq!(
            payload.client_request.as_deref(),
            Some("{\"legacy\":\"request\"}")
        );
        assert_eq!(
            payload.client_response.as_deref(),
            Some("{\"legacy\":\"response\"}")
        );
        assert_eq!(payload.upstream_request, None);
        assert_eq!(payload.upstream_response, None);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn finalize_stale_request_logs_closes_only_pending_records() {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-stale-sweep-tests-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init database");

        let now = chrono::Utc::now().timestamp_millis();
        let pending_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: now,
                session_id: None,
                source_ip: None,
                client_kind: None,
                user_agent: None,
                endpoint: "openai".to_string(),
                provider: "mock".to_string(),
                model: "pending-model".to_string(),
                client_model: None,
                stream: false,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert pending request log");

        let finished_id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: now - 1,
                session_id: None,
                source_ip: None,
                client_kind: None,
                user_agent: None,
                endpoint: "openai".to_string(),
                provider: "mock".to_string(),
                model: "finished-model".to_string(),
                client_model: None,
                stream: false,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert finished request log");
        finalize_request_log(
            &db_path,
            finished_id,
            &RequestLogUpdate {
                latency_ms: Some(42),
                status_code: Some(200),
                ..RequestLogUpdate::default()
            },
        )
        .expect("finalize finished request log");

        let updated = finalize_stale_request_logs(&db_path).expect("sweep stale request logs");
        assert_eq!(updated, 1);

        let conn = open_db(&db_path).expect("open db");
        let (pending_status, pending_error, pending_error_source, pending_latency): (
            i64,
            String,
            String,
            Option<i64>,
        ) = conn
            .query_row(
                "SELECT status_code, error, error_source, latency_ms FROM request_logs WHERE id = ?1",
                params![pending_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .expect("query pending log");
        assert_eq!(pending_status, 499);
        assert_eq!(pending_error, "gateway restarted before request completed");
        assert_eq!(pending_error_source, "gateway");
        assert_eq!(pending_latency, None);

        let (finished_status, finished_error_source): (i64, Option<String>) = conn
            .query_row(
                "SELECT status_code, error_source FROM request_logs WHERE id = ?1",
                params![finished_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("query finished log");
        assert_eq!(finished_status, 200);
        assert_eq!(finished_error_source, None);

        let _ = std::fs::remove_dir_all(root);
    }

    fn temp_db_path(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-observability-{tag}-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("gateway.db");
        (root, db_path)
    }

    fn insert_test_log(db_path: &Path, timestamp: i64, endpoint: &str) -> i64 {
        insert_request_log(
            db_path,
            &RequestLogInput {
                timestamp,
                session_id: None,
                source_ip: None,
                client_kind: None,
                user_agent: None,
                endpoint: endpoint.to_string(),
                provider: "mock".to_string(),
                model: "mock-model".to_string(),
                client_model: None,
                stream: false,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert request log")
    }

    #[test]
    fn new_connections_enable_foreign_keys_and_reject_orphan_payloads() {
        let (root, db_path) = temp_db_path("fk-connection");
        initialize_database(&db_path).expect("init database");

        let conn = crate::storage::open_connection(&db_path).expect("open shared connection");
        let foreign_keys: i64 = conn
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .expect("read foreign_keys pragma");
        assert_eq!(
            foreign_keys, 1,
            "shared connection must enable foreign keys"
        );

        let observability_conn = open_db(&db_path).expect("open observability connection");
        let foreign_keys: i64 = observability_conn
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .expect("read foreign_keys pragma");
        assert_eq!(
            foreign_keys, 1,
            "every observability connection must enable foreign keys"
        );
        drop(observability_conn);
        drop(conn);

        let error = upsert_request_payload(
            &db_path,
            9_999_999,
            &LogPayloadUpdate {
                client_request: Some("{}"),
                ..LogPayloadUpdate::default()
            },
        )
        .expect_err("payload for a missing request log must violate the foreign key");
        assert!(
            error.to_string().to_lowercase().contains("foreign key"),
            "unexpected error: {error}"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn log_cleanup_and_clear_remove_child_payloads() {
        let (root, db_path) = temp_db_path("payload-cascade");
        initialize_database(&db_path).expect("init database");

        let old_id = insert_test_log(&db_path, 1_000, "anthropic");
        let new_id = insert_test_log(&db_path, 2_000, "anthropic");
        for id in [old_id, new_id] {
            upsert_request_payload(
                &db_path,
                id,
                &LogPayloadUpdate {
                    client_request: Some("{\"hello\":\"world\"}"),
                    ..LogPayloadUpdate::default()
                },
            )
            .expect("insert payload");
        }
        increment_daily_metrics(&db_path, "anthropic", 42, &UsageStats::default())
            .expect("seed daily metrics");

        let deleted = cleanup_logs_before(&db_path, 1_500).expect("cleanup old logs");
        assert_eq!(deleted, 1);

        let conn = open_db(&db_path).expect("open db");
        let old_payloads: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM request_payloads WHERE request_id = ?1",
                params![old_id],
                |row| row.get(0),
            )
            .expect("count old payloads");
        let new_payloads: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM request_payloads WHERE request_id = ?1",
                params![new_id],
                |row| row.get(0),
            )
            .expect("count new payloads");
        assert_eq!(old_payloads, 0, "cleaned log must not leave its payload");
        assert_eq!(new_payloads, 1, "retained log keeps its payload");
        drop(conn);

        let (deleted_logs, deleted_metrics) = clear_all_logs(&db_path).expect("clear all logs");
        assert_eq!(deleted_logs, 1);
        assert_eq!(deleted_metrics, 1);

        let conn = open_db(&db_path).expect("open db");
        for table in ["request_logs", "request_payloads", "daily_metrics"] {
            let remaining: i64 = conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .expect("count rows");
            assert_eq!(remaining, 0, "{table} should be empty after clear_all_logs");
        }

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn orphan_payload_cleanup_is_idempotent_and_only_deletes_orphans() {
        let (root, db_path) = temp_db_path("payload-orphans");
        initialize_database(&db_path).expect("init database");

        let log_id = insert_test_log(&db_path, chrono::Utc::now().timestamp_millis(), "anthropic");
        upsert_request_payload(
            &db_path,
            log_id,
            &LogPayloadUpdate {
                client_request: Some("{\"kept\":true}"),
                ..LogPayloadUpdate::default()
            },
        )
        .expect("insert payload for live log");

        // Simulate a row written while per-connection foreign keys were off.
        let legacy = Connection::open(&db_path).expect("open legacy-style connection");
        legacy
            .pragma_update(None, "foreign_keys", "OFF")
            .expect("disable foreign keys for legacy simulation");
        legacy
            .execute(
                "INSERT INTO request_payloads (request_id) VALUES (999999)",
                [],
            )
            .expect("insert orphan payload");
        drop(legacy);

        assert_eq!(
            cleanup_orphan_request_payloads(&db_path).expect("cleanup orphans"),
            1
        );
        assert_eq!(
            cleanup_orphan_request_payloads(&db_path).expect("second cleanup"),
            0,
            "cleanup must be idempotent"
        );

        let conn = open_db(&db_path).expect("open db");
        let kept: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM request_payloads WHERE request_id = ?1",
                params![log_id],
                |row| row.get(0),
            )
            .expect("count kept payload");
        assert_eq!(kept, 1, "cleanup must not delete live payloads");
        drop(conn);

        // Startup migration sweeps any orphan that appeared later.
        let legacy = Connection::open(&db_path).expect("open legacy-style connection");
        legacy
            .pragma_update(None, "foreign_keys", "OFF")
            .expect("disable foreign keys for legacy simulation");
        legacy
            .execute(
                "INSERT INTO request_payloads (request_id) VALUES (888888)",
                [],
            )
            .expect("insert another orphan payload");
        drop(legacy);
        initialize_database(&db_path).expect("re-run migrations");

        let conn = open_db(&db_path).expect("open db");
        let orphans: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM request_payloads WHERE request_id IN (888888, 999999)",
                [],
                |row| row.get(0),
            )
            .expect("count orphan payloads");
        assert_eq!(orphans, 0, "startup migration should sweep orphans");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn finalize_bundle_writes_log_metrics_and_key_usage_together() {
        let (root, db_path) = temp_db_path("finalize-bundle");
        initialize_database(&db_path).expect("init database");

        let log_id = insert_test_log(&db_path, 1_000, "anthropic");
        let key_id: i64 = {
            let conn = open_db(&db_path).expect("open db");
            conn.query_row("SELECT id FROM api_keys WHERE is_wildcard = 1", [], |row| {
                row.get(0)
            })
            .expect("wildcard key")
        };
        let usage = UsageStats {
            input_tokens: 10,
            output_tokens: 5,
            cached_tokens: 2,
            cache_read_tokens: 3,
            cache_creation_tokens: 1,
            cache_write_30m_tokens: Some(1),
            cache_write_12h_tokens: None,
            reasoning_tokens: Some(2),
        };
        let update = RequestLogUpdate {
            latency_ms: Some(120),
            status_code: Some(200),
            input_tokens: Some(10),
            output_tokens: Some(5),
            ..RequestLogUpdate::default()
        };
        finalize_request_log_bundle(
            &db_path,
            &RequestLogFinalizeBundle {
                id: log_id,
                update: &update,
                endpoint: "anthropic",
                latency_ms: 120,
                usage: &usage,
                api_key_id: Some(key_id),
            },
        )
        .expect("finalize bundle");

        let conn = open_db(&db_path).expect("open db");
        let (status, input_tokens, output_tokens): (i64, i64, i64) = conn
            .query_row(
                "SELECT status_code, input_tokens, output_tokens FROM request_logs WHERE id = ?1",
                params![log_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("query request log");
        assert_eq!((status, input_tokens, output_tokens), (200, 10, 5));

        let (request_count, daily_input, daily_output, daily_latency): (i64, i64, i64, i64) = conn
            .query_row(
                "SELECT request_count, total_input_tokens, total_output_tokens, total_latency_ms
                 FROM daily_metrics WHERE date = ?1 AND endpoint = 'anthropic'",
                params![today_key()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .expect("query daily metrics");
        assert_eq!(
            (request_count, daily_input, daily_output, daily_latency),
            (1, 10, 5, 120)
        );

        let (key_requests, key_input, key_output): (i64, i64, i64) = conn
            .query_row(
                "SELECT request_count, total_input_tokens, total_output_tokens
                 FROM api_keys WHERE id = ?1",
                params![key_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("query api key usage");
        assert_eq!((key_requests, key_input, key_output), (1, 10, 5));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn finalize_bundle_rolls_back_all_writes_when_one_step_fails() {
        let (root, db_path) = temp_db_path("finalize-bundle-rollback");
        initialize_database(&db_path).expect("init database");

        let log_id = insert_test_log(&db_path, 1_000, "anthropic");
        let key_id: i64 = {
            let conn = open_db(&db_path).expect("open db");
            conn.query_row("SELECT id FROM api_keys WHERE is_wildcard = 1", [], |row| {
                row.get(0)
            })
            .expect("wildcard key")
        };
        {
            let conn = open_db(&db_path).expect("open db");
            conn.execute_batch(
                "CREATE TRIGGER fail_daily_metrics
                 BEFORE INSERT ON daily_metrics
                 BEGIN
                   SELECT RAISE(ABORT, 'forced telemetry failure');
                 END;",
            )
            .expect("create failure trigger");
        }

        let usage = UsageStats {
            input_tokens: 10,
            output_tokens: 5,
            ..UsageStats::default()
        };
        let update = RequestLogUpdate {
            latency_ms: Some(120),
            status_code: Some(200),
            input_tokens: Some(10),
            output_tokens: Some(5),
            ..RequestLogUpdate::default()
        };
        let result = finalize_request_log_bundle(
            &db_path,
            &RequestLogFinalizeBundle {
                id: log_id,
                update: &update,
                endpoint: "anthropic",
                latency_ms: 120,
                usage: &usage,
                api_key_id: Some(key_id),
            },
        );
        assert!(
            result.is_err(),
            "forced daily-metrics failure must propagate"
        );

        let conn = open_db(&db_path).expect("open db");
        let status: Option<i64> = conn
            .query_row(
                "SELECT status_code FROM request_logs WHERE id = ?1",
                params![log_id],
                |row| row.get(0),
            )
            .expect("query request log");
        assert_eq!(status, None, "request log update must roll back");

        let daily_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM daily_metrics", [], |row| row.get(0))
            .expect("count daily metrics");
        assert_eq!(daily_rows, 0, "daily metrics must roll back");

        let key_requests: i64 = conn
            .query_row(
                "SELECT COALESCE(request_count, 0) FROM api_keys WHERE id = ?1",
                params![key_id],
                |row| row.get(0),
            )
            .expect("query api key usage");
        assert_eq!(key_requests, 0, "api key usage must roll back");

        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod cost_probe {
    use super::*;
    use crate::storage::initialize_database;

    #[test]
    fn probe_cost_query_types() {
        let root = std::env::temp_dir().join("cc-gw2-cost-probe");
        std::fs::create_dir_all(&root).expect("create root");
        let db_path = root.join("gateway.db");
        let _ = std::fs::remove_file(&db_path);
        initialize_database(&db_path).expect("init");
        let id = insert_request_log(
            &db_path,
            &RequestLogInput {
                timestamp: 1,
                session_id: None,
                source_ip: None,
                client_kind: None,
                user_agent: None,
                endpoint: "openai".to_string(),
                provider: "mock".to_string(),
                model: "stub-model".to_string(),
                client_model: None,
                stream: false,
                api_key_id: None,
                api_key_name: None,
                api_key_value: None,
            },
        )
        .expect("insert");
        let _ = id;
        let conn = open_db(&db_path).unwrap();
        let sql = "SELECT model, provider, COUNT(*),
           SUM(input_tokens), SUM(output_tokens), SUM(cache_read_tokens), SUM(cache_creation_tokens)
         FROM request_logs GROUP BY model, provider";
        let mut stmt = conn.prepare(sql).unwrap();
        let col_names: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
        eprintln!("columns: {col_names:?}");
        let mut rows = stmt.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            for i in 0..7 {
                eprintln!("col {i} ({}) = {:?}", col_names[i], row.get_ref(i).unwrap());
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
