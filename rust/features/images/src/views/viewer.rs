//! The full-window image viewer (`viewer/image-viewer.tsx`): the stage and filmstrip, and a panel
//! with the image's prompt, what to do with it and what made it.

use aiden_create_images::ipc_types::GalleryItem;
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::FocusExt as _;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{DialogActions, DialogFrame, DialogLayer, DialogSize, dialog, dialog_footer};
use aiden_ui::components::shell::SCROLLBAR_GUTTER;
use rune::{Current, Cursor, Drag, El, Key, KeyEvent, Phase, ScrollSpec, SurfaceFit, Tx, col, el, icon, row, text};

use super::editor::COMPACT_WIDTH;
use super::picture::{Frame, picture};
use super::{Finish as _, date_time, secondary, small};
use crate::core::utf16_prefix;
use crate::core::viewer::{
    Point, Size as Area, detail_rows, filmstrip_window, position_label, prompt_likely_clamped, reveal_label,
};
use crate::host::{Ctx, ImagesHost, Look, Picture, act, on};
use crate::state::ImagesUi;
use crate::state::viewer::{FILMSTRIP_SIZE, ViewerSource, strip_key};

pub const VIEWER_KEY: &str = "images-viewer";
/// The viewed image, over the stage.
pub const STAGE_IMAGE_KEY: &str = "images-viewer-image";
pub const ZOOM_KEY: &str = "images-viewer-zoom";
/// Pointer travel that makes a press on an actual-size image a pan rather than a click.
const PAN_THRESHOLD: f32 = 3.0;

pub fn view<H: ImagesHost>(h: &H) -> Option<El> {
    let Look { p, t, m, viewport } = h.images_look();
    let ui = h.images();
    if !ui.viewer.dialog.open {
        return None;
    }
    let (items, index) = ui.viewer_items()?;
    let item = &items[index];
    let footer = dialog_footer(
        DialogActions {
            key: VIEWER_KEY,
            cancel_label: None,
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: true,
            confirm_destructive: false,
            on_cancel: Box::new(on::<H>(|ui, cx| ui.close_viewer(cx))),
            on_confirm: Box::new(|_: &mut H, _: &mut Tx| {}),
        },
        &ui.viewer.dialog,
        &p,
        &t,
    );
    let main = col()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .gap(8.0)
        .child(stage(h, item, index))
        .child(toolbar(h, item, index, items.len()))
        .children(filmstrip(h, &items, index));
    let side = panel(h, item, index, items.len());
    // The dialog's own title, gaps, padding and footer come out of its 94% of the window.
    let height = viewport.1 * 0.94 - 40.0 - t.heading2.line_height - 16.0 - 20.0 - 32.0;
    let body = if viewport.0 <= COMPACT_WIDTH {
        col().w_full().h(height).gap(16.0).child(main).child(side.w_full().max_h(height * 0.4))
    } else {
        row().w_full().h(height).items_stretch().gap(16.0).child(main).child(side.w(280.0))
    };
    let frame = DialogFrame {
        key: VIEWER_KEY,
        title: item.node_title.as_deref().unwrap_or("Generated image"),
        description: None,
        size: DialogSize::Full,
        layer: DialogLayer::Modal,
        viewport,
    };
    // The keys work from anywhere in the viewer. It opens with focus on its own body, so they work
    // at once; a modal's keys never reach what is around it.
    let body = keys::<H>(body.key("images-viewer-content").focusable(true).no_focus_ring().autofocus());
    let footer = keys::<H>(footer);
    let close = on::<H>(|ui, cx| ui.close_viewer(cx));
    Some(dialog(frame, &ui.viewer.dialog, body, Some(footer), close, &m, &p, &t))
}

/// Left and Right step through the images; Home and End go to either end.
fn keys<H: ImagesHost>(part: El) -> El {
    part.on_key(|h: &mut H, event: &KeyEvent, tx: &mut Tx| {
        let mods = event.mods;
        if mods.cmd || mods.ctrl || mods.alt {
            return false;
        }
        let step: fn(&mut ImagesUi) = match event.key {
            Key::Left => |ui| ui.view_step(-1),
            Key::Right => |ui| ui.view_step(1),
            Key::Home => |ui| ui.view_index(0),
            Key::End => ImagesUi::view_last,
            _ => return false,
        };
        act(h, tx, |ui, _| step(ui));
        true
    })
}

fn alt(item: &GalleryItem, index: usize) -> String {
    match item.prompt.as_deref().map(str::trim).filter(|prompt| !prompt.is_empty()) {
        None => format!("Generated image {}", index + 1),
        Some(prompt) if prompt.encode_utf16().count() > 120 => format!("{}…", utf16_prefix(prompt, 119)),
        Some(prompt) => prompt.to_owned(),
    }
}

/// The image at fit, or at 100% with drag-to-pan. A click switches between them; at fit, dragging
/// the image drags its file out of the window.
fn stage<H: ImagesHost>(h: &H, item: &GalleryItem, index: usize) -> El {
    let Look { p, .. } = h.images_look();
    let viewer = &h.images().viewer;
    let stage = el()
        .key("images-viewer-stage")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .clip_rounded(RADII.card)
        .radius(RADII.card)
        .fill(p.well)
        .on_layout_tx(|h: &mut H, [_, _, width, height], tx: &mut Tx| {
            let size = Area { width: f64::from(width), height: f64::from(height) };
            act(h, tx, |ui, _| ui.stage_measured(size));
        });
    // The thumbnail shows until the original has decoded, so stepping never blanks the stage.
    let original = viewer.original_for(&item.asset_id).filter(|url| matches!(h.images_picture(url), Picture::Ready(_)));
    let url = original.unwrap_or(&item.thumb_url);
    let name = alt(item, index);
    if url.is_empty() {
        let waiting = el().key(STAGE_IMAGE_KEY).absolute(0.0, 0.0).w_full().h_full().fill(p.control);
        return stage.child(waiting.role("img").label(format!("{name}, loading")));
    }
    if viewer.stage.width <= 0.0 || viewer.stage.height <= 0.0 {
        return stage;
    }
    let drawn = viewer.drawn(item);
    let (left, top) = (
        (viewer.stage.width - drawn.width) / 2.0 + viewer.pan.x,
        (viewer.stage.height - drawn.height) / 2.0 + viewer.pan.y,
    );
    let frame = Frame { fit: SurfaceFit::Fit, radius: 0.0, mark: 20.0 };
    let mut image = picture(h, url, &name, frame, &p)
        .key(STAGE_IMAGE_KEY)
        .absolute(left as f32, top as f32)
        .size(drawn.width as f32, drawn.height as f32);
    if viewer.actual {
        return stage.cursor(Cursor::Grab).child(image).on_drag(|h: &mut H, drag: &mut Drag, tx: &mut Tx| {
            let (dx, dy) = (drag.dx, drag.dy);
            let click = dx.hypot(dy) < PAN_THRESHOLD;
            let at = Point { x: f64::from(drag.x - drag.w / 2.0), y: f64::from(drag.y - drag.h / 2.0) };
            let (phase, cancelled) = (drag.phase, drag.cancelled());
            act(h, tx, |ui, _| match phase {
                Phase::Down => ui.viewer.pan_begin(),
                Phase::Move if click => {}
                Phase::Move => ui.pan_viewer(f64::from(dx), f64::from(dy)),
                Phase::Up => {
                    ui.viewer.pan_end();
                    if click && !cancelled {
                        ui.toggle_viewer_zoom(at);
                    }
                }
            });
        });
    }
    let asset_id = item.asset_id.clone();
    image =
        image.drag_out(move |h: &H| h.images_drag_item(&asset_id)).on_background_press_tx(|h: &mut H, tx: &mut Tx| {
            // At fit the image is centred, so its own middle is the stage's.
            let at = tx.press_point().map_or(Point::default(), |at| Point {
                x: f64::from(at.x - at.w / 2.0),
                y: f64::from(at.y - at.h / 2.0),
            });
            act(h, tx, |ui, _| ui.toggle_viewer_zoom(at));
        });
    if viewer.zoomable(item) {
        image = image.cursor(Cursor::ZoomIn);
    }
    stage.child(image)
}

fn toolbar<H: ImagesHost>(h: &H, item: &GalleryItem, index: usize, count: usize) -> El {
    let viewer = &h.images().viewer;
    let step = |key: &str, label: &str, glyph, disabled, delta| {
        Button::<H>::new(key, label)
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(glyph)
            .icon_only()
            .disabled(disabled)
            .on_press(on(move |ui: &mut ImagesUi, _: &mut Ctx<'_>| ui.view_step(delta)))
            .finish(h)
    };
    let zoom = small::<H>(
        ZOOM_KEY,
        if viewer.actual { "Fit to Window" } else { "Actual Size" },
        Variant::Transparent,
        |ui, _| ui.toggle_viewer_zoom(Point::default()),
    )
    .pressed(viewer.actual)
    .disabled(!viewer.actual && !viewer.zoomable(item))
    .finish(h);
    row()
        .role("toolbar")
        .label("Viewer")
        .w_full()
        .items_center()
        .justify_center()
        .gap(4.0)
        .child(step("images-viewer-previous", "Previous image", &lucide::CHEVRON_LEFT, index == 0, -1))
        .child(step("images-viewer-next", "Next image", &lucide::CHEVRON_RIGHT, index + 1 >= count, 1))
        .child(zoom)
}

/// The thumbnails under the stage, centred on the viewed image. One tab stop, which follows it.
fn filmstrip<H: ImagesHost>(h: &H, items: &[GalleryItem], index: usize) -> Option<El> {
    if items.len() < 2 {
        return None;
    }
    let Look { p, .. } = h.images_look();
    let mut strip = row().justify_center().gap(6.0).min_w(0.0);
    for position in filmstrip_window(index, items.len(), FILMSTRIP_SIZE) {
        let item = &items[position];
        let active = position == index;
        let mut thumb = el()
            .key(strip_key(&item.asset_id))
            .label(format!("Image {}", position_label(position, items.len())))
            .size(48.0, 48.0)
            .radius(RADII.control)
            .fill(p.control)
            .opacity(if active { 1.0 } else { 0.5 })
            .focusable(true)
            .focus_default(&p)
            .tab_index(if active { 0 } else { -1 })
            .press_on_return()
            .on_press_tx(on::<H>(move |ui, _| ui.view_index(position)));
        if active {
            thumb = thumb.current(Current::True);
        }
        if !item.thumb_url.is_empty() {
            thumb = thumb.child(picture(h, &item.thumb_url, "", Frame::THUMB, &p).w_full().h_full());
        }
        strip = strip.child(el().role("listitem").child(thumb));
    }
    let strip = strip.on_focus_within_change(|h: &mut H, inside: bool, _: &mut Tx| {
        h.images_parts().0.viewer.strip_focused = inside;
    });
    Some(
        row()
            .key("images-viewer-strip")
            .role("list")
            .label("Images")
            .w_full()
            .justify_center()
            .clip_soft(0.0)
            .px(4.0)
            .py(6.0)
            .child(strip),
    )
}

fn panel<H: ImagesHost>(h: &H, item: &GalleryItem, index: usize, count: usize) -> El {
    let Look { p, t, .. } = h.images_look();
    let ui = h.images();
    let (models, folder) = ui.viewer_context();
    let position = text(position_label(index, count)).key("images-viewer-position").font(t.small_strong).color(p.text2);
    let mut side = col()
        .key("images-viewer-panel")
        .role("complementary")
        .label("Image details")
        .min_h(0.0)
        .gap(16.0)
        .pr(SCROLLBAR_GUTTER)
        .scroll(ScrollSpec::default())
        .child(position);
    if let Some(prompt) = item.prompt.as_deref().filter(|prompt| !prompt.is_empty()) {
        side = side.child(prompt_section(h, prompt, ui.viewer.prompt_expanded));
    }

    let filled = |key: &str, label: &str, glyph, disabled, press: fn(&mut ImagesUi, &mut Ctx<'_>)| {
        small::<H>(key, label, Variant::Filled, press).icon(glyph).disabled(disabled).finish(h)
    };
    let library = matches!(ui.viewer.viewing, Some((ViewerSource::Library, _)));
    let extra = if library {
        let gone = !ui.can_open_workflow(item);
        filled("images-viewer-open-workflow", "Open Workflow", &lucide::WORKFLOW, gone, |ui, cx| {
            ui.open_viewed_workflow(cx);
        })
    } else {
        filled("images-viewer-use", "Use as Input", &lucide::IMAGE_PLUS, false, |ui, cx| ui.use_as_input(cx))
    };
    let action = |key: &str, label: &str, glyph, run: fn(&mut ImagesUi, &str)| {
        let asset_id = item.asset_id.clone();
        small::<H>(key, label, Variant::Muted, move |ui, _| run(ui, &asset_id)).icon(glyph).finish(h)
    };
    let actions = row()
        .w_full()
        .flex_wrap()
        .gap(8.0)
        .child(extra)
        .child(action("images-viewer-save", "Save…", &lucide::DOWNLOAD, ImagesUi::save_as))
        .child(action("images-viewer-copy", "Copy Image", &lucide::COPY, ImagesUi::copy))
        .child(action("images-viewer-reveal", reveal_label(ui.is_mac), &lucide::FOLDER_OPEN, ImagesUi::reveal));

    let mut saved = row().w_full().items_start().gap(6.0);
    let words = match (item.saved, folder.is_empty()) {
        (true, false) => format!("Saved to {folder}"),
        (true, true) => "Saved".to_owned(),
        (false, _) => "Not saved to your images folder yet".to_owned(),
    };
    if item.saved {
        saved = saved.child(icon(&lucide::CHECK, 14.0).color(p.text2).mt(2.0).a11y_hidden());
    }
    saved = saved.child(secondary(words, &p, &t).wrap().min_w(0.0));

    let mut details = col().role("region").label("Details").w_full().gap(4.0).child(secondary("Details", &p, &t));
    for (label, value) in detail_rows(item, models, |at| date_time(h, at)) {
        details = details.child(
            row()
                .w_full()
                .items_start()
                .gap(12.0)
                .child(secondary(label, &p, &t).w(64.0))
                .child(text(value).font(t.small).color(p.text).wrap_anywhere().grow(1.0).min_w(0.0)),
        );
    }
    side.child(actions).child(saved).child(details)
}

/// The prompt, four lines at rest; a longer one opens in place.
fn prompt_section<H: ImagesHost>(h: &H, prompt: &str, expanded: bool) -> El {
    let Look { p, t, .. } = h.images_look();
    let mut words = text(prompt.to_owned())
        .key("images-viewer-prompt")
        .font(t.regular)
        .color(p.text)
        .selectable(true)
        .wrap_anywhere()
        .w_full();
    if !expanded {
        words = words.max_lines(4);
    }
    let mut section = col()
        .role("region")
        .label("Prompt")
        .w_full()
        .items_start()
        .gap(4.0)
        .child(secondary("Prompt", &p, &t))
        .child(words);
    if expanded || prompt_likely_clamped(prompt) {
        let label = if expanded { "Show less" } else { "Show full prompt" };
        section = section.child(
            small::<H>("images-viewer-prompt-toggle", label, Variant::Transparent, |ui, _| {
                ui.viewer.prompt_expanded = !ui.viewer.prompt_expanded;
            })
            .padding(8.0)
            .expanded(expanded)
            .finish(h)
            .ml(-8.0),
        );
    }
    section
}
