use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rand::RngCore;
use scrypt::{Params as ScryptParams, scrypt};
use sha2::{Digest, Sha256};

const SESSION_TTL_MS: i64 = 1000 * 60 * 60 * 12;
pub const SESSION_COOKIE_NAME: &str = "ccgw_session";

/// Consecutive failed logins allowed per client IP inside one window.
pub const LOGIN_MAX_FAILURES: u32 = 5;
/// Fixed window used both for counting failures and for the resulting
/// lockout. A blocked client is asked to retry after this much time.
pub const LOGIN_FAILURE_WINDOW: Duration = Duration::from_secs(15 * 60);
/// Hard cap on tracked clients so a spoofed-source flood cannot grow the map
/// without bound. Expired entries are pruned on every touch.
pub const LOGIN_MAX_TRACKED_CLIENTS: usize = 4096;

#[derive(Debug, Clone)]
pub struct SessionRecord {
    pub token: String,
    pub username: String,
    pub expires_at: i64,
}

#[derive(Clone, Default)]
pub struct SessionStore {
    sessions: Arc<Mutex<HashMap<String, SessionRecord>>>,
}

impl SessionStore {
    pub fn issue_session(&self, username: &str) -> SessionRecord {
        self.purge_expired();
        let mut token_bytes = [0u8; 32];
        rand::rng().fill_bytes(&mut token_bytes);
        let token = STANDARD
            .encode(token_bytes)
            .replace('+', "-")
            .replace('/', "_")
            .replace('=', "");
        let record = SessionRecord {
            token: token.clone(),
            username: username.to_string(),
            expires_at: chrono::Utc::now().timestamp_millis() + SESSION_TTL_MS,
        };
        self.sessions
            .lock()
            .expect("session lock poisoned")
            .insert(token.clone(), record.clone());
        record
    }

    pub fn read_session(&self, cookie_header: Option<&str>) -> Option<SessionRecord> {
        let token = get_session_token(cookie_header)?;
        self.purge_expired();
        let mut sessions = self.sessions.lock().expect("session lock poisoned");
        let session = sessions.get_mut(&token)?;
        if session.expires_at <= chrono::Utc::now().timestamp_millis() {
            sessions.remove(&token);
            return None;
        }
        session.expires_at = chrono::Utc::now().timestamp_millis() + SESSION_TTL_MS;
        Some(session.clone())
    }

    pub fn revoke_session(&self, token: Option<&str>) {
        if let Some(token) = token {
            self.sessions
                .lock()
                .expect("session lock poisoned")
                .remove(token);
        }
    }

    pub fn revoke_all(&self) {
        self.sessions.lock().expect("session lock poisoned").clear();
    }

    fn purge_expired(&self) {
        let now = chrono::Utc::now().timestamp_millis();
        self.sessions
            .lock()
            .expect("session lock poisoned")
            .retain(|_, session| session.expires_at > now);
    }
}

#[derive(Debug, Clone)]
struct LoginAttemptState {
    failures: u32,
    window_started: Instant,
    blocked_until: Option<Instant>,
    last_seen: Instant,
}

/// Per-client-IP failed-login limiter backing `/auth/login`.
///
/// State is in-memory only (a gateway restart clears it) and self-cleaning:
/// every `check`/`record_failure` prunes entries whose window expired and
/// whose lockout has elapsed. The tracked-client map is additionally capped at
/// [`LOGIN_MAX_TRACKED_CLIENTS`], evicting the least recently seen entries, so
/// an attacker rotating source addresses cannot grow it without bound.
#[derive(Clone, Default)]
pub struct LoginAttemptLimiter {
    attempts: Arc<Mutex<HashMap<String, LoginAttemptState>>>,
}

impl LoginAttemptLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `Err(retry_after)` when `key` is currently locked out.
    pub fn check(&self, key: &str) -> Result<(), Duration> {
        self.check_at(key, Instant::now())
    }

    /// Records a failed attempt. Returns `Some(retry_after)` when the client is
    /// now locked out (either this attempt crossed the threshold or it was
    /// already blocked).
    pub fn record_failure(&self, key: &str) -> Option<Duration> {
        self.record_failure_at(key, Instant::now())
    }

    /// A successful login clears the client's counter.
    pub fn record_success(&self, key: &str) {
        let mut attempts = self.attempts.lock().expect("login limiter lock poisoned");
        attempts.remove(key);
    }

    fn check_at(&self, key: &str, now: Instant) -> Result<(), Duration> {
        let mut attempts = self.attempts.lock().expect("login limiter lock poisoned");
        prune_login_attempts(&mut attempts, now);
        match attempts.get(key).and_then(|state| state.blocked_until) {
            Some(until) if until > now => Err(until.saturating_duration_since(now)),
            _ => Ok(()),
        }
    }

    fn record_failure_at(&self, key: &str, now: Instant) -> Option<Duration> {
        let mut attempts = self.attempts.lock().expect("login limiter lock poisoned");
        prune_login_attempts(&mut attempts, now);
        let state = attempts
            .entry(key.to_string())
            .or_insert(LoginAttemptState {
                failures: 0,
                window_started: now,
                blocked_until: None,
                last_seen: now,
            });
        if let Some(until) = state.blocked_until {
            if until > now {
                return Some(until.saturating_duration_since(now));
            }
            state.blocked_until = None;
        }
        if now.saturating_duration_since(state.window_started) >= LOGIN_FAILURE_WINDOW {
            state.failures = 0;
            state.window_started = now;
        }
        state.failures = state.failures.saturating_add(1);
        state.last_seen = now;
        let blocked = if state.failures >= LOGIN_MAX_FAILURES {
            let until = now + LOGIN_FAILURE_WINDOW;
            state.blocked_until = Some(until);
            Some(LOGIN_FAILURE_WINDOW)
        } else {
            None
        };
        enforce_login_client_cap(&mut attempts);
        blocked
    }

    /// Number of tracked clients (test/observability aid).
    #[cfg(test)]
    pub fn tracked_clients(&self) -> usize {
        self.attempts
            .lock()
            .map(|attempts| attempts.len())
            .unwrap_or_default()
    }
}

fn prune_login_attempts(attempts: &mut HashMap<String, LoginAttemptState>, now: Instant) {
    attempts.retain(|_, state| match state.blocked_until {
        Some(until) if until > now => true,
        _ => now.saturating_duration_since(state.window_started) < LOGIN_FAILURE_WINDOW,
    });
    enforce_login_client_cap(attempts);
}

fn enforce_login_client_cap(attempts: &mut HashMap<String, LoginAttemptState>) {
    let overflow = attempts.len().saturating_sub(LOGIN_MAX_TRACKED_CLIENTS);
    if overflow == 0 {
        return;
    }
    let mut by_last_seen: Vec<(String, Instant)> = attempts
        .iter()
        .map(|(key, state)| (key.clone(), state.last_seen))
        .collect();
    by_last_seen.sort_by_key(|(_, last_seen)| *last_seen);
    for (key, _) in by_last_seen.into_iter().take(overflow) {
        attempts.remove(&key);
    }
}

pub fn sanitize_username(username: Option<&str>) -> Option<String> {
    username
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

fn parse_cookie(header: &str) -> HashMap<String, String> {
    let mut result = HashMap::new();
    for part in header.split(';') {
        let entry = part.trim();
        if entry.is_empty() {
            continue;
        }
        let mut kv = entry.splitn(2, '=');
        let Some(key) = kv.next() else {
            continue;
        };
        let value = kv.next().unwrap_or_default();
        result.insert(key.to_string(), value.to_string());
    }
    result
}

pub fn get_session_token(cookie_header: Option<&str>) -> Option<String> {
    let cookie_header = cookie_header?;
    parse_cookie(cookie_header).remove(SESSION_COOKIE_NAME)
}

pub fn build_session_cookie(token: &str, secure: bool) -> String {
    let expires = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(
        chrono::Utc::now().timestamp_millis() + SESSION_TTL_MS,
    )
    .unwrap_or_else(chrono::Utc::now);
    let secure_attr = if secure { "; Secure" } else { "" };
    format!(
        "{SESSION_COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Strict{secure_attr}; Max-Age={}; Expires={}",
        SESSION_TTL_MS / 1000,
        expires.to_rfc2822()
    )
}

pub fn clear_session_cookie(secure: bool) -> String {
    let secure_attr = if secure { "; Secure" } else { "" };
    format!(
        "{SESSION_COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Strict{secure_attr}; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT"
    )
}

pub fn create_password_record(password: &str) -> (String, String) {
    let mut salt = [0u8; 16];
    rand::rng().fill_bytes(&mut salt);
    let salt_text = salt
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let mut output = [0u8; 64];
    let params = ScryptParams::new(14, 8, 1, 64).expect("valid scrypt params");
    scrypt(
        password.as_bytes(),
        salt_text.as_bytes(),
        &params,
        &mut output,
    )
    .expect("valid scrypt inputs");
    (STANDARD.encode(output), salt_text)
}

fn verify_scrypt_password(password: &str, password_hash: &str, password_salt: &str) -> bool {
    let Ok(expected) = STANDARD.decode(password_hash) else {
        return false;
    };
    let mut actual = vec![0u8; expected.len()];
    let Ok(params) = ScryptParams::new(14, 8, 1, expected.len()) else {
        return false;
    };
    if scrypt(
        password.as_bytes(),
        password_salt.as_bytes(),
        &params,
        &mut actual,
    )
    .is_err()
    {
        return false;
    }
    constant_time_eq(&expected, &actual)
}

fn verify_legacy_sha_password(password: &str, password_hash: &str, password_salt: &str) -> bool {
    if password_hash.len() != 64 || !password_hash.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return false;
    }
    let mut hasher = Sha256::new();
    hasher.update(password_salt.as_bytes());
    hasher.update(password.as_bytes());
    format!("{:x}", hasher.finalize()).eq_ignore_ascii_case(password_hash)
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (l, r) in left.iter().zip(right.iter()) {
        diff |= l ^ r;
    }
    diff == 0
}

/// Verifies a password against the stored hash/salt. Scrypt is deliberately
/// CPU expensive, so callers on async workers must run this inside
/// `spawn_blocking` (see `auth_routes::auth_login`).
pub fn verify_password(
    password: &str,
    password_hash: Option<&str>,
    password_salt: Option<&str>,
) -> bool {
    let Some(password_hash) = password_hash else {
        return false;
    };
    let Some(password_salt) = password_salt else {
        return false;
    };
    verify_scrypt_password(password, password_hash, password_salt)
        || verify_legacy_sha_password(password, password_hash, password_salt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed_times(limiter: &LoginAttemptLimiter, key: &str, times: u32) {
        for _ in 0..times {
            assert!(
                limiter.record_failure(key).is_none(),
                "unexpected lockout below threshold"
            );
        }
    }

    #[test]
    fn limiter_allows_attempts_under_threshold() {
        let limiter = LoginAttemptLimiter::new();
        let now = Instant::now();
        failed_times(&limiter, "127.0.0.1", LOGIN_MAX_FAILURES - 1);
        assert!(limiter.check_at("127.0.0.1", now).is_ok());
        // Other clients are unaffected.
        assert!(limiter.check_at("10.0.0.2", now).is_ok());
    }

    #[test]
    fn limiter_blocks_at_threshold_with_retry_after() {
        let limiter = LoginAttemptLimiter::new();
        let now = Instant::now();
        for _ in 0..LOGIN_MAX_FAILURES - 1 {
            assert!(limiter.record_failure_at("127.0.0.1", now).is_none());
        }
        let retry_after = limiter
            .record_failure_at("127.0.0.1", now)
            .expect("threshold failure must lock the client");
        assert_eq!(retry_after, LOGIN_FAILURE_WINDOW);

        let retry_after = limiter
            .check_at("127.0.0.1", now)
            .expect_err("blocked client must be rejected");
        assert_eq!(retry_after, LOGIN_FAILURE_WINDOW);

        // Still blocked shortly before the window ends.
        let almost = now + LOGIN_FAILURE_WINDOW - Duration::from_secs(1);
        assert!(limiter.check_at("127.0.0.1", almost).is_err());
    }

    #[test]
    fn limiter_recovers_after_window() {
        let limiter = LoginAttemptLimiter::new();
        let now = Instant::now();
        for _ in 0..LOGIN_MAX_FAILURES {
            limiter.record_failure_at("127.0.0.1", now);
        }
        assert!(limiter.check_at("127.0.0.1", now).is_err());

        let after = now + LOGIN_FAILURE_WINDOW + Duration::from_secs(1);
        assert!(limiter.check_at("127.0.0.1", after).is_ok());
        // A fresh window counts from scratch again.
        assert!(limiter.record_failure_at("127.0.0.1", after).is_none());
    }

    #[test]
    fn limiter_success_resets_counter() {
        let limiter = LoginAttemptLimiter::new();
        let now = Instant::now();
        failed_times(&limiter, "127.0.0.1", LOGIN_MAX_FAILURES - 1);
        limiter.record_success("127.0.0.1");
        // The next failure starts a new run instead of locking immediately.
        assert!(limiter.record_failure_at("127.0.0.1", now).is_none());
        assert!(limiter.check_at("127.0.0.1", now).is_ok());
    }

    #[test]
    fn limiter_prunes_expired_entries_and_caps_map_size() {
        let limiter = LoginAttemptLimiter::new();
        let now = Instant::now();
        for index in 0..LOGIN_MAX_TRACKED_CLIENTS + 25 {
            limiter.record_failure_at(&format!("10.0.0.{index}"), now);
        }
        assert!(
            limiter.tracked_clients() <= LOGIN_MAX_TRACKED_CLIENTS,
            "tracked clients must stay bounded"
        );

        // Advancing past the window removes stale entries on the next touch.
        let after = now + LOGIN_FAILURE_WINDOW + Duration::from_secs(1);
        assert!(limiter.check_at("192.0.2.1", after).is_ok());
        assert_eq!(limiter.tracked_clients(), 0);
    }
}
