//! The module manager (ADR-152): a small service that installs and removes Loreforge's optional
//! modules, such as Sourcebooks, with one click in Admin → Modules. It is the only container with
//! the Docker socket. It runs only the commands in [`docker::Op`], for the modules and shared
//! components compiled into [`manifest::MANIFEST`], inside Loreforge's own compose project, so an
//! install made by hand with `docker compose --profile rag` is adopted as it is.
//!
//! Other modules come with a release (ADR-163): Loreforge hands over the signed release file, the
//! manager checks the signature itself and keeps it ([`store`]), and runs the modules its list
//! names ([`listed`]) by fixed rules no release can loosen ([`rules`]).

pub mod api;
pub mod auth;
pub mod client;
pub mod docker;
pub mod listed;
pub mod manager;
pub mod manifest;
pub mod parse;
pub mod rules;
pub mod store;

#[cfg(test)]
mod listed_tests;
#[cfg(test)]
#[path = "../tests/support/signer.rs"]
mod signer;
#[cfg(test)]
mod tests;
