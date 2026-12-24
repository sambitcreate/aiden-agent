//! Shell state machines: routes, guarded history, window state, lifecycle and close flow,
//! startup gate, focus regions, split view, the sidebar model, drafts and the external-link
//! policy.
//!
//! Tier 3 headless crate (docs/plans/rust-rune-port-plan.md, section 2.2; area spec
//! docs/plans/rust-rune-port/shell.md). Every machine is explicit data plus a `step` (or
//! methods) with an injected clock; nothing here opens a window, reads the environment or
//! touches the network.

#![forbid(unsafe_code)]

pub mod app_navigation;
pub mod automation_compose;
pub mod capabilities;
pub mod chrome;
pub mod close_guard_prompt;
pub mod command_palette_recent;
pub mod command_palette_results;
pub mod crash_recovery;
pub mod dock_badge;
pub mod dock_icon;
pub mod drafts;
pub mod environment_layout;
pub mod environment_panel;
pub mod focus;
pub mod history;
pub mod inbox;
pub mod lifecycle;
pub mod lifecycle_guard;
pub mod links;
pub mod linux_background_tray;
pub mod quick_chat;
pub mod quick_chat_handlers;
pub mod quick_view_layout;
pub mod readiness;
pub mod route;
pub use aiden_shared::search_fold;
pub mod sidebar;
pub mod split;
pub mod startup_gate;
pub mod storage;
pub mod title_reveal;
pub mod window_controls;
pub mod window_state;
