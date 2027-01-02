//! Loreforge server: HTTP API, persistence, background jobs and the CLI.

pub mod agent;
pub mod app;
pub mod assets;
pub mod auth;
pub mod backup;
pub mod chat;
pub mod cli;
pub mod clock;
pub mod commands;
pub mod config;
pub mod db;
pub mod export;
pub mod http;
pub mod jobs;
pub mod maps;
pub mod mcp;
pub mod module_manager;
pub mod net;
pub mod openapi;
pub mod plot_holes;
#[cfg(feature = "rag")]
pub mod rag;
pub mod recorder;
pub mod repo;
pub mod routes;
#[cfg(feature = "dev-tools")]
pub mod seed;
pub mod serve_lock;
pub mod services;
pub mod setup;
pub mod speech;
pub mod suggestions;
pub mod telemetry;
pub mod update;
pub mod version;

mod spa;
