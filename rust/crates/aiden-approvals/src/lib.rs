//! The 9-step approval gate, tool classes, modes, scopes, coordinator, rules evaluation, the `tool-approval-rules.json` codec, `canonical_json`, effect hashes, card model and previews.
//!
//! Tier 3 headless crate. Stub written by the scaffold; owned and implemented by `w1-approvals-tools`
//! (docs/plans/rust-rune-port-plan.md, section 2.2).

#![forbid(unsafe_code)]

pub mod approval_mode;
pub mod approval_rules;
pub mod card_model;
pub mod coordinator;
pub mod gate;
pub mod js_date;
pub mod rules;
pub mod run_approval;
pub mod text;
pub mod tool_classes;
pub mod workspace_tool_approval;
