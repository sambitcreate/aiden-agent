//! `aiden-remote-state.ts` and `aiden-remote-startup-restore.ts`.

mod auth_cache;
pub mod document;
pub mod newer;
pub mod push;
pub mod registry;
pub mod storage;

pub use document::*;
pub use push::{PushDevice, StoredPush};
pub use registry::*;
pub use storage::{DataStoreStateStorage, STATE_FILE, STATE_MAX_BYTES, should_restore_at_startup};
