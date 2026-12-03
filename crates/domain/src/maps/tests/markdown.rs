//! Lore Markdown for maps: a player's text never holds what the projection hid.

use super::*;

fn markdown_for(viewer: &Viewer) -> String {
    let all = Audience::AllPlayers;
    let mut world = World::default();
    world.pages = vec![page(40, all.clone(), false), page(41, Audience::Dm, false)];
    world.layers = vec![
        layer(60, LayerKind::Floor, all.clone()),
        layer(61, LayerKind::Overlay, Audience::Dm),
    ];
    world.groups = vec![group(70, all.clone()), group(71, Audience::Dm)];
    let mut open = pin(1, all.clone());
    open.link = Some(PinLink::Page(Uuid::from_u128(40)));
    open.group = Some(Uuid::from_u128(70));
    open.floor = Some(Uuid::from_u128(60));
    open.description = Some(pin_doc(json!([
        paragraph("Open *door*"),
        mention(Uuid::from_u128(41), "zqhiddenlabel")
    ])));
    let mut hidden_link = pin(2, all.clone());
    hidden_link.link = Some(PinLink::Page(Uuid::from_u128(41)));
    let mut dm_pin = pin(3, Audience::Dm);
    dm_pin.label = "zqdmpinzq".into();
    world.pins = vec![open, hidden_link, dm_pin];
    let mut open_area = area(5, all.clone());
    open_area.link = Some(PinLink::Page(Uuid::from_u128(40)));
    open_area.group = Some(Uuid::from_u128(70));
    open_area.label = "Market *square*".into();
    open_area.description = Some(pin_doc(json!([paragraph("Busy area")])));
    let mut hidden_area_link = area(6, all.clone());
    hidden_area_link.link = Some(PinLink::Page(Uuid::from_u128(41)));
    let mut dm_area = area(7, Audience::Dm);
    dm_area.label = "zqdmareazq".into();
    let mut circle = area(8, all.clone());
    circle.shape = AreaShape::Circle {
        x: 3.0,
        y: 4.0,
        radius: 5.0,
    };
    world.areas = vec![open_area, hidden_area_link, dm_area, circle];
    let mut record = map(all.clone());
    record.depicts = Some(Uuid::from_u128(40));
    record.scale = Some(MapScale {
        distance: 5.0,
        unit: "miles".into(),
    });
    record.description = Some(
        validate(
            &json!({"type": "doc", "content": [
                paragraph("The vale."),
                {"type": "secretBlock", "attrs": {"id": null, "audience": {"kind": "dm"}, "label": null},
                 "content": [paragraph("zqmapsecretzq")]},
            ]}),
            Profile::MapDescription,
        )
        .unwrap(),
    );
    let progress = HashMap::new();
    let open_universe = universe(all);
    let ctx = MapContext {
        universe: &open_universe,
        images: &world.images,
        layers: &world.layers,
        groups: &world.groups,
        pins: &world.pins,
        areas: &world.areas,
        pages: &world.pages,
        maps: &world.maps,
        progress: &progress,
    };
    let view = project_map(viewer, &record, &ctx).unwrap();
    map_markdown(&view, &|_| None)
}

#[test]
fn a_players_map_leaves_out_everything_hidden() {
    let text = markdown_for(&player(A));
    assert!(text.starts_with("# The Vale\n"), "{text}");
    assert!(text.contains("**Depicts:** [[Page 40|page:"), "{text}");
    assert!(text.contains("## Description\n\nThe vale."), "{text}");
    assert!(text.contains("One image pixel is 5 miles."), "{text}");
    assert!(text.contains("Layer 60 (floor"), "{text}");
    assert!(text.contains("Group 70 (wax, castle, on by default)"), "{text}");
    assert!(
        text.contains("- **Pin 1** (x 10, y 20; group Group 70; floor Layer 60) → [[Page 40|page:"),
        "{text}"
    );
    assert!(text.contains("Open \\*door\\*"), "{text}");
    assert!(
        text.contains("zqhiddenlabel"),
        "a hidden mention keeps its label: {text}"
    );
    assert!(
        text.contains("- **Pin 2** (x 10, y 20)\n") || text.ends_with("- **Pin 2** (x 10, y 20)\n"),
        "{text}"
    );
    assert!(
        text.contains("- **Market \\*square\\*** (rectangle at x 10, y 20, 2 wide, 2 high; group Group 70) → [[Page 40|page:"),
        "{text}"
    );
    assert!(text.contains("Busy area"), "{text}");
    assert!(text.contains("- **Area 6** (rectangle"), "{text}");
    assert!(
        text.contains("- **Area 8** (circle at x 3, y 4, radius 5)"),
        "{text}"
    );
    for denied in [
        "zqdmareazq",
        "zqmapsecretzq",
        "zqdmpinzq",
        "Layer 61",
        "Group 71",
        ":::secret",
        "DM info",
        &Uuid::from_u128(41).to_string(),
    ] {
        assert!(!text.contains(denied), "{denied} in {text}");
    }
}

#[test]
fn a_dms_map_has_everything_and_dm_info() {
    let text = markdown_for(&dm());
    assert!(
        text.contains(":::secret{audience=\"dm\"}\nzqmapsecretzq\n:::"),
        "{text}"
    );
    assert!(text.contains("zqdmpinzq"), "{text}");
    assert!(text.contains("zqdmareazq"), "{text}");
    assert!(text.contains("area `"), "still hidden lists the area: {text}");
    assert!(text.contains("Layer 61 (overlay"), "{text}");
    assert!(text.contains("Group 71"), "{text}");
    assert!(text.contains("## DM info"), "{text}");
    assert!(text.contains(&Uuid::from_u128(41).to_string()), "{text}");
}

#[test]
fn a_dms_map_names_the_ids_the_map_tools_take_and_a_players_does_not() {
    let dm_text = markdown_for(&dm());
    let player_text = markdown_for(&player(A));
    for id in [60u128, 70, 1, 5] {
        let id = Uuid::from_u128(id);
        assert!(dm_text.contains(&format!("· id `{id}`")), "{id}: {dm_text}");
        assert!(!player_text.contains(&id.to_string()), "{id}: {player_text}");
    }
}

#[test]
fn a_single_part_reads_with_its_audience_and_what_narrows_it() {
    let mut world = World::default();
    world.groups = vec![group(70, Audience::Dm)];
    let mut open = pin(1, Audience::AllPlayers);
    open.group = Some(Uuid::from_u128(70));
    world.pins = vec![open, pin(2, Audience::Dm)];
    world.areas = vec![area(5, Audience::Dm)];
    let progress = HashMap::new();
    let open_universe = universe(Audience::AllPlayers);
    let ctx = MapContext {
        universe: &open_universe,
        images: &world.images,
        layers: &world.layers,
        groups: &world.groups,
        pins: &world.pins,
        areas: &world.areas,
        pages: &world.pages,
        maps: &world.maps,
        progress: &progress,
    };
    let view = project_map(&dm(), &map(Audience::AllPlayers), &ctx).unwrap();
    let narrowed = map_part_markdown(&view, PartRef::Pin(Uuid::from_u128(1)), &|_| None).unwrap();
    assert!(narrowed.contains("Audience set: all players."), "{narrowed}");
    assert!(
        narrowed.contains("Effective audience: dm (a container"),
        "{narrowed}"
    );
    let plain = map_part_markdown(&view, PartRef::Area(Uuid::from_u128(5)), &|_| None).unwrap();
    assert!(!plain.contains("Effective audience"), "{plain}");
    assert!(map_part_markdown(&view, PartRef::Pin(Uuid::from_u128(77)), &|_| None).is_none());
    assert!(project_pin_part(&view, Uuid::from_u128(2)).is_some());
    assert!(project_area_part(&view, Uuid::from_u128(2)).is_none());
}
