//! A paired phone's turn start over a host's chat orchestration (TS `chats.start` →
//! `beginChatTurn` → `llmClient.start`): the one sequence `aiden serve` and the desktop Remote
//! host both run. Each host supplies only what differs ([`RemoteTurnRoutes`]): how it binds the
//! chat's workspace and journal, and where it keeps the live route its generation sink reads.

use std::sync::Arc;

use aiden_chat_orchestration::generation::remote_start::{RemoteGenerationStart, persist_remote_start_failure};
use aiden_chat_orchestration::generation::start::{ChatGenerationStartParams, start_generation_and_maybe_title};
use aiden_chat_orchestration::owner::{RemoteGenerationOwnerController, create_remote_chat_generation_owner};
use aiden_chat_orchestration::title::ChatTitleService;
use aiden_chat_orchestration::{ChatTurnAdmission, CommandSender, GenerationService};
use aiden_generation_core::contracts::{AgentCommandError, StartTurnParams};
use aiden_json::{JsString, Object, Value};

use crate::chats::{TurnRefusal, TurnStart};
use crate::turn_extensions::RemoteTurnExtensions;

/// What one host keeps for a phone's live turn.
pub trait RemoteTurnRoutes: Send + Sync {
    /// Binds the chat's workspace folder for the prompt and tools and seeds its journal from the
    /// saved history; returns the chat's workspace id (`""` when it has none).
    fn prepare(&self, chat_id: &str) -> String;
    /// Records the live route the host's generation sink publishes through, just before the
    /// generation registers.
    fn register(&self, start: &TurnStart, controller: Arc<RemoteGenerationOwnerController>);
    /// Drops the route of a start that did not register.
    fn forget(&self, stream_id: &str);
    /// The start failed and its terminal state (if any) is saved.
    fn start_failed(&self, _chat_id: &str, _stream_id: &str) {}
}

/// The host's started orchestration a phone's turn runs on.
pub struct RemoteTurnEngine<'a> {
    /// The host's one admission.
    pub admission: &'a ChatTurnAdmission,
    /// The started generation service.
    pub service: &'a GenerationService,
    /// Its commands.
    pub commands: &'a CommandSender,
    /// The chat store (a failed start's terminal assistant message).
    pub store: &'a Arc<aiden_chats::ChatStore>,
    /// Wall clock.
    pub clock: &'a Arc<dyn aiden_core::Clock>,
    /// A phone turn's `ask_user_question` prompts and tool policy.
    pub extensions: Option<&'a Arc<RemoteTurnExtensions>>,
    /// Reports an unknown terminal-persistence outcome.
    pub log: Arc<dyn Fn(String) + Send + Sync>,
    /// `chatTitleService`: a started turn's model-generated first-turn title (`None` keeps the
    /// seed title).
    pub titles: Option<ChatTitleService>,
}

fn failed() -> TurnRefusal {
    TurnRefusal::Failed("Aiden could not start this turn.".to_owned())
}

/// Starts a phone's turn: the device's `remote:<device>:<stream>` owner over the stream, one
/// admission lease per chat (a refusal is the phone's 409), the lease revoked with the owner, a
/// `skill` turn's prepared invocation held by the lease, the workspace and journal bound, then
/// `startGenerationAndMaybeTitle`. A start that failed after handoff writes TS's initialization
/// terminal assistant message.
pub async fn start_remote_turn(
    engine: RemoteTurnEngine<'_>,
    routes: &dyn RemoteTurnRoutes,
    start: TurnStart,
) -> Result<(), TurnRefusal> {
    let stream_owner = start.owner.clone();
    let controller =
        create_remote_chat_generation_owner(&start.device_id, &start.stream_id, move |channel, payload| {
            stream_owner.send(channel, payload).map_err(|error| error.to_string())
        })
        .map_err(|_| failed())?;
    debug_assert_eq!(controller.owner.document_id(), start.owner.document_id, "one remote owner identity");
    let controller = Arc::new(controller);
    let generation_owner = controller.owner.as_generation_owner();
    let owner_document_id = generation_owner.id.clone();
    // `beginChatTurn(chatId, turnId, ownerId)`: one lease per chat and none while the chat
    // already generates; a refusal is the phone's 409 `turn_already_active`.
    let Some(lease) = engine.admission.try_begin(
        &start.chat_id,
        &start.turn_id,
        &owner_document_id,
        engine.service.is_busy(&start.chat_id),
    ) else {
        controller.invalidate();
        return Err(TurnRefusal::Busy);
    };
    // `turn.onReleased(owner.owner.onInvalidated(turn.release))`: revoking the remote owner while
    // the lease is held revokes the lease too.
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
    // A `skill` turn: the lease holds the prepared invocation for handoff, as TS
    // `turn.reserveSkillPreparation()` + `turn.prepareSkillInvocation(prepared)`.
    if let Some(prepared) = start.skill.clone()
        && let Err(error) = lease.reserve_skill_preparation().and_then(|()| lease.prepare_skill_invocation(prepared))
    {
        controller.invalidate();
        drop(lease.release());
        drop(lease.settle_async_work(false));
        return Err(TurnRefusal::Failed(error.to_string()));
    }
    let workspace_id = routes.prepare(&start.chat_id);
    // The chat service saved the user message before this call, so the lease's async work is
    // settled, as TS `turn.settleAsyncWork()` does before `chat:start`.
    if let Err(error) = lease.settle_async_work(false) {
        controller.invalidate();
        drop(lease.release());
        return Err(TurnRefusal::Failed(error.to_string()));
    }
    // `ask_user_question` publishes into this stream and the tool policy is the remote
    // audience's while the phone's turn runs.
    if let Some(extensions) = engine.extensions {
        extensions.begin_turn(
            &start.chat_id,
            &start.stream_id,
            &owner_document_id,
            start.owner.clone(),
            start.question_prompts_unavailable,
        );
    }
    routes.register(&start, Arc::clone(&controller));
    let params = StartTurnParams {
        chat_id: start.chat_id.clone(),
        provider_id: start.provider_id.clone(),
        model: start.model_id.clone(),
        thinking_level: start.thinking_level.clone(),
        // A skill turn hands the generation its prepared prompt (the skill's instructions plus
        // the user's text); the saved message keeps only the text and the marker.
        content: JsString::from(match &start.skill {
            Some(prepared) => prepared.formatted_prompt.clone(),
            None => start.text.clone(),
        }),
        // The uploads this turn spent reach the model as the host's own attachments.
        attachments: start
            .attachments
            .iter()
            .filter_map(|attachment| aiden_json::from_value_ref(&Value::Object(attachment.clone())).ok())
            .collect(),
        turn_id: Some(start.turn_id.clone()),
        // The user message is saved before the run starts.
        visible_message_id: Some(start.message_id.clone()),
        extra: {
            // Revision 28: the turn's inline-visual preference (`inlineVisuals`), when the host
            // read one; a phone's visuals arrive as images (`visualAudience: remote`).
            let mut extra = Object::new();
            if let Some(mode) = &start.inline_visuals {
                extra.insert("inlineVisuals", mode.as_str().into());
            }
            if start.lead_chat_turn {
                extra.insert("leadChatTurn", Value::Bool(true));
            }
            if !start.exclude_tool_names.is_empty() {
                extra.insert(
                    "excludeToolNames",
                    Value::Array(start.exclude_tool_names.iter().map(|name| Value::from(name.as_str())).collect()),
                );
            }
            extra
        },
    };
    let deps = RemoteGenerationStart::new(
        engine.admission.clone(),
        lease,
        engine.commands.clone(),
        generation_owner,
        params,
        start.chat_id.clone(),
        start.turn_id.clone(),
        owner_document_id,
    )
    .with_titles(engine.titles.clone());
    let start_params = ChatGenerationStartParams {
        chat_id: start.chat_id.clone(),
        workspace_id,
        provider_id: start.provider_id.clone(),
        model: start.model_id.clone(),
    };
    // `startGenerationAndMaybeTitle`: only a started turn gets a title.
    if start_generation_and_maybe_title(&deps, &start.stream_id, &start_params).await {
        return Ok(());
    }
    let refusal = deps.take_refusal();
    deps.release_lease();
    routes.forget(&start.stream_id);
    if let Some(extensions) = engine.extensions {
        extensions.end_turn(&start.chat_id, &start.stream_id);
    }
    controller.invalidate();
    // A start that failed after handoff (the user message is already saved) writes the terminal
    // assistant message TS's initialization failure writes.
    if deps.was_handed_off() && matches!(refusal, Some(AgentCommandError::Failed(_))) {
        let log = Arc::clone(&engine.log);
        persist_remote_start_failure(
            Arc::clone(engine.store),
            Arc::clone(engine.clock),
            &start.chat_id,
            &start.stream_id,
            &start.provider_id,
            &start.model_id,
            Box::new(move |error| log(error)),
        )
        .await;
    }
    routes.start_failed(&start.chat_id, &start.stream_id);
    Err(match refusal {
        Some(AgentCommandError::Busy) => TurnRefusal::Busy,
        _ => failed(),
    })
}
