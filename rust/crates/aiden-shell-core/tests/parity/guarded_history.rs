//! port-of: renderer/lib/guarded-history.test.ts

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use aiden_shell_core::history::{BlockerDecision, GuardedHistory, TraversalOutcome};

fn visited(paths: &[&str]) -> GuardedHistory {
    let mut history = GuardedHistory::new("/");
    for path in paths {
        history.push(path);
    }
    history
}

fn pathname(history: &GuardedHistory) -> &str {
    &history.location().pathname
}

/// ts: a blocker can stop Back and sees the entry it would lead to
#[test]
fn blocker_stops_back() {
    let mut history = visited(&["/chat/a", "/images/workflow"]);
    let seen: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = seen.clone();
    history.block(Box::new(move |args| {
        sink.borrow_mut().push(format!("{} {} -> {}", args.action.as_str(), args.current.pathname, args.next.pathname));
        BlockerDecision::Block
    }));
    history.back();
    assert_eq!(pathname(&history), "/images/workflow");
    assert_eq!(*seen.borrow(), ["BACK /images/workflow -> /chat/a"]);
}

/// ts: traversal proceeds once every blocker allows it, and a released blocker no longer runs
#[test]
fn traversal_proceeds_when_allowed() {
    let mut history = visited(&["/a", "/b"]);
    let blocked = Rc::new(Cell::new(true));
    let flag = blocked.clone();
    let release =
        history.block(Box::new(move |_| if flag.get() { BlockerDecision::Block } else { BlockerDecision::Allow }));
    history.back();
    assert_eq!(pathname(&history), "/b");

    blocked.set(false);
    history.back();
    assert_eq!(pathname(&history), "/a");

    history.release(release);
    history.block(Box::new(|_| BlockerDecision::Allow));
    history.forward();
    assert_eq!(pathname(&history), "/b");
}

/// ts: Forward targets reflect a new push that discarded the old forward entries
#[test]
fn forward_targets_reflect_new_push() {
    let mut history = visited(&["/a", "/b"]);
    history.back();
    history.push("/c");
    history.back();
    let targets: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = targets.clone();
    history.block(Box::new(move |args| {
        sink.borrow_mut().push(args.next.pathname.clone());
        BlockerDecision::Allow
    }));
    history.forward();
    assert_eq!(*targets.borrow(), ["/c"]);
    assert_eq!(pathname(&history), "/c");
}

/// ts: a navigation that lands while a blocker is deciding wins over the stale traversal
#[test]
fn navigation_during_decision_wins() {
    let mut history = visited(&["/a", "/b"]);
    history.block(Box::new(|_| BlockerDecision::Pending));
    let TraversalOutcome::Pending(traversal) = history.back() else { panic!("the blocker is deciding") };
    history.replace("/elsewhere");
    assert_eq!(history.decide(traversal, false), TraversalOutcome::Superseded);
    assert_eq!(pathname(&history), "/elsewhere");
}
