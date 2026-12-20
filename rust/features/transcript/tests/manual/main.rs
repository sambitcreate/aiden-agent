//! Opt-in headless transcript performance harness for `aiden-feature-transcript`, mirroring
//! `scripts/harness-transcript-performance.mjs` without GPU, windows, network, or real profiles.
//!
//! Exercises the real production `aiden_feature_transcript::{view, sync}` pipeline + Rune layout
//! engine over synthetic 50-, 500-, and 2,000-message chats (with code fences, tool timelines on
//! every 10th message, and text attachments on every 10th message) plus a 400-delta live stream.
//!
//! Run serially outside CI:
//! - Debug:   `cargo xtask test --profile manual -p aiden-feature-transcript`
//! - Release: `cargo test --locked --release -p aiden-feature-transcript --test manual -- --test-threads=1 --nocapture`

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "opt-in perf harness")]

use aiden_core::{Clock as _, SystemClock};
use aiden_feature_transcript::fakes::FakeHost;
use aiden_protocol::ChatMessage;
use aiden_rune_test::Harness;
use rune::{Cx, El};
use serde_json::{Value, json};

const VIEWPORT: (f32, f32) = (1280.0, 900.0);
const STREAM_DELTAS: usize = 400;

/// Budgets calibrated separately for unoptimized debug vs optimized release builds.
/// Headless Rune layout + markdown rendering runs CPU-only; see `rust/PERFORMANCE.md` for
/// measured host numbers and limitations.
struct Budgets {
    open_50_ms: f64,
    open_500_ms: f64,
    open_2000_ms: f64,
    first_delta_ms: f64,
    stream_delta_p95_ms: f64,
}

const fn budgets() -> Budgets {
    if cfg!(debug_assertions) {
        Budgets {
            open_50_ms: 150.0,
            open_500_ms: 250.0,
            open_2000_ms: 500.0,
            first_delta_ms: 1_000.0,
            stream_delta_p95_ms: 40.0,
        }
    } else {
        Budgets {
            open_50_ms: 50.0,
            open_500_ms: 100.0,
            open_2000_ms: 200.0,
            first_delta_ms: 400.0,
            stream_delta_p95_ms: 16.0,
        }
    }
}

fn build_profile() -> &'static str {
    if cfg!(debug_assertions) { "debug" } else { "release" }
}

fn view(s: &FakeHost, cx: &mut Cx<FakeHost>) -> El {
    aiden_feature_transcript::view(s, cx)
}

/// Synthetic chat matching `scripts/harness-transcript-performance.mjs` lines 53-57:
/// alternating user/assistant turns, fenced TypeScript blocks, bullet lists, and on `i % 10 == 1`
/// a completed v3 tool timeline + text attachment.
fn fixture_messages(count: usize) -> Vec<ChatMessage> {
    let now: i64 = 1_767_225_600_000;
    let items: Vec<Value> = (0..count)
        .map(|i| {
            let assistant = i % 2 == 1;
            let body = if assistant {
                "This response describes a measured change and its validation.\n\n```ts\nconst value = 42;\n```\n\n- Scope preserved\n- Validation complete"
            } else {
                "Please examine this synthetic fixture and explain its behavior."
            };
            let mut msg = json!({
                "id": format!("msg-{count}-{i}"),
                "role": if assistant { "assistant" } else { "user" },
                "createdAt": now + i as i64,
                "content": format!("Fixture message {count}-{i}.\n\n{body}"),
            });
            if i % 10 == 1 {
                msg["timeline"] = json!({
                    "version": 3,
                    "generationId": format!("g{i}"),
                    "status": "completed",
                    "startedAt": now,
                    "finishedAt": now + 1,
                    "steps": [{
                        "id": format!("s{i}"),
                        "order": 0,
                        "kind": "tool",
                        "toolCallId": format!("t{i}"),
                        "toolName": "read_file",
                        "label": "Read fixture",
                        "status": "completed",
                        "startedAt": now,
                        "updatedAt": now + 1,
                        "finishedAt": now + 1,
                    }],
                });
                msg["attachments"] = json!([{
                    "id": format!("att-{count}-{i}"),
                    "name": "fixture.txt",
                    "mimeType": "text/plain",
                    "kind": "text",
                    "size": 16,
                    "text": "Fixture artifact",
                }]);
            }
            msg
        })
        .collect();
    FakeHost::messages(Value::Array(items))
}

fn percentile(samples: &mut [f64], num: usize, den: usize) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    let idx = ((samples.len() * num) / den).min(samples.len().saturating_sub(1));
    samples[idx]
}

fn rss_kib() -> Option<u64> {
    #[cfg(unix)]
    {
        let pid = std::process::id().to_string();
        let output = std::process::Command::new("ps").args(["-o", "rss=", "-p", &pid]).output().ok()?;
        String::from_utf8_lossy(&output.stdout).trim().parse::<u64>().ok()
    }
    #[cfg(not(unix))]
    {
        None
    }
}

#[test]
fn transcript_open_50_500_2000_cold_and_warm_budgets() {
    let clock = SystemClock::new();
    let b = budgets();
    // Warm up font/shaper caches once on a tiny chat before timing scenarios.
    let mut warmup_host = FakeHost::new("warmup", fixture_messages(4));
    aiden_feature_transcript::sync(&mut warmup_host);
    let _warmup = Harness::mount(warmup_host, view, VIEWPORT, false);
    drop(_warmup);

    let mut elements_50: Option<usize> = None;
    for (count, budget_ms) in [(50, b.open_50_ms), (500, b.open_500_ms), (2_000, b.open_2000_ms)] {
        let msgs = fixture_messages(count);
        let chat_id = format!("perf-chat-{count}");

        // Cold open: fresh mount + sync + scroll to newest + first Rune layout pass.
        let cold_start = clock.monotonic();
        let mut host = FakeHost::new(&chat_id, msgs.clone());
        aiden_feature_transcript::sync(&mut host);
        let mut h = Harness::mount(host, view, VIEWPORT, false);
        h.update(|_, tx| tx.scroll_to_bottom(aiden_feature_transcript::list::SCROLL_KEY));
        h.advance(16.0);
        let cold_ms = clock.monotonic().saturating_sub(cold_start).as_secs_f64() * 1_000.0;
        let cold_elements = h.elements().len();

        // Switch away to an empty chat, then warm-reopen the same chat in the live harness.
        h.update(|s, _| {
            s.snapshot.chat_id = "new-chat".to_owned();
            s.snapshot.messages.clear();
            aiden_feature_transcript::sync(s);
        });
        let warm_start = clock.monotonic();
        h.update(|s, tx| {
            s.snapshot.chat_id = chat_id.clone();
            s.snapshot.messages = msgs;
            aiden_feature_transcript::sync(s);
            tx.scroll_to_bottom(aiden_feature_transcript::list::SCROLL_KEY);
        });
        h.advance(16.0);
        let warm_ms = clock.monotonic().saturating_sub(warm_start).as_secs_f64() * 1_000.0;
        let warm_elements = h.elements().len();
        if count == 50 {
            elements_50 = Some(warm_elements);
        } else if let Some(base) = elements_50 {
            // Virtualization guard: mounted element count stays O(1) across 50 -> 500 -> 2,000 messages.
            assert!(
                warm_elements <= base * 2,
                "virtualization regression at {count} messages: {warm_elements} elements vs {base} at 50 messages"
            );
        }
        let last_marker = format!("Fixture message {count}-{}.", count - 1);
        let has_newest = h.elements().iter().any(|e| {
            e.text.as_deref().is_some_and(|t| {
                let clean: String = t.chars().filter(|c| !('\u{2066}'..='\u{2069}').contains(c)).collect();
                clean.contains(&last_marker)
            })
        });
        assert!(has_newest, "newest message {last_marker} must be rendered after opening {count}-message chat");
        let rss = rss_kib().unwrap_or(0);
        eprintln!(
            "[perf:aiden-feature-transcript] open count={count} profile={} cold={cold_ms:.2}ms warm={warm_ms:.2}ms budget={budget_ms:.1}ms elements={cold_elements}/{warm_elements} rss_kib={rss}",
            build_profile(),
        );
        assert!(
            cold_ms < budget_ms,
            "cold open of {count}-message transcript took {cold_ms:.2} ms (budget {budget_ms:.1} ms)"
        );
        assert!(
            warm_ms < budget_ms,
            "warm open of {count}-message transcript took {warm_ms:.2} ms (budget {budget_ms:.1} ms)"
        );
    }
}

#[test]
fn transcript_streaming_400_deltas_over_large_chat_budget() {
    let clock = SystemClock::new();
    let b = budgets();
    let count = 500;
    let mut host = FakeHost::new("perf-stream", fixture_messages(count));
    aiden_feature_transcript::sync(&mut host);
    let mut h = Harness::mount(host, view, VIEWPORT, false);
    h.update(|_, _| {});

    let stream_start = clock.monotonic();
    let mut first_visible_ms: Option<f64> = None;
    let mut delta_samples_ms = Vec::with_capacity(STREAM_DELTAS);
    let mut accumulated = String::with_capacity(STREAM_DELTAS * 28);

    for i in 0..STREAM_DELTAS {
        accumulated.push_str(&format!("Measured stream token {i}. "));
        let frame_start = clock.monotonic();
        h.update(|s, _| {
            s.now += 16.0;
            s.snapshot.streaming_text = Some(accumulated.clone());
            s.snapshot.stream_complete = false;
            aiden_feature_transcript::sync(s);
        });
        h.advance(16.0);
        let frame_ms = clock.monotonic().saturating_sub(frame_start).as_secs_f64() * 1_000.0;
        delta_samples_ms.push(frame_ms);
        if first_visible_ms.is_none()
            && h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("Measured stream token 0.")))
        {
            first_visible_ms = Some(clock.monotonic().saturating_sub(stream_start).as_secs_f64() * 1_000.0);
        }
    }
    let total_stream_ms = clock.monotonic().saturating_sub(stream_start).as_secs_f64() * 1_000.0;

    // Settle the stream into a saved message and verify zero idle wakeups (idle event-loop proxy).
    let mut wakes = Vec::new();
    h.update(|s, _| {
        let mut final_msgs = s.snapshot.messages.clone();
        final_msgs.extend(FakeHost::messages(json!([{
            "id": "streamed-final",
            "role": "assistant",
            "content": accumulated,
            "createdAt": 1_767_225_700_000_i64,
        }])));
        s.snapshot.messages = final_msgs;
        s.snapshot.streaming_text = None;
        s.snapshot.stream_complete = true;
        s.now += 60_000.0;
        for _ in 0..5 {
            s.now += 16.0;
            wakes.push(aiden_feature_transcript::list::sync(s));
        }
    });
    assert_eq!(wakes, vec![None; 5], "settled transcript must schedule zero idle wakeups");

    let first_delta_ms = first_visible_ms.expect("first streamed token never became visible");
    let median_delta_ms = percentile(&mut delta_samples_ms, 1, 2);
    let p95_delta_ms = percentile(&mut delta_samples_ms, 95, 100);
    let rss = rss_kib().unwrap_or(0);
    eprintln!(
        "[perf:aiden-feature-transcript] stream_400_deltas base_msgs={count} profile={} first_visible={first_delta_ms:.2}ms delta_median={median_delta_ms:.2}ms delta_p95={p95_delta_ms:.2}ms total={total_stream_ms:.2}ms budget_p95={:.1}ms rss_kib={rss}",
        build_profile(),
        b.stream_delta_p95_ms,
    );
    assert!(
        first_delta_ms < b.first_delta_ms,
        "first visible delta took {first_delta_ms:.2} ms (budget {:.1} ms)",
        b.first_delta_ms
    );
    assert!(
        p95_delta_ms < b.stream_delta_p95_ms,
        "streaming per-delta p95 {p95_delta_ms:.2} ms exceeded budget {:.1} ms",
        b.stream_delta_p95_ms
    );
}
