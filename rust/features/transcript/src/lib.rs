//! Transcript feature (docs/plans/rust-rune-port/transcript.md): the message list, its rows,
//! bubbles, reasoning, activity, callouts, actions and follow wiring, behind the
//! [`TranscriptHost`] traits. The approval card and the composer are slots the app injects;
//! nothing here depends on another feature crate.
//!
//! The app calls [`view`] in its view and [`sync`] after every snapshot change and at the time
//! `sync` returns (reveal releases, reasoning folds, Copied expiring, the jump button's delay).

#![forbid(unsafe_code)]

pub mod activity_feed;
pub mod artifacts_panel;
pub mod attachments;
pub mod bubble;
pub mod callouts;
pub mod chat_find_bar;
pub mod command_output_panel;
pub mod fakes;
pub mod find_scan;
pub mod follow;
pub mod fork_summary;
pub mod grabbed_chip;
pub mod host;
pub mod hover_surfaces;
pub mod html_frame;
pub mod image_generation;
pub mod jump_button;
pub mod link_open;
pub mod list;
pub mod mcp_app;
pub mod mermaid;
// NOTE S-final2: `AgentNoticeCard`.
pub mod notice_card;
pub mod quote_cards;
pub mod reasoning;
pub mod recap;
pub mod reveal;
pub mod rich_links;
pub mod selection_quote;
pub mod shimmer;
mod stamp_cache;
pub mod sticky;
pub mod strings;
pub mod subagent_chips;
pub mod subagent_status_groups;
pub mod turn_checkpoint;
pub mod turn_deck;
pub mod ui;
mod visual_chart;
mod visual_markdown;
pub mod visuals;
pub mod web_extract_recap;

pub use host::{
    AttachmentImage, ChromeInsets, DesignCanvasViewSize, DesignModeControls, DesignModeSource, FailureActions,
    InterruptedReply, PlaceDesignArtifactError, PlaceDesignArtifactResult, TranscriptActions, TranscriptClock,
    TranscriptHost, TranscriptSnapshot, TranscriptSource,
};
pub use list::{TranscriptChrome, sync, sync_with_tx};
pub use mcp_app::{frame as mcp_app_frame, host as mcp_app_host, view as mcp_app_view};
pub use ui::TranscriptUi;

/// The transcript view.
pub fn view<H: TranscriptHost + 'static>(host: &H, cx: &rune::Cx<H>) -> rune::El {
    list::view(host, cx)
}

/// The transcript with the chat's toolbar and footer (composer dock) floating over its
/// scrollport, as `ScrollArea` lays them out: the conversation runs under both, and the
/// scrollport reserves their measured heights.
pub fn view_with_chrome<H: TranscriptHost + 'static>(host: &H, cx: &rune::Cx<H>, chrome: TranscriptChrome) -> rune::El {
    list::view_with_chrome(host, cx, chrome)
}
