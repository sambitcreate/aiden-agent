//! The person's `SYSTEM.md` and `APPEND_SYSTEM.md` in the agent folder, in what the provider is sent.

use aiden_json::Value;
use aiden_server::daemon_turns::{ScheduledInferenceTask, run_scheduled_inference, workspace_command};

use super::support::{BeginTurnOpts, SeparatedFixture, begin_turn, reply};

/// The system prompt of the last request.
fn last_system_prompt(f: &SeparatedFixture) -> String {
    let bodies = f.server.request_bodies();
    let messages = bodies.last().and_then(|body| body.get("messages")).and_then(Value::as_array).unwrap();
    let first = &messages[0];
    assert!(matches!(first.get("role").and_then(Value::as_str), Some("system" | "developer")), "{first:?}");
    first.get("content").and_then(Value::as_str).unwrap().to_owned()
}

async fn ask_in_chat(f: &SeparatedFixture, chat: &str) -> String {
    let workspace = workspace_command(&f.agent_dir, &["add", &f.ws_dir.to_string_lossy()]).unwrap();
    f.server.push_step(reply("Done"));
    let turn = begin_turn(&f.daemon, &workspace, &f.provider_id, chat, BeginTurnOpts::default()).await.unwrap();
    f.daemon.wait_for_chat_idle(chat).await;
    assert_eq!(turn.owner.of("chat:done").len(), 1);
    last_system_prompt(f)
}

async fn run_task(f: &SeparatedFixture) -> String {
    let task = ScheduledInferenceTask {
        id: "own-prompt".to_owned(),
        prompt: "Summarize status".to_owned(),
        provider_id: f.provider_id.clone(),
        model: "test".to_owned(),
        ..ScheduledInferenceTask::default()
    };
    f.server.push_step(reply("Done"));
    assert_eq!(run_scheduled_inference(&f.agent_dir, &f.ws_dir, &task).await.unwrap(), "Done");
    last_system_prompt(f)
}

/// rust-only: a chat and a scheduled task both start with the person's `SYSTEM.md` in place of Aiden's own
/// start, followed by `APPEND_SYSTEM.md` and then `AGENTS.md`. The same files in a workspace are not read
/// (Pi's `DefaultResourceLoader` in daemon-chats.ts:1200 and scheduled-inference.ts:180)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_persons_system_prompt_files_reach_chats_and_scheduled_tasks() {
    let f = SeparatedFixture::new(false, None);
    std::fs::write(f.agent_dir.join("AGENTS.md"), "Global rule: verify edge cases.").unwrap();
    std::fs::write(f.agent_dir.join("APPEND_SYSTEM.md"), "Never send mail without asking.").unwrap();
    for name in ["SYSTEM.md", "APPEND_SYSTEM.md"] {
        std::fs::create_dir_all(f.ws_dir.join(".aiden")).unwrap();
        std::fs::write(f.ws_dir.join(".aiden").join(name), "From the folder.").unwrap();
        std::fs::write(f.ws_dir.join(name), "From the folder.").unwrap();
    }
    let added = "\n\n<addendum>\nNever send mail without asking.\n</addendum>\n\n";

    let chat = ask_in_chat(&f, "added").await;
    assert!(chat.starts_with("You are a coding assistant in Aiden.") && chat.contains(added), "{chat}");
    let task = run_task(&f).await;
    // The model and the folder stand between them, as in a chat (scheduled-inference.ts:180-210).
    let around = format!("<cwd>\n{}\n</cwd>\n\nGlobal rule", f.ws_dir.display());
    assert!(task.contains("\n\n<model>\nYou are powered by the model ") && task.contains(&around), "{task}");
    assert!(task.starts_with(&format!("You are Aiden executing a scheduled task.{added}<model>")), "{task}");

    std::fs::write(f.agent_dir.join("SYSTEM.md"), "Answer in rhymes.").unwrap();
    for prompt in [ask_in_chat(&f, "replaced").await, run_task(&f).await] {
        assert!(prompt.starts_with(&format!("Answer in rhymes.{added}")), "{prompt}");
        assert!(prompt.contains("Global rule: verify edge cases."), "{prompt}");
        assert!(!prompt.contains("From the folder."), "{prompt}");
    }
    f.daemon.stop().await;
}
