//! `renderer/lib/composer-draft-store.ts`: device-local composer drafts.
//!
//! The draft text lives in a plain key-value [`DraftStorage`] (localStorage in the TypeScript
//! app). Typing is coalesced: edits wait in memory and reach storage when the person pauses
//! ([`DraftTimer`]), driven by [`DraftStore::tick`] with an injected time, and at once on
//! [`DraftStore::flush_all`] (page hide, quit) or a chat switch. Attachment seeds and grabbed
//! browser elements stay in memory only. A mounted composer receives restored or staged text as a
//! [`DraftDelivery`] instead of storage.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use aiden_json::{Value, json};
use aiden_protocol::Attachment;
use indexmap::IndexMap;

use crate::review_comments::{
    MAX_REVIEW_COMMENTS_PER_MESSAGE, MAX_REVIEW_COMMENTS_TOTAL_BYTES, ReviewComment, append_review_comments_to_prompt,
    extract_trailing_review_comments, merge_failed_send_review_comments, review_comments_representation_bytes,
};
use crate::text::is_blank;
use crate::text_quotes::{
    MAX_QUOTES_PER_MESSAGE, MAX_QUOTES_TOTAL_BYTES, TextQuote, extract_leading_text_quotes,
    format_text_quotes_for_prompt, merge_failed_send_quotes, text_quotes_serialized_bytes,
};

/// How long a pause in typing is before the edits are written.
pub const COMPOSER_DRAFT_WRITE_DELAY_MS: f64 = 400.0;
/// The longest typed edits wait while the typing goes on.
pub const COMPOSER_DRAFT_WRITE_MAX_WAIT_MS: f64 = 2_000.0;
/// At most this many undelivered guidance messages are restored.
pub const MAX_RESTORED_GUIDANCE: usize = 32;
const PREFIX: &str = "aiden:composer-draft:";

/// When typed edits are written: [`COMPOSER_DRAFT_WRITE_DELAY_MS`] after the last one, and at most
/// [`COMPOSER_DRAFT_WRITE_MAX_WAIT_MS`] after the first (`pendingTimer`, `pendingMaxWaitTimer`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DraftTimer {
    /// The latest moment the waiting edits are written, and the moment they are written now.
    waiting: Option<(f64, f64)>,
}

impl DraftTimer {
    /// An edit at `now`.
    pub fn typed(&mut self, now: f64) {
        let latest = self.waiting.map_or(now + COMPOSER_DRAFT_WRITE_MAX_WAIT_MS, |(latest, _)| latest);
        self.waiting = Some((latest, latest.min(now + COMPOSER_DRAFT_WRITE_DELAY_MS)));
    }

    /// When the waiting edits are due, if any wait.
    #[must_use]
    pub fn due_at(&self) -> Option<f64> {
        self.waiting.map(|(_, due)| due)
    }

    /// Whether the waiting edits are due.
    #[must_use]
    pub fn is_due(&self, now: f64) -> bool {
        self.due_at().is_some_and(|due| now >= due)
    }

    /// Nothing waits any more.
    pub fn clear(&mut self) {
        self.waiting = None;
    }
}

/// The submission could not be recorded before sending.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Aiden could not save this draft here. Free local storage before sending.")]
pub struct DraftStorageFull;

/// A plain string store (localStorage).
pub trait DraftStorage {
    /// The stored value.
    fn get(&self, key: &str) -> Option<String>;
    /// Store a value; fails when storage is full or unavailable.
    fn set(&mut self, key: &str, value: &str) -> Result<(), DraftStorageFull>;
    /// Remove a value.
    fn remove(&mut self, key: &str);
}

/// An in-memory [`DraftStorage`] that counts writes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryDraftStorage {
    /// Stored values.
    pub items: BTreeMap<String, String>,
    /// How many `set` calls landed.
    pub writes: usize,
}

impl DraftStorage for MemoryDraftStorage {
    fn get(&self, key: &str) -> Option<String> {
        self.items.get(key).cloned()
    }
    fn set(&mut self, key: &str, value: &str) -> Result<(), DraftStorageFull> {
        self.writes += 1;
        self.items.insert(key.to_owned(), value.to_owned());
        Ok(())
    }
    fn remove(&mut self, key: &str) {
        self.items.remove(key);
    }
}

/// `StoredComposerDraft`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StoredDraft {
    /// The draft text.
    pub text: String,
    /// Text that was being sent when the app last saw it.
    pub unresolved_text: Option<String>,
}

/// What a mounted composer receives instead of storage.
#[derive(Debug, Clone, PartialEq)]
pub enum DraftDelivery {
    /// Undelivered guidance to merge into the live text.
    Guidance(Vec<String>),
    /// Staged text to merge (`notice` is what the composer says; `None` says nothing).
    Staged {
        /// The text.
        text: String,
        /// The options it was staged with.
        options: StageOptions,
    },
    /// An unsent message given back whole.
    Restored {
        /// Its text.
        text: String,
        /// Its attachments.
        attachments: Vec<Attachment>,
        /// Its grabbed browser elements, when any.
        grabbed_elements: Option<Vec<Value>>,
        /// Its review comments and quotes, which its text then leaves out.
        chips: DraftChips,
    },
}

/// The review comments and quotes a draft shows as chips. Electron forgets them on a restart; here
/// they are saved with the draft's words.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DraftChips {
    /// The review comments, in the order they were added.
    pub review_comments: Vec<ReviewComment>,
    /// The quotes, in the order they were added.
    pub quotes: Vec<TextQuote>,
}

impl DraftChips {
    /// Whether the draft has neither.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.review_comments.is_empty() && self.quotes.is_empty()
    }

    /// Takes back the chips of a message that was not sent, before the ones added since.
    pub fn give_back(&mut self, sent: &Self) {
        self.review_comments = merge_failed_send_review_comments(&sent.review_comments, &self.review_comments);
        self.quotes = merge_failed_send_quotes(&sent.quotes, &self.quotes);
        for later in 1..self.quotes.len() {
            let (kept, rest) = self.quotes.split_at_mut(later);
            if let Some(quote) = rest.first_mut() {
                while kept.iter().any(|other| other.id == quote.id) {
                    quote.id.push('+');
                }
            }
        }
    }

    /// Whether these and `others` are few and small enough for one message, so that none is dropped.
    fn fit_beside(&self, given: &Self, held: &Self) -> bool {
        let all = [given, self, held];
        let mut quotes: Vec<TextQuote> = Vec::new();
        for quote in all.iter().flat_map(|chips| &chips.quotes) {
            if !quotes.iter().any(|kept| kept.is_same_as(quote)) {
                quotes.push(quote.clone());
            }
        }
        let mut comments: Vec<ReviewComment> = Vec::new();
        for comment in all.iter().flat_map(|chips| &chips.review_comments) {
            if !comments.iter().any(|kept| kept.id == comment.id) {
                comments.push(comment.clone());
            }
        }
        quotes.len() <= MAX_QUOTES_PER_MESSAGE
            && text_quotes_serialized_bytes(&quotes) <= MAX_QUOTES_TOTAL_BYTES
            && comments.len() <= MAX_REVIEW_COMMENTS_PER_MESSAGE
            && review_comments_representation_bytes(&comments) <= MAX_REVIEW_COMMENTS_TOTAL_BYTES
    }

    /// Drops the chips that go with a message, and keeps the ones added while it was prepared.
    pub fn remove_sent(&mut self, sent: &Self) {
        self.review_comments.retain(|kept| !sent.review_comments.iter().any(|gone| gone.id == kept.id));
        self.quotes.retain(|kept| !sent.quotes.iter().any(|gone| gone.id == kept.id));
    }
}

/// A message as it was sent, taken apart: its quotes and review comments, and the person's own words.
pub fn split_sent(sent: &str) -> (DraftChips, &str) {
    let (review_comments, words) = extract_trailing_review_comments(sent);
    let (quotes, words) = extract_leading_text_quotes(words);
    (DraftChips { review_comments, quotes }, words)
}

/// `sent` with `words` in place of the person's own; its quotes and review comments stay.
pub fn with_other_words(sent: &str, words: &str) -> String {
    let (chips, _) = split_sent(sent);
    append_review_comments_to_prompt(&format_text_quotes_for_prompt(&chips.quotes, words), &chips.review_comments)
}

/// A sent message as one line of a list shows it: the person's words, or what its quotes and review
/// comments say when there are none. Electron shows the text the model got, tags and all.
pub fn words_or_chips(sent: &str) -> Cow<'_, str> {
    let (chips, words) = split_sent(sent);
    if !is_blank(words) {
        return Cow::Borrowed(words);
    }
    let quoted = chips.quotes.iter().map(TextQuote::preview_line);
    let said: Vec<String> = quoted
        .chain(chips.review_comments.into_iter().map(|comment| comment.comment))
        .filter(|line| !is_blank(line))
        .collect();
    if said.is_empty() { Cow::Borrowed(sent) } else { Cow::Owned(said.join(" ")) }
}

/// Undelivered guidance as the person wrote it: their own words, and the quotes and review comments
/// it carries. Those of a text that do not all fit beside the ones the message box holds stay in the
/// text, so none is lost. Electron puts the whole text into the message box, tags and all.
pub fn guidance_without_chips(guidance: &[String], held: &DraftChips) -> (Vec<String>, DraftChips) {
    let mut chips = DraftChips::default();
    let mut texts = Vec::new();
    for text in guidance {
        let (mut with, words) = split_sent(text);
        let fits = with.fit_beside(&chips, held);
        if fits {
            with.give_back(&chips);
            chips = with;
        }
        texts.push(if fits { words } else { text }.to_owned());
    }
    (texts, chips)
}

/// `StageComposerTextOptions`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StageOptions {
    /// `Some(None)` says nothing; `None` uses the default notice.
    pub notice: Option<Option<String>>,
    /// Add the text only if the draft does not already hold it.
    pub once: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
struct GrabbedDraft {
    elements: Vec<Value>,
    thumbnails: Vec<Attachment>,
}

/// The draft store.
#[derive(Debug)]
pub struct DraftStore<S: DraftStorage> {
    storage: S,
    pending: IndexMap<String, StoredDraft>,
    timer: DraftTimer,
    attachment_seeds: BTreeMap<String, Vec<Attachment>>,
    grabbed: BTreeMap<String, GrabbedDraft>,
    chips: BTreeMap<String, DraftChips>,
    worktree_grabbed: BTreeMap<String, Vec<Value>>,
    mounted: BTreeSet<String>,
}

fn key(chat_id: &str) -> String {
    format!("{PREFIX}{chat_id}")
}

/// `mergeRestoredGuidance`: non-blank parts joined by a blank line.
pub fn merge_restored_guidance(current: &str, guidance: &[String]) -> String {
    std::iter::once(current)
        .chain(guidance.iter().map(String::as_str))
        .filter(|part| !is_blank(part))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// `mergeStagedComposerText`.
pub fn merge_staged_composer_text(current: &str, staged: &str, once: bool) -> String {
    if once && current.contains(crate::text::trim(staged)) {
        return current.to_owned();
    }
    merge_restored_guidance(current, &[staged.to_owned()])
}

/// `undeliveredGuidanceFromTerminal`.
pub fn undelivered_guidance_from_terminal(payload: &Value) -> Vec<String> {
    payload
        .get("undeliveredGuidance")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .filter(|t| !is_blank(t))
                .take(MAX_RESTORED_GUIDANCE)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

impl<S: DraftStorage> DraftStore<S> {
    /// A store over `storage`.
    pub fn new(storage: S) -> Self {
        Self {
            storage,
            pending: IndexMap::new(),
            timer: DraftTimer::default(),
            attachment_seeds: BTreeMap::new(),
            grabbed: BTreeMap::new(),
            chips: BTreeMap::new(),
            worktree_grabbed: BTreeMap::new(),
            mounted: BTreeSet::new(),
        }
    }

    /// The backing storage.
    pub fn storage(&self) -> &S {
        &self.storage
    }

    /// When the pending write is due, if one is.
    pub fn due_at(&self) -> Option<f64> {
        self.timer.due_at()
    }

    fn read_stored(&self, chat_id: &str) -> StoredDraft {
        let parsed = self.storage.get(&key(chat_id)).and_then(|raw| aiden_json::parse(&raw).ok());
        if let Some(value) = parsed
            && value.get("version").and_then(Value::as_f64) == Some(1.0)
            && let Some(text) = value.get("text").and_then(Value::as_str)
        {
            match value.get("unresolvedText") {
                None => return StoredDraft { text: text.to_owned(), unresolved_text: None },
                Some(unresolved) if unresolved.as_str().is_some() => {
                    return StoredDraft {
                        text: text.to_owned(),
                        unresolved_text: unresolved.as_str().map(str::to_owned),
                    };
                }
                Some(_) => {}
            }
        }
        StoredDraft::default()
    }

    fn write_stored(&mut self, chat_id: &str, record: &StoredDraft) {
        let has_unresolved = record.unresolved_text.as_deref().is_some_and(|t| !t.is_empty());
        if record.text.is_empty() && !has_unresolved {
            self.storage.remove(&key(chat_id));
        } else {
            let mut value = json!({ "version": 1, "text": record.text });
            if let (Some(unresolved), Some(object)) = (&record.unresolved_text, value.as_object_mut()) {
                object.insert("unresolvedText", Value::from(unresolved.as_str()));
            }
            // Sending remains available when storage is unavailable.
            self.storage.set(&key(chat_id), &aiden_json::to_string(&value)).ok();
        }
    }

    fn read(&self, chat_id: &str) -> StoredDraft {
        self.pending.get(chat_id).cloned().unwrap_or_else(|| self.read_stored(chat_id))
    }

    /// Takes `chat_id`'s waiting edits; the timer ends with the last ones.
    fn take_pending(&mut self, chat_id: &str) -> Option<StoredDraft> {
        let record = self.pending.shift_remove(chat_id);
        if self.pending.is_empty() {
            self.timer.clear();
        }
        record
    }

    fn write(&mut self, chat_id: &str, record: &StoredDraft) {
        self.take_pending(chat_id);
        self.write_stored(chat_id, record);
    }

    /// Write every pending typed draft now (page hide, before unload).
    pub fn flush_all(&mut self) {
        self.timer.clear();
        let pending = std::mem::take(&mut self.pending);
        for (chat_id, record) in pending {
            self.write_stored(&chat_id, &record);
        }
    }

    /// Write one chat's pending draft now, for example when the composer leaves it.
    pub fn flush(&mut self, chat_id: &str) {
        let Some(record) = self.take_pending(chat_id) else { return };
        self.write_stored(chat_id, &record);
    }

    /// Run the coalescing timer: writes pending drafts once their delay has passed.
    pub fn tick(&mut self, now: f64) {
        if self.timer.is_due(now) {
            self.flush_all();
        }
    }

    /// `loadComposerDraft`.
    pub fn load(&self, chat_id: &str) -> StoredDraft {
        let record = self.read(chat_id);
        let text = if record.text.is_empty() {
            record.unresolved_text.clone().unwrap_or_default()
        } else {
            record.text.clone()
        };
        StoredDraft { text, ..record }
    }

    /// What the box itself holds, without the words of a message still on its way.
    pub fn typed_text(&self, chat_id: &str) -> String {
        self.read(chat_id).text
    }

    /// `saveComposerDraftText`: a keystroke; the write waits for a pause.
    pub fn save_text(&mut self, chat_id: &str, text: &str, now: f64) {
        let current = self.pending.get(chat_id).cloned().unwrap_or_else(|| self.read_stored(chat_id));
        if self.pending.contains_key(chat_id) && current.text == text {
            return;
        }
        self.pending.insert(chat_id.to_owned(), StoredDraft { text: text.to_owned(), ..current });
        self.timer.typed(now);
    }

    /// `markComposerSubmission`: record the text being sent before it is sent.
    pub fn mark_submission(&mut self, chat_id: &str, text: &str) -> Result<(), DraftStorageFull> {
        let value = json!({ "version": 1, "text": text, "unresolvedText": text });
        self.storage.set(&key(chat_id), &aiden_json::to_string(&value))?;
        self.take_pending(chat_id);
        Ok(())
    }

    /// `settleComposerSubmission`.
    pub fn settle_submission(&mut self, chat_id: &str, accepted: bool, current_text: &str) {
        let record = self.read(chat_id);
        let text = if accepted && Some(current_text) == record.unresolved_text.as_deref() { "" } else { current_text };
        self.write(chat_id, &StoredDraft { text: text.to_owned(), unresolved_text: None });
    }

    /// `discardComposerDraft`.
    pub fn discard(&mut self, chat_id: &str) {
        self.attachment_seeds.remove(chat_id);
        self.grabbed.remove(chat_id);
        self.chips.remove(chat_id);
        self.take_pending(chat_id);
        self.storage.remove(&key(chat_id));
    }

    /// A composer for `chat_id` mounted: deliveries go to it instead of storage.
    pub fn mount(&mut self, chat_id: &str) {
        self.mounted.insert(chat_id.to_owned());
    }

    /// The composer for `chat_id` unmounted.
    pub fn unmount(&mut self, chat_id: &str) {
        self.mounted.remove(chat_id);
    }

    fn merge_into_draft(&mut self, chat_id: &str, merge: impl FnOnce(&str) -> String) {
        let record = self.read(chat_id);
        let current = if record.text.is_empty() {
            record.unresolved_text.clone().unwrap_or_default()
        } else {
            record.text.clone()
        };
        let text = merge(&current);
        self.write(chat_id, &StoredDraft { text, ..record });
    }

    /// `restoreUndeliveredGuidance`.
    pub fn restore_undelivered_guidance(&mut self, chat_id: &str, guidance: &[String]) -> Option<DraftDelivery> {
        if guidance.is_empty() {
            return None;
        }
        if self.mounted.contains(chat_id) {
            return Some(DraftDelivery::Guidance(guidance.to_vec()));
        }
        let (words, chips) = guidance_without_chips(guidance, &self.chips(chat_id));
        self.merge_into_draft(chat_id, |current| merge_restored_guidance(current, &words));
        self.give_back_chips(chat_id, &chips);
        None
    }

    /// `stageComposerText`.
    pub fn stage_text(&mut self, chat_id: &str, text: &str, options: StageOptions) -> Option<DraftDelivery> {
        if is_blank(text) {
            return None;
        }
        if self.mounted.contains(chat_id) {
            return Some(DraftDelivery::Staged { text: text.to_owned(), options });
        }
        self.merge_into_draft(chat_id, |current| merge_staged_composer_text(current, text, options.once));
        None
    }

    /// `saveComposerDraftReviewComments` and `saveComposerDraftQuotes`.
    pub fn save_chips(&mut self, chat_id: &str, chips: &DraftChips) {
        if chips.is_empty() {
            self.chips.remove(chat_id);
        } else {
            self.chips.insert(chat_id.to_owned(), chips.clone());
        }
    }

    /// `loadComposerDraftReviewComments` and `loadComposerDraftQuotes`.
    pub fn chips(&self, chat_id: &str) -> DraftChips {
        self.chips.get(chat_id).cloned().unwrap_or_default()
    }

    /// The chips of a message that was not sent, back in the draft of its closed chat.
    pub fn give_back_chips(&mut self, chat_id: &str, chips: &DraftChips) {
        let mut kept = self.chips(chat_id);
        kept.give_back(chips);
        self.save_chips(chat_id, &kept);
    }

    /// `saveComposerDraftGrabbedElements`: elements (with a `thumbnailAttachmentId`) and their thumbnails.
    pub fn save_grabbed_elements(&mut self, chat_id: &str, elements: &[Value], thumbnails: &[Attachment]) {
        if elements.is_empty() {
            self.grabbed.remove(chat_id);
            return;
        }
        let ids: BTreeSet<&str> = elements
            .iter()
            .filter_map(|e| e.get("thumbnailAttachmentId").and_then(Value::as_str))
            .filter(|id| !id.is_empty())
            .collect();
        let thumbnails = thumbnails
            .iter()
            .filter(|a| ids.contains(a.id.as_str()) && a.data.as_deref().is_some_and(|d| !d.is_empty()))
            .cloned()
            .collect();
        self.grabbed.insert(chat_id.to_owned(), GrabbedDraft { elements: elements.to_vec(), thumbnails });
    }

    /// `loadComposerDraftGrabbedElements`.
    pub fn grabbed_elements(&self, chat_id: &str) -> Vec<Value> {
        self.grabbed.get(chat_id).map(|g| g.elements.clone()).unwrap_or_default()
    }

    /// `loadComposerDraftGrabbedThumbnails`.
    pub fn grabbed_thumbnails(&self, chat_id: &str) -> Vec<Attachment> {
        self.grabbed.get(chat_id).map(|g| g.thumbnails.clone()).unwrap_or_default()
    }

    /// `seedComposerGrabbedElements`.
    pub fn seed_grabbed_elements(&mut self, chat_id: &str, elements: &[Value], thumbnails: Option<&[Attachment]>) {
        if elements.is_empty() {
            self.grabbed.remove(chat_id);
            return;
        }
        let existing = self.grabbed_thumbnails(chat_id);
        self.save_grabbed_elements(chat_id, elements, thumbnails.unwrap_or(&existing));
    }

    /// `setActiveWorktreeGrabbedElements`.
    pub fn set_active_worktree_grabbed_elements(&mut self, draft_id: &str, elements: &[Value]) {
        if elements.is_empty() {
            self.worktree_grabbed.remove(draft_id);
        } else {
            self.worktree_grabbed.insert(draft_id.to_owned(), elements.to_vec());
        }
    }

    /// `getActiveWorktreeGrabbedElements`.
    pub fn active_worktree_grabbed_elements(&self, draft_id: &str) -> Option<Vec<Value>> {
        self.worktree_grabbed.get(draft_id).cloned()
    }

    /// `seedComposerAttachments`: usable attachments (images and PDFs with bytes, text with a body).
    pub fn seed_attachments(&mut self, chat_id: &str, attachments: &[Attachment]) {
        let usable: Vec<Attachment> = attachments
            .iter()
            .filter(|a| {
                if a.kind == aiden_protocol::AttachmentKind::Text {
                    a.text.is_some()
                } else {
                    a.data.as_deref().is_some_and(|d| !d.is_empty())
                }
            })
            .cloned()
            .collect();
        if usable.is_empty() {
            self.attachment_seeds.remove(chat_id);
        } else {
            self.attachment_seeds.insert(chat_id.to_owned(), usable);
        }
    }

    /// `takeComposerAttachmentSeed`.
    pub fn take_attachment_seed(&mut self, chat_id: &str) -> Option<Vec<Attachment>> {
        self.attachment_seeds.remove(chat_id)
    }

    /// `restoreUnsentMessage`: give an unsent message back to its draft.
    pub fn restore_unsent_message(
        &mut self,
        chat_id: &str,
        text: &str,
        attachments: &[Attachment],
        grabbed_elements: &[Value],
        chips: &DraftChips,
    ) -> Option<DraftDelivery> {
        if self.mounted.contains(chat_id) {
            return Some(DraftDelivery::Restored {
                text: text.to_owned(),
                attachments: attachments.to_vec(),
                grabbed_elements: (!grabbed_elements.is_empty()).then(|| grabbed_elements.to_vec()),
                chips: chips.clone(),
            });
        }
        if !is_blank(text) {
            self.merge_into_draft(chat_id, |current| merge_restored_guidance(current, &[text.to_owned()]));
        }
        if !attachments.is_empty() {
            self.seed_attachments(chat_id, attachments);
        }
        if !grabbed_elements.is_empty() {
            self.save_grabbed_elements(chat_id, grabbed_elements, attachments);
        }
        self.give_back_chips(chat_id, chips);
        None
    }
}
