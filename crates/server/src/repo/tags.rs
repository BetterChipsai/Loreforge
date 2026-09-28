use loreforge_domain::pages::{TagName, TagRecord};
use sqlx::{SqliteConnection, SqliteExecutor};
use uuid::Uuid;

#[derive(Debug)]
pub struct TagRow {
    pub id: Uuid,
    pub name: String,
    pub player_visible: bool,
}

impl From<TagRow> for TagRecord {
    fn from(row: TagRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            player_visible: row.player_visible,
        }
    }
}

pub async fn for_page(exec: impl SqliteExecutor<'_>, page_id: Uuid) -> Result<Vec<TagRecord>, sqlx::Error> {
    let rows = sqlx::query_as!(
        TagRow,
        r#"SELECT t.id AS "id: Uuid", t.name, t.player_visible AS "player_visible: bool"
           FROM page_tags pt JOIN tags t ON t.id = pt.tag_id
           WHERE pt.page_id = ?
           ORDER BY lower(t.name), t.id"#,
        page_id
    )
    .fetch_all(exec)
    .await?;
    Ok(rows.into_iter().map(TagRecord::from).collect())
}

/// The tags of every page of a universe, by page (for page lists).
pub async fn for_universe(
    exec: impl SqliteExecutor<'_>,
    universe_id: Uuid,
) -> Result<std::collections::HashMap<Uuid, Vec<TagRecord>>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT pt.page_id AS "page_id: Uuid", t.id AS "id: Uuid", t.name, t.player_visible AS "player_visible: bool"
           FROM page_tags pt JOIN tags t ON t.id = pt.tag_id JOIN pages p ON p.id = pt.page_id
           WHERE p.universe_id = ?
           ORDER BY lower(t.name), t.id"#,
        universe_id
    )
    .fetch_all(exec)
    .await?;
    let mut out: std::collections::HashMap<Uuid, Vec<TagRecord>> = std::collections::HashMap::new();
    for row in rows {
        out.entry(row.page_id).or_default().push(TagRecord {
            id: row.id,
            name: row.name,
            player_visible: row.player_visible,
        });
    }
    Ok(out)
}

/// The tag with this name (case-insensitive), created DM-only if it doesn't exist yet.
pub async fn ensure(conn: &mut SqliteConnection, name: &TagName, now: i64) -> Result<Uuid, sqlx::Error> {
    let key = name.key();
    let label = name.as_str();
    let id = Uuid::now_v7();
    sqlx::query!(
        r#"INSERT INTO tags (id, name, name_key, player_visible, created_at) VALUES (?, ?, ?, 0, ?)
           ON CONFLICT (name_key) DO NOTHING"#,
        id,
        label,
        key,
        now
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query_scalar!(r#"SELECT id AS "id: Uuid" FROM tags WHERE name_key = ?"#, key)
        .fetch_one(&mut *conn)
        .await
}

pub async fn set_for_page(
    conn: &mut SqliteConnection,
    page_id: Uuid,
    tag_ids: &[Uuid],
) -> Result<(), sqlx::Error> {
    sqlx::query!(r#"DELETE FROM page_tags WHERE page_id = ?"#, page_id)
        .execute(&mut *conn)
        .await?;
    for tag_id in tag_ids {
        sqlx::query!(
            r#"INSERT OR IGNORE INTO page_tags (page_id, tag_id) VALUES (?, ?)"#,
            page_id,
            tag_id
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

#[derive(Debug)]
pub struct TagUsageRow {
    pub id: Uuid,
    pub name: String,
    pub player_visible: bool,
    pub pages: i64,
}

/// Every tag with the number of pages using it (DM tag management).
pub async fn list_with_usage(exec: impl SqliteExecutor<'_>) -> Result<Vec<TagUsageRow>, sqlx::Error> {
    sqlx::query_as!(
        TagUsageRow,
        r#"SELECT t.id AS "id: Uuid", t.name, t.player_visible AS "player_visible: bool",
                  count(pt.page_id) AS "pages!: i64"
           FROM tags t LEFT JOIN page_tags pt ON pt.tag_id = t.id
           GROUP BY t.id
           ORDER BY lower(t.name), t.id"#
    )
    .fetch_all(exec)
    .await
}

pub async fn find(exec: impl SqliteExecutor<'_>, id: Uuid) -> Result<Option<TagRow>, sqlx::Error> {
    sqlx::query_as!(
        TagRow,
        r#"SELECT id AS "id: Uuid", name, player_visible AS "player_visible: bool" FROM tags WHERE id = ?"#,
        id
    )
    .fetch_optional(exec)
    .await
}

pub async fn name_taken(
    exec: impl SqliteExecutor<'_>,
    name: &TagName,
    except: Uuid,
) -> Result<bool, sqlx::Error> {
    let key = name.key();
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM tags WHERE name_key = ? AND id <> ?) AS "taken!: bool""#,
        key,
        except
    )
    .fetch_one(exec)
    .await
}

pub async fn update(
    conn: &mut SqliteConnection,
    id: Uuid,
    name: &TagName,
    player_visible: bool,
) -> Result<(), sqlx::Error> {
    let key = name.key();
    let label = name.as_str();
    sqlx::query!(
        r#"UPDATE tags SET name = ?, name_key = ?, player_visible = ? WHERE id = ?"#,
        label,
        key,
        player_visible,
        id
    )
    .execute(conn)
    .await?;
    Ok(())
}
