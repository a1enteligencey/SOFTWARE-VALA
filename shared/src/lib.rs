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
pub struct TenantEntry { pub id: String, pub name: String, pub tenant_type: String, pub owner_email: String, pub parent_id: Option<String>, pub status: String, pub created_at: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateTenantRequest { pub name: String, pub tenant_type: String, pub owner_email: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TenantDashboardResponse {
    pub tenant: TenantEntry,
    pub children: Vec<TenantEntry>,
    pub projects: Vec<DevelopmentProjectEntry>,
    pub tasks: Vec<TenantTaskEntry>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TenantTaskEntry {
    pub id: String,
    pub project_id: String,
    pub project_name: String,
    pub title: String,
    pub status: String,
    pub note: Option<String>,
    pub scheduled_for: Option<String>,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub retries: i64,
    pub created_at: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateTenantClientRequest { pub name: String, pub owner_email: String, pub password: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateTenantProjectRequest { pub name: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateTenantTaskRequest { pub project_id: String, pub title: String, pub description: Option<String> }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FactoryOverviewResponse {
    pub queued: i64,
    pub running: i64,
    pub completed: i64,
    pub failed: i64,
    pub recent_tasks: Vec<TenantTaskEntry>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FactoryPipelineTaskTemplate { pub title: String, pub description: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FactoryPipelineTemplate { pub name: String, pub description: String, pub tasks: Vec<FactoryPipelineTaskTemplate> }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FactoryPipelineRunRequest { pub project_id: Option<String>, pub template_name: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FactoryPipelineRunResponse { pub batch_id: String, pub project_id: String, pub template_name: String, pub task_ids: Vec<String> }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FactoryPipelineRunEntry {
    pub batch_id: String, pub project_id: String, pub project_name: String, pub template_name: String,
    pub created_by: String, pub created_at: String, pub total_tasks: i64,
    pub queued: i64, pub running: i64, pub completed: i64, pub failed: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FactoryPipelineOverview {
    pub templates: Vec<FactoryPipelineTemplate>, pub runs: Vec<FactoryPipelineRunEntry>,
    pub queued: i64, pub running: i64, pub completed: i64, pub failed: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BrowserRuntimeStatus {
    pub configured: bool,
    pub runtime: String,
    pub runtime_installed: bool,
    pub active_sessions: Option<i64>,
    pub note: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BrowserAllowlistResponse { pub domains: Vec<String>, pub note: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GitReadStatus {
    pub available: bool,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub changed_files: Vec<String>,
    pub modified_count: i64,
    pub untracked_count: i64,
    pub recent_commits: Vec<String>,
    pub note: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GitLogResponse { pub commits: Vec<String>, pub note: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GitDiffResponse { pub path: String, pub diff: String, pub truncated: bool, pub note: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeployReadStatus {
    pub service_state: String,
    pub sub_state: String,
    pub started_at: String,
    pub last_deploy_at: Option<String>,
    pub uptime_seconds: Option<i64>,
    pub recent_logs: Vec<String>,
    pub note: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeployLogsResponse { pub available: bool, pub lines: Vec<String>, pub note: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RollbackInfoResponse { pub backups: Vec<String>, pub note: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HttpsCertificateStatus {
    pub domain: String,
    pub status: String,
    pub expires_at: Option<String>,
    pub days_remaining: Option<i64>,
    pub note: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SecurityStatusResponse {
    pub https: HttpsCertificateStatus,
    pub backend_health: String,
    pub database_health: String,
    pub failed_logins_24h: i64,
    pub vault_configured: bool,
    pub waf_status: String,
    pub ids_status: String,
    pub semgrep_status: String,
    pub trivy_status: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SecurityAuditEvent {
    pub id: String,
    pub action: String,
    pub actor_email: Option<String>,
    pub result: String,
    pub details: Option<String>,
    pub created_at: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SecurityAuditPage {
    pub events: Vec<SecurityAuditEvent>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FailedLoginPage {
    pub events: Vec<SecurityAuditEvent>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InfluencerEntry {
    pub id: String,
    pub tenant_id: Option<String>,
    pub name: String,
    pub platform: String,
    pub handle: String,
    pub status: String,
    pub created_at: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateInfluencerRequest {
    pub name: String,
    pub platform: String,
    pub handle: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InfluencerLeadEntry {
    pub id: String,
    pub influencer_id: String,
    pub tenant_id: Option<String>,
    pub source_note: String,
    pub status: String,
    pub created_at: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateInfluencerLeadRequest {
    pub influencer_id: String,
    pub source_note: String,
}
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
pub struct DevelopmentTaskEntry {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub description: Option<String>,
    pub status: String,
    pub note: Option<String>,
    pub scheduled_for: Option<String>,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub retries: i64,
    pub created_at: String,
    pub updated_at: String,
}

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
pub struct AyraStatusResponse {
    pub llm_runtime: String,
    pub translation_engine: String,
    pub voice_frontend: String,
    pub voice_listen: String,
    pub voice_speak: String,
    pub agent_runtime: String,
    pub note: String,
    pub default_active_provider: LlmProvider,
    pub providers: LlmProviderStatuses,
    pub avatar: AvatarServiceStatuses,
    pub image_configured: bool,
    pub look_generation_available: bool,
    pub default_image_url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmProvider {
    Gemini,
    #[serde(rename = "openai")]
    OpenAi,
    Ollama,
    #[serde(rename = "custom_openai_compatible")]
    CustomOpenAiCompatible,
    Groq,
    #[serde(rename = "deepseek")]
    DeepSeek,
    #[serde(rename = "huggingface")]
    HuggingFace,
    #[serde(rename = "openrouter")]
    OpenRouter,
    Nvidia,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole { User, Assistant }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentChatTurn { pub role: ChatRole, pub content: String }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlazerPreset { IvorySilkBlazer, ChampagneCreamBlazer, IcePearlBlazer, BlushSandBlazer, SkyMistBlazer }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BunHairstyle { NeatLowBun, SoftChignonBun, SleekHighBun, PolishedSideBun }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AvatarLook { pub blazer: BlazerPreset, pub hairstyle: BunHairstyle }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Impression { FriendlyWarm, CharmingEager, LightWittyBanter, PlayfulTeaseSafe, ConfidentExecutive }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccentStyle { NeutralEnglish, IndianEnglish, AmericanEnglish, BritishEnglish, NaturalHindi, HinglishFriendly }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AvatarMode { TalkClip, LiveWebRtc }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentChatRequest {
    pub message: String,
    #[serde(default)]
    pub history: Vec<AgentChatTurn>,
    #[serde(default)]
    pub project_id: Option<String>,
    pub provider: Option<LlmProvider>,
    pub model: Option<String>,
    pub blazer: Option<BlazerPreset>,
    pub hairstyle: Option<BunHairstyle>,
    pub impression: Option<Impression>,
    pub accent: Option<AccentStyle>,
    pub mode: Option<AvatarMode>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentChatResponse {
    pub reply_text: String,
    pub talk_id: Option<String>,
    pub status: String,
    pub provider: LlmProvider,
    pub model: String,
    pub look: AvatarLook,
    pub image_url: Option<String>,
    pub impression: Impression,
    pub movement: String,
    pub accent: AccentStyle,
    pub voice_id: String,
    pub result_url: Option<String>,
    pub avatar_error: Option<String>,
    pub task_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderAvailability { pub provider: LlmProvider, pub configured: bool }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentStatusResponse {
    pub default_provider: LlmProvider,
    pub providers: Vec<ProviderAvailability>,
    pub avatar_video_configured: bool,
    pub avatar_stream_configured: bool,
    pub avatar_image_configured: bool,
    pub default_image_url: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderRuntimeStatus {
    pub configured: bool,
    pub status: String,
    pub model: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LlmProviderStatuses {
    pub ollama: ProviderRuntimeStatus,
    pub gemini: ProviderRuntimeStatus,
    pub openai: ProviderRuntimeStatus,
    pub deepseek: ProviderRuntimeStatus,
    pub groq: ProviderRuntimeStatus,
    pub huggingface: ProviderRuntimeStatus,
    pub openrouter: ProviderRuntimeStatus,
    pub nvidia: ProviderRuntimeStatus,
    pub custom_openai_compatible: ProviderRuntimeStatus,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AvatarServiceStatus {
    pub configured: bool,
    pub status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AvatarServiceStatuses {
    pub did: AvatarServiceStatus,
    pub elevenlabs: AvatarServiceStatus,
    pub murf: AvatarServiceStatus,
    pub ideogram: AvatarServiceStatus,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AyraDevelopmentStatus {
    pub default_active_provider: LlmProvider,
    pub providers: LlmProviderStatuses,
    pub avatar: AvatarServiceStatuses,
    pub image_configured: bool,
    pub look_generation_available: bool,
    pub default_image_url: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetAyraProviderRequest {
    pub provider: LlmProvider,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetAyraProviderResponse {
    pub active_provider: LlmProvider,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AvatarTalkRequest {
    pub text: String,
    pub voice: Option<String>,
    pub look: Option<AvatarLook>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AvatarTalkResponse {
    pub talk_id: String,
    pub status: String,
    pub result_url: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TalkStatusResponse { pub talk_id: String, pub status: String, pub result_url: Option<String> }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StreamSessionRequest {
    pub blazer: Option<BlazerPreset>,
    pub hairstyle: Option<BunHairstyle>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StreamSessionResponse {
    pub stream_id: String,
    pub session_id: String,
    pub offer: serde_json::Value,
    pub ice_servers: Vec<serde_json::Value>,
    pub image_url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StreamSdpRequest { pub stream_id: String, pub session_id: String, pub answer: serde_json::Value }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StreamIceRequest { pub stream_id: String, pub session_id: String, pub candidate: Option<serde_json::Value> }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StreamSpeakRequest {
    pub stream_id: String,
    pub session_id: String,
    pub text: String,
    pub accent: Option<AccentStyle>,
}