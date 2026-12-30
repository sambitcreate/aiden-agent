//! What the Bot lists of phones and paired computers show live: who waits for the person, whose last
//! turn failed, and the newest reply with its line (`createCliBotSignals`,
//! packages/cli/src/remote-bots.ts:58-137).

use aiden_bot_runtime::live_projection::{
    BotLiveSessionState, LiveConversationPort, SessionBotLiveProjection, SessionLiveProjectionDeps,
    create_session_live_projection,
};
use aiden_remote_host::host_feed::{BotLiveSignals, HostFeedBotSignalsCache};
use aiden_remote_server::bots::session::{ApprovalsPort, Subscription};

use super::super::*;

type Changed = Arc<dyn Fn() + Send + Sync>;

/// One view of the Bots, which lasts as long as the Remote service it is for.
pub(in crate::serve_startup) struct CliBotSignals {
    live: SessionBotLiveProjection,
    /// The host feed's rows, read again only after a Bot changed.
    pub(in crate::serve_startup) rows: HostFeedBotSignalsCache,
    changed: Mutex<Option<Changed>>,
    follows: Mutex<Vec<Subscription>>,
}

impl CliBotSignals {
    pub(in crate::serve_startup) fn new(bots: &Arc<CliBots>) -> Arc<Self> {
        let service = &bots.bot_service;
        let (talking, states, quiet) = (service.clone(), service.clone(), service.clone());
        let (approvals, clock) = (bots.approvals.clone(), Arc::clone(&bots.clock));
        let signals = Arc::new_cyclic(|signals: &std::sync::Weak<Self>| {
            let settled = signals.clone();
            let live = create_session_live_projection(SessionLiveProjectionDeps {
                conversation: Arc::new(move |bot_id: String| {
                    let service = talking.clone();
                    Box::pin(async move {
                        let conversation = service.conversation(&bot_id).await?;
                        Ok(Arc::new(conversation) as Arc<dyn LiveConversationPort>)
                    })
                }),
                state: Arc::new(move |bot_id: String| {
                    let service = states.clone();
                    Box::pin(async move { service.state(&bot_id).await.map(BotLiveSessionState::from) })
                }),
                quiet_inputs: Arc::new(move |bot_id: String, ids: Vec<String>| {
                    let service = quiet.clone();
                    Box::pin(async move {
                        service.quiet_submissions(&bot_id, &ids).await.map_err(|failure| failure.message)
                    })
                }),
                approval_pending: Some(Arc::new(move |bot_id| !approvals.pending(Some(bot_id)).is_empty())),
                now: Some(Arc::new(move || clock.now_ms())),
                // A run ended: its reply, or why it failed, can be read now.
                on_run_settled: Some(Arc::new(move |bot_id: String, _| {
                    if let Some(signals) = settled.upgrade() {
                        signals.bot_changed(&bot_id);
                    }
                })),
                on_error: Some(Arc::new(|bot_id, error| {
                    eprintln!(
                        "aiden: Bot {bot_id} row: {}",
                        aiden_shared::redaction::redact_diagnostic_text(&error.to_string())
                    )
                })),
                question: None,
                handoff: None,
                access_request: None,
                plan: None,
                issue_pending: None,
                run_starts: None,
                connect_card_status: None,
                schedule: None,
                max_pending: None,
                max_pending_bytes: None,
                coalesce_window_ms: None,
                classify_retry_ms: None,
                new_epoch: None,
            });
            let read = live.clone();
            let rows = HostFeedBotSignalsCache::new(
                Arc::new(move |bot_id: &str| {
                    let (live, bot_id) = (read.clone(), bot_id.to_owned());
                    Box::pin(async move {
                        let row = live.summary(&bot_id).await.map_err(HostError::msg)?;
                        Ok(Some(BotLiveSignals {
                            state_kind: row.state.kind_str().to_owned(),
                            needs_you: row.needs_you,
                            last_reply_at: row.last_reply_at.map(|at| at as f64),
                            preview: row.preview,
                        }))
                    })
                }),
                None,
            );
            Self { live, rows, changed: Mutex::default(), follows: Mutex::default() }
        });
        // A turn started or ended, or a pause: a running Bot is followed to its end.
        let (states, asks) = (Arc::downgrade(&signals), Arc::downgrade(&signals));
        let follows = vec![
            bots.host.on_state(Arc::new(move |bot_id, state| {
                if let Some(signals) = states.upgrade() {
                    signals.live.notify_state(bot_id, state.clone().into());
                    signals.bot_changed(bot_id);
                }
            })),
            ApprovalsPort::on_change(
                &bots.approvals,
                Arc::new(move |bot_id: &str| {
                    if let Some(signals) = asks.upgrade() {
                        signals.bot_changed(bot_id);
                    }
                }),
            ),
        ];
        *signals.follows.lock().unwrap_or_else(PoisonError::into_inner) = follows;
        signals
    }

    /// Calls `changed` whenever a Bot's row may read differently.
    pub(in crate::serve_startup) fn on_change(&self, changed: impl Fn() + Send + Sync + 'static) {
        *self.changed.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(changed));
    }

    fn bot_changed(&self, bot_id: &str) {
        self.rows.invalidate(Some(bot_id));
        let changed = self.changed.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(changed) = changed {
            changed();
        }
    }

    /// The Bots among `bot_ids` that wait for the person. One that can't be read hides no other.
    pub(in crate::serve_startup) async fn needs_you(&self, bot_ids: Vec<String>) -> HashSet<String> {
        let mut waiting = HashSet::new();
        for bot_id in bot_ids {
            if self.live.needs_you(&bot_id).await.unwrap_or(false) {
                waiting.insert(bot_id);
            }
        }
        waiting
    }

    /// When each Bot was last active, and how its last turn ended.
    pub(in crate::serve_startup) async fn recency(
        &self,
        bot_ids: Vec<String>,
    ) -> HostResult<HashMap<String, BotRecency>> {
        let mut recent = HashMap::new();
        for bot_id in bot_ids {
            let row = self.live.summary(&bot_id).await.ok();
            let ended = row.as_ref().and_then(|row| row.last_turn_end.as_ref());
            let last_turn_end =
                ended.map(serde_json::to_value).transpose().map_err(|e| HostError::msg(e.to_string()))?;
            let recency = BotRecency {
                last_active_at: row.as_ref().and_then(|row| row.updated_at).map(|at| at as f64),
                last_turn_end: last_turn_end.as_ref().map(serde_to_aiden_json),
            };
            recent.insert(bot_id, recency);
        }
        Ok(recent)
    }

    pub(in crate::serve_startup) async fn close(&self) {
        let follows = std::mem::take(&mut *self.follows.lock().unwrap_or_else(PoisonError::into_inner));
        follows.into_iter().for_each(Subscription::call);
        drop(self.changed.lock().unwrap_or_else(PoisonError::into_inner).take());
        self.live.close(None).await;
    }
}
