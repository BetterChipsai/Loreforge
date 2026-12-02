//! Maps (SPEC §8, M6): who sees maps, layers, groups, pins and areas (ADR-134); image processing
//! and tiles; pins, areas and pages; and the DM's writes.

#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::canary::transcript;
use common::{
    World, assert_error, body_bytes, body_json, dm_only, doc, everyone, header, mention, only, oversized_png,
    paragraph, test_map_png, test_png, turned_jpeg, turned_png_header, upload_to,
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

fn area(view: &Value, id: Uuid) -> Option<&Value> {
    view["areas"]
        .as_array()?
        .iter()
        .find(|area| area["id"] == id.to_string())
}

/// The labels of a page's "On maps" list of `key` (`pins` or `areas`).
fn placed(view: &Value, key: &str) -> Vec<String> {
    view["derived"][key]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| item["label"].as_str().unwrap().to_owned())
                .collect()
        })
        .unwrap_or_default()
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
    let area_on_floor = world
        .map_part(
            map,
            "areas",
            json!({"shape": {"kind": "rectangle", "x": 10, "y": 10, "width": 20, "height": 20},
                   "label": "Flooded hall", "floorId": floor, "audience": everyone()}),
        )
        .await;
    let area_in_group = world
        .map_part(
            map,
            "areas",
            json!({"shape": {"kind": "circle", "x": 100, "y": 100, "radius": 30},
                   "label": "Haunted wing", "groupId": group, "audience": everyone()}),
        )
        .await;

    let a = world.map_view(map, &world.a.cookie).await.unwrap();
    let b = world.map_view(map, &world.b.cookie).await.unwrap();
    assert_eq!(ids(&a, "pins"), vec![on_floor]);
    assert_eq!(ids(&a, "areas"), vec![area_on_floor]);
    assert_eq!(ids(&a, "layers"), vec![floor]);
    assert!(a.get("groups").is_none());
    assert_eq!(ids(&b, "pins"), vec![in_group]);
    assert_eq!(ids(&b, "areas"), vec![area_in_group]);
    assert_eq!(ids(&b, "groups"), vec![group]);
    assert!(!b.to_string().contains("Cellars") && !b.to_string().contains("Flooded"));
    assert!(!a.to_string().contains("Haunted"));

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
    // Its areas too.
    assert_eq!(
        area(&dm, area_in_group).unwrap()["dm"]["audience"],
        only(&[world.b.id])
    );
    assert!(area(&dm, area_in_group).unwrap().get("groupId").is_none());
    let a = world.map_view(map, &world.a.cookie).await.unwrap();
    assert_eq!(ids(&a, "pins"), vec![on_floor]);
    assert_eq!(ids(&a, "areas"), vec![area_on_floor]);
    let b = world.map_view(map, &world.b.cookie).await.unwrap();
    assert_eq!(ids(&b, "pins"), vec![in_group]);
    assert_eq!(ids(&b, "areas"), vec![area_in_group]);

    // Deleting a floor takes its pins and areas with it.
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
    let dm = body_json(response).await;
    assert_eq!(ids(&dm, "pins"), vec![in_group]);
    assert_eq!(ids(&dm, "areas"), vec![area_in_group]);
}

/// Each player sees exactly the areas the chain area ∩ group ∩ floor ∩ map admits, and nothing of
/// the others (ADR-134).
#[tokio::test]
async fn players_see_only_their_areas() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let map = world.map(universe, "The Vale", everyone()).await;
    world.map_image(map, 1000, 500, 21).await;
    let floor_a = world
        .map_part(
            map,
            "layers",
            json!({"kind": "floor", "name": "Undercroft", "audience": only(&[world.a.id])}),
        )
        .await;
    let group_b = world
        .map_part(
            map,
            "groups",
            json!({"name": "Hunting grounds", "audience": only(&[world.b.id])}),
        )
        .await;
    let add = |shape: Value, label: &str, extra: Value| {
        let world = &world;
        let mut request = json!({"shape": shape, "label": label,
            "description": doc(vec![paragraph(&format!("{label} notes"))])});
        for (key, value) in extra.as_object().unwrap() {
            request[key] = value.clone();
        }
        async move { world.map_part(map, "areas", request).await }
    };
    let open = add(
        json!({"kind": "polygon", "points": [{"x": 10, "y": 10}, {"x": 200, "y": 20}, {"x": 90, "y": 180}]}),
        "Greenmarch",
        json!({"audience": everyone()}),
    )
    .await;
    let for_a = add(
        json!({"kind": "rectangle", "x": 300, "y": 40, "width": 120, "height": 60}),
        "Smugglers quarter",
        json!({"audience": only(&[world.a.id])}),
    )
    .await;
    let for_b = add(
        json!({"kind": "circle", "x": 600, "y": 250, "radius": 80}),
        "Witchwood",
        json!({"audience": only(&[world.b.id])}),
    )
    .await;
    let for_dm = add(
        json!({"kind": "rectangle", "x": 700, "y": 300, "width": 50, "height": 50}),
        "Sunken crypt",
        json!({}),
    )
    .await;
    let in_group_b = add(
        json!({"kind": "circle", "x": 900, "y": 100, "radius": 40}),
        "Stag meadows",
        json!({"groupId": group_b, "audience": everyone()}),
    )
    .await;
    let on_floor_a = add(
        json!({"kind": "rectangle", "x": 10, "y": 300, "width": 40, "height": 40}),
        "Ossuary",
        json!({"floorId": floor_a, "audience": everyone()}),
    )
    .await;

    let dm = world.map_view(map, &world.dm.cookie).await.unwrap();
    assert_eq!(
        ids(&dm, "areas"),
        vec![open, for_a, for_b, for_dm, in_group_b, on_floor_a]
    );
    assert_eq!(area(&dm, for_dm).unwrap()["dm"]["audience"]["kind"], "dm");
    for (who, visible, hidden) in [
        (
            &world.a,
            vec![open, for_a, on_floor_a],
            ["Witchwood", "Sunken crypt", "Stag meadows"],
        ),
        (
            &world.b,
            vec![open, for_b, in_group_b],
            ["Smugglers", "Sunken crypt", "Ossuary"],
        ),
    ] {
        let view = world.map_view(map, &who.cookie).await.unwrap();
        assert_eq!(ids(&view, "areas"), visible);
        assert!(
            view["areas"]
                .as_array()
                .unwrap()
                .iter()
                .all(|area| area.get("dm").is_none()),
            "players get no DM block"
        );
        let text = view.to_string();
        for word in hidden {
            assert!(!text.contains(word), "{word} leaks: {text}");
        }
    }
    let shown = area(&world.map_view(map, &world.a.cookie).await.unwrap(), open)
        .unwrap()
        .clone();
    assert_eq!(
        shown["shape"],
        json!({"kind": "polygon", "points": [{"x": 10.0, "y": 10.0}, {"x": 200.0, "y": 20.0}, {"x": 90.0, "y": 180.0}]})
    );
    assert_eq!(
        shown["description"]["content"][0]["content"][0]["text"],
        "Greenmarch notes"
    );

    // A map with only a hidden area sends no `areas` at all (hidden = empty).
    let quiet = world.map(universe, "Quiet map", everyone()).await;
    world.map_image(quiet, 100, 100, 22).await;
    world
        .map_part(
            quiet,
            "areas",
            json!({"shape": {"kind": "rectangle", "x": 1, "y": 1, "width": 9, "height": 9}, "label": "Secret"}),
        )
        .await;
    let view = world.map_view(quiet, &world.a.cookie).await.unwrap();
    assert!(view.get("areas").is_none(), "{view}");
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
    let response = patch(&world, &pins, json!({"pinIds": [linked], "audience": everyone()})).await;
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
async fn area_writes_are_checked() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let map = world.map(universe, "Keep", everyone()).await;
    let other = world.map(universe, "Other", everyone()).await;
    let areas = format!("/api/v1/maps/{map}/areas");
    let post = |body: Value| {
        let world = &world;
        let areas = areas.clone();
        async move { world.app.post(&areas, Some(&world.dm.cookie), body).await }
    };
    let rect = json!({"kind": "rectangle", "x": 10, "y": 10, "width": 20, "height": 20});
    // No image yet: nowhere to draw an area.
    let response = post(json!({"shape": rect, "label": "A"})).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = body_json(response).await;
    assert_eq!(body["error"]["code"], "map_has_no_image");
    assert_eq!(body["error"]["field"], "shape");
    world.map_image(map, 1000, 500, 23).await;
    world.map_image(other, 400, 400, 24).await;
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
    let points = |count: u32| -> Vec<Value> {
        (0..count)
            .map(|i| json!({"x": f64::from(i % 900), "y": f64::from((i * 7) % 400)}))
            .collect()
    };
    for shape in [
        json!({"kind": "polygon", "points": [{"x": 1, "y": 1}, {"x": 50, "y": 1}]}),
        json!({"kind": "polygon", "points": points(501)}),
        json!({"kind": "polygon", "points": [{"x": 1, "y": 1}, {"x": 50, "y": 1}, {"x": 50, "y": 501}]}),
        json!({"kind": "polygon", "points": [{"x": 1, "y": 1}, {"x": 2, "y": 2}, {"x": 3, "y": 3}]}),
        json!({"kind": "rectangle", "x": 990, "y": 10, "width": 20, "height": 20}),
        json!({"kind": "rectangle", "x": 10, "y": 10, "width": 0, "height": 20}),
        json!({"kind": "circle", "x": 500, "y": 250, "radius": 0}),
        json!({"kind": "circle", "x": 500, "y": 250, "radius": 251}),
        json!({"kind": "circle", "x": 1100, "y": 250, "radius": 5}),
    ] {
        let response = post(json!({"shape": shape, "label": "A"})).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY, "{shape}");
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], "invalid_shape", "{shape}: {body}");
        assert_eq!(body["error"]["field"], "shape");
    }
    for shape in [
        json!({"kind": "ellipse", "x": 1, "y": 1, "radius": 5}),
        json!({"kind": "circle", "x": 50, "y": 50, "radius": 5, "colour": "red"}),
        json!({"kind": "polygon", "points": [{"x": 1, "y": 1, "z": 0}, {"x": 50, "y": 1}, {"x": 9, "y": 40}]}),
        json!({"kind": "rectangle", "x": 1, "y": 1, "width": 5}),
    ] {
        assert_error(
            post(json!({"shape": shape, "label": "A"})).await,
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_body",
        )
        .await;
    }
    for (body, code) in [
        (json!({"shape": rect, "label": " "}), "invalid_pin_label"),
        (
            json!({"shape": rect, "label": "A", "floorId": other_floor}),
            "invalid_floor",
        ),
        (
            json!({"shape": rect, "label": "A", "floorId": overlay}),
            "invalid_floor",
        ),
        (
            json!({"shape": rect, "label": "A", "groupId": other_group}),
            "invalid_group",
        ),
        (
            json!({"shape": rect, "label": "A", "link": {"page": trashed}}),
            "invalid_link",
        ),
        (
            json!({"shape": rect, "label": "A", "link": {"map": map}}),
            "invalid_link",
        ),
        (
            json!({"shape": rect, "label": "A", "description": doc(vec![json!({"type": "heading", "attrs": {"level": 2}, "content": [{"type": "text", "text": "No"}]})])}),
            "rich_text_invalid",
        ),
    ] {
        assert_error(post(body.clone()).await, StatusCode::UNPROCESSABLE_ENTITY, code).await;
    }
    // A new area is DM-only (INV-6) and shows its label by default. A polygon's closing point is
    // dropped; one at the far corner of the image is still on it.
    let response = post(json!({"shape": {"kind": "polygon", "points": [
            {"x": 0, "y": 0}, {"x": 1000, "y": 500}, {"x": 0, "y": 500}, {"x": 0, "y": 0}]},
        "label": "Lowlands", "link": {"map": other}}))
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let created = body_json(response).await;
    let lowlands: Uuid = created["id"].as_str().unwrap().parse().unwrap();
    let shown = area(&created["map"], lowlands).unwrap();
    assert_eq!(shown["dm"]["audience"]["kind"], "dm");
    assert_eq!(shown["showLabel"], true);
    assert_eq!(shown["linkMap"]["title"], "Other");
    assert_eq!(
        shown["shape"],
        json!({"kind": "polygon", "points": [{"x": 0.0, "y": 0.0}, {"x": 1000.0, "y": 500.0}, {"x": 0.0, "y": 500.0}]})
    );
    // 500 corners are fine.
    let response = post(json!({"shape": {"kind": "polygon", "points": points(500)}, "label": "Coast"})).await;
    assert_eq!(response.status(), StatusCode::CREATED);

    // Bulk: group and reveal many areas at once.
    let group = world
        .map_part(map, "groups", json!({"name": "Realms", "audience": everyone()}))
        .await;
    let second = world
        .map_part(map, "areas", json!({"shape": rect, "label": "Mill pond"}))
        .await;
    let response = patch(
        &world,
        &areas,
        json!({"areaIds": [lowlands, second], "groupId": group, "audience": everyone()}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let view = world.map_view(map, &world.a.cookie).await.unwrap();
    assert_eq!(ids(&view, "areas"), vec![lowlands, second]);
    assert!(
        view["areas"]
            .as_array()
            .unwrap()
            .iter()
            .all(|area| area["groupId"] == group.to_string())
    );
    // An area of another map is not this map's.
    let elsewhere = world
        .map_part(other, "areas", json!({"shape": rect, "label": "Far"}))
        .await;
    let response = patch(
        &world,
        &areas,
        json!({"areaIds": [elsewhere], "audience": everyone()}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // The whole selection or nothing: with an area of another map in it, the area of this map
    // keeps its group and its audience.
    let response = patch(
        &world,
        &areas,
        json!({"areaIds": [second, elsewhere], "groupId": null, "audience": dm_only()}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let view = world.map_view(map, &world.a.cookie).await.unwrap();
    let kept = area(&view, second).expect("the refused change left the area visible");
    assert_eq!(kept["groupId"], group.to_string());
    // Edits check the floor, group and link they set, as a new area does; nothing changes.
    for (body, code) in [
        (json!({"floorId": other_floor}), "invalid_floor"),
        (json!({"floorId": overlay}), "invalid_floor"),
        (json!({"groupId": other_group}), "invalid_group"),
        (json!({"link": {"page": trashed}}), "invalid_link"),
        (json!({"link": {"map": map}}), "invalid_link"),
    ] {
        let response = patch(&world, &format!("/api/v1/areas/{second}"), body.clone()).await;
        assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, code).await;
    }
    let response = patch(
        &world,
        &areas,
        json!({"areaIds": [lowlands, second], "groupId": other_group}),
    )
    .await;
    assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, "invalid_group").await;
    let view = world.map_view(map, &world.dm.cookie).await.unwrap();
    for id in [lowlands, second] {
        let kept = area(&view, id).unwrap();
        assert_eq!(kept["groupId"], group.to_string(), "{kept}");
        assert!(kept.get("floorId").is_none(), "{kept}");
    }
    assert!(area(&view, second).unwrap()["dm"].get("link").is_none());
    // A selection of no areas, or of more than 1000, is refused as such.
    let too_many: Vec<Uuid> = (0..1001).map(|_| Uuid::now_v7()).collect();
    for selection in [vec![], too_many] {
        let response = patch(
            &world,
            &areas,
            json!({"areaIds": selection, "audience": everyone()}),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], "invalid_area_selection");
        assert_eq!(body["error"]["field"], "areaIds");
    }

    // A shape replaces the whole shape, its kind included; off the image is refused.
    let response = patch(
        &world,
        &format!("/api/v1/areas/{second}"),
        json!({"shape": {"kind": "circle", "x": 40.5, "y": 60.25, "radius": 12}}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        area(&body_json(response).await, second).unwrap()["shape"],
        json!({"kind": "circle", "x": 40.5, "y": 60.25, "radius": 12.0})
    );
    let response = patch(
        &world,
        &format!("/api/v1/areas/{second}"),
        json!({"shape": {"kind": "rectangle", "x": 10, "y": 490, "width": 5, "height": 20}}),
    )
    .await;
    assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, "invalid_shape").await;

    // Deleting an area removes it; a second delete finds nothing.
    let delete = |id: Uuid| {
        let world = &world;
        async move {
            world
                .app
                .call(
                    Method::DELETE,
                    &format!("/api/v1/areas/{id}"),
                    Some(&world.dm.cookie),
                    None,
                )
                .await
        }
    };
    let response = delete(second).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(ids(&body_json(response).await, "areas").len(), 2);
    assert_eq!(delete(second).await.status(), StatusCode::NOT_FOUND);

    // Deleting a map takes its areas with it, grouped and on floors too; areas of other maps that
    // led there lose their link.
    let floor = world
        .map_part(map, "layers", json!({"kind": "floor", "name": "Cellar"}))
        .await;
    let on_floor = world
        .map_part(
            map,
            "areas",
            json!({"shape": rect, "label": "Vault", "floorId": floor}),
        )
        .await;
    let leading = world
        .map_part(
            other,
            "areas",
            json!({"shape": rect, "label": "To the keep", "link": {"map": map}, "audience": everyone()}),
        )
        .await;
    let response = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/maps/{map}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    for gone in [lowlands, on_floor] {
        let response = patch(
            &world,
            &format!("/api/v1/areas/{gone}"),
            json!({"label": "Again"}),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    let view = world.map_view(other, &world.dm.cookie).await.unwrap();
    let kept = area(&view, leading).unwrap();
    assert!(
        kept.get("linkMap").is_none() && kept["dm"].get("link").is_none(),
        "{kept}"
    );
}

/// Area edits check what they change, like pin edits: a link left alone may point into the trash,
/// an audience left alone may name a player promoted since, and a shape left alone stays as stored.
#[tokio::test]
async fn area_edits_keep_what_they_dont_change() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let map = world.map(universe, "Keep", everyone()).await;
    world.map_image(map, 1000, 500, 25).await;
    let areas = format!("/api/v1/maps/{map}/areas");
    let ferry = world.page(universe, "Ferry", everyone(), doc(vec![]), None).await;
    let shape = json!({"kind": "polygon", "points": [
        {"x": 0.1, "y": 0.2}, {"x": 333.333_333_333_333_3, "y": 1.0 / 3.0}, {"x": 99.999_999_999_999_99, "y": 250.123_456_789_012_34}]});
    let linked = world
        .map_part(
            map,
            "areas",
            json!({"shape": shape, "label": "Ferry", "link": {"page": ferry}}),
        )
        .await;
    let for_a = world
        .map_part(
            map,
            "areas",
            json!({"shape": {"kind": "rectangle", "x": 5, "y": 5, "width": 10, "height": 10},
                   "label": "Hideout", "audience": only(&[world.a.id])}),
        )
        .await;
    let group = world
        .map_part(map, "groups", json!({"name": "Docks", "audience": everyone()}))
        .await;
    let stored = || {
        let world = &world;
        async move {
            sqlx::query_scalar::<_, String>("SELECT shape FROM map_areas WHERE id = ?")
                .bind(linked)
                .fetch_one(&world.app.db.reader)
                .await
                .unwrap()
        }
    };
    let before = stored().await;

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
        &areas,
        json!({"areaIds": [linked, for_a], "groupId": group}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = patch(
        &world,
        &areas,
        json!({"areaIds": [linked], "audience": everyone()}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = patch(
        &world,
        &format!("/api/v1/areas/{linked}"),
        json!({"label": "Old ferry"}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let dm = body_json(response).await;
    assert_eq!(
        area(&dm, linked).unwrap()["dm"]["link"]["page"],
        ferry.to_string()
    );
    assert_eq!(area(&dm, linked).unwrap()["groupId"], group.to_string());
    assert_eq!(area(&dm, linked).unwrap()["label"], "Old ferry");
    // The shape was never sent, so it is stored exactly as before.
    assert_eq!(stored().await, before);
    assert_eq!(area(&dm, linked).unwrap()["shape"], shape);

    // A is promoted to DM: the area naming A can still be reshaped, renamed and regrouped.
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
        &format!("/api/v1/areas/{for_a}"),
        json!({"shape": {"kind": "circle", "x": 20, "y": 30, "radius": 5}, "label": "Old hideout"}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = patch(&world, &areas, json!({"areaIds": [for_a], "groupId": null})).await;
    assert_eq!(response.status(), StatusCode::OK);
    // Setting an audience is still checked.
    let response = patch(
        &world,
        &format!("/api/v1/areas/{for_a}"),
        json!({"audience": only(&[world.a.id])}),
    )
    .await;
    assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, "unknown_player").await;
}

/// Asserts `fields` of area `id` in `view`: each key is a JSON pointer into the area, and `null`
/// means the field is absent.
fn assert_area(view: &Value, id: Uuid, fields: &Value) {
    let shown = area(view, id).unwrap_or_else(|| panic!("no area {id}: {view}"));
    for (pointer, expected) in fields.as_object().unwrap() {
        match shown.pointer(pointer) {
            None => assert!(expected.is_null(), "{pointer} is missing: {shown}"),
            Some(found) => assert_eq!(found, expected, "{pointer}: {shown}"),
        }
    }
}

/// Every field of an area is stored as sent and shown to the DM and to a player who sees it; a
/// PATCH changes one field at a time, and `null` clears what can be cleared.
#[tokio::test]
async fn area_fields_are_stored_and_shown() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let map = world.map(universe, "Keep", everyone()).await;
    let downriver = world.map(universe, "Downriver", everyone()).await;
    world.map_image(map, 1000, 500, 26).await;
    let add = |part: &'static str, request: Value| {
        let world = &world;
        async move { world.map_part(map, part, request).await }
    };
    let cellar = add(
        "layers",
        json!({"kind": "floor", "name": "Cellar", "audience": everyone()}),
    )
    .await;
    let attic = add(
        "layers",
        json!({"kind": "floor", "name": "Attic", "audience": everyone()}),
    )
    .await;
    let docks = add("groups", json!({"name": "Docks", "audience": everyone()})).await;
    let market = add("groups", json!({"name": "Market", "audience": everyone()})).await;
    let ferry = world.page(universe, "Ferry", everyone(), doc(vec![]), None).await;
    let text = "/description/content/0/content/0/text";

    let response = world
        .app
        .post(
            &format!("/api/v1/maps/{map}/areas"),
            Some(&world.dm.cookie),
            json!({"shape": {"kind": "rectangle", "x": 10, "y": 10, "width": 20, "height": 20},
                   "label": "Landing", "showLabel": false, "color": "plum",
                   "description": doc(vec![paragraph("Boats leave at dawn.")]), "link": {"page": ferry},
                   "floorId": cellar, "groupId": docks, "audience": everyone()}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let created = body_json(response).await;
    let id: Uuid = created["id"].as_str().unwrap().parse().unwrap();
    let sent = json!({"/label": "Landing", "/showLabel": false, "/color": "plum",
        text: "Boats leave at dawn.", "/linkPage/id": ferry, "/linkPage/title": "Ferry", "/linkMap": null,
        "/floorId": cellar, "/groupId": docks});
    assert_area(&created["map"], id, &sent);
    assert_area(
        &created["map"],
        id,
        &json!({"/dm/link/page": ferry, "/dm/audience/kind": "allPlayers"}),
    );
    let seen = world.map_view(map, &world.a.cookie).await.unwrap();
    assert_area(&seen, id, &sent);
    assert_area(&seen, id, &json!({"/dm": null}));

    // One field at a time; the others stay as they were.
    let uri = format!("/api/v1/areas/{id}");
    for (change, expected) in [
        (
            json!({"showLabel": true}),
            json!({"/showLabel": true, "/color": "plum"}),
        ),
        (
            json!({"color": "sea"}),
            json!({"/color": "sea", "/showLabel": true}),
        ),
        (
            json!({"description": doc(vec![paragraph("Closed in winter.")])}),
            json!({text: "Closed in winter.", "/color": "sea"}),
        ),
        (
            json!({"link": {"map": downriver}}),
            json!({"/linkMap/id": downriver, "/linkMap/title": "Downriver", "/linkPage": null,
                   "/dm/link/map": downriver, text: "Closed in winter."}),
        ),
        (
            json!({"floorId": attic}),
            json!({"/floorId": attic, "/groupId": docks}),
        ),
        (
            json!({"groupId": market}),
            json!({"/groupId": market, "/floorId": attic}),
        ),
        (
            json!({"label": "Old landing"}),
            json!({"/label": "Old landing", "/groupId": market}),
        ),
    ] {
        let response = patch(&world, &uri, change.clone()).await;
        assert_eq!(response.status(), StatusCode::OK, "{change}");
        assert_area(&body_json(response).await, id, &expected);
    }
    let changed = json!({"/label": "Old landing", "/showLabel": true, "/color": "sea",
        text: "Closed in winter.", "/linkMap/id": downriver, "/linkPage": null,
        "/floorId": attic, "/groupId": market});
    assert_area(&world.map_view(map, &world.a.cookie).await.unwrap(), id, &changed);

    // `null` clears the colour, description, link, floor and group, one at a time.
    for (change, expected) in [
        (
            json!({"color": null}),
            json!({"/color": null, text: "Closed in winter."}),
        ),
        (
            json!({"description": null}),
            json!({"/description": null, "/linkMap/id": downriver}),
        ),
        (
            json!({"link": null}),
            json!({"/linkMap": null, "/dm/link": null, "/floorId": attic}),
        ),
        (
            json!({"floorId": null}),
            json!({"/floorId": null, "/groupId": market}),
        ),
        (
            json!({"groupId": null}),
            json!({"/groupId": null, "/label": "Old landing"}),
        ),
    ] {
        let response = patch(&world, &uri, change.clone()).await;
        assert_eq!(response.status(), StatusCode::OK, "{change}");
        assert_area(&body_json(response).await, id, &expected);
    }
    let cleared = json!({"/label": "Old landing", "/showLabel": true, "/color": null, "/description": null,
        "/linkPage": null, "/linkMap": null, "/floorId": null, "/groupId": null});
    assert_area(&world.map_view(map, &world.a.cookie).await.unwrap(), id, &cleared);
}

/// Players can't write areas, whether they see them or not, and neither can a DM viewing as a
/// player. The actor matrix checks the answers; here the targets exist and every body would apply,
/// so a broken guard would change data.
#[tokio::test]
async fn players_cannot_change_areas() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let map = world.map(universe, "Keep", everyone()).await;
    world.map_image(map, 1000, 500, 27).await;
    let rect = json!({"kind": "rectangle", "x": 10, "y": 10, "width": 20, "height": 20});
    let seen = world
        .map_part(
            map,
            "areas",
            json!({"shape": rect, "label": "Market", "audience": everyone()}),
        )
        .await;
    let hidden = world
        .map_part(map, "areas", json!({"shape": rect, "label": "Vault"}))
        .await;
    let before = world.app.snapshot().await;
    let a = world.a.id;
    for target in [seen, hidden] {
        for (method, uri, body) in [
            (
                Method::POST,
                format!("/api/v1/maps/{map}/areas"),
                Some(json!({"shape": rect, "label": "Mine", "audience": everyone()})),
            ),
            (
                Method::PATCH,
                format!("/api/v1/maps/{map}/areas"),
                Some(json!({"areaIds": [target], "audience": only(&[a])})),
            ),
            (
                Method::PATCH,
                format!("/api/v1/areas/{target}"),
                Some(json!({"label": "Mine", "audience": only(&[a])})),
            ),
            (Method::DELETE, format!("/api/v1/areas/{target}"), None),
        ] {
            for player in [&world.a, &world.b] {
                let response = world
                    .app
                    .call(method.clone(), &uri, Some(&player.cookie), body.clone())
                    .await;
                assert_error(response, StatusCode::FORBIDDEN, "forbidden").await;
            }
            let response = world
                .app
                .call_viewing_as(
                    method.clone(),
                    &uri,
                    Some(&world.dm.cookie),
                    &a.to_string(),
                    body.clone(),
                )
                .await;
            assert_error(response, StatusCode::FORBIDDEN, "view_as_read_only").await;
        }
    }
    assert_eq!(
        before,
        world.app.snapshot().await,
        "a refused area write changed data"
    );
}

#[tokio::test]
async fn a_new_base_image_keeps_pins_and_areas_in_place_and_retires_the_old_files() {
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
    let add_area = |shape: Value| {
        let world = &world;
        async move {
            world
                .map_part(
                    map,
                    "areas",
                    json!({"shape": shape, "label": "Area", "audience": everyone()}),
                )
                .await
        }
    };
    let fields = json!({"kind": "polygon", "points": [{"x": 100, "y": 50}, {"x": 300, "y": 50}, {"x": 200, "y": 150}]});
    let fields = add_area(fields).await;
    let yard = add_area(json!({"kind": "rectangle", "x": 400, "y": 100, "width": 100, "height": 50})).await;
    let pond = add_area(json!({"kind": "circle", "x": 600, "y": 250, "radius": 40})).await;
    let shape_of = |view: &Value, id: Uuid| area(view, id).unwrap()["shape"].clone();
    let response = patch(
        &world,
        &format!("/api/v1/maps/{map}"),
        json!({"defaultView": {"x": 500, "y": 250, "zoom": -1}, "scale": {"distance": 0.05, "unit": "miles"}}),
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
    // Areas follow: every coordinate doubles, and so does the circle's radius (√(2·2)).
    assert_eq!(
        shape_of(&view, fields),
        json!({"kind": "polygon", "points": [{"x": 200.0, "y": 100.0}, {"x": 600.0, "y": 100.0}, {"x": 400.0, "y": 300.0}]})
    );
    assert_eq!(
        shape_of(&view, yard),
        json!({"kind": "rectangle", "x": 800.0, "y": 200.0, "width": 200.0, "height": 100.0})
    );
    assert_eq!(
        shape_of(&view, pond),
        json!({"kind": "circle", "x": 1200.0, "y": 500.0, "radius": 80.0})
    );
    assert!(
        view.get("defaultView").is_none(),
        "a view in the old image's pixels is dropped"
    );
    // The same area in twice the pixels: each covers half the distance.
    assert_eq!(view["scale"], json!({"distance": 0.025, "unit": "miles"}));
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
    // Other proportions fit no one distance per pixel: the scale goes, the pins still follow.
    world.map_image(map, 2000, 2000, 10).await;
    let view = world.map_view(map, &world.a.cookie).await.unwrap();
    assert!(view.get("scale").is_none(), "{view}");
    let moved = pin(&view, mill).unwrap();
    assert_eq!(
        (moved["x"].as_f64(), moved["y"].as_f64()),
        (Some(500.0), Some(400.0))
    );
    // Only heights stretch; a circle keeps its area, its radius times √(1·2).
    assert_eq!(
        shape_of(&view, fields),
        json!({"kind": "polygon", "points": [{"x": 200.0, "y": 200.0}, {"x": 600.0, "y": 200.0}, {"x": 400.0, "y": 600.0}]})
    );
    assert_eq!(
        shape_of(&view, yard),
        json!({"kind": "rectangle", "x": 800.0, "y": 400.0, "width": 200.0, "height": 200.0})
    );
    let circle = shape_of(&view, pond);
    assert_eq!(
        (circle["x"].as_f64(), circle["y"].as_f64()),
        (Some(1200.0), Some(1000.0))
    );
    let radius = circle["radius"].as_f64().unwrap();
    assert!((radius - 80.0 * 2_f64.sqrt()).abs() < 1e-9, "{radius}");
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
    assert_eq!(
        (view["image"]["width"].as_u64(), view["image"]["height"].as_u64()),
        (Some(40), Some(4200))
    );
    assert_eq!(view["image"]["nativeZoom"], 5);
    let tile = |x: u32, y: u32| format!("/api/v1/map-images/{image}/tiles/5/{x}/{y}");
    assert_eq!(
        status(&world, &tile(0, 16), &world.a.cookie).await,
        StatusCode::OK
    );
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
    // About 110 MP of RGBA fits the limits, but turned upright it needs a second copy beyond the
    // decode budget (ADR-037): refused before anything is decoded.
    assert_error(
        upload(turned_png_header(10_500, 10_450), world.dm.cookie.clone()).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "image_needs_too_much_memory",
    )
    .await;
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

/// An upload replaced by a newer one, or whose map or layer is deleted, stops processing instead
/// of holding the image semaphore for a pyramid nobody will see; none of them leaves files.
#[tokio::test]
async fn superseded_and_deleted_uploads_stop_processing() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let map = world.map(universe, "Keep", everyone()).await;
    let doomed = world.map(universe, "Doomed", everyone()).await;
    let layer = world
        .map_part(map, "layers", json!({"kind": "overlay", "name": "Roads"}))
        .await;
    let state = &world.app.state;
    let upload = |path: String, seed: u16| {
        let world = &world;
        async move {
            let response = world
                .app
                .send(upload_to(
                    Method::PUT,
                    &format!("/api/v1/{path}"),
                    &world.dm.cookie,
                    "map.png",
                    &test_map_png(4200, 20, seed),
                ))
                .await;
            assert_eq!(response.status(), StatusCode::ACCEPTED);
            body_json(response).await["id"]
                .as_str()
                .unwrap()
                .parse::<Uuid>()
                .unwrap()
        }
    };
    // While the test holds the image semaphore, the worker waits on the first upload and the
    // others stay queued.
    let permit = state.images.clone().acquire_owned().await.unwrap();
    let on_doomed = upload(format!("maps/{doomed}/image"), 30).await;
    let replaced = upload(format!("maps/{map}/image"), 31).await;
    let on_layer = upload(format!("map-layers/{layer}/image"), 32).await;
    let kept = upload(format!("maps/{map}/image"), 33).await;
    assert!(state.map_jobs.is_cancelled(replaced), "superseded");
    assert!(!state.map_jobs.is_cancelled(kept));
    let response = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/map-layers/{layer}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(state.map_jobs.is_cancelled(on_layer), "layer deleted");
    let response = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/maps/{doomed}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(state.map_jobs.is_cancelled(on_doomed), "map deleted");

    drop(permit);
    state.map_jobs.wait_idle().await;
    let view = world.map_view(map, &world.dm.cookie).await.unwrap();
    assert_eq!(view["image"]["id"], kept.to_string());
    let maps_dir = state.config.data_dir.join("maps");
    for gone in [on_doomed, replaced, on_layer] {
        assert!(!maps_dir.join(gone.to_string()).exists());
        assert!(!maps_dir.join(format!("{gone}.partial")).exists());
        assert!(!state.map_store.source(gone).exists());
        assert!(!state.map_jobs.is_cancelled(gone), "forgotten once finished");
    }
}

/// A server stopping while it processes an upload (an install's restart, which holds the single
/// writer for its snapshot and then closes the database, or a plain stop) keeps the upload for
/// the next start, also when the database no longer answers: it never deletes what the DM sent,
/// and never swaps in a build that finished after the stop.
#[tokio::test]
async fn an_upload_a_stopping_server_cuts_short_is_kept_for_the_next_start() {
    for writer_held in [true, false] {
        let world = World::new().await;
        let universe = world.universe("Aldermoor", everyone()).await;
        let map = world.map(universe, "Keep", everyone()).await;
        let state = &world.app.state;
        // While the test holds the image semaphore, the worker waits on the upload.
        let permit = state.images.clone().acquire_owned().await.unwrap();
        let response = world
            .app
            .send(upload_to(
                Method::PUT,
                &format!("/api/v1/maps/{map}/image"),
                &world.dm.cookie,
                "map.png",
                // Small enough not to be tiled: such a build never looks at the shutdown.
                &test_map_png(300, 200, 34),
            ))
            .await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let id: Uuid = body_json(response).await["id"].as_str().unwrap().parse().unwrap();
        // Time for the worker to take the upload and wait for the semaphore. Were it slower, the
        // stop would only keep it queued, which the assertions below accept too.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;

        // The server stops: with the writer held, as an install's restart holds it for its
        // snapshot (the attempt can't be counted), or with it free (the build runs, and finishes
        // after the stop).
        state.shutdown.cancel();
        let writer = if writer_held {
            Some(state.db.writer.acquire().await.unwrap())
        } else {
            None
        };
        drop(permit);
        state.map_jobs.wait_idle().await;
        drop(writer);

        let case = if writer_held { "writer held" } else { "writer free" };
        assert!(state.map_store.source(id).exists(), "{case}: the upload is kept");
        let maps_dir = state.config.data_dir.join("maps");
        assert!(!maps_dir.join(format!("{id}.partial")).exists(), "{case}");
        assert!(!maps_dir.join(id.to_string()).exists(), "{case}");
        let (status, attempts): (String, i64) =
            sqlx::query_as("SELECT status, attempts FROM map_images WHERE id = ?")
                .bind(id)
                .fetch_one(&world.app.db.reader)
                .await
                .unwrap();
        assert_eq!((status.as_str(), attempts), ("processing", 0), "{case}");
    }
}

fn entries(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// At startup (ADR-111): uploads cut off by a crash are processed again, over whatever the crash
/// left; one cut off twice already fails instead of taking the server down again; and files no
/// image needs go, while ready images keep theirs.
#[tokio::test]
async fn startup_resumes_uploads_and_removes_what_no_image_needs() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let ready_map = world.map(universe, "Keep", everyone()).await;
    let ready = world.map_image(ready_map, 300, 200, 40).await;
    let cut_off_map = world.map(universe, "Vale", everyone()).await;
    let crashing_map = world.map(universe, "Marsh", everyone()).await;
    let state = &world.app.state;
    let maps_dir = state.config.data_dir.join("maps");

    // What a crash leaves behind: an upload cut off once, after its files were moved into place
    // but before the swap committed; one cut off twice; files and an upload of no image; half a
    // spooled upload.
    let (cut_off, crashing, orphan) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    for (id, map, attempts) in [(cut_off, cut_off_map, 1_i64), (crashing, crashing_map, 2)] {
        sqlx::query(
            "INSERT INTO map_images (id, map_id, layer_id, width, height, format, status, error, created_at,
                                     created_by, attempts)
             VALUES (?, ?, NULL, 300, 200, NULL, 'processing', NULL, 0, NULL, ?)",
        )
        .bind(id)
        .bind(map)
        .bind(attempts)
        .execute(&world.app.db.writer)
        .await
        .unwrap();
        std::fs::write(state.map_store.source(id), test_map_png(300, 200, 41)).unwrap();
    }
    let stale = maps_dir.join(cut_off.to_string());
    std::fs::create_dir_all(stale.join("tiles")).unwrap();
    std::fs::write(stale.join("image.jpg"), b"stale").unwrap();
    std::fs::create_dir_all(maps_dir.join(orphan.to_string()).join("tiles")).unwrap();
    std::fs::create_dir_all(maps_dir.join(format!("{orphan}.partial"))).unwrap();
    std::fs::write(state.map_store.source(orphan), b"no row").unwrap();
    std::fs::write(state.map_store.spool_dir().join(".tmp-half"), b"half").unwrap();

    loreforge_server::maps::resume(state).await.unwrap();
    state.map_jobs.wait_idle().await;

    let view = world.map_view(cut_off_map, &world.a.cookie).await.unwrap();
    assert_eq!(view["image"]["id"], cut_off.to_string());
    let response = world
        .app
        .get_as(&format!("/api/v1/map-images/{cut_off}/image"), &world.a.cookie)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(&body_bytes(response).await[..3], &[0xFF, 0xD8, 0xFF]);
    let dm = world.map_view(crashing_map, &world.dm.cookie).await.unwrap();
    assert!(dm.get("image").is_none());
    assert_eq!(dm["dm"]["pendingImage"]["status"], "failed");
    assert_eq!(dm["dm"]["pendingImage"]["error"], "map_image_interrupted");
    assert_eq!(
        status(
            &world,
            &format!("/api/v1/map-images/{ready}/image"),
            &world.a.cookie
        )
        .await,
        StatusCode::OK
    );
    let mut expected = vec![ready.to_string(), cut_off.to_string(), "incoming".to_owned()];
    expected.sort();
    assert_eq!(entries(&maps_dir), expected);
    assert!(entries(&state.map_store.spool_dir()).is_empty());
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
    // The maps field shows a map only to those who may see it.
    let response = world
        .update_page(
            region,
            json!({"sheet": {"quickFacts": {"mainMap": {"value": [secret]}}}}),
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

    // A list shows the maps a player may see, in the DM's order, and nothing of the others.
    let response = world
        .update_page(
            region,
            json!({"sheet": {"quickFacts": {"mainMap": {"value": [secret, open, secret]}}}}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let dm = world.view(region, &world.dm.cookie).await.unwrap();
    assert_eq!(
        dm["sheet"]["quickFacts"]["mainMap"]["value"],
        json!([secret, open])
    );
    let a = world.view(region, &world.a.cookie).await.unwrap();
    assert_eq!(a["sheet"]["quickFacts"]["mainMap"], json!({"value": [open]}));
    assert_eq!(a["maps"], json!([{"id": open, "title": "Vale map"}]));
    let text = a.to_string();
    assert!(!text.contains("War map") && !text.contains(&secret.to_string()));

    // Revealing the map shows it in the field, in the DM's order, and in the lists.
    patch(
        &world,
        &format!("/api/v1/maps/{secret}"),
        json!({"audience": everyone()}),
    )
    .await;
    let a = world.view(region, &world.a.cookie).await.unwrap();
    assert_eq!(
        a["sheet"]["quickFacts"]["mainMap"]["value"],
        json!([secret, open])
    );
    let titles: Vec<&str> = a["maps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|map| map["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Vale map", "War map"]);
    assert_eq!(a["derived"]["maps"].as_array().unwrap().len(), 2);

    // Every listed map must exist; at most ten; a list, not one id.
    let response = world
        .update_page(
            region,
            json!({"sheet": {"quickFacts": {"mainMap": {"value": [open, Uuid::now_v7()]}}}}),
        )
        .await;
    assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, "unknown_map").await;
    let mut eleven = vec![open, secret];
    for n in 0..9 {
        eleven.push(world.map(universe, &format!("Map {n}"), everyone()).await);
    }
    let response = world
        .update_page(
            region,
            json!({"sheet": {"quickFacts": {"mainMap": {"value": eleven}}}}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let error = body_json(response).await;
    assert_eq!(error["error"]["code"], "invalid_list", "{error}");
    assert_eq!(error["error"]["field"], "sheet.quickFacts.mainMap", "{error}");
    let ten = &eleven[..10];
    let response = world
        .update_page(
            region,
            json!({"sheet": {"quickFacts": {"mainMap": {"value": ten}}}}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let dm = world.view(region, &world.dm.cookie).await.unwrap();
    assert_eq!(dm["sheet"]["quickFacts"]["mainMap"]["value"], json!(ten));
    let response = world
        .update_page(
            region,
            json!({"sheet": {"quickFacts": {"mainMap": {"value": open}}}}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let error = body_json(response).await;
    assert_eq!(error["error"]["code"], "invalid_sheet", "{error}");
    assert_eq!(error["error"]["field"], "sheet.quickFacts.mainMap", "{error}");
    // A map listed twice is kept once, where it came first.
    let response = world
        .update_page(
            region,
            json!({"sheet": {"quickFacts": {"mainMap": {"value": [secret, open, open, secret]}}}}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let dm = world.view(region, &world.dm.cookie).await.unwrap();
    assert_eq!(
        dm["sheet"]["quickFacts"]["mainMap"]["value"],
        json!([secret, open])
    );

    // A map deleted since doesn't block saving the rest, and drops out for players only.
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
        .update_page(
            region,
            json!({"sheet": {"quickFacts": {"mainMap": {"value": [secret, open]}, "population": {"value": "2,400"}}}}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let a = world.view(region, &world.a.cookie).await.unwrap();
    assert_eq!(a["sheet"]["quickFacts"]["mainMap"], json!({"value": [open]}));
    assert!(!a.to_string().contains(&secret.to_string()));
    let dm = world.view(region, &world.dm.cookie).await.unwrap();
    assert_eq!(
        dm["sheet"]["quickFacts"]["mainMap"]["value"],
        json!([secret, open])
    );
    assert_eq!(dm["maps"], json!([{"id": open, "title": "Vale map"}]));
    // With only deleted maps left, players see no field at all.
    let response = world
        .update_page(
            region,
            json!({"sheet": {"quickFacts": {"mainMap": {"value": [secret]}, "population": {"value": "2,400"}}}}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let a = world.view(region, &world.a.cookie).await.unwrap();
    assert!(a["sheet"]["quickFacts"].get("mainMap").is_none());
}

/// Pages and revisions saved while a main map held one map id (stored sheet format 1) read as a
/// list of that map: the page, the revision's diff and its restore, and the next save writes the
/// sheet in format 2.
#[tokio::test]
async fn sheets_saved_with_one_main_map_read_as_a_list_of_one() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let first = world.map(universe, "Vale map", everyone()).await;
    let second = world.map(universe, "War map", everyone()).await;
    let site = world
        .typed_page(
            universe,
            "site",
            "The Goose",
            everyone(),
            json!({"quickFacts": {"mainMap": {"value": [first]}}}),
            None,
        )
        .await;
    let revisions = || async {
        let response = world
            .app
            .get_as(&format!("/api/v1/pages/{site}/revisions"), &world.dm.cookie)
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        body_json(response).await
    };
    let list = revisions().await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    let revision: Uuid = list[0]["id"].as_str().unwrap().parse().unwrap();

    // The row and the revision as the release before lists wrote them; the revision is an hour
    // old, so the next save starts a new one.
    let v1 = json!({"v": 1, "data": {"quickFacts": {"mainMap": {"value": first}}}});
    let mut snapshot = v1.clone();
    snapshot["kind"] = json!("site");
    let mut conn = world.app.db.writer.acquire().await.unwrap();
    sqlx::query("UPDATE pages SET sheet = ?1 WHERE id = ?2")
        .bind(v1.to_string())
        .bind(site)
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE page_revisions SET snapshot = json_set(snapshot, '$.sheet', json(?1)),
         created_at = created_at - 3600000, updated_at = updated_at - 3600000 WHERE id = ?2",
    )
    .bind(snapshot.to_string())
    .bind(revision)
    .execute(&mut *conn)
    .await
    .unwrap();
    drop(conn);
    let stored_format = || async {
        let format: i64 = sqlx::query_scalar("SELECT json_extract(sheet, '$.v') FROM pages WHERE id = ?")
            .bind(site)
            .fetch_one(&world.app.db.reader)
            .await
            .unwrap();
        format
    };
    assert_eq!(stored_format().await, 1);

    for cookie in [&world.dm.cookie, &world.a.cookie] {
        let view = world.view(site, cookie).await.unwrap();
        assert_eq!(view["sheet"]["quickFacts"]["mainMap"]["value"], json!([first]));
    }
    // The revision differs from the page in nothing.
    let detail_uri = format!("/api/v1/pages/{site}/revisions/{revision}");
    let response = world.app.get_as(&detail_uri, &world.dm.cookie).await;
    assert_eq!(response.status(), StatusCode::OK);
    let detail = body_json(response).await;
    assert_eq!(detail["widensAudience"], false, "{detail}");
    let changes = detail["changes"].as_array().unwrap();
    assert!(changes.iter().all(|line| line["kind"] == "unchanged"), "{detail}");
    assert!(
        changes
            .iter()
            .any(|line| line["text"] == format!("quickFacts.mainMap: map:{first}")),
        "{detail}"
    );

    // A save writes format 2; the old revision then shows only the map added since.
    let response = world
        .update_page(
            site,
            json!({"sheet": {"quickFacts": {"mainMap": {"value": [first, second]}}}}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(stored_format().await, 2);
    assert_eq!(revisions().await.as_array().unwrap().len(), 2);
    let detail = body_json(world.app.get_as(&detail_uri, &world.dm.cookie).await).await;
    let changed: Vec<(&str, &str)> = detail["changes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|line| line["kind"] != "unchanged")
        .map(|line| (line["kind"].as_str().unwrap(), line["text"].as_str().unwrap()))
        .collect();
    let added = format!("quickFacts.mainMap: map:{second}");
    assert_eq!(changed.len(), 1, "{detail}");
    assert_eq!(changed[0].1, added, "{detail}");

    // Restoring the old revision brings back the list of one.
    let version = world.version(site).await;
    let response = world
        .app
        .post(
            &format!("{detail_uri}/restore"),
            Some(&world.dm.cookie),
            json!({"version": version}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let view = world.view(site, &world.a.cookie).await.unwrap();
    assert_eq!(view["sheet"]["quickFacts"]["mainMap"], json!({"value": [first]}));
    assert_eq!(stored_format().await, 2);
}

/// A page's "On maps" lists the areas linking to it that its viewer may see, live: no derive job
/// stands between a reveal and the list (ADR-134).
#[tokio::test]
async fn pages_list_the_areas_their_viewer_may_see() {
    let world = World::new().await;
    let universe = world.universe("Aldermoor", everyone()).await;
    let region = world
        .typed_page(universe, "region", "The Vale", everyone(), json!({}), None)
        .await;
    let open = world.map(universe, "Vale map", everyone()).await;
    let secret = world.map(universe, "War map", dm_only()).await;
    world.map_image(open, 400, 300, 26).await;
    world.map_image(secret, 400, 300, 27).await;
    let hidden_group = world.map_part(open, "groups", json!({"name": "Plots"})).await;
    let rect = json!({"kind": "rectangle", "x": 1, "y": 1, "width": 50, "height": 50});
    let add = |map: Uuid, label: &str, extra: Value| {
        let world = &world;
        let mut request = json!({"shape": rect, "label": label, "link": {"page": region}});
        for (key, value) in extra.as_object().unwrap() {
            request[key] = value.clone();
        }
        async move { world.map_part(map, "areas", request).await }
    };
    let heartland = add(open, "Vale heartland", json!({"audience": everyone()})).await;
    add(open, "Secret hollow", json!({"audience": only(&[world.b.id])})).await;
    let muster = add(secret, "Muster field", json!({"audience": everyone()})).await;
    add(
        open,
        "Plotted ground",
        json!({"audience": everyone(), "groupId": hidden_group}),
    )
    .await;

    let a = world.view(region, &world.a.cookie).await.unwrap();
    assert_eq!(
        a["derived"]["areas"],
        json!([{"map": {"id": open, "title": "Vale map"}, "areaId": heartland, "label": "Vale heartland"}])
    );
    let text = a.to_string();
    for word in ["Secret hollow", "Muster", "Plotted", "War map"] {
        assert!(!text.contains(word), "{word} leaks: {text}");
    }
    let b = world.view(region, &world.b.cookie).await.unwrap();
    assert_eq!(placed(&b, "areas"), ["Secret hollow", "Vale heartland"]);
    let dm = world.view(region, &world.dm.cookie).await.unwrap();
    assert_eq!(
        placed(&dm, "areas"),
        [
            "Plotted ground",
            "Secret hollow",
            "Vale heartland",
            "Muster field"
        ]
    );

    // Revealing the war map shows its area at once, with no derive job in between.
    world.app.state.derive.pause();
    let response = patch(
        &world,
        &format!("/api/v1/maps/{secret}"),
        json!({"audience": everyone()}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let a = world.view(region, &world.a.cookie).await.unwrap();
    assert_eq!(placed(&a, "areas"), ["Vale heartland", "Muster field"]);
    assert_eq!(a["derived"]["areas"][1]["areaId"], muster.to_string());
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
    world
        .map_part(
            map,
            "areas",
            json!({"shape": {"kind": "circle", "x": 50, "y": 50, "radius": 20}, "label": "A's grove",
                   "audience": only(&[world.a.id])}),
        )
        .await;
    world
        .map_part(
            map,
            "areas",
            json!({"shape": {"kind": "rectangle", "x": 100, "y": 100, "width": 20, "height": 20},
                   "label": "Hidden field"}),
        )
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

/// The maps each sheet names (ADR-122): saves keep them, and migration 0009 finds the same ones in
/// sheets saved before it.
#[tokio::test]
async fn the_maps_a_sheet_names_are_recorded_by_saves_and_by_the_migration() {
    let world = World::new().await;
    let open = world.universe("Open", everyone()).await;
    let first = world.map(open, "First", everyone()).await;
    let second = world.map(open, "Second", dm_only()).await;
    let region = world
        .typed_page(
            open,
            "region",
            "Region",
            everyone(),
            json!({"quickFacts": {"mainMap": {"value": [first]}}}),
            None,
        )
        .await;
    let site = world
        .typed_page(
            open,
            "site",
            "Site",
            everyone(),
            json!({"quickFacts": {"mainMap": {"value": [second], "audience": dm_only()}}}),
            None,
        )
        .await;
    world
        .typed_page(open, "region", "No map", everyone(), json!({}), None)
        .await;
    let refs = || async {
        let rows: Vec<(Uuid, Uuid)> =
            sqlx::query_as("SELECT page_id, map_id FROM page_map_refs ORDER BY page_id, map_id")
                .fetch_all(&world.app.db.reader)
                .await
                .unwrap();
        rows
    };
    let mut expected = vec![(region, first), (site, second)];
    expected.sort();
    assert_eq!(refs().await, expected);

    // A save that changes the field moves the rows: one per listed map, whatever its place.
    let response = world
        .update_page(
            region,
            json!({"sheet": {"quickFacts": {"mainMap": {"value": [second, first]}}}}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut expected = vec![(region, first), (region, second), (site, second)];
    expected.sort();
    assert_eq!(refs().await, expected);
    let response = world
        .update_page(
            region,
            json!({"sheet": {"quickFacts": {"mainMap": {"value": [second]}}}}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut expected = vec![(region, second), (site, second)];
    expected.sort();
    assert_eq!(refs().await, expected);
    let response = world
        .update_page(
            region,
            json!({"sheet": {"quickFacts": {"mainMap": {"value": [first, second]}}}}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut expected = vec![(region, first), (region, second), (site, second)];
    expected.sort();
    assert_eq!(refs().await, expected);

    // The migration's backfill, run on these sheets, finds the same rows: in lists, and in a sheet
    // still stored with one map id (format 1).
    let migration = include_str!("../migrations/0009_map_refs.sql");
    let start = migration.find("INSERT OR IGNORE INTO page_map_refs").unwrap();
    let backfill = &migration[start..start + migration[start..].find(';').unwrap()];
    let mut conn = world.app.db.writer.acquire().await.unwrap();
    let v1 = json!({"v": 1, "data": {"quickFacts": {"mainMap": {"value": second, "audience": dm_only()}}}});
    sqlx::query("UPDATE pages SET sheet = ?1 WHERE id = ?2")
        .bind(v1.to_string())
        .bind(site)
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query("DELETE FROM page_map_refs")
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(backfill.to_owned()))
        .execute(&mut *conn)
        .await
        .unwrap();
    drop(conn);
    assert_eq!(refs().await, expected);
}
