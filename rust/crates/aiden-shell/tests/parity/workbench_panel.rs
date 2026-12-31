//! port-of: renderer/components/workbench-panel.test.tsx

use std::rc::Rc;

use aiden_rune_test::{Harness, Node};
use aiden_shell::look::Look;
use aiden_shell::workbench::{
    PressHandler, StripKeys, WorkbenchLook, WorkbenchPanel, WorkbenchState, WorkbenchStrip, WorkbenchTab, WorkbenchUi,
    WorkbenchView, WorkbenchWidth, workbench_panel, workbench_tab_key, workbench_tab_strip,
};
use aiden_shell_core::environment_layout::ENVIRONMENT_PANEL_WIDTH_BOUNDS;
use aiden_ui::focus::RING_REACH;
use aiden_ui::platform::Host;
use rune::{Cx, El, Key, KeyEvent, Mods, Tx, col, el, row, text};

const STRIP_TABS: [(&str, &str); 3] = [("notes", "Notes"), ("log", "Log"), ("pinned", "Pinned")];

/// `StripHarness`: a tab set that is not the workspace's.
struct Strip {
    ui: WorkbenchUi,
    open: Vec<&'static str>,
    selected: String,
    renaming: Option<String>,
    busy: bool,
    launcher: bool,
    restore_focus: bool,
    width: f32,
    events: Vec<String>,
}

impl Strip {
    fn new() -> Self {
        Self {
            ui: WorkbenchUi::default(),
            open: STRIP_TABS.iter().map(|(id, _)| *id).collect(),
            selected: "notes".to_owned(),
            renaming: None,
            busy: false,
            launcher: true,
            restore_focus: false,
            width: 600.0,
            events: Vec::new(),
        }
    }
}

fn look() -> Look {
    Look::new(false, Host::MacOs, false, true)
}

fn strip_view(s: &Strip, _: &mut Cx<Strip>) -> El {
    let l = look();
    let tabs = STRIP_TABS
        .iter()
        .filter(|(id, _)| s.open.contains(id))
        .map(|(id, label)| {
            let mut tab = WorkbenchTab::new(id, id, label, s.selected == *id);
            tab.closable = *id != "pinned";
            if *id == "log" {
                tab.renameable = true;
                tab.wrap = Some(Box::new(|button| row().key("log-wrapper").child(button)));
                tab.editor = (s.renaming.as_deref() == Some(*id)).then(|| {
                    el().key("rename-log").role("textbox").label("Rename Log").focusable(true).w(60.0).h(20.0)
                });
            }
            tab
        })
        .collect();
    let strip = WorkbenchStrip {
        tabs,
        prefix: "test".to_owned(),
        keys: StripKeys::new("test"),
        label: "Test views".to_owned(),
        busy: s.busy,
        on_select: Rc::new(|s: &mut Strip, id: &str, _: &mut Tx| {
            s.events.push(format!("select:{id}"));
            s.selected = id.to_owned();
        }),
        on_close_tab: Rc::new(|s: &mut Strip, id: &str, tx: &mut Tx| {
            s.events.push(format!("close:{id}"));
            s.open.retain(|open| *open != id);
            if s.selected == id {
                s.selected = s.open.first().map(|id| (*id).to_owned()).unwrap_or_default();
            }
            if s.restore_focus {
                tx.focus(workbench_tab_key("test", &s.selected), true);
            }
        }),
        on_rename: Rc::new(|s: &mut Strip, id: &str, _: &mut Tx| {
            s.events.push(format!("rename:{id}"));
            s.renaming = Some(id.to_owned());
        }),
        new_tab: s.launcher.then(|| {
            let open: PressHandler<Strip> = Rc::new(|s, _| s.events.push("new-tab".to_owned()));
            ("New test tab".to_owned(), open)
        }),
        tab_menu: true,
        close_label: "Close test panel".to_owned(),
        close_title: "Close test panel".to_owned(),
        shortcut: ("⇧⌘E".to_owned(), Some("Meta+Shift+E".to_owned())),
        on_close: Rc::new(|s: &mut Strip, _: &mut Tx| s.events.push("close-panel".to_owned())),
        trailing_clearance: 0.0,
    };
    let look = WorkbenchLook {
        ui: |s: &mut Strip| &mut s.ui,
        drag: |s| &mut s.ui.drag,
        state: &s.ui,
        m: &l.m,
        p: &l.p,
        t: &l.t,
    };
    col()
        .w_full()
        .h_full()
        .child(row().w(s.width).child(workbench_tab_strip(strip, &look)))
        .child(el().key("test-notes-panel").role("tabpanel").label("Notes").w(10.0).h(10.0))
        .child(el().key("address").role("textbox").label("Address").focusable(true).w(80.0).h(24.0))
}

fn strip(change: impl FnOnce(&mut Strip)) -> Harness<Strip> {
    let mut state = Strip::new();
    change(&mut state);
    Harness::mount(state, strip_view, (900.0, 500.0), false)
}

fn tab<S>(h: &Harness<S>, name: &str) -> Node {
    h.by_role("tab", name).unwrap_or_else(|| panic!("tab {name}"))
}

fn press_on<S>(h: &mut Harness<S>, name: &str, chord: &str) {
    let key = tab(h, name).key().to_owned();
    h.focus(&key);
    h.press(chord);
    h.settle();
}

fn press_f2<S>(h: &mut Harness<S>, name: &str) {
    let key = tab(h, name).key().to_owned();
    h.focus(&key);
    h.rt.key(KeyEvent { key: Key::Function(2), mods: Mods::default() });
    h.settle();
}

fn button<S>(h: &Harness<S>, name: &str) -> Node {
    h.by_role("button", name).unwrap_or_else(|| panic!("button {name}"))
}

fn click<S>(h: &mut Harness<S>, role: &str, name: &str) {
    let node = h.by_role(role, name).unwrap_or_else(|| panic!("{role} {name}"));
    h.click_node(&node);
    h.settle();
}

/// The accessibility node named `name` with `role`.
fn a11y_node<S>(h: &Harness<S>, role: &str, name: &str) -> serde_json::Value {
    fn find(node: &serde_json::Value, role: &str, name: &str) -> Option<serde_json::Value> {
        let is = |field: &str, want: &str| {
            node.get(field).and_then(|v| v.as_str()).is_some_and(|got| got.eq_ignore_ascii_case(want))
        };
        if is("role", role) && (is("label", name) || is("name", name)) {
            return Some(node.clone());
        }
        match node {
            serde_json::Value::Array(items) => items.iter().find_map(|child| find(child, role, name)),
            serde_json::Value::Object(fields) => fields.values().find_map(|child| find(child, role, name)),
            _ => None,
        }
    }
    let tree = h.a11y();
    find(&tree, role, name).unwrap_or_else(|| panic!("no {role} {name} in {tree:#}"))
}

/// ts: a non-workspace tab set renders as one tablist with a single tab stop
#[test]
fn a_tab_set_is_one_tablist_with_one_stop() {
    let mut h = strip(|_| {});
    assert!(h.by_role("tablist", "Test views").is_some());
    let names: Vec<String> = h.all_by_role("tab").iter().filter_map(|tab| tab.name().map(str::to_owned)).collect();
    assert_eq!(names, ["Notes", "Log", "Pinned"]);
    let notes = tab(&h, "Notes");
    assert!(notes.info.item_selected);
    assert_eq!(notes.key(), "test-notes-tab");
    assert!(a11y_node(&h, "tab", "Notes").get("controls").is_some(), "the selected tab names its panel");
    assert!(h.by_key("log-wrapper").is_some(), "the caller's wrapper stays around its tab");
    // Tab reaches the selected tab only; the next stop is outside the tab buttons.
    h.focus("test-notes-tab");
    h.press("Tab");
    let next = h.focused().unwrap_or_default();
    assert!(!["test-log-tab", "test-pinned-tab"].contains(&next.as_str()), "{next}");
}

/// ts: arrow keys, Home and End move the selection and wrap at the ends
#[test]
fn arrows_home_and_end_move_the_selection() {
    let mut h = strip(|_| {});
    for (from, chord, to) in [
        ("Notes", "ArrowRight", "Log"),
        ("Log", "End", "Pinned"),
        ("Pinned", "ArrowRight", "Notes"),
        ("Notes", "ArrowLeft", "Pinned"),
        ("Pinned", "Home", "Notes"),
    ] {
        press_on(&mut h, from, chord);
        assert!(tab(&h, to).info.item_selected, "{from} {chord}");
        assert_eq!(h.focused().as_deref(), Some(tab(&h, to).key()), "{from} {chord}");
    }
}

/// ts: Delete closes a closable tab but never a fixed one
#[test]
fn delete_closes_only_closable_tabs() {
    let mut h = strip(|_| {});
    assert!(h.by_role("button", "Close Pinned tab").is_none());
    press_on(&mut h, "Pinned", "Delete");
    assert!(h.by_role("tab", "Pinned").is_some());
    press_on(&mut h, "Log", "Delete");
    assert!(h.by_role("tab", "Log").is_none());
    click(&mut h, "button", "Close Notes tab");
    assert!(h.by_role("tab", "Notes").is_none());
    assert_eq!(h.state().events, ["close:log", "close:notes"]);
}

/// ts: closing a tab puts focus back on the selected tab once the strip has rendered
#[test]
fn closing_a_tab_returns_focus_to_the_selected_one() {
    let mut h = strip(|s| s.restore_focus = true);
    click(&mut h, "tab", "Log");
    press_on(&mut h, "Log", "Delete");
    assert!(h.by_role("tab", "Log").is_none());
    assert_eq!(h.focused().as_deref(), Some("test-notes-tab"));
}

/// ts: focus moved out of the strip before the restoring frame stays where it was put
#[test]
fn focus_moved_elsewhere_after_a_close_stays_there() {
    let mut h = strip(|s| s.restore_focus = true);
    h.focus("test-log-tab");
    h.press("Delete");
    // The caller moves on before the strip settles; nothing pulls focus back.
    h.focus("address");
    h.settle();
    assert_eq!(h.state().events, ["close:log"]);
    assert!(h.by_role("tab", "Log").is_none());
    assert_eq!(h.focused().as_deref(), Some("address"));
}

/// ts: F2 and double-click rename only tabs that support it, and the editor replaces the button
#[test]
fn f2_and_double_click_rename_where_supported() {
    let mut h = strip(|_| {});
    press_f2(&mut h, "Notes");
    let notes = tab(&h, "Notes");
    h.click_node(&notes);
    h.click_node(&notes);
    assert!(!h.state().events.iter().any(|event| event.starts_with("rename:")), "{:?}", h.state().events);
    press_f2(&mut h, "Log");
    assert_eq!(h.state().events.last().map(String::as_str), Some("rename:log"));
    assert!(h.by_role("textbox", "Rename Log").is_some());
    assert!(h.by_role("tab", "Log").is_none());
    assert!(h.by_role("button", "Close Log tab").is_some());

    let mut h = strip(|_| {});
    let log = tab(&h, "Log");
    h.click_node(&log);
    h.click_node(&log);
    assert_eq!(h.state().events.iter().filter(|event| *event == "rename:log").count(), 1);
}

/// ts: busy disables tab navigation but leaves Close panel usable
#[test]
fn busy_waits_everywhere_but_close_panel() {
    let mut h = strip(|s| s.busy = true);
    for name in ["Notes", "Log", "Pinned"] {
        click(&mut h, "tab", name);
    }
    click(&mut h, "button", "Close Notes tab");
    click(&mut h, "button", "New test tab");
    assert_eq!(h.state().events, Vec::<String>::new());
    let states = a11y_node(&h, "tab", "Notes")["states"].clone();
    assert!(states.as_array().is_some_and(|all| all.iter().any(|state| state == "disabled")), "{states}");
    click(&mut h, "button", "Open tabs");
    assert_eq!(h.all_by_role("menuitem").len(), 3);
    click(&mut h, "menuitem", "Pinned");
    assert_eq!(h.state().selected, "notes");
    h.press("Escape");
    h.settle();
    assert!(!h.state().ui.menu_open);
    click(&mut h, "button", "Close test panel");
    assert_eq!(h.state().events, ["close-panel"]);
}

/// ts: the new-tab launcher appears only when the tab set has one
#[test]
fn the_launcher_is_optional() {
    let h = strip(|s| s.launcher = false);
    assert!(h.by_role("button", "New test tab").is_none());
    let mut h = strip(|_| {});
    click(&mut h, "button", "New test tab");
    assert_eq!(h.state().events, ["new-tab"]);
}

/// ts: Open tabs lists every tab and selects the one chosen
#[test]
fn open_tabs_lists_and_selects() {
    let mut h = strip(|_| {});
    h.focus("test-open-tabs");
    h.press("Enter");
    h.settle();
    assert!(h.state().ui.menu_open, "{:?}", h.state().events);
    let names: Vec<String> =
        h.all_by_role("menuitem").iter().filter_map(|item| item.name().map(str::to_owned)).collect();
    assert_eq!(names, ["Notes", "Log", "Pinned"]);
    click(&mut h, "menuitem", "Pinned");
    assert!(tab(&h, "Pinned").info.item_selected);
    assert!(h.all_by_role("menuitem").is_empty());
}

/// ts: the strip scrolls a selected tab past either edge back into view, clear of the faded edges
#[test]
fn a_selected_tab_scrolls_clear_of_the_faded_edges() {
    let mut h = strip(|s| s.width = 300.0);
    let span = |h: &Harness<Strip>, key: &str| {
        let rect = h.by_key(key).unwrap_or_else(|| panic!("{key}")).info.rect;
        (rect[0], rect[0] + rect[2])
    };
    let list = span(&h, "test-tablist");
    let first = span(&h, "test-notes-wrap");
    // The strip's own padding (`-mx-1 p-1`, workbench-panel.tsx:170) is room for a focus ring.
    assert!((first.0 - list.0 - RING_REACH).abs() < 1.0, "the first tab already shows");
    assert!(span(&h, "test-pinned-wrap").1 > list.1, "the strip has more tabs than room");
    press_on(&mut h, "Notes", "End");
    h.advance_in_steps(1000.0, 16.0);
    let last = span(&h, "test-pinned-wrap");
    assert!(last.1 <= list.1 + 0.5 && last.0 >= list.0 + 15.5, "{last:?} in {list:?}");
    press_on(&mut h, "Pinned", "Home");
    h.advance_in_steps(1000.0, 16.0);
    assert!((span(&h, "test-notes-wrap").0 - first.0).abs() < 1.0);
}

/// The same for a tab nobody pressed: one opened by a link or the top bar, and one restored at launch.
#[test]
fn a_tab_opened_from_outside_the_strip_is_scrolled_into_view() {
    let shown = |h: &mut Harness<Strip>, key: &str| {
        h.advance_in_steps(1000.0, 16.0);
        let span = |key: &str| {
            let rect = h.by_key(key).unwrap_or_else(|| panic!("{key}")).info.rect;
            (rect[0], rect[0] + rect[2])
        };
        let (list, tab) = (span("test-tablist"), span(key));
        assert!(tab.0 >= list.0 - 0.5 && tab.1 <= list.1 + 0.5, "{key} {tab:?} in {list:?}");
    };
    let mut h = strip(|s| {
        s.width = 300.0;
        s.selected = "pinned".to_owned();
    });
    shown(&mut h, "test-pinned-wrap");
    h.update(|s, _| s.selected = "notes".to_owned());
    shown(&mut h, "test-notes-wrap");
    h.update(|s, _| s.selected = "pinned".to_owned());
    shown(&mut h, "test-pinned-wrap");
    // Fewer tabs: the selected one stays in view.
    h.update(|s, _| s.open.retain(|id| *id != "log"));
    shown(&mut h, "test-pinned-wrap");
}

/// ts: Close panel names the panel toggle shortcut
#[test]
fn close_panel_names_its_shortcut() {
    let h = strip(|_| {});
    assert_eq!(button(&h, "Close test panel").info.help.as_deref(), Some("Close test panel (⇧⌘E)"));
    assert_eq!(
        a11y_node(&h, "button", "Close test panel").get("shortcut").and_then(|v| v.as_str()),
        Some("Meta+Shift+E")
    );
}

/// `NotesWorkbench`: the test-only consumer, with the width it saved.
struct Notes {
    ui: WorkbenchUi,
    width: WorkbenchWidth,
    saved: Option<String>,
    container: f64,
    open: bool,
    covered: bool,
    selected: String,
}

impl Notes {
    fn new(saved: Option<String>) -> Self {
        Self {
            ui: WorkbenchUi::default(),
            width: WorkbenchWidth::restore(saved.as_deref(), ENVIRONMENT_PANEL_WIDTH_BOUNDS),
            saved,
            container: 1600.0,
            open: true,
            covered: false,
            selected: "notes".to_owned(),
        }
    }

    fn set_open(&mut self, open: bool) {
        self.open = open;
        if !open {
            self.ui.dismiss_menu();
        }
    }

    fn state(&self) -> WorkbenchState {
        match (self.open, self.covered) {
            (false, _) => WorkbenchState::Closed,
            (true, true) => WorkbenchState::Covered,
            (true, false) => WorkbenchState::Open,
        }
    }
}

fn notes_view(s: &Notes, _: &mut Cx<Notes>) -> El {
    let l = look();
    let tabs = [("notes", "Notes"), ("log", "Log")]
        .into_iter()
        .map(|(id, label)| {
            let mut tab = WorkbenchTab::new(id, id, label, s.selected == id);
            tab.closable = false;
            tab
        })
        .collect();
    let presented = s.state() == WorkbenchState::Open;
    let log = s.selected == "log";
    let panel = WorkbenchPanel {
        key: "notes-panel".to_owned(),
        resize_key: "notes-resize".to_owned(),
        label: "Notes work surface".to_owned(),
        resize_label: "Resize notes panel".to_owned(),
        state: s.state(),
        preferred_width: s.width.preferred,
        container_width: s.container,
        floating_above: 0.0,
        bounds: ENVIRONMENT_PANEL_WIDTH_BOUNDS,
        on_resize: Rc::new(|s: &mut Notes, change| {
            if let Some(saved) = s.width.apply(change) {
                s.saved = Some(saved);
            }
        }),
        strip: WorkbenchStrip {
            tabs,
            prefix: "notes".to_owned(),
            keys: StripKeys::new("notes"),
            label: "Notes views".to_owned(),
            busy: false,
            on_select: Rc::new(|s: &mut Notes, id: &str, _: &mut Tx| s.selected = id.to_owned()),
            on_close_tab: Rc::new(|_: &mut Notes, _: &str, _: &mut Tx| {}),
            on_rename: Rc::new(|_: &mut Notes, _: &str, _: &mut Tx| {}),
            new_tab: None,
            tab_menu: true,
            close_label: "Close notes panel".to_owned(),
            close_title: "Close notes panel".to_owned(),
            shortcut: ("⇧⌘E".to_owned(), None),
            on_close: Rc::new(|s: &mut Notes, _: &mut Tx| s.set_open(false)),
            trailing_clearance: 0.0,
        },
        notice: None,
        floating: false,
        view: WorkbenchView {
            id: s.selected.clone(),
            label: Some(if log { "Log" } else { "Notes" }.to_owned()),
            draw: Box::new(move |width| {
                let body = if log {
                    format!("Log body at {width}px")
                } else {
                    format!("Notes body {}", if presented { "presented" } else { "hidden" })
                };
                text(body).key("body")
            }),
        },
    };
    let look = WorkbenchLook {
        ui: |s: &mut Notes| &mut s.ui,
        drag: |s| &mut s.ui.drag,
        state: &s.ui,
        m: &l.m,
        p: &l.p,
        t: &l.t,
    };
    row()
        .w_full()
        .h_full()
        .child(
            el().key("toggle")
                .role("button")
                .label("Toggle notes panel")
                .w(40.0)
                .h(40.0)
                .on_press(|s: &mut Notes| s.set_open(!s.open)),
        )
        .child(el().grow(1.0))
        .child(workbench_panel(panel, &look))
}

fn notes(change: impl FnOnce(&mut Notes)) -> Harness<Notes> {
    let mut state = Notes::new(None);
    change(&mut state);
    let width = state.container as f32;
    Harness::mount(state, notes_view, (width, 800.0), false)
}

/// An element whether or not it can be reached: a closed or covered surface stays mounted, inert.
fn any_key(h: &Harness<Notes>, key: &str) -> Option<Node> {
    let is_key = |shown: &str| shown == key || shown.ends_with(&format!("/{key}"));
    h.elements().into_iter().find(|e| e.key.as_deref().is_some_and(is_key)).map(|info| Node { info })
}

fn surface(h: &Harness<Notes>) -> Node {
    any_key(h, "notes-panel").expect("the notes surface is rendered")
}

fn body(h: &Harness<Notes>) -> String {
    any_key(h, "body").and_then(|node| node.info.text).unwrap_or_default()
}

/// The divider's value, minimum and maximum.
fn range(h: &Harness<Notes>) -> (f64, f64, f64) {
    let node = a11y_node(h, "splitter", "Resize notes panel");
    let at = |index: usize| node["range"][index].as_f64().expect("range");
    (at(0), at(1), at(2))
}

fn press_divider(h: &mut Harness<Notes>, chord: &str) {
    h.focus("notes-resize");
    h.press(chord);
    h.settle();
}

/// ts: a non-workspace tab set renders and toggles through the shell
#[test]
fn a_tab_set_toggles_through_the_shell() {
    let mut h = notes(|s| s.open = false);
    assert!(surface(&h).info.inert);
    assert!(!any_key(&h, "notes-resize").expect("divider").info.focusable);

    assert!(h.click("toggle"));
    h.settle();
    assert!(!surface(&h).info.inert);
    assert!(h.by_role("complementary", "Notes work surface").is_some());
    assert!(h.by_key("notes-resize").expect("divider").info.focusable);
    assert!(h.by_role("tabpanel", "Notes").is_some());
    assert_eq!(body(&h), "Notes body presented");
    assert!(h.by_key("notes-log-panel").is_none(), "only the selected view is mounted");

    click(&mut h, "tab", "Log");
    assert!(h.by_role("tabpanel", "Log").is_some());
    assert_eq!(body(&h), "Log body at 560px");
    assert!(h.by_key("notes-notes-panel").is_none());

    click(&mut h, "button", "Close notes panel");
    assert!(surface(&h).info.inert);
    assert!(h.click("toggle"));
    h.settle();
    assert!(!surface(&h).info.inert);
    assert!(tab(&h, "Log").info.item_selected);
}

/// ts: a covered shell keeps its open state but leaves the tab order and the accessibility tree
#[test]
fn a_covered_shell_is_out_of_reach() {
    let h = notes(|s| s.covered = true);
    assert!(h.state().open);
    assert!(surface(&h).info.inert);
    assert!(!h.a11y().to_string().contains("Notes work surface"));
    assert_eq!(body(&h), "Notes body hidden");
}

/// ts: closing the surface dismisses its native Open tabs menu and drops the pending choice
#[test]
fn closing_drops_the_open_tabs_menu() {
    let mut h = notes(|_| {});
    click(&mut h, "button", "Open tabs");
    assert_eq!(h.all_by_role("menuitem").len(), 2);
    h.update(|s, _| s.set_open(false));
    h.settle();
    assert!(h.all_by_role("menuitem").is_empty());
    h.update(|s, _| s.set_open(true));
    h.settle();
    assert!(h.all_by_role("menuitem").is_empty(), "reopening does not bring the list back");
    assert!(!tab(&h, "Log").info.item_selected);
    // The reopened surface's own menu still works.
    click(&mut h, "button", "Open tabs");
    click(&mut h, "menuitem", "Log");
    assert!(tab(&h, "Log").info.item_selected);
}

/// ts: keyboard resizing clamps to the bounds the container allows and keeps the clamped width
#[test]
fn keyboard_resizing_clamps_and_keeps_the_width() {
    let mut h = notes(|_| {});
    assert_eq!(range(&h), (560.0, 480.0, 720.0));
    press_divider(&mut h, "End");
    assert_eq!(range(&h).0, 720.0);
    press_divider(&mut h, "ArrowLeft");
    assert_eq!(range(&h).0, 720.0);
    assert_eq!(h.state().saved.as_deref(), Some("720"));
    press_divider(&mut h, "Home");
    press_divider(&mut h, "ArrowRight");
    assert_eq!(range(&h).0, 480.0);
    press_divider(&mut h, "shift+ArrowLeft");
    assert_eq!(range(&h).0, 520.0);
    assert_eq!(h.state().saved.as_deref(), Some("520"));
    let saved = h.state().saved.clone();
    let h = Harness::mount(Notes::new(saved), notes_view, (1600.0, 800.0), false);
    assert_eq!(range(&h).0, 520.0);
}

/// ts: Enter on the divider closes the panel
#[test]
fn enter_on_the_divider_closes() {
    let mut h = notes(|_| {});
    press_divider(&mut h, "Enter");
    assert_eq!(h.state().state(), WorkbenchState::Closed);
}

/// ts: the shell pins beside the content when it fits and floats when it does not
#[test]
fn the_shell_pins_or_floats() {
    let mut h = notes(|s| s.container = 1100.0);
    assert_eq!(surface(&h).info.rect[1], 0.0, "pinned from the top");
    assert_eq!(range(&h).2, 540.0);
    press_divider(&mut h, "End");
    assert_eq!(range(&h).0, 540.0);
    let h = notes(|s| s.container = 900.0);
    let rect = surface(&h).info.rect;
    assert_eq!(rect[1], 56.0, "floating below the top bar");
    assert_eq!(rect[0] + rect[2], 888.0);
}

/// The divider lies half over the content beside the panel, first in the panel's Tab order, and
/// its line ends at a floating panel's rounded corners (`workbench-panel.tsx`, main #1276).
#[test]
fn the_divider_straddles_the_panels_edge() {
    for (container, inline) in [(1600.0, true), (900.0, false)] {
        let mut h = notes(|s| s.container = container);
        let [left, top, _, height] = surface(&h).info.rect;
        let divider = h.by_key("notes-resize").expect("the divider");
        assert_eq!(divider.info.rect, [left - 4.0, top, 8.0, height], "inline: {inline}");
        let line = |h: &Harness<Notes>| {
            let within = format!("{}/", divider.info.path);
            let drawn = h.elements().into_iter().filter(|e| e.path.starts_with(&within));
            let shown = drawn.filter(|e| e.effective_fill.is_some_and(|fill| fill.a > 0.0)).map(|e| e.rect);
            shown.max_by(|a, b| a[2].total_cmp(&b[2])).expect("the divider's line")
        };
        let inset = if inline { 0.0 } else { aiden_theme::generated::RADII.sheet };
        assert_eq!(line(&h), [left, top + inset, 1.0, height - 2.0 * inset], "inline: {inline}");
        h.focus("toggle");
        h.press("Tab");
        h.settle();
        assert_eq!(h.focused().as_deref(), Some("notes-resize"), "Tab reaches it before the tabs");
        assert_eq!(line(&h)[2], 2.0, "its focus mark");
    }
}
