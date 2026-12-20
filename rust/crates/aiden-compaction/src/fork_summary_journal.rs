//! A fork summary in the Pi journal (`pi-compaction-session-store.ts`): the source journal's
//! entries after a copied message (`piJournalForkPrefix`, `journalEntriesAfter`), the model text a
//! ready summary contributes (`forkSummaryModelText`), and placing it once right after the fork's
//! last copied message (`ensurePiForkSummary`).
//!
//! Entries are written under TS's deterministic `aiden-fork-summary-<afterMessageId>` entry id
//! with `fromId: null` and `details: { readFiles, modifiedFiles }`. "Already placed" checks that
//! id first and keeps text-equality fallback for older Rust-written journals and skills-off
//! projections.

use std::collections::{BTreeMap, BTreeSet};

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::session::{
    BranchSummaryAppend, EntryKind, PI_TRANSACTION_MARKER, SessionEntry, SessionError, SessionPort,
};
use aiden_generation_core::messages::PiModelRef;
use aiden_json::Value;
use aiden_protocol::ChatMessage;

use crate::chat_sync::{AIDEN_CHAT_MESSAGE_MARKER, sync_chat_messages_to_pi_session};
use crate::session_store::PiCompactionSessionStore;

/// `FORK_SUMMARY_ENTRY_PREFIX`.
pub const FORK_SUMMARY_ENTRY_PREFIX: &str = "aiden-fork-summary-";

fn marker_id(data: &Value) -> Option<&str> {
    data.get("chatMessageId").and_then(Value::as_str).filter(|id| !id.is_empty())
}

fn is_marker_for(entry: &SessionEntry, id: &str) -> bool {
    matches!(&entry.kind, EntryKind::Custom { custom_type, data }
        if custom_type == AIDEN_CHAT_MESSAGE_MARKER && marker_id(data) == Some(id))
}

/// `transactionMarker(entry.data)`: `(transactionId, phase)` of an `aiden.pi-transaction.v1` entry.
fn transaction_at(branch: &[SessionEntry], index: usize) -> Option<(&str, &str)> {
    let EntryKind::Custom { custom_type, data } = &branch.get(index)?.kind else { return None };
    if custom_type != PI_TRANSACTION_MARKER {
        return None;
    }
    let id = data.get("transactionId").and_then(Value::as_str).filter(|id| !id.is_empty())?;
    let phase = data.get("phase").and_then(Value::as_str).filter(|p| matches!(*p, "begin" | "commit"))?;
    Some((id, phase))
}

/// `piJournalForkPrefix(branch, copied)`: the length of the source branch prefix through the
/// last copied message's marker, extended to the commit that closes every transaction open at
/// that point. `None` when that boundary is not provable.
pub fn pi_journal_fork_prefix(branch: &[SessionEntry], last_source_id: &str) -> Option<usize> {
    let marker_index = branch.iter().rposition(|entry| is_marker_for(entry, last_source_id))?;
    let mut open = BTreeSet::new();
    for index in 0..=marker_index {
        match transaction_at(branch, index) {
            Some((id, "begin")) => {
                open.insert(id.to_owned());
            }
            Some((id, _)) => {
                open.remove(id);
            }
            None => {}
        }
    }
    let mut cut = marker_index;
    while !open.is_empty() {
        cut += 1;
        // Only commits may separate the marker from its closing boundary.
        let (id, phase) = transaction_at(branch, cut)?;
        if phase != "commit" {
            return None;
        }
        open.remove(id);
    }
    Some(cut + 1)
}

/// `journalEntriesAfter(chatId, messageId)`: the source journal entries after a copied message's
/// settled boundary, for a fork summary. `None` when the chat has no journal or the boundary is
/// not provable; nothing is created for a chat without history.
pub async fn journal_entries_after(
    store: &PiCompactionSessionStore,
    chat_id: &str,
    message_id: &str,
) -> Result<Option<Vec<SessionEntry>>, String> {
    if !store.has_chat_history(chat_id).await.map_err(|error| error.to_string())? {
        return Ok(None);
    }
    let session = store.open_chat(chat_id).await.map_err(|error| error.to_string())?;
    let branch = session.branch().await.map_err(|error| error.0)?;
    Ok(pi_journal_fork_prefix(&branch, message_id).map(|prefix| branch[prefix..].to_vec()))
}

fn file_section(tag: &str, paths: &[String]) -> String {
    if paths.is_empty() { String::new() } else { format!("\n\n<{tag}>\n{}\n</{tag}>", paths.join("\n")) }
}

fn paths(summary: &Value, key: &str) -> Vec<String> {
    summary
        .get("files")
        .and_then(|files| files.get(key))
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default()
}

/// `forkSummaryModelText(summary)`: the text a ready fork summary contributes to the fork's
/// model context.
pub fn fork_summary_model_text(summary: &Value) -> String {
    let text = summary.get("text").and_then(Value::as_str).unwrap_or("");
    format!(
        "This chat was forked from another chat. After the fork point, the original chat continued as summarized here; \
         none of it has happened in this chat.\n\n{text}{}{}",
        file_section("read-files", &paths(summary, "read")),
        file_section("modified-files", &paths(summary, "modified")),
    )
}

/// A ready summary with text: `(afterMessageId, model text)`.
pub fn ready_fork_summary(summary: Option<&Value>) -> Option<(&str, String)> {
    let summary = summary?;
    if summary.get("state").and_then(Value::as_str) != Some("ready") {
        return None;
    }
    summary.get("text").and_then(Value::as_str).filter(|text| !text.is_empty())?;
    let after = summary.get("afterMessageId").and_then(Value::as_str)?;
    Some((after, fork_summary_model_text(summary)))
}

/// `ensurePiForkSummary(session, messages, summary, model)`: place a ready fork summary in the
/// journal right after the fork's last copied message, once. Messages through that point are
/// synchronized first, so a journal created lazily still orders the summary before anything
/// newer. `false` when the summary is not ready, is already placed, or its place has passed (a
/// later message is synchronized).
pub async fn ensure_pi_fork_summary(
    session: &dyn SessionPort,
    messages: &[ChatMessage],
    summary: Option<&Value>,
    model: &PiModelRef,
) -> Result<bool, SessionError> {
    let Some((after, text)) = ready_fork_summary(summary) else { return Ok(false) };
    let Some(through) = messages.iter().position(|message| message.id == after) else { return Ok(false) };
    let id = format!("{FORK_SUMMARY_ENTRY_PREFIX}{after}");
    let branch = session.branch().await?;
    let placed = branch.iter().any(|entry| {
        entry.id == id
            || matches!(&entry.kind, EntryKind::BranchSummary { summary, .. } if *summary == text)
            // A skills-off projection carries the summary as a message entry in the same place.
            || matches!(&entry.kind, EntryKind::Message { message: AgentMessage::BranchSummary(summary) }
                if summary.summary == text)
    });
    if placed {
        return Ok(false);
    }
    let later: BTreeSet<&str> = messages[through + 1..].iter().map(|message| message.id.as_str()).collect();
    let passed = branch.iter().any(|entry| {
        matches!(&entry.kind, EntryKind::Custom { custom_type, data }
            if custom_type == AIDEN_CHAT_MESSAGE_MARKER && marker_id(data).is_some_and(|id| later.contains(id)))
    });
    if passed {
        return Ok(false);
    }
    sync_chat_messages_to_pi_session(
        session,
        &messages[..=through],
        model,
        &BTreeMap::new(),
        &BTreeMap::new(),
        &BTreeMap::new(),
    )
    .await?;
    let details = aiden_json::json!({
        "readFiles": summary.map(|s| paths(s, "read")).unwrap_or_default(),
        "modifiedFiles": summary.map(|s| paths(s, "modified")).unwrap_or_default(),
    });
    session
        .append_branch_summary_with(BranchSummaryAppend {
            id: Some(id),
            from_id: None,
            summary: text,
            details: Some(details),
            from_hook: false,
        })
        .await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn custom(id: &str, custom_type: &str, data: Value) -> SessionEntry {
        SessionEntry {
            id: id.to_owned(),
            parent_id: None,
            timestamp: 0.0,
            kind: EntryKind::Custom { custom_type: custom_type.to_owned(), data },
        }
    }

    #[test]
    fn the_fork_prefix_ends_at_the_commit_that_closes_the_marked_turn() {
        let tx = |id: &str, phase: &str| {
            custom(id, PI_TRANSACTION_MARKER, aiden_json::json!({ "transactionId": "t", "phase": phase }))
        };
        let marker = |id: &str, message: &str| {
            custom(id, AIDEN_CHAT_MESSAGE_MARKER, aiden_json::json!({ "chatMessageId": message }))
        };
        let branch = vec![tx("1", "begin"), marker("2", "a1"), tx("3", "commit"), marker("4", "u2")];
        assert_eq!(pi_journal_fork_prefix(&branch, "a1"), Some(3));
        assert_eq!(pi_journal_fork_prefix(&branch, "u2"), Some(4));
        assert_eq!(pi_journal_fork_prefix(&branch, "missing"), None);
        let torn = vec![tx("1", "begin"), marker("2", "a1"), marker("3", "u2")];
        assert_eq!(pi_journal_fork_prefix(&torn, "a1"), None);
    }

    #[test]
    fn the_model_text_names_the_fork_and_lists_its_files() {
        let summary = aiden_json::json!({
            "state": "ready", "afterMessageId": "a1", "text": "Did it.",
            "files": { "read": ["notes.md"], "modified": [] },
        });
        assert_eq!(
            fork_summary_model_text(&summary),
            "This chat was forked from another chat. After the fork point, the original chat continued as summarized \
             here; none of it has happened in this chat.\n\nDid it.\n\n<read-files>\nnotes.md\n</read-files>"
        );
        assert!(ready_fork_summary(Some(&aiden_json::json!({ "state": "pending", "afterMessageId": "a1" }))).is_none());
    }

    #[tokio::test]
    async fn a_skills_off_projection_already_holds_the_summary() {
        let chat = |id: &str, role: &str, content: &str| -> ChatMessage {
            aiden_json::from_value(aiden_json::json!({ "id": id, "role": role, "content": content, "createdAt": 1 }))
                .unwrap()
        };
        let messages = vec![chat("u1", "user", "hi"), chat("a1", "assistant", "hello")];
        let summary = aiden_json::json!({ "state": "ready", "afterMessageId": "a1", "text": "Did it." });
        let model = PiModelRef { id: "m".into(), api: "openai-completions".into(), provider: "p".into() };
        let projected = crate::visible_projection::project_visible_history_without_skills_with_fork_summary(
            aiden_agent_testkit::memory_session("fork"),
            &messages,
            &model,
            Some(&summary),
        )
        .await
        .unwrap();
        assert!(!ensure_pi_fork_summary(&projected, &messages, Some(&summary), &model).await.unwrap());
        let journal = aiden_agent_testkit::memory_session("plain");
        assert!(ensure_pi_fork_summary(journal.as_ref(), &messages, Some(&summary), &model).await.unwrap());
        let branch = journal.branch().await.unwrap();
        let entry = branch.last().expect("fork summary entry");
        assert_eq!(entry.id, "aiden-fork-summary-a1");
        assert_eq!(
            entry.kind,
            EntryKind::BranchSummary {
                summary: fork_summary_model_text(&summary),
                from_id: String::new(),
                details: Some(aiden_json::json!({ "readFiles": [], "modifiedFiles": [] })),
                from_hook: false,
            }
        );
        // Second call is idempotent by entry id.
        assert!(!ensure_pi_fork_summary(journal.as_ref(), &messages, Some(&summary), &model).await.unwrap());
    }

    #[tokio::test]
    async fn ensure_pi_fork_summary_writes_read_and_modified_files_in_details() {
        let chat = |id: &str, role: &str, content: &str| -> ChatMessage {
            aiden_json::from_value(aiden_json::json!({ "id": id, "role": role, "content": content, "createdAt": 1 }))
                .unwrap()
        };
        let messages = vec![chat("u1", "user", "hi"), chat("a1", "assistant", "hello")];
        let summary = aiden_json::json!({
            "state": "ready",
            "afterMessageId": "a1",
            "text": "Investigated.",
            "files": { "read": ["src/a.rs"], "modified": ["src/b.rs"] },
        });
        let model = PiModelRef { id: "m".into(), api: "openai-completions".into(), provider: "p".into() };
        let journal = aiden_agent_testkit::memory_session("files");
        assert!(ensure_pi_fork_summary(journal.as_ref(), &messages, Some(&summary), &model).await.unwrap());
        let branch = journal.branch().await.unwrap();
        let entry = branch.last().expect("fork summary entry");
        assert_eq!(entry.id, "aiden-fork-summary-a1");
        assert_eq!(
            entry.kind,
            EntryKind::BranchSummary {
                summary: fork_summary_model_text(&summary),
                from_id: String::new(),
                details: Some(aiden_json::json!({ "readFiles": ["src/a.rs"], "modifiedFiles": ["src/b.rs"] })),
                from_hook: false,
            }
        );
    }
}
