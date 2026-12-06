//! Chat store, image CAS, read markers, triage, summary revisions and in-read migrations.
//!
//! Tier 3 headless crate owned by `w1-storage` (docs/plans/rust-rune-port/storage.md 3.4). The
//! on-disk protocol matches the Electron build byte for byte where the plan requires it, so both
//! apps can share one profile.

#![forbid(unsafe_code)]

pub mod chat_artifacts;
pub mod chat_image_actions;
pub mod contracts;
pub mod display_image_store;
pub mod empty_chat_migration;
pub mod images;
pub mod message_fields;
pub mod read_markers;
pub mod renderer;
pub mod staged_recovery;
pub mod store;
pub mod summary_revision;
pub mod sweeper;
pub mod triage;

pub use images::{CHAT_IMAGES_DIRECTORY, ChatImageStore, ImageStoreError, image_sha256, is_image_sha256};
pub use read_markers::{ChatReadMarkerStore, UnreadProbe, chat_read_through_at, mark_chat_read_through};
pub use renderer::{
    AttachmentRequest, AttachmentResponse, CHAT_ATTACHMENT_SCHEME, chat_for_renderer, chat_for_renderer_with,
    chat_image_url, handle_chat_attachment_request, parse_chat_image_url, project_aiden_chat_export,
};
pub use store::{
    AppendMeta, ChatStore, ChatStoreError, ChatStoreIo, ChatStoreOptions, DEFAULT_WORKSPACE_ID, FirstMessageChat,
    NewChat, RealChatIo, Subscription, is_safe_chat_id, is_valid_meta, meta_of,
};
pub use summary_revision::{chat_summary_revision, is_chat_summary_revision, new_chat_summary_revision};
pub use sweeper::{IMAGE_SWEEP_GRACE_MS, IMAGE_SWEEP_MARKER, IMAGE_SWEEP_MAX_RETRY_MS, ImageSweeper, SweepOutcome};
pub use triage::{
    AttentionListener, AttentionRun, AttentionRunSource, ChatTriageRequest, ChatTriageStore, ChatTriageStoreOptions,
    SNOOZE_PRESET_LABELS, SnoozeOption, SystemTriageTimer, TriageEntry, TriagePatch, TriageResult, TriageSnapshot,
    TriageTimer, inverse_triage_patch, is_chat_triage_patch, local_epoch_ms, parse_chat_triage_request,
    set_chat_triage_from_renderer, snooze_options, wake_triage_on_attention,
};
