//! Integration parity tests for `aiden_design_canvas::design_md` (all 16 TS test files).

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "design_md/common.rs"]
mod common;
#[path = "design_md/component_refs.rs"]
mod component_refs;
#[path = "design_md/draft.rs"]
mod draft;
#[path = "design_md/drift_names.rs"]
mod drift_names;
#[path = "design_md/lint_client.rs"]
mod lint_client;
#[path = "design_md/live_tokens.rs"]
mod live_tokens;
#[path = "design_md/locate.rs"]
mod locate;
#[path = "design_md/offers.rs"]
mod offers;
#[path = "design_md/prose.rs"]
mod prose;
#[path = "design_md/reader.rs"]
mod reader;
#[path = "design_md/sections.rs"]
mod sections;
#[path = "design_md/status.rs"]
mod status;
#[path = "design_md/style_scan.rs"]
mod style_scan;
#[path = "design_md/tool.rs"]
mod tool;
#[path = "design_md/turn.rs"]
mod turn;
#[path = "design_md/turn_wiring.rs"]
mod turn_wiring;
#[path = "design_md/watcher.rs"]
mod watcher;
