//! `loreforge seed-demo` (ADR-034): fills an empty instance with a small demo campaign for
//! development. Only built with the `dev-tools` feature, never into the release image.
//!
//! The accounts are created directly; everything else goes through the public API as the DM, on
//! an in-process router, so references, relation gates, revisions and every other derived table are
//! written exactly as real edits write them.

use std::net::{Ipv4Addr, SocketAddr};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Method, Request, header};
use loreforge_domain::accounts::{DisplayName, Role, Username, validate_password};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

use crate::app::{AppState, build_router};
use crate::auth::password::Passwords;
use crate::auth::tokens::Token;
use crate::cli::SeedDemoArgs;
use crate::commands::{CommandError, read_password, reset_account_password};
use crate::config::Config;
use crate::db::Db;
use crate::repo::users;
use crate::services::accounts::{NewAccount, insert_account};

mod perf;

/// The demo accounts: the DM first, then the players.
const ACCOUNTS: [(&str, &str, Role); 4] = [
    ("gamemaster", "Game Master", Role::Dm),
    ("mira", "Mira", Role::Player),
    ("tobin", "Tobin", Role::Player),
    ("sela", "Sela", Role::Player),
];

/// `loreforge seed-demo`: seeds an empty database and prints how to sign in.
pub async fn seed_demo(config: Config, args: SeedDemoArgs) -> Result<(), CommandError> {
    let password = if args.password_stdin {
        Some(read_password(true)?)
    } else {
        None
    };
    let db = crate::commands::open_for_command(&config).await?;
    let result = if args.perf {
        seed_perf(&db, &config, password).await
    } else {
        seed(&db, &config, password).await
    };
    db.close().await;
    println!("{}", result?);
    Ok(())
}

/// `seed-demo --perf`: the large world of the performance check (ADR-131), on an open database.
/// Passwords work as in [`seed`]. Returns the text to print.
pub async fn seed_perf(db: &Db, config: &Config, password: Option<String>) -> Result<String, CommandError> {
    let shared = password.is_some();
    let password = match password {
        Some(password) => {
            validate_password(&password)?;
            password
        }
        None => Token::generate().raw().to_owned(),
    };
    let players = perf::accounts(db, &password).await?;
    let mut client = Client::new(db, config);
    client.sign_in(perf::DM, &password).await?;
    let counts = perf::world(&client, &players).await?;
    client.send(Method::POST, "/api/v1/auth/logout", None).await?;
    client.state.derive.drain(db).await.map_err(CommandError::from)?;

    let mut out = format!(
        "Seeded the performance world: {} pages, {} relations and {} maps with {} pins and {} areas.\n\
         Accounts: {} (DM); {} to {} (players).\n",
        counts.pages,
        counts.relations,
        counts.maps,
        counts.pins,
        counts.areas,
        perf::DM,
        perf::player_name(1),
        perf::player_name(perf::PLAYERS),
    );
    if shared {
        out.push_str("Every account uses the password you entered.");
    } else {
        let names = std::iter::once(perf::DM.to_owned()).chain((1..=perf::PLAYERS).map(perf::player_name));
        for username in names {
            let link = reset_account_password(db, config, &Username::parse(&username)?, None).await?;
            out.push('\n');
            out.push_str(&link);
        }
    }
    Ok(out)
}

/// The work of `seed-demo`, on an open database. With `password`, every demo account gets it;
/// without, each gets an unguessable one and the output lists one-time reset links. Returns the
/// text to print.
pub async fn seed(db: &Db, config: &Config, password: Option<String>) -> Result<String, CommandError> {
    let shared = password.is_some();
    let password = match password {
        Some(password) => {
            validate_password(&password)?;
            password
        }
        None => Token::generate().raw().to_owned(),
    };

    // Accounts. Refusing unless the instance is empty keeps demo data out of real campaigns.
    let hashes = {
        let passwords = Passwords::new();
        let mut hashes = Vec::new();
        for _ in ACCOUNTS {
            hashes.push(passwords.hash(password.clone()).await?);
        }
        hashes
    };
    let mut ids = Vec::new();
    let mut tx = db.write().await?;
    if users::count(&mut *tx).await? > 0 {
        return Err(CommandError::Input(
            "seed-demo only fills an empty instance, and this one already has accounts.".to_owned(),
        ));
    }
    for ((username, display_name, role), password_hash) in ACCOUNTS.into_iter().zip(hashes) {
        let user = insert_account(
            &mut tx,
            &NewAccount {
                username: Username::parse(username)?,
                display_name: DisplayName::parse(display_name)?,
                role,
                password_hash,
            },
        )
        .await?;
        ids.push(user.id);
    }
    tx.commit().await?;
    let players = Players {
        mira: ids[1],
        tobin: ids[2],
        sela: ids[3],
    };

    let mut client = Client::new(db, config);
    client.sign_in("gamemaster", &password).await?;
    let counts = campaign(&client, &players).await?;
    client.send(Method::POST, "/api/v1/auth/logout", None).await?;
    // Whatever the writes queued for the derive job, so search and feeds are complete at once.
    client.state.derive.drain(db).await.map_err(CommandError::from)?;

    let mut out = format!(
        "Seeded the demo campaign: {} universes, {} pages, {} relations, {} images and {} maps with {} pins \
         and {} areas.\n\
         Accounts: gamemaster (DM); mira, tobin and sela (players).\n",
        counts.universes,
        counts.pages,
        counts.relations,
        counts.images,
        counts.maps,
        counts.pins,
        counts.areas
    );
    if shared {
        out.push_str("Every demo account uses the password you entered.");
    } else {
        for (username, _, _) in ACCOUNTS {
            let link = reset_account_password(db, config, &Username::parse(username)?, None).await?;
            out.push('\n');
            out.push_str(&link);
        }
    }
    Ok(out)
}

#[derive(Clone, Copy)]
struct Players {
    mira: Uuid,
    tobin: Uuid,
    sela: Uuid,
}

#[derive(Default)]
struct Counts {
    universes: usize,
    pages: usize,
    relations: usize,
    images: usize,
    maps: usize,
    pins: usize,
    areas: usize,
}

/// Requests to the in-process API, as a browser on `PUBLIC_URL` would send them.
struct Client {
    router: Router,
    state: AppState,
    origin: String,
    cookie: Option<String>,
}

impl Client {
    fn new(db: &Db, config: &Config) -> Self {
        let state = AppState::new(config.clone(), db.clone(), CancellationToken::new());
        let peer = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        Self {
            router: build_router(state.clone()).layer(MockConnectInfo(peer)),
            state,
            origin: config.public_origin.clone(),
            cookie: None,
        }
    }

    async fn sign_in(&mut self, username: &str, password: &str) -> Result<(), CommandError> {
        let body = json!({"username": username, "password": password});
        let response = self
            .request(Method::POST, "/api/v1/auth/login", Some(&body))
            .await?;
        self.cookie = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find(|value| value.contains("lf_session="))
            .and_then(|value| value.split(';').next())
            .map(str::to_owned);
        if self.cookie.is_none() {
            return Err(CommandError::Input(
                "seed-demo could not sign in as the DM.".to_owned(),
            ));
        }
        Ok(())
    }

    async fn request(
        &self,
        method: Method,
        uri: &str,
        body: Option<&Value>,
    ) -> Result<axum::response::Response, CommandError> {
        match body {
            Some(json) => {
                self.exchange(
                    method,
                    uri,
                    Some("application/json"),
                    Body::from(json.to_string()),
                )
                .await
            }
            None => self.exchange(method, uri, None, Body::empty()).await,
        }
    }

    /// Uploads a picture as the browser's image upload does, and returns its id.
    async fn upload(&self, filename: &str, png: &[u8]) -> Result<Uuid, CommandError> {
        self.upload_to(Method::POST, "/api/v1/assets", filename, png)
            .await
    }

    /// Uploads a map's or layer's image and waits until it is processed.
    async fn map_image(&self, uri: &str, png: &[u8]) -> Result<(), CommandError> {
        self.upload_to(Method::PUT, uri, "map.png", png).await?;
        self.state.map_jobs.wait_idle().await;
        Ok(())
    }

    /// Sends a file in a multipart form (field `file`), and returns the id in the reply.
    async fn upload_to(
        &self,
        method: Method,
        uri: &str,
        filename: &str,
        png: &[u8],
    ) -> Result<Uuid, CommandError> {
        let boundary = "loreforge-seed-demo";
        let mut body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n\
             Content-Type: image/png\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(png);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let content_type = format!("multipart/form-data; boundary={boundary}");
        let response = self
            .exchange(method, uri, Some(&content_type), Body::from(body))
            .await?;
        let bytes = to_bytes(response.into_body(), 1 << 20)
            .await
            .map_err(|err| CommandError::Input(format!("seed-demo could not read a response: {err}")))?;
        serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|created| created["id"].as_str().and_then(|id| id.parse().ok()))
            .ok_or_else(|| CommandError::Input("seed-demo expected an id for an upload".to_owned()))
    }

    async fn exchange(
        &self,
        method: Method,
        uri: &str,
        content_type: Option<&str>,
        body: Body,
    ) -> Result<axum::response::Response, CommandError> {
        let mut builder = Request::builder()
            .method(method.clone())
            .uri(uri)
            .header(header::ORIGIN, &self.origin);
        if let Some(cookie) = &self.cookie {
            builder = builder.header(header::COOKIE, cookie);
        }
        if let Some(content_type) = content_type {
            builder = builder.header(header::CONTENT_TYPE, content_type);
        }
        let request = builder
            .body(body)
            .map_err(|err| CommandError::Input(format!("seed-demo built a bad request: {err}")))?;
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .unwrap_or_else(|never| match never {});
        if response.status().is_success() {
            return Ok(response);
        }
        let status = response.status();
        let text = to_bytes(response.into_body(), 1 << 20).await.unwrap_or_default();
        Err(CommandError::Input(format!(
            "seed-demo stopped: {method} {uri} answered {status}: {}",
            String::from_utf8_lossy(&text)
        )))
    }

    async fn send(&self, method: Method, uri: &str, body: Option<Value>) -> Result<Value, CommandError> {
        let response = self.request(method, uri, body.as_ref()).await?;
        let bytes = to_bytes(response.into_body(), 16 << 20)
            .await
            .map_err(|err| CommandError::Input(format!("seed-demo could not read a response: {err}")))?;
        if bytes.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&bytes)
            .map_err(|err| CommandError::Input(format!("seed-demo got a response it can't read: {err}")))
    }

    async fn id(&self, uri: &str, body: Value) -> Result<Uuid, CommandError> {
        let created = self.send(Method::POST, uri, Some(body)).await?;
        created["id"]
            .as_str()
            .and_then(|id| id.parse().ok())
            .ok_or_else(|| CommandError::Input(format!("seed-demo expected an id from {uri}")))
    }
}

/// Builds the campaign through the API.
struct Builder<'a> {
    client: &'a Client,
    counts: Counts,
}

/// A page to create: everything but the universe.
struct NewPage<'a> {
    kind: &'a str,
    title: &'a str,
    summary: Option<&'a str>,
    parent: Option<Uuid>,
    audience: Value,
    body: Option<Value>,
    sheet: Option<Value>,
    tags: &'a [&'a str],
    image: Option<(Uuid, &'a str)>,
}

impl<'a> NewPage<'a> {
    fn new(kind: &'a str, title: &'a str, audience: Value) -> Self {
        Self {
            kind,
            title,
            summary: None,
            parent: None,
            audience,
            body: None,
            sheet: None,
            tags: &[],
            image: None,
        }
    }
    fn image(mut self, asset: Uuid, alt: &'a str) -> Self {
        self.image = Some((asset, alt));
        self
    }
    fn summary(mut self, summary: &'a str) -> Self {
        self.summary = Some(summary);
        self
    }
    fn under(mut self, parent: Uuid) -> Self {
        self.parent = Some(parent);
        self
    }
    fn body(mut self, body: Value) -> Self {
        self.body = Some(body);
        self
    }
    fn sheet(mut self, sheet: Value) -> Self {
        self.sheet = Some(sheet);
        self
    }
    fn tags(mut self, tags: &'a [&'a str]) -> Self {
        self.tags = tags;
        self
    }
}

impl Builder<'_> {
    async fn universe(&mut self, name: &str, summary: &str, audience: Value) -> Result<Uuid, CommandError> {
        self.counts.universes += 1;
        self.client
            .id(
                "/api/v1/universes",
                json!({"name": name, "summary": summary, "audience": audience}),
            )
            .await
    }

    async fn page(&mut self, universe: Uuid, page: NewPage<'_>) -> Result<Uuid, CommandError> {
        self.counts.pages += 1;
        let mut body = json!({
            "universeId": universe, "kind": page.kind, "title": page.title,
            "audience": page.audience, "tags": page.tags,
        });
        if let Some(summary) = page.summary {
            body["summary"] = json!(summary);
        }
        if let Some(parent) = page.parent {
            body["parentId"] = json!(parent);
        }
        if let Some(doc) = page.body {
            body["body"] = doc;
        }
        if let Some(sheet) = page.sheet {
            body["sheet"] = sheet;
        }
        if let Some((asset, alt)) = page.image {
            body["image"] = json!({"assetId": asset, "alt": alt});
        }
        self.client.id("/api/v1/pages", body).await
    }

    async fn picture(&mut self, filename: &str, png: &[u8]) -> Result<Uuid, CommandError> {
        self.counts.images += 1;
        self.client.upload(filename, png).await
    }

    async fn map(&mut self, body: Value) -> Result<Uuid, CommandError> {
        self.counts.maps += 1;
        self.client.id("/api/v1/maps", body).await
    }

    /// Adds a layer, group, pin or area (`part` is `layers`, `groups`, `pins` or `areas`).
    async fn map_part(&mut self, map: Uuid, part: &str, body: Value) -> Result<Uuid, CommandError> {
        match part {
            "pins" => self.counts.pins += 1,
            "areas" => self.counts.areas += 1,
            _ => {}
        }
        self.client.id(&format!("/api/v1/maps/{map}/{part}"), body).await
    }

    async fn relation(
        &mut self,
        source: Uuid,
        kind: &str,
        target: Uuid,
        audience: Value,
        extra: Value,
    ) -> Result<Uuid, CommandError> {
        self.counts.relations += 1;
        let mut body =
            json!({"sourcePageId": source, "targetPageId": target, "kind": kind, "audience": audience});
        if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
            body.extend(extra.clone());
        }
        self.client.id("/api/v1/relations", body).await
    }
}

fn everyone() -> Value {
    json!({"kind": "allPlayers"})
}

fn dm_only() -> Value {
    json!({"kind": "dm"})
}

fn only(players: &[Uuid]) -> Value {
    let mut players = players.to_vec();
    players.sort();
    json!({"kind": "players", "players": players})
}

fn doc(blocks: Vec<Value>) -> Value {
    json!({"type": "doc", "content": blocks})
}

/// A paragraph of plain text and page mentions (`Part::Text` / `Part::Mention`).
fn para(parts: &[Part<'_>]) -> Value {
    let content: Vec<Value> = parts
        .iter()
        .map(|part| match part {
            Part::Text(text) => json!({"type": "text", "text": text}),
            Part::Mention(page, label) => {
                json!({"type": "pageMention", "attrs": {"pageId": page, "label": label}})
            }
        })
        .collect();
    json!({"type": "paragraph", "content": content})
}

fn text(text: &str) -> Value {
    para(&[Part::Text(text)])
}

fn secret(audience: Value, label: &str, blocks: Vec<Value>) -> Value {
    json!({"type": "secretBlock", "attrs": {"id": null, "audience": audience, "label": label}, "content": blocks})
}

enum Part<'a> {
    Text(&'a str),
    Mention(Uuid, &'a str),
}

/// A rich-text slot of one paragraph.
fn prose(words: &str) -> Value {
    json!({"value": doc(vec![text(words)])})
}

/// A plain slot.
fn value(value: Value) -> Value {
    json!({"value": value})
}

fn choice(key: &str) -> Value {
    json!({"value": {"key": key}})
}

fn date(display: &str, year: i64, month: i64, day: i64) -> Value {
    json!({"sortKey": year * 10_000 + month * 100 + day, "display": display,
           "parts": {"year": year, "month": month, "day": day}})
}

/// The demo campaign: a coast with a port town and its tavern, the people there, a deity, a
/// faction, two sessions, and secrets for the DM, for one player, or for two.
async fn campaign(client: &Client, players: &Players) -> Result<Counts, CommandError> {
    use Part::{Mention, Text};
    let mut b = Builder {
        client,
        counts: Counts::default(),
    };
    let Players { mira, tobin, sela } = *players;
    let pcs = [mira, tobin, sela];

    let coast = b
        .universe(
            "The Shattered Coast",
            "A drowned kingdom's coast, where the tides uncover old things.",
            everyone(),
        )
        .await?;
    let draft = b
        .universe(
            "Next campaign",
            "Ideas for the campaign after this one.",
            dm_only(),
        )
        .await?;

    // Places.
    let varros = b
        .page(
            coast,
            NewPage::new("region", "Varros", everyone())
                .summary("The continent the campaign takes place on.")
                .sheet(json!({"quickFacts": {"regionType": choice("continent")}}))
                .body(doc(vec![text(
                    "A long continent of salt marsh and cliffs, broken by the sea three centuries ago.",
                )])),
        )
        .await?;
    let reach = b
        .page(
            coast,
            NewPage::new("region", "The Ember Reach", everyone())
                .under(varros)
                .summary("A coastal kingdom of lighthouses and smugglers.")
                .sheet(json!({
                    "quickFacts": {
                        "regionType": choice("kingdomNation"),
                        "population": value(json!("about 60,000")),
                        "demonym": value(json!("Reacher")),
                        "languages": value(json!(["Common", "Old Varrosi"])),
                        "dangerLevel": choice("low"),
                    },
                    "power": {"governmentPolitics": prose(
                        "A queen rules from Port Emberly; the Ember Compact decides which ships may dock.",
                    )},
                    "atTheTable": {"rumorsHooks": prose("Lights have been seen in the drowned temple at low tide.")},
                    "dm": {"truthBehindRumors": prose(
                        "The lights are the Pale King's servants, searching the temple for the old flame.",
                    )},
                }))
                .body(doc(vec![
                    text("Ruled from the lighthouse-city of Port Emberly, the Reach lives from the sea."),
                    secret(
                        dm_only(),
                        "The truth",
                        vec![text("The Reach's queen died a year ago; her steward hides it.")],
                    ),
                ])),
        )
        .await?;
    let grimwood = b
        .page(
            coast,
            NewPage::new("region", "The Grimwood", only(&[mira]))
                .under(varros)
                .summary("A forest only Mira has heard of, from her grandmother's stories.")
                .sheet(json!({"quickFacts": {"regionType": choice("forest")}})),
        )
        .await?;
    // Pictures: drawn here, uploaded like any image (SPEC §9).
    let harbor_view = b.picture("port-emberly.png", &pictures::harbor()).await?;
    let harrow_face = b
        .picture(
            "old-harrow.png",
            &pictures::portrait([196, 150, 120], [92, 64, 48], [70, 96, 120]),
        )
        .await?;
    let king_face = b
        .picture(
            "pale-king.png",
            &pictures::portrait([214, 222, 226], [40, 52, 66], [24, 30, 40]),
        )
        .await?;
    let ledger = b.picture("smugglers-ledger.png", &pictures::ledger()).await?;
    let port = b
        .page(
            coast,
            NewPage::new("site", "Port Emberly", everyone())
                .image(harbor_view, "Terraced streets above the harbor, the lighthouse at the top")
                .under(reach)
                .summary("The lighthouse-city, capital of the Ember Reach.")
                .sheet(json!({
                    "quickFacts": {
                        "siteType": choice("city"),
                        "currentStatus": choice("thriving"),
                        "population": value(json!("about 12,000")),
                        "services": value(json!([{"key": "market"}, {"key": "temple"}, {"key": "healer"}, {"key": "shipyard"}])),
                        "dangerLevel": choice("low"),
                    },
                    "common": {"sensoryImpressions": prose("Gulls, tar and frying fish; the lighthouse bell every hour.")},
                    "settlement": {"districts": prose("The Terraces, the Docks and the Lamp Quarter around the lighthouse.")},
                }))
                .body(doc(vec![text(
                    "Terraced streets climb from the harbor to the great lighthouse, whose fire never goes out.",
                )])),
        )
        .await?;
    let goose = b
        .page(
            coast,
            NewPage::new("site", "The Gilded Goose", everyone())
                .under(port)
                .summary("A dockside tavern with the best fish stew in the Reach.")
                .sheet(json!({
                    "quickFacts": {
                        "siteType": choice("tavern"),
                        "currentStatus": choice("stable"),
                        "services": value(json!([{"key": "inn"}, {"key": "tavern"}])),
                        // What the party knows, for the two who went down there.
                        "explorationStatus": {"value": {"key": "visited"}, "audience": only(&[mira, tobin])},
                    },
                    "structure": {"layout": prose("A taproom, a kitchen, six rooms upstairs and a cellar nobody may enter.")},
                    "dm": {"secrets": prose("The cellar tunnel leads to a smugglers' cove under the cliffs.")},
                }))
                .body(doc(vec![
                    text("Low beams, a roaring hearth and a landlord who remembers every face."),
                    secret(
                        only(&[mira]),
                        "What Mira noticed",
                        vec![text("The cellar door is barred from the inside, and the floor there is wet with seawater.")],
                    ),
                    secret(
                        dm_only(),
                        "The smugglers' ledger",
                        vec![json!({"type": "image", "attrs": {
                            "assetId": ledger, "alt": "A ledger page listing night arrivals",
                            "caption": "Kept behind a loose stone in the cellar", "size": "medium"}})],
                    ),
                ])),
        )
        .await?;
    let ruins = b
        .page(
            coast,
            NewPage::new("site", "Ashfall Ruins", dm_only())
                .under(reach)
                .summary("A drowned temple the tides uncover once a month.")
                .sheet(json!({
                    "quickFacts": {
                        "siteType": choice("ruin"),
                        "currentStatus": choice("hidden"),
                        "dangerLevel": choice("deadly"),
                        "levelRange": value(json!("5–8")),
                        "explorationStatus": choice("rumored"),
                    },
                    "adventureSite": {"origin": prose("A temple of Seraphel, drowned when the sea broke the coast.")},
                })),
        )
        .await?;
    b.relation(port, "capitalOf", reach, everyone(), json!({}))
        .await?;

    // A faction and a house-rules article.
    let compact = b
        .page(
            coast,
            NewPage::new("generic", "The Ember Compact", everyone())
                .summary("The guild of lighthouse keepers.")
                .body(doc(vec![text(
                    "Sworn to keep the lights burning, the Compact also decides which ships may dock.",
                )])),
        )
        .await?;
    b.page(
        coast,
        NewPage::new("generic", "House rules", everyone())
            .summary("How we play at this table.")
            .body(doc(vec![
                text("Critical hits roll the damage dice twice."),
                text("Inspiration can be passed to another player."),
            ])),
    )
    .await?;
    b.page(
        coast,
        NewPage::new("generic", "Campaign arc", dm_only())
            .summary("Where the story is heading.")
            .body(doc(vec![text(
                "The Pale King wants the lighthouse fire; the Compact's oath is all that holds him back.",
            )])),
    )
    .await?;

    // People.
    let seraphel = b
        .page(
            coast,
            NewPage::new("character", "Seraphel", everyone())
                .summary("The Lady of the Lamp, goddess of safe harbors.")
                .sheet(json!({
                    "quickFacts": {"characterType": choice("deity")},
                    "naming": {"epithet": value(json!("the Lady of the Lamp"))},
                    "divine": {
                        "divineDomains": prose("Light, harbors, homecoming."),
                        "symbols": prose("A lantern held above the waves."),
                        "tenets": prose("Keep a light burning for those still at sea."),
                    },
                })),
        )
        .await?;
    // Player characters, each linked to who plays them.
    let pc = |title: &'static str, summary: &'static str, player: Uuid, occupation: &str| {
        NewPage::new("character", title, everyone())
            .summary(summary)
            .sheet(json!({
                "quickFacts": {
                    "characterType": choice("playerCharacter"),
                    "status": choice("alive"),
                    "playerAccount": value(json!(player)),
                    "occupation": value(json!(occupation)),
                },
            }))
    };
    let mira_pc = b
        .page(
            coast,
            pc(
                "Mira Vell",
                "A cartographer looking for her lost grandmother.",
                mira,
                "Cartographer",
            ),
        )
        .await?;
    let tobin_pc = b
        .page(
            coast,
            pc(
                "Tobin Ashgrove",
                "A former city watchman with a conscience.",
                tobin,
                "Watchman",
            ),
        )
        .await?;
    let sela_pc = b
        .page(
            coast,
            pc(
                "Sela Brightwater",
                "A tide-priestess who hears the drowned.",
                sela,
                "Tide-priestess",
            ),
        )
        .await?;
    let npc = |title: &'static str, summary: &'static str| {
        NewPage::new("character", title, everyone())
            .summary(summary)
            .tags(&["npc"])
    };
    let harrow = b
        .page(
            coast,
            npc("Old Harrow", "Landlord of the Gilded Goose.")
                .image(harrow_face, "Old Harrow, grey-bearded, in a brown coat")
                .sheet(json!({
                    "quickFacts": {
                        "characterType": choice("npc"),
                        "status": choice("alive"),
                        "occupation": value(json!("Innkeeper")),
                        "age": value(json!("about sixty")),
                        // Only the DM decides what he really is.
                        "alignment": {"value": {"key": "neutral"}, "audience": dm_only()},
                    },
                    "naming": {"epithet": value(json!("the Quiet")), "pronunciation": value(json!("HAIR-oh"))},
                    "personality": {
                        "traits": value(json!([{"key": "observant"}, {"key": "secretive"}, {"key": "generous"}])),
                        "motivation": prose("Keep his daughter safe and his debts hidden."),
                    },
                    // Mira and Tobin heard his story in session 2.
                    "mindHistory": {
                        "audience": only(&[mira, tobin]),
                        "personalHistory": prose("He sailed with pirates before he bought the Goose."),
                    },
                    "dm": {
                        "roleplaying": prose("Gravelly voice; polishes the same mug when nervous."),
                        "secrets": prose("He passes the Compact's ship lists to smugglers."),
                    },
                }))
                .body(doc(vec![
                    para(&[
                        Text("Harrow has kept "),
                        Mention(goose, "the Gilded Goose"),
                        Text(" for thirty years."),
                    ]),
                    secret(
                        only(&[mira]),
                        "Mira's family",
                        vec![text("Harrow owes Mira's grandmother a debt he has never repaid.")],
                    ),
                    secret(
                        dm_only(),
                        "Harrow's secret",
                        vec![text("He passes the Compact's ship lists to smugglers.")],
                    ),
                ])),
        )
        .await?;
    let wren = b
        .page(
            coast,
            npc("Wren Harrow", "Harrow's daughter, who runs the kitchen.")
                .sheet(json!({"quickFacts": {"characterType": choice("npc"), "status": choice("alive")}})),
        )
        .await?;
    let ione = b
        .page(
            coast,
            npc("Sister Ione", "Keeper of the great lighthouse.").sheet(json!({
                "quickFacts": {
                    "characterType": choice("npc"),
                    "status": choice("alive"),
                    "speciesText": value(json!("Human")),
                    "occupation": value(json!("Lighthouse keeper")),
                },
            })),
        )
        .await?;
    let steward = b
        .page(
            coast,
            npc("Steward Maren Ashe", "Rules the Reach in the queen's name.")
                .sheet(json!({"quickFacts": {"characterType": choice("npc"), "status": choice("alive")}})),
        )
        .await?;
    let pale_king = b
        .page(
            coast,
            NewPage::new("character", "The Pale King", dm_only())
                .image(king_face, "A pale, crowned figure in the dark")
                .summary("A drowned lord who wants the lighthouse fire.")
                .sheet(json!({"quickFacts": {"characterType": choice("npc"), "status": choice("undead")}})),
        )
        .await?;

    b.relation(
        steward,
        "rules",
        reach,
        everyone(),
        json!({"descriptor": "as steward"}),
    )
    .await?;
    b.relation(harrow, "notableAt", goose, everyone(), json!({}))
        .await?;
    b.relation(ione, "notableAt", port, everyone(), json!({})).await?;
    b.relation(grimwood, "borders", reach, only(&[mira]), json!({}))
        .await?;
    b.relation(harrow, "bornIn", port, everyone(), json!({})).await?;
    b.relation(harrow, "residesIn", goose, everyone(), json!({}))
        .await?;
    b.relation(
        harrow,
        "worksAt",
        goose,
        everyone(),
        json!({"descriptor": "landlord"}),
    )
    .await?;
    b.relation(
        harrow,
        "parentOf",
        wren,
        everyone(),
        json!({"attitudeForward": 3, "attitudeBackward": 1}),
    )
    .await?;
    b.relation(wren, "residesIn", goose, everyone(), json!({}))
        .await?;
    b.relation(ione, "worships", seraphel, everyone(), json!({}))
        .await?;
    b.relation(
        ione,
        "memberOf",
        compact,
        everyone(),
        json!({"descriptor": "keeper of the great light"}),
    )
    .await?;
    b.relation(ione, "currentlyAt", port, everyone(), json!({}))
        .await?;
    b.relation(compact, "presentAt", port, everyone(), json!({}))
        .await?;
    b.relation(
        harrow,
        "friendOf",
        mira_pc,
        only(&[mira]),
        json!({"notes": {"reason": {"value": "An old debt to Mira's grandmother."}}}),
    )
    .await?;
    b.relation(
        pale_king,
        "enemyOf",
        ione,
        dm_only(),
        json!({"attitudeForward": -3}),
    )
    .await?;
    b.relation(pale_king, "currentlyAt", ruins, dm_only(), json!({}))
        .await?;
    b.relation(
        tobin_pc,
        "friendOf",
        sela_pc,
        everyone(),
        json!({"attitudeForward": 2, "attitudeBackward": 2}),
    )
    .await?;
    b.relation(mira_pc, "bornIn", grimwood, only(&[mira]), json!({}))
        .await?;

    // Sessions.
    let first = b
        .page(
            coast,
            NewPage::new("sessionLog", "Arrival at Port Emberly", everyone()).sheet(json!({
                "session": {
                    "number": {"value": 1},
                    "playedOn": {"value": "2026-09-05"},
                    "inWorldStart": {"value": date("1st of Emberfall, 1203 AR", 1203, 9, 1)},
                    "attendees": {"value": pcs},
                },
                "story": {
                    "recap": {"value": doc(vec![para(&[
                        Text("The party came ashore at "),
                        Mention(port, "Port Emberly"),
                        Text(" and took rooms with "),
                        Mention(harrow, "Old Harrow"),
                        Text("."),
                    ])])},
                    "openThreads": {"value": doc(vec![text("Who paid Harrow to watch the party?")])},
                },
                "dm": {"prep": {"value": doc(vec![text("Introduce the Compact; foreshadow the Pale King.")])}},
            })),
        )
        .await?;
    let second = b
        .page(
            coast,
            NewPage::new("sessionLog", "The cellar", everyone()).sheet(json!({
                "session": {
                    "number": {"value": 2},
                    "playedOn": {"value": "2026-09-19"},
                    "inWorldStart": {"value": date("3rd of Emberfall, 1203 AR", 1203, 9, 3)},
                    "attendees": {"value": [mira, tobin]},
                },
                "story": {
                    "recap": {"value": doc(vec![
                        para(&[
                            Text("Mira and Tobin searched "),
                            Mention(goose, "the Gilded Goose"),
                            Text(" at night."),
                        ]),
                        secret(only(&[mira, tobin]), "What they found", vec![text(
                            "A tunnel under the cellar, leading towards the sea.",
                        )]),
                    ])},
                    "loot": {"value": doc(vec![text("A brass key stamped with a lighthouse.")])},
                },
            })),
        )
        .await?;
    for pc in [mira_pc, tobin_pc, sela_pc] {
        b.relation(first, "featuresCharacter", pc, everyone(), json!({}))
            .await?;
    }
    for pc in [mira_pc, tobin_pc] {
        b.relation(second, "featuresCharacter", pc, everyone(), json!({}))
            .await?;
    }

    // The "npc" tag is for everyone; tags are DM-only until marked player-visible.
    let tags = client.send(Method::GET, "/api/v1/tags", None).await?;
    if let Some(tag) = tags
        .as_array()
        .and_then(|tags| tags.iter().find(|tag| tag["name"] == "npc"))
        .and_then(|tag| tag["id"].as_str())
    {
        client
            .send(
                Method::PATCH,
                &format!("/api/v1/tags/{tag}"),
                Some(json!({"playerVisible": true})),
            )
            .await?;
    }

    maps(
        &mut b,
        Places {
            coast,
            reach,
            port,
            goose,
            ruins,
            grimwood,
        },
        mira,
    )
    .await?;

    b.page(
        draft,
        NewPage::new("generic", "The sunken crown", dm_only())
            .summary("A heist in a drowned palace.")
            .body(doc(vec![text(
                "The players would work for the Pale King without knowing it.",
            )])),
    )
    .await?;

    Ok(b.counts)
}

/// The places the demo maps show.
struct Places {
    coast: Uuid,
    reach: Uuid,
    port: Uuid,
    goose: Uuid,
    ruins: Uuid,
    grimwood: Uuid,
}

/// Two maps (SPEC §8): the Ember Reach, large enough to be tiled, with towns, rumours for Mira and
/// the DM's notes, and four areas (ADR-134); and the Gilded Goose's floor plan, whose cellar only
/// the DM sees.
async fn maps(b: &mut Builder<'_>, places: Places, mira: Uuid) -> Result<(), CommandError> {
    use Part::{Mention, Text};
    let Places {
        coast,
        reach,
        port,
        goose,
        ruins,
        grimwood,
    } = places;

    let goose_map = b
        .map(json!({
            "universeId": coast, "title": "The Gilded Goose", "audience": everyone(),
            "depictsPageId": goose, "baseLabel": "Taproom",
            "description": doc(vec![text("Floor plan of the tavern, drawn by Tobin from memory.")]),
        }))
        .await?;
    b.client
        .map_image(
            &format!("/api/v1/maps/{goose_map}/image"),
            &pictures::floor_plan(0),
        )
        .await?;
    let upstairs = b
        .map_part(
            goose_map,
            "layers",
            json!({"kind": "floor", "name": "Upstairs", "audience": everyone()}),
        )
        .await?;
    let cellar = b
        .map_part(
            goose_map,
            "layers",
            json!({"kind": "floor", "name": "Cellar", "audience": dm_only()}),
        )
        .await?;
    for (layer, plan) in [(upstairs, 1), (cellar, 2)] {
        b.client
            .map_image(
                &format!("/api/v1/map-layers/{layer}/image"),
                &pictures::floor_plan(plan),
            )
            .await?;
    }
    b.map_part(
        goose_map,
        "pins",
        json!({"x": 300, "y": 420, "label": "Hearth", "icon": "flame", "color": "ochre", "audience": everyone(),
               "description": doc(vec![text("The landlord's chair stands beside it.")])}),
    )
    .await?;
    b.map_part(
        goose_map,
        "pins",
        json!({"x": 880, "y": 250, "label": "Room 4", "icon": "bed", "floorId": upstairs, "audience": only(&[mira]),
               "description": doc(vec![text("Where Mira found the note under the floorboard.")])}),
    )
    .await?;
    b.map_part(
        goose_map,
        "pins",
        json!({"x": 1040, "y": 640, "label": "Tunnel to the cove", "icon": "doorOpen", "color": "wax",
               "floorId": cellar, "audience": everyone()}),
    )
    .await?;

    let reach_map = b
        .map(json!({
            "universeId": coast, "title": "The Ember Reach", "audience": everyone(), "depictsPageId": reach,
            "scale": {"distance": 0.05, "unit": "miles"},
            "description": doc(vec![
                para(&[Text("The coast from "), Mention(port, "Port Emberly"), Text(" to the salt marshes.")]),
                secret(dm_only(), "Not on any chart", vec![text("The drowned temple lies off the southern cliffs.")]),
            ]),
        }))
        .await?;
    b.client
        .map_image(
            &format!("/api/v1/maps/{reach_map}/image"),
            &pictures::reach_map(4400, 2800),
        )
        .await?;
    let borders = b
        .map_part(
            reach_map,
            "layers",
            json!({"kind": "overlay", "name": "Borders", "audience": everyone(), "defaultOn": true, "opacity": 0.7}),
        )
        .await?;
    b.client
        .map_image(
            &format!("/api/v1/map-layers/{borders}/image"),
            &pictures::borders(1100, 700),
        )
        .await?;
    let towns = b
        .map_part(
            reach_map,
            "groups",
            json!({"name": "Towns", "icon": "castle", "color": "sea", "audience": everyone()}),
        )
        .await?;
    let rumours = b
        .map_part(
            reach_map,
            "groups",
            json!({"name": "Rumours", "icon": "eye", "color": "plum", "audience": only(&[mira])}),
        )
        .await?;
    let notes = b
        .map_part(
            reach_map,
            "groups",
            json!({"name": "DM notes", "icon": "key", "color": "wax", "defaultOn": true}),
        )
        .await?;
    for pin in [
        json!({"x": 2060, "y": 1290, "label": "Port Emberly", "groupId": towns, "link": {"page": port},
               "audience": everyone()}),
        json!({"x": 2120, "y": 1340, "label": "The Gilded Goose", "icon": "beer", "groupId": towns,
               "link": {"map": goose_map}, "showLabel": false, "audience": everyone()}),
        json!({"x": 1210, "y": 1610, "label": "Wreck of the Saltmaiden", "icon": "ship", "color": "slate",
               "audience": everyone(), "description": doc(vec![text("Her masts still show at low tide.")])}),
        json!({"x": 3320, "y": 880, "label": "The Grimwood", "groupId": rumours, "link": {"page": grimwood},
               "icon": "trees", "audience": everyone()}),
        json!({"x": 1790, "y": 2150, "label": "Ashfall Ruins", "icon": "skull", "link": {"page": ruins},
               "description": doc(vec![text("Uncovered by the lowest tide of the month.")])}),
        json!({"x": 1990, "y": 1450, "label": "Smugglers' cove", "groupId": notes, "audience": everyone(),
               "description": doc(vec![para(&[Text("Reached through the cellar of "), Mention(goose, "the Goose"), Text(".")])])}),
    ] {
        b.map_part(reach_map, "pins", pin).await?;
    }
    // Areas (ADR-134): the forest only Mira has heard of (open itself, but in her Rumours group);
    // the port, whose pin already names it; marshes with no link, which open a popover; and a
    // temple only the DM knows of. The port's circle reaches from its pin towards the coast: its
    // centre, where the label chip sits, lies well off the pin, which would otherwise cover it.
    let polygon = |points: &[(u32, u32)]| {
        let points: Vec<Value> = points.iter().map(|(x, y)| json!({"x": x, "y": y})).collect();
        json!({"kind": "polygon", "points": points})
    };
    let forest = polygon(&[
        (2900, 820),
        (3070, 700),
        (3300, 730),
        (3420, 860),
        (3360, 1040),
        (3180, 1150),
        (2960, 1110),
        (2850, 960),
    ]);
    // A crescent along the coast north of the port.
    let marshes = polygon(&[
        (2110, 380),
        (2340, 550),
        (2370, 660),
        (2260, 820),
        (2040, 960),
        (1800, 1030),
        (1880, 1130),
        (2280, 1080),
        (2560, 880),
        (2640, 640),
        (2500, 420),
        (2240, 340),
    ]);
    for area in [
        json!({"shape": forest, "label": "The Grimwood", "groupId": rumours, "link": {"page": grimwood},
               "audience": everyone()}),
        json!({"shape": {"kind": "circle", "x": 1910, "y": 1350, "radius": 190}, "label": "Port Emberly",
               "showLabel": false, "groupId": towns, "link": {"page": port}, "audience": everyone()}),
        json!({"shape": marshes, "label": "Salt marshes", "color": "moss", "audience": everyone(),
               "description": doc(vec![text("Reed beds and tidal channels; the paths move with every tide.")])}),
        json!({"shape": {"kind": "rectangle", "x": 1400, "y": 2400, "width": 440, "height": 240},
               "label": "The drowned temple", "color": "wax", "audience": dm_only(),
               "description": doc(vec![text("Off the southern cliffs; the Pale King's servants dive here.")])}),
    ] {
        b.map_part(reach_map, "areas", area).await?;
    }

    // The maps of the Reach, and the Goose's floor plan followed by the map of the Reach around it.
    for (page, maps) in [(reach, vec![reach_map]), (goose, vec![goose_map, reach_map])] {
        let view = b
            .client
            .send(Method::GET, &format!("/api/v1/pages/{page}"), None)
            .await?;
        let mut sheet = view["sheet"].clone();
        sheet["quickFacts"]["mainMap"] = json!({"value": maps});
        b.client
            .send(
                Method::PATCH,
                &format!("/api/v1/pages/{page}"),
                Some(json!({"version": view["dm"]["version"], "sheet": sheet})),
            )
            .await?;
    }
    Ok(())
}

/// Pictures for the demo, drawn in code so the repository holds no binary files.
mod pictures {
    use std::io::Cursor;

    use image::{ImageFormat, Rgb, RgbImage};

    fn png(image: &RgbImage) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image
            .write_to(&mut bytes, ImageFormat::Png)
            .expect("an in-memory PNG always encodes");
        bytes.into_inner()
    }

    /// `a` blended towards `b` by `t` (0–1).
    fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> Rgb<u8> {
        let t = t.clamp(0.0, 1.0);
        let channel = |i: usize| (f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * t).round() as u8;
        Rgb([channel(0), channel(1), channel(2)])
    }

    fn darker(color: [u8; 3]) -> [u8; 3] {
        color.map(|channel| channel / 2)
    }

    /// Whether `(x, y)` lies inside the ellipse at `(cx, cy)` with radii `rx`, `ry`, and how far
    /// from its centre (0 at the centre, 1 on the edge).
    fn ellipse(x: f32, y: f32, (cx, cy, rx, ry): (f32, f32, f32, f32)) -> Option<f32> {
        let distance = ((x - cx) / rx).powi(2) + ((y - cy) / ry).powi(2);
        (distance <= 1.0).then(|| distance.sqrt())
    }

    /// A head-and-shoulders silhouette in the given skin, coat and backdrop colours.
    pub fn portrait(skin: [u8; 3], coat: [u8; 3], backdrop: [u8; 3]) -> Vec<u8> {
        let image = RgbImage::from_fn(480, 600, |x, y| {
            let (x, y) = (x as f32, y as f32);
            if let Some(edge) = ellipse(x, y, (240.0, 250.0, 92.0, 118.0)) {
                // Lit from the upper left.
                return mix(skin, darker(skin), edge * 0.6 + (x - 150.0) / 600.0);
            }
            if (205.0..=275.0).contains(&x) && (340.0..=420.0).contains(&y) {
                return mix(skin, darker(skin), 0.45);
            }
            if let Some(edge) = ellipse(x, y, (240.0, 640.0, 215.0, 250.0)) {
                return mix(coat, darker(coat), edge * 0.7);
            }
            mix(backdrop, darker(backdrop), (x + y) / 1080.0)
        });
        png(&image)
    }

    /// A harbour at dusk under a lighthouse.
    pub fn harbor() -> Vec<u8> {
        let (sky_top, sky_low) = ([38, 52, 92], [232, 150, 92]);
        let (sea_near, sea_far) = ([18, 34, 58], [52, 78, 108]);
        let image = RgbImage::from_fn(960, 540, |x, y| {
            let (x, y) = (x as f32, y as f32);
            // The lamp, and its glow over the sky.
            let glow = ((x - 720.0).powi(2) + (y - 168.0).powi(2)).sqrt();
            if glow < 14.0 {
                return Rgb([255, 236, 170]);
            }
            // The tower, tapering towards the top.
            let half = 18.0 + (y - 180.0) * 0.08;
            if (180.0..=330.0).contains(&y) && (x - 720.0).abs() <= half {
                let stripe = (((y - 180.0) / 30.0) as u32).is_multiple_of(2);
                return if stripe {
                    Rgb([226, 222, 210])
                } else {
                    Rgb([160, 54, 48])
                };
            }
            if y < 330.0 {
                let sky = mix(sky_top, sky_low, y / 330.0);
                let warmth = (1.0 - glow / 260.0).max(0.0) * 0.5;
                return mix([sky[0], sky[1], sky[2]], [255, 220, 150], warmth);
            }
            // Terraces on the shore, then the sea with a few waves.
            if y < 360.0 && !((x / 40.0) as u32 + (y / 10.0) as u32).is_multiple_of(3) {
                return mix([96, 74, 70], [60, 46, 48], (360.0 - y) / 30.0);
            }
            let wave = ((x / 37.0 + y / 9.0).sin() * (y / 23.0).cos()).abs() > 0.97;
            let sea = mix(sea_far, sea_near, (y - 330.0) / 210.0);
            if wave {
                mix([sea[0], sea[1], sea[2]], [200, 210, 220], 0.35)
            } else {
                sea
            }
        });
        png(&image)
    }

    /// A coastline seen from above: sea, shore, lowland, hills and mountains, from a few
    /// overlapping waves (the same map every time).
    pub fn reach_map(width: u32, height: u32) -> Vec<u8> {
        let (w, h) = (width as f32, height as f32);
        // The waves along each axis, computed once per row and column (millions of pixels).
        let rows: Vec<(f32, f32, f32)> = (0..height)
            .map(|y| {
                let v = y as f32 / h;
                let coast =
                    0.42 + 0.07 * (v * 9.0).sin() + 0.035 * (v * 23.0 + 1.3).sin() + 0.015 * (v * 61.0).sin();
                (coast, (v * 13.0).cos(), (v * 89.0).sin())
            })
            .collect();
        let columns: Vec<(f32, f32)> = (0..width)
            .map(|x| {
                let u = x as f32 / w;
                ((u * 17.0).sin(), (u * 97.0).cos())
            })
            .collect();
        let image = RgbImage::from_fn(width, height, |x, y| {
            let (u, v) = (x as f32 / w, y as f32 / h);
            let (coast, row_a, row_b) = rows[y as usize];
            let (column_a, column_b) = columns[x as usize];
            let land = (u - coast) * 3.2
                + 0.18 * column_a * row_a
                + 0.07 * ((u + v) * 41.0).sin()
                + 0.03 * column_b * row_b;
            if land < 0.0 {
                return mix([20, 44, 74], [62, 112, 140], (1.0 + land * 1.6).clamp(0.0, 1.0));
            }
            if land < 0.04 {
                return Rgb([206, 192, 150]);
            }
            if land < 0.9 {
                return mix([92, 130, 78], [70, 104, 62], land);
            }
            if land < 1.5 {
                return mix([112, 120, 84], [126, 116, 96], (land - 0.9) / 0.6);
            }
            mix(
                [140, 136, 132],
                [236, 236, 240],
                ((land - 1.5) / 0.6).clamp(0.0, 1.0),
            )
        });
        png(&image)
    }

    /// Province borders as dashed lines on a transparent sheet, to lay over the Reach.
    pub fn borders(width: u32, height: u32) -> Vec<u8> {
        let (w, h) = (width as f32, height as f32);
        let image = image::RgbaImage::from_fn(width, height, |x, y| {
            let (u, v) = (x as f32 / w, y as f32 / h);
            let lines = [
                (u - (0.55 + 0.05 * (v * 7.0).sin())).abs() * w,
                (v - (0.46 + 0.04 * (u * 9.0).cos())).abs() * h,
            ];
            let dash = ((x + y) / 14) % 2 == 0;
            if dash && u > 0.45 && lines.iter().any(|distance| *distance < 2.5) {
                image::Rgba([160, 40, 60, 230])
            } else {
                image::Rgba([0, 0, 0, 0])
            }
        });
        let mut bytes = Cursor::new(Vec::new());
        image
            .write_to(&mut bytes, ImageFormat::Png)
            .expect("an in-memory PNG always encodes");
        bytes.into_inner()
    }

    /// A floor plan of the Gilded Goose: `level` 0 is the taproom, 1 upstairs, 2 the cellar.
    pub fn floor_plan(level: u32) -> Vec<u8> {
        let rooms: &[(u32, u32, u32, u32)] = match level {
            0 => &[
                (80, 80, 640, 560),
                (720, 80, 1120, 360),
                (720, 360, 1120, 720),
                (80, 560, 640, 720),
            ],
            1 => &[
                (80, 80, 420, 400),
                (420, 80, 760, 400),
                (760, 80, 1120, 400),
                (80, 400, 1120, 720),
            ],
            _ => &[(80, 80, 900, 720), (900, 520, 1120, 720)],
        };
        let floor = [[204, 198, 184], [196, 204, 210], [150, 156, 160]][level.min(2) as usize];
        let image = RgbImage::from_fn(1200, 800, |x, y| {
            let inside = rooms.iter().find(|(left, top, right, bottom)| {
                (*left..*right).contains(&x) && (*top..*bottom).contains(&y)
            });
            match inside {
                Some((left, top, right, bottom)) => {
                    let wall = x - left < 8 || right - x <= 8 || y - top < 8 || bottom - y <= 8;
                    if wall {
                        Rgb([46, 52, 62])
                    } else if (x / 40 + y / 40) % 2 == 0 {
                        Rgb(floor)
                    } else {
                        mix(floor, [120, 120, 120], 0.12)
                    }
                }
                None => Rgb([28, 32, 40]),
            }
        });
        png(&image)
    }

    /// A ruled ledger page with lines of entries.
    pub fn ledger() -> Vec<u8> {
        // A small linear congruential generator: the same "handwriting" every time.
        let mut seed: u32 = 7;
        let mut next = move || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % 100
        };
        let rows: Vec<Vec<(u32, u32)>> = (0..12)
            .map(|_| {
                let mut words = Vec::new();
                let mut x = 84;
                while x < 560 {
                    let width = 18 + next() % 50;
                    words.push((x, (x + width).min(570)));
                    x += width + 10 + next() % 10;
                }
                words
            })
            .collect();
        let image = RgbImage::from_fn(600, 400, |x, y| {
            if (68..=70).contains(&x) {
                return Rgb([196, 70, 62]);
            }
            let row = (y / 30) as usize;
            let within = y % 30;
            if within == 29 {
                return Rgb([176, 166, 146]);
            }
            if (20..=25).contains(&within)
                && rows
                    .get(row)
                    .is_some_and(|words| words.iter().any(|(from, to)| (*from..*to).contains(&x)))
            {
                return Rgb([52, 44, 60]);
            }
            mix([238, 228, 202], [214, 200, 168], (x + y) as f32 / 1000.0)
        });
        png(&image)
    }
}
