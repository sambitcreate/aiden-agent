//! The last context reading and exactly what it was made from. One chat switch asks for the same
//! reading several times (each sync, and the inspector), and pricing a chat walks every message
//! and every declared tool.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use aiden_agent_core::AgentMessage;
use aiden_chat_orchestration::generation::{
    ChatContextPressure, GenerationContextOptions, project_chat_context_pressure, resolve_media_limits,
};
use aiden_generation_core::messages::{StandardGrabbedElements, attachments_for_pricing, draft_user_pi_message};
use aiden_json::{JsString, Object};
use aiden_kernel::Slot;
use aiden_protocol::Attachment;

use crate::app::App;

mod apart;

pub(super) use apart::NextRequest;
pub(crate) use apart::weight;

/// Bounded readings kept (A <-> B warm switch hits without re-pricing or allocating `AgentMessage`s).
const KEPT: usize = 4;

/// O(1) identity key for a priced reading built directly from an unchanged saved chat snapshot.
pub(super) struct FastPricedKey {
    pub(super) saved: Weak<Object>,
    pub(super) streaming: Option<String>,
    /// The draft's text and the ids of its files ([`draft_key`]).
    pub(super) draft: Option<String>,
    /// The journal it was priced from.
    pub(super) journal: Option<Weak<Vec<AgentMessage>>>,
}

/// What tells one draft from another: its text and its files.
pub(super) fn draft_key(text: &str, files: &[Attachment]) -> Option<String> {
    let mut key = text.to_owned();
    for file in files {
        key.push('\0');
        key.push_str(&file.id);
    }
    (!key.trim().is_empty()).then_some(key)
}

/// One message of the person at what a request with it costs (`draftUserPiMessage`).
pub(super) fn person_message(
    text: &JsString,
    files: &[Attachment],
    options: &GenerationContextOptions,
    at: f64,
) -> Option<AgentMessage> {
    let files = attachments_for_pricing(files, options.supports_pdf);
    let images = options.supports_images != Some(false);
    let message =
        draft_user_pi_message(text, Some(&files), images, options.supports_pdf, None, at, &StandardGrabbedElements);
    AgentMessage::from_json(&message)
}

struct Priced {
    fast_key: Option<FastPricedKey>,
    messages: Vec<AgentMessage>,
    options: GenerationContextOptions,
    pressure: ChatContextPressure,
}

/// Recent context readings, newest first, and those of long histories.
#[derive(Default)]
struct Readings {
    kept: VecDeque<Priced>,
    long: apart::LongHistories,
}

/// The readings kept. Pure function of inputs; lock is for `&App` readers.
static PRICED: Slot<Mutex<Readings>> = Slot::new_untracked_mut();

slot_feature!(
    /// The owner of the last context reading.
    PricedContext,
    "priced-context",
    [PRICED]
);

/// Whether two requests are priced alike. A message transform can't be compared, so options that
/// carry one never match.
fn same_options(a: &GenerationContextOptions, b: &GenerationContextOptions) -> bool {
    // Taken apart so a new option can't be left out of the comparison.
    let GenerationContextOptions {
        compaction_reserve_tokens,
        context_window,
        system_prompt,
        tools,
        provider_id,
        model_id,
        supports_images,
        supports_pdf,
        retains_system_updates,
        prompt_sections,
        deferred_tools,
        prepare_messages,
        media_limits,
    } = a;
    let limits = |options: &GenerationContextOptions| resolve_media_limits(options.media_limits.as_ref());
    prepare_messages.is_none()
        && b.prepare_messages.is_none()
        && (media_limits.is_none() && b.media_limits.is_none() || limits(a) == limits(b))
        && *compaction_reserve_tokens == b.compaction_reserve_tokens
        && *context_window == b.context_window
        && *provider_id == b.provider_id
        && *model_id == b.model_id
        && *supports_images == b.supports_images
        && *supports_pdf == b.supports_pdf
        && *retains_system_updates == b.retains_system_updates
        && *system_prompt == b.system_prompt
        && *prompt_sections == b.prompt_sections
        && *tools == b.tools
        && *deferred_tools == b.deferred_tools
}

fn weak_matches<T>(a: &Weak<T>, b: &Weak<T>) -> bool {
    match (a.upgrade(), b.upgrade()) {
        (Some(a), Some(b)) => Arc::ptr_eq(&a, &b),
        _ => false,
    }
}

impl App {
    /// O(1) cache lookup for an unchanged saved chat snapshot before building `Vec<AgentMessage>`.
    pub(super) fn priced_context_fast(
        &self,
        saved: &Weak<Object>,
        streaming: Option<&str>,
        draft: Option<&str>,
        journal: Option<&Weak<Vec<AgentMessage>>>,
        options: &GenerationContextOptions,
        computed_at: f64,
    ) -> Option<ChatContextPressure> {
        let slot = self.kernel.slots.peek(&PRICED)?;
        let kept = &mut slot.lock().unwrap_or_else(PoisonError::into_inner).kept;
        let pos = kept.iter().position(|entry| {
            entry.fast_key.as_ref().is_some_and(|key| {
                key.streaming.as_deref() == streaming
                    && key.draft.as_deref() == draft
                    && weak_matches(&key.saved, saved)
                    && match (&key.journal, journal) {
                        (Some(kept), Some(now)) => weak_matches(kept, now),
                        (kept, now) => kept.is_none() && now.is_none(),
                    }
            }) && same_options(&entry.options, options)
        })?;
        let entry = kept.remove(pos)?;
        let pressure = ChatContextPressure { computed_at, ..entry.pressure.clone() };
        kept.push_front(entry);
        Some(pressure)
    }

    /// [`project_chat_context_pressure`], or a kept answer when nothing it reads has changed.
    #[cfg_attr(not(test), allow(dead_code, reason = "public-within-module entry point covered by unit tests"))]
    pub(super) fn priced_context(
        &self,
        messages: Vec<AgentMessage>,
        options: GenerationContextOptions,
        computed_at: f64,
    ) -> ChatContextPressure {
        self.priced_context_with_key(messages, options, computed_at, None)
    }

    pub(super) fn priced_context_with_key(
        &self,
        messages: Vec<AgentMessage>,
        options: GenerationContextOptions,
        computed_at: f64,
        fast_key: Option<FastPricedKey>,
    ) -> ChatContextPressure {
        let Some(slot) = self.kernel.slots.peek(&PRICED) else {
            return project_chat_context_pressure(&messages, &options, computed_at);
        };
        let kept = &mut slot.lock().unwrap_or_else(PoisonError::into_inner).kept;
        if let Some(pos) =
            kept.iter().position(|last| same_options(&last.options, &options) && last.messages == messages)
            && let Some(mut hit) = kept.remove(pos)
        {
            // The same messages from a chat or journal that was read again: the next look finds them by it.
            if fast_key.is_some() {
                hit.fast_key = fast_key;
            }
            let pressure = ChatContextPressure { computed_at, ..hit.pressure.clone() };
            kept.push_front(hit);
            return pressure;
        }
        let pressure = project_chat_context_pressure(&messages, &options, computed_at);
        kept.push_front(Priced { fast_key, messages, options, pressure: pressure.clone() });
        kept.truncate(KEPT);
        pressure
    }

    /// A deleted chat's messages don't stay in memory.
    pub(super) fn forget_priced_context(&self) {
        if let Some(slot) = self.kernel.slots.peek(&PRICED) {
            *slot.lock().unwrap_or_else(PoisonError::into_inner) = Readings::default();
        }
    }

    /// Drops readings whose backing saved chat snapshot was removed or evicted.
    pub(super) fn prune_dead_priced_context(&self) {
        if let Some(slot) = self.kernel.slots.peek(&PRICED) {
            slot.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .kept
                .retain(|entry| entry.fast_key.as_ref().is_none_or(|key| key.saved.strong_count() > 0));
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests fail loudly")]
mod tests {
    use aiden_chat_orchestration::generation::ContextTool;
    use aiden_chat_orchestration::history::seed_message;
    use aiden_core::{EnvSnapshot, Platform};

    use super::*;
    use crate::launch::{bootstrap, launch_env, test_profile};

    #[test]
    fn a_kept_reading_is_what_pricing_again_would_answer() {
        let dir = tempfile::tempdir().unwrap();
        let paths = test_profile(dir.path());
        bootstrap(&paths).unwrap();
        let app = App::new(paths, launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0)));

        let said = |text: &str| vec![seed_message("user", text, 1.0).unwrap()];
        let base = GenerationContextOptions { context_window: 100_000.0, ..GenerationContextOptions::default() };
        let tool = ContextTool::builtin("read", "", "Reads a file. ".repeat(40), aiden_json::json!({}));
        let steps = [
            (said("hello"), base.clone()),
            (said("hello"), base.clone()),
            (said(&"hello ".repeat(200)), base.clone()),
            (said("hello"), GenerationContextOptions { system_prompt: "Be brief. ".repeat(50), ..base.clone() }),
            (said("hello"), GenerationContextOptions { tools: vec![tool], ..base.clone() }),
            (said("hello"), GenerationContextOptions { context_window: 50_000.0, ..base.clone() }),
            (said("hello"), GenerationContextOptions { compaction_reserve_tokens: Some(9_000.0), ..base }),
        ];
        for (at, (messages, options)) in steps.into_iter().enumerate() {
            let at = at as f64;
            let fresh = project_chat_context_pressure(&messages, &options, at);
            assert_eq!(app.priced_context(messages, options, at), fresh, "step {at}");
        }
    }

    #[test]
    fn fast_lru_serves_alternating_chats_and_prunes_deleted_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        let paths = test_profile(dir.path());
        bootstrap(&paths).unwrap();
        let app = App::new(paths, launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0)));

        let saved_a = Arc::new(Object::new());
        let saved_b = Arc::new(Object::new());
        let weak_a = Arc::downgrade(&saved_a);
        let weak_b = Arc::downgrade(&saved_b);
        let base = GenerationContextOptions { context_window: 100_000.0, ..GenerationContextOptions::default() };
        let msgs_a = vec![seed_message("user", "alpha ".repeat(100).as_str(), 1.0).unwrap()];
        let msgs_b = vec![seed_message("user", "beta ".repeat(250).as_str(), 1.0).unwrap()];

        let expected_a = app.priced_context_with_key(
            msgs_a,
            base.clone(),
            10.0,
            Some(FastPricedKey { saved: weak_a.clone(), streaming: None, draft: None, journal: None }),
        );
        let expected_b = app.priced_context_with_key(
            msgs_b,
            base.clone(),
            20.0,
            Some(FastPricedKey { saved: weak_b.clone(), streaming: None, draft: None, journal: None }),
        );

        // Alternating A <-> B hits O(1) fast path with updated timestamp.
        assert_eq!(
            app.priced_context_fast(&weak_a, None, None, None, &base, 30.0),
            Some(ChatContextPressure { computed_at: 30.0, ..expected_a })
        );
        assert_eq!(
            app.priced_context_fast(&weak_b, None, None, None, &base, 40.0),
            Some(ChatContextPressure { computed_at: 40.0, ..expected_b })
        );
        // Draft or option change misses cleanly.
        assert!(app.priced_context_fast(&weak_a, None, Some("draft"), None, &base, 50.0).is_none());
        let smaller = GenerationContextOptions { context_window: 50_000.0, ..base.clone() };
        assert!(app.priced_context_fast(&weak_a, None, None, None, &smaller, 60.0).is_none());

        // Dropping the store Arc invalidates and prunes the entry.
        drop(saved_a);
        assert!(app.priced_context_fast(&weak_a, None, None, None, &base, 70.0).is_none());
        app.prune_dead_priced_context();
        assert_eq!(app.kernel.slots.peek(&PRICED).unwrap().lock().unwrap().kept.len(), 1);
        assert!(app.priced_context_fast(&weak_b, None, None, None, &base, 80.0).is_some());
    }

    /// A chat that was left and opened again has the same journal in new memory: only the first look
    /// compares the messages.
    #[test]
    fn a_journal_that_was_read_again_is_found_by_its_new_key() {
        let dir = tempfile::tempdir().unwrap();
        let paths = test_profile(dir.path());
        bootstrap(&paths).unwrap();
        let app = App::new(paths, launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0)));
        let saved = Arc::new(Object::new());
        let options = GenerationContextOptions { context_window: 100_000.0, ..GenerationContextOptions::default() };
        let read = || Arc::new(vec![seed_message("user", "alpha ".repeat(100).as_str(), 1.0).unwrap()]);
        for journal in [read(), read()] {
            let weak = Arc::downgrade(&journal);
            let key = FastPricedKey {
                saved: Arc::downgrade(&saved),
                streaming: None,
                draft: None,
                journal: Some(weak.clone()),
            };
            app.priced_context_with_key(journal.as_ref().clone(), options.clone(), 1.0, Some(key));
            let next = app.priced_context_fast(&Arc::downgrade(&saved), None, None, Some(&weak), &options, 2.0);
            assert!(next.is_some());
        }
    }
}
