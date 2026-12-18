use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
    SqlitePool,
};
use std::str::FromStr;

pub async fn connect(path: &str) -> Result<SqlitePool, sqlx::Error> {
    let options = SqliteConnectOptions::from_str(path)?
        .create_if_missing(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .synchronous(sqlx::sqlite::SqliteSynchronous::Normal);
    SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await
}

async fn add_column_if_missing(
    db: &SqlitePool,
    table: &str,
    column: &str,
    definition: &str,
) -> Result<(), sqlx::Error> {
    let exists: bool =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM pragma_table_info(?) WHERE name=?")
            .bind(table)
            .bind(column)
            .fetch_one(db)
            .await?
            > 0;
    if !exists {
        sqlx::query(&format!(
            "ALTER TABLE {table} ADD COLUMN {column} {definition}"
        ))
        .execute(db)
        .await?;
    }
    Ok(())
}

pub async fn migrate(db: &SqlitePool) -> Result<(), sqlx::Error> {
    sqlx::query(r#"CREATE TABLE IF NOT EXISTS super_admins (
        id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, password_hash TEXT NOT NULL,
        role TEXT NOT NULL DEFAULT 'super_admin', created_at TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS sessions (
        id TEXT PRIMARY KEY, admin_id TEXT NOT NULL, expires_at TEXT NOT NULL,
        created_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_sessions_admin ON sessions(admin_id);
    CREATE INDEX IF NOT EXISTS idx_sessions_expires ON sessions(expires_at);
    CREATE TABLE IF NOT EXISTS audit_logs (
        id TEXT PRIMARY KEY, action TEXT NOT NULL, actor_email TEXT, result TEXT NOT NULL,
        details TEXT, created_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_audit_created ON audit_logs(created_at DESC);
    CREATE TABLE IF NOT EXISTS boss_approvals (
        id TEXT PRIMARY KEY, title TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'pending',
        decided_by TEXT, decided_at TEXT, created_at TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS system_settings (
        key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS ceo_registry (
        id TEXT PRIMARY KEY, kind TEXT NOT NULL, name TEXT NOT NULL, provider TEXT NOT NULL,
        status TEXT NOT NULL, last_checked_at TEXT, notes TEXT, created_at TEXT NOT NULL,
        UNIQUE(kind, name, provider)
    );
    CREATE INDEX IF NOT EXISTS idx_ceo_registry_kind ON ceo_registry(kind);
    CREATE TABLE IF NOT EXISTS tenants (
        id TEXT PRIMARY KEY, name TEXT NOT NULL, type TEXT NOT NULL,
        owner_email TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'active', created_at TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS users (
        id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, role TEXT NOT NULL,
        tenant_id TEXT, password_hash TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'active',
        created_at TEXT NOT NULL, FOREIGN KEY(tenant_id) REFERENCES tenants(id) ON DELETE SET NULL
    );
    CREATE INDEX IF NOT EXISTS idx_users_tenant ON users(tenant_id);
    CREATE INDEX IF NOT EXISTS idx_users_role ON users(role);
    CREATE TABLE IF NOT EXISTS projects (
        id TEXT PRIMARY KEY, name TEXT NOT NULL, owner_email TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'active', created_at TEXT NOT NULL
    );
    CREATE UNIQUE INDEX IF NOT EXISTS idx_projects_owner_name ON projects(owner_email,name);
    CREATE TABLE IF NOT EXISTS uploaded_files (
        id TEXT PRIMARY KEY, project_id TEXT NOT NULL, filename TEXT NOT NULL,
        mime TEXT, size_bytes INTEGER NOT NULL, sha256 TEXT NOT NULL,
        storage_path TEXT NOT NULL, uploaded_by TEXT NOT NULL, created_at TEXT NOT NULL,
        FOREIGN KEY(project_id) REFERENCES projects(id) ON DELETE CASCADE
    );
    CREATE INDEX IF NOT EXISTS idx_uploaded_files_project ON uploaded_files(project_id);
    CREATE TABLE IF NOT EXISTS tasks (
        id TEXT PRIMARY KEY, project_id TEXT NOT NULL, title TEXT NOT NULL,
        description TEXT, status TEXT NOT NULL DEFAULT 'queued', note TEXT,
        created_by TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
        FOREIGN KEY(project_id) REFERENCES projects(id) ON DELETE CASCADE
    );
    CREATE INDEX IF NOT EXISTS idx_tasks_project ON tasks(project_id);
    CREATE INDEX IF NOT EXISTS idx_tasks_created ON tasks(created_at DESC);
    CREATE TABLE IF NOT EXISTS ayra_messages (
        id TEXT PRIMARY KEY, project_id TEXT NOT NULL, input_mode TEXT NOT NULL,
        user_text TEXT NOT NULL, detected_lang TEXT NOT NULL, translated_text TEXT NOT NULL,
        reply_text TEXT NOT NULL, reply_lang TEXT NOT NULL, state TEXT NOT NULL,
        task_id TEXT, note TEXT, created_at TEXT NOT NULL,
        FOREIGN KEY(project_id) REFERENCES projects(id) ON DELETE CASCADE
    );
    CREATE INDEX IF NOT EXISTS idx_ayra_messages_project ON ayra_messages(project_id);
    CREATE INDEX IF NOT EXISTS idx_ayra_messages_created ON ayra_messages(created_at DESC);
    CREATE TABLE IF NOT EXISTS ayra_keys (
        id TEXT PRIMARY KEY, owner_email TEXT NOT NULL, project_id TEXT,
        label TEXT NOT NULL, key_type TEXT NOT NULL, url TEXT, username TEXT,
        password_enc TEXT NOT NULL, created_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_ayra_keys_owner ON ayra_keys(owner_email, created_at DESC);
    CREATE TABLE IF NOT EXISTS ayra_memories (
        id TEXT PRIMARY KEY, owner_email TEXT NOT NULL, project_id TEXT,
        content TEXT NOT NULL, category TEXT, created_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_ayra_memories_owner ON ayra_memories(owner_email, created_at DESC);"#).execute(db).await?;

    add_column_if_missing(
        db,
        "boss_approvals",
        "description",
        "TEXT NOT NULL DEFAULT ''",
    )
    .await?;
    add_column_if_missing(
        db,
        "boss_approvals",
        "requested_by",
        "TEXT NOT NULL DEFAULT 'unknown'",
    )
    .await?;
    add_column_if_missing(
        db,
        "boss_approvals",
        "payload_json",
        "TEXT NOT NULL DEFAULT '{}'",
    )
    .await?;
    add_column_if_missing(db, "boss_approvals", "decision_reason", "TEXT").await?;
    add_column_if_missing(
        db,
        "sessions",
        "actor_kind",
        "TEXT NOT NULL DEFAULT 'super_admin'",
    )
    .await?;
    add_column_if_missing(db, "users", "avatar_mime", "TEXT").await?;
    add_column_if_missing(db, "users", "avatar_data", "BLOB").await?;
    add_column_if_missing(
        db,
        "tenants",
        "parent_id",
        "TEXT REFERENCES tenants(id) ON DELETE SET NULL",
    )
    .await?;
    add_column_if_missing(
        db,
        "projects",
        "tenant_id",
        "TEXT REFERENCES tenants(id) ON DELETE SET NULL",
    )
    .await?;
    add_column_if_missing(db, "tasks", "scheduled_for", "TEXT").await?;
    add_column_if_missing(db, "tasks", "started_at", "TEXT").await?;
    add_column_if_missing(db, "tasks", "completed_at", "TEXT").await?;
    add_column_if_missing(db, "tasks", "result_json", "TEXT").await?;
    add_column_if_missing(db, "tasks", "retries", "INTEGER NOT NULL DEFAULT 0").await?;
    add_column_if_missing(db, "tasks", "next_check_at", "TEXT").await?;
    add_column_if_missing(db, "tasks", "batch_id", "TEXT").await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS factory_runs (
            batch_id TEXT PRIMARY KEY, project_id TEXT NOT NULL, template_name TEXT NOT NULL,
            created_by TEXT NOT NULL, created_at TEXT NOT NULL,
            FOREIGN KEY(project_id) REFERENCES projects(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_factory_runs_created ON factory_runs(created_at DESC);
        CREATE INDEX IF NOT EXISTS idx_tasks_batch_id ON tasks(batch_id);
        CREATE INDEX IF NOT EXISTS idx_tenants_parent ON tenants(parent_id);
        CREATE INDEX IF NOT EXISTS idx_projects_tenant ON projects(tenant_id);",
    )
    .execute(db)
    .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS influencers (
            id TEXT PRIMARY KEY,
            tenant_id TEXT REFERENCES tenants(id) ON DELETE CASCADE,
            name TEXT NOT NULL,
            platform TEXT NOT NULL,
            handle TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','pending')),
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_influencers_tenant_created ON influencers(tenant_id,created_at DESC);
        CREATE TABLE IF NOT EXISTS influencer_leads (
            id TEXT PRIMARY KEY,
            influencer_id TEXT NOT NULL REFERENCES influencers(id) ON DELETE CASCADE,
            tenant_id TEXT REFERENCES tenants(id) ON DELETE CASCADE,
            source_note TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'new',
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_influencer_leads_tenant_created ON influencer_leads(tenant_id,created_at DESC);
        CREATE INDEX IF NOT EXISTS idx_influencer_leads_influencer ON influencer_leads(influencer_id,created_at DESC);",
    )
    .execute(db)
    .await?;
    sqlx::query(
        "UPDATE users SET tenant_id=( \
            SELECT t.id FROM tenants t WHERE lower(t.owner_email)=lower(users.email) AND t.type=users.role \
         ) WHERE tenant_id IS NULL AND role IN ('reseller','franchise','client') AND \
             (SELECT COUNT(*) FROM tenants t WHERE lower(t.owner_email)=lower(users.email) AND t.type=users.role)=1",
    )
        .execute(db).await?;
    sqlx::query("UPDATE projects SET tenant_id=(SELECT u.tenant_id FROM users u WHERE u.email=projects.owner_email) WHERE tenant_id IS NULL AND EXISTS (SELECT 1 FROM users u WHERE u.email=projects.owner_email AND u.tenant_id IS NOT NULL)")
        .execute(db).await?;
    let session_foreign_keys: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM pragma_foreign_key_list('sessions')")
            .fetch_one(db)
            .await?;
    if session_foreign_keys > 0 {
        sqlx::query(r#"CREATE TABLE sessions_phase2 (
            id TEXT PRIMARY KEY, admin_id TEXT NOT NULL, actor_kind TEXT NOT NULL DEFAULT 'super_admin',
            expires_at TEXT NOT NULL, created_at TEXT NOT NULL
        );
        INSERT INTO sessions_phase2(id,admin_id,actor_kind,expires_at,created_at)
            SELECT id,admin_id,actor_kind,expires_at,created_at FROM sessions;
        DROP TABLE sessions;
        ALTER TABLE sessions_phase2 RENAME TO sessions;"#).execute(db).await?;
        sqlx::query("CREATE INDEX IF NOT EXISTS idx_sessions_admin ON sessions(admin_id);")
            .execute(db)
            .await?;
        sqlx::query("CREATE INDEX IF NOT EXISTS idx_sessions_expires ON sessions(expires_at);")
            .execute(db)
            .await?;
    }
    crate::devices::migrate(db).await?;
    crate::franchise::migrate(db).await?;
    Ok(())
}
