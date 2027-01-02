//! The Discord recorder (ADR-165): a bot of the group's own that records a voice channel, one file
//! per person, straight to the disk of the computer it runs on.
//!
//! - [`Recorder`] is the bot. It signs in to Discord ([`gateway`], [`rest`]), answers `/record` and
//!   `/stop`, and keeps one recording at a time running.
//! - [`voice`] is the call: Discord's voice protocol with its transport and end-to-end encryption.
//! - [`timeline`] and [`ogg`] turn what was heard into Ogg Opus files that begin and end together.
//! - [`Store`] is the folder of the recordings. It works without the bot.
//!
//! Nothing that is recorded is sent anywhere, and nothing is decoded: the files hold the packets as
//! the speakers' own computers encoded them.

#![cfg_attr(test, allow(clippy::unwrap_used))]

mod bot;
pub mod crc32;
mod gateway;
mod net;
pub mod ogg;
pub mod opus;
mod recording;
mod rest;
mod store;
pub mod timeline;
pub mod voice;
mod words;
mod writer;

pub use bot::{
    Connection, FreeSpace, Limits, MayRecord, Options, Recorder, Server, Status, TurnedAway, check,
    invitation,
};
pub use gateway::Refusal;
pub use net::{API, Net};
pub use recording::{Live, LiveState};
pub use rest::{Application, RestError, Token};
pub use store::{Channel, Place, Reason, Recording, Store, Track};
pub use words::Refused;
pub use writer::Spoken;
