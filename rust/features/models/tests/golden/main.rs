//! Tree, rect and pixel goldens (nextest `binary(golden)`, `cargo xtask test --profile golden`).
//!
//! Each story renders light and dark at 2x through `Harness::mount_golden` and is compared by
//! `assert_story` with the React references captured from the real renderer under
//! `rust/parity/reference/models-ui/<story>/<variant>/` (`tree.json`, `rects.json`,
//! `reference.png`). `AIDEN_SNAP_DIR` writes each render there as
//! `w2-models-ui-<story>-<variant>.png`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing elements")]

use aiden_feature_models::Look;
use aiden_feature_models::fake::{FakeModelsHost, provider, stop};
use aiden_feature_models::host::ModelSelection;
use aiden_feature_models::popover::{
    OTHER_MODELS_KEY, PICKER_TRIGGER_KEY, TRIGGER_KEY, agent_model_popover, model_picker,
};
use aiden_feature_models::thinking::{ThinkingProps, ThinkingUi, thinking_control};
use aiden_provider_prefs::agent_slider_view::AgentSliderSettings;
use aiden_provider_prefs::model_preferences::ModelPreferences;
use aiden_rune_test::Harness;
use aiden_rune_test::golden::{StoryManifest, assert_story, reference_dir, story_fixture, variant_name};
use rune::{Cx, El};

const SHARD: &str = "models-ui";
const VIEWPORT: (f32, f32) = (720.0, 560.0);

/// Checks one converted story against its React reference (`tree.json`, `rects.json`,
/// `reference.png`) at 2x contract scale, and writes the PNG to `AIDEN_SNAP_DIR` when set.
fn check_story<S: 'static>(h: &mut Harness<S>, story: &str, dark: bool) {
    let env = aiden_core::EnvSnapshot::capture(["AIDEN_SNAP_DIR"]);
    let variant = variant_name(dark, 14, None);
    if let (Some(out), Some(snap)) = (env.get("AIDEN_SNAP_DIR"), h.snap()) {
        std::fs::create_dir_all(out).unwrap();
        snap.write_png(&std::path::Path::new(out).join(format!("w2-models-ui-{story}-{variant}.png"))).unwrap();
    }
    assert_story(h, SHARD, story, &variant, false);
}

/// Mounts a story at the manifest's viewport under the golden render contract.
fn mount_story<S: 'static>(story: &str, state: S, view: fn(&S, &mut Cx<S>) -> El, dark: bool) -> Harness<S> {
    let manifest = StoryManifest::load(SHARD, story);
    let viewport = manifest.windows()[0].viewport;
    let mut h = Harness::mount_golden(state, view, viewport, dark);
    h.update(|_, _| {});
    h.settle();
    h
}

fn host() -> FakeModelsHost {
    let mut host = FakeModelsHost::with_providers(vec![
        provider(
            "acme",
            "Acme Cloud",
            "https://acme.invalid/v1",
            &["fast-model", "mid-model", "smart-model", "other-model"],
            false,
            true,
        ),
        provider("local", "LM Studio", "http://127.0.0.1:1234/v1", &["qwen-coder", "llama-small"], false, false),
    ]);
    host.slider = Some(AgentSliderSettings {
        stops: vec![
            stop("fast", "Fast", Some(("acme", "fast-model")), None),
            stop("balanced", "Balanced", Some(("acme", "mid-model")), None),
            stop("smart", "Smart", Some(("acme", "smart-model")), Some("high")),
        ],
        home_stop_id: "balanced".into(),
    });
    host.selection = ModelSelection { provider_id: "acme".into(), model: "mid-model".into(), thinking_level: None };
    host.bot = ("acme".into(), "mid-model".into());
    host.prefs = ModelPreferences {
        pinned_models: vec!["acme/smart-model".into()],
        recent_models: vec!["acme/fast-model".into()],
    };
    host.viewport = VIEWPORT;
    host
}

fn host_from_fixture(story: &str) -> FakeModelsHost {
    let fixture = story_fixture(SHARD, story);
    let mut host = host();
    if let Some(settings) = fixture.get("channels").and_then(|c| c.get("settings:get")) {
        let strings = |key: &str| {
            settings
                .get(key)
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        host.prefs =
            ModelPreferences { pinned_models: strings("pinnedModels"), recent_models: strings("recentModels") };
    }
    host
}

fn composer<const DARK: bool>(s: &FakeModelsHost, _: &mut Cx<FakeModelsHost>) -> El {
    let look = Look::fallback(DARK);
    rune::col()
        .w_full()
        .h_full()
        .fill(look.p.window_base)
        .justify_end()
        .items_end()
        .padding(24.0)
        .child(agent_model_popover(s, &look))
}

fn picker<const DARK: bool>(s: &FakeModelsHost, _: &mut Cx<FakeModelsHost>) -> El {
    let look = Look::fallback(DARK);
    rune::col()
        .w_full()
        .h_full()
        .fill(look.p.window_base)
        .justify_end()
        .items_end()
        .padding(24.0)
        .child(model_picker(s, &look))
}

#[test]
fn composer_trigger() {
    for dark in [false, true] {
        let mut h = mount_story(
            "composer-trigger",
            host_from_fixture("composer-trigger"),
            if dark { composer::<true> } else { composer::<false> },
            dark,
        );
        check_story(&mut h, "composer-trigger", dark);
    }
}

#[test]
fn composer_slider_open() {
    for dark in [false, true] {
        let mut h = mount_story(
            "composer-slider",
            host_from_fixture("composer-slider"),
            if dark { composer::<true> } else { composer::<false> },
            dark,
        );
        assert!(h.click(TRIGGER_KEY));
        h.settle();
        check_story(&mut h, "composer-slider", dark);
    }
}

#[test]
fn composer_model_list() {
    for dark in [false, true] {
        let mut h = mount_story(
            "composer-list",
            host_from_fixture("composer-list"),
            if dark { composer::<true> } else { composer::<false> },
            dark,
        );
        assert!(h.click(TRIGGER_KEY));
        h.settle();
        assert!(h.click(OTHER_MODELS_KEY));
        h.settle();
        check_story(&mut h, "composer-list", dark);
    }
}

#[test]
fn picker_search_results_with_detail_card() {
    for dark in [false, true] {
        let mut h = mount_story(
            "picker-search",
            host_from_fixture("picker-search"),
            if dark { picker::<true> } else { picker::<false> },
            dark,
        );
        assert!(h.click(PICKER_TRIGGER_KEY));
        h.settle();
        h.type_text("model");
        h.settle();
        assert_eq!(h.state().ui.picker.list.search.text, "model");
        check_story(&mut h, "picker-search", dark);
    }
}

struct Thinking {
    ui: ThinkingUi,
    level: &'static str,
}

fn thinking<const DARK: bool>(s: &Thinking, _: &mut Cx<Thinking>) -> El {
    let look = Look::fallback(DARK);
    rune::row().w_full().h_full().fill(look.p.window_base).padding(40.0).items_end().justify_end().child(
        thinking_control(
            ThinkingProps {
                key: "thinking",
                level: s.level,
                levels: &["off", "low", "medium", "high"],
                can_disable: true,
                disabled: false,
                disabled_reason: None,
                provider_label: "Acme Cloud",
                on_change: |s: &mut Thinking, l| s.level = l,
                ui: |s: &mut Thinking| &mut s.ui,
            },
            &s.ui,
            &look.p,
            &look.t,
        ),
    )
}

#[test]
fn thinking_control_collapsed() {
    for dark in [false, true] {
        let state = Thinking { ui: ThinkingUi { hovered: false, focus_within: false }, level: "medium" };
        let mut h =
            mount_story("thinking-collapsed", state, if dark { thinking::<true> } else { thinking::<false> }, dark);
        check_story(&mut h, "thinking-collapsed", dark);
    }
}

#[test]
fn thinking_control_expanded() {
    for dark in [false, true] {
        let state = Thinking { ui: ThinkingUi { hovered: false, focus_within: true }, level: "medium" };
        let mut h =
            mount_story("thinking-expanded", state, if dark { thinking::<true> } else { thinking::<false> }, dark);
        check_story(&mut h, "thinking-expanded", dark);
    }
}

/// Every models-ui story (light and dark) has its React `reference.png`, captured from the real
/// renderer by `rust/tools/reference-shots/run.mjs --shard models-ui`; the goldens above compare
/// each against it (tree, rects, pixels). Fails when a story loses or never got its reference.
#[test]
fn every_story_has_a_react_pixel_reference() {
    let root = reference_dir(SHARD, "", "");
    let mut missing = Vec::new();
    let mut stories: Vec<_> = std::fs::read_dir(&root).unwrap().flatten().filter(|e| e.path().is_dir()).collect();
    stories.sort_by_key(std::fs::DirEntry::path);
    for story in stories {
        for variant in std::fs::read_dir(story.path()).unwrap().flatten().filter(|e| e.path().is_dir()) {
            if !variant.path().join("reference.png").exists() {
                missing.push(variant.path().strip_prefix(&root).unwrap().display().to_string());
            }
        }
    }
    assert!(
        missing.is_empty(),
        "{} story variants have no React reference.png:\n{}",
        missing.len(),
        missing.join("\n")
    );
}
