//! port-of: tests/e2e/cut-off-reply.spec.ts

use aiden_e2e::{AppHarness, CutOffEnd, CutOffPart, Options};
use aiden_json::Value;

const CONTINUE_REQUEST: &str = "Your previous reply was cut off before it finished.";

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

fn part(text: &str, end: CutOffEnd) -> CutOffPart {
    CutOffPart { text: text.to_owned(), end }
}

/// The agent's completions for `prompt` (tool-bearing requests that carry it).
fn agent_completions(app: &AppHarness, prompt: &str) -> Vec<Value> {
    app.provider
        .requests()
        .into_iter()
        .filter(|r| r.url == "/v1/chat/completions")
        .map(|r| r.body)
        .filter(|body| {
            let messages = body.get("messages").map(aiden_json::to_string).unwrap_or_default();
            let tools = body.get("tools").and_then(Value::as_array).is_some_and(|t| !t.is_empty());
            messages.contains(prompt) && tools
        })
        .collect()
}

fn transcript_has(app: &AppHarness, text: &str) -> bool {
    format!("{:?}", app.state().transcript.messages).contains(text)
}

/// ts: a reply cut off by the output limit continues on its own and reads as one answer
#[test]
fn a_reply_cut_off_by_the_output_limit_continues_on_its_own_and_reads_as_one_answer() {
    let mut app = launched();
    let prompt = "Tell the fox story in full.";
    app.provider
        .cut_off_completions(
            prompt,
            &[
                part("Once upon a ti", CutOffEnd::Length),
                part("me a fox crossed the river", CutOffEnd::Length),
                part(" and came home.", CutOffEnd::Stop),
            ],
        )
        .expect("scripted cut-off");
    app.send(prompt);
    app.wait_for_reply("Once upon a time a fox crossed the river and came home.");
    assert!(app.button("Try again").is_none() && app.button("Continue").is_none(), "a failure card showed");
    let completions = agent_completions(&app, prompt);
    assert_eq!(completions.len(), 3);
    // Each continuation carries what was written, then Aiden's request to continue.
    let last = completions[2].get("messages").and_then(Value::as_array).expect("messages");
    let content = |i: usize| {
        last.get(last.len() - i).and_then(|m| m.get("content")).map(aiden_json::to_string).unwrap_or_default()
    };
    assert!(content(1).contains(CONTINUE_REQUEST), "{}", content(1));
    assert!(content(2).contains("me a fox crossed the river"), "{}", content(2));
    // The request to continue never shows in the chat.
    assert!(!app.has_text_containing(CONTINUE_REQUEST));
    assert!(!transcript_has(&app, CONTINUE_REQUEST));
}

/// ts: a stream that drops mid-answer keeps what it wrote and finishes the answer
#[test]
fn a_stream_that_drops_mid_answer_keeps_what_it_wrote_and_finishes_the_answer() {
    let mut app = launched();
    let prompt = "Explain the tides briefly.";
    app.provider
        .cut_off_completions(
            prompt,
            &[part("The Moon pulls the oceans", CutOffEnd::Drop), part(" toward it, twice a day.", CutOffEnd::Stop)],
        )
        .expect("scripted drop");
    app.send(prompt);
    // The kept text stays on screen through the retry wait.
    // `/Trying again in \ds \(2 of 6\)/u`, then the kept text exactly (`{ exact: true }`).
    app.wait_until("the retry wait", |a| trying_again(a, 2));
    // Still inside the retry wait, in either label form: the countdown reads the fake clock each
    // pump advances, while the harness waits out the delay in real time, so under load the label
    // can reach "Trying again (2 of 6)…" before the kept text first paints.
    app.wait_until("the kept text", |a| a.has_text("The Moon pulls the oceans") && retry_waiting(a, 2));
    app.wait_for_reply("The Moon pulls the oceans toward it, twice a day.");
    assert!(app.button("Try again").is_none(), "a failure card showed");
    assert_eq!(agent_completions(&app, prompt).len(), 2);
    assert!(!app.has_text_containing(CONTINUE_REQUEST));
}

/// The retry wait for attempt `n`: `Trying again in Ns (n of 6)` or, once the countdown reads
/// zero, `Trying again (n of 6)…` (`modelCallRetryLabel`).
fn retry_waiting(app: &AppHarness, n: u32) -> bool {
    trying_again(app, n)
        || app.all("text").iter().filter_map(|node| node.name()).any(|name| name == format!("Trying again ({n} of 6)…"))
}

/// `/Trying again in \ds \((n) of 6\)/u`.
fn trying_again(app: &AppHarness, n: u32) -> bool {
    app.all("text").iter().filter_map(|node| node.name()).any(|name| {
        name.strip_prefix("Trying again in ").is_some_and(|rest| {
            let mut chars = rest.chars();
            chars.next().is_some_and(|c| c.is_ascii_digit()) && chars.as_str() == format!("s ({n} of 6)")
        })
    })
}
