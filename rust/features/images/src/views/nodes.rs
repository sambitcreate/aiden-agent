//! The canvas's nodes: their frame, ports and bodies (`nodes/*.tsx`).

use aiden_create_images::ports::image_node_definition;
use aiden_create_images::run_types::RunScope;
use aiden_create_images::schema::{ImageModelRef, WorkflowNode, WorkflowNodeData};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Variant, control_shadows};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::opaque_over;
use aiden_ui::{FocusExt as _, ShapeExt as _};
use rune::{Drag, El, Key, KeyEvent, PointerButton, SurfaceFit, Tx, col, el, icon, row, text};

use super::marks::{mark_view, option_mark};
use super::picture::{Frame, Thumb, picture, with_menu};
use super::run_panel::attempt_badge;
use super::{Field, FieldKind, Finish as _, secondary, small};
use crate::core::node_dimensions::IMAGE_NODE_WIDTH;
use crate::core::run_view::STALE_LABEL;
use crate::host::{ImagesHost, Look, act, on};
use crate::state::ImagesUi;
use crate::state::canvas::{FIRST_PORT_TOP, PORT_GAP, Pointer, PortRef, node_key, node_rect, presses};
use crate::state::editor::Editor;
use crate::state::menu::MenuKind;

const GALLERY_LIMIT: usize = 4;
const PORT_SIZE: f32 = 10.0;

pub fn model_key(node_id: &str) -> String {
    format!("{}-model", node_key(node_id))
}

pub fn prompt_key(node_id: &str) -> String {
    format!("{}-prompt", node_key(node_id))
}

pub fn port_key(port: &PortRef) -> String {
    format!("{}-{}-{}", node_key(&port.node_id), if port.output { "out" } else { "in" }, port.port)
}

/// What a drag tells the canvas, from a press anywhere on it.
pub(crate) fn pointer(drag: &Drag, tx: &Tx) -> Pointer {
    let mods = tx.mods();
    Pointer {
        phase: drag.phase,
        cancelled: drag.cancelled(),
        dx: drag.dx,
        dy: drag.dy,
        at: (f64::from(drag.x), f64::from(drag.y)),
        multi: mods.cmd || mods.ctrl,
        pans: matches!(tx.button(), PointerButton::Middle | PointerButton::Secondary),
    }
}

fn node_title(node: &WorkflowNode) -> String {
    let label = match &node.data {
        WorkflowNodeData::Output { label } => label.as_deref(),
        _ => None,
    };
    let fallback = if matches!(node.data, WorkflowNodeData::Output { .. }) {
        "Output"
    } else {
        image_node_definition(node.node_type()).title
    };
    node.title.as_deref().or(label).unwrap_or(fallback).to_owned()
}

/// One node, at its place in canvas units.
pub fn view<H: ImagesHost>(h: &H, editor: &Editor, node: &WorkflowNode) -> El {
    let Look { p, t, .. } = h.images_look();
    let flow = &editor.canvas.flow;
    let selected = flow.selected.contains(&node.id);
    let (x, y, width, height) = node_rect(node, flow);
    let key = node_key(&node.id);
    let title = node_title(node);
    let body = match &node.data {
        WorkflowNodeData::Prompt { .. } => prompt(h, editor, &node.id),
        WorkflowNodeData::ImageInput { asset_id, label } => {
            let url = asset_id.as_ref().and_then(|id| editor.asset_urls.get(id));
            image_input(h, node, url.map(String::as_str), label.as_deref().unwrap_or("Reference image"))
        }
        WorkflowNodeData::GenerateImage { model, .. } => generate(h, editor, &node.id, model.as_ref()),
        WorkflowNodeData::Output { .. } => output(h, editor, &node.id),
    };
    // Only a node with a stored size has a height to share out; any other is as tall as its body.
    let mut held = col().w_full().px(12.0).pb(12.0).child(body);
    if node.dimensions.is_some() {
        held = held.grow(1.0).min_h(0.0);
    }
    let mut frame = col()
        .key(key)
        .role("group")
        .label(title.clone())
        .focus_selected(selected)
        .focusable(true)
        .focus_default(&p)
        .absolute(x as f32, y as f32)
        .w(if node.dimensions.is_some() { width as f32 } else { IMAGE_NODE_WIDTH as f32 })
        .fill(if selected { opaque_over(p.list_selection, p.popover) } else { p.popover })
        .button_shape()
        .child(
            row()
                .min_h(36.0)
                .items_center()
                .px(12.0)
                .child(text(title).font(t.strong).color(p.text).truncate().grow(1.0).min_w(0.0)),
        )
        .child(held);
    for shadow in control_shadows(&p) {
        frame = frame.box_shadow(shadow);
    }
    if node.dimensions.is_some() {
        frame = frame.h(height as f32);
    } else {
        let id = node.id.clone();
        frame = frame.on_layout(move |h: &mut H, [_, _, width, height]| {
            if let Some(editor) = &mut h.images_parts().0.editor {
                editor.measured(&id, f64::from(width), f64::from(height));
            }
        });
    }
    let (dragged, keyed) = (node.id.clone(), node.id.clone());
    frame = frame
        .pointer_buttons([PointerButton::Middle, PointerButton::Secondary])
        .on_drag(move |h: &mut H, drag: &mut Drag, tx: &mut Tx| {
            let pointer = pointer(drag, tx);
            let clicked = act(h, tx, |ui, _| ui.editor.as_mut().is_some_and(|e| e.node_pointer(&dragged, pointer)));
            if clicked {
                tx.focus(node_key(&dragged), false);
            }
        })
        .on_key(move |h: &mut H, event: &KeyEvent, tx: &mut Tx| {
            act(h, tx, |ui, _| ui.editor.as_mut().is_some_and(|editor| editor.node_key(&keyed, event)))
        });
    let definition = image_node_definition(node.node_type());
    for (output, ports) in [(false, definition.inputs), (true, definition.outputs)] {
        for (index, spec) in ports.iter().enumerate() {
            let at = PortRef { node_id: node.id.clone(), port: spec.id.to_owned(), output };
            let left = if output { width as f32 } else { 0.0 } - PORT_SIZE / 2.0;
            let top = (FIRST_PORT_TOP + index as f64 * PORT_GAP) as f32 - PORT_SIZE / 2.0;
            frame = frame.child(port(h, editor, at, spec.label).absolute(left, top));
        }
    }
    frame
}

/// A labelled port. Enter or Space does what a click does.
fn port<H: ImagesHost>(h: &H, editor: &Editor, at: PortRef, label: &str) -> El {
    let Look { p, .. } = h.images_look();
    let connecting = editor.canvas.connecting.as_ref().is_some_and(|connecting| connecting.from == at);
    let (pressed, dragged) = (at.clone(), at.clone());
    el().key(port_key(&at))
        .role("button")
        .label(format!("{label} {}", if at.output { "output" } else { "input" }))
        .shortcut_hint("Enter Space Escape")
        .help(label.to_owned())
        .size(PORT_SIZE, PORT_SIZE)
        .circle()
        .fill(if connecting { p.accent } else { p.text3 })
        .focusable(true)
        .focus_default(&p)
        .press_on_return()
        .on_press(on::<H>(move |ui, _| ui.edit(|editor| editor.port_pressed(pressed.clone()))))
        .on_drag(move |h: &mut H, drag: &mut Drag, tx: &mut Tx| {
            let pointer = pointer(drag, tx);
            act(h, tx, |ui, _| ui.edit(|editor| editor.port_pointer(dragged.clone(), pointer)));
        })
        // The node and the canvas must not also act on a key the port takes.
        .on_key(move |h: &mut H, event: &KeyEvent, tx: &mut Tx| {
            if presses(&event.key) {
                if !tx.key_repeat() {
                    act(h, tx, |ui, _| ui.edit(|editor| editor.port_pressed(at.clone())));
                }
                return true;
            }
            event.key == Key::Escape && act(h, tx, |ui, _| ui.editor.as_mut().is_some_and(Editor::abandon_connection))
        })
}

fn prompt<H: ImagesHost>(h: &H, editor: &Editor, node_id: &str) -> El {
    let Some(edit) = editor.prompts.get(node_id) else { return el() };
    let field = Field {
        key: &prompt_key(node_id),
        label: "Prompt text",
        placeholder: "Describe the image you want",
        kind: FieldKind::Area,
        edit,
        icon: None,
    };
    let (read, changed) = (node_id.to_owned(), node_id.to_owned());
    field.build(
        h,
        move |ui: &mut ImagesUi| {
            let ImagesUi { editor, spare, .. } = ui;
            editor.as_mut().and_then(|editor| editor.prompts.get_mut(&read)).unwrap_or(spare)
        },
        move |ui, _| ui.prompt_edited(&changed),
        |field| field,
    )
}

fn image_input<H: ImagesHost>(h: &H, node: &WorkflowNode, url: Option<&str>, label: &str) -> El {
    let Look { p, t, .. } = h.images_look();
    let mut body = col().w_full().gap(8.0);
    if node.dimensions.is_some() {
        body = body.grow(1.0).min_h(0.0);
    }
    body = match url {
        Some(url) => {
            let frame = Frame { fit: SurfaceFit::Fit, radius: RADII.control, mark: 20.0 };
            let image = picture(h, url, label, frame, &p).w_full();
            body.child(match node.dimensions {
                Some(_) => image.grow(1.0).min_h(0.0),
                None => image.min_h(96.0).aspect_ratio(4.0 / 3.0),
            })
        }
        None => body.child(secondary("No image chosen", &p, &t)),
    };
    let id = node.id.clone();
    let label = if url.is_some() { "Replace Image…" } else { "Choose Image…" };
    let choose =
        small::<H>(format!("{}-choose", node_key(&node.id)), label, Variant::Muted, move |ui, _| ui.import_image(&id));
    body.child(choose.finish(h))
}

fn generate<H: ImagesHost>(h: &H, editor: &Editor, node_id: &str, model: Option<&ImageModelRef>) -> El {
    let look = h.images_look();
    let Look { p, t, .. } = look;
    let mut body = col().w_full().gap(8.0).child(model_picker(h, editor, node_id, model));
    if let Some(attempt) = editor.attempt(node_id) {
        body = body.child(attempt_badge(attempt, &look));
    }
    if editor.stale.contains(node_id) {
        body = body.child(row().child(badge(STALE_LABEL, BadgeColor::Warning, false, &p, &t)));
    }
    let id = node_id.to_owned();
    let run = small::<H>(format!("{}-run", node_key(node_id)), "Run from Here", Variant::Muted, move |ui, _| {
        ui.edit(|editor| editor.prepare(RunScope::FromNode { node_id: id.clone() }));
    });
    body.child(run.disabled(editor.running() || editor.busy).finish(h))
}

/// The node's model, or the way to add a key when no provider has one (`model-picker.tsx`).
fn model_picker<H: ImagesHost>(h: &H, editor: &Editor, node_id: &str, model: Option<&ImageModelRef>) -> El {
    let Look { p, t, .. } = h.images_look();
    let key = model_key(node_id);
    if editor.models.is_empty() {
        let settings =
            small::<H>(format!("{key}-settings"), "Open Image Generation", Variant::Muted, |ui, _| ui.open_settings());
        return col()
            .w_full()
            .gap(8.0)
            .child(secondary("Add an image key in Settings → Web & Media → Image Generation.", &p, &t).wrap())
            .child(settings.finish(h));
    }
    let chosen = model.and_then(|m| editor.models.iter().find(|o| o.provider == m.provider && o.model == m.id));
    let label = match (chosen, model) {
        (Some(option), _) => option.label.clone(),
        (None, Some(model)) => format!("{} (unavailable)", model.id),
        (None, None) => "Choose a Model".to_owned(),
    };
    let mut content = row().w_full().min_w(0.0).items_center().gap(6.0);
    if let Some(option) = chosen {
        content = content.child(mark_view(&option_mark(option), &format!("{key}-logo"), 14.0, &p));
    }
    content = content
        .child(text(label).font(t.button).color(p.text).truncate().grow(1.0).min_w(0.0))
        .child(icon(&lucide::CHEVRON_DOWN, 14.0).color(p.text3).a11y_hidden());
    let open = h.images().menu.as_ref().is_some_and(|menu| menu.trigger == key);
    let (id, trigger) = (node_id.to_owned(), key.clone());
    let button = small::<H>(key, "Image model", Variant::Muted, move |ui, cx| {
        ui.open_menu(MenuKind::Model { node_id: id.clone() }, &trigger, None, cx);
    });
    button.content(content).expanded(open).finish(h).w_full()
}

fn output<H: ImagesHost>(h: &H, editor: &Editor, node_id: &str) -> El {
    let Look { p, t, .. } = h.images_look();
    let images = editor.outputs(node_id);
    if images.is_empty() {
        return secondary("Run the workflow to see images here.", &p, &t).wrap();
    }
    let mut body = col().w_full().gap(8.0);
    if editor.stale.contains(node_id) {
        body = body.child(row().child(badge(STALE_LABEL, BadgeColor::Warning, false, &p, &t)));
    }
    let shown = images.len().min(GALLERY_LIMIT);
    let mut gallery = el()
        .key(format!("{}-gallery", node_key(node_id)))
        .role("list")
        .label("Generated images")
        .w_full()
        .equal_columns(2)
        .gap(6.0);
    for (index, image) in images[..shown].iter().enumerate() {
        let key = format!("{}-thumb-{}", node_key(node_id), image.asset_id);
        let name = format!("Generated image {}", index + 1);
        let more = if index + 1 == shown { images.len() - shown } else { 0 };
        let url = editor.asset_urls.get(&image.asset_id).map(String::as_str).filter(|url| !url.is_empty());
        let label = match (more, url) {
            (0, Some(_)) => name.clone(),
            (0, None) => format!("{name}, loading"),
            _ => format!("{name} and {more} more"),
        };
        let alt = if more > 0 { "" } else { name.as_str() };
        let (id, opener) = (node_id.to_owned(), key.clone());
        let thumb = Thumb { key: key.clone(), label, alt, url, more }
            .build(h, move |ui, cx| ui.view_output(&id, index, &opener, cx));
        let menu = MenuKind::Thumb { asset_id: image.asset_id.clone() };
        gallery = gallery.child(el().role("listitem").child(with_menu::<H>(thumb, key, menu)));
    }
    body.child(gallery)
}
