//! `BrowserAnnotationEditor` and `BrowserAnnotationStyles`
//! (`renderer/components/browser-annotation-editor.tsx`, `browser-annotation-styles.tsx`).
//!
//! The editor replaces the live page while open: the person marks elements, regions and
//! drawings on the captured frame, suggests style changes (previewed in the page), comments,
//! and adds it all to chat. Its state lives in [`crate::host::BrowserUiState::annotation`]; the
//! host picks, previews, captures and delivers through [`BrowserPanelCommand`]s.

use std::collections::BTreeMap;

use aiden_browser::annotation_raster::parse_css_color;
use aiden_browser::annotations::{
    AnnotationDimension, AnnotationMarks, BrowserStylePreview, ElementStyleChange, browser_annotation_dimension_styles,
    browser_annotation_element_bounds, browser_annotation_style_preview, erase_browser_annotation_at_point,
};
use aiden_browser::types::{BrowserAnnotation, BrowserBounds, BrowserElement, BrowserSnapshot};
use aiden_browser::ui_state::{browser_annotation_region, browser_element_at_point};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::slider;
use aiden_ui::components::field::SelectSize;
use aiden_ui::{Motion, Pal, Type};
use rune::{
    Drag, El, Key, LineCap, Path, Phase, PointerEvent, Shape, TextEdit, Tx, canvas_with, col, el, row, text, text_input,
};

use crate::host::{BrowserHost, BrowserPanelCommand, BrowserUiState};

/// The editor's region (`<section aria-label="Annotate browser">`).
pub const ANNOTATION_EDITOR_KEY: &str = "browser-annotation";
/// The marking canvas.
pub const ANNOTATION_CANVAS_KEY: &str = "browser-annotation-canvas";
/// The comment field.
pub const ANNOTATION_COMMENT_KEY: &str = "browser-annotation-comment";
/// The first mode button, focused when the editor opens.
pub const ANNOTATION_FIRST_CONTROL_KEY: &str = "browser-annotation-mode-element";
/// `scheduleBrowserAnnotationPreview`'s debounce.
pub const ANNOTATION_PREVIEW_DELAY_MS: i64 = 180;

/// `mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnnotationMode {
    /// Toggle elements.
    #[default]
    Element,
    /// Drag rectangles.
    Region,
    /// Freehand.
    Draw,
    /// Remove marks.
    Erase,
}

/// The style properties `BrowserAnnotationStyles` edits through a text field, with the unit
/// fields (`px`) flagged.
const STYLE_FIELDS: &[(&str, &str, &str, bool)] = &[
    ("Font", "font-family", "Current font", false),
    ("Font size", "font-size", "16", true),
    ("Font weight", "font-weight", "400", false),
    ("Line height", "line-height", "normal / 1.4", false),
    ("Text color value", "color", "CSS color", false),
    ("Background value", "background-color", "CSS color", false),
    ("Radius", "border-radius", "0", true),
    ("Border color value", "border-color", "CSS color", false),
    ("Border width", "border-width", "0", true),
    ("Padding", "padding", "0 0 0 0", false),
    ("Margin", "margin", "0 0 0 0", false),
    ("Gap", "gap", "0px", false),
];

/// Editor state (`useState`s of `BrowserAnnotationEditor` and `BrowserAnnotationStyles`).
#[derive(Debug, Clone)]
pub struct AnnotationEditor {
    /// The annotated tab.
    pub tab_id: String,
    /// The frame and elements captured when the pick landed (updated by previews).
    pub snapshot: BrowserSnapshot,
    /// The picker's sanitized result.
    pub initial: BrowserAnnotation,
    /// The page's selected text at pick time.
    pub selected_text: Option<String>,
    /// The decoded frame.
    pub image: Option<rune::Image>,
    /// Active tool.
    pub mode: AnnotationMode,
    /// Selected elements, in order.
    pub elements: Vec<BrowserElement>,
    /// Drawn regions (image pixels).
    pub regions: Vec<BrowserBounds>,
    /// Drawings (image pixels).
    pub strokes: Vec<Vec<(f64, f64)>>,
    /// Comment.
    pub comment: TextEdit,
    /// Suggested styles per element ref.
    pub styles: BTreeMap<String, BTreeMap<String, String>>,
    /// The page's reported style diffs for the last completed preview.
    pub element_style_changes: Option<Vec<ElementStyleChange>>,
    /// A preview is scheduled or running.
    pub preview_pending: bool,
    /// The last preview failed.
    pub preview_error: bool,
    /// `completedPreviewRef`: the preview key the page last confirmed.
    pub completed_preview: String,
    /// The preview key last scheduled (the effect's `[previewKey, previewRetry]` deps); `None`
    /// schedules again (mount and Retry).
    pub preview_requested: Option<String>,
    /// Hovered element (Element mode).
    pub hovered: Option<BrowserElement>,
    /// Region being dragged.
    pub draft_region: Option<BrowserBounds>,
    /// Press point of the current gesture (image pixels).
    pub start: Option<(f64, f64)>,
    /// Submission running (`pending`).
    pub pending: bool,
    /// The section's height as last laid out: what is under the canvas takes 45% of it at most.
    pub section_height: f32,
    /// "Select an element by name" disclosure open.
    pub pick_by_name_open: bool,
    /// "Suggested style changes" disclosure open.
    pub styles_open: bool,
    /// `selectedRef` of the styles panel.
    pub style_ref: String,
    /// `ratioLocked`.
    pub ratio_locked: bool,
    /// Style text fields of the styled element, by property.
    pub style_edits: BTreeMap<&'static str, TextEdit>,
    /// The element and value map the style fields were last filled from.
    pub style_edits_synced: Option<(String, BTreeMap<String, String>)>,
}

impl AnnotationEditor {
    /// Opens the editor on a pick (`setAnnotation({ tabId, initial, snapshot })`).
    pub fn new(
        tab_id: String,
        snapshot: BrowserSnapshot,
        initial: BrowserAnnotation,
        selected_text: Option<String>,
        image: Option<rune::Image>,
    ) -> Self {
        let mut editor = Self {
            tab_id,
            elements: initial.elements.clone(),
            regions: initial.regions.clone(),
            strokes: initial.strokes.clone(),
            comment: TextEdit::new(&initial.comment),
            snapshot,
            initial,
            selected_text: selected_text.filter(|s| !s.is_empty()),
            image,
            mode: AnnotationMode::Element,
            styles: BTreeMap::new(),
            element_style_changes: None,
            preview_pending: false,
            preview_error: false,
            completed_preview: "[]".to_owned(),
            preview_requested: None,
            hovered: None,
            draft_region: None,
            start: None,
            pending: false,
            section_height: 0.0,
            pick_by_name_open: false,
            styles_open: false,
            style_ref: String::new(),
            ratio_locked: true,
            style_edits: BTreeMap::new(),
            style_edits_synced: None,
        };
        // The style fields show the picked element's values from the first frame, as React's
        // inputs read `styles` while rendering.
        editor.sync_style_fields();
        editor
    }

    /// `image?.width ?? snapshot.tab.viewport.width` (and height).
    pub fn image_size(&self) -> (f64, f64) {
        let image = self.snapshot.image.as_ref().or(self.initial.image.as_ref());
        image.map_or((f64::from(self.snapshot.tab.viewport.width), f64::from(self.snapshot.tab.viewport.height)), |i| {
            (f64::from(i.width), f64::from(i.height))
        })
    }

    /// `selectedElements`: each selected element refreshed from the latest snapshot.
    pub fn selected_elements(&self) -> Vec<BrowserElement> {
        self.elements
            .iter()
            .map(|element| match self.snapshot.elements.iter().find(|c| c.selector == element.selector) {
                Some(updated) => {
                    let mut attributes = element.attributes.clone().unwrap_or_default();
                    attributes.extend(updated.attributes.clone().unwrap_or_default());
                    BrowserElement {
                        ref_id: element.ref_id.clone(),
                        attributes: Some(attributes),
                        source: updated.source.clone().filter(|s| !s.is_empty()).or_else(|| element.source.clone()),
                        ..updated.clone()
                    }
                }
                None => element.clone(),
            })
            .collect()
    }

    /// `browserAnnotationStylePreview(selectedElements, styles)`.
    pub fn style_preview(&self) -> Vec<BrowserStylePreview> {
        browser_annotation_style_preview(&self.selected_elements(), &self.styles)
    }

    /// `previewKey`.
    pub fn preview_key(&self) -> String {
        format!("{:?}", self.style_preview())
    }

    fn element_at(&self, (x, y): (f64, f64)) -> Option<BrowserElement> {
        let (w, h) = self.image_size();
        let vx = x * f64::from(self.snapshot.tab.viewport.width) / w.max(1.0);
        let vy = y * f64::from(self.snapshot.tab.viewport.height) / h.max(1.0);
        browser_element_at_point(&self.snapshot.elements, vx, vy).cloned()
    }

    /// `removeElement`.
    pub fn remove_element(&mut self, ref_id: &str) {
        self.elements.retain(|e| e.ref_id != ref_id);
        self.styles.remove(ref_id);
    }

    /// `toggleElement`.
    pub fn toggle_element(&mut self, element: BrowserElement) {
        match self.elements.iter().find(|e| e.ref_id == element.ref_id || e.selector == element.selector) {
            Some(existing) => {
                let r = existing.ref_id.clone();
                self.remove_element(&r);
            }
            None => self.elements.push(element),
        }
    }

    /// The Select-by-name choice: adds an element not already selected.
    pub fn add_by_name(&mut self, ref_id: &str) {
        if let Some(element) = self.snapshot.elements.iter().find(|e| e.ref_id == ref_id).cloned()
            && !self.elements.iter().any(|e| e.selector == element.selector)
        {
            self.elements.push(element);
        }
    }

    /// `erase`.
    pub fn erase(&mut self, point: (f64, f64)) {
        let mut snapshot = self.snapshot.clone();
        if snapshot.image.is_none() {
            snapshot.image = self.initial.image.clone();
        }
        let marks = AnnotationMarks {
            elements: self.selected_elements(),
            regions: self.regions.clone(),
            strokes: self.strokes.clone(),
        };
        let next = erase_browser_annotation_at_point(&marks, point, &snapshot);
        let retained: Vec<String> = next.elements.iter().map(|e| e.ref_id.clone()).collect();
        self.elements.retain(|e| retained.contains(&e.ref_id));
        self.regions = next.regions;
        self.strokes = next.strokes;
        self.styles.retain(|k, _| retained.contains(k));
    }

    /// The canvas' `onPointerDown`, at image pixels.
    pub fn pointer_down(&mut self, point: (f64, f64)) {
        if self.pending {
            return;
        }
        self.start = Some(point);
        match self.mode {
            AnnotationMode::Element => {
                if let Some(element) = self.element_at(point) {
                    self.toggle_element(element);
                }
            }
            AnnotationMode::Draw => self.strokes.push(vec![point]),
            AnnotationMode::Erase => self.erase(point),
            AnnotationMode::Region => {}
        }
    }

    /// The canvas' `onPointerMove`, at image pixels.
    pub fn pointer_move(&mut self, point: (f64, f64)) {
        if self.pending {
            return;
        }
        if self.mode == AnnotationMode::Element {
            self.hovered = self.element_at(point);
        }
        let Some(start) = self.start else { return };
        match self.mode {
            AnnotationMode::Region => self.draft_region = Some(browser_annotation_region(start, point)),
            AnnotationMode::Draw => {
                if let Some(stroke) = self.strokes.last_mut() {
                    stroke.push(point);
                }
            }
            AnnotationMode::Erase => self.erase(point),
            AnnotationMode::Element => {}
        }
    }

    /// `finish` (`onPointerUp`).
    pub fn pointer_up(&mut self, point: (f64, f64)) {
        let Some(start) = self.start.take() else { return };
        if self.mode == AnnotationMode::Region {
            let region = browser_annotation_region(start, point);
            if region.width >= 2.0 && region.height >= 2.0 {
                self.regions.push(region);
            }
            self.draft_region = None;
        }
    }

    /// "Undo annotation".
    pub fn undo(&mut self) {
        if self.mode == AnnotationMode::Draw && !self.strokes.is_empty() {
            self.strokes.pop();
        } else if self.mode == AnnotationMode::Region && !self.regions.is_empty() {
            self.regions.pop();
        } else if let Some(last) = self.elements.last().map(|e| e.ref_id.clone()) {
            self.remove_element(&last);
        } else if !self.strokes.is_empty() {
            self.strokes.pop();
        } else {
            self.regions.pop();
        }
    }

    /// Whether anything is marked (Undo's enabled state).
    pub fn has_marks(&self) -> bool {
        !self.elements.is_empty() || !self.regions.is_empty() || !self.strokes.is_empty()
    }

    /// `previewReady`.
    pub fn preview_ready(&self) -> bool {
        !self.preview_pending && !self.preview_error && self.preview_key() == self.completed_preview
    }

    /// `canSubmit`.
    pub fn can_submit(&self) -> bool {
        !self.pending && self.preview_ready() && (self.has_marks() || !self.comment.text.trim().is_empty())
    }

    /// `submit`'s value: `{ ...initial, url, elements: selectedElements, regions, strokes, comment,
    /// elementStyleChanges, image }`.
    pub fn submission(&self) -> (BrowserAnnotation, Option<Vec<ElementStyleChange>>) {
        let annotation = BrowserAnnotation {
            url: self.snapshot.tab.url.clone(),
            comment: self.comment.text.clone(),
            image: self.snapshot.image.clone().or_else(|| self.initial.image.clone()),
            image_bounds: None,
            elements: self.selected_elements(),
            regions: self.regions.clone(),
            strokes: self.strokes.clone(),
        };
        (annotation, self.element_style_changes.clone())
    }

    /// The styles panel's element (`selected`): the chosen ref, else the first.
    pub fn styled_element(&self) -> Option<BrowserElement> {
        let selected = self.selected_elements();
        selected.iter().find(|e| e.ref_id == self.style_ref).or_else(|| selected.first()).cloned()
    }

    /// `value(property)`: the change, else the page's computed value.
    fn style_value(&self, element: &BrowserElement, property: &str) -> String {
        self.styles
            .get(&element.ref_id)
            .and_then(|c| c.get(property))
            .cloned()
            .or_else(|| element.attributes.as_ref().and_then(|a| a.get(&format!("style:{property}"))).cloned())
            .unwrap_or_default()
    }

    /// Fills the style fields from the styled element when it or its changes moved under them
    /// (the controlled inputs' `value`).
    pub fn sync_style_fields(&mut self) {
        let Some(element) = self.styled_element() else {
            self.style_edits.clear();
            self.style_edits_synced = None;
            return;
        };
        let changes = self.styles.get(&element.ref_id).cloned().unwrap_or_default();
        if self.style_edits_synced.as_ref().is_some_and(|(r, c)| *r == element.ref_id && *c == changes) {
            return;
        }
        let mut edits = BTreeMap::new();
        for (_, property, _, unit) in STYLE_FIELDS {
            let value = self.style_value(&element, property);
            let shown = if *unit { value.strip_suffix("px").unwrap_or(&value).to_owned() } else { value };
            edits.insert(*property, TextEdit::new(&shown));
        }
        edits.insert("opacity", TextEdit::new(self.style_value(&element, "opacity")));
        for dimension in ["width", "height"] {
            let current =
                changes.get(dimension).map(|v| v.strip_suffix("px").unwrap_or(v).to_owned()).unwrap_or_default();
            edits.insert(dimension, TextEdit::new(&current));
        }
        self.style_edits = edits;
        self.style_edits_synced = Some((element.ref_id.clone(), changes));
    }

    /// Applies typed style fields to `styles` (each `Input`'s `onChange`): unit fields gain
    /// `px` (a border width also sets `border-style: solid`), an emptied field removes its
    /// change, and Width/Height follow the aspect lock. Returns whether anything changed.
    pub fn apply_style_fields(&mut self) -> bool {
        let Some(element) = self.styled_element() else { return false };
        let Some((synced_ref, _)) = self.style_edits_synced.clone() else { return false };
        if synced_ref != element.ref_id {
            return false;
        }
        let before = self.styles.get(&element.ref_id).cloned().unwrap_or_default();
        let mut changes = before.clone();
        for (_, property, _, unit) in STYLE_FIELDS {
            let Some(edit) = self.style_edits.get(property) else { continue };
            let typed = edit.text.clone();
            let shown_before = {
                let v = self.style_value(&element, property);
                if *unit { v.strip_suffix("px").unwrap_or(&v).to_owned() } else { v }
            };
            if typed == shown_before {
                continue;
            }
            if *unit {
                if typed.trim().is_empty() {
                    changes.remove(*property);
                } else {
                    changes.insert((*property).to_owned(), format!("{typed}px"));
                    if *property == "border-width" {
                        changes.insert("border-style".to_owned(), "solid".to_owned());
                    }
                }
            } else if typed.is_empty() {
                changes.remove(*property);
            } else {
                changes.insert((*property).to_owned(), typed);
            }
        }
        for (dimension, axis) in [("width", AnnotationDimension::Width), ("height", AnnotationDimension::Height)] {
            let Some(edit) = self.style_edits.get(dimension) else { continue };
            let shown = before.get(dimension).map(|v| v.strip_suffix("px").unwrap_or(v).to_owned()).unwrap_or_default();
            if edit.text == shown {
                continue;
            }
            if edit.text.is_empty() {
                changes.remove(dimension);
            } else {
                let ratio = self.ratio_locked.then(|| element.bounds.width / element.bounds.height.max(1.0));
                changes.extend(browser_annotation_dimension_styles(axis, &edit.text, ratio));
            }
        }
        if changes == before {
            return false;
        }
        // The fields already show what was typed: only record the new values under them, so
        // the caret stays where it is.
        self.style_edits_synced = Some((element.ref_id.clone(), changes.clone()));
        if changes.is_empty() {
            self.styles.remove(&element.ref_id);
        } else {
            self.styles.insert(element.ref_id.clone(), changes);
        }
        true
    }

    /// The Opacity slider's `onValueChange`.
    pub fn set_opacity(&mut self, value: f64) {
        if let Some(element) = self.styled_element() {
            self.styles.entry(element.ref_id).or_default().insert("opacity".to_owned(), js_number(value));
        }
    }

    /// "Remove {property} change".
    pub fn remove_style(&mut self, property: &str) {
        if let Some(element) = self.styled_element()
            && let Some(changes) = self.styles.get_mut(&element.ref_id)
        {
            changes.remove(property);
            if changes.is_empty() {
                self.styles.remove(&element.ref_id);
            }
        }
    }
}

fn js_number(value: f64) -> String {
    let rounded = (value * 100.0).round() / 100.0;
    if rounded.fract() == 0.0 { format!("{}", rounded as i64) } else { format!("{rounded}") }
}

fn editor_mut<H: BrowserHost>(h: &mut H) -> Option<&mut AnnotationEditor> {
    h.browser_ui_mut().annotation.as_mut()
}

/// `<BrowserAnnotationEditor>`.
pub(crate) fn annotation_editor<H: BrowserHost>(
    selects: &mut Selects<'_>,
    editor: &AnnotationEditor,
    p: &Pal,
    t: &Type,
) -> El {
    let reduced = selects.reduced;
    let small = Type { button: t.small, ..*t };
    let mode_button = |key: &str, label: &str, glyph: &'static aiden_icons::Icon, mode: AnnotationMode| {
        let on = editor.mode == mode;
        Button::<H>::new(key, label)
            .variant(if on { Variant::Muted } else { Variant::Transparent })
            .size(Size::Small)
            .icon(glyph)
            .pressed(on)
            .reduced(reduced)
            .on_press(move |h: &mut H, _| {
                if let Some(ed) = editor_mut(h) {
                    ed.mode = mode;
                }
            })
            .build(p, &small)
    };
    let toolbar = row()
        .key("browser-annotation-toolbar")
        .w_full()
        .items_center()
        .gap(3.0)
        .px(7.0)
        .py(5.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.separator)
        .child(
            row()
                .key("browser-annotation-modes")
                .role("group")
                .label("Annotation mode")
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(mode_button(
                    ANNOTATION_FIRST_CONTROL_KEY,
                    "Element",
                    &lucide::MOUSE_POINTER_2,
                    AnnotationMode::Element,
                ))
                .child(mode_button("browser-annotation-mode-region", "Region", &lucide::SCAN, AnnotationMode::Region))
                .child(mode_button("browser-annotation-mode-draw", "Draw", &lucide::PENCIL, AnnotationMode::Draw))
                .child(mode_button("browser-annotation-mode-erase", "Erase", &lucide::ERASER, AnnotationMode::Erase)),
        )
        .child(
            Button::<H>::new("browser-annotation-undo", "Undo annotation")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::UNDO_2)
                .icon_only()
                .disabled(!editor.has_marks())
                .reduced(reduced)
                .on_press(|h: &mut H, _| {
                    if let Some(ed) = editor_mut(h) {
                        ed.undo();
                    }
                })
                .build(p, t),
        )
        .child(
            Button::<H>::new("browser-annotation-cancel", "Cancel annotation")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&lucide::X)
                .icon_only()
                .reduced(reduced)
                .on_press(|h: &mut H, tx: &mut Tx| h.on_browser_command(BrowserPanelCommand::AnnotationCancel, tx))
                .build(p, t),
        );

    let canvas = annotation_canvas::<H>(editor, p);
    let composer = annotation_composer::<H>(selects, editor, p, t);

    col()
        .key(ANNOTATION_EDITOR_KEY)
        .role("region")
        .label("Annotate browser")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .fill(p.popover)
        .on_layout_tx(|h: &mut H, [_, _, _, height], tx| match editor_mut(h) {
            Some(ed) if (ed.section_height - height).abs() > 0.5 => ed.section_height = height,
            _ => tx.live_only(),
        })
        // The section's `onKeyDown`: a DOM textarea lets Escape and Mod+Enter bubble to it, while a
        // Rune text field keeps them, so the editor previews them first.
        .on_key_preview(|h: &mut H, ev: &rune::KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape {
                h.on_browser_command(BrowserPanelCommand::AnnotationCancel, tx);
                return true;
            }
            if ev.key == Key::Enter && (ev.mods.cmd || ev.mods.ctrl) {
                h.on_browser_command(BrowserPanelCommand::AnnotationSubmit, tx);
                return true;
            }
            false
        })
        .child(toolbar)
        .child(canvas)
        .child(composer)
}

fn annotation_canvas<H: BrowserHost>(editor: &AnnotationEditor, p: &Pal) -> El {
    let (width, height) = editor.image_size();
    let to_image = move |x: f32, y: f32, w: f32, h: f32| -> (f64, f64) {
        let (w, h) = (f64::from(w.max(1.0)), f64::from(h.max(1.0)));
        ((f64::from(x) * width / w).clamp(0.0, width), (f64::from(y) * height / h).clamp(0.0, height))
    };
    let mut snapshot = editor.snapshot.clone();
    if snapshot.image.is_none() {
        snapshot.image = editor.initial.image.clone();
    }
    let boxes: Vec<BrowserBounds> =
        editor.selected_elements().iter().map(|e| browser_annotation_element_bounds(e, &snapshot, None)).collect();
    let hovered = editor.hovered.as_ref().map(|e| browser_annotation_element_bounds(e, &snapshot, None));
    let mut regions = editor.regions.clone();
    regions.extend(editor.draft_region);
    let strokes = editor.strokes.clone();
    let (ink, ink2, selection, halo) = (p.text, p.text2, p.list_selection, p.popover);
    let overlay = canvas_with(move |[w, h], _| {
        let (sx, sy) = (w / width.max(1.0) as f32, h / height.max(1.0) as f32);
        let r = |b: &BrowserBounds| [b.x as f32 * sx, b.y as f32 * sy, b.width as f32 * sx, b.height as f32 * sy];
        let outline = |s: Shape, [x, y, bw, bh]: [f32; 4], width: f32, color| {
            s.stroke_path(
                &Path::new().polygon(vec![[x, y], [x + bw, y], [x + bw, y + bh], [x, y + bh]]).close(),
                width,
                LineCap::Butt,
                color,
            )
        };
        let mut s = Shape::new();
        if let Some(b) = &hovered {
            // `stroke-dasharray: 4 2` reads as a thin secondary outline.
            s = outline(s, r(b), 1.0, ink2);
        }
        for (index, b) in boxes.iter().enumerate() {
            let rect = r(b);
            s = s.rect(rect, selection);
            s = outline(s, rect, 1.5, ink);
            s = number(s, index + 1, rect[0] + 4.0, rect[1] + 16.0, halo, ink);
        }
        for b in &regions {
            let rect = r(b);
            s = outline(s.rect(rect, selection), rect, 1.5, ink);
        }
        for stroke in &strokes {
            let pts: Vec<[f32; 2]> = stroke.iter().map(|(x, y)| [*x as f32 * sx, *y as f32 * sy]).collect();
            if pts.len() == 1 {
                s = s.line(pts[0], [pts[0][0] + 0.1, pts[0][1]], 2.0, LineCap::Round, ink);
            } else if pts.len() > 1 {
                let mut path = Path::new().move_to(pts[0]);
                for pt in &pts[1..] {
                    path = path.line_to(*pt);
                }
                s = s.stroke_path(&path, 2.0, LineCap::Round, ink);
            }
        }
        s
    })
    .w_full()
    .h_full();

    let mut surface = el()
        .key(ANNOTATION_CANVAS_KEY)
        .role("image")
        .label("Browser page annotation canvas")
        .w_full()
        .aspect_ratio((width / height.max(1.0)) as f32)
        .on_drag(move |h: &mut H, d: &mut Drag, _| {
            let point = to_image(d.x, d.y, d.w, d.h);
            if let Some(ed) = editor_mut(h) {
                match d.phase {
                    Phase::Down => ed.pointer_down(point),
                    Phase::Move => ed.pointer_move(point),
                    Phase::Up => ed.pointer_up(point),
                }
            }
        })
        .on_pointer_move_local(move |h: &mut H, e: PointerEvent, tx| {
            let point = to_image(e.x, e.y, e.w, e.h);
            if let Some(ed) = editor_mut(h)
                && ed.start.is_none()
                && ed.mode == AnnotationMode::Element
            {
                ed.pointer_move(point);
            }
            tx.live_only();
        });
    if let Some(image) = &editor.image {
        surface = surface.pixels(image.pixels());
    }
    col()
        .key("browser-annotation-canvas-well")
        .w_full()
        .h(0.0)
        .grow(1.0)
        .min_h(100.0)
        .fill(p.well)
        .scroll(rune::ScrollSpec::default())
        .child(surface.child(overlay))
}

/// `.browser-annotation-number`: the index at 14px bold, haloed like the captured image.
fn number(s: Shape, n: usize, x: f32, baseline: f32, halo: rune::Color, ink: rune::Color) -> Shape {
    const ROWS: [[u8; 7]; 10] = [
        [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
        [0b11111, 0b00010, 0b00100, 0b00010, 0b00001, 0b10001, 0b01110],
        [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
    ];
    const CELL: f32 = 10.0 / 7.0;
    let mut s = s;
    let mut left = x;
    for ch in n.to_string().chars() {
        let Some(rows) = ch.to_digit(10).map(|d| ROWS[d as usize]) else { continue };
        for (pass, grow, color) in [(0, 1.5, halo), (1, 0.0, ink)] {
            let _ = pass;
            for (row_index, bits) in rows.iter().enumerate() {
                for col_index in 0..5u8 {
                    if bits & (0b10000 >> col_index) != 0 {
                        let cx = left + f32::from(col_index) * CELL * 1.2;
                        let cy = baseline - 7.0 * CELL + row_index as f32 * CELL;
                        s = s.rect([cx - grow, cy - grow, CELL * 1.2 + 2.0 * grow, CELL + 2.0 * grow], color);
                    }
                }
            }
        }
        left += 5.0 * CELL * 1.2 + 2.0;
    }
    s
}

fn disclosure<H: BrowserHost>(
    key: &str,
    summary: &str,
    open: bool,
    toggle: fn(&mut AnnotationEditor),
    reduced: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let small = Type { button: t.small, ..*t };
    let summary = Button::<H>::new(key, summary)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .padding(4.0)
        .icon(if open { &lucide::CHEVRON_DOWN } else { &lucide::CHEVRON_RIGHT })
        .tint(p.text2)
        .expanded(open)
        .reduced(reduced)
        .on_press(move |h: &mut H, _| {
            if let Some(ed) = editor_mut(h) {
                toggle(ed);
            }
        })
        .build(p, &small);
    // At the left like a `<summary>`, not stretched and centred.
    row().child(summary)
}

fn annotation_composer<H: BrowserHost>(selects: &mut Selects<'_>, editor: &AnnotationEditor, p: &Pal, t: &Type) -> El {
    let reduced = selects.reduced;
    let mut composer = col()
        .key("browser-annotation-composer")
        .w_full()
        .gap(8.0)
        .padding(10.0)
        .max_h(if editor.section_height > 0.0 { editor.section_height * 0.45 } else { f32::INFINITY })
        .scroll(rune::ScrollSpec::default())
        .border_sides([1.0, 0.0, 0.0, 0.0], p.separator);
    if let Some(selected) = &editor.selected_text {
        composer = composer.child(
            el().key("browser-annotation-selected-text")
                .w_full()
                .max_h(100.0)
                .scroll(rune::ScrollSpec::default())
                .padding(8.0)
                .radius(8.0)
                .fill(p.well)
                .child(text(selected.clone()).font(t.small).color(p.text2).wrap()),
        );
    }
    if !editor.elements.is_empty() {
        let mut list =
            col().key("browser-annotation-elements").role("list").label("Selected elements").w_full().gap(4.0);
        for (index, element) in editor.elements.iter().enumerate() {
            let name = if element.text.is_empty() { element.tag.clone() } else { element.text.clone() };
            // A page without React's own hints has an empty list for its source: its selector says more.
            let source = element.source.as_deref().filter(|source| *source != "[]");
            let code = source.unwrap_or(&element.selector).to_owned();
            let ref_id = element.ref_id.clone();
            list = list.child(
                row()
                    .key(format!("browser-annotation-element-{}", element.ref_id))
                    .role("listitem")
                    .w_full()
                    .items_center()
                    .gap(6.0)
                    .px(7.0)
                    .py(5.0)
                    .radius(8.0)
                    .fill(p.well)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(text(format!("{}. {name}", index + 1)).font(t.small).color(p.text).truncate())
                            .child(text(code).font(t.mini.mono()).color(p.text3).truncate()),
                    )
                    .child(
                        Button::<H>::new(
                            format!("browser-annotation-remove-{}", element.ref_id),
                            format!("Remove {name}"),
                        )
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&lucide::X)
                        .icon_only()
                        .reduced(reduced)
                        .on_press(move |h: &mut H, _| {
                            if let Some(ed) = editor_mut(h) {
                                ed.remove_element(&ref_id);
                            }
                        })
                        .build(p, t),
                    ),
            );
        }
        composer = composer.child(list);
    }

    // "Select an element by name".
    let mut by_name = col().key("browser-annotation-by-name").w_full().child(disclosure::<H>(
        "browser-annotation-by-name-toggle",
        "Select an element by name",
        editor.pick_by_name_open,
        |ed| ed.pick_by_name_open = !ed.pick_by_name_open,
        reduced,
        p,
        t,
    ));
    if editor.pick_by_name_open {
        let options = editor.snapshot.elements.iter().map(|element| {
            let name = if element.text.is_empty() { &element.selector } else { &element.text };
            (element.ref_id.clone(), format!("{}: {name}", element.tag))
        });
        let choose = select_field::<H>(
            selects,
            ("browser-annotation-by-name-select", "Element to annotate"),
            // Nothing is chosen: an element that is picked joins the list above.
            "Choose an element…",
            options.collect(),
            |ed, ref_id| ed.add_by_name(ref_id),
            p,
            t,
        );
        by_name = by_name.child(choose.w_full());
    }
    composer = composer.child(by_name);

    if let Some(styles) = annotation_styles::<H>(selects, editor, p, t) {
        composer = composer.child(styles);
    }

    if editor.preview_pending {
        composer = composer.child(text("Updating style preview…").font(t.small).color(p.text2).role("status"));
    } else if editor.preview_error {
        composer = composer.child(
            row()
                .key("browser-annotation-preview-error")
                .role("alert")
                .items_center()
                .gap(8.0)
                .child(text("The style preview could not be updated.").font(t.small).color(p.text))
                .child(
                    Button::<H>::new("browser-annotation-preview-retry", "Retry")
                        .size(Size::Small)
                        .reduced(reduced)
                        .on_press(|h: &mut H, tx: &mut Tx| {
                            h.on_browser_command(BrowserPanelCommand::AnnotationPreviewRetry, tx)
                        })
                        .build(p, t),
                ),
        );
    }

    composer = composer.child(
        aiden_ui::components::field::textarea::<H>(
            ANNOTATION_COMMENT_KEY,
            "Annotation comment",
            &editor.comment,
            |h: &mut H| {
                let ui = h.browser_ui_mut();
                match ui.annotation {
                    Some(ref mut editor) => &mut editor.comment,
                    None => &mut ui.address,
                }
            },
            "What would you like Aiden to change?",
            (false, editor.pending),
            aiden_ui::components::field::Density::Default,
            aiden_ui::components::field::Focus { focused: false, set: |_: &mut H, _| {} },
            p,
            t,
        )
        .min_h(52.0),
    );

    let counts = format!(
        "{} elements · {} regions · {} drawings",
        editor.elements.len(),
        editor.regions.len(),
        editor.strokes.len()
    );
    composer.child(
        row()
            .key("browser-annotation-footer")
            .w_full()
            .items_center()
            .justify_between()
            .gap(8.0)
            .child(text(counts).font(t.small).color(p.text2))
            .child(
                Button::<H>::new("browser-annotation-submit", if editor.pending { "Adding…" } else { "Add to chat" })
                    .size(Size::Small)
                    .disabled(!editor.can_submit())
                    .reduced(reduced)
                    .on_press(|h: &mut H, tx: &mut Tx| h.on_browser_command(BrowserPanelCommand::AnnotationSubmit, tx))
                    .build(p, t),
            ),
    )
}

fn style_field<H: BrowserHost>(
    editor: &AnnotationEditor,
    label: &str,
    property: &'static str,
    placeholder: &str,
    p: &Pal,
    t: &Type,
) -> El {
    let Some(edit) = editor.style_edits.get(property) else { return el() };
    let input = text_input(edit, t.small)
        .key(format!("browser-annotation-style-{property}"))
        .role("textbox")
        .label(label.to_owned())
        .single_line()
        .placeholder(placeholder.to_owned(), p.text3)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .min_w(0.0)
        .h(28.0)
        .px(8.0)
        .py(5.0)
        .radius(RADII.control)
        .fill(p.input)
        .border(1.0, p.border_field)
        .on_edit(move |h: &mut H| {
            let ui = h.browser_ui_mut();
            match ui.annotation.as_mut().and_then(|ed| ed.style_edits.get_mut(property)) {
                Some(edit) => edit,
                None => &mut ui.address,
            }
        });
    let row = style_row(label.trim_end_matches(" value").trim_start_matches("Element "), property, p, t);
    // Beside a colour's text, the colour it is now.
    let color = property.ends_with("color").then(|| {
        let [r, g, b, a] = parse_css_color(&edit.text).unwrap_or_default();
        let shown = rune::hex(&format!("#{r:02x}{g:02x}{b:02x}{a:02x}")).unwrap_or(p.input);
        el().key(format!("browser-annotation-swatch-{property}"))
            .size(26.0, 26.0)
            .radius(RADII.control)
            .border(1.0, p.border_field)
            .fill(shown)
            .a11y_hidden()
    });
    row.children(color).child(input)
}

/// `.browser-annotation-style-field`: a 90 px name, then its control.
fn style_row(name: &str, property: &str, p: &Pal, t: &Type) -> El {
    row()
        .key(format!("browser-annotation-style-field-{property}"))
        .w_full()
        .items_center()
        .gap(8.0)
        .min_h(28.0)
        .child(text(name.to_owned()).font(t.small).color(p.text2).w(90.0))
}

/// The value of the font select's "Current font" (`CURRENT_FONT_VALUE`): no change of the font.
const CURRENT_FONT: &str = "__current__";

/// What the editor's selects share: which one is open, and where its list goes.
pub(crate) struct Selects<'a> {
    pub(crate) ui: &'a BrowserUiState,
    pub(crate) popups: &'a mut Vec<El>,
    pub(crate) reduced: bool,
}

/// One of the editor's selects; `choose` gets the picked value.
fn select_field<H: BrowserHost>(
    selects: &mut Selects<'_>,
    (key, name): (&'static str, &str),
    value: &str,
    options: Vec<crate::settings::SelectOption>,
    choose: impl Fn(&mut AnnotationEditor, &str) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    crate::settings::browser_select::<H>(
        selects.ui,
        selects.popups,
        key,
        name,
        (192.0, SelectSize::Default),
        value,
        options,
        move |h: &mut H, value: &str, _| {
            if let Some(ed) = editor_mut(h) {
                choose(ed, value);
            }
        },
        &Motion::new(selects.reduced),
        p,
        t,
    )
}

/// A style that is one of a few values. The choice goes the way of a typed one: the field's text
/// becomes the change.
fn style_select<H: BrowserHost>(
    selects: &mut Selects<'_>,
    (name, property): (&'static str, &'static str),
    value: &str,
    options: Vec<crate::settings::SelectOption>,
    p: &Pal,
    t: &Type,
) -> El {
    let key = if property == "font-family" { "browser-annotation-font" } else { "browser-annotation-weight" };
    let choose = move |ed: &mut AnnotationEditor, value: &str| {
        let value = if value == CURRENT_FONT { "" } else { value };
        ed.style_edits.insert(property, TextEdit::new(value));
    };
    let select = select_field::<H>(selects, (key, name), value, options, choose, p, t);
    style_row(name, property, p, t).child(select.w(0.0).grow(1.0))
}

/// `<BrowserAnnotationStyles>`: `null` with no selected element.
fn annotation_styles<H: BrowserHost>(
    selects: &mut Selects<'_>,
    editor: &AnnotationEditor,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let reduced = selects.reduced;
    let selected = editor.styled_element()?;
    let mut details = col().key("browser-annotation-styles").w_full().child(disclosure::<H>(
        "browser-annotation-styles-toggle",
        "Suggested style changes",
        editor.styles_open,
        |ed| {
            ed.styles_open = !ed.styles_open;
            ed.sync_style_fields();
        },
        reduced,
        p,
        t,
    ));
    if !editor.styles_open {
        return Some(details);
    }
    let elements = editor.selected_elements();
    let options = elements.iter().enumerate().map(|(index, element)| {
        let name = if element.text.is_empty() { &element.tag } else { &element.text };
        (element.ref_id.clone(), format!("{}. {name}", index + 1))
    });
    let chooser = select_field::<H>(
        selects,
        ("browser-annotation-style-element", "Element to style"),
        &selected.ref_id,
        options.collect(),
        |ed, ref_id| ed.style_ref = ref_id.to_owned(),
        p,
        t,
    )
    .w(192.0);
    let font = editor.style_value(&selected, "font-family");
    let mut fonts = vec![(CURRENT_FONT.to_owned(), "Current font".to_owned())];
    fonts.extend(["inherit", "system-ui", "sans-serif", "serif", "monospace"].map(|f| (f.to_owned(), f.to_owned())));
    let fonts = style_select::<H>(
        selects,
        ("Font", "font-family"),
        if font.is_empty() { CURRENT_FONT } else { &font },
        fonts,
        p,
        t,
    );
    let weight = editor.style_value(&selected, "font-weight");
    let weights = style_select::<H>(
        selects,
        ("Font weight", "font-weight"),
        if weight.is_empty() { "400" } else { &weight },
        [300, 400, 500, 600, 700, 800, 900].map(|w| (w.to_string(), w.to_string())).to_vec(),
        p,
        t,
    );
    let heading = |s: &str| text(s.to_owned()).font(t.small_strong).color(p.text);
    let field = |label: &str| match STYLE_FIELDS.iter().find(|f| f.0 == label) {
        Some(&(_, property, placeholder, _)) => style_field::<H>(editor, label, property, placeholder, p, t),
        None => rune::el(),
    };
    let opacity = editor.style_value(&selected, "opacity");
    let opacity = if opacity.is_empty() { 1.0 } else { opacity.parse::<f64>().unwrap_or(1.0) };
    let ratio_locked = editor.ratio_locked;
    let mut body = col()
        .key("browser-annotation-styles-body")
        .w_full()
        .gap(12.0)
        .mt(8.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(text("Style element").font(t.small).color(p.text2))
                .child(chooser),
        )
        .child(
            col()
                .role("group")
                .label("Text styles")
                .w_full()
                .gap(6.0)
                .child(heading("Text"))
                .child(fonts)
                .child(field("Font size"))
                .child(weights)
                .child(field("Line height")),
        )
        .child(
            col()
                .role("group")
                .label("Color styles")
                .w_full()
                .gap(6.0)
                .child(heading("Colors"))
                .child(field("Text color value"))
                .child(field("Background value"))
                .child(slider::<H>(
                    "browser-annotation-opacity",
                    "Opacity",
                    opacity,
                    (0.0, 1.0, 0.05),
                    Some(&format!("{}%", (opacity * 100.0).round() as i64)),
                    editor.pending,
                    |h: &mut H, v| {
                        if let Some(ed) = editor_mut(h) {
                            ed.set_opacity(v);
                        }
                    },
                    p,
                    t,
                )),
        )
        .child(
            col()
                .role("group")
                .label("Border styles")
                .w_full()
                .gap(6.0)
                .child(heading("Borders"))
                .child(field("Radius"))
                .child(field("Border color value"))
                .child(field("Border width")),
        )
        .child(
            col()
                .role("group")
                .label("Sizing styles")
                .w_full()
                .gap(6.0)
                .child(
                    row().w_full().items_center().justify_between().child(heading("Sizing")).child(
                        Button::<H>::new(
                            "browser-annotation-ratio",
                            if ratio_locked { "Unlock element aspect ratio" } else { "Lock element aspect ratio" },
                        )
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(if ratio_locked { &lucide::LINK_2 } else { &lucide::UNLINK_2 })
                        .icon_only()
                        .pressed(ratio_locked)
                        .reduced(reduced)
                        .on_press(|h: &mut H, _| {
                            if let Some(ed) = editor_mut(h) {
                                ed.ratio_locked = !ed.ratio_locked;
                            }
                        })
                        .build(p, t),
                    ),
                )
                .child(style_field::<H>(
                    editor,
                    "Element width",
                    "width",
                    &format!("{}", selected.bounds.width.round() as i64),
                    p,
                    t,
                ))
                .child(style_field::<H>(
                    editor,
                    "Element height",
                    "height",
                    &format!("{}", selected.bounds.height.round() as i64),
                    p,
                    t,
                ))
                .child(field("Padding"))
                .child(field("Margin"))
                .child(field("Gap")),
        );
    for (property, current) in editor.styles.get(&selected.ref_id).cloned().unwrap_or_default() {
        let prop = property.clone();
        body = body.child(
            row()
                .key(format!("browser-annotation-change-{property}"))
                .w_full()
                .items_center()
                .justify_between()
                .child(text(format!("{property}: {current}")).font(t.code).color(p.text2).truncate())
                .child(
                    Button::<H>::new(
                        format!("browser-annotation-remove-change-{property}"),
                        format!("Remove {property} change"),
                    )
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&lucide::X)
                    .icon_only()
                    .reduced(reduced)
                    .on_press(move |h: &mut H, _| {
                        if let Some(ed) = editor_mut(h) {
                            ed.remove_style(&prop);
                        }
                    })
                    .build(p, t),
                ),
        );
    }
    if editor.pending {
        body = body.disabled(true);
    }
    details = details.child(body);
    Some(details)
}

#[cfg(test)]
mod tests {
    use aiden_browser::types::{BrowserAppearance, BrowserImage, BrowserTab, BrowserViewport, BrowserViewportMode};

    use super::*;

    fn element(ref_id: &str, selector: &str, bounds: [f64; 4]) -> BrowserElement {
        BrowserElement {
            ref_id: ref_id.to_owned(),
            tag: "button".to_owned(),
            role: None,
            text: format!("{ref_id} text"),
            selector: selector.to_owned(),
            bounds: BrowserBounds { x: bounds[0], y: bounds[1], width: bounds[2], height: bounds[3] },
            attributes: Some([("style:font-size".to_owned(), "16px".to_owned())].into_iter().collect()),
            source: None,
        }
    }

    /// A 200×100 page captured at 2× (400×200 pixels) with two elements.
    fn editor() -> AnnotationEditor {
        let snapshot = BrowserSnapshot {
            tab: BrowserTab {
                id: "t".to_owned(),
                workspace_id: String::new(),
                profile_id: String::new(),
                presentation_chat_id: None,
                selected_in_chat: None,
                url: "http://a.test/".to_owned(),
                title: String::new(),
                favicon: None,
                loading: false,
                can_go_back: false,
                can_go_forward: false,
                error: None,
                crashed: false,
                audible: false,
                muted: false,
                viewport: BrowserViewport {
                    mode: BrowserViewportMode::Responsive,
                    width: 200,
                    height: 100,
                    device_name: None,
                    ratio_locked: None,
                },
                appearance: BrowserAppearance::System,
                zoom: 1.0,
                recording: false,
                agent_controlling: false,
                floating: false,
                picture_in_picture: None,
                visible: None,
                grabbing: None,
                held_for_person: None,
            },
            text: String::new(),
            elements: vec![element("e1", "#a", [0.0, 0.0, 50.0, 20.0]), element("e2", "#b", [100.0, 50.0, 40.0, 20.0])],
            diagnostics: vec![],
            console_entries: None,
            network_entries: None,
            action_timeline: None,
            accessibility_tree: None,
            image: Some(BrowserImage {
                data: String::new(),
                mime_type: "image/png".to_owned(),
                width: 400,
                height: 200,
            }),
            image_note: None,
        };
        let initial = BrowserAnnotation {
            url: "http://a.test/".to_owned(),
            comment: String::new(),
            image: None,
            image_bounds: None,
            elements: vec![element("pick", "#a", [0.0, 0.0, 50.0, 20.0])],
            regions: vec![],
            strokes: vec![],
        };
        AnnotationEditor::new("t".to_owned(), snapshot, initial, Some("picked".to_owned()), None)
    }

    #[test]
    fn element_mode_toggles_the_element_under_the_pointer_in_image_pixels() {
        let mut ed = editor();
        // (220, 120) in the 2× frame is (110, 60) on the page: #b.
        ed.pointer_down((220.0, 120.0));
        ed.pointer_up((220.0, 120.0));
        assert_eq!(ed.elements.iter().map(|e| e.selector.as_str()).collect::<Vec<_>>(), ["#a", "#b"]);
        // The pick is #a under another ref: matching by selector toggles it off.
        ed.pointer_down((10.0, 10.0));
        assert_eq!(ed.elements.iter().map(|e| e.selector.as_str()).collect::<Vec<_>>(), ["#b"]);
    }

    #[test]
    fn a_region_needs_two_pixels_each_way_and_undo_follows_the_mode() {
        let mut ed = editor();
        ed.mode = AnnotationMode::Region;
        ed.pointer_down((10.0, 10.0));
        ed.pointer_move((11.0, 30.0));
        assert!(ed.draft_region.is_some());
        ed.pointer_up((11.0, 30.0));
        assert!(ed.regions.is_empty() && ed.draft_region.is_none());
        ed.pointer_down((10.0, 10.0));
        ed.pointer_up((40.0, 30.0));
        assert_eq!(ed.regions, [BrowserBounds { x: 10.0, y: 10.0, width: 30.0, height: 20.0 }]);
        ed.mode = AnnotationMode::Draw;
        ed.pointer_down((1.0, 1.0));
        ed.pointer_move((5.0, 5.0));
        ed.pointer_up((5.0, 5.0));
        assert_eq!(ed.strokes, [vec![(1.0, 1.0), (5.0, 5.0)]]);
        ed.undo();
        assert!(ed.strokes.is_empty());
        ed.mode = AnnotationMode::Element;
        ed.undo();
        assert!(ed.elements.is_empty(), "Element mode undoes the last element first");
        assert_eq!(ed.regions.len(), 1);
        ed.undo();
        assert!(!ed.has_marks());
    }

    #[test]
    fn typed_style_fields_become_px_changes_and_an_emptied_field_removes_its_change() {
        let mut ed = editor();
        ed.sync_style_fields();
        assert_eq!(ed.style_edits["font-size"].text, "16", "the computed value shows without px");
        ed.style_edits.insert("font-size", TextEdit::new("18"));
        ed.style_edits.insert("border-width", TextEdit::new("2"));
        assert!(ed.apply_style_fields());
        let changes = &ed.styles["pick"];
        assert_eq!(changes["font-size"], "18px");
        assert_eq!(changes["border-width"], "2px");
        assert_eq!(changes["border-style"], "solid");
        // Nothing moved: the fields are not refilled, so the caret stays.
        ed.sync_style_fields();
        assert_eq!(ed.style_edits["font-size"].text, "18");
        ed.style_edits.insert("font-size", TextEdit::new(""));
        assert!(ed.apply_style_fields());
        assert!(!ed.styles["pick"].contains_key("font-size"));
    }

    #[test]
    fn a_locked_width_also_sets_the_height_from_the_element_ratio() {
        let mut ed = editor();
        ed.sync_style_fields();
        ed.style_edits.insert("width", TextEdit::new("100"));
        assert!(ed.apply_style_fields());
        assert_eq!(ed.styles["pick"]["width"], "100px");
        assert_eq!(ed.styles["pick"]["height"], "40px");
    }

    #[test]
    fn submitting_waits_for_marks_or_a_comment_and_for_the_preview_of_the_current_styles() {
        let mut ed = editor();
        ed.elements.clear();
        assert!(!ed.can_submit(), "nothing to add");
        ed.comment = TextEdit::new("Make it clearer.");
        assert!(ed.can_submit());
        ed.elements.push(element("pick", "#a", [0.0, 0.0, 50.0, 20.0]));
        assert!(!ed.can_submit(), "the new element's preview has not completed");
        ed.completed_preview = ed.preview_key();
        assert!(ed.can_submit());
        ed.preview_pending = true;
        assert!(!ed.can_submit());
        ed.preview_pending = false;
        ed.pending = true;
        assert!(!ed.can_submit(), "a submission is already running");
        ed.pending = false;
        let (annotation, _) = ed.submission();
        assert_eq!(annotation.comment, "Make it clearer.");
        assert_eq!(annotation.image.map(|i| i.width), Some(400), "the captured frame travels with it");
    }
}
