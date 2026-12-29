//! The person's hooks in the turns of a durable Bot on `aiden serve`
//! (`packages/cli/src/bot-durable.ts:661`, `main/services/bot-runtime/bot-extension.ts:1850-2130`).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aiden_hooks::{HookOrigin, HookProposalInput, HookScope, HookService, HookServiceDeps};
use aiden_remote_proto::Capability;
use aiden_schedule::service::ScheduledRunTrigger;
use aiden_schedule::types::{ScheduledTaskInput, ScheduledTaskMode};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::serve_parity::bot::routine_turns::{self, Host, Reply, TASK};
use crate::serve_parity::bot::setup::{Ticked, managed_home, tick};
use crate::serve_parity::support::{https_remote_request, start_https_remote, temp_dir};

/// A server with the person's hooks.
struct Hooked {
    host: Host,
    service: Arc<HookService>,
}

impl Hooked {
    async fn open(dir: &Path) -> Self {
        let host = Host::open(dir).await;
        let service = Arc::new(HookService::new(HookServiceDeps::new(dir.join("hooks"), dir.to_owned())));
        host.daemon.set_hook_service(Arc::clone(&service));
        Self { host, service }
    }

    async fn save(&self, scope: HookScope, event: &str, matcher: Option<&str>, mut handler: Value) {
        handler["type"] = json!("command");
        let saved = self.service.save_hook(HookProposalInput {
            scope,
            event: event.to_owned(),
            matcher: matcher.map(str::to_owned),
            handler: Some(handler),
            name: None,
            existing_id: None,
            delete: false,
            origin: HookOrigin::Owner,
        });
        assert!(saved.await.unwrap().is_some(), "the {event} hook is saved");
    }

    /// Saves a hook of this Bot's.
    async fn own(&self, event: &str, matcher: Option<&str>, command: &str) {
        let scope = HookScope::Bot { bot_id: self.host.bot_id.clone() };
        self.save(scope, event, matcher, json!({ "command": command })).await;
    }

    async fn say(&self, bot_id: &str, text: &str, request_id: Option<&str>) -> Value {
        self.host.bots.send_durable(bot_id, text, request_id, None).await.unwrap()
    }

    fn folder(&self) -> PathBuf {
        managed_home(&self.host.dir, &self.host.bot_id)
    }

    fn memory(&self, bot_id: &str) -> String {
        std::fs::read_to_string(self.host.memory_file(bot_id)).unwrap_or_default()
    }

    /// The newest request the model got.
    fn last_asked(&self) -> String {
        self.host.asked.lock().unwrap().last().unwrap().clone()
    }

    /// What the calls of this Bot's conversation were told, oldest first.
    async fn answers(&self) -> Vec<String> {
        let session = self.host.status().await;
        let entries = session["entries"].as_array().unwrap().iter();
        let results = entries.filter(|entry| entry["role"] == "toolResult");
        results.map(|entry| entry["content"].as_str().unwrap().to_owned()).collect()
    }
}

/// `beforeCompact` (bot-extension.ts:2216-2240): a hook hears that the conversation is shortened, and what
/// it writes goes into the request that the summary makes room for
#[tokio::test(flavor = "multi_thread")]
async fn a_hook_hears_of_a_shortened_conversation() {
    let tmp = temp_dir();
    let on = Hooked::open(tmp.path()).await;
    on.own("PreCompact", None, "cat > shortened.json").await;
    let ada = on.host.bot_id.clone();
    on.host.script([
        Reply::Say("One."),
        Reply::SayAfter("Two.", 17_000),
        Reply::Say("They told a story."),
        Reply::Say("Three."),
    ]);
    for part in ["first", "second", "third"] {
        on.say(&ada, &format!("{part} {}", "word ".repeat(6_000)), None).await;
    }
    let told = told(&on.folder().join("shortened.json")).await;
    assert_eq!((&told["session_id"], &told["trigger"]), (&json!(ada), &json!("auto")), "{told}");
    assert!(on.last_asked().contains("They told a story."));
    on.host.close().await;
}

fn remember(note: &str) -> Reply {
    routine_turns::remember("memory", note)
}

fn recall() -> Reply {
    Reply::Call("bot_recall", json!({ "query": "tea" }))
}

fn asks(reason: &str) -> String {
    let output = json!({ "hookSpecificOutput": {
        "hookEventName": "PreToolUse", "permissionDecision": "ask", "permissionDecisionReason": reason,
    } });
    format!("echo '{output}'")
}

async fn told(file: &Path) -> Value {
    let read = async {
        loop {
            if let Ok(text) = std::fs::read_to_string(file) {
                return serde_json::from_str(&text).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), read).await.expect("the hook ran")
}

/// rust-only: a Bot's own hook blocks its call in the Bot's folder and no other Bot's; a global one
/// blocks every Bot's; no PostToolUse hook hears of a call that never ran
#[tokio::test(flavor = "multi_thread")]
async fn a_bots_hook_blocks_only_its_own_calls_and_a_global_one_every_bots() {
    let tmp = temp_dir();
    let on = Hooked::open(tmp.path()).await;
    on.own("PreToolUse", Some("bot_memory"), "cat > seen.json; echo 'not today' >&2; exit 2").await;
    on.own("PostToolUse", None, "touch ran").await;
    let (ada, eve) = (on.host.bot_id.clone(), on.host.add_bot("Eve").await);

    on.host.script([remember("Likes tea."), Reply::Say("Noted.")]);
    on.say(&ada, "I like tea.", None).await;
    let answer = on.answers().await.remove(0);
    assert!(answer.contains("Blocked by hook") && answer.contains("not today"), "{answer}");
    assert_eq!(on.memory(&ada), "");
    let seen = told(&on.folder().join("seen.json")).await;
    assert_eq!((&seen["session_id"], &seen["aiden_tool_name"]), (&json!(ada), &json!("bot_memory")), "{seen}");
    assert!(!on.folder().join("ran").exists());

    on.host.script([remember("Likes milk."), Reply::Say("Noted.")]);
    on.say(&eve, "I like milk.", None).await;
    assert_eq!(on.memory(&eve), "Likes milk.", "another Bot's hook says nothing here");

    on.save(HookScope::Global, "PreToolUse", Some("bot_memory"), json!({ "command": "echo 'nobody' >&2; exit 2" }))
        .await;
    on.host.script([remember("Likes water."), Reply::Say("Noted.")]);
    on.say(&eve, "I like water.", None).await;
    assert!(on.last_asked().contains("nobody"), "{}", on.last_asked());
    assert_eq!(on.memory(&eve), "Likes milk.");
    on.host.close().await;
}

/// rust-only: a hook that asks shows its words on the Bot's card, and the call runs only once the
/// person allows it
#[tokio::test(flavor = "multi_thread")]
async fn a_hook_that_asks_waits_for_the_person() {
    let tmp = temp_dir();
    let on = Hooked::open(tmp.path()).await;
    on.own("PreToolUse", Some("bot_memory"), &asks("Check this note")).await;
    for (answer, note, kept) in [("deny", "Likes tea.", ""), ("allow", "Likes milk.", "Likes milk.")] {
        on.host.script([remember(note), Reply::Say("Done.")]);
        let turn = on.host.say(if answer == "deny" { "First" } else { "Second" });
        let wait = on.host.wait_approval().await;
        let shown = on.host.status().await["pendingApproval"]["summary"].as_str().unwrap().to_owned();
        assert!(shown.contains("Check this note"), "{shown}");
        assert_eq!(on.memory(&on.host.bot_id), "", "nothing runs while the card waits");
        let _ = on.host.bots.command(&["approve".into(), wait, answer.into()]).await.unwrap();
        turn.await.unwrap().unwrap();
        assert_eq!(on.memory(&on.host.bot_id), kept, "{answer}");
    }
    assert!(on.answers().await[0].contains("declined"));
    on.host.close().await;
}

/// rust-only: a hook that fails lets the call run unless it must block then, and a call a hook could
/// match does not run once the Bot's folder is gone. Then the Bot has no access left either (`admitted`,
/// bot-durable.ts:238-258), so its turn ends
#[tokio::test(flavor = "multi_thread")]
async fn a_failing_hook_and_a_missing_folder_block_as_they_must() {
    let tmp = temp_dir();
    let on = Hooked::open(tmp.path()).await;
    let ada = on.host.bot_id.clone();
    on.own("PreToolUse", Some("bot_memory"), "exit 7").await;
    on.host.script([remember("Likes tea."), Reply::Say("Noted.")]);
    on.say(&ada, "I like tea.", None).await;
    assert_eq!(on.memory(&ada), "Likes tea.");

    let scope = HookScope::Bot { bot_id: ada.clone() };
    on.save(scope, "PreToolUse", Some("bot_memory"), json!({ "command": "exit 9", "failClosed": true })).await;
    on.host.script([remember("Likes milk."), Reply::Say("Noted.")]);
    on.say(&ada, "I like milk.", None).await;
    assert!(on.answers().await[1].contains("Blocked by hook"), "{:?}", on.answers().await);
    assert_eq!(on.memory(&ada), "Likes tea.");
    on.host.close().await;

    let tmp = temp_dir();
    let on = Hooked::open(tmp.path()).await;
    on.own("PreToolUse", Some("bot_memory"), "exit 0").await;
    on.own("PreToolUse", Some("bot_recall"), "mv \"$PWD\" ../../../gone").await;
    let note = json!({ "target": "memory", "operations": [{ "action": "add", "content": "Likes tea." }] });
    let calls = vec![("bot_recall", json!({ "query": "tea" })), ("bot_memory", note)];
    on.host.script([Reply::Calls(calls), Reply::Say("Done.")]);
    assert!(on.host.bots.send_durable(&on.host.bot_id, "I like tea.", None, None).await.is_err());
    assert!(!on.folder().exists() && on.host.dir.join("gone").exists());
    assert_eq!((on.memory(&on.host.bot_id), on.host.asked()), (String::new(), 1));
    let answers = on.answers().await;
    assert!(answers.len() == 2 && answers.iter().all(|answer| answer.contains("Tool call blocked")), "{answers:?}");
    on.host.close().await;
}

/// rust-only: a turn nobody started runs the hooks too: a hook that asks blocks a routine's call and
/// one in a turn another Bot's message started, as nobody can answer a card. A wake-up has the person's
/// attention, so it shows the card
#[tokio::test(flavor = "multi_thread")]
async fn turns_nobody_started_run_the_hooks() {
    let tmp = temp_dir();
    let on = Hooked::open(tmp.path()).await;
    on.own("PreToolUse", Some("routine_notes"), &asks("Check this call")).await;
    let notes = || Reply::Call("routine_notes", json!({ "action": "delete", "key": "tea" }));
    let scheduler = on.host.scheduler();
    let blocked = "No one is here to approve it on this turn.";

    on.host.script([notes(), Reply::Say("Digest.")]);
    let _ = scheduler.run_now(TASK, None).await.unwrap();
    assert!(on.last_asked().contains(blocked), "{}", on.last_asked());

    let eve = on.host.add_bot("Eve").await;
    on.host.script([notes(), Reply::Say("Tea.")]);
    let read = on.host.message_from(&eve, "What does she like?").await;
    assert!(read.contains(blocked), "{read}");

    on.own("PreToolUse", Some("bot_recall"), &asks("Check this call")).await;
    on.host.script([recall(), Reply::Say("Up.")]);
    let turn = {
        let (bots, bot_id) = (Arc::clone(&on.host.bots), on.host.bot_id.clone());
        tokio::spawn(async move { bots.send_durable(&bot_id, "Wake up.", Some("wake:w-1:1"), None).await })
    };
    on.host.allow_next().await;
    turn.await.unwrap().unwrap();
    // What the shared recall answers when it ran (main/services/bot-memory/recall.ts).
    assert!(on.answers().await[2].contains(r#""ok":true"#), "the call ran");
    on.host.close().await;
}

/// rust-only: a hook never hears of a routine's connection call that Aiden refuses, and the model reads
/// Aiden's reason (bot-extension.ts:1428, bot-durable.ts:569-615). A read the person takes back while a
/// hook holds the call does not run
#[tokio::test(flavor = "multi_thread")]
async fn hooks_hear_only_of_calls_aiden_allows() {
    let tmp = temp_dir();
    let on = Hooked::open(tmp.path()).await;
    let (calendar, calls) = on.host.connect_calendar(&["list_events", "delete_event"]).await;
    let scheduler = on.host.scheduler();
    let hold = r#"cat > heard.tmp && mv heard.tmp heard.json; while [ ! -e go ] && kill -0 $PPID; do sleep 0.05; done"#;
    on.own("PreToolUse", None, hold).await;
    let call = |name| Reply::Call(name, json!({}));
    on.host.script([call("srv-cal__delete_event"), call("srv-cal__list_events"), Reply::Say("Digest.")]);
    // Not through the scheduler, which stops a run whose routine is edited.
    let trigger = ScheduledRunTrigger::Automatic { fire_time: 1_700_000_000_000 };
    let run = on.host.bots.bot_routine_executor();
    let running = tokio::spawn(run(on.host.task(), None, trigger, CancellationToken::new()));
    on.host.wait_asked(2).await;
    let heard = told(&on.folder().join("heard.json")).await;
    assert_eq!(heard["aiden_tool_name"], "srv-cal__list_events", "{heard}");

    let task = on.host.task();
    let edit = ScheduledTaskInput {
        id: Some(TASK.to_owned()),
        name: task.name,
        mode: Some(ScheduledTaskMode::Llm),
        prompt: task.prompt,
        timezone: Some("UTC".to_owned()),
        bot_id: task.bot_id,
        routine_schedule: task.routine_schedule,
        approved_read_actions: Some(Vec::new()),
        ..ScheduledTaskInput::default()
    };
    let _ = scheduler.save(edit, false).await.unwrap();
    std::fs::write(on.folder().join("go"), "").unwrap();
    let _ = running.await.unwrap().unwrap();
    let answers = on.answers().await;
    assert_eq!(answers.len(), 2, "{answers:?}");
    assert!(answers.iter().all(|answer| answer.contains("nobody is watching a routine run")), "{answers:?}");
    assert!(calls.lock().unwrap().is_empty());
    on.host.close().await;
    calendar.close();
}

/// rust-only: each call a script makes asks the PreToolUse hooks for itself, and the script as a whole
/// only PostToolUse
#[tokio::test(flavor = "multi_thread")]
async fn a_scripts_calls_are_checked_one_by_one() {
    let tmp = temp_dir();
    let on = Hooked::open(tmp.path()).await;
    std::fs::create_dir_all(on.folder()).unwrap();
    std::fs::write(on.folder().join("a.txt"), "apples").unwrap();
    on.own("PreToolUse", Some("codemode"), "touch asked-for-the-script").await;
    on.own("PreToolUse", Some("read_file"), "cat >> reads.txt; echo >> reads.txt; echo 'no reading' >&2; exit 2").await;
    on.own("PostToolUse", Some("codemode"), "echo 'scripts are reviewed' >&2; exit 2").await;
    let read = "try { await tools.read_file({ path: 'a.txt' }) } catch (error) { text(String(error)) }";
    on.host.script([Reply::Call("codemode", json!({ "code": format!("{read}\n{read}") })), Reply::Say("Done.")]);
    on.say(&on.host.bot_id, "Read it twice.", None).await;
    let answer = on.answers().await.remove(0);
    assert!(answer.contains("scripts are reviewed") && !answer.contains("apples"), "{answer}");
    let reads = std::fs::read_to_string(on.folder().join("reads.txt")).unwrap();
    let ids: Vec<String> = reads
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .map(|told| told["tool_use_id"].as_str().unwrap().to_owned())
        .collect();
    assert!(ids.len() == 2 && ids[0].ends_with("/c1") && ids[1].ends_with("/c2"), "{ids:?}: {answer}");
    assert!(!on.folder().join("asked-for-the-script").exists());
    on.host.close().await;
}

/// rust-only: SessionStart adds to the first message only, PostToolUse to the result, and a Stop hook
/// makes the Bot go on in the same turn; its words are no message of the person's
#[tokio::test(flavor = "multi_thread")]
async fn session_start_post_tool_use_and_stop_hooks_reach_the_turn() {
    let tmp = temp_dir();
    let on = Hooked::open(tmp.path()).await;
    on.own("SessionStart", None, "cat > started.json; echo 'The kitchen is closed.'").await;
    on.own("PostToolUse", Some("bot_memory"), "echo 'notes are reviewed' >&2; exit 2").await;
    on.own("Stop", None, "grep -q '\"stop_hook_active\":true' && exit 0; echo 'check the pantry' >&2; exit 2").await;
    on.host.script([remember("Likes tea."), Reply::Say("Noted."), Reply::Say("The pantry is full.")]);
    let sent = on.say(&on.host.bot_id, "I like tea.", Some("first")).await;
    // The reply is the turn's last answer (bot-session-service.ts:977); the conversation has both.
    assert_eq!(sent["reply"], "The pantry is full.");
    assert_eq!(told(&on.folder().join("started.json")).await["source"], "startup");
    let asked = on.host.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 3);
    assert!(asked.iter().all(|body| body.matches("The kitchen is closed.").count() == 1), "{asked:?}");
    assert!(on.answers().await[0].contains("notes are reviewed"));
    assert!(asked[2].contains("check the pantry"), "{}", asked[2]);
    let session = on.host.status().await;
    let roles: Vec<&str> =
        session["entries"].as_array().unwrap().iter().filter_map(|entry| entry["role"].as_str()).collect();
    assert_eq!(roles, ["user", "assistant", "toolResult", "assistant", "user", "assistant"]);

    // The same message is known, with its reply; the next one gets no SessionStart text.
    let again = on.say(&on.host.bot_id, "I like tea.", Some("first")).await;
    assert_eq!((&again["deduped"], &again["reply"]), (&json!(true), &json!("The pantry is full.")));
    on.host.script([Reply::Say("Hello."), Reply::Say("Still full.")]);
    on.say(&on.host.bot_id, "Hello", None).await;
    assert!(!on.last_asked().contains("The kitchen is closed."));
    on.host.close().await;
}

/// rust-only: a turn that fails after a Stop hook made it go on is a failed turn of the person's
/// message: a phone retries their words, and the message can still be sent again much later
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_fails_after_a_stop_hook_offers_the_persons_words_again() {
    let tmp = temp_dir();
    let mut on = Hooked::open(tmp.path()).await;
    on.own("Stop", None, "grep -q '\"stop_hook_active\":true' && exit 0; echo 'check the pantry' >&2; exit 2").await;
    // Nothing is scripted after the first answer, so the provider answers 500.
    on.host.script([Reply::Say("Noted.")]);
    assert!(on.host.say("I like tea.").await.unwrap().is_err());

    let remote = start_https_remote(&on.host.dir, on.host.daemon.clone(), Some(on.host.bots.clone())).await;
    let access = vec![Capability::ChatRead, Capability::BotRead];
    let (_, phone) = remote.issue_device("Phone", Some(access), true, false).await.unwrap();
    let path = format!("/bots/{}/session", on.host.bot_id);
    let (port, ca) = (remote.port().await, remote.ca_cert_path());
    let (_, _, seen) = https_remote_request(port, &ca, &path, "GET", Some(&phone), None, &[]).await;
    assert!(seen.contains("failed_turn") && seen.contains(r#""retryText":"I like tea.""#), "{seen}");
    assert!(!seen.contains(r#""retryText":"check the pantry""#), "{seen}");
    remote.stop().await;

    // Only the saved conversation tells a server that starts later how the turn went.
    let _scheduler = on.host.restart().await;
    on.host.script([Reply::Say("Tea it is."), Reply::Say("Done.")]);
    assert_eq!(on.host.say("I like tea.").await.unwrap().unwrap()["reply"], "Done.");
    let session = on.host.status().await;
    let entries = session["entries"].as_array().unwrap().iter();
    let said: Vec<&str> = entries.filter_map(|entry| entry["content"].as_str()).collect();
    assert_eq!((said.len(), said[0], said[1]), (4, "I like tea.", "Tea it is."), "the failed turn gave way: {said:?}");
    on.host.close().await;
}

/// rust-only: a Stop hook that always says "keep going" ends after eight times, and a message that waits
/// is answered instead of it
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_hook_cannot_hold_a_bot_forever() {
    let tmp = temp_dir();
    let on = Hooked::open(tmp.path()).await;
    on.own("Stop", None, "echo 'more' >&2; exit 2").await;
    on.host.script((0..12).map(|_| Reply::Say("Again.")));
    on.say(&on.host.bot_id, "Go", None).await;
    assert_eq!(on.host.asked(), 9, "the answer and eight more");
    on.host.close().await;

    let tmp = temp_dir();
    let on = Hooked::open(tmp.path()).await;
    let gate = Arc::new(tokio::sync::Notify::new());
    on.host.script([Reply::After(Arc::clone(&gate), Box::new(Reply::Say("One.")))]);
    on.own("Stop", None, "grep -q '\"stop_hook_active\":true' && exit 0; echo 'more' >&2; exit 2").await;
    let first = on.host.say("First");
    on.host.wait_asked(1).await;
    let second = on.host.say("Second");
    on.host.wait_queued(1).await;
    on.host.script([Reply::Say("Two."), Reply::Say("And more.")]);
    gate.notify_one();
    assert_eq!(first.await.unwrap().unwrap()["reply"], "One.");
    assert_eq!(second.await.unwrap().unwrap()["reply"], "And more.");
    on.host.close().await;
}

/// rust-only: what a Stop hook asked for is no outside content and no message of the person's: a Bot
/// that read nothing may still plan a routine after it
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_hooks_words_are_not_outside_content() {
    let tmp = temp_dir();
    let on = Hooked::open(tmp.path()).await;
    let _scheduler = on.host.scheduler();
    tick(&on.host.bots, &on.host.bot_id, &Ticked { others: &["Schedules"], ..Ticked::default() }).await;
    on.own("Stop", None, "grep -q '\"stop_hook_active\":true' && exit 0; echo 'plan it' >&2; exit 2").await;
    let routine = json!({
        "action": "propose", "name": "Tea", "prompt": "Make tea.",
        "schedule": { "kind": "daily", "time": "08:00" }, "timezone": "UTC",
    });
    on.host.script([Reply::Say("Sure."), Reply::Call("routines", routine), Reply::Say("Planned.")]);
    on.say(&on.host.bot_id, "Plan my tea.", Some("app:1")).await;
    let answer = on.answers().await.remove(0);
    assert!(!answer.contains("outside"), "{answer}");
    on.host.close().await;
}

/// rust-only: a SubagentStop hook hears about each helper a Bot ran
#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_stop_hook_hears_about_a_bots_helper() {
    let tmp = temp_dir();
    let on = Hooked::open(tmp.path()).await;
    tick(&on.host.bots, &on.host.bot_id, &Ticked { others: &["Subagents"], ..Ticked::default() }).await;
    on.own("SubagentStop", None, "cat > helper.tmp && mv helper.tmp helper.json").await;
    let look =
        Reply::Call("subagent", json!({ "tasks": [{ "role": "scout", "label": "Look", "task": "Look around." }] }));
    on.host.script([look, Reply::Say("All quiet."), Reply::Say("Done.")]);
    on.say(&on.host.bot_id, "Send a helper.", None).await;
    let heard = told(&on.folder().join("helper.json")).await;
    assert_eq!((&heard["agent_type"], &heard["aiden_status"]), (&json!("scout"), &json!("completed")), "{heard}");
    let summary = heard["last_assistant_message"].as_str().unwrap();
    assert!(!summary.is_empty() && on.answers().await[0].contains(summary), "{heard}");
    on.host.close().await;
}
