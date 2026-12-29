//! Stop, and taking an unanswered prompt back.
//!
//! The composer's Stop may ask for its prompt back. It gets it only when the run it stopped
//! showed nothing: the terminal event then says so (`emptyOutput`), the window saves no empty
//! reply, and it takes the prompt out of the chat.

use std::sync::atomic::{AtomicBool, Ordering};

use aiden_generation_core::contracts::{CancelOrigin, GenerationOwner, GenerationOwnerKind};
use aiden_generation_core::settlement::{EmptyCancelledReply, VisibleAssistantOutput};
use aiden_json::Value;
use aiden_protocol::GenerationCancellationOrigin;

use super::starting::StartingStop;
use super::{GenerationService, Inner, Live, lock};

/// One run's take-back state (`takeBackOnEmpty`, `midFlightInputCommitted`).
#[derive(Default)]
pub(super) struct TakeBack {
    asked: AtomicBool,
    input_committed: AtomicBool,
}

impl TakeBack {
    /// Input sent during the run is in the chat, after the prompt: nothing can be taken back.
    pub(super) fn input_committed(&self) {
        self.input_committed.store(true, Ordering::SeqCst);
    }

    /// Whether the Stop that ended the run asked for its prompt back.
    pub(super) fn ask(&self, asked: bool) {
        self.asked.store(asked, Ordering::SeqCst);
    }
}

impl Inner {
    /// Input sent during `chat_id`'s run was saved to the chat.
    pub(super) fn input_committed(&self, chat_id: &str) {
        for entry in lock(&self.live).values().filter(|entry| entry.chat_id == chat_id) {
            entry.take_back.input_committed();
        }
    }
}

impl Live {
    /// Records why the run ends and stops what works ahead for it. The first Stop is the one that
    /// counts; returns whether this was it. The caller aborts the harness, without the live map.
    pub(super) fn stop(&self, origin: GenerationCancellationOrigin) -> bool {
        // `stopCacheWarming()` and `chatPromptGenerationStopped(chatId)`: nothing keeps the
        // stopped chat's cache warm or writes its next summary.
        self.cache.stop();
        aiden_compaction::precompute::chat_prompt_generation_stopped(&self.chat_id);
        let mut cancellation = lock(&self.cancellation);
        let first = cancellation.is_none();
        cancellation.get_or_insert(origin);
        drop(cancellation);
        // Hooks, screening and discovery the turn runs outside its harness end with it.
        self.signal.cancel();
        first
    }

    /// `canSuppressEmptyUserStop`: whether the settled run shows nothing and its Stop asked for
    /// the prompt back. Images, visuals and subagents each come from a tool call, which the
    /// timeline already shows, so the window need not be asked for them here.
    pub(super) fn gives_prompt_back(
        &self,
        content: &str,
        timeline: &Value,
        provider_failed: bool,
        (timeline_status, cancellation_origin): (&str, Option<GenerationCancellationOrigin>),
        (undelivered_guidance_count, owed_committed_count): (usize, usize),
    ) -> bool {
        let output = VisibleAssistantOutput {
            content,
            timeline_steps: timeline.get("steps").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default(),
            has_provider_failure: provider_failed,
            ..VisibleAssistantOutput::default()
        };
        EmptyCancelledReply {
            has_visible_output: output.is_visible(),
            timeline_status,
            cancellation_origin,
            take_back_on_empty: self.take_back.asked.load(Ordering::SeqCst),
            mid_flight_input_committed: self.take_back.input_committed.load(Ordering::SeqCst),
            undelivered_guidance_count,
            owed_committed_count,
            owner_kind: self.owner.kind,
            owner_gone: false,
        }
        .is_skipped()
    }
}

impl GenerationService {
    pub(super) fn cancel(&self, stream_id: &str, owner: &GenerationOwner, origin: CancelOrigin) {
        let resolved_origin = origin.recorded();
        let owner_filter = origin.is_user_stop().then_some(owner.id.as_str());
        match self.stop_starting(stream_id, owner, origin) {
            StartingStop::Unknown => {}
            StartingStop::NotOwner => return,
            StartingStop::Stopped(chat_id, first) => {
                if first && origin.is_user_stop() {
                    self.person_stopped(&chat_id);
                }
                return;
            }
        }
        let (harness, stopped_chat) = {
            let live = lock(&self.0.live);
            let Some(entry) = live.get(stream_id) else {
                drop(live);
                if let Some(owed) = lock(&self.0.owed_turns).clone() {
                    owed.stop(stream_id, resolved_origin, owner_filter);
                }
                return;
            };
            // A lifecycle Stop is owner-independent; a person's Stop must come from the owner.
            if origin.is_user_stop() && &entry.owner != owner {
                return;
            }
            // Only the Stop that ended the run may take its prompt back.
            let first = entry.stop(resolved_origin);
            if first {
                let asked =
                    origin == CancelOrigin::UserStopTakeBack && entry.owner.kind == GenerationOwnerKind::Renderer;
                entry.take_back.ask(asked);
            }
            (entry.harness.clone(), (first && origin.is_user_stop()).then(|| entry.chat_id.clone()))
        };
        // Before the run ends: what its helpers report on the way out must not wake the chat.
        if let Some(chat_id) = stopped_chat {
            self.person_stopped(&chat_id);
        }
        if let Some(owed) = lock(&self.0.owed_turns).clone() {
            owed.stop(stream_id, resolved_origin, owner_filter);
        }
        harness.abort();
    }
}
