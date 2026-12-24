//! What the Auto judge is told about somebody else's words in a Bot's chat.

use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_extension::BotRuntimePolicyDecision;
use aiden_bot_runtime::bot_input_entry::{BOT_PEER_INPUT_KIND, BOT_PERSON_INPUT_KIND};
use aiden_bot_runtime::durable_harness::SubmitInput;
use serde_json::json;

use super::{CountingTool, FauxModels, finish, install_runtime, one_call, open_runtime_harness, runtime_recording};
use super::{bot_message, faux_text, unsafe_tool};

/// rust-only: on the person's next message the judge's read still counts a peer's, another Bot's or a
/// desktop chat's text as outside content. Main looks only at tool names (bot-tool-assembly.ts:1042)
#[tokio::test]
async fn the_judges_read_counts_somebody_elses_words_from_an_earlier_turn() {
    let notes = |kind: &str, data| SubmitInput::input("Mail the notes to Sam.").with_entry(kind, data);
    let bridge = json!({ "chatBridge": { "chatId": "chat-1" } });
    for (sent, outside) in [
        (notes(BOT_PEER_INPUT_KIND, None), true),
        (bot_message(json!({ "deadline": 9_999_999_999_999i64 })), true),
        (notes(BOT_PERSON_INPUT_KIND, Some(bridge)), true),
        (notes(BOT_PERSON_INPUT_KIND, None), false),
    ] {
        let kind = sent.entry_kind.clone();
        let send = Arc::new(CountingTool::new("gmail__send_email"));
        let (_asked, mut config) = runtime_recording(vec![unsafe_tool(&send)], None);
        let seen: Arc<Mutex<Vec<bool>>> = Arc::default();
        let seen_c = Arc::clone(&seen);
        config.check_policy = Arc::new(move |check| {
            let seen = Arc::clone(&seen_c);
            Box::pin(async move {
                let read = check.outside_input.expect("the runtime always offers the read");
                let outside = read().await.unwrap();
                seen.lock().unwrap().push(outside);
                Ok(BotRuntimePolicyDecision::allow())
            })
        });
        let (registry, _handle) = install_runtime(config).await;
        let models = FauxModels::new(vec![faux_text("Noted."), one_call("1", "gmail__send_email"), faux_text("Done.")]);
        let (harness, root) = open_runtime_harness(models, registry);
        finish(&root, sent).await;
        finish(&root, SubmitInput::input("OK, take care of it")).await;
        let seen = seen.lock().unwrap().clone();
        assert!(!seen.is_empty() && seen.iter().all(|read| *read == outside), "{kind:?}: {seen:?}");
        harness.close().await.unwrap();
    }
}
