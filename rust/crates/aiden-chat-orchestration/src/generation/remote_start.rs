//! `startGenerationAndMaybeTitle` around `llmClient.start` for a paired-device turn: the single
//! place both hosts (`aiden serve` and the desktop Remote host) register a phone's turn.
//!
//! The admission lease is handed to the generation registration (the `StartTurn` command) and
//! released there; a failed registration keeps the lease so the caller fails closed.

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_generation_core::contracts::{AgentCommand, AgentCommandError, GenerationOwner, StartTurnParams};

use super::initialization_terminal::{
    GenerationInitializationTerminalState, InitializationTerminalChatStore, InitializationTerminalStatus,
    PersistInitializationTerminalOptions, chat_store_initialization_terminal_append,
    persist_generation_initialization_terminal,
};
use super::start::{ChatGenerationStartDependencies, ChatGenerationStartParams, ChatTitleStartInput};
use crate::admission::{ChatTurnAdmission, ChatTurnLease, HandoffFailure};
use crate::service::CommandSender;
use crate::title::ChatTitleService;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The [`ChatGenerationStartDependencies`] a remote turn starts through.
pub struct RemoteGenerationStart {
    /// The host's one admission.
    pub admission: ChatTurnAdmission,
    /// The lease while registration has not happened yet (a failed registration keeps it).
    pub lease: Mutex<Option<ChatTurnLease>>,
    /// The generation service's commands.
    pub commands: CommandSender,
    /// The run's owner (`remote:<hashed stream>`).
    pub generation_owner: GenerationOwner,
    /// The turn's parameters, consumed by the registration.
    pub params: Mutex<Option<StartTurnParams>>,
    /// Chat.
    pub chat_id: String,
    /// Turn.
    pub turn_id: String,
    /// The lease's owner document id.
    pub owner_id: String,
    /// Whether `handoff` succeeded and submitted `StartTurn` (only post-handoff failures write a
    /// terminal initialization assistant message, as TS `llm-client.ts` does).
    handed_off: AtomicBool,
    /// A Stop ended the turn before it began: it is accepted, and gets no title.
    stopped: AtomicBool,
    /// The start's error, for the caller's refusal.
    refusal: Mutex<Option<AgentCommandError>>,
    /// `chatTitleService`: a started turn's first-turn title (`None`: the seed title stays).
    titles: Option<ChatTitleService>,
}

impl RemoteGenerationStart {
    /// A start for `chat_id`/`turn_id` owned by `owner_id`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        admission: ChatTurnAdmission,
        lease: ChatTurnLease,
        commands: CommandSender,
        generation_owner: GenerationOwner,
        params: StartTurnParams,
        chat_id: String,
        turn_id: String,
        owner_id: String,
    ) -> Self {
        Self {
            admission,
            lease: Mutex::new(Some(lease)),
            commands,
            generation_owner,
            params: Mutex::new(Some(params)),
            chat_id,
            turn_id,
            owner_id,
            handed_off: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            refusal: Mutex::default(),
            titles: None,
        }
    }

    /// Starts a model-generated title once the turn starts (`chatTitleService.startForFirstTurn`).
    #[must_use]
    pub fn with_titles(mut self, titles: Option<ChatTitleService>) -> Self {
        self.titles = titles;
        self
    }

    /// Takes the held lease, if any.
    pub fn take_lease(&self) -> Option<ChatTurnLease> {
        lock(&self.lease).take()
    }

    /// Takes the start's error, if registration failed.
    pub fn take_refusal(&self) -> Option<AgentCommandError> {
        lock(&self.refusal).take()
    }

    /// Whether the generation registered (only post-handoff failures persist a terminal message).
    pub fn was_handed_off(&self) -> bool {
        self.handed_off.load(Ordering::Acquire)
    }

    /// `turn.release()` + `turn.settleAsyncWork()`: a registration that never happened leaves
    /// nothing holding the chat.
    pub fn release_lease(&self) {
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
    ) -> Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>> {
        Box::pin(async move {
            let Some(params) = lock(&self.params).take() else { return false };
            let (tx, rx) = tokio::sync::oneshot::channel();
            // `chatTurnAdmission.handoff`: register the generation and release the append lease
            // as one synchronous operation.
            let registered = self.admission.handoff(&self.chat_id, &self.turn_id, &self.owner_id, |_skill, release| {
                let sent = self.commands.send(AgentCommand::StartTurn {
                    stream_id: stream_id.to_owned(),
                    owner: self.generation_owner.clone(),
                    params: Box::new(params),
                    reply: Box::new(move |result| {
                        // The prompt was handed to the generation: refund the skill charge
                        // the lease transferred, as the desktop start does (a dropped
                        // `release` never refunds, so every skill turn would keep a slot).
                        release.release();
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
                Ok(Ok(receipt)) => {
                    self.stopped.store(receipt.stopped, Ordering::Release);
                    true
                }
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

    fn start_title(&self, input: ChatTitleStartInput) {
        // `chatTitleService.startForFirstTurn`: the request runs on its own thread, so the
        // phone's start never waits for it. Without a title service the seed title stays.
        if let Some(titles) = self.titles.as_ref().filter(|_| !self.stopped.load(Ordering::Acquire)) {
            titles.start_for_first_turn(&input.chat_id, &input.provider_id, &input.model);
        }
    }
}

/// TS `persistGenerationInitializationTerminal` for a paired-device turn whose start failed after
/// handoff (the user message was already saved): the empty failed assistant message and its
/// timeline, once. Both hosts call it when [`RemoteGenerationStart::was_handed_off`] and the
/// refusal is a failure. A Stop that arrives while the turn is being prepared is no refusal: the
/// service answers with a receipt and ends the stream as cancelled.
pub async fn persist_remote_start_failure(
    store: Arc<aiden_chats::ChatStore>,
    clock: Arc<dyn aiden_core::Clock>,
    chat_id: &str,
    stream_id: &str,
    provider_id: &str,
    model: &str,
    on_unknown_outcome: Box<dyn FnMut(String) + Send>,
) {
    let Ok(Some(chat)) = store.get(chat_id) else { return };
    let workspace_id = chat.get("workspaceId").and_then(aiden_json::Value::as_str).map(str::to_owned);
    let store: Arc<dyn InitializationTerminalChatStore> = store;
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
        on_unknown_outcome,
        now_ms: Arc::new(move || clock.now_ms() as f64),
    })
    .await;
}
