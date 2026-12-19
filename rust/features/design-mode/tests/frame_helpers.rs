//! Ported TS parity tests for `aiden-feature-design-mode::frame_helpers`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

mod frame_helpers {
    pub mod app_frame_error_card;
    pub mod app_frame_feedback;
    pub mod app_frame_messages;
    pub mod app_tokens;
    pub mod app_viewport_ruler;
    pub mod component_snapshots;
    pub mod frame_probe;
    pub mod frame_search;
    pub mod frame_snapshots;
    pub mod styles_frame_data;
    pub mod tweak_versions;
    pub mod use_app_save_feedback;
}

use aiden_rune_test::Harness;
use rune::runtime::ElementInfo;

/// Collects all visible text strings in the mounted Rune tree.
pub(crate) fn all_texts<S: 'static>(h: &Harness<S>) -> Vec<String> {
    h.elements().into_iter().filter(|e| !e.inert).filter_map(|e| e.text).collect()
}

/// Whether element `i` lies inside the element with key `key` (or is it).
pub(crate) fn inside_key(all: &[ElementInfo], mut i: usize, key: &str) -> bool {
    loop {
        if all[i].key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))) {
            return true;
        }
        match all[i].parent {
            Some(p) => i = p,
            None => return false,
        }
    }
}

/// Reads the AccessKit states for a keyed element from `h.tree()`.
pub(crate) fn states_for_role<S: 'static>(h: &Harness<S>, role: &str, name: &str) -> Vec<String> {
    h.tree()
        .as_array()
        .into_iter()
        .flatten()
        .find(|n| {
            n.get("role").and_then(serde_json::Value::as_str) == Some(role)
                && n.get("name").and_then(serde_json::Value::as_str) == Some(name)
        })
        .and_then(|n| n.get("states"))
        .and_then(serde_json::Value::as_array)
        .map(|arr| arr.iter().filter_map(serde_json::Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default()
}
