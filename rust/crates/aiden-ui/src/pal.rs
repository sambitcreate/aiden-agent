//! `Pal`: every colour token of the applied appearance as a `rune::Color` (design.md 2.1–2.3, 3.3).
//!
//! Values come from [`aiden_theme::statics::Cascade`], which reproduces `<html>`'s custom-property
//! cascade (the 69 resolved tokens written inline, then the static `:root` block). CSS colour
//! mixes are already computed on 8-bit sRGB by `aiden-theme`; this module only converts to Rune's
//! linear colour (the same decode `rune::hex` runs, through a 256-entry table) + `.alpha`, never
//! `Color::mix`.
//!
//! Views build a palette every frame ([`Pal::cached`]), so building one must not allocate once an
//! appearance has been seen: [`to_color`] reads a table instead of formatting a hex string, token
//! names are `&'static str`, and a small per-thread cache keyed on the whole applied token list
//! returns the palette of an appearance it already built.

use std::cell::RefCell;
use std::sync::LazyLock;

use aiden_theme::resolve::ResolvedTokens;
use aiden_theme::statics::{Cascade, elevations};
use aiden_theme::tokens::{Elevations, ShadowSpec};
use aiden_theme::{AppliedAppearance, Rgba, Scheme};
use rune::{Color, El, RenderTier, Shadow, SystemContrast};

/// A fully transparent colour (what an unknown token resolves to).
pub const CLEAR: Color = Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };

/// Linear value of each 8-bit sRGB channel: exactly what `rune_core::color::hex` computes for the
/// channel (`srgb_decode(v as f32 / 255.0)`), so [`to_color`] stays bit-identical to it.
static SRGB_TO_LINEAR: LazyLock<[f32; 256]> =
    LazyLock::new(|| std::array::from_fn(|v| rune_core::color::srgb_decode(v as f32 / 255.0)));

/// An 8-bit sRGB colour as Rune's linear colour (no allocation).
pub fn to_color(c: Rgba) -> Color {
    let linear = &*SRGB_TO_LINEAR;
    Color { r: linear[usize::from(c.r)], g: linear[usize::from(c.g)], b: linear[usize::from(c.b)], a: c.a }
}

/// CSS `color-mix(in srgb, a P%, b)`: premultiplied interpolation of the sRGB-encoded channels,
/// [`aiden_theme::mixes::srgb_mix`] for colours that are already Rune's. `Color` holds linear
/// channels and `Color::mix` interpolates those, which gives a much lighter colour in dark themes
/// than the stylesheet and the window (both mix encoded channels).
pub fn css_mix(a: Color, b: Color, percent_a: f32) -> Color {
    use rune_core::color::{srgb_decode, srgb_encode};
    let p = (percent_a / 100.0).clamp(0.0, 1.0);
    let alpha = a.a * p + b.a * (1.0 - p);
    if alpha <= 0.0 {
        return CLEAR;
    }
    let encoded = |v: f32| srgb_encode(v.clamp(0.0, 1.0));
    let channel = |x: f32, y: f32| srgb_decode((encoded(x) * a.a * p + encoded(y) * b.a * (1.0 - p)) / alpha);
    Color { r: channel(a.r, b.r), g: channel(a.g, b.g), b: channel(a.b, b.b), a: alpha }
}

/// The opaque colour a translucent `top` gives on an opaque `base`, as the window and Chromium
/// draw it ([`aiden_theme::mixes::composite`] for colours that are already Rune's). For surfaces
/// that must not let what is under them through: sticky headers, floating bars, diagram nodes.
pub fn opaque_over(top: Color, base: Color) -> Color {
    let solid = top.alpha(1.0);
    if top.a >= 1.0 { solid } else { css_mix(solid, base.alpha(1.0), top.a * 100.0) }
}

/// One CSS box-shadow layer as a Rune shadow.
pub fn to_shadow(s: &ShadowSpec) -> Shadow {
    Shadow { x: s.x, y: s.y, blur: s.blur, spread: s.spread, color: to_color(s.color), inset: s.inset }
}

/// A filled action's four states.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fill {
    pub rest: Color,
    pub foreground: Color,
    pub hover: Color,
    pub active: Color,
}

/// A status ink and its surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StatusInk {
    pub ink: Color,
    pub surface: Color,
}

/// A support colour and the text drawn on it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Support {
    pub fill: Color,
    pub foreground: Color,
}

/// The semantic status tones, in `Status` order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Accent,
    Red,
    Green,
    Warning,
}

/// Every colour token of one applied appearance.
#[derive(Clone, Copy, Debug)]
pub struct Pal {
    pub dark: bool,
    pub text: Color,
    pub toolbar_icon: Color,
    pub text2: Color,
    pub text3: Color,
    pub text4: Color,
    pub background: Color,
    pub sidebar: Color,
    pub popover: Color,
    pub context_bar: Color,
    pub control: Color,
    pub control_hover: Color,
    pub control_active: Color,
    pub input: Color,
    pub well: Color,
    pub list_hover: Color,
    pub list_selection: Color,
    pub scrim: Color,
    pub border_field: Color,
    pub separator: Color,
    pub accent: Color,
    pub accent_text: Color,
    pub accent_foreground: Color,
    pub match_text: Color,
    pub fill_accent: Fill,
    pub fill_danger: Fill,
    /// Accent, red, green, warning.
    pub status: [StatusInk; 4],
    /// Red, green, warning.
    pub support: [Support; 3],
    pub focus_ring: Color,
    /// `--glass-fill` (sidebar and glass buttons).
    pub glass: Color,
    /// The opaque window base (`#f6f7f9` light, `#181b21` dark) under translucent surfaces.
    pub window_base: Color,
    pub elevation: &'static Elevations,
    /// `true` when `Cx::render_tier()` has settled on a CPU or software-GPU fallback tier;
    /// views skip blurred box-shadows and word/scroll edge-fade masks to keep CPU paint fast.
    pub settled_software: bool,
}

impl Pal {
    /// The palette of an applied appearance.
    pub fn new(applied: &AppliedAppearance) -> Self {
        Self::from_cascade(Cascade::applied(applied.scheme, &applied.tokens))
    }

    /// [`Self::new`], built once per appearance on this thread: later calls with an equal scheme
    /// and token list return the stored palette without allocating. The key is the whole token
    /// list (compared in full, never hashed), so two appearances can never share an entry. Holds
    /// at most [`PAL_CACHE_CAPACITY`] appearances, most recent first; a window rest keeps only
    /// the most recent one.
    pub fn cached(applied: &AppliedAppearance) -> Self {
        PAL_CACHE
            .try_with(|cache| {
                let Ok(mut cache) = cache.try_borrow_mut() else { return Self::new(applied) };
                cache.get_or_build(applied)
            })
            .unwrap_or_else(|_| Self::new(applied))
    }

    /// [`Self::cached`] adapted for an optional OS forced-colors [`SystemContrast`] palette and
    /// settled [`RenderTier`] (`W5B-4`). When both are `None` / hardware GPU, this is bit-identical
    /// to [`Self::cached`] with zero allocations.
    #[must_use]
    pub fn cached_for(
        applied: &AppliedAppearance,
        system_contrast: Option<SystemContrast>,
        render_tier: Option<RenderTier>,
    ) -> Self {
        Self::cached(applied).with_system_contrast(system_contrast).with_render_tier(render_tier)
    }

    /// Applies an OS forced-colors palette (`Cx::system_contrast()`) when active (`Some`).
    ///
    /// Returns `self` unchanged when `contrast` is `None`, preserving every theme preset token.
    ///
    /// Every surface that Aiden consumers paint `self.text` or `self.toolbar_icon` directly onto
    /// (`control`, `control_hover`, `control_active`, `list_hover`, `list_selection`) is kept at
    /// `>= 4.5:1` WCAG AA contrast against `sc.text`: `sc.button` is used only when legible with
    /// `sc.text` (falling back to `sc.window` when `sc.button` is inverted for `sc.button_text`),
    /// and hover/selection fills tint toward `sc.highlight` while clamping tint strength so text
    /// stays readable across dark and light forced-colors themes (including Windows High Contrast
    /// Black/Aquatic/Dusk/Night Sky/Desert).
    #[must_use]
    pub fn with_system_contrast(mut self, contrast: Option<SystemContrast>) -> Self {
        let Some(sc) = contrast else { return self };
        const MIN_TEXT_CONTRAST: f32 = 4.5;
        self.dark = relative_luminance(sc.window) < 0.2;
        self.text = sc.text;
        self.toolbar_icon = sc.text;
        self.text2 = sc.text;
        self.text3 = sc.disabled;
        self.text4 = sc.disabled;
        self.background = sc.window;
        self.sidebar = sc.window;
        self.popover = sc.window;
        self.context_bar = sc.window;
        // `Pal` paints `self.text` (`sc.text`) on `self.control` without a separate
        // `control_foreground` slot: adopt `sc.button` when it is legible with `sc.text` (or
        // shares the same polarity as `sc.button_text`), and fall back to `sc.window` when an OS
        // theme inverts `sc.button` specifically for `sc.button_text`.
        let button_legible_with_text = contrast_ratio(sc.text, sc.button) >= MIN_TEXT_CONTRAST
            || (contrast_ratio(sc.button_text, sc.button) < MIN_TEXT_CONTRAST
                && contrast_ratio(sc.text, sc.button) >= contrast_ratio(sc.text, sc.window));
        let control_fill = if button_legible_with_text { sc.button } else { sc.window };
        self.control = control_fill;
        self.control_hover = tint_for_min_contrast(control_fill, sc.highlight, sc.text, 0.12, MIN_TEXT_CONTRAST);
        self.control_active = tint_for_min_contrast(control_fill, sc.highlight, sc.text, 0.22, MIN_TEXT_CONTRAST);
        self.input = sc.window;
        self.well = sc.window;
        self.list_hover = tint_for_min_contrast(sc.window, sc.highlight, sc.text, 0.12, MIN_TEXT_CONTRAST);
        self.list_selection = tint_for_min_contrast(sc.window, sc.highlight, sc.text, 0.22, MIN_TEXT_CONTRAST);
        self.border_field = sc.text;
        self.separator = sc.text;
        self.accent = sc.highlight;
        self.accent_text = if contrast_ratio(sc.link, sc.window) >= MIN_TEXT_CONTRAST { sc.link } else { sc.text };
        self.accent_foreground = sc.highlight_text;
        self.match_text = sc.highlight_text;
        self.fill_accent =
            Fill { rest: sc.highlight, foreground: sc.highlight_text, hover: sc.highlight, active: sc.highlight };
        self.focus_ring = sc.highlight;
        self.glass = sc.window;
        self.window_base = sc.window;
        self
    }

    /// Marks whether the active window settled on a software rendering tier (`Cx::render_tier()`).
    #[must_use]
    pub const fn with_render_tier(mut self, tier: Option<RenderTier>) -> Self {
        self.settled_software = crate::platform::settled_software(tier);
        self
    }

    /// The palette before any appearance is applied (static fallbacks).
    pub fn fallback(scheme: Scheme) -> Self {
        Self::from_cascade(Cascade::fallback(scheme))
    }

    /// The palette of a cascade.
    pub fn from_cascade(c: Cascade<'_>) -> Self {
        let k = |name: &str| c.color(name).map_or(CLEAR, to_color);
        let fill = |[rest, foreground, hover, active]: [&'static str; 4]| Fill {
            rest: k(rest),
            foreground: k(foreground),
            hover: k(hover),
            active: k(active),
        };
        let status = |[ink, surface]: [&'static str; 2]| StatusInk { ink: k(ink), surface: k(surface) };
        let support = |[fill, foreground]: [&'static str; 2]| Support { fill: k(fill), foreground: k(foreground) };
        let scheme = c.scheme();
        let base_hex = match scheme {
            Scheme::Light => aiden_theme::generated::WINDOW_BASE_LIGHT,
            Scheme::Dark => aiden_theme::generated::WINDOW_BASE_DARK,
        };
        let window_base = resolve_window_base(base_hex, c.color("--surface-background"));
        Self {
            dark: scheme == Scheme::Dark,
            text: k("--text-primary"),
            toolbar_icon: k("--toolbar-icon"),
            text2: k("--text-secondary"),
            text3: k("--text-tertiary"),
            text4: k("--text-quaternary"),
            background: k("--surface-background"),
            sidebar: k("--surface-sidebar"),
            popover: k("--surface-popover"),
            context_bar: k("--surface-context-bar"),
            control: k("--surface-control"),
            control_hover: k("--surface-control-hover"),
            control_active: k("--surface-control-active"),
            input: k("--surface-input"),
            well: k("--surface-well"),
            list_hover: k("--surface-list-hover"),
            list_selection: k("--surface-list-selection"),
            scrim: k("--surface-scrim"),
            border_field: k("--border-field"),
            separator: k("--border-separator"),
            accent: k("--accent"),
            accent_text: k("--accent-text"),
            accent_foreground: k("--accent-foreground"),
            match_text: k("--text-match"),
            fill_accent: fill([
                "--fill-accent",
                "--fill-accent-foreground",
                "--fill-accent-hover",
                "--fill-accent-active",
            ]),
            fill_danger: fill([
                "--fill-danger",
                "--fill-danger-foreground",
                "--fill-danger-hover",
                "--fill-danger-active",
            ]),
            status: [
                status(["--status-accent", "--status-accent-surface"]),
                status(["--status-red", "--status-red-surface"]),
                status(["--status-green", "--status-green-surface"]),
                status(["--status-warning", "--status-warning-surface"]),
            ],
            support: [
                support(["--support-red", "--support-red-foreground"]),
                support(["--support-green", "--support-green-foreground"]),
                support(["--support-warning", "--support-warning-foreground"]),
            ],
            focus_ring: k("--focus-ring"),
            glass: k("--glass-fill"),
            window_base,
            elevation: elevations(scheme),
            settled_software: false,
        }
    }

    /// A status tone's ink and surface.
    pub fn status(&self, tone: Tone) -> StatusInk {
        self.status[tone as usize]
    }

    /// An elevation as Rune shadows.
    pub fn shadows(layers: &[ShadowSpec]) -> Vec<Shadow> {
        layers.iter().map(to_shadow).collect()
    }

    /// Elevation shadows adapted for the active render tier: skips blurred shadow layers
    /// (`blur > 0.0`) on settled software rendering tiers (`SoftwareCpu` / `SoftwareGpu`), while
    /// keeping crisp 0-blur hairline layers and preserving every shadow on GPU/pending tiers.
    #[must_use]
    pub fn shadows_for(&self, layers: &[ShadowSpec]) -> Vec<Shadow> {
        layers.iter().filter(|s| !self.settled_software || s.blur <= 0.0).map(to_shadow).collect()
    }

    /// Attaches [`Self::shadows_for`] to `el`.
    #[must_use]
    pub fn apply_shadows(&self, mut el: El, layers: &[ShadowSpec]) -> El {
        for shadow in self.shadows_for(layers) {
            el = el.box_shadow(shadow);
        }
        el
    }

    /// Applies `.scroll_edge_fade(fade_px)` on hardware/pending tiers, skipping the alpha fade
    /// mask on settled software fallback (`settled_software`).
    #[must_use]
    pub fn apply_scroll_edge_fade(&self, el: El, fade_px: f32) -> El {
        if self.settled_software || fade_px <= 0.0 { el } else { el.scroll_edge_fade(fade_px) }
    }

    /// Whether per-word / per-character fade masks should be skipped (settled software fallback).
    #[inline]
    #[must_use]
    pub const fn skip_word_fade_masks(&self) -> bool {
        self.settled_software
    }
}

/// Appearances [`Pal::cached`] keeps per thread: the window's, the Settings previews' and a
/// switch or two in flight. Past this the least recently used one is dropped.
pub const PAL_CACHE_CAPACITY: usize = 8;

/// One cached palette and the appearance it was built from (the inputs of [`Pal::new`]).
struct PalCacheEntry {
    scheme: Scheme,
    tokens: ResolvedTokens,
    pal: Pal,
}

/// Most recently used first.
#[derive(Default)]
struct PalCache {
    entries: Vec<PalCacheEntry>,
}

impl PalCache {
    fn get_or_build(&mut self, applied: &AppliedAppearance) -> Pal {
        let hit = self.entries.iter().position(|e| e.scheme == applied.scheme && e.tokens == applied.tokens);
        if let Some(index) = hit {
            // Moving an entry to the front stays within the Vec's capacity: no allocation.
            if index > 0 {
                let entry = self.entries.remove(index);
                self.entries.insert(0, entry);
            }
            if let Some(entry) = self.entries.first() {
                return entry.pal;
            }
        }
        let pal = Pal::new(applied);
        self.entries.truncate(PAL_CACHE_CAPACITY - 1);
        self.entries.insert(0, PalCacheEntry { scheme: applied.scheme, tokens: applied.tokens.clone(), pal });
        rune::register_thread_rest_hook(rest_pal_cache);
        pal
    }

    fn rest(&mut self) {
        self.entries.truncate(1);
        self.entries.shrink_to_fit();
    }
}

thread_local! {
    static PAL_CACHE: RefCell<PalCache> = RefCell::new(PalCache::default());
}

/// Window-rest hook: keeps only the most recently used palette.
fn rest_pal_cache() {
    PAL_CACHE
        .try_with(|cache| {
            if let Ok(mut cache) = cache.try_borrow_mut() {
                cache.rest();
            }
        })
        .ok();
}

/// Releases cached non-active appearance palettes on the current UI thread, retaining only the
/// most recently used palette (`W4-4` maintenance / full-rest reclaim).
pub fn trim_pal_cache() {
    rest_pal_cache();
}

fn parse_hex_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let s = hex.strip_prefix('#').unwrap_or(hex);
    if s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some((r, g, b))
}

/// Composites the preset's `--surface-background` over the scheme's opaque window base in sRGB,
/// matching Electron's `backgroundColor` + `body { background: var(--surface-background) }`.
/// Aiden Light/Dark keep `#f6f7f9`/`#181b21` verbatim; Monochrome Dark resolves to neutral `#0b0b0b`.
fn resolve_window_base(base_hex: &str, surface_bg: Option<Rgba>) -> Color {
    let fallback = rune_core::color::hex(base_hex).unwrap_or(CLEAR);
    let (Some(bg), Some((br, bg_c, bb))) = (surface_bg, parse_hex_rgb(base_hex)) else {
        return fallback;
    };
    let a = bg.a.clamp(0.0, 1.0);
    let blend = |fg: u8, dst: u8| -> u8 {
        ((f32::from(fg) * a) + (f32::from(dst) * (1.0 - a))).round().clamp(0.0, 255.0) as u8
    };
    to_color(Rgba::new(blend(bg.r, br), blend(bg.g, bg_c), blend(bg.b, bb), 1.0))
}

/// WCAG 2.x relative luminance on Rune's linear RGB channels.
fn relative_luminance(c: Color) -> f32 {
    0.2126 * c.r.clamp(0.0, 1.0) + 0.7152 * c.g.clamp(0.0, 1.0) + 0.0722 * c.b.clamp(0.0, 1.0)
}

/// WCAG 2.x contrast ratio between two opaque linear colours (`1.0..=21.0`).
fn contrast_ratio(a: Color, b: Color) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Tints `base` toward `tint` by up to `target_alpha` while keeping `contrast_ratio(ink, result)`
/// at or above `min_ratio` whenever `base` itself satisfies `min_ratio`.
fn tint_for_min_contrast(base: Color, tint: Color, ink: Color, target_alpha: f32, min_ratio: f32) -> Color {
    let tinted = |alpha: f32| opaque_over(tint.alpha(alpha), base);
    let legible = |fill: Color| contrast_ratio(ink, fill) >= min_ratio;
    let candidate = tinted(target_alpha);
    if legible(candidate) {
        return candidate;
    }
    if !legible(base) {
        return if contrast_ratio(ink, candidate) > contrast_ratio(ink, base) { candidate } else { base };
    }
    // Luminance is not linear in an sRGB mix's strength, so the strongest legible tint is
    // searched for. Only a fill whose contrast was measured is ever returned.
    let (mut best, mut weakest, mut strongest) = (base, 0.0, target_alpha);
    for _ in 0..12 {
        let alpha = (weakest + strongest) / 2.0;
        let fill = tinted(alpha);
        if legible(fill) {
            (best, weakest) = (fill, alpha);
        } else {
            strongest = alpha;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

    use aiden_theme::config::{AppearanceConfig, AppearanceMode, ThemeSelection, ThemeVariant, preset_variant};
    use aiden_theme::{PRESETS, SystemAppearance, apply};

    use super::*;

    fn bits(c: Color) -> [u32; 4] {
        [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()]
    }

    /// The previous conversion, `rune::hex` over a formatted `#rrggbb` plus the alpha.
    fn via_hex(c: Rgba) -> Color {
        rune_core::color::hex(&format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)).unwrap().alpha(c.a)
    }

    #[test]
    fn to_color_is_bit_identical_to_rune_hex_for_every_channel_value() {
        for v in 0..=255u8 {
            for c in [
                Rgba::new(v, 0, 0, 1.0),
                Rgba::new(0, v, 0, 0.5),
                Rgba::new(0, 0, v, 0.0),
                Rgba::new(v, 255 - v, v / 2, 0.37),
            ] {
                assert_eq!(bits(to_color(c)), bits(via_hex(c)), "channel value {v} in {c:?}");
            }
        }
    }

    /// The 8-bit channels a window shows of `c`.
    fn shown(c: Color) -> Rgba {
        let channel = |v: f32| (rune_core::color::srgb_encode(v) * 255.0).round() as u8;
        Rgba::new(channel(c.r), channel(c.g), channel(c.b), c.a)
    }

    /// Two 8-bit colours that differ by no more than the rounding of a half.
    fn assert_same(got: Rgba, want: Rgba, what: &str) {
        let off = got.r.abs_diff(want.r).max(got.g.abs_diff(want.g)).max(got.b.abs_diff(want.b));
        assert!(off <= 1 && (got.a - want.a).abs() < 1e-4, "{what}: {got:?} is not {want:?}");
    }

    #[test]
    fn layers_and_mixes_are_the_ones_of_the_stylesheet() {
        use aiden_theme::mixes::{composite, srgb_mix};

        // Dark `control` over `popover`: the linear channels gave #515359.
        let (popover, control) = (Rgba::rgb(0x2B, 0x2E, 0x36), Rgba::new(209, 212, 218, 0.094));
        let layered = shown(opaque_over(to_color(control), to_color(popover)));
        assert_same(layered, Rgba::rgb(0x3B, 0x3E, 0x45), "control over popover");

        for applied in appearances() {
            let c = Cascade::applied(applied.scheme, &applied.tokens);
            let base = composite(Rgba::rgb(0, 0, 0), c.color("--surface-popover").unwrap());
            for name in ["--surface-control", "--surface-well", "--surface-list-selection", "--glass-fill", "--accent"]
            {
                let top = c.color(name).unwrap();
                let drawn = shown(opaque_over(to_color(top), to_color(base)));
                assert_same(drawn, composite(base, top), &format!("{:?} {name}", applied.scheme));
                for percent in [0.0, 10.0, 88.0, 100.0] {
                    let mixed = shown(css_mix(to_color(top), to_color(base), percent));
                    assert_same(
                        mixed,
                        srgb_mix(top, base, percent),
                        &format!("{:?} {name} {percent}%", applied.scheme),
                    );
                }
            }
        }
        assert_eq!(css_mix(CLEAR, CLEAR, 50.0), CLEAR);
        // An opaque layer is passed on bit for bit.
        assert_eq!(bits(opaque_over(to_color(popover), CLEAR)), bits(to_color(popover)));
    }

    fn appearance(
        mode: AppearanceMode,
        light: ThemeVariant,
        dark: ThemeVariant,
        high_contrast: bool,
    ) -> AppliedAppearance {
        let config = AppearanceConfig { mode, light, dark, ..AppearanceConfig::default() };
        let dark_system = mode == AppearanceMode::Dark;
        apply(&config, SystemAppearance { dark: dark_system, high_contrast, reduced_motion: false })
    }

    /// Every preset in both schemes, with and without Increase Contrast, plus custom themes whose
    /// colours the WCAG correction has to move (low-contrast pairs, contrast 0 and 100).
    fn appearances() -> Vec<AppliedAppearance> {
        let mut out = Vec::new();
        for preset in PRESETS {
            for high_contrast in [false, true] {
                out.push(appearance(
                    AppearanceMode::Light,
                    preset_variant(preset.id, Scheme::Light),
                    preset_variant(preset.id, Scheme::Dark),
                    high_contrast,
                ));
                out.push(appearance(
                    AppearanceMode::Dark,
                    preset_variant(preset.id, Scheme::Light),
                    preset_variant(preset.id, Scheme::Dark),
                    high_contrast,
                ));
            }
        }
        let custom = |scheme: Scheme, accent: &str, background: &str, foreground: &str, contrast: f64| ThemeVariant {
            preset: ThemeSelection::Custom,
            accent: accent.to_owned(),
            background: background.to_owned(),
            foreground: foreground.to_owned(),
            contrast,
            ..preset_variant(PRESETS[0].id, scheme)
        };
        for contrast in [0.0, 45.0, 100.0] {
            for mode in [AppearanceMode::Light, AppearanceMode::Dark] {
                let light = custom(Scheme::Light, "#ffd400", "#f4f4f4", "#9a9a9a", contrast);
                let dark = custom(Scheme::Dark, "#202a90", "#1c1c1c", "#3a3a3a", contrast);
                for high_contrast in [false, true] {
                    // `apply` swaps a variant that fails its safety check for Aiden, so the custom
                    // tokens are also resolved directly: the WCAG correction always runs on them.
                    let mut applied = appearance(mode, light.clone(), dark.clone(), high_contrast);
                    out.push(applied.clone());
                    let variant = if mode == AppearanceMode::Light { &light } else { &dark };
                    applied.tokens = aiden_theme::resolve_theme_tokens(variant, applied.scheme, high_contrast);
                    applied.variant = variant.clone();
                    out.push(applied);
                }
            }
        }
        out
    }

    #[test]
    fn cached_palette_equals_a_fresh_palette_for_every_preset_and_custom_theme() {
        let all = appearances();
        assert!(all.len() > PAL_CACHE_CAPACITY, "the sweep overflows the cache");
        for _round in 0..2 {
            for applied in &all {
                assert_eq!(
                    format!("{:?}", Pal::cached(applied)),
                    format!("{:?}", Pal::new(applied)),
                    "{}",
                    applied.theme()
                );
            }
        }
    }

    #[test]
    fn distinct_appearances_get_distinct_palettes_and_the_cache_stays_bounded() {
        let light = appearance(
            AppearanceMode::Light,
            preset_variant(PRESETS[0].id, Scheme::Light),
            preset_variant(PRESETS[0].id, Scheme::Dark),
            false,
        );
        let mut contrasted = light.clone();
        contrasted.tokens = aiden_theme::resolve_theme_tokens(&light.variant, Scheme::Light, true);
        assert_ne!(light.tokens, contrasted.tokens, "Increase Contrast changes the tokens");
        let mut cache = PalCache::default();
        let a = cache.get_or_build(&light);
        let b = cache.get_or_build(&contrasted);
        assert_eq!(format!("{a:?}"), format!("{:?}", Pal::new(&light)));
        assert_eq!(format!("{b:?}"), format!("{:?}", Pal::new(&contrasted)));
        assert_eq!(cache.entries.len(), 2);
        // A hit moves its entry to the front without adding one.
        cache.get_or_build(&light);
        assert_eq!(cache.entries.len(), 2);
        assert!(cache.entries[0].tokens == light.tokens);

        for applied in appearances() {
            cache.get_or_build(&applied);
            assert!(cache.entries.len() <= PAL_CACHE_CAPACITY);
        }
        assert_eq!(cache.entries.len(), PAL_CACHE_CAPACITY);
        let newest = cache.entries[0].tokens.clone();
        cache.rest();
        assert_eq!(cache.entries.len(), 1);
        assert!(cache.entries[0].tokens == newest, "a rest keeps the most recent palette");
    }

    #[test]
    fn system_contrast_and_settled_software_adapt_palette_and_skip_blurred_shadows() {
        let base = Pal::fallback(Scheme::Dark);
        assert!(!base.settled_software);
        assert!(!base.skip_word_fade_masks());
        assert_eq!(format!("{:?}", base.with_system_contrast(None)), format!("{base:?}"));
        assert!(!base.with_render_tier(None).settled_software);
        assert!(!base.with_render_tier(Some(RenderTier::HardwareGpu)).settled_software);

        let soft_cpu = base.with_render_tier(Some(RenderTier::SoftwareCpu));
        let soft_gpu = base.with_render_tier(Some(RenderTier::SoftwareGpu));
        assert!(soft_cpu.settled_software && soft_cpu.skip_word_fade_masks());
        assert!(soft_gpu.settled_software && soft_gpu.skip_word_fade_masks());

        let gpu_shadows = base.shadows_for(base.elevation.popover);
        assert!(gpu_shadows.iter().any(|s| s.blur > 0.0), "GPU popover elevation should include blurred shadow");
        let cpu_shadows = soft_cpu.shadows_for(soft_cpu.elevation.popover);
        assert!(cpu_shadows.iter().all(|s| s.blur <= 0.0), "settled software must skip all blurred shadows");
        assert!(cpu_shadows.len() < gpu_shadows.len(), "blurred layers must be dropped on settled software");

        let sc = SystemContrast {
            window: Color::BLACK,
            text: Color::WHITE,
            highlight: Color { r: 0.0, g: 1.0, b: 1.0, a: 1.0 },
            highlight_text: Color::BLACK,
            disabled: Color { r: 0.5, g: 0.5, b: 0.5, a: 1.0 },
            button: Color { r: 0.1, g: 0.1, b: 0.1, a: 1.0 },
            button_text: Color::WHITE,
            link: Color { r: 1.0, g: 1.0, b: 0.0, a: 1.0 },
        };
        let forced = base.with_system_contrast(Some(sc));
        assert!(forced.dark);
        assert_eq!(forced.background, sc.window);
        assert_eq!(forced.text, sc.text);
        assert_eq!(forced.accent, sc.highlight);
        assert_eq!(forced.accent_foreground, sc.highlight_text);
        assert_eq!(forced.accent_text, sc.link);
        assert_eq!(forced.text3, sc.disabled);
        assert_eq!(forced.control, sc.button);
        assert_eq!(forced.focus_ring, sc.highlight);
        assert_eq!(forced.fill_accent.rest, sc.highlight);
        assert_eq!(forced.fill_accent.foreground, sc.highlight_text);
    }

    #[test]
    fn forced_colors_consumer_ink_surface_pairs_preserve_wcag_aa_contrast() {
        let hex = |r: u8, g: u8, b: u8| to_color(Rgba::rgb(r, g, b));
        let palettes: [(&str, SystemContrast, bool); 6] = [
            (
                "Windows 11 Aquatic",
                SystemContrast {
                    window: hex(0x20, 0x20, 0x20),
                    text: hex(0xff, 0xff, 0xff),
                    highlight: hex(0x8e, 0xe3, 0xf0),
                    highlight_text: hex(0x26, 0x3b, 0x50),
                    disabled: hex(0xa6, 0xa6, 0xa6),
                    button: hex(0x20, 0x20, 0x20),
                    button_text: hex(0xff, 0xff, 0xff),
                    link: hex(0x75, 0xe9, 0xfc),
                },
                true,
            ),
            (
                "Windows 11 Desert",
                SystemContrast {
                    window: hex(0xff, 0xfa, 0xef),
                    text: hex(0x3d, 0x3d, 0x3d),
                    highlight: hex(0x90, 0x39, 0x09),
                    highlight_text: hex(0xff, 0xf5, 0xe3),
                    disabled: hex(0x6d, 0x6d, 0x6d),
                    button: hex(0xff, 0xfa, 0xef),
                    button_text: hex(0x3d, 0x3d, 0x3d),
                    link: hex(0x1c, 0x5e, 0x75),
                },
                false,
            ),
            (
                "Windows 11 Dusk",
                SystemContrast {
                    window: hex(0x2d, 0x32, 0x36),
                    text: hex(0xff, 0xff, 0xff),
                    highlight: hex(0xa1, 0xbf, 0xde),
                    highlight_text: hex(0x21, 0x2d, 0x3b),
                    disabled: hex(0xa6, 0xa6, 0xa6),
                    button: hex(0x2d, 0x32, 0x36),
                    button_text: hex(0xff, 0xff, 0xff),
                    link: hex(0x70, 0xeb, 0xde),
                },
                true,
            ),
            (
                "Windows 11 Night Sky",
                SystemContrast {
                    window: hex(0x00, 0x00, 0x00),
                    text: hex(0xff, 0xff, 0xff),
                    highlight: hex(0xd6, 0xb4, 0xfd),
                    highlight_text: hex(0x2b, 0x2b, 0x2b),
                    disabled: hex(0xa6, 0xa6, 0xa6),
                    button: hex(0x00, 0x00, 0x00),
                    button_text: hex(0xff, 0xff, 0xff),
                    link: hex(0x80, 0x80, 0xff),
                },
                true,
            ),
            (
                "Windows High Contrast Black (bright cyan/yellow)",
                SystemContrast {
                    window: Color::BLACK,
                    text: Color::WHITE,
                    highlight: hex(0x1a, 0xeb, 0xff),
                    highlight_text: Color::BLACK,
                    disabled: hex(0x3f, 0xf2, 0x3f),
                    button: Color::BLACK,
                    button_text: Color::WHITE,
                    link: hex(0xff, 0xff, 0x00),
                },
                true,
            ),
            (
                "Inverted button surface (light button on dark window)",
                SystemContrast {
                    window: Color::BLACK,
                    text: Color::WHITE,
                    highlight: hex(0xff, 0xff, 0x00),
                    highlight_text: Color::BLACK,
                    disabled: hex(0xa6, 0xa6, 0xa6),
                    button: Color::WHITE,
                    button_text: Color::BLACK,
                    link: hex(0x80, 0xff, 0xff),
                },
                true,
            ),
        ];

        let base = Pal::fallback(Scheme::Dark);
        for (name, sc, expected_dark) in palettes {
            let p = base.with_system_contrast(Some(sc));
            assert_eq!(p.dark, expected_dark, "{name}: dark flag");
            let pairs = [
                ("text on background", p.text, p.background),
                ("text on control (button.rs Muted)", p.text, p.control),
                ("text on control_hover (button.rs hover)", p.text, p.control_hover),
                ("text on control_active (button.rs active)", p.text, p.control_active),
                ("toolbar_icon on control_hover", p.toolbar_icon, p.control_hover),
                ("text on list_hover (chat_row.rs hover)", p.text, p.list_hover),
                ("text on list_selection (chat_row.rs / appearance.rs checked)", p.text, p.list_selection),
                ("text2 on control (widgets.rs unchecked radio)", p.text2, p.control),
                (
                    "fill_accent.foreground on fill_accent.rest (Primary button)",
                    p.fill_accent.foreground,
                    p.fill_accent.rest,
                ),
                ("accent_text on background (links)", p.accent_text, p.background),
            ];
            for (pair_name, fg, bg) in pairs {
                let ratio = contrast_ratio(fg, bg);
                assert!(
                    ratio >= 4.5,
                    "{name}: {pair_name} contrast ratio {ratio:.2}:1 is below WCAG AA 4.5:1 (fg={fg:?}, bg={bg:?})"
                );
            }
            assert_ne!(p.list_hover, p.background, "{name}: list_hover should stay visually distinct from window");
            assert_ne!(
                p.list_selection, p.list_hover,
                "{name}: list_selection should stay visually distinct from list_hover"
            );
        }
    }
}
