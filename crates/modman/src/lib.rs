//! The module manager (ADR-152, ADR-163): a small service that installs, updates and removes
//! Loreforge's optional modules, such as Sourcebooks, with one click in Admin → Modules. It is the
//! only container with the Docker socket, and it runs only the commands in [`rules::Op`].
//!
//! The modules come with a release: Loreforge hands over the signed release file, the manager
//! checks the signature itself and keeps it ([`store`]), and runs the modules its list names
//! ([`listed`]) by fixed rules no release can loosen ([`rules`]).

pub mod api;
pub mod auth;
pub mod client;
pub mod docker;
pub mod listed;
pub mod manager;
pub mod parse;
pub mod rules;
pub mod store;

#[cfg(test)]
mod listed_tests;
#[cfg(test)]
#[path = "../tests/support/signer.rs"]
mod signer;
