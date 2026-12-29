//! What a person's Stop, turn and message in a running reply mean for the chat's helpers and
//! started chats, from every surface: the window and a paired phone (`cancel`, `personWroteTurn`
//! and `onPersonWrote` in `llm-client.ts`).

use std::sync::Arc;

use aiden_chat_orchestration::GenerationService;
use aiden_chat_orchestration::service::PersonTurnHook;
use aiden_core::Clock;
use aiden_remote_server::chats::SummaryTriage as _;

use crate::app::App;
use crate::child_chats::DesktopChildChats;
use crate::remote_api::window_inbox::WindowInbox;
use crate::subagents_ui::DesktopSubagentRuntime;

struct PersonTurns {
    subagents: Arc<DesktopSubagentRuntime>,
    child_chats: Arc<DesktopChildChats>,
    clock: Arc<dyn Clock>,
    runtime: tokio::runtime::Handle,
}

impl PersonTurns {
    fn now_ms(&self) -> u64 {
        self.clock.now_ms().max(0).cast_unsigned()
    }
}

impl PersonTurnHook for PersonTurns {
    /// `quietChat(chatId)` + `leadChatStopped(chatId)`.
    fn stopped(&self, chat_id: &str) {
        self.subagents.quiet_chat(chat_id);
        self.child_chats.on_lead_stopped(chat_id.to_owned(), &self.runtime);
    }

    /// `resumeChat(chatId)`, `leadChatResumed(chatId)` and `personTookOverStartedChat(chatId)`.
    fn wrote_turn(&self, chat_id: &str) {
        self.subagents.resume_chat(chat_id);
        self.child_chats.on_person_sent(chat_id.to_owned(), self.now_ms(), &self.runtime);
    }
}

/// Connects the chats' helpers and started chats to the person's Stop and messages.
pub(crate) fn connect(service: GenerationService, app: &App, runtime: &tokio::runtime::Handle) -> GenerationService {
    let services = &app.services;
    let inbox = WindowInbox {
        markers: Arc::clone(&app.read_marks.store),
        triage: Arc::clone(&app.inbox.triage_store),
        ui: services.ui.clone(),
    };
    let turns = Arc::new(PersonTurns {
        subagents: Arc::clone(&services.subagents),
        child_chats: Arc::clone(&services.child_chats),
        clock: Arc::clone(&app.env.clock),
        runtime: runtime.clone(),
    });
    let steered = Arc::clone(&turns);
    service.with_person_turns(turns).with_on_person_wrote(Arc::new(move |chat_id| {
        // A steer or follow-up is the person writing in the chat, so it ends a snooze, and a chat
        // another chat started is theirs from now on.
        steered.child_chats.on_person_steered(chat_id.to_owned(), steered.now_ms(), &steered.runtime);
        inbox.wake(chat_id).map(drop)
    }))
}
