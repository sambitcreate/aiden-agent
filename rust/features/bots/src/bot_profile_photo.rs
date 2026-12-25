//! Bot canonical profile photo: source validation, the in-memory photo store, the look popover's
//! Choose photo / Remove photo flow and avatar projection
//! (`renderer/main/bots/bot-panel-header.tsx`'s look popover,
//! `renderer/lib/bot-canonical-photo-cache.ts`, `main/services/bot-avatar-store-core.ts`,
//! `main/services/aiden-remote-protocol.ts`'s avatar upload parser and
//! `renderer/components/bot-avatar.tsx`).
//!
//! The renderer checks the chosen file's type and image magic, encodes its bytes as canonical
//! base64 and asks the host to write it; the avatar only reads the canonical PNG projection after
//! the write lands and the photo cache is invalidated. Async writes return `None` from the host
//! and settle through [`complete_set_photo`] / [`complete_remove_photo`].

use std::collections::BTreeMap;
use std::rc::Rc;

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::popover;
use rune::{El, Tx, col, el, row};
use serde::{Deserialize, Serialize};

use crate::Look;
use crate::bot_avatar::{BotAvatarProps, BotAvatarSize, PhotoLoading, bot_avatar};
use crate::bot_create_flow::{BotDefinition, LookChange, bot_look_picker, user_facing_error_message};
use crate::sprite::{BotAvatar as BotAvatarRecipe, DEFAULT_BOT_AVATAR};
use aiden_ui::live_guard::live_guard_you;

// ---------------------------------------------------------------------------
// Canonical photo / upload types
// ---------------------------------------------------------------------------

/// `BotRendererCanonicalPhoto`: the canonical PNG projected to the renderer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRendererCanonicalPhoto {
    pub asset_revision: String,
    pub data_url: String,
}

/// `BotAvatarUploadRequest` (`AidenRemoteBotAvatarUploadRequest`, JSON camelCase).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotAvatarUploadRequest {
    pub mime_type: String,
    pub data: String,
}

/// `AidenRemoteBotAvatarUploadRequest` bounds.
pub const AIDEN_REMOTE_BOT_MAX_AVATAR_BYTES: usize = 4 * 1_048_576;
pub const AIDEN_REMOTE_BOT_MAX_AVATAR_BASE64_CHARACTERS: usize = 5_592_408;

/// `bot-avatar-store-core.ts` limits.
pub const BOT_AVATAR_SOURCE_MAX_BYTES: usize = 4 * 1_048_576;
pub const BOT_AVATAR_CANONICAL_EDGE: u32 = 512;
pub const BOT_AVATAR_CANONICAL_MAX_BYTES: usize = 4 * 1_048_576;
pub const BOT_AVATAR_MAX_SOURCE_EDGE: u32 = 4_096;
pub const BOT_AVATAR_MAX_SOURCE_PIXELS: u64 = 16_000_000;

/// `BotAvatarSourceMimeType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotAvatarSourceMimeType {
    Png,
    Jpeg,
}

impl BotAvatarSourceMimeType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "image/png" => Some(Self::Png),
            "image/jpeg" => Some(Self::Jpeg),
            _ => None,
        }
    }
}

/// `BotAvatarSource`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotAvatarSource {
    pub mime_type: BotAvatarSourceMimeType,
    pub bytes: Vec<u8>,
}

/// `BotAvatarDimensions`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotAvatarDimensions {
    pub width: u32,
    pub height: u32,
}

/// `BotAvatarInputError`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotAvatarInputError(pub String);

impl std::fmt::Display for BotAvatarInputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BotAvatarInputError {}

fn err(message: &str) -> BotAvatarInputError {
    BotAvatarInputError(message.to_owned())
}

fn u32_be(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn u16_be(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

/// `inspectBotAvatarSource`: validates PNG/JPEG magic, container structure and dimensions.
pub fn inspect_bot_avatar_source(source: &BotAvatarSource) -> Result<BotAvatarDimensions, BotAvatarInputError> {
    if source.bytes.is_empty() || source.bytes.len() > BOT_AVATAR_SOURCE_MAX_BYTES {
        return Err(err("The Bot photo must be a bounded PNG or JPEG."));
    }
    let bytes = &source.bytes;
    let (width, height) = match source.mime_type {
        BotAvatarSourceMimeType::Png => {
            if bytes.len() < 33
                || bytes.get(0..8) != Some(&[137, 80, 78, 71, 13, 10, 26, 10][..])
                || u32_be(bytes, 8) != Some(13)
                || bytes.get(12..16) != Some(b"IHDR")
            {
                return Err(err("The Bot photo does not match its PNG type."));
            }
            (u32_be(bytes, 16).unwrap_or(0), u32_be(bytes, 20).unwrap_or(0))
        }
        BotAvatarSourceMimeType::Jpeg => {
            if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 {
                return Err(err("The Bot photo does not match its JPEG type."));
            }
            let mut offset = 2usize;
            let mut dimensions: Option<(u32, u32)> = None;
            while offset + 4 <= bytes.len() {
                if bytes[offset] != 0xff {
                    return Err(err("The JPEG structure is invalid."));
                }
                while offset < bytes.len() && bytes[offset] == 0xff {
                    offset += 1;
                }
                if offset >= bytes.len() {
                    break;
                }
                let marker = bytes[offset];
                offset += 1;
                if marker == 0x00 || marker == 0xd9 || marker == 0xda {
                    break;
                }
                if (0xd0..=0xd7).contains(&marker) {
                    continue;
                }
                if offset + 2 > bytes.len() {
                    break;
                }
                let length = u16_be(bytes, offset).unwrap_or(0) as usize;
                if length < 2 || offset + length > bytes.len() {
                    break;
                }
                let is_sof = matches!(
                    marker,
                    0xc0 | 0xc1 | 0xc2 | 0xc3 | 0xc5 | 0xc6 | 0xc7 | 0xc9 | 0xca | 0xcb | 0xcd | 0xce | 0xcf
                );
                if is_sof && length >= 7 {
                    let h = u16_be(bytes, offset + 3).unwrap_or(0) as u32;
                    let w = u16_be(bytes, offset + 5).unwrap_or(0) as u32;
                    dimensions = Some((w, h));
                    break;
                }
                offset += length;
            }
            dimensions.ok_or_else(|| err("The JPEG dimensions are unavailable."))?
        }
    };
    if width < 1
        || height < 1
        || width > BOT_AVATAR_MAX_SOURCE_EDGE
        || height > BOT_AVATAR_MAX_SOURCE_EDGE
        || u64::from(width) * u64::from(height) > BOT_AVATAR_MAX_SOURCE_PIXELS
    {
        return Err(err("The Bot photo dimensions are outside the safe limit."));
    }
    Ok(BotAvatarDimensions { width, height })
}

/// `inspectCanonicalBotAvatarPng`: the normalized photo is a bounded 512 × 512 PNG.
pub fn inspect_canonical_bot_avatar_png(bytes: &[u8]) -> Result<(), BotAvatarInputError> {
    let dimensions =
        inspect_bot_avatar_source(&BotAvatarSource { mime_type: BotAvatarSourceMimeType::Png, bytes: bytes.to_vec() })?;
    if dimensions.width != BOT_AVATAR_CANONICAL_EDGE
        || dimensions.height != BOT_AVATAR_CANONICAL_EDGE
        || bytes.len() > BOT_AVATAR_CANONICAL_MAX_BYTES
    {
        return Err(err("The normalized Bot photo is invalid."));
    }
    Ok(())
}

/// `sniffAvatarMime`: recognises a PNG or JPEG from its magic bytes (4-byte PNG signature prefix,
/// 3-byte JPEG SOI+marker).
pub fn sniff_avatar_mime(bytes: &[u8]) -> Option<BotAvatarSourceMimeType> {
    if bytes.starts_with(&[0x89, 0x50, 0x4e, 0x47]) {
        Some(BotAvatarSourceMimeType::Png)
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(BotAvatarSourceMimeType::Jpeg)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Base64 (canonical upload data)
// ---------------------------------------------------------------------------

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard padded base64, as `FileReader.readAsDataURL` slices it after the comma.
pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).map_or(0, |b| u32::from(*b));
        let b2 = chunk.get(2).map_or(0, |b| u32::from(*b));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_ALPHABET[((triple >> 18) & 0x3f) as usize] as char);
        out.push(B64_ALPHABET[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_ALPHABET[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_ALPHABET[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_value(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Decodes canonical padded base64; `None` on invalid characters or padding.
pub fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || bytes.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for (chunk_index, chunk) in bytes.chunks(4).enumerate() {
        let last = chunk_index + 1 == bytes.len() / 4;
        let a = base64_value(chunk[0])?;
        let b = base64_value(chunk[1])?;
        let c_pad = chunk[2] == b'=';
        let d_pad = chunk[3] == b'=';
        if (c_pad || d_pad) && !last {
            return None;
        }
        if c_pad && !d_pad {
            return None;
        }
        let c = if c_pad { 0 } else { base64_value(chunk[2])? };
        let d = if d_pad { 0 } else { base64_value(chunk[3])? };
        let triple = (u32::from(a) << 18) | (u32::from(b) << 12) | (u32::from(c) << 6) | u32::from(d);
        out.push(((triple >> 16) & 0xff) as u8);
        if !c_pad {
            out.push(((triple >> 8) & 0xff) as u8);
        }
        if !d_pad {
            out.push((triple & 0xff) as u8);
        }
    }
    Some(out)
}

/// `parseAidenRemoteBotAvatarUploadRequest`: exact MIME, bounded canonical base64.
pub fn parse_bot_avatar_upload_request(mime_type: &str, data: &str) -> Result<BotAvatarUploadRequest, String> {
    if mime_type != "image/png" && mime_type != "image/jpeg" {
        return Err("Bot avatar upload request MIME type is invalid.".to_owned());
    }
    if data.len() < 4 || data.len() % 4 != 0 {
        return Err("Bot avatar upload data must be canonical base64.".to_owned());
    }
    let body = data.trim_end_matches('=');
    let padding = data.len() - body.len();
    if padding > 2 || body.is_empty() || !body.bytes().all(|b| base64_value(b).is_some()) {
        return Err("Bot avatar upload data must be canonical base64.".to_owned());
    }
    if data.len() > AIDEN_REMOTE_BOT_MAX_AVATAR_BASE64_CHARACTERS {
        return Err("Bot avatar upload data exceeds the decoded limit or is noncanonical.".to_owned());
    }
    let decoded = base64_decode(data)
        .ok_or_else(|| "Bot avatar upload data exceeds the decoded limit or is noncanonical.".to_owned())?;
    if decoded.len() > AIDEN_REMOTE_BOT_MAX_AVATAR_BYTES || base64_encode(&decoded) != data {
        return Err("Bot avatar upload data exceeds the decoded limit or is noncanonical.".to_owned());
    }
    Ok(BotAvatarUploadRequest { mime_type: mime_type.to_owned(), data: data.to_owned() })
}

// ---------------------------------------------------------------------------
// In-memory canonical photo store
// ---------------------------------------------------------------------------

/// In-memory canonical photo store: per-Bot canonical PNG data URL and asset revision, with the
/// same validation and idempotent removal as the main-process store's application adapter.
#[derive(Clone, Debug)]
pub struct BotPhotoStore {
    photos: BTreeMap<String, BotRendererCanonicalPhoto>,
    next_revision: u64,
}

impl Default for BotPhotoStore {
    fn default() -> Self {
        Self::new()
    }
}

impl BotPhotoStore {
    /// An empty store whose next write mints `photo-2` (matching the photo cache's revisions).
    pub fn new() -> Self {
        Self { photos: BTreeMap::new(), next_revision: 2 }
    }

    /// Seeds an existing canonical photo (e.g. `photo-1` from main).
    pub fn seed(&mut self, bot_id: &str, photo: BotRendererCanonicalPhoto) {
        let number = photo.asset_revision.rsplit('-').next().and_then(|value| value.parse::<u64>().ok()).unwrap_or(0);
        self.next_revision = self.next_revision.max(number + 1);
        self.photos.insert(bot_id.to_owned(), photo);
    }

    /// The current canonical photo projection for a Bot (`None` falls back to its face).
    pub fn get(&self, bot_id: &str) -> Option<BotRendererCanonicalPhoto> {
        self.photos.get(bot_id).cloned()
    }

    /// Stores a canonical photo from a validated upload request. `bots:photo:set` has already
    /// parsed the upload; the type and PNG/JPEG magic must agree before the write lands.
    pub fn put(&mut self, bot_id: &str, upload: &BotAvatarUploadRequest) -> Result<BotRendererCanonicalPhoto, String> {
        let upload = parse_bot_avatar_upload_request(&upload.mime_type, &upload.data)?;
        let declared = BotAvatarSourceMimeType::parse(&upload.mime_type)
            .ok_or_else(|| "Bot avatar upload request MIME type is invalid.".to_owned())?;
        let bytes =
            base64_decode(&upload.data).ok_or_else(|| "Bot avatar upload data must be canonical base64.".to_owned())?;
        let detected = sniff_avatar_mime(&bytes).ok_or_else(|| match declared {
            BotAvatarSourceMimeType::Png => "The Bot photo does not match its PNG type.".to_owned(),
            BotAvatarSourceMimeType::Jpeg => "The Bot photo does not match its JPEG type.".to_owned(),
        })?;
        if detected != declared {
            return Err(match declared {
                BotAvatarSourceMimeType::Png => "The Bot photo does not match its PNG type.".to_owned(),
                BotAvatarSourceMimeType::Jpeg => "The Bot photo does not match its JPEG type.".to_owned(),
            });
        }
        let asset_revision = format!("photo-{}", self.next_revision);
        self.next_revision += 1;
        let photo = BotRendererCanonicalPhoto {
            asset_revision,
            data_url: format!("data:{};base64,{}", upload.mime_type, upload.data),
        };
        self.photos.insert(bot_id.to_owned(), photo.clone());
        Ok(photo)
    }

    /// Removes a Bot's photo; back to the Bot's character.
    pub fn remove(&mut self, bot_id: &str) {
        self.photos.remove(bot_id);
    }
}

// ---------------------------------------------------------------------------
// Renderer-side photo selection and look popover
// ---------------------------------------------------------------------------

/// The file chosen in the photo picker (`File` in the renderer).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChosenPhotoFile {
    pub name: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

impl ChosenPhotoFile {
    /// A selected file with its name, MIME type and bytes.
    pub fn new(name: impl Into<String>, mime_type: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Self {
        Self { name: name.into(), mime_type: mime_type.into(), bytes: bytes.into() }
    }
}

/// A held photo write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhotoPending {
    Set,
    Remove,
}

/// The look popover's local state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BotPhotoUi {
    pub look_open: bool,
    pub photo_busy: bool,
    pub pending: Option<PhotoPending>,
}

/// The Bot look/photo host (a Bot settings header mounted over the photo store).
pub trait BotProfilePhotoHost {
    fn photo_ui(&self) -> &BotPhotoUi;
    fn photo_ui_mut(&mut self) -> &mut BotPhotoUi;
    /// The Bot whose settings header is shown.
    fn bot(&self) -> Option<BotDefinition>;
    /// `bots:getCanonicalPhoto` through the canonical photo cache.
    fn canonical_photo(&self, bot_id: &str) -> Option<BotRendererCanonicalPhoto>;
    /// The same photo's pixels, once decoded.
    fn photo_pixels(&self, _bot_id: &str) -> Option<rune::Pixels> {
        None
    }
    /// `bots:photo:set`; `Some` when answered at once, `None` when held.
    fn set_photo(&mut self, bot_id: &str, upload: BotAvatarUploadRequest) -> Option<Result<(), String>>;
    /// `bots:photo:remove`; `Some` when answered at once, `None` when held.
    fn remove_photo(&mut self, bot_id: &str) -> Option<Result<(), String>>;
    /// `invalidateBotCanonicalPhotos`.
    fn invalidate_bot_canonical_photos(&mut self);
    /// `toast.error`.
    fn toast_error(&mut self, message: &str);
    /// The hidden photo input's click: ask the host to show its file picker.
    fn open_photo_picker(&mut self) {}
    /// `updateBotIdentity(qc, bot.id, { avatar })` from the look picker / Default look.
    fn save_look(&mut self, _bot_id: &str, _avatar: BotAvatarRecipe) {}
}

/// Button/input keys in the look section.
pub const LOOK_TRIGGER_KEY: &str = "bot-look-trigger";
pub const LOOK_POPOVER_KEY: &str = "bot-look-popover";
pub const LOOK_DEFAULT_KEY: &str = "bot-look-default";
pub const CHOOSE_PHOTO_KEY: &str = "bot-look-choose-photo";
pub const REMOVE_PHOTO_KEY: &str = "bot-look-remove-photo";
pub const PHOTO_INPUT_KEY: &str = "bot-look-photo-input";

/// The avatar's rendered photo URL marker (`None` when the face is shown), attached to the avatar
/// wrapper so tests read the actual props the avatar renders with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotAvatarPhotoMarker(pub Option<String>);

/// `data-bot-settings-header` marker on the look section root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotSettingsHeaderMarker;

/// `data-bot-photo-input` marker on the hidden file input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotPhotoPickerMarker;

fn same_bot_look(left: &BotAvatarRecipe, right: &BotAvatarRecipe) -> bool {
    let left = left.resolve();
    let right = right.resolve();
    left.color == right.color && left.shape == right.shape
}

/// Opens the look popover.
pub fn open_look_popover<H: BotProfilePhotoHost + 'static>(host: &mut H) {
    host.photo_ui_mut().look_open = true;
}

/// Closes the look popover.
pub fn close_look_popover<H: BotProfilePhotoHost + 'static>(host: &mut H) {
    host.photo_ui_mut().look_open = false;
}

/// Choose photo's button press (`photoInputRef.current?.click()`).
pub fn request_choose_photo<H: BotProfilePhotoHost + 'static>(host: &mut H) {
    if host.photo_ui().photo_busy {
        return;
    }
    host.open_photo_picker();
}

/// The file input's change handler: refuses anything that is not a PNG or JPEG before any read
/// or write, reads it as base64 and writes it to the Bot. Returns without writing on refusal.
pub fn choose_photo<H: BotProfilePhotoHost + 'static>(host: &mut H, file: ChosenPhotoFile) {
    let Some(bot) = host.bot() else {
        return;
    };
    if host.photo_ui().photo_busy {
        return;
    }
    let declared = match file.mime_type.as_str() {
        "image/png" => BotAvatarSourceMimeType::Png,
        "image/jpeg" => BotAvatarSourceMimeType::Jpeg,
        _ => {
            host.toast_error("Choose a PNG or JPEG photo.");
            return;
        }
    };
    if sniff_avatar_mime(&file.bytes) != Some(declared) {
        host.toast_error("Choose a PNG or JPEG photo.");
        return;
    }
    let data = base64_encode(&file.bytes);
    let upload = BotAvatarUploadRequest { mime_type: file.mime_type, data };
    {
        let ui = host.photo_ui_mut();
        ui.photo_busy = true;
        ui.pending = None;
    }
    let bot_id = bot.id;
    match host.set_photo(&bot_id, upload) {
        Some(result) => complete_set_photo(host, result),
        None => {
            host.photo_ui_mut().pending = Some(PhotoPending::Set);
        }
    }
}

/// Settles a held `bots:photo:set`.
pub fn complete_set_photo<H: BotProfilePhotoHost + 'static>(host: &mut H, result: Result<(), String>) {
    {
        let ui = host.photo_ui_mut();
        ui.photo_busy = false;
        ui.pending = None;
    }
    match result {
        Ok(()) => host.invalidate_bot_canonical_photos(),
        Err(error) => {
            let name = host.bot().map_or_else(String::new, |bot| bot.name);
            let message = user_facing_error_message(&error, &format!("Aiden couldn’t change {name}’s photo."));
            host.toast_error(&message);
        }
    }
}

/// Remove photo: removes the Bot's canonical photo and returns the avatar to its face.
pub fn remove_photo<H: BotProfilePhotoHost + 'static>(host: &mut H) {
    let Some(bot) = host.bot() else {
        return;
    };
    if host.photo_ui().photo_busy {
        return;
    }
    {
        let ui = host.photo_ui_mut();
        ui.photo_busy = true;
        ui.pending = None;
    }
    let bot_id = bot.id;
    match host.remove_photo(&bot_id) {
        Some(result) => complete_remove_photo(host, result),
        None => {
            host.photo_ui_mut().pending = Some(PhotoPending::Remove);
        }
    }
}

/// Settles a held `bots:photo:remove`.
pub fn complete_remove_photo<H: BotProfilePhotoHost + 'static>(host: &mut H, result: Result<(), String>) {
    {
        let ui = host.photo_ui_mut();
        ui.photo_busy = false;
        ui.pending = None;
    }
    match result {
        Ok(()) => host.invalidate_bot_canonical_photos(),
        Err(error) => {
            let name = host.bot().map_or_else(String::new, |bot| bot.name);
            let message = user_facing_error_message(&error, &format!("Aiden couldn’t remove {name}’s photo."));
            host.toast_error(&message);
        }
    }
}

/// The Bot settings header's look section: avatar trigger, look popover with the colour/shape
/// picker, Default look, Choose photo, Remove photo, and the hidden PNG/JPEG file input.
pub fn bot_profile_photo_panel<H: BotProfilePhotoHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.photo_ui();
    let Some(bot) = host.bot() else {
        return live_guard_you(
            el().key("bot-settings-header").data(BotSettingsHeaderMarker).w_full().h_full().fill(p.background),
        );
    };
    let photo = host.canonical_photo(&bot.id);
    let photo_url = photo.map(|photo| photo.data_url);
    let mut avatar_props = BotAvatarProps::new(bot.avatar.clone(), bot.name.clone())
        .bot_id(bot.id.clone())
        .size(BotAvatarSize::Hero)
        .photo_loading(PhotoLoading::Immediate);
    if let Some(url) = &photo_url {
        avatar_props = avatar_props.photo(url.clone(), host.photo_pixels(&bot.id));
    }
    let avatar =
        el().key("bot-look-avatar").data(BotAvatarPhotoMarker(photo_url.clone())).child(bot_avatar(&avatar_props, p));
    let trigger_label = format!("Change {}’s look", bot.name);
    let trigger = Button::<H>::new(LOOK_TRIGGER_KEY, trigger_label.clone())
        .aria_label(trigger_label)
        .variant(Variant::Transparent)
        .content(avatar)
        .on_press(|host: &mut H, _tx: &mut Tx| {
            let ui = host.photo_ui_mut();
            ui.look_open = !ui.look_open;
        })
        .build(p, t);

    let mut root = col()
        .key("bot-settings-header")
        .data(BotSettingsHeaderMarker)
        .w_full()
        .h_full()
        .fill(p.background)
        .padding(24.0)
        .items_center()
        .gap(12.0)
        .child(row().justify_center().w_full().child(trigger));

    if ui.look_open {
        let bot_id = bot.id.clone();
        let on_change: LookChange<H> = Rc::new(move |host: &mut H, avatar: BotAvatarRecipe| {
            host.save_look(&bot_id, avatar);
        });
        let picker = bot_look_picker(bot.avatar.clone(), false, on_change, p, t);
        let default_bot_id = bot.id.clone();
        let default_look = Button::<H>::new(LOOK_DEFAULT_KEY, "Default look")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .disabled(same_bot_look(&bot.avatar, &DEFAULT_BOT_AVATAR))
            .on_press(move |host: &mut H, _tx: &mut Tx| host.save_look(&default_bot_id, DEFAULT_BOT_AVATAR))
            .build(p, t);
        let choose = Button::<H>::new(CHOOSE_PHOTO_KEY, "Choose photo")
            .variant(Variant::Filled)
            .size(Size::Small)
            .disabled(ui.photo_busy)
            .on_press(|host: &mut H, _tx: &mut Tx| request_choose_photo(host))
            .build(p, t);
        let remove = Button::<H>::new(REMOVE_PHOTO_KEY, "Remove photo")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .disabled(ui.photo_busy)
            .on_press(|host: &mut H, _tx: &mut Tx| remove_photo(host))
            .build(p, t);
        let body = col()
            .key("bot-look-popover-body")
            .w(264.0)
            .gap(12.0)
            .child(picker)
            .child(row().w_full().child(default_look))
            .child(row().w_full().gap(8.0).child(choose).child(remove));
        let content = popover::<H>(
            LOOK_POPOVER_KEY,
            LOOK_TRIGGER_KEY,
            body,
            12.0,
            |host: &mut H, _tx: &mut Tx| close_look_popover(host),
            &look.m,
            p,
        )
        .label(format!("{}’s look", bot.name));
        root = root.child(content);
    }

    root = root.child(el().key(PHOTO_INPUT_KEY).data(BotPhotoPickerMarker).a11y_hidden().size(1.0, 1.0));
    live_guard_you(root)
}

/// Alias used by the Bots host mounting contract ([`crate::host`]): the Bot settings header's
/// look/photo section.
pub fn bot_profile_photo_view<H: BotProfilePhotoHost + 'static>(host: &H, look: &Look) -> El {
    bot_profile_photo_panel(host, look)
}
