//! What happens around a Bot's model requests, with an execution service (`bot_execution`) and without
//! one: conversations are shortened, and requests that failed for a moment go again.

pub mod recovery;
pub(crate) mod retry;
pub(crate) mod shortening;
