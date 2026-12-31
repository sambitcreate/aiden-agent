//! port-of: renderer/components/app-controls-panel.test.tsx

use std::rc::Rc;

use aiden_desktop::app_controls::{AppControlsHandlers, AppControlsShown, ColorDraft, app_controls_view};
use aiden_json::Value;
use aiden_rune_test::Harness;
use aiden_settings_service::app_controls_service::{AppControlRow, AppControlSnapshot};
use aiden_ui::{Pal, Type};
use rune::{Cx, El, col};

#[derive(Default)]
struct Card {
    rows: Vec<AppControlRow>,
    changes: Vec<(String, Value)>,
    saving: Option<&'static str>,
    draft: ColorDraft,
}

fn row(id: &'static str, label: &'static str, description: &'static str, scope: &str, value: bool) -> AppControlRow {
    AppControlRow {
        id,
        label,
        description,
        scope: scope.to_owned(),
        value: value.into(),
        revision: "revision".to_owned(),
        color: false,
        options: None,
        disabled_reason: None,
    }
}

fn memory() -> Vec<AppControlRow> {
    let workspace = AppControlRow {
        disabled_reason: Some("Permission required"),
        ..row("memory.workspace", "Workspace memory", "The global gate also applies.", "Workspace — Demo", true)
    };
    vec![row("memory.enabled", "Memory", "Turning off does not delete facts.", "This Mac", false), workspace]
}

fn accent(value: &str) -> AppControlRow {
    let accent = row("appearance.light.accent", "Light accent", "Accent color in light mode.", "This Mac", false);
    AppControlRow { value: value.into(), color: true, ..accent }
}

fn view(card: &Card, _: &mut Cx<Card>) -> El {
    let handlers = AppControlsHandlers {
        change: Rc::new(|card: &mut Card, id: &str, value: Value| card.changes.push((id.to_owned(), value))),
        toggle_select: Rc::new(|_: &mut Card, _: &str| {}),
        color_draft: |card: &mut Card| &mut card.draft,
    };
    let look = aiden_shell::look::Look::new(false, aiden_ui::platform::Host::MacOs, false, true);
    let (p, t): (&Pal, &Type) = (&look.p, &look.t);
    let snapshot =
        AppControlSnapshot { title: "Memory", target: "This Mac".to_owned(), policy: "safe", rows: card.rows.clone() };
    let shown = AppControlsShown { open_select: None, saving: card.saving, draft: &card.draft };
    col().w_full().child(app_controls_view("card", &snapshot, &shown, &handlers, p, t))
}

/// ts: host catalog renders accessible real switches and preserves scope and disabled state without effects
#[test]
fn the_catalog_renders_real_switches_with_scope_and_disabled_state() {
    let mut h = Harness::mount(Card { rows: memory(), ..Card::default() }, view, (640.0, 400.0), false);
    let switches = h.all_by_role("switch");
    let names: Vec<_> = switches.iter().filter_map(|node| node.name()).collect();
    assert_eq!(names, ["Memory — This Mac", "Workspace memory — Workspace — Demo"]);
    assert!(h.by_label("Permission required").is_some());
    let tree = h.a11y().to_string();
    assert!(!tree.contains("revision"), "the revision stays out of what the card shows");
    assert_eq!(h.state().changes, []);

    // The disabled switch is a real one that refuses, and the other one asks for its new value.
    h.click_node(&switches[1]);
    assert_eq!(h.state().changes, []);
    h.click_node(&switches[0]);
    assert_eq!(h.state().changes, [("memory.enabled".to_owned(), Value::from(true))]);
}

/// main disables every row and Refresh while one is saved (app-controls-panel.tsx:110-141).
#[test]
fn no_row_changes_while_one_is_being_saved() {
    let card = Card { rows: memory(), saving: Some("memory.workspace"), ..Card::default() };
    let mut h = Harness::mount(card, view, (640.0, 400.0), false);
    for switch in h.all_by_role("switch") {
        assert!(switch.info.disabled, "{switch:?}");
        h.click_node(&switch);
    }
    assert_eq!(h.state().changes, []);
}

/// main's color row saves when the person is done with it, not at every step
/// (app-controls-panel.tsx:45-92).
#[test]
fn a_color_is_saved_once_it_is_whole() {
    const FIELD: &str = "card-appearance.light.accent";
    let rows = vec![accent("#2255aa")];
    let mut h = Harness::mount(Card { rows, ..Card::default() }, view, (640.0, 400.0), false);
    assert!(h.by_label("Light accent \u{2014} This Mac").is_some());
    let mut enter = |typed: &str, key: &str| {
        h.focus(FIELD);
        h.press(if cfg!(target_os = "macos") { "cmd+a" } else { "ctrl+a" });
        h.type_text(typed);
        assert_eq!(h.state().changes, [], "nothing is saved while typing");
        h.press(key);
        let mut saved = Vec::new();
        h.update(|card, _| saved = std::mem::take(&mut card.changes));
        saved
    };
    assert_eq!(enter("#zz", "Enter"), [], "not a color");
    assert_eq!(enter("#112233", "Escape"), [], "put back");
    assert_eq!(enter("#2255AA", "Enter"), [], "the color it has");
    assert_eq!(enter("ABCDEF", "Enter"), [("appearance.light.accent".to_owned(), Value::from("#abcdef"))]);
}
