//! Design canvas keymap layered on top of the shared canvas keymap
//! (`renderer/design/canvas-keymap-core.ts`).

use crate::canvas_core::canvas_keymap::{CanvasCommand, CanvasKeyContext, CanvasKeyEvent, resolve_canvas_key};

/// Drawing tools available on the design canvas (`DesignDrawTool`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DesignDrawTool {
    /// Text block (`T`).
    Text,
    /// Artboard frame (`F`).
    Frame,
    /// Rectangle shape (`R`).
    Rect,
    /// Oval shape (`O`).
    Oval,
    /// Arrow connector (`Shift+L`).
    Arrow,
    /// Line connector (`L`).
    Line,
    /// Freehand pencil (`P`).
    Pencil,
    /// Bezier pen (`Shift+P`).
    Pen,
}

impl DesignDrawTool {
    /// Wire/identifier string for this drawing tool.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Frame => "frame",
            Self::Rect => "rect",
            Self::Oval => "oval",
            Self::Arrow => "arrow",
            Self::Line => "line",
            Self::Pencil => "pencil",
            Self::Pen => "pen",
        }
    }

    /// Shortcut string as advertised in `aria-keyshortcuts`.
    pub const fn shortcut(self) -> &'static str {
        match self {
            Self::Text => "T",
            Self::Frame => "F",
            Self::Rect => "R",
            Self::Oval => "O",
            Self::Arrow => "Shift+L",
            Self::Line => "L",
            Self::Pencil => "P",
            Self::Pen => "Shift+P",
        }
    }
}

/// Advertised drawing tool shortcuts (`DESIGN_DRAW_SHORTCUTS`).
pub const DESIGN_DRAW_SHORTCUTS: [(DesignDrawTool, &str); 8] = [
    (DesignDrawTool::Text, "T"),
    (DesignDrawTool::Frame, "F"),
    (DesignDrawTool::Rect, "R"),
    (DesignDrawTool::Oval, "O"),
    (DesignDrawTool::Arrow, "Shift+L"),
    (DesignDrawTool::Line, "L"),
    (DesignDrawTool::Pencil, "P"),
    (DesignDrawTool::Pen, "Shift+P"),
];

/// Keyboard platform classification for design canvas commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DesignKeyPlatform {
    /// macOS (Command = Meta).
    Darwin,
    /// Linux / Windows (Command = Control).
    Other,
}

/// Context for resolving a design canvas key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesignKeyContext {
    /// True when focus is inside an editable field.
    pub editable: bool,
    /// Active keyboard platform.
    pub platform: DesignKeyPlatform,
}

/// Commands resolved on the design canvas (`DesignCanvasCommand`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DesignCanvasCommand {
    /// Shared canvas command.
    Canvas(CanvasCommand),
    /// Undo (`Cmd+Z` / `Ctrl+Z`).
    Undo,
    /// Redo (`Cmd+Shift+Z` / `Ctrl+Shift+Z`).
    Redo,
    /// Duplicate selection (`Cmd+D` / `Ctrl+D`).
    Duplicate,
    /// Delete selection (`Backspace` / `Delete`).
    Delete,
    /// Fit selected frames (`Shift+2`).
    FitSelection,
    /// Escape current mode or selection (`Escape`).
    Escape,
    /// Enter focused frame (`Enter` / `NumpadEnter`).
    Enter,
    /// Rename selected frame (`F2`).
    Rename,
    /// Add note (`N`).
    AddNote,
    /// Toggle comment tool (`C`).
    Comment,
    /// Toggle inspect tool (`X`).
    Inspect,
    /// Toggle side panel (`I`).
    Panel,
    /// Tidy up layout (`Shift+T`).
    Tidy,
    /// Copy selection or view as image (`Shift+Cmd+C` / `Option+Shift+Cmd+C` or `Ctrl+Shift+C` / `Ctrl+Alt+Shift+C`).
    CopyImage,
    /// Switch to a drawing tool.
    Draw(DesignDrawTool),
}

fn draw_tool_for(code: &str, shift_key: bool) -> Option<DesignDrawTool> {
    match (code, shift_key) {
        ("KeyT", false) => Some(DesignDrawTool::Text),
        ("KeyF", false) => Some(DesignDrawTool::Frame),
        ("KeyR", false) => Some(DesignDrawTool::Rect),
        ("KeyO", false) => Some(DesignDrawTool::Oval),
        ("KeyL", false) => Some(DesignDrawTool::Line),
        ("KeyL", true) => Some(DesignDrawTool::Arrow),
        ("KeyP", false) => Some(DesignDrawTool::Pencil),
        ("KeyP", true) => Some(DesignDrawTool::Pen),
        _ => None,
    }
}

/// Resolves a keydown event on a focused design canvas (`resolveDesignCanvasKey`).
pub fn resolve_design_canvas_key(event: &CanvasKeyEvent, context: DesignKeyContext) -> Option<DesignCanvasCommand> {
    if context.editable || event.is_composing {
        return None;
    }
    let (command, stray) = match context.platform {
        DesignKeyPlatform::Darwin => (event.meta_key, event.ctrl_key),
        DesignKeyPlatform::Other => (event.ctrl_key, event.meta_key),
    };
    if command {
        if !stray && event.shift_key && event.code == "KeyC" {
            return if event.repeat { None } else { Some(DesignCanvasCommand::CopyImage) };
        }
        if stray || event.alt_key {
            return None;
        }
        if event.code == "KeyZ" {
            return Some(if event.shift_key { DesignCanvasCommand::Redo } else { DesignCanvasCommand::Undo });
        }
        if event.code == "KeyD" && !event.shift_key && !event.repeat {
            return Some(DesignCanvasCommand::Duplicate);
        }
        return None;
    }
    if !stray && !event.alt_key && !event.repeat {
        if !event.shift_key && (event.code == "Backspace" || event.code == "Delete") {
            return Some(DesignCanvasCommand::Delete);
        }
        if !event.shift_key && event.code == "Escape" {
            return Some(DesignCanvasCommand::Escape);
        }
        if !event.shift_key && (event.code == "Enter" || event.code == "NumpadEnter") {
            return Some(DesignCanvasCommand::Enter);
        }
        if event.shift_key && event.code == "Digit2" {
            return Some(DesignCanvasCommand::FitSelection);
        }
        if !event.shift_key && event.code == "F2" {
            return Some(DesignCanvasCommand::Rename);
        }
        if !event.shift_key && event.code == "KeyN" {
            return Some(DesignCanvasCommand::AddNote);
        }
        if !event.shift_key && event.code == "KeyC" {
            return Some(DesignCanvasCommand::Comment);
        }
        if !event.shift_key && event.code == "KeyX" {
            return Some(DesignCanvasCommand::Inspect);
        }
        if !event.shift_key && event.code == "KeyI" {
            return Some(DesignCanvasCommand::Panel);
        }
        if event.shift_key && event.code == "KeyT" {
            return Some(DesignCanvasCommand::Tidy);
        }
        if let Some(tool) = draw_tool_for(&event.code, event.shift_key) {
            return Some(DesignCanvasCommand::Draw(tool));
        }
    }
    resolve_canvas_key(event, CanvasKeyContext { editable: false }).map(DesignCanvasCommand::Canvas)
}
