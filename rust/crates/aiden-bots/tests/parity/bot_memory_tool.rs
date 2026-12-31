//! port-of: main/services/bot-memory/tool.test.ts

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use aiden_bots::memory::recall::bot_recall_tool_entry;
use aiden_bots::memory::service::{BotMemoryRuntime, create_bot_memory_service};
use aiden_bots::memory::store::FileBotMemoryStore;
use aiden_bots::memory::support::{
    FauxModels, HoldNextRead, TestHarness, TestHarnessOptions, faux_assistant_text, faux_tool_call, faux_tool_use,
    open_bot_harness, step_value,
};
use aiden_bots::memory::tool::{
    BOT_MEMORY_TOOL_NAME, BotMemoryToolOptions, TurnAllows, bot_ingress_allows_tool, bot_memory_allowed,
    bot_memory_tool_entry, create_bot_memory_tool, with_bot_memory_ingress, with_bot_memory_ingress_for,
};
use aiden_bots::memory::transcript::{CancelSignal, ContentPart, MemoryTool, PI_USER_KIND};
use serde_json::{Value, json};
use tempfile::TempDir;

const BOT: &str = "bot-1";

fn memory_for() -> (TempDir, Arc<dyn BotMemoryRuntime>, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let memory_dir = root.join("bots").join(BOT).join("memory");
    fs::create_dir_all(&memory_dir).unwrap();
    let store = Arc::new(FileBotMemoryStore::new(&root));
    let memory = create_bot_memory_service(store);
    (dir, memory, memory_dir.join("MEMORY.md"))
}

fn access(memory: &Arc<dyn BotMemoryRuntime>) -> Arc<dyn aiden_bots::memory::service::BotMemoryAccess> {
    BotMemoryRuntime::as_access(Arc::clone(memory))
}

fn harness_with(memory: &Arc<dyn BotMemoryRuntime>, faux: FauxModels) -> TestHarness {
    let entry = bot_memory_tool_entry(BOT, access(memory), BotMemoryToolOptions::default());
    open_bot_harness(
        TestHarnessOptions::new(BOT, faux)
            .with_tools(vec![entry])
            .with_turn_allows(with_bot_memory_ingress(Arc::new(bot_ingress_allows_tool))),
    )
}

fn memory_results(conversation: &aiden_bots::memory::support::TestConversation) -> Vec<(bool, Value)> {
    conversation
        .tool_results()
        .into_iter()
        .filter(|result| result.tool_name == BOT_MEMORY_TOOL_NAME)
        .map(|result| {
            let text = match result.content {
                aiden_bots::memory::transcript::MessageContent::Text(text) => text,
                aiden_bots::memory::transcript::MessageContent::Parts(parts) => parts
                    .iter()
                    .filter_map(|part| match part {
                        ContentPart::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(""),
            };
            (result.is_error, serde_json::from_str(&text).unwrap_or(Value::Null))
        })
        .collect()
}

fn filler() -> Vec<String> {
    (0..10).map(|index| format!("{} {}", char::from(b'A' + index), "x".repeat(435))).collect()
}

const NEW_FACT: &str = "Weekly meal plan is vegetarian except Fridays.";

/// ts: one batch frees space and adds in a single call
#[test]
fn one_batch_frees_space_and_adds_in_a_single_call() {
    let (_dir, memory, memory_file) = memory_for();
    fs::write(&memory_file, filler().join("\n§\n")).unwrap();
    let faux = FauxModels::new(vec![
        step_value(faux_tool_use(vec![faux_tool_call(
            BOT_MEMORY_TOOL_NAME,
            json!({
                "target": "memory",
                "operations": [
                    {"action": "remove", "match": format!("A {}", "x".repeat(12))},
                    {"action": "add", "content": NEW_FACT}
                ]
            }),
        )])),
        step_value(faux_assistant_text("Saved.")),
    ]);
    let harness = harness_with(&memory, faux);
    harness.conversation.submit_input("Remember the meal plan.", None).wait();
    let results = memory_results(&harness.conversation);
    let (is_error, result) = results.first().expect("one bot_memory result");
    assert_eq!(*is_error, false);
    assert_eq!(result.get("ok").and_then(Value::as_bool), Some(true));
    assert_eq!(result.get("changed").and_then(Value::as_u64), Some(2));
    let texts: Vec<String> = fs::read_to_string(&memory_file).unwrap().split("\n§\n").map(ToOwned::to_owned).collect();
    let mut expected: Vec<String> = filler().into_iter().skip(1).collect();
    expected.push(NEW_FACT.to_owned());
    assert_eq!(texts, expected);
    harness.close();
}

/// ts: an add that would overflow is refused with the store's entries
#[test]
fn an_add_that_would_overflow_is_refused_with_the_stores_entries() {
    let (_dir, memory, memory_file) = memory_for();
    fs::write(&memory_file, filler().join("\n§\n")).unwrap();
    let faux = FauxModels::new(vec![
        step_value(faux_tool_use(vec![faux_tool_call(
            BOT_MEMORY_TOOL_NAME,
            json!({"target": "memory", "operations": [{"action": "add", "content": NEW_FACT}]}),
        )])),
        step_value(faux_assistant_text("It is full.")),
    ]);
    let harness = harness_with(&memory, faux);
    harness.conversation.submit_input("Remember the meal plan.", None).wait();
    let results = memory_results(&harness.conversation);
    let (is_error, result) = results.first().expect("one bot_memory result");
    assert_eq!(*is_error, true);
    assert_eq!(result.get("code").and_then(Value::as_str), Some("over_budget"));
    let entries: Vec<String> = result
        .get("entries")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .map(ToOwned::to_owned)
        .collect();
    assert_eq!(entries, filler());
    assert!(result.get("error").and_then(Value::as_str).unwrap_or_default().contains("Retry as ONE call"));
    assert_eq!(fs::read_to_string(&memory_file).unwrap(), filler().join("\n§\n"), "nothing was written");
    harness.close();
}

/// ts: a routine turn lists bot_memory like a person turn but its call is refused with the reason
#[test]
fn a_routine_turn_lists_bot_memory_like_a_person_turn_but_its_call_is_refused_with_the_reason() {
    let (_dir, memory, memory_file) = memory_for();
    let offered: Arc<std::sync::Mutex<Vec<Vec<String>>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let offered_a = Arc::clone(&offered);
    let faux = FauxModels::new(vec![
        Arc::new(move |request: &aiden_bots::memory::support::FauxRequest| {
            offered_a.lock().unwrap().push(request.tool_names());
            Ok(faux_assistant_text("Morning brief."))
        }),
        Arc::new({
            let offered = Arc::clone(&offered);
            move |request: &aiden_bots::memory::support::FauxRequest| {
                offered.lock().unwrap().push(request.tool_names());
                Ok(faux_tool_use(vec![faux_tool_call(
                    BOT_MEMORY_TOOL_NAME,
                    json!({"target": "memory", "operations": [{"action": "add", "content": "Injected."}]}),
                )]))
            }
        }),
        step_value(faux_assistant_text("Done.")),
        Arc::new({
            let offered = Arc::clone(&offered);
            move |request: &aiden_bots::memory::support::FauxRequest| {
                offered.lock().unwrap().push(request.tool_names());
                Ok(faux_assistant_text("Hi!"))
            }
        }),
    ]);
    let harness = harness_with(&memory, faux);
    harness.conversation.submit_typed_input("Run the brief.", Some("routine:task-1:1000"), PI_USER_KIND, None).wait();
    harness.conversation.submit_typed_input("Run again.", Some("routine:task-1:2000"), PI_USER_KIND, None).wait();
    harness.conversation.submit_input("Hello", Some("desktop-1")).wait();
    assert_eq!(
        *offered.lock().unwrap(),
        vec![
            vec![BOT_MEMORY_TOOL_NAME.to_owned()],
            vec![BOT_MEMORY_TOOL_NAME.to_owned()],
            vec![BOT_MEMORY_TOOL_NAME.to_owned()]
        ]
    );
    let results = harness.conversation.tool_results();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].is_error, true, "a forced call on a routine turn is blocked");
    assert!(
        results[0].text.contains("not available on this turn: memory is saved only on turns that answer the person")
    );
    assert_eq!(fs::exists(&memory_file).unwrap(), false, "nothing reached memory");
    harness.close();
}

/// ts: a call aborted while its save reads memory is not published
#[test]
fn a_call_aborted_while_its_save_reads_memory_is_not_published() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let memory_dir = root.join("bots").join(BOT).join("memory");
    fs::create_dir_all(&memory_dir).unwrap();
    let memory_file = memory_dir.join("MEMORY.md");
    let hold = HoldNextRead::new();
    let store = FileBotMemoryStore::new(&root).with_read_hook(hold.hook());
    let memory = create_bot_memory_service(Arc::new(store));
    hold.arm();
    let tool = create_bot_memory_tool(BOT, access(&memory), BotMemoryToolOptions::default());
    let controller = CancelSignal::new();
    let call_signal = controller.clone();
    let call = thread::spawn(move || {
        tool.execute(
            "call-1",
            &json!({"target": "memory", "operations": [{"action": "add", "content": "Prefers short answers."}]}),
            &call_signal,
        )
    });
    hold.wait_reached();
    controller.abort_with_reason("The turn stopped.");
    hold.resume();
    let result = call.join().unwrap();
    let error = result.expect_err("the aborted call fails");
    assert!(error.to_string().contains("The turn stopped"));
    assert_eq!(fs::exists(&memory_file).unwrap(), false, "nothing reached memory");
}

/// ts: Bot-message inputs cannot write memory
#[test]
fn bot_message_inputs_cannot_write_memory() {
    assert_eq!(bot_memory_allowed(&[Some("bot:J:1:00112233-4455-4677-8899-aabbccddeeff")]), false);
    assert_eq!(bot_memory_allowed(&[Some("botreply:00112233-4455-4677-8899-aabbccddeeff")]), false);
}

/// ts: recall defers to base ingress except for unknown inputs and Bot-message prefixes
#[test]
fn recall_defers_to_base_ingress_except_for_unknown_inputs_and_bot_message_prefixes() {
    let base_calls: Arc<std::sync::Mutex<Vec<Vec<Option<String>>>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = Arc::clone(&base_calls);
    let base = Arc::new(move |_name: &str, request_ids: &[Option<&str>]| {
        recorded.lock().unwrap().push(request_ids.iter().map(|id| id.map(ToOwned::to_owned)).collect());
        false
    });
    let ingress = with_bot_memory_ingress(base);
    assert_eq!(ingress("bot_recall", &[Some("routine:brief:1")]), false, "the wrapper must not bypass a base refusal");
    assert_eq!(*base_calls.lock().unwrap(), vec![vec![Some("routine:brief:1".to_owned())]]);
    let cases: Vec<Vec<Option<&str>>> = vec![
        vec![],
        vec![Some("bot:")],
        vec![Some("botreply:")],
        vec![None, Some("bot:malformed")],
        vec![Some("botreply:malformed")],
    ];
    for request_ids in cases {
        assert_eq!(with_bot_memory_ingress(Arc::new(|_, _| true))("bot_recall", &request_ids), false);
        assert_eq!(bot_memory_allowed(&request_ids), false);
    }
    assert_eq!(bot_memory_allowed(&[None, Some("tg:1")]), false, "a retired-channel input");
    assert_eq!(bot_memory_allowed(&[None]), true, "one unnamed person input is known provenance");
    assert_eq!(with_bot_memory_ingress(Arc::new(bot_ingress_allows_tool))("bot_recall", &[Some("intro:hello")]), false);
}

/// rust-only: a peer's turn never writes memory, whatever its request ids look like
#[test]
fn a_peers_turn_never_writes_memory_whatever_its_request_ids_look_like() {
    let allow = || -> TurnAllows { Arc::new(|_, _| true) };
    assert!(with_bot_memory_ingress_for(allow(), false)("bot_memory", &[Some("desk-1")]));
    assert!(!with_bot_memory_ingress_for(allow(), true)("bot_memory", &[Some("desk-1")]));
}

/// ts: a routine can recall person history while memory writes remain withheld
#[test]
fn a_routine_can_recall_person_history_while_memory_writes_remain_withheld() {
    let (_dir, memory, _memory_file) = memory_for();
    let offered: Arc<std::sync::Mutex<Vec<Vec<String>>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let offered_step = Arc::clone(&offered);
    let faux = FauxModels::new(vec![
        step_value(faux_assistant_text("I will remember the Lisbon trip.")),
        Arc::new(move |request: &aiden_bots::memory::support::FauxRequest| {
            offered_step.lock().unwrap().push(request.tool_names());
            Ok(faux_tool_use(vec![faux_tool_call("bot_recall", json!({"query": "Lisbon"}))]))
        }),
        step_value(faux_assistant_text("Here is your brief.")),
    ]);
    let entry = bot_memory_tool_entry(BOT, access(&memory), BotMemoryToolOptions::default());
    let harness = open_bot_harness(
        TestHarnessOptions::new(BOT, faux)
            .with_tools(vec![entry, bot_recall_tool_entry()])
            .with_turn_allows(with_bot_memory_ingress(Arc::new(bot_ingress_allows_tool))),
    );
    harness.conversation.submit_input("My Lisbon trip is next week.", None).wait();
    harness.conversation.submit_typed_input("Prepare my brief", Some("routine:brief:1"), PI_USER_KIND, None).wait();
    assert_eq!(offered.lock().unwrap().len(), 1);
    let names = offered.lock().unwrap().first().cloned().unwrap_or_default();
    assert!(names.contains(&"bot_recall".to_owned()));
    assert!(names.contains(&"bot_memory".to_owned()), "memory stays declared; ingress refuses its calls");
    let results = harness.conversation.tool_results();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].tool_name, "bot_recall");
    assert_eq!(results[0].is_error, false);
    let recalled: Value = serde_json::from_str(&results[0].text).unwrap();
    assert_eq!(recalled.get("ok").and_then(Value::as_bool), Some(true));
    let some_person = recalled
        .get("results")
        .and_then(Value::as_array)
        .map(|results| {
            results.iter().any(|result| {
                result.get("from").and_then(Value::as_str) == Some("person")
                    && result
                        .get("excerpt")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .contains("My Lisbon trip is next week.")
            })
        })
        .unwrap_or(false);
    assert!(some_person);
    harness.close();
}

fn save_with(tool: &Arc<dyn MemoryTool>, target: &str, content: &str) -> (bool, Value) {
    let result = tool
        .execute(
            "call",
            &json!({"target": target, "operations": [{"action": "add", "content": content}]}),
            &CancelSignal::new(),
        )
        .unwrap();
    let text = match result.content.first() {
        Some(ContentPart::Text { text }) => text.clone(),
        _ => String::new(),
    };
    (result.is_error, serde_json::from_str(&text).unwrap_or(Value::Null))
}

/// ts: while the Bot has routines, a note saying it can't schedule or message first is refused
#[test]
fn while_the_bot_has_routines_a_note_saying_it_cant_schedule_or_message_first_is_refused() {
    let (_dir, memory, memory_file) = memory_for();
    let asked = Arc::new(AtomicUsize::new(0));
    let asked_check = Arc::clone(&asked);
    let tool = create_bot_memory_tool(
        BOT,
        access(&memory),
        BotMemoryToolOptions::default().with_can_schedule(Arc::new(move || {
            asked_check.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        })),
    );
    for note in [
        "I cannot self-schedule; ask the person to set a calendar nudge instead.",
        "I can’t start a conversation on my own.",
        "Cannot self-schedule or run on a timer.",
        "I'm unable to message you first.",
        "The bot doesn't have the ability to schedule future check-ins.",
    ] {
        let (is_error, result) = save_with(&tool, "memory", note);
        assert_eq!(is_error, true, "{note}");
        assert!(result.get("error").and_then(Value::as_str).unwrap_or_default().contains("routines tool"), "{note}");
    }
    let (user_refused, _) =
        save_with(&tool, "user", "I can't reach out first, so the person messages me each morning.");
    assert_eq!(user_refused, true);
    assert_eq!(fs::exists(&memory_file).unwrap(), false, "nothing was saved");
    let asked_for_claims = asked.load(Ordering::SeqCst);

    // Facts about the person, and true notes about other limits, still save without asking.
    assert_eq!(save_with(&tool, "user", "Can't start conversations at work before 10 AM.").0, false);
    assert_eq!(save_with(&tool, "memory", "I can't see their Outlook calendar yet.").0, false);
    assert_eq!(
        asked.load(Ordering::SeqCst),
        asked_for_claims,
        "only an entry that makes the claim asks about routines"
    );

    // Replacing an entry with the claim is refused too; removing the claim works.
    let replaced = tool
        .execute(
            "call",
            &json!({"target": "memory", "operations": [{"action": "replace", "match": "Outlook", "content": "I can't schedule follow-up messages."}]}),
            &CancelSignal::new(),
        )
        .unwrap();
    assert_eq!(replaced.is_error, true);
    assert!(fs::read_to_string(&memory_file).unwrap().contains("Outlook"));
}

/// ts: a note that it can't schedule is refused when Aiden can't tell whether the Bot has routines
#[test]
fn a_note_that_it_cant_schedule_is_refused_when_aiden_cant_tell_whether_the_bot_has_routines() {
    let (_dir, memory, memory_file) = memory_for();
    let tool = create_bot_memory_tool(
        BOT,
        access(&memory),
        BotMemoryToolOptions::default().with_can_schedule(Arc::new(|| {
            Err(aiden_bots::memory::types::BotMemoryError::Tool("access unavailable".to_owned()))
        })),
    );
    let (is_error, _) = save_with(&tool, "memory", "I cannot self-schedule.");
    assert_eq!(is_error, true);
    assert_eq!(fs::exists(&memory_file).unwrap(), false);
}

/// ts: a Bot without routines may keep a note that it can't schedule
#[test]
fn a_bot_without_routines_may_keep_a_note_that_it_cant_schedule() {
    let (_dir, memory, memory_file) = memory_for();
    let tool = create_bot_memory_tool(
        BOT,
        access(&memory),
        BotMemoryToolOptions::default().with_can_schedule(Arc::new(|| Ok(false))),
    );
    let (is_error, _) = save_with(&tool, "memory", "I cannot self-schedule.");
    assert_eq!(is_error, false);
    assert!(fs::read_to_string(&memory_file).unwrap().contains("cannot self-schedule"));
}

/// Rust-only: the memory and recall tools are declared to the model byte for byte as the TypeScript declares them
#[test]
fn the_memory_tools_are_declared_as_electron_declares_them() {
    use aiden_bots::memory::recall::create_bot_recall_tool;
    let golden: Value = serde_json::from_str(include_str!("../fixtures/bot-memory-tools.json")).unwrap();
    let (_dir, memory, _) = memory_for();
    let declared = |tool: std::sync::Arc<dyn aiden_bots::memory::transcript::MemoryTool>| {
        let tool = tool.declaration();
        json!({"name": tool.name, "description": tool.description, "parameters": tool.parameters}).to_string()
    };
    let memory_tool = |options| declared(create_bot_memory_tool(BOT, access(&memory), options));
    assert_eq!(memory_tool(BotMemoryToolOptions::default()), golden["memory"].to_string());
    assert_eq!(memory_tool(BotMemoryToolOptions::default().add_only()), golden["memoryAddOnly"].to_string());
    let recall =
        create_bot_recall_tool(std::sync::Arc::new(|| Ok(Vec::new())), std::sync::Arc::new(|_: &[String]| Vec::new()));
    assert_eq!(declared(recall), golden["recall"].to_string());
}

/// ts: renderBotMemorySection filters stale cannot-schedule entries once scheduling is enabled
/// rust-only: old notes saying it can't schedule stay out of the prompt while the Bot can, and out of
/// the usage it shows (bot-memory/prompt.ts:46-56)
#[test]
fn a_bot_that_can_schedule_is_not_shown_its_old_notes_that_it_cant() {
    use aiden_bots::memory::prompt::render_bot_memory_section;
    let (_dir, memory, memory_file) = memory_for();
    fs::write(&memory_file, "I cannot self-schedule.\n\u{a7}\nUses Outlook.").unwrap();
    // About the person, "can't" with no subject says nothing of the Bot.
    let about = "Can't message me first thing.\n\u{a7}\nThe bot can't message first.";
    fs::write(memory_file.with_file_name("USER.md"), about).unwrap();
    let loaded = memory.snapshot(BOT).unwrap();
    let kept = ["Uses Outlook.", "Can't message me first thing."];
    let stale = ["I cannot self-schedule.", "The bot can't message first."];

    let without = render_bot_memory_section(&loaded, true, false);
    for note in kept.iter().chain(&stale) {
        assert!(without.contains(note), "{note}: {without}");
    }
    let with = render_bot_memory_section(&loaded, true, true);
    for (note, shown) in kept.map(|note| (note, true)).into_iter().chain(stale.map(|note| (note, false))) {
        assert_eq!(with.contains(note), shown, "{note}: {with}");
    }
    assert!(with.contains(" \u{2014} 13/"), "usage counts only what is shown: {with}");

    // Nothing else saved: no snapshot at all.
    fs::write(&memory_file, "I cannot self-schedule.").unwrap();
    fs::remove_file(memory_file.with_file_name("USER.md")).unwrap();
    memory.mark_stale(BOT);
    let section = render_bot_memory_section(&memory.snapshot(BOT).unwrap(), false, true);
    assert_eq!(section, "");
}
