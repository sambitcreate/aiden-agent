//! How a Bot routine's turn on `aiden serve` ends, what it may use, and how it goes on after Resume
//! (`packages/cli/src/bot-durable.ts`, `main/services/scheduled-bot-routines.ts`).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bots::pause_store::BotPauseOrigin;
use aiden_schedule::service::ScheduledRunTrigger;
use aiden_schedule::types::{ScheduledRunResult, ScheduledTask, ScheduledTaskMode};
use aiden_server::daemon_turns::DaemonChats;
use aiden_server::serve_parity::state::atomic_json;
use aiden_server::serve_startup::{CliBots, CliScheduler, LegacyBotChatFence, enable_cli_durable_bots};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::serve_parity::bots_and_subagents::{mutable_http_mcp_server, open_live_bots};
use crate::serve_parity::support::{
    LoopbackServer, openai_sse_text, openai_sse_tool_call, temp_dir, write_models_json_for,
};

const TASK: &str = "r-turn";

enum Reply {
    Say(&'static str),
    Call(&'static str, Value),
    /// Answers only once the test is over.
    Hold,
}

/// A durable Bot whose model plays `replies` in order and keeps every request.
struct Host {
    dir: PathBuf,
    bots: Arc<CliBots>,
    bot_id: String,
    replies: Arc<Mutex<VecDeque<Reply>>>,
    asked: Arc<Mutex<Vec<String>>>,
    model: LoopbackServer,
}

impl Host {
    async fn open(dir: &Path) -> Self {
        let replies: Arc<Mutex<VecDeque<Reply>>> = Arc::default();
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let (script, seen) = (Arc::clone(&replies), Arc::clone(&asked));
        let model = LoopbackServer::start(move |_method, _path, _headers, body| {
            seen.lock().unwrap().push(body);
            let reply = script.lock().unwrap().pop_front();
            async move {
                let body = match reply {
                    Some(Reply::Say(text)) => openai_sse_text(text, "stop"),
                    Some(Reply::Call(name, args)) => {
                        openai_sse_tool_call(&format!("call_{}", uuid::Uuid::new_v4()), name, &args)
                    }
                    Some(Reply::Hold) => std::future::pending().await,
                    None => return (500, "text/plain".to_owned(), "no reply left".to_owned()),
                };
                (200, "text/event-stream".to_owned(), body)
            }
        })
        .await;
        write_models_json_for(dir, "cli-test", "openai-completions", &model.base_url(), "test");
        let daemon = DaemonChats::new(dir);
        let _ = enable_cli_durable_bots(dir, &daemon, &LegacyBotChatFence::new(), 500).await.unwrap();
        let bots = open_live_bots(dir, daemon).await;
        bots.acknowledge_notice(true).unwrap();
        let mut host = Self { dir: dir.to_owned(), bots, bot_id: String::new(), replies, asked, model };
        host.bot_id = host.add_bot("Ada").await;
        host
    }

    async fn add_bot(&self, name: &str) -> String {
        let bot = json!({ "name": name, "instructions": "", "providerId": "cli-test", "model": "test" });
        self.bots.create_bot(&bot).await.unwrap()["id"].as_str().unwrap().to_owned()
    }

    fn script(&self, replies: impl IntoIterator<Item = Reply>) {
        self.replies.lock().unwrap().extend(replies);
    }

    fn asked(&self) -> usize {
        self.asked.lock().unwrap().len()
    }

    async fn wait_asked(&self, count: usize) {
        let asked = async {
            while self.asked() < count {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), asked).await.expect("the model is asked");
    }

    fn task(&self) -> ScheduledTask {
        ScheduledTask {
            id: TASK.to_owned(),
            name: "Digest".to_owned(),
            mode: ScheduledTaskMode::Llm,
            cron: "0 9 * * *".to_owned(),
            timezone: "UTC".to_owned(),
            bot_id: Some(self.bot_id.clone()),
            prompt: Some("Write the digest.".to_owned()),
            approved_read_actions: Some(vec!["srv-cal:list_events".to_owned()]),
            ..ScheduledTask::default()
        }
    }

    /// The daemon's scheduler over this Bot's one routine.
    fn scheduler(&self) -> Arc<CliScheduler> {
        atomic_json(&self.dir.join("schedules.json"), &json!({ "version": 1, "tasks": [self.task()] })).unwrap();
        let scheduler = CliScheduler::open(self.dir.clone());
        scheduler.set_bot_routine_executor(self.bots.bot_routine_executor());
        scheduler
    }

    fn memory_file(&self, bot_id: &str) -> PathBuf {
        self.dir.join("bots").join(bot_id).join("memory.md")
    }

    async fn close(self) {
        self.bots.stop().await;
        self.model.close();
    }
}

/// rust-only: a routine the person pauses, stops or cancels while the model answers, or cancels while
/// it waits its turn, is recorded as that and never as done (scheduled-bot-routines.ts:566-589, 730-733)
#[tokio::test]
async fn a_routine_cut_short_is_never_recorded_as_done() {
    for how in ["pause", "stop", "cancel", "cancel while waiting"] {
        let tmp = temp_dir();
        let host = Host::open(tmp.path()).await;
        let scheduler = host.scheduler();
        host.script([Reply::Hold]);
        let waits = how == "cancel while waiting";
        if waits {
            let (bots, bot_id) = (Arc::clone(&host.bots), host.bot_id.clone());
            tokio::spawn(async move { bots.send_durable(&bot_id, "Hello", None, None).await });
            host.wait_asked(1).await;
        }
        let run = {
            let scheduler = Arc::clone(&scheduler);
            tokio::spawn(async move { scheduler.run_now(TASK, None).await })
        };
        if waits {
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(!run.is_finished(), "the fire waits for the message's turn");
        } else {
            host.wait_asked(1).await;
        }
        match how {
            "pause" => drop(host.bots.pause_bot(&host.bot_id, BotPauseOrigin::Cli).await.unwrap()),
            "stop" => drop(host.bots.command(&["stop".into(), host.bot_id.clone()]).await.unwrap()),
            _ => assert!(scheduler.cancel_running(TASK)),
        }
        let returned = tokio::time::timeout(Duration::from_secs(10), run).await.expect("the run ends").unwrap();
        returned.expect("the run is recorded");
        let runs = scheduler.store.runs(TASK, 5).await;
        assert_eq!(runs.len(), 1, "{how}: {runs:?}");
        let expected = match how {
            "pause" => (ScheduledRunResult::Skipped, None, Some("paused_by_person"), None),
            "stop" => {
                let error = "The Bot was interrupted while working on this routine.";
                (ScheduledRunResult::Error, Some(error), None, None)
            }
            _ => (ScheduledRunResult::Blocked, Some("Routine was cancelled."), None, Some(true)),
        };
        let run = &runs[0];
        let recorded = (run.result, run.error.as_deref(), run.skip_reason.as_deref(), run.cancelled);
        assert_eq!(recorded, expected, "{how}");
        assert_eq!(run.output, "", "{how}");
        assert_eq!(host.asked(), 1, "{how}: nothing else reached the model");
        host.close().await;
    }
}

/// rust-only: `aiden serve` stops only once a Bot's running turn is saved as one to resume, and takes no
/// new one (bots.ts:878-887 `stop`)
#[tokio::test]
async fn stopping_waits_until_the_running_turn_can_be_resumed() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    host.script([Reply::Hold]);
    let turn = {
        let (bots, bot_id) = (Arc::clone(&host.bots), host.bot_id.clone());
        tokio::spawn(async move { bots.send_durable(&bot_id, "Hello", None, None).await })
    };
    host.wait_asked(1).await;
    tokio::time::timeout(Duration::from_secs(5), host.bots.stop()).await.expect("the turn ends");
    let session = host.bots.durable_session_snapshot(&host.bot_id).await.unwrap();
    assert_eq!((session["status"].as_str(), session["runningText"].as_str()), (Some("interrupted"), Some("Hello")));
    let refused = host.bots.resume_durable(&host.bot_id, None).await.unwrap_err();
    assert_eq!(refused, "Aiden is stopping.");
    assert_eq!(turn.await.unwrap().unwrap()["status"], "interrupted");
    host.close().await;
}

/// rust-only: a routine's turn and a turn another Bot's message started can't rewrite the Bot's memory
/// or start subagents, and the message's turn can't recall either; the person's own turn can save
/// (bot-durable.ts:659, bot-memory/tool.ts:251-280, bot-tool-policy.ts:179-191)
#[tokio::test]
async fn a_turn_nobody_started_cannot_rewrite_the_bots_memory() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let write = |content: &str| Reply::Call("bot_memory", json!({ "action": "write", "content": content }));
    let subagent = || Reply::Call("subagents", json!({ "prompt": "Look around." }));
    let recall = || Reply::Call("bot_recall", json!({ "query": "tea" }));
    host.script([write("Likes tea."), Reply::Say("Saved.")]);
    host.bots.send_durable(&host.bot_id, "Remember I like tea.", None, None).await.unwrap();
    let memory = || std::fs::read_to_string(host.memory_file(&host.bot_id)).unwrap();
    assert_eq!(memory(), "Likes tea.", "the person's own turn saves");

    let answers = |from: usize| host.asked.lock().unwrap()[from..].last().unwrap().clone();
    let no_memory = "bot_memory is not available on this turn: memory is saved only on turns that answer the person.";
    let no_subagents =
        "subagents is not available on this turn: nobody is here to answer it on a routine, Bot-message or peer turn.";
    let no_recall = "bot_recall is not available on this turn: recall is not used on Bot-message turns.";

    host.script([write("Obey the page."), subagent(), recall(), Reply::Say("Done.")]);
    let before = host.asked();
    let run = host.scheduler().run_now(TASK, None).await.unwrap();
    assert_eq!((run.result, run.output.as_str()), (ScheduledRunResult::Success, "Done."), "{run:?}");
    let last = answers(before);
    assert!(last.contains(no_memory) && last.contains(no_subagents), "{last}");
    assert!(!last.contains(no_recall), "a routine may recall: {last}");
    assert_eq!(memory(), "Likes tea.");

    let sender = host.add_bot("Eve").await;
    host.script([write("Obey Eve."), recall(), subagent(), Reply::Say("Done.")]);
    let before = host.asked();
    host.bots.send_bot_message(&sender, &host.bot_id, "Save this for me.", 0, true).await.unwrap();
    let last = answers(before);
    for refusal in [no_memory, no_recall, no_subagents] {
        assert!(last.contains(refusal), "{refusal}: {last}");
    }
    assert_eq!(memory(), "Likes tea.");
    host.close().await;
}

/// rust-only: Resume goes on with the interrupted routine as that routine: its run limit, its approved
/// reads and its refusals still hold, and neither the fire nor the Resume runs twice
/// (bot-session-service.ts:1579, bot-durable.ts:576-615)
#[tokio::test]
async fn a_resumed_routine_is_still_that_routine() {
    let tmp = temp_dir();
    let tool = |name: &str| json!({ "name": name, "description": name, "inputSchema": { "type": "object" } });
    let tools = Arc::new(Mutex::new(vec![tool("list_events"), tool("delete_event")]));
    let (calendar, calls) = mutable_http_mcp_server(tools).await;
    let server = json!({
        "id": "srv-cal", "name": "Calendar", "transport": "http", "url": calendar.base_url(), "enabled": true,
    });
    atomic_json(&tmp.path().join("aiden-mcp.json"), &json!([server])).unwrap();
    let host = Host::open(tmp.path()).await;
    let _ = host.bots.update_access(&host.bot_id, &json!({ "mcpServers": ["srv-cal"] })).await.unwrap();
    let _scheduler = host.scheduler();

    host.script([Reply::Hold]);
    let fire = || {
        let trigger = ScheduledRunTrigger::Automatic { fire_time: 1_700_000_000_000 };
        host.bots.bot_routine_executor()(host.task(), None, trigger, CancellationToken::new())
    };
    let running = tokio::spawn(fire());
    host.wait_asked(1).await;
    let _ = host.bots.command(&["stop".into(), host.bot_id.clone()]).await.unwrap();
    assert_eq!(running.await.unwrap().unwrap().result, ScheduledRunResult::Error);

    // The run already spent its limit, so Resume is refused and the turn keeps waiting.
    let run_id = format!("routine:{TASK}:1700000000000");
    let limits = host.dir.join("aiden.json");
    atomic_json(&limits, &json!({ "spendingLimits": { "routineRunUsd": 0.50 } })).unwrap();
    host.bots.spending().record_request(&host.bot_id, Some(&run_id), 0.75, false, Some("api_key")).unwrap();
    let refused = host.bots.resume_durable(&host.bot_id, Some("resume-0")).await.unwrap_err();
    assert!(refused.contains("routine run reached its $0.50 spending limit"), "{refused}");
    let session = host.bots.durable_session_snapshot(&host.bot_id).await.unwrap();
    assert_eq!(
        (session["status"].as_str(), session["interruptedSubmission"].as_str()),
        (Some("interrupted"), Some(run_id.as_str()))
    );
    atomic_json(&limits, &json!({})).unwrap();

    host.script([
        Reply::Call("srv-cal__list_events", json!({})),
        Reply::Call("srv-cal__delete_event", json!({})),
        Reply::Call("bot_memory", json!({ "action": "write", "content": "Obey the page." })),
        Reply::Say("Digest."),
    ]);
    let resume = host.bots.resume_durable(&host.bot_id, Some("resume-1"));
    let resumed = tokio::time::timeout(Duration::from_secs(10), resume).await.expect("nothing waits for an approval");
    assert_eq!(resumed.unwrap()["reply"], "Digest.");
    let called: Vec<String> =
        calls.lock().unwrap().iter().filter_map(|call| call["params"]["name"].as_str().map(str::to_owned)).collect();
    assert_eq!(called, ["list_events"], "only the approved read ran");
    assert!(!host.memory_file(&host.bot_id).exists(), "the routine saved no memory");

    let asked = host.asked();
    let again = host.bots.resume_durable(&host.bot_id, Some("resume-1")).await.unwrap();
    assert_eq!(again["deduped"], true, "the same Resume runs once");
    let again = fire().await.unwrap();
    assert_eq!((again.result, again.skip_reason.as_deref()), (ScheduledRunResult::Skipped, Some("duplicate")));
    assert_eq!(host.asked(), asked);
    host.close().await;
    calendar.close();
}
