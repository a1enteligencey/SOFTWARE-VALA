use sqlx::{Sqlite, SqlitePool, Transaction};
use uuid::Uuid;

pub async fn record(
    transaction: &mut Transaction<'_, Sqlite>,
    action: &str,
    actor: Option<&str>,
    result: &str,
    details: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO audit_logs(id, action, actor_email, result, details, created_at) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(Uuid::new_v4().to_string())
        .bind(action)
        .bind(actor)
        .bind(result)
        .bind(details)
        .bind(chrono::Utc::now().to_rfc3339())
        .execute(&mut **transaction)
        .await
        .map_err(|error| {
            tracing::error!(action, reason = %error, "audit log write failed");
            error
        })?;
    Ok(())
}

pub async fn record_best_effort(
    db: &SqlitePool,
    action: &str,
    actor: Option<&str>,
    result: &str,
    details: Option<&str>,
) {
    let write = sqlx::query("INSERT INTO audit_logs(id, action, actor_email, result, details, created_at) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(Uuid::new_v4().to_string())
        .bind(action)
        .bind(actor)
        .bind(result)
        .bind(details)
        .bind(chrono::Utc::now().to_rfc3339())
        .execute(db)
        .await;
    if let Err(error) = write {
        tracing::error!(action, reason = %error, "audit log write failed");
    }
}
