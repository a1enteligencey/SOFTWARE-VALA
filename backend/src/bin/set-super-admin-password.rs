use argon2::{Argon2, PasswordHasher};
use argon2::password_hash::SaltString;
use argon2::password_hash::rand_core::OsRng;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::SqlitePool;
use std::str::FromStr;
use uuid::Uuid;

async fn reset_password(
    db: &SqlitePool,
    email: &str,
    password: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)?
        .to_string();
    let mut transaction = db.begin().await?;
    let result = sqlx::query("UPDATE super_admins SET password_hash=? WHERE lower(email)=lower(?)")
        .bind(hash)
        .bind(email.trim())
        .execute(&mut *transaction)
        .await?;
    if result.rows_affected() != 1 {
        return Err("exactly one Super Admin account must exist".into());
    }

    sqlx::query(
        "DELETE FROM sessions WHERE actor_kind='super_admin' AND admin_id=(SELECT id FROM super_admins WHERE lower(email)=lower(?))",
    )
    .bind(email.trim())
    .execute(&mut *transaction)
    .await?;
    sqlx::query(
        "INSERT INTO audit_logs(id, action, actor_email, result, details, created_at) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(Uuid::new_v4().to_string())
    .bind("super_admin.password_reset")
    .bind(email.trim())
    .bind("success")
    .bind("CLI password reset; prior Super Admin sessions revoked")
    .bind(chrono::Utc::now().to_rfc3339())
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let email = std::env::var("AYRAAI_SUPER_ADMIN_EMAIL")?;
    let password = std::env::var("AYRAAI_SUPER_ADMIN_PASSWORD")?;
    if password.len() < 12 { return Err("password must contain at least 12 characters".into()); }
    let db_path = std::env::var("AYRAAI_DATABASE_PATH")?;
    let options = SqliteConnectOptions::from_str(&db_path)?.create_if_missing(false);
    let db = SqlitePoolOptions::new().max_connections(1).connect_with(options).await?;
    reset_password(&db, &email, &password).await?;
    println!("Super Admin password updated");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn password_reset_revokes_only_target_admin_sessions_and_audits() {
        let db = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE super_admins (id TEXT PRIMARY KEY, email TEXT NOT NULL, password_hash TEXT NOT NULL, role TEXT NOT NULL, created_at TEXT NOT NULL)",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TABLE sessions (id TEXT PRIMARY KEY, admin_id TEXT NOT NULL, actor_kind TEXT NOT NULL, expires_at TEXT NOT NULL, created_at TEXT NOT NULL)",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TABLE audit_logs (id TEXT PRIMARY KEY, action TEXT NOT NULL, actor_email TEXT, result TEXT NOT NULL, details TEXT, created_at TEXT NOT NULL)",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO super_admins(id,email,password_hash,role,created_at) VALUES ('admin-id','owner@example.test','old-hash','super_admin','now'), ('other-id','other@example.test','old-hash','super_admin','now')",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO sessions(id,admin_id,actor_kind,expires_at,created_at) VALUES ('old-session','admin-id','super_admin','later','now'), ('other-session','other-id','super_admin','later','now')",
        )
        .execute(&db)
        .await
        .unwrap();

        reset_password(&db, "owner@example.test", "valid-test-password")
            .await
            .unwrap();

        let target_sessions: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE admin_id='admin-id'")
                .fetch_one(&db)
                .await
                .unwrap();
        let other_sessions: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE admin_id='other-id'")
                .fetch_one(&db)
                .await
                .unwrap();
        let audit_event: (String, String, String) = sqlx::query_as(
            "SELECT action, actor_email, result FROM audit_logs",
        )
        .fetch_one(&db)
        .await
        .unwrap();

        assert_eq!(target_sessions, 0);
        assert_eq!(other_sessions, 1);
        assert_eq!(
            audit_event,
            (
                "super_admin.password_reset".to_owned(),
                "owner@example.test".to_owned(),
                "success".to_owned(),
            )
        );
    }
}