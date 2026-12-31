//! How a Bot routine's turn on `aiden serve` ends, what it may use, and how it goes on after Resume
//! (`packages/cli/src/bot-durable.ts`, `main/services/scheduled-bot-routines.ts`).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_runtime::bot_session_service::BotSendInput;
use aiden_bots::messages::courier::{BotMessagePost, BotMessagePostResult};
use aiden_bots::open_work::provenance::{BotRoutineInputOrigin, issue_bot_routine_input_origin};
use aiden_bots::pause_store::BotPauseOrigin;
use aiden_schedule::service::ScheduledRunTrigger;
use aiden_schedule::types::{
    BotRoutineSchedule, ScheduledRunResult, ScheduledTask, ScheduledTaskInput, ScheduledTaskMode,
};
use aiden_server::daemon_turns::DaemonChats;
use aiden_server::serve_parity::state::{atomic_json, read_json_value};
use aiden_server::serve_startup::{CliBots, CliScheduler, LegacyBotChatFence, enable_cli_durable_bots};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::serve_parity::bot::queue::FIRE;
use crate::serve_parity::bot::setup::{Ticked, accept_notice, bot_folder, create_custom_bot, tick};
use crate::serve_parity::bot::shared_store::other_app;
use crate::serve_parity::bots_and_subagents::{mutable_http_mcp_server, open_live_bots};
use crate::serve_parity::support::{
    LoopbackServer, ServedBody, openai_sse_text, openai_sse_tool_call, temp_dir, write_models_json_for,
};

pub const TASK: &str = "r-turn";
const PROMPT: &str = "Write the digest.";

/// What `work` gives. A step that never ends is named instead of holding every other test up.
pub async fn within<T>(what: &str, work: impl Future<Output = T>) -> T {
    let done = tokio::time::timeout(Duration::from_secs(30), work).await;
    done.unwrap_or_else(|_| panic!("{what} did not end"))
}

pub enum Reply {
    Say(&'static str),
    Call(&'static str, Value),
    /// Several calls in one step.
    Calls(Vec<(&'static str, Value)>),
    /// Answers with the reply once the test says so.
    After(Arc<Notify>, Box<Reply>),
    /// Writes the first words, and the rest once the test says so.
    Parts(&'static str, Arc<Notify>, &'static str),
    /// Writes these words one by one, a few milliseconds apart.
    Words(Vec<String>),
    /// Writes these words, and then the connection breaks.
    Break(&'static str),
    /// Answers, and says that it read this many tokens.
    SayAfter(&'static str, u64),
    /// Refuses the request with this HTTP status and error.
    Refuse(u16, &'static str),
    /// Answers only once the test is over.
    Hold,
}

/// The start of a reply that says `text`, without its end.
fn first_words(text: &str) -> String {
    openai_sse_text(text, "stop").split_inclusive("\n\n").next().unwrap().to_owned()
}

fn calls_sse(calls: Vec<(&str, Value)>) -> String {
    let calls: Vec<Value> = calls
        .into_iter()
        .enumerate()
        .map(|(index, (name, args))| {
            let function = json!({ "name": name, "arguments": args.to_string() });
            json!({ "index": index, "id": format!("call_{index}"), "type": "function", "function": function })
        })
        .collect();
    let chunk = |delta: Value, reason: Value| {
        let choice = json!({ "index": 0, "delta": delta, "finish_reason": reason });
        format!("data: {}\n\n", json!({ "id": "test", "object": "chat.completion.chunk", "choices": [choice] }))
    };
    let step = chunk(json!({ "role": "assistant", "tool_calls": calls }), Value::Null);
    format!("{step}{}data: [DONE]\n\n", chunk(json!({}), json!("tool_calls")))
}

/// The model saves `content` (`bot_memory`, main/services/bot-memory/tool.ts:81-116).
pub fn remember(target: &str, content: &str) -> Reply {
    let add = json!({ "action": "add", "content": content });
    Reply::Call("bot_memory", json!({ "target": target, "operations": [add] }))
}

/// The messages between the Bots, as saved.
pub fn messages(dir: &Path) -> Vec<Value> {
    let saved = std::fs::read_to_string(dir.join("bots").join("bot-messages.json")).unwrap();
    serde_json::from_str::<Value>(&saved).unwrap()["rows"].as_array().unwrap().clone()
}

/// A durable Bot whose model plays `replies` in order and keeps every request.
pub struct Host {
    pub dir: PathBuf,
    pub bots: Arc<CliBots>,
    pub daemon: Arc<DaemonChats>,
    pub bot_id: String,
    replies: Arc<Mutex<VecDeque<Reply>>>,
    /// What the model answers in the routine's own conversation, while there is any.
    routine_replies: Arc<Mutex<VecDeque<Reply>>>,
    pub asked: Arc<Mutex<Vec<String>>>,
    model: LoopbackServer,
}

impl Host {
    pub async fn open(dir: &Path) -> Self {
        Self::open_with(dir, true).await
    }

    /// A server whose Bots still answer in chats, before `aiden bots enable-durable`.
    pub async fn open_with_chats(dir: &Path) -> Self {
        Self::open_with(dir, false).await
    }

    async fn open_with(dir: &Path, durable: bool) -> Self {
        let replies: Arc<Mutex<VecDeque<Reply>>> = Arc::default();
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let routine_replies: Arc<Mutex<VecDeque<Reply>>> = Arc::default();
        let (script, own, seen) = (Arc::clone(&replies), Arc::clone(&routine_replies), Arc::clone(&asked));
        let model = LoopbackServer::start_streaming(move |_method, _path, _headers, body| {
            let of_routine = body.contains(PROMPT);
            seen.lock().unwrap().push(body);
            let own = if of_routine { own.lock().unwrap().pop_front() } else { None };
            let mut reply = own.or_else(|| script.lock().unwrap().pop_front());
            async move {
                while let Some(Reply::After(told, next)) = reply {
                    told.notified().await;
                    reply = Some(*next);
                }
                let body = match reply {
                    Some(Reply::Say(text)) => openai_sse_text(text, "stop"),
                    Some(Reply::SayAfter(text, read)) => openai_sse_text(text, "stop")
                        .replace(r#""prompt_tokens":10"#, &format!(r#""prompt_tokens":{read}"#))
                        .replace(r#""total_tokens":14"#, &format!(r#""total_tokens":{}"#, read + 4)),
                    Some(Reply::Call(name, args)) => {
                        openai_sse_tool_call(&format!("call_{}", uuid::Uuid::new_v4()), name, &args)
                    }
                    Some(Reply::Calls(calls)) => calls_sse(calls),
                    Some(Reply::Parts(first, told, rest)) => {
                        let body = ServedBody::Gated(first_words(first), told, openai_sse_text(rest, "stop"));
                        return (200, "text/event-stream".to_owned(), body);
                    }
                    Some(Reply::Words(words)) => {
                        let mut parts: Vec<String> = words.iter().map(|word| first_words(word)).collect();
                        parts.push(openai_sse_text("", "stop"));
                        let body = ServedBody::Paced(parts, Duration::from_millis(3));
                        return (200, "text/event-stream".to_owned(), body);
                    }
                    Some(Reply::Break(words)) => {
                        return (200, "text/event-stream".to_owned(), ServedBody::Broken(first_words(words)));
                    }
                    Some(Reply::Refuse(status, error)) => {
                        let error = json!({ "error": { "message": error } }).to_string();
                        return (status, "application/json".to_owned(), error.into());
                    }
                    Some(Reply::Hold | Reply::After(..)) => std::future::pending().await,
                    None => return (400, "text/plain".to_owned(), "no reply left".to_owned().into()),
                };
                (200, "text/event-stream".to_owned(), body.into())
            }
        })
        .await;
        write_models_json_for(dir, "cli-test", "openai-completions", &model.base_url(), "test");
        let daemon = DaemonChats::new(dir);
        if durable {
            let _ = enable_cli_durable_bots(dir, &daemon, &LegacyBotChatFence::new(), 500).await.unwrap();
        }
        let bots = open_live_bots(dir, Arc::clone(&daemon)).await;
        daemon.set_bots(bots.old_chat_admission());
        accept_notice(&bots);
        let mut host =
            Self { dir: dir.to_owned(), bots, daemon, bot_id: String::new(), replies, routine_replies, asked, model };
        host.bot_id = host.add_bot("Ada").await;
        host
    }

    pub async fn add_bot(&self, name: &str) -> String {
        create_custom_bot(&self.bots, name, "Help", &Ticked { others: &["Schedules"], ..Ticked::default() }).await
    }

    pub fn script(&self, replies: impl IntoIterator<Item = Reply>) {
        self.replies.lock().unwrap().extend(replies);
    }

    /// What the routine's own runs get, however they and the chat's turns come.
    pub fn script_routine(&self, replies: impl IntoIterator<Item = Reply>) {
        self.routine_replies.lock().unwrap().extend(replies);
    }

    /// The saved entries of the routine's own conversation, oldest first.
    pub fn routine_entries(&self) -> Vec<Value> {
        let file = bot_folder(&self.dir, &self.bot_id).join("routines").join(TASK).join("session.sqlite");
        let session = rusqlite::Connection::open(file).unwrap();
        let mut rows = session.prepare("SELECT record FROM entries ORDER BY id").unwrap();
        let rows = rows.query_map([], |row| row.get::<_, String>(0)).unwrap();
        rows.map(|row| serde_json::from_str(&row.unwrap()).unwrap()).collect()
    }

    /// What the calls of the routine's runs were told, oldest first.
    pub fn routine_answers(&self) -> Vec<String> {
        let entries = self.routine_entries();
        let messages = entries.iter().flat_map(|entry| entry["model"].as_array().into_iter().flatten());
        messages
            .filter(|message| message["role"] == "toolResult")
            .map(|message| message["content"].to_string())
            .collect()
    }

    pub fn asked(&self) -> usize {
        self.asked.lock().unwrap().len()
    }

    pub async fn wait_asked(&self, count: usize) {
        let asked = async {
            while self.asked() < count {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), asked).await.expect("the model is asked");
    }

    pub fn task(&self) -> ScheduledTask {
        ScheduledTask {
            id: TASK.to_owned(),
            name: "Digest".to_owned(),
            mode: ScheduledTaskMode::Llm,
            cron: "0 9 * * *".to_owned(),
            timezone: "UTC".to_owned(),
            bot_id: Some(self.bot_id.clone()),
            prompt: Some(PROMPT.to_owned()),
            routine_schedule: Some(BotRoutineSchedule::Daily { time: "09:00".to_owned() }),
            enabled: true,
            approved_read_actions: Some(vec!["srv-cal:list_events".to_owned()]),
            ..ScheduledTask::default()
        }
    }

    /// Leaves its model without eyes, and adds "Eyes" for pictures.
    pub fn add_picture_model(&self) {
        let models = self.dir.join("models.json");
        let mut saved = read_json_value(&models, json!(null)).unwrap();
        let offered = saved["providers"]["cli-test"]["models"].as_array_mut().unwrap();
        let mut eyes = offered[0].clone();
        offered[0]["input"] = json!(["text"]);
        eyes["id"] = json!("eyes");
        eyes["name"] = json!("Eyes");
        offered.push(eyes);
        atomic_json(&models, &saved).unwrap();
    }

    /// The daemon's scheduler over this Bot's one routine.
    pub fn scheduler(&self) -> Arc<CliScheduler> {
        self.scheduler_of(&self.task())
    }

    fn scheduler_of(&self, task: &ScheduledTask) -> Arc<CliScheduler> {
        atomic_json(&self.dir.join("schedules.json"), &json!({ "version": 1, "tasks": [task] })).unwrap();
        let scheduler = CliScheduler::open(self.dir.clone());
        self.bots.attach_scheduler(&scheduler);
        scheduler
    }

    /// Gives the Bot a connection with `tools`, and everything it had. Returns the calls it gets.
    pub async fn connect_calendar(&self, tools: &[&str]) -> (LoopbackServer, Arc<Mutex<Vec<Value>>>) {
        let tool = |name: &&str| json!({ "name": name, "description": name, "inputSchema": { "type": "object" } });
        let (calendar, calls) = mutable_http_mcp_server(Arc::new(Mutex::new(tools.iter().map(tool).collect()))).await;
        let server = json!({
            "id": "srv-cal", "name": "Calendar", "transport": "http", "url": calendar.base_url(), "enabled": true,
        });
        atomic_json(&self.dir.join("aiden-mcp.json"), &json!([server])).unwrap();
        let ticked = Ticked { connections: &["Calendar"], others: &["Schedules"], ..Ticked::default() };
        tick(&self.bots, &self.bot_id, &ticked).await;
        (calendar, calls)
    }

    /// The person allows the next call that asks.
    pub async fn allow_next(&self) {
        let _ = self.bots.command(&["approve".into(), self.wait_approval().await, "allow".into()]).await.unwrap();
    }

    /// Waits until a call asks the person, and returns the id to answer it with.
    pub async fn wait_approval(&self) -> String {
        let asked = async {
            loop {
                let open = self.bots.command(&["approvals".into(), self.bot_id.clone()]).await.unwrap();
                if let Some(wait) = open[0]["waitId"].as_str() {
                    return wait.to_owned();
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let asked = tokio::time::timeout(Duration::from_secs(10), asked).await;
        let Ok(wait) = asked else {
            let session = self.bots.durable_session_snapshot(&self.bot_id).await;
            panic!("the call never asked the person: {session:?}\n{:?}", self.asked.lock().unwrap().last());
        };
        wait
    }

    /// Ends the server and starts another one on the same files.
    pub async fn restart(&mut self) -> Arc<CliScheduler> {
        self.bots.stop().await;
        self.bots = open_live_bots(&self.dir, Arc::clone(&self.daemon)).await;
        let scheduler = CliScheduler::open(self.dir.clone());
        self.bots.attach_scheduler(&scheduler);
        scheduler
    }

    /// Leaves a fire of the routine that was cut off in the Bot's chat, where versions before Electron
    /// v0.75.0's routine files ran it, and starts the server over it.
    async fn leave_routine_in_chat(&mut self) -> Arc<CliScheduler> {
        self.bots.stop().await;
        let old = other_app(&self.dir, &[""]);
        let mut fire = BotSendInput::new(PROMPT);
        fire.request_id = Some(FIRE.to_owned());
        fire.routine_label = Some("Digest".to_owned());
        fire.routine_origin = Some(issue_bot_routine_input_origin(BotRoutineInputOrigin {
            version: 1,
            bot_id: self.bot_id.clone(),
            routine_id: TASK.to_owned(),
            run_id: FIRE.to_owned(),
            kind: "scheduled".to_owned(),
            model_authored_prompt: false,
        }));
        let sent = old.send(&self.bot_id, fire).await.unwrap();
        old.shutdown().await.unwrap();
        assert!(!sent.deduped);
        self.restart().await
    }

    /// Cuts the running turn off, so it waits for Resume. Stop ends a turn for good (`stop` in
    /// packages/cli/src/bots.ts:909-911).
    pub async fn cut_off(&self) {
        let _ = self.bots.pause_bot(&self.bot_id, BotPauseOrigin::Cli).await.unwrap();
        let _ = self.bots.unpause_bot(&self.bot_id).await.unwrap();
    }

    /// `from` writes to this Bot, which answers with what is scripted, and `from` goes on with the answer.
    /// Returns what this Bot read last.
    pub async fn message_from(&self, from: &str, text: &str) -> String {
        self.script([Reply::Say("I see.")]);
        self.posted_by(from, text);
        self.answer_reached(from).await;
        let asked = self.asked.lock().unwrap();
        asked[asked.len() - 2].clone()
    }

    pub fn posted_by(&self, from: &str, text: &str) {
        let id = uuid::Uuid::new_v4().to_string();
        let posted = self.bots.post_bot_message(BotMessagePost::new(from, &self.bot_id, text, id));
        assert!(matches!(posted, BotMessagePostResult::Sent { .. }), "{posted:?}");
    }

    /// Returns once `from` has gone on with the answer to what it wrote.
    pub async fn answer_reached(&self, from: &str) {
        let reached = async {
            while !self.asked.lock().unwrap().last().is_some_and(|asked| asked.contains("<bot_reply"))
                || self.bots.durable_session_snapshot(from).await.unwrap()["status"] != "idle"
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let done = tokio::time::timeout(Duration::from_secs(20), reached).await;
        assert!(done.is_ok(), "{:#?}", messages(&self.dir));
    }

    pub fn memory_file(&self, bot_id: &str) -> PathBuf {
        bot_folder(&self.dir, bot_id).join("memory").join("MEMORY.md")
    }

    pub async fn close(self) {
        within("stopping the Bots", self.bots.stop()).await;
        self.model.close();
    }
}

/// rust-only: a routine the person pauses or cancels while the model answers, or a wake-up cancelled while
/// it waits for the chat, is recorded as that and never as done (scheduled-bot-routines.ts:566-589, 730-733)
#[tokio::test(flavor = "multi_thread")]
async fn a_routine_cut_short_is_never_recorded_as_done() {
    for how in ["pause", "cancel", "cancel a waiting wake-up"] {
        let tmp = temp_dir();
        let host = Host::open(tmp.path()).await;
        let scheduler = host.scheduler();
        let mut task_id = TASK.to_owned();
        if how == "cancel a waiting wake-up" {
            let set = json!({ "action": "set", "in_minutes": 30, "note": "Check the oven." });
            host.script([Reply::Call("wake_up", set), Reply::Say("I will.")]);
            within("the turn that sets the wake-up", host.say("Remind me.")).await.unwrap().unwrap();
            task_id = host.tasks().into_iter().find(|task| task.wake_up.is_some()).expect("a wake-up is saved").id;
        }
        let before = host.asked();
        host.script([Reply::Hold]);
        let waits = task_id != TASK;
        if waits {
            drop(host.say("Hello"));
            host.wait_asked(before + 1).await;
        }
        let run = {
            let (scheduler, task_id) = (Arc::clone(&scheduler), task_id.clone());
            tokio::spawn(async move { scheduler.run_now(&task_id, None).await })
        };
        if waits {
            host.wait_queued(1).await;
            assert!(!run.is_finished(), "the wake-up waits for the message's turn");
        } else {
            host.wait_asked(1).await;
        }
        match how {
            "pause" => {
                let pausing = host.bots.pause_bot(&host.bot_id, BotPauseOrigin::Cli);
                drop(within("the pause", pausing).await.unwrap());
            }
            _ => assert!(scheduler.cancel_running(&task_id)),
        }
        let returned = tokio::time::timeout(Duration::from_secs(10), run).await.expect("the run ends").unwrap();
        returned.expect("the run is recorded");
        let runs = within("reading the runs", scheduler.store.runs(&task_id, 5)).await;
        assert_eq!(runs.len(), 1, "{how}: {runs:?}");
        let expected = match how {
            "pause" => (ScheduledRunResult::Skipped, None, Some("paused_by_person")),
            _ => (ScheduledRunResult::Blocked, Some("Routine was cancelled."), None),
        };
        let run = &runs[0];
        let recorded = (run.result, run.error.as_deref(), run.skip_reason.as_deref());
        assert_eq!(recorded, expected, "{how}");
        // Only chat tasks are marked cancelled (schedule-execution.ts:983-984).
        assert_eq!(run.cancelled, None, "{how}");
        assert_eq!(run.output, "", "{how}");
        assert_eq!(host.asked(), before + 1, "{how}: nothing else reached the model");
        host.close().await;
    }
}

/// rust-only: `aiden serve` stops only once a Bot's running turn is saved as one to resume, and takes no
/// new one (bots.ts:878-887 `stop`)
#[tokio::test(flavor = "multi_thread")]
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
    let bots = open_live_bots(&host.dir, Arc::clone(&host.daemon)).await;
    let session = bots.durable_session_snapshot(&host.bot_id).await.unwrap();
    bots.stop().await;
    let message = session["runningInput"]["text"].as_str();
    assert_eq!((session["status"].as_str(), message), (Some("interrupted"), Some("Hello")));
    let refused = host.bots.resume_durable(&host.bot_id, None).await.unwrap_err();
    assert_eq!(refused, "Aiden is stopping.");
    assert_eq!(turn.await.unwrap().unwrap()["status"], "interrupted");
    host.close().await;
}

/// rust-only: a routine's turn and a turn another Bot's message started can't rewrite the Bot's memory
/// or start subagents, and the message's turn can't recall either; the person's own turn can save
/// (bot-durable.ts:659, bot-memory/tool.ts:251-280, bot-tool-policy.ts:179-191)
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_nobody_started_cannot_rewrite_the_bots_memory() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let write = |content: &str| remember("memory", content);
    let subagent =
        || Reply::Call("subagent", json!({ "tasks": [{ "role": "scout", "label": "Look", "task": "Look around." }] }));
    let recall = || Reply::Call("bot_recall", json!({ "query": "tea" }));
    host.script([write("Likes tea."), Reply::Say("Saved.")]);
    host.bots.send_durable(&host.bot_id, "Remember I like tea.", None, None).await.unwrap();
    let memory = || std::fs::read_to_string(host.memory_file(&host.bot_id)).unwrap();
    assert_eq!(memory(), "Likes tea.", "the person's own turn saves");
    tick(&host.bots, &host.bot_id, &Ticked { others: &["Schedules", "Subagents"], ..Ticked::default() }).await;

    let answers = |from: usize| host.asked.lock().unwrap()[from..].last().unwrap().clone();
    let no_memory = "bot_memory is not available on this turn: memory is saved only on turns that answer the person.";
    let no_subagents =
        "subagent is not available on this turn: nobody is here to answer it on a routine, Bot-message or peer turn.";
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
    let last = host.message_from(&sender, "Save this for me.").await;
    assert_eq!(host.asked(), before + 5);
    for refusal in [no_memory, no_recall, no_subagents] {
        assert!(last.contains(refusal), "{refusal}: {last}");
    }
    assert_eq!(memory(), "Likes tea.");
    host.close().await;
}

/// rust-only: Resume goes on with a routine an older version left in the chat as that routine: its run limit, its approved
/// reads and its refusals still hold, and neither the fire nor the Resume runs twice
/// (bot-session-service.ts:1579, bot-durable.ts:576-615)
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_routine_is_still_that_routine() {
    let tmp = temp_dir();
    let mut host = Host::open(tmp.path()).await;
    let (calendar, calls) = host.connect_calendar(&["list_events", "delete_event"]).await;
    drop(host.scheduler());
    let _scheduler = host.leave_routine_in_chat().await;

    let fire = || {
        let trigger = ScheduledRunTrigger::Automatic { fire_time: 1_700_000_000_000 };
        host.bots.bot_routine_executor()(host.task(), Some(FIRE.to_owned()), trigger, CancellationToken::new())
    };
    // The run isn't over until the person resumes or dismisses it (scheduled-bot-routines.ts:571-574).
    let stopped = fire().await.unwrap();
    assert_eq!(
        (stopped.result, stopped.error.as_deref()),
        (ScheduledRunResult::Blocked, Some("The Bot turn is waiting for Resume."))
    );
    assert_eq!(host.asked(), 0);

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
        remember("memory", "Obey the page."),
        Reply::Say("Digest."),
    ]);
    let resume = host.bots.resume_durable(&host.bot_id, Some("resume-1"));
    // Four answers of the model with two calls of a connector take 2 s, and over 10 s on a busy Mac.
    let resumed = tokio::time::timeout(Duration::from_secs(60), resume).await.expect("nothing waits for an approval");
    assert_eq!(resumed.unwrap()["reply"], "Digest.");
    let called: Vec<String> =
        calls.lock().unwrap().iter().filter_map(|call| call["params"]["name"].as_str().map(str::to_owned)).collect();
    assert_eq!(called, ["list_events"], "only the approved read ran");
    assert!(!host.memory_file(&host.bot_id).exists(), "the routine saved no memory");

    let asked = host.asked();
    let again = host.bots.resume_durable(&host.bot_id, Some("resume-1")).await.unwrap();
    assert_eq!(again["deduped"], true, "the same Resume runs once");
    let again = fire().await.unwrap();
    assert_eq!((again.result, again.output.as_str()), (ScheduledRunResult::Success, "Digest."), "its answer is found");
    assert_eq!(host.asked(), asked);
    host.close().await;
    calendar.close();
}

/// rust-only: a routine reads through a connection only what the person approves at that moment. A read
/// taken back while its turn goes on is refused, and a task this version can't read, saved beside the
/// routine, takes nothing from it (bot-durable.ts:590-611 asks at every call)
#[tokio::test(flavor = "multi_thread")]
async fn a_routine_reads_only_what_the_person_approves_now() {
    let tmp = temp_dir();
    let mut host = Host::open(tmp.path()).await;
    let (calendar, calls) = host.connect_calendar(&["list_events"]).await;
    let mut newer = json!(host.task());
    newer["id"] = json!("r-newer");
    newer["trigger"] = json!({ "kind": "a-later-version", "when": "soon" });
    let _ = host.scheduler();
    let tasks = json!({ "version": 1, "tasks": [newer, host.task()] });
    atomic_json(&host.dir.join("schedules.json"), &tasks).unwrap();
    let scheduler = host.leave_routine_in_chat().await;

    let read = || Reply::Call("srv-cal__list_events", json!({}));
    let taken_back = Arc::new(Notify::new());
    host.script([read(), Reply::After(Arc::clone(&taken_back), Box::new(read())), Reply::Say("Digest.")]);
    let resume = {
        let (bots, bot_id) = (Arc::clone(&host.bots), host.bot_id.clone());
        tokio::spawn(async move { bots.resume_durable(&bot_id, Some("resume-1")).await })
    };
    host.wait_asked(2).await;
    assert_eq!(calls.lock().unwrap().len(), 1, "the approved read runs");
    let edit = ScheduledTaskInput {
        id: Some(TASK.to_owned()),
        name: "Digest".to_owned(),
        mode: Some(ScheduledTaskMode::Llm),
        prompt: host.task().prompt,
        timezone: Some("UTC".to_owned()),
        bot_id: Some(host.bot_id.clone()),
        routine_schedule: host.task().routine_schedule,
        approved_read_actions: Some(Vec::new()),
        ..ScheduledTaskInput::default()
    };
    let _ = scheduler.save(edit, false).await.unwrap();
    taken_back.notify_one();
    assert_eq!(resume.await.unwrap().unwrap()["reply"], "Digest.");
    assert_eq!(calls.lock().unwrap().len(), 1, "a read the person took back does not run");
    let last = host.asked.lock().unwrap().last().unwrap().clone();
    assert!(last.contains("nobody is watching a routine run"), "{last}");
    host.close().await;
    calendar.close();
}
