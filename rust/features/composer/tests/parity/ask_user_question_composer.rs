//! port-of: renderer/components/ask-user-question-composer.test.ts

use pretty_assertions::assert_eq;

use super::{mount_question, question};

/// ts: single-select options are action buttons, multi-select options are checkboxes
#[test]
fn single_select_options_are_buttons_multi_select_options_are_checkboxes() {
    let single = mount_question(vec![question("Database", false)]);
    // The option rows' names carry the row number and description too ("1 Database A First").
    let buttons: Vec<_> = single.all_by_role("button").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    let rows: Vec<_> = buttons.iter().filter(|n| n.contains("Database ")).collect();
    assert_eq!(rows, ["1 Database A First", "2 Database B Second"]);
    assert!(single.all_by_role("checkbox").is_empty());
    let multi = mount_question(vec![question("Extras", true)]);
    let checkboxes = multi.all_by_role("checkbox");
    let names: Vec<_> = checkboxes.iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(names, ["1 Extras A First", "2 Extras B Second"]);
    for name in &names {
        assert!(!super::states(&multi, "checkbox", name).contains(&"checked".to_owned()), "aria-checked=false");
    }
}

/// ts: questions expose one active panel and a tab for every question
#[test]
fn questions_expose_one_active_panel_and_a_tab_for_every_question() {
    let h = mount_question(vec![question("Database", false), question("Region", false)]);
    let tabs: Vec<_> = h.all_by_role("tab").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(tabs, ["1. Database", "2. Region"]);
    assert_eq!(h.all_by_role("tabpanel").len(), 1);
    assert!(h.by_role("tablist", "Questions").is_some());
}
