//! Maps (SPEC §8, M6): who sees maps, layers, groups and pins; image processing and tiles; pins
//! and pages; and the DM's writes.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::canary::transcript;
use common::{
    World, assert_error, body_bytes, body_json, dm_only, doc, everyone, header, mention, only, oversized_png,
    paragraph, test_map_png, test_png, turned_jpeg, upload_to,
};
use serde_json::{Value, json};
use uuid::Uuid;

fn ids(view: &Value, key: &str) -> Vec<Uuid> {
    view[key]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| item["id"].as_str().unwrap().parse().unwrap())
                .collect()
        })
        .unwrap_or_default()
}

fn pin(view: &Value, id: Uuid) -> Option<&Value> {
    view["pins"]
        .as_array()?
        .iter()
        .find(|pin| pin["id"] == id.to_string())
}

async fn status(world: &World, uri: &str, cookie: &str) -> StatusCode {
    world.app.get_as(uri, cookie).await.status()
}

async fn patch(world: &World, uri: &str, body: Value) -> axum::response::Response {
    world
        .app
        .call(Method::PATCH, uri, Some(&world.dm.cookie), Some(body))
        .await
}

/// The milestone's done-when (SPEC §12, M6), through the API.
#[tokio::test]
async fn players_see_only_their_pins_and_hidden_tiles_are_missing() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let site = world
        .typed_page(universe, "site", "Emberfall", everyone(), json!({}), None)
        .await;
    let secret_site = world
        .typed_page(universe, "site", "The hidden vault", dm_only(), json!({}), None)
        .await;
    let map = world.map(universe, "The Vale", everyone()).await;
    // 5000 × 300: larger than 4096, so the map is tiled.
    let image = world.map_image(map, 5000, 300, 1).await;
    let open_pin = world
        .map_part(
            map,
            "pins",
            json!({"x": 100, "y": 50, "label": "Emberfall", "link": {"page": site}, "audience": everyone()}),
        )
        .await;
    let dm_pin = world
        .map_part(
            map,
            "pins",
            json!({"x": 300, "y": 80, "label": "Smugglers' cove", "description": doc(vec![paragraph("Run by the guild.")])}),
        )
        .await;
    let hidden_link = world
        .map_part(
            map,
            "pins",
            json!({"x": 900, "y": 120, "label": "Old ruin", "link": {"page": secret_site},
                   "description": doc(vec![paragraph("Crumbling walls.")]), "audience": everyone()}),
        )
        .await;

    let view = world.map_view(map, &world.a.cookie).await.unwrap();
    assert_eq!(ids(&view, "pins"), vec![open_pin, hidden_link]);
    let shown = pin(&view, open_pin).unwrap();
    assert_eq!(shown["linkPage"]["id"], site.to_string());
    assert_eq!(shown["linkPage"]["title"], "Emberfall");
    // A pin linked to a hidden page shows only its own label and description, and leads nowhere.
    let own_only = pin(&view, hidden_link).unwrap();
    assert_eq!(own_only["label"], "Old ruin");
    assert!(own_only.get("linkPage").is_none() && own_only.get("linkMap").is_none());
    let text = view.to_string();
    for hidden in [
        "Smugglers",
        "guild",
        "hidden vault",
        &secret_site.to_string(),
        &dm_pin.to_string(),
    ] {
        assert!(!text.contains(hidden), "{hidden} leaks to a player");
    }
    assert!(view.get("dm").is_none());
    assert_eq!(view["image"]["tiled"], true);
    assert_eq!(view["image"]["nativeZoom"], 5);

    // The site lists the visible pin ("On maps").
    let page = world.view(site, &world.a.cookie).await.unwrap();
    assert_eq!(page["derived"]["pins"][0]["pinId"], open_pin.to_string());
    assert_eq!(page["derived"]["pins"][0]["map"]["title"], "The Vale");

    // Tiles: positive control, then a hidden map and a hidden layer.
    let tile = |image: Uuid, z: u8, x: u32, y: u32| format!("/api/v1/map-images/{image}/tiles/{z}/{x}/{y}");
    assert_eq!(
        status(&world, &tile(image, 0, 0, 0), &world.a.cookie).await,
        StatusCode::OK
    );
    assert_eq!(
        status(&world, &tile(image, 5, 19, 1), &world.a.cookie).await,
        StatusCode::OK
    );
    assert_eq!(
        status(&world, &tile(image, 5, 20, 1), &world.a.cookie).await,
        StatusCode::NOT_FOUND
    );

    let hidden_map = world.map(universe, "Under the Vale", dm_only()).await;
    let hidden_image = world.map_image(hidden_map, 4200, 40, 2).await;
    let overlay = world
        .map_part(map, "layers", json!({"kind": "overlay", "name": "Borders"}))
        .await;
    let overlay_image = world.layer_image(overlay, 4200, 40, 3).await;
    for uri in [
        tile(hidden_image, 0, 0, 0),
        tile(overlay_image, 0, 0, 0),
        format!("/api/v1/map-images/{hidden_image}/thumb"),
        format!("/api/v1/map-images/{overlay_image}/thumb"),
    ] {
        assert_eq!(status(&world, &uri, &world.a.cookie).await, StatusCode::NOT_FOUND);
        assert_eq!(
            status(&world, &uri, &world.dm.cookie).await,
            StatusCode::OK,
            "{uri} for the DM"
        );
    }
    // Hidden and missing are the same answer, byte for byte.
    let hidden = transcript(
        world
            .app
            .get_as(&tile(hidden_image, 0, 0, 0), &world.a.cookie)
            .await,
    )
    .await;
    let missing = transcript(
        world
            .app
            .get_as(&tile(Uuid::now_v7(), 0, 0, 0), &world.a.cookie)
            .await,
    )
    .await;
    assert_eq!(hidden, missing);
    // Revealing the overlay opens its tiles.
    patch(
        &world,
        &format!("/api/v1/map-layers/{overlay}"),
        json!({"audience": everyone()}),
    )
    .await;
    assert_eq!(
        status(&world, &tile(overlay_image, 0, 0, 0), &world.a.cookie).await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn new_maps_are_dm_only_and_lists_follow_visibility() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let map = world.map(universe, "The Vale", everyone()).await;
    let draft = world.map(universe, "Draft", Value::Null).await;
    let for_b = world.map(universe, "Bandit camp", only(&[world.b.id])).await;
    world.map_image(map, 800, 600, 4).await;

    let list = |cookie: String| {
        let world = &world;
        async move {
            body_json(
                world
                    .app
                    .get_as(&format!("/api/v1/universes/{universe}/maps"), &cookie)
                    .await,
            )
            .await
        }
    };
    let titles = |list: &Value| -> Vec<String> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|map| map["title"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(titles(&list(world.a.cookie.clone()).await), ["The Vale"]);
    assert_eq!(
        titles(&list(world.b.cookie.clone()).await),
        ["Bandit camp", "The Vale"]
    );
    assert_eq!(
        titles(&list(world.dm.cookie.clone()).await),
        ["Bandit camp", "Draft", "The Vale"]
    );
    let dm_list = list(world.dm.cookie.clone()).await;
    assert_eq!(
        dm_list[1]["dm"]["audience"]["kind"], "dm",
        "a new map is DM-only (INV-6)"
    );
    assert_eq!(dm_list[2]["image"]["tiled"], false);

    assert!(world.map_view(draft, &world.a.cookie).await.is_none());
    assert!(world.map_view(for_b, &world.a.cookie).await.is_none());
    assert!(world.map_view(for_b, &world.b.cookie).await.is_some());
    // A hidden universe hides its maps and its list.
    let hidden_universe = world.universe("Elsewhere", dm_only()).await;
    let elsewhere = world.map(hidden_universe, "Far away", everyone()).await;
    assert!(world.map_view(elsewhere, &world.a.cookie).await.is_none());
    assert_eq!(
        status(
            &world,
            &format!("/api/v1/universes/{hidden_universe}/maps"),
            &world.a.cookie
        )
        .await,
        StatusCode::NOT_FOUND
    );

    // A universe with maps can't be deleted; deleting the map frees it.
    let response = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/universes/{hidden_universe}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_error(response, StatusCode::CONFLICT, "universe_not_empty").await;
    let response = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/maps/{elsewhere}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(world.map_view(elsewhere, &world.dm.cookie).await.is_none());

    // Players can't write.
    let response = world
        .app
        .post(
            "/api/v1/maps",
            Some(&world.a.cookie),
            json!({"universeId": universe, "title": "Mine"}),
        )
        .await;
    assert_error(response, StatusCode::FORBIDDEN, "forbidden").await;
}

#[tokio::test]
async fn pins_are_narrowed_by_their_group_and_floor() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let map = world.map(universe, "Keep", everyone()).await;
    world.map_image(map, 1000, 500, 5).await;
    let floor = world
        .map_part(
            map,
            "layers",
            json!({"kind": "floor", "name": "Cellars", "audience": only(&[world.a.id])}),
        )
        .await;
    let group = world
        .map_part(
            map,
            "groups",
            json!({"name": "Rumours", "audience": only(&[world.b.id])}),
        )
        .await;
    let on_floor = world
        .map_part(
            map,
            "pins",
            json!({"x": 1, "y": 1, "label": "Wine rack", "floorId": floor, "audience": everyone()}),
        )
        .await;
    let in_group = world
        .map_part(
            map,
            "pins",
            json!({"x": 2, "y": 2, "label": "Ghost", "groupId": group, "audience": everyone()}),
        )
        .await;

    let a = world.map_view(map, &world.a.cookie).await.unwrap();
    let b = world.map_view(map, &world.b.cookie).await.unwrap();
    assert_eq!(ids(&a, "pins"), vec![on_floor]);
    assert_eq!(ids(&a, "layers"), vec![floor]);
    assert!(a.get("groups").is_none());
    assert_eq!(ids(&b, "pins"), vec![in_group]);
    assert_eq!(ids(&b, "groups"), vec![group]);
    assert!(!b.to_string().contains("Cellars"));

    // Deleting the group keeps its pin, narrowed by the group's audience: nobody new sees it.
    let response = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/pin-groups/{group}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let dm = body_json(response).await;
    assert_eq!(pin(&dm, in_group).unwrap()["dm"]["audience"], only(&[world.b.id]));
    assert!(pin(&dm, in_group).unwrap().get("groupId").is_none());
    assert_eq!(
        ids(&world.map_view(map, &world.a.cookie).await.unwrap(), "pins"),
        vec![on_floor]
    );
    assert_eq!(
        ids(&world.map_view(map, &world.b.cookie).await.unwrap(), "pins"),
        vec![in_group]
    );

    // Deleting a floor takes its pins with it.
    let response = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/map-layers/{floor}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(ids(&body_json(response).await, "pins"), vec![in_group]);
}

#[tokio::test]
async fn pin_writes_are_checked() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let map = world.map(universe, "Keep", everyone()).await;
    let other = world.map(universe, "Other", everyone()).await;
    let pins = format!("/api/v1/maps/{map}/pins");
    let post = |body: Value| {
        let world = &world;
        let pins = pins.clone();
        async move { world.app.post(&pins, Some(&world.dm.cookie), body).await }
    };
    // No image yet: nowhere to put a pin.
    assert_error(
        post(json!({"x": 1, "y": 1, "label": "A"})).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "map_has_no_image",
    )
    .await;
    world.map_image(map, 1000, 500, 6).await;
    world.map_image(other, 400, 400, 7).await;
    let other_floor = world
        .map_part(other, "layers", json!({"kind": "floor", "name": "Up"}))
        .await;
    let overlay = world
        .map_part(map, "layers", json!({"kind": "overlay", "name": "Roads"}))
        .await;
    let other_group = world
        .map_part(other, "groups", json!({"name": "Elsewhere"}))
        .await;
    let trashed = world.page(universe, "Gone", everyone(), doc(vec![]), None).await;
    world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/pages/{trashed}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    for (body, code) in [
        (json!({"x": 1001, "y": 1, "label": "A"}), "invalid_position"),
        (json!({"x": -1, "y": 1, "label": "A"}), "invalid_position"),
        (json!({"x": 1, "y": 1, "label": " "}), "invalid_pin_label"),
        (
            json!({"x": 1, "y": 1, "label": "A", "floorId": other_floor}),
            "invalid_floor",
        ),
        (
            json!({"x": 1, "y": 1, "label": "A", "floorId": overlay}),
            "invalid_floor",
        ),
        (
            json!({"x": 1, "y": 1, "label": "A", "groupId": other_group}),
            "invalid_group",
        ),
        (
            json!({"x": 1, "y": 1, "label": "A", "link": {"page": trashed}}),
            "invalid_link",
        ),
        (
            json!({"x": 1, "y": 1, "label": "A", "link": {"map": map}}),
            "invalid_link",
        ),
        (
            json!({"x": 1, "y": 1, "label": "A", "description": doc(vec![json!({"type": "heading", "attrs": {"level": 2}, "content": [{"type": "text", "text": "No"}]})])}),
            "rich_text_invalid",
        ),
    ] {
        assert_error(post(body.clone()).await, StatusCode::UNPROCESSABLE_ENTITY, code).await;
    }
    // A new pin is DM-only (INV-6), and its label shows by default.
    let response = post(json!({"x": 1000, "y": 500, "label": "Corner", "link": {"map": other}})).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let created = body_json(response).await;
    let corner: Uuid = created["id"].as_str().unwrap().parse().unwrap();
    let shown = pin(&created["map"], corner).unwrap();
    assert_eq!(shown["dm"]["audience"]["kind"], "dm");
    assert_eq!(shown["showLabel"], true);
    assert_eq!(shown["linkMap"]["title"], "Other");

    // Bulk: group and reveal many pins at once.
    let group = world
        .map_part(map, "groups", json!({"name": "Towns", "audience": everyone()}))
        .await;
    let second = world
        .map_part(map, "pins", json!({"x": 5, "y": 5, "label": "Mill"}))
        .await;
    let response = patch(
        &world,
        &pins,
        json!({"pinIds": [corner, second], "groupId": group, "audience": everyone()}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let view = world.map_view(map, &world.a.cookie).await.unwrap();
    assert_eq!(ids(&view, "pins"), vec![corner, second]);
    assert!(
        view["pins"]
            .as_array()
            .unwrap()
            .iter()
            .all(|pin| pin["groupId"] == group.to_string())
    );
    // A pin of another map is not this map's.
    let elsewhere = world
        .map_part(other, "pins", json!({"x": 1, "y": 1, "label": "Far"}))
        .await;
    let response = patch(
        &world,
        &pins,
        json!({"pinIds": [elsewhere], "audience": everyone()}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // A selection of no pins, or of more than 1000, is refused as such.
    let too_many: Vec<Uuid> = (0..1001).map(|_| Uuid::now_v7()).collect();
    for selection in [vec![], too_many] {
        let response = patch(
            &world,
            &pins,
            json!({"pinIds": selection, "audience": everyone()}),
        )
        .await;
        assert_error(
            response,
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_pin_selection",
        )
        .await;
    }

    // Dragging moves a pin; off the map is refused.
    let response = patch(
        &world,
        &format!("/api/v1/pins/{second}"),
        json!({"x": 10.5, "y": 20.25}),
    )
    .await;
    assert_eq!(pin(&body_json(response).await, second).unwrap()["x"], 10.5);
    let response = patch(&world, &format!("/api/v1/pins/{second}"), json!({"y": 600})).await;
    assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, "invalid_position").await;
}

/// Edits check what they change: a link left alone may point into the trash, and an audience left
/// alone may name a player promoted since.
#[tokio::test]
async fn pin_edits_keep_what_they_dont_change() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let map = world.map(universe, "Keep", everyone()).await;
    world.map_image(map, 1000, 500, 15).await;
    let pins = format!("/api/v1/maps/{map}/pins");
    let ferry = world.page(universe, "Ferry", everyone(), doc(vec![]), None).await;
    let linked = world
        .map_part(
            map,
            "pins",
            json!({"x": 1, "y": 1, "label": "Ferry", "link": {"page": ferry}}),
        )
        .await;
    let for_a = world
        .map_part(
            map,
            "pins",
            json!({"x": 2, "y": 2, "label": "Hideout", "audience": only(&[world.a.id])}),
        )
        .await;
    let group = world
        .map_part(map, "groups", json!({"name": "Docks", "audience": everyone()}))
        .await;

    // The linked page goes to the trash: a bulk reveal or regroup still applies, link and all.
    let response = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/pages/{ferry}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let response = patch(
        &world,
        &pins,
        json!({"pinIds": [linked, for_a], "groupId": group}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = patch(
        &world,
        &pins,
        json!({"pinIds": [linked], "audience": everyone()}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let dm = body_json(response).await;
    assert_eq!(pin(&dm, linked).unwrap()["dm"]["link"]["page"], ferry.to_string());
    assert_eq!(pin(&dm, linked).unwrap()["groupId"], group.to_string());

    // A is promoted to DM: the pin naming A can still be dragged, renamed and regrouped.
    let response = world
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/promote", world.a.id),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = patch(
        &world,
        &format!("/api/v1/pins/{for_a}"),
        json!({"x": 20, "y": 30, "label": "Old hideout"}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = patch(&world, &pins, json!({"pinIds": [for_a], "groupId": null})).await;
    assert_eq!(response.status(), StatusCode::OK);
    // Setting an audience is still checked.
    let response = patch(
        &world,
        &format!("/api/v1/pins/{for_a}"),
        json!({"audience": only(&[world.a.id])}),
    )
    .await;
    assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, "unknown_player").await;
}

#[tokio::test]
async fn a_new_base_image_keeps_pins_in_place_and_retires_the_old_files() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let map = world.map(universe, "Keep", everyone()).await;
    let first = world.map_image(map, 1000, 500, 8).await;
    let mill = world
        .map_part(
            map,
            "pins",
            json!({"x": 250, "y": 100, "label": "Mill", "audience": everyone()}),
        )
        .await;
    let response = patch(
        &world,
        &format!("/api/v1/maps/{map}"),
        json!({"defaultView": {"x": 500, "y": 250, "zoom": -1}}),
    )
    .await;
    assert_eq!(body_json(response).await["defaultView"]["zoom"], -1.0);
    let second = world.map_image(map, 2000, 1000, 9).await;
    let view = world.map_view(map, &world.a.cookie).await.unwrap();
    assert_eq!(view["image"]["id"], second.to_string());
    let moved = pin(&view, mill).unwrap();
    assert_eq!(
        (moved["x"].as_f64(), moved["y"].as_f64()),
        (Some(500.0), Some(200.0))
    );
    assert!(
        view.get("defaultView").is_none(),
        "a view in the old image's pixels is dropped"
    );
    assert_eq!(
        status(
            &world,
            &format!("/api/v1/map-images/{first}/thumb"),
            &world.dm.cookie
        )
        .await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status(
            &world,
            &format!("/api/v1/map-images/{second}/image"),
            &world.a.cookie
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(
        status(
            &world,
            &format!("/api/v1/map-images/{second}/tiles/0/0/0"),
            &world.a.cookie
        )
        .await,
        StatusCode::NOT_FOUND,
        "a small image has no tiles"
    );
}

/// A phone photo stores its pixels sideways with an orientation tag; the map is the upright image,
/// and its size, tiles and pin positions all follow that.
#[tokio::test]
async fn turned_photos_are_laid_out_upright() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let map = world.map(universe, "Sketch", everyone()).await;
    // 4200 × 40 stored, so 40 × 4200 upright: tiled, one column of 17 tiles at the native zoom.
    let image = world
        .map_image_at(&format!("maps/{map}/image"), &turned_jpeg(4200, 40, 16))
        .await;
    let view = world.map_view(map, &world.a.cookie).await.unwrap();
    assert_eq!(view["image"]["id"], image.to_string());
    assert_eq!((view["image"]["width"].as_u64(), view["image"]["height"].as_u64()), (Some(40), Some(4200)));
    assert_eq!(view["image"]["nativeZoom"], 5);
    let tile = |x: u32, y: u32| format!("/api/v1/map-images/{image}/tiles/5/{x}/{y}");
    assert_eq!(status(&world, &tile(0, 16), &world.a.cookie).await, StatusCode::OK);
    assert_eq!(
        status(&world, &tile(16, 0), &world.a.cookie).await,
        StatusCode::NOT_FOUND
    );
    // Pins sit on the upright image.
    let response = world
        .app
        .post(
            &format!("/api/v1/maps/{map}/pins"),
            Some(&world.dm.cookie),
            json!({"x": 30, "y": 4000, "label": "Ford"}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn uploads_are_checked_before_processing() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let map = world.map(universe, "Keep", everyone()).await;
    let upload = |bytes: Vec<u8>, cookie: String| {
        let world = &world;
        async move {
            world
                .app
                .send(upload_to(
                    Method::PUT,
                    &format!("/api/v1/maps/{map}/image"),
                    &cookie,
                    "map.svg",
                    &bytes,
                ))
                .await
        }
    };
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg"/>"#.to_vec();
    assert_error(
        upload(svg, world.dm.cookie.clone()).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unsupported_image",
    )
    .await;
    assert_error(
        upload(test_png(1), world.a.cookie.clone()).await,
        StatusCode::FORBIDDEN,
        "forbidden",
    )
    .await;
    let response = world
        .app
        .send(upload_to(
            Method::PUT,
            &format!("/api/v1/maps/{}/image", Uuid::now_v7()),
            &world.dm.cookie,
            "map.png",
            &test_png(1),
        ))
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // A header claiming more pixels than the limit is refused before decoding.
    for (width, height) in [(40_000, 4), (11_000, 11_000)] {
        let huge = oversized_png(width, height);
        assert_error(
            upload(huge, world.dm.cookie.clone()).await,
            StatusCode::UNPROCESSABLE_ENTITY,
            "map_image_too_large",
        )
        .await;
    }
    // A 10000 × 10000 map is within the limits (SPEC §8): refused only for its missing pixels.
    let response = upload(oversized_png(10_000, 10_000), world.dm.cookie.clone()).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    world.app.state.map_jobs.wait_idle().await;
    let view = world.map_view(map, &world.dm.cookie).await.unwrap();
    assert_eq!(view["dm"]["pendingImage"]["status"], "failed");
    assert_eq!(view["dm"]["pendingImage"]["error"], "unsupported_image");

    // An accepted upload reports progress to the DM until it is ready.
    let response = upload(test_map_png(300, 200, 3), world.dm.cookie.clone()).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let pending = body_json(response).await;
    assert_eq!(pending["status"], "processing");
    world.app.state.map_jobs.wait_idle().await;
    let view = world.map_view(map, &world.dm.cookie).await.unwrap();
    assert_eq!(view["image"]["id"], pending["id"]);
    assert!(view["dm"].get("pendingImage").is_none());
}

#[tokio::test]
async fn image_files_are_private_and_revalidated() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let map = world.map(universe, "Keep", everyone()).await;
    let image = world.map_image(map, 300, 200, 10).await;
    let response = world
        .app
        .get_as(&format!("/api/v1/map-images/{image}/image"), &world.a.cookie)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, "content-type"), Some("image/jpeg"));
    assert_eq!(header(&response, "cache-control"), Some("private, no-cache"));
    assert_eq!(header(&response, "x-content-type-options"), Some("nosniff"));
    let etag = header(&response, "etag").unwrap().to_owned();
    let bytes = body_bytes(response).await;
    assert_eq!(&bytes[..3], &[0xFF, 0xD8, 0xFF]);
    let response = world
        .app
        .send(
            axum::http::Request::get(format!("/api/v1/map-images/{image}/image"))
                .header("cookie", &world.a.cookie)
                .header("if-none-match", &etag)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
    // Hiding the map hides its files at once, revalidation included.
    patch(
        &world,
        &format!("/api/v1/maps/{map}"),
        json!({"audience": dm_only()}),
    )
    .await;
    let response = world
        .app
        .send(
            axum::http::Request::get(format!("/api/v1/map-images/{image}/image"))
                .header("cookie", &world.a.cookie)
                .header("if-none-match", &etag)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn pages_list_the_maps_and_pins_their_viewer_may_see() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let region = world
        .typed_page(universe, "region", "The Vale", everyone(), json!({}), None)
        .await;
    let generic = world.page(universe, "Lore", everyone(), doc(vec![]), None).await;
    let open = world
        .map_with(json!({"universeId": universe, "title": "Vale map", "audience": everyone(), "depictsPageId": region}))
        .await;
    let secret = world
        .map_with(json!({"universeId": universe, "title": "War map", "depictsPageId": region}))
        .await;
    // Only regions and sites can be depicted.
    let response = world
        .app
        .post(
            "/api/v1/maps",
            Some(&world.dm.cookie),
            json!({"universeId": universe, "title": "Bad", "depictsPageId": generic}),
        )
        .await;
    assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, "invalid_depicts").await;
    world.map_image(open, 400, 300, 11).await;
    world.map_image(secret, 400, 300, 12).await;
    for (map, label, audience) in [
        (open, "Vale capital", everyone()),
        (open, "Secret entrance", only(&[world.b.id])),
        (secret, "Muster point", everyone()),
    ] {
        world
            .map_part(
                map,
                "pins",
                json!({"x": 1, "y": 1, "label": label, "link": {"page": region}, "audience": audience}),
            )
            .await;
    }
    // The main map field shows a map only to those who may see it.
    let response = world
        .update_page(
            region,
            json!({"sheet": {"quickFacts": {"mainMap": {"value": secret}}}}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    let a = world.view(region, &world.a.cookie).await.unwrap();
    let maps: Vec<&str> = a["derived"]["maps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|map| map["title"].as_str().unwrap())
        .collect();
    assert_eq!(maps, ["Vale map"]);
    let pins: Vec<&str> = a["derived"]["pins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pin| pin["label"].as_str().unwrap())
        .collect();
    assert_eq!(pins, ["Vale capital"]);
    assert!(
        a.get("sheet")
            .and_then(|sheet| sheet["quickFacts"].get("mainMap"))
            .is_none()
    );
    assert!(a.get("maps").is_none());
    let text = a.to_string();
    assert!(!text.contains("War map") && !text.contains("Muster") && !text.contains(&secret.to_string()));
    let b = world.view(region, &world.b.cookie).await.unwrap();
    assert_eq!(b["derived"]["pins"].as_array().unwrap().len(), 2);

    // Revealing the map shows it in the field and the lists.
    patch(
        &world,
        &format!("/api/v1/maps/{secret}"),
        json!({"audience": everyone()}),
    )
    .await;
    let a = world.view(region, &world.a.cookie).await.unwrap();
    assert_eq!(a["sheet"]["quickFacts"]["mainMap"]["value"], secret.to_string());
    assert_eq!(a["maps"][0]["title"], "War map");
    assert_eq!(a["derived"]["maps"].as_array().unwrap().len(), 2);

    // A map field must name a map; one deleted since doesn't block saving the rest.
    let response = world
        .update_page(
            region,
            json!({"sheet": {"quickFacts": {"mainMap": {"value": Uuid::now_v7()}}}}),
        )
        .await;
    assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, "unknown_map").await;
    world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/maps/{secret}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    let response = world
        .update_page(region, json!({"sheet": {"quickFacts": {"mainMap": {"value": secret}, "population": {"value": "2,400"}}}}))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let a = world.view(region, &world.a.cookie).await.unwrap();
    assert!(a["sheet"]["quickFacts"].get("mainMap").is_none());
}

#[tokio::test]
async fn descriptions_hide_secrets_and_mentions_of_hidden_pages() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let hidden = world
        .page(universe, "The traitor", dm_only(), doc(vec![]), None)
        .await;
    let description = doc(vec![
        paragraph("A quiet valley."),
        json!({"type": "secretBlock", "attrs": {"id": null, "audience": only(&[world.a.id]), "label": null},
               "content": [paragraph("A dragon sleeps here.")]}),
        mention(hidden, "a stranger"),
    ]);
    let map = world
        .map_with(json!({"universeId": universe, "title": "The Vale", "audience": everyone(), "description": description}))
        .await;
    world.map_image(map, 300, 200, 13).await;
    world
        .map_part(
            map,
            "pins",
            json!({"x": 1, "y": 1, "label": "Inn", "audience": everyone(), "description": doc(vec![mention(hidden, "the innkeeper")])}),
        )
        .await;
    let b = world.map_view(map, &world.b.cookie).await.unwrap().to_string();
    assert!(b.contains("a stranger") && b.contains("the innkeeper"));
    assert!(!b.contains("dragon") && !b.contains("traitor") && !b.contains(&hidden.to_string()));
    let a = world.map_view(map, &world.a.cookie).await.unwrap().to_string();
    assert!(a.contains("dragon"));
    // Images don't belong in map descriptions.
    let response = patch(
        &world,
        &format!("/api/v1/maps/{map}"),
        json!({"description": doc(vec![json!({"type": "image", "attrs": {"assetId": Uuid::now_v7(), "alt": null, "caption": null, "size": "medium"}})])}),
    )
    .await;
    assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, "rich_text_invalid").await;
    // The DM sees the hidden part in "Still hidden".
    let dm = world.map_view(map, &world.dm.cookie).await.unwrap();
    assert_eq!(dm["dm"]["stillHidden"][0]["kind"], "secretBlock");
}

#[tokio::test]
async fn layers_and_groups_keep_their_order() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let map = world.map(universe, "Keep", everyone()).await;
    let first = world
        .map_part(
            map,
            "layers",
            json!({"kind": "floor", "name": "One", "audience": everyone()}),
        )
        .await;
    let second = world
        .map_part(
            map,
            "layers",
            json!({"kind": "overlay", "name": "Two", "audience": everyone(), "opacity": 0.4}),
        )
        .await;
    let response = world
        .app
        .call(
            Method::PUT,
            &format!("/api/v1/maps/{map}/layers/order"),
            Some(&world.dm.cookie),
            Some(json!({"ids": [second, first]})),
        )
        .await;
    let view = body_json(response).await;
    assert_eq!(ids(&view, "layers"), vec![second, first]);
    assert_eq!(view["layers"][0]["opacity"], 0.4);
    let response = world
        .app
        .call(
            Method::PUT,
            &format!("/api/v1/maps/{map}/layers/order"),
            Some(&world.dm.cookie),
            Some(json!({"ids": [second]})),
        )
        .await;
    assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, "invalid_order").await;
    let response = patch(
        &world,
        &format!("/api/v1/map-layers/{second}"),
        json!({"opacity": 1.5}),
    )
    .await;
    assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, "invalid_opacity").await;
}

#[tokio::test]
async fn viewing_as_a_player_shows_exactly_their_map() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let map = world.map(universe, "Keep", everyone()).await;
    world.map_image(map, 300, 200, 14).await;
    world
        .map_part(
            map,
            "pins",
            json!({"x": 1, "y": 1, "label": "For A", "audience": only(&[world.a.id])}),
        )
        .await;
    world
        .map_part(map, "pins", json!({"x": 2, "y": 2, "label": "Hidden"}))
        .await;
    let own = world
        .app
        .get_as(&format!("/api/v1/maps/{map}"), &world.a.cookie)
        .await;
    let as_a = world
        .app
        .call_viewing_as(
            Method::GET,
            &format!("/api/v1/maps/{map}"),
            Some(&world.dm.cookie),
            &world.a.id.to_string(),
            None,
        )
        .await;
    assert_eq!(body_bytes(own).await, body_bytes(as_a).await);
}
