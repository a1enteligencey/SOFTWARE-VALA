use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HealthResponse { pub status: String, pub db: String, pub version: String, pub time: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetupStatus { pub setup_required: bool }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetupRequest { pub bootstrap_token: String, pub email: String, pub password: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LoginRequest { pub email: String, pub password: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuthUser { pub id: String, pub email: String, pub role: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuthResponse { pub authenticated: bool, pub user: Option<AuthUser> }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OverviewResponse { pub system_health: String, pub database_health: String, pub domain: String, pub https: bool, pub super_admin_count: i64, pub pending_approvals: i64, pub audit_log_count: i64 }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditLogEntry { pub id: String, pub action: String, pub actor_email: Option<String>, pub result: String, pub created_at: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApprovalEntry { pub id: String, pub title: String, pub description: String, pub requested_by: String, pub payload_json: String, pub status: String, pub decision_reason: Option<String>, pub decided_by: Option<String>, pub created_at: String, pub decided_at: Option<String> }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateApprovalRequest { pub title: String, pub description: String, pub payload_json: serde_json::Value }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DecisionRequest { pub decision: String, pub reason: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CeoRegistryEntry { pub id: String, pub kind: String, pub name: String, pub provider: String, pub status: String, pub last_checked_at: Option<String>, pub notes: Option<String> }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CeoRegistryRequest { pub kind: String, pub name: String, pub provider: String, pub status: String, pub notes: Option<String> }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CeoOverviewResponse { pub database_health: String, pub backend_health: String, pub ollama: CeoRegistryEntry, pub openhands: CeoRegistryEntry, pub agent_zero: CeoRegistryEntry, pub browser: CeoRegistryEntry, pub registry_counts: RegistryCounts }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegistryCounts { pub models: i64, pub agents: i64, pub tools: i64 }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TenantEntry { pub id: String, pub name: String, pub tenant_type: String, pub owner_email: String, pub status: String, pub created_at: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateTenantRequest { pub name: String, pub tenant_type: String, pub owner_email: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UserEntry { pub id: String, pub email: String, pub role: String, pub tenant_id: Option<String>, pub status: String, pub created_at: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateUserRequest { pub email: String, pub password: String, pub role: String, pub tenant_id: Option<String> }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DevelopmentProjectEntry { pub id: String, pub name: String, pub status: String, pub created_at: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateDevelopmentProjectRequest { pub name: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DevelopmentFileEntry { pub id: String, pub filename: String, pub mime: Option<String>, pub size_bytes: i64, pub sha256: String, pub created_at: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UploadedFileMetadata { pub id: String, pub filename: String, pub mime: Option<String>, pub size_bytes: i64, pub sha256: String, pub created_at: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DevelopmentFileContentResponse { pub id: String, pub filename: String, pub mime: Option<String>, pub size_bytes: i64, pub sha256: String, pub offset: u64, pub bytes_read: usize, pub eof: bool, pub encoding: String, pub preview: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateDevelopmentTaskRequest { pub title: String, pub description: Option<String> }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DevelopmentTaskEntry { pub id: String, pub project_id: String, pub title: String, pub description: Option<String>, pub status: String, pub note: Option<String>, pub scheduled_for: Option<String>, pub created_at: String, pub updated_at: String }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AyraKeyEntry { pub id: String, pub label: String, pub key_type: String, pub url: Option<String>, pub username: Option<String>, pub has_password: bool, pub password_masked: String, pub created_at: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateAyraKeyRequest { pub label: String, pub key_type: String, pub url: Option<String>, pub username: Option<String>, pub password: String, pub project_id: Option<String> }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AyraKeyReveal { pub id: String, pub password: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AyraMemoryEntry { pub id: String, pub content: String, pub category: Option<String>, pub project_id: Option<String>, pub created_at: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateAyraMemoryRequest { pub content: String, pub category: Option<String>, pub project_id: Option<String> }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BatchDevelopmentTaskItem { pub title: String, pub description: Option<String>, pub scheduled_for: Option<String> }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BatchDevelopmentTaskRequest { pub tasks: Vec<BatchDevelopmentTaskItem> }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CsrfResponse { pub csrf_token: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApiError { pub error: String }


#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TranslationRequest { pub text: String, pub target: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TranslationResponse { pub detected_lang: String, pub translated_text: String, pub engine: String, pub note: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AyraMessageRequest { pub text: String, pub input_mode: String, pub language_hint: Option<String> }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AyraMessageResponse { pub message_id: String, pub detected_lang: String, pub translated_text: String, pub reply_text: String, pub reply_lang: String, pub state: String, pub task_id: String, pub note: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AyraMessageEntry { pub id: String, pub project_id: String, pub input_mode: String, pub user_text: String, pub detected_lang: String, pub translated_text: String, pub reply_text: String, pub reply_lang: String, pub state: String, pub task_id: Option<String>, pub note: Option<String>, pub created_at: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AyraStatusResponse { pub llm_runtime: String, pub translation_engine: String, pub voice_frontend: String, pub voice_listen: String, pub voice_speak: String, pub agent_runtime: String, pub note: String }