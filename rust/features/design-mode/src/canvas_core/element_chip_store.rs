//! In-memory store for composer design element chips (`renderer/design/element-chip-store.ts`,
//! `renderer/design/comment-tray-store.ts` attachment fitting).
//!
//! Manages all 11 `aiden_design_core::element_chips::DesignChip` kinds per chat, with
//! deduplication, in-place replacement rules, 8-chip cap, stale-ticket generation checks,
//! workspace-move invalidation, and `take` / `done` / `undo` semantics for in-flight sends.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_design_core::consistency::OffScaleGroup;
use aiden_design_core::element_chips::{
    DesignChip, DesignConsistencyChip, DesignElementChipLimits, WithConsistencyGroupResult, design_elements_block,
    same_design_chip, with_consistency_group,
};

/// User-facing notice shown when a chat already holds the maximum of 8 design element chips.
pub const CHIP_STORE_FULL_MESSAGE: &str = "Your message already has 8 elements. Remove one to add another.";

/// Maximum attachments allowed on one message (`MAX_ATTACHMENTS_PER_MESSAGE`).
pub const MAX_ATTACHMENTS_PER_MESSAGE: usize = 20;

/// Maximum total inline bytes across attachments on one message (`MAX_ATTACHMENT_INLINE_BYTES`).
pub const MAX_ATTACHMENT_INLINE_BYTES: u64 = 16 * 1024 * 1024;

/// Maximum decoded bytes for a single inline image (`MAX_INLINE_IMAGE_BYTES`).
pub const MAX_INLINE_IMAGE_BYTES: u64 = 8 * 1024 * 1024;

/// Supported MIME types for design chip crop pictures (`DesignCommentCrop["mimeType"]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignCropMime {
    /// `"image/png"`.
    Png,
    /// `"image/jpeg"`.
    Jpeg,
}

impl DesignCropMime {
    /// Wire MIME string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }

    /// File extension (`"png"` or `"jpg"`).
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
        }
    }
}

/// Decoded PNG/JPEG crop picture kept in memory for a chip (`DesignCommentCrop`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignChipCrop {
    /// Image MIME type.
    pub mime_type: DesignCropMime,
    /// Base64 payload without the `data:...;base64,` prefix.
    pub data: String,
}

impl DesignChipCrop {
    /// Parses a `data:image/png;base64,...` or `data:image/jpeg;base64,...` URL (`cropOf`).
    pub fn from_data_url(url: &str) -> Option<Self> {
        let rest = url.strip_prefix("data:")?;
        let (mime_str, data) = rest.split_once(";base64,")?;
        let mime_type = match mime_str {
            "image/png" => DesignCropMime::Png,
            "image/jpeg" => DesignCropMime::Jpeg,
            _ => return None,
        };
        if data.is_empty() {
            return None;
        }
        let body = data.strip_suffix("==").or_else(|| data.strip_suffix('=')).unwrap_or(data);
        if body.is_empty() || !body.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/') {
            return None;
        }
        Some(Self { mime_type, data: data.to_owned() })
    }

    /// Decoded byte length of the base64 payload (`base64Bytes`).
    pub fn decoded_bytes(&self) -> u64 {
        let pad = if self.data.ends_with("==") {
            2
        } else if self.data.ends_with('=') {
            1
        } else {
            0
        };
        ((self.data.len() * 3) / 4).saturating_sub(pad) as u64
    }
}

/// Attachment kind produced by [`fit_design_block_attachments`] / [`design_element_attachments`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignAttachmentKind {
    /// Plain text attachment (`"text"`).
    Text,
    /// Inline image attachment (`"image"`).
    Image,
}

/// Attachment representation for design block fitting (`Attachment` subset).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignAttachment {
    /// Attachment id.
    pub id: String,
    /// Display filename.
    pub name: String,
    /// Attachment kind.
    pub kind: DesignAttachmentKind,
    /// MIME type.
    pub mime_type: String,
    /// Text body (for `Text` attachments).
    pub text: Option<String>,
    /// Base64 data (for `Image` attachments).
    pub data: Option<String>,
    /// Byte size.
    pub size: u64,
}

/// Ticket taken synchronously before an async add begins (`DesignElementChipTicket`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesignElementChipTicket {
    /// Generation snapshot at the moment the ticket was issued.
    pub generation: u64,
}

/// Dry-run room check result (`designElementChipRoom`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChipRoom {
    /// Chip can be added.
    Room,
    /// Chip will replace an existing matching chip in place.
    Replace,
    /// Matching chip is already present and does not replace.
    Already,
    /// Chat already holds 8 chips and this chip does not replace one.
    Full,
}

/// Result of [`ElementChipStore::add`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddChipOutcome {
    /// Added as a new chip.
    Added,
    /// Matching chip already queued (not replaced).
    Already,
    /// Replaced an existing matching chip in place.
    Replaced,
    /// Refused because the chat already holds 8 chips.
    Full,
    /// Dropped because a clear or workspace move overtook the ticket.
    Stale,
}

/// Result of [`ElementChipStore::add_consistency_group`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddConsistencyGroupOutcome {
    /// Added a new consistency chip containing this group.
    Added,
    /// Merged this group into the existing consistency chip in place.
    Merged,
    /// Group was already in the consistency chip.
    Already,
    /// Refused at 40 groups or (for a first group) at 8 chips.
    Full,
    /// Dropped because a clear or workspace move overtook the ticket.
    Stale,
}

/// Snapshot of a chat's queued chips and crops (`peekDesignElementChips`).
#[derive(Debug, Clone, PartialEq)]
pub struct PeekedDesignChips {
    /// Queued chips in display order.
    pub chips: Vec<DesignChip>,
    /// Crops keyed by chip id.
    pub crops: HashMap<String, DesignChipCrop>,
}

struct ChatChips {
    workspace_id: Option<String>,
    chips: Vec<DesignChip>,
    crops: HashMap<String, DesignChipCrop>,
}

struct InFlightSend {
    workspace_id: Option<String>,
    settled: bool,
    taken: Vec<DesignChip>,
    taken_crops: HashMap<String, DesignChipCrop>,
}

#[derive(Default)]
struct StoreInner {
    chats: HashMap<String, ChatChips>,
    generations: HashMap<String, u64>,
    seen_workspaces: HashMap<String, String>,
    in_flight: HashMap<String, HashMap<u64, InFlightSend>>,
    next_send_id: u64,
    revision: u64,
}

impl StoreInner {
    fn bump(&mut self, chat_id: &str) {
        let g = self.generations.entry(chat_id.to_owned()).or_insert(0);
        *g += 1;
    }

    fn generation_of(&self, chat_id: &str) -> u64 {
        self.generations.get(chat_id).copied().unwrap_or(0)
    }

    fn forget_in_flight(&mut self, chat_id: &str, keep: impl Fn(Option<&str>) -> bool) {
        let Some(sends) = self.in_flight.get_mut(chat_id) else {
            return;
        };
        let to_forget: Vec<u64> =
            sends.iter().filter(|(_, send)| !keep(send.workspace_id.as_deref())).map(|(id, _)| *id).collect();
        for id in to_forget {
            if let Some(mut send) = sends.remove(&id) {
                send.settled = true;
                send.taken_crops.clear();
            }
        }
        if sends.is_empty() {
            self.in_flight.remove(chat_id);
        }
    }

    fn drop_chat(&mut self, chat_id: &str) {
        self.bump(chat_id);
        self.forget_in_flight(chat_id, |_| false);
        if self.chats.remove(chat_id).is_some() {
            self.revision += 1;
        }
    }
}

/// Handle returned by [`ElementChipStore::take`] for settling or undoing an in-flight send.
#[derive(Clone)]
pub struct TakenDesignChips {
    store: ElementChipStore,
    chat_id: String,
    send_id: u64,
    /// Chips that were taken for this send.
    pub chips: Vec<DesignChip>,
}

impl TakenDesignChips {
    /// Marks the send complete and drops the taken crops (`done`).
    pub fn done(&self) {
        let mut inner = self.store.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(sends) = inner.in_flight.get_mut(&self.chat_id) {
            if let Some(mut send) = sends.remove(&self.send_id) {
                send.settled = true;
                send.taken_crops.clear();
            }
            if sends.is_empty() {
                inner.in_flight.remove(&self.chat_id);
            }
        }
    }

    /// Restores the taken chips and crops after a failed/cancelled send, unless cleared or
    /// invalidated by a workspace move (`undo`).
    pub fn undo(&self) {
        let mut inner = self.store.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let send = inner.in_flight.get_mut(&self.chat_id).and_then(|sends| {
            let removed = sends.remove(&self.send_id);
            if sends.is_empty() {
                // Cleaned up below.
            }
            removed
        });
        if inner.in_flight.get(&self.chat_id).is_some_and(HashMap::is_empty) {
            inner.in_flight.remove(&self.chat_id);
        }
        let Some(send) = send else {
            return;
        };
        if send.settled {
            return;
        }
        let workspace_id = send.workspace_id;
        if let Some(current) = inner.chats.get(&self.chat_id)
            && let (Some(cur_ws), Some(send_ws)) = (current.workspace_id.as_deref(), workspace_id.as_deref())
            && cur_ws != send_ws
        {
            return;
        }
        let current = inner.chats.entry(self.chat_id.clone()).or_insert_with(|| ChatChips {
            workspace_id: workspace_id.clone(),
            chips: Vec::new(),
            crops: HashMap::new(),
        });
        for chip in send.taken {
            if current.chips.len() >= DesignElementChipLimits::PER_CHAT {
                break;
            }
            if current.chips.iter().any(|existing| same_design_chip(existing, &chip)) {
                continue;
            }
            if let Some(crop) = send.taken_crops.get(chip.id()) {
                current.crops.insert(chip.id().to_owned(), crop.clone());
            }
            current.chips.push(chip);
        }
        if current.chips.is_empty() {
            inner.chats.remove(&self.chat_id);
        }
        inner.revision += 1;
    }
}

/// Whether `chip` replaces `same` in place rather than returning `Already` (`replaces`).
fn replaces(same: &DesignChip, chip: &DesignChip) -> bool {
    if matches!(
        chip,
        DesignChip::TextEdit(_) | DesignChip::Consistency(_) | DesignChip::Adopt(_) | DesignChip::Handoff(_)
    ) {
        return true;
    }
    matches!((same, chip), (DesignChip::Drift(s), DesignChip::Drift(c)) if s.direction != c.direction)
}

/// Thread-safe in-memory element chip store (`element-chip-store.ts`).
#[derive(Clone, Default)]
pub struct ElementChipStore {
    inner: Arc<Mutex<StoreInner>>,
}

impl ElementChipStore {
    /// Creates an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes a generation ticket synchronously before starting an async add (`designElementChipTicket`).
    pub fn ticket(&self, chat_id: &str) -> DesignElementChipTicket {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        DesignElementChipTicket { generation: inner.generation_of(chat_id) }
    }

    /// Checks whether adding `chip` would succeed, replace, duplicate, or hit the cap (`designElementChipRoom`).
    pub fn room(&self, chat_id: &str, workspace_id: &str, chip: &DesignChip) -> ChipRoom {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(entry) = inner.chats.get(chat_id) else {
            return ChipRoom::Room;
        };
        if entry.workspace_id.as_deref().is_some_and(|ws| ws != workspace_id) {
            return ChipRoom::Room;
        }
        if let Some(same) = entry.chips.iter().find(|existing| same_design_chip(existing, chip)) {
            return if replaces(same, chip) { ChipRoom::Replace } else { ChipRoom::Already };
        }
        if entry.chips.len() >= DesignElementChipLimits::PER_CHAT { ChipRoom::Full } else { ChipRoom::Room }
    }

    /// Adds a chip to `chat_id` (`addDesignElementChip`).
    pub fn add(
        &self,
        chat_id: &str,
        workspace_id: &str,
        chip: DesignChip,
        crop_data_url: Option<&str>,
        ticket: Option<DesignElementChipTicket>,
    ) -> AddChipOutcome {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(t) = ticket
            && t.generation != inner.generation_of(chat_id)
        {
            return AddChipOutcome::Stale;
        }
        inner.forget_in_flight(chat_id, |ws| ws.is_none() || ws == Some(workspace_id));
        let workspace_mismatch = inner
            .chats
            .get(chat_id)
            .is_some_and(|entry| entry.workspace_id.as_deref().is_some_and(|ws| ws != workspace_id));
        if workspace_mismatch {
            inner.drop_chat(chat_id);
        }
        let same_idx = inner
            .chats
            .get(chat_id)
            .and_then(|entry| entry.chips.iter().position(|existing| same_design_chip(existing, &chip)));
        if let Some(idx) = same_idx
            && let Some(entry) = inner.chats.get_mut(chat_id)
            && let Some(old) = entry.chips.get(idx)
        {
            if !replaces(old, &chip) {
                return AddChipOutcome::Already;
            }
            let old_id = old.id().to_owned();
            let new_id = chip.id().to_owned();
            entry.chips[idx] = chip;
            entry.crops.remove(&old_id);
            if let Some(crop) = crop_data_url.and_then(DesignChipCrop::from_data_url) {
                entry.crops.insert(new_id, crop);
            }
            inner.revision += 1;
            return AddChipOutcome::Replaced;
        }
        if inner.chats.get(chat_id).is_some_and(|entry| entry.chips.len() >= DesignElementChipLimits::PER_CHAT) {
            return AddChipOutcome::Full;
        }
        let entry = inner.chats.entry(chat_id.to_owned()).or_insert_with(|| ChatChips {
            workspace_id: Some(workspace_id.to_owned()),
            chips: Vec::new(),
            crops: HashMap::new(),
        });
        entry.workspace_id = Some(workspace_id.to_owned());
        let chip_id = chip.id().to_owned();
        entry.chips.push(chip);
        if let Some(crop) = crop_data_url.and_then(DesignChipCrop::from_data_url) {
            entry.crops.insert(chip_id, crop);
        }
        inner.revision += 1;
        AddChipOutcome::Added
    }

    /// Merges one off-scale group into the chat's consistency chip or adds a new one
    /// (`addDesignConsistencyGroup`).
    #[allow(clippy::too_many_arguments, reason = "mirrors TS addDesignConsistencyGroup parameters")]
    pub fn add_consistency_group(
        &self,
        chat_id: &str,
        workspace_id: &str,
        id: &str,
        page_id: &str,
        group: &OffScaleGroup,
        sources: &str,
        title_of: impl FnMut(&str) -> String,
        ticket: Option<DesignElementChipTicket>,
    ) -> AddConsistencyGroupOutcome {
        let existing_consistency: Option<(usize, DesignConsistencyChip)> = {
            let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(t) = ticket
                && t.generation != inner.generation_of(chat_id)
            {
                return AddConsistencyGroupOutcome::Stale;
            }
            inner.chats.get(chat_id).and_then(|entry| {
                let same_ws = entry.workspace_id.as_deref().is_none_or(|ws| ws == workspace_id);
                if !same_ws {
                    return None;
                }
                entry.chips.iter().enumerate().find_map(|(i, c)| match c {
                    DesignChip::Consistency(cc) => Some((i, cc.clone())),
                    _ => None,
                })
            })
        };

        let merged = with_consistency_group(
            existing_consistency.as_ref().map(|(_, cc)| cc),
            id,
            page_id,
            group,
            sources,
            title_of,
        );
        let next = match merged {
            WithConsistencyGroupResult::Already => return AddConsistencyGroupOutcome::Already,
            WithConsistencyGroupResult::Full => return AddConsistencyGroupOutcome::Full,
            WithConsistencyGroupResult::Chip(c) => c,
        };

        if let Some((idx, _)) = existing_consistency {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(t) = ticket
                && t.generation != inner.generation_of(chat_id)
            {
                return AddConsistencyGroupOutcome::Stale;
            }
            if let Some(entry) = inner.chats.get_mut(chat_id)
                && idx < entry.chips.len()
            {
                entry.chips[idx] = DesignChip::Consistency(next);
                inner.revision += 1;
                return AddConsistencyGroupOutcome::Merged;
            }
        }

        match self.add(chat_id, workspace_id, DesignChip::Consistency(next), None, ticket) {
            AddChipOutcome::Added => AddConsistencyGroupOutcome::Added,
            AddChipOutcome::Replaced => AddConsistencyGroupOutcome::Merged,
            AddChipOutcome::Already => AddConsistencyGroupOutcome::Already,
            AddChipOutcome::Full => AddConsistencyGroupOutcome::Full,
            AddChipOutcome::Stale => AddConsistencyGroupOutcome::Stale,
        }
    }

    /// Removes one chip by id (`removeDesignElementChip`).
    pub fn remove(&self, chat_id: &str, id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(entry) = inner.chats.get_mut(chat_id) else {
            return;
        };
        let before = entry.chips.len();
        entry.chips.retain(|chip| chip.id() != id);
        if entry.chips.len() == before {
            return;
        }
        entry.crops.remove(id);
        if entry.chips.is_empty() {
            inner.chats.remove(chat_id);
        }
        inner.revision += 1;
    }

    /// Clears all chips and in-flight sends for `chat_id` (`clearDesignElementChips`).
    pub fn clear(&self, chat_id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.drop_chat(chat_id);
    }

    /// Observes the chat's current workspace, clearing chips and bumping generations if it moved
    /// (`noteDesignElementChipsWorkspace`).
    pub fn note_workspace(&self, chat_id: &str, workspace_id: Option<&str>) {
        let Some(workspace_id) = workspace_id else {
            return;
        };
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let seen = inner.seen_workspaces.insert(chat_id.to_owned(), workspace_id.to_owned());
        if seen.as_deref().is_some_and(|prev| prev != workspace_id) {
            inner.bump(chat_id);
        }
        inner.forget_in_flight(chat_id, |ws| ws.is_none() || ws == Some(workspace_id));
        let action = match inner.chats.get(chat_id) {
            None => return,
            Some(entry) => match entry.workspace_id.as_deref() {
                None => Some(false),
                Some(ws) if ws != workspace_id => Some(true),
                Some(_) => None,
            },
        };
        match action {
            Some(false) => {
                if let Some(entry) = inner.chats.get_mut(chat_id) {
                    entry.workspace_id = Some(workspace_id.to_owned());
                }
            }
            Some(true) => inner.drop_chat(chat_id),
            None => {}
        }
    }

    /// Peeks the chat's current chips and crops without taking them (`peekDesignElementChips`).
    pub fn peek(&self, chat_id: &str) -> Option<PeekedDesignChips> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = inner.chats.get(chat_id)?;
        if entry.chips.is_empty() {
            return None;
        }
        Some(PeekedDesignChips { chips: entry.chips.clone(), crops: entry.crops.clone() })
    }

    /// Takes the specified chip ids for an in-flight send (`takeDesignElementChips`).
    pub fn take(&self, chat_id: &str, ids: &[&str]) -> Option<TakenDesignChips> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let wanted: HashSet<&str> = ids.iter().copied().collect();
        let entry = inner.chats.get_mut(chat_id)?;
        let taken: Vec<DesignChip> = entry.chips.iter().filter(|c| wanted.contains(c.id())).cloned().collect();
        if taken.is_empty() {
            return None;
        }
        let mut taken_crops = HashMap::new();
        for chip in &taken {
            if let Some(crop) = entry.crops.remove(chip.id()) {
                taken_crops.insert(chip.id().to_owned(), crop);
            }
        }
        let workspace_id = entry.workspace_id.clone();
        entry.chips.retain(|c| !wanted.contains(c.id()));
        if entry.chips.is_empty() {
            inner.chats.remove(chat_id);
        }
        inner.revision += 1;
        inner.next_send_id += 1;
        let send_id = inner.next_send_id;
        let send = InFlightSend { workspace_id, settled: false, taken: taken.clone(), taken_crops };
        inner.in_flight.entry(chat_id.to_owned()).or_default().insert(send_id, send);
        Some(TakenDesignChips { store: self.clone(), chat_id: chat_id.to_owned(), send_id, chips: taken })
    }
}

/// Remaining attachment slots on a message (`attachmentSlotsRemaining`).
pub fn attachment_slots_remaining(existing_count: usize) -> usize {
    MAX_ATTACHMENTS_PER_MESSAGE.saturating_sub(existing_count)
}

/// Remaining inline bytes across existing attachments (`attachmentInlineBytesRemaining`).
pub fn attachment_inline_bytes_remaining(existing: &[DesignAttachment]) -> u64 {
    let mut used = 0u64;
    for attachment in existing {
        let bytes = match attachment.kind {
            DesignAttachmentKind::Image => attachment.size,
            DesignAttachmentKind::Text => attachment.text.as_deref().map_or(0, str::len) as u64,
        };
        used = used.saturating_add(bytes);
        if used >= MAX_ATTACHMENT_INLINE_BYTES {
            return 0;
        }
    }
    MAX_ATTACHMENT_INLINE_BYTES - used
}

/// Fits a design block text file and optional item pictures into remaining message capacity
/// (`fitDesignBlockAttachments`).
#[allow(clippy::too_many_arguments, reason = "mirrors TS fitDesignBlockAttachments parameters")]
pub fn fit_design_block_attachments<FBlock, FPicName, FPicId>(
    mut block: FBlock,
    items: &[(&str, Option<&DesignChipCrop>)],
    existing: &[DesignAttachment],
    supports_images: bool,
    id: &str,
    text_name: &str,
    text_id: &str,
    mut picture_name: FPicName,
    mut picture_id: FPicId,
) -> Option<Vec<DesignAttachment>>
where
    FBlock: FnMut(&HashMap<String, String>) -> String,
    FPicName: FnMut(usize, DesignCropMime) -> String,
    FPicId: FnMut(usize) -> String,
{
    let slots = attachment_slots_remaining(existing.len());
    let remaining = attachment_inline_bytes_remaining(existing);

    struct Offered<'a> {
        item_id: &'a str,
        index: usize,
        crop: &'a DesignChipCrop,
        name: String,
    }

    let mut offered: Vec<Offered<'_>> = Vec::new();
    if supports_images {
        for (index, &(item_id, maybe_crop)) in items.iter().enumerate() {
            if let Some(crop) = maybe_crop {
                let name = picture_name(index, crop.mime_type);
                offered.push(Offered { item_id, index, crop, name });
            }
        }
    }

    let widest_map: HashMap<String, String> = offered.iter().map(|o| (o.item_id.to_owned(), o.name.clone())).collect();
    let widest = block(&widest_map).len() as u64;

    let mut picture_slots = slots.saturating_sub(1);
    let mut picture_bytes = remaining.saturating_sub(widest);
    let mut chosen: Vec<&Offered<'_>> = Vec::new();
    for pic in &offered {
        let bytes = pic.crop.decoded_bytes();
        if picture_slots < 1 || bytes > picture_bytes || bytes > MAX_INLINE_IMAGE_BYTES {
            continue;
        }
        chosen.push(pic);
        picture_slots -= 1;
        picture_bytes = picture_bytes.saturating_sub(bytes);
    }

    let chosen_map: HashMap<String, String> = chosen.iter().map(|o| (o.item_id.to_owned(), o.name.clone())).collect();
    let block_text = block(&chosen_map);
    let size = block_text.len() as u64;
    if slots < 1 || size > remaining {
        return None;
    }

    let mut out = Vec::with_capacity(1 + chosen.len());
    out.push(DesignAttachment {
        id: format!("{id}-{text_id}"),
        name: text_name.to_owned(),
        kind: DesignAttachmentKind::Text,
        mime_type: "text/plain".to_owned(),
        text: Some(block_text),
        data: None,
        size,
    });
    for pic in chosen {
        out.push(DesignAttachment {
            id: format!("{id}-{}", picture_id(pic.index)),
            name: pic.name.clone(),
            kind: DesignAttachmentKind::Image,
            mime_type: pic.crop.mime_type.as_str().to_owned(),
            text: None,
            data: Some(pic.crop.data.clone()),
            size: pic.crop.decoded_bytes(),
        });
    }
    Some(out)
}

/// Builds `"Design elements.txt"` and one picture attachment per chip that fits
/// (`designElementAttachments`).
pub fn design_element_attachments(
    chips: &[DesignChip],
    crops: &HashMap<String, DesignChipCrop>,
    existing: &[DesignAttachment],
    supports_images: bool,
    id: &str,
) -> Option<Vec<DesignAttachment>> {
    let items: Vec<(&str, Option<&DesignChipCrop>)> =
        chips.iter().map(|chip| (chip.id(), crops.get(chip.id()))).collect();
    fit_design_block_attachments(
        |pictures| design_elements_block(chips, pictures),
        &items,
        existing,
        supports_images,
        id,
        "Design elements.txt",
        "elements",
        |index, mime| format!("Design element {}.{}", index + 1, mime.extension()),
        |index| format!("element-picture-{}", index + 1),
    )
}
