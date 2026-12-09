//! Offscreen snapshots of a reply's visuals for phones (`main/services/visual-snapshot-main.ts`
//! over the ported `visual-snapshot-core` queue): each settled reply with visuals queues one job;
//! the queue's worker draws each native (`render_ui`) visual through a headless Rune runtime
//! (`aiden_feature_transcript::visuals::native_visual_snapshot`: light tokens, no caption, 720 pt
//! column or 1024 pt wide inside a 16 pt canvas padding) and stores the PNGs as reserved
//! `visualSnapshots` attachments on the message. Nothing shows a window.
//!
//! HTML (`render_artifact`) visuals get no snapshot in v0.3: drawing guest HTML needs the browser
//! surface the plan schedules for v0.4 ("browser (CEF sidecar on explicit use), artifacts"). A
//! capture that returns nothing stores nothing, exactly as the TS queue does for a failed capture.

use std::io::Cursor;
use std::sync::Arc;

use aiden_chats::store::ChatStore;
use aiden_genui_core::snapshot_core::{
    CapturedImage, SnapshotAttachment, SnapshotVisual, VISUAL_SNAPSHOT_TIMEOUT_MS, VisualSnapshotQueue,
    snapshot_attachment,
};
use aiden_json::{Value, json};

/// `MAX_PNG_BYTES`: a larger capture is stored as JPEG (quality 88) instead.
const MAX_PNG_BYTES: usize = 2 * 1024 * 1024;

/// The message images a snapshot may show, decoded for drawing (`attachments` in the TS job, which
/// the snapshot page turns into `<img>` sources). An image that does not decode is left out, so its
/// `<Image>` falls back to its alt text as in the chat.
fn snapshot_pictures(attachments: &[SnapshotAttachment]) -> Vec<(aiden_protocol::Attachment, rune::Image)> {
    use base64::Engine as _;
    let cache = rune::ImageCache::new(Arc::new(|| {}));
    attachments
        .iter()
        .filter_map(|a| {
            let bytes = base64::engine::general_purpose::STANDARD.decode(a.data.as_deref()?).ok()?;
            let rgba = image::load_from_memory(&bytes).ok()?.to_rgba8();
            let picture = cache.rgba(rgba.width(), rgba.height(), rgba.into_raw());
            picture.wait().ok()?;
            let attachment = aiden_protocol::Attachment {
                id: a.id.clone(),
                name: a.name.as_str().into(),
                mime_type: a.mime_type.clone(),
                kind: aiden_protocol::AttachmentKind::Image,
                size: a.size as f64,
                data: a.data.clone(),
                sha256: None,
                width: None,
                height: None,
                url: None,
                text: None,
                extra: Default::default(),
            };
            Some((attachment, picture))
        })
        .collect()
}

/// Draws one queued visual; `None` stores nothing for it.
fn capture(visual: &SnapshotVisual) -> Option<CapturedImage> {
    let SnapshotVisual::Ui { visual, attachments, .. } = visual else { return None };
    let pixels = aiden_feature_transcript::visuals::native_visual_snapshot(visual, &snapshot_pictures(attachments))?;
    let image = image::RgbaImage::from_raw(pixels.width, pixels.height, pixels.rgba)?;
    let mut png = Vec::new();
    image.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png).ok()?;
    if png.len() <= MAX_PNG_BYTES {
        return Some(CapturedImage { bytes: png, mime_type: "image/png" });
    }
    let rgb = image::DynamicImage::ImageRgba8(image).to_rgb8();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut Cursor::new(&mut jpeg), 88).encode_image(&rgb).ok()?;
    Some(CapturedImage { bytes: jpeg, mime_type: "image/jpeg" })
}

/// The desktop's snapshot queue, storing into `chats`.
pub fn queue(chats: Arc<ChatStore>) -> VisualSnapshotQueue {
    VisualSnapshotQueue::new(
        |visual, _signal, _job| capture(visual),
        move |chat_id, message_id, snapshots| {
            let entries: Vec<(String, Value)> = snapshots
                .iter()
                .map(|snapshot| {
                    let a = snapshot_attachment(chat_id, message_id, snapshot);
                    (
                        snapshot.visual_id.clone(),
                        json!({
                            "id": a.id,
                            "name": a.name,
                            "mimeType": a.mime_type,
                            "size": a.size as f64,
                            "kind": a.kind,
                            "data": a.data.unwrap_or_default(),
                        }),
                    )
                })
                .collect();
            let refs: Vec<(&str, Value)> = entries.iter().map(|(id, v)| (id.as_str(), v.clone())).collect();
            if let Err(error) = chats.add_visual_snapshots(chat_id, message_id, &refs) {
                eprintln!("aiden: could not save visual snapshots: {error}");
            }
        },
        VISUAL_SNAPSHOT_TIMEOUT_MS,
    )
}
