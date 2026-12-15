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
pub struct ApprovalEntry { pub id: String, pub title: String, pub status: String, pub created_at: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DecisionRequest { pub decision: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CsrfResponse { pub csrf_token: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApiError { pub error: String }