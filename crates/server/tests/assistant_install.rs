//! The one-click install of the Assistant's model server (ADR-155, ADR-163) against a fake module
//! manager (`common::manager_fake`). The module manager is in every build, so these run in the
//! base build too; the cases that also need Sourcebooks are in `rag_install.rs`.

// The fake manager is an axum app of its own, outside the INV-2 plumbing the bans guard.
#![allow(clippy::unwrap_used, clippy::disallowed_methods, clippy::disallowed_types)]

mod common;

use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::manager_fake::{
    ASSISTANT, MANAGER_TOKEN, Setup, assistant_status, eventually, job, ollama, probes, setup, setup_with,
};
use common::{TestApp, assert_error, body_json};
use loreforge_server::chat::ActiveSource;
use loreforge_server::chat::cloud::{self, CloudFile, CloudKey};
use serde_json::json;

/// Switches the cloud model on, as the cloud routes would: its key file and its row.
async fn cloud_on(rag: &Setup) {
    cloud::write(
        &rag.app.state.config.data_dir,
        &CloudFile {
            key: CloudKey::new("sk-ant-0123456789abcdefghij"),
            hint: "ghij".to_owned(),
            model: "claude-opus-5-5".to_owned(),
            include_sourcebooks: false,
            daily_token_ceiling: 2_000_000,
            acknowledged_at: 1,
        },
    )
    .unwrap();
    rag.set_row_of("assistant_cloud", "installed").await;
}

#[tokio::test]
async fn assistant_install_end_to_end() {
    let rag = setup(false).await;
    // Nothing is set up yet: the chat has no model, whatever the manager's address.
    assert_eq!(rag.source(), ActiveSource::None);
    assert!(!rag.app.state.chat.available());
    assert_eq!(
        rag.installer().await,
        json!({
            "reachable": true,
            "state": "notInstalled",
            "library": {"present": false, "hostFolder": false},
            "models": {"present": true, "hostFolder": false},
            "listed": {
                "listedVersion": "1.0.0", "updateAvailable": false, "trial": false,
                "listOutdated": false, "inUse": false,
            },
        })
    );
    let check = rag.check_of("assistant").await;
    assert_eq!(check["needs"]["dockerVersion"], "27.3.1");
    // The model's size counts while the model server doesn't have it.
    assert!(
        rag.fake
            .calls()
            .iter()
            .any(|call| call.path.ends_with("/preflight?modelBytes=20401094656"))
    );

    let started = rag.install_assistant().await;
    assert_eq!(started.status(), StatusCode::OK);
    let started = body_json(started).await;
    assert_eq!(started["state"], "installing");
    assert_eq!(started["job"]["action"], "install");
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installing"));
    // The Assistant sends no token, only the model to download (ADR-161: the default until a DM
    // picks another, with its size since no model server lists it), and Sourcebooks' row and token
    // file are not touched.
    let installs = rag.fake.calls_to(Method::POST, "/modules/assistant/install");
    assert_eq!(installs.len(), 1);
    assert_eq!(
        installs[0].body,
        Some(json!({"model": "inkling-2-mini:26b-a5b", "modelBytes": 19_u64 << 30}))
    );
    assert_eq!(installs[0].bearer.as_deref(), Some(MANAGER_TOKEN));
    assert_eq!(rag.row().await, None);
    // While it runs there is no model.
    assert!(!rag.app.state.chat.available());
    assert_error(rag.install_assistant().await, StatusCode::CONFLICT, "busy").await;
    // Sourcebooks waits too (only a build with Sourcebooks has its route).
    #[cfg(feature = "rag")]
    assert_error(rag.install().await, StatusCode::CONFLICT, "busy").await;
    assert_eq!(rag.fake.calls_to(Method::POST, "/install").len(), 1);

    // Done: the row is on, the manager has it set up, and the chat answers at the managed URL.
    rag.fake.finish_for("assistant", "installed", None);
    let view = rag.installer().await;
    assert_eq!(view["state"], "installed");
    assert_eq!(view["job"]["state"], "succeeded");
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installed"));
    assert_eq!(rag.source(), ActiveSource::LocalManaged);
    assert!(rag.app.state.chat.available());
    let status = body_json(rag.app.get_as("/api/v1/chat/status", &rag.dm.cookie).await).await;
    assert_eq!(status["available"], true);
}

#[tokio::test]
async fn assistant_install_failure_leaves_chat_unavailable() {
    let rag = setup(false).await;
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    rag.fake.finish_for(
        "assistant",
        "failed",
        Some(json!({"code": "language_model_failed", "step": "language_model", "detail": ["no space"]})),
    );
    let view = rag.installer().await;
    assert_eq!(view["state"], "failed");
    assert_eq!(
        view["job"]["error"],
        json!({"code": "languageModelFailed", "step": "languageModel", "detail": ["no space"]})
    );
    assert_eq!(rag.assistant_row().await.as_deref(), Some("failed"));
    assert_eq!(rag.source(), ActiveSource::None);
    assert!(!rag.app.state.chat.available());
    // It can't be switched on with no model, and can be installed again.
    let on = rag
        .app
        .call(
            Method::PUT,
            ASSISTANT,
            Some(&rag.dm.cookie),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_error(on, StatusCode::CONFLICT, "assistant_not_set_up").await;
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
}

#[tokio::test]
async fn uninstall_assistant_with_cloud_on_keeps_the_assistant_on() {
    let rag = setup(false).await;
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    rag.fake.finish_for("assistant", "installed", None);
    rag.installer().await;
    cloud_on(&rag).await;
    rag.app.state.chat.set_managed_installed(true);
    loreforge_server::chat::module::refresh(&rag.app.state).await;
    assert_eq!(rag.source(), ActiveSource::Cloud);

    let removing = rag.uninstall_assistant(true).await;
    assert_eq!(removing.status(), StatusCode::OK);
    assert_eq!(body_json(removing).await["state"], "uninstalling");
    let uninstalls = rag.fake.calls_to(Method::POST, "/modules/assistant/uninstall");
    assert_eq!(
        uninstalls[0].body,
        Some(json!({"deleteLibrary": false, "deleteModels": true}))
    );
    assert_eq!(rag.assistant_row().await.as_deref(), Some("uninstalling"));
    // The cloud model is on, so the Assistant stays on the cloud while the manager works.
    assert_eq!(rag.source(), ActiveSource::Cloud);
    rag.fake.finish_for("assistant", "not_installed", None);
    assert_eq!(rag.installer().await["state"], "notInstalled");
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installed"));
    assert!(!rag.app.state.chat.managed_installed());
    assert_eq!(rag.source(), ActiveSource::Cloud);

    // Turning the cloud off now leaves no model: the removed local one never comes back.
    rag.set_row_of("assistant_cloud", "not_installed").await;
    loreforge_server::chat::module::refresh(&rag.app.state).await;
    assert_eq!(rag.source(), ActiveSource::None);
    assert!(!rag.app.state.chat.available());
}

async fn chat_available(rag: &Setup) -> bool {
    let status = body_json(rag.app.get_as("/api/v1/chat/status", &rag.dm.cookie).await).await;
    status["available"] == true
}

#[tokio::test]
async fn a_failed_install_with_the_cloud_on_keeps_the_assistant_on_and_shows_the_failure() {
    let rag = setup(false).await;
    cloud_on(&rag).await;
    loreforge_server::chat::module::refresh(&rag.app.state).await;
    // Nothing is switched on yet: the cloud alone needs the master switch.
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(!rag.app.state.chat.available());
    rag.set_row_of("assistant", "installed").await;
    loreforge_server::chat::module::refresh(&rag.app.state).await;
    assert_eq!(rag.source(), ActiveSource::Cloud);
    // The Assistant is on (the cloud powers it) as the install starts.
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    // During the job the cloud still answers; the local model is never chosen.
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installing"));
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(chat_available(&rag).await);
    rag.fake.finish_for(
        "assistant",
        "failed",
        Some(json!({"code": "language_model_failed", "step": "language_model", "detail": ["no space"]})),
    );
    let view = rag.installer().await;
    assert_eq!(view["state"], "failed");
    assert_eq!(view["job"]["state"], "failed");
    assert_eq!(view["job"]["error"]["code"], "languageModelFailed");
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installed"));
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(chat_available(&rag).await);
    // The card's data still carries the job and its error.
    let module = body_json(rag.app.get_as(ASSISTANT, &rag.dm.cookie).await).await;
    assert_eq!(module["enabled"], true);
    assert_eq!(module["provider"], "cloud");
}

#[tokio::test]
async fn a_failed_uninstall_with_the_cloud_on_keeps_the_assistant_on_and_shows_the_failure() {
    let rag = setup(false).await;
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    rag.fake.finish_for("assistant", "installed", None);
    rag.installer().await;
    cloud_on(&rag).await;
    loreforge_server::chat::module::refresh(&rag.app.state).await;
    assert_eq!(rag.source(), ActiveSource::Cloud);
    // Checked before the uninstall starts: while its job runs the follower rightly records that
    // the model server doesn't run (the status is `uninstalling`), so a check then would race.
    assert!(rag.app.state.chat.managed_installed());
    assert_eq!(rag.uninstall_assistant(false).await.status(), StatusCode::OK);
    assert_eq!(rag.assistant_row().await.as_deref(), Some("uninstalling"));
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(chat_available(&rag).await);
    // The uninstall failed and the model server still runs.
    rag.fake.finish_for(
        "assistant",
        "installed",
        Some(json!({"code": "remove_failed", "step": "stop"})),
    );
    let view = rag.installer().await;
    assert_eq!(view["state"], "installed");
    assert_eq!(view["job"]["state"], "failed");
    assert_eq!(view["job"]["action"], "uninstall");
    assert!(view["job"]["error"].is_object(), "{view}");
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installed"));
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(chat_available(&rag).await);
    // The model server is still set up, so removing the cloud key finds the local model.
    assert!(rag.app.state.chat.managed_installed());
    rag.set_row_of("assistant_cloud", "not_installed").await;
    loreforge_server::chat::module::refresh(&rag.app.state).await;
    assert_eq!(rag.source(), ActiveSource::LocalManaged);
}

#[tokio::test]
async fn an_older_answer_is_never_applied_after_a_newer_one() {
    let rag = setup(false).await;
    // Nothing but the two looks below asks the manager: the follower waits a long time.
    rag.app
        .state
        .installer()
        .unwrap()
        .set_follow_interval(Duration::from_secs(3600));
    rag.app.state.chat.set_managed_installed(true);
    // An uninstall is running, as if it had been started a moment ago.
    rag.set_row_of("assistant", "uninstalling").await;
    rag.fake.set_for(
        "assistant",
        assistant_status("uninstalling", Some(job("assistant", "uninstall"))),
    );
    let gate = rag.fake.hold_next_status("assistant");
    let first = async {
        // Takes the manager's answer while the uninstall runs, and is slow to apply it.
        let view = rag.installer().await;
        assert_eq!(view["state"], "uninstalling");
    };
    let second = async {
        gate.entered.notified().await;
        // The uninstall fails meanwhile; a second look gets the newer answer.
        rag.fake.finish_for(
            "assistant",
            "installed",
            Some(json!({"code": "remove_failed", "step": "stop"})),
        );
        let look = async {
            let view = rag.installer().await;
            assert_eq!(view["state"], "installed");
        };
        let release = async {
            // Long enough for an unserialised second look to be done first.
            tokio::time::sleep(Duration::from_millis(300)).await;
            gate.release.notify_one();
        };
        tokio::join!(look, release);
    };
    tokio::join!(first, second);
    // The newer answer was applied last: the model server runs and the row says so.
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installed"));
    assert!(rag.app.state.chat.managed_installed());
}

/// The Assistant is off: its row says so, and the cloud model is on.
async fn off_with_the_cloud_on(rag: &Setup) {
    cloud_on(rag).await;
    rag.set_row_of("assistant", "not_installed").await;
    loreforge_server::chat::module::refresh(&rag.app.state).await;
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(!chat_available(rag).await);
}

#[tokio::test]
async fn an_install_started_while_the_assistant_is_off_keeps_it_off_until_it_works() {
    let rag = setup(false).await;
    off_with_the_cloud_on(&rag).await;
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    // No chat reaches the cloud during the pull (the model is set up, the chat is off).
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installing"));
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(!chat_available(&rag).await);
    let module = body_json(rag.app.get_as(ASSISTANT, &rag.dm.cookie).await).await;
    assert_eq!(module["enabled"], false);
    // It fails: still off.
    rag.fake.finish_for(
        "assistant",
        "failed",
        Some(json!({"code": "language_model_failed", "step": "language_model"})),
    );
    assert_eq!(rag.installer().await["job"]["state"], "failed");
    assert_eq!(rag.assistant_row().await.as_deref(), Some("failed"));
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(!chat_available(&rag).await);
}

#[tokio::test]
async fn an_install_that_works_switches_an_assistant_that_was_off_on() {
    let rag = setup(false).await;
    off_with_the_cloud_on(&rag).await;
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    assert!(!chat_available(&rag).await);
    rag.fake.finish_for("assistant", "installed", None);
    rag.installer().await;
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installed"));
    // The cloud is on and the DM's choice beats the local model.
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(chat_available(&rag).await);
}

#[tokio::test]
async fn an_uninstall_started_while_the_assistant_is_off_leaves_it_off() {
    let rag = setup(false).await;
    off_with_the_cloud_on(&rag).await;
    assert_eq!(rag.uninstall_assistant(false).await.status(), StatusCode::OK);
    assert_eq!(rag.assistant_row().await.as_deref(), Some("uninstalling"));
    assert!(!chat_available(&rag).await);
    rag.fake.finish_for("assistant", "not_installed", None);
    rag.installer().await;
    assert_eq!(rag.assistant_row().await.as_deref(), Some("not_installed"));
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(!chat_available(&rag).await);
}

#[tokio::test]
async fn uninstall_without_the_cloud_switches_the_assistant_off() {
    let rag = setup(false).await;
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    rag.fake.finish_for("assistant", "installed", None);
    rag.installer().await;
    assert_eq!(rag.source(), ActiveSource::LocalManaged);
    assert_eq!(rag.uninstall_assistant(false).await.status(), StatusCode::OK);
    rag.fake.finish_for("assistant", "not_installed", None);
    rag.installer().await;
    assert_eq!(rag.assistant_row().await.as_deref(), Some("not_installed"));
    assert_eq!(rag.source(), ActiveSource::None);
}

#[tokio::test]
async fn an_update_sends_the_model_and_leaves_an_assistant_that_is_off_off() {
    let rag = setup(false).await;
    rag.fake.set_for("assistant", assistant_status("installed", None));
    rag.fake.set_listed("assistant", "listedVersion", json!("1.1.0"));
    rag.fake.set_listed("assistant", "updateAvailable", json!(true));
    *rag.fake.components.lock().unwrap() = ollama(&["sourcebooks"]);
    // Installed, and switched off.
    rag.set_row_of("assistant", "not_installed").await;
    let view = rag.installer().await;
    assert_eq!(view["listed"]["updateAvailable"], true);
    assert_eq!(
        view["components"],
        json!([{"key": "ollama", "present": true, "running": true, "gpu": true, "usedBy": ["sourcebooks"]}])
    );
    let update = async || {
        let path = format!("{ASSISTANT}/update");
        let response = rag
            .app
            .call(Method::POST, &path, Some(&rag.dm.cookie), None)
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_json(response).await["state"], "updating");
    };
    update().await;
    let sent = rag.fake.calls_to(Method::POST, "/modules/assistant/update");
    assert_eq!(
        sent[0].body,
        Some(json!({"model": "inkling-2-mini:26b-a5b", "modelBytes": 19_u64 << 30}))
    );
    rag.fake.finish_for("assistant", "installed", None);
    rag.installer().await;
    assert_eq!(rag.assistant_row().await.as_deref(), Some("not_installed"));
    assert!(!rag.app.state.chat.available());

    // On, it is on again afterwards.
    rag.set_row_of("assistant", "installed").await;
    update().await;
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installing"));
    rag.fake.finish_for("assistant", "installed", None);
    rag.installer().await;
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installed"));
    assert!(rag.app.state.chat.available());
}

/// After the upgrade that moved the model server to the module list (ADR-163) nothing is
/// installed any more: the switch stays as it is, and the card offers the install.
#[tokio::test]
async fn an_assistant_whose_model_server_is_gone_has_no_model_and_can_be_installed() {
    let rag = setup(false).await;
    rag.set_row_of("assistant", "installed").await;
    loreforge_server::module_manager::follow(&rag.app.state);
    eventually("the manager is asked", || async { probes(&rag) > 0 }).await;
    assert_eq!(rag.installer().await["state"], "notInstalled");
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installed"));
    assert_eq!(rag.source(), ActiveSource::None);
    assert!(!rag.app.state.chat.available());
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
}

#[tokio::test]
async fn hand_set_ollama_url_wins_over_a_managed_install() {
    let rag = setup_with(false, &[("OLLAMA_URL", "http://127.0.0.1:9")]).await;
    assert_eq!(rag.source(), ActiveSource::LocalEnv);
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    rag.fake.finish_for("assistant", "installed", None);
    rag.installer().await;
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installed"));
    assert!(rag.app.state.chat.managed_installed());
    // The hand-set server still answers.
    assert_eq!(rag.source(), ActiveSource::LocalEnv);
    let module = body_json(rag.app.get_as(ASSISTANT, &rag.dm.cookie).await).await;
    assert_eq!(module["local"]["source"], "env");
    assert_eq!(module["local"]["host"], "127.0.0.1:9");
}

#[tokio::test]
async fn forgotten_job_is_judged_by_docker() {
    let rag = setup(false).await;
    rag.set_row_of("assistant", "installing").await;
    rag.fake.set_for("assistant", assistant_status("installed", None));
    assert_eq!(rag.installer().await["state"], "installed");
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installed"));
    assert_eq!(rag.source(), ActiveSource::LocalManaged);

    rag.set_row_of("assistant", "uninstalling").await;
    rag.fake.set_for("assistant", assistant_status("failed", None));
    rag.installer().await;
    assert_eq!(rag.assistant_row().await.as_deref(), Some("failed"));
    assert_eq!(rag.source(), ActiveSource::None);
}

#[tokio::test]
async fn startup_asks_the_manager_whether_the_assistant_is_set_up() {
    let rag = setup(false).await;
    rag.app
        .state
        .installer()
        .unwrap()
        .set_follow_interval(Duration::from_millis(20));
    // An install from an earlier run: the row is on, and nothing is known until the manager says.
    rag.set_row_of("assistant", "installed").await;
    rag.fake.set_for("assistant", assistant_status("installed", None));
    assert!(!rag.app.state.chat.managed_installed());
    assert_eq!(rag.source(), ActiveSource::None);
    loreforge_server::module_manager::follow(&rag.app.state);
    eventually("the chat uses the managed server", || async {
        rag.source() == ActiveSource::LocalManaged
    })
    .await;
    assert!(rag.app.state.chat.managed_installed());
}

#[tokio::test]
async fn a_manager_from_before_the_module_list_is_too_old() {
    let rag = setup(false).await;
    *rag.fake.list.lock().unwrap() = None;
    assert_eq!(rag.check_of("assistant").await["problem"], "managerTooOld");
    assert_eq!(rag.installer().await["listed"]["problem"], "managerTooOld");
}

#[tokio::test]
async fn only_a_dm_s_own_session_uses_the_assistant_installer() {
    let rag = setup(false).await;
    let player = rag.player.id.to_string();
    for cookie in [None, Some(rag.player.cookie.as_str())] {
        let (status, code) = if cookie.is_some() {
            (StatusCode::FORBIDDEN, "forbidden")
        } else {
            (StatusCode::UNAUTHORIZED, "unauthenticated")
        };
        let look = rag
            .app
            .call(Method::GET, &format!("{ASSISTANT}/installer"), cookie, None)
            .await;
        assert_error(look, status, code).await;
        for action in ["install-check", "install", "update"] {
            let response = rag
                .app
                .call(Method::POST, &format!("{ASSISTANT}/{action}"), cookie, None)
                .await;
            assert_error(response, status, code).await;
        }
        let remove = rag
            .app
            .call(
                Method::POST,
                &format!("{ASSISTANT}/uninstall"),
                cookie,
                Some(json!({"deleteLibrary": false, "deleteModels": true})),
            )
            .await;
        assert_error(remove, status, code).await;
    }
    let look = rag
        .app
        .call_viewing_as(
            Method::GET,
            &format!("{ASSISTANT}/installer"),
            Some(&rag.dm.cookie),
            &player,
            None,
        )
        .await;
    assert_error(look, StatusCode::FORBIDDEN, "forbidden").await;
    for (path, body) in [
        ("install-check", None),
        ("install", None),
        ("update", None),
        (
            "uninstall",
            Some(json!({"deleteLibrary": false, "deleteModels": true})),
        ),
    ] {
        let response = rag
            .app
            .call_viewing_as(
                Method::POST,
                &format!("{ASSISTANT}/{path}"),
                Some(&rag.dm.cookie),
                &player,
                body,
            )
            .await;
        assert_error(response, StatusCode::FORBIDDEN, "view_as_read_only").await;
    }
    // An uninstall says what to delete.
    for bad in [json!({}), json!({"deleteModels": true})] {
        assert_eq!(
            rag.app
                .post(&format!("{ASSISTANT}/uninstall"), Some(&rag.dm.cookie), bad)
                .await
                .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    assert!(rag.fake.calls().is_empty(), "{:?}", rag.fake.calls());
    assert_eq!(rag.assistant_row().await, None);
}

#[tokio::test]
async fn without_a_module_manager_the_assistant_installer_is_unavailable() {
    let app = TestApp::new().await;
    let dm = app.setup_dm("gamemaster").await;
    let look = app.get_as(&format!("{ASSISTANT}/installer"), &dm.cookie).await;
    assert_error(look, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
    let install = app
        .call(
            Method::POST,
            &format!("{ASSISTANT}/install"),
            Some(&dm.cookie),
            None,
        )
        .await;
    assert_error(install, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
}

#[tokio::test]
async fn a_hand_set_url_stops_the_follower_asking_about_the_model_server() {
    let rag = setup_with(false, &[("OLLAMA_URL", "http://127.0.0.1:9")]).await;
    rag.app
        .state
        .installer()
        .unwrap()
        .set_follow_interval(Duration::from_millis(20));
    // An earlier install: the row is on and the manager has not been asked yet. A hand-set URL
    // wins in the chat whatever the manager says, so nothing needs asking.
    rag.set_row_of("assistant", "installed").await;
    loreforge_server::module_manager::follow(&rag.app.state);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(rag.fake.calls_to(Method::GET, "/modules/assistant").is_empty());
    assert_eq!(rag.source(), ActiveSource::LocalEnv);
}

#[tokio::test]
async fn an_unanswered_probe_with_no_job_is_asked_less_and_less_often() {
    let rag = setup(false).await;
    rag.app
        .state
        .installer()
        .unwrap()
        .set_follow_interval(Duration::from_millis(20));
    rag.set_row_of("assistant", "installed").await;
    *rag.fake.silent.lock().unwrap() = Some("assistant".to_owned());
    loreforge_server::module_manager::follow(&rag.app.state);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    // Asked every 20 ms it would be about 75 times; doubling from 20 ms it is about 7.
    let asked = probes(&rag);
    assert!((2..=12).contains(&asked), "{asked}");
}
