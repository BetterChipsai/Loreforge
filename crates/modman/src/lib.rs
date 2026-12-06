//! The module manager (ADR-152): a small service that installs and removes Loreforge's optional
//! modules, such as Sourcebooks, with one click in Admin → Modules. It is the only container with
//! the Docker socket. It runs only the commands in [`docker::Op`], for the modules and shared
//! components compiled into [`manifest::MANIFEST`], inside Loreforge's own compose project, so an
//! install made by hand with `docker compose --profile rag` is adopted as it is.

pub mod api;
pub mod auth;
pub mod client;
pub mod docker;
pub mod manager;
pub mod manifest;
pub mod parse;

#[cfg(test)]
mod tests;
