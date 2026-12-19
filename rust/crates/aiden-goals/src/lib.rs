//! Aiden Keep Going goals: state machine, prompts, verdict parsing, proposals,
//! reviewer, round start/starter, window rounds, loop engine, turn hooks,
//! `propose_goal` tool, IPC handlers, and desktop notifications.

#![forbid(unsafe_code)]

pub mod bar_view;
pub mod core;
pub mod done_when;
pub mod handlers;
pub mod loop_engine;
pub mod notification;
pub mod prompts;
pub mod proposals;
pub mod propose_tool;
pub mod reviewer;
pub mod round_start;
pub mod round_starter;
pub mod turn_hooks;
pub mod types;
pub mod verdict;
pub mod window_rounds;

pub use bar_view::*;
pub use core::*;
pub use done_when::*;
pub use handlers::*;
pub use loop_engine::*;
pub use notification::*;
pub use prompts::*;
pub use proposals::*;
pub use propose_tool::*;
pub use reviewer::*;
pub use round_start::*;
pub use round_starter::*;
pub use turn_hooks::*;
pub use types::*;
pub use verdict::*;
pub use window_rounds::*;
