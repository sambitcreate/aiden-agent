//! Headless composer state for the Aiden desktop app: drafts, history, placeholder, send gate and
//! busy send mode (queue or steer), type-to-focus, attachments, keys, the message queue, the
//! Agent Slider model, thinking level, context pressure, questions, and todos.
//!
//! Plain data, state machines, and [`effects::ComposerEffect`]s; the view layer and its host
//! traits live elsewhere.

#![forbid(unsafe_code)]

pub mod agent_slider;
pub mod agent_slider_editor;
pub mod ask_user_question;
pub mod attach;
pub mod compaction_command;
pub mod context_chips;
pub mod context_pressure;
pub mod context_pressure_feed;
pub mod draft_store;
pub mod effects;
pub mod expired_cache_return;
pub mod history;
pub mod keys;
pub mod mentions;
pub mod placeholder;
pub mod queue;
pub mod review_comments;
pub mod submission;
pub mod text;
pub mod text_quotes;
pub mod thinking;
pub mod todo;
pub mod type_focus;
