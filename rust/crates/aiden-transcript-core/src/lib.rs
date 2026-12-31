//! Transcript rows, steps and activity copy, reveal parser and gate, follow reducer, fold,
//! reasoning, work details, claim check, rich links, the live reply fold and the stored
//! attachments model.
//!
//! Tier 3 headless crate (docs/plans/rust-rune-port/transcript.md, section 3.3). Plain data,
//! explicit state machines and effect enums only: the Rune view crate executes
//! [`effects::TranscriptEffect`]s through its `TranscriptActions` host trait (master plan 6.1).
//! Time is always a parameter; nothing here reads a clock.

#![forbid(unsafe_code)]

pub mod activity;
pub mod activity_files;
pub mod chat_copy_view;
pub mod chat_find;
pub mod claim_check;
pub mod effects;
pub mod fold;
pub mod follow;
pub mod html_artifact_transcript;
pub mod js;
pub mod live_reply;
pub mod model_call_retry;
pub mod presentation;
pub mod reasoning;
pub mod reveal;
pub mod rich_link;
pub mod steps;
pub mod stored_attachments;
pub mod strings;
pub mod subagent_context_usage;
pub mod subagent_group_visibility;
pub mod subagent_helper_chat;
pub mod subagent_stop_pending;
pub mod subagent_transcript;
pub mod subagent_transcript_reader;
pub mod subagent_tree;
pub mod subagent_view;
pub mod subagent_view_state;
pub mod timeline;
pub mod turn_deck;
pub mod turn_outcomes;
pub mod ui_visual_transcript;
pub mod work_details;

// Compile-time 64-bit size ceilings for hot transcript row, reveal, and stream types so silent
// growth fails the build. Tighten downward when packing; never bump without a size budget check.
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<presentation::PresentationRow>() <= 384);
    assert!(std::mem::size_of::<presentation::RowKind>() <= 1);
    assert!(std::mem::size_of::<reveal::RevealUnit>() <= 152);
    assert!(std::mem::size_of::<reveal::RevealBlock>() <= 56);
    assert!(std::mem::size_of::<reveal::RevealFence>() <= 48);
    assert!(std::mem::size_of::<steps::ActivityLine>() <= 56);
    assert!(std::mem::size_of::<follow::FollowState>() <= 48);
    assert!(std::mem::size_of::<live_reply::LiveReplyStream>() <= 464);
};
