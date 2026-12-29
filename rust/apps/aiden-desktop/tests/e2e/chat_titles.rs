//! Generated chat titles on the desktop's real send path: `startGenerationAndMaybeTitle` →
//! `chatTitleService.startForFirstTurn` (main/services/chat-title-core.ts). The service's cases
//! are ported in aiden-chat-orchestration's `chat_title_policy` parity tests; this proves the
//! window's first turn reaches it through the turns' provider runtime and usage store.

use aiden_chat_orchestration::title::CHAT_TITLE_SYSTEM_PROMPT;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, read_json};
use aiden_json::Value;
use aiden_limits::usage_store::normalize_usage_database;

const PROMPT: &str = "Sketch a watering schedule for the balcony tomatoes";
const MODEL_TITLE: &str = "Balcony tomato watering plan";

fn chat_title(app: &AppHarness, chat_id: &str) -> Option<String> {
    let chat = app.state().services.chats.get(chat_id).ok().flatten()?;
    chat.get("title").and_then(Value::as_str).map(str::to_owned)
}

fn assistant_replies(app: &AppHarness, chat_id: &str) -> usize {
    let Some(chat) = app.state().services.chats.get(chat_id).ok().flatten() else { return 0 };
    chat.get("messages").and_then(Value::as_array).map_or(0, |messages| {
        messages.iter().filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant")).count()
    })
}

/// rust-only: a first turn's seed title is replaced by the chat model's title, the request is
/// tool-free with the title system prompt, the sidebar shows the new title, and the request is
/// recorded under usage source `chat-title`.
#[test]
fn a_first_turn_replaces_the_seed_title_with_the_model_title() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_chat_titles());
    app.finish_lm_studio_onboarding();
    app.provider.answer_tool_free_completions(PROMPT, MODEL_TITLE, Some(1)).expect("script the title reply");

    app.send(PROMPT);
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat_id = app.state().open_chat_id().map(str::to_owned).expect("open chat id");

    app.wait_until("generated title saved", |a| chat_title(a, &chat_id).as_deref() == Some(MODEL_TITLE));
    app.wait_until("sidebar shows the generated title", |a| a.has_text(MODEL_TITLE));

    let title_requests: Vec<Value> = app
        .provider
        .requests()
        .into_iter()
        .filter(|r| {
            r.url == "/v1/chat/completions" && aiden_json::to_string(&r.body).contains(CHAT_TITLE_SYSTEM_PROMPT)
        })
        .map(|r| r.body)
        .collect();
    assert_eq!(title_requests.len(), 1, "one title request per first turn");
    assert_eq!(title_requests[0].get("tools").and_then(Value::as_array).map_or(0, Vec::len), 0);
    assert!(aiden_json::to_string(&title_requests[0]).contains(PROMPT), "the title prompt quotes the first message");

    let usage_path = app.paths().user_data.join("usage.json");
    app.wait_until("title usage recorded", |_| {
        usage_path.exists()
            && normalize_usage_database(Some(&read_json(&usage_path))).buckets.iter().any(|b| b.source == "chat-title")
    });
    let db = normalize_usage_database(Some(&read_json(&usage_path)));
    let title_bucket = db.buckets.iter().find(|b| b.source == "chat-title").expect("chat-title bucket");
    assert_eq!(title_bucket.requests, 1.0);
    assert_eq!(title_bucket.completed_requests, 1.0);
    assert!(title_bucket.local, "LM Studio title requests are local");

    // A second turn in the same chat is not a first turn: no second title request.
    app.send("And for the basil?");
    app.wait_until("second reply saved", |a| assistant_replies(a, &chat_id) == 2 && a.state().turns.live.is_empty());
    let later_title_requests = app
        .provider
        .requests()
        .into_iter()
        .filter(|r| aiden_json::to_string(&r.body).contains(CHAT_TITLE_SYSTEM_PROMPT))
        .count();
    assert_eq!(later_title_requests, 1, "only the first turn requests a title");
    assert_eq!(chat_title(&app, &chat_id).as_deref(), Some(MODEL_TITLE));
}

/// rust-only (`if (started) startTitle(...)`, chat-generation-start.ts:20-28): a first turn that is
/// stopped while its connector is still being reached never began, so it asks no model for a title.
#[test]
fn a_first_turn_stopped_while_it_was_starting_asks_for_no_title() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_chat_titles());
    app.finish_lm_studio_onboarding();
    crate::mcp_turn::add_silent_server(&app);

    app.send(PROMPT);
    app.wait_until("the turn to be starting", |a| a.button("Stop generating").is_some());
    let asked = |a: &AppHarness| a.provider.requests().iter().any(|request| request.url == "/v1/chat/completions");
    assert!(!app.try_wait_until(500, &asked), "the turn waits for its connector");
    app.click_button("Stop generating");
    app.wait_until("the turn to end", |a| a.state().turns.live.is_empty() && a.button("Stop generating").is_none());
    assert!(!app.try_wait_until(1_000, &asked), "nothing is asked for a turn that never began");
}
