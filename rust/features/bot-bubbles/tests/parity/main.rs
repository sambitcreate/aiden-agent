//! Parity test harness for `aiden-feature-bot-bubbles`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use aiden_theme::Scheme;
use aiden_ui::{Pal, Type};

mod bot_bubble_heads;
mod bot_bubbles_core;
mod bot_bubbles_overlay_access;
mod bot_bubbles_service;
mod bot_bubbles_window_core;
mod head_layout;
mod overlay_transition;

pub fn test_look() -> (Pal, Type) {
    (Pal::fallback(Scheme::Dark), Type::at(14.0, 13.0))
}
