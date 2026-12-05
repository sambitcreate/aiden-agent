//! port-of: main/handlers/window-controls.test.ts
//!
//! app:window:* against a small window double that keeps its own state: the window's resulting
//! state is the oracle, not the calls made on it.

use aiden_json::{Value, json};
use aiden_shared::window_chrome::WindowControlsState;
use aiden_shell_core::window_controls::{
    ControlledWindow, MenuPoint, WINDOW_CLOSE_CHANNEL, WINDOW_GET_STATE_CHANNEL, WINDOW_MINIMIZE_CHANNEL,
    WINDOW_SHOW_MENU_CHANNEL, WINDOW_TOGGLE_MAXIMIZE_CHANNEL, WindowControlsTracker, handle_window_control,
};

#[derive(Default)]
struct FakeWindow {
    destroyed: bool,
    maximized: bool,
    minimized: bool,
    full_screen: bool,
    close_requests: u32,
    events: Vec<&'static str>,
}

impl ControlledWindow for FakeWindow {
    fn document_id(&self) -> u64 {
        7
    }
    fn is_destroyed(&self) -> bool {
        self.destroyed
    }
    fn is_maximized(&self) -> bool {
        self.maximized
    }
    fn is_full_screen(&self) -> bool {
        self.full_screen
    }
    fn minimize(&mut self) {
        self.minimized = true;
        self.events.push("minimize");
    }
    fn maximize(&mut self) {
        self.maximized = true;
        self.events.push("maximize");
    }
    fn unmaximize(&mut self) {
        self.maximized = false;
        self.events.push("unmaximize");
    }
    fn close(&mut self) {
        self.close_requests += 1;
    }
}

struct Setup {
    window: FakeWindow,
    present: bool,
    menu: bool,
    menus: Vec<MenuPoint>,
}

impl Setup {
    fn new(menu: bool) -> Self {
        Self { window: FakeWindow::default(), present: true, menu, menus: Vec::new() }
    }

    fn invoke(&mut self, sender: u64, channel: &str, argument: Option<Value>) -> Value {
        let menu = self.menu;
        let menus = &mut self.menus;
        let window = if self.present { Some(&mut self.window) } else { None };
        handle_window_control(channel, sender, window, argument.as_ref(), |_, point| {
            if menu {
                menus.push(point);
            }
            menu
        })
        .unwrap()
    }
}

fn state(maximized: bool, full_screen: bool) -> Value {
    json!({ "maximized": maximized, "fullScreen": full_screen })
}

/// ts: the main window's document can minimize, maximize, restore and close it
#[test]
fn main_document_drives_window() {
    let mut s = Setup::new(true);
    assert_eq!(s.invoke(7, WINDOW_GET_STATE_CHANNEL, None), state(false, false));
    assert_eq!(s.invoke(7, WINDOW_TOGGLE_MAXIMIZE_CHANNEL, None), state(true, false));
    assert!(s.window.maximized);
    assert_eq!(s.invoke(7, WINDOW_TOGGLE_MAXIMIZE_CHANNEL, None), state(false, false));
    assert!(!s.window.maximized);
    assert_eq!(s.invoke(7, WINDOW_MINIMIZE_CHANNEL, None), Value::Bool(true));
    assert!(s.window.minimized);
    assert_eq!(s.invoke(7, WINDOW_CLOSE_CHANNEL, None), Value::Bool(true));
    assert_eq!(s.window.close_requests, 1, "close is a request the window's guarded close handler can refuse");
}

/// ts: other documents cannot drive the main window
#[test]
fn other_documents_cannot_drive() {
    let mut s = Setup::new(true);
    assert_eq!(s.invoke(99, WINDOW_GET_STATE_CHANNEL, None), Value::Null);
    assert_eq!(s.invoke(99, WINDOW_TOGGLE_MAXIMIZE_CHANNEL, None), Value::Null);
    assert_eq!(s.invoke(99, WINDOW_MINIMIZE_CHANNEL, None), Value::Bool(false));
    assert_eq!(s.invoke(99, WINDOW_CLOSE_CHANNEL, None), Value::Bool(false));
    assert_eq!(s.invoke(99, WINDOW_SHOW_MENU_CHANNEL, Some(json!({ "x": 10, "y": 10 }))), Value::Bool(false));
    assert_eq!((s.window.maximized, s.window.minimized, s.window.close_requests, s.menus.len()), (false, false, 0, 0));
}

/// ts: a destroyed or missing main window ignores requests
#[test]
fn destroyed_or_missing_window_ignores() {
    let mut destroyed = Setup::new(true);
    destroyed.window.destroyed = true;
    assert_eq!(destroyed.invoke(7, WINDOW_MINIMIZE_CHANNEL, None), Value::Bool(false));
    assert!(!destroyed.window.minimized);
    let mut missing = Setup::new(true);
    missing.present = false;
    assert_eq!(missing.invoke(7, WINDOW_CLOSE_CHANNEL, None), Value::Bool(false));
}

/// ts: maximize does nothing in full screen
#[test]
fn maximize_noop_in_full_screen() {
    let mut s = Setup::new(true);
    s.window.full_screen = true;
    assert_eq!(s.invoke(7, WINDOW_TOGGLE_MAXIMIZE_CHANNEL, None), Value::Null);
    assert!(!s.window.maximized);
}

/// ts: the main menu opens at a whole-pixel point inside the window
#[test]
fn menu_opens_at_whole_pixel_point() {
    let mut s = Setup::new(true);
    assert_eq!(s.invoke(7, WINDOW_SHOW_MENU_CHANNEL, Some(json!({ "x": 12.4, "y": 44.6 }))), Value::Bool(true));
    assert_eq!(s.menus, [MenuPoint { x: 12, y: 45 }]);
    let bad = [
        Value::Null,
        json!({ "x": -1, "y": 4 }),
        json!({ "x": f64::NAN, "y": 4 }),
        json!({ "x": "1", "y": 4 }),
        json!({ "x": 1 }),
        json!({ "x": 1, "y": 1e9 }),
    ];
    for value in bad {
        assert_eq!(s.invoke(7, WINDOW_SHOW_MENU_CHANNEL, Some(value.clone())), Value::Bool(false), "{value:?}");
    }
    assert_eq!(s.menus.len(), 1);
    assert_eq!(
        Setup::new(false).invoke(7, WINDOW_SHOW_MENU_CHANNEL, Some(json!({ "x": 1, "y": 1 }))),
        Value::Bool(false)
    );
}

/// ts: state changes reach the document once each, and stop when tracking stops
#[test]
fn state_changes_sent_once_each() {
    let mut window = FakeWindow::default();
    let mut tracker = WindowControlsTracker::new();
    let mut sent: Vec<WindowControlsState> = Vec::new();
    let mut emit = |tracker: &mut WindowControlsTracker, window: &FakeWindow, event: &str| {
        if let Some(state) = tracker.on_event(event, window) {
            sent.push(state);
        }
    };
    window.maximize();
    emit(&mut tracker, &window, "maximize");
    emit(&mut tracker, &window, "resize");
    window.full_screen = true;
    emit(&mut tracker, &window, "enter-full-screen");
    window.full_screen = false;
    emit(&mut tracker, &window, "leave-full-screen");
    window.unmaximize();
    emit(&mut tracker, &window, "unmaximize");
    tracker.stop();
    window.maximize();
    emit(&mut tracker, &window, "maximize");
    let s = |maximized, full_screen| WindowControlsState { maximized, full_screen };
    assert_eq!(sent, [s(true, false), s(true, true), s(true, false), s(false, false)]);
}
