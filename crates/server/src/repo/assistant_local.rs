//! The Assistant's local model choice (ADR-161): one row at most, in `assistant_local`.

use sqlx::{SqliteConnection, SqliteExecutor};

/// What a DM saved: a model key from `domain::local_models` and, for a model server on another
/// computer, its address. `None` from [`find`] when nothing was saved.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LocalChoice {
    pub model: Option<String>,
    pub remote_url: Option<String>,
}

pub async fn find(exec: impl SqliteExecutor<'_>) -> Result<LocalChoice, sqlx::Error> {
    let row = sqlx::query!(r#"SELECT model AS "model!", remote_url FROM assistant_local WHERE id = 1"#)
        .fetch_optional(exec)
        .await?;
    Ok(row.map_or_else(LocalChoice::default, |row| LocalChoice {
        model: Some(row.model),
        remote_url: row.remote_url,
    }))
}

pub async fn save(
    conn: &mut SqliteConnection,
    model: &str,
    remote_url: Option<&str>,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"INSERT INTO assistant_local (id, model, remote_url, updated_at) VALUES (1, ?, ?, ?)
           ON CONFLICT (id) DO UPDATE SET model = excluded.model, remote_url = excluded.remote_url,
               updated_at = excluded.updated_at"#,
        model,
        remote_url,
        now
    )
    .execute(conn)
    .await?;
    Ok(())
}
