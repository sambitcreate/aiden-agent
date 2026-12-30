//! Parity tests for `aiden-composer-core`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]

mod agent_slider;
mod agent_slider_editor;
mod approval_shortcuts;
mod ask_user_question;
mod chat_message_queue;
mod compaction_command_admission;
mod composer_attach;
mod composer_attachment_operation;
mod composer_context_chips;
mod composer_draft_store;
mod composer_history;
mod composer_mentions;
mod composer_placeholder;
mod composer_submission;
mod composer_type_focus;
mod context_pressure;
mod context_pressure_feed;
mod copy_parity;
mod dismiss_key;
mod expired_cache_return;
mod review_comments;
mod text_quotes;
mod todo;
mod turn_thinking_level;
