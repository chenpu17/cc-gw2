//! Persistent signing key for authenticated reasoning-state envelopes.
//!
//! The key lives in `~/.cc-gw/reasoning.key` (base64 text or 32 raw bytes) so
//! `ccgw-r2.` envelopes issued before a restart still validate after it.
//! Losing the key is safe: old envelopes fail authentication and the gateway
//! falls back to plain text/tool history for that turn.

use std::fs;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rand::RngCore;

/// File name under the gateway home directory.
pub const REASONING_KEY_FILE: &str = "reasoning.key";

const KEY_LEN: usize = 32;

/// Load the gateway's reasoning-signature key, generating and persisting one
/// on first use. The key is never logged.
pub fn load_or_init_reasoning_key(home_dir: &Path) -> Result<[u8; KEY_LEN]> {
    let path = home_dir.join(REASONING_KEY_FILE);
    match fs::read(&path) {
        Ok(bytes) => parse_key(&bytes)
            .with_context(|| format!("invalid reasoning key file {}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let candidate = generate_key();
            match write_key(&path, &candidate) {
                Ok(()) => Ok(candidate),
                // Another process created the file between read and write:
                // reuse the winner instead of overwriting it.
                Err(write_error) if write_error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let bytes = fs::read(&path).with_context(|| {
                        format!("failed to read reasoning key file {}", path.display())
                    })?;
                    parse_key(&bytes)
                        .with_context(|| format!("invalid reasoning key file {}", path.display()))
                }
                Err(write_error) => Err(write_error).with_context(|| {
                    format!("failed to write reasoning key file {}", path.display())
                }),
            }
        }
        Err(error) => Err(error)
            .with_context(|| format!("failed to read reasoning key file {}", path.display())),
    }
}

fn parse_key(bytes: &[u8]) -> Result<[u8; KEY_LEN]> {
    if bytes.len() == KEY_LEN {
        let mut key = [0_u8; KEY_LEN];
        key.copy_from_slice(bytes);
        return Ok(key);
    }

    let text = std::str::from_utf8(bytes).context("reasoning key file is not valid text")?;
    let decoded = STANDARD
        .decode(text.trim())
        .context("reasoning key file is neither 32 raw bytes nor base64")?;
    if decoded.len() != KEY_LEN {
        bail!(
            "reasoning key must decode to {KEY_LEN} bytes, got {}",
            decoded.len()
        );
    }
    let mut key = [0_u8; KEY_LEN];
    key.copy_from_slice(&decoded);
    Ok(key)
}

fn write_key(path: &Path, key: &[u8; KEY_LEN]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut encoded = STANDARD.encode(key);
    encoded.push('\n');

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(encoded.as_bytes())
    }

    #[cfg(not(unix))]
    {
        fs::write(path, encoded.as_bytes())
    }
}

fn generate_key() -> [u8; KEY_LEN] {
    let mut key = [0_u8; KEY_LEN];
    rand::rng().fill_bytes(&mut key);
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "cc-gw-reasoning-key-{label}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        fs::create_dir_all(&dir).expect("create temp home");
        dir
    }

    #[test]
    fn loads_the_same_key_across_calls() {
        let home = temp_home("stable");
        let first = load_or_init_reasoning_key(&home).expect("first load");
        let second = load_or_init_reasoning_key(&home).expect("second load");
        assert_eq!(first, second);
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn generated_file_is_base64_for_32_bytes() {
        let home = temp_home("generated");
        let key = load_or_init_reasoning_key(&home).expect("load");
        let raw = fs::read(home.join(REASONING_KEY_FILE)).expect("read key file");
        let text = String::from_utf8(raw).expect("key file is text");
        let decoded = STANDARD.decode(text.trim()).expect("base64 key");
        assert_eq!(decoded.len(), KEY_LEN);
        assert_eq!(decoded.as_slice(), key.as_slice());
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn accepts_raw_32_byte_files() {
        let home = temp_home("raw");
        let raw = [9_u8; KEY_LEN];
        fs::write(home.join(REASONING_KEY_FILE), raw).expect("write raw key");
        assert_eq!(load_or_init_reasoning_key(&home).expect("load"), raw);
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn rejects_wrong_length_key() {
        let home = temp_home("bad");
        fs::write(home.join(REASONING_KEY_FILE), b"short").expect("write bad key");
        assert!(load_or_init_reasoning_key(&home).is_err());
        let _ = fs::remove_dir_all(home);
    }
}
