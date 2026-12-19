//! Parity tests for `aiden-goals`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::let_underscore_must_use,
    clippy::type_complexity,
    reason = "parity test harness"
)]

mod done_when;
mod goal;
mod goal_core;
mod goal_loop;
mod goal_notification;
mod goal_prompts;
mod goal_proposals;
mod goal_reviewer;
mod goal_round_start;
mod goal_round_starter;
mod goal_verdict;
mod goal_window_rounds;
mod goals_handlers;
