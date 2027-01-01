//! Runtime module state (ADR-144): one row per optional module the DM can switch on. An absent row
//! means `not_installed`.

use sqlx::{SqliteConnection, SqliteExecutor};

/// The module key for AI agent access: `installed` is on, anything else is off.
pub const AGENT_ACCESS: &str = "agent_access";

/// The module key for DM suggestions (ADR-156): `installed` is on, anything else is off.
pub const DM_SUGGESTIONS: &str = "dm_suggestions";

/// The module key for the Discord recorder (ADR-165): `installed` is on, anything else is off.
pub const DISCORD_RECORDER: &str = "discord_recorder";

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

/// Whether DM suggestions are switched on (ADR-156). Off by default.
pub async fn suggestions_enabled(exec: impl SqliteExecutor<'_>) -> Result<bool, sqlx::Error> {
    Ok(get_state(exec, DM_SUGGESTIONS).await? == "installed")
}

pub async fn set_suggestions(
    conn: &mut SqliteConnection,
    enabled: bool,
    now: i64,
) -> Result<(), sqlx::Error> {
    set_state(
        conn,
        DM_SUGGESTIONS,
        if enabled { "installed" } else { "not_installed" },
        now,
    )
    .await
}

/// Whether the Discord recorder is switched on (ADR-165). Off by default.
pub async fn recorder_enabled(exec: impl SqliteExecutor<'_>) -> Result<bool, sqlx::Error> {
    Ok(get_state(exec, DISCORD_RECORDER).await? == "installed")
}

pub async fn set_recorder(conn: &mut SqliteConnection, enabled: bool, now: i64) -> Result<(), sqlx::Error> {
    set_state(
        conn,
        DISCORD_RECORDER,
        if enabled { "installed" } else { "not_installed" },
        now,
    )
    .await
}
