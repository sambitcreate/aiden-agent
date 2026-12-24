//! Agent contracts shared by the agent runtime, Aiden Remote and the apps
//! ([`contracts`]: `GenerationEvent`, `GenerationOwner`, `AgentCommand`, usage, spending, limits
//! and memory ports) and the pure generation modules ported from `main/services/` and
//! `renderer/shared/`:
//!
//! | Module | TS source |
//! | --- | --- |
//! | [`timeline`] | `main/services/generation-timeline.ts`, `renderer/shared/generation-timeline.ts` |
//! | [`recaps`] | `renderer/shared/produced-file.ts`, `renderer/shared/browser-recording.ts` (recap) |
//! | [`coalescer`] | `main/services/generation-delta-coalescer.ts` |
//! | [`command_output_hub`] | `main/services/command-output-hub.ts` |
//! | [`settlement`] | `main/services/generation-settlement.ts` |
//! | [`messages`] | `main/services/generation-messages.ts` |
//! | [`image_references`] | `main/services/pi-model-image-references.ts` |
//! | [`compaction`] | `renderer/shared/compaction.ts` |
//! | [`prompt_cache`] | `main/services/prompt-cache-breakpoints.ts` |
//! | [`thinking_reconcile`] | `main/services/chat-thinking-level-reconcile.ts` |
//! | [`workspace_authority`] | `main/services/chat-workspace-authority.ts` |
//! | [`managed_run`] | `main/services/pi-managed-run-state.ts` |
//! | [`runtime_events`] | `main/services/pi-runtime-events.ts` |
//! | [`channels`] | `renderer/preload-channels.ts` (notification channels) |

#![forbid(unsafe_code)]

mod js;

pub mod channels;
pub mod coalescer;
pub mod command_output_hub;
pub mod compaction;
pub mod context;
pub mod contracts;
pub mod image_references;
pub mod managed_run;
pub mod messages;
pub mod private_failure;
pub mod prompt_cache;
pub mod recaps;
pub mod runtime_events;
pub mod settlement;
pub mod thinking_reconcile;
pub mod timeline;
pub mod workspace_authority;
