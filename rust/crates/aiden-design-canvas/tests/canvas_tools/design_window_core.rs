//! port-of: main/windows/design-window-core.test.ts

use aiden_design_canvas::canvas_tools::design_window_core::{
    DESIGN_WIDEN_TARGET, DesignWindow, Rectangle, WidenOptions, WidenResult, can_widen_for_design,
    widen_window_for_design, widened_bounds,
};

const DISPLAY: Rectangle = Rectangle { x: 0, y: 0, width: 1440, height: 900 };

struct FakeWindow {
    bounds: Rectangle,
    full_screen: bool,
    maximized: bool,
    calls: Vec<Rectangle>,
    animated: Vec<bool>,
}

impl FakeWindow {
    fn new(bounds: Rectangle) -> Self {
        Self { bounds, full_screen: false, maximized: false, calls: Vec::new(), animated: Vec::new() }
    }

    fn full_screen(bounds: Rectangle) -> Self {
        Self { full_screen: true, ..Self::new(bounds) }
    }

    fn maximized(bounds: Rectangle) -> Self {
        Self { maximized: true, ..Self::new(bounds) }
    }
}

impl DesignWindow for FakeWindow {
    fn is_destroyed(&self) -> bool {
        false
    }

    fn is_full_screen(&self) -> bool {
        self.full_screen
    }

    fn is_maximized(&self) -> bool {
        self.maximized
    }

    fn get_bounds(&self) -> Rectangle {
        self.bounds
    }

    fn set_bounds(&mut self, bounds: Rectangle, animate: bool) {
        self.calls.push(bounds);
        self.animated.push(animate);
        self.bounds = bounds;
    }
}

/// ts: a narrow window widens to 1280 and moves left only as far as the work area needs
#[test]
fn narrow_window_widens_to_1280_and_moves_left_as_needed() {
    let next = widened_bounds(Rectangle { x: 100, y: 40, width: 800, height: 700 }, DISPLAY, DESIGN_WIDEN_TARGET)
        .expect("widened bounds");
    assert_eq!(next.width, 1280);
    assert!(next.x <= 100 && next.x >= DISPLAY.x, "the left edge stays on the display");
    assert!(next.x + next.width <= DISPLAY.x + DISPLAY.width, "the right edge fits the work area");
    assert_eq!((next.y, next.height), (40, 700), "the height and top are unchanged");

    let near_right = widened_bounds(Rectangle { x: 600, y: 0, width: 800, height: 700 }, DISPLAY, DESIGN_WIDEN_TARGET)
        .expect("near right");
    assert_eq!(near_right.x, 160, "a window near the right edge slides left to fit");
}

/// ts: a display narrower than the 1280 px target gives nothing, so widening is never a half measure
#[test]
fn display_narrower_than_target_gives_nothing() {
    assert_eq!(
        widened_bounds(
            Rectangle { x: 100, y: 0, width: 800, height: 700 },
            Rectangle { x: 0, y: 0, width: 1024, height: 768 },
            DESIGN_WIDEN_TARGET,
        ),
        None
    );
    assert_eq!(
        widened_bounds(
            Rectangle { x: 0, y: 0, width: 700, height: 600 },
            Rectangle { x: 0, y: 0, width: 1279, height: 600 },
            DESIGN_WIDEN_TARGET,
        ),
        None
    );
    assert_eq!(
        widened_bounds(
            Rectangle { x: -900, y: 0, width: 800, height: 600 },
            Rectangle { x: -1440, y: 0, width: 1440, height: 900 },
            DESIGN_WIDEN_TARGET,
        ),
        Some(Rectangle { x: -1280, y: 0, width: 1280, height: 600 })
    );
}

/// ts: widening resizes the window on its display and reports whether it now fits
#[test]
fn widening_resizes_window_and_reports_fit() {
    let mut narrow = FakeWindow::new(Rectangle { x: 100, y: 0, width: 800, height: 700 });
    assert_eq!(
        widen_window_for_design(Some(&mut narrow), |_| DISPLAY, WidenOptions::default()),
        WidenResult { widened: true }
    );
    assert_eq!(narrow.bounds.width, 1280);

    let mut cramped = FakeWindow::new(Rectangle { x: 0, y: 0, width: 700, height: 600 });
    assert_eq!(
        widen_window_for_design(
            Some(&mut cramped),
            |_| Rectangle { x: 0, y: 0, width: 800, height: 600 },
            WidenOptions::default(),
        ),
        WidenResult { widened: false }
    );
    assert_eq!(cramped.calls.len(), 0, "a window that cannot fit is left alone");

    let mut full_screen = FakeWindow::full_screen(Rectangle { x: 0, y: 0, width: 800, height: 600 });
    assert_eq!(
        widen_window_for_design(Some(&mut full_screen), |_| DISPLAY, WidenOptions::default()),
        WidenResult { widened: false }
    );
    assert_eq!(full_screen.calls.len(), 0, "a full-screen window keeps its size");

    assert_eq!(widen_window_for_design(None, |_| DISPLAY, WidenOptions::default()), WidenResult { widened: false });
}

/// ts: a maximized window keeps its size and reports that it was not widened
#[test]
fn maximized_window_keeps_size_and_not_widened() {
    let mut maximized = FakeWindow::maximized(Rectangle { x: 0, y: 0, width: 800, height: 600 });
    assert_eq!(
        widen_window_for_design(Some(&mut maximized), |_| DISPLAY, WidenOptions::default()),
        WidenResult { widened: false }
    );
    assert_eq!(maximized.calls.len(), 0);
}

/// ts: widening animates unless the person asked the system to reduce motion
#[test]
fn widening_animates_unless_reduce_motion() {
    let mut animated = FakeWindow::new(Rectangle { x: 100, y: 0, width: 800, height: 700 });
    widen_window_for_design(Some(&mut animated), |_| DISPLAY, WidenOptions::default());
    assert_eq!(animated.animated, vec![true]);

    let mut still = FakeWindow::new(Rectangle { x: 100, y: 0, width: 800, height: 700 });
    assert_eq!(
        widen_window_for_design(Some(&mut still), |_| DISPLAY, WidenOptions { reduce_motion: true }),
        WidenResult { widened: true }
    );
    assert_eq!(still.animated, vec![false]);
    assert_eq!(still.bounds.width, 1280, "the window still widens, just without the animation");
}

/// ts: widening can only work for a resizable window narrower than 1280 on a display at least that wide
#[test]
fn can_widen_checks_resizable_narrow_and_display_width() {
    let narrow = Rectangle { x: 0, y: 0, width: 800, height: 600 };
    assert!(can_widen_for_design(Some(&FakeWindow::new(narrow)), |_| DISPLAY, DESIGN_WIDEN_TARGET));
    assert!(!can_widen_for_design(Some(&FakeWindow::full_screen(narrow)), |_| DISPLAY, DESIGN_WIDEN_TARGET));
    assert!(!can_widen_for_design(Some(&FakeWindow::maximized(narrow)), |_| DISPLAY, DESIGN_WIDEN_TARGET));
    assert!(
        !can_widen_for_design(
            Some(&FakeWindow::new(narrow)),
            |_| Rectangle { x: 0, y: 0, width: 1200, height: 800 },
            DESIGN_WIDEN_TARGET,
        ),
        "a display narrower than 1280 cannot give design mode the room it asks for"
    );
    assert!(!can_widen_for_design(
        Some(&FakeWindow::new(Rectangle { width: 1280, ..narrow })),
        |_| DISPLAY,
        DESIGN_WIDEN_TARGET,
    ));
    assert!(!can_widen_for_design(None, |_| DISPLAY, DESIGN_WIDEN_TARGET));
    let probe = FakeWindow::new(narrow);
    let _ = can_widen_for_design(Some(&probe), |_| DISPLAY, DESIGN_WIDEN_TARGET);
    assert_eq!(probe.calls.len(), 0);
}
