//! `GenerationService`: admission, owners, prompt assembly, context, run input, owed turns, and the
//! `tool-approval-rules.json` file adapter.
//!
//! Tier 3 headless crate. Commands are [`AgentCommand`](aiden_generation_core::contracts::AgentCommand)s
//! and events are [`GenerationEvent`](aiden_generation_core::contracts::GenerationEvent)s; no
//! async-runtime types cross the API.
//!
//! Wave 2 entry points (all additive):
//!
//! - [`admission::ChatTurnAdmission`]: one chat's append-to-generation lease, with
//!   [`ChatTurnLease::reserve_append_payload`], [`ChatTurnLease::reserve_skill_preparation`],
//!   [`ChatTurnLease::settle_async_work`] and [`ChatTurnAdmission::handoff`].
//! - [`admission::ChatRunInputAdmission`]: `steer` and `queue` receipts
//!   ([`ChatRunInputAdmission::admit`] returns [`ChatRunInputAdmissionResult`]), with capacity,
//!   cancellation, owner and unknown-outcome handling. Steer stops the run's subagents once
//!   accepted; queue waits for the run to end.
//! - [`ChatOwedTurns`]: `hold`/`register`/`release` and `settle` reporting for committed follow-ups
//!   a run ends without draining. `is_holding` keeps the chat busy while input is still saving.
//! - [`parse`]: the `chat:start`, `chat:create`, `chat:appendTurn` and first-message envelopes the
//!   desktop and the server's `POST /chats/{id}/turns` run before anything is persisted.
//! - [`usage::UsageRecorder`]: per-response usage port (`GenerationService::with_usage_recorder`)
//!   called once per provider response; desktop and `aiden serve` plug `aiden-limits`' `UsageStore`
//!   into it in wave 2.
//! - [`owner::RemoteGenerationOwner`]: paired-device generation ownership and prefix helpers.
//! - [`generation`]: generation start/cancel policy, request-local context fitting/pressure,
//!   emergency outcome copy, and initialization terminal persistence.

#![forbid(unsafe_code)]

pub mod admission;
pub mod answering_runs;
pub mod app_tools;
pub mod attachment_ingestion;
pub mod attachment_staging;
pub mod background_job_tool;
pub mod background_jobs;
pub mod chat_activity;
pub mod chat_settlement;
pub mod child_chats;
pub mod context_lifecycle;
pub mod first_message_commit;
pub mod follow_through;
pub mod fork_journal;
pub mod fork_summary;
pub mod foundation_models;
pub mod foundation_models_helper;
pub mod generation;
pub mod goal;
pub mod history;
pub mod host_runs;
pub mod interrupted_wait;
pub mod listening_ports;
pub mod mcp;
pub mod mcp_apps;
pub mod model_catalog;
pub mod notice_delivery;
pub mod owed_turn_approvals;
pub mod owed_turns;
pub mod owner;
pub mod parse;
pub mod pending_attention;
pub mod post_turn_settlement;
pub mod projection;
pub mod prompt;
pub mod renderer_mutations;
pub mod reply;
pub mod request_notes;
pub mod rules_file;
pub mod run_approval;
pub mod scheduled_checks;
pub mod service;
pub mod title;
pub mod tool_context;
pub mod turn_compaction;
pub mod turn_prompt_cache;
pub mod unattended_turn;
pub mod usage;

pub use admission::{
    ActiveGenerations, AppendUserMessageError, AppendUserMessageMeta, Authority, ChatInputSource,
    ChatRunInputAdmission, ChatRunInputAdmissionDeps, ChatRunInputAdmissionRequest, ChatRunInputAdmissionResult,
    ChatRunInputMode, ChatTurnAdmission, ChatTurnAdmissionOptions, ChatTurnEffect, ChatTurnError, ChatTurnEvent,
    ChatTurnLease, ChatTurnLifecycle, ChatTurnPool, ChatTurnPoolName, ChatTurnRejection, ChatTurnSkillCustody,
    ChatTurnSkillCustodyEvent, ChatTurnSlot, ChatTurnTransition, HandoffFailure, INITIAL_CHAT_TURN_LIFECYCLE,
    InMemoryActiveGenerations, LeaseTimerId, LeaseTimers, OwedChatInput, OwedInputHold, Preparation,
    PreparedSkillInvocation, QueueBlocked, QueueDispatchError, QueueReceipt, Registration, RunInputAdmissionError,
    RunInputGeneration, RunInputMessage, RunInputQueue, RunInputRejectionReason, RunInputRole, RunInputScreening,
    RunInputStore, SkillReservationRelease, ThreadLeaseTimers, can_prepare_chat_turn_skill, chat_turn_skill_bytes,
    holds_chat_turn_authority, is_chat_turn_ready_for_handoff, message_brings_outside_content, transition_chat_turn,
    transition_chat_turn_skill_custody,
};
pub use owed_turns::{
    ChatOwedTurns, OwedTurnContext, OwedTurnHold, OwedTurnHost, OwedTurnOptions, OwedTurnPlan, OwedTurnRun,
    OwedTurnStartRequest, RunSettlement, ScreenedPrompt, owed_turn_start_request,
};
pub use parse::{
    ChatCancelOrigin, ChatStartMode, DesignViewSize, DesignViewState, InlineVisualsMode, ParseError, ParsedAttachment,
    ParsedAttachmentKind, ParsedChatAppend, ParsedChatCreate, ParsedChatFirstMessage, ParsedChatStart,
    ParsedSkillInvocation, ThinkingLevel, append, attachment_representation_bytes, parse_attachments,
    parse_chat_append, parse_chat_cancel_origin, parse_chat_create, parse_chat_first_message, parse_chat_start,
    parse_design_view_state,
};
pub use post_turn_settlement::{
    DEFAULT_POST_TURN_BASE_DELAY_MS, DEFAULT_POST_TURN_DRAIN_TIMEOUT_MS, DEFAULT_POST_TURN_MAX_DELAY_MS,
    DEFAULT_POST_TURN_MAX_RETRIES, DEFAULT_POST_TURN_SHUTDOWN_TIMEOUT_MS, PostTurnExhaustedInfo, PostTurnRetryInfo,
    PostTurnSettlementQueue, PostTurnSettlementQueueOptions, PostTurnSettlementTaskOptions, PostTurnSleepFn,
    PostTurnTaskFn, post_turn_retry_delay_ms,
};
pub use projection::{Deployment, reconcile_terminal_assistant_projection, should_expose_reasoning};
pub use rules_file::{open_rule_book, open_rules_store};
pub use service::{
    ApprovalAsk, ApprovalNeed, ApprovalPolicy, CommandSender, GenerationService, GenerationSink, ModelCatalog,
    PromptSource, ServiceDeps, SessionFactory, ToolCatalog, TurnToolContext,
};
pub use usage::{
    NoopUsageRecorder, ResponseCostStatus, ResponseUsage, ResponseUsageStatus, ResponseUsageTokens, UsageRecorder,
};
