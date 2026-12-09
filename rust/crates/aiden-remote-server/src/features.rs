//! `aidenRemoteServerFeatures` (`main/services/aiden-remote-router.ts`): the `/server.features`
//! one device is told about. Every shipped client refuses a list longer than
//! `AIDEN_REMOTE_MAX_SERVER_FEATURES`, so each audience hears only the tokens its clients can
//! use: app controls, read aloud, speech upload and provider creation are phone surfaces, and the
//! host-wide run vocabulary is desktop-only.
//!
//! The support struct exists apart from [`crate::router::RouterDeps`] so the desktop and
//! `aiden serve` can describe exactly which surfaces they wire, and so the feature budget is
//! testable without a listener.

/// `AidenRemoteServerFeatureSupport`: which surfaces the host wires.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServerFeatureSupport {
    /// Chat UI panels (`GET`/`POST /chats/{chatId}/controls/{panelId}`).
    pub app_controls_enabled: bool,
    /// Peer project clone (`workspace-clone-v1`).
    pub workspace_clone: bool,
    /// Desktop-to-desktop peer routes (`peer-routes-v1`).
    pub peer_routes: bool,
    /// Provider creation (`POST /providers`).
    pub providers: bool,
    /// Read Aloud (`tts-v1`).
    pub read_aloud: bool,
    /// Speech upload gzip (`speech-request-gzip-v1`).
    pub speech: bool,
    /// Chat summaries (`chat-summaries-v1`).
    pub chat_summaries: bool,
    /// Read markers (`chat-read-state-v1`).
    pub read_state: bool,
    /// Inbox triage (`chat-triage-v1`).
    pub triage: bool,
    /// Revision 52 Inbox signals (desktop-only token).
    pub inbox_signals: bool,
    /// Chat tasks (`chat-tasks-v1`).
    pub tasks: bool,
    /// Agent roster (`chat-agents-v1`).
    pub agents: bool,
    /// Agent interrupt (`chat-agent-interrupt-v1`).
    pub agent_interrupt: bool,
    /// Stream input (`chat-run-input-v1`).
    pub run_input: bool,
    /// Host question prompts (`chat-question-prompts-v1`).
    pub question_prompts: bool,
    /// Chat skills (`chat-skills-v1`).
    pub skills: bool,
    /// Message window (`chat-messages-window-v1`, `chat-messages-window-metadata-v1`).
    pub messages_window: bool,
    /// Inline visuals (`chat-visuals-v1`).
    pub visuals: bool,
    /// Visual viewer (`chat-visual-viewer-v1`).
    pub visual_viewer: bool,
    /// Browser recordings (`chat-browser-recordings-v1`).
    pub browser_recordings: bool,
    /// Chat forks (`chat-fork-v1`).
    pub fork: bool,
    /// Fork summaries (`chat-fork-summary-v1`).
    pub fork_summary: bool,
    /// Composer context meter (`chat-context-pressure-v1`).
    pub context_pressure: bool,
    /// Host feed (`host-events-v1`).
    pub host_events: bool,
    /// Host runs (`run-streams-v1`, `run-control-v1`).
    pub runs: bool,
    /// Pairing requests (`pairing-requests-v1`).
    pub pairing_requests: bool,
    /// Bot delete (`bot-delete-v1`).
    pub bot_delete: bool,
    /// Durable Bot sessions (`bot-durable-session-v1`).
    pub bot_sessions: bool,
    /// Bot routines (`bot-routines-v1`).
    pub bot_routines: bool,
    /// Bot connection requests (`bot-connection-requests-v1`).
    pub bot_connection_requests: bool,
    /// Bot presets (`bot-presets-v1`).
    pub bot_presets: bool,
    /// Bot memory (`bot-memory-v1`).
    pub bot_memory: bool,
    /// Bot proactivity (`bot-proactive-v1`).
    pub bot_proactive: bool,
    /// Bot chat activity (`bot-activity-v1`).
    pub bot_activity: bool,
    /// Bot attachments (`bot-attachments-v1`).
    pub bot_attachments: bool,
    /// Spending limits (`spending-limits-v1`).
    pub spending: bool,
    /// The phone simulator viewer (`mobile-simulators-v1`).
    pub mobile_simulators: bool,
}

impl ServerFeatureSupport {
    /// Every support flag on, for the budget test (the TS `new Proxy({}, { get: () => true })`).
    pub fn everything() -> Self {
        Self {
            app_controls_enabled: true,
            workspace_clone: true,
            peer_routes: true,
            providers: true,
            read_aloud: true,
            speech: true,
            chat_summaries: true,
            read_state: true,
            triage: true,
            inbox_signals: true,
            tasks: true,
            agents: true,
            agent_interrupt: true,
            run_input: true,
            question_prompts: true,
            skills: true,
            messages_window: true,
            visuals: true,
            visual_viewer: true,
            browser_recordings: true,
            fork: true,
            fork_summary: true,
            context_pressure: true,
            host_events: true,
            runs: true,
            pairing_requests: true,
            bot_delete: true,
            bot_sessions: true,
            bot_routines: true,
            bot_connection_requests: true,
            bot_presets: true,
            bot_memory: true,
            bot_proactive: true,
            bot_activity: true,
            bot_attachments: true,
            spending: true,
            mobile_simulators: true,
        }
    }
}

/// `aidenRemoteServerFeatures(device, support)`: the feature tokens `device` is told about, in
/// TS order.
pub fn server_features(
    device_type: &aiden_remote_host::state::DeviceType,
    support: &ServerFeatureSupport,
) -> Vec<&'static str> {
    let desktop = device_type.is_desktop();
    let phone = !desktop;
    let mut out: Vec<&'static str> = Vec::new();
    if phone && support.app_controls_enabled {
        out.push("chat-ui-panels-enabled-v1");
    }
    if desktop && support.workspace_clone {
        out.push("workspace-clone-v1");
    }
    if desktop && support.peer_routes {
        out.push("peer-routes-v1");
    }
    if phone && support.providers {
        out.push("providers-create-v1");
    }
    if phone && support.read_aloud {
        out.push("tts-v1");
    }
    if phone && support.speech {
        out.push("speech-request-gzip-v1");
    }
    if support.chat_summaries {
        out.push("chat-summaries-v1");
    }
    if support.read_state {
        out.push("chat-read-state-v1");
    }
    // Inbox triage (revision 52): every device type; the route still needs `chat:write`.
    if support.triage {
        out.push("chat-triage-v1");
    }
    if desktop && support.inbox_signals {
        out.push("inbox-signals-v1");
    }
    if support.tasks {
        out.push("chat-tasks-v1");
    }
    if support.agents {
        out.push("chat-agents-v1");
    }
    if support.agent_interrupt {
        out.push("chat-agent-interrupt-v1");
    }
    if support.run_input {
        out.push("chat-run-input-v1");
    }
    if support.question_prompts {
        out.push("chat-question-prompts-v1");
    }
    if support.skills {
        out.push("chat-skills-v1");
    }
    if support.messages_window {
        out.push("chat-messages-window-v1");
        out.push("chat-messages-window-metadata-v1");
    }
    if support.visuals {
        out.push("chat-visuals-v1");
    }
    if support.visual_viewer {
        out.push("chat-visual-viewer-v1");
    }
    if support.browser_recordings {
        out.push("chat-browser-recordings-v1");
    }
    if support.fork {
        out.push("chat-fork-v1");
    }
    if support.fork_summary {
        out.push("chat-fork-summary-v1");
    }
    // Host-wide features are announced to desktops only.
    if desktop && support.host_events {
        out.push("host-events-v1");
    }
    if desktop && support.runs {
        out.push("run-streams-v1");
        out.push("run-control-v1");
    }
    if desktop && support.pairing_requests {
        out.push("pairing-requests-v1");
    }
    // The composer context meter for a paired Mac's chat (contract revision 41).
    if desktop && support.context_pressure {
        out.push("chat-context-pressure-v1");
    }
    // Phones get only the phone-scoped run subset (contract revision 24).
    if phone && support.runs {
        out.push("phone-run-control-v1");
    }
    if support.bot_delete {
        out.push("bot-delete-v1");
    }
    if support.bot_sessions {
        out.push("bot-durable-session-v1");
    }
    if support.bot_routines {
        out.push("bot-routines-v1");
    }
    if support.bot_connection_requests {
        out.push("bot-connection-requests-v1");
    }
    // Bot presets fill a phone's empty Bots home; desktops never read the presets routes
    // (contract revision 51 keeps a fully wired desktop list within the 32 tokens).
    if phone && support.bot_presets {
        out.push("bot-presets-v1");
    }
    if support.bot_memory {
        out.push("bot-memory-v1");
    }
    if support.bot_proactive {
        out.push("bot-proactive-v1");
    }
    if support.bot_activity {
        out.push("bot-activity-v1");
    }
    if support.bot_attachments {
        out.push("bot-attachments-v1");
    }
    if phone && support.spending {
        out.push("spending-limits-v1");
    }
    // The phone simulator viewer (contract revision 26).
    if phone && support.mobile_simulators {
        out.push("mobile-simulators-v1");
    }
    out
}
