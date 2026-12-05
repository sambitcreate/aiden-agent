//! Tree, rect and pixel goldens (nextest `binary(golden)`, `cargo xtask test --profile golden`).
//!
//! Each onboarding step renders light and dark at 1280×800. The accessibility tree is checked
//! against the React `tree.json` under `rust/parity/reference/settings/<story>/<variant>/` once
//! captured, and against the Rust-owned `rune-tree.json` beside it until then
//! (`AIDEN_BLESS_GOLDENS=1` writes a missing one). `AIDEN_SNAP_DIR` also writes each render
//! there as `w2-settings-<story>-<variant>.png`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing elements")]

use aiden_feature_onboarding::fake::FakeOnboardingHost;
use aiden_feature_onboarding::{Connected, ProvidersState};
use aiden_rune_test::Harness;
use aiden_rune_test::golden::{assert_pixels, assert_tree, reference_dir};
use rune::{Cx, El};

const SHARD: &str = "settings";

fn variant(dark: bool) -> &'static str {
    if dark { "aiden-dark-14" } else { "aiden-light-14" }
}

fn check<S>(h: &mut Harness<S>, story: &str, dark: bool) {
    let env = aiden_core::EnvSnapshot::capture(["AIDEN_BLESS_GOLDENS", "AIDEN_SNAP_DIR"]);
    let dir = reference_dir(SHARD, story, variant(dark));
    let tree = h.tree();
    let stored = dir.join("rune-tree.json");
    let expected = match std::fs::read_to_string(&stored).ok().and_then(|s| serde_json::from_str(&s).ok()) {
        Some(v) => v,
        None if env.get("AIDEN_BLESS_GOLDENS").is_some() => {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&stored, format!("{}\n", serde_json::to_string_pretty(&tree).unwrap())).unwrap();
            tree.clone()
        }
        None => panic!("{} is missing; run with AIDEN_BLESS_GOLDENS=1 to write it", stored.display()),
    };
    assert_tree(&tree, &dir, &expected);
    if let Some(snap) = h.snap() {
        if let Some(out) = env.get("AIDEN_SNAP_DIR") {
            snap.write_png(&std::path::Path::new(out).join(format!("w2-settings-{story}-{}.png", variant(dark))))
                .unwrap();
        }
        assert_pixels(&snap, &dir, None);
    }
}

fn view(s: &FakeOnboardingHost, cx: &mut Cx<FakeOnboardingHost>) -> El {
    aiden_feature_onboarding::view(s, cx)
}

fn each(story: &str, prepare: impl Fn(&mut FakeOnboardingHost)) {
    for dark in [false, true] {
        let mut host = FakeOnboardingHost::new();
        host.dark = dark;
        prepare(&mut host);
        let viewport = host.viewport;
        let mut h = Harness::mount(host, view, viewport, dark);
        h.settle();
        check(&mut h, story, dark);
    }
}

#[test]
fn onboarding_checking() {
    each("onboarding-checking", |host| host.ui.state_ready = false);
}

#[test]
fn onboarding_profile() {
    each("onboarding-profile", |host| host.ui.name = rune::TextEdit::new("Ada"));
}

#[test]
fn onboarding_provider() {
    each("onboarding-provider", |host| {
        host.ui.index = 1;
        host.providers = ProvidersState::Ready(Vec::new());
        let provider = aiden_provider_prefs::types::Provider {
            id: "openai".into(),
            kind: "openai".into(),
            label: "OpenAI".into(),
            base_url: "https://api.openai.com/v1".into(),
            models: vec!["gpt-5".into()],
            needs_key: true,
            has_key: true,
            is_builtin: Some(true),
            ..Default::default()
        };
        host.add_provider(provider, "gpt-5");
    });
}

#[test]
fn onboarding_provider_connected() {
    each("onboarding-provider-connected", |host| {
        host.ui.index = 1;
        host.ui.connected = Some(Connected { id: "openai".into(), label: "OpenAI".into(), model: "gpt-5".into() });
    });
}

#[test]
fn onboarding_tour() {
    each("onboarding-tour", |host| {
        host.ui.index = 2;
        host.ui.privacy_open = true;
    });
}
