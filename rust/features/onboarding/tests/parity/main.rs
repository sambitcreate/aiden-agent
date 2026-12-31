//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing elements")]

mod onboarding_bots_step;
mod onboarding_feature_gallery;
mod onboarding_flow;
mod openai_sign_in;
mod pi_provider_display;
mod usage_data;

use aiden_feature_onboarding::fake::FakeOnboardingHost;
use aiden_rune_test::Harness;
use rune::{Cx, El};

/// The overlay at the fake's viewport.
pub fn mount(host: FakeOnboardingHost) -> Harness<FakeOnboardingHost> {
    fn view(s: &FakeOnboardingHost, cx: &mut Cx<FakeOnboardingHost>) -> El {
        aiden_feature_onboarding::view(s, cx)
    }
    let viewport = host.viewport;
    Harness::mount(host, view, viewport, false)
}

/// A node's states from the AccessKit tree.
pub fn states<S>(h: &Harness<S>, key: &str) -> Vec<String> {
    fn walk(v: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        if v.get("key").and_then(serde_json::Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}")))
        {
            return Some(v.clone());
        }
        v.get("children").and_then(serde_json::Value::as_array)?.iter().find_map(|c| walk(c, key))
    }
    walk(&h.a11y(), key)
        .and_then(|n| n.get("states").and_then(serde_json::Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}

/// Every text run on screen.
pub fn texts<S>(h: &Harness<S>) -> Vec<String> {
    h.elements().into_iter().filter_map(|e| e.text).collect()
}
