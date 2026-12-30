//! The canvas: the workflow's nodes and connections under its tools (`canvas/studio-canvas.tsx`).

use aiden_create_images::schema::WorkflowDocV1;
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::button::{Button, Size, Variant, control_shadows, opaque_over};
use aiden_ui::components::text::empty_state;
use aiden_ui::{FocusExt as _, Pal, ShapeExt as _};
use rune::{
    Drag, El, KeyEvent, LineCap, MagnifyEvent, Path, PointerButton, Shape, Tx, WheelEvent, canvas_with, col, el, row,
    text,
};

use super::Finish as _;
use super::nodes::{self, pointer};
use crate::host::{ImagesHost, Look, act, on};
use crate::state::ImagesUi;
use crate::state::canvas::{
    CANVAS_KEY, CanvasTool, MAX_ZOOM, MIN_ZOOM, bounds, curve, edge_curve, node_rect, point_on, port_centre, presses,
};
use crate::state::editor::Editor;

const DOT_GAP: f64 = 24.0;
/// Dots closer than this are drawn every other one, so zooming out never fills the canvas with them.
const DOT_MIN_GAP: f64 = 12.0;
const MINIMAP: (f64, f64) = (200.0, 150.0);
const MAP_KEY: &str = "images-zoom-map";
const ZOOM_EPSILON: f64 = 1e-6;

pub fn edge_key(edge_id: &str) -> String {
    format!("images-edge-{edge_id}")
}

fn point((x, y): (f64, f64)) -> [f32; 2] {
    [x as f32, y as f32]
}

fn path(curve: [(f64, f64); 4]) -> Path {
    let [from, out, back, to] = curve.map(point);
    Path::new().move_to(from).cubic_to(out, back, to)
}

/// A floating toolbar over the canvas (opaque semantic glass fill, no persistent blur).
pub(crate) fn toolbar(bar: El, label: &str, p: &Pal) -> El {
    let bar = bar.role("toolbar").label(label.to_owned()).padding(4.0).fill(opaque_over(p.glass, p.window_base));
    control_shadows(p).into_iter().fold(bar.button_shape(), El::box_shadow)
}

pub fn view<H: ImagesHost>(h: &H, editor: &Editor, doc: &WorkflowDocV1) -> El {
    let Look { p, t, .. } = h.images_look();
    let canvas = &editor.canvas;
    let view = editor.viewport();
    let mut region = el()
        .key(CANVAS_KEY)
        .role("region")
        .label("Images canvas")
        .w_full()
        .h_full()
        .clip_rounded(0.0)
        .instant_changes()
        .focusable(true)
        .focus_inset(&p)
        .on_layout_tx(|h: &mut H, [_, _, width, height], tx: &mut Tx| {
            act(h, tx, |ui, _| ui.edit(|e| e.canvas.size = (f64::from(width), f64::from(height))));
        })
        .pointer_buttons([PointerButton::Middle, PointerButton::Secondary])
        .on_drag(|h: &mut H, drag: &mut Drag, tx: &mut Tx| {
            if drag.phase == rune::Phase::Down {
                tx.focus(CANVAS_KEY, false);
            }
            let pointer = pointer(drag, tx);
            act(h, tx, |ui, _| {
                ui.edit(|editor| {
                    editor.pane_pointer(pointer);
                })
            });
        })
        .on_wheel(|h: &mut H, event: WheelEvent, tx: &mut Tx| {
            let zooms = event.mods.cmd || event.mods.ctrl;
            let at = (f64::from(event.x), f64::from(event.y));
            act(h, tx, |ui, _| ui.edit(|editor| editor.wheel(event.dx, event.dy, at, zooms)));
            true
        })
        .on_magnify(|h: &mut H, event: MagnifyEvent, tx: &mut Tx| {
            let at = (f64::from(event.x), f64::from(event.y));
            act(h, tx, |ui, _| ui.edit(|editor| editor.magnify(event.delta, at)));
            true
        })
        .on_key(|h: &mut H, event: &KeyEvent, tx: &mut Tx| act(h, tx, |ui, _| ui.canvas_key(event)))
        .child(backdrop(editor, doc, &p));

    let mut world =
        el().key("images-world").absolute(view.x as f32, view.y as f32).origin(0.0, 0.0).scale(view.zoom as f32);
    for edge in &doc.edges {
        let Some(curve) = edge_curve(doc, &canvas.flow, edge) else { continue };
        world = world.child(edge_control::<H>(&edge.id, &edge.source, &edge.target, &curve, editor, &p));
    }
    world = world.children(doc.nodes.iter().map(|node| nodes::view(h, editor, node)));
    region = region.child(world);

    if let Some(marquee) = canvas.marquee {
        let (x, y, width, height) = marquee.rect();
        if width > 0.0 || height > 0.0 {
            let marquee = el().key("images-marquee").a11y_hidden().size(width as f32, height as f32);
            region = region.child(marquee.absolute(x as f32, y as f32).fill(p.list_selection));
        }
    }
    if doc.nodes.is_empty() {
        let description = "Add a Prompt, a Generate Image and an Output node, then connect them.";
        let empty = empty_state("Add a node to start", Some(description.to_owned()), None, true, &p, &t);
        region = region
            .child(el().absolute(0.0, 0.0).w_full().h_full().items_center().justify_center().child(empty.role("none")));
    }
    if canvas.minimap {
        region = region.child(minimap::<H>(editor, doc, &p));
    }
    let rail = col().pin(Some(12.0), Some(0.0), None, Some(0.0)).justify_center().child(tools(h, editor));
    let zoom = el().pin(None, None, Some(12.0), Some(12.0)).child(zoom_controls(h, editor));
    region.child(rail).child(zoom)
}

/// The dots and the connections, under the nodes.
fn backdrop(editor: &Editor, doc: &WorkflowDocV1, p: &Pal) -> El {
    let (view, flow) = (editor.viewport(), &editor.canvas.flow);
    let mut lines: Vec<([(f64, f64); 4], rune::Color)> = Vec::new();
    for edge in &doc.edges {
        if let Some(curve) = edge_curve(doc, flow, edge) {
            lines.push((curve, if flow.selected.contains(&edge.id) { p.accent } else { p.text3 }));
        }
    }
    if let Some(connecting) = &editor.canvas.connecting
        && let Some(to) = connecting.to
        && let Some(node) = doc.nodes.iter().find(|node| node.id == connecting.from.node_id)
        && let Some(from) = port_centre(node, flow, &connecting.from.port, connecting.from.output)
    {
        lines.push((if connecting.from.output { curve(from, to) } else { curve(to, from) }, p.accent));
    }
    let dot = p.separator;
    canvas_with(move |[width, height], _| {
        let mut shape = Shape::new();
        let mut gap = DOT_GAP * view.zoom;
        while gap < DOT_MIN_GAP {
            gap *= 2.0;
        }
        let size = view.zoom.max(0.5) as f32;
        let mut y = view.y.rem_euclid(gap);
        while y < f64::from(height) {
            let mut x = view.x.rem_euclid(gap);
            while x < f64::from(width) {
                shape = shape.rect([x as f32 - size / 2.0, y as f32 - size / 2.0, size, size], dot);
                x += gap;
            }
            y += gap;
        }
        for (curve, color) in &lines {
            let curve = curve.map(|(x, y)| (x * view.zoom + view.x, y * view.zoom + view.y));
            shape = shape.stroke_path(&path(curve), view.zoom.max(0.5) as f32, LineCap::Round, *color);
        }
        shape
    })
    .absolute(0.0, 0.0)
    .w_full()
    .h_full()
    .a11y_hidden()
}

/// A connection's keyboard stop, at its middle. Its line takes clicks through the pane.
fn edge_control<H: ImagesHost>(
    id: &str,
    source: &str,
    target: &str,
    curve: &[(f64, f64); 4],
    editor: &Editor,
    p: &Pal,
) -> El {
    const SIZE: f32 = 20.0;
    let [x, y] = point(point_on(curve, 0.5));
    let (pressed, keyed) = (id.to_owned(), id.to_owned());
    el().key(edge_key(id))
        .role("group")
        .label(format!("Edge from {source} to {target}"))
        .focus_selected(editor.canvas.flow.selected.contains(id))
        .absolute(x - SIZE / 2.0, y - SIZE / 2.0)
        .size(SIZE, SIZE)
        .circle()
        .focusable(true)
        .focus_default(p)
        .on_drag(move |h: &mut H, drag: &mut Drag, tx: &mut Tx| {
            let pointer = pointer(drag, tx);
            if pointer.phase == rune::Phase::Up && !pointer.cancelled && !pointer.pans {
                act(h, tx, |ui, _| ui.edit(|editor| editor.edge_pressed(&pressed, pointer.multi)));
            }
        })
        .on_key(move |h: &mut H, event: &KeyEvent, tx: &mut Tx| {
            if presses(&event.key) {
                act(h, tx, |ui, _| ui.edit(|editor| editor.edge_pressed(&keyed, false)));
                return true;
            }
            event.key == rune::Key::Escape
                && act(h, tx, |ui, _| ui.editor.as_mut().is_some_and(|editor| editor.edge_deselect(&keyed)))
        })
}

fn tools<H: ImagesHost>(h: &H, editor: &Editor) -> El {
    let Look { p, .. } = h.images_look();
    let mut rail = toolbar(col().gap(4.0), "Canvas tools", &p);
    for (tool, label, glyph, shortcut) in
        [(CanvasTool::Select, "Select", &lucide::MOUSE_POINTER_2, "V"), (CanvasTool::Hand, "Hand", &lucide::HAND, "H")]
    {
        let button = Button::<H>::new(format!("images-tool-{}", label.to_lowercase()), label)
            .variant(Variant::Bar)
            .size(Size::Small)
            .icon_only()
            .icon(glyph)
            .pressed(editor.canvas.tool == tool)
            .on_press(on(move |ui: &mut ImagesUi, _| ui.edit(|editor| editor.canvas.tool = tool)))
            .finish(h);
        rail = rail.child(button.shortcut_hint(shortcut).help(format!("{label} ({shortcut})")));
    }
    rail
}

fn zoom_controls<H: ImagesHost>(h: &H, editor: &Editor) -> El {
    let Look { p, t, .. } = h.images_look();
    let zoom = editor.viewport().zoom;
    let percent = format!("{}%", (zoom * 100.0).round());
    let button = |key: &str, label: &str, glyph, shortcut: &str, change: fn(&mut Editor)| {
        let mut button = Button::<H>::new(key, label).variant(Variant::Bar).size(Size::Small).icon_only().icon(glyph);
        if key == MAP_KEY {
            button = button.pressed(editor.canvas.minimap);
        }
        button.on_press(on(move |ui: &mut ImagesUi, _| ui.edit(change))).finish(h).shortcut_hint(shortcut.to_owned())
    };
    // At a limit the button stays in the Tab order, unavailable; the zoom itself is clamped.
    let limit = |button: El, reached: bool| {
        if reached { button.aria_disabled(true).opacity(DISABLED_OPACITY) } else { button }
    };
    let reset = Button::<H>::new("images-zoom-reset", percent.clone())
        .variant(Variant::Bar)
        .size(Size::Small)
        .aria_label(format!("Zoom {percent}, reset to 100%"))
        .padding(8.0)
        .content(text(percent).font(t.small).color(p.toolbar_icon).nowrap())
        .on_press(on(|ui: &mut ImagesUi, _| ui.edit(Editor::zoom_reset)))
        .finish(h)
        .min_w(48.0)
        .shortcut_hint("Shift+0");
    let out = button("images-zoom-out", "Zoom out", &lucide::ZOOM_OUT, "-", Editor::zoom_out);
    let into = button("images-zoom-in", "Zoom in", &lucide::ZOOM_IN, "=", Editor::zoom_in);
    let map = button(MAP_KEY, "Overview map", &lucide::MAP, "M", |e| e.canvas.minimap = !e.canvas.minimap);
    toolbar(row().items_center().gap(2.0), "Zoom", &p)
        .child(limit(out, zoom <= MIN_ZOOM + ZOOM_EPSILON))
        .child(reset)
        .child(limit(into, zoom >= MAX_ZOOM - ZOOM_EPSILON))
        .child(button("images-zoom-fit", "Fit to screen", &lucide::MAXIMIZE, "Shift+1", Editor::fit_view))
        .child(map)
}

/// The overview map: every node, with what the canvas does not show dimmed. A press or drag moves
/// the view there.
fn minimap<H: ImagesHost>(editor: &Editor, doc: &WorkflowDocV1, p: &Pal) -> El {
    let (view, flow, size) = (editor.viewport(), &editor.canvas.flow, editor.canvas.size);
    let seen = (-view.x / view.zoom, -view.y / view.zoom, size.0 / view.zoom, size.1 / view.zoom);
    let (x, y, w, h) = bounds(doc, flow).unwrap_or(seen);
    let (left, top) = (x.min(seen.0), y.min(seen.1));
    let (right, bottom) = ((x + w).max(seen.0 + seen.2), (y + h).max(seen.1 + seen.3));
    // The map's scale fits everything, with a twentieth of its width to spare at each side.
    let k = ((right - left) / MINIMAP.0).max((bottom - top) / MINIMAP.1).max(f64::EPSILON) * 1.1;
    let centre = ((left + right) / 2.0, (top + bottom) / 2.0);
    let to_map = move |x: f64, y: f64| ((x - centre.0) / k + MINIMAP.0 / 2.0, (y - centre.1) / k + MINIMAP.1 / 2.0);
    let nodes: Vec<[f32; 4]> = doc
        .nodes
        .iter()
        .map(|node| {
            let (x, y, w, h) = node_rect(node, flow);
            let at = to_map(x, y);
            [at.0 as f32, at.1 as f32, (w / k) as f32, (h / k) as f32]
        })
        .collect();
    let (x0, y0) = to_map(seen.0, seen.1);
    let (x1, y1) = to_map(seen.0 + seen.2, seen.1 + seen.3);
    let (ink, mask) = (p.control, p.well.alpha(p.well.a * 0.7));
    let drawing = canvas_with(move |[w, h], _| {
        let mut shape = Shape::new();
        for node in &nodes {
            shape = shape.rect(*node, ink);
        }
        let (x0, y0, x1, y1) = (x0 as f32, y0 as f32, x1 as f32, y1 as f32);
        shape
            .rect([0.0, 0.0, w, y0.max(0.0)], mask)
            .rect([0.0, y1, w, (h - y1).max(0.0)], mask)
            .rect([0.0, y0, x0.max(0.0), y1 - y0], mask)
            .rect([x1, y0, (w - x1).max(0.0), y1 - y0], mask)
    });
    el().key("images-minimap")
        .role("img")
        .label("Canvas overview")
        .size(MINIMAP.0 as f32, MINIMAP.1 as f32)
        .pin(None, None, Some(12.0), Some(64.0))
        .clip_rounded(RADII.popover)
        .radius(RADII.popover)
        .fill(p.popover)
        .on_drag(move |h: &mut H, drag: &mut Drag, tx: &mut Tx| {
            let at = (
                (f64::from(drag.x) - MINIMAP.0 / 2.0) * k + centre.0,
                (f64::from(drag.y) - MINIMAP.1 / 2.0) * k + centre.1,
            );
            if drag.phase != rune::Phase::Up {
                act(h, tx, |ui, _| ui.edit(|editor| editor.centre_on(at)));
            }
        })
        .child(drawing.w_full().h_full().a11y_hidden())
}
