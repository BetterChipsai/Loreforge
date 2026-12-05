//! The graph is built from real projections (`project_page`, `project_map`) of a small world, for
//! several viewers; a hidden page must never appear in any of them.

use std::collections::{BTreeSet, HashMap};

use proptest::prelude::*;
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

use super::*;
use crate::accounts::Role;
use crate::audience::Audience;
use crate::maps::{
    AreaRecord, AreaShape, MapCandidate, MapContext, MapRecord, PinLink, PinRecord, PlacementCandidate,
    project_map,
};
use crate::pages::{
    BacklinkCandidate, MentionCandidate, PageContext, PageNode, PageRecord, PageTree, project_page,
};
use crate::relations::{RelationCandidate, RelationContent, RelationEnd, RelationRecord};
use crate::richtext::{Doc, Profile, validate};
use crate::universes::UniverseRecord;

const A: Uuid = Uuid::from_u128(1);
const B: Uuid = Uuid::from_u128(2);
const DM: Uuid = Uuid::from_u128(99);
const UNIVERSE: Uuid = Uuid::from_u128(0x500);
const MAP: Uuid = Uuid::from_u128(0x600);
const HIDDEN_MAP: Uuid = Uuid::from_u128(0x601);
const AREA_MAP: Uuid = Uuid::from_u128(0x602);
const DM_AREA_MAP: Uuid = Uuid::from_u128(0x603);

const ROOT: u128 = 10;
const FRIEND: u128 = 11;
const HIDDEN: u128 = 12;
const SECRET_MENTION: u128 = 13;
const TRASHED: u128 = 14;
const MAPPED: u128 = 15;
const CHILD: u128 = 16;
const BEHIND_HIDDEN: u128 = 17;
const FAR: u128 = 18;
const UNDER_HIDDEN: u128 = 19;
const AREA_PAGE: u128 = 20;
const DM_AREA_PAGE: u128 = 21;

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn dm() -> Viewer {
    Viewer::new(DM, Role::Dm)
}

fn player(id: Uuid) -> Viewer {
    Viewer::new(id, Role::Player)
}

fn universe() -> UniverseRecord {
    UniverseRecord {
        id: UNIVERSE,
        name: "Aldermoor".into(),
        summary: None,
        audience: Audience::AllPlayers,
        home_page_id: None,
        created_at: OffsetDateTime::UNIX_EPOCH,
        updated_at: OffsetDateTime::UNIX_EPOCH,
    }
}

fn node(n: u128, parent: Option<u128>, audience: Audience, deleted: bool) -> PageNode {
    PageNode {
        id: id(n),
        parent_id: parent.map(id),
        kind: PageKind::Generic,
        title: format!("Page {n}"),
        slug: format!("page-{n}"),
        audience,
        deleted,
    }
}

fn paragraph_mention(page: u128) -> Value {
    json!({"type": "paragraph", "content": [{"type": "pageMention", "attrs": {"pageId": id(page), "label": format!("Label {page}")}}]})
}

fn secret_for_a(inner: Value) -> Value {
    json!({"type": "secretBlock", "attrs": {"id": null, "audience": {"kind": "players", "players": [A]}, "label": null},
           "content": [inner]})
}

fn body(content: Vec<Value>) -> Doc {
    validate(&json!({"type": "doc", "content": content}), Profile::Full).unwrap()
}

fn record_of(n: &PageNode, body: Doc) -> PageRecord {
    PageRecord {
        id: n.id,
        universe_id: UNIVERSE,
        kind: n.kind,
        title: n.title.clone(),
        slug: n.slug.clone(),
        summary: Some(format!("Summary of {}", n.title)),
        image: None,
        parent_id: n.parent_id,
        audience: n.audience.clone(),
        body,
        sheet: None,
        tags: Vec::new(),
        version: 3,
        created_at: OffsetDateTime::UNIX_EPOCH,
        created_by: Some(DM),
        updated_at: OffsetDateTime::UNIX_EPOCH,
        updated_by: Some(DM),
        deleted: n.deleted,
    }
}

fn end(n: &PageNode) -> RelationEnd {
    RelationEnd {
        node: n.clone(),
        universe_audience: Audience::AllPlayers,
        gate: None,
    }
}

fn map_candidate(map: Uuid, title: &str, audience: Audience) -> MapCandidate {
    MapCandidate {
        id: map,
        title: title.into(),
        audience,
        universe_audience: Audience::AllPlayers,
        image: None,
    }
}

struct World {
    nodes: Vec<PageNode>,
    bodies: HashMap<Uuid, Doc>,
    relations: Vec<RelationCandidate>,
    backlinks: Vec<(Uuid, BacklinkCandidate)>,
    depicting: Vec<(Uuid, MapCandidate)>,
    placements: Vec<(Uuid, PlacementCandidate)>,
    area_placements: Vec<(Uuid, PlacementCandidate)>,
    pins: Vec<PinRecord>,
    areas: Vec<AreaRecord>,
    maps: Vec<MapCandidate>,
}

impl World {
    fn node(&self, n: u128) -> &PageNode {
        self.nodes.iter().find(|node| node.id == id(n)).unwrap()
    }

    fn relate(&mut self, rel: u128, source: u128, target: u128, kind: RelationKind, audience: Audience) {
        let candidate = RelationCandidate {
            record: RelationRecord {
                id: id(rel),
                source: id(source),
                target: id(target),
                kind,
                content: RelationContent::default(),
                audience,
                version: 1,
                created_at: OffsetDateTime::UNIX_EPOCH,
                updated_at: OffsetDateTime::UNIX_EPOCH,
            },
            source: end(self.node(source)),
            target: end(self.node(target)),
        };
        self.relations.push(candidate);
    }

    fn backlink(&mut self, target: u128, source: u128, slot: Option<Audience>) {
        let candidate = BacklinkCandidate {
            source: self.node(source).clone(),
            universe_audience: Audience::AllPlayers,
            slot,
        };
        self.backlinks.push((id(target), candidate));
    }

    fn page(&self, viewer: &Viewer, n: u128) -> Option<Projected<PageView>> {
        let uni = universe();
        let tree = PageTree::new(viewer, UNIVERSE, &uni.audience, self.nodes.clone());
        let mentions: Vec<MentionCandidate> = self
            .nodes
            .iter()
            .map(|node| MentionCandidate {
                node: node.clone(),
                universe_audience: Audience::AllPlayers,
                summary: Some(format!("Summary of {}", node.title)),
                image: None,
            })
            .collect();
        let backlinks: Vec<BacklinkCandidate> = self
            .backlinks
            .iter()
            .filter(|(target, _)| *target == id(n))
            .map(|(_, candidate)| candidate.clone())
            .collect();
        let relations: Vec<RelationCandidate> = self
            .relations
            .iter()
            .filter(|candidate| candidate.side_of(id(n)).is_some())
            .cloned()
            .collect();
        let depicting: Vec<MapCandidate> = self
            .depicting
            .iter()
            .filter(|(page, _)| *page == id(n))
            .map(|(_, map)| map.clone())
            .collect();
        let placements: Vec<PlacementCandidate> = self
            .placements
            .iter()
            .filter(|(page, _)| *page == id(n))
            .map(|(_, placement)| placement.clone())
            .collect();
        let area_placements: Vec<PlacementCandidate> = self
            .area_placements
            .iter()
            .filter(|(page, _)| *page == id(n))
            .map(|(_, placement)| placement.clone())
            .collect();
        let names = HashMap::new();
        let ctx = PageContext {
            universe: &uni,
            tree: &tree,
            backlinks: &backlinks,
            mentions: &mentions,
            relations: &relations,
            residents: &[],
            sessions: &[],
            names: &names,
            depicting: &depicting,
            placements: &placements,
            area_placements: &area_placements,
            map_refs: &[],
            changed_at: None,
        };
        let record = record_of(
            self.node(n),
            self.bodies.get(&id(n)).cloned().unwrap_or_else(|| body(vec![])),
        );
        project_page(viewer, &record, &ctx)
    }

    fn map(&self, viewer: &Viewer) -> Option<Projected<MapView>> {
        let uni = universe();
        let pages: Vec<MentionCandidate> = self
            .nodes
            .iter()
            .map(|node| MentionCandidate {
                node: node.clone(),
                universe_audience: Audience::AllPlayers,
                summary: None,
                image: None,
            })
            .collect();
        let progress = HashMap::new();
        let ctx = MapContext {
            universe: &uni,
            images: &[],
            layers: &[],
            groups: &[],
            pins: &self.pins,
            areas: &self.areas,
            pages: &pages,
            maps: &self.maps,
            progress: &progress,
        };
        let record = MapRecord {
            id: MAP,
            universe_id: UNIVERSE,
            title: "The Vale".into(),
            description: None,
            base_label: None,
            audience: Audience::AllPlayers,
            depicts: Some(id(ROOT)),
            scale: None,
            default_view: None,
            created_at: OffsetDateTime::UNIX_EPOCH,
            updated_at: OffsetDateTime::UNIX_EPOCH,
        };
        project_map(viewer, &record, &ctx)
    }

    /// What the server will do: expand the frontier level by level, up to `max_depth`.
    fn explore(&self, viewer: &Viewer, filter: EdgeFilter, max_depth: u8) -> GraphBuilder {
        let mut builder = GraphBuilder::new(viewer, id(ROOT), filter);
        let root = self.page(viewer, ROOT).expect("the root is visible");
        builder.add_page(&root, 0);
        loop {
            let frontier: Vec<(Uuid, NodeType)> = builder
                .next_frontier()
                .into_iter()
                .filter(|(node_id, _)| {
                    let depth = builder.nodes[node_id].depth;
                    depth <= max_depth
                })
                .collect();
            let Some((next, kind)) = frontier.first().copied() else {
                break;
            };
            let depth = builder.nodes[&next].depth;
            match kind {
                NodeType::Page => match self.page(viewer, next.as_u128()) {
                    Some(view) => builder.add_page(&view, depth),
                    None => builder.nodes.get_mut(&next).unwrap().expanded = true,
                },
                NodeType::Map => match self.map(viewer).filter(|_| next == MAP) {
                    Some(view) => builder.add_map(&view, depth),
                    None => builder.nodes.get_mut(&next).unwrap().expanded = true,
                },
            }
        }
        builder
    }

    fn graph(&self, viewer: &Viewer) -> GraphView {
        self.explore(viewer, EdgeFilter::default(), 3)
            .finish(1000)
            .get()
            .clone()
    }
}

fn world() -> World {
    let nodes = vec![
        node(ROOT, None, Audience::AllPlayers, false),
        node(FRIEND, None, Audience::AllPlayers, false),
        node(HIDDEN, Some(ROOT), Audience::Dm, false),
        node(SECRET_MENTION, None, Audience::AllPlayers, false),
        node(TRASHED, None, Audience::AllPlayers, true),
        node(MAPPED, None, Audience::AllPlayers, false),
        node(CHILD, Some(ROOT), Audience::AllPlayers, false),
        node(BEHIND_HIDDEN, None, Audience::AllPlayers, false),
        node(FAR, None, Audience::AllPlayers, false),
        node(UNDER_HIDDEN, Some(HIDDEN), Audience::AllPlayers, false),
        node(AREA_PAGE, None, Audience::AllPlayers, false),
        node(DM_AREA_PAGE, None, Audience::AllPlayers, false),
    ];
    let mut world = World {
        nodes,
        bodies: HashMap::new(),
        relations: Vec::new(),
        backlinks: Vec::new(),
        depicting: Vec::new(),
        placements: Vec::new(),
        area_placements: Vec::new(),
        pins: Vec::new(),
        areas: Vec::new(),
        maps: vec![
            map_candidate(MAP, "The Vale", Audience::AllPlayers),
            map_candidate(HIDDEN_MAP, "Secret Vale", Audience::Dm),
            map_candidate(AREA_MAP, "Area Vale", Audience::AllPlayers),
            map_candidate(DM_AREA_MAP, "Hidden Area Vale", Audience::AllPlayers),
        ],
    };
    world.bodies.insert(
        id(ROOT),
        body(vec![
            paragraph_mention(FRIEND),
            paragraph_mention(HIDDEN),
            paragraph_mention(TRASHED),
            secret_for_a(paragraph_mention(SECRET_MENTION)),
        ]),
    );
    world
        .bodies
        .insert(id(FRIEND), body(vec![paragraph_mention(ROOT)]));
    world.relate(0x100, ROOT, FRIEND, RelationKind::FriendOf, Audience::AllPlayers);
    world.relate(0x101, ROOT, HIDDEN, RelationKind::RivalOf, Audience::AllPlayers);
    world.relate(0x102, ROOT, TRASHED, RelationKind::AllyOf, Audience::AllPlayers);
    world.relate(0x103, FRIEND, FAR, RelationKind::EnemyOf, Audience::AllPlayers);
    world.relate(
        0x104,
        HIDDEN,
        BEHIND_HIDDEN,
        RelationKind::FriendOf,
        Audience::AllPlayers,
    );
    // A relation only DMs may see, to a visible page.
    world.relate(0x105, ROOT, MAPPED, RelationKind::EnemyOf, Audience::Dm);
    // A mention of the root from a visible page, and one from a hidden page.
    world.backlink(ROOT, FAR, None);
    world.backlink(ROOT, HIDDEN, None);
    // The root is depicted by a visible map and pinned on a hidden one.
    world
        .depicting
        .push((id(ROOT), map_candidate(MAP, "The Vale", Audience::AllPlayers)));
    world.placements.push((
        id(ROOT),
        PlacementCandidate {
            map: map_candidate(HIDDEN_MAP, "Secret Vale", Audience::Dm),
            part_id: id(0x700),
            label: "Root".into(),
            audience: Audience::AllPlayers,
            group: None,
            floor: None,
        },
    ));
    // The root is in an area on a visible map, and in a DM-only area on another visible map.
    for (map, label, audience, part) in [
        (AREA_MAP, "Area Vale", Audience::AllPlayers, 0x701),
        (DM_AREA_MAP, "Hidden Area Vale", Audience::Dm, 0x702),
    ] {
        world.area_placements.push((
            id(ROOT),
            PlacementCandidate {
                map: map_candidate(map, label, Audience::AllPlayers),
                part_id: id(part),
                label: "Root area".into(),
                audience,
                group: None,
                floor: None,
            },
        ));
    }
    let area = |n: u128, link: PinLink, audience: Audience| AreaRecord {
        id: id(n),
        map: MAP,
        shape: AreaShape::Circle {
            x: 5.0,
            y: 5.0,
            radius: 2.0,
        },
        label: format!("Area {n}"),
        show_label: true,
        color: None,
        description: None,
        link: Some(link),
        floor: None,
        group: None,
        audience,
    };
    world.areas = vec![
        area(0x720, PinLink::Page(id(AREA_PAGE)), Audience::AllPlayers),
        area(0x721, PinLink::Page(id(DM_AREA_PAGE)), Audience::Dm),
        area(0x722, PinLink::Map(AREA_MAP), Audience::AllPlayers),
        area(0x723, PinLink::Map(DM_AREA_MAP), Audience::Dm),
    ];
    let pin = |n: u128, page: u128, audience: Audience| PinRecord {
        id: id(n),
        map: MAP,
        x: 1.0,
        y: 2.0,
        label: format!("Pin {n}"),
        show_label: true,
        icon: None,
        color: None,
        description: None,
        link: Some(PinLink::Page(id(page))),
        floor: None,
        group: None,
        audience,
    };
    world.pins = vec![
        pin(0x710, MAPPED, Audience::AllPlayers),
        pin(0x711, BEHIND_HIDDEN, Audience::Dm),
        pin(0x712, HIDDEN, Audience::AllPlayers),
    ];
    world
}

fn node_ids(graph: &GraphView) -> BTreeSet<Uuid> {
    graph.nodes.iter().map(|node| node.id).collect()
}

fn has_edge(graph: &GraphView, from: u128, to: u128, kind: EdgeKind) -> bool {
    graph
        .edges
        .iter()
        .any(|edge| edge.from == id(from) && edge.to == id(to) && edge.kind == kind)
}

#[test]
fn a_players_graph_holds_nothing_hidden() {
    let world = world();
    for viewer in [player(A), player(B)] {
        let graph = world.graph(&viewer);
        let text = serde_json::to_string(&graph).unwrap();
        for hidden in [HIDDEN, TRASHED, HIDDEN_MAP.as_u128()] {
            assert!(!text.contains(&id(hidden).to_string()), "{hidden} leaked: {text}");
        }
        for title in ["Page 12", "Page 14", "Secret Vale"] {
            assert!(!text.contains(title), "{title} leaked");
        }
        // Behind the hidden page and the DM-only relation and pin there is nothing to reach.
        assert!(!node_ids(&graph).contains(&id(BEHIND_HIDDEN)));
        assert!(!graph.edges.iter().any(|edge| edge.relation_id == Some(id(0x105))));
        assert!(!has_edge(&graph, ROOT, MAPPED, EdgeKind::Relation));
        // What they can see is there.
        assert!(has_edge(&graph, ROOT, FRIEND, EdgeKind::Relation));
        assert!(has_edge(&graph, FRIEND, FAR, EdgeKind::Relation));
        assert!(has_edge(&graph, ROOT, FRIEND, EdgeKind::Mention));
        assert!(has_edge(&graph, FAR, ROOT, EdgeKind::Mention));
        assert!(has_edge(&graph, ROOT, CHILD, EdgeKind::Parent));
        assert!(has_edge(&graph, MAP.as_u128(), ROOT, EdgeKind::Map));
        assert!(has_edge(&graph, MAPPED, MAP.as_u128(), EdgeKind::Map));
        assert!(!graph.truncated, "hidden pages never make a graph truncated");
    }
}

#[test]
fn a_page_below_a_hidden_page_moves_up_to_the_nearest_visible_parent() {
    let graph = world().graph(&player(A));
    assert!(has_edge(&graph, ROOT, UNDER_HIDDEN, EdgeKind::Parent));
}

#[test]
fn a_mention_in_a_secret_block_is_only_there_for_those_who_can_read_it() {
    let world = world();
    let for_a = world.graph(&player(A));
    assert!(has_edge(&for_a, ROOT, SECRET_MENTION, EdgeKind::Mention));
    let for_b = world.graph(&player(B));
    assert!(!node_ids(&for_b).contains(&id(SECRET_MENTION)));
    assert!(
        !serde_json::to_string(&for_b)
            .unwrap()
            .contains(&id(SECRET_MENTION).to_string())
    );
}

#[test]
fn the_dm_sees_what_the_players_do_not() {
    let graph = world().graph(&dm());
    let nodes = node_ids(&graph);
    for visible_to_dm in [HIDDEN, SECRET_MENTION, MAPPED, BEHIND_HIDDEN] {
        assert!(nodes.contains(&id(visible_to_dm)), "{visible_to_dm}");
    }
    assert!(nodes.contains(&HIDDEN_MAP));
    assert!(has_edge(&graph, ROOT, HIDDEN, EdgeKind::Relation));
    assert!(has_edge(&graph, ROOT, MAPPED, EdgeKind::Relation));
    assert!(has_edge(&graph, HIDDEN, BEHIND_HIDDEN, EdgeKind::Relation));
    assert!(has_edge(&graph, ROOT, HIDDEN, EdgeKind::Mention));
    assert!(has_edge(&graph, ROOT, HIDDEN_MAP.as_u128(), EdgeKind::Map));
    // A relation to a trashed page doesn't exist even for the DM (INV-5).
    assert!(!graph.edges.iter().any(|e| e.relation_id == Some(id(0x102))));
}

#[test]
fn a_pin_linking_a_hidden_page_adds_nothing_for_players() {
    let world = world();
    let view = world.map(&player(A)).unwrap();
    let mut builder = GraphBuilder::new(&player(A), MAP, EdgeFilter::default());
    builder.add_map(&view, 0);
    let graph = builder.finish(100).get().clone();
    let nodes = node_ids(&graph);
    assert!(nodes.contains(&id(MAPPED)));
    assert!(nodes.contains(&id(ROOT)), "the map depicts the root");
    assert!(!nodes.contains(&id(HIDDEN)));
    assert!(!nodes.contains(&id(BEHIND_HIDDEN)));

    let view = world.map(&dm()).unwrap();
    let mut builder = GraphBuilder::new(&dm(), MAP, EdgeFilter::default());
    builder.add_map(&view, 0);
    let graph = builder.finish(100).get().clone();
    assert!(node_ids(&graph).contains(&id(HIDDEN)));
    assert!(node_ids(&graph).contains(&id(BEHIND_HIDDEN)));
}

#[test]
fn edges_are_deduped() {
    let world = world();
    for viewer in [player(A), dm()] {
        let graph = world.graph(&viewer);
        let mut seen = BTreeSet::new();
        for edge in &graph.edges {
            let key = (edge.from, edge.to, edge.kind, edge.relation_id);
            assert!(seen.insert(key), "duplicate {edge:?}");
        }
        // The root–friend relation is seen from both pages; the mention from the root only once.
        assert_eq!(
            graph
                .edges
                .iter()
                .filter(|e| e.relation_id == Some(id(0x100)))
                .count(),
            1
        );
        assert_eq!(
            graph
                .edges
                .iter()
                .filter(|e| e.kind == EdgeKind::Parent && e.to == id(CHILD))
                .count(),
            1
        );
    }
}

#[test]
fn relation_edges_read_from_the_source_to_the_target() {
    let graph = world().graph(&player(A));
    let edge = graph
        .edges
        .iter()
        .find(|e| e.relation_id == Some(id(0x103)))
        .unwrap();
    assert_eq!((edge.from, edge.to), (id(FRIEND), id(FAR)));
    assert_eq!(edge.relation_kind, Some(RelationKind::EnemyOf));
    assert_eq!(edge.label.as_deref(), Some("enemyOf"));
    let parent = graph.edges.iter().find(|e| e.kind == EdgeKind::Parent).unwrap();
    assert_eq!(parent.label.as_deref(), Some("parent of"));
}

#[test]
fn a_custom_label_reads_from_the_page_it_belongs_to() {
    // FRIEND "employs" ROOT; read from ROOT (the target) the relation is "works for".
    let mut world = world();
    world.relate(0x1c0, FRIEND, ROOT, RelationKind::Custom, Audience::AllPlayers);
    let candidate = world.relations.last_mut().unwrap();
    candidate.record.content.custom_label = Some("employs".into());
    candidate.record.content.custom_inverse = Some("works for".into());
    let graph = world.graph(&player(A));
    let edge = graph
        .edges
        .iter()
        .find(|e| e.relation_id == Some(id(0x1c0)))
        .unwrap();
    // The root is expanded first, so its side's label is used: ROOT works for FRIEND.
    assert_eq!((edge.from, edge.to), (id(ROOT), id(FRIEND)));
    assert_eq!(edge.label.as_deref(), Some("works for"));
}

#[test]
fn the_filter_limits_edge_kinds() {
    let world = world();
    let builder = world.explore(&player(A), EdgeFilter::new([EdgeKind::Relation]), 3);
    let graph = builder.finish(100).get().clone();
    assert!(!graph.edges.is_empty());
    assert!(graph.edges.iter().all(|edge| edge.kind == EdgeKind::Relation));
    assert!(!node_ids(&graph).contains(&id(CHILD)));
}

#[test]
fn the_node_limit_keeps_the_root_and_the_nearest_nodes() {
    let world = world();
    let full = world.graph(&player(A));
    assert!(!full.truncated);
    let graph = world
        .explore(&player(A), EdgeFilter::default(), 3)
        .finish(3)
        .get()
        .clone();
    assert!(graph.truncated);
    assert_eq!(graph.nodes.len(), 3);
    assert_eq!(graph.nodes[0].id, id(ROOT));
    assert!(
        graph.nodes.iter().all(|node| node.depth <= 1),
        "{:?}",
        graph.nodes
    );
    let kept = node_ids(&graph);
    assert!(
        graph
            .edges
            .iter()
            .all(|e| kept.contains(&e.from) && kept.contains(&e.to))
    );
    // Even a zero limit keeps the root.
    let tiny = world
        .explore(&player(A), EdgeFilter::default(), 3)
        .finish(0)
        .get()
        .clone();
    assert_eq!(tiny.nodes.len(), 1);
    assert_eq!(tiny.nodes[0].id, id(ROOT));
}

#[test]
fn the_callers_caps_set_truncated() {
    let world = world();
    let mut builder = world.explore(&player(A), EdgeFilter::default(), 1);
    builder.note_truncated();
    assert!(builder.finish(100).get().truncated);
}

#[test]
fn the_frontier_is_what_was_found_and_not_yet_expanded() {
    let world = world();
    let mut builder = GraphBuilder::new(&player(A), id(ROOT), EdgeFilter::default());
    assert!(builder.next_frontier().is_empty());
    builder.add_page(&world.page(&player(A), ROOT).unwrap(), 0);
    assert!(builder.is_expanded(id(ROOT)));
    let frontier = builder.next_frontier();
    assert!(!frontier.is_empty());
    assert!(
        frontier
            .iter()
            .all(|(node, _)| *node != id(ROOT) && !builder.is_expanded(*node))
    );
    assert!(frontier.contains(&(MAP, NodeType::Map)));
    // Nearest first, then title.
    let titles: Vec<&str> = frontier
        .iter()
        .map(|(node, _)| builder.nodes[node].title.as_str())
        .collect();
    let mut sorted = titles.clone();
    sorted.sort_by_key(|title| title.to_lowercase());
    assert_eq!(titles, sorted);
}

#[test]
fn only_expanded_nodes_carry_a_summary() {
    let graph = world().graph(&player(A));
    let root = graph.nodes.iter().find(|n| n.id == id(ROOT)).unwrap();
    assert_eq!(root.summary.as_deref(), Some("Summary of Page 10"));
    let shallow = world()
        .explore(&player(A), EdgeFilter::default(), 0)
        .finish(100)
        .get()
        .clone();
    let friend = shallow.nodes.iter().find(|n| n.id == id(FRIEND)).unwrap();
    assert_eq!(friend.summary, None);
}

#[test]
fn a_dm_view_added_for_a_player_is_ignored() {
    let world = world();
    let dm_view = world.page(&dm(), ROOT).unwrap();
    let mut builder = GraphBuilder::new(&player(A), id(ROOT), EdgeFilter::default());
    builder.add_page(&dm_view, 0);
    let graph = builder.finish(100).get().clone();
    assert!(graph.nodes.is_empty() && graph.edges.is_empty());
}

#[test]
fn connections_find_shortest_paths() {
    let world = world();
    let connection = world
        .explore(&player(A), EdgeFilter::default(), 3)
        .connection(id(ROOT), id(FAR), 4, false)
        .get()
        .clone();
    assert!(connection.found);
    // Directly through the mention from FAR to the root.
    assert_eq!(connection.paths.len(), 1);
    assert_eq!(connection.paths[0].nodes.len(), 2);
    assert_eq!(connection.paths[0].edges.len(), 1);

    // Without mentions the shortest way is through the friend.
    let connection = world
        .explore(&player(A), EdgeFilter::new([EdgeKind::Relation]), 3)
        .connection(id(ROOT), id(FAR), 4, false)
        .get()
        .clone();
    let path = &connection.paths[0];
    let ids: Vec<Uuid> = path.nodes.iter().map(|node| node.id).collect();
    assert_eq!(ids, vec![id(ROOT), id(FRIEND), id(FAR)]);
    assert_eq!(
        path.nodes.iter().map(|n| n.depth).collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    assert_eq!(path.edges.len(), 2);

    // Too short a limit.
    let none = world
        .explore(&player(A), EdgeFilter::new([EdgeKind::Relation]), 3)
        .connection(id(ROOT), id(FAR), 1, false)
        .get()
        .clone();
    assert!(!none.found && none.paths.is_empty());
}

#[test]
fn connections_report_at_most_three_paths_in_a_stable_order() {
    let mut world = world();
    for n in 30..36u128 {
        world.nodes.push(node(n, None, Audience::AllPlayers, false));
    }
    for n in 30..35u128 {
        world.relate(0x200 + n, ROOT, n, RelationKind::FriendOf, Audience::AllPlayers);
        world.relate(0x300 + n, n, 35, RelationKind::FriendOf, Audience::AllPlayers);
    }
    let run = || {
        serde_json::to_value(
            world
                .explore(&player(A), EdgeFilter::new([EdgeKind::Relation]), 3)
                .connection(id(ROOT), id(35), 3, false)
                .get(),
        )
        .unwrap()
    };
    let first = run();
    assert_eq!(first["paths"].as_array().unwrap().len(), MAX_PATHS);
    assert_eq!(first, run());
    let middles: Vec<&str> = first["paths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|path| path["nodes"][1]["id"].as_str().unwrap())
        .collect();
    let mut sorted = middles.clone();
    sorted.sort_unstable();
    assert_eq!(middles, sorted);
}

#[test]
fn a_hidden_target_looks_like_a_missing_one() {
    let world = world();
    let ask = |viewer: &Viewer, to: Uuid| {
        serde_json::to_value(
            world
                .explore(viewer, EdgeFilter::default(), 3)
                .connection(id(ROOT), to, 5, false)
                .get(),
        )
        .unwrap()
    };
    let missing = Uuid::from_u128(0xdead);
    for viewer in [player(A), player(B)] {
        for hidden in [HIDDEN, BEHIND_HIDDEN, TRASHED] {
            let hidden_answer = ask(&viewer, id(hidden));
            assert_eq!(hidden_answer["found"], false, "{hidden}");
            // The very same answer as for a page that doesn't exist: the id asked about isn't echoed.
            assert_eq!(hidden_answer, ask(&viewer, missing));
            assert!(hidden_answer.get("to").is_none(), "{hidden_answer}");
        }
    }
    // The DM can reach the page behind the hidden one.
    let found = ask(&dm(), id(BEHIND_HIDDEN));
    assert_eq!(found["found"], true);
    assert_eq!(found["paths"][0]["nodes"].as_array().unwrap().len(), 3);
}

#[test]
fn the_same_input_gives_the_same_graph() {
    let world = world();
    for viewer in [dm(), player(A)] {
        let a = serde_json::to_string(&world.graph(&viewer)).unwrap();
        let b = serde_json::to_string(&world.graph(&viewer)).unwrap();
        assert_eq!(a, b);
    }
    let mut reversed = self::world();
    reversed.relations.reverse();
    reversed.backlinks.reverse();
    assert_eq!(
        serde_json::to_string(&reversed.graph(&dm())).unwrap(),
        serde_json::to_string(&world.graph(&dm())).unwrap()
    );
}

#[test]
fn views_serialize_in_camel_case() {
    let graph = serde_json::to_value(world().graph(&player(A))).unwrap();
    assert_eq!(graph["root"], json!(id(ROOT)));
    assert!(graph["nodes"][0]["nodeType"] == "page");
    assert!(
        graph["edges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "relation" && e["relationId"].is_string())
    );
    assert_eq!(
        serde_json::to_value(EdgeFilter::default()).unwrap(),
        json!(["relation", "mention", "parent", "map"])
    );
    let parsed: EdgeFilter = serde_json::from_value(json!(["map"])).unwrap();
    assert!(parsed.allows(EdgeKind::Map) && !parsed.allows(EdgeKind::Mention));
}

fn audience_strategy() -> impl Strategy<Value = Audience> {
    prop_oneof![
        Just(Audience::Dm),
        Just(Audience::AllPlayers),
        Just(Audience::players([A])),
        Just(Audience::players([B])),
    ]
}

proptest! {
    /// Whatever the audiences, a player's graph holds only pages that player can see, and no
    /// edge touches anything else.
    #[test]
    fn a_players_graph_only_holds_pages_they_can_see(
        audiences in proptest::collection::vec(audience_strategy(), 6),
        gates in proptest::collection::vec(audience_strategy(), 6),
        deleted in proptest::collection::vec(any::<bool>(), 6),
    ) {
        let mut nodes = vec![node(ROOT, None, Audience::AllPlayers, false)];
        for (i, audience) in audiences.iter().enumerate() {
            let n = 40 + i as u128;
            // Alternate flat and nested pages so re-homing is exercised.
            let parent = if i % 2 == 0 { Some(ROOT) } else { Some(n - 1) };
            nodes.push(node(n, parent, audience.clone(), deleted[i]));
        }
        let mut world = World {
            nodes,
            bodies: HashMap::new(),
            relations: Vec::new(),
            backlinks: Vec::new(),
            depicting: Vec::new(),
            placements: Vec::new(),
        area_placements: Vec::new(),
            pins: Vec::new(),
        areas: Vec::new(),
            maps: Vec::new(),
        };
        let mut content = Vec::new();
        for (i, gate) in gates.iter().enumerate() {
            let n = 40 + i as u128;
            world.relate(0x900 + n, ROOT, n, RelationKind::FriendOf, gate.clone());
            world.backlink(ROOT, n, Some(gate.clone()));
            content.push(paragraph_mention(n));
        }
        world.bodies.insert(id(ROOT), body(content));
        for viewer in [player(A), player(B), dm()] {
            let graph = world.graph(&viewer);
            let may_see = |n: u128| {
                let node = world.node(n);
                !node.deleted && node.audience.admits(&viewer)
            };
            for graph_node in &graph.nodes {
                let n = graph_node.id.as_u128();
                prop_assert!(n == ROOT || may_see(n), "{n} for {viewer:?}");
            }
            let kept = node_ids(&graph);
            for edge in &graph.edges {
                prop_assert!(kept.contains(&edge.from) && kept.contains(&edge.to));
            }
        }
    }
}

#[test]
fn areas_make_map_edges_like_pins() {
    let world = world();
    for viewer in [player(A), player(B)] {
        let graph = world.graph(&viewer);
        // The page's own area placement, and the map's area links.
        assert!(has_edge(&graph, ROOT, AREA_MAP.as_u128(), EdgeKind::Map));
        assert!(has_edge(&graph, AREA_PAGE, MAP.as_u128(), EdgeKind::Map));
        assert!(has_edge(&graph, MAP.as_u128(), AREA_MAP.as_u128(), EdgeKind::Map));
        // DM-only areas leave no trace.
        let text = serde_json::to_string(&graph).unwrap();
        for hidden in [DM_AREA_PAGE, DM_AREA_MAP.as_u128()] {
            assert!(!text.contains(&id(hidden).to_string()), "{hidden} leaked");
        }
        assert!(!text.contains("Hidden Area Vale"));
    }
    let graph = world.graph(&dm());
    assert!(has_edge(&graph, ROOT, DM_AREA_MAP.as_u128(), EdgeKind::Map));
    assert!(has_edge(&graph, DM_AREA_PAGE, MAP.as_u128(), EdgeKind::Map));
    assert!(has_edge(
        &graph,
        MAP.as_u128(),
        DM_AREA_MAP.as_u128(),
        EdgeKind::Map
    ));
}

#[test]
fn a_view_refused_by_the_dm_check_is_not_offered_again() {
    let world = world();
    let dm_view = world.page(&dm(), ROOT).unwrap();
    let friend_for_dm = world.page(&dm(), FRIEND).unwrap();
    let mut builder = GraphBuilder::new(&player(A), id(ROOT), EdgeFilter::default());
    let root = world.page(&player(A), ROOT).unwrap();
    builder.add_page(&root, 0);
    assert!(builder.next_frontier().iter().any(|(n, _)| *n == id(FRIEND)));
    builder.add_page(&friend_for_dm, 1);
    assert!(builder.is_expanded(id(FRIEND)));
    assert!(builder.next_frontier().iter().all(|(n, _)| *n != id(FRIEND)));
    let _ = dm_view;
}

#[test]
fn a_connection_from_a_node_to_itself_is_found_at_once() {
    let world = world();
    let connection = world
        .explore(&player(A), EdgeFilter::default(), 2)
        .connection(id(ROOT), id(ROOT), 3, false)
        .get()
        .clone();
    assert!(connection.found && !connection.truncated);
    assert_eq!(connection.paths.len(), 1);
    assert_eq!(connection.paths[0].nodes.len(), 1);
    assert!(connection.paths[0].edges.is_empty());
}

#[test]
fn the_truncated_flag_of_a_connection_is_the_callers() {
    let world = world();
    let missing = world
        .explore(&player(A), EdgeFilter::default(), 2)
        .connection(id(ROOT), id(HIDDEN), 3, true)
        .get()
        .clone();
    assert!(!missing.found && missing.truncated);
    let none = world
        .explore(&player(A), EdgeFilter::default(), 2)
        .connection(id(ROOT), id(HIDDEN), 3, false)
        .get()
        .clone();
    assert!(!none.found && !none.truncated);
}
