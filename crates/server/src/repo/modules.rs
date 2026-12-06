//! Runtime module state (ADR-144): one row per optional module the DM can switch on. An absent row
//! means `not_installed`.

use sqlx::{SqliteConnection, SqliteExecutor};

/// The module key for AI agent access: `installed` is on, anything else is off.
pub const AGENT_ACCESS: &str = "agent_access";

/// The module states the table allows.
pub const STATES: [&str; 5] = [
    "not_installed",
    "installing",
    "installed",
    "failed",
    "uninstalling",
];

/// The state of a module, or `not_installed` when it has no row.
pub async fn get_state(exec: impl SqliteExecutor<'_>, key: &str) -> Result<String, sqlx::Error> {
    Ok(find_state(exec, key)
        .await?
        .unwrap_or_else(|| "not_installed".to_owned()))
}

/// The stored state of a module: `None` when it has no row, which a module may read differently
/// from `not_installed` (Sourcebooks: a manual setup from before the switch, ADR-147).
pub async fn find_state(exec: impl SqliteExecutor<'_>, key: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar!(r#"SELECT state AS "state!" FROM modules WHERE key = ?"#, key)
        .fetch_optional(exec)
        .await
}

pub async fn set_state(
    conn: &mut SqliteConnection,
    key: &str,
    state: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"INSERT INTO modules (key, state, updated_at) VALUES (?, ?, ?)
           ON CONFLICT (key) DO UPDATE SET state = excluded.state, updated_at = excluded.updated_at"#,
        key,
        state,
        now
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Whether agent access is switched on.
pub async fn agent_access_enabled(exec: impl SqliteExecutor<'_>) -> Result<bool, sqlx::Error> {
    Ok(get_state(exec, AGENT_ACCESS).await? == "installed")
}

pub async fn set_agent_access(
    conn: &mut SqliteConnection,
    enabled: bool,
    now: i64,
) -> Result<(), sqlx::Error> {
    set_state(
        conn,
        AGENT_ACCESS,
        if enabled { "installed" } else { "not_installed" },
        now,
    )
    .await
}
