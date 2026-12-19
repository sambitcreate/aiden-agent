//! Studio asset contracts, limits, holder keys, and typed errors
//! (`main/services/studio-assets/contract.ts`).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Custom protocol scheme registered for Studio assets (`main/services/custom-schemes-core.ts`).
pub const STUDIO_ASSET_SCHEME: &str = "aiden-asset";

/// Global display-image single-edge ceiling (`main/services/display-image-limits.ts`).
pub const MAX_DISPLAY_IMAGE_DIMENSION: u32 = 16_384;

/// Global display-image total pixel ceiling (`main/services/display-image-limits.ts`).
pub const MAX_DISPLAY_IMAGE_PIXELS: u64 = 20_000_000;

/// Supported Studio asset MIME types (`STUDIO_ASSET_MEDIA_TYPES`).
pub const STUDIO_ASSET_MEDIA_TYPES: [&str; 3] = ["image/png", "image/jpeg", "image/webp"];

/// Validated Studio asset media types (`StudioAssetMediaType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StudioAssetMediaType {
    /// PNG raster image.
    #[serde(rename = "image/png")]
    Png,
    /// JPEG raster image.
    #[serde(rename = "image/jpeg")]
    Jpeg,
    /// WebP raster image.
    #[serde(rename = "image/webp")]
    Webp,
}

impl StudioAssetMediaType {
    /// Canonical lowercase MIME type string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }
}

impl fmt::Display for StudioAssetMediaType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for StudioAssetMediaType {
    type Err = StudioAssetError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "image/png" => Ok(Self::Png),
            "image/jpeg" => Ok(Self::Jpeg),
            "image/webp" => Ok(Self::Webp),
            _ => Err(StudioAssetError::new(
                StudioAssetErrorCode::InvalidImage,
                "Only PNG, JPEG and WebP images are supported.",
            )),
        }
    }
}

/// Whether `value` is one of the accepted Studio asset MIME types (`isStudioAssetMediaType`).
pub fn is_studio_asset_media_type(value: &str) -> bool {
    STUDIO_ASSET_MEDIA_TYPES.contains(&value)
}

/// Supported square-box longest-edge sizes for cached thumbnails (`StudioAssetThumbnailEdge`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StudioAssetThumbnailEdge {
    /// 256 px longest edge.
    Edge256 = 256,
    /// 512 px longest edge.
    Edge512 = 512,
}

impl StudioAssetThumbnailEdge {
    /// All thumbnail edge variants cached by the store.
    pub const ALL: [Self; 2] = [Self::Edge256, Self::Edge512];

    /// Pixel size of the longest edge.
    pub const fn pixels(self) -> u32 {
        self as u32
    }
}

impl TryFrom<u32> for StudioAssetThumbnailEdge {
    type Error = StudioAssetError;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        match value {
            256 => Ok(Self::Edge256),
            512 => Ok(Self::Edge512),
            _ => {
                Err(StudioAssetError::new(StudioAssetErrorCode::NotFound, "This studio asset is no longer available."))
            }
        }
    }
}

/// Renditions served over `aiden-asset:` grants (`StudioAssetRendition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StudioAssetRendition {
    /// Original validated bytes.
    #[serde(rename = "original")]
    Original,
    /// 256 px thumbnail.
    #[serde(rename = "thumb-256")]
    Thumb256,
    /// 512 px thumbnail.
    #[serde(rename = "thumb-512")]
    Thumb512,
}

impl StudioAssetRendition {
    /// Wire/key string form.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::Thumb256 => "thumb-256",
            Self::Thumb512 => "thumb-512",
        }
    }
}

impl fmt::Display for StudioAssetRendition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for StudioAssetRendition {
    type Err = StudioAssetError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "original" => Ok(Self::Original),
            "thumb-256" => Ok(Self::Thumb256),
            "thumb-512" => Ok(Self::Thumb512),
            _ => {
                Err(StudioAssetError::new(StudioAssetErrorCode::NotFound, "This studio asset is no longer available."))
            }
        }
    }
}

/// All holder kind strings (`STUDIO_ASSET_HOLDER_KINDS`).
pub const STUDIO_ASSET_HOLDER_KINDS: [&str; 3] = ["design", "images-workflow", "images-run"];

/// Who keeps an asset alive (`StudioAssetHolderKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StudioAssetHolderKind {
    /// Design project holder (`design`).
    #[serde(rename = "design")]
    Design,
    /// Create Images workflow holder (`images-workflow`).
    #[serde(rename = "images-workflow")]
    ImagesWorkflow,
    /// Create Images run holder (`images-run`).
    #[serde(rename = "images-run")]
    ImagesRun,
}

impl StudioAssetHolderKind {
    /// Canonical string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Design => "design",
            Self::ImagesWorkflow => "images-workflow",
            Self::ImagesRun => "images-run",
        }
    }
}

impl fmt::Display for StudioAssetHolderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for StudioAssetHolderKind {
    type Err = StudioAssetError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "design" => Ok(Self::Design),
            "images-workflow" => Ok(Self::ImagesWorkflow),
            "images-run" => Ok(Self::ImagesRun),
            _ => Err(StudioAssetError::new(StudioAssetErrorCode::InvalidHolder, "Invalid studio asset holder.")),
        }
    }
}

/// Identifies a holder keeping one or more assets alive (`StudioAssetHolder`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StudioAssetHolder {
    /// Holder namespace.
    pub kind: StudioAssetHolderKind,
    /// Holder identifier within `kind`.
    pub id: String,
}

impl StudioAssetHolder {
    /// Construct a holder from its kind and identifier.
    pub fn new(kind: StudioAssetHolderKind, id: impl Into<String>) -> Self {
        Self { kind, id: id.into() }
    }
}

/// Metadata stored in SQLite for a content-addressed Studio asset (`StudioAssetRecord`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioAssetRecord {
    /// Lowercase 64-char hex SHA-256 of the validated asset bytes.
    pub asset_id: String,
    /// Sniffed and validated image media type.
    pub media_type: StudioAssetMediaType,
    /// Exact byte length of the stored blob.
    pub bytes: u64,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Creation timestamp in milliseconds since Unix epoch.
    pub created_at: i64,
}

/// Resource and GC limits for the Studio asset store (`StudioAssetLimits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioAssetLimits {
    /// Maximum size of a single asset in bytes.
    pub max_asset_bytes: u64,
    /// Maximum total bytes across all stored assets.
    pub max_total_bytes: u64,
    /// Maximum number of stored assets.
    pub max_assets: u64,
    /// Maximum width or height of any single image in pixels.
    pub max_edge: u32,
    /// Maximum total pixel area (`width * height`) of any single image.
    pub max_pixels: u64,
    /// How long unheld assets survive after their last put or release (milliseconds).
    pub gc_grace_ms: i64,
}

/// Default production limits (`STUDIO_ASSET_LIMITS`).
pub const STUDIO_ASSET_LIMITS: StudioAssetLimits = StudioAssetLimits {
    max_asset_bytes: 32 * 1024 * 1024,
    max_total_bytes: 10 * 1024 * 1024 * 1024,
    max_assets: 100_000,
    max_edge: MAX_DISPLAY_IMAGE_DIMENSION,
    max_pixels: MAX_DISPLAY_IMAGE_PIXELS,
    gc_grace_ms: 60 * 60 * 1000,
};

impl Default for StudioAssetLimits {
    fn default() -> Self {
        STUDIO_ASSET_LIMITS
    }
}

/// Domain error codes (`StudioAssetErrorCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StudioAssetErrorCode {
    /// Bytes failed magic-byte sniffing, MIME matching, or raster structure validation.
    InvalidImage,
    /// Asset exceeds byte, edge, or total-pixel ceiling.
    TooLarge,
    /// Store-wide asset count or byte quota exceeded.
    Quota,
    /// Asset id is invalid or does not exist (or its blob was removed).
    NotFound,
    /// Holder kind or id failed validation.
    InvalidHolder,
    /// Store is closed/failed, document is destroyed, or stored file is damaged.
    Unavailable,
}

impl StudioAssetErrorCode {
    /// Wire string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidImage => "invalid_image",
            Self::TooLarge => "too_large",
            Self::Quota => "quota",
            Self::NotFound => "not_found",
            Self::InvalidHolder => "invalid_holder",
            Self::Unavailable => "unavailable",
        }
    }
}

impl fmt::Display for StudioAssetErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Typed domain error (`StudioAssetError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct StudioAssetError {
    /// Machine-readable error category.
    pub code: StudioAssetErrorCode,
    /// Human-readable message matching the TS error text.
    pub message: String,
}

impl StudioAssetError {
    /// Construct a `StudioAssetError`.
    pub fn new(code: StudioAssetErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

/// Returns `true` iff `value` is a 64-character lowercase hex SHA-256 digest (`isStudioAssetId`).
pub fn is_studio_asset_id(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_valid_holder_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes[1..].iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Format and validate a holder key (`${kind}:${id}`, `holderKey`).
pub fn holder_key(holder: &StudioAssetHolder) -> Result<String, StudioAssetError> {
    holder_key_parts(holder.kind.as_str(), &holder.id)
}

/// Format and validate a holder key from raw string parts (`kind`, `id`).
pub fn holder_key_parts(kind: &str, id: &str) -> Result<String, StudioAssetError> {
    if !STUDIO_ASSET_HOLDER_KINDS.contains(&kind) || !is_valid_holder_id(id) {
        return Err(StudioAssetError::new(StudioAssetErrorCode::InvalidHolder, "Invalid studio asset holder."));
    }
    Ok(format!("{kind}:{id}"))
}

/// Parse and validate a serialized holder key (`parseHolderKey`).
pub fn parse_holder_key(key: &str) -> Result<StudioAssetHolder, StudioAssetError> {
    let Some((kind_str, id)) = key.split_once(':') else {
        return Err(StudioAssetError::new(StudioAssetErrorCode::InvalidHolder, "Invalid studio asset holder."));
    };
    let kind = StudioAssetHolderKind::from_str(kind_str)?;
    let holder = StudioAssetHolder { kind, id: id.to_owned() };
    holder_key(&holder)?;
    Ok(holder)
}
