//! Parity tests for `aiden-transcript-core`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]

mod support;

mod agent_activity;
mod agent_steps;
mod chat_copy_view;
mod claim_check;
mod generation_stream;
mod html_artifact_transcript;
mod reasoning_disclosure;
mod rich_link;
mod scroll_follow;
mod stored_attachments;
mod streaming_reveal;
mod subagent_context_usage_store;
mod subagent_group_visibility;
mod subagent_helper_chat_state;
mod subagent_helper_chat_store;
mod subagent_transcript;
mod subagent_transcript_reader;
mod subagent_tree;
mod subagent_view_state;
mod ui_visual_transcript;
mod user_message_fold;
mod work_details;
