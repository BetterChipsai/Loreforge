//! The one-click install of Sourcebooks (ADR-153) and the cases that need both modules (ADR-155),
//! against a fake module manager (`common::manager_fake`). The Assistant-only cases are in
//! `assistant_install.rs`, which runs in every build.

#![cfg(feature = "rag")]
// The fake manager is an axum app of its own, outside the INV-2 plumbing the bans guard.
#![allow(clippy::unwrap_used, clippy::disallowed_methods, clippy::disallowed_types)]

mod common;

use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::manager_fake::{
    ASSISTANT, MANAGER_TOKEN, MODULE, RAG_TOKEN, assistant_status, eventually, job, ollama, probes, setup,
    setup_with, status,
};
use common::{TestApp, assert_error, body_json};
use serde_json::json;

/// The service's token the server made in its data directory.
fn made_token(app: &TestApp) -> String {
    std::fs::read_to_string(app.state.config.data_dir.join("sourcebooks.token"))
        .unwrap()
        .trim()
        .to_owned()
}

// ---- install and uninstall ----------------------------------------------------------------------

/// The model every install names until a DM picks another (ADR-161), and its listed size, sent
/// while the model server doesn't have it.
const INKLING: &str = "inkling-2-mini:26b-a5b";
const INKLING_BYTES: u64 = 19 << 30;

#[tokio::test]
async fn a_dm_installs_and_uninstalls_sourcebooks_with_one_click() {
    let rag = setup(false).await;
    assert_eq!(
        rag.module().await,
        json!({
            "enabled": false,
            "configured": false,
            "installer": {
                "reachable": true,
                "state": "notInstalled",
                "library": {"present": false, "hostFolder": false},
                "models": {"present": false, "hostFolder": false},
            },
        })
    );
    let check = rag
        .app
        .get_as(&format!("{MODULE}/install-check"), &rag.dm.cookie)
        .await;
    assert_eq!(check.status(), StatusCode::OK);
    assert_eq!(
        body_json(check).await,
        json!({
            "dockerVersion": "27.3.1",
            "gpu": true,
            "freeBytes": 120_000_000_000_u64,
            "neededBytes": 40_000_000_000_u64,
            "enoughSpace": true,
            "existing": {"containers": false, "image": true, "library": true, "models": false},
        })
    );
    // Not installed, it can't be switched on.
    let on = rag
        .app
        .call(
            Method::PUT,
            MODULE,
            Some(&rag.dm.cookie),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_error(on, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
    assert_eq!(rag.row().await, None);

    // Install: the manager gets the service's token, which the server made and kept.
    let started = rag.install().await;
    assert_eq!(started.status(), StatusCode::OK);
    let started = body_json(started).await;
    assert_eq!(started["enabled"], false);
    assert_eq!(started["installer"]["state"], "installing");
    assert_eq!(started["installer"]["job"]["action"], "install");
    assert_eq!(started["installer"]["job"]["state"], "running");
    assert_eq!(started["installer"]["job"]["steps"][5]["name"], "languageModel");
    let installs = rag.fake.calls_to(Method::POST, "/install");
    assert_eq!(installs.len(), 1);
    let token = made_token(&rag.app);
    assert_eq!(token.len(), 64);
    // With the model the Assistant uses, which Sourcebooks shares (ADR-161).
    assert_eq!(
        installs[0].body,
        Some(json!({"token": token, "model": INKLING, "modelBytes": INKLING_BYTES}))
    );
    assert_eq!(installs[0].bearer.as_deref(), Some(MANAGER_TOKEN));
    assert_eq!(rag.row().await.as_deref(), Some("installing"));

    // While it runs: off, and nothing else starts.
    let module = rag.module().await;
    assert_eq!(module["enabled"], false);
    assert_eq!(module["installer"]["job"]["state"], "running");
    assert_error(rag.install().await, StatusCode::CONFLICT, "busy").await;
    let switch = rag
        .app
        .call(
            Method::PUT,
            MODULE,
            Some(&rag.dm.cookie),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_error(switch, StatusCode::CONFLICT, "busy").await;
    assert_error(
        rag.uninstall(json!({"deleteLibrary": false, "deleteModels": false}))
            .await,
        StatusCode::CONFLICT,
        "busy",
    )
    .await;
    assert_eq!(rag.fake.calls_to(Method::POST, "/install").len(), 1);
    assert!(rag.fake.calls_to(Method::POST, "/uninstall").is_empty());
    assert_eq!(rag.row().await.as_deref(), Some("installing"));

    // Done: on.
    rag.fake.finish("installed", None);
    let module = rag.module().await;
    assert_eq!(module["enabled"], true);
    assert_eq!(module["installer"]["state"], "installed");
    assert_eq!(module["installer"]["job"]["state"], "succeeded");
    assert_eq!(rag.row().await.as_deref(), Some("installed"));
    // The DM can switch it off and on again while it stays installed.
    let off = rag
        .app
        .call(
            Method::PUT,
            MODULE,
            Some(&rag.dm.cookie),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_eq!(body_json(off).await["enabled"], false);
    let on = rag
        .app
        .call(
            Method::PUT,
            MODULE,
            Some(&rag.dm.cookie),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_eq!(body_json(on).await["enabled"], true);

    // Uninstall, keeping the models: off at once, and not installed once it has ended.
    let removing = rag
        .uninstall(json!({"deleteLibrary": true, "deleteModels": false}))
        .await;
    assert_eq!(removing.status(), StatusCode::OK);
    let removing = body_json(removing).await;
    assert_eq!(removing["enabled"], false);
    assert_eq!(removing["installer"]["state"], "uninstalling");
    let uninstalls = rag.fake.calls_to(Method::POST, "/uninstall");
    assert_eq!(
        uninstalls[0].body,
        Some(json!({"deleteLibrary": true, "deleteModels": false}))
    );
    assert_eq!(rag.row().await.as_deref(), Some("uninstalling"));
    rag.fake.finish("not_installed", None);
    let module = rag.module().await;
    assert_eq!(module["enabled"], false);
    assert_eq!(module["installer"]["state"], "notInstalled");
    assert_eq!(rag.row().await.as_deref(), Some("not_installed"));

    // An install again hands over the same token.
    rag.install().await;
    let installs = rag.fake.calls_to(Method::POST, "/install");
    assert_eq!(installs[1].body.as_ref().unwrap()["token"], token.as_str());
}

#[tokio::test]
async fn a_failed_install_leaves_the_module_off_and_says_why() {
    let rag = setup(false).await;
    assert_eq!(rag.install().await.status(), StatusCode::OK);
    rag.fake.finish(
        "failed",
        Some(json!({"code": "insufficient_disk", "step": "check", "detail": ["needs about 50 GiB, 12 GiB free"]})),
    );
    let module = rag.module().await;
    assert_eq!(module["enabled"], false);
    assert_eq!(module["installer"]["state"], "failed");
    assert_eq!(
        module["installer"]["job"]["error"],
        json!({"code": "insufficientDisk", "step": "check", "detail": ["needs about 50 GiB, 12 GiB free"]})
    );
    assert_eq!(rag.row().await.as_deref(), Some("failed"));
    // It can't be switched on, but installed again.
    let on = rag
        .app
        .call(
            Method::PUT,
            MODULE,
            Some(&rag.dm.cookie),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_error(on, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
    assert_eq!(rag.install().await.status(), StatusCode::OK);
    assert_eq!(rag.row().await.as_deref(), Some("installing"));
}

#[tokio::test]
async fn the_follower_settles_the_row_without_anyone_looking() {
    let rag = setup(false).await;
    rag.app
        .state
        .installer()
        .unwrap()
        .set_follow_interval(Duration::from_millis(20));
    assert_eq!(rag.install().await.status(), StatusCode::OK);
    rag.fake.finish("installed", None);
    let row = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if rag.row().await.as_deref() == Some("installed") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(row.is_ok(), "the row stayed {:?}", rag.row().await);
}

#[tokio::test]
async fn a_job_the_manager_forgot_is_settled_by_what_docker_shows() {
    // The server stopped during an install, and the manager was restarted after it finished.
    let rag = setup(false).await;
    rag.set_row("installing").await;
    rag.fake.set(status("installed", true, None));
    assert_eq!(rag.module().await["enabled"], true);
    assert_eq!(rag.row().await.as_deref(), Some("installed"));

    rag.set_row("uninstalling").await;
    rag.fake.set(status("failed", true, None));
    assert_eq!(rag.module().await["enabled"], false);
    assert_eq!(rag.row().await.as_deref(), Some("failed"));
}

#[tokio::test]
async fn a_hand_made_setup_hands_over_its_own_token() {
    let rag = setup(true).await;
    // No row: set up by hand, so on, and the manager shows the install it adopted.
    rag.fake.set(status("installed", true, None));
    let module = rag.module().await;
    assert_eq!(module["enabled"], true);
    assert_eq!(module["configured"], true);
    assert_eq!(module["installer"]["state"], "installed");

    rag.fake.set(status("not_installed", true, None));
    assert_eq!(rag.install().await.status(), StatusCode::OK);
    let installs = rag.fake.calls_to(Method::POST, "/install");
    assert_eq!(
        installs[0].body,
        Some(json!({"token": RAG_TOKEN, "model": INKLING, "modelBytes": INKLING_BYTES}))
    );
    assert!(!rag.app.state.config.data_dir.join("sourcebooks.token").exists());
    // Set up by hand, it can be switched on whatever the manager shows, once the install ended.
    rag.fake
        .finish("failed", Some(json!({"code": "start_failed", "step": "start"})));
    assert_eq!(rag.module().await["enabled"], false);
    let on = rag
        .app
        .call(
            Method::PUT,
            MODULE,
            Some(&rag.dm.cookie),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_eq!(body_json(on).await["enabled"], true);
}

// ---- failures -----------------------------------------------------------------------------------

#[tokio::test]
async fn a_busy_manager_is_busy_and_changes_nothing() {
    let rag = setup(false).await;
    *rag.fake.busy.lock().unwrap() = true;
    assert_error(rag.install().await, StatusCode::CONFLICT, "busy").await;
    assert_error(
        rag.uninstall(json!({"deleteLibrary": false, "deleteModels": false}))
            .await,
        StatusCode::CONFLICT,
        "busy",
    )
    .await;
    assert_eq!(rag.row().await, None);
}

#[tokio::test]
async fn a_manager_that_is_gone_or_refuses_its_token_is_unavailable() {
    let rag = setup(false).await;
    // Its token file holds another token.
    std::fs::write(rag.token_file(), "0".repeat(64)).unwrap();
    assert_eq!(rag.module().await["installer"], json!({"reachable": false}));
    assert_error(
        rag.install().await,
        StatusCode::SERVICE_UNAVAILABLE,
        "unavailable",
    )
    .await;
    assert_eq!(rag.row().await, None);

    // No token file: the manager never started.
    std::fs::remove_file(rag.token_file()).unwrap();
    rag.fake.calls.lock().unwrap().clear();
    assert_eq!(rag.module().await["installer"], json!({"reachable": false}));
    let check = rag
        .app
        .get_as(&format!("{MODULE}/install-check"), &rag.dm.cookie)
        .await;
    assert_error(check, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
    assert_error(
        rag.install().await,
        StatusCode::SERVICE_UNAVAILABLE,
        "unavailable",
    )
    .await;
    assert!(rag.fake.calls().is_empty(), "{:?}", rag.fake.calls());
    assert_eq!(rag.row().await, None);
}

#[tokio::test]
async fn without_a_module_manager_there_is_nothing_to_install() {
    let app = TestApp::new().await;
    let dm = app.setup_dm("gamemaster").await;
    let module = body_json(app.get_as(MODULE, &dm.cookie).await).await;
    assert_eq!(module, json!({"enabled": false, "configured": false}));
    for response in [
        app.get_as(&format!("{MODULE}/install-check"), &dm.cookie).await,
        app.call(Method::POST, &format!("{MODULE}/install"), Some(&dm.cookie), None)
            .await,
        app.post(
            &format!("{MODULE}/uninstall"),
            Some(&dm.cookie),
            json!({"deleteLibrary": false, "deleteModels": false}),
        )
        .await,
    ] {
        assert_error(response, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
    }
}

// ---- access -------------------------------------------------------------------------------------

#[tokio::test]
async fn only_a_dm_s_own_session_installs_or_uninstalls() {
    let rag = setup(false).await;
    let uninstall = json!({"deleteLibrary": true, "deleteModels": true});
    for cookie in [None, Some(rag.player.cookie.as_str())] {
        let (status, code) = if cookie.is_some() {
            (StatusCode::FORBIDDEN, "forbidden")
        } else {
            (StatusCode::UNAUTHORIZED, "unauthenticated")
        };
        let check = rag
            .app
            .call(Method::GET, &format!("{MODULE}/install-check"), cookie, None)
            .await;
        assert_error(check, status, code).await;
        let install = rag
            .app
            .call(Method::POST, &format!("{MODULE}/install"), cookie, None)
            .await;
        assert_error(install, status, code).await;
        let remove = rag
            .app
            .call(
                Method::POST,
                &format!("{MODULE}/uninstall"),
                cookie,
                Some(uninstall.clone()),
            )
            .await;
        assert_error(remove, status, code).await;
    }
    let player = rag.player.id.to_string();
    let check = rag
        .app
        .call_viewing_as(
            Method::GET,
            &format!("{MODULE}/install-check"),
            Some(&rag.dm.cookie),
            &player,
            None,
        )
        .await;
    assert_error(check, StatusCode::FORBIDDEN, "forbidden").await;
    for (path, body) in [("install", None), ("uninstall", Some(uninstall.clone()))] {
        let viewing_as = rag
            .app
            .call_viewing_as(
                Method::POST,
                &format!("{MODULE}/{path}"),
                Some(&rag.dm.cookie),
                &player,
                body,
            )
            .await;
        assert_error(viewing_as, StatusCode::FORBIDDEN, "view_as_read_only").await;
    }
    assert!(rag.fake.calls().is_empty(), "{:?}", rag.fake.calls());
    assert_eq!(rag.row().await, None);
}

#[tokio::test]
async fn an_uninstall_says_what_to_delete() {
    let rag = setup(false).await;
    for bad in [
        json!({}),
        json!({"deleteLibrary": true}),
        json!({"deleteLibrary": true, "deleteModels": false, "deleteEverything": true}),
    ] {
        let response = rag.uninstall(bad.clone()).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
    assert!(rag.fake.calls_to(Method::POST, "/uninstall").is_empty());
}

#[tokio::test]
async fn busy_while_either_module_installs() {
    let rag = setup(false).await;
    // Sourcebooks installs: the Assistant waits, and the other way round.
    assert_eq!(rag.install().await.status(), StatusCode::OK);
    assert_error(rag.install_assistant().await, StatusCode::CONFLICT, "busy").await;
    assert_error(rag.uninstall_assistant(false).await, StatusCode::CONFLICT, "busy").await;
    assert!(
        rag.fake
            .calls_to(Method::POST, "/modules/assistant/install")
            .is_empty()
    );
    assert_eq!(rag.assistant_row().await, None);
    rag.fake.finish("installed", None);
    assert_eq!(rag.module().await["enabled"], true);

    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    assert_error(rag.install().await, StatusCode::CONFLICT, "busy").await;
    assert_error(
        rag.uninstall(json!({"deleteLibrary": false, "deleteModels": false}))
            .await,
        StatusCode::CONFLICT,
        "busy",
    )
    .await;
    // The switch can't be changed while the manager is at work on it.
    let off = rag
        .app
        .call(
            Method::PUT,
            ASSISTANT,
            Some(&rag.dm.cookie),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_error(off, StatusCode::CONFLICT, "busy").await;

    // A manager that answers `busy` itself is busy too, and nothing changes.
    rag.fake.finish_for("assistant", "installed", None);
    rag.installer().await;
    *rag.fake.busy.lock().unwrap() = true;
    assert_error(rag.uninstall_assistant(false).await, StatusCode::CONFLICT, "busy").await;
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installed"));
}

#[tokio::test]
async fn uninstall_with_sourcebooks_keeps_ollama() {
    let rag = setup(false).await;
    rag.set_row("installed").await;
    rag.set_row_of("assistant", "installed").await;
    *rag.fake.components.lock().unwrap() = ollama("ollama/ollama:0.40.22", false, &["sourcebooks"]);
    // Uninstalling the Assistant leaves the model server to Sourcebooks: the manager says so.
    assert_eq!(rag.uninstall_assistant(true).await.status(), StatusCode::OK);
    let mut done = assistant_status("not_installed", Some(job("assistant", "uninstall")));
    done["job"]["state"] = json!("succeeded");
    done["job"]["finishedAt"] = json!(1_700_000_600_000_u64);
    done["job"]["steps"] = json!([
        {"name": "stop", "state": "done"},
        {"name": "models", "state": "skipped", "note": "shared"},
        {"name": "images", "state": "skipped", "note": "image_kept"},
    ]);
    rag.fake.set_for("assistant", done);
    let view = rag.installer().await;
    assert_eq!(view["job"]["steps"][1]["note"], "shared");
    assert_eq!(view["job"]["steps"][2]["note"], "imageKept");
    assert_eq!(
        view["components"],
        json!([{
            "key": "ollama", "present": true, "running": true, "image": "ollama/ollama:0.40.22",
            "outdated": false, "gpu": true, "onGateway": true, "usedBy": ["sourcebooks"],
        }])
    );
    assert_eq!(rag.assistant_row().await.as_deref(), Some("not_installed"));
    // Sourcebooks stays installed and on.
    assert_eq!(rag.module().await["enabled"], true);
}

#[tokio::test]
async fn follower_settles_both_rows_after_restart() {
    let rag = setup(false).await;
    rag.app
        .state
        .installer()
        .unwrap()
        .set_follow_interval(Duration::from_millis(20));
    // The server stopped during two jobs; the manager has ended both.
    rag.set_row("installing").await;
    rag.set_row_of("assistant", "uninstalling").await;
    rag.fake.set(status("installed", true, None));
    rag.fake
        .set_for("assistant", assistant_status("not_installed", None));
    loreforge_server::module_manager::follow(&rag.app.state);
    eventually("both rows settle", || async {
        rag.row().await.as_deref() == Some("installed")
            && rag.assistant_row().await.as_deref() == Some("not_installed")
    })
    .await;
}

#[tokio::test]
async fn install_sends_no_token_for_the_assistant() {
    // Set up by hand, Sourcebooks hands over its token; the Assistant never does.
    let rag = setup(true).await;
    assert_eq!(rag.install().await.status(), StatusCode::OK);
    rag.fake.finish("installed", None);
    rag.module().await;
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    let sent = rag.fake.calls_to(Method::POST, "/install");
    assert_eq!(
        sent[0].body,
        Some(json!({"token": RAG_TOKEN, "model": INKLING, "modelBytes": INKLING_BYTES}))
    );
    // The Assistant's install names only the model to download (ADR-161).
    assert_eq!(
        sent[1].body,
        Some(json!({"model": INKLING, "modelBytes": INKLING_BYTES}))
    );
    assert!(!format!("{:?}", sent[1]).contains(RAG_TOKEN));
}

#[tokio::test]
async fn sourcebooks_uninstall_warns_when_the_assistant_url_is_the_managed_alias() {
    // `OLLAMA_URL` set by hand to the managed alias: no marker holds the model server, so the
    // Sourcebooks dialog must know the Assistant's host to warn.
    let rag = setup_with(false, &[("OLLAMA_URL", "http://ollama:11434")]).await;
    let module = body_json(rag.app.get_as(ASSISTANT, &rag.dm.cookie).await).await;
    assert_eq!(module["local"]["source"], "env");
    assert_eq!(module["local"]["host"], "ollama:11434");
}

#[tokio::test]
async fn an_unanswered_assistant_probe_does_not_delay_the_sourcebooks_row() {
    let rag = setup(false).await;
    rag.app
        .state
        .installer()
        .unwrap()
        .set_follow_interval(Duration::from_millis(20));
    // The Assistant's row is on and the manager can't answer about it; Sourcebooks' job runs.
    rag.set_row_of("assistant", "installed").await;
    *rag.fake.unknown.lock().unwrap() = Some("assistant".to_owned());
    assert_eq!(rag.install().await.status(), StatusCode::OK);
    loreforge_server::module_manager::follow(&rag.app.state);
    // Long enough for a backoff, which doubles each failed pass, to have grown past the check.
    tokio::time::sleep(Duration::from_millis(1700)).await;
    assert_eq!(rag.row().await.as_deref(), Some("installing"));
    rag.fake.finish("installed", None);
    let started = std::time::Instant::now();
    eventually("the Sourcebooks row settles", || async {
        rag.row().await.as_deref() == Some("installed")
    })
    .await;
    assert!(
        started.elapsed() < Duration::from_millis(400),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn a_job_started_in_a_probe_pause_is_followed_at_once() {
    let rag = setup(false).await;
    rag.app
        .state
        .installer()
        .unwrap()
        .set_follow_interval(Duration::from_millis(300));
    rag.set_row_of("assistant", "installed").await;
    *rag.fake.unknown.lock().unwrap() = Some("assistant".to_owned());
    loreforge_server::module_manager::follow(&rag.app.state);
    // Asked at 0, 300 and 900 ms; the next ask is 1200 ms after the third.
    eventually("the third probe", || async { probes(&rag) >= 3 }).await;
    assert_eq!(rag.install().await.status(), StatusCode::OK);
    let started = std::time::Instant::now();
    rag.fake.finish("installed", None);
    eventually("the Sourcebooks row settles", || async {
        rag.row().await.as_deref() == Some("installed")
    })
    .await;
    assert!(
        started.elapsed() < Duration::from_millis(700),
        "{:?}",
        started.elapsed()
    );
}
