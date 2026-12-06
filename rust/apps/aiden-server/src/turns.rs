//! Phone turns over `aiden-chat-orchestration`: the [`TurnRunner`] the chat service admits turns
//! through, and the [`GenerationSink`] that saves the reply and hands each event to its stream.
//! Every run is owned by the paired device's `createRemoteChatGenerationOwner` owner: its
//! generation identity is the hashed `remote:<device>:<stream>` document id, never the device id.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use aiden_chat_orchestration::generation::initialization_terminal::{
    GenerationInitializationTerminalState, InitializationTerminalChatStore, InitializationTerminalStatus,
    PersistInitializationTerminalOptions, chat_store_initialization_terminal_append,
    persist_generation_initialization_terminal,
};
use aiden_chat_orchestration::generation::start::{
    ChatGenerationStartDependencies, ChatGenerationStartParams, ChatTitleStartInput, start_generation_and_maybe_title,
};
use aiden_chat_orchestration::owner::{RemoteGenerationOwnerController, create_remote_chat_generation_owner};
use aiden_chat_orchestration::{
    ChatTurnAdmission, ChatTurnAdmissionOptions, ChatTurnLease, CommandSender, GenerationService, GenerationSink,
    HandoffFailure,
};
use aiden_chats::store::ChatStore;
use aiden_core::{Clock, IdSource};
use aiden_generation_core::contracts::{
    AgentCommand, AgentCommandError, ApprovalDecision as RunDecision, CancelOrigin, GenerationEnd, GenerationEvent,
    GenerationEventBody, GenerationOwner, GenerationOwnerKind, StartTurnParams,
};
use aiden_json::{JsString, Object, Value};
use aiden_remote_host::streams::StreamOwner;
use aiden_remote_host::streams::project::notification_of;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::dto::{ApprovalDecision, ApprovalScope};
use aiden_remote_server::chats::{TurnRefusal, TurnRunner, TurnStart};
use aiden_shared::tool_approval_scope::ToolApprovalScope;

use crate::catalog::Workspaces;
use crate::runtime::{Folders, Sessions};

struct Route {
    /// The run's remote owner; it publishes into the stream until invalidated.
    controller: RemoteGenerationOwnerController,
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
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl TurnBook {
    /// A book over the chat store.
    pub fn new(store: Arc<ChatStore>, clock: Arc<dyn Clock>, ids: Arc<dyn IdSource>) -> Arc<Self> {
        Arc::new(Self { routes: Mutex::default(), owners: Mutex::default(), store, clock, ids })
    }

    /// Drops a finished (or refused) stream's route and its owner entry, so the book holds only
    /// live streams.
    fn forget(&self, stream_id: &str) {
        if let Some(route) = lock(&self.routes).remove(stream_id) {
            lock(&self.owners).remove(route.controller.owner.document_id());
            // Terminal cleanup revokes the owner's authority (`controller.invalidate()`).
            route.controller.invalidate();
        }
    }

    /// Saves the settled reply (`persistAssistant`) and returns the saved chat; `Ok(None)` when
    /// the run left nothing to save.
    fn save_reply(&self, route: &Route, end: &GenerationEnd) -> Result<Option<Value>, String> {
        if !aiden_chat_orchestration::reply::should_save_reply(end) {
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
        self.store
            .append_message(&route.chat_id, &message, meta)
            .map(|chat| Some(Value::Object(chat)))
            .map_err(|e| e.to_string())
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
                match self.save_reply(route, end) {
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
        if let (Err(e), GenerationEventBody::Done(end)) = (&saved, &event.body) {
            event.body = GenerationEventBody::Error {
                message: format!("The response completed but could not be saved: {e}"),
                end: end.clone(),
            };
        }
        if let Some((channel, payload)) = notification_of(&event) {
            route.controller.owner.send(channel, &Value::Object(payload)).ok();
        }
        drop(routes);
        if terminal {
            self.forget(&event.stream_id);
        }
    }
}

/// `startGenerationAndMaybeTitle` around `llmClient.start` for a phone turn: the admission lease
/// is handed to the generation registration (the `StartTurn` command) and released there, the
/// start receipt is awaited, and a failed start is reported to the caller.
struct RemoteGenerationStart {
    admission: ChatTurnAdmission,
    /// The lease while registration has not happened yet (a failed registration keeps it).
    lease: Mutex<Option<ChatTurnLease>>,
    commands: CommandSender,
    generation_owner: GenerationOwner,
    params: Mutex<Option<StartTurnParams>>,
    chat_id: String,
    turn_id: String,
    owner_id: String,
    /// Whether `handoff` succeeded and submitted `StartTurn` (only post-handoff failures write a
    /// terminal initialization assistant message, as TS `llm-client.ts` does).
    handed_off: AtomicBool,
    /// The start's error, for the caller's refusal.
    refusal: Mutex<Option<AgentCommandError>>,
}

impl RemoteGenerationStart {
    fn take_lease(&self) -> Option<ChatTurnLease> {
        lock(&self.lease).take()
    }

    fn take_refusal(&self) -> Option<AgentCommandError> {
        lock(&self.refusal).take()
    }

    fn was_handed_off(&self) -> bool {
        self.handed_off.load(Ordering::Acquire)
    }

    /// `turn.release()` + `turn.settleAsyncWork()`: a registration that never happened leaves
    /// nothing holding the chat.
    fn release_lease(&self) {
        if let Some(lease) = self.take_lease() {
            drop(lease.release());
            drop(lease.settle_async_work(false));
        }
    }
}

impl Drop for RemoteGenerationStart {
    fn drop(&mut self) {
        self.release_lease();
    }
}

impl ChatGenerationStartDependencies for RemoteGenerationStart {
    fn start<'a>(
        &'a self,
        stream_id: &'a str,
        _params: &'a ChatGenerationStartParams,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async move {
            let Some(params) = lock(&self.params).take() else { return false };
            let (tx, rx) = tokio::sync::oneshot::channel();
            // `chatTurnAdmission.handoff`: register the generation and release the append lease
            // as one synchronous operation.
            let registered =
                self.admission.handoff(&self.chat_id, &self.turn_id, &self.owner_id, |_skill, _release| {
                    let sent = self.commands.send(AgentCommand::StartTurn {
                        stream_id: stream_id.to_owned(),
                        owner: self.generation_owner.clone(),
                        params: Box::new(params),
                        reply: Box::new(move |result| {
                            tx.send(result).ok();
                        }),
                    });
                    if sent {
                        Ok(())
                    } else {
                        Err(AgentCommandError::Failed("The background service is not running.".to_owned()))
                    }
                });
            match registered {
                Ok(true) => {
                    self.handed_off.store(true, Ordering::Release);
                    drop(self.take_lease());
                }
                Ok(false) => {
                    self.release_lease();
                    return false;
                }
                Err(HandoffFailure::Turn(error)) => {
                    *lock(&self.refusal) = Some(AgentCommandError::Failed(error.to_string()));
                    self.release_lease();
                    return false;
                }
                Err(HandoffFailure::Registration(error)) => {
                    *lock(&self.refusal) = Some(error);
                    self.release_lease();
                    return false;
                }
            }
            match rx.await {
                Ok(Ok(_)) => true,
                Ok(Err(error)) => {
                    *lock(&self.refusal) = Some(error);
                    false
                }
                Err(_) => {
                    *lock(&self.refusal) =
                        Some(AgentCommandError::Failed("Aiden could not start this turn.".to_owned()));
                    false
                }
            }
        })
    }

    fn start_title(&self, _input: ChatTitleStartInput) {
        // Model-generated chat titles are not ported for the server: the user message's
        // `auto_title` append seeds the title from its text, the state
        // `chatTitleService.startForFirstTurn` starts from.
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
}

impl Turns {
    /// A runner; [`Self::attach`] connects the service once it exists.
    pub fn new(book: Arc<TurnBook>, sessions: Arc<Sessions>, folders: Folders, workspaces: Arc<Workspaces>) -> Self {
        Self {
            book,
            service: OnceLock::new(),
            sessions,
            folders,
            workspaces,
            admission: ChatTurnAdmission::new(ChatTurnAdmissionOptions::default()),
        }
    }

    /// The host's admission, for lifecycle paths that must release a chat's lease.
    pub fn admission(&self) -> &ChatTurnAdmission {
        &self.admission
    }

    /// Connects the started service.
    pub fn attach(&self, service: GenerationService, commands: CommandSender) {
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
        let messages = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
        // The newest message is the user's turn the run adds itself.
        let history = &messages[..messages.len().saturating_sub(1)];
        // Hook-blocked prompts never reach the model (D11 seeds from the saved chat).
        let seed = aiden_chat_orchestration::history::history_seed(history);
        lock(&self.sessions.seeds).insert(chat_id.to_owned(), seed);
        workspace_id
    }

    /// TS `persistGenerationInitializationTerminal` for a phone turn whose start failed after the
    /// user message was saved: the empty failed assistant message and its timeline, once. A
    /// cancellation cannot interleave with the start here: the service handles `StartTurn` to
    /// completion before it reads a following `Cancel`.
    async fn persist_initialization_failure(&self, chat_id: &str, stream_id: &str, provider_id: &str, model: &str) {
        let Ok(Some(chat)) = self.book.store.get(chat_id) else { return };
        let workspace_id = chat.get("workspaceId").and_then(Value::as_str).map(str::to_owned);
        let store: Arc<dyn InitializationTerminalChatStore> = self.book.store.clone();
        let clock = self.book.clock.clone();
        let mut state = GenerationInitializationTerminalState::default();
        persist_generation_initialization_terminal(PersistInitializationTerminalOptions {
            state: &mut state,
            has_authoritative_chat: true,
            workspace_id,
            stream_id: stream_id.to_owned(),
            provider_id: provider_id.to_owned(),
            model: model.to_owned(),
            status: InitializationTerminalStatus::Failed,
            cancellation_origin: None,
            // The refused run is the only one this chat can have: the start receipt just failed
            // before any generation registered.
            is_current: Arc::new(|| true),
            append: chat_store_initialization_terminal_append(store, chat_id, None),
            on_unknown_outcome: Box::new(|error| {
                eprintln!("aiden-server: could not persist the initialization outcome: {error}");
            }),
            now_ms: Arc::new(move || clock.now_ms() as f64),
        })
        .await;
    }
}

/// `createRemoteChatGenerationOwner({ deviceId, streamId, publish })` over the stream's owner:
/// both name the same `remote:<device>:<stream>` document, and events reach the stream journal.
fn remote_owner(
    device_id: &str,
    stream_id: &str,
    stream: StreamOwner,
) -> Result<RemoteGenerationOwnerController, aiden_chat_orchestration::owner::InvalidRemoteIdentity> {
    let document_id = stream.document_id.clone();
    let controller = create_remote_chat_generation_owner(device_id, stream_id, move |channel, payload| {
        stream.send(channel, payload).map_err(|e| e.to_string())
    })?;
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
            let controller = remote_owner(&start.device_id, &start.stream_id, start.owner)
                .map_err(|_| TurnRefusal::Failed("Aiden could not start this turn.".to_owned()))?;
            let generation_owner = controller.owner.as_generation_owner();
            let owner_document_id = generation_owner.id.clone();
            let provider_id = start.provider_id.clone();
            let model_id = start.model_id.clone();
            // `beginChatTurn(chatId, turnId, ownerId)`: one lease per chat and none while the
            // chat already generates; a refusal is the phone's 409 `turn_already_active`.
            let Some(lease) = self.admission.try_begin(
                &start.chat_id,
                &start.turn_id,
                &owner_document_id,
                service.is_busy(&start.chat_id),
            ) else {
                controller.invalidate();
                return Err(TurnRefusal::Busy);
            };
            // `turn.onReleased(owner.owner.onInvalidated(turn.release))`: revoking the remote
            // owner while the lease is held revokes the lease too.
            let lease_for_invalidation = lease.clone();
            let unsubscribe = controller.owner.on_invalidated(move || {
                drop(lease_for_invalidation.release());
            });
            if let Err(error) = lease.on_released(move || {
                unsubscribe();
                Ok(())
            }) {
                controller.invalidate();
                drop(lease.release());
                drop(lease.settle_async_work(false));
                return Err(TurnRefusal::Failed(error.to_string()));
            }
            let workspace_id = self.prepare(&start.chat_id);
            // The chat service saved the user message before this call, so the lease's async
            // work is settled, as TS `turn.settleAsyncWork()` does before `chat:start`.
            if let Err(error) = lease.settle_async_work(false) {
                controller.invalidate();
                drop(lease.release());
                return Err(TurnRefusal::Failed(error.to_string()));
            }
            lock(&self.book.owners).insert(generation_owner.id.clone(), start.device_id.clone());
            lock(&self.book.routes).insert(
                start.stream_id.clone(),
                Route {
                    controller,
                    chat_id: start.chat_id.clone(),
                    turn_id: start.turn_id.clone(),
                    model: start.model_id.clone(),
                },
            );
            let params = StartTurnParams {
                chat_id: start.chat_id.clone(),
                provider_id: start.provider_id.clone(),
                model: start.model_id.clone(),
                thinking_level: start.thinking_level.clone(),
                content: JsString::from(start.text.clone()),
                attachments: Vec::new(),
                turn_id: Some(start.turn_id.clone()),
                extra: Object::new(),
            };
            let deps = RemoteGenerationStart {
                admission: self.admission.clone(),
                lease: Mutex::new(Some(lease)),
                commands: commands.clone(),
                generation_owner,
                params: Mutex::new(Some(params)),
                chat_id: start.chat_id.clone(),
                turn_id: start.turn_id.clone(),
                owner_id: owner_document_id,
                handed_off: AtomicBool::new(false),
                refusal: Mutex::default(),
            };
            let start_params = ChatGenerationStartParams {
                chat_id: start.chat_id.clone(),
                workspace_id,
                provider_id: provider_id.clone(),
                model: model_id.clone(),
            };
            // `startGenerationAndMaybeTitle`: only a started turn gets a title.
            let started = start_generation_and_maybe_title(&deps, &start.stream_id, &start_params).await;
            if started {
                return Ok(());
            }
            let refusal = deps.take_refusal();
            deps.release_lease();
            self.book.forget(&start.stream_id);
            // A start that failed after handoff (when the user message was already saved) writes
            // the terminal assistant message TS's initialization failure writes.
            if deps.was_handed_off() && matches!(refusal, Some(AgentCommandError::Failed(_))) {
                self.persist_initialization_failure(&start.chat_id, &start.stream_id, &provider_id, &model_id).await;
            }
            Err(match refusal {
                Some(AgentCommandError::Busy) => TurnRefusal::Busy,
                _ => TurnRefusal::Failed("Aiden could not start this turn.".to_owned()),
            })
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
                    controller: remote_owner("device-1", stream, owner).unwrap(),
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
                controller: remote_owner("device-1", "stream-1", owner).unwrap(),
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
        });
        let prompt = crate::runtime::Prompt {
            folders: Arc::clone(&folders),
            tools: Arc::clone(&tools),
            workspaces,
            memory: None,
            stable_heads: runtime.stable_heads(),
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
                // Unconfigured provider makes `GenerationService::start_turn` fail post-handoff.
                provider_id: "missing-provider".to_owned(),
                model_id: "missing-model".to_owned(),
                thinking_level: None,
                owner,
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
