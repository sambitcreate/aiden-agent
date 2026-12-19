//! Tweaks versions layout and per-run thumbnail pictures (`renderer/design/tweak-versions.ts`).
//!
//! - [`show_design_tweak_versions`]: lays out V1 and each saved version as ordinary `file` frames
//!   inside a new `group` beside the original, stepping past any blocking frames on the page.
//! - [`TweakVersionPictureStore`]: bounded LRU store (`PICTURE_LIMIT = 120`) and safe delayed
//!   capture scheduler that checks the live canvas frame before and after capture.
//! - [`shrink_design_picture`]: downscales oversized PNG/JPEG/WebP data-URL pictures so their
//!   longest side is at most [`DESIGN_TWEAK_PICTURE_SIDE`] (160 px), returning the original when
//!   already small enough or undecodable.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use aiden_core::utf16_prefix;
use aiden_design_core::schema::{DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignFrame, DesignFrameKind};
use aiden_design_core::tweaks::{DesignTweakValues, shows_design_tweak_version};
use aiden_studio::{
    NativeStudioThumbnailer, StudioAssetMediaType, StudioAssetThumbnailEdge, StudioAssetThumbnailInput,
    StudioAssetThumbnailer, StudioImageDimensionLimits, validate_studio_image,
};

const GAP: f64 = 48.0;
const PAD: f64 = 40.0;
const MOST_PER_ROW: usize = 4;
const PICTURE_LIMIT: usize = 120;

/// V1 is the page as its file says; it is never stored in `tweak_versions`.
pub const DESIGN_TWEAK_V1: &str = "v1";

/// Maximum side length in px for a shrunk version thumbnail.
pub const DESIGN_TWEAK_PICTURE_SIDE: u32 = 160;

/// Result of [`show_design_tweak_versions`].
#[derive(Debug, Clone, PartialEq)]
pub struct ShownDesignTweakVersions {
    /// Updated canvas document containing the new group and version copies.
    pub doc: DesignCanvas,
    /// Id of the new containing group.
    pub group_id: String,
    /// Ids of the generated version copy frames (V1 first, then each saved version).
    pub ids: Vec<String>,
}

struct VersionEntry<'a> {
    name: &'a str,
    tweaks: Option<&'a DesignTweakValues>,
    dark: Option<bool>,
}

/// Show all: creates a new group beside a `file` frame holding V1 and each saved tweak version
/// laid out in rows, stepping past existing frames on the same page.
#[must_use]
pub fn show_design_tweak_versions(
    doc: &DesignCanvas,
    frame_id: &str,
    mut new_id: impl FnMut() -> String,
) -> Option<ShownDesignTweakVersions> {
    let frame = doc.frames.iter().find(|entry| entry.id == frame_id)?;
    if frame.kind != DesignFrameKind::File {
        return None;
    }
    let saved_versions = frame.tweak_versions.as_deref().filter(|v| !v.is_empty())?;

    let mut versions = Vec::with_capacity(saved_versions.len() + 1);
    versions.push(VersionEntry { name: "V1", tweaks: None, dark: None });
    for v in saved_versions {
        versions.push(VersionEntry { name: &v.name, tweaks: v.tweaks.as_ref(), dark: v.dark });
    }
    let count = versions.len();
    if doc.frames.len() + count + 1 > DesignCanvasLimits::FRAMES {
        return None;
    }
    let on_page = doc.frames.iter().filter(|entry| entry.page_id == frame.page_id).count();
    if on_page + count + 1 > DesignCanvasLimits::FRAMES_PER_PAGE {
        return None;
    }

    let fits_f = ((DesignCanvasLimits::MAX_SIZE - 2.0 * PAD + GAP) / (frame.w + GAP)).floor();
    if !fits_f.is_finite() || fits_f < 1.0 {
        return None;
    }
    let fits = fits_f as usize;
    let columns = count.min(MOST_PER_ROW).min(fits);
    if columns < 1 {
        return None;
    }
    let rows = count.div_ceil(columns);
    let w = (columns as f64) * frame.w + ((columns - 1) as f64) * GAP + 2.0 * PAD;
    let h = (rows as f64) * frame.h + ((rows - 1) as f64) * GAP + 2.0 * PAD;
    if h > DesignCanvasLimits::MAX_SIZE {
        return None;
    }

    let top = frame.y - PAD;
    let mut left = frame.x + frame.w + 2.0 * GAP;
    let others: Vec<&DesignFrame> =
        doc.frames.iter().filter(|entry| entry.page_id == frame.page_id && entry.id != frame.id).collect();
    while let Some(blocker) = others.iter().find(|entry| {
        entry.x < left + w + GAP
            && left - GAP < entry.x + entry.w
            && entry.y < top + h + GAP
            && top - GAP < entry.y + entry.h
    }) {
        let next_left = left.max(blocker.x + blocker.w) + 2.0 * GAP;
        if next_left <= left {
            break;
        }
        left = next_left;
    }

    if left + w > DesignCanvasLimits::MAX_COORD || top < -DesignCanvasLimits::MAX_COORD {
        return None;
    }
    if top + h > DesignCanvasLimits::MAX_COORD {
        return None;
    }

    let group_id = new_id();
    let group_title_raw = format!("{} versions", frame.title);
    let group_title = utf16_prefix(&group_title_raw, DesignCanvasLimits::TITLE_CHARS).to_owned();
    let mut group = DesignFrame::new(group_id.clone(), DesignFrameKind::Group, group_title, frame.page_id.clone());
    group.x = left;
    group.y = top;
    group.w = w;
    group.h = h;
    group.created_by = DesignAuthor::Person;

    let mut ids = Vec::with_capacity(count);
    let mut copies = Vec::with_capacity(count);
    for (index, version) in versions.iter().enumerate() {
        let id = new_id();
        ids.push(id.clone());
        let mut copy = frame.clone();
        copy.id = id;
        copy.group_id = Some(group_id.clone());
        copy.locked = None;
        copy.hidden = None;
        copy.tweak_versions = None;
        copy.tweaks = version.tweaks.cloned();
        copy.dark = version.dark.filter(|&d| d);
        let title_raw = format!("{} · {}", frame.title, version.name);
        copy.title = utf16_prefix(&title_raw, DesignCanvasLimits::TITLE_CHARS).to_owned();
        copy.x = left + PAD + ((index % columns) as f64) * (frame.w + GAP);
        copy.y = top + PAD + ((index / columns) as f64) * (frame.h + GAP);
        copy.created_by = DesignAuthor::Person;
        copies.push(copy);
    }

    let mut next_doc = doc.clone();
    next_doc.frames.push(group);
    next_doc.frames.extend(copies);
    Some(ShownDesignTweakVersions { doc: next_doc, group_id, ids })
}

// ---- Pictures --------------------------------------------------------------

#[derive(Debug, Clone)]
struct PictureEntry {
    picture: String,
    stamp: u64,
    order_seq: u64,
}

/// Opaque listener id for [`TweakVersionPictureStore::subscribe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TweakPictureListenerId(u64);

/// Opaque ticket identifying an in-flight picture capture started by [`TweakVersionPictureStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TweakPictureCaptureTicket(u64);

/// Request emitted when a scheduled version picture's delay expires and the frame still matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TweakPictureCaptureRequest {
    /// Ticket passed back to [`TweakVersionPictureStore::complete_capture`].
    pub ticket: TweakPictureCaptureTicket,
    /// Frame id to capture.
    pub frame_id: String,
}

/// Snapshot of the canvas frame read fresh by [`TweakVersionPictureStore`].
pub trait TweakPictureCanvasView {
    /// Current frame on the canvas, if still present.
    fn frame_now(&self, frame_id: &str) -> Option<DesignFrame>;
    /// Current file version stamp of `frame`.
    fn file_version(&self, frame: &DesignFrame) -> u64;
}

struct ScheduledPicture {
    frame_id: String,
    version_id: String,
    fire_at_ms: u64,
}

struct InFlightPicture {
    frame_id: String,
    version_id: String,
    stamp: u64,
}

type PictureListener = Rc<dyn Fn()>;

fn picture_key(frame_id: &str, version_id: &str) -> String {
    format!("{frame_id}\n{version_id}")
}

fn version_look(frame: Option<&DesignFrame>, version_id: &str) -> Option<(Option<DesignTweakValues>, bool)> {
    let frame = frame?;
    if frame.kind != DesignFrameKind::File {
        return None;
    }
    if version_id == DESIGN_TWEAK_V1 {
        return Some((None, false));
    }
    let version = frame.tweak_versions.as_deref()?.iter().find(|v| v.id == version_id)?;
    Some((version.tweaks.clone(), version.dark == Some(true)))
}

fn stamp_now(canvas: &dyn TweakPictureCanvasView, frame_id: &str, version_id: &str) -> Option<u64> {
    let frame = canvas.frame_now(frame_id)?;
    let (look_tweaks, look_dark) = version_look(Some(&frame), version_id)?;
    if shows_design_tweak_version(frame.tweaks.as_ref(), frame.dark == Some(true), look_tweaks.as_ref(), look_dark) {
        Some(canvas.file_version(&frame))
    } else {
        None
    }
}

/// Per-app-run thumbnail store and delayed capture scheduler for tweak versions.
#[derive(Default)]
pub struct TweakVersionPictureStore {
    now_ms: u64,
    order_seq: u64,
    next_id: u64,
    pictures: HashMap<String, PictureEntry>,
    listeners: BTreeMap<u64, PictureListener>,
    scheduled: Vec<ScheduledPicture>,
    in_flight: HashMap<u64, InFlightPicture>,
}

impl TweakVersionPictureStore {
    /// Creates an empty picture store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn alloc_id(&mut self) -> u64 {
        self.next_id = self.next_id.saturating_add(1);
        self.next_id
    }

    fn notify(&self) {
        let snapshot: Vec<PictureListener> = self.listeners.values().cloned().collect();
        for listener in snapshot {
            listener();
        }
    }

    /// Keeps a version's thumbnail taken from file version `stamp`, evicting oldest past `PICTURE_LIMIT`.
    pub fn keep_picture(&mut self, frame_id: &str, version_id: &str, data_url: impl Into<String>, stamp: u64) {
        self.order_seq = self.order_seq.saturating_add(1);
        let key = picture_key(frame_id, version_id);
        self.pictures.insert(key, PictureEntry { picture: data_url.into(), stamp, order_seq: self.order_seq });
        while self.pictures.len() > PICTURE_LIMIT {
            let oldest = self.pictures.iter().min_by_key(|(_, e)| e.order_seq).map(|(k, _)| k.clone());
            let Some(oldest) = oldest else {
                break;
            };
            self.pictures.remove(&oldest);
        }
        self.notify();
    }

    /// Removes a version's cached thumbnail.
    pub fn forget_picture(&mut self, frame_id: &str, version_id: &str) {
        if self.pictures.remove(&picture_key(frame_id, version_id)).is_some() {
            self.notify();
        }
    }

    /// Reads a version's thumbnail, optionally requiring it to match file version `stamp`.
    #[must_use]
    pub fn picture(&self, frame_id: &str, version_id: &str, stamp: Option<u64>) -> Option<&str> {
        let entry = self.pictures.get(&picture_key(frame_id, version_id))?;
        if stamp.is_none_or(|wanted| entry.stamp == wanted) { Some(entry.picture.as_str()) } else { None }
    }

    /// Subscribes to picture store updates.
    pub fn subscribe(&mut self, listener: impl Fn() + 'static) -> TweakPictureListenerId {
        let id = self.alloc_id();
        self.listeners.insert(id, Rc::new(listener));
        TweakPictureListenerId(id)
    }

    /// Unsubscribes a listener.
    pub fn unsubscribe(&mut self, id: TweakPictureListenerId) {
        self.listeners.remove(&id.0);
    }

    /// Schedules a delayed capture for `(frame_id, version_id)` (`takeDesignTweakVersionPicture`).
    pub fn schedule_picture(&mut self, frame_id: impl Into<String>, version_id: impl Into<String>, delay_ms: u64) {
        self.scheduled.push(ScheduledPicture {
            frame_id: frame_id.into(),
            version_id: version_id.into(),
            fire_at_ms: self.now_ms.saturating_add(delay_ms),
        });
    }

    /// Advances the clock by `delta_ms` and starts captures for every due entry whose frame still
    /// shows that version and does not already have a picture at the current file stamp.
    pub fn tick(&mut self, delta_ms: u64, canvas: &dyn TweakPictureCanvasView) -> Vec<TweakPictureCaptureRequest> {
        self.now_ms = self.now_ms.saturating_add(delta_ms);
        let mut due = Vec::new();
        let mut remaining = Vec::new();
        for item in self.scheduled.drain(..) {
            if item.fire_at_ms <= self.now_ms {
                due.push(item);
            } else {
                remaining.push(item);
            }
        }
        self.scheduled = remaining;

        let mut requests = Vec::new();
        for item in due {
            let Some(stamp) = stamp_now(canvas, &item.frame_id, &item.version_id) else {
                continue;
            };
            if self.pictures.get(&picture_key(&item.frame_id, &item.version_id)).is_some_and(|e| e.stamp == stamp) {
                continue;
            }
            let ticket_id = self.alloc_id();
            self.in_flight.insert(
                ticket_id,
                InFlightPicture { frame_id: item.frame_id.clone(), version_id: item.version_id, stamp },
            );
            requests.push(TweakPictureCaptureRequest {
                ticket: TweakPictureCaptureTicket(ticket_id),
                frame_id: item.frame_id,
            });
        }
        requests
    }

    /// Finishes an in-flight capture, downscaling oversized pictures to [`DESIGN_TWEAK_PICTURE_SIDE`]
    /// and storing the picture only if the live frame still shows the same version at the same file stamp.
    pub fn complete_capture(
        &mut self,
        ticket: TweakPictureCaptureTicket,
        picture: Option<String>,
        canvas: &dyn TweakPictureCanvasView,
    ) -> bool {
        let Some(flight) = self.in_flight.remove(&ticket.0) else {
            return false;
        };
        let Some(data_url) = picture.filter(|p| !p.is_empty()) else {
            return false;
        };
        if stamp_now(canvas, &flight.frame_id, &flight.version_id) != Some(flight.stamp) {
            return false;
        }
        let shrunk = shrink_design_picture(&data_url, DESIGN_TWEAK_PICTURE_SIDE);
        self.keep_picture(&flight.frame_id, &flight.version_id, shrunk, flight.stamp);
        true
    }
}

// ---- Picture downscaling (`shrinkDesignPicture`) ---------------------------

/// Scales a PNG/JPEG/WebP data URL down so its longest side is at most `side` px, preserving
/// aspect ratio (`shrinkDesignPicture` in `renderer/design/tweak-versions.ts`).
///
/// Returns `data_url` unchanged when it is already within `side`, `side == 0`, or the payload
/// cannot be decoded as a supported raster image.
#[must_use]
pub fn shrink_design_picture(data_url: &str, side: u32) -> String {
    if side == 0 {
        return data_url.to_owned();
    }
    let Some((mime, b64)) = parse_image_data_url(data_url) else {
        return data_url.to_owned();
    };
    let Some(bytes) = base64_decode(b64) else {
        return data_url.to_owned();
    };
    let Ok(validated) = validate_studio_image(&bytes, Some(mime), StudioImageDimensionLimits::default()) else {
        return data_url.to_owned();
    };
    let longest = validated.width.max(validated.height);
    if longest <= side {
        return data_url.to_owned();
    }
    let ratio = f64::from(side) / f64::from(longest);
    let target_w = ((f64::from(validated.width) * ratio).round() as u32).max(1);
    let target_h = ((f64::from(validated.height) * ratio).round() as u32).max(1);

    let decoded = match validated.media_type {
        StudioAssetMediaType::Png => {
            decode_png_rgba(&bytes).or_else(|| decode_via_thumbnailer(&bytes, validated.media_type, side))
        }
        StudioAssetMediaType::Jpeg | StudioAssetMediaType::Webp => {
            decode_via_thumbnailer(&bytes, validated.media_type, side)
        }
    };
    let Some((src_w, src_h, src_rgba)) = decoded else {
        return data_url.to_owned();
    };
    let resized = resize_rgba_bilinear(src_w, src_h, &src_rgba, target_w, target_h);
    let Some(encoded_png) = encode_png_rgba(target_w, target_h, &resized) else {
        return data_url.to_owned();
    };
    format!("data:image/png;base64,{}", base64_encode(&encoded_png))
}

/// Convenience wrapper for [`shrink_design_picture`] using [`DESIGN_TWEAK_PICTURE_SIDE`] (160 px).
#[must_use]
pub fn shrink_design_picture_default(data_url: &str) -> String {
    shrink_design_picture(data_url, DESIGN_TWEAK_PICTURE_SIDE)
}

fn parse_image_data_url(data_url: &str) -> Option<(&str, &str)> {
    let rest = data_url.strip_prefix("data:")?;
    let (mime, payload) = rest.split_once(";base64,")?;
    match mime {
        "image/png" | "image/jpeg" | "image/webp" => Some((mime, payload)),
        _ => None,
    }
}

fn decode_via_thumbnailer(bytes: &[u8], media_type: StudioAssetMediaType, side: u32) -> Option<(u32, u32, Vec<u8>)> {
    let edge = if side > 256 { StudioAssetThumbnailEdge::Edge512 } else { StudioAssetThumbnailEdge::Edge256 };
    let rendered =
        NativeStudioThumbnailer.render(StudioAssetThumbnailInput { bytes: bytes.to_vec(), media_type, edge }).ok()?;
    decode_png_rgba(&rendered.bytes)
}

fn base64_value(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.is_empty() || !clean.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for chunk in clean.as_chunks::<4>().0 {
        let a = base64_value(chunk[0])?;
        let b = base64_value(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = base64_value(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = base64_value(chunk[3])?;
                out.push((c << 6) | d);
            }
        } else if chunk[3] != b'=' {
            return None;
        }
    }
    Some(out)
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let triple = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((triple >> 6) & 0x3F) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(triple & 0x3F) as usize] as char } else { '=' });
    }
    out
}

fn resize_rgba_bilinear(src_w: u32, src_h: u32, src: &[u8], dst_w: u32, dst_h: u32) -> Vec<u8> {
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut dst = vec![0u8; dw * dh * 4];
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 || src.len() < sw * sh * 4 {
        return dst;
    }
    let scale_x = sw as f64 / dw as f64;
    let scale_y = sh as f64 / dh as f64;
    for y in 0..dh {
        let sy = ((y as f64 + 0.5) * scale_y - 0.5).clamp(0.0, (sh - 1) as f64);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let wy = sy - y0 as f64;
        for x in 0..dw {
            let sx = ((x as f64 + 0.5) * scale_x - 0.5).clamp(0.0, (sw - 1) as f64);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let wx = sx - x0 as f64;

            let i00 = (y0 * sw + x0) * 4;
            let i10 = (y0 * sw + x1) * 4;
            let i01 = (y1 * sw + x0) * 4;
            let i11 = (y1 * sw + x1) * 4;
            let dst_idx = (y * dw + x) * 4;
            for c in 0..4 {
                let top = f64::from(src[i00 + c]) * (1.0 - wx) + f64::from(src[i10 + c]) * wx;
                let bot = f64::from(src[i01 + c]) * (1.0 - wx) + f64::from(src[i11 + c]) * wx;
                let val = (top * (1.0 - wy) + bot * wy).round().clamp(0.0, 255.0) as u8;
                dst[dst_idx + c] = val;
            }
        }
    }
    dst
}

// ---- Minimal pure-Rust PNG codec (RFC 1950/1951 inflate + stored-block PNG encode) ----

const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n'];

fn decode_png_rgba(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if bytes.len() < 8 || bytes[..8] != PNG_SIG {
        return None;
    }
    let mut pos = 8usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut color_type = 0u8;
    let mut palette: Vec<[u8; 3]> = Vec::new();
    let mut trns: Vec<u8> = Vec::new();
    let mut idat = Vec::new();
    let mut saw_ihdr = false;

    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let data_start = pos + 8;
        let data_end = data_start.checked_add(len)?;
        let next_pos = data_end.checked_add(4)?;
        if next_pos > bytes.len() {
            return None;
        }
        let data = &bytes[data_start..data_end];
        match kind {
            b"IHDR" => {
                if data.len() != 13 {
                    return None;
                }
                width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                let bit_depth = data[8];
                color_type = data[9];
                let compression = data[10];
                let filter = data[11];
                let interlace = data[12];
                if width == 0 || height == 0 || bit_depth != 8 || compression != 0 || filter != 0 || interlace != 0 {
                    return None;
                }
                saw_ihdr = true;
            }
            b"PLTE" => {
                if !data.len().is_multiple_of(3) {
                    return None;
                }
                palette.extend(data.as_chunks::<3>().0.iter().copied());
            }
            b"tRNS" => {
                trns.extend_from_slice(data);
            }
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => break,
            _ => {}
        }
        pos = next_pos;
    }

    if !saw_ihdr || idat.is_empty() {
        return None;
    }
    let bpp: usize = match color_type {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => return None,
    };
    let w = width as usize;
    let h = height as usize;
    let stride = w.checked_mul(bpp)?;
    let expected = h.checked_mul(stride.checked_add(1)?)?;
    let raw = zlib_inflate(&idat, expected)?;
    if raw.len() < expected {
        return None;
    }

    let mut unfilt = vec![0u8; h.checked_mul(stride)?];
    for row_idx in 0..h {
        let src_row = &raw[row_idx * (stride + 1)..(row_idx + 1) * (stride + 1)];
        let filter = src_row[0];
        let src_pixels = &src_row[1..];
        let dst_start = row_idx * stride;
        for i in 0..stride {
            let x = src_pixels[i];
            let a = if i >= bpp { unfilt[dst_start + i - bpp] } else { 0 };
            let b = if row_idx > 0 { unfilt[dst_start - stride + i] } else { 0 };
            let c = if row_idx > 0 && i >= bpp { unfilt[dst_start - stride + i - bpp] } else { 0 };
            let recon = match filter {
                0 => x,
                1 => x.wrapping_add(a),
                2 => x.wrapping_add(b),
                3 => x.wrapping_add(((u16::from(a) + u16::from(b)) / 2) as u8),
                4 => x.wrapping_add(paeth_predictor(a, b, c)),
                _ => return None,
            };
            unfilt[dst_start + i] = recon;
        }
    }

    let mut rgba = Vec::with_capacity(w.checked_mul(h)?.checked_mul(4)?);
    match color_type {
        0 => {
            for &g in &unfilt {
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
        }
        2 => {
            for px in unfilt.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
        3 => {
            for &idx in &unfilt {
                let rgb = palette.get(idx as usize).copied()?;
                let a = trns.get(idx as usize).copied().unwrap_or(255);
                rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], a]);
            }
        }
        4 => {
            for px in unfilt.as_chunks::<2>().0 {
                rgba.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
        }
        6 => rgba = unfilt,
        _ => return None,
    }
    Some((width, height, rgba))
}

fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
    let ia = i32::from(a);
    let ib = i32::from(b);
    let ic = i32::from(c);
    let p = ia + ib - ic;
    let pa = (p - ia).abs();
    let pb = (p - ib).abs();
    let pc = (p - ic).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_buf: u32,
    bit_count: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, byte_pos: 0, bit_buf: 0, bit_count: 0 }
    }

    fn read_bits(&mut self, n: u8) -> Option<u32> {
        while self.bit_count < n {
            let byte = *self.data.get(self.byte_pos)?;
            self.byte_pos += 1;
            self.bit_buf |= u32::from(byte) << self.bit_count;
            self.bit_count += 8;
        }
        let mask = if n == 32 { u32::MAX } else { (1u32 << n) - 1 };
        let val = self.bit_buf & mask;
        self.bit_buf >>= n;
        self.bit_count -= n;
        Some(val)
    }

    fn align_byte(&mut self) {
        let drop_bits = self.bit_count % 8;
        self.bit_buf >>= drop_bits;
        self.bit_count -= drop_bits;
    }

    fn read_u16_le(&mut self) -> Option<u16> {
        let lo = self.read_bits(8)? as u16;
        let hi = self.read_bits(8)? as u16;
        Some(lo | (hi << 8))
    }
}

struct HuffTable {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl HuffTable {
    fn from_lengths(lengths: &[u8]) -> Option<Self> {
        let mut counts = [0u16; 16];
        for &len in lengths {
            if len > 15 {
                return None;
            }
            if len > 0 {
                counts[len as usize] = counts[len as usize].checked_add(1)?;
            }
        }
        let mut offsets = [0u16; 16];
        let mut total = 0u16;
        for bits in 1..=15 {
            offsets[bits] = total;
            total = total.checked_add(counts[bits])?;
        }
        let mut symbols = vec![0u16; total as usize];
        for (sym, &len) in lengths.iter().enumerate() {
            if len > 0 {
                let slot = offsets[len as usize] as usize;
                symbols[slot] = sym as u16;
                offsets[len as usize] += 1;
            }
        }
        Some(Self { counts, symbols })
    }

    fn decode(&self, reader: &mut BitReader<'_>) -> Option<u16> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        for bits in 1..=15 {
            code |= reader.read_bits(1)? as i32;
            let count = i32::from(self.counts[bits]);
            if code - count < first {
                let sym_idx = (index + (code - first)) as usize;
                return self.symbols.get(sym_idx).copied();
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        None
    }
}

fn fixed_huffman_tables() -> Option<(HuffTable, HuffTable)> {
    let mut litlen = [0u8; 288];
    for len in &mut litlen[0..=143] {
        *len = 8;
    }
    for len in &mut litlen[144..=255] {
        *len = 9;
    }
    for len in &mut litlen[256..=279] {
        *len = 7;
    }
    for len in &mut litlen[280..=287] {
        *len = 8;
    }
    let dist = [5u8; 32];
    Some((HuffTable::from_lengths(&litlen)?, HuffTable::from_lengths(&dist)?))
}

fn read_dynamic_tables(reader: &mut BitReader<'_>) -> Option<(HuffTable, HuffTable)> {
    const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
    let hlit = reader.read_bits(5)? as usize + 257;
    let hdist = reader.read_bits(5)? as usize + 1;
    let hclen = reader.read_bits(4)? as usize + 4;
    if hlit > 286 || hdist > 30 {
        return None;
    }
    let mut cl_lengths = [0u8; 19];
    for i in 0..hclen {
        cl_lengths[ORDER[i]] = reader.read_bits(3)? as u8;
    }
    let cl_table = HuffTable::from_lengths(&cl_lengths)?;
    let total = hlit + hdist;
    let mut lengths = Vec::with_capacity(total);
    while lengths.len() < total {
        let sym = cl_table.decode(reader)?;
        match sym {
            0..=15 => lengths.push(sym as u8),
            16 => {
                let prev = *lengths.last()?;
                let repeat = reader.read_bits(2)? as usize + 3;
                for _ in 0..repeat {
                    lengths.push(prev);
                }
            }
            17 => {
                let repeat = reader.read_bits(3)? as usize + 3;
                lengths.resize(lengths.len() + repeat, 0);
            }
            18 => {
                let repeat = reader.read_bits(7)? as usize + 11;
                lengths.resize(lengths.len() + repeat, 0);
            }
            _ => return None,
        }
    }
    if lengths.len() != total {
        return None;
    }
    Some((HuffTable::from_lengths(&lengths[..hlit])?, HuffTable::from_lengths(&lengths[hlit..])?))
}

fn zlib_inflate(zlib: &[u8], expected_len: usize) -> Option<Vec<u8>> {
    const LEN_BASE: [usize; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227,
        258,
    ];
    const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
    const DIST_BASE: [usize; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097,
        6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u8; 30] =
        [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

    if zlib.len() < 6 {
        return None;
    }
    let cmf = zlib[0];
    let flg = zlib[1];
    if (cmf & 0x0F) != 8 || !((u16::from(cmf) << 8) | u16::from(flg)).is_multiple_of(31) || (flg & 0x20) != 0 {
        return None;
    }

    let max_out = expected_len.saturating_add(1024);
    let mut reader = BitReader::new(&zlib[2..]);
    let mut out = Vec::with_capacity(expected_len.min(64 * 1024 * 1024));
    loop {
        let bfinal = reader.read_bits(1)?;
        let btype = reader.read_bits(2)?;
        match btype {
            0 => {
                reader.align_byte();
                let len = reader.read_u16_le()? as usize;
                let nlen = reader.read_u16_le()?;
                if len as u16 != !nlen || out.len().saturating_add(len) > max_out {
                    return None;
                }
                for _ in 0..len {
                    out.push(reader.read_bits(8)? as u8);
                }
            }
            1 | 2 => {
                let (litlen_table, dist_table) =
                    if btype == 1 { fixed_huffman_tables()? } else { read_dynamic_tables(&mut reader)? };
                loop {
                    let sym = litlen_table.decode(&mut reader)?;
                    if sym < 256 {
                        if out.len() >= max_out {
                            return None;
                        }
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else {
                        let len_idx = (sym as usize).checked_sub(257)?;
                        let length = LEN_BASE.get(len_idx)? + reader.read_bits(*LEN_EXTRA.get(len_idx)?)? as usize;
                        let dist_sym = dist_table.decode(&mut reader)? as usize;
                        let distance =
                            DIST_BASE.get(dist_sym)? + reader.read_bits(*DIST_EXTRA.get(dist_sym)?)? as usize;
                        if distance == 0 || distance > out.len() || out.len().saturating_add(length) > max_out {
                            return None;
                        }
                        for _ in 0..length {
                            let byte = out[out.len() - distance];
                            out.push(byte);
                        }
                    }
                }
            }
            _ => return None,
        }
        if bfinal != 0 {
            break;
        }
    }
    Some(out)
}

fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let w = width as usize;
    let h = height as usize;
    let stride = w.checked_mul(4)?;
    if rgba.len() != h.checked_mul(stride)? {
        return None;
    }

    let mut raw = Vec::with_capacity(h.checked_mul(stride + 1)?);
    for row_idx in 0..h {
        raw.push(0u8); // Filter type 0 (None).
        raw.extend_from_slice(&rgba[row_idx * stride..(row_idx + 1) * stride]);
    }

    // Wrap raw scanlines in uncompressed zlib stored blocks + Adler-32.
    let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65535 + 1) * 5 + 6);
    zlib.push(0x78);
    zlib.push(0x01);
    let mut offset = 0usize;
    while offset < raw.len() {
        let chunk_len = (raw.len() - offset).min(65535);
        let is_last = offset + chunk_len >= raw.len();
        zlib.push(u8::from(is_last));
        let len_u16 = chunk_len as u16;
        zlib.extend_from_slice(&len_u16.to_le_bytes());
        zlib.extend_from_slice(&(!len_u16).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + chunk_len]);
        offset += chunk_len;
    }
    if raw.is_empty() {
        zlib.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = Vec::with_capacity(zlib.len() + 64);
    out.extend_from_slice(&PNG_SIG);
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // RGBA
    write_png_chunk(&mut out, *b"IHDR", &ihdr);
    write_png_chunk(&mut out, *b"IDAT", &zlib);
    write_png_chunk(&mut out, *b"IEND", &[]);
    Some(out)
}

fn write_png_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let mut crc = crc32_update(0xFFFF_FFFF, &kind);
    crc = crc32_update(crc, data);
    out.extend_from_slice(&(!crc).to_be_bytes());
}

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &byte in data {
        s1 = (s1 + u32::from(byte)) % MOD;
        s2 = (s2 + s1) % MOD;
    }
    (s2 << 16) | s1
}
