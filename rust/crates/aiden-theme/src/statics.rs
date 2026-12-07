//! The CSS custom-property cascade of `renderer/styles.css` as plain lookups.
//!
//! In Electron, `<html>` carries three layers: the `@theme inline` aliases (`--color-*`,
//! `--radius-*`, `--text-*`), the static `:root` / `:root.dark` values, and the 69 tokens
//! `applyAppearanceConfig` writes inline (which win). [`Cascade`] reproduces that order, resolves
//! `var(--x)` references, and exposes the typed helpers components need: colours, shadows, the
//! type scale at a UI font size, and motion durations folded with Reduce Motion.

use crate::config::Scheme;
use crate::generated::{ELEVATION_DARK, ELEVATION_LIGHT, MOTION, STATIC_DARK, STATIC_LIGHT, THEME_INLINE, TYPE_STEPS};
use crate::mixes::parse_css_color;
use crate::resolve::ResolvedTokens;
use crate::tokens::{Elevations, Rgba, StepOffset};

/// The deepest `var()` chain followed before giving up (styles.css nests at most three).
const MAX_VAR_DEPTH: usize = 8;

/// The static `:root` block for a scheme.
pub fn static_block(scheme: Scheme) -> &'static [(&'static str, &'static str)] {
    match scheme {
        Scheme::Light => STATIC_LIGHT,
        Scheme::Dark => STATIC_DARK,
    }
}

/// `--elevation-*` for a scheme.
pub fn elevations(scheme: Scheme) -> &'static Elevations {
    match scheme {
        Scheme::Light => &ELEVATION_LIGHT,
        Scheme::Dark => &ELEVATION_DARK,
    }
}

fn lookup(list: &'static [(&'static str, &'static str)], name: &str) -> Option<&'static str> {
    list.iter().find(|(k, _)| *k == name).map(|(_, v)| *v)
}

/// The computed custom properties of `<html>` for one applied appearance.
#[derive(Clone, Copy, Debug)]
pub struct Cascade<'a> {
    scheme: Scheme,
    tokens: Option<&'a ResolvedTokens>,
}

impl<'a> Cascade<'a> {
    /// The cascade before any appearance is applied (static fallbacks only).
    pub fn fallback(scheme: Scheme) -> Self {
        Self { scheme, tokens: None }
    }

    /// The cascade with the resolved tokens written inline.
    pub fn applied(scheme: Scheme, tokens: &'a ResolvedTokens) -> Self {
        Self { scheme, tokens: Some(tokens) }
    }

    /// The scheme.
    pub fn scheme(&self) -> Scheme {
        self.scheme
    }

    /// The declared value of `name` (`--surface-popover`), without resolving `var()`.
    pub fn declared(&self, name: &str) -> Option<&'a str> {
        if let Some(v) = self.tokens.and_then(|t| t.get(name)) {
            return Some(v);
        }
        // `:root.dark` matches `<html>` together with `:root`, so a property only `:root` declares
        // (`--text-match`, `--focus-ring`, the Bot avatar colours) still applies in dark.
        lookup(static_block(self.scheme), name)
            .or_else(|| lookup(STATIC_LIGHT, name))
            .or_else(|| lookup(THEME_INLINE, name))
    }

    /// The value of `name` with every whole-value `var(--x)` followed.
    pub fn value(&self, name: &str) -> Option<&'a str> {
        let mut current = self.declared(name)?;
        for _ in 0..MAX_VAR_DEPTH {
            match var_target(current) {
                Some(next) => current = self.declared(next)?,
                None => return Some(current),
            }
        }
        None
    }

    /// The colour of `name` (`--color-fill-accent`, `--surface-scrim`), if it is one.
    pub fn color(&self, name: &str) -> Option<Rgba> {
        self.value(name).and_then(parse_css_color)
    }
}

/// `var(--x)` → `--x`; anything else (including `var()` inside a larger value) → `None`.
pub fn var_target(value: &str) -> Option<&str> {
    let inner = value.trim().strip_prefix("var(")?.strip_suffix(')')?.trim();
    inner.starts_with("--").then_some(inner)
}

/// One resolved text step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStep {
    /// Font size in px.
    pub size: f32,
    /// Line height in px.
    pub line_height: f32,
}

/// The eight `text-*` utilities at one `--ui-font-size`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypeScale {
    pub heading1: TextStep,
    pub heading2: TextStep,
    pub large_strong: TextStep,
    pub regular: TextStep,
    pub strong: TextStep,
    pub small: TextStep,
    pub small_strong: TextStep,
    pub mini: TextStep,
}

fn step(base: f32, offset: StepOffset) -> TextStep {
    TextStep { size: base + offset.size, line_height: base + offset.line_height }
}

impl TypeScale {
    /// `calc(var(--ui-font-size) ± n)` for every step.
    pub fn at(ui_font_size: f32) -> Self {
        let s = TYPE_STEPS;
        Self {
            heading1: step(ui_font_size, s.heading1),
            heading2: step(ui_font_size, s.heading2),
            large_strong: step(ui_font_size, s.large_strong),
            regular: step(ui_font_size, s.regular),
            strong: step(ui_font_size, s.strong),
            small: step(ui_font_size, s.small),
            small_strong: step(ui_font_size, s.small_strong),
            mini: step(ui_font_size, s.mini),
        }
    }
}

/// `--motion-*` durations in ms after `:root[data-reduce-motion="true"]` (every duration 0 ms).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Durations {
    pub small: f32,
    pub fast: f32,
    pub exit: f32,
    pub large: f32,
}

impl Durations {
    /// The durations under the folded Reduce Motion.
    pub fn new(reduce_motion: bool) -> Self {
        if reduce_motion {
            let r = MOTION.reduced_ms;
            Self { small: r, fast: r, exit: r, large: r }
        } else {
            Self { small: MOTION.small_ms, fast: MOTION.fast_ms, exit: MOTION.exit_ms, large: MOTION.large_ms }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn var_chains_follow_to_a_value() {
        let c = Cascade::fallback(Scheme::Light);
        assert_eq!(c.value("--color-match"), lookup(STATIC_LIGHT, "--accent-text"));
        assert_eq!(var_target("calc(var(--ui-font-size) + 2px)"), None);
    }

    #[test]
    fn dark_inherits_root_only_properties() {
        // `:root { --text-match: var(--accent-text) }` applies under `:root.dark` too, resolving
        // through the dark accent; before, dark search matches painted transparent.
        let c = Cascade::fallback(Scheme::Dark);
        assert_eq!(c.value("--text-match"), lookup(STATIC_DARK, "--accent-text"));
        assert!(c.color("--color-match").is_some_and(|rgba| rgba.a > 0.0));
        assert_eq!(c.value("--bot-avatar-lilac"), lookup(STATIC_LIGHT, "--bot-avatar-lilac"));
        // A property both blocks declare keeps the dark value.
        assert_eq!(c.value("--text-primary"), lookup(STATIC_DARK, "--text-primary"));
    }

    #[test]
    fn type_scale_offsets_follow_ui_size() {
        let t = TypeScale::at(14.0);
        assert_eq!(t.heading1, TextStep { size: 24.0, line_height: 32.0 });
        assert_eq!(t.mini, TextStep { size: 10.0, line_height: 14.0 });
    }
}
