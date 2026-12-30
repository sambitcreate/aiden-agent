//! What the row list knows about a row's height before laying it out, so a chat opens on rows
//! that already stand where they will: the heights a chat's rows last had, recalled when it is
//! opened again ([`RowHeightRecall`]), and a guess from the text for rows never drawn
//! ([`estimate`]).
//!
//! Neither decides what a mounted row looks like: its measured height always wins. They set the
//! scroll extent, how many rows the first layout mounts, and where a jump lands.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use aiden_composer_core::text_quotes::extract_leading_text_quotes;
use aiden_markdown::MarkdownTheme;
use aiden_protocol::{ChatMessage, ChatRole};
use rune::{El, Live};

use super::{RowPlan, RowSlot};
use crate::bubble::FOLD_LINES;
use crate::host::{TranscriptHost, TranscriptSnapshot};

/// Gives the list what is known of its rows' heights at `column` points wide.
///
/// How far past the scrollport rows mount is left to Rune: naming it with `El::virtual_overscan`
/// turns off the longer look-ahead Rune gives a fast scroll.
pub(super) fn seeded<H: TranscriptHost + 'static>(
    rows: El,
    host: &H,
    plan: &Rc<RowPlan>,
    column: f32,
    theme: &MarkdownTheme,
) -> El {
    let layout = layout_id(column, theme);
    let known = host.transcript_ui().row_heights.open(&host.transcript().chat_id, layout);
    let version = known.version;
    let (recalled, guessed, theme) = (plan.clone(), plan.clone(), *theme);
    rows.virtual_row_heights(move |h: &H, i| {
        settled(&recalled, h.transcript(), i).and_then(|(key, message)| known.height(key, message))
    })
    .virtual_row_heights_version(version)
    .virtual_row_estimates(move |h: &H, i| {
        settled(&guessed, h.transcript(), i).and_then(|(_, message)| estimate(message, column, &theme))
    })
    .virtual_row_estimates_version(layout)
}

/// The settled row `key` drawing `messages[index]`, its height recorded for the next visit.
pub(super) fn marked<H: TranscriptHost>(host: &H, index: usize, key: &str, row: El) -> El {
    match host.transcript().messages.get(index) {
        Some(message) => host.transcript_ui().row_heights.mark(key, message, row),
        None => row,
    }
}

/// Row `i`'s key and message, unless it is the live reply (which is measured as it grows).
fn settled<'a>(plan: &'a RowPlan, snap: &'a TranscriptSnapshot, i: usize) -> Option<(&'a str, &'a ChatMessage)> {
    match plan.rows.get(i)? {
        RowSlot::Message { index, key } => Some((key, snap.messages.get(*index)?)),
        RowSlot::Live { .. } => None,
    }
}

/// Chats whose heights are kept, least recently left first out.
const KEPT_CHATS: usize = 32;
/// Rows kept across all of them.
const KEPT_ROWS: usize = 32_768;
/// Drawn-row handles held for the open chat before the older ones fold into plain heights.
const MARKS: usize = 512;

/// Row heights by [`row_id`].
type Heights = HashMap<u64, f32>;

/// The heights the open chat's list may use, fixed for as long as `version` stands: Rune drops
/// a row's measurement when its known height changes, so what this visit draws is recalled only
/// by the next one.
#[derive(Clone, Default)]
struct Known {
    heights: Rc<Heights>,
    /// Names one set of heights (`El::virtual_row_heights_version`); `0` when none are known.
    version: u64,
}

impl Known {
    fn height(&self, key: &str, message: &ChatMessage) -> Option<f32> {
        if self.heights.is_empty() {
            return None;
        }
        self.heights.get(&row_id(key, message)).copied()
    }
}

/// A mounted row's last drawn rect, written by Rune with no view run (`El::drawn_rect_into`).
struct Mark {
    id: u64,
    rect: Live<[f32; 4]>,
}

struct OpenChat {
    chat_id: String,
    layout: u64,
    known: Known,
    marks: HashMap<String, Mark>,
    /// Heights of rows whose marks were folded away.
    drawn: Heights,
}

struct LeftChat {
    chat_id: String,
    layout: u64,
    heights: Rc<Heights>,
}

#[derive(Default)]
struct State {
    open: Option<OpenChat>,
    left: VecDeque<LeftChat>,
    versions: u64,
}

/// The heights each recently open chat's rows had when it was left, for the layout they were
/// drawn at. It outlives the chat-scoped rest of [`crate::ui::TranscriptUi`].
#[derive(Default)]
pub struct RowHeightRecall {
    state: RefCell<State>,
}

/// A row's identity for its height: its key and the size of what its message holds. A message
/// edited or finished while its chat was closed gives another id, so its old height is unknown.
fn row_id(key: &str, message: &ChatMessage) -> u64 {
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    message.content.as_str().len().hash(&mut h);
    message.reasoning.as_ref().map(|r| r.as_str().len()).hash(&mut h);
    message.timeline.as_ref().map(|t| t.steps.len()).hash(&mut h);
    message.attachments.as_ref().map(Vec::len).hash(&mut h);
    message.extra.len().hash(&mut h);
    h.finish()
}

/// Everything outside a row that its height depends on: the text column's width and the type.
fn layout_id(column_width: f32, theme: &MarkdownTheme) -> u64 {
    let mut h = DefaultHasher::new();
    column_width.to_bits().hash(&mut h);
    crate::stamp_cache::hash_debug(&theme.ty, &mut h);
    h.finish()
}

impl State {
    /// Moves the open chat's drawn heights into the kept ones, over what was known before.
    fn leave(&mut self, disclosed: impl Fn(&str) -> bool) {
        let Some(mut open) = self.open.take() else { return };
        open.fold_marks(disclosed);
        if open.drawn.is_empty() {
            return;
        }
        let mut heights = Rc::unwrap_or_clone(open.known.heights);
        heights.extend(open.drawn);
        self.left.retain(|c| c.chat_id != open.chat_id);
        self.left.push_back(LeftChat { chat_id: open.chat_id, layout: open.layout, heights: Rc::new(heights) });
        let mut rows: usize = self.left.iter().map(|c| c.heights.len()).sum();
        while self.left.len() > KEPT_CHATS || rows > KEPT_ROWS {
            let Some(oldest) = self.left.pop_front() else { break };
            rows -= oldest.heights.len();
        }
    }

    fn recall(&mut self, chat_id: &str, layout: u64) -> Known {
        let found = self.left.iter().find(|c| c.chat_id == chat_id && c.layout == layout);
        let Some(heights) = found.map(|c| c.heights.clone()) else { return Known::default() };
        self.versions += 1;
        Known { heights, version: self.versions }
    }
}

impl OpenChat {
    /// Reads every mark's height out of it and forgets the marks. Rows the reader opened
    /// (`disclosed`) are skipped: they come back closed, at another height.
    fn fold_marks(&mut self, disclosed: impl Fn(&str) -> bool) {
        for (key, mark) in self.marks.drain() {
            let [_, _, _, height] = mark.rect.get();
            if height.is_finite() && height > 0.0 && !disclosed(&key) {
                self.drawn.insert(mark.id, height);
            }
        }
    }
}

impl RowHeightRecall {
    /// The heights known for `chat_id` at `layout`. Another chat, or another layout of the same
    /// one, forgets what was drawn at the last and looks its own up.
    fn open(&self, chat_id: &str, layout: u64) -> Known {
        let mut state = self.state.borrow_mut();
        if let Some(open) = state.open.as_ref().filter(|o| o.chat_id == chat_id && o.layout == layout) {
            return open.known.clone();
        }
        match state.open.take_if(|o| o.chat_id == chat_id) {
            Some(mut open) => {
                // The mounted rows keep their handles and write the new height with the next
                // frame; the rest have no height at this layout.
                open.drawn.clear();
                for mark in open.marks.values() {
                    mark.rect.set([f32::NAN; 4]);
                }
                open.known = state.recall(chat_id, layout);
                open.layout = layout;
                state.open = Some(open);
            }
            None => {
                state.leave(|_| false);
                let known = state.recall(chat_id, layout);
                state.open = Some(OpenChat {
                    chat_id: chat_id.to_owned(),
                    layout,
                    known,
                    marks: HashMap::new(),
                    drawn: Heights::new(),
                });
            }
        }
        state.open.as_ref().map(|o| o.known.clone()).unwrap_or_default()
    }

    /// The open chat is closing: keeps its rows' heights, except the ones the reader opened
    /// (`disclosed`), which start closed the next time.
    pub(crate) fn leave(&self, disclosed: impl Fn(&str) -> bool) {
        self.state.borrow_mut().leave(disclosed);
    }

    /// Has Rune write where it draws the settled row `key` into this recall.
    fn mark(&self, key: &str, message: &ChatMessage, row: El) -> El {
        let mut state = self.state.borrow_mut();
        let Some(open) = state.open.as_mut() else { return row };
        if open.marks.len() >= MARKS && !open.marks.contains_key(key) {
            open.fold_marks(|_| false);
        }
        let id = row_id(key, message);
        let mark = open.marks.entry(key.to_owned()).or_insert_with(|| Mark { id, rect: Live::new([f32::NAN; 4]) });
        mark.id = id;
        row.drawn_rect_into(&mark.rect)
    }
}

/// The least a line of prose advances per byte, in em: narrower than text sets, so a guess
/// counts fewer lines than the row has.
const BYTE_EM: f32 = 0.42;
/// A source line's least height in lines: many are blank, joined to the last or a code fence.
const SOURCE_LINE: f32 = 0.5;
/// The tallest guess, in points. A row taller than this fills a scrollport on its own.
const TALLEST_ESTIMATE: f32 = 2_400.0;

/// A settled row's height guessed from its text, for a row never drawn at this layout. It errs
/// short: a short guess mounts a spare row, while a tall one leaves the scrollport uncovered and
/// lays the list out again. `None` for a row that is not mostly text
/// ([`super::ESTIMATED_ROW_HEIGHT`] then stands).
fn estimate(message: &ChatMessage, column_width: f32, theme: &MarkdownTheme) -> Option<f32> {
    if !message.extra.is_empty() || message.attachments.as_ref().is_some_and(|a| !a.is_empty()) {
        return None;
    }
    let font = theme.prose_font();
    let measure = column_width.min(font.size * aiden_markdown::theme::PROSE_MEASURE_EM);
    if !measure.is_finite() || measure <= 0.0 {
        return None;
    }
    let text = message.content.as_str();
    if message.role == ChatRole::User && !extract_leading_text_quotes(text).0.is_empty() {
        return None;
    }
    let wrapped = (text.len() as f32 * BYTE_EM * font.size / measure).ceil();
    let lines = match message.role {
        ChatRole::User => wrapped.min(FOLD_LINES as f32),
        ChatRole::Assistant | ChatRole::System => wrapped.max(text.matches('\n').count() as f32 * SOURCE_LINE),
    };
    Some((lines.max(1.0) * font.line_height).min(TALLEST_ESTIMATE))
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "tests fail loudly")]
mod tests;
