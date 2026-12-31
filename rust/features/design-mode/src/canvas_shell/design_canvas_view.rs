//! Rune UI view for `DesignCanvas` (`renderer/design/design-canvas.tsx`).
//!
//! Composes the canonical `panels`, `nodes`, `inspect`, `canvas_core`, and `frame_helpers`
//! views with spatial frame positioning, pointer drag/resize, wheel/pinch zoom and pan,
//! and host-provided `Pal`, `Type`, and `Motion` tokens.

use std::rc::Rc;

use aiden_design_core::app_frame::{APP_DEFAULT_VIEWPORT, AppResizeMode, DESIGN_FRAME_HEADER_PX};
use aiden_design_core::code_drift::CodeDrift;
use aiden_design_core::consistency::{ConsistencyDrift, OffScaleExample, OffScaleGroup};
use aiden_design_core::element_chips::DriftDirection;
use aiden_design_core::frame_export::{DesignExportFormat, design_export_formats};
use aiden_design_core::pages::can_add_page;
use aiden_design_core::ready_for_dev::can_mark_ready_for_dev;
use aiden_design_core::schema::{
    DesignCanvas, DesignColorScheme, DesignCommentState, DesignFrame, DesignFrameKind, DesignPaper, DesignPrintMode,
    DesignViewport, frames_on_page, is_design_line as is_line,
};
use aiden_icons::lucide;
use aiden_keymap::KeyboardPlatform;
use aiden_theme::generated::RADII;
use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::button::{Button, Size, Variant, control_shadows, opaque_over};
use aiden_ui::components::field::{Focus, input_submitting};
use aiden_ui::components::overlay::{
    DialogFrame, DialogLayer, DialogSize, DialogState, MenuEntry, MenuHandlers, MenuItem, MenuTone, dialog, menu,
    menu_trigger,
};
use aiden_ui::components::text::empty_state;
use aiden_ui::components::toast_view::toaster;
use aiden_ui::pal::{Tone, to_shadow};
use aiden_ui::{FocusExt, Motion, Pal, ShapeExt as _, Type};
use rune::{Align, Drag, El, KeyEvent, MagnifyEvent, PointerEvent, Side, Tx, WheelEvent, col, el, icon, row, text};

use crate::app_actions::app_frame_menus::{AppMoreFolded, AppMoreOptions, app_device_menu, app_more_menu};
use crate::canvas_core::canvas_adapter::DesignNode;
use crate::canvas_core::canvas_controls::{
    CanvasNodeChromeProps, CanvasZoomControlsProps, canvas_node_chrome, canvas_zoom_controls, glass_group, tool_divider,
};
use crate::canvas_core::canvas_focus_requests::CANVAS_REGION_KEY;
use crate::canvas_shell::comments::{all_comments_popover, comments_layer};
use crate::canvas_shell::design_canvas_state::{
    DesignCanvasShell, DesignItemEdit, DesignPanelState, OpenMenu, canvas_key_from_rune, page_screen_rect,
};
use crate::canvas_shell::design_canvas_sync::{DesignCanvasSaveError, DesignCanvasStatus};
use crate::canvas_shell::drawing::draw_surface;
use crate::canvas_shell::drawn_nodes::{design_fill, drawn_node, is_drawn_kind, rename_field, rich_font, words_color};
use crate::canvas_shell::format_bar::format_bar;
use crate::canvas_shell::frame_resize::ResizeGrip;
use crate::canvas_shell::images::image_body;
use crate::canvas_shell::page_text::page_text_bar;
use crate::canvas_shell::present::{has_title_row, present_bar};
use crate::canvas_shell::text_editing::{TextFieldLook, canvas_text_field};
use crate::canvas_shell::tweaks::tweaks_float_layer;
use crate::frame_helpers::app_viewport_ruler::{AppViewportRulerProps, app_viewport_ruler};
use crate::inspect::{
    FocusTarget, INSPECT_OUTLINE_KEY, InspectViewHooks, KeptMeasuresViewHooks, inspect_overlays,
    inspect_popover_view_for, kept_measure_popover, kept_measures_layers,
};
use crate::nodes::app_node::{APP_COMPACT_HEADER_PX, AppFrameHooks, app_frame_view_titled};
use crate::nodes::component_node::{ComponentNodeHooks, component_node_view_titled};
use crate::nodes::file_node::{FileFrameHooks, file_frame_view_titled};
use crate::nodes::shared::{NodeTitleRow, frame_skeleton, missing_frame, sr_only};
use crate::nodes::styles_node::{StylesFrameHooks, styles_frame_view_for};
use crate::panels::consistency_panel::{
    DesignConsistencyPanelHooks, DriftDirection as PanelDriftDirection, design_consistency_panel_view,
};
use crate::panels::find::{DesignFindHooks, design_find_view};
use crate::panels::layout::LAYOUT_EXPAND_KEY;
use crate::panels::menu_button::{MenuAccess, MenuChoose, menu_button as button_menu};
use crate::panels::side_panel::{DesignSidePanelHooks, DesignSidePanelTweaksHooks, design_side_panel_view};
use crate::panels::toolbar::{
    DesignAddKind, DesignToolChoice, DesignToolbarHooks, DesignToolbarSlots, TOOLBAR_ADD_KEY, design_toolbar_view_with,
    page_chats_label,
};

/// Host projection trait allowing [`design_canvas_view_with`] to mount inside any Rune host state `S`
/// (e.g. desktop workspace shell or split chat+canvas layout) while composing generic `panels` hooks
/// with non-capturing function pointers.
pub trait HasDesignCanvasShell: 'static {
    fn shell(&self) -> &DesignCanvasShell;
    fn shell_mut(&mut self) -> &mut DesignCanvasShell;
    /// Whether the canvas is expanded (the sidebar is closed), or `None` where the host has no
    /// sidebar to give back; the canvas then shows no Expand button (`DesignExpandContext`).
    fn canvas_expanded(&self) -> Option<bool> {
        None
    }
    /// Expand or minimize the canvas.
    fn toggle_canvas_expanded(&mut self, _tx: &mut Tx) {}
    /// The live app's status chip, before the canvas's view controls (`DesignAppStatusChip`).
    fn app_chip(&self, _pal: &Pal, _ty: &Type) -> Option<El> {
        None
    }
    /// Whether this view is drawn for a picture of the canvas: no toolbars, pins, panels or toasts
    /// (`data-capturing`).
    fn hides_chrome(&self) -> bool {
        false
    }
}

/// A canvas chrome button (`Button variant="bar" size="small" iconOnly`), named by its label.
fn chrome_button<S: 'static>(key: &'static str, label: impl Into<String>, glyph: &'static rune::Icon) -> Button<S> {
    Button::new(key, label).variant(Variant::Bar).size(Size::Small).icon(glyph).icon_only()
}

impl HasDesignCanvasShell for DesignCanvasShell {
    fn shell(&self) -> &DesignCanvasShell {
        self
    }

    fn shell_mut(&mut self) -> &mut DesignCanvasShell {
        self
    }
}

/// Root Rune view for [`DesignCanvasShell`] using host-provided [`Pal`], [`Type`], and [`Motion`].
pub fn design_canvas_view(state: &DesignCanvasShell, pal: &Pal, ty: &Type, motion: &Motion) -> El {
    design_canvas_view_with(state, pal, ty, motion)
}

/// Window-level keyboard handler for [`DesignCanvasShell`] shortcuts that must continue working
/// while a modal popover (such as `Find a frame`) is open — e.g. pressing `⌘F` / `Ctrl+F` again
/// while `Find a frame` is open re-focuses the search field and selects its query.
pub fn handle_design_canvas_global_key<S: HasDesignCanvasShell>(host: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let kev = canvas_key_from_rune(ev);
    let is_mac = host.shell().is_mac;
    let cmd_mod = if is_mac { kev.meta_key && !kev.ctrl_key } else { kev.ctrl_key && !kev.meta_key };
    if cmd_mod && !kev.shift_key && !kev.alt_key && kev.code == "KeyF" {
        let focused = tx.focused().map(str::to_owned);
        let in_canvas_or_find = tx.focus_within(CANVAS_REGION_KEY)
            || focused.as_deref().is_some_and(|k| {
                k == crate::panels::find::FIND_INPUT_KEY
                    || k == crate::panels::find::FIND_DIALOG_KEY
                    || k.starts_with(crate::panels::find::FIND_LISTBOX_KEY)
            });
        if in_canvas_or_find {
            return host.shell_mut().handle_find_shortcut("canvas", Some(tx));
        }
    }
    false
}

/// Generic Rune view for [`DesignCanvasShell`] embedded inside any host implementing [`HasDesignCanvasShell`].
pub fn design_canvas_view_with<S: HasDesignCanvasShell>(host: &S, pal: &Pal, ty: &Type, motion: &Motion) -> El {
    let state = host.shell();

    let mut root = col().key("design-canvas-root").fill(pal.window_base).w_full().h_full();

    // Polite live region for screen-reader announcements (S210).
    root = root.child(
        sr_only(el())
            .key("design-canvas-announcement")
            .role("status")
            .label(state.announcement.clone())
            .child(text(state.announcement.clone()).font(ty.mini).color(pal.text3)),
    );

    let doc_opt = state.shown_doc();
    let sync_status = state.sync.view().status;
    let body = if doc_opt.is_none() || !state.view.loaded() {
        render_loading_or_error(sync_status, pal, ty)
    } else if let Some(doc) = doc_opt {
        render_loaded_canvas(host, &doc, pal, ty, motion)
    } else {
        render_loading_or_error(sync_status, pal, ty)
    };

    let mut shell_row = row().key("design-canvas-layout").w_full().grow(1.0);
    shell_row = shell_row.child(body);
    if state.panel.open
        && state.presentation.is_none()
        && !host.hides_chrome()
        && state.shown_doc().is_some()
        && state.view.loaded()
    {
        shell_row = shell_row.child(render_composed_side_panel(host, pal, ty, motion));
    }
    root = root.child(shell_row);

    if host.hides_chrome() {
        return root;
    }

    // Toast stack overlay backed by canonical `NamedToastStack` + `aiden-ui` toaster.
    let on_toast_action: aiden_ui::components::ToastActionHandler<S> =
        Rc::new(|s: &mut S, id, _action_id: &str, tx: &mut Tx| {
            s.shell_mut().run_toast_id_action(id, Some(tx));
        });
    root = root.child(toaster(state.toasts.stack(), state.view_size.0 as f32, on_toast_action, motion, pal, ty));

    root
}

fn render_loading_or_error(status: DesignCanvasStatus, pal: &Pal, ty: &Type) -> El {
    let inner = if status == DesignCanvasStatus::Error {
        col()
            .key("design-canvas-load-error")
            .role("alert")
            .gap(4.0)
            .child(text("The canvas couldn't load.").font(ty.strong).color(pal.text))
            .child(text("Close design mode and open it again to retry.").font(ty.small).color(pal.text2))
    } else {
        el().key("design-canvas-loading")
            .role("status")
            .label("Loading canvas")
            .size(160.0, 96.0)
            .radius(RADII.button)
            .fill(pal.control)
    };
    col()
        .key(CANVAS_REGION_KEY)
        .role("region")
        .label("Design canvas")
        .fill(pal.background)
        .w_full()
        .grow(1.0)
        .items_center()
        .justify_center()
        .child(inner)
}

/// The canvas's dots, 24 points apart; zoomed out, every second one until they stand apart.
fn dot_grid(viewport: DesignViewport, pal: &Pal) -> El {
    let dot = pal.separator;
    rune::canvas_with(move |[width, height], _| {
        let mut shape = rune::Shape::new();
        let mut gap = 24.0 * viewport.zoom;
        while gap < 10.0 {
            gap *= 2.0;
        }
        let size = viewport.zoom.max(0.5) as f32;
        let mut y = viewport.y.rem_euclid(gap);
        while y < f64::from(height) {
            let mut x = viewport.x.rem_euclid(gap);
            while x < f64::from(width) {
                shape = shape.rect([x as f32 - size / 2.0, y as f32 - size / 2.0, size, size], dot);
                x += gap;
            }
            y += gap;
        }
        shape
    })
    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
    .a11y_hidden()
}

/// The overview map (`MiniMap`): every item of the page at its place, an app frame with an error in
/// red, and what the canvas doesn't show dimmed. A drag on it moves the canvas.
fn overview_map<S: HasDesignCanvasShell>(state: &DesignCanvasShell, nodes: &[DesignNode], pal: &Pal) -> El {
    const MAP: (f64, f64) = (200.0, 150.0);
    let view = state.viewport;
    let zoom = if view.zoom > 0.0 { view.zoom } else { 1.0 };
    let seen = (-view.x / zoom, -view.y / zoom, state.view_size.0 / zoom, state.view_size.1 / zoom);
    let (mut left, mut top) = (seen.0, seen.1);
    let (mut right, mut bottom) = (seen.0 + seen.2, seen.1 + seen.3);
    for node in nodes {
        (left, top) = (left.min(node.position.x), top.min(node.position.y));
        (right, bottom) = (right.max(node.position.x + node.width), bottom.max(node.position.y + node.height));
    }
    // Everything fits, with a twentieth of the map to spare at each side.
    let scale = ((right - left) / MAP.0).max((bottom - top) / MAP.1).max(f64::EPSILON) * 1.1;
    let centre = ((left + right) / 2.0, (top + bottom) / 2.0);
    let across = move |x: f64| ((x - centre.0) / scale + MAP.0 / 2.0) as f32;
    let down = move |y: f64| ((y - centre.1) / scale + MAP.1 / 2.0) as f32;
    let mut map = el()
        .key("design-minimap")
        .role("img")
        .label("Canvas overview")
        .size(MAP.0 as f32, MAP.1 as f32)
        .clip_rounded(RADII.popover)
        .fill(pal.popover)
        .on_drag(move |s: &mut S, drag: &mut rune::Drag, _tx: &mut Tx| {
            // By what the pointer moved since the last event: the map's scale follows the canvas.
            let shell = s.shell_mut();
            let (was_x, was_y) = match drag.phase {
                rune::Phase::Down => (drag.dx, drag.dy),
                _ => shell.minimap_dragged,
            };
            shell.minimap_dragged = (drag.dx, drag.dy);
            shell.viewport.x -= f64::from(drag.dx - was_x) * scale * zoom;
            shell.viewport.y -= f64::from(drag.dy - was_y) * scale * zoom;
        });
    for node in nodes.iter().filter(|node| !node.hidden) {
        let error = state.frame_has_error(&node.id);
        let name = format!("minimap-node:{}{}", node.id, if error { " design-minimap-error" } else { "" });
        map = map.child(
            el().key(format!("minimap-node-{}", node.id))
                .role("img")
                .label(name)
                .absolute(across(node.position.x), down(node.position.y))
                .size((node.width / scale) as f32, (node.height / scale) as f32)
                .fill(if error { pal.status(Tone::Red).ink } else { pal.control }),
        );
    }
    let mask = pal.well.alpha(pal.well.a * 0.7);
    let (x0, x1) = (across(seen.0).max(0.0), across(seen.0 + seen.2));
    let (y0, y1) = (down(seen.1).max(0.0), down(seen.1 + seen.3));
    let (w, h) = (MAP.0 as f32, MAP.1 as f32);
    let shades = [[0.0, 0.0, w, y0], [0.0, y1, w, h - y1], [0.0, y0, x0, y1 - y0], [x1, y0, w - x1, y1 - y0]];
    map = map.child(
        rune::canvas_with(move |_, _| {
            shades.iter().filter(|r| r[2] > 0.0 && r[3] > 0.0).fold(rune::Shape::new(), |shape, r| shape.rect(*r, mask))
        })
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .a11y_hidden(),
    );
    // Clear of the zoom controls below it. The frame outside the clip carries the shadow.
    let frame = el().pin(None, None, Some(12.0), Some(64.0)).radius(RADII.popover).fill(pal.popover).raise().child(map);
    pal.elevation.popover.iter().map(to_shadow).fold(frame, El::box_shadow)
}

fn render_loaded_canvas<S: HasDesignCanvasShell>(
    host: &S,
    doc: &DesignCanvas,
    pal: &Pal,
    ty: &Type,
    motion: &Motion,
) -> El {
    let state = host.shell();
    let page_id = state.page_id();
    let page_frames = frames_on_page(doc, &page_id);
    let nodes = state.shown_nodes();
    let presenting = state.presentation.is_some() || host.hides_chrome();

    let mut region = col()
        .key(CANVAS_REGION_KEY)
        .role("region")
        .label("Design canvas")
        .fill(pal.background)
        .grow(1.0)
        // Its own chrome must not hold it wider than the pane: the chrome folds by this width.
        .min_w(0.0)
        .h_full()
        .focusable(true)
        .focus_default(pal)
        .on_key(|s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            let kev = canvas_key_from_rune(ev);
            s.shell_mut().handle_key(&kev, false, false, false, Some(tx))
        });

    // Spatial canvas surface: absolute frame positioning + wheel zoom/pan + pinch magnify + hand pan drag.
    let zoom = if state.viewport.zoom > 0.0 { state.viewport.zoom } else { 1.0 };
    let vx = state.viewport.x;
    let vy = state.viewport.y;

    let mut surface = el()
        .key("design-canvas-pane")
        // A press on it only clears the selection, so it isn't a button to assistive tech.
        .role("none")
        .w_full()
        .grow(1.0)
        .clip_rounded(0.0)
        .child(dot_grid(state.viewport, pal))
        .instant_changes()
        .on_press(|s: &mut S, tx: &mut Tx| {
            let at = tx.press_point().map(|at| (f64::from(at.x), f64::from(at.y)));
            s.shell_mut().on_pane_click_at(at, Some(tx));
        })
        .on_wheel(|s: &mut S, ev: WheelEvent, _| s.shell_mut().handle_wheel(ev))
        .on_magnify(|s: &mut S, ev: MagnifyEvent, _| s.shell_mut().handle_magnify(ev))
        .on_drag(|s: &mut S, drag: &mut Drag, _| s.shell_mut().handle_canvas_pan_drag(drag));

    for node in &nodes {
        if node.hidden {
            continue;
        }
        let sx = (node.position.x * zoom + vx) as f32;
        let sy = (node.position.y * zoom + vy) as f32;
        let sw = (node.width * zoom).max(1.0) as f32;
        let sh = (node.height * zoom).max(1.0) as f32;
        if is_drawn_kind(node.kind) {
            let mut drawn = drawn_node::<S>(state, node, (sx, sy, sw, sh), zoom, pal, ty);
            let frame = &node.data.frame;
            if node.selected
                && !presenting
                && frame.locked != Some(true)
                && !is_line(node.kind)
                && state.draw_tool.is_none()
            {
                drawn = resize_handles::<S>(drawn, &frame.id, sw, sh, pal);
            }
            surface = surface.child(drawn);
            continue;
        }
        let mut place = (sx, sy, sw, sh);
        if titles_itself(state, &node.data.frame) {
            // The title row keeps its size at every zoom, so it sits above the page instead of
            // pushing it out of the place its comments, measurements and clicks are worked out from.
            let page = page_screen_rect(&node.data.frame, (vx, vy, zoom));
            let header = DESIGN_FRAME_HEADER_PX as f64;
            place = (sx, (page.y - header) as f32, sw, (page.height + header) as f32);
        }
        surface =
            surface.child(render_spatial_frame(host, &node.data.frame, node.selected, place, zoom, pal, ty, motion));
    }

    if !presenting && let Some(bar) = format_bar::<S>(state, motion, pal, ty) {
        surface = surface.child(bar);
    }
    if !presenting && let Some(bar) = page_text_bar::<S>(state, motion, pal, ty) {
        surface = surface.child(bar);
    }

    // Kept measurements, on the board at its zoom. Not chrome: a picture of the canvas keeps them.
    if state.design_live && state.presentation.is_none() {
        for layer in kept_measures_layers(host, kept_measures_hooks::<S>(), (vx, vy, zoom), pal, ty) {
            surface = surface.child(layer);
        }
    }

    if !presenting {
        for layer in inspect_overlays(&state.inspect, pal, ty) {
            surface = surface.child(layer);
        }
    }

    // Host-generic `inspect::inspect_popover_view_for` when inspector is active.
    if let Some(open) = &state.inspect.inspector
        && !presenting
    {
        // Beside the element, or the frame while there is none yet.
        let anchor = if state.inspect.placed_outline().is_some() {
            INSPECT_OUTLINE_KEY.to_owned()
        } else {
            format!("frame-node-{}", open.frame_id)
        };
        let popover = inspect_popover_view_for::<S>(
            host,
            InspectViewHooks {
                state: |s: &S| &s.shell().inspect,
                state_mut: |s: &mut S| &mut s.shell_mut().inspect,
                on_focus_canvas: Some(handle_inspect_focus::<S>),
                on_after_action: Some(handle_inspect_after_action::<S>),
            },
            pal,
            ty,
            motion,
        );
        surface = surface.child(popover.anchored(anchor, Side::Right, Align::Start, 6.0));
    }

    if !presenting {
        for layer in comments_layer::<S>(state, doc, pal, ty) {
            surface = surface.child(layer);
        }
    }

    if !presenting && let Some(float) = tweaks_float_layer::<S>(host, motion, pal, ty) {
        surface = surface.child(float);
    }

    // Minimap (when toggled on).
    if state.minimap && !presenting {
        surface = surface.child(overview_map::<S>(state, &nodes, pal));
    }

    // Canonical `canvas_core::canvas_controls::canvas_zoom_controls` floating bottom-right.
    if !presenting {
        let zoom_controls = canvas_zoom_controls::<S>(
            CanvasZoomControlsProps {
                zoom,
                minimap_visible: state.minimap,
                reduced: motion.reduced,
                on_zoom_in: Box::new(|s: &mut S, _| s.shell_mut().zoom_in()),
                on_zoom_out: Box::new(|s: &mut S, _| s.shell_mut().zoom_out()),
                on_reset_zoom: Box::new(|s: &mut S, _| s.shell_mut().zoom_reset()),
                on_fit_view: Box::new(|s: &mut S, _| s.shell_mut().fit_view(None)),
                on_toggle_minimap: Box::new(|s: &mut S, _| {
                    let sh = s.shell_mut();
                    sh.minimap = !sh.minimap;
                }),
            },
            pal,
            ty,
        )
        .pin(None, None, Some(12.0), Some(12.0))
        .raise();
        surface = surface.child(zoom_controls);
    }

    // Over every item, and under the controls raised above them.
    if state.draw_tool.is_some() && !presenting {
        surface = surface.child(draw_surface::<S>(state, pal));
    }

    if let Some(shown) = state.presentation.as_ref() {
        surface = surface.child(present_bar::<S>(state, shown, pal, ty));
    }

    if page_frames.is_empty() && !presenting {
        surface = surface.child(
            col()
                .key("design-canvas-empty")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .items_center()
                .justify_center()
                .child(empty_state("Ask Aiden to design something, or add a note.", None, None, true, pal, ty)),
        );
    }

    if !presenting && state.sync.view().status == DesignCanvasStatus::Error {
        surface = surface.child(
            row()
                .key("save-error-place")
                .pin(Some(8.0), Some(56.0), Some(8.0), None)
                .justify_center()
                .raise()
                .child(render_save_error_banner(host, pal, ty)),
        );
    }

    region = region.child(surface);

    // The tools and the canvas's actions float over the pane, as `StudioCanvas` draws them. They
    // stand outside its clip: on a narrow pane the actions run over the edge of the side panel, so
    // the button that closes that panel stays in reach.
    if !presenting {
        let bar = row()
            .key("design-canvas-top-bar")
            .pin(Some(12.0), Some(8.0), Some(12.0), None)
            .items_start()
            .gap(8.0)
            .raise()
            // It takes a new width at once, as the pane does: it never slides over the panel's tabs.
            .instant_changes()
            // It folds onto more rows before it reaches the actions.
            .child(col().min_w(0.0).shrink().child(render_composed_toolbar(host, doc, pal, ty, motion)))
            .child(el().grow(1.0))
            .child(render_actions_toolbar(host, pal, ty, motion));
        region = region.child(bar);
    }

    // Active dialogs / popovers / open menus (painted above canvas surface).
    if let Some(menu) = &state.open_menu {
        region = region.child(render_open_menu(host, doc, menu, motion, pal, ty));
    }
    if state.rename_page_open {
        region = region.child(render_rename_page_dialog(host, motion, pal, ty));
    }
    if state.all_comments_open && !presenting {
        region = region.child(all_comments_popover::<S>(state, doc, motion, pal, ty));
    }
    if state.design_live
        && !presenting
        && let Some(popover) = kept_measure_popover(host, kept_measures_hooks::<S>(), pal, ty, motion)
    {
        region = region.child(popover.on_key_preview(|s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            let key = canvas_key_from_rune(ev);
            let cmd = if s.shell().is_mac { key.meta_key && !key.ctrl_key } else { key.ctrl_key && !key.meta_key };
            cmd && !key.shift_key
                && !key.alt_key
                && key.code == "KeyF"
                && s.shell_mut().handle_find_shortcut("measure-popover", Some(tx))
        }));
    }

    region
}

/// The page picker, the canvas tools, Comment and All comments, in that order.
fn render_composed_toolbar<S: HasDesignCanvasShell>(
    host: &S,
    doc: &DesignCanvas,
    pal: &Pal,
    ty: &Type,
    motion: &Motion,
) -> El {
    let state = host.shell();
    let viewport = (state.view_size.0 as f32, state.view_size.1 as f32);

    let page_name = state.page_name();
    let open_comments = doc.comments.iter().filter(|c| c.state == DesignCommentState::Open).count();
    let all_comments_label =
        if open_comments > 0 { format!("All comments, {open_comments} open") } else { "All comments".into() };
    let picking = state.open_menu == Some(OpenMenu::PagePicker);
    let page_label = row()
        .items_center()
        .gap(6.0)
        .min_w(0.0)
        .child(
            text(page_name.clone())
                .font(ty.button)
                .color(if picking { pal.text } else { pal.toolbar_icon })
                .truncate()
                .min_w(0.0),
        )
        .child(icon(&lucide::CHEVRON_DOWN, 16.0).color(pal.toolbar_icon));
    let page = Button::new("page-picker-trigger", format!("Page: {page_name}"))
        .variant(Variant::Bar)
        .size(Size::Small)
        .content(page_label)
        .expanded(picking)
        .on_press(|s: &mut S, _| {
            let sh = s.shell_mut();
            sh.open_menu_row = None;
            sh.open_menu = if sh.open_menu == Some(OpenMenu::PagePicker) { None } else { Some(OpenMenu::PagePicker) };
        })
        .build(pal, ty)
        .max_w(192.0);
    let slots = DesignToolbarSlots {
        page: Some(menu_trigger(page, picking)),
        comment: Some(
            chrome_button("tool-comment", "Comment", &lucide::MESSAGE_CIRCLE)
                .pressed(state.commenting)
                .on_press(|s: &mut S, _| {
                    let on = !s.shell().commenting;
                    s.shell_mut().set_commenting(on);
                })
                .build(pal, ty)
                .help("Comment (C)"),
        ),
        all_comments: Some(
            chrome_button("tool-all-comments", all_comments_label, &lucide::MESSAGES_SQUARE)
                .expanded(state.all_comments_open)
                .on_press(|s: &mut S, _| {
                    let sh = s.shell_mut();
                    sh.all_comments_open = !sh.all_comments_open;
                })
                .build(pal, ty)
                .help("All comments"),
        ),
    };

    let toolbar = design_toolbar_view_with(
        host,
        DesignToolbarHooks {
            state: |s: &S| &s.shell().toolbar,
            state_mut: |s: &mut S| &mut s.shell_mut().toolbar,
            on_add: |s: &mut S, kind: DesignAddKind| {
                let sh = s.shell_mut();
                match kind {
                    DesignAddKind::Note => {
                        if sh.add_note(None).is_none() {
                            sh.announce("Could not add note.");
                        }
                    }
                    DesignAddKind::Group => {
                        if sh.add_group().is_none() {
                            sh.announce("Could not add group.");
                        }
                    }
                    DesignAddKind::File => sh.pick_file("file"),
                    DesignAddKind::Image => sh.pick_file("image"),
                    DesignAddKind::Styles => {
                        let apps = sh.styleable_apps();
                        if let [(root, _)] = apps.as_slice() {
                            sh.add_styles_frame(root);
                        } else if !apps.is_empty() {
                            sh.open_menu_row = None;
                            sh.open_menu = Some(OpenMenu::AddStylesSubmenu);
                        }
                    }
                }
            },
            on_open_component_picker: |s: &mut S, _tx: &mut Tx| {
                s.shell_mut().open_component_picker(Some("design-toolbar-add"));
            },
            on_place_component_card: |s: &mut S, req, _tx: &mut Tx| {
                s.shell_mut().place_picked_component_cards(req);
            },
            on_switch_component_app: |s: &mut S, root: String, _tx: &mut Tx| {
                s.shell_mut().switch_component_picker_app(&root);
            },
            on_ask_aiden_components: |s: &mut S, root: String, _tx: &mut Tx| {
                s.shell_mut().ask_aiden_for_components(&root);
            },
            on_inspect: Some(|s: &mut S, tx: &mut Tx| s.shell_mut().toggle_inspect(Some(tx))),
            on_tool: Some(|s: &mut S, tool: DesignToolChoice, tx: &mut Tx| {
                let sh = s.shell_mut();
                match tool {
                    DesignToolChoice::Canvas(tool) => sh.pick_canvas_tool(tool),
                    DesignToolChoice::Draw(tool) => sh.pick_draw_tool(tool),
                }
                // The next key is for the canvas: another tool, or Esc.
                sh.focus_canvas(Some(tx), false);
            }),
            on_route_picker: Some(|s: &mut S, action, _tx: &mut Tx| s.shell_mut().route_picker_action(action)),
        },
        slots,
        viewport,
        motion,
        pal,
        ty,
    );
    row().key("design-canvas-toolbar-strip").min_w(0.0).shrink().child(toolbar)
}

fn render_actions_toolbar<S: HasDesignCanvasShell>(host: &S, pal: &Pal, ty: &Type, motion: &Motion) -> El {
    let state = host.shell();
    let mut bar = glass_group(pal).key("design-actions-toolbar").role("toolbar").label("Canvas view");

    // Real canonical `panels::find::design_find_view` (backed by `frame_helpers::frame_search`).
    if state.design_live {
        bar = bar.child(design_find_view(
            host,
            DesignFindHooks {
                state: |s: &S| &s.shell().find,
                state_mut: |s: &mut S| &mut s.shell_mut().find,
                doc: |s: &S| &s.shell().side_panel.doc,
                page_id: |s: &S| &s.shell().side_panel.page_id,
                on_show: |s: &mut S, frame_id: String, tx: &mut Tx| {
                    s.shell_mut().show_frame(&frame_id, false, Some(tx));
                },
                on_closed: |s: &mut S, tx: &mut Tx| {
                    s.shell_mut().focus_canvas(Some(tx), false);
                },
            },
            motion,
            pal,
            ty,
        ));
    }

    bar = bar.child(
        chrome_button("action-present", "Present", &lucide::PLAY)
            .aria_label("Present this page")
            .on_press(|s: &mut S, tx: &mut Tx| {
                let shell = s.shell_mut();
                shell.start_present(None, false);
                shell.focus_canvas(Some(tx), false);
            })
            .build(pal, ty)
            .help("Present"),
    );
    bar = bar.child(tool_divider(pal));
    // One button whose name and icon swap, so focus stays on it.
    if let Some(expanded) = host.canvas_expanded() {
        let (label, glyph) =
            if expanded { ("Minimize canvas", &lucide::SHRINK) } else { ("Expand canvas", &lucide::EXPAND) };
        bar = bar.child(
            chrome_button(LAYOUT_EXPAND_KEY, label, glyph)
                .on_press(|s: &mut S, tx: &mut Tx| s.toggle_canvas_expanded(tx))
                .build(pal, ty)
                .help(label.to_owned()),
        );
    }
    let panel_label = if state.panel.open { "Hide side panel" } else { "Show side panel" };
    bar = bar.child(
        chrome_button("action-side-panel", panel_label, &lucide::PANEL_RIGHT)
            .pressed(state.panel.open)
            .on_press(|s: &mut S, _| {
                let sh = s.shell_mut();
                let next = DesignPanelState { open: !sh.panel.open, tab: sh.panel.tab };
                sh.set_panel(next);
                sh.sync_effects();
            })
            .build(pal, ty)
            .help(panel_label.to_owned()),
    );
    let mut actions = row().key("design-canvas-actions").items_center().gap(8.0);
    if let Some(chip) = host.app_chip(pal, ty) {
        actions = actions.child(chip);
    }
    actions.child(bar)
}

fn render_save_error_banner<S: HasDesignCanvasShell>(host: &S, pal: &Pal, ty: &Type) -> El {
    let state = host.shell();
    let refused = state.sync.view().save_error == Some(DesignCanvasSaveError::Refused);
    let message = if refused {
        "Changes weren't saved: the file couldn't be written cleanly."
    } else {
        "Changes couldn't be saved."
    };

    let mut bar = row()
        .key("save-error-banner")
        .role("alert")
        .items_center()
        .gap(8.0)
        .px(12.0)
        .py(6.0)
        .button_shape()
        .fill(opaque_over(pal.status(Tone::Red).surface, pal.window_base))
        .child(text(message).font(ty.small).color(pal.status(Tone::Red).ink));
    bar = control_shadows(pal).into_iter().fold(bar, El::box_shadow);
    let small = |key: &'static str, label: &'static str| {
        Button::<S>::new(key, label).variant(Variant::Transparent).size(Size::Small)
    };

    if refused {
        bar = bar.child(
            small("save-error-undo", "Undo")
                .on_press(|s: &mut S, _| {
                    let sh = s.shell_mut();
                    sh.sync.undo();
                    sh.sync_effects();
                })
                .build(pal, ty),
        );
        bar = bar.child(
            small("save-error-discard", "Discard & reload")
                .on_press(|s: &mut S, _| {
                    let sh = s.shell_mut();
                    sh.sync.discard();
                    sh.sync_effects();
                })
                .build(pal, ty),
        );
    } else {
        bar = bar.child(
            small("save-error-retry", "Try again")
                .on_press(|s: &mut S, _| {
                    if !s.shell_mut().retry_save() {
                        s.shell_mut().announce("Changes couldn't be saved yet.");
                    }
                })
                .build(pal, ty),
        );
    }
    bar = bar.child(
        small("save-error-download", "Download backup")
            .on_press(|s: &mut S, _| s.shell_mut().download_backup())
            .build(pal, ty),
    );
    bar
}

fn handle_inspect_after_action<S: HasDesignCanvasShell>(host: &mut S, tx: &mut Tx) {
    host.shell_mut().drain_inspect_effects(Some(tx));
}

fn handle_inspect_focus<S: HasDesignCanvasShell>(host: &mut S, target: FocusTarget, tx: &mut Tx) {
    host.shell_mut().focus_inspect_target(target, tx);
}

/// Renders one spatially positioned frame node on `design-canvas-pane`, composing the canonical
/// host-generic `nodes::{file_node, app_node, component_node, styles_node}` views,
/// `app_actions::app_frame_menus`, `frame_helpers::app_viewport_ruler`, and `canvas_node_chrome`.
#[allow(clippy::too_many_arguments, reason = "explicit frame layout, zoom, and Rune theme tokens")]
fn render_spatial_frame<S: HasDesignCanvasShell>(
    host: &S,
    frame: &DesignFrame,
    selected: bool,
    rect: (f32, f32, f32, f32),
    zoom: f64,
    pal: &Pal,
    ty: &Type,
    motion: &Motion,
) -> El {
    let state = host.shell();
    let (sx, sy, sw, sh) = rect;
    let fid = frame.id.clone();
    let fid_drag = frame.id.clone();
    let is_entered = state.entered.as_deref() == Some(frame.id.as_str());
    let is_dimmed = state.is_frame_dimmed(&frame.id);
    let is_locked = frame.locked == Some(true);
    let presenting = state.presentation.is_some();

    let fid_enter = fid.clone();
    let fid_move = fid.clone();
    let mut wrapper = col()
        .key(format!("frame-node-{}", frame.id))
        .role("group")
        .absolute(sx, sy)
        .w(sw)
        .h(sh)
        .button_shape()
        .focusable(true)
        .focus_default(pal)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            // Pressed from the keyboard, it counts as a press in its middle.
            let (x, y) = tx.press_point().map_or((sw / 2.0, sh / 2.0), |at| (at.x, at.y));
            let (cx, cy) = (f64::from(sx) + f64::from(x), f64::from(sy) + f64::from(y));
            let shift = tx.mods().shift;
            s.shell_mut().on_frame_click(&fid, cx, cy, shift, Some(tx));
        })
        .on_double_press(move |s: &mut S| s.shell_mut().on_frame_double_click(&fid_enter))
        .on_pointer_move_local(move |s: &mut S, ev: PointerEvent, tx: &mut Tx| {
            let cx = f64::from(sx) + f64::from(ev.x);
            let cy = f64::from(sy) + f64::from(ev.y);
            s.shell_mut().on_frame_mouse_move(&fid_move, cx, cy, tx.mods().alt);
        })
        .on_hover_change(|s: &mut S, inside: bool, _| {
            if !inside {
                s.shell_mut().on_frame_mouse_leave();
            }
        })
        .on_key(|s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            let kev = canvas_key_from_rune(ev);
            s.shell_mut().handle_key(&kev, false, false, false, Some(tx))
        });

    if !is_locked && !presenting {
        wrapper = wrapper.on_drag(move |s: &mut S, drag: &mut Drag, _| {
            s.shell_mut().handle_frame_drag(&fid_drag, drag);
        });
    }

    // Press handlers make an element a button; a frame is a named group, as in React Flow.
    wrapper = wrapper.role("group");
    // The card inside already has the frame's name, so the title names one group, not two.
    if is_entered {
        wrapper = wrapper.label(format!("{} (entered)", frame.title));
    }

    if is_dimmed {
        wrapper = wrapper.opacity(DISABLED_OPACITY);
    }

    // The frame's one title row: inline rename, the title's presses and `app_actions::app_frame_menus`
    // (device, Adopt, More), drawn by the node's own card.
    let mut title_row = NodeTitleRow::default();
    if !presenting {
        title_row = NodeTitleRow {
            title: (state.renaming_frame.as_deref() == Some(frame.id.as_str()))
                .then(|| rename_field::<S>(state, pal, ty)),
            actions: frame_actions::<S>(state, frame, zoom, pal, ty, motion),
            pressable: title_presses::<S>(state, frame),
        };
    } else if has_title_row(frame.kind) && !titles_itself(state, frame) {
        // Its title row keeps its place, and the view is fitted below it.
        wrapper = wrapper.child(el().w_full().h(DESIGN_FRAME_HEADER_PX as f32));
    }

    // A card with the frame's name over `body` (`CanvasNodeChrome`), or `body` alone in a presentation.
    let card = |title_row: NodeTitleRow, tint: Option<rune::Color>, body: El| {
        if presenting {
            return el().w_full().grow(1.0).min_h(0.0).child(body);
        }
        let title = text(frame.title.clone()).font(ty.strong_plain).color(pal.text).truncate();
        let title = el().min_w(0.0).grow(1.0).child(title);
        let mut props = CanvasNodeChromeProps::new(format!("chrome-{}", frame.id), frame.title.clone(), selected, body);
        props.header_key = Some(format!("frame-header-{}", frame.id));
        props.title_slot = Some(NodeTitleRow::title(title_row.title, title_row.pressable, title));
        props.toolbar = title_row.actions;
        props.flush = true;
        props.tint = tint;
        canvas_node_chrome(props, pal, ty)
    };

    // Real host-generic canonical node view body for File / App / Component / Styles, or `canvas_node_chrome`.
    let body = match frame.kind {
        DesignFrameKind::File => {
            if state.file_nodes.contains_key(&frame.id) {
                el().key(format!("node-body-{}", frame.id)).w_full().grow(1.0).min_h(0.0).child(
                    file_frame_view_titled::<S>(
                        host,
                        &frame.id,
                        FileFrameHooks {
                            state: |s: &S, id| s.shell().file_nodes.get(id),
                            state_mut: |s: &mut S, id| s.shell_mut().file_nodes.get_mut(id),
                        },
                        title_row,
                        pal,
                        ty,
                    ),
                )
            } else {
                card(title_row, None, frame_skeleton(format!("skeleton-{}", frame.id), &frame.title, pal))
            }
        }
        DesignFrameKind::App => {
            let mut app_col = col().key(format!("node-body-{}", frame.id)).w_full().grow(1.0).min_h(0.0);
            if state.app_nodes.contains_key(&frame.id) {
                app_col = app_col.child(app_frame_view_titled::<S>(
                    host,
                    &frame.id,
                    AppFrameHooks {
                        state: |s: &S, id| s.shell().app_nodes.get(id),
                        state_mut: |s: &mut S, id| s.shell_mut().app_nodes.get_mut(id),
                    },
                    title_row,
                    pal,
                    ty,
                ));
            }
            if let Some(resize) = state.active_resize.as_ref()
                && resize.frame_id == frame.id
            {
                let breakpoints = state.app_nodes.get(&frame.id).map_or(&[][..], |a| a.page_breakpoints());
                let ruler_props = AppViewportRulerProps {
                    side: resize.side,
                    viewport: frame.viewport.unwrap_or(APP_DEFAULT_VIEWPORT),
                    scale: frame.scale.unwrap_or(1.0),
                    zoom,
                    breakpoints,
                };
                app_col = app_col.child(app_viewport_ruler(&ruler_props, pal, ty));
            }
            app_col
        }
        DesignFrameKind::Component => {
            if state.component_nodes.contains_key(&frame.id) {
                el().key(format!("node-body-{}", frame.id)).w_full().grow(1.0).min_h(0.0).child(
                    component_node_view_titled::<S>(
                        host,
                        &frame.id,
                        ComponentNodeHooks {
                            state: |s: &S, id| s.shell().component_nodes.get(id),
                            state_mut: |s: &mut S, id| s.shell_mut().component_nodes.get_mut(id),
                        },
                        title_row,
                        pal,
                        ty,
                    ),
                )
            } else {
                card(title_row, None, frame_skeleton(format!("skeleton-{}", frame.id), &frame.title, pal))
            }
        }
        DesignFrameKind::Styles => {
            let mut styles_col = col().key(format!("node-body-{}", frame.id)).w_full().grow(1.0).min_h(0.0).gap(4.0);
            if state.styles_nodes.contains_key(&frame.id) {
                styles_col = styles_col.child(styles_frame_view_for::<S>(
                    host,
                    &frame.id,
                    StylesFrameHooks {
                        state: |s: &S, id| s.shell().styles_nodes.get(id),
                        state_mut: |s: &mut S, id| s.shell_mut().styles_nodes.get_mut(id),
                    },
                    title_row,
                    pal,
                    ty,
                ));
            }
            styles_col
        }
        DesignFrameKind::Note => {
            let look = TextFieldLook {
                label: "Note text".into(),
                placeholder: "Write a note",
                font: rich_font(frame, zoom, ty),
                color: words_color(frame, pal),
            };
            // The words stand on the card itself, in the note's own colour.
            let words = canvas_text_field::<S>(state, frame, look, pal).px(12.0).pb(12.0);
            let words = col().w_full().h_full().scroll(rune::ScrollSpec::default()).child(words);
            card(title_row, frame.fill.map(|fill| design_fill(fill, pal)), words)
        }
        DesignFrameKind::Artifact => {
            let is_live = state.live.contains(&frame.id);
            let inner = if is_live {
                match state.artifact_srcs.get(&frame.id) {
                    Some(Some(src)) => {
                        let mut iframe = el()
                            .key(format!("iframe-{}", frame.id))
                            .role("document")
                            .label(src.clone())
                            .w_full()
                            .grow(1.0)
                            .fill(pal.well);
                        if !is_entered {
                            iframe = iframe.inert();
                        }
                        iframe
                    }
                    Some(None) => {
                        let fid_rm = frame.id.clone();
                        missing_frame(
                            &format!("artifact-{}", frame.id),
                            None,
                            "Visual no longer available",
                            move |s: &mut S, _: &mut Tx| {
                                s.shell_mut().remove_frames(std::slice::from_ref(&fid_rm));
                            },
                            pal,
                            ty,
                        )
                    }
                    None => frame_skeleton(format!("skeleton-{}", frame.id), &frame.title, pal),
                }
            } else {
                frame_skeleton(format!("skeleton-{}", frame.id), &frame.title, pal)
            };
            card(title_row, None, inner)
        }
        DesignFrameKind::Image => {
            let img = image_body::<S>(state, frame, pal, ty);
            card(title_row, None, img)
        }
        _ => card(title_row, None, el()),
    };

    wrapper = wrapper.child(body);

    if selected && !is_locked && !presenting && state.draw_tool.is_none() {
        wrapper = resize_handles::<S>(wrapper, &frame.id, sw, sh, pal);
    }

    wrapper
}

/// The handles a selected, unlocked item is resized by.
fn resize_handles<S: HasDesignCanvasShell>(wrapper: El, frame_id: &str, sw: f32, sh: f32, pal: &Pal) -> El {
    const HANDLE: f32 = 9.0;
    let half = HANDLE / 2.0;
    let grip = |mode, left, top| ResizeGrip { mode, left, top };
    // The edges lie under the corners. Each is a strip on the frame's edge without a look of its own.
    let edges = [
        ("left", "Resize left", grip(AppResizeMode::Left, true, false), [-half, 0.0, HANDLE, sh]),
        ("right", "Resize right", grip(AppResizeMode::Right, false, false), [sw - half, 0.0, HANDLE, sh]),
        ("top", "Resize top", grip(AppResizeMode::Top, false, true), [0.0, -half, sw, HANDLE]),
        ("bottom", "Resize bottom", grip(AppResizeMode::Bottom, false, false), [0.0, sh - half, sw, HANDLE]),
    ];
    let corners = [
        ("corner-top-left", "Resize top left corner", true, true),
        ("corner-top-right", "Resize top right corner", false, true),
        ("corner-bottom-left", "Resize bottom left corner", true, false),
        ("corner", "Resize corner", false, false),
    ];
    let handle = |key: &str, label: &str, grip: ResizeGrip, [x, y, w, h]: [f32; 4]| {
        let id = frame_id.to_owned();
        el().key(format!("resize-handle-{key}-{frame_id}"))
            .role("separator")
            .label(label)
            .absolute(x, y)
            .size(w, h)
            .raise()
            .on_drag(move |s: &mut S, drag: &mut Drag, _| s.shell_mut().handle_resize_handle_drag(&id, grip, drag))
    };
    let mut wrapper = wrapper;
    for (key, label, grip, place) in edges {
        wrapper = wrapper.child(handle(key, label, grip, place));
    }
    for (key, label, left, top) in corners {
        let (x, y) = (if left { 0.0 } else { sw } - half, if top { 0.0 } else { sh } - half);
        let corner = handle(key, label, grip(AppResizeMode::Corner, left, top), [x, y, HANDLE, HANDLE])
            .radius(2.0)
            .fill(pal.background);
        wrapper = wrapper.child(pal.elevation.control.iter().map(to_shadow).fold(corner, El::box_shadow));
    }
    wrapper
}

fn frame_name(frame: &DesignFrame) -> &str {
    if frame.title.is_empty() { "frame" } else { &frame.title }
}

fn full_window_button<S: HasDesignCanvasShell>(frame: &DesignFrame, pal: &Pal, ty: &Type) -> El {
    let id = frame.id.clone();
    Button::<S>::new(format!("full-window-btn-{id}"), format!("Open {} in a full window", frame_name(frame)))
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::MAXIMIZE_2)
        .icon_only()
        .on_press(move |s: &mut S, tx: &mut Tx| {
            let shell = s.shell_mut();
            shell.start_present(Some(&id), true);
            shell.focus_canvas(Some(tx), false);
        })
        .build(pal, ty)
        .help("Open full window")
}

const fn export_format_label(format: DesignExportFormat) -> &'static str {
    match format {
        DesignExportFormat::Png => "PNG image",
        DesignExportFormat::Pdf => "PDF",
        DesignExportFormat::Source => "Original file",
    }
}

/// A frame's Download menu: its formats, and how its PDF is laid out.
fn download_menu<S: HasDesignCanvasShell>(
    state: &DesignCanvasShell,
    frame: &DesignFrame,
    motion: &Motion,
    pal: &Pal,
    ty: &Type,
) -> El {
    let key = format!("download-btn-{}", frame.id);
    let formats = design_export_formats(frame.kind);
    let mut entries: Vec<MenuEntry> = formats
        .iter()
        .map(|format| MenuEntry::Item(MenuItem::new(format.as_str(), export_format_label(*format))))
        .collect();
    if formats.contains(&DesignExportFormat::Pdf) && frame.kind != DesignFrameKind::App {
        let radio = |id: &str, label: &str, checked| MenuEntry::Radio { item: MenuItem::new(id, label), checked };
        let a4 = frame.paper == Some(DesignPaper::A4);
        let fixed = frame.print_mode == Some(DesignPrintMode::Fixed);
        entries.extend([
            MenuEntry::Separator,
            MenuEntry::Label("PDF paper".into()),
            radio("letter", "Letter", !a4),
            radio("a4", "A4", a4),
            MenuEntry::Label("PDF layout".into()),
            radio("flow", "Flow to the paper", !fixed),
            radio("fixed", "Fixed at design width", fixed),
        ]);
    }
    let toggled = key.clone();
    let trigger = Button::<S>::new(key.clone(), format!("Download {}", frame_name(frame)))
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::DOWNLOAD)
        .icon_only()
        .on_press(move |s: &mut S, _| s.shell_mut().text.menus.toggle(&toggled))
        .build(pal, ty)
        .help("Download");
    let id = frame.id.clone();
    let choose: MenuChoose<S> = Rc::new(move |s: &mut S, picked: &str, _: &mut Tx| {
        let shell = s.shell_mut();
        match picked {
            "letter" => shell.edit_item(&id, DesignItemEdit::Paper(DesignPaper::Letter)),
            "a4" => shell.edit_item(&id, DesignItemEdit::Paper(DesignPaper::A4)),
            "flow" => shell.edit_item(&id, DesignItemEdit::PrintMode(DesignPrintMode::Flow)),
            "fixed" => shell.edit_item(&id, DesignItemEdit::PrintMode(DesignPrintMode::Fixed)),
            _ => {
                if let Some(format) = formats.iter().find(|format| format.as_str() == picked) {
                    shell.download_frame(&id, *format);
                }
            }
        }
    });
    let menus: MenuAccess<S> = Rc::new(|s| &mut s.shell_mut().text.menus);
    button_menu(&key, trigger, "Download", entries, &state.text.menus, menus, choose, motion, pal, ty)
}

/// Whether the frame's own node draws its title row, with the canvas's actions in it.
fn titles_itself(state: &DesignCanvasShell, frame: &DesignFrame) -> bool {
    match frame.kind {
        DesignFrameKind::File => state.file_nodes.contains_key(&frame.id),
        DesignFrameKind::App => state.app_nodes.contains_key(&frame.id),
        DesignFrameKind::Component => state.component_nodes.contains_key(&frame.id),
        _ => false,
    }
}

/// What a frame's title does (`FrameTitle`): a click selects, a drag moves the frame and a
/// double-click renames it. The comment and inspect tools take the frame's presses as they come.
fn title_presses<S: HasDesignCanvasShell>(
    state: &DesignCanvasShell,
    frame: &DesignFrame,
) -> Option<Box<dyn FnOnce(El) -> El>> {
    if state.commenting || state.is_inspect_active() || state.presentation.is_some() {
        return None;
    }
    let locked = frame.locked == Some(true);
    let (id, click, drag_id) = (frame.id.clone(), frame.id.clone(), frame.id.clone());
    Some(Box::new(move |title: El| {
        let title = title
            .key(format!("frame-title-{id}"))
            .on_press(move |s: &mut S, tx: &mut Tx| {
                let shift = tx.mods().shift;
                s.shell_mut().on_frame_click(&click, 0.0, 0.0, shift, Some(tx));
            })
            .on_double_press(move |s: &mut S, tx: &mut Tx| s.shell_mut().start_rename_frame(&id, Some(tx)))
            .role("none");
        if locked {
            return title;
        }
        title.on_drag(move |s: &mut S, drag: &mut Drag, _| s.shell_mut().handle_frame_drag(&drag_id, drag))
    }))
}

/// The drawn width a live app frame's title row needs for its four icon buttons and padding,
/// then what Adopt adds, then what the device's name adds over its icon.
const APP_HEADER_ICONS_PX: f64 = 160.0;
const APP_HEADER_ADOPT_PX: f64 = 64.0;
const APP_HEADER_DEVICE_NAME_PX: f64 = 64.0;

/// A frame's own actions (`FrameActions`): full window, download, and an app page's menus.
fn frame_actions<S: HasDesignCanvasShell>(
    state: &DesignCanvasShell,
    frame: &DesignFrame,
    zoom: f64,
    pal: &Pal,
    ty: &Type,
    motion: &Motion,
) -> Option<El> {
    let mut header = row().key(format!("frame-actions-{}", frame.id)).items_center().gap(4.0);
    let mut any = false;
    if matches!(frame.kind, DesignFrameKind::File | DesignFrameKind::Artifact | DesignFrameKind::Image) {
        any = true;
        header = header.child(full_window_button::<S>(frame, pal, ty));
        if !design_export_formats(frame.kind).is_empty() {
            header = header.child(download_menu::<S>(state, frame, motion, pal, ty));
        }
    }

    if frame.kind == DesignFrameKind::App && state.design_live {
        any = true;
        let dir_info = state.direction_info(&frame.id);
        // The title row is not scaled with the canvas, so a frame drawn narrow first shows its
        // device as an icon, then folds Dark and Download into More, and Adopt last.
        let drawn = frame.w * zoom;
        let icons = if dir_info.is_some() { APP_HEADER_ICONS_PX + APP_HEADER_ADOPT_PX } else { APP_HEADER_ICONS_PX };
        let compact = frame.w < APP_COMPACT_HEADER_PX || drawn < APP_HEADER_ICONS_PX;
        let fold = compact || drawn < icons;
        let device_icon = fold || drawn < icons + APP_HEADER_DEVICE_NAME_PX;
        let device_prefix = format!("app-device-{}", frame.id);
        let fid_dev_hover = frame.id.clone();
        let fid_dev_focus = frame.id.clone();
        let device_el = el()
            .key(format!("frame-device-slot-{}", frame.id))
            .on_hover_change(move |s: &mut S, inside: bool, _| {
                let sh = s.shell_mut();
                if inside {
                    sh.hovered_device_menu_frame = Some(fid_dev_hover.clone());
                    sh.prepare_device_menu_frame(&fid_dev_hover, false);
                } else if sh.hovered_device_menu_frame.as_deref() == Some(fid_dev_hover.as_str()) {
                    sh.hovered_device_menu_frame = None;
                }
            })
            .on_focus_within_change(move |s: &mut S, within: bool, _| {
                if within {
                    s.shell_mut().prepare_device_menu_frame(&fid_dev_focus, true);
                }
            })
            .child(app_device_menu::<S>(
                &device_prefix,
                frame,
                device_icon,
                state.device_menu_state_for(&frame.id),
                |s: &mut S| &mut s.shell_mut().active_device_menu,
                |s: &mut S, vp, tx| s.shell_mut().handle_app_device_viewport(vp, tx),
                motion,
                pal,
                ty,
            ));
        header = header.child(device_el);
        // A narrow frame folds these two into More.
        if !fold {
            let dark = frame.color_scheme == Some(DesignColorScheme::Dark);
            let id = frame.id.clone();
            header = header
                .child(
                    Button::<S>::new(format!("frame-dark-btn-{id}"), format!("Show {} dark", frame_name(frame)))
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&lucide::MOON)
                        .icon_only()
                        .pressed(dark)
                        .on_press(move |s: &mut S, _| {
                            s.shell_mut().set_frame_color_scheme(&id, (!dark).then_some(DesignColorScheme::Dark));
                        })
                        .build(pal, ty)
                        .help("Dark"),
                )
                .child(download_menu::<S>(state, frame, motion, pal, ty));
        }

        let can_ready = can_mark_ready_for_dev(frame.kind);
        let download_formats: Vec<(String, String)> = design_export_formats(frame.kind)
            .iter()
            .map(|fmt| (fmt.as_str().to_owned(), export_format_label(*fmt).to_owned()))
            .collect();
        let more_options = AppMoreOptions {
            platform: if state.is_mac { KeyboardPlatform::Darwin } else { KeyboardPlatform::Linux },
            compact,
            has_check_consistency: true,
            has_explore: true,
            has_toggle_ready: can_ready,
            has_reconfirm_ready: can_ready,
            has_handoff_pr: can_ready,
            ready_status: Some(state.ready_status_for(frame)),
            has_adopt: dir_info.is_some(),
            direction: dir_info,
            composer_input_key: Some("composer-input".to_owned()),
            folded: fold
                .then(|| AppMoreFolded { dark: frame.color_scheme == Some(DesignColorScheme::Dark), download_formats }),
        };
        let more_prefix = format!("app-more-{}", frame.id);
        let fid_more_hover = frame.id.clone();
        let fid_more_focus = frame.id.clone();
        let more_el = el()
            .key(format!("frame-more-slot-{}", frame.id))
            .on_hover_change(move |s: &mut S, inside: bool, _| {
                let sh = s.shell_mut();
                if inside {
                    sh.hovered_more_menu_frame = Some(fid_more_hover.clone());
                    sh.prepare_more_menu_frame(&fid_more_hover, false);
                } else if sh.hovered_more_menu_frame.as_deref() == Some(fid_more_hover.as_str()) {
                    sh.hovered_more_menu_frame = None;
                }
            })
            .on_focus_within_change(move |s: &mut S, within: bool, _| {
                if within {
                    s.shell_mut().prepare_more_menu_frame(&fid_more_focus, true);
                }
            })
            .child(app_more_menu::<S>(
                &more_prefix,
                frame,
                &more_options,
                state.more_menu_state_for(&frame.id),
                state.app_adopt.state(),
                |s: &mut S| &mut s.shell_mut().active_more_menu,
                |s: &mut S, act, tx| s.shell_mut().handle_app_more_action(act, tx),
                motion,
                pal,
                ty,
            ));
        header = header.child(more_el);
    }

    any.then_some(header)
}

/// Composes the canonical `panels::side_panel::design_side_panel_view` with the canonical
/// `panels::consistency_panel::design_consistency_panel_view` in its Checks slot and real `TweaksTab`.
fn render_composed_side_panel<S: HasDesignCanvasShell>(host: &S, pal: &Pal, ty: &Type, motion: &Motion) -> El {
    let design_live = host.shell().design_live;
    let panel_el = design_side_panel_view(
        host,
        DesignSidePanelHooks {
            state: |s: &S| &s.shell().side_panel,
            state_mut: |s: &mut S| &mut s.shell_mut().side_panel,
            on_tab: |s: &mut S, tab| {
                let sh = s.shell_mut();
                sh.set_panel(DesignPanelState { open: true, tab });
                sh.sync_effects();
            },
            on_tidy: |s: &mut S| {
                s.shell_mut().tidy();
            },
            on_copy_image: |s: &mut S| {
                s.shell_mut().copy_image();
            },
            on_remove_measure: |s: &mut S, frame_id: String, measure_id: String| {
                s.shell_mut().remove_kept_measure(&frame_id, &measure_id, true, None);
            },
            on_toggle_ready: |s: &mut S, frame_id: String| {
                s.shell_mut().toggle_ready_for_dev(&frame_id);
            },
            on_reconfirm_ready: |s: &mut S, frame_id: String| {
                s.shell_mut().reconfirm_ready_for_dev(&frame_id);
            },
            on_handoff_pr: |s: &mut S, frame_id: String| {
                if !s.shell_mut().handoff_pr(&frame_id, None) {
                    s.shell_mut().announce("Could not add handoff chip.");
                }
            },
            on_select: |s: &mut S, ids: Vec<String>| {
                let sh = s.shell_mut();
                sh.selection = ids.into_iter().collect();
                sh.sync_effects();
            },
            on_item: |s: &mut S, frame_id: String, edit| s.shell_mut().edit_item(&frame_id, edit),
            on_reorder: |s: &mut S, frame_id: String, target_id: String, place| {
                s.shell_mut().reorder_frame_layer(&frame_id, &target_id, place);
            },
            on_step: |s: &mut S, frame_id: String, dir| {
                s.shell_mut().step_frame_layer(&frame_id, dir);
            },
            checks: design_live.then_some(|s: &S, p: &Pal, t: &Type| {
                design_consistency_panel_view(
                    s,
                    DesignConsistencyPanelHooks {
                        state: |s: &S| &s.shell().consistency_panel,
                        title_of: |s: &S, fid: &str| {
                            s.shell()
                                .shown_doc()
                                .and_then(|d| d.frames.into_iter().find(|f| f.id == fid).map(|f| f.title))
                                .unwrap_or_else(|| "frame".to_owned())
                        },
                        on_check: |s: &mut S, _tx: &mut Tx| {
                            let sh = s.shell_mut();
                            if sh.consistency_results.is_some() {
                                sh.check_consistency_again();
                            } else {
                                sh.check_consistency(None);
                            }
                        },
                        on_show: |s: &mut S, ex: OffScaleExample, _group: OffScaleGroup, _tx: &mut Tx| {
                            s.shell_mut().show_consistency_example(&ex);
                        },
                        on_drift: |s: &mut S, drift: ConsistencyDrift, dir: PanelDriftDirection, _tx: &mut Tx| {
                            let core_drift = CodeDrift {
                                token: drift.token,
                                design_value: drift.design_value,
                                css_var: drift.css_var,
                                live_value: drift.live_value,
                                frames: drift.frames,
                            };
                            let core_dir = match dir {
                                PanelDriftDirection::Code => DriftDirection::Code,
                                PanelDriftDirection::DesignMd => DriftDirection::DesignMd,
                            };
                            s.shell_mut().add_drift_chip(&core_drift, &drift.app_root, &drift.design_md_path, core_dir);
                        },
                        on_fix_all: |s: &mut S, _tx: &mut Tx| {
                            s.shell_mut().add_fix_all_chip();
                        },
                        on_add_group: |s: &mut S, group: OffScaleGroup, _tx: &mut Tx| {
                            s.shell_mut().add_consistency_group_chip(&group);
                        },
                    },
                    p,
                    t,
                )
            }),
            tweaks: Some(DesignSidePanelTweaksHooks {
                on_action: |s: &mut S, frame_id: String, action: String| {
                    s.shell_mut().run_tweak_action(&frame_id, &action)
                },
                on_send: |s: &mut S, frame_id: String, note: String| {
                    s.shell_mut().send_tweaks_to_aiden(&frame_id, note)
                },
                on_make_default: |s: &mut S, frame_id: String| {
                    s.shell_mut().make_tweaks_default(&frame_id);
                },
                on_show_all: |s: &mut S, frame_id: String| {
                    s.shell_mut().show_tweak_versions(&frame_id);
                },
                on_change: |s: &mut S| s.shell_mut().side_panel_tweaks_changed(),
            }),
        },
        motion,
        pal,
        ty,
    );

    el().key("design-side-panel-host")
        .h_full()
        .on_key(|s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            let kev = canvas_key_from_rune(ev);
            s.shell_mut().handle_key(&kev, false, false, true, Some(tx))
        })
        .child(panel_el)
}

fn render_open_menu<S: HasDesignCanvasShell>(
    host: &S,
    doc: &DesignCanvas,
    which: &OpenMenu,
    motion: &Motion,
    pal: &Pal,
    ty: &Type,
) -> El {
    let state = host.shell();
    let (key, anchor, label, entries) = match which {
        OpenMenu::PagePicker => ("page", "page-picker-trigger", "Pages", page_menu_entries(state, doc)),
        OpenMenu::AddStylesSubmenu => {
            let apps = state.styleable_apps();
            let entries = apps.iter().map(|(root, name)| MenuEntry::Item(MenuItem::new(root, name))).collect();
            ("add-styles-app", TOOLBAR_ADD_KEY, "Styles frame", entries)
        }
    };
    let pages = *which == OpenMenu::PagePicker;
    let choose = move |s: &mut S, picked: &str, tx: &mut Tx| {
        let shell = s.shell_mut();
        shell.open_menu = None;
        if !pages {
            shell.add_styles_frame(picked);
            return;
        }
        match picked {
            "new" => shell.add_new_page(),
            "rename" => shell.open_rename_page(Some(tx)),
            "duplicate" => shell.duplicate_current_page(),
            "move-up" => shell.move_current_page(-1),
            "move-down" => shell.move_current_page(1),
            "delete" => shell.delete_current_page(),
            "check-consistency" => shell.check_consistency(None),
            page => {
                if let Some(id) = page.strip_prefix("radio-") {
                    shell.show_page(id);
                }
            }
        }
    };
    menu(
        key,
        anchor,
        &entries,
        state.open_menu_row,
        MenuHandlers {
            select: Rc::new(choose),
            highlight: Rc::new(|s: &mut S, row| s.shell_mut().open_menu_row = row),
            dismiss: Box::new(|s: &mut S, _: &mut Tx| s.shell_mut().open_menu = None),
        },
        motion,
        pal,
        ty,
    )
    .label(label)
}

/// The page menu's rows (`PagePicker`).
fn page_menu_entries(state: &DesignCanvasShell, doc: &DesignCanvas) -> Vec<MenuEntry> {
    let current = state.page_id();
    let full = !can_add_page(doc);
    let item = |id: &str, label: &str, off: bool| MenuEntry::Item(MenuItem::new(id, label).disabled(off));
    let mut entries = vec![MenuEntry::Label("Pages".to_owned())];
    for page in &doc.pages {
        let mut row = MenuItem::new(&format!("radio-{}", page.id), &page.name)
            .spoken(state.page_picker_row_label(doc, &page.id, &page.name));
        if let Some(chats) = page_chats_label(doc, &page.id, &state.chat_id) {
            row = row.detail(chats);
        }
        entries.push(MenuEntry::Radio { item: row, checked: page.id == current });
    }
    entries.extend([
        MenuEntry::Separator,
        item("new", "New page", full),
        item("rename", "Rename page…", false),
        item("duplicate", "Duplicate page", full),
        item("move-up", "Move up", doc.pages.first().is_some_and(|p| p.id == current)),
        item("move-down", "Move down", doc.pages.last().is_some_and(|p| p.id == current)),
    ]);
    if state.design_live {
        entries.extend([MenuEntry::Separator, item("check-consistency", "Check consistency on this page", false)]);
    }
    entries.extend([
        MenuEntry::Separator,
        MenuEntry::Item(MenuItem::new("delete", "Delete page").tone(MenuTone::Red).disabled(doc.pages.len() <= 1)),
    ]);
    entries
}

fn render_rename_page_dialog<S: HasDesignCanvasShell>(host: &S, motion: &Motion, pal: &Pal, ty: &Type) -> El {
    let state = host.shell();
    let mut dialog_state = DialogState::new();
    dialog_state.open = true;
    let field = input_submitting(
        "rename-page-input",
        "Page name",
        &state.rename_page_edit,
        |s: &mut S| &mut s.shell_mut().rename_page_edit,
        "",
        (false, false),
        Focus { focused: state.rename_page_focused, set: |s: &mut S, on| s.shell_mut().rename_page_focused = on },
        Some(|s: &mut S, _: &mut Tx| s.shell_mut().commit_rename_page()),
        pal,
        ty,
    );
    let close = |s: &mut S, _: &mut Tx| s.shell_mut().rename_page_open = false;
    let footer = row()
        .gap(8.0)
        .child(Button::new("rename-page-cancel", "Cancel").variant(Variant::Filled).on_press(close).build(pal, ty))
        .child(
            Button::new("rename-page-save", "Rename")
                .variant(Variant::Accent)
                .disabled(state.rename_page_edit.text.trim().is_empty())
                .on_press(|s: &mut S, _| s.shell_mut().commit_rename_page())
                .build(pal, ty),
        );
    dialog(
        DialogFrame {
            key: "rename-page-dialog",
            title: "Rename page",
            description: None,
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: (state.view_size.0 as f32, state.view_size.1 as f32),
        },
        &dialog_state,
        field,
        Some(footer),
        close,
        motion,
        pal,
        ty,
    )
}

fn kept_measures_hooks<S: HasDesignCanvasShell>() -> KeptMeasuresViewHooks<S> {
    KeptMeasuresViewHooks {
        state: |s: &S| &s.shell().kept_measures,
        state_mut: |s: &mut S| &mut s.shell_mut().kept_measures,
        on_focus_canvas: Some(|s: &mut S, _, tx: &mut Tx| s.shell_mut().settle_kept_popover(Some(tx))),
    }
}
