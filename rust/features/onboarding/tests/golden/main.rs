//! Tree, rect and pixel goldens (nextest `binary(golden)`, `cargo xtask test --profile golden`).
//!
//! Each onboarding story renders the overlay light and dark at the manifest viewport under the
//! golden render contract (2x, reduced motion, contract base) and compares the accessibility
//! tree, the rects and the pixels with the React reference captured by
//! `rust/tools/reference-shots` (`.orch/GOLDENS.md`). `AIDEN_SNAP_DIR` writes each render there as
//! `w2-settings-<story>-<variant>.png`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing elements")]

mod chooser;

use aiden_feature_onboarding::fake::FakeOnboardingHost;
use aiden_feature_onboarding::{Connected, ProvidersState};
use aiden_rune_test::Harness;
use aiden_rune_test::golden::{StoryManifest, assert_story};
use chooser::ChooserHost;
use rune::{Cx, El};

const SHARD: &str = "settings";

/// Writes the render beside the references when `AIDEN_SNAP_DIR` is set (copy the pattern from
/// `.orch/GOLDENS.md`).
fn snap<S: 'static>(h: &mut Harness<S>, story: &str, variant: &str) {
    let env = aiden_core::EnvSnapshot::capture(["AIDEN_SNAP_DIR"]);
    if let Some(out) = env.get("AIDEN_SNAP_DIR") {
        let dir = std::path::Path::new(out);
        std::fs::create_dir_all(dir).expect("AIDEN_SNAP_DIR is creatable");
        h.snap_to(dir.join(format!("w2-settings-{story}-{variant}.png")));
    }
}

/// `analytics:status` for the reference stub (`ipc-defaults.mjs`): off, turned off by the
/// environment, so the switch is disabled.
fn usage_env_disabled(host: &mut FakeOnboardingHost) {
    host.usage = Some(aiden_feature_onboarding::UsageDataView {
        enabled: false,
        env_disabled: true,
        has_key: false,
        notice_pending: false,
    });
}

/// `resources/app-icon.png`, which the React stories draw (`<img src={APP_ICON_URL}>`), decoded
/// the way the app hands it to `app_icon()`.
fn app_icon() -> rune::Pixels {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../resources/app-icon.png");
    let image = image::open(&path).expect("resources/app-icon.png").to_rgba8();
    let pixels = rune::Pixels::new();
    pixels.set(image.width(), image.height(), image.into_raw());
    pixels
}

fn view(s: &FakeOnboardingHost, cx: &mut Cx<FakeOnboardingHost>) -> El {
    aiden_feature_onboarding::view(s, cx)
}

fn chooser_view(s: &ChooserHost, cx: &mut Cx<ChooserHost>) -> El {
    aiden_feature_onboarding::view(s, cx)
}

fn each(story: &str, prepare: impl Fn(&mut FakeOnboardingHost) + Copy) {
    for window in StoryManifest::load(SHARD, story).windows() {
        for dark in [false, true] {
            let mut host = FakeOnboardingHost::new();
            host.dark = dark;
            host.app_icon = Some(app_icon());
            prepare(&mut host);
            let mut h = Harness::mount_golden(host, view, window.viewport, dark);
            h.settle();
            snap(&mut h, story, &window.variant(dark));
            assert_story(&mut h, SHARD, story, &window.variant(dark), false);
        }
    }
}

/// The OpenAI connection `providers:list` answers for both provider stories.
fn openai(host: &mut FakeOnboardingHost) {
    let provider = aiden_provider_prefs::types::Provider {
        id: "openai".into(),
        kind: "openai".into(),
        label: "OpenAI".into(),
        base_url: "https://api.openai.com/v1".into(),
        models: vec!["gpt-5".into()],
        default_model: Some("gpt-5".into()),
        needs_key: true,
        has_key: true,
        is_builtin: Some(true),
        ..Default::default()
    };
    host.providers = ProvidersState::Ready(Vec::new());
    host.add_provider(provider, "gpt-5");
}

fn each_with_chooser(story: &str, prepare: impl Fn(&mut FakeOnboardingHost)) {
    for window in StoryManifest::load(SHARD, story).windows() {
        for dark in [false, true] {
            let mut inner = FakeOnboardingHost::new();
            inner.dark = dark;
            inner.app_icon = Some(app_icon());
            prepare(&mut inner);
            let mut h = Harness::mount_golden(ChooserHost::new(inner), chooser_view, window.viewport, dark);
            h.settle();
            snap(&mut h, story, &window.variant(dark));
            assert_story(&mut h, SHARD, story, &window.variant(dark), false);
        }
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
    each_with_chooser("onboarding-provider", |host| {
        host.ui.index = 1;
        openai(host);
    });
}

#[test]
fn onboarding_provider_connected() {
    each_with_chooser("onboarding-provider-connected", |host| {
        host.ui.index = 1;
        host.ui.connected = Some(Connected { id: "openai".into(), label: "OpenAI".into(), model: "gpt-5".into() });
        openai(host);
    });
}

#[test]
fn onboarding_tour() {
    each("onboarding-tour", |host| {
        host.ui.index = 2;
        host.ui.privacy_open = true;
        usage_env_disabled(host);
    });
}
