//! Live viewport readout and CSS breakpoint ticks while resizing a live app frame
//! (`renderer/design/app-viewport-ruler.tsx`, Phase 3c, S91).

use aiden_design_core::app_frame::{AppResizeMode, AppViewport};
use aiden_theme::generated::RADII;
use aiden_ui::pal::to_shadow;
use aiden_ui::typo::TABULAR;
use aiden_ui::{Pal, Type};
use rune::{El, el, row, text};

/// JS `Math.round` (ties towards +infinity).
fn js_round_i64(x: f64) -> i64 {
    if !x.is_finite() { 0 } else { (x + 0.5).floor() as i64 }
}

/// Minimum screen-px gap between adjacent tick labels.
pub const VIEWPORT_RULER_LABEL_GAP_PX: i64 = 40;

/// One computed breakpoint tick on the viewport ruler track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewportRulerTick {
    /// CSS breakpoint width in px.
    pub width: i64,
    /// Offset in screen px from the fixed edge (`left` for Right drags, `right` for Left drags).
    pub offset_px: i64,
    /// True when measured from the right edge (Left drag).
    pub from_right: bool,
    /// Whether the tick shows its numeric label (not too close to the previous labelled tick).
    pub labelled: bool,
}

/// Computed layout for [`app_viewport_ruler`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewportRulerLayout {
    /// Active resize side.
    pub side: AppResizeMode,
    /// Screen-px width of the ruler track when dragging left or right.
    pub track_px: Option<i64>,
    /// Formatted `"{width} × {height}"` readout.
    pub readout: String,
    /// Breakpoint ticks (empty for top, bottom, or corner drags).
    pub ticks: Vec<ViewportRulerTick>,
}

/// Props for [`app_viewport_ruler`].
#[derive(Debug, Clone, PartialEq)]
pub struct AppViewportRulerProps<'a> {
    /// Which edge or corner is being dragged.
    pub side: AppResizeMode,
    /// Live viewport size in CSS px.
    pub viewport: AppViewport,
    /// Frame canvas scale.
    pub scale: f64,
    /// Canvas zoom factor.
    pub zoom: f64,
    /// Page-reported CSS width breakpoints (display only).
    pub breakpoints: &'a [i64],
}

/// Computes the readout, track width, and tick offsets for a live viewport resize ruler.
#[must_use]
pub fn compute_viewport_ruler(props: &AppViewportRulerProps<'_>) -> ViewportRulerLayout {
    let width_drag = matches!(props.side, AppResizeMode::Left | AppResizeMode::Right);
    let from_right = props.side == AppResizeMode::Left;
    let track = js_round_i64(props.viewport.width as f64 * props.scale * props.zoom);
    let mut last_label: Option<i64> = None;
    let ticks = if width_drag {
        props
            .breakpoints
            .iter()
            .map(|&width| {
                let offset_px = js_round_i64(width as f64 * props.scale * props.zoom);
                let labelled = last_label.is_none_or(|prev| offset_px - prev >= VIEWPORT_RULER_LABEL_GAP_PX);
                if labelled {
                    last_label = Some(offset_px);
                }
                ViewportRulerTick { width, offset_px, from_right, labelled }
            })
            .collect()
    } else {
        Vec::new()
    };

    ViewportRulerLayout {
        side: props.side,
        track_px: width_drag.then_some(track),
        readout: format!("{} × {}", props.viewport.width, props.viewport.height),
        ticks,
    }
}

/// Toolbar alignment corresponding to `AppViewportRulerToolbar`: `"end"` for left drags, `"start"` otherwise.
#[must_use]
pub fn viewport_ruler_toolbar_align(side: AppResizeMode) -> &'static str {
    if side == AppResizeMode::Left { "end" } else { "start" }
}

/// Renders the live viewport readout and breakpoint ticks in Rune, mirroring
/// `renderer/design/design-canvas.css` L271-324 (`--text-small` tabular numbers, `--radius-menu`,
/// popover fill and `--elevation-popover` on the readout only with 4/8 padding, 8 px ticks,
/// 20 px track).
#[must_use]
pub fn app_viewport_ruler(props: &AppViewportRulerProps<'_>, p: &Pal, t: &Type) -> El {
    let layout = compute_viewport_ruler(props);
    let width_drag = layout.track_px.is_some();
    let ruler_font = t.small.features(TABULAR).lh(t.small.size);

    let mut readout = el()
        .key("app-viewport-readout")
        .py(4.0)
        .px(8.0)
        .radius(RADII.menu)
        .fill(p.popover)
        .child(text(layout.readout.clone()).font(ruler_font).color(p.text));
    for s in p.elevation.popover {
        readout = readout.box_shadow(to_shadow(s));
    }

    let mut root = el().key("app-viewport-ruler").a11y_hidden().min_h(22.0);
    if let Some(track_px) = layout.track_px {
        let track_width = track_px.max(0) as f32;
        root = root.w(track_width).h(46.0);
        if layout.side == AppResizeMode::Left {
            // Left drags pin the readout to the right edge of the track.
            root = root.child(row().w(track_width).justify_end().child(readout));
        } else {
            root = root.child(readout);
        }
    } else {
        root = root.child(readout);
    }

    if width_drag && !layout.ticks.is_empty() {
        let track_px = layout.track_px.unwrap_or(0).max(0);
        let track_width = track_px as f32;
        let mut track = el().key("app-viewport-track").absolute(0.0, 26.0).w(track_width).h(20.0);
        for tick in &layout.ticks {
            let x_px = if tick.from_right { track_px - tick.offset_px } else { tick.offset_px };
            // Omit ticks that fall to the left of the track rather than clamping/stacking at x = 0.
            if x_px < 0 {
                continue;
            }
            let x = x_px as f32;
            let mut tick_el =
                el().key(format!("app-viewport-tick-{}", tick.width)).absolute(x, 0.0).w(1.0).h(8.0).fill(p.text3);
            if tick.labelled {
                const TICK_LABEL_SLOT_W: f32 = 64.0;
                tick_el = tick_el.child(
                    row().absolute(-TICK_LABEL_SLOT_W * 0.5, 10.0).w(TICK_LABEL_SLOT_W).justify_center().child(
                        text(tick.width.to_string())
                            .key(format!("app-viewport-tick-label-{}", tick.width))
                            .font(ruler_font)
                            .color(p.text2),
                    ),
                );
            }
            track = track.child(tick_el);
        }
        root = root.child(track);
    }

    root
}
