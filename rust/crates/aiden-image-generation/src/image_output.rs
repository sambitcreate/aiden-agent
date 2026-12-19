//! Port of `main/services/pi-model-image-output.ts`: validates provider image output, or reference
//! images, with one decode per image.

use std::borrow::Cow;

use aiden_chats::chat_artifacts::validate_display_image_dimensions;
use aiden_core::{utf16_len, utf16_prefix};
use aiden_json::Value;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use crate::models::{ImageContent, ImagesItem};

/// `MAX_GENERATED_IMAGES`.
pub const MAX_GENERATED_IMAGES: usize = 4;
/// `MAX_GENERATED_IMAGE_BYTES`.
pub const MAX_GENERATED_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const OUTPUT_MIME_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];
const MAX_ITEMS: usize = 64;
const MAX_TEXT_BYTES: usize = 32_768;
const MAX_DESCRIPTION: usize = 8_192;

/// What happens past 4 images or 8 MiB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageOverflow {
    /// Fail (chat `generate_image` and its references).
    Reject,
    /// Keep the first valid images that fit and flag the rest, so a paid attempt is never failed
    /// for returning extra interim images (Create Images).
    Truncate,
}

/// The size of one parsed image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageSize {
    /// Decoded bytes.
    pub bytes: usize,
    /// Width in pixels.
    pub width: u64,
    /// Height in pixels.
    pub height: u64,
}

impl ImageSize {
    /// `width * height`.
    pub const fn pixels(self) -> u64 {
        self.width.saturating_mul(self.height)
    }
}

/// `ParsedGeneratedImages`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedGeneratedImages {
    /// The usable images.
    pub images: Vec<ImageContent>,
    /// Their sizes, in the same order.
    pub sizes: Vec<ImageSize>,
    /// The caption.
    pub description: String,
    /// Something was left out.
    pub truncated: bool,
}

/// `BASE64` plus `hasCanonicalBase64Padding`.
fn base64_shape(data: &str) -> Result<(), String> {
    let payload = data.strip_suffix("==").or_else(|| data.strip_suffix('=')).unwrap_or(data);
    let alphabet = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/';
    if data.len() > MAX_GENERATED_IMAGE_BYTES.div_ceil(3) * 4
        || !data.len().is_multiple_of(4)
        || payload.is_empty()
        || !payload.bytes().all(alphabet)
    {
        return Err("Invalid generated image data.".to_owned());
    }
    Ok(())
}

fn parse_image(image: &ImageContent, name: &str) -> Result<(Vec<u8>, ImageSize), String> {
    if !OUTPUT_MIME_TYPES.contains(&image.mime_type.as_str()) {
        return Err("Invalid generated image data.".to_owned());
    }
    base64_shape(&image.data)?;
    // The strict engine also refuses nonzero trailing bits, as the canonical-padding check does.
    let bytes = STANDARD.decode(&image.data).map_err(|_| "Invalid generated image encoding.".to_owned())?;
    let (width, height) = validate_display_image_dimensions(&bytes, &image.mime_type, name)?;
    let size = ImageSize { bytes: bytes.len(), width, height };
    Ok((bytes, size))
}

/// `parseGeneratedImages`, also returning each image's decoded bytes.
pub fn decode_generated_images(
    output: &[ImagesItem],
    name: &str,
    overflow: ImageOverflow,
) -> Result<(ParsedGeneratedImages, Vec<Vec<u8>>), String> {
    if output.len() > MAX_ITEMS {
        return Err("Invalid image-generation output.".to_owned());
    }
    decode_items(output.iter().map(|item| Ok(Cow::Borrowed(item))), name, overflow)
}

/// Reads the items in order, so the first problem is the one reported. An `Err` item is one that is
/// neither text nor an image.
fn decode_items<'a>(
    items: impl Iterator<Item = Result<Cow<'a, ImagesItem>, String>>,
    name: &str,
    overflow: ImageOverflow,
) -> Result<(ParsedGeneratedImages, Vec<Vec<u8>>), String> {
    let truncate = overflow == ImageOverflow::Truncate;
    let mut parsed = ParsedGeneratedImages::default();
    let mut decoded = Vec::new();
    let mut total = 0_usize;
    for item in items {
        let item = match item {
            Ok(item) => item,
            Err(_) if truncate => continue,
            Err(message) => return Err(message),
        };
        let image = match item.as_ref() {
            ImagesItem::Text(text) => {
                if text.len() > MAX_TEXT_BYTES {
                    // A paid result is not failed for an unusable caption.
                    if truncate {
                        continue;
                    }
                    return Err("Invalid image description.".to_owned());
                }
                let room = MAX_DESCRIPTION.saturating_sub(utf16_len(&parsed.description));
                parsed.description.push_str(utf16_prefix(text, room));
                continue;
            }
            ImagesItem::Image(image) => image,
        };
        // The 4-image and 8 MiB limits are checked before the dimensions, as the decoded size is
        // known from the base64 length alone.
        let over = base64_shape(&image.data).is_ok()
            && (total + base64_byte_length(&image.data) > MAX_GENERATED_IMAGE_BYTES
                || parsed.images.len() >= MAX_GENERATED_IMAGES);
        let result = if over {
            Err("Generated images exceed the 4-image or 8 MiB output limit.".to_owned())
        } else {
            parse_image(image, name)
        };
        match result {
            Ok((bytes, size)) => {
                total += bytes.len();
                parsed.images.push(image.clone());
                parsed.sizes.push(size);
                decoded.push(bytes);
            }
            // A malformed interim image is skipped instead of failing the paid result.
            Err(_) if truncate => parsed.truncated = true,
            Err(message) => return Err(message),
        }
    }
    if parsed.images.is_empty() {
        return Err("The model returned no generated images.".to_owned());
    }
    Ok((parsed, decoded))
}

/// `parseGeneratedImages`.
pub fn parse_generated_images(
    output: &[ImagesItem],
    name: &str,
    overflow: ImageOverflow,
) -> Result<ParsedGeneratedImages, String> {
    decode_generated_images(output, name, overflow).map(|(parsed, _)| parsed)
}

/// [`parse_generated_images`] for output still in its JSON form, whose items may be anything.
pub fn parse_generated_images_value(
    output: &Value,
    name: &str,
    overflow: ImageOverflow,
) -> Result<ParsedGeneratedImages, String> {
    let items = output
        .as_array()
        .filter(|items| items.len() <= MAX_ITEMS)
        .ok_or_else(|| "Invalid image-generation output.".to_owned())?;
    let typed = items.iter().map(|item| image_item(item).map(Cow::Owned));
    decode_items(typed, name, overflow).map(|(parsed, _)| parsed)
}

fn image_item(item: &Value) -> Result<ImagesItem, String> {
    if item.as_object().is_none() {
        return Err("Invalid image-generation content.".to_owned());
    }
    let text = |key: &str| item.get(key).and_then(Value::as_str).map(str::to_owned);
    let kind = text("type");
    if kind.as_deref() == Some("text") {
        return text("text").map(ImagesItem::Text).ok_or_else(|| "Invalid image description.".to_owned());
    }
    // A field that is missing or of another type reads as empty, which no image passes.
    let field = |key: &str| text(key).filter(|_| kind.as_deref() == Some("image")).unwrap_or_default();
    Ok(ImagesItem::Image(ImageContent { mime_type: field("mimeType"), data: field("data") }))
}

/// `base64ByteLength`.
pub fn base64_byte_length(data: &str) -> usize {
    let padding = if data.ends_with("==") { 2 } else { usize::from(data.ends_with('=')) };
    (data.len() * 3 / 4).saturating_sub(padding)
}
