//! The chat↔journal turn boundary shared by the desktop, `aiden serve` and the Remote hosts.
//!
//! TS `llmClient.start` does two things before a prompt reaches the model:
//! 1. `syncChatMessagesToPiSession(promptJournal, priorVisibleMessages, model, …)` re-heals the
//!    Pi journal from the saved chat, so a crash between a journal write and the chat save can
//!    never leave a reply the chat does not show in the model's context.
//! 2. `beforeDurableTurn` opens a [`VisibleTurnLease`] around the whole turn; the host commits it
//!    after saving the visible assistant, or rolls it back when the save failed or the turn left
//!    nothing to save. The prompt-time sync is what re-adds the person's prompt after a rollback.
//!
//! Both live here, applied once by [`crate::GenerationService`] for every host.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_agent_core::{AgentError, AgentMessage, CancelSignal};
use aiden_agent_runtime::effects::EffectStore;
use aiden_agent_runtime::{BeforeDurableTurn, RuntimeHarness, SessionPort};
use aiden_chats::store::ChatStore;
use aiden_compaction::chat_sync::{
    VisibleTurnLease, begin_pi_visible_turn_lease_owned, sync_chat_messages_to_pi_session,
};
use aiden_generation_core::messages::PiModelRef;
use aiden_json::{Object, Value};
use aiden_pi_ai::Model;
use aiden_protocol::ChatMessage;

use crate::prompt::on_demand_turn::TurnOnDemandTools;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The saved chat's visible messages before `visible_message_id` (TS `priorVisibleMessages`).
///
/// The current prompt is saved before the turn registers; it is journaled by the harness's own
/// append with its `aiden.chat-message.v1` marker, never by this sync.
pub(crate) fn prior_visible_messages(
    store: &ChatStore,
    chat_id: &str,
    visible_message_id: Option<&str>,
) -> Vec<ChatMessage> {
    let Ok(Some(chat)) = store.get_with_all_files(chat_id) else { return Vec::new() };
    let messages = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
    let cut = visible_message_id
        .and_then(|id| messages.iter().position(|message| message.get("id").and_then(Value::as_str) == Some(id)))
        .unwrap_or(messages.len());
    messages[..cut].iter().filter_map(|message| aiden_json::from_value_ref(message).ok()).collect()
}

/// Every saved visible message of `chat_id`, oldest first.
fn saved_messages(store: &ChatStore, chat_id: &str) -> Vec<ChatMessage> {
    let Ok(Some(chat)) = store.get_with_all_files(chat_id) else { return Vec::new() };
    chat_messages(&chat)
}

/// The visible messages of one saved chat record, oldest first.
pub(crate) fn chat_messages(chat: &Object) -> Vec<ChatMessage> {
    chat.get("messages")
        .and_then(Value::as_array)
        .map(|messages| messages.iter().filter_map(|message| aiden_json::from_value_ref(message).ok()).collect())
        .unwrap_or_default()
}

/// `syncChatMessagesToPiSession(session, messages, model, true)`: append the visible messages the
/// journal does not hold yet, inside one transaction per message.
pub(crate) async fn sync_prompt_history(
    session: &dyn SessionPort,
    messages: &[ChatMessage],
    model: &PiModelRef,
) -> Result<(), String> {
    aiden_generation_core::messages::remember_pdf_names(messages);
    adopt_unmarked_prefix(session, messages).await?;
    sync_chat_messages_to_pi_session(session, messages, model, &BTreeMap::new(), &BTreeMap::new(), &BTreeMap::new())
        .await
        .map_err(|error| error.0)
}

/// The visible text a seeded journal message holds for one chat message (`history_seed`'s
/// projection: text parts only, no images or stored `pi` payloads).
fn same_seed_projection(entry: &AgentMessage, message: &ChatMessage) -> bool {
    match (entry, message.role) {
        (AgentMessage::User(user), aiden_protocol::ChatRole::User) => user.content.text("") == message.content.as_str(),
        (AgentMessage::Assistant(assistant), aiden_protocol::ChatRole::Assistant) => {
            aiden_agent_core::message::assistant_text(assistant, "") == message.content.as_str()
        }
        _ => false,
    }
}

/// The durable evidence that a v0.1 journal's unmarked seed prefix was adopted (a custom entry;
/// it never reaches the model). `aiden.chat-sync-adopted.v1`.
const CHAT_SYNC_ADOPTED_MARKER: &str = "aiden.chat-sync-adopted.v1";

/// Adopts the unmarked seed prefix of a journal written by the v0.1 hosts.
///
/// Before this turn boundary existed, a fresh journal was seeded from the saved chat by appending
/// plain messages, with no `aiden.chat-message.v1` markers. Marking the prefix these messages
/// already hold keeps the prompt-time sync from appending the chat's oldest history a second time
/// when such a profile upgrades. The seed ends where the first marked turn begins (its input is
/// the message right before the first marker); a compaction or summary ends it earlier. One
/// `aiden.chat-sync-adopted.v1` entry records the migration, so later prompts skip this scan.
async fn adopt_unmarked_prefix(session: &dyn SessionPort, messages: &[ChatMessage]) -> Result<(), String> {
    let branch = session.branch().await.map_err(|error| error.0)?;
    let is_marker = |entry: &aiden_agent_runtime::SessionEntry| {
        matches!(
            &entry.kind,
            aiden_agent_runtime::EntryKind::Custom { custom_type, .. }
                if custom_type == aiden_compaction::chat_sync::AIDEN_CHAT_MESSAGE_MARKER
        )
    };
    if branch.iter().any(|entry| {
        matches!(
            &entry.kind,
            aiden_agent_runtime::EntryKind::Custom { custom_type, .. } if custom_type == CHAT_SYNC_ADOPTED_MARKER
        )
    }) {
        return Ok(());
    }
    let seed_end = branch.iter().position(is_marker).map_or(branch.len(), |index| index.saturating_sub(1));
    let mut leading = 0usize;
    for entry in &branch[..seed_end] {
        if matches!(entry.kind, aiden_agent_runtime::EntryKind::Message { .. }) {
            leading += 1;
        } else {
            break;
        }
    }
    if leading == 0 {
        return Ok(());
    }
    let context = session.build_context().await.map_err(|error| error.0)?.messages;
    let mut matched: Vec<&str> = Vec::new();
    for (message, entry) in
        messages.iter().filter(|message| message.hook_blocked.is_none()).zip(context.iter().take(leading))
    {
        if !same_seed_projection(entry, message) {
            break;
        }
        matched.push(message.id.as_str());
    }
    if matched.is_empty() {
        return Ok(());
    }
    for id in matched {
        aiden_compaction::chat_sync::mark_visible_chat_message(session, id).await.map_err(|error| error.0)?;
    }
    session
        .append_custom_entry(CHAT_SYNC_ADOPTED_MARKER, aiden_json::json!({ "version": 1 }))
        .await
        .map_err(|error| error.0)?;
    Ok(())
}

/// `chat.forkedFrom?.summary` of a saved chat (the fork summary a prompt places in its journal).
pub fn saved_fork_summary(store: &ChatStore, chat_id: &str) -> Option<Value> {
    let Ok(Some(chat)) = store.get(chat_id) else { return None };
    chat.get("forkedFrom").and_then(|lineage| lineage.get("summary")).cloned()
}

/// `ensurePiForkSummary(piSession, priorVisibleMessages, forkSummary, model, …)`, run right after
/// the prompt-time sync (`llm-client.ts`): a ready fork summary enters the fork's journal once,
/// right after its last copied message and before the new prompt.
pub async fn ensure_prompt_fork_summary(
    session: &dyn SessionPort,
    store: &ChatStore,
    chat_id: &str,
    prior_visible: &[ChatMessage],
    model: &PiModelRef,
) -> Result<bool, String> {
    let summary = saved_fork_summary(store, chat_id);
    aiden_compaction::fork_summary_journal::ensure_pi_fork_summary(session, prior_visible, summary.as_ref(), model)
        .await
        .map_err(|error| error.0)
}

/// The model a journaled chat message is projected against (`chatMessageToPiMessage`).
pub fn model_ref(model: &Model) -> PiModelRef {
    PiModelRef { id: model.id.clone(), api: model.api.clone(), provider: model.provider.clone() }
}

/// Heal `chat_id`'s journal from every saved visible message: the same prompt-time sync a turn
/// runs, for a host action that reads the journal without a prompt (manual `/compact`).
pub async fn sync_saved_chat(
    session: &dyn SessionPort,
    store: &ChatStore,
    chat_id: &str,
    model: &PiModelRef,
) -> Result<(), String> {
    let messages = saved_messages(store, chat_id);
    sync_prompt_history(session, &messages, model).await
}

/// The harness's fresh system messages for a turn: the head declares the prompt and tools; the
/// rest are the turn's section patches (`AGENTS.md`, `mcp_servers`).
///
/// `llmClient.start` lays a turn out as `[head, ...journalContext, ...sectionPatches]`. Keeping
/// the patches after the replayed history is what keeps the cached prefix stable when
/// `AGENTS.md` changes mid-chat: the base prompt and every earlier message stay byte-identical
/// and the new section only extends the tail, so the prefix misses at most once.
pub(crate) fn replayed_messages(fresh: Vec<AgentMessage>, journal: Vec<AgentMessage>) -> Vec<AgentMessage> {
    let mut systems: Vec<AgentMessage> =
        fresh.into_iter().filter(|message| matches!(message, AgentMessage::System(_))).collect();
    let head = (!systems.is_empty()).then(|| systems.remove(0));
    let mut messages = Vec::with_capacity(journal.len() + 1 + systems.len());
    if let Some(head) = head {
        messages.push(head);
    }
    messages.extend(journal);
    messages.extend(systems);
    messages
}

/// The shared per-turn slot holding the turn's [`VisibleTurnLease`] and journal health.
#[derive(Clone, Default)]
pub(crate) struct PiTurnSlot {
    lease: Arc<Mutex<Option<VisibleTurnLease<'static>>>>,
    journal_healthy: Arc<AtomicBool>,
    /// The saved chat message this turn's input journals (`params.visible_message_id`).
    input_visible_id: Option<String>,
    /// The turn's held-back tools: the list its run declared is journaled with the turn.
    on_demand: Option<Arc<TurnOnDemandTools>>,
}

impl PiTurnSlot {
    pub(crate) fn new(input_visible_id: Option<String>, on_demand: Option<Arc<TurnOnDemandTools>>) -> Self {
        Self { lease: Arc::default(), journal_healthy: Arc::new(AtomicBool::new(true)), input_visible_id, on_demand }
    }

    /// `onJournalError`: a durable batch that failed (or a Stop-interrupted write) leaves the
    /// journal behind the chat; the settled assistant is then reconciled instead of marked.
    pub(crate) fn journal_error_callback(&self) -> aiden_agent_runtime::JournalErrorCallback {
        let healthy = self.journal_healthy.clone();
        Arc::new(move |_message, _cancelled| healthy.store(false, Ordering::SeqCst))
    }

    /// Takes the turn's lease (if the durable turn opened one) with what its settlement needs.
    pub(crate) fn take_pending(
        &self,
        harness: &RuntimeHarness,
        chat_id: String,
        model: PiModelRef,
    ) -> Option<PendingPiTurn> {
        let lease = lock(&self.lease).take()?;
        // An in-flight detached durability write means a batch may land after the terminal event;
        // TS marks the journal unhealthy and waits for it before reconciling (`piJournalHealthy`).
        let settlement = harness.pending_durability_settlement();
        let healthy = self.journal_healthy.load(Ordering::SeqCst) && settlement.is_none();
        Some(PendingPiTurn {
            lease,
            settlement,
            healthy,
            prompt_offered_back: false,
            on_demand: self.on_demand.clone(),
            record: TurnRecord {
                harness: harness.clone(),
                chat_id,
                model,
                input_visible_id: self.input_visible_id.clone(),
            },
        })
    }
}

/// `beforeDurableTurn`: open the turn's visible-turn envelope after prior-tail repair.
struct OpenVisibleTurn {
    session: Arc<dyn SessionPort>,
    slot: PiTurnSlot,
}

#[async_trait::async_trait]
impl BeforeDurableTurn for OpenVisibleTurn {
    async fn prepare(&self, signal: &CancelSignal) -> Result<(), AgentError> {
        let mut lease = begin_pi_visible_turn_lease_owned(
            self.session.clone(),
            None::<&(dyn Fn(&aiden_agent_runtime::SessionError) + Send + Sync)>,
        )
        .await;
        if !lease.started() {
            return Err(AgentError::new("The Pi visible-turn transaction did not start."));
        }
        if signal.is_cancelled() {
            // TS: `if (signal.aborted) { await lease.rollback(); return; }`.
            lease.rollback().await.map_err(|error| AgentError::new(error.0))?;
            return Ok(());
        }
        *lock(&self.slot.lease) = Some(lease);
        Ok(())
    }
}

/// [`OpenVisibleTurn`] over `session`, reporting into `slot`.
pub(crate) fn visible_turn_hook(session: Arc<dyn SessionPort>, slot: PiTurnSlot) -> Arc<dyn BeforeDurableTurn> {
    Arc::new(OpenVisibleTurn { session, slot })
}

/// One settled turn's lease, waiting for its host to commit or roll back the visible chat write.
pub(crate) struct PendingPiTurn {
    lease: VisibleTurnLease<'static>,
    /// `pendingDurabilitySettlement()`: in-flight journal batches to await before reconciling.
    settlement: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
    /// Whether every durable batch landed (TS `piJournalHealthy`).
    healthy: bool,
    /// The run showed nothing and its Stop asked for the prompt back (`emptyOutput`).
    prompt_offered_back: bool,
    on_demand: Option<Arc<TurnOnDemandTools>>,
    record: TurnRecord,
}

/// What a settled turn's reconciliation needs besides its lease.
struct TurnRecord {
    harness: RuntimeHarness,
    chat_id: String,
    model: PiModelRef,
    /// The turn's own saved prompt: a heal journals the chat up to it, never past it.
    input_visible_id: Option<String>,
}

impl PendingPiTurn {
    /// The chat whose visible history this turn journaled.
    pub(crate) fn chat_id(&self) -> &str {
        &self.record.chat_id
    }

    /// The window may take this turn's prompt out of the chat, but only after the rollback: the
    /// rollback must not journal it. If it stays in the chat, the next prompt's sync journals it.
    pub(crate) fn offer_prompt_back(&mut self) {
        self.prompt_offered_back = true;
    }
}

type BoxFuture = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Runs a journal future from host code (inside or outside the tokio runtime), as the compaction
/// store's synchronous helpers do.
fn block_on_journal<F: Future>(future: F) -> Result<F::Output, String> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => Ok(tokio::task::block_in_place(|| handle.block_on(future))),
        Err(_) => {
            let runtime =
                tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
            Ok(runtime.block_on(future))
        }
    }
}

async fn await_settlement(settlement: Option<BoxFuture>) {
    if let Some(settlement) = settlement {
        settlement.await;
    }
}

/// The saved messages a rolled-back turn re-journals before its tool evidence: the chat up to
/// and including the turn's own prompt.
///
/// Nothing the chat holds past the prompt is this turn's to journal there: a queued input
/// admitted while the turn ran is journaled by its own (owed) turn's prompt append, so healing it
/// here would put it in the model's context twice, and the turn's visible assistant follows its
/// tool evidence. Delivered guidance past the prompt is journaled by the next prompt's sync.
fn messages_through_prompt(saved: Vec<ChatMessage>, input_visible_id: Option<&str>) -> Vec<ChatMessage> {
    match input_visible_id.and_then(|id| saved.iter().position(|message| message.id == id)) {
        Some(cut) => saved.into_iter().take(cut + 1).collect(),
        None => saved,
    }
}

/// Heals a rolled-back turn from the chat in TS's detached-settlement order (`finalizePiTurnPersistence`):
/// the saved history through the turn's prompt, then the kept tool evidence
/// (`reconcileDurableEvidenceAfterRollback`), then the visible assistant the host saved. The
/// model then reads prompt → tool calls → reply, never tool calls before the prompt that caused
/// them.
async fn reconcile_rolled_back_turn(
    pending: &TurnRecord,
    session: &dyn SessionPort,
    store: Option<&ChatStore>,
    evidence: bool,
    visible_assistant_id: Option<&str>,
) -> Result<(), String> {
    let saved = store.map(|store| saved_messages(store, &pending.chat_id)).unwrap_or_default();
    let assistant = visible_assistant_id.and_then(|id| saved.iter().find(|message| message.id == id).cloned());
    if store.is_some() {
        let prefix = messages_through_prompt(saved, pending.input_visible_id.as_deref());
        sync_prompt_history(session, &prefix, &pending.model).await?;
    }
    if evidence {
        pending.harness.reconcile_durable_evidence_after_rollback().await.map_err(|error| error.0)?;
    }
    if let Some(assistant) = assistant {
        sync_prompt_history(session, std::slice::from_ref(&assistant), &pending.model).await?;
    }
    Ok(())
}

/// `turnLease.commit(persisted.messageId, { markerAlreadyPersisted })`: close the turn's envelope.
///
/// A healthy turn only records the visible marker and closes the envelope. A turn whose journal
/// batches failed is reconciled from the chat instead (TS `reconcileVisibleAssistant`): roll back
/// the partial envelope, then journal the prompt, the kept tool evidence and the saved assistant
/// once each.
///
/// Returns whether the journal ended consistent with the chat.
pub(crate) fn commit_visible_turn(
    pending: PendingPiTurn,
    visible_message_id: &str,
    marker_already_persisted: bool,
    store: Option<Arc<ChatStore>>,
) -> bool {
    let result = block_on_journal(async move {
        let PendingPiTurn { mut lease, settlement, healthy, record, on_demand, .. } = pending;
        await_settlement(settlement).await;
        if healthy {
            // The on-demand record stays inside this turn's envelope, so a later rollback never
            // loses it and the next turn reads it at once.
            if let Some(held) = &on_demand {
                held.finish(lease.session()).await;
            }
            if lease.commit(visible_message_id, marker_already_persisted).await.is_ok() {
                return Ok(());
            }
            // A marker or envelope failure leaves the envelope open: roll it back and heal from
            // the chat, so the next prompt's sync never sees an orphaned suffix.
            drop(lease.rollback().await);
        } else {
            lease.rollback().await.map_err(|error| error.0)?;
        }
        reconcile_rolled_back_turn(&record, lease.session(), store.as_deref(), true, Some(visible_message_id)).await
    });
    matches!(result, Ok(Ok(())))
}

/// `acknowledgeChatEffectsDurable(chatId, streamId)`: the journal holds the committed turn's tool
/// results, so the next prompt needs no "do not repeat" boundary for them.
pub(crate) fn acknowledge_effects(effects: &EffectStore, chat_id: &str, stream_id: &str) {
    if let Err(error) = effects.acknowledge_chat_effects_durable(chat_id, Some(stream_id)) {
        eprintln!("aiden: could not acknowledge the tool calls of run {stream_id}: {error}");
    }
}

/// [`rollback_visible_turn`] without a caller: a lease whose host never reported back is rolled
/// back before the chat's next prompt, so an unclaimed envelope can never swallow later turns.
pub(crate) async fn rollback_quietly(pending: PendingPiTurn, store: Option<Arc<ChatStore>>) {
    let PendingPiTurn { mut lease, settlement, record, .. } = pending;
    await_settlement(settlement).await;
    drop(lease.rollback().await);
    drop(reconcile_rolled_back_turn(&record, lease.session(), store.as_deref(), true, None).await);
}

/// `turnLease.rollback()`: the assistant was not saved (or the turn left nothing to save).
///
/// The person's visible prompt is re-journaled right away, so a Stop never costs them their
/// words, unless that Stop gives the prompt back; `reconcile_evidence` keeps the tool evidence of
/// a turn whose save failed.
pub(crate) fn rollback_visible_turn(
    pending: PendingPiTurn,
    reconcile_evidence: bool,
    store: Option<Arc<ChatStore>>,
) -> bool {
    let result = block_on_journal(async move {
        let PendingPiTurn { mut lease, settlement, prompt_offered_back, record, .. } = pending;
        await_settlement(settlement).await;
        lease.rollback().await.map_err(|error| error.0)?;
        if prompt_offered_back {
            return Ok(());
        }
        reconcile_rolled_back_turn(&record, lease.session(), store.as_deref(), reconcile_evidence, None).await
    });
    matches!(result, Ok(Ok(())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_pi_ai::{MessageContent, SystemMessage};

    fn system(content: &str, section: Option<(&str, &str)>) -> AgentMessage {
        let mut sections = aiden_json::Object::new();
        if let Some((name, text)) = section {
            sections.insert(name, Value::from(text));
        }
        AgentMessage::System(SystemMessage {
            content: MessageContent::Text(content.to_owned()),
            sections: (!sections.is_empty()).then_some(sections),
            tools_added: None,
            tools_removed: None,
            timestamp: 0.0,
        })
    }

    fn text_of(message: &AgentMessage) -> String {
        aiden_json::to_string(&aiden_json::to_value(message).unwrap())
    }

    /// `llmClient.start` builds `[head, ...journalContext, ...sectionPatches]`; a mid-chat
    /// `AGENTS.md` edit then only replaces the tail patch, never the head or the history.
    #[test]
    fn the_turns_section_patches_stay_after_the_replayed_journal() {
        let head = system("BASE PROMPT", None);
        let journal_note = system("journaled system note", Some(("canvas", "one file")));
        let history_user = AgentMessage::user_text("first prompt", 1.0);
        let agents_one = system("", Some(("agents-instructions-x", "Use tabs.")));
        let replayed =
            replayed_messages(vec![head.clone(), agents_one.clone()], vec![history_user.clone(), journal_note.clone()]);
        let kinds: Vec<String> = replayed.iter().map(text_of).collect();
        assert!(kinds[0].contains("BASE PROMPT"), "{kinds:?}");
        assert_eq!(kinds[1], text_of(&history_user), "{kinds:?}");
        assert_eq!(kinds[2], text_of(&journal_note), "{kinds:?}");
        assert_eq!(kinds[3], text_of(&agents_one), "{kinds:?}");

        // The edited instructions are a new tail: the head and every earlier message hold bytes.
        let agents_two = system("", Some(("agents-instructions-x", "Use spaces.")));
        let next = replayed_messages(vec![head, agents_two], vec![history_user, journal_note]);
        for index in 0..3 {
            assert_eq!(text_of(&next[index]), kinds[index], "message {index} keeps its bytes");
        }
        assert!(text_of(&next[3]).contains("Use spaces."));
        assert!(!text_of(&next[3]).contains("Use tabs."));
    }

    /// A v0.1 journal seeded from the chat (plain messages, no markers) is marked in place, so
    /// the first prompt after the upgrade does not journal the chat's oldest history twice.
    #[tokio::test]
    async fn a_v01_seeded_journal_is_adopted_instead_of_appended_twice() {
        let session = aiden_agent_testkit::memory_session("seeded");
        session.append_message(&AgentMessage::user_text("first prompt", 1.0)).await.unwrap();
        session
            .append_message(&AgentMessage::Assistant(aiden_agent_testkit::text_reply("first answer")))
            .await
            .unwrap();
        let messages: Vec<ChatMessage> =
            [("u1", "user", "first prompt", 1.0), ("a1", "assistant", "first answer", 2.0)]
                .into_iter()
                .map(|(id, role, content, at)| {
                    aiden_json::from_value(aiden_json::json!({
                        "id": id, "role": role, "content": content, "createdAt": at
                    }))
                    .unwrap()
                })
                .collect();
        let model = PiModelRef { id: "faux".into(), api: "openai-completions".into(), provider: "faux".into() };
        sync_prompt_history(session.as_ref(), &messages, &model).await.unwrap();
        sync_prompt_history(session.as_ref(), &messages, &model).await.unwrap();
        let context = session.build_context().await.unwrap().messages;
        assert_eq!(context.len(), 2, "the seeded history is marked, not appended again");
        assert!(aiden_compaction::chat_sync::has_chat_message_marker(session.as_ref(), "u1").await.unwrap());
        assert!(aiden_compaction::chat_sync::has_chat_message_marker(session.as_ref(), "a1").await.unwrap());
    }
}
