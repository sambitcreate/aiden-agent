//! Rust-only: the colours of what is drawn on the design canvas.

use aiden_theme::mixes::srgb_mix;

use super::*;
use crate::visuals::mixed_colours::{MODES, Shot, token};

/// `designFillVar` mixes a colour into the canvas background, so neither the page under a shape nor
/// a page's own surface shows through. The pictures show the selected shape and the selected page.
#[test]
fn colours_on_the_canvas_are_softened_over_its_background() {
    use aiden_feature_design_mode::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY;
    let soft = |mode, chart| srgb_mix(token(mode, chart), token(mode, "--surface-background"), 18.0);

    let mut app = open_design_chat();
    click_tool(&mut app, "Frame");
    drag_through(&mut app, &[(60.0, 120.0), (420.0, 380.0)]);
    app.press("r");
    drag_through(&mut app, &[(100.0, 180.0), (300.0, 320.0)]);
    app.wait_until("the page and the shape", |a| saved_frames(a).len() == 2);
    let [x, y, _, _] = pane(&app);
    let (in_shape, in_page) = ((x + 130.0, y + 210.0), (x + 380.0, y + 340.0));
    for mode in MODES {
        let Some(shot) = Shot::take(&mut app, mode, "design-selected-shape") else { return };
        shot.expect(&format!("{mode:?}, the shape"), in_shape, soft(mode, "--chart-1"));
        shot.expect(&format!("{mode:?}, the page"), in_page, token(mode, "--surface-popover"));
    }

    click_on_canvas(&mut app, (380.0, 350.0));
    app.h.focus(CANVAS_REGION_KEY);
    app.press("i");
    app.wait_until("the side panel", |a| side_panel(a).is_some());
    choose_in_panel(&mut app, "Background", "Teal");
    app.wait_until("the saved colour", |a| saved_frames(a).iter().any(|f| field(f, "fill") == Some("teal")));
    for mode in MODES {
        let Some(shot) = Shot::take(&mut app, mode, "design-selected-page") else { return };
        shot.expect(&format!("{mode:?}, a page with a colour"), in_page, soft(mode, "--chart-6"));
    }
}
