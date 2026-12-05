//! port-of: renderer/lib/focus-recovery.test.ts

use std::collections::BTreeSet;

use aiden_shell::focus_recovery::{FocusRecovery, Recovery, focus_after_removal};

fn rows(titles: &[&str]) -> Vec<String> {
    titles.iter().map(|t| (*t).to_owned()).collect()
}

fn set<'a>(items: &[&'a str]) -> BTreeSet<&'a str> {
    items.iter().copied().collect()
}

/// ts: focusAfterRemoval prefers the row after the removed ones, then the one before
#[test]
fn focus_after_removal_prefers_after_then_before() {
    let list = rows(&["a", "b", "c", "d"]);
    assert_eq!(focus_after_removal(&list, &set(&["b", "c"]), |_| true), Some("d"));
    assert_eq!(focus_after_removal(&list, &set(&["c", "d"]), |_| true), Some("b"));
    assert_eq!(focus_after_removal(&list, &set(&["b"]), |r| r != "c"), Some("d"));
    assert_eq!(focus_after_removal(&list, &set(&["a", "b", "c", "d"]), |_| true), None);
    assert_eq!(focus_after_removal(&list, &set(&[]), |_| true), None);
}

/// ts: a removed focused row hands focus to the next row, then the previous, then the list
#[test]
fn a_removed_focused_row_hands_focus_on() {
    let mut r = FocusRecovery::new();
    let mut list = rows(&["One", "Two", "Three"]);
    r.focus_in("Two", &list);
    list.retain(|x| x != "Two");
    assert_eq!(r.rows_changed(&list, true, None), Some(Recovery::Row("Three".into())));
    list.retain(|x| x != "Three");
    assert_eq!(r.rows_changed(&list, true, None), Some(Recovery::Row("One".into())));
    list.clear();
    assert_eq!(r.rows_changed(&list, true, None), Some(Recovery::Container));
    assert!(r.container_focusable());
    // Once focus leaves, a click on the list's empty space no longer focuses it.
    r.focus_left(&list);
    assert!(!r.container_focusable());
}

/// ts: with no row from before left, the list's Tab stop takes focus before the list itself
#[test]
fn the_tab_stop_takes_focus_before_the_list() {
    let mut r = FocusRecovery::new();
    r.focus_in("Only", &rows(&["Only"]));
    let fresh = rows(&["Arrived"]);
    assert_eq!(r.rows_changed(&fresh, true, Some("Arrived")), Some(Recovery::Row("Arrived".into())));
}

/// ts: focus that moved elsewhere on purpose stays there
#[test]
fn focus_moved_elsewhere_stays() {
    let mut r = FocusRecovery::new();
    let list = rows(&["One", "Two"]);
    r.focus_in("One", &list);
    r.focus_left(&list);
    assert_eq!(r.rows_changed(&rows(&["Two"]), false, None), None);
    // Even a later report of lost focus has no holder to recover.
    assert_eq!(r.rows_changed(&rows(&["Two"]), true, None), None);
}
