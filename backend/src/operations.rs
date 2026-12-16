use crate::{auth, state::AppState};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::get,
    Json, Router,
};
use ayraai_shared::{
    ApiError, BrowserRuntimeStatus, DeployReadStatus, FactoryOverviewResponse, GitReadStatus,
    TenantTaskEntry,
};
use sqlx::Row;
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{process::Command, time::timeout};

fn api_error(status: StatusCode, message: &str) -> (StatusCode, Json<ApiError>) {
    (status, Json(ApiError { error: message.to_owned() }))
}

fn parse_git_status(output: &str) -> (Option<String>, Vec<String>) {
    let mut lines = output.lines();
    let branch = lines.next().map(|line| line.trim_start_matches("## ").to_owned());
    let changed_files = lines.map(str::to_owned).collect();
    (branch, changed_files)
}

fn parse_service_status(output: &str) -> (String, String, String) {
    let properties: std::collections::HashMap<_, _> = output
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key, value))
        .collect();
    (
        properties.get("ActiveState").copied().unwrap_or("unknown").to_owned(),
        properties.get("SubState").copied().unwrap_or("unknown").to_owned(),
        properties.get("ExecMainStartTimestamp").copied().unwrap_or("unknown").to_owned(),
    )
}

async fn factory_overview(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<FactoryOverviewResponse>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let counts = sqlx::query(
        "SELECT \
            SUM(CASE WHEN status='queued' THEN 1 ELSE 0 END) AS queued, \
            SUM(CASE WHEN status='running' THEN 1 ELSE 0 END) AS running, \
            SUM(CASE WHEN status='completed' THEN 1 ELSE 0 END) AS completed, \
            SUM(CASE WHEN status='failed' THEN 1 ELSE 0 END) AS failed \
         FROM tasks",
    )
    .fetch_one(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "factory queue unavailable"))?;
    let recent_tasks = sqlx::query(
        "SELECT t.id,t.project_id,p.name AS project_name,t.title,t.status,t.note,t.scheduled_for, \
             t.started_at,t.completed_at,t.retries,t.created_at \
         FROM tasks t JOIN projects p ON p.id=t.project_id \
         ORDER BY t.created_at DESC LIMIT 50",
    )
    .fetch_all(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "factory queue unavailable"))?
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
    Ok(Json(FactoryOverviewResponse {
        queued: counts.get::<Option<i64>, _>("queued").unwrap_or(0),
        running: counts.get::<Option<i64>, _>("running").unwrap_or(0),
        completed: counts.get::<Option<i64>, _>("completed").unwrap_or(0),
        failed: counts.get::<Option<i64>, _>("failed").unwrap_or(0),
        recent_tasks,
    }))
}

async fn browser_status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<BrowserRuntimeStatus>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let configured = std::env::var("AYRAAI_BROWSER_URL")
        .ok()
        .is_some_and(|url| !url.trim().is_empty());
    Ok(Json(BrowserRuntimeStatus {
        configured,
        active_sessions: None,
        note: if configured {
            "Browser runtime endpoint is configured; connectivity and sessions have not been checked.".to_owned()
        } else {
            "No browser runtime endpoint is configured; browser operations remain disabled.".to_owned()
        },
    }))
}

async fn run_command(
    program: &str,
    args: &[&str],
    current_dir: Option<&PathBuf>,
) -> Result<String, String> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).kill_on_drop(true);
    if let Some(directory) = current_dir {
        command.current_dir(directory);
    }
    let output = timeout(Duration::from_secs(3), command.output())
        .await
        .map_err(|_| format!("{program} timed out"))?
        .map_err(|error| format!("{program} unavailable: {error}"))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().chars().take(240).collect::<String>();
        return Err(if detail.is_empty() {
            format!("{program} exited with {}", output.status)
        } else {
            format!("{program} failed: {detail}")
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

async fn git_status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<GitReadStatus>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let directory = std::env::var_os("AYRAAI_REPOSITORY_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/opt/softwarevala/repository"));
    let directory = match tokio::fs::canonicalize(directory).await {
        Ok(directory) => directory,
        Err(error) => return Ok(Json(GitReadStatus {
            available: false,
            branch: None,
            head: None,
            changed_files: Vec::new(),
            recent_commits: Vec::new(),
            note: format!("repository path unavailable: {error}"),
        })),
    };
    let safe_directory = format!("safe.directory={}", directory.display());
    let status = match run_command("git", &["-c", &safe_directory, "status", "--short", "--branch"], Some(&directory)).await {
        Ok(status) => status,
        Err(note) => return Ok(Json(GitReadStatus {
            available: false,
            branch: None,
            head: None,
            changed_files: Vec::new(),
            recent_commits: Vec::new(),
            note,
        })),
    };
    let (branch, changed_files) = parse_git_status(&status);
    let head = run_command("git", &["-c", &safe_directory, "rev-parse", "--short", "HEAD"], Some(&directory))
        .await.map_err(|error| api_error(StatusCode::SERVICE_UNAVAILABLE, &error))?
        .trim().to_owned();
    let recent_commits = run_command("git", &["-c", &safe_directory, "log", "-10", "--format=%h %s"], Some(&directory))
        .await.map_err(|error| api_error(StatusCode::SERVICE_UNAVAILABLE, &error))?
        .lines().map(str::to_owned).collect();
    Ok(Json(GitReadStatus {
        available: true,
        branch,
        head: Some(head),
        changed_files,
        recent_commits,
        note: "Read-only repository status; no Git write actions are enabled.".to_owned(),
    }))
}

async fn deploy_status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<DeployReadStatus>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let status = run_command(
        "systemctl",
        &["show", "ayraai-backend", "--property=ActiveState,SubState,ExecMainStartTimestamp"],
        None,
    ).await;
    let (service_state, sub_state, started_at, mut note) = match status {
        Ok(output) => {
            let (service_state, sub_state, started_at) = parse_service_status(&output);
            (service_state, sub_state, started_at, "Read-only systemd status; deploy actions are disabled.".to_owned())
        }
        Err(error) => ("unknown".to_owned(), "unknown".to_owned(), "unknown".to_owned(), error),
    };
    let recent_logs = match run_command(
        "journalctl",
        &["-u", "ayraai-backend", "--no-pager", "-n", "25", "-o", "short-iso"],
        None,
    ).await {
        Ok(output) => output.lines().map(str::to_owned).collect(),
        Err(error) => {
            if note.starts_with("Read-only") {
                note = error;
            } else {
                note.push_str("; ");
                note.push_str(&error);
            }
            Vec::new()
        }
    };
    Ok(Json(DeployReadStatus { service_state, sub_state, started_at, recent_logs, note }))
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/factory", get(factory_overview))
        .route("/api/factory/overview", get(factory_overview))
        .route("/api/modules/browser", get(browser_status))
        .route("/api/modules/git", get(git_status))
        .route("/api/modules/deploy", get(deploy_status))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use axum::http::HeaderValue;
    use std::{collections::HashMap, sync::Arc};
    use tempfile::TempDir;
    use tokio::sync::Mutex;

    #[test]
    fn git_status_parser_keeps_branch_and_modified_paths() {
        let status = "## main...origin/main\n M backend/src/app.rs\n?? new-file.rs\n";
        let (branch, changed_files) = parse_git_status(status);
        assert_eq!(branch.as_deref(), Some("main...origin/main"));
        assert_eq!(changed_files, [" M backend/src/app.rs", "?? new-file.rs"]);
    }

    #[test]
    fn service_status_parser_uses_property_names_not_output_order() {
        let output = "ExecMainStartTimestamp=Wed 2026-12-16 23:25:09 UTC\nSubState=running\nActiveState=active\n";
        assert_eq!(
            parse_service_status(output),
            ("active".to_owned(), "running".to_owned(), "Wed 2026-12-16 23:25:09 UTC".to_owned()),
        );
    }

    #[tokio::test]
    async fn factory_overview_requires_admin_and_reports_database_counts() {
        let root = TempDir::new().unwrap();
        let db = db::connect(root.path().join("operations.db").to_str().unwrap()).await.unwrap();
        db::migrate(&db).await.unwrap();
        let state = AppState { db, bootstrap_token: None, login_attempts: Arc::new(Mutex::new(HashMap::new())) };
        let denied = factory_overview(State(state.clone()), HeaderMap::new()).await.unwrap_err();
        assert_eq!(denied.0, StatusCode::UNAUTHORIZED);

        let timestamp = chrono::Utc::now().to_rfc3339();
        let tenant_id = uuid::Uuid::new_v4().to_string();
        let project_id = uuid::Uuid::new_v4().to_string();
        sqlx::query("INSERT INTO tenants(id,name,type,owner_email,status,created_at) VALUES(?,'Tenant','client','client@example.test','active',?)")
            .bind(&tenant_id).bind(&timestamp).execute(&state.db).await.unwrap();
        sqlx::query("INSERT INTO projects(id,name,owner_email,tenant_id,status,created_at) VALUES(?,'Project','client@example.test',?,'active',?)")
            .bind(&project_id).bind(&tenant_id).bind(&timestamp).execute(&state.db).await.unwrap();
        sqlx::query("INSERT INTO tasks(id,project_id,title,status,created_by,created_at,updated_at) VALUES(? ,?,'Task','queued','client@example.test',?,?)")
            .bind(uuid::Uuid::new_v4().to_string()).bind(&project_id).bind(&timestamp).bind(&timestamp).execute(&state.db).await.unwrap();
        sqlx::query("INSERT INTO super_admins(id,email,password_hash,role,created_at) VALUES('admin','admin@example.test','unused','super_admin',?)")
            .bind(&timestamp).execute(&state.db).await.unwrap();
        sqlx::query("INSERT INTO sessions(id,admin_id,actor_kind,expires_at,created_at) VALUES('session','admin','super_admin','2099-01-01T00:00:00Z',?)")
            .bind(&timestamp).execute(&state.db).await.unwrap();

        let mut headers = HeaderMap::new();
        headers.insert("cookie", HeaderValue::from_static("ayra_session=session"));
        let response = factory_overview(State(state), headers).await.unwrap();
        assert_eq!(response.0.queued, 1);
        assert_eq!(response.0.recent_tasks.len(), 1);
    }
}
