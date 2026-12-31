//! Where presses land: a frame's title row, the frame under the pointer, and the top bar on a
//! narrow canvas.

use std::collections::BTreeMap;

use aiden_feature_design_mode::canvas_shell::design_canvas_state::DesignCanvasShell;
use aiden_feature_design_mode::canvas_shell::design_canvas_view::design_canvas_view_with;
use aiden_rune_test::Harness;

use crate::design_canvas::{ShellTestHost, default_backend, doc_with_frames, file_frame, mount_canvas};
use crate::support::test_theme;

fn center(h: &Harness<ShellTestHost>, key: &str) -> (f32, f32) {
    let [x, y, w, ht] = h.by_key(key).unwrap_or_else(|| panic!("{key} is drawn")).info.rect;
    (x + w / 2.0, y + ht / 2.0)
}

/// Two small pages side by side.
fn two_pages() -> Harness<ShellTestHost> {
    let mut left = file_frame("left", "left.html", "Left", 100.0, 150.0);
    let mut right = file_frame("right", "right.html", "Right", 600.0, 150.0);
    for frame in [&mut left, &mut right] {
        frame.w = 400.0;
        frame.h = 300.0;
    }
    mount_canvas(doc_with_frames(vec![left, right]), false, default_backend(), BTreeMap::new())
}

#[test]
fn a_frames_title_selects_on_a_click_and_renames_on_a_double_click() {
    let mut h = two_pages();
    let (x, y) = center(&h, "frame-title-left");
    h.click_at(x, y);
    assert!(h.state().selection.contains("left"));
    assert_eq!(h.state().renaming_frame, None);
    h.click_at(x, y);
    assert_eq!(h.state().renaming_frame.as_deref(), Some("left"));
}

#[test]
fn a_comment_lands_where_its_own_frame_was_pressed() {
    let mut h = two_pages();
    assert!(h.click("tool-comment"));
    // The frame drawn last must not move a press on the other one.
    let (x, y) = center(&h, "frame-node-left");
    h.click_at(x, y);
    // No page answers here, so the box opens once the canvas stops waiting for one.
    h.update(|s, tx| s.poll(1_000, tx));
    h.update(|s, tx| s.poll(5_000, tx));
    h.update(|s, _| {
        s.comment_dialog.as_mut().expect("the comment box").note = rune::TextEdit::new("Here");
        s.save_comment_dialog();
    });
    let doc = h.state().shown_doc().expect("the canvas");
    let comment = &doc.comments[0];
    assert_eq!(comment.frame_id.as_deref(), Some("left"));
    assert!((comment.x - 200.0).abs() < 1.0, "{comment:?}");
    assert!((comment.y - 150.0).abs() < 30.0, "{comment:?}");
}

#[test]
fn the_top_bar_takes_clicks_on_a_narrow_canvas() {
    let ipc = default_backend().shared();
    let shell = DesignCanvasShell::new("ws-1", "chat-1", false, ipc.clone(), BTreeMap::new());
    let mut h = Harness::mount(
        ShellTestHost { shell, ipc },
        |host, _| {
            let (pal, ty, motion) = test_theme(false);
            design_canvas_view_with(host, &pal, &ty, &motion)
        },
        (440.0, 800.0),
        false,
    );
    h.update(|s, _| s.set_view_size((440.0, 800.0)));
    let open = h.state().panel.open;
    let name = if open { "Hide side panel" } else { "Show side panel" };
    let button = h.by_role("button", name).expect("the panel button");
    let (x, y) = center(&h, button.key());
    h.click_at(x, y);
    assert_eq!(h.state().panel.open, !open);
}

/// Beside the open side panel the canvas can be narrower than its actions. They run over the
/// panel's edge then, so its own button still closes it (`StudioCanvas` floats them).
#[test]
fn the_side_panel_closes_from_its_button_however_narrow_the_canvas_is() {
    for width in [590.0_f32, 420.0] {
        let ipc = default_backend().shared();
        let mut shell = DesignCanvasShell::new("ws-1", "chat-1", true, ipc.clone(), BTreeMap::new());
        shell.panel.open = true;
        let mut h = Harness::mount(
            ShellTestHost { shell, ipc },
            |host, _| {
                let (pal, ty, motion) = test_theme(false);
                design_canvas_view_with(host, &pal, &ty, &motion)
            },
            (width, 800.0),
            false,
        );
        h.update(|s, _| s.set_view_size((f64::from(width) - 352.0, 800.0)));
        let button = h.by_role("button", "Hide side panel").expect("the panel button");
        assert!(h.hittable(&button), "{width}: {:?}", button.info.rect);
        let (x, y) = center(&h, button.key());
        h.click_at(x, y);
        assert!(!h.state().panel.open, "{width}");
    }
}

/// The pane narrows at once when the side panel opens, and its tools with it: a bar that slid over
/// the panel would take the first press meant for one of its tabs.
#[test]
fn the_tools_stand_beside_the_side_panel_from_its_first_frame() {
    let ipc = default_backend().shared();
    let shell = DesignCanvasShell::new("ws-1", "chat-1", true, ipc.clone(), BTreeMap::new());
    let mut h = Harness::mount(
        ShellTestHost { shell, ipc },
        |host, _| {
            let (pal, ty, motion) = test_theme(false);
            design_canvas_view_with(host, &pal, &ty, &motion)
        },
        (900.0, 800.0),
        true,
    );
    h.settle();
    let button = h.by_role("button", "Show side panel").expect("the panel button");
    h.click_node(&button);
    h.advance(16.0);
    let opening = h.by_role("toolbar", "Canvas view").expect("the actions").info.rect;
    let tab = h.by_role("radio", "Tweaks").expect("the panel's tab");
    assert!(h.hittable(&tab), "{:?} under {opening:?}", tab.info.rect);
    h.settle();
    assert_eq!(h.by_role("toolbar", "Canvas view").expect("the actions").info.rect, opening);
}
