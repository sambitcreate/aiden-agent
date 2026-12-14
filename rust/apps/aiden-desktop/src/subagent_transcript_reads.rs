//! Re-reads of helpers' saved conversations (`environment-panel.tsx`'s `transcriptReader`).
//!
//! The Subagents detail and the expanded helper chat ask for a read when what this window holds
//! of a helper's conversation is incomplete (a gap in the streamed updates, a helper opened before
//! anything streamed here, or a run that moved while its updates stream elsewhere). The
//! [`SubagentTranscriptReader`] coalesces those asks per run; each read goes to the private
//! transcript store off the UI thread (`subagentsApi.get` → `subagents:get`) and comes back as a
//! [`SubagentsEvent::TranscriptRead`]. A read that fails is remembered per run so the helper shows
//! "Couldn't load the latest steps." with Try again.

use std::collections::BTreeMap;
use std::sync::Arc;

use aiden_transcript_core::subagent_helper_chat::{
    subagent_helper_chat_transcript, subagent_helper_refetch_awaits_final, subagent_helper_refetch_skip_revision,
    subagent_helper_transcript_refetch_reason, subagent_helper_transcripts_recovered, subagent_transcript_is_final,
};
use aiden_transcript_core::subagent_transcript::SubagentTranscriptV1;
use aiden_transcript_core::subagent_transcript_reader::{
    SUBAGENT_TRANSCRIPT_READ_INTERVAL_MS, SubagentTranscriptReadRequest, SubagentTranscriptReadTicket,
    SubagentTranscriptReader, SubagentTranscriptReaderEvent,
};
use aiden_transcript_core::subagent_view::snapshot_fields;

use crate::app::{App, AppEvent, UiEvent};
use crate::environment_ui::EnvironmentTab;
use crate::subagents_ui::SubagentsEvent;

/// The reader plus the per-chat failed reads (`transcriptRefetchFailures`).
#[derive(Default)]
pub struct TranscriptReads {
    reader: Option<SubagentTranscriptReader>,
    /// `{ chatId, byRunId }`: the reason of each run's failed read in the reader's chat.
    failures: (Option<String>, BTreeMap<String, String>),
    /// The helper-chat state last seen, to clear failures once a conversation arrives another way.
    last_state: Option<aiden_transcript_core::subagent_helper_chat::SubagentHelperChatState>,
}

impl std::fmt::Debug for TranscriptReads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TranscriptReads").field("failures", &self.failures).finish_non_exhaustive()
    }
}

impl TranscriptReads {
    /// `transcriptRefreshFailed(runId)`: a read of this run's saved conversation failed.
    pub fn failed(&self, chat_id: Option<&str>, run_id: &str) -> bool {
        self.failures.0.as_deref() == chat_id && self.failures.1.contains_key(run_id)
    }

    fn settle(&mut self, chat_id: &str, run_id: &str, failed_reason: Option<String>) {
        if self.failures.0.as_deref() != Some(chat_id) {
            self.failures = (Some(chat_id.to_owned()), BTreeMap::new());
        }
        match failed_reason {
            Some(reason) => {
                self.failures.1.insert(run_id.to_owned(), reason);
            }
            None => {
                self.failures.1.remove(run_id);
            }
        }
    }
}

fn reader(s: &mut App) -> &mut SubagentTranscriptReader {
    let clock = Arc::clone(&s.env.clock);
    s.subagents_ui.transcript_reads.reader.get_or_insert_with(|| {
        SubagentTranscriptReader::new(
            SUBAGENT_TRANSCRIPT_READ_INTERVAL_MS,
            Arc::new(move || clock.now_ms() as f64),
            Some(Arc::new(subagent_transcript_is_final)),
        )
    })
}

/// The helpers whose conversation is on screen: the selected detail in a presented Subagents tab
/// and the helper that fills the main chat pane.
fn shown_runs(s: &App) -> Vec<String> {
    let mut runs = Vec::new();
    let presented = s.environment_ui.tools_open && s.environment_ui.active_tab == EnvironmentTab::Subagents;
    if presented
        && let Some(id) = s
            .subagents_ui
            .selected_run_id
            .clone()
            .or_else(|| s.open_chat_subagent_views().first().map(|v| v.run_id.clone()))
    {
        runs.push(id);
    }
    if let Some(id) = s.subagents_ui.helper_store.expanded_run_id()
        && !runs.iter().any(|r| r == id)
    {
        runs.push(id.to_owned());
    }
    runs
}

/// `refetchSubagentTranscript(runId, reason)`.
pub fn refetch(s: &mut App, run_id: &str, reason: &str) {
    if !s.subagents_enabled() {
        return;
    }
    let Some(chat_id) = s.subagents_ui.owner.as_ref().map(|(c, _)| c.clone()) else { return };
    let request = SubagentTranscriptReadRequest {
        reason: reason.to_owned(),
        skip_if_loaded_at: subagent_helper_refetch_skip_revision(reason),
        final_copy: subagent_helper_refetch_awaits_final(reason),
    };
    reader(s).request(&chat_id, run_id, request);
}

/// `retrySubagentTranscript(runId)`: Try again on a failed read, past the de-duplication.
pub fn retry(s: &mut App, run_id: &str) {
    if !s.subagents_enabled() {
        return;
    }
    let Some(chat_id) = s.subagents_ui.owner.as_ref().map(|(c, _)| c.clone()) else { return };
    let reads = &s.subagents_ui.transcript_reads;
    if reads.failures.0.as_deref() != Some(chat_id.as_str()) {
        return;
    }
    let Some(reason) = reads.failures.1.get(run_id).cloned() else { return };
    let final_copy = subagent_helper_refetch_awaits_final(&reason);
    reader(s).retry(&chat_id, run_id, &reason, final_copy);
}

/// A read answered off the UI thread.
pub fn answer(s: &mut App, ticket: SubagentTranscriptReadTicket, result: Result<Option<SubagentTranscriptV1>, ()>) {
    reader(s).answer(ticket, result);
}

/// One pass: follow the owner chat, forget finished helpers, ask for what the shown helpers
/// miss, fire due timers, then start reads and land answers. Returns whether anything changed.
pub fn tick(s: &mut App) -> bool {
    if !s.subagents_enabled() {
        return false;
    }
    let chat_id = s.subagents_ui.owner.as_ref().map(|(c, _)| c.clone());
    let mut changed = false;
    // Reads and failures belong to one chat.
    if s.subagents_ui.transcript_reads.failures.0.is_some() && s.subagents_ui.transcript_reads.failures.0 != chat_id {
        s.subagents_ui.transcript_reads.failures = (None, BTreeMap::new());
        changed = true;
    }
    reader(s).switch_chat(chat_id.as_deref());
    let Some(chat_id) = chat_id else { return changed };

    // A failure clears once the helper's conversation arrives by another way.
    let state = s.subagents_ui.helper_store.state().clone();
    if let Some(previous) = s.subagents_ui.transcript_reads.last_state.replace(state.clone()) {
        let failed: Vec<String> = s.subagents_ui.transcript_reads.failures.1.keys().cloned().collect();
        if !failed.is_empty() {
            let ids: Vec<&str> = failed.iter().map(String::as_str).collect();
            for run_id in subagent_helper_transcripts_recovered(&previous, &state, &ids) {
                s.subagents_ui.transcript_reads.failures.1.remove(&run_id);
                changed = true;
            }
        }
    }

    let views = s.open_chat_subagent_views();
    for view in views.iter().filter(|v| v.terminal) {
        reader(s).finish(&view.run_id);
    }
    for run_id in shown_runs(s) {
        let Some(snapshot) = views.iter().find(|v| v.run_id == run_id).and_then(|v| v.snapshot.as_ref()) else {
            continue;
        };
        let f = snapshot_fields(snapshot);
        let merged = subagent_helper_chat_transcript(&state, &run_id);
        let streaming_here = state.live.contains_key(&run_id);
        if let Some(reason) = subagent_helper_transcript_refetch_reason(f.state, f.revision, &merged, streaming_here) {
            refetch(s, &run_id, &reason);
        }
    }
    reader(s).fire_due_timers();
    for event in reader(s).take_events() {
        changed = true;
        match event {
            SubagentTranscriptReaderEvent::Read(ticket) => start_read(s, ticket),
            SubagentTranscriptReaderEvent::Transcript { chat_id: from, transcript } => {
                if from == chat_id {
                    s.subagents_ui.helper_store.remember_saved(&from, transcript);
                }
            }
            SubagentTranscriptReaderEvent::Settled { chat_id: from, run_id, failed_reason } => {
                if from == chat_id {
                    s.subagents_ui.transcript_reads.settle(&from, &run_id, failed_reason);
                }
            }
        }
    }
    changed
}

/// `transcriptReader.noteLoaded(chatId, runId, revision)`: a saved-detail read brought the
/// helper's conversation at this revision.
pub fn note_loaded(s: &mut App, chat_id: &str, run_id: &str, revision: u64) {
    reader(s).note_loaded(chat_id, run_id, revision);
}

/// Whether a read is waiting on the clock (the poll loop keeps waking while one is).
pub fn has_timers(s: &App) -> bool {
    s.subagents_ui.transcript_reads.reader.as_ref().is_some_and(SubagentTranscriptReader::has_timers)
}

/// `read: subagentsApi.get(chatId, runId).transcript`: the private store, off the UI thread.
fn start_read(s: &App, ticket: SubagentTranscriptReadTicket) {
    let store = Arc::clone(&s.services.subagents_core.transcript_store);
    let ui = s.services.ui.clone();
    let read = async move {
        let result = match store.read(&ticket.chat_id, &ticket.run_id).await {
            Ok(Some(saved)) => crate::subagents_core::ui_transcript(&saved).map(Some).ok_or(()),
            Ok(None) => Ok(None),
            Err(_) => Err(()),
        };
        ui.send(UiEvent::App(AppEvent::Subagents(SubagentsEvent::TranscriptRead { ticket, result })));
    };
    if let Some(background) = s.services.background.as_ref() {
        background.runtime.spawn(read);
    } else {
        // No background runtime yet (startup): a short-lived one on its own thread.
        std::thread::spawn(move || {
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                rt.block_on(read);
            }
        });
    }
}
