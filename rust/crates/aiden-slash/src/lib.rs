//! Slash command catalog (copied 1:1), parse, rank and availability.
//!
//! Tier 3 headless crate (docs/plans/rust-rune-port-plan.md, section 2.2).
//!
//! - [`catalog`] ports `renderer/shared/slash-commands.ts`: [`catalog::SLASH_COMMANDS`] (all 36
//!   commands, in order), [`catalog::SLASH_LIMITS`], and the skill catalog and invocation
//!   parsers. v0.1 runs [`catalog::V0_1_ACTIVE_COMMANDS`]; the rest are listed for later
//!   milestones.
//! - [`core`] ports `renderer/lib/slash-command-core.ts`: palette sessions, ranking, keyboard
//!   selection, and selected-skill and failed-send reconciliation.

#![forbid(unsafe_code)]

pub mod actions;
pub mod catalog;
pub mod core;
