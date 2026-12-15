//! Private Bot avatar store, application adapter, and renderer projection:
//! `main/services/bot-avatar-store-core.ts`, `main/services/bot-avatar-store.ts`,
//! `main/services/bot-avatar-application-adapter.ts`,
//! `main/services/bot-avatar-renderer-projection.ts`.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_fs::private::{RealStorageIo, StorageIo};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use icu_normalizer::ComposingNormalizer;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::types::{BotAvatarAppearance, BotDefinition};

/// Manifest file name inside the private Bot avatar root.
pub const BOT_AVATAR_MANIFEST: &str = "manifest.json";
/// Assets directory name inside the private Bot avatar root.
pub const BOT_AVATAR_ASSETS_DIRECTORY: &str = "assets";
/// Current manifest version.
pub const BOT_AVATAR_STORE_VERSION: u32 = 1;
/// Max source upload bytes (4 MiB).
pub const BOT_AVATAR_SOURCE_MAX_BYTES: usize = 4 * 1_048_576;
/// Canonical normalized edge size (512×512).
pub const BOT_AVATAR_CANONICAL_EDGE: u32 = 512;
/// Max canonical PNG bytes (4 MiB).
pub const BOT_AVATAR_CANONICAL_MAX_BYTES: usize = 4 * 1_048_576;
/// Max source edge (4096 px).
pub const BOT_AVATAR_MAX_SOURCE_EDGE: u32 = 4_096;
/// Max source pixel count (16M px).
pub const BOT_AVATAR_MAX_SOURCE_PIXELS: u64 = 16_000_000;
/// Max stored avatar records.
pub const BOT_AVATAR_MAX_RECORDS: usize = 256;
/// Max retained operation receipts.
pub const BOT_AVATAR_MAX_RECEIPTS: usize = 1_024;

const MANIFEST_MAX_BYTES: usize = 4 * 1_048_576;

/// Source MIME type accepted by the Bot avatar store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BotAvatarSourceMimeType {
    /// `image/png`
    #[serde(rename = "image/png")]
    ImagePng,
    /// `image/jpeg`
    #[serde(rename = "image/jpeg")]
    ImageJpeg,
}

impl BotAvatarSourceMimeType {
    /// Wire MIME string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ImagePng => "image/png",
            Self::ImageJpeg => "image/jpeg",
        }
    }
}

/// Raw avatar source upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAvatarSource {
    /// Declared MIME type.
    pub mime_type: BotAvatarSourceMimeType,
    /// Source image bytes.
    pub bytes: Vec<u8>,
}

/// Decoded image dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotAvatarDimensions {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

/// File incarnation (`dev`/`ino` as decimal strings).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotAvatarAssetIncarnation {
    /// Device id.
    pub device: String,
    /// Inode id.
    pub inode: String,
}

/// Stored asset metadata in the private manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotAvatarStoredAsset {
    /// Canonical UUIDv4 asset id.
    pub asset_id: String,
    /// Exact byte size.
    pub byte_size: usize,
    /// Lowercase SHA-256 hex digest.
    pub digest: String,
    /// File incarnation.
    pub incarnation: BotAvatarAssetIncarnation,
}

/// Public metadata for a canonical Bot avatar asset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotAvatarAssetMetadata {
    /// Opaque revision token (`avatar_revision_<32 hex>`).
    pub asset_revision: String,
    /// Always `"image/png"`.
    pub mime_type: String,
    /// Always 512.
    pub width: u32,
    /// Always 512.
    pub height: u32,
    /// Canonical PNG byte size.
    pub byte_size: usize,
}

/// Canonical avatar content read from the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAvatarContent {
    /// Public metadata.
    pub metadata: BotAvatarAssetMetadata,
    /// Canonical PNG bytes.
    pub bytes: Vec<u8>,
}

/// Record stored in `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotAvatarRecord {
    /// Local owner id.
    pub owner_id: String,
    /// Bot id.
    pub bot_id: String,
    /// Asset revision.
    pub asset_revision: String,
    /// Stored asset descriptor.
    pub asset: BotAvatarStoredAsset,
    /// Last update timestamp (ms).
    pub updated_at: i64,
}

/// Mutation kind for receipts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotAvatarMutationKind {
    /// Upload/replace avatar.
    Put,
    /// Delete avatar.
    Delete,
}

/// Idempotency receipt in `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotAvatarMutationReceipt {
    /// Operation id.
    pub operation_id: String,
    /// Owner id.
    pub owner_id: String,
    /// Bot id.
    pub bot_id: String,
    /// Mutation kind.
    pub kind: BotAvatarMutationKind,
    /// Expected revision before mutation.
    pub expected_asset_revision: Option<String>,
    /// SHA-256 digest of mutation inputs.
    pub input_digest: String,
    /// Resulting asset revision.
    pub result_asset_revision: Option<String>,
    /// Completion timestamp (ms).
    pub completed_at: i64,
}

/// Manifest JSON document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotAvatarStoreDocument {
    /// Schema version (1).
    pub version: u32,
    /// Active records.
    pub records: Vec<BotAvatarRecord>,
    /// Recent receipts.
    pub receipts: Vec<BotAvatarMutationReceipt>,
}

/// Mutation scope shared by put and delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAvatarMutationScope {
    /// Stable local owner id.
    pub owner_id: String,
    /// Target Bot id.
    pub bot_id: String,
    /// Expected current asset revision (`None` means semantic fallback).
    pub expected_asset_revision: Option<String>,
    /// Idempotency operation id.
    pub operation_id: String,
}

/// Input to `BotAvatarStore::put`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutBotAvatarInput {
    /// Mutation scope.
    pub scope: BotAvatarMutationScope,
    /// Source upload.
    pub source: BotAvatarSource,
}

/// Errors from the Bot avatar store.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BotAvatarError {
    /// Corrupt or tampered private state.
    #[error("{0}")]
    State(String),
    /// Invalid caller input or normalized output.
    #[error("{0}")]
    Input(String),
    /// Avatar missing or scope mismatch.
    #[error("{0}")]
    Unavailable(String),
    /// Optimistic concurrency conflict.
    #[error("The Bot avatar changed. Refresh and try again.")]
    RevisionConflict {
        /// Current authoritative revision.
        current_asset_revision: Option<String>,
    },
    /// Operation id reused with different inputs or stale result.
    #[error("{0}")]
    Replay(String),
    /// Underlying IO/storage error.
    #[error("{0}")]
    Storage(String),
}

/// Image normalizer port producing canonical 512×512 PNG bytes.
pub trait BotAvatarNormalizer: Send + Sync {
    /// Normalize `source` with parsed `dimensions` to canonical 512×512 PNG bytes.
    fn normalize(&self, source: &BotAvatarSource, dimensions: BotAvatarDimensions) -> Result<Vec<u8>, BotAvatarError>;
}

/// Storage backend port for the Bot avatar store.
pub trait BotAvatarStorage: Send + Sync {
    /// Read raw manifest JSON value (or `None` if absent).
    fn read_manifest(&self) -> Result<Option<Value>, BotAvatarError>;
    /// Atomically write the manifest document.
    fn write_manifest(&self, document: &BotAvatarStoreDocument) -> Result<(), BotAvatarError>;
    /// Write a new asset file exclusively and return its stored descriptor.
    fn write_asset(&self, asset_id: &str, bytes: &[u8]) -> Result<BotAvatarStoredAsset, BotAvatarError>;
    /// Read a stored asset verifying incarnation and size.
    fn read_asset(&self, asset: &BotAvatarStoredAsset) -> Result<Option<Vec<u8>>, BotAvatarError>;
    /// Remove a previously stored asset verifying incarnation and size.
    fn remove_asset(&self, asset: &BotAvatarStoredAsset) -> Result<bool, BotAvatarError>;
    /// Remove an unreferenced orphan asset by id.
    fn remove_orphan_asset(&self, asset_id: &str) -> Result<bool, BotAvatarError>;
    /// List store-shaped asset UUIDs currently in the assets directory.
    fn list_asset_ids(&self) -> Result<Vec<String>, BotAvatarError>;
}

fn sha256_hex(parts: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = (write!(&mut out, "{b:02x}")).ok();
    }
    out
}

fn is_safe_identifier(value: &str, max: usize) -> bool {
    if value.is_empty() || value.len() > max || value == "." || value == ".." {
        return false;
    }
    let norm = ComposingNormalizer::new_nfkc();
    if norm.normalize(value) != value {
        return false;
    }
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
}

#[allow(clippy::expect_used, reason = "compile-time constant regex")]
fn is_asset_id(value: &str) -> bool {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$").expect("valid regex")
    });
    re.is_match(value)
}

#[allow(clippy::expect_used, reason = "compile-time constant regex")]
fn is_asset_revision(value: &str) -> bool {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^avatar_revision_[0-9a-f]{32}$").expect("valid regex"));
    re.is_match(value)
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_decimal(value: &str, allow_zero: bool) -> bool {
    if value.is_empty() {
        return false;
    }
    if value == "0" {
        return allow_zero;
    }
    let bytes = value.as_bytes();
    matches!(bytes[0], b'1'..=b'9') && bytes[1..].iter().all(u8::is_ascii_digit)
}

fn has_exact_keys(obj: &serde_json::Map<String, Value>, expected: &[&str]) -> bool {
    obj.len() == expected.len() && expected.iter().all(|k| obj.contains_key(*k))
}

fn parse_incarnation(value: &Value) -> Result<BotAvatarAssetIncarnation, BotAvatarError> {
    let Some(obj) = value.as_object() else {
        return Err(BotAvatarError::State("Bot avatar asset metadata is corrupt.".to_owned()));
    };
    if !has_exact_keys(obj, &["device", "inode"]) {
        return Err(BotAvatarError::State("Bot avatar asset metadata is corrupt.".to_owned()));
    }
    let Some(device) = obj.get("device").and_then(Value::as_str) else {
        return Err(BotAvatarError::State("Bot avatar asset metadata is corrupt.".to_owned()));
    };
    let Some(inode) = obj.get("inode").and_then(Value::as_str) else {
        return Err(BotAvatarError::State("Bot avatar asset metadata is corrupt.".to_owned()));
    };
    if !is_decimal(device, true) || !is_decimal(inode, false) {
        return Err(BotAvatarError::State("Bot avatar asset metadata is corrupt.".to_owned()));
    }
    Ok(BotAvatarAssetIncarnation { device: device.to_owned(), inode: inode.to_owned() })
}

fn parse_asset(value: &Value) -> Result<BotAvatarStoredAsset, BotAvatarError> {
    let Some(obj) = value.as_object() else {
        return Err(BotAvatarError::State("Bot avatar asset metadata is corrupt.".to_owned()));
    };
    if !has_exact_keys(obj, &["assetId", "byteSize", "digest", "incarnation"]) {
        return Err(BotAvatarError::State("Bot avatar asset metadata is corrupt.".to_owned()));
    }
    let Some(asset_id) = obj.get("assetId").and_then(Value::as_str).filter(|s| is_asset_id(s)) else {
        return Err(BotAvatarError::State("Bot avatar asset metadata is corrupt.".to_owned()));
    };
    let Some(byte_size) = obj
        .get("byteSize")
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .filter(|&n| (1..=BOT_AVATAR_CANONICAL_MAX_BYTES).contains(&n))
    else {
        return Err(BotAvatarError::State("Bot avatar asset metadata is corrupt.".to_owned()));
    };
    let Some(digest) = obj.get("digest").and_then(Value::as_str).filter(|s| is_sha256(s)) else {
        return Err(BotAvatarError::State("Bot avatar asset metadata is corrupt.".to_owned()));
    };
    let incarnation_val = obj
        .get("incarnation")
        .ok_or_else(|| BotAvatarError::State("Bot avatar asset metadata is corrupt.".to_owned()))?;
    let incarnation = parse_incarnation(incarnation_val)?;
    Ok(BotAvatarStoredAsset { asset_id: asset_id.to_owned(), byte_size, digest: digest.to_owned(), incarnation })
}

fn parse_record(value: &Value) -> Result<BotAvatarRecord, BotAvatarError> {
    let Some(obj) = value.as_object() else {
        return Err(BotAvatarError::State("Bot avatar metadata is corrupt.".to_owned()));
    };
    if !has_exact_keys(obj, &["ownerId", "botId", "assetRevision", "asset", "updatedAt"]) {
        return Err(BotAvatarError::State("Bot avatar metadata is corrupt.".to_owned()));
    }
    let Some(owner_id) = obj.get("ownerId").and_then(Value::as_str).filter(|s| is_safe_identifier(s, 160)) else {
        return Err(BotAvatarError::State("Bot avatar metadata is corrupt.".to_owned()));
    };
    let Some(bot_id) = obj.get("botId").and_then(Value::as_str).filter(|s| is_safe_identifier(s, 160)) else {
        return Err(BotAvatarError::State("Bot avatar metadata is corrupt.".to_owned()));
    };
    let Some(asset_revision) = obj.get("assetRevision").and_then(Value::as_str).filter(|s| is_asset_revision(s)) else {
        return Err(BotAvatarError::State("Bot avatar metadata is corrupt.".to_owned()));
    };
    let Some(updated_at) = obj.get("updatedAt").and_then(Value::as_i64).filter(|&v| v >= 0) else {
        return Err(BotAvatarError::State("Bot avatar metadata is corrupt.".to_owned()));
    };
    let asset_val =
        obj.get("asset").ok_or_else(|| BotAvatarError::State("Bot avatar metadata is corrupt.".to_owned()))?;
    let asset = parse_asset(asset_val)?;
    Ok(BotAvatarRecord {
        owner_id: owner_id.to_owned(),
        bot_id: bot_id.to_owned(),
        asset_revision: asset_revision.to_owned(),
        asset,
        updated_at,
    })
}

fn parse_optional_revision(value: &Value) -> Result<Option<String>, BotAvatarError> {
    if value.is_null() {
        return Ok(None);
    }
    let Some(s) = value.as_str().filter(|s| is_asset_revision(s)) else {
        return Err(BotAvatarError::State("Bot avatar mutation receipt is corrupt.".to_owned()));
    };
    Ok(Some(s.to_owned()))
}

fn parse_receipt(value: &Value) -> Result<BotAvatarMutationReceipt, BotAvatarError> {
    let Some(obj) = value.as_object() else {
        return Err(BotAvatarError::State("Bot avatar mutation receipt is corrupt.".to_owned()));
    };
    if !has_exact_keys(
        obj,
        &[
            "operationId",
            "ownerId",
            "botId",
            "kind",
            "expectedAssetRevision",
            "inputDigest",
            "resultAssetRevision",
            "completedAt",
        ],
    ) {
        return Err(BotAvatarError::State("Bot avatar mutation receipt is corrupt.".to_owned()));
    }
    let Some(operation_id) = obj.get("operationId").and_then(Value::as_str).filter(|s| is_safe_identifier(s, 128))
    else {
        return Err(BotAvatarError::State("Bot avatar mutation receipt is corrupt.".to_owned()));
    };
    let Some(owner_id) = obj.get("ownerId").and_then(Value::as_str).filter(|s| is_safe_identifier(s, 160)) else {
        return Err(BotAvatarError::State("Bot avatar mutation receipt is corrupt.".to_owned()));
    };
    let Some(bot_id) = obj.get("botId").and_then(Value::as_str).filter(|s| is_safe_identifier(s, 160)) else {
        return Err(BotAvatarError::State("Bot avatar mutation receipt is corrupt.".to_owned()));
    };
    let kind = match obj.get("kind").and_then(Value::as_str) {
        Some("put") => BotAvatarMutationKind::Put,
        Some("delete") => BotAvatarMutationKind::Delete,
        _ => return Err(BotAvatarError::State("Bot avatar mutation receipt is corrupt.".to_owned())),
    };
    let expected_val = obj
        .get("expectedAssetRevision")
        .ok_or_else(|| BotAvatarError::State("Bot avatar mutation receipt is corrupt.".to_owned()))?;
    let expected_asset_revision = parse_optional_revision(expected_val)?;
    let Some(input_digest) = obj.get("inputDigest").and_then(Value::as_str).filter(|s| is_sha256(s)) else {
        return Err(BotAvatarError::State("Bot avatar mutation receipt is corrupt.".to_owned()));
    };
    let result_val = obj
        .get("resultAssetRevision")
        .ok_or_else(|| BotAvatarError::State("Bot avatar mutation receipt is corrupt.".to_owned()))?;
    let result_asset_revision = parse_optional_revision(result_val)?;
    let Some(completed_at) = obj.get("completedAt").and_then(Value::as_i64).filter(|&v| v >= 0) else {
        return Err(BotAvatarError::State("Bot avatar mutation receipt is corrupt.".to_owned()));
    };
    Ok(BotAvatarMutationReceipt {
        operation_id: operation_id.to_owned(),
        owner_id: owner_id.to_owned(),
        bot_id: bot_id.to_owned(),
        kind,
        expected_asset_revision,
        input_digest: input_digest.to_owned(),
        result_asset_revision,
        completed_at,
    })
}

/// Strictly parse and validate a `BotAvatarStoreDocument` from JSON.
pub fn parse_bot_avatar_store_document(value: &Value) -> Result<BotAvatarStoreDocument, BotAvatarError> {
    let Some(obj) = value.as_object() else {
        return Err(BotAvatarError::State("Bot avatar store metadata is corrupt.".to_owned()));
    };
    if !has_exact_keys(obj, &["version", "records", "receipts"]) {
        return Err(BotAvatarError::State("Bot avatar store metadata is corrupt.".to_owned()));
    }
    if obj.get("version").and_then(Value::as_u64) != Some(u64::from(BOT_AVATAR_STORE_VERSION)) {
        return Err(BotAvatarError::State("Bot avatar store metadata is corrupt.".to_owned()));
    }
    let Some(records_arr) = obj.get("records").and_then(Value::as_array) else {
        return Err(BotAvatarError::State("Bot avatar store metadata is corrupt.".to_owned()));
    };
    let Some(receipts_arr) = obj.get("receipts").and_then(Value::as_array) else {
        return Err(BotAvatarError::State("Bot avatar store metadata is corrupt.".to_owned()));
    };
    if records_arr.len() > BOT_AVATAR_MAX_RECORDS || receipts_arr.len() > BOT_AVATAR_MAX_RECEIPTS {
        return Err(BotAvatarError::State("Bot avatar store metadata is corrupt.".to_owned()));
    }
    let records: Vec<BotAvatarRecord> = records_arr.iter().map(parse_record).collect::<Result<_, _>>()?;
    let receipts: Vec<BotAvatarMutationReceipt> = receipts_arr.iter().map(parse_receipt).collect::<Result<_, _>>()?;

    let mut keys = HashSet::new();
    let mut revs = HashSet::new();
    let mut ids = HashSet::new();
    for r in &records {
        if !keys.insert((r.owner_id.as_str(), r.bot_id.as_str()))
            || !revs.insert(r.asset_revision.as_str())
            || !ids.insert(r.asset.asset_id.as_str())
        {
            return Err(BotAvatarError::State("Bot avatar store metadata contains duplicate identities.".to_owned()));
        }
    }
    let mut op_ids = HashSet::new();
    for rc in &receipts {
        if !op_ids.insert(rc.operation_id.as_str()) {
            return Err(BotAvatarError::State("Bot avatar store metadata contains duplicate identities.".to_owned()));
        }
    }
    Ok(BotAvatarStoreDocument { version: BOT_AVATAR_STORE_VERSION, records, receipts })
}

/// Inspect a raw PNG or JPEG source container and validate dimensions/size bounds.
pub fn inspect_bot_avatar_source(source: &BotAvatarSource) -> Result<BotAvatarDimensions, BotAvatarError> {
    if source.bytes.is_empty() || source.bytes.len() > BOT_AVATAR_SOURCE_MAX_BYTES {
        return Err(BotAvatarError::Input("The Bot photo must be a bounded PNG or JPEG.".to_owned()));
    }
    let dimensions = match source.mime_type {
        BotAvatarSourceMimeType::ImagePng => {
            let b = &source.bytes;
            if b.len() < 33
                || &b[0..8] != b"\x89PNG\r\n\x1a\n"
                || u32::from_be_bytes([b[8], b[9], b[10], b[11]]) != 13
                || &b[12..16] != b"IHDR"
            {
                return Err(BotAvatarError::Input("The Bot photo does not match its PNG type.".to_owned()));
            }
            BotAvatarDimensions {
                width: u32::from_be_bytes([b[16], b[17], b[18], b[19]]),
                height: u32::from_be_bytes([b[20], b[21], b[22], b[23]]),
            }
        }
        BotAvatarSourceMimeType::ImageJpeg => {
            let b = &source.bytes;
            if b.len() < 4 || b[0] != 0xff || b[1] != 0xd8 {
                return Err(BotAvatarError::Input("The Bot photo does not match its JPEG type.".to_owned()));
            }
            let mut offset = 2usize;
            let mut found = None;
            while offset + 4 <= b.len() {
                if b[offset] != 0xff {
                    return Err(BotAvatarError::Input("The JPEG structure is invalid.".to_owned()));
                }
                while offset < b.len() && b[offset] == 0xff {
                    offset += 1;
                }
                if offset >= b.len() {
                    break;
                }
                let marker = b[offset];
                offset += 1;
                if marker == 0x00 || marker == 0xd9 || marker == 0xda {
                    break;
                }
                if (0xd0..=0xd7).contains(&marker) {
                    continue;
                }
                if offset + 2 > b.len() {
                    break;
                }
                let length = usize::from(u16::from_be_bytes([b[offset], b[offset + 1]]));
                if length < 2 || offset + length > b.len() {
                    break;
                }
                if matches!(
                    marker,
                    0xc0 | 0xc1 | 0xc2 | 0xc3 | 0xc5 | 0xc6 | 0xc7 | 0xc9 | 0xca | 0xcb | 0xcd | 0xce | 0xcf
                ) && length >= 7
                {
                    let height = u32::from(u16::from_be_bytes([b[offset + 3], b[offset + 4]]));
                    let width = u32::from(u16::from_be_bytes([b[offset + 5], b[offset + 6]]));
                    found = Some(BotAvatarDimensions { width, height });
                    break;
                }
                offset += length;
            }
            found.ok_or_else(|| BotAvatarError::Input("The JPEG dimensions are unavailable.".to_owned()))?
        }
    };
    if dimensions.width < 1
        || dimensions.height < 1
        || dimensions.width > BOT_AVATAR_MAX_SOURCE_EDGE
        || dimensions.height > BOT_AVATAR_MAX_SOURCE_EDGE
        || u64::from(dimensions.width) * u64::from(dimensions.height) > BOT_AVATAR_MAX_SOURCE_PIXELS
    {
        return Err(BotAvatarError::Input("The Bot photo dimensions are outside the safe limit.".to_owned()));
    }
    Ok(dimensions)
}

/// Verify canonical 512×512 PNG output.
pub fn inspect_canonical_bot_avatar_png(bytes: &[u8]) -> Result<(), BotAvatarError> {
    let dimensions = inspect_bot_avatar_source(&BotAvatarSource {
        mime_type: BotAvatarSourceMimeType::ImagePng,
        bytes: bytes.to_vec(),
    })?;
    if dimensions.width != BOT_AVATAR_CANONICAL_EDGE
        || dimensions.height != BOT_AVATAR_CANONICAL_EDGE
        || bytes.len() > BOT_AVATAR_CANONICAL_MAX_BYTES
    {
        return Err(BotAvatarError::Input("The normalized Bot photo is invalid.".to_owned()));
    }
    Ok(())
}

fn default_asset_revision() -> String {
    format!("avatar_revision_{}", RandomIds.uuid().replace('-', ""))
}

fn record_metadata(record: &BotAvatarRecord) -> BotAvatarAssetMetadata {
    BotAvatarAssetMetadata {
        asset_revision: record.asset_revision.clone(),
        mime_type: "image/png".to_owned(),
        width: BOT_AVATAR_CANONICAL_EDGE,
        height: BOT_AVATAR_CANONICAL_EDGE,
        byte_size: record.asset.byte_size,
    }
}

fn validate_scope(scope: &BotAvatarMutationScope) -> Result<(), BotAvatarError> {
    if !is_safe_identifier(&scope.owner_id, 160)
        || !is_safe_identifier(&scope.bot_id, 160)
        || !is_safe_identifier(&scope.operation_id, 128)
        || !scope.expected_asset_revision.as_deref().is_none_or(is_asset_revision)
    {
        return Err(BotAvatarError::Input("The Bot avatar mutation scope is invalid.".to_owned()));
    }
    Ok(())
}

/// Core Bot avatar store (`createBotAvatarStore`).
pub struct BotAvatarStore {
    storage: Box<dyn BotAvatarStorage>,
    normalizer: Box<dyn BotAvatarNormalizer>,
    now: Box<dyn Fn() -> i64 + Send + Sync>,
    mint_asset_id: Box<dyn Fn() -> String + Send + Sync>,
    mint_asset_revision: Box<dyn Fn() -> String + Send + Sync>,
    state: Mutex<Option<BotAvatarStoreDocument>>,
}

/// Options for [`BotAvatarStore`].
pub struct BotAvatarStoreOptions {
    /// Storage backend.
    pub storage: Box<dyn BotAvatarStorage>,
    /// Canonical normalizer.
    pub normalizer: Box<dyn BotAvatarNormalizer>,
    /// Clock returning Unix ms.
    pub now: Option<Box<dyn Fn() -> i64 + Send + Sync>>,
    /// Asset UUIDv4 minter.
    pub mint_asset_id: Option<Box<dyn Fn() -> String + Send + Sync>>,
    /// Asset revision minter.
    pub mint_asset_revision: Option<Box<dyn Fn() -> String + Send + Sync>>,
}

impl BotAvatarStore {
    /// Construct a new store.
    pub fn new(options: BotAvatarStoreOptions) -> Self {
        Self {
            storage: options.storage,
            normalizer: options.normalizer,
            now: options.now.unwrap_or_else(|| Box::new(|| SystemClock::new().now_ms())),
            mint_asset_id: options.mint_asset_id.unwrap_or_else(|| Box::new(|| RandomIds.uuid())),
            mint_asset_revision: options.mint_asset_revision.unwrap_or_else(|| Box::new(default_asset_revision)),
            state: Mutex::new(None),
        }
    }

    fn ensure_initialized<'a>(
        &self,
        guard: &'a mut Option<BotAvatarStoreDocument>,
    ) -> Result<&'a mut BotAvatarStoreDocument, BotAvatarError> {
        if guard.is_none() {
            let raw = self.storage.read_manifest()?;
            let doc = match raw {
                None => BotAvatarStoreDocument {
                    version: BOT_AVATAR_STORE_VERSION,
                    records: Vec::new(),
                    receipts: Vec::new(),
                },
                Some(val) => parse_bot_avatar_store_document(&val)?,
            };
            let referenced: HashSet<&str> = doc.records.iter().map(|r| r.asset.asset_id.as_str()).collect();
            for asset_id in self.storage.list_asset_ids()? {
                if is_asset_id(&asset_id) && !referenced.contains(asset_id.as_str()) {
                    let _ = self.storage.remove_orphan_asset(&asset_id)?;
                }
            }
            for record in &doc.records {
                let Some(bytes) = self.storage.read_asset(&record.asset)? else {
                    return Err(BotAvatarError::State(
                        "A canonical Bot avatar asset is missing or changed.".to_owned(),
                    ));
                };
                if bytes.len() != record.asset.byte_size || sha256_hex(&[&bytes]) != record.asset.digest {
                    return Err(BotAvatarError::State(
                        "A canonical Bot avatar asset is missing or changed.".to_owned(),
                    ));
                }
                inspect_canonical_bot_avatar_png(&bytes)?;
            }
            *guard = Some(doc);
        }
        guard.as_mut().ok_or_else(|| BotAvatarError::State("Bot avatar store is not initialized.".to_owned()))
    }

    /// Initialize the store and run orphan sweep + asset integrity verification.
    pub fn initialize(&self) -> Result<(), BotAvatarError> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.ensure_initialized(&mut guard)?;
        Ok(())
    }

    /// Return current avatar metadata for `(owner_id, bot_id)`.
    pub fn metadata(&self, owner_id: &str, bot_id: &str) -> Result<Option<BotAvatarAssetMetadata>, BotAvatarError> {
        if !is_safe_identifier(owner_id, 160) || !is_safe_identifier(bot_id, 160) {
            return Err(BotAvatarError::Unavailable("Bot avatar unavailable.".to_owned()));
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let doc = self.ensure_initialized(&mut guard)?;
        Ok(doc.records.iter().find(|r| r.owner_id == owner_id && r.bot_id == bot_id).map(record_metadata))
    }

    /// Read canonical PNG bytes for an exact `(owner_id, bot_id, asset_revision)`.
    pub fn read(&self, owner_id: &str, bot_id: &str, asset_revision: &str) -> Result<BotAvatarContent, BotAvatarError> {
        if !is_safe_identifier(owner_id, 160) || !is_safe_identifier(bot_id, 160) || !is_asset_revision(asset_revision)
        {
            return Err(BotAvatarError::Unavailable("Bot avatar unavailable.".to_owned()));
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let doc = self.ensure_initialized(&mut guard)?;
        let Some(record) = doc
            .records
            .iter()
            .find(|r| r.owner_id == owner_id && r.bot_id == bot_id)
            .filter(|r| r.asset_revision == asset_revision)
        else {
            return Err(BotAvatarError::Unavailable("Bot avatar unavailable.".to_owned()));
        };
        let bytes = self
            .storage
            .read_asset(&record.asset)
            .map_err(|_| BotAvatarError::Unavailable("Bot avatar unavailable.".to_owned()))?;
        let Some(bytes) = bytes else {
            return Err(BotAvatarError::Unavailable("Bot avatar unavailable.".to_owned()));
        };
        if bytes.len() != record.asset.byte_size || sha256_hex(&[&bytes]) != record.asset.digest {
            return Err(BotAvatarError::Unavailable("Bot avatar unavailable.".to_owned()));
        }
        inspect_canonical_bot_avatar_png(&bytes)?;
        Ok(BotAvatarContent { metadata: record_metadata(record), bytes })
    }

    /// Upload or replace a Bot avatar atomically with revision check and idempotency.
    pub fn put(&self, input: PutBotAvatarInput) -> Result<BotAvatarAssetMetadata, BotAvatarError> {
        validate_scope(&input.scope)?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let doc = self.ensure_initialized(&mut guard)?;
        let dimensions = inspect_bot_avatar_source(&input.source)?;
        let source_digest = sha256_hex(&[input.source.mime_type.as_str().as_bytes(), &input.source.bytes]);

        if let Some(receipt) = doc.receipts.iter().find(|r| r.operation_id == input.scope.operation_id) {
            if receipt.owner_id != input.scope.owner_id
                || receipt.bot_id != input.scope.bot_id
                || receipt.kind != BotAvatarMutationKind::Put
                || receipt.expected_asset_revision != input.scope.expected_asset_revision
                || receipt.input_digest != source_digest
            {
                return Err(BotAvatarError::Replay("The Bot avatar operation identity was reused.".to_owned()));
            }
            let current_rev = doc
                .records
                .iter()
                .find(|r| r.owner_id == input.scope.owner_id && r.bot_id == input.scope.bot_id)
                .map(|r| r.asset_revision.clone());
            if current_rev != receipt.result_asset_revision {
                return Err(BotAvatarError::Replay("The Bot avatar operation is no longer current.".to_owned()));
            }
            let rec = doc
                .records
                .iter()
                .find(|r| r.owner_id == input.scope.owner_id && r.bot_id == input.scope.bot_id)
                .ok_or_else(|| BotAvatarError::Replay("The Bot avatar operation is no longer current.".to_owned()))?;
            return Ok(record_metadata(rec));
        }

        let current =
            doc.records.iter().find(|r| r.owner_id == input.scope.owner_id && r.bot_id == input.scope.bot_id).cloned();
        if current.as_ref().map(|r| r.asset_revision.as_str()) != input.scope.expected_asset_revision.as_deref() {
            return Err(BotAvatarError::RevisionConflict { current_asset_revision: current.map(|r| r.asset_revision) });
        }
        if current.is_none() && doc.records.len() >= BOT_AVATAR_MAX_RECORDS {
            return Err(BotAvatarError::State("The Bot avatar store is full.".to_owned()));
        }

        let canonical = self.normalizer.normalize(&input.source, dimensions)?;
        inspect_canonical_bot_avatar_png(&canonical)?;

        let asset_id = (self.mint_asset_id)();
        let asset_revision = (self.mint_asset_revision)();
        if !is_asset_id(&asset_id) || !is_asset_revision(&asset_revision) {
            return Err(BotAvatarError::State("The Bot avatar identity generator is invalid.".to_owned()));
        }
        let asset = self.storage.write_asset(&asset_id, &canonical)?;
        if asset.asset_id != asset_id
            || asset.byte_size != canonical.len()
            || asset.digest != sha256_hex(&[&canonical])
            || !is_decimal(&asset.incarnation.device, true)
            || !is_decimal(&asset.incarnation.inode, false)
        {
            return Err(BotAvatarError::State("The Bot avatar storage receipt is invalid.".to_owned()));
        }

        let record = BotAvatarRecord {
            owner_id: input.scope.owner_id.clone(),
            bot_id: input.scope.bot_id.clone(),
            asset_revision: asset_revision.clone(),
            asset: asset.clone(),
            updated_at: (self.now)(),
        };

        let mut next = doc.clone();
        next.records.retain(|c| !(c.owner_id == input.scope.owner_id && c.bot_id == input.scope.bot_id));
        next.records.push(record.clone());
        next.receipts.push(BotAvatarMutationReceipt {
            operation_id: input.scope.operation_id,
            owner_id: input.scope.owner_id,
            bot_id: input.scope.bot_id,
            kind: BotAvatarMutationKind::Put,
            expected_asset_revision: input.scope.expected_asset_revision,
            input_digest: source_digest,
            result_asset_revision: Some(asset_revision),
            completed_at: (self.now)(),
        });
        if next.receipts.len() > BOT_AVATAR_MAX_RECEIPTS {
            let drain = next.receipts.len() - BOT_AVATAR_MAX_RECEIPTS;
            next.receipts.drain(0..drain);
        }

        if let Err(err) = self.storage.write_manifest(&next) {
            let _ = (self.storage.remove_asset(&asset)).ok();
            return Err(err);
        }
        *doc = next;
        if let Some(prev) = current {
            let _ = (self.storage.remove_asset(&prev.asset)).ok();
        }
        Ok(record_metadata(&record))
    }

    /// Delete a Bot avatar with revision check and idempotency.
    pub fn delete(&self, scope: BotAvatarMutationScope) -> Result<(), BotAvatarError> {
        validate_scope(&scope)?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let doc = self.ensure_initialized(&mut guard)?;
        let input_digest = sha256_hex(&[b"delete"]);

        if let Some(receipt) = doc.receipts.iter().find(|r| r.operation_id == scope.operation_id) {
            if receipt.owner_id != scope.owner_id
                || receipt.bot_id != scope.bot_id
                || receipt.kind != BotAvatarMutationKind::Delete
                || receipt.expected_asset_revision != scope.expected_asset_revision
                || receipt.input_digest != input_digest
            {
                return Err(BotAvatarError::Replay("The Bot avatar operation identity was reused.".to_owned()));
            }
            let current_rev = doc
                .records
                .iter()
                .find(|r| r.owner_id == scope.owner_id && r.bot_id == scope.bot_id)
                .map(|r| r.asset_revision.clone());
            if current_rev != receipt.result_asset_revision {
                return Err(BotAvatarError::Replay("The Bot avatar operation is no longer current.".to_owned()));
            }
            return Ok(());
        }

        let current = doc.records.iter().find(|r| r.owner_id == scope.owner_id && r.bot_id == scope.bot_id).cloned();
        if current.as_ref().map(|r| r.asset_revision.as_str()) != scope.expected_asset_revision.as_deref() {
            return Err(BotAvatarError::RevisionConflict { current_asset_revision: current.map(|r| r.asset_revision) });
        }
        let Some(current) = current else {
            return Err(BotAvatarError::Unavailable("Bot avatar unavailable.".to_owned()));
        };

        let mut next = doc.clone();
        next.records.retain(|c| !(c.owner_id == scope.owner_id && c.bot_id == scope.bot_id));
        next.receipts.push(BotAvatarMutationReceipt {
            operation_id: scope.operation_id,
            owner_id: scope.owner_id,
            bot_id: scope.bot_id,
            kind: BotAvatarMutationKind::Delete,
            expected_asset_revision: scope.expected_asset_revision,
            input_digest,
            result_asset_revision: None,
            completed_at: (self.now)(),
        });
        if next.receipts.len() > BOT_AVATAR_MAX_RECEIPTS {
            let drain = next.receipts.len() - BOT_AVATAR_MAX_RECEIPTS;
            next.receipts.drain(0..drain);
        }
        self.storage.write_manifest(&next)?;
        *doc = next;
        let _ = (self.storage.remove_asset(&current.asset)).ok();
        Ok(())
    }

    /// Bot delete: erase every owner's stored photo and receipts for `bot_id`.
    pub fn delete_bot(&self, bot_id: &str) -> Result<(), BotAvatarError> {
        if !is_safe_identifier(bot_id, 160) {
            return Err(BotAvatarError::Input("Bot avatar identity is invalid.".to_owned()));
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let doc = self.ensure_initialized(&mut guard)?;
        let removed: Vec<BotAvatarRecord> = doc.records.iter().filter(|r| r.bot_id == bot_id).cloned().collect();
        let has_receipts = doc.receipts.iter().any(|r| r.bot_id == bot_id);
        if removed.is_empty() && !has_receipts {
            return Ok(());
        }
        let mut next = doc.clone();
        next.records.retain(|r| r.bot_id != bot_id);
        next.receipts.retain(|r| r.bot_id != bot_id);
        self.storage.write_manifest(&next)?;
        *doc = next;
        for record in &removed {
            let _ = (self.storage.remove_asset(&record.asset)).ok();
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// File-backed storage (`main/services/bot-avatar-store.ts`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ResolvedAvatarDirs {
    root: PathBuf,
    assets: PathBuf,
    root_incarnation: BotAvatarAssetIncarnation,
    assets_incarnation: BotAvatarAssetIncarnation,
}

/// Options for [`FileBotAvatarStorage`].
pub struct FileBotAvatarStorageOptions {
    /// Root directory provider.
    pub root: Box<dyn Fn() -> PathBuf + Send + Sync>,
    /// Optional hook called immediately before manifest rename publication.
    pub before_manifest_publish: Option<Box<dyn Fn() -> Result<(), BotAvatarError> + Send + Sync>>,
}

/// Private-directory file storage for [`BotAvatarStore`].
pub struct FileBotAvatarStorage {
    root: Box<dyn Fn() -> PathBuf + Send + Sync>,
    before_manifest_publish: Option<Box<dyn Fn() -> Result<(), BotAvatarError> + Send + Sync>>,
    resolved: Mutex<Option<ResolvedAvatarDirs>>,
}

#[cfg(unix)]
fn metadata_incarnation(meta: &fs::Metadata) -> BotAvatarAssetIncarnation {
    use std::os::unix::fs::MetadataExt as _;
    BotAvatarAssetIncarnation { device: meta.dev().to_string(), inode: meta.ino().to_string() }
}

#[cfg(unix)]
fn is_owned_regular(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    meta.file_type().is_file() && meta.uid() == RealStorageIo.uid() && (meta.mode() & 0o077) == 0
}

#[cfg(unix)]
fn ensure_owned_directory(dir: &Path) -> Result<BotAvatarAssetIncarnation, BotAvatarError> {
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
    if !dir.exists() {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder
            .create(dir)
            .map_err(|e| BotAvatarError::State(format!("The Bot avatar directory is not privately owned: {e}")))?;
    }
    let meta = fs::symlink_metadata(dir)
        .map_err(|_| BotAvatarError::State("The Bot avatar directory is not privately owned.".to_owned()))?;
    if !meta.file_type().is_dir() || meta.uid() != RealStorageIo.uid() {
        return Err(BotAvatarError::State("The Bot avatar directory is not privately owned.".to_owned()));
    }
    if (meta.mode() & 0o077) != 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|_| BotAvatarError::State("The Bot avatar directory is not privately owned.".to_owned()))?;
    }
    Ok(metadata_incarnation(&meta))
}

#[cfg(unix)]
fn open_readonly_nofollow(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    OpenOptions::new().read(true).custom_flags(libc_o_nofollow()).open(path)
}

#[cfg(unix)]
fn open_create_new_private(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc_o_nofollow()).open(path)
}

#[cfg(target_os = "macos")]
const fn libc_o_nofollow() -> i32 {
    0x0100
}

#[cfg(all(unix, not(target_os = "macos")))]
const fn libc_o_nofollow() -> i32 {
    0x20000
}

fn asset_filename(asset_id: &str) -> Result<String, BotAvatarError> {
    if !is_asset_id(asset_id) {
        return Err(BotAvatarError::State("The Bot avatar asset identity is invalid.".to_owned()));
    }
    Ok(format!("avatar-{asset_id}.png"))
}

fn sync_dir_best_effort(dir: &Path) {
    if let Ok(file) = File::open(dir) {
        let _ = (file.sync_all()).ok();
    }
}

impl FileBotAvatarStorage {
    /// Construct a new file-backed storage.
    pub fn new(options: FileBotAvatarStorageOptions) -> Self {
        Self {
            root: options.root,
            before_manifest_publish: options.before_manifest_publish,
            resolved: Mutex::new(None),
        }
    }

    fn resolve_dirs(&self) -> Result<ResolvedAvatarDirs, BotAvatarError> {
        let mut guard = self.resolved.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.clone());
        }
        let root = (self.root)();
        let assets = root.join(BOT_AVATAR_ASSETS_DIRECTORY);
        let root_incarnation = ensure_owned_directory(&root)?;
        let assets_incarnation = ensure_owned_directory(&assets)?;
        let dirs = ResolvedAvatarDirs { root, assets, root_incarnation, assets_incarnation };
        *guard = Some(dirs.clone());
        Ok(dirs)
    }

    fn assert_dirs_current(dirs: &ResolvedAvatarDirs) -> Result<(), BotAvatarError> {
        let root_info = fs::symlink_metadata(&dirs.root)
            .map_err(|_| BotAvatarError::State("The Bot avatar directory changed outside Aiden.".to_owned()))?;
        let assets_info = fs::symlink_metadata(&dirs.assets)
            .map_err(|_| BotAvatarError::State("The Bot avatar directory changed outside Aiden.".to_owned()))?;
        if root_info.file_type().is_symlink()
            || !root_info.file_type().is_dir()
            || assets_info.file_type().is_symlink()
            || !assets_info.file_type().is_dir()
            || metadata_incarnation(&root_info) != dirs.root_incarnation
            || metadata_incarnation(&assets_info) != dirs.assets_incarnation
        {
            return Err(BotAvatarError::State("The Bot avatar directory changed outside Aiden.".to_owned()));
        }
        Ok(())
    }

    fn remove_if_dirs_current(dirs: &ResolvedAvatarDirs, path: &Path) {
        if Self::assert_dirs_current(dirs).is_ok() {
            let _ = (fs::remove_file(path)).ok();
        }
    }

    fn remove_by_asset_id(
        &self,
        asset_id: &str,
        expected: Option<&BotAvatarStoredAsset>,
    ) -> Result<bool, BotAvatarError> {
        let dirs = self.resolve_dirs()?;
        Self::assert_dirs_current(&dirs)?;
        let file_path = dirs.assets.join(asset_filename(asset_id)?);
        let file = match open_readonly_nofollow(&file_path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(BotAvatarError::Storage(e.to_string())),
        };
        let info = file.metadata().map_err(|e| BotAvatarError::Storage(e.to_string()))?;
        if !is_owned_regular(&info)
            || expected
                .is_some_and(|exp| metadata_incarnation(&info) != exp.incarnation || info.len() != exp.byte_size as u64)
        {
            return Err(BotAvatarError::State("The Bot avatar asset changed outside Aiden.".to_owned()));
        }
        let current = fs::symlink_metadata(&file_path)
            .map_err(|_| BotAvatarError::State("The Bot avatar asset changed outside Aiden.".to_owned()))?;
        if !current.file_type().is_file()
            || current.file_type().is_symlink()
            || metadata_incarnation(&current) != metadata_incarnation(&info)
        {
            return Err(BotAvatarError::State("The Bot avatar asset changed outside Aiden.".to_owned()));
        }
        Self::assert_dirs_current(&dirs)?;
        fs::remove_file(&file_path).map_err(|e| BotAvatarError::Storage(e.to_string()))?;
        sync_dir_best_effort(&dirs.assets);
        Ok(true)
    }
}

impl BotAvatarStorage for FileBotAvatarStorage {
    fn read_manifest(&self) -> Result<Option<Value>, BotAvatarError> {
        let dirs = self.resolve_dirs()?;
        Self::assert_dirs_current(&dirs)?;
        let file_path = dirs.root.join(BOT_AVATAR_MANIFEST);
        let mut file = match open_readonly_nofollow(&file_path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(BotAvatarError::State("The Bot avatar manifest is unavailable.".to_owned())),
        };
        let before =
            file.metadata().map_err(|_| BotAvatarError::State("The Bot avatar manifest is unavailable.".to_owned()))?;
        if !is_owned_regular(&before) || before.len() < 2 || before.len() > MANIFEST_MAX_BYTES as u64 {
            return Err(BotAvatarError::State("The Bot avatar manifest is invalid.".to_owned()));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|_| BotAvatarError::State("The Bot avatar manifest is corrupt.".to_owned()))?;
        let after =
            file.metadata().map_err(|_| BotAvatarError::State("The Bot avatar manifest is unavailable.".to_owned()))?;
        if metadata_incarnation(&after) != metadata_incarnation(&before)
            || after.len() != before.len()
            || bytes.len() as u64 != before.len()
        {
            return Err(BotAvatarError::State("The Bot avatar manifest changed while it was read.".to_owned()));
        }
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| BotAvatarError::State("The Bot avatar manifest is corrupt.".to_owned()))
    }

    fn write_manifest(&self, document: &BotAvatarStoreDocument) -> Result<(), BotAvatarError> {
        use std::os::unix::fs::PermissionsExt as _;
        let dirs = self.resolve_dirs()?;
        Self::assert_dirs_current(&dirs)?;
        let destination = dirs.root.join(BOT_AVATAR_MANIFEST);
        let staged = dirs.root.join(format!(".manifest-{}.tmp", RandomIds.uuid()));
        let mut bytes = serde_json::to_vec_pretty(document)
            .map_err(|e| BotAvatarError::State(format!("Failed to serialize Bot avatar manifest: {e}")))?;
        bytes.push(b'\n');
        if bytes.len() > MANIFEST_MAX_BYTES {
            return Err(BotAvatarError::State("The Bot avatar manifest exceeds its private-store limit.".to_owned()));
        }
        let mut file = open_create_new_private(&staged).map_err(|e| BotAvatarError::Storage(e.to_string()))?;
        if let Err(err) = (|| -> std::io::Result<()> {
            file.write_all(&bytes)?;
            file.sync_all()?;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
            Ok(())
        })() {
            drop(file);
            Self::remove_if_dirs_current(&dirs, &staged);
            return Err(BotAvatarError::Storage(err.to_string()));
        }
        drop(file);
        if let Some(hook) = &self.before_manifest_publish
            && let Err(err) = hook()
        {
            Self::remove_if_dirs_current(&dirs, &staged);
            return Err(err);
        }
        if let Err(err) = Self::assert_dirs_current(&dirs) {
            Self::remove_if_dirs_current(&dirs, &staged);
            return Err(err);
        }
        if let Err(err) = fs::rename(&staged, &destination) {
            Self::remove_if_dirs_current(&dirs, &staged);
            return Err(BotAvatarError::Storage(err.to_string()));
        }
        sync_dir_best_effort(&dirs.root);
        Ok(())
    }

    fn write_asset(&self, asset_id: &str, bytes: &[u8]) -> Result<BotAvatarStoredAsset, BotAvatarError> {
        use std::os::unix::fs::PermissionsExt as _;
        if bytes.is_empty() || bytes.len() > BOT_AVATAR_CANONICAL_MAX_BYTES {
            return Err(BotAvatarError::State("The canonical Bot avatar bytes are invalid.".to_owned()));
        }
        let dirs = self.resolve_dirs()?;
        Self::assert_dirs_current(&dirs)?;
        let file_path = dirs.assets.join(asset_filename(asset_id)?);
        let mut file = open_create_new_private(&file_path).map_err(|e| BotAvatarError::Storage(e.to_string()))?;
        let res = (|| -> Result<BotAvatarStoredAsset, BotAvatarError> {
            file.write_all(bytes).map_err(|e| BotAvatarError::Storage(e.to_string()))?;
            file.sync_all().map_err(|e| BotAvatarError::Storage(e.to_string()))?;
            file.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|e| BotAvatarError::Storage(e.to_string()))?;
            let info = file.metadata().map_err(|e| BotAvatarError::Storage(e.to_string()))?;
            if !is_owned_regular(&info) || info.len() != bytes.len() as u64 {
                return Err(BotAvatarError::State("The canonical Bot avatar was not stored privately.".to_owned()));
            }
            Self::assert_dirs_current(&dirs)?;
            sync_dir_best_effort(&dirs.assets);
            Ok(BotAvatarStoredAsset {
                asset_id: asset_id.to_owned(),
                byte_size: bytes.len(),
                digest: sha256_hex(&[bytes]),
                incarnation: metadata_incarnation(&info),
            })
        })();
        drop(file);
        if res.is_err() {
            Self::remove_if_dirs_current(&dirs, &file_path);
        }
        res
    }

    fn read_asset(&self, asset: &BotAvatarStoredAsset) -> Result<Option<Vec<u8>>, BotAvatarError> {
        let dirs = self.resolve_dirs()?;
        Self::assert_dirs_current(&dirs)?;
        let file_path = dirs.assets.join(asset_filename(&asset.asset_id)?);
        let mut file = match open_readonly_nofollow(&file_path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(BotAvatarError::State("The Bot avatar asset is unavailable.".to_owned())),
        };
        let before =
            file.metadata().map_err(|_| BotAvatarError::State("The Bot avatar asset is unavailable.".to_owned()))?;
        if !is_owned_regular(&before)
            || metadata_incarnation(&before) != asset.incarnation
            || before.len() != asset.byte_size as u64
            || before.len() > BOT_AVATAR_CANONICAL_MAX_BYTES as u64
        {
            return Err(BotAvatarError::State("The Bot avatar asset changed outside Aiden.".to_owned()));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|_| BotAvatarError::State("The Bot avatar asset is unavailable.".to_owned()))?;
        let after =
            file.metadata().map_err(|_| BotAvatarError::State("The Bot avatar asset is unavailable.".to_owned()))?;
        if metadata_incarnation(&after) != asset.incarnation
            || after.len() != before.len()
            || bytes.len() as u64 != before.len()
        {
            return Err(BotAvatarError::State("The Bot avatar asset changed while it was read.".to_owned()));
        }
        Ok(Some(bytes))
    }

    fn remove_asset(&self, asset: &BotAvatarStoredAsset) -> Result<bool, BotAvatarError> {
        self.remove_by_asset_id(&asset.asset_id, Some(asset))
    }

    fn remove_orphan_asset(&self, asset_id: &str) -> Result<bool, BotAvatarError> {
        self.remove_by_asset_id(asset_id, None)
    }

    fn list_asset_ids(&self) -> Result<Vec<String>, BotAvatarError> {
        let dirs = self.resolve_dirs()?;
        Self::assert_dirs_current(&dirs)?;
        let mut out = Vec::new();
        for entry in fs::read_dir(&dirs.assets).map_err(|e| BotAvatarError::Storage(e.to_string()))? {
            let entry = entry.map_err(|e| BotAvatarError::Storage(e.to_string()))?;
            let ft = entry.file_type().map_err(|e| BotAvatarError::Storage(e.to_string()))?;
            if ft.is_file()
                && !ft.is_symlink()
                && let Some(name) = entry.file_name().to_str()
                && let Some(id) = name.strip_prefix("avatar-").and_then(|s| s.strip_suffix(".png"))
                && is_asset_id(id)
            {
                out.push(id.to_owned());
            }
        }
        Ok(out)
    }
}

/// Convenience constructor matching `createFileBotAvatarStore`.
pub fn create_file_bot_avatar_store(
    storage_options: FileBotAvatarStorageOptions,
    normalizer: Box<dyn BotAvatarNormalizer>,
    now: Option<Box<dyn Fn() -> i64 + Send + Sync>>,
    mint_asset_id: Option<Box<dyn Fn() -> String + Send + Sync>>,
    mint_asset_revision: Option<Box<dyn Fn() -> String + Send + Sync>>,
) -> BotAvatarStore {
    BotAvatarStore::new(BotAvatarStoreOptions {
        storage: Box::new(FileBotAvatarStorage::new(storage_options)),
        normalizer,
        now,
        mint_asset_id,
        mint_asset_revision,
    })
}

// ---------------------------------------------------------------------------
// Application adapter (`main/services/bot-avatar-application-adapter.ts`)
// ---------------------------------------------------------------------------

/// Remote/application view of a Bot avatar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotAvatarView {
    /// Semantic fallback avatar.
    pub semantic: BotAvatarAppearance,
    /// Optional canonical uploaded photo metadata.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<BotAvatarAssetMetadata>,
}

/// Upload payload for the application adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAvatarUploadRequest {
    /// Source MIME type.
    pub mime_type: BotAvatarSourceMimeType,
    /// Base64-encoded image bytes.
    pub data: String,
}

/// Mutation scope for the application adapter (owner is bound by the adapter).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAvatarApplicationMutation {
    /// Target Bot id.
    pub bot_id: String,
    /// Expected current revision.
    pub expected_asset_revision: Option<String>,
    /// Operation id.
    pub operation_id: String,
}

/// Application adapter binding a stable local `owner_id` to a [`BotAvatarStore`].
pub struct BotAvatarApplicationAdapter {
    store: Arc<BotAvatarStore>,
    owner_id: String,
}

impl BotAvatarApplicationAdapter {
    /// Create a new adapter.
    pub fn new(store: Arc<BotAvatarStore>, owner_id: impl Into<String>) -> Self {
        Self { store, owner_id: owner_id.into() }
    }

    /// Return semantic avatar plus optional canonical asset metadata.
    pub fn view(&self, bot_id: &str, semantic: BotAvatarAppearance) -> Result<BotAvatarView, BotAvatarError> {
        let asset = self.store.metadata(&self.owner_id, bot_id)?;
        Ok(BotAvatarView { semantic, asset })
    }

    /// Upload a base64-encoded avatar photo.
    pub fn put(
        &self,
        mutation: BotAvatarApplicationMutation,
        upload: BotAvatarUploadRequest,
    ) -> Result<BotAvatarAssetMetadata, BotAvatarError> {
        let bytes = BASE64_STANDARD
            .decode(upload.data.as_bytes())
            .map_err(|_| BotAvatarError::Input("The Bot photo must be valid base64.".to_owned()))?;
        self.store.put(PutBotAvatarInput {
            scope: BotAvatarMutationScope {
                owner_id: self.owner_id.clone(),
                bot_id: mutation.bot_id,
                expected_asset_revision: mutation.expected_asset_revision,
                operation_id: mutation.operation_id,
            },
            source: BotAvatarSource { mime_type: upload.mime_type, bytes },
        })
    }

    /// Delete the canonical avatar for `mutation.bot_id`.
    pub fn delete(&self, mutation: BotAvatarApplicationMutation) -> Result<(), BotAvatarError> {
        self.store.delete(BotAvatarMutationScope {
            owner_id: self.owner_id.clone(),
            bot_id: mutation.bot_id,
            expected_asset_revision: mutation.expected_asset_revision,
            operation_id: mutation.operation_id,
        })
    }

    /// Read canonical PNG bytes for `(bot_id, asset_revision)`.
    pub fn content(&self, bot_id: &str, asset_revision: &str) -> Result<BotAvatarContent, BotAvatarError> {
        self.store.read(&self.owner_id, bot_id, asset_revision)
    }
}

// ---------------------------------------------------------------------------
// Renderer projection (`main/services/bot-avatar-renderer-projection.ts`)
// ---------------------------------------------------------------------------

/// Renderer-safe canonical photo payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRendererCanonicalPhoto {
    /// Revision token.
    pub asset_revision: String,
    /// `data:image/png;base64,...` data URL.
    pub data_url: String,
}

/// Port for renderer avatar projection.
pub trait BotAvatarProjectionSource {
    /// Fetch the Bot definition by id.
    fn get_bot(&self, bot_id: &str) -> Result<Option<BotDefinition>, String>;
    /// Fetch the avatar view for a Bot.
    fn view(&self, bot_id: &str, semantic: BotAvatarAppearance) -> Result<BotAvatarView, String>;
    /// Fetch canonical bytes for a specific revision.
    fn content(&self, bot_id: &str, asset_revision: &str) -> Result<BotAvatarContent, String>;
}

/// Project a renderer-safe canonical Bot photo, reconciling at most one concurrent replacement.
pub fn project_bot_avatar_for_renderer(
    bot_id: &str,
    source: &dyn BotAvatarProjectionSource,
) -> Option<BotRendererCanonicalPhoto> {
    let bot = source.get_bot(bot_id).ok()??;
    for _ in 0..2 {
        let view = source.view(&bot.id, bot.avatar).ok()?;
        let asset = view.asset?;
        if let Ok(content) = source.content(&bot.id, &asset.asset_revision)
            && content.metadata.asset_revision == asset.asset_revision
            && content.metadata.mime_type == "image/png"
            && content.metadata.width == BOT_AVATAR_CANONICAL_EDGE
            && content.metadata.height == BOT_AVATAR_CANONICAL_EDGE
            && content.metadata.byte_size == content.bytes.len()
            && content.metadata.byte_size == asset.byte_size
        {
            return Some(BotRendererCanonicalPhoto {
                asset_revision: content.metadata.asset_revision,
                data_url: format!("data:image/png;base64,{}", BASE64_STANDARD.encode(&content.bytes)),
            });
        }
    }
    None
}
