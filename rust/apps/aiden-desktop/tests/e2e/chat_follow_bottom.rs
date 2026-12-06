//! port-of: tests/e2e/chat-follow-bottom.spec.ts

use std::fs;
use std::path::Path;

use aiden_e2e::{AppHarness, E2E_MODEL_ID, LM_STUDIO_PROVIDER_ID, Options, read_optional_json};
use aiden_feature_transcript::list::SCROLL_KEY;
use aiden_json::{Value, json};
use aiden_transcript_core::follow::JUMP_BUTTON_SHOW_DELAY_MS;

const JUMP_BUTTON_KEY: &str = "transcript-jump";

const PROMPT: &str = "Stream a long structured answer for the follow-the-bottom check.";

struct Chunk {
    text: String,
    marker: String,
}

/// Fifty deltas that grow the reply by headings, paragraphs, list items, and table rows.
fn reply_chunks() -> Vec<Chunk> {
    let mut chunks = Vec::with_capacity(50);
    for index in 1..=50 {
        let step = index % 10;
        if step == 1 {
            chunks.push(Chunk { text: format!("## Section {index}\n\n"), marker: format!("Section {index}") });
        } else if step < 5 {
            let line = format!("Paragraph {index} explains one more step in enough words to wrap the line. ");
            chunks.push(Chunk { text: format!("{line}{line}\n\n"), marker: format!("Paragraph {index} explains") });
        } else if step < 8 {
            let extra = if step == 7 { "\n" } else { "" };
            chunks.push(Chunk {
                text: format!("- List item {index} with a short note\n{extra}"),
                marker: format!("List item {index}"),
            });
        } else if step == 8 {
            chunks.push(Chunk {
                text: format!("| Step | Result |\n| --- | --- |\n| {index} | row {index} |\n"),
                marker: format!("row {index}"),
            });
        } else {
            chunks.push(Chunk { text: format!("| {index} | row {index} |\n\n"), marker: format!("row {index}") });
        }
    }
    chunks
}

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    app
}

fn revealed(app: &mut AppHarness, chunk: &Chunk) {
    let marker = chunk.marker.clone();
    app.wait_until(&format!("chunk marker {marker:?}"), |a| a.has_text_containing(&marker));
}

fn at_bottom(app: &AppHarness) -> bool {
    app.h.rt.scroll_at_bottom(SCROLL_KEY) == Some(true)
}

fn seed_long_chat(user_data: &Path) {
    let chats_dir = user_data.join("chats");
    fs::create_dir_all(&chats_dir).expect("create chats dir");
    let index_path = chats_dir.join("index.json");
    let mut index: Vec<Value> = read_optional_json(&index_path).and_then(|v| v.as_array().cloned()).unwrap_or_default();
    let now = 1_767_225_600_000i64;
    let meta = json!({
        "providerId": LM_STUDIO_PROVIDER_ID,
        "model": E2E_MODEL_ID,
        "id": "long-transcript-fixture",
        "title": "Long transcript fixture",
        "createdAt": now,
        "updatedAt": now,
    });
    let mut messages = Vec::with_capacity(100);
    for i in 0..100usize {
        let role = if i % 2 == 1 { "assistant" } else { "user" };
        let repeats = (i % 7 + 1) * 4;
        let body = "A stable historical paragraph. ".repeat(repeats);
        messages.push(json!({
            "id": format!("history-{i}"),
            "role": role,
            "content": format!("History marker {i}.\n\n{body}"),
            "createdAt": now + i as i64,
        }));
    }
    let mut full = meta.as_object().cloned().unwrap();
    full.insert("messages", Value::Array(messages));
    fs::write(chats_dir.join("long-transcript-fixture.json"), aiden_json::to_string(&Value::Object(full)))
        .expect("write fixture chat");
    index.push(meta);
    fs::write(&index_path, aiden_json::to_string(&Value::Array(index))).expect("write index");
}

/// ts: the transcript follows a streaming reply until the reader scrolls up, and the jump lands at the bottom
#[test]
fn the_transcript_follows_a_streaming_reply_until_the_reader_scrolls_up_and_the_jump_lands_at_the_bottom() {
    let mut app = launched();
    let reply = app.provider.enqueue_streamed_reply(PROMPT).expect("streamed reply");
    let chunks = reply_chunks();

    app.send(PROMPT);
    app.wait_until("Stop generating", |a| a.button("Stop generating").is_some());

    // Phase 1: every chunk lands with the transcript pinned to its last line.
    for chunk in &chunks[..40] {
        reply.push(&chunk.text);
        revealed(&mut app, chunk);
        app.wait_until("pinned at bottom", at_bottom);
    }

    // Phase 2: wheel-up is the reader's intent; growth must not pull them back.
    assert!(app.h.wheel(SCROLL_KEY, 600.0), "transcript scrollport wheels up");
    for _ in 0..10 {
        app.pump();
    }
    assert!(!at_bottom(&app), "reader scrolled away from the bottom");

    for chunk in &chunks[40..46] {
        reply.push(&chunk.text);
        revealed(&mut app, chunk);
        assert!(!at_bottom(&app), "growth must not snap back while scrolled up");
    }

    // Phase 3: the jump button appears after the delay and returns the viewport to the bottom.
    app.advance_clock(JUMP_BUTTON_SHOW_DELAY_MS as u64 + 50);
    app.h.advance(JUMP_BUTTON_SHOW_DELAY_MS + 50.0);
    app.wait_until("Scroll to bottom button", |a| {
        a.button("Scroll to bottom").is_some() || a.h.by_key(JUMP_BUTTON_KEY).is_some()
    });
    if app.button("Scroll to bottom").is_some() {
        app.click_button("Scroll to bottom");
    } else {
        assert!(app.h.click(JUMP_BUTTON_KEY));
    }
    app.wait_until("pinned after jump", |a| at_bottom(a) && a.button("Scroll to bottom").is_none());

    for chunk in &chunks[46..] {
        reply.push(&chunk.text);
        revealed(&mut app, chunk);
        app.wait_until("stays pinned after jump", at_bottom);
    }
    reply.finish(false);
    app.wait_until("settled at bottom", |a| a.button("Stop generating").is_none() && at_bottom(a));
}

/// ts: older transcript content remains findable, copyable and keyboard reachable with reduced motion
#[test]
fn older_transcript_content_remains_findable_copyable_and_keyboard_reachable_with_reduced_motion() {
    let app = launched();
    let user_data = app.paths().user_data.clone();
    seed_long_chat(&user_data);
    let mut app = app.relaunch();

    let clip = rune::clipboard::memory();
    app.h.rt.use_clipboard(&clip);
    app.h.rt.set_system_reduced_motion(true);
    app.h.update(|s, _| {
        s.applied.reduce_motion = true;
        s.sync();
    });

    app.click_button("Long transcript fixture");
    app.wait_until("latest history marker", |a| a.has_text_containing("History marker 99.") && at_bottom(a));

    // Scroll to the top so the oldest row mounts and can be focused/copied by keyboard.
    assert!(app.h.wheel(SCROLL_KEY, 600.0));
    app.h.update(|_, tx| tx.scroll_to_y(SCROLL_KEY, 0.0));
    app.pump();
    app.advance_clock(JUMP_BUTTON_SHOW_DELAY_MS as u64 + 50);
    app.h.advance(JUMP_BUTTON_SHOW_DELAY_MS + 50.0);
    app.wait_until("oldest history marker", |a| a.has_text_containing("History marker 0.") && !at_bottom(a));

    app.h.focus("message:history-0-copy");
    assert_eq!(app.h.focused().as_deref(), Some("message:history-0-copy"));
    app.h.press("Tab");
    assert_ne!(app.h.focused().as_deref(), Some("message:history-0-copy"));
    app.h.press("Shift+Tab");
    assert_eq!(app.h.focused().as_deref(), Some("message:history-0-copy"));
    app.h.press("Space");
    app.pump();
    let copied = clip.text().map(|t| t.to_string()).unwrap_or_default();
    assert!(copied.contains("History marker 0."), "clipboard held: {copied:?}");

    if app.button("Scroll to bottom").is_some() {
        app.click_button("Scroll to bottom");
    } else {
        assert!(app.h.click(JUMP_BUTTON_KEY));
    }
    app.wait_until("returned to bottom", |a| a.has_text_containing("History marker 99.") && at_bottom(a));

    // The same old history stays mounted as a new turn streams and settles.
    let follow_prompt = "Continue this old transcript with a measured reply.";
    let reply = app.provider.enqueue_streamed_reply(follow_prompt).expect("follow streamed reply");
    app.send(follow_prompt);
    app.wait_until("Stop generating", |a| a.button("Stop generating").is_some());
    for chunk in &reply_chunks()[..12] {
        reply.push(&chunk.text);
        revealed(&mut app, chunk);
        app.wait_until("new reply pinned", at_bottom);
    }
    reply.finish(false);
    app.wait_until("new reply settled at bottom", |a| a.button("Stop generating").is_none() && at_bottom(a));
}

/// ts: the live edge shows progress between reasoning, prose and late tool-call identity
#[test]
fn the_live_edge_shows_progress_between_reasoning_prose_and_late_tool_call_identity() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();

    let prompt = "Prepare a progress fixture file.";
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("streamed tool reply");
    app.send(prompt);
    app.wait_until("Stop generating", |a| a.button("Stop generating").is_some());

    reply.push_delta(json!({ "reasoning_content": "Plan the fixture." }));
    reply.push("I will write the fixture now.");
    app.wait_until("streamed prose visible", |a| a.has_text("I will write the fixture now."));

    // Anonymous partial tool call arrives before its toolCallId is assigned.
    reply.push_delta(json!({
        "tool_calls": [{ "index": 0, "type": "function", "function": { "name": "write_file", "arguments": "" } }]
    }));
    // `[data-agent-activity="thinking"]` stays on the live edge until the call has an id.
    app.wait_until("thinking activity before the tool call id", |a| {
        // TS: the slot's unnamed `role="status"` has the text "Thinking".
        a.h.all_by_role("status").into_iter().filter(|n| n.key().ends_with("agent-activity")).any(|status| {
            let prefix = format!("{}/", status.info.path);
            a.h.elements().into_iter().any(|e| e.path.starts_with(&prefix) && e.text.as_deref() == Some("Thinking"))
        })
    });

    // Late toolCallId promotes the step into the live timeline as Preparing Write file.
    reply.push_delta(json!({
        "tool_calls": [{ "index": 0, "id": "write-proof", "function": { "arguments": "{\"path\":\"fixture.txt\",\"content\":\"" } }]
    }));
    app.wait_until("Preparing Write file live row", |a| a.role("status", "Preparing Write file").is_some());
    // `expect(page.locator("[data-agent-activity]")).toHaveCount(0)` retries like the other expects.
    app.wait_until("generic activity hides behind the live tool step", |a| a.h.by_key("agent-activity").is_none());
    assert!(app.button("Stop generating").is_some());

    reply.push_delta(json!({
        "tool_calls": [{ "index": 0, "function": { "arguments": "complete\"}" } }]
    }));
    reply.finish(true);
    app.wait_until("fixture written", |a| {
        fs::read_to_string(a.workspace_dir().join("fixture.txt")).is_ok_and(|c| c == "complete")
    });
    app.wait_until("turn settles without activity indicator", |a| {
        a.button("Stop generating").is_none() && a.h.by_key("agent-activity").is_none()
    });
}
