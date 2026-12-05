//! Tree, rect and pixel goldens (nextest `binary(golden)`, `cargo xtask test --profile golden`).
//!
//! Each story renders the Settings shell light and dark at 1280×900. The accessibility tree is
//! checked against the React `tree.json` under `rust/parity/reference/settings/<story>/<variant>/`
//! once captured, and against the Rust-owned `rune-tree.json` beside it until then
//! (`AIDEN_BLESS_GOLDENS=1` writes a missing one). Pixels would compare to a React
//! `reference.png` on macOS, but none is captured for this shard yet (see
//! [`every_story_has_a_react_pixel_reference`]; Appearance has only `react.png`, a tree-capture
//! by-product), so visual parity is unverified; `AIDEN_SNAP_DIR` writes each render there as
//! `w2-settings-<story>-<variant>.png`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing elements")]

use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_rune_test::Harness;
use aiden_rune_test::golden::{assert_pixels, assert_tree, reference_dir};
use aiden_settings_core::SettingsSection;
use rune::{Cx, El};

const SHARD: &str = "settings";
const VIEWPORT: (f32, f32) = (1280.0, 900.0);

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
            snap.write_png(&std::path::Path::new(out).join(format!("w2-settings-{story}-{}.png", variant(dark))))
                .unwrap();
        }
        assert_pixels(&snap, &dir, None);
    }
}

fn shell(s: &FakeSettingsHost, cx: &mut Cx<FakeSettingsHost>) -> El {
    aiden_feature_settings::view(s, cx)
}

fn each(story: &str, section: SettingsSection, prepare: impl Fn(&mut FakeSettingsHost)) {
    for dark in [false, true] {
        let mut host = FakeSettingsHost::new(section);
        host.dark = dark;
        prepare(&mut host);
        let mut h = Harness::mount(host, shell, VIEWPORT, dark);
        h.settle();
        check(&mut h, story, dark);
    }
}

#[test]
fn appearance() {
    each("appearance", SettingsSection::Appearance, |_| {});
}

#[test]
fn approvals() {
    each("approvals", SettingsSection::Approvals, |_| {});
}

#[test]
fn approvals_what_changed() {
    each("approvals-what-changed", SettingsSection::Approvals, |host| {
        let settings =
            aiden_json::Value::from(serde_json::json!({ "approvalMode": "ask", "approvalModeOrigin": "upgrade" }));
        host.set_stored(settings.as_object().cloned().unwrap_or_default());
    });
}

#[test]
fn shortcuts() {
    each("shortcuts", SettingsSection::Shortcut, |_| {});
}

#[test]
fn about() {
    each("about", SettingsSection::About, |_| {});
}

#[test]
fn search_no_match() {
    for dark in [false, true] {
        let mut host = FakeSettingsHost::new(SettingsSection::About);
        host.dark = dark;
        host.ui.search = rune::TextEdit::new("zzzz");
        let mut h = Harness::mount(host, shell, VIEWPORT, dark);
        h.settle();
        check(&mut h, "search-no-match", dark);
    }
}

/// React rows the Rust Appearance page leaves out on purpose (settings.md, v0.1 Appearance), each
/// with its milestone. Nothing else may differ.
const APPEARANCE_DEFERRED: [(&str, &str); 7] = [
    ("Open chat links in", "M2: links anchor content (LinksSettings)"),
    ("Inline visuals", "v0.3: inline visuals"),
    ("Quick Chat", "v0.2: Quick Chat"),
    ("Default chat mode", "v0.2: Quick Chat"),
    ("Default Quick Chat mode", "v0.2: Quick Chat"),
    ("Keep mini-modal open when clicking outside", "v0.2: Quick Chat"),
    ("Inbox (Beta)", "v0.2: Inbox view"),
];

/// The Appearance page alone, against the React `AppearanceSettings` tree captured by
/// `rust/tools/ts-fixtures/settings/capture-appearance.mjs`: role, name and compared states of
/// every named node, in order, after dropping the [`APPEARANCE_DEFERRED`] rows from the React
/// side only.
#[test]
fn appearance_page() {
    use aiden_rune_test::golden::{aria_map, flatten_reference, flatten_rune};
    type Row = (String, String, Vec<String>);
    fn page(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        let look = aiden_feature_settings::Look::fallback(s.dark);
        rune::col()
            .w(760.0)
            .px(20.0)
            .py(24.0)
            .fill(look.p.background)
            .child(aiden_feature_settings::appearance::page(s, &look))
    }
    let env = aiden_core::EnvSnapshot::capture(["AIDEN_SNAP_DIR"]);
    for dark in [false, true] {
        let mut host = FakeSettingsHost::new(SettingsSection::Appearance);
        host.dark = dark;
        host.system_dark = dark;
        let mut h = Harness::mount(host, page, (760.0, 2600.0), dark);
        h.settle();
        let dir = reference_dir(SHARD, "appearance-page", variant(dark));
        let reference: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("tree.json")).unwrap()).unwrap();
        let react: Vec<Row> = flatten_reference(&reference)
            .into_iter()
            .filter(|n| !n.name.is_empty() && !APPEARANCE_DEFERRED.iter().any(|(name, _)| *name == n.name))
            .map(|n| {
                let states =
                    n.states.into_iter().filter(|s| aria_map::COMPARED_RUNE_STATES.contains(&s.as_str())).collect();
                (n.role, n.name, states)
            })
            .collect();
        let rune: Vec<Row> = flatten_rune(&h.tree())
            .into_iter()
            .filter(|n| !n.name.is_empty() && aria_map::compared_rune_role(&n.role))
            .map(|n| (n.role, n.name, n.states))
            .collect();
        pretty_assertions::assert_eq!(rune, react, "Appearance tree differs from {}", dir.display());
        if let (Some(snap), Some(out)) = (h.snap(), env.get("AIDEN_SNAP_DIR")) {
            snap.write_png(
                &std::path::Path::new(out).join(format!("w2-settings-appearance-page-{}.png", variant(dark))),
            )
            .unwrap();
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
