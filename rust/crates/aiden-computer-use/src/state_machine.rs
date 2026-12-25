//! Explicit state for the active Computer Use window and for a repeated key press
//! (`main/services/computer-use/state-machine.ts`). Pure: no driver, clock or lock.
//!
//! TypeScript's three target kinds are `Option<TargetSnapshot>` here: `none` is `None`, `bound` is a
//! snapshot without a [`CapturedView`], and `captured` is one with it. Element numbers and
//! pixel coordinates exist only inside the view, so nothing can act on them after it is dropped.

use std::collections::BTreeMap;

use aiden_json::{Object, Value};
use thiserror::Error;

/// A rectangle in screen points or screenshot pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width, always positive.
    pub width: f64,
    /// Height, always positive.
    pub height: f64,
}

impl Bounds {
    /// The width and height alone.
    #[must_use]
    pub fn size(self) -> WindowSize {
        WindowSize { width: self.width, height: self.height }
    }

    /// The `{x, y, width, height}` wire object.
    #[must_use]
    pub fn to_json(self) -> Value {
        let mut obj = Object::new();
        obj.insert("x", Value::from(self.x));
        obj.insert("y", Value::from(self.y));
        obj.insert("width", Value::from(self.width));
        obj.insert("height", Value::from(self.height));
        Value::Object(obj)
    }
}

/// A window's size in screen points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowSize {
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

impl WindowSize {
    /// cua-driver 0.84.1 `snapshot_store.rs` tolerance: sub-pixel rounding under 0.5 pt is the same
    /// size (`sameWindowSize`).
    #[must_use]
    pub fn same_as(self, other: Self) -> bool {
        (self.width - other.width).abs() < 0.5 && (self.height - other.height).abs() < 0.5
    }
}

/// One window the driver listed.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowRecord {
    /// Process id.
    pub pid: u64,
    /// Window id.
    pub window_id: u64,
    /// App name, or empty.
    pub app_name: String,
    /// Window title, or empty.
    pub title: String,
    /// Screen rectangle in points.
    pub bounds: Option<Bounds>,
    /// Stacking order, higher in front.
    pub z_index: f64,
    /// Whether the window is on screen.
    pub is_on_screen: bool,
}

impl WindowRecord {
    /// Whether both name the same `(pid, window_id)` (`sameWindowIdentity`).
    #[must_use]
    pub fn same_identity(&self, other: &Self) -> bool {
        self.pid == other.pid && self.window_id == other.window_id
    }
}

/// Captured accessibility element record (`ElementRecord`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ElementRecord {
    /// Zero-based index.
    pub index: u64,
    /// Snapshot-bound token (`sXXXXXXXX:N`).
    pub token: Option<String>,
    /// Role.
    pub role: Option<String>,
    /// Label.
    pub label: Option<String>,
    /// Value.
    pub value: Option<String>,
    /// Checked state for checkbox/radio controls (`None` = unknown).
    pub checked: Option<bool>,
    /// Selected state.
    pub selected: Option<bool>,
    /// Enabled state.
    pub enabled: Option<bool>,
    /// Advertised AX actions.
    pub actions: Option<Vec<String>>,
    /// Screen-point rectangle.
    pub frame: Option<Bounds>,
    /// The same rectangle in pixels of this capture's screenshot.
    pub screenshot_frame: Option<Bounds>,
    /// Index of the parent row.
    pub parent_index: Option<u64>,
    /// Depth in the tree.
    pub depth: Option<u64>,
}

/// The system the driver runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetPlatform {
    /// macOS.
    Darwin,
    /// Linux (a Bot computer).
    Linux,
}

/// What a capture reads (`ComputerUseMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureMode {
    /// A screenshot and the numbered elements.
    Som,
    /// A screenshot only.
    Vision,
    /// The accessibility data only.
    Ax,
}

impl CaptureMode {
    /// Reads the wire value; anything unknown is the default `som`.
    #[must_use]
    pub fn parse(value: &str) -> Self {
        match value {
            "vision" => Self::Vision,
            "ax" => Self::Ax,
            _ => Self::Som,
        }
    }

    /// The wire value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Som => "som",
            Self::Vision => "vision",
            Self::Ax => "ax",
        }
    }
}

/// How a `capture_after` reads this window: like the model's latest screenshot of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapturePreferences {
    /// `som` or `vision`, never `ax`.
    pub preferred_after_mode: CaptureMode,
    /// The latest screenshot's `max_image_dimension`.
    pub max_image_dimension: Option<i64>,
}

impl Default for CapturePreferences {
    fn default() -> Self {
        Self { preferred_after_mode: CaptureMode::Som, max_image_dimension: None }
    }
}

/// The screenshot pixel coordinates refer to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenshotFrame {
    /// Pixel width.
    pub width: u32,
    /// Pixel height.
    pub height: u32,
    /// The window's size in points when it was taken.
    pub window_size: Option<WindowSize>,
}

/// What the latest full capture showed; dropped by every action.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CapturedView {
    /// Elements by index.
    pub elements: BTreeMap<u64, ElementRecord>,
    /// The screenshot, when one is current.
    pub screenshot: Option<ScreenshotFrame>,
}

/// The active window: `bound` without a view, `captured` with one.
#[derive(Debug, Clone, PartialEq)]
pub struct TargetSnapshot {
    /// The exact window.
    pub window: WindowRecord,
    /// How to capture it after an action.
    pub prefs: CapturePreferences,
    /// The latest full capture, while it is current.
    pub view: Option<CapturedView>,
}

/// One full read of a window, for [`TargetSnapshot::captured`].
#[derive(Debug, Clone)]
pub struct CaptureInput {
    /// The window read.
    pub window: WindowRecord,
    /// The mode after any text-only degradation.
    pub effective_mode: CaptureMode,
    /// Its elements.
    pub elements: Vec<ElementRecord>,
    /// Pixel size of the image this capture returned.
    pub screenshot: Option<(u32, u32)>,
    /// The `max_image_dimension` passed to this capture.
    pub max_image_dimension: Option<i64>,
    /// Where the driver runs.
    pub platform: TargetPlatform,
}

impl TargetSnapshot {
    /// Binds `window` without elements or a screenshot, for `focus_app`, a `changes_only` read, or a
    /// capture still running (`bindWindow`, `applyChangesOnly`). The preferences survive only for
    /// the exact same window.
    #[must_use]
    pub fn bound(previous: Option<&Self>, window: WindowRecord) -> Self {
        let prefs = previous.filter(|p| p.window.same_identity(&window)).map(|p| p.prefs).unwrap_or_default();
        Self { window, prefs, view: None }
    }

    /// The state after a full `get_window_state` read (`applyCapture`).
    ///
    /// An `ax` read of the same window keeps its preferences. It keeps the earlier screenshot only
    /// on macOS and only while the window kept its size, as the driver's own store does; Linux
    /// retires it.
    #[must_use]
    pub fn captured(previous: Option<&Self>, input: CaptureInput) -> Self {
        let same_window = previous.filter(|p| p.window.same_identity(&input.window));
        let prefs = match input.effective_mode {
            mode @ (CaptureMode::Som | CaptureMode::Vision) => {
                CapturePreferences { preferred_after_mode: mode, max_image_dimension: input.max_image_dimension }
            }
            CaptureMode::Ax => {
                let kept = same_window.map(|p| p.prefs).unwrap_or_default();
                CapturePreferences {
                    max_image_dimension: input.max_image_dimension.or(kept.max_image_dimension),
                    ..kept
                }
            }
        };
        let window_size = input.window.bounds.map(Bounds::size);
        let screenshot = match input.screenshot {
            Some((width, height)) => Some(ScreenshotFrame { width, height, window_size }),
            None if input.effective_mode == CaptureMode::Ax && input.platform == TargetPlatform::Darwin => same_window
                .and_then(|p| Some((p.view.as_ref()?.screenshot?, p.window.bounds.map(Bounds::size))))
                .filter(|(frame, window_then)| {
                    matches!((frame.window_size.or(*window_then), window_size), (Some(then), Some(now)) if then.same_as(now))
                })
                .map(|(frame, _)| frame),
            None => None,
        };
        let elements = input.elements.into_iter().map(|element| (element.index, element)).collect();
        Self { window: input.window, prefs, view: Some(CapturedView { elements, screenshot }) }
    }

    /// Drops element numbers and pixels after an action or a refusal that may have changed the
    /// window, keeping the exact window and its preferences (`invalidateSnapshot`).
    pub fn invalidate(&mut self) {
        self.view = None;
    }

    /// The element numbered `index` in the current capture.
    #[must_use]
    pub fn element(&self, index: u64) -> Option<&ElementRecord> {
        self.view.as_ref()?.elements.get(&index)
    }

    /// The current screenshot.
    #[must_use]
    pub fn screenshot(&self) -> Option<ScreenshotFrame> {
        self.view.as_ref()?.screenshot
    }
}

/// A key press must be repeated at least once (TypeScript throws a `RangeError`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("Key repeat total must be a positive integer, got {0}.")]
pub struct InvalidKeyRepeat(pub u32);

/// The driver effects that stop a repeat early: later presses must not hide a degraded one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyRepeatStop {
    /// The press seemed to do nothing.
    SuspectedNoop,
    /// Only some of the press was delivered.
    Partial,
}

impl KeyRepeatStop {
    fn from_effect(effect: &str) -> Option<Self> {
        match effect {
            "suspected_noop" => Some(Self::SuspectedNoop),
            "partial" => Some(Self::Partial),
            _ => None,
        }
    }

    /// The driver's word for it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SuspectedNoop => "suspected_noop",
            Self::Partial => "partial",
        }
    }
}

/// A repeat with presses left to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyRepeatRun {
    completed: u32,
    total: u32,
}

/// What a successful press leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyRepeatProgress {
    /// More presses remain.
    Running(KeyRepeatRun),
    /// No press is left, or the driver's answer stopped the rest.
    Completed {
        /// Presses sent.
        completed: u32,
        /// Presses asked for.
        total: u32,
        /// Why presses are missing, when some are.
        stopped_early: Option<KeyRepeatStop>,
    },
}

/// What a failed press leaves behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyRepeatFailure {
    /// Nothing was sent before this press failed.
    BeforeInput,
    /// Earlier presses already ran.
    Partial {
        /// Presses that ran.
        completed: u32,
        /// Presses asked for.
        total: u32,
    },
}

impl KeyRepeatRun {
    /// Starts a repeat of `total` presses (`startKeyRepeat(readyKeyRepeat(total))`).
    pub fn start(total: u32) -> Result<Self, InvalidKeyRepeat> {
        if total == 0 { Err(InvalidKeyRepeat(total)) } else { Ok(Self { completed: 0, total }) }
    }

    /// Records one press the driver answered with `effect` (`recordKeyPressSuccess`).
    #[must_use]
    pub fn succeeded(self, effect: &str) -> KeyRepeatProgress {
        let Self { total, .. } = self;
        let completed = self.completed + 1;
        let done = |stopped_early| KeyRepeatProgress::Completed { completed, total, stopped_early };
        if completed >= total {
            return done(None);
        }
        match KeyRepeatStop::from_effect(effect) {
            Some(stop) => done(Some(stop)),
            None => KeyRepeatProgress::Running(Self { completed, total }),
        }
    }

    /// Records one press that failed (`recordKeyPressFailure`).
    #[must_use]
    pub fn failed(self) -> KeyRepeatFailure {
        match self.completed {
            0 => KeyRepeatFailure::BeforeInput,
            completed => KeyRepeatFailure::Partial { completed, total: self.total },
        }
    }

    /// Whether the driver may skip its wait after the next press: another press or a capture
    /// follows at once (`shouldSkipPostActionWait`).
    #[must_use]
    pub fn skips_post_action_wait(self, capture_after: bool) -> bool {
        capture_after || self.completed + 1 < self.total
    }
}
