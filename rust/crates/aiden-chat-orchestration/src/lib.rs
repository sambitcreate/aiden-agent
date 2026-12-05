//! `GenerationService`: admission, owners, prompt assembly, context, run input, owed turns, and the
//! `tool-approval-rules.json` file adapter.
//!
//! Tier 3 headless crate. Commands are [`AgentCommand`](aiden_generation_core::contracts::AgentCommand)s
//! and events are [`GenerationEvent`](aiden_generation_core::contracts::GenerationEvent)s; no
//! async-runtime types cross the API.

#![forbid(unsafe_code)]

pub mod history;
pub mod projection;
pub mod reply;
pub mod rules_file;
pub mod service;

pub use projection::{Deployment, reconcile_terminal_assistant_projection, should_expose_reasoning};
pub use rules_file::{open_rule_book, open_rules_store};
pub use service::{
    ApprovalAsk, ApprovalNeed, ApprovalPolicy, CommandSender, GenerationService, GenerationSink, ModelCatalog,
    PromptSource, ServiceDeps, SessionFactory, ToolCatalog,
};
