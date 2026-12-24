//! Chat store, image CAS, read markers, triage, summary revisions and in-read migrations.
//!
//! Tier 3 headless crate owned by `w1-storage` (docs/plans/rust-rune-port/storage.md 3.4). The
//! on-disk protocol matches the Electron build byte for byte where the plan requires it, so both
//! apps can share one profile.

#![forbid(unsafe_code)]

pub mod app_controls;
pub mod append_commit;
pub mod application;
mod artifact_index;
pub mod chat_artifacts;
pub mod chat_cache;
pub mod chat_image_actions;
pub mod chat_metadata_update;
pub mod contracts;
pub mod deletion;
pub mod display_image_store;
pub mod empty_chat_migration;
pub mod export;
pub mod fork;
pub mod generative_ui_store;
pub mod image_dimensions;
pub mod image_placements;
pub mod images;
pub mod message_fields;
pub mod read_markers;
pub mod recent_cache;
pub mod renderer;
pub mod search;
pub mod settlement;
pub mod staged_recovery;
pub mod startup;
pub mod store;
pub mod summary_revision;
pub mod sweeper;
pub mod title;
pub mod triage;

pub use chat_metadata_update::{apply_chat_meta_list_update, apply_chat_metadata_update};
pub use image_placements::{
    MAX_IMAGE_PLACEMENTS, PresentedImage, parse_chat_image_placements, present_image_placements,
    with_inferred_image_placements,
};
pub use images::{CHAT_IMAGES_DIRECTORY, ChatImageStore, ImageStoreError, image_sha256, is_image_sha256};
pub use read_markers::{
    ChatReadMarkerStore, UnreadProbe, chat_read_through_at, latest_readable_message_id, latest_readable_message_id_by,
    mark_chat_read_through,
};
pub use renderer::{
    AttachmentRequest, AttachmentResponse, CHAT_ATTACHMENT_SCHEME, chat_for_renderer, chat_for_renderer_with,
    chat_image_url, chat_meta_for_renderer, chat_turn_settlement_for_renderer, handle_chat_attachment_request,
    message_for_renderer, message_for_renderer_with, parse_chat_image_url, project_aiden_chat_export,
    project_visible_chat_message,
};
pub use search::{
    ChatSearchKey, ChatSearchRow, ChatSearchWorkspace, EXACT_ID_SCORE, MIN_ID_PREFIX_LENGTH, NO_WORKSPACE_GROUP_LABEL,
    PREFIX_ID_SCORE, RankedChatSearchHit, chat_id_score, format_copyable_chat_deep_link, is_openable_regular_chat,
    persisted_chat_workspace_id, rank_chat_search_results, workspace_search_names,
};
pub use settlement::{
    ChatSettlementMergeResult, ChatSettlementRejectionReason, ChatTurnSettlement, PendingSettlementResyncTarget,
    apply_chat_turn_settlement, chat_includes_settlement_target,
};
pub use store::{
    AppendMeta, ChatStore, ChatStoreError, ChatStoreIo, ChatStoreOptions, CopyForkSummary, CopyVisibleHistory,
    DEFAULT_WORKSPACE_ID, FileStamp, FirstMessageChat, ForkSummaryUpdate, MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS,
    MAX_VISIBLE_COPY_MESSAGES, NewChat, RealChatIo, Subscription, TakeBackOptions, is_safe_chat_id, is_valid_meta,
    meta_of,
};
pub use summary_revision::{chat_summary_revision, is_chat_summary_revision, new_chat_summary_revision};
pub use sweeper::{IMAGE_SWEEP_GRACE_MS, IMAGE_SWEEP_MARKER, IMAGE_SWEEP_MAX_RETRY_MS, ImageSweeper, SweepOutcome};
pub use triage::{
    AttentionListener, AttentionRun, AttentionRunSource, ChatTriageRequest, ChatTriageStore, ChatTriageStoreOptions,
    SNOOZE_PRESET_LABELS, SnoozeOption, SystemTriageTimer, TriageEntry, TriagePatch, TriageResult, TriageSnapshot,
    TriageTimer, inverse_triage_patch, is_chat_triage_patch, local_epoch_ms, parse_chat_triage_request,
    set_chat_triage_from_renderer, snooze_options, wake_triage_on_attention,
};
