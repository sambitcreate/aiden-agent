//! port-of: renderer/design/page-text-edits.test.tsx

use std::collections::VecDeque;

use aiden_design_core::bridge_messages::DesignBridgeMessage;
use aiden_design_core::comments::DesignPageElement;
use aiden_design_core::schema::{DesignCanvas, empty_design_canvas};
use aiden_design_core::text_edit::DesignTextChange;
use aiden_feature_design_mode::app_actions::page_text_edits::{
    EditDesignTextReason, EditDesignTextReply, PageTextEditsController, PageTextEditsHost,
};
use aiden_feature_design_mode::app_actions::support::NamedToastStack;
use pretty_assertions::assert_eq;

struct FakePageFileHost {
    text: String,
    fail_next: bool,
    flush_results: VecDeque<bool>,
}

impl FakePageFileHost {
    fn new(initial: &str) -> Self {
        Self { text: initial.to_owned(), fail_next: false, flush_results: VecDeque::new() }
    }
}

impl PageTextEditsHost for FakePageFileHost {
    fn flush(&mut self) -> bool {
        self.flush_results.pop_front().unwrap_or(true)
    }

    fn edit_text(
        &mut self,
        _chat_id: &str,
        _frame_id: &str,
        changes: &[DesignTextChange],
        _stamp: Option<&str>,
    ) -> EditDesignTextReply {
        if self.fail_next {
            self.fail_next = false;
            return EditDesignTextReply::TransportError;
        }
        for change in changes {
            if !self.text.contains(&change.before) {
                return EditDesignTextReply::Refused(EditDesignTextReason::Changed);
            }
            self.text = self.text.replacen(&change.before, &change.after, 1);
        }
        EditDesignTextReply::Ok
    }

    fn queue_comment(&mut self, _frame_id: &str, _element: &DesignPageElement, _note: &str) -> bool {
        true
    }
}

fn doc() -> DesignCanvas {
    let mut d = empty_design_canvas();
    d.revision = 1;
    d
}

fn type_edit(
    ctrl: &mut PageTextEditsController,
    doc: &DesignCanvas,
    host: &mut FakePageFileHost,
    toasts: &mut NamedToastStack,
    before: &str,
    after: &str,
) {
    let _ = ctrl.on_message(
        "f1",
        DesignBridgeMessage::EditEnd {
            cancelled: false,
            plain: true,
            changes: vec![DesignTextChange { before: before.to_owned(), after: after.to_owned() }],
            before_html: before.to_owned(),
            after_html: after.to_owned(),
            element: None,
        },
        host,
        toasts,
        100.0,
    );
    let _ = ctrl.drain_queue(doc, host, toasts, 100.0);
}

/// ts: two quick ⌘Zs where the first can't save the canvas still undo newest first
#[test]
fn two_quick_undos_where_first_cannot_save_still_undo_newest_first() {
    let d = doc();
    let mut host = FakePageFileHost::new("Hello world");
    let mut toasts = NamedToastStack::new();
    let mut edits = PageTextEditsController::new("chat-1");

    type_edit(&mut edits, &d, &mut host, &mut toasts, "Hello", "Howdy");
    type_edit(&mut edits, &d, &mut host, &mut toasts, "world", "there");
    assert_eq!(host.text, "Howdy there");

    // The first undo's canvas save fails; the second, pressed before it settled, goes through.
    host.flush_results.push_back(false);
    host.flush_results.push_back(true);
    assert!(edits.undo());
    assert!(edits.undo());
    let _ = edits.drain_queue(&d, &mut host, &mut toasts, 100.0);
    assert_eq!(host.text, "Howdy world");

    assert!(edits.undo());
    let _ = edits.drain_queue(&d, &mut host, &mut toasts, 100.0);
    assert_eq!(host.text, "Hello world");
    assert!(!edits.undo());

    assert!(edits.redo());
    let _ = edits.drain_queue(&d, &mut host, &mut toasts, 100.0);
    assert_eq!(host.text, "Howdy world");
    assert!(edits.redo());
    let _ = edits.drain_queue(&d, &mut host, &mut toasts, 100.0);
    assert_eq!(host.text, "Howdy there");
}

/// ts: an undo whose write never reaches the file keeps that edit for the next ⌘Z
#[test]
fn undo_whose_write_never_reaches_file_keeps_edit_for_next_undo() {
    let d = doc();
    let mut host = FakePageFileHost::new("Hello world");
    let mut toasts = NamedToastStack::new();
    let mut edits = PageTextEditsController::new("chat-1");

    type_edit(&mut edits, &d, &mut host, &mut toasts, "Hello", "Howdy");
    type_edit(&mut edits, &d, &mut host, &mut toasts, "world", "there");

    host.fail_next = true;
    assert!(edits.undo());
    let _ = edits.drain_queue(&d, &mut host, &mut toasts, 100.0);
    assert_eq!(host.text, "Howdy there");

    assert!(edits.undo());
    let _ = edits.drain_queue(&d, &mut host, &mut toasts, 100.0);
    assert_eq!(host.text, "Howdy world");
    assert!(edits.undo());
    let _ = edits.drain_queue(&d, &mut host, &mut toasts, 100.0);
    assert_eq!(host.text, "Hello world");
}

/// ts: ⌘Z beyond the queued steps falls through, and a canvas change right after ⌘Z still lets it land
#[test]
fn undo_beyond_queued_steps_falls_through_and_forget_right_after_undo_still_lands() {
    let d = doc();
    let mut host = FakePageFileHost::new("Hello world");
    let mut toasts = NamedToastStack::new();
    let mut edits = PageTextEditsController::new("chat-1");

    type_edit(&mut edits, &d, &mut host, &mut toasts, "Hello", "Howdy");

    assert!(edits.undo());
    assert!(!edits.undo());
    edits.forget();
    let _ = edits.drain_queue(&d, &mut host, &mut toasts, 100.0);
    assert_eq!(host.text, "Hello world");
    assert!(!edits.undo());
    assert!(!edits.redo());
}
