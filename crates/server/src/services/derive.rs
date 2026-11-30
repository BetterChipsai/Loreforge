//! The derive service (SPEC §7, ADR-116, ADR-117): keeps each viewer's derived page state in step
//! with what they can see. For every viewer key (one for all DMs, one per active player) and
//! page it stores the hash of the page's own projected content, when that hash last changed
//! (`visible_changed_at`, the `updatedAt` players see), and the page's search document in the
//! viewer's own full-text table.
//!
//! Narrow-only (ADR-019): anything that could leave a stored row showing what a viewer may no
//! longer see is applied inside the write transaction that causes it (the page itself, its related
//! pages, a narrowed universe, a deactivated or promoted player). Everything that only adds or
//! refreshes is queued for the background job ([`crate::jobs::DeriveJobs`]), in chunks of
//! [`CHUNK`] pages that give the writer back in between. Every reader joins the page's live
//! visibility, so a row the job hasn't reached yet can hide something but never show it.

use std::collections::{BTreeSet, HashMap};

use loreforge_domain::accounts::Role;
use loreforge_domain::audience::Audience;
use loreforge_domain::maps::MapCandidate;
use loreforge_domain::pages::{ContentContext, MentionCandidate, PageRecord, project_content};
use loreforge_domain::relations::RelationCandidate;
use loreforge_domain::richtext::mentioned_pages;
use loreforge_domain::universes::UniverseRecord;
use loreforge_domain::viewer::Viewer;
use sqlx::SqliteConnection;
use uuid::Uuid;

use crate::db::Db;
use crate::http::ApiError;
use crate::repo::audience::ViewerKey;
use crate::repo::derived::{self, DM_KEY, SearchTable};
use crate::repo::{maps, pages, tags, universes};
use crate::services::content::{mention_candidates, relations_at};

/// The most pages one background step refreshes before it gives the writer back.
pub const CHUNK: i64 = 25;

/// The viewer key of a viewer: every DM shares one (ADR-019).
pub fn state_key(viewer: &Viewer) -> String {
    if viewer.is_dm() {
        DM_KEY.to_owned()
    } else {
        viewer.user_id.hyphenated().to_string()
    }
}

/// Everyone derived data is kept for: one DM key and every active player, with their tables.
pub struct Viewers {
    viewers: Vec<(String, Viewer)>,
    tables: HashMap<String, SearchTable>,
}

impl Viewers {
    pub async fn load(conn: &mut SqliteConnection) -> Result<Self, ApiError> {
        let mut viewers = vec![(DM_KEY.to_owned(), Viewer::new(Uuid::nil(), Role::Dm))];
        for player in derived::active_players(&mut *conn).await? {
            viewers.push((player.hyphenated().to_string(), Viewer::new(player, Role::Player)));
        }
        let tables = derived::slots(&mut *conn).await?.into_iter().collect();
        Ok(Self { viewers, tables })
    }

    fn keys(&self) -> Vec<String> {
        self.viewers.iter().map(|(key, _)| key.clone()).collect()
    }

    async fn table(&mut self, conn: &mut SqliteConnection, key: &str) -> Result<SearchTable, ApiError> {
        if let Some(table) = self.tables.get(key) {
            return Ok(*table);
        }
        let table = derived::ensure_slot(conn, key).await?;
        self.tables.insert(key.to_owned(), table);
        Ok(table)
    }
}

/// A page and everything its own content's projection depends on, loaded once for every viewer:
/// the domain decides per viewer what of it they may see.
pub struct ContentInputs {
    pub page: PageRecord,
    universe: UniverseRecord,
    mentions: Vec<MentionCandidate>,
    relations: Vec<RelationCandidate>,
    map_refs: Vec<MapCandidate>,
}

impl ContentInputs {
    /// Loads the page `id`, in or out of the trash; `None` when there is none. An error when its
    /// stored content, or its universe's, no longer reads back.
    pub async fn load(conn: &mut SqliteConnection, id: Uuid) -> Result<Option<Self>, ApiError> {
        let Some(row) = pages::find_any(&mut *conn, id).await? else {
            return Ok(None);
        };
        let page_tags = tags::for_page(&mut *conn, id).await?;
        let page: PageRecord = row.into_record(page_tags)?;
        let Some(universe) = universes::find_visible(&mut *conn, &ViewerKey::dm(), page.universe_id).await?
        else {
            return Err(ApiError::internal("a page's universe is missing"));
        };
        let (universe, _) = universe.into_record()?;

        let mut targets: BTreeSet<Uuid> = mentioned_pages(&page.body);
        if let Some(sheet) = &page.sheet {
            targets.extend(sheet.refs().into_iter().map(|reference| reference.target));
        }
        let targets: Vec<Uuid> = targets.into_iter().collect();
        let mentions = mention_candidates(&mut *conn, &ViewerKey::dm(), &targets).await?;
        let relations = relations_at(&mut *conn, id).await?;
        let named_maps: Vec<Uuid> = page
            .sheet
            .as_ref()
            .map(|sheet| sheet.maps().into_iter().collect())
            .unwrap_or_default();
        let map_refs = maps::candidates(&mut *conn, &ViewerKey::dm(), &named_maps)
            .await?
            .into_iter()
            .map(maps::CandidateRow::into_candidate)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some(Self {
            page,
            universe,
            mentions,
            relations,
            map_refs,
        }))
    }

    /// What [`project_content`] projects the page with.
    pub fn context(&self) -> ContentContext<'_> {
        ContentContext {
            universe_audience: &self.universe.audience,
            mentions: &self.mentions,
            relations: &self.relations,
            map_refs: &self.map_refs,
        }
    }
}

/// Recomputes one page for every viewer: a viewer who may see it gets its hash (and a new
/// `visible_changed_at` when the hash changed) and its search document; everyone else loses both.
pub async fn refresh_page(
    conn: &mut SqliteConnection,
    viewers: &mut Viewers,
    id: Uuid,
    now: i64,
) -> Result<(), ApiError> {
    let Some(seq) = derived::page_seq(&mut *conn, id).await? else {
        return Ok(());
    };
    let Some(inputs) = ContentInputs::load(&mut *conn, id).await? else {
        return Ok(());
    };
    let (page, ctx) = (&inputs.page, inputs.context());

    let stored: HashMap<String, Vec<u8>> = derived::states_for_page(&mut *conn, seq)
        .await?
        .into_iter()
        .collect();
    let everyone = viewers.viewers.clone();
    for (key, viewer) in &everyone {
        match project_content(viewer, page, &ctx) {
            None => {
                if stored.contains_key(key) {
                    derived::delete_state(&mut *conn, key, seq).await?;
                }
                if let Some(table) = viewers.tables.get(key).copied() {
                    derived::fts_delete(&mut *conn, table, seq).await?;
                }
            }
            Some(content) => {
                let hash = content.hash();
                let changed = stored
                    .get(key)
                    .is_none_or(|old| old.as_slice() != hash.as_slice());
                if changed {
                    derived::put_state(&mut *conn, key, seq, &hash, now).await?;
                }
                // The document is rewritten wherever it differs from what the table holds, so a
                // changed document format reaches every row at its next refresh (ADR-117).
                let table = viewers.table(&mut *conn, key).await?;
                let document = content.search_document();
                let stored = derived::fts_document(&mut *conn, table, seq).await?;
                if stored.is_none_or(|(title, body)| title != document.title || body != document.body) {
                    derived::fts_put(&mut *conn, table, seq, &document.title, &document.body).await?;
                }
            }
        }
    }
    // Keys that are no longer viewers (cleared when they stopped being one; this is a backstop).
    derived::delete_states_except(&mut *conn, seq, &viewers.keys()).await?;
    Ok(())
}

/// Like [`refresh_page`], but a page that can't be derived (its stored content no longer reads
/// back) loses every viewer's rows instead of failing the caller: a missing row only hides it
/// (ADR-019), and one broken page must not block other writes or the job's queue.
async fn refresh_or_forget(
    conn: &mut SqliteConnection,
    viewers: &mut Viewers,
    id: Uuid,
    now: i64,
) -> Result<(), ApiError> {
    let Err(err) = refresh_page(&mut *conn, viewers, id, now).await else {
        return Ok(());
    };
    tracing::error!(
        page = %id,
        code = err.code(),
        "could not derive a page; it stays out of search and feeds until it derives again"
    );
    if let Some(seq) = derived::page_seq(&mut *conn, id).await? {
        derived::delete_states_of_page(&mut *conn, seq).await?;
        for (_, table) in derived::slots(&mut *conn).await? {
            derived::fts_delete(&mut *conn, table, seq).await?;
        }
    }
    Ok(())
}

/// Recomputes some pages for every viewer, in the caller's write transaction.
pub async fn refresh_pages(conn: &mut SqliteConnection, ids: &[Uuid], now: i64) -> Result<(), ApiError> {
    let mut viewers = Viewers::load(&mut *conn).await?;
    let unique: BTreeSet<Uuid> = ids.iter().copied().collect();
    for id in unique {
        refresh_or_forget(&mut *conn, &mut viewers, id, now).await?;
    }
    Ok(())
}

/// After a page was created, changed, trashed or restored, in its write transaction. When who may
/// see it changed (`reach_changed`: its audience, the trash, or the gates its sheet puts on its
/// relations), the pages related to it are recomputed too, since their relation panels show (or
/// stop showing) relations with it; pages mentioning it are queued, since their mentions turn into
/// links or plain labels (the label is their own text either way).
///
/// A page whose stored content no longer reads back loses its rows instead of failing the write,
/// so it can still go to the trash, and from there be purged.
pub async fn page_written(
    conn: &mut SqliteConnection,
    id: Uuid,
    now: i64,
    reach_changed: bool,
) -> Result<(), ApiError> {
    let mut viewers = Viewers::load(&mut *conn).await?;
    refresh_or_forget(&mut *conn, &mut viewers, id, now).await?;
    if reach_changed {
        for other in derived::related_pages(&mut *conn, id).await? {
            refresh_or_forget(&mut *conn, &mut viewers, other, now).await?;
        }
        let mentioning = derived::mentioning_pages(&mut *conn, id).await?;
        derived::enqueue_pages(&mut *conn, &mentioning, now).await?;
    }
    Ok(())
}

/// Before a trashed page is purged, in the same transaction: its documents leave every viewer's
/// table (state and queue rows go with the page), and the pages around it are queued.
pub async fn before_purge(conn: &mut SqliteConnection, id: Uuid, now: i64) -> Result<(), ApiError> {
    let Some(seq) = derived::page_seq(&mut *conn, id).await? else {
        return Ok(());
    };
    for (_, table) in derived::slots(&mut *conn).await? {
        derived::fts_delete(&mut *conn, table, seq).await?;
    }
    let mut around = derived::related_pages(&mut *conn, id).await?;
    around.extend(derived::mentioning_pages(&mut *conn, id).await?);
    around.retain(|other| *other != id);
    derived::enqueue_pages(&mut *conn, &around, now).await?;
    Ok(())
}

/// After a universe's audience changed, in its write transaction. Players who can no longer see
/// it lose their rows for its pages now, and their documents of pages elsewhere that are related
/// to its pages (whose relation panels lose those relations); everything that may look different
/// to someone is queued.
pub async fn universe_audience_changed(
    conn: &mut SqliteConnection,
    universe: Uuid,
    before: &Audience,
    after: &Audience,
    now: i64,
) -> Result<(), ApiError> {
    if before == after {
        return Ok(());
    }
    let lost: Vec<Uuid> = derived::active_players(&mut *conn)
        .await?
        .into_iter()
        .filter(|player| {
            let viewer = Viewer::new(*player, Role::Player);
            before.admits(&viewer) && !after.admits(&viewer)
        })
        .collect();
    if !lost.is_empty() {
        let outside = derived::related_outside(&mut *conn, universe).await?;
        for player in lost {
            let key = player.hyphenated().to_string();
            derived::delete_states_in_universe(&mut *conn, &key, universe).await?;
            if let Some(table) = derived::slot_of(&mut *conn, &key).await? {
                derived::fts_delete_universe(&mut *conn, table, universe).await?;
                derived::fts_delete_pages(&mut *conn, table, &outside).await?;
            }
        }
    }
    derived::enqueue_universe(&mut *conn, universe, now).await?;
    Ok(())
}

/// A map's audience changed, or the map was deleted, in that write transaction: whether a map
/// field naming it shows is part of each viewer's projection of the pages naming it (ADR-122).
/// Those pages are few, so they are recomputed now and stamped with the time of this write; a
/// later edit nobody can see then finds nothing stale to stamp.
pub async fn map_changed(conn: &mut SqliteConnection, map: Uuid, now: i64) -> Result<(), ApiError> {
    let naming = maps::naming_pages(&mut *conn, map).await?;
    refresh_pages(&mut *conn, &naming, now).await
}

/// A tag was renamed or shown to or hidden from players: queue the pages carrying it. Tags are
/// part of the hash but not of search documents, so nothing stored shows a hidden tag.
pub async fn tag_changed(conn: &mut SqliteConnection, tag: Uuid, now: i64) -> Result<(), ApiError> {
    let pages = derived::tagged_pages(&mut *conn, tag).await?;
    derived::enqueue_pages(&mut *conn, &pages, now).await?;
    Ok(())
}

/// A player was deactivated or became a DM: everything kept for them goes now.
pub async fn forget_player(conn: &mut SqliteConnection, player: Uuid) -> Result<(), ApiError> {
    let key = player.hyphenated().to_string();
    derived::delete_states_of(&mut *conn, &key).await?;
    derived::drop_slot(&mut *conn, &key).await?;
    Ok(())
}

/// Someone became an active player (joined, came back, or stopped being a DM): the job builds
/// their rows for every page.
pub async fn player_added(conn: &mut SqliteConnection, now: i64) -> Result<(), ApiError> {
    derived::enqueue_all(&mut *conn, now).await?;
    Ok(())
}

/// One step of the background job: refreshes up to [`CHUNK`] queued pages in one write
/// transaction. Returns how many it took (0: the queue is empty). A busy writer is `busy`.
///
/// What changed for a viewer is stamped with the time of the event that queued the page, never
/// the time the step runs: the steps of one event would otherwise get different times, and a
/// viewer could count the pages hidden from them by where those times step (ADR-123).
pub async fn run_chunk(db: &Db) -> Result<usize, ApiError> {
    let mut tx = match db.write().await {
        Ok(tx) => tx,
        Err(sqlx::Error::PoolTimedOut) => return Err(ApiError::busy()),
        Err(err) => return Err(err.into()),
    };
    let queued = derived::queued(&mut tx, CHUNK).await?;
    if queued.is_empty() {
        return Ok(0);
    }
    let mut viewers = Viewers::load(&mut tx).await?;
    for page in &queued {
        // A page that can't be derived leaves the queue too, hidden (never blocking the rest).
        refresh_or_forget(&mut tx, &mut viewers, page.id, page.queued_at).await?;
        derived::dequeue(&mut tx, page.seq).await?;
    }
    tx.commit().await?;
    Ok(queued.len())
}

/// Rebuilds every viewer's derived data from scratch (`loreforge reindex`): tables of keys that
/// are no longer viewers go, the others are emptied, and every page is derived again. Hashes are
/// kept, so `visible_changed_at` only moves where a viewer's content really changed. Returns how
/// many pages were derived.
pub async fn reindex(db: &Db, now: impl Fn() -> i64) -> Result<usize, ApiError> {
    let mut tx = db.write().await?;
    let players: Vec<String> = derived::active_players(&mut *tx)
        .await?
        .into_iter()
        .map(|player| player.hyphenated().to_string())
        .collect();
    for (key, table) in derived::slots(&mut *tx).await? {
        if key == DM_KEY || players.contains(&key) {
            derived::fts_clear(&mut tx, table).await?;
        } else {
            derived::drop_slot(&mut tx, &key).await?;
        }
    }
    derived::delete_states_not_of(&mut tx, &players).await?;
    derived::enqueue_all(&mut tx, now()).await?;
    tx.commit().await?;

    let mut total = 0;
    loop {
        let done = run_chunk(db).await?;
        if done == 0 {
            break;
        }
        total += done;
    }
    let mut tx = db.write().await?;
    for (_, table) in derived::slots(&mut *tx).await? {
        derived::fts_optimize(&mut tx, table).await?;
    }
    tx.commit().await?;
    Ok(total)
}
