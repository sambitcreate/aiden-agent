//! port-of: renderer/components/ask-user-question-composer.test.ts

use pretty_assertions::assert_eq;

use super::{mount_question, question};

/// ts: single-select options are action buttons, multi-select options are checkboxes
#[test]
fn single_select_options_are_buttons_multi_select_options_are_checkboxes() {
    let single = mount_question(vec![question("Database", false)]);
    assert!(single.by_role("button", "Database A").is_some());
    assert!(single.all_by_role("checkbox").is_empty());
    let multi = mount_question(vec![question("Extras", true)]);
    let names: Vec<_> = multi.all_by_role("checkbox").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(names, ["Extras A", "Extras B"]);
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
