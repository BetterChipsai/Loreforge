//! `seed-demo --perf` (SPEC §12 M8; ADR-131): the world for the performance check. 5,000 pages,
//! 10 players and 3 maps with 500 pins and 40 areas each (ADR-134), with the audience mix of a real
//! campaign: most pages open to everyone, some to a few players, some DM-only, secret blocks,
//! mentions and relations. Built through the API like the demo campaign, from a fixed seed, so
//! every run is the same.

use std::collections::HashMap;

use loreforge_domain::accounts::{DisplayName, Role, Username};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    Builder, Client, Counts, NewPage, Part, dm_only, doc, everyone, only, para, pictures, secret, text,
};
use crate::auth::password::Passwords;
use crate::commands::CommandError;
use crate::db::Db;
use crate::repo::users;
use crate::services::accounts::{NewAccount, insert_account};

pub(super) const PLAYERS: usize = 10;
const REGIONS: usize = 50;
const SITES_PER_REGION: usize = 10;
const CHARACTERS: usize = 1_500;
const SESSIONS: usize = 150;
pub(super) const PAGES: usize = 5_000;
const MAPS: usize = 3;
const GROUPS_PER_MAP: usize = 5;
pub(super) const PINS_PER_MAP: usize = 500;
/// A mix of polygons, rectangles and circles (ADR-134).
const AREAS_PER_MAP: usize = 40;
/// Map images above 4096 px are tiled (ADR-111), so the check covers real tiles.
const MAP_SIZE: (u32, u32) = (6_000, 4_000);

/// The DM's and players' usernames.
pub(super) const DM: &str = "gamemaster";
pub(super) fn player_name(n: usize) -> String {
    format!("player{n:02}")
}

/// A small deterministic generator (xorshift64*): the same world on every run.
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % (n as u64)).unwrap_or(0)
    }
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
    /// A whole number in `low..=high`.
    fn between(&mut self, low: usize, high: usize) -> usize {
        low + self.below(high - low + 1)
    }
}

const WORDS: &[&str] = &[
    "amber", "ash", "bell", "bitter", "bramble", "bridge", "candle", "cinder", "cliff", "cold", "copper",
    "crow", "dawn", "deep", "drift", "dusk", "ember", "fallow", "fern", "flint", "fog", "ford", "gale",
    "glass", "gloam", "granite", "grey", "harbor", "hollow", "iron", "ivy", "keep", "lantern", "ledger",
    "linen", "low", "marsh", "mead", "mill", "mist", "moss", "oak", "old", "pale", "pine", "quarry", "quiet",
    "rain", "raven", "reed", "ridge", "rook", "rope", "rust", "salt", "sand", "shale", "shore", "silver",
    "slate", "smoke", "snow", "sorrow", "spire", "stone", "storm", "thorn", "tide", "timber", "torch",
    "vale", "vane", "veil", "wake", "warden", "weir", "wheat", "willow", "wind", "winter", "wold", "wren",
    "yew",
];
const VERBS: &[&str] = &[
    "guards",
    "remembers",
    "trades",
    "hides",
    "watches",
    "mends",
    "sells",
    "buries",
    "follows",
    "crosses",
    "keeps",
    "burns",
    "carries",
    "fears",
    "owes",
    "seeks",
    "sings of",
    "maps",
];

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn sentence(dice: &mut Dice) -> String {
    let words = 8 + dice.below(9);
    let mut out = capitalized(dice.pick(WORDS));
    for n in 1..words {
        out.push(' ');
        out.push_str(if n == 2 {
            dice.pick(VERBS)
        } else {
            dice.pick(WORDS)
        });
    }
    out.push('.');
    out
}

fn paragraph(dice: &mut Dice) -> String {
    let sentences = 3 + dice.below(4);
    (0..sentences)
        .map(|_| sentence(dice))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A page's audience: two thirds everyone, a fifth one to three players, the rest DM-only.
fn audience(dice: &mut Dice, players: &[Uuid]) -> Value {
    match dice.below(100) {
        0..70 => everyone(),
        70..90 => some_players(dice, players),
        _ => dm_only(),
    }
}

fn some_players(dice: &mut Dice, players: &[Uuid]) -> Value {
    let count = 1 + dice.below(3);
    let mut chosen: Vec<Uuid> = (0..count).map(|_| *dice.pick(players)).collect();
    chosen.sort();
    chosen.dedup();
    only(&chosen)
}

/// An area's shape, cycling through polygons, rectangles and circles. Its centre lies at least
/// 400 px inside the image and no point is more than 300 px from it, so every shape fits on the
/// image. A polygon has 8–24 corners at increasing angles around the centre, 60–100 % of its
/// radius away, so they never lie on one line.
fn area_shape(dice: &mut Dice, n: usize) -> Value {
    let (width, height) = (MAP_SIZE.0 as usize, MAP_SIZE.1 as usize);
    let (x, y) = (dice.between(400, width - 400), dice.between(400, height - 400));
    let radius = dice.between(80, 300);
    match n % 3 {
        0 => {
            let corners = dice.between(8, 24);
            let points: Vec<Value> = (0..corners)
                .map(|corner| {
                    let angle = std::f64::consts::TAU
                        * (corner as f64 + 0.5 * dice.below(100) as f64 / 100.0)
                        / corners as f64;
                    let reach = radius as f64 * dice.between(60, 100) as f64 / 100.0;
                    json!({
                        "x": (x as f64 + reach * angle.cos()).round(),
                        "y": (y as f64 + reach * angle.sin()).round(),
                    })
                })
                .collect();
            json!({"kind": "polygon", "points": points})
        }
        1 => {
            let (half_width, half_height) = (radius, dice.between(80, 300));
            json!({"kind": "rectangle", "x": x - half_width, "y": y - half_height,
                   "width": 2 * half_width, "height": 2 * half_height})
        }
        _ => json!({"kind": "circle", "x": x, "y": y, "radius": radius}),
    }
}

/// About 400 words in three to six paragraphs, mentioning two earlier pages, with a secret block
/// in a third of them.
fn body(dice: &mut Dice, players: &[Uuid], earlier: &[(Uuid, String)]) -> Value {
    let paragraphs = 3 + dice.below(4);
    let mut blocks = Vec::new();
    for n in 0..paragraphs {
        let words = paragraph(dice);
        if n < 2 && !earlier.is_empty() {
            let (page, title) = dice.pick(earlier);
            blocks.push(para(&[
                Part::Text(&words),
                Part::Text(" See "),
                Part::Mention(*page, title),
                Part::Text("."),
            ]));
        } else {
            blocks.push(text(&words));
        }
    }
    if dice.chance(33) {
        let audience = if dice.chance(30) {
            dm_only()
        } else {
            some_players(dice, players)
        };
        blocks.push(secret(audience, "Secret", vec![text(&paragraph(dice))]));
    }
    doc(blocks)
}

/// Creates the accounts (refusing an instance that has any) and returns the players' ids.
pub(super) async fn accounts(db: &Db, password: &str) -> Result<Vec<Uuid>, CommandError> {
    let passwords = Passwords::new();
    let mut accounts = vec![(DM.to_owned(), "Game master".to_owned(), Role::Dm)];
    for n in 1..=PLAYERS {
        accounts.push((player_name(n), format!("Player {n}"), Role::Player));
    }
    let mut hashes = Vec::new();
    for _ in &accounts {
        hashes.push(passwords.hash(password.to_owned()).await?);
    }
    let mut tx = db.write().await?;
    if users::count(&mut *tx).await? > 0 {
        return Err(CommandError::Input(
            "seed-demo only fills an empty instance, and this one already has accounts.".to_owned(),
        ));
    }
    let mut players = Vec::new();
    for ((username, display_name, role), password_hash) in accounts.into_iter().zip(hashes) {
        let user = insert_account(
            &mut tx,
            &NewAccount {
                username: Username::parse(&username)?,
                display_name: DisplayName::parse(&display_name)?,
                role,
                password_hash,
            },
        )
        .await?;
        if role == Role::Player {
            players.push(user.id);
        }
    }
    tx.commit().await?;
    Ok(players)
}

/// The world itself, built as the DM through `client`.
pub(super) async fn world(client: &Client, players: &[Uuid]) -> Result<Counts, CommandError> {
    let mut b = Builder {
        client,
        counts: Counts::default(),
    };
    let mut dice = Dice(0x5EED_1F0E_C0DE_2026);
    let universe = b
        .universe(
            "The Long Coast",
            "A large world for the performance check.",
            everyone(),
        )
        .await?;
    // Every page so far, for mentions; and the pages by kind, for parents and relations.
    let mut earlier: Vec<(Uuid, String)> = Vec::with_capacity(PAGES);
    let mut by_kind: HashMap<&str, Vec<Uuid>> = HashMap::new();
    let mut title_counter = 0usize;
    let mut next_title = |dice: &mut Dice, noun: &str| {
        title_counter += 1;
        format!(
            "{} {} {} {title_counter:04}",
            capitalized(dice.pick(WORDS)),
            capitalized(dice.pick(WORDS)),
            noun
        )
    };

    let plan: [(&str, &str, usize); 5] = [
        ("region", "Reach", REGIONS),
        ("site", "Hold", REGIONS * SITES_PER_REGION),
        ("character", "Wanderer", CHARACTERS),
        ("sessionLog", "Session", SESSIONS),
        (
            "generic",
            "Notes",
            PAGES - REGIONS - REGIONS * SITES_PER_REGION - CHARACTERS - SESSIONS,
        ),
    ];
    for (kind, noun, count) in plan {
        for n in 0..count {
            let title = next_title(&mut dice, noun);
            let parent = match kind {
                "region" if n >= 10 => Some(by_kind["region"][dice.below(10)]),
                "site" => Some(by_kind["region"][n / SITES_PER_REGION]),
                "generic" if n >= 100 && dice.chance(25) => Some(*dice.pick(&by_kind["generic"])),
                _ => None,
            };
            let mut page = NewPage::new(kind, &title, audience(&mut dice, players))
                .body(body(&mut dice, players, &earlier));
            let summary = sentence(&mut dice);
            page = page.summary(&summary);
            if let Some(parent) = parent {
                page = page.under(parent);
            }
            if kind == "sessionLog" {
                page = page.sheet(json!({"session": {"number": {"value": n + 1}}}));
            }
            let id = b.page(universe, page).await?;
            earlier.push((id, title));
            by_kind.entry(kind).or_default().push(id);
        }
        tracing::info!(kind, count, "perf seed: pages created");
    }

    // Every character lives somewhere.
    for character in by_kind["character"].clone() {
        let site = *dice.pick(&by_kind["site"]);
        let audience = audience(&mut dice, players);
        b.relation(character, "residesIn", site, audience, json!({}))
            .await?;
    }
    tracing::info!("perf seed: relations created");

    // Areas roll their own dice, so the pins and everything else stay as they were before areas.
    let mut areas_dice = Dice(0xA4EA_5EED_2026_0134);
    for m in 0..MAPS {
        let depicts = by_kind["region"][m];
        let map = b
            .map(json!({
                "universeId": universe, "title": format!("Survey sheet {}", m + 1), "audience": everyone(),
                "depictsPageId": depicts,
            }))
            .await?;
        b.client
            .map_image(
                &format!("/api/v1/maps/{map}/image"),
                &pictures::reach_map(MAP_SIZE.0, MAP_SIZE.1),
            )
            .await?;
        let mut groups = Vec::new();
        for g in 0..GROUPS_PER_MAP {
            let audience = if g == 0 { dm_only() } else { everyone() };
            groups.push(
                b.map_part(
                    map,
                    "groups",
                    json!({"name": format!("Group {}", g + 1), "audience": audience}),
                )
                .await?,
            );
        }
        for p in 0..PINS_PER_MAP {
            let x = dice.below(MAP_SIZE.0 as usize);
            let y = dice.below(MAP_SIZE.1 as usize);
            let mut pin = json!({
                "x": x, "y": y, "label": format!("{} {p:03}", capitalized(dice.pick(WORDS))),
                "audience": audience(&mut dice, players), "groupId": dice.pick(&groups),
            });
            if dice.chance(50) {
                pin["link"] = json!({"page": dice.pick(&by_kind["site"])});
            }
            b.map_part(map, "pins", pin).await?;
        }
        for a in 0..AREAS_PER_MAP {
            let mut area = json!({
                "shape": area_shape(&mut areas_dice, a),
                "label": format!("{} fields {a:02}", capitalized(areas_dice.pick(WORDS))),
                "audience": audience(&mut areas_dice, players), "groupId": areas_dice.pick(&groups),
            });
            if areas_dice.chance(50) {
                area["link"] = json!({"page": areas_dice.pick(&by_kind["site"])});
            }
            b.map_part(map, "areas", area).await?;
        }
        tracing::info!(map = m + 1, "perf seed: map created");
    }
    Ok(b.counts)
}

#[cfg(test)]
mod tests {
    use loreforge_domain::maps::{AreaShape, parse_area_shape};

    use super::{Dice, MAP_SIZE, area_shape};

    /// Every generated shape passes the server's shape rule, so `seed-demo --perf` never stops on
    /// a 422 (and a polygon keeps every corner).
    #[test]
    fn perf_areas_pass_the_shape_rule() {
        let mut dice = Dice(0xA4EA_5EED_2026_0134);
        for n in 0..3_000 {
            let wire = area_shape(&mut dice, n);
            let shape: AreaShape =
                serde_json::from_value(wire.clone()).unwrap_or_else(|err| panic!("{err}: {wire}"));
            let parsed = parse_area_shape(shape.clone(), MAP_SIZE.0, MAP_SIZE.1);
            assert_eq!(parsed.as_ref().ok(), Some(&shape), "{wire}");
        }
    }
}
