use crate::{auth, audit, state::AppState, task_runner};
use axum::{body::{Body,Bytes},extract::{Path,Query,State},http::{HeaderMap,StatusCode},response::Response,routing::{delete,get,post},Json,Router};
use ayraai_shared::{ApiError,AyraKeyEntry,AyraKeyReveal,AyraMemoryEntry,BatchDevelopmentTaskRequest,CreateAyraKeyRequest,CreateAyraMemoryRequest,DevelopmentTaskEntry};
use base64::{engine::general_purpose::STANDARD,Engine};
use chacha20poly1305::{aead::{Aead,KeyInit},ChaCha20Poly1305,Key,Nonce};
use chrono::{NaiveTime, Utc};
use rand::RngCore;
use serde::{Deserialize,Serialize};
use sha2::{Digest,Sha256};
use sqlx::FromRow;
use uuid::Uuid;
use std::sync::OnceLock;
use std::io::Write;
use tokio::sync::Mutex;

fn api_error(status:StatusCode,message:&str)->(StatusCode,Json<ApiError>){(status,Json(ApiError{error:message.to_owned()}))}
fn now()->String{Utc::now().to_rfc3339()}
const VAULT_DISABLED_MESSAGE: &str =
    "Key Vault disabled — AYRA_VAULT_SECRET not configured in /etc/ayraai/backend.env";
const RHUBARB_HOME: &str = "/opt/ayraai-tools/rhubarb-1.14.0/Rhubarb-Lip-Sync-1.14.0-Linux";
const RHUBARB_EXECUTABLE: &str = "/opt/ayraai-tools/rhubarb-1.14.0/Rhubarb-Lip-Sync-1.14.0-Linux/rhubarb";

fn vault_cipher() -> Result<ChaCha20Poly1305, ()> {
    let secret = std::env::var("AYRA_VAULT_SECRET")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or(())?;
    let hash = Sha256::digest(secret.as_bytes());
    Ok(ChaCha20Poly1305::new(Key::from_slice(&hash)))
}

fn encrypt_password(cipher: &ChaCha20Poly1305, password: &str) -> Result<String, ()> {
    let mut nonce_bytes = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let bytes = cipher.encrypt(nonce, password.as_bytes()).map_err(|_| ())?;
    Ok(format!("{}:{}", STANDARD.encode(nonce_bytes), STANDARD.encode(bytes)))
}

fn decrypt_password(cipher: &ChaCha20Poly1305, encoded: &str) -> Option<String> {
    let (nonce, ciphertext) = encoded.split_once(':')?;
    let nonce_bytes = STANDARD.decode(nonce).ok()?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let bytes = cipher.decrypt(nonce, STANDARD.decode(ciphertext).ok()?.as_ref()).ok()?;
    String::from_utf8(bytes).ok()
}

#[derive(Debug,FromRow)]
struct KeyRecord{id:String,label:String,key_type:String,url:Option<String>,username:Option<String>,created_at:String}
#[derive(Debug,FromRow)]
struct MemoryRecord{id:String,project_id:Option<String>,content:String,category:Option<String>,created_at:String}

async fn list_keys(State(state):State<AppState>,headers:HeaderMap)->Result<Json<Vec<AyraKeyEntry>>,(StatusCode,Json<ApiError>)>{let actor=auth::require_admin(&state,&headers).await?;let rows=sqlx::query_as::<_,KeyRecord>("SELECT id,label,key_type,url,username,created_at FROM ayra_keys WHERE owner_email=? ORDER BY created_at DESC").bind(&actor.email).fetch_all(&state.db).await.map_err(|_|api_error(StatusCode::INTERNAL_SERVER_ERROR,"database unavailable"))?;Ok(Json(rows.into_iter().map(|r|AyraKeyEntry{id:r.id,label:r.label,key_type:r.key_type,url:r.url,username:r.username,has_password:true,password_masked:"••••••".to_owned(),created_at:r.created_at}).collect()))}
async fn create_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateAyraKeyRequest>,
) -> Result<(StatusCode, Json<AyraKeyEntry>), (StatusCode, Json<ApiError>)> {
    let actor = auth::require_admin(&state, &headers).await?;
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    let cipher = vault_cipher().map_err(|_| api_error(StatusCode::SERVICE_UNAVAILABLE, VAULT_DISABLED_MESSAGE))?;
    let label = req.label.trim();
    let password = req.password.trim();
    if label.is_empty() || password.is_empty() || label.len() > 200 || password.len() > 4096
        || !matches!(req.key_type.as_str(), "social" | "ai_api" | "asset" | "other")
    {
        return Err(api_error(StatusCode::BAD_REQUEST, "valid label, password and key type required"));
    }
    if let Some(project) = &req.project_id {
        let exists: bool = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM projects WHERE id=? AND owner_email=?",
        )
        .bind(project)
        .bind(&actor.email)
        .fetch_one(&state.db)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?
            > 0;
        if !exists {
            return Err(api_error(StatusCode::NOT_FOUND, "project not found"));
        }
    }
    let encrypted = encrypt_password(&cipher, password)
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "key encryption failed"))?;
    let id = Uuid::new_v4().to_string();
    let timestamp = now();
    let mut tx = state.db.begin().await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    sqlx::query("INSERT INTO ayra_keys(id,owner_email,project_id,label,key_type,url,username,password_enc,created_at) VALUES(?,?,?,?,?,?,?,?,?)")
        .bind(&id).bind(&actor.email).bind(req.project_id.as_deref()).bind(label).bind(&req.key_type)
        .bind(req.url.as_deref()).bind(req.username.as_deref()).bind(encrypted).bind(&timestamp)
        .execute(&mut *tx)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    audit::record(&mut tx, "key.created", Some(&actor.email), "success", Some(&format!("key={id}")))
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    tx.commit().await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "key save failed"))?;
    Ok((StatusCode::CREATED, Json(AyraKeyEntry {
        id, label: label.to_owned(), key_type: req.key_type, url: req.url, username: req.username,
        has_password: true, password_masked: "••••••".to_owned(), created_at: timestamp,
    })))
}

async fn delete_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<serde_json::Value>), (StatusCode, Json<ApiError>)> {
    let actor = auth::require_admin(&state, &headers).await?;
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    vault_cipher().map_err(|_| api_error(StatusCode::SERVICE_UNAVAILABLE, VAULT_DISABLED_MESSAGE))?;
    let mut tx = state.db.begin().await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let result = sqlx::query("DELETE FROM ayra_keys WHERE id=? AND owner_email=?")
        .bind(&id).bind(&actor.email).execute(&mut *tx).await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    if result.rows_affected() == 0 {
        return Err(api_error(StatusCode::NOT_FOUND, "key not found"));
    }
    audit::record(&mut tx, "key.deleted", Some(&actor.email), "success", Some(&format!("key={id}")))
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    tx.commit().await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "key deletion failed"))?;
    Ok((StatusCode::OK, Json(serde_json::json!({"status":"deleted","id":id}))))
}

async fn reveal_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<AyraKeyReveal>, (StatusCode, Json<ApiError>)> {
    let actor = auth::require_admin(&state, &headers).await?;
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    let cipher = vault_cipher().map_err(|_| api_error(StatusCode::SERVICE_UNAVAILABLE, VAULT_DISABLED_MESSAGE))?;
    let mut tx = state.db.begin().await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let row: Option<(String,)> = sqlx::query_as(
        "SELECT password_enc FROM ayra_keys WHERE id=? AND owner_email=?",
    )
    .bind(&id).bind(&actor.email).fetch_optional(&mut *tx).await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let (encoded,) = row.ok_or_else(|| api_error(StatusCode::NOT_FOUND, "key not found"))?;
    let password = decrypt_password(&cipher, &encoded)
        .ok_or_else(|| api_error(StatusCode::INTERNAL_SERVER_ERROR, "key decrypt failed"))?;
    audit::record(&mut tx, "key.revealed", Some(&actor.email), "success", Some(&format!("key={id}")))
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    tx.commit().await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    Ok(Json(AyraKeyReveal { id, password }))
}

#[derive(Debug,Deserialize)]
struct MemoryQuery{project_id:Option<String>,limit:Option<i64>,offset:Option<i64>}
async fn list_memory(State(state):State<AppState>,headers:HeaderMap,Query(q):Query<MemoryQuery>)->Result<Json<Vec<AyraMemoryEntry>>,(StatusCode,Json<ApiError>)>{let actor=auth::require_admin(&state,&headers).await?;let limit=q.limit.unwrap_or(100).clamp(1,500);let offset=q.offset.unwrap_or(0).max(0);let rows=if let Some(project)=q.project_id{sqlx::query_as::<_,MemoryRecord>("SELECT id,project_id,content,category,created_at FROM ayra_memories WHERE owner_email=? AND project_id=? ORDER BY created_at DESC LIMIT ? OFFSET ?").bind(&actor.email).bind(project).bind(limit).bind(offset).fetch_all(&state.db).await}else{sqlx::query_as::<_,MemoryRecord>("SELECT id,project_id,content,category,created_at FROM ayra_memories WHERE owner_email=? ORDER BY created_at DESC LIMIT ? OFFSET ?").bind(&actor.email).bind(limit).bind(offset).fetch_all(&state.db).await}.map_err(|_|api_error(StatusCode::INTERNAL_SERVER_ERROR,"database unavailable"))?;Ok(Json(rows.into_iter().map(|r|AyraMemoryEntry{id:r.id,content:r.content,category:r.category,project_id:r.project_id,created_at:r.created_at}).collect()))}
async fn create_memory(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateAyraMemoryRequest>,
) -> Result<(StatusCode, Json<AyraMemoryEntry>), (StatusCode, Json<ApiError>)> {
    let actor = auth::require_admin(&state, &headers).await?;
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    let content = req.content.trim();
    if content.is_empty() || content.len() > 20000 {
        return Err(api_error(StatusCode::BAD_REQUEST, "memory content must be 1-20000 characters"));
    }
    if let Some(project) = &req.project_id {
        let exists: bool = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM projects WHERE id=? AND owner_email=?",
        )
        .bind(project)
        .bind(&actor.email)
        .fetch_one(&state.db)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?
            > 0;
        if !exists {
            return Err(api_error(StatusCode::NOT_FOUND, "project not found"));
        }
    }
    let id = Uuid::new_v4().to_string();
    let timestamp = now();
    let mut tx = state.db.begin().await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    sqlx::query("INSERT INTO ayra_memories(id,owner_email,project_id,content,category,created_at) VALUES(?,?,?,?,?,?)")
        .bind(&id)
        .bind(&actor.email)
        .bind(req.project_id.as_deref())
        .bind(content)
        .bind(req.category.as_deref())
        .bind(&timestamp)
        .execute(&mut *tx)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    audit::record(&mut tx, "memory.created", Some(&actor.email), "success", Some(&format!("memory={id}")))
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    tx.commit().await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "memory save failed"))?;
    Ok((StatusCode::CREATED, Json(AyraMemoryEntry {
        id,
        content: content.to_owned(),
        category: req.category,
        project_id: req.project_id,
        created_at: timestamp,
    })))
}

async fn delete_memory(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<serde_json::Value>), (StatusCode, Json<ApiError>)> {
    let actor = auth::require_admin(&state, &headers).await?;
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    let mut tx = state.db.begin().await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let result = sqlx::query("DELETE FROM ayra_memories WHERE id=? AND owner_email=?")
        .bind(&id)
        .bind(&actor.email)
        .execute(&mut *tx)
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    if result.rows_affected() == 0 {
        return Err(api_error(StatusCode::NOT_FOUND, "memory not found"));
    }
    audit::record(&mut tx, "memory.deleted", Some(&actor.email), "success", Some(&format!("memory={id}")))
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    tx.commit().await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "memory deletion failed"))?;
    Ok((StatusCode::OK, Json(serde_json::json!({"status":"deleted","id":id}))))
}

async fn batch_tasks(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
    Json(req): Json<BatchDevelopmentTaskRequest>,
) -> Result<(StatusCode, Json<Vec<DevelopmentTaskEntry>>), (StatusCode, Json<ApiError>)> {
    let actor = auth::require_admin(&state, &headers).await?;
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    let exists: bool = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM projects WHERE id=? AND owner_email=?",
    )
    .bind(&project_id).bind(&actor.email).fetch_one(&state.db).await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))? > 0;
    if !exists {
        return Err(api_error(StatusCode::NOT_FOUND, "project not found"));
    }
    if req.tasks.is_empty() || req.tasks.len() > 500 {
        return Err(api_error(StatusCode::BAD_REQUEST, "batch must contain 1-500 tasks"));
    }

    let scheduled_at = Utc::now();
    let mut validated = Vec::with_capacity(req.tasks.len());
    for (index, item) in req.tasks.into_iter().enumerate() {
        let title = item.title.trim();
        if title.is_empty() {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                &format!("tasks[{}].title is required", index + 1),
            ));
        }
        if title.len() > 500 {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                &format!("tasks[{}].title must be at most 500 characters", index + 1),
            ));
        }
        let scheduled_for = item.scheduled_for.as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if scheduled_for.is_some_and(|value| NaiveTime::parse_from_str(value, "%H:%M").is_err()) {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                &format!("tasks[{}].scheduled_for must use HH:MM format", index + 1),
            ));
        }
        validated.push((
            title.to_owned(),
            item.description.as_deref().map(str::trim)
                .filter(|value| !value.is_empty())
                .map(|value| value.chars().take(4000).collect::<String>()),
            task_runner::normalize_scheduled_for(scheduled_for, scheduled_at),
        ));
    }

    let mut tx = state.db.begin().await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    let mut rows = Vec::with_capacity(validated.len());
    for (title, description, scheduled_for) in validated {
        let id = Uuid::new_v4().to_string();
        let timestamp = now();
        sqlx::query("INSERT INTO tasks(id,project_id,title,description,status,note,scheduled_for,created_by,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?)")
            .bind(&id).bind(&project_id).bind(&title).bind(description.as_deref()).bind("queued")
            .bind("Queued for AYRA task runner.").bind(scheduled_for.as_deref()).bind(&actor.email)
            .bind(&timestamp).bind(&timestamp).execute(&mut *tx).await
            .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
        rows.push(DevelopmentTaskEntry {
            id, project_id: project_id.clone(), title, description, status: "queued".to_owned(),
            note: Some("Queued for AYRA task runner.".to_owned()), scheduled_for,
            started_at: None, completed_at: None, retries: 0,
            created_at: timestamp.clone(), updated_at: timestamp,
        });
    }
    audit::record(
        &mut tx,
        "task.batch_queued",
        Some(&actor.email),
        "success",
        Some(&format!("project={project_id} count={}", rows.len())),
    )
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audit log write failed"))?;
    tx.commit().await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "task batch save failed"))?;
    Ok((StatusCode::CREATED, Json(rows)))
}


const WHISPER_TINY_MODEL: &str = "/var/lib/ayraai/models/whisper/ggml-tiny.bin";
const KOKORO_MODEL_DIR: &str = "/var/lib/ayraai/models/kokoro";
const KOKORO_REQUIRED_FILES: [&str; 3] = ["config.json", "kokoro-v1_0.pth", "voices/af_heart.pt"];
const STT_ENGINE: &str = "local_transcribe-rs_whisper-tiny";
const TTS_ENGINE: &str = "local_any-tts_kokoro-82m";
fn kokoro_model_paths() -> Vec<std::path::PathBuf> {
    KOKORO_REQUIRED_FILES.iter().map(|file| std::path::Path::new(KOKORO_MODEL_DIR).join(*file)).collect()
}
fn model_readiness(paths: &[std::path::PathBuf]) -> String {
    for path in paths {
        match std::fs::metadata(path) {
            Ok(metadata) if metadata.is_file() && metadata.len() > 0 => {}
            Ok(_) => return format!("unavailable (model file is not a non-empty file: {})", path.display()),
            Err(error) => return format!("unavailable (cannot read model file {}: {error})", path.display()),
        }
    }
    "ready".to_owned()
}
async fn voice_stt(
    State(state): State<AppState>, headers: HeaderMap, body: Bytes,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    if body.len() > 25 * 1024 * 1024 {
        return Err(api_error(StatusCode::PAYLOAD_TOO_LARGE, "audio exceeds 25 MB"));
    }

    let model_path = WHISPER_TINY_MODEL;
    if !std::path::Path::new(model_path).exists() {
        return Err(api_error(StatusCode::NOT_IMPLEMENTED, "local STT model not installed"));
    }

    let id = Uuid::new_v4().to_string();
    let tmp_dir = std::path::PathBuf::from("/var/lib/ayraai/tmp");
    let _ = tokio::fs::create_dir_all(&tmp_dir).await;
    let input = tmp_dir.join(format!("ayra-stt-{id}.input"));
    let wav = tmp_dir.join(format!("ayra-stt-{id}.wav"));
    tokio::fs::write(&input, &body).await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "could not store audio"))?;

    let start = std::time::Instant::now();
    let convert = tokio::process::Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-i"])
        .arg(&input)
        .args(["-ar", "16000", "-ac", "1", "-c:a", "pcm_s16le"])
        .arg(&wav)
        .output()
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "ffmpeg unavailable"))?;
    if !convert.status.success() {
        let _ = tokio::fs::remove_file(&input).await;
        return Err(api_error(StatusCode::UNPROCESSABLE_ENTITY, "invalid or unsupported audio"));
    }

    let wav_for_decode = wav.clone();
    let samples = tokio::task::spawn_blocking(move || -> Result<Vec<f32>, String> {
        let reader = hound::WavReader::open(&wav_for_decode).map_err(|e| e.to_string())?;
        let spec = reader.spec();
        if spec.sample_rate != 16000 || spec.channels != 1 || spec.bits_per_sample != 16 {
            return Err("converted WAV must be 16 kHz mono PCM16".to_owned());
        }
        reader.into_samples::<i16>()
            .map(|sample| sample.map(|value| value as f32 / 32768.0).map_err(|e| e.to_string()))
            .collect::<Result<Vec<f32>, String>>()
    }).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "audio decode task failed"))?
      .map_err(|error| api_error(StatusCode::BAD_REQUEST, &error))?;

    static WHISPER: OnceLock<Mutex<transcribe_rs::whisper_cpp::WhisperEngine>> = OnceLock::new();
    let engine = WHISPER.get_or_init(|| {
        let params = transcribe_rs::whisper_cpp::WhisperLoadParams {
            use_gpu: false,
            flash_attn: false,
            gpu_device: transcribe_rs::GPU_DEVICE_AUTO,
        };
        Mutex::new(transcribe_rs::whisper_cpp::WhisperEngine::load_with_params(
            std::path::Path::new(model_path), params,
        ).expect("validated Whisper tiny model load"))
    });
    let mut engine = engine.lock().await;
    use transcribe_rs::SpeechModel;
    let result = engine.transcribe(&samples, &transcribe_rs::TranscribeOptions {
        language: None,
        translate: false,
        leading_silence_ms: Some(0),
        trailing_silence_ms: Some(0),
    }).map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, &format!("local STT failed: {e}")))?;

    let _ = tokio::fs::remove_file(&input).await;
    let _ = tokio::fs::remove_file(&wav).await;
    Ok(Json(serde_json::json!({
        "text": result.text.trim(),
        "lang": "auto",
        "engine": "local_transcribe-rs_whisper-tiny",
        "duration_ms": start.elapsed().as_millis()
    })))
}


#[derive(Debug, serde::Deserialize)]
struct VoiceTtsRequest {
    text: String,
    lang: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct RhubarbMouthCue {
    start: f64,
    end: f64,
    value: String,
}

#[derive(Debug, Deserialize)]
struct RhubarbOutput {
    #[serde(rename = "mouthCues")]
    mouth_cues: Vec<RhubarbMouthCue>,
}

#[derive(Debug, Serialize)]
struct VoiceTtsLipsyncResponse {
    audio_base64: String,
    mouth_cues: Vec<RhubarbMouthCue>,
    engine: &'static str,
}

fn valid_rhubarb_cues(cues: &[RhubarbMouthCue]) -> bool {
    !cues.is_empty()
        && cues.len() <= 10_000
        && cues.iter().all(|cue| {
            cue.start.is_finite()
                && cue.end.is_finite()
                && cue.start >= 0.0
                && cue.end > cue.start
                && matches!(cue.value.as_str(), "A" | "B" | "C" | "D" | "E" | "F" | "X")
        })
}

async fn synthesize_local_kokoro(
    text: String,
    lang: String,
) -> Result<Vec<u8>, (StatusCode, Json<ApiError>)> {
    static KOKORO: OnceLock<Box<dyn any_tts::TtsModel>> = OnceLock::new();
    let model = KOKORO.get_or_init(|| {
        let config = any_tts::TtsConfig::new(any_tts::ModelType::Kokoro)
            .with_model_path(KOKORO_MODEL_DIR)
            .with_device(any_tts::DeviceSelection::Cpu)
            .with_dtype(any_tts::DType::F32);
        any_tts::load_model(config).expect("validated Kokoro-82M model load")
    });
    let is_hindi = lang.trim().starts_with("hi");
    let synth = tokio::task::spawn_blocking(move || {
        let request = any_tts::SynthesisRequest::new(text)
            .with_language(if is_hindi { "hi" } else { "en" })
            .with_voice("af_heart");
        model.synthesize(&request).map_err(|error| error.to_string())
    })
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "TTS task failed"))?
    .map_err(|error| {
        tracing::error!(reason = %error, "local Kokoro synthesis failed");
        api_error(StatusCode::INTERNAL_SERVER_ERROR, "local TTS failed")
    })?;
    Ok(synth.get_wav())
}

async fn rhubarb_mouth_cues(
    wav: &[u8],
    text: &str,
    lang: &str,
) -> Result<Vec<RhubarbMouthCue>, (StatusCode, Json<ApiError>)> {
    let mut audio_file = tempfile::Builder::new()
        .prefix("ayra-rhubarb-")
        .suffix(".wav")
        .tempfile()
        .map_err(|error| {
            tracing::error!(reason = %error, "could not create private Rhubarb input");
            api_error(StatusCode::INTERNAL_SERVER_ERROR, "offline lip-sync input unavailable")
        })?;
    audio_file.write_all(wav).map_err(|error| {
        tracing::error!(reason = %error, "could not write private Rhubarb audio");
        api_error(StatusCode::INTERNAL_SERVER_ERROR, "offline lip-sync audio unavailable")
    })?;

    let mut dialog_file = tempfile::Builder::new()
        .prefix("ayra-rhubarb-")
        .suffix(".txt")
        .tempfile()
        .map_err(|error| {
            tracing::error!(reason = %error, "could not create private Rhubarb dialog");
            api_error(StatusCode::INTERNAL_SERVER_ERROR, "offline lip-sync dialog unavailable")
        })?;
    dialog_file.write_all(text.as_bytes()).map_err(|error| {
        tracing::error!(reason = %error, "could not write private Rhubarb dialog");
        api_error(StatusCode::INTERNAL_SERVER_ERROR, "offline lip-sync dialog unavailable")
    })?;

    let recognizer = if lang.trim().starts_with("hi") {
        "phonetic"
    } else {
        "pocketSphinx"
    };
    let output = tokio::process::Command::new(RHUBARB_EXECUTABLE)
        .current_dir(RHUBARB_HOME)
        .args(["-r", recognizer, "--extendedShapes", "X", "-f", "json", "-d"])
        .arg(dialog_file.path())
        .arg(audio_file.path())
        .output()
        .await
        .map_err(|error| {
            tracing::error!(reason = %error, "offline Rhubarb process could not start");
            api_error(StatusCode::SERVICE_UNAVAILABLE, "offline lip-sync engine unavailable")
        })?;
    if !output.status.success() {
        tracing::error!(status = ?output.status.code(), "offline Rhubarb processing failed");
        return Err(api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "offline lip-sync processing failed",
        ));
    }

    let result: RhubarbOutput = serde_json::from_slice(&output.stdout).map_err(|error| {
        tracing::error!(reason = %error, "offline Rhubarb output was invalid");
        api_error(StatusCode::INTERNAL_SERVER_ERROR, "offline lip-sync output invalid")
    })?;
    if !valid_rhubarb_cues(&result.mouth_cues) {
        return Err(api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "offline lip-sync returned invalid mouth cues",
        ));
    }
    Ok(result.mouth_cues)
}

async fn voice_tts(
    State(state): State<AppState>, headers: HeaderMap, Json(req): Json<VoiceTtsRequest>,
) -> Result<Response, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    let text = req.text.trim();
    if text.is_empty() || text.len() > 4000 {
        return Err(api_error(StatusCode::BAD_REQUEST, "text must be 1-4000 characters"));
    }
    let lang = req.lang.unwrap_or_else(|| "en".to_owned());
    let wav = synthesize_local_kokoro(text.to_owned(), lang).await?;
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "audio/wav")
        .header("x-ayra-tts-engine", "local_any-tts_kokoro-82m")
        .body(Body::from(wav))
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "could not create audio response"))
}

async fn voice_tts_with_lipsync(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<VoiceTtsRequest>,
) -> Result<Json<VoiceTtsLipsyncResponse>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    if !auth::validate_csrf(&headers) {
        return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token"));
    }
    let text = req.text.trim();
    if text.is_empty() || text.len() > 4000 {
        return Err(api_error(StatusCode::BAD_REQUEST, "text must be 1-4000 characters"));
    }
    let lang = req.lang.unwrap_or_else(|| "en".to_owned());
    let wav = synthesize_local_kokoro(text.to_owned(), lang.clone()).await?;
    let mouth_cues = rhubarb_mouth_cues(&wav, text, &lang).await?;
    Ok(Json(VoiceTtsLipsyncResponse {
        audio_base64: STANDARD.encode(wav),
        mouth_cues,
        engine: "local_any-tts_kokoro-82m+rhubarb-lip-sync-1.14.0",
    }))
}

async fn voice_status(
    State(state): State<AppState>, headers: HeaderMap,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let stt_readiness = model_readiness(&[std::path::PathBuf::from(WHISPER_TINY_MODEL)]);
    let tts_readiness = model_readiness(&kokoro_model_paths());
    let lipsync_readiness = if std::path::Path::new(RHUBARB_EXECUTABLE).is_file() {
        "ready"
    } else {
        "unavailable (Rhubarb binary missing)"
    };
    let stt = if stt_readiness == "ready" { STT_ENGINE } else { stt_readiness.as_str() };
    let tts = if tts_readiness == "ready" { TTS_ENGINE } else { tts_readiness.as_str() };
    let llm = crate::ayra::llm_runtime_status().await;
    let note = format!(
        "Local Marian OPUS-MT translation with oneDNN (CTranslate2 selects runtime compute type; {}); Whisper tiny: {}; Kokoro-82M: {}; offline Rhubarb lip-sync: {}",
        crate::ayra::TRANSLATION_LICENSE_NOTE, stt_readiness, tts_readiness, lipsync_readiness,
    );
    Ok(Json(serde_json::json!({
        "stt": stt,
        "tts": tts,
        "backend_stt": stt,
        "backend_tts": tts,
        "stt_readiness": stt_readiness,
        "tts_readiness": tts_readiness,
        "lipsync_readiness": lipsync_readiness,
        "translate": crate::ayra::translation_engine_status(),
        "translate_license": crate::ayra::TRANSLATION_LICENSE_NOTE,
        "llm_runtime": llm,
        "voice_listen": "browser_web_speech",
        "voice_speak": "local_kokoro_rhubarb_viseme_sprites",
        "fallback_stt": "browser_web_speech",
        "fallback_tts": "none",
        "note": note
    })))
}

fn kaggle_status_payload(env_username: bool, env_key: bool, vault_entry: bool) -> serde_json::Value {
    let configured = (env_username && env_key) || vault_entry;
    let (status, credential_source) = if env_username && env_key && vault_entry {
        ("credentials configured; connectivity not checked", "environment_and_encrypted_key_vault")
    } else if env_username && env_key {
        ("credentials configured; connectivity not checked", "environment")
    } else if vault_entry {
        ("credentials stored; connectivity not checked", "encrypted_key_vault")
    } else {
        ("not configured", "none")
    };
    serde_json::json!({
        "integration": "kaggle",
        "configured": configured,
        "status": status,
        "credential_source": credential_source,
        "connectivity": "not_checked",
        "read_only": true,
        "credentials_returned": false,
        "note": "This endpoint only reports configuration and never transmits or returns credential values."
    })
}

async fn kaggle_status(
    State(state): State<AppState>, headers: HeaderMap,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<ApiError>)> {
    let actor = auth::require_admin(&state, &headers).await?;
    let env_username = std::env::var("KAGGLE_USERNAME").ok().is_some_and(|value| !value.trim().is_empty());
    let env_key = std::env::var("KAGGLE_KEY").ok().is_some_and(|value| !value.trim().is_empty());
    let vault_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM ayra_keys WHERE owner_email=? AND lower(label) LIKE '%kaggle%'",
    ).bind(&actor.email).fetch_one(&state.db).await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "Kaggle configuration status unavailable"))?;
    Ok(Json(kaggle_status_payload(env_username, env_key, vault_count > 0)))
}

pub fn router(state:AppState)->Router{
 Router::new()
 .route("/api/development/keys",get(list_keys).post(create_key))
 .route("/api/development/keys/{id}",delete(delete_key))
 .route("/api/development/keys/{id}/reveal",get(reveal_key))
 .route("/api/development/memory",get(list_memory).post(create_memory))
 .route("/api/development/memory/{id}",delete(delete_memory))
 .route("/api/development/projects/{project_id}/tasks/batch",post(batch_tasks))
 .route("/api/development/integrations/kaggle/status",get(kaggle_status))
 .route("/api/development/voice/status",get(voice_status))
 .route("/api/development/voice/stt",post(voice_stt))
 .route("/api/development/voice/tts",post(voice_tts))
 .route("/api/development/voice/tts/lipsync",post(voice_tts_with_lipsync))
 .with_state(state)

}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app, db, state::AppState};
    use axum::body::{to_bytes, Body};
    use axum::http::{Method, Request};
    use std::{collections::HashMap, sync::Arc};
    use tempfile::TempDir;
    use tokio::sync::Mutex;
    use tower::ServiceExt;

    static VAULT_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    async fn test_state(root: &TempDir) -> AppState { let db=db::connect(root.path().join("test.db").to_str().unwrap()).await.unwrap(); db::migrate(&db).await.unwrap(); AppState{db,bootstrap_token:None,login_attempts:Arc::new(Mutex::new(HashMap::new()))} }
    async fn seed_owner(state:&AppState,email:&str)->String { let id=Uuid::new_v4().to_string(); sqlx::query("INSERT INTO super_admins(id,email,password_hash,role,created_at) VALUES(?,?,?, ?,?)").bind(&id).bind(email).bind("test").bind("super_admin").bind(now()).execute(&state.db).await.unwrap(); let session=Uuid::new_v4().to_string(); sqlx::query("INSERT INTO sessions(id,admin_id,actor_kind,expires_at,created_at) VALUES(?,?,?,?,?)").bind(&session).bind(&id).bind("super_admin").bind("2099-01-01T00:00:00Z").bind(now()).execute(&state.db).await.unwrap(); session }
    fn request(method:Method,uri:&str,session:Option<&str>,csrf:bool,body:impl Into<Body>)->Request<Body>{let mut b=Request::builder().method(method.clone()).uri(uri);if method==Method::POST||method==Method::DELETE{b=b.header("content-type","application/json");}let mut cookies=Vec::new();if let Some(s)=session{cookies.push(format!("ayra_session={s}"));}if csrf{cookies.push("ayra_csrf=test-csrf".to_owned());b=b.header("x-csrf-token","test-csrf");}if !cookies.is_empty(){b=b.header("cookie",cookies.join("; "));}b.body(body.into()).unwrap()}

    #[tokio::test]
    async fn panel_keys_memory_and_batch_task_guards(){let _vault_lock=VAULT_ENV_LOCK.lock().unwrap();let previous_secret=std::env::var_os("AYRA_VAULT_SECRET");unsafe{std::env::set_var("AYRA_VAULT_SECRET","test-only-vault-secret");}let root=tempfile::tempdir().unwrap();let state=test_state(&root).await;let owner=seed_owner(&state,"owner@example.test").await;let other=seed_owner(&state,"other@example.test").await;let app=app::router(state.clone());
        let response=app.clone().oneshot(request(Method::POST,"/api/development/projects",Some(&owner),true,Body::from(r#"{"name":"Panel Project"}"#))).await.unwrap();assert_eq!(response.status(),StatusCode::CREATED);let project:ayraai_shared::DevelopmentProjectEntry=serde_json::from_slice(&to_bytes(response.into_body(),1_048_576).await.unwrap()).unwrap();
        let response=app.clone().oneshot(request(Method::POST,"/api/development/keys",Some(&owner),true,Body::from(r#"{"label":"Social","key_type":"social","url":"https://example.test","username":"boss","password":"secret-value","project_id":null}"#))).await.unwrap();assert_eq!(response.status(),StatusCode::CREATED);let key:AyraKeyEntry=serde_json::from_slice(&to_bytes(response.into_body(),1_048_576).await.unwrap()).unwrap();assert_eq!(key.password_masked,"••••••");
        let response=app.clone().oneshot(request(Method::GET,"/api/development/keys",Some(&owner),false,Body::empty())).await.unwrap();assert_eq!(response.status(),StatusCode::OK);let keys:Vec<AyraKeyEntry>=serde_json::from_slice(&to_bytes(response.into_body(),1_048_576).await.unwrap()).unwrap();assert_eq!(keys.len(),1);assert_eq!(keys[0].password_masked,"••••••");
        let response=app.clone().oneshot(request(Method::GET,&format!("/api/development/keys/{}/reveal",key.id),Some(&owner),true,Body::empty())).await.unwrap();assert_eq!(response.status(),StatusCode::OK);let reveal:AyraKeyReveal=serde_json::from_slice(&to_bytes(response.into_body(),1_048_576).await.unwrap()).unwrap();assert_eq!(reveal.password,"secret-value");
        let response=app.clone().oneshot(request(Method::POST,"/api/development/memory",Some(&owner),true,Body::from(r#"{"content":"Remember this","category":"context","project_id":null}"#))).await.unwrap();assert_eq!(response.status(),StatusCode::CREATED);let memory:AyraMemoryEntry=serde_json::from_slice(&to_bytes(response.into_body(),1_048_576).await.unwrap()).unwrap();
        let response=app.clone().oneshot(request(Method::GET,"/api/development/memory?limit=10&offset=0",Some(&owner),false,Body::empty())).await.unwrap();assert_eq!(response.status(),StatusCode::OK);let memories:Vec<AyraMemoryEntry>=serde_json::from_slice(&to_bytes(response.into_body(),1_048_576).await.unwrap()).unwrap();assert_eq!(memories.len(),1);
        let invalid_batch=r#"{"tasks":[{"title":"First"},{"title":" "},{"title":"Third"}]}"#;let response=app.clone().oneshot(request(Method::POST,&format!("/api/development/projects/{}/tasks/batch",project.id),Some(&owner),true,Body::from(invalid_batch))).await.unwrap();assert_eq!(response.status(),StatusCode::BAD_REQUEST);let invalid:ApiError=serde_json::from_slice(&to_bytes(response.into_body(),1_048_576).await.unwrap()).unwrap();assert_eq!(invalid.error,"tasks[2].title is required");let task_count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM tasks WHERE project_id=?").bind(&project.id).fetch_one(&state.db).await.unwrap();assert_eq!(task_count,0);
        let batch=format!(r#"{{"tasks":[{{"title":"Task 1"}},{{"title":"Task 2"}},{{"title":"Task 3","scheduled_for":"09:00"}}]}}"#);let response=app.clone().oneshot(request(Method::POST,&format!("/api/development/projects/{}/tasks/batch",project.id),Some(&owner),true,Body::from(batch))).await.unwrap();assert_eq!(response.status(),StatusCode::CREATED);let tasks:Vec<DevelopmentTaskEntry>=serde_json::from_slice(&to_bytes(response.into_body(),1_048_576).await.unwrap()).unwrap();assert_eq!(tasks.len(),3);assert!(tasks.iter().all(|t|t.status=="queued"&&t.note.as_deref().unwrap_or_default().contains("task runner")));
        let response=app.clone().oneshot(request(Method::DELETE,&format!("/api/development/memory/{}",memory.id),Some(&owner),true,Body::empty())).await.unwrap();assert_eq!(response.status(),StatusCode::OK);
        let response=app.clone().oneshot(request(Method::DELETE,&format!("/api/development/keys/{}",key.id),Some(&owner),true,Body::empty())).await.unwrap();assert_eq!(response.status(),StatusCode::OK);
        let response=app.clone().oneshot(request(Method::GET,"/api/development/keys",Some(&other),false,Body::empty())).await.unwrap();assert_eq!(response.status(),StatusCode::OK);let keys:Vec<AyraKeyEntry>=serde_json::from_slice(&to_bytes(response.into_body(),1_048_576).await.unwrap()).unwrap();assert!(keys.is_empty());
        let response=app.clone().oneshot(request(Method::POST,"/api/development/keys",Some(&owner),false,Body::from(r#"{"label":"X","key_type":"other","password":"x"}"#))).await.unwrap();assert_eq!(response.status(),StatusCode::FORBIDDEN);
        match previous_secret{Some(secret)=>unsafe{std::env::set_var("AYRA_VAULT_SECRET",secret)},None=>unsafe{std::env::remove_var("AYRA_VAULT_SECRET")}}
    }

    #[tokio::test]
    async fn missing_vault_secret_returns_honest_service_unavailable() {
        let _vault_lock = VAULT_ENV_LOCK.lock().unwrap();
        let previous_secret = std::env::var_os("AYRA_VAULT_SECRET");
        unsafe {
            std::env::remove_var("AYRA_VAULT_SECRET");
        }
        let root = tempfile::tempdir().unwrap();
        let state = test_state(&root).await;
        let owner = seed_owner(&state, "owner@example.test").await;
        let response = app::router(state.clone())
            .oneshot(request(
                Method::POST,
                "/api/development/keys",
                Some(&owner),
                true,
                Body::from(
                    r#"{"label":"Test","key_type":"other","password":"not-a-real-secret"}"#,
                ),
            ))
            .await
            .unwrap();
        let status = response.status();
        let body: ApiError =
            serde_json::from_slice(&to_bytes(response.into_body(), 1_048_576).await.unwrap())
                .unwrap();
        match previous_secret {
            Some(secret) => unsafe { std::env::set_var("AYRA_VAULT_SECRET", secret) },
            None => unsafe { std::env::remove_var("AYRA_VAULT_SECRET") },
        }
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            body.error,
            "Key Vault disabled — AYRA_VAULT_SECRET not configured in /etc/ayraai/backend.env"
        );
    }

    #[tokio::test]
    async fn voice_status_reports_translation_license_and_preserves_voice_engines() {
        let root = tempfile::tempdir().unwrap();
        let state = test_state(&root).await;
        let owner = seed_owner(&state, "owner@example.test").await;
        let response = app::router(state).oneshot(request(Method::GET, "/api/development/voice/status", Some(&owner), false, Body::empty())).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let status: serde_json::Value = serde_json::from_slice(&to_bytes(response.into_body(), 1_048_576).await.unwrap()).unwrap();
        assert_eq!(status["translate"].as_str(), Some(crate::ayra::translation_engine_status()));
        assert_eq!(status["translate_license"].as_str(), Some(crate::ayra::TRANSLATION_LICENSE_NOTE));
        assert_eq!(status["stt_readiness"], model_readiness(&[std::path::PathBuf::from(WHISPER_TINY_MODEL)]));
        assert_eq!(status["tts_readiness"], model_readiness(&kokoro_model_paths()));
        assert_eq!(status["stt"], status["backend_stt"]);
        assert_eq!(status["tts"], status["backend_tts"]);
        assert_eq!(status["fallback_stt"], "browser_web_speech");
        assert_eq!(status["fallback_tts"], "none");
        assert_eq!(status["voice_speak"], "local_kokoro_rhubarb_viseme_sprites");
        assert_eq!(
            status["lipsync_readiness"],
            if std::path::Path::new(RHUBARB_EXECUTABLE).is_file() {
                "ready"
            } else {
                "unavailable (Rhubarb binary missing)"
            }
        );
        assert!(!status.to_string().contains("NLLB"));
    }

    #[test]
    fn model_readiness_requires_all_nonempty_files() {
        let root = tempfile::tempdir().unwrap();
        let files = vec![root.path().join("model.bin"), root.path().join("voice.pt")];
        assert!(model_readiness(&files).starts_with("unavailable ("));
        std::fs::write(&files[0], b"model").unwrap();
        std::fs::write(&files[1], b"voice").unwrap();
        assert_eq!(model_readiness(&files), "ready");
        std::fs::write(&files[1], b"").unwrap();
        assert!(model_readiness(&files).contains("non-empty file"));
    }

    #[test]
    fn rhubarb_cues_reject_empty_invalid_and_non_finite_data() {
        assert!(!valid_rhubarb_cues(&[]));
        assert!(valid_rhubarb_cues(&[
            RhubarbMouthCue { start: 0.0, end: 0.12, value: "X".to_owned() },
            RhubarbMouthCue { start: 0.12, end: 0.4, value: "D".to_owned() },
        ]));
        assert!(!valid_rhubarb_cues(&[
            RhubarbMouthCue { start: 0.0, end: f64::NAN, value: "D".to_owned() },
        ]));
        assert!(!valid_rhubarb_cues(&[
            RhubarbMouthCue { start: 0.0, end: 1.0, value: "invalid".to_owned() },
        ]));
    }

    #[tokio::test]
    async fn lipsync_endpoint_requires_admin_session_and_csrf() {
        let root = tempfile::tempdir().unwrap();
        let state = test_state(&root).await;
        let body = r#"{"text":"Hello","lang":"en"}"#;
        let unauthenticated = app::router(state.clone())
            .oneshot(request(Method::POST, "/api/development/voice/tts/lipsync", None, true, body))
            .await
            .unwrap();
        assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);

        let owner = seed_owner(&state, "owner@example.test").await;
        let missing_csrf = app::router(state)
            .oneshot(request(Method::POST, "/api/development/voice/tts/lipsync", Some(&owner), false, body))
            .await
            .unwrap();
        assert_eq!(missing_csrf.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn kaggle_status_is_honest_without_credentials() {
        let status = kaggle_status_payload(false, false, false);
        assert_eq!(status["status"], "not configured");
        assert_eq!(status["configured"], false);
        assert_eq!(status["credential_source"], "none");
        assert_eq!(status["connectivity"], "not_checked");
        assert_eq!(status["read_only"], true);
        assert_eq!(status["credentials_returned"], false);
        assert_eq!(kaggle_status_payload(true, true, false)["configured"], true);        assert_eq!(kaggle_status_payload(true, true, false)["connectivity"], "not_checked");
        assert_eq!(kaggle_status_payload(false, false, true)["configured"], true);
        assert_eq!(kaggle_status_payload(true, false, false)["configured"], false);
    }

}