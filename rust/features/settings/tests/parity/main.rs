//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing elements")]

mod about_settings;
mod app_control_settings;
mod appearance_settings;
mod approval_mode_settings;
mod approval_rules_settings;
mod bot_bubbles_settings;
mod bot_computers_settings;
mod chat_sidebar_settings;
mod compaction_budget_settings;
mod composer_shortcuts;
mod computer_use_settings;
mod gemini_live_settings;
mod hooks_settings;
mod image_generation_settings;
mod limits_settings;
mod links_settings;
mod mcp_preset_icons;
mod mcp_settings;
mod memory_settings;
mod notifications_settings;
mod profile_share_card;
mod quick_chat_settings;
mod remote_access_settings;
mod remote_connection_status;
mod remote_pairing_lifecycle;
mod remote_pairing_request_sheet;
mod remote_settings_polling;
mod save_queue;
mod settings_design;
mod settings_page;
mod settings_unification;
mod shortcut_settings;
mod shortcut_settings_contract;
mod sidebar_view;
mod subagent_agent_detail_sheet;
mod subagent_agents_settings;
mod subagent_models_settings;
mod subagent_watchdog_settings;
mod usage_data;
mod web_page_settings;
mod web_search_key_pool;
mod web_search_settings;
mod workspace_settings_dialog;
mod workspace_settings_view;

use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::{SettingsHost, about, appearance, approvals, memory, shortcuts};
use aiden_rune_test::Harness;
use rune::{Cx, El, col};

/// The Settings page a test renders on its own.
#[derive(Clone, Copy, Debug)]
pub enum Page {
    Appearance,
    Approvals,
    Shortcuts,
    About,
    Memory,
}

fn page_view(s: &FakeSettingsHost, page: Page) -> El {
    let look = s.settings_look();
    let body = match page {
        Page::Appearance => appearance::page(s, &look),
        Page::Approvals => approvals::page(s, &look),
        Page::Shortcuts => shortcuts::page(s, &look),
        Page::About => about::page(s, &look),
        Page::Memory => memory::page(s, &look),
    };
    col().w_full().fill(look.p.window_base).padding(24.0).child(body)
}

macro_rules! page_mount {
    ($name:ident, $page:expr) => {
        pub fn $name(host: FakeSettingsHost) -> Harness<FakeSettingsHost> {
            fn view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
                page_view(s, $page)
            }
            Harness::mount(host, view, (900.0, 2400.0), false)
        }
    };
}

page_mount!(mount_appearance, Page::Appearance);
page_mount!(mount_approvals, Page::Approvals);
page_mount!(mount_shortcuts, Page::Shortcuts);
page_mount!(mount_about, Page::About);
page_mount!(mount_memory, Page::Memory);

/// The whole Settings shell.
pub fn mount_shell(host: FakeSettingsHost) -> Harness<FakeSettingsHost> {
    fn view(s: &FakeSettingsHost, cx: &mut Cx<FakeSettingsHost>) -> El {
        aiden_feature_settings::view(s, cx)
    }
    Harness::mount(host, view, (1280.0, 900.0), false)
}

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

/// Whether the element `key` is disabled.
pub fn is_disabled<S>(h: &Harness<S>, key: &str) -> bool {
    states(h, key).iter().any(|s| s == "disabled")
}

/// Whether the element `key` is checked.
pub fn is_checked<S>(h: &Harness<S>, key: &str) -> bool {
    states(h, key).iter().any(|s| s == "checked")
}

/// A node's string field (`description`, `controls`, …).
pub fn field<S>(h: &Harness<S>, key: &str, name: &str) -> Option<String> {
    a11y_node(h, key).and_then(|n| n.get(name).and_then(serde_json::Value::as_str).map(str::to_owned))
}

/// What is read with the element `key` (`aria-describedby`); empty without one.
pub fn described<S>(h: &Harness<S>, key: &str) -> String {
    field(h, key, "description").unwrap_or_default()
}

/// Whether the field `key` is `aria-invalid`.
pub fn invalid<S>(h: &Harness<S>, key: &str) -> bool {
    states(h, key).iter().any(|s| s == "invalid")
}

/// What each `role="alert"` on screen says.
pub fn alerts<S>(h: &Harness<S>) -> Vec<String> {
    h.all_by_role("alert").iter().map(|alert| text_under(h, alert)).collect()
}

/// Every text run on screen.
pub fn texts<S>(h: &Harness<S>) -> Vec<String> {
    h.elements().into_iter().filter_map(|e| e.text).collect()
}

/// Whether any text run contains `needle`.
pub fn has_text<S>(h: &Harness<S>, needle: &str) -> bool {
    texts(h).iter().any(|t| t.contains(needle))
}

/// The checked radio's name inside the group keyed `group`.
pub fn checked_in<S>(h: &Harness<S>, group: &str) -> Option<String> {
    h.all_by_role("radio")
        .into_iter()
        .filter(|n| n.key().contains(&format!("{group}-")))
        .find(|n| states(h, n.key()).iter().any(|s| s == "checked"))
        .and_then(|n| n.name().map(str::to_owned))
}

/// The names of the radios inside the group keyed `group`.
pub fn radios_in<S>(h: &Harness<S>, group: &str) -> Vec<String> {
    h.all_by_role("radio")
        .into_iter()
        .filter(|n| n.key().contains(&format!("{group}-")))
        .map(|n| n.name().unwrap_or_default().to_owned())
        .collect()
}
mod skills_settings;

/// The text runs under `node` (itself and its descendants by tree path), joined by spaces:
/// `within(node).textContent`.
pub fn text_under<S>(h: &Harness<S>, node: &aiden_rune_test::Node) -> String {
    let path = node.info.path.clone();
    let nested = format!("{path}/");
    h.elements()
        .into_iter()
        .filter(|e| e.path == path || e.path.starts_with(&nested))
        .filter_map(|e| e.text)
        .collect::<Vec<_>>()
        .join(" ")
}
mod connections_settings;
mod connector_checks;
mod sidebar_view_picker;
