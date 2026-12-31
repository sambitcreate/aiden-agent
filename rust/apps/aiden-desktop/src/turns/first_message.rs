//! The desktop's first-message committer (`main/services/chat-first-message-commit.ts`): a draft's
//! first send saves the chat and its first user message as one durable transaction through
//! [`FirstMessageCommitter`], instead of creating an empty chat and appending to it.
//!
//! The committer is created once per window (its in-flight and cached receipts are shared across
//! sends) over the window's chat store, turn admission and skills; workspaces are read from the
//! profile's local store at commit time.

use std::sync::Arc;

use aiden_chat_orchestration::admission::PreparedSkillInvocation;
use aiden_chat_orchestration::first_message_commit::{
    FirstMessageCommitDeps, FirstMessageCommitter, FirstMessageSkillRequest, FirstMessageWorkspace,
};
use aiden_chat_orchestration::{ChatTurnAdmission, parse_chat_first_message};
use aiden_chats::application::WorkspaceOperationRegistry;
use aiden_chats::store::ChatStore;
use aiden_config::PortableConfigStores;
use aiden_core::IdSource;
use aiden_json::{Object, Value};

/// The committer's desktop dependencies.
pub struct DesktopFirstMessageDeps {
    chats: Arc<ChatStore>,
    admission: ChatTurnAdmission,
    operations: Arc<WorkspaceOperationRegistry>,
    stores: Arc<PortableConfigStores>,
    skills: Option<Arc<aiden_skills::HostSkills>>,
    analytics: Arc<aiden_analytics::service::AnalyticsService>,
    ids: Arc<dyn IdSource>,
}

impl std::fmt::Debug for DesktopFirstMessageDeps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopFirstMessageDeps").finish_non_exhaustive()
    }
}

/// The window's committer.
pub type DesktopFirstMessageCommitter = FirstMessageCommitter<DesktopFirstMessageDeps>;

/// Why no answer starts while the settings that say which tools it has cannot be read.
pub(crate) const SETTINGS_UNREADABLE: &str =
    "Aiden could not read its saved settings, so no answer was started. Try again.";

/// `getWorkspace(workspaceId)` over the profile's saved workspaces (`workspaces` in local state).
///
/// # Errors
/// When they cannot be read: the workspace may well be there.
pub fn saved_workspace_flags(
    stores: &PortableConfigStores,
    workspace_id: &str,
) -> Result<Option<FirstMessageWorkspace>, String> {
    let local = stores.local.load().map_err(|error| {
        eprintln!("send: not saved, the workspaces could not be read: {error}");
        SETTINGS_UNREADABLE.to_owned()
    })?;
    let mut workspaces =
        local.get("workspaces").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_object);
    let workspace = workspaces.find(|workspace| workspace.get("id").and_then(Value::as_str) == Some(workspace_id));
    Ok(workspace.map(|workspace| {
        let flag = |key: &str| workspace.get(key).and_then(Value::as_bool).unwrap_or(false);
        FirstMessageWorkspace {
            no_workspace: flag("noWorkspace"),
            managed_worktree: workspace.get("managedWorktree").is_some_and(|value| !value.is_null()),
            scratch: flag("scratch"),
        }
    }))
}

impl FirstMessageCommitDeps for DesktopFirstMessageDeps {
    fn store(&self) -> &ChatStore {
        &self.chats
    }

    fn admission(&self) -> &ChatTurnAdmission {
        &self.admission
    }

    fn workspace_operations(&self) -> &Arc<WorkspaceOperationRegistry> {
        &self.operations
    }

    fn get_workspace(&self, workspace_id: &str) -> Result<Option<FirstMessageWorkspace>, String> {
        saved_workspace_flags(&self.stores, workspace_id)
    }

    fn prepare_skill(&self, request: &FirstMessageSkillRequest<'_>) -> Result<PreparedSkillInvocation, String> {
        let skills = self.skills.as_ref().ok_or_else(|| "Skills are unavailable.".to_owned())?;
        crate::turns::skills::prepare_skill_for_first_message(skills, request)
    }

    fn skill_committed(&self, prepared: &PreparedSkillInvocation) {
        // `reportSkillUsed`: a user skill reports only its source, a bundled one its name.
        let event = aiden_skills::invocation::skill_used_event(&prepared.provenance);
        self.analytics.track_raw("skill_used", Some(&crate::turns::skills::skill_used_props(&event)));
    }

    fn report_analytics(&self, event: &str, props: Object) {
        self.analytics.track_raw(event, Some(&props));
    }

    fn new_message_id(&self) -> String {
        self.ids.uuid()
    }
}

/// What a draft's first send commits.
pub struct DraftFirstSend<'a> {
    pub chat_id: &'a str,
    pub workspace_id: &'a str,
    pub provider_id: &'a str,
    pub model: &'a str,
    pub thinking_level: Option<&'a str>,
    pub turn_id: &'a str,
    pub text: &'a str,
    pub attachments: &'a [aiden_protocol::Attachment],
    pub skill: Option<&'a aiden_slash::core::SelectedSkillInvocation>,
    /// NOTE O-browser5a: the draft's grabbed browser elements (`grabbedElements`).
    pub grabbed_elements: &'a [Value],
    /// Optional message input source (`"voice"` when sent by Aiden Live).
    pub input_source: Option<&'a str>,
}

/// The `chats:createWithFirstMessage` envelope the composer sends (`chat-pane.tsx`
/// `firstMessageInput`).
pub fn first_message_envelope(send: &DraftFirstSend<'_>) -> Value {
    let mut message = Object::new();
    message.insert("role", "user".into());
    message.insert("content", send.text.into());
    if !send.attachments.is_empty()
        && let Ok(saved) = aiden_json::to_value(&send.attachments)
    {
        message.insert("attachments", saved);
    }
    if !send.grabbed_elements.is_empty() {
        message.insert("grabbedElements", Value::Array(send.grabbed_elements.to_vec()));
    }
    let mut envelope = Object::new();
    envelope.insert("draftId", send.chat_id.into());
    envelope.insert("workspaceId", send.workspace_id.into());
    envelope.insert("providerId", send.provider_id.into());
    envelope.insert("model", send.model.into());
    // The new-chat pick's effort becomes the chat's own level.
    if let Some(level) = send.thinking_level {
        envelope.insert("thinkingLevel", level.into());
    }
    envelope.insert("turnId", send.turn_id.into());
    envelope.insert("message", Value::Object(message));
    if let Some(skill) = send.skill {
        envelope.insert("skillInvocation", skill.invocation.to_value());
    }
    if let Some(input_source) = send.input_source {
        envelope.insert("inputSource", input_source.into());
    }
    Value::Object(envelope)
}

impl crate::app::App {
    /// The window's first-message committer (created on first use).
    pub fn first_message_committer(&mut self) -> Arc<DesktopFirstMessageCommitter> {
        if let Some(committer) = &self.first_message_committer {
            return Arc::clone(committer);
        }
        let deps = DesktopFirstMessageDeps {
            chats: Arc::clone(&self.services.chats),
            admission: self.services.admission.clone(),
            operations: Arc::new(WorkspaceOperationRegistry::new()),
            stores: Arc::clone(&self.services.stores),
            skills: self.services.skills.clone(),
            analytics: Arc::clone(&self.services.analytics),
            ids: Arc::clone(&self.env.ids),
        };
        let committer = Arc::new(FirstMessageCommitter::new(Arc::new(deps)));
        self.first_message_committer = Some(Arc::clone(&committer));
        committer
    }

    /// Commits a draft's first send: returns the saved user message id and the turn's lease.
    pub(crate) fn commit_draft_first_message(
        &mut self,
        send: &DraftFirstSend<'_>,
    ) -> Result<(String, Option<aiden_chat_orchestration::ChatTurnLease>), String> {
        let mut envelope = first_message_envelope(send);
        if self.draft_is_temporary(send.chat_id)
            && let Some(envelope) = envelope.as_object_mut()
        {
            envelope.insert("ephemeral", true.into());
        }
        let parsed = parse_chat_first_message(Some(&envelope)).map_err(|error| error.to_string())?;
        let committer = self.first_message_committer();
        let skill_workspace = send.skill.map(|skill| skill.workspace_id.as_str()).filter(|id| !id.is_empty());
        let owner = Arc::clone(&self.renderer_owner);
        match committer.commit_with_skill_workspace(&parsed, &owner, skill_workspace) {
            Ok(committed) => {
                let message_id = committed.user_message_id().unwrap_or(send.turn_id).to_owned();
                Ok((message_id, committed.lease.clone()))
            }
            Err(error) => {
                if error.is_append_reconciliation_required() {
                    crate::turns::recovery::mark_append_reconciliation_required(self, send.chat_id);
                    self.sync();
                }
                Err(error.to_string())
            }
        }
    }
}
