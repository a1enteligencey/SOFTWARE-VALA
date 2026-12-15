use crate::state::AppState;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use argon2::password_hash::{rand_core::OsRng, SaltString};
use axum::{extract::State, http::{HeaderMap, StatusCode}, Json};
use ayraai_shared::{ApiError, AuthResponse, AuthUser, CsrfResponse, LoginRequest, SetupRequest};
use chrono::{Duration, Utc};
use sqlx::Row;
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

pub type ApiResult<T> = Result<Json<T>, (StatusCode, Json<ApiError>)>;

fn error(status: StatusCode, message: &str) -> (StatusCode, Json<ApiError>) {
    (status, Json(ApiError { error: message.to_owned() }))
}

fn now() -> String { Utc::now().to_rfc3339() }
fn session_expiry() -> String { (Utc::now() + Duration::hours(8)).to_rfc3339() }
fn random_token() -> String { Uuid::new_v4().simple().to_string() }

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

fn client_key(headers: &HeaderMap) -> String {
    headers.get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or("unknown")
        .to_owned()
}

fn validate_email(email: &str) -> bool {
    let mut parts = email.split('@');
    matches!(parts.next(), Some(local) if !local.is_empty())
        && matches!(parts.next(), Some(domain) if domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.'))
        && parts.next().is_none()
}

async fn audit(state: &AppState, action: &str, actor: Option<&str>, result: &str, details: Option<&str>) {
    let id = Uuid::new_v4().to_string();
    let _ = sqlx::query("INSERT INTO audit_logs(id, action, actor_email, result, details, created_at) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(id).bind(action).bind(actor).bind(result).bind(details).bind(now())
        .execute(&state.db).await;
}

pub async fn csrf_with_cookie(State(_state): State<AppState>, headers: HeaderMap) -> Result<axum::response::Response, (StatusCode, Json<ApiError>)> {
    let token = random_token();
    let body = serde_json::to_string(&CsrfResponse { csrf_token: token.clone() }).map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "failed to create CSRF token"))?;
    let mut response = axum::response::Response::new(body.into());
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert("content-type", "application/json".parse().unwrap());
    response.headers_mut().insert("set-cookie", format!("ayra_csrf={}; Path=/; Max-Age=3600; SameSite=Lax; Secure", token).parse().unwrap());
    let _ = headers;
    Ok(response)
}

pub async fn setup(State(state): State<AppState>, headers: HeaderMap, Json(req): Json<SetupRequest>) -> ApiResult<AuthResponse> {
    if !validate_csrf(&headers) { return Err(error(StatusCode::FORBIDDEN, "invalid CSRF token")); }
    let configured = state.bootstrap_token.as_deref().ok_or_else(|| error(StatusCode::FORBIDDEN, "bootstrap is not configured"))?;
    if req.bootstrap_token != configured { audit(&state, "super_admin.bootstrap", Some(&req.email), "denied", Some("invalid bootstrap token")).await; return Err(error(StatusCode::FORBIDDEN, "invalid bootstrap token")); }
    if !validate_email(&req.email) || req.password.len() < 12 { return Err(error(StatusCode::BAD_REQUEST, "valid email and 12+ character password required")); }
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM super_admins").fetch_one(&state.db).await.map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    if count != 0 { audit(&state, "super_admin.bootstrap", Some(&req.email), "denied", Some("bootstrap already completed")).await; return Err(error(StatusCode::CONFLICT, "bootstrap already completed")); }
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default().hash_password(req.password.as_bytes(), &salt).map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "password hashing failed"))?.to_string();
    let id = Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO super_admins(id,email,password_hash,role,created_at) VALUES (?, ?, ?, 'super_admin', ?)")
        .bind(&id).bind(req.email.trim().to_lowercase()).bind(hash).bind(now()).execute(&state.db).await.map_err(|_| error(StatusCode::CONFLICT, "account already exists"))?;
    audit(&state, "super_admin.bootstrap", Some(&req.email), "success", None).await;
    Ok(Json(AuthResponse { authenticated: false, user: None }))
}

pub async fn login(State(state): State<AppState>, headers: HeaderMap, Json(req): Json<LoginRequest>) -> Result<axum::response::Response, (StatusCode, Json<ApiError>)> {
    if !validate_csrf(&headers) { return Err(error(StatusCode::FORBIDDEN, "invalid CSRF token")); }
    let key = client_key(&headers);
    let mut attempts = state.login_attempts.lock().await;
    let entry = attempts.entry(key.clone()).or_insert(crate::state::LoginWindow { attempts: 0, reset_at: Instant::now() + StdDuration::from_secs(900) });
    if entry.reset_at <= Instant::now() { entry.attempts = 0; entry.reset_at = Instant::now() + StdDuration::from_secs(900); }
    if entry.attempts >= 5 { audit(&state, "auth.login", Some(&req.email), "rate_limited", None).await; return Err(error(StatusCode::TOO_MANY_REQUESTS, "too many login attempts")); }
    let row = sqlx::query("SELECT id,email,password_hash,role FROM super_admins WHERE email = ?")
        .bind(req.email.trim().to_lowercase()).fetch_optional(&state.db).await.map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let valid = if let Some(ref row) = row {
        let hash: String = row.get("password_hash");
        PasswordHash::new(&hash).ok().and_then(|parsed| Argon2::default().verify_password(req.password.as_bytes(), &parsed).ok()).is_some()
    } else { false };
    if !valid { entry.attempts += 1; audit(&state, "auth.login", Some(&req.email), "denied", None).await; return Err(error(StatusCode::UNAUTHORIZED, "invalid credentials")); }
    entry.attempts = 0;
    let row = row.ok_or_else(|| error(StatusCode::UNAUTHORIZED, "invalid credentials"))?;
    let admin_id: String = row.get("id");
    let email: String = row.get("email");
    let role: String = row.get("role");
    drop(attempts);
    let session_id = random_token();
    sqlx::query("INSERT INTO sessions(id,admin_id,expires_at,created_at) VALUES (?, ?, ?, ?)")
        .bind(&session_id).bind(&admin_id).bind(session_expiry()).bind(now()).execute(&state.db).await.map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "session creation failed"))?;
    audit(&state, "auth.login", Some(&email), "success", None).await;
    let body = serde_json::to_string(&AuthResponse { authenticated: true, user: Some(AuthUser { id: admin_id, email, role }) }).map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "response encoding failed"))?;
    let mut response = axum::response::Response::new(body.into());
    response.headers_mut().insert("content-type", "application/json".parse().unwrap());
    response.headers_mut().insert("set-cookie", format!("ayra_session={}; Path=/; Max-Age=28800; HttpOnly; SameSite=Lax; Secure", session_id).parse().unwrap());
    Ok(response)
}

pub async fn current_admin(state: &AppState, headers: &HeaderMap) -> Option<AuthUser> {
    let session = cookie_value(headers, "ayra_session")?;
    let row = sqlx::query("SELECT a.id,a.email,a.role FROM sessions s JOIN super_admins a ON a.id=s.admin_id WHERE s.id=? AND s.expires_at > ?")
        .bind(session).bind(now()).fetch_optional(&state.db).await.ok()??;
    Some(AuthUser { id: row.get("id"), email: row.get("email"), role: row.get("role") })
}

pub async fn me(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<AuthResponse> {
    match current_admin(&state, &headers).await {
        Some(user) => Ok(Json(AuthResponse { authenticated: true, user: Some(user) })),
        None => Err(error(StatusCode::UNAUTHORIZED, "authentication required")),
    }
}

pub async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Result<axum::response::Response, (StatusCode, Json<ApiError>)> {
    if !validate_csrf(&headers) { return Err(error(StatusCode::FORBIDDEN, "invalid CSRF token")); }
    let admin = current_admin(&state, &headers).await.ok_or_else(|| error(StatusCode::UNAUTHORIZED, "authentication required"))?;
    if let Some(session) = cookie_value(&headers, "ayra_session") { let _ = sqlx::query("DELETE FROM sessions WHERE id=?").bind(session).execute(&state.db).await; }
    audit(&state, "auth.logout", Some(&admin.email), "success", None).await;
    let mut response = axum::response::Response::new("{}".into());
    response.headers_mut().insert("content-type", "application/json".parse().unwrap());
    response.headers_mut().insert("set-cookie", "ayra_session=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax; Secure".parse().unwrap());
    Ok(response)
}

pub async fn require_admin(state: &AppState, headers: &HeaderMap) -> Result<AuthUser, (StatusCode, Json<ApiError>)> {
    let admin = current_admin(state, headers).await.ok_or_else(|| error(StatusCode::UNAUTHORIZED, "authentication required"))?;
    if admin.role != "super_admin" { return Err(error(StatusCode::FORBIDDEN, "super admin role required")); }
    Ok(admin)
}
