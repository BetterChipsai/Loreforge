//! Instance administration (SPEC Â§10 admin, Â§12 M8): the settings view, backups and their
//! restore, and the full export. All of it is the DM's alone.

#![allow(clippy::unwrap_used)]

mod common;

use std::io::{Cursor, Read};

use axum::http::{Method, StatusCode};
use common::{
    PASSWORD, TestApp, World, assert_error, body_bytes, body_json, doc, everyone, header, only, paragraph,
    secret,
};
use loreforge_server::backup;
use loreforge_server::config::DATABASE_FILE;
use loreforge_server::db::Db;
use loreforge_server::export::{EXCLUDED, EXPORTED};
use serde_json::{Value, json};
use uuid::Uuid;

const ENDPOINTS: [&str; 3] = [
    "/api/v1/admin/instance",
    "/api/v1/admin/backup",
    "/api/v1/admin/export",
];

/// A small campaign with a secret, an image and a tiled map with an area.
async fn campaign(world: &World) -> (Uuid, Uuid, Uuid) {
    let universe = world.universe("Aldermoor", everyone()).await;
    let page = world
        .page(
            universe,
            "The lighthouse",
            everyone(),
            doc(vec![
                paragraph("Its lamp burns all night."),
                secret(only(&[world.a.id]), "The keeper hides the key."),
            ]),
            None,
        )
        .await;
    let image = world.image("keeper.png", 3).await;
    let map = world.map(universe, "The coast", everyone()).await;
    world.map_image(map, 5_000, 300, 7).await;
    world
        .map_part(
            map,
            "areas",
            json!({"shape": {"kind": "rectangle", "x": 100, "y": 50, "width": 200, "height": 120},
                   "label": "The shoals"}),
        )
        .await;
    (page, image, map)
}

#[tokio::test]
async fn only_the_dm_reaches_the_admin_endpoints() {
    let world = World::new().await;
    for uri in ENDPOINTS {
        assert_error(
            world.app.get(uri).await,
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
        )
        .await;
        for player in [&world.a, &world.b] {
            assert_error(
                world.app.get_as(uri, &player.cookie).await,
                StatusCode::FORBIDDEN,
                "forbidden",
            )
            .await;
        }
        // Viewing as a player, the DM gets exactly what the player would.
        let viewing_as = world
            .app
            .call_viewing_as(
                Method::GET,
                uri,
                Some(&world.dm.cookie),
                &world.a.id.to_string(),
                None,
            )
            .await;
        assert_error(viewing_as, StatusCode::FORBIDDEN, "forbidden").await;
    }
}

#[tokio::test]
async fn the_settings_view_shows_the_configuration_and_the_size_of_the_campaign() {
    let world = World::new().await;
    campaign(&world).await;
    let response = world.app.get_as("/api/v1/admin/instance", &world.dm.cookie).await;
    assert_eq!(response.status(), StatusCode::OK);
    let view = body_json(response).await;
    assert_eq!(view["publicUrl"], "http://localhost:8080");
    assert_eq!(view["tls"], false);
    assert_eq!(view["maxUploadMb"], 20);
    assert_eq!(view["maxMapUploadMb"], 200);
    assert_eq!(view["sessionTtlDays"], 30);
    assert_eq!(view["updateCheck"], "manual");
    assert_eq!(view["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        view["counts"],
        json!({"dms": 1, "players": 2, "deactivated": 0, "universes": 1, "pages": 1, "maps": 1, "assets": 1})
    );
    let storage = &view["storage"];
    for part in ["databaseBytes", "assetsBytes", "mapsBytes"] {
        assert!(storage[part].as_u64().unwrap() > 0, "{part} is counted");
    }
}

fn entries(archive: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut tar = tar::Archive::new(Cursor::new(archive));
    tar.entries()
        .unwrap()
        .map(|entry| {
            let mut entry = entry.unwrap();
            let path = entry.path().unwrap().to_string_lossy().replace('\\', "/");
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            (path, bytes)
        })
        .collect()
}

#[tokio::test]
async fn a_downloaded_backup_restores_into_an_identical_instance() {
    let world = World::new().await;
    let (page, image, map) = campaign(&world).await;
    let page_before = world.view(page, &world.a.cookie).await.unwrap();
    let image_before = body_bytes(
        world
            .app
            .get_as(&format!("/api/v1/assets/{image}/display"), &world.dm.cookie)
            .await,
    )
    .await;
    let map_before = world.map_view(map, &world.dm.cookie).await.unwrap();
    // An invite still open when the backup is made (and perhaps revoked since).
    let invite = world
        .app
        .post("/api/v1/invites", Some(&world.dm.cookie), json!({}))
        .await;
    assert_eq!(invite.status(), StatusCode::CREATED);
    let invite = common::invite_token(&body_json(invite).await);

    let response = world.app.get_as("/api/v1/admin/backup", &world.dm.cookie).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, "content-type"), Some("application/x-tar"));
    assert_eq!(header(&response, "cache-control"), Some("no-store"));
    let disposition = header(&response, "content-disposition").unwrap().to_owned();
    assert!(
        disposition.starts_with("attachment; filename=\"loreforge-backup-")
            && disposition.ends_with(".tar\""),
        "{disposition}"
    );
    let archive = body_bytes(response).await;
    let names: Vec<String> = entries(&archive).into_iter().map(|(name, _)| name).collect();
    assert_eq!(names[0], backup::MANIFEST_FILE);
    assert_eq!(names[1], DATABASE_FILE);
    assert!(
        names
            .iter()
            .any(|name| name.starts_with(&format!("assets/{image}/")))
    );
    assert!(
        names.iter().any(|name| name.contains("/tiles/")),
        "the map's tiles are in the backup"
    );

    // Restore into a fresh data directory and boot a server on it.
    let target = tempfile::tempdir().unwrap();
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), &archive).unwrap();
    let manifest = backup::restore(file.path(), target.path()).await.unwrap();
    assert_eq!(manifest.version, env!("CARGO_PKG_VERSION"));
    assert_eq!((manifest.assets, manifest.map_images), (1, 1));

    let restored = TestApp::with_env(&[("DATA_DIR", target.path().to_str().unwrap())]).await;
    // Every session ended: the old cookie no longer works, signing in again does.
    assert_eq!(
        restored.get_as("/api/v1/auth/me", &world.a.cookie).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let a = common::Actor::from_sign_in(restored.login("player-a", PASSWORD).await, "player-a").await;
    let dm = common::Actor::from_sign_in(restored.login("gamemaster", PASSWORD).await, "gamemaster").await;
    // Invite links from before the backup are void too: one revoked after it must stay revoked.
    let listed = body_json(restored.get_as("/api/v1/invites", &dm.cookie).await).await;
    assert_eq!(listed, json!([]));
    assert_error(
        restored
            .post(
                "/api/v1/invites/accept",
                None,
                json!({
                    "token": invite,
                    "username": "latecomer",
                    "displayName": "Latecomer",
                    "password": PASSWORD,
                }),
            )
            .await,
        StatusCode::BAD_REQUEST,
        "invite_invalid",
    )
    .await;
    let page_after = body_json(restored.get_as(&format!("/api/v1/pages/{page}"), &a.cookie).await).await;
    assert_eq!(page_after, page_before);
    let image_after = body_bytes(
        restored
            .get_as(&format!("/api/v1/assets/{image}/display"), &dm.cookie)
            .await,
    )
    .await;
    assert_eq!(image_after, image_before);
    let map_after = body_json(restored.get_as(&format!("/api/v1/maps/{map}"), &dm.cookie).await).await;
    assert_eq!(map_after, map_before);
    let tiled = &map_after["image"];
    assert_eq!(tiled["tiled"], true);
    let tile = format!("/api/v1/map-images/{}/tiles/0/0/0", tiled["id"].as_str().unwrap());
    let tile_response = restored.get_as(&tile, &dm.cookie).await;
    assert_eq!(tile_response.status(), StatusCode::OK, "{tile}");
}

#[tokio::test]
async fn the_command_line_backup_matches_and_refuses_to_overwrite() {
    let world = World::new().await;
    campaign(&world).await;
    let data_dir = world.app.state.config.data_dir.clone();
    let out = tempfile::tempdir().unwrap();
    let target = out.path().join("nightly.tar");
    let config = world.app.state.config.as_ref().clone();
    loreforge_server::commands::backup(
        config.clone(),
        loreforge_server::cli::BackupArgs {
            output: Some(target.clone()),
        },
    )
    .await
    .unwrap();
    let names: Vec<String> = entries(&std::fs::read(&target).unwrap())
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert!(names.contains(&DATABASE_FILE.to_owned()));
    let again = loreforge_server::commands::backup(
        config.clone(),
        loreforge_server::cli::BackupArgs {
            output: Some(target.clone()),
        },
    )
    .await;
    let refused = again.unwrap_err().to_string();
    assert!(
        refused.starts_with(&format!("Could not save the backup as {}: ", target.display())),
        "{refused}"
    );

    // Without --output, the archive goes to DATA_DIR/backups, and nothing else is left behind.
    loreforge_server::commands::backup(config, loreforge_server::cli::BackupArgs { output: None })
        .await
        .unwrap();
    let saved: Vec<_> = std::fs::read_dir(data_dir.join("backups"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(saved.len(), 1);
    assert!(saved[0].starts_with("loreforge-backup-") && saved[0].ends_with(".tar"));
    let leftovers: Vec<_> = std::fs::read_dir(&data_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| {
            name.starts_with('.')
                && name != backup::IN_USE_FILE
                && name != loreforge_server::update::command_lock::LOCK_FILE
        })
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

/// What sits in a data directory besides the instance: saved backups, installed updates and the
/// server's lock file. None of it is campaign data.
const OUTSIDE: &[u8] = b"SENTINEL-OUTSIDE-THE-INSTANCE ";

/// The storage numbers of Admin → Settings: database, assets and maps, in bytes.
async fn storage_of(world: &World) -> (u64, u64, u64) {
    let response = world.app.get_as("/api/v1/admin/instance", &world.dm.cookie).await;
    assert_eq!(response.status(), StatusCode::OK);
    let view = body_json(response).await;
    let part = |name: &str| view["storage"][name].as_u64().unwrap();
    (part("databaseBytes"), part("assetsBytes"), part("mapsBytes"))
}

fn holds_outside(bytes: &[u8]) -> bool {
    bytes.windows(OUTSIDE.len()).any(|window| window == OUTSIDE)
}

#[tokio::test]
async fn saved_backups_installed_updates_and_the_lock_stay_out_of_backups_exports_and_storage() {
    let world = World::new().await;
    campaign(&world).await;
    let data_dir = world.app.state.config.data_dir.clone();
    let before = storage_of(&world).await;

    // Each 2 MiB, so any of them counted would show.
    let filler: Vec<u8> = OUTSIDE.iter().copied().cycle().take(2 << 20).collect();
    let planted = [
        ".serve.lock",
        backup::IN_USE_FILE,
        loreforge_server::update::command_lock::LOCK_FILE,
        "updates/9.9.9/loreforge",
        "updates/9.9.9/rollback.db",
        "updates/.staging-9.9.9-abc123/loreforge",
        "backups/loreforge-pre-update-0.1.0-20260101-000000.tar",
        "backups/loreforge-backup-20260101-000000.tar",
        // The Discord recorder's (ADR-165).
        "discord-recorder.json",
        "recordings/0193f0c2a8e77d10b5c1e0a1b2c3d4e5/1.ogg",
    ];
    for path in planted {
        let path = data_dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, &filler).unwrap();
    }
    // The launcher's state, readable (with no trial pending, or the command below would wait for
    // it), and with the marker in a key nobody reads.
    let marker: String = String::from_utf8(OUTSIDE.to_vec()).unwrap().repeat(1000);
    std::fs::write(
        data_dir.join("updates/launch.json"),
        serde_json::to_vec(&serde_json::json!({ "format": 1, "padding": marker })).unwrap(),
    )
    .unwrap();
    // And a real backup saved where `loreforge backup` saves them.
    let config = world.app.state.config.as_ref().clone();
    loreforge_server::commands::backup(config, loreforge_server::cli::BackupArgs { output: None })
        .await
        .unwrap();

    let after = storage_of(&world).await;
    assert_eq!((after.1, after.2), (before.1, before.2), "assets and maps");
    assert!(
        after.0 < before.0 + (1 << 20),
        "the database's size counts only the database: {} then {}",
        before.0,
        after.0
    );

    let downloaded = body_bytes(world.app.get_as("/api/v1/admin/backup", &world.dm.cookie).await).await;
    let saved = std::fs::read_dir(data_dir.join("backups"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| !std::fs::read(path).unwrap().starts_with(OUTSIDE))
        .unwrap();
    for (made_by, archive) in [
        ("download", downloaded),
        ("command", std::fs::read(saved).unwrap()),
    ] {
        for (name, bytes) in entries(&archive) {
            let top = name.split('/').next().unwrap();
            assert!(
                [backup::MANIFEST_FILE, DATABASE_FILE, "assets", "maps"].contains(&top),
                "{made_by}: {name} is in the backup"
            );
            assert!(!holds_outside(&bytes), "{made_by}: {name} holds a planted file");
        }
    }

    let export = body_bytes(world.app.get_as("/api/v1/admin/export", &world.dm.cookie).await).await;
    assert!(!holds_outside(&export), "the export holds a planted file");
}

#[tokio::test]
async fn a_backup_file_is_saved_whole_under_a_new_plain_name() {
    let world = World::new().await;
    campaign(&world).await;
    let data_dir = world.app.state.config.data_dir.clone();
    let out = tempfile::tempdir().unwrap();
    let dir = out.path().join("saved");
    let files = |dir: &std::path::Path| -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };

    // The name comes from the finished backup's manifest; the directory is made on the way.
    let path = backup::write_new_file(&world.app.db, &data_dir, &dir, |made| {
        assert_eq!(made.version, env!("CARGO_PKG_VERSION"));
        backup::pre_update_file_name(made, "0.1.0")
    })
    .await
    .unwrap();
    let name = path.file_name().unwrap().to_str().unwrap().to_owned();
    assert_eq!(path, dir.join(&name));
    assert!(
        name.starts_with("loreforge-pre-update-0.1.0-") && name.ends_with(".tar"),
        "{name}"
    );
    assert_eq!(files(&dir), std::slice::from_ref(&name));
    let names: Vec<String> = entries(&std::fs::read(&path).unwrap())
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names[..2], [backup::MANIFEST_FILE, DATABASE_FILE]);

    // A taken name is never overwritten, and only a plain file name in `dir` is accepted.
    let taken = std::fs::read(&path).unwrap();
    let err = backup::write_new_file(&world.app.db, &data_dir, &dir, |_| name.clone())
        .await
        .unwrap_err();
    assert!(matches!(err, backup::BackupError::Save { .. }), "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), taken);
    for bad in ["../escaped.tar", "sub/inner.tar", "..", ""] {
        let err = backup::write_new_file(&world.app.db, &data_dir, &dir, |_| bad)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("isn't a file name"), "{bad:?}: {err}");
    }
    assert!(!out.path().join("escaped.tar").exists());
    // Every refused attempt took its partial file with it.
    assert_eq!(files(&dir), [name]);
}

/// A starting server clears what crashed backups left behind only while no backup runs: every
/// backup holds `DATA_DIR/.backup.lock` (shared) from before its first file exists, and waits
/// while a start holds it alone.
#[tokio::test]
async fn backups_wait_while_a_starting_server_clears_leftovers() {
    let world = World::new().await;
    campaign(&world).await;
    let data_dir = world.app.state.config.data_dir.clone();
    let clearing = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(data_dir.join(backup::IN_USE_FILE))
        .unwrap();
    clearing.try_lock().unwrap();

    let out = tempfile::tempdir().unwrap();
    let dir = out.path().join("saved");
    let saving = {
        let (db, data_dir, dir) = (world.app.db.clone(), data_dir.clone(), dir.clone());
        tokio::spawn(async move { backup::write_new_file(&db, &data_dir, &dir, backup::file_name).await })
    };
    let downloading = {
        let (db, data_dir) = (world.app.db.clone(), data_dir.clone());
        let file = tempfile::tempfile().unwrap();
        tokio::spawn(async move { backup::create(&db, &data_dir, file).await.map(drop) })
    };
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!saving.is_finished() && !downloading.is_finished(), "both wait");
    assert!(!dir.exists(), "no partial file yet");
    let scratch: Vec<_> = std::fs::read_dir(&data_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".backup-"))
        .collect();
    assert!(scratch.is_empty(), "no scratch directory yet: {scratch:?}");

    clearing.unlock().unwrap();
    let saved = saving.await.unwrap().unwrap();
    assert!(saved.is_file());
    downloading.await.unwrap().unwrap();
}

/// One entry of a hand-made archive: its raw name, type and contents.
type Entry<'a> = (&'a str, tar::EntryType, &'a [u8]);

fn archive_with(entries: &[Entry<'_>]) -> tempfile::NamedTempFile {
    let file = tempfile::NamedTempFile::new().unwrap();
    let mut tar = tar::Builder::new(file.reopen().unwrap());
    for (path, kind, bytes) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(*kind);
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        if *kind == tar::EntryType::Symlink {
            header.set_link_name("/etc/passwd").unwrap();
        }
        // `append_data` refuses `..`; write the raw name, as a hostile archive would.
        let name = header.as_old_mut().name.as_mut();
        name[..path.len()].copy_from_slice(path.as_bytes());
        header.set_cksum();
        tar.append(&header, *bytes).unwrap();
    }
    tar.finish().unwrap();
    file
}

fn manifest_json() -> Vec<u8> {
    serde_json::to_vec(&json!({
        "format": "backup", "formatVersion": 1, "product": "Loreforge", "version": "0.0.0",
        "createdAt": 0, "assets": 0, "mapImages": 0
    }))
    .unwrap()
}

#[tokio::test]
async fn a_restore_rejects_hostile_or_foreign_archives_and_writes_nothing() {
    let manifest = manifest_json();
    let cases: Vec<(&str, Vec<Entry<'_>>)> = vec![
        (
            "a path outside the data directory",
            vec![
                (backup::MANIFEST_FILE, tar::EntryType::Regular, &manifest),
                ("assets/../../escaped.txt", tar::EntryType::Regular, b"x"),
            ],
        ),
        (
            "a link",
            vec![
                (backup::MANIFEST_FILE, tar::EntryType::Regular, &manifest),
                ("assets/link", tar::EntryType::Symlink, b""),
            ],
        ),
        (
            "an unexpected file",
            vec![
                (backup::MANIFEST_FILE, tar::EntryType::Regular, &manifest),
                ("config.toml", tar::EntryType::Regular, b"x"),
            ],
        ),
        (
            "no manifest or database",
            vec![("assets/a/display.jpg", tar::EntryType::Regular, b"x")],
        ),
        (
            "an unknown format",
            vec![
                (
                    backup::MANIFEST_FILE,
                    tar::EntryType::Regular,
                    br#"{"format":"other"}"#,
                ),
                (DATABASE_FILE, tar::EntryType::Regular, b"x"),
            ],
        ),
    ];
    for (case, entries) in cases {
        let parent = tempfile::tempdir().unwrap();
        let data_dir = parent.path().join("data");
        let archive = archive_with(&entries);
        let err = backup::restore(archive.path(), &data_dir).await.unwrap_err();
        assert!(err.to_string().contains("isn't a backup"), "{case}: {err}");
        assert!(!parent.path().join("escaped.txt").exists(), "{case}");
        assert!(!data_dir.join(DATABASE_FILE).exists(), "{case}");
        let left: Vec<_> = std::fs::read_dir(&data_dir).unwrap().collect();
        assert!(left.is_empty(), "{case}: the scratch directory is gone");
    }
}

#[tokio::test]
async fn a_restore_never_overwrites_an_instance() {
    let world = World::new().await;
    let response = world.app.get_as("/api/v1/admin/backup", &world.dm.cookie).await;
    let archive = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(archive.path(), body_bytes(response).await).unwrap();
    let err = backup::restore(archive.path(), &world.app.state.config.data_dir)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("already holds an instance"), "{err}");
}

/// An `updates/` left behind (by deleting the database, `assets/` and `maps/` by hand) may name an
/// installed update, which the launcher would then start on the restored data instead of the
/// version that restores it: such a directory isn't empty.
#[tokio::test]
async fn a_restore_needs_the_installed_updates_gone_too() {
    let world = World::new().await;
    let response = world.app.get_as("/api/v1/admin/backup", &world.dm.cookie).await;
    let archive = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(archive.path(), body_bytes(response).await).unwrap();
    let parent = tempfile::tempdir().unwrap();
    let data_dir = parent.path().join("data");
    std::fs::create_dir_all(data_dir.join("updates/0.9.0")).unwrap();
    std::fs::write(
        data_dir.join("updates/launch.json"),
        br#"{"format": 1, "active": "0.9.0"}"#,
    )
    .unwrap();

    let err = backup::restore(archive.path(), &data_dir).await.unwrap_err();
    assert!(err.to_string().contains("already holds an instance"), "{err}");
    assert!(err.to_string().contains("updates/"), "{err}");
    assert!(!data_dir.join(DATABASE_FILE).exists());

    // With `updates/` gone it goes ahead.
    std::fs::remove_dir_all(data_dir.join("updates")).unwrap();
    backup::restore(archive.path(), &data_dir).await.unwrap();
    assert!(data_dir.join(DATABASE_FILE).is_file());
}

/// A backup a newer version made may hold data in a form this version doesn't know, also when no
/// migration says so.
#[tokio::test]
async fn a_backup_made_by_a_newer_version_is_refused() {
    let world = World::new().await;
    let response = world.app.get_as("/api/v1/admin/backup", &world.dm.cookie).await;
    let original = body_bytes(response).await;
    // The same backup, as version 99.0.0 would have written it.
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut tar = tar::Archive::new(Cursor::new(&original[..]));
    for entry in tar.entries().unwrap() {
        let mut entry = entry.unwrap();
        let path = entry.path().unwrap().to_string_lossy().into_owned();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        if path == backup::MANIFEST_FILE {
            let mut manifest: Value = serde_json::from_slice(&bytes).unwrap();
            manifest["version"] = json!("99.0.0");
            bytes = serde_json::to_vec(&manifest).unwrap();
        }
        if entry.header().entry_type() == tar::EntryType::Regular {
            entries.push((path, bytes));
        }
    }
    let archive = tempfile::NamedTempFile::new().unwrap();
    let mut builder = tar::Builder::new(archive.reopen().unwrap());
    for (path, bytes) in &entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        builder.append_data(&mut header, path, &bytes[..]).unwrap();
    }
    builder.finish().unwrap();

    let parent = tempfile::tempdir().unwrap();
    let data_dir = parent.path().join("data");
    let err = backup::restore(archive.path(), &data_dir).await.unwrap_err();
    assert!(
        err.to_string().contains("made by version 99.0.0, which is newer"),
        "{err}"
    );
    assert!(!data_dir.join(DATABASE_FILE).exists());
    let left: Vec<_> = std::fs::read_dir(&data_dir).unwrap().collect();
    assert!(left.is_empty(), "the scratch directory is gone: {left:?}");
}

#[tokio::test]
async fn one_backup_or_export_at_a_time() {
    let world = World::new().await;
    let permit = world
        .app
        .state
        .admin_downloads
        .clone()
        .try_acquire_owned()
        .unwrap();
    for uri in ["/api/v1/admin/backup", "/api/v1/admin/export"] {
        assert_error(
            world.app.get_as(uri, &world.dm.cookie).await,
            StatusCode::CONFLICT,
            "download_in_progress",
        )
        .await;
    }
    drop(permit);
    let response = world.app.get_as("/api/v1/admin/export", &world.dm.cookie).await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn backups_and_exports_are_never_started_by_another_site() {
    // A link on another site would send the Lax session cookie with a top-level navigation.
    let world = World::new().await;
    let request = |uri: &str, site: Option<&str>| {
        let mut request = axum::http::Request::get(uri).header("cookie", &world.dm.cookie);
        if let Some(site) = site {
            request = request.header("sec-fetch-site", site);
        }
        request.body(axum::body::Body::empty()).unwrap()
    };
    for uri in ["/api/v1/admin/backup", "/api/v1/admin/export"] {
        for site in ["cross-site", "same-site"] {
            assert_error(
                world.app.send(request(uri, Some(site))).await,
                StatusCode::FORBIDDEN,
                "csrf_rejected",
            )
            .await;
        }
        // The app's own links, a typed address, and clients that don't send the header.
        for site in [Some("same-origin"), Some("none"), None] {
            let response = world.app.send(request(uri, site)).await;
            assert_eq!(response.status(), StatusCode::OK, "{uri} {site:?}");
            // Reading the body to its end lets go of the one download slot.
            body_bytes(response).await;
        }
    }
}

#[tokio::test]
async fn the_export_holds_the_content_but_no_credentials() {
    let world = World::new().await;
    let (page, image, map) = campaign(&world).await;
    let response = world.app.get_as("/api/v1/admin/export", &world.dm.cookie).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, "content-type"), Some("application/json"));
    assert!(
        header(&response, "content-disposition")
            .unwrap()
            .starts_with("attachment; filename=\"loreforge-export-")
    );
    let text = String::from_utf8(body_bytes(response).await).unwrap();
    let export: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(export["format"], "export");
    assert_eq!(export["formatVersion"], 1);
    let tables = export["tables"].as_object().unwrap();
    let names: Vec<&str> = tables.keys().map(String::as_str).collect();
    assert_eq!(names.len(), EXPORTED.len());

    let pages = tables["pages"].as_array().unwrap();
    let stored = pages.iter().find(|row| row["id"] == json!(page)).unwrap();
    assert_eq!(stored["title"], "The lighthouse");
    // Rich text stays JSON, with the secret block and its audience.
    assert_eq!(stored["body"]["content"][1]["type"], "secretBlock");
    assert_eq!(stored["audienceKind"], "all");
    assert!(
        tables["assets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == json!(image))
    );
    assert!(
        tables["maps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == json!(map))
    );
    // An area's shape is JSON too.
    let area = tables["mapAreas"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["mapId"] == json!(map))
        .unwrap();
    assert_eq!(area["label"], "The shoals");
    assert_eq!(
        area["shape"],
        json!({"kind": "rectangle", "x": 100.0, "y": 50.0, "width": 200.0, "height": 120.0})
    );
    assert_eq!(area["audienceKind"], "dm");
    let users = tables["users"].as_array().unwrap();
    assert_eq!(users.len(), 3);
    assert!(users[0].get("lastSeenAt").is_none());

    for absent in [
        "passwordHash",
        "tokenHash",
        "sessions",
        "invites",
        "passwordResets",
        "$argon2",
    ] {
        assert!(!text.contains(absent), "{absent} is not exported");
    }
}

/// For each exported table, read from the schema: the columns neither of its lists names
/// (`unlisted`), and the names its lists hold that the schema doesn't have, or that are listed
/// twice (`stale`). Both as `table.column`.
async fn column_drift(db: &Db) -> (Vec<String>, Vec<String>) {
    let mut unlisted = Vec::new();
    let mut stale = Vec::new();
    for table in EXPORTED {
        let schema: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info(?)")
            .bind(table.name)
            .fetch_all(&db.reader)
            .await
            .unwrap();
        assert!(!schema.is_empty(), "table {} is not in the schema", table.name);
        let listed: Vec<&str> = table.columns.iter().chain(table.skipped).copied().collect();
        for column in &schema {
            if !listed.contains(&column.as_str()) {
                unlisted.push(format!("{}.{column}", table.name));
            }
        }
        for name in &listed {
            let twice = listed.iter().filter(|other| *other == name).count() > 1;
            if twice || !schema.iter().any(|column| column == name) {
                stale.push(format!("{}.{name}", table.name));
            }
        }
    }
    (unlisted, stale)
}

#[tokio::test]
async fn every_column_of_an_exported_table_is_either_exported_or_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
    let (unlisted, stale) = column_drift(&db).await;
    assert!(
        unlisted.is_empty(),
        "decide whether these columns belong in the export, and list each in export::EXPORTED \
         under `columns` or `skipped`: {unlisted:?}"
    );
    assert!(
        stale.is_empty(),
        "export::EXPORTED lists these columns, but the schema doesn't have them (or they are \
         listed twice): {stale:?}"
    );
}

#[tokio::test]
async fn a_column_added_later_stays_out_of_the_export_until_it_is_listed() {
    let world = World::new().await;
    // A later migration adds a secret to an exported table, e.g. a second factor.
    let mut tx = world.app.db.write().await.unwrap();
    sqlx::query("ALTER TABLE users ADD COLUMN totp_secret TEXT")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET totp_secret = 'SENTINEL-TOTP-SECRET'")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    // The schema check names it, so the migration can't land without a decision...
    let (unlisted, _) = column_drift(&world.app.db).await;
    assert_eq!(unlisted, ["users.totp_secret"]);

    // ...and until then, the export leaves it out.
    let response = world.app.get_as("/api/v1/admin/export", &world.dm.cookie).await;
    assert_eq!(response.status(), StatusCode::OK);
    let text = String::from_utf8(body_bytes(response).await).unwrap();
    assert!(
        !text.contains("SENTINEL-TOTP-SECRET"),
        "the new column is exported"
    );
    assert!(!text.contains("totpSecret"), "the new column is exported");
    let export: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(export["tables"]["users"].as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn every_table_is_either_exported_or_excluded() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
    // A full-text table, as the derive service creates them.
    let world = World::new().await;
    world.universe("Aldermoor", everyone()).await;
    world.app.drain().await;
    for db in [&db, &world.app.db] {
        let tables: Vec<(String, String)> =
            sqlx::query_as("SELECT name, coalesce(sql, '') FROM sqlite_schema WHERE type = 'table'")
                .fetch_all(&db.reader)
                .await
                .unwrap();
        let virtual_tables: Vec<&str> = tables
            .iter()
            .filter(|(_, sql)| sql.starts_with("CREATE VIRTUAL TABLE"))
            .map(|(name, _)| name.as_str())
            .collect();
        for (name, _) in &tables {
            let known = EXPORTED.iter().any(|table| table.name == name)
                || EXCLUDED.contains(&name.as_str())
                || name.starts_with("sqlite_")
                || virtual_tables
                    .iter()
                    .any(|table| name == table || name.starts_with(&format!("{table}_")));
            assert!(
                known,
                "table {name} must be listed in export::EXPORTED or export::EXCLUDED"
            );
        }
    }
}

#[tokio::test]
async fn backups_are_sent_as_they_are_and_exports_compressed() {
    // A backup is mostly JPEG and PNG files; compressing it again only costs CPU (ADR-128).
    let world = World::new().await;
    for (uri, encoding) in [
        ("/api/v1/admin/backup", None),
        ("/api/v1/admin/export", Some("gzip")),
    ] {
        let request = axum::http::Request::get(uri)
            .header("cookie", &world.dm.cookie)
            .header("accept-encoding", "gzip")
            .body(axum::body::Body::empty())
            .unwrap();
        let response = world.app.send(request).await;
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        assert_eq!(header(&response, "content-encoding"), encoding, "{uri}");
    }
}
