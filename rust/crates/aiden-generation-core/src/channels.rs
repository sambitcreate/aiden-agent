//! `renderer/preload-channels.ts`: the notification channels the host pushes to a window, and
//! the generation channels the live stream uses.

/// `NOTIFICATION_CHANNEL_VALUES`, in TS order.
pub const NOTIFICATION_CHANNEL_VALUES: [&str; 131] = [
    "settings:controls-changed",
    "app:proposals:changed",
    "chat:approvalRules:changed",
    "app:config-externally-changed",
    "memory:changed",
    "skills:changed",
    "app:command",
    "app:navigate",
    "app:update-state",
    "app:window-state",
    "assistant-live:event",
    "chat:approval",
    "chat:artifact",
    "mcp:apps:changed",
    "chat:context-pressure",
    "chat:delta",
    "chat:done",
    "chat:error",
    "chat:guidance-returned",
    "chat:questionnaire",
    "chat:reasoning-delta",
    "chat:status",
    "chat:subagent-context",
    "chat:subagent-transcript",
    "chat:subagent-escalations",
    "chat:subagents",
    "chat:timeline",
    "chat:timeline-step",
    "chat:command-output",
    "chat:todo",
    "chat:tool",
    "analytics:sending-changed",
    "bots:changed",
    "bots:memory:changed",
    "bots:eventRoutines:changed",
    "bots:connectorWatches:changed",
    "bots:openWork:changed",
    "bots:peers:changed",
    "bots:live:event",
    "bots:connections:setup",
    "bots:approval",
    "bots:approval-settled",
    "bots:attention",
    "bots:bubbles:changed",
    "bots:bubbles:showChat",
    "bots:bubbles:transition",
    "bots:bubbles:overlayInfoChanged",
    "botComputers:changed",
    "browser:event",
    "devices:state",
    "devices:reveal",
    "devices:trackpad-scroll-end",
    "devices:recordings",
    "chats:activity-changed",
    "chats:read-markers-changed",
    "chats:triage-changed",
    "chats:changed",
    "chats:metadata-updated",
    "chats:design-mode-changed",
    "designCanvas:updated",
    "designCanvas:pageFile",
    "designCanvas:filesChanged",
    "designCanvas:consent",
    "designCanvas:consentClosed",
    "designApp:consent",
    "designApp:consentClosed",
    "designApp:status",
    "designApp:boardStatus",
    "designCanvas:focus",
    "designCanvas:snapshot",
    "designCanvas:appFrame",
    "designCanvas:appSaved",
    "designCanvas:appSaveWatchOff",
    "designCanvas:designSystemChanged",
    "chats:fork-summary-changed",
    "chats:btw-event",
    "chats:pull-requests-changed",
    "chats:follow-through-changed",
    "chats:goal-changed",
    "chats:goal-window-round",
    "chats:goal-proposal-changed",
    "chats:child-chats-changed",
    "chats:settled",
    "git:changed",
    "imageWorkflows:run-changed",
    "dictation:state",
    "dictation:history-changed",
    "formFill:progress",
    "localModels:progress",
    "localVoice:state",
    "mcp:statusChanged",
    "providers:auth:done",
    "providers:auth:error",
    "providers:auth:event",
    "providers:auth:prompt",
    "providers:auth:status-changed",
    "providers:harness:changed",
    "quickChat:opened",
    "quickChat:hidden",
    "quickChat:handoff-complete",
    "remote:changed",
    "remote:peers-changed",
    "remote:approval-changed",
    "remote:host-feed",
    "remote:peer-run-frame",
    "remote:peer-bot-session",
    "runs:local-frame",
    "remote:peer-host-state",
    "remote:pairing-requests-changed",
    "remote:peer-discovery",
    "remote:peer-pairing-progress",
    "schedule:updated",
    "schedule:keep-awake-changed",
    "settings:appearance-changed",
    "settings:new-chat-model-changed",
    "shortcut:changed",
    "terminal:activity",
    "terminal:data",
    "terminal:exit",
    "tts:event",
    "storage:changed",
    "usageLimits:changed",
    "spending:changed",
    "hooks:changed",
    "voice:stream-text",
    "workspaces:changed",
    "workspace:files-touched",
    "workspaces:artifacts-changed",
    "workspaces:clone-progress",
    "chats:first-message-worktree-progress",
    "aiden:theme:changed",
];

/// Whether `channel` is a known notification channel (`NOTIFICATION_CHANNELS.has`).
pub fn is_notification_channel(channel: &str) -> bool {
    NOTIFICATION_CHANNEL_VALUES.contains(&channel)
}

/// `chat:delta`.
pub const CHAT_DELTA: &str = "chat:delta";
/// `chat:reasoning-delta`.
pub const CHAT_REASONING_DELTA: &str = "chat:reasoning-delta";
/// `chat:tool`.
pub const CHAT_TOOL: &str = "chat:tool";
/// `chat:status`.
pub const CHAT_STATUS: &str = "chat:status";
/// `chat:approval`.
pub const CHAT_APPROVAL: &str = "chat:approval";
/// `chat:questionnaire`.
pub const CHAT_QUESTIONNAIRE: &str = "chat:questionnaire";
/// `chat:timeline`.
pub const CHAT_TIMELINE: &str = "chat:timeline";
/// `chat:done`.
pub const CHAT_DONE: &str = "chat:done";
/// `chat:guidance-returned`.
pub const CHAT_GUIDANCE_RETURNED: &str = "chat:guidance-returned";
/// `chat:error`.
pub const CHAT_ERROR: &str = "chat:error";
/// `chats:settled`.
pub const CHATS_SETTLED: &str = "chats:settled";
