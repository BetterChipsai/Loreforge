//! The modules that come with the releases (ADR-163) from Loreforge's side: handing the signed
//! module list to a fake module manager (`common::manager_fake`), the check, and starting an
//! install, update or uninstall. `speech` stands in for such a module; no release lists it.

// The fake manager and the fake GitHub are axum apps of their own, outside the INV-2 plumbing the
// bans guard.
#![allow(clippy::unwrap_used, clippy::disallowed_methods, clippy::disallowed_types)]

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use common::manager_fake::{MANAGER_TOKEN, Setup, eventually, listed_status, setup_with};
use common::{TestApp, assert_error, body_json};
use loreforge_server::update::github::ReleaseSource;
use loreforge_server::update::keys::{ReleaseKey, TrustRoots};
use loreforge_server::update::launch_state::{self, LaunchState, Trial};
use loreforge_server::update::layout::{Layout, ReleaseVersion};
use loreforge_server::{module_manager, version};
use serde_json::{Value, json};

const SPEECH: &str = "/api/v1/admin/modules/speech";

/// A throwaway minisign key standing in for the owner's release key.
struct Key(minisign::KeyPair);

impl Key {
    fn new() -> Self {
        Self(minisign::KeyPair::generate_unencrypted_keypair().unwrap())
    }

    fn roots(&self) -> TrustRoots {
        TrustRoots::new([ReleaseKey::parse(&self.0.pk.to_base64()).unwrap()], [])
    }

    /// The release file of `version` and its signature. The fake manager doesn't read its modules.
    fn release(&self, version: &str) -> (String, String) {
        let manifest = json!({
            "format": "loreforge-release", "formatVersion": 1, "product": "Loreforge",
            "version": version, "tag": format!("v{version}"), "publishedAt": 1_764_400_000_000_i64,
            "notes": "Ümläuts, too.", "runtime": version::RUNTIME, "requiresLauncher": 1,
            "sourcebooksContract": 1, "imageRequired": {"base": null, "rag": null},
            "assets": [{
                "target": "x86_64-linux-gnu", "variant": "base", "file": "loreforge.gz",
                "size": 20_000_000, "sha256": "0a".repeat(32),
                "binarySize": 60_000_000, "binarySha256": "0b".repeat(32),
            }],
            "keyEndorsements": [], "modules": [],
        });
        let manifest = serde_json::to_string_pretty(&manifest).unwrap();
        let comment = format!("loreforge-release {version}");
        let signature = minisign::sign(
            Some(&self.0.pk),
            &self.0.sk,
            manifest.as_bytes(),
            Some(&comment),
            None,
        )
        .unwrap()
        .to_string();
        (manifest, signature)
    }
}

/// GitHub's downloads: the files of the running version's release, or 404 for everything.
#[derive(Default)]
struct GitHub {
    files: Mutex<Option<(String, String)>>,
    fails: Mutex<bool>,
    seen: Mutex<Vec<String>>,
}

async fn github(State(github): State<Arc<GitHub>>, uri: Uri) -> Response {
    let path = uri.path().to_owned();
    github.seen.lock().unwrap().push(path.clone());
    if *github.fails.lock().unwrap() {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let folder = format!(
        "/BetterChipsai/Loreforge/releases/download/v{}/loreforge-release.json",
        version::current()
    );
    match (&*github.files.lock().unwrap(), path.strip_prefix(&folder)) {
        (Some((manifest, _)), Some("")) => manifest.clone().into_response(),
        (Some((_, signature)), Some(".minisig")) => signature.clone().into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

/// A server that has pages for `speech`, its fake manager, and a fake GitHub that has published the
/// running version.
struct World {
    setup: Setup,
    github: Arc<GitHub>,
    key: Key,
}

impl World {
    async fn new() -> Self {
        Self::with(&[]).await
    }

    async fn with(env: &[(&str, &str)]) -> Self {
        let setup = setup_with(false, env).await;
        let key = Key::new();
        let github_fake = Arc::new(GitHub::default());
        *github_fake.files.lock().unwrap() = Some(key.release(version::current()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = Router::new().fallback(github).with_state(github_fake.clone());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let source = ReleaseSource::serving(&format!("http://{address}"), key.roots()).unwrap();
        setup.app.state.updates.use_source(source);
        setup
            .app
            .state
            .installer()
            .unwrap()
            .set_follow_interval(Duration::from_millis(20));
        setup.app.state.installer().unwrap().add_listed("speech");
        *setup.fake.list.lock().unwrap() = Some(None);
        *setup.fake.brings.lock().unwrap() = vec![("speech".to_owned(), "1.0.0".to_owned())];
        Self {
            setup,
            github: github_fake,
            key,
        }
    }

    /// As after a start of the server.
    fn start(&self) {
        module_manager::follow(&self.setup.app.state);
    }

    fn asked_github(&self) -> usize {
        self.github.seen.lock().unwrap().len()
    }

    /// The module lists the manager was handed.
    fn handed_over(&self) -> Vec<Value> {
        self.setup
            .fake
            .calls_to(Method::PUT, "/v1/release")
            .into_iter()
            .map(|call| call.body.unwrap())
            .collect()
    }

    async fn installer(&self) -> Value {
        let path = format!("{SPEECH}/installer");
        let response = self.setup.app.get_as(&path, &self.setup.dm.cookie).await;
        assert_eq!(response.status(), StatusCode::OK);
        body_json(response).await
    }

    async fn post(&self, action: &str, body: Option<Value>) -> Response {
        let path = format!("{SPEECH}/{action}");
        self.setup
            .app
            .call(Method::POST, &path, Some(&self.setup.dm.cookie), body)
            .await
    }

    async fn check(&self) -> Value {
        let response = self.post("install-check", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        body_json(response).await
    }

    async fn row(&self) -> Option<String> {
        loreforge_server::repo::modules::find_state(&self.setup.app.db.reader, "speech")
            .await
            .unwrap()
    }

    /// The manager lists the module, `installed` in that version.
    async fn is_installed(&self, installed: &str, listed: &str) {
        *self.setup.fake.list.lock().unwrap() = Some(Some(version::current().to_owned()));
        self.setup.fake.set_for(
            "speech",
            listed_status("speech", "installed", Some(installed), listed),
        );
        self.setup.set_row_of("speech", "installed").await;
    }

    /// Puts the running version's signed file where an update from the app leaves it.
    fn installed_in_the_app(&self) -> (String, String) {
        let release = self.key.release(version::current());
        let folder = self
            .setup
            .app
            .state
            .config
            .data_dir
            .join("updates")
            .join(version::current());
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("release.json"), &release.0).unwrap();
        std::fs::write(folder.join("release.json.minisig"), &release.1).unwrap();
        release
    }
}

/// The listed modules this build has pages for.
fn own_modules() -> Vec<&'static str> {
    let mut own = vec!["assistant"];
    if cfg!(feature = "rag") {
        own.push("sourcebooks");
    }
    own.push("speech-to-text");
    own
}

#[tokio::test]
async fn a_server_shows_only_the_modules_it_has_pages_for() {
    let app = TestApp::new().await;
    let dm = app.setup_dm("gamemaster").await;
    let list = app.get_as("/api/v1/admin/modules", &dm.cookie).await;
    assert_eq!(list.status(), StatusCode::OK);
    let own = own_modules();
    assert_eq!(body_json(list).await, json!({"modules": own}));

    let world = World::new().await;
    let Setup { app, dm, fake, .. } = &world.setup;
    let list = app.get_as("/api/v1/admin/modules", &dm.cookie).await;
    let all = [own, vec!["speech"]].concat();
    assert_eq!(body_json(list).await, json!({"modules": all}));
    // Whatever the manager has: another key doesn't exist here, and it isn't asked.
    fake.set_for("lights", listed_status("lights", "not_installed", None, "1.0.0"));
    for (method, action) in [
        (Method::GET, "installer"),
        (Method::POST, "install-check"),
        (Method::POST, "install"),
        (Method::POST, "update"),
    ] {
        let path = format!("/api/v1/admin/modules/lights/{action}");
        let response = app.call(method, &path, Some(&dm.cookie), None).await;
        assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
    }
    assert!(fake.calls().iter().all(|call| !call.path.contains("lights")));
    assert!(!app.state.config.data_dir.join("lights.token").exists());
}

#[tokio::test]
async fn only_a_dm_in_their_own_view_gets_anything() {
    let world = World::new().await;
    let Setup {
        app,
        dm,
        player,
        fake,
        ..
    } = &world.setup;
    let removal = json!({"deleteLibrary": true, "deleteModels": true});
    let before = fake.calls().len();
    for (method, path, body) in [
        (Method::GET, "/api/v1/admin/modules".to_owned(), None),
        (Method::GET, format!("{SPEECH}/installer"), None),
        (Method::POST, format!("{SPEECH}/install-check"), None),
        (Method::POST, format!("{SPEECH}/install"), None),
        (Method::POST, format!("{SPEECH}/update"), None),
        (Method::POST, format!("{SPEECH}/uninstall"), Some(removal)),
    ] {
        let anonymous = app.call(method.clone(), &path, None, body.clone()).await;
        assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED, "{path}");
        let refused = app
            .call(method.clone(), &path, Some(&player.cookie), body.clone())
            .await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{path}");
        let viewing = app
            .call_viewing_as(method, &path, Some(&dm.cookie), &player.id.to_string(), body)
            .await;
        assert_eq!(viewing.status(), StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(fake.calls().len(), before);
    assert_eq!(world.asked_github(), 0);
    assert_eq!(world.row().await, None);
}

#[tokio::test]
async fn an_install_brings_the_signed_list_and_a_token_of_its_own() {
    let world = World::new().await;
    // Looking never asks GitHub: the manager has no list yet, and the card says so.
    assert_eq!(
        world.installer().await,
        json!({
            "reachable": true,
            "state": "notInstalled",
            "library": {"present": false, "hostFolder": false},
            "models": {"present": false, "hostFolder": false},
            "listed": {"updateAvailable": false, "trial": false, "listOutdated": true, "inUse": false},
        })
    );
    assert_eq!(world.asked_github(), 0);

    // The check fetches this version's signed file and hands it over byte for byte.
    let check = world.check().await;
    assert_eq!(check["version"], "1.0.0");
    assert_eq!(check["updateAvailable"], false);
    assert!(check.get("problem").is_none(), "{check}");
    assert_eq!(check["needs"]["enoughSpace"], true);
    let (manifest, signature) = world.github.files.lock().unwrap().clone().unwrap();
    assert_eq!(
        world.handed_over(),
        [json!({"manifest": manifest, "signature": signature})]
    );
    assert_eq!(world.asked_github(), 2);
    let view = world.installer().await;
    assert_eq!(view["listed"]["listOutdated"], false);
    assert_eq!(view["listed"]["listedVersion"], "1.0.0");
    // Once is enough.
    world.check().await;
    assert_eq!((world.asked_github(), world.handed_over().len()), (2, 1));

    let started = world.post("install", None).await;
    assert_eq!(started.status(), StatusCode::OK);
    assert_eq!(body_json(started).await["state"], "installing");
    assert_eq!(world.row().await.as_deref(), Some("installing"));
    let Setup { app, fake, .. } = &world.setup;
    let token = std::fs::read_to_string(app.state.config.data_dir.join("speech.token")).unwrap();
    let installs = fake.calls_to(Method::POST, "/modules/speech/install");
    assert_eq!(installs.len(), 1);
    assert_eq!(installs[0].body, Some(json!({"token": token.trim()})));
    assert_eq!(installs[0].bearer.as_deref(), Some(MANAGER_TOKEN));
    // The manager runs one job at a time, and nothing of the token shows.
    assert_error(
        world.setup.install_assistant().await,
        StatusCode::CONFLICT,
        "busy",
    )
    .await;
    assert_error(world.post("install", None).await, StatusCode::CONFLICT, "busy").await;
    assert!(!world.installer().await.to_string().contains(token.trim()));

    // Nobody looks: the follower settles the row when the job ends.
    fake.set_listed("speech", "installedVersion", json!("1.0.0"));
    fake.finish_for("speech", "installed", None);
    eventually("the row is settled", || async {
        world.row().await.as_deref() == Some("installed")
    })
    .await;
    let view = world.installer().await;
    assert_eq!(view["state"], "installed");
    assert_eq!(view["listed"]["installedVersion"], "1.0.0");
    assert_eq!(view["listed"]["inUse"], true);
}

#[tokio::test]
async fn a_failed_install_leaves_the_module_off() {
    let world = World::new().await;
    world.check().await;
    assert_eq!(world.post("install", None).await.status(), StatusCode::OK);
    world.setup.fake.finish_for(
        "speech",
        "failed",
        Some(json!({"code": "folder_unknown", "step": "check", "detail": ["MODULE_FOLDERS"]})),
    );
    let view = world.installer().await;
    assert_eq!(view["job"]["error"]["code"], "folderUnknown");
    assert_eq!(view["listed"]["inUse"], false);
    assert_eq!(world.row().await.as_deref(), Some("failed"));
}

#[tokio::test]
async fn an_update_keeps_the_token_and_a_rolled_back_one_keeps_the_module_on() {
    let world = World::new().await;
    world.is_installed("1.0.0", "1.1.0").await;
    let view = world.installer().await;
    assert_eq!(view["listed"]["updateAvailable"], true);
    let check = world.check().await;
    assert_eq!(
        (&check["version"], &check["updateAvailable"]),
        (&json!("1.1.0"), &json!(true))
    );

    let started = world.post("update", None).await;
    assert_eq!(started.status(), StatusCode::OK);
    let started = body_json(started).await;
    assert_eq!(
        (&started["state"], &started["job"]["action"]),
        (&json!("updating"), &json!("update"))
    );
    assert_eq!(world.row().await.as_deref(), Some("installing"));
    // The new version didn't start: the one before runs again, and Loreforge uses it.
    let fake = &world.setup.fake;
    fake.finish_for(
        "speech",
        "starting",
        Some(json!({"code": "update_rolled_back", "step": "start", "detail": ["exited"]})),
    );
    let view = world.installer().await;
    assert_eq!(view["job"]["error"]["code"], "updateRolledBack");
    assert_eq!(view["listed"]["inUse"], true);
    assert_eq!(world.row().await.as_deref(), Some("installed"));

    // The next try works, with the token of the first.
    assert_eq!(world.post("update", None).await.status(), StatusCode::OK);
    fake.set_listed("speech", "installedVersion", json!("1.1.0"));
    fake.set_listed("speech", "updateAvailable", json!(false));
    fake.finish_for("speech", "installed", None);
    assert_eq!(world.installer().await["listed"]["updateAvailable"], false);
    assert_eq!(world.row().await.as_deref(), Some("installed"));
    let updates = fake.calls_to(Method::POST, "/modules/speech/update");
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[0].body, updates[1].body);
    assert!(updates[0].body.as_ref().unwrap()["token"].is_string());

    // One that couldn't be brought back is off.
    assert_eq!(world.post("update", None).await.status(), StatusCode::OK);
    fake.finish_for(
        "speech",
        "failed",
        Some(json!({"code": "rollback_failed", "step": "start", "detail": []})),
    );
    assert_eq!(world.installer().await["job"]["error"]["code"], "rollbackFailed");
    assert_eq!(world.row().await.as_deref(), Some("failed"));
}

#[tokio::test]
async fn an_uninstall_deletes_only_what_was_asked_for() {
    let world = World::new().await;
    world.is_installed("1.0.0", "1.0.0").await;
    let response = world
        .post(
            "uninstall",
            Some(json!({"deleteLibrary": false, "deleteModels": true})),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_json(response).await["state"], "uninstalling");
    assert_eq!(world.row().await.as_deref(), Some("uninstalling"));
    let fake = &world.setup.fake;
    let calls = fake.calls_to(Method::POST, "/modules/speech/uninstall");
    assert_eq!(
        calls[0].body,
        Some(json!({"deleteLibrary": false, "deleteModels": true}))
    );

    // It is gone, and no list names it any more: the manager doesn't know it.
    fake.statuses.lock().unwrap().remove("speech");
    eventually("the row is settled", || async {
        world.row().await.as_deref() == Some("not_installed")
    })
    .await;
    let view = world.installer().await;
    assert_eq!(
        (&view["state"], &view["listed"]["problem"]),
        (&json!("notInstalled"), &json!("notListed"))
    );
    let missing = world
        .post("uninstall", Some(json!({"deleteLibrary": false})))
        .await;
    assert_eq!(missing.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn what_the_manager_refuses_to_start_changes_no_row() {
    let world = World::new().await;
    // The manager has no list yet, so it doesn't know the module.
    for action in ["install", "update"] {
        let response = world.post(action, None).await;
        assert_error(response, StatusCode::CONFLICT, "module_not_available").await;
    }
    *world.setup.fake.busy.lock().unwrap() = true;
    assert_error(world.post("install", None).await, StatusCode::CONFLICT, "busy").await;
    assert_eq!(world.row().await, None);
}

#[tokio::test]
async fn the_check_says_why_a_module_cannot_be_installed() {
    // `UPDATE_CHECK=off`: GitHub is never asked.
    let world = World::with(&[("UPDATE_CHECK", "off")]).await;
    assert_eq!(
        world.check().await,
        json!({"problem": "checksOff", "updateAvailable": false})
    );
    assert_eq!(world.asked_github(), 0);

    // This Loreforge was never published.
    let world = World::new().await;
    *world.github.files.lock().unwrap() = None;
    assert_eq!(world.check().await["problem"], "noRelease");

    // It was, without the module.
    let world = World::new().await;
    world.setup.fake.brings.lock().unwrap().clear();
    assert_eq!(world.check().await["problem"], "notListed");
    assert_eq!(world.installer().await["listed"]["problem"], "notListed");

    // The manager can't run it here.
    let world = World::new().await;
    world.check().await;
    for (code, problem) in [
        ("no_image", "noImage"),
        ("manager_too_old", "managerTooOld"),
        ("something_new", "other"),
    ] {
        world.setup.fake.set_listed("speech", "problem", json!(code));
        assert_eq!(world.check().await["problem"], problem);
        assert_eq!(world.installer().await["listed"]["problem"], problem);
    }

    // The manager is from before there were lists.
    let world = World::new().await;
    *world.setup.fake.list.lock().unwrap() = None;
    assert_eq!(world.check().await["problem"], "managerTooOld");
    assert_eq!(world.installer().await["listed"]["problem"], "managerTooOld");
    assert_eq!(world.asked_github(), 0);
    assert_eq!(world.handed_over().len(), 0);
}

#[tokio::test]
async fn a_list_that_cannot_be_had_or_trusted_is_an_error() {
    let world = World::new().await;
    *world.github.fails.lock().unwrap() = true;
    let response = world.post("install-check", None).await;
    assert_error(
        response,
        StatusCode::SERVICE_UNAVAILABLE,
        "module_list_unavailable",
    )
    .await;

    // Signed by another key, or the file of another release: nothing is handed over.
    *world.github.fails.lock().unwrap() = false;
    for release in [Key::new().release(version::current()), world.key.release("0.0.9")] {
        *world.github.files.lock().unwrap() = Some(release);
        let response = world.post("install-check", None).await;
        assert_error(response, StatusCode::BAD_GATEWAY, "module_list_invalid").await;
    }
    assert_eq!(world.handed_over().len(), 0);

    // The manager checks for itself.
    *world.github.files.lock().unwrap() = Some(world.key.release(version::current()));
    let fake = &world.setup.fake;
    *fake.refuses_list.lock().unwrap() = Some((StatusCode::UNPROCESSABLE_ENTITY, "release_invalid"));
    let response = world.post("install-check", None).await;
    assert_error(response, StatusCode::BAD_GATEWAY, "module_list_invalid").await;
}

#[tokio::test]
async fn a_version_installed_in_the_app_hands_its_list_over_at_the_start() {
    let world = World::with(&[("UPDATE_CHECK", "off")]).await;
    let (manifest, signature) = world.installed_in_the_app();
    let layout = Layout::new(&world.setup.app.state.config.data_dir);
    let running = ReleaseVersion::parse(version::current()).unwrap();
    // Not while the update is on trial: it may be rolled back, and the manager never goes back.
    let on_trial = LaunchState {
        trial: Some(Trial {
            version: running,
            from: None,
            attempts: 1,
            deadline_secs: 600,
            started_at: 1,
        }),
        ..LaunchState::default()
    };
    launch_state::write(&layout, &on_trial).unwrap();
    world.start();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(world.handed_over().len(), 0);

    launch_state::write(&layout, &LaunchState::default()).unwrap();
    eventually("the list is handed over", || async {
        !world.handed_over().is_empty()
    })
    .await;
    assert_eq!(
        world.handed_over(),
        [json!({"manifest": manifest, "signature": signature})]
    );
    // The check needs nothing more, although it may not ask GitHub.
    assert_eq!(world.check().await["version"], "1.0.0");
    assert_eq!(world.asked_github(), 0);
}

#[tokio::test]
async fn a_version_from_the_image_asks_nobody_at_the_start() {
    let world = World::new().await;
    world.start();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(world.asked_github(), 0);
    assert_eq!(world.handed_over().len(), 0);
}

#[tokio::test]
async fn a_manager_with_a_newer_list_keeps_it() {
    let world = World::new().await;
    world.is_installed("2.0.0", "2.0.0").await;
    *world.setup.fake.list.lock().unwrap() = Some(Some("99.0.0".to_owned()));
    assert!(world.check().await.get("problem").is_none());
    assert_eq!(world.installer().await["listed"]["listOutdated"], false);
    assert_eq!((world.asked_github(), world.handed_over().len()), (0, 0));
}

#[tokio::test]
async fn a_module_being_tried_needs_no_list() {
    let world = World::with(&[("UPDATE_CHECK", "off")]).await;
    let fake = &world.setup.fake;
    fake.set_for("speech", listed_status("speech", "not_installed", None, "0.0.1"));
    fake.set_listed("speech", "trial", json!(true));
    let view = world.installer().await;
    assert_eq!(view["listed"]["trial"], true);
    assert_eq!(view["listed"]["listOutdated"], false);
    let check = world.check().await;
    assert_eq!(check["version"], "0.0.1");
    assert!(check.get("needs").is_some(), "{check}");
    assert_eq!(world.post("install", None).await.status(), StatusCode::OK);
    assert_eq!((world.asked_github(), world.handed_over().len()), (0, 0));
}

/// The manager puts Loreforge's container, which an upgrade replaced, on the module's network again
/// when it is asked about the module.
#[tokio::test]
async fn the_manager_is_asked_once_about_an_installed_module_at_the_start() {
    let world = World::new().await;
    world.is_installed("1.0.0", "1.0.0").await;
    world.start();
    let asked = || world.setup.fake.calls_to(Method::GET, "/modules/speech").len();
    eventually("the manager is asked", || async { asked() > 0 }).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(asked(), 1);
}

/// The data folder is new, or an older backup: the module runs, but not with this Loreforge's
/// token.
#[tokio::test]
async fn a_module_loreforge_does_not_use_says_so() {
    let world = World::new().await;
    world.is_installed("1.0.0", "1.0.0").await;
    world.setup.set_row_of("speech", "not_installed").await;
    let view = world.installer().await;
    assert_eq!(
        (&view["state"], &view["listed"]["inUse"]),
        (&json!("installed"), &json!(false))
    );
}
