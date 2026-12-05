//! port-of: renderer/lib/text-entry-focus-contract.test.ts
//!
//! Behavioural form of the source contract: focusing a text entry recolours its fill, never its
//! border, and never draws the accent ring.

use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::components::field::{self, Focus, ListSearch};
use aiden_ui::{Pal, Type};
use rune::TextEdit;

fn kit() -> (Pal, Type) {
    (Pal::fallback(Scheme::Light), Type::at(14.0, 12.0))
}

#[derive(Default)]
struct Entry {
    name: TextEdit,
    notes: TextEdit,
    focused: Option<&'static str>,
}

fn set(s: &mut Entry, which: &'static str, on: bool) {
    if on {
        s.focused = Some(which);
    } else if s.focused == Some(which) {
        s.focused = None;
    }
}

/// ts: text-entry focus adds no accent border or ring
#[test]
fn text_entry_focus_adds_no_accent_border_or_ring() {
    let mut h = Harness::mount(
        Entry::default(),
        |s: &Entry, _| {
            let (p, t) = kit();
            rune::col().items_start().gap(8.0).children([
                field::input(
                    "name",
                    "Name",
                    &s.name,
                    |s: &mut Entry| &mut s.name,
                    "",
                    (false, false),
                    Focus { focused: s.focused == Some("name"), set: |s: &mut Entry, on| set(s, "name", on) },
                    &p,
                    &t,
                ),
                field::textarea(
                    "notes",
                    "Notes",
                    &s.notes,
                    |s: &mut Entry| &mut s.notes,
                    "",
                    (false, false),
                    field::Density::Default,
                    Focus { focused: s.focused == Some("notes"), set: |s: &mut Entry, on| set(s, "notes", on) },
                    &p,
                    &t,
                ),
            ])
        },
        (400.0, 300.0),
        false,
    );
    let p = kit().0;
    for key in ["name", "notes"] {
        let shell = format!("{key}-shell");
        let before = h.by_key(&shell).or_else(|| h.by_key(key)).expect("field").info;
        h.focus(key);
        assert_eq!(h.focused().as_deref().map(|k| k.ends_with(key)), Some(true));
        let after = h.by_key(&shell).or_else(|| h.by_key(key)).expect("field").info;
        assert_eq!(before.border_color, after.border_color, "{key}: focus keeps the border colour");
        assert_ne!(after.border_color, Some(p.focus_ring), "{key}: no focus-ring border");
        assert_ne!(after.border_color, Some(p.accent), "{key}: no accent border");
    }
}

#[derive(Default)]
struct Search {
    edit: TextEdit,
    focused: bool,
}

/// ts: search and shortcut text-entry wrappers do not recolor their border on focus
#[test]
fn search_and_shortcut_text_entry_wrappers_do_not_recolor_their_border_on_focus() {
    let mut h = Harness::mount(
        Search::default(),
        |s: &Search, _| {
            let (p, t) = kit();
            ListSearch {
                key: "skills",
                noun: "skills",
                edit: &s.edit,
                access: |s: &mut Search| &mut s.edit,
                full_width: false,
                clearable: false,
                clear_label: None,
                placeholder: None,
                aria_label: None,
                focus: Focus { focused: s.focused, set: |s: &mut Search, on| s.focused = on },
            }
            .build(&p, &t)
        },
        (400.0, 100.0),
        false,
    );
    let borders =
        |h: &Harness<Search>| -> Vec<Option<rune::Color>> { h.elements().iter().map(|e| e.border_color).collect() };
    let before = borders(&h);
    h.focus("skills-input");
    assert!(h.state().focused);
    assert_eq!(before, borders(&h), "no wrapper recolours its border on focus");
}

/// ts: direct question and follow-up textareas visibly tint their containing field
#[test]
fn direct_question_and_follow_up_textareas_visibly_tint_their_containing_field() {
    let mut h = Harness::mount(
        false,
        |focused: &bool, _| {
            let p = kit().0;
            field::text_entry_shell("shell", rune::text("Ask a follow-up"), *focused, &p)
        },
        (300.0, 100.0),
        false,
    );
    let p = kit().0;
    h.settle();
    let rest = h.by_key("shell").expect("shell").info;
    assert_eq!(rest.fill, p.input);
    h.update(|s, _| *s = true);
    h.settle();
    let focused = h.by_key("shell").expect("shell").info;
    assert_eq!(focused.fill, p.control_active, "background: var(--surface-control-active)");
    assert_ne!(focused.fill, rest.fill, "the tint is visible");
    assert_eq!(focused.border_color, rest.border_color, "no border change");
}
