//! 1:1 Rune UI parity tests for `aiden-feature-live`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::let_underscore_must_use,
    clippy::type_complexity,
    clippy::useless_conversion,
    reason = "tests"
)]

mod composer_live_button;
mod live_chat_access_settings;
mod live_guard;
mod live_ribbon;
mod live_screen_source_picker;
mod live_voice_approval_settings;

use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::{Pal, Type};

pub fn test_look() -> (Pal, Type) {
    (Pal::fallback(Scheme::Dark), Type::at(14.0, 13.0))
}

pub fn has_text<S: 'static>(h: &Harness<S>, needle: &str) -> bool {
    h.elements().iter().any(|e| {
        e.text.as_deref().is_some_and(|t| t.contains(needle)) || e.label.as_deref().is_some_and(|t| t.contains(needle))
    })
}

pub fn click_key<S: 'static>(h: &mut Harness<S>, key: &str) {
    assert!(h.click(key), "clickable element {key:?} not found");
    h.settle();
}

pub fn states<S: 'static>(h: &Harness<S>, key: &str) -> Vec<String> {
    let suffix = format!("/{key}");
    let mut stack = vec![h.a11y()];
    while let Some(node) = stack.pop() {
        if node.get("key").and_then(|k| k.as_str()).is_some_and(|k| k == key || k.ends_with(&suffix)) {
            return node
                .get("states")
                .and_then(|s| s.as_array())
                .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect())
                .unwrap_or_default();
        }
        if let Some(children) = node.get("children").and_then(|c| c.as_array()) {
            stack.extend(children.iter().cloned());
        }
    }
    Vec::new()
}

pub fn is_checked<S: 'static>(h: &Harness<S>, key: &str) -> bool {
    states(h, key).iter().any(|s| s == "checked")
}
