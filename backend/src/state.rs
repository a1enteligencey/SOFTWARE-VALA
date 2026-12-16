use crate::db;
use sqlx::sqlite::SqlitePool;
use std::{collections::HashMap, sync::Arc, time::Instant};
use tokio::sync::Mutex;

#[derive(Clone)]
pub struct AppState {
    pub db: SqlitePool,
    pub bootstrap_token: Option<String>,
    pub login_attempts: Arc<Mutex<HashMap<String, LoginWindow>>>,
}

#[derive(Clone)]
pub struct LoginWindow { pub attempts: u8, pub reset_at: Instant }

impl AppState {
    pub async fn from_env() -> Result<Self, Box<dyn std::error::Error>> {
        if std::env::var("AYRA_VAULT_SECRET").ok().is_none_or(|value| value.trim().is_empty()) {
            tracing::warn!("AYRA_VAULT_SECRET not configured — key vault disabled");
        }
        let db_path = std::env::var("AYRAAI_DATABASE_PATH").unwrap_or_else(|_| "/var/lib/ayraai/ayraai.db".to_owned());
        let db = db::connect(&db_path).await?;
        db::migrate(&db).await?;
        Ok(Self { db, bootstrap_token: std::env::var("AYRAAI_BOOTSTRAP_TOKEN").ok().filter(|v| !v.trim().is_empty()), login_attempts: Arc::new(Mutex::new(HashMap::new())) })
    }
}
