//! Native thumbnail renderer using the `image` crate (`main/services/studio-assets/thumbnailer-main.ts`).

use std::io::Cursor;

use image::imageops::FilterType;
use image::{ImageFormat, ImageReader};

use crate::contract::{StudioAssetMediaType, StudioAssetThumbnailEdge};

/// Input to [`StudioAssetThumbnailer::render`].
#[derive(Debug, Clone)]
pub struct StudioAssetThumbnailInput {
    /// Original validated image bytes.
    pub bytes: Vec<u8>,
    /// Validated media type of the original bytes.
    pub media_type: StudioAssetMediaType,
    /// Target longest-edge dimension (256 or 512).
    pub edge: StudioAssetThumbnailEdge,
}

/// Output from [`StudioAssetThumbnailer::render`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StudioAssetThumbnailOutput {
    /// Encoded PNG thumbnail bytes.
    pub bytes: Vec<u8>,
    /// Output width in pixels.
    pub width: u32,
    /// Output height in pixels.
    pub height: u32,
}

/// Pluggable thumbnail renderer (`StudioAssetThumbnailer`).
pub trait StudioAssetThumbnailer: Send + Sync {
    /// Decode, resize to `edge` along the longest dimension, and re-encode as PNG.
    fn render(&self, input: StudioAssetThumbnailInput) -> Result<StudioAssetThumbnailOutput, String>;
}

/// Pure-Rust thumbnailer backed by the `image` crate (`createNativeStudioThumbnailer`).
///
/// Decodes supported raster formats, scales the longest edge down to `edge`, and re-encodes as
/// PNG. Unsupported formats return an error so the store falls back to the validated original.
#[derive(Debug, Clone, Copy, Default)]
pub struct NativeStudioThumbnailer;

impl StudioAssetThumbnailer for NativeStudioThumbnailer {
    fn render(&self, input: StudioAssetThumbnailInput) -> Result<StudioAssetThumbnailOutput, String> {
        let format = match input.media_type {
            StudioAssetMediaType::Png => ImageFormat::Png,
            StudioAssetMediaType::Jpeg => ImageFormat::Jpeg,
            StudioAssetMediaType::Webp => ImageFormat::WebP,
        };
        let mut reader = ImageReader::new(Cursor::new(&input.bytes));
        reader.set_format(format);
        let decoded = reader.decode().map_err(|err| format!("The image could not be decoded: {err}"))?;
        let orig_w = decoded.width();
        let orig_h = decoded.height();
        if orig_w == 0 || orig_h == 0 {
            return Err("The image could not be decoded.".to_owned());
        }
        let max_side = orig_w.max(orig_h) as f64;
        let scale = (f64::from(input.edge.pixels()) / max_side).min(1.0);
        let width = ((orig_w as f64 * scale).round() as u32).max(1);
        let height = ((orig_h as f64 * scale).round() as u32).max(1);
        let resized = decoded.resize_exact(width, height, FilterType::Triangle);
        let mut out = Cursor::new(Vec::new());
        resized.write_to(&mut out, ImageFormat::Png).map_err(|err| format!("The image could not be resized: {err}"))?;
        Ok(StudioAssetThumbnailOutput { bytes: out.into_inner(), width, height })
    }
}

#[cfg(test)]
mod tests {
    use image::{DynamicImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
    use std::io::Cursor;

    use super::*;
    use crate::image_validation::{StudioImageDimensionLimits, validate_studio_image};

    #[test]
    fn native_thumbnailer_resizes_png_preserving_aspect_ratio() {
        let img = DynamicImage::ImageRgba8(RgbaImage::new(800, 400));
        let mut raw = Cursor::new(Vec::new());
        img.write_to(&mut raw, ImageFormat::Png).expect("encode source png");

        let out = NativeStudioThumbnailer
            .render(StudioAssetThumbnailInput {
                bytes: raw.into_inner(),
                media_type: StudioAssetMediaType::Png,
                edge: StudioAssetThumbnailEdge::Edge256,
            })
            .expect("render thumbnail");
        assert_eq!(out.width, 256);
        assert_eq!(out.height, 128);
        let validated = validate_studio_image(&out.bytes, Some("image/png"), StudioImageDimensionLimits::default())
            .expect("thumbnail is valid png");
        assert_eq!(validated.width, 256);
        assert_eq!(validated.height, 128);
    }

    #[test]
    fn native_thumbnailer_resizes_jpeg_preserving_aspect_ratio() {
        let img = DynamicImage::ImageRgb8(RgbImage::from_fn(800, 400, |x, y| {
            Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
        }));
        let mut raw = Cursor::new(Vec::new());
        img.write_to(&mut raw, ImageFormat::Jpeg).expect("encode source jpeg");
        let bytes = raw.into_inner();
        let source = validate_studio_image(&bytes, Some("image/jpeg"), StudioImageDimensionLimits::default())
            .expect("source is valid jpeg");
        assert_eq!(source.media_type, StudioAssetMediaType::Jpeg);
        assert_eq!((source.width, source.height), (800, 400));

        let out = NativeStudioThumbnailer
            .render(StudioAssetThumbnailInput {
                bytes,
                media_type: StudioAssetMediaType::Jpeg,
                edge: StudioAssetThumbnailEdge::Edge256,
            })
            .expect("render jpeg thumbnail");
        assert_eq!(out.width, 256);
        assert_eq!(out.height, 128);
        let validated = validate_studio_image(&out.bytes, Some("image/png"), StudioImageDimensionLimits::default())
            .expect("thumbnail is valid png");
        assert_eq!(validated.media_type, StudioAssetMediaType::Png);
        assert_eq!(validated.width, 256);
        assert_eq!(validated.height, 128);
    }

    #[test]
    fn native_thumbnailer_resizes_webp_preserving_aspect_ratio() {
        let img = DynamicImage::ImageRgba8(RgbaImage::from_fn(400, 800, |x, y| {
            Rgba([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8, 255])
        }));
        let mut raw = Cursor::new(Vec::new());
        img.write_to(&mut raw, ImageFormat::WebP).expect("encode source webp");
        let bytes = raw.into_inner();
        let source = validate_studio_image(&bytes, Some("image/webp"), StudioImageDimensionLimits::default())
            .expect("source is valid webp");
        assert_eq!(source.media_type, StudioAssetMediaType::Webp);
        assert_eq!((source.width, source.height), (400, 800));

        let out = NativeStudioThumbnailer
            .render(StudioAssetThumbnailInput {
                bytes,
                media_type: StudioAssetMediaType::Webp,
                edge: StudioAssetThumbnailEdge::Edge256,
            })
            .expect("render webp thumbnail");
        assert_eq!(out.width, 128);
        assert_eq!(out.height, 256);
        let validated = validate_studio_image(&out.bytes, Some("image/png"), StudioImageDimensionLimits::default())
            .expect("thumbnail is valid png");
        assert_eq!(validated.media_type, StudioAssetMediaType::Png);
        assert_eq!(validated.width, 128);
        assert_eq!(validated.height, 256);
    }
}
