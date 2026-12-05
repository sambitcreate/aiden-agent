//! port-of: renderer/lib/use-resize-handle.test.tsx

use std::rc::Rc;

use aiden_rune_test::Harness;
use aiden_shell::fake::Call;
use aiden_shell::resize::{PanelSide, ResizeDrag, ResizeEvent, ResizeOptions, ResizeOrientation, resize_divider};
use aiden_shell_core::split::{SIDEBAR_COLLAPSED_KEY, SIDEBAR_WIDTH_KEY};
use rune::{Cursor, Cx, El, Key, KeyEvent, Mods, el, row};

use crate::support::{self, a11y_node, focused, mount, one_workspace};

#[derive(Clone, Debug, Default, PartialEq)]
struct Log {
    resized: Vec<f32>,
    committed: Vec<f32>,
    resizing: Vec<bool>,
    toggles: u32,
}

struct Div {
    opts: ResizeOptions,
    log: Log,
    drag: Option<ResizeDrag>,
    mounted: bool,
}

fn apply(log: &mut Log, value: &mut f32, event: ResizeEvent) {
    match event {
        ResizeEvent::Resize(v) => {
            log.resized.push(v);
            *value = v;
        }
        ResizeEvent::Commit(v) => {
            log.committed.push(v);
            *value = v;
        }
        ResizeEvent::Resizing(on) => log.resizing.push(on),
        ResizeEvent::ToggleCollapse => log.toggles += 1,
    }
}

fn view(s: &Div, _cx: &mut Cx<Div>) -> El {
    let send = el().key("send").role("button").label("Send").focusable(true).w(80.0).h(32.0);
    let mut r = row().w_full().h_full().child(el().w(100.0)).child(send);
    if s.mounted {
        r = r.child(resize_divider(
            "divider",
            "Resize panel",
            s.opts,
            |s: &mut Div| &mut s.drag,
            Rc::new(|s: &mut Div, e, _tx| apply(&mut s.log, &mut s.opts.value, e)),
            el().w(7.0).h_full(),
        ));
    }
    r
}

fn options(value: f32) -> ResizeOptions {
    ResizeOptions::new(value, 200.0, 400.0)
}

fn mount_div(opts: ResizeOptions) -> Harness<Div> {
    Harness::mount(Div { opts, log: Log::default(), drag: None, mounted: true }, view, (800.0, 400.0), false)
}

fn value_now(h: &Harness<Div>) -> f64 {
    a11y_node(h, "divider").and_then(|n| n["range"][0].as_f64()).unwrap()
}

/// Presses the divider's centre, then moves along x by `dx` (and y by `dy`).
fn press(h: &mut Harness<Div>) -> (f32, f32) {
    let (x, y) = h.by_key("divider").unwrap().center();
    h.rt.pointer_move(x, y);
    h.rt.pointer_down(x, y);
    h.rt.frame(0.0);
    (x, y)
}

fn move_by(h: &mut Harness<Div>, at: (f32, f32), dx: f32, dy: f32) {
    h.rt.pointer_move(at.0 + dx, at.1 + dy);
    h.rt.frame(0.0);
}

fn release(h: &mut Harness<Div>, at: (f32, f32), dx: f32, dy: f32) {
    h.rt.pointer_up(at.0 + dx, at.1 + dy);
    h.rt.frame(0.0);
}

fn ev(key: Key, mods: Mods) -> KeyEvent {
    KeyEvent { key, mods }
}

/// ts: the divider reports its size, bounds and orientation, and leaves the tab order when disabled
#[test]
fn the_divider_reports_its_value_and_leaves_tab_order_when_disabled() {
    let mut h = mount_div(options(312.6));
    let node = a11y_node(&h, "divider").unwrap();
    assert_eq!(node["orientation"], "vertical");
    assert_eq!(node["range"][1].as_f64(), Some(200.0));
    assert_eq!(node["range"][2].as_f64(), Some(400.0));
    assert_eq!(value_now(&h), 313.0);
    assert!(h.by_key("divider").unwrap().info.focusable);
    h.update(|s, _| s.opts.disabled = true);
    assert!(!h.by_key("divider").unwrap().info.focusable);
    let at = press(&mut h);
    move_by(&mut h, at, 50.0, 0.0);
    release(&mut h, at, 50.0, 0.0);
    assert_eq!(options(300.0).key(&ev(Key::End, Mods::default()), false).map(|_| ()), Some(()));
    let disabled = ResizeOptions { disabled: true, ..options(300.0) };
    assert_eq!(disabled.key(&ev(Key::End, Mods::default()), false), None);
    let log = &h.state().log;
    assert!(log.resized.is_empty() && log.committed.is_empty(), "a disabled divider ignores input");
}

/// ts: a press that moves less than 3px is a click, not a resize
#[test]
fn a_small_press_is_a_click() {
    let mut h = mount_div(options(300.0));
    let at = press(&mut h);
    move_by(&mut h, at, 2.0, 2.0);
    release(&mut h, at, 2.0, 2.0);
    assert_eq!(h.state().log, Log::default());
    assert_eq!(value_now(&h), 300.0);
    assert!(h.state().drag.is_none_or(|d| d.cursor().is_none()));
}

/// ts: the threshold counts movement along the resize axis only
#[test]
fn the_threshold_counts_the_resize_axis_only() {
    let mut h = mount_div(options(300.0));
    let at = press(&mut h);
    move_by(&mut h, at, 2.0, 40.0);
    release(&mut h, at, 2.0, 40.0);
    assert_eq!(h.state().log, Log::default(), "moving across a column divider never resizes it");
}

/// ts: a mouse press never focuses the divider, so a later Enter goes where focus was; Tab still reaches it
#[test]
fn a_mouse_press_never_focuses_the_divider() {
    let mut h = mount_div(ResizeOptions { collapsible: true, ..options(300.0) });
    h.focus("send");
    let at = press(&mut h);
    release(&mut h, at, 0.0, 0.0);
    assert_eq!(h.focused().as_deref(), Some("send"));
    h.press("Tab");
    assert_eq!(h.focused().as_deref(), Some("divider"));
    h.press("Enter");
    assert_eq!(h.state().log.toggles, 1);
}

/// ts: a drag past the threshold follows the pointer within the bounds and commits on release
#[test]
fn a_drag_follows_the_pointer_and_commits_on_release() {
    let mut h = mount_div(options(300.0));
    let at = press(&mut h);
    move_by(&mut h, at, 3.0, 0.0);
    assert_eq!(h.state().log.resizing, vec![true]);
    assert_eq!(value_now(&h), 303.0);
    assert_eq!(h.state().drag.and_then(|d| d.cursor()), Some(Cursor::ResizeColumn), "the cursor holds while dragging");
    move_by(&mut h, at, 300.0, 0.0);
    assert_eq!(value_now(&h), 400.0, "never past the maximum");
    assert!(h.state().log.committed.is_empty(), "nothing settles mid-drag");
    release(&mut h, at, -80.0, 0.0);
    assert_eq!(h.state().log.committed, vec![220.0]);
    assert_eq!(h.state().log.resizing, vec![true, false]);
    assert!(h.state().drag.is_none());
    move_by(&mut h, at, 0.0, 0.0);
    assert_eq!(value_now(&h), 220.0, "the drag ended with the release");
}

/// ts: a canceled pointer keeps the size it reached
#[test]
fn a_cancelled_pointer_keeps_its_size() {
    let opts = options(300.0);
    let mut drag = opts.press(100.0, 100.0, true, Mods::default()).unwrap();
    drag.move_to(&opts, 140.0, 100.0);
    assert_eq!(drag.finish(&opts, 0.0, 100.0, true), vec![ResizeEvent::Commit(340.0), ResizeEvent::Resizing(false)]);
}

/// ts: a press with a modifier or another button, or from a second pointer, never resizes
#[test]
fn a_press_with_a_modifier_or_another_button_never_resizes() {
    let opts = options(300.0);
    for mods in [
        Mods { cmd: true, ..Mods::default() },
        Mods { ctrl: true, ..Mods::default() },
        Mods { alt: true, ..Mods::default() },
        Mods { shift: true, ..Mods::default() },
        Mods { logo: true, ..Mods::default() },
    ] {
        assert!(opts.press(100.0, 100.0, true, mods).is_none(), "{mods:?}");
    }
    // Another button or a second pointer is not the primary press.
    assert!(opts.press(100.0, 100.0, false, Mods::default()).is_none());
    let mut h = mount_div(opts);
    let (x, y) = h.by_key("divider").unwrap().center();
    h.rt.secondary_down(x, y);
    h.rt.pointer_move(x + 60.0, y);
    h.rt.secondary_up(x + 60.0, y);
    h.rt.frame(0.0);
    assert_eq!(h.state().log, Log::default());
}

/// ts: arrows step, Shift steps further, Home and End jump to the bounds
#[test]
fn arrows_step_and_home_end_jump() {
    let mut h = mount_div(options(300.0));
    h.press("Tab");
    h.press("Tab");
    assert_eq!(h.focused().as_deref(), Some("divider"));
    h.press("ArrowRight");
    assert_eq!(value_now(&h), 316.0);
    h.press("shift+ArrowRight");
    assert_eq!(value_now(&h), 356.0);
    h.press("ArrowLeft");
    assert_eq!(value_now(&h), 340.0);
    h.press("End");
    h.press("ArrowRight");
    assert_eq!(value_now(&h), 400.0, "never past the maximum");
    h.press("Home");
    h.press("shift+ArrowLeft");
    assert_eq!(value_now(&h), 200.0, "never under the minimum");
    assert_eq!(h.state().log.committed, vec![316.0, 356.0, 340.0, 400.0, 400.0, 200.0, 200.0], "each key settles");
    assert_eq!(h.state().opts.key(&ev(Key::Up, Mods::default()), false), None, "the other axis's arrows are not taken");
}

/// ts: Alt, Control and Meta with a key belong to the system
#[test]
fn alt_control_and_meta_belong_to_the_system() {
    let opts = ResizeOptions { collapsible: true, ..options(300.0) };
    for mods in [
        Mods { alt: true, ..Mods::default() },
        Mods { ctrl: true, ..Mods::default() },
        Mods { cmd: true, ..Mods::default() },
    ] {
        assert_eq!(opts.key(&ev(Key::Right, mods), false), None, "not taken");
        assert_eq!(opts.key(&ev(Key::Enter, mods), false), None);
    }
}

/// ts: a panel after the divider grows as it moves toward the start, and a row divider uses Up and Down
#[test]
fn an_end_panel_and_a_row_divider() {
    let end = ResizeOptions { panel: PanelSide::End, ..options(300.0) };
    assert_eq!(end.key(&ev(Key::Left, Mods::default()), false), Some(ResizeEvent::Commit(316.0)));
    let mut drag = ResizeOptions { value: 316.0, ..end }.press(100.0, 100.0, true, Mods::default()).unwrap();
    assert_eq!(
        drag.move_to(&ResizeOptions { value: 316.0, ..end }, 80.0, 100.0).last(),
        Some(&ResizeEvent::Resize(336.0))
    );

    let mut h = mount_div(ResizeOptions {
        orientation: ResizeOrientation::Horizontal,
        panel: PanelSide::End,
        ..options(300.0)
    });
    assert_eq!(a11y_node(&h, "divider").unwrap()["orientation"], "horizontal");
    h.focus("divider");
    h.press("ArrowUp");
    assert_eq!(value_now(&h), 316.0);
    h.press("shift+ArrowDown");
    assert_eq!(value_now(&h), 276.0);
    assert_eq!(h.state().opts.key(&ev(Key::Left, Mods::default()), false), None, "left and right are not taken");
    let row = h.state().opts;
    let mut drag = row.press(100.0, 100.0, true, Mods::default()).unwrap();
    assert_eq!(drag.move_to(&row, 100.0, 50.0).last(), Some(&ResizeEvent::Resize(326.0)));
    assert_eq!(drag.cursor(), Some(Cursor::ResizeRow));
}

/// ts: right-to-left text flips the horizontal direction for keys and drags
#[test]
fn right_to_left_flips_the_horizontal_direction() {
    let mut log = Log::default();
    let mut opts = ResizeOptions { rtl: true, ..options(300.0) };
    // The start panel sits to the right, so moving the divider left widens it.
    for (k, want) in [(Key::Left, 316.0), (Key::Right, 300.0)] {
        let e = opts.key(&ev(k, Mods::default()), false).unwrap();
        apply(&mut log, &mut opts.value, e);
        assert_eq!(opts.value, want);
    }
    let mut drag = opts.press(100.0, 100.0, true, Mods::default()).unwrap();
    drag.move_to(&opts, 60.0, 100.0);
    for e in drag.finish(&opts, 60.0, 100.0, false) {
        apply(&mut log, &mut opts.value, e);
    }
    assert_eq!(log.committed, vec![316.0, 300.0, 340.0]);
}

/// ts: Enter toggles collapse only for a panel that can collapse, once per press
#[test]
fn enter_toggles_collapse_once_per_press() {
    let collapsible = ResizeOptions { collapsible: true, ..options(300.0) };
    let enter = ev(Key::Enter, Mods::default());
    assert_eq!(collapsible.key(&enter, false), Some(ResizeEvent::ToggleCollapse), "Enter is taken");
    assert_eq!(collapsible.key(&enter, true), None, "a held key does not toggle again");
    assert_eq!(options(300.0).key(&enter, false), None, "Enter is left alone");
}

/// ts: unmounting mid-drag ends the drag and restores the cursor
#[test]
fn unmounting_mid_drag_ends_the_drag() {
    let mut h = mount_div(options(300.0));
    let at = press(&mut h);
    move_by(&mut h, at, 20.0, 0.0);
    h.update(|s, _| {
        s.mounted = false;
        if let Some(d) = s.drag.take() {
            for e in d.abort() {
                apply(&mut s.log, &mut s.opts.value, e);
            }
        }
    });
    assert_eq!(h.state().log.resizing, vec![true, false]);
    assert!(h.state().drag.is_none(), "no drag holds the cursor");
    move_by(&mut h, at, 60.0, 0.0);
    assert_eq!(h.state().log.resized, vec![320.0]);
}

/// ts: the sidebar divider drags and saves its width, and Enter hides the sidebar and focuses its toggle
#[test]
fn the_sidebar_divider_drags_saves_and_enter_hides() {
    let mut h = mount(one_workspace(&["Alpha"]));
    let divider = a11y_node(&h, "shell-divider").unwrap();
    assert_eq!(divider["name"], "Resize sidebar");
    assert_eq!(divider["range"][0].as_f64(), Some(272.0));
    let (x, y) = h.by_key("shell-divider").unwrap().center();
    h.rt.pointer_move(x, y);
    h.rt.pointer_down(x, y);
    h.rt.pointer_move(x + 28.0, y);
    h.rt.pointer_up(x + 28.0, y);
    h.rt.frame(0.0);
    assert_eq!(a11y_node(&h, "shell-divider").unwrap()["range"][0].as_f64(), Some(300.0));
    assert!(h.state().calls.contains(&Call::Persist(SIDEBAR_WIDTH_KEY.into(), "300".into())));

    h.focus("shell-divider");
    support::send(&mut h, ev(Key::Enter, Mods::default()));
    assert!(h.state().calls.contains(&Call::Persist(SIDEBAR_COLLAPSED_KEY.into(), "1".into())));
    h.settle();
    assert!(h.by_key("shell-divider").is_none_or(|d| !d.info.focusable), "the hidden divider leaves the tab order");
    assert_eq!(focused(&h).as_deref(), Some("sidebar-toggle"));
    assert_eq!(h.by_key("sidebar-toggle").unwrap().name(), Some("Show sidebar"));
}
