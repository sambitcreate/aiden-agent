//! Parity tests for `aiden-feature-peers`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

mod peer_project_clone_dialog;
mod remote_chat_images;
mod remote_chat_view;
mod remote_connection_popover;
mod remote_new_chat_view;
mod sidebar_remote;
mod use_peer_host_sidebar;

use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::{Motion, Pal, Type};

pub fn kit() -> (Pal, Type, Motion) {
    (Pal::fallback(Scheme::Light), Type::at(14.0, 13.0), Motion::new(false))
}

/// Accessibility states (checked, selected, expanded, disabled) of the first element with `role` named `name`.
pub fn states<S>(h: &Harness<S>, role: &str, name: &str) -> Vec<String> {
    h.tree()
        .as_array()
        .and_then(|nodes| {
            nodes.iter().find(|n| {
                n.get("role").and_then(|r| r.as_str()) == Some(role)
                    && n.get("name").and_then(|r| r.as_str()) == Some(name)
            })
        })
        .and_then(|n| n.get("states"))
        .and_then(|s| s.as_array())
        .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect())
        .unwrap_or_default()
}
