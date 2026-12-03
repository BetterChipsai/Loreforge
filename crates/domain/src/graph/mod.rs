//! The link graph for agents (`explore_links`, `find_connection`).
//!
//! Safe by construction: a [`GraphBuilder`] only reads fields of views that already went through
//! the projection layer for the same viewer ([`Projected<PageView>`], [`Projected<MapView>`]).
//! It never sees storage records, so a page the viewer can't see (hidden, trashed, narrowed by a
//! secret block, a gated relation or a pin group) has no way in: INV-1, INV-2, INV-4, INV-5.
//!
//! The server fetches the projected views node by node (the same ones the REST API returns), asks
//! [`GraphBuilder::next_frontier`] what to fetch next and stops when its own caps say so. A cut
//! made by those caps ([`GraphBuilder::note_truncated`], `node_limit`) is the only thing that sets
//! `truncated`; nothing that was hidden ever does.

mod markdown;

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::maps::{MapLinkView, MapView};
use crate::pages::{PageKind, PageLinkView, PageView};
use crate::relations::{Direction, RelationKind};
use crate::viewer::Viewer;
use crate::visibility::Projected;

pub use markdown::{connection_markdown, graph_markdown};

/// How two nodes are linked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EdgeKind {
    /// A relation between two pages.
    Relation,
    /// A page mention (directed: from the mentioning page or map to the mentioned page).
    Mention,
    /// A parent in the page tree (from the parent to the child).
    Parent,
    /// A page placed on a map by a pin or a map field, or depicted by one.
    Map,
}

impl EdgeKind {
    pub const ALL: [EdgeKind; 4] = [Self::Relation, Self::Mention, Self::Parent, Self::Map];
}

/// Which kinds of edge to follow. Defaults to all of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EdgeFilter(BTreeSet<EdgeKind>);

impl Default for EdgeFilter {
    fn default() -> Self {
        Self(EdgeKind::ALL.into_iter().collect())
    }
}

impl EdgeFilter {
    pub fn new(kinds: impl IntoIterator<Item = EdgeKind>) -> Self {
        Self(kinds.into_iter().collect())
    }

    pub fn allows(&self, kind: EdgeKind) -> bool {
        self.0.contains(&kind)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NodeType {
    Page,
    Map,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphNodeView {
    pub id: Uuid,
    pub node_type: NodeType,
    /// The page kind; absent for maps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<PageKind>,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    /// Only for nodes whose whole view was added.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Links from the root.
    pub depth: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphEdgeView {
    pub from: Uuid,
    pub to: Uuid,
    pub kind: EdgeKind,
    /// Relations: the custom label for this direction, else the kind's key, then the descriptor
    /// (`parentOf (older brother)`). Parent: "parent of". Maps: "on map" or "depicts".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Relations: the stored kind, read from `from` to `to`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relation_kind: Option<RelationKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relation_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphView {
    pub root: Uuid,
    pub nodes: Vec<GraphNodeView>,
    pub edges: Vec<GraphEdgeView>,
    /// Set only when the caller's own caps (node limit, depth) cut the graph short.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PathView {
    pub nodes: Vec<GraphNodeView>,
    pub edges: Vec<GraphEdgeView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionView {
    /// The two pages, only when both are visible to the viewer: an id the viewer can't see is
    /// never echoed back (INV-4), so a hidden page and a missing one answer alike.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<Uuid>,
    pub found: bool,
    /// Set by the caller when it stopped fetching early (its caps), so an empty result may only
    /// mean "not found within what was explored". Never set by anything hidden.
    pub truncated: bool,
    pub paths: Vec<PathView>,
}

/// At most this many shortest paths.
pub const MAX_PATHS: usize = 3;

#[derive(Debug, Clone)]
struct NodeInfo {
    node_type: NodeType,
    kind: Option<PageKind>,
    title: String,
    slug: Option<String>,
    summary: Option<String>,
    depth: u8,
    expanded: bool,
}

impl NodeInfo {
    fn view(&self, id: Uuid, depth: u8) -> GraphNodeView {
        GraphNodeView {
            id,
            node_type: self.node_type,
            kind: self.kind,
            title: self.title.clone(),
            slug: self.slug.clone(),
            summary: self.summary.clone(),
            depth,
        }
    }
}

/// Dedupe key of an edge: relations by id, the rest by their ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum EdgeKey {
    Relation(Uuid),
    Mention(Uuid, Uuid),
    Parent(Uuid, Uuid),
    Map(Uuid, Uuid),
}

type Adjacency<'a> = BTreeMap<Uuid, BTreeMap<Uuid, Vec<&'a GraphEdgeView>>>;

pub struct GraphBuilder {
    viewer: Viewer,
    root: Uuid,
    filter: EdgeFilter,
    nodes: HashMap<Uuid, NodeInfo>,
    edges: BTreeMap<EdgeKey, GraphEdgeView>,
    truncated: bool,
}

fn plain(from: Uuid, to: Uuid, kind: EdgeKind, label: Option<&str>) -> GraphEdgeView {
    GraphEdgeView {
        from,
        to,
        kind,
        label: label.map(str::to_owned),
        relation_kind: None,
        relation_id: None,
    }
}

impl GraphBuilder {
    pub fn new(viewer: &Viewer, root: Uuid, filter: EdgeFilter) -> Self {
        Self {
            viewer: *viewer,
            root,
            filter,
            nodes: HashMap::new(),
            edges: BTreeMap::new(),
            truncated: false,
        }
    }

    pub fn is_expanded(&self, id: Uuid) -> bool {
        self.nodes.get(&id).is_some_and(|node| node.expanded)
    }

    /// Whether a node (expanded or only discovered) is in the graph so far.
    pub fn has_node(&self, id: Uuid) -> bool {
        self.nodes.contains_key(&id)
    }

    /// Records that the caller stopped expanding because of its own cap (depth, fetch budget).
    pub fn note_truncated(&mut self) {
        self.truncated = true;
    }

    /// Discovered nodes whose views haven't been added yet, nearest first, then by title, then id.
    pub fn next_frontier(&self) -> Vec<(Uuid, NodeType)> {
        let mut open: Vec<(&Uuid, &NodeInfo)> =
            self.nodes.iter().filter(|(_, node)| !node.expanded).collect();
        open.sort_by(|(a_id, a), (b_id, b)| {
            a.depth
                .cmp(&b.depth)
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
                .then_with(|| a_id.cmp(b_id))
        });
        open.into_iter().map(|(id, node)| (*id, node.node_type)).collect()
    }

    fn discover(
        &mut self,
        id: Uuid,
        node_type: NodeType,
        kind: Option<PageKind>,
        title: &str,
        slug: Option<&str>,
        depth: u8,
    ) {
        let node = self.nodes.entry(id).or_insert_with(|| NodeInfo {
            node_type,
            kind,
            title: title.to_owned(),
            slug: slug.map(str::to_owned),
            summary: None,
            depth,
            expanded: false,
        });
        node.depth = node.depth.min(depth);
    }

    fn page_edge(&mut self, id: Uuid, depth: u8, other: &PageLinkView, key: EdgeKey, edge: GraphEdgeView) {
        if other.id == id || !self.filter.allows(edge.kind) {
            return;
        }
        self.discover(
            other.id,
            NodeType::Page,
            Some(other.kind),
            &other.title,
            Some(&other.slug),
            depth.saturating_add(1),
        );
        self.edges.entry(key).or_insert(edge);
    }

    fn map_edge(&mut self, id: Uuid, depth: u8, map: &MapLinkView, key: EdgeKey, edge: GraphEdgeView) {
        if map.id == id || !self.filter.allows(edge.kind) {
            return;
        }
        self.discover(
            map.id,
            NodeType::Map,
            None,
            &map.title,
            None,
            depth.saturating_add(1),
        );
        self.edges.entry(key).or_insert(edge);
    }

    /// A view the fail-closed check refused: the node counts as expanded (with no edges), so the
    /// frontier never offers it again.
    pub fn ignore(&mut self, id: Uuid) {
        if let Some(node) = self.nodes.get_mut(&id) {
            node.expanded = true;
        }
    }

    /// Adds a page's view: the page itself, and an edge for every link the view carries.
    pub fn add_page(&mut self, view: &Projected<PageView>, depth: u8) {
        let page = view.get();
        // A DM-only block in a player's view means it wasn't made for them: fail closed.
        if !self.viewer.is_dm() && page.dm.is_some() {
            self.ignore(page.id);
            return;
        }
        let id = page.id;
        let depth = self.nodes.get(&id).map_or(depth, |node| node.depth.min(depth));
        self.nodes.insert(
            id,
            NodeInfo {
                node_type: NodeType::Page,
                kind: Some(page.kind),
                title: page.title.clone(),
                slug: Some(page.slug.clone()),
                summary: page.summary.clone(),
                depth,
                expanded: true,
            },
        );

        for relation in &page.relations {
            // A custom label is the one for reading from this page (`custom_inverse` on the
            // target's side), so a labelled edge starts here. Built-in kinds keep the stored
            // direction their key names.
            let outgoing = matches!(relation.direction, Direction::Outgoing) || relation.label.is_some();
            let (from, to) = if outgoing {
                (id, relation.other.id)
            } else {
                (relation.other.id, id)
            };
            let base = relation
                .label
                .clone()
                .unwrap_or_else(|| relation.kind.key().to_owned());
            let label = match &relation.descriptor {
                Some(descriptor) => format!("{base} ({descriptor})"),
                None => base,
            };
            let edge = GraphEdgeView {
                from,
                to,
                kind: EdgeKind::Relation,
                label: Some(label),
                relation_kind: Some(relation.kind),
                relation_id: Some(relation.id),
            };
            self.page_edge(id, depth, &relation.other, EdgeKey::Relation(relation.id), edge);
        }
        for target in &page.mentions {
            let other = PageLinkView {
                id: target.id,
                title: target.title.clone(),
                slug: target.slug.clone(),
                kind: target.kind,
            };
            let edge = plain(id, target.id, EdgeKind::Mention, None);
            self.page_edge(id, depth, &other, EdgeKey::Mention(id, target.id), edge);
        }
        for source in &page.backlinks {
            let edge = plain(source.id, id, EdgeKind::Mention, None);
            self.page_edge(id, depth, source, EdgeKey::Mention(source.id, id), edge);
        }
        if let Some(parent) = page.ancestors.last() {
            let edge = plain(parent.id, id, EdgeKind::Parent, Some("parent of"));
            self.page_edge(id, depth, parent, EdgeKey::Parent(id, parent.id), edge);
        }
        for child in &page.children {
            let edge = plain(id, child.id, EdgeKind::Parent, Some("parent of"));
            self.page_edge(id, depth, child, EdgeKey::Parent(child.id, id), edge);
        }
        for map in &page.derived.maps {
            let edge = plain(map.id, id, EdgeKind::Map, Some("depicts"));
            self.map_edge(id, depth, map, EdgeKey::Map(id, map.id), edge);
        }
        for pin in &page.derived.pins {
            let edge = plain(id, pin.map.id, EdgeKind::Map, Some("on map"));
            self.map_edge(id, depth, &pin.map, EdgeKey::Map(id, pin.map.id), edge);
        }
        for area in &page.derived.areas {
            let edge = plain(id, area.map.id, EdgeKind::Map, Some("on map"));
            self.map_edge(id, depth, &area.map, EdgeKey::Map(id, area.map.id), edge);
        }
        for map in &page.maps {
            let edge = plain(id, map.id, EdgeKind::Map, Some("on map"));
            self.map_edge(id, depth, map, EdgeKey::Map(id, map.id), edge);
        }
    }

    /// Adds a map's view: the map, the page it depicts, the pages its pins link to, the maps they
    /// link to and the pages its description and pin descriptions mention.
    pub fn add_map(&mut self, view: &Projected<MapView>, depth: u8) {
        let map = view.get();
        if !self.viewer.is_dm() && map.dm.is_some() {
            self.ignore(map.id);
            return;
        }
        let id = map.id;
        let depth = self.nodes.get(&id).map_or(depth, |node| node.depth.min(depth));
        self.nodes.insert(
            id,
            NodeInfo {
                node_type: NodeType::Map,
                kind: None,
                title: map.title.clone(),
                slug: None,
                summary: None,
                depth,
                expanded: true,
            },
        );

        if let Some(page) = &map.depicts {
            let edge = plain(id, page.id, EdgeKind::Map, Some("depicts"));
            self.page_edge(id, depth, page, EdgeKey::Map(page.id, id), edge);
        }
        for pin in &map.pins {
            if let Some(target) = &pin.link_page {
                let other = PageLinkView {
                    id: target.id,
                    title: target.title.clone(),
                    slug: target.slug.clone(),
                    kind: target.kind,
                };
                let edge = plain(target.id, id, EdgeKind::Map, Some("on map"));
                self.page_edge(id, depth, &other, EdgeKey::Map(target.id, id), edge);
            }
            if let Some(other) = &pin.link_map {
                let edge = plain(id, other.id, EdgeKind::Map, Some("on map"));
                self.map_edge(id, depth, other, EdgeKey::Map(id, other.id), edge);
            }
        }
        for area in &map.areas {
            if let Some(target) = &area.link_page {
                let other = PageLinkView {
                    id: target.id,
                    title: target.title.clone(),
                    slug: target.slug.clone(),
                    kind: target.kind,
                };
                let edge = plain(target.id, id, EdgeKind::Map, Some("on map"));
                self.page_edge(id, depth, &other, EdgeKey::Map(target.id, id), edge);
            }
            if let Some(other) = &area.link_map {
                let edge = plain(id, other.id, EdgeKind::Map, Some("on map"));
                self.map_edge(id, depth, other, EdgeKey::Map(id, other.id), edge);
            }
        }
        for target in &map.mentions {
            let other = PageLinkView {
                id: target.id,
                title: target.title.clone(),
                slug: target.slug.clone(),
                kind: target.kind,
            };
            let edge = plain(id, target.id, EdgeKind::Mention, None);
            self.page_edge(id, depth, &other, EdgeKey::Mention(id, target.id), edge);
        }
    }

    /// The graph, keeping the `node_limit` nodes nearest the root (then by title, then id).
    pub fn finish(self, node_limit: usize) -> Projected<GraphView> {
        let root = self.root;
        let mut order: Vec<(&Uuid, &NodeInfo)> = self.nodes.iter().collect();
        order.sort_by(|(a_id, a), (b_id, b)| {
            (**a_id != root)
                .cmp(&(**b_id != root))
                .then_with(|| a.depth.cmp(&b.depth))
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
                .then_with(|| a_id.cmp(b_id))
        });
        let cut = order.len() > node_limit.max(1);
        order.truncate(node_limit.max(1));
        let kept: BTreeSet<Uuid> = order.iter().map(|(id, _)| **id).collect();
        let nodes = order
            .iter()
            .map(|(id, node)| node.view(**id, node.depth))
            .collect();
        let mut edges: Vec<GraphEdgeView> = self
            .edges
            .into_values()
            .filter(|edge| kept.contains(&edge.from) && kept.contains(&edge.to))
            .collect();
        edges.sort_by(edge_order);
        Projected::new(GraphView {
            root,
            nodes,
            edges,
            truncated: self.truncated || cut,
        })
    }

    /// Shortest paths (at most [`MAX_PATHS`]) between two nodes over the admitted edges, each
    /// followed in both directions, up to `max_depth` links. Unknown, hidden and unreachable ends
    /// all give the same empty result. `truncated` is the caller's flag for having stopped
    /// fetching early; it is passed through so "no path" and "stopped early" differ. `from == to`
    /// is found at once: one node, no edges.
    pub fn connection(
        self,
        from: Uuid,
        to: Uuid,
        max_depth: u8,
        truncated: bool,
    ) -> Projected<ConnectionView> {
        let seen = |id: Uuid| self.nodes.contains_key(&id).then_some(id);
        let not_found = || {
            Projected::new(ConnectionView {
                from: seen(from),
                to: seen(to),
                found: false,
                truncated,
                paths: Vec::new(),
            })
        };
        if !self.nodes.contains_key(&from) || !self.nodes.contains_key(&to) {
            return not_found();
        }
        // Undirected adjacency, deterministic: neighbours by id, parallel edges by sort order.
        let mut edges: Vec<&GraphEdgeView> = self.edges.values().collect();
        edges.sort_by(|a, b| edge_order(a, b));
        let mut adjacency: Adjacency<'_> = BTreeMap::new();
        for edge in edges {
            adjacency
                .entry(edge.from)
                .or_default()
                .entry(edge.to)
                .or_default()
                .push(edge);
            adjacency
                .entry(edge.to)
                .or_default()
                .entry(edge.from)
                .or_default()
                .push(edge);
        }
        let mut dist: HashMap<Uuid, u8> = HashMap::from([(from, 0)]);
        let mut queue = VecDeque::from([from]);
        while let Some(current) = queue.pop_front() {
            let d = dist[&current];
            if current == to || d >= max_depth {
                continue;
            }
            for next in adjacency.get(&current).into_iter().flat_map(BTreeMap::keys) {
                if !dist.contains_key(next) {
                    dist.insert(*next, d + 1);
                    queue.push_back(*next);
                }
            }
        }
        if !dist.contains_key(&to) {
            return not_found();
        }
        let mut paths: Vec<Vec<Uuid>> = Vec::new();
        collect_paths(&adjacency, &dist, to, &mut vec![from], &mut paths);
        let paths = paths
            .into_iter()
            .map(|ids| PathView {
                nodes: ids
                    .iter()
                    .enumerate()
                    .map(|(i, id)| self.nodes[id].view(*id, u8::try_from(i).unwrap_or(u8::MAX)))
                    .collect(),
                edges: ids
                    .windows(2)
                    .filter_map(|pair| {
                        adjacency
                            .get(&pair[0])?
                            .get(&pair[1])?
                            .first()
                            .map(|edge| (*edge).clone())
                    })
                    .collect(),
            })
            .collect();
        Projected::new(ConnectionView {
            from: Some(from),
            to: Some(to),
            found: true,
            truncated,
            paths,
        })
    }
}

/// Walks the shortest-path DAG from the origin, neighbours in id order, stopping at [`MAX_PATHS`].
fn collect_paths(
    adjacency: &Adjacency<'_>,
    dist: &HashMap<Uuid, u8>,
    to: Uuid,
    stack: &mut Vec<Uuid>,
    paths: &mut Vec<Vec<Uuid>>,
) {
    let Some(&current) = stack.last() else { return };
    if current == to {
        paths.push(stack.clone());
        return;
    }
    let d = dist[&current];
    for next in adjacency.get(&current).into_iter().flat_map(BTreeMap::keys) {
        if paths.len() >= MAX_PATHS {
            return;
        }
        if dist.get(next) == Some(&(d + 1)) && leads_to(adjacency, dist, *next, to) {
            stack.push(*next);
            collect_paths(adjacency, dist, to, stack, paths);
            stack.pop();
        }
    }
}

/// Whether `to` is reachable from `node` along strictly increasing distance.
fn leads_to(adjacency: &Adjacency<'_>, dist: &HashMap<Uuid, u8>, node: Uuid, to: Uuid) -> bool {
    let Some(&target) = dist.get(&to) else {
        return false;
    };
    let mut level = BTreeSet::from([node]);
    let mut d = dist[&node];
    while d < target {
        level = level
            .iter()
            .flat_map(|id| adjacency.get(id).into_iter().flat_map(BTreeMap::keys))
            .filter(|next| dist.get(*next) == Some(&(d + 1)))
            .copied()
            .collect();
        if level.is_empty() {
            return false;
        }
        d += 1;
    }
    level.contains(&to)
}

fn edge_order(a: &GraphEdgeView, b: &GraphEdgeView) -> std::cmp::Ordering {
    (a.from, a.to, a.kind, a.relation_id, &a.label).cmp(&(b.from, b.to, b.kind, b.relation_id, &b.label))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
