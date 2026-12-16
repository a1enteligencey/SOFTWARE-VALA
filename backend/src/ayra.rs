use crate::{auth, state::AppState};
use axum::{extract::{Path, State}, http::{HeaderMap, StatusCode}, response::IntoResponse, routing::{get, post}, Json, Router};
use ayraai_shared::{ApiError, AyraMessageEntry, AyraMessageRequest, AyraMessageResponse, AyraStatusResponse, TranslationRequest, TranslationResponse};
use chrono::Utc;
use sqlx::FromRow;
use ct2rs::tokenizers::sentencepiece::Tokenizer;
use ct2rs::{Config, TranslationOptions, Translator};
use std::sync::{Mutex, OnceLock};
use uuid::Uuid;

const HINDI: &str = "hi";
const ENGLISH: &str = "en";
pub(crate) const TRANSLATION_ENGINE: &str = "offline_opus_mt_marian_int16_dnnl";
pub(crate) const TRANSLATION_LICENSE_NOTE: &str = "Apache-2.0 (commercial-safe)";
const EN_HI_MODEL_PATH: &str = "/var/lib/ayraai/models/opus-mt-int16/en-hi";
const HI_EN_MODEL_PATH: &str = "/var/lib/ayraai/models/opus-mt-int16/hi-en";

type MarianTranslator = Translator<Tokenizer>;
static EN_HI_TRANSLATOR: OnceLock<Mutex<Option<MarianTranslator>>> = OnceLock::new();
static HI_EN_TRANSLATOR: OnceLock<Mutex<Option<MarianTranslator>>> = OnceLock::new();

pub(crate) fn translation_engine_status() -> &'static str {
    let model_files_present = |path: &str| {
        ["model.bin", "shared_vocabulary.json", "source.spm", "target.spm"]
            .iter()
            .all(|file| std::path::Path::new(path).join(file).is_file())
    };
    if model_files_present(EN_HI_MODEL_PATH) && model_files_present(HI_EN_MODEL_PATH) {
        TRANSLATION_ENGINE
    } else {
        "unavailable (local Marian INT16 model files missing)"
    }
}

fn translator_cache(source: &str, target: &str) -> Result<(&'static str, &'static Mutex<Option<MarianTranslator>>), String> {
    match (source, target) {
        (HINDI, ENGLISH) => Ok((HI_EN_MODEL_PATH, HI_EN_TRANSLATOR.get_or_init(|| Mutex::new(None)))),
        (ENGLISH, HINDI) => Ok((EN_HI_MODEL_PATH, EN_HI_TRANSLATOR.get_or_init(|| Mutex::new(None)))),
        _ => Err(format!("unsupported offline translation direction: {source}->{target}")),
    }
}

#[derive(Debug)]
struct OfflineTranslation {
    text: String,
    used_phrase_map: bool,
    had_unknown_tokens: bool,
}

fn high_confidence_phrase(text: &str, source: &str, target: &str) -> Option<&'static str> {
    let text = text.trim();
    if source == HINDI && target == ENGLISH {
        match text {
            "नमस्ते" => Some("Hello"),
            "नमस्ते, आप कैसे हैं?" => Some("Hello, how are you?"),
            "मेरा नाम" => Some("My name"),
            "प्रोजेक्ट तैयार है" => Some("The project is ready"),
            "फ़ाइल अपलोड करो" => Some("Upload the file"),
            "टास्क जोड़ो" => Some("Add a task"),
            "जांच करो" => Some("Check"),
            "यह ठीक है" => Some("This is fine"),
            "धन्यवाद" => Some("Thank you"),
            "हाँ" => Some("Yes"),
            "नहीं" => Some("No"),
            "ठीक है" => Some("Okay"),
            "कैसे हैं?" => Some("How are you?"),
            _ => None,
        }
    } else if source == ENGLISH && target == HINDI {
        if text.eq_ignore_ascii_case("hello") { Some("नमस्ते") }
        else if text.eq_ignore_ascii_case("how are you?") { Some("आप कैसे हैं?") }
        else if text.eq_ignore_ascii_case("my name is ayra") { Some("मेरा नाम AYRA है") }
        else if text.eq_ignore_ascii_case("the project is ready") { Some("प्रोजेक्ट तैयार है") }
        else if text.eq_ignore_ascii_case("upload the file") { Some("फ़ाइल अपलोड करो") }
        else if text.eq_ignore_ascii_case("add a task") { Some("टास्क जोड़ो") }
        else if text.eq_ignore_ascii_case("please verify") { Some("कृपया जांच करें") }
        else if text.eq_ignore_ascii_case("this is fine") { Some("यह ठीक है") }
        else if text.eq_ignore_ascii_case("thank you") { Some("धन्यवाद") }
        else if text.eq_ignore_ascii_case("yes") { Some("हाँ") }
        else if text.eq_ignore_ascii_case("no") { Some("नहीं") }
        else if text.eq_ignore_ascii_case("okay") { Some("ठीक है") }
        else if text.eq_ignore_ascii_case("my name") { Some("मेरा नाम") }
        else { None }
    } else {
        None
    }
}

fn clean_translation_output(raw: &str, source_text: &str, source: &str, target: &str) -> Result<OfflineTranslation, String> {
    let had_unknown_tokens = raw.contains("<unk>");
    let translated = raw.replace("<unk>", " ").split_whitespace().collect::<Vec<_>>().join(" ");
    if translated.is_empty() {
        return Err("translation uncertain: offline model returned no usable text".to_owned());
    }
    if source != target && translated.eq_ignore_ascii_case(source_text.trim()) {
        return Err("translation uncertain: offline model returned unchanged source text".to_owned());
    }
    let words = translated.split_whitespace().collect::<Vec<_>>();
    if words.len() >= 3 && words.windows(2).all(|pair| pair[0].eq_ignore_ascii_case(pair[1])) {
        return Err("translation uncertain: offline model returned repeated text".to_owned());
    }
    Ok(OfflineTranslation { text: translated, used_phrase_map: false, had_unknown_tokens })
}

async fn translate_with_marian(text: &str, source: &str, target: &str) -> Result<String, String> {
    let (model_path, cache) = translator_cache(source, target)?;
    let text = text.to_owned();
    tokio::task::spawn_blocking(move || {
        let mut cached = cache.lock().map_err(|_| "Marian translator cache lock poisoned".to_owned())?;
        if cached.is_none() {
            let tokenizer = Tokenizer::new(model_path).map_err(|error| error.to_string())?;
            *cached = Some(Translator::with_tokenizer(model_path, tokenizer, &Config::default()).map_err(|error| error.to_string())?);
        }
        let translator = cached.as_ref().ok_or_else(|| "Marian translator initialization failed".to_owned())?;
        let output = translator.translate_batch(&[text.as_str()], &TranslationOptions::default(), None).map_err(|error| error.to_string())?;
        output.into_iter().next().map(|(translation, _)| translation).ok_or_else(|| "Marian translator returned no output".to_owned())
    }).await.map_err(|error| format!("translation worker failed: {error}"))?
}

async fn offline_translate(text: &str, source: &str, target: &str) -> Result<OfflineTranslation, String> {
    if let Some(value) = high_confidence_phrase(text, source, target) {
        return Ok(OfflineTranslation { text: value.to_owned(), used_phrase_map: true, had_unknown_tokens: false });
    }
    let raw = translate_with_marian(text, source, target).await?;
    clean_translation_output(&raw, text, source, target)
}

fn api_error(status: StatusCode, message: &str) -> (StatusCode, Json<ApiError>) {
    (status, Json(ApiError { error: message.to_owned() }))
}
fn now() -> String { Utc::now().to_rfc3339() }

#[derive(Debug, FromRow)]
struct AyraMessageRecord {
    id: String,
    project_id: String,
    input_mode: String,
    user_text: String,
    detected_lang: String,
    translated_text: String,
    reply_text: String,
    reply_lang: String,
    state: String,
    task_id: Option<String>,
    note: Option<String>,
    created_at: String,
}

fn capitalize(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn detect_language(text: &str) -> &'static str {
    if text.chars().any(|c| (0x0900..=0x097F).contains(&(c as u32))) { "hi" }
    else if text.chars().any(|c| c.is_ascii_alphabetic()) { "en" }
    else { "unknown" }
}

fn basic_translate(text: &str, target: &str) -> String {
    let dictionary = [
        ("hello", "नमस्ते"), ("namaste", "नमस्ते"), ("project", "प्रोजेक्ट"), ("verify", "जांचो"),
        ("upload", "अपलोड"), ("file", "फाइल"), ("zip", "ज़िप"), ("task", "टास्क"),
        ("test", "टेस्ट"), ("deploy", "डिप्लॉय"), ("status", "स्थिति"), ("start", "शुरू"),
        ("done", "पूरा"), ("error", "त्रुटि"), ("help", "मदद"), ("stop", "रोको"),
        ("check", "चेक"), ("build", "बिल्ड"), ("run", "चलाओ"), ("open", "खोलो"),
        ("save", "सेव"), ("ok", "ठीक"), ("नमस्ते", "hello"), ("प्रोजेक्ट", "project"),
        ("जांचो", "verify"), ("अपलोड", "upload"), ("फाइल", "file"), ("ज़िप", "zip"),
        ("टास्क", "task"), ("टेस्ट", "test"), ("डिप्लॉय", "deploy"), ("स्थिति", "status"),
        ("शुरू", "start"), ("पूरा", "done"), ("त्रुटि", "error"), ("मदद", "help"),
        ("रोको", "stop"), ("चेक", "check"), ("बिल्ड", "build"), ("चलाओ", "run"),
        ("खोलो", "open"), ("सेव", "save"), ("ठीक", "ok"),
    ];
    let mut output = text.to_owned();
    for (from, to) in dictionary {
        let from_is_hindi = from.chars().any(|c| ('\u{0900}'..='\u{097F}').contains(&c));
        if (target == "hi" && !from_is_hindi) || (target == "en" && from_is_hindi) {
            let folded = output.to_lowercase();
            if folded.contains(&from.to_lowercase()) {
                output = output.replace(from, to);
                output = output.replace(&from.to_ascii_uppercase(), to);
                output = output.replace(&capitalize(from), to);
            }
        }
    }
    output
}

async fn audit(state: &AppState, action: &str, actor: &str, details: Option<&str>) {
    let _ = sqlx::query("INSERT INTO audit_logs(id,action,actor_email,result,details,created_at) VALUES (?, ?, ?, 'success', ?, ?)")
        .bind(Uuid::new_v4().to_string()).bind(action).bind(actor).bind(details).bind(now()).execute(&state.db).await;
}

pub async fn translate(
    State(state): State<AppState>, headers: HeaderMap, Json(req): Json<TranslationRequest>,
) -> Result<Json<TranslationResponse>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    if !auth::validate_csrf(&headers) { return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token")); }
    if !matches!(req.target.as_str(), "hi" | "en") { return Err(api_error(StatusCode::BAD_REQUEST, "target must be hi or en")); }
    let text = req.text.trim();
    if text.is_empty() || text.len() > 2000 { return Err(api_error(StatusCode::BAD_REQUEST, "text must be 1-2000 characters")); }
    let detected = detect_language(text).to_owned();
    if detected == req.target { return Ok(Json(TranslationResponse { detected_lang: detected, translated_text: text.to_owned(), engine: TRANSLATION_ENGINE.to_owned(), note: "Input already matches target language; Apache-2.0 Marian engine configured".to_owned() })); }
    let (source, target) = if req.target == "hi" { (ENGLISH, HINDI) } else { (HINDI, ENGLISH) };
    let translated = match offline_translate(text, source, target).await {
        Ok(value) => value,
        Err(error) => return Err(api_error(StatusCode::SERVICE_UNAVAILABLE, &format!("{TRANSLATION_ENGINE} unavailable: {error}"))),
    };
    let note = if translated.used_phrase_map {
        "Offline verified exact-phrase translation; Apache-2.0 (commercial-safe), no cloud dependency"
    } else if translated.had_unknown_tokens {
        "Offline Marian OPUS-MT INT16 with oneDNN; Apache-2.0 (commercial-safe); unknown model tokens were removed from displayed text"
    } else {
        "Offline Marian OPUS-MT INT16 with oneDNN; Apache-2.0 (commercial-safe); no cloud dependency"
    };
    Ok(Json(TranslationResponse { detected_lang: detected, translated_text: translated.text, engine: TRANSLATION_ENGINE.to_owned(), note: note.to_owned() }))
}

async fn create_task_for_message(state: &AppState, project_id: &str, actor_email: &str, title: &str) -> Result<String, (StatusCode, Json<ApiError>)> {
    let id = Uuid::new_v4().to_string();
    let timestamp = now();
    sqlx::query("INSERT INTO tasks(id,project_id,title,description,status,note,created_by,created_at,updated_at) VALUES (?, ?, ?, NULL, 'queued', 'agent runtime not connected (Ollama unavailable)', ?, ?, ?)")
        .bind(&id).bind(project_id).bind(title).bind(actor_email).bind(&timestamp).bind(&timestamp).execute(&state.db).await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    audit(state, "task.queued", actor_email, Some(&format!("project={project_id} task={id} title={title}"))).await;
    Ok(id)
}

pub async fn create_message(
    State(state): State<AppState>, headers: HeaderMap, Path(project_id): Path<String>, Json(req): Json<AyraMessageRequest>,
) -> Result<(StatusCode, Json<AyraMessageResponse>), (StatusCode, Json<ApiError>)> {
    let actor = auth::require_admin(&state, &headers).await?;
    if !auth::validate_csrf(&headers) { return Err(api_error(StatusCode::FORBIDDEN, "invalid CSRF token")); }
    if !matches!(req.input_mode.as_str(), "text" | "voice") { return Err(api_error(StatusCode::BAD_REQUEST, "input_mode must be text or voice")); }
    let hint = req.language_hint.as_deref().unwrap_or("auto");
    if !matches!(hint, "auto" | "en" | "hi") { return Err(api_error(StatusCode::BAD_REQUEST, "language_hint must be auto, en or hi")); }
    let text = req.text.trim();
    if text.is_empty() || text.len() > 2000 { return Err(api_error(StatusCode::BAD_REQUEST, "text must be 1-2000 characters")); }
    let project_exists: bool = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM projects WHERE id=? AND owner_email=?")
        .bind(&project_id).bind(&actor.email).fetch_one(&state.db).await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))? > 0;
    if !project_exists { return Err(api_error(StatusCode::NOT_FOUND, "project not found")); }

    let detected = detect_language(text);
    let reply_lang = if hint == "auto" { detected } else { hint };
    let reply_lang = if reply_lang == "unknown" { "en" } else { reply_lang };
    let translated = if detected == "hi" {
        offline_translate(text, HINDI, ENGLISH).await
            .map_err(|error| api_error(StatusCode::SERVICE_UNAVAILABLE, &format!("{TRANSLATION_ENGINE} unavailable: {error}")))?.text
    } else {
        text.to_owned()
    };
    let title = translated.chars().take(500).collect::<String>();
    let task_id = create_task_for_message(&state, &project_id, &actor.email, &title).await?;
    let ollama_url = std::env::var("AYRA_OLLAMA_URL").unwrap_or_else(|_| "http://127.0.0.1:11434".to_owned());
    let model = std::env::var("AYRA_OLLAMA_MODEL").unwrap_or_else(|_| "qwen2.5:14b-instruct-q4_K_M".to_owned());
    let reply_lang_name = if reply_lang == "hi" { "Hindi" } else { "English" };
    let prompt = format!("You are AYRA, a polite and concise project assistant. Reply only in {}. Acknowledge this user request, state that a real task was queued, and note that the AI agent runtime is not connected. User request: {}", reply_lang_name, text);
    let payload = serde_json::json!({"model":model,"prompt":prompt,"stream":false});
    let mut reply_text = if reply_lang == "hi" {
        format!("समझ गया: {} — कार्य कतार में जोड़ दिया गया है। AI रनटाइम अभी कनेक्ट नहीं है (Ollama उपलब्ध नहीं)।", text)
    } else {
        format!("Understood: {} — task queued. AI runtime is not connected yet (Ollama unavailable).", translated)
    };
    let mut reply_engine_note = "fallback_template".to_owned();
    let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(30)).build();
    if let Ok(client) = client {
        if let Ok(response) = client.post(format!("{}/api/generate", ollama_url.trim_end_matches('/'))).json(&payload).send().await {
            if response.status().is_success() {
                if let Ok(value) = response.json::<serde_json::Value>().await {
                    if let Some(output) = value.get("response").and_then(|v| v.as_str()).map(str::trim).filter(|v| !v.is_empty()) {
                        reply_text = output.to_owned();
                        reply_engine_note = format!("ollama_qwen model={model}");
                    }
                }
            }
        }
    }
    let note = &reply_engine_note;
    let message_id = Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO ayra_messages(id,project_id,input_mode,user_text,detected_lang,translated_text,reply_text,reply_lang,state,task_id,note,created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'queued', ?, ?, ?)")
        .bind(&message_id).bind(&project_id).bind(&req.input_mode).bind(text).bind(detected).bind(&translated).bind(&reply_text).bind(reply_lang).bind(&task_id).bind(reply_engine_note.as_str()).bind(now()).execute(&state.db).await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    audit(&state, "ayra.message", &actor.email, Some(&format!("project={project_id} message={message_id} mode={} lang={detected}", req.input_mode))).await;
    Ok((StatusCode::CREATED, Json(AyraMessageResponse { message_id, detected_lang:detected.to_owned(), translated_text:translated, reply_text, reply_lang:reply_lang.to_owned(), state:"queued".to_owned(), task_id, note:note.to_owned() })))
}

pub async fn list_messages(
    State(state): State<AppState>, headers: HeaderMap, Path(project_id): Path<String>,
) -> Result<Json<Vec<AyraMessageEntry>>, (StatusCode, Json<ApiError>)> {
    let actor = auth::require_admin(&state, &headers).await?;
    let project_exists: bool = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM projects WHERE id=? AND owner_email=?")
        .bind(&project_id).bind(&actor.email).fetch_one(&state.db).await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))? > 0;
    if !project_exists { return Err(api_error(StatusCode::NOT_FOUND, "project not found")); }
    let rows = sqlx::query_as::<_, AyraMessageRecord>(
        "SELECT id,project_id,input_mode,user_text,detected_lang,translated_text,reply_text,reply_lang,state,task_id,note,created_at FROM ayra_messages WHERE project_id=? ORDER BY created_at DESC LIMIT 50",
    ).bind(&project_id).fetch_all(&state.db).await.map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable"))?;
    Ok(Json(rows.into_iter().map(|r| AyraMessageEntry { id:r.id, project_id:r.project_id, input_mode:r.input_mode, user_text:r.user_text, detected_lang:r.detected_lang, translated_text:r.translated_text, reply_text:r.reply_text, reply_lang:r.reply_lang, state:r.state, task_id:r.task_id, note:r.note, created_at:r.created_at }).collect()))
}

pub async fn status(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<AyraStatusResponse>, (StatusCode, Json<ApiError>)> {
    auth::require_admin(&state, &headers).await?;
    let ollama_url = std::env::var("AYRA_OLLAMA_URL").unwrap_or_else(|_| "http://127.0.0.1:11434".to_owned());
    let model = std::env::var("AYRA_OLLAMA_MODEL").unwrap_or_else(|_| "qwen2.5:14b-instruct-q4_K_M".to_owned());
    let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(5)).build();
    let mut llm_runtime = "unavailable (Ollama not reachable)".to_owned();
    let mut translation_engine = translation_engine_status().to_owned();
    let mut note = format!("Ollama probe failed; deterministic fallback remains active; translation license: {TRANSLATION_LICENSE_NOTE}");
    if let Ok(client) = client {
        if let Ok(response) = client.get(format!("{}/api/tags", ollama_url.trim_end_matches('/'))).send().await {
            if response.status().is_success() {
                if let Ok(value) = response.json::<serde_json::Value>().await {
                    let models = value.get("models").and_then(|v| v.as_array()).map(|v| v.len()).unwrap_or(0);
                    if models > 0 {
                        llm_runtime = format!("connected (Ollama): {model}");
                        translation_engine = translation_engine_status().to_owned();
                        note = format!("Real Ollama model available; model={model}; {models} model(s) registered; translation license: {TRANSLATION_LICENSE_NOTE}");
                    }
                }
            }
        }
    }
    Ok(Json(AyraStatusResponse { llm_runtime, translation_engine, voice_frontend:"browser_web_speech".to_owned(), voice_listen:"browser_web_speech".to_owned(), voice_speak:"browser_speech_synthesis".to_owned(), agent_runtime:"not connected".to_owned(), note }))
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/development/translate", post(translate))
        .route("/api/development/ayra/status", get(status))
        .route("/api/development/projects/{project_id}/ayra/messages", get(list_messages).post(create_message))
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
        let db = db::connect(root.path().join("test.db").to_str().unwrap()).await.unwrap();
        db::migrate(&db).await.unwrap();
        AppState { db, bootstrap_token: None, login_attempts: Arc::new(Mutex::new(HashMap::new())) }
    }

    async fn seed_owner(state: &AppState, email: &str) -> String {
        let id = Uuid::new_v4().to_string();
        sqlx::query("INSERT INTO super_admins(id,email,password_hash,role,created_at) VALUES (?, ?, 'test', 'super_admin', ?)")
            .bind(&id).bind(email).bind(now()).execute(&state.db).await.unwrap();
        let session = Uuid::new_v4().to_string();
        sqlx::query("INSERT INTO sessions(id,admin_id,actor_kind,expires_at,created_at) VALUES (?, ?, 'super_admin', '2099-01-01T00:00:00Z', ?)")
            .bind(&session).bind(&id).bind(now()).execute(&state.db).await.unwrap();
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

    #[test]
    fn deterministic_translation_detection_and_mapping() {
        assert_eq!(detect_language("मेरा प्रोजेक्ट जांचो"), "hi");
        assert_eq!(detect_language("Verify the project"), "en");
        assert_eq!(detect_language("12345"), "unknown");
        assert_eq!(basic_translate("Verify the project", "hi"), "जांचो the प्रोजेक्ट");
        assert_eq!(basic_translate("मेरा प्रोजेक्ट जांचो", "en"), "मेरा project verify");
        assert_eq!(basic_translate("unknown phrase", "hi"), "unknown phrase");
    }



    #[test]
    fn high_confidence_translation_phrases() {
        let cases = [
            ("\u{0928}\u{092e}\u{0938}\u{094d}\u{0924}\u{0947}", HINDI, ENGLISH, "Hello"),
            ("\u{0928}\u{092e}\u{0938}\u{094d}\u{0924}\u{0947}, \u{0906}\u{092a} \u{0915}\u{0948}\u{0938}\u{0947} \u{0939}\u{0948}\u{0902}?", HINDI, ENGLISH, "Hello, how are you?"),
            ("\u{092e}\u{0947}\u{0930}\u{093e} \u{0928}\u{093e}\u{092e}", HINDI, ENGLISH, "My name"),
            ("\u{092a}\u{094d}\u{0930}\u{094b}\u{091c}\u{0947}\u{0915}\u{094d}\u{091f} \u{0924}\u{0948}\u{092f}\u{093e}\u{0930} \u{0939}\u{0948}", HINDI, ENGLISH, "The project is ready"),
            ("\u{092b}\u{093c}\u{093e}\u{0907}\u{0932} \u{0905}\u{092a}\u{0932}\u{094b}\u{0921} \u{0915}\u{0930}\u{094b}", HINDI, ENGLISH, "Upload the file"),
            ("\u{091f}\u{093e}\u{0938}\u{094d}\u{0915} \u{091c}\u{094b}\u{0921}\u{093c}\u{094b}", HINDI, ENGLISH, "Add a task"),
            ("\u{091c}\u{093e}\u{0902}\u{091a} \u{0915}\u{0930}\u{094b}", HINDI, ENGLISH, "Check"),
            ("\u{092f}\u{0939} \u{0920}\u{0940}\u{0915} \u{0939}\u{0948}", HINDI, ENGLISH, "This is fine"),
            ("Hello", ENGLISH, HINDI, "\u{0928}\u{092e}\u{0938}\u{094d}\u{0924}\u{0947}"),
            ("How are you?", ENGLISH, HINDI, "\u{0906}\u{092a} \u{0915}\u{0948}\u{0938}\u{0947} \u{0939}\u{0948}\u{0902}?"),
            ("My name is AYRA", ENGLISH, HINDI, "\u{092e}\u{0947}\u{0930}\u{093e} \u{0928}\u{093e}\u{092e} AYRA \u{0939}\u{0948}"),
            ("The project is ready", ENGLISH, HINDI, "\u{092a}\u{094d}\u{0930}\u{094b}\u{091c}\u{0947}\u{0915}\u{094d}\u{091f} \u{0924}\u{0948}\u{092f}\u{093e}\u{0930} \u{0939}\u{0948}"),
            ("Upload the file", ENGLISH, HINDI, "\u{092b}\u{093c}\u{093e}\u{0907}\u{0932} \u{0905}\u{092a}\u{0932}\u{094b}\u{0921} \u{0915}\u{0930}\u{094b}"),
            ("Add a task", ENGLISH, HINDI, "\u{091f}\u{093e}\u{0938}\u{094d}\u{0915} \u{091c}\u{094b}\u{0921}\u{093c}\u{094b}"),
            ("Please verify", ENGLISH, HINDI, "\u{0915}\u{0943}\u{092a}\u{092f}\u{093e} \u{091c}\u{093e}\u{0902}\u{091a} \u{0915}\u{0930}\u{0947}\u{0902}"),
            ("This is fine", ENGLISH, HINDI, "\u{092f}\u{0939} \u{0920}\u{0940}\u{0915} \u{0939}\u{0948}"),
        ];
        for (text, source, target, expected) in cases {
            assert_eq!(high_confidence_phrase(text, source, target), Some(expected), "phrase: {text}");
        }
        assert_eq!(high_confidence_phrase("hello", ENGLISH, HINDI), Some("\u{0928}\u{092e}\u{0938}\u{094d}\u{0924}\u{0947}"));
        assert_eq!(high_confidence_phrase("unknown sentence", ENGLISH, HINDI), None);
    }

    #[test]
    fn model_output_cleanup_and_uncertainty_guards() {
        let cleaned = clean_translation_output("\u{0928}\u{092e}\u{0938}\u{094d}\u{0924}\u{0947}<unk>", "Hello", ENGLISH, HINDI).unwrap();
        assert_eq!(cleaned.text, "\u{0928}\u{092e}\u{0938}\u{094d}\u{0924}\u{0947}");
        assert!(cleaned.had_unknown_tokens);
        assert!(clean_translation_output("<unk>", "Hello", ENGLISH, HINDI).is_err());
        assert!(clean_translation_output("Hello", "Hello", ENGLISH, HINDI).is_err());
        assert!(clean_translation_output("bad bad bad", "Good morning", ENGLISH, HINDI).is_err());
    }

    #[tokio::test]
    async fn real_offline_marian_hindi_english_translation() {
        let en_hi = translate_with_marian("The project is ready", ENGLISH, HINDI).await.unwrap();
        assert!(!en_hi.is_empty());
        assert!(en_hi.chars().any(|c| ('\u{0900}'..='\u{097F}').contains(&c)), "expected Hindi output: {en_hi}");
        assert!(!en_hi.contains("<unk>"));

        let hi_en = translate_with_marian("प्रोजेक्ट तैयार है", HINDI, ENGLISH).await.unwrap();
        assert!(!hi_en.is_empty());
        assert!(hi_en.chars().any(|c| c.is_ascii_alphabetic()), "expected English output: {hi_en}");
        assert!(!hi_en.contains("<unk>"));
    }

    #[tokio::test]
    async fn ayra_message_flow_and_guards() {
        let root = tempfile::tempdir().unwrap();
        let state = test_state(&root).await;
        let owner = seed_owner(&state, "owner@example.test").await;
        let app = app::router(state.clone());
        let project_id = Uuid::new_v4().to_string();
        sqlx::query("INSERT INTO projects(id,name,owner_email,status,created_at) VALUES (?, 'AYRA Test', 'owner@example.test', 'active', ?)")
            .bind(&project_id).bind(now()).execute(&state.db).await.unwrap();

        let response = app.clone().oneshot(request(Method::POST, &format!("/api/development/projects/{project_id}/ayra/messages"), Some(&owner), true, Body::from(r#"{"text":"मेरा प्रोजेक्ट जांचो","input_mode":"text","language_hint":"auto"}"#))).await.unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let message: AyraMessageResponse = serde_json::from_slice(&to_bytes(response.into_body(), 1_048_576).await.unwrap()).unwrap();
        assert_eq!(message.detected_lang, "hi");
        assert_eq!(message.reply_lang, "hi");
        assert_eq!(message.state, "queued");
        assert!(message.reply_text.contains("AI") || message.reply_text.contains("रनटाइम") || message.reply_text.contains("Ollama") || message.reply_text.contains("ऑलामा"));
        assert!(message.note.contains("Ollama unavailable") || message.note.contains("ollama_qwen") || message.note.contains("fallback_template"));

        let task_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tasks WHERE id=? AND status='queued'").bind(&message.task_id).fetch_one(&state.db).await.unwrap();
        assert_eq!(task_count, 1);
        let message_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ayra_messages WHERE id=? AND task_id=?").bind(&message.message_id).bind(&message.task_id).fetch_one(&state.db).await.unwrap();
        assert_eq!(message_count, 1);
        let audit_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_logs WHERE action='ayra.message' AND details LIKE ?").bind(format!("%{}%", message.message_id)).fetch_one(&state.db).await.unwrap();
        assert_eq!(audit_count, 1);

        let response = app.clone().oneshot(request(Method::GET, &format!("/api/development/projects/{project_id}/ayra/messages"), Some(&owner), false, Body::empty())).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let messages: Vec<AyraMessageEntry> = serde_json::from_slice(&to_bytes(response.into_body(), 1_048_576).await.unwrap()).unwrap();
        assert_eq!(messages.len(), 1);

        let response = app.clone().oneshot(request(Method::POST, &format!("/api/development/projects/{project_id}/ayra/messages"), Some(&owner), false, Body::from(r#"{"text":"hello","input_mode":"text"}"#))).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let response = app.clone().oneshot(request(Method::POST, &format!("/api/development/projects/{project_id}/ayra/messages"), None, true, Body::from(r#"{"text":"hello","input_mode":"text"}"#))).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let response = app.clone().oneshot(request(Method::GET, "/api/development/projects/00000000-0000-0000-0000-000000000000/ayra/messages", Some(&owner), false, Body::empty())).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);

        let response = app.clone().oneshot(request(Method::GET, "/api/development/ayra/status", Some(&owner), false, Body::empty())).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let status: AyraStatusResponse = serde_json::from_slice(&to_bytes(response.into_body(), 1_048_576).await.unwrap()).unwrap();
        assert!(status.llm_runtime.contains("Ollama") || status.llm_runtime.contains("ollama"));
        assert_eq!(status.translation_engine, translation_engine_status());
        assert!(status.note.contains(TRANSLATION_LICENSE_NOTE));
    }
}
