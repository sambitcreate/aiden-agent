//! port-of: renderer/components/app-controls-panel.test.tsx

use std::rc::Rc;

use aiden_desktop::app_controls::{AppControlsHandlers, app_controls_view};
use aiden_json::Value;
use aiden_rune_test::Harness;
use aiden_settings_service::app_controls_service::{AppControlRow, AppControlSnapshot};
use aiden_ui::{Pal, Type};
use rune::{Cx, El, col};

#[derive(Default)]
struct Card {
    changes: Vec<(String, Value)>,
}

fn row(id: &'static str, label: &'static str, description: &'static str, scope: &str, value: bool) -> AppControlRow {
    AppControlRow {
        id,
        label,
        description,
        scope: scope.to_owned(),
        value: value.into(),
        revision: "revision".to_owned(),
        options: None,
        disabled_reason: None,
    }
}

fn snapshot() -> AppControlSnapshot {
    let workspace = AppControlRow {
        disabled_reason: Some("Permission required"),
        ..row("memory.workspace", "Workspace memory", "The global gate also applies.", "Workspace — Demo", true)
    };
    AppControlSnapshot {
        title: "Memory",
        target: "This Mac".to_owned(),
        policy: "safe",
        rows: vec![row("memory.enabled", "Memory", "Turning off does not delete facts.", "This Mac", false), workspace],
    }
}

fn view(_: &Card, _: &mut Cx<Card>) -> El {
    let handlers = AppControlsHandlers {
        change: Rc::new(|card: &mut Card, id: &str, value: Value| card.changes.push((id.to_owned(), value))),
        toggle_select: Rc::new(|_: &mut Card, _: &str| {}),
    };
    let look = aiden_shell::look::Look::new(false, aiden_ui::platform::Host::MacOs, false, true);
    let (p, t): (&Pal, &Type) = (&look.p, &look.t);
    col().w_full().child(app_controls_view("card", &snapshot(), None, &handlers, p, t))
}

/// ts: host catalog renders accessible real switches and preserves scope and disabled state without effects
#[test]
fn the_catalog_renders_real_switches_with_scope_and_disabled_state() {
    let mut h = Harness::mount(Card::default(), view, (640.0, 400.0), false);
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
