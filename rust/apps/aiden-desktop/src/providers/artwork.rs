//! `main/services/provider-artwork.ts`: the image library behind provider artwork, and its pixels
//! for views. The rules are in [`aiden_providers::artwork`].

use std::io::Cursor;

use aiden_json::Value;
pub use aiden_providers::artwork::normalize_provider_artwork;
use aiden_providers::artwork::{ProviderArtworkCodec, ProviderArtworkNormalizer};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageFormat, RgbaImage};

thread_local! {
    /// Decoded artwork by its base64 text: a view asks for it every frame, a provider has one.
    static DECODED: std::cell::RefCell<std::collections::HashMap<String, Option<rune::Pixels>>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// `ProviderIcon`'s `<img src={providerArtworkDataUrl(artwork)}>`: the artwork's pixels when it
/// satisfies the display contract ([`normalize_provider_artwork`]) and decodes; cached per payload.
pub fn provider_artwork_pixels(value: &Value) -> Option<rune::Pixels> {
    let valid = normalize_provider_artwork(value)?;
    let data = valid.get("dataBase64").and_then(Value::as_str)?.to_owned();
    DECODED.with(|cache| {
        if let Some(hit) = cache.borrow().get(&data) {
            return hit.clone();
        }
        let decoded = BASE64
            .decode(&data)
            .ok()
            .and_then(|bytes| image::load_from_memory_with_format(&bytes, ImageFormat::Png).ok())
            .map(|img| {
                let rgba = img.to_rgba8();
                let pixels = rune::Pixels::new();
                pixels.set(rgba.width(), rgba.height(), rgba.into_raw());
                pixels
            });
        let mut cache = cache.borrow_mut();
        // Artwork is per provider and bounded; drop everything if stale payloads pile up.
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(data, decoded.clone());
        decoded
    })
}

/// Decodes with the `image` crate and rasterizes SVGs with Rune.
#[derive(Debug, Clone, Copy, Default)]
struct Codec;

impl ProviderArtworkCodec for Codec {
    type Image = DynamicImage;
    fn decode_png(&self, bytes: &[u8]) -> Option<DynamicImage> {
        image::load_from_memory_with_format(bytes, ImageFormat::Png).ok()
    }
    fn rasterize_svg(&self, source: &str) -> Option<DynamicImage> {
        // Drawn at the display size, so nothing is scaled from a larger raster.
        let (width, height, rgba) = rune::image::svg_rgba(source.as_bytes(), 64).ok()?;
        RgbaImage::from_raw(width, height, rgba).map(DynamicImage::ImageRgba8)
    }
    fn size(&self, image: &DynamicImage) -> (u32, u32) {
        image.dimensions()
    }
    fn resize(&self, image: DynamicImage, width: u32, height: u32) -> DynamicImage {
        image.resize_exact(width, height, FilterType::Lanczos3)
    }
    fn to_png(&self, image: &DynamicImage) -> Option<Vec<u8>> {
        let mut png = Cursor::new(Vec::new());
        image.write_to(&mut png, ImageFormat::Png).ok()?;
        Some(png.into_inner())
    }
}

/// `normalizeProviderArtworkInput`: an uploaded `{ name, dataBase64 }` PNG or SVG as artwork.
///
/// # Errors
/// The sentence the person sees when the file can't be used.
pub fn normalize_provider_artwork_input(value: &Value) -> Result<Value, &'static str> {
    ProviderArtworkNormalizer(Codec).normalize_input(value)
}

/// `persistableProviderArtwork`: keeps artwork that already meets the display contract, or
/// downscales and re-encodes an oversized PNG.
pub fn persistable_provider_artwork(value: &Value) -> Option<Value> {
    ProviderArtworkNormalizer(Codec).persistable(value)
}
