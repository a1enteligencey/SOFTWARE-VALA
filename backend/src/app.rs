use crate::{audit, auth, state::AppState};
use argon2::password_hash::{rand_core::OsRng, SaltString};
use argon2::{Argon2, PasswordHasher};
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use ayraai_shared::{
    ApiError, ApprovalEntry, AuditLogEntry, CeoOverviewResponse, CeoRegistryEntry,
    CeoRegistryRequest, CreateApprovalRequest, CreateTenantRequest, CreateUserRequest,
    DecisionRequest, HealthResponse, OverviewResponse, RegistryCounts, SetupStatus, TenantEntry,
    UserEntry,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use tower_http::{
    cors::{AllowOrigin, CorsLayer},
    trace::TraceLayer,
};
use uuid::Uuid;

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
async fn audit(
    state: &AppState,
    action: &str,
    actor: Option<&str>,
    result: &str,
    details: Option<&str>,
) -> Result<(), (StatusCode, Json<ApiError>)> {
    let mut transaction = state.db.begin().await.map_err(|error| {
        tracing::error!(action, reason = %error, "audit log write failed");
        api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed")
    })?;
    audit::record(&mut transaction, action, actor, result, details)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    transaction.commit().await.map_err(|error| {
        tracing::error!(action, reason = %error, "audit log write failed");
        api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed")
    })?;
    Ok(())
}

async fn health(State(state): State<AppState>) -> impl IntoResponse {
    let db = match sqlx::query_scalar::<_, i64>("SELECT 1")
        .fetch_one(&state.db)
        .await
    {
        Ok(_) => "healthy",
        Err(_) => "unavailable",
    };
    let status = if db == "healthy" {
        "healthy"
    } else {
        "degraded"
    };
    (
        if db == "healthy" {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        },
        Json(HealthResponse {
            status: status.to_owned(),
            db: db.to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            time: now(),
        }),
    )
}

async fn setup_status(
    State(state): State<AppState>,
) -> Result<Json<SetupStatus>, (StatusCode, Json<ApiError>)> {
    let count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM super_admins")
        .fetch_one(&state.db)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    Ok(Json(SetupStatus {
        setup_required: count == 0,
    }))
}

async fn overview(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<OverviewResponse>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let backend_probe = health(State(state.clone())).await.into_response();
    let backend_healthy = backend_probe.status().is_success();
    let database_healthy = backend_probe.status().is_success();
    let system_health = if backend_healthy && database_healthy {
        "healthy"
    } else {
        "degraded"
    };
    let database_health = if database_healthy {
        "healthy"
    } else {
        "unavailable"
    };
    let domain = headers
        .get("host")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "request Host header unavailable"))?
        .to_owned();
    let https = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(",").next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("https"));
    let super_admin_count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM super_admins")
        .fetch_one(&state.db)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let pending_approvals =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM boss_approvals WHERE status=?")
            .bind("pending")
            .fetch_one(&state.db)
            .await
            .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let audit_log_count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM audit_logs")
        .fetch_one(&state.db)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    Ok(Json(OverviewResponse {
        system_health: system_health.to_owned(),
        database_health: database_health.to_owned(),
        domain,
        https,
        super_admin_count,
        pending_approvals,
        audit_log_count,
    }))
}
async fn audit_logs(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<AuditLogEntry>>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let rows = sqlx::query("SELECT id,action,actor_email,result,created_at FROM audit_logs ORDER BY created_at DESC LIMIT 100").fetch_all(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    Ok(Json(
        rows.into_iter()
            .map(|r| AuditLogEntry {
                id: r.get("id"),
                action: r.get("action"),
                actor_email: r.get("actor_email"),
                result: r.get("result"),
                created_at: r.get("created_at"),
            })
            .collect(),
    ))
}

fn approval_from_row(r: sqlx::sqlite::SqliteRow) -> ApprovalEntry {
    ApprovalEntry {
        id: r.get("id"),
        title: r.get("title"),
        description: r.get("description"),
        requested_by: r.get("requested_by"),
        payload_json: r.get("payload_json"),
        status: r.get("status"),
        decision_reason: r.get("decision_reason"),
        decided_by: r.get("decided_by"),
        created_at: r.get("created_at"),
        decided_at: r.get("decided_at"),
    }
}

#[derive(Deserialize)]
struct ApprovalFilter {
    status: Option<String>,
}

async fn boss_approvals(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(filter): Query<ApprovalFilter>,
) -> Result<Json<Vec<ApprovalEntry>>, (StatusCode, Json<ApiError>)> {
    auth::require_roles(&state, &headers, &["super_admin", "boss"]).await?;
    let sql = if filter
        .status
        .as_deref()
        .is_some_and(|v| matches!(v, "pending" | "approved" | "rejected"))
    {
        "SELECT * FROM boss_approvals WHERE status=? ORDER BY created_at DESC LIMIT 100"
    } else {
        "SELECT * FROM boss_approvals ORDER BY created_at DESC LIMIT 100"
    };
    let rows = if let Some(status) = filter
        .status
        .filter(|v| matches!(v.as_str(), "pending" | "approved" | "rejected"))
    {
        sqlx::query(sql).bind(status).fetch_all(&state.db).await
    } else {
        sqlx::query(sql).fetch_all(&state.db).await
    };
    let rows =
        rows.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    Ok(Json(rows.into_iter().map(approval_from_row).collect()))
}

async fn create_approval(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateApprovalRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ApiError>)> {
    let actor = auth::require_roles(&state, &headers, &["super_admin", "boss"]).await?;
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    if req.title.trim().is_empty() || req.description.trim().is_empty() {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "title and description are required",
        ));
    }
    let id = Uuid::new_v4().to_string();
    let payload = serde_json::to_string(&req.payload_json)
        .map_err(|_| api_error(StatusCode::BAD_REQUEST, "payload_json must be valid JSON"))?;
    let mut transaction = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    sqlx::query("INSERT INTO boss_approvals(id,title,description,requested_by,payload_json,status,created_at) VALUES (?, ?, ?, ?, ?, 'pending', ?)")
        .bind(&id).bind(req.title.trim()).bind(req.description.trim()).bind(&actor.email).bind(payload).bind(now()).execute(&mut *transaction).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    audit::record(
        &mut transaction,
        "approval.created",
        Some(&actor.email),
        "success",
        Some(&id),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    transaction.commit().await.map_err(|_| {
        api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "approval creation failed",
        )
    })?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"id":id,"status":"pending"})),
    ))
}

async fn approval_decision(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<DecisionRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ApiError>)> {
    let actor = auth::require_roles(&state, &headers, &["super_admin", "boss"]).await?;
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    if !matches!(req.decision.as_str(), "approved" | "rejected") {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "decision must be approved or rejected",
        ));
    }
    if req.reason.trim().len() < 3 {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "decision reason is required",
        ));
    }
    let mut transaction = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let result = sqlx::query("UPDATE boss_approvals SET status=?,decision_reason=?,decided_by=?,decided_at=? WHERE id=? AND status='pending'")
        .bind(&req.decision).bind(req.reason.trim()).bind(&actor.email).bind(now()).bind(&id).execute(&mut *transaction).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    if result.rows_affected() == 0 {
        return Err(api_error(
            StatusCode::NOT_FOUND,
            "pending approval not found",
        ));
    }
    audit::record(
        &mut transaction,
        "approval.decision",
        Some(&actor.email),
        "success",
        Some(&format!("approval={} decision={}", id, req.decision)),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    transaction.commit().await.map_err(|_| {
        api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "approval decision failed",
        )
    })?;
    Ok((StatusCode::OK, Json(json!({"status":"updated"}))))
}

async fn upsert_registry(
    state: &AppState,
    kind: &str,
    name: &str,
    provider: &str,
    status: &str,
    notes: Option<&str>,
) -> Result<(), sqlx::Error> {
    let id = Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO ceo_registry(id,kind,name,provider,status,last_checked_at,notes,created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(kind,name,provider) DO UPDATE SET status=excluded.status,last_checked_at=excluded.last_checked_at,notes=excluded.notes")
        .bind(id).bind(kind).bind(name).bind(provider).bind(status).bind(now()).bind(notes).bind(now()).execute(&state.db).await?;
    Ok(())
}

async fn probe_http(url: Option<String>) -> (&'static str, Option<String>) {
    let Some(url) = url.filter(|v| !v.trim().is_empty()) else {
        return ("not_configured", None);
    };
    let Ok(client) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .build()
    else {
        return ("unavailable", None);
    };
    match client.get(url).send().await {
        Ok(r) if r.status().is_success() => ("connected", None),
        Ok(r) => ("unavailable", Some(format!("HTTP {}", r.status()))),
        Err(_) => ("unavailable", None),
    }
}

async fn registry_entry(
    state: &AppState,
    kind: &str,
    name: &str,
) -> Result<CeoRegistryEntry, (StatusCode, Json<ApiError>)> {
    let row = sqlx::query("SELECT id,kind,name,provider,status,last_checked_at,notes FROM ceo_registry WHERE kind=? AND name=? LIMIT 1")
        .bind(kind).bind(name).fetch_one(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "registry unavailable"))?;
    Ok(CeoRegistryEntry {
        id: row.get("id"),
        kind: row.get("kind"),
        name: row.get("name"),
        provider: row.get("provider"),
        status: row.get("status"),
        last_checked_at: row.get("last_checked_at"),
        notes: row.get("notes"),
    })
}

async fn refresh_ceo(state: &AppState) -> Result<(), (StatusCode, Json<ApiError>)> {
    let ollama_url = std::env::var("AYRA_OLLAMA_URL")
        .or_else(|_| std::env::var("AYRAAI_OLLAMA_URL"))
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:11434".to_owned());
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(4))
        .build()
        .map_err(|_| {
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "runtime checker unavailable",
            )
        })?;
    let (ollama_status, ollama_notes) = match client
        .get(format!("{}/api/tags", ollama_url.trim_end_matches('/')))
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => match r.json::<Value>().await {
            Ok(v) => {
                if let Some(models) = v.get("models").and_then(|x| x.as_array()) {
                    for model in models {
                        let name = model
                            .get("name")
                            .and_then(|x| x.as_str())
                            .unwrap_or("unknown");
                        upsert_registry(state, "model", name, "ollama", "connected", None)
                            .await
                            .map_err(|_| {
                                api_error(StatusCode::INTERNAL_SERVER_ERROR, "registry unavailable")
                            })?;
                    }
                }
                ("connected", None)
            }
            Err(_) => ("unavailable", Some("invalid Ollama response".to_owned())),
        },
        Ok(r) => ("unavailable", Some(format!("HTTP {}", r.status()))),
        Err(_) => ("unavailable", None),
    };
    upsert_registry(
        state,
        "tool",
        "Ollama",
        "ollama",
        ollama_status,
        ollama_notes.as_deref(),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "registry unavailable"))?;
    let (oh_status, oh_notes) = probe_http(std::env::var("AYRAAI_OPENHANDS_URL").ok()).await;
    upsert_registry(
        state,
        "tool",
        "OpenHands",
        "openhands",
        oh_status,
        oh_notes.as_deref(),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "registry unavailable"))?;
    let (az_status, az_notes) = probe_http(std::env::var("AYRAAI_AGENT_ZERO_URL").ok()).await;
    upsert_registry(
        state,
        "agent",
        "Agent Zero",
        "agent-zero",
        az_status,
        az_notes.as_deref(),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "registry unavailable"))?;
    let (browser_status, browser_notes) =
        probe_http(std::env::var("AYRAAI_BROWSER_URL").ok()).await;
    upsert_registry(
        state,
        "tool",
        "Browser",
        "browser",
        browser_status,
        browser_notes.as_deref(),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "registry unavailable"))?;
    Ok(())
}

async fn ceo_overview(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<CeoOverviewResponse>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    refresh_ceo(&state).await?;
    let db = if sqlx::query_scalar::<_, i64>("SELECT 1")
        .fetch_one(&state.db)
        .await
        .is_ok()
    {
        "healthy"
    } else {
        "unavailable"
    };
    let models =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM ceo_registry WHERE kind='model'")
            .fetch_one(&state.db)
            .await
            .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let agents =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM ceo_registry WHERE kind='agent'")
            .fetch_one(&state.db)
            .await
            .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let tools = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM ceo_registry WHERE kind='tool'")
        .fetch_one(&state.db)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    Ok(Json(CeoOverviewResponse {
        database_health: db.to_owned(),
        backend_health: "healthy".to_owned(),
        ollama: registry_entry(&state, "tool", "Ollama").await?,
        openhands: registry_entry(&state, "tool", "OpenHands").await?,
        agent_zero: registry_entry(&state, "agent", "Agent Zero").await?,
        browser: registry_entry(&state, "tool", "Browser").await?,
        registry_counts: RegistryCounts {
            models,
            agents,
            tools,
        },
    }))
}

async fn ceo_refresh(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<CeoOverviewResponse>, (StatusCode, Json<ApiError>)> {
    let actor = auth::require_admin(&state, &headers).await?;
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    refresh_ceo(&state).await?;
    audit(
        &state,
        "ceo.refresh_checks",
        Some(&actor.email),
        "success",
        None,
    )
    .await?;
    ceo_overview(State(state), headers).await
}

async fn ceo_registry(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<CeoRegistryEntry>>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let rows=sqlx::query("SELECT id,kind,name,provider,status,last_checked_at,notes FROM ceo_registry ORDER BY kind,name").fetch_all(&state.db).await.map_err(|_|api_error(StatusCode::INTERNAL_SERVER_ERROR,"database unavailable"))?;
    Ok(Json(
        rows.into_iter()
            .map(|r| CeoRegistryEntry {
                id: r.get("id"),
                kind: r.get("kind"),
                name: r.get("name"),
                provider: r.get("provider"),
                status: r.get("status"),
                last_checked_at: r.get("last_checked_at"),
                notes: r.get("notes"),
            })
            .collect(),
    ))
}

async fn ceo_registry_upsert(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CeoRegistryRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ApiError>)> {
    let actor = auth::require_admin(&state, &headers).await?;
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    if !matches!(req.kind.as_str(), "model" | "agent" | "tool")
        || !matches!(
            req.status.as_str(),
            "connected" | "unavailable" | "not_configured"
        )
    {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "invalid registry kind or status",
        ));
    }
    let mut transaction = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    sqlx::query("INSERT INTO ceo_registry(id,kind,name,provider,status,last_checked_at,notes,created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(kind,name,provider) DO UPDATE SET status=excluded.status,last_checked_at=excluded.last_checked_at,notes=excluded.notes")
        .bind(Uuid::new_v4().to_string()).bind(&req.kind).bind(&req.name).bind(&req.provider).bind(&req.status).bind(now()).bind(req.notes.as_deref()).bind(now())
        .execute(&mut *transaction).await.map_err(|_|api_error(StatusCode::INTERNAL_SERVER_ERROR,"database unavailable"))?;
    audit::record(
        &mut transaction,
        "ceo.registry_upsert",
        Some(&actor.email),
        "success",
        Some(&format!("kind={} name={}", req.kind, req.name)),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    transaction
        .commit()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "registry update failed"))?;
    Ok((StatusCode::OK, Json(json!({"status":"updated"}))))
}

async fn tenants(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<TenantEntry>>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let rows=sqlx::query("SELECT id,name,type,owner_email,parent_id,status,created_at FROM tenants ORDER BY created_at DESC").fetch_all(&state.db).await.map_err(|_|api_error(StatusCode::INTERNAL_SERVER_ERROR,"database unavailable"))?;
    Ok(Json(
        rows.into_iter()
            .map(|r| TenantEntry {
                id: r.get("id"),
                name: r.get("name"),
                tenant_type: r.get("type"),
                owner_email: r.get("owner_email"),
                parent_id: r.get("parent_id"),
                status: r.get("status"),
                created_at: r.get("created_at"),
            })
            .collect(),
    ))
}

async fn create_tenant(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateTenantRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ApiError>)> {
    let actor = auth::require_admin(&state, &headers).await?;
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    if req.name.trim().is_empty()
        || !matches!(
            req.tenant_type.as_str(),
            "reseller" | "franchise" | "client"
        )
        || !req.owner_email.contains('@')
    {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "valid name, type and owner email required",
        ));
    }
    let id = Uuid::new_v4().to_string();
    let mut transaction = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    sqlx::query("INSERT INTO tenants(id,name,type,owner_email,status,created_at) VALUES (?, ?, ?, ?, 'active', ?)").bind(&id).bind(req.name.trim()).bind(&req.tenant_type).bind(req.owner_email.trim().to_lowercase()).bind(now()).execute(&mut *transaction).await.map_err(|_|api_error(StatusCode::CONFLICT,"tenant already exists"))?;
    audit::record(
        &mut transaction,
        "tenant.created",
        Some(&actor.email),
        "success",
        Some(&format!("tenant={} type={}", id, req.tenant_type)),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    transaction
        .commit()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "tenant creation failed"))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"id":id,"status":"active"})),
    ))
}

async fn users(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<UserEntry>>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let rows = sqlx::query(
        "SELECT id,email,role,tenant_id,status,created_at FROM users ORDER BY created_at DESC",
    )
    .fetch_all(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    Ok(Json(
        rows.into_iter()
            .map(|r| UserEntry {
                id: r.get("id"),
                email: r.get("email"),
                role: r.get("role"),
                tenant_id: r.get("tenant_id"),
                status: r.get("status"),
                created_at: r.get("created_at"),
            })
            .collect(),
    ))
}

async fn create_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateUserRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ApiError>)> {
    let actor = auth::require_admin(&state, &headers).await?;
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    if !req.email.contains('@')
        || req.password.len() < 12
        || !matches!(
            req.role.as_str(),
            "boss" | "reseller" | "franchise" | "franchise_manager" | "client"
        )
    {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "valid email, 12+ character password and permitted role required",
        ));
    }
    let existing_super_admin: i64 = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM super_admins WHERE lower(email)=lower(?)",
    )
    .bind(req.email.trim())
    .fetch_one(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    if existing_super_admin > 0 {
        return Err(api_error(
            StatusCode::CONFLICT,
            "email already belongs to a Super Admin; use a separate tenant login email",
        ));
    }
    let tenant_id = match req.role.as_str() {
        "boss" if req.tenant_id.is_some() => {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                "boss users cannot be assigned to a tenant",
            ))
        }
        "boss" => None,
        role => {
            let tenant_id = if let Some(id) = req.tenant_id.as_ref() {
                id.clone()
            } else {
                let matches: Vec<String> = sqlx::query_scalar(
                    "SELECT id FROM tenants WHERE lower(owner_email)=lower(?) AND type=? AND status='active' ORDER BY created_at DESC LIMIT 2",
                )
                .bind(req.email.trim())
                .bind(role)
                .fetch_all(&state.db)
                .await
                .map_err(|_|api_error(StatusCode::INTERNAL_SERVER_ERROR,"database unavailable"))?;
                match matches.as_slice() {
                    [id] => id.clone(),
                    [] => {
                        return Err(api_error(
                            StatusCode::BAD_REQUEST,
                            "tenant_id required for tenant roles",
                        ))
                    }
                    _ => {
                        return Err(api_error(
                            StatusCode::BAD_REQUEST,
                            "tenant_id required when multiple tenants match the owner email",
                        ))
                    }
                }
            };
            let tenant_type: Option<String> =
                sqlx::query_scalar("SELECT type FROM tenants WHERE id=? AND status='active'")
                    .bind(&tenant_id)
                    .fetch_optional(&state.db)
                    .await
                    .map_err(|_| {
                        api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable")
                    })?;
            let role_matches = tenant_type.as_deref() == Some(role)
                || (role == "franchise_manager" && tenant_type.as_deref() == Some("franchise"));
            if !role_matches {
                return Err(api_error(
                    StatusCode::BAD_REQUEST,
                    "user role must match an active tenant type",
                ));
            }
            Some(tenant_id)
        }
    };
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default()
        .hash_password(req.password.as_bytes(), &salt)
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "password hashing failed"))?
        .to_string();
    let id = Uuid::new_v4().to_string();
    let mut transaction = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    sqlx::query("INSERT INTO users(id,email,role,tenant_id,password_hash,status,created_at) VALUES (?, ?, ?, ?, ?, 'active', ?)").bind(&id).bind(req.email.trim().to_lowercase()).bind(&req.role).bind(&tenant_id).bind(hash).bind(now()).execute(&mut *transaction).await.map_err(|_|api_error(StatusCode::CONFLICT,"user already exists"))?;
    audit::record(
        &mut transaction,
        "user.created",
        Some(&actor.email),
        "success",
        Some(&format!("user={} role={}", id, req.role)),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    transaction
        .commit()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "user creation failed"))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"id":id,"status":"active"})),
    ))
}

async fn not_implemented() -> impl IntoResponse {
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({"status":"not implemented yet"})),
    )
}

fn cors_layer() -> CorsLayer {
    let origins = std::env::var("AYRA_CORS_ALLOWED_ORIGINS").unwrap_or_default();
    let mut allowed = Vec::new();
    for origin in origins
        .split(',')
        .map(str::trim)
        .filter(|origin| !origin.is_empty())
    {
        match origin.parse::<HeaderValue>() {
            Ok(value) => allowed.push(value),
            Err(_) => tracing::warn!("ignoring invalid AYRA_CORS_ALLOWED_ORIGINS entry"),
        }
    }
    CorsLayer::new()
        .allow_origin(AllowOrigin::list(allowed))
        .allow_methods([Method::GET, Method::POST, Method::DELETE, Method::OPTIONS])
        .allow_headers([
            header::ACCEPT,
            header::CONTENT_TYPE,
            header::ORIGIN,
            header::AUTHORIZATION,
            HeaderName::from_static("x-csrf-token"),
        ])
        .allow_credentials(true)
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/auth/status", get(setup_status))
        .route("/api/auth/csrf", get(auth::csrf_with_cookie))
        .route("/api/auth/setup", post(auth::setup))
        .route("/api/auth/login", post(auth::login))
        .route("/api/auth/logout", post(auth::logout))
        .route("/api/auth/me", get(auth::me))
        .route("/api/super-admin/overview", get(overview))
        .route("/api/super-admin/audit-logs", get(audit_logs))
        .route(
            "/api/boss/approvals",
            get(boss_approvals).post(create_approval),
        )
        .route("/api/boss/approvals/{id}/decision", post(approval_decision))
        .route("/api/super-admin/approvals", get(boss_approvals))
        .route("/api/ceo/overview", get(ceo_overview))
        .route("/api/ceo/refresh-checks", post(ceo_refresh))
        .route(
            "/api/ceo/registry",
            get(ceo_registry).post(ceo_registry_upsert),
        )
        .route("/api/super-admin/tenants", get(tenants).post(create_tenant))
        .route("/api/super-admin/users", get(users).post(create_user))
        .route("/api/ceo", get(not_implemented))
        .route("/api/development", get(not_implemented))
        .route("/api/marketplace", get(not_implemented))
        .route("/api/leads", get(not_implemented))
        .route("/api/support", get(not_implemented))
        .with_state(state.clone())
        .merge(crate::development::router(state.clone()))
        .merge(crate::ayra::router(state.clone()))
        .merge(crate::agent::router(state.clone()))
        .merge(crate::panel::router(state.clone()))
        .merge(crate::portals::router(state.clone()))
        .merge(crate::operations::router(state.clone()))
        .merge(crate::security::router(state.clone()))
        .merge(crate::influencers::router(state.clone()))
        .merge(crate::devices::router(state.clone()))
        .merge(crate::franchise::router(state))
        .layer(cors_layer())
        .layer(TraceLayer::new_for_http())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        http::{Method, Request},
    };
    use std::{collections::HashMap, sync::Arc};
    use tempfile::TempDir;
    use tokio::sync::Mutex;
    use tower::ServiceExt;

    async fn test_state(root: &TempDir) -> AppState {
        let db_path = root.path().join("test.db");
        let db = crate::db::connect(db_path.to_str().unwrap()).await.unwrap();
        crate::db::migrate(&db).await.unwrap();
        AppState {
            db,
            bootstrap_token: None,
            login_attempts: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    async fn seed_admin(state: &AppState) -> String {
        let id = Uuid::new_v4().to_string();
        sqlx::query("INSERT INTO super_admins(id,email,password_hash,role,created_at) VALUES (?, ?, ?, ?, ?)")
            .bind(&id).bind("owner@example.test").bind("test").bind("super_admin").bind(now())
            .execute(&state.db).await.unwrap();
        let session = Uuid::new_v4().to_string();
        sqlx::query("INSERT INTO sessions(id,admin_id,actor_kind,expires_at,created_at) VALUES (?, ?, ?, ?, ?)")
            .bind(&session).bind(&id).bind("super_admin").bind("2099-01-01T00:00:00Z").bind(now())
            .execute(&state.db).await.unwrap();
        session
    }

    #[tokio::test]
    async fn overview_uses_db_probe_counts_and_request_host() {
        let root = tempfile::tempdir().unwrap();
        let state = test_state(&root).await;
        let session = seed_admin(&state).await;
        sqlx::query("INSERT INTO boss_approvals(id,title,status,created_at) VALUES (?, ?, ?, ?)")
            .bind(Uuid::new_v4().to_string())
            .bind("Approval")
            .bind("pending")
            .bind(now())
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO audit_logs(id,action,actor_email,result,details,created_at) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(Uuid::new_v4().to_string()).bind("test.action").bind("owner@example.test").bind("success").bind("test").bind(now())
            .execute(&state.db).await.unwrap();
        let request = Request::builder()
            .method(Method::GET)
            .uri("/api/super-admin/overview")
            .header("host", "admin.example.test")
            .header("x-forwarded-proto", "https")
            .header("cookie", format!("ayra_session={session}"))
            .body(Body::empty())
            .unwrap();
        let response = router(state).oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 1_048_576).await.unwrap())
                .unwrap();
        assert_eq!(body["system_health"], "healthy");
        assert_eq!(body["database_health"], "healthy");
        assert_eq!(body["domain"], "admin.example.test");
        assert_eq!(body["https"], true);
        assert_eq!(body["super_admin_count"], 1);
        assert_eq!(body["pending_approvals"], 1);
        assert_eq!(body["audit_log_count"], 1);
    }
}
