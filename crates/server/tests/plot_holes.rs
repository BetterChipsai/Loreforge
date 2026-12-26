//! The Plothole finder (ADR-162) end to end against a scripted model: who may use it, which pages a
//! check reads and with which neighbours, what the model reads (a DM's view of one universe, never
//! another universe or the trash), how answers are stored and shown, one check at a time, stopping,
//! dismissing, and the ways a check ends early.

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::{World, assert_error, body_json, dm_only, doc, everyone, mention, only, paragraph, secret};
use loreforge_domain::plot_holes::{REPORT_TOOL, SYSTEM_PROMPT};
use loreforge_server::chat::Active;
use loreforge_server::chat::fake::{Beat, ScriptedModel};
use loreforge_server::chat::provider::{ModelError, ModelMessage, ModelRequest, Rejection};
use serde_json::{Value, json};
use tokio::sync::Notify;
use uuid::Uuid;

/// The user message of a request.
fn prompt(request: &ModelRequest) -> String {
    request
        .messages
        .iter()
        .find_map(|message| match message {
            ModelMessage::User(text) => Some(text.clone()),
            _ => None,
        })
        .unwrap()
}

/// Whether the request is about the page titled `title`.
fn focus_is(request: &ModelRequest, title: &str) -> bool {
    prompt(request).starts_with(&format!("The focus page:\n<<<\n# {title}\n"))
}

fn report(plot_holes: Value) -> Beat {
    Beat::call(REPORT_TOOL, json!({ "plotHoles": plot_holes }))
}

struct Coast {
    world: World,
    universe: Uuid,
    temple: Uuid,
    mira: Uuid,
    session: Uuid,
}

/// A universe of three pages, changed in this order: the temple, Mira (who mentions the temple and
/// a page in the trash) and a session log (which mentions Mira and holds a secret for player A and
/// one for DMs). Another universe and a trashed page hold text no check of this one may read.
async fn coast() -> Coast {
    let world = World::new().await;
    let clock = &world.app.state.clock;
    clock.set(loreforge_server::clock::now_ms());
    let universe = world.universe("Coast", everyone()).await;
    let other = world.universe("Other", dm_only()).await;
    world
        .page(
            other,
            "Elsewhere",
            dm_only(),
            doc(vec![paragraph("zqotherzq")]),
            None,
        )
        .await;
    let old = world
        .page(
            universe,
            "Old",
            dm_only(),
            doc(vec![paragraph("zqtrashzq")]),
            None,
        )
        .await;
    clock.advance(1_000);
    let temple = world
        .page(
            universe,
            "The Temple",
            everyone(),
            doc(vec![paragraph(
                "zqtemplezq Mira was 12 when it sank, 40 years ago.",
            )]),
            None,
        )
        .await;
    clock.advance(1_000);
    let mira = world
        .page(
            universe,
            "Mira",
            everyone(),
            doc(vec![
                paragraph("zqmirazq Mira is 30."),
                mention(temple, "The Temple"),
                mention(old, "Old"),
            ]),
            None,
        )
        .await;
    clock.advance(1_000);
    let session = world
        .page(
            universe,
            "Session 4",
            everyone(),
            doc(vec![
                paragraph("zqsessionzq The party met Mira."),
                mention(mira, "Mira"),
                secret(only(&[world.a.id]), "zqsecretazq A saw the drowned bell."),
                secret(dm_only(), "zqdmsecretzq The bell is cursed."),
            ]),
            None,
        )
        .await;
    let response = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/pages/{old}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    // The trashed page was the newest change: move on so later edits are newer still.
    clock.advance(1_000);
    Coast {
        world,
        universe,
        temple,
        mira,
        session,
    }
}

impl Coast {
    fn use_model(&self, model: &Arc<ScriptedModel>) {
        self.world.app.state.chat.use_provider(model.clone());
    }

    async fn start(&self, scope: &str) -> axum::http::Response<axum::body::Body> {
        self.world
            .app
            .call(
                Method::POST,
                "/api/v1/plot-holes/checks",
                Some(&self.world.dm.cookie),
                Some(json!({"universeId": self.universe, "scope": scope})),
            )
            .await
    }

    /// Starts a check and returns its id.
    async fn started(&self, scope: &str) -> Uuid {
        let response = self.start(scope).await;
        let status = response.status();
        let body = body_json(response).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["check"]["status"], "running");
        body["check"]["id"].as_str().unwrap().parse().unwrap()
    }

    async fn check(&self, id: Uuid) -> Value {
        let response = self
            .world
            .app
            .get_as(&format!("/api/v1/plot-holes/checks/{id}"), &self.world.dm.cookie)
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        body_json(response).await
    }

    /// Waits until the check ends, and returns it.
    async fn settled(&self, id: Uuid) -> Value {
        for _ in 0..500 {
            let check = self.check(id).await;
            if check["check"]["status"] != "running" {
                return check;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the check did not end");
    }

    async fn stop(&self, id: Uuid) -> Value {
        let response = self
            .world
            .app
            .call(
                Method::POST,
                &format!("/api/v1/plot-holes/checks/{id}/stop"),
                Some(&self.world.dm.cookie),
                None,
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        body_json(response).await
    }

    async fn overview(&self) -> Value {
        let response = self
            .world
            .app
            .get_as("/api/v1/plot-holes", &self.world.dm.cookie)
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        body_json(response).await
    }

    /// The age clash, as the model reports it about Mira and the temple.
    fn age_clash(&self) -> Value {
        json!([{
            "kind": "contradiction",
            "title": "Mira's age",
            "explanation": format!(
                "[[Mira|page:{}]] is 30, but [[The Temple|page:{}]] makes her 52.",
                self.mira, self.temple
            ),
            "pageIds": [self.mira.to_string(), self.temple.to_string()],
        }])
    }

    /// A model that reports the age clash from both sides and nothing about the session.
    fn finder(&self) -> Arc<ScriptedModel> {
        let clash = self.age_clash();
        Arc::new(ScriptedModel::new(move |request, _| {
            if focus_is(request, "Mira") || focus_is(request, "The Temple") {
                vec![report(clash.clone())]
            } else {
                vec![report(json!([]))]
            }
        }))
    }
}

#[tokio::test]
async fn only_a_dm_in_their_own_view_uses_the_finder() {
    let t = coast().await;
    let world = &t.world;
    for player in [&world.a, &world.b] {
        let response = world.app.get_as("/api/v1/plot-holes", &player.cookie).await;
        assert_error(response, StatusCode::FORBIDDEN, "forbidden").await;
        let response = world
            .app
            .call(
                Method::POST,
                "/api/v1/plot-holes/checks",
                Some(&player.cookie),
                Some(json!({"universeId": t.universe})),
            )
            .await;
        assert_error(response, StatusCode::FORBIDDEN, "forbidden").await;
    }
    let response = world
        .app
        .call_viewing_as(
            Method::GET,
            "/api/v1/plot-holes",
            Some(&world.dm.cookie),
            &world.a.id.to_string(),
            None,
        )
        .await;
    assert_error(response, StatusCode::FORBIDDEN, "forbidden").await;
}

#[tokio::test]
async fn without_the_assistant_no_check_starts() {
    let t = coast().await;
    let overview = t.overview().await;
    assert_eq!(overview["available"], false);
    assert_eq!(overview["running"], Value::Null);
    assert_eq!(overview["checks"], json!([]));
    assert_error(
        t.start("all").await,
        StatusCode::SERVICE_UNAVAILABLE,
        "plot_holes_unavailable",
    )
    .await;
}

#[tokio::test]
async fn a_check_reads_each_page_with_its_neighbours_as_the_dm_sees_them() {
    let t = coast().await;
    let model = t.finder();
    t.use_model(&model);
    assert_eq!(t.overview().await["available"], true);
    let id = t.started("all").await;
    let check = t.settled(id).await;
    assert_eq!(check["check"]["status"], "done", "{check}");
    assert_eq!(check["check"]["reason"], Value::Null);
    assert_eq!(check["check"]["pagesTotal"], 3);
    assert_eq!(check["check"]["pagesDone"], 3);
    assert_eq!(check["check"]["pagesFailed"], 0);
    assert_eq!(check["check"]["pagesLeftOut"], 0);
    assert_eq!(check["check"]["universe"]["name"], "Coast");
    assert_eq!(check["check"]["startedBy"], "DM gamemaster");

    // Every page of the universe once, the newest change first; never the trash or the other
    // universe.
    let requests = model.requests();
    assert_eq!(requests.len(), 3);
    assert!(focus_is(&requests[0], "Session 4"));
    assert!(focus_is(&requests[1], "Mira"));
    assert!(focus_is(&requests[2], "The Temple"));
    for request in &requests {
        assert_eq!(request.system, SYSTEM_PROMPT);
        assert_eq!(request.tools.len(), 1);
        assert_eq!(request.tools[0].name, REPORT_TOOL);
        let text = prompt(request);
        assert!(!text.contains("zqotherzq"), "another universe was read");
        assert!(!text.contains("zqtrashzq"), "a page in the trash was read");
        assert!(text.ends_with(
            "Write every title and explanation in English. Answer by calling the tool report_plot_holes."
        ));
    }
    // Mira is read with the page she mentions and the page that mentions her, secrets and who
    // they are for included (a DM's view).
    let mira = prompt(&requests[1]);
    assert!(mira.contains("zqmirazq"));
    assert!(mira.contains("zqtemplezq"));
    assert!(mira.contains("zqsessionzq"));
    assert!(mira.contains("zqsecretazq"));
    assert!(mira.contains("zqdmsecretzq"));
    assert!(mira.contains("Player A"));
    // The temple is read with Mira, who mentions it; the session log with Mira.
    assert!(prompt(&requests[2]).contains("zqmirazq"));
    assert!(prompt(&requests[0]).contains("zqmirazq"));

    // The clash came twice, once from each side, and is stored once, with links.
    let holes = check["plotHoles"].as_array().unwrap();
    assert_eq!(holes.len(), 1, "{check}");
    let hole = &holes[0];
    assert_eq!(hole["kind"], "contradiction");
    assert_eq!(hole["title"], "Mira's age");
    assert_eq!(hole["dismissed"], false);
    assert_eq!(
        hole["pages"],
        json!([
            {"title": "Mira", "link": {"kind": "page", "id": t.mira}},
            {"title": "The Temple", "link": {"kind": "page", "id": t.temple}},
        ])
    );
    assert_eq!(
        hole["parts"],
        json!([
            {"type": "link", "text": "Mira", "link": {"kind": "page", "id": t.mira}},
            {"type": "text", "text": " is 30, but "},
            {"type": "link", "text": "The Temple", "link": {"kind": "page", "id": t.temple}},
            {"type": "text", "text": " makes her 52."},
        ])
    );
    assert_eq!(check["check"]["found"], 1);
    assert_eq!(check["check"]["open"], 1);

    let overview = t.overview().await;
    assert_eq!(overview["running"], Value::Null);
    assert_eq!(overview["checks"][0]["id"], id.to_string());
    assert_eq!(overview["checks"][0]["found"], 1);
}

#[tokio::test]
async fn a_later_check_reads_only_what_changed_since_the_last_finished_one() {
    let t = coast().await;
    let model = t.finder();
    t.use_model(&model);
    // The first check of a universe reads everything, whatever the scope.
    let first = t.started("changed").await;
    let first = t.settled(first).await;
    assert_eq!(first["check"]["pagesTotal"], 3);
    assert_eq!(first["check"]["since"], Value::Null);

    assert_error(
        t.start("changed").await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "plot_holes_nothing_to_check",
    )
    .await;

    t.world.app.state.clock.advance(1_000);
    let response = t
        .world
        .update_page(
            t.session,
            json!({"body": doc(vec![paragraph("zqchangedzq"), mention(t.mira, "Mira")])}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let second = t.started("changed").await;
    let second = t.settled(second).await;
    assert_eq!(second["check"]["status"], "done");
    assert_eq!(second["check"]["pagesTotal"], 1);
    assert_eq!(second["check"]["since"], first["check"]["startedAt"]);
    let last = model.requests().pop().unwrap();
    assert!(focus_is(&last, "Session 4"));
    assert!(prompt(&last).contains("zqchangedzq"));

    // "Every page" reads them all again.
    let third = t.started("all").await;
    assert_eq!(t.settled(third).await["check"]["pagesTotal"], 3);
}

#[tokio::test]
async fn one_check_runs_at_a_time_and_stopping_keeps_what_was_found() {
    let t = coast().await;
    let hold = Arc::new(Notify::new());
    let clash = t.age_clash();
    let held = hold.clone();
    let model = Arc::new(ScriptedModel::new(move |request, _| {
        if focus_is(request, "Session 4") {
            vec![report(clash.clone())]
        } else {
            vec![Beat::Wait(held.clone()), report(json!([]))]
        }
    }));
    t.use_model(&model);
    let id = t.started("all").await;
    // Wait for the second page's call, which holds.
    for _ in 0..500 {
        if model.requests().len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(model.requests().len(), 2);
    assert_eq!(t.overview().await["running"], id.to_string());
    let running = t.check(id).await;
    assert_eq!(running["check"]["status"], "running");
    assert_eq!(running["check"]["pagesDone"], 1);
    assert_eq!(running["plotHoles"].as_array().unwrap().len(), 1);

    assert_error(t.start("all").await, StatusCode::CONFLICT, "plot_holes_running").await;
    let response = t
        .world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/plot-holes/checks/{id}"),
            Some(&t.world.dm.cookie),
            None,
        )
        .await;
    assert_error(response, StatusCode::CONFLICT, "plot_holes_running").await;

    t.stop(id).await;
    let stopped = t.settled(id).await;
    assert_eq!(stopped["check"]["status"], "stopped");
    assert_eq!(stopped["check"]["pagesDone"], 1);
    assert_eq!(stopped["plotHoles"].as_array().unwrap().len(), 1);
    assert!(stopped["check"]["finishedAt"].is_i64());
    // The held call was dropped, not answered.
    assert_eq!(model.dropped(), 1);
    // Stopping again changes nothing.
    assert_eq!(t.stop(id).await["check"]["status"], "stopped");

    // A stopped check doesn't count as finished: the next "changed" check reads everything.
    hold.notify_waiters();
    let model = t.finder();
    t.use_model(&model);
    let next = t.started("changed").await;
    assert_eq!(t.settled(next).await["check"]["pagesTotal"], 3);

    let response = t
        .world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/plot-holes/checks/{id}"),
            Some(&t.world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let response = t
        .world
        .app
        .get_as(&format!("/api/v1/plot-holes/checks/{id}"), &t.world.dm.cookie)
        .await;
    assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
}

#[tokio::test]
async fn a_dismissed_plot_hole_is_not_reported_again() {
    let t = coast().await;
    t.use_model(&t.finder());
    let first = t.started("all").await;
    let first = t.settled(first).await;
    let hole = first["plotHoles"][0]["id"].as_str().unwrap().to_owned();
    let uri = format!("/api/v1/plot-holes/findings/{hole}");
    let response = t
        .world
        .app
        .call(
            Method::PUT,
            &uri,
            Some(&t.world.dm.cookie),
            Some(json!({"dismissed": true})),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let dismissed = body_json(response).await;
    assert_eq!(dismissed["dismissed"], true);
    assert_eq!(dismissed["title"], "Mira's age");
    let id: Uuid = first["check"]["id"].as_str().unwrap().parse().unwrap();
    let again = t.check(id).await;
    assert_eq!(again["check"]["found"], 1);
    assert_eq!(again["check"]["open"], 0);
    assert_eq!(again["plotHoles"][0]["dismissed"], true);

    let second = t.started("all").await;
    let second = t.settled(second).await;
    assert_eq!(second["check"]["status"], "done");
    assert_eq!(second["plotHoles"], json!([]));

    // Brought back, it is open again.
    let response = t
        .world
        .app
        .call(
            Method::PUT,
            &uri,
            Some(&t.world.dm.cookie),
            Some(json!({"dismissed": false})),
        )
        .await;
    assert_eq!(body_json(response).await["dismissed"], false);
    let response = t
        .world
        .app
        .call(
            Method::PUT,
            &format!("/api/v1/plot-holes/findings/{}", Uuid::now_v7()),
            Some(&t.world.dm.cookie),
            Some(json!({"dismissed": true})),
        )
        .await;
    assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
}

#[tokio::test]
async fn a_page_in_the_trash_is_named_without_a_link() {
    let t = coast().await;
    t.use_model(&t.finder());
    let id = t.started("all").await;
    t.settled(id).await;
    let response = t
        .world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/pages/{}", t.temple),
            Some(&t.world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let check = t.check(id).await;
    let hole = &check["plotHoles"][0];
    assert_eq!(hole["pages"][1], json!({"title": "The Temple", "link": null}));
    assert_eq!(
        hole["parts"],
        json!([
            {"type": "link", "text": "Mira", "link": {"kind": "page", "id": t.mira}},
            {"type": "text", "text": " is 30, but The Temple makes her 52."},
        ])
    );
    assert!(!check.to_string().contains(&t.temple.to_string()), "{check}");
}

#[tokio::test]
async fn answers_the_model_garbles_count_as_failed_pages() {
    let t = coast().await;
    let model = Arc::new(ScriptedModel::new(|request, _| {
        if focus_is(request, "Session 4") {
            // A text answer that holds the list is read.
            vec![Beat::text(
                "Found: {\"plotHoles\": [{\"kind\": \"loose end\", \"title\": \"The bell\", \"explanation\": \"Never rung.\"}]}",
            )]
        } else if focus_is(request, "Mira") {
            vec![Beat::text("I found no plot holes.")]
        } else {
            vec![Beat::Fail(ModelError::Upstream)]
        }
    }));
    t.use_model(&model);
    let id = t.started("all").await;
    let check = t.settled(id).await;
    assert_eq!(check["check"]["status"], "done");
    assert_eq!(check["check"]["pagesDone"], 3);
    assert_eq!(check["check"]["pagesFailed"], 2);
    let holes = check["plotHoles"].as_array().unwrap();
    assert_eq!(holes.len(), 1);
    assert_eq!(holes[0]["kind"], "looseEnd");
    // A plot hole that names no page names the page it came from.
    assert_eq!(holes[0]["pages"][0]["title"], "Session 4");
}

#[tokio::test]
async fn failing_three_pages_in_a_row_ends_the_check() {
    let t = coast().await;
    t.use_model(&Arc::new(ScriptedModel::new(|_, _| {
        vec![Beat::Fail(ModelError::Unreachable)]
    })));
    let id = t.started("all").await;
    let check = t.settled(id).await;
    assert_eq!(check["check"]["status"], "failed");
    assert_eq!(check["check"]["reason"], "modelFailed");
    assert_eq!(check["check"]["pagesFailed"], 3);
}

#[tokio::test]
async fn the_cloud_limit_ends_the_check() {
    let t = coast().await;
    t.use_model(&Arc::new(ScriptedModel::new(|_, _| {
        vec![Beat::Fail(ModelError::Rejected(Rejection::Budget))]
    })));
    let id = t.started("all").await;
    let check = t.settled(id).await;
    assert_eq!(check["check"]["status"], "failed");
    assert_eq!(check["check"]["reason"], "cloudLimit");
    assert_eq!(check["check"]["pagesDone"], 0);
}

#[tokio::test]
async fn switching_the_assistant_off_ends_the_check() {
    let t = coast().await;
    let hold = Arc::new(Notify::new());
    let held = hold.clone();
    let model = Arc::new(ScriptedModel::new(move |_, _| {
        vec![Beat::Wait(held.clone()), report(json!([]))]
    }));
    t.use_model(&model);
    let id = t.started("all").await;
    for _ in 0..500 {
        if model.requests().len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let chat = &t.world.app.state.chat;
    chat.install(Active::none(chat.limits()));
    hold.notify_waiters();
    let check = t.settled(id).await;
    assert_eq!(check["check"]["status"], "failed");
    assert_eq!(check["check"]["reason"], "assistantOff");
    assert_eq!(check["check"]["pagesDone"], 1);
    assert_eq!(model.requests().len(), 1);
}

#[tokio::test]
async fn a_check_a_stopped_server_left_reads_as_interrupted() {
    let t = coast().await;
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO plot_hole_checks (id, universe_id, scope, status, pages_total, started_at)
         VALUES (?, ?, 'all', 'running', 3, 1)",
    )
    .bind(id)
    .bind(t.universe)
    .execute(&t.world.app.db.writer)
    .await
    .unwrap();
    let check = t.check(id).await;
    assert_eq!(check["check"]["status"], "interrupted");
    assert_eq!(check["check"]["startedBy"], Value::Null);
    assert_eq!(t.overview().await["running"], Value::Null);
    // It can be deleted, and a new check closes it for good.
    t.use_model(&t.finder());
    let next = t.started("all").await;
    t.settled(next).await;
    let status: String = sqlx::query_scalar("SELECT status FROM plot_hole_checks WHERE id = ?")
        .bind(id)
        .fetch_one(&t.world.app.db.reader)
        .await
        .unwrap();
    assert_eq!(status, "interrupted");
}

#[tokio::test]
async fn an_unknown_universe_or_an_empty_one_has_nothing_to_check() {
    let t = coast().await;
    t.use_model(&t.finder());
    let response = t
        .world
        .app
        .call(
            Method::POST,
            "/api/v1/plot-holes/checks",
            Some(&t.world.dm.cookie),
            Some(json!({"universeId": Uuid::now_v7()})),
        )
        .await;
    assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
    let empty = t.world.universe("Empty", dm_only()).await;
    let response = t
        .world
        .app
        .call(
            Method::POST,
            "/api/v1/plot-holes/checks",
            Some(&t.world.dm.cookie),
            Some(json!({"universeId": empty, "scope": "all"})),
        )
        .await;
    assert_error(
        response,
        StatusCode::UNPROCESSABLE_ENTITY,
        "plot_holes_nothing_to_check",
    )
    .await;
    // Nothing was left holding the slot.
    assert_eq!(t.overview().await["running"], Value::Null);
    let id = t.started("all").await;
    assert_eq!(t.settled(id).await["check"]["status"], "done");
}
