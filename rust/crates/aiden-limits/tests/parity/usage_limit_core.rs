//! port-of: main/services/usage-limit-core.test.ts

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use aiden_generation_core::contracts::UsageOwner;
use aiden_limits::usage_limit_core::*;
use aiden_limits::usage_limits::format_usage_limit_time;
use aiden_limits::zone::UTC;

use crate::support::{json, utc};

fn now() -> f64 {
    utc(2026, 9, 26, 15, 0)
}

fn obs(status: u16, headers: &[(&str, &str)]) -> ProviderResponseObservation {
    ProviderResponseObservation {
        status: Some(status),
        headers: headers.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(),
    }
}

fn classify(text: &str) -> UsageLimitVerdict {
    classify_usage_limit(Some(text), None, now())
}

fn wait(scope: UsageLimitScope, reset_at: Option<f64>) -> UsageLimitVerdict {
    UsageLimitVerdict::Wait { scope, reset_at, plan: false }
}

use UsageLimitScope::{Account, Model};

/// ts: rejections that wait read their reset time from headers before text
#[test]
fn rejections_that_wait_read_their_reset_time_from_headers_before_text() {
    let anthropic429 = classify_usage_limit(
        Some(
            r#"429 {"type":"error","error":{"type":"rate_limit_error","message":"This request would exceed your account's rate limit. Please try again later."}}"#,
        ),
        Some(&obs(429, &[("retry-after", "20")])),
        now(),
    );
    assert_eq!(anthropic429, wait(Model, Some(now() + 20_000.0)));

    let open_ai_tokens = classify(
        "429 Rate limit reached for gpt-4.1 in organization org-x on tokens per min (TPM): Limit 30000, Used 29500, Requested 1200. Please try again in 2.5s.",
    );
    assert_eq!(open_ai_tokens, wait(Model, Some(now() + 2_500.0)));

    // OpenAI writes its reset headers as compact durations such as `6m0s`.
    for (value, ms) in [("6m0s", 360_000.0), ("1h2m3.5s", 3_723_500.0)] {
        let header = classify_usage_limit(
            Some("429 Rate limit reached for requests"),
            Some(&obs(429, &[("x-ratelimit-reset-tokens", value)])),
            now(),
        );
        assert_eq!(header, wait(Model, Some(now() + ms)), "{value}");
    }

    let overloaded = classify(r#"529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#);
    assert_eq!(overloaded, wait(Model, None));

    // pi-ai's message when a provider asks for a longer delay than it retries itself.
    assert_eq!(classify("Server requested 140s retry delay (max: 60s)"), wait(Model, Some(now() + 140_000.0)));

    let google = classify(
        r#"{"error":{"code":429,"message":"You exceeded your current quota, please check your plan and billing details.","status":"RESOURCE_EXHAUSTED","details":[{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"37s"}]}}"#,
    );
    assert_eq!(google, wait(Model, Some(now() + 37_000.0)));
}

/// ts: subscription windows wait for the whole account, and windows of days do not wait
#[test]
fn subscription_windows_wait_for_the_whole_account_and_windows_of_days_do_not_wait() {
    let codex_text = classify("You have hit your ChatGPT usage limit (plus plan). Try again in ~42 min.");
    assert_eq!(codex_text, wait(Account, Some(now() + 42.0 * 60_000.0)));

    let session_reset = ((now() + 3.0 * 3_600_000.0) / 1_000.0).to_string();
    let claude_session = classify_usage_limit(
        Some("429 rate_limit_error"),
        Some(&obs(
            429,
            &[
                ("anthropic-ratelimit-unified-status", "rejected"),
                ("anthropic-ratelimit-unified-5h-status", "rejected"),
                ("anthropic-ratelimit-unified-5h-reset", &session_reset),
            ],
        )),
        now(),
    );
    assert_eq!(claude_session, wait(Account, Some(now() + 3.0 * 3_600_000.0)));

    let week_reset = ((now() + 4.0 * 86_400_000.0) / 1_000.0).to_string();
    let claude_week = classify_usage_limit(
        Some("429 rate_limit_error"),
        Some(&obs(
            429,
            &[
                ("anthropic-ratelimit-unified-status", "rejected"),
                ("anthropic-ratelimit-unified-7d-status", "rejected"),
                ("anthropic-ratelimit-unified-7d-reset", &week_reset),
            ],
        )),
        now(),
    );
    assert_eq!(
        claude_week,
        UsageLimitVerdict::Stop { reason: StopReason::LongWindow, reset_at: Some(now() + 4.0 * 86_400_000.0) }
    );

    let codex_weekly = classify_usage_limit(
        Some("429 usage_limit_reached"),
        Some(&obs(
            429,
            &[
                ("x-codex-secondary-used-percent", "100"),
                ("x-codex-secondary-window-minutes", "10080"),
                ("x-codex-secondary-reset-after-seconds", "86400"),
            ],
        )),
        now(),
    );
    assert_eq!(
        codex_weekly,
        UsageLimitVerdict::Stop { reason: StopReason::LongWindow, reset_at: Some(now() + 86_400_000.0) }
    );

    let plan = classify("usage_limit_reached: The usage limit has been reached");
    assert_eq!(plan, UsageLimitVerdict::Wait { scope: Account, reset_at: None, plan: true });

    let daily = classify("429 Quota exceeded for quota metric GenerateRequestsPerDayPerProjectPerModel-FreeTier");
    assert!(matches!(daily, UsageLimitVerdict::Stop { .. }));
}

/// ts: billing, bad requests and other failures never wait
#[test]
fn billing_bad_requests_and_other_failures_never_wait() {
    let billing = UsageLimitVerdict::Stop { reason: StopReason::Billing, reset_at: None };
    assert_eq!(
        classify_usage_limit(
            Some("429 You exceeded your current quota, please check your plan and billing details."),
            Some(&obs(429, &[("x-ratelimit-reset-requests", "120ms")])),
            now(),
        ),
        billing
    );
    assert_eq!(classify("402 Payment Required"), billing);
    assert_eq!(
        classify(r#"400 {"error":{"message":"prompt is too long: 210000 tokens > 200000 maximum"}}"#),
        UsageLimitVerdict::None
    );
    assert_eq!(classify("401 invalid x-api-key"), UsageLimitVerdict::None);
    assert_eq!(classify("500 Internal server error"), UsageLimitVerdict::None);
    // A bare 503 or 408 is a passing server failure, retried as one; an overloaded 503 waits.
    assert_eq!(
        classify_usage_limit(Some("503 Service Unavailable"), Some(&obs(503, &[])), now()),
        UsageLimitVerdict::None
    );
    assert_eq!(classify("408 Request Timeout"), UsageLimitVerdict::None);
    assert_eq!(classify("503 The model is overloaded. Please try again later."), wait(Model, None));
    assert_eq!(
        classify_usage_limit(Some("503 Service Unavailable"), Some(&obs(503, &[("retry-after", "30")])), now()),
        wait(Model, Some(now() + 30_000.0))
    );
    assert_eq!(classify("fetch failed"), UsageLimitVerdict::None);
    // A reset time with nothing that reads as a limit is not a limit.
    assert_eq!(classify("Please try again in 5s"), UsageLimitVerdict::None);
}

/// ts: the provider-free text an isolated helper sends reads back as the same verdict
#[test]
fn the_provider_free_text_an_isolated_helper_sends_reads_back_as_the_same_verdict() {
    let verdicts = [
        wait(Model, Some(now() + 42_000.0)),
        wait(Model, None),
        wait(Account, Some(now() + 3.0 * 3_600_000.0)),
        UsageLimitVerdict::Wait { scope: Account, reset_at: None, plan: true },
        UsageLimitVerdict::Stop { reason: StopReason::LongWindow, reset_at: Some(now() + 2.0 * 86_400_000.0) },
        UsageLimitVerdict::Stop { reason: StopReason::Billing, reset_at: None },
    ];
    for verdict in verdicts {
        let text = usage_limit_safe_error_text(&verdict, now()).unwrap();
        assert_eq!(classify(&text), verdict, "{text}");
    }
    assert_eq!(usage_limit_safe_error_text(&UsageLimitVerdict::None, now()), None);
}

fn decide(
    verdict: UsageLimitVerdict,
    existing: Option<&UsageLimitEntry>,
    provider: &str,
    model: Option<&str>,
    max: f64,
    at: f64,
) -> UsageLimitDecision {
    decide_usage_limit_wait(&DecideInput {
        verdict,
        existing,
        key: "anthropic",
        provider_id: provider,
        model_id: model,
        max_wait_ms: max,
        now: at,
        random: 0.0,
    })
}

/// ts: waits follow the reset, back off without one, and give up past the longest wait
#[test]
fn waits_follow_the_reset_back_off_without_one_and_give_up_past_the_longest_wait() {
    let max = usage_limit_max_wait_ms(Some(6.0));
    let UsageLimitDecision::Wait(reset) =
        decide(wait(Account, Some(now() + 30.0 * 60_000.0)), None, "anthropic", None, max, now())
    else {
        panic!("expected a wait")
    };
    assert_eq!(reset.next_try_at, now() + 30.0 * 60_000.0 + 5_000.0);

    let beyond = decide(wait(Account, Some(now() + 7.0 * 3_600_000.0)), None, "anthropic", None, max, now());
    assert_eq!(
        beyond,
        UsageLimitDecision::GiveUp { reason: GiveUpReason::BeyondMaxWait, reset_at: Some(now() + 7.0 * 3_600_000.0) }
    );

    // Without a time: 15 s, 30 s, 1 min, 2 min, 5 min, then 10 min, for at most 30 minutes.
    let mut existing: Option<UsageLimitEntry> = None;
    let mut at = now();
    let mut delays = Vec::new();
    loop {
        match decide(wait(Model, None), existing.as_ref(), "openai", Some("gpt"), max, at) {
            UsageLimitDecision::GiveUp { reason, .. } => {
                assert_eq!(reason, GiveUpReason::BackoffExhausted);
                break;
            }
            UsageLimitDecision::Wait(entry) => {
                delays.push(entry.next_try_at - at);
                at = entry.next_try_at;
                existing = Some(entry);
            }
        }
    }
    assert_eq!(delays, [15_000.0, 30_000.0, 60_000.0, 120_000.0, 300_000.0, 600_000.0, 600_000.0]);
    assert!(at - now() <= 30.0 * 60_000.0);

    assert_eq!(
        decide(wait(Model, None), None, "x", None, usage_limit_max_wait_ms(Some(0.0)), now()),
        UsageLimitDecision::GiveUp { reason: GiveUpReason::Off, reset_at: None }
    );

    // A limit nobody tried for a while starts over instead of counting the old wait.
    let old = UsageLimitEntry {
        key: "anthropic".into(),
        provider_id: "openai".into(),
        model_id: None,
        since: now() - 5.0 * 3_600_000.0,
        next_try_at: now() - 3_600_000.0,
        reset_at: None,
        attempts: 6.0,
        plan: false,
        refuse_until: None,
    };
    let UsageLimitDecision::Wait(stale) = decide(wait(Model, None), Some(&old), "openai", None, max, now()) else {
        panic!("expected a wait")
    };
    assert_eq!(stale.since, now());
}

/// ts: give-up notes say when the limit resets
#[test]
fn give_up_notes_say_when_the_limit_resets() {
    let note = usage_limit_give_up_note(
        GiveUpReason::BeyondMaxWait,
        Some(now() + 7.0 * 3_600_000.0),
        usage_limit_max_wait_ms(Some(6.0)),
        now(),
        &UTC,
    );
    assert_eq!(note, "Aiden stopped waiting: the limit resets at 10:00 PM, after the longest wait you set (6 hours).");
    let n = now() as i64;
    assert_eq!(format_usage_limit_time(n + 2 * 86_400_000, n, &UTC), "Wednesday at 3:00 PM");
    assert_eq!(format_usage_limit_time(n + 9 * 86_400_000, n, &UTC), "Nov 4 at 3:00 PM");
    assert_eq!(usage_limit_give_up_note(GiveUpReason::Billing, None, 1.0, now(), &UTC), "");
}

/// ts: only a reply that waited and ran out of time notifies
#[test]
fn only_a_reply_that_waited_and_ran_out_of_time_notifies() {
    let max = usage_limit_max_wait_ms(Some(6.0));
    let reset = Some(now() + 7.0 * 3_600_000.0);
    let notify = |reason, reset_at, waited| {
        usage_limit_give_up_notification("Claude", reason, reset_at, waited, max, now(), &UTC)
    };
    assert_eq!(
        notify(GiveUpReason::BeyondMaxWait, reset, true),
        Some((
            "Stopped waiting for Claude".to_owned(),
            "Aiden stopped waiting: the limit resets at 10:00 PM, after the longest wait you set (6 hours).".to_owned()
        ))
    );
    assert!(notify(GiveUpReason::BackoffExhausted, None, true).unwrap().1.contains("tried again for 30 minutes"));
    // A limit that was never waited for already fails in the chat.
    assert_eq!(notify(GiveUpReason::BeyondMaxWait, reset, false), None);
    assert_eq!(notify(GiveUpReason::LongWindow, Some(now() + 3.0 * 86_400_000.0), true), None);
    // Turning waiting off is the owner's own choice.
    assert_eq!(notify(GiveUpReason::Off, None, true), None);
}

/// ts: the saved limits keep only well-formed, recent entries
#[test]
fn the_saved_limits_keep_only_well_formed_recent_entries() {
    let n = now();
    let good = format!(
        r#"{{"key":"anthropic","providerId":"anthropic","since":{},"nextTryAt":{},"attempts":1,"resetAt":{}}}"#,
        n - 60_000.0,
        n + 60_000.0,
        n + 50_000.0
    );
    let with = |patch: &str| good.replacen('{', &format!("{{{patch},"), 1).replacen(r#""key":"anthropic","#, "", 1);
    let document = format!(
        r#"{{"version":1,"entries":[{good},{},{},{},"nonsense"]}}"#,
        with(&format!(r#""key":"old","since":{}"#, n - 26.0 * 3_600_000.0))
            .replace(&format!(r#","since":{}"#, n - 60_000.0), ""),
        with(r#""key":"bad","attempts":-1"#).replace(r#","attempts":1"#, ""),
        with(r#""key":7"#),
    );
    let parsed = parse_usage_limit_entries(&json(&document), n);
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].to_value(), json(&good));
    assert_eq!(parse_usage_limit_entries(&json(&format!(r#"{{"version":2,"entries":[{good}]}}"#)), n), []);
    assert_eq!(parse_usage_limit_entries(&json("null"), n), []);
}

type Timer = (f64, Box<dyn FnOnce() + Send>);

#[derive(Default)]
struct FakeClockState {
    time: f64,
    timers: BTreeMap<u64, Timer>,
    next_timer: u64,
}

#[derive(Clone)]
struct FakeClock(Arc<Mutex<FakeClockState>>);

impl FakeClock {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(FakeClockState { time: now(), timers: BTreeMap::new(), next_timer: 1 })))
    }
    fn set_time(&self, time: f64) {
        self.0.lock().unwrap().time = time;
    }
    fn advance(&self, ms: f64) {
        let end = self.0.lock().unwrap().time + ms;
        loop {
            let due = {
                let mut state = self.0.lock().unwrap();
                let next = state
                    .timers
                    .iter()
                    .filter(|(_, (at, _))| *at <= end)
                    .min_by(|a, b| a.1.0.total_cmp(&b.1.0))
                    .map(|(id, _)| *id);
                next.and_then(|id| state.timers.remove(&id)).inspect(|(at, _)| state.time = state.time.max(*at))
            };
            let Some((_, callback)) = due else { break };
            callback();
        }
        self.0.lock().unwrap().time = end;
    }
}

impl GateClock for FakeClock {
    fn now(&self) -> f64 {
        self.0.lock().unwrap().time
    }
    fn set_timer(&self, ms: f64, callback: Box<dyn FnOnce() + Send>) -> u64 {
        let mut state = self.0.lock().unwrap();
        let id = state.next_timer;
        state.next_timer += 1;
        let at = state.time + ms.max(0.0);
        state.timers.insert(id, (at, callback));
        id
    }
    fn clear_timer(&self, handle: u64) {
        self.0.lock().unwrap().timers.remove(&handle);
    }
    fn random(&self) -> f64 {
        0.0
    }
}

fn gate() -> (FakeClock, UsageLimitGate) {
    let clock = FakeClock::new();
    let gate = UsageLimitGate::new(Arc::new(clock.clone()));
    (clock, gate)
}

fn entry(key: &str, next_try_at: f64) -> UsageLimitEntry {
    UsageLimitEntry {
        key: key.into(),
        provider_id: "anthropic".into(),
        model_id: None,
        since: now(),
        next_try_at,
        reset_at: None,
        attempts: 1.0,
        plan: false,
        refuse_until: None,
    }
}

fn chat(id: &str, label: &str, model: &str) -> UsageLimitAcquireOptions {
    UsageLimitAcquireOptions::new(UsageOwner::Chat(id.into()), label, model)
}

fn bot(id: &str) -> UsageLimitAcquireOptions {
    UsageLimitAcquireOptions::new(UsageOwner::Bot(id.into()), "Claude", "opus")
}

fn owner_id(owner: &UsageOwner) -> &str {
    match owner {
        UsageOwner::Chat(id) | UsageOwner::Bot(id) => id,
    }
}

fn is_test(handle: &AcquireHandle) -> bool {
    handle.ticket().is_some_and(|t| t.is_test())
}

/// ts: one waiting request tests the limit; the rest leave one at a time after it clears
#[test]
fn one_waiting_request_tests_the_limit_the_rest_leave_one_at_a_time_after_it_clears() {
    let (clock, gate) = gate();
    let (account, model) = usage_limit_keys("anthropic", "opus");
    let keys = [account.clone(), model];
    gate.hold(entry(&account, now() + 60_000.0));

    let handles: Vec<(&str, AcquireHandle)> =
        ["a", "b", "c"].into_iter().map(|id| (id, gate.acquire(&keys, chat(id, "Claude", "opus")))).collect();
    let order = || handles.iter().filter(|(_, h)| h.ticket().is_some()).map(|(id, _)| *id).collect::<Vec<_>>();
    let waits: Vec<_> =
        gate.waits().iter().map(|w| (owner_id(&w.owner).to_owned(), w.testing, w.next_try_at)).collect();
    assert_eq!(
        waits,
        [
            ("a".to_owned(), true, now() + 60_000.0),
            ("b".to_owned(), false, now() + 60_000.0),
            ("c".to_owned(), false, now() + 60_000.0)
        ]
    );

    clock.advance(60_000.0);
    assert_eq!(order(), ["a"]);
    let a = handles[0].1.ticket().unwrap();
    let UsageLimitTicket::Send { id, .. } = a else { panic!("send") };
    assert_eq!(a, UsageLimitTicket::Send { id, key: Some(account.clone()), testing: true, off: false });
    assert!(gate.waits().iter().find(|w| owner_id(&w.owner) == "a").unwrap().trying);

    // Nobody else sends while the test is out.
    clock.advance(10.0 * 60_000.0);
    assert_eq!(order(), ["a"]);

    gate.answered(&a);
    assert_eq!(gate.entry(&account), None);
    clock.advance(999.0);
    assert_eq!(order(), ["a"]);
    clock.advance(1.0);
    assert_eq!(order(), ["a", "b"]);
    clock.advance(1_000.0);
    assert_eq!(order(), ["a", "b", "c"]);
    assert_eq!(gate.waits(), []);
}

/// ts: a test that meets the limit again keeps its place, and a stopped test hands over
#[test]
fn a_test_that_meets_the_limit_again_keeps_its_place_and_a_stopped_test_hands_over() {
    let (clock, gate) = gate();
    let (account, model) = usage_limit_keys("openai", "gpt");
    let keys = [account, model.clone()];
    gate.hold(entry(&model, now() + 15_000.0));
    let options = |id: &str, signal: &AbortSignal| UsageLimitAcquireOptions {
        signal: Some(signal.clone()),
        ..chat(id, "OpenAI", "gpt")
    };
    let stop_a = AbortSignal::new();
    let first = gate.acquire(&keys, options("a", &stop_a));
    let second = gate.acquire(&keys, options("b", &AbortSignal::new()));
    clock.advance(15_000.0);
    assert!(is_test(&first));
    assert_eq!(second.ticket(), None);

    // The test met the limit again: it waits as the test once more, b stays in line.
    gate.hold(UsageLimitEntry { attempts: 2.0, ..entry(&model, clock.now() + 30_000.0) });
    let again = gate.acquire(&keys, UsageLimitAcquireOptions { previous: first.ticket(), ..options("a", &stop_a) });
    let mut waits: Vec<_> = gate.waits().iter().map(|w| (owner_id(&w.owner).to_owned(), w.testing)).collect();
    waits.sort();
    assert_eq!(waits, [("a".to_owned(), true), ("b".to_owned(), false)]);

    // The person stops chat a: b becomes the test and sends at the same try time.
    stop_a.abort();
    assert_eq!(again.ticket(), Some(UsageLimitTicket::Aborted));
    assert!(gate.waits().iter().find(|w| owner_id(&w.owner) == "b").unwrap().testing);
    clock.advance(29_999.0);
    assert_eq!(second.ticket(), None);
    clock.advance(1.0);
    assert!(is_test(&second));
}

/// ts: Retry now tests at once, at most every 30 seconds
#[test]
fn retry_now_tests_at_once_at_most_every_30_seconds() {
    let (clock, gate) = gate();
    gate.hold(entry("anthropic", now() + 3_600_000.0));
    let keys = ["anthropic".to_owned()];
    let ticket = gate.acquire(&keys, bot("bot-1"));
    assert!(!gate.retry_now(&UsageOwner::Chat("bot-1".into())));
    assert!(gate.retry_now(&UsageOwner::Bot("bot-1".into())));
    assert!(is_test(&ticket));

    gate.hold(UsageLimitEntry { attempts: 2.0, ..entry("anthropic", clock.now() + 3_600_000.0) });
    let next = gate.acquire(&keys, UsageLimitAcquireOptions { previous: ticket.ticket(), ..bot("bot-1") });
    assert!(!gate.retry_now(&UsageOwner::Bot("bot-1".into())));
    clock.advance(30_000.0);
    assert!(gate.retry_now(&UsageOwner::Bot("bot-1".into())));
    assert!(is_test(&next));
}

/// ts: a given-up limit turns its line and new requests away for a while
#[test]
fn a_given_up_limit_turns_its_line_and_new_requests_away_for_a_while() {
    let (clock, gate) = gate();
    gate.hold(entry("anthropic", now() + 60_000.0));
    let keys = ["anthropic".to_owned()];
    let tester = gate.acquire(&keys, chat("a", "Claude", "opus"));
    let waiting = gate.acquire(&keys, chat("b", "Claude", "opus"));
    clock.advance(60_000.0);
    let reset = Some(now() + 9.0 * 3_600_000.0);
    gate.refuse("anthropic", "anthropic", None, reset, tester.ticket().as_ref());
    assert_eq!(waiting.ticket(), Some(UsageLimitTicket::Refused { reset_at: reset }));
    assert_eq!(
        gate.acquire(&keys, chat("c", "Claude", "opus")).ticket(),
        Some(UsageLimitTicket::Refused { reset_at: reset })
    );

    // After the refusal runs out, the next request tests the limit again.
    clock.advance(USAGE_LIMIT_REFUSE_MS);
    let later = gate.acquire(&keys, chat("d", "Claude", "opus"));
    assert!(is_test(&later));
}

/// ts: held limits survive a restart through their saved entries
#[test]
fn held_limits_survive_a_restart_through_their_saved_entries() {
    let (clock, before) = gate();
    before.hold(UsageLimitEntry {
        reset_at: Some(now() + 20.0 * 60_000.0),
        ..entry("anthropic", now() + 20.0 * 60_000.0)
    });
    let entries: Vec<_> = before.snapshot().iter().map(UsageLimitEntry::to_value).collect();
    let saved =
        json(&format!(r#"{{"version":1,"entries":{}}}"#, aiden_json::to_string(&aiden_json::Value::Array(entries))));

    clock.set_time(now() + 5.0 * 60_000.0);
    let after = UsageLimitGate::new(Arc::new(clock.clone()));
    after.load(&parse_usage_limit_entries(&saved, clock.now()));
    let ticket = after.acquire(&["anthropic".to_owned()], bot("b"));
    clock.advance(14.0 * 60_000.0);
    assert_eq!(ticket.ticket(), None);
    clock.advance(60_000.0);
    assert!(is_test(&ticket));
}
