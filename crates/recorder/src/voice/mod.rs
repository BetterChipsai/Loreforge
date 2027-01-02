//! The call: signing in to Discord's voice server, receiving the packets and decrypting them.

pub(crate) mod connection;
pub mod dave;
pub mod receive;
pub mod rtp;
