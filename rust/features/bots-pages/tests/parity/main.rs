//! Parity test harness for `aiden-feature-bots-pages`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

mod bot_activity_log;
mod bot_activity_recap;
mod bot_advanced;
mod bot_approvals;
mod bot_browser_tab;
mod bot_chat_header;
mod bot_chat_mode;
mod bot_chat_pane;
mod bot_chat_pause;
mod bot_chat_places;
mod bot_computer_section;
mod bot_computer_tab;
mod bot_connector_watches;
mod bot_event_routines;
mod bot_health_section;
mod bot_interruptions_page;
mod bot_learning_page;
mod bot_memory_page;
mod bot_open_work_page;
mod bot_peers;
mod bot_routine_models;
mod bot_routines;
mod bot_spending_section;
mod bot_transcript_rows;
mod bot_wake_ups;
mod linux_computer_cards;
mod panel_overview;
mod remote_bot_chat_view;
mod remote_bot_session;
mod running_routines;

use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::{Motion, Pal, Type};

pub fn kit() -> (Pal, Type, Motion) {
    (Pal::fallback(Scheme::Light), Type::at(14.0, 13.0), Motion::new(false))
}

pub fn mount_with<S: 'static>(state: S, view: fn(&S, &mut rune::Cx<S>) -> rune::El) -> Harness<S> {
    let mut h = Harness::mount(state, view, (800.0, 2400.0), false);
    h.settle();
    h
}

pub fn edit<S, R>(h: &mut Harness<S>, f: impl FnOnce(&mut S) -> R) -> R {
    let mut out = None;
    h.update(|s, _| out = Some(f(s)));
    out.expect("update always runs closure")
}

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

pub fn field<S>(h: &Harness<S>, key: &str, name: &str) -> Option<String> {
    a11y_node(h, key).and_then(|n| n.get(name).and_then(serde_json::Value::as_str).map(str::to_owned))
}

pub fn subtree_text<S>(h: &Harness<S>, key: &str) -> String {
    let Some(node) = h.by_key(key) else { return String::new() };
    let prefix = format!("{}/", node.info.path);
    let mut out = String::new();
    for e in h.elements() {
        if e.path == node.info.path || e.path.starts_with(&prefix) {
            if let Some(l) = e.label {
                out.push_str(&l);
            }
            if let Some(t) = e.text {
                out.push_str(&t);
            }
        }
    }
    out
}

pub fn all_text<S>(h: &Harness<S>) -> String {
    let mut parts = Vec::new();
    for node in h.elements() {
        if let Some(t) = node.text {
            parts.push(t);
        }
        if let Some(l) = node.label {
            parts.push(l);
        }
    }
    parts.join(" ")
}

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

pub fn has_role_name<S>(h: &Harness<S>, role: &str, name: &str) -> bool {
    h.tree().as_array().is_some_and(|nodes| {
        nodes.iter().any(|n| {
            n.get("role").and_then(|r| r.as_str()) == Some(role) && n.get("name").and_then(|r| r.as_str()) == Some(name)
        })
    })
}

pub fn click_role<S>(h: &mut Harness<S>, role: &str, name: &str) -> bool {
    let Some(node) = h.by_role(role, name) else { return false };
    h.click_node(&node);
    true
}

pub fn set_text<S>(h: &mut Harness<S>, key: &str, text: &str) {
    h.focus(key);
    h.press(if cfg!(target_os = "macos") { "Meta+a" } else { "Control+a" });
    h.press("Backspace");
    h.type_text(text);
    h.settle();
}

pub fn role_names<S>(h: &Harness<S>, role: &str) -> Vec<String> {
    h.tree()
        .as_array()
        .map(|nodes| {
            nodes
                .iter()
                .filter(|n| n.get("role").and_then(|r| r.as_str()) == Some(role))
                .filter_map(|n| n.get("name").and_then(|r| r.as_str()).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}
