//! The Bots' conversations for paired phones: what they show, and what a phone may ask of them
//! (`botSessions` in packages/cli/src/remote-bots.ts:252-271).

use aiden_bot_runtime::bot_session_service::{BOTS_HELD_ELSEWHERE_MESSAGE, BotInputAttachment, BotSendInput};
use aiden_bots::routine_notifications::{BotNotificationFeed, BotNotificationFeedDeps};
use aiden_remote_server::bots::service::AidenRemoteBotService;
use aiden_remote_server::bots::session::{
    AidenRemoteBotSessionOptions, AidenRemoteBotSessionRuntime, AidenRemoteBotSessionService, BotSessionError,
    BotSessionServiceRuntime, BotSessionState, RuntimeConversation, RuntimeResumeOptions, RuntimeSendInput,
    RuntimeSendResult, SessionBotRegistry,
};

use super::super::*;
use super::presets::ServePresets;
use super::turns::{BotSendError, HELD_ELSEWHERE};

type Asked<T> = BoxFut<'static, Result<T, BotSessionError>>;

/// Why a Bot does not take what a phone asks of it.
fn phone_refusal(refused: BotSendError) -> BotSessionError {
    match refused.reason {
        // `aiden bots` has words of its own for these.
        Some(reason @ ("paused_by_person" | "needs_model" | "bot_busy" | "bot_paused")) => BotSessionError::new(reason),
        reason => BotSessionError::with_message(reason.unwrap_or_default(), refused.message),
    }
}

/// `asked`, with what to do when another Aiden has the Bots.
fn told_plainly<T: Send + 'static>(asked: Asked<T>) -> Asked<T> {
    Box::pin(async move {
        asked.await.map_err(|refused| {
            let elsewhere = refused.message == BOTS_HELD_ELSEWHERE_MESSAGE;
            if elsewhere { BotSessionError::with_message(refused.reason, HELD_ELSEWHERE) } else { refused }
        })
    })
}

/// The Bots' conversations, with what this server does around a request: a message waiting from an
/// earlier run is answered first, and the Bot's old chats stop with it.
struct ServeSessionRuntime {
    bots: Arc<CliBots>,
    service: Arc<BotSessionServiceRuntime>,
}

impl ServeSessionRuntime {
    /// Runs `ask`, then answers the messages that still wait and tells whoever watches the Bot.
    fn then_go_on<T: Send + 'static>(&self, bot_id: String, ask: Asked<T>) -> Asked<T> {
        let bots = Arc::clone(&self.bots);
        Box::pin(async move {
            let done = told_plainly(ask).await?;
            bots.answer_queued(&bot_id).await;
            bots.bot_changed(&bot_id);
            Ok(done)
        })
    }

    /// Runs `ask`, then stops the turns of the Bot's chats from before durable sessions.
    fn then_stop_old_chats(&self, bot_id: String, ask: Asked<BotSessionState>) -> Asked<BotSessionState> {
        let bots = Arc::clone(&self.bots);
        Box::pin(async move {
            let done = told_plainly(ask).await?;
            bots.stop_old_chats(&bot_id).await;
            bots.bot_changed(&bot_id);
            Ok(done)
        })
    }
}

impl AidenRemoteBotSessionRuntime for ServeSessionRuntime {
    fn send(&self, bot_id: String, input: RuntimeSendInput) -> Asked<RuntimeSendResult> {
        let bots = Arc::clone(&self.bots);
        Box::pin(async move {
            let images = input
                .attachments
                .into_iter()
                .map(|image| BotInputAttachment { mime_type: image.mime_type, data: image.data });
            let message = BotSendInput {
                request_id: Some(input.request_id),
                when_busy: input.when_busy,
                attachments: images.collect(),
                ..BotSendInput::new(input.text)
            };
            let sent = bots.accept(&bot_id, message).await.map_err(phone_refusal)?;
            Ok(RuntimeSendResult { submission_id: sent.submission_id, deduped: sent.deduped })
        })
    }

    fn resume(&self, bot_id: String, request_id: String, options: RuntimeResumeOptions) -> Asked<BotSessionState> {
        let (bots, service) = (Arc::clone(&self.bots), Arc::clone(&self.service));
        Box::pin(async move {
            bots.connect_to_resume(&bot_id).await.map_err(phone_refusal)?;
            told_plainly(service.resume(bot_id, request_id, options)).await
        })
    }

    fn dismiss(&self, bot_id: String, request_id: String) -> Asked<BotSessionState> {
        let dismissed = self.service.dismiss(bot_id.clone(), request_id);
        self.then_go_on(bot_id, dismissed)
    }

    fn stop(&self, bot_id: String) -> Asked<BotSessionState> {
        let (bots, service) = (Arc::clone(&self.bots), Arc::clone(&self.service));
        let asked_bot = bot_id.clone();
        let stopped = Box::pin(async move {
            // It would answer that the Bot does nothing.
            if bots.bot_service.is_held_elsewhere() {
                return Err(BotSessionError::with_message("unavailable", HELD_ELSEWHERE));
            }
            service.stop(asked_bot).await
        });
        self.then_stop_old_chats(bot_id, stopped)
    }

    fn pause(&self, bot_id: String, by: String) -> Asked<BotSessionState> {
        self.then_stop_old_chats(bot_id.clone(), self.service.pause(bot_id, by))
    }

    fn unpause(&self, bot_id: String) -> Asked<BotSessionState> {
        self.then_go_on(bot_id.clone(), self.service.unpause(bot_id))
    }

    fn state(&self, bot_id: String) -> Asked<BotSessionState> {
        told_plainly(self.service.state(bot_id))
    }

    fn conversation(&self, bot_id: String) -> Asked<Arc<dyn RuntimeConversation>> {
        told_plainly(self.service.conversation(bot_id))
    }

    fn quiet_inputs(&self, bot_id: String, submission_ids: Vec<String>) -> Asked<HashMap<String, bool>> {
        told_plainly(self.service.quiet_inputs(bot_id, submission_ids))
    }

    fn placed_submissions(&self, bot_id: String) -> Asked<HashMap<String, String>> {
        told_plainly(self.service.placed_submissions(bot_id))
    }

    fn withdraw(&self, bot_id: String, submission_id: String, person_only: bool) -> Asked<String> {
        let withdrawn = self.service.withdraw(bot_id.clone(), submission_id, person_only);
        self.then_go_on(bot_id, withdrawn)
    }
}

impl CliBots {
    /// What a phone reads and asks of the Bots' conversations. `bots` lists the Bots themselves, and
    /// `operations` remembers what phones asked.
    pub(in crate::serve_startup) fn remote_bot_sessions(
        self: &Arc<Self>,
        bots: Arc<AidenRemoteBotService>,
        operations: &OperationLedger,
    ) -> Arc<AidenRemoteBotSessionService> {
        self.host.bind(self);
        let persist = Some(Arc::clone(&operations.persist));
        let registry = SessionBotRegistry::new(bots, operations.ledger.clone(), persist, false);
        let runtime: Arc<dyn AidenRemoteBotSessionRuntime> = Arc::new(ServeSessionRuntime {
            bots: Arc::clone(self),
            service: Arc::new(BotSessionServiceRuntime::new(self.bot_service.clone())),
        });
        let (clock, feed_clock, names) =
            (Arc::clone(&self.clock), Arc::clone(&self.clock), Arc::clone(&self.bot_store));
        let host = Arc::clone(&self.host);
        let mut options = AidenRemoteBotSessionOptions::new(
            Arc::new(registry),
            Arc::new(move || {
                let runtime = Arc::clone(&runtime);
                Box::pin(async move { Ok(runtime) })
            }),
        )
        .with_approvals(Arc::new(self.approvals.clone()))
        .with_memory(Arc::new(Arc::clone(&self.host.memory)))
        .with_presets(Arc::new(ServePresets(Arc::clone(self))))
        .with_routine_notifications(Arc::new(BotNotificationFeed::new(BotNotificationFeedDeps {
            log: self.deliveries.log(),
            bot_name: Arc::new(move |id| {
                names.get(id).map(|bot| bot.map(|bot| bot.name)).map_err(|error| error.to_string())
            }),
            issue_kind: None,
            now: Arc::new(move || feed_clock.now_ms()),
        })))
        // A pause or unpause from `aiden bots` changes only the state; open phone streams hear it here.
        .with_state_changes(Arc::new(move |changed| host.on_state(Arc::new(move |bot_id, _| changed(bot_id)))))
        .with_default_timezone(Arc::new(aiden_schedule::tz::system_timezone))
        .with_on_report(Arc::new(|bot_id, error| {
            eprintln!(
                "aiden: Bot {bot_id} on a phone: {}",
                aiden_shared::redaction::redact_diagnostic_text(&error.to_string())
            );
        }))
        .with_now(Arc::new(move || clock.now_ms()));
        if let Some(routines) = self.routine_host() {
            options = options
                .with_routines(Arc::new(routines.routines.clone()))
                .with_proposals(Arc::new(routines.proposals.clone()));
        }
        Arc::new(AidenRemoteBotSessionService::new(options))
    }
}
