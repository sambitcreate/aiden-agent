//! `renderer/lib/context-pressure-feed.ts`: decides which ambient context-pressure readings may
//! reach the composer meter.
//!
//! The pane stays mounted across chat navigation, and a live generation pushes the harness's
//! authoritative in-turn projection. Ambient reads that resolve after either of those changes
//! are stale and dropped, as are debounced draft refreshes queued before them. The feed keeps
//! the composer's current draft so every ambient refresh prices what the next send carries.
//!
//! The feed is sans-IO: every method returns [`FeedEffect`]s. The host runs each
//! [`FeedEffect::Fetch`] and hands the result back through [`ContextPressureFeed::resolved`],
//! and arms one draft timer, calling [`ContextPressureFeed::draft_timer_fired`] when it ends.

/// Default debounce for composer typing.
pub const CONTEXT_PRESSURE_DRAFT_DELAY_MS: u64 = 500;

/// Identifies one fetch so its result can be matched to the read that asked for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchTicket {
    kind: TicketKind,
    chat_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TicketKind {
    /// The meter reading; `history` is set when it also stands for the draft-free history.
    Meter { request: u64, history: Option<u64> },
    /// The draft-free history read alongside a drafted meter reading.
    History { request: u64 },
}

/// What the host must do.
#[derive(Debug, Clone, PartialEq)]
pub enum FeedEffect<D, P> {
    /// Ask main for the chat's next-request projection priced with `draft`.
    Fetch {
        /// Pass back to [`ContextPressureFeed::resolved`].
        ticket: FetchTicket,
        /// The chat.
        chat_id: String,
        /// The composer draft to price, if any.
        draft: Option<D>,
    },
    /// Render a reading; `None` is the quiet "unknown" meter.
    Publish(Option<P>),
    /// The shown chat's draft-free reading.
    PublishHistory(Option<P>, Option<String>),
    /// Arm (or re-arm) the draft timer.
    ScheduleDraftRefresh {
        /// Delay in ms.
        delay_ms: u64,
    },
    /// Disarm the draft timer.
    CancelDraftRefresh,
}

/// The feed state machine.
#[derive(Debug, Clone)]
pub struct ContextPressureFeed<D> {
    chat_id: Option<String>,
    request: u64,
    history_request: u64,
    live: bool,
    draft_timer: bool,
    draft: Option<D>,
    scope: Option<String>,
    draft_delay_ms: u64,
    publishes_history: bool,
}

impl<D: Clone> ContextPressureFeed<D> {
    /// A feed; `publishes_history` enables the draft-free history reading.
    pub fn new(publishes_history: bool) -> Self {
        Self::with_delay(publishes_history, CONTEXT_PRESSURE_DRAFT_DELAY_MS)
    }

    /// A feed with a custom draft debounce.
    pub fn with_delay(publishes_history: bool, draft_delay_ms: u64) -> Self {
        Self {
            chat_id: None,
            request: 0,
            history_request: 0,
            live: false,
            draft_timer: false,
            draft: None,
            scope: None,
            draft_delay_ms,
            publishes_history,
        }
    }

    /// Whether the draft timer is armed.
    pub fn draft_refresh_pending(&self) -> bool {
        self.draft_timer
    }

    /// Show a chat (or none, for an unsaved draft chat); clears the old reading. The workspace
    /// scope is kept as the baseline across chats.
    pub fn show_chat<P: Clone>(&mut self, chat_id: Option<&str>) -> Vec<FeedEffect<D, P>> {
        if chat_id == self.chat_id.as_deref() {
            return Vec::new();
        }
        self.chat_id = chat_id.map(str::to_owned);
        self.draft = None;
        let mut effects = self.invalidate();
        effects.extend(self.publish_both(None));
        effects
    }

    /// The pane's workspace scope changed: clear the reading at once.
    pub fn set_scope<P: Clone>(&mut self, scope: &str) -> Vec<FeedEffect<D, P>> {
        let previous = self.scope.replace(scope.to_owned());
        match previous {
            Some(previous) if previous != scope => {
                let mut effects = self.invalidate();
                effects.extend(self.publish_both(None));
                effects
            }
            _ => Vec::new(),
        }
    }

    /// While live, only pushed readings reach the meter.
    pub fn set_live<P: Clone>(&mut self, live: bool) -> Vec<FeedEffect<D, P>> {
        self.live = live;
        if live { self.invalidate() } else { Vec::new() }
    }

    /// Ambient refresh priced with the current draft, plus the draft-free history.
    pub fn refresh<P: Clone>(&mut self) -> Vec<FeedEffect<D, P>> {
        self.read(true)
    }

    fn read<P: Clone>(&mut self, with_history: bool) -> Vec<FeedEffect<D, P>> {
        let Some(chat_id) = self.chat_id.clone() else {
            return Vec::new();
        };
        if self.live {
            return Vec::new();
        }
        let draft = self.draft.clone();
        self.request += 1;
        let history = if draft.is_none() {
            self.history_request += 1;
            Some(self.history_request)
        } else {
            None
        };
        let mut effects = vec![FeedEffect::Fetch {
            ticket: FetchTicket {
                kind: TicketKind::Meter { request: self.request, history },
                chat_id: chat_id.clone(),
            },
            chat_id: chat_id.clone(),
            draft: draft.clone(),
        }];
        if with_history && draft.is_some() && self.publishes_history {
            self.history_request += 1;
            effects.push(FeedEffect::Fetch {
                ticket: FetchTicket {
                    kind: TicketKind::History { request: self.history_request },
                    chat_id: chat_id.clone(),
                },
                chat_id,
                draft: None,
            });
        }
        effects
    }

    /// A fetch finished. `Err` keeps the last good reading.
    pub fn resolved<P: Clone, E>(
        &mut self,
        ticket: &FetchTicket,
        result: Result<Option<P>, E>,
    ) -> Vec<FeedEffect<D, P>> {
        let Ok(pressure) = result else {
            return Vec::new();
        };
        let current = !self.live && self.chat_id.as_deref() == Some(ticket.chat_id.as_str());
        let mut effects = Vec::new();
        match ticket.kind {
            TicketKind::Meter { request, history } => {
                if request == self.request && current {
                    effects.push(FeedEffect::Publish(pressure.clone()));
                    if self.publishes_history && history == Some(self.history_request) {
                        effects.push(FeedEffect::PublishHistory(pressure, self.chat_id.clone()));
                    }
                }
            }
            TicketKind::History { request } => {
                if request == self.history_request && current && self.publishes_history {
                    effects.push(FeedEffect::PublishHistory(pressure, self.chat_id.clone()));
                }
            }
        }
        effects
    }

    fn publish_both<P: Clone>(&mut self, pressure: Option<P>) -> Vec<FeedEffect<D, P>> {
        self.history_request += 1;
        let mut effects = vec![FeedEffect::Publish(pressure.clone())];
        if self.publishes_history {
            effects.push(FeedEffect::PublishHistory(pressure, self.chat_id.clone()));
        }
        effects
    }

    /// Debounced refresh for composer typing and attachment changes.
    pub fn draft_changed<P: Clone>(&mut self, draft: Option<D>) -> Vec<FeedEffect<D, P>> {
        self.draft = draft;
        let mut effects = self.cancel_draft();
        self.draft_timer = true;
        effects.push(FeedEffect::ScheduleDraftRefresh { delay_ms: self.draft_delay_ms });
        effects
    }

    /// The draft timer ended (ignored when it was cancelled).
    pub fn draft_timer_fired<P: Clone>(&mut self) -> Vec<FeedEffect<D, P>> {
        if !self.draft_timer {
            return Vec::new();
        }
        self.draft_timer = false;
        self.read(false)
    }

    /// A main-process push. Mid-turn pushes paint directly; outside a turn (manual compaction)
    /// the push only signals a re-read with the live selection and current draft.
    pub fn pushed<P: Clone>(&mut self, chat_id: &str, pressure: Option<P>) -> Vec<FeedEffect<D, P>> {
        if self.chat_id.as_deref() != Some(chat_id) {
            return Vec::new();
        }
        if self.live { self.publish_both(pressure) } else { self.refresh() }
    }

    /// The pane unmounted.
    pub fn dispose<P: Clone>(&mut self) -> Vec<FeedEffect<D, P>> {
        self.invalidate()
    }

    fn invalidate<P: Clone>(&mut self) -> Vec<FeedEffect<D, P>> {
        self.request += 1;
        self.history_request += 1;
        self.cancel_draft()
    }

    fn cancel_draft<P: Clone>(&mut self) -> Vec<FeedEffect<D, P>> {
        if std::mem::take(&mut self.draft_timer) { vec![FeedEffect::CancelDraftRefresh] } else { Vec::new() }
    }
}
