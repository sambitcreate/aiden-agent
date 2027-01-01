//! A command that did not get to finish keeps what it had printed (`tool-adapter.ts:189-222`, and Pi's
//! `fromSlot` for the result).

use std::path::PathBuf;

use aiden_bot_runtime::durable_harness::{EntryRecord, EntryScanOrder, TOOL_INTERRUPTED, TOOL_RESULT_ENTRY_KIND};
use aiden_bot_runtime::tool_adapter::adapt_bot_tool_candidate;
use aiden_bot_runtime::tools::command_output::BotCommandOutput;
use aiden_core::SystemClock;
use aiden_tools::coding::{CodingToolsOptions, build_coding_tools};

use super::*;
use crate::support::{faux_call, faux_tool_use};

/// Prints two lines and half a third, and would then run for a minute.
const COMMAND: &str = "printf 'one of %s\\n' three; echo 'OPENAI_API_KEY=sk-proj-abcdefghijklmnopqrstuvwx'; \
                       printf 'half a line'; touch printed; sleep 60";

fn host_with_a_shell(profile: &Path, folder: PathBuf, models: Arc<FauxModels>) -> BotHarnessHost {
    let models: Arc<dyn DurableModelProvider> = models;
    let created = create_bot_harness_host(BotHarnessHostOptions {
        profile_dir: profile.to_path_buf(),
        build_registry: Arc::new(move |_| {
            let printed = BotCommandOutput::default();
            let env = vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())];
            let mut options = CodingToolsOptions::new(env, Arc::new(SystemClock::default()));
            options.on_command_output = Some(printed.observer());
            let shell = build_coding_tools(&folder, options).into_iter().find(|tool| tool.name == "run_command");
            let registry = DurableRegistry::new();
            registry.install(DurableExtension {
                name: "shell".to_owned(),
                tools: vec![adapt_bot_tool_candidate(&printed.candidate(shell.unwrap()), ToolReplay::Unsafe)],
            });
            registry
        }),
        models: Arc::new(move |_| Arc::clone(&models)),
        idle_close_ms: None,
        max_retries: None,
        now: None,
        on_report: None,
    });
    match created.unwrap() {
        BotHarnessHostCreateResult::Host(host) => host,
        BotHarnessHostCreateResult::Unavailable { .. } => panic!("profile lock should be free"),
    }
}

fn runs_the_command() -> AssistantMessage {
    let args = serde_json::json!({ "command": COMMAND, "description": "Prints" });
    faux_tool_use(vec![faux_call("call-shell", "run_command", args)])
}

/// The one saved result, as its texts.
fn result(entries: &[EntryRecord]) -> Vec<String> {
    let of: Vec<_> = entries.iter().filter(|entry| entry.kind == TOOL_RESULT_ENTRY_KIND).collect();
    assert_eq!(of.len(), 1, "{entries:?}");
    let content = of[0].model[0]["content"].as_array().unwrap();
    content.iter().map(|part| part["text"].as_str().unwrap().to_owned()).collect()
}

/// rust-only: Stop ends a command, and the Bot still sees what it had printed, with its secrets masked
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_command_keeps_what_it_had_printed() {
    let (profile, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let host = host_with_a_shell(profile.path(), folder.path().to_owned(), FauxModels::new(vec![runs_the_command()]));
    let conversation = host.open("bot-shell").await.unwrap().conversation;
    conversation.configure(faux_ref()).unwrap();
    let sent = conversation.submit(SubmitInput::input("go")).await.unwrap();
    wait_for("the command", async || folder.path().join("printed").exists()).await;
    conversation.abort().await.unwrap();
    assert_eq!(sent.wait().await.unwrap().status, "unanswered");

    let entries = conversation.entries(EntryScanOrder::Ascending, 100, None).unwrap().items;
    let printed = "one of three\nOPENAI_API_KEY=[REDACTED]\nhalf a line";
    assert_eq!(result(&entries), [printed, TOOL_INTERRUPTED]);
    host.shutdown().await.unwrap();
}

/// rust-only: so it is when the app dies under a command: what was printed until then was saved
#[tokio::test(flavor = "multi_thread")]
async fn a_command_the_app_died_under_keeps_what_it_had_printed() {
    let (profile, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let host = host_with_a_shell(profile.path(), folder.path().to_owned(), FauxModels::new(vec![runs_the_command()]));
    let conversation = host.open("bot-shell").await.unwrap().conversation;
    conversation.configure(faux_ref()).unwrap();
    let sent = conversation.submit(SubmitInput::input("go")).await.unwrap();
    wait_for("the command", async || folder.path().join("printed").exists()).await;

    // What a crash leaves is what is on disk at one moment.
    let (crashed, saved) = (tempfile::tempdir().unwrap(), profile.path().join("bots/bot-shell"));
    let copy = crashed.path().join("bots/bot-shell");
    std::fs::create_dir_all(&copy).unwrap();
    wait_for("what it printed to be saved", async || {
        let mut on_disk = Vec::new();
        for name in [BOT_SESSION_FILE.to_owned(), format!("{BOT_SESSION_FILE}-wal")] {
            let bytes = std::fs::read(saved.join(&name)).unwrap_or_default();
            std::fs::write(copy.join(&name), &bytes).unwrap();
            on_disk.extend(bytes);
        }
        String::from_utf8_lossy(&on_disk).contains("one of three")
    })
    .await;
    host.shutdown().await.unwrap();

    let after = host_with_a_shell(crashed.path(), folder.path().to_owned(), FauxModels::new(vec![faux_text("Seen.")]));
    let reopened = after.open("bot-shell").await.unwrap().conversation;
    let resumed = reopened.resume(sent.record.id).await.unwrap().expect("the turn waits for the person");
    assert_eq!(resumed.wait().await.unwrap().status, "done");
    let entries = reopened.entries(EntryScanOrder::Ascending, 100, None).unwrap().items;
    let texts = result(&entries);
    assert!(texts[0].starts_with("one of three\n"), "{texts:?}");
    assert_eq!(texts[1], TOOL_INTERRUPTED);
    after.shutdown().await.unwrap();
}
