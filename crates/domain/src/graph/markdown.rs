//! The link graph as Lore Markdown for AI agents. Built only from projected graph views, so a
//! hidden node or edge is simply not there.

use std::collections::HashMap;
use std::fmt::Write as _;

use uuid::Uuid;

use super::{ConnectionView, EdgeKind, GraphEdgeView, GraphNodeView, GraphView, NodeType};
use crate::pages::{map_mention, mention};
use crate::richtext::escape_text;
use crate::visibility::Projected;

fn node_link(node: &GraphNodeView) -> String {
    match node.node_type {
        NodeType::Page => mention(&node.title, node.id),
        NodeType::Map => map_mention(&node.title, node.id),
    }
}

fn edge_text(edge: &GraphEdgeView) -> String {
    match (&edge.label, edge.kind) {
        (Some(label), _) => label_text(label),
        (None, EdgeKind::Mention) => "mentions".to_owned(),
        (None, EdgeKind::Parent) => "parent of".to_owned(),
        (None, EdgeKind::Map) => "on map".to_owned(),
        (None, EdgeKind::Relation) => "related to".to_owned(),
    }
}

fn label_text(label: &str) -> String {
    escape_text(label)
}

/// The nodes and links around a page. One bullet per node (nearest first), then one line per link
/// as `A —label→ B`.
pub fn graph_markdown(graph: &Projected<GraphView>) -> String {
    let graph = graph.get();
    let titles: HashMap<Uuid, &GraphNodeView> = graph.nodes.iter().map(|n| (n.id, n)).collect();
    let mut out = String::from("## Nodes\n\n");
    for node in &graph.nodes {
        let kind = node.kind.map_or("map", |kind| kind.as_str());
        let _ = write!(
            out,
            "- {} ({kind}) — {} link(s) away",
            node_link(node),
            node.depth
        );
        if node.id == graph.root {
            out.push_str(" — start");
        }
        if let Some(summary) = node.summary.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let _ = write!(
                out,
                " — {}",
                escape_text(summary)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            );
        }
        out.push('\n');
    }
    out.push_str("\n## Links\n\n");
    let mut any = false;
    for edge in &graph.edges {
        if let (Some(from), Some(to)) = (titles.get(&edge.from), titles.get(&edge.to)) {
            any = true;
            let _ = writeln!(
                out,
                "- {} —{}→ {}",
                node_link(from),
                edge_text(edge),
                node_link(to)
            );
        }
    }
    if !any {
        out.push_str("No links.\n");
    }
    if graph.truncated {
        out.push_str(
            "\nThe result was cut short (size limit). Call explore_links again on a node to go further.\n",
        );
    }
    out
}

/// The shortest paths between two pages, `[[A|page:..]] —friend of→ [[B|page:..]]`, or a plain
/// "no connection found".
pub fn connection_markdown(connection: &Projected<ConnectionView>) -> String {
    let connection = connection.get();
    if !connection.found {
        let mut out = String::from("No connection found within the searched distance.\n");
        if connection.truncated {
            out.push_str("The search was cut short by a size limit, so a longer path may exist.\n");
        }
        return out;
    }
    let mut out = String::new();
    for (index, path) in connection.paths.iter().enumerate() {
        let _ = write!(out, "{}. ", index + 1);
        for (position, node) in path.nodes.iter().enumerate() {
            if position > 0 {
                match path.edges.get(position - 1) {
                    Some(edge) => {
                        // An edge may be stored in the other direction than the walk.
                        let text = edge_text(edge);
                        if edge.to == node.id {
                            let _ = write!(out, " —{text}→ ");
                        } else {
                            let _ = write!(out, " ←{text}— ");
                        }
                    }
                    None => out.push_str(" — "),
                }
            }
            out.push_str(&node_link(node));
        }
        out.push('\n');
    }
    if connection.truncated {
        out.push_str("\nThe search was cut short by a size limit; shorter paths could be missing.\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_map_title_cannot_turn_its_link_into_a_page_link() {
        let id = Uuid::from_u128(0x600);
        let node = GraphNodeView {
            id,
            node_type: NodeType::Map,
            kind: None,
            title: "a|page:b".into(),
            slug: None,
            summary: None,
            depth: 1,
        };
        assert_eq!(node_link(&node), format!("[[a\\|page:b|map:{id}]]"));
    }
}
