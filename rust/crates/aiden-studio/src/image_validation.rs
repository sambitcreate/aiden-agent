//! Magic-byte sniffing, bounded header dimension parsing, and raster structure validation
//! (`main/services/studio-assets/image-validation-core.ts` and `main/services/display-image-limits.ts`).

use crate::contract::{
    MAX_DISPLAY_IMAGE_DIMENSION, MAX_DISPLAY_IMAGE_PIXELS, STUDIO_ASSET_LIMITS, StudioAssetError, StudioAssetErrorCode,
    StudioAssetLimits, StudioAssetMediaType,
};

const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

/// Pixel dimensions read from a raster image header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageDimensions {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

/// Dimension limits accepted by [`validate_studio_image`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StudioImageDimensionLimits {
    /// Maximum allowed width or height in pixels.
    pub max_edge: u32,
    /// Maximum allowed pixel count (`width * height`).
    pub max_pixels: u64,
}

impl Default for StudioImageDimensionLimits {
    fn default() -> Self {
        Self { max_edge: STUDIO_ASSET_LIMITS.max_edge, max_pixels: STUDIO_ASSET_LIMITS.max_pixels }
    }
}

impl From<StudioAssetLimits> for StudioImageDimensionLimits {
    fn from(limits: StudioAssetLimits) -> Self {
        Self { max_edge: limits.max_edge, max_pixels: limits.max_pixels }
    }
}

impl From<&StudioAssetLimits> for StudioImageDimensionLimits {
    fn from(limits: &StudioAssetLimits) -> Self {
        Self { max_edge: limits.max_edge, max_pixels: limits.max_pixels }
    }
}

/// Validated image metadata returned by [`validate_studio_image`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidatedStudioImage {
    /// Sniffed media type.
    pub media_type: StudioAssetMediaType,
    /// Validated width in pixels.
    pub width: u32,
    /// Validated height in pixels.
    pub height: u32,
}

/// Content decides the type; extensions and declared MIME types never do (`sniffStudioImageType`).
pub fn sniff_studio_image_type(bytes: &[u8]) -> Option<StudioAssetMediaType> {
    if bytes.len() >= 8 && bytes[..8] == PNG_SIGNATURE {
        return Some(StudioAssetMediaType::Png);
    }
    if bytes.len() >= 3 && bytes[0] == 0xff && bytes[1] == 0xd8 && bytes[2] == 0xff {
        return Some(StudioAssetMediaType::Jpeg);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(StudioAssetMediaType::Webp);
    }
    None
}

fn read_u16_be(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u24_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(3)?)?;
    Some(u32::from(slice[0]) | (u32::from(slice[1]) << 8) | (u32::from(slice[2]) << 16))
}

fn read_u32_be(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn has_valid_png_structure(bytes: &[u8]) -> bool {
    let mut offset = 8usize;
    let mut saw_header = false;
    let mut saw_data = false;
    while offset.saturating_add(12) <= bytes.len() {
        let Some(length) = read_u32_be(bytes, offset) else {
            return false;
        };
        let Some(end) = offset.checked_add(12).and_then(|v| v.checked_add(length as usize)) else {
            return false;
        };
        if end > bytes.len() {
            return false;
        }
        let chunk_type = &bytes[offset + 4..offset + 8];
        if chunk_type == b"acTL" || chunk_type == b"fcTL" || chunk_type == b"fdAT" {
            return false;
        }
        if !saw_header {
            if chunk_type != b"IHDR" || length != 13 {
                return false;
            }
            saw_header = true;
        } else if chunk_type == b"IHDR" {
            return false;
        }
        if chunk_type == b"IDAT" {
            saw_data = true;
        }
        if chunk_type == b"IEND" {
            return length == 0 && saw_data && end == bytes.len();
        }
        offset = end;
    }
    false
}

fn webp_chunk_dimensions(
    bytes: &[u8],
    chunk_type: &[u8],
    payload_offset: usize,
    length: usize,
) -> Option<ImageDimensions> {
    if chunk_type == b"VP8L" && length >= 5 && bytes.get(payload_offset) == Some(&0x2f) {
        let packed = read_u32_le(bytes, payload_offset + 1)?;
        return Some(ImageDimensions { width: (packed & 0x3fff) + 1, height: ((packed >> 14) & 0x3fff) + 1 });
    }
    if chunk_type == b"VP8 "
        && length >= 10
        && bytes.get(payload_offset + 3..payload_offset + 6) == Some(&[0x9d, 0x01, 0x2a])
    {
        return Some(ImageDimensions {
            width: u32::from(read_u16_le(bytes, payload_offset + 6)? & 0x3fff),
            height: u32::from(read_u16_le(bytes, payload_offset + 8)? & 0x3fff),
        });
    }
    None
}

fn inspect_webp(bytes: &[u8]) -> Option<ImageDimensions> {
    if bytes.len() < 20 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    let riff_size = u64::from(read_u32_le(bytes, 4)?);
    if riff_size.checked_add(8)? != bytes.len() as u64 {
        return None;
    }
    let mut offset = 12usize;
    let mut canvas: Option<ImageDimensions> = None;
    let mut image: Option<ImageDimensions> = None;
    while offset.saturating_add(8) <= bytes.len() {
        let chunk_type = &bytes[offset..offset + 4];
        let length = read_u32_le(bytes, offset + 4)? as usize;
        let payload_offset = offset + 8;
        let end = payload_offset.checked_add(length)?;
        let padded_end = end.checked_add(length & 1)?;
        if end > bytes.len() || padded_end > bytes.len() {
            return None;
        }
        if chunk_type == b"ANIM" || chunk_type == b"ANMF" {
            return None;
        }
        if chunk_type == b"VP8X" {
            if canvas.is_some() || length != 10 || (bytes[payload_offset] & 0x02) != 0 {
                return None;
            }
            canvas = Some(ImageDimensions {
                width: read_u24_le(bytes, payload_offset + 4)? + 1,
                height: read_u24_le(bytes, payload_offset + 7)? + 1,
            });
        }
        if chunk_type == b"VP8 " || chunk_type == b"VP8L" {
            if image.is_some() {
                return None;
            }
            image = Some(webp_chunk_dimensions(bytes, chunk_type, payload_offset, length)?);
        }
        offset = padded_end;
    }
    if offset != bytes.len() {
        return None;
    }
    let image = image?;
    if let Some(canvas_dims) = canvas
        && (canvas_dims.width != image.width || canvas_dims.height != image.height)
    {
        return None;
    }
    Some(canvas.unwrap_or(image))
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<ImageDimensions> {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 {
        return None;
    }
    let mut offset = 2usize;
    while offset + 3 < bytes.len() {
        if bytes[offset] != 0xff {
            offset += 1;
            continue;
        }
        while offset < bytes.len() && bytes[offset] == 0xff {
            offset += 1;
        }
        let marker = *bytes.get(offset)?;
        offset += 1;
        if marker == 0xd9 || marker == 0xda {
            break;
        }
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        if offset + 1 >= bytes.len() {
            break;
        }
        let segment_length = usize::from(read_u16_be(bytes, offset)?);
        if segment_length < 2 || offset + segment_length > bytes.len() {
            break;
        }
        let is_start_of_frame = (0xc0..=0xcf).contains(&marker) && !matches!(marker, 0xc4 | 0xc8 | 0xcc);
        if is_start_of_frame && segment_length >= 7 {
            return Some(ImageDimensions {
                height: u32::from(read_u16_be(bytes, offset + 3)?),
                width: u32::from(read_u16_be(bytes, offset + 5)?),
            });
        }
        offset += segment_length;
    }
    None
}

/// Read dimensions from bounded raster headers before any decode (`displayImageDimensions`).
pub fn display_image_dimensions(bytes: &[u8], media_type: StudioAssetMediaType) -> Option<ImageDimensions> {
    match media_type {
        StudioAssetMediaType::Png if bytes.len() >= 24 => {
            Some(ImageDimensions { width: read_u32_be(bytes, 16)?, height: read_u32_be(bytes, 20)? })
        }
        StudioAssetMediaType::Png => None,
        StudioAssetMediaType::Jpeg => jpeg_dimensions(bytes),
        StudioAssetMediaType::Webp if bytes.len() >= 20 => inspect_webp(bytes),
        StudioAssetMediaType::Webp => None,
    }
}

fn has_valid_raster_structure(bytes: &[u8], media_type: StudioAssetMediaType) -> bool {
    match media_type {
        StudioAssetMediaType::Png => has_valid_png_structure(bytes),
        StudioAssetMediaType::Jpeg => {
            bytes.len() >= 4 && bytes[bytes.len() - 2] == 0xff && bytes[bytes.len() - 1] == 0xd9
        }
        StudioAssetMediaType::Webp => inspect_webp(bytes).is_some(),
    }
}

/// Validate magic bytes, optional declared MIME type, raster structure, and dimension bounds
/// (`validateStudioImage`). Custom limits can only tighten global display limits, never loosen them.
pub fn validate_studio_image(
    bytes: &[u8],
    declared_mime_type: Option<&str>,
    limits: StudioImageDimensionLimits,
) -> Result<ValidatedStudioImage, StudioAssetError> {
    let Some(media_type) = sniff_studio_image_type(bytes) else {
        return Err(StudioAssetError::new(
            StudioAssetErrorCode::InvalidImage,
            "Only PNG, JPEG and WebP images are supported.",
        ));
    };
    if let Some(declared_raw) = declared_mime_type {
        let declared = declared_raw.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        let matches_sniffed =
            declared == media_type.as_str() || (declared == "image/jpg" && media_type == StudioAssetMediaType::Jpeg);
        if !matches_sniffed {
            return Err(StudioAssetError::new(
                StudioAssetErrorCode::InvalidImage,
                "The declared image type does not match its contents.",
            ));
        }
    }
    let Some(dimensions) = display_image_dimensions(bytes, media_type) else {
        return Err(StudioAssetError::new(StudioAssetErrorCode::InvalidImage, "The image is malformed."));
    };
    if dimensions.width < 1 || dimensions.height < 1 {
        return Err(StudioAssetError::new(StudioAssetErrorCode::InvalidImage, "The image is malformed."));
    }
    let pixels = u64::from(dimensions.width) * u64::from(dimensions.height);
    if dimensions.width > limits.max_edge || dimensions.height > limits.max_edge || pixels > limits.max_pixels {
        return Err(StudioAssetError::new(StudioAssetErrorCode::TooLarge, "The image is too large to decode safely."));
    }
    if !has_valid_raster_structure(bytes, media_type) {
        return Err(StudioAssetError::new(
            StudioAssetErrorCode::InvalidImage,
            "The image is malformed or has unsupported image data.",
        ));
    }
    if dimensions.width > MAX_DISPLAY_IMAGE_DIMENSION
        || dimensions.height > MAX_DISPLAY_IMAGE_DIMENSION
        || pixels > MAX_DISPLAY_IMAGE_PIXELS
    {
        return Err(StudioAssetError::new(
            StudioAssetErrorCode::InvalidImage,
            "The image is too large to decode safely (max 20,000,000 pixels).",
        ));
    }
    Ok(ValidatedStudioImage { media_type, width: dimensions.width, height: dimensions.height })
}
