use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{delete, get, post},
    Json, Router,
};
use ayraai_shared::{ApiError, AuthUser};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use chacha20poly1305::{
    aead::{Aead, KeyInit},
    ChaCha20Poly1305, Key, Nonce,
};
use rand::RngCore;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::Row;
use uuid::Uuid;

use crate::{audit, auth, state::AppState};

fn api_error(status: StatusCode, message: &str) -> (StatusCode, Json<ApiError>) {
    (
        status,
        Json(ApiError {
            error: message.to_owned(),
        }),
    )
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[derive(Clone)]
struct FranchiseContext {
    actor: AuthUser,
    tenant_id: String,
}

async fn context(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<FranchiseContext, (StatusCode, Json<ApiError>)> {
    let actor = auth::require_roles(state, headers, &["franchise", "franchise_manager"]).await?;
    let tenant_id: Option<String> = sqlx::query_scalar(
        "SELECT u.tenant_id FROM users u JOIN tenants t ON t.id=u.tenant_id WHERE u.id=? AND u.status='active' AND t.status='active' AND t.type='franchise'",
    )
    .bind(&actor.id)
    .fetch_optional(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let tenant_id = tenant_id.ok_or_else(|| {
        api_error(
            StatusCode::FORBIDDEN,
            "active franchise membership required",
        )
    })?;
    Ok(FranchiseContext { actor, tenant_id })
}

fn require_write_csrf(headers: &HeaderMap) -> Result<(), (StatusCode, Json<ApiError>)> {
    if auth::validate_csrf(headers) {
        Ok(())
    } else {
        Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"))
    }
}

fn cipher() -> Result<ChaCha20Poly1305, ()> {
    let secret = std::env::var("AYRA_VAULT_SECRET")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or(())?;
    let hash = Sha256::digest(secret.as_bytes());
    Ok(ChaCha20Poly1305::new(Key::from_slice(&hash)))
}

fn encrypt(value: &str) -> Result<String, ()> {
    let cipher = cipher()?;
    let mut nonce_bytes = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher.encrypt(nonce, value.as_bytes()).map_err(|_| ())?;
    Ok(format!(
        "{}:{}",
        STANDARD.encode(nonce_bytes),
        STANDARD.encode(ciphertext)
    ))
}

fn decrypt(value: &str) -> Option<String> {
    let cipher = cipher().ok()?;
    let (nonce, ciphertext) = value.split_once(':')?;
    let nonce_bytes = STANDARD.decode(nonce).ok()?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = STANDARD.decode(ciphertext).ok()?;
    String::from_utf8(cipher.decrypt(nonce, ciphertext.as_ref()).ok()?).ok()
}

pub async fn migrate(db: &sqlx::SqlitePool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS franchise_files (
            id TEXT PRIMARY KEY,
            tenant_id TEXT NOT NULL,
            owner_user_id TEXT NOT NULL,
            filename TEXT NOT NULL,
            mime_type TEXT NOT NULL,
            size_bytes INTEGER NOT NULL,
            sha256 TEXT NOT NULL,
            content_base64 TEXT NOT NULL,
            created_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS franchise_file_shares (
            id TEXT PRIMARY KEY,
            file_id TEXT NOT NULL,
            owner_user_id TEXT NOT NULL,
            target_tenant_id TEXT NOT NULL,
            target_user_id TEXT,
            permission TEXT NOT NULL CHECK(permission IN ('view','edit')),
            status TEXT NOT NULL CHECK(status IN ('active','revoked')),
            created_at INTEGER NOT NULL,
            revoked_at INTEGER
        );
        CREATE INDEX IF NOT EXISTS idx_franchise_file_shares_file
            ON franchise_file_shares(file_id,status);
        CREATE TABLE IF NOT EXISTS franchise_key_vault (
            id TEXT PRIMARY KEY,
            tenant_id TEXT NOT NULL,
            owner_user_id TEXT NOT NULL,
            label TEXT NOT NULL,
            encrypted_value TEXT NOT NULL,
            created_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_franchise_keys_tenant
            ON franchise_key_vault(tenant_id,owner_user_id);
        "#,
    )
    .execute(db)
    .await?;
    Ok(())
}

#[derive(Deserialize)]
struct FileUpload {
    filename: String,
    mime_type: String,
    content_base64: String,
}

async fn list_files(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<ApiError>)> {
    let ctx = context(&state, &headers).await?;
    let rows = sqlx::query(
        "SELECT f.id,f.filename,f.mime_type,f.size_bytes,f.sha256,f.created_at,
                COUNT(s.id) AS share_count
         FROM franchise_files f
         LEFT JOIN franchise_file_shares s ON s.file_id=f.id AND s.status='active'
         WHERE f.tenant_id=? AND (f.owner_user_id=? OR EXISTS (
             SELECT 1 FROM franchise_file_shares sh
             WHERE sh.file_id=f.id AND sh.status='active'
               AND sh.target_tenant_id=?
               AND (sh.target_user_id IS NULL OR sh.target_user_id=?)
         ))
         GROUP BY f.id ORDER BY f.created_at DESC",
    )
    .bind(&ctx.tenant_id)
    .bind(&ctx.actor.id)
    .bind(&ctx.tenant_id)
    .bind(&ctx.actor.id)
    .fetch_all(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let values = rows
        .into_iter()
        .map(|row| {
            json!({
                "id": row.get::<String,_>("id"),
                "filename": row.get::<String,_>("filename"),
                "mime_type": row.get::<String,_>("mime_type"),
                "size_bytes": row.get::<i64,_>("size_bytes"),
                "sha256": row.get::<String,_>("sha256"),
                "created_at": row.get::<i64,_>("created_at"),
                "share_count": row.get::<i64,_>("share_count")
            })
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({ "files": values })))
}

async fn upload_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<FileUpload>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<ApiError>)> {
    let ctx = context(&state, &headers).await?;
    require_write_csrf(&headers)?;
    let filename = req.filename.trim();
    if filename.is_empty() || filename.len() > 255 {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "valid filename required",
        ));
    }
    if !matches!(
        req.mime_type.as_str(),
        "text/plain" | "application/pdf" | "image/png" | "image/jpeg" | "application/octet-stream"
    ) {
        return Err(api_error(StatusCode::BAD_REQUEST, "unsupported file type"));
    }
    let bytes = STANDARD
        .decode(req.content_base64.as_bytes())
        .map_err(|_| api_error(StatusCode::BAD_REQUEST, "invalid base64 content"))?;
    if bytes.len() > 10 * 1024 * 1024 {
        return Err(api_error(StatusCode::BAD_REQUEST, "file exceeds 10 MB"));
    }
    let id = Uuid::new_v4().to_string();
    let digest = sha256_hex(&bytes);
    let stamp = now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    sqlx::query(
        "INSERT INTO franchise_files(id,tenant_id,owner_user_id,filename,mime_type,size_bytes,sha256,content_base64,created_at)
         VALUES(?,?,?,?,?,?,?,?,?)",
    )
    .bind(&id).bind(&ctx.tenant_id).bind(&ctx.actor.id).bind(filename)
    .bind(&req.mime_type).bind(bytes.len() as i64).bind(&digest)
    .bind(&req.content_base64).bind(stamp)
    .execute(&mut *tx).await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "file save failed"))?;
    audit::record(
        &mut tx,
        "franchise.file.uploaded",
        Some(&ctx.actor.email),
        "success",
        Some(&format!("file={id} tenant={}", ctx.tenant_id)),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    tx.commit()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "file save failed"))?;
    Ok((
        StatusCode::CREATED,
        Json(
            json!({ "id": id, "filename": filename, "size_bytes": bytes.len(), "sha256": digest }),
        ),
    ))
}

async fn download_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<ApiError>)> {
    let ctx = context(&state, &headers).await?;
    let row: Option<(String, String, i64, String, String)> = sqlx::query_as(
        "SELECT f.filename,f.mime_type,f.size_bytes,f.sha256,f.content_base64 FROM franchise_files f
         WHERE f.id=? AND f.tenant_id=? AND (f.owner_user_id=? OR EXISTS (
             SELECT 1 FROM franchise_file_shares s WHERE s.file_id=f.id AND s.status='active'
               AND s.target_tenant_id=? AND (s.target_user_id IS NULL OR s.target_user_id=?)
         ))",
    )
    .bind(&id).bind(&ctx.tenant_id).bind(&ctx.actor.id).bind(&ctx.tenant_id).bind(&ctx.actor.id)
    .fetch_optional(&state.db).await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let (filename, mime, size, digest, content) =
        row.ok_or_else(|| api_error(StatusCode::NOT_FOUND, "file not found or access denied"))?;
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    audit::record(
        &mut tx,
        "franchise.file.downloaded",
        Some(&ctx.actor.email),
        "success",
        Some(&format!("file={id}")),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    tx.commit()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    Ok(Json(
        json!({ "filename": filename, "mime_type": mime, "size_bytes": size, "sha256": digest, "content_base64": content }),
    ))
}

#[derive(Deserialize)]
struct ShareRequest {
    target_tenant_id: Option<String>,
    target_user_id: Option<String>,
    permission: String,
}

async fn share_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<ShareRequest>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<ApiError>)> {
    let ctx = context(&state, &headers).await?;
    require_write_csrf(&headers)?;
    if !matches!(req.permission.as_str(), "view" | "edit") {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "permission must be view or edit",
        ));
    }
    let owned: bool = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM franchise_files WHERE id=? AND tenant_id=? AND owner_user_id=?",
    )
    .bind(&id)
    .bind(&ctx.tenant_id)
    .bind(&ctx.actor.id)
    .fetch_one(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?
        > 0;
    if !owned {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "only the file owner can share",
        ));
    }
    let target_tenant_id = if let Some(target_user_id) = req.target_user_id.as_deref() {
        let user_tenant_id = sqlx::query_scalar::<_, String>(
            "SELECT u.tenant_id FROM users u JOIN tenants t ON t.id=u.tenant_id
             WHERE u.id=? AND u.status='active' AND t.status='active'
               AND (u.tenant_id=? OR (t.parent_id=? AND t.type='client'))",
        )
        .bind(target_user_id)
        .bind(&ctx.tenant_id)
        .bind(&ctx.tenant_id)
        .fetch_optional(&state.db)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "share target not found"))?;
        if req
            .target_tenant_id
            .as_deref()
            .is_some_and(|tenant_id| tenant_id != user_tenant_id)
        {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                "share target tenant does not match user",
            ));
        }
        user_tenant_id
    } else {
        let target_tenant_id = req
            .target_tenant_id
            .as_deref()
            .ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "share target required"))?;
        let allowed: bool = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM tenants
             WHERE id=? AND status='active'
               AND (id=? OR (parent_id=? AND type='client'))",
        )
        .bind(target_tenant_id)
        .bind(&ctx.tenant_id)
        .bind(&ctx.tenant_id)
        .fetch_one(&state.db)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?
            > 0;
        if !allowed {
            return Err(api_error(StatusCode::NOT_FOUND, "share target not found"));
        }
        target_tenant_id.to_owned()
    };
    let share_id = Uuid::new_v4().to_string();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    sqlx::query(
        "INSERT INTO franchise_file_shares(id,file_id,owner_user_id,target_tenant_id,target_user_id,permission,status,created_at)
         VALUES(?,?,?,?,?,?,'active',?)",
    )
    .bind(&share_id).bind(&id).bind(&ctx.actor.id).bind(&target_tenant_id)
    .bind(req.target_user_id.as_deref()).bind(&req.permission).bind(now())
    .execute(&mut *tx).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "share save failed"))?;
    audit::record(
        &mut tx,
        "franchise.file.shared",
        Some(&ctx.actor.email),
        "success",
        Some(&format!("file={id} share={share_id}")),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    tx.commit()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "share save failed"))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "id": share_id, "permission": req.permission })),
    ))
}

async fn revoke_share(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((file_id, share_id)): Path<(String, String)>,
) -> Result<Json<Value>, (StatusCode, Json<ApiError>)> {
    let ctx = context(&state, &headers).await?;
    require_write_csrf(&headers)?;
    let stamp = now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let result = sqlx::query(
        "UPDATE franchise_file_shares SET status='revoked',revoked_at=? WHERE id=? AND file_id=? AND owner_user_id=? AND status='active'",
    )
    .bind(stamp).bind(&share_id).bind(&file_id).bind(&ctx.actor.id)
    .execute(&mut *tx).await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    if result.rows_affected() != 1 {
        return Err(api_error(StatusCode::NOT_FOUND, "active share not found"));
    }
    audit::record(
        &mut tx,
        "franchise.file.share.revoked",
        Some(&ctx.actor.email),
        "success",
        Some(&format!("file={file_id} share={share_id}")),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    tx.commit()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "share revoke failed"))?;
    Ok(Json(json!({ "status": "revoked" })))
}

async fn revoke_file_shares(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<ApiError>)> {
    let ctx = context(&state, &headers).await?;
    require_write_csrf(&headers)?;
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let result = sqlx::query(
        "UPDATE franchise_file_shares SET status='revoked',revoked_at=? 
         WHERE file_id=? AND owner_user_id=? AND status='active'",
    )
    .bind(now())
    .bind(&id)
    .bind(&ctx.actor.id)
    .execute(&mut *tx)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    if result.rows_affected() == 0 {
        return Err(api_error(StatusCode::NOT_FOUND, "no active shares found"));
    }
    audit::record(
        &mut tx,
        "franchise.file.shares.revoked",
        Some(&ctx.actor.email),
        "success",
        Some(&format!("file={id}")),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    tx.commit()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "share revoke failed"))?;
    Ok(Json(
        json!({ "status": "revoked", "revoked": result.rows_affected() }),
    ))
}

#[derive(Deserialize)]
struct KeyCreate {
    label: String,
    value: String,
}

async fn list_keys(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<ApiError>)> {
    let ctx = context(&state, &headers).await?;
    let rows = sqlx::query(
        "SELECT id,label,created_at FROM franchise_key_vault
         WHERE tenant_id=? AND owner_user_id=? ORDER BY created_at DESC",
    )
    .bind(&ctx.tenant_id)
    .bind(&ctx.actor.id)
    .fetch_all(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let keys = rows
        .into_iter()
        .map(|row| {
            json!({
                "id": row.get::<String,_>("id"),
                "label": row.get::<String,_>("label"),
                "masked": "••••••",
                "created_at": row.get::<i64,_>("created_at")
            })
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({ "keys": keys })))
}

async fn create_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<KeyCreate>,
) -> Result<(StatusCode, Json<Value>), (StatusCode, Json<ApiError>)> {
    let ctx = context(&state, &headers).await?;
    require_write_csrf(&headers)?;
    let label = req.label.trim();
    if label.is_empty() || label.len() > 200 || req.value.len() > 4096 || req.value.is_empty() {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "valid key label and value required",
        ));
    }
    let encrypted = encrypt(&req.value).map_err(|_| {
        api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "AYRA_VAULT_SECRET not configured",
        )
    })?;
    let id = Uuid::new_v4().to_string();
    let stamp = now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    sqlx::query(
        "INSERT INTO franchise_key_vault(id,tenant_id,owner_user_id,label,encrypted_value,created_at)
         VALUES(?,?,?,?,?,?)",
    )
    .bind(&id).bind(&ctx.tenant_id).bind(&ctx.actor.id).bind(label).bind(encrypted).bind(stamp)
    .execute(&mut *tx).await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "key save failed"))?;
    audit::record(
        &mut tx,
        "franchise.key.created",
        Some(&ctx.actor.email),
        "success",
        Some(&format!("key={id}")),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    tx.commit()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "key save failed"))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "id": id, "label": label, "masked": "••••••" })),
    ))
}

async fn reveal_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<ApiError>)> {
    let ctx = context(&state, &headers).await?;
    require_write_csrf(&headers)?;
    let row: Option<(String,)> = sqlx::query_as(
        "SELECT encrypted_value FROM franchise_key_vault WHERE id=? AND tenant_id=? AND owner_user_id=?",
    )
    .bind(&id).bind(&ctx.tenant_id).bind(&ctx.actor.id)
    .fetch_optional(&state.db).await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let (encrypted,) = row.ok_or_else(|| api_error(StatusCode::NOT_FOUND, "key not found"))?;
    let value = decrypt(&encrypted)
        .ok_or_else(|| api_error(StatusCode::INTERNAL_SERVER_ERROR, "key decrypt failed"))?;
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    audit::record(
        &mut tx,
        "franchise.key.revealed",
        Some(&ctx.actor.email),
        "success",
        Some(&format!("key={id}")),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    tx.commit()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    Ok(Json(json!({ "id": id, "value": value })))
}

async fn delete_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<ApiError>)> {
    let ctx = context(&state, &headers).await?;
    require_write_csrf(&headers)?;
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let result = sqlx::query(
        "DELETE FROM franchise_key_vault WHERE id=? AND tenant_id=? AND owner_user_id=?",
    )
    .bind(&id)
    .bind(&ctx.tenant_id)
    .bind(&ctx.actor.id)
    .execute(&mut *tx)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    if result.rows_affected() != 1 {
        return Err(api_error(StatusCode::NOT_FOUND, "key not found"));
    }
    audit::record(
        &mut tx,
        "franchise.key.deleted",
        Some(&ctx.actor.email),
        "success",
        Some(&format!("key={id}")),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    tx.commit()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "key delete failed"))?;
    Ok(Json(json!({ "status": "deleted" })))
}

#[derive(Deserialize)]
struct PairingApprove {
    user_code: String,
}

async fn approve_pairing(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<PairingApprove>,
) -> Result<Json<Value>, (StatusCode, Json<ApiError>)> {
    let ctx = context(&state, &headers).await?;
    require_write_csrf(&headers)?;
    if req.user_code.len() != 8 {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "8-character pairing code required",
        ));
    }
    let hash = URL_SAFE_NO_PAD.encode(Sha256::digest(req.user_code.as_bytes()));
    let stamp = now();
    let mut tx = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let result = sqlx::query(
        "UPDATE device_pairing_codes
         SET status='approved',tenant_id=?,user_id=?,entitlement='trial',approved_at=? 
         WHERE user_code_hash=? AND status='pending' AND expires_at>?",
    )
    .bind(&ctx.tenant_id)
    .bind(&ctx.actor.id)
    .bind(stamp)
    .bind(&hash)
    .bind(stamp)
    .execute(&mut *tx)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    if result.rows_affected() != 1 {
        return Err(api_error(
            StatusCode::NOT_FOUND,
            "pairing code invalid, expired or already used",
        ));
    }
    audit::record(
        &mut tx,
        "franchise.device.pairing.approved",
        Some(&ctx.actor.email),
        "success",
        Some(&format!("tenant={}", ctx.tenant_id)),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    tx.commit()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "pairing approval failed"))?;
    Ok(Json(json!({ "status": "approved" })))
}

async fn list_devices(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<ApiError>)> {
    let ctx = context(&state, &headers).await?;
    let rows = sqlx::query(
        "SELECT id,status,entitlement,paired_at,last_seen,revoked_at FROM devices
         WHERE tenant_id=? ORDER BY paired_at DESC",
    )
    .bind(&ctx.tenant_id)
    .fetch_all(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let devices = rows
        .into_iter()
        .map(|row| {
            json!({
                "id": row.get::<String,_>("id"),
                "status": row.get::<String,_>("status"),
                "entitlement": row.get::<String,_>("entitlement"),
                "paired_at": row.get::<i64,_>("paired_at"),
                "last_seen": row.get::<i64,_>("last_seen"),
                "revoked_at": row.get::<Option<i64>,_>("revoked_at")
            })
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({ "devices": devices })))
}

async fn list_share_targets(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<ApiError>)> {
    let ctx = context(&state, &headers).await?;
    let rows = sqlx::query(
        "SELECT u.id,u.email,u.role,u.tenant_id
         FROM users u
         JOIN tenants t ON t.id=u.tenant_id
         WHERE u.status='active' AND t.status='active'
           AND (u.tenant_id=? OR (t.parent_id=? AND t.type='client'))
           AND (?!='franchise_manager' OR u.role IN ('franchise','client'))
         ORDER BY u.role,u.email",
    )
    .bind(&ctx.tenant_id)
    .bind(&ctx.tenant_id)
    .bind(&ctx.actor.role)
    .fetch_all(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let users = rows
        .into_iter()
        .map(|row| {
            json!({
                "id": row.get::<String,_>("id"),
                "email": row.get::<String,_>("email"),
                "role": row.get::<String,_>("role"),
                "tenant_id": row.get::<String,_>("tenant_id")
            })
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({ "users": users })))
}

async fn device_action(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, action)): Path<(String, String)>,
) -> Result<Json<Value>, (StatusCode, Json<ApiError>)> {
    let ctx = context(&state, &headers).await?;
    require_write_csrf(&headers)?;
    let owned: bool =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM devices WHERE id=? AND tenant_id=?")
            .bind(&id)
            .bind(&ctx.tenant_id)
            .fetch_one(&state.db)
            .await
            .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?
            > 0;
    if !owned {
        return Err(api_error(StatusCode::NOT_FOUND, "device not found"));
    }
    let (sql, status) = match action.as_str() {
        "pause" => ("UPDATE devices SET status='paused' WHERE id=? AND tenant_id=? AND status='active'", "paused"),
        "resume" => ("UPDATE devices SET status='active' WHERE id=? AND tenant_id=? AND status='paused'", "active"),
        "revoke" => ("UPDATE devices SET status='revoked',revoked_at=? WHERE id=? AND tenant_id=? AND status!='revoked'", "revoked"),
        _ => return Err(api_error(StatusCode::NOT_FOUND, "unsupported device action")),
    };
    let stamp = now();
    let result = if action == "revoke" {
        sqlx::query(sql)
            .bind(stamp)
            .bind(&id)
            .bind(&ctx.tenant_id)
            .execute(&state.db)
            .await
    } else {
        sqlx::query(sql)
            .bind(&id)
            .bind(&ctx.tenant_id)
            .execute(&state.db)
            .await
    }
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "device action failed"))?;
    if result.rows_affected() != 1 {
        return Err(api_error(
            StatusCode::CONFLICT,
            "device is not in required state",
        ));
    }
    if action == "revoke" {
        let mut tx =
            state.db.begin().await.map_err(|_| {
                api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable")
            })?;
        sqlx::query(
            "UPDATE device_leases SET status='revoked' WHERE device_id=? AND status='active'",
        )
        .bind(&id)
        .execute(&mut *tx)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "lease revocation failed"))?;
        audit::record(
            &mut tx,
            "franchise.device.revoked",
            Some(&ctx.actor.email),
            "success",
            Some(&format!("device={id}")),
        )
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
        tx.commit()
            .await
            .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "device revoke failed"))?;
    } else {
        let mut tx =
            state.db.begin().await.map_err(|_| {
                api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable")
            })?;
        audit::record(
            &mut tx,
            &format!("franchise.device.{action}"),
            Some(&ctx.actor.email),
            "success",
            Some(&format!("device={id}")),
        )
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
        tx.commit().await.map_err(|_| {
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "device action audit failed",
            )
        })?;
    }
    Ok(Json(json!({ "status": status })))
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/franchise/files", get(list_files).post(upload_file))
        .route("/api/franchise/share-targets", get(list_share_targets))
        .route("/api/franchise/files/{id}/download", get(download_file))
        .route("/api/franchise/files/{id}/share", post(share_file))
        .route(
            "/api/franchise/files/{id}/shares/revoke",
            post(revoke_file_shares),
        )
        .route(
            "/api/franchise/files/{file_id}/shares/{share_id}/revoke",
            post(revoke_share),
        )
        .route("/api/franchise/keys", get(list_keys).post(create_key))
        .route("/api/franchise/keys/{id}", delete(delete_key))
        .route("/api/franchise/keys/{id}/reveal", get(reveal_key))
        .route(
            "/api/franchise/device-pairings/approve",
            post(approve_pairing),
        )
        .route("/api/franchise/devices", get(list_devices))
        .route("/api/franchise/devices/{id}/{action}", post(device_action))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app, db, state::AppState};
    use axum::{
        body::{to_bytes, Body},
        http::{Method, Request},
    };
    use std::{collections::HashMap, sync::Arc};
    use tempfile::TempDir;
    use tokio::sync::Mutex;
    use tower::ServiceExt;

    static VAULT_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    async fn state(root: &TempDir) -> AppState {
        let db = db::connect(root.path().join("test.db").to_str().unwrap())
            .await
            .unwrap();
        db::migrate(&db).await.unwrap();
        AppState {
            db,
            bootstrap_token: None,
            login_attempts: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn request(
        method: Method,
        uri: &str,
        session: &str,
        csrf: bool,
        body: impl Into<Body>,
    ) -> Request<Body> {
        let mut builder = Request::builder().method(method).uri(uri);
        if csrf {
            builder = builder
                .header("cookie", format!("ayra_session={session}; ayra_csrf=test"))
                .header("x-csrf-token", "test");
        } else {
            builder = builder.header("cookie", format!("ayra_session={session}"));
        }
        builder
            .header("content-type", "application/json")
            .body(body.into())
            .unwrap()
    }

    async fn seed_actor(db: &sqlx::SqlitePool, role: &str, tenant_id: &str) -> String {
        let user_id = Uuid::new_v4().to_string();
        let session = Uuid::new_v4().to_string();
        sqlx::query("INSERT OR IGNORE INTO tenants(id,name,type,owner_email,status,created_at) VALUES(?,?,?,?,?,?)")
            .bind(tenant_id).bind("Franchise").bind("franchise").bind("owner@example.test").bind("active").bind("2026-01-01T00:00:00Z")
            .execute(db).await.unwrap();
        sqlx::query("INSERT INTO users(id,email,role,tenant_id,password_hash,status,created_at) VALUES(?,?,?,?,?,?,?)")
            .bind(&user_id).bind(format!("{}@example.test", Uuid::new_v4())).bind(role).bind(tenant_id).bind("unused").bind("active").bind("2026-01-01T00:00:00Z")
            .execute(db).await.unwrap();
        sqlx::query(
            "INSERT INTO sessions(id,admin_id,actor_kind,expires_at,created_at) VALUES(?,?,?,?,?)",
        )
        .bind(&session)
        .bind(&user_id)
        .bind("user")
        .bind("2099-01-01T00:00:00Z")
        .bind("2026-01-01T00:00:00Z")
        .execute(db)
        .await
        .unwrap();
        session
    }

    #[tokio::test]
    async fn franchise_manager_can_use_files_and_is_tenant_scoped() {
        let _vault_lock = VAULT_ENV_LOCK.lock().unwrap();
        let previous = std::env::var_os("AYRA_VAULT_SECRET");
        unsafe {
            std::env::set_var("AYRA_VAULT_SECRET", "test-franchise-vault");
        }
        let root = tempfile::tempdir().unwrap();
        let state = state(&root).await;
        let tenant_a = Uuid::new_v4().to_string();
        let tenant_b = Uuid::new_v4().to_string();
        let manager = seed_actor(&state.db, "franchise_manager", &tenant_a).await;
        let other = seed_actor(&state.db, "franchise_manager", &tenant_b).await;

        let app = app::router(state.clone());
        let response = app.clone().oneshot(request(Method::POST, "/api/franchise/files", &manager, true, Body::from(
            r#"{"filename":"test.txt","mime_type":"text/plain","content_base64":"aGVsbG8="}"#
        ))).await.unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let key_response = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/franchise/keys",
                &manager,
                true,
                Body::from(r#"{"label":"Synthetic test key","value":"test-only-value"}"#),
            ))
            .await
            .unwrap();
        assert_eq!(key_response.status(), StatusCode::CREATED);
        let key: Value =
            serde_json::from_slice(&to_bytes(key_response.into_body(), 1_048_576).await.unwrap())
                .unwrap();
        let key_id = key["id"].as_str().unwrap();
        assert_eq!(key["masked"], "••••••");
        let reveal = app
            .clone()
            .oneshot(request(
                Method::GET,
                &format!("/api/franchise/keys/{key_id}/reveal"),
                &manager,
                true,
                Body::empty(),
            ))
            .await
            .unwrap();
        assert_eq!(reveal.status(), StatusCode::OK);
        let reveal: Value =
            serde_json::from_slice(&to_bytes(reveal.into_body(), 1_048_576).await.unwrap())
                .unwrap();
        assert_eq!(reveal["value"], "test-only-value");
        let foreign_reveal = app
            .clone()
            .oneshot(request(
                Method::GET,
                &format!("/api/franchise/keys/{key_id}/reveal"),
                &other,
                true,
                Body::empty(),
            ))
            .await
            .unwrap();
        assert_eq!(foreign_reveal.status(), StatusCode::NOT_FOUND);
        let reveal_audit_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_logs
             WHERE action='franchise.key.revealed' AND details=?",
        )
        .bind(format!("key={key_id}"))
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(reveal_audit_count, 1);
        let delete_key = app
            .clone()
            .oneshot(request(
                Method::DELETE,
                &format!("/api/franchise/keys/{key_id}"),
                &manager,
                true,
                Body::empty(),
            ))
            .await
            .unwrap();
        assert_eq!(delete_key.status(), StatusCode::OK);

        let response = app
            .clone()
            .oneshot(request(
                Method::GET,
                "/api/franchise/files",
                &other,
                false,
                Body::empty(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1_048_576).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["files"].as_array().unwrap().len(), 0);

        let response = app
            .oneshot(request(
                Method::POST,
                "/api/franchise/device-pairings/approve",
                &other,
                true,
                Body::from(r#"{"user_code":"ABCDEFGH"}"#),
            ))
            .await
            .unwrap();
        assert!(matches!(
            response.status(),
            StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND
        ));

        match previous {
            Some(v) => unsafe { std::env::set_var("AYRA_VAULT_SECRET", v) },
            None => unsafe { std::env::remove_var("AYRA_VAULT_SECRET") },
        }
    }

    #[tokio::test]
    async fn sharing_targets_selected_user_and_revoke_updates_that_share() {
        let root = tempfile::tempdir().unwrap();
        let state = state(&root).await;
        let tenant_id = Uuid::new_v4().to_string();
        let owner_session = seed_actor(&state.db, "franchise", &tenant_id).await;
        let manager_session = seed_actor(&state.db, "franchise_manager", &tenant_id).await;
        let owner_id: String = sqlx::query_scalar("SELECT admin_id FROM sessions WHERE id=?")
            .bind(&owner_session)
            .fetch_one(&state.db)
            .await
            .unwrap();
        let manager_id: String =
            sqlx::query_scalar("SELECT admin_id FROM sessions WHERE id=?")
                .bind(&manager_session)
                .fetch_one(&state.db)
                .await
                .unwrap();
        let client_tenant_id = Uuid::new_v4().to_string();
        let client_id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO tenants(id,name,type,owner_email,parent_id,status,created_at)
             VALUES(?, 'Client', 'client', 'client@example.test', ?, 'active', '2026-01-01T00:00:00Z')",
        )
        .bind(&client_tenant_id)
        .bind(&tenant_id)
        .execute(&state.db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users(id,email,role,tenant_id,password_hash,status,created_at)
             VALUES(?, 'client@example.test', 'client', ?, 'unused', 'active', '2026-01-01T00:00:00Z')",
        )
        .bind(&client_id)
        .bind(&client_tenant_id)
        .execute(&state.db)
        .await
        .unwrap();
        let app = app::router(state.clone());

        let targets = app
            .clone()
            .oneshot(request(
                Method::GET,
                "/api/franchise/share-targets",
                &owner_session,
                false,
                Body::empty(),
            ))
            .await
            .unwrap();
        assert_eq!(targets.status(), StatusCode::OK);
        let target_json: Value =
            serde_json::from_slice(&to_bytes(targets.into_body(), 1_048_576).await.unwrap())
                .unwrap();
        assert!(target_json["users"]
            .as_array()
            .unwrap()
            .iter()
            .any(|user| user["id"] == manager_id && user["tenant_id"] == tenant_id));

        let manager_targets = app
            .clone()
            .oneshot(request(
                Method::GET,
                "/api/franchise/share-targets",
                &manager_session,
                false,
                Body::empty(),
            ))
            .await
            .unwrap();
        assert_eq!(manager_targets.status(), StatusCode::OK);
        let manager_targets: Value =
            serde_json::from_slice(&to_bytes(manager_targets.into_body(), 1_048_576).await.unwrap())
                .unwrap();
        let manager_targets = manager_targets["users"].as_array().unwrap();
        assert!(manager_targets.iter().any(|user| user["id"] == owner_id));
        assert!(manager_targets.iter().any(|user| user["id"] == client_id));
        assert!(!manager_targets
            .iter()
            .any(|user| user["role"] == "franchise_manager"));

        let upload = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/franchise/files",
                &owner_session,
                true,
                Body::from(
                    r#"{"filename":"share-test.txt","mime_type":"text/plain","content_base64":"aGVsbG8="}"#,
                ),
            ))
            .await
            .unwrap();
        assert_eq!(upload.status(), StatusCode::CREATED);
        let upload_json: Value =
            serde_json::from_slice(&to_bytes(upload.into_body(), 1_048_576).await.unwrap())
                .unwrap();
        let file_id = upload_json["id"].as_str().unwrap();

        let download = app
            .clone()
            .oneshot(request(
                Method::GET,
                &format!("/api/franchise/files/{file_id}/download"),
                &owner_session,
                false,
                Body::empty(),
            ))
            .await
            .unwrap();
        assert_eq!(download.status(), StatusCode::OK);
        let download: Value =
            serde_json::from_slice(&to_bytes(download.into_body(), 1_048_576).await.unwrap())
                .unwrap();
        assert_eq!(download["filename"], "share-test.txt");
        assert_eq!(download["mime_type"], "text/plain");
        assert_eq!(download["content_base64"], "aGVsbG8=");
        assert_eq!(download["size_bytes"], 5);

        let foreign_tenant_id = Uuid::new_v4().to_string();
        let foreign_session =
            seed_actor(&state.db, "franchise_manager", &foreign_tenant_id).await;
        let foreign_user_id: String =
            sqlx::query_scalar("SELECT admin_id FROM sessions WHERE id=?")
                .bind(&foreign_session)
                .fetch_one(&state.db)
                .await
                .unwrap();
        let foreign_share = app
            .clone()
            .oneshot(request(
                Method::POST,
                &format!("/api/franchise/files/{file_id}/share"),
                &owner_session,
                true,
                Body::from(
                    serde_json::json!({
                        "target_user_id": foreign_user_id,
                        "target_tenant_id": foreign_tenant_id,
                        "permission": "view"
                    })
                    .to_string(),
                ),
            ))
            .await
            .unwrap();
        assert_eq!(foreign_share.status(), StatusCode::NOT_FOUND);

        let share = app
            .clone()
            .oneshot(request(
                Method::POST,
                &format!("/api/franchise/files/{file_id}/share"),
                &owner_session,
                true,
                Body::from(
                    serde_json::json!({
                        "target_user_id": manager_id,
                        "target_tenant_id": tenant_id,
                        "permission": "view"
                    })
                    .to_string(),
                ),
            ))
            .await
            .unwrap();
        assert_eq!(share.status(), StatusCode::CREATED);
        let share_json: Value =
            serde_json::from_slice(&to_bytes(share.into_body(), 1_048_576).await.unwrap())
                .unwrap();
        let share_id = share_json["id"].as_str().unwrap();
        let stored: (String, String, String) = sqlx::query_as(
            "SELECT target_tenant_id,target_user_id,status
             FROM franchise_file_shares WHERE id=?",
        )
        .bind(share_id)
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(stored.0, tenant_id);
        assert_eq!(stored.1, manager_id);
        assert_eq!(stored.2, "active");

        let revoke = app
            .clone()
            .oneshot(request(
                Method::POST,
                &format!("/api/franchise/files/{file_id}/shares/{share_id}/revoke"),
                &owner_session,
                true,
                Body::empty(),
            ))
            .await
            .unwrap();
        assert_eq!(revoke.status(), StatusCode::OK);
        let status: String =
            sqlx::query_scalar("SELECT status FROM franchise_file_shares WHERE id=?")
                .bind(share_id)
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(status, "revoked");
    }
}
