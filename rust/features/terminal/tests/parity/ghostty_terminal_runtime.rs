//! port-of: renderer/lib/ghostty-terminal/runtime.test.ts

use aiden_feature_terminal::{TerminalColors, indexed_color};
use aiden_theme::Rgba;
use aiden_theme::config::Scheme;
use aiden_theme::mixes::parse_css_color;
use aiden_theme::statics::Cascade;
use rune::Color;

fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::p3(f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0)
}

/// ts: theme color parsing accepts hex and rgb tokens
#[test]
fn theme_color_parsing_accepts_hex_and_rgb_tokens() {
    let bytes = |c: Rgba| [c.r, c.g, c.b];
    assert_eq!(parse_css_color("#0a84ff").map(bytes), Some([0x0a, 0x84, 0xff]));
    assert_eq!(parse_css_color("rgb(10, 132, 255)").map(bytes), Some([0x0a, 0x84, 0xff]));
    // The caller's fallback stands in for anything that is not a colour.
    assert_eq!(parse_css_color("not-a-color"), None);
}

/// ts: theme conversion preserves the ANSI palette and fills all 256 entries
#[test]
fn theme_conversion_preserves_the_ansi_palette_and_fills_all_256_entries() {
    for scheme in [Scheme::Light, Scheme::Dark] {
        let colors = TerminalColors::from_cascade(Cascade::fallback(scheme));
        let palette: Vec<Color> = (0..=u8::MAX).map(|index| indexed_color(index, &colors)).collect();
        assert_eq!(palette.len(), 256);
        assert_eq!(palette[..16], colors.ansi, "the theme's own 16 colours come first, unchanged");
        assert_eq!(palette[16], rgb(0, 0, 0));
        assert_eq!(palette[231], rgb(255, 255, 255));
        assert_eq!(palette[255], rgb(238, 238, 238));
    }
}
