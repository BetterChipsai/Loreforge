//! The navigation tree of one universe as one viewer sees it (SPEC §5.1).
//!
//! Only visible pages appear. A page whose ancestors are hidden hangs under its nearest visible
//! ancestor, or at the root; the hidden pages in between leave no trace (INV-4).

use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use super::{PageKind, page_visible};
use crate::audience::Audience;
use crate::viewer::Viewer;

/// The navigation facts of one page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageNode {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub kind: PageKind,
    pub title: String,
    pub slug: String,
    pub audience: Audience,
    pub deleted: bool,
}

/// One universe's pages, with one viewer's visibility worked out once. The tree remembers its
/// viewer, so projectors can refuse a tree built for someone else.
#[derive(Debug, Clone)]
pub struct PageTree {
    viewer: Viewer,
    universe_id: Uuid,
    nodes: HashMap<Uuid, PageNode>,
    visible: HashSet<Uuid>,
}

impl PageTree {
    pub fn new(
        viewer: &Viewer,
        universe_id: Uuid,
        universe_audience: &Audience,
        nodes: Vec<PageNode>,
    ) -> Self {
        let visible = nodes
            .iter()
            .filter(|node| page_visible(viewer, universe_audience, &node.audience, node.deleted))
            .map(|node| node.id)
            .collect();
        let nodes = nodes.into_iter().map(|node| (node.id, node)).collect();
        Self {
            viewer: *viewer,
            universe_id,
            nodes,
            visible,
        }
    }

    /// Whether this tree was built for `viewer` and the universe `universe_id`.
    pub fn is_for(&self, viewer: &Viewer, universe_id: Uuid) -> bool {
        self.viewer == *viewer && self.universe_id == universe_id
    }

    pub fn is_visible(&self, id: Uuid) -> bool {
        self.visible.contains(&id)
    }

    /// A visible page's facts.
    pub fn get(&self, id: Uuid) -> Option<&PageNode> {
        self.visible.contains(&id).then(|| self.nodes.get(&id)).flatten()
    }

    /// The nearest visible ancestor of a page, skipping hidden ones.
    pub fn visible_parent(&self, id: Uuid) -> Option<Uuid> {
        let mut seen = HashSet::from([id]);
        let mut current = self.nodes.get(&id)?.parent_id;
        while let Some(parent) = current {
            // Cycles can't be stored (the write path forbids them), but never loop on bad data.
            if !seen.insert(parent) {
                return None;
            }
            if self.visible.contains(&parent) {
                return Some(parent);
            }
            current = self.nodes.get(&parent).and_then(|node| node.parent_id);
        }
        None
    }

    /// Visible ancestors, root first (breadcrumbs).
    pub fn ancestors(&self, id: Uuid) -> Vec<&PageNode> {
        let mut chain = Vec::new();
        let mut current = self.visible_parent(id);
        while let Some(parent) = current {
            if chain.iter().any(|node: &&PageNode| node.id == parent) {
                break;
            }
            let Some(node) = self.nodes.get(&parent) else {
                break;
            };
            chain.push(node);
            current = self.visible_parent(parent);
        }
        chain.reverse();
        chain
    }

    /// Visible pages whose nearest visible ancestor is `id`, by title.
    pub fn children(&self, id: Uuid) -> Vec<&PageNode> {
        let mut children: Vec<&PageNode> = self
            .visible
            .iter()
            .filter(|child| self.visible_parent(**child) == Some(id))
            .filter_map(|child| self.nodes.get(child))
            .collect();
        sort_by_title(&mut children);
        children
    }

    /// Every visible page with its nearest visible ancestor, by title.
    pub fn visible_nodes(&self) -> Vec<(&PageNode, Option<Uuid>)> {
        let mut nodes: Vec<&PageNode> = self.visible.iter().filter_map(|id| self.nodes.get(id)).collect();
        sort_by_title(&mut nodes);
        nodes
            .into_iter()
            .map(|node| (node, self.visible_parent(node.id)))
            .collect()
    }

    /// Visible pages below `id` at any depth, as this viewer's tree places them (a visible page
    /// under hidden ones counts as below their nearest visible ancestor).
    pub fn descendants(&self, id: Uuid) -> Vec<Uuid> {
        let mut children: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        for &node in &self.visible {
            if let Some(parent) = self.visible_parent(node) {
                children.entry(parent).or_default().push(node);
            }
        }
        let mut out = Vec::new();
        let mut queue = vec![id];
        let mut seen = HashSet::from([id]);
        while let Some(current) = queue.pop() {
            for &child in children.get(&current).map(Vec::as_slice).unwrap_or_default() {
                if seen.insert(child) {
                    out.push(child);
                    queue.push(child);
                }
            }
        }
        out.sort();
        out
    }

    /// Whether making `parent` the parent of `page` would create a cycle (checked on the stored
    /// tree, hidden pages included).
    pub fn would_cycle(&self, page: Uuid, parent: Uuid) -> bool {
        let mut seen = HashSet::new();
        let mut current = Some(parent);
        while let Some(id) = current {
            if id == page || !seen.insert(id) {
                return true;
            }
            current = self.nodes.get(&id).and_then(|node| node.parent_id);
        }
        false
    }
}

fn sort_by_title(nodes: &mut [&PageNode]) {
    nodes.sort_by(|a, b| {
        a.title
            .to_lowercase()
            .cmp(&b.title.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
}
