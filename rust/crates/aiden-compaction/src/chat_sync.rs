//! `main/services/pi-compaction-session-store.ts` chat↔journal synchronization: visible chat
//! messages are appended to the Pi journal once, guarded by `aiden.chat-message.v1` markers and
//! `aiden.pi-transaction.v1` envelopes; a generation suffix stays open until its visible
//! assistant is durable.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::session::{PI_TRANSACTION_MARKER, SessionError, SessionPort, append_transaction};
use aiden_core::{IdSource, RandomIds};
use aiden_generation_core::messages::{PiModelRef, StandardGrabbedElements, chat_message_to_pi_message};
use aiden_json::{JsString, Value};
use aiden_pi_ai::Content;
use aiden_protocol::ChatMessage;

/// The custom entry that records one visible chat message as journaled.
pub const AIDEN_CHAT_MESSAGE_MARKER: &str = "aiden.chat-message.v1";

fn marker_id(data: &Value) -> Option<&str> {
    data.get("chatMessageId").and_then(Value::as_str).filter(|id| !id.is_empty())
}

fn marker(chat_message_id: &str) -> Value {
    let mut data = aiden_json::Object::new();
    data.insert("chatMessageId", Value::from(chat_message_id));
    Value::Object(data)
}

fn transaction_marker(transaction_id: &str, phase: &str) -> Value {
    let mut data = aiden_json::Object::new();
    data.insert("transactionId", Value::from(transaction_id));
    data.insert("phase", Value::from(phase));
    Value::Object(data)
}

fn assistant_projection(message: &AgentMessage) -> Option<(String, String)> {
    let AgentMessage::Assistant(assistant) = message else { return None };
    let mut text = String::new();
    let mut reasoning = String::new();
    for part in &assistant.content {
        match part {
            Content::Text(value) => text.push_str(&value.text),
            Content::Thinking(value) if value.redacted != Some(true) => {
                if !reasoning.is_empty() {
                    reasoning.push_str("\n\n");
                }
                reasoning.push_str(&value.thinking);
            }
            _ => {}
        }
    }
    Some((text, reasoning))
}

fn visible_assistant_already_at_tail(
    tail: Option<&AgentMessage>,
    visible: &ChatMessage,
    desired: &AgentMessage,
) -> bool {
    if visible.role != aiden_protocol::ChatRole::Assistant {
        return false;
    }
    let Some(tail) = tail else { return false };
    let (Some(actual), Some(expected)) = (assistant_projection(tail), assistant_projection(desired)) else {
        return false;
    };
    actual == expected
}

/// `syncChatMessagesToPiSession`: append visible messages that are not yet represented in the
/// journal (idempotent), including host messages that follow a visible message and custom entries
/// that precede it, all inside one transaction per message.
pub async fn sync_chat_messages_to_pi_session(
    session: &dyn SessionPort,
    messages: &[ChatMessage],
    model: &PiModelRef,
    content_overrides: &BTreeMap<String, JsString>,
    following_messages: &BTreeMap<String, Vec<AgentMessage>>,
    preceding_entries: &BTreeMap<String, Vec<(String, Value)>>,
) -> Result<(), SessionError> {
    let entries = session.branch().await?;
    let mut synchronized: BTreeSet<String> = entries
        .iter()
        .filter_map(|entry| match &entry.kind {
            aiden_agent_runtime::session::EntryKind::Custom { custom_type, data }
                if custom_type == AIDEN_CHAT_MESSAGE_MARKER =>
            {
                marker_id(data).map(str::to_owned)
            }
            _ => None,
        })
        .collect();
    for message in messages {
        if synchronized.contains(&message.id) {
            continue;
        }
        if message.hook_blocked.is_some() {
            continue;
        }
        let desired_value = chat_message_to_pi_message(
            message,
            model,
            true,
            true,
            content_overrides.get(&message.id),
            &StandardGrabbedElements,
        );
        let desired: AgentMessage = aiden_json::from_value(desired_value)
            .map_err(|error| SessionError(format!("Invalid Pi message: {error}")))?;
        let context = session.build_context().await?;
        let tail = context.messages.last();
        let transaction_id = RandomIds.uuid();
        let following = following_messages.get(&message.id).cloned().unwrap_or_default();
        let preceding = preceding_entries.get(&message.id).cloned().unwrap_or_default();
        let visible_id = message.id.clone();
        let desired_for_append = desired.clone();
        append_transaction(session, &transaction_id, async {
            for (custom_type, data) in &preceding {
                session.append_custom_entry(custom_type, data.clone()).await?;
            }
            if !visible_assistant_already_at_tail(tail, message, &desired) {
                session.append_message(&desired_for_append).await?;
            }
            for following in &following {
                session.append_message(following).await?;
            }
            session.append_custom_entry(AIDEN_CHAT_MESSAGE_MARKER, marker(&visible_id)).await?;
            Ok(())
        })
        .await?;
        synchronized.insert(message.id.clone());
    }
    Ok(())
}

/// `appendPiMessages`: one transaction around a batch (and its visible marker).
pub async fn append_pi_messages(
    session: &dyn SessionPort,
    messages: &[AgentMessage],
    visible_chat_message_id: Option<&str>,
) -> Result<(), SessionError> {
    let transaction_id = RandomIds.uuid();
    append_transaction(session, &transaction_id, async {
        for message in messages {
            session.append_message(message).await?;
        }
        if let Some(visible) = visible_chat_message_id {
            session.append_custom_entry(AIDEN_CHAT_MESSAGE_MARKER, marker(visible)).await?;
        }
        Ok(())
    })
    .await
}

/// Whether `chat_message_id` already has its `aiden.chat-message.v1` marker on the branch.
pub async fn has_chat_message_marker(session: &dyn SessionPort, chat_message_id: &str) -> Result<bool, SessionError> {
    Ok(session.branch().await?.iter().any(|entry| {
        matches!(
            &entry.kind,
            aiden_agent_runtime::session::EntryKind::Custom { custom_type, data }
                if custom_type == AIDEN_CHAT_MESSAGE_MARKER && marker_id(data) == Some(chat_message_id)
        )
    }))
}

/// `syncChatMessagesToPiSession(session, [], visibleChatMessageId)`: record one visible chat
/// message's marker once, inside its own transaction, without touching the model context.
pub async fn mark_visible_chat_message(session: &dyn SessionPort, chat_message_id: &str) -> Result<bool, SessionError> {
    if has_chat_message_marker(session, chat_message_id).await? {
        return Ok(false);
    }
    append_pi_messages(session, &[], Some(chat_message_id)).await?;
    Ok(true)
}

/// `beginPiGenerationTurn`: open a generation suffix.
pub async fn begin_pi_generation_turn(session: &dyn SessionPort) -> Result<String, SessionError> {
    let transaction_id = RandomIds.uuid();
    session.append_custom_entry(PI_TRANSACTION_MARKER, transaction_marker(&transaction_id, "begin")).await?;
    Ok(transaction_id)
}

/// `commitPiGenerationTurn`.
pub async fn commit_pi_generation_turn(session: &dyn SessionPort, transaction_id: &str) -> Result<(), SessionError> {
    session.append_custom_entry(PI_TRANSACTION_MARKER, transaction_marker(transaction_id, "commit")).await?;
    Ok(())
}

/// `PiVisibleTurnLease`: a generation suffix that rolls back to the source leaf unless its
/// visible assistant is committed.
///
/// The session is borrowed for a caller that owns it for the lease's lifetime
/// ([`begin_pi_visible_turn_lease`]) or owned for a host that keeps the lease past the call
/// ([`begin_pi_visible_turn_lease_owned`], `aiden-chat-orchestration`'s turn service).
pub struct VisibleTurnLease<'a> {
    session: LeaseSession<'a>,
    /// `Some(None)` is an empty journal (`getLeafId()` null: roll back to its start);
    /// `None` means the source leaf could not be read, so there is nothing to restore to.
    source_leaf: Option<Option<String>>,
    transaction_id: Option<String>,
    closed: bool,
}

enum LeaseSession<'a> {
    Borrowed(&'a dyn SessionPort),
    Owned(Arc<dyn SessionPort>),
}

impl LeaseSession<'_> {
    fn port(&self) -> &dyn SessionPort {
        match self {
            Self::Borrowed(session) => *session,
            Self::Owned(session) => session.as_ref(),
        }
    }
}

impl<'a> VisibleTurnLease<'a> {
    /// Whether the transaction began.
    pub fn started(&self) -> bool {
        self.transaction_id.is_some()
    }

    /// The lease's session (the journal its envelope lives in).
    pub fn session(&self) -> &dyn SessionPort {
        self.session.port()
    }

    /// `commit(visibleChatMessageId)`: journal the visible marker (unless already persisted)
    /// and close the generation transaction.
    pub async fn commit(
        &mut self,
        visible_chat_message_id: &str,
        marker_already_persisted: bool,
    ) -> Result<(), SessionError> {
        if self.closed {
            return Err(SessionError("The Pi visible-turn lease is closed.".into()));
        }
        let Some(transaction_id) = self.transaction_id.clone() else {
            return Err(SessionError("The Pi visible-turn transaction did not start.".into()));
        };
        if !marker_already_persisted {
            append_pi_messages(self.session.port(), &[], Some(visible_chat_message_id)).await?;
        }
        commit_pi_generation_turn(self.session.port(), &transaction_id).await?;
        self.closed = true;
        Ok(())
    }

    /// `rollback()`: move the leaf back to where the lease started.
    pub async fn rollback(&mut self) -> Result<(), SessionError> {
        if self.closed {
            return Ok(());
        }
        if let Some(source) = &self.source_leaf {
            self.session.port().move_to(source.as_deref()).await?;
        }
        self.closed = true;
        Ok(())
    }
}

/// `beginPiVisibleTurnLease`: fail closed when the source leaf cannot be read.
pub async fn begin_pi_visible_turn_lease<'a>(
    session: &'a dyn SessionPort,
    on_begin_error: Option<&(dyn Fn(&SessionError) + Send + Sync)>,
) -> VisibleTurnLease<'a> {
    begin_lease(LeaseSession::Borrowed(session), on_begin_error).await
}

/// [`begin_pi_visible_turn_lease`] over an owned session, for a host that keeps the lease past
/// the opening call (the chat-orchestration turn service holds it until the chat save).
pub async fn begin_pi_visible_turn_lease_owned(
    session: Arc<dyn SessionPort>,
    on_begin_error: Option<&(dyn Fn(&SessionError) + Send + Sync)>,
) -> VisibleTurnLease<'static> {
    begin_lease(LeaseSession::Owned(session), on_begin_error).await
}

async fn begin_lease<'a>(
    session: LeaseSession<'a>,
    on_begin_error: Option<&(dyn Fn(&SessionError) + Send + Sync)>,
) -> VisibleTurnLease<'a> {
    let mut source_leaf = None;
    let mut transaction_id = None;
    let begin = async {
        let leaf = session.port().leaf_id().await?;
        let transaction = begin_pi_generation_turn(session.port()).await?;
        Ok::<_, SessionError>((leaf, transaction))
    };
    match begin.await {
        Ok((leaf, transaction)) => {
            source_leaf = Some(leaf);
            transaction_id = Some(transaction);
        }
        Err(error) => {
            if let Some(report) = on_begin_error {
                report(&error);
            }
        }
    }
    VisibleTurnLease { session, source_leaf, transaction_id, closed: false }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_agent_testkit::memory_session;

    fn model() -> PiModelRef {
        PiModelRef { id: "faux".into(), api: "openai-completions".into(), provider: "faux".into() }
    }

    fn message(id: &str, role: aiden_protocol::ChatRole, content: &str, created_at: f64) -> ChatMessage {
        let role = match role {
            aiden_protocol::ChatRole::User => "user",
            aiden_protocol::ChatRole::Assistant => "assistant",
            aiden_protocol::ChatRole::System => "system",
        };
        aiden_json::from_value(aiden_json::json!({
            "id": id,
            "role": role,
            "content": content,
            "createdAt": created_at,
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn a_first_turn_on_an_empty_journal_rolls_back_to_its_start() {
        let session = memory_session("empty-rollback");
        let mut lease = begin_pi_visible_turn_lease(session.as_ref(), None).await;
        assert!(lease.started());
        session.append_message(&AgentMessage::user_text("unsaved prompt", 10.0)).await.unwrap();
        lease.rollback().await.unwrap();
        assert!(session.build_context().await.unwrap().messages.is_empty(), "the first turn is rolled back too");
    }

    #[tokio::test]
    async fn sync_is_idempotent_and_markers_stay_out_of_context() {
        let session = memory_session("sync");
        let messages = [
            message("user-1", aiden_protocol::ChatRole::User, "Hello", 10.0),
            message("assistant-1", aiden_protocol::ChatRole::Assistant, "Hi", 20.0),
        ];
        sync_chat_messages_to_pi_session(
            session.as_ref(),
            &messages,
            &model(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .await
        .unwrap();
        sync_chat_messages_to_pi_session(
            session.as_ref(),
            &messages,
            &model(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .await
        .unwrap();
        let entries = session.entries().await.unwrap();
        assert_eq!(
            entries
                .iter()
                .filter(|e| matches!(e.kind, aiden_agent_runtime::session::EntryKind::Message { .. }))
                .count(),
            2
        );
        assert_eq!(
            entries
                .iter()
                .filter(|e| matches!(&e.kind, aiden_agent_runtime::session::EntryKind::Custom { custom_type, .. } if custom_type == AIDEN_CHAT_MESSAGE_MARKER))
                .count(),
            2
        );
        assert_eq!(session.build_context().await.unwrap().messages.len(), 2);
    }
}
