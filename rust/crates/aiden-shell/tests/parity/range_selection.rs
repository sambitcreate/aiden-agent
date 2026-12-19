//! port-of: renderer/lib/range-selection.test.ts

use aiden_shell::selection::{Anchor, RangeSelection, ids_between};

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|id| (*id).to_owned()).collect()
}

fn order() -> Vec<String> {
    ids(&["a", "b", "c", "d", "e", "f"])
}

fn toggled(list: &[&str]) -> RangeSelection {
    let mut selection = RangeSelection::new();
    for id in list {
        selection.toggle(id);
    }
    selection
}

/// ts: idsBetween runs either way and is empty for an id not in the list
#[test]
fn ids_between_runs_either_way_and_is_empty_for_an_id_not_in_the_list() {
    assert_eq!(ids_between(&order(), "b", "d"), ids(&["b", "c", "d"]));
    assert_eq!(ids_between(&order(), "d", "b"), ids(&["b", "c", "d"]));
    assert_eq!(ids_between(&order(), "c", "c"), ids(&["c"]));
    assert_eq!(ids_between(&order(), "x", "c"), ids(&[]));
}

/// ts: a toggle adds or removes one row and moves the anchor to it
#[test]
fn a_toggle_adds_or_removes_one_row_and_moves_the_anchor_to_it() {
    let mut selection = toggled(&["b"]);
    assert_eq!(selection.ids, ids(&["b"]));
    selection.toggle("e");
    assert_eq!(selection.ids, ids(&["b", "e"]));
    selection.toggle("b");
    assert_eq!(selection.ids, ids(&["e"]));
    assert_eq!(selection.anchor.map(|a| a.id).as_deref(), Some("b"));
}

/// ts: a second Shift range from the same anchor replaces the first range, not the base
#[test]
fn a_second_shift_range_from_the_same_anchor_replaces_the_first_range_not_the_base() {
    // ⌘-click a, then ⌘-click c: c is the anchor and {a, c} the base.
    let mut selection = toggled(&["a", "c"]);
    selection.extend(&order(), "e", None);
    assert_eq!(selection.ids, ids(&["a", "c", "d", "e"]));
    // Shrinking the range back toward the anchor drops e again, keeping a.
    selection.extend(&order(), "d", None);
    assert_eq!(selection.ids, ids(&["a", "c", "d"]));
    // Crossing over the anchor selects the other side instead.
    selection.extend(&order(), "b", None);
    assert_eq!(selection.ids, ids(&["a", "c", "b"]));
}

/// ts: with no anchor the range starts from the fallback, adding to what is selected
#[test]
fn with_no_anchor_the_range_starts_from_the_fallback_adding_to_what_is_selected() {
    let mut selection = RangeSelection::new();
    selection.extend(&order(), "d", Some("b"));
    assert_eq!(selection.ids, ids(&["b", "c", "d"]));
    // A fallback that is not listed starts the range at the target itself.
    let mut selection = RangeSelection::new();
    selection.extend(&order(), "d", Some("gone"));
    assert_eq!(selection.ids, ids(&["d"]));
    // An anchor whose row has left the list is replaced by the fallback.
    let mut stale =
        RangeSelection { ids: ids(&["f"]), anchor: Some(Anchor { id: "gone".to_owned(), base: ids(&["f"]) }) };
    stale.extend(&order(), "b", Some("a"));
    assert_eq!(stale.ids, ids(&["f", "a", "b"]));
}

/// ts: retaining keeps the same object when every id is still listed
#[test]
fn retaining_keeps_the_same_object_when_every_id_is_still_listed() {
    let mut selection = toggled(&["a", "b"]);
    let before = selection.clone();
    // `false` is what the TS same-object return tells the caller: nothing changed, no redraw.
    assert!(!selection.retain(&order()));
    assert_eq!(selection, before);
}

/// ts: retaining drops ids that left the list, and the anchor with its row
#[test]
fn retaining_drops_ids_that_left_the_list_and_the_anchor_with_its_row() {
    let mut selection = toggled(&["b"]);
    selection.extend(&order(), "d", None);

    let mut kept = selection.clone();
    assert!(kept.retain(&ids(&["a", "b", "d"])));
    assert_eq!(kept.ids, ids(&["b", "d"]));
    assert_eq!(kept.anchor.map(|a| a.id).as_deref(), Some("b"));

    let mut anchor_gone = selection.clone();
    assert!(anchor_gone.retain(&ids(&["c", "d"])));
    assert_eq!(anchor_gone.ids, ids(&["c", "d"]));
    assert_eq!(anchor_gone.anchor, None);

    assert!(selection.retain(&[]));
    assert_eq!(selection, RangeSelection::default());
}
