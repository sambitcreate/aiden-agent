//! `main/services/skill-invocation-turn.ts`: the explicit `$skill` invocation turn.
//!
//! The prepared invocation carries the exact prompt the turn will send, the safe provenance marker
//! that is all that is persisted, and the workspace and user-message ids that bind it to one turn.
//! Skill instructions never touch durable history except through [`PreparedSkillInvocation`]'s
//! prompt; the chat message keeps only `SkillProvenanceV1`.

use std::path::Path;

use aiden_chat_orchestration::admission::PreparedSkillInvocation;
use aiden_generation_core::messages::{
    SKILL_INVOCATION_TOO_LARGE, StandardGrabbedElements, chat_user_text_with_attachments,
};
use aiden_json::Value;
use aiden_protocol::chat_message_contract::MAX_CHAT_MESSAGE_CONTENT_BYTES;
use aiden_protocol::{Attachment, ChatRole};
use aiden_shared::skill_provenance::{
    SkillInvocationError, SkillInvocationErrorCode, SkillProvenanceV1, skill_provenance,
};
use async_trait::async_trait;

use crate::core::{FORMATTED_INVOCATION_BYTES, INSTRUCTION_BYTES};
use crate::registry::RegisteredSkill;

/// `CONFIGURED_SKILL_LOCATION`: the truthful-enough location for a configured database skill.
pub const CONFIGURED_SKILL_LOCATION: &str = "/Aiden/Configured Skills/SKILL.md";

pub use aiden_chat_orchestration::admission::PreparedSkillInvocation as PreparedInvocation;

/// `SkillProvenanceV1` is the persisted marker; the live lease is deliberately not persisted.
pub type Provenance = SkillProvenanceV1;

/// Authoritative, cache-bypassing resolution (`SkillRegistry::resolveFresh`).
#[async_trait]
pub trait ResolveFreshSkill: Send + Sync {
    /// Resolve an invocation id against a freshly discovered snapshot.
    async fn resolve_fresh(
        &self,
        workspace_id: &str,
        invocation_id: &str,
    ) -> Result<RegisteredSkill, SkillInvocationError>;
}

/// A `skill_used` analytics event (`reportSkillUsed`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillUsedEvent {
    /// `"user"` or `"builtin"`.
    pub source: &'static str,
    /// Only a bundled skill's name is ever reported.
    pub skill_id: Option<String>,
}

/// The analytics sink a host supplies; the desktop and server wire their `AnalyticsCore` here.
pub trait SkillAnalytics: Send + Sync {
    /// One `skill_used` event.
    fn report_skill_used(&self, event: &SkillUsedEvent);
}

/// A sink that drops events (tests of unrelated behaviour, hosts without analytics).
pub struct NoSkillAnalytics;

impl SkillAnalytics for NoSkillAnalytics {
    fn report_skill_used(&self, _event: &SkillUsedEvent) {}
}

/// `reportSkillUsed`'s event, without the transport.
pub fn skill_used_event(provenance: &SkillProvenanceV1) -> SkillUsedEvent {
    if provenance.source != "builtin" {
        return SkillUsedEvent { source: "user", skill_id: None };
    }
    SkillUsedEvent { source: "builtin", skill_id: Some(provenance.name.to_lowercase()) }
}

/// `PrepareSkillInvocationForAppendInput`.
pub struct PrepareSkillInvocationForAppendInput<'a> {
    /// Opaque invocation id.
    pub invocation_id: &'a str,
    /// Must be [`ChatRole::User`].
    pub role: ChatRole,
    /// Raw message content.
    pub content: &'a str,
    /// Attachments.
    pub attachments: Option<&'a [Attachment]>,
    /// Grabbed browser elements.
    pub grabbed_elements: Option<&'a [Value]>,
    /// Workspace the skill was selected in.
    pub workspace_id: &'a str,
    /// The user message the invocation is saved as.
    pub user_message_id: &'a str,
}

/// `requireSkillInvocationWorkspace`.
pub fn require_skill_invocation_workspace(workspace_id: Option<&str>) -> Result<String, SkillInvocationError> {
    match workspace_id.filter(|id| !id.is_empty()) {
        Some(id) => Ok(id.to_owned()),
        None => Err(SkillInvocationError::new(
            SkillInvocationErrorCode::WorkspaceChanged,
            "This chat does not have a valid workspace for skill invocation.",
        )),
    }
}

/// `prepareSkillInvocationForAppend`: validate the message, resolve the skill fresh, and format it.
pub async fn prepare_skill_invocation_for_append(
    input: &PrepareSkillInvocationForAppendInput<'_>,
    resolver: &dyn ResolveFreshSkill,
) -> Result<PreparedSkillInvocation, SkillInvocationError> {
    if input.role != ChatRole::User {
        return Err(SkillInvocationError::new(
            SkillInvocationErrorCode::InvalidReference,
            "Only user messages can invoke a skill.",
        ));
    }
    // Raw message bounds run before whitespace normalization or fresh resolution.
    if input.content.len() > MAX_CHAT_MESSAGE_CONTENT_BYTES {
        return Err(SkillInvocationError::new(
            SkillInvocationErrorCode::InstructionsTooLarge,
            SKILL_INVOCATION_TOO_LARGE,
        ));
    }
    if input.content.trim().is_empty()
        && input.attachments.is_none_or(|list| list.is_empty())
        && input.grabbed_elements.is_none_or(|list| list.is_empty())
    {
        return Err(SkillInvocationError::new(
            SkillInvocationErrorCode::InvalidReference,
            "Add a message or attachment before invoking a skill.",
        ));
    }
    let skill = resolver.resolve_fresh(input.workspace_id, input.invocation_id).await?;
    let additional = chat_user_text_with_attachments(
        input.content,
        input.attachments,
        FORMATTED_INVOCATION_BYTES as f64,
        input.grabbed_elements,
        &StandardGrabbedElements,
    )?;
    format_prepared_skill_invocation(&skill, &additional, input.workspace_id, input.user_message_id)
}

/// `commitSkillInvocationForAppend`'s dependencies.
#[async_trait]
pub trait SkillAppendCommit: ResolveFreshSkill {
    /// The append's output.
    type Output: Send;
    /// The append's own error.
    type Error: Send;

    /// Whether the turn is still the current one.
    fn is_current(&self) -> bool;

    /// Hand the prepared invocation to the turn lease (charged and held for handoff).
    fn prepare_lease(&self, prepared: PreparedSkillInvocation);

    /// Persist the user message.
    async fn append(&self, prepared: PreparedSkillInvocation) -> Result<Self::Output, Self::Error>;
}

/// A failed commit: the skill error, the append's error, or an append that did not run.
#[derive(Debug, thiserror::Error)]
pub enum SkillCommitError<E> {
    /// Skill preparation refused the turn.
    #[error(transparent)]
    Skill(#[from] SkillInvocationError),
    /// The append itself failed.
    #[error(transparent)]
    Append(E),
}

/// `commitSkillInvocationForAppend`: prepare, check the turn, hold the lease, append, then report.
pub async fn commit_skill_invocation_for_append<C: SkillAppendCommit>(
    input: &PrepareSkillInvocationForAppendInput<'_>,
    dependencies: &C,
    analytics: &dyn SkillAnalytics,
) -> Result<C::Output, SkillCommitError<C::Error>> {
    let prepared = prepare_skill_invocation_for_append(input, dependencies).await?;
    if !dependencies.is_current() {
        return Err(SkillCommitError::Skill(SkillInvocationError::new(
            SkillInvocationErrorCode::TurnUnavailable,
            "This message turn expired before it could be saved.",
        )));
    }
    dependencies.prepare_lease(prepared.clone());
    let appended = dependencies.append(prepared.clone()).await.map_err(SkillCommitError::Append)?;
    analytics.report_skill_used(&skill_used_event(&prepared.provenance));
    Ok(appended)
}

/// The current turn's user message, as far as prompt handoff reads it.
pub struct CurrentUserMessage<'a> {
    /// Message id.
    pub id: &'a str,
    /// The persisted skill marker.
    pub skill: Option<&'a SkillProvenanceV1>,
}

/// `preparedSkillPromptForCurrentTurn`: the exact prepared prompt, or a fail-closed error.
pub fn prepared_skill_prompt_for_current_turn(
    prepared: &PreparedSkillInvocation,
    workspace_id: &str,
    current_user: Option<&CurrentUserMessage<'_>>,
    mode: Option<&str>,
) -> Result<String, String> {
    if mode.is_some() {
        return Err("Explicit skill invocation is unavailable in Aiden Assistant.".to_owned());
    }
    let matches = current_user.is_some_and(|user| {
        prepared.workspace_id == workspace_id
            && user.id == prepared.user_message_id
            && user.skill.is_some_and(|skill| {
                skill.name == prepared.provenance.name && skill.source == prepared.provenance.source
            })
    });
    if !matches {
        return Err("This skill turn expired before generation could start.".to_owned());
    }
    Ok(prepared.formatted_prompt.clone())
}

fn escape_xml_attribute(value: &str) -> String {
    value.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
}

/// `formatSkillInvocation` (`@aiden/pi-legacy-harness`).
pub fn format_skill_invocation(name: &str, content: &str, file_path: &str, additional: &str) -> String {
    let skill_block = format!(
        "<skill name=\"{name}\" location=\"{file_path}\">\nReferences are relative to {}.\n\n{content}\n</skill>",
        dirname_env_path(file_path)
    );
    if additional.is_empty() { skill_block } else { format!("{skill_block}\n\n{additional}") }
}

fn dirname_env_path(path: &str) -> String {
    let mut end = path.len();
    while end > 0 && path.as_bytes()[end - 1] == b'/' {
        end -= 1;
    }
    let normalized = &path[..end];
    match normalized.rfind('/') {
        None => ".".to_owned(),
        Some(0) => "/".to_owned(),
        Some(index) => normalized[..index].to_owned(),
    }
}

/// `formatPreparedSkillInvocation`: bounded, XML-safe, provenance-only.
pub fn format_prepared_skill_invocation(
    skill: &RegisteredSkill,
    additional_instructions: &str,
    workspace_id: &str,
    user_message_id: &str,
) -> Result<PreparedSkillInvocation, SkillInvocationError> {
    if skill.candidate.user_invocable == Some(false) {
        return Err(SkillInvocationError::new(
            SkillInvocationErrorCode::SkillUnavailable,
            "This skill does not allow user invocation.",
        ));
    }
    let unsafe_path_character = skill.candidate.path.as_deref().is_some_and(|path| {
        path.chars().any(|character| {
            let code = character as u32;
            code <= 31 || code == 127
        })
    });
    if let Some(path) = skill.candidate.path.as_deref()
        && (!Path::new(path).is_absolute() || unsafe_path_character)
    {
        return Err(SkillInvocationError::new(
            SkillInvocationErrorCode::InvalidReference,
            "The selected skill has an unsafe file location.",
        ));
    }
    if skill.candidate.instructions.len() > INSTRUCTION_BYTES {
        return Err(SkillInvocationError::new(
            SkillInvocationErrorCode::InstructionsTooLarge,
            SKILL_INVOCATION_TOO_LARGE,
        ));
    }
    let name = escape_xml_attribute(&skill.candidate.name);
    let file_path = escape_xml_attribute(skill.candidate.path.as_deref().unwrap_or(CONFIGURED_SKILL_LOCATION));
    // Ask Pi for the bounded skill-only block first, then account for its exact separator
    // overhead before ever concatenating renderer-controlled message text into a second
    // potentially large string.
    let skill_block = format_skill_invocation(&name, &skill.candidate.instructions, &file_path, "");
    let skill_block_bytes = skill_block.len();
    let additional_bytes = additional_instructions.len();
    let separator_bytes = if additional_instructions.is_empty() { 0 } else { 2 };
    if skill_block_bytes > FORMATTED_INVOCATION_BYTES
        || additional_bytes > FORMATTED_INVOCATION_BYTES.saturating_sub(skill_block_bytes + separator_bytes)
    {
        return Err(SkillInvocationError::new(
            SkillInvocationErrorCode::InstructionsTooLarge,
            SKILL_INVOCATION_TOO_LARGE,
        ));
    }
    let formatted_prompt = if additional_instructions.is_empty() {
        skill_block
    } else {
        format_skill_invocation(&name, &skill.candidate.instructions, &file_path, additional_instructions)
    };
    Ok(PreparedSkillInvocation {
        formatted_prompt,
        provenance: skill_provenance(&skill.candidate.name, skill.candidate.source.as_str())?,
        workspace_id: workspace_id.to_owned(),
        user_message_id: user_message_id.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_invocation_format_is_pi_exact() {
        let block = format_skill_invocation("Review", "Body", "/a/SKILL.md", "");
        assert_eq!(
            block,
            "<skill name=\"Review\" location=\"/a/SKILL.md\">\nReferences are relative to /a.\n\nBody\n</skill>"
        );
    }
}
