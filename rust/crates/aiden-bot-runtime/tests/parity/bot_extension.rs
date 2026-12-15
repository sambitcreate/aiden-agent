//! port-of: main/services/bot-runtime/bot-extension.test.ts

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolFailure, ToolUpdates};
use aiden_bot_runtime::bot_approval_tallies::{BotApprovalAnswer, BotApprovalDecision, BotApprovalSource};
use aiden_bot_runtime::bot_approvals::{
    BotApprovalOwner, BotApprovalRequest, BotApprovalRequirement, BotApprovals, BotApprovalsOptions,
    create_bot_approvals, public_bot_approval_prompt,
};
use aiden_bot_runtime::bot_extension::{
    BOT_EXECUTION_ID_MEMO, BotExtensionApprovalPrompt, BotExtensionConfig, install_bot_extension,
};
use aiden_bot_runtime::bot_handoffs::BotRuleHandoffRequest;
use aiden_bot_runtime::bot_tool_assembly::effective_tool_replay;
use aiden_bot_runtime::contracts::{
    BOT_HANDOFF_RESULT_ENTRY_KIND, BotHandoffAnswer, BotHandoffOutcome, handoff_skipped_text, rule_handoff_done_block,
    rule_unattended_block,
};
use aiden_bot_runtime::durable_harness::{
    BeforeToolCallDecision, DurableConversation, DurableExtension, DurableRegistry, EntryScanOrder, SubmissionRecord,
    SubmitInput, TOOL_RESULT_ENTRY_KIND, ToolReplay,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::live_projection::{BotToolResultStatus, BotTranscriptEntry, project_bot_transcript};
use aiden_bot_runtime::tool_adapter::adapt_bot_tool_candidate;
use aiden_bot_runtime::tools::{BotLiveApproval, BotToolCall, BotToolCandidate, BotToolReplay, to_aiden};
use aiden_bots::rules::classify::{BotClassifiableAction, BotUiElement};
use aiden_bots::rules::types::{BotRule, BotRuleBehavior, default_bot_rules};
use aiden_browser::policies::BrowserApprovalTarget;
use aiden_json::Object;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::support::{
    FauxModels, child_arguments, faux_call, faux_config, faux_text, faux_tool_use, host_for, kill_child,
    open_memory_harness, person_answers, print_tag, registry_with, spawn_child, wait_for_child_tag, wait_until,
};

const BOT: &str = "bot-1";
const CHILD: &str = "bot-extension-child";
const DELIVERY: &str = "00112233-4455-4677-8899-aabbccddeeff";
const HANDOFF_SUMMARY: &str = "Click Place your order — Safari";
const HANDOFF_LABEL: &str = "Make a purchase or booking";

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// Records every execution, and can hold the first one open.
struct CountingTool {
    name: String,
    parameters: aiden_json::Value,
    executions: Arc<Mutex<Vec<Value>>>,
    entered: Arc<AtomicBool>,
    hold: Option<Arc<tokio::sync::Notify>>,
}

impl CountingTool {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            parameters: to_aiden(&json!({ "type": "object", "properties": { "text": { "type": "string" } } })),
            executions: Arc::default(),
            entered: Arc::default(),
            hold: None,
        }
    }

    fn held(name: &str) -> Self {
        Self { hold: Some(Arc::default()), ..Self::new(name) }
    }
}

#[async_trait::async_trait]
impl AgentTool for CountingTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        "Counts its executions."
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let arguments = serde_json::to_value(aiden_json::Value::Object(arguments)).unwrap();
        self.executions.lock().unwrap().push(arguments);
        self.entered.store(true, Ordering::SeqCst);
        if let Some(hold) = &self.hold {
            hold.notified().await;
        }
        Ok(AgentToolResult::text("ran"))
    }
}

fn unsafe_tool(tool: &Arc<CountingTool>) -> BotToolCandidate {
    BotToolCandidate::new(Arc::clone(tool) as Arc<dyn AgentTool>, Some(BotToolReplay::Unsafe))
}

fn runs(tool: &CountingTool) -> usize {
    tool.executions.lock().unwrap().len()
}

/// What the extension asked its host.
#[derive(Default)]
struct Asked {
    policy: Mutex<Vec<String>>,
    cards: Mutex<Vec<BotExtensionApprovalPrompt>>,
    handoffs: Mutex<Vec<BotRuleHandoffRequest>>,
}

/// A host that records every question. `approval` is the summary its policy asks for; cards are allowed.
fn recording(approval: Option<&str>) -> (Arc<Asked>, BotExtensionConfig) {
    let asked = Arc::new(Asked::default());
    let approval = approval.map(str::to_owned);
    let checks = Arc::clone(&asked);
    let mut config = BotExtensionConfig::new(
        BOT,
        Arc::new(move |call| {
            checks.policy.lock().unwrap().push(call.tool_name);
            let approval = approval.clone();
            Box::pin(async move { Ok(approval) })
        }),
        Arc::new(|_, _| Box::pin(async { Ok(None) })),
    );
    answering(&mut config, &asked, BotApprovalAnswer::Allow);
    (asked, config)
}

fn answering(config: &mut BotExtensionConfig, asked: &Arc<Asked>, answer: BotApprovalAnswer) {
    let asked = Arc::clone(asked);
    config.approve = Some(Arc::new(move |prompt| {
        let decision = person_answers(&prompt, answer);
        asked.cards.lock().unwrap().push(prompt);
        Box::pin(async move { Ok(decision) })
    }));
}

/// The person answers every hand-off card with `outcome`.
fn handing_off(config: &mut BotExtensionConfig, asked: &Arc<Asked>, outcome: BotHandoffOutcome, note: Option<&str>) {
    let (asked, note) = (Arc::clone(asked), note.map(str::to_owned));
    config.request_handoff = Some(Arc::new(move |request| {
        asked.handoffs.lock().unwrap().push(request);
        let answer = BotHandoffAnswer { outcome, note: note.clone() };
        Box::pin(async move { Ok(answer) })
    }));
}

fn purchase_rules(behavior: BotRuleBehavior) -> Vec<BotRule> {
    let mut rules = default_bot_rules();
    for rule in rules.iter_mut().filter(|rule| rule.id == "default.purchase") {
        rule.behavior = behavior;
    }
    rules
}

/// Every call clicks "Place your order", which the Bot's rules leave to `behavior`.
fn placing_an_order(config: &mut BotExtensionConfig, behavior: BotRuleBehavior, page: Option<BrowserApprovalTarget>) {
    config.rules = Arc::new(move || Ok(purchase_rules(behavior)));
    config.live_approval = Arc::new(move |_, _| {
        let live = BotLiveApproval {
            action: Some(BotClassifiableAction::ComputerUse {
                action: "click".to_owned(),
                app: Some("Safari".to_owned()),
                window_title: None,
                element: Some(BotUiElement { role: None, label: Some("Place your order".to_owned()) }),
                focused_element: None,
                secure_field_in_capture: None,
                menu_path: None,
                keys: None,
            }),
            summary: Some(HANDOFF_SUMMARY.to_owned()),
            browser_target: page.clone(),
            ..BotLiveApproval::default()
        };
        Box::pin(async move { Ok(Some(live)) })
    });
}

fn one_call(id: &str, tool: &str) -> aiden_pi_ai::types::AssistantMessage {
    faux_tool_use(vec![faux_call(id, tool, json!({ "text": "x" }))])
}

fn installed(candidates: Vec<BotToolCandidate>, config: BotExtensionConfig) -> DurableRegistry {
    let registry = registry_with(candidates);
    install_bot_extension(&registry, config);
    registry
}

async fn finish(root: &DurableConversation, input: SubmitInput) -> SubmissionRecord {
    root.submit(input).await.unwrap().wait().await.unwrap()
}

fn tool_results(root: &DurableConversation) -> Vec<Value> {
    let entries = root.all_entries().unwrap();
    entries.into_iter().filter(|entry| entry.kind == TOOL_RESULT_ENTRY_KIND).flat_map(|entry| entry.model).collect()
}

fn text_of(result: &Value) -> String {
    let parts = result["content"].as_array().into_iter().flatten();
    parts.filter_map(|part| part["text"].as_str()).collect::<Vec<_>>().join("")
}

fn handoff_rows(root: &DurableConversation) -> Vec<Value> {
    let entries = root.all_entries().unwrap();
    entries
        .into_iter()
        .filter(|entry| entry.kind == BOT_HANDOFF_RESULT_ENTRY_KIND)
        .filter_map(|entry| entry.data)
        .collect()
}

fn message_request_id() -> String {
    format!("bot:J:1:{DELIVERY}")
}

fn bot_message(overrides: Value) -> SubmitInput {
    let mut data = json!({
        "kind": "request", "botId": "J", "botName": "Jester", "text": "message", "deliveryId": DELIVERY, "deadline": 100,
    });
    data.as_object_mut().unwrap().extend(overrides.as_object().unwrap().clone());
    SubmitInput::input("Bot message")
        .with_request_id(message_request_id())
        .with_entry("aiden.bot-message-input", Some(data))
}

fn clock(config: &mut BotExtensionConfig, start: i64) -> Arc<AtomicI64> {
    let now = Arc::new(AtomicI64::new(start));
    let read = Arc::clone(&now);
    config.now = Some(Arc::new(move || read.load(Ordering::SeqCst)));
    now
}

fn is_uuid(text: &str) -> bool {
    text.len() == 36 && uuid::Uuid::parse_str(text).is_ok()
}

// ---------------------------------------------------------------------------
// Crash scenarios: a child process reaches one point of a tool call and is killed there.
// ---------------------------------------------------------------------------

#[test]
fn scenario_child_process() {
    let Some(arguments) = child_arguments(CHILD) else { return };
    let (profile, kind) = (arguments[0].clone(), arguments[1].clone());
    tokio::runtime::Runtime::new().unwrap().block_on(async move {
        let (_, mut config) = recording((kind == "approval").then_some("Run gated"));
        let hang = |tag: &'static str| {
            move |text: String| async move {
                print_tag(tag, &text);
                std::future::pending::<()>().await;
            }
        };
        if kind == "approval" {
            config.approve = Some(Arc::new(move |prompt| {
                let hung = hang("APPROVAL")(prompt.wait_id);
                Box::pin(async move {
                    hung.await;
                    Err("the child is killed first".to_owned())
                })
            }));
        } else if kind == "handoff" {
            placing_an_order(&mut config, BotRuleBehavior::HandOff, None);
            config.request_handoff = Some(Arc::new(move |request| {
                let hung = hang("HANDOFF")(request.wait_id);
                Box::pin(async move {
                    hung.await;
                    Err("the child is killed first".to_owned())
                })
            }));
        }
        let (tool, replay) =
            if kind == "safe" { ("safe_op", ToolReplay::Safe) } else { ("unsafe_op", ToolReplay::Unsafe) };
        let tool = if matches!(kind.as_str(), "safe" | "unsafe" | "identity") { tool } else { "gated" };
        let candidate = BotToolCandidate::bound(Arc::new(CountingTool::new(tool)), None, move |call| {
            let ids = call.run_input_ids.as_ref().map(|ids| ids().unwrap()).unwrap_or_default();
            print_tag("TOOL_RUNNING", &serde_json::to_string(&ids).unwrap());
            Arc::new(CountingTool::held(tool)) as Arc<dyn AgentTool>
        });
        let build = Arc::new(move |_: &str| {
            let registry = DurableRegistry::new();
            if kind == "answered" {
                // The answer is saved before it reaches the transcript; the process dies in between.
                registry.on_before_tool_call(Arc::new(|_, _, _, api, _| {
                    Box::pin(async move {
                        let answer = json!({
                            "outcome": "done", "note": "Booked for two", "summary": HANDOFF_SUMMARY,
                            "action": HANDOFF_LABEL, "ruleId": "default.purchase", "ruleLabel": HANDOFF_LABEL,
                        });
                        api.memo("aiden.handoff.answer", answer).unwrap();
                        print_tag("RECORDING", "1");
                        std::future::pending::<()>().await;
                        Ok(BeforeToolCallDecision::Allow)
                    })
                }));
            }
            registry.install(DurableExtension {
                name: "bot".to_owned(),
                tools: vec![adapt_bot_tool_candidate(&candidate, replay)],
            });
            install_bot_extension(&registry, config.clone());
            registry
        });
        let host = host_for(Path::new(&profile), FauxModels::new(vec![one_call("call-1", tool)]), build, None);
        let opened = host.open(BOT).await.unwrap();
        opened.conversation.configure(faux_config()).unwrap();
        finish(&opened.conversation, SubmitInput::input("go")).await;
    });
}

/// Kill a child at `tag` and return what it announced there.
async fn kill_at(profile: &Path, kind: &str, tag: &'static str) -> String {
    let arguments = [profile.to_string_lossy().into_owned(), kind.to_owned()];
    tokio::task::spawn_blocking(move || {
        let mut child = spawn_child("bot_extension::scenario_child_process", CHILD, &arguments);
        let value = wait_for_child_tag(&mut child, tag);
        kill_child(&mut child);
        value
    })
    .await
    .unwrap()
}

struct Resumed {
    record: SubmissionRecord,
    results: Vec<Value>,
    rows: Vec<Value>,
    requests: usize,
}

/// Reopen the killed child's profile with this process's host, and resume its one submission.
async fn resume(profile: &Path, candidates: Vec<BotToolCandidate>, config: BotExtensionConfig) -> Resumed {
    let models = FauxModels::new(vec![faux_text("recovered")]);
    let candidates = Mutex::new(Some(candidates));
    let build = Arc::new(move |_: &str| {
        installed(candidates.lock().unwrap().take().expect("the Bot opens once"), config.clone())
    });
    let host = host_for(profile, models.clone(), build, None);
    let opened = host.open(BOT).await.unwrap();
    let placed: u64 = opened.harness.inspect().unwrap().interrupted_submissions[0].parse().unwrap();
    opened.harness.resume().await.unwrap();
    let record = opened.conversation.settled(placed).await.unwrap().unwrap();
    let resumed = Resumed {
        record,
        results: tool_results(&opened.conversation),
        rows: handoff_rows(&opened.conversation),
        requests: models.calls(),
    };
    host.shutdown().await.unwrap();
    resumed
}

// ---------------------------------------------------------------------------
// Policy and approvals
// ---------------------------------------------------------------------------

/// ts: (b) a tool the current policy forbids is blocked without running
#[tokio::test]
async fn b_a_tool_the_current_policy_forbids_is_blocked_without_running() {
    let forbidden = Arc::new(CountingTool::new("forbidden"));
    let (_, mut config) = recording(None);
    config.check_policy = Arc::new(|_| Box::pin(async { Err("Files are off for this Bot.".to_owned()) }));
    let models = FauxModels::new(vec![one_call("1", "forbidden"), faux_text("understood")]);
    let (harness, root) = open_memory_harness(models, installed(vec![unsafe_tool(&forbidden)], config));
    assert_eq!(finish(&root, SubmitInput::input("go")).await.status, "done");
    assert_eq!(runs(&forbidden), 0);
    let results = tool_results(&root);
    assert_eq!(results[0]["isError"], true);
    assert!(text_of(&results[0]).contains("blocked: Files are off for this Bot."), "{results:?}");
    let projected = project_bot_transcript(&root.all_entries().unwrap());
    assert!(
        projected
            .iter()
            .any(|row| matches!(row, BotTranscriptEntry::ToolResult { status: BotToolResultStatus::Blocked, .. })),
        "a refusal reads blocked, not failed: {projected:?}"
    );
    harness.close().await.unwrap();
}

/// ts: (c) an approval-gated tool asks once and runs after allow
#[tokio::test]
async fn c_an_approval_gated_tool_asks_once_and_runs_after_allow() {
    let gated = Arc::new(CountingTool::new("gated"));
    let (asked, config) = recording(Some("Send the email"));
    let models = FauxModels::new(vec![one_call("1", "gated"), faux_text("done")]);
    let (harness, root) = open_memory_harness(models, installed(vec![unsafe_tool(&gated)], config));
    finish(&root, SubmitInput::input("go")).await;
    {
        let cards = asked.cards.lock().unwrap().clone();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].summary, "Send the email");
        assert_eq!(cards[0].tool_name, "gated");
        assert!(is_uuid(&cards[0].wait_id));
    }
    assert_eq!(runs(&gated), 1);
    harness.close().await.unwrap();
}

/// ts: (c2) a denied approval blocks the tool
#[tokio::test]
async fn c2_a_denied_approval_blocks_the_tool() {
    let gated = Arc::new(CountingTool::new("gated"));
    let (asked, mut config) = recording(Some("Delete files"));
    answering(&mut config, &asked, BotApprovalAnswer::Deny);
    let models = FauxModels::new(vec![one_call("1", "gated"), faux_text("ok, not doing it")]);
    let (harness, root) = open_memory_harness(models, installed(vec![unsafe_tool(&gated)], config));
    finish(&root, SubmitInput::input("go")).await;
    assert_eq!(runs(&gated), 0);
    assert_eq!(tool_results(&root)[0]["isError"], true);
    harness.close().await.unwrap();
}

/// ts: (d) after SIGKILL while waiting for approval, Resume re-asks with the same waitId
#[tokio::test]
async fn d_after_sigkill_while_waiting_for_approval_resume_re_asks_with_the_same_wait_id() {
    let profile = tempfile::tempdir().unwrap();
    let child_wait_id = kill_at(profile.path(), "approval", "APPROVAL").await;
    let gated = Arc::new(CountingTool::new("gated"));
    let (asked, config) = recording(Some("Run gated"));
    let resumed = resume(profile.path(), vec![unsafe_tool(&gated)], config).await;
    assert_eq!(resumed.record.status, "done");
    let asked: Vec<String> = asked.cards.lock().unwrap().iter().map(|card| card.wait_id.clone()).collect();
    assert_eq!(asked, vec![child_wait_id], "the approval is re-asked once, under the original waitId");
    assert_eq!(runs(&gated), 1);
    assert_eq!(resumed.requests, 1, "only the follow-up answer is requested");
}

/// ts: MCP tools are never replay-safe, whatever the caller declares
#[tokio::test]
async fn mcp_tools_are_never_replay_safe_whatever_the_caller_declares() {
    let profile = tempfile::tempdir().unwrap();
    kill_at(profile.path(), "safe", "TOOL_RUNNING").await;
    let mcp = Arc::new(CountingTool::new("safe_op"));
    let candidate = BotToolCandidate::new(Arc::clone(&mcp) as Arc<dyn AgentTool>, Some(BotToolReplay::Safe)).mcp();
    let (_, config) = recording(None);
    resume(profile.path(), vec![candidate], config).await;
    assert_eq!(runs(&mcp), 0, "an interrupted MCP call is not rerun");
}

/// rust-only: after SIGKILL mid-tool an unsafe tool becomes an interrupted error and a safe tool reruns
#[tokio::test]
async fn after_sigkill_mid_tool_only_a_safe_tool_reruns() {
    for (kind, name, replay, reruns) in
        [("unsafe", "unsafe_op", BotToolReplay::Unsafe, 0), ("safe", "safe_op", BotToolReplay::Safe, 1)]
    {
        let profile = tempfile::tempdir().unwrap();
        kill_at(profile.path(), kind, "TOOL_RUNNING").await;
        let tool = Arc::new(CountingTool::new(name));
        let candidate = BotToolCandidate::new(Arc::clone(&tool) as Arc<dyn AgentTool>, Some(replay));
        let (_, config) = recording(None);
        let resumed = resume(profile.path(), vec![candidate], config).await;
        assert_eq!(resumed.record.status, "done");
        assert_eq!(runs(&tool), reruns, "{kind}");
        assert_eq!(resumed.results.len(), 1);
        assert_eq!(resumed.results[0]["isError"], json!(reruns == 0));
        assert_eq!(text_of(&resumed.results[0]).contains("interrupted"), reruns == 0);
    }
}

/// rust-only: a Bot's own settings and chat-writing tools never rerun after a restart, whatever they declare
#[test]
fn settings_and_chat_tools_never_replay() {
    for name in ["update_bot", "workspace_chats", "subagent", "message_bot", "mail__send"] {
        let candidate = BotToolCandidate::new(Arc::new(CountingTool::new(name)), Some(BotToolReplay::Safe));
        assert_eq!(effective_tool_replay(&candidate), ToolReplay::Unsafe, "{name}");
    }
}

// ---------------------------------------------------------------------------
// Rule hand-offs
// ---------------------------------------------------------------------------

struct HandoffTurn {
    asked: Arc<Asked>,
    runs: usize,
    results: Vec<Value>,
    rows: Vec<Value>,
}

async fn handoff_turn(answer: Option<(BotHandoffOutcome, Option<&str>)>) -> HandoffTurn {
    let gated = Arc::new(CountingTool::new("gated"));
    let (asked, mut config) = recording(None);
    placing_an_order(&mut config, BotRuleBehavior::HandOff, None);
    config.bot_name = Some("Ada".to_owned());
    if let Some((outcome, note)) = answer {
        handing_off(&mut config, &asked, outcome, note);
    }
    let models = FauxModels::new(vec![one_call("call-rule", "gated"), faux_text("noted")]);
    let (harness, root) = open_memory_harness(models, installed(vec![unsafe_tool(&gated)], config));
    finish(&root, SubmitInput::input("order it")).await;
    let turn = HandoffTurn { asked, runs: runs(&gated), results: tool_results(&root), rows: handoff_rows(&root) };
    harness.close().await.unwrap();
    turn
}

/// ts: (i) a rule hand-off opens a card instead of running the tool; Done blocks it with what the person did
#[tokio::test]
async fn i_a_rule_hand_off_opens_a_card_instead_of_running_the_tool_done_blocks_it_with_what_the_person_did() {
    let turn = handoff_turn(Some((BotHandoffOutcome::Done, Some("Booked for two")))).await;
    assert_eq!(turn.runs, 0);
    assert!(turn.asked.cards.lock().unwrap().is_empty());
    {
        let handoffs = turn.asked.handoffs.lock().unwrap();
        assert_eq!(handoffs.len(), 1);
        let card = &handoffs[0];
        assert_eq!(card.tool_call_id, "call-rule");
        assert_eq!(card.action, HANDOFF_LABEL);
        assert_eq!(
            card.why,
            format!("Your rule “{HANDOFF_LABEL}” hands this to you. Ada was about to: {HANDOFF_SUMMARY}")
        );
        assert_eq!((card.rule.id.as_str(), card.rule.label.as_str()), ("default.purchase", HANDOFF_LABEL));
        assert!(is_uuid(&card.wait_id));
    }
    assert_eq!(turn.results[0]["isError"], true);
    assert!(text_of(&turn.results[0]).contains(&rule_handoff_done_block(HANDOFF_SUMMARY, Some("Booked for two"))));
    assert_eq!(
        turn.rows,
        vec![json!({
            "kind": "action", "outcome": "done", "action": HANDOFF_LABEL, "note": "Booked for two",
            "toolCallId": "call-rule", "rule": { "id": "default.purchase", "label": HANDOFF_LABEL },
        })]
    );
}

/// ts: (i2) Skip on a rule hand-off blocks with the skip text
#[tokio::test]
async fn i2_skip_on_a_rule_hand_off_blocks_with_the_skip_text() {
    let turn = handoff_turn(Some((BotHandoffOutcome::Skipped, None))).await;
    assert_eq!(turn.runs, 0);
    assert!(text_of(&turn.results[0]).contains(&handoff_skipped_text(HANDOFF_LABEL, None)));
    assert_eq!(turn.rows[0]["outcome"], "skipped");
}

/// ts: (i3) with no one to ask, a rule hand-off blocks with what the person needs to do
#[tokio::test]
async fn i3_with_no_one_to_ask_a_rule_hand_off_blocks_with_what_the_person_needs_to_do() {
    let turn = handoff_turn(None).await;
    assert_eq!(turn.runs, 0);
    assert!(turn.rows.is_empty());
    assert!(text_of(&turn.results[0]).contains(&rule_unattended_block(HANDOFF_LABEL)));
}

/// ts: (j) after SIGKILL while a rule hand-off waits, Resume asks again under the same waitId and never runs the tool
#[tokio::test]
async fn j_after_sigkill_while_a_rule_hand_off_waits_resume_asks_again_under_the_same_wait_id_and_never_runs_the_tool()
{
    let profile = tempfile::tempdir().unwrap();
    let child_wait_id = kill_at(profile.path(), "handoff", "HANDOFF").await;
    let gated = Arc::new(CountingTool::new("gated"));
    let (asked, mut config) = recording(None);
    // Resume finds a browser document the original wait never identified.
    let page = BrowserApprovalTarget {
        workspace_id: "bot-home".to_owned(),
        tab_id: "new".to_owned(),
        url: "https://shop.example/".to_owned(),
        document_revision: "1".to_owned(),
        control_revision: 0,
    };
    placing_an_order(&mut config, BotRuleBehavior::HandOff, Some(page));
    handing_off(&mut config, &asked, BotHandoffOutcome::Done, None);
    let resumed = resume(profile.path(), vec![unsafe_tool(&gated)], config).await;
    assert_eq!(resumed.record.status, "done");
    {
        let handoffs = asked.handoffs.lock().unwrap();
        assert_eq!(handoffs.iter().map(|card| card.wait_id.clone()).collect::<Vec<_>>(), vec![child_wait_id]);
        assert_eq!(handoffs[0].browser_target, None, "the old wait cannot bind to a newly found document");
    }
    assert_eq!(runs(&gated), 0);
    assert_eq!(resumed.rows.len(), 1);
    assert!(text_of(&resumed.results[0]).contains(&rule_handoff_done_block(HANDOFF_SUMMARY, None)));
}

/// ts: (j2) an answer stored before a crash is applied on Resume without asking again, whatever the rules say now
#[tokio::test]
async fn j2_an_answer_stored_before_a_crash_is_applied_on_resume_without_asking_again_whatever_the_rules_say_now() {
    let profile = tempfile::tempdir().unwrap();
    kill_at(profile.path(), "answered", "RECORDING").await;
    let gated = Arc::new(CountingTool::new("gated"));
    // The rules changed since: the call would now simply run. It must not.
    let (asked, mut config) = recording(None);
    handing_off(&mut config, &asked, BotHandoffOutcome::Done, Some("asked again"));
    let resumed = resume(profile.path(), vec![unsafe_tool(&gated)], config).await;
    assert_eq!(resumed.record.status, "done");
    assert!(asked.handoffs.lock().unwrap().is_empty());
    assert!(asked.policy.lock().unwrap().is_empty(), "a stored answer is applied before any policy check");
    assert_eq!(runs(&gated), 0);
    let rows: Vec<_> = resumed.rows.iter().map(|row| (row["outcome"].clone(), row["note"].clone())).collect();
    assert_eq!(rows, vec![(json!("done"), json!("Booked for two"))]);
    assert!(text_of(&resumed.results[0]).contains(&rule_handoff_done_block(HANDOFF_SUMMARY, Some("Booked for two"))));
}

/// ts: (j3) a wait first opened as a hand-off that the rules turned into an approval asks today's summary under a fresh waitId
#[tokio::test]
async fn j3_a_wait_first_opened_as_a_hand_off_that_the_rules_turned_into_an_approval_asks_todays_summary_under_a_fresh_wait_id()
 {
    let profile = tempfile::tempdir().unwrap();
    let child_wait_id = kill_at(profile.path(), "handoff", "HANDOFF").await;
    let gated = Arc::new(CountingTool::new("gated"));
    let (asked, mut config) = recording(None);
    placing_an_order(&mut config, BotRuleBehavior::Ask, None);
    let resumed = resume(profile.path(), vec![unsafe_tool(&gated)], config).await;
    assert_eq!(resumed.record.status, "done");
    let cards = asked.cards.lock().unwrap().clone();
    assert_eq!(cards.len(), 1);
    assert_ne!(cards[0].wait_id, child_wait_id);
    assert_eq!(cards[0].summary, format!("Rule · {HANDOFF_LABEL} — {HANDOFF_SUMMARY}"));
    assert_eq!(runs(&gated), 1);
}

/// ts: (j4) an approval memo written before rules (no kind) carries its waitId into a hand-off
#[tokio::test]
async fn j4_an_approval_memo_written_before_rules_no_kind_carries_its_wait_id_into_a_hand_off() {
    const LEGACY: &str = "11111111-2222-4333-8444-555555555555";
    let gated = Arc::new(CountingTool::new("gated"));
    let (asked, mut config) = recording(None);
    placing_an_order(&mut config, BotRuleBehavior::HandOff, None);
    handing_off(&mut config, &asked, BotHandoffOutcome::Done, None);
    let registry = registry_with(vec![unsafe_tool(&gated)]);
    // Stand in for an earlier release: its hook ran first and stored the memo without `kind`.
    registry.on_before_tool_call(Arc::new(|_, call, _, api, _| {
        Box::pin(async move {
            let memo = json!({ "waitId": LEGACY, "toolCallId": call.id, "summary": "Run gated" });
            api.memo("aiden.approval", memo).map_err(|error| error.to_string())?;
            Ok(BeforeToolCallDecision::Allow)
        })
    }));
    install_bot_extension(&registry, config);
    let models = FauxModels::new(vec![one_call("call-old", "gated"), faux_text("noted")]);
    let (harness, root) = open_memory_harness(models, registry);
    finish(&root, SubmitInput::input("order it")).await;
    let waits: Vec<String> = asked.handoffs.lock().unwrap().iter().map(|card| card.wait_id.clone()).collect();
    assert_eq!(waits, vec![LEGACY.to_owned()]);
    assert_eq!(runs(&gated), 0);
    harness.close().await.unwrap();
}

// ---------------------------------------------------------------------------
// Bot messages: provenance and expiry
// ---------------------------------------------------------------------------

/// ts: an expired authoritative Bot input makes no provider request
#[tokio::test]
async fn an_expired_authoritative_bot_input_makes_no_provider_request() {
    let (_, mut config) = recording(None);
    clock(&mut config, 100);
    let models = FauxModels::new(vec![faux_text("must not run")]);
    let (harness, root) = open_memory_harness(models.clone(), installed(Vec::new(), config));
    finish(&root, bot_message(json!({ "deadline": 99 }))).await;
    assert_eq!(models.calls(), 0);
    harness.close().await.unwrap();
}

/// ts: Bot approvals carry actual owning input metadata and expiry blocks the effect
#[tokio::test]
async fn bot_approvals_carry_actual_owning_input_metadata_and_expiry_blocks_the_effect() {
    let change = Arc::new(CountingTool::new("change"));
    let (asked, mut config) = recording(Some("change"));
    let now = clock(&mut config, 1);
    let cards = Arc::clone(&asked);
    config.approve = Some(Arc::new(move |prompt| {
        now.store(101, Ordering::SeqCst);
        let decision = person_answers(&prompt, BotApprovalAnswer::Allow);
        cards.cards.lock().unwrap().push(prompt);
        Box::pin(async move { Ok(decision) })
    }));
    let models = FauxModels::new(vec![one_call("1", "change"), faux_text("must not request again")]);
    let (harness, root) = open_memory_harness(models.clone(), installed(vec![unsafe_tool(&change)], config));
    finish(&root, bot_message(json!({}))).await;
    assert_eq!(asked.cards.lock().unwrap()[0].owner.inputs[0]["botMessage"]["deliveryId"], DELIVERY);
    assert_eq!(runs(&change), 0);
    assert_eq!(models.calls(), 1);
    harness.close().await.unwrap();
}

/// ts: expiry with a joined human steer blocks new tools without aborting the persons work
#[tokio::test]
async fn expiry_with_a_joined_human_steer_blocks_new_tools_without_aborting_the_persons_work() {
    let hold = Arc::new(CountingTool::held("hold"));
    let change = Arc::new(CountingTool::new("change"));
    let (_, mut config) = recording(None);
    let now = clock(&mut config, 1);
    let models =
        FauxModels::new(vec![one_call("1", "hold"), one_call("2", "change"), faux_text("Answer for the person")]);
    let registry = installed(vec![unsafe_tool(&hold), unsafe_tool(&change)], config);
    let (harness, root) = open_memory_harness(models.clone(), registry);
    let bot = root.submit(bot_message(json!({}))).await.unwrap();
    wait_until(|| hold.entered.load(Ordering::SeqCst)).await;
    let steer = SubmitInput::input("Please also explain this to me").with_request_id("human-steer");
    let person = root.submit(steer.with_when_busy("steer")).await.unwrap();
    now.store(101, Ordering::SeqCst);
    hold.hold.as_ref().unwrap().notify_one();
    bot.wait().await.unwrap();
    person.wait().await.unwrap();
    assert_eq!(runs(&change), 0);
    assert_eq!(root.submission_by_request("human-steer").unwrap().unwrap().status, "done");
    assert_eq!(models.calls(), 3);
    harness.close().await.unwrap();
}

/// ts: committed Bot metadata mismatch fails closed: ${JSON.stringify(malformed)}
#[tokio::test]
async fn committed_bot_metadata_mismatch_fails_closed() {
    for malformed in [
        json!({ "kind": "reply" }),
        json!({ "deliveryId": "11112233-4455-4677-8899-aabbccddeeff" }),
        json!({ "botId": "other-bot" }),
    ] {
        let (_, mut config) = recording(None);
        clock(&mut config, 1);
        let models = FauxModels::new(vec![faux_text("must not request")]);
        let (harness, root) = open_memory_harness(models.clone(), installed(Vec::new(), config));
        finish(&root, bot_message(malformed.clone())).await;
        assert_eq!(models.calls(), 0, "{malformed}");
        harness.close().await.unwrap();
    }
}

/// rust-only: a Bot message without its committed metadata never reaches the model
#[tokio::test]
async fn a_bot_message_without_metadata_never_reaches_the_model() {
    let (_, config) = recording(None);
    let models = FauxModels::new(vec![faux_text("must not request")]);
    let (harness, root) = open_memory_harness(models.clone(), installed(Vec::new(), config));
    finish(&root, SubmitInput::input("forged").with_request_id(message_request_id())).await;
    assert_eq!(models.calls(), 0);
    harness.close().await.unwrap();
}

fn asking(config: &mut BotExtensionConfig, approvals: &BotApprovals) {
    let approvals = approvals.clone();
    config.approve = Some(Arc::new(move |prompt| {
        let request = BotApprovalRequest {
            owner: Some(prompt.owner.clone()),
            signal: Some(prompt.signal.clone()),
            ..BotApprovalRequest::new(
                BOT,
                &prompt.wait_id,
                &prompt.call_id,
                &prompt.tool_name,
                &prompt.summary,
                &prompt.authorization_fingerprint,
            )
        };
        let waiting = approvals.request(request);
        Box::pin(async move { waiting.await.map_err(|error| error.to_string()) })
    }));
}

/// ts: host ${source} approval outcomes retain their source before the delivery deadline
#[tokio::test]
async fn host_approval_outcomes_retain_their_source_before_the_delivery_deadline() {
    for source in [BotApprovalSource::Person, BotApprovalSource::Expiry, BotApprovalSource::AllowList] {
        let change = Arc::new(CountingTool::new("change"));
        let approvals = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())));
        let (_, mut config) = recording(Some("Change something"));
        clock(&mut config, 1);
        asking(&mut config, &approvals);
        let models = FauxModels::new(vec![one_call("1", "change"), faux_text("Finished")]);
        let (harness, root) = open_memory_harness(models, installed(vec![unsafe_tool(&change)], config));
        let submission = root.submit(bot_message(json!({}))).await.unwrap();
        wait_until(|| approvals.pending(None).len() == 1).await;
        let prompt = approvals.pending(None).remove(0);
        let allowed = source == BotApprovalSource::AllowList;
        assert!(approvals.decide(&prompt.wait_id, if allowed { "allow" } else { "deny" }, None, Some(source)));
        assert!(
            !approvals.decide(&prompt.wait_id, "allow", None, Some(BotApprovalSource::Person)),
            "a late responder cannot replace the source"
        );
        submission.wait().await.unwrap();
        assert_eq!(runs(&change), usize::from(allowed));
        let text = text_of(&tool_results(&root)[0]);
        if source == BotApprovalSource::Person {
            assert!(text.contains("The person declined"), "{text}");
        }
        if source == BotApprovalSource::Expiry {
            assert!(text.contains("approval window expired"), "{text}");
            assert!(!text.contains("person declined"), "{text}");
        }
        harness.close().await.unwrap();
    }
}

/// ts: approval cancellation rejects without a decision, and public/request fields cannot forge its source
#[tokio::test]
async fn approval_cancellation_rejects_without_a_decision_and_public_request_fields_cannot_forge_its_source() {
    let approvals = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())));
    let signal = BotSignal::new();
    let request = |wait_id: &str, signal: Option<BotSignal>| BotApprovalRequest {
        owner: Some(BotApprovalOwner {
            run_id: "host-run".to_owned(),
            inputs: vec![json!({ "submissionId": "host-input" })],
        }),
        signal,
        ..BotApprovalRequest::new(BOT, wait_id, "call-1", "change", "Change", "private-attempt-fingerprint")
    };
    let decision = |id: &str, answer, source| BotApprovalDecision {
        id: id.to_owned(),
        authorization_fingerprint: "private-attempt-fingerprint".to_owned(),
        answer,
        source,
    };
    let cancelled = tokio::spawn(approvals.request(request("cancelled", Some(signal.clone()))));
    signal.abort("The person stopped the turn");
    let error = cancelled.await.unwrap().unwrap_err();
    assert!(error.to_string().contains("The person stopped the turn"), "{error}");
    assert!(approvals.pending(None).is_empty());
    assert!(!approvals.decide("cancelled", "deny", None, Some(BotApprovalSource::Expiry)));

    let answer = approvals.request(request("person", None));
    let host_prompt = approvals.pending(None).remove(0);
    let public = public_bot_approval_prompt(&host_prompt).to_value();
    assert!(public.get("owner").is_none());
    assert!(public.get("decisionSource").is_none());
    assert!(approvals.decide("person", "deny", None, None));
    assert_eq!(answer.await.unwrap(), decision("person", BotApprovalAnswer::Deny, BotApprovalSource::Person));
    assert_eq!(host_prompt.owner.as_ref().unwrap().run_id, "host-run");

    let remembered = approvals.request(request("remembered", None));
    approvals.decide("remembered", "allow", None, Some(BotApprovalSource::AllowList));
    assert_eq!(
        remembered.await.unwrap(),
        decision("remembered", BotApprovalAnswer::Allow, BotApprovalSource::AllowList)
    );
}

// ---------------------------------------------------------------------------
// Input identities
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct Identity {
    ids: Vec<String>,
    raw: Vec<Option<String>>,
    memo: Option<Value>,
}

/// A tool that reports the identities of the run calling it.
fn identity_probe(name: &str, seen: &Arc<Mutex<Vec<Identity>>>, replay: BotToolReplay) -> BotToolCandidate {
    let (tool, seen) = (name.to_owned(), Arc::clone(seen));
    BotToolCandidate::bound(Arc::new(CountingTool::new(name)), Some(replay), move |call: BotToolCall| {
        let read = || call.read_memo.as_ref().unwrap()("probe").unwrap();
        assert_eq!(read(), None);
        call.memo.as_ref().unwrap()("probe", json!({ "value": 7 })).unwrap();
        seen.lock().unwrap().push(Identity {
            ids: call.run_input_ids.as_ref().unwrap()().unwrap(),
            raw: call.run_request_ids.as_ref().unwrap()().unwrap(),
            memo: read(),
        });
        Arc::new(CountingTool::new(&tool))
    })
}

/// rust-only: host input UUIDs are shared by a turn's tools, hidden, and distinct for later unnamed inputs
#[tokio::test]
async fn host_input_uuids_are_shared_by_a_turns_tools_hidden_and_distinct_for_later_unnamed_inputs() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (_, config) = recording(None);
    let models = FauxModels::new(vec![
        faux_tool_use(vec![
            faux_call("one", "identity_probe", json!({ "text": "one" })),
            faux_call("two", "identity_probe", json!({ "text": "two" })),
        ]),
        faux_text("done"),
        one_call("named", "identity_probe"),
        faux_text("done"),
        one_call("later", "identity_probe"),
        faux_text("done"),
    ]);
    let registry = installed(vec![identity_probe("identity_probe", &seen, BotToolReplay::Safe)], config);
    let (harness, root) = open_memory_harness(models, registry);
    finish(&root, SubmitInput::input("unnamed")).await;
    let first = seen.lock().unwrap()[0].clone();
    assert_eq!(first.ids, seen.lock().unwrap()[1].ids);
    assert!(first.ids[0].strip_prefix("input:").is_some_and(is_uuid), "{:?}", first.ids);
    assert_eq!(first.raw, vec![None]);
    assert_eq!(first.memo, Some(json!({ "value": 7 })));
    let entries = root.entries(EntryScanOrder::Ascending, 1_000, None).unwrap().items;
    assert!(!format!("{entries:?}").contains(&first.ids[0]), "the identity stays out of the history");
    let transcript = format!("{:?}", project_bot_transcript(&entries));
    assert!(!transcript.contains(&first.ids[0]));
    finish(&root, SubmitInput::input("named").with_request_id("named-person")).await;
    assert_eq!(seen.lock().unwrap()[2].ids, vec!["named-person".to_owned()]);
    assert_eq!(seen.lock().unwrap()[2].raw, vec![Some("named-person".to_owned())]);
    finish(&root, SubmitInput::input("another unnamed")).await;
    assert_ne!(seen.lock().unwrap()[3].ids, first.ids);
    harness.close().await.unwrap();
}

/// ts: unnamed input identity survives SIGKILL and a fresh session DB mints a different UUID
#[tokio::test]
async fn unnamed_input_identity_survives_sigkill_and_a_fresh_session_db_mints_a_different_uuid() {
    let profile = tempfile::tempdir().unwrap();
    let original: Vec<String> = serde_json::from_str(&kill_at(profile.path(), "safe", "TOOL_RUNNING").await).unwrap();
    assert!(original[0].strip_prefix("input:").is_some_and(is_uuid), "{original:?}");
    let replayed = Arc::new(Mutex::new(Vec::new()));
    let (_, config) = recording(None);
    resume(profile.path(), vec![identity_probe("safe_op", &replayed, BotToolReplay::Safe)], config).await;
    assert_eq!(
        replayed.lock().unwrap().iter().map(|seen| seen.ids.clone()).collect::<Vec<_>>(),
        vec![original.clone()]
    );

    let fresh = Arc::new(Mutex::new(Vec::new()));
    let (_, config) = recording(None);
    let models = FauxModels::new(vec![one_call("1", "safe_op"), faux_text("done")]);
    let registry = installed(vec![identity_probe("safe_op", &fresh, BotToolReplay::Safe)], config);
    let (harness, root) = open_memory_harness(models, registry);
    finish(&root, SubmitInput::input("fresh DB")).await;
    assert_eq!(fresh.lock().unwrap().len(), 1);
    assert_ne!(fresh.lock().unwrap()[0].ids, original);
    harness.close().await.unwrap();
}

// ---------------------------------------------------------------------------
// What a card answers
// ---------------------------------------------------------------------------

/// rust-only: a plan approved for an unnamed input covers that run's calls, and is asked once per call
#[tokio::test]
async fn a_plan_covers_the_calls_of_an_unnamed_run() {
    for covers in [true, false] {
        let gated = Arc::new(CountingTool::new("gated"));
        let (asked, mut config) = recording(Some("Run it"));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let ids = Arc::clone(&seen);
        config.plan_cover = Some(Arc::new(move |_, _, run| {
            ids.lock().unwrap().push(run);
            Box::pin(async move { Ok(covers) })
        }));
        let models = FauxModels::new(vec![one_call("1", "gated"), faux_text("done")]);
        let (harness, root) = open_memory_harness(models, installed(vec![unsafe_tool(&gated)], config));
        finish(&root, SubmitInput::input("go")).await;
        assert_eq!(asked.cards.lock().unwrap().len(), usize::from(!covers));
        assert_eq!(runs(&gated), 1);
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 1);
            assert!(seen[0][0].as_deref().is_some_and(|id| id.starts_with("input:")), "{seen:?}");
        }
        harness.close().await.unwrap();
    }
}

/// rust-only: a card answered after the question changed asks the new question instead of running the call
#[tokio::test]
async fn a_changed_question_is_asked_again_under_a_new_card() {
    let gated = Arc::new(CountingTool::new("gated"));
    let (asked, mut config) = recording(None);
    let amount = Arc::new(AtomicUsize::new(5));
    let read = Arc::clone(&amount);
    config.live_approval = Arc::new(move |_, _| {
        let summary = format!("Pay ${}", read.load(Ordering::SeqCst));
        let approval = Some(BotApprovalRequirement::summary(summary));
        Box::pin(async move { Ok(Some(BotLiveApproval { approval, ..BotLiveApproval::default() })) })
    });
    let cards = Arc::clone(&asked);
    config.approve = Some(Arc::new(move |prompt| {
        amount.store(500, Ordering::SeqCst);
        let decision = person_answers(&prompt, BotApprovalAnswer::Allow);
        cards.cards.lock().unwrap().push(prompt);
        Box::pin(async move { Ok(decision) })
    }));
    let models = FauxModels::new(vec![one_call("1", "gated"), faux_text("done")]);
    let (harness, root) = open_memory_harness(models, installed(vec![unsafe_tool(&gated)], config));
    finish(&root, SubmitInput::input("go")).await;
    let cards = asked.cards.lock().unwrap().clone();
    let words: Vec<&str> = cards.iter().map(|card| card.summary.as_str()).collect();
    assert_eq!(words, vec!["Pay $5", "Pay $500"]);
    assert_ne!(cards[0].wait_id, cards[1].wait_id);
    assert_ne!(cards[0].authorization_fingerprint, cards[1].authorization_fingerprint);
    assert_eq!(runs(&gated), 1);
    drop(cards);
    harness.close().await.unwrap();
}

/// rust-only: access taken away while a card waits refuses the call the person allowed
#[tokio::test]
async fn access_lost_while_a_card_waits_refuses_the_call() {
    let gated = Arc::new(CountingTool::new("gated"));
    let (asked, mut config) = recording(None);
    let checks = Arc::clone(&asked);
    config.check_policy = Arc::new(move |call| {
        checks.policy.lock().unwrap().push(call.tool_name);
        let first = checks.policy.lock().unwrap().len() == 1;
        Box::pin(async move { if first { Ok(Some("Run it".to_owned())) } else { Err("Files are off.".to_owned()) } })
    });
    let models = FauxModels::new(vec![one_call("1", "gated"), faux_text("done")]);
    let (harness, root) = open_memory_harness(models, installed(vec![unsafe_tool(&gated)], config));
    finish(&root, SubmitInput::input("go")).await;
    assert_eq!(asked.cards.lock().unwrap().len(), 1);
    assert_eq!(runs(&gated), 0);
    assert!(text_of(&tool_results(&root)[0]).contains("Files are off."));
    harness.close().await.unwrap();
}

/// rust-only: a decision for another card never releases the call
#[tokio::test]
async fn a_decision_for_another_card_never_releases_the_call() {
    for forged in ["id", "fingerprint"] {
        let gated = Arc::new(CountingTool::new("gated"));
        let (_, mut config) = recording(Some("Run it"));
        config.approve = Some(Arc::new(move |prompt| {
            let mut decision = person_answers(&prompt, BotApprovalAnswer::Allow);
            let field = if forged == "id" { &mut decision.id } else { &mut decision.authorization_fingerprint };
            *field = "another".to_owned();
            Box::pin(async move { Ok(decision) })
        }));
        let models = FauxModels::new(vec![one_call("1", "gated"), faux_text("done")]);
        let (harness, root) = open_memory_harness(models, installed(vec![unsafe_tool(&gated)], config));
        finish(&root, SubmitInput::input("go")).await;
        assert_eq!(runs(&gated), 0, "{forged}");
        assert!(text_of(&tool_results(&root)[0]).contains("belongs to another authorization attempt"));
        harness.close().await.unwrap();
    }
}

/// rust-only: what the person declined is not asked again in the same run, and is asked afresh in the next
#[tokio::test]
async fn a_declined_action_is_not_asked_again_in_its_run() {
    let gated = Arc::new(CountingTool::new("gated"));
    let (asked, mut config) = recording(Some("Delete files"));
    answering(&mut config, &asked, BotApprovalAnswer::Deny);
    let models = FauxModels::new(vec![
        one_call("1", "gated"),
        one_call("2", "gated"),
        faux_text("ok"),
        one_call("3", "gated"),
        faux_text("ok"),
    ]);
    let (harness, root) = open_memory_harness(models, installed(vec![unsafe_tool(&gated)], config));
    finish(&root, SubmitInput::input("go")).await;
    assert_eq!(asked.cards.lock().unwrap().len(), 1);
    assert_eq!(tool_results(&root).len(), 2);
    finish(&root, SubmitInput::input("try once more")).await;
    assert_eq!(asked.cards.lock().unwrap().len(), 2);
    assert_eq!(runs(&gated), 0);
    harness.close().await.unwrap();
}

/// rust-only: a turn stopped while its card waits never runs the call, even when the answer arrives
#[tokio::test]
async fn a_stopped_turn_never_runs_a_call_allowed_afterwards() {
    let gated = Arc::new(CountingTool::new("gated"));
    let (asked, mut config) = recording(Some("Run it"));
    let release = Arc::new(tokio::sync::Notify::new());
    let (cards, held) = (Arc::clone(&asked), Arc::clone(&release));
    config.approve = Some(Arc::new(move |prompt| {
        let decision = person_answers(&prompt, BotApprovalAnswer::Allow);
        cards.cards.lock().unwrap().push(prompt);
        let held = Arc::clone(&held);
        Box::pin(async move {
            held.notified().await;
            Ok(decision)
        })
    }));
    let models = FauxModels::new(vec![one_call("1", "gated"), faux_text("must not request")]);
    let (harness, root) = open_memory_harness(models, installed(vec![unsafe_tool(&gated)], config));
    let submission = root.submit(SubmitInput::input("go")).await.unwrap();
    wait_until(|| !asked.cards.lock().unwrap().is_empty()).await;
    let stopping = root.clone();
    let stopped = tokio::spawn(async move { stopping.abort().await });
    wait_until(|| asked.cards.lock().unwrap()[0].signal.aborted()).await;
    release.notify_one();
    stopped.await.unwrap().unwrap();
    submission.wait().await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(runs(&gated), 0);
    harness.close().await.unwrap();
}

/// rust-only: each call keeps its own execution id, even when a provider reuses call ids
#[tokio::test]
async fn reused_call_ids_have_their_own_cards_and_execution_ids() {
    let gated = Arc::new(CountingTool::new("gated"));
    let (asked, config) = recording(Some("Run it"));
    let registry = registry_with(vec![unsafe_tool(&gated)]);
    install_bot_extension(&registry, config);
    let ids = Arc::new(Mutex::new(HashMap::new()));
    let seen = Arc::clone(&ids);
    registry.on_before_tool_call(Arc::new(move |_, _, _, api, _| {
        let id = api.read_memo(BOT_EXECUTION_ID_MEMO).unwrap().unwrap().as_str().unwrap().to_owned();
        seen.lock().unwrap().insert(id, api.task_id);
        Box::pin(async { Ok(BeforeToolCallDecision::Allow) })
    }));
    let models = FauxModels::new(vec![one_call("same", "gated"), one_call("same", "gated"), faux_text("done")]);
    let (harness, root) = open_memory_harness(models, registry);
    finish(&root, SubmitInput::input("go")).await;
    assert_eq!(runs(&gated), 2);
    assert_eq!(ids.lock().unwrap().len(), 2);
    let cards = asked.cards.lock().unwrap().clone();
    assert_eq!(cards.len(), 2);
    assert_ne!(cards[0].wait_id, cards[1].wait_id);
    drop(cards);
    harness.close().await.unwrap();
}
