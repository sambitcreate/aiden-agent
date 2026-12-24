//! The 9-step approval gate, tool classes, modes, scopes, coordinator, rules evaluation, the `tool-approval-rules.json` codec, `canonical_json`, effect hashes, card model and previews.
//!
//! Tier 3 headless crate. Stub written by the scaffold; owned and implemented by `w1-approvals-tools`
//! (docs/plans/rust-rune-port-plan.md, section 2.2).

#![forbid(unsafe_code)]

pub mod app_tool_classes;
pub mod approval_analytics;
pub mod approval_judge;
pub mod approval_mode;
pub mod approval_rules;
pub mod card_model;
pub mod classifier_approval;
pub mod coordinator;
pub mod gate;
pub mod js_date;
pub mod model_complete;
pub mod rules;
pub mod rules_host;
pub mod rules_page;
pub mod run_approval;
pub mod run_taint;
pub mod source_workspace;
pub mod subagent_run_grant;
pub mod text;
pub mod tool_classes;
pub mod workspace_tool_approval;
