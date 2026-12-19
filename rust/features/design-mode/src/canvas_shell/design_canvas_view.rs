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
use aiden_design_core::ready_for_dev::can_mark_ready_for_dev;
use aiden_design_core::schema::{
    DesignCanvas, DesignColorScheme, DesignCommentState, DesignFrame, DesignFrameKind, DesignPaper, DesignPrintMode,
    frames_on_page, is_design_line as is_line,
};
use aiden_icons::lucide;
use aiden_keymap::KeyboardPlatform;
use aiden_theme::generated::RADII;
use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{MenuEntry, MenuItem};
use aiden_ui::components::toast_view::toaster;
use aiden_ui::pal::{CLEAR, Tone};
use aiden_ui::{FocusExt, Motion, Pal, Type};
use rune::{
    Align, Drag, El, KeyEvent, MagnifyEvent, PointerEvent, Side, Tx, WheelEvent, col, el, row, text, text_input,
};

use crate::app_actions::app_frame_menus::{AppMoreFolded, AppMoreOptions, app_device_menu, app_more_menu};
use crate::canvas_core::canvas_controls::{
    CanvasNodeChromeProps, CanvasZoomControlsProps, canvas_node_chrome, canvas_zoom_controls,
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
use crate::nodes::shared::NodeTitleRow;
use crate::nodes::shared::sr_only;
use crate::nodes::styles_node::{StylesFrameHooks, styles_frame_view_for};
use crate::panels::consistency_panel::{
    DesignConsistencyPanelHooks, DriftDirection as PanelDriftDirection, design_consistency_panel_view,
};
use crate::panels::find::{DesignFindHooks, design_find_view};
use crate::panels::layout::LAYOUT_EXPAND_KEY;
use crate::panels::menu_button::{MenuAccess, MenuChoose, menu_button as button_menu};
use crate::panels::side_panel::{DesignSidePanelHooks, DesignSidePanelTweaksHooks, design_side_panel_view};
use crate::panels::toolbar::{DesignAddKind, DesignToolChoice, DesignToolbarHooks, design_toolbar_view};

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
    /// Whether this view is drawn for a picture of the canvas: no toolbars, pins, panels or toasts
    /// (`data-capturing`).
    fn hides_chrome(&self) -> bool {
        false
    }
}

/// Below this canvas width the chrome's text buttons show their icons only.
const ICON_CHROME_WIDTH: f64 = 900.0;
/// Below this canvas width the tools and the canvas actions take a row each.
const STACKED_CHROME_WIDTH: f64 = 480.0;
/// Where the folded buttons float: below the 40 px bar and its 8 px gap.
const FLOATING_CHROME_TOP: f32 = 48.0;

/// A canvas chrome button: its label, or only its icon (still named by the label) when compact.
fn chrome_button<S: 'static>(
    key: &'static str,
    label: impl Into<String>,
    glyph: &'static rune::Icon,
    compact: bool,
) -> Button<S> {
    let button = Button::new(key, label).variant(Variant::Bar).size(Size::Small);
    if compact { button.icon(glyph).icon_only() } else { button }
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
        .py(if state.presentation.is_some() { 0.0 } else { 8.0 })
        .gap(8.0)
        .focusable(true)
        .focus_default(pal)
        .on_key(|s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            let kev = canvas_key_from_rune(ev);
            s.shell_mut().handle_key(&kev, false, false, false, Some(tx))
        });

    // Top chrome bar composing canonical `DesignToolbar` + `DesignFind` + canvas actions (hidden while presenting).
    if !presenting {
        let [page, tools, comment, all_comments] = render_composed_toolbar(host, doc, pal, ty, motion);
        let actions = render_actions_toolbar(host, pal, ty, motion);
        let strip = row().key("design-canvas-toolbar-strip").items_center().gap(4.0);
        let mut bar = row().min_h(40.0).items_center().gap(8.0);
        if state.view_size.0 < STACKED_CHROME_WIDTH {
            // The tools fill a 320 px canvas, so everything else floats over the pane below them
            // and the pane keeps its place.
            let group = |key: &str| {
                row()
                    .key(key.to_owned())
                    .items_center()
                    .gap(4.0)
                    .padding(4.0)
                    .radius(RADII.button)
                    .fill(pal.glass)
                    .paint_order(1)
            };
            let left = group("design-canvas-chrome-left").child(page).child(comment).child(all_comments);
            bar = bar
                .child(strip.child(tools))
                .child(left.pin(Some(0.0), Some(FLOATING_CHROME_TOP), None, None))
                .child(group("design-canvas-chrome-right").child(actions).pin(
                    None,
                    Some(FLOATING_CHROME_TOP),
                    Some(0.0),
                    None,
                ));
        } else {
            bar = bar
                .justify_between()
                .child(strip.child(page).child(tools).child(comment).child(all_comments))
                .child(actions);
        }
        // The pane runs edge to edge, as `StudioCanvas` does; only the chrome is inset. The bar
        // stays above the pane, which its floating groups lie over.
        region = region.child(row().w_full().px(8.0).paint_order(1).child(bar.key("design-canvas-top-bar").w_full()));
    }

    // Persistent save error banner (when !presenting && status == Error).
    if !presenting && state.sync.view().status == DesignCanvasStatus::Error {
        region = region.child(row().w_full().px(8.0).child(render_save_error_banner(host, pal, ty)));
    }

    // Empty state.
    if page_frames.is_empty() && !presenting {
        region = region.child(
            col()
                .key("design-canvas-empty")
                .padding(16.0)
                .gap(8.0)
                .items_center()
                .child(text("Ask Aiden to design something, or add a note.").font(ty.regular).color(pal.text2))
                .child(
                    Button::new("empty-add-note", "Note")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .on_press(|s: &mut S, tx: &mut Tx| {
                            if s.shell_mut().add_note(Some(tx)).is_none() {
                                s.shell_mut().announce("Could not add note.");
                            }
                        })
                        .build(pal, ty),
                ),
        );
    }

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
        .instant_changes()
        .on_press_tx(|s: &mut S, tx: &mut Tx| {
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
        let mut mm = row()
            .key("design-minimap")
            .role("region")
            .label("Minimap")
            .gap(4.0)
            .padding(6.0)
            .radius(RADII.card)
            .fill(pal.popover)
            .absolute(12.0, (state.view_size.1 - 120.0).max(12.0) as f32)
            .raise();
        for node in &nodes {
            let err = state.frame_has_error(&node.id);
            let tone = if err { pal.status(Tone::Red).surface } else { pal.control };
            let label = if err {
                format!("minimap-node:{} design-minimap-error", node.id)
            } else {
                format!("minimap-node:{}", node.id)
            };
            mm = mm.child(
                el().key(format!("minimap-node-{}", node.id))
                    .role("img")
                    .label(label)
                    .size(20.0, 14.0)
                    .radius(RADII.control)
                    .fill(tone),
            );
        }
        surface = surface.child(mm);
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
        .pin(None, None, Some(4.0), Some(4.0))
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

    region = region.child(surface);

    // Active dialogs / popovers / open menus (painted above canvas surface).
    if let Some(menu) = &state.open_menu {
        region = region.child(render_open_menu(host, doc, menu, pal, ty));
    }
    if state.rename_page_open {
        region = region.child(render_rename_page_dialog(host, pal, ty));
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
) -> [El; 4] {
    let state = host.shell();
    let viewport = (state.view_size.0 as f32, state.view_size.1 as f32);
    let compact = state.view_size.0 < ICON_CHROME_WIDTH;

    // Real canonical `panels::toolbar::design_toolbar_view` (Note, Select, Hand, Add menu, ComponentCardPicker).
    let toolbar_open =
        state.toolbar.add_menu_open || state.toolbar.picker.open || state.toolbar.route_picker.dialog.open;
    let mut canonical_toolbar = el()
        .min_h(if toolbar_open { 260.0 } else { 36.0 })
        .min_w(if toolbar_open {
            260.0
        } else if compact {
            0.0
        } else {
            240.0
        })
        .child(design_toolbar_view(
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
            viewport,
            motion,
            pal,
            ty,
        ));
    if toolbar_open {
        canonical_toolbar = canonical_toolbar.raise();
    }

    let page_name = state.page_name();
    let open_comments = doc.comments.iter().filter(|c| c.state == DesignCommentState::Open).count();
    let all_comments_label =
        if open_comments > 0 { format!("All comments, {open_comments} open") } else { "All comments".into() };

    [
        chrome_button("page-picker-trigger", format!("Page: {page_name}"), &lucide::FILE, compact)
            .on_press(|s: &mut S, _| {
                let sh = s.shell_mut();
                sh.open_menu =
                    if sh.open_menu == Some(OpenMenu::PagePicker) { None } else { Some(OpenMenu::PagePicker) };
            })
            .build(pal, ty),
        canonical_toolbar,
        chrome_button("tool-comment", "Comment", &lucide::MESSAGE_SQUARE_PLUS, compact)
            .pressed(state.commenting)
            .on_press(|s: &mut S, _| {
                let on = !s.shell().commenting;
                s.shell_mut().set_commenting(on);
            })
            .build(pal, ty),
        chrome_button("tool-all-comments", all_comments_label, &lucide::MESSAGES_SQUARE, compact)
            .expanded(state.all_comments_open)
            .on_press(|s: &mut S, _| {
                let sh = s.shell_mut();
                sh.all_comments_open = !sh.all_comments_open;
            })
            .build(pal, ty),
    ]
}

fn render_actions_toolbar<S: HasDesignCanvasShell>(host: &S, pal: &Pal, ty: &Type, motion: &Motion) -> El {
    let state = host.shell();
    let compact = state.view_size.0 < ICON_CHROME_WIDTH;
    let mut bar = row().key("design-actions-toolbar").items_center().gap(4.0);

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
        chrome_button("action-present", "Present", &lucide::PLAY, compact)
            .aria_label("Present this page")
            .on_press(|s: &mut S, tx: &mut Tx| {
                let shell = s.shell_mut();
                shell.start_present(None, false);
                shell.focus_canvas(Some(tx), false);
            })
            .build(pal, ty),
    );
    // One button whose name and icon swap, so focus stays on it.
    if let Some(expanded) = host.canvas_expanded() {
        let (label, glyph) =
            if expanded { ("Minimize canvas", &lucide::SHRINK) } else { ("Expand canvas", &lucide::EXPAND) };
        bar = bar.child(
            chrome_button(LAYOUT_EXPAND_KEY, label, glyph, true)
                .on_press(|s: &mut S, tx: &mut Tx| s.toggle_canvas_expanded(tx))
                .build(pal, ty)
                .help(label.to_owned()),
        );
    }
    bar.child(
        chrome_button("action-side-panel", "Side panel", &lucide::PANEL_RIGHT, compact)
            .aria_label(if state.panel.open { "Hide side panel" } else { "Show side panel" })
            .pressed(state.panel.open)
            .on_press(|s: &mut S, _| {
                let sh = s.shell_mut();
                let next = DesignPanelState { open: !sh.panel.open, tab: sh.panel.tab };
                sh.set_panel(next);
                sh.sync_effects();
            })
            .build(pal, ty),
    )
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
        .padding(8.0)
        .radius(RADII.card)
        .fill(pal.status(Tone::Red).surface)
        .child(text(message).font(ty.small).color(pal.status(Tone::Red).ink));

    if refused {
        bar = bar
            .child(
                Button::new("save-error-undo", "Undo")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .on_press(|s: &mut S, _| {
                        let sh = s.shell_mut();
                        sh.sync.undo();
                        sh.sync_effects();
                    })
                    .build(pal, ty),
            )
            .child(
                Button::new("save-error-download", "Download backup")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(|s: &mut S, _| s.shell_mut().download_backup())
                    .build(pal, ty),
            )
            .child(
                Button::new("save-error-discard", "Discard & reload")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(|s: &mut S, _| {
                        let sh = s.shell_mut();
                        sh.sync.discard();
                        sh.sync_effects();
                    })
                    .build(pal, ty),
            );
    } else {
        bar = bar.child(
            Button::new("save-error-retry", "Try again")
                .variant(Variant::Filled)
                .size(Size::Small)
                .on_press(|s: &mut S, _| {
                    if !s.shell_mut().retry_save() {
                        s.shell_mut().announce("Changes couldn't be saved yet.");
                    }
                })
                .build(pal, ty),
        );
    }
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
        .radius(RADII.card)
        .fill(match (presenting, selected) {
            (true, _) => CLEAR,
            (false, true) => pal.list_selection,
            (false, false) => pal.control,
        })
        .focusable(true)
        .focus_default(pal)
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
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

    // Frame header bar composing inline rename + real `app_actions::app_frame_menus` (device, Adopt, More).
    let mut title_row = NodeTitleRow::default();
    if titles_itself(state, frame) {
        if !presenting {
            title_row = NodeTitleRow {
                title: (state.renaming_frame.as_deref() == Some(frame.id.as_str()))
                    .then(|| rename_field::<S>(state, pal, ty)),
                actions: frame_actions::<S>(state, frame, zoom, pal, ty, motion),
                pressable: title_presses::<S>(state, frame),
            };
        }
    } else if presenting && has_title_row(frame.kind) {
        // Its title row keeps its place, and the view is fitted below it.
        wrapper = wrapper.child(el().w_full().h(DESIGN_FRAME_HEADER_PX as f32));
    } else {
        wrapper = wrapper.child(render_frame_shell_header::<S>(state, frame, zoom, pal, ty, motion));
    }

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
                canvas_node_chrome(
                    CanvasNodeChromeProps::new(format!("chrome-{}", frame.id), frame.title.clone(), selected, el()),
                    pal,
                    ty,
                )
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
                canvas_node_chrome(
                    CanvasNodeChromeProps::new(format!("chrome-{}", frame.id), frame.title.clone(), selected, el()),
                    pal,
                    ty,
                )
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
                    pal,
                    ty,
                ));
            }
            styles_col
        }
        DesignFrameKind::Note => {
            let look = TextFieldLook {
                label: "Note text".into(),
                placeholder: "",
                font: rich_font(frame, zoom, ty),
                color: words_color(frame, pal),
            };
            let note_field = canvas_text_field::<S>(state, frame, look, pal)
                .fill(frame.fill.map_or(pal.input, |fill| design_fill(fill, pal)))
                .radius(RADII.control)
                .padding(6.0);
            canvas_node_chrome(
                CanvasNodeChromeProps::new(format!("chrome-{}", frame.id), frame.title.clone(), selected, note_field),
                pal,
                ty,
            )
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
                        col().gap(4.0).child(text("Visual no longer available").font(ty.small).color(pal.text2)).child(
                            Button::new(format!("remove-artifact-{}", frame.id), "Remove frame")
                                .variant(Variant::Filled)
                                .size(Size::Small)
                                .on_press(move |s: &mut S, _| {
                                    s.shell_mut().remove_frames(std::slice::from_ref(&fid_rm));
                                })
                                .build(pal, ty),
                        )
                    }
                    None => el(),
                }
            } else {
                el()
            };
            canvas_node_chrome(
                CanvasNodeChromeProps::new(format!("chrome-{}", frame.id), frame.title.clone(), selected, inner),
                pal,
                ty,
            )
        }
        DesignFrameKind::Image => {
            let img = image_body::<S>(state, frame, pal, ty);
            canvas_node_chrome(
                CanvasNodeChromeProps::new(format!("chrome-{}", frame.id), frame.title.clone(), selected, img),
                pal,
                ty,
            )
        }
        _ => canvas_node_chrome(
            CanvasNodeChromeProps::new(format!("chrome-{}", frame.id), frame.title.clone(), selected, el()),
            pal,
            ty,
        ),
    };

    wrapper = wrapper.child(body);

    if selected && !is_locked && !presenting && state.draw_tool.is_none() {
        wrapper = resize_handles::<S>(wrapper, &frame.id, sw, sh, pal);
    }

    wrapper
}

/// The handles a selected, unlocked item is resized by.
fn resize_handles<S: HasDesignCanvasShell>(wrapper: El, frame_id: &str, sw: f32, sh: f32, pal: &Pal) -> El {
    let [fid_corner, fid_right, fid_bottom] = std::array::from_fn(|_| frame_id.to_owned());
    let handle_size = 12.0_f32;
    wrapper
        .child(
            el().key(format!("resize-handle-corner-{frame_id}"))
                .role("separator")
                .label("Resize corner")
                .absolute((sw - handle_size).max(0.0), (sh - handle_size).max(0.0))
                .size(handle_size, handle_size)
                .radius(RADII.control)
                .fill(pal.accent)
                .raise()
                .on_drag(move |s: &mut S, drag: &mut Drag, _| {
                    s.shell_mut().handle_resize_handle_drag(&fid_corner, AppResizeMode::Corner, drag);
                }),
        )
        .child(
            el().key(format!("resize-handle-right-{frame_id}"))
                .role("separator")
                .label("Resize right")
                .absolute((sw - handle_size).max(0.0), ((sh - handle_size) / 2.0).max(0.0))
                .size(handle_size, handle_size)
                .raise()
                .on_drag(move |s: &mut S, drag: &mut Drag, _| {
                    s.shell_mut().handle_resize_handle_drag(&fid_right, AppResizeMode::Right, drag);
                }),
        )
        .child(
            el().key(format!("resize-handle-bottom-{frame_id}"))
                .role("separator")
                .label("Resize bottom")
                .absolute(((sw - handle_size) / 2.0).max(0.0), (sh - handle_size).max(0.0))
                .size(handle_size, handle_size)
                .raise()
                .on_drag(move |s: &mut S, drag: &mut Drag, _| {
                    s.shell_mut().handle_resize_handle_drag(&fid_bottom, AppResizeMode::Bottom, drag);
                }),
        )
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

fn render_frame_shell_header<S: HasDesignCanvasShell>(
    state: &DesignCanvasShell,
    frame: &DesignFrame,
    zoom: f64,
    pal: &Pal,
    ty: &Type,
    motion: &Motion,
) -> El {
    let mut header = row()
        .key(format!("frame-header-{}", frame.id))
        .w_full()
        .h(DESIGN_FRAME_HEADER_PX as f32)
        .items_center()
        .gap(4.0)
        .px(6.0);

    if state.renaming_frame.as_deref() == Some(frame.id.as_str()) {
        header = header.child(rename_field::<S>(state, pal, ty));
    } else {
        let title = text(frame.title.clone()).font(ty.small_strong).color(pal.text).truncate();
        let mut title = el().min_w(0.0).grow(1.0).child(title);
        if let Some(press) = title_presses::<S>(state, frame) {
            title = press(title);
        }
        header = header.child(title);
    }
    if let Some(actions) = frame_actions::<S>(state, frame, zoom, pal, ty, motion) {
        header = header.child(actions);
    }
    header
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
            .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                let shift = tx.mods().shift;
                s.shell_mut().on_frame_click(&click, 0.0, 0.0, shift, Some(tx));
            })
            .on_double_press_tx(move |s: &mut S, tx: &mut Tx| s.shell_mut().start_rename_frame(&id, Some(tx)))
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
    menu: &OpenMenu,
    pal: &Pal,
    ty: &Type,
) -> El {
    let state = host.shell();
    let mut box_el =
        col().key("design-open-menu").role("menu").gap(4.0).padding(8.0).radius(RADII.card).fill(pal.popover).raise();

    match menu {
        OpenMenu::PagePicker => {
            let cur_page = state.page_id();
            for page in &doc.pages {
                let pid = page.id.clone();
                let label = state.page_picker_row_label(doc, &page.id, &page.name);
                let checked = page.id == cur_page;
                box_el = box_el.child(
                    el().key(format!("page-radio-{}", page.id))
                        .role("menuitemradio")
                        .label(label.clone())
                        .checked(checked)
                        .focusable(true)
                        .focus_default(pal)
                        .px(8.0)
                        .py(4.0)
                        .radius(RADII.control)
                        .fill(if checked { pal.list_selection } else { aiden_ui::pal::CLEAR })
                        .on_press(move |s: &mut S| s.shell_mut().show_page(&pid))
                        .child(text(label).font(ty.small).color(pal.text)),
                );
            }
            box_el = box_el
                .child(menu_button::<S>("page-new", "New page", false, |s, _| s.shell_mut().add_new_page(), pal, ty))
                .child(menu_button::<S>(
                    "page-rename",
                    "Rename page…",
                    false,
                    |s, tx| s.shell_mut().open_rename_page(Some(tx)),
                    pal,
                    ty,
                ))
                .child(menu_button::<S>(
                    "page-duplicate",
                    "Duplicate page",
                    false,
                    |s, _| s.shell_mut().duplicate_current_page(),
                    pal,
                    ty,
                ))
                .child(menu_button::<S>(
                    "page-move-up",
                    "Move up",
                    doc.pages.first().is_some_and(|p| p.id == cur_page),
                    |s, _| s.shell_mut().move_current_page(-1),
                    pal,
                    ty,
                ))
                .child(menu_button::<S>(
                    "page-move-down",
                    "Move down",
                    doc.pages.last().is_some_and(|p| p.id == cur_page),
                    |s, _| s.shell_mut().move_current_page(1),
                    pal,
                    ty,
                ))
                .child(menu_button::<S>(
                    "page-delete",
                    "Delete page",
                    doc.pages.len() <= 1,
                    |s, _| s.shell_mut().delete_current_page(),
                    pal,
                    ty,
                ));
            if state.design_live {
                box_el = box_el.child(menu_button::<S>(
                    "page-check-consistency",
                    "Check consistency on this page",
                    false,
                    |s, _| s.shell_mut().check_consistency(None),
                    pal,
                    ty,
                ));
            }
        }

        OpenMenu::AddStylesSubmenu => {
            for (root, label) in state.styleable_apps() {
                let root_c = root.clone();
                box_el = box_el.child(menu_button::<S>(
                    format!("add-styles-app-{root}"),
                    label,
                    false,
                    move |s, _| s.shell_mut().add_styles_frame(&root_c),
                    pal,
                    ty,
                ));
            }
        }
    }

    box_el
}

fn menu_button<S: 'static>(
    key: impl Into<String>,
    label: impl Into<String>,
    disabled: bool,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
    pal: &Pal,
    ty: &Type,
) -> El {
    let mut btn = Button::<S>::new(key, label).variant(Variant::Transparent).size(Size::Small).disabled(disabled);
    if !disabled {
        btn = btn.on_press(on_press);
    }
    btn.build(pal, ty).role("menuitem")
}

fn render_rename_page_dialog<S: HasDesignCanvasShell>(host: &S, pal: &Pal, ty: &Type) -> El {
    let state = host.shell();
    col()
        .key("rename-page-dialog")
        .role("dialog")
        .label("Rename page")
        .gap(8.0)
        .padding(12.0)
        .radius(RADII.card)
        .fill(pal.popover)
        .raise()
        .child(
            text_input(&state.rename_page_edit, ty.regular)
                .key("rename-page-input")
                .label("Page name")
                .single_line()
                .caret(pal.text, pal.list_selection)
                .color(pal.text)
                .fill(pal.input)
                .radius(RADII.control)
                .padding(6.0)
                .no_focus_ring()
                .on_submit(|s: &mut S, _| s.shell_mut().commit_rename_page())
                .on_edit(|s: &mut S| &mut s.shell_mut().rename_page_edit),
        )
        .child(
            row()
                .gap(6.0)
                .child(
                    Button::new("rename-page-save", "Save")
                        .variant(Variant::Accent)
                        .size(Size::Small)
                        .on_press(|s: &mut S, _| s.shell_mut().commit_rename_page())
                        .build(pal, ty),
                )
                .child(
                    Button::new("rename-page-cancel", "Cancel")
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .on_press(|s: &mut S, _| s.shell_mut().rename_page_open = false)
                        .build(pal, ty),
                ),
        )
}

fn kept_measures_hooks<S: HasDesignCanvasShell>() -> KeptMeasuresViewHooks<S> {
    KeptMeasuresViewHooks {
        state: |s: &S| &s.shell().kept_measures,
        state_mut: |s: &mut S| &mut s.shell_mut().kept_measures,
        on_focus_canvas: Some(|s: &mut S, _, tx: &mut Tx| s.shell_mut().settle_kept_popover(Some(tx))),
    }
}
