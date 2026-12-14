//! port-of: renderer/lib/accessibility-refresh.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_computer_use::accessibility::{
    DocumentVisibilityEvents, WindowFocusEvents, install_accessibility_refresh, uninstall_accessibility_refresh,
};

struct MockWindow {
    focus: Option<Box<dyn FnMut() + Send>>,
}

impl WindowFocusEvents for MockWindow {
    fn add_focus_listener(&mut self, listener: Box<dyn FnMut() + Send>) {
        self.focus = Some(listener);
    }

    fn remove_focus_listener(&mut self) {
        self.focus = None;
    }
}

struct MockDocument {
    visibility: String,
    listener: Option<Box<dyn FnMut(&str) + Send>>,
}

impl DocumentVisibilityEvents for MockDocument {
    fn visibility_state(&self) -> &str {
        &self.visibility
    }

    fn add_visibility_listener(&mut self, listener: Box<dyn FnMut(&str) + Send>) {
        self.listener = Some(listener);
    }

    fn remove_visibility_listener(&mut self) {
        self.listener = None;
    }
}

/// ts: accessibility status refreshes on focus and when the app becomes visible
#[test]
fn accessibility_status_refreshes_on_focus_and_when_app_becomes_visible() {
    let refreshes = Arc::new(AtomicUsize::new(0));
    let mut win = MockWindow { focus: None };
    let mut doc = MockDocument { visibility: "hidden".to_owned(), listener: None };
    let r = Arc::clone(&refreshes);
    install_accessibility_refresh(
        move || {
            r.fetch_add(1, Ordering::SeqCst);
        },
        &mut win,
        &mut doc,
    );

    win.focus.as_mut().unwrap()();
    doc.listener.as_mut().unwrap()(&doc.visibility);
    doc.visibility = "visible".to_owned();
    doc.listener.as_mut().unwrap()(&doc.visibility);
    assert_eq!(refreshes.load(Ordering::SeqCst), 2);

    uninstall_accessibility_refresh(&mut win, &mut doc);
    assert!(win.focus.is_none());
    assert!(doc.listener.is_none());
}
