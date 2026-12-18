use crate::{audit, state::AppState};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use argon2::password_hash::{rand_core::OsRng, SaltString};
use axum::{extract::State, http::{HeaderMap, StatusCode}, Json};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ayraai_shared::{ApiError, AuthResponse, AuthUser, CsrfResponse, LoginRequest, SetupRequest};
use chrono::{Duration, Utc};
use sha2::{Digest, Sha256};
use sqlx::Row;
use std::env::VarError;
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

const LOGIN_WINDOW: StdDuration = StdDuration::from_secs(900);
const MAX_LOGIN_WINDOWS: usize = 4096;

pub type ApiResult<T> = Result<Json<T>, (StatusCode, Json<ApiError>)>;

fn error(status: StatusCode, message: &str) -> (StatusCode, Json<ApiError>) { (status, Json(ApiError { error: message.to_owned() })) }
fn now() -> String { Utc::now().to_rfc3339() }
fn session_expiry() -> String { (Utc::now() + Duration::hours(8)).to_rfc3339() }
fn random_token() -> String { Uuid::new_v4().simple().to_string() }

fn cookie_domain_attribute(value: Option<&str>) -> Option<String> {
    let value = value?.trim();
    let domain = value.strip_prefix('.').unwrap_or(value);
    if domain.is_empty()
        || domain.split('.').any(|label| {
            label.is_empty()
                || label.starts_with('-')
                || label.ends_with('-')
                || !label.chars().all(|character| character.is_ascii_alphanumeric() || character == '-')
        })
    {
        return None;
    }
    Some(format!("; Domain={value}"))
}

fn configured_cookie_domain() -> Result<String, ()> {
    match std::env::var("AYRA_COOKIE_DOMAIN") {
        Ok(value) => cookie_domain_attribute(Some(&value)).ok_or(()),
        Err(VarError::NotPresent) => Ok(String::new()),
        Err(_) => Err(()),
    }
}

fn expire_host_cookie<B>(response: &mut axum::http::Response<B>, name: &str, http_only: bool) {
    let http_only = if http_only { "; HttpOnly" } else { "" };
    response.headers_mut().append(
        "set-cookie",
        format!("{name}=; Path=/; Max-Age=0{http_only}; SameSite=Lax; Secure")
            .parse()
            .unwrap(),
    );
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers.get("cookie")?.to_str().ok()?.split(';').find_map(|part| {
        let (key, value) = part.trim().split_once('=')?;
        (key == name).then(|| value.to_owned())
    })
}

pub fn validate_csrf(headers: &HeaderMap) -> bool {
    match (cookie_value(headers, "ayra_csrf"), headers.get("x-csrf-token").and_then(|v| v.to_str().ok())) {
        (Some(cookie), Some(header)) => !cookie.is_empty() && cookie == header,
        _ => false,
    }
}

fn client_key(headers: &HeaderMap, email: &str) -> String {
    // Nginx overwrites X-Real-IP; X-Forwarded-For can contain attacker-controlled entries.
    let client_ip = headers
        .get("x-real-ip")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<std::net::IpAddr>().ok())
        .map(|value| value.to_string())
        .unwrap_or_else(|| "unknown".to_owned());
    let mut hasher = Sha256::new();
    hasher.update(client_ip.as_bytes());
    hasher.update([0]);
    hasher.update(email.as_bytes());
    URL_SAFE_NO_PAD.encode(hasher.finalize())
}

fn validate_email(email: &str) -> bool {
    let mut parts = email.split('@');
    matches!(parts.next(), Some(local) if !local.is_empty()) && matches!(parts.next(), Some(domain) if domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.')) && parts.next().is_none()
}

async fn audit(
    state: &AppState,
    action: &str,
    actor: Option<&str>,
    result: &str,
    details: Option<&str>,
) -> Result<(), (StatusCode, Json<ApiError>)> {
    let mut transaction = state.db.begin().await.map_err(|db_error| {
        tracing::error!(action, reason = %db_error, "audit log write failed");
        error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed")
    })?;
    audit::record(&mut transaction, action, actor, result, details)
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    transaction.commit().await.map_err(|db_error| {
        tracing::error!(action, reason = %db_error, "audit log write failed");
        error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed")
    })?;
    Ok(())
}

pub async fn csrf_with_cookie(State(_state): State<AppState>, _headers: HeaderMap) -> Result<axum::response::Response, (StatusCode, Json<ApiError>)> {
    let cookie_domain = configured_cookie_domain().map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "cookie domain configuration invalid"))?;
    let token = random_token();
    let body = serde_json::to_string(&CsrfResponse { csrf_token: token.clone() }).map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "failed to create CSRF token"))?;
    let mut response = axum::response::Response::new(body.into());
    response.headers_mut().insert("content-type", "application/json".parse().unwrap());
    if !cookie_domain.is_empty() {
        expire_host_cookie(&mut response, "ayra_csrf", false);
    }
    response.headers_mut().append("set-cookie", format!("ayra_csrf={}; Path=/{cookie_domain}; Max-Age=3600; SameSite=Lax; Secure", token).parse().unwrap());
    Ok(response)
}

pub async fn setup(State(state): State<AppState>, headers: HeaderMap, Json(req): Json<SetupRequest>) -> ApiResult<AuthResponse> {
    if !validate_csrf(&headers) { return Err(error(StatusCode::FORBIDDEN, "invalid CSRF token")); }
    let configured = state.bootstrap_token.as_deref().ok_or_else(|| error(StatusCode::FORBIDDEN, "bootstrap is not configured"))?;
    if req.bootstrap_token != configured { audit(&state, "super_admin.bootstrap", Some(&req.email), "denied", Some("invalid bootstrap token")).await?; return Err(error(StatusCode::FORBIDDEN, "invalid bootstrap token")); }
    if !validate_email(&req.email) || req.password.len() < 12 { return Err(error(StatusCode::BAD_REQUEST, "valid email and 12+ character password required")); }
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM super_admins").fetch_one(&state.db).await.map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    if count != 0 { audit(&state, "super_admin.bootstrap", Some(&req.email), "denied", Some("bootstrap already completed")).await?; return Err(error(StatusCode::CONFLICT, "bootstrap already completed")); }
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default().hash_password(req.password.as_bytes(), &salt).map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "password hashing failed"))?.to_string();
    let id = Uuid::new_v4().to_string();
    let mut transaction = state.db.begin().await.map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    sqlx::query("INSERT INTO super_admins(id,email,password_hash,role,created_at) VALUES (?, ?, ?, 'super_admin', ?)")
        .bind(&id).bind(req.email.trim().to_lowercase()).bind(hash).bind(now()).execute(&mut *transaction).await.map_err(|_| error(StatusCode::CONFLICT, "account already exists"))?;
    audit::record(&mut transaction, "super_admin.bootstrap", Some(&req.email), "success", None)
        .await.map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    transaction.commit().await.map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "super-admin setup failed"))?;
    Ok(Json(AuthResponse { authenticated: false, user: None }))
}

async fn verify_hash(hash: &str, password: &str) -> bool {
    PasswordHash::new(hash).ok().and_then(|parsed| Argon2::default().verify_password(password.as_bytes(), &parsed).ok()).is_some()
}

pub async fn login(State(state): State<AppState>, headers: HeaderMap, Json(req): Json<LoginRequest>) -> Result<axum::response::Response, (StatusCode, Json<ApiError>)> {
    if !validate_csrf(&headers) { return Err(error(StatusCode::FORBIDDEN, "invalid CSRF token")); }
    let cookie_domain = configured_cookie_domain().map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "cookie domain configuration invalid"))?;
    let email = req.email.trim().to_lowercase();
    let key = client_key(&headers, &email);
    let mut attempts = state.login_attempts.lock().await;
    let window_now = Instant::now();
    attempts.retain(|_, entry| entry.reset_at > window_now);
    if !attempts.contains_key(&key) && attempts.len() >= MAX_LOGIN_WINDOWS {
        audit(&state, "auth.login", Some(&req.email), "rate_limited", Some("login throttle capacity reached")).await?;
        return Err(error(StatusCode::TOO_MANY_REQUESTS, "too many login attempts"));
    }
    let entry = attempts.entry(key).or_insert(crate::state::LoginWindow { attempts: 0, reset_at: window_now + LOGIN_WINDOW });
    if entry.attempts >= 5 { audit(&state, "auth.login", Some(&req.email), "rate_limited", None).await?; return Err(error(StatusCode::TOO_MANY_REQUESTS, "too many login attempts")); }

    let super_row = sqlx::query("SELECT id,email,password_hash,role FROM super_admins WHERE email=?")
        .bind(&email).fetch_optional(&state.db).await.map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let user_row = if super_row.is_none() {
        sqlx::query("SELECT id,email,password_hash,role,status FROM users WHERE email=?")
            .bind(&email).fetch_optional(&state.db).await.map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?
    } else { None };

    let (id, email, role, actor_kind, valid) = if let Some(row) = super_row {
        let hash: String = row.get("password_hash");
        (row.get::<String,_>("id"), row.get::<String,_>("email"), row.get::<String,_>("role"), "super_admin".to_owned(), verify_hash(&hash, &req.password).await)
    } else if let Some(row) = user_row {
        let hash: String = row.get("password_hash");
        let status: String = row.get("status");
        (row.get::<String,_>("id"), row.get::<String,_>("email"), row.get::<String,_>("role"), "user".to_owned(), status == "active" && verify_hash(&hash, &req.password).await)
    } else { (String::new(), String::new(), String::new(), String::new(), false) };

    if !valid { entry.attempts += 1; audit(&state, "auth.login", Some(&req.email), "denied", None).await?; return Err(error(StatusCode::UNAUTHORIZED, "invalid credentials")); }
    entry.attempts = 0;
    drop(attempts);
    let session_id = random_token();
    let mut transaction = state.db.begin().await.map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "session creation failed"))?;
    sqlx::query("INSERT INTO sessions(id,admin_id,actor_kind,expires_at,created_at) VALUES (?, ?, ?, ?, ?)")
        .bind(&session_id).bind(&id).bind(&actor_kind).bind(session_expiry()).bind(now()).execute(&mut *transaction).await.map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "session creation failed"))?;
    audit::record(&mut transaction, "auth.login", Some(&email), "success", None)
        .await.map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    transaction.commit().await.map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "session creation failed"))?;
    let body = serde_json::to_string(&AuthResponse { authenticated: true, user: Some(AuthUser { id, email, role }) }).map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "response encoding failed"))?;
    let mut response = axum::response::Response::new(body.into());
    response.headers_mut().insert("content-type", "application/json".parse().unwrap());
    if !cookie_domain.is_empty() {
        expire_host_cookie(&mut response, "ayra_session", true);
    }
    response.headers_mut().append("set-cookie", format!("ayra_session={}; Path=/{cookie_domain}; Max-Age=28800; HttpOnly; SameSite=Lax; Secure", session_id).parse().unwrap());
    Ok(response)
}

pub async fn current_actor(state: &AppState, headers: &HeaderMap) -> Option<AuthUser> {
    let session = cookie_value(headers, "ayra_session")?;
    let row = sqlx::query("SELECT s.actor_kind,a.id,a.email,a.role FROM sessions s JOIN super_admins a ON s.actor_kind='super_admin' AND a.id=s.admin_id WHERE s.id=? AND s.expires_at > ? UNION ALL SELECT s.actor_kind,a.id,a.email,a.role FROM sessions s JOIN users a ON s.actor_kind='user' AND a.id=s.admin_id WHERE s.id=? AND s.expires_at > ? AND a.status='active'")
        .bind(&session).bind(now()).bind(&session).bind(now()).fetch_optional(&state.db).await.ok()??;
    Some(AuthUser { id: row.get("id"), email: row.get("email"), role: row.get("role") })
}

pub async fn me(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<AuthResponse> {
    match current_actor(&state, &headers).await {
        Some(user) => Ok(Json(AuthResponse { authenticated: true, user: Some(user) })),
        None => Ok(Json(AuthResponse { authenticated: false, user: None })),
    }
}

pub async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Result<axum::response::Response, (StatusCode, Json<ApiError>)> {
    if !validate_csrf(&headers) { return Err(error(StatusCode::FORBIDDEN, "invalid CSRF token")); }
    let cookie_domain = configured_cookie_domain().map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "cookie domain configuration invalid"))?;
    let actor = current_actor(&state, &headers).await.ok_or_else(|| error(StatusCode::UNAUTHORIZED, "authentication required"))?;
    let mut transaction = state.db.begin().await.map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "session revocation failed"))?;
    if let Some(session) = cookie_value(&headers, "ayra_session") {
        sqlx::query("DELETE FROM sessions WHERE id=?").bind(session).execute(&mut *transaction).await
            .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "session revocation failed"))?;
    }
    audit::record(&mut transaction, "auth.logout", Some(&actor.email), "success", None)
        .await.map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    transaction.commit().await.map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "session revocation failed"))?;
    let mut response = axum::response::Response::new("{}".into());
    response.headers_mut().insert("content-type", "application/json".parse().unwrap());
    if !cookie_domain.is_empty() {
        expire_host_cookie(&mut response, "ayra_session", true);
    }
    response.headers_mut().append("set-cookie", format!("ayra_session=; Path=/{cookie_domain}; Max-Age=0; HttpOnly; SameSite=Lax; Secure").parse().unwrap());
    Ok(response)
}

pub async fn require_roles(state: &AppState, headers: &HeaderMap, roles: &[&str]) -> Result<AuthUser, (StatusCode, Json<ApiError>)> {
    let actor = current_actor(state, headers).await.ok_or_else(|| error(StatusCode::UNAUTHORIZED, "authentication required"))?;
    if !roles.contains(&actor.role.as_str()) { return Err(error(StatusCode::FORBIDDEN, "role not permitted")); }
    Ok(actor)
}

pub async fn require_admin(state: &AppState, headers: &HeaderMap) -> Result<AuthUser, (StatusCode, Json<ApiError>)> { require_roles(state, headers, &["super_admin"]).await }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db, state::LoginWindow};
    use argon2::password_hash::{rand_core::OsRng, SaltString};
    use std::{collections::HashMap, sync::Arc};
    use tempfile::TempDir;
    use tokio::sync::Mutex;

    async fn test_state(root: &TempDir) -> AppState {
        let db = db::connect(root.path().join("auth-audit.db").to_str().unwrap())
            .await
            .unwrap();
        db::migrate(&db).await.unwrap();
        AppState {
            db,
            bootstrap_token: None,
            login_attempts: Arc::new(Mutex::new(HashMap::<String, LoginWindow>::new())),
        }
    }

    #[tokio::test]
    async fn rotating_forwarded_for_does_not_bypass_login_throttle() {
        let root = tempfile::tempdir().unwrap();
        let state = test_state(&root).await;
        let email = "missing@example.test";

        for last_octet in 1..=5 {
            let mut headers = HeaderMap::new();
            headers.insert("cookie", "ayra_csrf=test-token".parse().unwrap());
            headers.insert("x-csrf-token", "test-token".parse().unwrap());
            headers.insert("x-real-ip", "203.0.113.10".parse().unwrap());
            headers.insert(
                "x-forwarded-for",
                format!("198.51.100.{last_octet}").parse().unwrap(),
            );
            let error = login(
                State(state.clone()),
                headers,
                Json(LoginRequest {
                    email: email.to_owned(),
                    password: String::new(),
                }),
            )
            .await
            .unwrap_err();
            assert_eq!(error.0, StatusCode::UNAUTHORIZED);
        }

        let mut headers = HeaderMap::new();
        headers.insert("cookie", "ayra_csrf=test-token".parse().unwrap());
        headers.insert("x-csrf-token", "test-token".parse().unwrap());
        headers.insert("x-real-ip", "203.0.113.10".parse().unwrap());
        headers.insert("x-forwarded-for", "198.51.100.99".parse().unwrap());
        let error = login(
            State(state),
            headers,
            Json(LoginRequest {
                email: email.to_owned(),
                password: String::new(),
            }),
        )
        .await
        .unwrap_err();

        assert_eq!(error.0, StatusCode::TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn login_throttle_window_map_is_bounded() {
        let root = tempfile::tempdir().unwrap();
        let state = test_state(&root).await;
        {
            let mut attempts = state.login_attempts.lock().await;
            let reset_at = Instant::now() + LOGIN_WINDOW;
            for index in 0..MAX_LOGIN_WINDOWS {
                attempts.insert(
                    format!("window-{index}"),
                    LoginWindow {
                        attempts: 0,
                        reset_at,
                    },
                );
            }
        }

        let mut headers = HeaderMap::new();
        headers.insert("cookie", "ayra_csrf=test-token".parse().unwrap());
        headers.insert("x-csrf-token", "test-token".parse().unwrap());
        headers.insert("x-real-ip", "203.0.113.11".parse().unwrap());
        let error = login(
            State(state.clone()),
            headers,
            Json(LoginRequest {
                email: "new@example.test".to_owned(),
                password: String::new(),
            }),
        )
        .await
        .unwrap_err();

        assert_eq!(error.0, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(state.login_attempts.lock().await.len(), MAX_LOGIN_WINDOWS);
    }

    #[tokio::test]
    async fn disabled_user_session_is_unauthorized() {
        let root = tempfile::tempdir().unwrap();
        let state = test_state(&root).await;
        sqlx::query(
            "INSERT INTO users(id,email,role,tenant_id,password_hash,status,created_at) VALUES(?, ?, ?, NULL, ?, ?, ?)",
        )
        .bind("disabled-user")
        .bind("disabled@example.test")
        .bind("developer")
        .bind("unused")
        .bind("disabled")
        .bind(now())
        .execute(&state.db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO sessions(id,admin_id,actor_kind,expires_at,created_at) VALUES(?, ?, 'user', ?, ?)",
        )
        .bind("disabled-session")
        .bind("disabled-user")
        .bind(session_expiry())
        .bind(now())
        .execute(&state.db)
        .await
        .unwrap();

        let mut headers = HeaderMap::new();
        headers.insert("cookie", "ayra_session=disabled-session".parse().unwrap());
        let error = require_roles(&state, &headers, &["developer"])
            .await
            .unwrap_err();

        assert_eq!(error.0, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn failed_audit_write_rolls_back_critical_login() {
        let root = tempfile::tempdir().unwrap();
        let state = test_state(&root).await;
        let email = "owner@example.test";
        let password = "correct horse battery staple";
        let hash = Argon2::default()
            .hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng))
            .unwrap()
            .to_string();
        sqlx::query("INSERT INTO super_admins(id,email,password_hash,role,created_at) VALUES('admin-id',?,?, 'super_admin',?)")
            .bind(email)
            .bind(hash)
            .bind(now())
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("DROP TABLE audit_logs")
            .execute(&state.db)
            .await
            .unwrap();

        let mut headers = HeaderMap::new();
        headers.insert("cookie", "ayra_csrf=test-token".parse().unwrap());
        headers.insert("x-csrf-token", "test-token".parse().unwrap());
        let error = login(
            State(state.clone()),
            headers,
            Json(LoginRequest {
                email: email.to_owned(),
                password: password.to_owned(),
            }),
        )
        .await
        .unwrap_err();

        assert_eq!(error.0, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(error.1 .0.error, "audit log write failed");
        let sessions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(sessions, 0);
    }

    #[test]
    fn cookie_domain_is_validated_and_emitted_for_subdomains() {
        assert_eq!(
            cookie_domain_attribute(Some(".ayraai.tech")).as_deref(),
            Some("; Domain=.ayraai.tech"),
        );
        assert!(cookie_domain_attribute(Some("bad;domain")).is_none());
        assert!(cookie_domain_attribute(Some(".ayraai..tech")).is_none());
        assert!(cookie_domain_attribute(None).is_none());
    }

    #[test]
    fn expiring_legacy_cookie_preserves_shared_cookie_header() {
        let mut response = axum::response::Response::new(());
        response.headers_mut().append(
            "set-cookie",
            "ayra_session=shared; Path=/; Domain=.ayraai.tech"
                .parse()
                .unwrap(),
        );
        expire_host_cookie(&mut response, "ayra_session", true);

        let cookies: Vec<_> = response
            .headers()
            .get_all("set-cookie")
            .iter()
            .map(|value| value.to_str().unwrap())
            .collect();
        assert_eq!(cookies.len(), 2);
        assert!(cookies[0].contains("Domain=.ayraai.tech"));
        assert!(cookies[1].contains("Path=/; Max-Age=0; HttpOnly"));
    }
}
