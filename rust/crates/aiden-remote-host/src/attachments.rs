//! One-use Remote attachment uploads (`main/services/aiden-remote-attachments.ts`).
//!
//! A paired device uploads an image or text file for one chat, receives an opaque `att_…`
//! reference that expires after ten minutes, and spends it on its next turn in that chat. The
//! store is bounded per device, per chat, in entries and in retained representation bytes; a
//! chat deletion or a device revocation fences uploads still waiting on their chat lookup.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_json::{Object, Value};
use aiden_remote_proto::ErrorCode;
use base64::Engine as _;

use crate::{HostError, HostResult, ServiceError};

/// `MAX_AIDEN_REMOTE_ATTACHMENTS_PER_TURN`.
pub const MAX_ATTACHMENTS_PER_TURN: usize = 10;
/// `MAX_AIDEN_REMOTE_ATTACHMENT_REQUEST_BYTES`.
pub const MAX_ATTACHMENT_REQUEST_BYTES: usize = 12 * 1_048_576;
/// `AIDEN_REMOTE_ATTACHMENT_TTL_MS`.
pub const ATTACHMENT_TTL_MS: i64 = 10 * 60 * 1_000;
const MAX_PENDING_ATTACHMENTS: usize = 256;
const MAX_PENDING_ATTACHMENTS_PER_DEVICE: usize = 40;
const MAX_PENDING_ATTACHMENTS_PER_CHAT: usize = 20;
const MAX_PENDING_REPRESENTATION_BYTES: usize = 64 * 1_048_576;
const MAX_REMOTE_IMAGE_DIMENSION: u64 = 16_384;
const MAX_REMOTE_IMAGE_PIXELS: u64 = 40_000_000;
/// `MAX_IMAGE_BYTES` (`attachments.ts`).
const MAX_IMAGE_BYTES: usize = aiden_shared::attachment_contract::MAX_INLINE_IMAGE_BYTES as usize;
/// `MAX_TEXT_CHARS` (`attachments.ts`).
const MAX_TEXT_CHARS: usize = 100_000;
/// `MAX_LEGACY_TEXT_CHARS` (`attachment-contract.ts`): `MAX_TEXT_CHARS` plus the 14 UTF-16 units
/// of `"\n… [truncated]"`.
const MAX_LEGACY_TEXT_CHARS: usize = MAX_TEXT_CHARS + 14;
const MAX_ATTACHMENT_NAME_CHARS: usize = 512;
const MAX_MIME_TYPE_CHARS: usize = 128;
const TEXT_MIME_TYPES: [&str; 9] = [
    "text/plain",
    "text/markdown",
    "text/csv",
    "application/json",
    "application/xml",
    "application/yaml",
    "application/x-yaml",
    "application/javascript",
    "application/typescript",
];

fn service(code: ErrorCode, message: &str, status: u16) -> HostError {
    HostError::service(code, message, status)
}

fn capacity(message: &str) -> HostError {
    ServiceError::new(ErrorCode::HandleCapacity, message, 429).retryable().into()
}

fn deleting() -> HostError {
    service(ErrorCode::NotFound, "This Aiden chat is being deleted.", 404)
}

/// `ATTACHMENT_ID`: `att_` and 43 base64url characters.
pub fn is_attachment_id(value: &str) -> bool {
    value.len() == 47
        && value.starts_with("att_")
        && value.bytes().skip(4).all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// JS `String.prototype.trim`.
fn js_trim(value: &str) -> &str {
    value.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// `validDisplayName`.
fn valid_display_name(value: Option<&Value>) -> Option<String> {
    let cleaned = js_trim(value?.as_str()?);
    if cleaned.is_empty() || cleaned.chars().count() > 255 || cleaned.contains('/') || cleaned.contains('\\') {
        return None;
    }
    if cleaned.chars().any(|c| (c as u32) <= 0x1f || c as u32 == 0x7f) {
        return None;
    }
    Some(cleaned.to_owned())
}

fn has_exact_keys(record: &Object, keys: &[&str]) -> bool {
    record.len() == keys.len() && keys.iter().all(|key| record.contains_key(key))
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u64> {
    let pair = bytes.get(offset..offset + 2)?;
    Some(u64::from(u16::from_be_bytes([pair[0], pair[1]])))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u64> {
    let quad = bytes.get(offset..offset + 4)?;
    Some(u64::from(u32::from_be_bytes([quad[0], quad[1], quad[2], quad[3]])))
}

/// `jpegDimensions`.
fn jpeg_dimensions(bytes: &[u8]) -> Option<(u64, u64)> {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 {
        return None;
    }
    let mut offset = 2;
    while offset + 4 <= bytes.len() {
        while offset < bytes.len() && bytes[offset] == 0xff {
            offset += 1;
        }
        if offset >= bytes.len() {
            return None;
        }
        let marker = bytes[offset];
        offset += 1;
        if marker == 0xd9 || marker == 0xda {
            return None;
        }
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        let segment = read_u16(bytes, offset)? as usize;
        if segment < 2 || offset + segment > bytes.len() {
            return None;
        }
        let start_of_frame = matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf);
        if start_of_frame {
            if segment < 7 {
                return None;
            }
            let height = read_u16(bytes, offset + 3)?;
            let width = read_u16(bytes, offset + 5)?;
            return (width > 0 && height > 0).then_some((width, height));
        }
        offset += segment;
    }
    None
}

/// `imageDimensions`.
fn image_dimensions(bytes: &[u8], mime_type: &str) -> Option<(u64, u64)> {
    match mime_type {
        "image/png" => {
            if bytes.len() < 24
                || bytes[..8] != [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]
                || &bytes[12..16] != b"IHDR"
            {
                return None;
            }
            let width = read_u32(bytes, 16)?;
            let height = read_u32(bytes, 20)?;
            (width > 0 && height > 0).then_some((width, height))
        }
        "image/jpeg" => jpeg_dimensions(bytes),
        _ => None,
    }
}

/// `imageBytesMatchMime` for the canonical raster types.
fn image_bytes_match_mime(bytes: &[u8], mime_type: &str) -> bool {
    match mime_type {
        "image/png" => bytes.len() >= 8 && bytes[..8] == [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a],
        "image/jpeg" => bytes.len() >= 3 && bytes[..3] == [0xff, 0xd8, 0xff],
        _ => false,
    }
}

fn mismatch() -> HostError {
    service(ErrorCode::InvalidRequest, "The attachment data does not match its declared type or limits.", 400)
}

/// `parseUpload(input, id)`: the attachment an upload (or a restaged stored attachment) becomes.
fn parse_upload(input: &Value, id: &str) -> HostResult<Object> {
    let invalid = || service(ErrorCode::InvalidRequest, "The attachment upload is invalid.", 400);
    let record = input.as_object().ok_or_else(invalid)?;
    let name = valid_display_name(record.get("name")).ok_or_else(invalid)?;
    let kind = record.get("kind").and_then(Value::as_str).ok_or_else(invalid)?;
    if name.encode_utf16().count() > MAX_ATTACHMENT_NAME_CHARS {
        return Err(mismatch());
    }
    let mut out = Object::new();
    out.insert("id", id.into());
    out.insert("name", name.into());
    if kind == "image" {
        let mime = record.get("mimeType").and_then(Value::as_str).unwrap_or_default();
        let data = record.get("data").and_then(Value::as_str).unwrap_or_default();
        if !has_exact_keys(record, &["name", "mimeType", "kind", "data"])
            || !matches!(mime, "image/png" | "image/jpeg")
            || data.is_empty()
            || data.len() > MAX_IMAGE_BYTES.div_ceil(3) * 4
        {
            return Err(mismatch());
        }
        // `base64DecodedBytes`: canonical padded standard base64 only; anything else would
        // decode (leniently) to a size that cannot match.
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| mismatch())?;
        if bytes.len() > MAX_IMAGE_BYTES || !image_bytes_match_mime(&bytes, mime) {
            return Err(mismatch());
        }
        let (width, height) = image_dimensions(&bytes, mime).unwrap_or((0, 0));
        if width == 0
            || width > MAX_REMOTE_IMAGE_DIMENSION
            || height > MAX_REMOTE_IMAGE_DIMENSION
            || width * height > MAX_REMOTE_IMAGE_PIXELS
        {
            return Err(service(ErrorCode::InvalidRequest, "The image dimensions are invalid or too large.", 400));
        }
        out.insert("mimeType", mime.into());
        out.insert("kind", "image".into());
        out.insert("size", (bytes.len() as f64).into());
        out.insert("data", data.into());
        return Ok(out);
    }
    let mime = record.get("mimeType").and_then(Value::as_str).map(str::to_lowercase).unwrap_or_default();
    let text = record.get("text").and_then(Value::as_str);
    let Some(text) = text.filter(|_| {
        kind == "text"
            && has_exact_keys(record, &["name", "mimeType", "kind", "text"])
            && TEXT_MIME_TYPES.contains(&mime.as_str())
    }) else {
        return Err(mismatch());
    };
    if text.chars().count() > MAX_TEXT_CHARS
        || text.len() > MAX_TEXT_CHARS * 4
        || text.encode_utf16().count() > MAX_LEGACY_TEXT_CHARS
        || mime.len() > MAX_MIME_TYPE_CHARS
    {
        return Err(mismatch());
    }
    out.insert("mimeType", mime.into());
    out.insert("kind", "text".into());
    out.insert("size", (text.len() as f64).into());
    out.insert("text", text.into());
    Ok(out)
}

fn str_field<'a>(attachment: &'a Object, key: &str) -> &'a str {
    attachment.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// `attachmentRepresentationBytes([attachment])`.
fn representation_bytes(attachment: &Object) -> usize {
    let body = if str_field(attachment, "kind") == "image" {
        str_field(attachment, "data").len()
    } else {
        str_field(attachment, "text").len()
    };
    str_field(attachment, "id").len()
        + str_field(attachment, "name").len()
        + str_field(attachment, "mimeType").len()
        + body
        + 128
}

/// `attachmentInlineBytes`.
fn inline_bytes(attachments: &[Object]) -> u64 {
    attachments
        .iter()
        .map(|attachment| {
            if str_field(attachment, "kind") == "image" {
                attachment.get("size").and_then(Value::as_f64).unwrap_or(0.0) as u64
            } else {
                str_field(attachment, "text").len() as u64
            }
        })
        .sum()
}

struct Record {
    id: String,
    device_id: String,
    chat_id: String,
    attachment: Object,
    expires_at: i64,
    representation_bytes: usize,
    reserved: bool,
}

/// `projection(record)`: what a device sees of its upload; never the contents.
fn projection(record: &Record) -> Value {
    let mut out = Object::new();
    out.insert("id", record.id.as_str().into());
    for key in ["name", "mimeType", "kind", "size"] {
        if let Some(value) = record.attachment.get(key) {
            out.insert(key, value.clone());
        }
    }
    out.insert("expiresAt", crate::chats::iso_time(record.expires_at as f64).unwrap_or_default().into());
    Value::Object(out)
}

struct Lease {
    id: u64,
    device_id: String,
    chat_id: String,
    active: Arc<AtomicBool>,
}

#[derive(Default)]
struct State {
    records: Vec<Record>,
    uploads: Vec<Lease>,
    deleting: HashSet<String>,
    retained_bytes: usize,
}

impl State {
    fn remove_at(&mut self, index: usize) {
        let record = self.records.remove(index);
        self.retained_bytes = self.retained_bytes.saturating_sub(record.representation_bytes);
    }

    fn remove_id(&mut self, id: &str) {
        if let Some(index) = self.records.iter().position(|record| record.id == id) {
            self.remove_at(index);
        }
    }

    fn prune(&mut self, now: i64) {
        let expired: Vec<String> =
            self.records.iter().filter(|record| record.expires_at <= now).map(|record| record.id.clone()).collect();
        for id in expired {
            self.remove_id(&id);
        }
    }
}

/// The store's injectable clock, id source and bounds (`AidenRemoteAttachmentStore` options).
#[derive(Clone, Default)]
pub struct AttachmentStoreOptions {
    /// Wall clock (ms).
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    /// `att_…` reference source.
    pub random_id: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// Entry bound (256).
    pub max_entries: Option<usize>,
    /// Retained representation bound (64 MiB).
    pub max_representation_bytes: Option<usize>,
}

/// An upload waiting on its chat lookup (`beginUpload`).
pub struct UploadLease {
    store: Arc<Mutex<State>>,
    id: u64,
    active: Arc<AtomicBool>,
}

impl UploadLease {
    /// `assertCurrent()`: refuses once the device was revoked or the chat is being deleted.
    pub fn assert_current(&self) -> HostResult<()> {
        if self.active.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(service(ErrorCode::HandleInvalid, "The attachment upload is no longer current.", 409))
        }
    }

    /// `release()`.
    pub fn release(&self) {
        self.active.store(false, Ordering::SeqCst);
        lock(&self.store).uploads.retain(|lease| lease.id != self.id);
    }
}

impl Drop for UploadLease {
    fn drop(&mut self) {
        self.release();
    }
}

/// A send's hold on its references (`reserve`): `commit` spends them, `restore` gives them back.
pub struct Reservation {
    store: Arc<Mutex<State>>,
    ids: Vec<String>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    settled: AtomicBool,
    /// The attachments, as the turn appends them.
    pub attachments: Vec<Object>,
}

impl Reservation {
    fn settle(&self, spend: bool) {
        if self.settled.swap(true, Ordering::SeqCst) {
            return;
        }
        let mut state = lock(&self.store);
        for id in &self.ids {
            if spend {
                state.remove_id(id);
            } else if let Some(record) = state.records.iter_mut().find(|record| &record.id == id) {
                record.reserved = false;
            }
        }
        state.prune((self.now)());
    }

    /// The turn started: the references are spent.
    pub fn commit(&self) {
        self.settle(true);
    }

    /// The turn never started: the references can be sent again.
    pub fn restore(&self) {
        self.settle(false);
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `AidenRemoteAttachmentStore`.
#[derive(Clone)]
pub struct AttachmentStore {
    state: Arc<Mutex<State>>,
    options: AttachmentStoreOptions,
    leases: Arc<AtomicU64>,
}

impl Default for AttachmentStore {
    fn default() -> Self {
        Self::new(AttachmentStoreOptions::default())
    }
}

/// What `stage` kept and how many it left out.
#[derive(Debug, Clone, PartialEq)]
pub struct Staged {
    /// The new references, projected.
    pub staged: Vec<Value>,
    /// Attachments that could not be restaged.
    pub omitted: usize,
}

impl AttachmentStore {
    /// A store with `options`.
    pub fn new(options: AttachmentStoreOptions) -> Self {
        Self { state: Arc::default(), options, leases: Arc::default() }
    }

    fn now(&self) -> i64 {
        self.options
            .now
            .as_ref()
            .map_or_else(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()), |now| now())
    }

    fn clock(&self) -> Arc<dyn Fn() -> i64 + Send + Sync> {
        let store = self.clone();
        Arc::new(move || store.now())
    }

    fn next_id(&self, state: &State) -> HostResult<String> {
        let id = match &self.options.random_id {
            Some(random) => random(),
            None => {
                let mut bytes = [0u8; 32];
                aiden_remote_crypto::RandomSource::fill(&aiden_remote_crypto::OsRandom, &mut bytes)
                    .map_err(|_| allocation())?;
                format!("att_{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
            }
        };
        if !is_attachment_id(&id) || state.records.iter().any(|record| record.id == id) {
            return Err(allocation());
        }
        Ok(id)
    }

    /// `beginUpload(deviceId, chatId)`: fences the awaited chat lookup.
    pub fn begin_upload(&self, device_id: &str, chat_id: &str) -> HostResult<UploadLease> {
        let mut state = lock(&self.state);
        if state.deleting.contains(chat_id) {
            return Err(deleting());
        }
        if state.uploads.len() >= MAX_PENDING_ATTACHMENTS {
            return Err(capacity("Too many attachment uploads are in progress."));
        }
        let id = self.leases.fetch_add(1, Ordering::SeqCst);
        let active = Arc::new(AtomicBool::new(true));
        state.uploads.push(Lease {
            id,
            device_id: device_id.to_owned(),
            chat_id: chat_id.to_owned(),
            active: Arc::clone(&active),
        });
        Ok(UploadLease { store: Arc::clone(&self.state), id, active })
    }

    /// `beginChatDeletion(chatId)`: refuses uploads to the chat until the returned guard runs.
    pub fn begin_chat_deletion(&self, chat_id: &str) -> HostResult<ChatDeletion> {
        let mut state = lock(&self.state);
        if !state.deleting.insert(chat_id.to_owned()) {
            return Err(HostError::msg("This chat is already being deleted."));
        }
        for lease in state.uploads.iter().filter(|lease| lease.chat_id == chat_id) {
            lease.active.store(false, Ordering::SeqCst);
        }
        Ok(ChatDeletion {
            state: Arc::clone(&self.state),
            chat_id: chat_id.to_owned(),
            released: AtomicBool::new(false),
        })
    }

    /// `revokeChat(chatId)`.
    pub fn revoke_chat(&self, chat_id: &str) {
        let mut state = lock(&self.state);
        for lease in state.uploads.iter().filter(|lease| lease.chat_id == chat_id) {
            lease.active.store(false, Ordering::SeqCst);
        }
        let ids: Vec<String> =
            state.records.iter().filter(|record| record.chat_id == chat_id).map(|record| record.id.clone()).collect();
        for id in ids {
            state.remove_id(&id);
        }
    }

    /// `revokeDevice(deviceId)`.
    pub fn revoke_device(&self, device_id: &str) {
        let mut state = lock(&self.state);
        for lease in state.uploads.iter().filter(|lease| lease.device_id == device_id) {
            lease.active.store(false, Ordering::SeqCst);
        }
        let ids: Vec<String> = state
            .records
            .iter()
            .filter(|record| record.device_id == device_id)
            .map(|record| record.id.clone())
            .collect();
        for id in ids {
            state.remove_id(&id);
        }
    }

    /// `upload(deviceId, chatId, input)`.
    pub fn upload(&self, device_id: &str, chat_id: &str, input: &Value) -> HostResult<Value> {
        let mut state = lock(&self.state);
        if state.deleting.contains(chat_id) {
            return Err(deleting());
        }
        let now = self.now();
        state.prune(now);
        let id = self.next_id(&state)?;
        let attachment = parse_upload(input, &id)?;
        self.retain(&mut state, device_id, chat_id, attachment, now)
    }

    /// `stage(deviceId, chatId, attachments)`: holds a chat's stored attachments for one device
    /// as if it had uploaded them; ones it could not upload, or that no longer fit, are omitted.
    pub fn stage(&self, device_id: &str, chat_id: &str, attachments: &[Value]) -> HostResult<Staged> {
        let mut state = lock(&self.state);
        if state.deleting.contains(chat_id) {
            return Err(deleting());
        }
        let now = self.now();
        state.prune(now);
        let mut staged = Vec::new();
        let mut omitted = 0;
        for attachment in attachments.iter().take(MAX_ATTACHMENTS_PER_TURN) {
            let record = attachment.as_object();
            let field = |key: &str| record.and_then(|r| r.get(key)).cloned().unwrap_or(Value::Null);
            let mut upload = Object::new();
            upload.insert("name", field("name"));
            upload.insert("mimeType", field("mimeType"));
            if record.and_then(|r| r.get("kind")).and_then(Value::as_str) == Some("image") {
                upload.insert("kind", "image".into());
                upload.insert("data", field("data"));
            } else {
                upload.insert("kind", "text".into());
                upload.insert("text", field("text"));
            }
            let result = self
                .next_id(&state)
                .and_then(|id| parse_upload(&Value::Object(upload), &id))
                .and_then(|parsed| self.retain(&mut state, device_id, chat_id, parsed, now));
            match result {
                Ok(projected) => staged.push(projected),
                Err(HostError::Service(_)) => omitted += 1,
                Err(error) => return Err(error),
            }
        }
        omitted += attachments.len().saturating_sub(MAX_ATTACHMENTS_PER_TURN);
        Ok(Staged { staged, omitted })
    }

    fn retain(
        &self,
        state: &mut State,
        device_id: &str,
        chat_id: &str,
        attachment: Object,
        now: i64,
    ) -> HostResult<Value> {
        let id = str_field(&attachment, "id").to_owned();
        let bytes = representation_bytes(&attachment);
        let max_entries = self.options.max_entries.unwrap_or(MAX_PENDING_ATTACHMENTS);
        let max_bytes = self.options.max_representation_bytes.unwrap_or(MAX_PENDING_REPRESENTATION_BYTES);
        let device_count = state.records.iter().filter(|record| record.device_id == device_id).count();
        let chat_count =
            state.records.iter().filter(|record| record.device_id == device_id && record.chat_id == chat_id).count();
        if state.records.len() >= max_entries
            || device_count >= MAX_PENDING_ATTACHMENTS_PER_DEVICE
            || chat_count >= MAX_PENDING_ATTACHMENTS_PER_CHAT
            || bytes > max_bytes.saturating_sub(state.retained_bytes)
        {
            return Err(capacity("Aiden's temporary attachment capacity is full. Try again shortly."));
        }
        let record = Record {
            id,
            device_id: device_id.to_owned(),
            chat_id: chat_id.to_owned(),
            attachment,
            expires_at: now + ATTACHMENT_TTL_MS,
            representation_bytes: bytes,
            reserved: false,
        };
        let projected = projection(&record);
        state.records.push(record);
        state.retained_bytes += bytes;
        Ok(projected)
    }

    /// `select`: the records `input` names, for this device and chat.
    fn select(state: &mut State, device_id: &str, chat_id: &str, input: &Value, now: i64) -> HostResult<Vec<String>> {
        let invalid = || service(ErrorCode::InvalidRequest, "The attachment references are invalid.", 400);
        let list = input.as_array().filter(|list| (1..=MAX_ATTACHMENTS_PER_TURN).contains(&list.len()));
        let list = list.ok_or_else(invalid)?;
        let mut ids: Vec<String> = Vec::new();
        for candidate in list {
            let id = candidate.as_str().filter(|id| is_attachment_id(id)).ok_or_else(invalid)?;
            if ids.iter().any(|seen| seen == id) {
                return Err(invalid());
            }
            ids.push(id.to_owned());
        }
        for id in &ids {
            let Some(index) = state.records.iter().position(|record| &record.id == id) else {
                return Err(service(ErrorCode::HandleInvalid, "That attachment is no longer available.", 409));
            };
            let record = &state.records[index];
            if record.expires_at <= now {
                state.remove_at(index);
                return Err(service(ErrorCode::HandleExpired, "That attachment expired. Attach it again.", 409));
            }
            if record.device_id != device_id {
                return Err(service(ErrorCode::HandleWrongDevice, "That attachment belongs to another device.", 403));
            }
            if record.chat_id != chat_id {
                return Err(service(ErrorCode::HandleInvalid, "That attachment belongs to another chat.", 409));
            }
            if record.reserved {
                return Err(service(ErrorCode::HandleInvalid, "That attachment is already being sent.", 409));
            }
        }
        Ok(ids)
    }

    fn attachments_of(state: &State, ids: &[String]) -> HostResult<Vec<Object>> {
        let attachments: Vec<Object> = ids
            .iter()
            .filter_map(|id| state.records.iter().find(|record| &record.id == id))
            .map(|record| record.attachment.clone())
            .collect();
        if inline_bytes(&attachments) > aiden_shared::attachment_contract::MAX_ATTACHMENT_INLINE_BYTES {
            return Err(service(ErrorCode::PayloadTooLarge, "The attachments exceed the turn limit.", 413));
        }
        Ok(attachments)
    }

    /// `consume(deviceId, chatId, input)`: spends the references. `None` input is no attachments.
    pub fn consume(&self, device_id: &str, chat_id: &str, input: Option<&Value>) -> HostResult<Option<Vec<Object>>> {
        let Some(input) = input else { return Ok(None) };
        let mut state = lock(&self.state);
        let now = self.now();
        let ids = Self::select(&mut state, device_id, chat_id, input, now)?;
        let attachments = Self::attachments_of(&state, &ids)?;
        for id in &ids {
            state.remove_id(id);
        }
        state.prune(now);
        Ok(Some(attachments))
    }

    /// `reserve(deviceId, chatId, input)`: holds the references for one send.
    pub fn reserve(&self, device_id: &str, chat_id: &str, input: &Value) -> HostResult<Reservation> {
        let mut state = lock(&self.state);
        let now = self.now();
        let ids = Self::select(&mut state, device_id, chat_id, input, now)?;
        let attachments = Self::attachments_of(&state, &ids)?;
        for record in state.records.iter_mut().filter(|record| ids.contains(&record.id)) {
            record.reserved = true;
        }
        Ok(Reservation {
            store: Arc::clone(&self.state),
            ids,
            now: self.clock(),
            settled: AtomicBool::new(false),
            attachments,
        })
    }

    /// `requiresImageInput(deviceId, chatId, input)`: validates without consuming.
    pub fn requires_image_input(&self, device_id: &str, chat_id: &str, input: Option<&Value>) -> HostResult<bool> {
        let Some(input) = input else { return Ok(false) };
        let mut state = lock(&self.state);
        let now = self.now();
        let ids = Self::select(&mut state, device_id, chat_id, input, now)?;
        Ok(state
            .records
            .iter()
            .any(|record| ids.contains(&record.id) && str_field(&record.attachment, "kind") == "image"))
    }

    /// `remove(deviceId, chatId, id)`.
    pub fn remove(&self, device_id: &str, chat_id: &str, id: &str) -> HostResult<()> {
        if !is_attachment_id(id) {
            return Err(service(ErrorCode::InvalidRequest, "The attachment reference is invalid.", 400));
        }
        let mut state = lock(&self.state);
        let Some(record) = state.records.iter().find(|record| record.id == id) else { return Ok(()) };
        if record.device_id != device_id {
            return Err(service(ErrorCode::HandleWrongDevice, "That attachment belongs to another device.", 403));
        }
        if record.chat_id != chat_id {
            return Err(service(ErrorCode::HandleInvalid, "That attachment belongs to another chat.", 409));
        }
        // A send holds it; that send spends it or gives it back.
        if record.reserved {
            return Ok(());
        }
        state.remove_id(id);
        Ok(())
    }
}

fn allocation() -> HostError {
    service(ErrorCode::InternalError, "Aiden could not allocate an attachment reference.", 500)
}

/// Ends a chat deletion's upload fence (`beginChatDeletion`'s returned function). Idempotent.
pub struct ChatDeletion {
    state: Arc<Mutex<State>>,
    chat_id: String,
    released: AtomicBool,
}

impl ChatDeletion {
    /// Ends the fence.
    pub fn finish(&self) {
        if self.released.swap(true, Ordering::SeqCst) {
            return;
        }
        lock(&self.state).deleting.remove(&self.chat_id);
    }
}

impl Drop for ChatDeletion {
    fn drop(&mut self) {
        self.finish();
    }
}
