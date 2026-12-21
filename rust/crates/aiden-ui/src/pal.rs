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
use rune::{Color, Shadow};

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
}
