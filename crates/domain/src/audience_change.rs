//! What changing an audience did, and what is still hidden, for DM agents (ADR-148). These are
//! views for a DM only: they name players by display name, never by id, and say where the
//! effective audience differs from the one that was set (INV-3).

use std::fmt::Write as _;

use serde::Serialize;
use uuid::Uuid;

use crate::audience::Audience;
use crate::chat::card_label;
use crate::viewer::Viewer;
use crate::visibility::Projected;

/// A container that can narrow an element's audience.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Container {
    Universe,
    Page,
    Section,
    Field,
    Map,
    Floor,
    Layer,
    Group,
    /// The relation's own audience (a note can't be wider than its relation).
    Relation,
    RelationEnd,
    /// A condition on a sheet slot: it is closed, or its deciding field has a narrower audience.
    Condition,
}

/// The containers whose audience does not admit everyone `own` admits, so they cut it.
pub fn narrowing_containers(own: &Audience, containers: &[(Container, Audience)]) -> Vec<Container> {
    containers
        .iter()
        .filter(|(_, audience)| !own.is_within(audience))
        .map(|(container, _)| *container)
        .collect()
}

/// An audience with players by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum NamedAudience {
    Dm,
    AllPlayers,
    Players { players: Vec<String> },
}

impl NamedAudience {
    pub fn of(audience: &Audience, name: &dyn Fn(Uuid) -> Option<String>) -> Self {
        match audience {
            Audience::Dm => Self::Dm,
            Audience::AllPlayers => Self::AllPlayers,
            Audience::Players(ids) => {
                let mut players: Vec<String> = ids
                    .iter()
                    .map(|id| name(*id).unwrap_or_else(|| "a former player".to_owned()))
                    .collect();
                players.sort();
                Self::Players { players }
            }
        }
    }

    /// Who it reaches, in words.
    pub fn reaches(&self) -> String {
        match self {
            Self::Dm => "nobody (DM only)".to_owned(),
            Self::AllPlayers => "all players".to_owned(),
            Self::Players { players } => players.join(", "),
        }
    }
}

/// What an audience change did to one object (or, for pins and areas, to several on one map).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudienceChange {
    pub target: String,
    pub ids: Vec<Uuid>,
    /// The name or title the DM knows it by (never sent to players: this is a DM view).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// What a secret block sits in (`page` or `map`, and its title), for the card that names it.
    /// Not part of the reply a tool sends.
    #[serde(skip)]
    pub within: Option<(&'static str, String)>,
    pub changed: bool,
    /// The audience set on it; absent when it inherits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audience: Option<NamedAudience>,
    pub inherits: bool,
    pub effective_audience: NamedAudience,
    /// Present when the effective audience differs from the one set.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub narrowed_by: Vec<Container>,
    pub reaches: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    /// Containers: how many parts became visible to someone, and how many stopped being.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effects: Option<Effects>,
    /// How many entries the object's still-hidden list has now.
    pub still_hidden: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Effects {
    pub now_visible: usize,
    pub now_hidden: usize,
}

/// The facts of a change, before they are named.
pub struct ChangeFacts<'a> {
    pub target: &'a str,
    pub ids: Vec<Uuid>,
    pub label: Option<String>,
    /// See [`AudienceChange::within`].
    pub within: Option<(&'static str, String)>,
    pub changed: bool,
    pub set: Option<Audience>,
    pub effective: Audience,
    pub narrowed_by: Vec<Container>,
    pub version: Option<i64>,
    pub effects: Option<Effects>,
    pub still_hidden: usize,
}

/// The reply to a DM's audience change; `None` for anyone else.
pub fn project_audience_change(
    viewer: &Viewer,
    facts: ChangeFacts<'_>,
    name: &dyn Fn(Uuid) -> Option<String>,
) -> Option<Projected<AudienceChange>> {
    if !viewer.is_dm() {
        return None;
    }
    let effective_audience = NamedAudience::of(&facts.effective, name);
    // Only say "narrowed" when it really is.
    let narrowed_by = if facts.set.as_ref().is_some_and(|set| *set != facts.effective) {
        facts.narrowed_by
    } else {
        Vec::new()
    };
    Some(Projected::new(AudienceChange {
        target: facts.target.to_owned(),
        ids: facts.ids,
        label: facts.label,
        within: facts.within,
        changed: facts.changed,
        audience: facts.set.as_ref().map(|set| NamedAudience::of(set, name)),
        inherits: facts.set.is_none(),
        reaches: effective_audience.reaches(),
        effective_audience,
        narrowed_by,
        version: facts.version,
        effects: facts.effects,
        still_hidden: facts.still_hidden,
    }))
}

fn container_name(container: Container) -> &'static str {
    match container {
        Container::Universe => "its universe",
        Container::Page => "its page",
        Container::Section => "its section",
        Container::Field => "its field",
        Container::Map => "its map",
        Container::Floor => "its floor",
        Container::Layer => "its floor or overlay",
        Container::Group => "its pin group",
        Container::Relation => "the relation itself",
        Container::RelationEnd => "a page at one end",
        Container::Condition => "a condition on its section or field",
    }
}

fn audience_words(audience: &NamedAudience) -> String {
    match audience {
        NamedAudience::Dm => "DM only".to_owned(),
        NamedAudience::AllPlayers => "All players".to_owned(),
        NamedAudience::Players { players } => format!("Only {}", players.join(", ")),
    }
}

/// The change as a short DM-facing text.
pub fn audience_change_markdown(change: &Projected<AudienceChange>) -> String {
    let change = change.get();
    let what = change.label.as_deref().map_or_else(
        || change.target.clone(),
        |label| format!("{} \"{}\"", change.target, label.replace('"', "'")),
    );
    let mut out = String::new();
    let set = change.audience.as_ref().map_or_else(
        || "inherits its container's audience".to_owned(),
        |set| format!("is now: {}", audience_words(set)),
    );
    if change.changed {
        let _ = write!(out, "{what}: its audience {set}.");
    } else {
        let _ = write!(out, "{what}: nothing changed, its audience {set}.");
    }
    let _ = write!(out, " Reaches: {}.", change.reaches);
    if !change.narrowed_by.is_empty() {
        let cutters: Vec<&str> = change.narrowed_by.iter().map(|c| container_name(*c)).collect();
        let _ = write!(
            out,
            " It is narrower than what you set, because {} {} narrower.",
            cutters.join(" and "),
            if cutters.len() == 1 { "is" } else { "are" }
        );
    }
    if let Some(effects) = change.effects {
        let _ = write!(
            out,
            " Parts now visible to someone: {}; no longer visible: {}.",
            effects.now_visible, effects.now_hidden
        );
    }
    let _ = write!(out, " Still hidden entries: {}.", change.still_hidden);
    out.push('\n');
    out
}

/// The longest list of player names a card's text quotes, in characters.
const CARD_PLAYERS_MAX_CHARS: usize = 100;
/// The longest single player name a card's text quotes, in characters.
const CARD_PLAYER_NAME_MAX_CHARS: usize = 24;

/// Player names for a card: each one capped, the list cut to a fixed length with a count of the
/// rest, so the line stays short however many players or however long their names.
fn card_players(players: &[String]) -> String {
    let mut out = String::new();
    for (index, player) in players.iter().enumerate() {
        let name: String = if player.chars().count() > CARD_PLAYER_NAME_MAX_CHARS {
            let kept: String = player.chars().take(CARD_PLAYER_NAME_MAX_CHARS - 1).collect();
            format!("{}…", kept.trim_end())
        } else {
            player.clone()
        };
        let next = if out.is_empty() {
            name
        } else {
            format!("{out}, {name}")
        };
        if next.chars().count() > CARD_PLAYERS_MAX_CHARS && !out.is_empty() {
            let _ = write!(out, " and {} more", players.len() - index);
            return out;
        }
        out = next;
    }
    out
}

fn card_audience_words(audience: &NamedAudience) -> String {
    match audience {
        NamedAudience::Dm => "DM only".to_owned(),
        NamedAudience::AllPlayers => "All players".to_owned(),
        NamedAudience::Players { players } => format!("Only {}", card_players(players)),
    }
}

fn card_reach_words(audience: &NamedAudience) -> String {
    match audience {
        NamedAudience::Players { players } => card_players(players),
        other => other.reaches(),
    }
}

/// The card text for an audience change the DM is asked to confirm: what it targets (the label as
/// the database has it), who it will reach and what narrows it. Built from the facts the change
/// itself reports, so it says what confirming does. Every name in it is capped, so the audience
/// and reach facts fit [`crate::chat::DESCRIPTION_MAX_CHARS`] whatever the names are.
pub fn audience_card_text(change: &AudienceChange) -> String {
    let label = change.label.as_deref().and_then(card_label);
    let what = match (&change.within, change.target.as_str()) {
        (Some((kind, title)), "secretBlock") => match card_label(title) {
            Some(title) => format!("secret block on {kind} \"{title}\""),
            None => format!("secret block on a {kind}"),
        },
        _ => label.map_or_else(
            || change.target.clone(),
            |label| format!("{} \"{label}\"", change.target),
        ),
    };
    let mut out = format!("Change who can see {what}.");
    match &change.audience {
        Some(set) => {
            let _ = write!(out, " Audience: {}.", card_audience_words(set));
        }
        None => out.push_str(" It will follow its container's audience."),
    }
    let _ = write!(out, " Reaches: {}.", card_reach_words(&change.effective_audience));
    if !change.narrowed_by.is_empty() {
        let cutters: Vec<&str> = change.narrowed_by.iter().map(|c| container_name(*c)).collect();
        let _ = write!(out, " Narrowed by {}.", cutters.join(" and "));
    }
    if let Some(effects) = change.effects {
        let _ = write!(
            out,
            " Parts becoming visible to someone: {}; hidden again: {}.",
            effects.now_visible, effects.now_hidden
        );
    }
    if change.still_hidden > 0 {
        let _ = write!(out, " Still hidden afterwards: {}.", change.still_hidden);
    }
    out
}

/// One entry of a still-hidden list, with the `set_audience` arguments that would reveal it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StillHiddenEntry {
    pub kind: String,
    pub id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    pub audience: NamedAudience,
    pub effective_audience: NamedAudience,
    /// The arguments of `set_audience` that address this entry (add an `audience`).
    pub set_audience: serde_json::Value,
}

/// What is still hidden on one page or map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StillHiddenList {
    pub entries: Vec<StillHiddenEntry>,
}

/// The list as a DM sees it; `None` for anyone else.
pub fn project_still_hidden(
    viewer: &Viewer,
    entries: Vec<StillHiddenEntry>,
) -> Option<Projected<StillHiddenList>> {
    viewer
        .is_dm()
        .then(|| Projected::new(StillHiddenList { entries }))
}

pub fn still_hidden_markdown(list: &Projected<StillHiddenList>) -> String {
    let entries = &list.get().entries;
    if entries.is_empty() {
        return "Nothing is hidden: everything here reaches all players.\n".to_owned();
    }
    let mut out = String::from("Still hidden:\n");
    for entry in entries {
        let _ = write!(out, "\n- {} `{}`", entry.kind, entry.id);
        if let Some(label) = &entry.label {
            let _ = write!(out, " \"{}\"", label.replace('"', "'"));
        }
        let _ = write!(out, " - reaches {}", entry.effective_audience.reaches());
        if let Some(excerpt) = &entry.excerpt {
            let _ = write!(out, " - \"{}\"", excerpt.replace('"', "'").replace('\n', " "));
        }
        let _ = write!(out, "\n  set_audience: `{}`", entry.set_audience);
    }
    out.push('\n');
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn players(ids: &[u128]) -> Audience {
        Audience::players(ids.iter().map(|id| Uuid::from_u128(*id)))
    }

    #[test]
    fn containers_that_cut_the_audience_are_named() {
        let own = Audience::AllPlayers;
        let containers = [
            (Container::Universe, Audience::AllPlayers),
            (Container::Page, players(&[1])),
            (Container::Section, Audience::Dm),
        ];
        assert_eq!(
            narrowing_containers(&own, &containers),
            vec![Container::Page, Container::Section]
        );
        // A container that admits everyone the element does cuts nothing.
        assert!(narrowing_containers(&players(&[1]), &containers[..2]).is_empty());
        assert!(narrowing_containers(&Audience::Dm, &containers).is_empty());
    }

    #[test]
    fn effective_is_the_own_audience_cut_by_exactly_the_listed_containers() {
        let own = players(&[1, 2]);
        let containers = [
            (Container::Page, players(&[2, 3])),
            (Container::Map, Audience::AllPlayers),
        ];
        let cutters = narrowing_containers(&own, &containers);
        let effective = containers
            .iter()
            .fold(own.clone(), |acc, (_, c)| acc.intersect(c));
        assert_eq!(cutters, vec![Container::Page]);
        assert_eq!(effective, players(&[2]));
    }

    #[test]
    fn only_a_dm_gets_a_change_and_it_names_players_not_ids() {
        let name = |id: Uuid| (id == Uuid::from_u128(1)).then(|| "Mira".to_owned());
        let facts = || ChangeFacts {
            target: "pin",
            ids: vec![Uuid::from_u128(9)],
            label: Some("Door".to_owned()),
            within: None,
            changed: true,
            set: Some(Audience::AllPlayers),
            effective: players(&[1]),
            narrowed_by: vec![Container::Group],
            version: None,
            effects: None,
            still_hidden: 2,
        };
        let player = Viewer::new(Uuid::from_u128(1), crate::accounts::Role::Player);
        assert!(project_audience_change(&player, facts(), &name).is_none());
        let dm = Viewer::new(Uuid::from_u128(5), crate::accounts::Role::Dm);
        let change = project_audience_change(&dm, facts(), &name).unwrap();
        let text = audience_change_markdown(&change);
        assert!(text.contains("Mira") && text.contains("its pin group"), "{text}");
        assert!(!text.contains(&Uuid::from_u128(1).to_string()));
        let json = serde_json::to_string(change.get()).unwrap();
        assert!(json.contains("\"narrowedBy\":[\"group\"]") && !json.contains("0000000000000001"));
        // Not narrowed when effective equals what was set.
        let mut same = facts();
        same.set = Some(players(&[1]));
        let plain = project_audience_change(&dm, same, &name).unwrap();
        assert!(plain.get().narrowed_by.is_empty());
        assert_eq!(BTreeSet::from([1]).len(), 1);
    }

    #[test]
    fn card_text_uses_the_stored_label_and_facts_only() {
        let name = |id: Uuid| (id == Uuid::from_u128(1)).then(|| "Mira".to_owned());
        let dm = Viewer::new(Uuid::from_u128(5), crate::accounts::Role::Dm);
        let facts = ChangeFacts {
            target: "pin",
            ids: vec![Uuid::from_u128(9)],
            label: Some("The \"Door\"".to_owned()),
            within: None,
            changed: true,
            set: Some(Audience::AllPlayers),
            effective: players(&[1]),
            narrowed_by: vec![Container::Group],
            version: None,
            effects: None,
            still_hidden: 2,
        };
        let change = project_audience_change(&dm, facts, &name).unwrap();
        let text = audience_card_text(change.get());
        assert!(
            text.starts_with("Change who can see pin \"The 'Door'\"."),
            "{text}"
        );
        assert!(
            text.contains("Narrowed by") && text.contains("Still hidden afterwards: 2."),
            "{text}"
        );
        assert!(!text.contains(&Uuid::from_u128(1).to_string()), "{text}");
    }

    fn long_change(target: &'static str) -> AudienceChange {
        let players: Vec<String> = (0..50)
            .map(|n| format!("Player{n:02}{}", "x".repeat(40)))
            .collect();
        AudienceChange {
            target: target.to_owned(),
            ids: vec![Uuid::from_u128(9)],
            label: Some("L".repeat(300)),
            within: Some(("page", "T".repeat(300))),
            changed: true,
            audience: Some(NamedAudience::Players {
                players: players.clone(),
            }),
            inherits: false,
            effective_audience: NamedAudience::Players { players },
            narrowed_by: vec![
                Container::Page,
                Container::Section,
                Container::Field,
                Container::Condition,
            ],
            reaches: String::new(),
            version: None,
            effects: Some(Effects {
                now_visible: 12,
                now_hidden: 34,
            }),
            still_hidden: 56,
        }
    }

    #[test]
    fn long_names_never_cut_the_facts_of_a_card() {
        for target in ["page", "secretBlock", "pin", "relation"] {
            let text = audience_card_text(&long_change(target));
            assert_eq!(
                crate::chat::card_text(&text),
                text,
                "{target}: the text fits the card limit untouched ({} chars)",
                text.chars().count()
            );
            for fact in [
                "Audience: Only ",
                "Reaches: ",
                " and ",
                " more",
                "Narrowed by",
                "Still hidden afterwards: 56.",
            ] {
                assert!(text.contains(fact), "{target}: {fact}: {text}");
            }
            assert!(
                text.contains(&format!("{}…", "L".repeat(79))) || target == "secretBlock",
                "{text}"
            );
        }
    }

    #[test]
    fn a_secret_block_card_names_the_page_or_map_it_sits_in() {
        let mut change = long_change("secretBlock");
        change.within = Some(("page", "Vault".to_owned()));
        change.label = Some("Vault".to_owned());
        assert!(
            audience_card_text(&change).starts_with("Change who can see secret block on page \"Vault\"."),
            "{}",
            audience_card_text(&change)
        );
        change.within = Some(("map", "Coast".to_owned()));
        change.label = None;
        assert!(
            audience_card_text(&change).starts_with("Change who can see secret block on map \"Coast\"."),
            "{}",
            audience_card_text(&change)
        );
    }
}
