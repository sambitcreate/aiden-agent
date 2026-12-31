//! A turn between its `StartTurn` and its registration (`initializing` in `llm-client.ts`).
//!
//! Admission happens on the command loop; the slow part (the chat's journal, its tools, its MCP
//! servers) runs on a blocking thread, so a Stop is read while the turn is still being prepared.
//! That Stop ends the preparation at once and the turn as a cancelled one.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_agent_core::CancelSignal;
use aiden_generation_core::contracts::{
    AgentCommandError, CancelOrigin, GenerationEnd, GenerationEvent, GenerationEventBody, GenerationOwner,
    GenerationOwnerKind, StartReceipt, StartTurnParams, UsageOwner,
};
use aiden_generation_core::settlement::EmptyCancelledReply;
use aiden_generation_core::timeline::GenerationTimelineProjector;
use aiden_json::{JsString, Value};
use aiden_protocol::GenerationCancellationOrigin;

use super::{GenerationService, Live, QUITTING, WorkspaceRefusalProbe, lock};

/// The Stop a starting turn got: why, and whether the prompt goes back to the composer.
type EarlyStop = (GenerationCancellationOrigin, bool);

/// One turn being prepared.
pub(super) struct Starting {
    chat_id: String,
    owner: GenerationOwner,
    /// The level the chat had when the turn was admitted.
    pub(super) thinking_level: String,
    /// The turn's own signal, from its admission to its end.
    pub(super) signal: CancelSignal,
    /// Input sent before the run takes any goes in one after the other.
    pub(super) input_order: Arc<tokio::sync::Mutex<()>>,
    stop: Mutex<Option<EarlyStop>>,
    /// The turn is in `live` now, where a Stop finds it.
    registered: AtomicBool,
}

/// What a Stop found among the starting turns.
pub(super) enum StartingStop {
    /// No such turn is starting.
    Unknown,
    /// Someone else's turn, which their Stop cannot end.
    NotOwner,
    /// The turn of this chat was stopped; `true` for the first Stop.
    Stopped(String, bool),
}

/// Ends the preparation however it went, so the chat never stays busy.
struct Preparation<'a> {
    service: &'a GenerationService,
    stream_id: String,
}

impl Drop for Preparation<'_> {
    fn drop(&mut self) {
        self.service.end_starting(&self.stream_id);
    }
}

impl GenerationService {
    /// Registers a probe identifying chats currently being deleted (blocks run-input admission).
    pub fn with_is_chat_deleting(self, probe: Arc<dyn Fn(&str) -> bool + Send + Sync>) -> Self {
        *lock(&self.0.is_chat_deleting) = Some(probe);
        self
    }

    /// Registers a probe that answers why no reply may start in a workspace now, given its id
    /// (`workspaceMutationGate.isChanging`). Every turn asks it, whoever starts it.
    pub fn with_workspace_refusal(self, probe: WorkspaceRefusalProbe) -> Self {
        *lock(&self.0.workspace_refusal) = Some(probe);
        self
    }

    /// Admits `StartTurn` here and prepares the turn on a blocking thread, which answers `reply`.
    pub(super) fn begin_start(
        &self,
        stream_id: String,
        owner: GenerationOwner,
        mut params: StartTurnParams,
        reply: Box<dyn FnOnce(Result<StartReceipt, AgentCommandError>) + Send>,
    ) {
        let starting = match self.admit_start(&stream_id, &owner, &mut params) {
            Ok(starting) => starting,
            Err(error) => return reply(Err(error)),
        };
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            let preparation = Preparation { service: &service, stream_id: stream_id.clone() };
            service.continuation_began(&stream_id, &owner, &params);
            let result = service.start_turn(stream_id.clone(), owner.clone(), params, &starting);
            if result.is_err() {
                service.continuation_ended(&stream_id);
            }
            let stopped = result.is_err().then(|| *lock(&starting.stop)).flatten();
            match (result, stopped) {
                (Err(_), Some((origin, take_back))) if origin != GenerationCancellationOrigin::ApplicationShutdown => {
                    reply(Ok(StartReceipt { stream_id: stream_id.clone(), stopped: true }));
                    let _settling = service.settling();
                    drop(preparation);
                    service.emit_stopped_start(&stream_id, &owner, origin, take_back);
                }
                (Err(error), _) => {
                    drop(preparation);
                    reply(Err(error));
                }
                (Ok(receipt), _) => {
                    reply(Ok(receipt));
                    drop(preparation);
                }
            }
        });
    }

    fn admit_start(
        &self,
        stream_id: &str,
        owner: &GenerationOwner,
        params: &mut StartTurnParams,
    ) -> Result<Arc<Starting>, AgentCommandError> {
        if self.is_quitting() {
            return Err(AgentCommandError::Failed(QUITTING.to_owned()));
        }
        let thinking_level = params
            .thinking_level
            .clone()
            .or_else(|| lock(&self.0.thinking).get(&params.chat_id).cloned().flatten())
            .unwrap_or_else(|| "off".to_owned());
        let starting = Arc::new(Starting {
            chat_id: params.chat_id.clone(),
            owner: owner.clone(),
            thinking_level,
            signal: CancelSignal::new(),
            input_order: Arc::default(),
            stop: Mutex::new(None),
            registered: AtomicBool::new(false),
        });
        {
            let mut all = lock(&self.0.starting);
            let taken = all.contains_key(stream_id)
                // A turn that has been handed over counts as long as it is in `live`, and no longer.
                || all.values().any(|entry| entry.is_preparing() && entry.chat_id == params.chat_id)
                || lock(&self.0.live).contains_key(stream_id)
                || self.runs_or_owes(&params.chat_id);
            if taken {
                return Err(AgentCommandError::Busy);
            }
            all.insert(stream_id.to_owned(), starting.clone());
        }
        let admitted = self.bind_to_saved_chat(params).and_then(|()| {
            let usage_owner = UsageOwner::Chat(params.chat_id.clone());
            match self.0.deps.limits.check_admission(&usage_owner, &params.provider_id, &params.model) {
                Some(notice) => Err(AgentCommandError::Limited(notice)),
                None => Ok(()),
            }
        });
        if let Err(error) = admitted {
            self.end_starting(stream_id);
            return Err(error);
        }
        // Before any later Stop is read, so that Stop is the last word on the chat's follow-ups.
        self.person_wrote_turn(params);
        Ok(starting)
    }

    /// The saved chat, not the request, decides the turn's workspace and whether it is the
    /// attended Assistant (`authoritativeChatWorkspaceId`, `authoritativeChatGenerationMode`).
    fn bind_to_saved_chat(&self, params: &mut StartTurnParams) -> Result<(), AgentCommandError> {
        use aiden_generation_core::workspace_authority::{
            authoritative_chat_generation_mode, authoritative_chat_workspace_id,
        };
        let store = lock(&self.0.chat_store).clone();
        let Some(chat) = store.and_then(|store| store.get_meta(&params.chat_id).ok().flatten()) else {
            return Ok(());
        };
        let refused = |message: &str| AgentCommandError::Failed(message.to_owned());
        let persisted = chat.get("workspaceId").and_then(Value::as_str);
        if let Some(requested) = params.extra.get("workspaceId").and_then(Value::as_str) {
            authoritative_chat_workspace_id(persisted, Some(requested)).map_err(refused)?;
        }
        // The turn is among the starting ones by now, so a change that begins later finds and stops it.
        let probe = lock(&self.0.workspace_refusal).clone();
        if let Some(reason) = probe.zip(persisted).and_then(|(probe, workspace)| probe(workspace)) {
            return Err(refused(&reason));
        }
        let requested = params.extra.get("mode").and_then(Value::as_str);
        match authoritative_chat_generation_mode(persisted, requested).map_err(refused)?.map(str::to_owned) {
            Some(mode) => drop(params.extra.insert("mode", mode.into())),
            None => drop(params.extra.remove("mode")),
        }
        Ok(())
    }

    /// Hands a prepared turn over to `live`, with the Stop it already got.
    pub(super) fn register_live(&self, starting: &Starting, entry: &Arc<Live>) {
        let stop = {
            // Held while the entry moves: a Stop finds the turn in one place or the other.
            let _starting = lock(&self.0.starting);
            starting.registered.store(true, Ordering::SeqCst);
            let stop = *lock(&starting.stop);
            if let Some((origin, take_back)) = stop {
                entry.stop(origin);
                entry.take_back.ask(take_back);
            }
            lock(&self.0.live).insert(entry.stream_id.clone(), entry.clone());
            stop
        };
        match stop {
            Some((GenerationCancellationOrigin::ApplicationShutdown, _)) => entry.harness.abort_for_shutdown(),
            Some(_) => entry.harness.abort(),
            None => {}
        }
    }

    /// Stops `stream_id` while it is still being prepared. A person's Stop must come from its owner.
    pub(super) fn stop_starting(&self, stream_id: &str, owner: &GenerationOwner, origin: CancelOrigin) -> StartingStop {
        let entry = {
            let all = lock(&self.0.starting);
            let Some(entry) = all.get(stream_id).filter(|entry| entry.is_preparing()) else {
                return StartingStop::Unknown;
            };
            if origin.is_user_stop() && &entry.owner != owner {
                return StartingStop::NotOwner;
            }
            let take_back =
                origin == CancelOrigin::UserStopTakeBack && entry.owner.kind == GenerationOwnerKind::Renderer;
            let mut stop = lock(&entry.stop);
            if stop.is_some() {
                return StartingStop::Stopped(entry.chat_id.clone(), false);
            }
            *stop = Some((origin.recorded(), take_back));
            drop(stop);
            entry.clone()
        };
        entry.signal.cancel();
        StartingStop::Stopped(entry.chat_id.clone(), true)
    }

    /// Stops every turn still being prepared because the app is quitting.
    pub(super) fn stop_all_starting(&self) {
        let entries: Vec<_> = lock(&self.0.starting)
            .values()
            .filter(|entry| entry.is_preparing())
            .map(|entry| {
                lock(&entry.stop).get_or_insert((GenerationCancellationOrigin::ApplicationShutdown, false));
                entry.clone()
            })
            .collect();
        for entry in entries {
            entry.signal.cancel();
        }
    }

    /// The line of the input for `stream_id`. None when the run is being stopped or is over.
    pub(super) fn input_line(&self, stream_id: &str) -> Option<Arc<tokio::sync::Mutex<()>>> {
        // Starting turns first: one on its way to `live` is in both, never in neither.
        if let Some(entry) = lock(&self.0.starting).get(stream_id).filter(|entry| entry.is_preparing()) {
            return (!entry.is_stopped()).then(|| entry.input_order.clone());
        }
        let live = lock(&self.0.live).get(stream_id)?.clone();
        lock(&live.cancellation).is_none().then(|| live.input_order.clone())
    }

    /// Whether `stream_id` will take input but does not yet.
    pub(super) fn is_run_starting(&self, stream_id: &str) -> bool {
        if let Some(entry) = lock(&self.0.starting).get(stream_id).filter(|entry| entry.is_preparing()) {
            return !entry.is_stopped();
        }
        let live = lock(&self.0.live).get(stream_id).cloned();
        live.is_some_and(|live| !live.harness.has_begun() && lock(&live.cancellation).is_none())
    }

    /// Turns being prepared, as `(stream_id, chat_id, owner)`.
    pub(super) fn starting_turns(&self) -> Vec<(String, String, GenerationOwner)> {
        lock(&self.0.starting)
            .iter()
            .filter(|(_, entry)| entry.is_preparing())
            .map(|(stream_id, entry)| (stream_id.clone(), entry.chat_id.clone(), entry.owner.clone()))
            .collect()
    }

    /// Lets the turn go.
    fn end_starting(&self, stream_id: &str) {
        lock(&self.0.starting).remove(stream_id);
    }

    /// `chat:done` of a turn stopped before it was registered: nothing was answered.
    fn emit_stopped_start(
        &self,
        stream_id: &str,
        owner: &GenerationOwner,
        origin: GenerationCancellationOrigin,
        take_back: bool,
    ) {
        let clock = self.0.deps.clock.clone();
        let mut timeline = GenerationTimelineProjector::new(
            stream_id.to_owned(),
            Box::new(|_| {}),
            Box::new(move || clock.now_ms() as f64),
        );
        let wire = aiden_json::to_value(&origin).ok().and_then(|value| value.as_str().map(str::to_owned));
        let snapshot = timeline.finish("cancelled", wire.as_deref());
        let empty_output = EmptyCancelledReply {
            has_visible_output: false,
            timeline_status: "cancelled",
            cancellation_origin: Some(origin),
            take_back_on_empty: take_back,
            mid_flight_input_committed: false,
            undelivered_guidance_count: 0,
            owed_committed_count: 0,
            owner_kind: owner.kind,
            owner_gone: false,
        }
        .is_skipped();
        let end = GenerationEnd {
            content: Some(JsString::from("")),
            timeline: Some(snapshot.clone()),
            timeline_snapshot: Some(snapshot),
            cancelled: true,
            cancellation_origin: Some(origin),
            empty_output,
            ..GenerationEnd::default()
        };
        self.0.deps.sink.emit(GenerationEvent {
            owner: owner.clone(),
            stream_id: stream_id.to_owned(),
            body: GenerationEventBody::Done(end),
        });
    }
}

impl Starting {
    fn is_preparing(&self) -> bool {
        !self.registered.load(Ordering::SeqCst)
    }

    /// Whether the preparation should end here.
    pub(super) fn is_stopped(&self) -> bool {
        lock(&self.stop).is_some()
    }
}
