//! What an agent may learn about a page kind: its sheet's groups and fields (`describe_kind`).
//!
//! This is static, non-secret metadata, the same source as `loreforge kinds-meta`; it is built as
//! a [`Projected`] so the agent layer only ever hands out projector output (INV-2). Labels are
//! humanized keys: the English labels live only in the web locales.

use std::fmt::Write as _;

use serde::Serialize;

use super::{KindMeta, meta};
use crate::fields::{DefaultAudience, FieldMeta, FieldType, OptionGroup};
use crate::pages::PageKind;
use crate::richtext::{escape_text, humanize};
use crate::visibility::Projected;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldDescriptionView {
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub ty: FieldType,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub option_groups: Vec<OptionGroupView>,
    /// Selects: a free value ("Other") is allowed.
    pub custom: bool,
    /// Text: the longest value; lists: the most items. 0 when not applicable.
    pub max: usize,
    /// The field is DM-only until the DM shares it.
    pub dm_only_by_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionGroupView {
    pub key: String,
    pub options: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupDescriptionView {
    pub key: String,
    pub label: String,
    /// Always DM-only (the "DM" group of a sheet).
    pub dm_only: bool,
    pub fields: Vec<FieldDescriptionView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelationFieldDescriptionView {
    pub key: String,
    pub group: String,
    /// The relation kinds the field lists.
    pub kinds: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KindDescriptionView {
    pub kind: PageKind,
    pub groups: Vec<GroupDescriptionView>,
    pub relation_fields: Vec<RelationFieldDescriptionView>,
    /// `group.field` keys shown as quick facts in page lists.
    pub list_facts: Vec<String>,
    pub allowed_parents: Vec<PageKind>,
    pub allowed_children: Vec<PageKind>,
}

fn field(meta: &FieldMeta) -> FieldDescriptionView {
    let option_groups = |group: &OptionGroup| OptionGroupView {
        key: group.key.to_owned(),
        options: group.options.iter().map(|o| (*o).to_owned()).collect(),
    };
    FieldDescriptionView {
        key: meta.key.to_owned(),
        label: humanize(meta.key),
        ty: meta.ty,
        options: meta.options.iter().map(|o| (*o).to_owned()).collect(),
        option_groups: meta.option_groups.iter().map(option_groups).collect(),
        custom: meta.custom,
        max: meta.max,
        dm_only_by_default: meta.default_audience == DefaultAudience::Dm,
    }
}

fn describe(kind: &KindMeta) -> KindDescriptionView {
    KindDescriptionView {
        kind: kind.kind,
        groups: kind
            .groups
            .iter()
            .map(|group| GroupDescriptionView {
                key: group.key.to_owned(),
                label: humanize(group.key),
                dm_only: group.dm_only,
                fields: group.fields.iter().map(field).collect(),
            })
            .collect(),
        relation_fields: kind
            .relation_fields
            .iter()
            .map(|f| RelationFieldDescriptionView {
                key: f.key.to_owned(),
                group: f.group.to_owned(),
                kinds: f.kinds.iter().map(|k| k.key().to_owned()).collect(),
            })
            .collect(),
        list_facts: kind
            .list_facts
            .iter()
            .map(|fact| format!("{}.{}", fact.group, fact.field))
            .collect(),
        allowed_parents: kind.allowed_parents.clone(),
        allowed_children: kind.allowed_children.clone(),
    }
}

/// The fields of one page kind. Static for everyone: it holds no world content.
pub fn describe_kind(kind: PageKind) -> Projected<KindDescriptionView> {
    let meta = meta();
    let description = meta
        .kinds
        .iter()
        .find(|candidate| candidate.kind == kind)
        .map(describe)
        .unwrap_or_else(|| KindDescriptionView {
            kind,
            groups: Vec::new(),
            relation_fields: Vec::new(),
            list_facts: Vec::new(),
            allowed_parents: Vec::new(),
            allowed_children: Vec::new(),
        });
    Projected::new(description)
}

fn kind_names(kinds: &[PageKind]) -> String {
    if kinds.is_empty() {
        return "none".to_owned();
    }
    kinds.iter().map(|k| k.as_str()).collect::<Vec<_>>().join(", ")
}

/// The kind as Markdown: one section per group, one bullet per field.
pub fn kind_markdown(view: &Projected<KindDescriptionView>) -> String {
    let kind = view.get();
    let mut out = format!(
        "# Page kind: {} (`{}`)\n\nMay sit under: {}. May contain: {}.",
        humanize(kind.kind.as_str()),
        kind.kind.as_str(),
        kind_names(&kind.allowed_parents),
        kind_names(&kind.allowed_children)
    );
    if kind.groups.is_empty() {
        out.push_str("\n\nThis kind has no sheet: it is a title, a summary and a rich-text body.");
    }
    for group in &kind.groups {
        let _ = write!(
            out,
            "\n\n## {} (`{}`){}\n",
            escape_text(&group.label),
            group.key,
            if group.dm_only { " — DM only" } else { "" }
        );
        for field in &group.fields {
            let _ = write!(out, "\n- `{}` ({:?})", field.key, field.ty);
            if field.dm_only_by_default {
                out.push_str(" — DM only until shared");
            }
            if !field.options.is_empty() {
                let _ = write!(out, " — options: {}", field.options.join(", "));
                if field.custom {
                    out.push_str(", or a free value");
                }
            }
            for group in &field.option_groups {
                let _ = write!(out, " [{}: {}]", group.key, group.options.join(", "));
            }
        }
    }
    if !kind.relation_fields.is_empty() {
        out.push_str("\n\n## Relation fields\n");
        for f in &kind.relation_fields {
            let _ = write!(out, "\n- `{}.{}` — {}", f.group, f.key, f.kinds.join(", "));
        }
    }
    if !kind.list_facts.is_empty() {
        let _ = write!(
            out,
            "\n\nQuick facts in page lists: {}.",
            kind.list_facts.join(", ")
        );
    }
    out.push('\n');
    out
}
