//! Relation writes shared by the REST handlers and the agent tools (ADR-146). Callers validate
//! nothing but the shape of their input: the content is validated here, inside the transaction
//! they opened. Relation writes never change either page's `version`, revisions or `updatedAt`, so
//! an open page editor stays valid while relations change (ADR-075).

use std::collections::BTreeSet;

use loreforge_domain::audience::Audience;
use loreforge_domain::dates::InWorldDate;
use loreforge_domain::fields::SectionFields;
use loreforge_domain::pages::{audience_widens, live_relation_changes};
use loreforge_domain::relations::{
    RelationCandidate, RelationContent, RelationError, RelationInputError, RelationKind, RelationNotes,
    RelationView, check_endpoints, project_relation_reply, same_relation,
};
use loreforge_domain::viewer::Viewer;
use loreforge_domain::visibility::Projected;
use sqlx::SqliteConnection;
use uuid::Uuid;

use crate::http::ApiError;
use crate::repo::relations::{self, RelationWrite};
use crate::services::actor::WriteActor;
use crate::services::content::{check_new_players, load_page, validate_audience};
use crate::services::derive;

fn relation_error(err: RelationError) -> ApiError {
    ApiError::invalid_field(err.code(), err.message(), err.field())
}

pub fn content_error(err: RelationInputError) -> ApiError {
    ApiError::invalid_field(err.error.code(), err.error.message(), err.field)
}

/// A relation by id, as long as both ends are out of the trash. One with a trashed end doesn't
/// exist for anyone, DMs included, until the page comes back (SPEC §5.1): it answers 404 like a
/// missing one, and can't be changed or deleted meanwhile.
pub async fn find_live(conn: &mut SqliteConnection, id: Uuid) -> Result<RelationCandidate, ApiError> {
    relations::find(&mut *conn, id)
        .await?
        .map(relations::RelationRow::into_candidate)
        .transpose()?
        .filter(|candidate| candidate.effective().is_some())
        .ok_or_else(ApiError::not_found)
}

/// Whether some player can see this relation now (its audience and both pages allow it). A read
/// with no side effect, for the built-in chat's cards (ADR-150). `NotFound` like `find_live`.
pub async fn is_live_for_players(conn: &mut SqliteConnection, id: Uuid) -> Result<bool, ApiError> {
    Ok(find_live(conn, id)
        .await?
        .effective()
        .is_some_and(|audience| audience != Audience::Dm))
}

pub fn version_conflict() -> ApiError {
    ApiError::conflict(
        "version_conflict",
        "Someone else changed this relation. Reload it, or overwrite their changes.",
    )
}

/// Player ids named in a relation's audience and notes.
fn player_ids(audience: &Audience, notes: &RelationNotes) -> BTreeSet<Uuid> {
    let mut ids: BTreeSet<Uuid> = audience.player_ids().cloned().unwrap_or_default();
    for slot in SectionFields::slots(notes) {
        for audience in slot.audiences() {
            if let Some(players) = audience.player_ids() {
                ids.extend(players.iter().copied());
            }
        }
    }
    ids
}

/// Checks that `kind` fits from `source` to `target` (SPEC §5.3): the pages' kinds and subtypes,
/// no second copy of the relation, and the kind's limit at each end. `except` is the id of a stored
/// relation being changed into this one, which doesn't count as its own copy.
async fn check_shape(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    kind: RelationKind,
    (source, target): (Uuid, Uuid),
    except: Option<Uuid>,
) -> Result<(), ApiError> {
    let missing = |field: &'static str| {
        ApiError::invalid_field(
            "invalid_relation_page",
            "Choose pages that exist and aren't in the trash.",
            field,
        )
    };
    let source = load_page(&mut *conn, viewer, source)
        .await?
        .ok_or_else(|| missing("sourcePageId"))?;
    let target = load_page(&mut *conn, viewer, target)
        .await?
        .ok_or_else(|| missing("targetPageId"))?;
    let target_is_deity = target.sheet.as_ref().is_some_and(|sheet| sheet.is_deity());
    check_endpoints(
        kind,
        (source.id, source.kind),
        (target.id, target.kind),
        target_is_deity,
    )
    .map_err(relation_error)?;
    let existing = relations::between(&mut *conn, kind, source.id, target.id).await?;
    if existing
        .into_iter()
        .any(|(id, pair)| except != Some(id) && same_relation(kind, pair, (source.id, target.id)))
    {
        return Err(relation_error(RelationError::Duplicate));
    }
    let meta = kind.meta();
    for (page, as_source, max) in [
        (source.id, true, meta.source_max),
        (target.id, false, meta.target_max),
    ] {
        // A changed relation never counts here itself: it had another kind, or the other end.
        if let Some(max) = max
            && relations::count_at(&mut *conn, page, kind, as_source).await? >= i64::from(max)
        {
            return Err(relation_error(RelationError::Cardinality));
        }
    }
    Ok(())
}

/// The written relation, as `viewer` sees it from its source.
pub async fn relation_view(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    id: Uuid,
) -> Result<Projected<RelationView>, ApiError> {
    let candidate = relations::find(&mut *conn, id)
        .await?
        .ok_or_else(|| ApiError::internal("relation vanished after write"))?
        .into_candidate()?;
    project_relation_reply(viewer, candidate.record.source, &candidate)
        .ok_or_else(|| ApiError::internal("a DM can't see a relation between visible pages"))
}

/// A relation to create.
pub struct NewRelation {
    pub source: Uuid,
    pub target: Uuid,
    pub kind: RelationKind,
    /// Not validated yet.
    pub content: RelationContent,
    pub audience: Audience,
}

/// Changes to a relation: absent is unchanged, `Some(None)` clears.
#[derive(Default)]
pub struct RelationPatch {
    pub kind: Option<RelationKind>,
    pub source: Option<Uuid>,
    pub custom_label: Option<Option<String>>,
    pub custom_inverse: Option<Option<String>>,
    pub descriptor: Option<Option<String>>,
    pub attitude_forward: Option<Option<i8>>,
    pub attitude_backward: Option<Option<i8>>,
    pub since: Option<Option<InWorldDate>>,
    pub until: Option<Option<InWorldDate>>,
    pub notes: Option<RelationNotes>,
    pub audience: Option<Audience>,
}

/// Creates a relation between two pages outside the trash. `row_now` stamps the row and
/// `derive_now` the derived state (the REST handlers have always used two clocks).
pub async fn create_relation(
    tx: &mut SqliteConnection,
    actor: &WriteActor,
    row_now: i64,
    derive_now: i64,
    new: NewRelation,
) -> Result<Uuid, ApiError> {
    let viewer = actor.viewer();
    let NewRelation {
        source,
        target,
        kind,
        content,
        audience,
    } = new;
    let content = content.validate(kind).map_err(content_error)?;
    let audience = audience.normalized();
    check_shape(&mut *tx, &viewer, kind, (source, target), None).await?;
    validate_audience(&mut *tx, &audience).await?;
    check_new_players(
        &mut *tx,
        &BTreeSet::new(),
        &player_ids(&Audience::Dm, &content.notes),
        "notes",
    )
    .await?;
    let id = Uuid::now_v7();
    relations::insert(
        &mut *tx,
        &RelationWrite {
            id,
            source,
            target,
            kind,
            content: &content,
            audience: &audience,
            version: 1,
            by: actor.user_id,
            now: row_now,
        },
    )
    .await?;
    // Both pages show it: their derived state follows in this transaction (ADR-117).
    derive::refresh_pages(&mut *tx, &[source, target], derive_now).await?;
    Ok(id)
}

/// Changes a relation's kind, direction, content or audience, based on `expected_version`.
pub async fn update_relation(
    tx: &mut SqliteConnection,
    actor: &WriteActor,
    row_now: i64,
    derive_now: i64,
    id: Uuid,
    expected_version: i64,
    patch: RelationPatch,
) -> Result<(), ApiError> {
    let viewer = actor.viewer();
    let candidate = find_live(&mut *tx, id).await?;
    let stored = candidate.record.clone();
    if stored.version != expected_version {
        return Err(version_conflict());
    }
    let kind = patch.kind.unwrap_or(stored.kind);
    let (source, target) = match patch.source {
        None => (stored.source, stored.target),
        Some(page) if page == stored.source => (stored.source, stored.target),
        Some(page) if page == stored.target => (stored.target, stored.source),
        Some(_) => {
            return Err(ApiError::invalid_field(
                "invalid_relation_page",
                "A relation keeps its two pages. To link other pages, create another relation.",
                "sourcePageId",
            ));
        }
    };
    if (kind != stored.kind || source != stored.source) && !actor.can_widen && stored.audience != Audience::Dm
    {
        // The sheet gates at each end depend on the kind and the side, so a new kind or direction
        // could make a published relation visible to players that it wasn't to before.
        return Err(crate::services::pages::needs_publish_scope());
    }
    if kind != stored.kind || source != stored.source {
        // What doesn't fit is the new kind or direction, whichever end it shows at.
        check_shape(&mut *tx, &viewer, kind, (source, target), Some(stored.id))
            .await
            .map_err(|err| {
                err.at_field(if kind == stored.kind {
                    "sourcePageId"
                } else {
                    "kind"
                })
            })?;
    }
    let before = player_ids(&stored.audience, &stored.content.notes);
    let mut content = stored.content.clone();
    if source != stored.source {
        // Turned around: what each page says of the other stays with that page.
        std::mem::swap(&mut content.attitude_forward, &mut content.attitude_backward);
        std::mem::swap(&mut content.custom_label, &mut content.custom_inverse);
    }
    if kind != stored.kind && kind != RelationKind::Custom {
        // Only custom relations carry labels of their own.
        content.custom_label = None;
        content.custom_inverse = None;
    }
    if let Some(value) = patch.custom_label {
        content.custom_label = value;
    }
    if let Some(value) = patch.custom_inverse {
        content.custom_inverse = value;
    }
    if let Some(value) = patch.descriptor {
        content.descriptor = value;
    }
    if let Some(value) = patch.attitude_forward {
        content.attitude_forward = value;
    }
    if let Some(value) = patch.attitude_backward {
        content.attitude_backward = value;
    }
    if let Some(value) = patch.since {
        content.since = value;
    }
    if let Some(value) = patch.until {
        content.until = value;
    }
    if let Some(notes) = patch.notes {
        content.notes = notes;
    }
    let content = content.validate(kind).map_err(content_error)?;
    if !actor.can_widen
        && let Some(effective) = candidate.effective()
        && !live_relation_changes(
            &effective,
            &stored.content,
            &content,
            kind != stored.kind || source != stored.source,
        )
        .is_ok()
    {
        // Players can already see this relation (ADR-146).
        return Err(ApiError::invalid_field(
            "needs_publish_scope",
            "Players can already see this relation. A token without the publish scope can only change its DM-only notes.",
            "notes",
        ));
    }
    let audience = patch
        .audience
        .map_or(stored.audience.clone(), Audience::normalized);
    // Belt and braces: only a caller that may publish changes who sees a relation.
    if !actor.can_widen && audience_widens(&stored.audience, &audience) {
        return Err(crate::services::pages::needs_publish_scope());
    }
    if audience != stored.audience {
        validate_audience(&mut *tx, &audience).await?;
    }
    // The audience was checked whole above, so any new id left unchecked came in the notes.
    check_new_players(&mut *tx, &before, &player_ids(&audience, &content.notes), "notes").await?;
    let written = relations::update(
        &mut *tx,
        &RelationWrite {
            id,
            source,
            target,
            kind,
            content: &content,
            audience: &audience,
            version: stored.version + 1,
            by: actor.user_id,
            now: row_now,
        },
        expected_version,
    )
    .await?;
    if !written {
        return Err(version_conflict());
    }
    derive::refresh_pages(&mut *tx, &[source, target], derive_now).await
}

/// Deletes a relation (from both pages at once).
pub async fn delete_relation(
    tx: &mut SqliteConnection,
    _actor: &WriteActor,
    derive_now: i64,
    id: Uuid,
) -> Result<(), ApiError> {
    let stored = find_live(&mut *tx, id).await?.record;
    if !relations::delete(&mut *tx, id).await? {
        return Err(ApiError::not_found());
    }
    derive::refresh_pages(&mut *tx, &[stored.source, stored.target], derive_now).await
}
