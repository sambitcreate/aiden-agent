//! Component stories for primitive goldens (the Rust twin of `renderer/component-sink`).
//!
//! Each story mirrors one `SinkCase` of `renderer/component-sink/component-sink.tsx` (same
//! title, same controls, same accessible names) so the golden harness can compare it against
//! the React reference shots in `rust/parity/reference/design/<story>/<variant>/`. Stories
//! marked [`Story::rune_only`] show an open overlay the React sink only reaches by clicking;
//! they are checked against their Rust snapshots.

#![forbid(unsafe_code)]

pub mod page;
pub mod snap;
pub mod stories;
pub mod variant;

pub use stories::{STORIES, SinkState, Story, story, view};
pub use variant::{Theme, Variant};
