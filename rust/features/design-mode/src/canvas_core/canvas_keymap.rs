//! Shared canvas keymap (`renderer/canvas/canvas-keymap-core.ts`).
//!
//! Canvas keys are unmodified and handled on the focused canvas region only, never window-wide,
//! so they reserve no app or global shortcut. Any Command, Control, or Alt chord is rejected on
//! every platform, keeping the app's accelerators and reserved bindings untouched.

/// Pointer tool active on the canvas (`CanvasTool`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CanvasTool {
    /// Selection pointer (`V`).
    Select,
    /// Panning hand (`H`).
    Hand,
}

impl CanvasTool {
    /// Wire/identifier name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Select => "select",
            Self::Hand => "hand",
        }
    }

    /// Shortcut advertised via `aria-keyshortcuts`.
    pub const fn shortcut(self) -> &'static str {
        match self {
            Self::Select => "V",
            Self::Hand => "H",
        }
    }
}

/// Shared canvas commands (`CanvasCommand`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CanvasCommand {
    /// Switch active pointer tool.
    Tool(CanvasTool),
    /// Zoom in (`=` / `+`).
    ZoomIn,
    /// Zoom out (`-`).
    ZoomOut,
    /// Reset zoom to 100% (`Shift+0`).
    ZoomReset,
    /// Fit all visible frames to view (`Shift+1`).
    FitView,
    /// Toggle overview minimap (`M`).
    ToggleMinimap,
}

/// Platform-neutral keyboard event shape (`CanvasKeyEvent`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CanvasKeyEvent {
    /// Logical key value (`event.key`).
    pub key: String,
    /// Physical key code (`event.code`).
    pub code: String,
    /// Meta (Command on macOS).
    pub meta_key: bool,
    /// Control key.
    pub ctrl_key: bool,
    /// Alt / Option key.
    pub alt_key: bool,
    /// Shift key.
    pub shift_key: bool,
    /// True for auto-repeat keydown events.
    pub repeat: bool,
    /// True while an IME composition session is active.
    pub is_composing: bool,
}

/// Context for resolving a shared canvas key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CanvasKeyContext {
    /// True when focus is inside an editable field.
    pub editable: bool,
}

/// Advertised tool shortcuts (`CANVAS_TOOL_SHORTCUTS`).
pub const CANVAS_TOOL_SHORTCUTS: [(CanvasTool, &str); 2] = [(CanvasTool::Select, "V"), (CanvasTool::Hand, "H")];

/// Advertised non-tool command shortcuts (`CANVAS_COMMAND_SHORTCUTS`).
pub const CANVAS_COMMAND_SHORTCUTS: [(&str, &str); 5] =
    [("zoomIn", "="), ("zoomOut", "-"), ("zoomReset", "Shift+0"), ("fitView", "Shift+1"), ("toggleMinimap", "M")];

/// Resolves a keydown event on a focused canvas region (`resolveCanvasKey`).
pub fn resolve_canvas_key(event: &CanvasKeyEvent, context: CanvasKeyContext) -> Option<CanvasCommand> {
    if context.editable || event.is_composing || event.meta_key || event.ctrl_key || event.alt_key {
        return None;
    }
    if event.code == "Equal" || event.key == "+" {
        return Some(CanvasCommand::ZoomIn);
    }
    if event.code == "Minus" && !event.shift_key {
        return Some(CanvasCommand::ZoomOut);
    }
    if event.repeat {
        return None;
    }
    if event.shift_key {
        return match event.code.as_str() {
            "Digit1" => Some(CanvasCommand::FitView),
            "Digit0" => Some(CanvasCommand::ZoomReset),
            _ => None,
        };
    }
    match event.code.as_str() {
        "KeyV" => Some(CanvasCommand::Tool(CanvasTool::Select)),
        "KeyH" => Some(CanvasCommand::Tool(CanvasTool::Hand)),
        "KeyM" => Some(CanvasCommand::ToggleMinimap),
        _ => None,
    }
}
