use crate::{auth, state::AppState};
use axum::{extract::{Path, State}, http::{HeaderMap, StatusCode}, response::IntoResponse, routing::{get, post}, Json, Router};
use ayraai_shared::{ApiError, ApprovalEntry, AuditLogEntry, DecisionRequest, HealthResponse, OverviewResponse, SetupStatus};
use chrono::Utc;
use serde_json::json;
use sqlx::Row;
use tower_http::trace::TraceLayer;
use uuid::Uuid;

fn api_error(status: StatusCode, message: &str) -> (StatusCode, Json<ApiError>) {
    (status, Json(ApiError { error: message.to_owned() }))
}

async fn health(State(state): State<AppState>) -> impl IntoResponse {
    let db = match sqlx::query_scalar::<_, i64>("SELECT 1").fetch_one(&state.db).await { Ok(_) => "healthy", Err(_) => "unavailable" };
    let status = if db == "healthy" { "healthy" } else { "degraded" };
    (if db == "healthy" { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE }, Json(HealthResponse { status: status.to_owned(), db: db.to_owned(), version: env!("CARGO_PKG_VERSION").to_owned(), time: Utc::now().to_rfc3339() }))
}

async fn setup_status(State(state): State<AppState>) -> Result<Json<SetupStatus>, (StatusCode, Json<ApiError>)> {
    let count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM super_admins").fetch_one(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    Ok(Json(SetupStatus { setup_required: count == 0 }))
}

async fn overview(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<OverviewResponse>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let super_admin_count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM super_admins").fetch_one(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let pending_approvals = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM boss_approvals WHERE status='pending'").fetch_one(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let audit_log_count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM audit_logs").fetch_one(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    Ok(Json(OverviewResponse { system_health: "healthy".to_owned(), database_health: "healthy".to_owned(), domain: "ayraai.tech".to_owned(), https: true, super_admin_count, pending_approvals, audit_log_count }))
}

async fn audit_logs(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Vec<AuditLogEntry>>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let rows = sqlx::query("SELECT id,action,actor_email,result,created_at FROM audit_logs ORDER BY created_at DESC LIMIT 100").fetch_all(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    Ok(Json(rows.into_iter().map(|r| AuditLogEntry { id: r.get("id"), action: r.get("action"), actor_email: r.get("actor_email"), result: r.get("result"), created_at: r.get("created_at") }).collect()))
}

async fn approvals(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Vec<ApprovalEntry>>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let rows = sqlx::query("SELECT id,title,status,created_at FROM boss_approvals ORDER BY created_at DESC LIMIT 100").fetch_all(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    Ok(Json(rows.into_iter().map(|r| ApprovalEntry { id: r.get("id"), title: r.get("title"), status: r.get("status"), created_at: r.get("created_at") }).collect()))
}

async fn approval_decision(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>, Json(req): Json<DecisionRequest>) -> Result<impl IntoResponse, (StatusCode, Json<ApiError>)> {
    let admin = auth::require_admin(&state, &headers).await?;
    if !auth::validate_csrf(&headers) { return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token")); }
    if !matches!(req.decision.as_str(), "approved" | "rejected") { return Err(api_error(StatusCode::BAD_REQUEST, "decision must be approved or rejected")); }
    let result = sqlx::query("UPDATE boss_approvals SET status=?, decided_by=?, decided_at=? WHERE id=? AND status='pending'").bind(&req.decision).bind(&admin.email).bind(Utc::now().to_rfc3339()).bind(&id).execute(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    if result.rows_affected() == 0 { return Err(api_error(StatusCode::NOT_FOUND, "pending approval not found")); }
    let _ = sqlx::query("INSERT INTO audit_logs(id,action,actor_email,result,details,created_at) VALUES (?, ?, ?, ?, ?, ?)").bind(Uuid::new_v4().to_string()).bind("approval.decision").bind(&admin.email).bind("success").bind(format!("approval={} decision={}", id, req.decision)).bind(Utc::now().to_rfc3339()).execute(&state.db).await;
    Ok((StatusCode::OK, Json(json!({"status": "updated"}))))
}

async fn not_implemented() -> impl IntoResponse {
    (StatusCode::NOT_IMPLEMENTED, Json(json!({"status":"not implemented yet"})))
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
        .route("/api/super-admin/approvals", get(approvals))
        .route("/api/super-admin/approvals/{id}/decision", post(approval_decision))
        .route("/api/ceo", get(not_implemented))
        .route("/api/development", get(not_implemented))
        .route("/api/factory", get(not_implemented))
        .route("/api/marketplace", get(not_implemented))
        .route("/api/leads", get(not_implemented))
        .route("/api/support", get(not_implemented))
        .with_state(state)
        .layer(TraceLayer::new_for_http())
}