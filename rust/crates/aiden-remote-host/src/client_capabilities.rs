//! `remoteHostCapabilities` (`renderer/lib/hosts/remote-host-adapter.ts`): the chat capabilities a
//! paired host's `/server` projection grants to a client. The host's feature list is the subset
//! of its routes this install wires; the device's grants are the subset it negotiated. A
//! capability needs both, and run control also needs `chat:write`.

use std::collections::BTreeSet;

/// `HostChatCapability`: one action a paired host's chat surface offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HostChatCapability {
    /// `chat-messages-window-v1` + `chat:read`.
    MessagesWindow,
    /// `run-streams-v1` + `runs:observe`.
    Observe,
    /// `chat-read-state-v1` + `chat:read`.
    MarkRead,
    /// `chat-context-pressure-v1` + `chat:read`.
    ContextPressure,
    /// `inbox-signals-v1` + `chat:read`.
    InboxSignals,
    /// `workspace:browse`.
    BrowseFolders,
    /// `workspace:manage`.
    CreateWorkspace,
    /// `chat:write`.
    Send,
    /// `chat:write`.
    Rename,
    /// `chat:write`.
    Remove,
    /// `chat:write`.
    Attach,
    /// `chat:write`.
    CreateChat,
    /// `chat-triage-v1` + `chat:write`.
    Triage,
    /// `chat-skills-v1` + `skills:invoke` + `chat:write`.
    Skills,
    /// `bot:read` + `bot:write` + `chat:write`.
    BotChats,
    /// `chat-fork-v1` + `chat:write`.
    Fork,
    /// `chat-fork-summary-v1` + `chat-fork-v1` + `chat:write`.
    ForkSummary,
    /// `run-control-v1` + `runs:control` + `chat:write`.
    Cancel,
    /// `run-control-v1` + `runs:control` + `chat:write`.
    RespondApproval,
    /// `run-control-v1` + `runs:control` + `chat:write` + `chat-question-prompts-v1`.
    AnswerQuestion,
    /// `run-control-v1` + `runs:control` + `chat:write` + `chat-run-input-v1`.
    Steer,
}

impl HostChatCapability {
    /// The TS `HostChatCapability` string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MessagesWindow => "messagesWindow",
            Self::Observe => "observe",
            Self::MarkRead => "markRead",
            Self::ContextPressure => "contextPressure",
            Self::InboxSignals => "inboxSignals",
            Self::BrowseFolders => "browseFolders",
            Self::CreateWorkspace => "createWorkspace",
            Self::Send => "send",
            Self::Rename => "rename",
            Self::Remove => "remove",
            Self::Attach => "attach",
            Self::CreateChat => "createChat",
            Self::Triage => "triage",
            Self::Skills => "skills",
            Self::BotChats => "botChats",
            Self::Fork => "fork",
            Self::ForkSummary => "forkSummary",
            Self::Cancel => "cancel",
            Self::RespondApproval => "respondApproval",
            Self::AnswerQuestion => "answerQuestion",
            Self::Steer => "steer",
        }
    }
}

/// `remoteHostCapabilities({ features, capabilities })`.
pub fn remote_host_capabilities(features: &[&str], capabilities: &[&str]) -> BTreeSet<HostChatCapability> {
    let features: BTreeSet<&str> = features.iter().copied().collect();
    let grants: BTreeSet<&str> = capabilities.iter().copied().collect();
    let mut out = BTreeSet::new();
    if features.contains("chat-messages-window-v1") && grants.contains("chat:read") {
        out.insert(HostChatCapability::MessagesWindow);
    }
    if features.contains("run-streams-v1") && grants.contains("runs:observe") {
        out.insert(HostChatCapability::Observe);
    }
    if features.contains("chat-read-state-v1") && grants.contains("chat:read") {
        out.insert(HostChatCapability::MarkRead);
    }
    if features.contains("chat-context-pressure-v1") && grants.contains("chat:read") {
        out.insert(HostChatCapability::ContextPressure);
    }
    if features.contains("inbox-signals-v1") && grants.contains("chat:read") {
        out.insert(HostChatCapability::InboxSignals);
    }
    if grants.contains("workspace:browse") {
        out.insert(HostChatCapability::BrowseFolders);
    }
    if grants.contains("workspace:manage") {
        out.insert(HostChatCapability::CreateWorkspace);
    }
    if grants.contains("chat:write") {
        out.insert(HostChatCapability::Send);
        out.insert(HostChatCapability::Rename);
        out.insert(HostChatCapability::Remove);
        out.insert(HostChatCapability::Attach);
        out.insert(HostChatCapability::CreateChat);
        if features.contains("chat-triage-v1") {
            out.insert(HostChatCapability::Triage);
        }
        if features.contains("chat-skills-v1") && grants.contains("skills:invoke") {
            out.insert(HostChatCapability::Skills);
        }
        if grants.contains("bot:write") && grants.contains("bot:read") {
            out.insert(HostChatCapability::BotChats);
        }
        if features.contains("chat-fork-v1") {
            out.insert(HostChatCapability::Fork);
            if features.contains("chat-fork-summary-v1") {
                out.insert(HostChatCapability::ForkSummary);
            }
        }
        if features.contains("run-control-v1") && grants.contains("runs:control") {
            out.insert(HostChatCapability::Cancel);
            out.insert(HostChatCapability::RespondApproval);
            if features.contains("chat-question-prompts-v1") {
                out.insert(HostChatCapability::AnswerQuestion);
            }
            if features.contains("chat-run-input-v1") {
                out.insert(HostChatCapability::Steer);
            }
        }
    }
    out
}
