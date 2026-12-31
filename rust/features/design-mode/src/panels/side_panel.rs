//! `DesignSidePanel` (`renderer/design/design-side-panel.tsx`): Properties, Layers, Code,
//! Tweaks, and Checks tabs, including the Arrange section, Handoff section (`ReadyForDevBadge`),
//! live save staleness tracking, and keyboard/pointer layer reordering.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use aiden_design_core::layers::{
    DesignLayer, DesignLayerDirection, DesignLayerPlace, design_layers, reorder_layer, step_layer,
};
use aiden_design_core::measures::{can_keep_measures, measure_distances, measure_label};
use aiden_design_core::ready_for_dev::{
    ReadyForDevContext, ReadyForDevStatus, can_mark_ready_for_dev, latest_save_epoch_ms, ready_for_dev_stale_summary,
    ready_for_dev_status,
};
use aiden_design_core::schema::{
    DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignCommentState, DesignFrame, DesignFrameKind, DesignShapeKind,
    is_design_container, is_design_printable, without_styles_frames,
};
use aiden_design_core::tweaks::extract_design_tweak_controls;
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{Choice, segmented_whole};
use aiden_ui::components::text::{BadgeColor, badge_icon};
use aiden_ui::focus::FocusExt;
use aiden_ui::{Motion, Pal, ShapeExt, Type};
use rune::{Drag, El, Icon, Key, KeyEvent, LiveRegion, Phase, ScrollSpec, TextEdit, Tx, col, el, icon, row, text};

pub use crate::canvas_core::item_names::{design_item_name, design_kind_name};
pub use crate::frame_helpers::app_frame_feedback::FrameFeedbackStore;
pub use crate::frame_helpers::component_snapshots::BoardSaveGenerationStore;
pub use crate::frame_helpers::tweak_versions::TweakVersionPictureStore;

use super::item_properties::{DesignItemEdit, item_sections};
use super::menu_button::ButtonMenus;
use super::reorder::{
    DRAG_THRESHOLD_PX, PointerDropPlace, PointerReorderState, ReorderDraft, ReorderKeyAction, ReorderMessageType,
    RowBounds, arrange_by_draft, draft_changed, draft_position, pick_up, reorder_key_action, reorder_message,
    step_draft,
};
use super::styled_input_with_key;
use super::tweaks_panel::{
    DesignTweaksClosures, DesignTweaksState, TweaksPreferences, design_tweak_dark_switch, design_tweaks_editor_view_rc,
};

/// Tabs offered by the side panel (`DesignPanelTab`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignPanelTab {
    Properties,
    Layers,
    Code,
    Tweaks,
    Consistency,
}

impl DesignPanelTab {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            DesignPanelTab::Properties => "properties",
            DesignPanelTab::Layers => "layers",
            DesignPanelTab::Code => "code",
            DesignPanelTab::Tweaks => "tweaks",
            DesignPanelTab::Consistency => "consistency",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Self {
        match value {
            "layers" => DesignPanelTab::Layers,
            "code" => DesignPanelTab::Code,
            "tweaks" => DesignPanelTab::Tweaks,
            "consistency" => DesignPanelTab::Consistency,
            _ => DesignPanelTab::Properties,
        }
    }
}

/// Key of the side panel root (`role="complementary"`, `label="Side panel"`).
pub const SIDE_PANEL_KEY: &str = "design-side-panel";
/// Key of the tab switcher (`Segmented`).
pub const SIDE_PANEL_TABS_KEY: &str = "design-side-panel-tabs";
/// Key of the strip the tabs scroll in.
pub const SIDE_PANEL_TAB_STRIP_KEY: &str = "design-side-panel-tab-strip";
const SWITCHER_FADE_PX: f32 = 16.0;
/// Key of the Arrange section (`role="region"`, `label="Arrange"`).
pub const SIDE_PANEL_ARRANGE_KEY: &str = "design-side-panel-arrange";
/// Key of the Tidy up button.
pub const SIDE_PANEL_TIDY_KEY: &str = "design-side-panel-tidy";
/// Key of the Copy as image button.
pub const SIDE_PANEL_COPY_IMAGE_KEY: &str = "design-side-panel-copy-image";
/// Key of the Handoff section (`role="region"`, `label="Handoff"`).
pub const SIDE_PANEL_HANDOFF_KEY: &str = "design-side-panel-handoff";
/// Key of the Width numeric field.
pub const SIDE_PANEL_WIDTH_KEY: &str = "design-side-panel-width";
/// Key of the Height numeric field.
pub const SIDE_PANEL_HEIGHT_KEY: &str = "design-side-panel-height";
/// Key of the X numeric field.
pub const SIDE_PANEL_X_KEY: &str = "design-side-panel-x";
/// Key of the Y numeric field.
pub const SIDE_PANEL_Y_KEY: &str = "design-side-panel-y";
/// Key of the Layers list (`role="list"`, `label="Layers"`).
pub const SIDE_PANEL_LAYERS_LIST_KEY: &str = "design-side-panel-layers-list";
/// Key of the Layers reorder assertive announcer (`role="status"`).
pub const SIDE_PANEL_LAYERS_STATUS_KEY: &str = "design-side-panel-layers-status";
/// Key of the Code view (`label="Code"`).
pub const SIDE_PANEL_CODE_KEY: &str = "design-side-panel-code";
/// Key of the Copy code button.
pub const SIDE_PANEL_COPY_CODE_KEY: &str = "design-side-panel-copy-code";
/// Key of the field a layer is renamed in.
pub const LAYER_RENAME_KEY: &str = "design-layer-rename";
/// Height of one row of the Layers list.
const LAYER_ROW_PX: f32 = 32.0;
/// Key of the Tweaks Appearance section (`role="region"`, `label="Appearance"`).
pub const SIDE_PANEL_TWEAKS_APPEARANCE_KEY: &str = "design-side-panel-tweaks-appearance";
/// Key of the Tweaks controls section (`role="region"`, `label="This page's tweaks"`).
pub const SIDE_PANEL_TWEAKS_CONTROLS_KEY: &str = "design-side-panel-tweaks-controls";
/// Key of the Checks tab slot container.
pub const SIDE_PANEL_CHECKS_SLOT_KEY: &str = "design-side-panel-checks-slot";

/// Key of the layer row container for `frame_id`.
#[must_use]
pub fn layer_row_key(frame_id: &str) -> String {
    format!("design-layer-row-{frame_id}")
}

/// Key of the layer name button for `frame_id`.
#[must_use]
pub fn layer_name_key(frame_id: &str) -> String {
    format!("design-layer-name-{frame_id}")
}

/// Key of the layer drag/keyboard grip button for `frame_id`.
#[must_use]
pub fn layer_grip_key(frame_id: &str) -> String {
    format!("design-layer-grip-{frame_id}")
}

/// Key of the drop indicator line for `frame_id`.
#[must_use]
pub fn layer_drop_indicator_key(frame_id: &str) -> String {
    format!("design-layer-drop-{frame_id}")
}

/// Loaded source for the Code and Tweaks tabs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameSourceState {
    Loading,
    Loaded { text: String, truncated: bool },
    Error(String),
}

/// Which side-panel actions are enabled.
#[derive(Debug, Clone, Copy, Default)]
pub struct SidePanelCapabilities {
    pub design_live: bool,
    pub arrange_enabled: bool,
    pub copy_image_enabled: bool,
    pub handoff_enabled: bool,
    pub checks_enabled: bool,
}

/// Complete state owned by the host for [`design_side_panel_view`].
#[derive(Clone)]
pub struct DesignSidePanelState {
    pub doc: DesignCanvas,
    pub page_id: String,
    pub workspace_id: String,
    pub selection: HashSet<String>,
    pub tab: DesignPanelTab,
    pub capabilities: SidePanelCapabilities,
    pub feedback: Rc<RefCell<FrameFeedbackStore>>,
    pub board_saves: Rc<RefCell<BoardSaveGenerationStore>>,
    pub tweak_pictures: Rc<RefCell<TweakVersionPictureStore>>,
    pub code_source: FrameSourceState,
    pub code_read_ids: Vec<String>,
    /// Loaded HTML source for the selected page frame's Tweaks tab.
    pub tweaks_source: FrameSourceState,
    /// Editor state synced to the selected printable frame for the Tweaks tab.
    pub tweaks: DesignTweaksState,
    /// Numeric field drafts for the selected frame.
    pub x_draft: TextEdit,
    pub y_draft: TextEdit,
    pub w_draft: TextEdit,
    pub h_draft: TextEdit,
    pub x_focused: bool,
    pub y_focused: bool,
    pub w_focused: bool,
    pub h_focused: bool,
    pub radius_draft: TextEdit,
    pub stroke_draft: TextEdit,
    pub radius_focused: bool,
    pub stroke_focused: bool,
    /// The open colour or guide select.
    pub menus: ButtonMenus,
    /// The layer being renamed in the list, and its draft.
    pub layer_rename: Option<String>,
    pub layer_rename_edit: TextEdit,
    /// Keyboard reorder draft & announcement for the Layers tab.
    pub reorder_draft: Option<ReorderDraft>,
    pub reorder_announcement: String,
    /// Pointer drag state for the Layers tab.
    pub pointer_drag: PointerReorderState,
    /// Optional custom override for unresolved comment counts.
    pub unresolved_comments_override: HashMap<String, usize>,
}

impl DesignSidePanelState {
    #[must_use]
    pub fn new(doc: DesignCanvas, page_id: impl Into<String>, tab: DesignPanelTab) -> Self {
        Self::with_stores(
            doc,
            page_id,
            tab,
            Rc::new(RefCell::new(FrameFeedbackStore::new())),
            Rc::new(RefCell::new(BoardSaveGenerationStore::new())),
            Rc::new(RefCell::new(TweakVersionPictureStore::new())),
        )
    }

    /// Creates side panel state sharing canvas-wide feedback, save-generation, and tweak-picture stores.
    #[must_use]
    pub fn with_stores(
        doc: DesignCanvas,
        page_id: impl Into<String>,
        tab: DesignPanelTab,
        feedback: Rc<RefCell<FrameFeedbackStore>>,
        board_saves: Rc<RefCell<BoardSaveGenerationStore>>,
        tweak_pictures: Rc<RefCell<TweakVersionPictureStore>>,
    ) -> Self {
        let page_id = page_id.into();
        let placeholder_frame = DesignFrame::new("", DesignFrameKind::File, "", page_id.clone());
        let tweaks = DesignTweaksState::with_pictures(
            placeholder_frame,
            Vec::new(),
            TweaksPreferences::default(),
            Rc::clone(&tweak_pictures),
        );
        let mut st = Self {
            doc,
            page_id,
            workspace_id: "ws-default".to_owned(),
            selection: HashSet::new(),
            tab,
            capabilities: SidePanelCapabilities { design_live: true, ..SidePanelCapabilities::default() },
            feedback,
            board_saves,
            tweak_pictures,
            code_source: FrameSourceState::Loading,
            code_read_ids: Vec::new(),
            tweaks_source: FrameSourceState::Loading,
            tweaks,
            x_draft: TextEdit::default(),
            y_draft: TextEdit::default(),
            w_draft: TextEdit::default(),
            h_draft: TextEdit::default(),
            x_focused: false,
            y_focused: false,
            w_focused: false,
            h_focused: false,
            radius_draft: TextEdit::default(),
            stroke_draft: TextEdit::default(),
            radius_focused: false,
            stroke_focused: false,
            menus: ButtonMenus::default(),
            layer_rename: None,
            layer_rename_edit: TextEdit::default(),
            reorder_draft: None,
            reorder_announcement: String::new(),
            pointer_drag: PointerReorderState::default(),
            unresolved_comments_override: HashMap::new(),
        };
        st.sync_dimension_drafts();
        st.sync_tweaks_state();
        st
    }

    /// Document filtered for `design_live` (hides Styles frames when flag is off, S235).
    #[must_use]
    pub fn shown_doc(&self) -> DesignCanvas {
        if self.capabilities.design_live { self.doc.clone() } else { without_styles_frames(&self.doc) }
    }

    /// Effective tab (falls back from Checks to Properties when Checks is unavailable, S262).
    #[must_use]
    pub fn effective_tab(&self) -> DesignPanelTab {
        if self.tab == DesignPanelTab::Consistency && !self.capabilities.checks_enabled {
            DesignPanelTab::Properties
        } else {
            self.tab
        }
    }

    /// Currently selected frames on `page_id` in `shown_doc()`.
    #[must_use]
    pub fn selected_frames(&self) -> Vec<DesignFrame> {
        let shown = self.shown_doc();
        shown.frames.into_iter().filter(|f| self.selection.contains(&f.id) && f.page_id == self.page_id).collect()
    }

    /// Shows the single selected item's numbers, keeping what is being typed.
    pub fn sync_dimension_drafts(&mut self) {
        if let [only] = self.selected_frames().as_slice() {
            self.sync_number_drafts(only, true);
        }
    }

    /// Set the selection and sync numeric drafts and Tweaks editor state.
    pub fn set_selection(&mut self, ids: impl IntoIterator<Item = String>) {
        self.selection = ids.into_iter().collect();
        self.menus.close();
        if let [only] = self.selected_frames().as_slice() {
            self.sync_number_drafts(only, false);
        }
        self.sync_tweaks_state();
    }

    /// Updates the loaded source for the Tweaks tab and re-extracts controls for the selected file frame.
    pub fn set_tweaks_source(&mut self, source: FrameSourceState) {
        self.tweaks_source = source;
        self.sync_tweaks_state();
    }

    /// Re-syncs [`Self::tweaks`] from the currently selected printable frame and [`Self::tweaks_source`].
    pub fn sync_tweaks_state(&mut self) {
        let selected = self.selected_frames();
        let Some(frame) = selected_page(&selected).cloned() else {
            return;
        };
        let controls = if frame.kind == DesignFrameKind::File {
            match &self.tweaks_source {
                FrameSourceState::Loaded { text, .. } => extract_design_tweak_controls(text),
                FrameSourceState::Loading | FrameSourceState::Error(_) => Vec::new(),
            }
        } else {
            Vec::new()
        };
        self.tweaks.show(frame, controls);
    }

    /// Toggles dark mode on the currently selected printable frame, keeping `self.doc` and `self.tweaks` in sync.
    pub fn toggle_selected_dark(&mut self) {
        let selected = self.selected_frames();
        let Some(frame_id) = selected_page(&selected).map(|f| f.id.clone()) else {
            return;
        };
        let mut next_dark = None;
        if let Some(frame) = self.doc.frames.iter_mut().find(|f| f.id == frame_id) {
            next_dark = if frame.dark == Some(true) { None } else { Some(true) };
            frame.dark = next_dark;
        }
        if self.tweaks.frame.id == frame_id {
            self.tweaks.frame.dark = next_dark;
        }
    }

    /// Sibling groups for Layers reordering (containers trade with containers, others with others).
    #[must_use]
    pub fn layer_groups(&self) -> HashMap<String, Vec<String>> {
        let shown = self.shown_doc();
        let layers = design_layers(&shown, &self.page_id);
        let mut groups = HashMap::new();
        fn visit(list: &[DesignLayer], out: &mut HashMap<String, Vec<String>>) {
            for container in [false, true] {
                let ids: Vec<String> = list
                    .iter()
                    .filter(|l| is_design_container(l.frame.kind) == container)
                    .map(|l| l.frame.id.clone())
                    .collect();
                for id in &ids {
                    out.insert(id.clone(), ids.clone());
                }
            }
            for layer in list {
                visit(&layer.children, out);
            }
        }
        visit(&layers, &mut groups);
        groups
    }

    /// Current displayed layers in draft order (respecting `design_live` and active keyboard draft).
    #[must_use]
    pub fn displayed_layers(&self) -> Vec<DesignLayer> {
        let shown = self.shown_doc();
        let layers = design_layers(&shown, &self.page_id);
        arrange_by_draft(&layers, |l| l.frame.id.as_str(), self.reorder_draft.as_ref())
    }

    /// Compute `(id, label)` of `frame_id` for announcements.
    #[must_use]
    pub fn label_of(&self, frame_id: &str) -> String {
        self.doc.frames.iter().find(|f| f.id == frame_id).map_or_else(|| frame_id.to_owned(), design_item_name)
    }

    /// Put a held layer back where it was: focus left its grip, or a pointer pressed it.
    pub fn cancel_held_layer(&mut self, id: &str) {
        let Some(current) = self.reorder_draft.take_if(|draft| draft.id == id) else { return };
        self.reorder_announcement = reorder_message(
            ReorderMessageType::Cancel,
            &self.label_of(id),
            draft_position(&current, true),
            current.order.len(),
        );
    }

    /// Handle a keyboard press on layer `id`'s reorder grip.
    /// Returns `Some((id, target_id, place))` when a drop commits a reorder.
    pub fn handle_grip_key(
        &mut self,
        id: &str,
        key: &Key,
        mods: rune::Mods,
        tx: &mut Tx,
    ) -> Option<(String, String, DesignLayerPlace)> {
        let held = self.reorder_draft.as_ref().filter(|d| d.id == id).cloned();
        let action = reorder_key_action(key, mods, held.is_some())?;
        match action {
            ReorderKeyAction::Pick => {
                let groups = self.layer_groups();
                let group = groups.get(id)?;
                let next = pick_up(group, id)?;
                let label = self.label_of(id);
                self.reorder_announcement =
                    reorder_message(ReorderMessageType::Pick, &label, draft_position(&next, false), next.order.len());
                self.reorder_draft = Some(next);
                tx.focus(layer_grip_key(id), true);
                None
            }
            ReorderKeyAction::Cancel => {
                self.cancel_held_layer(id);
                tx.focus(layer_grip_key(id), true);
                None
            }
            ReorderKeyAction::Drop => {
                let current = held?;
                let label = self.label_of(id);
                self.reorder_draft = None;
                self.reorder_announcement = reorder_message(
                    ReorderMessageType::Drop,
                    &label,
                    draft_position(&current, false),
                    current.order.len(),
                );
                tx.focus(layer_grip_key(id), true);
                if !draft_changed(&current) {
                    return None;
                }
                let at = current.order.iter().position(|entry| entry == id)?;
                if at > 0 {
                    Some((id.to_owned(), current.order[at - 1].clone(), DesignLayerPlace::Below))
                } else {
                    current.order.get(1).map(|target| (id.to_owned(), target.clone(), DesignLayerPlace::Above))
                }
            }
            ReorderKeyAction::Step(step) => {
                let current = held?;
                let next = step_draft(&current, step);
                if next == current {
                    return None;
                }
                let label = self.label_of(id);
                self.reorder_announcement =
                    reorder_message(ReorderMessageType::Move, &label, draft_position(&next, false), next.order.len());
                self.reorder_draft = Some(next);
                tx.focus(layer_grip_key(id), true);
                None
            }
        }
    }

    /// Where the rows `dragged_id` trades places with sit in the list, `row_height` apart.
    #[must_use]
    pub fn sibling_row_bounds(&self, dragged_id: &str, row_height: f32) -> Vec<RowBounds> {
        let groups = self.layer_groups();
        let Some(siblings) = groups.get(dragged_id) else {
            return Vec::new();
        };
        let bounds = |(index, id): (usize, String)| RowBounds {
            id,
            top: index as f32 * row_height,
            bottom: (index + 1) as f32 * row_height,
        };
        self.displayed_row_ids().into_iter().enumerate().filter(|(_, id)| siblings.contains(id)).map(bounds).collect()
    }

    /// Every row of the Layers list from top to bottom, nested ones included.
    fn displayed_row_ids(&self) -> Vec<String> {
        fn visit(list: &[DesignLayer], draft: Option<&ReorderDraft>, out: &mut Vec<String>) {
            for layer in arrange_by_draft(list, |l| l.frame.id.as_str(), draft) {
                out.push(layer.frame.id.clone());
                visit(&layer.children, draft, out);
            }
        }
        let mut ids = Vec::new();
        visit(&self.displayed_layers(), self.reorder_draft.as_ref(), &mut ids);
        ids
    }

    /// A drag on the row of layer `id`. Returns the reorder a drop commits.
    fn drag_layer(&mut self, id: &str, drag: &Drag) -> Option<(String, String, DesignLayerPlace)> {
        let index = self.displayed_row_ids().iter().position(|row| row == id)?;
        let y = index as f32 * LAYER_ROW_PX + drag.start_y + drag.dy;
        match drag.phase {
            Phase::Down => {
                self.pointer_down_layer(id, y);
                None
            }
            Phase::Move => {
                self.pointer_move_layer(y, LAYER_ROW_PX);
                None
            }
            Phase::Up => {
                if drag.cancelled() {
                    self.pointer_drag = PointerReorderState::default();
                    return None;
                }
                let dropped = self.pointer_up_layer(y, LAYER_ROW_PX);
                // A press that travelled is never a click, so there is none to swallow.
                if drag.dy.abs() >= DRAG_THRESHOLD_PX {
                    self.pointer_drag.take_swallow_click();
                }
                dropped
            }
        }
    }

    /// Starts renaming layer `id` in the list.
    pub fn start_layer_rename(&mut self, id: &str, tx: &mut Tx) {
        let Some(frame) = self.doc.frames.iter().find(|frame| frame.id == id) else {
            return;
        };
        let mut edit = TextEdit::new(frame.title.clone());
        let end = edit.text.len();
        edit.set_selection(0, end);
        self.layer_rename = Some(id.to_owned());
        self.layer_rename_edit = edit;
        tx.focus_when_shown(LAYER_RENAME_KEY, false);
    }

    /// Ends the rename: the layer and its new title when it changed.
    pub fn finish_layer_rename(&mut self) -> Option<(String, DesignItemEdit)> {
        let id = self.layer_rename.take()?;
        let now = self.doc.frames.iter().find(|frame| frame.id == id).map(|frame| frame.title.clone())?;
        let mut units = 0;
        let within = |ch: &char| {
            units += ch.len_utf16();
            units <= DesignCanvasLimits::TITLE_CHARS
        };
        let title: String = self.layer_rename_edit.text.chars().take_while(within).collect();
        (title != now).then_some((id, DesignItemEdit::Title(title)))
    }

    /// Pointer down on layer row `id`.
    pub fn pointer_down_layer(&mut self, id: &str, client_y: f32) {
        self.pointer_drag.pointer_down(id, client_y);
    }

    /// Pointer move during layer drag.
    pub fn pointer_move_layer(&mut self, client_y: f32, row_height: f32) {
        let Some(dragged_id) = self.pointer_drag.session.as_ref().map(|s| s.id.clone()) else {
            return;
        };
        let bounds = self.sibling_row_bounds(&dragged_id, row_height);
        self.pointer_drag.pointer_move(client_y, &bounds);
    }

    /// Pointer up ending layer drag; returns `Some((id, target_id, place))` if a drop commits.
    pub fn pointer_up_layer(&mut self, client_y: f32, row_height: f32) -> Option<(String, String, DesignLayerPlace)> {
        let dragged_id = self.pointer_drag.session.as_ref()?.id.clone();
        let bounds = self.sibling_row_bounds(&dragged_id, row_height);
        let (id, target) = self.pointer_drag.pointer_up(client_y, &bounds)?;
        let place = match target.place {
            PointerDropPlace::Before => DesignLayerPlace::Above,
            PointerDropPlace::After => DesignLayerPlace::Below,
        };
        Some((id, target.id, place))
    }

    /// Cancel an active pointer drag on Escape.
    pub fn cancel_pointer_drag(&mut self) -> bool {
        self.pointer_drag.cancel_escape()
    }

    /// Apply a layer reorder directly to `self.doc`.
    pub fn apply_reorder(&mut self, id: &str, target_id: &str, place: DesignLayerPlace) {
        self.doc = reorder_layer(&self.doc, id, target_id, place);
    }

    /// Apply a layer step directly to `self.doc`.
    pub fn apply_step(&mut self, id: &str, direction: DesignLayerDirection) {
        self.doc = step_layer(&self.doc, id, direction);
    }

    /// Compute the effective `last_saved_at_ms` for a frame's Ready for Dev evaluation.
    #[must_use]
    pub fn frame_last_saved_at_ms(&self, frame: &DesignFrame) -> Option<f64> {
        let app_root = frame.app_root.as_deref().unwrap_or(".");
        let board_state = self.board_saves.borrow().save_state(&self.workspace_id, app_root);
        let board_ms = (board_state.last_saved_at > 0).then_some(board_state.last_saved_at as f64);
        let feedback = self.feedback.borrow();
        if frame.kind == DesignFrameKind::File {
            let file_ms =
                feedback.file_last_changed_epoch_ms(&self.workspace_id, frame.path.as_deref()).map(|ms| ms as f64);
            latest_save_epoch_ms(file_ms, board_ms)
        } else {
            let fb_ms = feedback.frame_feedback(&frame.id).last_changed_epoch_ms.map(|ms| ms as f64);
            latest_save_epoch_ms(fb_ms, board_ms)
        }
    }

    /// Count unresolved comments on `frame_id`.
    #[must_use]
    pub fn frame_open_comments(&self, frame_id: &str) -> usize {
        if let Some(&count) = self.unresolved_comments_override.get(frame_id) {
            return count;
        }
        self.doc
            .comments
            .iter()
            .filter(|c| c.frame_id.as_deref() == Some(frame_id) && c.state != DesignCommentState::Resolved)
            .count()
    }
}

/// Optional Tweaks tab callbacks when the host reacts to Tweaks actions inside the side panel.
pub struct DesignSidePanelTweaksHooks<S> {
    pub on_action: fn(&mut S, String, String) -> bool,
    pub on_send: fn(&mut S, String, String) -> bool,
    pub on_make_default: fn(&mut S, String),
    pub on_show_all: fn(&mut S, String),
    /// The Tweaks tab changed its page or has something to say ([`DesignTweaksState::said`]).
    pub on_change: fn(&mut S),
}

/// Host callbacks for [`design_side_panel_view`].
pub struct DesignSidePanelHooks<S> {
    pub state: fn(&S) -> &DesignSidePanelState,
    pub state_mut: fn(&mut S) -> &mut DesignSidePanelState,
    pub on_tab: fn(&mut S, DesignPanelTab),
    pub on_tidy: fn(&mut S),
    pub on_copy_image: fn(&mut S),
    pub on_remove_measure: fn(&mut S, String, String),
    pub on_toggle_ready: fn(&mut S, String),
    pub on_reconfirm_ready: fn(&mut S, String),
    pub on_handoff_pr: fn(&mut S, String),
    pub on_select: fn(&mut S, Vec<String>),
    /// Changes one item from the Properties or Layers tab.
    pub on_item: fn(&mut S, String, DesignItemEdit),
    pub on_reorder: fn(&mut S, String, String, DesignLayerPlace),
    pub on_step: fn(&mut S, String, DesignLayerDirection),
    /// Optional renderer for the Checks (`DesignPanelTab::Consistency`) tab slot.
    pub checks: Option<fn(&S, &Pal, &Type) -> El>,
    /// Optional callbacks for Tweaks editor actions (`Send to Aiden`, `Make default`, `Show all`, `Action`).
    pub tweaks: Option<DesignSidePanelTweaksHooks<S>>,
}

fn kind_icon(frame: &DesignFrame) -> &'static Icon {
    match frame.kind {
        DesignFrameKind::File => &lucide::FILE,
        DesignFrameKind::Artifact => &lucide::SPARKLES,
        DesignFrameKind::Image => &lucide::IMAGE,
        DesignFrameKind::Note => &lucide::STICKY_NOTE,
        DesignFrameKind::Group => &lucide::GROUP,
        DesignFrameKind::Text => &lucide::TYPE,
        DesignFrameKind::Shape => match frame.shape {
            Some(DesignShapeKind::Oval) => &lucide::CIRCLE,
            _ => &lucide::RECTANGLE_HORIZONTAL,
        },
        DesignFrameKind::Connector => {
            if frame.arrow.is_some() {
                &lucide::ARROW_RIGHT
            } else {
                &lucide::MINUS
            }
        }
        DesignFrameKind::Stroke => &lucide::PEN_LINE,
        DesignFrameKind::Frame => &lucide::FRAME,
        DesignFrameKind::App => &lucide::APP_WINDOW,
        DesignFrameKind::Styles => &lucide::PALETTE,
        DesignFrameKind::Component => &lucide::COMPONENT,
    }
}

pub(super) fn panel_section(key: &str, title: &str, first: bool, body: El, p: &Pal, t: &Type) -> El {
    // `border-t border-separator py-3 first:border-t-0`
    let mut section = col().key(key.to_owned()).role("region").label(title.to_owned()).w_full();
    if !first {
        section = section.child(el().w_full().h(1.0).fill(p.separator).a11y_hidden());
    }
    section.child(
        col()
            .w_full()
            .gap(8.0)
            .py(12.0)
            .child(
                text(title.to_owned())
                    .role("heading")
                    .level(3)
                    .label(title.to_owned())
                    .font(t.small_strong_plain)
                    .color(p.text2),
            )
            .child(body),
    )
}

/// Build the soft semantic `ReadyForDevBadge` Rune `El` (`renderer/design/nodes/ready-for-dev-badge.tsx`).
pub fn ready_for_dev_badge_view(
    frame: &DesignFrame,
    last_saved_at_ms: Option<f64>,
    open_comments: usize,
    verbose: bool,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let status = ready_for_dev_status(frame, ReadyForDevContext { last_saved_at_ms, open_comments });
    match status {
        ReadyForDevStatus::None => None,
        ReadyForDevStatus::Ready { marked_by, .. } => {
            let who = if marked_by == DesignAuthor::Aiden { "Aiden" } else { "you" };
            let label = if verbose { "Ready for dev" } else { "Ready" };
            Some(
                badge_icon(label, Some(&lucide::CIRCLE_CHECK), BadgeColor::Green, false, p, t)
                    .key("ready-for-dev-badge")
                    .help(format!("Ready for dev · marked by {who}")),
            )
        }
        ReadyForDevStatus::Stale { marked_by, reasons, .. } => {
            let who = if marked_by == DesignAuthor::Aiden { "Aiden" } else { "you" };
            let detail = ready_for_dev_stale_summary(&reasons, open_comments);
            let label = if verbose { "Needs re-review" } else { "Needs review" };
            let title = if detail.is_empty() {
                format!("Needs re-review · marked ready by {who}")
            } else {
                format!("Needs re-review ({detail}) · marked ready by {who}")
            };
            Some(
                badge_icon(label, Some(&lucide::CIRCLE_ALERT), BadgeColor::Warning, false, p, t)
                    .key("ready-for-dev-badge")
                    .help(title),
            )
        }
    }
}

fn selected_page(selected: &[DesignFrame]) -> Option<&DesignFrame> {
    if selected.len() != 1 {
        return None;
    }
    let f = selected.first()?;
    is_design_printable(f.kind).then_some(f)
}

fn selected_code_frame(selected: &[DesignFrame]) -> Option<&DesignFrame> {
    if selected.len() != 1 {
        return None;
    }
    let f = selected.first()?;
    shows_code(f.kind).then_some(f)
}

/// Kinds whose source the Code tab shows: a page, an artifact or a component card.
pub(crate) fn shows_code(kind: DesignFrameKind) -> bool {
    is_design_printable(kind) || kind == DesignFrameKind::Component
}

/// Build the Rune `El` for `DesignSidePanel`.
pub fn design_side_panel_view<S: 'static>(
    host: &S,
    hooks: DesignSidePanelHooks<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let st = (hooks.state)(host);
    let on_tab = hooks.on_tab;
    let has_checks = st.capabilities.checks_enabled || hooks.checks.is_some();
    let tab = if st.tab == DesignPanelTab::Consistency && !has_checks { DesignPanelTab::Properties } else { st.tab };
    let selected = st.selected_frames();

    let mut choices = vec![
        Choice { value: "properties".to_owned(), label: "Properties".to_owned() },
        Choice { value: "layers".to_owned(), label: "Layers".to_owned() },
        Choice { value: "code".to_owned(), label: "Code".to_owned() },
        Choice { value: "tweaks".to_owned(), label: "Tweaks".to_owned() },
    ];
    if has_checks {
        choices.push(Choice { value: "consistency".to_owned(), label: "Checks".to_owned() });
    }

    let switcher = segmented_whole::<S>(
        SIDE_PANEL_TABS_KEY,
        "Side panel",
        &choices,
        tab.as_str(),
        move |s: &mut S, val: &str| on_tab(s, DesignPanelTab::parse(val)),
        p,
        t,
    );

    let tab_body = match tab {
        DesignPanelTab::Properties => build_properties_tab(st, &selected, &hooks, m, p, t),
        DesignPanelTab::Layers => build_layers_tab(st, &hooks, p, t),
        DesignPanelTab::Code => build_code_tab::<S>(st, &selected, p, t),
        DesignPanelTab::Tweaks => build_tweaks_tab(host, st, &selected, &hooks, m, p, t),
        DesignPanelTab::Consistency => {
            let mut slot = col().key(SIDE_PANEL_CHECKS_SLOT_KEY).w_full();
            if let Some(render_checks) = hooks.checks {
                slot = slot.child(render_checks(host, p, t));
            }
            slot
        }
    };

    col()
        .key(SIDE_PANEL_KEY)
        .role("complementary")
        .label("Side panel")
        .w(352.0)
        .h_full()
        .fill(p.background)
        // Every label stays whole: when the tabs outgrow the row (a larger UI font size), the strip
        // scrolls and fades the edge it hides them under.
        .child(
            row().w_full().padding(4.0).child(
                row()
                    .key(SIDE_PANEL_TAB_STRIP_KEY)
                    .w_full()
                    .scroll_x()
                    .scroll_edge_fade(SWITCHER_FADE_PX)
                    .scroll_margin(SWITCHER_FADE_PX)
                    .child(row().padding(4.0).child(switcher.grow(1.0))),
            ),
        )
        .child(col().w_full().grow(1.0).min_h(0.0).px(12.0).pb(16.0).scroll(ScrollSpec::default()).child(tab_body))
}

fn build_tweaks_tab<S: 'static>(
    host: &S,
    st: &DesignSidePanelState,
    selected: &[DesignFrame],
    hooks: &DesignSidePanelHooks<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let Some(frame) = selected_page(selected) else {
        return col().w_full().child(
            text("Select a page or an artifact to change how it looks.").font(t.small).color(p.text2).py(24.0).wrap(),
        );
    };

    let state_fn = hooks.state;
    let state_mut = hooks.state_mut;
    let dark_on = frame.dark == Some(true);
    let on_change: fn(&mut S) = hooks.tweaks.as_ref().map_or(|_: &mut S| {}, |tweaks| tweaks.on_change);
    let appearance_copy = if frame.kind == DesignFrameKind::Artifact {
        "Off, it follows Aiden's appearance."
    } else {
        "Works on pages that style a dark look, as the pages Aiden makes do."
    };

    let appearance_body = col()
        .w_full()
        .gap(8.0)
        .child(design_tweak_dark_switch(
            dark_on,
            move |s: &mut S| {
                state_mut(s).toggle_selected_dark();
                on_change(s);
            },
            p,
            t,
        ))
        .child(text(appearance_copy).font(t.small).color(p.text2).wrap());

    let mut content = col().w_full().child(panel_section(
        SIDE_PANEL_TWEAKS_APPEARANCE_KEY,
        "Appearance",
        true,
        appearance_body,
        p,
        t,
    ));

    if frame.kind == DesignFrameKind::File {
        let controls_body = match &st.tweaks_source {
            FrameSourceState::Loading => text("Loading…").font(t.small).color(p.text2).py(16.0),
            FrameSourceState::Error(msg) => text(msg.clone()).font(t.small).color(p.text2).py(16.0).wrap(),
            FrameSourceState::Loaded { .. } if st.tweaks.controls.is_empty() => {
                text("This page has no tweaks. Ask Aiden to add some, like an accent colour or a density switch.")
                    .font(t.small)
                    .color(p.text2)
                    .wrap()
            }
            FrameSourceState::Loaded { .. } => {
                type ActionCallback<S> = Rc<dyn Fn(&mut S, String, String) -> bool>;
                type FrameCallback<S> = Rc<dyn Fn(&mut S, String)>;
                let on_action: ActionCallback<S> = match &hooks.tweaks {
                    Some(t_hooks) => Rc::new(t_hooks.on_action),
                    None => Rc::new(|_, _, _| true),
                };
                let on_send: ActionCallback<S> = match &hooks.tweaks {
                    Some(t_hooks) => Rc::new(t_hooks.on_send),
                    None => Rc::new(|_, _, _| true),
                };
                let on_make_default: FrameCallback<S> = match &hooks.tweaks {
                    Some(t_hooks) => Rc::new(t_hooks.on_make_default),
                    None => Rc::new(|_, _| {}),
                };
                let on_show_all: FrameCallback<S> = match &hooks.tweaks {
                    Some(t_hooks) => Rc::new(t_hooks.on_show_all),
                    None => Rc::new(|_, _| {}),
                };
                let closures = DesignTweaksClosures {
                    state: Rc::new(move |s: &S| &state_fn(s).tweaks),
                    state_mut: Rc::new(move |s: &mut S| &mut state_mut(s).tweaks),
                    on_action,
                    on_send,
                    on_make_default,
                    on_show_all,
                    on_change: Rc::new(on_change),
                };
                design_tweaks_editor_view_rc(host, &closures, m, p, t)
            }
        };

        content = content.child(panel_section(
            SIDE_PANEL_TWEAKS_CONTROLS_KEY,
            "This page's tweaks",
            false,
            controls_body,
            p,
            t,
        ));
    }

    content
}

fn build_properties_tab<S: 'static>(
    st: &DesignSidePanelState,
    selected: &[DesignFrame],
    hooks: &DesignSidePanelHooks<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let on_tidy = hooks.on_tidy;
    let on_copy_image = hooks.on_copy_image;
    let on_remove_measure = hooks.on_remove_measure;
    let on_toggle_ready = hooks.on_toggle_ready;
    let on_reconfirm_ready = hooks.on_reconfirm_ready;
    let on_handoff_pr = hooks.on_handoff_pr;

    let mut content = col().w_full();

    if selected.is_empty() {
        let shown = st.shown_doc();
        let page_name = shown.pages.iter().find(|pg| pg.id == st.page_id).map_or("This page", |pg| pg.name.as_str());
        let count = shown.frames.iter().filter(|f| f.page_id == st.page_id).count();
        let count_words = if count == 1 { "1 item".to_owned() } else { format!("{count} items") };
        content = content.child(
            text(format!("{page_name} has {count_words}. Select one to see its properties."))
                .font(t.small)
                .color(p.text2)
                .py(24.0)
                .wrap(),
        );
    } else if selected.len() > 1 {
        content = content.child(
            text(format!("{} items selected. Select one to change it.", selected.len()))
                .font(t.small)
                .color(p.text2)
                .py(24.0)
                .wrap(),
        );
    } else if let Some(frame) = selected.first() {
        let locked = frame.locked == Some(true);
        let item_name = design_item_name(frame);
        let kind_name = design_kind_name(frame);

        let mut header = row()
            .w_full()
            .items_center()
            .gap(8.0)
            .py(8.0)
            .child(text(item_name.clone()).font(t.strong_plain).color(p.text).grow(1.0).min_w(0.0).truncate());
        if item_name.to_lowercase() != kind_name.to_lowercase() {
            header = header.child(text(kind_name).font(t.small).color(p.text2));
        }
        content = content.child(header);

        if locked {
            content =
                content.child(text("Locked. Unlock it in Layers to change it.").font(t.small).color(p.text2).pb(8.0));
        }

        if st.capabilities.handoff_enabled && can_mark_ready_for_dev(frame.kind) {
            let last_saved_at_ms = st.frame_last_saved_at_ms(frame);
            let open_comments = st.frame_open_comments(&frame.id);
            let status = ready_for_dev_status(frame, ReadyForDevContext { last_saved_at_ms, open_comments });
            let frame_id_a = frame.id.clone();
            let frame_id_b = frame.id.clone();
            let frame_id_c = frame.id.clone();

            let mut status_row = row().items_center().gap(8.0);
            match &status {
                ReadyForDevStatus::None => {
                    status_row = status_row.child(text("Draft").font(t.small).color(p.text2));
                }
                ReadyForDevStatus::Ready { marked_by, .. } | ReadyForDevStatus::Stale { marked_by, .. } => {
                    if let Some(badge) = ready_for_dev_badge_view(frame, last_saved_at_ms, open_comments, true, p, t) {
                        status_row = status_row.child(badge);
                    }
                    let by = if *marked_by == DesignAuthor::Aiden { "Marked by Aiden" } else { "Marked by you" };
                    status_row = status_row.child(text(by).font(t.small).color(p.text2));
                }
            }

            let mut handoff_body = col().w_full().gap(8.0).child(status_row);
            if let ReadyForDevStatus::Stale { reasons, .. } = &status {
                let summary = ready_for_dev_stale_summary(reasons, open_comments);
                if !summary.is_empty() {
                    handoff_body = handoff_body
                        .child(text(format!("Changed since approval: {summary}.")).font(t.small).color(p.text2).wrap());
                }
            }

            let mut actions = row().gap(8.0);
            match status {
                ReadyForDevStatus::None => {
                    actions = actions.child(
                        Button::<S>::new("handoff-mark-ready", "Mark ready for dev")
                            .variant(Variant::Muted)
                            .size(Size::Small)
                            .disabled(locked)
                            .on_press(move |s: &mut S, _| on_toggle_ready(s, frame_id_a.clone()))
                            .build(p, t),
                    );
                }
                ReadyForDevStatus::Stale { .. } => {
                    actions = actions
                        .child(
                            Button::<S>::new("handoff-reconfirm", "Re-confirm ready")
                                .variant(Variant::Muted)
                                .size(Size::Small)
                                .disabled(locked)
                                .on_press(move |s: &mut S, _| on_reconfirm_ready(s, frame_id_a.clone()))
                                .build(p, t),
                        )
                        .child(
                            Button::<S>::new("handoff-clear-stale", "Clear")
                                .variant(Variant::Transparent)
                                .size(Size::Small)
                                .disabled(locked)
                                .on_press(move |s: &mut S, _| on_toggle_ready(s, frame_id_b.clone()))
                                .build(p, t),
                        );
                }
                ReadyForDevStatus::Ready { .. } => {
                    actions = actions.child(
                        Button::<S>::new("handoff-clear-ready", "Clear ready")
                            .variant(Variant::Muted)
                            .size(Size::Small)
                            .disabled(locked)
                            .on_press(move |s: &mut S, _| on_toggle_ready(s, frame_id_a.clone()))
                            .build(p, t),
                    );
                }
            }
            actions = actions.child(
                Button::<S>::new("handoff-open-pr", "Implement & open PR")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .icon(&lucide::GIT_PULL_REQUEST)
                    .on_press(move |s: &mut S, _| on_handoff_pr(s, frame_id_c.clone()))
                    .build(p, t),
            );
            handoff_body = handoff_body.child(actions);
            content = content.child(panel_section(SIDE_PANEL_HANDOFF_KEY, "Handoff", false, handoff_body, p, t));
        }

        for section in item_sections(st, frame, hooks, m, p, t) {
            content = content.child(section);
        }
    }

    if st.capabilities.arrange_enabled {
        let mut arrange_btns = row().gap(8.0).child(
            Button::<S>::new(SIDE_PANEL_TIDY_KEY, "Tidy up")
                .variant(Variant::Muted)
                .size(Size::Small)
                .on_press(move |s: &mut S, _| on_tidy(s))
                .build(p, t),
        );
        if st.capabilities.copy_image_enabled {
            arrange_btns = arrange_btns.child(
                Button::<S>::new(SIDE_PANEL_COPY_IMAGE_KEY, "Copy as image")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(move |s: &mut S, _| on_copy_image(s))
                    .build(p, t),
            );
        }
        let mut arrange_body = col().w_full().gap(8.0).child(arrange_btns);
        if let [only] = selected
            && can_keep_measures(only.kind)
            && let Some(measures) = only.measures.as_deref()
            && !measures.is_empty()
        {
            let mut mlist = col().role("list").label("Kept measurements").w_full().gap(4.0);
            for measure in measures {
                let fid = only.id.clone();
                let mid = measure.id.clone();
                let remove_lbl =
                    format!("Remove {}", measure_label(measure).replacen("Measurement: ", "measurement: ", 1));
                let mrow = row()
                    .role("listitem")
                    .w_full()
                    .min_h(32.0)
                    .items_center()
                    .gap(8.0)
                    .child(
                        text(measure_distances(&measure.gaps))
                            .font(t.small)
                            .color(p.text)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(
                        Button::<S>::new(format!("remove-measure-{}", measure.id), remove_lbl)
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .icon(&lucide::TRASH_2)
                            .icon_only()
                            .on_press(move |s: &mut S, _| on_remove_measure(s, fid.clone(), mid.clone()))
                            .build(p, t),
                    );
                mlist = mlist.child(mrow);
            }
            arrange_body = arrange_body.child(mlist);
        }
        content = content.child(panel_section(SIDE_PANEL_ARRANGE_KEY, "Arrange", false, arrange_body, p, t));
    }

    content
}

fn build_layers_tab<S: 'static>(st: &DesignSidePanelState, hooks: &DesignSidePanelHooks<S>, p: &Pal, t: &Type) -> El {
    let layers = st.displayed_layers();
    if layers.is_empty() {
        return text("Nothing on this page yet.").font(t.small).color(p.text2).py(24.0);
    }

    let active_drag = st.pointer_drag.active_drag();
    let dragging_id = active_drag.map(|(id, _)| id.to_owned());
    let drop_target = active_drag.and_then(|(_, over)| over.cloned());

    let mut list = col().key(SIDE_PANEL_LAYERS_LIST_KEY).role("list").label("Layers").w_full().py(4.0);
    for layer in &layers {
        list = list.child(build_layer_item(layer, 0, st, hooks, dragging_id.as_deref(), drop_target.as_ref(), p, t));
    }

    let announcer = text(st.reorder_announcement.clone())
        .key(SIDE_PANEL_LAYERS_STATUS_KEY)
        .role("status")
        .live_region(LiveRegion::Assertive)
        .size(0.0, 0.0)
        .font(t.small)
        .color(p.text2);

    col().w_full().child(list).child(announcer)
}

#[allow(clippy::too_many_arguments, reason = "recursive layer row builder")]
fn build_layer_item<S: 'static>(
    layer: &DesignLayer,
    depth: usize,
    st: &DesignSidePanelState,
    hooks: &DesignSidePanelHooks<S>,
    dragging_id: Option<&str>,
    drop_target: Option<&super::reorder::PointerDropTarget>,
    p: &Pal,
    t: &Type,
) -> El {
    let state_mut = hooks.state_mut;
    let on_select = hooks.on_select;
    let on_reorder = hooks.on_reorder;
    let on_step = hooks.on_step;
    let on_item = hooks.on_item;

    let frame = &layer.frame;
    let name = design_item_name(frame);
    let active = st.selection.contains(&frame.id);
    let is_dragging = dragging_id == Some(frame.id.as_str());
    let held = st.reorder_draft.as_ref().is_some_and(|d| d.id == frame.id);

    let id_for_select = frame.id.clone();
    let id_for_step = frame.id.clone();
    let id_for_grip = frame.id.clone();
    let id_for_rename = frame.id.clone();
    let dragged = |el: El| {
        let id = frame.id.clone();
        el.on_drag(move |s: &mut S, drag: &mut Drag, _: &mut Tx| {
            if drag.phase == Phase::Down {
                // The drag measures the list as saved.
                state_mut(s).cancel_held_layer(&id);
            }
            if let Some((id, target, place)) = state_mut(s).drag_layer(&id, drag) {
                on_reorder(s, id, target, place);
            }
        })
    };

    let name_btn = el()
        .key(layer_name_key(&frame.id))
        .role("button")
        .label(name.clone())
        .checked(active)
        .focusable(true)
        .grow(1.0)
        .min_w(0.0)
        .px(4.0)
        .py(4.0)
        .button_shape()
        .focus_default(p)
        .help("Double-click to rename. Drag, or ⌥↑ and ⌥↓, to bring forward or send back.")
        .on_press(move |s: &mut S, tx: &mut Tx| {
            let panel = state_mut(s);
            if panel.pointer_drag.take_swallow_click() {
                return;
            }
            let mods = tx.mods();
            let mut ids = vec![id_for_select.clone()];
            if mods.shift || mods.cmd || mods.ctrl {
                let held = panel.selection.contains(&id_for_select);
                ids = panel.selection.iter().filter(|id| **id != id_for_select).cloned().collect();
                if !held {
                    ids.push(id_for_select.clone());
                }
            }
            on_select(s, ids);
        })
        .on_double_press({
            let id = frame.id.clone();
            move |s: &mut S, tx: &mut Tx| state_mut(s).start_layer_rename(&id, tx)
        })
        .on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Function(2) {
                state_mut(s).start_layer_rename(&id_for_rename, tx);
                return true;
            }
            if ev.key == Key::Escape {
                return state_mut(s).cancel_pointer_drag();
            }
            if ev.mods.alt && matches!(ev.key, Key::Up | Key::Down) {
                let dir =
                    if ev.key == Key::Up { DesignLayerDirection::Forward } else { DesignLayerDirection::Backward };
                on_step(s, id_for_step.clone(), dir);
                return true;
            }
            false
        })
        .child(
            text(name.clone())
                .font(t.regular)
                .color(if frame.hidden == Some(true) { p.text2 } else { p.text })
                .truncate()
                .min_w(0.0),
        );
    let name_el = if st.layer_rename.as_deref() == Some(frame.id.as_str()) {
        layer_rename_field(st, hooks, &frame.id, p, t)
    } else {
        dragged(name_btn)
    };

    // Hide and Lock show on hover or focus, and stay while they are on.
    let toggle = |key: String, glyph: &'static Icon, verb: &str, on: bool, edit: DesignItemEdit| {
        let id = frame.id.clone();
        let button = Button::<S>::new(key, format!("{verb} {name}"))
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(glyph)
            .icon_only()
            .pressed(on)
            .on_press(move |s: &mut S, _| on_item(s, id.clone(), edit.clone()))
            .build(p, t)
            .help(verb.to_owned());
        if on { button } else { button.group_opacity(0.0, 1.0) }
    };
    let (hidden, locked) = (frame.hidden == Some(true), frame.locked == Some(true));
    let (hide_glyph, hide_verb) = if hidden { (&lucide::EYE_OFF, "Show") } else { (&lucide::EYE, "Hide") };
    let (lock_glyph, lock_verb) = if locked { (&lucide::LOCK, "Unlock") } else { (&lucide::LOCK_OPEN, "Lock") };
    let hide_key = format!("design-layer-hide-{}", frame.id);
    let hide_btn = toggle(hide_key, hide_glyph, hide_verb, hidden, DesignItemEdit::Hidden(!hidden));
    let lock_key = format!("design-layer-lock-{}", frame.id);
    let lock_btn = toggle(lock_key, lock_glyph, lock_verb, locked, DesignItemEdit::Locked(!locked));

    let id_for_blur = frame.id.clone();
    let grip_btn = Button::<S>::new(layer_grip_key(&frame.id), format!("Move {name}"))
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::GRIP_VERTICAL)
        .icon_only()
        .pressed(held)
        .build(p, t)
        .on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            let commit = state_mut(s).handle_grip_key(&id_for_grip, &ev.key, ev.mods, tx);
            if let Some((id, target, place)) = commit {
                on_reorder(s, id, target, place);
                return true;
            }
            matches!(ev.key, Key::Up | Key::Down | Key::Home | Key::End | Key::Escape | Key::Enter)
                || matches!(&ev.key, Key::Text(t) if t == " ")
        })
        .on_focus_change(move |s: &mut S, focused, tx: &mut Tx| {
            // A move can blur the grip for a moment; only a real departure cancels.
            if !focused && tx.focused() != Some(layer_grip_key(&id_for_blur).as_str()) {
                state_mut(s).cancel_held_layer(&id_for_blur);
            }
        });
    let grip_btn = dragged(grip_btn).help("Drag, or press Space and the arrow keys, to reorder");
    let grip_btn = if held { grip_btn } else { grip_btn.group_opacity(0.0, 1.0) };

    let mut row_el = row()
        .key(layer_row_key(&frame.id))
        .w_full()
        .h(LAYER_ROW_PX)
        .hover_group()
        .items_center()
        .gap(4.0)
        .pl(4.0 + (depth as f32) * 16.0)
        .pr(4.0)
        .radius(RADII.control)
        .fill(if active { p.list_selection } else { aiden_ui::pal::CLEAR })
        .hover_fill(if active { p.list_selection } else { p.list_hover })
        .child(icon(kind_icon(frame), 16.0).color(p.text2).a11y_hidden())
        .child(name_el)
        .child(hide_btn)
        .child(lock_btn)
        .child(grip_btn);

    if is_dragging {
        row_el = row_el.opacity(0.5);
    }

    if let Some(drop) = drop_target
        && drop.id == frame.id
    {
        let y = if drop.place == PointerDropPlace::Before { 0.0 } else { 30.0 };
        row_el = row_el.child(
            el().key(layer_drop_indicator_key(&frame.id))
                .a11y_hidden()
                .absolute(4.0, y)
                .h(2.0)
                .w(280.0)
                .circle()
                .fill(p.fill_accent.rest),
        );
    }

    let mut li = col().role("listitem").w_full().child(row_el);
    if !layer.children.is_empty() {
        let arranged_children = arrange_by_draft(&layer.children, |c| c.frame.id.as_str(), st.reorder_draft.as_ref());
        let mut child_list = col().role("list").label(format!("In {name}")).w_full();
        for child in &arranged_children {
            child_list =
                child_list.child(build_layer_item(child, depth + 1, st, hooks, dragging_id, drop_target, p, t));
        }
        li = li.child(child_list);
    }
    li
}

/// The name field a double-click or F2 puts in a layer's row.
fn layer_rename_field<S: 'static>(
    st: &DesignSidePanelState,
    hooks: &DesignSidePanelHooks<S>,
    id: &str,
    p: &Pal,
    t: &Type,
) -> El {
    let (state_mut, on_item) = (hooks.state_mut, hooks.on_item);
    let finish = move |s: &mut S| {
        if let Some((id, edit)) = state_mut(s).finish_layer_rename() {
            on_item(s, id, edit);
        }
    };
    let name_key = layer_name_key(id);
    styled_input_with_key::<S>(
        LAYER_RENAME_KEY,
        "Name",
        None,
        &st.layer_rename_edit,
        "",
        true,
        false,
        move |s: &mut S| &mut state_mut(s).layer_rename_edit,
        move |s: &mut S, on: bool, _| {
            if !on {
                finish(s);
            }
        },
        move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            match ev.key {
                Key::Enter => finish(s),
                Key::Escape => state_mut(s).layer_rename = None,
                _ => return false,
            }
            tx.focus_when_shown(name_key.clone(), true);
            true
        },
        p,
        t,
    )
    .h(28.0)
    .px(8.0)
    .grow(1.0)
    .min_w(0.0)
}

fn build_code_tab<S: 'static>(st: &DesignSidePanelState, selected: &[DesignFrame], p: &Pal, t: &Type) -> El {
    let Some(frame) = selected_code_frame(selected) else {
        return text("Select a page, component card, or artifact to see its code.")
            .font(t.small)
            .color(p.text2)
            .py(24.0)
            .wrap();
    };
    let header_path =
        frame.component_file.clone().or_else(|| frame.path.clone()).unwrap_or_else(|| design_item_name(frame));

    let mut header = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(text(header_path).font(t.code).color(p.text2).truncate().min_w(0.0).grow(1.0));
    if let FrameSourceState::Loaded { text: code, .. } = &st.code_source {
        let code = code.clone();
        header = header.child(
            Button::<S>::new(SIDE_PANEL_COPY_CODE_KEY, "Copy code")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::COPY)
                .icon_only()
                .on_press(move |_: &mut S, tx: &mut Tx| tx.copy(code.clone()))
                .build(p, t),
        );
    }

    let mut body = col().w_full().gap(8.0).pt(4.0).child(header).child(
        text("Read only. Ask Aiden for changes, or open the file in your editor.").font(t.small).color(p.text2).wrap(),
    );

    match &st.code_source {
        FrameSourceState::Loading => {
            body = body.child(text("Loading…").font(t.small).color(p.text2).py(16.0));
        }
        FrameSourceState::Error(msg) => {
            body = body.child(text(msg.clone()).font(t.small).color(p.text2).py(16.0));
        }
        FrameSourceState::Loaded { text: code, truncated } => {
            if *truncated {
                body = body.child(text("Showing the first 512 KB.").font(t.small).color(p.text2));
            }
            body = body.child(
                el().key(SIDE_PANEL_CODE_KEY)
                    .role("region")
                    .label("Code")
                    .focusable(true)
                    .w_full()
                    .padding(12.0)
                    .radius(RADII.card)
                    .fill(p.well)
                    .focus_default(p)
                    .child(text(code.clone()).font(t.code).color(p.text).wrap()),
            );
        }
    }

    body
}
