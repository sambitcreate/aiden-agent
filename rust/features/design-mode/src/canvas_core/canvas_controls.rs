//! Rune UI controls for the studio canvas (`renderer/canvas/canvas-tool-rail.tsx`,
//! `renderer/canvas/canvas-zoom-controls.tsx`, `renderer/canvas/canvas-node-chrome.tsx`).
//!
//! Uses `aiden-ui` buttons, `aiden-theme` tokens, and `aiden-icons` glyphs. Selection is a fill
//! and an accessibility state, never a colored border or outline; zoom limits stay keyboard
//! focusable with `aria-disabled` semantics.

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::button::{Button, Size, Variant, control_shadows, opaque_over};
use aiden_ui::{Pal, ShapeExt, Type};
use rune::{Color, El, col, el, row, text};

use crate::canvas_core::canvas_keymap::CanvasTool;
use crate::canvas_core::canvas_viewport::{CANVAS_MAX_ZOOM, CANVAS_MIN_ZOOM, format_zoom_percent};

const ZOOM_EPSILON: f64 = 1e-6;

/// Callback invoked when the user picks a canvas tool.
pub type CanvasToolChangeHandler<S> = Box<dyn Fn(&mut S, CanvasTool, &mut rune::Tx)>;

/// Callback invoked when the user activates a canvas toolbar action.
pub type CanvasActionHandler<S> = Box<dyn Fn(&mut S, &mut rune::Tx)>;

/// Callbacks for [`canvas_tool_rail`].
pub struct CanvasToolRailProps<S> {
    /// Currently active pointer tool.
    pub tool: CanvasTool,
    /// Folded Reduce Motion preference.
    pub reduced: bool,
    /// Invoked when the user switches tools.
    pub on_tool_change: CanvasToolChangeHandler<S>,
}

/// Builds the vertical tool rail (`CanvasToolRail`): a labelled toolbar of pressed tool toggles
/// advertising their keyboard shortcuts.
pub fn canvas_tool_rail<S: 'static>(props: CanvasToolRailProps<S>, p: &Pal, t: &Type) -> El {
    let on_change = std::rc::Rc::new(props.on_tool_change);
    let tools = [(CanvasTool::Select, "Select", &lucide::MOUSE_POINTER_2), (CanvasTool::Hand, "Hand", &lucide::HAND)];

    let mut rail = col()
        .key("canvas-tool-rail")
        .role("toolbar")
        .label("Canvas tools")
        .gap(4.0)
        .px(4.0)
        .py(4.0)
        .fill(opaque_over(p.glass, p.window_base))
        .button_shape();
    for shadow in control_shadows(p) {
        rail = rail.box_shadow(shadow);
    }

    for (item, label, glyph) in tools {
        let shortcut = item.shortcut();
        let cb = std::rc::Rc::clone(&on_change);
        let btn = Button::new(format!("canvas-tool-{}", item.as_str()), label)
            .variant(Variant::Bar)
            .size(Size::Small)
            .icon_only()
            .icon(glyph)
            .pressed(props.tool == item)
            .reduced(props.reduced)
            .on_press(move |s: &mut S, tx| cb(s, item, tx))
            .build(p, t)
            .shortcut_hint(shortcut)
            .help(format!("{label} ({shortcut})"));
        rail = rail.child(btn);
    }
    rail
}

/// A group of tools floating over the canvas (`glass-surface rounded-button p-1 shadow-control`).
pub(crate) fn glass_group(p: &Pal) -> El {
    // `.hit()`: a press between two buttons stays off the canvas below.
    let group =
        row().hit().items_center().gap(2.0).padding(4.0).fill(opaque_over(p.glass, p.window_base)).button_shape();
    control_shadows(p).into_iter().fold(group, El::box_shadow)
}

/// The line between two groups of tools (`mx-1 h-4 w-px`).
pub(crate) fn tool_divider(p: &Pal) -> El {
    el().w(1.0).h(16.0).mx(4.0).fill(p.separator).a11y_hidden()
}

/// Props for [`canvas_zoom_controls`].
pub struct CanvasZoomControlsProps<S> {
    /// Current zoom factor.
    pub zoom: f64,
    /// Whether the overview minimap is visible.
    pub minimap_visible: bool,
    /// Folded Reduce Motion preference.
    pub reduced: bool,
    /// Zoom in callback.
    pub on_zoom_in: CanvasActionHandler<S>,
    /// Zoom out callback.
    pub on_zoom_out: CanvasActionHandler<S>,
    /// Reset zoom to 100% callback.
    pub on_reset_zoom: CanvasActionHandler<S>,
    /// Fit all visible frames callback.
    pub on_fit_view: CanvasActionHandler<S>,
    /// Toggle overview map callback.
    pub on_toggle_minimap: CanvasActionHandler<S>,
}

/// Builds the horizontal zoom toolbar (`CanvasZoomControls`).
///
/// Zoom-in and zoom-out at the limits expose `disabled` in the accessibility tree while remaining
/// keyboard focusable (`aria-disabled`, not native `disabled`), matching the TS contract.
pub fn canvas_zoom_controls<S: 'static>(props: CanvasZoomControlsProps<S>, p: &Pal, t: &Type) -> El {
    let percent = format_zoom_percent(props.zoom);
    let at_min = props.zoom <= CANVAS_MIN_ZOOM + ZOOM_EPSILON;
    let at_max = props.zoom >= CANVAS_MAX_ZOOM - ZOOM_EPSILON;

    let mut bar = row()
        .key("canvas-zoom-controls")
        .role("toolbar")
        .label("Zoom")
        .items_center()
        .gap(2.0)
        .px(4.0)
        .py(4.0)
        .fill(opaque_over(p.glass, p.window_base))
        .button_shape();
    for shadow in control_shadows(p) {
        bar = bar.box_shadow(shadow);
    }

    let on_zoom_out = props.on_zoom_out;
    let mut zoom_out_btn = Button::new("canvas-zoom-out", "Zoom out")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon_only()
        .icon(&lucide::ZOOM_OUT)
        .reduced(props.reduced);
    if !at_min {
        zoom_out_btn = zoom_out_btn.on_press(move |s: &mut S, tx| on_zoom_out(s, tx));
    }
    let mut zoom_out = zoom_out_btn.build(p, t).shortcut_hint("-");
    if at_min {
        zoom_out = zoom_out.aria_disabled(true).opacity(DISABLED_OPACITY);
    }

    let on_reset_zoom = props.on_reset_zoom;
    let reset = Button::new("canvas-zoom-reset", percent.clone())
        .variant(Variant::Bar)
        .size(Size::Small)
        .aria_label(format!("Zoom {percent}, reset to 100%"))
        .padding(8.0)
        .reduced(props.reduced)
        .content(text(percent).font(t.small).color(p.toolbar_icon).nowrap())
        .on_press(move |s: &mut S, tx| on_reset_zoom(s, tx))
        .build(p, t)
        .min_w(48.0)
        .shortcut_hint("Shift+0");

    let on_zoom_in = props.on_zoom_in;
    let mut zoom_in_btn = Button::new("canvas-zoom-in", "Zoom in")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon_only()
        .icon(&lucide::ZOOM_IN)
        .reduced(props.reduced);
    if !at_max {
        zoom_in_btn = zoom_in_btn.on_press(move |s: &mut S, tx| on_zoom_in(s, tx));
    }
    let mut zoom_in = zoom_in_btn.build(p, t).shortcut_hint("=");
    if at_max {
        zoom_in = zoom_in.aria_disabled(true).opacity(DISABLED_OPACITY);
    }

    let on_fit_view = props.on_fit_view;
    let fit = Button::new("canvas-zoom-fit", "Fit to screen")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon_only()
        .icon(&lucide::MAXIMIZE)
        .reduced(props.reduced)
        .on_press(move |s: &mut S, tx| on_fit_view(s, tx))
        .build(p, t)
        .shortcut_hint("Shift+1");

    let on_toggle_minimap = props.on_toggle_minimap;
    let minimap = Button::new("canvas-zoom-minimap", "Overview map")
        .variant(Variant::Bar)
        .size(Size::Small)
        .icon_only()
        .icon(&lucide::MAP)
        .pressed(props.minimap_visible)
        .reduced(props.reduced)
        .on_press(move |s: &mut S, tx| on_toggle_minimap(s, tx))
        .build(p, t)
        .shortcut_hint("M");

    bar.child(zoom_out).child(reset).child(zoom_in).child(fit).child(minimap)
}

/// Props for [`canvas_node_chrome`].
pub struct CanvasNodeChromeProps {
    /// Stable Rune key for this node chrome.
    pub key: String,
    /// Accessible node name and default header title.
    pub title: String,
    /// Optional replacement element for the header title (e.g. inline rename input).
    pub title_slot: Option<El>,
    /// Whether this node is selected.
    pub selected: bool,
    /// Quiet status text displayed after the title.
    pub status: Option<String>,
    /// Optional rich status element in place of plain status text.
    pub status_el: Option<El>,
    /// The header's key, where it isn't `<key>-header`.
    pub header_key: Option<String>,
    /// Optional trailing toolbar element.
    pub toolbar: Option<El>,
    /// Fill the node's box edge-to-edge with no body padding.
    pub flush: bool,
    /// Optional background tint in place of the popover surface.
    pub tint: Option<Color>,
    /// Dimmed and marked busy while an action on the node is in flight.
    pub busy: bool,
    /// Body content rendered inside the chrome.
    pub body: El,
}

impl CanvasNodeChromeProps {
    /// Minimal chrome props with a title, selection state, and body element.
    pub fn new(key: impl Into<String>, title: impl Into<String>, selected: bool, body: El) -> Self {
        Self {
            key: key.into(),
            title: title.into(),
            title_slot: None,
            selected,
            status: None,
            status_el: None,
            header_key: None,
            toolbar: None,
            flush: false,
            tint: None,
            busy: false,
            body,
        }
    }
}

/// Shared frame chrome for studio canvas nodes (`CanvasNodeChrome`).
///
/// Selection uses a fill blend (`p.list_selection`) and accessibility `selected` state, never a
/// decorative border or outline.
pub fn canvas_node_chrome(props: CanvasNodeChromeProps, p: &Pal, t: &Type) -> El {
    let base = props.tint.unwrap_or(p.popover);
    let bg = if props.selected { opaque_over(p.list_selection, base) } else { base };

    let mut root = col()
        .key(props.key.clone())
        .role("group")
        .label(props.title.clone())
        .description(if props.selected { "selected" } else { "unselected" })
        .focus_selected(props.selected)
        .fill(bg)
        .radius(RADII.button);

    if props.flush {
        root = root.w_full().h_full().min_w(0.0);
    } else {
        root = root.min_w(160.0);
    }

    if props.busy {
        root = root.busy(true).opacity(DISABLED_OPACITY);
    }

    for shadow in control_shadows(p) {
        root = root.box_shadow(shadow);
    }

    let mut header = row()
        .key(props.header_key.unwrap_or_else(|| format!("{}-header", props.key)))
        .min_h(36.0)
        .items_center()
        .gap(8.0)
        .px(12.0);

    let title_el = props
        .title_slot
        .unwrap_or_else(|| text(props.title).font(t.strong_plain).color(p.text).min_w(0.0).grow(1.0).truncate());
    header = header.child(title_el);

    if let Some(status_el) = props.status_el {
        header = header.child(row().min_w(0.0).items_center().gap(8.0).clip_rounded(0.0).child(status_el));
    } else if let Some(status) = props.status
        && !status.is_empty()
    {
        header = header.child(
            el().key(format!("{}-status", props.key))
                .min_w(0.0)
                .clip_rounded(0.0)
                .child(text(status).font(t.small).color(p.text2).nowrap()),
        );
    }

    if let Some(toolbar) = props.toolbar {
        header = header.child(row().items_center().gap(4.0).child(toolbar));
    }

    let mut body_wrap = el().min_h(0.0).grow(1.0);
    if props.flush {
        body_wrap = body_wrap.clip_corners([0.0, 0.0, RADII.button, RADII.button]);
    } else {
        body_wrap = body_wrap.px(12.0).pb(12.0);
    }
    body_wrap = body_wrap.child(props.body);

    root.child(header).child(body_wrap)
}
