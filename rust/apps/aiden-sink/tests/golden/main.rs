//! Tree, rect and pixel goldens (nextest `binary(golden)`, `cargo xtask test --profile golden`).
//!
//! Every story under every variant ({aiden light, aiden dark, monochrome dark} × {12, 14, 18}):
//! - tree: against the React `tree.json` when captured, else the checked-in Rune snapshot
//!   `rust/parity/reference/design/<story>/rune-tree.json` (rewrite with `AIDEN_UPDATE_GOLDENS=1`);
//! - rects and pixels: against `rects.json` / `reference.png` on macOS once captured by
//!   `rust/tools/reference-shots`, and against the `linux-<variant>` captures in the Linux golden
//!   container (`rust/tools/linux`, `AIDEN_GOLDEN_PLATFORM=linux`); skipped with one line elsewhere.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "goldens fail loudly")]

use aiden_rune_test::golden::{self, Rect};
use aiden_rune_test::{Harness, RENDER_SCALE, Snap};
use aiden_sink::stories::story_viewport;
use aiden_sink::{STORIES, SinkState, Variant, view};

fn mount(index: usize, variant: Variant) -> Harness<SinkState> {
    let mut h = Harness::mount_scaled(
        SinkState::new(index, variant),
        view,
        story_viewport(index),
        variant.dark(),
        RENDER_SCALE,
    );
    // The Linux container's pinned test font (no-op on macOS, where the system font is the face).
    h.install_pinned_golden_fonts();
    h.rt.set_system_reduced_motion(true);
    h.settle();
    h
}

/// Where a story's rect and pixel reference lives on this platform (`linux-<variant>` on Linux).
fn platform_reference_dir(story: &str, variant: Variant) -> std::path::PathBuf {
    let platform = golden::platform::platform();
    golden::reference_dir("design", story, &golden::platform::reference_variant(platform, &variant.name()))
}

fn snapshot_path(story: &str) -> std::path::PathBuf {
    aiden_rune_test::repo_root().join("rust/parity/reference/design").join(story).join("rune-tree.json")
}

#[test]
fn tree_goldens() {
    let update = aiden_core::EnvSnapshot::capture(["AIDEN_UPDATE_GOLDENS"]).get("AIDEN_UPDATE_GOLDENS").is_some();
    let mut failures = Vec::new();
    let mut failing: std::collections::BTreeMap<&'static str, Vec<String>> = Default::default();
    for (index, story) in STORIES.iter().enumerate() {
        let snapshot_file = snapshot_path(story.key);
        if update {
            let tree = mount(index, Variant::DEFAULT).tree();
            std::fs::create_dir_all(snapshot_file.parent().unwrap()).unwrap();
            std::fs::write(&snapshot_file, format!("{}\n", serde_json::to_string_pretty(&tree).unwrap())).unwrap();
        }
        let Ok(text) = std::fs::read_to_string(&snapshot_file) else {
            failures.push(format!("{}: no Rune snapshot; run with AIDEN_UPDATE_GOLDENS=1", story.key));
            continue;
        };
        let expected: serde_json::Value = serde_json::from_str(&text).unwrap();
        for variant in Variant::all() {
            let tree = mount(index, variant).tree();
            let dir = golden::reference_dir("design", story.key, &variant.name());
            let result = std::panic::catch_unwind(|| golden::assert_tree(&tree, &dir, &expected));
            if result.is_err() {
                failing.entry(story.key).or_default().push(variant.name());
            }
        }
    }
    assert!(failures.is_empty(), "tree goldens differ:\n{}", failures.join("\n"));
    check_divergences("tree", &failing, TREE_DIVERGENCES);
}

/// Stories whose accessibility tree (role, name, checked/selected/expanded/disabled) does not
/// yet match the React reference, with the reason. Strict, like the rect and pixel lists: a
/// burn-down, not an allowlist.
const TREE_DIVERGENCES: &[(&str, &str)] = &[
    ("radio-choice-card", "a disabled RadioChoiceCard is not reported disabled (no `disabled` prop yet)"),
    ("segmented-tabs", "a disabled Segmented reports the group disabled; Radix disables the items"),
    ("slider-progress", "a disabled Slider reports disabled; Radix's slider root does not"),
];

/// Stories whose rects or pixels do not yet match the React reference, with the reason. Strict:
/// a listed story that starts matching fails the run until it is removed from the list.
const RECT_DIVERGENCES: &[(&str, &str)] = &[
    ("callout", "case height differs from React in 9 of 9 variants"),
    ("datatable-disclosure", "case height differs from React in 9 of 9 variants"),
    ("marks", "case height differs from React in 3 of 9 variants"),
    ("radio", "case height differs from React in 9 of 9 variants"),
    ("radio-choice-card", "case height differs from React in 9 of 9 variants"),
    ("select", "case height differs from React in 9 of 9 variants"),
    (
        "settings-page",
        "the Rune sink wraps the page in a titled, padded case card; React's case is the bare SettingsPage, so every rect is offset",
    ),
    ("sidebar-rows", "case height differs from React in 3 of 9 variants"),
    ("text", "Kbd caps match in size; the text rows above them sit 1-4 pt higher in 6 of 9 variants"),
    ("textarea", "case height differs from React in 9 of 9 variants"),
];
const PIXEL_DIVERGENCES: &[(&str, &str)] = &[
    ("badge", "fills differ outside text and corners, max ΔE2000 83"),
    ("badge-compact", "fills differ outside text and corners, max ΔE2000 80"),
    ("button-sizes", "fills differ outside text and corners, max ΔE2000 96"),
    ("button-variants", "fills differ outside text and corners, max ΔE2000 83"),
    ("callout", "render size follows the rect divergence"),
    ("checkbox", "render size follows the rect divergence"),
    ("command-list", "fills differ outside text and corners, max ΔE2000 7"),
    ("context-menu", "fills differ outside text and corners, max ΔE2000 6"),
    ("datatable-disclosure", "render size follows the rect divergence"),
    ("dialog", "fills differ outside text and corners, max ΔE2000 50"),
    ("dropdown-menu", "fills differ outside text and corners, max ΔE2000 7"),
    ("empty-state-stat", "fills differ outside text and corners, max ΔE2000 80"),
    ("error-view", "fills differ outside text and corners, max ΔE2000 6"),
    ("input", "render size follows the rect divergence"),
    ("list-search", "fills differ outside text and corners, max ΔE2000 15"),
    ("marks", "render size follows the rect divergence"),
    ("popover", "fills differ outside text and corners, max ΔE2000 7"),
    ("popover-anchor", "fills differ outside text and corners, max ΔE2000 6"),
    ("radio", "render size follows the rect divergence"),
    ("radio-choice-card", "render size follows the rect divergence"),
    ("segmented-tabs", "fills differ outside text and corners, max ΔE2000 80"),
    ("select", "render size follows the rect divergence"),
    ("settings-page", "render size follows the rect divergence"),
    ("sidebar-rows", "render size follows the rect divergence"),
    ("slider-progress", "render size follows the rect divergence"),
    ("status", "fills differ outside text and corners, max ΔE2000 8"),
    ("switch", "fills differ outside text and corners, max ΔE2000 12"),
    ("text", "render size follows the rect divergence"),
    ("textarea", "render size follows the rect divergence"),
    ("toasts", "fills differ outside text and corners, max ΔE2000 7"),
    ("tooltip-hint-hovercard", "fills differ outside text and corners, max ΔE2000 19"),
];

fn check_divergences(
    kind: &str,
    failing: &std::collections::BTreeMap<&'static str, Vec<String>>,
    known: &[(&str, &str)],
) {
    let mut problems = Vec::new();
    for (story, details) in failing {
        if !known.iter().any(|(k, _)| k == story) {
            problems.push(format!("{story} ({kind}) differs: {}", details.join("; ")));
        }
    }
    // The divergence lists record the macOS oracle: a story the Linux references happen to match
    // is not a reason to edit them, so only macOS checks that every entry still diverges.
    let oracle = golden::platform::platform() == golden::GoldenPlatform::MacOs;
    for (story, _) in known.iter().filter(|_| oracle) {
        if !failing.contains_key(story) {
            problems.push(format!("{story} now matches its {kind} reference: remove it from the divergence list"));
        }
    }
    assert!(problems.is_empty(), "{kind} goldens:\n{}", problems.join("\n"));
}

#[test]
fn rect_goldens() {
    if !aiden_rune_test::pixel_goldens_enabled("rect") {
        return;
    }
    let mut failing: std::collections::BTreeMap<&'static str, Vec<String>> = Default::default();
    for (index, story) in STORIES.iter().enumerate().filter(|(_, s)| !s.rune_only) {
        for variant in Variant::all() {
            let dir = platform_reference_dir(story.key, variant);
            let Some(text) = golden::read_reference(&dir, "rects.json") else { continue };
            let reference: serde_json::Value = serde_json::from_str(&text).unwrap();
            let h = mount(index, variant);
            let case = h.by_key("case").expect("case card").info.rect;
            for (key, expected) in reference.as_object().unwrap() {
                let Some(node) = h.by_key(key) else {
                    failing.entry(story.key).or_default().push(format!("{}: {key} missing", variant.name()));
                    continue;
                };
                let r = node.info.rect;
                // Relative to the case card, as the reference shots record them.
                let actual = Rect { x: r[0] - case[0], y: r[1] - case[1], w: r[2], h: r[3] };
                let f = |k: &str| expected.get(k).and_then(serde_json::Value::as_f64).unwrap_or(f64::NAN) as f32;
                let want = Rect { x: f("x"), y: f("y"), w: f("width"), h: f("height") };
                if !golden::rects_match(actual, want, key.ends_with("title")) {
                    failing
                        .entry(story.key)
                        .or_default()
                        .push(format!("{}: {key} rune {actual:?} react {want:?}", variant.name()));
                }
            }
        }
    }
    check_divergences("rect", &failing, RECT_DIVERGENCES);
}

#[test]
fn pixel_goldens() {
    if !aiden_rune_test::pixel_goldens_enabled("pixel") {
        return;
    }
    let mut failing: std::collections::BTreeMap<&'static str, Vec<String>> = Default::default();
    for (index, story) in STORIES.iter().enumerate().filter(|(_, s)| !s.rune_only) {
        for variant in Variant::all() {
            let dir = platform_reference_dir(story.key, variant);
            if !dir.join("reference.png").exists() {
                continue;
            }
            let mut h = mount(index, variant);
            let case = h.by_key("case").expect("case card").info.rect;
            // Text is excluded from the ΔE check (fonts rasterise differently), and so are rounded
            // corners until Rune's continuous corners are confirmed against the CSS squircle (R2).
            // SSIM still sees both.
            let mut masked: Vec<[f32; 4]> = Vec::new();
            for e in h.elements() {
                let [x, y, w, hh] = [e.rect[0] - case[0], e.rect[1] - case[1], e.rect[2], e.rect[3]];
                if e.text.is_some() {
                    masked.push([x, y, w, hh]);
                }
                let r = e.radius.min(w / 2.0).min(hh / 2.0);
                if r > 0.0 && e.fill.a > 0.0 {
                    masked.extend([
                        [x, y, r, r],
                        [x + w - r, y, r, r],
                        [x, y + hh - r, r, r],
                        [x + w - r, y + hh - r, r, r],
                    ]);
                }
            }
            let Some(full) = h.snap() else { return };
            let image = aiden_sink::snap::Image { width: full.width, height: full.height, rgba: full.rgba }
                .crop(case, RENDER_SCALE);
            let mask = golden::rect_mask(&masked, image.width, image.height, RENDER_SCALE);
            let snap = Snap { width: image.width, height: image.height, rgba: image.rgba };
            match golden::pixel_report(&snap, &dir, Some(&mask)) {
                Some(Ok(report)) if report.passes() => {}
                Some(Ok(report)) => {
                    failing.entry(story.key).or_default().push(format!("{}: {report:?}", variant.name()))
                }
                Some(Err(err)) => failing.entry(story.key).or_default().push(format!("{}: {err}", variant.name())),
                None => {}
            }
        }
    }
    check_divergences("pixel", &failing, PIXEL_DIVERGENCES);
}

/// The sink renders every story offscreen (the `--snap` path) without panicking.
#[test]
fn every_story_renders_offscreen() {
    for (index, story) in STORIES.iter().enumerate() {
        let mut rt = aiden_sink::snap::mount(index, Variant::DEFAULT);
        aiden_sink::snap::settle(&mut rt);
        assert!(aiden_sink::snap::rect_of(&rt, "case").is_some(), "{} has a case card", story.key);
        match aiden_sink::snap::render(&mut rt, story_viewport(index)) {
            Some(image) => assert_eq!(image.rgba.len() as u32, image.width * image.height * 4),
            None => {
                println!("aiden-sink: no GPU adapter; offscreen render skipped");
                return;
            }
        }
    }
}
