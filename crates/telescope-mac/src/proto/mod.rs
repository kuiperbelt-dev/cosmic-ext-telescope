//! The control connection of the Mac's fast mode (RFB 3.889, "High Performance").

pub mod auth;
mod bplist;
pub mod clipboard;
pub mod handshake;
pub mod messages;
pub mod offers;
pub mod record;
pub mod wire;
