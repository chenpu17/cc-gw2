//! Persistent signing key for authenticated reasoning-state envelopes.
//!
//! The key lives in `~/.cc-gw/reasoning.key` (base64 text or 32 raw bytes) so
//! `ccgw-r2.` envelopes issued before a restart still validate after it.
//! Losing the key is safe: old envelopes fail authentication and the gateway
//! falls back to plain text/tool history for that turn.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rand::RngCore;

/// File name under the gateway home directory.
pub const REASONING_KEY_FILE: &str = "reasoning.key";

const KEY_LEN: usize = 32;
/// A concurrent first start can create the file and still be writing it when
/// this process reads it. Empty reads are retried briefly instead of failing
/// the whole process into an ephemeral key that would not survive a restart.
const EMPTY_READ_RETRIES: usize = 50;
const EMPTY_READ_RETRY_DELAY: Duration = Duration::from_millis(10);

/// Load the gateway's reasoning-signature key, generating and persisting one
/// on first use. The key is never logged.
pub fn load_or_init_reasoning_key(home_dir: &Path) -> Result<[u8; KEY_LEN]> {
    let path = home_dir.join(REASONING_KEY_FILE);
    match fs::read(&path) {
        Ok(_) => read_existing_key(&path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let candidate = generate_key();
            match write_key(&path, &candidate) {
                Ok(()) => Ok(candidate),
                // Another process created the file between read and write:
                // reuse the winner instead of overwriting it.
                Err(write_error) if write_error.kind() == std::io::ErrorKind::AlreadyExists => {
                    read_existing_key(&path)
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

/// Read a FILE that another process may have just created but not finished
/// writing. Empty reads are retried; a persistently empty file is still an
/// error (the caller falls back to an ephemeral key).
fn read_existing_key(path: &Path) -> Result<[u8; KEY_LEN]> {
    for attempt in 0..=EMPTY_READ_RETRIES {
        let bytes = fs::read(path)
            .with_context(|| format!("failed to read reasoning key file {}", path.display()))?;
        if !bytes.is_empty() {
            return parse_key(&bytes)
                .with_context(|| format!("invalid reasoning key file {}", path.display()));
        }
        if attempt < EMPTY_READ_RETRIES {
            std::thread::sleep(EMPTY_READ_RETRY_DELAY);
        }
    }
    bail!("reasoning key file {} is empty", path.display())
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

    // `create_new` is the cross-platform concurrency primitive: it fails with
    // `AlreadyExists` instead of truncating a key another process just wrote.
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(encoded.as_bytes())?;
    // The file was created before its content was written; flush it before
    // another process can observe an empty file after this one returns.
    file.sync_all()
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

    #[test]
    fn write_key_never_overwrites_an_existing_file() {
        let home = temp_home("no-overwrite");
        let path = home.join(REASONING_KEY_FILE);
        let first = [3_u8; KEY_LEN];
        write_key(&path, &first).expect("first write");
        let error = write_key(&path, &[4_u8; KEY_LEN]).expect_err("must not overwrite");
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(load_or_init_reasoning_key(&home).expect("load"), first);
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn empty_key_file_is_retried_until_the_writer_finishes() {
        let home = temp_home("empty-retry");
        let path = home.join(REASONING_KEY_FILE);
        fs::write(&path, b"").expect("create empty key file");
        let writer_path = path.clone();
        let expected = [5_u8; KEY_LEN];
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            let mut file = fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(writer_path)
                .expect("reopen key file");
            file.write_all(STANDARD.encode(expected).as_bytes())
                .expect("write key");
        });
        assert_eq!(read_existing_key(&path).expect("retried read"), expected);
        writer.join().expect("writer");
        let _ = fs::remove_dir_all(home);
    }

    #[cfg(unix)]
    #[test]
    fn generated_key_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let home = temp_home("perms");
        load_or_init_reasoning_key(&home).expect("load");
        let mode = fs::metadata(home.join(REASONING_KEY_FILE))
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        let _ = fs::remove_dir_all(home);
    }
}
