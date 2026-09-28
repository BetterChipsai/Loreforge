use loreforge_domain::accounts::{Role, UserRecord};
use sqlx::{SqliteConnection, SqliteExecutor};
use uuid::Uuid;

use crate::clock::datetime;

#[derive(Debug, Clone)]
pub struct UserRow {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub role: String,
    pub active: bool,
    pub created_at: i64,
    pub last_seen_at: Option<i64>,
}

impl UserRow {
    /// Converts to the domain record; `None` only if the stored role is unknown (a bug).
    pub fn into_record(self) -> Option<UserRecord> {
        Some(UserRecord {
            id: self.id,
            role: Role::parse(&self.role)?,
            username: self.username,
            display_name: self.display_name,
            active: self.active,
            created_at: datetime(self.created_at),
            last_seen_at: self.last_seen_at.map(datetime),
        })
    }
}

/// What login needs: the account and its password hash (if it has one).
#[derive(Debug)]
pub struct LoginRow {
    pub id: Uuid,
    pub active: bool,
    pub password_hash: Option<String>,
}

pub async fn count(exec: impl SqliteExecutor<'_>) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(r#"SELECT count(*) AS "n!: i64" FROM users"#)
        .fetch_one(exec)
        .await
}

pub async fn count_active_dms(exec: impl SqliteExecutor<'_>) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(r#"SELECT count(*) AS "n!: i64" FROM users WHERE role = 'dm' AND active = 1"#)
        .fetch_one(exec)
        .await
}

pub async fn find(exec: impl SqliteExecutor<'_>, id: Uuid) -> Result<Option<UserRow>, sqlx::Error> {
    sqlx::query_as!(
        UserRow,
        r#"SELECT id AS "id: Uuid", username, display_name, role, active AS "active: bool",
                  created_at, last_seen_at
           FROM users WHERE id = ?"#,
        id
    )
    .fetch_optional(exec)
    .await
}

pub async fn find_by_username(
    exec: impl SqliteExecutor<'_>,
    username: &str,
) -> Result<Option<UserRow>, sqlx::Error> {
    sqlx::query_as!(
        UserRow,
        r#"SELECT id AS "id: Uuid", username, display_name, role, active AS "active: bool",
                  created_at, last_seen_at
           FROM users WHERE username = ?"#,
        username
    )
    .fetch_optional(exec)
    .await
}

pub async fn find_login(
    exec: impl SqliteExecutor<'_>,
    username: &str,
) -> Result<Option<LoginRow>, sqlx::Error> {
    sqlx::query_as!(
        LoginRow,
        r#"SELECT u.id AS "id: Uuid", u.active AS "active: bool", c.password_hash AS "password_hash?"
           FROM users u LEFT JOIN password_credentials c ON c.user_id = u.id
           WHERE u.username = ?"#,
        username
    )
    .fetch_optional(exec)
    .await
}

pub async fn password_hash(
    exec: impl SqliteExecutor<'_>,
    user_id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT password_hash FROM password_credentials WHERE user_id = ?"#,
        user_id
    )
    .fetch_optional(exec)
    .await
}

pub async fn list(exec: impl SqliteExecutor<'_>) -> Result<Vec<UserRow>, sqlx::Error> {
    sqlx::query_as!(
        UserRow,
        r#"SELECT id AS "id: Uuid", username, display_name, role, active AS "active: bool",
                  created_at, last_seen_at
           FROM users ORDER BY active DESC, role, lower(display_name), username"#
    )
    .fetch_all(exec)
    .await
}

pub async fn username_taken(exec: impl SqliteExecutor<'_>, username: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM users WHERE username = ?) AS "taken!: bool""#,
        username
    )
    .fetch_one(exec)
    .await
}

pub async fn insert(
    conn: &mut SqliteConnection,
    id: Uuid,
    username: &str,
    display_name: &str,
    role: Role,
    now: i64,
) -> Result<(), sqlx::Error> {
    let role = role.as_str();
    sqlx::query!(
        r#"INSERT INTO users (id, username, display_name, role, active, created_at, updated_at)
           VALUES (?, ?, ?, ?, 1, ?, ?)"#,
        id,
        username,
        display_name,
        role,
        now,
        now
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn set_password(
    conn: &mut SqliteConnection,
    user_id: Uuid,
    password_hash: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"INSERT INTO password_credentials (user_id, password_hash, updated_at) VALUES (?, ?, ?)
           ON CONFLICT (user_id) DO UPDATE SET password_hash = excluded.password_hash,
                                               updated_at = excluded.updated_at"#,
        user_id,
        password_hash,
        now
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn update_names(
    conn: &mut SqliteConnection,
    id: Uuid,
    username: &str,
    display_name: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"UPDATE users SET username = ?, display_name = ?, updated_at = ? WHERE id = ?"#,
        username,
        display_name,
        now,
        id
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn set_display_name(
    conn: &mut SqliteConnection,
    id: Uuid,
    display_name: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"UPDATE users SET display_name = ?, updated_at = ? WHERE id = ?"#,
        display_name,
        now,
        id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Records activity for the DM's player list ("last seen").
pub async fn touch_last_seen(conn: &mut SqliteConnection, id: Uuid, now: i64) -> Result<(), sqlx::Error> {
    sqlx::query!(r#"UPDATE users SET last_seen_at = ? WHERE id = ?"#, now, id)
        .execute(conn)
        .await?;
    Ok(())
}

pub async fn set_active(
    conn: &mut SqliteConnection,
    id: Uuid,
    active: bool,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"UPDATE users SET active = ?, updated_at = ? WHERE id = ?"#,
        active,
        now,
        id
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn set_role(
    conn: &mut SqliteConnection,
    id: Uuid,
    role: Role,
    now: i64,
) -> Result<(), sqlx::Error> {
    let role = role.as_str();
    sqlx::query!(
        r#"UPDATE users SET role = ?, updated_at = ? WHERE id = ?"#,
        role,
        now,
        id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// How many of `ids` are player accounts (active or not), for validating audience lists.
pub async fn count_players(exec: impl SqliteExecutor<'_>, ids: &[Uuid]) -> Result<i64, sqlx::Error> {
    let hex: Vec<String> = ids.iter().map(|id| id.simple().to_string()).collect();
    let ids = serde_json::to_string(&hex).expect("a list of strings serializes");
    sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!: i64" FROM users
           WHERE role = 'player' AND id IN (SELECT unhex(value) FROM json_each(?))"#,
        ids
    )
    .fetch_one(exec)
    .await
}

/// Whether `id` is an active player (the only accounts a DM may view as).
pub async fn is_active_player(exec: impl SqliteExecutor<'_>, id: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM users WHERE id = ? AND role = 'player' AND active = 1) AS "yes!: bool""#,
        id
    )
    .fetch_one(exec)
    .await
}

/// Display names of some accounts (those named in a page's account fields).
pub async fn display_names_of(
    exec: impl SqliteExecutor<'_>,
    ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, String>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let hex: Vec<String> = ids.iter().map(|id| id.simple().to_string()).collect();
    let ids = serde_json::to_string(&hex).expect("a list of strings serializes");
    let rows = sqlx::query!(
        r#"SELECT id AS "id: Uuid", display_name FROM users WHERE id IN (SELECT unhex(value) FROM json_each(?))"#,
        ids
    )
    .fetch_all(exec)
    .await?;
    Ok(rows.into_iter().map(|row| (row.id, row.display_name)).collect())
}

/// Display names of every account, for author fields in DM views.
pub async fn display_names(
    exec: impl SqliteExecutor<'_>,
) -> Result<std::collections::HashMap<Uuid, String>, sqlx::Error> {
    let rows = sqlx::query!(r#"SELECT id AS "id: Uuid", display_name FROM users"#)
        .fetch_all(exec)
        .await?;
    Ok(rows.into_iter().map(|row| (row.id, row.display_name)).collect())
}
