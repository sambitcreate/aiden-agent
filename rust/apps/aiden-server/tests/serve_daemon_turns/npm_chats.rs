//! port-of: packages/cli/tests/daemon-turns.test.mjs
//!
//! Chats main's `aiden serve` (npm) made go on here. `tests/fixtures/npm-serve-chats` holds the
//! journals and chats main's own code wrote, and the request main sent next for each
//! (`generate.mjs` there makes them).

use std::path::PathBuf;
use std::sync::Arc;

use aiden_json::{Value, json};
use aiden_server::daemon_turns::{DaemonBotRuntime, create_daemon_chat};

mod files;

use super::support::{BeginTurnOpts, DaemonFixture, FixtureOptions, begin_turn};

fn fixture_file(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/npm-serve-chats").join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn fixture_json(name: &str) -> Value {
    aiden_json::parse(&fixture_file(name)).unwrap()
}

fn field<'v>(value: &'v Value, key: &str) -> &'v str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The profile main left behind: two models, and `chat` with its journal.
async fn profile_with(chat: &str) -> DaemonFixture {
    profile_of(chat, None).await
}

/// [`profile_with`], where the chat is one `bot` had before Bots kept one conversation.
async fn profile_of(chat: &str, bot: Option<&str>) -> DaemonFixture {
    let model_patch = Some(json!({ "reasoning": true, "input": ["text", "image"] }));
    let f = DaemonFixture::new(FixtureOptions { model_patch, ..FixtureOptions::default() }).await;
    create_daemon_chat(&f.daemon, chat, chat, &f.workspace.id, bot).unwrap();
    let stored = fixture_json(&format!("{chat}.chat.json"));
    for message in stored.get("messages").and_then(Value::as_array).into_iter().flatten() {
        f.daemon.chat_store.append_message(chat, message, aiden_chats::store::AppendMeta::default()).unwrap();
    }
    let path = f.daemon.session_path(chat);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, fixture_file(&format!("{chat}.jsonl"))).unwrap();
    f
}

/// Sends the person's next message, as main did after it wrote the fixture.
async fn go_on(f: &DaemonFixture, chat: &str, text: &str, stream: &str) {
    go_on_for(f, chat, text, stream, None).await;
}

async fn go_on_for(f: &DaemonFixture, chat: &str, text: &str, stream: &str, bot_audience_id: Option<String>) {
    let opts = BeginTurnOpts {
        bot_audience_id,
        stream_id: Some(stream.to_owned()),
        text: text.to_owned(),
        create: false,
        ..BeginTurnOpts::default()
    };
    let turn = begin_turn(&f.daemon, &f.workspace, &f.provider_id, chat, opts).await.unwrap();
    assert!(turn.started);
    f.daemon.wait_for_chat_idle(chat).await;
}

/// A request's conversation: a lone text part and a plain string are the same content.
fn conversation(messages: &Value) -> Vec<Value> {
    let messages = messages.as_array().cloned().unwrap_or_default();
    let said = messages.into_iter().filter(|message| !matches!(field(message, "role"), "system" | "developer"));
    said.map(|mut message| {
        let plain = match message.get("content").and_then(Value::as_array).map(Vec::as_slice) {
            Some([part]) if field(part, "type") == "text" => Some(field(part, "text").to_owned()),
            _ => None,
        };
        if let (Some(text), Value::Object(fields)) = (plain, &mut message) {
            fields.insert("content", Value::from(text));
        }
        message
    })
    .collect()
}

/// main's `daemon-chats.ts:1239`: the whole branch the model saw is in the next request.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_of_the_npm_server_goes_on_with_all_the_model_saw() {
    let chats = [
        "tools",
        "failures",
        "hooked",
        "compacted",
        "compacted-twice",
        "branched",
        "forked",
        "interrupted",
        "version-1",
        "version-2",
    ];
    for chat in chats {
        let f = profile_with(chat).await;
        let next = fixture_json(&format!("{chat}.next.json"));
        go_on(&f, chat, field(&next, "text"), "stream-next").await;
        let sent = f.server.request_bodies();
        let stored = f.daemon.chat_store.get(chat).unwrap();
        assert_eq!(sent.len(), 1, "{chat}: {stored:?}");
        let (sent, expected) = (sent[0].get("messages").unwrap(), next.get("messages").unwrap());
        pretty_assertions::assert_eq!(conversation(sent), conversation(expected), "{chat}");
        assert_eq!(
            field(&f.server.request_bodies()[0], "reasoning_effort"),
            field(&next, "reasoningEffort"),
            "{chat}: the chat's thinking level"
        );
        f.daemon.stop().await;
    }
}

/// An old chat of a Bot has the same journal (`daemon-chats.ts:357`), and goes on the same way.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_old_bot_chat_of_the_npm_server_goes_on_too() {
    let f = profile_of("tools", Some("bot")).await;
    let folder = f.dir.clone();
    f.daemon.set_bots(DaemonBotRuntime {
        managed_workspace_id: "bot-workspace".to_owned(),
        instructions: Arc::new(|_| Box::pin(async { Ok("Be brief.".to_owned()) })),
        working_directory: Arc::new(move |_| Box::pin(std::future::ready(Ok(folder.clone())))),
        tools: Vec::new(),
        revalidate_before_effect: Arc::new(|_| Box::pin(async { Ok(()) })),
    });
    let next = fixture_json("tools.next.json");
    go_on_for(&f, "tools", field(&next, "text"), "stream-next", Some("audience".to_owned())).await;
    let sent = f.server.request_bodies();
    assert_eq!(sent.len(), 1, "{:?}", f.daemon.chat_store.get("tools").unwrap());
    assert_eq!(conversation(sent[0].get("messages").unwrap()), conversation(next.get("messages").unwrap()));
    f.daemon.stop().await;
}
