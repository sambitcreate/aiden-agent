//! The open cards of helpers that work in the background. Such a helper outlives the turn that
//! started it, and so does its card: it stays in the chat, in the Inbox and on the paired phones for
//! as long as the helper waits, and a card first asked after the turn ended shows there too.
//! (main settles it as cancelled when the turn ends: `llm-client.ts` `settleGeneration` →
//! `approvals.releaseStream`.)
//!
//! Phones and the Inbox read approvals from a chat's current run. The card is therefore recorded
//! with the run the chat has at that moment or, between turns, with a small run of its own that
//! ends with the card.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use aiden_chat_orchestration::host_runs::{HostRunRegistry, HostRunSummary};
use aiden_chat_orchestration::owed_turn_approvals::OwedTurnRuns;
use aiden_generation_core::contracts::{
    ApprovalDecision, ApprovalOutcome, ApprovalPrompt, GenerationEvent, GenerationEventBody,
};
use aiden_remote_server::run_records::{RunRecordOrigin, RunRecorders};
use tokio::sync::oneshot;

use super::{DesktopAcpApprovals, PendingCard};
use crate::app::{AppEvent, UiEvent, UiSender};
use crate::subagent_tools::approval_cards::CardAsker;
use crate::turns::Event;

/// The run of a card between two turns.
const CARD_RUN_PREFIX: &str = "helper-card-";

/// What the window hears about the card of a background helper.
#[derive(Debug)]
pub enum BackgroundCardChange {
    /// The card waits (again: for another run of the chat).
    Open(Box<ApprovalPrompt>),
    /// It was answered, or the helper no longer waits.
    Closed { approval_id: String, outcome: ApprovalOutcome },
}

/// The open card of a helper that works in the foreground.
#[derive(Clone)]
pub(super) struct HelperCard {
    helper_run: String,
    ui: UiSender,
    chat_id: String,
    prompt: ApprovalPrompt,
}

struct BackgroundCard {
    ui: UiSender,
    chat_id: String,
    prompt: ApprovalPrompt,
    /// The run that carries the card now.
    run_id: Option<String>,
    /// That run carries it as the card of its own helper, which it was until the helper was moved.
    was_the_runs: bool,
}

enum Step {
    Place(String),
    Close(String, ApprovalOutcome),
}

#[derive(Default)]
struct Steps {
    waiting: VecDeque<Step>,
    running: bool,
}

/// The journals the Inbox and the phones read.
struct Runs {
    live: Arc<HostRunRegistry>,
    records: RunRecorders,
    /// The runs whose own cards have a lifetime, which a helper's card does not share.
    owed: OwedTurnRuns,
}

#[derive(Default)]
pub(super) struct BackgroundCards {
    /// Numbers the cards' own runs.
    own_runs: AtomicU64,
    cards: Mutex<HashMap<String, BackgroundCard>>,
    /// The runs of helpers that a person moved to the background. Read and written while `pending` is
    /// held, so that no card falls between the two kinds.
    moved: Mutex<HashSet<String>>,
    /// One at a time and in order, though runs end and helpers ask on many threads.
    steps: Mutex<Steps>,
    runs: OnceLock<Runs>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl DesktopAcpApprovals {
    /// Connects the run journals (once, at start): a run that ends lets go of its cards.
    pub fn attach_runs(self: &Arc<Self>, live: &Arc<HostRunRegistry>, records: RunRecorders) -> OwedTurnRuns {
        let owed = OwedTurnRuns::new();
        let runs = Runs { live: Arc::clone(live), records, owed: owed.clone() };
        if self.background.runs.set(runs).is_err() {
            return owed;
        }
        let cards = Arc::downgrade(self);
        // The registry lives as long as the app.
        drop(live.on_change(Arc::new(move |run: &HostRunSummary, removed| {
            if let Some(cards) = cards.upgrade() {
                if run.state.is_terminal() {
                    // main `approvals.releaseStream(streamId)`: what still asked for the turn is
                    // told no.
                    cards.release_stream(&run.run_id);
                }
                if removed || run.state.is_terminal() {
                    cards.move_cards(|card| card.run_id.as_deref() == Some(&run.run_id));
                }
            }
        })));
        owed
    }

    /// The chat has a new run that both journals and, for a phone's turn, its stream know: the cards
    /// that wait in the chat move to it.
    pub fn run_began(&self, chat_id: &str) {
        self.move_cards(|card| card.chat_id == chat_id);
    }

    /// Whether the card belongs to a helper that works on when its chat's turn ends.
    pub fn outlives_turn(&self, approval_id: &str) -> bool {
        lock(&self.background.cards).contains_key(approval_id)
    }

    /// Whether the run `stream_id` has ended.
    pub(super) fn run_ended(&self, stream_id: &str) -> bool {
        self.background
            .runs
            .get()
            .and_then(|runs| runs.live.summary(stream_id))
            .is_some_and(|run| run.state.is_terminal())
    }

    /// Stop on the run of a waiting card (a phone shows it as the chat's current run): the helper is
    /// refused. `false` when `run_id` is no such run.
    pub fn stop_card_run(&self, run_id: &str) -> bool {
        let id = lock(&self.background.cards)
            .iter()
            .find(|(_, card)| run_id.starts_with(CARD_RUN_PREFIX) && card.run_id.as_deref() == Some(run_id))
            .map(|(id, _)| id.clone());
        id.is_some_and(|id| {
            self.remove(&id);
            true
        })
    }

    /// Lets `asker` wait for the answer to `prompt`. Returns whether it is a background helper now.
    pub(super) fn register_helper_card(
        &self,
        ui: &UiSender,
        asker: CardAsker,
        answer: oneshot::Sender<ApprovalDecision>,
        prompt: &ApprovalPrompt,
    ) -> bool {
        let CardAsker { chat_id, stream_id, background, helper_run } = asker;
        let mut pending = lock(&self.pending);
        let background =
            background || helper_run.as_ref().is_some_and(|run| lock(&self.background.moved).contains(run));
        let helper =
            helper_run.map(|helper_run| HelperCard { helper_run, ui: ui.clone(), chat_id, prompt: prompt.clone() });
        pending.insert(prompt.approval_id.clone(), PendingCard { answer, stream_id, background, helper });
        background
    }

    /// The helper is a background helper from now on: its open cards and later ones stay.
    pub fn moved_to_background(&self, helper_run: &str) {
        let mut moved = Vec::new();
        {
            let mut pending = lock(&self.pending);
            lock(&self.background.moved).insert(helper_run.to_owned());
            for card in pending.values_mut().filter(|card| !card.background) {
                let Some(open) = card.helper.as_ref().filter(|open| open.helper_run == helper_run) else { continue };
                card.background = true;
                moved.push(open.prompt.approval_id.clone());
                // Before anyone can answer it: an answered card would come back otherwise.
                let shown_with = Some(card.stream_id.clone());
                self.add_background_card(&open.ui, open.chat_id.clone(), open.prompt.clone(), shown_with);
            }
        }
        for id in moved {
            self.step(Step::Place(id));
        }
    }

    /// Shows a background helper's card wherever the person may answer it.
    pub(super) fn open_background_card(&self, ui: &UiSender, chat_id: String, prompt: ApprovalPrompt) {
        let id = prompt.approval_id.clone();
        self.add_background_card(ui, chat_id, prompt, None);
        self.step(Step::Place(id));
    }

    fn add_background_card(&self, ui: &UiSender, chat_id: String, prompt: ApprovalPrompt, run_id: Option<String>) {
        let id = prompt.approval_id.clone();
        if let Some(runs) = self.background.runs.get() {
            runs.owed.insert_helper_card(&id);
        }
        let was_the_runs = run_id.is_some();
        lock(&self.background.cards)
            .insert(id, BackgroundCard { ui: ui.clone(), chat_id, prompt, run_id, was_the_runs });
    }

    /// Takes the card away everywhere. `false` when it is no background helper's card.
    pub(super) fn close_background_card(&self, approval_id: &str, outcome: ApprovalOutcome) -> bool {
        let known = self.outlives_turn(approval_id);
        if known {
            self.step(Step::Close(approval_id.to_owned(), outcome));
        }
        known
    }

    fn move_cards(&self, which: impl Fn(&BackgroundCard) -> bool) {
        let moving: Vec<String> =
            lock(&self.background.cards).iter().filter(|(_, card)| which(card)).map(|(id, _)| id.clone()).collect();
        for id in moving {
            self.step(Step::Place(id));
        }
    }

    fn step(&self, step: Step) {
        {
            let mut steps = lock(&self.background.steps);
            steps.waiting.push_back(step);
            if std::mem::replace(&mut steps.running, true) {
                return;
            }
        }
        loop {
            let next = {
                let mut steps = lock(&self.background.steps);
                let next = steps.waiting.pop_front();
                steps.running = next.is_some();
                next
            };
            match next {
                Some(Step::Place(id)) => self.place(&id),
                Some(Step::Close(id, outcome)) => self.close(&id, outcome),
                None => return,
            }
        }
    }

    /// The chat's run that goes on now, a phone's included.
    fn live_run(&self, chat_id: &str) -> Option<String> {
        let runs = self.background.runs.get()?;
        let newest = runs
            .live
            .list()
            .into_iter()
            .filter(|run| run.chat_id == chat_id && !run.state.is_terminal())
            .filter(|run| !run.run_id.starts_with(CARD_RUN_PREFIX))
            .max_by(|left, right| left.started_at.total_cmp(&right.started_at));
        newest.map(|run| run.run_id)
    }

    /// Records the card with the chat's current run.
    fn place(&self, id: &str) {
        let Some((ui, chat_id, prompt, before, was_the_runs)) = lock(&self.background.cards).get_mut(id).map(|card| {
            let was_the_runs = std::mem::take(&mut card.was_the_runs);
            (card.ui.clone(), card.chat_id.clone(), card.prompt.clone(), card.run_id.clone(), was_the_runs)
        }) else {
            return;
        };
        let live = self.live_run(&chat_id);
        if before.is_some() && before == live && !was_the_runs {
            return;
        }
        let run_id = live.clone().unwrap_or_else(|| {
            let number = self.background.own_runs.fetch_add(1, Ordering::Relaxed);
            format!("{CARD_RUN_PREFIX}{number}-{id}")
        });
        if let Some(card) = lock(&self.background.cards).get_mut(id) {
            card.run_id = Some(run_id.clone());
        }
        if let Some(runs) = self.background.runs.get() {
            // One run holds a prompt at a time.
            runs.records.resolve_attention(id);
            self.end_card_run(before.as_deref());
            let event = GenerationEvent {
                owner: crate::app::owner(),
                stream_id: run_id.clone(),
                body: GenerationEventBody::Approval(prompt.clone()),
            };
            match self.phones().filter(|phones| phones.is_phone_stream(&run_id)) {
                // A phone's own run: its stream shows the card, and is recorded there.
                Some(phones) => phones.publish_generation(&event),
                None => {
                    if live.is_none() {
                        runs.records.begin(&run_id, &chat_id, RunRecordOrigin::Renderer);
                    }
                    if let Some(asked) = event.notification_payload() {
                        runs.records.publish(&run_id, "chat:approval", &asked);
                    }
                }
            }
            // The run may have ended meanwhile; it did not know the card then.
            if live.is_some() && runs.live.summary(&run_id).is_none_or(|run| run.state.is_terminal()) {
                lock(&self.background.steps).waiting.push_back(Step::Place(id.to_owned()));
            }
        }
        tell(&ui, chat_id, BackgroundCardChange::Open(Box::new(prompt)));
    }

    fn close(&self, id: &str, outcome: ApprovalOutcome) {
        let Some(card) = lock(&self.background.cards).remove(id) else { return };
        if let Some(runs) = self.background.runs.get() {
            match outcome {
                ApprovalOutcome::Allowed => runs.records.approval_resolved(id, "allow"),
                ApprovalOutcome::Denied => runs.records.approval_resolved(id, "deny"),
                _ => runs.records.resolve_attention(id),
            }
        }
        if let (Some(phones), Some(run_id)) = (self.phones(), &card.run_id) {
            phones.publish_generation(&GenerationEvent {
                owner: crate::app::owner(),
                stream_id: run_id.clone(),
                body: GenerationEventBody::ApprovalWithdrawn { approval_id: id.to_owned(), outcome },
            });
        }
        self.end_card_run(card.run_id.as_deref());
        if let Some(runs) = self.background.runs.get() {
            runs.owed.remove_helper_card(id);
        }
        tell(&card.ui, card.chat_id, BackgroundCardChange::Closed { approval_id: id.to_owned(), outcome });
    }

    /// A card's own run ends quietly: no reply came of it, and nothing failed.
    fn end_card_run(&self, run_id: Option<&str>) {
        if let (Some(runs), Some(run_id)) = (self.background.runs.get(), run_id)
            && run_id.starts_with(CARD_RUN_PREFIX)
        {
            runs.records.publish(run_id, "chat:done", &aiden_json::json!({ "cancelled": true }));
        }
    }
}

fn tell(ui: &UiSender, chat_id: String, change: BackgroundCardChange) {
    ui.send(UiEvent::Turns(Event::BackgroundCard { chat_id, change }));
    ui.try_send(UiEvent::App(AppEvent::PendingAttentionChanged));
}
