//! The link graph for agents (`explore_links`, `find_connection`): a level-by-level breadth-first
//! search that loads, for each node, the very projected view the REST API returns for the same
//! viewer ([`page_view`], [`map_view`]) and feeds it to the domain's [`GraphBuilder`].
//!
//! Nothing here reads storage records or decides visibility: a node enters the graph only as a
//! link inside a view the viewer already sees (INV-1, INV-2, INV-4), and a root that is not visible
//! is a 404 exactly like a missing one. The caps below are the only things that set `truncated`.

use loreforge_domain::graph::{ConnectionView, EdgeFilter, GraphBuilder, GraphView, NodeType};
use loreforge_domain::viewer::Viewer;
use loreforge_domain::visibility::Projected;
use sqlx::SqliteConnection;
use uuid::Uuid;

use crate::http::ApiError;
use crate::maps::MapJobs;
use crate::services::content::page_view;
use crate::services::maps::map_view;

/// Views loaded at most (the root included) by `explore_links`.
pub const EXPLORE_MAX_EXPANSIONS: usize = 80;
/// Views loaded at most by `find_connection`.
pub const CONNECTION_MAX_EXPANSIONS: usize = 150;

/// Loads one node's projected view into the builder. A node that has gone (or can't be read) is
/// skipped: `Ok(false)`.
async fn expand(
    conn: &mut SqliteConnection,
    jobs: &MapJobs,
    viewer: &Viewer,
    builder: &mut GraphBuilder,
    id: Uuid,
    node_type: NodeType,
    depth: u8,
) -> Result<bool, ApiError> {
    let loaded = match node_type {
        NodeType::Page => page_view(conn, viewer, id)
            .await
            .map(|view| builder.add_page(&view, depth)),
        NodeType::Map => map_view(conn, jobs, viewer, id)
            .await
            .map(|view| builder.add_map(&view, depth)),
    };
    match loaded {
        Ok(()) => Ok(true),
        // Gone, or stored content that no longer reads back: left out of the graph and never
        // offered again, so it neither fails the walk nor uses up the budget twice (see
        // `unreadable` in services/content.rs).
        Err(err) if matches!(err.code(), "not_found" | "internal") => {
            if err.code() == "internal" {
                tracing::error!(%id, ?err, "a linked node does not read back; the graph leaves it out");
            }
            builder.ignore(id);
            Ok(false)
        }
        Err(err) => Err(err),
    }
}

/// Expands the builder's frontier level by level: level `n` loads the nodes `n` links from the
/// start. Stops when `levels` are done, nothing is left, `stop` says so after a level, or the
/// expansion budget runs out (returns true then: the cap cut the search).
async fn walk(
    conn: &mut SqliteConnection,
    jobs: &MapJobs,
    viewer: &Viewer,
    builder: &mut GraphBuilder,
    levels: u8,
    budget: &mut usize,
    stop: impl Fn(&GraphBuilder) -> bool,
) -> Result<bool, ApiError> {
    for level in 1..=levels {
        if stop(builder) {
            return Ok(false);
        }
        let frontier = builder.next_frontier();
        if frontier.is_empty() {
            return Ok(false);
        }
        for (id, node_type) in frontier {
            if *budget == 0 {
                builder.note_truncated();
                return Ok(true);
            }
            *budget -= 1;
            expand(conn, jobs, viewer, builder, id, node_type, level).await?;
        }
    }
    Ok(false)
}

/// The pages and maps within `depth` links of a page, keeping the `limit` nearest nodes. 404 when
/// the page is hidden or missing.
pub async fn explore(
    conn: &mut SqliteConnection,
    jobs: &MapJobs,
    viewer: &Viewer,
    root: Uuid,
    depth: u8,
    filter: EdgeFilter,
    limit: usize,
) -> Result<Projected<GraphView>, ApiError> {
    let mut builder = GraphBuilder::new(viewer, root, filter);
    builder.add_page(&page_view(conn, viewer, root).await?, 0);
    let mut budget = EXPLORE_MAX_EXPANSIONS - 1;
    // Nodes `depth` links away are listed but not opened: levels 1..depth open the rest.
    walk(
        conn,
        jobs,
        viewer,
        &mut builder,
        depth.saturating_sub(1),
        &mut budget,
        |_| false,
    )
    .await?;
    Ok(builder.finish(limit))
}

/// The shortest paths between two pages, at most `max_depth` links long. 404 when `from` is
/// hidden or missing; a hidden or missing `to` just is not found.
pub async fn connection(
    conn: &mut SqliteConnection,
    jobs: &MapJobs,
    viewer: &Viewer,
    from: Uuid,
    to: Uuid,
    max_depth: u8,
    filter: EdgeFilter,
) -> Result<Projected<ConnectionView>, ApiError> {
    let mut builder = GraphBuilder::new(viewer, from, filter);
    builder.add_page(&page_view(conn, viewer, from).await?, 0);
    let mut budget = CONNECTION_MAX_EXPANSIONS - 1;
    // A path of `max_depth` links needs the nodes `max_depth - 1` links out opened.
    let cut = walk(
        conn,
        jobs,
        viewer,
        &mut builder,
        max_depth.saturating_sub(1),
        &mut budget,
        |builder| builder.has_node(to),
    )
    .await?;
    Ok(builder.connection(from, to, max_depth, cut))
}
