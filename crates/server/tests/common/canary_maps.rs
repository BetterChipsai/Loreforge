//! Maps for the leak canary (SPEC §8, §11): a sentinel in every hideable map slot (titles,
//! descriptions and their secret blocks, base labels, layer and group names, pin and area labels
//! and descriptions, scale units), hidden ids, and the ETags of every image file, each with a
//! hand-written list of who may see it. Each container level is the narrowing one in turn:
//! universe, map, layer, group, floor, and pin or area (ADR-134). Maps hidden by their own audience
//! or their universe also reach visible pages: they depict an open region, their pins and areas
//! lead to the open page, open pins and areas lead to them, and open regions name them as main
//! map.

use axum::http::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

use super::canary::Who;
use super::{World, dm_only, doc, everyone, header, mention, only, paragraph};

/// Tiles the canary asks for, of every image id: one that exists on every tiled image, one that
/// exists only on some.
pub const TILES: [(u8, u32, u32); 2] = [(0, 0, 0), (1, 1, 0)];

pub struct PlantedMaps {
    /// Sentinels with the players (besides DMs) who may see them.
    pub secrets: Vec<(String, Vec<Who>)>,
    /// Every map, layer, group, pin, area and page id the fixture made, for path parameters.
    pub ids: Vec<Uuid>,
    /// Every map image, for the file endpoints.
    pub images: Vec<Uuid>,
    /// Two maps everyone sees, for the sheets' map fields (one planted, one to change to).
    pub field_maps: (Uuid, Uuid),
    /// For the invisible-mutation suite: DM writes that change only what B may not see (PATCH
    /// path and body), parts B can't see added (POST path and body), and images replaced where B
    /// can't see them (upload paths).
    pub changes_for_b: Vec<(String, Value)>,
    pub additions_for_b: Vec<(String, Value)>,
    pub uploads_for_b: Vec<String>,
    /// Maps and images, with the players who may see them, for the hidden-vs-missing probes.
    pub probes: Vec<(Uuid, Vec<Who>)>,
}

fn sentinel(name: &str) -> String {
    format!("zq{name}zq")
}

struct Plant {
    secrets: Vec<(String, Vec<Who>)>,
    probes: Vec<(Uuid, Vec<Who>)>,
}

impl Plant {
    fn hide(&mut self, name: &str, who: &[Who]) -> String {
        let value = sentinel(name);
        self.secrets.push((value.clone(), who.to_vec()));
        value
    }

    fn id(&mut self, id: Uuid, who: &[Who]) {
        self.secrets.push((id.to_string(), who.to_vec()));
    }
}

/// Uploads an image and plants its id and the ETags of the files the canary fetches.
async fn image(
    world: &World,
    plant: &mut Plant,
    path: &str,
    size: (u32, u32),
    seed: u16,
    who: &[Who],
) -> Uuid {
    let id = upload(world, plant, path, size, seed, who).await;
    plant.probes.push((id, who.to_vec()));
    id
}

async fn upload(
    world: &World,
    plant: &mut Plant,
    path: &str,
    size: (u32, u32),
    seed: u16,
    who: &[Who],
) -> Uuid {
    let id = world
        .map_image_at(path, &super::test_map_png(size.0, size.1, seed))
        .await;
    plant.id(id, who);
    let mut files = vec![
        format!("/api/v1/map-images/{id}/thumb"),
        format!("/api/v1/map-images/{id}/image"),
    ];
    files.extend(
        TILES
            .iter()
            .map(|(z, x, y)| format!("/api/v1/map-images/{id}/tiles/{z}/{x}/{y}")),
    );
    let mut found = 0;
    for file in files {
        let response = world.app.get_as(&file, &world.dm.cookie).await;
        if response.status() == StatusCode::OK {
            found += 1;
            let etag = header(&response, "etag").unwrap().to_lowercase();
            plant.secrets.push((etag, who.to_vec()));
        }
    }
    assert!(found >= 2, "the canary fetches each map image's files");
    id
}

/// Plants the maps. `pages` are the canary's open page, DM-only page and A's page; `universes`
/// its open, DM-only and A's universes.
pub async fn plant(world: &World, universes: (Uuid, Uuid, Uuid), pages: (Uuid, Uuid, Uuid)) -> PlantedMaps {
    use Who::{PlayerA, PlayerB};
    let (open_universe, dm_universe, a_universe) = universes;
    let (page_open, page_dm, page_a) = pages;
    let (a, b) = (world.a.id, world.b.id);
    let both = [PlayerA, PlayerB];
    let mut plant = Plant {
        secrets: Vec::new(),
        probes: Vec::new(),
    };
    let mut ids = Vec::new();
    let mut images = Vec::new();
    let mut probes: Vec<(Uuid, Vec<Who>)> = Vec::new();

    // A DM-only region the open map depicts: its title and id must not travel with the map.
    let region = world
        .typed_page(
            open_universe,
            "region",
            &plant.hide("mapdepictsdm", &[]),
            dm_only(),
            json!({}),
            None,
        )
        .await;
    plant.id(region, &[]);
    ids.push(region);
    // An open region that maps hidden by their own audience or by their universe depict: its
    // "Maps" must list only those its viewer may see.
    let region_open = world
        .typed_page(
            open_universe,
            "region",
            "Region on hidden maps",
            everyone(),
            json!({}),
            None,
        )
        .await;
    ids.push(region_open);

    let map_dm = world
        .map_with(
            json!({"universeId": open_universe, "title": plant.hide("mapdmtitle", &[]),
            "description": doc(vec![paragraph(&plant.hide("mapdmdesc", &[]))]), "audience": dm_only(),
            "depictsPageId": region_open}),
        )
        .await;
    let description = doc(vec![
        paragraph(&plant.hide("mapopendesc", &both)),
        json!({"type": "secretBlock", "attrs": {"id": null, "audience": only(&[a]), "label": plant.hide("mapdesclabela", &[])},
               "content": [paragraph(&plant.hide("mapdescsecreta", &[PlayerA]))]}),
        json!({"type": "secretBlock", "attrs": {"id": null, "audience": dm_only(), "label": null},
               "content": [paragraph(&plant.hide("mapdescsecretdm", &[]))]}),
        mention(page_dm, &plant.hide("mapdescmention", &both)),
    ]);
    let map_open = world
        .map_with(json!({"universeId": open_universe, "title": plant.hide("mapopentitle", &both),
            "description": description, "baseLabel": plant.hide("mapbaselabel", &both), "audience": everyone(),
            "depictsPageId": region, "scale": {"distance": 2.5, "unit": plant.hide("mapscaleunit", &both)}}))
        .await;
    images.push(
        image(
            world,
            &mut plant,
            &format!("maps/{map_open}/image"),
            (4200, 20),
            101,
            &both,
        )
        .await,
    );

    // Layers: open, A's floor, DM-only overlay; each with an image of its own.
    let overlay_open = world
        .map_part(
            map_open,
            "layers",
            json!({"kind": "overlay", "name": plant.hide("mapoverlayopen", &both),
            "audience": everyone()}),
        )
        .await;
    let floor_a = world
        .map_part(
            map_open,
            "layers",
            json!({"kind": "floor", "name": plant.hide("mapfloora", &[PlayerA]),
            "audience": only(&[a])}),
        )
        .await;
    let overlay_dm = world
        .map_part(
            map_open,
            "layers",
            json!({"kind": "overlay", "name": plant.hide("mapoverlaydm", &[]),
            "audience": dm_only()}),
        )
        .await;
    for (layer, size, seed, who) in [
        (overlay_open, (4200, 20), 102, &both[..]),
        (floor_a, (64, 20), 103, &[PlayerA][..]),
        (overlay_dm, (4200, 24), 104, &[][..]),
    ] {
        images.push(
            image(
                world,
                &mut plant,
                &format!("map-layers/{layer}/image"),
                size,
                seed,
                who,
            )
            .await,
        );
    }

    let group_open = world
        .map_part(
            map_open,
            "groups",
            json!({"name": plant.hide("mapgroupopen", &both), "audience": everyone()}),
        )
        .await;
    let group_a = world
        .map_part(
            map_open,
            "groups",
            json!({"name": plant.hide("mapgroupa", &[PlayerA]), "audience": only(&[a])}),
        )
        .await;
    let group_dm = world
        .map_part(
            map_open,
            "groups",
            json!({"name": plant.hide("mapgroupdm", &[]), "audience": dm_only()}),
        )
        .await;

    let pin = |request: Value| {
        let world = &world;
        async move { world.map_part(map_open, "pins", request).await }
    };
    let pin_open = pin(json!({"x": 10, "y": 5, "label": plant.hide("mappinopen", &both),
        "description": doc(vec![paragraph(&plant.hide("mappinopendesc", &both))]),
        "link": {"page": page_open}, "groupId": group_open, "audience": everyone()}))
    .await;
    let pin_a = pin(
        json!({"x": 11, "y": 5, "label": plant.hide("mappina", &[PlayerA]),
        "description": doc(vec![paragraph(&plant.hide("mappinadesc", &[PlayerA]))]),
        "link": {"page": page_open}, "audience": only(&[a])}),
    )
    .await;
    let pin_b = pin(
        json!({"x": 12, "y": 5, "label": plant.hide("mappinb", &[PlayerB]),
        "link": {"page": page_open}, "audience": only(&[b])}),
    )
    .await;
    let pin_dm = pin(json!({"x": 13, "y": 5, "label": plant.hide("mappindm", &[]),
        "description": doc(vec![paragraph(&plant.hide("mappindmdesc", &[]))]), "link": {"page": page_open}}))
    .await;
    let pin_group_a = pin(
        json!({"x": 14, "y": 5, "label": plant.hide("mappingroupa", &[PlayerA]),
        "groupId": group_a, "audience": everyone()}),
    )
    .await;
    let pin_group_dm = pin(json!({"x": 15, "y": 5, "label": plant.hide("mappingroupdm", &[]),
        "groupId": group_dm, "audience": everyone()}))
    .await;
    let pin_floor_a = pin(
        json!({"x": 16, "y": 5, "label": plant.hide("mappinfloora", &[PlayerA]),
        "floorId": floor_a, "audience": everyone()}),
    )
    .await;
    // Pins whose link targets players can't see: only their own label shows.
    let pin_links = [
        pin(
            json!({"x": 17, "y": 5, "label": plant.hide("mappinlinkpagedm", &both),
            "link": {"page": page_dm}, "audience": everyone()}),
        )
        .await,
        pin(
            json!({"x": 18, "y": 5, "label": plant.hide("mappinlinkpagea", &both),
            "link": {"page": page_a}, "audience": everyone()}),
        )
        .await,
        pin(
            json!({"x": 19, "y": 5, "label": plant.hide("mappinlinkmapdm", &both),
            "link": {"map": map_dm}, "audience": everyone()}),
        )
        .await,
        pin(
            json!({"x": 20, "y": 5, "label": "Rumoured cellar", "audience": everyone(),
            "description": doc(vec![mention(page_dm, &plant.hide("mappinmention", &both))])}),
        )
        .await,
    ];
    for (id, who) in [
        (map_dm, &[][..]),
        (floor_a, &[PlayerA][..]),
        (overlay_dm, &[][..]),
        (group_a, &[PlayerA][..]),
        (group_dm, &[][..]),
        (pin_a, &[PlayerA][..]),
        (pin_b, &[PlayerB][..]),
        (pin_dm, &[][..]),
        (pin_group_a, &[PlayerA][..]),
        (pin_group_dm, &[][..]),
        (pin_floor_a, &[PlayerA][..]),
    ] {
        plant.id(id, who);
    }
    ids.extend([
        map_open,
        map_dm,
        overlay_open,
        floor_a,
        overlay_dm,
        group_open,
        group_a,
        group_dm,
        pin_open,
        pin_a,
        pin_b,
        pin_dm,
        pin_group_a,
        pin_group_dm,
        pin_floor_a,
    ]);
    ids.extend(pin_links);

    // Areas (ADR-134), the same grid as the pins, east of them. The base image is 4200x20, so the
    // shapes stay within y 0..20.
    let area = |request: Value| {
        let world = &world;
        async move { world.map_part(map_open, "areas", request).await }
    };
    let rect = |x: f64| json!({"kind": "rectangle", "x": x, "y": 2, "width": 5, "height": 5});
    let area_open = area(json!({"shape": {"kind": "polygon", "points": [{"x": 40, "y": 2}, {"x": 60, "y": 2}, {"x": 50, "y": 15}]},
        "label": plant.hide("mapareaopen", &both),
        "description": doc(vec![paragraph(&plant.hide("mapareaopendesc", &both))]),
        "link": {"page": page_open}, "groupId": group_open, "audience": everyone()}))
    .await;
    let area_a = area(
        json!({"shape": rect(62.0), "label": plant.hide("mapareaa", &[PlayerA]),
        "description": doc(vec![paragraph(&plant.hide("mapareaadesc", &[PlayerA]))]),
        "link": {"page": page_open}, "audience": only(&[a])}),
    )
    .await;
    let area_b = area(json!({"shape": {"kind": "circle", "x": 75, "y": 10, "radius": 3},
        "label": plant.hide("mapareab", &[PlayerB]), "link": {"page": page_open}, "audience": only(&[b])}))
    .await;
    let area_dm = area(json!({"shape": rect(80.0), "label": plant.hide("mapareadm", &[]),
        "description": doc(vec![paragraph(&plant.hide("mapareadmdesc", &[]))]), "link": {"page": page_open}}))
    .await;
    let area_group_a = area(
        json!({"shape": rect(86.0), "label": plant.hide("mapareagroupa", &[PlayerA]),
        "groupId": group_a, "link": {"page": page_open}, "audience": everyone()}),
    )
    .await;
    let area_group_dm = area(
        json!({"shape": rect(92.0), "label": plant.hide("mapareagroupdm", &[]),
        "groupId": group_dm, "link": {"page": page_open}, "audience": everyone()}),
    )
    .await;
    let area_floor_a = area(
        json!({"shape": rect(98.0), "label": plant.hide("mapareafloora", &[PlayerA]),
        "floorId": floor_a, "link": {"page": page_open}, "audience": everyone()}),
    )
    .await;
    // Areas whose link targets players can't see: only their own label shows (INV-5).
    let area_links = [
        area(
            json!({"shape": rect(104.0), "label": plant.hide("maparealinkpagedm", &both),
            "link": {"page": page_dm}, "audience": everyone()}),
        )
        .await,
        area(
            json!({"shape": rect(110.0), "label": plant.hide("maparealinkpagea", &both),
            "link": {"page": page_a}, "audience": everyone()}),
        )
        .await,
        area(
            json!({"shape": rect(116.0), "label": plant.hide("maparealinkmapdm", &both),
            "link": {"map": map_dm}, "audience": everyone()}),
        )
        .await,
        area(
            json!({"shape": rect(122.0), "label": "Rumoured marsh", "audience": everyone(),
            "description": doc(vec![mention(page_dm, &plant.hide("mapareamention", &both))])}),
        )
        .await,
    ];
    for (id, who) in [
        (area_a, &[PlayerA][..]),
        (area_b, &[PlayerB][..]),
        (area_dm, &[][..]),
        (area_group_a, &[PlayerA][..]),
        (area_group_dm, &[][..]),
        (area_floor_a, &[PlayerA][..]),
    ] {
        plant.id(id, who);
    }
    ids.extend([
        area_open,
        area_a,
        area_b,
        area_dm,
        area_group_a,
        area_group_dm,
        area_floor_a,
    ]);
    ids.extend(area_links);

    // The DM-only map has an image and a pin of its own.
    images.push(
        image(
            world,
            &mut plant,
            &format!("maps/{map_dm}/image"),
            (40, 30),
            105,
            &[],
        )
        .await,
    );
    // Its pin leads to the open page: that page's "On maps" must not show it.
    let dm_map_pin = world
        .map_part(
            map_dm,
            "pins",
            json!({"x": 1, "y": 1, "label": plant.hide("mapdmpin", &[]), "audience": everyone(),
                   "link": {"page": page_open}}),
        )
        .await;
    plant.id(dm_map_pin, &[]);
    ids.push(dm_map_pin);
    // And an area leading there too.
    let hidden_area = |map: Uuid, label: String| {
        let world = &world;
        async move {
            world
                .map_part(
                    map,
                    "areas",
                    json!({"shape": {"kind": "rectangle", "x": 1, "y": 1, "width": 5, "height": 5},
                           "label": label, "audience": everyone(), "link": {"page": page_open}}),
                )
                .await
        }
    };
    let dm_map_area = hidden_area(map_dm, plant.hide("mapdmarea", &[])).await;
    plant.id(dm_map_area, &[]);
    ids.push(dm_map_area);

    // A's map; maps narrowed by their universe. Each depicts the open region, and a pin on each
    // leads to the open page.
    let map_a = world
        .map_with(
            json!({"universeId": open_universe, "title": plant.hide("mapatitle", &[PlayerA]),
            "audience": only(&[a]), "depictsPageId": region_open}),
        )
        .await;
    images.push(
        image(
            world,
            &mut plant,
            &format!("maps/{map_a}/image"),
            (40, 30),
            106,
            &[PlayerA],
        )
        .await,
    );
    let a_map_pin = world
        .map_part(
            map_a,
            "pins",
            json!({"x": 1, "y": 1, "label": plant.hide("mapapin", &[PlayerA]), "audience": everyone(),
                   "link": {"page": page_open}}),
        )
        .await;
    let a_map_area = hidden_area(map_a, plant.hide("mapaarea", &[PlayerA])).await;
    let map_in_a_universe = world
        .map_with(
            json!({"universeId": a_universe, "title": plant.hide("mapuniverseatitle", &[PlayerA]),
            "audience": everyone(), "depictsPageId": region_open}),
        )
        .await;
    images.push(
        image(
            world,
            &mut plant,
            &format!("maps/{map_in_a_universe}/image"),
            (40, 30),
            107,
            &[PlayerA],
        )
        .await,
    );
    let map_in_dm_universe = world
        .map_with(
            json!({"universeId": dm_universe, "title": plant.hide("mapuniversedmtitle", &[]),
            "audience": everyone(), "depictsPageId": region_open}),
        )
        .await;
    images.push(
        image(
            world,
            &mut plant,
            &format!("maps/{map_in_dm_universe}/image"),
            (40, 30),
            108,
            &[],
        )
        .await,
    );
    let universe_a_pin = world
        .map_part(
            map_in_a_universe,
            "pins",
            json!({"x": 1, "y": 1, "label": plant.hide("mapuniverseapin", &[PlayerA]),
                   "audience": everyone(), "link": {"page": page_open}}),
        )
        .await;
    let universe_dm_pin = world
        .map_part(
            map_in_dm_universe,
            "pins",
            json!({"x": 1, "y": 1, "label": plant.hide("mapuniversedmpin", &[]),
                   "audience": everyone(), "link": {"page": page_open}}),
        )
        .await;
    let universe_a_area = hidden_area(map_in_a_universe, plant.hide("mapuniverseaarea", &[PlayerA])).await;
    let universe_dm_area = hidden_area(map_in_dm_universe, plant.hide("mapuniversedmarea", &[])).await;
    // Open pins on the open map leading to maps hidden by their universe: only their own labels
    // show (INV-5).
    let universe_links = [
        world
            .map_part(
                map_open,
                "pins",
                json!({"x": 21, "y": 5, "label": plant.hide("mappinlinkuniversedm", &both),
                       "link": {"map": map_in_dm_universe}, "audience": everyone()}),
            )
            .await,
        world
            .map_part(
                map_open,
                "pins",
                json!({"x": 22, "y": 5, "label": plant.hide("mappinlinkuniversea", &both),
                       "link": {"map": map_in_a_universe}, "audience": everyone()}),
            )
            .await,
    ];
    // And open areas leading there.
    let universe_area_links = [
        area(
            json!({"shape": rect(128.0), "label": plant.hide("maparealinkuniversedm", &both),
            "link": {"map": map_in_dm_universe}, "audience": everyone()}),
        )
        .await,
        area(
            json!({"shape": rect(134.0), "label": plant.hide("maparealinkuniversea", &both),
            "link": {"map": map_in_a_universe}, "audience": everyone()}),
        )
        .await,
    ];
    for (id, who) in [
        (map_a, &[PlayerA][..]),
        (a_map_pin, &[PlayerA][..]),
        (map_in_a_universe, &[PlayerA][..]),
        (map_in_dm_universe, &[][..]),
        (universe_a_pin, &[PlayerA][..]),
        (universe_dm_pin, &[][..]),
        (a_map_area, &[PlayerA][..]),
        (universe_a_area, &[PlayerA][..]),
        (universe_dm_area, &[][..]),
    ] {
        plant.id(id, who);
    }
    ids.extend([
        map_a,
        a_map_pin,
        map_in_a_universe,
        map_in_dm_universe,
        universe_a_pin,
        universe_dm_pin,
        a_map_area,
        universe_a_area,
        universe_dm_area,
    ]);
    ids.extend(universe_links);
    ids.extend(universe_area_links);
    probes.extend([
        (map_open, both.to_vec()),
        (map_dm, Vec::new()),
        (map_a, vec![PlayerA]),
        (map_in_a_universe, vec![PlayerA]),
        (map_in_dm_universe, Vec::new()),
    ]);
    probes.extend(plant.probes.iter().cloned());

    // Regions whose open maps field lists the open map and then the DM-only map, or an open map
    // in a universe the viewer can't see: for them the list holds the open map alone.
    for (title, hidden_map) in [
        ("Region with a secret map", map_dm),
        ("Region with a far map", map_in_dm_universe),
        ("Region with A's far map", map_in_a_universe),
    ] {
        let hidden_main = world
            .typed_page(
                open_universe,
                "region",
                title,
                everyone(),
                json!({"quickFacts": {"mainMap": {"value": [map_open, hidden_map]}}}),
                None,
            )
            .await;
        ids.push(hidden_main);
    }

    // Two open maps for the sheets' map fields: nothing secret in them.
    let field_maps = (
        world.map(open_universe, "Field map one", everyone()).await,
        world.map(open_universe, "Field map two", everyone()).await,
    );
    ids.extend([field_maps.0, field_maps.1]);

    // Writes B can't see (the invisible-mutation suite applies them and compares B's responses).
    // The hidden pin and area come to mention the open page and lead to an open map: neither may
    // show up in B's `mentions`, B's "On maps" or anywhere else.
    let changes_for_b = vec![
        (
            format!("/api/v1/pins/{pin_a}"),
            json!({"label": "zqchangedzq", "x": 99, "showLabel": false}),
        ),
        (
            format!("/api/v1/pins/{pin_dm}"),
            json!({"description": doc(vec![paragraph("zqchangedzq"), mention(page_open, "zqchangedzq")]),
                   "link": {"map": field_maps.0}}),
        ),
        (
            format!("/api/v1/pins/{pin_group_dm}"),
            json!({"label": "zqchangedzq", "icon": "skull", "color": "wax"}),
        ),
        (format!("/api/v1/pins/{pin_floor_a}"), json!({"y": 9})),
        (
            format!("/api/v1/map-layers/{floor_a}"),
            json!({"name": "zqchangedzq", "defaultOn": true}),
        ),
        (
            format!("/api/v1/map-layers/{overlay_dm}"),
            json!({"name": "zqchangedzq", "opacity": 0.3, "defaultOn": true}),
        ),
        (
            format!("/api/v1/pin-groups/{group_dm}"),
            json!({"name": "zqchangedzq", "color": "plum", "icon": "skull", "defaultOn": false}),
        ),
        (
            format!("/api/v1/maps/{map_dm}"),
            json!({"title": "zqchangedzq", "scale": {"distance": 3, "unit": "zqchangedzq"},
                   "defaultView": {"x": 5, "y": 5, "zoom": -1}}),
        ),
        (
            format!("/api/v1/maps/{map_a}"),
            json!({"baseLabel": "zqchangedzq"}),
        ),
        (
            format!("/api/v1/areas/{area_a}"),
            json!({"label": "zqchangedzq", "showLabel": false,
                   "shape": {"kind": "rectangle", "x": 140, "y": 1, "width": 5, "height": 5}}),
        ),
        (
            format!("/api/v1/areas/{area_dm}"),
            json!({"description": doc(vec![paragraph("zqchangedzq"), mention(page_open, "zqchangedzq")]),
                   "color": "plum", "link": {"map": field_maps.1}}),
        ),
        (
            format!("/api/v1/areas/{area_group_dm}"),
            json!({"label": "zqchangedzq", "shape": {"kind": "circle", "x": 150, "y": 10, "radius": 3}}),
        ),
        (
            format!("/api/v1/areas/{area_floor_a}"),
            json!({"shape": {"kind": "polygon", "points": [{"x": 160, "y": 1}, {"x": 170, "y": 1}, {"x": 165, "y": 12}]}}),
        ),
        (
            format!("/api/v1/maps/{map_open}/areas"),
            json!({"areaIds": [area_dm], "audience": only(&[a])}),
        ),
        (
            format!("/api/v1/maps/{map_open}"),
            json!({"description": doc(vec![
                paragraph(&sentinel("mapopendesc")),
                json!({"type": "secretBlock", "attrs": {"id": null, "audience": only(&[a]), "label": "zqchangedzq"},
                       "content": [paragraph("zqchangedzq")]}),
                mention(page_dm, &sentinel("mapdescmention")),
            ])}),
        ),
    ];

    let additions_for_b = vec![
        (
            format!("/api/v1/maps/{map_open}/pins"),
            json!({"x": 30, "y": 5, "label": "zqnewhiddenpinzq", "link": {"page": page_open}}),
        ),
        (
            format!("/api/v1/maps/{map_open}/pins"),
            json!({"x": 31, "y": 5, "label": "zqnewgroupedpinzq", "groupId": group_dm, "audience": everyone()}),
        ),
        (
            format!("/api/v1/maps/{map_open}/areas"),
            json!({"shape": {"kind": "rectangle", "x": 180, "y": 1, "width": 5, "height": 5},
                   "label": "zqnewhiddenareazq", "link": {"page": page_open}}),
        ),
        (
            format!("/api/v1/maps/{map_open}/areas"),
            json!({"shape": {"kind": "circle", "x": 190, "y": 10, "radius": 3}, "label": "zqnewgroupedareazq",
                   "groupId": group_dm, "audience": everyone()}),
        ),
        (
            format!("/api/v1/maps/{map_open}/layers"),
            json!({"kind": "floor", "name": "zqnewfloorzq", "audience": only(&[a])}),
        ),
        (
            format!("/api/v1/maps/{map_open}/groups"),
            json!({"name": "zqnewgroupzq"}),
        ),
        (
            "/api/v1/maps".to_owned(),
            json!({"universeId": open_universe, "title": "zqnewmapzq", "depictsPageId": region}),
        ),
    ];
    let uploads_for_b = vec![
        format!("map-layers/{overlay_dm}/image"),
        format!("maps/{map_a}/image"),
    ];

    PlantedMaps {
        secrets: plant.secrets,
        ids,
        images,
        field_maps,
        changes_for_b,
        additions_for_b,
        uploads_for_b,
        probes,
    }
}
