//! Element chip helpers and inline text-edit session (`element-chip-store.ts`, `app-text-edits.ts`).

use std::sync::atomic::{AtomicU64, Ordering};

use aiden_design_core::app_frame::APP_DEFAULT_VIEWPORT;
use aiden_design_core::element_chips::{ChipFrameKind, DesignElementChip, TextEditChipResult, text_edit_chip_from};
use aiden_design_core::inspect_values::DesignInspectedElement;
use aiden_design_core::schema::{DesignColorScheme, DesignFrame, DesignFrameKind};
use aiden_design_core::text_edit::DesignTextChange;

pub use crate::canvas_core::element_chip_store::{
    AddChipOutcome, CHIP_STORE_FULL_MESSAGE, ChipRoom, DesignChipCrop, DesignElementChipTicket, ElementChipStore,
    PeekedDesignChips,
};

static NEXT_INSPECT_CHIP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Generate a unique chip id with `prefix`.
pub fn next_inspect_chip_id(prefix: &str) -> String {
    let n = NEXT_INSPECT_CHIP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{n}")
}

/// A pending edit the frame doesn't take within this long is dropped (`APP_TEXT_EDIT_ENTER_MS`).
pub const APP_TEXT_EDIT_ENTER_MS: f64 = 1000.0;
/// After leaving the frame, the session still takes its own `edit-end` this long (`APP_TEXT_EDIT_FINISH_MS`).
pub const APP_TEXT_EDIT_FINISH_MS: f64 = 1000.0;

/// Announcement when a text edit chip is added (`TEXT_EDIT_ADDED`).
pub const TEXT_EDIT_ADDED: &str = "Added a text change to your message";
/// Announcement/toast when a text edit is too long (`TEXT_EDIT_TOO_LONG`).
pub const TEXT_EDIT_TOO_LONG: &str = "That text change is too long to send. Tell Aiden in words instead.";

/// Resolved workspace source path & optional line (`ResolvedSource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSource {
    /// Workspace-relative POSIX path.
    pub path: String,
    /// Optional 1-based line number.
    pub line: Option<i64>,
}

impl ResolvedSource {
    /// Formatted as `path:line` or `path` (`sourceText`).
    pub fn text(&self) -> String {
        match self.line {
            Some(line) => format!("{}:{line}", self.path),
            None => self.path.clone(),
        }
    }
}

/// Optional source text formatting helper (`sourceText`).
pub fn source_text(source: Option<&ResolvedSource>) -> Option<String> {
    source.map(ResolvedSource::text)
}

/// Construct a [`DesignElementChip`] from a frame, inspected element, and resolved source (`chipOf`).
pub fn chip_of(
    id: String,
    frame: &DesignFrame,
    element: &DesignInspectedElement,
    source: Option<&ResolvedSource>,
) -> DesignElementChip {
    let live_like = matches!(frame.kind, DesignFrameKind::App | DesignFrameKind::Component);
    let dark = if live_like { frame.color_scheme == Some(DesignColorScheme::Dark) } else { frame.dark == Some(true) };
    DesignElementChip {
        id,
        frame_id: frame.id.clone(),
        frame_title: frame.title.clone(),
        frame_kind: if live_like { ChipFrameKind::App } else { ChipFrameKind::File },
        route: (frame.kind == DesignFrameKind::App).then(|| frame.route.clone().unwrap_or_else(|| "/".to_owned())),
        component_file: (frame.kind == DesignFrameKind::Component).then(|| frame.component_file.clone()).flatten(),
        export_name: (frame.kind == DesignFrameKind::Component).then(|| frame.export_name.clone()).flatten(),
        file: (!live_like).then(|| frame.path.clone()).flatten(),
        viewport: match frame.kind {
            DesignFrameKind::App => Some(frame.viewport.unwrap_or(APP_DEFAULT_VIEWPORT)),
            DesignFrameKind::Component => frame.viewport,
            _ => None,
        },
        design_width: (!live_like).then_some(frame.design_width).flatten(),
        look: if dark { DesignColorScheme::Dark } else { DesignColorScheme::Light },
        component: element.source.as_ref().and_then(|s| s.component.clone()),
        owners: element.source.as_ref().map_or_else(Vec::new, |s| s.owners.clone()),
        source: source_text(source),
        selector: element.selector.clone(),
        tag: element.tag.clone(),
        text: element.text.clone(),
    }
}

/// Phase of an active inline app text-edit session (`app-text-edits.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEditPhase {
    /// Waiting for the frame to become entered (not inert) so `edit-begin` can be posted.
    Pending,
    /// `edit-begin` was posted; waiting for `edit-start`.
    Begun,
    /// Page confirmed `edit-start`; user is typing inside the iframe.
    Editing,
    /// User left the frame; `edit-finish { cancel: false }` was posted, awaiting `edit-end`.
    Finishing,
}

/// Active inline text-edit session (`Session` in `app-text-edits.ts`).
#[derive(Debug, Clone, PartialEq)]
pub struct AppTextEditSession {
    /// Target frame id.
    pub frame_id: String,
    /// Page load key when Edit text was pressed.
    pub page_key: String,
    /// Request id echoed by `edit-start` and `edit-end`.
    pub request_id: String,
    /// Current phase.
    pub phase: TextEditPhase,
    /// Deadline in ms (`None` while `Editing`).
    pub deadline_ms: Option<f64>,
    /// Owning chat id.
    pub chat_id: String,
    /// Owning workspace id.
    pub workspace_id: String,
    /// Synchronous chip ticket captured when Edit text was pressed.
    pub ticket: DesignElementChipTicket,
    /// The inspected element captured when Edit text was pressed (never trusted from `edit-end`).
    pub element: DesignInspectedElement,
    /// Resolved source if already known at press time (`Some(None)` = unresolved, `None` = pending).
    pub resolved_source: Option<Option<ResolvedSource>>,
}

/// Build a [`DesignChip::TextEdit`] from an edit-end payload, using the session's element chip.
pub fn build_text_edit_chip(
    id: &str,
    element_chip: &DesignElementChip,
    plain: bool,
    changes: &[DesignTextChange],
    text: Option<&str>,
) -> TextEditChipResult {
    text_edit_chip_from(id, element_chip, plain, changes, text)
}
