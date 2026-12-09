//! The per-turn Pi extensions and tool policy a paired phone's chat turn runs with on any host
//! (`llm-client.ts` `generationExtensions` + `chatTurnToolRefusal` for a `remoteOwner`): `aiden
//! serve` uses it for every turn and the desktop for the turns its paired phones start.
//!
//! A phone's turn is a remote turn: `ask_user_question` is declared
//! (`shouldEnableAskUserQuestionExtension` with `remoteOwner`), its prompts go through one
//! host [`AskUserQuestionCoordinator`] that publishes `chat:questionnaire` into the turn's Remote
//! stream, and the stream service's `respondQuestion` settles them. A device that never
//! negotiated `questions:respond` keeps the tool declared and has its call refused
//! (`questionPromptsUnavailable`), so the chat's tool list never changes with who started it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use aiden_agent_runtime::RuntimeExtension;
use aiden_composer_core::ask_user_question::{AskUserQuestionPrompt, AskUserQuestionResponse};
use aiden_extensions::ask_user_question::{
    AskQuestionHandler, AskUserQuestionCoordinator, AskUserQuestionExtensionScope, AskUserQuestionRespondOutcome,
    QuestionRequestDescriptor, create_ask_user_question_extension, resolve_ask_user_question_timeout_ms,
    should_enable_ask_user_question_extension,
};
use aiden_extensions::chat_turn_tool_policy::{
    ChatToolSurface, ChatTurnAudienceOptions, ChatTurnAudienceParams, chat_turn_audience_for, chat_turn_tool_refusal,
};
use aiden_json::{Object, Value};
use aiden_remote_host::streams::StreamOwner;

/// Who one chat's current turn serves.
#[derive(Clone)]
struct TurnAudience {
    stream_id: String,
    owner_document_id: String,
    question_prompts_unavailable: bool,
}

/// `chatTurnToolRefusal`'s per-turn check (`aiden_chat_orchestration::service::TurnToolRefusalFn`):
/// the refusal message for a tool name, `None` when the tool may run.
pub type TurnToolRefusalFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// A host's remote per-turn extensions: the question coordinator and each chat's remote turn
/// audience.
pub struct RemoteTurnExtensions {
    coordinator: AskUserQuestionCoordinator,
    /// Stream id → the Remote owner its questionnaires publish through.
    owners: Mutex<HashMap<String, StreamOwner>>,
    /// Chat id → its current turn's audience.
    audiences: Mutex<HashMap<String, TurnAudience>>,
    /// Prompt id → (chat id, prompt) for every published, unsettled phone question
    /// (`pendingQuestionForChat`).
    pending: Mutex<HashMap<String, (String, AskUserQuestionPrompt)>>,
    /// `remote:approval-changed`: told `(chat id, prompt id)` when a phone question is published
    /// or settles, so the host's window can show it and drop it.
    question_listener: OnceLock<QuestionListener>,
}

/// Told `(chat id, prompt id)` when a phone question is published or settles.
pub type QuestionListener = Arc<dyn Fn(&str, &str) + Send + Sync>;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `AskUserQuestionPromptV1` on the wire (`chat:questionnaire`).
fn prompt_value(prompt: &AskUserQuestionPrompt) -> Value {
    let mut o = Object::new();
    o.insert("version", 1.0.into());
    o.insert("promptId", prompt.prompt_id.as_str().into());
    o.insert("streamId", prompt.stream_id.as_str().into());
    o.insert("toolCallId", prompt.tool_call_id.as_str().into());
    o.insert("questions", aiden_remote_host::streams::service::questions_value(&prompt.questions));
    if let Some(expires_at) = &prompt.expires_at {
        o.insert("expiresAt", expires_at.as_str().into());
    }
    Value::Object(o)
}

/// `AskUserQuestionResponseV1` on the wire.
fn response_value(response: &AskUserQuestionResponse) -> Value {
    let mut o = Object::new();
    o.insert("version", 1.0.into());
    o.insert("promptId", response.prompt_id.as_str().into());
    o.insert("cancelled", response.cancelled.into());
    o.insert("answers", Value::Array(response.answers.iter().map(|answer| answer.to_value()).collect()));
    Value::Object(o)
}

impl RemoteTurnExtensions {
    /// A host's extensions with one question coordinator.
    pub fn new() -> Arc<Self> {
        Arc::new_cyclic(|this: &Weak<Self>| {
            let publisher = this.clone();
            let settler = this.clone();
            let coordinator = AskUserQuestionCoordinator::new(
                Arc::new(move |prompt: &AskUserQuestionPrompt| {
                    let this = publisher.upgrade().ok_or_else(|| "The host stopped.".to_owned())?;
                    let owner = lock(&this.owners).get(&prompt.stream_id).cloned();
                    let owner = owner.ok_or_else(|| "The questionnaire's stream is gone.".to_owned())?;
                    owner.send("chat:questionnaire", &prompt_value(prompt)).map_err(|error| error.to_string())?;
                    let chat_id = lock(&this.audiences)
                        .iter()
                        .find(|(_, audience)| audience.stream_id == prompt.stream_id)
                        .map(|(chat_id, _)| chat_id.clone());
                    if let Some(chat_id) = chat_id {
                        lock(&this.pending).insert(prompt.prompt_id.clone(), (chat_id.clone(), prompt.clone()));
                        this.notify(&chat_id, &prompt.prompt_id);
                    }
                    Ok(())
                }),
                Some(Arc::new(move |prompt_id: &str, _response: &AskUserQuestionResponse, _by| {
                    let Some(this) = settler.upgrade() else { return };
                    let settled = lock(&this.pending).remove(prompt_id);
                    if let Some((chat_id, _)) = settled {
                        this.notify(&chat_id, prompt_id);
                    }
                })),
                None,
            );
            Self {
                coordinator,
                owners: Mutex::default(),
                audiences: Mutex::default(),
                pending: Mutex::default(),
                question_listener: OnceLock::new(),
            }
        })
    }

    fn notify(&self, chat_id: &str, prompt_id: &str) {
        if let Some(listener) = self.question_listener.get() {
            listener(chat_id, prompt_id);
        }
    }

    /// Installs the host window's `remote:approval-changed` listener (set once).
    pub fn set_question_listener(&self, listener: QuestionListener) {
        self.question_listener.set(listener).ok();
    }

    /// `pendingQuestionForChat`: the chat's published, unsettled phone question, if any.
    pub fn pending_question_for_chat(&self, chat_id: &str) -> Option<AskUserQuestionPrompt> {
        lock(&self.pending).values().find(|(chat, _)| chat == chat_id).map(|(_, prompt)| prompt.clone())
    }

    /// `respondQuestionFromHost`: the host's own window answers a phone turn's question with host
    /// authority. Refused when the prompt is not pending or belongs to another chat.
    pub fn respond_question_from_host(&self, chat_id: &str, prompt_id: &str, response: &Value) -> bool {
        let owned = lock(&self.pending).get(prompt_id).is_some_and(|(chat, _)| chat == chat_id);
        owned && self.coordinator.respond_as_host(prompt_id, response) == AskUserQuestionRespondOutcome::Answered
    }

    /// Records the turn a phone (or a lead chat) just started on `chat_id`.
    pub fn begin_turn(
        &self,
        chat_id: &str,
        stream_id: &str,
        owner_document_id: &str,
        owner: StreamOwner,
        question_prompts_unavailable: bool,
    ) {
        lock(&self.owners).retain(|_, owner| !owner.is_invalidated());
        lock(&self.owners).insert(stream_id.to_owned(), owner);
        lock(&self.audiences).insert(
            chat_id.to_owned(),
            TurnAudience {
                stream_id: stream_id.to_owned(),
                owner_document_id: owner_document_id.to_owned(),
                question_prompts_unavailable,
            },
        );
    }

    /// Forgets `chat_id`'s remote audience once its turn on `stream_id` settled, so a later turn
    /// the desktop window starts on the same chat runs with the window's own extensions. A newer
    /// turn's audience is kept.
    pub fn end_turn(&self, chat_id: &str, stream_id: &str) {
        let mut audiences = lock(&self.audiences);
        if audiences.get(chat_id).is_some_and(|audience| audience.stream_id == stream_id) {
            audiences.remove(chat_id);
        }
        drop(audiences);
        lock(&self.owners).remove(stream_id);
    }

    /// Whether `chat_id`'s current turn was started by a paired phone.
    pub fn is_remote_turn(&self, chat_id: &str) -> bool {
        lock(&self.audiences).contains_key(chat_id)
    }

    /// The stream service's `respondQuestion(promptId, response, ownerDocumentId)`.
    pub fn respond_question(
        &self,
        prompt_id: &str,
        response: &AskUserQuestionResponse,
        owner_document_id: &str,
    ) -> bool {
        self.coordinator.respond(prompt_id, &response_value(response), owner_document_id)
    }

    /// The same settlement over an already-wire-shaped response: a host-run control
    /// (`/runs/{id}/questions/{promptId}/respond`) hands the coordinator the client's answers.
    pub fn respond_question_value(&self, prompt_id: &str, response: &Value, owner_document_id: &str) -> bool {
        self.coordinator.respond(prompt_id, response, owner_document_id)
    }

    /// The chat's per-turn runtime extensions.
    pub fn turn_extensions(&self, chat_id: &str) -> Vec<Arc<dyn RuntimeExtension>> {
        let Some(audience) = lock(&self.audiences).get(chat_id).cloned() else { return Vec::new() };
        let offered = should_enable_ask_user_question_extension(&AskUserQuestionExtensionScope {
            usage_source: Some("chat".to_owned()),
            remote_owner: true,
            ..AskUserQuestionExtensionScope::default()
        });
        if !offered {
            return Vec::new();
        }
        let coordinator = self.coordinator.clone();
        let handler: AskQuestionHandler = Arc::new(move |tool_call_id, questions, signal, timeout_seconds| {
            // A remote owner is unattended: the Remote lifetime caps the wait.
            let timeout_ms = resolve_ask_user_question_timeout_ms(timeout_seconds, true, None);
            coordinator.request(
                QuestionRequestDescriptor {
                    stream_id: audience.stream_id.clone(),
                    tool_call_id,
                    questions,
                    timeout_ms,
                },
                audience.owner_document_id.clone(),
                Some(signal),
            )
        });
        vec![create_ask_user_question_extension(handler)]
    }

    /// `chatTurnToolRefusal(chatToolSurface, chatTurnAudienceFor(options, params))`: a remote turn
    /// is a remote audience, and a device without question prompts refuses `ask_user_question`.
    pub fn turn_tool_refusal(&self, chat_id: &str) -> Option<TurnToolRefusalFn> {
        let audience = lock(&self.audiences).get(chat_id).cloned()?;
        let surface = ChatToolSurface { usage_source: Some("chat".to_owned()), ..ChatToolSurface::default() };
        let turn = chat_turn_audience_for(
            &ChatTurnAudienceOptions {
                visual_audience: Some("remote".to_owned()),
                question_prompts_unavailable: audience.question_prompts_unavailable,
                ..ChatTurnAudienceOptions::default()
            },
            &ChatTurnAudienceParams::default(),
        );
        let refusal = chat_turn_tool_refusal(surface, turn);
        Some(Arc::new(move |name: &str| refusal(name, &Value::Null)))
    }
}
