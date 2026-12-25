//! `MessageAttachments` (`renderer/components/message-attachments.tsx`): images inline, other
//! files as cards; a visual's snapshot never shows beside the visual it stands for.

use aiden_chats::image_dimensions::image_pixel_size;
use aiden_markdown::MarkdownTheme;
use aiden_protocol::{Attachment, AttachmentKind, ChatMessage};
use aiden_transcript_core::effects::{ImageAction, TranscriptEffect};
use aiden_ui::Motion;
use aiden_ui::ShapeExt;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{
    DialogFrame, DialogLayer, DialogSize, DialogState, MenuEntry, MenuHandlers, MenuItem, dialog, menu,
};
use rune::{El, Key, KeyEvent, PointerEvent, Tx, col, el, icon, row, text};

use crate::host::{AttachmentImage, TranscriptHost};
use crate::strings::open_preview;
use crate::ui::{ExpandedImage, ImageContextMenu};

/// `VISUAL_SNAPSHOT_ID_PREFIX` (`renderer/shared/visual-snapshots.ts`).
pub const VISUAL_SNAPSHOT_ID_PREFIX: &str = "visual-snapshot_";
/// `GRABBED_ELEMENT_THUMBNAIL_ID_PREFIX`: grab thumbnails show on their chips, not here.
pub const GRABBED_ELEMENT_THUMBNAIL_ID_PREFIX: &str =
    aiden_shared::browser_element_grab::GRABBED_ELEMENT_THUMBNAIL_PREFIX;

/// Partitioned visible message attachments (`partitionMessageAttachments`), omitting linked
/// `grab-thumb_*` thumbnails that belong to grabbed-element chips.
#[derive(Debug, Clone)]
pub struct PartitionedAttachments<'a> {
    /// Inline image attachments.
    pub images: Vec<&'a Attachment>,
    /// Non-inline file attachments.
    pub files: Vec<&'a Attachment>,
}

/// `partitionMessageAttachments`: splits attachments into inline images vs file cards while
/// omitting grabbed-element thumbnails (`grab-thumb_*`).
pub fn partition_message_attachments(attachments: &[Attachment]) -> PartitionedAttachments<'_> {
    let mut images = Vec::new();
    let mut files = Vec::new();
    for a in attachments {
        if aiden_shared::browser_element_grab::is_grabbed_element_thumbnail_id(&a.id) {
            continue;
        }
        if shows_inline(a) {
            images.push(a);
        } else {
            files.push(a);
        }
    }
    PartitionedAttachments { images, files }
}

/// `resolveAttachmentPreviewTrigger` (`renderer/components/message-attachments.tsx`):
/// returns the original trigger key when it is still mounted, or falls back to the mounted
/// preview trigger for the same `attachment_id` after a live-to-persisted handoff.
pub fn resolve_attachment_preview_trigger(
    attachment_id: &str,
    current_key: Option<&str>,
    current_connected: bool,
    mounted_keys: &[String],
) -> Option<String> {
    if current_connected && let Some(key) = current_key {
        return Some(key.to_owned());
    }
    let suffix = format!("-attachment-{attachment_id}-preview");
    mounted_keys.iter().find(|k| k.ends_with(&suffix)).cloned()
}

/// `isCanonicalRasterImageMimeType`.
pub fn is_raster_image_mime(mime: &str) -> bool {
    matches!(mime, "image/png" | "image/jpeg" | "image/gif" | "image/webp")
}

/// `inlineImageSource`: an image that draws inline (inline bytes or a private stored link).
pub fn shows_inline(attachment: &Attachment) -> bool {
    attachment.kind == AttachmentKind::Image
        && is_raster_image_mime(&attachment.mime_type)
        && (attachment.data.is_some() || attachment.url.as_deref().is_some_and(|u| u.starts_with("aiden-attachment:")))
}

/// `attachmentsShownWithVisuals`: drops snapshots of visuals this message draws itself.
pub fn attachments_shown_with_visuals(message: &ChatMessage) -> Vec<Attachment> {
    let attachments = message.attachments.clone().unwrap_or_default();
    let Some(refs) = message.extra.get("visualSnapshots").and_then(|v| v.as_array()) else { return attachments };
    let mut drawn: Vec<&str> = Vec::new();
    if let Some(visuals) = message.extra.get("uiVisuals").and_then(|v| v.as_array()) {
        drawn.extend(visuals.iter().filter_map(|v| v.get("id")?.as_str()));
    }
    if let Some(artifacts) = message.extra.get("htmlArtifacts").and_then(|v| v.as_array()) {
        drawn.extend(artifacts.iter().filter_map(|v| v.get("mediaId")?.as_str()));
    }
    let hidden: Vec<&str> = refs
        .iter()
        .filter(|r| r.get("visualId").and_then(|v| v.as_str()).is_some_and(|id| drawn.contains(&id)))
        .filter_map(|r| r.get("attachmentId")?.as_str())
        .collect();
    attachments.into_iter().filter(|a| !hidden.contains(&a.id.as_str())).collect()
}

/// `fileSize`.
pub fn file_size(size: f64) -> String {
    if size < 1024.0 {
        format!("{size} B")
    } else if size < 1024.0 * 1024.0 {
        format!("{} KB", (size / 1024.0).round())
    } else {
        format!("{:.1} MB", size / 1024.0 / 1024.0)
    }
}

fn card(key: String, attachment: &Attachment, theme: &MarkdownTheme) -> El {
    let p = &theme.pal;
    let t = &theme.ty;
    let glyph = if attachment.kind == AttachmentKind::Image {
        &aiden_icons::lucide::FILE_IMAGE
    } else {
        &aiden_icons::lucide::FILE_TEXT
    };
    row()
        .key(key)
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .radius(aiden_theme::generated::RADII.menu)
        .fill(p.control)
        .px(10.0)
        .py(8.0)
        .child(icon(glyph, 16.0).color(p.text3).a11y_hidden())
        .child(
            col()
                .min_w(0.0)
                .child(text(attachment.name.as_str().to_owned()).font(t.small).color(p.text).truncate().max_w(224.0))
                .child(text(file_size(attachment.size)).font(t.mini).color(p.text3)),
        )
}

/// `ImageCaptionAction`: a quiet icon action under an assistant image, shown on hover or focus.
fn caption_action<H: TranscriptHost + 'static>(
    key: String,
    label: &'static str,
    glyph: &'static rune::Icon,
    chat_id: &str,
    attachment_id: &str,
    action: ImageAction,
    theme: &MarkdownTheme,
) -> El {
    let (chat_id, attachment_id) = (chat_id.to_owned(), attachment_id.to_owned());
    Button::<H>::new(key, label)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(glyph)
        .icon_only()
        .reduced(theme.reduced_motion)
        .on_press(move |h: &mut H, tx| {
            let effect =
                TranscriptEffect::Image { chat_id: chat_id.clone(), attachment_id: attachment_id.clone(), action };
            h.transcript_effect(effect, tx);
        })
        .build(&theme.pal, &theme.ty)
        .help(label)
        .group_opacity(0.0, 1.0)
}

/// The caption under an assistant image: its name and size; the actions follow them.
fn caption_row(item_key: &str, attachment: &Attachment, theme: &MarkdownTheme) -> El {
    row()
        .key(format!("{item_key}-caption"))
        .w_full()
        .items_center()
        .gap(2.0)
        .pl(4.0)
        .mt(4.0)
        // `size="small"`: the height its icon buttons give the row.
        .min_h(28.0)
        .child(
            text(format!("{} · {}", attachment.name.as_str(), file_size(attachment.size)))
                .font(theme.ty.mini)
                .color(theme.pal.text3)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
}

/// An image's natural shape within the box its message gives it: 22.5rem by 20rem for an
/// assistant image, 10rem tall for one the person sent. It is never upscaled.
fn inline_box(width: f32, height: f32, user: bool) -> (f32, f32) {
    let (width, height) = (width.max(1.0), height.max(1.0));
    let scale = if user { 160.0 / height } else { (360.0 / width).min(320.0 / height) }.min(1.0);
    (width * scale, height * scale)
}

/// The attachments of one message, keyed `{key}-attachments`; `None` when none show.
/// `image_chat` is the chat of a settled assistant response whose images are stored in it
/// (`MessageImageActions`): its images get Copy and Save under them.
pub fn view<H: TranscriptHost + 'static>(
    host: &H,
    key: &str,
    attachments: &[Attachment],
    user: bool,
    image_chat: Option<&str>,
    theme: &MarkdownTheme,
) -> Option<El> {
    let visible: Vec<&Attachment> = attachments
        .iter()
        .filter(|a| !aiden_shared::browser_element_grab::is_grabbed_element_thumbnail_id(&a.id))
        .collect();
    if visible.is_empty() {
        return None;
    }
    let p = &theme.pal;
    // Pre-collect deduplicated ready inline images for lightbox carousel navigation (`#1128`).
    let mut gallery_items: Vec<crate::ui::ExpandedImageItem> = Vec::new();
    let mut seen_gallery = std::collections::BTreeSet::new();
    let resolved_pictures: Vec<Option<AttachmentImage>> = visible
        .iter()
        .map(|a| {
            let pic = if shows_inline(a) { Some(host.attachment_image(a)) } else { None };
            if let Some(AttachmentImage::Ready(img)) = &pic
                && seen_gallery.insert(a.id.clone())
            {
                gallery_items.push(crate::ui::ExpandedImageItem {
                    attachment_id: a.id.clone(),
                    name: a.name.as_str().to_owned(),
                    size: a.size,
                    image: img.clone(),
                });
            }
            pic
        })
        .collect();
    let mut images = col().gap(if user { 8.0 } else { 12.0 }).min_w(0.0);
    let mut files = row().flex_wrap().gap(8.0);
    let (mut any_image, mut any_file) = (false, false);
    for (a, picture) in visible.into_iter().zip(resolved_pictures) {
        let item_key = format!("{key}-attachment-{}", a.id);
        // The box is reserved from the header, so a long history never shifts as images decode.
        let reserved = || {
            let (w, h) = a.data.as_deref().and_then(|data| image_pixel_size(&a.mime_type, data))?;
            Some(inline_box(w as f32, h as f32, user))
        };
        match picture {
            Some(AttachmentImage::Ready(image)) => {
                let mut e = rune::el()
                    .key(item_key.clone())
                    .role("image")
                    .label(a.name.as_str().to_owned())
                    .squircle(aiden_theme::generated::RADII.card)
                    .pixels(image.pixels());
                let size = image.size().map(|[w, h]| inline_box(w as f32, h as f32, user));
                if let Some((w, h)) = reserved().or(size) {
                    e = e.w(w).h(h);
                }
                let preview_key = format!("{item_key}-preview");
                let single_item = crate::ui::ExpandedImageItem {
                    attachment_id: a.id.clone(),
                    name: a.name.as_str().to_owned(),
                    size: a.size,
                    image: image.clone(),
                };
                let full_view = ExpandedImage::from_gallery(
                    image_chat.filter(|_| !user).map(str::to_owned),
                    gallery_items.clone(),
                    &a.id,
                )
                .unwrap_or_else(|| ExpandedImage::single(image_chat.filter(|_| !user).map(str::to_owned), single_item));
                let open_view = full_view.clone();
                let menu_view = full_view.clone();
                let anchor_key = format!("{preview_key}-menu-anchor");
                let menu_anchor = anchor_key.clone();
                let mut trigger = row()
                    .key(preview_key)
                    .role("button")
                    .label(open_preview(a.name.as_str()))
                    .focusable(true)
                    .press_on_return()
                    .squircle(aiden_theme::generated::RADII.card)
                    .fill(p.control)
                    .on_press(move |h: &mut H| open_full_view(h, open_view.clone()))
                    .on_secondary_press_local(move |h: &mut H, at: PointerEvent, tx: &mut Tx| {
                        h.transcript_ui_mut().image_context_menu = Some(ImageContextMenu {
                            image: menu_view.clone(),
                            anchor_key: menu_anchor.clone(),
                            x: at.x,
                            y: at.y,
                            highlighted: None,
                        });
                        tx.focus(IMAGE_MENU_KEY, false);
                    })
                    .child(e);
                if let Some(ctx) =
                    host.transcript_ui().image_context_menu.as_ref().filter(|c| c.anchor_key == anchor_key)
                {
                    trigger = trigger.child(el().key(anchor_key).absolute(ctx.x, ctx.y).size(0.0, 0.0));
                }
                // `AssistantImage`: the image, then a caption row with its name, Expand, and
                // Copy and Save only for a chat this computer stores (`imageActions`).
                match (!user).then_some(image_chat) {
                    Some(chat_id) => {
                        let expand_view = full_view.clone();
                        let expand_btn = Button::<H>::new(format!("{item_key}-expand"), "Expand")
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .icon(&aiden_icons::lucide::EXPAND)
                            .icon_only()
                            .reduced(theme.reduced_motion)
                            .on_press(move |h: &mut H, _| open_full_view(h, expand_view.clone()))
                            .build(&theme.pal, &theme.ty)
                            .help("Expand")
                            .group_opacity(0.0, 1.0);
                        let caption = caption_row(&item_key, a, theme)
                            .child(expand_btn)
                            .children(chat_id.map(|chat_id| {
                                caption_action::<H>(
                                    format!("{item_key}-copy"),
                                    "Copy",
                                    &aiden_icons::lucide::COPY,
                                    chat_id,
                                    &a.id,
                                    ImageAction::Copy,
                                    theme,
                                )
                            }))
                            .children(chat_id.map(|chat_id| {
                                caption_action::<H>(
                                    format!("{item_key}-save"),
                                    "Save",
                                    &aiden_icons::lucide::DOWNLOAD,
                                    chat_id,
                                    &a.id,
                                    ImageAction::SaveToDownloads,
                                    theme,
                                )
                            }));
                        images = images.child(
                            // `min-w-[min(100%,9rem)]`: a tiny image still gets room for its
                            // name and actions.
                            col()
                                .key(format!("{item_key}-figure"))
                                .hover_group()
                                .items_start()
                                .min_w(144.0)
                                .child(trigger)
                                .child(caption.w_full()),
                        );
                    }
                    None => images = images.child(trigger),
                }
                any_image = true;
            }
            Some(AttachmentImage::Pending) => {
                let (w, h) = reserved().unwrap_or((160.0, 120.0));
                let placeholder = rune::el()
                    .key(item_key.clone())
                    .role("image")
                    .label(a.name.as_str().to_owned())
                    .w(w)
                    .h(h)
                    .squircle(aiden_theme::generated::RADII.card)
                    .fill(p.control);
                images = images.child(if user {
                    placeholder
                } else {
                    // The caption row keeps its place too.
                    col()
                        .key(format!("{item_key}-figure"))
                        .min_w(144.0)
                        .child(placeholder)
                        .child(caption_row(&item_key, a, theme))
                });
                any_image = true;
            }
            Some(AttachmentImage::Failed) | None => {
                files = files.child(card(item_key, a, theme));
                any_file = true;
            }
        }
    }
    let mut out = col().key(format!("{key}-attachments")).gap(8.0).min_w(0.0);
    out = if user { out.items_end() } else { out.items_start() };
    if any_image {
        out = out.child(images);
    }
    if any_file {
        out = out.child(if user { files.justify_end() } else { files });
    }
    Some(out)
}

/// The image context menu's key (`ContextMenuContent`).
pub const IMAGE_MENU_KEY: &str = "transcript-image-context-menu";
/// The full-view dialog's key (`MessageAttachmentPreviewProvider`'s `Dialog`).
pub const IMAGE_FULL_VIEW_KEY: &str = "transcript-image-full-view";

/// Opens the full view of an image and closes its context menu.
pub(crate) fn open_full_view(h: &mut dyn TranscriptHost, image: ExpandedImage) {
    let ui = h.transcript_ui_mut();
    ui.image_context_menu = None;
    ui.mermaid_lightbox = None;
    ui.mermaid_zoom.0.reset();
    ui.expanded_image = Some(image);
}

/// The context menu's rows: Save to Downloads and Copy image only for a stored assistant image.
fn image_menu_entries(stored: bool) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    if stored {
        entries.push(MenuEntry::item(MenuItem::new("save", "Save to Downloads")));
        entries.push(MenuEntry::item(MenuItem::new("copy", "Copy image")));
    }
    entries.push(MenuEntry::item(MenuItem::new("open", "Open full view")));
    entries
}

fn image_menu_select(h: &mut dyn TranscriptHost, id: &str, tx: &mut Tx) {
    let Some(ctx) = h.transcript_ui_mut().image_context_menu.take() else { return };
    let image = ctx.image;
    let action = match id {
        "save" => ImageAction::SaveToDownloads,
        "copy" => ImageAction::Copy,
        _ => {
            open_full_view(h, image);
            return;
        }
    };
    if let Some(chat_id) = image.chat_id {
        h.transcript_effect(TranscriptEffect::Image { chat_id, attachment_id: image.attachment_id, action }, tx);
    }
}

/// Arrow keys, Home/End move the highlight; Enter picks it; Escape closes.
fn image_menu_key(h: &mut dyn TranscriptHost, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(ctx) = h.transcript_ui().image_context_menu.as_ref() else { return false };
    let ids: Vec<String> =
        image_menu_entries(ctx.image.chat_id.is_some()).iter().map(|e| e.label().to_owned()).collect();
    let last = ids.len().saturating_sub(1);
    let current = ctx.highlighted;
    let next = match &ev.key {
        Key::Down => Some(current.map_or(0, |i| (i + 1).min(last))),
        Key::Up => Some(current.map_or(last, |i| i.saturating_sub(1))),
        Key::Home => Some(0),
        Key::End => Some(last),
        Key::Escape => {
            h.transcript_ui_mut().image_context_menu = None;
            return true;
        }
        Key::Enter => {
            if let Some(i) = current {
                let entries = image_menu_entries(ctx.image.chat_id.is_some());
                if let Some(MenuEntry::Item(item)) = entries.get(i) {
                    let id = item.id.clone();
                    image_menu_select(h, &id, tx);
                }
            }
            return true;
        }
        _ => return false,
    };
    if let Some(menu) = h.transcript_ui_mut().image_context_menu.as_mut() {
        menu.highlighted = next;
    }
    true
}

/// Right-click menu on a transcript image (`message-attachments.tsx` `ContextMenuContent`),
/// drawn with the shared menu at the pointer.
pub fn image_context_menu_overlay<H: TranscriptHost + 'static>(host: &H, theme: &MarkdownTheme) -> Option<El> {
    let ctx = host.transcript_ui().image_context_menu.as_ref()?;
    let entries = image_menu_entries(ctx.image.chat_id.is_some());
    let handlers = MenuHandlers {
        select: std::rc::Rc::new(|h: &mut H, id: &str, tx: &mut Tx| image_menu_select(h, id, tx)),
        highlight: std::rc::Rc::new(|h: &mut H, row: Option<usize>| {
            if let Some(menu) = h.transcript_ui_mut().image_context_menu.as_mut() {
                menu.highlighted = row;
            }
        }),
        dismiss: Box::new(|h: &mut H, _tx: &mut Tx| h.transcript_ui_mut().image_context_menu = None),
    };
    Some(
        menu::<H>(
            IMAGE_MENU_KEY,
            &ctx.anchor_key,
            &entries,
            ctx.highlighted,
            handlers,
            &Motion::new(theme.reduced_motion),
            &theme.pal,
            &theme.ty,
        )
        .label("Image actions")
        .focusable(true)
        .no_focus_ring()
        .on_key(|h: &mut H, ev, tx| image_menu_key(h, ev, tx)),
    )
}

/// The full view of an image (`MessageAttachmentPreviewProvider`'s `Dialog`): titled with the
/// image's name, its size (and gallery position when multiple images are present) as the
/// description, no confirm button, full size; the image keeps its natural size up to the
/// dialog's body and is never upscaled.
pub fn image_lightbox_overlay<H: TranscriptHost + 'static>(
    host: &H,
    theme: &MarkdownTheme,
    viewport: (f32, f32),
) -> Option<El> {
    if let Some(diagram) = crate::mermaid::lightbox_overlay(host, theme, viewport) {
        return Some(diagram);
    }
    let exp = host.transcript_ui().expanded_image.as_ref()?;
    let total = exp.gallery.len();
    let has_carousel = total > 1;
    let description = if has_carousel {
        format!("{} of {total} · {}", exp.active_index + 1, file_size(exp.size))
    } else {
        file_size(exp.size)
    };
    let frame = DialogFrame {
        key: IMAGE_FULL_VIEW_KEY,
        title: &exp.name,
        description: Some(&description),
        size: DialogSize::Full,
        layer: DialogLayer::Modal,
        viewport,
    };
    // The body's room inside a full dialog: its width less the 24 pt sides and the scroll gutter,
    // its height less the title, description and their margins.
    let max_w =
        (DialogSize::Full.width(viewport.0) - 48.0 - 4.0 - aiden_ui::components::shell::SCROLLBAR_GUTTER).max(0.0);
    let max_h = (viewport.1 * 0.94 - 40.0 - 156.0).max(0.0);
    let mut img = el()
        .key(format!("{IMAGE_FULL_VIEW_KEY}-image"))
        .role("image")
        .label(exp.name.clone())
        .squircle(aiden_theme::generated::RADII.card)
        .pixels(exp.image.pixels());
    if let Some([w, h]) = exp.image.size() {
        let (w, h) = (w as f32, h as f32);
        let scale = (max_w / w).min(max_h / h).min(1.0);
        img = img.w(w * scale).h(h * scale);
    }
    let mut stage = row().w_full().grow(1.0).min_h(0.0).items_center().justify_center().gap(12.0);
    if has_carousel {
        stage = stage.child(
            Button::<H>::new(format!("{IMAGE_FULL_VIEW_KEY}-prev"), "Previous image")
                .variant(Variant::Filled)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::CHEVRON_LEFT)
                .icon_only()
                .reduced(theme.reduced_motion)
                .on_press(|h: &mut H, _| {
                    if let Some(exp) = h.transcript_ui_mut().expanded_image.as_mut() {
                        exp.step(-1);
                    }
                })
                .build(&theme.pal, &theme.ty)
                .help("Previous image (←)"),
        );
    }
    stage = stage.child(img);
    if has_carousel {
        stage = stage.child(
            Button::<H>::new(format!("{IMAGE_FULL_VIEW_KEY}-next"), "Next image")
                .variant(Variant::Filled)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::CHEVRON_RIGHT)
                .icon_only()
                .reduced(theme.reduced_motion)
                .on_press(|h: &mut H, _| {
                    if let Some(exp) = h.transcript_ui_mut().expanded_image.as_mut() {
                        exp.step(1);
                    }
                })
                .build(&theme.pal, &theme.ty)
                .help("Next image (→)"),
        );
    }
    let mut body = col().w_full().h_full().min_h(0.0).items_center().justify_center().gap(12.0).on_key_preview(
        |h: &mut H, ev: &KeyEvent, _tx: &mut Tx| {
            if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.shift {
                return false;
            }
            let delta = match ev.key {
                Key::Left => -1,
                Key::Right => 1,
                _ => return false,
            };
            if let Some(exp) = h.transcript_ui_mut().expanded_image.as_mut()
                && exp.gallery.len() > 1
            {
                exp.step(delta);
                return true;
            }
            false
        },
    );
    if has_carousel {
        body = body.child(
            text(format!("{} of {total}: {}", exp.active_index + 1, exp.name))
                .key(format!("{IMAGE_FULL_VIEW_KEY}-status"))
                .role("status")
                .live_region(rune::LiveRegion::Polite)
                .w(0.0)
                .h(0.0)
                .clip_x(),
        );
    }
    body = body.child(stage);
    if let Some(chat_id) = &exp.chat_id {
        let copy_chat = chat_id.clone();
        let copy_att = exp.attachment_id.clone();
        let save_chat = chat_id.clone();
        let save_att = exp.attachment_id.clone();
        body = body.child(
            row()
                .items_center()
                .gap(8.0)
                .child(
                    Button::<H>::new(format!("{IMAGE_FULL_VIEW_KEY}-copy"), "Copy")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .icon(&aiden_icons::lucide::COPY)
                        .reduced(theme.reduced_motion)
                        .on_press(move |h: &mut H, tx| {
                            h.transcript_effect(
                                TranscriptEffect::Image {
                                    chat_id: copy_chat.clone(),
                                    attachment_id: copy_att.clone(),
                                    action: ImageAction::Copy,
                                },
                                tx,
                            );
                        })
                        .build(&theme.pal, &theme.ty),
                )
                .child(
                    Button::<H>::new(format!("{IMAGE_FULL_VIEW_KEY}-save"), "Save to Downloads")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .icon(&aiden_icons::lucide::DOWNLOAD)
                        .reduced(theme.reduced_motion)
                        .on_press(move |h: &mut H, tx| {
                            h.transcript_effect(
                                TranscriptEffect::Image {
                                    chat_id: save_chat.clone(),
                                    attachment_id: save_att.clone(),
                                    action: ImageAction::SaveToDownloads,
                                },
                                tx,
                            );
                        })
                        .build(&theme.pal, &theme.ty),
                ),
        );
    }
    Some(dialog::<H>(
        frame,
        &DialogState::new(),
        body,
        None,
        |h: &mut H, _tx: &mut Tx| h.transcript_ui_mut().expanded_image = None,
        &Motion::new(theme.reduced_motion),
        &theme.pal,
        &theme.ty,
    ))
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "tests fail loudly")]
mod tests {
    use aiden_rune_test::Harness;
    use serde_json::json;

    use aiden_transcript_core::effects::{ImageAction, TranscriptEffect};

    use crate::fakes::{FakeHost, solid_image};

    #[test]
    fn assistant_image_expand_and_context_menu_open_lightbox() {
        let mut host = FakeHost::new(
            "img-chat",
            FakeHost::messages(json!([
                {
                    "id": "m1",
                    "role": "assistant",
                    "content": "Here is the chart.",
                    "createdAt": 1,
                    "attachments": [{
                        "id": "att-1",
                        "kind": "image",
                        "name": "chart.png",
                        "mimeType": "image/png",
                        "size": 1024,
                        "url": "aiden-attachment://att-1"
                    }]
                }
            ])),
        );
        host.reduced = true;
        host.images.insert("att-1".to_owned(), Some(solid_image(4, 4)));
        crate::sync(&mut host);

        let mut h = Harness::mount(host, |s, cx| crate::view(s, cx), (900.0, 600.0), false);
        assert!(h.by_role("button", "Expand").is_some(), "Expand button rendered on assistant image");

        // Expand opens the full view: the shared dialog titled with the name, its size described.
        let expand = h.by_role("button", "Expand").expect("Expand button");
        h.click_node(&expand);
        h.settle();
        let dialog = h.by_role("dialog", "chart.png").expect("full view opens");
        assert_eq!(dialog.key(), super::IMAGE_FULL_VIEW_KEY);
        assert!(h.by_key(&format!("{}-image", super::IMAGE_FULL_VIEW_KEY)).is_some(), "the image is shown");
        assert!(h.by_role("button", "Copy image").is_none(), "the full view has no actions of its own");

        // Escape closes it.
        h.press("Escape");
        h.settle();
        assert!(h.by_role("dialog", "chart.png").is_none());

        // A right-click on the image opens Save to Downloads, Copy image and Open full view.
        let preview_label = crate::strings::open_preview("chart.png");
        let preview = h.by_role("button", &preview_label).expect("preview trigger");
        assert!(h.context_click(preview.key()));
        h.settle();
        let items: Vec<String> = h.all_by_role("menuitem").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
        assert_eq!(items, ["Save to Downloads", "Copy image", "Open full view"]);
        assert!(h.by_role("menu", "Image actions").is_some());

        // The keyboard reaches the last row and opens the full view from it.
        h.press("End");
        h.press("Enter");
        h.settle();
        assert!(h.by_role("menu", "Image actions").is_none());
        assert!(h.by_role("dialog", "chart.png").is_some());
        h.press("Escape");
        h.settle();

        // Save to Downloads asks the host to save that stored image (main writes it to Downloads).
        assert!(h.context_click(preview.key()));
        h.settle();
        let save = h.by_role("menuitem", "Save to Downloads").expect("Save to Downloads");
        h.click_node(&save);
        h.settle();
        assert!(h.by_role("menu", "Image actions").is_none());
        assert!(
            h.state().effects.iter().any(|e| matches!(
                e,
                TranscriptEffect::Image { chat_id, attachment_id, action: ImageAction::SaveToDownloads }
                    if chat_id == "img-chat" && attachment_id == "att-1"
            )),
            "Save to Downloads dispatched"
        );
    }

    #[test]
    fn multi_image_lightbox_carousel_steps_with_buttons_and_arrows_and_deduplicates() {
        let mut host = FakeHost::new(
            "gallery-chat",
            FakeHost::messages(json!([
                {
                    "id": "m1",
                    "role": "assistant",
                    "content": "Two charts.",
                    "createdAt": 1,
                    "attachments": [
                        {
                            "id": "img-1",
                            "kind": "image",
                            "name": "first.png",
                            "mimeType": "image/png",
                            "size": 1024,
                            "url": "aiden-attachment://img-1"
                        },
                        {
                            "id": "img-2",
                            "kind": "image",
                            "name": "second.png",
                            "mimeType": "image/png",
                            "size": 2048,
                            "url": "aiden-attachment://img-2"
                        },
                        {
                            "id": "img-1",
                            "kind": "image",
                            "name": "first.png",
                            "mimeType": "image/png",
                            "size": 1024,
                            "url": "aiden-attachment://img-1"
                        }
                    ]
                }
            ])),
        );
        host.reduced = true;
        host.images.insert("img-1".to_owned(), Some(solid_image(4, 4)));
        host.images.insert("img-2".to_owned(), Some(solid_image(6, 6)));
        crate::sync(&mut host);

        let mut h = Harness::mount(host, |s, cx| crate::view(s, cx), (900.0, 600.0), false);
        let first_preview = h.by_role("button", &crate::strings::open_preview("first.png")).expect("first preview");
        h.click_node(&first_preview);
        h.settle();

        assert!(h.by_role("dialog", "first.png").is_some(), "opens on first image");
        let exp = h.state().ui.expanded_image.as_ref().expect("expanded image");
        assert_eq!(exp.gallery.len(), 2, "deduplicates repeated image id");
        assert_eq!(exp.active_index, 0);

        // Next button advances to second image.
        let next = h.by_role("button", "Next image").expect("Next image button");
        h.click_node(&next);
        h.settle();
        assert!(h.by_role("dialog", "second.png").is_some());
        assert_eq!(h.state().ui.expanded_image.as_ref().expect("exp").active_index, 1);

        // Next wraps around to first image.
        let next = h.by_role("button", "Next image").expect("Next image button");
        h.click_node(&next);
        h.settle();
        assert!(h.by_role("dialog", "first.png").is_some());

        // Previous wraps backwards to second image.
        let prev = h.by_role("button", "Previous image").expect("Previous image button");
        h.click_node(&prev);
        h.settle();
        assert!(h.by_role("dialog", "second.png").is_some());

        // Copy button inside lightbox dispatches ImageAction::Copy for the active image.
        let copy = h.by_role("button", "Copy").expect("Copy button");
        h.click_node(&copy);
        h.settle();
        assert!(
            h.state().effects.iter().any(|e| matches!(
                e,
                TranscriptEffect::Image { chat_id, attachment_id, action: ImageAction::Copy }
                    if chat_id == "gallery-chat" && attachment_id == "img-2"
            )),
            "lightbox Copy dispatches for active gallery image"
        );
    }
}
