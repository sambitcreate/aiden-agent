//! port-of: renderer/design/font-availability.test.ts

use std::collections::HashMap;

use aiden_feature_design_mode::canvas_core::font_availability::{
    FontAvailabilityProbe, FontMeasurer, font_available_default,
};
use pretty_assertions::assert_eq;

struct FakeMeasurer {
    installed: HashMap<String, f64>,
    fonts: Vec<String>,
}

impl FakeMeasurer {
    fn new(entries: &[(&str, f64)]) -> Self {
        Self { installed: entries.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect(), fonts: Vec::new() }
    }
}

impl FontMeasurer for FakeMeasurer {
    fn measure(&mut self, font: &str, text: &str) -> Result<f64, String> {
        self.fonts.push(font.to_owned());
        assert!(!text.is_empty(), "a probe string is measured");
        let rest = font.split_once(char::is_whitespace).map_or(font, |(_, r)| r.trim_start());
        let families: Vec<&str> = rest.split(',').map(str::trim).collect();
        let first_raw = families.first().copied().unwrap_or("");
        let first = first_raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(first_raw);
        if let Some(&width) = self.installed.get(first) {
            return Ok(width);
        }
        let fallback = families.last().copied().unwrap_or("");
        let generic = match fallback {
            "monospace" => 600.0,
            "serif" => 520.0,
            _ => 0.0,
        };
        Ok(generic)
    }
}

/// ts: a family whose widths equal monospace and serif alone isn't available
#[test]
fn a_family_whose_widths_equal_monospace_and_serif_alone_isnt_available() {
    let mut probe = FontAvailabilityProbe::new(FakeMeasurer::new(&[]));
    assert!(!probe.font_available("Aiden Missing Font Zz"));
    assert!(!probe.measurer().fonts.is_empty());
}

/// ts: a family that changes either width is available
#[test]
fn a_family_that_changes_either_width_is_available() {
    let mut probe = FontAvailabilityProbe::new(FakeMeasurer::new(&[("Inter", 540.0)]));
    assert!(probe.font_available("Inter"));

    let mut same_as_serif = FontAvailabilityProbe::new(FakeMeasurer::new(&[("Georgia", 520.0)]));
    assert!(same_as_serif.font_available("Georgia"));

    let mut same_as_mono = FontAvailabilityProbe::new(FakeMeasurer::new(&[("Menlo", 600.0)]));
    assert!(same_as_mono.font_available("Menlo"));
}

/// ts: generic families are available without measuring
#[test]
fn generic_families_are_available_without_measuring() {
    let mut probe = FontAvailabilityProbe::new(FakeMeasurer::new(&[]));
    for generic in [
        "serif",
        "sans-serif",
        "monospace",
        "system-ui",
        "ui-monospace",
        "ui-sans-serif",
        "cursive",
        "fantasy",
        "math",
        "emoji",
        "Sans-Serif",
    ] {
        assert!(probe.font_available(generic), "{generic}");
    }
    assert!(probe.font_available("sans-serif, Aiden Missing Font Zz"));
    assert!(probe.measurer().fonts.is_empty());
}

/// ts: only the first family of a list is probed, and results are cached per family
#[test]
fn only_the_first_family_of_a_list_is_probed_and_results_are_cached_per_family() {
    let mut probe = FontAvailabilityProbe::new(FakeMeasurer::new(&[("Inter", 540.0)]));
    assert!(!probe.font_available("Aiden Missing Font Zz, Inter, sans-serif"));
    assert!(!probe.measurer().fonts.is_empty());
    assert!(probe.measurer().fonts.iter().all(|f| !f.contains("Inter")));

    let after_first = probe.measurer().fonts.len();
    assert!(!probe.font_available("'Aiden Missing Font Zz'"));
    assert!(!probe.font_available("Aiden Missing Font Zz, serif"));
    assert_eq!(probe.measurer().fonts.len(), after_first);

    assert!(probe.font_available("Inter"));
    assert!(probe.measurer().fonts.len() > after_first);
}

/// ts: a family safeStylesFontFamily refuses isn't available and the measurer is never called
#[test]
fn a_family_safe_styles_font_family_refuses_isnt_available_and_the_measurer_is_never_called() {
    let mut probe = FontAvailabilityProbe::new(FakeMeasurer::new(&[("x", 999.0)]));
    for hostile in ["x; color: red", "'x'; color: red; 'y'", "x\"), url(y", "a{}", ""] {
        assert!(!probe.font_available(hostile), "{hostile:?}");
    }
    assert!(probe.measurer().fonts.is_empty());
}

/// ts: the font string handed to the measurer is built from safeStylesFontFamily's quoted family
#[test]
fn the_font_string_handed_to_the_measurer_is_built_from_safe_styles_font_familys_quoted_family() {
    let mut probe = FontAvailabilityProbe::new(FakeMeasurer::new(&[]));
    let _ = probe.font_available("  'Helvetica Neue'  , Arial");
    let with_family: Vec<&String> = probe.measurer().fonts.iter().filter(|f| f.contains("Helvetica")).collect();
    assert!(with_family.len() >= 2);
    for font in &with_family {
        assert!(
            font.ends_with(" \"Helvetica Neue\", monospace") || font.ends_with(" \"Helvetica Neue\", serif"),
            "unexpected font string: {font}"
        );
    }
    assert!(with_family.iter().any(|f| f.ends_with(", monospace")));
    assert!(with_family.iter().any(|f| f.ends_with(", serif")));
    assert!(probe.measurer().fonts.iter().all(|f| !f.contains('\'')));
}

/// ts: a measurer that throws counts as available
#[test]
fn a_measurer_that_throws_counts_as_available() {
    let mut probe =
        FontAvailabilityProbe::new(|_: &str, _: &str| -> Result<f64, String> { Err("no 2D context".into()) });
    assert!(probe.font_available("Aiden Missing Font Zz"));
}

/// ts: the default measurer, with no 2D canvas to measure on, counts a family as available
#[test]
fn the_default_measurer_with_no_2d_canvas_to_measure_on_counts_a_family_as_available() {
    assert!(font_available_default("Aiden Missing Font Zz"));
}
