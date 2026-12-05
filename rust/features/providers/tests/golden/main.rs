//! Tree, rect and pixel goldens (nextest `binary(golden)`, `cargo xtask test --profile golden`).
//!
//! Each story renders light and dark. The accessibility tree is checked against the React
//! `tree.json` under `rust/parity/reference/models-ui/<story>/<variant>/` once captured, and
//! against the Rust-owned `rune-tree.json` beside it until then (`AIDEN_BLESS_GOLDENS=1` writes
//! a missing one). Pixels would compare to a React `reference.png` on macOS, but none is captured
//! for `models-ui` yet (the models golden suite's ignored `every_story_has_a_react_pixel_reference`
//! lists the gap), so visual parity is unverified; `AIDEN_SNAP_DIR` writes each render there as
//! `w2-models-ui-<story>-<variant>.png`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing elements")]

use aiden_feature_providers::Look;
use aiden_feature_providers::fake::{FakeProvidersHost, builtin, provider};
use aiden_feature_providers::page::{ADVANCED_KEY, CONNECT_KEY};
use aiden_feature_providers::{Runtime, dialogs, providers_overlays, providers_page};
use aiden_json::json;
use aiden_rune_test::Harness;
use aiden_rune_test::golden::{assert_pixels, assert_tree, reference_dir};
use rune::{Cx, El};

const SHARD: &str = "models-ui";
const VIEWPORT: (f32, f32) = (900.0, 720.0);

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

fn view<const DARK: bool>(s: &FakeProvidersHost, _: &mut Cx<FakeProvidersHost>) -> El {
    let look = Look::fallback(DARK);
    let mut root = rune::el().w_full().h_full().fill(look.p.window_base).child(
        rune::col().w_full().h_full().padding(32.0).scroll(rune::ScrollSpec::default()).child(providers_page(s, &look)),
    );
    for overlay in providers_overlays(s, &look) {
        root = root.child(overlay);
    }
    root
}

fn anthropic() -> aiden_provider_prefs::types::Provider {
    let mut p = builtin("anthropic", "Anthropic", &["claude-fixture"], false);
    p.auth_methods = Some(json!([{ "type": "api_key", "canLogin": true, "label": "API key" }]));
    p
}

fn connected() -> Vec<aiden_provider_prefs::types::Provider> {
    let mut openai = builtin("openai", "OpenAI", &["gpt-fixture"], true);
    openai.auth_methods = Some(json!([{ "type": "api_key", "canLogin": true, "label": "API key" }]));
    let mut studio =
        provider("custom:lmstudio", "LM Studio (local)", "http://127.0.0.1:1234/v1", &["qwen-coder"], false, false);
    studio.deployment = Some("local".into());
    vec![openai, anthropic(), studio]
}

fn mount(mut host: FakeProvidersHost, dark: bool) -> Harness<FakeProvidersHost> {
    host.viewport = VIEWPORT;
    let mut h = Harness::mount(host, if dark { view::<true> } else { view::<false> }, VIEWPORT, dark);
    h.settle();
    h
}

fn each(story: &str, run: impl Fn(bool) -> Harness<FakeProvidersHost>) {
    for dark in [false, true] {
        let mut h = run(dark);
        check(&mut h, story, dark);
    }
}

#[test]
fn page_empty() {
    each("providers-empty", |dark| mount(FakeProvidersHost::with_providers(vec![anthropic()]), dark));
}

#[test]
fn page_with_connections() {
    each("providers-connections", |dark| mount(FakeProvidersHost::with_providers(connected()), dark));
}

#[test]
fn page_advanced_open() {
    each("providers-advanced", |dark| {
        let mut h = mount(FakeProvidersHost::with_providers(connected()), dark);
        assert!(h.click(ADVANCED_KEY));
        h.settle();
        h
    });
}

#[test]
fn connection_chooser() {
    each("providers-chooser", |dark| {
        let mut h = mount(FakeProvidersHost::with_providers(vec![anthropic()]), dark);
        assert!(h.click(CONNECT_KEY));
        h.settle();
        h
    });
}

#[test]
fn key_dialog() {
    each("providers-key-dialog", |dark| {
        let mut h = mount(FakeProvidersHost::with_providers(vec![anthropic()]), dark);
        h.update(|s, tx| dialogs::choose_builtin(s, &anthropic(), Some("api_key"), tx));
        h.settle();
        h
    });
}

#[test]
fn local_dialog() {
    each("providers-local-dialog", |dark| {
        let mut h = mount(FakeProvidersHost::default(), dark);
        h.update(|s, tx| dialogs::open_local(s, Runtime::LmStudio, tx));
        h.settle();
        h
    });
}

#[test]
fn builtin_setup_dialog() {
    each("providers-builtin-dialog", |dark| {
        let mut h = mount(FakeProvidersHost::default(), dark);
        let mistral = builtin("mistral", "Mistral", &["mistral-fixture"], false);
        h.update(|s, tx| dialogs::open_builtin_setup(s, &mistral, Some("api_key"), tx));
        h.settle();
        h
    });
}

#[test]
fn custom_endpoint_editor() {
    each("providers-editor", |dark| {
        let mut h = mount(FakeProvidersHost::default(), dark);
        h.update(|s, tx| dialogs::open_custom_editor(s, None, tx));
        h.settle();
        h
    });
}

#[test]
fn remove_dialog() {
    each("providers-remove-dialog", |dark| {
        let list = connected();
        let mut h = mount(FakeProvidersHost::with_providers(list.clone()), dark);
        h.update(|s, tx| dialogs::open_remove(s, list[2].clone(), tx));
        h.settle();
        h
    });
}
