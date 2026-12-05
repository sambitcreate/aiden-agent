//! port-of: main/services/main-window-state-core.test.ts

use aiden_json::json;
use aiden_shell_core::window_state::{
    DEFAULT_MAIN_WINDOW_SIZE, MainWindowState, MainWindowStateSource, MainWindowStateTracker, WindowBounds,
    WindowStateEvent, normalize_main_window_state, restored_main_window_bounds,
};

fn b(x: i64, y: i64, width: i64, height: i64) -> WindowBounds {
    WindowBounds::new(x, y, width, height)
}

/// ts: fresh windows use the larger default and center in the primary work area
#[test]
fn fresh_windows_center() {
    assert_eq!(
        restored_main_window_bounds(None, &[b(0, 25, 1_440, 875)]),
        b(80, 63, DEFAULT_MAIN_WINDOW_SIZE.0, DEFAULT_MAIN_WINDOW_SIZE.1)
    );
}

/// ts: saved normal bounds and presentation state survive normalization
#[test]
fn saved_state_survives_normalization() {
    let state = normalize_main_window_state(Some(&json!({
        "version": 1,
        "bounds": { "x": 100.4, "y": 80.6, "width": 1_200.2, "height": 760.8 },
        "maximized": true,
        "fullScreen": false,
    })));
    assert_eq!(state, MainWindowState { bounds: Some(b(100, 81, 1_200, 761)), maximized: true, full_screen: false });
    assert_eq!(
        aiden_json::to_string(&state.to_value()),
        r#"{"version":1,"bounds":{"x":100,"y":81,"width":1200,"height":761},"maximized":true,"fullScreen":false}"#
    );
}

/// ts: restoration clamps a removed-monitor window onto the primary display
#[test]
fn clamps_removed_monitor() {
    assert_eq!(
        restored_main_window_bounds(Some(&b(3_000, 200, 1_600, 1_000)), &[b(0, 25, 1_440, 875)]),
        b(0, 25, 1_440, 875)
    );
}

/// ts: restoration keeps a saved window on the display where it overlaps most
#[test]
fn keeps_overlapping_display() {
    assert_eq!(
        restored_main_window_bounds(
            Some(&b(1_700, 120, 1_100, 700)),
            &[b(0, 25, 1_440, 875), b(1_440, 0, 1_920, 1_080)]
        ),
        b(1_700, 120, 1_100, 700)
    );
}

struct NativeWindowState {
    bounds: WindowBounds,
    minimized: bool,
    maximized: bool,
    full_screen: bool,
}

impl NativeWindowState {
    fn new() -> Self {
        Self { bounds: b(-1_200, 80, 900, 650), minimized: false, maximized: false, full_screen: false }
    }
}

impl MainWindowStateSource for NativeWindowState {
    fn normal_bounds(&self) -> WindowBounds {
        self.bounds
    }
    fn is_minimized(&self) -> bool {
        self.minimized
    }
    fn is_maximized(&self) -> bool {
        self.maximized
    }
    fn is_full_screen(&self) -> bool {
        self.full_screen
    }
}

fn state(bounds: WindowBounds, maximized: bool, full_screen: bool) -> MainWindowState {
    MainWindowState { bounds: Some(bounds), maximized, full_screen }
}

/// ts: minimized maximized windows retain normal bounds even after native restore
#[test]
fn minimized_maximized_retain_normal_bounds() {
    let mut window = NativeWindowState::new();
    let mut tracker = MainWindowStateTracker::new(&window);
    let normal = window.bounds;
    // macOS emits intermediate normal rectangles during the maximize animation.
    window.bounds = b(-1_300, 50, 1_100, 750);
    tracker.handle(WindowStateEvent::Resize, &window);
    window.bounds = normal;
    window.maximized = true;
    tracker.handle(WindowStateEvent::Maximize, &window);
    window.minimized = true;
    window.maximized = false;
    window.bounds = b(-1_440, 25, 1_440, 875);
    tracker.handle(WindowStateEvent::Resize, &window);
    tracker.handle(WindowStateEvent::Minimize, &window);
    assert_eq!(tracker.snapshot(&window), state(normal, true, false));
    window.minimized = false;
    window.maximized = true;
    tracker.handle(WindowStateEvent::Restore, &window);
    assert_eq!(tracker.snapshot(&window).bounds, Some(normal));
    assert!(tracker.snapshot(&window).maximized);
    window.maximized = false;
    window.bounds = normal;
    tracker.handle(WindowStateEvent::Unmaximize, &window);
    window.bounds = b(140, 120, 950, 700);
    tracker.handle(WindowStateEvent::Move, &window);
    tracker.handle(WindowStateEvent::Resize, &window);
    assert_eq!(tracker.snapshot(&window), state(window.bounds, false, false));
}

/// ts: normal and fullscreen minimize snapshots are isolated to each window
#[test]
fn snapshots_isolated_per_window() {
    let mut first = NativeWindowState::new();
    let mut tracker = MainWindowStateTracker::new(&first);
    first.bounds = b(-900, 120, 800, 600);
    tracker.handle(WindowStateEvent::Move, &first);
    let normal = tracker.snapshot(&first);
    first.minimized = true;
    first.bounds = b(0, 0, 1_920, 1_080);
    assert_eq!(tracker.snapshot(&first), normal);
    first.minimized = false;
    first.bounds = normal.bounds.unwrap();
    first.full_screen = true;
    tracker.handle(WindowStateEvent::EnterFullScreen, &first);
    first.minimized = true;
    first.full_screen = false;
    assert_eq!(tracker.snapshot(&first), MainWindowState { full_screen: true, ..normal });
    first.minimized = false;
    tracker.handle(WindowStateEvent::LeaveFullScreen, &first);
    assert!(!tracker.snapshot(&first).full_screen);
    tracker.handle(WindowStateEvent::Closed, &first);
    assert!(!tracker.is_listening());
    let replacement = NativeWindowState::new();
    assert_eq!(
        MainWindowStateTracker::new(&replacement).snapshot(&replacement),
        state(replacement.bounds, false, false)
    );
}

/// ts: tracked negative monitor coordinates retain existing disconnected-display clamping
#[test]
fn negative_coordinates_clamp() {
    let mut window = NativeWindowState::new();
    let mut tracker = MainWindowStateTracker::new(&window);
    window.maximized = true;
    tracker.handle(WindowStateEvent::Maximize, &window);
    window.minimized = true;
    window.maximized = false;
    let round_tripped = aiden_json::parse(&aiden_json::to_string(&tracker.snapshot(&window).to_value())).unwrap();
    let state = normalize_main_window_state(Some(&round_tripped));
    assert_eq!(restored_main_window_bounds(state.bounds.as_ref(), &[b(0, 25, 1_440, 875)]), b(0, 80, 900, 650));
    assert!(state.maximized);
}

/// ts: fullscreen restore keeps normal bounds after the native minimized flag clears
#[test]
fn fullscreen_restore_keeps_normal_bounds() {
    let mut window = NativeWindowState::new();
    let mut tracker = MainWindowStateTracker::new(&window);
    let normal = window.bounds;
    window.full_screen = true;
    tracker.handle(WindowStateEvent::EnterFullScreen, &window);
    window.minimized = true;
    window.bounds = b(0, 0, 1_920, 1_080);
    tracker.handle(WindowStateEvent::Minimize, &window);
    window.minimized = false;
    tracker.handle(WindowStateEvent::Restore, &window);
    assert_eq!(tracker.snapshot(&window), state(normal, false, true));
    window.full_screen = false;
    window.bounds = normal;
    tracker.handle(WindowStateEvent::LeaveFullScreen, &window);
    window.bounds = b(140, 120, 950, 700);
    tracker.handle(WindowStateEvent::Resize, &window);
    assert_eq!(tracker.snapshot(&window), state(window.bounds, false, false));
}
