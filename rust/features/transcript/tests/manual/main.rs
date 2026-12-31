//! Opt-in headless transcript performance harness for `aiden-feature-transcript`, mirroring
//! `scripts/harness-transcript-performance.mjs` without GPU, windows, network, or real profiles.
//!
//! Exercises the real production `aiden_feature_transcript::{view, sync}` pipeline + Rune layout
//! engine over synthetic 50-, 500-, and 2,000-message chats (with code fences, tool timelines on
//! every 10th message, and text attachments on every 10th message) plus a 400-delta live stream.
//!
//! Wave 0 baselines (log-only, no timing gates; see `rust/PERFORMANCE.md`):
//! - `stream_code_heavy_reply_scaling`: 400 prefix deltas building a ~12 KiB Markdown reply with
//!   headings, lists and 4 fenced code blocks; logs early (`0..100`) vs late (`300..400`) delta
//!   p50/p95 as `[perf:transcript-stream-code]` to expose super-linear re-parse cost.
//! - `resize_storm_500_msgs`: cycles viewport widths `[1280, 960, 1440, 720]` x 20 over a 500-message
//!   chat whose multi-step tool groups are all expanded, at the bottom and in mid-history, with the
//!   default 832 pt column cap and at full width (the cap pins the text column at 640 pt); logs
//!   `first/median/p95/max` plus mounted element counts as `[perf:transcript-resize]`.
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

/// Early and late streamed-delta windows compared by `stream_code_heavy_reply_scaling`.
const EARLY_DELTAS: std::ops::Range<usize> = 0..100;
const LATE_DELTAS: std::ops::Range<usize> = 300..400;

fn ms_since(clock: &SystemClock, start: std::time::Duration) -> f64 {
    clock.monotonic().saturating_sub(start).as_secs_f64() * 1_000.0
}

/// Visible text with the bidi isolates Rune wraps around runs stripped, joined by newlines.
fn visible_text(h: &Harness<FakeHost>) -> String {
    h.elements()
        .iter()
        .filter_map(|e| e.text.as_deref())
        .map(|t| t.chars().filter(|c| !('\u{2066}'..='\u{2069}').contains(c)).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The last line of each fenced block in [`code_heavy_reply`], as an identifier that survives
/// syntax highlighting splitting the line into token runs.
const CODE_BLOCK_MARKERS: [&str; 4] = ["value_0_39", "value1_39", "value_2_39", "--index 39"];
const CODE_LINES: usize = 40;

fn code_blocks_rendered(h: &Harness<FakeHost>) -> usize {
    let text = visible_text(h);
    CODE_BLOCK_MARKERS.iter().filter(|m| text.contains(*m)).count()
}

/// A deterministic ~12 KiB code-heavy assistant reply: 4 sections, each with a heading, prose,
/// a bullet list, a numbered list, and one fenced code block (Rust, TypeScript, Python, shell).
fn code_heavy_reply() -> String {
    const LANGS: [&str; 4] = ["rust", "ts", "python", "sh"];
    let mut out = String::from("# Streaming benchmark reply\n\n");
    out.push_str(
        "This reply mixes prose, headings, lists and fenced code so each streamed delta re-renders \
         realistic Markdown instead of a single growing paragraph.\n\n",
    );
    for (section, lang) in LANGS.iter().enumerate() {
        out.push_str(&format!("## Section {section}: {lang} walkthrough\n\n"));
        for para in 0..4 {
            out.push_str(&format!(
                "Paragraph {section}.{para} explains how the module keeps its invariants while the \
                 caller streams more input, why the cache is keyed by revision, and what the \
                 fallback path does when the fixture is partially written.\n\n"
            ));
        }
        for item in 0..7 {
            out.push_str(&format!("- Bullet {section}.{item}: keep the change scoped and measured\n"));
        }
        out.push('\n');
        for item in 1..=4 {
            out.push_str(&format!("{item}. Step {section}.{item}: validate, record, compare\n"));
        }
        out.push_str(&format!("\n```{lang}\n"));
        for line in 0..CODE_LINES {
            let code = match *lang {
                "rust" => format!("let value_{section}_{line}: u64 = compute({line}).unwrap_or_default();"),
                "ts" => format!("const value{section}_{line}: number = compute({line}) ?? 0;"),
                "python" => format!("value_{section}_{line} = compute({line}) or 0"),
                _ => format!("echo \"step {section}-{line}\" && run --index {line}"),
            };
            out.push_str(&code);
            out.push('\n');
        }
        out.push_str("```\n\n");
    }
    out.push_str("Code-heavy reply complete.\n");
    out
}

#[test]
fn stream_code_heavy_reply_scaling() {
    let clock = SystemClock::new();
    let count = 500;
    let reply = code_heavy_reply();
    assert!(reply.is_ascii(), "delta cut points assume single-byte characters");
    assert!(
        (11 * 1024..=13 * 1024).contains(&reply.len()),
        "code-heavy reply should be ~12 KiB, got {} bytes",
        reply.len()
    );
    assert_eq!(reply.matches("```").count(), 8, "reply must contain exactly 4 fenced code blocks");

    let mut host = FakeHost::new("perf-stream-code", fixture_messages(count));
    aiden_feature_transcript::sync(&mut host);
    let mut h = Harness::mount(host, view, VIEWPORT, false);
    h.update(|_, _| {});

    let stream_start = clock.monotonic();
    let mut first_visible_ms: Option<f64> = None;
    let mut first_code_delta: Option<usize> = None;
    let mut samples_ms = Vec::with_capacity(STREAM_DELTAS);
    for i in 0..STREAM_DELTAS {
        // Even prefix cuts: delta `i` ends at `len * (i + 1) / STREAM_DELTAS` (ASCII-only reply).
        let end = reply.len() * (i + 1) / STREAM_DELTAS;
        let prefix = reply[..end].to_owned();
        let frame_start = clock.monotonic();
        h.update(|s, _| {
            s.now += 16.0;
            s.snapshot.streaming_text = Some(prefix);
            s.snapshot.stream_complete = false;
            aiden_feature_transcript::sync(s);
        });
        h.advance(16.0);
        samples_ms.push(ms_since(&clock, frame_start));
        if first_visible_ms.is_none()
            && h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("Streaming benchmark")))
        {
            first_visible_ms = Some(ms_since(&clock, stream_start));
        }
        if first_code_delta.is_none() && code_blocks_rendered(&h) > 0 {
            first_code_delta = Some(i);
        }
    }
    // Reveal-gate guard: the timed run must render released code, not an empty or gated buffer.
    let code_at_end = code_blocks_rendered(&h);
    let first_code_delta = first_code_delta.expect("no fenced code block cleared the reveal gate while streaming");
    assert!(code_at_end > 0, "fenced code must still be rendered at the last streamed delta");

    // Settle into a saved message; the tail of the reply must render and the list must go idle.
    let mut wakes = Vec::new();
    h.update(|s, tx| {
        let mut final_msgs = s.snapshot.messages.clone();
        final_msgs.extend(FakeHost::messages(json!([{
            "id": "streamed-code-final",
            "role": "assistant",
            "content": reply,
            "createdAt": 1_767_225_700_000_i64,
        }])));
        s.snapshot.messages = final_msgs;
        s.snapshot.streaming_text = None;
        s.snapshot.stream_complete = true;
        aiden_feature_transcript::sync(s);
        tx.scroll_to_bottom(aiden_feature_transcript::list::SCROLL_KEY);
        s.now += 60_000.0;
        for _ in 0..5 {
            s.now += 16.0;
            wakes.push(aiden_feature_transcript::list::sync(s));
        }
    });
    h.advance(16.0);
    assert_eq!(wakes, vec![None; 5], "settled code-heavy transcript must schedule zero idle wakeups");
    let text = visible_text(&h);
    assert!(text.contains("Code-heavy reply complete."), "final line of the streamed reply must render");

    let first_visible_ms = first_visible_ms.expect("first streamed heading never became visible");
    // Sum of timed frames only (excludes the untimed visibility scans between frames).
    let total_ms: f64 = samples_ms.iter().sum();
    let max_ms = samples_ms.iter().copied().fold(0.0_f64, f64::max);
    // Slice the early/late windows in stream order before `percentile` sorts anything.
    let mut early = samples_ms[EARLY_DELTAS].to_vec();
    let mut late = samples_ms[LATE_DELTAS].to_vec();
    let early_p50 = percentile(&mut early, 1, 2);
    let early_p95 = percentile(&mut early, 95, 100);
    let late_p50 = percentile(&mut late, 1, 2);
    let late_p95 = percentile(&mut late, 95, 100);
    let overall_p95 = percentile(&mut samples_ms, 95, 100);
    let slope = if early_p95 > 0.0 { late_p95 / early_p95 } else { 0.0 };
    eprintln!(
        "[perf:transcript-stream-code] profile={} base_msgs={count} reply_bytes={} code_blocks=4 deltas={STREAM_DELTAS} reduced_motion=false first_visible={first_visible_ms:.2}ms first_code_delta={first_code_delta} code_blocks_rendered_at_end={code_at_end}/4 early_0_100_p50={early_p50:.2}ms early_0_100_p95={early_p95:.2}ms late_300_400_p50={late_p50:.2}ms late_300_400_p95={late_p95:.2}ms p95_slope={slope:.2}x overall_p95={overall_p95:.2}ms max={max_ms:.2}ms total={total_ms:.2}ms rss_kib={}",
        build_profile(),
        reply.len(),
        rss_kib().unwrap_or(0),
    );
}

const RESIZE_WIDTHS: [f32; 4] = [1280.0, 960.0, 1440.0, 720.0];
const RESIZE_CYCLES: usize = 20;
const TOOL_GROUP_STEPS: usize = 5;

/// 500-message resize fixture: wrapped multi-sentence prose and a fenced code block on every
/// assistant turn, plus a completed multi-step tool group on every other assistant turn.
fn resize_fixture(count: usize) -> Vec<ChatMessage> {
    let now: i64 = 1_767_225_600_000;
    let items: Vec<Value> = (0..count)
        .map(|i| {
            let assistant = i % 2 == 1;
            let content = if assistant {
                format!(
                    "Resize message {i}. This paragraph is long enough to wrap differently at every \
                     benchmark width, so each resize re-flows prose, inline `code`, and the fenced \
                     block below instead of reusing a cached line layout.\n\n```rust\nfn resize_{i}() \
                     -> usize {{ (0..{i}).map(|n| n * 2).sum() }}\n```\n\n- Reflowed bullet one\n- \
                     Reflowed bullet two with enough words to wrap at the narrowest width"
                )
            } else {
                format!("Resize question {i}: how does this layout behave when the window narrows and widens again?")
            };
            let mut msg = json!({
                "id": format!("resize-{i}"),
                "role": if assistant { "assistant" } else { "user" },
                "createdAt": now + i as i64,
                "content": content,
            });
            if i % 4 == 1 {
                let steps: Vec<Value> = (0..TOOL_GROUP_STEPS)
                    .map(|n| {
                        json!({
                            "id": format!("rs{i}-{n}"),
                            "order": n,
                            "kind": "tool",
                            "toolCallId": format!("rt{i}-{n}"),
                            "toolName": "read_file",
                            "label": "Read file",
                            "target": format!("src/resize/module_{i}_{n}.rs"),
                            "status": "completed",
                            "startedAt": now,
                            "updatedAt": now + 1,
                            "finishedAt": now + 1,
                        })
                    })
                    .collect();
                msg["timeline"] = json!({
                    "version": 3,
                    "generationId": format!("rg{i}"),
                    "status": "completed",
                    "startedAt": now,
                    "finishedAt": now + 1,
                    "steps": steps,
                });
            }
            msg
        })
        .collect();
    FakeHost::messages(Value::Array(items))
}

/// Opens every activity disclosure in the plan (the reader expanded each tool group).
fn expand_all_tool_groups(s: &mut FakeHost) -> usize {
    let plan = aiden_feature_transcript::list::plan_rows(&s.snapshot, &s.ui);
    let keys: Vec<String> = plan.rows.iter().map(|r| format!("{}-activity", r.key())).collect();
    for key in &keys {
        s.ui.activity_choice.insert(key.clone(), true);
    }
    keys.len()
}

fn trail_lines_visible(h: &Harness<FakeHost>) -> usize {
    h.elements().iter().filter(|e| e.text.as_deref().is_some_and(|t| t.contains("resize/module_"))).count()
}

/// Width of the widest mounted text run: proves a resize actually re-wrapped the column.
fn widest_text_px(h: &Harness<FakeHost>) -> f32 {
    h.elements().iter().filter(|e| e.text.is_some()).map(|e| e.rect[2]).fold(0.0_f32, f32::max)
}

/// One storm: fresh harness, all tool groups expanded, then `RESIZE_CYCLES` x `RESIZE_WIDTHS`
/// resizes, each timed through `set_viewport` plus one committed 16 ms frame.
fn resize_storm(layout: &str, chat_max_width: Option<Option<f32>>, mode: &str) {
    let clock = SystemClock::new();
    let count = 500;
    let mut host = FakeHost::new("perf-resize", resize_fixture(count));
    host.chat_max_width_override = chat_max_width;
    aiden_feature_transcript::sync(&mut host);
    let mut h = Harness::mount(host, view, VIEWPORT, false);
    let mut rows = 0;
    h.update(|s, tx| {
        rows = expand_all_tool_groups(s);
        aiden_feature_transcript::sync(s);
        tx.scroll_to_bottom(aiden_feature_transcript::list::SCROLL_KEY);
    });
    h.advance(16.0);
    assert!(rows >= count, "plan must cover every fixture message, got {rows} rows");
    let newest = format!("Resize message {}.", count - 1);
    let navigated = mode == "navigated";
    if navigated {
        // Centre the middle row so the window sits mid-history, away from the follow anchor.
        h.update(|s, tx| {
            let plan = aiden_feature_transcript::list::plan_rows(&s.snapshot, &s.ui);
            let mid = plan.rows[plan.rows.len() / 2].key().to_owned();
            tx.scroll_center_in_instant(aiden_feature_transcript::list::SCROLL_KEY, mid);
        });
        h.advance(16.0);
        h.advance(16.0);
    }
    let at_newest = |h: &Harness<FakeHost>| visible_text(h).contains(&newest);
    assert_eq!(at_newest(&h), !navigated, "{layout}/{mode}: wrong scroll position before the storm");
    let trail_before = trail_lines_visible(&h);
    assert!(trail_before > 0, "{layout}/{mode}: expanded tool-group trail lines must be mounted before the storm");
    let elements_before = h.elements().len();

    let mut samples_ms = Vec::with_capacity(RESIZE_WIDTHS.len() * RESIZE_CYCLES);
    let mut widest = [0.0_f32; RESIZE_WIDTHS.len()];
    let mut max_elements = 0;
    for cycle in 0..RESIZE_CYCLES {
        for (slot, width) in RESIZE_WIDTHS.into_iter().enumerate() {
            let start = clock.monotonic();
            h.set_viewport((width, VIEWPORT.1), 1.0);
            h.advance(16.0);
            samples_ms.push(ms_since(&clock, start));
            max_elements = max_elements.max(h.elements().len());
            if cycle == 0 {
                widest[slot] = widest_text_px(&h);
            }
        }
    }
    let elements_after = h.elements().len();
    let newest_after = at_newest(&h);
    let trail_after = trail_lines_visible(&h);
    assert!(trail_after > 0, "{layout}/{mode}: expanded tool-group trail lines must stay mounted after the storm");
    if chat_max_width == Some(None) {
        // Full width: the text column follows the viewport, so 1440 must wrap wider than 720.
        assert!(
            widest[2] > widest[3] + 100.0,
            "{layout}/{mode}: full-width text must re-wrap across widths (1440: {:.0}px, 720: {:.0}px)",
            widest[2],
            widest[3]
        );
    }

    let first_ms = samples_ms[0];
    let max_ms = samples_ms.iter().copied().fold(0.0_f64, f64::max);
    let median_ms = percentile(&mut samples_ms, 1, 2);
    let p95_ms = percentile(&mut samples_ms, 95, 100);
    eprintln!(
        "[perf:transcript-resize] profile={} layout={layout} mode={mode} msgs={count} tool_groups_expanded={} steps_per_group={TOOL_GROUP_STEPS} resizes={} widths=1280/960/1440/720 widest_text_px={:.0}/{:.0}/{:.0}/{:.0} first={first_ms:.2}ms median={median_ms:.2}ms p95={p95_ms:.2}ms max={max_ms:.2}ms elements_before={elements_before} elements_after={elements_after} elements_max={max_elements} trail_lines_before={trail_before} trail_lines_after={trail_after} newest_visible_after={newest_after} rss_kib={}",
        build_profile(),
        count.div_ceil(4),
        RESIZE_WIDTHS.len() * RESIZE_CYCLES,
        widest[0],
        widest[1],
        widest[2],
        widest[3],
        rss_kib().unwrap_or(0),
    );
}

#[test]
fn resize_storm_500_msgs() {
    // The default 832 pt column cap keeps a 640 pt text column at every storm width (only the
    // gutters move), so the storm also runs at full width, where every resize re-wraps text.
    for (layout, chat_max_width) in [("capped", None), ("full", Some(None))] {
        for mode in ["bottom", "navigated"] {
            resize_storm(layout, chat_max_width, mode);
        }
    }
}

/// Find in chat over 2,000 messages: what a new query costs, and what each streamed word costs
/// afterwards (`Find stays fast`, main #1269). The host gives a revision, as the app does.
#[test]
fn find_in_2000_messages_while_a_reply_streams() {
    let clock = SystemClock::new();
    let mut host = FakeHost::new("perf-find", fixture_messages(2_000));
    host.find_revision = Some(1);
    aiden_feature_transcript::sync(&mut host);
    host.ui.find.open = true;
    let mut reply = String::new();
    // One match in every message: 1,000 of them end the scan half way. A name used once walks it all.
    for query in ["Fixture message", "Fixture message 2000-7.", "streamed"] {
        host.ui.find.query.text = query.to_owned();
        let start = clock.monotonic();
        aiden_feature_transcript::find_scan::refresh_find_matches(&mut host, true, None);
        let first_ms = ms_since(&clock, start);
        let mut words = Vec::new();
        for i in 0..20 {
            reply.push_str(&format!("streamed word {i} "));
            host.snapshot.streaming_text = Some(reply.clone());
            host.find_revision = host.find_revision.map(|rev| rev + 1);
            host.now += 200.0;
            let scans = host.ui.find.scan_count;
            let start = clock.monotonic();
            aiden_feature_transcript::sync(&mut host);
            words.push(ms_since(&clock, start));
            assert_eq!(host.ui.find.scan_count, scans + 1, "each streamed word is searched");
        }
        eprintln!(
            "[perf:transcript-find] query={query:?} profile={} total={} first={first_ms:.2}ms word_median={:.2}ms word_max={:.2}ms",
            build_profile(),
            host.ui.find.total,
            percentile(&mut words, 1, 2),
            percentile(&mut words, 100, 100),
        );
    }
}
