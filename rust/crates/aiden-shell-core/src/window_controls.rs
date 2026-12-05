//! The window controls Aiden draws in its own top bar on Linux
//! (TS `main/handlers/window-controls.ts`). Only the main window's own document may move,
//! resize or close it.

use aiden_json::{Value, js_round, json};
use aiden_shared::window_chrome::WindowControlsState;

/// `app:window:getState`.
pub const WINDOW_GET_STATE_CHANNEL: &str = "app:window:getState";
/// `app:window:minimize`.
pub const WINDOW_MINIMIZE_CHANNEL: &str = "app:window:minimize";
/// `app:window:toggleMaximize`.
pub const WINDOW_TOGGLE_MAXIMIZE_CHANNEL: &str = "app:window:toggleMaximize";
/// `app:window:close`.
pub const WINDOW_CLOSE_CHANNEL: &str = "app:window:close";
/// `app:window:showMenu`.
pub const WINDOW_SHOW_MENU_CHANNEL: &str = "app:window:showMenu";
/// `app:window-state`.
pub const WINDOW_STATE_NOTIFICATION_CHANNEL: &str = "app:window-state";

/// TS `ControlledWindow`.
pub trait ControlledWindow {
    /// The document's id (TS `webContents.id`).
    fn document_id(&self) -> u64;
    /// Destroyed.
    fn is_destroyed(&self) -> bool;
    /// Maximized.
    fn is_maximized(&self) -> bool;
    /// Full screen.
    fn is_full_screen(&self) -> bool;
    /// Minimize.
    fn minimize(&mut self);
    /// Maximize.
    fn maximize(&mut self);
    /// Unmaximize.
    fn unmaximize(&mut self);
    /// Request a close (goes through the guarded close flow).
    fn close(&mut self);
}

/// TS `windowControlsState`.
pub fn window_controls_state(window: &dyn ControlledWindow) -> WindowControlsState {
    WindowControlsState { maximized: window.is_maximized(), full_screen: window.is_full_screen() }
}

fn state_value(state: WindowControlsState) -> Value {
    json!({ "maximized": state.maximized, "fullScreen": state.full_screen })
}

/// A whole-pixel point in the window content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuPoint {
    /// X in CSS pixels.
    pub x: i64,
    /// Y in CSS pixels.
    pub y: i64,
}

fn parse_menu_point(value: Option<&Value>) -> Option<MenuPoint> {
    let record = value?.as_object()?;
    let (Some(Value::Number(x)), Some(Value::Number(y))) = (record.get("x"), record.get("y")) else { return None };
    if !x.is_finite() || !y.is_finite() || *x < 0.0 || *y < 0.0 || *x > 100_000.0 || *y > 100_000.0 {
        return None;
    }
    Some(MenuPoint { x: js_round(*x) as i64, y: js_round(*y) as i64 })
}

/// Handle an `app:window:*` invoke from document `sender_id`. The reply is the IPC JSON value
/// (a state, `null`, or a boolean); an unknown channel replies `None`.
pub fn handle_window_control<W: ControlledWindow>(
    channel: &str,
    sender_id: u64,
    main_window: Option<&mut W>,
    argument: Option<&Value>,
    popup_menu: impl FnOnce(&mut W, MenuPoint) -> bool,
) -> Option<Value> {
    let owned = main_window.filter(|window| !window.is_destroyed() && window.document_id() == sender_id);
    Some(match channel {
        WINDOW_GET_STATE_CHANNEL => owned.map_or(Value::Null, |w| state_value(window_controls_state(w))),
        WINDOW_MINIMIZE_CHANNEL => Value::Bool(owned.map(|w| w.minimize()).is_some()),
        WINDOW_TOGGLE_MAXIMIZE_CHANNEL => match owned {
            Some(window) if !window.is_full_screen() => {
                if window.is_maximized() {
                    window.unmaximize();
                } else {
                    window.maximize();
                }
                state_value(window_controls_state(window))
            }
            _ => Value::Null,
        },
        WINDOW_CLOSE_CHANNEL => Value::Bool(owned.map(|w| w.close()).is_some()),
        WINDOW_SHOW_MENU_CHANNEL => match (owned, parse_menu_point(argument)) {
            (Some(window), Some(point)) => Value::Bool(popup_menu(window, point)),
            _ => Value::Bool(false),
        },
        _ => return None,
    })
}

/// TS `trackWindowControlsState`: sends the maximize and full-screen state whenever either
/// changes, once per change, until stopped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowControlsTracker {
    last: Option<WindowControlsState>,
    stopped: bool,
}

/// Events the tracker publishes on.
pub const WINDOW_CONTROLS_EVENTS: [&str; 6] =
    ["maximize", "unmaximize", "enter-full-screen", "leave-full-screen", "restore", "resize"];

impl WindowControlsTracker {
    /// A tracker that has sent nothing.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed a native event; returns the state to send, if it changed.
    pub fn on_event(&mut self, event: &str, window: &dyn ControlledWindow) -> Option<WindowControlsState> {
        if self.stopped || !WINDOW_CONTROLS_EVENTS.contains(&event) || window.is_destroyed() {
            return None;
        }
        let next = window_controls_state(window);
        if self.last == Some(next) {
            return None;
        }
        self.last = Some(next);
        Some(next)
    }

    /// Stop listening.
    pub fn stop(&mut self) {
        self.stopped = true;
    }
}
