//! port-of: renderer/design/app-frame-feedback.test.ts

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use aiden_design_core::app_frame_errors::{DesignAppFrameError, PageErrorKind};
use aiden_feature_design_mode::frame_helpers::app_frame_feedback::{
    FrameFeedback, FrameFeedbackStore, FrameSignalKind,
};

fn server_error() -> DesignAppFrameError {
    DesignAppFrameError::Server {
        message: "The app's dev server stopped (exit code 1).".to_owned(),
        exit_code: Some(1),
        signal: None,
    }
}

/// ts: the first page error since a clean load is kept, and later ones only add to more
#[test]
fn first_page_error_kept_and_later_ones_increment_more() {
    let mut store = FrameFeedbackStore::new();
    store.note_page_error("f1", PageErrorKind::Error, "Boom", None, 10.0);
    store.note_page_error("f1", PageErrorKind::Error, "Second", None, 20.0);
    store.note_page_error("f1", PageErrorKind::Rejection, "Third", None, 30.0);

    let fb = store.frame_feedback("f1");
    assert_eq!(
        fb.error,
        Some(DesignAppFrameError::Page { kind: PageErrorKind::Error, message: "Boom".to_owned(), at: None, more: 2 })
    );
    assert_eq!(fb.last_error_at, Some(30.0));
    assert_eq!(store.frame_feedback("other").error, None, "another frame is untouched");
}

/// ts: a page error clears 500 ms after the next ready or hmr, but not after settled
#[test]
fn page_error_clears_500ms_after_ready_or_hmr_not_settled() {
    let mut store = FrameFeedbackStore::new();
    store.note_page_error("f1", PageErrorKind::Error, "Boom", None, 0.0);
    store.note_frame_signal("f1", FrameSignalKind::Settled, 100.0, true);
    store.tick(1000);
    assert!(
        matches!(&store.frame_feedback("f1").error, Some(DesignAppFrameError::Page { message, .. }) if message == "Boom"),
        "settled never clears"
    );

    store.note_frame_signal("f1", FrameSignalKind::Hmr, 1100.0, true);
    store.tick(499);
    assert!(
        matches!(&store.frame_feedback("f1").error, Some(DesignAppFrameError::Page { message, .. }) if message == "Boom")
    );
    store.tick(1);
    assert_eq!(store.frame_feedback("f1").error, None);

    store.note_page_error("f1", PageErrorKind::Error, "Again", None, 2000.0);
    store.note_frame_signal("f1", FrameSignalKind::Ready, 2100.0, false);
    store.tick(500);
    assert_eq!(store.frame_feedback("f1").error, None, "a mount's first ready clears too");
}

/// ts: an error inside the 500 ms clear replaces the old one, with more reset
#[test]
fn error_inside_clear_window_replaces_old_with_more_reset() {
    let mut store = FrameFeedbackStore::new();
    store.note_page_error("f1", PageErrorKind::Error, "Old", None, 0.0);
    store.note_page_error("f1", PageErrorKind::Error, "Old again", None, 1.0);
    store.note_frame_signal("f1", FrameSignalKind::Hmr, 100.0, true);
    store.tick(200);
    store.note_page_error("f1", PageErrorKind::Error, "New", None, 300.0);
    store.tick(1000);
    assert_eq!(
        store.frame_feedback("f1").error,
        Some(DesignAppFrameError::Page { kind: PageErrorKind::Error, message: "New".to_owned(), at: None, more: 0 })
    );
}

/// ts: server beats load beats page, and each clears by its own rule
#[test]
fn server_beats_load_beats_page_and_each_clears_by_its_own_rule() {
    let mut store = FrameFeedbackStore::new();
    store.note_page_error("f1", PageErrorKind::Error, "Boom", None, 0.0);
    store.note_load_failed("f1", "The app's server refused the connection.", 10.0);
    assert!(matches!(store.frame_feedback("f1").error, Some(DesignAppFrameError::Load { .. })));

    store.note_page_error("f1", PageErrorKind::Error, "Under the load", None, 20.0);
    assert!(
        matches!(store.frame_feedback("f1").error, Some(DesignAppFrameError::Load { .. })),
        "a page error doesn't replace a load error"
    );

    store.note_server_state("f1", Some(server_error()));
    store.note_load_failed("f1", "The page took too long to load.", 30.0);
    assert!(matches!(store.frame_feedback("f1").error, Some(DesignAppFrameError::Server { .. })));

    store.note_server_state("f1", None);
    assert_eq!(store.frame_feedback("f1").error, None, "the crash clears when the phase leaves crashed");

    store.note_load_failed("f1", "The app answered 500 for /broken-500.", 40.0);
    store.note_frame_signal("f1", FrameSignalKind::Ready, 50.0, false);
    assert_eq!(store.frame_feedback("f1").error, None, "a load error clears on the next ready at once");
}

/// ts: a new error shows again after the person hid the last one
#[test]
fn new_error_shows_again_after_hiding_last_one() {
    let mut store = FrameFeedbackStore::new();
    store.note_load_failed("f1", "The app's server refused the connection.", 0.0);
    store.hide_frame_error("f1");
    assert!(store.frame_feedback("f1").error_hidden);

    store.note_page_error("f1", PageErrorKind::Error, "Boom", None, 10.0);
    assert!(store.frame_feedback("f1").error_hidden, "a page error under a hidden load error stays hidden");

    store.note_server_state("f1", Some(server_error()));
    assert!(!store.frame_feedback("f1").error_hidden);
}

/// ts: signals record when they came; a mount's first ready doesn't, and listeners hear the counted ones
#[test]
fn signals_record_time_first_ready_does_not_and_listeners_hear_counted() {
    let mut store = FrameFeedbackStore::new();
    let heard: Rc<RefCell<Vec<(String, f64)>>> = Rc::new(RefCell::new(Vec::new()));
    let heard_cb = Rc::clone(&heard);
    let listener_id = store.on_frame_signal(move |frame_id, at| {
        heard_cb.borrow_mut().push((frame_id.to_owned(), at));
    });

    store.note_frame_signal("f1", FrameSignalKind::Ready, 5.0, false);
    assert_eq!(store.frame_feedback("f1").last_signal_at, None);
    store.note_frame_signal("f1", FrameSignalKind::Hmr, 10.0, true);
    store.note_frame_signal("f1", FrameSignalKind::Settled, 20.0, true);
    store.off_frame_signal(listener_id);
    store.note_frame_signal("f1", FrameSignalKind::Ready, 30.0, true);

    assert_eq!(*heard.borrow(), vec![("f1".to_owned(), 10.0), ("f1".to_owned(), 20.0)]);
    assert_eq!(store.frame_feedback("f1").last_signal_at, Some(30.0));
    assert_eq!(
        store.frame_feedback("f1").last_changed_epoch_ms,
        None,
        "mount/reload signals do not mark a Ready for Dev frame code-saved"
    );
}

/// ts: H7: only markFrameUpdated sets lastChangedEpochMs, and noteFileSaved tracks static file saves per workspace
#[test]
fn h7_only_mark_frame_updated_sets_last_changed_and_note_file_saved_tracks_per_workspace() {
    let mut store = FrameFeedbackStore::new();
    store.note_frame_signal("f1", FrameSignalKind::Ready, 10.0, true);
    store.note_frame_signal("f1", FrameSignalKind::Hmr, 20.0, true);
    assert_eq!(store.frame_feedback("f1").last_changed_epoch_ms, None);

    store.mark_frame_updated("f1", 1_700_000_001_000);
    assert_eq!(store.frame_feedback("f1").last_changed_epoch_ms, Some(1_700_000_001_000));

    assert_eq!(store.file_last_changed_epoch_ms("ws-1", Some("design/landing.html")), None);
    store.note_file_saved("ws-1", "design/landing.html", 1_700_000_000_000);
    assert_eq!(store.file_last_changed_epoch_ms("ws-1", Some("design/landing.html")), Some(1_700_000_000_000));
    assert_eq!(store.file_last_changed_epoch_ms("ws-2", Some("design/landing.html")), None);
}

/// ts: updated, counted and forgetting: a remount keeps the entry, a route change or removal forgets it
#[test]
fn updated_counted_and_forgetting_entry() {
    let mut store = FrameFeedbackStore::new();
    store.mark_frame_updated("f1", 1_700_000_000_000);
    store.mark_frame_counted("f1", 42.0);
    store.note_page_error("f1", PageErrorKind::Error, "Boom", None, 1.0);

    assert!(store.frame_feedback("f1").updated);
    assert!(store.frame_feedback("f1").last_changed_epoch_ms.is_some());
    assert_eq!(store.frame_feedback("f1").last_counted_at, Some(42.0));

    store.clear_frame_updated("f1");
    assert!(!store.frame_feedback("f1").updated);
    assert!(
        matches!(&store.frame_feedback("f1").error, Some(DesignAppFrameError::Page { message, .. }) if message == "Boom")
    );

    store.forget_frame_feedback("f1");
    assert_eq!(store.frame_feedback("f1"), FrameFeedback::default());
}

/// ts: more is bounded at 10 000
#[test]
fn more_is_bounded_at_ten_thousand() {
    let mut store = FrameFeedbackStore::new();
    store.note_page_error("f1", PageErrorKind::Error, "Boom", None, 0.0);
    for index in 0..10_050 {
        store.note_page_error("f1", PageErrorKind::Error, "Loop", None, f64::from(index));
    }
    let more = match store.frame_feedback("f1").error {
        Some(DesignAppFrameError::Page { more, .. }) => Some(more),
        _ => None,
    };
    assert_eq!(more, Some(10_000));
}

/// ts: a flood of repeat page errors tells listeners a few times a second, while the entry is current at once; a new error tells them at once (S327)
#[test]
fn flood_of_repeat_page_errors_throttles_listeners_while_entry_is_immediate() {
    let mut store = FrameFeedbackStore::new();
    let told = Rc::new(Cell::new(0usize));
    let told_cb = Rc::clone(&told);
    let sub = store.subscribe(move || {
        told_cb.set(told_cb.get() + 1);
    });

    store.note_page_error("f1", PageErrorKind::Error, "Boom", None, 0.0);
    assert_eq!(told.get(), 1, "the first error is told at once");

    for index in 1..=100 {
        store.tick(10);
        store.note_page_error("f1", PageErrorKind::Error, format!("Again {index}"), None, f64::from(index * 10));
        assert_eq!(
            store.frame_feedback("f1").last_error_at,
            Some(f64::from(index * 10)),
            "read straight away, the entry is current"
        );
    }
    store.tick(250);
    let more = match store.frame_feedback("f1").error {
        Some(DesignAppFrameError::Page { more, .. }) => Some(more),
        _ => None,
    };
    assert_eq!(more, Some(100));
    assert!(told.get() <= 1 + 5, "told {} times for one second of errors", told.get());

    let before = told.get();
    store.note_server_state("f1", Some(server_error()));
    assert_eq!(told.get(), before + 1, "a server error over it is told at once");
    store.unsubscribe(sub);
}

/// ts: 5c round 1 (M1): a page action's write window holds saves of its app only, ends where its reply sets it, and goes when cleared
#[test]
fn page_action_write_window_scopes_to_app_and_updates_or_clears() {
    let mut store = FrameFeedbackStore::new();
    let first = store.note_page_action_write("ws-1", ".", 1000.0, 70_000.0);
    assert!(!store.page_action_wrote("ws-1", ".", 999.0), "before the click");
    assert!(store.page_action_wrote("ws-1", ".", 1500.0));
    assert!(!store.page_action_wrote("ws-1", "web", 1500.0), "another app of the workspace");
    assert!(!store.page_action_wrote("ws-2", ".", 1500.0), "another workspace");

    store.set_page_action_write_until(first, 7000.0);
    assert!(store.page_action_wrote("ws-1", ".", 6999.0));
    assert!(!store.page_action_wrote("ws-1", ".", 7001.0), "after the reply's window");

    let second = store.note_page_action_write("ws-1", ".", 2000.0, 9000.0);
    store.clear_page_action_write(first);
    assert!(store.page_action_wrote("ws-1", ".", 8000.0));
    store.clear_page_action_write(second);
    assert!(!store.page_action_wrote("ws-1", ".", 8000.0));
}
