//! The leak canary for the assistant chat (ADR-149): a scripted model that makes every read-tool
//! call of the MCP sweep, as whoever is chatting, and echoes what the tools returned, so the
//! model's input, the stream and the transcript all hold everything the model saw.

#![allow(dead_code, clippy::unwrap_used)]

use std::collections::BTreeSet;

use loreforge_domain::accounts::Role;
use loreforge_domain::agents::{AgentScope, AgentScopes, AgentToolSet};
use loreforge_server::agent::{self, AgentActor};
use loreforge_server::chat::fake::{Beat, ScriptedModel};
use loreforge_server::chat::provider::{ModelMessage, ModelRequest};
use serde_json::{Value, json};
use uuid::Uuid;

use super::canary_mcp::McpRequest;

/// Tool calls per turn: the model makes this many in one round, then answers.
pub const BATCH: usize = 10;

/// The actor the chat runs tools as for a viewer of `role`.
pub fn chat_actor(role: Role) -> AgentActor {
    AgentActor {
        token_id: Uuid::nil(),
        user_id: Uuid::nil(),
        role,
        tool_set: AgentToolSet::Full,
        scopes: AgentScopes::read_only(),
    }
}

/// The names of the tools the chat offers a viewer of `role`.
pub fn chat_tool_names(role: Role) -> BTreeSet<String> {
    // As the turn loop offers them: read tools only, and none that is DM-only (a DM gets the same
    // list as a player in the first version of the chat).
    agent::tools_for(&chat_actor(role))
        .filter(|tool| tool.scope == AgentScope::Read && !tool.dm_only)
        .map(|tool| tool.name.to_owned())
        .collect()
}

/// The read tools of the registry: everything that reads and is not DM-only.
pub fn registry_read_tools() -> BTreeSet<String> {
    agent::tool_defs()
        .iter()
        .filter(|tool| tool.scope == AgentScope::Read && !tool.dm_only)
        .map(|tool| tool.name.to_owned())
        .collect()
}

/// What a request sends the model that the server produced: the system prompt, the person's and
/// the assistant's earlier text, the tool results and the offered tools. The arguments of the
/// model's own tool calls are left out: they are the scripted model's output (the sweep's ids,
/// hidden ones included), not something sent to it.
pub fn model_input(request: &ModelRequest) -> String {
    let mut text = request.system.clone();
    for message in &request.messages {
        match message {
            ModelMessage::User(content) | ModelMessage::Tool { content, .. } => text.push_str(content),
            ModelMessage::Assistant { text: said, .. } => text.push_str(said),
        }
        text.push('\n');
    }
    for tool in &request.tools {
        text.push_str(&format!("{}{}{}\n", tool.name, tool.description, tool.parameters));
    }
    text.to_lowercase()
}

/// The tool calls of the sweep the chat can make (name and arguments): the same arguments for
/// every actor. Every few calls also try to steer into another view with `viewAs`.
pub fn chat_calls(requests: &[McpRequest], steer_into: Uuid) -> Vec<(String, Value)> {
    let names = chat_tool_names(Role::Dm);
    let mut calls = Vec::new();
    for (index, request) in requests.iter().enumerate() {
        let Some(tool) = &request.tool else { continue };
        if !names.contains(tool) {
            continue;
        }
        let Some(arguments) = request.arguments() else {
            continue;
        };
        calls.push((tool.clone(), Value::Object(arguments.clone())));
        if index % 25 == 0 {
            let mut steered = arguments.clone();
            steered.insert("viewAs".to_owned(), json!(steer_into.to_string()));
            calls.push((tool.clone(), Value::Object(steered)));
        }
    }
    calls
}

fn batch_number(request: &ModelRequest) -> usize {
    request
        .messages
        .iter()
        .rev()
        .find_map(|message| match message {
            ModelMessage::User(text) => text.strip_prefix("batch ")?.parse().ok(),
            _ => None,
        })
        .unwrap_or(usize::MAX)
}

/// The tool results of the current turn: everything after the person's last message.
pub fn results_this_turn(request: &ModelRequest) -> Vec<String> {
    let mut results: Vec<String> = request
        .messages
        .iter()
        .rev()
        .take_while(|message| !matches!(message, ModelMessage::User(_)))
        .filter_map(|message| match message {
            ModelMessage::Tool { content, .. } => Some(content.clone()),
            _ => None,
        })
        .collect();
    results.reverse();
    results
}

/// A model that, for the message `batch N`, makes the N-th batch of `calls` and then answers with
/// every result it was sent.
pub fn sweeping_model(calls: Vec<(String, Value)>) -> ScriptedModel {
    ScriptedModel::new(move |request, round| {
        if round == 0 {
            let start = batch_number(request).saturating_mul(BATCH);
            return calls
                .iter()
                .skip(start)
                .take(BATCH)
                .map(|(name, args)| Beat::call(name.clone(), args.clone()))
                .collect();
        }
        vec![Beat::text(results_this_turn(request).join("\n---\n"))]
    })
}

/// How many turns the sweep takes.
pub fn batches(calls: &[(String, Value)]) -> usize {
    calls.len().div_ceil(BATCH)
}
