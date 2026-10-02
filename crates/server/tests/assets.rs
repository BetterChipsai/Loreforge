//! Assets (SPEC §9): upload checks, who may fetch an image's files, and how fast a change in
//! access takes effect.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{
    TestApp, World, assert_error, body_bytes, body_json, dm_only, doc, everyone, header, image_block, only,
    paragraph, test_png,
};
use serde_json::{Value, json};
use uuid::Uuid;

fn file(asset: Uuid, variant: &str) -> String {
    format!("/api/v1/assets/{asset}/{variant}")
}

async fn status_of(world: &World, asset: Uuid, cookie: &str) -> StatusCode {
    world.app.get_as(&file(asset, "display"), cookie).await.status()
}

fn secret_with(audience: Value, image: Value) -> Value {
    json!({"type": "secretBlock", "attrs": {"id": null, "audience": audience, "label": null}, "content": [image]})
}

#[tokio::test]
async fn an_image_in_a_hidden_secret_block_is_a_404_while_a_visible_portrait_loads() {
    // The M5 done-when (SPEC §12).
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let portrait = world.image("aldric.png", 1).await;
    let secret = world.image("the-ledger.png", 2).await;
    let page = world
        .page(
            universe,
            "Aldric",
            everyone(),
            doc(vec![
                paragraph("A merchant."),
                secret_with(
                    only(&[world.a.id]),
                    image_block(secret, "The ledger", "Kept under the counter"),
                ),
            ]),
            None,
        )
        .await;
    let response = world
        .update_page(
            page,
            json!({"image": {"assetId": portrait, "alt": "Aldric, smiling"}}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    // B sees the page and its portrait, but not the secret block or its image.
    let for_b = world.view(page, &world.b.cookie).await.unwrap();
    assert_eq!(
        for_b["image"],
        json!({"assetId": portrait, "alt": "Aldric, smiling"})
    );
    assert!(!for_b.to_string().contains(&secret.to_string()));
    for variant in ["display", "thumb"] {
        assert_eq!(
            world
                .app
                .get_as(&file(portrait, variant), &world.b.cookie)
                .await
                .status(),
            StatusCode::OK
        );
    }
    let hidden = world.app.get_as(&file(secret, "display"), &world.b.cookie).await;
    let unknown = world
        .app
        .get_as(&file(Uuid::now_v7(), "display"), &world.b.cookie)
        .await;
    assert_eq!(hidden.status(), StatusCode::NOT_FOUND);
    // Hidden and missing are indistinguishable (INV-4).
    assert_eq!(body_bytes(hidden).await, body_bytes(unknown).await);

    // A, in the block's audience, sees the image and may fetch it.
    let for_a = world.view(page, &world.a.cookie).await.unwrap();
    assert!(for_a["body"].to_string().contains(&secret.to_string()));
    assert_eq!(status_of(&world, secret, &world.a.cookie).await, StatusCode::OK);
    // DMs may fetch everything; viewing as B, the DM gets B's answers.
    assert_eq!(status_of(&world, secret, &world.dm.cookie).await, StatusCode::OK);
    let as_b = world
        .app
        .call_viewing_as(
            Method::GET,
            &file(secret, "display"),
            Some(&world.dm.cookie),
            &world.b.id.to_string(),
            None,
        )
        .await;
    assert_eq!(as_b.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn files_are_re_encoded_and_served_privately() {
    let world = World::new().await;
    let response = world
        .app
        .upload(&world.dm.cookie, "C:\\photos\\Tower at dusk.png", &test_png(3))
        .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let created = body_json(response).await;
    assert_eq!(created["filename"], "Tower at dusk.png");
    assert_eq!(created["format"], "jpeg");
    assert_eq!(
        (created["width"].as_u64(), created["height"].as_u64()),
        (Some(24), Some(16))
    );
    let asset: Uuid = created["id"].as_str().unwrap().parse().unwrap();

    let served = world.app.get_as(&file(asset, "display"), &world.dm.cookie).await;
    assert_eq!(served.status(), StatusCode::OK);
    assert_eq!(header(&served, "content-type"), Some("image/jpeg"));
    assert_eq!(header(&served, "cache-control"), Some("private, no-cache"));
    assert_eq!(header(&served, "x-content-type-options"), Some("nosniff"));
    let etag = header(&served, "etag").unwrap().to_owned();
    let bytes = body_bytes(served).await;
    assert_eq!(&bytes[..3], &[0xFF, 0xD8, 0xFF]);
    // Revalidation runs the access check first, then answers 304.
    let revalidated = world
        .app
        .send(
            axum::http::Request::get(file(asset, "display"))
                .header("cookie", &world.dm.cookie)
                .header("if-none-match", &etag)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(revalidated.status(), StatusCode::NOT_MODIFIED);

    // Only the two re-encoded files are kept; the upload itself is gone.
    let data_dir = &world.app.state.config.data_dir;
    let mut kept: Vec<String> = std::fs::read_dir(data_dir.join("assets").join(asset.to_string()))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    kept.sort();
    assert_eq!(kept, ["display.jpg", "thumb.jpg"]);
    assert_eq!(
        std::fs::read_dir(data_dir.join("assets").join("incoming"))
            .unwrap()
            .count(),
        0
    );

    // The library is the DM's alone.
    let library = body_json(world.app.get_as("/api/v1/assets", &world.dm.cookie).await).await;
    assert_eq!(library[0]["id"], json!(asset));
    let for_player = world.app.get_as("/api/v1/assets", &world.a.cookie).await;
    assert_error(for_player, StatusCode::FORBIDDEN, "forbidden").await;
}

#[tokio::test]
async fn uploads_must_be_one_supported_image() {
    let world = World::new().await;
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#;
    let response = world.app.upload(&world.dm.cookie, "map.svg", svg).await;
    assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, "unsupported_image").await;
    let response = world.app.upload(&world.dm.cookie, "empty.png", b"").await;
    assert_error(response, StatusCode::BAD_REQUEST, "invalid_upload").await;
    // A JSON body is no upload.
    let response = world
        .app
        .call(
            Method::POST,
            "/api/v1/assets",
            Some(&world.dm.cookie),
            Some(json!({})),
        )
        .await;
    assert_error(response, StatusCode::BAD_REQUEST, "invalid_upload").await;
    // Players can't upload, and are refused before anything is read.
    let response = world.app.upload(&world.a.cookie, "a.png", &test_png(1)).await;
    assert_error(response, StatusCode::FORBIDDEN, "forbidden").await;
    let library = body_json(world.app.get_as("/api/v1/assets", &world.dm.cookie).await).await;
    assert_eq!(library, json!([]));
}

const BOUNDARY: &str = "limit-boundary";

/// The `file` part of a hand-built upload form, after whatever `before` it.
fn form_with(before: Vec<u8>, file_headers: &str) -> Vec<u8> {
    let mut body = before;
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.png\"\r\n{file_headers}\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(&test_png(1));
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    body
}

async fn send_form(app: &TestApp, cookie: &str, body: Vec<u8>) -> axum::http::Response<axum::body::Body> {
    app.send(
        axum::http::Request::post("/api/v1/assets")
            .header("origin", common::ORIGIN)
            .header("cookie", cookie)
            .header(
                "content-type",
                format!("multipart/form-data; boundary={BOUNDARY}"),
            )
            .body(axum::body::Body::from(body))
            .unwrap(),
    )
    .await
}

#[tokio::test]
async fn uploads_stop_at_the_size_limit() {
    let app = TestApp::with_env(&[("MAX_UPLOAD_MB", "1")]).await;
    let dm = app.setup_dm("gamemaster").await;
    let mut large = test_png(1);
    large.resize(1024 * 1024 + 1, 0);
    let response = app.upload(&dm.cookie, "large.png", &large).await;
    assert_error(response, StatusCode::PAYLOAD_TOO_LARGE, "upload_too_large").await;

    // Other form fields count too.
    let mut note =
        format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"note\"\r\n\r\n").into_bytes();
    note.resize(note.len() + 1024 * 1024 + 1, b'x');
    note.extend_from_slice(b"\r\n");
    let response = send_form(&app, &dm.cookie, form_with(note, "")).await;
    assert_error(response, StatusCode::PAYLOAD_TOO_LARGE, "upload_too_large").await;

    // So do bytes outside every field: a preamble before the first boundary, and part headers
    // that run on. The whole body stops a little above the limit.
    let mut preamble = vec![b'x'; 1024 * 1024 + 128 * 1024];
    preamble.extend_from_slice(b"\r\n");
    let response = send_form(&app, &dm.cookie, form_with(preamble, "")).await;
    assert_error(response, StatusCode::PAYLOAD_TOO_LARGE, "upload_too_large").await;
    let padding = format!("X-Padding: {}\r\n", "x".repeat(1024 * 1024 + 128 * 1024));
    let response = send_form(&app, &dm.cookie, form_with(Vec::new(), &padding)).await;
    assert_error(response, StatusCode::PAYLOAD_TOO_LARGE, "upload_too_large").await;

    // A small form still goes through.
    let response = send_form(&app, &dm.cookie, form_with(b"a short preamble\r\n".to_vec(), "")).await;
    assert_eq!(response.status(), StatusCode::CREATED);
}

/// A PNG of random pixels, which doesn't compress: about 3 bytes per pixel.
fn noise_png(side: u32) -> Vec<u8> {
    let mut state: u32 = 0x9E37_79B9;
    let image = image::RgbImage::from_fn(side, side, |_, _| {
        // xorshift32
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        let [r, g, b, _] = state.to_le_bytes();
        image::Rgb([r, g, b])
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}

#[tokio::test]
async fn photos_larger_than_a_json_body_upload() {
    // The rest of the API caps bodies at 1 MiB; uploads go up to MAX_UPLOAD_MB (20 by default).
    let app = TestApp::new().await;
    let dm = app.setup_dm("gamemaster").await;
    let photo = noise_png(1024);
    assert!(photo.len() > 2 * 1024 * 1024, "{} bytes", photo.len());
    let response = app.upload(&dm.cookie, "photo.png", &photo).await;
    let status = response.status();
    let created = body_json(response).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(
        (created["width"].as_u64(), created["height"].as_u64()),
        (Some(1024), Some(1024))
    );
}

#[test]
fn the_document_describes_uploads_and_files_as_they_are() {
    let document = serde_json::to_value(loreforge_server::openapi::document()).unwrap();
    let paths = &document["paths"];
    // The upload takes a form, not JSON: none of the JSON body errors apply.
    let upload = &paths["/api/v1/assets"]["post"]["responses"];
    assert!(upload.get("415").is_none(), "{upload}");
    assert_eq!(
        upload["413"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/ErrorEnvelope"
    );
    assert!(paths["/api/v1/pages"]["post"]["responses"].get("415").is_some());
    // Files are bytes.
    let file = &paths["/api/v1/assets/{id}/{variant}"]["get"]["responses"]["200"]["content"];
    for media in ["image/jpeg", "image/png"] {
        let reference = file[media]["schema"]["$ref"].as_str().unwrap();
        let name = reference.trim_start_matches("#/components/schemas/");
        let schema = &document["components"]["schemas"][name];
        assert_eq!(
            (schema["type"].as_str(), schema["format"].as_str()),
            (Some("string"), Some("binary")),
            "{media}"
        );
    }
}

#[tokio::test]
async fn pages_can_only_use_uploaded_images() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let page = world
        .page(universe, "Aldric", everyone(), doc(vec![]), None)
        .await;
    let unknown = Uuid::now_v7();
    let response = world
        .update_page(page, json!({"image": {"assetId": unknown}}))
        .await;
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "unknown_asset");
    assert_eq!(body["error"]["field"], "image");
    let response = world
        .update_page(page, json!({"body": doc(vec![image_block(unknown, "x", "")])}))
        .await;
    let body = body_json(response).await;
    assert_eq!(body["error"]["field"], "body");
    let response = world
        .update_page(
            page,
            json!({"image": {"assetId": world.image("a.png", 1).await, "alt": "x\u{7}"}}),
        )
        .await;
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "invalid_image");
    // `null` removes the image.
    let portrait = world.image("b.png", 2).await;
    world
        .update_page(page, json!({"image": {"assetId": portrait}}))
        .await;
    assert_eq!(status_of(&world, portrait, &world.a.cookie).await, StatusCode::OK);
    world.update_page(page, json!({"image": null})).await;
    assert!(
        world
            .view(page, &world.a.cookie)
            .await
            .unwrap()
            .get("image")
            .is_none()
    );
    assert_eq!(
        status_of(&world, portrait, &world.a.cookie).await,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn narrowing_hides_an_image_at_once() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let shown = world.image("shown.png", 1).await;
    let page = world
        .page(
            universe,
            "Aldric",
            everyone(),
            doc(vec![image_block(shown, "", "")]),
            None,
        )
        .await;
    assert_eq!(status_of(&world, shown, &world.a.cookie).await, StatusCode::OK);

    // Into a secret block for B.
    world
        .update_page(
            page,
            json!({"body": doc(vec![secret_with(only(&[world.b.id]), image_block(shown, "", ""))])}),
        )
        .await;
    assert_eq!(
        status_of(&world, shown, &world.a.cookie).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(status_of(&world, shown, &world.b.cookie).await, StatusCode::OK);
    // The page narrowed to A: the block can't widen it (INV-3), so nobody but DMs.
    world
        .update_page(page, json!({"audience": only(&[world.a.id])}))
        .await;
    assert_eq!(
        status_of(&world, shown, &world.b.cookie).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status_of(&world, shown, &world.a.cookie).await,
        StatusCode::NOT_FOUND
    );
    // Open again, then the universe narrowed.
    world
        .update_page(
            page,
            json!({"audience": everyone(), "body": doc(vec![image_block(shown, "", "")])}),
        )
        .await;
    assert_eq!(status_of(&world, shown, &world.b.cookie).await, StatusCode::OK);
    world
        .app
        .call(
            Method::PATCH,
            &format!("/api/v1/universes/{universe}"),
            Some(&world.dm.cookie),
            Some(json!({"audience": dm_only()})),
        )
        .await;
    assert_eq!(
        status_of(&world, shown, &world.b.cookie).await,
        StatusCode::NOT_FOUND
    );
    world
        .app
        .call(
            Method::PATCH,
            &format!("/api/v1/universes/{universe}"),
            Some(&world.dm.cookie),
            Some(json!({"audience": everyone()})),
        )
        .await;
    // The trash hides it until the page comes back.
    world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/pages/{page}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(
        status_of(&world, shown, &world.b.cookie).await,
        StatusCode::NOT_FOUND
    );
    world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/trash/{page}/restore"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(status_of(&world, shown, &world.b.cookie).await, StatusCode::OK);
}

#[tokio::test]
async fn unused_images_are_dm_only_and_one_visible_use_is_enough() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let shared = world.image("shared.png", 1).await;
    assert_eq!(
        status_of(&world, shared, &world.a.cookie).await,
        StatusCode::NOT_FOUND
    );
    // Hidden on one page, open on another: the open use lets players fetch it.
    world
        .page(
            universe,
            "Secret",
            dm_only(),
            doc(vec![image_block(shared, "", "")]),
            None,
        )
        .await;
    assert_eq!(
        status_of(&world, shared, &world.a.cookie).await,
        StatusCode::NOT_FOUND
    );
    world
        .page(
            universe,
            "Open",
            everyone(),
            doc(vec![image_block(shared, "", "")]),
            None,
        )
        .await;
    assert_eq!(status_of(&world, shared, &world.a.cookie).await, StatusCode::OK);
}

#[tokio::test]
async fn sheet_images_follow_their_section_and_field() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let sealed = world.image("sealed.png", 1).await;
    let open = world.image("open.png", 2).await;
    let rich = |asset: Uuid| json!({"value": doc(vec![image_block(asset, "", "")])});
    world
        .typed_page(
            universe,
            "character",
            "Aldric",
            everyone(),
            json!({
                "personality": {"audience": only(&[world.a.id]), "virtues": rich(sealed)},
                "mindHistory": {"personalHistory": rich(open)},
            }),
            None,
        )
        .await;
    assert_eq!(status_of(&world, sealed, &world.a.cookie).await, StatusCode::OK);
    assert_eq!(
        status_of(&world, sealed, &world.b.cookie).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(status_of(&world, open, &world.b.cookie).await, StatusCode::OK);
}

#[tokio::test]
async fn restoring_a_revision_that_shows_a_hidden_image_asks_first() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let tower = world.image("tower.png", 1).await;
    let page = world
        .page(
            universe,
            "Tower",
            everyone(),
            doc(vec![image_block(tower, "", "")]),
            None,
        )
        .await;
    // Age the first revision, so the next save starts another.
    sqlx::query("UPDATE page_revisions SET created_at = created_at - 3600000")
        .execute(&world.app.db.writer)
        .await
        .unwrap();
    world
        .update_page(
            page,
            json!({"body": doc(vec![secret_with(dm_only(), image_block(tower, "", ""))])}),
        )
        .await;
    assert_eq!(
        status_of(&world, tower, &world.a.cookie).await,
        StatusCode::NOT_FOUND
    );
    let revisions = body_json(
        world
            .app
            .get_as(&format!("/api/v1/pages/{page}/revisions"), &world.dm.cookie)
            .await,
    )
    .await;
    let oldest = revisions.as_array().unwrap().last().unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let restore = |confirm: bool| {
        let world = &world;
        let oldest = oldest.clone();
        async move {
            let version = world.version(page).await;
            world
                .app
                .call(
                    Method::POST,
                    &format!("/api/v1/pages/{page}/revisions/{oldest}/restore"),
                    Some(&world.dm.cookie),
                    Some(json!({"version": version, "confirmWidening": confirm})),
                )
                .await
        }
    };
    assert_error(restore(false).await, StatusCode::CONFLICT, "restore_widens").await;
    assert_eq!(restore(true).await.status(), StatusCode::OK);
    assert_eq!(status_of(&world, tower, &world.a.cookie).await, StatusCode::OK);
}
