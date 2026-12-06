//! Read-only SQLite memory facts and memory policy.
//!
//! Tier 3 headless crate owned by `w1-storage` (docs/plans/rust-rune-port/storage.md). v0.1
//! reads the shared database for prompt context; it never writes it.

#![forbid(unsafe_code)]

pub mod policy;
pub mod store;

pub use policy::{MemoryPolicyReader, memory_enabled_for_chat, memory_globally_enabled, memory_workspace_enabled};
pub use store::{
    DEFAULT_BUSY_TIMEOUT_MS, MAIN_MEMORY_BUSY_TIMEOUT_MS, MEMORY_DATABASE_FILENAME, MemoryConnectionPragmas,
    MemoryError, MemoryFact, MemoryProvenance, MemoryReader, MemoryRecallResult, MemorySearchResult, fts_query,
    normalize_memory_text,
};
