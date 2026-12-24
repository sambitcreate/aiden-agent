//! Window-owned goal rounds (`main/services/goal/goal-window-rounds.ts`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use tokio::sync::oneshot;

pub const GOAL_WINDOW_ROUND_CLAIM_MS: u64 = 5_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalWindowView {
    pub chat_id: Option<String>,
    pub focused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalWindowRoundRequest {
    pub chat_id: String,
    pub token: String,
}

pub trait GoalWindowDocument: Send + Sync {
    fn document_id(&self) -> &str;
    fn send(&self, request: GoalWindowRoundRequest) -> Result<(), String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalWindowRoundResult {
    Started,
    Busy,
    Unavailable,
    NoWindow,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalWindowRoundSettle {
    Started { stream_id: String },
    Busy,
    Unavailable,
}

pub struct ClosedMidRound<P> {
    pub chat_id: String,
    pub stream_id: String,
    pub document_id: String,
    pub payload: P,
}

pub type TimerCancel = Box<dyn FnOnce() + Send>;

pub trait GoalWindowRoundsDeps<P: Send + 'static>: Send + Sync {
    fn new_token(&self) -> String;
    fn screen_locked(&self) -> bool;
    fn set_timer(&self, run: Box<dyn FnOnce() + Send>, ms: u64) -> TimerCancel;
    fn closed_mid_round(&self, round: ClosedMidRound<P>);
}

struct ViewEntry {
    document: Arc<dyn GoalWindowDocument>,
    view: GoalWindowView,
    at: u64,
}

struct PendingEntry<P> {
    token: String,
    chat_id: String,
    document_id: String,
    payload: P,
    tx: Option<oneshot::Sender<GoalWindowRoundResult>>,
    cancel_timer: Option<TimerCancel>,
}

struct ActiveEntry<P> {
    chat_id: String,
    stream_id: String,
    payload: P,
}

struct State<P> {
    views: BTreeMap<String, ViewEntry>,
    pending: BTreeMap<String, PendingEntry<P>>,
    active: BTreeMap<String, ActiveEntry<P>>,
    clock: u64,
}

pub struct GoalWindowRoundClaim<P: Clone + Send + 'static> {
    pub chat_id: String,
    pub payload: P,
    document_id: String,
    tx: Mutex<Option<oneshot::Sender<GoalWindowRoundResult>>>,
    rounds: Arc<GoalWindowRounds<P>>,
}

impl<P: Clone + Send + 'static> GoalWindowRoundClaim<P> {
    pub fn settle(&self, result: GoalWindowRoundSettle) {
        let tx = {
            let mut guard = self.tx.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        let Some(tx) = tx else {
            return;
        };
        let outcome = match result {
            GoalWindowRoundSettle::Started { stream_id } => {
                let lost = {
                    let mut st = self.rounds.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.active.insert(
                        self.document_id.clone(),
                        ActiveEntry { chat_id: self.chat_id.clone(), stream_id, payload: self.payload.clone() },
                    );
                    let still_showing = st.views.get(&self.document_id).and_then(|v| v.view.chat_id.as_deref())
                        == Some(self.chat_id.as_str());
                    if !still_showing { st.active.remove(&self.document_id) } else { None }
                };
                if let Some(round) = lost {
                    self.rounds.deps.closed_mid_round(ClosedMidRound {
                        chat_id: round.chat_id,
                        stream_id: round.stream_id,
                        document_id: self.document_id.clone(),
                        payload: round.payload,
                    });
                }
                GoalWindowRoundResult::Started
            }
            GoalWindowRoundSettle::Busy => GoalWindowRoundResult::Busy,
            GoalWindowRoundSettle::Unavailable => GoalWindowRoundResult::Unavailable,
        };
        if tx.send(outcome).is_err() {}
    }
}

pub struct GoalWindowRounds<P: Clone + Send + 'static> {
    deps: Arc<dyn GoalWindowRoundsDeps<P>>,
    state: Mutex<State<P>>,
}

impl<P: Clone + Send + 'static> GoalWindowRounds<P> {
    pub fn new(deps: Arc<dyn GoalWindowRoundsDeps<P>>) -> Arc<Self> {
        Arc::new(Self {
            deps,
            state: Mutex::new(State {
                views: BTreeMap::new(),
                pending: BTreeMap::new(),
                active: BTreeMap::new(),
                clock: 0,
            }),
        })
    }

    pub fn report(&self, document: Arc<dyn GoalWindowDocument>, view: GoalWindowView) {
        let doc_id = document.document_id().to_owned();
        let (to_finish, lost) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.clock += 1;
            let at = st.clock;
            st.views.insert(doc_id.clone(), ViewEntry { document, view: view.clone(), at });
            let matching_tokens: Vec<String> = st
                .pending
                .iter()
                .filter(|(_, p)| p.document_id == doc_id && view.chat_id.as_deref() != Some(p.chat_id.as_str()))
                .map(|(k, _)| k.clone())
                .collect();
            let mut finished = Vec::new();
            for tok in matching_tokens {
                if let Some(p) = st.pending.remove(&tok) {
                    finished.push(p);
                }
            }
            let lost = if st.active.get(&doc_id).is_some_and(|r| view.chat_id.as_deref() != Some(r.chat_id.as_str())) {
                st.active.remove(&doc_id)
            } else {
                None
            };
            (finished, lost)
        };
        for mut p in to_finish {
            if let Some(cancel) = p.cancel_timer.take() {
                cancel();
            }
            if let Some(tx) = p.tx.take()
                && tx.send(GoalWindowRoundResult::NoWindow).is_err()
            {}
        }
        if let Some(round) = lost {
            self.deps.closed_mid_round(ClosedMidRound {
                chat_id: round.chat_id,
                stream_id: round.stream_id,
                document_id: doc_id,
                payload: round.payload,
            });
        }
    }

    /// Whether a focused window shows the chat right now, so it needs no notification (`#1080`).
    pub fn shows_focused(&self, chat_id: &str) -> bool {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.views.values().any(|entry| entry.view.chat_id.as_deref() == Some(chat_id) && entry.view.focused)
    }

    pub fn gone(&self, document_id: &str) {
        let (to_finish, lost) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.views.remove(document_id);
            let matching_tokens: Vec<String> =
                st.pending.iter().filter(|(_, p)| p.document_id == document_id).map(|(k, _)| k.clone()).collect();
            let mut finished = Vec::new();
            for tok in matching_tokens {
                if let Some(p) = st.pending.remove(&tok) {
                    finished.push(p);
                }
            }
            let lost = st.active.remove(document_id);
            (finished, lost)
        };
        for mut p in to_finish {
            if let Some(cancel) = p.cancel_timer.take() {
                cancel();
            }
            if let Some(tx) = p.tx.take()
                && tx.send(GoalWindowRoundResult::NoWindow).is_err()
            {}
        }
        if let Some(round) = lost {
            self.deps.closed_mid_round(ClosedMidRound {
                chat_id: round.chat_id,
                stream_id: round.stream_id,
                document_id: document_id.to_owned(),
                payload: round.payload,
            });
        }
    }

    pub async fn offer(self: &Arc<Self>, chat_id: &str, payload: P) -> GoalWindowRoundResult {
        let target = self.target(chat_id);
        let Some(target) = target else {
            return GoalWindowRoundResult::NoWindow;
        };
        let (tx, rx) = oneshot::channel();
        let token = self.deps.new_token();
        let doc_id = target.document_id().to_owned();
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.pending.insert(
                token.clone(),
                PendingEntry {
                    token: token.clone(),
                    chat_id: chat_id.to_owned(),
                    document_id: doc_id,
                    payload,
                    tx: Some(tx),
                    cancel_timer: None,
                },
            );
        }
        let weak = Arc::downgrade(self);
        let tok_for_timer = token.clone();
        let cancel = self.deps.set_timer(
            Box::new(move || {
                if let Some(this) = weak.upgrade() {
                    this.finish_token(&tok_for_timer, GoalWindowRoundResult::NoWindow);
                }
            }),
            GOAL_WINDOW_ROUND_CLAIM_MS,
        );
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = st.pending.get_mut(&token) {
                entry.cancel_timer = Some(cancel);
            } else {
                drop(st);
                cancel();
            }
        }
        if target.send(GoalWindowRoundRequest { chat_id: chat_id.to_owned(), token: token.clone() }).is_err() {
            self.finish_token(&token, GoalWindowRoundResult::NoWindow);
        }
        rx.await.unwrap_or(GoalWindowRoundResult::NoWindow)
    }

    pub fn claim(self: &Arc<Self>, token: &str, document_id: &str) -> Option<GoalWindowRoundClaim<P>> {
        let mut entry = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let matches = st.pending.get(token).is_some_and(|p| p.document_id == document_id);
            if !matches {
                return None;
            }
            st.pending.remove(token)?
        };
        if let Some(cancel) = entry.cancel_timer.take() {
            cancel();
        }
        Some(GoalWindowRoundClaim {
            chat_id: entry.chat_id,
            payload: entry.payload,
            document_id: entry.document_id,
            tx: Mutex::new(entry.tx),
            rounds: Arc::clone(self),
        })
    }

    pub fn decline(&self, token: &str, document_id: &str) {
        let mut entry = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let matches = st.pending.get(token).is_some_and(|p| p.document_id == document_id);
            if !matches {
                return;
            }
            st.pending.remove(token)
        };
        if let Some(mut p) = entry.take() {
            if let Some(cancel) = p.cancel_timer.take() {
                cancel();
            }
            if let Some(tx) = p.tx.take()
                && tx.send(GoalWindowRoundResult::NoWindow).is_err()
            {}
        }
    }

    pub fn settled(&self, stream_id: &str) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let to_remove: Vec<String> =
            st.active.iter().filter(|(_, r)| r.stream_id == stream_id).map(|(k, _)| k.clone()).collect();
        for doc_id in to_remove {
            st.active.remove(&doc_id);
        }
    }

    fn target(&self, chat_id: &str) -> Option<Arc<dyn GoalWindowDocument>> {
        if self.deps.screen_locked() {
            return None;
        }
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut best: Option<(&ViewEntry, u64)> = None;
        for entry in st.views.values() {
            if entry.view.chat_id.as_deref() != Some(chat_id) || !entry.view.focused {
                continue;
            }
            if best.is_none_or(|(_, at)| entry.at > at) {
                best = Some((entry, entry.at));
            }
        }
        best.map(|(e, _)| Arc::clone(&e.document))
    }

    fn finish_token(&self, token: &str, result: GoalWindowRoundResult) {
        let entry = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.pending.remove(token)
        };
        if let Some(mut p) = entry {
            let _ = &p.token;
            if let Some(cancel) = p.cancel_timer.take() {
                cancel();
            }
            if let Some(tx) = p.tx.take()
                && tx.send(result).is_err()
            {}
        }
    }
}
