//! Real Rune UI views for Design Inspect (`design-inspect.tsx`) and Kept Measures
//! (`kept-measures.tsx`), styled exclusively with `aiden-ui` / `aiden-theme` tokens.

use aiden_ui::ShapeExt as _;
use std::collections::BTreeSet;
use std::rc::Rc;

use aiden_design_core::design_tokens::{InspectRow, InspectRowJudgement, off_scale_description};
use aiden_design_core::inspect_values::{DesignGaps, InspectPx, InspectPxOrNormal, InspectStep, to_parent_gaps};
use aiden_design_core::measures::{DesignMeasureState, measure_distances, measure_label};
use aiden_icons::lucide;
use aiden_json::js_number_to_string;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::toast_view;
use aiden_ui::pal::{Tone, to_shadow};
use aiden_ui::typo::TABULAR;
use aiden_ui::{FocusExt, Motion, Pal, Type};
use rune::{Color, El, Key, KeyEvent, LiveRegion, Shadow, TextStyle, Tx, col, el, icon, row, text};

use crate::canvas_core::canvas_focus_requests::{CANVAS_REGION_KEY, FocusNode, FocusTree, canvas_focus_lost};

use super::geometry::{js_round, js_round_i64, signed_px};
use super::kept_measures::{KeptMeasuresState, format_end_name};
use super::state::{CloseReason, DesignInspectState, DesignTool, FocusTarget, NO_ANSWER, NO_SOURCE, inspected_label};

// ── Element keys for Rune layout, focus management, and tests ──

pub use crate::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY as DESIGN_CANVAS_REGION_KEY;
pub const TOOLBAR_SELECT_KEY: &str = "design-toolbar-select";
pub const TOOLBAR_HAND_KEY: &str = "design-toolbar-hand";
pub const TOOLBAR_COMMENT_KEY: &str = "design-toolbar-comment";
pub const TOOLBAR_INSPECT_KEY: &str = "design-toolbar-inspect";
pub const INSPECT_POPOVER_KEY: &str = "design-inspect-popover";
pub const INSPECT_SUMMARY_KEY: &str = "design-inspect-summary";
pub const INSPECT_STATUS_KEY: &str = "design-inspect-status";
pub const INSPECT_OUTLINE_KEY: &str = "design-inspect-outline";
pub const INSPECT_MEASURE_OVERLAY_KEY: &str = "design-inspect-measure";
pub const INSPECT_MEASURE_TINT_KEY: &str = "design-inspect-measure-tint";
pub const INSPECT_BREADCRUMB_KEY: &str = "design-inspect-breadcrumb";
pub const INSPECT_VALUES_KEY: &str = "design-inspect-values";
pub const INSPECT_KEEP_PARENT_KEY: &str = "design-inspect-keep-parent";
pub const INSPECT_RETRY_KEY: &str = "design-inspect-retry";
pub const INSPECT_STEP_GROUP_KEY: &str = "design-inspect-step-group";
pub const INSPECT_ASK_KEY: &str = "design-inspect-ask";
pub const INSPECT_COMMENT_KEY: &str = "design-inspect-comment";
pub const INSPECT_EDIT_TEXT_KEY: &str = "design-inspect-edit-text";
pub const INSPECT_COPY_REF_KEY: &str = "design-inspect-copy-ref";
pub const INSPECT_SOURCE_COPY_KEY: &str = "design-inspect-source-copy";
pub const INSPECT_SOURCES_LINE_KEY: &str = "design-inspect-sources-line";
pub const COMMENT_DIALOG_KEY: &str = "design-comment-dialog";
pub const COMMENT_TEXTAREA_KEY: &str = "design-comment-textarea";
pub const COMMENT_SAVE_KEY: &str = "design-comment-save";

pub const KEPT_MEASURES_ROOT_KEY: &str = "design-kept-measures";
pub const KEPT_MEASURES_LINES_KEY: &str = "design-kept-measures-lines";
pub const KEPT_MEASURE_POPOVER_KEY: &str = "design-kept-measure-popover";
pub const KEPT_MEASURE_REMOVE_KEY: &str = "design-kept-measure-remove";

/// Key of the frame group node for `frame_id`.
pub fn frame_node_key(frame_id: &str) -> String {
    format!("design-frame-{frame_id}")
}

/// Key of the iframe element for `frame_id`.
pub fn frame_iframe_key(frame_id: &str) -> String {
    format!("design-iframe-{frame_id}")
}

/// Key of a step button inside the inspector popover.
pub fn inspect_step_key(step: InspectStep) -> &'static str {
    match step {
        InspectStep::Parent => "design-inspect-step-parent",
        InspectStep::Child => "design-inspect-step-child",
        InspectStep::Previous => "design-inspect-step-previous",
        InspectStep::Next => "design-inspect-step-next",
    }
}

/// Key of a kept measurement's interactive label button.
pub fn kept_measure_label_key(frame_id: &str, measure_id: &str) -> String {
    format!("kept-measure-label-{frame_id}:{measure_id}")
}

/// Key of a kept measurement's dimension line element.
pub fn kept_measure_line_key(frame_id: &str, measure_id: &str, index: usize) -> String {
    format!("kept-measure-line-{frame_id}:{measure_id}:{index}")
}

/// Key of an inspector row's value cell.
pub fn inspect_row_value_key(name: &str) -> String {
    let slug: String =
        name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    format!("design-inspect-row-{slug}")
}

/// Key of an inspector row's `Off scale` badge.
pub fn inspect_off_scale_key(name: &str) -> String {
    let slug: String =
        name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    format!("design-inspect-off-scale-{slug}")
}

fn with_shadows(mut e: El, layers: &[aiden_theme::ShadowSpec]) -> El {
    for s in layers {
        e = e.box_shadow(to_shadow(s));
    }
    e
}

fn sr_only(child: El) -> El {
    el().absolute(0.0, 0.0).size(1.0, 1.0).opacity(0.0).child(child)
}

/// Format an [`InspectPx`] value (`px` in `design-inspect.tsx`).
pub fn format_px(value: InspectPx) -> String {
    match value {
        None => "—".to_owned(),
        Some(v) => {
            let rounded = js_round(v * 100.0) / 100.0;
            let clean = if rounded == 0.0 { 0.0 } else { rounded };
            format!("{}px", js_number_to_string(clean))
        }
    }
}

/// Format an [`InspectPxOrNormal`] value (`px` in `design-inspect.tsx`).
pub fn format_px_or_normal(value: Option<InspectPxOrNormal>) -> String {
    match value {
        None => "—".to_owned(),
        Some(InspectPxOrNormal::Normal) => "normal".to_owned(),
        Some(InspectPxOrNormal::Px(v)) => format_px(Some(v)),
    }
}

/// Format 4-sided padding or radius values (`sides` in `design-inspect.tsx`).
pub fn format_sides(values: [InspectPx; 4]) -> String {
    if values.iter().all(|v| *v == values[0]) {
        return format_px(values[0]);
    }
    values
        .iter()
        .map(|v| match v {
            None => "—".to_owned(),
            Some(n) => js_round_i64(*n).to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether Rune's real focus is lost (unset, inside the canvas host, or inside the closing
/// inspect popover), decided through `canvas_core::canvas_focus_requests::canvas_focus_lost`.
fn is_canvas_focus_lost(tx: &Tx) -> bool {
    let mut tree = FocusTree::new();
    tree.insert(FocusNode {
        id: CANVAS_REGION_KEY.to_owned(),
        is_connected: true,
        is_body: false,
        data_slot: None,
        data_state: None,
        parent: None,
    });
    tree.insert(FocusNode {
        id: INSPECT_POPOVER_KEY.to_owned(),
        is_connected: true,
        is_body: false,
        data_slot: Some("popover-content".to_owned()),
        data_state: Some("closed".to_owned()),
        parent: None,
    });
    let active = tx.focused();
    if let Some(active_id) = active
        && active_id != CANVAS_REGION_KEY
        && active_id != INSPECT_POPOVER_KEY
    {
        let parent = if tx.focus_within(INSPECT_POPOVER_KEY) {
            Some(INSPECT_POPOVER_KEY.to_owned())
        } else if tx.focus_within(CANVAS_REGION_KEY) {
            Some(CANVAS_REGION_KEY.to_owned())
        } else {
            None
        };
        tree.insert(FocusNode {
            id: active_id.to_owned(),
            is_connected: true,
            is_body: false,
            data_slot: None,
            data_state: None,
            parent,
        });
    }
    canvas_focus_lost(&tree, active, Some(CANVAS_REGION_KEY))
}

/// Apply any pending focus transition from [`DesignInspectState`] to Rune's [`Tx`].
pub fn apply_pending_focus(state: &mut DesignInspectState, tx: &mut Tx) {
    let Some(target) = state.pending_focus.take() else {
        return;
    };
    match target {
        FocusTarget::InspectorSummary => {
            tx.focus(INSPECT_SUMMARY_KEY, true);
        }
        FocusTarget::CanvasIfLost => {
            if is_canvas_focus_lost(tx) {
                tx.focus(CANVAS_REGION_KEY, true);
            }
        }
        FocusTarget::AppIframe(frame_id) => {
            tx.focus(frame_iframe_key(&frame_id), true);
        }
        FocusTarget::CommentTextarea => {
            tx.focus(COMMENT_TEXTAREA_KEY, false);
        }
    }
}

fn dispatch_canvas_key_event(state: &mut DesignInspectState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let cmd_or_ctrl = ev.mods.cmd || ev.mods.ctrl;
    let key_str: Option<&str> = match &ev.key {
        Key::Escape => Some("Escape"),
        Key::Enter => Some("Enter"),
        Key::Delete => Some("Delete"),
        Key::Backspace => Some("Backspace"),
        Key::Command(c) if *c == 'z' => Some("z"),
        Key::Text(s) => Some(s.as_str()),
        _ => None,
    };
    let Some(key_str) = key_str else {
        return false;
    };
    let handled = state.handle_canvas_key(key_str, cmd_or_ctrl);
    apply_pending_focus(state, tx);
    handled
}

/// The selected element's outline and what `⌥` measures from it, in canvas points. Neither takes
/// a press: the page under them does.
pub fn inspect_overlays(state: &DesignInspectState, p: &Pal, t: &Type) -> Vec<El> {
    let mut layers = Vec::new();
    // Selected element outline overlay.
    if let Some(clipped) = state.placed_outline() {
        layers.push(
            el().key(INSPECT_OUTLINE_KEY)
                .a11y_hidden()
                .absolute(clipped.left as f32, clipped.top as f32)
                .size(clipped.width() as f32, clipped.height() as f32)
                .radius(2.0)
                .border(2.0, p.focus_ring),
        );
    }

    // Alt-measure overlay (aria-hidden, clipped to canvas_rect).
    if let Some(measured) = state.placed_measure() {
        let mut overlay = el().key(INSPECT_MEASURE_OVERLAY_KEY).a11y_hidden().absolute(0.0, 0.0).w_full().h_full();
        if let Some(tint) = measured.tint {
            overlay = overlay.child(
                el().key(INSPECT_MEASURE_TINT_KEY)
                    .absolute(tint.left as f32, tint.top as f32)
                    .size(tint.width() as f32, tint.height() as f32)
                    .radius(2.0)
                    .fill(p.accent.alpha(0.10)),
            );
        }
        let measure_font = TextStyle { family: t.code.family, ..t.mini }.features(TABULAR);
        for (index, seg) in measured.segments.iter().enumerate() {
            let (w, h) = if seg.vertical { (1.0, seg.length as f32) } else { (seg.length as f32, 1.0) };
            let badge = text(seg.value.to_string())
                .key(format!("design-measure-label-{index}"))
                .font(measure_font)
                .color(p.fill_accent.foreground)
                .px(4.0)
                .radius(4.0)
                .fill(p.fill_accent.rest);
            overlay = overlay.child(
                row()
                    .key(format!("design-measure-seg-{index}"))
                    .absolute(seg.x as f32, seg.y as f32)
                    .size(w.max(1.0), h.max(1.0))
                    .items_center()
                    .justify_center()
                    .fill(p.accent)
                    .child(badge),
            );
        }
        layers.push(overlay);
    }
    layers
}

/// Complete mounted Design Canvas + Inspect popover + Measure overlay + Comment dialog Rune view.
pub fn design_inspect_canvas_view(state: &DesignInspectState, p: &Pal, t: &Type, m: &Motion) -> El {
    let mut root = col().w_full().h_full().fill(p.window_base);

    // Canvas toolbar.
    let mut toolbar = row().key("design-canvas-toolbar").role("toolbar").gap(4.0).px(8.0).py(4.0).items_center();
    toolbar = toolbar
        .child(
            Button::<DesignInspectState>::new(TOOLBAR_SELECT_KEY, "Select")
                .variant(Variant::Bar)
                .size(Size::Small)
                .pressed(state.tool == DesignTool::Select)
                .reduced(m.reduced)
                .on_press(|s, tx| {
                    s.set_tool(DesignTool::Select);
                    tx.focus(TOOLBAR_SELECT_KEY, false);
                })
                .build(p, t),
        )
        .child(
            Button::<DesignInspectState>::new(TOOLBAR_HAND_KEY, "Hand")
                .variant(Variant::Bar)
                .size(Size::Small)
                .pressed(state.tool == DesignTool::Hand)
                .reduced(m.reduced)
                .on_press(|s, tx| {
                    s.set_tool(DesignTool::Hand);
                    tx.focus(TOOLBAR_HAND_KEY, false);
                })
                .build(p, t),
        )
        .child(
            Button::<DesignInspectState>::new(TOOLBAR_COMMENT_KEY, "Comment")
                .variant(Variant::Bar)
                .size(Size::Small)
                .pressed(state.tool == DesignTool::Comment)
                .reduced(m.reduced)
                .on_press(|s, tx| {
                    s.set_tool(DesignTool::Comment);
                    tx.focus(TOOLBAR_COMMENT_KEY, false);
                })
                .build(p, t),
        );
    if state.design_live {
        toolbar = toolbar.child(
            Button::<DesignInspectState>::new(TOOLBAR_INSPECT_KEY, "Inspect")
                .variant(Variant::Bar)
                .size(Size::Small)
                .pressed(state.tool == DesignTool::Inspect)
                .reduced(m.reduced)
                .on_press(|s, tx| {
                    s.set_tool(DesignTool::Inspect);
                    tx.focus(TOOLBAR_INSPECT_KEY, false);
                })
                .build(p, t),
        );
    }
    root = root.child(toolbar);

    // Canvas region with frame nodes.
    let mut region = col()
        .key(DESIGN_CANVAS_REGION_KEY)
        .role("region")
        .label("Design canvas")
        .focusable(true)
        .grow(1.0)
        .w_full()
        .fill(p.background)
        .on_key(|s: &mut DesignInspectState, ev: &KeyEvent, tx: &mut Tx| dispatch_canvas_key_event(s, ev, tx));

    for frame in &state.doc.frames {
        let fid = frame.id.clone();
        let selected = state.selected_frame_id.as_deref() == Some(frame.id.as_str());
        let inert = state.iframe_is_inert(&frame.id);
        let mut iframe = el()
            .key(frame_iframe_key(&frame.id))
            .role("document")
            .label(format!("{} page", frame.title))
            .focusable(!inert)
            .grow(1.0)
            .w_full();
        if inert {
            iframe = iframe.inert();
        }
        let node = col()
            .key(frame_node_key(&frame.id))
            .role("group")
            .label(frame.title.clone())
            .w(frame.w.clamp(120.0, 640.0) as f32)
            .h(frame.h.clamp(80.0, 440.0) as f32)
            .radius(RADII.card)
            .fill(if selected { p.list_selection } else { p.popover })
            .on_press(move |s: &mut DesignInspectState, tx: &mut Tx| {
                let cx = s.canvas_rect.left + 300.0;
                let cy = s.canvas_rect.top + 200.0;
                let _ = s.on_node_click(&fid, cx, cy, false);
                apply_pending_focus(s, tx);
            })
            .child(text(frame.title.clone()).font(t.small_strong).color(p.text).px(8.0).py(4.0))
            .child(iframe);
        region = region.child(node);
    }

    root = root.child(region);

    // Polite live region for status announcements.
    root = root.child(sr_only(
        text(state.announcement.clone()).key(INSPECT_STATUS_KEY).role("status").live_region(LiveRegion::Polite),
    ));

    for layer in inspect_overlays(state, p, t) {
        root = root.child(layer);
    }

    // Inspector popover dialog.
    if state.popover_open() {
        root = root.child(inspect_popover_view(state, p, t, m));
    }

    // New comment draft dialog.
    if let Some(draft) = &state.comment_draft {
        let dialog = with_shadows(
            col()
                .key(COMMENT_DIALOG_KEY)
                .role("dialog")
                .label("New comment")
                .absolute(40.0, 40.0)
                .raise()
                .w(320.0)
                .gap(8.0)
                .padding(12.0)
                .radius(RADII.popover)
                .fill(p.popover)
                .child(text(draft.context_label.clone()).font(t.small_strong).color(p.text2))
                .child(
                    el().key(COMMENT_TEXTAREA_KEY)
                        .role("textbox")
                        .label("Comment")
                        .focusable(true)
                        .h(64.0)
                        .px(8.0)
                        .py(6.0)
                        .radius(RADII.control)
                        .fill(p.input)
                        .focus_text_entry(p.control)
                        .on_key(|s: &mut DesignInspectState, ev: &KeyEvent, _tx: &mut Tx| {
                            if ev.key == Key::Escape {
                                s.cancel_comment_draft();
                                return true;
                            }
                            if let Key::Text(ch) = &ev.key {
                                if let Some(d) = &mut s.comment_draft {
                                    d.note.push_str(ch);
                                }
                                return true;
                            }
                            false
                        })
                        .child(text(draft.note.clone()).font(t.regular).color(p.text)),
                )
                .child(
                    row().justify_end().child(
                        Button::<DesignInspectState>::new(COMMENT_SAVE_KEY, "Save")
                            .variant(Variant::Accent)
                            .size(Size::Small)
                            .reduced(m.reduced)
                            .on_press(|s, tx| {
                                let _ = s.save_comment_draft();
                                apply_pending_focus(s, tx);
                            })
                            .build(p, t),
                    ),
                ),
            p.elevation.popover,
        );
        root = root.child(dialog);
    }

    // Toast stack (9th-chip refusal toast).
    if !state.toasts.placements().is_empty() {
        root = root.child(toast_view::toaster(
            &state.toasts,
            state.canvas_rect.width() as f32,
            Rc::new(|_: &mut DesignInspectState, _, _, _| {}),
            m,
            p,
            t,
        ));
    }

    root
}

/// Host state accessor hooks for host-generic inspect popover views ([`inspect_popover_view_for`]).
pub struct InspectViewHooks<S: 'static> {
    /// Read-only accessor for the host's [`DesignInspectState`].
    pub state: fn(&S) -> &DesignInspectState,
    /// Mutable accessor for the host's [`DesignInspectState`].
    pub state_mut: fn(&mut S) -> &mut DesignInspectState,
    /// Optional focus callback invoked when inspect consumes a pending [`FocusTarget`].
    pub on_focus_canvas: Option<fn(&mut S, FocusTarget, &mut Tx)>,
    /// Optional post-action callback invoked after interactive inspect handlers mutate state
    /// so the host shell immediately drains outbound IPC/UI effects (capture, clipboard,
    /// comment draft, element source, `DESIGN.md`, telemetry, toasts).
    pub on_after_action: Option<fn(&mut S, &mut Tx)>,
}

impl<S: 'static> Clone for InspectViewHooks<S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S: 'static> Copy for InspectViewHooks<S> {}

/// Host state accessor hooks for host-generic kept-measures views ([`kept_measures_view_for`]).
pub struct KeptMeasuresViewHooks<S: 'static> {
    /// Read-only accessor for the host's [`KeptMeasuresState`].
    pub state: fn(&S) -> &KeptMeasuresState,
    /// Mutable accessor for the host's [`KeptMeasuresState`].
    pub state_mut: fn(&mut S) -> &mut KeptMeasuresState,
    /// Optional focus callback invoked when a kept measurement popover closes or removes a measure.
    pub on_focus_canvas: Option<fn(&mut S, FocusTarget, &mut Tx)>,
}

impl<S: 'static> Clone for KeptMeasuresViewHooks<S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S: 'static> Copy for KeptMeasuresViewHooks<S> {}

fn apply_host_focus<S: 'static>(host: &mut S, hooks: InspectViewHooks<S>, tx: &mut Tx) {
    if let Some(on_focus) = hooks.on_focus_canvas {
        if let Some(target) = (hooks.state_mut)(host).pending_focus.take() {
            on_focus(host, target, tx);
        }
    } else {
        apply_pending_focus((hooks.state_mut)(host), tx);
    }
}

fn notify_after_action<S: 'static>(host: &mut S, hooks: InspectViewHooks<S>, tx: &mut Tx) {
    if let Some(after) = hooks.on_after_action {
        after(host, tx);
    }
}

/// The Inspector popover dialog (`PopoverContent` in `design-inspect.tsx`), typed over
/// [`DesignInspectState`] for standalone mounts.
pub fn inspect_popover_view(state: &DesignInspectState, p: &Pal, t: &Type, m: &Motion) -> El {
    inspect_popover_view_for(
        state,
        InspectViewHooks { state: |s| s, state_mut: |s| s, on_focus_canvas: None, on_after_action: None },
        p,
        t,
        m,
    )
}

/// Host-generic Inspector popover dialog (`PopoverContent` in `design-inspect.tsx`) so all
/// Rune handlers register against the host state `S` instead of `DesignInspectState`.
pub fn inspect_popover_view_for<S: 'static>(host: &S, hooks: InspectViewHooks<S>, p: &Pal, t: &Type, m: &Motion) -> El {
    let state = (hooks.state)(host);
    let Some(inspector) = &state.inspector else {
        return el();
    };
    let frame = state.frame(&inspector.frame_id);
    let element = inspector.element.as_ref();
    let frame_title = frame.map_or("Frame", |f| f.title.as_str());
    let label = element.map_or(frame_title, inspected_label);

    let heading_text = if inspector.not_live.is_some() || (element.is_none() && !inspector.pending) {
        frame_title
    } else if element.is_some() {
        label
    } else {
        "Inspecting…"
    };

    let mut content = col()
        .key(INSPECT_POPOVER_KEY)
        .role("dialog")
        .label(format!("Inspector, {label}"))
        .absolute(360.0, 16.0)
        .raise()
        .w(320.0)
        .max_h(760.0)
        .gap(4.0)
        .padding(10.0)
        .radius(RADII.popover)
        .fill(p.popover)
        .opacity(if state.capturing { 0.0 } else { 1.0 })
        .opacity_motion(rune::Anim::INSTANT)
        .on_key(move |host: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape {
                (hooks.state_mut)(host).close_inspector(CloseReason::Plain);
                apply_host_focus(host, hooks, tx);
                notify_after_action(host, hooks, tx);
                return true;
            }
            if !ev.mods.alt && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.shift {
                let dir = match ev.key {
                    Key::Up => Some(InspectStep::Parent),
                    Key::Down => Some(InspectStep::Child),
                    Key::Left => Some(InspectStep::Previous),
                    Key::Right => Some(InspectStep::Next),
                    _ => None,
                };
                if let Some(direction) = dir {
                    (hooks.state_mut)(host).step(direction);
                    apply_host_focus(host, hooks, tx);
                    notify_after_action(host, hooks, tx);
                    return true;
                }
            }
            false
        });

    // Summary heading (`h2`, focusable with tabIndex=-1 equivalent).
    let mut summary = col()
        .key(INSPECT_SUMMARY_KEY)
        .role("heading")
        .level(2)
        .label(heading_text.to_owned())
        .focusable(true)
        .gap(2.0)
        .radius(RADII.control)
        .focus_default(p)
        .child(text(heading_text.to_owned()).font(t.strong_plain).color(p.text).truncate());
    if let Some(el_data) = element
        && let Some(comp) = el_data.source.as_ref().and_then(|s| s.component.as_deref())
        && comp != el_data.tag
    {
        summary = summary.child(text(el_data.tag.clone()).font(t.code).color(p.text2).truncate());
    }
    content = content.child(summary);

    // Not-live explanation.
    if let Some(msg) = &inspector.not_live {
        content = content.child(text(msg.clone()).font(t.regular).color(p.text2).wrap());
    }

    // Loading skeleton while first inspect waits.
    if inspector.not_live.is_none() && element.is_none() && inspector.pending {
        content = content.child(
            col()
                .a11y_hidden()
                .gap(6.0)
                .child(el().h(12.0).w(220.0).radius(RADII.control).fill(p.control))
                .child(el().h(12.0).w(150.0).radius(RADII.control).fill(p.control)),
        );
    }

    // Inspected element details.
    if let Some(el_data) = element {
        // Source & owners block.
        let has_source_info = el_data.source.as_ref().is_some_and(|s| s.path.is_some() || s.component.is_some());
        if has_source_info {
            let mut src_col = col().gap(2.0);
            match &inspector.source {
                Some(Some(resolved)) => {
                    let src_label = resolved.text();
                    src_col = src_col.child(
                        Button::<S>::new(INSPECT_SOURCE_COPY_KEY, src_label.clone())
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .trailing_icon(&lucide::COPY)
                            .reduced(m.reduced)
                            .on_press(move |host, tx| {
                                (hooks.state_mut)(host).copy_source();
                                notify_after_action(host, hooks, tx);
                            })
                            .build(p, t),
                    );
                }
                Some(None) => {
                    src_col = src_col.child(text(NO_SOURCE).font(t.small).color(p.text2));
                }
                None => {
                    src_col = src_col.child(text("Finding the source…").font(t.small).color(p.text3));
                }
            }
            if let Some(src) = &el_data.source
                && !src.owners.is_empty()
            {
                src_col = src_col
                    .child(text(format!("in {}", src.owners.join(" › "))).font(t.small).color(p.text2).truncate());
            }
            content = content.child(src_col);
        }

        // Breadcrumb list.
        if !el_data.crumbs.is_empty() {
            let mut crumbs = row().key(INSPECT_BREADCRUMB_KEY).role("list").label("Breadcrumb").flex_wrap().gap(4.0);
            for (idx, crumb) in el_data.crumbs.iter().enumerate() {
                let mut item = row()
                    .key(format!("design-inspect-crumb-{idx}"))
                    .role("listitem")
                    .label(crumb.clone())
                    .items_center();
                if idx > 0 {
                    item = item.child(text("› ").font(t.small).color(p.text3).a11y_hidden());
                }
                item = item.child(text(crumb.clone()).font(t.code).color(p.text3));
                crumbs = crumbs.child(item);
            }
            content = content.child(crumbs);
        }

        // Values grid.
        let values = &el_data.values;
        let judged = state.judged_rows();
        let to_parent = to_parent_gaps(el_data);

        let mut grid = col().key(INSPECT_VALUES_KEY).gap(2.0);
        grid = grid
            .child(value_row(
                "Size",
                &format!("{} × {}", js_round_i64(values.size.width), js_round_i64(values.size.height)),
                None,
                p,
                t,
            ))
            .child(value_row(
                "Font",
                values.font.family.as_deref().unwrap_or("—"),
                note_for(judged.as_deref(), &[InspectRow::FontFamily]),
                p,
                t,
            ))
            .child(value_row(
                "Text",
                &format!(
                    "{} · {}",
                    format_px(values.font.size),
                    values.font.weight.map_or_else(|| "—".to_owned(), |w| w.to_string())
                ),
                note_for(judged.as_deref(), &[InspectRow::FontSize, InspectRow::FontWeight]),
                p,
                t,
            ))
            .child(value_row(
                "Line height",
                &format_px_or_normal(values.font.line_height),
                note_for(judged.as_deref(), &[InspectRow::LineHeight]),
                p,
                t,
            ))
            .child(value_row("Letter spacing", &format_px_or_normal(values.font.tracking), None, p, t))
            .child(value_row(
                "Padding",
                &format_sides(values.box_model.padding),
                note_for(
                    judged.as_deref(),
                    &[InspectRow::Padding0, InspectRow::Padding1, InspectRow::Padding2, InspectRow::Padding3],
                ),
                p,
                t,
            ))
            .child(value_row("Display", values.box_model.display.as_deref().unwrap_or("—"), None, p, t))
            .child(value_row(
                "Gap",
                &format!(
                    "{} {}",
                    format_px_or_normal(values.box_model.gap.row),
                    format_px_or_normal(values.box_model.gap.column)
                ),
                note_for(judged.as_deref(), &[InspectRow::GapRow, InspectRow::GapColumn]),
                p,
                t,
            ))
            .child(value_row(
                "Align",
                &format!(
                    "{} · {}",
                    values.box_model.align.as_deref().unwrap_or("—"),
                    values.box_model.justify.as_deref().unwrap_or("—")
                ),
                None,
                p,
                t,
            ))
            .child(value_row(
                "Radius",
                &format_sides(values.radius),
                note_for(
                    judged.as_deref(),
                    &[InspectRow::Radius0, InspectRow::Radius1, InspectRow::Radius2, InspectRow::Radius3],
                ),
                p,
                t,
            ));

        if let Some(DesignGaps::Inside { top, right, bottom, left }) = to_parent {
            let text_val = format!(
                "top {}, right {}, bottom {}, left {}",
                signed_px(top),
                signed_px(right),
                signed_px(bottom),
                signed_px(left)
            );
            let can_keep = el_data.parent.is_some();
            let keep_btn = keep_parent_button(can_keep, hooks, p, m);
            grid = grid.child(
                row().gap(8.0).items_center().child(text("To parent").font(t.small).color(p.text2).w(104.0)).child(
                    row()
                        .key(inspect_row_value_key("To parent"))
                        .gap(4.0)
                        .items_center()
                        .grow(1.0)
                        .child(text(text_val).font(t.code).color(p.text).wrap())
                        .child(keep_btn),
                ),
            );
        }

        let color_other = values.other_space.is_some_and(|o| o.color == Some(true));
        let bg_other = values.other_space.is_some_and(|o| o.background == Some(true));
        grid = grid
            .child(color_row(
                "Colour",
                values.color.as_deref(),
                color_other,
                note_for(judged.as_deref(), &[InspectRow::Color]),
                p,
                t,
            ))
            .child(color_row(
                "Background",
                values.background.as_deref(),
                bg_other,
                note_for(judged.as_deref(), &[InspectRow::Background]),
                p,
                t,
            ));

        content = content.child(grid);

        if let Some(sources) = state.sources_line() {
            content = content.child(text(sources).key(INSPECT_SOURCES_LINE_KEY).font(t.small).color(p.text3).wrap());
        }
    }

    // Timeout / no-answer error banner.
    if inspector.error {
        content = content.child(
            row()
                .gap(8.0)
                .items_center()
                .px(8.0)
                .py(6.0)
                .radius(RADII.control)
                .fill(p.status(Tone::Warning).surface)
                .child(text(NO_ANSWER).font(t.small).color(p.text).grow(1.0))
                .child(
                    Button::<S>::new(INSPECT_RETRY_KEY, "Try again")
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .reduced(m.reduced)
                        .on_press(move |host, tx| {
                            (hooks.state_mut)(host).retry_inspect();
                            notify_after_action(host, hooks, tx);
                        })
                        .build(p, t),
                ),
        );
    }

    // Step controls and primary actions (only when an element is shown).
    if let Some(el_data) = element {
        let steps_info = el_data.steps.unwrap_or_default();
        let step_defs = [
            (InspectStep::Parent, "Parent", &lucide::ARROW_UP, steps_info.parent),
            (InspectStep::Child, "First child", &lucide::ARROW_DOWN, steps_info.child),
            (InspectStep::Previous, "Previous element", &lucide::ARROW_LEFT, steps_info.previous),
            (InspectStep::Next, "Next element", &lucide::ARROW_RIGHT, steps_info.next),
        ];
        let mut step_group = row().key(INSPECT_STEP_GROUP_KEY).role("group").label("Step").gap(2.0).items_center();
        for (dir, name, glyph, can) in step_defs {
            step_group = step_group.child(step_button(dir, name, glyph, can, hooks, p, m));
        }
        content = content.child(step_group);

        let mut actions = row().flex_wrap().gap(4.0).items_center();
        actions = actions
            .child(
                Button::<S>::new(INSPECT_ASK_KEY, "Ask Aiden")
                    .variant(Variant::Accent)
                    .size(Size::Small)
                    .reduced(m.reduced)
                    .on_press(move |host, tx| {
                        (hooks.state_mut)(host).ask_aiden();
                        notify_after_action(host, hooks, tx);
                    })
                    .build(p, t),
            )
            .child(
                Button::<S>::new(INSPECT_COMMENT_KEY, "Comment")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .reduced(m.reduced)
                    .on_press(move |host, tx| {
                        (hooks.state_mut)(host).comment_from_inspector();
                        apply_host_focus(host, hooks, tx);
                        notify_after_action(host, hooks, tx);
                    })
                    .build(p, t),
            );
        if state.can_edit_text() {
            actions = actions.child(
                Button::<S>::new(INSPECT_EDIT_TEXT_KEY, "Edit text")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .reduced(m.reduced)
                    .on_press(move |host, tx| {
                        (hooks.state_mut)(host).start_edit_text();
                        apply_host_focus(host, hooks, tx);
                        notify_after_action(host, hooks, tx);
                    })
                    .build(p, t),
            );
        }
        actions = actions.child(
            Button::<S>::new(INSPECT_COPY_REF_KEY, "Copy reference")
                .variant(Variant::Muted)
                .size(Size::Small)
                .reduced(m.reduced)
                .on_press(move |host, tx| {
                    (hooks.state_mut)(host).copy_reference();
                    notify_after_action(host, hooks, tx);
                })
                .build(p, t),
        );
        content = content.child(actions);
    }

    with_shadows(content, p.elevation.popover)
}

/// Step icon button that stays focusable and announces when `can == false` (`aria-disabled="true"`).
fn step_button<S: 'static>(
    direction: InspectStep,
    name: &'static str,
    glyph: &'static rune::Icon,
    can: bool,
    hooks: InspectViewHooks<S>,
    p: &Pal,
    _m: &Motion,
) -> El {
    let mut b = el()
        .key(inspect_step_key(direction))
        .role("button")
        .label(name)
        .help(name)
        .focusable(true)
        .size(28.0, 28.0)
        .items_center()
        .justify_center()
        .button_shape()
        .hover_fill(p.list_hover)
        .focus_default(p)
        .child(icon(glyph, 16.0).color(p.text).a11y_hidden())
        .on_press(move |host: &mut S, tx: &mut Tx| {
            (hooks.state_mut)(host).step(direction);
            apply_host_focus(host, hooks, tx);
            notify_after_action(host, hooks, tx);
        });
    if !can {
        b = b.aria_disabled(true).opacity(0.5);
    }
    b
}

/// `Keep this measurement` pin button on `To parent`: no shortcut advertised; stays focusable and
/// `aria-disabled` when `can_keep == false`.
fn keep_parent_button<S: 'static>(can_keep: bool, hooks: InspectViewHooks<S>, p: &Pal, _m: &Motion) -> El {
    let mut b = el()
        .key(INSPECT_KEEP_PARENT_KEY)
        .role("button")
        .label("Keep this measurement")
        .help("Keep this measurement")
        .focusable(true)
        .size(28.0, 28.0)
        .items_center()
        .justify_center()
        .button_shape()
        .hover_fill(p.list_hover)
        .focus_default(p)
        .child(icon(&lucide::PIN, 14.0).color(p.text).a11y_hidden())
        .on_press(move |host: &mut S, tx: &mut Tx| {
            if can_keep {
                (hooks.state_mut)(host).keep_to_parent();
                notify_after_action(host, hooks, tx);
            }
        })
        .press_on_return();
    if !can_keep {
        b = b.aria_disabled(true).opacity(0.5);
    }
    b
}

struct TokenNoteData {
    names: Vec<String>,
    descriptions: Vec<String>,
}

fn note_for(judged: Option<&[InspectRowJudgement]>, rows: &[InspectRow]) -> Option<TokenNoteData> {
    let judged = judged?;
    let mut names = Vec::new();
    let mut seen_names = BTreeSet::new();
    let mut descriptions = Vec::new();
    let mut seen_descs = BTreeSet::new();
    for entry in judged {
        if !rows.contains(&entry.row) {
            continue;
        }
        if let Some(tok) = &entry.token
            && seen_names.insert(tok.clone())
        {
            names.push(tok.clone());
        }
        if let Some(off) = &entry.off_scale {
            let desc = off_scale_description(off);
            if seen_descs.insert(desc.clone()) {
                descriptions.push(desc);
            }
        }
    }
    if names.is_empty() && descriptions.is_empty() {
        return None;
    }
    Some(TokenNoteData { names, descriptions })
}

fn value_row(name: &str, value: &str, note: Option<TokenNoteData>, p: &Pal, t: &Type) -> El {
    let mut cell = row().key(inspect_row_value_key(name)).flex_wrap().gap(6.0).items_center().grow(1.0);
    cell = cell.child(text(value.to_owned()).font(t.code).color(p.text).truncate());
    if let Some(note_data) = note {
        cell = append_token_note(cell, name, note_data, p, t);
    }
    row().gap(8.0).items_center().child(text(name.to_owned()).font(t.small).color(p.text2).w(104.0)).child(cell)
}

fn color_row(name: &str, value: Option<&str>, other: bool, note: Option<TokenNoteData>, p: &Pal, t: &Type) -> El {
    let mut cell = row().key(inspect_row_value_key(name)).flex_wrap().gap(6.0).items_center().grow(1.0);
    if other {
        cell = cell.child(text("Other colour space").font(t.small).color(p.text2));
    } else if let Some(hex_str) = value {
        let swatch_color = rune_core::color::hex(hex_str).unwrap_or(Color::TRANSPARENT);
        cell = cell.child(
            row()
                .gap(6.0)
                .items_center()
                .child(el().a11y_hidden().size(12.0, 12.0).radius(3.0).fill(swatch_color).box_shadow(Shadow {
                    x: 0.0,
                    y: 0.0,
                    blur: 0.0,
                    spread: 1.0,
                    color: p.separator,
                    inset: true,
                }))
                .child(text(hex_str.to_owned()).font(t.code).color(p.text)),
        );
    } else {
        cell = cell.child(text("—").font(t.code).color(p.text));
    }
    if let Some(note_data) = note {
        cell = append_token_note(cell, name, note_data, p, t);
    }
    row().gap(8.0).items_center().child(text(name.to_owned()).font(t.small).color(p.text2).w(104.0)).child(cell)
}

fn append_token_note(mut cell: El, row_name: &str, note: TokenNoteData, p: &Pal, t: &Type) -> El {
    if !note.names.is_empty() {
        cell = cell.child(text(format!("· {}", note.names.join(", "))).font(t.small).color(p.text2).truncate());
    }
    if !note.descriptions.is_empty() {
        let desc = note.descriptions.join(" ");
        cell = cell.child(
            text("Off scale")
                .key(inspect_off_scale_key(row_name))
                .focusable(true)
                .description(desc.clone())
                .help(desc)
                .font(t.mini)
                .color(p.status(Tone::Warning).ink)
                .px(6.0)
                .radius(RADII.pill)
                .fill(p.status(Tone::Warning).surface),
        );
    }
    cell
}

// ── Kept Measures Rune view (`KeptMeasures` & `MeasurePopover` in `kept-measures.tsx`) ──

/// Kept measurements overlay layer and popover Rune view, typed over [`KeptMeasuresState`]
/// for standalone mounts.
pub fn kept_measures_view(state: &KeptMeasuresState, p: &Pal, t: &Type, m: &Motion) -> El {
    kept_measures_view_for(
        state,
        KeptMeasuresViewHooks { state: |s| s, state_mut: |s| s, on_focus_canvas: None },
        p,
        t,
        m,
    )
}

/// Host-generic kept measurements overlay layer and popover Rune view so all Rune handlers
/// register against the host state `S` instead of `KeptMeasuresState`.
pub fn kept_measures_view_for<S: 'static>(
    host: &S,
    hooks: KeptMeasuresViewHooks<S>,
    p: &Pal,
    t: &Type,
    m: &Motion,
) -> El {
    let mut root = el().key(KEPT_MEASURES_ROOT_KEY).w_full().h_full().fill(p.window_base);
    for layer in kept_measures_layers(host, hooks, (0.0, 0.0, 1.0), p, t) {
        root = root.child(layer);
    }
    if let Some(popover) = kept_measure_popover(host, hooks, p, t, m) {
        root = root.child(popover);
    }
    root
}

/// The dimension lines and labels as children of the canvas pane, which shows the board at
/// `viewport` (x, y, zoom). Their thickness and type keep their size at every zoom.
pub fn kept_measures_layers<S: 'static>(
    host: &S,
    hooks: KeptMeasuresViewHooks<S>,
    viewport: (f64, f64, f64),
    p: &Pal,
    t: &Type,
) -> Vec<El> {
    let state = (hooks.state)(host);
    let drawn = state.drawn();
    if drawn.is_empty() {
        return Vec::new();
    }
    let (vx, vy, zoom) = viewport;
    let place = |x: f64, y: f64| ((x * zoom + vx) as f32, (y * zoom + vy) as f32);
    let label_font = TextStyle { family: t.code.family, ..t.mini }.features(TABULAR);
    let mut layers = Vec::new();

    // Dimension lines (decorative, aria-hidden).
    let mut lines_group = el().key(KEPT_MEASURES_LINES_KEY).a11y_hidden().absolute(0.0, 0.0);
    for item in &drawn {
        for (idx, seg) in item.lines.iter().enumerate() {
            let length = (seg.length * zoom) as f32;
            let (w, h) = if seg.vertical { (1.0, length) } else { (length, 1.0) };
            let (x, y) = place(seg.x, seg.y);
            let color = if item.measure.state == DesignMeasureState::Stale { p.text3 } else { p.accent };
            lines_group = lines_group.child(
                el().key(kept_measure_line_key(&item.frame_id, &item.measure.id, idx))
                    .absolute(x, y)
                    .size(w.max(1.0), h.max(1.0))
                    .fill(color),
            );
        }
    }
    layers.push(lines_group);

    // Interactive label buttons and secondary decorative labels.
    for item in &drawn {
        let stale = item.measure.state == DesignMeasureState::Stale;
        let (bg, fg) = if stale { (p.popover, p.text2) } else { (p.fill_accent.rest, p.fill_accent.foreground) };
        for (idx, lbl) in item.labels.iter().enumerate() {
            let (x, y) = place(lbl.x, lbl.y);
            // No size of its own: the label is centred on its point and nothing else takes the pointer.
            let spot = row().absolute(x, y).size(0.0, 0.0).items_center().justify_center();
            if idx > 0 {
                let mut chip =
                    text(lbl.text.clone()).a11y_hidden().font(label_font).color(fg).px(4.0).radius(4.0).fill(bg);
                if stale {
                    chip = with_shadows(chip, p.elevation.control);
                }
                layers.push(
                    spot.key(format!("{}-{idx}", kept_measure_label_key(&item.frame_id, &item.measure.id))).child(chip),
                );
            } else {
                let open_key = item.key.clone();
                let open_key_enter = item.key.clone();
                let mut btn = el()
                    .key(kept_measure_label_key(&item.frame_id, &item.measure.id))
                    .role("button")
                    .label(measure_label(&item.measure))
                    .focusable(true)
                    .px(4.0)
                    .radius(4.0)
                    .fill(bg)
                    .focus_default(p)
                    .on_press(move |host: &mut S, _tx: &mut Tx| {
                        let km = (hooks.state_mut)(host);
                        let next = if km.open_key.as_deref() == Some(open_key.as_str()) {
                            None
                        } else {
                            Some(open_key.clone())
                        };
                        km.set_open_key(next);
                    })
                    .on_key(move |host: &mut S, ev: &KeyEvent, _tx: &mut Tx| {
                        if ev.key == Key::Enter {
                            (hooks.state_mut)(host).set_open_key(Some(open_key_enter.clone()));
                            return true;
                        }
                        false
                    })
                    .child(text(lbl.text.clone()).font(label_font).color(fg));
                if stale {
                    btn = with_shadows(btn, p.elevation.control);
                }
                let key = format!("{}-at", kept_measure_label_key(&item.frame_id, &item.measure.id));
                layers.push(spot.key(key).child(btn));
            }
        }
    }
    layers
}

/// The open measurement's popover, beside its label.
pub fn kept_measure_popover<S: 'static>(
    host: &S,
    hooks: KeptMeasuresViewHooks<S>,
    p: &Pal,
    t: &Type,
    m: &Motion,
) -> Option<El> {
    let state = (hooks.state)(host);
    let open = state.open_key.as_deref()?;
    state.drawn().into_iter().find(|item| item.key == open).map(|item| {
        let frame_id_key = item.frame_id.clone();
        let measure_id_key = item.measure.id.clone();
        let frame_id_btn = item.frame_id.clone();
        let measure_id_btn = item.measure.id.clone();
        let mut pop = col()
            .key(KEPT_MEASURE_POPOVER_KEY)
            .role("dialog")
            .label("Kept measurement")
            .anchored(
                kept_measure_label_key(&item.frame_id, &item.measure.id),
                rune::Side::Bottom,
                rune::Align::Start,
                4.0,
            )
            .raise()
            .w(288.0)
            .gap(8.0)
            .padding(12.0)
            .radius(RADII.popover)
            .fill(p.popover)
            .on_key(move |host: &mut S, ev: &KeyEvent, tx: &mut Tx| {
                if matches!(ev.key, Key::Delete | Key::Backspace) {
                    (hooks.state_mut)(host).remove_measure(&frame_id_key, &measure_id_key);
                    if let Some(on_focus) = hooks.on_focus_canvas {
                        on_focus(host, FocusTarget::CanvasIfLost, tx);
                    }
                    return true;
                }
                if ev.key == Key::Escape {
                    (hooks.state_mut)(host).set_open_key(None);
                    if let Some(on_focus) = hooks.on_focus_canvas {
                        on_focus(host, FocusTarget::CanvasIfLost, tx);
                    }
                    return true;
                }
                false
            })
            .child(
                col()
                    .gap(4.0)
                    .child(
                        row()
                            .gap(12.0)
                            .child(text("From").font(t.small).color(p.text2))
                            .child(text(format_end_name(&item.measure.from)).font(t.code).color(p.text).truncate()),
                    )
                    .child(
                        row()
                            .gap(12.0)
                            .child(text("To").font(t.small).color(p.text2))
                            .child(text(format_end_name(&item.measure.to)).font(t.code).color(p.text).truncate()),
                    )
                    .child(
                        row()
                            .gap(12.0)
                            .child(text("Distance").font(t.small).color(p.text2))
                            .child(text(measure_distances(&item.measure.gaps)).font(t.code).color(p.text).wrap()),
                    ),
            );

        if item.measure.state == DesignMeasureState::Stale {
            pop = pop.child(
                text("Not found on the page now. These are the last distances seen.")
                    .font(t.small)
                    .color(p.text)
                    .px(8.0)
                    .py(6.0)
                    .radius(RADII.control)
                    .fill(p.status(Tone::Warning).surface)
                    .wrap(),
            );
        }

        pop = pop.child(
            row().justify_end().child(
                Button::<S>::new(KEPT_MEASURE_REMOVE_KEY, "Remove")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .icon(&lucide::TRASH_2)
                    .reduced(m.reduced)
                    .on_press(move |host, tx| {
                        (hooks.state_mut)(host).remove_measure(&frame_id_btn, &measure_id_btn);
                        if let Some(on_focus) = hooks.on_focus_canvas {
                            on_focus(host, FocusTarget::CanvasIfLost, tx);
                        }
                    })
                    .build(p, t)
                    .press_on_return(),
            ),
        );

        with_shadows(pop, p.elevation.popover)
    })
}
