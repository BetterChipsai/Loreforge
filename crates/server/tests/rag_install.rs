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
    ASSISTANT, MANAGER_TOKEN, MODULE, assistant_status, eventually, job, ollama, probes, setup, status,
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
    assert_eq!(rag.module().await, json!({"enabled": false, "configured": false}));
    assert_eq!(
        rag.installer_of("sourcebooks").await,
        json!({
            "reachable": true,
            "state": "notInstalled",
            "library": {"present": false, "hostFolder": false},
            "models": {"present": false, "hostFolder": false},
            "listed": {
                "listedVersion": "1.0.0", "updateAvailable": false, "trial": false,
                "listOutdated": false, "inUse": false,
            },
        })
    );
    assert_eq!(
        rag.check_of("sourcebooks").await,
        json!({
            "version": "1.0.0",
            "updateAvailable": false,
            "needs": {
                "dockerVersion": "27.3.1",
                "gpu": true,
                "freeBytes": 120_000_000_000_u64,
                "neededBytes": 40_000_000_000_u64,
                "enoughSpace": true,
                "existing": {"containers": false, "image": true, "library": true, "models": false},
            },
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
    assert_eq!(started["state"], "installing");
    assert_eq!(started["job"]["action"], "install");
    assert_eq!(started["job"]["state"], "running");
    assert_eq!(started["job"]["steps"][4]["name"], "languageModel");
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
    assert_eq!(rag.installer_of("sourcebooks").await["job"]["state"], "running");
    assert_eq!(rag.module().await["enabled"], false);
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
    let view = rag.installer_of("sourcebooks").await;
    assert_eq!(view["state"], "installed");
    assert_eq!(view["job"]["state"], "succeeded");
    assert_eq!(view["listed"]["inUse"], true);
    assert_eq!(rag.module().await["enabled"], true);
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
    assert_eq!(body_json(removing).await["state"], "uninstalling");
    assert_eq!(rag.module().await["enabled"], false);
    let uninstalls = rag.fake.calls_to(Method::POST, "/uninstall");
    assert_eq!(
        uninstalls[0].body,
        Some(json!({"deleteLibrary": true, "deleteModels": false}))
    );
    assert_eq!(rag.row().await.as_deref(), Some("uninstalling"));
    rag.fake.finish("not_installed", None);
    assert_eq!(rag.installer_of("sourcebooks").await["state"], "notInstalled");
    assert_eq!(rag.module().await["enabled"], false);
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
    let view = rag.installer_of("sourcebooks").await;
    assert_eq!(view["state"], "failed");
    assert_eq!(
        view["job"]["error"],
        json!({"code": "insufficientDisk", "step": "check", "detail": ["needs about 50 GiB, 12 GiB free"]})
    );
    assert_eq!(rag.row().await.as_deref(), Some("failed"));
    assert_eq!(rag.module().await["enabled"], false);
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
    rag.installer_of("sourcebooks").await;
    assert_eq!(rag.module().await["enabled"], true);
    assert_eq!(rag.row().await.as_deref(), Some("installed"));

    rag.set_row("uninstalling").await;
    rag.fake.set(status("failed", true, None));
    rag.installer_of("sourcebooks").await;
    assert_eq!(rag.module().await["enabled"], false);
    assert_eq!(rag.row().await.as_deref(), Some("failed"));
}

/// After the upgrade that moved Sourcebooks to the module list (ADR-163) the old service is gone:
/// the module is off, without anyone looking, until a DM installs it again.
#[tokio::test]
async fn a_module_that_is_gone_is_switched_off() {
    let rag = setup(false).await;
    rag.set_row("installed").await;
    assert_eq!(rag.module().await["enabled"], true);
    loreforge_server::module_manager::follow(&rag.app.state);
    eventually("the module is off", || async {
        rag.row().await.as_deref() == Some("not_installed")
    })
    .await;
    assert_eq!(rag.module().await["enabled"], false);
    assert_eq!(rag.install().await.status(), StatusCode::OK);

    // While the manager works on it, or doesn't answer, nothing is judged.
    for row in ["installed", "installing"] {
        rag.set_row(row).await;
        *rag.fake.silent.lock().unwrap() = Some("sourcebooks".to_owned());
        assert_eq!(rag.installer_of("sourcebooks").await, json!({"reachable": false}));
        assert_eq!(rag.row().await.as_deref(), Some(row));
    }
}

#[tokio::test]
async fn a_service_run_by_hand_works_without_the_manager_s_install() {
    let rag = setup(true).await;
    // No row: set up by hand, so on.
    assert_eq!(rag.module().await, json!({"enabled": true, "configured": true}));
    // Switched on again, it stays on although the manager has installed nothing.
    rag.set_row("installed").await;
    assert_eq!(rag.installer_of("sourcebooks").await["state"], "notInstalled");
    assert_eq!(rag.row().await.as_deref(), Some("installed"));
    for enabled in [false, true] {
        let switched = rag
            .app
            .call(
                Method::PUT,
                MODULE,
                Some(&rag.dm.cookie),
                Some(json!({"enabled": enabled})),
            )
            .await;
        assert_eq!(body_json(switched).await["enabled"], enabled);
    }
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
    assert_eq!(rag.installer_of("sourcebooks").await, json!({"reachable": false}));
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
    assert_eq!(rag.installer_of("sourcebooks").await, json!({"reachable": false}));
    let check = rag
        .app
        .call(
            Method::POST,
            &format!("{MODULE}/install-check"),
            Some(&rag.dm.cookie),
            None,
        )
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
        app.get_as(&format!("{MODULE}/installer"), &dm.cookie).await,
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

// ---- both modules -------------------------------------------------------------------------------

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
    rag.installer_of("sourcebooks").await;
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
    rag.fake.set(status("installed", true, None));
    rag.set_row_of("assistant", "installed").await;
    *rag.fake.components.lock().unwrap() = ollama(&["sourcebooks"]);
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
    done["listed"]["connected"] = json!(false);
    rag.fake.set_for("assistant", done);
    let view = rag.installer().await;
    assert_eq!(view["job"]["steps"][1]["note"], "shared");
    assert_eq!(view["job"]["steps"][2]["note"], "imageKept");
    assert_eq!(
        view["components"],
        json!([{"key": "ollama", "present": true, "running": true, "gpu": true, "usedBy": ["sourcebooks"]}])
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
async fn an_update_keeps_a_sourcebooks_that_is_off_off() {
    let rag = setup(false).await;
    rag.fake.set(status("installed", true, None));
    for row in ["not_installed", "installed"] {
        rag.set_row(row).await;
        let path = format!("{MODULE}/update");
        let response = rag
            .app
            .call(Method::POST, &path, Some(&rag.dm.cookie), None)
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(rag.row().await.as_deref(), Some("installing"));
        rag.fake.finish("installed", None);
        rag.installer_of("sourcebooks").await;
        assert_eq!(rag.row().await.as_deref(), Some(row));
    }
    let token = made_token(&rag.app);
    for sent in rag.fake.calls_to(Method::POST, "/modules/sourcebooks/update") {
        assert_eq!(
            sent.body,
            Some(json!({"token": token, "model": INKLING, "modelBytes": INKLING_BYTES}))
        );
    }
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
    *rag.fake.silent.lock().unwrap() = Some("assistant".to_owned());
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
    *rag.fake.silent.lock().unwrap() = Some("assistant".to_owned());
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
