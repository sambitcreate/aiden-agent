//! Wire types shared by storage, agent, transcript and Remote (master plan 4.3, D21).
//!
//! Each type mirrors its TypeScript interface field for field, with camelCase names. Optional
//! fields are skipped when absent, free text is [`JsString`] so lone surrogates survive a round
//! trip, and every keyed type keeps the keys this build does not model in `extra`, so a chat
//! written by a newer Aiden is not stripped when this build rewrites it. Validation (the TS
//! `parse*` functions) lives with the owning crate; these types only carry the shape.

#![forbid(unsafe_code)]

pub mod chat;
pub mod chat_message_contract;
pub mod timeline;

pub use aiden_json::{JsString, Value};
pub use chat::{Attachment, AttachmentKind, ChatMessage, ChatMeta, ChatRole, HookBlockedPromptV1};
pub use timeline::{
    AgentStep, AgentStepStatus, AgentThinkingStep, AgentToolStep, GENERATION_CANCELLATION_ORIGINS,
    GENERATION_TIMELINE_VERSION, GenerationCancellationOrigin, GenerationClaimCheck, GenerationTimeline,
    GenerationTimelineStatus, LineChanges, MAX_GENERATION_TIMELINE_STEPS,
};

/// Keys a type does not model, kept in their original order.
pub type Extra = indexmap::IndexMap<String, Value>;
