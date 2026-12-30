//! The one comparator (master plan 5.4–5.6): accessibility trees against the React `tree.json`
//! through [`aria_map`], rects within 0.5 px (text widths 1 px) and pixels within ΔE2000 ≤ 2
//! outside text with SSIM ≥ 0.985 overall. Pixel and rect goldens run on macOS only in v0.1.

mod accepted;
pub mod aria_map;
pub mod contract;
mod pixels;
pub mod platform;
pub mod story;

use std::path::{Path, PathBuf};

pub use contract::{RenderContract, Scheme, base, variant_for, variant_name};
pub use pixels::{PixelReport, compare_pixels, delta_e2000, ssim};
pub use platform::{
    GoldenPlatform, PLATFORM_ENV, PinnedFonts, pinned_fonts, platform, platform_for, reference_variant,
};
pub use story::{
    CASE_SELECTOR, MAX_MANIFEST_MASK_SHARE, ManifestCase, ManifestMask, ManifestRect, ManifestRune, StoryManifest,
    StoryWindow, assert_story, corner_squares, crop, fixture_path, manifest_path, masked_share, parse_size, rune_masks,
    story_fixture,
};

/// Where a story's React reference lives: `rust/parity/reference/<shard>/<story>/<variant>/`.
pub fn reference_dir(shard: &str, story: &str, variant: &str) -> PathBuf {
    crate::repo_root().join("rust/parity/reference").join(shard).join(story).join(variant)
}

/// Where [`assert_story`] looks for a story's React reference: the testing crate's own
/// `tests/golden/reference/<story>/<variant>/` when that folder has the variant, else
/// [`reference_dir`]. A crate keeps its own set for the stories whose design changed after
/// `rust/parity/reference` was captured; both come from `rust/tools/reference-shots`.
pub fn story_reference_dir(shard: &str, story: &str, variant: &str) -> PathBuf {
    let own = crate_golden_dir().join("reference").join(story).join(variant);
    if own.is_dir() { own } else { reference_dir(shard, story, variant) }
}

/// `tests/golden` of the crate whose test is running (cargo sets `CARGO_MANIFEST_DIR`).
fn crate_golden_dir() -> PathBuf {
    let runtime = aiden_core::EnvSnapshot::capture(["CARGO_MANIFEST_DIR"]);
    PathBuf::from(runtime.get("CARGO_MANIFEST_DIR").unwrap_or(env!("CARGO_MANIFEST_DIR"))).join("tests/golden")
}

/// The reviewed differences of `story` in the crate whose test is running.
fn story_accepted(story: &str) -> accepted::Accepted {
    let update = aiden_core::EnvSnapshot::capture(["AIDEN_UPDATE_GOLDENS"]).get("AIDEN_UPDATE_GOLDENS").is_some();
    accepted::Accepted::load(crate_golden_dir().join("accepted").join(story), update)
}

/// A normalised accessibility node: `{role, name, states, children}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeNode {
    pub role: String,
    pub name: String,
    pub states: Vec<String>,
}

/// Flattens a `{role, name, states, children}` tree to its named, mapped nodes in order.
pub fn flatten_reference(tree: &serde_json::Value) -> Vec<TreeNode> {
    let mut out = Vec::new();
    fn walk(v: &serde_json::Value, out: &mut Vec<TreeNode>) {
        let role = v.get("role").and_then(|r| r.as_str()).unwrap_or("");
        if let Some(mapped) = aria_map::rune_role(role) {
            let mut states: Vec<String> = v
                .get("states")
                .and_then(|s| s.as_array())
                .map(|a| {
                    a.iter().filter_map(|s| s.as_str()).filter_map(aria_map::rune_state).map(str::to_owned).collect()
                })
                .unwrap_or_default();
            states.sort();
            out.push(TreeNode {
                role: mapped.to_owned(),
                name: v.get("name").and_then(|n| n.as_str()).unwrap_or("").to_owned(),
                states,
            });
        }
        if let Some(children) = v.get("children").and_then(|c| c.as_array()) {
            for c in children {
                walk(c, out);
            }
        }
    }
    walk(tree, &mut out);
    out
}

/// Flattens the harness tree (`Harness::tree`).
pub fn flatten_rune(tree: &serde_json::Value) -> Vec<TreeNode> {
    tree.as_array()
        .map(|nodes| {
            nodes
                .iter()
                .map(|n| TreeNode {
                    role: n.get("role").and_then(|r| r.as_str()).unwrap_or("").to_owned(),
                    name: n.get("name").and_then(|r| r.as_str()).unwrap_or("").to_owned(),
                    states: {
                        let mut s: Vec<String> = n
                            .get("states")
                            .and_then(|s| s.as_array())
                            .into_iter()
                            .flatten()
                            .filter_map(|s| s.as_str())
                            .filter(|s| aria_map::COMPARED_RUNE_STATES.contains(s))
                            .map(str::to_owned)
                            .collect();
                        s.sort();
                        s
                    },
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Reads a reference file, or `None` when the reference has not been captured yet.
pub fn read_reference(dir: &Path, file: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(file)).ok()
}

/// Asserts the Rune tree matches the React reference by role, name and the compared states
/// (checked, selected, expanded, disabled), in order. Roles that have no Rune counterpart
/// (`aria_map::rune_role` is `None`) are skipped on both sides; React states are mapped through
/// [`aria_map::rune_state`] and kept only when they are among
/// [`aria_map::COMPARED_RUNE_STATES`]. When the reference has not been captured, compares
/// against the Rust-owned snapshot next to the test (`expected`) instead, so behaviour still
/// regresses loudly.
pub fn assert_tree(actual: &serde_json::Value, reference_dir: &Path, expected: &serde_json::Value) {
    type Row = (String, String, Vec<String>);
    let rune: Vec<Row> = flatten_rune(actual).into_iter().map(|n| (n.role, n.name, n.states)).collect();
    match read_reference(reference_dir, "tree.json").and_then(|t| serde_json::from_str(&t).ok()) {
        Some(reference) => {
            let react: Vec<Row> = flatten_reference(&reference)
                .into_iter()
                .filter(|n| !n.name.is_empty())
                .map(|n| {
                    let states =
                        n.states.into_iter().filter(|s| aria_map::COMPARED_RUNE_STATES.contains(&s.as_str())).collect();
                    (n.role, n.name, states)
                })
                .collect();
            let named: Vec<Row> =
                rune.into_iter().filter(|(r, n, _)| !n.is_empty() && aria_map::compared_rune_role(r)).collect();
            assert_eq!(named, react, "accessibility tree differs from {}", reference_dir.display());
        }
        None => {
            let snapshot: Vec<Row> = flatten_rune(expected).into_iter().map(|n| (n.role, n.name, n.states)).collect();
            assert_eq!(rune, snapshot, "accessibility tree differs from the Rust snapshot");
        }
    }
}

/// One keyed rect in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Rect tolerance: 0.5 px, widths of text-bearing boxes 1 px.
pub fn rects_match(actual: Rect, expected: Rect, text: bool) -> bool {
    let w_tol = if text { 1.0 } else { 0.5 };
    (actual.x - expected.x).abs() <= 0.5
        && (actual.y - expected.y).abs() <= 0.5
        && (actual.w - expected.w).abs() <= w_tol
        && (actual.h - expected.h).abs() <= 0.5
}

/// Asserts every `(key, rect, is_text)` matches `rects.json` (`{key: {x, y, width, height}}`).
/// Skips with one printed line off macOS or before the reference exists.
pub fn assert_rects(actual: &[(&str, Rect, bool)], reference_dir: &Path) {
    if !crate::pixel_goldens_enabled("rect") {
        return;
    }
    let Some(text) = read_reference(reference_dir, "rects.json") else {
        println!(
            "aiden-rune-test: no rects.json under {}; capture with rust/tools/reference-shots",
            reference_dir.display()
        );
        return;
    };
    let Ok(reference) = serde_json::from_str::<serde_json::Value>(&text) else {
        panic!("malformed rects.json under {}", reference_dir.display());
    };
    let mut failures = Vec::new();
    for (key, rect, is_text) in actual {
        let Some(r) = reference.get(*key) else {
            failures.push(format!("{key}: missing from reference"));
            continue;
        };
        let f = |k: &str| r.get(k).and_then(serde_json::Value::as_f64).unwrap_or(f64::NAN) as f32;
        let expected = Rect { x: f("x"), y: f("y"), w: f("width"), h: f("height") };
        if !rects_match(*rect, expected, *is_text) {
            failures.push(format!("{key}: rune {rect:?} vs react {expected:?}"));
        }
    }
    assert!(failures.is_empty(), "rect goldens differ:\n{}", failures.join("\n"));
}

/// A pixel mask over `width`×`height` covering `rects` (points, scaled by `scale`), grown by one
/// device pixel: text boxes and squircle corners are excluded from the ΔE check.
pub fn rect_mask(rects: &[[f32; 4]], width: u32, height: u32, scale: f32) -> Vec<bool> {
    let mut mask = vec![false; (width * height) as usize];
    for r in rects {
        let x0 = ((r[0] * scale).floor() - 1.0).max(0.0) as u32;
        let y0 = ((r[1] * scale).floor() - 1.0).max(0.0) as u32;
        let x1 = (((r[0] + r[2]) * scale).ceil() + 1.0).max(0.0) as u32;
        let y1 = (((r[1] + r[3]) * scale).ceil() + 1.0).max(0.0) as u32;
        for y in y0..y1.min(height) {
            for x in x0..x1.min(width) {
                mask[(y * width + x) as usize] = true;
            }
        }
    }
    mask
}

/// The pixel comparison of a render against `reference.png`, or `None` before capture.
pub fn pixel_report(
    actual: &crate::Snap,
    reference_dir: &Path,
    mask: Option<&[bool]>,
) -> Option<Result<PixelReport, String>> {
    compare_with_file(actual, &reference_dir.join("reference.png"), mask)
}

/// [`pixel_report`] against the picture at `path`.
fn compare_with_file(actual: &crate::Snap, path: &Path, mask: Option<&[bool]>) -> Option<Result<PixelReport, String>> {
    let reference = image::open(path).ok()?.to_rgba8();
    if (reference.width(), reference.height()) != (actual.width, actual.height) {
        return Some(Err(format!(
            "size {}x{} vs reference {}x{}",
            actual.width,
            actual.height,
            reference.width(),
            reference.height()
        )));
    }
    Some(Ok(compare_pixels(&actual.rgba, reference.as_raw(), actual.width, actual.height, mask)))
}

/// Where a render fails its pixel golden, as an image the size of `actual`: pixels over ΔE2000 2
/// outside `mask` red, masked pixels pale lavender, the rest the reference. A debugging aid for
/// golden work (write it with [`crate::Snap::write_png`] next to the render); `None` before
/// capture or when the sizes differ.
pub fn over_map(actual: &crate::Snap, reference_dir: &Path, mask: Option<&[bool]>) -> Option<crate::Snap> {
    let reference = image::open(reference_dir.join("reference.png")).ok()?.to_rgba8();
    if (reference.width(), reference.height()) != (actual.width, actual.height) {
        return None;
    }
    let mut rgba = Vec::with_capacity(actual.rgba.len());
    for (i, (a, e)) in actual.rgba.as_chunks::<4>().0.iter().zip(reference.as_raw().as_chunks::<4>().0).enumerate() {
        let px = if mask.is_some_and(|m| m.get(i).copied().unwrap_or(false)) {
            [230, 230, 255, 255]
        } else if delta_e2000([a[0], a[1], a[2]], [e[0], e[1], e[2]]) > 2.0 {
            [255, 0, 0, 255]
        } else {
            [e[0], e[1], e[2], 255]
        };
        rgba.extend_from_slice(&px);
    }
    Some(crate::Snap { width: actual.width, height: actual.height, rgba })
}

/// Asserts a render matches `reference.png` under the pixel tolerances; `text_mask` marks pixels
/// excluded from the ΔE check (text and squircle corners). Skips off macOS or before capture.
pub fn assert_pixels(actual: &crate::Snap, reference_dir: &Path, text_mask: Option<&[bool]>) {
    if !crate::pixel_goldens_enabled("pixel") {
        return;
    }
    let path = reference_dir.join("reference.png");
    let Ok(reference) = image::open(&path) else {
        println!(
            "aiden-rune-test: no reference.png under {}; capture with rust/tools/reference-shots",
            reference_dir.display()
        );
        return;
    };
    let reference = reference.to_rgba8();
    assert_eq!(
        (reference.width(), reference.height()),
        (actual.width, actual.height),
        "render size differs from {}",
        path.display()
    );
    let report = compare_pixels(&actual.rgba, reference.as_raw(), actual.width, actual.height, text_mask);
    assert!(report.passes(), "pixel golden differs from {}: {report:?}", path.display());
}

/// [`assert_tree`] for a whole-window scene, with the tree rows its `accepted.json` names.
pub fn assert_scene_tree(actual: serde_json::Value, scene: &str, reference_dir: &Path, expected: &serde_json::Value) {
    let react = read_reference(reference_dir, "tree.json").and_then(|text| serde_json::from_str(&text).ok());
    let tree = match react {
        Some(react) => story_accepted(scene)
            .tree(actual, &flatten_reference(&react))
            .unwrap_or_else(|e| panic!("accessibility tree for {scene}: {e}")),
        None => actual,
    };
    assert_tree(&tree, reference_dir, expected);
}

/// [`assert_pixels`] for a whole-window scene with [`assert_story`]'s two additions: the crate's
/// own captures ([`story_reference_dir`]) and its reviewed pictures (`accepted.rs`).
pub fn assert_scene_pixels(actual: &crate::Snap, shard: &str, scene: &str, variant: &str, mask: &[bool]) {
    if !crate::pixel_goldens_enabled("pixel") {
        return;
    }
    let dir = story_reference_dir(shard, scene, variant);
    let report = pixel_report(actual, &dir, Some(mask))
        .unwrap_or_else(|| panic!("pixel golden for {shard}/{scene} needs reference.png under {}", dir.display()));
    let none = vec![false; mask.len()];
    if let Err(e) = story_accepted(scene).picture(variant, actual, &dir.join("reference.png"), &report, &none) {
        panic!("pixel golden for {shard}/{scene} ({variant}): {e}");
    }
}
