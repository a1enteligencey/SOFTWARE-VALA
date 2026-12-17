use crate::{audit, auth, state::AppState};
use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::get,
    Json, Router,
};
use ayraai_shared::{
    ApiError, BrowserAllowlistResponse, BrowserRuntimeStatus, DeployLogsResponse,
    DeployReadStatus, FactoryPipelineOverview, FactoryPipelineRunEntry,
    FactoryPipelineRunRequest, FactoryPipelineRunResponse, FactoryPipelineTaskTemplate,
    FactoryPipelineTemplate, FactoryOverviewResponse, GitDiffResponse, GitLogResponse,
    GitReadStatus, RollbackInfoResponse, TenantTaskEntry,
};
use chrono::{DateTime, NaiveDateTime, Utc};
use serde::Deserialize;
use sqlx::Row;
use std::{
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};
use uuid::Uuid;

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

fn factory_templates() -> Vec<FactoryPipelineTemplate> {
    vec![
        FactoryPipelineTemplate {
            name: "hello_pipeline".to_owned(),
            description: "Draft a safe, unsent greeting and a suggested follow-up.".to_owned(),
            tasks: vec![
                FactoryPipelineTaskTemplate {
                    title: "Draft a client greeting".to_owned(),
                    description: "Write a warm, concise greeting to a hypothetical client. Do not claim to send it.".to_owned(),
                },
                FactoryPipelineTaskTemplate {
                    title: "Suggest a client follow-up".to_owned(),
                    description: "Suggest one useful next step after a client greeting. Do not perform external actions.".to_owned(),
                },
            ],
        },
        FactoryPipelineTemplate {
            name: "translate_demo".to_owned(),
            description: "Create a short translation demonstration for the task runner.".to_owned(),
            tasks: vec![FactoryPipelineTaskTemplate {
                title: "Translate a sample phrase".to_owned(),
                description: "Translate 'Good morning, how can I help you?' into Hindi and briefly explain the translation. Do not send it externally.".to_owned(),
            }],
        },
        FactoryPipelineTemplate {
            name: "summarize_text".to_owned(),
            description: "Produce a concise summary of a provided demonstration passage.".to_owned(),
            tasks: vec![FactoryPipelineTaskTemplate {
                title: "Summarize a demo passage".to_owned(),
                description: "Summarize this passage in three concise bullets: 'A small team planned a product launch, tested the onboarding flow, and collected feedback before release.'".to_owned(),
            }],
        },
    ]
}

fn configured_browser_allowlist() -> Vec<String> {
    let mut domains = std::env::var("AYRAAI_BROWSER_ALLOWLIST")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|domain| valid_domain(domain))
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>();
    domains.sort();
    domains.dedup();
    domains
}

fn valid_domain(domain: &str) -> bool {
    !domain.is_empty()
        && domain.len() <= 253
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && domain.contains('.')
        && !domain.eq_ignore_ascii_case("localhost")
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.as_bytes()[0].is_ascii_alphanumeric()
                && label.as_bytes()[label.len() - 1].is_ascii_alphanumeric()
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

fn repository_directory() -> PathBuf {
    std::env::var_os("AYRAAI_REPOSITORY_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/opt/softwarevala/repository"))
}

fn safe_git_diff_path(value: &str) -> bool {
    let path = Path::new(value);
    !value.is_empty()
        && value.len() <= 512
        && !value.starts_with('-')
        && !path.is_absolute()
        && path.components().all(|part| matches!(part, Component::Normal(_)))
        && !value.contains('\\')
        && {
            let lower = value.to_ascii_lowercase();
            !lower.split('/').any(|part| {
                part == ".env"
                    || part.starts_with(".env.")
                    || part.contains("credential")
                    || part.contains("secret")
                    || part.ends_with(".pem")
                    || part.ends_with(".key")
                    || part.ends_with(".db")
                    || part.ends_with(".sqlite")
                    || part.ends_with(".bak")
            })
        }
}

fn parse_systemd_time(value: &str) -> Option<DateTime<Utc>> {
    NaiveDateTime::parse_from_str(
        value.strip_suffix(" UTC")?,
        "%a %Y-%m-%d %H:%M:%S",
    )
        .ok()
        .map(|timestamp| timestamp.and_utc())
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

async fn factory_pipeline_overview(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<FactoryPipelineOverview>, (StatusCode, Json<ApiError>)> {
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
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "factory pipeline data unavailable"))?;
    let runs = sqlx::query(
        "SELECT r.batch_id,r.project_id,p.name AS project_name,r.template_name,r.created_by,r.created_at, \
             COUNT(t.id) AS total_tasks, \
             SUM(CASE WHEN t.status='queued' THEN 1 ELSE 0 END) AS queued, \
             SUM(CASE WHEN t.status='running' THEN 1 ELSE 0 END) AS running, \
             SUM(CASE WHEN t.status='completed' THEN 1 ELSE 0 END) AS completed, \
             SUM(CASE WHEN t.status='failed' THEN 1 ELSE 0 END) AS failed \
         FROM factory_runs r JOIN projects p ON p.id=r.project_id \
         LEFT JOIN tasks t ON t.batch_id=r.batch_id \
         GROUP BY r.batch_id ORDER BY r.created_at DESC LIMIT 50",
    )
    .fetch_all(&state.db)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "factory runs unavailable"))?
    .into_iter()
    .map(|row| FactoryPipelineRunEntry {
        batch_id: row.get("batch_id"),
        project_id: row.get("project_id"),
        project_name: row.get("project_name"),
        template_name: row.get("template_name"),
        created_by: row.get("created_by"),
        created_at: row.get("created_at"),
        total_tasks: row.get("total_tasks"),
        queued: row.get("queued"),
        running: row.get("running"),
        completed: row.get("completed"),
        failed: row.get("failed"),
    })
    .collect();
    Ok(Json(FactoryPipelineOverview {
        templates: factory_templates(),
        runs,
        queued: counts.get::<Option<i64>, _>("queued").unwrap_or(0),
        running: counts.get::<Option<i64>, _>("running").unwrap_or(0),
        completed: counts.get::<Option<i64>, _>("completed").unwrap_or(0),
        failed: counts.get::<Option<i64>, _>("failed").unwrap_or(0),
    }))
}

async fn factory_pipeline_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<FactoryPipelineRunRequest>,
) -> Result<(StatusCode, Json<FactoryPipelineRunResponse>), (StatusCode, Json<ApiError>)> {
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    let actor = auth::require_admin(&state, &headers).await?;
    let template = factory_templates()
        .into_iter()
        .find(|template| template.name == request.template_name)
        .ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "unknown pipeline template"))?;
    let batch_id = Uuid::new_v4().to_string();
    let create_project = request
        .project_id
        .as_ref()
        .is_none_or(|id| id.trim().is_empty());
    let project_id = match request.project_id.filter(|id| !id.trim().is_empty()) {
        Some(project_id) => {
            let project_exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM projects WHERE id=? AND status='active')",
            )
            .bind(&project_id)
            .fetch_one(&state.db)
            .await
            .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "project lookup failed"))?;
            if !project_exists {
                return Err(api_error(StatusCode::NOT_FOUND, "active project not found"));
            }
            project_id
        }
        None => Uuid::new_v4().to_string(),
    };
    let project_name = format!("Factory {} {}", template.name, &batch_id[..8]);
    let timestamp = Utc::now().to_rfc3339();
    let mut transaction = state
        .db
        .begin()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "pipeline transaction failed"))?;
    if create_project {
        sqlx::query(
            "INSERT INTO projects(id,name,owner_email,status,created_at) VALUES(?,?,?,'active',?)",
        )
        .bind(&project_id)
        .bind(&project_name)
        .bind(&actor.email)
        .bind(&timestamp)
        .execute(&mut *transaction)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "pipeline project creation failed"))?;
    }

    sqlx::query(
        "INSERT INTO factory_runs(batch_id,project_id,template_name,created_by,created_at) VALUES(?,?,?,?,?)",
    )
    .bind(&batch_id)
    .bind(&project_id)
    .bind(&template.name)
    .bind(&actor.email)
    .bind(&timestamp)
    .execute(&mut *transaction)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "pipeline run creation failed"))?;

    let mut task_ids = Vec::with_capacity(template.tasks.len());
    for task in &template.tasks {
        let task_id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO tasks(id,project_id,title,description,status,created_by,created_at,updated_at,batch_id) \
             VALUES(?,?,?,?,'queued',?,?,?,?)",
        )
        .bind(&task_id)
        .bind(&project_id)
        .bind(&task.title)
        .bind(&task.description)
        .bind(&actor.email)
        .bind(&timestamp)
        .bind(&timestamp)
        .bind(&batch_id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "pipeline task creation failed"))?;
        task_ids.push(task_id);
    }
    let details = serde_json::json!({
        "batch_id": batch_id,
        "project_id": project_id,
        "project_created": create_project,
        "template_name": template.name,
        "task_count": task_ids.len()
    })
    .to_string();
    audit::record(
        &mut transaction,
        "factory.pipeline_run",
        Some(&actor.email),
        "success",
        Some(&details),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    transaction
        .commit()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "pipeline transaction failed"))?;
    Ok((
        StatusCode::CREATED,
        Json(FactoryPipelineRunResponse {
            batch_id,
            project_id,
            template_name: template.name,
            task_ids,
        }),
    ))
}

async fn browser_status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<BrowserRuntimeStatus>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let runtime_installed = run_command("chromium", &["--version"], None).await.is_ok()
        || run_command("chromium-browser", &["--version"], None).await.is_ok();
    let endpoint_configured = std::env::var("AYRAAI_BROWSER_URL")
        .ok()
        .is_some_and(|url| !url.trim().is_empty());
    let configured = runtime_installed && endpoint_configured;
    Ok(Json(BrowserRuntimeStatus {
        configured,
        runtime: if runtime_installed {
            if endpoint_configured { "chromium_configured" } else { "not_configured" }
        } else {
            "unavailable"
        }.to_owned(),
        runtime_installed,
        active_sessions: None,
        note: if !runtime_installed {
            "Browser runtime unavailable (Chromium is not installed); no browsing operations are enabled.".to_owned()
        } else if !endpoint_configured {
            "Chromium is installed, but AYRAAI_BROWSER_URL is not configured; no browsing operations are enabled.".to_owned()
        } else {
            "Chromium runtime is configured; external browsing remains disabled in this safe MVP.".to_owned()
        },
    }))
}

async fn browser_allowlist(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<BrowserAllowlistResponse>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let domains = configured_browser_allowlist();
    Ok(Json(BrowserAllowlistResponse {
        note: if domains.is_empty() {
            "No valid exact-match domains are configured; browsing is disabled.".to_owned()
        } else {
            "Configured exact-match domains only; no browsing operations are enabled.".to_owned()
        },
        domains,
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

async fn run_command_bounded(
    program: &str,
    args: &[&str],
    current_dir: Option<&PathBuf>,
    max_bytes: usize,
) -> Result<(String, bool), String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some(directory) = current_dir {
        command.current_dir(directory);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("{program} unavailable: {error}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("{program} output unavailable"))?;
    let mut output = Vec::with_capacity(max_bytes.saturating_add(1));
    let read = timeout(
        Duration::from_secs(3),
        stdout
            .take(max_bytes.saturating_add(1) as u64)
            .read_to_end(&mut output),
    )
    .await
    .map_err(|_| format!("{program} timed out"))?
    .map_err(|error| format!("{program} output read failed: {error}"))?;
    let truncated = read > max_bytes;
    if truncated {
        child
            .kill()
            .await
            .map_err(|error| format!("{program} could not be stopped after output limit: {error}"))?;
    }
    let status = timeout(Duration::from_secs(3), child.wait())
        .await
        .map_err(|_| format!("{program} timed out"))?
        .map_err(|error| format!("{program} process wait failed: {error}"))?;
    if !status.success() && !truncated {
        return Err(format!("{program} exited with {status}"));
    }
    if truncated {
        output.truncate(max_bytes);
    }
    let text = String::from_utf8_lossy(&output);
    let mut end = text.len().min(max_bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Ok((text[..end].to_owned(), truncated))
}

async fn git_status_data(directory: PathBuf) -> Result<GitReadStatus, String> {
    let directory = match tokio::fs::canonicalize(directory).await {
        Ok(directory) => directory,
        Err(error) => {
            return Ok(GitReadStatus {
                available: false,
                branch: None,
                head: None,
                changed_files: Vec::new(),
                modified_count: 0,
                untracked_count: 0,
                recent_commits: Vec::new(),
                note: format!("repository path unavailable: {error}"),
            });
        }
    };
    let safe_directory = format!("safe.directory={}", directory.display());
    let status = match run_command(
        "git",
        &["-c", &safe_directory, "status", "--short", "--branch"],
        Some(&directory),
    )
    .await
    {
        Ok(status) => status,
        Err(note) => {
            return Ok(GitReadStatus {
                available: false,
                branch: None,
                head: None,
                changed_files: Vec::new(),
                modified_count: 0,
                untracked_count: 0,
                recent_commits: Vec::new(),
                note,
            });
        }
    };
    let (branch, changed_files) = parse_git_status(&status);
    let head = run_command(
        "git",
        &["-c", &safe_directory, "rev-parse", "--short", "HEAD"],
        Some(&directory),
    )
    .await?
    .trim()
    .to_owned();
    let recent_commits = run_command(
        "git",
        &["-c", &safe_directory, "log", "-10", "--format=%h %s"],
        Some(&directory),
    )
    .await?
    .lines()
    .map(str::to_owned)
    .collect();
    let untracked_count = changed_files.iter().filter(|line| line.starts_with("??")).count() as i64;
    let modified_count = changed_files.len() as i64 - untracked_count;
    Ok(GitReadStatus {
        available: true,
        branch,
        head: Some(head),
        changed_files,
        modified_count,
        untracked_count,
        recent_commits,
        note: "Read-only repository status; no Git write actions are enabled.".to_owned(),
    })
}

async fn git_status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<GitReadStatus>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    git_status_data(repository_directory())
        .await
        .map(Json)
        .map_err(|error| api_error(StatusCode::SERVICE_UNAVAILABLE, &error))
}

#[derive(Deserialize)]
struct GitLogQuery {
    limit: Option<usize>,
}

async fn git_log(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<GitLogQuery>,
) -> Result<Json<GitLogResponse>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let commits = git_log_data(repository_directory(), query.limit.unwrap_or(10))
        .await
        .map_err(|error| api_error(StatusCode::SERVICE_UNAVAILABLE, &error))?;
    Ok(Json(GitLogResponse {
        commits,
        note: "Read-only recent commit history.".to_owned(),
    }))
}

async fn git_log_data(directory: PathBuf, requested_limit: usize) -> Result<Vec<String>, String> {
    let directory = tokio::fs::canonicalize(directory)
        .await
        .map_err(|error| format!("repository unavailable: {error}"))?;
    let limit = requested_limit.clamp(1, 50).to_string();
    let safe_directory = format!("safe.directory={}", directory.display());
    Ok(run_command(
        "git",
        &["-c", &safe_directory, "log", &format!("-{limit}"), "--format=%h %s"],
        Some(&directory),
    )
    .await?
    .lines()
    .map(str::to_owned)
    .collect())
}

#[derive(Deserialize)]
struct GitDiffQuery {
    file: String,
}

async fn git_diff(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<GitDiffQuery>,
) -> Result<Json<GitDiffResponse>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    if !safe_git_diff_path(&query.file) {
        return Err(api_error(StatusCode::BAD_REQUEST, "invalid or restricted repository path"));
    }
    let directory = tokio::fs::canonicalize(repository_directory())
        .await
        .map_err(|error| api_error(StatusCode::SERVICE_UNAVAILABLE, &format!("repository unavailable: {error}")))?;
    let safe_directory = format!("safe.directory={}", directory.display());
    let tracked = run_command(
        "git",
        &["-c", &safe_directory, "ls-files", "--error-unmatch", "--", &query.file],
        Some(&directory),
    )
    .await;
    if tracked.is_err() {
        return Err(api_error(StatusCode::NOT_FOUND, "tracked repository file not found"));
    }
    let (output, truncated) = run_command_bounded(
        "git",
        &["-c", &safe_directory, "diff", "--no-ext-diff", "--unified=3", "HEAD", "--", &query.file],
        Some(&directory),
        32_000,
    )
    .await
    .map_err(|error| api_error(StatusCode::SERVICE_UNAVAILABLE, &error))?;
    Ok(Json(GitDiffResponse {
        path: query.file,
        diff: output,
        truncated,
        note: "Read-only diff for a tracked file; output is limited to 32 KB.".to_owned(),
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
    let marker = std::env::var("AYRAAI_DEPLOY_MARKER")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/var/lib/ayraai/deploy.marker"));
    let last_deploy_at = match tokio::fs::metadata(marker).await {
        Ok(metadata) => metadata
            .modified()
            .ok()
            .map(chrono::DateTime::<Utc>::from)
            .map(|timestamp| timestamp.to_rfc3339()),
        Err(_) => None,
    };
    let uptime_seconds = parse_systemd_time(&started_at)
        .map(|started| Utc::now().signed_duration_since(started).num_seconds().max(0));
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
    if last_deploy_at.is_none() {
        note.push_str(" Deploy marker unavailable; last deployment time is unknown.");
    }
    Ok(Json(DeployReadStatus {
        service_state,
        sub_state,
        started_at,
        last_deploy_at,
        uptime_seconds,
        recent_logs,
        note,
    }))
}

#[derive(Deserialize)]
struct DeployLogQuery {
    lines: Option<usize>,
}

async fn deploy_logs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<DeployLogQuery>,
) -> Result<Json<DeployLogsResponse>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let count = query.lines.unwrap_or(50).clamp(1, 200).to_string();
    match run_command(
        "journalctl",
        &["-u", "ayraai-backend", "--no-pager", "-n", &count, "-o", "short-iso"],
        None,
    )
    .await
    {
        Ok(output) => Ok(Json(DeployLogsResponse {
            available: true,
            lines: output.lines().map(str::to_owned).collect(),
            note: format!("Read-only journal output; limited to {count} lines."),
        })),
        Err(error) => Ok(Json(DeployLogsResponse {
            available: false,
            lines: Vec::new(),
            note: format!("Journal logs unavailable: {error}"),
        })),
    }
}

async fn rollback_info(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<RollbackInfoResponse>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let roots = [
        PathBuf::from("/var/www"),
        PathBuf::from("/opt/ayraai/bin"),
        PathBuf::from("/var/lib/ayraai"),
    ];
    let mut backups = Vec::new();
    let mut scan_errors = Vec::new();
    for root in roots {
        let mut entries = match tokio::fs::read_dir(&root).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                scan_errors.push(format!("{}: {error}", root.display()));
                continue;
            }
        };
        loop {
            match entries.next_entry().await {
                Ok(Some(entry)) => {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.contains(".phase") && name.contains(".bak") {
                        if let Ok(file_type) = entry.file_type().await {
                            if file_type.is_file() {
                                backups.push(entry.path().display().to_string());
                            }
                        }
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    scan_errors.push(format!("{}: {error}", root.display()));
                    break;
                }
            }
        }
    }
    backups.sort();
    backups.reverse();
    backups.truncate(100);
    Ok(Json(RollbackInfoResponse {
        backups,
        note: if scan_errors.is_empty() {
            "Read-only inventory of phase backups; rollback actions are disabled.".to_owned()
        } else {
            format!("Backup inventory partially unavailable: {}", scan_errors.join("; "))
        },
    }))
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/factory", get(factory_overview))
        .route("/api/factory/overview", get(factory_overview))
        .route(
            "/api/development/factory/pipelines",
            get(factory_pipeline_overview).post(factory_pipeline_run),
        )
        .route("/api/modules/browser", get(browser_status))
        .route("/api/development/browser/status", get(browser_status))
        .route("/api/development/browser/allowlist", get(browser_allowlist))
        .route("/api/modules/git", get(git_status))
        .route("/api/development/git/status", get(git_status))
        .route("/api/development/git/log", get(git_log))
        .route("/api/development/git/diff", get(git_diff))
        .route("/api/modules/deploy", get(deploy_status))
        .route("/api/development/deploy/status", get(deploy_status))
        .route("/api/development/deploy/log", get(deploy_logs))
        .route("/api/development/deploy/rollback-info", get(rollback_info))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use axum::{http::HeaderValue, routing::post, Router};
    use std::{collections::HashMap, sync::Arc};
    use tempfile::TempDir;
    use tokio::{net::TcpListener, sync::Mutex};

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

    async fn test_state(root: &TempDir) -> AppState {
        let db = db::connect(root.path().join("operations.db").to_str().unwrap())
            .await
            .unwrap();
        db::migrate(&db).await.unwrap();
        AppState {
            db,
            bootstrap_token: None,
            login_attempts: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    async fn seed_admin(state: &AppState) -> HeaderMap {
        let timestamp = Utc::now().to_rfc3339();
        sqlx::query("INSERT INTO super_admins(id,email,password_hash,role,created_at) VALUES('admin','admin@example.test','unused','super_admin',?)")
            .bind(&timestamp)
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO sessions(id,admin_id,actor_kind,expires_at,created_at) VALUES('session','admin','super_admin','2099-01-01T00:00:00Z',?)")
            .bind(timestamp)
            .execute(&state.db)
            .await
            .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            "cookie",
            HeaderValue::from_static("ayra_session=session; ayra_csrf=csrf-token"),
        );
        headers.insert("x-csrf-token", HeaderValue::from_static("csrf-token"));
        headers
    }

    #[test]
    fn browser_allowlist_accepts_only_exact_dns_names() {
        assert!(valid_domain("docs.example.com"));
        assert!(!valid_domain("*.example.com"));
        assert!(!valid_domain("https://example.com"));
        assert!(!valid_domain("localhost"));
        assert!(!valid_domain("bad..example.com"));
    }

    #[test]
    fn git_diff_path_rejects_traversal_and_secret_files() {
        assert!(safe_git_diff_path("backend/src/app.rs"));
        assert!(!safe_git_diff_path("../secrets.txt"));
        assert!(!safe_git_diff_path(".env.production"));
        assert!(!safe_git_diff_path("keys/private.pem"));
        assert!(!safe_git_diff_path("-output"));
    }

    #[test]
    fn systemd_start_time_parses_for_uptime_calculation() {
        assert!(parse_systemd_time("Wed 2026-12-16 23:25:09 UTC").is_some());
        assert!(parse_systemd_time("not a timestamp").is_none());
    }

    #[tokio::test]
    async fn factory_pipeline_run_creates_batch_tasks_and_audit_in_one_transaction() {
        let root = TempDir::new().unwrap();
        let state = test_state(&root).await;
        let headers = seed_admin(&state).await;
        let timestamp = Utc::now().to_rfc3339();
        let project_id = Uuid::new_v4().to_string();
        sqlx::query("INSERT INTO projects(id,name,owner_email,status,created_at) VALUES(?, 'Pipeline project', 'admin@example.test', 'active', ?)")
            .bind(&project_id)
            .bind(&timestamp)
            .execute(&state.db)
            .await
            .unwrap();

        let (status, response) = factory_pipeline_run(
            State(state.clone()),
            headers.clone(),
            Json(FactoryPipelineRunRequest {
                project_id: Some(project_id.clone()),
                template_name: "hello_pipeline".to_owned(),
            }),
        )
        .await
        .unwrap();
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(response.0.task_ids.len(), 2);

        let batch_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tasks WHERE batch_id=? AND status='queued'")
                .bind(&response.0.batch_id)
                .fetch_one(&state.db)
                .await
                .unwrap();
        let audit_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_logs WHERE action='factory.pipeline_run'")
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(batch_count, 2);
        assert_eq!(audit_count, 1);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ollama_url = format!("http://{}", listener.local_addr().unwrap());
        let mock = Router::new().route(
            "/api/chat",
            post(|| async {
                Json(serde_json::json!({
                    "message": {
                        "content": "{\"result\":\"Hello from mock Ollama\",\"status\":\"completed\",\"note\":\"Done\"}"
                    }
                }))
            }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, mock).await.unwrap();
        });
        let processed = crate::task_runner::process_next_task(
            &state,
            &reqwest::Client::new(),
            &ollama_url,
            "mock-model",
        )
        .await
        .unwrap();
        server.abort();
        assert!(processed);
        let completed_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tasks WHERE batch_id=? AND status='completed' AND result_json IS NOT NULL")
                .bind(&response.0.batch_id)
                .fetch_one(&state.db)
                .await
                .unwrap();
        let result_messages: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM ayra_messages WHERE state='task_result' AND task_id IN (SELECT id FROM tasks WHERE batch_id=?)")
                .bind(&response.0.batch_id)
                .fetch_one(&state.db)
                .await
                .unwrap();
        let task_audits: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_logs WHERE action IN ('task.started','task.completed')")
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(completed_count, 1);
        assert_eq!(result_messages, 1);
        assert_eq!(task_audits, 2);
        let overview = factory_pipeline_overview(State(state.clone()), headers.clone())
            .await
            .unwrap();
        assert_eq!(overview.0.runs[0].batch_id, response.0.batch_id);
        assert_eq!(overview.0.runs[0].completed, 1);
        assert_eq!(overview.0.runs[0].queued, 1);
        db::migrate(&state.db).await.unwrap();
        let preserved_tasks: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM tasks WHERE batch_id=?")
                .bind(&response.0.batch_id)
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(preserved_tasks, 2);

        let invalid = factory_pipeline_run(
            State(state.clone()),
            headers,
            Json(FactoryPipelineRunRequest {
                project_id: Some(project_id),
                template_name: "not-a-template".to_owned(),
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(invalid.0, StatusCode::BAD_REQUEST);
        let run_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factory_runs")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(run_count, 1);
    }

    #[tokio::test]
    async fn factory_pipeline_without_project_creates_project_and_tasks_together() {
        let root = TempDir::new().unwrap();
        let state = test_state(&root).await;
        let headers = seed_admin(&state).await;
        let (_, response) = factory_pipeline_run(
            State(state.clone()),
            headers,
            Json(FactoryPipelineRunRequest {
                project_id: None,
                template_name: "translate_demo".to_owned(),
            }),
        )
        .await
        .unwrap();
        let project = sqlx::query(
            "SELECT name,owner_email,status FROM projects WHERE id=?",
        )
        .bind(&response.0.project_id)
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert!(project.get::<String, _>("name").starts_with("Factory translate_demo "));
        assert_eq!(project.get::<String, _>("owner_email"), "admin@example.test");
        assert_eq!(project.get::<String, _>("status"), "active");
        let tasks: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tasks WHERE batch_id=? AND project_id=? AND status='queued'")
            .bind(&response.0.batch_id)
            .bind(&response.0.project_id)
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(tasks, 1);
        let audit_details: String = sqlx::query_scalar(
            "SELECT details FROM audit_logs WHERE action='factory.pipeline_run' AND details LIKE ?",
        )
        .bind(format!("%{}%", response.0.batch_id))
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert!(audit_details.contains("\"project_created\":true"));
    }

    #[tokio::test]
    async fn browser_status_reports_runtime_and_allowlist_without_enabling_browsing() {
        let root = TempDir::new().unwrap();
        let state = test_state(&root).await;
        let headers = seed_admin(&state).await;
        let status = browser_status(State(state.clone()), headers.clone())
            .await
            .unwrap();
        let endpoint_configured = std::env::var("AYRAAI_BROWSER_URL")
            .is_ok_and(|value| !value.trim().is_empty());
        assert_eq!(
            status.0.configured,
            status.0.runtime_installed && endpoint_configured
        );
        assert!(status.0.active_sessions.is_none());
        let allowlist = browser_allowlist(State(state), headers).await.unwrap();
        assert!(allowlist.0.domains.iter().all(|domain| valid_domain(domain)));
    }

    #[tokio::test]
    async fn git_status_and_log_read_a_real_repository() {
        let root = TempDir::new().unwrap();
        let root_path = root.path().to_path_buf();
        run_command("git", &["init", "--quiet"], Some(&root_path))
            .await
            .unwrap();
        let directory = tokio::fs::canonicalize(root.path()).await.unwrap();
        let safe_directory = format!("safe.directory={}", directory.display());
        run_command(
            "git",
            &[
                "-c",
                &safe_directory,
                "-c",
                "user.name=AYRA test",
                "-c",
                "user.email=ayra-test@example.test",
                "commit",
                "--allow-empty",
                "-m",
                "operations integration test",
            ],
            Some(&directory),
        )
        .await
        .unwrap();
        let status = git_status_data(directory.clone()).await.unwrap();
        assert!(status.available);
        assert!(status.branch.is_some());
        assert!(status.head.is_some());
        let commits = git_log_data(directory, 10).await.unwrap();
        assert!(commits
            .iter()
            .any(|commit| commit.contains("operations integration test")));
    }

    #[tokio::test]
    async fn deploy_status_reads_live_systemd_and_reports_marker_state() {
        let root = TempDir::new().unwrap();
        let state = test_state(&root).await;
        let headers = seed_admin(&state).await;
        let response = deploy_status(State(state), headers).await.unwrap();
        assert_ne!(response.0.service_state, "unknown");
        assert!(!response.0.started_at.is_empty());
        assert!(
            response.0.last_deploy_at.is_some()
                || response.0.note.contains("marker unavailable")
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
