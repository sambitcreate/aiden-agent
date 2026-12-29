//! The phone turn's head system message is the TS workspace prompt
//! (`assembleWorkspacePromptWithMemory`): it names the chat's workspace folder and the ask
//! approval mode, and never the fixed placeholder sentence.

use aiden_fake_provider::{E2E_MODEL_ID, FakeProvider};
use aiden_json::{Value, json};

use crate::revocation::pair_device;
use crate::support::{Profile, Served, WORKSPACE_ID, text};

const API: &str = "/api/aiden/v1";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_turn_sends_the_assembled_workspace_prompt() {
    let mut served = Served::start().await;
    let (_device, credential) = pair_device(&served, "Prompt iPhone").await;
    let created = served
        .client
        .post(&format!("{API}/chats"), &credential, "prompt-chat-create-0001", &json!({"workspaceId": WORKSPACE_ID}))
        .await;
    assert_eq!(created.status, 201);
    let chat_id = text(&created.json(), "id");

    let reply = served.provider.enqueue_streamed_reply("Which folder?").unwrap();
    reply.push("This one.");
    reply.finish(false);
    let turn = served
        .client
        .post(
            &format!("{API}/chats/{chat_id}/turns"),
            &credential,
            "prompt-turn-start-00001",
            &json!({"text": "Which folder?"}),
        )
        .await;
    assert_eq!(turn.status, 202, "{}", String::from_utf8_lossy(&turn.decoded()));
    let stream_id = text(&turn.json(), "streamId");
    let (status, body) = served
        .client
        .sse_until(&format!("{API}/streams/{stream_id}/events"), &credential, |t| {
            t.contains("\"type\":\"done\"") || t.contains("\"type\":\"error\"")
        })
        .await;
    assert_eq!(status, 200);
    assert!(body.contains("\"type\":\"done\""), "{body}");

    let completion = served
        .provider
        .requests()
        .into_iter()
        .rev()
        .find(|r| r.method == "POST" && r.url.contains("chat/completions"))
        .expect("a completion request");
    let messages = completion.body.get("messages").and_then(Value::as_array).expect("messages");
    let system = messages.first().expect("head message");
    assert_eq!(system.get("role").and_then(Value::as_str), Some("system"));
    let content = system.get("content").and_then(Value::as_str).expect("system text");
    let folder = served.profile.workspace.to_string_lossy().into_owned();
    assert!(content.contains(&folder), "the prompt names the workspace folder: {content}");
    assert!(
        !content.contains("You are Aiden, a helpful assistant on the person's computer."),
        "the fixed v0.1 sentence is gone"
    );
    served.stop().await;
}

/// Runs one phone turn and waits for its terminal event.
async fn run_turn(served: &mut Served, credential: &str, chat_id: &str, prompt: &str, idempotency: &str) -> String {
    let reply = served.provider.enqueue_streamed_reply(prompt).unwrap();
    reply.push(&format!("Answer to {prompt}"));
    reply.finish(false);
    let turn = served
        .client
        .post(&format!("{API}/chats/{chat_id}/turns"), credential, idempotency, &json!({ "text": prompt }))
        .await;
    assert_eq!(turn.status, 202, "{}", String::from_utf8_lossy(&turn.decoded()));
    let stream_id = text(&turn.json(), "streamId");
    let (status, body) = served
        .client
        .sse_until(&format!("{API}/streams/{stream_id}/events"), credential, |t| {
            t.contains("\"type\":\"done\"") || t.contains("\"type\":\"error\"")
        })
        .await;
    assert_eq!(status, 200);
    assert!(body.contains("\"type\":\"done\""), "{body}");
    stream_id
}

/// The completion whose latest visible user text is `prompt` (the head the phone turn sent).
fn completion_for(served: &Served, prompt: &str) -> Value {
    served
        .provider
        .requests()
        .into_iter()
        .filter(|request| request.method == "POST" && request.url.contains("chat/completions"))
        .filter(|request| {
            let texts: Vec<String> = request
                .body
                .get("messages")
                .and_then(Value::as_array)
                .map(|messages| {
                    messages
                        .iter()
                        .filter(|message| message.get("role").and_then(Value::as_str) == Some("user"))
                        .map(|message| text_of(message.get("content")))
                        .collect()
                })
                .unwrap_or_default();
            texts.iter().rev().find(|text| !text.starts_with("<state_update>") && !text.starts_with("<turn_note>"))
                == Some(&prompt.to_owned())
        })
        .map(|request| request.body)
        .next_back()
        .unwrap_or_else(|| panic!("a completion for {prompt:?}"))
}

/// A message's text, as either a string or `[{type:"text",text}]` parts.
fn text_of(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.to_string(),
        Some(Value::Array(parts)) => {
            parts.iter().map(|part| part.get("text").and_then(Value::as_str).unwrap_or("")).collect()
        }
        _ => String::new(),
    }
}

fn head_of(body: &Value) -> String {
    let messages = body.get("messages").and_then(Value::as_array).expect("messages");
    let head = messages.first().expect("head");
    assert_eq!(head.get("role").and_then(Value::as_str), Some("system"));
    text_of(head.get("content"))
}

/// `main/services/chat-frozen-state.ts` over `aiden serve`: a memory write between turns must not
/// rewrite the head; the fact reaches the phone's model as an `<state_update>` after the next prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_memory_write_between_turns_keeps_the_head_and_sends_a_state_update() {
    let mut served = Served::start().await;
    let (_device, credential) = pair_device(&served, "Frozen head iPhone").await;
    let created = served
        .client
        .post(&format!("{API}/chats"), &credential, "frozen-chat-create-0001", &json!({"workspaceId": WORKSPACE_ID}))
        .await;
    assert_eq!(created.status, 201);
    let chat_id = text(&created.json(), "id");

    let _first = run_turn(&mut served, &credential, &chat_id, "First question.", "frozen-turn-0000000001").await;
    let first = completion_for(&served, "First question.");
    let head = head_of(&first);
    assert!(!head.contains("release branch"), "the first head was built before the fact: {head}");

    // The person approves an always-on fact between turns (the memory store the prompt reads).
    const FACT: &str = "The release branch is called stable.";
    let clock = std::sync::Arc::new(aiden_core::SystemClock::new());
    let store = aiden_memory::MemoryStore::new(served.profile.config_dir.join("memory"), clock);
    let scope = aiden_server::runtime::shared_workspace_scope_id(&served.profile.workspace);
    store
        .put(aiden_memory::MemoryFactInput {
            id: Some("frozen-fact-1".to_owned()),
            scope: aiden_memory::MemoryScope::workspace(scope),
            text: FACT.to_owned(),
            provenance: aiden_memory::MemoryProvenance::UserEdit { source_id: "frozen-test".to_owned() },
            confidence: Some(1.0),
            expires_at: None,
            supersedes_id: None,
            always_on: true,
        })
        .expect("the fact is stored");

    let _second = run_turn(&mut served, &credential, &chat_id, "Second question.", "frozen-turn-0000000002").await;
    let second = completion_for(&served, "Second question.");
    assert_eq!(head_of(&second), head, "a memory write must not rewrite the head");
    let messages = second.get("messages").and_then(Value::as_array).expect("messages");
    let prompt_at = messages
        .iter()
        .position(|message| {
            message.get("role").and_then(Value::as_str) == Some("user")
                && text_of(message.get("content")) == "Second question."
        })
        .expect("the second prompt");
    let update = messages
        .iter()
        .skip(prompt_at + 1)
        .map(|message| text_of(message.get("content")))
        .find(|text| text.contains("<state_update>"))
        .unwrap_or_else(|| panic!("a state update after the second prompt: {second:?}"));
    assert!(update.contains("Added facts:"), "{update}");
    assert!(update.contains(FACT), "{update}");

    served.stop().await;
}

/// `applyCustomModelToolPolicy` (`main/services/custom-model-options.ts`): a model whose Tool calling is off gets
/// no tools from the server either, and its prompt speaks of none.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_model_with_tool_calling_off_gets_no_tools() {
    let mut served = Served::start().await;
    let (_device, credential) = pair_device(&served, "Tools iPhone").await;
    let created = served
        .client
        .post(&format!("{API}/chats"), &credential, "tools-chat-create-0001", &json!({"workspaceId": WORKSPACE_ID}))
        .await;
    let chat_id = text(&created.json(), "id");
    run_turn(&mut served, &credential, &chat_id, "With tools", "tools-turn-start-00001").await;
    let with = completion_for(&served, "With tools");
    let tools = |body: &Value| body.get("tools").and_then(Value::as_array).map_or(0, <[Value]>::len);
    assert!(tools(&with) > 0, "{with:?}");
    served.stop().await;

    let provider = FakeProvider::start().unwrap();
    let profile = Profile::new(&provider.base_url());
    let path = profile.config_dir.join("config.json");
    let mut config = aiden_json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config.as_object_mut().unwrap().get_mut("providers").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .insert("modelMetadata", json!({ E2E_MODEL_ID: { "overrides": { "toolCall": false } } }));
    std::fs::write(&path, aiden_json::to_string(&config)).unwrap();
    let mut served = Served::start_with(provider, profile, true).await;
    let (_device, credential) = pair_device(&served, "No tools iPhone").await;
    let created = served
        .client
        .post(&format!("{API}/chats"), &credential, "tools-chat-create-0002", &json!({"workspaceId": WORKSPACE_ID}))
        .await;
    let chat_id = text(&created.json(), "id");
    run_turn(&mut served, &credential, &chat_id, "Without tools", "tools-turn-start-00002").await;
    let without = completion_for(&served, "Without tools");
    assert_eq!(tools(&without), 0, "{without:?}");
    let head = head_of(&without);
    for name in ["read_file", "run_command", "web_search", "<available_skills>"] {
        assert!(!head.contains(name), "the prompt still speaks of {name}: {head}");
    }
    served.stop().await;
}
