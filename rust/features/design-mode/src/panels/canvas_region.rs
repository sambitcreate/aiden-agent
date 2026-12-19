//! `DesignCanvasRegion` and `DesignCanvasEmpty` (`renderer/design/design-canvas-region.tsx`,
//! `renderer/design/design-canvas-empty.tsx`).
//!
//! Renders a neutral loading skeleton (with zero words) while the lazy canvas chunk loads,
//! then mounts the labelled `Design canvas` region and tracks chat-scoped workspace moves
//! returned by `designCanvas:save`.

use aiden_design_core::schema::{DesignCanvas, DesignFrame, DesignFrameKind, empty_design_canvas};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::empty_state;
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, el, row};

/// Empty-canvas copy (`DESIGN_CANVAS_EMPTY_COPY`).
pub const DESIGN_CANVAS_EMPTY_COPY: &str = "Ask Aiden to design something, or add a note.";

pub use crate::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY;
/// Key of the neutral loading skeleton (`role="status"`, `label="Loading canvas"`).
pub const CANVAS_LOADING_KEY: &str = "design-canvas-loading";
/// Key of the loaded canvas landmark (`role="region"`, `label="Design canvas"`).
pub const CANVAS_LANDMARK_KEY: &str = "design-canvas-landmark";
/// Key of the Note button inside the canvas toolbar.
pub const CANVAS_NOTE_BUTTON_KEY: &str = "design-canvas-note-button";

/// Placement of the canvas region inside the design layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanvasPlacement {
    Split,
    Stacked,
}

impl CanvasPlacement {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            CanvasPlacement::Split => "split",
            CanvasPlacement::Stacked => "stacked",
        }
    }
}

/// A workspace move reported by `designCanvas:save` before chat metadata catches up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedWorkspace {
    pub chat_id: String,
    pub from: String,
    pub to: String,
}

/// Outcome of saving the canvas to a workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanvasSaveOutcome {
    Saved { revision: u64 },
    Moved { workspace_id: String },
}

/// State owned by `DesignCanvasRegion`.
#[derive(Debug, Clone)]
pub struct DesignCanvasRegionState {
    pub chat_id: String,
    pub workspace_id: String,
    pub width: f32,
    pub placement: CanvasPlacement,
    pub hidden: bool,
    pub stacked_top_inset: f32,
    /// False while the lazy canvas chunk is still loading.
    pub chunk_loaded: bool,
    /// Per-chat workspace override after a `moved` save answer.
    pub moved: Option<MovedWorkspace>,
    pub doc: DesignCanvas,
    next_note_seq: u64,
}

impl DesignCanvasRegionState {
    /// Construct a new canvas region starting in either loading or loaded state.
    #[must_use]
    pub fn new(
        chat_id: impl Into<String>,
        workspace_id: impl Into<String>,
        width: f32,
        placement: CanvasPlacement,
        hidden: bool,
        chunk_loaded: bool,
    ) -> Self {
        Self {
            chat_id: chat_id.into(),
            workspace_id: workspace_id.into(),
            width,
            placement,
            hidden,
            stacked_top_inset: 0.0,
            chunk_loaded,
            moved: None,
            doc: empty_design_canvas(),
            next_note_seq: 1,
        }
    }

    /// The workspace currently shown: the moved target only for the chat and origin workspace
    /// that received the `moved` answer, otherwise the chat's prop `workspace_id`.
    #[must_use]
    pub fn shown_workspace(&self) -> &str {
        if let Some(m) = &self.moved
            && m.chat_id == self.chat_id
            && m.from == self.workspace_id
        {
            return &m.to;
        }
        &self.workspace_id
    }

    /// Key for the mounted inner canvas (`"{shownWorkspace}\n{chatId}"`), matching React's remount key.
    #[must_use]
    pub fn canvas_instance_key(&self) -> String {
        format!("{}\n{}", self.shown_workspace(), self.chat_id)
    }

    /// Update props when switching chat or workspace; clears any stale move record belonging
    /// to another chat or older workspace.
    pub fn set_target(&mut self, chat_id: impl Into<String>, workspace_id: impl Into<String>) {
        self.chat_id = chat_id.into();
        self.workspace_id = workspace_id.into();
        let keep = self.moved.as_ref().is_some_and(|m| m.chat_id == self.chat_id && m.from == self.workspace_id);
        if !keep {
            self.moved = None;
        }
    }

    /// Record a `moved` response from `designCanvas:save` for the active chat.
    pub fn record_moved(&mut self, to: impl Into<String>) {
        let to = to.into();
        if to == self.workspace_id {
            self.moved = None;
        } else {
            self.moved = Some(MovedWorkspace { chat_id: self.chat_id.clone(), from: self.workspace_id.clone(), to });
        }
    }

    /// Append a new note frame to the active page and return it.
    pub fn add_note(&mut self) -> DesignFrame {
        let seq = self.next_note_seq;
        self.next_note_seq = self.next_note_seq.saturating_add(1);
        let page_id = self.doc.pages.first().map_or_else(|| "page-1".to_owned(), |p| p.id.clone());
        let mut frame = DesignFrame::new(format!("note-{seq}"), DesignFrameKind::Note, "Note", page_id);
        frame.w = 200.0;
        frame.h = 120.0;
        self.doc.frames.push(frame.clone());
        frame
    }

    /// Mark the lazy canvas chunk as loaded with `doc`.
    pub fn finish_chunk_load(&mut self, doc: DesignCanvas) {
        self.chunk_loaded = true;
        self.doc = doc;
    }

    /// Apply a save outcome: update revision on success, or reopen on the new workspace on `Moved`.
    /// Returns `Some(new_workspace_id)` when the host should reload `designCanvas:get` for the moved workspace.
    pub fn apply_save_outcome(&mut self, outcome: CanvasSaveOutcome) -> Option<String> {
        match outcome {
            CanvasSaveOutcome::Saved { revision } => {
                self.doc.revision = revision;
                None
            }
            CanvasSaveOutcome::Moved { workspace_id } => {
                self.record_moved(workspace_id.clone());
                Some(workspace_id)
            }
        }
    }
}

/// Hooks for [`design_canvas_region_view`].
pub struct DesignCanvasRegionHooks<S> {
    pub state: fn(&S) -> &DesignCanvasRegionState,
    pub on_add_note: fn(&mut S, &mut Tx),
}

/// Build the neutral loading skeleton (`DesignCanvasLoading`): `role="status"`,
/// `aria-label="Loading canvas"`, drawing no words.
pub fn design_canvas_loading_view(p: &Pal) -> El {
    el().key(CANVAS_LOADING_KEY)
        .role("status")
        .label("Loading canvas")
        .w_full()
        .h_full()
        .items_center()
        .justify_center()
        .child(el().size(160.0, 96.0).radius(RADII.button).fill(p.control).a11y_hidden())
}

/// Build the Rune `El` for `DesignCanvasRegion`.
pub fn design_canvas_region_view<S: 'static>(host: &S, hooks: DesignCanvasRegionHooks<S>, p: &Pal, t: &Type) -> El {
    let st = (hooks.state)(host);
    let on_add_note = hooks.on_add_note;

    let mut wrapper = col().key(CANVAS_REGION_KEY).h_full().fill(p.background);
    if st.placement == CanvasPlacement::Split {
        wrapper = wrapper.w(st.width);
    } else {
        wrapper = wrapper.w_full();
    }
    if st.hidden {
        wrapper = wrapper.inert().a11y_hidden();
    }

    if !st.chunk_loaded {
        return wrapper.child(design_canvas_loading_view(p));
    }

    let note_btn = Button::<S>::new(CANVAS_NOTE_BUTTON_KEY, "Note")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon(&lucide::STICKY_NOTE)
        .icon_only()
        .on_press(move |s: &mut S, tx: &mut Tx| on_add_note(s, tx))
        .build(p, t);

    let toolbar = row()
        .key("design-canvas-region-toolbar")
        .role("toolbar")
        .label("Canvas tools")
        .padding(4.0)
        .gap(2.0)
        .child(note_btn);

    let mut canvas =
        col().key(CANVAS_LANDMARK_KEY).role("region").label("Design canvas").w_full().h_full().child(toolbar);

    if st.doc.frames.is_empty() {
        canvas = canvas.child(el().grow(1.0).w_full().items_center().justify_center().child(empty_state(
            DESIGN_CANVAS_EMPTY_COPY,
            None,
            None,
            true,
            p,
            t,
        )));
    }

    wrapper.child(canvas)
}
