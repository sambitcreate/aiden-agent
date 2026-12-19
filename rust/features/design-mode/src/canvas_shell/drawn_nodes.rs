//! Items drawn on the canvas (`renderer/design/design-nodes.tsx`): text, shapes, artboards,
//! groups, connectors and strokes. They have no header; their words and colours are the item.

use aiden_design_core::connectors::DesignPoint;
use aiden_design_core::drawing::stroke_path;
use aiden_design_core::rich_text::{RichBlock, RichLine, parse_rich_text, rich_text_plain};
use aiden_design_core::schema::{DesignArrow, DesignColor, DesignFrame, DesignFrameKind, DesignGuide, DesignShapeKind};
use aiden_theme::config::Scheme;
use aiden_theme::statics::Cascade;
use aiden_ui::pal::to_color;
use aiden_ui::shape::ShapeExt;
use aiden_ui::{FocusExt, Pal, Type};
use rune::edit::RichStyle;
use rune::shape::{LineCap, Shape};
use rune::{
    Align, Color, Drag, El, Key, KeyEvent, PointerEvent, Span, TextStyle, Tx, canvas_with, col, el, rich, row, text,
    text_input,
};

use crate::canvas_core::canvas_adapter::DesignNode;
use crate::canvas_shell::design_canvas_state::{DesignCanvasShell, canvas_key_from_rune};
use crate::canvas_shell::design_canvas_view::HasDesignCanvasShell;
use crate::canvas_shell::drawing::oval_path;
use crate::canvas_shell::text_editing::{TextFieldLook, canvas_text_field, text_size_px};

/// Key prefix of a selected connector's end handles (`data-design-end`).
pub const END_HANDLE_KEY: &str = "design-end";

/// How strongly a fill colour tints the canvas.
const FILL_TINT: f32 = 0.18;
/// The least a line takes clicks on, in pixels across.
const LINE_HIT_PX: f64 = 14.0;
/// The most hit areas one line is split into.
const MAX_LINE_HITS: usize = 160;
/// Characters of a text item its accessible name carries.
const NAME_CHARS: usize = 80;

/// A palette colour in the current scheme. Ink and gray are the theme's text colours, the rest
/// its chart colours.
#[must_use]
pub fn design_color(color: DesignColor, pal: &Pal) -> Color {
    let chart = match color {
        DesignColor::Ink => return pal.text,
        DesignColor::Gray => return pal.text2,
        DesignColor::Blue => "--chart-1",
        DesignColor::Green => "--chart-2",
        DesignColor::Yellow => "--chart-3",
        DesignColor::Red => "--chart-4",
        DesignColor::Purple => "--chart-5",
        DesignColor::Teal => "--chart-6",
        DesignColor::Pink => "--chart-7",
    };
    chart_color(chart, pal)
}

fn chart_color(name: &str, pal: &Pal) -> Color {
    let scheme = if pal.dark { Scheme::Dark } else { Scheme::Light };
    Cascade::fallback(scheme).color(name).map_or(pal.text2, to_color)
}

/// A fill: its colour laid thinly over the canvas background.
#[must_use]
pub fn design_fill(color: DesignColor, pal: &Pal) -> Color {
    design_color(color, pal).alpha(FILL_TINT)
}

/// A font scaled to the canvas zoom.
fn canvas_font(base: TextStyle, px: f32, line: f32, zoom: f64) -> TextStyle {
    let size = px * zoom as f32;
    TextStyle { size, line_height: size * line, ..base }
}

/// Type of a note's or text item's words at this zoom.
pub(crate) fn rich_font(frame: &DesignFrame, zoom: f64, ty: &Type) -> TextStyle {
    let line = if frame.kind == DesignFrameKind::Note { 1.4 } else { 1.3 };
    canvas_font(ty.regular, text_size_px(frame), line, zoom)
}

/// Ink of a note's or text item's words.
pub(crate) fn words_color(frame: &DesignFrame, pal: &Pal) -> Color {
    frame.color.map_or(pal.text, |color| design_color(color, pal))
}

fn rich_line(line: &RichLine, font: TextStyle, color: Color, pal: &Pal) -> El {
    let (mut words, mut spans) = (String::new(), Vec::new());
    for run in line {
        let start = words.len();
        words.push_str(&run.text);
        let mut span = Span::new(start, words.len());
        if run.marks.bold == Some(true) {
            span = span.bold();
        }
        if run.marks.italic == Some(true) {
            span = span.italic();
        }
        if run.marks.href.is_some() {
            span.color = Some(pal.accent);
            span.underline = Some(pal.accent);
        } else if run.marks.underline == Some(true) {
            span.underline = Some(color);
        }
        spans.push(span);
    }
    if words.is_empty() {
        words.push(' ');
    }
    rich(words, spans).font(font).color(color).min_w(0.0).grow(1.0)
}

/// An item's Markdown, read only.
pub(crate) fn rich_words(source: &str, font: TextStyle, color: Color, pal: &Pal) -> El {
    let mut body = col().w_full().min_w(0.0);
    let item = |marker: String, line: &RichLine| {
        row()
            .w_full()
            .items_start()
            .child(text(marker).font(font).color(color).w(font.size * 1.5).a11y_hidden())
            .child(rich_line(line, font, color, pal))
    };
    for block in parse_rich_text(source) {
        body = match block {
            RichBlock::Paragraph { spans } => body.child(rich_line(&spans, font, color, pal).w_full()),
            RichBlock::Bullets { items } => items.iter().fold(body, |body, line| body.child(item("•".into(), line))),
            RichBlock::Numbers { items } => {
                items.iter().enumerate().fold(body, |body, (at, line)| body.child(item(format!("{}.", at + 1), line)))
            }
        };
    }
    body
}

/// What an item drawn on the canvas is called: its kind, and its words if it has any.
#[must_use]
pub fn drawn_label(frame: &DesignFrame) -> String {
    let words = |kind: &str, words: String| {
        let words: String = words.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(NAME_CHARS).collect();
        if words.is_empty() { kind.to_owned() } else { format!("{kind}: {words}") }
    };
    let source = frame.text.as_deref().unwrap_or("");
    match frame.kind {
        DesignFrameKind::Text => words("Text", rich_text_plain(source)),
        DesignFrameKind::Shape => words(shape_name(frame), source.to_owned()),
        DesignFrameKind::Connector if frame.arrow.is_some() => "Arrow".to_owned(),
        DesignFrameKind::Connector => "Line".to_owned(),
        DesignFrameKind::Stroke if frame.handles.is_some() => "Pen path".to_owned(),
        DesignFrameKind::Stroke => "Drawing".to_owned(),
        _ => frame.title.clone(),
    }
}

fn shape_name(frame: &DesignFrame) -> &'static str {
    if frame.shape == Some(DesignShapeKind::Oval) { "Oval" } else { "Rectangle" }
}

/// Whether this file draws the item, rather than the framed nodes with a header.
#[must_use]
pub fn is_drawn_kind(kind: DesignFrameKind) -> bool {
    matches!(
        kind,
        DesignFrameKind::Text
            | DesignFrameKind::Shape
            | DesignFrameKind::Frame
            | DesignFrameKind::Group
            | DesignFrameKind::Connector
            | DesignFrameKind::Stroke
    )
}

/// Press, drag, hover and key handling every canvas item shares.
fn item_handlers<S: HasDesignCanvasShell>(target: El, frame: &DesignFrame, at: (f32, f32)) -> El {
    let [click, enter, drag_id, hover] = std::array::from_fn(|_| frame.id.clone());
    let (sx, sy) = (f64::from(at.0), f64::from(at.1));
    let target = target
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            let (x, y) = tx.press_point().map_or((sx, sy), |at| (sx + f64::from(at.x), sy + f64::from(at.y)));
            let shift = tx.mods().shift;
            s.shell_mut().on_frame_click(&click, x, y, shift, Some(tx));
        })
        .on_double_press_tx(move |s: &mut S, tx: &mut Tx| {
            if !s.shell().is_inspect_active() {
                s.shell_mut().start_text_edit(&enter, Some(tx));
            }
        })
        .on_pointer_move_local(move |s: &mut S, ev: PointerEvent, tx: &mut Tx| {
            let (x, y) = (sx + f64::from(ev.x), sy + f64::from(ev.y));
            s.shell_mut().on_frame_mouse_move(&hover, x, y, tx.mods().alt);
        })
        .on_key(|s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            let kev = canvas_key_from_rune(ev);
            s.shell_mut().handle_key(&kev, false, false, false, Some(tx))
        });
    // A press makes a plain group a button; a canvas item stays a group, named for what it is.
    let target = target.role("group");
    if frame.locked == Some(true) {
        return target;
    }
    target.on_drag(move |s: &mut S, drag: &mut Drag, _| s.shell_mut().handle_frame_drag(&drag_id, drag))
}

/// Draws one text, shape, artboard, group, connector or stroke at its place on the pane.
pub(crate) fn drawn_node<S: HasDesignCanvasShell>(
    state: &DesignCanvasShell,
    node: &DesignNode,
    rect: (f32, f32, f32, f32),
    zoom: f64,
    pal: &Pal,
    ty: &Type,
) -> El {
    let frame = &node.data.frame;
    match frame.kind {
        DesignFrameKind::Connector | DesignFrameKind::Stroke => line_node::<S>(state, node, zoom, pal),
        _ => box_node::<S>(state, node, rect, zoom, pal, ty),
    }
}

fn box_node<S: HasDesignCanvasShell>(
    state: &DesignCanvasShell,
    node: &DesignNode,
    (sx, sy, sw, sh): (f32, f32, f32, f32),
    zoom: f64,
    pal: &Pal,
    ty: &Type,
) -> El {
    let frame = &node.data.frame;
    let scale = zoom as f32;
    let editing = state.text.editing.as_deref() == Some(frame.id.as_str());
    let mut wrapper = col()
        .key(format!("frame-node-{}", frame.id))
        .role("group")
        .label(drawn_label(frame))
        .absolute(sx, sy)
        .w(sw)
        .h(sh)
        .focusable(true)
        .focus_default(pal);
    wrapper = item_handlers::<S>(wrapper, frame, (sx, sy));

    match frame.kind {
        DesignFrameKind::Text => {
            let font = rich_font(frame, zoom, ty);
            let color = words_color(frame, pal);
            let id = frame.id.clone();
            let words = if editing {
                let look = TextFieldLook { label: "Text".into(), placeholder: "Type something", font, color };
                canvas_text_field::<S>(state, frame, look, pal)
            } else {
                rich_words(frame.text.as_deref().unwrap_or(""), font, color, pal).inert()
            };
            // The item is as tall as its words.
            wrapper = wrapper.child(el().w_full().child(words).on_layout(move |s: &mut S, [_, _, _, h]: [f32; 4]| {
                s.shell_mut().fit_text_height(&id, f64::from(h));
            }));
            if node.selected {
                let [r, w] = [4.0, 1.5];
                wrapper = wrapper.child(outline(sw, sh, r, w, pal.accent));
            }
        }
        DesignFrameKind::Shape => {
            let oval = frame.shape == Some(DesignShapeKind::Oval);
            let radius = frame.radius.unwrap_or(8.0) as f32 * scale;
            let width = frame.stroke_width.unwrap_or(2.0) as f32 * scale;
            let fill = frame.fill.map(|fill| design_fill(fill, pal));
            let line = frame.color.map(|color| design_color(color, pal));
            let base = pal.background;
            let picture = canvas_with(move |[w, h], _| {
                let mut shape = Shape::new();
                let inset = width / 2.0;
                let d = if oval { oval_path(inset, inset, w - width, h - width) } else { String::new() };
                if let Some(fill) = fill {
                    shape = if oval {
                        shape.fill_svg(&d, base).fill_svg(&d, fill)
                    } else {
                        shape.rounded_rect([0.0, 0.0, w, h], radius, base).rounded_rect([0.0, 0.0, w, h], radius, fill)
                    };
                }
                if let Some(line) = line {
                    let d = if oval { d } else { round_rect_path(inset, w - width, h - width, radius - inset) };
                    shape = shape.stroke_svg(&d, width, LineCap::Butt, line);
                }
                shape
            });
            wrapper = wrapper.child(picture.absolute(0.0, 0.0).w_full().h_full().inert().a11y_hidden());
            if node.selected {
                wrapper = wrapper.child(outline(sw, sh, if oval { 4.0 } else { radius }, 1.5, pal.accent));
            }
            let font = canvas_font(ty.regular, 14.0, 1.3, zoom);
            let label = if editing {
                let label = format!("{} label", shape_name(frame));
                let look = TextFieldLook { label, placeholder: "Label", font, color: pal.text };
                Some(canvas_text_field::<S>(state, frame, look, pal).align(Align::Center))
            } else {
                let words = frame.text.clone().filter(|words| !words.is_empty());
                words.map(|words| text(words).font(font).color(pal.text).align(Align::Center).w_full().inert())
            };
            let pad = 8.0 * scale;
            wrapper = wrapper.justify_center().items_center().padding(pad.min(sw / 4.0)).children(label);
        }
        DesignFrameKind::Frame => {
            let radius = frame.radius.unwrap_or(4.0) as f32 * scale;
            wrapper = wrapper.radius(radius).fill(pal.popover);
            if let Some(fill) = frame.fill {
                wrapper = wrapper.child(tint(design_fill(fill, pal), radius));
            }
            // Layout guides help while designing; a presentation shows the page alone.
            if let Some(guide) = frame.guide.filter(|_| state.presentation.is_none()) {
                wrapper = wrapper.child(guide_overlay(guide, scale, pal));
            }
            if node.selected {
                wrapper = wrapper.child(outline(sw, sh, radius, 1.5, pal.accent));
            }
            wrapper = wrapper.child(item_title::<S>(state, frame, node.selected, pal, ty).absolute(0.0, -24.0));
        }
        _ => {
            let fill = if node.selected { pal.list_selection } else { pal.control.alpha(pal.control.a * 0.5) };
            wrapper = wrapper
                .radius(aiden_theme::generated::RADII.card)
                .fill(fill)
                .child(item_title::<S>(state, frame, node.selected, pal, ty).absolute(12.0, 8.0));
        }
    }
    if state.is_frame_dimmed(&frame.id) {
        wrapper = wrapper.opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    wrapper
}

fn tint(color: Color, radius: f32) -> El {
    el().absolute(0.0, 0.0).w_full().h_full().radius(radius).fill(color).inert().a11y_hidden()
}

fn outline(w: f32, h: f32, radius: f32, width: f32, color: Color) -> El {
    el().absolute(-width, -width)
        .size(w + 2.0 * width, h + 2.0 * width)
        .radius(radius + width)
        .border(width, color)
        .inert()
        .a11y_hidden()
}

fn round_rect_path(at: f32, w: f32, h: f32, radius: f32) -> String {
    let r = radius.clamp(0.0, (w / 2.0).min(h / 2.0).max(0.0));
    let (x, y, right, bottom) = (at, at, at + w, at + h);
    format!(
        "M{},{y} L{},{y} Q{right},{y} {right},{} L{right},{} Q{right},{bottom} {},{bottom} L{},{bottom} Q{x},{bottom} \
         {x},{} L{x},{} Q{x},{y} {},{y} Z",
        x + r,
        right - r,
        y + r,
        bottom - r,
        right - r,
        x + r,
        bottom - r,
        y + r,
        x + r,
    )
}

/// An artboard's or group's name above its corner; a double-click renames it.
fn item_title<S: HasDesignCanvasShell>(
    state: &DesignCanvasShell,
    frame: &DesignFrame,
    selected: bool,
    pal: &Pal,
    ty: &Type,
) -> El {
    if state.renaming_frame.as_deref() == Some(frame.id.as_str()) {
        return rename_field::<S>(state, pal, ty).min_w(160.0);
    }
    let id = frame.id.clone();
    let click = frame.id.clone();
    el().key(format!("frame-title-{}", frame.id))
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            let shift = tx.mods().shift;
            s.shell_mut().on_frame_click(&click, 0.0, 0.0, shift, Some(tx));
        })
        .on_double_press_tx(move |s: &mut S, tx: &mut Tx| s.shell_mut().start_rename_frame(&id, Some(tx)))
        .role("none")
        .child(text(frame.title.clone()).font(ty.small).color(if selected { pal.text } else { pal.text2 }).nowrap())
}

/// The field that renames a frame in place.
pub(crate) fn rename_field<S: HasDesignCanvasShell>(state: &DesignCanvasShell, pal: &Pal, ty: &Type) -> El {
    text_input(&state.rename_frame_edit, ty.small)
        .key("rename-frame-input")
        .label("Frame name")
        .single_line()
        .caret(pal.text, pal.list_selection)
        .color(pal.text)
        .fill(pal.input)
        .radius(aiden_theme::generated::RADII.control)
        .padding(4.0)
        .no_focus_ring()
        .on_submit(|s: &mut S, _| s.shell_mut().commit_rename_frame())
        .on_key_preview(|s: &mut S, ev: &KeyEvent, _| {
            if ev.key == Key::Escape {
                s.shell_mut().cancel_rename_frame();
                return true;
            }
            false
        })
        .on_edit(|s: &mut S| &mut s.shell_mut().rename_frame_edit)
}

/// Columns or a pixel grid over an artboard.
fn guide_overlay(guide: DesignGuide, scale: f32, pal: &Pal) -> El {
    let overlay = |key: &str, guide: El| {
        guide.key(format!("design-guide-{key}")).absolute(0.0, 0.0).w_full().h_full().inert().a11y_hidden()
    };
    let columns = match guide {
        DesignGuide::Columns4 => 4,
        DesignGuide::Columns8 => 8,
        DesignGuide::Columns12 => 12,
        DesignGuide::Grid8 => {
            let line = chart_color("--chart-1", pal).alpha(0.22);
            let grid = canvas_with(move |[w, h], _| {
                let mut shape = Shape::new();
                let step = 8.0 * scale;
                // Below 3 px the lines would be a flat wash.
                if step < 3.0 {
                    return shape;
                }
                for (along, across, vertical) in [(w, h, true), (h, w, false)] {
                    let mut at = step;
                    while at < along {
                        let rect = if vertical { [at, 0.0, 1.0, across] } else { [0.0, at, across, 1.0] };
                        shape = shape.rect(rect, line);
                        at += step;
                    }
                }
                shape
            });
            return overlay("grid-8", grid);
        }
    };
    let fill = chart_color("--chart-4", pal).alpha(0.12);
    let gap = 16.0 * scale;
    let strip = |at| el().key(format!("design-guide-column-{at}")).grow(1.0).h_full().fill(fill);
    overlay(&format!("columns-{columns}"), (0..columns).fold(row().gap(gap).px(gap), |all, at| all.child(strip(at))))
}

/// A line's points every few pixels along it, from the top left of its own box.
fn sample_line(frame: &DesignFrame, ends: Option<[DesignPoint; 2]>, origin: DesignPoint) -> Vec<DesignPoint> {
    if let Some([a, b]) = ends {
        return vec![
            DesignPoint { x: a.x - origin.x, y: a.y - origin.y },
            DesignPoint { x: b.x - origin.x, y: b.y - origin.y },
        ];
    }
    let of = |points: &Option<Vec<[f64; 2]>>| -> Vec<DesignPoint> {
        let points = points.as_deref().unwrap_or(&[]);
        points.iter().map(|[x, y]| DesignPoint { x: x * frame.w, y: y * frame.h }).collect()
    };
    let (points, handles) = (of(&frame.points), of(&frame.handles));
    if handles.is_empty() {
        return points;
    }
    let mut pairs: Vec<(usize, usize)> = (1..points.len()).map(|index| (index - 1, index)).collect();
    if frame.closed == Some(true) && points.len() > 2 {
        pairs.push((points.len() - 1, 0));
    }
    let mut out: Vec<DesignPoint> = points.first().copied().into_iter().collect();
    let none = DesignPoint { x: 0.0, y: 0.0 };
    for (from, to) in pairs {
        let (a, b) = (points[from], points[to]);
        let (ha, hb) = (handles.get(from).copied().unwrap_or(none), handles.get(to).copied().unwrap_or(none));
        for step in 1..=12 {
            let t = f64::from(step) / 12.0;
            let u = 1.0 - t;
            let at = |a: f64, ha: f64, hb: f64, b: f64| {
                u * u * u * a + 3.0 * u * u * t * (a + ha) + 3.0 * u * t * t * (b - hb) + t * t * t * b
            };
            out.push(DesignPoint { x: at(a.x, ha.x, hb.x, b.x), y: at(a.y, ha.y, hb.y, b.y) });
        }
    }
    out
}

/// Points `step` apart along `line`, its ends included.
fn along(line: &[DesignPoint], step: f64) -> Vec<DesignPoint> {
    let mut out: Vec<DesignPoint> = line.first().copied().into_iter().collect();
    for pair in line.windows(2) {
        let (dx, dy) = (pair[1].x - pair[0].x, pair[1].y - pair[0].y);
        let count = (dx.hypot(dy) / step).ceil().max(1.0);
        let mut at = 1.0;
        while at <= count {
            out.push(DesignPoint { x: pair[0].x + dx * at / count, y: pair[0].y + dy * at / count });
            at += 1.0;
        }
    }
    out
}

fn line_node<S: HasDesignCanvasShell>(state: &DesignCanvasShell, node: &DesignNode, zoom: f64, pal: &Pal) -> El {
    let frame = &node.data.frame;
    let connector = frame.kind == DesignFrameKind::Connector;
    let width = frame.stroke_width.unwrap_or(if connector { 2.0 } else { 3.0 }) * zoom;
    let color = design_color(frame.color.unwrap_or(if connector { DesignColor::Gray } else { DesignColor::Ink }), pal);
    let halo = node.selected.then_some(pal.list_selection);
    let (vx, vy) = (state.viewport.x, state.viewport.y);

    let mut ends = node.data.ends;
    if let (Some(ends), Some((id, index, point))) = (ends.as_mut(), &state.drawing.end_drag)
        && *id == frame.id
    {
        ends[(*index).min(1)] = *point;
    }
    // A line being re-aimed leaves its saved box, so it is drawn from the pane's own origin.
    let origin = if ends.is_some() { DesignPoint { x: 0.0, y: 0.0 } } else { node.position };
    let (left, top) = if ends.is_some() {
        (vx as f32, vy as f32)
    } else {
        ((origin.x * zoom + vx) as f32, (origin.y * zoom + vy) as f32)
    };

    let mut shape = Shape::new();
    if let Some([a, b]) = ends {
        let at = |p: DesignPoint| [(p.x * zoom) as f32, (p.y * zoom) as f32];
        if let Some(halo) = halo {
            shape = shape.line(at(a), at(b), (width + 8.0 * zoom) as f32, LineCap::Round, halo);
        }
        shape = arrow_shape(shape, at(a), at(b), width as f32, frame.arrow, zoom as f32, color);
    } else {
        let scaled: Vec<[f64; 2]> = frame.points.clone().unwrap_or_default();
        let d = stroke_path(
            node.width * zoom,
            node.height * zoom,
            &scaled,
            frame.handles.as_deref(),
            frame.closed == Some(true),
        );
        if !d.is_empty() {
            if let Some(halo) = halo {
                shape = shape.stroke_svg(&d, (width + 8.0 * zoom) as f32, LineCap::Round, halo);
            }
            shape = shape.stroke_svg(&d, width as f32, LineCap::Round, color);
        }
    }

    // Only the line itself takes the pointer, so its box never covers what lies inside it.
    let mut root = el()
        .key(format!("design-line-{}", frame.id))
        .absolute(left, top)
        .size((node.width * zoom).max(1.0) as f32, (node.height * zoom).max(1.0) as f32)
        .child(canvas_with(move |_, _| shape.clone()).absolute(0.0, 0.0).w_full().h_full().inert().a11y_hidden());
    let hit = (width + 8.0 * zoom).max(LINE_HIT_PX);
    let line = sample_line(frame, ends, origin);
    let line: Vec<DesignPoint> = line.iter().map(|p| DesignPoint { x: p.x * zoom, y: p.y * zoom }).collect();
    let length: f64 = line.windows(2).map(|pair| (pair[1].x - pair[0].x).hypot(pair[1].y - pair[0].y)).sum();
    let hits = along(&line, (hit / 2.0).max(length / MAX_LINE_HITS as f64));
    let middle = hits.len() / 2;
    for (index, point) in hits.iter().enumerate() {
        let (x, y) = ((point.x - hit / 2.0) as f32, (point.y - hit / 2.0) as f32);
        let mut area = el().absolute(x, y).size(hit as f32, hit as f32);
        area = if index == middle {
            area.key(format!("frame-node-{}", frame.id))
                .role("group")
                .label(drawn_label(frame))
                .focusable(true)
                .focus_default(pal)
        } else {
            area.key(format!("design-line-hit-{}-{index}", frame.id))
        };
        root = root.child(item_handlers::<S>(area, frame, (left + x, top + y)));
    }
    if node.selected
        && state.selection.len() == 1
        && frame.locked != Some(true)
        && state.draw_tool.is_none()
        && let Some(ends) = ends
    {
        for (index, end) in ends.iter().enumerate() {
            let (x, y) = ((end.x * zoom) as f32, (end.y * zoom) as f32);
            let id = frame.id.clone();
            root = root.child(
                el().key(format!("{END_HANDLE_KEY}-{}-{}", if index == 0 { "start" } else { "end" }, frame.id))
                    .role("img")
                    .label(if index == 0 { "Line start" } else { "Line end" })
                    .absolute(x - 5.0, y - 5.0)
                    .size(10.0, 10.0)
                    .circle()
                    .fill(pal.background)
                    .border(1.5, pal.text2)
                    .cursor(rune::Cursor::Crosshair)
                    .on_drag(move |s: &mut S, drag: &mut Drag, _| {
                        s.shell_mut().handle_connector_end_drag(&id, index, drag);
                    }),
            );
        }
    }
    root
}

/// A straight line with its arrowheads; the line stops where a head begins.
fn arrow_shape(
    mut shape: Shape,
    a: [f32; 2],
    b: [f32; 2],
    width: f32,
    arrow: Option<DesignArrow>,
    zoom: f32,
    color: Color,
) -> Shape {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let length = dx.hypot(dy);
    if length < 0.5 {
        return shape;
    }
    let unit = [dx / length, dy / length];
    let size = length.min(8.0 * zoom + 2.0 * width);
    let back = |tip: [f32; 2], sign: f32| [tip[0] - sign * unit[0] * size, tip[1] - sign * unit[1] * size];
    let head = |shape: Shape, tip: [f32; 2], sign: f32| {
        let [x, y] = back(tip, sign);
        let spread = size / 2.0;
        shape.fill(
            vec![tip, [x - unit[1] * spread, y + unit[0] * spread], [x + unit[1] * spread, y - unit[0] * spread]],
            color,
        )
    };
    let (mut from, mut to) = (a, b);
    if arrow.is_some() {
        to = back(b, 1.0);
        shape = head(shape, b, 1.0);
    }
    if arrow == Some(DesignArrow::Both) {
        from = back(a, -1.0);
        shape = head(shape, a, -1.0);
    }
    shape.line(from, to, width, LineCap::Round, color)
}

/// Marks and links of a field in the theme's colours.
pub(crate) fn rich_style(pal: &Pal) -> RichStyle {
    RichStyle { link: pal.accent, ..RichStyle::default() }
}
