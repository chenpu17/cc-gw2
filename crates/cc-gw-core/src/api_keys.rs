//! API key storage and the local encryption key that protects stored secrets.
//!
//! `~/.cc-gw/encryption.key` is the AES-256-GCM key for `api_keys.key_ciphertext`
//! and the `api_key_value` column in request logs. Its lifecycle is deliberately
//! conservative:
//!
//! - An existing file is never overwritten, even when it is empty, truncated,
//!   malformed, or unreadable. Regenerating it would make every historical
//!   ciphertext permanently undecryptable.
//! - First-time creation uses `create_new` (plus `fsync`) so concurrent starts
//!   converge on one key; the loser of the race reads the winner's file.
//! - Decryption never creates a key. A missing key store is reported explicitly
//!   rather than silently treated as "no secret configured".
//! - On Unix the key file is `0600` and a newly created home directory is
//!   `0700`.
//!
//! Backup/restore: copy `encryption.key` together with `data/gateway.db` (for
//! example `tar` the whole `~/.cc-gw` directory while the gateway is stopped).
//! Restoring the database without this file leaves API key hashes usable for
//! authentication but makes stored ciphertext unrecoverable. There is no
//! automatic rotation; replacing the file invalidates old ciphertext, so rotate
//! only through an explicit re-encryption migration. The key itself is never
//! logged, exported, or included in error messages.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{AeadInPlace, KeyInit},
};
use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rand::RngCore;
use rusqlite::{Connection, OptionalExtension, Row, params, types::ValueRef};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::events::{RecordEventInput, record_event};
use crate::observability::UsageStats;

const KEY_PREFIX: &str = "sk-ccgw-";
const WILDCARD_HASH: &str = "*";

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeyListItem {
    pub id: i64,
    pub name: String,
    pub description: Option<String>,
    pub masked_key: Option<String>,
    pub is_wildcard: bool,
    pub enabled: bool,
    pub created_at: Option<String>,
    pub last_used_at: Option<String>,
    pub request_count: i64,
    pub total_input_tokens: i64,
    pub total_output_tokens: i64,
    pub allowed_endpoints: Option<Vec<String>>,
    pub max_concurrency: Option<i64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateApiKeyResult {
    pub id: i64,
    pub key: String,
    pub name: String,
    pub description: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct ResolvedApiKey {
    pub id: i64,
    pub name: String,
    pub is_wildcard: bool,
    pub provided_key: String,
    pub max_concurrency: Option<i64>,
}

#[derive(Debug, Clone, Copy)]
pub enum AuthFailureCode {
    Missing,
    Invalid,
    Disabled,
    Forbidden,
}

#[derive(Debug)]
pub struct ApiKeyError {
    pub message: String,
    pub code: AuthFailureCode,
}

impl std::fmt::Display for ApiKeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ApiKeyError {}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeyOverviewMetrics {
    pub total_keys: i64,
    pub enabled_keys: i64,
    pub active_keys: i64,
    pub range_days: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeyUsageMetric {
    pub api_key_id: Option<i64>,
    pub api_key_name: Option<String>,
    pub requests: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    // Additive columns aligning the api-key tab with the other
    // usage-distribution tabs; older consumers ignore the extra keys.
    pub cache_read_tokens: i64,
    pub cache_creation_tokens: i64,
    pub avg_latency_ms: i64,
    pub last_used_at: Option<String>,
    /// 该密钥行已计价部分成本和（展示货币）；全未计价为 null。
    pub cost: Option<f64>,
    pub unpriced_requests: i64,
}

fn open_db(db_path: &Path) -> Result<Connection> {
    // Shared helper: enables `foreign_keys` on every connection plus the busy
    // timeout and WAL-friendly synchronous mode.
    crate::storage::open_connection(db_path)
}

fn to_iso_or_null(value: Option<i64>) -> Option<String> {
    let ts = value?;
    if ts <= 0 {
        return None;
    }
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ts).map(|dt| dt.to_rfc3339())
}

fn normalize_timestamp_text(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&chrono::Utc).to_rfc3339());
    }

    if let Ok(number) = trimmed.parse::<i64>() {
        return to_iso_or_null(Some(number));
    }

    if let Ok(number) = trimmed.parse::<f64>() {
        return to_iso_or_null(Some(number as i64));
    }

    Some(trimmed.to_string())
}

fn row_timestamp_to_iso(row: &Row<'_>, index: usize) -> rusqlite::Result<Option<String>> {
    match row.get_ref(index)? {
        ValueRef::Null => Ok(None),
        ValueRef::Integer(value) => Ok(to_iso_or_null(Some(value))),
        ValueRef::Real(value) => Ok(to_iso_or_null(Some(value as i64))),
        ValueRef::Text(value) => Ok(normalize_timestamp_text(&String::from_utf8_lossy(value))),
        ValueRef::Blob(_) => Ok(None),
    }
}

fn hash_key(value: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(value.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn mask_key(prefix: Option<&str>, suffix: Option<&str>) -> String {
    match (prefix, suffix) {
        (None, None) => "********".to_string(),
        _ => format!("{}****{}", prefix.unwrap_or(""), suffix.unwrap_or("")),
    }
}

pub fn mask_revealed_key(value: &str) -> String {
    let prefix: String = value.chars().take(6).collect();
    let suffix: String = value
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{prefix}****{suffix}")
}

fn parse_allowed_endpoints(raw: Option<&str>) -> Option<Vec<String>> {
    let raw = raw?;
    let parsed = serde_json::from_str::<Vec<String>>(raw).ok()?;
    let values = parsed
        .into_iter()
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .fold(Vec::<String>::new(), |mut acc, item| {
            if !acc.contains(&item) {
                acc.push(item);
            }
            acc
        });
    if values.is_empty() {
        None
    } else {
        Some(values)
    }
}

pub fn normalize_allowed_endpoints(value: Option<Vec<String>>) -> Result<Option<Vec<String>>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let mut normalized = Vec::new();
    for raw in value {
        let endpoint = raw.trim();
        if endpoint.is_empty() {
            bail!("allowedEndpoints must not contain empty endpoint IDs");
        }
        if !normalized.iter().any(|item| item == endpoint) {
            normalized.push(endpoint.to_string());
        }
    }
    Ok(if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    })
}

const ENCRYPTION_KEY_LEN: usize = 32;
/// A concurrent first start can create the file and still be writing it when
/// this process reads it. Empty reads are retried briefly instead of being
/// mistaken for a corrupt file (or, worse, replaced with a fresh key).
const EMPTY_READ_RETRIES: usize = 50;
const EMPTY_READ_RETRY_DELAY: Duration = Duration::from_millis(10);

fn encryption_key_path(home_dir: &Path) -> PathBuf {
    home_dir.join("encryption.key")
}

fn decode_key_content(content: &str) -> Option<[u8; ENCRYPTION_KEY_LEN]> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Ok(decoded) = STANDARD.decode(trimmed) {
        if decoded.len() == ENCRYPTION_KEY_LEN {
            let mut key = [0u8; ENCRYPTION_KEY_LEN];
            key.copy_from_slice(&decoded);
            return Some(key);
        }
    }

    if trimmed.len() == 64 && trimmed.chars().all(|ch| ch.is_ascii_hexdigit()) {
        let mut key = [0u8; ENCRYPTION_KEY_LEN];
        for (index, slot) in key.iter_mut().enumerate() {
            let start = index * 2;
            let end = start + 2;
            *slot = u8::from_str_radix(&trimmed[start..end], 16).ok()?;
        }
        return Some(key);
    }

    if trimmed.len() == ENCRYPTION_KEY_LEN {
        let bytes = trimmed.as_bytes();
        let mut key = [0u8; ENCRYPTION_KEY_LEN];
        key.copy_from_slice(bytes);
        return Some(key);
    }

    None
}

/// Accept the formats `encryption.key` has used historically: base64 text,
/// 64-character hex, or 32 raw bytes (which need not be valid UTF-8).
fn decode_key_bytes(bytes: &[u8]) -> Option<[u8; ENCRYPTION_KEY_LEN]> {
    if bytes.len() == ENCRYPTION_KEY_LEN {
        let mut key = [0u8; ENCRYPTION_KEY_LEN];
        key.copy_from_slice(bytes);
        return Some(key);
    }
    let text = std::str::from_utf8(bytes).ok()?;
    decode_key_content(text)
}

/// Load the encryption key, creating one only when the file is clearly absent.
///
/// Read, permission, and parse failures are returned as errors and leave the
/// existing file untouched. This is what keeps historical ciphertext readable
/// after an accidental `chmod 000`, disk hiccup, or truncated write.
fn load_or_init_encryption_key(home_dir: &Path) -> Result<[u8; ENCRYPTION_KEY_LEN]> {
    let path = encryption_key_path(home_dir);
    match fs::read(&path) {
        Ok(_) => read_existing_encryption_key(&path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let candidate = generate_encryption_key();
            match write_encryption_key(&path, &candidate) {
                Ok(()) => Ok(candidate),
                // Another process created the file between read and write:
                // reuse the winner instead of overwriting it.
                Err(write_error) if write_error.kind() == std::io::ErrorKind::AlreadyExists => {
                    read_existing_encryption_key(&path)
                }
                Err(write_error) => Err(write_error).with_context(|| {
                    format!(
                        "failed to write encryption key file {}; existing ciphertext was not touched",
                        path.display()
                    )
                }),
            }
        }
        Err(error) => Err(error).with_context(|| {
            format!(
                "failed to read encryption key file {}; refusing to regenerate it because \
                 stored API key ciphertext depends on this key; restore the file from backup",
                path.display()
            )
        }),
    }
}

/// Read-only variant used by decryption. A missing key store is an explicit
/// error: it must never trigger generation, because the ciphertext being
/// decrypted was produced by the old key.
fn load_encryption_key(home_dir: &Path) -> Result<[u8; ENCRYPTION_KEY_LEN]> {
    let path = encryption_key_path(home_dir);
    match fs::read(&path) {
        Ok(_) => read_existing_encryption_key(&path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => bail!(
            "encryption key file {} is missing; stored secrets cannot be decrypted without it; \
             restore the file from backup",
            path.display()
        ),
        Err(error) => Err(error).with_context(|| {
            format!(
                "failed to read encryption key file {}; stored secrets cannot be decrypted without it",
                path.display()
            )
        }),
    }
}

fn read_existing_encryption_key(path: &Path) -> Result<[u8; ENCRYPTION_KEY_LEN]> {
    for attempt in 0..=EMPTY_READ_RETRIES {
        let bytes = fs::read(path).with_context(|| {
            format!(
                "failed to read encryption key file {}; refusing to regenerate it because \
                 stored API key ciphertext depends on this key; restore the file from backup",
                path.display()
            )
        })?;
        if !bytes.is_empty() {
            let key = decode_key_bytes(&bytes).ok_or_else(|| {
                anyhow!(
                    "invalid encryption key file {}; expected base64, 64-character hex, or 32 \
                     raw bytes; refusing to overwrite the existing file because stored API key \
                     ciphertext depends on this key; restore the file from backup",
                    path.display()
                )
            })?;
            restrict_key_file_permissions(path)?;
            return Ok(key);
        }
        if attempt < EMPTY_READ_RETRIES {
            std::thread::sleep(EMPTY_READ_RETRY_DELAY);
        }
    }
    bail!(
        "encryption key file {} is empty; refusing to overwrite the existing file because \
         stored API key ciphertext depends on this key; restore the file from backup",
        path.display()
    )
}

/// `create_new` is the cross-platform concurrency primitive: it fails with
/// `AlreadyExists` instead of truncating a key another process just wrote.
/// The file is synced before returning so a concurrent reader never observes
/// an empty file once the writer is done.
fn write_encryption_key(path: &Path, key: &[u8; ENCRYPTION_KEY_LEN]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        ensure_private_home_dir(parent)?;
    }
    let encoded = STANDARD.encode(key);

    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(encoded.as_bytes())?;
    file.sync_all()
}

/// Create the gateway home directory with owner-only permissions when this
/// process is the one creating it. Existing directories keep their mode; the
/// key file itself is tightened separately.
fn ensure_private_home_dir(home_dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(home_dir)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(home_dir)
    }
}

#[cfg(unix)]
fn restrict_key_file_permissions(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(path)
        .with_context(|| format!("failed to inspect encryption key file {}", path.display()))?
        .permissions()
        .mode()
        & 0o777;
    if mode & 0o077 != 0 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).with_context(|| {
            format!(
                "failed to restrict encryption key file {} to owner-only permissions",
                path.display()
            )
        })?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn restrict_key_file_permissions(_path: &Path) -> Result<()> {
    Ok(())
}

fn generate_encryption_key() -> [u8; ENCRYPTION_KEY_LEN] {
    let mut key = [0u8; ENCRYPTION_KEY_LEN];
    rand::rng().fill_bytes(&mut key);
    key
}

pub fn encrypt_secret(home_dir: &Path, value: &str) -> Result<String> {
    let key = load_or_init_encryption_key(home_dir)?;
    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|_| anyhow!("failed to initialize encryption cipher"))?;
    let mut iv = [0u8; 12];
    rand::rng().fill_bytes(&mut iv);
    let mut buffer = value.as_bytes().to_vec();
    let tag = cipher
        .encrypt_in_place_detached(Nonce::from_slice(&iv), b"", &mut buffer)
        .map_err(|_| anyhow!("failed to encrypt secret"))?;
    Ok(STANDARD.encode([iv.to_vec(), tag.to_vec(), buffer].concat()))
}

/// Decrypt a stored secret while keeping "key store unavailable" distinct from
/// "this payload cannot be decrypted with the current key".
///
/// `Ok(None)` means the ciphertext is malformed or authentication failed.
/// `Err` means the key file is missing, unreadable, or corrupt; callers that
/// surface this to users must not present it as "no secret configured".
pub fn try_decrypt_secret(home_dir: &Path, payload: &str) -> Result<Option<String>> {
    let key = load_encryption_key(home_dir)?;
    Ok(decrypt_secret_with_key(&key, payload))
}

/// Best-effort variant for log previews and other non-critical call sites. It
/// never creates the key file.
pub fn decrypt_secret(home_dir: &Path, payload: &str) -> Option<String> {
    try_decrypt_secret(home_dir, payload).ok().flatten()
}

fn decrypt_secret_with_key(key: &[u8; ENCRYPTION_KEY_LEN], payload: &str) -> Option<String> {
    let buffer = STANDARD.decode(payload).ok()?;
    if buffer.len() <= 28 {
        return None;
    }
    let cipher = Aes256Gcm::new_from_slice(key).ok()?;
    let (iv, tail) = buffer.split_at(12);
    let (tag, ciphertext) = tail.split_at(16);
    let mut data = ciphertext.to_vec();
    let tag = aes_gcm::Tag::from_slice(tag);
    cipher
        .decrypt_in_place_detached(Nonce::from_slice(iv), b"", &mut data, tag)
        .ok()?;
    String::from_utf8(data).ok()
}

fn generate_key() -> String {
    let mut raw = [0u8; 24];
    rand::rng().fill_bytes(&mut raw);
    format!(
        "{KEY_PREFIX}{}",
        STANDARD
            .encode(raw)
            .replace('+', "-")
            .replace('/', "_")
            .replace('=', "")
    )
}

fn record_audit_log(
    conn: &Connection,
    api_key_id: Option<i64>,
    api_key_name: Option<&str>,
    operation: &str,
    details: Option<&str>,
    ip_address: Option<&str>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO api_key_audit_logs (
            api_key_id, api_key_name, operation, operator, details, ip_address, created_at
         ) VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6)",
        params![
            api_key_id,
            api_key_name,
            operation,
            details,
            ip_address,
            chrono::Utc::now().to_rfc3339()
        ],
    )?;
    Ok(())
}

fn record_management_event(
    db_path: &Path,
    event_type: &str,
    title: &str,
    message: &str,
    api_key_id: Option<i64>,
    api_key_name: Option<&str>,
    ip_address: Option<&str>,
) {
    let _ = record_event(
        db_path,
        &RecordEventInput {
            event_type: event_type.to_string(),
            level: Some("info".to_string()),
            source: Some("api-keys".to_string()),
            title: Some(title.to_string()),
            message: Some(message.to_string()),
            ip_address: ip_address.map(ToString::to_string),
            api_key_id,
            api_key_name: api_key_name.map(ToString::to_string),
            ..RecordEventInput::default()
        },
    );
}

pub fn list_api_keys(db_path: &Path) -> Result<Vec<ApiKeyListItem>> {
    let conn = open_db(db_path)?;
    let mut stmt = conn.prepare(
        "SELECT id, name, description, key_prefix, key_suffix, is_wildcard, enabled,
                created_at, last_used_at, request_count, total_input_tokens, total_output_tokens,
                allowed_endpoints, max_concurrency
         FROM api_keys
         ORDER BY is_wildcard DESC, created_at DESC",
    )?;
    let rows = stmt.query_map([], |row| {
        let allowed_endpoints: Option<String> = row.get(12)?;
        Ok(ApiKeyListItem {
            id: row.get(0)?,
            name: row.get(1)?,
            description: row.get(2)?,
            masked_key: if row.get::<_, i64>(5)? != 0 {
                None
            } else {
                Some(mask_key(
                    row.get::<_, Option<String>>(3)?.as_deref(),
                    row.get::<_, Option<String>>(4)?.as_deref(),
                ))
            },
            is_wildcard: row.get::<_, i64>(5)? != 0,
            enabled: row.get::<_, i64>(6)? != 0,
            created_at: row_timestamp_to_iso(row, 7)?,
            last_used_at: row_timestamp_to_iso(row, 8)?,
            request_count: row.get::<_, Option<i64>>(9)?.unwrap_or(0),
            total_input_tokens: row.get::<_, Option<i64>>(10)?.unwrap_or(0),
            total_output_tokens: row.get::<_, Option<i64>>(11)?.unwrap_or(0),
            allowed_endpoints: parse_allowed_endpoints(allowed_endpoints.as_deref()),
            max_concurrency: row.get::<_, Option<i64>>(13)?,
        })
    })?;

    let mut items = Vec::new();
    for row in rows {
        items.push(row?);
    }
    Ok(items)
}

/// Whether the built-in wildcard API key exists and is enabled. Used by the
/// startup security check; returns `false` when no wildcard row is present.
pub fn wildcard_key_enabled(db_path: &Path) -> Result<bool> {
    let conn = open_db(db_path)?;
    let enabled: Option<i64> = conn
        .query_row(
            "SELECT enabled FROM api_keys WHERE is_wildcard = 1 LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(enabled.map(|value| value != 0).unwrap_or(false))
}

pub fn create_api_key(
    db_path: &Path,
    home_dir: &Path,
    name: &str,
    description: Option<&str>,
    allowed_endpoints: Option<Vec<String>>,
    max_concurrency: Option<i64>,
    ip_address: Option<&str>,
) -> Result<CreateApiKeyResult> {
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() {
        bail!("Name is required");
    }
    if trimmed_name.len() > 100 {
        bail!("Name too long (max 100 characters)");
    }

    let description = description.map(str::trim).filter(|value| !value.is_empty());
    if description.is_some_and(|value| value.len() > 500) {
        bail!("Description too long (max 500 characters)");
    }

    let normalized_endpoints = normalize_allowed_endpoints(allowed_endpoints)?;
    let serialized_endpoints = normalized_endpoints
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;

    let key = generate_key();
    let key_hash = hash_key(&key);
    let created_at = chrono::Utc::now().timestamp_millis();
    let encrypted = encrypt_secret(home_dir, &key)?;
    let prefix: String = key.chars().take(6).collect();
    let suffix: String = key
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();

    let conn = open_db(db_path)?;
    conn.execute(
        "INSERT INTO api_keys (
            name, description, key_hash, key_ciphertext, key_prefix, key_suffix, is_wildcard,
            enabled, created_at, updated_at, allowed_endpoints, max_concurrency
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 1, ?7, ?7, ?8, ?9)",
        params![
            trimmed_name,
            description,
            key_hash,
            encrypted,
            prefix,
            suffix,
            created_at,
            serialized_endpoints,
            max_concurrency
        ],
    )?;
    let id = conn.last_insert_rowid();
    record_audit_log(
        &conn,
        Some(id),
        Some(trimmed_name),
        "create",
        None,
        ip_address,
    )?;
    record_management_event(
        db_path,
        "api_key_created",
        "API key created",
        &format!("Created API key {trimmed_name}"),
        Some(id),
        Some(trimmed_name),
        ip_address,
    );

    Ok(CreateApiKeyResult {
        id,
        key,
        name: trimmed_name.to_string(),
        description: description.map(ToString::to_string),
        created_at: chrono::DateTime::<chrono::Utc>::from_timestamp_millis(created_at)
            .unwrap_or_else(chrono::Utc::now)
            .to_rfc3339(),
    })
}

pub fn update_api_key_settings(
    db_path: &Path,
    id: i64,
    enabled: Option<bool>,
    allowed_endpoints: Option<Option<Vec<String>>>,
    max_concurrency: Option<Option<i64>>,
    ip_address: Option<&str>,
) -> Result<()> {
    let conn = open_db(db_path)?;
    let existing = conn
        .query_row(
            "SELECT id, name, is_wildcard FROM api_keys WHERE id = ?1",
            params![id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)? != 0,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| anyhow!("API key not found"))?;

    let mut clauses = Vec::new();
    let mut values: Vec<rusqlite::types::Value> = Vec::new();

    if let Some(enabled) = enabled {
        clauses.push("enabled = ?");
        values.push((if enabled { 1 } else { 0 }).into());
    }

    if let Some(allowed_endpoints) = allowed_endpoints {
        if existing.2 {
            bail!("Cannot set endpoint restrictions on wildcard key");
        }
        let normalized = normalize_allowed_endpoints(allowed_endpoints)?;
        clauses.push("allowed_endpoints = ?");
        values.push(
            normalized
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?
                .into(),
        );
        let details = serde_json::json!({ "allowedEndpoints": normalized }).to_string();
        record_audit_log(
            &conn,
            Some(existing.0),
            Some(existing.1.as_str()),
            "update_endpoints",
            Some(&details),
            ip_address,
        )?;
        record_management_event(
            db_path,
            "api_key_endpoints_updated",
            "API key endpoints updated",
            &format!("Updated allowed endpoints for {}", existing.1),
            Some(existing.0),
            Some(existing.1.as_str()),
            ip_address,
        );
    }

    if let Some(max_concurrency) = max_concurrency {
        clauses.push("max_concurrency = ?");
        values.push(max_concurrency.into());
        let details = serde_json::json!({ "maxConcurrency": max_concurrency }).to_string();
        record_audit_log(
            &conn,
            Some(existing.0),
            Some(existing.1.as_str()),
            "update_max_concurrency",
            Some(&details),
            ip_address,
        )?;
        record_management_event(
            db_path,
            "api_key_max_concurrency_updated",
            "API key max concurrency updated",
            &format!("Updated max concurrency for {}", existing.1),
            Some(existing.0),
            Some(existing.1.as_str()),
            ip_address,
        );
    }

    if clauses.is_empty() {
        bail!("At least one of enabled, allowedEndpoints or maxConcurrency is required");
    }

    if enabled.is_some() {
        record_audit_log(
            &conn,
            Some(existing.0),
            Some(existing.1.as_str()),
            if enabled == Some(true) {
                "enable"
            } else {
                "disable"
            },
            None,
            ip_address,
        )?;
        record_management_event(
            db_path,
            if enabled == Some(true) {
                "api_key_enabled"
            } else {
                "api_key_disabled"
            },
            if enabled == Some(true) {
                "API key enabled"
            } else {
                "API key disabled"
            },
            &format!(
                "{} API key {}",
                if enabled == Some(true) {
                    "Enabled"
                } else {
                    "Disabled"
                },
                existing.1
            ),
            Some(existing.0),
            Some(existing.1.as_str()),
            ip_address,
        );
    }

    clauses.push("updated_at = ?");
    values.push(chrono::Utc::now().timestamp_millis().into());
    values.push(id.into());
    let sql = format!("UPDATE api_keys SET {} WHERE id = ?", clauses.join(", "));
    conn.execute(&sql, rusqlite::params_from_iter(values.iter()))?;
    Ok(())
}

pub fn delete_api_key(db_path: &Path, id: i64, ip_address: Option<&str>) -> Result<()> {
    let conn = open_db(db_path)?;
    let existing = conn
        .query_row(
            "SELECT id, name, is_wildcard FROM api_keys WHERE id = ?1",
            params![id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)? != 0,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| anyhow!("API key not found"))?;

    if existing.2 {
        bail!("Cannot delete wildcard key");
    }

    // Record the audit trail *before* removing the row. `api_key_audit_logs`
    // references `api_keys` with ON DELETE SET NULL, so an insert after the
    // delete would hit `FOREIGN KEY constraint failed` and answer 400 even
    // though the key was already gone.
    record_audit_log(
        &conn,
        Some(existing.0),
        Some(existing.1.as_str()),
        "delete",
        None,
        ip_address,
    )?;
    record_management_event(
        db_path,
        "api_key_deleted",
        "API key deleted",
        &format!("Deleted API key {}", existing.1),
        Some(existing.0),
        Some(existing.1.as_str()),
        ip_address,
    );
    conn.execute("DELETE FROM api_keys WHERE id = ?1", params![id])?;
    Ok(())
}

pub fn reveal_api_key(db_path: &Path, home_dir: &Path, id: i64) -> Result<Option<String>> {
    let conn = open_db(db_path)?;
    let row = conn
        .query_row(
            "SELECT key_ciphertext, is_wildcard FROM api_keys WHERE id = ?1",
            params![id],
            |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, i64>(1)? != 0)),
        )
        .optional()?;

    let Some((ciphertext, is_wildcard)) = row else {
        return Ok(None);
    };
    if is_wildcard {
        return Ok(None);
    }
    let Some(ciphertext) = ciphertext else {
        return Ok(None);
    };

    match try_decrypt_secret(home_dir, &ciphertext) {
        Ok(Some(value)) => Ok(Some(value)),
        Ok(None) => Err(anyhow!(
            "stored ciphertext for API key {id} could not be decrypted with the current \
             encryption key; restore the matching encryption.key from backup"
        )),
        Err(error) => Err(error.context(format!(
            "cannot reveal API key {id} because the encryption key store is unavailable"
        ))),
    }
}

pub fn resolve_api_key(
    db_path: &Path,
    provided_raw: Option<&str>,
    endpoint_id: Option<&str>,
    ip_address: Option<&str>,
    user_agent: Option<&str>,
) -> std::result::Result<ResolvedApiKey, ApiKeyError> {
    let conn = open_db(db_path).map_err(|error| ApiKeyError {
        message: error.to_string(),
        code: AuthFailureCode::Invalid,
    })?;
    let wildcard = conn
        .query_row(
            "SELECT id, name, enabled, max_concurrency FROM api_keys WHERE is_wildcard = 1 LIMIT 1",
            [],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)? != 0,
                    row.get::<_, Option<i64>>(3)?,
                ))
            },
        )
        .optional()
        .map_err(|error| ApiKeyError {
            message: error.to_string(),
            code: AuthFailureCode::Invalid,
        })?;

    let provided = provided_raw.unwrap_or_default().trim().to_string();
    if provided.is_empty() {
        if let Some((id, name, true, max_concurrency)) = wildcard {
            return Ok(ResolvedApiKey {
                id,
                name,
                is_wildcard: true,
                provided_key: String::new(),
                max_concurrency,
            });
        }
        let _ = record_event(
            db_path,
            &RecordEventInput {
                event_type: "api_key_auth_failure".to_string(),
                level: Some("warn".to_string()),
                source: Some("auth".to_string()),
                title: Some("API key missing".to_string()),
                message: Some("Request rejected because no API key was provided".to_string()),
                endpoint: endpoint_id.map(ToString::to_string),
                ip_address: ip_address.map(ToString::to_string),
                user_agent: user_agent.map(ToString::to_string),
                details: Some(serde_json::json!({ "reason": "missing" })),
                ..RecordEventInput::default()
            },
        );
        return Err(ApiKeyError {
            message: "API key is required".to_string(),
            code: AuthFailureCode::Missing,
        });
    }

    let key_hash = hash_key(&provided);
    let existing = conn
        .query_row(
            "SELECT id, name, enabled, is_wildcard, allowed_endpoints, max_concurrency
             FROM api_keys
             WHERE key_hash = ?1",
            params![key_hash],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)? != 0,
                    row.get::<_, i64>(3)? != 0,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                ))
            },
        )
        .optional()
        .map_err(|error| ApiKeyError {
            message: error.to_string(),
            code: AuthFailureCode::Invalid,
        })?;

    if let Some((id, name, enabled, is_wildcard, allowed_endpoints, max_concurrency)) = existing {
        if !enabled {
            let _ = record_event(
                db_path,
                &RecordEventInput {
                    event_type: "api_key_auth_failure".to_string(),
                    level: Some("warn".to_string()),
                    source: Some("auth".to_string()),
                    title: Some("API key disabled".to_string()),
                    message: Some(format!("Rejected disabled API key {name}")),
                    endpoint: endpoint_id.map(ToString::to_string),
                    ip_address: ip_address.map(ToString::to_string),
                    api_key_id: Some(id),
                    api_key_name: Some(name.clone()),
                    user_agent: user_agent.map(ToString::to_string),
                    details: Some(serde_json::json!({ "reason": "disabled" })),
                    ..RecordEventInput::default()
                },
            );
            return Err(ApiKeyError {
                message: "API key is disabled".to_string(),
                code: AuthFailureCode::Disabled,
            });
        }

        if let (Some(endpoint_id), false, Some(allowed_endpoints)) =
            (endpoint_id, is_wildcard, allowed_endpoints.as_deref())
        {
            let Some(allowed) = parse_allowed_endpoints(Some(allowed_endpoints)) else {
                return Err(ApiKeyError {
                    message: "API key endpoint policy is invalid".to_string(),
                    code: AuthFailureCode::Forbidden,
                });
            };

            if !allowed.is_empty() && !allowed.iter().any(|item| item == endpoint_id) {
                let _ = record_event(
                    db_path,
                    &RecordEventInput {
                        event_type: "api_key_auth_failure".to_string(),
                        level: Some("warn".to_string()),
                        source: Some("auth".to_string()),
                        title: Some("API key endpoint forbidden".to_string()),
                        message: Some(format!(
                            "API key {name} is not allowed to access {endpoint_id}"
                        )),
                        endpoint: Some(endpoint_id.to_string()),
                        ip_address: ip_address.map(ToString::to_string),
                        api_key_id: Some(id),
                        api_key_name: Some(name.clone()),
                        user_agent: user_agent.map(ToString::to_string),
                        details: Some(serde_json::json!({ "reason": "forbidden" })),
                        ..RecordEventInput::default()
                    },
                );
                return Err(ApiKeyError {
                    message: "API key is not authorized for this endpoint".to_string(),
                    code: AuthFailureCode::Forbidden,
                });
            }
        }

        return Ok(ResolvedApiKey {
            id,
            name,
            is_wildcard,
            provided_key: provided,
            max_concurrency,
        });
    }

    if let Some((id, name, true, max_concurrency)) = wildcard {
        return Ok(ResolvedApiKey {
            id,
            name,
            is_wildcard: true,
            provided_key: provided,
            max_concurrency,
        });
    }

    let _ = record_event(
        db_path,
        &RecordEventInput {
            event_type: "api_key_auth_failure".to_string(),
            level: Some("warn".to_string()),
            source: Some("auth".to_string()),
            title: Some("Invalid API key".to_string()),
            message: Some("Request rejected because the API key hash did not match".to_string()),
            endpoint: endpoint_id.map(ToString::to_string),
            ip_address: ip_address.map(ToString::to_string),
            user_agent: user_agent.map(ToString::to_string),
            details: Some(
                serde_json::json!({ "reason": "invalid", "hashPrefix": &key_hash[..16] }),
            ),
            ..RecordEventInput::default()
        },
    );
    Err(ApiKeyError {
        message: "Invalid API key provided".to_string(),
        code: AuthFailureCode::Invalid,
    })
}

/// Apply API-key usage counters on an existing connection/transaction so the
/// caller can commit them together with the request log and daily metrics.
pub(crate) fn record_api_key_usage_on(
    conn: &Connection,
    id: i64,
    usage: &UsageStats,
) -> Result<()> {
    let now = chrono::Utc::now().timestamp_millis();
    conn.execute(
        "UPDATE api_keys
         SET last_used_at = ?1,
             request_count = COALESCE(request_count, 0) + 1,
             total_input_tokens = COALESCE(total_input_tokens, 0) + ?2,
             total_output_tokens = COALESCE(total_output_tokens, 0) + ?3,
             updated_at = ?1
         WHERE id = ?4",
        params![now, usage.input_tokens, usage.output_tokens, id],
    )?;
    Ok(())
}

pub fn record_api_key_usage(db_path: &Path, id: i64, usage: &UsageStats) -> Result<()> {
    let conn = open_db(db_path)?;
    record_api_key_usage_on(&conn, id, usage)
}

pub fn get_api_key_overview_metrics(
    db_path: &Path,
    range_days: i64,
    endpoint: Option<&str>,
) -> Result<ApiKeyOverviewMetrics> {
    let conn = open_db(db_path)?;
    let (total_keys, enabled_keys): (i64, i64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(CASE WHEN enabled = 1 THEN 1 ELSE 0 END), 0) FROM api_keys",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let since =
        chrono::Utc::now().timestamp_millis() - range_days.clamp(1, 90) * 24 * 60 * 60 * 1000;
    let active_keys = if let Some(endpoint) = endpoint {
        conn.query_row(
            "SELECT COUNT(DISTINCT api_key_id)
             FROM request_logs
             WHERE api_key_id IS NOT NULL AND timestamp >= ?1 AND endpoint = ?2",
            params![since, endpoint],
            |row| row.get(0),
        )?
    } else {
        conn.query_row(
            "SELECT COUNT(DISTINCT api_key_id)
             FROM request_logs
             WHERE api_key_id IS NOT NULL AND timestamp >= ?1",
            params![since],
            |row| row.get(0),
        )?
    };

    Ok(ApiKeyOverviewMetrics {
        total_keys,
        enabled_keys,
        active_keys,
        range_days: range_days.clamp(1, 90),
    })
}

pub fn get_api_key_usage_metrics(
    db_path: &Path,
    days: i64,
    limit: i64,
    endpoint: Option<&str>,
    pricing: &crate::billing::PricingEngine,
) -> Result<Vec<ApiKeyUsageMetric>> {
    let conn = open_db(db_path)?;
    let since = chrono::Utc::now().timestamp_millis() - days.clamp(1, 90) * 24 * 60 * 60 * 1000;
    // 成本子行：密钥行聚合多模型，需按 (key, model, provider) 二级分组后
    // 在 Rust 折叠（SQL LIMIT 只截展示行，不影响子行完整折叠）。
    let cost_by_key = api_key_cost_by_key(&conn, since, endpoint, pricing)?;
    let sql = if endpoint.is_some() {
        "SELECT api_key_id, api_key_name, COUNT(*), COALESCE(SUM(input_tokens), 0),
                COALESCE(SUM(output_tokens), 0), COALESCE(SUM(cache_read_tokens), 0),
                COALESCE(SUM(cache_creation_tokens), 0), COALESCE(SUM(latency_ms), 0),
                MAX(timestamp)
         FROM request_logs
         WHERE timestamp >= ?1 AND endpoint = ?2
         GROUP BY api_key_id, api_key_name
         ORDER BY COUNT(*) DESC
         LIMIT ?3"
    } else {
        "SELECT api_key_id, api_key_name, COUNT(*), COALESCE(SUM(input_tokens), 0),
                COALESCE(SUM(output_tokens), 0), COALESCE(SUM(cache_read_tokens), 0),
                COALESCE(SUM(cache_creation_tokens), 0), COALESCE(SUM(latency_ms), 0),
                MAX(timestamp)
         FROM request_logs
         WHERE timestamp >= ?1
         GROUP BY api_key_id, api_key_name
         ORDER BY COUNT(*) DESC
         LIMIT ?2"
    };
    let mut stmt = conn.prepare(sql)?;
    let mut rows = if let Some(endpoint) = endpoint {
        stmt.query(params![since, endpoint, limit.clamp(1, 50)])?
    } else {
        stmt.query(params![since, limit.clamp(1, 50)])?
    };
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        let requests: i64 = row.get(2)?;
        let total_latency: i64 = row.get(7)?;
        let api_key_id: Option<i64> = row.get(0)?;
        let api_key_name: Option<String> = row.get(1)?;
        let (cost, unpriced_requests) = cost_by_key
            .get(&(api_key_id, api_key_name.clone()))
            .copied()
            .unwrap_or((None, 0));
        items.push(ApiKeyUsageMetric {
            api_key_id,
            api_key_name,
            requests,
            input_tokens: row.get(3)?,
            output_tokens: row.get(4)?,
            cache_read_tokens: row.get(5)?,
            cache_creation_tokens: row.get(6)?,
            avg_latency_ms: if requests > 0 {
                total_latency / requests
            } else {
                0
            },
            last_used_at: row_timestamp_to_iso(row, 8)?,
            cost,
            unpriced_requests,
        });
    }
    Ok(items)
}

/// 密钥行成本子行：GROUP BY (api_key_id, api_key_name, model, provider)
/// 无 LIMIT 折叠成 (id, name) → (cost, unpricedRequests)。NULL id/name 在
/// SQL 分组与 HashMap 键下都自然归并，口径一致。
fn api_key_cost_by_key(
    conn: &rusqlite::Connection,
    since: i64,
    endpoint: Option<&str>,
    pricing: &crate::billing::PricingEngine,
) -> Result<HashMap<(Option<i64>, Option<String>), (Option<f64>, i64)>> {
    use crate::billing::{BILLABLE_INPUT_SUM_SQL, CostFold, LEGACY_WRITE_SUM_SQL, UsageTotals};
    let select = format!(
        "SELECT api_key_id, api_key_name, model, provider, COUNT(*),
           SUM(input_tokens), SUM(output_tokens), SUM(cache_read_tokens), SUM(cache_creation_tokens),
           SUM(cache_write_30m_tokens), SUM(cache_write_12h_tokens),
           SUM(CASE WHEN input_tokens IS NULL THEN 1 ELSE 0 END),
           {},
           {}
     FROM request_logs",
        BILLABLE_INPUT_SUM_SQL,
        LEGACY_WRITE_SUM_SQL
    );
    let (sql, params_vec): (String, Vec<Box<dyn rusqlite::ToSql>>) = match endpoint {
        Some(endpoint) => (
            format!(
                "{select}
                 WHERE timestamp >= ?1 AND endpoint = ?2
                 GROUP BY api_key_id, api_key_name, model, provider"
            ),
            vec![Box::new(since), Box::new(endpoint.to_string())],
        ),
        None => (
            format!(
                "{select}
                 WHERE timestamp >= ?1
                 GROUP BY api_key_id, api_key_name, model, provider"
            ),
            vec![Box::new(since)],
        ),
    };
    let mut stmt = conn.prepare(sql.as_str())?;
    let mut rows = stmt.query(rusqlite::params_from_iter(
        params_vec.iter().map(|value| value.as_ref()),
    ))?;
    let mut folds: HashMap<(Option<i64>, Option<String>), CostFold> = HashMap::new();
    while let Some(row) = rows.next()? {
        let api_key_id: Option<i64> = row.get(0)?;
        let api_key_name: Option<String> = row.get(1)?;
        let model: String = row.get(2)?;
        let provider: String = row.get(3)?;
        let requests: i64 = row.get(4)?;
        let usage = UsageTotals {
            input: row.get(5)?,
            output: row.get(6)?,
            cache_read: row.get(7)?,
            cache_creation: row.get(8)?,
            cache_write_30m: row.get(9)?,
            cache_write_12h: row.get(10)?,
            legacy_write: row.get(13)?,
            // 逐行钳零后的可计费输入之和（异常 cache>input 不抵扣他行）
            billable_input: row.get(12)?,
        };
        let unknown_usage: i64 = row.get(11)?;
        folds.entry((api_key_id, api_key_name)).or_default().add(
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

pub fn decrypt_log_api_key_value(home_dir: &Path, value: Option<&str>) -> Option<String> {
    value.and_then(|value| decrypt_secret(home_dir, value))
}

pub fn wildcard_hash() -> &'static str {
    WILDCARD_HASH
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn temp_db_path(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "cc-gw2-api-keys-tests-{label}-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        root.join("gateway.db")
    }

    #[test]
    fn list_api_keys_accepts_legacy_text_timestamps() {
        let db_path = temp_db_path("legacy-text-ts");
        let conn = Connection::open(&db_path).expect("open db");
        conn.execute_batch(
            "
            CREATE TABLE api_keys (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              name TEXT NOT NULL,
              description TEXT,
              key_prefix TEXT,
              key_suffix TEXT,
              is_wildcard INTEGER DEFAULT 0,
              enabled INTEGER DEFAULT 1,
              created_at TEXT NOT NULL,
              last_used_at TEXT,
              request_count INTEGER DEFAULT 0,
              total_input_tokens INTEGER DEFAULT 0,
              total_output_tokens INTEGER DEFAULT 0,
              allowed_endpoints TEXT DEFAULT NULL,
              max_concurrency INTEGER DEFAULT NULL
            );

            INSERT INTO api_keys (
              name, description, key_prefix, key_suffix, is_wildcard, enabled, created_at, last_used_at,
              request_count, total_input_tokens, total_output_tokens, allowed_endpoints
            ) VALUES (
              'legacy-key',
              'from old schema',
              'sk-ccg',
              '1234',
              0,
              1,
              '2025-10-05T13:57:16.084Z',
              '1759732218901.0',
              7,
              11,
              13,
              '[\"anthropic\",\"openai\"]'
            );
            ",
        )
        .expect("seed db");
        drop(conn);

        let items = list_api_keys(&db_path).expect("list keys");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "legacy-key");
        assert_eq!(
            items[0].created_at.as_deref(),
            Some("2025-10-05T13:57:16.084+00:00")
        );
        assert_eq!(
            items[0].last_used_at.as_deref(),
            Some("2025-10-06T06:30:18.901+00:00")
        );
        assert_eq!(
            items[0].allowed_endpoints.as_ref(),
            Some(&vec!["anthropic".to_string(), "openai".to_string()])
        );

        let _ = std::fs::remove_file(&db_path);
        let _ = std::fs::remove_dir_all(db_path.parent().expect("temp root"));
    }

    fn temp_home(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "cc-gw2-api-keys-{label}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).expect("create temp home");
        dir
    }

    #[test]
    fn delete_api_key_keeps_the_audit_trail_without_a_dangling_foreign_key() {
        use crate::storage::initialize_database;

        let home = temp_home("delete-audit");
        let db_path = home.join("gateway.db");
        initialize_database(&db_path).expect("init database");

        let created = create_api_key(&db_path, &home, "to-delete", None, None, None, None)
            .expect("create key");

        // This failed with FOREIGN KEY constraint failed while the audit row
        // was written after the DELETE: the key was gone yet the API answered
        // 400, so callers could never tell a delete from a failure.
        delete_api_key(&db_path, created.id, None).expect("delete key");

        let conn = open_db(&db_path).expect("open db");
        let remaining: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM api_keys WHERE id = ?1",
                params![created.id],
                |row| row.get(0),
            )
            .expect("count remaining keys");
        assert_eq!(remaining, 0);

        let (api_key_id, name, operation): (Option<i64>, Option<String>, String) = conn
            .query_row(
                "SELECT api_key_id, api_key_name, operation \
                 FROM api_key_audit_logs WHERE operation = 'delete'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("delete audit row");
        assert_eq!(api_key_id, None, "ON DELETE SET NULL clears the reference");
        assert_eq!(name.as_deref(), Some("to-delete"));
        assert_eq!(operation, "delete");

        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn corrupt_encryption_key_is_preserved() {
        let home = temp_home("corrupt-key");
        let path = encryption_key_path(&home);
        let corrupt = b"not-a-valid-encryption-key";
        std::fs::write(&path, corrupt).expect("write corrupt key");

        assert!(load_or_init_encryption_key(&home).is_err());
        assert!(encrypt_secret(&home, "secret").is_err());
        assert_eq!(std::fs::read(&path).expect("read key"), corrupt);

        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn empty_encryption_key_is_preserved() {
        let home = temp_home("empty-key");
        let path = encryption_key_path(&home);
        std::fs::write(&path, b"").expect("write empty key");

        assert!(load_or_init_encryption_key(&home).is_err());
        assert_eq!(std::fs::read(&path).expect("read key"), Vec::<u8>::new());

        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn unreadable_encryption_key_entry_is_preserved() {
        let home = temp_home("unreadable-key");
        let path = encryption_key_path(&home);
        // A directory in place of the file makes `fs::read` fail with an IO
        // error other than NotFound; the entry must not be replaced.
        std::fs::create_dir(&path).expect("create directory entry");

        assert!(load_or_init_encryption_key(&home).is_err());
        assert!(std::fs::metadata(&path).expect("metadata").is_dir());

        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn concurrent_first_initialization_yields_a_single_key() {
        use std::sync::{Arc, Barrier};

        let home = Arc::new(temp_home("concurrent-key"));
        let barrier = Arc::new(Barrier::new(8));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let home = home.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                load_or_init_encryption_key(&home).expect("load or init key")
            }));
        }
        let keys: Vec<[u8; ENCRYPTION_KEY_LEN]> = handles
            .into_iter()
            .map(|handle| handle.join().expect("join loader"))
            .collect();

        assert!(keys.iter().all(|key| *key == keys[0]));
        let raw = std::fs::read(encryption_key_path(&home)).expect("read key file");
        assert_eq!(decode_key_bytes(&raw).expect("decode key file"), keys[0]);

        let _ = std::fs::remove_dir_all(home.as_ref());
    }

    #[test]
    fn decryption_never_creates_a_missing_key() {
        let home = temp_home("decrypt-no-key");
        let encrypted = encrypt_secret(&home, "sk-ccgw-secret").expect("encrypt");
        let path = encryption_key_path(&home);
        let saved_key = std::fs::read(&path).expect("read key");
        std::fs::remove_file(&path).expect("remove key");

        assert!(try_decrypt_secret(&home, &encrypted).is_err());
        assert!(!path.exists(), "decryption must not create a key file");

        // Restoring the original key makes the historical ciphertext readable.
        std::fs::write(&path, saved_key).expect("restore key");
        assert_eq!(
            try_decrypt_secret(&home, &encrypted).expect("decrypt"),
            Some("sk-ccgw-secret".to_string())
        );

        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn decryption_with_a_different_key_reports_not_decryptable() {
        let home = temp_home("wrong-key");
        let encrypted = encrypt_secret(&home, "sk-ccgw-secret").expect("encrypt");

        // Replace with a valid key produced elsewhere; the file must not be
        // regenerated, and the ciphertext is simply not decryptable.
        let other_home = temp_home("wrong-key-other");
        encrypt_secret(&other_home, "unrelated").expect("encrypt with other key");
        let other_key = std::fs::read(encryption_key_path(&other_home)).expect("read other key");
        let path = encryption_key_path(&home);
        std::fs::write(&path, &other_key).expect("replace key");

        assert_eq!(
            try_decrypt_secret(&home, &encrypted).expect("key store is readable"),
            None
        );
        assert_eq!(std::fs::read(&path).expect("read key"), other_key);

        let _ = std::fs::remove_dir_all(home);
        let _ = std::fs::remove_dir_all(other_home);
    }

    #[test]
    fn reads_legacy_encryption_key_formats() {
        let base64_key = [1_u8; ENCRYPTION_KEY_LEN];
        let hex_key = [2_u8; ENCRYPTION_KEY_LEN];
        let raw_text = b"0123456789abcdef0123456789abcdef".to_vec();
        let raw_bytes = [0xff_u8; ENCRYPTION_KEY_LEN];
        let hex_text = hex_key
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();

        let cases: Vec<(&str, Vec<u8>, [u8; ENCRYPTION_KEY_LEN])> = vec![
            (
                "base64",
                STANDARD.encode(base64_key).into_bytes(),
                base64_key,
            ),
            ("hex", hex_text.into_bytes(), hex_key),
            (
                "raw-text",
                raw_text.clone(),
                raw_text.try_into().expect("32 bytes"),
            ),
            ("raw-bytes", raw_bytes.to_vec(), raw_bytes),
        ];

        for (label, content, expected) in cases {
            let home = temp_home(&format!("legacy-{label}"));
            std::fs::write(encryption_key_path(&home), &content).expect("write key");
            assert_eq!(
                load_or_init_encryption_key(&home).expect("load legacy key"),
                expected,
                "legacy format {label}"
            );
            assert_eq!(
                std::fs::read(encryption_key_path(&home)).expect("read key"),
                content,
                "legacy format {label} must not be rewritten"
            );
            let _ = std::fs::remove_dir_all(home);
        }
    }

    #[cfg(unix)]
    #[test]
    fn generated_encryption_key_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let home = temp_home("key-perms");
        encrypt_secret(&home, "secret").expect("encrypt");
        let mode = std::fs::metadata(encryption_key_path(&home))
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);

        let _ = std::fs::remove_dir_all(home);
    }

    #[cfg(unix)]
    #[test]
    fn existing_permissive_key_file_is_tightened() {
        use std::os::unix::fs::PermissionsExt;

        let home = temp_home("key-perms-existing");
        let path = encryption_key_path(&home);
        std::fs::write(&path, STANDARD.encode([7_u8; ENCRYPTION_KEY_LEN])).expect("write key");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
            .expect("make permissive");

        load_or_init_encryption_key(&home).expect("load key");
        let mode = std::fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);

        let _ = std::fs::remove_dir_all(home);
    }

    #[cfg(unix)]
    #[test]
    fn newly_created_home_dir_is_private() {
        use std::os::unix::fs::PermissionsExt;

        let root = temp_home("private-root");
        let home = root.join("nested/home");
        encrypt_secret(&home, "secret").expect("encrypt");
        let mode = std::fs::metadata(&home)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn reveal_api_key_distinguishes_missing_key_store_from_missing_ciphertext() {
        let home = temp_home("reveal-key-store");
        let db_path = temp_db_path("reveal-key-store");
        let encrypted = encrypt_secret(&home, "sk-ccgw-secret").expect("encrypt");
        let key_path = encryption_key_path(&home);
        let saved_key = std::fs::read(&key_path).expect("read key");

        let conn = Connection::open(&db_path).expect("open db");
        conn.execute_batch(
            "
            CREATE TABLE api_keys (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              key_ciphertext TEXT,
              is_wildcard INTEGER NOT NULL DEFAULT 0
            );
            ",
        )
        .expect("create table");
        conn.execute(
            "INSERT INTO api_keys (id, key_ciphertext, is_wildcard) VALUES (1, ?1, 0)",
            params![encrypted],
        )
        .expect("insert encrypted key");
        conn.execute(
            "INSERT INTO api_keys (id, key_ciphertext, is_wildcard) VALUES (2, NULL, 0)",
            [],
        )
        .expect("insert key without ciphertext");
        drop(conn);

        assert_eq!(
            reveal_api_key(&db_path, &home, 1).expect("reveal"),
            Some("sk-ccgw-secret".to_string())
        );
        assert_eq!(
            reveal_api_key(&db_path, &home, 2).expect("no ciphertext"),
            None
        );

        // Corrupt key store: error, not "not found", and the file is preserved.
        std::fs::write(&key_path, b"broken").expect("corrupt key");
        let corrupt = std::fs::read(&key_path).expect("read corrupt key");
        assert!(reveal_api_key(&db_path, &home, 1).is_err());
        assert_eq!(std::fs::read(&key_path).expect("read key"), corrupt);

        // Missing key store: still an error, and decryption does not create one.
        std::fs::remove_file(&key_path).expect("remove key");
        assert!(reveal_api_key(&db_path, &home, 1).is_err());
        assert!(!key_path.exists());

        // Restoring the backup key reveals the original secret again.
        std::fs::write(&key_path, saved_key).expect("restore key");
        assert_eq!(
            reveal_api_key(&db_path, &home, 1).expect("reveal after restore"),
            Some("sk-ccgw-secret".to_string())
        );

        let _ = std::fs::remove_dir_all(home);
        let _ = std::fs::remove_dir_all(db_path.parent().expect("temp root"));
    }

    #[test]
    fn wildcard_key_enabled_reflects_stored_state() {
        let db_path = temp_db_path("wildcard-enabled");
        let conn = Connection::open(&db_path).expect("open db");
        conn.execute_batch(
            "CREATE TABLE api_keys (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               is_wildcard INTEGER DEFAULT 0,
               enabled INTEGER DEFAULT 1
             );",
        )
        .expect("create table");
        drop(conn);

        // No wildcard row yet.
        assert!(!wildcard_key_enabled(&db_path).expect("query empty"));

        let conn = Connection::open(&db_path).expect("open db");
        conn.execute(
            "INSERT INTO api_keys (is_wildcard, enabled) VALUES (1, 1)",
            [],
        )
        .expect("insert wildcard");
        drop(conn);
        assert!(wildcard_key_enabled(&db_path).expect("query enabled"));

        let conn = Connection::open(&db_path).expect("open db");
        conn.execute("UPDATE api_keys SET enabled = 0 WHERE is_wildcard = 1", [])
            .expect("disable wildcard");
        drop(conn);
        assert!(!wildcard_key_enabled(&db_path).expect("query disabled"));

        let _ = std::fs::remove_file(&db_path);
        let _ = std::fs::remove_dir_all(db_path.parent().expect("temp root"));
    }
}
