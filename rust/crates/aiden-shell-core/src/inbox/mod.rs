//! Inbox placement, ordering, freeze, row metadata, and triage state machines.

pub mod controller;
pub mod organize;
pub mod state;
pub mod triage;
pub mod view;

pub use controller::*;
pub use organize::*;
pub use state::*;
pub use triage::*;
pub use view::*;
