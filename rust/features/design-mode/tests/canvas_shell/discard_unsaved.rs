//! rust-only: giving every unsaved canvas edit up, as the window that held them closes. Main's
//! renderer goes with its window, and so does what it had not saved.

use std::rc::Rc;

use aiden_design_core::schema::{DesignCanvas, DesignFrame, empty_design_canvas};
use aiden_feature_design_mode::canvas_shell::design_canvas_sync::{
    DESIGN_CANVAS_CLOSED_RETRY_MS, DesignCanvasRuntime, DesignCanvasSaveReply,
};

use crate::support::{FakeDesignCanvasIpc, ScriptedSaveReply};

fn note(id: &str) -> DesignFrame {
    serde_json::from_value(serde_json::json!({
        "id": id, "kind": "note", "title": id, "x": 0.0, "y": 0.0, "w": 200.0, "h": 120.0,
        "pageId": "page-1", "createdBy": "person", "text": id
    }))
    .unwrap()
}

fn ids(doc: Option<&DesignCanvas>) -> Vec<&str> {
    doc.map_or_else(Vec::new, |doc| doc.frames.iter().map(|frame| frame.id.as_str()).collect())
}

/// A canvas with the note "a" saved and "b" added, which `answer` never saves.
fn unsaved(
    answer: &dyn Fn() -> DesignCanvasSaveReply,
) -> (DesignCanvasRuntime, Rc<std::cell::RefCell<FakeDesignCanvasIpc>>) {
    let mut saved = empty_design_canvas();
    (saved.revision, saved.frames) = (4, vec![note("a")]);
    let ipc = FakeDesignCanvasIpc::new(saved).shared();
    for _ in 0..20 {
        ipc.borrow_mut().push_save_reply(ScriptedSaveReply::Immediate(answer()));
    }
    let mut canvas = DesignCanvasRuntime::new(ipc.clone());
    canvas.mount_with_on_moved("workspace-1", "chat-1", None);
    canvas.change(
        Rc::new(|doc: &DesignCanvas| {
            let mut next = doc.clone();
            next.frames.push(note("b"));
            next
        }),
        true,
    );
    canvas.tick(800);
    assert!(canvas.design_dirty());
    (canvas, ipc)
}

fn busy() -> DesignCanvasSaveReply {
    DesignCanvasSaveReply::TransportError { message: "store busy".into() }
}

fn too_big() -> DesignCanvasSaveReply {
    DesignCanvasSaveReply::Invalid { issues: vec!["too big".into()] }
}

#[test]
fn an_open_canvas_goes_back_to_what_is_saved() {
    for answer in [busy, too_big] {
        let (mut canvas, ipc) = unsaved(&answer);
        canvas.discard_unsaved();
        assert!(!canvas.design_dirty());
        assert_eq!(ids(canvas.view().doc.as_ref()), ["a"]);
        ipc.borrow_mut().scripted_saves.clear();
        canvas.flush_all_pending_saves();
        canvas.tick(120_000);
        assert_eq!(ids(Some(&ipc.borrow().stored)), ["a"], "nothing saves the edit later");
    }
}

#[test]
fn a_closed_canvas_with_edits_that_were_never_saved_is_let_go() {
    for answer in [busy, too_big] {
        let (mut canvas, ipc) = unsaved(&answer);
        canvas.unmount();
        for delay in DESIGN_CANVAS_CLOSED_RETRY_MS {
            canvas.tick(delay);
        }
        assert!(canvas.design_dirty());
        canvas.discard_unsaved();
        assert!(!canvas.design_dirty());
        assert!(!canvas.has_refused_design_canvas("workspace-1"));
        ipc.borrow_mut().scripted_saves.clear();
        canvas.flush_all_pending_saves();
        canvas.tick(120_000);
        assert_eq!(ids(Some(&ipc.borrow().stored)), ["a"], "nothing saves the edit later");
    }
}
