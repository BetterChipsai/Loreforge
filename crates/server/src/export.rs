//! The full JSON export (SPEC §2 admin export, §12 M8; ADR-129): every content table, row by
//! row, as the DM's projection sees it, which for a DM is the stored content (INV-2). Credentials,
//! sessions, one-time tokens and derived data are left out.
//!
//! ```text
//! {"format":"export","formatVersion":1,"product":…,"version":…,"exportedAt":<unix ms>,
//!  "tables":{"users":[{…},…],"universes":[…],…}}
//! ```
//!
//! Rows keep the stored shape: column names in camelCase, ids as UUID strings, timestamps as unix
//! milliseconds, and JSON columns (rich text, sheets, audiences) as JSON. The rows are read in one
//! read transaction, so the export is a consistent snapshot, and streamed into a file, so memory
//! stays flat however large the campaign is.

use std::collections::HashSet;

use futures_util::TryStreamExt;
use loreforge_domain::brand::brand;
use serde_json::{Map, Value};
use sqlx::sqlite::SqliteRow;
use sqlx::{AssertSqlSafe, Column, Row, SqliteConnection, TypeInfo, ValueRef};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use uuid::Uuid;

use crate::clock::now_ms;

/// What the document's `format` says.
const FORMAT: &str = "export";
/// Bumped when the document's shape changes incompatibly.
const FORMAT_VERSION: u32 = 1;

/// The tables in the export, in this order, with the columns each leaves out. Everything else in
/// the schema is listed in [`EXCLUDED`]; a test keeps the two lists complete.
pub const EXPORTED: &[(&str, &[&str])] = &[
    // Visit bookkeeping (ADR-039) is not content.
    (
        "users",
        &["last_seen_at", "active_at", "visit_started_at", "feed_since"],
    ),
    ("universes", &[]),
    ("pages", &[]),
    ("tags", &[]),
    ("page_tags", &[]),
    ("page_revisions", &[]),
    ("relations", &[]),
    ("relation_gates", &[]),
    ("assets", &[]),
    ("maps", &[]),
    ("map_layers", &[]),
    ("pin_groups", &[]),
    ("pins", &[]),
    // Processing bookkeeping is not content.
    ("map_images", &["attempts", "error"]),
];

/// Tables the export leaves out: credentials and one-time tokens, sessions, and data derived from
/// the content (rebuilt by `reindex`). Full-text tables are recognised by their virtual-table SQL.
pub const EXCLUDED: &[&str] = &[
    "_sqlx_migrations",
    "instance_meta",
    "password_credentials",
    "sessions",
    "invites",
    "password_resets",
    "page_refs",
    "page_map_refs",
    "asset_refs",
    "viewer_page_state",
    "search_slots",
    "derive_queue",
];

/// Writes the export from `conn` into `out`. `conn` should be inside a read transaction, so the
/// tables agree with each other.
pub async fn write<W: AsyncWrite + Unpin>(
    conn: &mut SqliteConnection,
    out: &mut W,
) -> Result<(), ExportError> {
    let header = serde_json::json!({
        "format": FORMAT,
        "formatVersion": FORMAT_VERSION,
        "product": brand().product_name,
        "version": env!("CARGO_PKG_VERSION"),
        "exportedAt": now_ms(),
    });
    let mut header = serde_json::to_vec(&header)?;
    // Reopen the object to append the tables.
    header.pop();
    out.write_all(&header).await?;
    out.write_all(b",\"tables\":{").await?;

    for (index, (table, skipped)) in EXPORTED.iter().enumerate() {
        if index > 0 {
            out.write_all(b",").await?;
        }
        out.write_all(format!("\n\"{}\":[", camel_case(table)).as_bytes())
            .await?;
        let json = json_columns(conn, table).await?;
        // Identifiers come from the allowlist above, never from input. Rows are streamed, so
        // memory stays flat for long tables such as revisions.
        let sql = format!("SELECT * FROM {table}");
        let mut rows = sqlx::query(AssertSqlSafe(sql)).fetch(&mut *conn);
        let mut first = true;
        while let Some(row) = rows.try_next().await? {
            out.write_all(if first { b"\n" } else { b",\n" }).await?;
            first = false;
            let object = row_to_json(&row, skipped, &json)?;
            out.write_all(&serde_json::to_vec(&object)?).await?;
        }
        drop(rows);
        out.write_all(b"]").await?;
    }
    out.write_all(b"\n}}\n").await?;
    out.flush().await?;
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("database error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("could not write the export: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not encode the export: {0}")]
    Json(#[from] serde_json::Error),
}

/// The columns of `table` its schema declares as JSON (`CHECK (json_valid(column))`).
async fn json_columns(conn: &mut SqliteConnection, table: &str) -> Result<HashSet<String>, sqlx::Error> {
    let sql: Option<String> =
        sqlx::query_scalar("SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = ?")
            .bind(table)
            .fetch_optional(&mut *conn)
            .await?
            .flatten();
    Ok(sql.as_deref().map(json_valid_columns).unwrap_or_default())
}

/// Every identifier `json_valid(…)` is applied to in a CREATE TABLE statement.
fn json_valid_columns(sql: &str) -> HashSet<String> {
    sql.split("json_valid(")
        .skip(1)
        .filter_map(|rest| {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            (!name.is_empty()).then_some(name)
        })
        .collect()
}

fn row_to_json(
    row: &SqliteRow,
    skipped: &[&str],
    json: &HashSet<String>,
) -> Result<Map<String, Value>, ExportError> {
    let mut object = Map::new();
    for column in row.columns() {
        let name = column.name();
        if skipped.contains(&name) {
            continue;
        }
        let index = column.ordinal();
        let raw = row.try_get_raw(index)?;
        let value = if raw.is_null() {
            Value::Null
        } else {
            match raw.type_info().name() {
                "INTEGER" => Value::from(row.try_get::<i64, _>(index)?),
                "REAL" => Value::from(row.try_get::<f64, _>(index)?),
                "TEXT" => {
                    let text: String = row.try_get(index)?;
                    if json.contains(name) {
                        serde_json::from_str(&text)?
                    } else {
                        Value::String(text)
                    }
                }
                _ => {
                    let bytes: Vec<u8> = row.try_get(index)?;
                    match Uuid::from_slice(&bytes) {
                        Ok(id) => Value::String(id.as_hyphenated().to_string()),
                        Err(_) => {
                            Value::String(base64::Engine::encode(&base64::prelude::BASE64_STANDARD, &bytes))
                        }
                    }
                }
            }
        };
        object.insert(camel_case(name), value);
    }
    Ok(object)
}

fn camel_case(snake: &str) -> String {
    let mut out = String::with_capacity(snake.len());
    let mut upper = false;
    for c in snake.chars() {
        if c == '_' {
            upper = !out.is_empty();
        } else if upper {
            out.push(c.to_ascii_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

/// The export's file name: `<product>-export-<UTC date>-<time>.json`.
pub fn file_name(at_ms: i64) -> String {
    let at = crate::clock::datetime(at_ms);
    format!(
        "{}-export-{:04}{:02}{:02}-{:02}{:02}{:02}.json",
        brand().product_name.to_lowercase(),
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_become_camel_case() {
        assert_eq!(camel_case("audience_players"), "audiencePlayers");
        assert_eq!(camel_case("_sqlx_migrations"), "sqlxMigrations");
        assert_eq!(camel_case("id"), "id");
    }

    #[test]
    fn finds_json_columns_in_table_sql() {
        let sql = "CREATE TABLE t (a TEXT CHECK (a IS NULL OR json_valid(a)), b TEXT NOT NULL CHECK (json_valid(b)), c TEXT)";
        assert_eq!(
            json_valid_columns(sql),
            HashSet::from(["a".to_owned(), "b".to_owned()])
        );
    }
}
