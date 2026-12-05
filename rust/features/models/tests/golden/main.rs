//! Tree, rect and pixel goldens (nextest `binary(golden)`, `cargo xtask test --profile golden`).
//!
//! Each story renders light and dark. The accessibility tree is checked against the React
//! `tree.json` under `rust/parity/reference/models-ui/<story>/<variant>/` once captured, and
//! against the Rust-owned `rune-tree.json` beside it until then (`AIDEN_BLESS_GOLDENS=1` writes
//! a missing one). Pixels would compare to a React `reference.png` on macOS, but none is captured
//! for this shard yet (see [`every_story_has_a_react_pixel_reference`]), so visual parity is
//! unverified; `AIDEN_SNAP_DIR` writes each render there as `w2-models-ui-<story>-<variant>.png`.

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
use aiden_rune_test::golden::{assert_pixels, assert_tree, reference_dir};
use rune::{Cx, El};

const SHARD: &str = "models-ui";
const VIEWPORT: (f32, f32) = (720.0, 560.0);

fn variant(dark: bool) -> &'static str {
    if dark { "aiden-dark-14" } else { "aiden-light-14" }
}

/// Checks one render against its references and writes the PNG when asked.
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
            snap.write_png(&std::path::Path::new(out).join(format!("w2-models-ui-{story}-{}.png", variant(dark))))
                .unwrap();
        }
        assert_pixels(&snap, &dir, None);
    }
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

fn mount(view: fn(&FakeModelsHost, &mut Cx<FakeModelsHost>) -> El, dark: bool) -> Harness<FakeModelsHost> {
    let mut h = Harness::mount(host(), view, VIEWPORT, dark);
    h.settle();
    h
}

fn each(story: &str, run: impl Fn(bool) -> Harness<FakeModelsHost>) {
    for dark in [false, true] {
        let mut h = run(dark);
        check(&mut h, story, dark);
    }
}

#[test]
fn composer_trigger() {
    each("composer-trigger", |dark| mount(if dark { composer::<true> } else { composer::<false> }, dark));
}

#[test]
fn composer_slider_open() {
    each("composer-slider", |dark| {
        let mut h = mount(if dark { composer::<true> } else { composer::<false> }, dark);
        assert!(h.click(TRIGGER_KEY));
        h.settle();
        h
    });
}

#[test]
fn composer_model_list() {
    each("composer-list", |dark| {
        let mut h = mount(if dark { composer::<true> } else { composer::<false> }, dark);
        assert!(h.click(TRIGGER_KEY));
        h.settle();
        assert!(h.click(OTHER_MODELS_KEY));
        h.settle();
        h
    });
}

#[test]
fn picker_search_results_with_detail_card() {
    each("picker-search", |dark| {
        let mut h = mount(if dark { picker::<true> } else { picker::<false> }, dark);
        assert!(h.click(PICKER_TRIGGER_KEY));
        h.settle();
        h.type_text("model");
        h.settle();
        assert_eq!(h.state().ui.picker.list.search.text, "model");
        h
    });
}

struct Thinking {
    ui: ThinkingUi,
    level: &'static str,
}

fn thinking<const DARK: bool>(s: &Thinking, _: &mut Cx<Thinking>) -> El {
    let look = Look::fallback(DARK);
    rune::row().w_full().h_full().fill(look.p.window_base).padding(40.0).items_end().child(thinking_control(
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
    ))
}

#[test]
fn thinking_control_collapsed_and_expanded() {
    for (story, expanded) in [("thinking-collapsed", false), ("thinking-expanded", true)] {
        for dark in [false, true] {
            let state = Thinking { ui: ThinkingUi { hovered: expanded, focus_within: false }, level: "medium" };
            let mut h =
                Harness::mount(state, if dark { thinking::<true> } else { thinking::<false> }, (240.0, 220.0), dark);
            h.settle();
            check(&mut h, story, dark);
        }
    }
}

/// The pixel gap, stated rather than skipped: no React `reference.png` has been captured for this
/// shard yet (`rust/tools/reference-shots/run.mjs` drives only the design shard's component
/// sink, not the per-package `/__reference-story.html` stories), so the goldens above compare
/// the tree with the Rust-owned `rune-tree.json` only and visual parity with React is unverified.
/// `cargo test --test golden -- --ignored` lists every story still missing its reference; drop
/// the `ignore` once the shard's references are captured and its pixels pass.
#[test]
#[ignore = "React pixel references for this shard are not captured yet; visual parity is unverified"]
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
