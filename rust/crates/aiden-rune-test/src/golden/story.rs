//! Story manifests and the whole-story comparison (master plan 5.3–5.6).
//!
//! A reference shot is described by `rust/tools/reference-shots/stories/<shard>/<story>.golden.json`:
//! the story name, the Rune story that renders it, the window sizes it is captured at, the case
//! selector, and the keyed rects both sides compare. [`assert_story`] reads that manifest, the
//! story's data (`rust/parity/fixtures/<shard>/stories/<story>.json`), and the React reference
//! under `rust/parity/reference/<shard>/<story>/<variant>/`, then checks the tree, the rects and
//! the pixels. A crate that keeps newer captures of its own (`tests/golden/reference/<story>/`)
//! is compared with those, and reviewed differences live in `tests/golden/accepted/<story>/`
//! (see `accepted.rs`).
//!
//! The tree oracle is the React `tree.json`; the Rust-owned `rune-tree.json` is only a regression
//! snapshot used until the reference is captured (`rune_tree_fallback`). Rects are ±0.5 px (text
//! widths ±1 px), relative to the case. Pixels are ΔE2000 ≤ 2 outside text, rounded corners and
//! manifest masks, with SSIM ≥ 0.985 over every pixel.
//!
//! A wave-2 golden (one test per story and variant):
//!
//! ```ignore
//! let manifest = StoryManifest::load("composer-view", "composer-empty");
//! let fixture = story_fixture("composer-view", "composer-empty");
//! for window in manifest.windows() {
//!     for dark in [false, true] {
//!         let mut h = Harness::mount_golden(state_from(&fixture), view, window.viewport, dark);
//!         assert_story(&mut h, "composer-view", "composer-empty", &window.variant(dark), false);
//!     }
//! }
//! ```
//!
//! Off macOS the pixel and rect checks print one line and stop; the contract and tree checks
//! always run.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Deserialize;

use crate::RENDER_SCALE;
use crate::golden::{Rect, assert_tree, read_reference, rect_mask};
use crate::{Harness, Snap};

/// Where a story's manifest lives:
/// `rust/tools/reference-shots/stories/<shard>/<story>.golden.json`.
pub fn manifest_path(shard: &str, story: &str) -> PathBuf {
    crate::repo_root().join("rust/tools/reference-shots/stories").join(shard).join(format!("{story}.golden.json"))
}

/// Where both renderers read a story's data: `rust/parity/fixtures/<shard>/stories/<story>.json`.
pub fn fixture_path(shard: &str, story: &str) -> PathBuf {
    crate::repo_root().join("rust/parity/fixtures").join(shard).join("stories").join(format!("{story}.json"))
}

/// The Rune side a manifest names: its story id and, optionally, the Rust test that consumes it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ManifestRune {
    pub story: String,
    #[serde(default)]
    pub test: Option<String>,
}

/// The manifest's case: the element the reference shot captures, by CSS selector or by title.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ManifestCase {
    #[serde(default)]
    pub selector: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    /// The element whose subtree is `tree.json`, when it is not the case itself.
    #[serde(default)]
    pub tree: Option<String>,
}

/// The selector of the case rect: the captured element itself. Every manifest has exactly one
/// rect with it (by convention keyed `case`); see [`assert_story`] for how it maps to Rune.
pub const CASE_SELECTOR: &str = ":scope";

/// One keyed rect: the React selector and the Rune key it maps to.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ManifestRect {
    pub selector: String,
    pub rune: String,
    /// A text-bearing box: its width is allowed ±1 px instead of ±0.5 px, and its pixels are
    /// masked out of the ΔE check.
    #[serde(default)]
    pub text: bool,
    /// `document`: React looks the selector up in the whole document (portaled popovers and
    /// dialogs) instead of inside the case. The rect is still relative to the case.
    #[serde(default)]
    pub scope: Option<String>,
}

/// One extra pixel mask: a Rune element's rect, or an explicit `[x, y, w, h]` in points.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ManifestMask {
    #[serde(default)]
    pub selector: Option<String>,
    #[serde(default)]
    pub rune: Option<String>,
    #[serde(default)]
    pub rect: Option<[f32; 4]>,
}

/// `stories/<shard>/<story>.golden.json`: one React reference shot and how to compare it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct StoryManifest {
    pub story: String,
    pub rune: ManifestRune,
    /// The route the React memory router opens (default `/`).
    #[serde(default)]
    pub path: Option<String>,
    /// The window sizes it is captured at (`1280x800`); each is a variant with a `-<W>x<H>`
    /// suffix ([`variant_name`](crate::golden::variant_name)).
    #[serde(default, deserialize_with = "sizes")]
    pub sizes: Vec<(u32, u32)>,
    /// The one window the story renders in (`"900x720"`), without a variant suffix. Exclusive
    /// with `sizes`; without either the story renders in the contract viewport.
    #[serde(default, deserialize_with = "opt_size")]
    pub viewport: Option<(u32, u32)>,
    /// `"keep"` leaves the React pointer where the last step put it (a hover state the Rust
    /// golden sets too); by default it is parked in the window's bottom-right corner.
    #[serde(default)]
    pub pointer: Option<String>,
    pub case: ManifestCase,
    #[serde(default)]
    pub rects: BTreeMap<String, ManifestRect>,
    /// Extra masks for shapes the manifest rects don't name (vibrancy, native controls).
    #[serde(default)]
    pub masks: BTreeMap<String, ManifestMask>,
}

/// `[sizes] <width>x<height>` (CSS px).
fn sizes<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<(u32, u32)>, D::Error> {
    let raw: Vec<String> = Vec::deserialize(deserializer)?;
    raw.iter()
        .map(|s| parse_size(s).ok_or_else(|| serde::de::Error::custom(format!("size {s:?} is not <width>x<height>"))))
        .collect()
}

/// An optional `<width>x<height>` (CSS px).
fn opt_size<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<(u32, u32)>, D::Error> {
    let raw: Option<String> = Option::deserialize(deserializer)?;
    raw.map(|s| {
        parse_size(&s).ok_or_else(|| serde::de::Error::custom(format!("viewport {s:?} is not <width>x<height>")))
    })
    .transpose()
}

/// `1280x800` -> `(1280, 800)`.
pub fn parse_size(size: &str) -> Option<(u32, u32)> {
    let (w, h) = size.split_once('x')?;
    let (w, h) = (w.parse::<u32>().ok()?, h.parse::<u32>().ok()?);
    (w > 0 && h > 0).then_some((w, h))
}

impl StoryManifest {
    /// Parses and validates a manifest. `selector`/`title` and `rune`/`rect` alternatives are
    /// checked here so a typo fails at parse time, not by silently comparing less.
    pub fn parse(text: &str) -> Result<Self, String> {
        let manifest: Self = serde_json::from_str(text).map_err(|e| format!("story manifest: {e}"))?;
        if manifest.story.trim().is_empty() {
            return Err("story manifest: empty `story`".to_owned());
        }
        if manifest.rune.story.trim().is_empty() {
            return Err(format!("story manifest ({}): empty `rune.story`", manifest.story));
        }
        if manifest.case.selector.is_none() && manifest.case.title.is_none() {
            return Err(format!("story manifest ({}): `case` needs a `selector` or a `title`", manifest.story));
        }
        if !manifest.sizes.is_empty() && manifest.viewport.is_some() {
            return Err(format!("story manifest ({}): `sizes` and `viewport` are exclusive", manifest.story));
        }
        if let Some(pointer) = manifest.pointer.as_deref().filter(|p| *p != "keep") {
            return Err(format!(
                "story manifest ({}): `pointer` is \"keep\" or absent, not {pointer:?}",
                manifest.story
            ));
        }
        for (key, rect) in &manifest.rects {
            if rect.selector.trim().is_empty() || rect.rune.trim().is_empty() {
                return Err(format!(
                    "story manifest ({}): rect {key:?} needs a non-empty `selector` and `rune` key",
                    manifest.story
                ));
            }
            if let Some(scope) = rect.scope.as_deref().filter(|s| *s != "document") {
                return Err(format!(
                    "story manifest ({}): rect {key:?} `scope` is \"document\" or absent, not {scope:?}",
                    manifest.story
                ));
            }
        }
        for (name, mask) in &manifest.masks {
            match (&mask.rune, mask.rect) {
                (Some(rune), None) if rune.trim().is_empty() => {
                    return Err(format!("story manifest ({}): mask {name:?} has an empty `rune`", manifest.story));
                }
                (Some(_), None) | (None, Some(_)) => {}
                (None, None) => {
                    return Err(format!(
                        "story manifest ({}): mask {name:?} needs a `rune` key or a `[x, y, w, h]` rect",
                        manifest.story
                    ));
                }
                (Some(_), Some(_)) => {
                    return Err(format!(
                        "story manifest ({}): mask {name:?} names both `rune` and `rect`",
                        manifest.story
                    ));
                }
            }
            if let Some([x, y, w, h]) = mask.rect
                && (![x, y, w, h].iter().all(|v| v.is_finite()) || w <= 0.0 || h <= 0.0)
            {
                return Err(format!(
                    "story manifest ({}): mask {name:?} rect is not a finite [x, y, w, h]",
                    manifest.story
                ));
            }
        }
        let cases = manifest.rects.values().filter(|r| r.selector == CASE_SELECTOR).count();
        if cases != 1 {
            return Err(format!(
                "story manifest ({}): needs exactly one case rect (selector {CASE_SELECTOR:?}), found {cases}",
                manifest.story
            ));
        }
        Ok(manifest)
    }

    /// Reads and validates `stories/<shard>/<story>.golden.json`. Panics with the path when it is
    /// missing or names another story: a golden without its manifest describes nothing.
    pub fn load(shard: &str, story: &str) -> Self {
        let path = manifest_path(shard, story);
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let manifest = Self::parse(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(manifest.story, story, "{}: the manifest names another story", path.display());
        manifest
    }

    /// The key of the case rect (the one rect whose selector is [`CASE_SELECTOR`]; `parse`
    /// guarantees it exists), by convention `case`.
    pub fn case_key(&self) -> &str {
        self.rects.iter().find(|(_, r)| r.selector == CASE_SELECTOR).map_or("case", |(k, _)| k.as_str())
    }

    /// Every window the story is captured in, with the viewport the Rust golden mounts:
    /// one per `sizes` entry (suffixed variants), else the manifest `viewport`, else the contract
    /// viewport (both unsuffixed).
    pub fn windows(&self) -> Vec<StoryWindow> {
        if !self.sizes.is_empty() {
            return self
                .sizes
                .iter()
                .map(|&(w, h)| StoryWindow { size: Some((w, h)), viewport: (w as f32, h as f32) })
                .collect();
        }
        let viewport = match self.viewport {
            Some((w, h)) => (w as f32, h as f32),
            None => {
                let v = crate::golden::contract::contract().viewport;
                (v.width, v.height)
            }
        };
        vec![StoryWindow { size: None, viewport }]
    }
}

/// One window a story is captured in ([`StoryManifest::windows`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StoryWindow {
    /// The `sizes` entry, which suffixes the variant name; `None` for a `viewport` or contract
    /// window.
    pub size: Option<(u32, u32)>,
    /// What to pass to [`Harness::mount_golden`] as `viewport`, in points.
    pub viewport: (f32, f32),
}

impl StoryWindow {
    /// The reference variant at UI font size 14 (the size per-package stories capture):
    /// `aiden-light-14`, `aiden-dark-14-1280x800`.
    pub fn variant(&self, dark: bool) -> String {
        crate::golden::variant_name(dark, 14, self.size)
    }
}

/// The story's data, `rust/parity/fixtures/<shard>/stories/<story>.json`: both the React story
/// runtime (`window.aidenAPI`) and the Rust harness feed it to the same host fakes. Panics with
/// the path when it is missing or malformed.
pub fn story_fixture(shard: &str, story: &str) -> serde_json::Value {
    let path = fixture_path(shard, story);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The four `corner`-sized squares at the corners of each rect, clipped to the rect so a tiny box
/// masks itself at most. Non-finite or empty rects are skipped.
pub fn corner_squares(rects: &[[f32; 4]], corner: f32) -> Vec<[f32; 4]> {
    let mut out = Vec::with_capacity(rects.len() * 4);
    for &[x, y, w, h] in rects {
        if ![x, y, w, h, corner].iter().all(|v| v.is_finite()) {
            continue;
        }
        let side = w.min(h).min(corner);
        if side <= 0.0 {
            continue;
        }
        out.push([x, y, side, side]);
        out.push([x + w - side, y, side, side]);
        out.push([x, y + h - side, side, side]);
        out.push([x + w - side, y + h - side, side, side]);
    }
    out
}

/// The largest share of the case's pixels the manifest `masks` may hide together: a mask covers a
/// shape that cannot match (vibrancy, a native control), never a whole region of the story.
pub const MAX_MANIFEST_MASK_SHARE: f64 = 0.25;

/// The case-relative rects [`assert_story`] masks out of the ΔE check on the Rune side: every
/// element that draws text (fonts rasterise differently in Chromium and Rune, plan 5.6) and the
/// four `radius`-sized corner squares of every rounded element that paints a fill or border
/// (squircle corners, plan 5.6). SSIM still sees these pixels.
pub fn rune_masks(elements: &[rune::runtime::ElementInfo], case: [f32; 4]) -> Vec<[f32; 4]> {
    let mut out = Vec::new();
    for e in elements {
        let [x, y, w, h] = e.rect;
        let rect = [x - case[0], y - case[1], w, h];
        if e.text.is_some() {
            out.push(rect);
        }
        let radius = e.radius.min(w / 2.0).min(h / 2.0);
        if radius > 0.0 && (e.fill.a > 0.0 || e.border_color.is_some_and(|c| c.a > 0.0)) {
            out.extend(corner_squares(&[rect], radius));
        }
    }
    out
}

/// The share of `width`×`height` pixels that `rects` (points, at `scale`) mask.
pub fn masked_share(rects: &[[f32; 4]], width: u32, height: u32, scale: f32) -> f64 {
    let mask = rect_mask(rects, width, height, scale);
    if mask.is_empty() { 0.0 } else { mask.iter().filter(|m| **m).count() as f64 / mask.len() as f64 }
}

/// `snap` cut to `rect` (points, at `scale`), clamped to the snap.
pub fn crop(snap: &Snap, rect: [f32; 4], scale: f32) -> Snap {
    let x0 = ((rect[0] * scale).round().max(0.0) as u32).min(snap.width);
    let y0 = ((rect[1] * scale).round().max(0.0) as u32).min(snap.height);
    let x1 = (((rect[0] + rect[2]) * scale).round().max(0.0) as u32).clamp(x0, snap.width);
    let y1 = (((rect[1] + rect[3]) * scale).round().max(0.0) as u32).clamp(y0, snap.height);
    let (width, height) = (x1 - x0, y1 - y0);
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in y0..y1 {
        let start = ((y * snap.width + x0) * 4) as usize;
        rgba.extend_from_slice(&snap.rgba[start..start + (width * 4) as usize]);
    }
    Snap { width, height, rgba }
}

/// Checks one rendered story against its React reference (master plan 5.3–5.6). Mount with
/// [`Harness::mount_golden`] at the viewport of [`StoryManifest::windows`] for `variant`, put the
/// story in its captured state (the manifest `steps` and fixture), then call this.
///
/// - Contract: the harness renders at [`RENDER_SCALE`] over the base of `variant`'s theme, and
///   when the variant has a size suffix (or the manifest a `viewport`), at exactly that window.
/// - Tree: compared with `tree.json` through [`assert_tree`]. When it is not captured yet,
///   `rune_tree_fallback` compares with the Rust-owned `rune-tree.json` instead and says so; without
///   either the test fails.
/// - Case: the manifest's case rect (selector `:scope`, key `case`) is the captured element, and
///   React writes every rect relative to it. On the Rune side the case is the element keyed by the
///   case rect's `rune` key when one exists, else the mounted root (the whole window): a story whose
///   root carries another key (`shell`, `composer-view`) keeps `"rune": "case"` and is compared as
///   the full window. Rune rects are made relative to the case and the snap is cropped to it.
/// - Rects: every manifest key must exist on the Rune side and in `rects.json`, within ±0.5 px
///   (width ±1 px for a `text` box).
/// - Pixels: the (cropped) snap must have the size of `reference.png` exactly, with ΔE2000 ≤ 2
///   outside the masks and SSIM ≥ 0.985 over every pixel, masked or not. Masked: every Rune text
///   element and rounded corner ([`rune_masks`]), the manifest `text` rects, and the manifest
///   `masks`, which together may hide at most [`MAX_MANIFEST_MASK_SHARE`] of the case. A render
///   outside these limits passes only as the picture somebody reviewed and accepted with a reason.
///
/// On macOS a missing or unreadable `rects.json` or `reference.png` fails, never skips. Off macOS
/// (and with `RUNE_ALLOW_NO_GPU=1`) the rect and pixel checks print one skip line; the contract
/// and tree checks always run.
pub fn assert_story<S: 'static>(h: &mut Harness<S>, shard: &str, story: &str, variant: &str, rune_tree_fallback: bool) {
    let manifest = StoryManifest::load(shard, story);
    let dir = crate::golden::story_reference_dir(shard, story, variant);
    let mut accepted = crate::golden::story_accepted(story);
    let contract = crate::golden::contract::contract();
    let what = format!("{shard}/{story} ({variant})");

    // The contract: scale, base and window.
    assert_eq!(
        h.rt.env.scale, RENDER_SCALE,
        "{what}: assert_story compares device pixels: mount with Harness::mount_golden (scale {RENDER_SCALE})"
    );
    let theme = contract
        .themes
        .iter()
        .filter(|t| variant.starts_with(&format!("{}-", t.name)))
        .max_by_key(|t| t.name.len())
        .unwrap_or_else(|| panic!("{what}: the variant names no contract theme"));
    let base = contract.base_hex(&theme.name).and_then(rune::color::hex).unwrap_or(rune::Color::TRANSPARENT);
    if let Err(got) = h.clear_is(base) {
        panic!(
            "{what}: renders over clear colour {got:?}, not the {} base (mount with Harness::mount_golden)",
            theme.name
        );
    }
    let rest = &variant[theme.name.len() + 1..];
    let (font, size) = match rest.split_once('-') {
        Some((font, size)) => {
            (font, Some(parse_size(size).unwrap_or_else(|| panic!("{what}: {size:?} is not <width>x<height>"))))
        }
        None => (rest, None),
    };
    assert!(
        font.parse::<u32>().is_ok_and(|f| contract.ui_font_sizes.contains(&f)),
        "{what}: {font:?} is not a contract UI font size"
    );
    let window = manifest.windows().into_iter().find(|w| w.size == size).unwrap_or_else(|| {
        panic!("{what}: the manifest captures no window of size {size:?} (sizes {:?})", manifest.sizes)
    });
    if window.size.is_some() || manifest.viewport.is_some() {
        assert_eq!(h.viewport(), window.viewport, "{what}: mount at the captured window");
    }

    // The tree.
    let tree = h.tree();
    match read_reference(&dir, "tree.json") {
        Some(text) => {
            let react: serde_json::Value = serde_json::from_str(&text)
                .unwrap_or_else(|e| panic!("malformed tree.json under {}: {e}", dir.display()));
            let tree = accepted
                .tree(tree, &crate::golden::flatten_reference(&react))
                .unwrap_or_else(|e| panic!("accessibility tree for {what}: {e}"));
            assert_tree(&tree, &dir, &react);
        }
        None if rune_tree_fallback => {
            let expected = read_reference(&dir, "rune-tree.json")
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_else(|| {
                    panic!(
                        "{} has no tree.json and no rune-tree.json: capture the React reference with \
                         rust/tools/reference-shots, or bless a rune-tree.json",
                        dir.display()
                    )
                });
            println!("aiden-rune-test: {what} has no React tree.json; compared with the Rust rune-tree.json");
            assert_tree(&tree, &dir, &expected);
        }
        None => panic!(
            "{} has no tree.json: a manifest story needs its React tree reference; capture it with \
             rust/tools/reference-shots",
            dir.display()
        ),
    }

    if !crate::pixel_goldens_enabled("story pixels and rects") {
        return;
    }

    // Rect and pixel references are platform-specific: macOS Electron captures live in `dir`,
    // Linux Chromium captures beside them in `linux-<variant>`. A story captured on macOS has no
    // Linux set until the container tool captures it; say so instead of comparing the wrong one.
    let platform = crate::golden::platform::platform();
    let dir = if platform == crate::golden::GoldenPlatform::Linux {
        let linux = dir.with_file_name(crate::golden::platform::reference_variant(platform, variant));
        if !linux.join("rects.json").is_file() {
            println!(
                "aiden-rune-test: {what} has no Linux reference yet (capture with \
                 rust/tools/reference-shots in rust/tools/linux); skipped rects and pixels"
            );
            return;
        }
        linux
    } else {
        dir
    };

    // The case and the rects, relative to it.
    let (vw, vh) = h.viewport();
    let case_key = manifest.case_key().to_owned();
    // Rects still resolve under an inert region (React keeps `main` in the DOM, and its rects,
    // while the compact sidebar sheet covers it): only the tree drops inert subtrees.
    let rect_of = |key: &str| {
        h.by_key(key).map(|n| n.info.rect).or_else(|| {
            h.elements()
                .into_iter()
                .find(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
                .map(|e| e.rect)
        })
    };
    let case = rect_of(&manifest.rects[&case_key].rune).unwrap_or([0.0, 0.0, vw, vh]);
    let relative = |[x, y, w, hh]: [f32; 4]| [x - case[0], y - case[1], w, hh];
    let mut actual: Vec<(&str, Rect, bool)> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    for (key, rect) in &manifest.rects {
        let found = if *key == case_key { Some(case) } else { rect_of(&rect.rune) };
        match found.map(relative) {
            Some([x, y, w, hh]) => actual.push((key.as_str(), Rect { x, y, w, h: hh }, rect.text)),
            None => failures.push(format!("{key}: no Rune element with key `{}`", rect.rune)),
        }
    }
    let mut manifest_masks: Vec<[f32; 4]> = Vec::new();
    for (name, mask) in &manifest.masks {
        if let Some(rect) = mask.rect {
            manifest_masks.push(rect);
        } else if let Some(key) = &mask.rune {
            match rect_of(key) {
                Some(rect) => manifest_masks.push(relative(rect)),
                None => failures.push(format!("mask {name}: no Rune element with key `{key}`")),
            }
        }
    }

    let Some(text) = read_reference(&dir, "rects.json") else {
        panic!(
            "{} has no readable rects.json: a manifest story needs its React rect reference on \
             macOS; capture it with rust/tools/reference-shots",
            dir.display()
        );
    };
    let reference: serde_json::Value =
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("malformed rects.json under {}: {e}", dir.display()));
    for (key, rect, is_text) in &actual {
        let Some(expected) = reference.get(*key) else {
            failures.push(format!("{key}: missing from rects.json"));
            continue;
        };
        let number = |field: &str| expected.get(field).and_then(serde_json::Value::as_f64).unwrap_or(f64::NAN) as f32;
        let expected = Rect { x: number("x"), y: number("y"), w: number("width"), h: number("height") };
        failures.extend(accepted.rect(key, *rect, expected, *is_text).err());
    }
    assert!(failures.is_empty(), "rect goldens differ for {what}:\n{}", failures.join("\n"));

    // The pixels.
    let Some(full) = h.snap() else {
        // Only with RUNE_ALLOW_NO_GPU=1, which `pixel_goldens_enabled` already turned into a skip.
        println!("aiden-rune-test: no GPU for {what}; pixel golden skipped");
        return;
    };
    let snap = if case == [0.0, 0.0, vw, vh] { full } else { crop(&full, case, RENDER_SCALE) };
    let share = masked_share(&manifest_masks, snap.width, snap.height, RENDER_SCALE);
    assert!(
        share <= MAX_MANIFEST_MASK_SHARE,
        "{what}: the manifest masks hide {:.0}% of the story (at most {:.0}%): mask shapes, not regions",
        share * 100.0,
        MAX_MANIFEST_MASK_SHARE * 100.0
    );
    let manifest_mask = rect_mask(&manifest_masks, snap.width, snap.height, RENDER_SCALE);
    let mut masked = rune_masks(&h.elements(), case);
    masked.extend(manifest_masks);
    masked.extend(actual.iter().filter(|(_, _, text)| *text).map(|(_, r, _)| [r.x, r.y, r.w, r.h]));
    let mask = rect_mask(&masked, snap.width, snap.height, RENDER_SCALE);
    let Some(report) = crate::golden::pixel_report(&snap, &dir, Some(&mask)) else {
        panic!(
            "{} has no readable reference.png: a manifest story needs its React pixel reference on \
             macOS; capture it with rust/tools/reference-shots",
            dir.display()
        );
    };
    if let Err(e) = accepted.picture(variant, &snap, &dir.join("reference.png"), &report, &manifest_mask) {
        panic!("pixel golden for {what}: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHELL_EMPTY: &str = r#"{
        "story": "shell-empty",
        "rune": { "story": "shell-empty", "test": "rust/crates/aiden-shell/tests/golden/main.rs" },
        "sizes": ["1280x800", "600x800"],
        "case": { "selector": "[data-reference-story]" },
        "rects": {
            "case": { "selector": ":scope", "rune": "case" },
            "sidebar": { "selector": "[data-sidebar]", "rune": "shell-sidebar" },
            "title": { "selector": "[data-title]", "rune": "title", "text": true }
        },
        "masks": {
            "vibrancy": { "rune": "shell-sidebar" },
            "traffic-lights": { "rect": [0, 0, 70, 28] }
        }
    }"#;

    #[test]
    fn a_manifest_parses_every_field_and_the_case_alternatives() {
        let m = StoryManifest::parse(SHELL_EMPTY).unwrap();
        assert_eq!(m.story, "shell-empty");
        assert_eq!(m.rune.story, "shell-empty");
        assert_eq!(m.rune.test.as_deref(), Some("rust/crates/aiden-shell/tests/golden/main.rs"));
        assert_eq!(m.sizes, [(1280, 800), (600, 800)]);
        assert_eq!(m.case.selector.as_deref(), Some("[data-reference-story]"));
        assert_eq!(m.case.title, None);
        assert_eq!(m.rects["sidebar"].rune, "shell-sidebar");
        assert!(m.rects["title"].text);
        assert!(!m.rects["case"].text);
        assert_eq!(m.masks["vibrancy"].rune.as_deref(), Some("shell-sidebar"));
        assert_eq!(m.masks["traffic-lights"].rect, Some([0.0, 0.0, 70.0, 28.0]));

        let by_title =
            StoryManifest::parse(r#"{"story":"badge","rune":{"story":"badge"},"case":{"title":"Badge: every color"},"rects":{"case":{"selector":":scope","rune":"case"}}}"#)
                .unwrap();
        assert_eq!(by_title.case.title.as_deref(), Some("Badge: every color"));
        assert!(by_title.sizes.is_empty() && by_title.viewport.is_none() && by_title.masks.is_empty());
        assert_eq!(by_title.case_key(), "case");
    }

    #[test]
    fn the_checked_in_manifests_parse_and_name_their_files() {
        for (shard, story) in
            [("shell-view", "shell-empty"), ("shell-view", "shell-rename-dialog"), ("design", "badge")]
        {
            let manifest = StoryManifest::load(shard, story);
            assert_eq!(manifest.story, story);
            assert_eq!(manifest.rune.story, story);
            assert!(!manifest.rects.is_empty(), "{shard}/{story} maps at least the case rect");
        }
    }

    #[test]
    fn a_manifest_with_a_missing_alternative_or_a_bad_size_is_rejected() {
        let err = StoryManifest::parse(r#"{"story":"s","rune":{"story":"s"},"case":{}}"#).unwrap_err();
        assert!(err.contains("`case` needs"), "{err}");
        let err = StoryManifest::parse(
            r#"{"story":"s","rune":{"story":"s"},"case":{"selector":"x"},"rects":{"k":{"selector":"x","rune":""}}}"#,
        )
        .unwrap_err();
        assert!(err.contains("rect \"k\""), "{err}");
        let err =
            StoryManifest::parse(r#"{"story":"s","rune":{"story":"s"},"sizes":["1280"],"case":{"selector":"x"}}"#)
                .unwrap_err();
        assert!(err.contains("<width>x<height>"), "{err}");
        let err = StoryManifest::parse(
            r#"{"story":"s","rune":{"story":"s"},"case":{"selector":"x"},"masks":{"m":{"selector":"x"}}}"#,
        )
        .unwrap_err();
        assert!(err.contains("needs a `rune` key"), "{err}");
        let err = StoryManifest::parse(
            r#"{"story":"s","rune":{"story":"s"},"case":{"selector":"x"},"masks":{"m":{"rune":"k","rect":[0,0,1,1]}}}"#,
        )
        .unwrap_err();
        assert!(err.contains("both `rune` and `rect`"), "{err}");
        let err = StoryManifest::parse(
            r#"{"story":"s","rune":{"story":"s"},"case":{"selector":"x"},"masks":{"m":{"rect":[0,0,0,1]}}}"#,
        )
        .unwrap_err();
        assert!(err.contains("finite [x, y, w, h]"), "{err}");
        let err = StoryManifest::parse(r#"{"story":"","rune":{"story":"s"},"case":{"selector":"x"}}"#).unwrap_err();
        assert!(err.contains("empty `story`"), "{err}");
    }

    #[test]
    fn every_checked_in_manifest_parses_with_one_case_rect() {
        let root = crate::repo_root().join("rust/tools/reference-shots/stories");
        let mut count = 0;
        for shard in std::fs::read_dir(&root).unwrap().flatten().filter(|e| e.path().is_dir()) {
            let shard_name = shard.file_name().to_string_lossy().into_owned();
            for file in std::fs::read_dir(shard.path()).unwrap().flatten() {
                let name = file.file_name().to_string_lossy().into_owned();
                let Some(story) = name.strip_suffix(".golden.json") else { continue };
                // A story without `rune` is only for looking at both apps side by side: no golden reads
                // it, so it may have no reference either.
                let text = std::fs::read_to_string(file.path()).unwrap();
                if serde_json::from_str::<serde_json::Value>(&text).unwrap().get("rune").is_none() {
                    let reference = crate::repo_root().join("rust/parity/reference").join(&shard_name).join(story);
                    assert!(!reference.exists(), "{shard_name}/{story} has a reference and names no golden");
                    continue;
                }
                let m = StoryManifest::load(&shard_name, story);
                assert_eq!(m.rects[m.case_key()].selector, CASE_SELECTOR, "{shard_name}/{story}");
                assert!(!m.windows().is_empty(), "{shard_name}/{story}");
                count += 1;
            }
        }
        assert!(count >= 100, "only {count} manifests found under {}", root.display());
    }

    #[test]
    fn viewport_pointer_and_scope_parse_and_choose_the_window() {
        let m = StoryManifest::parse(
            r#"{"story":"s","rune":{"story":"s"},"viewport":"900x720","pointer":"keep","path":"/settings",
                "case":{"selector":"[data-reference-story]","tree":"[role=dialog]"},
                "rects":{"case":{"selector":":scope","rune":"case"},
                         "menu":{"selector":"[role=menu]","rune":"menu","scope":"document"}}}"#,
        )
        .unwrap();
        assert_eq!(m.viewport, Some((900, 720)));
        assert_eq!(m.pointer.as_deref(), Some("keep"));
        assert_eq!(m.path.as_deref(), Some("/settings"));
        assert_eq!(m.case.tree.as_deref(), Some("[role=dialog]"));
        assert_eq!(m.rects["menu"].scope.as_deref(), Some("document"));
        assert_eq!(m.case_key(), "case");
        assert_eq!(m.windows(), [StoryWindow { size: None, viewport: (900.0, 720.0) }]);
        assert_eq!(m.windows()[0].variant(true), "aiden-dark-14");

        let sized = StoryManifest::parse(SHELL_EMPTY).unwrap();
        let windows = sized.windows();
        assert_eq!(windows[1], StoryWindow { size: Some((600, 800)), viewport: (600.0, 800.0) });
        assert_eq!(windows[0].variant(false), "aiden-light-14-1280x800");

        let plain = StoryManifest::parse(r#"{"story":"s","rune":{"story":"s"},"case":{"title":"T"},"rects":{"case":{"selector":":scope","rune":"case"}}}"#).unwrap();
        let v = crate::golden::contract::contract().viewport;
        assert_eq!(plain.windows(), [StoryWindow { size: None, viewport: (v.width, v.height) }]);

        // The real manifests that carry a viewport.
        let composer = StoryManifest::load("composer-view", "composer-empty");
        assert_eq!(composer.windows(), [StoryWindow { size: None, viewport: (720.0, 640.0) }]);
    }

    #[test]
    fn a_manifest_without_exactly_one_case_rect_or_with_bad_new_fields_is_rejected() {
        let case = r#""case":{"selector":":scope","rune":"case"}"#;
        let parse = |body: &str| {
            StoryManifest::parse(&format!(r#"{{"story":"s","rune":{{"story":"s"}},"case":{{"selector":"x"}},{body}}}"#))
        };
        let err = parse(r#""rects":{"a":{"selector":"x","rune":"a"}}"#).unwrap_err();
        assert!(err.contains("exactly one case rect"), "{err}");
        let err = parse(r#""rects":{"a":{"selector":":scope","rune":"a"},"b":{"selector":":scope","rune":"b"}}"#)
            .unwrap_err();
        assert!(err.contains("found 2"), "{err}");
        let err = parse(&format!(r#""sizes":["600x800"],"viewport":"600x800","rects":{{{case}}}"#)).unwrap_err();
        assert!(err.contains("exclusive"), "{err}");
        let err = parse(&format!(r#""viewport":"wide","rects":{{{case}}}"#)).unwrap_err();
        assert!(err.contains("<width>x<height>"), "{err}");
        let err = parse(&format!(r#""pointer":"park","rects":{{{case}}}"#)).unwrap_err();
        assert!(err.contains("`pointer`"), "{err}");
        let err =
            parse(&format!(r#""rects":{{{case},"m":{{"selector":"x","rune":"m","scope":"window"}}}}"#)).unwrap_err();
        assert!(err.contains("`scope`"), "{err}");
    }

    /// A golden view over the contract base, for the tests that only need a mounted harness.
    fn base_view(_: &(), _: &mut rune::Cx<()>) -> rune::El {
        rune::el().fill(crate::golden::base(false)).w_full().h_full()
    }

    fn dark_view(_: &(), _: &mut rune::Cx<()>) -> rune::El {
        rune::el().fill(crate::golden::base(true)).w_full().h_full()
    }

    #[test]
    #[should_panic(expected = "has no tree.json")]
    fn assert_story_without_a_tree_reference_or_fallback_fails() {
        // A manifest story whose variant was never captured must not pass silently.
        let mut h = crate::Harness::mount_golden((), dark_view, (1280.0, 800.0), true);
        assert_story(&mut h, "shell-view", "shell-empty", "monochrome-dark-14-1280x800", false);
    }

    #[test]
    #[should_panic(expected = "no tree.json and no rune-tree.json")]
    fn assert_story_with_the_fallback_and_no_snapshot_fails() {
        let mut h = crate::Harness::mount_golden((), dark_view, (1280.0, 800.0), true);
        assert_story(&mut h, "shell-view", "shell-empty", "monochrome-dark-14-1280x800", true);
    }

    #[test]
    #[should_panic(expected = "mount with Harness::mount_golden (scale 2)")]
    fn assert_story_rejects_a_harness_off_the_contract_scale() {
        let mut h = crate::Harness::mount((), base_view, (1280.0, 800.0), false);
        assert_story(&mut h, "shell-view", "shell-empty", "aiden-light-14-1280x800", false);
    }

    #[test]
    #[should_panic(expected = "not the aiden-dark base")]
    fn assert_story_rejects_a_render_over_another_schemes_base() {
        let mut h = crate::Harness::mount_golden((), base_view, (1280.0, 800.0), false);
        assert_story(&mut h, "shell-view", "shell-empty", "aiden-dark-14-1280x800", false);
    }

    #[test]
    #[should_panic(expected = "mount at the captured window")]
    fn assert_story_rejects_a_mount_at_another_window() {
        let mut h = crate::Harness::mount_golden((), base_view, (1000.0, 800.0), false);
        assert_story(&mut h, "shell-view", "shell-empty", "aiden-light-14-1280x800", false);
    }

    #[test]
    #[should_panic(expected = "captures no window of size Some((9999, 9999))")]
    fn assert_story_rejects_a_variant_the_manifest_does_not_capture() {
        let mut h = crate::Harness::mount_golden((), base_view, (1280.0, 800.0), false);
        assert_story(&mut h, "shell-view", "shell-empty", "aiden-light-14-9999x9999", false);
    }

    #[test]
    fn story_fixtures_come_from_the_parity_tree() {
        let fixture = story_fixture("shell-view", "shell-empty");
        assert_eq!(fixture["channels"]["workspaces:list"], serde_json::json!([]));
        assert!(fixture["about"].as_str().is_some_and(|a| a.contains("shell-view/shell-empty")));
        assert!(
            fixture_path("shell-view", "shell-empty")
                .ends_with("rust/parity/fixtures/shell-view/stories/shell-empty.json")
        );
        assert!(manifest_path("shell-view", "shell-empty").ends_with("stories/shell-view/shell-empty.golden.json"));
    }

    #[test]
    fn corner_squares_cover_the_four_corners_clipped_to_the_box() {
        let squares = corner_squares(&[[10.0, 20.0, 100.0, 40.0]], 3.0);
        assert_eq!(
            squares,
            [[10.0, 20.0, 3.0, 3.0], [107.0, 20.0, 3.0, 3.0], [10.0, 57.0, 3.0, 3.0], [107.0, 57.0, 3.0, 3.0]]
        );
        // A box smaller than the corner size masks itself, never past its own edge.
        assert_eq!(corner_squares(&[[0.0, 0.0, 2.0, 5.0]], 3.0)[0], [0.0, 0.0, 2.0, 2.0]);
        assert!(corner_squares(&[[0.0, 0.0, 0.0, 5.0]], 3.0).is_empty());
        assert!(corner_squares(&[[f32::NAN, 0.0, 4.0, 4.0]], 3.0).is_empty());
    }

    fn masks_view(_: &(), _: &mut rune::Cx<()>) -> rune::El {
        rune::el().fill(crate::golden::base(false)).w_full().h_full().child(rune::col().children([
            rune::text("Label").key("label"),
            rune::el().size(100.0, 40.0).fill(rune::Color::WHITE).radius(8.0).key("card"),
            rune::el().size(100.0, 40.0).fill(rune::Color::WHITE).key("square"),
            rune::el().size(100.0, 40.0).radius(8.0).key("bare"),
        ]))
    }

    #[test]
    fn rune_masks_cover_text_and_rounded_corners_and_nothing_else() {
        let h = crate::Harness::mount_golden((), masks_view, (200.0, 200.0), false);
        let rect = |key: &str| h.by_key(key).unwrap().info.rect;
        let (label, card, square, bare) = (rect("label"), rect("card"), rect("square"), rect("bare"));
        // Relative to a case at (5, 5).
        let masks = rune_masks(&h.elements(), [5.0, 5.0, 190.0, 190.0]);
        let shift = |[x, y, w, hh]: [f32; 4]| [x - 5.0, y - 5.0, w, hh];
        assert!(masks.contains(&shift(label)), "text is masked: {masks:?}");
        let [x, y, w, hh] = shift(card);
        for corner in [
            [x, y, 8.0, 8.0],
            [x + w - 8.0, y, 8.0, 8.0],
            [x, y + hh - 8.0, 8.0, 8.0],
            [x + w - 8.0, y + hh - 8.0, 8.0, 8.0],
        ] {
            assert!(masks.contains(&corner), "{corner:?} of the rounded card is masked: {masks:?}");
        }
        assert!(!masks.contains(&shift(card)), "the card's body is compared");
        let inside =
            |m: &[f32; 4], r: [f32; 4]| m[0] >= r[0] && m[1] >= r[1] && m[0] < r[0] + r[2] && m[1] < r[1] + r[3];
        assert!(!masks.iter().any(|m| inside(m, shift(square))), "a square box is compared in full");
        assert!(!masks.iter().any(|m| inside(m, shift(bare))), "a rounded box that paints nothing is compared");
    }

    #[test]
    fn the_masked_share_counts_device_pixels_once() {
        assert_eq!(masked_share(&[], 100, 100, 2.0), 0.0);
        // A 10×10 pt rect at scale 2 masks 20×20 px, grown one px each side: 22×22 of 100×100.
        let share = masked_share(&[[10.0, 10.0, 10.0, 10.0]], 100, 100, 2.0);
        assert!((share - 484.0 / 10_000.0).abs() < 1e-9, "{share}");
        // Overlapping rects are not counted twice; the whole window is everything.
        assert_eq!(masked_share(&[[0.0, 0.0, 50.0, 50.0], [0.0, 0.0, 50.0, 50.0]], 100, 100, 2.0), 1.0);
        assert!(masked_share(&[[0.0, 0.0, 30.0, 50.0]], 100, 100, 2.0) > MAX_MANIFEST_MASK_SHARE);
    }

    #[test]
    fn crop_cuts_the_case_out_of_the_window_in_device_pixels() {
        let (w, h) = (8u32, 6u32);
        let rgba: Vec<u8> = (0..w * h).flat_map(|i| [i as u8, 0, 0, 255]).collect();
        let snap = Snap { width: w, height: h, rgba };
        let out = crop(&snap, [1.0, 1.0, 2.0, 1.5], 2.0);
        assert_eq!((out.width, out.height), (4, 3));
        let reds: Vec<u8> = out.rgba.chunks(4).map(|p| p[0]).collect();
        assert_eq!(reds, [18, 19, 20, 21, 26, 27, 28, 29, 34, 35, 36, 37]);
        // A case past the window is clamped, so the size check against reference.png fails loudly.
        let out = crop(&snap, [2.0, 2.0, 10.0, 10.0], 2.0);
        assert_eq!((out.width, out.height), (4, 2));
    }
}
