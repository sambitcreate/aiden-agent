//! Chat store, image CAS, read markers, triage, summary revisions and in-read migrations.
//!
//! Tier 3 headless crate owned by `w1-storage` (docs/plans/rust-rune-port/storage.md 3.4). The
//! on-disk protocol matches the Electron build byte for byte where the plan requires it, so both
//! apps can share one profile.

#![forbid(unsafe_code)]

pub mod contracts;
pub mod images;
pub mod message_fields;
pub mod read_markers;
pub mod store;
pub mod summary_revision;
pub mod triage;

pub use images::{CHAT_IMAGES_DIRECTORY, ChatImageStore, ImageStoreError, image_sha256, is_image_sha256};
pub use read_markers::{ChatReadMarkerStore, UnreadProbe, chat_read_through_at, mark_chat_read_through};
pub use store::{
    AppendMeta, ChatStore, ChatStoreError, ChatStoreIo, ChatStoreOptions, DEFAULT_WORKSPACE_ID, FirstMessageChat,
    NewChat, RealChatIo, Subscription, is_safe_chat_id, is_valid_meta, meta_of,
};
pub use summary_revision::{chat_summary_revision, is_chat_summary_revision, new_chat_summary_revision};
pub use triage::{ChatTriageStore, TriageEntry, TriagePatch, TriageResult, TriageSnapshot};
