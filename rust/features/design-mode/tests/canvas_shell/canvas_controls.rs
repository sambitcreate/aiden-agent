//! The canvas controls a person uses with the pointer and the keyboard.
//!
//! port-of: renderer/design/design-canvas.test.tsx

use std::collections::BTreeMap;

use aiden_design_core::frame_export::DesignExportFormat;
use aiden_design_core::schema::{DesignFrameKind, DesignPaper};
use aiden_feature_design_mode::canvas_core::canvas_focus_requests::CanvasFocusRequest;
use aiden_feature_design_mode::canvas_shell::ipc::DesignCanvasSaveReply;
use aiden_feature_design_mode::panels::item_properties::DesignItemEdit;

use super::design_canvas::{
    default_backend, doc_with_frames, doc_with_pages_and_frames, emit_doc_update, file_frame, mount_canvas, note_frame,
    tick, toasts_of,
};
use super::support::ScriptedSaveReply;

#[test]
fn a_drawn_rectangle_is_a_named_group_on_the_canvas() {
    let doc = doc_with_frames(vec![note_frame("n1", "Note", "hi", 900.0, 900.0)]);
    let mut h = mount_canvas(doc, true, default_backend(), BTreeMap::new());
    h.focus("design-canvas-region");
    h.press("r");
    let [x, y, ..] = h.by_key("design-canvas-pane").expect("the pane").info.rect;
    h.rt.pointer_move(x + 100.0, y + 200.0);
    h.rt.pointer_down(x + 100.0, y + 200.0);
    h.settle();
    h.rt.pointer_move(x + 260.0, y + 300.0);
    h.settle();
    h.rt.pointer_up(x + 260.0, y + 300.0);
    h.settle();
    assert!(h.state().shown_doc().unwrap().frames.iter().any(|f| f.kind == DesignFrameKind::Shape));
    assert!(h.by_role("group", "Rectangle").is_some());
}

#[test]
fn a_download_saves_the_canvas_first() {
    let doc = doc_with_frames(vec![file_frame("f1", "index.html", "Home", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    h.update(|s, _| {
        s.edit_item("f1", DesignItemEdit::Paper(DesignPaper::A4));
        assert!(s.sync.design_dirty());
        s.download_frame("f1", DesignExportFormat::Pdf);
    });
    let ipc = h.state().ipc.borrow();
    assert_eq!(ipc.stored.frames[0].paper, Some(DesignPaper::A4));
    let asked: Vec<_> = ipc.download_calls.iter().map(|(_, frame, format)| (frame.as_str(), *format)).collect();
    assert_eq!(asked, [("f1", DesignExportFormat::Pdf)]);
}

#[test]
fn a_canvas_that_cannot_be_saved_is_not_downloaded() {
    let doc = doc_with_frames(vec![file_frame("f1", "index.html", "Home", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    h.update(|s, _| {
        for _ in 0..4 {
            let reply = DesignCanvasSaveReply::TransportError { message: "io".into() };
            s.ipc.borrow_mut().push_save_reply(ScriptedSaveReply::Immediate(reply));
        }
        s.edit_item("f1", DesignItemEdit::Paper(DesignPaper::A4));
        s.download_frame("f1", DesignExportFormat::Pdf);
    });
    assert!(h.state().ipc.borrow().download_calls.is_empty());
    let said = "The canvas couldn't be saved, so this frame can't be downloaded yet.";
    assert!(toasts_of(&h).iter().any(|toast| toast.title == said));
}

#[test]
fn command_b_makes_the_selected_words_of_a_linked_note_bold() {
    let text = "Launch plan\n- Draft pricing\n- Check [brief](https://example.com/brief)";
    let doc = doc_with_frames(vec![note_frame("n1", "Note", text, 0.0, 0.0)]);
    let mut h = mount_canvas(doc, true, default_backend(), BTreeMap::new());
    h.update(|s, tx| s.start_text_edit("n1", Some(tx)));
    h.settle();
    assert!(h.state().note_edits["n1"].focused);
    h.press("cmd+ArrowUp");
    h.press("Shift+cmd+ArrowRight");
    let edit = &h.state().note_edits["n1"];
    assert_eq!((edit.anchor, edit.focus), (0, "Launch plan".len()));
    h.press("cmd+b");
    let frames = h.state().shown_doc().unwrap().frames;
    assert_eq!(frames[0].text.as_deref(), Some(format!("**Launch plan**{}", &text[11..]).as_str()));
}

#[test]
fn hiding_a_page_takes_it_off_the_canvas() {
    let doc = doc_with_frames(vec![file_frame("f1", "index.html", "Home", 0.0, 0.0)]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    assert!(h.by_role("group", "Home").is_some());
    h.update(|s, _| s.edit_item("f1", DesignItemEdit::Hidden(true)));
    h.settle();
    assert!(h.by_role("group", "Home").is_none());
}

#[test]
fn home_end_and_the_page_keys_walk_a_presentation() {
    let notes = ["n1", "n2", "n3"].iter().zip([0.0, 300.0, 600.0]);
    let doc = doc_with_frames(notes.map(|(id, x)| note_frame(id, "Note", "words", x, 200.0)).collect());
    let mut h = mount_canvas(doc, true, default_backend(), BTreeMap::new());
    h.update(|s, tx| {
        s.start_present(None, false);
        s.focus_canvas(Some(tx), false);
    });
    h.settle();
    for (key, shown) in [("End", 2), ("PageUp", 1), ("Home", 0), ("PageDown", 1)] {
        h.press(key);
        h.settle();
        assert_eq!(h.state().presentation.as_ref().map(|p| p.index), Some(shown), "{key}");
    }
}

/// ts: 6c (UI n1): Focus cards keeps every placed and already card selected when main's companion focus broadcast names only the placed ones
/// rust-only (`#1168` UI-33): a companion focus broadcast naming only newly placed frames keeps
/// the full local selection intact.
#[test]
fn receive_focus_subset_broadcast_preserves_full_local_selection() {
    use crate::design_canvas::{component_frame, running_app_backend, styles_frame};
    use aiden_feature_design_mode::canvas_core::canvas_focus_requests::CanvasFocusRequest;
    use aiden_feature_design_mode::canvas_shell::design_canvas_state::PlaceComponentsReply;
    let doc = doc_with_frames(vec![
        styles_frame("st1", ".", "page-1"),
        component_frame("c1", ".", "src/Button.tsx", "Button"),
        component_frame("c2", ".", "src/Button.tsx", "Badge"),
    ]);
    let mut backend = running_app_backend(&[(".", "App")]);
    backend.place_components_reply =
        PlaceComponentsReply::Ok { page_id: "page-1".into(), placed: vec!["c1".into()], already: vec!["c2".into()] };
    let mut h = mount_canvas(doc, true, backend, BTreeMap::new());
    h.update(|s, _| {
        s.note_interaction();
        s.activate_component_cards(".", "src/Button.tsx", None);
        s.receive_focus(CanvasFocusRequest {
            ids: vec!["c1".into()],
            page_id: Some("page-1".into()),
            focus_id: Some(9),
            own: false,
            select: false,
            keep_focus: false,
            at: 0,
        });
    });
    assert!(h.state().selection.contains("c1"));
    assert!(h.state().selection.contains("c2"));
    assert!(h.state().fitted_ids.contains(&"c1".to_owned()));
    assert!(h.state().fitted_ids.contains(&"c2".to_owned()));
}

/// rust-only: `canvas_focus` with no ids shows every frame on the page, and never past 100 %: a single
/// note should not fill the canvas (`renderer/design/design-canvas.tsx` `fitView({ maxZoom: 1 })`)
#[test]
fn a_focus_without_ids_fits_the_whole_page_but_never_past_its_own_size() {
    let doc = doc_with_frames(vec![note_frame("n1", "Note", "a", 4_000.0, 3_000.0)]);
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    h.update(|s, _| {
        s.receive_focus(CanvasFocusRequest {
            ids: vec![],
            page_id: None,
            focus_id: Some(1),
            own: false,
            select: false,
            keep_focus: false,
            at: 0,
        });
    });
    let state = h.state();
    assert_eq!(state.fitted_ids, vec!["n1".to_owned()]);
    assert!((state.viewport.zoom - 1.0).abs() < 1e-9, "{}", state.viewport.zoom);
    let left = state.viewport.x + 4_000.0;
    assert!(left >= 0.0 && left < state.view_size.0, "the note is on screen: {left}");
}

/// rust-only: Aiden places a page's first frame and asks to show the page; the request came before the canvas
/// had read the frame, and was gone when it had.
#[test]
fn a_request_to_show_the_page_waits_for_its_first_frame() {
    let doc = doc_with_pages_and_frames(vec![("p1", "Home")], Vec::new());
    let mut h = mount_canvas(doc, false, default_backend(), BTreeMap::new());
    h.update(|s, _| {
        s.set_view_size((700.0, 900.0));
        s.receive_focus(CanvasFocusRequest {
            ids: Vec::new(),
            page_id: Some("p1".into()),
            focus_id: Some(1),
            own: false,
            select: false,
            keep_focus: false,
            at: 0,
        });
    });
    let mut note = note_frame("n1", "Directions", "hi", 5_000.0, 0.0);
    note.page_id = "p1".into();
    let read = doc_with_pages_and_frames(vec![("p1", "Home")], vec![note.clone()]);
    h.update(|s, _| emit_doc_update(s, read, 2));
    tick(&mut h, 16);

    let view = h.state().viewport;
    let left = note.x * view.zoom + view.x;
    assert!(left >= 0.0 && left + note.w * view.zoom <= 700.0, "the note is in view: {view:?}");
}
