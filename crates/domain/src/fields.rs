//! Sheet fields (SPEC §6): the field types, their static metadata, and the machinery that lets
//! generic code validate and project any kind's typed sheet.
//!
//! A kind declares its section groups with [`section!`](crate::section): a typed struct of
//! [`Gated`] fields plus a `FIELDS` metadata table. Generic code reaches every field of any section
//! through [`AnySlot`] and every section through [`AnySection`], so validation, projection,
//! references and the "Still hidden" list are written once (`crate::sheets`), not per kind.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::audience::Audience;
use crate::dates::InWorldDate;
use crate::gated::Gated;
use crate::richtext::{self, Doc, Image, ImageRef, MentionRef, MentionVisibility, SecretBlock};
use crate::viewer::Viewer;

/// The field types (SPEC §6 general rules). No kind has an image field of its own: a page's image
/// is common to every kind (ADR-105), and rich-text fields take images.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FieldType {
    /// One line of text.
    Text,
    /// Several lines of plain text.
    LongText,
    /// A rich-text prompt (secret blocks allowed).
    RichText,
    /// A whole number.
    Number,
    /// One option; `custom` fields also take "Other" with a free value.
    Select,
    /// Several options; `custom` fields also take free values (e.g. traits).
    MultiSelect,
    /// A list of short strings.
    List,
    /// An in-world date (SPEC §5.4).
    Date,
    /// A real-world calendar date, e.g. when a session was played.
    RealDate,
    /// A player account.
    Account,
    /// Several player accounts.
    Accounts,
    /// Several maps, in the order the DM chose; the first is the main map (a region's maps, a
    /// site's maps and floor plans).
    Maps,
}

/// The audience a field has when none is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DefaultAudience {
    /// Inherit the section's audience.
    Inherit,
    /// DMs only (e.g. a session's open threads, SPEC §6.4). Such a field never inherits: an
    /// absent audience is stored and read as DM-only, and sharing it takes an explicit audience.
    Dm,
}

/// Options of a grouped select (e.g. site types: settlement, structure, …).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionGroup {
    pub key: &'static str,
    pub options: &'static [&'static str],
}

/// Static metadata of one field. Exported to the web app (`meta.gen.ts`); labels and guiding
/// prompts live in the locale files under the same keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldMeta {
    pub key: &'static str,
    #[serde(rename = "type")]
    pub ty: FieldType,
    /// Option keys of selects, in display order.
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    pub options: &'static [&'static str],
    /// Grouped selects: the same options, grouped for display.
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    pub option_groups: &'static [OptionGroup],
    /// Selects: whether "Other" with a free value is allowed.
    pub custom: bool,
    /// Text types: the maximum length in characters. Lists: the maximum number of items.
    pub max: usize,
    pub default_audience: DefaultAudience,
}

impl FieldMeta {
    pub const fn new(key: &'static str, ty: FieldType) -> Self {
        let max = match ty {
            FieldType::Text => 200,
            FieldType::LongText => 4000,
            FieldType::MultiSelect => 200,
            FieldType::List | FieldType::Accounts => 50,
            FieldType::Maps => 10,
            _ => 0,
        };
        Self {
            key,
            ty,
            options: &[],
            option_groups: &[],
            custom: false,
            max,
            default_audience: DefaultAudience::Inherit,
        }
    }

    #[must_use]
    pub const fn max(mut self, max: usize) -> Self {
        self.max = max;
        self
    }

    #[must_use]
    pub const fn options(mut self, options: &'static [&'static str], custom: bool) -> Self {
        self.options = options;
        self.custom = custom;
        self
    }

    #[must_use]
    pub const fn grouped(mut self, groups: &'static [OptionGroup]) -> Self {
        self.option_groups = groups;
        self
    }

    /// DM-only unless explicitly shared (see [`DefaultAudience::Dm`]).
    #[must_use]
    pub const fn dm(mut self) -> Self {
        self.default_audience = DefaultAudience::Dm;
        self
    }

    /// The audience a slot of this field really has: its own, or DM-only for fields that
    /// default to DM when none is set. Every reader goes through this.
    pub fn resolve(&self, own: Option<&Audience>) -> Option<Audience> {
        match (own, self.default_audience) {
            (Some(own), _) => Some(own.clone()),
            (None, DefaultAudience::Dm) => Some(Audience::Dm),
            (None, DefaultAudience::Inherit) => None,
        }
    }
}

/// A chosen option: one of the field's option keys, or (for fields that allow it) a free value.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum Choice {
    /// An option key from the field's metadata.
    Key(String),
    /// "Other", with a free value.
    Other(String),
}

impl Choice {
    pub fn key(&self) -> Option<&str> {
        match self {
            Self::Key(key) => Some(key),
            Self::Other(_) => None,
        }
    }
}

/// A real-world date (`YYYY-MM-DD`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "openapi", schema(value_type = String, format = Date))]
#[serde(transparent)]
pub struct RealDate(pub String);

/// A map named in a sheet field's list. Players get only the maps they can see, in the DM's order;
/// hidden and deleted maps are left out, and a list with none left reads as an empty field (INV-4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "openapi", schema(value_type = String, format = Uuid))]
#[serde(transparent)]
pub struct MapRef(pub Uuid);

/// A quick fact shown in page lists (e.g. a character's status), as the viewer may see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum FactValue {
    Choice(Choice),
    Number(i64),
    Text(String),
}

/// Why a field value was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FieldError {
    #[error("the text is too long or spans several lines")]
    InvalidText,
    #[error("the number is out of range")]
    InvalidNumber,
    #[error("this isn't one of the field's options")]
    UnknownOption,
    #[error("the list has too many items or an item is invalid")]
    InvalidList,
    #[error("the date is not valid")]
    InvalidDate,
}

impl FieldError {
    pub const ALL: [Self; 5] = [
        Self::InvalidText,
        Self::InvalidNumber,
        Self::UnknownOption,
        Self::InvalidList,
        Self::InvalidDate,
    ];

    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidText => "invalid_text",
            Self::InvalidNumber => "invalid_number",
            Self::UnknownOption => "unknown_option",
            Self::InvalidList => "invalid_list",
            Self::InvalidDate => "invalid_date",
        }
    }

    /// A short English description for the error body (the web app shows its own translation).
    pub const fn message(self) -> &'static str {
        match self {
            Self::InvalidText => "The text is too long or spans several lines.",
            Self::InvalidNumber => "The number is out of range.",
            Self::UnknownOption => "Choose one of the field's options.",
            Self::InvalidList => "The list has too many items, or an item is too long.",
            Self::InvalidDate => "The date is not valid.",
        }
    }
}

/// The value types a field can hold, and how each is checked, projected and read.
pub trait FieldValue: Clone + PartialEq + Serialize + DeserializeOwned {
    /// Checks and normalizes a value; `None` when it is empty (an empty value is omitted).
    fn validate(self, meta: &FieldMeta) -> Result<Option<Self>, FieldError>;

    /// The value as a viewer may see it inside a container they may see; `None` if nothing is
    /// left (e.g. rich text made only of hidden secret blocks).
    fn project(
        &self,
        _viewer: &Viewer,
        _container: &Audience,
        _mentions: &dyn MentionVisibility,
    ) -> Option<Self> {
        Some(self.clone())
    }

    /// Pages mentioned in the value, with slot audiences local to the value.
    fn refs(&self) -> Vec<MentionRef> {
        Vec::new()
    }

    /// Images used in the value, with slot audiences local to the value.
    fn image_refs(&self) -> Vec<ImageRef> {
        Vec::new()
    }

    /// Every image used in the value, hidden or not.
    fn images(&self) -> Vec<&Image> {
        Vec::new()
    }

    /// The value's readable text (excerpts, "is this text visible" checks).
    fn text_units(&self) -> Vec<String>;

    /// Every part of the value, text or not, for revision-restore checks.
    fn value_units(&self) -> Vec<String> {
        self.text_units()
    }

    /// Player accounts the value refers to.
    fn accounts(&self) -> Vec<Uuid> {
        Vec::new()
    }

    /// Maps the value refers to.
    fn maps(&self) -> Vec<Uuid> {
        Vec::new()
    }

    /// Secret blocks inside the value (rich text).
    fn secret_blocks(&self) -> Vec<&SecretBlock> {
        Vec::new()
    }

    /// The chosen option key (selects), for section conditions such as "type is deity".
    fn choice_key(&self) -> Option<&str> {
        None
    }

    /// Every chosen option key (selects and multi-selects), for search (ADR-124).
    fn choice_keys(&self) -> Vec<&str> {
        self.choice_key().into_iter().collect()
    }

    /// The value as a list fact, for the field types lists can show.
    fn fact(&self) -> Option<FactValue> {
        None
    }
}

fn one_line(raw: &str, max: usize) -> Result<Option<String>, FieldError> {
    let value = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if value.is_empty() {
        return Ok(None);
    }
    if value.chars().count() > max || value.chars().any(char::is_control) {
        return Err(FieldError::InvalidText);
    }
    Ok(Some(value))
}

impl FieldValue for String {
    fn validate(self, meta: &FieldMeta) -> Result<Option<Self>, FieldError> {
        match meta.ty {
            FieldType::LongText => {
                let value = self.replace("\r\n", "\n").replace('\r', "\n");
                let value = value.trim();
                if value.is_empty() {
                    return Ok(None);
                }
                let control = value.chars().any(|c| c.is_control() && c != '\n' && c != '\t');
                if value.chars().count() > meta.max || control {
                    return Err(FieldError::InvalidText);
                }
                Ok(Some(value.to_owned()))
            }
            _ => one_line(&self, meta.max),
        }
    }

    fn text_units(&self) -> Vec<String> {
        self.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect()
    }

    fn fact(&self) -> Option<FactValue> {
        Some(FactValue::Text(self.clone()))
    }
}

impl FieldValue for Doc {
    fn validate(self, _meta: &FieldMeta) -> Result<Option<Self>, FieldError> {
        // Deserializing a `Doc` already ran the rich-text allowlist (INV-7).
        Ok((!self.is_blank()).then_some(self))
    }

    fn project(
        &self,
        viewer: &Viewer,
        container: &Audience,
        mentions: &dyn MentionVisibility,
    ) -> Option<Self> {
        let projected = richtext::project(self, viewer, container, mentions);
        (!projected.is_blank()).then_some(projected)
    }

    fn refs(&self) -> Vec<MentionRef> {
        richtext::extract_refs(self)
    }

    fn image_refs(&self) -> Vec<ImageRef> {
        richtext::extract_image_refs(self)
    }

    fn images(&self) -> Vec<&Image> {
        Doc::images(self)
    }

    fn text_units(&self) -> Vec<String> {
        richtext::extract_text_units(self)
    }

    fn secret_blocks(&self) -> Vec<&SecretBlock> {
        Doc::secret_blocks(self).collect()
    }
}

impl FieldValue for i64 {
    fn validate(self, _meta: &FieldMeta) -> Result<Option<Self>, FieldError> {
        // Below JavaScript's 2^53, so the web app reads every number exactly.
        const LIMIT: i64 = 1_000_000_000_000_000;
        if (-LIMIT..=LIMIT).contains(&self) {
            Ok(Some(self))
        } else {
            Err(FieldError::InvalidNumber)
        }
    }

    fn text_units(&self) -> Vec<String> {
        vec![self.to_string()]
    }

    fn fact(&self) -> Option<FactValue> {
        Some(FactValue::Number(*self))
    }
}

fn check_choice(choice: Choice, meta: &FieldMeta) -> Result<Option<Choice>, FieldError> {
    match choice {
        Choice::Key(key) if meta.options.contains(&key.as_str()) => Ok(Some(Choice::Key(key))),
        Choice::Key(_) => Err(FieldError::UnknownOption),
        Choice::Other(_) if !meta.custom => Err(FieldError::UnknownOption),
        Choice::Other(value) => Ok(one_line(&value, 100)?.map(Choice::Other)),
    }
}

fn choice_unit(choice: &Choice) -> String {
    match choice {
        Choice::Key(key) => format!("key:{key}"),
        Choice::Other(value) => value.clone(),
    }
}

impl FieldValue for Choice {
    fn validate(self, meta: &FieldMeta) -> Result<Option<Self>, FieldError> {
        check_choice(self, meta)
    }

    fn text_units(&self) -> Vec<String> {
        match self {
            // Option keys are shared vocabulary, not text; only free values read as text.
            Self::Key(_) => Vec::new(),
            Self::Other(value) => vec![value.clone()],
        }
    }

    fn value_units(&self) -> Vec<String> {
        vec![choice_unit(self)]
    }

    fn choice_key(&self) -> Option<&str> {
        self.key()
    }

    fn fact(&self) -> Option<FactValue> {
        Some(FactValue::Choice(self.clone()))
    }
}

impl FieldValue for Vec<Choice> {
    fn validate(self, meta: &FieldMeta) -> Result<Option<Self>, FieldError> {
        let mut out: Vec<Choice> = Vec::new();
        for choice in self {
            if let Some(choice) = check_choice(choice, meta)?
                && !out.contains(&choice)
            {
                out.push(choice);
            }
        }
        if out.len() > meta.max {
            return Err(FieldError::InvalidList);
        }
        Ok((!out.is_empty()).then_some(out))
    }

    fn text_units(&self) -> Vec<String> {
        self.iter().flat_map(FieldValue::text_units).collect()
    }

    fn value_units(&self) -> Vec<String> {
        self.iter().map(choice_unit).collect()
    }

    fn choice_keys(&self) -> Vec<&str> {
        self.iter().filter_map(Choice::key).collect()
    }
}

impl FieldValue for Vec<String> {
    fn validate(self, meta: &FieldMeta) -> Result<Option<Self>, FieldError> {
        let mut out = Vec::new();
        for item in self {
            if let Some(item) = one_line(&item, 200).map_err(|_| FieldError::InvalidList)? {
                out.push(item);
            }
        }
        if out.len() > meta.max {
            return Err(FieldError::InvalidList);
        }
        Ok((!out.is_empty()).then_some(out))
    }

    fn text_units(&self) -> Vec<String> {
        self.clone()
    }
}

impl FieldValue for InWorldDate {
    fn validate(self, _meta: &FieldMeta) -> Result<Option<Self>, FieldError> {
        self.validate().map(Some).map_err(|_| FieldError::InvalidDate)
    }

    fn text_units(&self) -> Vec<String> {
        vec![self.display.clone()]
    }

    fn value_units(&self) -> Vec<String> {
        vec![self.display.clone(), format!("sort:{}", self.sort_key)]
    }
}

impl FieldValue for RealDate {
    fn validate(self, _meta: &FieldMeta) -> Result<Option<Self>, FieldError> {
        let format = time::macros::format_description!("[year]-[month]-[day]");
        let value = self.0.trim();
        if value.is_empty() {
            return Ok(None);
        }
        time::Date::parse(value, format)
            .map(|date| Some(Self(date.to_string())))
            .map_err(|_| FieldError::InvalidDate)
    }

    fn text_units(&self) -> Vec<String> {
        vec![self.0.clone()]
    }

    fn fact(&self) -> Option<FactValue> {
        Some(FactValue::Text(self.0.clone()))
    }
}

impl FieldValue for Uuid {
    fn validate(self, _meta: &FieldMeta) -> Result<Option<Self>, FieldError> {
        Ok(Some(self))
    }

    fn text_units(&self) -> Vec<String> {
        Vec::new()
    }

    fn value_units(&self) -> Vec<String> {
        vec![format!("account:{self}")]
    }

    fn accounts(&self) -> Vec<Uuid> {
        vec![*self]
    }
}

impl FieldValue for Vec<Uuid> {
    fn validate(mut self, meta: &FieldMeta) -> Result<Option<Self>, FieldError> {
        self.sort_unstable();
        self.dedup();
        if self.len() > meta.max {
            return Err(FieldError::InvalidList);
        }
        Ok((!self.is_empty()).then_some(self))
    }

    fn text_units(&self) -> Vec<String> {
        Vec::new()
    }

    fn value_units(&self) -> Vec<String> {
        self.iter().map(|id| format!("account:{id}")).collect()
    }

    fn accounts(&self) -> Vec<Uuid> {
        self.clone()
    }
}

impl FieldValue for Vec<MapRef> {
    /// Keeps the first occurrence of each map, in the DM's order. It stops as soon as the list
    /// holds more maps than the field allows, so a long body of ids costs at most `max` checks each.
    fn validate(self, meta: &FieldMeta) -> Result<Option<Self>, FieldError> {
        let mut out: Vec<MapRef> = Vec::new();
        for map in self {
            if out.contains(&map) {
                continue;
            }
            if out.len() == meta.max {
                return Err(FieldError::InvalidList);
            }
            out.push(map);
        }
        Ok((!out.is_empty()).then_some(out))
    }

    /// The maps the viewer may see, in the DM's order: `[hidden, a]` and `[a, hidden]` both read
    /// `[a]`, and a list with none left is an empty field.
    fn project(
        &self,
        _viewer: &Viewer,
        _container: &Audience,
        visibility: &dyn MentionVisibility,
    ) -> Option<Self> {
        let visible: Self = self
            .iter()
            .copied()
            .filter(|map| visibility.map_visible(map.0))
            .collect();
        (!visible.is_empty()).then_some(visible)
    }

    fn text_units(&self) -> Vec<String> {
        Vec::new()
    }

    /// One unit per map, so restoring a revision asks before showing each hidden map, and a list
    /// of one has the unit a single map had.
    fn value_units(&self) -> Vec<String> {
        self.iter().map(|map| format!("map:{}", map.0)).collect()
    }

    fn maps(&self) -> Vec<Uuid> {
        self.iter().map(|map| map.0).collect()
    }
}

/// Type names used in [`section!`](crate::section) declarations. Each is the Rust type of the
/// field's value; the metadata (`FieldType`) is chosen by the same name.
pub mod types {
    pub type Text = String;
    pub type LongText = String;
    pub type RichText = crate::richtext::Doc;
    pub type Number = i64;
    pub type Select = super::Choice;
    pub type Fixed = super::Choice;
    pub type Grouped = super::Choice;
    pub type MultiSelect = Vec<super::Choice>;
    pub type Tags = Vec<super::Choice>;
    pub type List = Vec<String>;
    pub type WorldDate = crate::dates::InWorldDate;
    pub type RealDate = super::RealDate;
    pub type Account = uuid::Uuid;
    pub type Accounts = Vec<uuid::Uuid>;
    pub type Maps = Vec<super::MapRef>;
}

/// Named OpenAPI schemas for gated values, one per value type (`GatedText`, `GatedRichText`…).
/// Sections point their fields at these instead of letting utoipa name the generic `Gated<T>`,
/// which would collide (every `Vec` becomes `Gated_Vec`) or lose the type (`InWorldDate`).
#[cfg(feature = "openapi")]
pub mod schema {
    use crate::audience::Audience;

    macro_rules! gated_schema {
        ($name:ident as $schema:ident, $value:ty, $doc:literal) => {
            #[doc = $doc]
            #[derive(utoipa::ToSchema)]
            #[schema(as = $schema)]
            #[allow(dead_code)]
            pub struct $name {
                /// Absent: the field is empty, or hidden from the viewer.
                #[schema(nullable = false)]
                pub value: Option<$value>,
                /// Absent: none set. Only ever sent to DMs.
                #[schema(nullable = false)]
                pub audience: Option<Audience>,
            }
        };
    }

    gated_schema!(Text as GatedText, String, "A gated line of plain text.");
    gated_schema!(
        LongText as GatedLongText,
        String,
        "A gated multi-line plain text."
    );
    gated_schema!(
        RichText as GatedRichText,
        crate::richtext::Doc,
        "A gated rich-text prompt."
    );
    gated_schema!(Number as GatedNumber, i64, "A gated whole number.");
    gated_schema!(
        Select as GatedChoice,
        super::Choice,
        "A gated choice (with \"Other\")."
    );
    gated_schema!(
        Fixed as GatedFixedChoice,
        super::Choice,
        "A gated choice among fixed options."
    );
    gated_schema!(
        Grouped as GatedGroupedChoice,
        super::Choice,
        "A gated choice among grouped options."
    );
    gated_schema!(MultiSelect as GatedChoices, Vec<super::Choice>, "Gated choices.");
    gated_schema!(
        Tags as GatedTags,
        Vec<super::Choice>,
        "Gated tags (options or free values)."
    );
    gated_schema!(List as GatedList, Vec<String>, "A gated list of short strings.");
    gated_schema!(
        WorldDate as GatedDate,
        crate::dates::InWorldDate,
        "A gated in-world date."
    );
    gated_schema!(
        RealDate as GatedRealDate,
        super::RealDate,
        "A gated real-world date (YYYY-MM-DD)."
    );
    gated_schema!(Account as GatedAccount, uuid::Uuid, "A gated player account.");
    gated_schema!(
        Accounts as GatedAccounts,
        Vec<uuid::Uuid>,
        "Gated player accounts."
    );
    gated_schema!(
        Maps as GatedMaps,
        Vec<super::MapRef>,
        "Gated maps in the order the DM chose; the first is the main map."
    );
}

/// One field of a section, whatever its value type. Every method that reads the field's
/// audience takes its metadata, so the DM-only default applies everywhere ([`FieldMeta::resolve`]).
pub trait AnySlot {
    fn has_value(&self) -> bool;
    /// Neither a value nor an audience.
    fn is_empty(&self) -> bool;
    /// The audience stored on the field (`None`: none set).
    fn own_audience(&self) -> Option<&Audience>;
    fn clear(&mut self);
    /// Validates and normalizes: an empty value is dropped (the audience stays), and a field
    /// that defaults to DM stores DM when no audience was sent.
    fn validate(&mut self, meta: &FieldMeta) -> Result<(), FieldError>;
    /// Projects the value for `viewer` inside a container with effective audience `container`,
    /// clearing the slot if the viewer may not see a value. Players lose the audience; DMs get
    /// the stored slot.
    fn project(
        &mut self,
        meta: &FieldMeta,
        viewer: &Viewer,
        container: &Audience,
        mentions: &dyn MentionVisibility,
    );
    /// Mentions inside the value, with slot audiences local to the field (field ∩ secret block).
    fn refs(&self, meta: &FieldMeta) -> Vec<MentionRef>;
    /// Images inside the value, with slot audiences local to the field (field ∩ secret block).
    fn image_refs(&self, meta: &FieldMeta) -> Vec<ImageRef>;
    /// Every image inside the value, hidden or not.
    fn images(&self) -> Vec<&Image>;
    fn text_units(&self) -> Vec<String>;
    fn value_units(&self) -> Vec<String>;
    fn accounts(&self) -> Vec<Uuid>;
    fn maps(&self) -> Vec<Uuid>;
    /// Every audience set on the field or inside it (for checking that they name players).
    fn audiences(&self) -> Vec<Audience>;
    fn secret_blocks(&self) -> Vec<&SecretBlock>;
    fn choice_key(&self) -> Option<&str>;
    /// Every chosen option key in the value.
    fn choice_keys(&self) -> Vec<&str>;
    fn fact(&self) -> Option<FactValue>;
}

impl<V: FieldValue> AnySlot for Gated<V> {
    fn has_value(&self) -> bool {
        self.value.is_some()
    }

    fn is_empty(&self) -> bool {
        Gated::is_empty(self)
    }

    fn own_audience(&self) -> Option<&Audience> {
        self.audience.as_ref()
    }

    fn clear(&mut self) {
        *self = Self::default();
    }

    fn validate(&mut self, meta: &FieldMeta) -> Result<(), FieldError> {
        self.audience = self.audience.take().map(Audience::normalized);
        self.value = match self.value.take() {
            Some(value) => value.validate(meta)?,
            None => None,
        };
        if self.value.is_some() {
            self.audience = meta.resolve(self.audience.as_ref());
        }
        Ok(())
    }

    fn project(
        &mut self,
        meta: &FieldMeta,
        viewer: &Viewer,
        container: &Audience,
        mentions: &dyn MentionVisibility,
    ) {
        if viewer.is_dm() {
            // DMs get the stored slot, audience-only slots included (DM projection == stored).
            return;
        }
        let own = meta.resolve(self.audience.as_ref());
        let effective = Audience::narrow(own.as_ref(), container);
        let value = match self.value.take() {
            Some(value) if effective.admits(viewer) => value.project(viewer, &effective, mentions),
            _ => None,
        };
        *self = Self {
            value,
            audience: None,
        };
    }

    fn refs(&self, meta: &FieldMeta) -> Vec<MentionRef> {
        let Some(value) = &self.value else {
            return Vec::new();
        };
        let own = meta.resolve(self.audience.as_ref());
        value
            .refs()
            .into_iter()
            .map(|reference| MentionRef {
                target: reference.target,
                slot: within(own.as_ref(), reference.slot),
            })
            .collect()
    }

    fn image_refs(&self, meta: &FieldMeta) -> Vec<ImageRef> {
        let Some(value) = &self.value else {
            return Vec::new();
        };
        let own = meta.resolve(self.audience.as_ref());
        value
            .image_refs()
            .into_iter()
            .map(|reference| ImageRef {
                asset: reference.asset,
                slot: within(own.as_ref(), reference.slot),
            })
            .collect()
    }

    fn images(&self) -> Vec<&Image> {
        self.value.as_ref().map(FieldValue::images).unwrap_or_default()
    }

    fn text_units(&self) -> Vec<String> {
        self.value
            .as_ref()
            .map(FieldValue::text_units)
            .unwrap_or_default()
    }

    fn value_units(&self) -> Vec<String> {
        self.value
            .as_ref()
            .map(FieldValue::value_units)
            .unwrap_or_default()
    }

    fn accounts(&self) -> Vec<Uuid> {
        self.value.as_ref().map(FieldValue::accounts).unwrap_or_default()
    }

    fn maps(&self) -> Vec<Uuid> {
        self.value.as_ref().map(FieldValue::maps).unwrap_or_default()
    }

    fn audiences(&self) -> Vec<Audience> {
        let inner: Vec<Audience> = self
            .value
            .as_ref()
            .map(|value| {
                value
                    .secret_blocks()
                    .into_iter()
                    .map(|secret| secret.audience.clone())
                    .collect()
            })
            .unwrap_or_default();
        self.audience.iter().cloned().chain(inner).collect()
    }

    fn secret_blocks(&self) -> Vec<&SecretBlock> {
        self.value
            .as_ref()
            .map(FieldValue::secret_blocks)
            .unwrap_or_default()
    }

    fn choice_key(&self) -> Option<&str> {
        self.value.as_ref().and_then(FieldValue::choice_key)
    }

    fn choice_keys(&self) -> Vec<&str> {
        self.value
            .as_ref()
            .map(FieldValue::choice_keys)
            .unwrap_or_default()
    }

    fn fact(&self) -> Option<FactValue> {
        self.value.as_ref().and_then(FieldValue::fact)
    }
}

/// A slot-local audience inside a field with audience `own` (`None`: inherits).
fn within(own: Option<&Audience>, slot: Option<Audience>) -> Option<Audience> {
    match (own, slot) {
        (None, slot) => slot,
        (Some(own), None) => Some(own.clone()),
        (Some(own), Some(slot)) => Some(own.intersect(&slot)),
    }
}

/// A section group's fields and own audience, as declared with [`section!`](crate::section).
pub trait SectionFields: Default {
    const FIELDS: &'static [FieldMeta];
    /// The fixed DM group (INV-6): no audience of its own, never sent to players.
    const DM_ONLY: bool;
    /// The section's own audience (`None`: inherits the page's; always `None` for DM groups).
    fn audience(&self) -> Option<&Audience>;
    /// Ignored for DM groups, which have no audience to set.
    fn set_audience(&mut self, audience: Option<Audience>);
    fn slots(&self) -> Vec<&dyn AnySlot>;
    fn slots_mut(&mut self) -> Vec<&mut dyn AnySlot>;

    /// Nothing filled in and no audience set: the section is omitted, exactly like a hidden one.
    fn is_empty(&self) -> bool {
        self.audience().is_none() && self.slots().iter().all(|slot| slot.is_empty())
    }
}

/// A section of any kind's sheet, for generic code.
pub trait AnySection {
    fn fields_meta(&self) -> &'static [FieldMeta];
    fn dm_only(&self) -> bool;
    fn audience(&self) -> Option<&Audience>;
    fn set_audience(&mut self, audience: Option<Audience>);
    fn slots(&self) -> Vec<&dyn AnySlot>;
    fn slots_mut(&mut self) -> Vec<&mut dyn AnySlot>;
    /// Empties the section (fields and audience).
    fn clear(&mut self);
    fn is_empty(&self) -> bool;
}

impl<T: SectionFields> AnySection for T {
    fn fields_meta(&self) -> &'static [FieldMeta] {
        T::FIELDS
    }

    fn dm_only(&self) -> bool {
        T::DM_ONLY
    }

    fn audience(&self) -> Option<&Audience> {
        SectionFields::audience(self)
    }

    fn set_audience(&mut self, audience: Option<Audience>) {
        SectionFields::set_audience(self, audience);
    }

    fn slots(&self) -> Vec<&dyn AnySlot> {
        SectionFields::slots(self)
    }

    fn slots_mut(&mut self) -> Vec<&mut dyn AnySlot> {
        SectionFields::slots_mut(self)
    }

    fn clear(&mut self) {
        *self = T::default();
    }

    fn is_empty(&self) -> bool {
        SectionFields::is_empty(self)
    }
}

/// For `#[serde(skip_serializing_if)]` in [`sheet!`](crate::sheet): sheets are declared in this
/// crate only, so the path is written as `crate::fields::section_is_empty`.
pub fn section_is_empty<T: SectionFields>(section: &T) -> bool {
    section.is_empty()
}

/// Static metadata of one section group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupMeta {
    pub key: &'static str,
    pub dm_only: bool,
    pub fields: &'static [FieldMeta],
}

impl GroupMeta {
    /// The field with this key.
    pub fn field(&self, key: &str) -> Option<(usize, &'static FieldMeta)> {
        self.fields.iter().enumerate().find(|(_, field)| field.key == key)
    }
}

/// A kind's sheet as a list of section groups, as declared with [`sheet!`](crate::sheet).
pub trait SheetSections {
    const GROUPS: &'static [GroupMeta];
    fn sections(&self) -> Vec<&dyn AnySection>;
    fn sections_mut(&mut self) -> Vec<&mut dyn AnySection>;
}

/// The metadata of one field, by its declared type name (used by [`section!`](crate::section)).
#[doc(hidden)]
#[macro_export]
macro_rules! __field_meta {
    ($key:literal, Text) => {
        $crate::fields::FieldMeta::new($key, $crate::fields::FieldType::Text)
    };
    ($key:literal, Text($max:expr)) => {
        $crate::fields::FieldMeta::new($key, $crate::fields::FieldType::Text).max($max)
    };
    ($key:literal, LongText) => {
        $crate::fields::FieldMeta::new($key, $crate::fields::FieldType::LongText)
    };
    ($key:literal, RichText) => {
        $crate::fields::FieldMeta::new($key, $crate::fields::FieldType::RichText)
    };
    ($key:literal, Number) => {
        $crate::fields::FieldMeta::new($key, $crate::fields::FieldType::Number)
    };
    ($key:literal, Select($options:expr)) => {
        $crate::fields::FieldMeta::new($key, $crate::fields::FieldType::Select).options($options, true)
    };
    ($key:literal, Grouped($options:expr, $groups:expr)) => {
        $crate::fields::FieldMeta::new($key, $crate::fields::FieldType::Select)
            .options($options, true)
            .grouped($groups)
    };
    ($key:literal, Fixed($options:expr)) => {
        $crate::fields::FieldMeta::new($key, $crate::fields::FieldType::Select).options($options, false)
    };
    ($key:literal, MultiSelect($options:expr)) => {
        $crate::fields::FieldMeta::new($key, $crate::fields::FieldType::MultiSelect).options($options, false)
    };
    ($key:literal, Tags($options:expr)) => {
        $crate::fields::FieldMeta::new($key, $crate::fields::FieldType::MultiSelect).options($options, true)
    };
    ($key:literal, List) => {
        $crate::fields::FieldMeta::new($key, $crate::fields::FieldType::List)
    };
    ($key:literal, WorldDate) => {
        $crate::fields::FieldMeta::new($key, $crate::fields::FieldType::Date)
    };
    ($key:literal, RealDate) => {
        $crate::fields::FieldMeta::new($key, $crate::fields::FieldType::RealDate)
    };
    ($key:literal, Account) => {
        $crate::fields::FieldMeta::new($key, $crate::fields::FieldType::Account)
    };
    ($key:literal, Accounts) => {
        $crate::fields::FieldMeta::new($key, $crate::fields::FieldType::Accounts)
    };
    ($key:literal, Maps) => {
        $crate::fields::FieldMeta::new($key, $crate::fields::FieldType::Maps)
    };
}

/// Declares a section group: a typed struct of [`Gated`] fields, its own audience, and
/// its metadata. `dm pub struct` declares the fixed DM group, which has no audience (INV-6);
/// `plain pub struct` declares gated fields without a group audience (e.g. relation notes).
///
/// ```ignore
/// section! {
///     /// Appearance (SPEC §6.1).
///     pub struct CharacterAppearance {
///         general_condition "generalCondition": RichText,
///         age "age": Text(40),
///         status "status": Select(STATUSES),
///         open_threads "openThreads": RichText @dm,
///     }
/// }
/// ```
///
/// Type names come from [`types`]: `Text[(max)]`, `LongText`, `RichText`, `Number`,
/// `Select(options)` (with "Other"), `Fixed(options)`, `Grouped(options, groups)`,
/// `MultiSelect(options)`, `Tags(options)` (with free values), `List`, `WorldDate`, `RealDate`,
/// `Account`, `Accounts`, `Maps`. `@dm` makes a field DM-only unless explicitly shared.
///
/// Name section structs `<Kind><Group>` (e.g. `CharacterAppearance`): they become OpenAPI schemas,
/// and `kinds::tests` checks that every schema a sheet reaches carries its kind's prefix.
#[macro_export]
macro_rules! section {
    (
        $(#[$attr:meta])*
        pub struct $name:ident { $($body:tt)* }
    ) => {
        $crate::section!(@fields [$(#[$attr])*] $name [shared] { $($body)* });
    };
    (
        $(#[$attr:meta])*
        dm pub struct $name:ident { $($body:tt)* }
    ) => {
        $crate::section!(@fields [$(#[$attr])*] $name [dm] { $($body)* });
    };
    (
        $(#[$attr:meta])*
        plain pub struct $name:ident { $($body:tt)* }
    ) => {
        $crate::section!(@fields [$(#[$attr])*] $name [plain] { $($body)* });
    };
    (@fields [$($attr:tt)*] $name:ident [$mode:ident] {
        $(
            $(#[$field_attr:meta])*
            $field:ident $key:literal : $ty:ident $( ( $($arg:tt)* ) )? $( @ $default:ident )?
        ),* $(,)?
    }) => {
        $crate::section!(@struct [$($attr)*] $name [$mode] {
            $(
                $(#[$field_attr])*
                #[serde(rename = $key, default, skip_serializing_if = "crate::gated::Gated::is_empty")]
                #[cfg_attr(feature = "openapi", schema(value_type = $crate::fields::schema::$ty))]
                pub $field: $crate::gated::Gated<$crate::fields::types::$ty>,
            )*
        });

        impl $name {
            const FIELD_META: &'static [$crate::fields::FieldMeta] = &[
                $( $crate::__field_meta!($key, $ty $( ( $($arg)* ) )?) $( .$default() )? ),*
            ];

            fn field_slots(&self) -> Vec<&dyn $crate::fields::AnySlot> {
                vec![$( &self.$field as &dyn $crate::fields::AnySlot ),*]
            }

            fn field_slots_mut(&mut self) -> Vec<&mut dyn $crate::fields::AnySlot> {
                vec![$( &mut self.$field as &mut dyn $crate::fields::AnySlot ),*]
            }
        }
    };
    (@struct [$($attr:tt)*] $name:ident [shared] { $($fields:tt)* }) => {
        $($attr)*
        #[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
        #[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
        #[serde(deny_unknown_fields, rename_all = "camelCase")]
        pub struct $name {
            /// Absent: inherits the page's audience. Only ever sent to DMs.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[cfg_attr(feature = "openapi", schema(nullable = false))]
            pub audience: Option<$crate::audience::Audience>,
            $($fields)*
        }

        impl $crate::fields::SectionFields for $name {
            const FIELDS: &'static [$crate::fields::FieldMeta] = Self::FIELD_META;
            const DM_ONLY: bool = false;

            fn audience(&self) -> Option<&$crate::audience::Audience> {
                self.audience.as_ref()
            }

            fn set_audience(&mut self, audience: Option<$crate::audience::Audience>) {
                self.audience = audience;
            }

            fn slots(&self) -> Vec<&dyn $crate::fields::AnySlot> {
                self.field_slots()
            }

            fn slots_mut(&mut self) -> Vec<&mut dyn $crate::fields::AnySlot> {
                self.field_slots_mut()
            }
        }
    };
    (@struct [$($attr:tt)*] $name:ident [plain] { $($fields:tt)* }) => {
        $($attr)*
        #[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
        #[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
        #[serde(deny_unknown_fields, rename_all = "camelCase")]
        pub struct $name {
            $($fields)*
        }

        impl $crate::fields::SectionFields for $name {
            const FIELDS: &'static [$crate::fields::FieldMeta] = Self::FIELD_META;
            const DM_ONLY: bool = false;

            fn audience(&self) -> Option<&$crate::audience::Audience> {
                None
            }

            fn set_audience(&mut self, _audience: Option<$crate::audience::Audience>) {}

            fn slots(&self) -> Vec<&dyn $crate::fields::AnySlot> {
                self.field_slots()
            }

            fn slots_mut(&mut self) -> Vec<&mut dyn $crate::fields::AnySlot> {
                self.field_slots_mut()
            }
        }
    };
    (@struct [$($attr:tt)*] $name:ident [dm] { $($fields:tt)* }) => {
        $($attr)*
        #[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
        #[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
        #[serde(deny_unknown_fields, rename_all = "camelCase")]
        pub struct $name {
            $($fields)*
        }

        impl $crate::fields::SectionFields for $name {
            const FIELDS: &'static [$crate::fields::FieldMeta] = Self::FIELD_META;
            const DM_ONLY: bool = true;

            fn audience(&self) -> Option<&$crate::audience::Audience> {
                None
            }

            fn set_audience(&mut self, _audience: Option<$crate::audience::Audience>) {}

            fn slots(&self) -> Vec<&dyn $crate::fields::AnySlot> {
                self.field_slots()
            }

            fn slots_mut(&mut self) -> Vec<&mut dyn $crate::fields::AnySlot> {
                self.field_slots_mut()
            }
        }
    };
}

/// Declares a kind's sheet: its section groups, in display order.
///
/// ```ignore
/// sheet! {
///     /// The character sheet (SPEC §6.1).
///     pub struct CharacterSheet {
///         naming "naming": CharacterNaming,
///         appearance "appearance": CharacterAppearance,
///         dm "dm": CharacterDm,
///     }
/// }
/// ```
#[macro_export]
macro_rules! sheet {
    (
        $(#[$attr:meta])*
        pub struct $name:ident {
            $( $(#[$field_attr:meta])* $field:ident $key:literal : $section:ident ),* $(,)?
        }
    ) => {
        $(#[$attr])*
        #[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
        #[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
        #[serde(deny_unknown_fields, rename_all = "camelCase")]
        pub struct $name {
            $(
                $(#[$field_attr])*
                #[serde(
                    rename = $key,
                    default,
                    skip_serializing_if = "crate::fields::section_is_empty"
                )]
                pub $field: $section,
            )*
        }

        impl $crate::fields::SheetSections for $name {
            const GROUPS: &'static [$crate::fields::GroupMeta] = &[
                $(
                    $crate::fields::GroupMeta {
                        key: $key,
                        dm_only: <$section as $crate::fields::SectionFields>::DM_ONLY,
                        fields: <$section as $crate::fields::SectionFields>::FIELDS,
                    }
                ),*
            ];

            fn sections(&self) -> Vec<&dyn $crate::fields::AnySection> {
                vec![$( &self.$field as &dyn $crate::fields::AnySection ),*]
            }

            fn sections_mut(&mut self) -> Vec<&mut dyn $crate::fields::AnySection> {
                vec![$( &mut self.$field as &mut dyn $crate::fields::AnySection ),*]
            }
        }
    };
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::accounts::Role;

    const MOODS: &[&str] = &["calm", "angry"];

    crate::section! {
        /// A test section.
        pub struct Probe {
            name "name": Text(10),
            notes "notes": LongText,
            story "story": RichText,
            mood "mood": Select(MOODS),
            strict "strict": Fixed(MOODS),
            count "count": Number,
            aliases "aliases": List,
            threads "threads": RichText @dm,
        }
    }

    crate::section! {
        dm pub struct Secret {
            plan "plan": Text,
        }
    }

    crate::sheet! {
        pub struct ProbeSheet {
            probe "probe": Probe,
            dm "dm": Secret,
        }
    }

    fn doc(text: &str) -> serde_json::Value {
        json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": text}]}]})
    }

    #[test]
    fn the_macros_declare_fields_groups_and_metadata() {
        assert_eq!(
            Probe::FIELDS.iter().map(|field| field.key).collect::<Vec<_>>(),
            [
                "name", "notes", "story", "mood", "strict", "count", "aliases", "threads"
            ]
        );
        assert_eq!(Probe::FIELDS[0].max, 10);
        assert!(Probe::FIELDS[3].custom);
        assert!(!Probe::FIELDS[4].custom);
        assert_eq!(Probe::FIELDS[7].default_audience, DefaultAudience::Dm);
        assert_eq!(ProbeSheet::GROUPS.len(), 2);
        assert!(!ProbeSheet::GROUPS[0].dm_only);
        assert!(ProbeSheet::GROUPS[1].dm_only);
        assert_eq!(serde_json::to_value(ProbeSheet::default()).unwrap(), json!({}));
    }

    #[test]
    fn input_is_strict() {
        assert!(serde_json::from_value::<Probe>(json!({"unknown": {"value": 1}})).is_err());
        assert!(serde_json::from_value::<Probe>(json!({"name": {"value": "x", "extra": 1}})).is_err());
        // The DM group has no audience to set.
        assert!(serde_json::from_value::<ProbeSheet>(json!({"dm": {"audience": {"kind": "dm"}}})).is_err());
        // Rich text runs through the allowlist while deserializing (INV-7).
        let script = json!({"story": {"value": {"type": "doc", "content": [{"type": "script"}]}}});
        assert!(serde_json::from_value::<Probe>(script).is_err());
    }

    #[test]
    fn empty_values_are_dropped_but_audiences_stay() {
        let mut probe: Probe = serde_json::from_value(json!({
            "name": {"value": "  "},
            "mood": {"audience": {"kind": "players", "players": []}},
            "aliases": {"value": ["", " Ada "]},
        }))
        .unwrap();
        for (slot, meta) in SectionFields::slots_mut(&mut probe)
            .into_iter()
            .zip(Probe::FIELDS)
        {
            slot.validate(meta).unwrap();
        }
        assert!(probe.name.is_empty());
        // Players(∅) normalizes to Dm, and an audience-only slot is kept for the DM.
        assert_eq!(probe.mood.audience, Some(Audience::Dm));
        assert!(probe.mood.value.is_none());
        assert_eq!(probe.aliases.value, Some(vec!["Ada".to_owned()]));
    }

    #[test]
    fn values_are_checked_against_their_metadata() {
        let check = |value: serde_json::Value| {
            let mut probe: Probe = serde_json::from_value(value).unwrap();
            SectionFields::slots_mut(&mut probe)
                .into_iter()
                .zip(Probe::FIELDS)
                .try_for_each(|(slot, meta)| slot.validate(meta))
        };
        assert_eq!(
            check(json!({"name": {"value": "much too long"}})),
            Err(FieldError::InvalidText)
        );
        assert_eq!(
            check(json!({"mood": {"value": {"key": "sad"}}})),
            Err(FieldError::UnknownOption)
        );
        assert!(check(json!({"mood": {"value": {"other": "wistful"}}})).is_ok());
        assert_eq!(
            check(json!({"strict": {"value": {"other": "wistful"}}})),
            Err(FieldError::UnknownOption)
        );
        assert_eq!(
            check(json!({"count": {"value": 1_000_000_000_000_001_i64}})),
            Err(FieldError::InvalidNumber)
        );
        assert_eq!(
            check(json!({"notes": {"value": "a\u{7}b"}})),
            Err(FieldError::InvalidText)
        );
        assert!(check(json!({"notes": {"value": "line one\r\nline two"}})).is_ok());
    }

    #[test]
    fn dm_default_fields_never_inherit() {
        let mut probe: Probe =
            serde_json::from_value(json!({"threads": {"value": doc("the lich")}})).unwrap();
        let meta = &Probe::FIELDS[7];
        probe.threads.validate(meta).unwrap();
        assert_eq!(probe.threads.audience, Some(Audience::Dm));
        // Saving the same draft again (the editor sends no audience) keeps it DM-only.
        probe.threads.audience = None;
        probe.threads.validate(meta).unwrap();
        assert_eq!(probe.threads.audience, Some(Audience::Dm));
        // Even a stored slot without an audience reads as DM-only.
        probe.threads.audience = None;
        let player = Viewer::new(Uuid::now_v7(), Role::Player);
        let mut copy = probe.threads.clone();
        copy.project(meta, &player, &Audience::AllPlayers, &|_| true);
        assert!(copy.is_empty());
        // Sharing it takes an explicit audience.
        probe.threads.audience = Some(Audience::AllPlayers);
        probe
            .threads
            .project(meta, &player, &Audience::AllPlayers, &|_| true);
        assert!(probe.threads.value.is_some());
        assert!(
            probe.threads.audience.is_none(),
            "players never receive audiences"
        );
    }

    /// Answers which maps a viewer may see.
    struct SeesMaps(Vec<Uuid>);

    impl MentionVisibility for SeesMaps {
        fn is_visible(&self, _page_id: Uuid) -> bool {
            true
        }

        fn map_visible(&self, map_id: Uuid) -> bool {
            self.0.contains(&map_id)
        }
    }

    fn maps_meta() -> FieldMeta {
        FieldMeta::new("maps", FieldType::Maps)
    }

    fn map_list(ids: &[u128]) -> Vec<MapRef> {
        ids.iter().map(|id| MapRef(Uuid::from_u128(*id))).collect()
    }

    #[test]
    fn map_lists_keep_the_dms_order_without_duplicates() {
        let meta = maps_meta();
        assert_eq!(meta.max, 10);
        let check = |ids: &[u128]| map_list(ids).validate(&meta);
        assert_eq!(check(&[2, 1, 2, 3, 1]), Ok(Some(map_list(&[2, 1, 3]))));
        assert_eq!(check(&[]), Ok(None));
        let ten: Vec<u128> = (1..=10).collect();
        assert_eq!(check(&ten), Ok(Some(map_list(&ten))));
        // Repeats don't count towards the limit; an eleventh map does.
        let repeated: Vec<u128> = ten.iter().chain(&ten).copied().collect();
        assert_eq!(check(&repeated), Ok(Some(map_list(&ten))));
        let eleven: Vec<u128> = (1..=11).collect();
        assert_eq!(check(&eleven), Err(FieldError::InvalidList));
        // A huge body of ids stops at the eleventh distinct map.
        let huge: Vec<u128> = (1..=100_000).collect();
        assert_eq!(check(&huge), Err(FieldError::InvalidList));

        // An empty list drops the value and keeps the audience, like any empty field.
        let mut slot: Gated<Vec<MapRef>> = serde_json::from_value(json!({
            "value": [],
            "audience": {"kind": "allPlayers"},
        }))
        .unwrap();
        AnySlot::validate(&mut slot, &meta).unwrap();
        assert!(slot.value.is_none());
        assert_eq!(slot.audience, Some(Audience::AllPlayers));
        // One id alone is not a list.
        assert!(serde_json::from_value::<Gated<Vec<MapRef>>>(json!({"value": Uuid::nil()})).is_err());
    }

    #[test]
    fn map_lists_show_only_the_visible_maps() {
        let meta = maps_meta();
        let player = Viewer::new(Uuid::now_v7(), Role::Player);
        let dm = Viewer::new(Uuid::now_v7(), Role::Dm);
        let sees = SeesMaps(map_list(&[2, 4]).iter().map(|map| map.0).collect());
        let slot = Gated {
            value: Some(map_list(&[1, 2, 3, 4])),
            audience: Some(Audience::AllPlayers),
        };
        let project = |viewer: &Viewer, slot: &Gated<Vec<MapRef>>| {
            let mut copy = slot.clone();
            AnySlot::project(&mut copy, &meta, viewer, &Audience::AllPlayers, &sees);
            copy
        };
        // Players get the maps they may see, in the DM's order, and never the audience.
        assert_eq!(
            project(&player, &slot),
            Gated {
                value: Some(map_list(&[2, 4])),
                audience: None,
            }
        );
        // Where hidden maps sit in the list changes nothing.
        let reordered = Gated {
            value: Some(map_list(&[3, 2, 1, 4])),
            ..slot.clone()
        };
        assert_eq!(project(&player, &reordered), project(&player, &slot));
        // Only hidden maps: the slot is omitted, as if the field were empty (hidden = empty).
        let hidden = Gated {
            value: Some(map_list(&[1, 3])),
            ..slot.clone()
        };
        assert!(project(&player, &hidden).is_empty());
        // DMs get the stored list, hidden maps and order included.
        assert_eq!(project(&dm, &slot), slot);
    }

    #[test]
    fn map_lists_name_every_listed_map() {
        let list = map_list(&[3, 1]);
        assert_eq!(
            FieldValue::maps(&list),
            vec![Uuid::from_u128(3), Uuid::from_u128(1)]
        );
        assert_eq!(
            FieldValue::value_units(&list),
            vec![
                format!("map:{}", Uuid::from_u128(3)),
                format!("map:{}", Uuid::from_u128(1)),
            ]
        );
        assert!(FieldValue::text_units(&list).is_empty());
        assert_eq!(
            serde_json::to_value(&list).unwrap(),
            json!([Uuid::from_u128(3), Uuid::from_u128(1)])
        );
    }

    proptest::proptest! {
        /// A list shows a player exactly its distinct visible maps, in the order the DM listed
        /// them first, and the slot is omitted when none are left.
        #[test]
        fn a_map_list_shows_exactly_its_visible_maps_in_order(
            ids in proptest::collection::vec(0_u128..6, 0..12),
            visible in proptest::collection::vec(0_u128..6, 0..6),
        ) {
            let meta = maps_meta();
            let player = Viewer::new(Uuid::now_v7(), Role::Player);
            let sees = SeesMaps(visible.iter().map(|id| Uuid::from_u128(*id)).collect());
            let mut slot = Gated { value: Some(map_list(&ids)), audience: None };
            AnySlot::validate(&mut slot, &meta).unwrap();
            AnySlot::project(&mut slot, &meta, &player, &Audience::AllPlayers, &sees);
            let mut expected: Vec<MapRef> = Vec::new();
            for map in map_list(&ids) {
                if sees.0.contains(&map.0) && !expected.contains(&map) {
                    expected.push(map);
                }
            }
            proptest::prop_assert_eq!(slot.value, (!expected.is_empty()).then_some(expected));
            proptest::prop_assert!(slot.audience.is_none());
        }
    }
}

#[cfg(all(test, feature = "openapi"))]
#[allow(clippy::unwrap_used)]
mod schema_tests {
    const MOODS: &[&str] = &["calm"];

    crate::section! {
        pub struct SchemaProbe {
            name "name": Text,
            story "story": RichText,
            mood "mood": Select(MOODS),
            aliases "aliases": List,
            born "born": WorldDate,
            played "played": RealDate,
            count "count": Number,
            who "who": Accounts,
            maps "maps": Maps,
        }
    }

    #[test]
    fn every_field_points_at_its_named_gated_schema() {
        use utoipa::PartialSchema;
        let schema = serde_json::to_value(SchemaProbe::schema()).unwrap();
        let reference = |field: &str| schema["properties"][field]["$ref"].as_str().unwrap().to_owned();
        assert_eq!(reference("name"), "#/components/schemas/GatedText");
        assert_eq!(reference("story"), "#/components/schemas/GatedRichText");
        assert_eq!(reference("mood"), "#/components/schemas/GatedChoice");
        assert_eq!(reference("aliases"), "#/components/schemas/GatedList");
        assert_eq!(reference("born"), "#/components/schemas/GatedDate");
        assert_eq!(reference("played"), "#/components/schemas/GatedRealDate");
        assert_eq!(reference("count"), "#/components/schemas/GatedNumber");
        assert_eq!(reference("who"), "#/components/schemas/GatedAccounts");
        assert_eq!(reference("maps"), "#/components/schemas/GatedMaps");
        assert!(schema["required"].is_null(), "every field is optional");
    }
}
