//! The drag-and-keyboard behaviour every panel divider shares (TS `renderer/lib/use-resize-handle.ts`):
//! a 3 pt threshold so a click never resizes, arrows by 16 (Shift 40), Home and End to the bounds,
//! Enter to collapse a panel that can, right-to-left flipping, and the ARIA value. A press with a
//! modifier, another button or a second pointer is left alone, as are Alt, Control and Meta with
//! a key. A mouse press never focuses the divider.

use std::rc::Rc;

use rune::{Cursor, El, Key, KeyEvent, Mods, Orientation, Phase, Tx, el};

/// How far a press moves, along the resize axis, before it resizes.
pub const RESIZE_DRAG_THRESHOLD: f32 = 3.0;
/// An arrow's step, and Shift with an arrow's.
pub const STEP: f32 = 16.0;
pub const LARGE_STEP: f32 = 40.0;

/// Which way the divider runs: a vertical one sits between columns and changes a width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResizeOrientation {
    #[default]
    Vertical,
    Horizontal,
}

/// Where the sized panel sits beside the divider.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PanelSide {
    /// Before it (left in left-to-right text, right in right-to-left, or above).
    #[default]
    Start,
    End,
}

/// TS `ResizeHandleOptions` without the callbacks (see [`ResizeEvent`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResizeOptions {
    pub orientation: ResizeOrientation,
    pub panel: PanelSide,
    pub value: f32,
    pub min: f32,
    pub max: f32,
    pub disabled: bool,
    /// `onToggleCollapse` is set.
    pub collapsible: bool,
    /// The divider lays out right to left.
    pub rtl: bool,
}

impl ResizeOptions {
    pub fn new(value: f32, min: f32, max: f32) -> Self {
        Self {
            orientation: ResizeOrientation::Vertical,
            panel: PanelSide::Start,
            value,
            min,
            max,
            disabled: false,
            collapsible: false,
            rtl: false,
        }
    }

    fn clamp(&self, size: f32) -> f32 {
        size.max(self.min).min(self.max)
    }

    /// The pointer went down at `(x, y)`. `primary` is the primary button of the primary pointer.
    pub fn press(&self, x: f32, y: f32, primary: bool, mods: Mods) -> Option<ResizeDrag> {
        if self.disabled || !primary || mods.alt || mods.ctrl || mods.cmd || mods.logo || mods.shift {
            return None;
        }
        let horizontal = self.orientation == ResizeOrientation::Horizontal;
        // Moving toward the end (right in left-to-right text, or down) grows a start panel.
        let sign = (if self.panel == PanelSide::Start { 1.0 } else { -1.0 })
            * (if !horizontal && self.rtl { -1.0 } else { 1.0 });
        Some(ResizeDrag {
            horizontal,
            sign,
            origin: if horizontal { y } else { x },
            start_size: self.value,
            started: false,
            last_size: self.value,
        })
    }

    /// A key on the divider; `repeat` is the OS auto-repeat. `None` leaves the key alone.
    pub fn key(&self, ev: &KeyEvent, repeat: bool) -> Option<ResizeEvent> {
        if self.disabled || ev.mods.alt || ev.mods.ctrl || ev.mods.cmd || ev.mods.logo {
            return None;
        }
        if ev.key == Key::Enter {
            return (self.collapsible && !repeat).then_some(ResizeEvent::ToggleCollapse);
        }
        let amount = if ev.mods.shift { LARGE_STEP } else { STEP };
        let (back, forward) = match (self.orientation, self.rtl) {
            (ResizeOrientation::Horizontal, _) => (Key::Up, Key::Down),
            (ResizeOrientation::Vertical, true) => (Key::Right, Key::Left),
            (ResizeOrientation::Vertical, false) => (Key::Left, Key::Right),
        };
        let grow = if self.panel == PanelSide::Start { 1.0 } else { -1.0 };
        let next = if ev.key == forward {
            self.value + grow * amount
        } else if ev.key == back {
            self.value - grow * amount
        } else if ev.key == Key::Home {
            self.min
        } else if ev.key == Key::End {
            self.max
        } else {
            return None;
        };
        Some(ResizeEvent::Commit(self.clamp(next)))
    }
}

/// What the divider asks of its panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ResizeEvent {
    /// The size while a pointer drags (`onResize`).
    Resize(f32),
    /// The settled size (`onCommit`).
    Commit(f32),
    /// A press passed the threshold (`true`) or ended (`false`).
    Resizing(bool),
    /// Enter, for a panel that can collapse.
    ToggleCollapse,
}

/// One press on the divider.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResizeDrag {
    horizontal: bool,
    sign: f32,
    origin: f32,
    start_size: f32,
    started: bool,
    last_size: f32,
}

impl ResizeDrag {
    /// Whether the press passed the threshold.
    pub fn started(&self) -> bool {
        self.started
    }

    fn size_at(&self, opts: &ResizeOptions, x: f32, y: f32) -> f32 {
        let moved = (if self.horizontal { y } else { x }) - self.origin;
        opts.clamp(self.start_size + self.sign * moved)
    }

    /// The pointer moved to `(x, y)`.
    pub fn move_to(&mut self, opts: &ResizeOptions, x: f32, y: f32) -> Vec<ResizeEvent> {
        let mut out = Vec::new();
        if !self.started {
            if ((if self.horizontal { y } else { x }) - self.origin).abs() < RESIZE_DRAG_THRESHOLD {
                return out;
            }
            self.started = true;
            out.push(ResizeEvent::Resizing(true));
        }
        self.last_size = self.size_at(opts, x, y);
        out.push(ResizeEvent::Resize(self.last_size));
        out
    }

    /// The pointer came up at `(x, y)`, or was cancelled (which keeps the last size reached).
    pub fn finish(&mut self, opts: &ResizeOptions, x: f32, y: f32, cancelled: bool) -> Vec<ResizeEvent> {
        if !self.started {
            return Vec::new();
        }
        let size = if cancelled { self.last_size } else { self.size_at(opts, x, y) };
        vec![ResizeEvent::Commit(size), ResizeEvent::Resizing(false)]
    }

    /// The divider went away mid-drag: the drag ends without settling.
    pub fn abort(self) -> Vec<ResizeEvent> {
        if self.started { vec![ResizeEvent::Resizing(false)] } else { Vec::new() }
    }

    /// The cursor the window keeps while the drag runs.
    pub fn cursor(&self) -> Option<Cursor> {
        self.started.then_some(if self.horizontal { Cursor::ResizeRow } else { Cursor::ResizeColumn })
    }
}

/// Reaches the divider's drag in the app state.
pub type DragLens<S> = fn(&mut S) -> &mut Option<ResizeDrag>;
/// Receives the divider's events.
pub type ResizeHandler<S> = Rc<dyn Fn(&mut S, ResizeEvent, &mut Tx)>;

/// A `role="separator"` divider with `aria-valuenow` (rounded), bounds, orientation, keys and
/// drags. `child` draws it ([`aiden_ui::components::shell::divider_line`]); the caller sizes and
/// places the hit area. It takes focus from Tab only, and draws no ring.
pub fn resize_divider<S: 'static>(
    key: &str,
    label: &str,
    opts: ResizeOptions,
    drag: DragLens<S>,
    on_event: ResizeHandler<S>,
    child: El,
) -> El {
    let orientation = match opts.orientation {
        ResizeOrientation::Vertical => Orientation::Vertical,
        ResizeOrientation::Horizontal => Orientation::Horizontal,
    };
    let mut d = el()
        .key(key.to_owned())
        .role("separator")
        .label(label.to_owned())
        .orientation(orientation)
        .range_value(f64::from(opts.value.round()), f64::from(opts.min.round()), f64::from(opts.max.round()))
        .no_focus_ring()
        .child(child);
    if opts.disabled {
        return d.focusable(false);
    }
    let keys = on_event.clone();
    d = d
        .focusable(true)
        .keyboard_focus_only()
        // The press's default focus change is prevented: focus stays where it was.
        .preserve_focus_on_press(true)
        .cursor(if opts.orientation == ResizeOrientation::Horizontal {
            Cursor::ResizeRow
        } else {
            Cursor::ResizeColumn
        })
        .drag_threshold(0.0)
        .on_key(move |s: &mut S, ev, tx| match opts.key(ev, tx.key_repeat()) {
            Some(event) => {
                keys(s, event, tx);
                true
            }
            None => false,
        });
    d.on_drag(move |s: &mut S, g, tx| {
        let events = match g.phase {
            Phase::Down => {
                *drag(s) = opts.press(g.start_x, g.start_y, true, tx.mods());
                Vec::new()
            }
            Phase::Move => match drag(s).as_mut() {
                Some(d) => d.move_to(&opts, g.start_x + g.dx, g.start_y + g.dy),
                None => Vec::new(),
            },
            Phase::Up => match drag(s).take() {
                Some(mut d) => d.finish(&opts, g.start_x + g.dx, g.start_y + g.dy, g.cancelled()),
                None => Vec::new(),
            },
        };
        for event in events {
            on_event(s, event, tx);
        }
    })
}
