//! `main/services/host-runs.ts`: the one place the generation lifecycle feeds the run journals.
//!
//! The Rust port splits the TS `HostRunRegistry` in two (the desktop's attention registry in
//! `aiden-chat-orchestration` and the Remote journal in `aiden-remote-host`), so every recorded
//! begin, notification, resolution and end is written to both here. A journal fault is reported
//! and never breaks the generation.

use std::sync::Arc;

use aiden_json::Value;

/// `hostRunOriginFor(owner)`: which journal origin a run has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunRecordOrigin {
    /// The desktop window's composer.
    Renderer,
    /// A paired device.
    Remote,
    /// A headless run (`aiden serve`, a routine).
    Headless,
}

impl RunRecordOrigin {
    fn attention(self) -> aiden_chat_orchestration::host_runs::HostRunOrigin {
        match self {
            Self::Renderer => aiden_chat_orchestration::host_runs::HostRunOrigin::Renderer,
            Self::Remote => aiden_chat_orchestration::host_runs::HostRunOrigin::Remote,
            Self::Headless => aiden_chat_orchestration::host_runs::HostRunOrigin::Headless,
        }
    }

    fn journal(self) -> aiden_remote_host::host_runs::HostRunOrigin {
        match self {
            Self::Renderer => aiden_remote_host::host_runs::HostRunOrigin::Renderer,
            Self::Remote => aiden_remote_host::host_runs::HostRunOrigin::Remote,
            Self::Headless => aiden_remote_host::host_runs::HostRunOrigin::Headless,
        }
    }
}

/// The TS test names the two journals' records; this is their one writer.
#[derive(Clone, Default)]
pub struct RunRecorders {
    attention: Option<Arc<aiden_chat_orchestration::host_runs::HostRunRegistry>>,
    journal: Option<Arc<aiden_remote_host::host_runs::HostRunRegistry>>,
}

impl std::fmt::Debug for RunRecorders {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunRecorders")
            .field("attention", &self.attention.is_some())
            .field("journal", &self.journal.is_some())
            .finish()
    }
}

impl RunRecorders {
    /// Both journals (a desktop host).
    pub fn new(
        attention: Arc<aiden_chat_orchestration::host_runs::HostRunRegistry>,
        journal: Arc<aiden_remote_host::host_runs::HostRunRegistry>,
    ) -> Self {
        Self { attention: Some(attention), journal: Some(journal) }
    }

    /// Only the Remote journal (`aiden serve`, whose Inbox is its own store).
    pub fn journal_only(journal: Arc<aiden_remote_host::host_runs::HostRunRegistry>) -> Self {
        Self { attention: None, journal: Some(journal) }
    }

    /// The desktop attention registry, when one is wired.
    pub fn attention(&self) -> Option<&Arc<aiden_chat_orchestration::host_runs::HostRunRegistry>> {
        self.attention.as_ref()
    }

    /// The Remote run journal, when one is wired.
    pub fn journal(&self) -> Option<&Arc<aiden_remote_host::host_runs::HostRunRegistry>> {
        self.journal.as_ref()
    }

    /// `recordRunBegin(registry, streamId, chatId, owner)`. The journal first: a run that the
    /// attention registry lists can be published to in both.
    pub fn begin(&self, stream_id: &str, chat_id: &str, origin: RunRecordOrigin) {
        if let Some(registry) = &self.journal {
            registry.begin(stream_id, chat_id, origin.journal());
        }
        if let Some(registry) = &self.attention {
            registry.begin(stream_id, chat_id, origin.attention());
        }
    }

    /// `recordRunNotification(registry, streamId, channel, payload)`.
    pub fn publish(&self, stream_id: &str, channel: &str, payload: &Value) {
        if let Some(registry) = &self.attention {
            registry.publish(stream_id, channel, payload);
        }
        if let Some(registry) = &self.journal {
            registry.publish(stream_id, channel, payload);
        }
    }

    /// `recordRunAttentionResolved(registry, approvalId, { kind: "approval", decision })`.
    pub fn approval_resolved(&self, approval_id: &str, decision: &'static str) {
        if let Some(registry) = &self.attention {
            registry.resolve_attention(
                approval_id,
                Some(aiden_chat_orchestration::host_runs::HostRunPromptResolution::Approval { decision }),
            );
        }
        if let Some(registry) = &self.journal {
            registry.resolve_attention(
                approval_id,
                Some(aiden_remote_host::host_runs::HostRunPromptResolution::Approval { decision }),
            );
        }
    }

    /// `recordRunAttentionResolved(registry, promptId, { kind: "question", outcome })`.
    pub fn question_resolved(&self, prompt_id: &str, outcome: &'static str) {
        if let Some(registry) = &self.attention {
            registry.resolve_attention(
                prompt_id,
                Some(aiden_chat_orchestration::host_runs::HostRunPromptResolution::Question { outcome }),
            );
        }
        if let Some(registry) = &self.journal {
            registry.resolve_attention(
                prompt_id,
                Some(aiden_remote_host::host_runs::HostRunPromptResolution::Question { outcome }),
            );
        }
    }

    /// `recordRunAttentionResolved(registry, promptId)` without a resolution (a withdrawn card).
    pub fn resolve_attention(&self, prompt_id: &str) {
        if let Some(registry) = &self.attention {
            registry.resolve_attention(prompt_id, None);
        }
        if let Some(registry) = &self.journal {
            registry.resolve_attention(prompt_id, None);
        }
    }

    /// `recordRunSettled(registry, streamId)`: whatever the run still held is moot.
    pub fn settle(&self, stream_id: &str) {
        if let Some(registry) = &self.attention {
            registry.settle(stream_id);
        }
        if let Some(registry) = &self.journal {
            registry.settle(stream_id);
        }
    }
}
