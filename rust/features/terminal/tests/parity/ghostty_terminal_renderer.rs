//! port-of: renderer/lib/ghostty-terminal/renderer.test.ts

use aiden_feature_terminal::grid::{DEFAULT_CELL_H, DEFAULT_CELL_W};
use aiden_feature_terminal::{RowPlan, TerminalColors, plan_row};
use aiden_terminal::VtScreen;
use aiden_theme::config::Scheme;
use aiden_theme::statics::Cascade;

/// What the first line of `output` draws on a 20×2 terminal with the cursor off.
fn drawn(output: &str) -> RowPlan {
    let mut vt = VtScreen::new(20, 2);
    vt.write_bytes(output.as_bytes(), 0);
    let colors = TerminalColors::from_cascade(Cascade::fallback(Scheme::Dark));
    plan_row(&vt.visible_rows()[0], None, None, &colors)
}

/// ts: solid powerline separators fill their whole cell instead of drawing a font glyph
#[test]
fn solid_powerline_separators_fill_their_whole_cell_instead_of_drawing_a_font_glyph() {
    let plan = drawn("ab\u{E0B0}cd\u{E0B2}");
    assert!(!plan.text.contains(['\u{E0B0}', '\u{E0B2}']), "the font never draws a separator");
    assert!(plan.pinned.is_empty());
    assert_eq!(plan.text.split_whitespace().collect::<Vec<_>>(), ["ab", "cd"]);
    let left = |column: u8| f32::from(column) * DEFAULT_CELL_W;
    let shapes: Vec<_> = plan.triangles.iter().map(|(points, _)| *points).collect();
    assert_eq!(
        shapes,
        [
            [[left(2), 0.0], [left(2) + DEFAULT_CELL_W, DEFAULT_CELL_H / 2.0], [left(2), DEFAULT_CELL_H]],
            [
                [left(5) + DEFAULT_CELL_W, 0.0],
                [left(5), DEFAULT_CELL_H / 2.0],
                [left(5) + DEFAULT_CELL_W, DEFAULT_CELL_H]
            ],
        ]
    );
}

/// ts: other private-use prompt glyphs still draw from the font
#[test]
fn other_private_use_prompt_glyphs_still_draw_from_the_font() {
    let plan = drawn("\u{E0A0} main");
    assert!(plan.triangles.is_empty());
    assert!(plan.text.contains('\u{E0A0}'));
}
