//! Find in chat (`⌘F`, `renderer/components/chat-find-bar.tsx`): floating search bar over the
//! transcript's top right, case-insensitive Unicode match highlighting over rendered Rune text
//! (`El::highlight_texts`), `Enter`/`Shift+Enter` (and `⌘G`/`⇧⌘G`) stepping with scroll-to-match,
//! and `Escape` returning focus without scrolling.

use std::cell::Cell;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_transcript_core::chat_find::{CHAT_FIND_MATCH_LIMIT, chat_find_status, find_text_matches};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::{Pal, to_shadow};
use aiden_ui::typo::Type;
use rune::{Align, El, Key, LiveRegion, TextEdit, TextHighlight, Tx, row, text, text_input};

use crate::host::TranscriptHost;
use crate::list::SCROLL_KEY;

/// The find bar's root key (`role="search"`).
pub const CHAT_FIND_BAR_KEY: &str = "chat-find-bar";
/// The search input's key (`role="searchbox"`).
pub const CHAT_FIND_INPUT_KEY: &str = "chat-find-input";
/// The match-count status key (`role="status"`).
pub const CHAT_FIND_STATUS_KEY: &str = "chat-find-status";
/// Previous match button key.
pub const CHAT_FIND_PREV_KEY: &str = "chat-find-prev";
/// Next match button key.
pub const CHAT_FIND_NEXT_KEY: &str = "chat-find-next";
/// Close find button key.
pub const CHAT_FIND_CLOSE_KEY: &str = "chat-find-close";

/// `REFRESH_DELAY_MS`: at most one rescan of the transcript per this many ms while it changes
/// under an open bar, so a reply streaming every frame doesn't rebuild every row every frame.
pub const CHAT_FIND_REFRESH_DELAY_MS: f64 = 120.0;

/// One row's slice of the flat match list `[start, start + count)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowMatches {
    pub row_key: String,
    pub start: usize,
    pub count: usize,
}

/// Live Find-in-chat state owned by [`crate::TranscriptUi`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChatFindUi {
    pub open: bool,
    pub request: u64,
    pub query: TextEdit,
    pub query_focused: bool,
    pub current: usize,
    pub total: usize,
    pub rows: Vec<RowMatches>,
    /// Key of the element that had focus when `⌘F` opened the bar, restored on `Escape`.
    pub return_focus: Option<String>,
    /// Set when the current match should be revealed/centered on the next frame.
    pub pending_scroll: bool,
    /// Whether the most recent Find scan/step targeted Cards mode (`TURN_DECK_STAGE_KEY`).
    pub cards_mode: bool,
    /// Host time (ms) of the last rescan [`crate::sync`] ran, for [`CHAT_FIND_REFRESH_DELAY_MS`].
    pub last_refresh_ms: Option<f64>,
    /// Fingerprint of the transcript and query at the last scan: [`crate::sync`] rescans only
    /// when this changes, mirroring React's `MutationObserver` + 120 ms throttle.
    pub last_fingerprint: Option<u64>,
    /// Number of scans completed while open (observability for tests).
    pub scan_count: usize,
    /// Number of full message-walking fingerprints computed while open (observability for tests).
    pub full_fingerprint_count: usize,
    /// What the last scan counted in each settled row, so the next one builds only what changed.
    pub scan_cache: crate::find_scan::FindScanCache,
}

impl ChatFindUi {
    /// Opens (or re-focuses) the find bar, recording the currently focused element for `Escape`.
    pub fn open(&mut self, tx: &mut Tx) {
        if let Some(focused) = tx.focused()
            && !is_find_bar_key(focused)
        {
            self.return_focus = Some(focused.to_owned());
        }
        self.open = true;
        self.request = self.request.saturating_add(1);
        tx.focus(CHAT_FIND_INPUT_KEY, false);
        tx.select_all_text(CHAT_FIND_INPUT_KEY);
    }

    /// Closes the find bar and returns focus to the opener without scrolling the transcript.
    pub fn close(&mut self, tx: &mut Tx) {
        let target = self.return_focus.take();
        let ring = tx.focus_visible();
        self.open = false;
        self.query = TextEdit::default();
        self.query_focused = false;
        self.current = 0;
        self.total = 0;
        self.rows.clear();
        self.pending_scroll = false;
        self.cards_mode = false;
        self.last_refresh_ms = None;
        self.last_fingerprint = None;
        self.scan_count = 0;
        self.full_fingerprint_count = 0;
        self.scan_cache = crate::find_scan::FindScanCache::default();
        if let Some(target) = target {
            tx.return_focus(target, ring);
        }
    }

    /// Moves the active match forward (`1`) or backward (`-1`), wrapping around.
    pub fn step(&mut self, direction: isize, tx: &mut Tx) {
        if self.total == 0 {
            return;
        }
        let len = self.total as isize;
        let next = ((self.current as isize + direction).rem_euclid(len)) as usize;
        self.current = next;
        self.scroll_to_current(tx);
    }

    /// Updates the row match table from a fresh scan. When `reveal` is true (a new query), jumps
    /// to match 0 and scrolls it into view; otherwise keeps the current index clamped.
    pub fn update_matches(&mut self, rows: Vec<RowMatches>, total: usize, reveal: bool, tx: Option<&mut Tx>) {
        self.rows = rows;
        self.total = total;
        if reveal {
            self.current = 0;
            if let Some(tx) = tx {
                self.scroll_to_current(tx);
            } else {
                self.pending_scroll = total > 0;
            }
        } else {
            self.current = self.current.min(total.saturating_sub(1));
        }
    }

    /// Scrolls the transcript to center the active match's `TextHighlight`.
    pub fn scroll_to_current(&mut self, tx: &mut Tx) {
        self.pending_scroll = false;
        if self.total == 0 {
            return;
        }
        if let Some(row) = self.rows.iter().find(|r| self.current >= r.start && self.current < r.start + r.count) {
            if self.cards_mode {
                tx.scroll_center_in_instant(crate::turn_deck::TURN_DECK_STAGE_KEY, match_highlight_key(self.current));
            } else {
                // Only rows near the viewport are mounted: the row mounts first, then its match, which
                // sits at any depth inside it, is centred. Both jump, as `revealMatch` does.
                tx.scroll_center_in_instant(SCROLL_KEY, row.row_key.clone());
                tx.scroll_center_in_instant(SCROLL_KEY, match_highlight_key(self.current));
            }
        }
    }

    /// Row key owning the currently active match, if any.
    #[must_use]
    pub fn active_row_key(&self) -> Option<&str> {
        if self.total == 0 {
            return None;
        }
        self.rows
            .iter()
            .find(|r| self.current >= r.start && self.current < r.start + r.count)
            .map(|r| r.row_key.as_str())
    }

    /// The starting global match index for `row_key`, if it has matches.
    #[must_use]
    pub fn row_start(&self, row_key: &str) -> Option<usize> {
        self.rows.iter().find(|r| r.row_key == row_key && r.count > 0).map(|r| r.start)
    }

    /// Status text shown beside the search box (`""` for a blank query).
    #[must_use]
    pub fn status_text(&self) -> String {
        if self.query.text.trim().is_empty() {
            String::new()
        } else {
            chat_find_status(self.total, self.current, CHAT_FIND_MATCH_LIMIT)
        }
    }
}

/// Key attached to match `index`'s `TextHighlight` so `Tx::scroll_center_in` can target it.
#[must_use]
pub fn match_highlight_key(index: usize) -> String {
    format!("find-m-{index}")
}

fn is_find_bar_key(focused: &str) -> bool {
    let leaf = focused.rsplit('/').next().unwrap_or(focused);
    matches!(
        leaf,
        CHAT_FIND_BAR_KEY | CHAT_FIND_INPUT_KEY | CHAT_FIND_PREV_KEY | CHAT_FIND_NEXT_KEY | CHAT_FIND_CLOSE_KEY
    )
}

/// Paints Find-in-chat's matches over the visible content of one transcript row, numbering them
/// from the row's first match, and counts them as it goes.
///
/// React's `findChatMatches` walks the transcript DOM and skips text under `[hidden]`,
/// `[aria-hidden='true']` or the bar's own `data-chat-find-skip`. `El::highlight_texts` visits
/// whatever subtree it is given, so a row is painted piece by piece here instead of whole: each
/// visible piece is passed in, while decorations a reader can't hear — a turn footer, a skill
/// chip, the reasoning line, a shimmer's duplicate copy — are attached without being painted.
pub struct FindPaint<'a> {
    query: &'a str,
    pal: &'a Pal,
    /// The global index painted as the solid current match.
    active: usize,
    /// The global index the next match takes.
    cursor: Cell<usize>,
}

impl<'a> FindPaint<'a> {
    /// A painter whose first match takes `start`, or `None` for a blank query.
    pub fn row(query: &'a str, pal: &'a Pal, start: usize, active: usize) -> Option<Self> {
        (!query.trim().is_empty()).then_some(Self { query, pal, active, cursor: Cell::new(start) })
    }

    /// Paints every match in one visible subtree, in reading order.
    pub fn paint(&self, el: El) -> El {
        let query = self.query;
        let pal = self.pal;
        let active = self.active;
        let cursor = &self.cursor;
        el.highlight_texts(move |s| {
            let remaining = CHAT_FIND_MATCH_LIMIT.saturating_sub(cursor.get());
            if remaining == 0 {
                return Vec::new();
            }
            let ranges = find_text_matches(s, query, remaining);
            let warning = pal.support[2];
            let match_bg = warning.fill.alpha(warning.fill.a * 0.28);
            let mut out = Vec::with_capacity(ranges.len());
            for range in ranges {
                let idx = cursor.get();
                cursor.set(idx + 1);
                let mut hl = if idx == active {
                    TextHighlight::new(range, warning.fill).color(warning.foreground)
                } else {
                    TextHighlight::new(range, match_bg)
                };
                hl = hl.radius(0.0).pad(0.0).vpad(0.0).key(match_highlight_key(idx));
                out.push(hl);
            }
            out
        })
    }

    /// The global index the row's next match takes (its start plus its matches so far).
    #[must_use]
    pub fn next_match(&self) -> usize {
        self.cursor.get()
    }
}

/// [`FindPaint::paint`] when a row painter is in hand, else `el` unchanged.
pub fn painted(find: Option<&FindPaint<'_>>, el: El) -> El {
    match find {
        Some(find) => find.paint(el),
        None => el,
    }
}

fn step_host<H: TranscriptHost + 'static>(h: &mut H, dir: isize, tx: &mut Tx) {
    let cards_mode = h.chat_view_style() == aiden_theme::ChatViewStyle::Cards;
    h.transcript_ui_mut().find.cards_mode = cards_mode;
    if cards_mode {
        let find = &mut h.transcript_ui_mut().find;
        if find.total == 0 {
            return;
        }
        let len = find.total as isize;
        find.current = ((find.current as isize + dir).rem_euclid(len)) as usize;
        sync_turn_deck_to_active_match(h, Some(tx));
    } else {
        h.transcript_ui_mut().find.step(dir, tx);
    }
}

/// Applies a fresh Find scan to `ChatFindUi`, switching `TurnDeck` to the owning card before
/// revealing the active match inside `TURN_DECK_STAGE_KEY` when in Cards mode (`#1128`).
pub(crate) fn apply_find_matches<H: TranscriptHost + 'static>(
    host: &mut H,
    rows: Vec<RowMatches>,
    total: usize,
    reveal: bool,
    fp: u64,
    now: f64,
    tx: Option<&mut Tx>,
) {
    let cards_mode = host.chat_view_style() == aiden_theme::ChatViewStyle::Cards;
    let find = &mut host.transcript_ui_mut().find;
    find.cards_mode = cards_mode;
    find.last_fingerprint = Some(fp);
    find.last_refresh_ms = if reveal { None } else { Some(now) };
    find.scan_count = find.scan_count.saturating_add(1);
    if cards_mode && reveal {
        find.rows = rows;
        find.total = total;
        find.current = 0;
        sync_turn_deck_to_active_match(host, tx);
    } else {
        find.update_matches(rows, total, reveal, tx);
    }
}

/// Keeps `TurnDeck` focused on the card owning the active Find match and scrolls
/// `TURN_DECK_STAGE_KEY` to center the match when `ChatViewStyle::Cards` is active (`#1128`).
pub(crate) fn sync_turn_deck_to_active_match<H: TranscriptHost + 'static>(h: &mut H, tx: Option<&mut Tx>) {
    if h.chat_view_style() != aiden_theme::ChatViewStyle::Cards {
        return;
    }
    if let Some(row_key) = h.transcript_ui().find.active_row_key().map(str::to_owned) {
        let cards = crate::turn_deck::cards_for_host(h);
        if let Some(card_idx) = crate::turn_deck::card_index_for_row_key(&cards, &h.transcript().messages, &row_key) {
            h.transcript_ui_mut().turn_deck.jump_to_cards(card_idx, &cards, false);
        }
    }
    let find = &mut h.transcript_ui_mut().find;
    find.cards_mode = true;
    if let Some(tx) = tx {
        find.scroll_to_current(tx);
    } else if find.total > 0 {
        find.pending_scroll = true;
    }
}

/// The conversation a find bar searches: where its state is, and what a new query or a step does
/// there.
pub trait FindBarPort<S>: 'static {
    fn find(state: &mut S) -> &mut ChatFindUi;
    /// The words changed: the matches are counted again, and the first one is shown.
    fn query_changed(state: &mut S, tx: &mut Tx);
    /// The next match (`1`) or the previous one (`-1`), wrapping around.
    fn step(state: &mut S, direction: isize, tx: &mut Tx);
}

/// A workspace chat's transcript.
struct TranscriptFind;

impl<H: TranscriptHost + 'static> FindBarPort<H> for TranscriptFind {
    fn find(host: &mut H) -> &mut ChatFindUi {
        &mut host.transcript_ui_mut().find
    }
    fn query_changed(host: &mut H, tx: &mut Tx) {
        crate::find_scan::refresh_find_matches(host, true, Some(tx));
    }
    fn step(host: &mut H, direction: isize, tx: &mut Tx) {
        step_host(host, direction, tx);
    }
}

/// The find bar over a workspace chat's transcript, while it is open.
pub fn view<H: TranscriptHost + 'static>(host: &H, p: &Pal, t: &Type) -> Option<El> {
    bar::<H, TranscriptFind>(&host.transcript_ui().find, p, t)
}

/// Renders the floating `ChatFindBar` (`role="search"`), matching `renderer/components/chat-find-bar.tsx`.
pub fn bar<S: 'static, P: FindBarPort<S>>(find: &ChatFindUi, p: &Pal, t: &Type) -> Option<El> {
    if !find.open {
        return None;
    }
    let status = find.status_text();
    let disabled = find.total == 0;
    let input = text_input(&find.query, t.regular)
        .key(CHAT_FIND_INPUT_KEY)
        .role("searchbox")
        .label("Find in chat")
        .single_line()
        .placeholder("Find in chat", p.text3)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .w(192.0)
        .h(28.0)
        .px(10.0)
        .py(((28.0 - t.regular.line_height) / 2.0).max(0.0))
        .radius(RADII.control)
        .fill(if find.query_focused { p.control } else { p.input })
        .border(1.0, p.border_field)
        .on_focus_change(|s: &mut S, on, _| {
            P::find(s).query_focused = on;
        })
        .on_edit(|s: &mut S| &mut P::find(s).query)
        .on_input_change(|s: &mut S, tx: &mut Tx| {
            P::query_changed(s, tx);
        })
        .on_input_key(|s: &mut S, ev, tx| {
            if ev.key == Key::Escape {
                P::find(s).close(tx);
                return true;
            }
            if ev.key == Key::Enter {
                let dir = if ev.mods.shift { -1 } else { 1 };
                P::step(s, dir, tx);
                return true;
            }
            let is_g = matches!(ev.key, Key::Command('g' | 'G'))
                || matches!(&ev.key, Key::Text(s) if s.eq_ignore_ascii_case("g"));
            if is_g && (ev.mods.cmd || ev.mods.ctrl) && !ev.mods.alt {
                let dir = if ev.mods.shift { -1 } else { 1 };
                P::step(s, dir, tx);
                return true;
            }
            false
        });

    let status_el = text(status)
        .key(CHAT_FIND_STATUS_KEY)
        .role("status")
        .live_region(LiveRegion::Polite)
        .font(t.small)
        .color(p.text2)
        .align(Align::Center)
        .min_w(64.0)
        .px(4.0);

    let prev = Button::<S>::new(CHAT_FIND_PREV_KEY, "Previous match")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::CHEVRON_UP)
        .icon_only()
        .disabled(disabled)
        .on_press(|s: &mut S, tx| P::step(s, -1, tx))
        .build(p, t);

    let next = Button::<S>::new(CHAT_FIND_NEXT_KEY, "Next match")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::CHEVRON_DOWN)
        .icon_only()
        .disabled(disabled)
        .on_press(|s: &mut S, tx| P::step(s, 1, tx))
        .build(p, t);

    let close = Button::<S>::new(CHAT_FIND_CLOSE_KEY, "Close find")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&lucide::X)
        .icon_only()
        .on_press(|s: &mut S, tx| P::find(s).close(tx))
        .build(p, t);

    let mut bar = row()
        .key(CHAT_FIND_BAR_KEY)
        .role("search")
        .label("Find in chat")
        .items_center()
        .gap(4.0)
        .radius(RADII.card)
        .fill(p.popover)
        .padding(4.0)
        .on_key(|s: &mut S, ev, tx| {
            if ev.key == Key::Escape {
                P::find(s).close(tx);
                return true;
            }
            false
        })
        .child(input)
        .child(status_el)
        .child(prev)
        .child(next)
        .child(close);
    for s in p.elevation.popover {
        bar = bar.box_shadow(to_shadow(s));
    }
    Some(bar)
}
