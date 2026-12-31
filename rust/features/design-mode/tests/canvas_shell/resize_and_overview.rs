//! The handles around a selected item and the overview map.

use std::collections::BTreeMap;

use aiden_feature_design_mode::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY;
use aiden_rune_test::Harness;

use crate::design_canvas::{ShellTestHost, doc_with_frames, mount_canvas, note_frame, running_app_backend};

/// Drags the element `key` by (`dx`, `dy`) with the pointer.
fn drag_by(h: &mut Harness<ShellTestHost>, key: &str, dx: f32, dy: f32) {
    let (x, y) = h.by_key(key).unwrap_or_else(|| panic!("{key}")).center();
    h.rt.pointer_move(x, y);
    h.rt.frame(0.0);
    h.rt.pointer_down(x, y);
    h.rt.frame(0.0);
    for part in [0.5, 1.0] {
        h.rt.pointer_move(x + dx * part, y + dy * part);
        h.rt.frame(0.0);
    }
    h.rt.pointer_up(x + dx, y + dy);
    h.rt.frame(0.0);
}

/// Every side and corner of a selected item resizes it, and the opposite side stays where it is.
#[test]
fn each_side_and_corner_resizes_a_note_and_keeps_the_opposite_one() {
    let cases = [
        ("left", -30.0, 0.0),
        ("right", 30.0, 0.0),
        ("top", 0.0, -20.0),
        ("bottom", 0.0, 20.0),
        ("corner", 30.0, 20.0),
        ("corner-top-left", -30.0, -20.0),
        ("corner-top-right", 30.0, -20.0),
        ("corner-bottom-left", -30.0, 20.0),
    ];
    for (handle, dx, dy) in cases {
        let doc = doc_with_frames(vec![note_frame("n1", "Note", "Text", 160.0, 160.0)]);
        let mut h = mount_canvas(doc, false, running_app_backend(&[]), BTreeMap::new());
        h.update(|s, _| {
            s.selection.insert("n1".into());
        });
        let was = h.state().shown_doc().unwrap().frames[0].clone();
        drag_by(&mut h, &format!("resize-handle-{handle}-n1"), dx, dy);
        let now = h.state().shown_doc().unwrap().frames[0].clone();
        let near = |a: f64, b: f64| (a - b).abs() < 1.5;
        assert!(near(now.w, was.w + f64::from(dx.abs())), "{handle}: width {} -> {}", was.w, now.w);
        assert!(near(now.h, was.h + f64::from(dy.abs())), "{handle}: height {} -> {}", was.h, now.h);
        assert!(near(now.x, was.x + f64::from(dx.min(0.0))), "{handle}: x {} -> {}", was.x, now.x);
        assert!(near(now.y, was.y + f64::from(dy.min(0.0))), "{handle}: y {} -> {}", was.y, now.y);

        // One drag is one step back.
        h.focus(CANVAS_REGION_KEY);
        h.press("Cmd+Z");
        let back = h.state().shown_doc().unwrap().frames[0].clone();
        assert!(near(back.x, was.x) && near(back.y, was.y) && near(back.w, was.w) && near(back.h, was.h), "{handle}");
    }
}

/// The overview shows every item in its place, and a drag on it moves the canvas the way it goes.
#[test]
fn a_drag_on_the_overview_moves_the_canvas() {
    let doc = doc_with_frames(vec![
        note_frame("n1", "Here", "Here", 0.0, 100.0),
        note_frame("n2", "Far", "Far", 3000.0, 2000.0),
    ]);
    let mut h = mount_canvas(doc, false, running_app_backend(&[]), BTreeMap::new());
    assert!(h.by_key("design-minimap").is_none());
    assert!(h.click("canvas-zoom-minimap"));
    assert_eq!(h.by_key("design-minimap").expect("the overview").name(), Some("Canvas overview"));
    let (near, far) = (h.by_key("minimap-node-n1").unwrap().center(), h.by_key("minimap-node-n2").unwrap().center());
    assert!(far.0 > near.0 && far.1 > near.1);
    let was = h.state().viewport;
    drag_by(&mut h, "minimap-node-n2", 0.0, 0.0);
    assert!((h.state().viewport.x, h.state().viewport.y) == (was.x, was.y), "a press alone moves nothing");
    // The far note is about this many map points away; the canvas goes many times that.
    drag_by(&mut h, "minimap-node-n1", 40.0, 20.0);
    let now = h.state().viewport;
    assert!(now.x < was.x - 400.0 && now.y < was.y - 200.0, "{was:?} -> {now:?}");
    assert!(now.zoom == was.zoom);
}
