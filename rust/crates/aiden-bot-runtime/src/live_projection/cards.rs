//! Connect cards in an open Bot chat: what each one shows now (`resolveCards`, `refreshConnectCards`).
//!
//! A card's status comes from outside the transcript (an app was set up, access changed, Not now),
//! and reading it can mean reading the config and the keychain. So it is read when the transcript
//! grows and when [`SessionBotLiveProjection::refresh_connect_cards`] says it may have changed,
//! never for a frame that only streams reply text.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError};

use super::{
    BotConnectCardEntry, BotConnectCardStatus, EntryRecord, Feed, LiveTranscriptEntry, ProjectionCore,
    SessionBotLiveProjection, project_bot_transcript_full_arc,
};

/// Each app's status, as read for a transcript of `entries` entries.
#[derive(Default)]
pub(super) struct ResolvedCards {
    entries: usize,
    statuses: HashMap<String, BotConnectCardStatus>,
}

/// When the cards that could not be read are read again.
#[derive(Default)]
pub(super) struct CardRetry {
    waiting: bool,
    tries: u32,
}

/// The longest time between two readings of a card that can't be read.
const LONGEST_RETRY_MS: u64 = 60_000;

fn pending(entry: &LiveTranscriptEntry) -> Option<&BotConnectCardEntry> {
    match entry {
        LiveTranscriptEntry::ConnectCard { card, .. } if card.status == BotConnectCardStatus::Pending => Some(card),
        _ => None,
    }
}

/// Whether any card's status has to be looked up.
pub(super) fn awaited(entries: &[Arc<LiveTranscriptEntry>]) -> bool {
    entries.iter().any(|entry| pending(entry).is_some())
}

impl ProjectionCore {
    /// The transcript a frame carries, with each card's current status.
    pub(super) async fn project_frame(
        self: &Arc<Self>,
        feed: &Arc<Feed>,
        entries: &Arc<Vec<EntryRecord>>,
    ) -> Vec<Arc<LiveTranscriptEntry>> {
        let base_entries = {
            let mut s = feed.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if !s.base_entries_ref.as_ref().is_some_and(|known| Arc::ptr_eq(known, entries)) {
                s.base_entries = project_bot_transcript_full_arc(entries, Some(&mut s.transcript_checkpoint));
                s.base_entries_ref = Some(Arc::clone(entries));
            }
            s.base_entries.clone()
        };
        self.resolve_cards(feed, base_entries).await
    }

    async fn resolve_cards(
        self: &Arc<Self>,
        feed: &Arc<Feed>,
        mut entries: Vec<Arc<LiveTranscriptEntry>>,
    ) -> Vec<Arc<LiveTranscriptEntry>> {
        let Some(lookup) = &self.deps.connect_card_status else { return entries };
        let (mut statuses, shown) = {
            let s = feed.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let known = s.cards.entries == entries.len();
            (if known { s.cards.statuses.clone() } else { HashMap::new() }, s.entries.clone())
        };
        let mut unread = HashMap::new();
        let count = entries.len();
        for (index, entry) in entries.iter_mut().enumerate() {
            let Some(card) = pending(entry) else { continue };
            let status = match statuses.get(&card.plugin_id).or_else(|| unread.get(&card.plugin_id)) {
                Some(status) => *status,
                None => match lookup(feed.bot_id.clone(), card.clone()).await {
                    Ok(status) => {
                        statuses.insert(card.plugin_id.clone(), status);
                        status
                    }
                    // It is asked again soon: an idle chat has no next frame.
                    Err(_) => {
                        unread.insert(card.plugin_id.clone(), card.status);
                        card.status
                    }
                },
            };
            if status == card.status {
                continue;
            }
            let LiveTranscriptEntry::ConnectCard { id, .. } = entry.as_ref() else { continue };
            let next = LiveTranscriptEntry::ConnectCard {
                id: id.clone(),
                card: BotConnectCardEntry { status, ..card.clone() },
            };
            *entry = match shown.get(index) {
                Some(same) if **same == next => Arc::clone(same),
                _ => Arc::new(next),
            };
        }
        feed.inner.lock().unwrap_or_else(PoisonError::into_inner).cards = ResolvedCards { entries: count, statuses };
        self.ask_again(feed, !unread.is_empty());
        entries
    }

    /// Reads the cards again in a while when one could not be read, less and less often.
    fn ask_again(self: &Arc<Self>, feed: &Arc<Feed>, unread: bool) {
        let after = {
            let mut s = feed.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if !unread {
                s.card_retry.tries = 0;
                return;
            }
            if s.ended || std::mem::replace(&mut s.card_retry.waiting, true) {
                return;
            }
            s.card_retry.tries += 1;
            let first = u64::try_from(self.classify_retry_ms).unwrap_or(0);
            first.saturating_mul(1 << s.card_retry.tries.min(16)).min(LONGEST_RETRY_MS)
        };
        let (core, feed) = (Arc::downgrade(self), Arc::downgrade(feed));
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(after)).await;
            let (Some(core), Some(feed)) = (core.upgrade(), feed.upgrade()) else { return };
            feed.inner.lock().unwrap_or_else(PoisonError::into_inner).card_retry.waiting = false;
            core.refresh_cards(&feed).await;
        });
    }

    /// Look every card's status up again, without reading the transcript from disk.
    async fn refresh_cards(self: &Arc<Self>, feed: &Arc<Feed>) {
        let (core, feed_c) = (Arc::clone(self), Arc::clone(feed));
        let done = feed.enqueue(Box::new(move || {
            Box::pin(async move {
                let entries = {
                    let mut s = feed_c.inner.lock().unwrap_or_else(PoisonError::into_inner);
                    if s.ended || !s.projected || !awaited(&s.base_entries) {
                        return;
                    }
                    s.cards = ResolvedCards::default();
                    s.base_entries.clone()
                };
                let resolved = core.resolve_cards(&feed_c, entries).await;
                core.apply_entries(&feed_c, resolved);
            })
        }));
        let _ = done.await;
    }
}

impl SessionBotLiveProjection {
    /// An app was set up, access changed or a card was answered: open chats show their connect
    /// cards' current status. One Bot's, or every Bot's without `bot_id`.
    pub async fn refresh_connect_cards(&self, bot_id: Option<&str>) {
        if self.core.deps.connect_card_status.is_none() {
            return;
        }
        // A chat that is still opening may have read the old status already.
        let opening: Vec<_> = {
            let opening = self.core.opening.lock().unwrap_or_else(PoisonError::into_inner);
            opening
                .iter()
                .filter(|(id, _)| bot_id.is_none_or(|bot| bot == *id))
                .map(|(_, cell)| Arc::clone(cell))
                .collect()
        };
        for cell in opening {
            let _ = cell.opened().await;
        }
        let feeds: Vec<Arc<Feed>> = {
            let feeds = self.core.feeds.lock().unwrap_or_else(PoisonError::into_inner);
            feeds.values().filter(|feed| bot_id.is_none_or(|bot| bot == feed.bot_id)).cloned().collect()
        };
        for feed in feeds {
            self.core.refresh_cards(&feed).await;
        }
    }
}
