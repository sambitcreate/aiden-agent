//! Alerts on a paired phone while its app is closed (contract revision 76, `docs/push.md`).
//!
//! A phone that turned alerts on gets a preview sealed for it alone; the relay, Apple and Google
//! see only a kind, a group and sealed bytes. Off everywhere while [`client::PUSH_RELAY_ORIGIN`]
//! is empty.

pub mod client;
pub mod contract;
pub mod events;
pub mod host;
pub(crate) mod routes;
pub mod service;

pub use client::{PushOutcome, PushSender, RelaySender};
pub use contract::RelaySendRequest;
pub use events::PushEvent;
pub use routes::PushRoutes;
pub use service::{PushChats, PushRegistry, PushService, PushServiceDeps};
