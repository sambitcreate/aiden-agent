//! `aiden-remote-state.ts` and `aiden-remote-startup-restore.ts`.

pub mod document;
pub mod registry;
pub mod storage;

pub use document::*;
pub use registry::*;
pub use storage::{DataStoreStateStorage, STATE_FILE, STATE_MAX_BYTES, should_restore_at_startup};
