//! The person's hooks in a Bot's turn, beyond main's own cases (hk1 to hk6).

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolFailure, ToolUpdates};
use aiden_bot_runtime::bot_extension::BotHookDeps;
use aiden_bot_runtime::bot_proactive_tools::call_turn_read_outside;
use aiden_bot_runtime::durable_harness::{ASSISTANT_ENTRY_KIND, DurableRegistry, EntryRecord, SubmitInput};
use aiden_bot_runtime::live_projection::{
    LiveTranscriptEntry, create_bot_transcript_checkpoint, project_bot_transcript_full,
};
use aiden_bot_runtime::tools::{BotToolCall, BotToolCandidate, BotToolReplay};
use aiden_hooks::{
    HookDispatchContext, HookDispatcher, HookEvent, HookOutcome, HookPayload, HookPermissionDecision, HookScope,
};
use serde_json::{Value, json};

use super::{
    BOT, CountingTool, FakeHooks, FauxModels, finish, install_runtime, one_call, open_runtime_harness, result_text_of,
    runs, runtime_recording, script_turn, tool_results_with_tool, with_runtime_hooks,
};
use super::{faux_text, unsafe_tool, wait_until};

fn keep_going_once() -> Arc<FakeHooks> {
    FakeHooks::single(HookEvent::Stop, |payload| HookOutcome {
        continue_turn: Some(payload.stop_hook_active == Some(false)),
        reason_for_model: Some("<hook-data>run the tests</hook-data>".to_owned()),
        ran_hooks: vec!["checks".to_owned()],
        ..HookOutcome::default()
    })
}

/// rust-only: a Stop hook's instruction is a message of the chat, after the answer it follows, and the
/// next answer reads both (`concludeAnswer`, Pi Durable generation.js)
#[tokio::test]
async fn a_stop_hooks_instruction_is_saved_after_the_answer_it_follows() {
    let (_asked, config) = runtime_recording(Vec::new(), None);
    let config = with_runtime_hooks(config, keep_going_once(), "/bots/bot-1");
    let (registry, _handle) = install_runtime(config).await;
    let models = super::CaptureModels::new(vec![faux_text("first"), faux_text("second")]);
    let (harness, root) = open_runtime_harness(models.clone(), registry);
    assert_eq!(finish(&root, SubmitInput::input("go")).await.status, "done");
    let said: Vec<(String, String)> = root
        .all_entries()
        .unwrap()
        .into_iter()
        .filter(|entry| entry.kind == "pi.user" || entry.kind == ASSISTANT_ENTRY_KIND)
        .map(|entry| {
            let text = entry.model[0]["content"].as_str().map(str::to_owned);
            (entry.kind, text.unwrap_or_else(|| result_text_of(&entry.model[0])))
        })
        .collect();
    let next = "[Aiden hook] Stop hook checks asked you to keep going before you finish:\n\
                <hook-data>run the tests</hook-data>";
    let expected = [("pi.user", "go"), ("pi.assistant", "first"), ("pi.user", next), ("pi.assistant", "second")];
    assert_eq!(said, expected.map(|(kind, text)| (kind.to_owned(), text.to_owned())));
    let read = serde_json::to_string(&models.messages()[1]).unwrap();
    assert!(read.contains("first") && read.contains("run the tests"), "{read}");
    harness.close().await.unwrap();
}

/// rust-only: an instruction of a Stop hook is not the person speaking, so what the turn read before it
/// still counts as outside content
#[tokio::test]
async fn a_stop_hooks_instruction_does_not_hide_what_the_turn_read() {
    let fetch = Arc::new(CountingTool::new("web_fetch"));
    let (_asked, config) = runtime_recording(vec![unsafe_tool(&fetch)], None);
    let config = with_runtime_hooks(config, keep_going_once(), "/bots/bot-1");
    let (registry, _handle) = install_runtime(config).await;
    let models = FauxModels::new(vec![one_call("1", "web_fetch"), faux_text("first"), faux_text("second")]);
    let (harness, root) = open_runtime_harness(models, registry);
    finish(&root, SubmitInput::input("go")).await;
    let mut entries = root.all_entries().unwrap();
    entries.reverse();
    let hook_text = entries.iter().position(|entry| entry.kind == "pi.user").unwrap();
    let from_hook = entries[..=hook_text].to_vec();
    let mut call = BotToolCall::new("c", aiden_bot_runtime::error::BotSignal::new());
    call.full_entries = Some(Arc::new(move || Ok(from_hook.clone())));
    assert!(!call_turn_read_outside(&call), "nothing outside since the instruction");
    call.full_entries = Some(Arc::new(move || Ok(entries.clone())));
    assert!(call_turn_read_outside(&call), "the fetched page came before the instruction");
    harness.close().await.unwrap();
}

/// rust-only: a message the person sends while a Stop hook runs is answered instead of the hook's
/// instruction, as in Pi Durable
#[tokio::test]
async fn a_message_that_waits_is_answered_instead_of_the_hooks_instruction() {
    let registry = DurableRegistry::new();
    let asked = Arc::new(Mutex::new(0));
    registry.on_answer(Arc::new(move |conversation, _answer| {
        let asked = Arc::clone(&asked);
        Box::pin(async move {
            let first = {
                let mut asked = asked.lock().unwrap();
                *asked += 1;
                *asked == 1
            };
            if !first {
                return None;
            }
            conversation.submit(SubmitInput::input("wait, also this").with_when_busy("steer")).await.unwrap();
            Some("hook text".to_owned())
        })
    }));
    let models = FauxModels::new(vec![faux_text("first"), faux_text("second")]);
    let (harness, root) = open_runtime_harness(models.clone(), registry);
    assert_eq!(finish(&root, SubmitInput::input("go")).await.status, "done");
    assert_eq!(models.calls(), 2);
    let entries = root.all_entries().unwrap();
    let said = serde_json::to_string(&entries.iter().map(|entry| &entry.model).collect::<Vec<_>>()).unwrap();
    assert!(said.contains("wait, also this") && !said.contains("hook text"), "{said}");
    harness.close().await.unwrap();
}

/// rust-only: Stop pressed while a Stop hook runs ends the turn; the answer is kept as a stopped one
#[tokio::test]
async fn a_turn_stopped_during_a_stop_hook_keeps_its_answer_and_ends() {
    let registry = DurableRegistry::new();
    let waiting = Arc::new(tokio::sync::Notify::new());
    let entered = Arc::clone(&waiting);
    registry.on_answer(Arc::new(move |_, answer| {
        let entered = Arc::clone(&entered);
        Box::pin(async move {
            entered.notify_one();
            answer.signal.cancelled().await;
            Some("too late".to_owned())
        })
    }));
    let models = FauxModels::new(vec![faux_text("first"), faux_text("second")]);
    let (harness, root) = open_runtime_harness(models.clone(), registry);
    let sent = root.submit(SubmitInput::input("go")).await.unwrap();
    waiting.notified().await;
    root.abort().await.unwrap();
    assert_eq!(sent.wait().await.unwrap().status, "unanswered");
    assert_eq!(models.calls(), 1);
    let entries = root.all_entries().unwrap();
    let answers: Vec<&Value> =
        entries.iter().filter(|entry| entry.kind == ASSISTANT_ENTRY_KIND).map(|entry| &entry.model[0]).collect();
    assert_eq!(answers.len(), 1);
    assert_eq!(result_text_of(answers[0]), "first");
    assert_eq!(answers[0]["stopReason"], "aborted");
    harness.close().await.unwrap();
}

/// rust-only: each compaction and the request after it run their hooks, not only the first. With one key
/// for the whole chat the dispatcher answered the later ones from its cache
#[tokio::test]
async fn every_compaction_runs_its_hooks() {
    let (_asked, config) = runtime_recording(Vec::new(), None);
    let hooks =
        FakeHooks::new(|_, _| None, |event, _| matches!(event, HookEvent::PreCompact | HookEvent::SessionStart));
    let mut config = with_runtime_hooks(config, Arc::clone(&hooks), "/bots/bot-1");
    config.before_compact = Some(Arc::new(|_, _, _, _| Box::pin(async { Ok(Some("Kept.".to_owned())) })));
    let (registry, handle) = install_runtime(config).await;
    let long = |text: &str| format!("{text} {}", "Some background. ".repeat(60));
    let models = FauxModels::new((0..6).map(|index| faux_text(&long(&index.to_string()))).collect());
    let (harness, root) = open_runtime_harness(models, registry);
    for round in 0..3 {
        finish(&root, SubmitInput::input(long("Hello."))).await;
        finish(&root, SubmitInput::input(long("More."))).await;
        if round < 2 {
            handle.compact_with_hooks(&root, "threshold").await.unwrap();
        }
    }
    wait_until(|| hooks.runs().iter().filter(|run| run.event == HookEvent::PreCompact).count() == 2).await;
    let ran = hooks.runs();
    let starts: Vec<Option<String>> =
        ran.iter().filter(|run| run.event == HookEvent::SessionStart).map(|run| run.payload.source.clone()).collect();
    assert_eq!(starts, ["startup", "compact", "compact"].map(|source| Some(source.to_owned())));
    let keys: HashSet<&Option<String>> = ran.iter().map(|run| &run.key).collect();
    assert_eq!(keys.len(), ran.len(), "{ran:?}");
    harness.close().await.unwrap();
}

struct FailingTool(aiden_json::Value);

#[async_trait::async_trait]
impl AgentTool for FailingTool {
    fn name(&self) -> &str {
        "deploy"
    }
    fn description(&self) -> &str {
        "Fails."
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.0
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: aiden_json::Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        Err(ToolFailure("The server said no.".to_owned()))
    }
}

/// rust-only: afterTool runs for every result a tool made, its errors too (bot-extension.ts:2245-2281)
#[tokio::test]
async fn posttooluse_runs_when_the_tool_fails() {
    let parameters = aiden_bot_runtime::tools::to_aiden(&json!({ "type": "object", "properties": {} }));
    let candidate = BotToolCandidate::new(Arc::new(FailingTool(parameters)), Some(BotToolReplay::Unsafe));
    let (_asked, config) = runtime_recording(vec![candidate], None);
    let hooks = FakeHooks::single(HookEvent::PostToolUse, |_| HookOutcome {
        additional_context: Some("<hook-data>POST-CONTEXT</hook-data>".to_owned()),
        ..HookOutcome::default()
    });
    let config = with_runtime_hooks(config, Arc::clone(&hooks), "/bots/bot-1");
    let (registry, _handle) = install_runtime(config).await;
    let models = FauxModels::new(vec![one_call("1", "deploy"), faux_text("It failed.")]);
    let (harness, root) = open_runtime_harness(models, registry);
    finish(&root, SubmitInput::input("go")).await;
    let results = tool_results_with_tool(&root);
    assert_eq!(results[0]["isError"], true);
    let text = result_text_of(&results[0]);
    assert!(text.contains("The server said no.") && text.contains("POST-CONTEXT"), "{text}");
    let ran = hooks.runs();
    assert_eq!(ran.len(), 1);
    assert_eq!(ran[0].payload.tool_response.as_ref().unwrap()["is_error"], true);
    harness.close().await.unwrap();
}

/// rust-only: PostToolUse sees codemode and each call its script makes; PreToolUse only the calls
/// (bot-extension.ts:2245-2281, authorizeTool)
#[tokio::test]
async fn a_scripts_calls_and_the_script_itself_reach_posttooluse() {
    let read = Arc::new(CountingTool::new("docs__read"));
    let (asked, config) = runtime_recording(vec![unsafe_tool(&read).mcp()], None);
    let hooks = FakeHooks::new(|_, _| None, |event, _| matches!(event, HookEvent::PreToolUse | HookEvent::PostToolUse));
    let config = with_runtime_hooks(config, Arc::clone(&hooks), "/bots/bot-1");
    script_turn(asked, config, "text(await tools.docs__read({ text: 'notes' }))", None).await;
    let ran: Vec<(HookEvent, Option<String>)> =
        hooks.runs().into_iter().map(|run| (run.event, run.payload.aiden_tool_name)).collect();
    let expected = [
        (HookEvent::PreToolUse, "docs__read"),
        (HookEvent::PostToolUse, "docs__read"),
        (HookEvent::PostToolUse, "codemode"),
    ];
    assert_eq!(ran, expected.map(|(event, tool)| (event, Some(tool.to_owned()))));
}

/// rust-only: the Bot's folder can't be read, so a call one of its hooks could match doesn't run
/// (bot-extension.ts:1880-1883)
#[tokio::test]
async fn without_the_bots_folder_a_matched_call_does_not_run() {
    for (matched, ran) in [(true, 0), (false, 1)] {
        let tool = Arc::new(CountingTool::new("lookup"));
        let (_asked, config) = runtime_recording(vec![unsafe_tool(&tool)], None);
        let hooks = FakeHooks::new(|_, _| None, move |event, _| matched && event == HookEvent::PreToolUse);
        let mut config = with_runtime_hooks(config, Arc::clone(&hooks), "/bots/bot-1");
        config.hooks.as_mut().unwrap().cwd = Arc::new(|_| Box::pin(async { Err("the folder is gone".to_owned()) }));
        let (registry, _handle) = install_runtime(config).await;
        let models = FauxModels::new(vec![one_call("1", "lookup"), faux_text("understood")]);
        let (harness, root) = open_runtime_harness(models, registry);
        finish(&root, SubmitInput::input("go")).await;
        assert_eq!(runs(&tool), ran, "matched: {matched}");
        assert!(hooks.runs().is_empty());
        let text = result_text_of(&tool_results_with_tool(&root)[0]);
        assert_eq!(text.contains("the folder is gone"), matched, "{text}");
        harness.close().await.unwrap();
    }
}

/// rust-only: a folder that goes missing while the Bot runs blocks the next call one of its hooks could
/// match. The Electron app keeps the hooks it built first (bot-extension.ts:1851-1881)
#[tokio::test]
async fn a_folder_that_goes_missing_blocks_the_next_matched_call() {
    let tool = Arc::new(CountingTool::new("lookup"));
    let (_asked, config) = runtime_recording(vec![unsafe_tool(&tool)], None);
    let hooks = FakeHooks::new(|_, _| None, |event, _| event == HookEvent::PreToolUse);
    let mut config = with_runtime_hooks(config, Arc::clone(&hooks), "/bots/bot-1");
    let ran = Arc::clone(&tool);
    config.hooks.as_mut().unwrap().cwd = Arc::new(move |_| {
        let folder = if runs(&ran) == 0 { Ok("/bots/bot-1".to_owned()) } else { Err("the folder is gone".to_owned()) };
        Box::pin(async { folder })
    });
    let (registry, _handle) = install_runtime(config).await;
    let models = FauxModels::new(vec![one_call("1", "lookup"), one_call("2", "lookup"), faux_text("understood")]);
    let (harness, root) = open_runtime_harness(models, registry);
    finish(&root, SubmitInput::input("go")).await;
    assert_eq!((runs(&tool), hooks.runs().len()), (1, 1));
    let results = tool_results_with_tool(&root);
    assert!(result_text_of(&results[1]).contains("the folder is gone"), "{results:?}");
    harness.close().await.unwrap();
}

fn saved(id: u64, kind: &str, data: Option<Value>, message: Value) -> EntryRecord {
    let kind = kind.to_owned();
    EntryRecord { id, conversation_id: "root".to_owned(), kind, head: None, data, model: vec![message], created_at: 1 }
}

fn said(id: u64, text: &str, stop: &str) -> EntryRecord {
    let content = json!([{ "type": "text", "text": text }]);
    saved(id, ASSISTANT_ENTRY_KIND, None, json!({ "role": "assistant", "content": content, "stopReason": stop }))
}

/// rust-only: Retry after a Stop hook made the Bot go on sends the person's words again, never the
/// hook's, which no row shows either. The Electron app offers the hook's (live-projection.ts:1222, :1295)
#[test]
fn a_failed_answer_after_a_stop_hook_offers_the_persons_words_again() {
    let hook = "[Aiden hook] Stop hook asked you to keep going before you finish:\nThe tests fail.";
    let asked = |id, data, text: &str| saved(id, "pi.user", data, json!({ "role": "user", "content": text }));
    for mark in [Some(json!({ "answerHook": true })), None] {
        let entries = [asked(1, None, "Fix it"), said(2, "Done.", "stop"), asked(3, mark, hook), said(4, "", "error")];
        // Read as the turn goes on, as the live view does.
        let mut checkpoint = create_bot_transcript_checkpoint();
        for end in 1..=entries.len() {
            let rows = project_bot_transcript_full(&entries[..end], Some(&mut checkpoint));
            assert_eq!(rows, project_bot_transcript_full(&entries[..end], None));
            assert!(!format!("{rows:?}").contains("The tests fail."), "{rows:?}");
        }
        let rows = project_bot_transcript_full(&entries, Some(&mut checkpoint));
        assert_eq!(rows.len(), 3, "{rows:?}");
        assert!(
            matches!(&rows[2], LiveTranscriptEntry::FailedTurn { retry_text: Some(text), .. } if text == "Fix it"),
            "{rows:?}"
        );
    }
}

/// rust-only: a routine with nothing to say hides only that answer, not what it said before a Stop hook
/// made it go on
#[test]
fn a_silent_answer_after_a_stop_hook_hides_only_itself() {
    let asked = |id, data, text: &str| saved(id, "pi.user", data, json!({ "role": "user", "content": text }));
    let hook = asked(3, Some(json!({ "answerHook": true })), "Check again");
    let rows = |before, after| {
        let entries = [asked(1, None, "Digest"), said(2, before, "stop"), hook.clone(), said(4, after, "stop")];
        format!("{:?}", project_bot_transcript_full(&entries, None))
    };
    assert!(rows("Two new mails.", "[SILENT]").contains("Two new mails."));
    assert!(rows("[SILENT]", "One new mail.").contains("One new mail."));
}

struct Background;

#[async_trait::async_trait]
impl HookDispatcher for Background {
    async fn dispatch(
        &self,
        _event: HookEvent,
        _payload: HookPayload,
        context: HookDispatchContext,
    ) -> Result<HookOutcome, String> {
        assert!(context.scopes.contains(&HookScope::Bot { bot_id: BOT.to_owned() }));
        context.report_async.expect("a background hook has where to report")(vec!["Tests passed.".to_owned()]);
        Ok(HookOutcome { decision: Some(HookPermissionDecision::Allow), ..HookOutcome::default() })
    }
    fn has_hooks(&self, event: HookEvent, _scopes: &[HookScope], _tool_name: Option<&str>) -> bool {
        event == HookEvent::PreToolUse
    }
}

/// rust-only: what a background hook prints reaches the person (`reportAsync`, agent-surface-hooks.ts)
#[tokio::test]
async fn what_a_background_hook_says_reaches_the_person() {
    let tool = Arc::new(CountingTool::new("lookup"));
    let (_asked, mut config) = runtime_recording(vec![unsafe_tool(&tool)], None);
    let told: Arc<Mutex<Vec<String>>> = Arc::default();
    let heard = Arc::clone(&told);
    config.hooks = Some(BotHookDeps {
        cwd: Arc::new(|_| Box::pin(async { Ok("/bots/bot-1".to_owned()) })),
        attended: Arc::new(|_| true),
        dispatcher: Arc::new(|| Arc::new(Background)),
        report: Some(Arc::new(move |bot, lines| {
            heard.lock().unwrap().extend(lines.iter().map(|line| format!("{bot}: {line}")));
        })),
    });
    let (registry, _handle) = install_runtime(config).await;
    let models = FauxModels::new(vec![one_call("1", "lookup"), faux_text("understood")]);
    let (harness, root) = open_runtime_harness(models, registry);
    finish(&root, SubmitInput::input("go")).await;
    assert_eq!(*told.lock().unwrap(), [format!("{BOT}: Tests passed.")]);
    harness.close().await.unwrap();
}
