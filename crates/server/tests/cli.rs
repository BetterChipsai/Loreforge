//! The account CLI commands (SPEC §2, §3): `create-user` and `reset-password`, run against the
//! database file of a live server through a second set of connections, as a separate process would.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{Actor, ORIGIN, PASSWORD, TestApp, World, assert_error, body_json, token_from_url};
use loreforge_domain::accounts::Username;
use loreforge_server::cli::{CreateUserArgs, RoleArg};
use loreforge_server::commands::{create_account, reset_account_password};
use loreforge_server::db::Db;
use serde_json::json;

async fn cli_db(app: &TestApp) -> Db {
    Db::open(&app.state.config.database_path()).await.unwrap()
}

fn args(username: &str, role: RoleArg) -> CreateUserArgs {
    CreateUserArgs {
        username: username.to_owned(),
        display_name: None,
        role,
        password_stdin: true,
    }
}

#[tokio::test]
async fn create_user_makes_accounts_that_can_sign_in() {
    let app = TestApp::new().await;
    let db = cli_db(&app).await;

    // The first account must be a DM, or nobody could manage the instance.
    let refused = create_account(&db, &args("first-player", RoleArg::Player), PASSWORD.into())
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("--role dm"), "{refused}");

    let output = create_account(&db, &args("headless-dm", RoleArg::Dm), PASSWORD.into())
        .await
        .unwrap();
    assert!(output.contains("headless-dm"), "{output}");
    assert_eq!(
        body_json(app.get("/api/v1/auth/setup-status").await).await["needsSetup"],
        false
    );
    let dm = Actor::from_sign_in(app.login("headless-dm", PASSWORD).await, "headless-dm").await;
    assert_eq!(
        body_json(app.get_as("/api/v1/auth/me", &dm.cookie).await).await["role"],
        "dm"
    );

    create_account(&db, &args("cli-player", RoleArg::Player), PASSWORD.into())
        .await
        .unwrap();
    assert_eq!(app.login("cli-player", PASSWORD).await.status(), StatusCode::OK);

    let taken = create_account(&db, &args("CLI-Player", RoleArg::Player), PASSWORD.into())
        .await
        .unwrap_err();
    assert!(taken.to_string().contains("already taken"), "{taken}");
    let short = create_account(&db, &args("another", RoleArg::Player), "short".into())
        .await
        .unwrap_err();
    assert!(short.to_string().contains("10–256"), "{short}");
    db.close().await;
}

#[tokio::test]
async fn reset_password_prints_a_working_one_time_link() {
    let world = World::new().await;
    let db = cli_db(&world.app).await;
    let username = Username::parse("player-a").unwrap();
    let output = reset_account_password(&db, &world.app.state.config, &username, None)
        .await
        .unwrap();
    let url = output.lines().last().unwrap();
    assert!(
        url.starts_with(&format!("{ORIGIN}/reset-password#token=")),
        "{output}"
    );

    let completed = world
        .app
        .post(
            "/api/v1/auth/password-reset",
            None,
            json!({"token": token_from_url(url), "password": "a fresh passphrase"}),
        )
        .await;
    Actor::from_sign_in(completed, "player-a").await;
    assert_eq!(
        world.app.login("player-a", "a fresh passphrase").await.status(),
        StatusCode::OK
    );
    db.close().await;
}

#[tokio::test]
async fn setting_a_password_directly_ends_sessions_and_voids_links() {
    let world = World::new().await;
    let app = &world.app;
    let created = app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/password-reset", world.b.id),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    let link_token = token_from_url(body_json(created).await["url"].as_str().unwrap());

    let db = cli_db(app).await;
    let username = Username::parse("player-b").unwrap();
    let output = reset_account_password(
        &db,
        &app.state.config,
        &username,
        Some("set by the operator".into()),
    )
    .await
    .unwrap();
    assert!(output.contains("sessions have ended"), "{output}");

    assert_error(
        app.get_as("/api/v1/auth/me", &world.b.cookie).await,
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
    )
    .await;
    assert_eq!(
        app.login("player-b", PASSWORD).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.login("player-b", "set by the operator").await.status(),
        StatusCode::OK
    );
    assert_error(
        app.post(
            "/api/v1/auth/password-reset/inspect",
            None,
            json!({"token": link_token}),
        )
        .await,
        StatusCode::BAD_REQUEST,
        "reset_invalid",
    )
    .await;
    db.close().await;
}

#[tokio::test]
async fn reset_links_are_refused_for_unknown_and_deactivated_accounts() {
    let world = World::new().await;
    let app = &world.app;
    app.call(
        Method::POST,
        &format!("/api/v1/users/{}/deactivate", world.b.id),
        Some(&world.dm.cookie),
        None,
    )
    .await;
    let db = cli_db(app).await;
    let config = &app.state.config;

    let inactive = reset_account_password(&db, config, &Username::parse("player-b").unwrap(), None)
        .await
        .unwrap_err();
    assert!(inactive.to_string().contains("deactivated"), "{inactive}");
    let unknown = reset_account_password(&db, config, &Username::parse("nobody").unwrap(), None)
        .await
        .unwrap_err();
    assert!(unknown.to_string().contains("no account"), "{unknown}");
    db.close().await;
}

/// `seed-demo` (dev-tools builds, ADR-034) fills only an empty instance, through the API; its
/// secrets reach only the players they are for, and without a password it prints reset links.
#[cfg(feature = "dev-tools")]
#[tokio::test]
async fn seed_demo_fills_only_an_empty_instance() {
    use loreforge_server::seed::seed;

    let app = TestApp::new().await;
    let db = cli_db(&app).await;
    let output = seed(&db, &app.state.config, Some(PASSWORD.into())).await.unwrap();
    assert!(output.contains("2 universes"), "{output}");
    let again = seed(&db, &app.state.config, Some(PASSWORD.into()))
        .await
        .unwrap_err();
    assert!(again.to_string().contains("empty instance"), "{again}");

    let sign_in = |name: &'static str| {
        let app = &app;
        async move { Actor::from_sign_in(app.login(name, PASSWORD).await, name).await }
    };
    let (dm, mira, tobin) = (
        sign_in("gamemaster").await,
        sign_in("mira").await,
        sign_in("tobin").await,
    );
    let universes = |cookie: String| {
        let app = &app;
        async move { body_json(app.get_as("/api/v1/universes", &cookie).await).await }
    };
    assert_eq!(universes(dm.cookie.clone()).await.as_array().unwrap().len(), 2);
    let shared = universes(tobin.cookie.clone()).await;
    assert_eq!(
        shared.as_array().unwrap().len(),
        1,
        "the draft universe is the DM's"
    );
    let coast = shared[0]["id"].as_str().unwrap().to_owned();
    let tree = body_json(
        app.get_as(&format!("/api/v1/universes/{coast}/tree"), &dm.cookie)
            .await,
    )
    .await;
    let id_of = |title: &str| {
        tree.as_array()
            .unwrap()
            .iter()
            .find(|node| node["title"] == title)
            .unwrap_or_else(|| panic!("{title} is in the demo"))["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let harrow = format!("/api/v1/pages/{}", id_of("Old Harrow"));
    let text =
        |response| async move { String::from_utf8(common::body_bytes(response).await.to_vec()).unwrap() };
    let for_mira = text(app.get_as(&harrow, &mira.cookie).await).await;
    let for_tobin = text(app.get_as(&harrow, &tobin.cookie).await).await;
    assert!(for_mira.contains("owes Mira"), "Mira sees her secret");
    assert!(!for_tobin.contains("owes Mira"), "Tobin doesn't");
    assert!(!for_mira.contains("smugglers") && !for_tobin.contains("smugglers"));
    // A sheet section for two players, and a field only the DM sees.
    let sela = sign_in("sela").await;
    let for_sela = text(app.get_as(&harrow, &sela.cookie).await).await;
    assert!(for_mira.contains("pirates") && for_tobin.contains("pirates"));
    assert!(!for_sela.contains("pirates"));
    for view in [&for_mira, &for_tobin, &for_sela] {
        assert!(!view.contains("alignment"), "Harrow's alignment is the DM's");
    }
    let pale_king = format!("/api/v1/pages/{}", id_of("The Pale King"));
    assert_eq!(
        app.get_as(&pale_king, &mira.cookie).await.status(),
        StatusCode::NOT_FOUND
    );

    // Maps: the Reach (tiled) and the Goose's floor plan. Mira's rumours and the DM's notes stay
    // theirs; the Goose's cellar is the DM's.
    let maps = body_json(
        app.get_as(&format!("/api/v1/universes/{coast}/maps"), &tobin.cookie)
            .await,
    )
    .await;
    let titles: Vec<&str> = maps
        .as_array()
        .unwrap()
        .iter()
        .map(|map| map["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["The Ember Reach", "The Gilded Goose"]);
    let reach = maps[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(maps[0]["image"]["tiled"], true);
    let reach_for = |cookie: String| {
        let app = &app;
        let reach = reach.clone();
        async move { text(app.get_as(&format!("/api/v1/maps/{reach}"), &cookie).await).await }
    };
    let (reach_mira, reach_tobin) = (
        reach_for(mira.cookie.clone()).await,
        reach_for(tobin.cookie.clone()).await,
    );
    assert!(reach_mira.contains("The Grimwood") && !reach_tobin.contains("The Grimwood"));
    for view in [&reach_mira, &reach_tobin] {
        assert!(view.contains("Port Emberly") && !view.contains("Ashfall") && !view.contains("Smugglers"));
    }
    // Areas (ADR-134): the Grimwood is Mira's through her Rumours group, the temple the DM's.
    assert!(output.contains("4 areas"), "{output}");
    let areas_for = |cookie: String| {
        let app = &app;
        let reach = reach.clone();
        async move {
            let view = body_json(app.get_as(&format!("/api/v1/maps/{reach}"), &cookie).await).await;
            let mut labels: Vec<String> = view["areas"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|area| area["label"].as_str().unwrap().to_owned())
                .collect();
            labels.sort();
            labels
        }
    };
    assert_eq!(
        areas_for(dm.cookie.clone()).await,
        [
            "Port Emberly",
            "Salt marshes",
            "The Grimwood",
            "The drowned temple"
        ]
    );
    assert_eq!(
        areas_for(mira.cookie.clone()).await,
        ["Port Emberly", "Salt marshes", "The Grimwood"]
    );
    assert_eq!(
        areas_for(tobin.cookie.clone()).await,
        ["Port Emberly", "Salt marshes"]
    );
    // Each area shows its case: a linked polygon opened only by its group, a linked circle with its
    // label hidden whose chip doesn't sit under the port's pin, marshes with no link (a popover),
    // and the DM's rectangle.
    let reach_dm = body_json(app.get_as(&format!("/api/v1/maps/{reach}"), &dm.cookie).await).await;
    let find = |list: &str, field: &str, value: &str| {
        reach_dm[list]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item[field] == value)
            .unwrap_or_else(|| panic!("{value} is in the Reach's {list}"))
            .clone()
    };
    let rumours = find("groups", "name", "Rumours")["id"].clone();
    let towns = find("groups", "name", "Towns")["id"].clone();
    let grimwood_area = find("areas", "label", "The Grimwood");
    assert_eq!(grimwood_area["shape"]["kind"], "polygon");
    assert_eq!(grimwood_area["groupId"], rumours);
    assert_eq!(grimwood_area["dm"]["audience"]["kind"], "allPlayers");
    assert_eq!(grimwood_area["linkPage"]["title"], "The Grimwood");
    let port_area = find("areas", "label", "Port Emberly");
    assert_eq!(port_area["shape"]["kind"], "circle");
    assert_eq!(port_area["showLabel"], false);
    assert_eq!(port_area["groupId"], towns);
    assert_eq!(port_area["linkPage"]["title"], "Port Emberly");
    let port_pin = find("pins", "label", "Port Emberly");
    let (pin_x, pin_y) = (port_pin["x"].as_f64().unwrap(), port_pin["y"].as_f64().unwrap());
    let shape = &port_area["shape"];
    let (centre_x, centre_y, radius) = (
        shape["x"].as_f64().unwrap(),
        shape["y"].as_f64().unwrap(),
        shape["radius"].as_f64().unwrap(),
    );
    let off_pin = (centre_x - pin_x).hypot(centre_y - pin_y);
    assert!(
        (150.0..radius).contains(&off_pin),
        "the port's chip is off its pin ({off_pin} px), which the circle still covers"
    );
    let marshes = find("areas", "label", "Salt marshes");
    assert_eq!(marshes["shape"]["kind"], "polygon");
    assert!(marshes["linkPage"].is_null() && marshes["linkMap"].is_null());
    assert!(marshes["description"].is_object());
    let temple = find("areas", "label", "The drowned temple");
    assert_eq!(temple["shape"]["kind"], "rectangle");
    assert_eq!(temple["dm"]["audience"]["kind"], "dm");
    // The port's page lists its area for Tobin ("On maps").
    let port_page = body_json(
        app.get_as(&format!("/api/v1/pages/{}", id_of("Port Emberly")), &tobin.cookie)
            .await,
    )
    .await;
    let port_areas: Vec<&str> = port_page["derived"]["areas"]
        .as_array()
        .unwrap()
        .iter()
        .map(|area| area["label"].as_str().unwrap())
        .collect();
    assert_eq!(port_areas, ["Port Emberly"]);
    // The Grimwood region lists its area for Mira ("On maps").
    let grimwood = body_json(
        app.get_as(&format!("/api/v1/pages/{}", id_of("The Grimwood")), &mira.cookie)
            .await,
    )
    .await;
    assert_eq!(grimwood["derived"]["areas"][0]["label"], "The Grimwood");
    let goose = maps[1]["id"].as_str().unwrap().to_owned();
    let goose_dm = text(app.get_as(&format!("/api/v1/maps/{goose}"), &dm.cookie).await).await;
    let goose_tobin = text(app.get_as(&format!("/api/v1/maps/{goose}"), &tobin.cookie).await).await;
    assert!(goose_dm.contains("Cellar") && !goose_tobin.contains("Cellar"));

    // Without a password, every account gets a one-time reset link.
    let fresh = TestApp::new().await;
    let fresh_db = cli_db(&fresh).await;
    let output = seed(&fresh_db, &fresh.state.config, None).await.unwrap();
    assert_eq!(output.matches("/reset-password#token=").count(), 4, "{output}");
}

async fn search_hits(world: &World, cookie: &str, query: &str) -> usize {
    let response = world
        .app
        .get_as(&format!("/api/v1/search?mode=full&q={query}"), cookie)
        .await;
    body_json(response).await.as_array().unwrap().len()
}

#[tokio::test]
async fn reindex_rebuilds_search_while_the_server_runs() {
    let world = World::new().await;
    let open = world.universe("Open", common::everyone()).await;
    world
        .page(
            open,
            "Tavern",
            common::everyone(),
            common::doc(vec![common::paragraph("zqtavernzq")]),
            None,
        )
        .await;
    world.app.drain().await;
    assert_eq!(search_hits(&world, &world.b.cookie, "zqtavernzq").await, 1);

    // Every index emptied behind the server's back, as a broken disk or a bug might leave it.
    let mut conn = world.app.db.writer.acquire().await.unwrap();
    let slots: Vec<i64> = sqlx::query_scalar("SELECT slot FROM search_slots")
        .fetch_all(&mut *conn)
        .await
        .unwrap();
    for slot in slots {
        sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM search_{slot}")))
            .execute(&mut *conn)
            .await
            .unwrap();
    }
    drop(conn);
    assert_eq!(search_hits(&world, &world.b.cookie, "zqtavernzq").await, 0);

    loreforge_server::commands::reindex((*world.app.state.config).clone())
        .await
        .unwrap();
    assert_eq!(search_hits(&world, &world.b.cookie, "zqtavernzq").await, 1);
    assert_eq!(search_hits(&world, &world.dm.cookie, "zqtavernzq").await, 1);
}

#[tokio::test]
async fn a_player_created_from_the_cli_is_indexed_by_the_running_server() {
    let world = World::new().await;
    let open = world.universe("Open", common::everyone()).await;
    world
        .page(
            open,
            "Tavern",
            common::everyone(),
            common::doc(vec![common::paragraph("zqtavernzq")]),
            None,
        )
        .await;
    let db = cli_db(&world.app).await;
    create_account(&db, &args("cli-player", RoleArg::Player), PASSWORD.into())
        .await
        .unwrap();
    db.close().await;
    let player = Actor::from_sign_in(world.app.login("cli-player", PASSWORD).await, "cli-player").await;
    // The CLI queued every page; the server's job notices on its own within a few seconds.
    let mut found = 0;
    for _ in 0..50 {
        found = search_hits(&world, &player.cookie, "zqtavernzq").await;
        if found > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert_eq!(found, 1);
}
