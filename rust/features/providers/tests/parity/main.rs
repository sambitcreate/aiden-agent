//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing elements")]

mod builtin_sign_in;
mod codex_card;
mod custom_model_options;
mod foundation_models_card;
mod gemini_voice_setup;
mod harness_runtime_section;
mod provider_actions;
mod provider_editor;
mod provider_model_visibility;
mod providers_catalog_update;
mod providers_settings;
mod rust_only;

use aiden_feature_providers::Look;
use aiden_feature_providers::fake::FakeProvidersHost;
use aiden_feature_providers::{providers_overlays, providers_page};
use aiden_rune_test::Harness;
use rune::{Cx, El};

/// Settings → Providers with its dialogs, the way the settings window draws them.
pub fn view(s: &FakeProvidersHost, _: &mut Cx<FakeProvidersHost>) -> El {
    let look = Look::fallback(false);
    let mut root = rune::el().w_full().h_full().fill(look.p.window_base).child(
        rune::col().w_full().h_full().padding(24.0).scroll(rune::ScrollSpec::default()).child(providers_page(s, &look)),
    );
    for overlay in providers_overlays(s, &look) {
        root = root.child(overlay);
    }
    root
}

/// Mounts the page.
pub fn mount(host: FakeProvidersHost) -> Harness<FakeProvidersHost> {
    let mut h = Harness::mount(host, view, (1280.0, 900.0), false);
    h.settle();
    h
}

/// Mounts the page in a window tall enough to show a whole open editor without scrolling.
pub fn mount_tall(mut host: FakeProvidersHost) -> Harness<FakeProvidersHost> {
    host.viewport = (1280.0, 3000.0);
    let mut h = Harness::mount(host, view, (1280.0, 3000.0), false);
    h.settle();
    h
}

/// Clicks a visible element by key and settles; panics when it is missing.
pub fn click(h: &mut Harness<FakeProvidersHost>, key: &str) {
    assert!(h.click(key), "no clickable {key}");
    h.settle();
}

/// Whether any element has this text or label.
pub fn has_text(h: &Harness<FakeProvidersHost>, text: &str) -> bool {
    h.elements().iter().any(|e| {
        e.text.as_deref().is_some_and(|t| t.contains(text)) || e.label.as_deref().is_some_and(|t| t.contains(text))
    })
}

/// Whether a modal dialog is open.
pub fn dialog_open(h: &Harness<FakeProvidersHost>) -> bool {
    !h.all_by_role("dialog").is_empty() || !h.all_by_role("alertdialog").is_empty()
}

/// The AccessKit node keyed `key`.
fn a11y_node<S>(h: &Harness<S>, key: &str) -> Option<serde_json::Value> {
    fn walk(v: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        if v.get("key").and_then(serde_json::Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}")))
        {
            return Some(v.clone());
        }
        v.get("children").and_then(serde_json::Value::as_array)?.iter().find_map(|c| walk(c, key))
    }
    walk(&h.a11y(), key)
}

/// A string field (`placeholder`, `description`, …) of the AccessKit node keyed `key`.
pub fn a11y_field<S>(h: &Harness<S>, key: &str, name: &str) -> Option<String> {
    a11y_node(h, key).and_then(|n| n.get(name).and_then(serde_json::Value::as_str).map(str::to_owned))
}

/// The states (`busy`, `disabled`, …) of the AccessKit node keyed `key`.
pub fn states<S>(h: &Harness<S>, key: &str) -> Vec<String> {
    a11y_node(h, key)
        .and_then(|n| n.get("states").and_then(serde_json::Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}

/// The text of everything inside the element keyed `key` (its last segment or full path).
pub fn text_in<S>(h: &Harness<S>, key: &str) -> String {
    let node = h.by_key(key).unwrap_or_else(|| panic!("no {key}"));
    let inside = format!("{}/", node.info.path);
    let texts: Vec<String> = h
        .elements()
        .into_iter()
        .filter(|e| e.path == node.info.path || e.path.starts_with(&inside))
        .filter_map(|e| e.text)
        .collect();
    texts.join(" ")
}
