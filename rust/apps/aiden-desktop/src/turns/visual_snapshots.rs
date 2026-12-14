//! Offscreen snapshots of a reply's visuals for phones (`main/services/visual-snapshot-main.ts`
//! over the ported `visual-snapshot-core` queue): each settled reply with visuals queues one job;
//! native (`render_ui`) visuals draw through a headless Rune runtime
//! (`aiden_feature_transcript::visuals::native_visual_snapshot`), and HTML (`render_artifact`)
//! visuals build the offline guest document (`wrap_generative_ui_html` + inlined host libraries,
//! zero network) and capture through [`aiden_browser::engine::BrowserService::engine`] (the CEF
//! sidecar protocol on explicit use). Nothing shows a window.

use std::io::Cursor;
use std::sync::Arc;

use aiden_browser::engine::{BrowserService, HtmlSnapshotRequest};
use aiden_browser::ui_state::referenced_library;
use aiden_chats::generative_ui_store::GenerativeUiArtifactStore;
use aiden_chats::store::ChatStore;
use aiden_genui_core::generative_ui::GENERATIVE_UI_KIT_LIB;
use aiden_genui_core::host_libraries::{generative_ui_library_directory, load_generative_ui_host_libraries_in};
use aiden_genui_core::html::{GenerativeUiWrapOptions, inline_generative_ui_host_libraries, wrap_generative_ui_html};
use aiden_genui_core::snapshot_core::{
    CancelSignal, CapturedImage, SnapshotAttachment, SnapshotVisual, VISUAL_SNAPSHOT_TIMEOUT_MS, VisualSnapshotJob,
    VisualSnapshotQueue, snapshot_attachment,
};
use aiden_json::{Value, json};

/// `MAX_PNG_BYTES`: a larger capture is stored as JPEG (quality 88) instead.
const MAX_PNG_BYTES: usize = 2 * 1024 * 1024;
/// Standard inline visual column width in CSS pixels.
const STANDARD_COLUMN_WIDTH: u32 = 720;
/// Wide inline visual column width in CSS pixels.
const WIDE_COLUMN_WIDTH: u32 = 1024;
/// Outer canvas padding on each side in CSS pixels (`16px`).
const CANVAS_PADDING: u32 = 16;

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

fn encode_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Option<CapturedImage> {
    let image = image::RgbaImage::from_raw(width, height, rgba)?;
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

fn capture_html(
    visual_id: &str,
    title: &str,
    layout: Option<&str>,
    signal: &CancelSignal,
    job: &VisualSnapshotJob,
    artifacts: &GenerativeUiArtifactStore,
    browser: &BrowserService,
) -> Option<CapturedImage> {
    if signal.is_aborted() {
        return None;
    }
    let html = artifacts.html_for(&job.chat_id, visual_id).ok().flatten()?;
    let wrap_opts = GenerativeUiWrapOptions { inline: true, bridge_nonce: None, still_image: true };
    let wrapped = wrap_generative_ui_html(&html, title, None, &wrap_opts).ok()?;
    let libs = load_generative_ui_host_libraries_in(&generative_ui_library_directory()).unwrap_or_default();
    let guest_html = inline_generative_ui_host_libraries(&wrapped, &libs, |lib| {
        lib == GENERATIVE_UI_KIT_LIB || (referenced_library(&html, lib) && libs.contains_key(lib))
    })
    .ok()?;
    if signal.is_aborted() {
        return None;
    }
    let column_width = if layout == Some("wide") { WIDE_COLUMN_WIDTH } else { STANDARD_COLUMN_WIDTH };
    let request = HtmlSnapshotRequest {
        guest_html,
        column_width,
        padding: CANVAS_PADDING,
        timeout_ms: VISUAL_SNAPSHOT_TIMEOUT_MS,
    };
    let captured = browser.engine().capture_html_snapshot(&request).ok()?;
    if signal.is_aborted() {
        return None;
    }
    Some(CapturedImage { bytes: captured.png, mime_type: "image/png" })
}

/// Draws one queued visual; `None` stores nothing for it.
fn capture(
    visual: &SnapshotVisual,
    signal: &CancelSignal,
    job: &VisualSnapshotJob,
    artifacts: &GenerativeUiArtifactStore,
    browser: &BrowserService,
) -> Option<CapturedImage> {
    match visual {
        SnapshotVisual::Ui { visual, attachments, .. } => {
            let pixels =
                aiden_feature_transcript::visuals::native_visual_snapshot(visual, &snapshot_pictures(attachments))?;
            encode_rgba(pixels.width, pixels.height, pixels.rgba)
        }
        SnapshotVisual::Html { visual_id, title, layout } => {
            capture_html(visual_id, title, layout.as_deref(), signal, job, artifacts, browser)
        }
    }
}

/// The desktop's snapshot queue, storing into `chats`.
pub fn queue(
    chats: Arc<ChatStore>,
    artifacts: Arc<GenerativeUiArtifactStore>,
    browser: Arc<BrowserService>,
) -> VisualSnapshotQueue {
    VisualSnapshotQueue::new(
        move |visual, signal, job| capture(visual, signal, job, &artifacts, &browser),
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
