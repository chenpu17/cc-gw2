use super::*;

/// Resolve the rate-limit key for a login attempt. Behind a local reverse
/// proxy the TCP peer is loopback; in that case the forwarded client address
/// is trusted. Direct (non-loopback) peers are always keyed by the real socket
/// address so a client cannot rotate spoofed `X-Forwarded-For` values to dodge
/// the limiter. Remote reverse proxies should forward the real client IP via a
/// proxy protocol / trusted header at the edge.
fn login_client_key(headers: &HeaderMap, remote: SocketAddr) -> String {
    if remote.ip().is_loopback()
        && let Some(forwarded) = header_value(headers, "x-forwarded-for")
        && let Some(first) = forwarded
            .split(',')
            .map(str::trim)
            .find(|value| !value.is_empty())
    {
        return first.to_string();
    }
    remote.ip().to_string()
}

fn too_many_login_attempts(retry_after: std::time::Duration) -> Response {
    let seconds = retry_after.as_secs().max(1);
    let retry_after_value = HeaderValue::from_str(&seconds.to_string())
        .unwrap_or_else(|_| HeaderValue::from_static("60"));
    (
        StatusCode::TOO_MANY_REQUESTS,
        [
            (header::RETRY_AFTER, retry_after_value),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        Json(json!({
            "error": "Too many login attempts",
            "retryAfter": seconds
        })),
    )
        .into_response()
}

fn forwarded_proto_is_https(headers: &HeaderMap) -> bool {
    header_value(headers, "x-forwarded-proto")
        .and_then(|value| value.split(',').next().map(str::trim).map(str::to_string))
        .is_some_and(|value| value.eq_ignore_ascii_case("https"))
}

fn host_header_port(headers: &HeaderMap) -> Option<u16> {
    let host = header_value(headers, header::HOST.as_str())?;
    let port = if let Some(rest) = host.strip_prefix('[') {
        // Bracketed IPv6 literal, e.g. `[::1]:4443`; `[::1]` has no explicit port.
        let end = rest.find(']')?;
        rest[end + 1..].trim().strip_prefix(':')?
    } else {
        host.rsplit_once(':')?.1
    };
    port.trim().parse::<u16>().ok()
}

/// Whether the session cookie should carry `Secure`.
///
/// Two independent signals are honored:
///
/// 1. `X-Forwarded-Proto: https`, set by a TLS-terminating reverse proxy. The
///    gateway trusts this header; a direct client spoofing it only prevents its
///    own cookie from being sent over plain HTTP, so this is not a security
///    regression. Proxies should overwrite (not append) the header.
/// 2. Gateway-terminated TLS: when the HTTPS listener is the only listener the
///    request must have arrived over TLS. When both listeners are enabled the
///    `Host` port must match the configured HTTPS port.
///
/// Local plain-HTTP deployments (the default) therefore keep working without
/// `Secure`.
fn session_cookie_secure(config: &GatewayConfig, headers: &HeaderMap) -> bool {
    if forwarded_proto_is_https(headers) {
        return true;
    }
    let Some(https) = config.effective_https() else {
        return false;
    };
    if config.effective_http().is_none() {
        return true;
    }
    match host_header_port(headers) {
        Some(port) => port == https.port,
        // No explicit port: only sane HTTPS default is 443.
        None => https.port == 443,
    }
}

pub(super) async fn auth_session(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Json<serde_json::Value> {
    let config = config_snapshot(&state);
    let web_auth = config.web_auth.unwrap_or_default();
    if !web_auth.enabled {
        return Json(json!({
            "authEnabled": false,
            "authenticated": true
        }));
    }

    let session = state
        .sessions
        .read_session(header_value(&headers, header::COOKIE.as_str()).as_deref());
    if let Some(session) = session {
        Json(json!({
            "authEnabled": true,
            "authenticated": true,
            "username": session.username
        }))
    } else {
        Json(json!({
            "authEnabled": true,
            "authenticated": false
        }))
    }
}

pub(super) async fn auth_login(
    State(state): State<AppState>,
    ConnectInfo(connect_info): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let config = config_snapshot(&state);
    let web_auth = config.web_auth.clone().unwrap_or_default();
    if !web_auth.enabled {
        return Json(json!({
            "success": true,
            "authEnabled": false
        }))
        .into_response();
    }

    let client_key = login_client_key(&headers, connect_info);
    if let Err(retry_after) = state.login_limiter.check(&client_key) {
        return too_many_login_attempts(retry_after);
    }

    let username = auth::sanitize_username(body.get("username").and_then(Value::as_str));
    let password = body
        .get("password")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let (Some(username), Some(password)) = (username, password) else {
        // Malformed/empty credentials count toward the per-IP failure budget
        // just like a wrong password.
        if let Some(retry_after) = state.login_limiter.record_failure(&client_key) {
            return too_many_login_attempts(retry_after);
        }
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing username or password" })),
        )
            .into_response();
    };

    let username_ok = web_auth.username.as_deref() == Some(username.as_str());
    let password_hash = web_auth.password_hash.clone();
    let password_salt = web_auth.password_salt.clone();

    // Scrypt is deliberately CPU heavy. Run it on the blocking pool and cap the
    // number of concurrent verifications so a login flood cannot exhaust the
    // async workers or spawn unbounded blocking tasks. The password is always
    // verified even when the username is wrong, keeping the response time from
    // enumerating valid usernames.
    let password_ok = match state.login_verify_permits.clone().acquire_owned().await {
        Ok(_permit) => {
            match tokio::task::spawn_blocking(move || {
                auth::verify_password(
                    &password,
                    password_hash.as_deref(),
                    password_salt.as_deref(),
                )
            })
            .await
            {
                Ok(verified) => verified,
                Err(error) => {
                    tracing::warn!("password verification task failed: {error}");
                    false
                }
            }
        }
        Err(error) => {
            tracing::warn!("password verification semaphore closed: {error}");
            false
        }
    };

    if !username_ok || !password_ok {
        record_and_broadcast_event(
            &state,
            RecordEventInput {
                event_type: "web_auth_login_failure".to_string(),
                level: Some("warn".to_string()),
                source: Some("web-auth".to_string()),
                title: Some("Web login failed".to_string()),
                message: Some("Invalid credentials".to_string()),
                ip_address: header_value(&headers, "x-forwarded-for"),
                user_agent: header_value(&headers, header::USER_AGENT.as_str()),
                ..RecordEventInput::default()
            },
        );
        if let Some(retry_after) = state.login_limiter.record_failure(&client_key) {
            return too_many_login_attempts(retry_after);
        }
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Invalid credentials" })),
        )
            .into_response();
    }

    state.login_limiter.record_success(&client_key);
    let session = state.sessions.issue_session(&username);
    record_and_broadcast_event(
        &state,
        RecordEventInput {
            event_type: "web_auth_login_success".to_string(),
            level: Some("info".to_string()),
            source: Some("web-auth".to_string()),
            title: Some("Web login succeeded".to_string()),
            message: Some(format!("Authenticated web user {username}")),
            ip_address: header_value(&headers, "x-forwarded-for"),
            user_agent: header_value(&headers, header::USER_AGENT.as_str()),
            ..RecordEventInput::default()
        },
    );
    let secure_cookie = session_cookie_secure(&config, &headers);
    match Response::builder()
        .status(StatusCode::OK)
        .header(
            header::SET_COOKIE,
            auth::build_session_cookie(&session.token, secure_cookie),
        )
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{\"success\":true}"))
    {
        Ok(response) => response,
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": error.to_string() })),
        )
            .into_response(),
    }
}

pub(super) async fn auth_logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    state.sessions.revoke_session(
        auth::get_session_token(header_value(&headers, header::COOKIE.as_str()).as_deref())
            .as_deref(),
    );
    let config = config_snapshot(&state);
    let secure_cookie = session_cookie_secure(&config, &headers);
    match Response::builder()
        .status(StatusCode::OK)
        .header(
            header::SET_COOKIE,
            auth::clear_session_cookie(secure_cookie),
        )
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{\"success\":true}"))
    {
        Ok(response) => response,
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": error.to_string() })),
        )
            .into_response(),
    }
}

pub(super) async fn api_auth_web(State(state): State<AppState>) -> Json<serde_json::Value> {
    let config = config_snapshot(&state);
    let auth = config.web_auth.unwrap_or_default();
    Json(json!({
        "enabled": auth.enabled,
        "username": auth.username.unwrap_or_default(),
        "hasPassword": auth.password_hash.is_some() && auth.password_salt.is_some()
    }))
}

pub(super) async fn api_auth_web_update(
    State(state): State<AppState>,
    Json(body): Json<UpdateWebAuthBody>,
) -> Response {
    let (mut config, config_revision) = config_snapshot_with_revision(&state);
    let current = config.web_auth.clone().unwrap_or_default();
    let normalized_username = auth::sanitize_username(body.username.as_deref());
    let raw_password = body.password.as_deref().filter(|value| !value.is_empty());

    if body.enabled && normalized_username.is_none() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Username is required when enabling authentication" })),
        )
            .into_response();
    }
    if raw_password.is_some_and(|value| value.len() < 6) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Password must be at least 6 characters" })),
        )
            .into_response();
    }

    let mut next_auth = current.clone();
    next_auth.enabled = body.enabled;
    if normalized_username.is_some() {
        next_auth.username = normalized_username.clone();
    }

    let username_changed = normalized_username.as_deref() != current.username.as_deref();
    if let Some(password) = raw_password {
        let (password_hash, password_salt) = auth::create_password_record(password);
        next_auth.password_hash = Some(password_hash);
        next_auth.password_salt = Some(password_salt);
    } else if body.enabled
        && (current.password_hash.is_none() || current.password_salt.is_none() || username_changed)
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Password must be provided when enabling authentication" })),
        )
            .into_response();
    }

    config.web_auth = Some(next_auth.clone());
    match replace_config_at_revision(&state, config, config_revision) {
        Ok(()) => {
            if !body.enabled || raw_password.is_some() || username_changed {
                state.sessions.revoke_all();
            }
            Json(json!({
                "success": true,
                "auth": {
                    "enabled": next_auth.enabled,
                    "username": next_auth.username.unwrap_or_default(),
                    "hasPassword": next_auth.password_hash.is_some() && next_auth.password_salt.is_some()
                }
            }))
            .into_response()
        }
        Err(response) => response,
    }
}
