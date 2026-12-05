//! Transcript feature (docs/plans/rust-rune-port/transcript.md): the message list, its rows,
//! bubbles, reasoning, activity, callouts, actions and follow wiring, behind the
//! [`TranscriptHost`] traits. The approval card and the composer are slots the app injects;
//! nothing here depends on another feature crate.
//!
//! The app calls [`view`] in its view and [`sync`] after every snapshot change and at the time
//! `sync` returns (reveal releases, reasoning folds, Copied expiring, the jump button's delay).

#![forbid(unsafe_code)]

pub mod activity_feed;
pub mod attachments;
pub mod bubble;
pub mod callouts;
pub mod fakes;
pub mod follow;
pub mod host;
pub mod list;
pub mod reasoning;
pub mod recap;
pub mod reveal;
pub mod shimmer;
pub mod sticky;
pub mod strings;
pub mod ui;

pub use host::{
    AttachmentImage, FailureActions, InterruptedReply, TranscriptActions, TranscriptClock, TranscriptHost,
    TranscriptSnapshot, TranscriptSource,
};
pub use list::sync;
pub use ui::TranscriptUi;

/// The transcript view.
pub fn view<H: TranscriptHost + 'static>(host: &H, cx: &rune::Cx<H>) -> rune::El {
    list::view(host, cx)
}
