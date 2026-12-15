use argon2::{Argon2, PasswordHasher};
use argon2::password_hash::SaltString;
use argon2::password_hash::rand_core::OsRng;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use std::str::FromStr;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let email = std::env::var("AYRAAI_SUPER_ADMIN_EMAIL")?;
    let password = std::env::var("AYRAAI_SUPER_ADMIN_PASSWORD")?;
    if password.len() < 12 { return Err("password must contain at least 12 characters".into()); }
    let db_path = std::env::var("AYRAAI_DATABASE_PATH")?;
    let options = SqliteConnectOptions::from_str(&db_path)?.create_if_missing(false);
    let db = SqlitePoolOptions::new().max_connections(1).connect_with(options).await?;
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default().hash_password(password.as_bytes(), &salt)?.to_string();
    let result = sqlx::query("UPDATE super_admins SET password_hash=? WHERE lower(email)=lower(?)")
        .bind(hash).bind(email.trim()).execute(&db).await?;
    if result.rows_affected() != 1 { return Err("exactly one Super Admin account must exist".into()); }
    println!("Super Admin password updated");
    Ok(())
}