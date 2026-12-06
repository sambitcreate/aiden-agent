//! `MessageAttachments` (`renderer/components/message-attachments.tsx`): images inline, other
//! files as cards; a visual's snapshot never shows beside the visual it stands for.

use aiden_markdown::MarkdownTheme;
use aiden_protocol::{Attachment, AttachmentKind, ChatMessage};
use aiden_ui::ShapeExt;
use rune::{El, col, icon, row, text};

use crate::host::{AttachmentImage, TranscriptHost};
use crate::strings::open_preview;

/// `VISUAL_SNAPSHOT_ID_PREFIX` (`renderer/shared/visual-snapshots.ts`).
pub const VISUAL_SNAPSHOT_ID_PREFIX: &str = "visual-snapshot_";
/// `GRABBED_ELEMENT_THUMBNAIL_ID_PREFIX`: grab thumbnails show on their chips, not here.
pub const GRABBED_ELEMENT_THUMBNAIL_ID_PREFIX: &str = "grabbed-element-";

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

/// The attachments of one message, keyed `{key}-attachments`; `None` when none show.
pub fn view<H: TranscriptHost>(
    host: &H,
    key: &str,
    attachments: &[Attachment],
    user: bool,
    theme: &MarkdownTheme,
) -> Option<El> {
    let visible: Vec<&Attachment> =
        attachments.iter().filter(|a| !a.id.starts_with(GRABBED_ELEMENT_THUMBNAIL_ID_PREFIX)).collect();
    if visible.is_empty() {
        return None;
    }
    let p = &theme.pal;
    let mut images = col().gap(if user { 8.0 } else { 12.0 }).min_w(0.0);
    let mut files = row().flex_wrap().gap(8.0);
    let (mut any_image, mut any_file) = (false, false);
    for a in visible {
        let item_key = format!("{key}-attachment-{}", a.id);
        let picture = if shows_inline(a) { Some(host.attachment_image(a)) } else { None };
        match picture {
            Some(AttachmentImage::Ready(image)) => {
                let mut e = rune::el()
                    .key(item_key.clone())
                    .role("image")
                    .label(a.name.as_str().to_owned())
                    .squircle(aiden_theme::generated::RADII.card)
                    .pixels(image.pixels());
                if let Some([w, h]) = image.size() {
                    let max_h = if user { 160.0 } else { 512.0 };
                    let (w, h) = (w as f32, (h as f32).max(1.0));
                    let scale = (max_h / h).min(1.0);
                    e = e.w(w * scale).h(h * scale);
                }
                let trigger = row()
                    .key(format!("{item_key}-preview"))
                    .role("button")
                    .label(open_preview(a.name.as_str()))
                    .squircle(aiden_theme::generated::RADII.card)
                    .fill(p.control)
                    .child(e);
                images = images.child(trigger);
                any_image = true;
            }
            Some(AttachmentImage::Pending) => {
                images = images.child(
                    rune::el()
                        .key(item_key)
                        .role("image")
                        .label(a.name.as_str().to_owned())
                        .w(160.0)
                        .h(120.0)
                        .squircle(aiden_theme::generated::RADII.card)
                        .fill(p.control),
                );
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
