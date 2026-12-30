//! port-of: main/services/bot-runtime/bot-sign-in-tool.test.ts

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::ToolUpdates;
use aiden_bot_computers::control::BotComputerControlRegistry;
use aiden_bot_computers::shared::BotComputerController;
use aiden_bot_computers::types::{
    BotComputerConnection, BotComputerError, BotComputerGuestCommandResult, BotComputerSshEndpoint,
    BotComputerStartReason, BotComputerStatus, BotComputerVncEndpoint,
};
use aiden_bot_runtime::bot_browser_handoff::{
    BotBrowserHandoffDeps, BotBrowserHandoffOpener, create_bot_browser_handoff_opener,
};
use aiden_bot_runtime::bot_browser_tools::{
    BOT_BROWSER_HELD_TAB_TITLE, BotBrowserDeps, BotBrowserTurn, create_bot_browser,
};
use aiden_bot_runtime::bot_browser_types::{
    BotBrowserCommandContext, BotBrowserOwner, BotBrowserService, BrowserServiceLoader,
};
use aiden_bot_runtime::bot_computer_handoff::{
    BotComputerHandoffDeps, BotComputerHandoffHost, create_bot_computer_handoff_opener,
};
use aiden_bot_runtime::bot_handoff_open::{BotHandoffOpenFrom, BotHandoffOpened, BotHandoffOpeners, open_bot_handoff};
use aiden_bot_runtime::bot_handoffs::{BotHandoffAnswerOutcome, BotHandoffs, answer_outcome_str, create_bot_handoffs};
use aiden_bot_runtime::bot_sign_in_tool::{BotSignInDeps, BotSignInTargets, sign_in_candidate};
use aiden_bot_runtime::bot_tool_assembly::{
    BotAssembledPolicyDecision, BotToolAssemblyContext, assemble_bot_tool_candidates, check_bot_tool_policy,
};
use aiden_bot_runtime::bot_tool_policy::BotToolFacts;
use aiden_bot_runtime::contracts::{BOT_SIGN_IN_TOOL_NAME, BotHandoffKind, BotHandoffSource, BotHandoffTarget};
use aiden_bot_runtime::durable_harness::{SubmitInput, TOOL_RESULT_ENTRY_KIND};
use aiden_bot_runtime::error::{BotError, BotResult};
use aiden_bot_runtime::harness_host::BotHarnessHost;
use aiden_bot_runtime::live_projection::{BotTranscriptEntry, project_bot_transcript};
use aiden_bot_runtime::tools::{result_text, to_aiden_object};
use aiden_browser::policies::BrowserApprovalTarget;
use aiden_browser::tools::BrowserToolCommandResult;
use aiden_browser::types::{
    BrowserAppearance, BrowserHeldForPerson, BrowserHoldReason, BrowserState, BrowserTab, BrowserViewport,
    built_in_browser_profiles,
};
use serde_json::{Value, json};

use crate::support::{
    FauxModels, child_arguments, faux_call, faux_config, faux_text, faux_tool_use, host_for, kill_child,
    open_memory_harness, print_tag, registry_with, spawn_child, wait_for_child_tag, wait_until,
};

const CHILD_MARKER: &str = "bot-sign-in-child";
const SIGNED_IN_TEXT: &str = "The person says they signed in to https://github.com. Check with browser_snapshot; never ask for or type their password.";
const SKIPPED_TEXT: &str = "The person chose not to do this: Sign in to github.com. Do not try another way to do it; say what you will do instead.";
const SIGN_IN_ARGS: fn() -> Value = || {
    json!({
        "site": "https://GitHub.com/login?return_to=%2Fissues",
        "why": "I need your GitHub account to read your issues.",
    })
};

fn sign_in_entries(
    bot_id: &str,
    handoffs: &BotHandoffs,
    deps: BotSignInDeps,
) -> Vec<aiden_bot_runtime::tools::BotToolCandidate> {
    vec![sign_in_candidate(bot_id, handoffs, deps)]
}

fn sign_in_results(entries: &[aiden_bot_runtime::durable_harness::EntryRecord]) -> Vec<Value> {
    entries
        .iter()
        .filter(|entry| entry.kind == TOOL_RESULT_ENTRY_KIND)
        .filter_map(|entry| entry.model.first().cloned())
        .filter(|message| message.get("toolName").and_then(Value::as_str) == Some(BOT_SIGN_IN_TOOL_NAME))
        .collect()
}

fn text_of(message: &Value) -> String {
    message["content"]
        .as_array()
        .map(|parts| {
            parts.iter().filter_map(|part| part.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("")
        })
        .unwrap_or_default()
}

fn answer_rows(entries: &[aiden_bot_runtime::durable_harness::EntryRecord]) -> Vec<BotTranscriptEntry> {
    project_bot_transcript(entries)
        .into_iter()
        .filter(|entry| matches!(entry, BotTranscriptEntry::HandoffResult { .. }))
        .collect()
}

fn sign_in_once(args: Option<Value>) -> aiden_pi_ai::types::AssistantMessage {
    faux_tool_use(vec![faux_call("call-sign-in", "sign_in", args.unwrap_or_else(SIGN_IN_ARGS))])
}

async fn profile_host(
    profile: &Path,
    bot_id: &str,
    handoffs: &BotHandoffs,
    faux: Arc<FauxModels>,
) -> (BotHarnessHost, aiden_bot_runtime::harness_host::BotHarnessOpenResult) {
    let handoffs_for = handoffs.clone();
    let host = host_for(
        profile,
        faux,
        Arc::new(move |id| registry_with(sign_in_entries(id.bot_id(), &handoffs_for, BotSignInDeps::default()))),
        None,
    );
    let opened = host.open(bot_id).await.unwrap();
    (host, opened)
}

async fn submission_done(conversation: &aiden_bot_runtime::durable_harness::DurableConversation, request_id: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let status =
            conversation.submission_by_request(request_id).unwrap().map(|record| record.status).unwrap_or_default();
        if status == "done" {
            return;
        }
        if tokio::time::Instant::now() > deadline {
            panic!("timed out waiting for submission {request_id}");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Child-process half of the crash tests; returns immediately in normal test runs.
#[test]
fn sign_in_scenario_child() {
    let Some(arguments) = child_arguments(CHILD_MARKER) else { return };
    let profile = arguments[0].clone();
    let bot_id = arguments[1].clone();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async move {
        let handoffs = create_bot_handoffs();
        let handoffs_for_change = handoffs.clone();
        let _unsubscribe = handoffs.on_change(move |id| {
            if let Some(prompt) = handoffs_for_change.pending(Some(id)).into_iter().next() {
                print_tag("HANDOFF", &prompt.wait_id);
            }
        });
        let faux = FauxModels::new(vec![sign_in_once(None)]);
        let handoffs_for_registry = handoffs.clone();
        let host = host_for(
            Path::new(&profile),
            faux,
            Arc::new(move |id| {
                registry_with(sign_in_entries(id.bot_id(), &handoffs_for_registry, BotSignInDeps::default()))
            }),
            None,
        );
        let opened = host.open(&bot_id).await.unwrap();
        opened.conversation.configure(faux_config()).unwrap();
        let _submission = opened
            .conversation
            .submit(SubmitInput::input("log in to my bank").with_request_id("handoff"))
            .await
            .unwrap();
        wait_until(|| !handoffs.pending(Some(&bot_id)).is_empty()).await;
        std::future::pending::<()>().await;
    });
}

/// ts: a Bot asks the person to sign in, waits, and I'm signed in becomes one tool result and one line on their side
#[tokio::test]
async fn a_bot_asks_the_person_to_sign_in_waits_and_im_signed_in_becomes_one_tool_result_and_one_line_on_their_side() {
    let faux = FauxModels::new(vec![sign_in_once(None), faux_text("Thanks, I'll look at your issues now.")]);
    let handoffs = create_bot_handoffs();
    let (harness, root) =
        open_memory_harness(faux.clone(), registry_with(sign_in_entries("bot-s", &handoffs, BotSignInDeps::default())));
    let handle = root.submit(SubmitInput::input("triage my GitHub issues")).await.unwrap();
    wait_until(|| !handoffs.pending(Some("bot-s")).is_empty()).await;
    let card = handoffs.pending(Some("bot-s")).remove(0);
    assert!(faux.offered.lock().unwrap()[0].iter().any(|name| name == BOT_SIGN_IN_TOOL_NAME));
    assert_eq!(card.kind, BotHandoffKind::SignIn);
    assert_eq!(card.source, BotHandoffSource::Tool);
    assert_eq!(card.action, "Sign in to github.com");
    assert_eq!(card.origin.as_deref(), Some("https://github.com"));
    assert_eq!(card.open.as_ref().map(|open| open.url.as_str()), Some("https://github.com"));
    assert_eq!(card.target, Some(BotHandoffTarget::Browser));
    assert_eq!(card.why.as_deref(), Some("I need your GitHub account to read your issues."));

    assert_eq!(answer_outcome_str(handoffs.answer("bot-s", &card.wait_id, &json!({ "outcome": "done" }))), "answered");
    assert_eq!(handle.wait().await.unwrap().status, "done");
    let entries = root.context(None).unwrap().entries;
    let results = sign_in_results(&entries);
    assert_eq!(results.len(), 1, "the answer is recorded once");
    assert_eq!(results[0].get("isError").and_then(Value::as_bool), Some(false));
    assert_eq!(text_of(&results[0]), SIGNED_IN_TEXT);
    let rows = answer_rows(&entries);
    assert_eq!(rows.len(), 1);
    match &rows[0] {
        BotTranscriptEntry::HandoffResult { id, kind, outcome, action, origin, .. } => {
            assert_eq!(id, &format!("handoff:{}", card.tool_call_id));
            assert_eq!(kind, "sign_in");
            assert_eq!(outcome, "done");
            assert_eq!(action, "Sign in to github.com");
            assert_eq!(origin.as_deref(), Some("https://github.com"));
        }
        other => panic!("unexpected row {other:?}"),
    }
    assert_eq!(faux.calls(), 2, "the model continues once, after the answer");
    harness.close().await.unwrap();
}

/// ts: Skip tells the model not to find another way in, and reads as skipped on the person's side
#[tokio::test]
async fn skip_tells_the_model_not_to_find_another_way_in_and_reads_as_skipped_on_the_persons_side() {
    let faux = FauxModels::new(vec![
        sign_in_once(Some(json!({ "site": "github.com" }))),
        faux_text("Okay, I'll work from what you paste."),
    ]);
    let handoffs = create_bot_handoffs();
    let (harness, root) = open_memory_harness(
        faux.clone(),
        registry_with(sign_in_entries("bot-skip", &handoffs, BotSignInDeps::default())),
    );
    let handle = root.submit(SubmitInput::input("triage")).await.unwrap();
    wait_until(|| !handoffs.pending(Some("bot-skip")).is_empty()).await;
    let card = handoffs.pending(Some("bot-skip")).remove(0);
    assert_eq!(card.why, None);
    assert_eq!(
        handoffs.answer("bot-skip", &card.wait_id, &json!({ "outcome": "skipped", "note": "Use the public page." })),
        BotHandoffAnswerOutcome::Answered
    );
    assert_eq!(handle.wait().await.unwrap().status, "done");
    let entries = root.context(None).unwrap().entries;
    let results = sign_in_results(&entries);
    assert_eq!(text_of(&results[0]), format!("{SKIPPED_TEXT}\nTheir note: Use the public page."));
    let rows = answer_rows(&entries);
    match &rows[0] {
        BotTranscriptEntry::HandoffResult { kind, outcome, note, .. } => {
            assert_eq!(kind, "sign_in");
            assert_eq!(outcome, "skipped");
            assert_eq!(note.as_deref(), Some("Use the public page."));
        }
        other => panic!("unexpected row {other:?}"),
    }
    harness.close().await.unwrap();
}

/// ts: a site that isn't a public https site, or a computer the Bot doesn't have, is an error result and never shows a card
#[tokio::test]
async fn a_site_that_isnt_a_public_https_site_or_a_computer_the_bot_doesnt_have_is_an_error_result_and_never_shows_a_card()
 {
    let sites = [
        "http://github.com",
        "https://ada:secret@github.com",
        "https://github.com:8443",
        "https://127.0.0.1",
        "https://2130706433",
        "https://[::1]",
        "localhost",
        "https://intranet.localhost",
        "intranet",
        "javascript:alert(1)",
    ];
    let mut calls = Vec::new();
    for (index, site) in sites.iter().enumerate() {
        calls.push(faux_call(&format!("bad-{index}"), "sign_in", json!({ "site": site })));
    }
    calls.push(faux_call("computer", "sign_in", json!({ "site": "github.com", "where": "computer" })));
    calls.push(faux_call("long", "sign_in", json!({ "site": format!("{}.com", "a".repeat(150)) })));
    let faux = FauxModels::new(vec![faux_tool_use(calls), faux_text("I'll ask for a real site.")]);
    let handoffs = create_bot_handoffs();
    let shown = Arc::new(AtomicUsize::new(0));
    let shown_for = Arc::clone(&shown);
    let handoffs_for = handoffs.clone();
    let _unsubscribe = handoffs.on_change(move |_| {
        shown_for.fetch_add(handoffs_for.pending(None).len(), Ordering::SeqCst);
    });
    let deps = BotSignInDeps {
        bot_name: Some(Arc::new(|_| Box::pin(async { Some("Ada".to_owned()) }))),
        ..BotSignInDeps::default()
    };
    let (harness, root) = open_memory_harness(faux, registry_with(sign_in_entries("bot-bad", &handoffs, deps)));
    let handle = root.submit(SubmitInput::input("sign in")).await.unwrap();
    assert_eq!(handle.wait().await.unwrap().status, "done");
    let entries = root.context(None).unwrap().entries;
    let results = sign_in_results(&entries);
    assert_eq!(results.len(), sites.len() + 2);
    assert!(
        results.iter().all(|result| result.get("isError").and_then(Value::as_bool) == Some(true)),
        "each bad call failed"
    );
    let by_id: HashMap<String, String> = results
        .iter()
        .map(|result| (result.get("toolCallId").and_then(Value::as_str).unwrap_or("").to_owned(), text_of(result)))
        .collect();
    for (index, site) in sites.iter().enumerate() {
        let message = &by_id[&format!("bad-{index}")];
        assert!(message.contains("Use an https site name like github.com."), "{site}: {message}");
    }
    assert!(by_id["computer"].contains("Ada has no computer to sign in on yet."), "{}", by_id["computer"]);
    assert!(by_id["long"].contains("too long to show on a card"), "{}", by_id["long"]);
    assert_eq!(shown.load(Ordering::SeqCst), 0, "no card was ever shown");
    assert!(answer_rows(&entries).is_empty());
    harness.close().await.unwrap();
}

/// ts: quitting while a sign-in waits withdraws it; Resume shows it again under the same waitId and applies one answer
#[tokio::test]
async fn quitting_while_a_sign_in_waits_withdraws_it_resume_shows_it_again_under_the_same_wait_id_and_applies_one_answer()
 {
    let profile = tempfile::tempdir().unwrap();
    let first_run = create_bot_handoffs();
    let faux_before = FauxModels::new(vec![sign_in_once(None)]);
    let (before_host, before) = profile_host(profile.path(), "bot-quit", &first_run, faux_before).await;
    before.conversation.configure(faux_config()).unwrap();
    before.conversation.submit(SubmitInput::input("triage").with_request_id("quit-1")).await.unwrap();
    wait_until(|| !first_run.pending(Some("bot-quit")).is_empty()).await;
    let asked = first_run.pending(Some("bot-quit")).remove(0);
    before_host.shutdown().await.unwrap();
    assert!(first_run.pending(Some("bot-quit")).is_empty(), "quitting withdraws the card");

    let handoffs = create_bot_handoffs();
    let faux = FauxModels::new(vec![faux_text("Signed in, checking now.")]);
    let (reopened_host, reopened) = profile_host(profile.path(), "bot-quit", &handoffs, faux.clone()).await;
    assert!(handoffs.pending(Some("bot-quit")).is_empty(), "nothing is shown before Resume");
    assert_eq!(reopened.harness.inspect().unwrap().interrupted_submissions.len(), 1);
    reopened.harness.resume().await.unwrap();
    wait_until(|| !handoffs.pending(Some("bot-quit")).is_empty()).await;
    let again = handoffs.pending(Some("bot-quit")).remove(0);
    assert_eq!(again.wait_id, asked.wait_id);
    assert_eq!(again.kind, BotHandoffKind::SignIn);
    assert_eq!(
        handoffs.answer("bot-quit", &asked.wait_id, &json!({ "outcome": "done" })),
        BotHandoffAnswerOutcome::Answered
    );
    submission_done(&reopened.conversation, "quit-1").await;
    let entries = reopened.conversation.context(None).unwrap().entries;
    let answered: Vec<String> = sign_in_results(&entries)
        .iter()
        .filter(|result| result.get("isError").and_then(Value::as_bool) != Some(true))
        .map(text_of)
        .collect();
    assert_eq!(answered, vec![SIGNED_IN_TEXT.to_owned()]);
    assert_eq!(faux.calls(), 1, "the sign-in is not re-generated, only the follow-up");
    reopened_host.shutdown().await.unwrap();
}

/// ts: after SIGKILL while a sign-in waits, Resume shows it under the same waitId and applies one answer
#[tokio::test]
async fn after_sigkill_while_a_sign_in_waits_resume_shows_it_under_the_same_wait_id_and_applies_one_answer() {
    let profile = tempfile::tempdir().unwrap();
    let mut child = spawn_child(
        "bot_sign_in_tool::sign_in_scenario_child",
        CHILD_MARKER,
        &[profile.path().to_string_lossy().into_owned(), "bot-s-kill".to_owned()],
    );
    let child_wait_id = wait_for_child_tag(&mut child, "HANDOFF");
    kill_child(&mut child);

    let handoffs = create_bot_handoffs();
    let faux = FauxModels::new(vec![faux_text("Thanks, I'll carry on.")]);
    let (host, reopened) = profile_host(profile.path(), "bot-s-kill", &handoffs, faux.clone()).await;
    assert_eq!(reopened.harness.inspect().unwrap().interrupted_submissions.len(), 1);
    reopened.harness.resume().await.unwrap();
    wait_until(|| !handoffs.pending(Some("bot-s-kill")).is_empty()).await;
    assert_eq!(handoffs.pending(Some("bot-s-kill"))[0].wait_id, child_wait_id, "the card keeps its waitId");
    assert_eq!(
        handoffs.answer("bot-s-kill", &child_wait_id, &json!({ "outcome": "done" })),
        BotHandoffAnswerOutcome::Answered
    );
    assert_eq!(
        handoffs.answer("bot-s-kill", &child_wait_id, &json!({ "outcome": "skipped" })),
        BotHandoffAnswerOutcome::NotWaiting
    );
    submission_done(&reopened.conversation, "handoff").await;
    let entries = reopened.conversation.context(None).unwrap().entries;
    let results = sign_in_results(&entries);
    assert_eq!(results.iter().map(text_of).collect::<Vec<_>>(), vec![SIGNED_IN_TEXT.to_owned()]);
    host.shutdown().await.unwrap();
}

/* ------------------------------------------------------------------------- */
/* The sign-in tab in the Bot's own browser                                   */
/* ------------------------------------------------------------------------- */

#[allow(dead_code)]
fn browser_tab(workspace_id: &str, id: &str, url: &str) -> BrowserTab {
    BrowserTab {
        presentation_chat_id: None,
        selected_in_chat: None,
        id: id.to_owned(),
        workspace_id: workspace_id.to_owned(),
        profile_id: "bot:bot-tab".to_owned(),
        url: url.to_owned(),
        title: format!("Page {id}"),
        favicon: None,
        loading: false,
        can_go_back: true,
        can_go_forward: false,
        error: None,
        crashed: false,
        audible: false,
        muted: false,
        viewport: BrowserViewport::default(),
        appearance: BrowserAppearance::System,
        zoom: 1.0,
        recording: false,
        grabbing: None,
        agent_controlling: false,
        floating: false,
        picture_in_picture: None,
        visible: Some(true),
        held_for_person: None,
    }
}

struct FakeBrowserState {
    workspace_id: String,
    tabs: Vec<BrowserTab>,
    holds: HashMap<String, String>,
    opened: Vec<Value>,
}

struct FakeBotBrowser {
    state: Mutex<FakeBrowserState>,
}

impl FakeBotBrowser {
    fn new(workspace_id: &str) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(FakeBrowserState {
                workspace_id: workspace_id.to_owned(),
                tabs: vec![browser_tab(workspace_id, "tab-1", "https://github.com/issues")],
                holds: HashMap::new(),
                opened: Vec::new(),
            }),
        })
    }

    fn opened(&self) -> Vec<Value> {
        self.state.lock().unwrap().opened.clone()
    }

    fn holds(&self) -> HashMap<String, String> {
        self.state.lock().unwrap().holds.clone()
    }

    fn browse(&self, tab_id: &str, url: &str, title: &str) {
        let mut state = self.state.lock().unwrap();
        if let Some(tab) = state.tabs.iter_mut().find(|tab| tab.id == tab_id) {
            tab.url = url.to_owned();
            tab.title = title.to_owned();
        }
    }

    fn tab_held_for_person(&self, tab_id: &str) -> Option<BrowserHeldForPerson> {
        self.state.lock().unwrap().tabs.iter().find(|tab| tab.id == tab_id).and_then(|tab| tab.held_for_person)
    }

    fn tab_count(&self) -> usize {
        self.state.lock().unwrap().tabs.len()
    }
}

#[async_trait::async_trait]
impl BotBrowserService for FakeBotBrowser {
    fn get_bot_state(&self, workspace_id: &str) -> aiden_browser::types::BrowserState {
        self.get_state(workspace_id)
    }
    fn has_owner(&self, _: &str) -> bool {
        true
    }
    fn transfer_owner(&self, _: &str, _: aiden_bot_runtime::bot_browser_types::BotBrowserOwner) {
        unreachable!("no tool turn runs here")
    }
    async fn probe_agent_target(
        &self,
        _: &str,
        _: &str,
        _: aiden_bot_runtime::bot_browser_types::BrowserProbeTarget,
    ) -> Result<Option<aiden_bot_runtime::bot_browser_types::BrowserFieldProbe>, String> {
        unreachable!("no element is probed here")
    }
    fn close_bot_tabs(&self, _: &str) {
        unreachable!("no Bot is deleted here")
    }
    fn get_state(&self, _workspace_id: &str) -> BrowserState {
        let state = self.state.lock().unwrap();
        let mut browser_state = BrowserState::empty(&state.workspace_id);
        browser_state.revision = 1;
        browser_state.tabs = state.tabs.clone();
        browser_state.active_tab_id = state.tabs.last().map(|tab| tab.id.clone());
        browser_state.profiles = built_in_browser_profiles();
        browser_state
    }

    async fn command(
        &self,
        workspace_id: &str,
        command: Value,
        context: BotBrowserCommandContext,
    ) -> Result<BrowserToolCommandResult, String> {
        if context.source == "user" {
            self.state.lock().unwrap().opened.push(command.clone());
        }
        let action = command.get("action").and_then(Value::as_str).unwrap_or("");
        if action == "create" {
            let tab_id = {
                let mut state = self.state.lock().unwrap();
                let tab_id = format!("tab-{}", state.tabs.len() + 1);
                let url = command.get("url").and_then(Value::as_str).unwrap_or("about:blank");
                let tab = browser_tab(workspace_id, &tab_id, url);
                state.tabs.push(tab);
                tab_id
            };
            return Ok(BrowserToolCommandResult {
                state: self.get_state(workspace_id),
                tab_id: Some(tab_id),
                value: None,
                snapshot: None,
                recording: None,
            });
        }
        let tab_id = command.get("tabId").and_then(Value::as_str).map(str::to_owned);
        Ok(BrowserToolCommandResult {
            state: self.get_state(workspace_id),
            tab_id,
            value: None,
            snapshot: None,
            recording: None,
        })
    }

    fn get_approval_target(&self, workspace_id: &str, tab_id: Option<&str>) -> BrowserApprovalTarget {
        BrowserApprovalTarget {
            workspace_id: workspace_id.to_owned(),
            tab_id: tab_id.unwrap_or("tab-1").to_owned(),
            url: "https://github.com/issues".to_owned(),
            document_revision: "doc:1".to_owned(),
            control_revision: 0,
        }
    }

    fn hold(&self, _workspace_id: &str, tab_id: &str, hold_id: &str, reason: BrowserHoldReason, _show: bool) {
        let mut state = self.state.lock().unwrap();
        state.holds.insert(tab_id.to_owned(), hold_id.to_owned());
        if let Some(tab) = state.tabs.iter_mut().find(|tab| tab.id == tab_id) {
            tab.held_for_person = Some(BrowserHeldForPerson { reason });
        }
    }

    fn release(&self, _workspace_id: &str, hold_id: &str) {
        let mut state = self.state.lock().unwrap();
        let released: Vec<String> =
            state.holds.iter().filter(|(_, hold)| hold.as_str() == hold_id).map(|(tab, _)| tab.clone()).collect();
        for tab_id in released {
            state.holds.remove(&tab_id);
            if let Some(tab) = state.tabs.iter_mut().find(|tab| tab.id == tab_id) {
                tab.held_for_person = None;
            }
        }
    }
}

fn browser_tools(browser: &Arc<FakeBotBrowser>) -> aiden_bot_runtime::bot_browser_tools::BotBrowser {
    let service = Arc::clone(browser);
    let loader: BrowserServiceLoader = Arc::new(move || {
        let service = Arc::clone(&service);
        Box::pin(async move { Ok(service as Arc<dyn BotBrowserService>) })
    });
    create_bot_browser(BotBrowserDeps {
        service: loader,
        mint_owner: Arc::new(|| Some(BotBrowserOwner::new(1, "document-1"))),
    })
}

async fn open_sign_in_desktop(
    prompt: &aiden_bot_runtime::contracts::BotPendingHandoff,
    openers: &BotHandoffOpeners,
) -> BotHandoffOpened {
    open_bot_handoff(prompt, BotHandoffOpenFrom::Desktop, openers).await.unwrap()
}

/// ts: Open sign-in holds a new tab of the Bot's browser for the person; the Bot sees no address while held and gets it back on I'm signed in
#[tokio::test]
async fn open_sign_in_holds_a_new_tab_of_the_bots_browser_for_the_person_the_bot_sees_no_address_while_held_and_gets_it_back_on_im_signed_in()
 {
    let workspace = "bot-home-s-open";
    let bot_id = "bot-tab-open";
    let browser_state = FakeBotBrowser::new(workspace);
    let handoffs = create_bot_handoffs();
    let faux = FauxModels::new(vec![sign_in_once(None), faux_text("Signed in.")]);
    let (harness, root) =
        open_memory_harness(faux, registry_with(sign_in_entries(bot_id, &handoffs, BotSignInDeps::default())));
    let browser = browser_tools(&browser_state);
    let tools = browser
        .candidates(
            bot_id,
            BotBrowserTurn {
                workspace_id: workspace.to_owned(),
                chat_id: "chat-1".to_owned(),
                generation_id: "gen-1".to_owned(),
                supports_images: true,
                bot_name: "Ada".to_owned(),
            },
        )
        .await
        .unwrap();
    let status = tools.iter().find(|candidate| candidate.tool.name() == "browser_status").unwrap().tool.clone();
    let gateway = tools.iter().find(|candidate| candidate.tool.name() == "browser").unwrap().tool.clone();
    let handle = root.submit(SubmitInput::input("triage")).await.unwrap();
    wait_until(|| !handoffs.pending(Some(bot_id)).is_empty()).await;
    let card = handoffs.pending(Some(bot_id)).remove(0);

    let service = Arc::clone(&browser_state);
    let loader: BrowserServiceLoader = Arc::new(move || {
        let service = Arc::clone(&service);
        Box::pin(async move { Ok(service as Arc<dyn BotBrowserService>) })
    });
    let opener: BotBrowserHandoffOpener = create_bot_browser_handoff_opener(BotBrowserHandoffDeps {
        service: loader,
        handoffs: handoffs.clone(),
        workspace: Arc::new(move |id| {
            let id = id.to_owned();
            Box::pin(async move { Ok((id == bot_id).then(|| workspace.to_owned())) })
        }),
        has_browser_access: Arc::new(|_| Box::pin(async { true })),
        mint_owner: Arc::new(|| Some(BotBrowserOwner::new(1, "document-1"))),
        on_release_error: None,
    });
    let external_called = Arc::new(AtomicBool::new(false));
    let external_flag = Arc::clone(&external_called);
    let opener_for = Arc::clone(&opener);
    let openers = BotHandoffOpeners {
        external: Arc::new(move |_| {
            external_flag.store(true, Ordering::SeqCst);
            Box::pin(async { Err(BotError::new("a sign-in never opens in the system browser")) })
        }),
        focus_chat: Arc::new(|_| Box::pin(async { Ok(()) })),
        bot_browser: Some(Arc::new(move |bot_id, wait_id, url, hold| {
            let wait_id = wait_id.to_owned();
            let bot_id = bot_id.to_owned();
            let url = url.map(str::to_owned);
            let hold = hold.to_owned();
            let opener = Arc::clone(&opener_for);
            Box::pin(async move { opener(bot_id, wait_id, url, hold, None).await })
        })),
        bot_computer: None,
        on_opener_error: None,
    };

    assert_eq!(open_sign_in_desktop(&card, &openers).await, BotHandoffOpened::Browser);
    assert_eq!(browser_state.opened(), vec![json!({ "action": "create", "url": "https://github.com", "show": true })]);
    assert_eq!(browser_state.holds().get("tab-2").map(String::as_str), Some(card.wait_id.as_str()));
    assert_eq!(
        browser_state.tab_held_for_person("tab-2"),
        Some(BrowserHeldForPerson { reason: BrowserHoldReason::SignIn })
    );

    browser_state.browse(
        "tab-2",
        "https://github.com/sessions/two-factor?return_to=%2Fissues",
        "Two-factor authentication",
    );
    let seen_result = status
        .execute("status-1", to_aiden_object(json!({ "tabId": "tab-2" })), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    let seen: Value = serde_json::from_str(&result_text(&seen_result)).unwrap();
    assert_eq!(seen["url"], "");
    assert_eq!(seen["title"], BOT_BROWSER_HELD_TAB_TITLE);
    let listing = result_text(
        &gateway
            .execute("gateway-1", to_aiden_object(json!({})), CancelSignal::new(), ToolUpdates::new())
            .await
            .unwrap(),
    );
    assert!(!listing.contains("two-factor"), "the gateway lists the tab without its address");
    assert!(!listing.contains("Two-factor authentication"));
    assert!(listing.contains("\"usedByThePerson\":true"), "{listing}");

    assert_eq!(
        open_sign_in_desktop(&handoffs.get(bot_id, &card.wait_id).unwrap(), &openers).await,
        BotHandoffOpened::Browser
    );
    assert_eq!(browser_state.opened().last().cloned(), Some(json!({ "action": "select", "tabId": "tab-2" })));
    assert_eq!(browser_state.tab_count(), 2);

    browser_state.browse("tab-2", "https://github.com/issues", "Issues");
    assert_eq!(
        handoffs.answer(bot_id, &card.wait_id, &json!({ "outcome": "done" })),
        BotHandoffAnswerOutcome::Answered
    );
    assert_eq!(handle.wait().await.unwrap().status, "done");
    wait_until(|| browser_state.tab_held_for_person("tab-2").is_none()).await;
    let after_result = status
        .execute("status-2", to_aiden_object(json!({ "tabId": "tab-2" })), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    let after: Value = serde_json::from_str(&result_text(&after_result)).unwrap();
    assert_eq!(after["url"], "https://github.com/issues");
    assert_eq!(after["title"], "Issues");
    assert!(!external_called.load(Ordering::SeqCst));
    harness.close().await.unwrap();
}

/// ts: Stop while the person is signing in withdraws the card and gives the Bot its tab back
#[tokio::test]
async fn stop_while_the_person_is_signing_in_withdraws_the_card_and_gives_the_bot_its_tab_back() {
    let workspace = "bot-home-s-stop";
    let bot_id = "bot-tab-stop";
    let browser_state = FakeBotBrowser::new(workspace);
    let handoffs = create_bot_handoffs();
    let faux = FauxModels::new(vec![sign_in_once(None), faux_text("never requested")]);
    let (harness, root) =
        open_memory_harness(faux, registry_with(sign_in_entries(bot_id, &handoffs, BotSignInDeps::default())));
    let handle = root.submit(SubmitInput::input("triage")).await.unwrap();
    wait_until(|| !handoffs.pending(Some(bot_id)).is_empty()).await;
    let card = handoffs.pending(Some(bot_id)).remove(0);
    let service = Arc::clone(&browser_state);
    let loader: BrowserServiceLoader = Arc::new(move || {
        let service = Arc::clone(&service);
        Box::pin(async move { Ok(service as Arc<dyn BotBrowserService>) })
    });
    let opener: BotBrowserHandoffOpener = create_bot_browser_handoff_opener(BotBrowserHandoffDeps {
        service: loader,
        handoffs: handoffs.clone(),
        workspace: Arc::new(move |id| {
            let id = id.to_owned();
            Box::pin(async move { Ok((id == bot_id).then(|| workspace.to_owned())) })
        }),
        has_browser_access: Arc::new(|_| Box::pin(async { true })),
        mint_owner: Arc::new(|| Some(BotBrowserOwner::new(1, "document-1"))),
        on_release_error: None,
    });
    let openers = BotHandoffOpeners {
        external: Arc::new(|_| Box::pin(async { Err(BotError::new("never external")) })),
        focus_chat: Arc::new(|_| Box::pin(async { Ok(()) })),
        bot_browser: Some(Arc::new(move |bot_id, wait_id, url, hold| {
            let bot_id = bot_id.to_owned();
            let wait_id = wait_id.to_owned();
            let url = url.map(str::to_owned);
            let hold = hold.to_owned();
            let opener = Arc::clone(&opener);
            Box::pin(async move { opener(bot_id, wait_id, url, hold, None).await })
        })),
        bot_computer: None,
        on_opener_error: None,
    };
    assert_eq!(
        open_sign_in_desktop(&handoffs.get(bot_id, &card.wait_id).unwrap(), &openers).await,
        BotHandoffOpened::Browser
    );
    assert_eq!(
        browser_state.tab_held_for_person("tab-2"),
        Some(BrowserHeldForPerson { reason: BrowserHoldReason::SignIn })
    );

    root.abort().await.unwrap();
    assert_eq!(handle.wait().await.unwrap().status, "unanswered");
    wait_until(|| browser_state.holds().is_empty()).await;
    assert_eq!(browser_state.tab_held_for_person("tab-2"), None);
    assert!(browser_state.holds().is_empty());
    let entries = root.context(None).unwrap().entries;
    let results = sign_in_results(&entries);
    assert!(
        results.iter().all(|result| result.get("isError").and_then(Value::as_bool) == Some(true)),
        "no answer was recorded"
    );
    assert!(answer_rows(&entries).is_empty());
    harness.close().await.unwrap();
}

/* ------------------------------------------------------------------------- */
/* The Bot's own computer                                                     */
/* ------------------------------------------------------------------------- */

fn computer_status(bot_id: &str) -> BotComputerStatus {
    BotComputerStatus {
        bot_id: bot_id.to_owned(),
        vm_name: "aiden-bot-pc".to_owned(),
        // The registry has no scopes here, so a Bot's computer goes by the Bot's id.
        computer_id: bot_id.to_owned(),
        computer_name: "Research".to_owned(),
        shared: false,
        state: aiden_bot_computers::shared::BotComputerRunState::Stopped,
        base_build: String::new(),
        outdated: false,
        last_used_at: None,
        controller: BotComputerController::Bot,
        activity: None,
        active_bot_id: None,
        queue_position: None,
    }
}

struct ComputerHost {
    commands: Arc<Mutex<Vec<String>>>,
}

impl BotComputerHandoffHost for ComputerHost {
    fn computer(&self, bot_id: &str) -> Pin<Box<dyn Future<Output = Option<BotComputerStatus>> + Send>> {
        let bot_id = bot_id.to_owned();
        Box::pin(async move { Some(computer_status(&bot_id)) })
    }

    fn ensure_running(
        &self,
        _bot_id: &str,
        _reason: BotComputerStartReason,
    ) -> Pin<Box<dyn Future<Output = Result<BotComputerConnection, BotComputerError>> + Send>> {
        Box::pin(async {
            Ok(BotComputerConnection {
                vm_name: "aiden-bot-pc".to_owned(),
                ip: "192.168.64.5".to_owned(),
                vnc: BotComputerVncEndpoint {
                    host: "127.0.0.1".to_owned(),
                    port: 5901,
                    password: "vnc-secret".to_owned(),
                },
                ssh: BotComputerSshEndpoint { host: "192.168.64.5".to_owned(), user: "lume".to_owned() },
            })
        })
    }

    fn run_guest_command(
        &self,
        _bot_id: &str,
        command: &str,
        _timeout_ms: u64,
        _max_output_bytes: usize,
    ) -> Pin<Box<dyn Future<Output = Result<BotComputerGuestCommandResult, BotComputerError>> + Send>> {
        self.commands.lock().unwrap().push(command.to_owned());
        Box::pin(async {
            Ok(BotComputerGuestCommandResult {
                exit_code: Some(0),
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                timed_out: false,
            })
        })
    }
}

/// ts: a Bot with its own computer and no browser signs in on the computer: Open hands the person the computer, and I'm signed in gives it back
#[tokio::test]
async fn a_bot_with_its_own_computer_and_no_browser_signs_in_on_the_computer_open_hands_the_person_the_computer_and_im_signed_in_gives_it_back()
 {
    let faux = FauxModels::new(vec![
        faux_tool_use(vec![
            faux_call("browser", "sign_in", json!({ "site": "github.com", "where": "browser" })),
            faux_call("computer", "sign_in", json!({ "site": "github.com", "why": "I need your GitHub account." })),
        ]),
        faux_text("Signed in on my computer."),
    ]);
    let handoffs = create_bot_handoffs();
    let control = BotComputerControlRegistry::new();
    let commands = Arc::new(Mutex::new(Vec::new()));
    let deps = BotSignInDeps {
        bot_name: Some(Arc::new(|_| Box::pin(async { Some("Ada".to_owned()) }))),
        has_browser: Some(Arc::new(|_| Box::pin(async { false }))),
        has_computer: Some(Arc::new(|_| Box::pin(async { true }))),
        targets: BotSignInTargets { browser: false, computer: true },
    };
    let (harness, root) = open_memory_harness(faux.clone(), registry_with(sign_in_entries("bot-pc", &handoffs, deps)));
    let handle = root.submit(SubmitInput::input("triage my GitHub issues")).await.unwrap();
    wait_until(|| !handoffs.pending(Some("bot-pc")).is_empty()).await;
    let card = handoffs.pending(Some("bot-pc")).remove(0);
    assert_eq!(card.target, Some(BotHandoffTarget::Computer), "a Bot without a browser signs in on its computer");

    let opener = create_bot_computer_handoff_opener(BotComputerHandoffDeps {
        host: Arc::new(ComputerHost { commands: Arc::clone(&commands) }),
        control: control.clone(),
        handoffs: handoffs.clone(),
        enabled: true,
        on_error: None,
    });
    let openers = BotHandoffOpeners {
        external: Arc::new(|_| Box::pin(async { Err(BotError::new("a sign-in never opens in the system browser")) })),
        focus_chat: Arc::new(|_| Box::pin(async { Ok(()) })),
        bot_browser: Some(Arc::new(|_, _, _, _| Box::pin(async { Err(BotError::new("not in the Bot's browser")) }))),
        bot_computer: Some(Arc::new(move |bot_id, wait_id, url| {
            let bot_id = bot_id.to_owned();
            let wait_id = wait_id.to_owned();
            let url = url.map(str::to_owned);
            let opener = Arc::clone(&opener);
            Box::pin(async move { opener(bot_id, wait_id, url).await })
        })),
        on_opener_error: None,
    };
    assert_eq!(open_sign_in_desktop(&card, &openers).await, BotHandoffOpened::Computer);
    assert_eq!(
        control.controller("bot-pc"),
        BotComputerController::Person,
        "the person has the computer while they sign in"
    );
    assert!(
        commands.lock().unwrap().iter().any(|command| command.contains("https://github.com")),
        "the site opened in the computer"
    );

    assert_eq!(
        handoffs.answer("bot-pc", &card.wait_id, &json!({ "outcome": "done" })),
        BotHandoffAnswerOutcome::Answered
    );
    assert_eq!(handle.wait().await.unwrap().status, "done");
    wait_until(|| control.controller("bot-pc") == BotComputerController::Bot).await;
    let entries = root.context(None).unwrap().entries;
    let results = sign_in_results(&entries);
    let by_id: HashMap<String, Value> = results
        .iter()
        .map(|result| (result.get("toolCallId").and_then(Value::as_str).unwrap_or("").to_owned(), result.clone()))
        .collect();
    assert_eq!(by_id["browser"].get("isError").and_then(Value::as_bool), Some(true));
    assert!(text_of(&by_id["browser"]).contains("Ada has no browser to sign in in"), "{}", text_of(&by_id["browser"]));
    assert_eq!(by_id["computer"].get("isError").and_then(Value::as_bool), Some(false));
    assert!(
        text_of(&by_id["computer"])
            .contains("Check with a fresh computer capture; never ask for or type their password."),
        "{}",
        text_of(&by_id["computer"])
    );
    harness.close().await.unwrap();
}

/// ts: sign-in is offered only with the Browser in the Bot's access, and refused at call time on routine or Telegram turns
#[tokio::test]
async fn sign_in_is_offered_only_with_the_browser_in_the_bots_access_and_refused_at_call_time_on_routine_or_telegram_turns()
 {
    let handoffs = create_bot_handoffs();
    let facts_for = |capabilities: Vec<&str>| {
        let authority = aiden_bot_runtime::bot_tool_policy::BotToolAuthority {
            other_capabilities: capabilities.into_iter().map(str::to_owned).collect(),
            ..Default::default()
        };
        BotToolFacts::new(authority, true, 0, false)
    };
    let candidate = sign_in_candidate("bot-gate", &handoffs, BotSignInDeps::default());
    for request_id in
        [Some("desk-1"), Some("remote:device:key"), Some("routine:task-1:2026-10-07T09:00:00.000Z"), Some("tg:1:2:0:3")]
    {
        let ctx = BotToolAssemblyContext::for_request("bot-gate", facts_for(vec!["browser"]), request_id, false);
        let offered = assemble_bot_tool_candidates(&ctx, vec![candidate.clone()], None).await;
        let names: Vec<&str> = offered.iter().map(|candidate| candidate.tool.name()).collect();
        assert_eq!(names, vec![BOT_SIGN_IN_TOOL_NAME]);
    }
    let ctx_none = BotToolAssemblyContext::for_request("bot-gate", facts_for(vec![]), Some("desk-1"), false);
    assert!(assemble_bot_tool_candidates(&ctx_none, vec![candidate.clone()], None).await.is_empty());

    let ctx = BotToolAssemblyContext::for_request("bot-gate", facts_for(vec!["browser"]), Some("desk-1"), false);
    assert_eq!(
        check_bot_tool_policy(&ctx, BOT_SIGN_IN_TOOL_NAME, &json!({ "site": "github.com" }), None).await,
        BotAssembledPolicyDecision::Allow
    );
    for request_ids in
        [vec!["routine:task-1:2026-10-07T09:00:00.000Z"], vec!["tg:1:2:0:3"], vec!["desk-1", "tg:1:2:0:3"]]
    {
        let last = request_ids.last().copied();
        let mut ctx = BotToolAssemblyContext::for_request("bot-gate", facts_for(vec!["browser"]), last, false);
        ctx.request_ids = request_ids.iter().map(|id| Some((*id).to_owned())).collect();
        ctx.turn.routine = request_ids.iter().any(|id| id.starts_with("routine:"));
        ctx.turn.retired_ingress = request_ids.iter().any(|id| id.starts_with("tg:"));
        let decision = check_bot_tool_policy(&ctx, BOT_SIGN_IN_TOOL_NAME, &json!({ "site": "github.com" }), None).await;
        assert!(matches!(decision, BotAssembledPolicyDecision::Block { .. }), "{request_ids:?}");
    }
    match check_bot_tool_policy(&ctx_none, BOT_SIGN_IN_TOOL_NAME, &json!({ "site": "github.com" }), None).await {
        BotAssembledPolicyDecision::Block { reason } => {
            assert_eq!(reason, "Sign-in needs the Browser or a computer in this Bot's access.");
        }
        other => panic!("expected block, got {other:?}"),
    }
    let _: Option<BotResult<()>> = None;
    let _: Option<BotHandoffAnswerOutcome> = None;
}

/// Rust-only: wherever a Bot can have the person sign in, `sign_in` is main's declaration for it.
#[test]
fn sign_in_is_declared_as_main_declares_it_for_every_place_a_bot_has() {
    let handoffs = create_bot_handoffs();
    for (variant, browser, computer) in
        [("browser", true, false), ("computer", false, true), ("browser-computer", true, true)]
    {
        let deps = BotSignInDeps { targets: BotSignInTargets { browser, computer }, ..BotSignInDeps::default() };
        let tool = sign_in_candidate("bot-a", &handoffs, deps).tool;
        aiden_testkit::assert_published("sign_in", variant, tool.description(), tool.parameters());
    }
}
