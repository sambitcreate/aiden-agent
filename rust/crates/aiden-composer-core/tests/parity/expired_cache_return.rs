//! port-of: renderer/lib/expired-cache-return.test.ts

use std::cell::RefCell;
use std::rc::Rc;

use aiden_composer_core::context_pressure::{ChatContextPressure, ContextPressureSource, PromptCacheWindow};
use aiden_composer_core::expired_cache_return::{
    EXPIRED_CACHE_RETURN_GRACE_MS, ExpiredCacheInput, ExpiredCacheReturns, HandledStore, ReturnEngine, format_handled,
    parse_handled, prompt_cache_expires_at,
};
use indexmap::IndexMap;

const MINUTE: f64 = 60_000.0;
const LAST_REQUEST: f64 = 1_000_000.0;
const AFTER_EXPIRY: f64 = LAST_REQUEST + 6.0 * MINUTE;

fn cache(last_request_at: f64) -> Option<PromptCacheWindow> {
    Some(PromptCacheWindow { ttl_ms: 5.0 * MINUTE, last_request_at })
}

fn pressure() -> ChatContextPressure {
    ChatContextPressure {
        context_tokens: 140_000.0,
        context_window: 1_000_000.0,
        input_budget_tokens: 900_000.0,
        reserved_tokens: 100_000.0,
        percent_of_window: 14.0,
        percent_of_usable_input: 15.0,
        should_compact: false,
        compacted: None,
        message_tokens: 120_000.0,
        static_tokens: 20_000.0,
        provider_usage_tokens: None,
        added_after_usage_anchor_tokens: None,
        compressible_history_messages: 40.0,
        source: ContextPressureSource::ProviderAnchored,
        computed_at: AFTER_EXPIRY,
        breakdown: None,
        prompt_cache: cache(LAST_REQUEST),
        last_cache_miss: None,
    }
}

fn vcc(reading: &ChatContextPressure) -> ExpiredCacheInput<'_> {
    ExpiredCacheInput { pressure: Some(reading), engine: ReturnEngine::Vcc, idle: true, now: AFTER_EXPIRY }
}

fn llm(reading: &ChatContextPressure) -> ExpiredCacheInput<'_> {
    ExpiredCacheInput { engine: ReturnEngine::Llm, ..vcc(reading) }
}

/// The storage value a restart reads back.
#[derive(Clone, Default)]
struct Saved(Rc<RefCell<Option<String>>>);

impl HandledStore for Saved {
    fn load(&self) -> IndexMap<String, f64> {
        parse_handled(self.0.borrow().as_deref())
    }
    fn save(&mut self, handled: &IndexMap<String, f64>) {
        *self.0.borrow_mut() = Some(format_handled(handled));
    }
}

fn tracker() -> ExpiredCacheReturns<Saved> {
    ExpiredCacheReturns::new(Saved::default())
}

/// ts: returning to a large chat after its cache expired compacts with pi-vcc exactly once
#[test]
fn returning_to_a_large_chat_after_its_cache_expired_compacts_with_pi_vcc_exactly_once() {
    let mut returns = tracker();
    let reading = pressure();
    returns.returned("chat", AFTER_EXPIRY);
    assert!(returns.take_automatic("chat", vcc(&reading)));
    // Later renders in the same return do nothing while the compaction runs.
    assert!(!returns.take_automatic("chat", vcc(&reading)));
    returns.settle("chat", Some(&reading), AFTER_EXPIRY + 2_000.0);
    // Later focus changes and keystrokes in the same window do nothing either.
    returns.returned("chat", AFTER_EXPIRY + 1.0);
    let smaller = ChatContextPressure { context_tokens: 120_000.0, ..pressure() };
    assert!(!returns.take_automatic("chat", ExpiredCacheInput { now: AFTER_EXPIRY + 1.0, ..vcc(&smaller) }));
    // A new request opens a new window, which expires and compacts again on return.
    let later = ChatContextPressure { prompt_cache: cache(LAST_REQUEST + 20.0 * MINUTE), ..pressure() };
    returns.returned("chat", LAST_REQUEST + 30.0 * MINUTE);
    assert!(returns.take_automatic("chat", ExpiredCacheInput { now: LAST_REQUEST + 30.0 * MINUTE, ..vcc(&later) }));
}

/// ts: a compaction that never ran is retried on the next return, and one while warm settles nothing
#[test]
fn a_compaction_that_never_ran_is_retried_on_the_next_return_and_one_while_warm_settles_nothing() {
    let reading = pressure();
    let mut returns = tracker();
    returns.returned("chat", AFTER_EXPIRY);
    assert!(returns.take_automatic("chat", vcc(&reading)));
    // The compaction could not start (another session command held it): no settle.
    returns.returned("chat", AFTER_EXPIRY + MINUTE);
    assert!(returns.take_automatic("chat", ExpiredCacheInput { now: AFTER_EXPIRY + MINUTE, ..vcc(&reading) }));

    // A manual /compact before expiry leaves the coming expiry to its own return.
    let mut warm = tracker();
    warm.settle("chat", Some(&reading), LAST_REQUEST + MINUTE);
    warm.returned("chat", AFTER_EXPIRY);
    assert_eq!(warm.offer("chat", llm(&reading)), Some(140_000.0));
}

/// ts: expiry while the user stays never compacts or offers; only a later return does
#[test]
fn expiry_while_the_user_stays_never_compacts_or_offers_only_a_later_return_does() {
    let reading = pressure();
    let mut returns = tracker();
    // Opened while the cache was still warm, then sat idle past expiry.
    returns.returned("chat", LAST_REQUEST + MINUTE);
    assert!(!returns.take_automatic("chat", ExpiredCacheInput { now: LAST_REQUEST + 2.0 * MINUTE, ..vcc(&reading) }));
    assert!(!returns.take_automatic("chat", vcc(&reading)));
    assert_eq!(returns.offer("chat", llm(&reading)), None);
    assert!(!tracker().take_automatic("chat", vcc(&reading)));
    returns.returned("chat", AFTER_EXPIRY);
    assert_eq!(returns.offer("chat", llm(&reading)), Some(140_000.0));
    assert!(returns.take_automatic("chat", vcc(&reading)));
}

/// ts: a return waits briefly for the reading to load and the chat to settle
#[test]
fn a_return_waits_briefly_for_the_reading_to_load_and_the_chat_to_settle() {
    let reading = pressure();
    let mut returns = tracker();
    returns.returned("chat", AFTER_EXPIRY);
    assert!(!returns.take_automatic("chat", ExpiredCacheInput { pressure: None, ..vcc(&reading) }));
    assert!(!returns.take_automatic("chat", ExpiredCacheInput { idle: false, ..vcc(&reading) }));
    assert!(returns.take_automatic("chat", ExpiredCacheInput { now: AFTER_EXPIRY + 1_000.0, ..vcc(&reading) }));

    // A chat that only becomes ready long after the return waits for the next one.
    let mut late = tracker();
    late.returned("chat", AFTER_EXPIRY);
    let now = AFTER_EXPIRY + EXPIRED_CACHE_RETURN_GRACE_MS + 1.0;
    assert!(!late.take_automatic("chat", ExpiredCacheInput { now, ..vcc(&reading) }));
}

/// ts: small, already-compacting, uncompressible or untimed chats are left alone
#[test]
fn small_already_compacting_uncompressible_or_untimed_chats_are_left_alone() {
    for reading in [
        ChatContextPressure { context_tokens: 99_999.0, ..pressure() },
        ChatContextPressure { should_compact: true, ..pressure() },
        ChatContextPressure { compressible_history_messages: 0.0, ..pressure() },
        ChatContextPressure { prompt_cache: None, ..pressure() },
    ] {
        let mut returns = tracker();
        returns.returned("chat", AFTER_EXPIRY);
        assert_eq!(returns.offer("chat", llm(&reading)), None);
        assert!(!returns.take_automatic("chat", vcc(&reading)));
    }
}

/// ts: LLM compaction is only offered, and the offer ends when the user answers it
#[test]
fn llm_compaction_is_only_offered_and_the_offer_ends_when_the_user_answers_it() {
    let reading = pressure();
    let mut returns = tracker();
    returns.returned("chat", AFTER_EXPIRY);
    assert!(!returns.take_automatic("chat", llm(&reading)));
    assert_eq!(returns.offer("chat", llm(&reading)), Some(140_000.0));
    assert_eq!(returns.offer("chat", ExpiredCacheInput { idle: false, ..llm(&reading) }), None);
    returns.settle("chat", Some(&reading), AFTER_EXPIRY);
    assert_eq!(returns.offer("chat", llm(&reading)), None);
    // Switching to pi-vcc afterwards does not compact the window the user answered.
    returns.returned("chat", AFTER_EXPIRY + 1.0);
    assert!(!returns.take_automatic("chat", ExpiredCacheInput { now: AFTER_EXPIRY + 1.0, ..vcc(&reading) }));
}

/// ts: an answered window stays answered across a restart
#[test]
fn an_answered_window_stays_answered_across_a_restart() {
    let reading = pressure();
    let saved = Saved::default();
    let mut before = ExpiredCacheReturns::new(saved.clone());
    before.returned("dismissed", AFTER_EXPIRY);
    before.settle("dismissed", Some(&reading), AFTER_EXPIRY);
    before.returned("compacted", AFTER_EXPIRY);
    assert!(before.take_automatic("compacted", vcc(&reading)));
    before.settle("compacted", Some(&reading), AFTER_EXPIRY + 2_000.0);

    let mut after = ExpiredCacheReturns::new(saved);
    after.returned("dismissed", AFTER_EXPIRY + MINUTE);
    after.returned("compacted", AFTER_EXPIRY + MINUTE);
    let now = AFTER_EXPIRY + MINUTE;
    assert_eq!(after.offer("dismissed", ExpiredCacheInput { now, ..llm(&reading) }), None);
    assert!(!after.take_automatic("compacted", ExpiredCacheInput { now, ..vcc(&reading) }));
}

/// ts: chats are tracked separately
#[test]
fn chats_are_tracked_separately() {
    let reading = pressure();
    let mut returns = tracker();
    returns.returned("a", AFTER_EXPIRY);
    assert!(!returns.take_automatic("b", vcc(&reading)));
    assert_eq!(returns.offer("b", llm(&reading)), None);
    assert!(returns.take_automatic("a", vcc(&reading)));
    returns.returned("b", AFTER_EXPIRY);
    assert_eq!(returns.offer("b", llm(&reading)), Some(140_000.0));
}

/// ts: the expiry is the last cache request plus its lifetime
#[test]
fn the_expiry_is_the_last_cache_request_plus_its_lifetime() {
    assert_eq!(prompt_cache_expires_at(Some(&pressure())), Some(LAST_REQUEST + 5.0 * MINUTE));
    assert_eq!(prompt_cache_expires_at(Some(&ChatContextPressure { prompt_cache: None, ..pressure() })), None);
    assert_eq!(prompt_cache_expires_at(None), None);
}
