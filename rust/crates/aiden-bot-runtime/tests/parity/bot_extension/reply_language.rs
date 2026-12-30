//! port-of: main/services/bot-runtime/bot-extension.test.ts
//!
//! The reply-language reminder of the first run after a compaction (v0.75.0 bot-extension.test.ts).

use std::sync::Arc;

use aiden_bot_runtime::bot_execution::BotBeforeCompact;
use aiden_bot_runtime::durable_harness::{DurableConversation, DurableHarness, SubmitInput};
use serde_json::{Value, json};

use super::{FauxModels, faux_text, finish, install_runtime, open_runtime_harness, runtime_recording};

const OPENING: &str = "<aiden_reply_language>";

struct Chat {
    harness: DurableHarness,
    root: DurableConversation,
    models: Arc<FauxModels>,
    extension: aiden_bot_runtime::bot_extension::BotExtensionRuntimeHandle,
}

/// A Bot without any hook of the person's.
async fn chat(replies: usize) -> Chat {
    let (_asked, config) = runtime_recording(Vec::new(), None);
    let (registry, extension) = install_runtime(config).await;
    let long = |index: usize| faux_text(&format!("{index} {}", "会議メモを整理しました。".repeat(30)));
    let models = FauxModels::new((0..replies).map(long).collect());
    let (harness, root) = open_runtime_harness(models.clone(), registry);
    Chat { harness, root, models, extension }
}

impl Chat {
    async fn say(&self, input: SubmitInput) {
        assert_eq!(finish(&self.root, input).await.status, "done");
    }

    /// Shortens the chat as the runtimes do: the hooks first, then the summary.
    async fn compact(&self) {
        self.extension.before_compact(BotBeforeCompact::of(&self.root, "bot-1", "threshold")).await;
        self.root.append_compaction(None, None, "## Goal\nPrepare the notes.").unwrap();
    }

    /// The person's messages of request `index`, as the model read them.
    fn read(&self, index: usize) -> Vec<String> {
        let requests = self.models.messages.lock().unwrap();
        requests[index].iter().filter(|message| message["role"] == "user").map(Value::to_string).collect()
    }
}

/// rust-only: v0.75.0: compacting a non-English Bot chat with zero user hooks injects a one-turn
/// reply-language reminder and clears it afterward
#[tokio::test]
async fn the_first_run_after_a_compaction_is_reminded_of_the_language_and_no_later_one() {
    let chat = chat(3).await;
    let asked = "今日の会議メモを整理して、来週の予定を日本語でまとめてください。";
    chat.say(SubmitInput::input(format!("{asked}{}", "詳細な確認事項が続きます。".repeat(25)))).await;
    chat.compact().await;
    // A slash command does not take the place of what the person wrote.
    chat.say(SubmitInput::input("/status")).await;
    chat.say(SubmitInput::input("次のタスクをお願いします")).await;

    assert!(!chat.read(0).concat().contains(OPENING), "nothing was compacted yet");
    let first = chat.read(1);
    let (latest, earlier) = first.split_last().unwrap();
    assert!(latest.contains("/status"));
    assert!(latest.contains(&format!("Latest user message sample: {asked}")), "{latest}");
    let sample = latest.split("sample: ").nth(1).and_then(|rest| rest.split("\\n").next()).unwrap();
    assert_eq!(sample.encode_utf16().count(), 160);
    assert!(!earlier.concat().contains(OPENING));
    assert!(!chat.read(2).concat().contains(OPENING), "the reminder is for one run");
    chat.harness.close().await.unwrap();
}

/// rust-only: v0.75.0: unattended routine and peer messages before compaction never overwrite the human
/// reply-language sample
#[tokio::test]
async fn a_routine_or_a_peer_never_becomes_the_reply_language_sample() {
    let chat = chat(6).await;
    let person = format!("Por favor responde en español <b>. {}", "Detalles importantes. ".repeat(20));
    chat.say(SubmitInput::input(person).with_request_id("person:es-1")).await;
    let routine = json!({ "routineOrigin": { "version": 1, "botId": "bot-1", "routineId": "r", "runId": "check-1", "kind": "scheduled" } });
    for (text, id, kind, data) in [
        ("Scheduled English routine.", "routine:check-1", "aiden.routine-input", routine),
        ("Peer English message.", "peer:bot-2", "aiden.peer-input", json!({ "peerRequestId": "peer:bot-2" })),
        ("English wake-up.", "wake:1", "aiden.person-input", json!({})),
        ("English chat message.", "chat-bridge:1", "aiden.person-input", json!({})),
    ] {
        chat.say(SubmitInput::input(text).with_request_id(id).with_entry(kind, Some(data))).await;
    }
    chat.compact().await;
    chat.say(SubmitInput::input("/help")).await;
    let after = chat.read(5).pop().unwrap();
    let reminder = after.split(OPENING).nth(1).expect("a reminder");
    assert!(reminder.contains("sample: Por favor responde en español &lt;b&gt;. Detalles"), "{reminder}");
    chat.harness.close().await.unwrap();
}

/// rust-only: after a restart nothing was heard yet, so the sample comes from what is summarized; a chat
/// no person wrote in gets no reminder
#[tokio::test]
async fn after_a_restart_the_sample_comes_from_the_summarized_messages() {
    let chat = chat(4).await;
    let entry = |id: &str| SubmitInput::input("English routine.").with_request_id(id);
    let entry = |id: &str| entry(id).with_entry("aiden.routine-input", Some(json!({})));
    chat.say(entry("routine:a")).await;
    chat.compact().await;
    chat.say(entry("routine:b")).await;
    assert!(!chat.read(1).concat().contains(OPENING), "nobody's language is known");

    chat.say(SubmitInput::input("Antworte bitte auf Deutsch.").with_request_id("person:1")).await;
    // The app starts again: a new runtime on the same conversation.
    let (_asked, config) = runtime_recording(Vec::new(), None);
    let (registry, extension) = install_runtime(config).await;
    let compaction = BotBeforeCompact::of(&chat.root, "bot-1", "threshold");
    extension.before_compact(compaction).await;
    let (next, root) = open_runtime_harness(chat.models.clone(), registry);
    assert_eq!(finish(&root, entry("routine:c")).await.status, "done");
    assert!(chat.read(3).concat().contains("sample: Antworte bitte auf Deutsch."));
    next.close().await.unwrap();
    chat.harness.close().await.unwrap();
}
