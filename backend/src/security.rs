use crate::{auth, state::AppState};
use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::get,
    Json, Router,
};
use ayraai_shared::{
    ApiError, FailedLoginPage, HttpsCertificateStatus, SecurityAuditEvent, SecurityAuditPage,
    SecurityStatusResponse,
};
use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use serde::Deserialize;
use sqlx::Row;
use std::{path::Path, process::Stdio, time::Duration as StdDuration};
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

const AUDIT_FILTER: &str = "(action IN ('auth.login','auth.logout') OR action LIKE 'key.%' OR action LIKE 'boss.approval%' OR action LIKE 'tenant.%' OR action LIKE 'user.%' OR action LIKE 'super_admin.%')";

fn api_error(status: StatusCode, message: &str) -> (StatusCode, Json<ApiError>) {
    (status, Json(ApiError { error: message.to_owned() }))
}

#[derive(Debug, Deserialize)]
struct PageQuery {
    limit: Option<i64>,
    offset: Option<i64>,
}

fn page(query: &PageQuery) -> (i64, i64) {
    (query.limit.unwrap_or(50).clamp(1, 100), query.offset.unwrap_or(0).max(0))
}

fn valid_hostname(host: &str) -> bool {
    host.contains('.')
        && !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.as_bytes()[0].is_ascii_alphanumeric()
                && label.as_bytes()[label.len() - 1].is_ascii_alphanumeric()
                && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

fn certificate_pem(output: &[u8]) -> Option<&[u8]> {
    let text = std::str::from_utf8(output).ok()?;
    let start = text.find("-----BEGIN CERTIFICATE-----")?;
    let end = text[start..].find("-----END CERTIFICATE-----")? + start
        + "-----END CERTIFICATE-----".len();
    Some(&output[start..end])
}

fn parse_certificate_expiry(output: &str) -> Option<DateTime<Utc>> {
    let value = output.trim().strip_prefix("notAfter=")?;
    NaiveDateTime::parse_from_str(value, "%b %e %H:%M:%S %Y GMT")
        .ok()
        .map(|date| date.and_utc())
}

async fn certificate_status(domain: String) -> HttpsCertificateStatus {
    let unavailable = |note: String| HttpsCertificateStatus {
        domain: domain.clone(),
        status: "unavailable".to_owned(),
        expires_at: None,
        days_remaining: None,
        note,
    };
    if !valid_hostname(&domain) {
        return unavailable("Configured public domain is invalid.".to_owned());
    }

    let connect = format!("{domain}:443");
    let client = match Command::new("openssl")
        .args(["s_client", "-connect", &connect, "-servername", &domain])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return unavailable("OpenSSL is unavailable.".to_owned()),
    };
    let client_output = match timeout(StdDuration::from_secs(8), client.wait_with_output()).await {
        Ok(Ok(output)) => output.stdout,
        _ => return unavailable("TLS certificate probe timed out or failed.".to_owned()),
    };
    let Some(certificate) = certificate_pem(&client_output) else {
        return unavailable("TLS endpoint did not provide a certificate.".to_owned());
    };

    let mut x509 = match Command::new("openssl")
        .args(["x509", "-noout", "-enddate"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return unavailable("OpenSSL certificate parser is unavailable.".to_owned()),
    };
    if let Some(mut stdin) = x509.stdin.take() {
        if stdin.write_all(certificate).await.is_err() {
            return unavailable("TLS certificate could not be parsed.".to_owned());
        }
    }
    let parsed = match timeout(StdDuration::from_secs(3), x509.wait_with_output()).await {
        Ok(Ok(output)) if output.status.success() => String::from_utf8_lossy(&output.stdout).into_owned(),
        _ => return unavailable("TLS certificate expiry could not be read.".to_owned()),
    };
    let Some(expires_at) = parse_certificate_expiry(&parsed) else {
        return unavailable("TLS certificate expiry was not in a recognized format.".to_owned());
    };
    let days_remaining = (expires_at - Utc::now()).num_days();
    let status = if days_remaining < 0 {
        "expired"
    } else if days_remaining <= 30 {
        "expiring_soon"
    } else {
        "valid"
    };
    HttpsCertificateStatus {
        domain,
        status: status.to_owned(),
        expires_at: Some(expires_at.to_rfc3339()),
        days_remaining: Some(days_remaining),
        note: "Expiry probe only; certificate trust-chain checks are not reported here.".to_owned(),
    }
}

fn binary_status(name: &str) -> String {
    let available = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .any(|directory| Path::new(&directory).join(name).is_file());
    if available { "available" } else { "unavailable" }.to_owned()
}

async fn failed_login_count(state: &AppState) -> Result<i64, sqlx::Error> {
    let since = (Utc::now() - Duration::hours(24)).to_rfc3339();
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_logs \
         WHERE action='auth.login' AND result='denied' AND julianday(created_at)>=julianday(?)",
    )
    .bind(since)
    .fetch_one(&state.db)
    .await
}

async fn status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<SecurityStatusResponse>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let database_health = sqlx::query_scalar::<_, String>("PRAGMA integrity_check")
        .fetch_one(&state.db)
        .await
        .map(|result| if result == "ok" { "healthy" } else { "degraded" })
        .unwrap_or("unavailable")
        .to_owned();
    let failed_logins_24h = failed_login_count(&state)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "security status unavailable"))?;
    let domain = std::env::var("AYRAAI_PUBLIC_DOMAIN").unwrap_or_else(|_| "ayraai.tech".to_owned());
    let https = certificate_status(domain).await;
    Ok(Json(SecurityStatusResponse {
        https,
        backend_health: "healthy".to_owned(),
        database_health,
        failed_logins_24h,
        vault_configured: std::env::var("AYRA_VAULT_SECRET").is_ok_and(|value| !value.trim().is_empty()),
        waf_status: if std::env::var_os("AYRAAI_WAF_URL").is_some() { "configured_unverified" } else { "not_configured" }.to_owned(),
        ids_status: if std::env::var_os("AYRAAI_IDS_URL").is_some() { "configured_unverified" } else { "not_configured" }.to_owned(),
        semgrep_status: binary_status("semgrep"),
        trivy_status: binary_status("trivy"),
    }))
}

fn event_from_row(row: sqlx::sqlite::SqliteRow) -> SecurityAuditEvent {
    SecurityAuditEvent {
        id: row.get("id"),
        action: row.get("action"),
        actor_email: row.get("actor_email"),
        result: row.get("result"),
        details: row.get("details"),
        created_at: row.get("created_at"),
    }
}

async fn audit_summary(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<PageQuery>,
) -> Result<Json<SecurityAuditPage>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let (limit, offset) = page(&query);
    let total = sqlx::query_scalar::<_, i64>(&format!("SELECT COUNT(*) FROM audit_logs WHERE {AUDIT_FILTER}"))
        .fetch_one(&state.db)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "security audit summary unavailable"))?;
    let rows = sqlx::query(&format!(
        "SELECT id,action,actor_email,result,details,created_at FROM audit_logs \
         WHERE {AUDIT_FILTER} ORDER BY created_at DESC LIMIT ? OFFSET ?"
    ))
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "security audit summary unavailable"))?;
    Ok(Json(SecurityAuditPage { events: rows.into_iter().map(event_from_row).collect(), total, limit, offset }))
}

async fn failed_logins(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<PageQuery>,
) -> Result<Json<FailedLoginPage>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let (limit, offset) = page(&query);
    let since = (Utc::now() - Duration::hours(24)).to_rfc3339();
    let total = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM audit_logs WHERE action='auth.login' AND result='denied' AND julianday(created_at)>=julianday(?)",
    )
    .bind(&since)
    .fetch_one(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "failed login summary unavailable"))?;
    let rows = sqlx::query(
        "SELECT id,action,actor_email,result,details,created_at FROM audit_logs \
         WHERE action='auth.login' AND result='denied' AND julianday(created_at)>=julianday(?) \
         ORDER BY created_at DESC LIMIT ? OFFSET ?",
    )
    .bind(since)
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "failed login summary unavailable"))?;
    Ok(Json(FailedLoginPage { events: rows.into_iter().map(event_from_row).collect(), total, limit, offset }))
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/development/security/status", get(status))
        .route("/api/development/security/audit-summary", get(audit_summary))
        .route("/api/development/security/failed-logins", get(failed_logins))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db, state::LoginWindow};
    use axum::{body::{to_bytes, Body}, http::Request};
    use std::{collections::HashMap, sync::Arc};
    use tempfile::TempDir;
    use tokio::sync::Mutex;
    use tower::ServiceExt;

    async fn test_state(root: &TempDir) -> (AppState, String) {
        let db = db::connect(root.path().join("security.db").to_str().unwrap()).await.unwrap();
        db::migrate(&db).await.unwrap();
        let timestamp = Utc::now().to_rfc3339();
        let session = "security-test-session".to_owned();
        sqlx::query("INSERT INTO super_admins(id,email,password_hash,role,created_at) VALUES('admin','admin@example.test','unused','super_admin',?)")
            .bind(&timestamp).execute(&db).await.unwrap();
        sqlx::query("INSERT INTO sessions(id,admin_id,actor_kind,expires_at,created_at) VALUES(?,'admin','super_admin','2099-01-01T00:00:00Z',?)")
            .bind(&session).bind(&timestamp).execute(&db).await.unwrap();
        (AppState { db, bootstrap_token: None, login_attempts: Arc::new(Mutex::new(HashMap::<String, LoginWindow>::new())) }, session)
    }

    fn get_request(path: &str, session: &str) -> Request<Body> {
        Request::builder().uri(path).header("cookie", format!("ayra_session={session}")).body(Body::empty()).unwrap()
    }

    #[test]
    fn parses_openssl_expiry_and_rejects_bad_hosts() {
        assert_eq!(
            parse_certificate_expiry("notAfter=Jun 18 04:32:10 2027 GMT\n").unwrap().to_rfc3339(),
            "2027-06-18T04:32:10+00:00",
        );
        assert!(valid_hostname("ayraai.tech"));
        assert!(!valid_hostname("localhost"));
        assert!(!valid_hostname("bad host"));
    }

    #[tokio::test]
    async fn security_audit_and_failed_login_pages_are_admin_scoped_and_paginated() {
        let root = TempDir::new().unwrap();
        let (state, session) = test_state(&root).await;
        let timestamp = Utc::now().to_rfc3339();
        sqlx::query("INSERT INTO audit_logs(id,action,actor_email,result,details,created_at) VALUES('a1','auth.login','intruder@example.test','denied','bad credentials',?),('a2','key.created','admin@example.test','success','key=id',?),('a3','page.view','admin@example.test','success',NULL,?)")
            .bind(&timestamp).bind(&timestamp).bind(&timestamp).execute(&state.db).await.unwrap();
        let app = router(state.clone());
        let response = app.clone().oneshot(get_request("/api/development/security/audit-summary?limit=1&offset=0", &session)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(body["total"], 2);
        assert_eq!(body["events"].as_array().unwrap().len(), 1);
        let response = app.oneshot(get_request("/api/development/security/failed-logins?limit=5&offset=0", &session)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(body["total"], 1);
        assert_eq!(body["events"][0]["action"], "auth.login");
        assert_eq!(body["events"][0]["result"], "denied");
    }
}
