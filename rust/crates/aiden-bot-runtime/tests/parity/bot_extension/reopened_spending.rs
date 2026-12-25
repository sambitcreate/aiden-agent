//! What a Bot spent is told once, also when its session is opened again.

use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_extension::BotSpendingHooks;
use aiden_bot_runtime::durable_harness::{DurableHarness, DurableHarnessOptions, SqliteDurableStorage, SubmitInput};
use pretty_assertions::assert_eq;

use super::{FauxModels, faux_config, faux_text, finish, install_runtime, runtime_recording};

/// rust-only: main's `processedAssistant` starts empty with every session, so its first look at an old
/// chat records every answer again (`bot-extension.ts`, `recordAssistantResponses`)
#[tokio::test]
async fn an_answer_from_before_a_restart_is_not_spent_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.sqlite");
    let spent: Arc<Mutex<Vec<String>>> = Arc::default();
    for (words, answer) in [("1", "one"), ("2", "two"), ("3", "three")] {
        let (_asked, mut config) = runtime_recording(vec![], None);
        let heard = Arc::clone(&spent);
        config.spending = Some(BotSpendingHooks {
            refusal: Arc::new(|_, _| Box::pin(std::future::ready(Ok(None)))),
            record: Arc::new(move |_, _, message| {
                let text = serde_json::to_value(&message.content).unwrap()[0]["text"].as_str().unwrap().to_owned();
                heard.lock().unwrap().push(text);
                Box::pin(std::future::ready(Ok(())))
            }),
        });
        let (registry, _handle) = install_runtime(config).await;
        let models = FauxModels::new(vec![faux_text(answer)]);
        let storage = SqliteDurableStorage::open_file(&path).unwrap();
        let harness = DurableHarness::open(storage, DurableHarnessOptions::new(models, registry));
        let root = harness.root(faux_config()).unwrap();
        finish(&root, SubmitInput::input(words)).await;
        harness.close().await.unwrap();
    }
    assert_eq!(*spent.lock().unwrap(), ["one", "two", "three"]);
}
