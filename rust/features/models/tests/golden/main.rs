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
use aiden_rune_test::golden::{
    StoryManifest, assert_story, over_map, pixel_report, rect_mask, reference_dir, rune_masks, story_fixture,
    variant_name,
};
use rune::{Cx, El};

const SHARD: &str = "models-ui";
const VIEWPORT: (f32, f32) = (720.0, 560.0);

/// Checks one converted story against its React reference (`tree.json`, `rects.json`,
/// `reference.png`) at 2x contract scale, and writes the PNG to `AIDEN_SNAP_DIR` when set.
fn check_story<S: 'static>(h: &mut Harness<S>, story: &str, dark: bool) {
    let env = aiden_core::EnvSnapshot::capture(["AIDEN_SNAP_DIR"]);
    let variant = variant_name(dark, 14, None);
    if let Some(out) = env.get("AIDEN_SNAP_DIR")
        && let Some(snap) = h.snap()
    {
        std::fs::create_dir_all(out).unwrap();
        let out = std::path::Path::new(out);
        snap.write_png(&out.join(format!("w2-models-ui-{story}-{variant}.png"))).unwrap();
        // The debugging aid of GOLDENS.md: the over-threshold map (red over ΔE 2 outside the
        // masks `assert_story` applies to these whole-window stories) and the report.
        let (vw, vh) = h.viewport();
        let mut masked = rune_masks(&h.elements(), [0.0, 0.0, vw, vh]);
        let manifest = StoryManifest::load(SHARD, story);
        for rect in manifest.rects.values().filter(|r| r.text) {
            if let Some(node) = h.by_key(&rect.rune) {
                masked.push(node.info.rect);
            }
        }
        let mask = rect_mask(&masked, snap.width, snap.height, 2.0);
        let dir = reference_dir(SHARD, story, &variant);
        if let Some(map) = over_map(&snap, &dir, Some(&mask)) {
            map.write_png(&out.join(format!("w2-models-ui-{story}-{variant}-over.png"))).unwrap();
        }
        println!("{story} {variant}: {:?}", pixel_report(&snap, &dir, Some(&mask)));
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

/// The Other models list over the composer-list story's data, light, at the golden contract.
fn open_list(host: FakeModelsHost) -> Harness<FakeModelsHost> {
    let mut h = mount_story("composer-list", host, composer::<false>, false);
    assert!(h.click(TRIGGER_KEY));
    h.settle();
    assert!(h.click(OTHER_MODELS_KEY));
    h.settle();
    h
}

/// An element's rect by key, inert or not (the trigger is inert under the open popover).
fn rect_any(h: &Harness<FakeModelsHost>, key: &str) -> [f32; 4] {
    h.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.rect).expect(key)
}

/// The text elements reading `text` inside `within`.
fn texts_in(h: &Harness<FakeModelsHost>, text: &str, within: [f32; 4]) -> Vec<rune::runtime::ElementInfo> {
    h.elements()
        .into_iter()
        .filter(|e| e.text.as_deref() == Some(text))
        .filter(|e| {
            let [x, y, w, hh] = e.rect;
            x >= within[0] && y >= within[1] && x + w <= within[0] + within[2] && y + hh <= within[1] + within[3]
        })
        .collect()
}

/// `MarkInitial`: the letter is `text-[0.62em] font-semibold leading-none` of the 14 px font it
/// inherits (8.68 px, not 0.62 of the 16 px tile), in the caller's `text-tertiary` in list rows and
/// the trigger, and in its own `text-secondary` inside the detail card's `text-tertiary` span.
#[test]
fn provider_initial_tiles_take_reacts_letter_size_and_inks() {
    let h = open_list(host_from_fixture("composer-list"));
    let look = Look::fallback(false);
    let card = h.by_key("model-detail-card").expect("detail card").info.rect;
    let popover = h.by_key("agent-model-popover").expect("popover").info.rect;
    let trigger = rect_any(&h, TRIGGER_KEY);
    let rows = [popover[0], popover[1], card[0] - popover[0] - 8.0, popover[3]];
    for (within, ink, at_least) in [(rows, look.p.text3, 4), (trigger, look.p.text3, 1), (card, look.p.text2, 1)] {
        let letters = texts_in(&h, "A", within);
        assert!(letters.len() >= at_least, "{} initial tiles in {within:?}", letters.len());
        for letter in letters {
            let style = letter.text_style.expect("letter style");
            assert!((style.size - 14.0 * 0.62).abs() < 0.01, "letter size {}", style.size);
            assert_eq!(style.weight, 600.0);
            assert!((style.line_height - style.size).abs() < 0.01, "leading-none: {}", style.line_height);
            assert_eq!(letter.text_color, Some(ink));
        }
    }
}

/// The detail card's mark sits on its line box's baseline as in React: the composer-list
/// reference draws the initial tile 19 pt below the card's top on macOS (SF Pro) and 18 pt below
/// on Linux (pinned Liberation Sans), not at the 14 pt a plain `mt-0.5` gives.
#[test]
fn the_detail_card_initial_tile_sits_on_its_line_baseline() {
    let h = open_list(host_from_fixture("composer-list"));
    let card = h.by_key("model-detail-card").expect("detail card").info.rect;
    let letter = texts_in(&h, "A", card).pop().expect("the card's initial");
    let tile_top = letter.rect[1] + letter.rect[3] / 2.0 - 8.0;
    let expected = match aiden_rune_test::golden::platform::platform() {
        aiden_rune_test::golden::GoldenPlatform::Linux => 18.0,
        _ => 19.0,
    };
    assert!(
        (tile_top - card[1] - expected).abs() <= 0.5,
        "tile {:.2} below the card's top (expected {expected})",
        tile_top - card[1]
    );
}

/// React's `PopoverContent` keeps `shadow-popover` (tailwind-merge does not drop the theme's
/// `shadow-popover` for `shadow-none`), so its transparent box casts the popover elevation around
/// the list and the detail card together: under the shorter card the content box's own edge and
/// shadow show, while inside the box, below the card, only the card's shadow falls.
#[test]
fn the_popover_content_casts_its_elevation_around_panel_and_card() {
    let mut h = open_list(host_from_fixture("composer-list"));
    let Some(snap) = h.snap() else { return };
    let popover = h.by_key("agent-model-popover").expect("popover").info.rect;
    let card = h.by_key("model-detail-card").expect("detail card").info.rect;
    let base = snap.rgba[..3].to_vec();
    let px = |x: f32, y: f32| {
        let i = ((y * 2.0) as usize * snap.width as usize + (x * 2.0) as usize) * 4;
        snap.rgba[i..i + 3].to_vec()
    };
    let x = card[0] + card[2] / 2.0;
    let bottom = popover[1] + popover[3];
    assert!(card[1] + card[3] + 6.0 < bottom, "the card is shorter than the list");
    let lum = |c: &[u8]| c.iter().map(|v| u32::from(*v)).sum::<u32>();
    assert!(lum(&px(x, bottom + 1.0)) + 9 < lum(&base), "the content box's shadow below it: {:?}", px(x, bottom + 1.0));
    let inside = px(x, bottom - 2.0);
    assert!(
        lum(&inside) + 6 >= lum(&base),
        "inside the transparent content box only the card's faint shadow falls, not the box's own: {inside:?}"
    );
}

/// `ProviderIcon` draws a provider's custom artwork before any logo or initial: in the trigger,
/// every row of that provider, and the detail card.
#[test]
fn custom_provider_artwork_draws_in_the_trigger_rows_and_detail_card() {
    let mut host = host_from_fixture("composer-list");
    host.providers[0].artwork = Some(aiden_json::json!({ "mimeType": "image/png", "dataBase64": "iVBORw0KGgo=" }));
    let pixels = rune::Pixels::new();
    pixels.set(1, 1, vec![220, 40, 80, 255]);
    host.artwork = Some(pixels);
    let h = open_list(host);
    let marks: Vec<_> = h
        .elements()
        .into_iter()
        .filter(|e| e.key.as_deref().is_some_and(|k| k.ends_with("provider-icon-custom")))
        .map(|e| e.rect)
        .collect();
    let card = h.by_key("model-detail-card").expect("detail card").info.rect;
    let trigger = rect_any(&h, TRIGGER_KEY);
    let inside = |r: [f32; 4], c: [f32; 4]| {
        r[0] >= c[0] && r[1] >= c[1] && r[0] + r[2] <= c[0] + c[2] && r[1] + r[3] <= c[1] + c[3]
    };
    assert_eq!(marks.iter().filter(|r| inside(**r, trigger)).count(), 1, "the trigger's artwork");
    assert_eq!(marks.iter().filter(|r| inside(**r, card)).count(), 1, "the card's artwork");
    assert_eq!(marks.len(), 2 + 4, "trigger, card and the 4 Acme rows: {marks:?}");
    assert!(texts_in(&h, "A", card).is_empty(), "artwork replaces the initial");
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
