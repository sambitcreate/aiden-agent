//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing elements")]

mod agent_model_popover;
mod agent_slider_commands;
mod agent_slider_settings;
mod model_details;
mod model_hover_details;
mod model_list_panel;
mod model_picker;
mod provider_deployment;
mod reasoning_visibility_control;
mod thinking_control;

use aiden_rune_test::Harness;

/// The AccessKit node whose key is `key` (or ends with `/key`).
pub fn a11y_node<S>(h: &Harness<S>, key: &str) -> Option<serde_json::Value> {
    fn walk(v: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        if v.get("key").and_then(serde_json::Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}")))
        {
            return Some(v.clone());
        }
        v.get("children").and_then(serde_json::Value::as_array)?.iter().find_map(|c| walk(c, key))
    }
    walk(&h.a11y(), key)
}

/// A node's states (`checked`, `selected`, `disabled`, …).
pub fn states<S>(h: &Harness<S>, key: &str) -> Vec<String> {
    a11y_node(h, key)
        .and_then(|n| n.get("states").and_then(serde_json::Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}

/// A node's string field (`description`, `value`, `shortcut`, …).
pub fn field<S>(h: &Harness<S>, key: &str, name: &str) -> Option<String> {
    a11y_node(h, key).and_then(|n| n.get(name).and_then(serde_json::Value::as_str).map(str::to_owned))
}
