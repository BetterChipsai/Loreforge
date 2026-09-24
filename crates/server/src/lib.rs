//! Loreforge server: HTTP API, persistence, background jobs and the CLI.

pub mod app;
pub mod cli;
pub mod commands;
pub mod config;
pub mod db;
pub mod http;
pub mod openapi;
pub mod routes;
pub mod telemetry;

mod spa;
