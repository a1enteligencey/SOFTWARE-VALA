use crate::{audit, auth, state::AppState};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{delete, get},
    Json, Router,
};
use ayraai_shared::{
    ApiError, AuthUser, CreateInfluencerLeadRequest, CreateInfluencerRequest, InfluencerEntry,
    InfluencerLeadEntry,
};
use chrono::Utc;
use serde::Deserialize;
use sqlx::Row;
use uuid::Uuid;

fn api_error(status: StatusCode, message: &str) -> (StatusCode, Json<ApiError>) {
    (status, Json(ApiError { error: message.to_owned() }))
}

#[derive(Clone)]
struct AccessScope {
    actor: AuthUser,
    tenant_id: Option<String>,
}

async fn scope(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<AccessScope, (StatusCode, Json<ApiError>)> {
    let actor = auth::require_roles(state, headers, &["super_admin", "reseller", "franchise"]).await?;
    let tenant_id = if actor.role == "super_admin" {
        None
    } else {
        Some(sqlx::query_scalar::<_, String>(
            "SELECT t.id FROM users u JOIN tenants t ON t.id=u.tenant_id \
             WHERE u.id=? AND u.status='active' AND t.status='active' AND t.type=u.role",
        )
        .bind(&actor.id)
        .fetch_optional(&state.db)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "tenant membership unavailable"))?
        .ok_or_else(|| api_error(StatusCode::FORBIDDEN, "active tenant membership required"))?)
    };
    Ok(AccessScope { actor, tenant_id })
}

fn validate_write(headers: &HeaderMap) -> Result<(), (StatusCode, Json<ApiError>)> {
    if !auth::validate_csrf(headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    Ok(())
}

fn clean(value: &str, maximum: usize) -> Option<String> {
    let value = value.trim();
    (!value.is_empty() && value.len() <= maximum && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

fn influencer_from_row(row: sqlx::sqlite::SqliteRow) -> InfluencerEntry {
    InfluencerEntry {
        id: row.get("id"),
        tenant_id: row.get("tenant_id"),
        name: row.get("name"),
        platform: row.get("platform"),
        handle: row.get("handle"),
        status: row.get("status"),
        created_at: row.get("created_at"),
    }
}

fn lead_from_row(row: sqlx::sqlite::SqliteRow) -> InfluencerLeadEntry {
    InfluencerLeadEntry {
        id: row.get("id"),
        influencer_id: row.get("influencer_id"),
        tenant_id: row.get("tenant_id"),
        source_note: row.get("source_note"),
        status: row.get("status"),
        created_at: row.get("created_at"),
    }
}

async fn list(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<InfluencerEntry>>, (StatusCode, Json<ApiError>)> {
    let access = scope(&state, &headers).await?;
    let rows = if let Some(tenant_id) = access.tenant_id {
        sqlx::query("SELECT id,tenant_id,name,platform,handle,status,created_at FROM influencers WHERE tenant_id=? ORDER BY created_at DESC LIMIT 200")
            .bind(tenant_id).fetch_all(&state.db).await
    } else {
        sqlx::query("SELECT id,tenant_id,name,platform,handle,status,created_at FROM influencers ORDER BY created_at DESC LIMIT 200")
            .fetch_all(&state.db).await
    }
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "influencer list unavailable"))?;
    Ok(Json(rows.into_iter().map(influencer_from_row).collect()))
}

async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<CreateInfluencerRequest>,
) -> Result<(StatusCode, Json<InfluencerEntry>), (StatusCode, Json<ApiError>)> {
    validate_write(&headers)?;
    let access = scope(&state, &headers).await?;
    let name = clean(&request.name, 120).ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "name must be 1-120 characters"))?;
    let platform = clean(&request.platform, 32).ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "platform must be 1-32 characters"))?;
    let handle = clean(&request.handle, 120).ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "handle must be 1-120 characters"))?;
    let id = Uuid::new_v4().to_string();
    let created_at = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO influencers(id,tenant_id,name,platform,handle,status,created_at) VALUES(?,?,?,?,?,'active',?)")
        .bind(&id).bind(&access.tenant_id).bind(&name).bind(&platform).bind(&handle).bind(&created_at)
        .execute(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "influencer creation failed"))?;
    audit::record_best_effort(&state.db, "influencer.created", Some(&access.actor.email), "success", Some(&format!("influencer_id={id} platform={platform}"))).await;
    Ok((StatusCode::CREATED, Json(InfluencerEntry {
        id,
        tenant_id: access.tenant_id,
        name,
        platform,
        handle,
        status: "active".to_owned(),
        created_at,
    })))
}

async fn delete_one(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, (StatusCode, Json<ApiError>)> {
    validate_write(&headers)?;
    let access = scope(&state, &headers).await?;
    let result = if let Some(tenant_id) = access.tenant_id.as_deref() {
        sqlx::query("DELETE FROM influencers WHERE id=? AND tenant_id=?").bind(&id).bind(tenant_id).execute(&state.db).await
    } else {
        sqlx::query("DELETE FROM influencers WHERE id=?").bind(&id).execute(&state.db).await
    }
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "influencer deletion failed"))?;
    if result.rows_affected() == 0 {
        return Err(api_error(StatusCode::NOT_FOUND, "influencer not found"));
    }
    audit::record_best_effort(&state.db, "influencer.deleted", Some(&access.actor.email), "success", Some(&format!("influencer_id={id}"))).await;
    Ok(StatusCode::OK)
}

#[derive(Debug, Deserialize)]
struct LeadQuery {
    influencer_id: Option<String>,
}

async fn list_leads(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<LeadQuery>,
) -> Result<Json<Vec<InfluencerLeadEntry>>, (StatusCode, Json<ApiError>)> {
    let access = scope(&state, &headers).await?;
    let rows = match (access.tenant_id, query.influencer_id) {
        (Some(tenant_id), Some(influencer_id)) => sqlx::query("SELECT id,influencer_id,tenant_id,source_note,status,created_at FROM influencer_leads WHERE tenant_id=? AND influencer_id=? ORDER BY created_at DESC LIMIT 200")
            .bind(tenant_id).bind(influencer_id).fetch_all(&state.db).await,
        (Some(tenant_id), None) => sqlx::query("SELECT id,influencer_id,tenant_id,source_note,status,created_at FROM influencer_leads WHERE tenant_id=? ORDER BY created_at DESC LIMIT 200")
            .bind(tenant_id).fetch_all(&state.db).await,
        (None, Some(influencer_id)) => sqlx::query("SELECT id,influencer_id,tenant_id,source_note,status,created_at FROM influencer_leads WHERE influencer_id=? ORDER BY created_at DESC LIMIT 200")
            .bind(influencer_id).fetch_all(&state.db).await,
        (None, None) => sqlx::query("SELECT id,influencer_id,tenant_id,source_note,status,created_at FROM influencer_leads ORDER BY created_at DESC LIMIT 200")
            .fetch_all(&state.db).await,
    }
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "influencer leads unavailable"))?;
    Ok(Json(rows.into_iter().map(lead_from_row).collect()))
}

async fn create_lead(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<CreateInfluencerLeadRequest>,
) -> Result<(StatusCode, Json<InfluencerLeadEntry>), (StatusCode, Json<ApiError>)> {
    validate_write(&headers)?;
    let access = scope(&state, &headers).await?;
    let source_note = clean(&request.source_note, 5000).ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "source_note must be 1-5000 characters"))?;
    let influencer_tenant = sqlx::query_scalar::<_, Option<String>>("SELECT tenant_id FROM influencers WHERE id=?")
        .bind(&request.influencer_id).fetch_optional(&state.db).await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "influencer lookup failed"))?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "influencer not found"))?;
    if access.tenant_id.as_ref().is_some_and(|tenant_id| influencer_tenant.as_ref()!=Some(tenant_id)) {
        return Err(api_error(StatusCode::NOT_FOUND, "influencer not found"));
    }
    let id = Uuid::new_v4().to_string();
    let created_at = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO influencer_leads(id,influencer_id,tenant_id,source_note,status,created_at) VALUES(?,?,?,?,'new',?)")
        .bind(&id).bind(&request.influencer_id).bind(&influencer_tenant).bind(&source_note).bind(&created_at)
        .execute(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "lead note creation failed"))?;
    audit::record_best_effort(&state.db, "influencer.lead_recorded", Some(&access.actor.email), "success", Some(&format!("lead_id={id} influencer_id={}", request.influencer_id))).await;
    Ok((StatusCode::CREATED, Json(InfluencerLeadEntry {
        id,
        influencer_id: request.influencer_id,
        tenant_id: influencer_tenant,
        source_note,
        status: "new".to_owned(),
        created_at,
    })))
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/development/influencers", get(list).post(create))
        .route("/api/development/influencers/{id}", delete(delete_one))
        .route("/api/development/influencers/leads", get(list_leads).post(create_lead))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db, state::LoginWindow};
    use axum::{body::{to_bytes, Body}, http::{Method, Request}};
    use std::{collections::HashMap, sync::Arc};
    use tempfile::TempDir;
    use tokio::sync::Mutex;
    use tower::ServiceExt;

    async fn test_state(root: &TempDir) -> AppState {
        let db = db::connect(root.path().join("influencers.db").to_str().unwrap()).await.unwrap();
        db::migrate(&db).await.unwrap();
        AppState { db, bootstrap_token: None, login_attempts: Arc::new(Mutex::new(HashMap::<String, LoginWindow>::new())) }
    }

    fn request(method: Method, path: &str, session: &str, body: &str) -> Request<Body> {
        Request::builder().method(method).uri(path).header("content-type","application/json")
            .header("cookie",format!("ayra_session={session}; ayra_csrf=test-token"))
            .header("x-csrf-token","test-token").body(Body::from(body.to_owned())).unwrap()
    }

    async fn seed_admin(state: &AppState) -> String {
        let now=Utc::now().to_rfc3339();
        sqlx::query("INSERT INTO super_admins(id,email,password_hash,role,created_at) VALUES('admin','admin@example.test','unused','super_admin',?)").bind(&now).execute(&state.db).await.unwrap();
        let session="admin-session".to_owned();
        sqlx::query("INSERT INTO sessions(id,admin_id,actor_kind,expires_at,created_at) VALUES(?,'admin','super_admin','2099-01-01T00:00:00Z',?)").bind(&session).bind(now).execute(&state.db).await.unwrap();
        session
    }

    #[tokio::test]
    async fn super_admin_can_create_lead_and_delete_influencer_with_audit() {
        let root=TempDir::new().unwrap();
        let state=test_state(&root).await;
        let session=seed_admin(&state).await;
        let app=router(state.clone());
        let response=app.clone().oneshot(request(Method::POST,"/api/development/influencers",&session,r#"{"name":"Demo Creator","platform":"youtube","handle":"@demo"}"#)).await.unwrap();
        assert_eq!(response.status(),StatusCode::CREATED);
        let created: InfluencerEntry=serde_json::from_slice(&to_bytes(response.into_body(),usize::MAX).await.unwrap()).unwrap();
        assert_eq!(created.tenant_id,None);
        let lead_body=format!(r#"{{"influencer_id":"{}","source_note":"Referral from demo campaign"}}"#,created.id);
        let response=app.clone().oneshot(request(Method::POST,"/api/development/influencers/leads",&session,&lead_body)).await.unwrap();
        assert_eq!(response.status(),StatusCode::CREATED);
        let lead: InfluencerLeadEntry=serde_json::from_slice(&to_bytes(response.into_body(),usize::MAX).await.unwrap()).unwrap();
        assert_eq!(lead.influencer_id,created.id);
        let response=app.clone().oneshot(request(Method::GET,&format!("/api/development/influencers/leads?influencer_id={}",created.id),&session,"")).await.unwrap();
        assert_eq!(response.status(),StatusCode::OK);
        let leads: Vec<InfluencerLeadEntry>=serde_json::from_slice(&to_bytes(response.into_body(),usize::MAX).await.unwrap()).unwrap();
        assert_eq!(leads.len(),1);
        let response=app.clone().oneshot(request(Method::DELETE,&format!("/api/development/influencers/{}",created.id),&session,"{}")).await.unwrap();
        assert_eq!(response.status(),StatusCode::OK);
        let remaining: i64=sqlx::query_scalar("SELECT COUNT(*) FROM influencer_leads WHERE influencer_id=?").bind(&created.id).fetch_one(&state.db).await.unwrap();
        assert_eq!(remaining,0);
        let audit_count: i64=sqlx::query_scalar("SELECT COUNT(*) FROM audit_logs WHERE action IN ('influencer.created','influencer.lead_recorded','influencer.deleted')").fetch_one(&state.db).await.unwrap();
        assert_eq!(audit_count,3);
    }

    #[tokio::test]
    async fn tenant_users_cannot_access_another_tenants_influencer() {
        let root=TempDir::new().unwrap();
        let state=test_state(&root).await;
        let now=Utc::now().to_rfc3339();
        for (tenant,user,email,session) in [("t1","u1","one@example.test","s1"),("t2","u2","two@example.test","s2")] {
            sqlx::query("INSERT INTO tenants(id,name,type,owner_email,status,created_at) VALUES(?,'Reseller','reseller',?,'active',?)").bind(tenant).bind(email).bind(&now).execute(&state.db).await.unwrap();
            sqlx::query("INSERT INTO users(id,email,role,tenant_id,password_hash,status,created_at) VALUES(?,?, 'reseller',?,'unused','active',?)").bind(user).bind(email).bind(tenant).bind(&now).execute(&state.db).await.unwrap();
            sqlx::query("INSERT INTO sessions(id,admin_id,actor_kind,expires_at,created_at) VALUES(?,?,'user','2099-01-01T00:00:00Z',?)").bind(session).bind(user).bind(&now).execute(&state.db).await.unwrap();
        }
        sqlx::query("INSERT INTO influencers(id,tenant_id,name,platform,handle,status,created_at) VALUES('secret-influencer','t1','Scoped','youtube','@scoped','active',?)").bind(&now).execute(&state.db).await.unwrap();
        let response=router(state).oneshot(request(Method::GET,"/api/development/influencers","s2","")).await.unwrap();
        assert_eq!(response.status(),StatusCode::OK);
        let influencers: Vec<InfluencerEntry>=serde_json::from_slice(&to_bytes(response.into_body(),usize::MAX).await.unwrap()).unwrap();
        assert!(influencers.is_empty());
    }
}
