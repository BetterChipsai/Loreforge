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

impl RelationNotes {
    /// A copy where the note `slot` (a key such as `sharedSecrets`) has `audience` and nothing
    /// else changed; `None` clears the slot's own audience. `None` when there is no such slot.
    pub fn with_slot_audience(&self, slot: &str, audience: Option<Audience>) -> Option<Self> {
        if !Self::FIELDS.iter().any(|meta| meta.key == slot) {
            return None;
        }
        let mut data = serde_json::to_value(self).ok()?;
        let entry = data
            .as_object_mut()?
            .entry(slot.to_owned())
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()))
            .as_object_mut()?;
        match audience {
            Some(audience) => {
                entry.insert(
                    "audience".to_owned(),
                    serde_json::to_value(audience.normalized()).ok()?,
                );
            }
            None => {
                entry.remove("audience");
            }
        }
        serde_json::from_value(data).ok()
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

    /// The request field an endpoint or catalogue error is about. Content errors name the field
    /// they were found in through [`RelationInputError`] instead.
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

/// Rejected relation content: what was wrong, and the request field it was found in (ADR-060:
/// `attitudeBackward`, not `attitudeForward`, when the backward attitude is out of range).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{field}: {error}")]
pub struct RelationInputError {
    pub error: RelationError,
    pub field: &'static str,
}

impl RelationError {
    const fn at(self, field: &'static str) -> RelationInputError {
        RelationInputError { error: self, field }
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
    pub fn validate(mut self, kind: RelationKind) -> Result<Self, RelationInputError> {
        use RelationError::{InvalidAttitude, InvalidDate, InvalidDescriptor, InvalidLabel, InvalidNote};
        self.custom_label = one_line(self.custom_label, 60).map_err(|()| InvalidLabel.at("customLabel"))?;
        self.custom_inverse =
            one_line(self.custom_inverse, 60).map_err(|()| InvalidLabel.at("customInverse"))?;
        if kind == RelationKind::Custom {
            // Both labels: name the first one missing.
            if self.custom_label.is_none() {
                return Err(InvalidLabel.at("customLabel"));
            }
            if self.custom_inverse.is_none() {
                return Err(InvalidLabel.at("customInverse"));
            }
        } else if self.custom_label.is_some() {
            return Err(InvalidLabel.at("customLabel"));
        } else if self.custom_inverse.is_some() {
            return Err(InvalidLabel.at("customInverse"));
        }
        self.descriptor = one_line(self.descriptor, 100).map_err(|()| InvalidDescriptor.at("descriptor"))?;
        for (attitude, field) in [
            (self.attitude_forward, "attitudeForward"),
            (self.attitude_backward, "attitudeBackward"),
        ] {
            if attitude.is_some_and(|attitude| !(-3..=3).contains(&attitude)) {
                return Err(InvalidAttitude.at(field));
            }
        }
        self.since = self
            .since
            .map(InWorldDate::validate)
            .transpose()
            .map_err(|_| InvalidDate.at("since"))?;
        self.until = self
            .until
            .map(InWorldDate::validate)
            .transpose()
            .map_err(|_| InvalidDate.at("until"))?;
        for (slot, meta) in SectionFields::slots_mut(&mut self.notes)
            .into_iter()
            .zip(RelationNotes::FIELDS)
        {
            slot.validate(meta)
                .map_err(|_: FieldError| InvalidNote.at("notes"))?;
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::gated::Gated;

    fn date(display: &str, sort_key: i64) -> InWorldDate {
        InWorldDate {
            sort_key,
            display: display.to_owned(),
            parts: None,
        }
    }

    fn rejected(kind: RelationKind, content: RelationContent) -> (&'static str, &'static str) {
        let error = content.validate(kind).unwrap_err();
        (error.error.code(), error.field)
    }

    #[test]
    fn content_errors_name_the_request_field_they_were_found_in() {
        let custom = |label: Option<&str>, inverse: Option<&str>| RelationContent {
            custom_label: label.map(str::to_owned),
            custom_inverse: inverse.map(str::to_owned),
            ..RelationContent::default()
        };
        let label = "invalid_relation_label";
        let long = "x".repeat(61);
        for (content, kind, field) in [
            (
                custom(None, Some("protected by")),
                RelationKind::Custom,
                "customLabel",
            ),
            (
                custom(Some("sworn shield of"), None),
                RelationKind::Custom,
                "customInverse",
            ),
            (
                custom(Some(&long), Some("y")),
                RelationKind::Custom,
                "customLabel",
            ),
            (
                custom(Some("x"), Some("a\u{7}b")),
                RelationKind::Custom,
                "customInverse",
            ),
            (custom(Some("x"), None), RelationKind::FriendOf, "customLabel"),
            (custom(None, Some("y")), RelationKind::FriendOf, "customInverse"),
        ] {
            assert_eq!(rejected(kind, content), (label, field));
        }
        type Change = fn(&mut RelationContent);
        let content = |change: Change| {
            let mut content = RelationContent::default();
            change(&mut content);
            content
        };
        let cases: [(Change, &str, &str); 6] = [
            (
                |c| c.descriptor = Some("x".repeat(101)),
                "invalid_descriptor",
                "descriptor",
            ),
            (
                |c| c.attitude_forward = Some(4),
                "invalid_attitude",
                "attitudeForward",
            ),
            (
                |c| c.attitude_backward = Some(-4),
                "invalid_attitude",
                "attitudeBackward",
            ),
            (|c| c.since = Some(date("", 0)), "invalid_date", "since"),
            (
                |c| c.until = Some(date("Long ago", i64::MAX)),
                "invalid_date",
                "until",
            ),
            (
                |c| c.notes.reason = Gated::inherit("x".repeat(4001)),
                "invalid_note",
                "notes",
            ),
        ];
        for (change, code, field) in cases {
            assert_eq!(rejected(RelationKind::FriendOf, content(change)), (code, field));
        }
        // Whitespace (line breaks included) folds into single spaces; labels are one line.
        let folded = custom(Some(" sworn\nshield  of "), Some("protected by"))
            .validate(RelationKind::Custom)
            .unwrap();
        assert_eq!(folded.custom_label.as_deref(), Some("sworn shield of"));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod audience_tests {
    use super::*;

    #[test]
    fn a_note_audience_changes_alone() {
        let notes: RelationNotes = serde_json::from_value(serde_json::json!({
            "reason": {"value": "why", "audience": {"kind": "dm"}},
            "nicknames": {"value": "nick"},
        }))
        .unwrap();
        let shown = notes
            .with_slot_audience("reason", Some(Audience::AllPlayers))
            .unwrap();
        assert_eq!(shown.reason.audience, Some(Audience::AllPlayers));
        assert_eq!(shown.reason.value, notes.reason.value);
        assert_eq!(shown.nicknames, notes.nicknames);
        assert_eq!(
            shown.with_slot_audience("reason", Some(Audience::Dm)).unwrap(),
            notes
        );
        assert!(notes.with_slot_audience("nonsense", None).is_none());
    }
}
