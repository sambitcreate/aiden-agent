//! Local font availability probing for `DESIGN.md` Styles frames
//! (`renderer/design/font-availability.ts`).
//!
//! Probes only the first family of a `font-family` stack, quoted via
//! `aiden_design_core::styles_frame::safe_styles_font_family`, comparing widths against
//! `monospace` and `serif`. A measurer that fails counts as available (uncached).

use std::collections::HashMap;

use aiden_design_core::styles_frame::{is_generic_font_family, safe_styles_font_family};

const PROBE_TEXT: &str = "mmmmmmmmmmlli WMwQ@#0123456789";
const PROBE_SIZE: &str = "72px";
const FALLBACKS: [&str; 2] = ["monospace", "serif"];

/// Measures the rendered pixel width of `text` in CSS `font`, or returns `Err` when unavailable.
pub trait FontMeasurer {
    /// Measures `text` using CSS font string `font`.
    fn measure(&mut self, font: &str, text: &str) -> Result<f64, String>;
}

impl<F> FontMeasurer for F
where
    F: FnMut(&str, &str) -> Result<f64, String>,
{
    fn measure(&mut self, font: &str, text: &str) -> Result<f64, String> {
        self(font, text)
    }
}

/// Default headless measurer: with no 2D canvas available, returns an error so every valid family
/// counts as available.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnavailableFontMeasurer;

impl FontMeasurer for UnavailableFontMeasurer {
    fn measure(&mut self, _font: &str, _text: &str) -> Result<f64, String> {
        Err("No 2D canvas context.".to_owned())
    }
}

/// Per-measurer cache of probed font family availability (`fontAvailable`).
#[derive(Debug, Default)]
pub struct FontAvailabilityProbe<M = UnavailableFontMeasurer> {
    measurer: M,
    cache: HashMap<String, bool>,
}

impl FontAvailabilityProbe<UnavailableFontMeasurer> {
    /// Creates a probe backed by the default unavailable headless measurer.
    pub fn headless() -> Self {
        Self { measurer: UnavailableFontMeasurer, cache: HashMap::new() }
    }
}

impl<M: FontMeasurer> FontAvailabilityProbe<M> {
    /// Creates a probe backed by a custom measurer.
    pub fn new(measurer: M) -> Self {
        Self { measurer, cache: HashMap::new() }
    }

    /// Borrows the underlying measurer.
    pub fn measurer(&self) -> &M {
        &self.measurer
    }

    /// Whether the first family of `family` is installed (`fontAvailable`).
    ///
    /// Values refused by `safe_styles_font_family` return `false` without invoking the measurer;
    /// generic families return `true` without invoking the measurer; measurer errors return `true`
    /// without caching.
    pub fn font_available(&mut self, family: &str) -> bool {
        let Some(safe) = safe_styles_font_family(family) else {
            return false;
        };
        let Some(first) = safe.families.first() else {
            return false;
        };
        if is_generic_font_family(first) {
            return true;
        }
        let key = first.to_lowercase();
        if let Some(&known) = self.cache.get(&key) {
            return known;
        }
        let Some(quoted) = safe_styles_font_family(first).map(|s| s.css) else {
            return false;
        };
        let mut available = false;
        for fallback in FALLBACKS {
            let probe_font = format!("{PROBE_SIZE} {quoted}, {fallback}");
            let base_font = format!("{PROBE_SIZE} {fallback}");
            let Ok(with_family) = self.measurer.measure(&probe_font, PROBE_TEXT) else {
                return true;
            };
            let Ok(without_family) = self.measurer.measure(&base_font, PROBE_TEXT) else {
                return true;
            };
            if with_family != without_family {
                available = true;
                break;
            }
        }
        self.cache.insert(key, available);
        available
    }
}

/// Convenience wrapper for a one-off probe using the default headless measurer (`fontAvailable`).
pub fn font_available_default(family: &str) -> bool {
    FontAvailabilityProbe::headless().font_available(family)
}
