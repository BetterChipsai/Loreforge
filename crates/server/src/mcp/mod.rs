//! The MCP side of the agent tools (ADR-144): a thin rmcp `ServerHandler` over [`crate::agent`].
//!
//! The HTTP glue (`crate::http::mcp`) authenticates the bearer token and puts an [`AgentActor`]
//! in the request extensions; rmcp hands the request's `http::request::Parts` to every handler
//! call, which is where the actor is read from. Nothing else about the caller is trusted.

use std::sync::Arc;

use axum::http::request::Parts;
use loreforge_domain::brand::brand;
use rmcp::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ContentBlock, ErrorData, Implementation, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::{RequestContext, RoleServer};

use crate::agent::{self, AgentActor, ToolDef, ToolError};
use crate::app::AppState;

/// What the model is told about the server.
const INSTRUCTIONS: &str = "\
This server lets you read a tabletop campaign wiki. It is read-only: you cannot change anything. \
You act as the account the access token belongs to (check with whoami) and can read exactly what that \
person can read, no more.

Pages come back as Lore Markdown. A link to another page looks like [[Label|page:<id>]]: pass that \
id to get_page to follow it. A link with only a label and no id points to a page you cannot see. \
Blocks starting with :::secret are DM-only notes and appear only for DMs.

Start with search or list_universes, then read pages with get_page. \"Not found\" means the page does \
not exist or you are not allowed to see it; there is no way to tell which.";

/// The handler for one request: rmcp builds it per request in stateless mode.
#[derive(Debug, Clone)]
pub struct LoreforgeMcp {
    state: AppState,
}

impl LoreforgeMcp {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

fn actor(context: &RequestContext<RoleServer>) -> Result<AgentActor, ErrorData> {
    context
        .extensions
        .get::<Parts>()
        .and_then(|parts| parts.extensions.get::<AgentActor>())
        .cloned()
        .ok_or_else(|| ErrorData::internal_error("The request is not authenticated.", None))
}

fn tool(def: &ToolDef, actor: &AgentActor) -> Tool {
    let schema = match def.input_schema(actor.role) {
        serde_json::Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    let hints = def.annotations;
    Tool::new(def.name, def.description, Arc::new(schema))
        .with_title(def.title)
        .with_annotations(
            ToolAnnotations::new()
                .read_only(hints.read_only)
                .destructive(hints.destructive)
                .idempotent(hints.idempotent)
                .open_world(hints.open_world),
        )
}

impl ServerHandler for LoreforgeMcp {
    fn get_info(&self) -> ServerConfig {
        let product = brand().product_name.clone();
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(product, env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let actor = actor(&context)?;
        Ok(ListToolsResult::with_all_items(
            agent::tools_for(&actor).map(|def| tool(def, &actor)).collect(),
        ))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, ErrorData> {
        let actor = actor(&context)?;
        let result = match agent::call_tool(&self.state, &actor, &request.name, request.arguments).await {
            Ok(output) => {
                let mut result = CallToolResult::success(vec![ContentBlock::text(output.text())]);
                result.structured_content = output.structured().cloned();
                result
            }
            Err(ToolError::Internal) => {
                return Err(ErrorData::internal_error(ToolError::Internal.to_string(), None));
            }
            Err(ToolError::UnknownTool) => {
                return Err(ErrorData::invalid_params(
                    ToolError::UnknownTool.to_string(),
                    None,
                ));
            }
            // What the model can act on: a fixed text, never an echo of anything it asked for.
            Err(err @ (ToolError::NotFound | ToolError::InvalidArgs(_))) => {
                CallToolResult::error(vec![ContentBlock::text(err.to_string())])
            }
        };
        Ok(result.into())
    }
}
