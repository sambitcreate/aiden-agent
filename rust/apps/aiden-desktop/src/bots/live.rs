//! Carries a Bot's live conversation into its open chat.
//!
//! The runtime's projection publishes snapshots and sequenced events on tokio threads. One feed per
//! open chat folds them into the newest snapshot, and [`poll`] hands that to the pane on the UI
//! thread, together with the outcome of every send, Stop, Resume and Dismiss the pane asked for.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_bot_runtime::bot_session_service::SEND_STOPPED;
use aiden_bot_runtime::live_projection::{
    BotLiveSnapshot as RuntimeSnapshot, BotLiveSummary, LiveTranscriptEntry, SessionBotLiveEvent,
    SessionBotLiveProjection, SessionBotLiveSink, apply_bot_live_event,
};
use aiden_feature_bots_pages::chat_pane::{
    BotActiveRoutine, BotCard, BotChatEffect, BotChatPaneState, BotLiveSnapshot, BotPendingQuestion,
    BotResumeAcknowledgement, BotResumeAttempt, BotResumeStatus, BotResumeStep,
};
use aiden_feature_bots_pages::chat_pause::BotSessionState;
use aiden_feature_bots_pages::memory_page::BotMemoryEdit;
use aiden_feature_bots_pages::remote_bot_session::{
    BotPlanView, RemoteBotHandoff, RemoteBotPlanItem, RemoteBotPlanStep,
};
use aiden_feature_bots_pages::turns::BotTranscriptEntry;
use aiden_shell_core::route::Route;
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::app::{App, UiSender};
use crate::bots::panel::BotPanelPart;
use crate::bots::tools::BotNavigation;
use crate::bots::ui::BotInboxSummary;

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What became of something the chat asked the runtime to do.
#[derive(Debug, Clone)]
pub enum BotUiOutcome {
    /// Bots started, or could not: the list reads them again.
    Startup,
    Send {
        bot_id: String,
        request_id: Option<String>,
        result: Result<(), String>,
    },
    Stop {
        result: Result<(), String>,
    },
    ResumeStatus {
        bot_id: String,
        submission_id: String,
        token: u64,
        request_id: String,
        result: Result<BotResumeStatus, String>,
    },
    Resume {
        bot_id: String,
        request_id: String,
        result: Result<BotSessionState, String>,
    },
    Dismiss {
        bot_id: String,
        request_id: String,
        result: Result<BotSessionState, String>,
    },
    Withdraw {
        bot_id: String,
        submission_id: String,
        result: Result<String, String>,
    },
    Access {
        bot_id: String,
        wait_id: String,
        result: Result<bool, String>,
    },
    Plan {
        bot_id: String,
        plan_id: String,
        decision: String,
        result: Result<String, String>,
    },
    Card {
        bot_id: String,
        card: BotCard,
        result: Result<String, String>,
    },
    /// The request to fix a failed routine reached its Bot: what to say about it.
    FixRoutine {
        routine_id: String,
        result: Result<String, String>,
    },
    /// The answer to a suggested routine.
    Proposal {
        bot_id: String,
        proposal_id: String,
        decision: String,
        reason: Option<String>,
        result: Result<Value, String>,
    },
    /// A change the panel asked for settled; its editor stays open when it was refused.
    Change {
        bot_id: String,
        channel: &'static str,
        /// The number its sender was given.
        sent: u64,
        /// What is read again after it, and its place among the panel's reads.
        part: BotPanelPart,
        at: u64,
        result: Result<Value, String>,
    },
    /// What the Bot lists show for one Bot.
    Summary {
        bot_id: String,
        result: Result<BotLiveSummary, String>,
    },
    /// Something the Files tab read.
    Files {
        bot_id: String,
        read: super::side_panel::BotFilesRead,
    },
    /// A routine or wake-up the person deleted: gone, or refused.
    RoutineDeleted {
        bot_id: String,
        id: String,
        /// When it was settled: a list read before that is out of date.
        at: u64,
        result: Result<(), String>,
    },
    /// A routine the person switched on or off, as it was saved.
    RoutineToggled {
        bot_id: String,
        id: String,
        at: u64,
        result: Result<Value, String>,
    },
    MemoryRemoved {
        bot_id: String,
        edit: BotMemoryEdit,
        at: u64,
        result: Result<(), String>,
    },
    Panel {
        bot_id: String,
        part: BotPanelPart,
        /// When the read began: what was read after it, or changed, is newer.
        asked: u64,
        result: Result<Value, String>,
    },
}

/// What the runtime threads left for the UI thread.
#[derive(Default)]
struct Mail {
    /// The Bot the open feed belongs to; another feed's mail is dropped.
    watching: Option<String>,
    snapshot: Option<BotLiveSnapshot>,
    failure: Option<String>,
    /// The entries that close a delegated task in `snapshot`.
    finals: HashSet<String>,
    summaries: Vec<BotLiveSummary>,
    outcomes: Vec<BotUiOutcome>,
}

/// The open chat's live feed and the mailbox its results land in.
pub struct BotLiveFeed {
    projection: SessionBotLiveProjection,
    mail: Arc<Mutex<Mail>>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    ui: UiSender,
}

type LiveSink = Arc<dyn SessionBotLiveSink>;

/// How often a feed that fell behind is tried again, waiting this much longer each time.
const MAX_RESUBSCRIBE_RETRIES: u32 = 3;
const RESUBSCRIBE_DELAY: Duration = Duration::from_millis(500);

struct Fold {
    current: Option<RuntimeSnapshot>,
    early: Vec<SessionBotLiveEvent>,
    stale: bool,
}

impl Fold {
    fn apply(&mut self, event: SessionBotLiveEvent) {
        match &self.current {
            // The snapshot is still on its way back from `subscribe`.
            None => self.early.push(event),
            Some(current) => match apply_bot_live_event(current, &event) {
                Some(next) => self.current = Some(next),
                None => self.stale = true,
            },
        }
    }
}

/// Brings the feed to [`follow`]: what comes together is seen together.
struct FoldSink {
    fold: Arc<Mutex<Fold>>,
    arrived: Arc<Notify>,
}

impl SessionBotLiveSink for FoldSink {
    fn send(&self, event: SessionBotLiveEvent) -> Result<(), String> {
        self.send_all(vec![event], &|| false)
    }

    fn send_all(&self, events: Vec<SessionBotLiveEvent>, _closed: &dyn Fn() -> bool) -> Result<(), String> {
        let mut fold = locked(&self.fold);
        for event in events {
            fold.apply(event);
        }
        drop(fold);
        self.arrived.notify_one();
        Ok(())
    }
}

impl BotLiveFeed {
    pub fn new(projection: SessionBotLiveProjection, ui: UiSender) -> Self {
        Self { projection, mail: Arc::default(), task: Mutex::new(None), ui }
    }

    #[cfg(test)]
    pub(super) fn take_outcomes(&self) -> Vec<BotUiOutcome> {
        std::mem::take(&mut locked(&self.mail).outcomes)
    }

    /// Follow `bot_id`, dropping the feed of whichever Bot was open before.
    pub fn watch(&self, handle: &tokio::runtime::Handle, bot_id: &str) {
        let mut task = locked(&self.task);
        {
            let mut mail = locked(&self.mail);
            if mail.watching.as_deref() == Some(bot_id) && task.as_ref().is_some_and(|task| !task.is_finished()) {
                return;
            }
            mail.watching = Some(bot_id.to_owned());
            mail.snapshot = None;
            mail.failure = None;
        }
        if let Some(previous) = task.take() {
            previous.abort();
        }
        let projection = self.projection.clone();
        let mail = Arc::clone(&self.mail);
        let ui = self.ui.clone();
        let bot_id = bot_id.to_owned();
        *task = Some(handle.spawn(async move {
            let of = bot_id.clone();
            let subscribe = |sink| {
                let (projection, of) = (projection.clone(), of.clone());
                async move { projection.subscribe(&of, sink).await.map(|open| (open.snapshot.clone(), open)) }
            };
            let summary = || async { projection.summary(&of).await.ok() };
            follow(subscribe, summary, mail, ui, bot_id).await;
        }));
    }

    /// Stop following the open chat.
    pub fn unwatch(&self) {
        if let Some(task) = locked(&self.task).take() {
            task.abort();
        }
        let mut mail = locked(&self.mail);
        mail.watching = None;
        mail.snapshot = None;
        mail.failure = None;
    }

    /// The newest conversation this feed brought since the last look, for a feed of its own.
    pub(super) fn take_live(&self) -> (Option<BotLiveSnapshot>, Option<String>, HashSet<String>, Vec<BotLiveSummary>) {
        let mut mail = locked(&self.mail);
        (mail.snapshot.take(), mail.failure.take(), mail.finals.clone(), std::mem::take(&mut mail.summaries))
    }

    pub fn report(&self, outcome: BotUiOutcome) {
        locked(&self.mail).outcomes.push(outcome);
        self.ui.wake();
    }
}

/// Follows a Bot's conversation until it can't be read. `subscribe` answers with the conversation as
/// it is and what keeps its events coming.
async fn follow<Open, S, Q>(
    subscribe: impl Fn(LiveSink) -> S,
    summary: impl Fn() -> Q,
    mail: Arc<Mutex<Mail>>,
    ui: UiSender,
    bot_id: String,
) where
    S: Future<Output = Result<(RuntimeSnapshot, Open), String>>,
    Q: Future<Output = Option<BotLiveSummary>>,
{
    let fail = |error: String| {
        let mut mail = locked(&mail);
        if mail.watching.as_deref() == Some(bot_id.as_str()) {
            mail.failure = Some(error);
            drop(mail);
            ui.wake();
        }
    };
    // A view that was there stays on screen while the feed is tried again (`use-bot-live.ts:333-351`).
    let (mut shown, mut retries) = (false, 0);
    // A feed that falls behind is read again from a fresh snapshot.
    loop {
        let fold = Arc::new(Mutex::new(Fold { current: None, early: Vec::new(), stale: false }));
        let arrived = Arc::new(Notify::new());
        let sink: LiveSink = Arc::new(FoldSink { fold: Arc::clone(&fold), arrived: Arc::clone(&arrived) });
        let (initial, _open) = match subscribe(sink).await {
            Ok(answer) => answer,
            Err(_) if shown && retries < MAX_RESUBSCRIBE_RETRIES => {
                retries += 1;
                tokio::time::sleep(RESUBSCRIBE_DELAY * retries).await;
                continue;
            }
            Err(error) => return fail(error),
        };
        {
            let mut fold = locked(&fold);
            fold.current = Some(initial);
            for event in std::mem::take(&mut fold.early) {
                fold.apply(event);
            }
        }
        let mut last_state = String::new();
        loop {
            let (snapshot, finals, stale) = {
                let fold = locked(&fold);
                let finals = fold.current.as_ref().map(final_entries).unwrap_or_default();
                (fold.current.as_ref().map(pane_snapshot), finals, fold.stale)
            };
            if stale {
                break;
            }
            match snapshot {
                Some(Ok(snapshot)) => {
                    let state = snapshot.state.kind().to_owned();
                    {
                        let mut mail = locked(&mail);
                        if mail.watching.as_deref() != Some(bot_id.as_str()) {
                            return;
                        }
                        mail.snapshot = Some(snapshot);
                        mail.finals = finals;
                    }
                    ui.wake();
                    (shown, retries) = (true, 0);
                    if state != last_state {
                        last_state = state;
                        if let Some(summary) = summary().await {
                            locked(&mail).summaries.push(summary);
                            ui.wake();
                        }
                    }
                }
                Some(Err(error)) => return fail(error),
                None => {}
            }
            arrived.notified().await;
        }
    }
}

/// The entries that close a delegated task.
fn final_entries(snapshot: &RuntimeSnapshot) -> HashSet<String> {
    snapshot
        .entries
        .iter()
        .filter(|entry| matches!(&***entry, LiveTranscriptEntry::Peer { is_final: Some(true), .. }))
        .map(|entry| entry.id().to_owned())
        .collect()
}

/// Land the mailbox on the open chat and its panel. Returns whether anything changed.
pub fn poll(app: &mut App, tx: &mut rune::Tx) -> bool {
    super::tool_access::follow_new_bot(app);
    poll_mail(app, tx) | super::side_panel::poll(app, tx)
}

fn poll_mail(app: &mut App, tx: &mut rune::Tx) -> bool {
    if let Some(text) = app.bots_ui.copy_next.take() {
        tx.copy(text);
    }
    let in_front = app.route().path().starts_with("/bots/").then(|| app.bots_ui.active_bot_id.clone()).flatten();
    app.services.bots.runtime.services.set_chat_in_front(in_front.as_deref());
    let asked = app.services.bots.runtime.services.take_navigation();
    let moved = !asked.is_empty();
    for place in asked {
        // A clicked banner, a phone or a card's page asked for the chat: Aiden may be behind
        // another app, or its window closed.
        if matches!(place, BotNavigation::Chat(_)) {
            app.come_forward_for_banner();
        }
        if app.held_by_open_work() {
            break;
        }
        match place {
            BotNavigation::Chat(bot_id) => app.open_bot_route(&bot_id),
            BotNavigation::Advanced(bot_id) => {
                app.open_bot_route(&bot_id);
                super::ui::open_bot_settings_panel(app);
            }
            BotNavigation::Providers => app.navigate(Route::parse("/settings?section=providers")),
            BotNavigation::ConnectionSetup { plugin_id } => {
                super::ui::open_connection_setup(app, &plugin_id);
            }
        }
    }
    super::ui::refresh_started_chats(app);
    let (snapshot, failure, summaries, outcomes) = {
        let mut mail = locked(&app.services.bots.live.mail);
        (
            mail.snapshot.take(),
            mail.failure.take(),
            std::mem::take(&mut mail.summaries),
            std::mem::take(&mut mail.outcomes),
        )
    };
    let changed = snapshot.is_some() || failure.is_some() || !summaries.is_empty() || !outcomes.is_empty();
    super::ui::pick_bot_files(app, tx);
    super::ui::pick_bot_photo(app, tx);
    if !changed {
        let synced = super::chat_sync::sync(app, tx, false);
        if synced {
            app.sync();
        }
        return super::sidebar::tick_faces(app, tx) || moved || synced;
    }
    let now = app.now();
    app.bots_ui.chat_pane.tick(now);
    if let Some(snapshot) = snapshot
        && app.bots_ui.chat_pane.bot_id == snapshot.bot_id
    {
        // Only a snapshot this feed delivered is replaced by a newer one from it.
        let ours = app.bots_ui.chat_pane.snapshot().is_none_or(|shown| app.bots_ui.live_epochs.contains(&shown.epoch));
        if ours {
            app.bots_ui.live_epochs.insert(snapshot.epoch.clone());
            app.bots_ui.chat_header.paused = snapshot.state.is_paused();
            app.bots_ui.chat_pause.session_state = snapshot.state.clone();
            app.bots_ui.chat_pause.unpausing = false;
            app.bots_ui.chat_pane.on_snapshot(snapshot);
        }
    }
    if let Some(failure) = failure {
        app.bots_ui.chat_pane.on_live_failed(failure);
    }
    for summary in summaries {
        super::bubble_feed::take_summary(app, summary);
    }
    if !outcomes.is_empty() {
        for outcome in outcomes {
            land(app, outcome);
        }
        super::composer_sync::show_draft(app);
    }
    if app.route().path().starts_with("/bots/")
        && let Some(bot_id) = app.bots_ui.active_bot_id.clone()
    {
        app.bots_ui.mark_bot_reply_seen(&bot_id);
    }
    super::chat_sync::sync(app, tx, true);
    app.sync();
    true
}

/// Whether the panel is `bot_id`'s.
fn shows(app: &App, bot_id: &str) -> bool {
    app.bots_ui.active_bot_id.as_deref() == Some(bot_id)
}

fn land(app: &mut App, outcome: BotUiOutcome) {
    let open = app.bots_ui.chat_pane.bot_id.clone();
    match outcome {
        BotUiOutcome::Files { bot_id, read } => super::side_panel::land_files(app, &bot_id, read),
        BotUiOutcome::Summary { bot_id, result } => super::bubble_feed::land_summary(app, &bot_id, result),
        BotUiOutcome::Send { bot_id, request_id: Some(request_id), result } if bot_id != open => {
            app.bots_ui.message_boxes.settle(&bot_id, &request_id, result.is_err());
            if let Err(error) = result {
                app.toast_error_now(&error, None);
            }
        }
        BotUiOutcome::Send { request_id, result, .. } => match (request_id, result) {
            (Some(request_id), Ok(())) => app.bots_ui.chat_pane.on_send_ack(&request_id),
            (Some(request_id), Err(error)) => {
                super::composer_sync::before_give_back(app, &request_id);
                if error == SEND_STOPPED {
                    app.bots_ui.chat_pane.on_send_stopped(&request_id);
                } else {
                    app.bots_ui.chat_pane.on_send_failed(&request_id, &error);
                }
            }
            (None, Ok(())) => {}
            (None, Err(error)) => app.toast_error_now(&error, None),
        },
        BotUiOutcome::Startup => {}
        BotUiOutcome::Stop { result } => {
            if let Err(error) = result {
                app.toast_error_now(&error, None);
            }
        }
        BotUiOutcome::ResumeStatus { bot_id, submission_id, token, request_id, result } => {
            if bot_id != open {
                return;
            }
            // A refusal is already shown by the pane.
            if let Ok(BotResumeStep::Resume(attempt)) =
                app.bots_ui.chat_pane.on_resume_status(&submission_id, token, &request_id, result)
            {
                super::ui::run_effects(app, vec![resume_effect(attempt)]);
            }
        }
        BotUiOutcome::Resume { bot_id, request_id, result } => {
            if bot_id == open {
                app.bots_ui.chat_pane.on_resume_result(&request_id, result, false);
            }
        }
        BotUiOutcome::Dismiss { bot_id, request_id, result } => {
            if bot_id == open {
                app.bots_ui.chat_pane.on_dismiss_result(&request_id, result, false);
            }
        }
        BotUiOutcome::Withdraw { bot_id, submission_id, result } => {
            if bot_id == open {
                app.bots_ui.chat_pane.on_withdraw_queued(&submission_id, result);
            }
        }
        BotUiOutcome::Access { bot_id, wait_id, result } => {
            if bot_id == open {
                app.bots_ui.chat_pane.on_access_answer(&wait_id, result);
            }
        }
        BotUiOutcome::Plan { bot_id, plan_id, decision, result } => {
            if bot_id == open {
                app.bots_ui.chat_pane.on_plan_answer(&plan_id, &decision, result);
            }
        }
        BotUiOutcome::Card { bot_id, card, result } => {
            if bot_id == open {
                if let BotCard::SkippedRoutine { routine_id } = &card {
                    app.bots_ui.chat_pause.running_routines.remove(routine_id);
                    if result.is_ok() {
                        app.bots_ui.chat_pause.started_routines.insert(routine_id.clone());
                    }
                }
                app.bots_ui.chat_pane.on_card_result(&card, result);
            }
        }
        BotUiOutcome::FixRoutine { routine_id, result } => {
            app.bots_ui.fixing_routines.remove(&routine_id);
            match result {
                Ok(done) => app.toast_now(aiden_ui::toast::ToastKind::Success, &done, None),
                Err(error) => app.toast_error_now(&error, None),
            }
        }
        BotUiOutcome::Proposal { bot_id, proposal_id, decision, reason, result } => {
            super::ui::land_proposal(app, bot_id == open, &proposal_id, &decision, reason.as_deref(), result);
        }
        BotUiOutcome::Change { bot_id, channel, sent, part, at, result } => {
            let shown = shows(app, &bot_id);
            if shown {
                // What was read before the change isn't true any more.
                app.bots_ui.side_panel.advance(part, at);
                app.bots_ui.side_panel.part_changed(part);
            }
            super::ui::land_change(app, shown, (channel, sent), result);
        }
        BotUiOutcome::RoutineDeleted { bot_id, id, at, result } => {
            super::ui::settle_routine_delete(app, shows(app, &bot_id), &id, at, result);
        }
        BotUiOutcome::RoutineToggled { bot_id, id, at, result } => {
            super::ui::settle_routine_toggle(app, shows(app, &bot_id), &id, at, result);
        }
        BotUiOutcome::MemoryRemoved { bot_id, edit, at, result } => {
            let shown = shows(app, &bot_id);
            if shown {
                app.bots_ui.side_panel.advance(BotPanelPart::Memory, at);
            }
            super::side_panel::memory::settle_delete(app, &edit, result, shown);
        }
        BotUiOutcome::Panel { bot_id, part, asked, result } => {
            if shows(app, &bot_id) && app.bots_ui.side_panel.advance(part, asked) {
                if part == BotPanelPart::Watches
                    && app.bots_ui.connector_watch_change == Some(super::ui::ListChange::Answered)
                {
                    app.bots_ui.connector_watch_change = None;
                }
                if app.bots_ui.side_panel.part_read(part) && part == BotPanelPart::PeerSettings {
                    app.bots_ui.peers_manager.busy = false;
                }
                super::panel::land(app, part, result);
            }
        }
    }
}

fn resume_effect(attempt: BotResumeAttempt) -> BotChatEffect {
    let acknowledgement: BotResumeAcknowledgement = attempt.acknowledgement;
    BotChatEffect::Resume {
        bot_id: attempt.bot_id,
        submission_id: attempt.submission_id,
        request_id: attempt.request_id,
        acknowledgement,
    }
}

pub(super) fn inbox_summary(summary: &BotLiveSummary, now: i64) -> BotInboxSummary {
    BotInboxSummary {
        preview: summary.preview.clone().unwrap_or_default(),
        updated_at: summary.updated_at.unwrap_or(now) as f64,
        state_kind: summary.state.kind_str().to_owned(),
        needs_you: summary.needs_you,
        last_reply_at: summary.last_reply_at.map(|at| at as f64),
    }
}

/// The pane's state for a runtime session state.
pub fn pane_state(state: &aiden_bot_runtime::live_projection::BotLiveSessionState) -> Result<BotSessionState, String> {
    serde_json::to_value(state).and_then(serde_json::from_value).map_err(|error| error.to_string())
}

/// The runtime's snapshot as the chat reads it.
pub fn pane_snapshot(snapshot: &RuntimeSnapshot) -> Result<BotLiveSnapshot, String> {
    let entries =
        snapshot.entries.iter().map(|entry| pane_entry(entry)).collect::<Result<Vec<BotTranscriptEntry>, String>>()?;
    let question = snapshot.question.as_ref().map(|prompt| {
        let questions: Vec<Value> = prompt
            .questions
            .iter()
            .map(|question| {
                let options: Vec<Value> = question
                    .options
                    .iter()
                    .map(|option| json!({ "label": option.label, "description": option.description }))
                    .collect();
                json!({
                    "question": question.question,
                    "header": question.header,
                    "multiSelect": question.multi_select,
                    "options": options,
                })
            })
            .collect();
        read::<BotPendingQuestion>(json!({
            "botId": prompt.bot_id,
            "waitId": prompt.wait_id,
            "toolCallId": prompt.tool_call_id,
            "questions": questions,
        }))
    });
    let handoff = snapshot.handoff.as_ref().and_then(|handoff| {
        let wire = handoff.to_value();
        let mut card = RemoteBotHandoff::from_wire(&wire)?;
        // The wire form for a phone leaves these two out; this is the Bot's own computer.
        card.origin = wire.get("origin").and_then(Value::as_str).map(str::to_owned);
        card.target = wire.get("target").and_then(Value::as_str).map(str::to_owned);
        Some(card)
    });
    Ok(BotLiveSnapshot {
        bot_id: snapshot.bot_id.clone(),
        epoch: snapshot.epoch.clone(),
        seq: snapshot.seq,
        entries,
        partial: snapshot.partial.clone(),
        state: pane_state(&snapshot.state)?,
        question: question.transpose()?,
        handoff,
        access_request: snapshot.access_request.as_ref().map(|request| read(request.to_value())).transpose()?,
        plan: snapshot.plan.as_ref().map(pane_plan).transpose()?,
        activity: snapshot
            .activity
            .as_ref()
            .map(|activity| read(serde_json::to_value(activity).map_err(|e| e.to_string())?))
            .transpose()?,
        queued: snapshot
            .queued
            .iter()
            .map(|queued| read(serde_json::to_value(queued).map_err(|e| e.to_string())?))
            .collect::<Result<_, String>>()?,
        active_routines: snapshot.active_routines.iter().map(pane_routine).collect(),
    })
}

fn pane_routine(run: &aiden_bot_runtime::bot_session_service::BotActiveRoutine) -> BotActiveRoutine {
    BotActiveRoutine {
        routine_id: run.routine_id.clone(),
        name: run.name.clone(),
        submission_id: run.submission_id.clone(),
        started_at: run.started_at,
    }
}

fn read<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|error| error.to_string())
}

fn pane_plan(plan: &aiden_bots::plans::model::BotPlanView) -> Result<BotPlanView, String> {
    let wire = serde_json::to_value(plan).map_err(|error| error.to_string())?;
    let list = |key: &str| wire.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
    let items = list("items")
        .into_iter()
        .map(|item| {
            let id = item.get("itemId").or_else(|| item.get("id")).and_then(Value::as_str).unwrap_or_default();
            Ok((id.to_owned(), read::<RemoteBotPlanItem>(item.clone())?))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(BotPlanView {
        plan_id: plan.plan_id.clone(),
        bot_id: plan.bot_id.clone(),
        status: wire.get("status").and_then(Value::as_str).unwrap_or_default().to_owned(),
        title: plan.title.clone(),
        why: plan.why.clone(),
        steps: list("steps").into_iter().map(read::<RemoteBotPlanStep>).collect::<Result<_, _>>()?,
        items,
        revision: u32::try_from(plan.revision).map_err(|error| error.to_string())?,
        expires_at: plan.expires_at,
        from: plan.from.clone(),
    })
}

fn pane_entry(entry: &LiveTranscriptEntry) -> Result<BotTranscriptEntry, String> {
    use LiveTranscriptEntry as E;
    let mut wire = match entry {
        E::Peer { exchange_id, direction, peer_bot_id, peer_name, message_kind, .. } => json!({
            "type": "peer", "exchangeId": exchange_id, "direction": direction, "peerBotId": peer_bot_id,
            "peerName": peer_name, "messageKind": message_kind,
        }),
        E::BotMessage { kind, bot_id, bot_name, text, .. } => {
            json!({ "type": "bot_message", "kind": kind, "botId": bot_id, "botName": bot_name, "text": text })
        }
        E::BotMessageStatus { data, .. } => json!({ "type": "bot_message_status", "data": data }),
        E::User { text, image_count, .. } => json!({ "type": "user", "text": text, "imageCount": image_count }),
        E::Routine { label, text, .. } => json!({ "type": "routine", "label": label, "text": text }),
        E::Assistant { text, tool_calls, stop_reason, .. } => {
            json!({ "type": "assistant", "text": text, "toolCalls": tool_calls, "stopReason": stop_reason })
        }
        E::ToolResult { tool_call_id, tool_name, is_error, status, .. } => json!({
            "type": "tool_result", "toolCallId": tool_call_id, "toolName": tool_name, "isError": is_error,
            "status": status,
        }),
        E::Notice { notice, .. } => json!({ "type": "notice", "notice": notice }),
        E::ConnectCard { card, .. } => json!({ "type": "connect_card", "card": card }),
        E::QuestionAnswer { text, .. } => json!({ "type": "question_answer", "text": text }),
        E::HandoffResult { kind, outcome, action, note, origin, .. } => json!({
            "type": "handoff_result", "kind": kind.as_str(), "outcome": outcome.as_str(), "action": action,
            "note": note, "origin": origin,
        }),
        E::File { path, operation, .. } => json!({ "type": "file", "path": path, "operation": operation }),
        E::SharedImage { name, mime_type, size, data, .. } => {
            json!({ "type": "shared_image", "name": name, "mimeType": mime_type, "size": size, "data": data })
        }
        E::FailedTurn { retry_text, error_message, .. } => {
            json!({ "type": "failed_turn", "retryText": retry_text, "errorMessage": error_message })
        }
        E::MemoryUpdate { .. } => json!({ "type": "memory_update" }),
        E::RoutineProposal { proposal, status, routine_id, superseded_by, .. } => json!({
            "type": "routine_proposal", "proposal": proposal, "status": status, "routineId": routine_id,
            "supersededBy": superseded_by,
        }),
        E::LessonProposal { lesson, status, .. } => {
            json!({ "type": "lesson_proposal", "lesson": lesson, "status": status })
        }
        E::LessonLearned { lesson, status, .. } => {
            json!({ "type": "lesson_learned", "lesson": lesson, "status": status })
        }
        E::MemoryTidy { change_id, .. } => json!({ "type": "memory_tidy", "changeId": change_id }),
        E::WakeUp { wake_up_id, fire_at, .. } => {
            json!({ "type": "wake_up", "wakeUpId": wake_up_id, "fireAt": fire_at })
        }
        E::SettingsChange { change, status, .. } => {
            json!({ "type": "settings_change", "change": change, "status": status })
        }
        E::SkillProposal { proposal, status, .. } => {
            json!({ "type": "skill_proposal", "proposal": proposal, "status": status })
        }
        E::Issue { issue, status, .. } => json!({
            "type": "issue",
            "status": status,
            "issue": {
                "id": issue.id,
                "botId": issue.bot_id,
                "kind": issue.kind.as_str(),
                "dedupeKey": issue.dedupe_key,
                "title": issue.title,
                "body": issue.body,
                "routineId": issue.routine_id,
                "actions": issue.actions.iter().map(|action| Value::from(&action.to_value())).collect::<Vec<Value>>(),
                "createdAt": issue.created_at,
            },
        }),
        E::RoutinesSkipped { since, routines, .. } => {
            json!({ "type": "routines_skipped", "since": since, "routines": routines })
        }
        E::ConnectorsLeftOut { connectors, .. } => {
            json!({ "type": "connectors_left_out", "connectors": connectors })
        }
        E::RoutineReport { report, .. } => json!({
            "type": "routine_report", "routineId": report.routine_id, "routineName": report.routine_name,
            "runId": report.run_id, "text": report.text, "truncated": report.truncated,
            "unverifiedTools": report.unverified_tools,
        }),
    };
    wire["id"] = json!(entry.id());
    if let Some(at) = entry_at(entry) {
        wire["at"] = json!(at);
    }
    read(wire)
}

fn entry_at(entry: &LiveTranscriptEntry) -> Option<i64> {
    use LiveTranscriptEntry as E;
    match entry {
        E::Peer { at, .. }
        | E::BotMessage { at, .. }
        | E::BotMessageStatus { at, .. }
        | E::User { at, .. }
        | E::Routine { at, .. }
        | E::Assistant { at, .. }
        | E::ToolResult { at, .. }
        | E::QuestionAnswer { at, .. }
        | E::HandoffResult { at, .. }
        | E::File { at, .. }
        | E::FailedTurn { at, .. }
        | E::MemoryUpdate { at, .. }
        | E::RoutineProposal { at, .. }
        | E::LessonProposal { at, .. }
        | E::LessonLearned { at, .. }
        | E::MemoryTidy { at, .. }
        | E::WakeUp { at, .. }
        | E::SettingsChange { at, .. }
        | E::SkillProposal { at, .. }
        | E::Issue { at, .. }
        | E::RoutinesSkipped { at, .. } => *at,
        E::RoutineReport { report, .. } => Some(report.at),
        E::Notice { .. } | E::ConnectCard { .. } | E::SharedImage { .. } | E::ConnectorsLeftOut { .. } => None,
    }
}

/// Epochs the live feed has delivered to the open chat.
pub type LiveEpochs = HashSet<String>;

/// How many Bots' last conversations are kept (`REMEMBERED_VIEWS`).
const LAST_VIEWS: usize = 8;

/// The last conversation shown of each Bot, newest last: coming back to one shows it at once
/// (`rememberedViews`, `use-bot-live.ts:35-56`).
#[derive(Default)]
pub struct LastViews(Vec<BotLiveSnapshot>);

impl LastViews {
    /// Keeps what `pane` shows as its Bot's chat is left.
    pub(super) fn keep(&mut self, pane: &BotChatPaneState) {
        let Some(shown) = pane.snapshot().filter(|_| !pane.live_stale) else { return };
        self.forget(&shown.bot_id);
        self.0.push(shown.clone());
        if self.0.len() > LAST_VIEWS {
            self.0.remove(0);
        }
    }

    pub(super) fn forget(&mut self, bot_id: &str) {
        self.0.retain(|view| view.bot_id != bot_id);
    }

    /// Shows the kept conversation of the Bot whose chat opened, until the fresh one lands.
    pub(super) fn show(&self, pane: &mut BotChatPaneState, epochs: &mut LiveEpochs) {
        if pane.snapshot().is_none()
            && let Some(view) = self.0.iter().find(|view| view.bot_id == pane.bot_id)
        {
            epochs.insert(view.epoch.clone());
            pane.on_snapshot(view.clone());
            pane.live_stale = true;
        }
    }
}

#[cfg(test)]
mod tests;
