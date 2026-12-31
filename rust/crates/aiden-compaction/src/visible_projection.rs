//! `projectVisibleHistoryWithoutSkills` (`main/services/pi-compaction-session-store.ts`).
//!
//! With skills disabled, old journal messages may still contain expanded skill inputs, tool
//! results, or summaries of those values. They stay durable but must not enter inference,
//! compaction, or history recall. The projection rebuilds the branch from the visible chat
//! messages and only appends the durable entries written after the projection was created, so new
//! messages (including normal tool pairs) land in the real journal and are seen by the next turn.
//!
//! This port carries visible messages, a fork's ready summary
//! ([`project_visible_history_without_skills_with_fork_summary`]), design-canvas notes
//! (`withJournaledCanvasStatusNote`, `withDesignInspectNote`), workspace-attached transition notes
//! ([`crate::workspace_attached`]), and the on-demand declaration record.

use std::collections::HashMap;
use std::sync::Arc;

use aiden_agent_runtime::design_notes::{CANVAS_STATUS_SECTION, DESIGN_PAGE_INSPECT_SECTION};
use aiden_agent_runtime::session::{
    EntryKind, ProjectedSession, SessionContext, SessionEntry, SessionError, SessionPort, build_context_entries,
};
use aiden_generation_core::messages::{PiModelRef, StandardGrabbedElements, chat_message_to_pi_message};
use aiden_json::Value;
use aiden_protocol::ChatMessage;
use async_trait::async_trait;

use crate::chat_sync::AIDEN_CHAT_MESSAGE_MARKER;

/// `ON_DEMAND_DECLARED_ENTRY` (`main/services/on-demand-tools.ts`). The chat-orchestration crate
/// defines the same wire constant; compaction sits below it, so the string is repeated here.
pub const ON_DEMAND_DECLARED_ENTRY: &str = "aiden.on-demand-declared.v1";

/// The synthetic id prefixes the projection gives its entries.
pub const VISIBLE_MESSAGE_PREFIX: &str = "visible-skill-free-";
/// The synthetic id prefix of a message's chat-marker.
pub const VISIBLE_MARKER_PREFIX: &str = "visible-skill-free-marker-";
/// The synthetic id prefix of a carried-forward design-canvas note.
pub const VISIBLE_NOTE_PREFIX: &str = "visible-skill-free-note-";
/// The synthetic id of the carried-forward on-demand declaration.
pub const VISIBLE_ON_DEMAND_ID: &str = "visible-skill-free-on-demand-declared";

fn marker_id(data: &Value) -> Option<&str> {
    data.get("chatMessageId").and_then(Value::as_str).filter(|id| !id.is_empty())
}

fn is_design_canvas_note(message: &aiden_agent_core::AgentMessage) -> bool {
    let aiden_agent_core::AgentMessage::System(system) = message else {
        return false;
    };
    system.sections.as_ref().is_some_and(|sections| {
        sections.contains_key(CANVAS_STATUS_SECTION) || sections.contains_key(DESIGN_PAGE_INSPECT_SECTION)
    })
}

/// `canvasStatusNotesByMessage(branch)`: design-canvas notes (`design-canvas-status` and
/// `design-page-inspect`) on `branch`, keyed by the visible chat message whose
/// `aiden.chat-message.v1` marker precedes them.
fn canvas_status_notes_by_message(branch: &[SessionEntry]) -> HashMap<String, Vec<SessionEntry>> {
    let mut notes: HashMap<String, Vec<SessionEntry>> = HashMap::new();
    let mut after: Option<String> = None;
    for entry in branch {
        if let EntryKind::Custom { custom_type, data } = &entry.kind
            && custom_type == AIDEN_CHAT_MESSAGE_MARKER
            && let Some(id) = marker_id(data)
        {
            after = Some(id.to_owned());
        }
        let EntryKind::Message { message } = &entry.kind else {
            continue;
        };
        let Some(after_id) = after.as_ref() else {
            continue;
        };
        if !is_design_canvas_note(message) {
            continue;
        }
        notes.entry(after_id.clone()).or_default().push(entry.clone());
    }
    notes
}

/// `onDemandDeclaredOfBranch`: the on-demand list the latest run on `branch` recorded, or none.
pub fn on_demand_declared_of_branch(branch: &[SessionEntry]) -> Vec<String> {
    for entry in branch.iter().rev() {
        let EntryKind::Custom { custom_type, data } = &entry.kind else { continue };
        if custom_type != ON_DEMAND_DECLARED_ENTRY {
            continue;
        }
        let Some(names) = data.get("names").and_then(Value::as_array) else { return Vec::new() };
        return names.iter().filter_map(Value::as_str).take(200).map(str::to_owned).collect();
    }
    Vec::new()
}

/// The projection over one durable session.
struct VisibleWithoutSkills {
    inner: Arc<dyn SessionPort>,
    visible: Vec<SessionEntry>,
    original_leaf: Option<String>,
}

impl VisibleWithoutSkills {
    async fn combined(&self) -> Result<Vec<SessionEntry>, SessionError> {
        let durable = self.inner.branch().await?;
        let suffix = match &self.original_leaf {
            // The journal was empty: all it holds now belongs to this turn.
            None => durable,
            Some(leaf) => match durable.iter().position(|entry| &entry.id == leaf) {
                Some(index) => durable[index + 1..].to_vec(),
                // The journal moved away from the projection's leaf: never resurrect unrelated
                // history, only the visible turn.
                None => Vec::new(),
            },
        };
        let mut combined = self.visible.clone();
        combined.extend(suffix);
        Ok(combined)
    }
}

#[async_trait]
impl SessionPort for VisibleWithoutSkills {
    fn session_id(&self) -> String {
        self.inner.session_id()
    }

    async fn append_message(&self, message: &aiden_agent_core::AgentMessage) -> Result<String, SessionError> {
        self.inner.append_message(message).await
    }

    async fn append_compaction(
        &self,
        compaction: aiden_agent_runtime::session::CompactionAppend,
    ) -> Result<String, SessionError> {
        self.inner.append_compaction(compaction).await
    }

    async fn append_branch_summary(&self, _from_id: &str, _summary: &str) -> Result<String, SessionError> {
        Err(SessionError("A projected Pi session cannot append a branch summary.".to_owned()))
    }

    async fn append_custom_entry(&self, custom_type: &str, data: Value) -> Result<String, SessionError> {
        self.inner.append_custom_entry(custom_type, data).await
    }

    async fn build_context(&self) -> Result<SessionContext, SessionError> {
        Ok(SessionContext { messages: build_context_entries(&self.combined().await?) })
    }

    async fn branch(&self) -> Result<Vec<SessionEntry>, SessionError> {
        self.combined().await
    }

    async fn entries(&self) -> Result<Vec<SessionEntry>, SessionError> {
        self.combined().await
    }

    async fn leaf_id(&self) -> Result<Option<String>, SessionError> {
        self.inner.leaf_id().await
    }

    async fn move_to(&self, id: Option<&str>) -> Result<(), SessionError> {
        self.inner.move_to(id).await
    }
}

/// `projectVisibleHistoryWithoutSkills`: execute from visible history while skills are disabled.
pub async fn project_visible_history_without_skills(
    session: Arc<dyn SessionPort>,
    visible_messages: &[ChatMessage],
    model: &PiModelRef,
) -> Result<ProjectedSession, SessionError> {
    project_visible_history_without_skills_with_fork_summary(session, visible_messages, model, None).await
}

/// `projectVisibleHistoryWithoutSkills(session, visible, model, forkSummary)`: a fork's ready
/// summary (`chat.forkedFrom.summary`) follows its last copied message here too; the durable
/// journal's copy is hidden with the rest of the skill-era entries.
pub async fn project_visible_history_without_skills_with_fork_summary(
    session: Arc<dyn SessionPort>,
    visible_messages: &[ChatMessage],
    model: &PiModelRef,
    fork_summary: Option<&Value>,
) -> Result<ProjectedSession, SessionError> {
    let fork_summary = crate::fork_summary_journal::ready_fork_summary(fork_summary);
    let original_leaf = session.leaf_id().await?;
    let durable_branch = session.branch().await?;
    let notes_after = canvas_status_notes_by_message(&durable_branch);
    let messages: Vec<&ChatMessage> =
        visible_messages.iter().filter(|message| message.hook_blocked.is_none()).collect();
    let visible_ids: std::collections::HashSet<&str> = messages.iter().map(|message| message.id.as_str()).collect();
    let mut attached_notes = crate::workspace_attached::attached_notes_by_message(&durable_branch, &visible_ids)?;
    let mut visible: Vec<SessionEntry> = Vec::with_capacity(messages.len() * 2 + 1);
    visible.append(&mut attached_notes.before_first);
    for message in messages {
        let marker = SessionEntry {
            id: format!("{VISIBLE_MARKER_PREFIX}{}", message.id),
            parent_id: None,
            timestamp: message.created_at,
            kind: EntryKind::Custom {
                custom_type: AIDEN_CHAT_MESSAGE_MARKER.to_owned(),
                data: aiden_json::json!({ "chatMessageId": message.id }),
            },
        };
        let desired = chat_message_to_pi_message(message, model, true, true, None, &StandardGrabbedElements);
        let desired: aiden_agent_core::AgentMessage =
            aiden_json::from_value(desired).map_err(|error| SessionError(format!("Invalid Pi message: {error}")))?;
        visible.push(SessionEntry {
            id: format!("{VISIBLE_MESSAGE_PREFIX}{}", message.id),
            parent_id: None,
            timestamp: message.created_at,
            kind: EntryKind::Message { message: desired },
        });
        let timestamp = marker.timestamp;
        visible.push(marker);
        if let Some((after, text)) = &fork_summary
            && *after == message.id
        {
            visible.push(SessionEntry {
                id: format!(
                    "{VISIBLE_MESSAGE_PREFIX}{}{after}",
                    crate::fork_summary_journal::FORK_SUMMARY_ENTRY_PREFIX
                ),
                parent_id: None,
                timestamp,
                kind: EntryKind::Message {
                    message: aiden_agent_core::AgentMessage::BranchSummary(aiden_agent_core::BranchSummaryMessage {
                        summary: text.clone(),
                        from_id: String::new(),
                        timestamp,
                    }),
                },
            });
        }
        // Design canvas notes earlier turns sent stay where they were, so a turn whose counts are
        // unchanged adds no note and the prefix holds.
        if let Some(notes) = notes_after.get(&message.id) {
            for note in notes {
                let EntryKind::Message { message: note_message } = &note.kind else {
                    continue;
                };
                visible.push(SessionEntry {
                    id: format!("{VISIBLE_NOTE_PREFIX}{}", note.id),
                    parent_id: None,
                    timestamp: note.timestamp,
                    kind: EntryKind::Message { message: note_message.clone() },
                });
            }
        }
        // Workspace-attached notes stay anchored to the turn where the chat moved folders rather
        // than sliding ahead of newer messages.
        if let Some(mut notes) = attached_notes.after_message.remove(message.id.as_str()) {
            visible.append(&mut notes);
        }
    }
    // A run's declaration holds only tool names. Carried forward, the next run declares them in
    // the same place, so its cached tool prefix holds; a newer record appended later wins.
    if durable_branch.iter().any(
        |entry| matches!(&entry.kind, EntryKind::Custom { custom_type, .. } if custom_type == ON_DEMAND_DECLARED_ENTRY),
    ) {
        let names = on_demand_declared_of_branch(&durable_branch);
        visible.push(SessionEntry {
            id: VISIBLE_ON_DEMAND_ID.to_owned(),
            parent_id: None,
            timestamp: 0.0,
            kind: EntryKind::Custom {
                custom_type: ON_DEMAND_DECLARED_ENTRY.to_owned(),
                data: aiden_json::json!({ "names": names }),
            },
        });
    }
    // Compaction fences writes against the real durable leaf. Keep that identity as an inert
    // boundary after the synthetic prefix, without exposing its data.
    if let Some(leaf) = &original_leaf {
        visible.push(SessionEntry {
            id: leaf.clone(),
            parent_id: None,
            timestamp: 0.0,
            kind: EntryKind::Custom {
                custom_type: "aiden.skills-hidden-context-boundary.v1".to_owned(),
                data: Value::Null,
            },
        });
    }
    let ids: Vec<String> = visible.iter().map(|entry| entry.id.clone()).collect();
    for (index, entry) in visible.iter_mut().enumerate() {
        entry.parent_id = index.checked_sub(1).map(|previous| ids[previous].clone());
    }
    let view = Arc::new(VisibleWithoutSkills { inner: session, visible, original_leaf });
    Ok(ProjectedSession::new(view))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_demand_declaration_reads_the_latest_record() {
        let entry = |id: &str, names: Value| SessionEntry {
            id: id.to_owned(),
            parent_id: None,
            timestamp: 0.0,
            kind: EntryKind::Custom {
                custom_type: ON_DEMAND_DECLARED_ENTRY.to_owned(),
                data: aiden_json::json!({ "names": names }),
            },
        };
        let branch = vec![entry("one", aiden_json::json!(["read_file"])), entry("two", aiden_json::json!(["glob"]))];
        assert_eq!(on_demand_declared_of_branch(&branch), vec!["glob"]);
        assert_eq!(on_demand_declared_of_branch(&[]), Vec::<String>::new());
    }

    /// `entry.seq > cutoff` with a cutoff of -1 (`pi-compaction-session-store.ts:868, 981`): with Skills off,
    /// the first prompt of a chat without a journal reaches the model.
    #[tokio::test]
    async fn the_first_prompt_of_an_empty_journal_is_in_the_context() {
        let session = aiden_agent_testkit::memory_session("empty");
        let before = aiden_json::json!({ "id": "u1", "role": "user", "content": "Read this", "createdAt": 1 });
        let before = [aiden_json::from_value(before).unwrap()];
        let model = PiModelRef { id: "m".into(), api: "openai-completions".into(), provider: "p".into() };
        let turn = project_visible_history_without_skills(session.clone(), &before, &model).await.unwrap();
        session.append_message(&aiden_agent_testkit::user("What does it say?")).await.unwrap();
        let context = turn.build_context().await.unwrap().messages;
        let texts: Vec<_> = context.iter().map(aiden_agent_testkit::message_text).collect();
        assert_eq!(texts, ["Read this", "What does it say?"]);
    }
}
