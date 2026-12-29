#![forbid(unsafe_code)]

//! Subagent core runtime for the Aiden Rust/Rune port.
//!
//! Covers contracts, wire types, text/identifier privacy, capability profiles, eligibility,
//! authority/approval/outbound-approval/network-budget/escalation v2, durable effects, management
//! requests, notifications, health metrics, control IPC, run stores (v1/v2 + migration),
//! transcripts, event projector, nesting, model selection/verification, custom agents, forked
//! context, child runtime, supervisor, and background lifecycle/coordinator/notices.

pub mod acceptance;
pub mod agent_discovery;
pub mod agent_memory;
pub mod agent_trust_store;
pub mod approval_v2;
pub mod authority_v2;
pub mod background_runtime;
mod below_escapes;
pub mod capability_profile;
pub mod chat_activity;
pub mod chat_batch;
pub mod child_runtime;
pub mod child_tool_declarations;
pub mod contracts;
pub mod control_ipc;
pub mod control_v2;
pub mod custom_agents;
pub mod effect_v2;
pub mod eligibility;
pub mod escalation_v2;
pub mod event_projector;
pub mod feature_flag;
pub mod follow_up;
pub mod foreground_persistence;
pub mod forked_context;
pub mod health_metrics;
pub mod history_read;
pub mod hybrid_approvals;
pub mod inference_in_process;
pub mod inference_process;
mod main_filter;
mod main_floor;
pub mod management_v2;
mod markdown_text;
pub mod model_runtime;
pub mod model_selection;
pub mod nesting_core;
pub mod network_budget_v2;
pub mod new_ids;
pub mod notifications;
pub mod outbound_approval_v2;
pub mod refinements;
mod rendered_markdown;
pub mod request_capabilities_v2;
pub mod role_catalog;
pub mod run_store_core;
pub mod run_store_io;
pub mod run_store_v2;
pub mod safe_text;
mod shown_by_both;
mod stored_text;
pub mod structured_output;
pub mod subagent_tool;
pub mod supervisor;
mod transcript_sanitize_cache;
pub mod transcript_store;
mod unchanged_texts;
mod unsafe_lines;
mod value_ends;
pub mod wire;
pub mod worktree_hybrid;
