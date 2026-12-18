use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use chrono::Utc;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use std::time::Duration;
use uuid::Uuid;

use crate::state::AppState;

type ApiResult<T> = Result<T, Response>;
const PAIR_TTL_SECONDS: i64 = 600;
const MISSED_HEARTBEAT_SECONDS: i64 = 3 * 24 * 60 * 60;
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

pub async fn migrate(db: &SqlitePool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS device_pairing_codes (
            id TEXT PRIMARY KEY,
            device_code_hash TEXT NOT NULL UNIQUE,
            user_code_hash TEXT NOT NULL UNIQUE,
            tenant_id TEXT,
            user_id TEXT,
            entitlement TEXT NOT NULL DEFAULT 'trial' CHECK(entitlement IN ('trial','paid')),
            status TEXT NOT NULL CHECK(status IN ('pending','approved','paired','expired')),
            request_ip_hash TEXT,
            created_at INTEGER NOT NULL,
            expires_at INTEGER NOT NULL,
            approved_at INTEGER,
            used_at INTEGER
        );
        CREATE INDEX IF NOT EXISTS idx_pairing_status_expiry
            ON device_pairing_codes(status, expires_at);
        CREATE INDEX IF NOT EXISTS idx_pairing_ip_created
            ON device_pairing_codes(request_ip_hash, created_at);
        CREATE TABLE IF NOT EXISTS devices (
            id TEXT PRIMARY KEY,
            tenant_id TEXT NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
            user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            public_key TEXT NOT NULL UNIQUE,
            hardware_hash TEXT NOT NULL,
            pairing_code_hash TEXT NOT NULL,
            entitlement TEXT NOT NULL DEFAULT 'trial' CHECK(entitlement IN ('trial','paid')),
            status TEXT NOT NULL CHECK(status IN ('active','paused','revoked')),
            paired_at INTEGER NOT NULL,
            last_seen INTEGER NOT NULL,
            revoked_at INTEGER,
            last_client_time INTEGER
        );
        CREATE UNIQUE INDEX IF NOT EXISTS idx_devices_fingerprint
            ON devices(hardware_hash);
        CREATE INDEX IF NOT EXISTS idx_devices_status_seen
            ON devices(status, last_seen);
        CREATE TABLE IF NOT EXISTS device_leases (
            lease_id TEXT PRIMARY KEY,
            device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            issued_at INTEGER NOT NULL,
            expires_at INTEGER NOT NULL,
            status TEXT NOT NULL CHECK(status IN ('active','revoked','expired'))
        );
        CREATE INDEX IF NOT EXISTS idx_device_leases_device
            ON device_leases(device_id, status);
        CREATE TABLE IF NOT EXISTS device_revocations (
            lease_id TEXT PRIMARY KEY,
            device_id TEXT NOT NULL,
            revoked_at INTEGER NOT NULL,
            reason TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS device_heartbeats (
            nonce_hash TEXT PRIMARY KEY,
            device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            received_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS device_trial_state (
            device_id TEXT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
            tenant_id TEXT NOT NULL,
            user_id TEXT NOT NULL,
            started_at INTEGER NOT NULL,
            expires_at INTEGER NOT NULL,
            last_checkin_at INTEGER NOT NULL,
            last_client_time INTEGER NOT NULL,
            status TEXT NOT NULL CHECK(status IN ('active','expired','revoked'))
        );
        CREATE TABLE IF NOT EXISTS device_liveness_challenges (
            id TEXT PRIMARY KEY,
            device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            nonce TEXT NOT NULL,
            action TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            expires_at INTEGER NOT NULL,
            status TEXT NOT NULL CHECK(status IN ('pending','verified','failed','expired'))
        );
        CREATE TABLE IF NOT EXISTS liveness_consent_audit (
            id TEXT PRIMARY KEY,
            device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            user_id TEXT NOT NULL,
            action TEXT NOT NULL,
            provider TEXT,
            challenge_id TEXT,
            result TEXT NOT NULL,
            created_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS device_audit_events (
            id TEXT PRIMARY KEY,
            device_id TEXT,
            action TEXT NOT NULL,
            actor TEXT,
            details TEXT,
            created_at INTEGER NOT NULL
        );
        "#,
    )
    .execute(db)
    .await?;
    for (table, column, definition) in [
        ("device_pairing_codes", "entitlement", "TEXT NOT NULL DEFAULT 'trial'"),
        ("devices", "entitlement", "TEXT NOT NULL DEFAULT 'trial'"),
    ] {
        let exists: bool = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM pragma_table_info(?) WHERE name=?",
        )
        .bind(table)
        .bind(column)
        .fetch_one(db)
        .await?
            > 0;
        if !exists {
            sqlx::query(&format!(
                "ALTER TABLE {table} ADD COLUMN {column} {definition}"
            ))
            .execute(db)
            .await?;
        }
    }
    Ok(())
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/devices/pairing-codes", post(create_pairing))
        .route("/api/devices/pairing-codes/status", post(pairing_status))
        .route("/api/devices/pairing-codes/bind", post(bind_device))
        .route("/api/devices/lease-key", get(lease_key))
        .route("/api/devices/heartbeat", post(heartbeat))
        .route("/api/devices/trial/start", post(trial_start))
        .route("/api/devices/trial/check-in", post(trial_checkin))
        .route("/api/devices/tamper-report", post(tamper_report))
        .route("/api/devices/revocations", get(revocations))
        .route("/api/devices/liveness/challenge", post(liveness_challenge))
        .route("/api/devices/liveness/verify", post(liveness_verify))
        .route("/api/super-admin/devices", get(admin_devices))
        .route("/api/super-admin/device-pairings", get(admin_pairings))
        .route(
            "/api/super-admin/device-pairings/approve",
            post(approve_pairing),
        )
        .route(
            "/api/super-admin/devices/{id}/revoke",
            post(revoke_device),
        )
        .route("/api/super-admin/devices/{id}/pause", post(pause_device))
        .route("/api/super-admin/devices/{id}/resume", post(resume_device))
        .with_state(state)
}

fn error_response(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

fn db_error(error: impl std::fmt::Display) -> Response {
    tracing::error!(reason = %error, "device protection database operation failed");
    error_response(StatusCode::INTERNAL_SERVER_ERROR, "device service unavailable")
}

fn csrf_valid(headers: &HeaderMap) -> bool {
    let cookie = headers
        .get("cookie")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let cookie_token = cookie
        .split(';')
        .map(str::trim)
        .find_map(|part| part.strip_prefix("ayra_csrf="));
    let header_token = headers
        .get("x-csrf-token")
        .and_then(|value| value.to_str().ok());
    matches!((cookie_token, header_token), (Some(a), Some(b)) if !a.is_empty() && a == b)
}

async fn require_admin(
    state: &AppState,
    headers: &HeaderMap,
    write: bool,
) -> ApiResult<()> {
    if write && !csrf_valid(headers) {
        return Err(error_response(
            StatusCode::FORBIDDEN,
            "invalid CSRF token",
        ));
    }
    crate::auth::require_admin(state, headers)
        .await
        .map(|_| ())
        .map_err(|(status, _)| error_response(status, "super-admin access required"))
}

fn now() -> i64 {
    Utc::now().timestamp()
}

fn digest(value: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(value.as_bytes()))
}

fn random_token(byte_count: usize) -> String {
    let mut bytes = vec![0; byte_count];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn user_code() -> String {
    let mut bytes = [0; 8];
    OsRng.fill_bytes(&mut bytes);
    bytes
        .iter()
        .map(|byte| CODE_ALPHABET[*byte as usize % CODE_ALPHABET.len()] as char)
        .collect()
}

fn hardware_hash_valid(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn nonce_valid(value: &str) -> bool {
    (16..=128).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn signing_key() -> ApiResult<SigningKey> {
    let raw = std::env::var("AYRA_LEASE_SIGNING_KEY").map_err(|_| {
        error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "lease signing key is not configured",
        )
    })?;
    let bytes = STANDARD.decode(raw.trim()).map_err(|_| {
        error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "lease signing key is invalid",
        )
    })?;
    let seed: [u8; 32] = bytes.try_into().map_err(|_| {
        error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "lease signing key is invalid",
        )
    })?;
    Ok(SigningKey::from_bytes(&seed))
}

#[derive(Serialize, Deserialize, Clone)]
struct LeaseClaims {
    sub: String,
    tenant_id: String,
    user_id: String,
    jti: String,
    code_hash: String,
    iat: i64,
    exp: i64,
    offline_grace_seconds: i64,
    trial: bool,
}

fn sign_payload<T: Serialize>(key: &SigningKey, value: &T) -> ApiResult<String> {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"EdDSA","typ":"JWT"}"#);
    let payload = URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(value)
            .map_err(|_| error_response(StatusCode::INTERNAL_SERVER_ERROR, "lease serialization failed"))?,
    );
    let input = format!("{header}.{payload}");
    let signature = key.sign(input.as_bytes());
    Ok(format!(
        "{input}.{}",
        URL_SAFE_NO_PAD.encode(signature.to_bytes())
    ))
}

fn verify_lease(token: &str, key: &SigningKey) -> ApiResult<LeaseClaims> {
    let mut parts = token.split('.');
    let (Some(header_encoded), Some(payload_encoded), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(error_response(StatusCode::UNAUTHORIZED, "invalid lease"));
    };
    let header: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD
            .decode(header_encoded)
            .map_err(|_| error_response(StatusCode::UNAUTHORIZED, "invalid lease"))?,
    )
    .map_err(|_| error_response(StatusCode::UNAUTHORIZED, "invalid lease"))?;
    if header.get("alg").and_then(Value::as_str) != Some("EdDSA") {
        return Err(error_response(StatusCode::UNAUTHORIZED, "invalid lease"));
    }
    let signature = Signature::from_slice(
        &URL_SAFE_NO_PAD
            .decode(signature)
            .map_err(|_| error_response(StatusCode::UNAUTHORIZED, "invalid lease"))?,
    )
    .map_err(|_| error_response(StatusCode::UNAUTHORIZED, "invalid lease"))?;
    key.verifying_key()
        .verify(
            format!("{header_encoded}.{payload_encoded}").as_bytes(),
            &signature,
        )
        .map_err(|_| error_response(StatusCode::UNAUTHORIZED, "invalid lease"))?;
    let claims: LeaseClaims = serde_json::from_slice(
        &URL_SAFE_NO_PAD
            .decode(payload_encoded)
            .map_err(|_| error_response(StatusCode::UNAUTHORIZED, "invalid lease"))?,
    )
    .map_err(|_| error_response(StatusCode::UNAUTHORIZED, "invalid lease"))?;
    if claims.exp <= now() || claims.iat > now() + 60 {
        return Err(error_response(
            StatusCode::UNAUTHORIZED,
            "lease expired or not yet valid",
        ));
    }
    Ok(claims)
}

fn lease_ttl_seconds() -> ApiResult<i64> {
    let raw = std::env::var("AYRA_DEVICE_LEASE_SECONDS").unwrap_or_else(|_| "86400".to_owned());
    let seconds = raw.parse::<i64>().map_err(|_| {
        error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "invalid lease TTL configuration",
        )
    })?;
    Ok(clamp_lease_ttl(seconds))
}

fn clamp_lease_ttl(seconds: i64) -> i64 {
    seconds.clamp(3600, 7 * 24 * 60 * 60)
}

fn issue_lease(
    device_id: &str,
    tenant_id: &str,
    user_id: &str,
    code_hash: &str,
    trial: bool,
) -> ApiResult<(String, String, i64)> {
    issue_lease_until(device_id, tenant_id, user_id, code_hash, trial, None)
}

fn issue_lease_until(
    device_id: &str,
    tenant_id: &str,
    user_id: &str,
    code_hash: &str,
    trial: bool,
    maximum_expiry: Option<i64>,
) -> ApiResult<(String, String, i64)> {
    let key = signing_key()?;
    let issued_at = now();
    let lease_id = Uuid::new_v4().to_string();
    let ttl = lease_ttl_seconds()?;
    let default_expiry = issued_at + if trial { ttl.min(24 * 60 * 60) } else { ttl };
    let expires_at = maximum_expiry.map_or(default_expiry, |expiry| expiry.min(default_expiry));
    let offline_grace_seconds = if trial { 24 * 60 * 60 } else { 7 * 24 * 60 * 60 };
    let claims = LeaseClaims {
        sub: device_id.to_owned(),
        tenant_id: tenant_id.to_owned(),
        user_id: user_id.to_owned(),
        jti: lease_id.clone(),
        code_hash: code_hash.to_owned(),
        iat: issued_at,
        exp: expires_at,
        offline_grace_seconds,
        trial,
    };
    Ok((sign_payload(&key, &claims)?, lease_id, expires_at))
}

fn verify_device_signature(public_key: &str, message: &str, signature: &str) -> bool {
    let Ok(bytes) = URL_SAFE_NO_PAD.decode(public_key) else {
        return false;
    };
    let Ok(bytes): Result<[u8; 32], _> = bytes.try_into() else {
        return false;
    };
    let Ok(key) = VerifyingKey::from_bytes(&bytes) else {
        return false;
    };
    let Ok(bytes) = URL_SAFE_NO_PAD.decode(signature) else {
        return false;
    };
    let Ok(signature) = Signature::from_slice(&bytes) else {
        return false;
    };
    key.verify(message.as_bytes(), &signature).is_ok()
}

async fn lease_is_active(
    db: &SqlitePool,
    lease_id: &str,
    device_id: &str,
) -> ApiResult<bool> {
    let active: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM device_leases WHERE lease_id=? AND device_id=? AND status='active' AND expires_at>?",
    )
    .bind(lease_id)
    .bind(device_id)
    .bind(now())
    .fetch_one(db)
    .await
    .map_err(db_error)?;
    Ok(active == 1)
}

async fn audit(
    db: &SqlitePool,
    device_id: Option<&str>,
    action: &str,
    actor: Option<&str>,
    details: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO device_audit_events(id,device_id,action,actor,details,created_at) VALUES(?,?,?,?,?,?)",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(device_id)
    .bind(action)
    .bind(actor)
    .bind(details)
    .bind(now())
    .execute(db)
    .await?;
    Ok(())
}

async fn record_nonce(
    db: &SqlitePool,
    device_id: &str,
    action: &str,
    nonce: &str,
) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO device_heartbeats(nonce_hash,device_id,received_at) VALUES(?,?,?)",
    )
    .bind(digest(&format!("{device_id}:{action}:{nonce}")))
    .bind(device_id)
    .bind(now())
    .execute(db)
    .await
    .map_err(|error| {
        if error.to_string().contains("UNIQUE") {
            error_response(StatusCode::CONFLICT, "request replay rejected")
        } else {
            db_error(error)
        }
    })?;
    Ok(())
}

#[derive(Serialize)]
struct PairingCreated {
    device_code: String,
    user_code: String,
    expires_at: i64,
    qr_payload: String,
}

async fn create_pairing(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(_request): Json<Value>,
) -> ApiResult<Json<PairingCreated>> {
    let issued_at = now();
    let ip = headers
        .get("x-real-ip")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("unknown");
    let ip_hash = digest(ip);
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM device_pairing_codes WHERE request_ip_hash=? AND created_at>? AND status IN ('pending','approved')",
    )
    .bind(&ip_hash)
    .bind(issued_at - 3600)
    .fetch_one(&state.db)
    .await
    .map_err(db_error)?;
    if count >= 10 {
        return Err(error_response(
            StatusCode::TOO_MANY_REQUESTS,
            "pairing request limit reached",
        ));
    }
    let device_code = random_token(32);
    let user_code = user_code();
    let expires_at = issued_at + PAIR_TTL_SECONDS;
    sqlx::query(
        "INSERT INTO device_pairing_codes(id,device_code_hash,user_code_hash,status,request_ip_hash,created_at,expires_at) VALUES(?,?,?,'pending',?,?,?)",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(digest(&device_code))
    .bind(digest(&user_code))
    .bind(ip_hash)
    .bind(issued_at)
    .bind(expires_at)
    .execute(&state.db)
    .await
    .map_err(db_error)?;
    Ok(Json(PairingCreated {
        device_code,
        qr_payload: format!("ayraai://pair?user_code={user_code}"),
        user_code,
        expires_at,
    }))
}

#[derive(Deserialize)]
struct PairingSecret {
    device_code: String,
}

async fn pairing_status(
    State(state): State<AppState>,
    Json(request): Json<PairingSecret>,
) -> ApiResult<Json<Value>> {
    let row: Option<(String, i64)> = sqlx::query_as(
        "SELECT status,expires_at FROM device_pairing_codes WHERE device_code_hash=?",
    )
    .bind(digest(&request.device_code))
    .fetch_optional(&state.db)
    .await
    .map_err(db_error)?;
    let Some((mut status, expires_at)) = row else {
        return Err(error_response(
            StatusCode::NOT_FOUND,
            "pairing request not found",
        ));
    };
    if expires_at <= now() && status != "paired" {
        sqlx::query(
            "UPDATE device_pairing_codes SET status='expired' WHERE device_code_hash=? AND status IN ('pending','approved')",
        )
        .bind(digest(&request.device_code))
        .execute(&state.db)
        .await
        .map_err(db_error)?;
        status = "expired".to_owned();
    }
    Ok(Json(json!({ "status": status, "expires_at": expires_at })))
}

#[derive(Deserialize)]
struct PairingApproval {
    user_code: String,
    tenant_id: String,
    user_id: String,
    #[serde(default = "default_entitlement")]
    entitlement: String,
}

fn default_entitlement() -> String {
    "trial".to_owned()
}

async fn admin_pairings(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Vec<Value>>> {
    require_admin(&state, &headers, false).await?;
    let rows = sqlx::query_as::<_, (String, i64, i64)>(
        "SELECT id,created_at,expires_at FROM device_pairing_codes WHERE status='pending' AND expires_at>? ORDER BY created_at DESC LIMIT 100",
    )
    .bind(now())
    .fetch_all(&state.db)
    .await
    .map_err(db_error)?;
    Ok(Json(
        rows.into_iter()
            .map(|(id, created_at, expires_at)| {
                json!({ "id": id, "created_at": created_at, "expires_at": expires_at })
            })
            .collect(),
    ))
}

async fn approve_pairing(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<PairingApproval>,
) -> ApiResult<Json<Value>> {
    require_admin(&state, &headers, true).await?;
    if request.user_code.len() != 8 || !["trial", "paid"].contains(&request.entitlement.as_str()) {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "an 8-character pairing code and trial or paid entitlement are required",
        ));
    }
    let tenant: Option<String> = sqlx::query_scalar("SELECT id FROM tenants WHERE id=?")
        .bind(&request.tenant_id)
        .fetch_optional(&state.db)
        .await
        .map_err(db_error)?;
    let user: Option<(String, String)> =
        sqlx::query_as("SELECT tenant_id,status FROM users WHERE id=?")
            .bind(&request.user_id)
            .fetch_optional(&state.db)
            .await
            .map_err(db_error)?;
    if tenant.is_none()
        || user
            .as_ref()
            .is_none_or(|(tenant_id, status)| tenant_id != &request.tenant_id || status != "active")
    {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "active user must belong to selected tenant",
        ));
    }
    let result = sqlx::query(
        "UPDATE device_pairing_codes SET status='approved',tenant_id=?,user_id=?,entitlement=?,approved_at=? WHERE user_code_hash=? AND status='pending' AND expires_at>?",
    )
    .bind(&request.tenant_id)
    .bind(&request.user_id)
    .bind(&request.entitlement)
    .bind(now())
    .bind(digest(&request.user_code))
    .bind(now())
    .execute(&state.db)
    .await
    .map_err(db_error)?;
    if result.rows_affected() != 1 {
        return Err(error_response(
            StatusCode::NOT_FOUND,
            "pairing code is invalid, expired or already used",
        ));
    }
    audit(
        &state.db,
        None,
        "device.pairing.approved",
        Some("super_admin"),
        Some(&request.tenant_id),
    )
    .await
    .map_err(db_error)?;
    Ok(Json(json!({ "status": "approved" })))
}

#[derive(Deserialize)]
struct PairBind {
    device_code: String,
    public_key: String,
    hardware_hash: String,
}

#[derive(Serialize)]
struct LeaseResponse {
    device_id: String,
    lease: String,
    lease_id: String,
    expires_at: i64,
    code_hash: String,
    offline_grace_seconds: i64,
}

async fn bind_device(
    State(state): State<AppState>,
    Json(request): Json<PairBind>,
) -> ApiResult<Json<LeaseResponse>> {
    if !hardware_hash_valid(&request.hardware_hash) {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "hardware_hash must be 64 hex characters; raw identifiers are not accepted",
        ));
    }
    let public_bytes = URL_SAFE_NO_PAD
        .decode(&request.public_key)
        .map_err(|_| error_response(StatusCode::BAD_REQUEST, "invalid device public key"))?;
    let public_bytes: [u8; 32] = public_bytes
        .try_into()
        .map_err(|_| error_response(StatusCode::BAD_REQUEST, "invalid device public key"))?;
    VerifyingKey::from_bytes(&public_bytes)
        .map_err(|_| error_response(StatusCode::BAD_REQUEST, "invalid device public key"))?;

    let code_hash = digest(&request.device_code);
    let mut transaction = state.db.begin().await.map_err(db_error)?;
    let row: Option<(String, String, String, i64, String, String)> = sqlx::query_as(
        "SELECT tenant_id,user_id,entitlement,expires_at,status,id FROM device_pairing_codes WHERE device_code_hash=?",
    )
    .bind(&code_hash)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(db_error)?;
    let Some((tenant_id, user_id, entitlement, expires_at, status, pairing_id)) = row else {
        return Err(error_response(StatusCode::NOT_FOUND, "pairing request not found"));
    };
    if status != "approved" || expires_at <= now() {
        return Err(error_response(
            StatusCode::FORBIDDEN,
            "pairing request is not approved or has expired",
        ));
    }
    let device_id = Uuid::new_v4().to_string();
    let public_key = URL_SAFE_NO_PAD.encode(public_bytes);
    let stamp = now();
    sqlx::query(
        "INSERT INTO devices(id,tenant_id,user_id,public_key,hardware_hash,pairing_code_hash,entitlement,status,paired_at,last_seen) VALUES(?,?,?,?,?,?,?,'active',?,?)",
    )
    .bind(&device_id)
    .bind(&tenant_id)
    .bind(&user_id)
    .bind(public_key)
    .bind(request.hardware_hash.to_lowercase())
    .bind(&code_hash)
    .bind(&entitlement)
    .bind(stamp)
    .bind(stamp)
    .execute(&mut *transaction)
    .await
    .map_err(|error| {
        if error.to_string().contains("UNIQUE") {
            error_response(StatusCode::CONFLICT, "device fingerprint is already paired")
        } else {
            db_error(error)
        }
    })?;
    let is_trial = entitlement == "trial";
    let (lease, lease_id, lease_expires) =
        issue_lease(&device_id, &tenant_id, &user_id, &code_hash, is_trial)?;
    if is_trial {
        sqlx::query(
            "INSERT INTO device_trial_state(device_id,tenant_id,user_id,started_at,expires_at,last_checkin_at,last_client_time,status) VALUES(?,?,?,?,?,?,?,'active')",
        )
        .bind(&device_id)
        .bind(&tenant_id)
        .bind(&user_id)
        .bind(stamp)
        .bind(stamp + 24 * 60 * 60)
        .bind(stamp)
        .bind(stamp)
        .execute(&mut *transaction)
        .await
        .map_err(db_error)?;
    }
    sqlx::query(
        "INSERT INTO device_leases(lease_id,device_id,issued_at,expires_at,status) VALUES(?,?,?,?, 'active')",
    )
    .bind(&lease_id)
    .bind(&device_id)
    .bind(stamp)
    .bind(lease_expires)
    .execute(&mut *transaction)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "UPDATE device_pairing_codes SET status='paired',used_at=? WHERE id=? AND status='approved'",
    )
    .bind(stamp)
    .bind(pairing_id)
    .execute(&mut *transaction)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "INSERT INTO device_audit_events(id,device_id,action,details,created_at) VALUES(?,?,'device.paired',?,?)",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&device_id)
    .bind(&tenant_id)
    .bind(stamp)
    .execute(&mut *transaction)
    .await
    .map_err(db_error)?;
    transaction.commit().await.map_err(db_error)?;
    Ok(Json(LeaseResponse {
        device_id,
        lease,
        lease_id,
        expires_at: lease_expires,
        code_hash,
        offline_grace_seconds: if is_trial { 24 * 60 * 60 } else { 7 * 24 * 60 * 60 },
    }))
}

#[derive(Serialize)]
struct DeviceRow {
    id: String,
    tenant_id: String,
    user_id: String,
    hardware_hash: String,
    entitlement: String,
    status: String,
    paired_at: i64,
    last_seen: i64,
    revoked_at: Option<i64>,
}

async fn admin_devices(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<Json<Vec<DeviceRow>>> {
    require_admin(&state, &headers, false).await?;
    let rows = sqlx::query_as::<_, (String, String, String, String, String, String, i64, i64, Option<i64>)>(
        "SELECT id,tenant_id,user_id,hardware_hash,entitlement,status,paired_at,last_seen,revoked_at FROM devices ORDER BY paired_at DESC LIMIT 500",
    )
    .fetch_all(&state.db)
    .await
    .map_err(db_error)?;
    Ok(Json(
        rows.into_iter()
            .map(
                |(id, tenant_id, user_id, hardware_hash, entitlement, status, paired_at, last_seen, revoked_at)| {
                    DeviceRow {
                        id,
                        tenant_id,
                        user_id,
                        hardware_hash,
                        entitlement,
                        status,
                        paired_at,
                        last_seen,
                        revoked_at,
                    }
                },
            )
            .collect(),
    ))
}

async fn lease_key() -> ApiResult<Json<Value>> {
    let key = signing_key()?;
    Ok(Json(json!({
        "algorithm": "Ed25519",
        "public_key": URL_SAFE_NO_PAD.encode(key.verifying_key().to_bytes())
    })))
}

#[derive(Deserialize)]
struct Heartbeat {
    device_id: String,
    lease: String,
    code_hash: String,
    timestamp: i64,
    nonce: String,
    signature: String,
}

async fn heartbeat(
    State(state): State<AppState>,
    Json(request): Json<Heartbeat>,
) -> ApiResult<Json<Value>> {
    let key = signing_key()?;
    let claims = verify_lease(&request.lease, &key)?;
    if claims.sub != request.device_id
        || claims.code_hash != request.code_hash
        || request.timestamp < now() - 300
        || request.timestamp > now() + 300
        || !nonce_valid(&request.nonce)
    {
        return Err(error_response(
            StatusCode::UNAUTHORIZED,
            "heartbeat proof is invalid",
        ));
    }
    let row: Option<(String, String, i64, String, String, String)> = sqlx::query_as(
        "SELECT public_key,status,last_seen,tenant_id,user_id,entitlement FROM devices WHERE id=? AND pairing_code_hash=?",
    )
    .bind(&request.device_id)
    .bind(&request.code_hash)
    .fetch_optional(&state.db)
    .await
    .map_err(db_error)?;
    let Some((public_key, status, last_seen, tenant_id, user_id, entitlement)) = row else {
        return Err(error_response(StatusCode::UNAUTHORIZED, "device is not paired"));
    };
    if status != "active"
        || claims.tenant_id != tenant_id
        || claims.user_id != user_id
        || claims.trial != (entitlement == "trial")
    {
        return Err(error_response(
            StatusCode::FORBIDDEN,
            "device is paused or revoked",
        ));
    }
    let message = format!(
        "heartbeat\n{}\n{}\n{}\n{}\n{}",
        request.device_id, request.lease, request.code_hash, request.timestamp, request.nonce
    );
    if !verify_device_signature(&public_key, &message, &request.signature) {
        return Err(error_response(
            StatusCode::UNAUTHORIZED,
            "invalid device signature",
        ));
    }
    if last_seen < now() - MISSED_HEARTBEAT_SECONDS {
        revoke_internal(&state.db, &request.device_id, "heartbeat_missing")
            .await
            .map_err(db_error)?;
        return Err(error_response(
            StatusCode::FORBIDDEN,
            "heartbeat expired; device must be paired again",
        ));
    }
    let maximum_expiry = if claims.trial {
        let trial: Option<(i64, String)> = sqlx::query_as(
            "SELECT expires_at,status FROM device_trial_state WHERE device_id=?",
        )
        .bind(&request.device_id)
        .fetch_optional(&state.db)
        .await
        .map_err(db_error)?;
        let Some((trial_expiry, trial_status)) = trial else {
            return Err(error_response(StatusCode::FORBIDDEN, "trial is unavailable"));
        };
        if trial_status != "active" || trial_expiry <= now() {
            sqlx::query(
                "UPDATE device_trial_state SET status='expired' WHERE device_id=? AND status='active'",
            )
            .bind(&request.device_id)
            .execute(&state.db)
            .await
            .map_err(db_error)?;
            return Err(error_response(StatusCode::FORBIDDEN, "trial expired"));
        }
        Some(trial_expiry)
    } else {
        None
    };
    let lease_status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM device_leases WHERE lease_id=? AND device_id=? AND expires_at>?",
    )
    .bind(&claims.jti)
    .bind(&request.device_id)
    .bind(now())
    .fetch_optional(&state.db)
    .await
    .map_err(db_error)?;
    if lease_status.as_deref() != Some("active") {
        return Err(error_response(
            StatusCode::UNAUTHORIZED,
            "lease expired or revoked",
        ));
    }
    let (renewed_lease, renewed_lease_id, renewed_expiry) = issue_lease_until(
        &request.device_id,
        &tenant_id,
        &user_id,
        &request.code_hash,
        claims.trial,
        maximum_expiry,
    )?;
    if renewed_expiry <= now() {
        return Err(error_response(StatusCode::FORBIDDEN, "entitlement expired"));
    }
    let mut transaction = state.db.begin().await.map_err(db_error)?;
    sqlx::query(
        "INSERT INTO device_heartbeats(nonce_hash,device_id,received_at) VALUES(?,?,?)",
    )
    .bind(digest(&format!("{}:heartbeat:{}", request.device_id, request.nonce)))
    .bind(&request.device_id)
    .bind(now())
    .execute(&mut *transaction)
    .await
    .map_err(|error| {
        if error.to_string().contains("UNIQUE") {
            error_response(StatusCode::CONFLICT, "heartbeat replay rejected")
        } else {
            db_error(error)
        }
    })?;
    sqlx::query("UPDATE devices SET last_seen=? WHERE id=? AND status='active'")
        .bind(now())
        .bind(&request.device_id)
        .execute(&mut *transaction)
        .await
        .map_err(db_error)?;
    sqlx::query("UPDATE device_leases SET status='expired' WHERE lease_id=? AND status='active'")
        .bind(&claims.jti)
        .execute(&mut *transaction)
        .await
        .map_err(db_error)?;
    sqlx::query(
        "INSERT INTO device_leases(lease_id,device_id,issued_at,expires_at,status) VALUES(?,?,?,?, 'active')",
    )
    .bind(&renewed_lease_id)
    .bind(&request.device_id)
    .bind(now())
    .bind(renewed_expiry)
    .execute(&mut *transaction)
    .await
    .map_err(db_error)?;
    transaction.commit().await.map_err(db_error)?;
    Ok(Json(json!({
        "status": "active",
        "server_time": now(),
        "lease": renewed_lease,
        "lease_id": renewed_lease_id,
        "lease_expires_at": renewed_expiry,
        "offline_grace_seconds": claims.offline_grace_seconds
    })))
}

async fn revoke_internal(db: &SqlitePool, device_id: &str, reason: &str) -> Result<(), sqlx::Error> {
    let stamp = now();
    let mut transaction = db.begin().await?;
    sqlx::query("UPDATE devices SET status='revoked',revoked_at=? WHERE id=? AND status!='revoked'")
        .bind(stamp)
        .bind(device_id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query(
        "INSERT OR IGNORE INTO device_revocations(lease_id,device_id,revoked_at,reason) SELECT lease_id,device_id,?,? FROM device_leases WHERE device_id=? AND status='active'",
    )
    .bind(stamp)
    .bind(reason)
    .bind(device_id)
    .execute(&mut *transaction)
    .await?;
    sqlx::query("UPDATE device_leases SET status='revoked' WHERE device_id=? AND status='active'")
        .bind(device_id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("UPDATE device_trial_state SET status='revoked' WHERE device_id=? AND status='active'")
        .bind(device_id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query(
        "INSERT INTO device_audit_events(id,device_id,action,details,created_at) VALUES(?,?,'device.revoked',?,?)",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(device_id)
    .bind(reason)
    .bind(stamp)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await
}

async fn revoke_device(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(request): Json<Value>,
) -> ApiResult<Json<Value>> {
    require_admin(&state, &headers, true).await?;
    let reason = request
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("admin_revoked");
    revoke_internal(&state.db, &id, reason)
        .await
        .map_err(db_error)?;
    Ok(Json(json!({ "status": "revoked" })))
}

async fn pause_device(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_admin(&state, &headers, true).await?;
    let result = sqlx::query("UPDATE devices SET status='paused' WHERE id=? AND status='active'")
        .bind(&id)
        .execute(&state.db)
        .await
        .map_err(db_error)?;
    if result.rows_affected() != 1 {
        return Err(error_response(StatusCode::CONFLICT, "device is not active"));
    }
    audit(&state.db, Some(&id), "device.paused", Some("super_admin"), None)
        .await
        .map_err(db_error)?;
    Ok(Json(json!({ "status": "paused" })))
}

async fn resume_device(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_admin(&state, &headers, true).await?;
    let result = sqlx::query("UPDATE devices SET status='active' WHERE id=? AND status='paused'")
        .bind(&id)
        .execute(&state.db)
        .await
        .map_err(db_error)?;
    if result.rows_affected() != 1 {
        return Err(error_response(
            StatusCode::CONFLICT,
            "only paused devices can be resumed",
        ));
    }
    audit(
        &state.db,
        Some(&id),
        "device.resumed",
        Some("super_admin"),
        None,
    )
    .await
    .map_err(db_error)?;
    Ok(Json(json!({ "status": "active" })))
}

#[derive(Serialize)]
struct CrlEntry {
    lease_id: String,
    device_id: String,
    revoked_at: i64,
    reason: String,
}

#[derive(Serialize)]
struct CrlPayload {
    issued_at: i64,
    revoked: Vec<CrlEntry>,
}

async fn revocations(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let key = signing_key()?;
    let rows = sqlx::query_as::<_, (String, String, i64, String)>(
        "SELECT lease_id,device_id,revoked_at,reason FROM device_revocations ORDER BY revoked_at DESC LIMIT 10000",
    )
    .fetch_all(&state.db)
    .await
    .map_err(db_error)?;
    let payload = CrlPayload {
        issued_at: now(),
        revoked: rows
            .into_iter()
            .map(|(lease_id, device_id, revoked_at, reason)| CrlEntry {
                lease_id,
                device_id,
                revoked_at,
                reason,
            })
            .collect(),
    };
    let bytes = serde_json::to_vec(&payload).map_err(|_| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "revocation list serialization failed",
        )
    })?;
    Ok(Json(json!({
        "payload": payload,
        "signature": URL_SAFE_NO_PAD.encode(key.sign(&bytes).to_bytes()),
        "algorithm": "Ed25519"
    })))
}

#[derive(Deserialize)]
struct TrialStart {
    device_id: String,
    lease: String,
    client_time: i64,
    timestamp: i64,
    nonce: String,
    signature: String,
}

async fn trial_start(
    State(state): State<AppState>,
    Json(request): Json<TrialStart>,
) -> ApiResult<Json<LeaseResponse>> {
    let key = signing_key()?;
    let claims = verify_lease(&request.lease, &key)?;
    if claims.sub != request.device_id
        || request.timestamp < now() - 300
        || request.timestamp > now() + 300
        || !nonce_valid(&request.nonce)
    {
        return Err(error_response(StatusCode::UNAUTHORIZED, "invalid lease"));
    }
    if !lease_is_active(&state.db, &claims.jti, &request.device_id).await? {
        return Err(error_response(StatusCode::UNAUTHORIZED, "lease expired or revoked"));
    }
    let row: Option<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT public_key,tenant_id,user_id,pairing_code_hash,entitlement FROM devices WHERE id=? AND status='active'",
    )
    .bind(&request.device_id)
    .fetch_optional(&state.db)
    .await
    .map_err(db_error)?;
    let Some((public_key, tenant_id, user_id, code_hash, entitlement)) = row else {
        return Err(error_response(StatusCode::FORBIDDEN, "device is not active"));
    };
    if entitlement != "trial" {
        return Err(error_response(
            StatusCode::CONFLICT,
            "trial activation is available only for trial-entitled devices",
        ));
    }
    let message = format!(
        "trial-start\n{}\n{}\n{}\n{}\n{}",
        request.device_id, request.lease, request.timestamp, request.client_time, request.nonce
    );
    if !verify_device_signature(&public_key, &message, &request.signature) {
        return Err(error_response(
            StatusCode::UNAUTHORIZED,
            "invalid device signature",
        ));
    }
    record_nonce(&state.db, &request.device_id, "trial-start", &request.nonce).await?;
    let trial: Option<(i64, String)> =
        sqlx::query_as("SELECT expires_at,status FROM device_trial_state WHERE device_id=?")
            .bind(&request.device_id)
            .fetch_optional(&state.db)
            .await
            .map_err(db_error)?;
    let Some((trial_expires_at, trial_status)) = trial else {
        return Err(error_response(StatusCode::FORBIDDEN, "trial is unavailable"));
    };
    if trial_status != "active" || trial_expires_at <= now() {
        return Err(error_response(StatusCode::FORBIDDEN, "trial expired or already used"));
    }
    let (lease, lease_id, expires_at) = issue_lease_until(
        &request.device_id,
        &tenant_id,
        &user_id,
        &code_hash,
        true,
        Some(trial_expires_at),
    )?;
    let started_at = now();
    sqlx::query("UPDATE device_leases SET status='expired' WHERE device_id=? AND status='active'")
        .bind(&request.device_id)
        .execute(&state.db)
        .await
        .map_err(db_error)?;
    sqlx::query(
        "INSERT INTO device_leases(lease_id,device_id,issued_at,expires_at,status) VALUES(?,?,?,?, 'active')",
    )
    .bind(&lease_id)
    .bind(&request.device_id)
    .bind(started_at)
    .bind(expires_at)
    .execute(&state.db)
    .await
    .map_err(db_error)?;
    audit(
        &state.db,
        Some(&request.device_id),
        "trial.lease.renewed",
        Some(&user_id),
        None,
    )
    .await
    .map_err(db_error)?;
    Ok(Json(LeaseResponse {
        device_id: request.device_id,
        lease,
        lease_id,
        expires_at,
        code_hash,
        offline_grace_seconds: 24 * 60 * 60,
    }))
}

#[derive(Deserialize)]
struct TrialCheckin {
    device_id: String,
    lease: String,
    client_time: i64,
    timestamp: i64,
    nonce: String,
    signature: String,
}

async fn trial_checkin(
    State(state): State<AppState>,
    Json(request): Json<TrialCheckin>,
) -> ApiResult<Json<Value>> {
    let key = signing_key()?;
    let claims = verify_lease(&request.lease, &key)?;
    if claims.sub != request.device_id
        || !claims.trial
        || request.timestamp < now() - 300
        || request.timestamp > now() + 300
        || !nonce_valid(&request.nonce)
    {
        return Err(error_response(
            StatusCode::UNAUTHORIZED,
            "trial lease required",
        ));
    }
    if !lease_is_active(&state.db, &claims.jti, &request.device_id).await? {
        return Err(error_response(StatusCode::UNAUTHORIZED, "lease expired or revoked"));
    }
    let row: Option<(String, i64, i64, String)> = sqlx::query_as(
        "SELECT d.public_key,t.expires_at,t.last_client_time,t.status FROM devices d JOIN device_trial_state t ON t.device_id=d.id WHERE d.id=? AND d.status='active'",
    )
    .bind(&request.device_id)
    .fetch_optional(&state.db)
    .await
    .map_err(db_error)?;
    let Some((public_key, expires_at, last_client_time, status)) = row else {
        return Err(error_response(StatusCode::FORBIDDEN, "trial is unavailable"));
    };
    if status != "active" || expires_at <= now() {
        return Err(error_response(StatusCode::FORBIDDEN, "trial expired"));
    }
    let message = format!(
        "trial-checkin\n{}\n{}\n{}\n{}\n{}",
        request.device_id, request.lease, request.timestamp, request.client_time, request.nonce
    );
    if !verify_device_signature(&public_key, &message, &request.signature) {
        return Err(error_response(
            StatusCode::UNAUTHORIZED,
            "invalid device signature",
        ));
    }
    record_nonce(&state.db, &request.device_id, "trial-checkin", &request.nonce).await?;
    if request.client_time + 300 < last_client_time {
        revoke_internal(&state.db, &request.device_id, "clock_rollback")
            .await
            .map_err(db_error)?;
        return Err(error_response(
            StatusCode::FORBIDDEN,
            "clock rollback detected; device revoked",
        ));
    }
    sqlx::query(
        "UPDATE device_trial_state SET last_checkin_at=?,last_client_time=? WHERE device_id=?",
    )
    .bind(now())
    .bind(request.client_time)
    .bind(&request.device_id)
    .execute(&state.db)
    .await
    .map_err(db_error)?;
    sqlx::query("UPDATE devices SET last_seen=?,last_client_time=? WHERE id=?")
        .bind(now())
        .bind(request.client_time)
        .bind(&request.device_id)
        .execute(&state.db)
        .await
        .map_err(db_error)?;
    Ok(Json(json!({
        "status": "active",
        "server_time": now(),
        "expires_at": expires_at
    })))
}

#[derive(Deserialize)]
struct TamperReport {
    device_id: String,
    lease: String,
    reason: String,
    timestamp: i64,
    nonce: String,
    signature: String,
}

async fn tamper_report(
    State(state): State<AppState>,
    Json(request): Json<TamperReport>,
) -> ApiResult<Json<Value>> {
    let key = signing_key()?;
    let claims = verify_lease(&request.lease, &key)?;
    if claims.sub != request.device_id
        || request.timestamp < now() - 300
        || request.timestamp > now() + 300
        || !nonce_valid(&request.nonce)
    {
        return Err(error_response(StatusCode::UNAUTHORIZED, "invalid report proof"));
    }
    if !lease_is_active(&state.db, &claims.jti, &request.device_id).await? {
        return Err(error_response(StatusCode::UNAUTHORIZED, "lease expired or revoked"));
    }
    let public_key: Option<String> =
        sqlx::query_scalar("SELECT public_key FROM devices WHERE id=? AND status='active'")
            .bind(&request.device_id)
            .fetch_optional(&state.db)
            .await
            .map_err(db_error)?;
    let Some(public_key) = public_key else {
        return Err(error_response(StatusCode::FORBIDDEN, "device is not active"));
    };
    let allowed = [
        "binary_hash_mismatch",
        "lease_invalid",
        "debugger_detected",
        "clock_rollback",
        "duplicate_device",
        "unauthorized_file_change",
    ];
    if !allowed.contains(&request.reason.as_str()) {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "unsupported tamper reason",
        ));
    }
    let message = format!(
        "tamper\n{}\n{}\n{}\n{}\n{}",
        request.device_id, request.lease, request.reason, request.timestamp, request.nonce
    );
    if !verify_device_signature(&public_key, &message, &request.signature) {
        return Err(error_response(
            StatusCode::UNAUTHORIZED,
            "invalid device signature",
        ));
    }
    record_nonce(&state.db, &request.device_id, "tamper", &request.nonce).await?;
    revoke_internal(&state.db, &request.device_id, &request.reason)
        .await
        .map_err(db_error)?;
    Ok(Json(json!({ "status": "revoked" })))
}

#[derive(Deserialize)]
struct LivenessConsent {
    device_id: String,
    lease: String,
    consent: bool,
    timestamp: i64,
    nonce: String,
    signature: String,
}

async fn liveness_challenge(
    State(state): State<AppState>,
    Json(request): Json<LivenessConsent>,
) -> ApiResult<Json<Value>> {
    let key = signing_key()?;
    let claims = verify_lease(&request.lease, &key)?;
    if claims.sub != request.device_id
        || request.timestamp < now() - 300
        || request.timestamp > now() + 300
        || !nonce_valid(&request.nonce)
    {
        return Err(error_response(StatusCode::UNAUTHORIZED, "invalid lease"));
    }
    if !lease_is_active(&state.db, &claims.jti, &request.device_id).await? {
        return Err(error_response(StatusCode::UNAUTHORIZED, "lease expired or revoked"));
    }
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT public_key,user_id FROM devices WHERE id=? AND status='active'",
    )
    .bind(&request.device_id)
    .fetch_optional(&state.db)
    .await
    .map_err(db_error)?;
    let Some((public_key, user_id)) = row else {
        return Err(error_response(StatusCode::FORBIDDEN, "device is not active"));
    };
    let message = format!(
        "liveness-consent\n{}\n{}\n{}\n{}",
        request.device_id, request.lease, request.timestamp, request.nonce
    );
    if !verify_device_signature(&public_key, &message, &request.signature) {
        return Err(error_response(
            StatusCode::UNAUTHORIZED,
            "invalid device signature",
        ));
    }
    record_nonce(&state.db, &request.device_id, "liveness-consent", &request.nonce).await?;
    if !request.consent {
        sqlx::query(
            "INSERT INTO liveness_consent_audit(id,device_id,user_id,action,result,created_at) VALUES(?,?,?,'consent_revoked','recorded',?)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&request.device_id)
        .bind(user_id)
        .bind(now())
        .execute(&state.db)
        .await
        .map_err(db_error)?;
        sqlx::query(
            "UPDATE device_liveness_challenges SET status='failed' WHERE device_id=? AND status='pending'",
        )
        .bind(&request.device_id)
        .execute(&state.db)
        .await
        .map_err(db_error)?;
        return Ok(Json(json!({ "status": "consent_revoked" })));
    }
    let challenge_id = Uuid::new_v4().to_string();
    let nonce = random_token(24);
    let actions = ["blink", "turn_head", "hold_code"];
    let mut sample = [0; 1];
    OsRng.fill_bytes(&mut sample);
    let action = actions[sample[0] as usize % actions.len()];
    let created_at = now();
    let expires_at = created_at + 120;
    sqlx::query(
        "INSERT INTO device_liveness_challenges(id,device_id,nonce,action,created_at,expires_at,status) VALUES(?,?,?,?,?,?,'pending')",
    )
    .bind(&challenge_id)
    .bind(&request.device_id)
    .bind(&nonce)
    .bind(action)
    .bind(created_at)
    .bind(expires_at)
    .execute(&state.db)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "INSERT INTO liveness_consent_audit(id,device_id,user_id,action,challenge_id,result,created_at) VALUES(?,?,?,'consent_granted',?,'pending',?)",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&request.device_id)
    .bind(user_id)
    .bind(&challenge_id)
    .bind(created_at)
    .execute(&state.db)
    .await
    .map_err(db_error)?;
    Ok(Json(json!({
        "challenge_id": challenge_id,
        "nonce": nonce,
        "action": action,
        "expires_at": expires_at
    })))
}

#[derive(Deserialize)]
struct LivenessVerify {
    challenge_id: String,
    device_id: String,
    proof: String,
    timestamp: i64,
    nonce: String,
    signature: String,
}

async fn liveness_verify(
    State(state): State<AppState>,
    Json(request): Json<LivenessVerify>,
) -> ApiResult<Json<Value>> {
    let row: Option<(String, i64, String)> = sqlx::query_as(
        "SELECT d.public_key,c.expires_at,c.status FROM device_liveness_challenges c JOIN devices d ON d.id=c.device_id WHERE c.id=? AND c.device_id=? AND d.status='active'",
    )
    .bind(&request.challenge_id)
    .bind(&request.device_id)
    .fetch_optional(&state.db)
    .await
    .map_err(db_error)?;
    let Some((public_key, expires_at, status)) = row else {
        return Err(error_response(
            StatusCode::NOT_FOUND,
            "liveness challenge not found",
        ));
    };
    if request.timestamp < now() - 300
        || request.timestamp > now() + 300
        || !nonce_valid(&request.nonce)
    {
        return Err(error_response(
            StatusCode::UNAUTHORIZED,
            "liveness proof is expired or invalid",
        ));
    }
    let message = format!(
        "liveness-verify\n{}\n{}\n{}\n{}",
        request.device_id, request.challenge_id, request.timestamp, request.nonce
    );
    if !verify_device_signature(&public_key, &message, &request.signature) {
        return Err(error_response(
            StatusCode::UNAUTHORIZED,
            "invalid device signature",
        ));
    }
    record_nonce(&state.db, &request.device_id, "liveness-verify", &request.nonce).await?;
    if status != "pending" || expires_at <= now() {
        sqlx::query(
            "UPDATE device_liveness_challenges SET status='expired' WHERE id=? AND status='pending'",
        )
        .bind(&request.challenge_id)
        .execute(&state.db)
        .await
        .map_err(db_error)?;
        return Err(error_response(
            StatusCode::GONE,
            "liveness challenge expired or used",
        ));
    }
    if request.proof.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "liveness proof is required",
        ));
    }
    sqlx::query("UPDATE device_liveness_challenges SET status='failed' WHERE id=?")
        .bind(&request.challenge_id)
        .execute(&state.db)
        .await
        .map_err(db_error)?;
    sqlx::query(
        "UPDATE liveness_consent_audit SET result='provider_unconfigured' WHERE challenge_id=?",
    )
    .bind(&request.challenge_id)
    .execute(&state.db)
    .await
    .map_err(db_error)?;
    Err(error_response(
        StatusCode::SERVICE_UNAVAILABLE,
        "no trusted liveness verification provider is configured; verification was not performed",
    ))
}

pub async fn maintenance_loop(db: SqlitePool) {
    let mut interval = tokio::time::interval(Duration::from_secs(3600));
    loop {
        interval.tick().await;
        let cutoff = now() - MISSED_HEARTBEAT_SECONDS;
        let ids = sqlx::query_scalar::<_, String>(
            "SELECT id FROM devices WHERE status IN ('active','paused') AND last_seen<?",
        )
        .bind(cutoff)
        .fetch_all(&db)
        .await;
        match ids {
            Ok(ids) => {
                for id in ids {
                    if let Err(error) = revoke_internal(&db, &id, "heartbeat_missing").await {
                        tracing::error!(device_id = %id, reason = %error, "automatic device revocation failed");
                    }
                }
            }
            Err(error) => tracing::error!(reason = %error, "device expiry scan failed"),
        }
        if let Err(error) = sqlx::query(
            "UPDATE device_pairing_codes SET status='expired' WHERE status IN ('pending','approved') AND expires_at<=?",
        )
        .bind(now())
        .execute(&db)
        .await
        {
            tracing::error!(reason = %error, "pairing code expiry scan failed");
        }
        if let Err(error) = sqlx::query("DELETE FROM device_heartbeats WHERE received_at<?")
            .bind(now() - 10 * 24 * 60 * 60)
            .execute(&db)
            .await
        {
            tracing::error!(reason = %error, "heartbeat nonce cleanup failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashMap, sync::Arc};
    use tempfile::TempDir;
    use tokio::sync::Mutex;

    async fn test_state() -> (TempDir, AppState) {
        let directory = tempfile::tempdir().unwrap();
        let db = crate::db::connect(
            directory
                .path()
                .join("devices-test.db")
                .to_str()
                .unwrap(),
        )
        .await
        .unwrap();
        crate::db::migrate(&db).await.unwrap();
        let state = AppState {
            db,
            bootstrap_token: None,
            login_attempts: Arc::new(Mutex::new(HashMap::new())),
        };
        (directory, state)
    }

    async fn seed_tenant_user_device(state: &AppState, public_key: &str) {
        sqlx::query(
            "INSERT INTO tenants(id,name,type,owner_email,status,created_at) VALUES('tenant-test','Test','client','owner@test.invalid','active','now')",
        )
        .execute(&state.db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users(id,email,role,tenant_id,password_hash,status,created_at) VALUES('user-test','user@test.invalid','client','tenant-test','hash','active','now')",
        )
        .execute(&state.db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO devices(id,tenant_id,user_id,public_key,hardware_hash,pairing_code_hash,status,paired_at,last_seen) VALUES('device-test','tenant-test','user-test',? ,?,'code-test','active',?,?)",
        )
        .bind(public_key)
        .bind("a".repeat(64))
        .bind(now())
        .bind(now())
        .execute(&state.db)
        .await
        .unwrap();
    }

    #[test]
    fn pairing_codes_are_eight_characters_and_not_stored_as_plaintext() {
        let code = user_code();
        assert_eq!(code.len(), 8);
        assert!(code.bytes().all(|byte| CODE_ALPHABET.contains(&byte)));
        assert_ne!(digest(&code), code);
    }

    #[test]
    fn ed25519_lease_signature_rejects_tampering() {
        let key = SigningKey::from_bytes(&[7; 32]);
        let claims = LeaseClaims {
            sub: "device".into(),
            tenant_id: "tenant".into(),
            user_id: "user".into(),
            jti: "lease".into(),
            code_hash: "hash".into(),
            iat: now(),
            exp: now() + 3600,
            offline_grace_seconds: 86400,
            trial: false,
        };
        let token = sign_payload(&key, &claims).unwrap();
        assert_eq!(verify_lease(&token, &key).unwrap().sub, "device");
        let mut parts = token.split('.');
        let header = parts.next().unwrap();
        let signature = parts.nth(1).unwrap();
        let tampered = format!("{header}.{}.{}", URL_SAFE_NO_PAD.encode(b"{}"), signature);
        assert!(verify_lease(&tampered, &key).is_err());
    }

    #[test]
    fn hardware_fingerprint_requires_a_hex_digest_not_raw_identifier() {
        assert!(hardware_hash_valid(&"a".repeat(64)));
        assert!(!hardware_hash_valid("raw-device-id"));
        assert!(!hardware_hash_valid(&"g".repeat(64)));
    }

    #[test]
    fn lease_ttl_is_clamped_to_one_hour_through_seven_days() {
        assert_eq!(clamp_lease_ttl(60), 3600);
        assert_eq!(clamp_lease_ttl(86400), 86400);
        assert_eq!(clamp_lease_ttl(900000), 7 * 24 * 60 * 60);
    }

    #[tokio::test]
    async fn pairing_request_is_single_record_with_hashed_codes_and_expiry() {
        let (_directory, state) = test_state().await;
        let Json(created) = create_pairing(
            State(state.clone()),
            HeaderMap::new(),
            Json(json!({})),
        )
        .await
        .unwrap();
        assert_eq!(created.user_code.len(), 8);
        assert_eq!(created.expires_at - now(), PAIR_TTL_SECONDS);
        let stored: (String, String, String, i64) = sqlx::query_as(
            "SELECT device_code_hash,user_code_hash,status,expires_at FROM device_pairing_codes",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_ne!(stored.0, created.device_code);
        assert_ne!(stored.1, created.user_code);
        assert_eq!(stored.2, "pending");
    }

    #[tokio::test]
    async fn revoking_a_device_revokes_its_active_leases() {
        let (_directory, state) = test_state().await;
        let key = SigningKey::from_bytes(&[9; 32]);
        let public_key = URL_SAFE_NO_PAD.encode(key.verifying_key().to_bytes());
        seed_tenant_user_device(&state, &public_key).await;
        sqlx::query(
            "INSERT INTO device_leases(lease_id,device_id,issued_at,expires_at,status) VALUES('lease-test','device-test',?,?, 'active')",
        )
        .bind(now())
        .bind(now() + 3600)
        .execute(&state.db)
        .await
        .unwrap();
        revoke_internal(&state.db, "device-test", "test_revocation")
            .await
            .unwrap();
        let device_status: String =
            sqlx::query_scalar("SELECT status FROM devices WHERE id='device-test'")
                .fetch_one(&state.db)
                .await
                .unwrap();
        let lease_status: String =
            sqlx::query_scalar("SELECT status FROM device_leases WHERE lease_id='lease-test'")
                .fetch_one(&state.db)
                .await
                .unwrap();
        let revocations: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM device_revocations WHERE lease_id='lease-test'")
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(device_status, "revoked");
        assert_eq!(lease_status, "revoked");
        assert_eq!(revocations, 1);
    }

    #[tokio::test]
    async fn liveness_fails_closed_without_a_verification_provider() {
        let (_directory, state) = test_state().await;
        let key = SigningKey::from_bytes(&[11; 32]);
        let public_key = URL_SAFE_NO_PAD.encode(key.verifying_key().to_bytes());
        seed_tenant_user_device(&state, &public_key).await;
        let created_at = now();
        let challenge_id = "challenge-test";
        sqlx::query(
            "INSERT INTO device_liveness_challenges(id,device_id,nonce,action,created_at,expires_at,status) VALUES(?, 'device-test','nonce','blink',?,?, 'pending')",
        )
        .bind(challenge_id)
        .bind(created_at)
        .bind(created_at + 120)
        .execute(&state.db)
        .await
        .unwrap();
        let timestamp = now();
        let nonce = "request-nonce-0001";
        let message = format!(
            "liveness-verify\n{}\n{}\n{}\n{}",
            "device-test", challenge_id, timestamp, nonce
        );
        let signature = URL_SAFE_NO_PAD.encode(key.sign(message.as_bytes()).to_bytes());
        let error = liveness_verify(
            State(state.clone()),
            Json(LivenessVerify {
                challenge_id: challenge_id.to_owned(),
                device_id: "device-test".to_owned(),
                proof: "capture-reference".to_owned(),
                timestamp,
                nonce: nonce.to_owned(),
                signature,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);
        let status: String = sqlx::query_scalar(
            "SELECT status FROM device_liveness_challenges WHERE id=?",
        )
        .bind(challenge_id)
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(status, "failed");
    }

    #[tokio::test]
    async fn trial_state_is_unique_per_device() {
        let (_directory, state) = test_state().await;
        let key = SigningKey::from_bytes(&[13; 32]);
        let public_key = URL_SAFE_NO_PAD.encode(key.verifying_key().to_bytes());
        seed_tenant_user_device(&state, &public_key).await;
        let insert = "INSERT INTO device_trial_state(device_id,tenant_id,user_id,started_at,expires_at,last_checkin_at,last_client_time,status) VALUES('device-test','tenant-test','user-test',?,?,?,?,'active')";
        sqlx::query(insert)
            .bind(now())
            .bind(now() + 86400)
            .bind(now())
            .bind(now())
            .execute(&state.db)
            .await
            .unwrap();
        assert!(sqlx::query(insert)
            .bind(now())
            .bind(now() + 86400)
            .bind(now())
            .bind(now())
            .execute(&state.db)
            .await
            .is_err());
    }
}
