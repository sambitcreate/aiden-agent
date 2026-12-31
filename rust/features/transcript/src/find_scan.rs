//! The Find-in-chat scan: which rows of the whole transcript hold how many matches.
//!
//! A row is counted by building it with a painter, so only the text a reader can see is counted,
//! exactly as the frame paints it. That is work, so a settled row keeps its count under a stamp
//! of all it was built from (`settled_row_stamp`) and is built again only when the stamp or the
//! query changes: a reply that streams below 2,000 messages rebuilds its own row and the slots
//! after it, not the messages above.

use std::collections::HashMap;

use aiden_theme::ChatViewStyle;
use aiden_transcript_core::chat_find::CHAT_FIND_MATCH_LIMIT;

use crate::chat_find_bar::{FindPaint, RowMatches, apply_find_matches, painted};
use crate::host::TranscriptHost;
use crate::list::{EMPTY_STATE_SLOT_KEY, RowSlot, TailSlot, live_row, resolved_live_timeline, settled_row, tail_slot};
use crate::stamp_cache::{self, TimelineRowCtx};

/// The counts of the last scan's settled rows, for one query.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FindScanCache {
    query: String,
    /// Row key to the stamp the row was built under and its matches.
    rows: HashMap<String, (u64, usize)>,
    /// Rows and cards built to be counted since the bar opened (observability for tests).
    pub built_rows: usize,
}

/// Counts the rows of one scan from its first match on.
struct Scan<'a> {
    query: &'a str,
    pal: &'a aiden_ui::pal::Pal,
    last: FindScanCache,
    kept: HashMap<String, (u64, usize)>,
    rows: Vec<RowMatches>,
    total: usize,
}

impl Scan<'_> {
    fn full(&self) -> bool {
        self.total >= CHAT_FIND_MATCH_LIMIT
    }

    /// Counts the row `key`: from the last scan while `stamp` holds, else by building it.
    fn row(&mut self, key: &str, stamp: Option<u64>, build: impl FnOnce(Option<&FindPaint<'_>>)) {
        let room = CHAT_FIND_MATCH_LIMIT.saturating_sub(self.total);
        let known = stamp.and_then(|stamp| self.last.rows.get(key).filter(|(at, _)| *at == stamp)).map(|(_, n)| *n);
        let count = known.unwrap_or_else(|| {
            let painter = FindPaint::row(self.query, self.pal, self.total, 0);
            build(painter.as_ref());
            self.last.built_rows = self.last.built_rows.saturating_add(1);
            painter.as_ref().map_or(0, |p| p.next_match() - self.total)
        });
        // A count that reached the limit may be cut short, so it is not the row's own.
        if let Some(stamp) = stamp.filter(|_| known.is_some() || count < room) {
            self.kept.insert(key.to_owned(), (stamp, count));
        }
        let count = count.min(room);
        if count > 0 {
            self.rows.push(RowMatches { row_key: key.to_owned(), start: self.total, count });
            self.total += count;
        }
    }
}

/// Re-scans rendered transcript rows for Find-in-chat matches (`findChatMatches`).
pub fn refresh_find_matches<H: TranscriptHost + 'static>(host: &mut H, reveal: bool, tx: Option<&mut rune::Tx>) {
    refresh_find_matches_with_fp(host, reveal, tx, None);
}

pub(crate) fn refresh_find_matches_with_fp<H: TranscriptHost + 'static>(
    host: &mut H,
    reveal: bool,
    tx: Option<&mut rune::Tx>,
    precomputed_fp: Option<u64>,
) {
    if !host.transcript_ui().find.open {
        return;
    }
    let now = host.now_ms();
    let (plan, _) =
        stamp_cache::plan_rows_cached(host.transcript(), resolved_live_timeline(host), host.transcript_ui());
    let fp = match precomputed_fp {
        Some(fp) => fp,
        None => {
            let (fp, ran_full) =
                stamp_cache::find_fingerprint(host, host.transcript(), resolved_live_timeline(host), &plan);
            if ran_full {
                let find = &mut host.transcript_ui_mut().find;
                find.full_fingerprint_count = find.full_fingerprint_count.saturating_add(1);
            }
            fp
        }
    };
    let query = host.transcript_ui().find.query.text.clone();
    if query.trim().is_empty() {
        let find = &mut host.transcript_ui_mut().find;
        find.last_fingerprint = Some(fp);
        find.last_refresh_ms = if reveal { None } else { Some(now) };
        find.scan_count = find.scan_count.saturating_add(1);
        find.update_matches(Vec::new(), 0, reveal, tx);
        return;
    }
    let mut last = std::mem::take(&mut host.transcript_ui_mut().find.scan_cache);
    if last.query != query {
        last.rows.clear();
    }
    let host_ref: &H = host;
    let theme = host_ref.markdown_theme().searched(true);
    let ctx = TimelineRowCtx::for_find(host_ref, &theme);
    let live_tl = resolved_live_timeline(host_ref);
    let mut scan = Scan { query: &query, pal: &theme.pal, last, kept: HashMap::new(), rows: Vec::new(), total: 0 };
    let cards_mode = host_ref.chat_view_style() == ChatViewStyle::Cards && !plan.rows.is_empty();
    if cards_mode {
        let cards = crate::turn_deck::cards_for_host(host_ref);
        for card in &cards {
            if scan.full() {
                break;
            }
            let stamp = crate::turn_deck::find_card_stamp(host_ref, &ctx, &plan, card, cards.len());
            scan.row(&card.id, stamp, |find| {
                crate::turn_deck::scan_card_for_find(host_ref, &plan, card, cards.len(), &theme, find);
            });
        }
    } else if plan.rows.is_empty() {
        if let Some(empty) = host_ref.empty_state_slot() {
            scan.row(EMPTY_STATE_SLOT_KEY, None, |find| drop(painted(find, empty)));
        }
    } else {
        for slot in &plan.rows {
            if scan.full() {
                break;
            }
            match slot {
                RowSlot::Message { index, key } => {
                    let stamp = stamp_cache::settled_row_stamp(host_ref, &ctx, &plan, *index, key);
                    scan.row(key, stamp, |find| {
                        drop(settled_row(host_ref, &plan, *index, key, &theme, find, ctx.summary_first_user()));
                    });
                }
                RowSlot::Live { key } => {
                    scan.row(key, None, |find| drop(live_row(host_ref, &plan, key, live_tl, &theme, find)));
                }
            }
        }
    }
    // `MessageList`'s tail sits inside the same `[data-scroll-content]` React walks.
    // In Cards mode, tail slots are already scanned inside the latest card above.
    if !cards_mode {
        for slot in TailSlot::ALL {
            if scan.full() {
                break;
            }
            scan.row(slot.key(), None, |find| drop(tail_slot(host_ref, &plan, live_tl, &theme, slot, find)));
        }
    }
    let Scan { last, kept, rows, total, .. } = scan;
    host.transcript_ui_mut().find.scan_cache = FindScanCache { query, rows: kept, built_rows: last.built_rows };
    apply_find_matches(host, rows, total, reveal, fp, now, tx);
}
