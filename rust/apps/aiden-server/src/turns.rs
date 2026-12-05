//! Phone turns over `aiden-chat-orchestration`: the [`TurnRunner`] the chat service admits turns
//! through, and the [`GenerationSink`] that saves the reply and hands each event to its stream.
//! Every run is owned by `GenerationOwner::Remote(device_id)`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use aiden_chat_orchestration::{CommandSender, GenerationService, GenerationSink};
use aiden_chats::store::ChatStore;
use aiden_core::{Clock, IdSource};
use aiden_generation_core::contracts::{
    AgentCommand, AgentCommandError, ApprovalDecision as RunDecision, CancelOrigin, GenerationEnd, GenerationEvent,
    GenerationEventBody, GenerationOwner, GenerationOwnerKind, StartTurnParams,
};
use aiden_json::{JsString, Object, Value};
use aiden_remote_host::streams::StreamOwner;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::dto::{ApprovalDecision, ApprovalScope};
use aiden_remote_server::chats::{TurnRefusal, TurnRunner, TurnStart};
use aiden_shared::tool_approval_scope::ToolApprovalScope;

use crate::catalog::Workspaces;
use crate::runtime::{Folders, Sessions};

struct Route {
    owner: StreamOwner,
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
            lock(&self.owners).remove(&route.owner.document_id);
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
        route.owner.publish(&event).ok();
        drop(routes);
        if terminal {
            self.forget(&event.stream_id);
        }
    }
}

/// The runner over a started [`GenerationService`].
pub struct Turns {
    book: Arc<TurnBook>,
    service: OnceLock<(GenerationService, CommandSender)>,
    sessions: Arc<Sessions>,
    folders: Folders,
    workspaces: Arc<Workspaces>,
}

impl Turns {
    /// A runner; [`Self::attach`] connects the service once it exists.
    pub fn new(book: Arc<TurnBook>, sessions: Arc<Sessions>, folders: Folders, workspaces: Arc<Workspaces>) -> Self {
        Self { book, service: OnceLock::new(), sessions, folders, workspaces }
    }

    /// Connects the started service.
    pub fn attach(&self, service: GenerationService, commands: CommandSender) {
        self.service.set((service, commands)).ok();
    }

    fn owner_of(&self, owner_document_id: &str) -> Option<GenerationOwner> {
        let device = lock(&self.book.owners).get(owner_document_id).cloned()?;
        Some(GenerationOwner { kind: GenerationOwnerKind::Remote, id: device })
    }

    fn prepare(&self, chat_id: &str) {
        let Ok(Some(chat)) = self.book.store.get(chat_id) else { return };
        if let Some(workspace) = chat.get("workspaceId").and_then(Value::as_str)
            && let Some(folder) = self.workspaces.folder(workspace)
        {
            lock(&self.folders).insert(chat_id.to_owned(), (workspace.to_owned(), folder));
        }
        if self.sessions.is_open(chat_id) {
            return;
        }
        let messages = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
        // The newest message is the user's turn the run adds itself.
        let history = &messages[..messages.len().saturating_sub(1)];
        // Hook-blocked prompts never reach the model (D11 seeds from the saved chat).
        let seed = aiden_chat_orchestration::history::history_seed(history);
        lock(&self.sessions.seeds).insert(chat_id.to_owned(), seed);
    }
}

fn run_scope(scope: Option<ApprovalScope>) -> ToolApprovalScope {
    match scope {
        Some(ApprovalScope::Chat) => ToolApprovalScope::Chat,
        Some(ApprovalScope::Always) => ToolApprovalScope::Always,
        _ => ToolApprovalScope::Once,
    }
}

impl TurnRunner for Turns {
    fn is_busy(&self, chat_id: &str) -> bool {
        self.service.get().is_some_and(|(service, _)| service.is_busy(chat_id))
    }

    fn start(&self, start: TurnStart) -> BoxFut<'_, Result<(), TurnRefusal>> {
        Box::pin(async move {
            let Some((_, commands)) = self.service.get() else {
                return Err(TurnRefusal::Failed("Aiden could not start this turn.".to_owned()));
            };
            self.prepare(&start.chat_id);
            let owner_document = start.owner.document_id.clone();
            lock(&self.book.owners).insert(owner_document, start.device_id.clone());
            lock(&self.book.routes).insert(
                start.stream_id.clone(),
                Route {
                    owner: start.owner,
                    chat_id: start.chat_id.clone(),
                    turn_id: start.turn_id.clone(),
                    model: start.model_id.clone(),
                },
            );
            let (tx, rx) = tokio::sync::oneshot::channel();
            let params = StartTurnParams {
                chat_id: start.chat_id.clone(),
                provider_id: start.provider_id,
                model: start.model_id,
                thinking_level: start.thinking_level,
                content: JsString::from(start.text),
                attachments: Vec::new(),
                turn_id: Some(start.turn_id),
                extra: Object::new(),
            };
            let sent = commands.send(AgentCommand::StartTurn {
                stream_id: start.stream_id.clone(),
                owner: GenerationOwner { kind: GenerationOwnerKind::Remote, id: start.device_id },
                params: Box::new(params),
                reply: Box::new(move |result| {
                    tx.send(result).ok();
                }),
            });
            let result = if sent { rx.await.ok() } else { None };
            match result {
                Some(Ok(_)) => Ok(()),
                other => {
                    self.book.forget(&start.stream_id);
                    Err(match other {
                        Some(Err(AgentCommandError::Busy)) => TurnRefusal::Busy,
                        _ => TurnRefusal::Failed("Aiden could not start this turn.".to_owned()),
                    })
                }
            }
        })
    }

    fn cancel(&self, stream_id: &str, owner_document_id: &str) -> bool {
        let (Some((_, commands)), Some(owner)) = (self.service.get(), self.owner_of(owner_document_id)) else {
            return false;
        };
        commands.send(AgentCommand::Cancel { stream_id: stream_id.to_owned(), owner, origin: CancelOrigin::UserStop })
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
                    owner,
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
            Route { owner, chat_id: "chat-1".to_owned(), turn_id: "turn-1".to_owned(), model: "model-1".to_owned() },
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
}
