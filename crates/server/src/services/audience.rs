//! Who may see what, changed one object at a time (ADR-148): the writes behind the agents'
//! `set_audience`. A page's sections, fields and secret blocks and a relation's notes are saved
//! through the same page and relation services as every other edit, so versions, revisions,
//! derived state and the no-widening rules apply unchanged. A request that changes nothing writes
//! nothing. No HTTP and no MCP types here.

use loreforge_domain::audience::Audience;
use loreforge_domain::kinds::SlotAudienceError;
use loreforge_domain::pages::PageRecord;
use sqlx::SqliteConnection;
use uuid::Uuid;

use crate::agent::ToolError;
use crate::services::actor::WriteActor;
use crate::services::content::load_page;
use crate::services::pages::{self, PagePatch, SheetInput};
use crate::services::relations::{self as rel, RelationPatch};

/// Which part of a page.
#[derive(Debug, Clone)]
pub enum PagePart {
    Page,
    Section { group: String },
    Field { group: String, field: String },
    SecretBlock { id: Uuid },
}

fn coded(field: &str, message: &str, code: &str) -> ToolError {
    ToolError::InvalidArgs(format!("{field}: {message} ({code})"))
}

fn slot_error(err: SlotAudienceError) -> ToolError {
    match err {
        SlotAudienceError::UnknownGroup => {
            coded("group", "unknown group; see describe_kind", "unknown_group")
        }
        SlotAudienceError::UnknownField => {
            coded("field", "unknown field; see describe_kind", "unknown_field")
        }
        SlotAudienceError::DmGroup => {
            ToolError::InvalidArgs("group: the DM group is always DM-only".to_owned())
        }
        SlotAudienceError::Sheet(_) => ToolError::Internal,
    }
}

fn stored(sheet: &loreforge_domain::kinds::Sheet) -> String {
    sheet.to_stored()
}

/// Sets (or, with `None`, clears: only sections and fields) the audience of a part of a page,
/// based on `version`. Returns whether anything was written.
pub async fn set_page_audience(
    tx: &mut SqliteConnection,
    actor: &WriteActor,
    now: i64,
    id: Uuid,
    version: i64,
    part: PagePart,
    audience: Option<Audience>,
) -> Result<bool, ToolError> {
    let page: PageRecord = load_page(&mut *tx, &actor.viewer(), id)
        .await?
        .ok_or(ToolError::NotFound)?;
    if page.version != version {
        return Err(ToolError::VersionConflict {
            current_version: page.version,
        });
    }
    let audience = audience.map(Audience::normalized);
    let patch = match part {
        PagePart::Page => {
            let Some(audience) = audience else {
                return Err(ToolError::InvalidArgs(
                    "audience: a page has its own audience".to_owned(),
                ));
            };
            if page.audience == audience {
                return Ok(false);
            }
            PagePatch {
                audience: Some(audience),
                ..PagePatch::default()
            }
        }
        PagePart::Section { group } => sheet_patch(&page, &group, None, audience)?,
        PagePart::Field { group, field } => sheet_patch(&page, &group, Some(&field), audience)?,
        PagePart::SecretBlock { id: block } => {
            let Some(audience) = audience else {
                return Err(ToolError::InvalidArgs(
                    "audience: a secret block has its own audience".to_owned(),
                ));
            };
            if let Some(body) = page.body.set_secret_audience(block, audience.clone()) {
                if body == page.body {
                    return Ok(false);
                }
                PagePatch {
                    body: Some(body),
                    ..PagePatch::default()
                }
            } else if let Some(sheet) = page
                .sheet
                .as_ref()
                .and_then(|sheet| sheet.set_secret_audience(block, &audience))
            {
                if stored(&sheet) == stored(page.sheet.as_ref().ok_or(ToolError::NotFound)?) {
                    return Ok(false);
                }
                PagePatch {
                    sheet: Some(SheetInput::Parsed(sheet)),
                    ..PagePatch::default()
                }
            } else {
                return Err(ToolError::NotFound);
            }
        }
    };
    if patch.sheet.is_none() && patch.body.is_none() && patch.audience.is_none() {
        return Ok(false);
    }
    pages::update_page(&mut *tx, actor, now, id, version, patch)
        .await
        .map_err(ToolError::from)?;
    Ok(true)
}

fn sheet_patch(
    page: &PageRecord,
    group: &str,
    field: Option<&str>,
    audience: Option<Audience>,
) -> Result<PagePatch, ToolError> {
    let sheet = page
        .sheet
        .as_ref()
        .ok_or_else(|| ToolError::InvalidArgs("This kind of page has no sheet.".to_owned()))?;
    let changed = sheet
        .set_slot_audience(group, field, audience)
        .map_err(slot_error)?;
    if stored(&changed) == stored(sheet) {
        return Ok(PagePatch::default());
    }
    Ok(PagePatch {
        sheet: Some(SheetInput::Parsed(changed)),
        ..PagePatch::default()
    })
}

/// Which part of a relation.
#[derive(Debug, Clone)]
pub enum RelationPart {
    Relation,
    Note { slot: String },
}

/// Sets the audience of a relation or of one of its notes, based on `version`. Returns whether
/// anything was written.
pub async fn set_relation_audience(
    tx: &mut SqliteConnection,
    actor: &WriteActor,
    now: i64,
    id: Uuid,
    version: i64,
    part: RelationPart,
    audience: Audience,
) -> Result<bool, ToolError> {
    let stored = rel::find_live(&mut *tx, id).await?.record;
    if stored.version != version {
        return Err(ToolError::VersionConflict {
            current_version: stored.version,
        });
    }
    let audience = audience.normalized();
    let patch = match part {
        RelationPart::Relation => {
            if stored.audience == audience {
                return Ok(false);
            }
            RelationPatch {
                audience: Some(audience),
                ..RelationPatch::default()
            }
        }
        RelationPart::Note { slot } => {
            let notes = stored
                .content
                .notes
                .with_slot_audience(&slot, Some(audience))
                .ok_or_else(|| coded("note", "unknown note", "unknown_note"))?;
            if notes == stored.content.notes {
                return Ok(false);
            }
            RelationPatch {
                notes: Some(notes),
                ..RelationPatch::default()
            }
        }
    };
    rel::update_relation(&mut *tx, actor, now, now, id, version, patch)
        .await
        .map_err(ToolError::from)?;
    Ok(true)
}
