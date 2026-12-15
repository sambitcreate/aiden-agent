//! port-of: renderer/lib/live-activity.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_live::live_activity::{LiveActivity, LiveActivityStore};

fn acting(label: &str) -> LiveActivity {
    LiveActivity::Acting { label: label.to_owned(), take_over: Arc::new(|| {}) }
}

fn approval(id: &str) -> LiveActivity {
    LiveActivity::Approval {
        id: id.to_owned(),
        title: "Run npm test".to_owned(),
        chat_title: "Fix login".to_owned(),
        voice: true,
        allow: Some(Arc::new(|| {})),
        deny: Arc::new(|| {}),
    }
}

/// ts: the ribbon shows an approval over a confirmation over acting, and the newest of a kind
#[test]
fn the_ribbon_shows_an_approval_over_a_confirmation_over_acting_and_the_newest_of_a_kind() {
    let mut store = LiveActivityStore::new();
    let changes = Arc::new(AtomicUsize::new(0));
    let changes_clone = Arc::clone(&changes);
    store.subscribe(Arc::new(move || {
        changes_clone.fetch_add(1, Ordering::SeqCst);
    }));
    store.set("app", Some(acting("Opening Settings")));
    assert!(matches!(store.get(), Some(LiveActivity::Acting { .. })));
    store.set("approvals", Some(approval("a1")));
    store.set("app", Some(acting("Pressing Save")));
    assert!(
        matches!(store.get(), Some(LiveActivity::Approval { .. })),
        "a later acting update does not hide the approval"
    );
    store.set("approvals", None);
    let shown = store.get().cloned();
    match shown {
        Some(LiveActivity::Acting { label, .. }) => assert_eq!(label, "Pressing Save"),
        _ => panic!("expected acting"),
    }
    store.set("approvals", None);
    assert_eq!(changes.load(Ordering::SeqCst), 4, "clearing an absent source does not notify");
    store.set("app", None);
    assert!(store.get().is_none());
}
