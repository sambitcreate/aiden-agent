//! Main window state v1: normalize, restore onto a display, and track native changes
//! (TS `main/services/main-window-state-core.ts`). File IO is the app's job.

use aiden_json::{Object, Value, js_round};

/// TS `WindowBounds` (integers after normalization).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowBounds {
    /// Left.
    pub x: i64,
    /// Top.
    pub y: i64,
    /// Width.
    pub width: i64,
    /// Height.
    pub height: i64,
}

impl WindowBounds {
    /// Bounds from parts.
    #[must_use]
    pub const fn new(x: i64, y: i64, width: i64, height: i64) -> Self {
        Self { x, y, width, height }
    }
}

/// TS `MainWindowState` (`version: 1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MainWindowState {
    /// Last normal (restore) bounds.
    pub bounds: Option<WindowBounds>,
    /// Maximized.
    pub maximized: bool,
    /// Full screen.
    pub full_screen: bool,
}

/// TS `DEFAULT_MAIN_WINDOW_SIZE`.
pub const DEFAULT_MAIN_WINDOW_SIZE: (i64, i64) = (1_280, 800);
/// TS `MIN_MAIN_WINDOW_SIZE`.
pub const MIN_MAIN_WINDOW_SIZE: (i64, i64) = (390, 456);

fn bounded_integer(value: Option<&Value>, limit: f64) -> Option<i64> {
    match value {
        Some(Value::Number(n)) if n.is_finite() && n.abs() <= limit => Some(js_round(*n) as i64),
        _ => None,
    }
}

/// TS `normalizeMainWindowState`.
#[must_use]
pub fn normalize_main_window_state(value: Option<&Value>) -> MainWindowState {
    let Some(record) = value.and_then(Value::as_object) else { return MainWindowState::default() };
    if !matches!(record.get("version"), Some(Value::Number(n)) if *n == 1.0) {
        return MainWindowState::default();
    }
    let candidate = record.get("bounds").and_then(Value::as_object);
    let field = |key: &str| candidate.and_then(|c| c.get(key));
    let x = bounded_integer(field("x"), 1_000_000.0);
    let y = bounded_integer(field("y"), 1_000_000.0);
    let width = bounded_integer(field("width"), 16_384.0);
    let height = bounded_integer(field("height"), 16_384.0);
    let bounds = match (x, y, width, height) {
        (Some(x), Some(y), Some(width), Some(height))
            if width >= MIN_MAIN_WINDOW_SIZE.0 && height >= MIN_MAIN_WINDOW_SIZE.1 =>
        {
            Some(WindowBounds { x, y, width, height })
        }
        _ => None,
    };
    MainWindowState {
        bounds,
        maximized: matches!(record.get("maximized"), Some(Value::Bool(true))),
        full_screen: matches!(record.get("fullScreen"), Some(Value::Bool(true))),
    }
}

impl MainWindowState {
    /// The persisted JSON document (TS key order).
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut root = Object::new();
        root.insert("version", Value::from(1));
        if let Some(b) = self.bounds {
            let mut bounds = Object::new();
            bounds.insert("x", Value::from(b.x as f64));
            bounds.insert("y", Value::from(b.y as f64));
            bounds.insert("width", Value::from(b.width as f64));
            bounds.insert("height", Value::from(b.height as f64));
            root.insert("bounds", Value::Object(bounds));
        }
        root.insert("maximized", Value::Bool(self.maximized));
        root.insert("fullScreen", Value::Bool(self.full_screen));
        Value::Object(root)
    }
}

fn intersection_area(left: &WindowBounds, right: &WindowBounds) -> i64 {
    let width = 0.max((left.x + left.width).min(right.x + right.width) - left.x.max(right.x));
    let height = 0.max((left.y + left.height).min(right.y + right.height) - left.y.max(right.y));
    width * height
}

fn clamp(value: i64, minimum: i64, maximum: i64) -> i64 {
    value.max(minimum).min(maximum)
}

fn half_round(value: i64) -> i64 {
    js_round(value as f64 / 2.0) as i64
}

/// TS `restoredMainWindowBounds`: restore onto the display with the greatest overlap; the first
/// work area (primary) is the fallback when a monitor was removed.
#[must_use]
pub fn restored_main_window_bounds(saved: Option<&WindowBounds>, work_areas: &[WindowBounds]) -> WindowBounds {
    let fallback = work_areas.first().copied().unwrap_or(WindowBounds::new(
        0,
        0,
        DEFAULT_MAIN_WINDOW_SIZE.0,
        DEFAULT_MAIN_WINDOW_SIZE.1,
    ));
    let work_area = match saved {
        Some(saved) => work_areas.iter().fold(fallback, |best, candidate| {
            if intersection_area(saved, candidate) > intersection_area(saved, &best) { *candidate } else { best }
        }),
        None => fallback,
    };
    let desired = saved.copied().unwrap_or(WindowBounds::new(
        work_area.x,
        work_area.y,
        DEFAULT_MAIN_WINDOW_SIZE.0,
        DEFAULT_MAIN_WINDOW_SIZE.1,
    ));
    let width = clamp(desired.width, MIN_MAIN_WINDOW_SIZE.0.min(work_area.width), work_area.width);
    let height = clamp(desired.height, MIN_MAIN_WINDOW_SIZE.1.min(work_area.height), work_area.height);
    let centered_x = work_area.x + half_round(work_area.width - width);
    let centered_y = work_area.y + half_round(work_area.height - height);
    WindowBounds {
        x: if saved.is_some() {
            clamp(desired.x, work_area.x, work_area.x + work_area.width - width)
        } else {
            centered_x
        },
        y: if saved.is_some() {
            clamp(desired.y, work_area.y, work_area.y + work_area.height - height)
        } else {
            centered_y
        },
        width,
        height,
    }
}

/// TS `MainWindowStateSource`: the native window getters.
pub trait MainWindowStateSource {
    /// Normal (restore) bounds.
    fn normal_bounds(&self) -> WindowBounds;
    /// Minimized.
    fn is_minimized(&self) -> bool;
    /// Maximized.
    fn is_maximized(&self) -> bool;
    /// Full screen.
    fn is_full_screen(&self) -> bool;
}

/// A native window event the tracker listens to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowStateEvent {
    /// `resize`.
    Resize,
    /// `move`.
    Move,
    /// `unmaximize`.
    Unmaximize,
    /// `restore`.
    Restore,
    /// `enter-full-screen`.
    EnterFullScreen,
    /// `leave-full-screen`.
    LeaveFullScreen,
    /// `maximize`.
    Maximize,
    /// `minimize` (not listened to).
    Minimize,
    /// `closed`: stop listening.
    Closed,
}

/// TS `trackMainWindowState`: start tracking before showing the window (minimized native
/// getters lose restore state).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MainWindowStateTracker {
    state: MainWindowState,
    listening: bool,
}

impl MainWindowStateTracker {
    /// Start tracking (captures once).
    #[must_use]
    pub fn new(window: &dyn MainWindowStateSource) -> Self {
        let mut tracker = Self { state: MainWindowState::default(), listening: true };
        tracker.state = tracker.compute(window, false);
        tracker
    }

    fn compute(&self, window: &dyn MainWindowStateSource, have_state: bool) -> MainWindowState {
        if have_state && window.is_minimized() {
            return self.state;
        }
        let maximized = window.is_maximized();
        let full_screen = window.is_full_screen();
        let keep = have_state && ((maximized && self.state.maximized) || (full_screen && self.state.full_screen));
        let bounds = if keep { self.state.bounds } else { Some(window.normal_bounds()) };
        MainWindowState { bounds, maximized, full_screen }
    }

    /// The snapshot (TS: the returned `capture` function).
    pub fn snapshot(&mut self, window: &dyn MainWindowStateSource) -> MainWindowState {
        self.state = self.compute(window, true);
        self.state
    }

    /// Feed a native event.
    pub fn handle(&mut self, event: WindowStateEvent, window: &dyn MainWindowStateSource) {
        if !self.listening {
            return;
        }
        match event {
            WindowStateEvent::Resize
            | WindowStateEvent::Move
            | WindowStateEvent::Unmaximize
            | WindowStateEvent::Restore
            | WindowStateEvent::EnterFullScreen
            | WindowStateEvent::LeaveFullScreen => {
                self.snapshot(window);
            }
            WindowStateEvent::Maximize => {
                // The completed maximize event exposes the true restore bounds; resize events during
                // the zoom animation report intermediate rectangles.
                let captured = self.snapshot(window);
                self.state = MainWindowState { bounds: Some(window.normal_bounds()), ..captured };
            }
            WindowStateEvent::Minimize => {}
            WindowStateEvent::Closed => self.listening = false,
        }
    }

    /// Whether the tracker still listens (false after `closed`).
    #[must_use]
    pub const fn is_listening(&self) -> bool {
        self.listening
    }
}
