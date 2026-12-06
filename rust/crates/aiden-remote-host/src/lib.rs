//! Aiden Remote host library: device state and pairing, idempotent operations, run streams and
//! their journal, and the phone projections of chats, workspaces, models and usage. Headless; the
//! HTTP surface lives in `aiden-remote-server`, which talks to the app through the port traits.

#![forbid(unsafe_code)]

pub mod attachments;
pub mod chats;
pub mod error;
pub mod lan_hostname;
pub mod lan_ports;
pub mod operations;
pub mod pairing;
pub mod ports;
pub mod recaps;
pub mod revocation;
pub mod state;
pub mod streams;
pub mod util;

pub use error::{HostError, HostResult, ServiceError};
