use std::collections::HashMap;

use proptest::prelude::*;
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

use super::*;
use crate::accounts::Role;
use crate::assets::{GrantedFile, ImageFormat};
use crate::audience::Audience;
use crate::pages::{MentionCandidate, PageKind, PageNode};
use crate::richtext::{Doc, Profile, validate};
use crate::universes::UniverseRecord;
use crate::viewer::Viewer;

const A: Uuid = Uuid::from_u128(1);
const B: Uuid = Uuid::from_u128(2);
const DM: Uuid = Uuid::from_u128(99);
const UNIVERSE: Uuid = Uuid::from_u128(0x500);
const MAP: Uuid = Uuid::from_u128(0x600);

fn dm() -> Viewer {
    Viewer::new(DM, Role::Dm)
}

fn player(id: Uuid) -> Viewer {
    Viewer::new(id, Role::Player)
}

fn only(ids: &[Uuid]) -> Audience {
    Audience::players(ids.iter().copied())
}

fn universe(audience: Audience) -> UniverseRecord {
    UniverseRecord {
        id: UNIVERSE,
        name: "Aldermoor".into(),
        summary: None,
        audience,
        home_page_id: None,
        created_at: OffsetDateTime::UNIX_EPOCH,
        updated_at: OffsetDateTime::UNIX_EPOCH,
    }
}

fn map(audience: Audience) -> MapRecord {
    MapRecord {
        id: MAP,
        universe_id: UNIVERSE,
        title: "The Vale".into(),
        description: None,
        base_label: None,
        audience,
        depicts: None,
        scale: None,
        default_view: None,
        created_at: OffsetDateTime::UNIX_EPOCH,
        updated_at: OffsetDateTime::UNIX_EPOCH,
    }
}

fn image(id: u128, layer: Option<Uuid>, width: u32, height: u32, status: ImageStatus) -> MapImageRecord {
    MapImageRecord {
        id: Uuid::from_u128(id),
        map: MAP,
        layer,
        width,
        height,
        format: (status == ImageStatus::Ready).then_some(ImageFormat::Jpeg),
        status,
        error: None,
        created_at: OffsetDateTime::UNIX_EPOCH,
    }
}

fn layer(id: u128, kind: LayerKind, audience: Audience) -> LayerRecord {
    LayerRecord {
        id: Uuid::from_u128(id),
        map: MAP,
        kind,
        name: format!("Layer {id}"),
        audience,
        default_on: false,
        opacity: 0.5,
    }
}

fn group(id: u128, audience: Audience) -> PinGroupRecord {
    PinGroupRecord {
        id: Uuid::from_u128(id),
        map: MAP,
        name: format!("Group {id}"),
        color: PinColor::Wax,
        icon: PinIcon::Castle,
        audience,
        default_on: true,
    }
}

fn pin(id: u128, audience: Audience) -> PinRecord {
    PinRecord {
        id: Uuid::from_u128(id),
        map: MAP,
        x: 10.0,
        y: 20.0,
        label: format!("Pin {id}"),
        show_label: true,
        icon: None,
        color: None,
        description: None,
        link: None,
        floor: None,
        group: None,
        audience,
    }
}

fn area(id: u128, audience: Audience) -> AreaRecord {
    AreaRecord {
        id: Uuid::from_u128(id),
        map: MAP,
        shape: rectangle(10.0, 20.0, 2.0, 2.0),
        label: format!("Area {id}"),
        show_label: true,
        color: None,
        description: None,
        link: None,
        floor: None,
        group: None,
        audience,
    }
}

fn polygon(points: &[(f64, f64)]) -> AreaShape {
    AreaShape::Polygon {
        points: points.iter().map(|&(x, y)| MapPoint { x, y }).collect(),
    }
}

fn rectangle(x: f64, y: f64, width: f64, height: f64) -> AreaShape {
    AreaShape::Rectangle { x, y, width, height }
}

fn circle(x: f64, y: f64, radius: f64) -> AreaShape {
    AreaShape::Circle { x, y, radius }
}

fn pin_doc(content: Value) -> Doc {
    validate(
        &json!({"type": "doc", "content": content}),
        Profile::PinDescription,
    )
    .unwrap()
}

fn paragraph(text: &str) -> Value {
    json!({"type": "paragraph", "content": [{"type": "text", "text": text}]})
}

fn mention(page: Uuid, label: &str) -> Value {
    json!({"type": "paragraph", "content": [{"type": "pageMention", "attrs": {"pageId": page, "label": label}}]})
}

fn page(id: u128, audience: Audience, deleted: bool) -> MentionCandidate {
    MentionCandidate {
        node: PageNode {
            id: Uuid::from_u128(id),
            parent_id: None,
            kind: PageKind::Site,
            title: format!("Page {id}"),
            slug: format!("page-{id}"),
            audience,
            deleted,
        },
        universe_audience: Audience::AllPlayers,
        summary: Some(format!("Summary {id}")),
        image: None,
    }
}

#[derive(Default)]
struct World {
    images: Vec<MapImageRecord>,
    layers: Vec<LayerRecord>,
    groups: Vec<PinGroupRecord>,
    pins: Vec<PinRecord>,
    areas: Vec<AreaRecord>,
    pages: Vec<MentionCandidate>,
    maps: Vec<MapCandidate>,
}

impl World {
    fn project(&self, viewer: &Viewer, universe: &UniverseRecord, record: &MapRecord) -> Option<Value> {
        let progress = HashMap::new();
        let ctx = MapContext {
            universe,
            images: &self.images,
            layers: &self.layers,
            groups: &self.groups,
            pins: &self.pins,
            areas: &self.areas,
            pages: &self.pages,
            maps: &self.maps,
            progress: &progress,
        };
        project_map(viewer, record, &ctx).map(|view| serde_json::to_value(view.get()).unwrap())
    }
}

fn ids(view: &Value, key: &str) -> Vec<String> {
    view[key]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| item["id"].as_str().unwrap().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn native_zoom_fits_the_longer_side_into_one_tile_at_zoom_zero() {
    assert_eq!(native_zoom(1, 1), 0);
    assert_eq!(native_zoom(256, 100), 0);
    assert_eq!(native_zoom(257, 100), 1);
    assert_eq!(native_zoom(4096, 4096), 4);
    assert_eq!(native_zoom(5000, 300), 5);
    assert_eq!(native_zoom(10_000, 10_000), 6);
}

#[test]
fn only_large_images_are_tiled() {
    assert!(TileLayout::for_image(SINGLE_IMAGE_MAX, 100).is_none());
    let layout = TileLayout::for_image(5000, 300).unwrap();
    assert_eq!(layout.max_zoom, 5);
    assert_eq!(layout.level_size(5), (5000, 300));
    assert_eq!(layout.level_size(4), (2500, 150));
    assert_eq!(layout.level_size(0), (157, 10));
    assert_eq!(layout.grid(5), (20, 2));
    assert_eq!(layout.grid(0), (1, 1));
    assert!(layout.contains(5, 19, 1));
    assert!(!layout.contains(5, 20, 0));
    assert!(!layout.contains(6, 0, 0));
    // 5000 = 19 · 256 + 136, and 300 = 256 + 44: the last column and row are padded.
    assert!(layout.is_partial(5, 19, 0));
    assert!(layout.is_partial(5, 0, 1));
    assert!(!layout.is_partial(5, 0, 0));
    assert_eq!(layout.tile_format(ImageFormat::Jpeg, 5, 0, 0), ImageFormat::Jpeg);
    assert_eq!(layout.tile_format(ImageFormat::Jpeg, 5, 19, 0), ImageFormat::Png);
    assert_eq!(layout.tile_format(ImageFormat::Png, 5, 0, 0), ImageFormat::Png);
    let count: u32 = (0..=5)
        .map(|zoom| layout.grid(zoom).0 * layout.grid(zoom).1)
        .sum();
    assert_eq!(layout.tiles().count(), count as usize);
}

#[test]
fn map_files_need_a_ready_image_of_a_visible_owner() {
    let all = Audience::AllPlayers;
    let small = image(1, None, 800, 600, ImageStatus::Ready);
    let big = image(2, None, 5000, 300, ImageStatus::Ready);
    let grant = |viewer: &Viewer, image: &MapImageRecord, map: &Audience, layer: Option<&Audience>, file| {
        grant_map_file(viewer, image, &all, map, layer, file)
    };
    // A visible map: the thumbnail and the whole image, but no tiles of a small image.
    let file = grant(&player(A), &small, &all, None, MapFile::Image).unwrap();
    assert_eq!(file.asset(), small.id);
    assert_eq!(file.file(), GrantedFile::Map(MapFile::Image));
    assert!(grant(&player(A), &small, &all, None, MapFile::Thumb).is_some());
    let tile = MapFile::Tile { zoom: 0, x: 0, y: 0 };
    assert!(grant(&player(A), &small, &all, None, tile).is_none());
    // A large image: tiles in range only, and no whole image.
    assert!(grant(&player(A), &big, &all, None, MapFile::Image).is_none());
    let edge = grant(
        &player(A),
        &big,
        &all,
        None,
        MapFile::Tile { zoom: 5, x: 19, y: 1 },
    )
    .unwrap();
    assert_eq!(edge.format(), ImageFormat::Png);
    assert!(
        grant(
            &player(A),
            &big,
            &all,
            None,
            MapFile::Tile { zoom: 5, x: 20, y: 1 }
        )
        .is_none()
    );
    // Hidden map or layer: nothing, also for the other player.
    assert!(grant(&player(B), &big, &only(&[A]), None, MapFile::Thumb).is_none());
    assert!(grant(&player(A), &big, &all, Some(&Audience::Dm), MapFile::Thumb).is_none());
    // A layer can't widen its map, nor a map its universe (INV-3).
    assert!(grant(&player(B), &big, &only(&[A]), Some(&all), MapFile::Thumb).is_none());
    assert!(grant_map_file(&player(B), &big, &only(&[A]), &all, None, MapFile::Thumb).is_none());
    // DMs pass the audience check, but a file that doesn't exist stays missing.
    assert!(grant(&dm(), &big, &Audience::Dm, None, MapFile::Thumb).is_some());
    assert!(grant(&dm(), &small, &Audience::Dm, None, tile).is_none());
    let processing = image(3, None, 800, 600, ImageStatus::Processing);
    assert!(grant(&dm(), &processing, &all, None, MapFile::Thumb).is_none());
}

#[test]
fn icon_and_colour_keys_are_their_wire_names() {
    for icon in PinIcon::ALL {
        assert_eq!(serde_json::to_value(icon).unwrap(), icon.key());
        assert_eq!(PinIcon::parse(icon.key()), Some(*icon));
    }
    for color in PinColor::ALL {
        assert_eq!(serde_json::to_value(color).unwrap(), color.key());
    }
}

#[test]
fn a_new_base_image_rescales_the_scale() {
    let scale = MapScale {
        distance: 0.05,
        unit: "miles".into(),
    };
    // Twice the pixels for the same area: each pixel covers half the distance.
    let finer = scale.rescaled((2000, 1500), (4000, 3000)).unwrap();
    assert!((finer.distance - 0.025).abs() < 1e-12, "{finer:?}");
    assert_eq!(finer.unit, "miles");
    // Rounding in an export keeps the proportions close enough.
    let rounded = scale.rescaled((1333, 1000), (4000, 3000)).unwrap();
    assert!((rounded.distance - 0.05 / 3.0).abs() < 1e-4, "{rounded:?}");
    // Other proportions fit no one distance per pixel; nor does one out of range.
    assert!(scale.rescaled((2000, 1500), (4000, 1500)).is_none());
    assert!(
        MapScale {
            distance: 9e8,
            unit: "km".into()
        }
        .rescaled((100, 100), (10, 10))
        .is_none()
    );
}

#[test]
fn input_rules() {
    assert_eq!(parse_name("  Mines \n level ").unwrap(), "Mines level");
    assert_eq!(parse_name(""), Err(MapInputError::InvalidName));
    assert_eq!(
        parse_pin_label(&"x".repeat(101)),
        Err(MapInputError::InvalidLabel)
    );
    assert_eq!(parse_base_label(Some("  ")), Ok(None));
    assert!(check_position(0.0, 300.0, 5000, 300).is_ok());
    assert!(check_position(-0.1, 0.0, 5000, 300).is_err());
    assert!(check_position(f64::NAN, 0.0, 5000, 300).is_err());
    assert!(check_position(5000.5, 0.0, 5000, 300).is_err());
    assert!(parse_opacity(1.01).is_err());
    let scale = |distance: f64, unit: &str| {
        parse_scale(MapScale {
            distance,
            unit: unit.into(),
        })
    };
    assert_eq!(scale(0.5, " miles ").unwrap().unit, "miles");
    assert!(scale(0.0, "km").is_err());
    assert!(scale(1.0, "").is_err());
    let view = |zoom: f64| {
        parse_view(
            MapViewport {
                x: 10.0,
                y: 10.0,
                zoom,
            },
            100,
            100,
        )
    };
    assert!(view(-2.0).is_ok());
    assert!(view(9.0).is_err());
    for error in MapInputError::ALL {
        assert!(error.code().starts_with("invalid_"));
    }
}

/// A convex polygon of `n` corners around the middle of a 1000 × 500 image.
fn ring(n: usize) -> Vec<(f64, f64)> {
    (0..n)
        .map(|i| {
            let angle = std::f64::consts::TAU * i as f64 / n as f64;
            (500.0 + 200.0 * angle.cos(), 250.0 + 200.0 * angle.sin())
        })
        .collect()
}

#[test]
fn area_shapes_are_checked() {
    let parse = |shape: AreaShape| parse_area_shape(shape, 1000, 500);
    let passes = |shape: AreaShape| parse(shape.clone()) == Ok(shape);
    let fails = |shape: AreaShape| parse(shape) == Err(MapInputError::InvalidShape);
    let error = MapInputError::InvalidShape;
    assert_eq!((error.code(), error.field()), ("invalid_shape", "shape"));

    // Polygons: 3–500 corners once repeated points in a row and a closing point are dropped.
    let (a, b, c) = ((0.0, 0.0), (10.0, 0.0), (5.0, 8.0));
    assert!(passes(polygon(&[a, b, c])));
    assert!(fails(polygon(&[a, b])));
    assert!(fails(polygon(&[])));
    assert_eq!(parse(polygon(&[a, b, c, a])), Ok(polygon(&[a, b, c])));
    assert_eq!(parse(polygon(&[a, a, b, c])), Ok(polygon(&[a, b, c])));
    assert_eq!(parse(polygon(&[a, b, b, c, c, a, a])), Ok(polygon(&[a, b, c])));
    assert!(fails(polygon(&[a, b, a])), "two corners and a closing point");
    assert!(passes(polygon(&ring(MAX_AREA_POINTS))));
    assert!(fails(polygon(&ring(MAX_AREA_POINTS + 1))));
    let mut closed = ring(MAX_AREA_POINTS);
    closed.push(closed[0]);
    assert_eq!(parse(polygon(&closed)), Ok(polygon(&ring(MAX_AREA_POINTS))));
    closed.insert(1, closed[0]);
    assert_eq!(parse(polygon(&closed)), Ok(polygon(&ring(MAX_AREA_POINTS))));
    assert!(fails(polygon(&[a; 10_000])));
    // Not all on one line, but it may cross itself (a bowtie).
    assert!(fails(polygon(&[(0.0, 0.0), (5.0, 5.0), (10.0, 10.0)])));
    assert!(fails(polygon(&[
        (0.0, 0.0),
        (10.0, 10.0),
        (5.0, 5.0),
        (20.0, 20.0)
    ])));
    assert!(passes(polygon(&[
        (0.0, 0.0),
        (10.0, 10.0),
        (10.0, 0.0),
        (0.0, 10.0)
    ])));
    // At least 1 px wide and 1 px high, even when not on one line.
    assert!(passes(polygon(&[(0.0, 0.0), (1.0, 0.0), (0.0, 1.0)])));
    assert!(fails(polygon(&[(0.0, 0.0), (100.0, 0.0), (50.0, 0.5)])));
    assert!(fails(polygon(&[(0.0, 0.0), (0.9, 0.0), (0.0, 50.0)])));
    // Every corner on the image, edges included.
    assert!(passes(polygon(&[(0.0, 0.0), (1000.0, 500.0), (0.0, 500.0)])));
    assert!(fails(polygon(&[(0.0, 0.0), (1000.1, 500.0), (0.0, 500.0)])));
    assert!(fails(polygon(&[(-0.1, 0.0), (1000.0, 500.0), (0.0, 500.0)])));
    assert!(fails(polygon(&[(0.0, 0.0), (1000.0, 500.1), (0.0, 500.0)])));

    // Rectangles: sides of at least 1 px, entirely on the image.
    assert!(passes(rectangle(0.0, 0.0, 1000.0, 500.0)));
    assert!(passes(rectangle(10.0, 10.0, 1.0, 1.0)));
    assert!(fails(rectangle(0.5, 0.0, 1000.0, 500.0)));
    assert!(fails(rectangle(0.0, 0.0, 1000.0, 500.5)));
    assert!(fails(rectangle(-1.0, 0.0, 10.0, 10.0)));
    assert!(fails(rectangle(10.0, 10.0, 0.0, 10.0)));
    assert!(fails(rectangle(10.0, 10.0, -5.0, 10.0)));
    assert!(fails(rectangle(10.0, 10.0, 0.5, 1.0)));
    assert!(fails(rectangle(10.0, 10.0, 1.0, 0.9)));

    // Circles: a radius of at least 0.5 px, and the whole circle on the image.
    let square = |shape: AreaShape| parse_area_shape(shape, 100, 100);
    let touching = circle(50.0, 50.0, 50.0);
    assert_eq!(square(touching.clone()), Ok(touching), "touching all four edges");
    for further in [
        circle(50.0, 50.0, 51.0),
        circle(51.0, 50.0, 50.0),
        circle(49.0, 50.0, 50.0),
        circle(50.0, 51.0, 50.0),
        circle(50.0, 49.0, 50.0),
    ] {
        assert_eq!(square(further.clone()), Err(error), "{further:?}");
    }
    assert!(passes(circle(0.5, 0.5, 0.5)));
    assert!(passes(circle(999.5, 499.5, 0.5)));
    assert!(fails(circle(10.0, 10.0, 0.49)));
    assert!(fails(circle(10.0, 10.0, 0.0)));
    assert!(fails(circle(10.0, 10.0, -1.0)));
    assert!(fails(circle(-1.0, 10.0, 0.5)));
    assert!(fails(circle(1001.0, 10.0, 0.5)));

    // Every number is finite.
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(fails(polygon(&[a, b, (bad, 8.0)])));
        assert!(fails(polygon(&[a, b, c, (5.0, bad)])));
        assert!(fails(rectangle(bad, 0.0, 10.0, 10.0)));
        assert!(fails(rectangle(0.0, bad, 10.0, 10.0)));
        assert!(fails(rectangle(0.0, 0.0, bad, 10.0)));
        assert!(fails(rectangle(0.0, 0.0, 10.0, bad)));
        assert!(fails(circle(bad, 10.0, 1.0)));
        assert!(fails(circle(10.0, bad, 1.0)));
        assert!(fails(circle(10.0, 10.0, bad)));
    }
}

#[test]
fn area_shapes_have_a_tagged_wire_format() {
    let shapes = [
        (
            polygon(&[(120.5, 40.0), (300.0, 42.0), (210.0, 180.0)]),
            json!({"kind": "polygon", "points": [{"x": 120.5, "y": 40.0}, {"x": 300.0, "y": 42.0}, {"x": 210.0, "y": 180.0}]}),
        ),
        (
            rectangle(100.0, 50.0, 200.0, 120.0),
            json!({"kind": "rectangle", "x": 100.0, "y": 50.0, "width": 200.0, "height": 120.0}),
        ),
        (
            circle(640.0, 360.0, 75.0),
            json!({"kind": "circle", "x": 640.0, "y": 360.0, "radius": 75.0}),
        ),
    ];
    for (shape, wire) in shapes {
        assert_eq!(serde_json::to_value(&shape).unwrap(), wire);
        assert_eq!(serde_json::from_value::<AreaShape>(wire).unwrap(), shape);
    }
    assert_eq!(
        serde_json::to_string(&circle(640.0, 360.0, 75.5)).unwrap(),
        r#"{"kind":"circle","x":640.0,"y":360.0,"radius":75.5}"#
    );
    // Integers are read as pixels too.
    assert_eq!(
        serde_json::from_str::<AreaShape>(r#"{"kind":"circle","x":640,"y":360,"radius":75}"#).unwrap(),
        circle(640.0, 360.0, 75.0)
    );
    for refused in [
        r#"{"kind":"ellipse","x":1,"y":1,"radius":1}"#,
        r#"{"kind":"Circle","x":1,"y":1,"radius":1}"#,
        r#"{"x":1,"y":1,"radius":1}"#,
        r#"{"kind":"circle","x":1,"y":1,"radius":1,"color":"wax"}"#,
        r#"{"kind":"rectangle","x":1,"y":1,"width":1}"#,
        r#"{"kind":"rectangle","x":1,"y":"1","width":1,"height":1}"#,
        r#"{"kind":"circle","x":1,"y":null,"radius":1}"#,
        r#"{"kind":"polygon","points":[{"x":1,"y":1,"z":0},{"x":2,"y":1},{"x":1,"y":2}]}"#,
        r#"{"kind":"polygon","points":[{"x":1},{"x":2,"y":1},{"x":1,"y":2}]}"#,
        r#"{"kind":"polygon"}"#,
    ] {
        assert!(serde_json::from_str::<AreaShape>(refused).is_err(), "{refused}");
    }
}

#[test]
fn a_new_base_image_rescales_area_shapes() {
    let triangle = polygon(&[(100.0, 50.0), (300.0, 50.0), (200.0, 250.0)]);
    let rect = rectangle(100.0, 50.0, 200.0, 120.0);
    let round = circle(500.0, 250.0, 100.0);
    // Twice the pixels each way: every number doubles exactly.
    let twice = |shape: &AreaShape| shape.rescaled((1000, 500), (2000, 1000));
    assert_eq!(
        twice(&triangle),
        polygon(&[(200.0, 100.0), (600.0, 100.0), (400.0, 500.0)])
    );
    assert_eq!(twice(&rect), rectangle(200.0, 100.0, 400.0, 240.0));
    assert_eq!(twice(&round), circle(1000.0, 500.0, 200.0));
    // Other proportions: polygons and rectangles stretch, a circle's radius grows by √(fx·fy).
    let taller = |shape: &AreaShape| shape.rescaled((1000, 500), (1000, 1000));
    assert_eq!(
        taller(&triangle),
        polygon(&[(100.0, 100.0), (300.0, 100.0), (200.0, 500.0)])
    );
    assert_eq!(taller(&rect), rectangle(100.0, 100.0, 200.0, 240.0));
    let AreaShape::Circle { x, y, radius } = taller(&round) else {
        panic!("still a circle")
    };
    assert_eq!((x, y), (500.0, 500.0));
    assert!((radius - 100.0 * 2f64.sqrt()).abs() < 1e-9, "{radius}");
    // A circle at an edge keeps to the image: r = min(r, x, y, W − x, H − y).
    assert_eq!(
        circle(50.0, 250.0, 50.0).rescaled((1000, 500), (1000, 1000)),
        circle(50.0, 500.0, 50.0)
    );
    assert_eq!(
        circle(900.0, 400.0, 100.0).rescaled((1000, 500), (2000, 500)),
        circle(1800.0, 400.0, 100.0)
    );
    // Rounding (1333 / 1000 isn't exact) never leaves a corner just off the new image, so the
    // shape can be sent back as it is.
    for (old, new) in [
        ((1000, 1000), (1333, 1333)),
        ((1333, 1333), (1000, 1000)),
        ((3, 7), (1000, 999)),
    ] {
        let shapes = [
            polygon(&[
                (0.0, 0.0),
                (f64::from(old.0), f64::from(old.1)),
                (0.0, f64::from(old.1)),
            ]),
            rectangle(0.0, 0.0, f64::from(old.0), f64::from(old.1)),
            rectangle(1.0, 1.0, f64::from(old.0) - 1.0, f64::from(old.1) - 1.0),
            circle(
                f64::from(old.0) / 2.0,
                f64::from(old.1) / 2.0,
                f64::from(old.0.min(old.1)) / 2.0,
            ),
        ];
        for shape in shapes {
            let stored = parse_area_shape(shape, old.0, old.1).unwrap();
            let rescaled = stored.rescaled(old, new);
            assert_eq!(
                parse_area_shape(rescaled.clone(), new.0, new.1),
                Ok(rescaled),
                "{stored:?}"
            );
        }
    }
    // The same size changes nothing.
    assert_eq!(rect.rescaled((1000, 500), (1000, 500)), rect);
}

#[test]
fn a_hidden_map_is_not_projected() {
    let world = World::default();
    let open = universe(Audience::AllPlayers);
    assert!(world.project(&player(A), &open, &map(only(&[B]))).is_none());
    assert!(
        world
            .project(&player(A), &universe(only(&[B])), &map(Audience::AllPlayers))
            .is_none()
    );
    assert!(world.project(&player(A), &open, &map(only(&[A]))).is_some());
    let mut elsewhere = map(Audience::AllPlayers);
    elsewhere.universe_id = Uuid::from_u128(0x501);
    assert!(world.project(&dm(), &open, &elsewhere).is_none());
}

#[test]
fn pins_are_narrowed_by_group_floor_map_and_universe() {
    let all = Audience::AllPlayers;
    let mut world = World::default();
    world.layers = vec![
        layer(10, LayerKind::Floor, only(&[A])),
        layer(11, LayerKind::Overlay, all.clone()),
    ];
    world.groups = vec![group(20, only(&[A])), group(21, all.clone())];
    let mut on_floor = pin(30, all.clone());
    on_floor.floor = Some(Uuid::from_u128(10));
    let mut in_group = pin(31, all.clone());
    in_group.group = Some(Uuid::from_u128(20));
    let mut open = pin(32, all.clone());
    open.group = Some(Uuid::from_u128(21));
    let own = pin(33, only(&[B]));
    // A missing group or a "floor" that is an overlay hides the pin (fail closed).
    let mut broken_group = pin(34, all.clone());
    broken_group.group = Some(Uuid::from_u128(99));
    let mut overlay_floor = pin(35, all.clone());
    overlay_floor.floor = Some(Uuid::from_u128(11));
    world.pins = vec![on_floor, in_group, open, own, broken_group, overlay_floor];
    // Areas in the same grid, ids + 100: the same chain decides.
    world.areas = world
        .pins
        .iter()
        .map(|pin| AreaRecord {
            group: pin.group,
            floor: pin.floor,
            ..area(pin.id.as_u128() + 100, pin.audience.clone())
        })
        .collect();
    // The floor area has a colour of its own and hides its label.
    world.areas[0].color = Some(PinColor::Plum);
    world.areas[0].show_label = false;

    let open_universe = universe(all.clone());
    let record = map(all.clone());
    let pins_of = |viewer: &Viewer| ids(&world.project(viewer, &open_universe, &record).unwrap(), "pins");
    let areas_of = |viewer: &Viewer| ids(&world.project(viewer, &open_universe, &record).unwrap(), "areas");
    let id = |n: u128| Uuid::from_u128(n).to_string();
    assert_eq!(pins_of(&player(A)), vec![id(30), id(31), id(32)]);
    assert_eq!(pins_of(&player(B)), vec![id(32), id(33)]);
    assert_eq!(pins_of(&dm()).len(), 6);
    assert_eq!(areas_of(&player(A)), vec![id(130), id(131), id(132)]);
    assert_eq!(areas_of(&player(B)), vec![id(132), id(133)]);
    assert_eq!(areas_of(&dm()).len(), 6);
    let view_a = world.project(&player(A), &open_universe, &record).unwrap();
    let [on_floor, in_group, open] = &view_a["areas"].as_array().unwrap()[..] else {
        panic!("A sees three areas: {view_a}")
    };
    assert_eq!(on_floor["floorId"], id(10));
    assert_eq!(on_floor["color"], "plum");
    assert_eq!(on_floor["showLabel"], false);
    assert_eq!(in_group["groupId"], id(20));
    assert_eq!(open["groupId"], id(21));
    assert_eq!(open["showLabel"], true);
    assert!(
        open.get("color").is_none() && open.get("floorId").is_none(),
        "{open}"
    );

    let view_b = world.project(&player(B), &open_universe, &record).unwrap();
    assert_eq!(ids(&view_b, "layers"), vec![id(11)]);
    assert_eq!(ids(&view_b, "groups"), vec![id(21)]);
    assert!(view_b.get("dm").is_none());
    assert!(view_b["pins"][0].get("dm").is_none());
    assert!(view_b["areas"][0].get("dm").is_none());
    assert_eq!(
        view_b["areas"][0]["shape"],
        json!({"kind": "rectangle", "x": 10.0, "y": 20.0, "width": 2.0, "height": 2.0})
    );
    // DMs see the areas with a broken container, as DM-only.
    let view_dm = world.project(&dm(), &open_universe, &record).unwrap();
    for broken in &view_dm["areas"].as_array().unwrap()[4..] {
        assert_eq!(broken["dm"]["effectiveAudience"], json!({"kind": "dm"}));
        assert_eq!(broken["dm"]["audience"], json!({"kind": "allPlayers"}));
    }
    // A player who sees no area gets no `areas` at all.
    world.areas.retain(|area| area.audience != all);
    let view_a = world.project(&player(A), &open_universe, &record).unwrap();
    assert!(view_a.get("areas").is_none(), "{view_a}");

    // A narrower map narrows everything in it.
    let narrow = map(only(&[A]));
    assert!(world.project(&player(B), &open_universe, &narrow).is_none());
}

#[test]
fn pin_links_show_only_while_their_target_is_visible() {
    let all = Audience::AllPlayers;
    let mut world = World::default();
    world.pages = vec![
        page(40, all.clone(), false),
        page(41, only(&[A]), false),
        page(42, all.clone(), true),
    ];
    world.maps = vec![
        MapCandidate {
            id: Uuid::from_u128(50),
            title: "Under the Vale".into(),
            audience: only(&[A]),
            universe_audience: all.clone(),
            image: None,
        },
        // An open map in a universe only DMs see.
        MapCandidate {
            id: Uuid::from_u128(51),
            title: "Beyond the stars".into(),
            audience: all.clone(),
            universe_audience: Audience::Dm,
            image: None,
        },
    ];
    let link = |id: u128, link: PinLink| {
        let mut pin = pin(id, all.clone());
        pin.link = Some(link);
        pin
    };
    world.pins = vec![
        link(1, PinLink::Page(Uuid::from_u128(40))),
        link(2, PinLink::Page(Uuid::from_u128(41))),
        link(3, PinLink::Page(Uuid::from_u128(42))),
        link(4, PinLink::Map(Uuid::from_u128(50))),
        link(5, PinLink::Page(Uuid::from_u128(77))),
        link(6, PinLink::Map(Uuid::from_u128(51))),
    ];
    let open = universe(all.clone());
    let record = map(all.clone());

    let view_b = world.project(&player(B), &open, &record).unwrap();
    let pins = view_b["pins"].as_array().unwrap();
    assert_eq!(
        pins.len(),
        6,
        "a pin with a hidden target still shows, without its link"
    );
    assert_eq!(pins[0]["linkPage"]["title"], "Page 40");
    assert_eq!(pins[0]["linkPage"]["summary"], "Summary 40");
    for pin in &pins[1..] {
        assert!(
            pin.get("linkPage").is_none() && pin.get("linkMap").is_none(),
            "{pin}"
        );
    }
    let text = view_b.to_string();
    for hidden in ["Page 41", "Page 42", "Under the Vale", "Beyond the stars"] {
        assert!(!text.contains(hidden), "{hidden} leaks");
    }

    let view_a = world.project(&player(A), &open, &record).unwrap();
    assert_eq!(view_a["pins"][1]["linkPage"]["title"], "Page 41");
    assert_eq!(view_a["pins"][3]["linkMap"]["title"], "Under the Vale");
    assert!(
        view_a["pins"][2].get("linkPage").is_none(),
        "a trashed page is hidden from everyone"
    );
    assert!(
        view_a["pins"][5].get("linkMap").is_none(),
        "an open map in a hidden universe is hidden"
    );
    assert!(!view_a.to_string().contains("Beyond the stars"));

    // DMs see the stored link and its status, even for a trashed or missing target.
    let view_dm = world.project(&dm(), &open, &record).unwrap();
    let statuses: Vec<&str> = view_dm["pins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pin| pin["dm"]["linkStatus"].as_str().unwrap())
        .collect();
    assert_eq!(
        statuses,
        ["ok", "narrower", "deleted", "narrower", "missing", "narrower"]
    );
    assert_eq!(view_dm["pins"][5]["linkMap"]["title"], "Beyond the stars");
    assert!(view_dm["pins"][2].get("linkPage").is_none());
    assert_eq!(
        view_dm["pins"][2]["dm"]["link"]["page"],
        Uuid::from_u128(42).to_string()
    );
}

#[test]
fn area_links_show_only_while_their_target_is_visible() {
    let all = Audience::AllPlayers;
    let mut world = World::default();
    world.pages = vec![
        page(40, all.clone(), false),
        page(41, only(&[A]), false),
        page(42, all.clone(), true),
    ];
    world.maps = vec![
        MapCandidate {
            id: Uuid::from_u128(50),
            title: "Under the Vale".into(),
            audience: only(&[A]),
            universe_audience: all.clone(),
            image: None,
        },
        MapCandidate {
            id: Uuid::from_u128(51),
            title: "Beyond the stars".into(),
            audience: all.clone(),
            universe_audience: Audience::Dm,
            image: None,
        },
    ];
    let link = |id: u128, link: PinLink| AreaRecord {
        link: Some(link),
        ..area(id, all.clone())
    };
    world.areas = vec![
        link(1, PinLink::Page(Uuid::from_u128(40))),
        link(2, PinLink::Page(Uuid::from_u128(41))),
        link(3, PinLink::Page(Uuid::from_u128(42))),
        link(4, PinLink::Map(Uuid::from_u128(50))),
        link(5, PinLink::Page(Uuid::from_u128(77))),
        link(6, PinLink::Map(Uuid::from_u128(51))),
    ];
    // Its description's mentions are previewed like a pin's.
    world.areas[0].description = Some(pin_doc(json!([
        mention(Uuid::from_u128(40), "the mill"),
        mention(Uuid::from_u128(41), "the cellar"),
    ])));
    let open = universe(all.clone());
    let record = map(all.clone());

    let view_b = world.project(&player(B), &open, &record).unwrap();
    let areas = view_b["areas"].as_array().unwrap();
    assert_eq!(areas.len(), 6, "an area with a hidden target still shows");
    assert_eq!(areas[0]["linkPage"]["title"], "Page 40");
    for area in &areas[1..] {
        assert!(
            area.get("linkPage").is_none() && area.get("linkMap").is_none(),
            "{area}"
        );
    }
    assert_eq!(ids(&view_b, "mentions"), vec![Uuid::from_u128(40).to_string()]);
    let text = view_b.to_string();
    assert!(text.contains("the cellar"), "a hidden mention keeps its label");
    for hidden in [
        "Page 41",
        "Page 42",
        "Under the Vale",
        "Beyond the stars",
        &Uuid::from_u128(41).to_string(),
    ] {
        assert!(!text.contains(hidden), "{hidden} leaks");
    }

    let view_a = world.project(&player(A), &open, &record).unwrap();
    assert_eq!(view_a["areas"][1]["linkPage"]["title"], "Page 41");
    assert_eq!(view_a["areas"][3]["linkMap"]["title"], "Under the Vale");
    assert!(view_a["areas"][2].get("linkPage").is_none());
    assert!(view_a["areas"][5].get("linkMap").is_none());

    let view_dm = world.project(&dm(), &open, &record).unwrap();
    let statuses: Vec<&str> = view_dm["areas"]
        .as_array()
        .unwrap()
        .iter()
        .map(|area| area["dm"]["linkStatus"].as_str().unwrap())
        .collect();
    assert_eq!(
        statuses,
        ["ok", "narrower", "deleted", "narrower", "missing", "narrower"]
    );
    assert_eq!(
        view_dm["areas"][2]["dm"]["link"]["page"],
        Uuid::from_u128(42).to_string()
    );
    assert_eq!(
        view_dm["areas"][0]["dm"]["mentions"],
        json!([
            {"pageId": Uuid::from_u128(40), "status": "ok"},
            {"pageId": Uuid::from_u128(41), "status": "narrower"},
        ])
    );
}

#[test]
fn descriptions_hide_mentions_and_secrets() {
    let all = Audience::AllPlayers;
    let mut world = World::default();
    world.pages = vec![page(40, all.clone(), false), page(41, only(&[A]), false)];
    let mut described = pin(1, all.clone());
    described.description = Some(pin_doc(json!([
        mention(Uuid::from_u128(40), "the mill"),
        mention(Uuid::from_u128(41), "the cellar"),
    ])));
    world.pins = vec![described];
    let mut record = map(all.clone());
    let description = json!({"type": "doc", "content": [
        paragraph("Open text"),
        {"type": "secretBlock", "attrs": {"id": null, "audience": {"kind": "players", "players": [A]}, "label": null},
         "content": [paragraph("zqsecretforazq")]},
    ]});
    record.description = Some(validate(&description, Profile::MapDescription).unwrap());
    let open = universe(all.clone());

    let view_b = world.project(&player(B), &open, &record).unwrap();
    let text = view_b.to_string();
    assert!(!text.contains("zqsecretforazq"));
    assert!(text.contains("the cellar"), "a hidden mention keeps its label");
    assert!(!text.contains(&Uuid::from_u128(41).to_string()));
    assert_eq!(ids(&view_b, "mentions"), vec![Uuid::from_u128(40).to_string()]);

    let view_a = world.project(&player(A), &open, &record).unwrap();
    assert!(view_a.to_string().contains("zqsecretforazq"));
    assert_eq!(ids(&view_a, "mentions").len(), 2);

    let view_dm = world.project(&dm(), &open, &record).unwrap();
    let hidden = view_dm["dm"]["stillHidden"].as_array().unwrap();
    assert_eq!(hidden.len(), 1);
    assert_eq!(hidden[0]["kind"], "secretBlock");
    assert_eq!(hidden[0]["excerpt"], "zqsecretforazq");
}

#[test]
fn map_descriptions_take_no_images() {
    let with_image = json!({"type": "doc", "content": [
        {"type": "image", "attrs": {"assetId": Uuid::from_u128(5), "alt": null, "caption": null, "size": "medium"}},
    ]});
    assert!(validate(&with_image, Profile::Full).is_ok());
    assert!(validate(&with_image, Profile::MapDescription).is_err());
    assert!(validate(&with_image, Profile::PinDescription).is_err());
}

#[test]
fn still_hidden_lists_what_narrows_its_container() {
    let all = Audience::AllPlayers;
    let mut world = World::default();
    world.layers = vec![layer(10, LayerKind::Overlay, Audience::Dm)];
    world.groups = vec![group(20, only(&[A]))];
    let mut grouped = pin(30, all.clone());
    grouped.group = Some(Uuid::from_u128(20));
    let mut narrower = pin(31, Audience::Dm);
    narrower.group = Some(Uuid::from_u128(20));
    world.pins = vec![grouped, narrower, pin(32, only(&[B]))];
    // The same for areas: one that merely inherits its group's audience isn't listed.
    let in_group = |area: AreaRecord| AreaRecord {
        group: Some(Uuid::from_u128(20)),
        ..area
    };
    world.areas = vec![
        area(42, only(&[B])),
        in_group(area(40, all.clone())),
        in_group(area(41, Audience::Dm)),
    ];
    let view = world
        .project(&dm(), &universe(all.clone()), &map(all.clone()))
        .unwrap();
    let listed: Vec<(String, String)> = view["dm"]["stillHidden"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["kind"].as_str().unwrap().to_owned(),
                item["id"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let id = |n: u128| Uuid::from_u128(n).to_string();
    assert_eq!(
        listed,
        vec![
            ("layer".to_owned(), id(10)),
            ("group".to_owned(), id(20)),
            ("pin".to_owned(), id(31)),
            ("pin".to_owned(), id(32)),
            ("area".to_owned(), id(41)),
            ("area".to_owned(), id(42)),
        ]
    );
    let area = &view["dm"]["stillHidden"][5];
    assert_eq!(area["label"], "Area 42");
    assert_eq!(area["audience"], json!({"kind": "players", "players": [B]}));
    assert_eq!(area["effectiveAudience"], area["audience"]);
}

#[test]
fn images_show_once_ready_and_pending_ones_only_to_dms() {
    let all = Audience::AllPlayers;
    let mut world = World::default();
    world.layers = vec![layer(10, LayerKind::Floor, all.clone())];
    world.images = vec![
        image(1, None, 5000, 300, ImageStatus::Ready),
        image(2, None, 800, 600, ImageStatus::Processing),
        image(3, Some(Uuid::from_u128(10)), 800, 600, ImageStatus::Failed),
    ];
    let open = universe(all.clone());
    let record = map(all.clone());
    let view = world.project(&player(A), &open, &record).unwrap();
    assert_eq!(view["image"]["id"], Uuid::from_u128(1).to_string());
    assert_eq!(view["image"]["tiled"], true);
    assert_eq!(view["image"]["nativeZoom"], 5);
    assert!(view["layers"][0].get("image").is_none());
    assert!(!view.to_string().contains(&Uuid::from_u128(2).to_string()));

    let view = world.project(&dm(), &open, &record).unwrap();
    assert_eq!(view["dm"]["pendingImage"]["status"], "processing");
    assert_eq!(view["dm"]["pendingImage"]["progress"], 0);
    assert_eq!(view["layers"][0]["dm"]["pendingImage"]["status"], "failed");
}

#[test]
fn placements_follow_the_pin_audience() {
    let all = Audience::AllPlayers;
    let candidate = |audience: Audience, group: Option<Audience>, map: Audience| PlacementCandidate {
        map: MapCandidate {
            id: MAP,
            title: "The Vale".into(),
            audience: map,
            universe_audience: all.clone(),
            image: None,
        },
        part_id: Uuid::from_u128(1),
        label: "Mill".into(),
        audience,
        group,
        floor: None,
    };
    assert_eq!(
        project_placements(&player(A), &[candidate(all.clone(), None, all.clone())]).len(),
        1
    );
    assert!(project_placements(&player(A), &[candidate(only(&[B]), None, all.clone())]).is_empty());
    assert!(
        project_placements(
            &player(A),
            &[candidate(all.clone(), Some(Audience::Dm), all.clone())]
        )
        .is_empty()
    );
    assert!(project_placements(&player(A), &[candidate(all.clone(), None, only(&[B]))]).is_empty());
    assert_eq!(
        project_placements(&dm(), &[candidate(Audience::Dm, None, Audience::Dm)]).len(),
        1
    );
    // An open pin on an open map in a universe the viewer can't see stays hidden too.
    let in_universe = |universe: Audience| PlacementCandidate {
        map: MapCandidate {
            universe_audience: universe,
            ..candidate(all.clone(), None, all.clone()).map
        },
        ..candidate(all.clone(), None, all.clone())
    };
    assert!(project_placements(&player(A), &[in_universe(Audience::Dm)]).is_empty());
    assert!(project_placements(&player(A), &[in_universe(only(&[B]))]).is_empty());
    assert_eq!(
        project_placements(&player(B), &[in_universe(only(&[B]))]).len(),
        1
    );
    assert_eq!(project_placements(&dm(), &[in_universe(Audience::Dm)]).len(), 1);
}

#[test]
fn area_placements_follow_the_area_audience() {
    let all = Audience::AllPlayers;
    let on_map = |id: u128, title: &str, audience: Audience, universe: Audience| MapCandidate {
        id: Uuid::from_u128(id),
        title: title.into(),
        audience,
        universe_audience: universe,
        image: None,
    };
    let vale = || on_map(0x600, "the Vale", all.clone(), all.clone());
    let candidate = |id: u128, label: &str, map: MapCandidate, audience: Audience| PlacementCandidate {
        map,
        part_id: Uuid::from_u128(id),
        label: label.into(),
        audience,
        group: None,
        floor: None,
    };
    let candidates = vec![
        candidate(1, "Mill", vale(), all.clone()),
        candidate(2, "cellar", vale(), only(&[A])),
        candidate(
            3,
            "Barrow",
            on_map(0x601, "Under the Vale", only(&[A]), all.clone()),
            all.clone(),
        ),
        PlacementCandidate {
            group: Some(Audience::Dm),
            ..candidate(4, "Ford", vale(), all.clone())
        },
        PlacementCandidate {
            floor: Some(only(&[B])),
            ..candidate(5, "Tower", vale(), all.clone())
        },
        candidate(
            6,
            "Shrine",
            on_map(0x602, "Beyond the stars", all.clone(), Audience::Dm),
            all.clone(),
        ),
        candidate(7, "abbey", vale(), all.clone()),
    ];
    let shown = |viewer: &Viewer| -> Vec<u128> {
        let areas = project_area_placements(viewer, &candidates);
        // Pins and areas follow one rule.
        let pins: Vec<Uuid> = project_placements(viewer, &candidates)
            .into_iter()
            .map(|pin| pin.pin_id)
            .collect();
        assert_eq!(areas.iter().map(|area| area.area_id).collect::<Vec<_>>(), pins);
        areas.iter().map(|area| area.area_id.as_u128()).collect()
    };
    // By map title, then label, ignoring case.
    assert_eq!(shown(&player(A)), [7, 2, 1, 3]);
    assert_eq!(shown(&player(B)), [7, 1, 5]);
    assert_eq!(shown(&dm()), [6, 7, 2, 4, 1, 5, 3]);
    assert_eq!(
        serde_json::to_value(&project_area_placements(&player(B), &candidates)[0]).unwrap(),
        json!({"map": {"id": Uuid::from_u128(0x600), "title": "the Vale"}, "areaId": Uuid::from_u128(7), "label": "abbey"})
    );
}

#[test]
fn map_links_follow_the_universe_too() {
    // Maps depicting a page or named in its fields: open maps in a hidden universe stay hidden.
    let all = Audience::AllPlayers;
    let candidate = |id: u128, universe: Audience| MapCandidate {
        id: Uuid::from_u128(id),
        title: format!("Map {id}"),
        audience: all.clone(),
        universe_audience: universe,
        image: None,
    };
    let maps = [
        candidate(1, all.clone()),
        candidate(2, Audience::Dm),
        candidate(3, only(&[B])),
    ];
    let titles = |viewer: &Viewer| -> Vec<String> {
        visible_map_links(viewer, &maps)
            .into_iter()
            .map(|link| link.title)
            .collect()
    };
    assert_eq!(titles(&player(A)), ["Map 1"]);
    assert_eq!(titles(&player(B)), ["Map 1", "Map 3"]);
    assert_eq!(titles(&dm()), ["Map 1", "Map 2", "Map 3"]);
}

fn arb_audience() -> impl Strategy<Value = Audience> {
    prop_oneof![
        Just(Audience::Dm),
        Just(Audience::AllPlayers),
        Just(Audience::players([A])),
        Just(Audience::players([B])),
        Just(Audience::players([A, B])),
    ]
}

/// The independent rule: who may see a pin, written out without the projector's helpers.
fn oracle(viewer: Uuid, audiences: &[&Audience]) -> bool {
    audiences.iter().all(|audience| match audience {
        Audience::Dm => false,
        Audience::AllPlayers => true,
        Audience::Players(set) => set.contains(&viewer),
    })
}

proptest! {
    #[test]
    fn players_see_exactly_the_pins_the_rule_allows(
        universe_audience in arb_audience(),
        map_audience in arb_audience(),
        group_audience in arb_audience(),
        floor_audience in arb_audience(),
        pin_audiences in proptest::collection::vec((arb_audience(), any::<bool>(), any::<bool>()), 1..6),
    ) {
        let mut world = World::default();
        world.groups = vec![group(20, group_audience.clone())];
        world.layers = vec![layer(10, LayerKind::Floor, floor_audience.clone())];
        world.pins = pin_audiences
            .iter()
            .enumerate()
            .map(|(index, (audience, grouped, floored))| {
                let mut pin = pin(index as u128 + 100, audience.clone());
                pin.group = grouped.then_some(Uuid::from_u128(20));
                pin.floor = floored.then_some(Uuid::from_u128(10));
                pin
            })
            .collect();
        // Each pin has an area twin (id + 100) in the same group and on the same floor.
        world.areas = world
            .pins
            .iter()
            .map(|pin| AreaRecord {
                group: pin.group,
                floor: pin.floor,
                ..area(pin.id.as_u128() + 100, pin.audience.clone())
            })
            .collect();
        let universe = universe(universe_audience.clone());
        let record = map(map_audience.clone());
        for viewer in [A, B] {
            let view = world.project(&player(viewer), &universe, &record);
            if !oracle(viewer, &[&universe_audience, &map_audience]) {
                prop_assert!(view.is_none());
                continue;
            }
            let pins = ids(view.as_ref().unwrap(), "pins");
            let areas = ids(view.as_ref().unwrap(), "areas");
            for (index, (audience, grouped, floored)) in pin_audiences.iter().enumerate() {
                let mut chain = vec![&universe_audience, &map_audience, audience];
                if *grouped { chain.push(&group_audience); }
                if *floored { chain.push(&floor_audience); }
                let pin = Uuid::from_u128(index as u128 + 100).to_string();
                let area = Uuid::from_u128(index as u128 + 200).to_string();
                prop_assert_eq!(pins.contains(&pin), oracle(viewer, &chain));
                prop_assert_eq!(areas.contains(&area), oracle(viewer, &chain));
            }
        }
    }

    #[test]
    fn changing_what_a_player_cannot_see_changes_nothing_for_them(
        pin_audience in arb_audience(),
        area_audience in arb_audience(),
        group_audience in arb_audience(),
        layer_audience in arb_audience(),
        label in "[a-z]{1,8}",
    ) {
        let mut world = World::default();
        world.groups = vec![group(20, group_audience.clone())];
        world.layers = vec![layer(10, LayerKind::Overlay, layer_audience.clone())];
        // A page and a map B can see, for hidden parts to mention and lead to.
        world.pages = vec![page(40, Audience::AllPlayers, false)];
        world.maps = vec![MapCandidate {
            id: Uuid::from_u128(50),
            title: "The open map".into(),
            audience: Audience::AllPlayers,
            universe_audience: Audience::AllPlayers,
            image: None,
        }];
        let (seen_page, seen_map) = (Uuid::from_u128(40), Uuid::from_u128(50));
        let mut hidden = pin(1, pin_audience.clone());
        hidden.group = Some(Uuid::from_u128(20));
        world.pins = vec![hidden, pin(2, Audience::AllPlayers)];
        world.areas = vec![
            AreaRecord {
                group: Some(Uuid::from_u128(20)),
                ..area(3, area_audience.clone())
            },
            area(4, Audience::AllPlayers),
        ];
        let open = universe(Audience::AllPlayers);
        let record = map(Audience::AllPlayers);
        let before = world.project(&player(B), &open, &record).unwrap();

        let pin_hidden = !oracle(B, &[&pin_audience, &group_audience]);
        // Hidden parts now mention the page B can see and lead to what B can see: nothing of that
        // may reach B's view (its `mentions` included).
        if pin_hidden {
            world.pins[0].label = label.clone();
            world.pins[0].description = Some(pin_doc(json!([paragraph(&label), mention(seen_page, &label)])));
            world.pins[0].x = 99.0;
            world.pins[0].link = Some(PinLink::Page(seen_page));
        }
        if !oracle(B, &[&area_audience, &group_audience]) {
            let area = &mut world.areas[0];
            area.label = label.clone();
            area.description = Some(pin_doc(json!([paragraph(&label), mention(seen_page, &label)])));
            area.shape = circle(50.0, 50.0, 25.0);
            area.color = Some(PinColor::Plum);
            area.show_label = false;
            area.link = Some(PinLink::Map(seen_map));
        }
        if !oracle(B, &[&group_audience]) {
            world.groups[0].name = label.clone();
        }
        if !oracle(B, &[&layer_audience]) {
            world.layers[0].name = label.clone();
            world.layers[0].opacity = 0.1;
        }
        let after = world.project(&player(B), &open, &record).unwrap();
        prop_assert_eq!(serde_json::to_string(&before).unwrap(), serde_json::to_string(&after).unwrap());
    }

    /// Whatever comes in, a shape is either refused as `invalid_shape` or comes out meeting every
    /// rule, and checking it again changes nothing.
    #[test]
    fn accepted_shapes_meet_the_rules((shape, width, height) in arb_shape()) {
        match parse_area_shape(shape.clone(), width, height) {
            Ok(accepted) => {
                prop_assert_eq!(&accepted, &normalised(&shape));
                prop_assert!(meets_the_rules(&accepted, width, height), "{:?}", accepted);
                prop_assert_eq!(parse_area_shape(accepted.clone(), width, height), Ok(accepted));
            }
            Err(error) => {
                prop_assert_eq!(error, MapInputError::InvalidShape);
                prop_assert!(!meets_the_rules(&normalised(&shape), width, height));
            }
        }
    }

    /// An accepted shape stays on the image after any new base image, and the same size changes
    /// nothing.
    #[test]
    fn rescaled_shapes_stay_on_the_new_image(
        (shape, width, height) in arb_shape(),
        new in (1u32..=6000, 1u32..=6000),
        back in (1u32..=12, 1u32..=12),
    ) {
        let old = (width, height);
        if let Ok(accepted) = parse_area_shape(shape, width, height) {
            prop_assert_eq!(&accepted.rescaled(old, old), &accepted);
            let rescaled = accepted.rescaled(old, new);
            prop_assert!(lies_on(&rescaled, new.0, new.1), "{:?} → {:?}", accepted, rescaled);
            if let (AreaShape::Polygon { points: before }, AreaShape::Polygon { points: after }) = (&accepted, &rescaled) {
                prop_assert_eq!(before.len(), after.len());
            }
            // A stored shape isn't checked again, and a later image shrinks it back onto itself.
            let shrunk = rescaled.rescaled(new, back);
            prop_assert!(lies_on(&shrunk, back.0, back.1), "{:?} → {:?}", rescaled, shrunk);
        }
    }
}

/// Numbers up to `max` for a shape on a small image: mostly whole pixels (so points repeat and line
/// up) and fractions, sometimes just off the image, and a few that are never valid.
fn arb_number(max: f64) -> BoxedStrategy<f64> {
    prop_oneof![
        12 => (0u32..=12).prop_map(move |value| f64::from(value).min(max)),
        8 => 0.0..=max,
        1 => -1.0..=max + 1.0,
        1 => prop_oneof![
            Just(f64::NAN),
            Just(f64::INFINITY),
            Just(f64::NEG_INFINITY),
            any::<f64>(),
        ],
    ]
    .boxed()
}

/// A polygon, sometimes with a closing point or a point repeated in a row.
fn arb_polygon(w: f64, h: f64) -> BoxedStrategy<AreaShape> {
    (
        proptest::collection::vec((arb_number(w), arb_number(h)), 0..9),
        any::<prop::sample::Index>(),
        0..3,
    )
        .prop_map(|(mut points, at, extra)| {
            if !points.is_empty() {
                let repeat = at.index(points.len());
                match extra {
                    0 => points.push(points[0]),
                    1 => points.insert(repeat, points[repeat]),
                    _ => {}
                }
            }
            polygon(&points)
        })
        .boxed()
}

/// Rectangles and circles from any numbers, or fitted between two points so that most fit (a
/// circle sometimes a little larger or smaller).
fn arb_box_shape(w: f64, h: f64) -> BoxedStrategy<AreaShape> {
    let corners = (arb_number(w), arb_number(h), arb_number(w), arb_number(h)).boxed();
    prop_oneof![
        1 => corners.clone().prop_map(|(x, y, width, height)| rectangle(x, y, width, height)),
        2 => corners.clone().prop_map(|(x0, y0, x1, y1)| {
            rectangle(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs())
        }),
        1 => (arb_number(w), arb_number(h), arb_number(w.min(h) / 2.0))
            .prop_map(|(x, y, radius)| circle(x, y, radius)),
        2 => (corners, prop_oneof![2 => Just(0.0), 1 => -0.5..0.5]).prop_map(
            |((x0, y0, x1, y1), jitter)| {
                let radius = (x1 - x0).abs().min((y1 - y0).abs()) / 2.0 + jitter;
                circle(f64::midpoint(x0, x1), f64::midpoint(y0, y1), radius)
            }
        ),
    ]
    .boxed()
}

/// A shape and the size of the image it is drawn on.
fn arb_shape() -> impl Strategy<Value = (AreaShape, u32, u32)> {
    (1u32..=12, 1u32..=12).prop_flat_map(|(width, height)| {
        let (w, h) = (f64::from(width), f64::from(height));
        let shape = prop_oneof![1 => arb_polygon(w, h), 2 => arb_box_shape(w, h)];
        (shape, Just(width), Just(height))
    })
}

/// A polygon without repeated points in a row or a closing point; other shapes as they are.
fn normalised(shape: &AreaShape) -> AreaShape {
    let AreaShape::Polygon { points } = shape else {
        return shape.clone();
    };
    let mut points = points.clone();
    points.dedup();
    if points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
    AreaShape::Polygon { points }
}

/// Whether the whole shape lies on a `width` × `height` image, edges included.
fn lies_on(shape: &AreaShape, width: u32, height: u32) -> bool {
    let (w, h) = (f64::from(width), f64::from(height));
    let on = |x: f64, y: f64| (0.0..=w).contains(&x) && (0.0..=h).contains(&y);
    match *shape {
        AreaShape::Polygon { ref points } => points.iter().all(|point| on(point.x, point.y)),
        AreaShape::Rectangle { x, y, width, height } => {
            width >= 0.0 && height >= 0.0 && on(x, y) && on(x + width, y + height)
        }
        AreaShape::Circle { x, y, radius } => {
            radius >= 0.0 && on(x - radius, y - radius) && on(x + radius, y + radius)
        }
    }
}

/// The area rule (ADR-134), written out on its own: on the image, at least 1 px each way, and a
/// polygon of 3–500 corners with no repeats in a row, no closing point and not all on one line.
fn meets_the_rules(shape: &AreaShape, width: u32, height: u32) -> bool {
    if !lies_on(shape, width, height) {
        return false;
    }
    match shape {
        AreaShape::Polygon { points } => {
            let span = |coordinate: fn(&MapPoint) -> f64| {
                let values: Vec<f64> = points.iter().map(coordinate).collect();
                values.iter().copied().fold(f64::NEG_INFINITY, f64::max)
                    - values.iter().copied().fold(f64::INFINITY, f64::min)
            };
            let line = |p: &MapPoint| {
                let (a, b) = (points[0], points[1]);
                (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x) == 0.0
            };
            (3..=MAX_AREA_POINTS).contains(&points.len())
                && points.windows(2).all(|pair| pair[0] != pair[1])
                && points.first() != points.last()
                && span(|point| point.x) >= 1.0
                && span(|point| point.y) >= 1.0
                && !points.iter().all(line)
        }
        AreaShape::Rectangle { width, height, .. } => *width >= 1.0 && *height >= 1.0,
        AreaShape::Circle { radius, .. } => *radius >= 0.5,
    }
}

mod markdown;
