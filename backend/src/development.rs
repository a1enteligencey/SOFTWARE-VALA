use crate::{auth, state::AppState};
use axum::{
    body::Body,
    extract::{Path, Query, Request, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use ayraai_shared::{
    ApiError, CreateDevelopmentProjectRequest, CreateDevelopmentTaskRequest,
    AuthUser, DevelopmentFileContentResponse, DevelopmentFileEntry, DevelopmentProjectEntry,
    DevelopmentTaskEntry, UploadedFileMetadata,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::Utc;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use std::{
    collections::HashSet,
    io::{self},
    path::{Path as FsPath, PathBuf},
};
use tokio::{fs, io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},};
use tokio_util::io::ReaderStream;
use uuid::Uuid;
use zip::write::SimpleFileOptions;

fn api_error(status: StatusCode, message: &str) -> (StatusCode, Json<ApiError>) {
    (status, Json(ApiError { error: message.to_owned() }))
}
fn now() -> String { Utc::now().to_rfc3339() }

#[derive(Debug, FromRow)]
struct ProjectRecord {
    id: String,
    name: String,
    status: String,
    created_at: String,
}

#[derive(Debug, FromRow)]
struct FileRecord {
    id: String,
    filename: String,
    mime: Option<String>,
    size_bytes: i64,
    sha256: String,
    storage_path: String,
    created_at: String,
}

#[derive(Debug, FromRow)]
struct TaskRecord {
    id: String,
    project_id: String,
    title: String,
    description: Option<String>,
    status: String,
    note: Option<String>,
    scheduled_for: Option<String>,
    started_at: Option<String>,
    completed_at: Option<String>,
    retries: i64,
    created_at: String,
    updated_at: String,
}

#[derive(Debug, serde::Deserialize)]
pub struct UploadQuery {
    filename: String,
    mime: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
pub struct ReadQuery {
    offset: Option<u64>,
    limit: Option<usize>,
}

async fn audit(state: &AppState, action: &str, actor: &str, details: Option<&str>) {
    crate::audit::record_best_effort(&state.db, action, Some(actor), "success", details).await;
}

fn projects_root() -> PathBuf {
    std::env::var("AYRAAI_PROJECTS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/var/lib/ayraai/projects"))
}

fn max_upload_bytes() -> u64 {
    std::env::var("AYRA_MAX_UPLOAD_BYTES")
        .ok().and_then(|v| v.parse().ok()).filter(|v| *v > 0)
        .unwrap_or(268_435_456)
}

fn max_zip_bytes() -> u64 {
    std::env::var("AYRA_MAX_ZIP_BYTES")
        .ok().and_then(|v| v.parse().ok()).filter(|v| *v > 0)
        .unwrap_or(1_073_741_824)
}

fn sanitize_filename(name: &str) -> Result<String, (StatusCode, Json<ApiError>)> {
    let name = name.trim();
    if name.is_empty() || name.len() > 255 || name == "." || name == ".." || name.contains('/') || name.contains("\\") || name.contains('\0') {
        return Err(api_error(StatusCode::BAD_REQUEST, "invalid filename"));
    }
    if name.chars().any(|c| c.is_control()) {
        return Err(api_error(StatusCode::BAD_REQUEST, "invalid filename"));
    }
    Ok(name.to_owned())
}

fn is_sensitive_filename(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == ".env"
        || name.starts_with(".env.")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name.starts_with("id_rsa")
        || name.starts_with("id_ed25519")
        || name.contains("secret")
        || name.starts_with("credentials")
}

async fn require_project(
    state: &AppState,
    headers: &HeaderMap,
    project_id: &str,
) -> Result<(AuthUser, ProjectRecord), (StatusCode, Json<ApiError>)> {
    let actor = auth::require_admin(state, headers).await?;
    let project = sqlx::query_as::<_, ProjectRecord>(
        "SELECT id,name,status,created_at FROM projects WHERE id=? AND owner_email=?",
    )
    .bind(project_id).bind(&actor.email).fetch_optional(&state.db).await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?
    .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "project not found"))?;
    Ok((actor, project))
}

async fn list_projects(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Vec<DevelopmentProjectEntry>>, (StatusCode, Json<ApiError>)> {
    let actor = auth::require_admin(&state, &headers).await?;
    let rows = sqlx::query_as::<_, ProjectRecord>(
        "SELECT id,name,status,created_at FROM projects WHERE owner_email=? ORDER BY created_at DESC",
    ).bind(actor.email).fetch_all(&state.db).await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    Ok(Json(rows.into_iter().map(|r| DevelopmentProjectEntry { id:r.id, name:r.name, status:r.status, created_at:r.created_at }).collect()))
}

async fn create_project(
    State(state): State<AppState>, headers: HeaderMap,
    Json(req): Json<CreateDevelopmentProjectRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<ApiError>)> {
    let actor = auth::require_admin(&state, &headers).await?;
    if !auth::validate_csrf(&headers) { return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token")); }
    let name = req.name.trim();
    if name.is_empty() || name.len() > 120 { return Err(api_error(StatusCode::BAD_REQUEST, "project name must be 1-120 characters")); }
    let id = Uuid::new_v4().to_string();
    let timestamp = now();
    let mut tx = state.db.begin().await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    sqlx::query("INSERT INTO projects(id,name,owner_email,status,created_at) VALUES (?, ?, ?, 'active', ?)")
        .bind(&id).bind(name).bind(&actor.email).bind(&timestamp).execute(&mut *tx).await
        .map_err(|_| api_error(StatusCode::CONFLICT, "project already exists"))?;
    crate::audit::record(&mut tx, "project.created", Some(&actor.email), "success", Some(&format!("project={id}")))
        .await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    tx.commit().await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "project creation failed"))?;
    Ok((StatusCode::CREATED, Json(DevelopmentProjectEntry { id, name:name.to_owned(), status:"active".to_owned(), created_at:timestamp })))
}

async fn list_files(
    State(state): State<AppState>, headers: HeaderMap, Path(project_id): Path<String>,
) -> Result<Json<Vec<DevelopmentFileEntry>>, (StatusCode, Json<ApiError>)> {
    let (_, _) = require_project(&state, &headers, &project_id).await?;
    let rows = sqlx::query_as::<_, FileRecord>(
        "SELECT id,filename,mime,size_bytes,sha256,storage_path,created_at FROM uploaded_files WHERE project_id=? ORDER BY created_at DESC",
    ).bind(project_id).fetch_all(&state.db).await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    Ok(Json(rows.into_iter().map(|r| DevelopmentFileEntry { id:r.id, filename:r.filename, mime:r.mime, size_bytes:r.size_bytes, sha256:r.sha256, created_at:r.created_at }).collect()))
}

async fn upload_file(
    State(state): State<AppState>, headers: HeaderMap,
    Path(project_id): Path<String>, Query(query): Query<UploadQuery>, request: Request,
) -> Result<(StatusCode, Json<UploadedFileMetadata>), (StatusCode, Json<ApiError>)> {
    let (actor, _) = require_project(&state, &headers, &project_id).await?;
    if !auth::validate_csrf(&headers) { return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token")); }
    let filename = sanitize_filename(&query.filename)?;
    let mime = query.mime.as_deref().map(str::trim).filter(|v| !v.is_empty()).map(|v| v.chars().take(255).collect::<String>());
    let max_bytes = max_upload_bytes();
    if headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()).is_some_and(|v| v > max_bytes) {
        return Err(api_error(StatusCode::PAYLOAD_TOO_LARGE, "upload exceeds maximum size"));
    }

    let file_id = Uuid::new_v4().to_string();
    let project_dir = projects_root().join(&project_id);
    let upload_dir = project_dir.join("uploads");
    fs::create_dir_all(&upload_dir).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "storage unavailable"))?;
    #[cfg(unix)] {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&project_dir, std::fs::Permissions::from_mode(0o700)).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "storage permission failed"))?;
        fs::set_permissions(&upload_dir, std::fs::Permissions::from_mode(0o700)).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "storage permission failed"))?;
    }

    let temp_path = upload_dir.join(format!(".{file_id}.upload"));
    let final_path = upload_dir.join(format!("{file_id}-{filename}"));
    let mut output = fs::OpenOptions::new().create_new(true).write(true).open(&temp_path).await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "storage unavailable"))?;
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut stream = request.into_body().into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| api_error(StatusCode::BAD_REQUEST, "upload stream failed"))?;
        if total.saturating_add(chunk.len() as u64) > max_bytes {
            drop(output);
            let _ = fs::remove_file(&temp_path).await;
            return Err(api_error(StatusCode::PAYLOAD_TOO_LARGE, "upload exceeds maximum size"));
        }
        hasher.update(&chunk);
        output.write_all(&chunk).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "storage write failed"))?;
        total += chunk.len() as u64;
    }
    output.flush().await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "storage write failed"))?;
    output.sync_all().await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "storage write failed"))?;
    drop(output);
    fs::rename(&temp_path, &final_path).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "storage commit failed"))?;
    #[cfg(unix)] {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&final_path, std::fs::Permissions::from_mode(0o600)).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "storage permission failed"))?;
    }
    let sha256 = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>();
    let storage_path = final_path.to_string_lossy().to_string();
    let created_at = now();
    let mut tx = match state.db.begin().await {
        Ok(tx) => tx,
        Err(_) => {
            let _ = fs::remove_file(&final_path).await;
            return Err(api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"));
        }
    };
    if sqlx::query("INSERT INTO uploaded_files(id,project_id,filename,mime,size_bytes,sha256,storage_path,uploaded_by,created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)")
        .bind(&file_id).bind(&project_id).bind(&filename).bind(mime.as_deref()).bind(total as i64).bind(&sha256).bind(&storage_path).bind(&actor.email).bind(&created_at)
        .execute(&mut *tx).await.is_err() {
        drop(tx);
        let _ = fs::remove_file(&final_path).await;
        return Err(api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"));
    }
    if crate::audit::record(&mut tx, "upload.completed", Some(&actor.email), "success", Some(&format!("project={project_id} file={file_id} size={total} sha256={sha256}")))
        .await.is_err() {
        drop(tx);
        let _ = fs::remove_file(&final_path).await;
        return Err(api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"));
    }
    if tx.commit().await.is_err() {
        let _ = fs::remove_file(&final_path).await;
        return Err(api_error(StatusCode::INTERNAL_SERVER_ERROR, "upload transaction could not be committed"));
    }
    Ok((StatusCode::CREATED, Json(UploadedFileMetadata { id:file_id, filename, mime, size_bytes:total as i64, sha256, created_at })))
}

async fn file_record(state: &AppState, project_id: &str, file_id: &str, actor_email: &str) -> Result<FileRecord, (StatusCode, Json<ApiError>)> {
    sqlx::query_as::<_, FileRecord>(
        "SELECT f.id,f.filename,f.mime,f.size_bytes,f.sha256,f.storage_path,f.created_at FROM uploaded_files f JOIN projects p ON p.id=f.project_id WHERE f.id=? AND f.project_id=? AND p.owner_email=?",
    ).bind(file_id).bind(project_id).bind(actor_email).fetch_optional(&state.db).await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?
    .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "file not found"))
}

fn is_text_file(file: &FileRecord) -> bool {
    file.mime.as_deref().is_some_and(|v| v.starts_with("text/") || v.contains("json") || v.contains("xml") || v.contains("javascript"))
        || FsPath::new(&file.filename).extension().and_then(|v| v.to_str()).is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "txt" | "md" | "rs" | "toml" | "json" | "yaml" | "yml" | "html" | "css" | "js" | "ts" | "tsx" | "jsx" | "csv" | "log"))
}

async fn read_file_content(
    State(state): State<AppState>, headers: HeaderMap,
    Path((project_id, file_id)): Path<(String, String)>, Query(query): Query<ReadQuery>,
) -> Result<Json<DevelopmentFileContentResponse>, (StatusCode, Json<ApiError>)> {
    let (actor, _) = require_project(&state, &headers, &project_id).await?;
    let file = file_record(&state, &project_id, &file_id, &actor.email).await?;
    let offset = query.offset.unwrap_or(0).min(file.size_bytes.max(0) as u64);
    let limit = query.limit.unwrap_or(65_536).clamp(1, 1_048_576);
    let remaining = (file.size_bytes as u64).saturating_sub(offset);
    let read_len = remaining.min(limit as u64) as usize;
    let mut handle = fs::File::open(&file.storage_path).await.map_err(|_| api_error(StatusCode::NOT_FOUND, "file unavailable"))?;
    handle.seek(std::io::SeekFrom::Start(offset)).await.map_err(|_| api_error(StatusCode::BAD_REQUEST, "invalid offset"))?;
    let mut bytes = vec![0u8; read_len];
    let read = handle.read(&mut bytes).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "file read failed"))?;
    bytes.truncate(read);
    let text = if is_text_file(&file) { String::from_utf8(bytes.clone()).ok() } else { None };
    let (encoding, preview) = if let Some(text) = text { ("text", text) } else { ("base64", STANDARD.encode(&bytes)) };
    audit(&state, "file.read", &actor.email, Some(&format!("project={project_id} file={file_id} offset={offset} limit={read}"))).await;
    Ok(Json(DevelopmentFileContentResponse { id:file.id, filename:file.filename, mime:file.mime, size_bytes:file.size_bytes, sha256:file.sha256, offset, bytes_read:read, eof:offset + read as u64 >= file.size_bytes as u64, encoding:encoding.to_owned(), preview }))
}

fn zip_name(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c,'-'|'_'|' ') { c } else { '_' }).take(100).collect::<String>().trim().to_owned()
}

async fn export_zip(
    State(state): State<AppState>, headers: HeaderMap, Path(project_id): Path<String>,
) -> Result<Response, (StatusCode, Json<ApiError>)> {
    let (actor, project) = require_project(&state, &headers, &project_id).await?;
    let files = sqlx::query_as::<_, FileRecord>(
        "SELECT id,filename,mime,size_bytes,sha256,storage_path,created_at FROM uploaded_files WHERE project_id=? ORDER BY created_at",
    ).bind(&project_id).fetch_all(&state.db).await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let mut included = Vec::new();
    let mut excluded = 0usize;
    let mut total = 0u64;
    for file in files {
        if is_sensitive_filename(&file.filename) { excluded += 1; continue; }
        total = total.saturating_add(file.size_bytes.max(0) as u64);
        if total > max_zip_bytes() { return Err(api_error(StatusCode::PAYLOAD_TOO_LARGE, "project export exceeds maximum size")); }
        included.push(file);
    }

    let export_dir = projects_root().join(&project_id).join("exports");
    fs::create_dir_all(&export_dir).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "storage unavailable"))?;
    let zip_id = Uuid::new_v4().to_string();
    let zip_path = export_dir.join(format!("{zip_id}.zip"));
    let zip_path_for_cleanup = zip_path.clone();
    let zip_path_for_write = zip_path.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<u64, io::Error> {
        let output = std::fs::File::create(zip_path_for_write)?;
        let mut writer = zip::ZipWriter::new(output);
        let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).unix_permissions(0o600);
        let mut entry_names = HashSet::new();
        for file in included {
            let entry_name = if entry_names.insert(file.filename.clone()) {
                file.filename
            } else {
                format!("{}-{}", file.id, file.filename)
            };
            writer.start_file(entry_name, options)?;
            let mut source = std::fs::File::open(file.storage_path)?;
            io::copy(&mut source, &mut writer)?;
        }
        let output = writer.finish()?;
        output.metadata().map(|m| m.len()).map_err(io::Error::other)
    }).await.map_err(|e| {
        tracing::error!(error=%e, "zip task failed");
        api_error(StatusCode::INTERNAL_SERVER_ERROR, "zip creation failed")
    })?;
    let zip_size = result.map_err(|e| {
        tracing::error!(error=%e, "zip write failed");
        api_error(StatusCode::INTERNAL_SERVER_ERROR, "zip creation failed")
    })?;
    let included_count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM uploaded_files WHERE project_id=?").bind(&project_id).fetch_one(&state.db).await.unwrap_or(0) as usize - excluded;
    audit(&state, "zip.export", &actor.email, Some(&format!("project={project_id} included={included_count} excluded={excluded} size={zip_size}"))).await;
    let file = fs::File::open(&zip_path).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "zip unavailable"))?;
    let _ = fs::remove_file(&zip_path_for_cleanup).await;
    let stream = ReaderStream::new(file);
    let name = zip_name(&project.name);
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/zip")
        .header(header::CONTENT_LENGTH, zip_size)
        .header(header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}.zip\""))
        .body(Body::from_stream(stream)).map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "zip response failed"))?)
}

async fn create_task(
    State(state): State<AppState>, headers: HeaderMap, Path(project_id): Path<String>,
    Json(req): Json<CreateDevelopmentTaskRequest>,
) -> Result<(StatusCode, Json<DevelopmentTaskEntry>), (StatusCode, Json<ApiError>)> {
    let (actor, _) = require_project(&state, &headers, &project_id).await?;
    if !auth::validate_csrf(&headers) { return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token")); }
    let title = req.title.trim();
    if title.is_empty() || title.len() > 500 { return Err(api_error(StatusCode::BAD_REQUEST, "task title must be 1-500 characters")); }
    let description = req.description.as_deref().map(str::trim).filter(|v| !v.is_empty()).map(|v| v.chars().take(4000).collect::<String>());
    let id = Uuid::new_v4().to_string();
    let timestamp = now();
    let mut tx = state.db.begin().await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    sqlx::query("INSERT INTO tasks(id,project_id,title,description,status,note,created_by,created_at,updated_at) VALUES (?, ?, ?, ?, 'queued', 'Queued for AYRA task runner.', ?, ?, ?)")
        .bind(&id).bind(&project_id).bind(title).bind(description.as_deref()).bind(&actor.email).bind(&timestamp).bind(&timestamp).execute(&mut *tx).await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    crate::audit::record(&mut tx, "task.queued", Some(&actor.email), "success", Some(&format!("project={project_id} task={id}")))
        .await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    tx.commit().await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "task queue save failed"))?;
    Ok((StatusCode::CREATED, Json(DevelopmentTaskEntry { id, project_id, title:title.to_owned(), description, status:"queued".to_owned(), note:Some("Queued for AYRA task runner.".to_owned()), scheduled_for:None, started_at:None, completed_at:None, retries:0, created_at:timestamp.clone(), updated_at:timestamp })))
}

async fn list_tasks(
    State(state): State<AppState>, headers: HeaderMap, Path(project_id): Path<String>,
) -> Result<Json<Vec<DevelopmentTaskEntry>>, (StatusCode, Json<ApiError>)> {
    let (_, _) = require_project(&state, &headers, &project_id).await?;
    let rows = sqlx::query_as::<_, TaskRecord>("SELECT id,project_id,title,description,status,note,scheduled_for,started_at,completed_at,retries,created_at,updated_at FROM tasks WHERE project_id=? ORDER BY created_at DESC")
        .bind(project_id).fetch_all(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    Ok(Json(rows.into_iter().map(|r| DevelopmentTaskEntry { id:r.id, project_id:r.project_id, title:r.title, description:r.description, status:r.status, note:r.note, scheduled_for:r.scheduled_for, started_at:r.started_at, completed_at:r.completed_at, retries:r.retries, created_at:r.created_at, updated_at:r.updated_at }).collect()))
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/development/projects", get(list_projects).post(create_project))
        .route("/api/development/projects/{project_id}/files", get(list_files))
        .route("/api/development/projects/{project_id}/uploads", post(upload_file).layer(axum::extract::DefaultBodyLimit::disable()))
        .route("/api/development/projects/{project_id}/files/{file_id}/content", get(read_file_content))
        .route("/api/development/projects/{project_id}/zip", get(export_zip))
        .route("/api/development/projects/{project_id}/tasks", get(list_tasks).post(create_task))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app, db, state::AppState};
    use axum::{body::{to_bytes, Body}, http::{Method, Request}};
    
    use std::{collections::HashMap, sync::Arc};
    use tempfile::TempDir;
    use tokio::sync::Mutex;
    use tower::ServiceExt;

    async fn test_state(root: &TempDir) -> AppState {
        let db_path = root.path().join("test.db");
        let db = db::connect(db_path.to_str().unwrap()).await.unwrap();
        db::migrate(&db).await.unwrap();
        AppState { db, bootstrap_token: None, login_attempts: Arc::new(Mutex::new(HashMap::new())) }
    }

    async fn seed_actor(state: &AppState, email: &str) -> String {
        let id = Uuid::new_v4().to_string();
        sqlx::query("INSERT INTO super_admins(id,email,password_hash,role,created_at) VALUES (?, ?, 'test', 'super_admin', ?)")
            .bind(&id).bind(email).bind(now()).execute(&state.db).await.unwrap();
        let session = Uuid::new_v4().to_string();
        sqlx::query("INSERT INTO sessions(id,admin_id,actor_kind,expires_at,created_at) VALUES (?, ?, 'super_admin', ?, ?)")
            .bind(&session).bind(&id).bind("2099-01-01T00:00:00Z").bind(now()).execute(&state.db).await.unwrap();
        session
    }

    fn request(method: Method, uri: &str, session: Option<&str>, csrf: bool, body: impl Into<Body>) -> Request<Body> {
        let mut builder = Request::builder().method(method.clone()).uri(uri);
        if method == Method::POST { builder = builder.header("content-type", "application/json"); }
        let mut cookies = Vec::new();
        if let Some(session) = session { cookies.push(format!("ayra_session={session}")); }
        if csrf { cookies.push("ayra_csrf=test-csrf".to_owned()); builder = builder.header("x-csrf-token", "test-csrf"); }
        if !cookies.is_empty() { builder = builder.header("cookie", cookies.join("; ")); }
        builder.body(body.into()).unwrap()
    }

    #[tokio::test]
    async fn development_file_task_and_zip_flow() {
        let root = tempfile::tempdir().unwrap();
        std::env::set_var("AYRAAI_PROJECTS_DIR", root.path().join("projects"));
        std::env::set_var("AYRA_MAX_UPLOAD_BYTES", "1048576");
        let state = test_state(&root).await;
        let owner = seed_actor(&state, "owner@example.test").await;
        let other = seed_actor(&state, "other@example.test").await;
        let app = app::router(state.clone());

        let response = app.clone().oneshot(request(Method::POST, "/api/development/projects", Some(&owner), true, Body::from(r#"{"name":"Test Project"}"#))).await.unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let project: ayraai_shared::DevelopmentProjectEntry = serde_json::from_slice(&to_bytes(response.into_body(), 1_048_576).await.unwrap()).unwrap();

        let response = app.clone().oneshot(request(Method::POST, &format!("/api/development/projects/{}/uploads?filename=hello.txt&mime=text%2Fplain", project.id), Some(&owner), true, Body::from(b"hello world".to_vec()))).await.unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let uploaded: UploadedFileMetadata = serde_json::from_slice(&to_bytes(response.into_body(), 1_048_576).await.unwrap()).unwrap();
        assert_eq!(uploaded.size_bytes, 11);
        assert_eq!(uploaded.sha256, "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9");

        let response = app.clone().oneshot(request(Method::GET, &format!("/api/development/projects/{}/files/{}/content?offset=6&limit=5", project.id, uploaded.id), Some(&owner), false, Body::empty())).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let content: DevelopmentFileContentResponse = serde_json::from_slice(&to_bytes(response.into_body(), 1_048_576).await.unwrap()).unwrap();
        assert_eq!(content.preview, "world");
        assert_eq!(content.offset, 6);

        let response = app.clone().oneshot(request(Method::POST, &format!("/api/development/projects/{}/uploads?filename=.env&mime=text%2Fplain", project.id), Some(&owner), true, Body::from(b"SECRET=do-not-export".to_vec()))).await.unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);

        let response = app.clone().oneshot(request(Method::GET, &format!("/api/development/projects/{}/zip", project.id), Some(&owner), false, Body::empty())).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 10_000_000).await.unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        assert_eq!(archive.len(), 1);
        assert_eq!(archive.by_index(0).unwrap().name().unwrap(), "hello.txt");

        let response = app.clone().oneshot(request(Method::POST, &format!("/api/development/projects/{}/tasks", project.id), Some(&owner), true, Body::from(r#"{"title":"Verify the project"}"#))).await.unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let task: DevelopmentTaskEntry = serde_json::from_slice(&to_bytes(response.into_body(), 1_048_576).await.unwrap()).unwrap();
        assert_eq!(task.status, "queued");
        assert!(task.note.unwrap().contains("Queued for AYRA task runner"));

        let response = app.clone().oneshot(request(Method::GET, &format!("/api/development/projects/{}/tasks", project.id), Some(&owner), false, Body::empty())).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let tasks: Vec<DevelopmentTaskEntry> = serde_json::from_slice(&to_bytes(response.into_body(), 1_048_576).await.unwrap()).unwrap();
        assert_eq!(tasks.len(), 1);

        let response = app.clone().oneshot(request(Method::POST, &format!("/api/development/projects/{}/uploads?filename=oversize.txt", project.id), Some(&owner), true, Body::from(vec![0u8; 1_048_577]))).await.unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let response = app.clone().oneshot(request(Method::GET, &format!("/api/development/projects/{}/files", project.id), Some(&other), false, Body::empty())).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let response = app.clone().oneshot(request(Method::POST, &format!("/api/development/projects/{}/tasks", project.id), Some(&owner), false, Body::from(r#"{"title":"csrf"}"#))).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let response = app.clone().oneshot(request(Method::GET, &format!("/api/development/projects/{}/files", project.id), None, false, Body::empty())).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        std::env::remove_var("AYRAAI_PROJECTS_DIR");
        std::env::remove_var("AYRA_MAX_UPLOAD_BYTES");
    }

    #[test]
    fn filename_and_sensitive_name_rules() {
        assert!(sanitize_filename("../secret.txt").is_err());
        assert!(sanitize_filename("a\\b.txt").is_err());
        assert_eq!(sanitize_filename("report.txt").unwrap(), "report.txt");
        assert!(is_sensitive_filename(".env.production"));
        assert!(is_sensitive_filename("ID_RSA_TEST"));
        assert!(!is_sensitive_filename("report.txt"));
    }
}
