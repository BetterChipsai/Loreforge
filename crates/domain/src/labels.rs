//! What the web app calls curated values, in English and German, so search finds them by name
//! (SPEC §7, ADR-124): option keys of select fields ("deity" reads "Deity" / "Gottheit") and
//! relation kinds as read from either end ("mentor of" / "student of").
//!
//! The names live in the web app's locale files, embedded here at build time like `brand.json`,
//! so the two can't drift apart. They are public vocabulary: a viewer finds a page by an option's
//! name only where their own projection holds that option (INV-8).

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::Deserialize;

use crate::pages::PageKind;
use crate::relations::{Direction, RelationKind};

/// One kind's locale file: only the option names are read.
#[derive(Debug, Default, Deserialize)]
struct KindLocale {
    #[serde(default)]
    fields: HashMap<String, FieldLocale>,
}

#[derive(Debug, Default, Deserialize)]
struct FieldLocale {
    #[serde(default)]
    options: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct RelationsLocale {
    kinds: HashMap<String, RelationNames>,
}

#[derive(Debug, Deserialize)]
struct RelationNames {
    forward: String,
    inverse: String,
}

struct Locale {
    kinds: HashMap<&'static str, KindLocale>,
    relations: RelationsLocale,
}

macro_rules! locale {
    ($lang:literal) => {{
        let kind = |file: &str, json: &str| -> KindLocale {
            serde_json::from_str(json).unwrap_or_else(|err| panic!("{} locale {file}: {err}", $lang))
        };
        Locale {
            kinds: HashMap::from([
                (
                    PageKind::Generic.as_str(),
                    kind(
                        "generic",
                        include_str!(concat!(
                            "../../../web/src/i18n/locales/",
                            $lang,
                            "/kinds/generic.json"
                        )),
                    ),
                ),
                (
                    PageKind::Character.as_str(),
                    kind(
                        "character",
                        include_str!(concat!(
                            "../../../web/src/i18n/locales/",
                            $lang,
                            "/kinds/character.json"
                        )),
                    ),
                ),
                (
                    PageKind::Region.as_str(),
                    kind(
                        "region",
                        include_str!(concat!(
                            "../../../web/src/i18n/locales/",
                            $lang,
                            "/kinds/region.json"
                        )),
                    ),
                ),
                (
                    PageKind::Site.as_str(),
                    kind(
                        "site",
                        include_str!(concat!(
                            "../../../web/src/i18n/locales/",
                            $lang,
                            "/kinds/site.json"
                        )),
                    ),
                ),
                (
                    PageKind::SessionLog.as_str(),
                    kind(
                        "sessionLog",
                        include_str!(concat!(
                            "../../../web/src/i18n/locales/",
                            $lang,
                            "/kinds/sessionLog.json"
                        )),
                    ),
                ),
            ]),
            relations: serde_json::from_str(include_str!(concat!(
                "../../../web/src/i18n/locales/",
                $lang,
                "/relations.json"
            )))
            .unwrap_or_else(|err| panic!("{} locale relations: {err}", $lang)),
        }
    }};
}

static LOCALES: LazyLock<[Locale; 2]> = LazyLock::new(|| [locale!("en"), locale!("de")]);

/// Each distinct name once, in locale order.
fn distinct(names: impl Iterator<Item = &'static str>) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for name in names {
        if !name.trim().is_empty() && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

/// The names of an option of a kind's field, in every locale (none for an unknown key).
pub fn option_labels(kind: PageKind, field: &str, option: &str) -> Vec<&'static str> {
    distinct(LOCALES.iter().filter_map(|locale| {
        locale
            .kinds
            .get(kind.as_str())?
            .fields
            .get(field)?
            .options
            .get(option)
            .map(String::as_str)
    }))
}

/// The names of a relation kind as read from one end, in every locale. A custom relation has
/// only its own label, so its kind has no name to find it by.
pub fn relation_labels(kind: RelationKind, direction: Direction) -> Vec<&'static str> {
    if kind == RelationKind::Custom {
        return Vec::new();
    }
    distinct(LOCALES.iter().filter_map(|locale| {
        let names = locale.relations.kinds.get(kind.key())?;
        Some(match direction {
            Direction::Outgoing => names.forward.as_str(),
            Direction::Incoming => names.inverse.as_str(),
        })
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kinds::meta;

    #[test]
    fn every_option_and_relation_kind_has_a_name_in_every_locale() {
        for kind in meta().kinds {
            for group in kind.groups {
                for field in group.fields {
                    for option in field.options {
                        for locale in LOCALES.iter() {
                            let name = locale
                                .kinds
                                .get(kind.kind.as_str())
                                .and_then(|file| file.fields.get(field.key))
                                .and_then(|file| file.options.get(*option));
                            assert!(
                                name.is_some_and(|name| !name.trim().is_empty()),
                                "{}.{}.{option} has no name",
                                kind.kind.as_str(),
                                field.key
                            );
                        }
                    }
                }
            }
        }
        for relation in meta().relations {
            for locale in LOCALES.iter() {
                let names = locale.relations.kinds.get(relation.kind.key());
                assert!(
                    names.is_some_and(
                        |names| !names.forward.trim().is_empty() && !names.inverse.trim().is_empty()
                    ),
                    "{} has no names",
                    relation.kind.key()
                );
            }
        }
    }

    #[test]
    fn names_come_in_both_languages_once() {
        assert_eq!(
            option_labels(PageKind::Character, "characterType", "deity"),
            ["Deity", "Gottheit"]
        );
        assert!(option_labels(PageKind::Character, "characterType", "nonsense").is_empty());
        assert!(option_labels(PageKind::Character, "nonsense", "deity").is_empty());
        assert_eq!(
            relation_labels(RelationKind::MentorOf, Direction::Outgoing),
            ["mentor of", "Mentor von"]
        );
        assert_eq!(
            relation_labels(RelationKind::MentorOf, Direction::Incoming),
            ["student of", "Schüler von"]
        );
        assert!(relation_labels(RelationKind::Custom, Direction::Outgoing).is_empty());
    }
}
