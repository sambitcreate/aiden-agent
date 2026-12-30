//! Phone turns over `aiden-chat-orchestration`: the [`TurnRunner`] the chat service admits turns
//! through, and the [`GenerationSink`] that saves the reply and hands each event to its stream.
//! Every run is owned by the paired device's `createRemoteChatGenerationOwner` owner: its
//! generation identity is the hashed `remote:<device>:<stream>` document id, never the device id.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use aiden_chat_orchestration::owner::RemoteGenerationOwnerController;
use aiden_chat_orchestration::{
    ChatTurnAdmission, ChatTurnAdmissionOptions, CommandSender, GenerationService, GenerationSink,
};
use aiden_chats::store::ChatStore;
use aiden_core::{Clock, IdSource};
use aiden_generation_core::contracts::{
    AgentCommand, ApprovalDecision as RunDecision, CancelOrigin, GenerationEnd, GenerationEvent, GenerationEventBody,
    GenerationOwner, GenerationOwnerKind,
};
use aiden_json::Value;
use aiden_remote_host::progress_events::ChatProgressEvents;
use aiden_remote_host::streams::project::notification_of;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::dto::{ApprovalDecision, ApprovalScope};
use aiden_remote_server::chats::{TurnRefusal, TurnRunner, TurnStart};
use aiden_remote_server::run_records::{RunRecordOrigin, RunRecorders};
use aiden_remote_server::turn_start::{RemoteTurnEngine, RemoteTurnRoutes, start_remote_turn};
use aiden_shared::tool_approval_scope::ToolApprovalScope;

use crate::catalog::Workspaces;
use crate::runtime::{Folders, Sessions};

struct Route {
    /// The run's remote owner; it publishes into the stream until invalidated.
    controller: Arc<RemoteGenerationOwnerController>,
    chat_id: String,
    turn_id: String,
    /// The model the turn ran on, saved with the reply.
    model: String,
}

/// Shared between the runner and the sink.
pub struct TurnBook {
    routes: Mutex<HashMap<String, Route>>,
    /// Owner document id → device id.
    owners: Mutex<HashMap<String, String>>,
    store: Arc<ChatStore>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
    /// Run-state listeners (`hostRunRegistry.onChange`), e.g. the triage early wake.
    attention: Arc<Mutex<Vec<(u64, aiden_chats::triage::AttentionListener)>>>,
    next_attention: std::sync::atomic::AtomicU64,
    /// The chats' Pi journals, so a saved reply records its `aiden.chat-message.v1` marker
    /// (TS `turnLease.commit(persisted.messageId)`). Set once by [`Turns::new`].
    sessions: OnceLock<Arc<Sessions>>,
    /// The started generation service, for each turn's visible-turn lease. Set once by
    /// [`Turns::attach`].
    service: OnceLock<GenerationService>,
    /// `createHostRunRecorders`: this host's Remote run journal (an `aiden serve` Inbox is its own
    /// store, so only the journal half is wired).
    run_records: OnceLock<RunRecorders>,
    /// `chatProgressEvents`: the paired-device progress channel's invalidations.
    progress_events: OnceLock<Arc<ChatProgressEvents>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl TurnBook {
    /// A book over the chat store.
    pub fn new(store: Arc<ChatStore>, clock: Arc<dyn Clock>, ids: Arc<dyn IdSource>) -> Arc<Self> {
        Arc::new(Self {
            routes: Mutex::default(),
            owners: Mutex::default(),
            store,
            clock,
            ids,
            attention: Arc::default(),
            next_attention: std::sync::atomic::AtomicU64::new(0),
            sessions: OnceLock::new(),
            service: OnceLock::new(),
            run_records: OnceLock::new(),
            progress_events: OnceLock::new(),
        })
    }

    /// Wires the run journal and the progress invalidations (`aiden serve`'s recorders).
    pub fn attach_run_records(&self, records: RunRecorders, events: Arc<ChatProgressEvents>) {
        self.run_records.set(records).ok();
        self.progress_events.set(events).ok();
    }

    /// Tells run-state listeners a phone run settled: `failed` for an error, `done` otherwise,
    /// then that the run is gone (`HostRunRegistry` publishes the terminal state, then removes it).
    fn publish_settled(&self, stream_id: &str, chat_id: &str, failed: bool) {
        let listeners: Vec<_> = lock(&self.attention).iter().map(|(_, listener)| listener.clone()).collect();
        let run = aiden_chats::triage::AttentionRun {
            run_id: stream_id.to_owned(),
            chat_id: chat_id.to_owned(),
            state: if failed { "failed" } else { "done" }.to_owned(),
            pending_approval_ids: Vec::new(),
            pending_question_ids: Vec::new(),
        };
        for listener in &listeners {
            listener(&run, false);
        }
        for listener in &listeners {
            listener(&run, true);
        }
    }

    /// Drops a finished (or refused) stream's route and its owner entry, so the book holds only
    /// live streams.
    fn forget(&self, stream_id: &str) {
        if let Some(records) = self.run_records.get() {
            records.settle(stream_id);
        }
        if let Some(route) = lock(&self.routes).remove(stream_id) {
            lock(&self.owners).remove(route.controller.owner.document_id());
            // Terminal cleanup revokes the owner's authority (`controller.invalidate()`).
            route.controller.invalidate();
        }
    }

    /// Saves the settled reply (`persistAssistant`) and returns the saved chat; `Ok(None)` when
    /// the run left nothing to save.
    fn save_reply(&self, stream_id: &str, route: &Route, end: &GenerationEnd) -> Result<Option<Value>, String> {
        let service = self.service.get();
        if !aiden_chat_orchestration::reply::should_save_reply(end) {
            if let Some(service) = service {
                service.rollback_visible_turn(stream_id, false);
            }
            return Ok(None);
        }
        let id = format!("message_{}", self.ids.uuid());
        let message = aiden_chat_orchestration::reply::assistant_reply(
            &id,
            end,
            Some(route.model.as_str()),
            self.clock.now_ms() as f64,
        );
        let meta = aiden_chats::store::AppendMeta { auto_title: false, ..Default::default() };
        let _turn = &route.turn_id;
        let chat = match self.store.append_message(&route.chat_id, &message, meta) {
            Ok(chat) => chat,
            Err(error) => {
                if let Some(service) = service {
                    service.rollback_visible_turn(stream_id, true);
                }
                return Err(error.to_string());
            }
        };
        // `turnLease.commit(persisted.messageId)`: the saved assistant is marked in the chat's
        // journal after the chat write (or reconciled after a journal batch failure), so
        // `syncChatMessagesToPiSession` keeps it once.
        let held = service.as_ref().is_some_and(|service| service.holds_visible_turn(stream_id));
        let marked = !held
            && self
                .sessions
                .get()
                .is_some_and(|sessions| sessions.mark_visible_message(&route.chat_id, &id).unwrap_or(false));
        if let Some(service) = service {
            service.commit_visible_turn(stream_id, &id, marked);
        }
        Ok(Some(Value::Object(chat)))
    }
}

impl GenerationSink for TurnBook {
    fn emit(&self, mut event: GenerationEvent) {
        let terminal = matches!(event.body, GenerationEventBody::Done(_) | GenerationEventBody::Error { .. });
        let routes = lock(&self.routes);
        let Some(route) = routes.get(&event.stream_id) else { return };
        // A completed, stopped or failed turn is saved alike: a failure keeps its partial text,
        // reasoning, failed timeline and `providerFailure` (TS `chat:error` carries `chat`).
        let saved = match &mut event.body {
            GenerationEventBody::Done(end) | GenerationEventBody::Error { end, .. } if end.chat.is_none() => {
                match self.save_reply(&event.stream_id, route, end) {
                    Ok(chat) => {
                        end.chat = chat;
                        Ok(())
                    }
                    Err(e) => Err(e),
                }
            }
            _ => Ok(()),
        };
        // A reply that finished but could not be saved is reported, never sent as `done`.
        if let Err(error) = &saved {
            eprintln!("[pi] Could not persist response for stream {}: {error}", event.stream_id);
            aiden_chat_orchestration::reply::report_unsaved_reply(&mut event.body);
        }
        if let Some((channel, payload)) = notification_of(&event) {
            if let Some(records) = self.run_records.get() {
                records.publish(&event.stream_id, channel, &Value::Object(payload.clone()));
            }
            route.controller.owner.send(channel, &Value::Object(payload)).ok();
        }
        let chat_id = route.chat_id.clone();
        drop(routes);
        if terminal {
            self.forget(&event.stream_id);
            if let Some(records) = self.run_records.get() {
                records.settle(&event.stream_id);
            }
            if let Some(events) = self.progress_events.get() {
                events.settle(&chat_id, &event.stream_id);
            }
            let failed = matches!(event.body, GenerationEventBody::Error { .. });
            self.publish_settled(&event.stream_id, &chat_id, failed);
        }
    }
}

impl aiden_chats::triage::AttentionRunSource for TurnBook {
    fn on_change(&self, listener: aiden_chats::triage::AttentionListener) -> aiden_chats::store::Subscription {
        let key = self.next_attention.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        lock(&self.attention).push((key, listener));
        let listeners = Arc::downgrade(&self.attention);
        aiden_chats::store::Subscription::new(move || {
            if let Some(listeners) = listeners.upgrade() {
                lock(&listeners).retain(|(k, _)| *k != key);
            }
        })
    }
}

/// The runner over a started [`GenerationService`].
pub struct Turns {
    book: Arc<TurnBook>,
    service: OnceLock<(GenerationService, CommandSender)>,
    sessions: Arc<Sessions>,
    folders: Folders,
    workspaces: Arc<Workspaces>,
    /// TS `chatTurnAdmission`: one per host, shared by every chat's turn admission.
    admission: ChatTurnAdmission,
    /// Per-turn extensions (`ask_user_question` over the Remote stream); set once by the host.
    extensions: OnceLock<Arc<crate::extensions::ServerExtensions>>,
}

impl Turns {
    /// A runner; [`Self::attach`] connects the service once it exists.
    pub fn new(book: Arc<TurnBook>, sessions: Arc<Sessions>, folders: Folders, workspaces: Arc<Workspaces>) -> Self {
        book.sessions.set(sessions.clone()).ok();
        Self {
            book,
            service: OnceLock::new(),
            sessions,
            folders,
            workspaces,
            admission: ChatTurnAdmission::new(ChatTurnAdmissionOptions::default()),
            extensions: OnceLock::new(),
        }
    }

    /// Wires the per-turn extensions the host's prompt source supplies.
    pub fn set_extensions(&self, extensions: Arc<crate::extensions::ServerExtensions>) {
        self.extensions.set(extensions).ok();
    }

    /// The host's admission, for lifecycle paths that must release a chat's lease.
    pub fn admission(&self) -> &ChatTurnAdmission {
        &self.admission
    }

    /// The started generation service, once attached (a phone's steer/follow-up admission).
    pub fn service(&self) -> Option<GenerationService> {
        self.service.get().map(|(service, _)| service.clone())
    }

    /// `llmClient.cancel(runId, "user_stop")` for a host-run control: the run's remote owner, so
    /// the phone's Stop and a desktop controller's Stop reach the same cancellation.
    pub fn cancel_host_run(&self, stream_id: &str) -> bool {
        let Some((_, commands)) = self.service.get() else { return false };
        let Some(owner) =
            lock(&self.book.routes).get(stream_id).map(|route| route.controller.owner.as_generation_owner())
        else {
            return false;
        };
        commands.send(AgentCommand::Cancel { stream_id: stream_id.to_owned(), owner, origin: CancelOrigin::UserStop })
    }

    /// The owner a run's questionnaire answers under.
    pub fn owner_document_for_run(&self, stream_id: &str) -> String {
        lock(&self.book.routes)
            .get(stream_id)
            .map_or_else(String::new, |route| route.controller.owner.document_id().to_owned())
    }

    /// Connects the started service.
    pub fn attach(&self, service: GenerationService, commands: CommandSender) {
        self.book.service.set(service.clone()).ok();
        self.service.set((service, commands)).ok();
    }

    fn owner_of(&self, owner_document_id: &str) -> Option<GenerationOwner> {
        lock(&self.book.owners)
            .contains_key(owner_document_id)
            .then(|| GenerationOwner { kind: GenerationOwnerKind::Remote, id: owner_document_id.to_owned() })
    }

    fn prepare(&self, chat_id: &str) -> String {
        let Ok(Some(chat)) = self.book.store.get(chat_id) else { return String::new() };
        let workspace_id = chat.get("workspaceId").and_then(Value::as_str).unwrap_or_default().to_owned();
        if !workspace_id.is_empty()
            && let Some(folder) = self.workspaces.folder(&workspace_id)
        {
            lock(&self.folders).insert(chat_id.to_owned(), (workspace_id.clone(), folder));
        }
        if self.sessions.is_open(chat_id) {
            return workspace_id;
        }
        // A fresh journal starts empty: the turn's prompt-time `syncChatMessagesToPiSession`
        // journals the saved history (with its visible markers) before the first request, so no
        // separate seed is installed here.
        workspace_id
    }
}

/// `createRemoteChatGenerationOwner({ deviceId, streamId, publish })` over the stream's owner:
/// both name the same `remote:<device>:<stream>` document, and events reach the stream journal.
/// (Production starts go through `aiden_remote_server::turn_start`, which creates the same owner.)
#[cfg(test)]
fn remote_owner(
    device_id: &str,
    stream_id: &str,
    stream: aiden_remote_host::streams::StreamOwner,
) -> Result<RemoteGenerationOwnerController, aiden_chat_orchestration::owner::InvalidRemoteIdentity> {
    let document_id = stream.document_id.clone();
    let controller = aiden_chat_orchestration::owner::create_remote_chat_generation_owner(
        device_id,
        stream_id,
        move |channel, payload| stream.send(channel, payload).map_err(|e| e.to_string()),
    )?;
    debug_assert_eq!(controller.owner.document_id(), document_id, "one remote owner identity");
    Ok(controller)
}

fn run_scope(scope: Option<ApprovalScope>) -> ToolApprovalScope {
    match scope {
        Some(ApprovalScope::Chat) => ToolApprovalScope::Chat,
        Some(ApprovalScope::Always) => ToolApprovalScope::Always,
        _ => ToolApprovalScope::Once,
    }
}

/// `aiden serve`'s half of the shared phone-turn start: the route its [`TurnBook`] sink reads.
impl RemoteTurnRoutes for Turns {
    fn prepare(&self, chat_id: &str) -> String {
        Turns::prepare(self, chat_id)
    }

    fn register(&self, start: &TurnStart, controller: Arc<RemoteGenerationOwnerController>) {
        if let Some(records) = self.book.run_records.get() {
            records.begin(&start.stream_id, &start.chat_id, RunRecordOrigin::Remote);
        }
        if let Some(events) = self.book.progress_events.get() {
            events.begin(&start.chat_id, &start.stream_id);
        }
        lock(&self.book.owners).insert(controller.owner.document_id().to_owned(), start.device_id.clone());
        lock(&self.book.routes).insert(
            start.stream_id.clone(),
            Route {
                controller,
                chat_id: start.chat_id.clone(),
                turn_id: start.turn_id.clone(),
                model: start.model_id.clone(),
            },
        );
    }

    fn forget(&self, stream_id: &str) {
        self.book.forget(stream_id);
    }
}

impl TurnRunner for Turns {
    /// TS `isChatBusy`: an admitted append lease is busy as well as a registered generation.
    fn is_busy(&self, chat_id: &str) -> bool {
        self.admission.is_admitted(chat_id) || self.service.get().is_some_and(|(service, _)| service.is_busy(chat_id))
    }

    fn start(&self, start: TurnStart) -> BoxFut<'_, Result<(), TurnRefusal>> {
        Box::pin(async move {
            let Some((service, commands)) = self.service.get() else {
                return Err(TurnRefusal::Failed("Aiden could not start this turn.".to_owned()));
            };
            let engine = RemoteTurnEngine {
                admission: &self.admission,
                service,
                commands,
                store: &self.book.store,
                clock: &self.book.clock,
                extensions: self.extensions.get(),
                log: Arc::new(|error| eprintln!("aiden-server: could not persist the initialization outcome: {error}")),
                // TS `aiden serve` (packages/cli) has no chat title service: a phone's chat
                // keeps the seed title its first message gave it.
                titles: None,
            };
            start_remote_turn(engine, self, start).await
        })
    }

    fn cancel(&self, stream_id: &str, owner_document_id: &str) -> bool {
        let matching_turn =
            lock(&self.book.routes).get(stream_id).map(|route| (route.chat_id.clone(), route.turn_id.clone()));
        let released_lease = matching_turn
            .is_some_and(|(chat_id, turn_id)| self.admission.release_matching(&chat_id, &turn_id, owner_document_id));
        let (Some((_, commands)), Some(owner)) = (self.service.get(), self.owner_of(owner_document_id)) else {
            return released_lease;
        };
        commands.send(AgentCommand::Cancel { stream_id: stream_id.to_owned(), owner, origin: CancelOrigin::UserStop })
            || released_lease
    }

    fn approve(
        &self,
        approval_id: &str,
        decision: ApprovalDecision,
        owner_document_id: &str,
        scope: Option<ApprovalScope>,
    ) -> bool {
        let (Some((_, commands)), Some(owner)) = (self.service.get(), self.owner_of(owner_document_id)) else {
            return false;
        };
        let decision = match decision {
            ApprovalDecision::Allow => RunDecision::Allow { scope: run_scope(scope) },
            ApprovalDecision::Deny => RunDecision::Deny,
        };
        commands.send(AgentCommand::Approve {
            approval_id: approval_id.to_owned(),
            owner,
            decision,
            reply: Box::new(|_| {}),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_chats::store::ChatStoreOptions;
    use aiden_core::{FakeClock, SequentialIds};
    use aiden_json::JsString;
    use aiden_remote_host::streams::{StreamOptions, StreamService};

    /// A finished stream leaves neither its route nor its owner entry behind, so the book does
    /// not grow with every phone turn.
    #[test]
    fn a_terminal_event_forgets_the_stream_route_and_owner() {
        let dir = tempfile::tempdir().unwrap();
        let clock: Arc<dyn Clock> = Arc::new(FakeClock::new(1_000));
        let ids: Arc<dyn IdSource> = Arc::new(SequentialIds::new(1, 1));
        let store = Arc::new(ChatStore::new(dir.path(), ChatStoreOptions::default()));
        let book = TurnBook::new(store, clock, ids);
        let streams = StreamService::new(StreamOptions::new(
            Arc::new(|| 1_000),
            Arc::new(|_, _| true),
            Arc::new(|_, _, _, _| true),
        ))
        .unwrap();
        for stream in ["stream-1", "stream-2"] {
            let owner = streams.create("device-1", stream, "chat-1", "turn-1").unwrap();
            lock(&book.owners).insert(owner.document_id.clone(), "device-1".to_owned());
            lock(&book.routes).insert(
                stream.to_owned(),
                Route {
                    controller: Arc::new(remote_owner("device-1", stream, owner).unwrap()),
                    chat_id: "chat-1".to_owned(),
                    turn_id: "turn-1".to_owned(),
                    model: "model-1".to_owned(),
                },
            );
        }
        book.emit(GenerationEvent {
            owner: GenerationOwner { kind: GenerationOwnerKind::Remote, id: "device-1".to_owned() },
            stream_id: "stream-1".to_owned(),
            body: GenerationEventBody::Done(GenerationEnd { cancelled: true, ..GenerationEnd::default() }),
        });
        assert!(!lock(&book.routes).contains_key("stream-1"));
        assert_eq!(lock(&book.owners).len(), 1, "only the live stream's owner remains");
        book.forget("stream-2");
        assert!(lock(&book.owners).is_empty());
        assert!(lock(&book.routes).is_empty());
    }

    /// The run is owned through `createRemoteChatGenerationOwner`: the generation owner the
    /// service sees is the hashed stream document, never the device id, and it publishes into
    /// the stream until terminal cleanup invalidates it.
    #[test]
    fn a_phone_turn_is_owned_by_the_hashed_remote_document() {
        let streams = StreamService::new(StreamOptions::new(
            Arc::new(|| 1_000),
            Arc::new(|_, _| true),
            Arc::new(|_, _, _, _| true),
        ))
        .unwrap();
        let owner = streams.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
        let document = owner.document_id.clone();
        let controller = remote_owner("device-1", "stream-1", owner).unwrap();
        let generation = controller.owner.as_generation_owner();
        assert_eq!(generation.kind, GenerationOwnerKind::Remote);
        assert_eq!(generation.id, document);
        assert!(generation.id.starts_with("remote:") && !generation.id.contains("device-1"));
        controller.invalidate();
        assert!(matches!(
            controller.owner.send("chat:delta", &aiden_json::json!({})),
            Err(aiden_chat_orchestration::owner::RemoteSendError::Inactive)
        ));
    }

    fn book_with_stream(dir: &std::path::Path, create_chat: bool) -> (Arc<TurnBook>, StreamService, Arc<ChatStore>) {
        let clock: Arc<dyn Clock> = Arc::new(FakeClock::new(1_000));
        let ids: Arc<dyn IdSource> = Arc::new(SequentialIds::new(1, 1));
        let store = Arc::new(ChatStore::new(dir, ChatStoreOptions::default()));
        if create_chat {
            store.create(aiden_chats::store::NewChat { id: Some("chat-1".to_owned()), ..Default::default() }).unwrap();
        }
        let book = TurnBook::new(store.clone(), clock, ids);
        let streams = StreamService::new(StreamOptions::new(
            Arc::new(|| 1_000),
            Arc::new(|_, _| true),
            Arc::new(|_, _, _, _| true),
        ))
        .unwrap();
        let owner = streams.create("device-1", "stream-1", "chat-1", "turn-1").unwrap();
        streams.mark_running("device-1", "stream-1").unwrap();
        lock(&book.owners).insert(owner.document_id.clone(), "device-1".to_owned());
        lock(&book.routes).insert(
            "stream-1".to_owned(),
            Route {
                controller: Arc::new(remote_owner("device-1", "stream-1", owner).unwrap()),
                chat_id: "chat-1".to_owned(),
                turn_id: "turn-1".to_owned(),
                model: "model-1".to_owned(),
            },
        );
        (book, streams, store)
    }

    fn emit(book: &TurnBook, body: GenerationEventBody) {
        book.emit(GenerationEvent {
            owner: GenerationOwner { kind: GenerationOwnerKind::Remote, id: "device-1".to_owned() },
            stream_id: "stream-1".to_owned(),
            body,
        });
    }

    /// `wakeTriageOnAttention(hostRunRegistry, chatTriage)`: a phone run that fails wakes its
    /// snoozed chat; one that completes leaves the snooze.
    #[test]
    fn a_failed_phone_run_wakes_its_snoozed_chat_and_a_completed_one_does_not() {
        let snooze = aiden_chats::triage::TriagePatch { snooze_until: Some(Some(50_000.0)), ..Default::default() };
        for (failed, woken) in [(false, false), (true, true)] {
            let dir = tempfile::tempdir().unwrap();
            let (book, _streams, _store) = book_with_stream(dir.path(), true);
            let triage = Arc::new(aiden_chats::ChatTriageStore::new(
                dir.path(),
                Some(Arc::new(FakeClock::new(1_000)) as Arc<dyn Clock>),
                None,
            ));
            triage.set("chat-1", &snooze, None).unwrap();
            let _wake = aiden_chats::triage::wake_triage_on_attention(
                book.clone() as Arc<dyn aiden_chats::triage::AttentionRunSource>,
                triage.clone(),
            );
            let end = GenerationEnd { content: Some(JsString::from("Reply")), ..GenerationEnd::default() };
            let body = if failed {
                GenerationEventBody::Error { message: "The model could not complete this response.".to_owned(), end }
            } else {
                GenerationEventBody::Done(end)
            };
            emit(&book, body);
            let snoozed = triage.get("chat-1").unwrap().and_then(|entry| entry.snoozed_until);
            assert_eq!(snoozed.is_none(), woken, "failed: {failed}");
        }
    }

    /// TS `chat:error` after `persistAssistant`: a failed phone turn keeps its partial text,
    /// failed timeline, `providerFailure` and model, so the phone shows the failure card.
    #[test]
    fn a_failed_turn_saves_its_partial_reply_and_provider_failure() {
        let dir = tempfile::tempdir().unwrap();
        let (book, _streams, store) = book_with_stream(dir.path(), true);
        let failure =
            aiden_json::json!({"version": 1, "category": "authentication", "attempts": 1, "retryExhausted": false});
        let timeline = aiden_json::json!({
            "version": 3, "generationId": "stream-1", "status": "failed", "startedAt": 900.0, "finishedAt": 1_000.0, "steps": [],
        });
        let end = GenerationEnd {
            content: Some(JsString::from("Partial")),
            provider_failure: Some(failure.clone()),
            timeline: Some(timeline.clone()),
            timeline_snapshot: Some(timeline),
            ..GenerationEnd::default()
        };
        emit(
            &book,
            GenerationEventBody::Error { message: "The model could not complete this response.".to_owned(), end },
        );
        let chat = store.get("chat-1").unwrap().unwrap();
        let messages = chat.get("messages").and_then(Value::as_array).unwrap();
        let reply = messages.last().and_then(Value::as_object).unwrap();
        assert_eq!(reply.get("content").and_then(Value::as_str), Some("Partial"));
        assert_eq!(reply.get("providerFailure"), Some(&failure));
        assert_eq!(reply.get("model").and_then(Value::as_str), Some("model-1"));
        assert_eq!(reply.get("timeline").and_then(|t| t.get("status")).and_then(Value::as_str), Some("failed"));
        assert_eq!(reply.get("turnStats").and_then(|t| t.get("startedAt")).and_then(Value::as_f64), Some(900.0));
    }

    /// TS: a reply that completed but could not be saved is reported as an error, never `done`.
    #[test]
    fn a_reply_that_cannot_be_saved_ends_the_stream_with_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let (book, streams, _store) = book_with_stream(dir.path(), false);
        let end = GenerationEnd { content: Some(JsString::from("Done reply")), ..GenerationEnd::default() };
        emit(&book, GenerationEventBody::Done(end));
        let status = streams.status("device-1", "stream-1").unwrap();
        assert_eq!(status.state, aiden_remote_host::streams::StreamState::Error);
    }

    /// Post-handoff `StartTurn` failure persists the empty failed assistant message through
    /// `persist_generation_initialization_terminal`, and leaves no leaked lease or route.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn post_handoff_start_failure_persists_terminal_assistant_and_releases_state() {
        let dir = tempfile::tempdir().unwrap();
        let clock: Arc<dyn Clock> = Arc::new(FakeClock::new(1_000));
        let ids: Arc<dyn IdSource> = Arc::new(SequentialIds::new(1, 1));
        let user_data = dir.path().join("userData");
        let config_dir = dir.path().join("aiden");
        let home = dir.path().join("home");
        std::fs::create_dir_all(user_data.join("chats")).unwrap();
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let store = Arc::new(ChatStore::new(user_data.join("chats"), ChatStoreOptions::default()));
        store
            .create(aiden_chats::store::NewChat {
                id: Some("chat-init-fail".to_owned()),
                workspace_id: Some("default".to_owned()),
                ..Default::default()
            })
            .unwrap();
        let stores = Arc::new(aiden_config::PortableConfigStores::new(
            aiden_config::ConfigRoots { portable: config_dir.clone(), user_data: user_data.clone(), home },
            aiden_config::StoreHooks::default(),
        ));
        let providers = crate::runtime::ProviderBook::new(stores.clone());
        let workspaces = Arc::new(Workspaces { stores: stores.clone() });
        let folders: Folders = Arc::default();
        let sessions = Arc::new(Sessions::new(user_data.clone(), clock.clone(), ids.clone()));
        let book = TurnBook::new(store.clone(), clock.clone(), ids.clone());
        let turns = Turns::new(book.clone(), sessions.clone(), Arc::clone(&folders), workspaces.clone());
        let runtime = crate::runtime::PiRuntime::new(clock.clone(), providers.clone());
        let tools = Arc::new(crate::runtime::WorkspaceTools {
            folders: Arc::clone(&folders),
            env: Vec::new(),
            clock: clock.clone(),
            skills: None,
            chat_workspace: None,
            background_jobs: Some(Arc::new(aiden_chat_orchestration::background_jobs::BackgroundJobs::new(
                user_data.clone(),
            ))),
            stores: Arc::clone(&stores),
            mcp: None,
        });
        let prompt = crate::runtime::Prompt {
            folders: Arc::clone(&folders),
            tools: Arc::clone(&tools),
            workspaces,
            memory: None,
            stable_heads: runtime.stable_heads(),
            skills: None,
            extensions: None,
            user_data: user_data.clone(),
            config_dir: config_dir.clone(),
            clock: clock.clone(),
            skills_enabled: None,
            git_branch: None,
            models: Arc::new(providers.clone()),
        };
        let limits = crate::runtime::Limits::open(&user_data, stores, clock.clone(), ids.clone());
        let service = GenerationService::new(aiden_chat_orchestration::ServiceDeps {
            runtime: Arc::new(runtime),
            models: Arc::new(providers),
            tools,
            prompts: Arc::new(prompt),
            approvals: Arc::new(crate::runtime::AskPolicy { folders }),
            rules: None,
            limits: Arc::new(limits),
            usage: None,
            spending: None,
            sessions,
            sink: book.clone(),
            provider_retry: aiden_compaction::ProviderRetry::default(),
            show_local_model_reasoning: None,
            clock,
            ids,
        });
        let commands = service.start();
        turns.attach(service, commands);

        let streams = StreamService::new(StreamOptions::new(
            Arc::new(|| 1_000),
            Arc::new(|_, _| true),
            Arc::new(|_, _, _, _| true),
        ))
        .unwrap();
        let owner = streams.create("device-1", "stream-fail", "chat-init-fail", "turn-fail").unwrap();
        let result = turns
            .start(TurnStart {
                device_id: "device-1".to_owned(),
                chat_id: "chat-init-fail".to_owned(),
                stream_id: "stream-fail".to_owned(),
                turn_id: "turn-fail".to_owned(),
                text: "Hello".to_owned(),
                message_id: "message-1".to_owned(),
                // Unconfigured provider makes `GenerationService::start_turn` fail post-handoff.
                provider_id: "missing-provider".to_owned(),
                model_id: "missing-model".to_owned(),
                thinking_level: None,
                owner,
                attachments: Vec::new(),
                skill: None,
                question_prompts_unavailable: false,
                approvals_unavailable: false,
                inline_visuals: None,
                lead_chat_turn: false,
                exclude_tool_names: std::collections::BTreeSet::new(),
            })
            .await;
        assert!(matches!(result, Err(TurnRefusal::Failed(_))));
        assert!(!turns.admission().is_admitted("chat-init-fail"));
        assert!(!lock(&book.routes).contains_key("stream-fail"));

        let chat = store.get("chat-init-fail").unwrap().unwrap();
        let messages = chat.get("messages").and_then(Value::as_array).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].get("role").and_then(Value::as_str), Some("assistant"));
        assert_eq!(messages[0].get("content").and_then(Value::as_str), Some(""));
        assert_eq!(messages[0].get("timeline").and_then(|t| t.get("status")).and_then(Value::as_str), Some("failed"));
    }
}
