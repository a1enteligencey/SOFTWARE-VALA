use crate::{auth, state::AppState};
use argon2::password_hash::{rand_core::OsRng, SaltString};
use argon2::{Argon2, PasswordHasher};
use axum::body::Body;
use axum::{
    extract::{DefaultBodyLimit, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::Response,
    routing::{get, post},
    Json, Router,
};
use ayraai_shared::{
    ApiError, AuthUser, CreateTenantClientRequest, CreateTenantProjectRequest,
    CreateTenantTaskRequest, DevelopmentProjectEntry, DevelopmentTaskEntry,
    TenantDashboardResponse, TenantEntry, TenantTaskEntry,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::Utc;
use serde::Deserialize;
use sqlx::Row;
use uuid::Uuid;

const MAX_AVATAR_BYTES: usize = 2 * 1024 * 1024;
const MAX_AVATAR_JSON_BYTES: usize = 3 * 1024 * 1024;

fn api_error(status: StatusCode, message: &str) -> (StatusCode, Json<ApiError>) {
    (
        status,
        Json(ApiError {
            error: message.to_owned(),
        }),
    )
}

fn now() -> String {
    Utc::now().to_rfc3339()
}

async fn tenant_context(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(AuthUser, TenantEntry), (StatusCode, Json<ApiError>)> {
    let actor = auth::require_roles(
        state,
        headers,
        &["reseller", "franchise", "franchise_manager", "client"],
    )
    .await?;
    let row = sqlx::query(
        "SELECT t.id,t.name,t.type,t.owner_email,t.parent_id,t.status,t.created_at \
         FROM users u JOIN tenants t ON t.id=u.tenant_id \
         WHERE u.id=? AND u.status='active' AND t.status='active'
           AND (t.type=u.role OR (u.role='franchise_manager' AND t.type='franchise'))",
    )
    .bind(&actor.id)
    .fetch_optional(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?
    .ok_or_else(|| api_error(StatusCode::FORBIDDEN, "active tenant membership required"))?;
    let tenant = TenantEntry {
        id: row.get("id"),
        name: row.get("name"),
        tenant_type: row.get("type"),
        owner_email: row.get("owner_email"),
        parent_id: row.get("parent_id"),
        status: row.get("status"),
        created_at: row.get("created_at"),
    };
    Ok((actor, tenant))
}

async fn tenant_dashboard(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<TenantDashboardResponse>, (StatusCode, Json<ApiError>)> {
    let (_, tenant) = tenant_context(&state, &headers).await?;
    let children = if tenant.tenant_type == "client" {
        Vec::new()
    } else {
        sqlx::query(
            "SELECT id,name,type,owner_email,parent_id,status,created_at FROM tenants \
             WHERE parent_id=? ORDER BY created_at DESC",
        )
        .bind(&tenant.id)
        .fetch_all(&state.db)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?
        .into_iter()
        .map(|row| TenantEntry {
            id: row.get("id"),
            name: row.get("name"),
            tenant_type: row.get("type"),
            owner_email: row.get("owner_email"),
            parent_id: row.get("parent_id"),
            status: row.get("status"),
            created_at: row.get("created_at"),
        })
        .collect()
    };
    let projects = sqlx::query(
        "SELECT id,name,status,created_at FROM projects \
         WHERE tenant_id=? OR (?!='client' AND tenant_id IN \
             (SELECT id FROM tenants WHERE parent_id=?)) \
         ORDER BY created_at DESC LIMIT 100",
    )
    .bind(&tenant.id)
    .bind(&tenant.tenant_type)
    .bind(&tenant.id)
    .fetch_all(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?
    .into_iter()
    .map(|row| DevelopmentProjectEntry {
        id: row.get("id"),
        name: row.get("name"),
        status: row.get("status"),
        created_at: row.get("created_at"),
    })
    .collect();
    let tasks = sqlx::query(
        "SELECT t.id,t.project_id,p.name AS project_name,t.title,t.status,t.note,t.scheduled_for, \
             t.started_at,t.completed_at,t.retries,t.created_at \
         FROM tasks t JOIN projects p ON p.id=t.project_id \
         WHERE p.tenant_id=? OR (?!='client' AND p.tenant_id IN \
             (SELECT id FROM tenants WHERE parent_id=?)) \
         ORDER BY t.created_at DESC LIMIT 100",
    )
    .bind(&tenant.id)
    .bind(&tenant.tenant_type)
    .bind(&tenant.id)
    .fetch_all(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?
    .into_iter()
    .map(|row| TenantTaskEntry {
        id: row.get("id"),
        project_id: row.get("project_id"),
        project_name: row.get("project_name"),
        title: row.get("title"),
        status: row.get("status"),
        note: row.get("note"),
        scheduled_for: row.get("scheduled_for"),
        started_at: row.get("started_at"),
        completed_at: row.get("completed_at"),
        retries: row.get("retries"),
        created_at: row.get("created_at"),
    })
    .collect();
    Ok(Json(TenantDashboardResponse {
        tenant,
        children,
        projects,
        tasks,
    }))
}

async fn create_client(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<CreateTenantClientRequest>,
) -> Result<(StatusCode, Json<TenantEntry>), (StatusCode, Json<ApiError>)> {
    let (actor, parent) = tenant_context(&state, &headers).await?;
    if actor.role == "franchise_manager" {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "franchise managers cannot create owner-level child tenants",
        ));
    }
    if parent.tenant_type == "client" {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "client tenants cannot create child tenants",
        ));
    }
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    let name = request.name.trim();
    let email = request.owner_email.trim().to_lowercase();
    let email_parts: Vec<_> = email.split('@').collect();
    if name.is_empty() || name.len() > 120 {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "client name must be 1-120 characters",
        ));
    }
    if email_parts.len() != 2 || email_parts[0].is_empty() || !email_parts[1].contains('.') {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "valid owner email required",
        ));
    }
    if request.password.len() < 12 {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "password must be at least 12 characters",
        ));
    }
    let password_hash = Argon2::default()
        .hash_password(
            request.password.as_bytes(),
            &SaltString::generate(&mut OsRng),
        )
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "password hashing failed"))?
        .to_string();
    let id = Uuid::new_v4().to_string();
    let user_id = Uuid::new_v4().to_string();
    let created_at = now();
    let mut transaction = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    sqlx::query(
        "INSERT INTO tenants(id,name,type,owner_email,parent_id,status,created_at) \
         VALUES(?,?, 'client', ?, ?, 'active', ?)",
    )
    .bind(&id)
    .bind(name)
    .bind(&email)
    .bind(&parent.id)
    .bind(&created_at)
    .execute(&mut *transaction)
    .await
    .map_err(|_| api_error(StatusCode::CONFLICT, "client tenant could not be created"))?;
    sqlx::query(
        "INSERT INTO users(id,email,role,tenant_id,password_hash,status,created_at) \
         VALUES(?, ?, 'client', ?, ?, 'active', ?)",
    )
    .bind(&user_id)
    .bind(&email)
    .bind(&id)
    .bind(password_hash)
    .bind(&created_at)
    .execute(&mut *transaction)
    .await
    .map_err(|_| api_error(StatusCode::CONFLICT, "client owner account already exists"))?;
    crate::audit::record(
        &mut transaction,
        "tenant.client.created",
        Some(&actor.email),
        "success",
        Some(&format!("tenant={id} parent={}", parent.id)),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    transaction.commit().await.map_err(|_| {
        api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "client tenant creation failed",
        )
    })?;
    Ok((
        StatusCode::CREATED,
        Json(TenantEntry {
            id,
            name: name.to_owned(),
            tenant_type: "client".to_owned(),
            owner_email: email,
            parent_id: Some(parent.id),
            status: "active".to_owned(),
            created_at,
        }),
    ))
}

async fn create_project(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<CreateTenantProjectRequest>,
) -> Result<(StatusCode, Json<DevelopmentProjectEntry>), (StatusCode, Json<ApiError>)> {
    let (actor, tenant) = tenant_context(&state, &headers).await?;
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    let name = request.name.trim();
    if name.is_empty() || name.len() > 120 {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "project name must be 1-120 characters",
        ));
    }
    let id = Uuid::new_v4().to_string();
    let created_at = now();
    let mut transaction = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    sqlx::query(
        "INSERT INTO projects(id,name,owner_email,tenant_id,status,created_at) \
         VALUES(?,?,?,?,'active',?)",
    )
    .bind(&id)
    .bind(name)
    .bind(&actor.email)
    .bind(&tenant.id)
    .bind(&created_at)
    .execute(&mut *transaction)
    .await
    .map_err(|_| {
        api_error(
            StatusCode::CONFLICT,
            "project name already exists for this owner",
        )
    })?;
    crate::audit::record(
        &mut transaction,
        "tenant.project.created",
        Some(&actor.email),
        "success",
        Some(&format!("project={id} tenant={}", tenant.id)),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    transaction
        .commit()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "project creation failed"))?;
    Ok((
        StatusCode::CREATED,
        Json(DevelopmentProjectEntry {
            id,
            name: name.to_owned(),
            status: "active".to_owned(),
            created_at,
        }),
    ))
}

async fn create_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<CreateTenantTaskRequest>,
) -> Result<(StatusCode, Json<DevelopmentTaskEntry>), (StatusCode, Json<ApiError>)> {
    let (actor, tenant) = tenant_context(&state, &headers).await?;
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    let project = sqlx::query(
        "SELECT id FROM projects WHERE id=? AND \
         (tenant_id=? OR (?!='client' AND tenant_id IN (SELECT id FROM tenants WHERE parent_id=?)))",
    )
    .bind(&request.project_id)
    .bind(&tenant.id)
    .bind(&tenant.tenant_type)
    .bind(&tenant.id)
    .fetch_optional(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?
    .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "project not found"))?;
    let project_id: String = project.get("id");
    let title = request.title.trim();
    if title.is_empty() || title.len() > 500 {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "task title must be 1-500 characters",
        ));
    }
    let description = request
        .description
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.chars().take(4000).collect::<String>());
    let id = Uuid::new_v4().to_string();
    let timestamp = now();
    let mut transaction = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    sqlx::query(
        "INSERT INTO tasks(id,project_id,title,description,status,note,created_by,created_at,updated_at) \
         VALUES(?,?,?,?, 'queued','Queued for AYRA task runner.',?,?,?)",
    )
    .bind(&id)
    .bind(&project_id)
    .bind(title)
    .bind(description.as_deref())
    .bind(&actor.email)
    .bind(&timestamp)
    .bind(&timestamp)
    .execute(&mut *transaction)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "task could not be queued"))?;
    crate::audit::record(
        &mut transaction,
        "task.queued",
        Some(&actor.email),
        "success",
        Some(&format!(
            "project={project_id} task={id} tenant={}",
            tenant.id
        )),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    transaction
        .commit()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "task queue save failed"))?;
    Ok((
        StatusCode::CREATED,
        Json(DevelopmentTaskEntry {
            id,
            project_id,
            title: title.to_owned(),
            description,
            status: "queued".to_owned(),
            note: Some("Queued for AYRA task runner.".to_owned()),
            scheduled_for: None,
            started_at: None,
            completed_at: None,
            retries: 0,
            created_at: timestamp.clone(),
            updated_at: timestamp,
        }),
    ))
}

#[derive(Deserialize)]
struct AvatarUploadRequest {
    mime_type: String,
    data_base64: String,
}

fn accepted_avatar_mime(mime_type: &str, data: &[u8]) -> Option<&'static str> {
    match mime_type {
        "image/png" if data.starts_with(b"\x89PNG\r\n\x1a\n") => Some("image/png"),
        "image/jpeg" if data.starts_with(&[0xff, 0xd8, 0xff]) => Some("image/jpeg"),
        "image/webp" if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" => {
            Some("image/webp")
        }
        _ => None,
    }
}

async fn get_avatar(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, Json<ApiError>)> {
    let (actor, tenant) = tenant_context(&state, &headers).await?;
    if tenant.tenant_type == "client" {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "profile photo is not available for this role",
        ));
    }
    let row =
        sqlx::query("SELECT avatar_mime,avatar_data FROM users WHERE id=? AND status='active'")
            .bind(&actor.id)
            .fetch_optional(&state.db)
            .await
            .map_err(|_| {
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "profile photo unavailable",
                )
            })?
            .ok_or_else(|| api_error(StatusCode::UNAUTHORIZED, "authentication required"))?;
    let mime: Option<String> = row.get("avatar_mime");
    let data: Option<Vec<u8>> = row.get("avatar_data");
    let Some((mime, data)) = mime.zip(data) else {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = StatusCode::NO_CONTENT;
        return Ok(response);
    };
    let mime = accepted_avatar_mime(&mime, &data).ok_or_else(|| {
        api_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "stored profile photo is invalid",
        )
    })?;
    let mut response = Response::new(Body::from(data));
    *response.status_mut() = StatusCode::OK;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}

async fn upload_avatar(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<AvatarUploadRequest>,
) -> Result<StatusCode, (StatusCode, Json<ApiError>)> {
    let (actor, tenant) = tenant_context(&state, &headers).await?;
    if tenant.tenant_type == "client" {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "profile photo is not available for this role",
        ));
    }
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    let data = STANDARD
        .decode(request.data_base64.as_bytes())
        .map_err(|_| api_error(StatusCode::BAD_REQUEST, "profile photo data is invalid"))?;
    if data.is_empty() || data.len() > MAX_AVATAR_BYTES {
        return Err(api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "profile photo must be between 1 byte and 2 MiB",
        ));
    }
    let mime = accepted_avatar_mime(&request.mime_type, &data).ok_or_else(|| {
        api_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "use a valid PNG, JPEG, or WebP image",
        )
    })?;
    let mut transaction = state.db.begin().await.map_err(|_| {
        api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "profile photo could not be saved",
        )
    })?;
    let updated =
        sqlx::query("UPDATE users SET avatar_mime=?,avatar_data=? WHERE id=? AND status='active'")
            .bind(mime)
            .bind(&data)
            .bind(&actor.id)
            .execute(&mut *transaction)
            .await
            .map_err(|_| {
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "profile photo could not be saved",
                )
            })?;
    if updated.rows_affected() != 1 {
        return Err(api_error(
            StatusCode::UNAUTHORIZED,
            "active account required",
        ));
    }
    crate::audit::record(
        &mut transaction,
        "profile.avatar.updated",
        Some(&actor.email),
        "success",
        None,
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    transaction.commit().await.map_err(|_| {
        api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "profile photo could not be saved",
        )
    })?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_avatar(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<StatusCode, (StatusCode, Json<ApiError>)> {
    let (actor, tenant) = tenant_context(&state, &headers).await?;
    if tenant.tenant_type == "client" {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "profile photo is not available for this role",
        ));
    }
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    let mut transaction = state.db.begin().await.map_err(|_| {
        api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "profile photo could not be removed",
        )
    })?;
    let updated = sqlx::query(
        "UPDATE users SET avatar_mime=NULL,avatar_data=NULL WHERE id=? AND status='active'",
    )
    .bind(&actor.id)
    .execute(&mut *transaction)
    .await
    .map_err(|_| {
        api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "profile photo could not be removed",
        )
    })?;
    if updated.rows_affected() != 1 {
        return Err(api_error(
            StatusCode::UNAUTHORIZED,
            "active account required",
        ));
    }
    crate::audit::record(
        &mut transaction,
        "profile.avatar.removed",
        Some(&actor.email),
        "success",
        None,
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    transaction.commit().await.map_err(|_| {
        api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "profile photo could not be removed",
        )
    })?;
    Ok(StatusCode::NO_CONTENT)
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/tenant/dashboard", get(tenant_dashboard))
        .route("/api/tenant/clients", post(create_client))
        .route("/api/tenant/projects", post(create_project))
        .route("/api/tenant/tasks", post(create_task))
        .route(
            "/api/tenant/profile/avatar",
            get(get_avatar)
                .post(upload_avatar)
                .delete(delete_avatar)
                .layer(DefaultBodyLimit::max(MAX_AVATAR_JSON_BYTES)),
        )
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app, db};
    use axum::{
        body::{to_bytes, Body},
        http::{Method, Request},
    };
    use std::{collections::HashMap, sync::Arc};
    use tempfile::TempDir;
    use tokio::sync::Mutex;
    use tower::ServiceExt;

    async fn test_state(root: &TempDir) -> AppState {
        let db = db::connect(root.path().join("portals.db").to_str().unwrap())
            .await
            .unwrap();
        db::migrate(&db).await.unwrap();
        AppState {
            db,
            bootstrap_token: None,
            login_attempts: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    async fn seed_tenant(
        state: &AppState,
        role: &str,
        email: &str,
        parent_id: Option<&str>,
    ) -> (String, String) {
        let tenant_id = Uuid::new_v4().to_string();
        let user_id = Uuid::new_v4().to_string();
        let session_id = Uuid::new_v4().to_string();
        let timestamp = now();
        sqlx::query("INSERT INTO tenants(id,name,type,owner_email,parent_id,status,created_at) VALUES(?,?,?, ?,?,'active',?)")
            .bind(&tenant_id).bind(format!("{role} tenant")).bind(role).bind(email).bind(parent_id).bind(&timestamp)
            .execute(&state.db).await.unwrap();
        sqlx::query("INSERT INTO users(id,email,role,tenant_id,password_hash,status,created_at) VALUES(?,?,?,?,'unused','active',?)")
            .bind(&user_id).bind(email).bind(role).bind(&tenant_id).bind(&timestamp)
            .execute(&state.db).await.unwrap();
        sqlx::query("INSERT INTO sessions(id,admin_id,actor_kind,expires_at,created_at) VALUES(?,?,'user','2099-01-01T00:00:00Z',?)")
            .bind(&session_id).bind(&user_id).bind(&timestamp).execute(&state.db).await.unwrap();
        (tenant_id, session_id)
    }

    fn request(method: Method, uri: &str, session: &str, body: &str) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .header(
                "cookie",
                format!("ayra_session={session}; ayra_csrf=test-token"),
            )
            .header("x-csrf-token", "test-token")
            .body(Body::from(body.to_owned()))
            .unwrap()
    }

    #[tokio::test]
    async fn parent_tenant_can_create_child_client_and_queue_scoped_work() {
        let root = TempDir::new().unwrap();
        let state = test_state(&root).await;
        let (_, session) = seed_tenant(&state, "franchise", "owner@example.test", None).await;
        let app = app::router(state.clone());
        let response = app.clone().oneshot(request(
            Method::POST,
            "/api/tenant/clients",
            &session,
            r#"{"name":"Client One","owner_email":"client@example.test","password":"long-enough-password"}"#,
        )).await.unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let client: TenantEntry =
            serde_json::from_slice(&to_bytes(response.into_body(), 1_048_576).await.unwrap())
                .unwrap();
        assert!(client.parent_id.is_some());
        let response = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/auth/login",
                &session,
                r#"{"email":"client@example.test","password":"long-enough-password"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let login: ayraai_shared::AuthResponse =
            serde_json::from_slice(&to_bytes(response.into_body(), 1_048_576).await.unwrap())
                .unwrap();
        assert_eq!(login.user.unwrap().role, "client");

        let response = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/tenant/projects",
                &session,
                r#"{"name":"Portal project"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let project: DevelopmentProjectEntry =
            serde_json::from_slice(&to_bytes(response.into_body(), 1_048_576).await.unwrap())
                .unwrap();

        let task_request = serde_json::json!({"project_id":project.id,"title":"Portal task","description":"MVP task"}).to_string();
        let response = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/tenant/tasks",
                &session,
                &task_request,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);

        let response = app
            .oneshot(request(Method::GET, "/api/tenant/dashboard", &session, ""))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let dashboard: TenantDashboardResponse =
            serde_json::from_slice(&to_bytes(response.into_body(), 1_048_576).await.unwrap())
                .unwrap();
        assert_eq!(dashboard.children.len(), 1);
        assert_eq!(dashboard.projects.len(), 1);
        assert_eq!(dashboard.tasks.len(), 1);
        assert_eq!(dashboard.tasks[0].status, "queued");
    }

    #[tokio::test]
    async fn client_tenant_cannot_create_children_or_access_another_tenants_project() {
        let root = TempDir::new().unwrap();
        let state = test_state(&root).await;
        let (_, session) = seed_tenant(&state, "client", "client@example.test", None).await;
        let (other_tenant, _) = seed_tenant(&state, "client", "other@example.test", None).await;
        let other_project = Uuid::new_v4().to_string();
        sqlx::query("INSERT INTO projects(id,name,owner_email,tenant_id,status,created_at) VALUES(?, 'Private', 'other@example.test', ?, 'active', ?)")
            .bind(&other_project).bind(&other_tenant).bind(now()).execute(&state.db).await.unwrap();
        let app = app::router(state.clone());
        let response = app.clone().oneshot(request(
            Method::POST,
            "/api/tenant/clients",
            &session,
            r#"{"name":"Not allowed","owner_email":"x@example.test","password":"long-enough-password"}"#,
        )).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let body = serde_json::json!({"project_id":other_project,"title":"Cross tenant task","description":null}).to_string();
        let response = app
            .oneshot(request(Method::POST, "/api/tenant/tasks", &session, &body))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let project_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM projects WHERE tenant_id=?")
                .bind(other_tenant)
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(project_count, 1);
    }

    #[tokio::test]
    async fn franchise_manager_cannot_create_client_accounts() {
        let root = TempDir::new().unwrap();
        let state = test_state(&root).await;
        let (tenant_id, _) = seed_tenant(&state, "franchise", "owner@example.test", None).await;
        let manager_id = Uuid::new_v4().to_string();
        let manager_session = Uuid::new_v4().to_string();
        let timestamp = now();
        sqlx::query("INSERT INTO users(id,email,role,tenant_id,password_hash,status,created_at) VALUES(?, 'manager@example.test', 'franchise_manager', ?, 'unused', 'active', ?)")
            .bind(&manager_id)
            .bind(&tenant_id)
            .bind(&timestamp)
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO sessions(id,admin_id,actor_kind,expires_at,created_at) VALUES(?,?,'user','2099-01-01T00:00:00Z',?)")
            .bind(&manager_session)
            .bind(&manager_id)
            .bind(&timestamp)
            .execute(&state.db)
            .await
            .unwrap();

        let response = app::router(state)
            .oneshot(request(
                Method::POST,
                "/api/tenant/clients",
                &manager_session,
                r#"{"name":"Blocked client","owner_email":"blocked@example.test","password":"long-enough-password"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn profile_avatar_is_validated_persisted_and_scoped_to_the_session_user() {
        let root = TempDir::new().unwrap();
        let state = test_state(&root).await;
        let (tenant_id, session) =
            seed_tenant(&state, "franchise", "owner@example.test", None).await;
        let app = app::router(state.clone());
        let png = b"\x89PNG\r\n\x1a\nprofile-test";
        let body = serde_json::json!({
            "mime_type": "image/png",
            "data_base64": STANDARD.encode(png),
        })
        .to_string();
        let response = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/tenant/profile/avatar",
                &session,
                &body,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let response = app
            .clone()
            .oneshot(request(
                Method::GET,
                "/api/tenant/profile/avatar",
                &session,
                "",
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/png"
        );
        assert_eq!(
            to_bytes(response.into_body(), 1024).await.unwrap().as_ref(),
            png
        );

        let (_, other_session) = seed_tenant(&state, "franchise", "other@example.test", None).await;
        let response = app
            .clone()
            .oneshot(request(
                Method::GET,
                "/api/tenant/profile/avatar",
                &other_session,
                "",
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let response = app
            .clone()
            .oneshot(request(
                Method::DELETE,
                "/api/tenant/profile/avatar",
                &session,
                "",
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let response = app
            .oneshot(request(
                Method::GET,
                "/api/tenant/profile/avatar",
                &session,
                "",
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let stored_tenant_id: String =
            sqlx::query_scalar("SELECT tenant_id FROM users WHERE email='owner@example.test'")
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(stored_tenant_id, tenant_id);
    }

    #[tokio::test]
    async fn profile_avatar_rejects_mime_mismatch_and_oversized_images() {
        let root = TempDir::new().unwrap();
        let state = test_state(&root).await;
        let (_, session) = seed_tenant(&state, "franchise", "owner@example.test", None).await;
        let app = app::router(state);
        let mismatch = serde_json::json!({
            "mime_type": "image/png",
            "data_base64": STANDARD.encode(b"not an image"),
        })
        .to_string();
        let response = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/tenant/profile/avatar",
                &session,
                &mismatch,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

        let oversized = serde_json::json!({
            "mime_type": "image/png",
            "data_base64": STANDARD.encode([b"\x89PNG\r\n\x1a\n".as_slice(), &vec![0; MAX_AVATAR_BYTES]].concat()),
        }).to_string();
        let response = app
            .oneshot(request(
                Method::POST,
                "/api/tenant/profile/avatar",
                &session,
                &oversized,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn additive_migration_backfills_unique_tenant_owner_and_projects() {
        let root = TempDir::new().unwrap();
        let state = test_state(&root).await;
        let tenant_id = Uuid::new_v4().to_string();
        let project_id = Uuid::new_v4().to_string();
        let timestamp = now();
        sqlx::query("INSERT INTO tenants(id,name,type,owner_email,status,created_at) VALUES(?,'Reseller','reseller','owner@example.test','active',?)")
            .bind(&tenant_id).bind(&timestamp).execute(&state.db).await.unwrap();
        sqlx::query("INSERT INTO users(id,email,role,tenant_id,password_hash,status,created_at) VALUES('legacy-user','owner@example.test','reseller',NULL,'unused','active',?)")
            .bind(&timestamp).execute(&state.db).await.unwrap();
        sqlx::query("INSERT INTO projects(id,name,owner_email,status,created_at) VALUES(?,'Legacy project','owner@example.test','active',?)")
            .bind(&project_id).bind(&timestamp).execute(&state.db).await.unwrap();

        db::migrate(&state.db).await.unwrap();

        let user_tenant: Option<String> =
            sqlx::query_scalar("SELECT tenant_id FROM users WHERE id='legacy-user'")
                .fetch_one(&state.db)
                .await
                .unwrap();
        let project_tenant: Option<String> =
            sqlx::query_scalar("SELECT tenant_id FROM projects WHERE id=?")
                .bind(project_id)
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(user_tenant.as_deref(), Some(tenant_id.as_str()));
        assert_eq!(project_tenant.as_deref(), Some(tenant_id.as_str()));
    }

    #[tokio::test]
    async fn super_admin_can_provision_existing_tenant_owner_by_matching_role_and_email() {
        let root = TempDir::new().unwrap();
        let state = test_state(&root).await;
        let tenant_id = Uuid::new_v4().to_string();
        let timestamp = now();
        sqlx::query("INSERT INTO tenants(id,name,type,owner_email,status,created_at) VALUES(?,'Existing','reseller','owner@example.test','active',?)")
            .bind(&tenant_id).bind(&timestamp).execute(&state.db).await.unwrap();
        sqlx::query("INSERT INTO super_admins(id,email,password_hash,role,created_at) VALUES('admin','admin@example.test','unused','super_admin',?)")
            .bind(&timestamp).execute(&state.db).await.unwrap();
        sqlx::query("INSERT INTO sessions(id,admin_id,actor_kind,expires_at,created_at) VALUES('admin-session','admin','super_admin','2099-01-01T00:00:00Z',?)")
            .bind(&timestamp).execute(&state.db).await.unwrap();

        let app = app::router(state.clone());
        let admin_email_request = serde_json::json!({
            "email":"admin@example.test",
            "password":"long-enough-password",
            "role":"reseller",
            "tenant_id":tenant_id,
        })
        .to_string();
        let response = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/super-admin/users",
                "admin-session",
                &admin_email_request,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let admin_user_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM users WHERE lower(email)='admin@example.test'",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(admin_user_count, 0);

        let response = app.clone().oneshot(request(
            Method::POST,
            "/api/super-admin/users",
            "admin-session",
            r#"{"email":"owner@example.test","password":"long-enough-password","role":"reseller","tenant_id":null}"#,
        )).await.unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let membership: Option<String> =
            sqlx::query_scalar("SELECT tenant_id FROM users WHERE email='owner@example.test'")
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(membership.as_deref(), Some(tenant_id.as_str()));

        let response = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/auth/login",
                "admin-session",
                r#"{"email":"owner@example.test","password":"long-enough-password"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let session = response
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .split_once('=')
            .unwrap()
            .1
            .to_owned();
        let response = app
            .oneshot(request(Method::GET, "/api/tenant/dashboard", &session, ""))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
}
