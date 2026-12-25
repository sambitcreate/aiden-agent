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
    CancelSignal, CapturedImage, CapturedPreviewImage, SnapshotAttachment, SnapshotVisual, VISUAL_PREVIEW_DEADLINE_MS,
    VISUAL_PREVIEW_TIMEOUT_MS, VISUAL_SNAPSHOT_TIMEOUT_MS, VisualCaptureContext, VisualSnapshotJob,
    VisualSnapshotQueue, snapshot_attachment, visual_snapshot_images,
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

/// Exact upper bound on base64 bytes for [`aiden_ui::image_budget::MAX_ENCODED_IMAGE_BYTES`]
/// (`4/3` expansion rounded up to a 4-byte quantum).
const MAX_ENCODED_BASE64_BYTES: usize = (aiden_ui::image_budget::MAX_ENCODED_IMAGE_BYTES / 3 + 1) * 4;

/// Decodes `bytes` to RGBA8 only after verifying image header dimensions and decoder allocation
/// limits against decompression-bomb caps (`MAX_DECODE_SIDE_PX`, `MAX_DECODE_PIXELS`,
/// `MAX_DECODE_ALLOC_BYTES`) **before** allocating any raster pixel buffer.
fn decode_bounded_rgba(bytes: &[u8], remaining_budget_bytes: usize) -> Option<(u32, u32, Vec<u8>)> {
    use aiden_ui::image_budget::{
        MAX_DECODE_ALLOC_BYTES, MAX_DECODE_PIXELS, MAX_DECODE_SIDE_PX, MAX_ENCODED_IMAGE_BYTES,
        estimated_decoded_bytes, validate_raw_rgba,
    };
    if bytes.is_empty() || bytes.len() > MAX_ENCODED_IMAGE_BYTES {
        return None;
    }
    let header = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let (width, height) = header.into_dimensions().ok()?;
    if width == 0 || height == 0 || width > MAX_DECODE_SIDE_PX || height > MAX_DECODE_SIDE_PX {
        return None;
    }
    if (u64::from(width)).saturating_mul(u64::from(height)) > MAX_DECODE_PIXELS {
        return None;
    }
    if estimated_decoded_bytes(width, height) > remaining_budget_bytes {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_SIDE_PX);
    limits.max_image_height = Some(MAX_DECODE_SIDE_PX);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    reader.limits(limits);
    let rgba = reader.decode().ok()?.to_rgba8();
    let (w, h) = (rgba.width(), rgba.height());
    let raw = rgba.into_raw();
    if !validate_raw_rgba(w, h, raw.len()) {
        aiden_ui::bg_drop::drop_off_ui(raw);
        return None;
    }
    Some((w, h, raw))
}

/// The message images a snapshot may show, decoded for drawing (`attachments` in the TS job, which
/// the snapshot page turns into `<img>` sources). Rejects decompression-bomb headers before raster
/// allocation and keeps total decoded pixels bounded under
/// [`aiden_ui::image_budget::ACTIVE_PIXEL_BUDGET_BYTES`].
fn snapshot_pictures(attachments: &[SnapshotAttachment]) -> Vec<(aiden_protocol::Attachment, rune::Image)> {
    use aiden_ui::image_budget::{ACTIVE_PIXEL_BUDGET_BYTES, estimated_decoded_bytes};
    use base64::Engine as _;
    let cache = rune::ImageCache::new(Arc::new(|| {}));
    let mut accounted_bytes = 0usize;
    attachments
        .iter()
        .filter_map(|a| {
            let raw_b64 = a.data.as_deref()?;
            if raw_b64.len() > MAX_ENCODED_BASE64_BYTES {
                return None;
            }
            let bytes = base64::engine::general_purpose::STANDARD.decode(raw_b64).ok()?;
            let remaining = ACTIVE_PIXEL_BUDGET_BYTES.saturating_sub(accounted_bytes);
            let (width, height, raw) = decode_bounded_rgba(&bytes, remaining)?;
            let est = estimated_decoded_bytes(width, height);
            accounted_bytes = accounted_bytes.saturating_add(est);
            let picture = cache.rgba(width, height, raw);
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

/// A captured page as it is, or as JPEG when its PNG is too large to store or send.
fn bounded_png(png: Vec<u8>) -> Option<CapturedImage> {
    if png.len() <= MAX_PNG_BYTES {
        return Some(CapturedImage { bytes: png, mime_type: "image/png" });
    }
    let (width, height, rgba) = decode_bounded_rgba(&png, aiden_ui::image_budget::ACTIVE_PIXEL_BUDGET_BYTES)?;
    encode_rgba(width, height, rgba)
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
    let captured = browser.engine().capture_html_snapshot(&request, signal).ok()?;
    if signal.is_aborted() {
        return None;
    }
    bounded_png(captured.png)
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

fn capture_html_preview(
    context: &VisualCaptureContext,
    visual_id: &str,
    title: &str,
    layout: Option<&str>,
    signal: &CancelSignal,
    artifacts: &GenerativeUiArtifactStore,
    browser: &BrowserService,
) -> Result<Option<CapturedPreviewImage>, String> {
    let timeout_ms = if context.preview { VISUAL_PREVIEW_TIMEOUT_MS } else { VISUAL_SNAPSHOT_TIMEOUT_MS };
    if signal.is_aborted() {
        return Ok(None);
    }
    let Some(html) = artifacts.html_for(&context.chat_id, visual_id).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let wrap_opts = GenerativeUiWrapOptions { inline: true, bridge_nonce: None, still_image: true };
    let wrapped = wrap_generative_ui_html(&html, title, None, &wrap_opts)?;
    let libs = load_generative_ui_host_libraries_in(&generative_ui_library_directory()).unwrap_or_default();
    let guest_html = inline_generative_ui_host_libraries(&wrapped, &libs, |lib| {
        lib == GENERATIVE_UI_KIT_LIB || (referenced_library(&html, lib) && libs.contains_key(lib))
    })?;
    if signal.is_aborted() {
        return Ok(None);
    }
    let column_width = if layout == Some("wide") { WIDE_COLUMN_WIDTH } else { STANDARD_COLUMN_WIDTH };
    let request = HtmlSnapshotRequest { guest_html, column_width, padding: CANVAS_PADDING, timeout_ms };
    let captured = browser.engine().capture_html_snapshot(&request, signal).map_err(|e| e.to_string())?;
    if signal.is_aborted() {
        return Ok(None);
    }
    let content_height = captured.height.saturating_sub(CANVAS_PADDING.saturating_mul(2));
    Ok(bounded_png(captured.png).map(|image| CapturedPreviewImage {
        bytes: image.bytes,
        mime_type: image.mime_type,
        height: (content_height > 0).then_some(content_height),
        errors: captured.errors,
    }))
}

fn capture_preview(
    visual: &SnapshotVisual,
    signal: &CancelSignal,
    context: &VisualCaptureContext,
    artifacts: &GenerativeUiArtifactStore,
    browser: &BrowserService,
) -> Result<Option<CapturedPreviewImage>, String> {
    match visual {
        SnapshotVisual::Ui { visual, attachments, .. } => {
            let Some(pixels) =
                aiden_feature_transcript::visuals::native_visual_snapshot(visual, &snapshot_pictures(attachments))
            else {
                return Ok(None);
            };
            let height = pixels.height;
            let Some(encoded) = encode_rgba(pixels.width, pixels.height, pixels.rgba) else {
                return Ok(None);
            };
            Ok(Some(CapturedPreviewImage {
                bytes: encoded.bytes,
                mime_type: encoded.mime_type,
                height: (height > 0).then_some(height),
                errors: Vec::new(),
            }))
        }
        SnapshotVisual::Html { visual_id, title, layout } => {
            capture_html_preview(context, visual_id, title, layout.as_deref(), signal, artifacts, browser)
        }
    }
}

/// The desktop's snapshot queue, storing into `chats`.
pub fn queue(
    chats: Arc<ChatStore>,
    artifacts: Arc<GenerativeUiArtifactStore>,
    browser: Arc<BrowserService>,
) -> VisualSnapshotQueue {
    let preview_artifacts = Arc::clone(&artifacts);
    let preview_browser = Arc::clone(&browser);
    VisualSnapshotQueue::new_with_preview(
        move |visual, signal, job| capture(visual, signal, job, &artifacts, &browser),
        move |visual, signal, ctx| capture_preview(visual, signal, ctx, &preview_artifacts, &preview_browser),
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
        VISUAL_PREVIEW_TIMEOUT_MS,
        VISUAL_PREVIEW_DEADLINE_MS,
    )
}

/// Read `settings.appearance.inlineVisuals` from `stores`.
pub fn inline_visuals_mode(
    stores: &aiden_config::PortableConfigStores,
) -> Option<aiden_extensions::generative_ui::GenerativeUiInlineVisuals> {
    use aiden_extensions::generative_ui::GenerativeUiInlineVisuals;
    stores
        .settings
        .load()
        .ok()
        .and_then(|doc| doc.get("settings")?.get("appearance")?.get("inlineVisuals")?.as_str().map(str::to_owned))
        .map(|s| match s.as_str() {
            "on_request" => GenerativeUiInlineVisuals::OnRequest,
            "off" => GenerativeUiInlineVisuals::Off,
            _ => GenerativeUiInlineVisuals::Automatic,
        })
}

/// Build the async `preview_visual` capture callback backed by `queue` for `chat_id`
/// (`capturePreview`). `images` are the ones the reply has shown so far, which a native visual may
/// draw (`visualSnapshotImages(visual.visual, responseImages())`).
pub fn preview_capture_fn(
    queue: Arc<VisualSnapshotQueue>,
    chat_id: String,
    images: impl Fn() -> Vec<SnapshotAttachment> + Send + Sync + 'static,
) -> aiden_extensions::preview_visual::PreviewCaptureFn {
    Arc::new(move |mut visual, cancel| {
        if let SnapshotVisual::Ui { visual, attachments, .. } = &mut visual {
            *attachments = visual_snapshot_images(visual, Some(&images()));
        }
        let queue = Arc::clone(&queue);
        let chat_id = chat_id.clone();
        Box::pin(async move {
            let snap_cancel = CancelSignal::new();
            if cancel.is_cancelled() {
                snap_cancel.abort();
            }
            let job = aiden_genui_core::snapshot_core::VisualPreviewJob { chat_id, visual };
            let snap_cancel_task = snap_cancel.clone();
            let watcher = tokio::spawn(async move {
                cancel.cancelled().await;
                snap_cancel_task.abort();
            });
            let outcome = tokio::task::spawn_blocking(move || queue.preview(job, Some(&snap_cancel)))
                .await
                .unwrap_or(aiden_genui_core::snapshot_core::VisualPreviewOutcome::Unavailable);
            watcher.abort();
            outcome
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a minimal valid PNG header claiming `width × height` (without needing gigabytes of
    /// compressed payload) to prove header-first decompression-bomb rejection happens before decode.
    fn png_header_only(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::from([0x89u8, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        out.extend_from_slice(&13u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&[8, 6, 0, 0, 0]);
        out.extend_from_slice(&0u32.to_be_bytes());
        out
    }

    #[test]
    fn decode_bounded_rgba_rejects_oversized_header_before_allocating() {
        let bomb = png_header_only(16_384, 16_384);
        assert!(decode_bounded_rgba(&bomb, aiden_ui::image_budget::ACTIVE_PIXEL_BUDGET_BYTES).is_none());

        let too_large_for_remaining_budget = png_header_only(1_024, 1_024);
        assert!(decode_bounded_rgba(&too_large_for_remaining_budget, 1024).is_none());
    }
}
