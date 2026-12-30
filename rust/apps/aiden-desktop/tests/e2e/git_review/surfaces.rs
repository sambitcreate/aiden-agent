//! Rust-only: what the diff of Review is drawn on.
//!
//! `review-panel.tsx` puts the lines on `bg-background` and the file's name on the panel's own
//! `bg-popover`, light and dark, docked and floating.

use super::comments::reviewed_header;
use super::*;
use crate::visuals::mixed_colours::{MODES, Shot, token};

#[test]
fn the_diff_lies_on_the_windows_background_and_its_header_on_the_panels() {
    let (mut app, _) = reviewed_header();
    for (panel, width) in [("docked", 1440.0), ("floating", 900.0)] {
        app.resize((width, 800.0));
        assert_eq!(app.state().shell.docked_right_panel, panel == "docked", "the panel at {width} points");
        for layout in ["unified", "split"] {
            app.h.click(&format!("{REVIEW_DIFF_MODE_KEY}-{layout}"));
            for mode in MODES {
                let Some(shot) = Shot::take(&mut app, mode, &format!("review-{panel}-{layout}")) else { return };
                let [x, y, w, h] = app.h.by_key(REVIEW_DIFF_VIEW_KEY).expect("the diff").info.rect;
                let what = format!("{panel} {layout} {mode:?}");
                shot.expect(
                    &format!("{what}, under the lines"),
                    (x + w / 2.0, y + h - 8.0),
                    token(mode, "--surface-background"),
                );
                shot.expect(
                    &format!("{what}, the file's header"),
                    (x + w * 0.6, y + 8.0),
                    token(mode, "--surface-popover"),
                );
            }
        }
    }
}
