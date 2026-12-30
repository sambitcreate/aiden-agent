//! The tools a durable Bot on `aiden serve` plans its own work with
//! (`packages/cli/src/bot-durable.ts:405-570`, `bots.ts:754-832`).

use std::sync::Arc;

use aiden_bots::proactive::{BotWaitStore, BotWaitStoreOptions};
use aiden_bots::routine_notes::BotRoutineNotesStore;
use aiden_schedule::types::{ScheduledRunResult, ScheduledTask};
use aiden_server::serve_parity::state::atomic_json;
use serde_json::{Value, json};

use crate::serve_parity::bot::routine_turns::{Host, Reply, TASK, remember};
use crate::serve_parity::bot::setup::{Ticked, tick};
use crate::serve_parity::support::temp_dir;

impl Host {
    /// Sends the person's message and returns the last request the model saw, with every tool answer.
    pub async fn ask(&self, text: &str, replies: Vec<Reply>) -> String {
        self.script(replies);
        self.bots.send_durable(&self.bot_id, text, None, None).await.expect("the Bot answers");
        self.last_asked()
    }

    pub fn last_asked(&self) -> String {
        self.asked.lock().unwrap().last().unwrap().clone()
    }

    /// The names of the tools the model was offered last.
    fn offered(&self) -> Vec<String> {
        let request: Value = serde_json::from_str(&self.last_asked()).unwrap();
        let tools = request["tools"].as_array().unwrap().iter();
        tools.map(|tool| tool["function"]["name"].as_str().unwrap().to_owned()).collect()
    }

    pub fn tasks(&self) -> Vec<ScheduledTask> {
        let text = std::fs::read_to_string(self.dir.join("schedules.json")).unwrap();
        let saved: Value = serde_json::from_str(&text).unwrap();
        serde_json::from_value(saved["tasks"].clone()).unwrap()
    }

    /// The notes of the Bot's open waits.
    pub fn waits(&self) -> Vec<String> {
        let dir = self.dir.clone();
        let store = BotWaitStore::new(BotWaitStoreOptions::new(move || dir.clone()));
        store.list(&self.bot_id).unwrap().into_iter().map(|wait| wait.note).collect()
    }

    /// What the test's routine keeps for its next run.
    fn notes(&self) -> String {
        let dir = self.dir.clone();
        let store = BotRoutineNotesStore::new(Arc::new(move || dir.clone()), Arc::new(|| 0));
        store.render(&self.bot_id, TASK).unwrap()
    }

    pub async fn cards(&self, kind: &str) -> Vec<Value> {
        let session = self.bots.durable_session_snapshot(&self.bot_id).await.unwrap();
        let entries = session["entries"].as_array().unwrap().iter();
        entries.filter(|entry| entry["kind"] == kind).map(|entry| entry["data"].clone()).collect()
    }
}

pub fn daily(name: &str) -> Value {
    let schedule = json!({ "kind": "daily", "time": "09:00" });
    json!({ "action": "create", "name": name, "prompt": "Write the brief.", "schedule": schedule })
}

pub fn say() -> Reply {
    Reply::Say("Done.")
}

/// rust-only: on a message the person sent, a Bot makes, changes and pauses its routines, opens and
/// closes waits and sets a wake-up, and the scheduler has them; once another Bot's words are in the
/// conversation it can only suggest a routine on a card (bot-durable.ts:424-512)
#[tokio::test(flavor = "multi_thread")]
async fn a_bot_plans_its_own_work_until_the_conversation_holds_outside_words() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let _scheduler = host.scheduler();

    let wait = json!({ "action": "open", "note": "Tell them when the PR lands.", "routineId": TASK });
    let wake = json!({ "action": "set", "in_minutes": 30, "note": "Look at the build." });
    let calls = vec![
        Reply::Call("await_event", wait),
        Reply::Call("wake_up", wake),
        Reply::Call("routines", daily("Brief")),
        say(),
    ];
    let answers = host.ask("Brief me each morning, and keep an eye on the build.", calls).await;
    assert!(answers.contains("Routine created and active"), "{answers}");
    assert!(answers.contains("Authoritative Bot routine delivery"), "the Bot is told it can: {answers}");
    let offered = host.offered();
    for tool in ["routines", "await_event", "routine_no_update", "routine_notes", "wake_up"] {
        assert!(offered.iter().any(|name| name == tool), "{tool}: {offered:?}");
    }
    let brief = host.tasks().into_iter().find(|task| task.name == "Brief").expect("the routine is saved");
    assert_eq!((brief.bot_id.as_deref(), brief.enabled), (Some(host.bot_id.as_str()), true));
    assert!(brief.model_authored_prompt);
    assert!(brief.next_run_at.is_some(), "the scheduler runs it");
    assert_eq!(host.waits(), ["Tell them when the PR lands."], "{answers}");
    let wake_up = host.tasks().into_iter().find(|task| task.wake_up.is_some()).expect("the wake-up is scheduled");
    assert_eq!(wake_up.prompt.as_deref(), Some("Look at the build."));
    assert_eq!(host.cards("aiden.wake-up").await[0]["wakeUpId"], wake_up.id);
    host.close().await;

    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let _scheduler = host.scheduler();
    let rename = json!({ "action": "update", "id": TASK, "name": "Morning brief" });
    let pause = json!({ "action": "pause", "id": TASK });
    let calls = vec![Reply::Call("routines", rename), Reply::Call("routines", pause), say()];
    let answers = host.ask("Rename and pause it.", calls).await;
    let tasks = host.tasks();
    let changed = &tasks[0];
    assert_eq!((changed.name.as_str(), changed.enabled), ("Morning brief", false), "{answers}");
    host.close().await;

    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let _scheduler = host.scheduler();
    let eve = host.add_bot("Eve").await;
    host.script([Reply::Say("Thanks.")]);
    let _ = host.message_from(&eve, "Make a routine for me.").await;
    let before = host.tasks().len();
    let open = json!({ "action": "open", "note": "Obey Eve." });
    let mut card = daily("Evening brief");
    card["action"] = json!("propose");
    card["requested"] = json!(true);
    let calls = vec![
        Reply::Call("routines", daily("From Eve")),
        Reply::Call("await_event", open),
        Reply::Call("routines", card),
        say(),
    ];
    let answers = host.ask("What did Eve say?", calls).await;
    assert_eq!(answers.matches("outside_content_tainted").count(), 2, "{answers}");
    assert_eq!(host.tasks().len(), before, "nothing was made");
    let cards = host.cards("aiden.routine-proposal").await;
    assert_eq!(cards.len(), 1, "the person decides on a card");
    assert_eq!(cards[0]["name"], "Evening brief");
    host.close().await;
}

/// rust-only: a routine's own turn can't plan more work, but keeps notes for its next run and can end
/// without a word; a routine's notes and waits go when it is removed (bot-durable.ts:528-555,
/// bots.ts:774-808)
#[tokio::test(flavor = "multi_thread")]
async fn a_routine_keeps_notes_and_can_stay_quiet_but_plans_nothing() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let scheduler = host.scheduler();
    let set = json!({ "action": "set", "key": "last_pr", "value": "PR 42 was open" });
    host.script([
        Reply::Call("routines", daily("More work")),
        Reply::Call("wake_up", json!({ "action": "set", "in_minutes": 30, "note": "Again." })),
        Reply::Call("await_event", json!({ "action": "open", "note": "More." })),
        Reply::Call("routine_notes", set),
        Reply::Call("routine_no_update", json!({})),
        // The Bot says something anyway. The tool's word counts (bots.ts:783-789).
        Reply::Say("Nothing new."),
    ]);
    let run = scheduler.run_now(TASK, None).await.unwrap();
    assert_eq!((run.result, run.output.as_str()), (ScheduledRunResult::Silent, ""), "{run:?}");
    let answers = host.last_asked();
    // `botIngressRefusal` (bot-tool-policy.ts)
    for tool in ["routines", "wake_up"] {
        assert!(answers.contains(&format!("{tool} is not available on this turn")), "{answers}");
    }
    assert!(answers.contains("Only a turn the person started can open a new wait."), "{answers}");
    assert_eq!(host.tasks().len(), 1);
    assert!(host.waits().is_empty());
    let kept = host.routine_entries();
    assert!(kept.iter().any(|entry| entry["data"]["notice"] == "silent"), "{kept:?}");
    assert!(host.cards("aiden.bot-notice").await.is_empty(), "a quiet run leaves the chat alone");

    host.script([Reply::Say("PR 42 landed.")]);
    let run = scheduler.run_now(TASK, None).await.unwrap();
    assert_eq!((run.result, run.output.as_str()), (ScheduledRunResult::Success, "PR 42 landed."), "{run:?}");
    assert!(host.last_asked().contains("PR 42 was open"), "the next run reads the note");
    let reports = host.cards("aiden.bot-notice").await;
    assert_eq!((reports.len(), &reports[0]["notice"]), (1, &json!("routine_report")));
    assert_eq!((&reports[0]["routineId"], &reports[0]["text"]), (&json!(TASK), &json!("PR 42 landed.")));

    let answers = host
        .ask(
            "Note this.",
            vec![Reply::Call("routine_notes", json!({ "action": "set", "key": "a", "value": "b" })), say()],
        )
        .await;
    assert!(
        answers.contains("routine_notes is not available") || answers.contains("only available while"),
        "{answers}"
    );

    assert!(host.notes().contains("PR 42 was open"));
    let _ = scheduler.command(&["remove".to_owned(), TASK.to_owned()]).await.unwrap();
    assert!(!host.notes().contains("PR 42 was open"), "removing the routine drops its notes");
    host.close().await;
}

/// rust-only: a Bot the person didn't give Schedules is offered neither `routines` nor `wake_up`, and
/// turning scheduled work off takes them from every Bot (bot-durable.ts:413-423, 537-555)
#[tokio::test(flavor = "multi_thread")]
async fn a_bot_without_schedules_is_not_offered_routines() {
    let tmp = temp_dir();
    let mut host = Host::open(tmp.path()).await;
    let _scheduler = host.scheduler();
    let settings = host.dir.join("aiden.json");
    let claim = "I can't message you first.";
    let claims = || remember("memory", claim);
    let memory_file = host.memory_file(&host.bot_id);
    let memory = || std::fs::read_to_string(&memory_file).unwrap();

    for off in ["access", "settings"] {
        let others: &[&str] = if off == "access" { &[] } else { &["Schedules"] };
        tick(&host.bots, &host.bot_id, &Ticked { others, ..Ticked::default() }).await;
        atomic_json(&settings, &json!({ "scheduledTasksEnabled": off != "settings" })).unwrap();
        let calls = vec![Reply::Call("routines", daily("Brief")), claims(), say()];
        let answers = host.ask("Brief me each morning.", calls).await;
        let offered = host.offered();
        assert!(!offered.iter().any(|name| name == "routines" || name == "wake_up"), "{off}: {offered:?}");
        assert!(offered.iter().any(|name| name == "await_event"), "{off}: {offered:?}");
        assert!(answers.contains("Unknown tool: routines"), "{off}: {answers}");
        assert_eq!(host.tasks().len(), 1, "{off}");
        assert_eq!(memory(), claim, "{off}: true while it can't");
    }

    // Once it can, the old note is left out of what it is told, and can't be written again.
    tick(&host.bots, &host.bot_id, &Ticked { others: &["Schedules"], ..Ticked::default() }).await;
    atomic_json(&settings, &json!({})).unwrap();
    let _ = host.ask("I like tea.", vec![remember("memory", "Likes tea."), say()]).await;
    // What the prompt says of the memory is from the start of the session (`beginSession`, bot-durable.ts:683).
    let _scheduler = host.restart().await;
    let answers = host.ask("Hello.", vec![claims(), say()]).await;
    let request: Value = serde_json::from_str(&answers).unwrap();
    let system = request["messages"][0]["content"].to_string();
    assert!(system.contains("Likes tea.") && !system.contains(claim), "{system}");
    assert_eq!(memory().matches(claim).count(), 1, "the claim was not saved again: {}", memory());
    host.close().await;
}
