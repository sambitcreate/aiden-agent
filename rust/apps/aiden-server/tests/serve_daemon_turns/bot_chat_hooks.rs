//! The person's hooks around the tools of a Bot chat that is not durable.

use std::sync::{Arc, Mutex};

use aiden_hooks::{HookOrigin, HookProposalInput, HookScope, HookService, HookServiceDeps};
use aiden_json::json;
use aiden_server::daemon_turns::{DaemonBotTurn, DaemonCustomTool};

use super::bot_fixtures::{admitting, brief_bot, plain_tool};
use super::support::{BeginTurnOpts, DaemonFixture, FixtureOptions, begin_turn, call_tool, call_tools, reply};

/// rust-only: a legacy Bot chat runs the person's global hooks and that Bot's own around its tools, in
/// the Bot's folder. A hook that asks blocks, as nobody can answer there, and one that ends the turn
/// ends it after the call (daemon-chats.ts:599-632, 1043-1066, 1145-1172)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_legacy_bot_chats_tools_run_the_persons_and_the_bots_hooks() {
    let f = DaemonFixture::new(FixtureOptions::default()).await;
    let ran: Arc<Mutex<Vec<String>>> = Arc::default();
    let tool = |name: &str| {
        let (ran, told) = (Arc::clone(&ran), name.to_owned());
        DaemonCustomTool {
            execute: Arc::new(move |_, _, _| {
                ran.lock().unwrap().push(told.clone());
                Box::pin(async { Ok("probed".to_owned()) })
            }),
            ..plain_tool(name)
        }
    };
    let folder = f.dir.join("home");
    // The person's own instructions are not for a Bot (daemon-chats.ts, agentsInstructions).
    std::fs::write(f.dir.join("AGENTS.md"), "Global rule: for the person only.").unwrap();
    // What they add to every system prompt is (daemon-chats.ts, DefaultResourceLoader).
    std::fs::write(f.dir.join("APPEND_SYSTEM.md"), "Never swear.").unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    f.daemon.set_bots(admitting(DaemonBotTurn {
        working_directory: folder.clone(),
        ..brief_bot(["probe", "other", "last"].map(tool).into())
    }));
    let service = Arc::new(HookService::new(HookServiceDeps::new(f.dir.join("hooks"), f.dir.clone())));
    let bot = |id: &str| HookScope::Bot { bot_id: id.to_owned() };
    let ask = r#"echo '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"ask","permissionDecisionReason":"look first"}}'"#;
    let ends = r#"echo '{"continue":false,"stopReason":"enough"}'"#;
    for (scope, event, matcher, command) in [
        (HookScope::Global, "PreToolUse", "probe", ask),
        (bot("bot"), "PostToolUse", "other", "touch here; echo 'reviewed' >&2; exit 2"),
        (bot("another"), "PreToolUse", "other", "exit 2"),
        (bot("bot"), "PreToolUse", "last", ends),
    ] {
        let saved = service.save_hook(HookProposalInput {
            scope,
            event: event.to_owned(),
            matcher: Some(matcher.to_owned()),
            handler: Some(serde_json::json!({ "type": "command", "command": command })),
            name: None,
            existing_id: None,
            delete: false,
            origin: HookOrigin::Owner,
        });
        assert!(saved.await.unwrap().is_some());
    }
    f.daemon.set_hook_service(service);
    f.server.push_step(call_tools(vec![("probe".to_owned(), json!({})), ("other".to_owned(), json!({}))]));
    f.server.push_step(call_tool("last", json!({})));
    f.server.push_step(reply("Never asked"));
    let opts = BeginTurnOpts { bot_audience_id: Some("audience".to_owned()), ..BeginTurnOpts::default() };
    let _ = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "bot-hooks", opts).await.unwrap();
    f.daemon.wait_for_chat_idle("bot-hooks").await;
    assert_eq!(*ran.lock().unwrap(), ["other", "last"], "the blocked call did not run");
    assert_eq!(f.server.request_count(), 2, "the hook ended the turn");
    assert!(folder.join("here").exists());
    let asked = format!("{:?}", f.server.request_bodies());
    assert!(asked.contains("Never swear."), "{asked}");
    assert!(asked.contains("Be brief.") && !asked.contains("Global rule"), "{asked}");
    for told in ["look first", "No one is here to approve it on this turn.", "reviewed"] {
        assert!(asked.contains(told), "{told}: {asked}");
    }
    f.daemon.stop().await;
}
