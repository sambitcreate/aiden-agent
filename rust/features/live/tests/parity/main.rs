//! 1:1 Rune UI parity tests for `aiden-feature-live`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::let_underscore_must_use,
    clippy::type_complexity,
    clippy::useless_conversion,
    reason = "tests"
)]

mod assistant_motion_contract;
mod assistant_ui;
mod composer_live_button;
mod live_chat_access_settings;
mod live_guard;
mod live_preferences;
mod live_ribbon;
mod live_screen_source_picker;
mod live_settings_page;
mod live_voice_approval_settings;
mod wave_island;

use aiden_feature_live::live_guard::{LiveGuard, picked_guard};
use aiden_rune_test::{Harness, Node};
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

pub fn is_disabled<S: 'static>(h: &Harness<S>, key: &str) -> bool {
    states(h, key).iter().any(|s| s == "disabled")
}

pub fn node_is_checked<S: 'static>(h: &Harness<S>, node: &Node) -> bool {
    node.info.key.as_deref().is_some_and(|key| is_checked(h, key))
}

/// The effective Live guard on the element under `key`'s centre, read from the real element
/// tree's attached guard data (the Rune equivalent of `el.closest('[data-live-guard]')`).
pub fn guard_of_key<S: 'static>(h: &Harness<S>, key: &str) -> Option<LiveGuard> {
    let node = node_by_key_any(h, key)?;
    let (x, y) = node.center();
    h.rt.element_at(x, y).and_then(|picked| picked_guard(&picked))
}

/// Any keyed element, including one marked inert by an open modal or menu (DOM queries find
/// those too; `Harness::by_key` skips inert elements).
pub fn node_by_key_any<S: 'static>(h: &Harness<S>, key: &str) -> Option<Node> {
    let suffix = format!("/{key}");
    h.elements()
        .into_iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&suffix)))
        .map(|info| Node { info })
}

/// Concatenated text of a node and its descendants (`textContent`).
pub fn subtree_text<S: 'static>(h: &Harness<S>, node: &Node) -> String {
    let prefix = format!("{}/", node.info.path);
    let mut out = String::new();
    for e in h.elements() {
        if (e.path == node.info.path || e.path.starts_with(&prefix))
            && let Some(t) = &e.text
        {
            out.push_str(t);
        }
    }
    out
}

/// The a11y JSON node keyed `key` (matched by key or path suffix).
pub fn a11y_node<S: 'static>(h: &Harness<S>, key: &str) -> Option<serde_json::Value> {
    let suffix = format!("/{key}");
    let mut stack = vec![h.a11y()];
    while let Some(node) = stack.pop() {
        if node.get("key").and_then(|k| k.as_str()).is_some_and(|k| k == key || k.ends_with(&suffix)) {
            return Some(node);
        }
        if let Some(children) = node.get("children").and_then(|c| c.as_array()) {
            stack.extend(children.iter().cloned());
        }
    }
    None
}

/// `aria-haspopup` on the element keyed `key`.
pub fn has_popup<S: 'static>(h: &Harness<S>, key: &str) -> Option<String> {
    a11y_node(h, key)?.get("hasPopup")?.as_str().map(str::to_owned)
}

/// The ribbon status text (`role=status`).
pub fn status_text<S: 'static>(h: &Harness<S>) -> String {
    let node = h.by_key("live-ribbon-status").expect("the ribbon status element");
    node.info.label.clone().or_else(|| node.info.text.clone()).unwrap_or_default()
}
