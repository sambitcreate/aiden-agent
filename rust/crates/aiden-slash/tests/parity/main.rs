//! Parity tests for `aiden-slash`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]

mod copy_parity;
mod slash_command_actions;
mod slash_command_core;
mod slash_commands;
