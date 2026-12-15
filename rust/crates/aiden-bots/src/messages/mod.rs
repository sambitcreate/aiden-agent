//! Bot message domain (`main/services/bot-messages/*`, the renderer contract, and the session and
//! approval ports the courier drives).

pub mod approvals;
pub mod candidate;
pub mod courier;
pub mod framing;
pub mod ledger;
pub mod lifecycle;
pub mod real_courier;
pub mod roster;
pub mod sessions;
pub mod shared;
pub mod tool;
