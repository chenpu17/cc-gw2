//! Bounded, streaming export of request logs into a ZIP archive.
//!
//! The admin export endpoint used to load up to 5000 fully-decoded records into
//! memory before building an in-memory ZIP. This module streams page by page
//! into a temporary ZIP file instead, with independent row and decompressed
//! payload byte budgets, and returns the finished file path for the caller to
//! serve and delete.
//!
//! Deliberately self-contained: it does not reuse `observability::export_logs`
//! or touch that module's connection/finalize paths.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};
use brotli::Decompressor;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params_from_iter};
use serde::Serialize;
use serde_json::{Map, Value};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use crate::observability::{LogPayload, LogQuery, LogRecord};

/// Maximum number of log rows a single export may request. Kept identical to
/// the previous export endpoint clamp so callers don't see more rows.
pub const EXPORT_MAX_ROWS: i64 = 5000;

/// Rows fetched per page while streaming the export. Bounds peak memory to one
/// page of decoded metadata plus at most one row's payload blobs.
pub const EXPORT_PAGE_SIZE: i64 = 200;

/// Hard cap on the decompressed size of a single payload field (4 MiB). Older
/// rows may contain larger payloads; those are truncated with a visible marker
/// instead of being decompressed without bound.
pub const EXPORT_PER_PAYLOAD_LIMIT_BYTES: usize = 4 * 1024 * 1024;

/// Default total decompressed payload budget for one export (64 MiB). Once
/// exhausted, remaining records are still exported as metadata with payloads
/// omitted, and the manifest records the budget hit.
pub const DEFAULT_EXPORT_TOTAL_PAYLOAD_BYTES: u64 = 64 * 1024 * 1024;

/// Default wall-clock budget for one export when `logExportTimeoutSeconds` is
/// not configured.
pub const DEFAULT_LOG_EXPORT_TIMEOUT_SECONDS: u32 = 60;

/// Marker appended to a payload field truncated by the export byte budget.
pub const EXPORT_TRUNCATED_MARKER: &str = "\n[cc-gw: payload truncated at 4 MiB export limit]\n";

const EXPORT_FORMAT_VERSION: u32 = 1;

/// Options for [`export_logs_to_zip`].
#[derive(Debug, Clone)]
pub struct ExportOptions {
    /// Requested row budget (clamped to `1..=EXPORT_MAX_ROWS`).
    pub limit: i64,
    /// Whether payload bodies are read and decompressed at all.
    pub include_payloads: bool,
    /// Total decompressed payload byte budget across the whole export.
    pub max_total_payload_bytes: u64,
    /// Extra top-level fields written into `logs.json` (for example
    /// `cost_currency`, which is a server-side pricing concern).
    pub root_fields: Map<String, Value>,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            limit: 1000,
            include_payloads: true,
            max_total_payload_bytes: DEFAULT_EXPORT_TOTAL_PAYLOAD_BYTES,
            root_fields: Map::new(),
        }
    }
}

/// Result of a completed export. The temporary ZIP file is deleted when this
/// value is dropped; read/serve it first, or use [`Self::remove_file`] to clean
/// up early. This makes cancellation and abandoned tasks clean up without
/// relying on the caller to run an explicit cleanup path.
#[derive(Debug)]
pub struct ExportOutcome {
    pub path: PathBuf,
    pub requested: i64,
    pub exported: usize,
    pub include_payloads: bool,
    pub payload_bytes: u64,
    pub payload_byte_budget_exhausted: bool,
    /// Number of payload fields truncated by the per-payload or total budget.
    pub truncated_payloads: usize,
    pub from: Option<i64>,
    pub to: Option<i64>,
}

impl ExportOutcome {
    /// Best-effort removal of the temporary archive.
    pub fn remove_file(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Drop for ExportOutcome {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Remove an export archive whose consumer was abandoned (for example after a
/// timeout). Returns the error unchanged when the export itself failed; the
/// temporary-file guard inside [`export_logs_to_zip`] already cleaned it up.
pub fn discard_abandoned_export(
    result: Result<ExportOutcome, String>,
    abandoned: &std::sync::atomic::AtomicBool,
) -> Result<ExportOutcome, String> {
    match result {
        Ok(outcome) if abandoned.load(Ordering::SeqCst) => {
            outcome.remove_file();
            Err("日志导出超时".to_string())
        }
        other => other,
    }
}

/// Stream matching log records into a temporary ZIP file.
///
/// `transform` is applied to each record's JSON value before it is written, so
/// the server can mask API keys and attach query-time costs without this core
/// module depending on pricing or key decryption.
pub fn export_logs_to_zip<F>(
    db_path: &Path,
    query: &LogQuery,
    options: &ExportOptions,
    mut transform: F,
) -> Result<ExportOutcome>
where
    F: FnMut(Value) -> Value,
{
    let requested = options.limit.clamp(1, EXPORT_MAX_ROWS);
    let (path, file) = create_temp_zip()?;
    let guard = TempZipGuard::new(path.clone());
    let mut zip = ZipWriter::new(file);

    let conn = crate::storage::open_connection(db_path)?;

    zip.start_file("logs.json", SimpleFileOptions::default())?;
    let exported_at = chrono::Utc::now().to_rfc3339();
    zip.write_all(b"{\"exportedAt\":")?;
    serde_json::to_writer(&mut zip, &Value::String(exported_at.clone()))?;
    write!(
        zip,
        ",\"limit\":{},\"includePayloads\":{},\"records\":[",
        requested, options.include_payloads
    )?;

    let mut exported = 0usize;
    // Keyset cursor (timestamp, id) instead of OFFSET: rows inserted while the
    // export runs cannot shift the window and duplicate/skip records.
    let mut cursor: Option<(i64, i64)> = None;
    let mut payload_budget = PayloadBudget::new(options.max_total_payload_bytes);
    let mut first_record = true;

    while exported < requested as usize {
        let page_limit = (requested as usize - exported).min(EXPORT_PAGE_SIZE as usize) as i64;
        let page = fetch_page(&conn, query, page_limit, cursor, options.include_payloads)?;
        let page_len = page.len();
        if page_len == 0 {
            break;
        }
        cursor = page
            .last()
            .map(|stored| (stored.record.timestamp, stored.record.id));
        for stored in page {
            let payload = if options.include_payloads {
                build_export_payload(stored.payload_blobs, &mut payload_budget)
            } else {
                None
            };
            let entry = ExportEntry {
                record: &stored.record,
                payload,
            };
            let value = transform(serde_json::to_value(entry)?);
            if !first_record {
                zip.write_all(b",")?;
            }
            first_record = false;
            serde_json::to_writer(&mut zip, &value)?;
            exported += 1;
        }
        if (page_len as i64) < page_limit {
            break;
        }
    }

    write!(
        zip,
        "],\"count\":{},\"payloadByteBudgetExhausted\":{}",
        exported, payload_budget.exhausted
    )?;
    for (key, value) in &options.root_fields {
        zip.write_all(b",")?;
        serde_json::to_writer(&mut zip, &Value::String(key.clone()))?;
        zip.write_all(b":")?;
        serde_json::to_writer(&mut zip, value)?;
    }
    zip.write_all(b"}")?;

    let manifest = ExportManifest {
        format_version: EXPORT_FORMAT_VERSION,
        generated_at: exported_at,
        requested,
        exported,
        include_payloads: options.include_payloads,
        payload_bytes: payload_budget.used,
        payload_byte_budget: options.max_total_payload_bytes,
        payload_byte_budget_exhausted: payload_budget.exhausted,
        truncated_payloads: payload_budget.truncated_fields,
        from: query.from,
        to: query.to,
        truncated_marker: EXPORT_TRUNCATED_MARKER.trim().to_string(),
    };
    zip.start_file("manifest.json", SimpleFileOptions::default())?;
    serde_json::to_writer(&mut zip, &manifest)?;
    let file = zip.finish()?;
    file.sync_all().context("failed to flush export archive")?;

    // Ownership transfers to the caller; the guard must not delete it on drop.
    std::mem::forget(guard);

    Ok(ExportOutcome {
        path,
        requested,
        exported,
        include_payloads: options.include_payloads,
        payload_bytes: payload_budget.used,
        payload_byte_budget_exhausted: payload_budget.exhausted,
        truncated_payloads: payload_budget.truncated_fields,
        from: query.from,
        to: query.to,
    })
}

#[derive(Serialize)]
struct ExportEntry<'a> {
    #[serde(flatten)]
    record: &'a LogRecord,
    #[serde(skip_serializing_if = "Option::is_none")]
    payload: Option<LogPayload>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportManifest {
    format_version: u32,
    generated_at: String,
    requested: i64,
    exported: usize,
    include_payloads: bool,
    payload_bytes: u64,
    payload_byte_budget: u64,
    payload_byte_budget_exhausted: bool,
    truncated_payloads: usize,
    from: Option<i64>,
    to: Option<i64>,
    truncated_marker: String,
}

/// Tracks the cross-record payload decompression budget.
struct PayloadBudget {
    limit: u64,
    used: u64,
    exhausted: bool,
    truncated_fields: usize,
}

impl PayloadBudget {
    fn new(limit: u64) -> Self {
        Self {
            limit,
            used: 0,
            exhausted: false,
            truncated_fields: 0,
        }
    }

    fn remaining(&self) -> u64 {
        self.limit.saturating_sub(self.used)
    }

    fn consume(&mut self, bytes: u64) {
        self.used = self.used.saturating_add(bytes);
        if self.used >= self.limit {
            self.exhausted = true;
        }
    }
}

type PayloadBlobs = (
    Option<Vec<u8>>,
    Option<Vec<u8>>,
    Option<Vec<u8>>,
    Option<Vec<u8>>,
    Option<Vec<u8>>,
    Option<Vec<u8>>,
);

struct StoredExportRow {
    record: LogRecord,
    payload_blobs: PayloadBlobs,
}

fn build_export_payload(blobs: PayloadBlobs, budget: &mut PayloadBudget) -> Option<LogPayload> {
    let (
        legacy_prompt,
        legacy_response,
        client_request,
        upstream_request,
        upstream_response,
        client_response,
    ) = blobs;

    let client_request = decode_payload_bounded(client_request, budget)
        .or_else(|| decode_payload_bounded(legacy_prompt, budget));
    let client_response = decode_payload_bounded(client_response, budget)
        .or_else(|| decode_payload_bounded(legacy_response, budget));
    let upstream_request = decode_payload_bounded(upstream_request, budget);
    let upstream_response = decode_payload_bounded(upstream_response, budget);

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

fn decode_payload_bounded(value: Option<Vec<u8>>, budget: &mut PayloadBudget) -> Option<String> {
    let value = value?;
    let remaining = budget.remaining();
    if remaining == 0 {
        budget.exhausted = true;
        return None;
    }
    let per_payload_limit = EXPORT_PER_PAYLOAD_LIMIT_BYTES.min(remaining as usize);
    let (mut text, truncated) = decompress_bounded(value, per_payload_limit);
    if truncated {
        text.push_str(EXPORT_TRUNCATED_MARKER);
        budget.truncated_fields += 1;
    }
    // Count only decoded body bytes against the budget; the marker is tiny and
    // deliberately excluded so the reported number is stable.
    budget.consume(
        (text.len()
            - if truncated {
                EXPORT_TRUNCATED_MARKER.len()
            } else {
                0
            }) as u64,
    );
    Some(text)
}

/// Decompress at most `limit` bytes. Brotli is attempted first; rows stored
/// before compression existed fall back to raw UTF-8 bytes.
fn decompress_bounded(value: Vec<u8>, limit: usize) -> (String, bool) {
    if value.is_empty() {
        return (String::new(), false);
    }
    let mut output = Vec::new();
    let mut reader = Decompressor::new(value.as_slice(), 4096);
    let read = (&mut reader)
        .take(limit as u64 + 1)
        .read_to_end(&mut output)
        .is_ok();
    if !read {
        output = value;
    }
    truncate_utf8(output, limit)
}

fn truncate_utf8(mut bytes: Vec<u8>, limit: usize) -> (String, bool) {
    let truncated = bytes.len() > limit;
    if truncated {
        let mut end = limit;
        while end > 0 && (bytes[end] & 0b1100_0000) == 0b1000_0000 {
            end -= 1;
        }
        bytes.truncate(end);
    }
    (String::from_utf8_lossy(&bytes).into_owned(), truncated)
}

fn fetch_page(
    conn: &Connection,
    query: &LogQuery,
    limit: i64,
    cursor: Option<(i64, i64)>,
    include_payloads: bool,
) -> Result<Vec<StoredExportRow>> {
    let (mut where_clause, mut params) = build_export_filters(query);
    if let Some((timestamp, id)) = cursor {
        let condition = "(l.timestamp < ? OR (l.timestamp = ? AND l.id < ?))";
        if where_clause.is_empty() {
            where_clause = format!("WHERE {condition}");
        } else {
            where_clause.push_str(&format!(" AND {condition}"));
        }
        params.push(SqlValue::Integer(timestamp));
        params.push(SqlValue::Integer(timestamp));
        params.push(SqlValue::Integer(id));
    }
    let (join, payload_columns) = if include_payloads {
        (
            "LEFT JOIN request_payloads p ON p.request_id = l.id",
            "p.prompt, p.response, p.client_request, p.upstream_request, p.upstream_response, p.client_response",
        )
    } else {
        ("", "NULL, NULL, NULL, NULL, NULL, NULL")
    };
    let sql = format!(
        "SELECT l.id, l.timestamp, l.session_id, l.endpoint, l.provider, l.model, l.client_model,
                l.stream, l.latency_ms, l.status_code, l.input_tokens, l.output_tokens,
                l.cached_tokens, l.cache_read_tokens, l.cache_creation_tokens,
                l.cache_write_30m_tokens, l.cache_write_12h_tokens, l.reasoning_tokens,
                l.ttft_ms, l.tpot_ms,
                l.error, l.error_source, l.error_detail, l.api_key_id, l.api_key_name,
                l.api_key_value, l.client_kind, l.user_agent,
                {payload_columns}
         FROM request_logs l
         {join}
         {where_clause}
         ORDER BY l.timestamp DESC, l.id DESC
         LIMIT ?"
    );
    params.push(SqlValue::Integer(limit));

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(params.iter()), |row| {
        Ok(StoredExportRow {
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
            payload_blobs: (
                row.get(28)?,
                row.get(29)?,
                row.get(30)?,
                row.get(31)?,
                row.get(32)?,
                row.get(33)?,
            ),
        })
    })?;
    let mut items = Vec::new();
    for row in rows {
        items.push(row?);
    }
    Ok(items)
}

/// Mirrors the filter semantics of the log list endpoint. Kept local because
/// the shared builder lives in `observability.rs`, which this module must not
/// modify.
fn build_export_filters(query: &LogQuery) -> (String, Vec<SqlValue>) {
    let mut conditions: Vec<String> = Vec::new();
    let mut params: Vec<SqlValue> = Vec::new();

    if let Some(provider) = &query.provider {
        conditions.push("l.provider = ?".to_string());
        params.push(SqlValue::Text(provider.clone()));
    }
    if let Some(endpoint) = &query.endpoint {
        conditions.push("l.endpoint = ?".to_string());
        params.push(SqlValue::Text(endpoint.clone()));
    }
    if let Some(client_kind) = &query.client_kind {
        conditions.push("l.client_kind = ?".to_string());
        params.push(SqlValue::Text(client_kind.clone()));
    }
    if let Some(model) = &query.model {
        conditions.push("(l.model = ? OR l.client_model = ?)".to_string());
        params.push(SqlValue::Text(model.clone()));
        params.push(SqlValue::Text(model.clone()));
    }
    if let Some(session) = &query.session {
        conditions.push("l.session_id = ?".to_string());
        params.push(SqlValue::Text(session.clone()));
    }
    if let Some(status) = &query.status {
        if status == "success" {
            conditions.push("l.status_code IS NOT NULL".to_string());
            conditions.push("l.status_code < 400".to_string());
            conditions.push("l.error IS NULL".to_string());
        } else if status == "error" {
            conditions.push("(l.error IS NOT NULL OR l.status_code >= 400)".to_string());
        }
    }
    if let Some(from) = query.from {
        conditions.push("l.timestamp >= ?".to_string());
        params.push(SqlValue::Integer(from));
    }
    if let Some(to) = query.to {
        conditions.push("l.timestamp <= ?".to_string());
        params.push(SqlValue::Integer(to));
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
        let pattern = format!("%{escaped}%");
        conditions.push(
            "(l.provider LIKE ? ESCAPE '\\' OR l.model LIKE ? ESCAPE '\\' OR \
             l.client_model LIKE ? ESCAPE '\\' OR l.session_id LIKE ? ESCAPE '\\' OR \
             l.error LIKE ? ESCAPE '\\' OR l.endpoint LIKE ? ESCAPE '\\')"
                .to_string(),
        );
        for _ in 0..6 {
            params.push(SqlValue::Text(pattern.clone()));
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
        conditions.push(format!("l.api_key_id IN ({placeholders})"));
        for api_key_id in api_key_ids {
            params.push(SqlValue::Integer(*api_key_id));
        }
    }

    let where_clause = if conditions.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conditions.join(" AND "))
    };
    (where_clause, params)
}

struct TempZipGuard {
    path: PathBuf,
}

impl TempZipGuard {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl Drop for TempZipGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn create_temp_zip() -> Result<(PathBuf, File)> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let nanos = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default();
    for _ in 0..16 {
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "cc-gw-logs-export-{}-{nanos}-{sequence}.zip",
            std::process::id()
        ));
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("failed to create temp export {}", path.display()));
            }
        }
    }
    bail!("failed to allocate a unique temporary export file")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observability::{
        LogPayloadUpdate, RequestLogInput, insert_request_log, upsert_request_payload,
    };
    use crate::storage::initialize_database;

    fn test_root(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-export-tests-{label}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        root
    }

    fn seed(db_path: &Path, count: usize, payload_size: usize) {
        let now = chrono::Utc::now().timestamp_millis();
        let big = "x".repeat(payload_size);
        for index in 0..count {
            let log_id = insert_request_log(
                db_path,
                &RequestLogInput {
                    timestamp: now + index as i64,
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
                db_path,
                log_id,
                &LogPayloadUpdate {
                    client_response: Some(&big),
                    ..LogPayloadUpdate::default()
                },
            )
            .expect("upsert payload");
        }
    }

    fn read_zip(path: &Path) -> (Value, Value) {
        let file = File::open(path).expect("open zip");
        let mut archive = zip::ZipArchive::new(file).expect("zip archive");
        let mut logs = String::new();
        archive
            .by_name("logs.json")
            .expect("logs.json")
            .read_to_string(&mut logs)
            .expect("read logs.json");
        let mut manifest = String::new();
        archive
            .by_name("manifest.json")
            .expect("manifest.json")
            .read_to_string(&mut manifest)
            .expect("read manifest.json");
        (
            serde_json::from_str(&logs).expect("parse logs.json"),
            serde_json::from_str(&manifest).expect("parse manifest.json"),
        )
    }

    fn query() -> LogQuery {
        LogQuery::default()
    }

    #[test]
    fn export_respects_row_and_byte_budgets_with_manifest() {
        let root = test_root("budgets");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init db");
        seed(&db_path, 3, 2048);

        let row_limited = export_logs_to_zip(
            &db_path,
            &query(),
            &ExportOptions {
                limit: 2,
                max_total_payload_bytes: DEFAULT_EXPORT_TOTAL_PAYLOAD_BYTES,
                ..ExportOptions::default()
            },
            |value| value,
        )
        .expect("row limited export");
        assert_eq!(row_limited.exported, 2);
        let (logs, manifest) = read_zip(&row_limited.path);
        assert_eq!(logs["records"].as_array().expect("records").len(), 2);
        assert_eq!(logs["count"].as_u64(), Some(2));
        assert_eq!(manifest["exported"].as_u64(), Some(2));
        row_limited.remove_file();

        let byte_limited = export_logs_to_zip(
            &db_path,
            &query(),
            &ExportOptions {
                limit: 3,
                max_total_payload_bytes: 1024,
                ..ExportOptions::default()
            },
            |value| value,
        )
        .expect("byte limited export");
        assert_eq!(byte_limited.exported, 3);
        assert!(byte_limited.payload_bytes <= 1024);
        assert!(byte_limited.payload_byte_budget_exhausted);
        assert!(byte_limited.truncated_payloads >= 1);
        let (logs, manifest) = read_zip(&byte_limited.path);
        assert_eq!(logs["records"].as_array().expect("records").len(), 3);
        assert_eq!(manifest["payloadByteBudgetExhausted"].as_bool(), Some(true));
        byte_limited.remove_file();

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn export_can_omit_payloads_and_is_still_a_valid_zip() {
        let root = test_root("metadata-only");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init db");
        seed(&db_path, 1, 4096);

        let outcome = export_logs_to_zip(
            &db_path,
            &query(),
            &ExportOptions {
                limit: 10,
                include_payloads: false,
                ..ExportOptions::default()
            },
            |value| value,
        )
        .expect("metadata export");
        let (logs, manifest) = read_zip(&outcome.path);
        let records = logs["records"].as_array().expect("records");
        assert_eq!(records.len(), 1);
        assert!(records[0].get("payload").is_none());
        assert_eq!(manifest["includePayloads"].as_bool(), Some(false));
        assert_eq!(manifest["payloadBytes"].as_u64(), Some(0));
        outcome.remove_file();

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn export_empty_result_produces_valid_zip_with_manifest() {
        let root = test_root("empty");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init db");

        let outcome =
            export_logs_to_zip(&db_path, &query(), &ExportOptions::default(), |value| value)
                .expect("empty export");
        assert_eq!(outcome.exported, 0);
        let (logs, manifest) = read_zip(&outcome.path);
        assert_eq!(logs["count"].as_u64(), Some(0));
        assert!(logs["records"].as_array().expect("records").is_empty());
        assert_eq!(manifest["exported"].as_u64(), Some(0));
        outcome.remove_file();

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn export_truncates_oversized_single_payload_with_marker() {
        let root = test_root("per-payload");
        let db_path = root.join("gateway.db");
        initialize_database(&db_path).expect("init db");
        seed(&db_path, 1, EXPORT_PER_PAYLOAD_LIMIT_BYTES + 1024);

        let outcome = export_logs_to_zip(
            &db_path,
            &query(),
            &ExportOptions {
                limit: 1,
                ..ExportOptions::default()
            },
            |value| value,
        )
        .expect("per payload export");
        let (logs, _manifest) = read_zip(&outcome.path);
        let payload = logs["records"][0]["payload"]["client_response"]
            .as_str()
            .expect("client_response payload");
        assert!(payload.ends_with(EXPORT_TRUNCATED_MARKER));
        assert!(payload.len() <= EXPORT_PER_PAYLOAD_LIMIT_BYTES + EXPORT_TRUNCATED_MARKER.len());
        assert_eq!(outcome.truncated_payloads, 1);
        outcome.remove_file();

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn abandoned_export_is_removed() {
        let root = test_root("abandoned");
        let path = root.join("cc-gw-test-export.zip");
        std::fs::write(&path, b"zip").expect("write temp file");
        let outcome = ExportOutcome {
            path: path.clone(),
            requested: 0,
            exported: 0,
            include_payloads: false,
            payload_bytes: 0,
            payload_byte_budget_exhausted: false,
            truncated_payloads: 0,
            from: None,
            to: None,
        };
        let abandoned = std::sync::atomic::AtomicBool::new(true);
        let result = discard_abandoned_export(Ok(outcome), &abandoned);
        assert!(result.is_err());
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
