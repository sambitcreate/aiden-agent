//! Tree, rect and pixel goldens (nextest `binary(golden)`, `cargo xtask test --profile golden`).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing elements")]

use aiden_rune_test::{Harness, RENDER_SCALE, pixel_goldens_enabled};
use aiden_theme::Scheme;
use aiden_ui::components::button::{Button, Variant};
use aiden_ui::{Pal, Type};

/// The top-left corner of the accent `Save` button in
/// `rust/parity/reference/design/button-variants/aiden-light-14/reference.png` (2x): the
/// background pixels in each of its first 23 rows, the CSS squircle at `--radius-button: 16px`.
const REFERENCE_CORNER_ROWS: [f32; 23] = [
    16.23, 11.02, 8.65, 6.96, 5.66, 4.70, 3.86, 3.15, 2.58, 2.09, 1.74, 1.42, 1.14, 0.92, 0.68, 0.55, 0.44, 0.33, 0.24,
    0.18, 0.13, 0.07, 0.04,
];

fn view(_: &(), _: &mut rune::Cx<()>) -> rune::El {
    let (p, t) = (Pal::fallback(Scheme::Light), Type::at(14.0, 12.0));
    rune::el()
        .fill(p.window_base)
        .padding(20.0)
        .items_start()
        .child(Button::<()>::new("save", "Save").variant(Variant::Accent).build(&p, &t))
}

/// Per-row background coverage of the top-left corner of `rect` (device pixels), over the
/// first 20 px of each row: inside the button's 12 pt padding, clear of the label.
fn corner_rows(snap: &aiden_rune_test::Snap, rect: [f32; 4], rows: usize) -> Vec<f32> {
    let px = |x: usize, y: usize| {
        let i = (y * snap.width as usize + x) * 4;
        [f32::from(snap.rgba[i]), f32::from(snap.rgba[i + 1]), f32::from(snap.rgba[i + 2])]
    };
    let (x0, y0) = ((rect[0] * RENDER_SCALE).round() as usize, (rect[1] * RENDER_SCALE).round() as usize);
    let h = (rect[3] * RENDER_SCALE).round() as usize;
    let bg = px(x0.saturating_sub(4), y0 + h / 2);
    let fill = px(x0 + 6, y0 + h / 2);
    let span: f32 = (0..3).map(|c| (fill[c] - bg[c]).abs()).sum();
    (0..rows)
        .map(|dy| {
            (0..20)
                .map(|dx| {
                    let p = px(x0 + dx, y0 + dy);
                    let towards_fill: f32 = (0..3).map(|c| (p[c] - bg[c]).abs()).sum::<f32>() / span;
                    1.0 - towards_fill.clamp(0.0, 1.0)
                })
                .sum()
        })
        .collect()
}

/// The button squircle keeps the CSS silhouette, not a capsule: Rune's continuous corners at the
/// raw 16 pt radius clamp to a pill on a 32 pt button.
#[test]
fn button_corner_matches_the_css_squircle() {
    if !pixel_goldens_enabled("button corner") {
        return;
    }
    let mut h = Harness::mount_scaled((), view, (200.0, 100.0), false, RENDER_SCALE);
    let rect = h.by_key("save").expect("button").info.rect;
    assert!((rect[3] - 32.0).abs() < 0.5, "the default button is 32 pt tall");
    let Some(snap) = h.snap() else { return };
    // Rows below 21 reach the label's ascenders; the corner is done by then.
    let rows = corner_rows(&snap, rect, 21);
    let area: f32 = rows.iter().sum();
    let reference: f32 = REFERENCE_CORNER_ROWS[..21].iter().sum();
    assert!((area - reference).abs() < 8.0, "corner area {area:.1} px² vs the reference's {reference:.1}: {rows:?}");
    for (i, (got, want)) in rows.iter().zip(REFERENCE_CORNER_ROWS).enumerate() {
        assert!((got - want).abs() < 1.5, "row {i}: {got:.2} px vs {want:.2}: {rows:?}");
    }
    // A capsule still rounds 2-3 px per row here (half of 64 px); the squircle is done.
    assert!(rows[17..].iter().all(|r| *r < 0.5), "no capsule: {rows:?}");
}
