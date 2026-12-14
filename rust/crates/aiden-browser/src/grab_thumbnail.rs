//! Element Grab thumbnail cropping, fail-closed credential masking, and PNG/JPEG encoding
//! (`main/services/browser/grab-thumbnail.ts`).

use aiden_shared::browser_element_grab::{
    GrabbedElementBoundingBox, GrabbedElementThumbnail, MAX_GRABBED_ELEMENT_THUMBNAIL_BYTES,
};
use base64::Engine as _;

use crate::credential_boundary::RawBitmap;
use crate::credential_boundary::sensitive_areas;
use crate::credential_fields::SensitiveFieldBoxes;
use crate::policies::{CREDENTIAL_MASK_GRAY, CREDENTIAL_MASK_PADDING, CssRect, css_rects_to_image_rects, paint_rects};

/// Default CSS pixel padding around grabbed element (`GRAB_THUMBNAIL_PADDING_CSS`).
pub const GRAB_THUMBNAIL_PADDING_CSS: f64 = 8.0;
/// Maximum longest-edge dimension for grab thumbnails (`GRAB_THUMBNAIL_MAX_EDGE_PX`).
pub const GRAB_THUMBNAIL_MAX_EDGE_PX: u32 = 640;

/// Fail-closed thumbnail capture port (`GrabThumbnailCaptureSources`).
#[async_trait::async_trait]
pub trait GrabThumbnailCaptureSources<I: Send>: Send + Sync {
    /// Page-reported credential field rects (never sufficient alone).
    fn page_rects(&self) -> &[CssRect];
    /// Whether DevTools holds the tab's debugger.
    fn dev_tools_open(&self) -> bool;
    /// Protocol scan for credential fields and unreadable frames.
    async fn scan(&self) -> Result<SensitiveFieldBoxes, String>;
    /// Document/viewport/scroll fence token.
    async fn fence(&self) -> Result<String, String>;
    /// Capture image bytes.
    async fn capture(&self) -> Result<I, String>;
}

/// Fail-closed masked thumbnail capture (`captureMaskedGrabThumbnail`).
pub async fn capture_masked_grab_thumbnail<I: Send>(
    sources: &dyn GrabThumbnailCaptureSources<I>,
) -> Option<(I, Vec<CssRect>)> {
    if sources.dev_tools_open() {
        return None;
    }
    let fence_before = sources.fence().await.ok()?;
    let before = sources.scan().await.ok()?;
    if before.opaque_frames > 0 {
        return None;
    }
    let image = sources.capture().await.ok()?;
    let after = sources.scan().await.ok()?;
    let fence_after = sources.fence().await.ok()?;
    if after.opaque_frames > 0 || fence_after != fence_before {
        return None;
    }
    let mut rects = sources.page_rects().to_vec();
    rects.extend(sensitive_areas(&before, &after));
    Some((image, rects))
}

/// Native capture rectangle inside `page_bounds`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrabCaptureRect {
    /// X pixel offset.
    pub x: u32,
    /// Y pixel offset.
    pub y: u32,
    /// Pixel width.
    pub width: u32,
    /// Pixel height.
    pub height: u32,
}

/// Crop plan returned by [`compute_grab_crop_plan`] (`GrabCropPlan`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GrabCropPlan {
    /// Clamped CSS rectangle in top-level viewport coordinates.
    pub css_crop: CssRect,
    /// Native capture rectangle.
    pub capture_rect: GrabCaptureRect,
}

/// Pad grabbed element bounding box, intersect with viewport, and map to native capture bounds
/// (`computeGrabCropPlan`).
pub fn compute_grab_crop_plan(
    bounding_box: &GrabbedElementBoundingBox,
    viewport_width: f64,
    viewport_height: f64,
    page_bounds: GrabCaptureRect,
    padding_css: f64,
) -> Option<GrabCropPlan> {
    if !(viewport_width > 0.0 && viewport_height > 0.0 && page_bounds.width > 0 && page_bounds.height > 0) {
        return None;
    }
    let left = (bounding_box.x - padding_css).max(0.0);
    let top = (bounding_box.y - padding_css).max(0.0);
    let right = (bounding_box.x + bounding_box.width + padding_css).min(viewport_width);
    let bottom = (bounding_box.y + bounding_box.height + padding_css).min(viewport_height);
    let css_width = right - left;
    let css_height = bottom - top;
    if !(css_width >= 1.0 && css_height >= 1.0) {
        return None;
    }
    let scale_x = page_bounds.width as f64 / viewport_width;
    let scale_y = page_bounds.height as f64 / viewport_height;
    let x = (left * scale_x).floor().max(0.0) as u32;
    let y = (top * scale_y).floor().max(0.0) as u32;
    let capture_right = ((right * scale_x).ceil() as u32).min(page_bounds.width);
    let capture_bottom = ((bottom * scale_y).ceil() as u32).min(page_bounds.height);
    let width = capture_right.saturating_sub(x);
    let height = capture_bottom.saturating_sub(y);
    if width < 1 || height < 1 {
        return None;
    }
    Some(GrabCropPlan {
        css_crop: CssRect { x: left, y: top, width: css_width, height: css_height },
        capture_rect: GrabCaptureRect { x: page_bounds.x + x, y: page_bounds.y + y, width, height },
    })
}

/// Mask sensitive CSS rects inside a cropped bitmap in place (`maskSensitiveFieldsInCroppedBitmap`).
pub fn mask_sensitive_fields_in_cropped_bitmap(
    bitmap: &mut RawBitmap,
    sensitive_css_rects: &[CssRect],
    css_crop: CssRect,
) -> usize {
    if sensitive_css_rects.is_empty() {
        return 0;
    }
    let mut relative = Vec::new();
    for rect in sensitive_css_rects {
        let left = (rect.x - css_crop.x).max(0.0);
        let top = (rect.y - css_crop.y).max(0.0);
        let right = (rect.x + rect.width - css_crop.x).min(css_crop.width);
        let bottom = (rect.y + rect.height - css_crop.y).min(css_crop.height);
        if right > left && bottom > top {
            relative.push(CssRect { x: left, y: top, width: right - left, height: bottom - top });
        }
    }
    if relative.is_empty() {
        return 0;
    }
    let Ok(pixel_rects) = css_rects_to_image_rects(
        &relative,
        css_crop.width,
        css_crop.height,
        bitmap.width,
        bitmap.height,
        CREDENTIAL_MASK_PADDING,
    ) else {
        return 0;
    };
    if pixel_rects.is_empty() {
        return 0;
    }
    if paint_rects(bitmap.width, bitmap.height, &mut bitmap.data, &pixel_rects, CREDENTIAL_MASK_GRAY).is_err() {
        return 0;
    }
    pixel_rects.len()
}

/// Compute target dimensions fitting inside `max_edge` on the longest side
/// (`computeThumbnailResizeTarget`).
pub fn compute_thumbnail_resize_target(width: u32, height: u32, max_edge: u32) -> Option<(u32, u32)> {
    if width == 0 || height == 0 || (width <= max_edge && height <= max_edge) {
        return None;
    }
    if width >= height {
        let h = ((height as f64 * max_edge as f64) / width as f64).round().max(1.0) as u32;
        Some((max_edge, h))
    } else {
        let w = ((width as f64 * max_edge as f64) / height as f64).round().max(1.0) as u32;
        Some((w, max_edge))
    }
}

/// Native image abstraction (`NativeImageLike`).
pub trait NativeImageLike: Sized {
    /// Whether image is empty.
    fn is_empty(&self) -> bool;
    /// Pixel `(width, height)`.
    fn size(&self) -> (u32, u32);
    /// Raw BGRA/RGBA bitmap bytes (`width * height * 4`).
    fn to_bitmap(&self) -> Vec<u8>;
    /// Construct from modified bitmap bytes.
    fn from_bitmap(data: Vec<u8>, width: u32, height: u32) -> Self;
    /// Resize to `(width, height)`.
    fn resize(&self, width: u32, height: u32) -> Self;
    /// Encode PNG bytes.
    fn to_png(&self) -> Vec<u8>;
    /// Encode JPEG bytes at quality.
    fn to_jpeg(&self, quality: u8) -> Vec<u8>;
}

/// Mask sensitive fields, resize to <= 640px longest edge, and encode PNG (or JPEG 82/65 fallback)
/// within `MAX_GRABBED_ELEMENT_THUMBNAIL_BYTES` (`finalizeGrabThumbnail`).
pub fn finalize_grab_thumbnail<I: NativeImageLike>(
    captured: I,
    sensitive_css_rects: &[CssRect],
    css_crop: CssRect,
) -> Option<GrabbedElementThumbnail> {
    if captured.is_empty() {
        return None;
    }
    let mut image = captured;
    let (init_w, init_h) = image.size();
    if init_w == 0 || init_h == 0 {
        return None;
    }
    if !sensitive_css_rects.is_empty() {
        let mut bitmap = RawBitmap { width: init_w, height: init_h, data: image.to_bitmap() };
        let masked_count = mask_sensitive_fields_in_cropped_bitmap(&mut bitmap, sensitive_css_rects, css_crop);
        if masked_count > 0 {
            image = I::from_bitmap(bitmap.data, init_w, init_h);
        }
    }
    let (cur_w, cur_h) = image.size();
    if let Some((rw, rh)) = compute_thumbnail_resize_target(cur_w, cur_h, GRAB_THUMBNAIL_MAX_EDGE_PX) {
        image = image.resize(rw, rh);
    }
    let (final_w, final_h) = image.size();
    if final_w == 0 || final_h == 0 {
        return None;
    }
    let png = image.to_png();
    if !png.is_empty() && (png.len() as u64) <= MAX_GRABBED_ELEMENT_THUMBNAIL_BYTES {
        return Some(GrabbedElementThumbnail {
            data: base64::engine::general_purpose::STANDARD.encode(png),
            mime_type: "image/png".to_owned(),
            width: final_w,
            height: final_h,
        });
    }
    for quality in [82u8, 65u8] {
        let jpeg = image.to_jpeg(quality);
        if !jpeg.is_empty() && (jpeg.len() as u64) <= MAX_GRABBED_ELEMENT_THUMBNAIL_BYTES {
            return Some(GrabbedElementThumbnail {
                data: base64::engine::general_purpose::STANDARD.encode(jpeg),
                mime_type: "image/jpeg".to_owned(),
                width: final_w,
                height: final_h,
            });
        }
    }
    None
}

impl NativeImageLike for image::RgbaImage {
    fn is_empty(&self) -> bool {
        self.width() == 0 || self.height() == 0
    }

    fn size(&self) -> (u32, u32) {
        (self.width(), self.height())
    }

    fn to_bitmap(&self) -> Vec<u8> {
        let mut out = self.as_raw().clone();
        for px in out.as_chunks_mut::<4>().0 {
            px.swap(0, 2); // RGBA -> BGRA
        }
        out
    }

    fn from_bitmap(mut data: Vec<u8>, width: u32, height: u32) -> Self {
        for px in data.as_chunks_mut::<4>().0 {
            px.swap(0, 2); // BGRA -> RGBA
        }
        image::RgbaImage::from_raw(width, height, data).unwrap_or_else(|| image::RgbaImage::new(width, height))
    }

    fn resize(&self, width: u32, height: u32) -> Self {
        image::imageops::resize(self, width, height, image::imageops::FilterType::Triangle)
    }

    fn to_png(&self) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        drop(image::DynamicImage::ImageRgba8(self.clone()).write_to(&mut buf, image::ImageFormat::Png));
        buf.into_inner()
    }

    fn to_jpeg(&self, _quality: u8) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        if image::DynamicImage::ImageRgba8(self.clone()).to_rgb8().write_to(&mut buf, image::ImageFormat::Jpeg).is_ok()
        {
            buf.into_inner()
        } else {
            Vec::new()
        }
    }
}
