//! A relation as stored, and the rules for writing one (SPEC §5.3).

use time::OffsetDateTime;
use uuid::Uuid;

use super::{RelationKind, TargetRule};
use crate::audience::Audience;
use crate::dates::InWorldDate;
use crate::fields::{FieldError, SectionFields};
use crate::pages::PageKind;
use crate::section;

section! {
    /// The notes on a relation (SPEC §5.3), each with its own audience inside the relation's.
    /// Shared secrets stay DM-only until explicitly shared.
    plain pub struct RelationNotes {
        nicknames "nicknames": LongText,
        reason "reason": LongText,
        commonalities "commonalities": LongText,
        acquaintances "acquaintances": LongText,
        legal_status "legalStatus": LongText,
        shared_secrets "sharedSecrets": LongText @dm,
    }
}

/// A relation as loaded by the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationRecord {
    pub id: Uuid,
    pub source: Uuid,
    pub target: Uuid,
    pub kind: RelationKind,
    pub content: RelationContent,
    pub audience: Audience,
    pub version: i64,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// Everything about a relation besides its endpoints, kind and audience.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RelationContent {
    /// Custom relations: the label read from the source ("sworn shield of").
    pub custom_label: Option<String>,
    /// Custom relations: the label read from the target ("protected by").
    pub custom_inverse: Option<String>,
    /// Free text such as "older brother".
    pub descriptor: Option<String>,
    /// The source's attitude toward the target, −3…+3.
    pub attitude_forward: Option<i8>,
    /// The target's attitude toward the source, −3…+3.
    pub attitude_backward: Option<i8>,
    pub since: Option<InWorldDate>,
    pub until: Option<InWorldDate>,
    pub notes: RelationNotes,
}

/// Why a relation was rejected. Each variant maps to a stable error code and request field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RelationError {
    #[error("a page can't have a relation to itself")]
    SelfRelation,
    #[error("this relation doesn't start at this kind of page")]
    SourceKind,
    #[error("this relation can't point at this kind of page")]
    TargetKind,
    #[error("this relation needs a particular target (e.g. a deity)")]
    TargetRule,
    #[error("the page already has as many relations of this kind as it may")]
    Cardinality,
    #[error("the same relation already exists")]
    Duplicate,
    #[error("custom relations need a label and an inverse label (1–60 characters); other kinds take none")]
    InvalidLabel,
    #[error("the descriptor is at most 100 characters on one line")]
    InvalidDescriptor,
    #[error("attitudes run from −3 to +3")]
    InvalidAttitude,
    #[error("the date is not valid")]
    InvalidDate,
    #[error("a note is too long")]
    InvalidNote,
}

impl RelationError {
    pub const ALL: [Self; 11] = [
        Self::SelfRelation,
        Self::SourceKind,
        Self::TargetKind,
        Self::TargetRule,
        Self::Cardinality,
        Self::Duplicate,
        Self::InvalidLabel,
        Self::InvalidDescriptor,
        Self::InvalidAttitude,
        Self::InvalidDate,
        Self::InvalidNote,
    ];

    pub const fn code(self) -> &'static str {
        match self {
            Self::SelfRelation => "relation_to_self",
            Self::SourceKind => "relation_source_kind",
            Self::TargetKind => "relation_target_kind",
            Self::TargetRule => "relation_target_rule",
            Self::Cardinality => "relation_cardinality",
            Self::Duplicate => "relation_exists",
            Self::InvalidLabel => "invalid_relation_label",
            Self::InvalidDescriptor => "invalid_descriptor",
            Self::InvalidAttitude => "invalid_attitude",
            Self::InvalidDate => "invalid_date",
            Self::InvalidNote => "invalid_note",
        }
    }

    /// A short English description for the error body (the web app shows its own translation).
    pub const fn message(self) -> &'static str {
        match self {
            Self::SelfRelation => "A page can't have a relation to itself.",
            Self::SourceKind => "This kind of relation doesn't start at this kind of page.",
            Self::TargetKind => "This kind of relation can't point at this kind of page.",
            Self::TargetRule => "This relation needs a fitting target, such as a deity.",
            Self::Cardinality => "The page already has as many relations of this kind as it may.",
            Self::Duplicate => "This relation already exists.",
            Self::InvalidLabel => {
                "Custom relations need a label and an inverse label of up to 60 characters."
            }
            Self::InvalidDescriptor => "The descriptor is at most 100 characters on one line.",
            Self::InvalidAttitude => "Attitudes run from -3 to +3.",
            Self::InvalidDate => "The date is not valid.",
            Self::InvalidNote => "A note is too long.",
        }
    }

    pub const fn field(self) -> &'static str {
        match self {
            Self::SelfRelation | Self::TargetKind | Self::TargetRule | Self::Duplicate => "targetPageId",
            Self::SourceKind => "sourcePageId",
            Self::Cardinality => "kind",
            Self::InvalidLabel => "customLabel",
            Self::InvalidDescriptor => "descriptor",
            Self::InvalidAttitude => "attitudeForward",
            Self::InvalidDate => "since",
            Self::InvalidNote => "notes",
        }
    }
}

fn one_line(raw: Option<String>, max: usize) -> Result<Option<String>, ()> {
    let Some(raw) = raw else { return Ok(None) };
    let value = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if value.is_empty() {
        return Ok(None);
    }
    if value.chars().count() > max || value.chars().any(char::is_control) {
        return Err(());
    }
    Ok(Some(value))
}

impl RelationContent {
    /// Checks and normalizes everything but the endpoints. Stateless like sheet validation: a
    /// shared-secrets note without an audience is stored DM-only every time (ADR-075).
    pub fn validate(mut self, kind: RelationKind) -> Result<Self, RelationError> {
        self.custom_label = one_line(self.custom_label, 60).map_err(|()| RelationError::InvalidLabel)?;
        self.custom_inverse = one_line(self.custom_inverse, 60).map_err(|()| RelationError::InvalidLabel)?;
        let labelled = self.custom_label.is_some() && self.custom_inverse.is_some();
        let unlabelled = self.custom_label.is_none() && self.custom_inverse.is_none();
        if (kind == RelationKind::Custom && !labelled) || (kind != RelationKind::Custom && !unlabelled) {
            return Err(RelationError::InvalidLabel);
        }
        self.descriptor = one_line(self.descriptor, 100).map_err(|()| RelationError::InvalidDescriptor)?;
        for attitude in [self.attitude_forward, self.attitude_backward]
            .into_iter()
            .flatten()
        {
            if !(-3..=3).contains(&attitude) {
                return Err(RelationError::InvalidAttitude);
            }
        }
        self.since = self
            .since
            .map(InWorldDate::validate)
            .transpose()
            .map_err(|_| RelationError::InvalidDate)?;
        self.until = self
            .until
            .map(InWorldDate::validate)
            .transpose()
            .map_err(|_| RelationError::InvalidDate)?;
        for (slot, meta) in SectionFields::slots_mut(&mut self.notes)
            .into_iter()
            .zip(RelationNotes::FIELDS)
        {
            slot.validate(meta)
                .map_err(|_: FieldError| RelationError::InvalidNote)?;
        }
        Ok(self)
    }
}

/// Checks that a relation of `kind` may join these pages (catalogue kinds and rules; the caller
/// checks cardinality and duplicates against stored rows).
pub fn check_endpoints(
    kind: RelationKind,
    source: (Uuid, PageKind),
    target: (Uuid, PageKind),
    target_is_deity: bool,
) -> Result<(), RelationError> {
    if source.0 == target.0 {
        return Err(RelationError::SelfRelation);
    }
    let meta = kind.meta();
    if !meta.sources.allows(source.1) {
        return Err(RelationError::SourceKind);
    }
    if !meta.targets.allows(target.1) {
        return Err(RelationError::TargetKind);
    }
    match meta.target_rule {
        Some(TargetRule::Deity) if !target_is_deity => Err(RelationError::TargetRule),
        Some(TargetRule::SameKind) if source.1 != target.1 => Err(RelationError::TargetRule),
        _ => Ok(()),
    }
}

/// Whether two relations are the same one (for symmetric kinds, in either direction). Custom
/// relations may repeat: their labels tell them apart.
pub fn same_relation(kind: RelationKind, a: (Uuid, Uuid), b: (Uuid, Uuid)) -> bool {
    if kind == RelationKind::Custom {
        return false;
    }
    a == b || (kind.meta().symmetric && a == (b.1, b.0))
}
