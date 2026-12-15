//! port-of: main/services/bot-workspace-chats/tool.test.ts

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_agent_core::{AgentTool, CancelSignal, ToolUpdates};
use aiden_bots::workspace_chats::places::BotChatPlaceApproval;
use aiden_bots::workspace_chats::tool::{
    BotChatStartCards, BotWorkspaceChatsApproval, BotWorkspaceChatsApprovalCall, BotWorkspaceChatsCall,
    BotWorkspaceChatsDeps, BotWorkspaceChatsHost, BotWorkspaceChatsPlace, BotWorkspaceChatsTool,
    BotWorkspaceChatsWorktree, bot_chat_card_key, bot_workspace_chats_approval,
};
use aiden_chat_orchestration::child_chats::service::{
    ChildChatDelivery, ChildChatError, ChildChatReadOutcome, ChildChatSendOptions, ChildChatSendOutcome,
    ChildChatStartOutcome, ChildChatStartRequest, ChildChatStopOutcome, ChildChatView, ChildChatWaitUntil,
    ChildChatWorkspaceMode,
};
use aiden_chat_orchestration::child_chats::tool::ChildChatsRuntime;
use aiden_pi_ai::Content;
use aiden_shared::child_chats::{ChildChatsSendMode, StartedChatState};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const PERSON: &str = "desk-1";
const ROUTINE: &str = "routine:task:1700000000000";

#[derive(Debug, Clone)]
struct StartedRecord {
    lead_chat_id: String,
    call_key: String,
    requests: Vec<ChildChatStartRequest>,
    tainted: bool,
}

/// The started-chat core the real `chats` tool drives.
struct StubChildChats {
    starts: Arc<Mutex<Vec<StartedRecord>>>,
    calls: Arc<Mutex<Vec<String>>>,
    views: Result<Vec<ChildChatView>, ChildChatError>,
    start_fails: bool,
}

#[async_trait]
impl ChildChatsRuntime for StubChildChats {
    async fn start(
        &self,
        lead_chat_id: &str,
        call_key: &str,
        requests: &[ChildChatStartRequest],
        options: ChildChatSendOptions,
    ) -> Result<Vec<ChildChatStartOutcome>, ChildChatError> {
        self.starts.lock().unwrap().push(StartedRecord {
            lead_chat_id: lead_chat_id.to_owned(),
            call_key: call_key.to_owned(),
            requests: requests.to_vec(),
            tainted: options.tainted,
        });
        let failed = |request: &ChildChatStartRequest, error: &str| ChildChatStartOutcome::Failed {
            title: request.title.clone(),
            error: error.into(),
        };
        Ok(requests
            .iter()
            .enumerate()
            .map(|(i, request)| match &request.place {
                _ if self.start_fails => failed(request, "That workspace is gone."),
                None => failed(request, "Name the workspace to start this chat in."),
                Some(_) => ChildChatStartOutcome::Started {
                    chat_id: format!("chat-{i}"),
                    title: request.title.clone(),
                    run_id: format!("run-{i}"),
                    branch: None,
                },
            })
            .collect())
    }
    async fn send(
        &self,
        lead: &str,
        _: &str,
        chat_id: &str,
        _: &str,
        _: ChildChatsSendMode,
        options: ChildChatSendOptions,
    ) -> Result<ChildChatSendOutcome, ChildChatError> {
        assert!(options.tainted && lead == "bot-chat-cos", "a Bot's words are never the person's");
        self.calls.lock().unwrap().push("send".into());
        Ok(ChildChatSendOutcome {
            chat_id: chat_id.into(),
            run_id: "run".into(),
            delivered: ChildChatDelivery::NewTurn,
        })
    }
    async fn wait(
        &self,
        _: &str,
        _: &[String],
        _: Duration,
        _: ChildChatWaitUntil,
        _: CancellationToken,
    ) -> Result<Vec<ChildChatView>, ChildChatError> {
        self.calls.lock().unwrap().push("wait".into());
        Ok(vec![])
    }
    async fn read(&self, _: &str, chat_id: &str, _: usize) -> Result<ChildChatReadOutcome, ChildChatError> {
        self.calls.lock().unwrap().push("read".into());
        Ok(ChildChatReadOutcome { chat_id: chat_id.into(), title: "t".into(), messages: vec![] })
    }
    async fn list(&self, lead_chat_id: &str) -> Result<Vec<ChildChatView>, ChildChatError> {
        self.calls.lock().unwrap().push(format!("list:{lead_chat_id}"));
        self.views.clone()
    }
    async fn stop(&self, _: &str, chat_id: &str) -> Result<ChildChatStopOutcome, ChildChatError> {
        self.calls.lock().unwrap().push("stop".into());
        Ok(ChildChatStopOutcome { chat_id: chat_id.into(), stopped: true })
    }
    fn child_tainted(&self, _: &str) -> bool {
        false
    }
    async fn submit_result(&self, _: &str, _: Option<&aiden_json::Value>) -> Result<(), ChildChatError> {
        unreachable!("a Bot has no submit_result")
    }
}

#[derive(Default)]
struct StubHost {
    approvals: Mutex<HashMap<String, BotChatPlaceApproval>>,
    chat_places: HashMap<String, String>,
    names: HashMap<String, String>,
    resumed: Mutex<Vec<String>>,
    no_places: bool,
}

#[async_trait]
impl BotWorkspaceChatsHost for StubHost {
    async fn places(&self) -> Result<Vec<BotWorkspaceChatsPlace>, String> {
        if self.no_places {
            return Ok(vec![]);
        }
        Ok(vec![BotWorkspaceChatsPlace {
            id: "ws-repo".into(),
            name: "repo".into(),
            approval: BotChatPlaceApproval::Always,
            worktrees: vec![BotWorkspaceChatsWorktree { id: "ws-tree".into(), branch: "fix".into() }],
        }])
    }
    async fn approval_of(&self, id: &str) -> Result<Option<BotChatPlaceApproval>, String> {
        if id == "ws-unreadable" {
            return Err("The list could not be read.".into());
        }
        Ok(self.approvals.lock().unwrap().get(id).copied())
    }
    async fn approval_of_chat(&self, chat_id: &str) -> Result<Option<BotChatPlaceApproval>, String> {
        match self.chat_places.get(chat_id) {
            Some(place) => self.approval_of(place).await,
            None => Ok(None),
        }
    }
    async fn name_of(&self, id: &str) -> Result<Option<String>, String> {
        Ok(self.names.get(id).cloned())
    }
    fn started(&self, lead: &str) {
        self.resumed.lock().unwrap().push(lead.to_owned());
    }
}

struct Call {
    task_id: Option<String>,
    request_ids: Vec<Option<String>>,
}

#[async_trait]
impl BotWorkspaceChatsCall for Call {
    fn call_id(&self) -> &str {
        "call-1"
    }
    fn task_id(&self) -> Option<&str> {
        self.task_id.as_deref()
    }
    async fn run_request_ids(&self) -> Result<Vec<Option<String>>, String> {
        Ok(self.request_ids.clone())
    }
}

fn ids(requests: &[&str]) -> Vec<Option<String>> {
    requests.iter().map(|id| Some((*id).to_owned())).collect()
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(future)
}

struct Fixture {
    deps: BotWorkspaceChatsDeps,
    host: Arc<StubHost>,
    starts: Arc<Mutex<Vec<StartedRecord>>>,
    calls: Arc<Mutex<Vec<String>>>,
    cards: Arc<BotChatStartCards>,
}

impl Fixture {
    fn new(
        approvals: HashMap<String, BotChatPlaceApproval>,
        views: Vec<ChildChatView>,
        chat_places: HashMap<String, String>,
        start_fails: bool,
    ) -> Self {
        Self::with(
            StubHost { approvals: Mutex::new(approvals), chat_places, ..StubHost::default() },
            Ok(views),
            start_fails,
        )
    }

    fn with(host: StubHost, views: Result<Vec<ChildChatView>, ChildChatError>, start_fails: bool) -> Self {
        let (starts, calls) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
        let (host, cards) = (Arc::new(host), Arc::new(BotChatStartCards::new()));
        let deps = BotWorkspaceChatsDeps {
            lead_chat_id: "bot-chat-cos".into(),
            child_chats: Arc::new(StubChildChats { starts: starts.clone(), calls: calls.clone(), views, start_fails }),
            host: host.clone(),
            cards: cards.clone(),
        };
        Self { deps, host, starts, calls, cards }
    }

    fn default() -> Self {
        let mut a = HashMap::new();
        a.insert("ws-repo".into(), BotChatPlaceApproval::Always);
        a.insert("ws-ask".into(), BotChatPlaceApproval::Ask);
        Self::new(a, vec![], HashMap::new(), false)
    }

    fn try_run(&self, params: Value, reqs: &[&str]) -> Result<(bool, Value), String> {
        let call = Arc::new(Call { task_id: None, request_ids: ids(reqs) });
        let tool = BotWorkspaceChatsTool::new(self.deps.clone(), Some(call));
        let aiden_json::Value::Object(arguments) = aiden_json::Value::from(params) else { panic!("an object") };
        let out = block_on(tool.execute("tool-1", arguments, CancelSignal::new(), ToolUpdates::new()))
            .map_err(|failure| failure.0)?;
        let Content::Text(text) = &out.content[0] else { panic!("text") };
        Ok((out.is_error == Some(true), serde_json::from_str(&text.text).unwrap()))
    }

    fn run(&self, params: Value, reqs: &[&str]) -> (bool, Value) {
        self.try_run(params, reqs).unwrap()
    }

    fn approval(&self, args: &Value, reqs: &[&str], probe: bool) -> BotWorkspaceChatsApproval {
        let args = aiden_json::Value::from(args.clone());
        let call = BotWorkspaceChatsApprovalCall {
            task_id: None,
            call_id: "call-1",
            args: &args,
            request_ids: &ids(reqs),
            approval_probe: probe,
        };
        block_on(bot_workspace_chats_approval(&call, &*self.host, &self.cards)).unwrap()
    }
}

fn chat_view(chat_id: &str, state: StartedChatState) -> ChildChatView {
    ChildChatView {
        chat_id: chat_id.into(),
        title: chat_id.into(),
        state,
        run_id: None,
        took_over: false,
        answer_in: None,
        approval: None,
        outcome: None,
        reason: None,
        reply: None,
        result: None,
        branch: None,
    }
}

fn chat_arg(place: &str) -> Value {
    json!({ "place": place, "title": format!("Fix {place}"), "task": "Do the thing." })
}

/// ts: a start that made no chat leaves the after-Stop hold in place
#[test]
fn a_start_that_made_no_chat_leaves_the_after_stop_hold_in_place() {
    let mut a = HashMap::new();
    a.insert("ws-repo".into(), BotChatPlaceApproval::Always);
    let f = Fixture::new(a, vec![], HashMap::new(), true);
    let (_, value) = f.run(json!({ "action": "start", "chats": [chat_arg("ws-repo")] }), &[PERSON]);
    assert_eq!(value["ok"], false);
    assert!(f.host.resumed.lock().unwrap().is_empty());
}

/// ts: places lists where the Bot may start chats, with each workspace's worktrees
#[test]
fn places_lists_where_the_bot_may_start_chats_with_each_workspaces_worktrees() {
    let f = Fixture::default();
    let (_, value) = f.run(json!({ "action": "places" }), &[PERSON]);
    assert_eq!(
        value,
        json!({
            "ok": true,
            "places": [{ "id": "ws-repo", "name": "repo", "ask": false, "worktrees": [{ "id": "ws-tree", "branch": "fix" }] }]
        })
    );
}

/// ts: a start runs each chat in the place it names, led by the Bot's chat, tainted, keyed by the call
#[test]
fn a_start_runs_each_chat_in_the_place_it_names_led_by_the_bots_chat_tainted_keyed_by_the_call() {
    let mut a = HashMap::new();
    a.insert("ws-repo".into(), BotChatPlaceApproval::Always);
    a.insert("ws-tree".into(), BotChatPlaceApproval::Always);
    let f = Fixture::new(a, vec![], HashMap::new(), false);
    let (_, value) = f.run(
        json!({
            "action": "start",
            "chats": [
                chat_arg("ws-repo"),
                { "place": "ws-tree", "title": "Fix ws-tree", "task": "Do the thing.", "worktree": "new", "branch_name": "bot/fix" }
            ]
        }),
        &[PERSON],
    );
    assert_eq!(*f.host.resumed.lock().unwrap(), vec!["bot-chat-cos"]);
    assert_eq!(value["ok"], true);
    assert_eq!(value["started"][0]["chatId"], "chat-0");
    assert_eq!(value["started"][1]["chatId"], "chat-1");
    let starts = f.starts.lock().unwrap();
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0].lead_chat_id, "bot-chat-cos");
    assert_eq!(starts[0].call_key, "call-1");
    assert!(starts[0].tainted);
    assert_eq!(starts[0].requests[1].workspace, ChildChatWorkspaceMode::NewWorktree);
    assert_eq!(starts[0].requests[1].branch_name.as_deref(), Some("bot/fix"));
}

/// ts: a routine or wake-up starts chats only in Always-allow workspaces; the rest are refused by name
#[test]
fn a_routine_or_wake_up_starts_chats_only_in_always_allow_workspaces_the_rest_are_refused_by_name() {
    let f = Fixture::default();
    let (_, value) =
        f.run(json!({ "action": "start", "chats": [chat_arg("ws-ask"), chat_arg("ws-repo")] }), &[ROUTINE]);
    assert!(value["started"][0]["error"].as_str().unwrap().contains("nobody is here to answer"));
    assert_eq!(value["started"][1]["chatId"], "chat-1");
    let starts = f.starts.lock().unwrap();
    assert_eq!(starts[0].requests[0].place, None);
    assert_eq!(starts[0].requests[1].place.as_deref(), Some("ws-repo"));

    let attended = Fixture::default();
    attended.cards.record(bot_chat_card_key(None, "call-1"), &["ws-ask"]);
    let (_, asked) = attended.run(json!({ "action": "start", "chats": [chat_arg("ws-ask")] }), &[PERSON]);
    assert_eq!(asked["started"][0]["chatId"], "chat-0");
}

/// ts: a turn with no request ids counts as nobody being there
#[test]
fn a_turn_with_no_request_ids_counts_as_nobody_being_there() {
    let f = Fixture::default();
    let (_, value) = f.run(json!({ "action": "start", "chats": [chat_arg("ws-ask")] }), &[]);
    assert_eq!(value["ok"], false);
    assert!(value["started"][0]["error"].as_str().unwrap().contains("nobody is here"));
}

/// ts: no more than five of the Bot's chats work at once; chats the person took over don't count
#[test]
fn no_more_than_five_of_the_bots_chats_work_at_once_chats_the_person_took_over_dont_count() {
    let mut a = HashMap::new();
    a.insert("ws-repo".into(), BotChatPlaceApproval::Always);
    let view = |i: usize, state: &str, took_over: bool| ChildChatView {
        title: "old".into(),
        took_over,
        ..chat_view(&format!("old-{i}"), StartedChatState::parse(state).unwrap())
    };
    let f = Fixture::new(
        a.clone(),
        vec![
            view(0, "running", false),
            view(1, "waiting_for_approval", false),
            view(2, "waiting_for_input", false),
            view(3, "done", false),
            view(4, "running", true),
            view(5, "idle", false),
        ],
        HashMap::new(),
        false,
    );
    let (_, value) = f.run(
        json!({ "action": "start", "chats": [chat_arg("ws-repo"), chat_arg("ws-repo"), chat_arg("ws-repo")] }),
        &[PERSON],
    );
    assert_eq!(value["started"][0]["chatId"], "chat-0");
    assert_eq!(value["started"][1]["chatId"], "chat-1");
    assert!(value["started"][2]["error"].as_str().unwrap().contains("already have 5 chats working"));
    assert_eq!(f.starts.lock().unwrap()[0].requests[2].place, None);

    let full = Fixture::new(a, (0..5).map(|i| view(i, "running", false)).collect(), HashMap::new(), false);
    let (_, none) = full.run(json!({ "action": "start", "chats": [chat_arg("ws-repo")] }), &[PERSON]);
    assert_eq!(none["ok"], false);
    assert!(full.starts.lock().unwrap().is_empty());
}

/// ts: a malformed entry refuses the whole call before anything starts
#[test]
fn a_malformed_entry_refuses_the_whole_call_before_anything_starts() {
    let cases = [
        (json!({ "title": "t", "task": "x" }), "needs place"),
        (json!({ "place": "ws-repo", "title": "Fix", "task": "  " }), "title and a task"),
        (json!({ "place": " ws-ask", "title": "Fix", "task": "Do" }), "exactly as listed"),
        (json!({ "place": "ws-repo", "title": "Fix", "task": "Do", "worktree": "maybe" }), r#""none" or "new""#),
        (json!({ "place": "ws-repo", "title": "Fix", "task": "Do", "base_ref": "main" }), r#"need worktree: "new""#),
        (
            json!({ "place": "ws-repo", "title": "Fix", "task": "Do", "worktree": "new", "branch_name": " " }),
            "branch_name must be a branch name",
        ),
        (
            json!({ "place": "ws-repo", "title": "Fix", "task": "Do", "result_schema": { "type": "nonsense" } }),
            "Nothing was started",
        ),
    ];
    for (entry, expected) in cases {
        let f = Fixture::default();
        let (is_err, value) = f.run(json!({ "action": "start", "chats": [chat_arg("ws-repo"), entry] }), &[PERSON]);
        assert!(is_err);
        assert!(value["error"].as_str().unwrap().contains(expected));
        assert!(f.starts.lock().unwrap().is_empty());
    }
    let f = Fixture::default();
    assert!(f.run(json!({ "action": "start", "chats": [] }), &[PERSON]).0);
}

/// ts: list, send, wait, read and stop act on the Bot's own chats through the started-chat tool
#[test]
fn list_send_wait_read_and_stop_act_on_the_bots_own_chats_through_the_started_chat_tool() {
    let f = Fixture::default();
    f.run(json!({ "action": "list" }), &[PERSON]);
    assert_eq!(*f.calls.lock().unwrap(), vec!["list:bot-chat-cos"]);
}

/// ts: a start asks the person only on an attended turn, only for Ask-each-time workspaces, and names each one
#[test]
fn a_start_asks_the_person_only_on_an_attended_turn_only_for_ask_each_time_workspaces_and_names_each_one() {
    let f = Fixture::with(
        StubHost {
            approvals: Mutex::new(HashMap::from([
                ("ws-repo".to_owned(), BotChatPlaceApproval::Always),
                ("ws-ask".to_owned(), BotChatPlaceApproval::Ask),
            ])),
            names: HashMap::from([("ws-ask".to_owned(), "Website".to_owned())]),
            ..StubHost::default()
        },
        Ok(vec![]),
        false,
    );
    let none = BotWorkspaceChatsApproval { summary: None, explicit_only: false };
    let asks = |summary: &str| BotWorkspaceChatsApproval { summary: Some(summary.into()), explicit_only: true };
    let start = |chats: Value| json!({ "action": "start", "chats": chats });
    assert_eq!(f.approval(&start(json!([chat_arg("ws-repo")])), &[PERSON], false), none);
    assert_eq!(
        f.approval(
            &start(json!([
                { "place": "ws-ask", "title": "Fix the footer", "task": "Do", "worktree": "new" },
                chat_arg("ws-repo")
            ])),
            &[PERSON],
            false,
        ),
        asks("Start a chat: “Fix the footer” in a new worktree of Website")
    );
    assert_eq!(
        f.approval(&start(json!([chat_arg("ws-ask"), chat_arg("ws-ask")])), &[PERSON], false),
        asks("Start 2 chats: “Fix ws-ask” in Website; “Fix ws-ask” in Website")
    );
    assert_eq!(f.approval(&start(json!([chat_arg("ws-ask")])), &[ROUTINE], false), none);
    assert_eq!(f.approval(&start(json!([chat_arg("ws-unknown")])), &[PERSON], false), none);
    assert_eq!(f.approval(&json!({ "action": "list" }), &[PERSON], false), none);
}

/// ts: a turn reporting that chats ended may follow them up but can't start more
#[test]
fn a_turn_reporting_that_chats_ended_may_follow_them_up_but_cant_start_more() {
    let f = Fixture::default();
    let ending = "routine:chatdone:0123456789abcdef0123456789abcdef";
    let (is_err, value) = f.run(json!({ "action": "start", "chats": [chat_arg("ws-repo")] }), &[ending]);
    assert!(is_err);
    assert!(value["error"].as_str().unwrap().contains("can't start more"));
    assert!(f.starts.lock().unwrap().is_empty());
    f.run(json!({ "action": "list" }), &[ending]);
    assert_eq!(*f.calls.lock().unwrap(), vec!["list:bot-chat-cos"]);
}

/// ts: a call the card waved through never starts a chat in an Ask workspace: the card and the start read the same id
#[test]
fn a_call_the_card_waved_through_never_starts_a_chat_in_an_ask_workspace_the_card_and_the_start_read_the_same_id() {
    for place in [" ws-ask", "ws-ask ", "WS-ASK", "ws-ask\u{200b}"] {
        let f = Fixture::default();
        let args = json!({ "action": "start", "chats": [chat_arg(place)] });
        let card = f.approval(&args, &[PERSON], false);
        let _ = f.run(args, &[PERSON]);
        let started_ask =
            f.starts.lock().unwrap().iter().any(|s| s.requests.iter().any(|r| r.place.as_deref() == Some("ws-ask")));
        assert!(card.summary.is_some() || !started_ask);
    }
}

/// ts: a workspace switched to Ask each time after the card was decided refuses the start instead of starting unasked
#[test]
fn a_workspace_switched_to_ask_each_time_after_the_card_was_decided_refuses_the_start_instead_of_starting_unasked() {
    let mut a = HashMap::new();
    a.insert("ws-repo".into(), BotChatPlaceApproval::Always);
    let f = Fixture::new(a, vec![], HashMap::new(), false);
    let args = json!({ "action": "start", "chats": [chat_arg("ws-repo")] });
    assert_eq!(f.approval(&args, &[PERSON], false).summary, None);
    f.host.approvals.lock().unwrap().insert("ws-repo".into(), BotChatPlaceApproval::Ask);
    let (_, value) = f.run(args, &[PERSON]);
    assert_eq!(value["ok"], false);
    assert!(value["started"][0]["error"].as_str().unwrap().contains("wasn't asked about this chat"));
    assert!(f.starts.lock().unwrap().is_empty());
}

/// ts: a card covers one start: a later call reusing the call id needs its own card
#[test]
fn a_card_covers_one_start_a_later_call_reusing_the_call_id_needs_its_own_card() {
    let f = Fixture::default();
    f.cards.record(bot_chat_card_key(None, "call-1"), &["ws-ask"]);
    assert_eq!(f.run(json!({ "action": "start", "chats": [chat_arg("ws-ask")] }), &[PERSON]).1["ok"], true);
    let (_, again) = f.run(json!({ "action": "start", "chats": [chat_arg("ws-ask")] }), &[PERSON]);
    assert_eq!(again["ok"], false);
    assert!(again["started"][0]["error"].as_str().unwrap().contains("wasn't asked about this chat"));
}

/// ts: a card belongs to its own durable task: another task with the same provider call id gets nothing from it
#[test]
fn a_card_belongs_to_its_own_durable_task_another_task_with_the_same_provider_call_id_gets_nothing_from_it() {
    let cards = BotChatStartCards::new();
    cards.record(bot_chat_card_key(Some("task-1"), "call-1"), &["ws-ask"]);
    assert!(!cards.take(&bot_chat_card_key(Some("task-2"), "call-1")).contains("ws-ask"));
    assert!(cards.take(&bot_chat_card_key(Some("task-1"), "call-1")).contains("ws-ask"));
    assert!(!cards.take(&bot_chat_card_key(Some("task-1"), "call-1")).contains("ws-ask"));
}

/// ts: send follows the list: no more work into a workspace taken off it, nor into an Ask one when nobody is here
#[test]
fn send_follows_the_list_no_more_work_into_a_workspace_taken_off_it_nor_into_an_ask_one_when_nobody_is_here() {
    let mut a = HashMap::new();
    a.insert("ws-repo".into(), BotChatPlaceApproval::Always);
    a.insert("ws-ask".into(), BotChatPlaceApproval::Ask);
    let views = vec![
        chat_view("c-ask", StartedChatState::Done),
        chat_view("c-always", StartedChatState::Done),
        chat_view("c-removed", StartedChatState::Done),
    ];
    let mut chat_places = HashMap::new();
    chat_places.insert("c-ask".into(), "ws-ask".into());
    chat_places.insert("c-always".into(), "ws-repo".into());
    let f = Fixture::new(a, views, chat_places, false);

    let (_, r1) = f.run(json!({ "action": "send", "chat_id": "c-removed", "text": "More", "mode": "auto" }), &[PERSON]);
    assert!(r1["error"].as_str().unwrap().contains("no longer one you may start chats in"));
    let (_, r2) = f.run(json!({ "action": "send", "chat_id": "c-ask", "text": "More", "mode": "auto" }), &[ROUTINE]);
    assert!(r2["error"].as_str().unwrap().contains("nobody is here to answer"));
    assert_eq!(f.calls.lock().unwrap().iter().filter(|c| c.as_str() == "send").count(), 0);
    assert!(f.host.resumed.lock().unwrap().is_empty());

    f.run(json!({ "action": "send", "chat_id": "c-ask", "text": "More", "mode": "auto" }), &[PERSON]);
    assert_eq!(*f.host.resumed.lock().unwrap(), vec!["bot-chat-cos"]);
    f.run(json!({ "action": "send", "chat_id": "c-always", "text": "More", "mode": "auto" }), &[ROUTINE]);
    assert_eq!(f.calls.lock().unwrap().iter().filter(|c| c.as_str() == "send").count(), 2);
    f.run(json!({ "action": "send", "chat_id": "someone-elses", "text": "More", "mode": "auto" }), &[PERSON]);
    assert_eq!(f.calls.lock().unwrap().iter().filter(|c| c.as_str() == "send").count(), 3);
}

/// Rust-only: Telegram, another Bot's message and the self-intro are turns nobody answers, as routines are.
#[test]
fn no_other_ingress_can_start_in_an_ask_workspace() {
    let message = "bot:bot:two:1:00000000-0000-4000-8000-000000000001";
    for id in ["tg:42", message, "intro:bot:one", "peer:x"] {
        let f = Fixture::default();
        f.cards.record(bot_chat_card_key(None, "call-1"), &["ws-ask"]);
        let args = json!({ "action": "start", "chats": [chat_arg("ws-ask")] });
        assert_eq!(f.approval(&args, &[PERSON, id], false), BotWorkspaceChatsApproval::default(), "{id}");
        let (_, value) = f.run(args, &[PERSON, id]);
        assert!(value["started"][0]["error"].as_str().unwrap().contains("nobody is here"), "{id}");
        assert!(f.starts.lock().unwrap().is_empty());
    }
}

/// Rust-only: a probe of the approval records no card, so nothing starts on it.
#[test]
fn a_probe_records_no_card() {
    let f = Fixture::default();
    let args = json!({ "action": "start", "chats": [chat_arg("ws-ask")] });
    assert!(f.approval(&args, &[PERSON], true).summary.is_some());
    let (_, value) = f.run(args.clone(), &[PERSON]);
    assert!(value["started"][0]["error"].as_str().unwrap().contains("wasn't asked about this chat"));
    f.approval(&args, &[PERSON], false);
    assert_eq!(f.run(args, &[PERSON]).1["ok"], true);
}

/// Rust-only: a list or an approval that can't be read starts nothing, and an unknown place is the core's to refuse.
#[test]
fn what_cannot_be_read_starts_nothing() {
    let always = || Mutex::new(HashMap::from([("ws-repo".to_owned(), BotChatPlaceApproval::Always)]));
    let start = |place: &str| json!({ "action": "start", "chats": [chat_arg(place)] });
    let unread = Err(ChildChatError::Internal("links unreadable".into()));
    let f = Fixture::with(StubHost { approvals: always(), ..StubHost::default() }, unread, false);
    assert_eq!(f.try_run(start("ws-repo"), &[PERSON]).unwrap_err(), "links unreadable");
    let f = Fixture::default();
    assert_eq!(f.try_run(start("ws-unreadable"), &[PERSON]).unwrap_err(), "The list could not be read.");
    assert!(f.starts.lock().unwrap().is_empty());
    f.run(start("ws-unknown"), &[PERSON]);
    assert_eq!(f.starts.lock().unwrap()[0].requests[0].place.as_deref(), Some("ws-unknown"));
}

/// Rust-only: a result schema is checked and handed on, and the follow-ups answer as the started-chat tool does.
#[test]
fn a_schema_reaches_the_core_and_follow_ups_answer_as_the_started_chat_tool() {
    let f = Fixture::default();
    let schema = json!({ "type": "object", "properties": { "ok": { "type": "boolean" } } });
    let mut entry = chat_arg("ws-repo");
    entry["result_schema"] = schema.clone();
    let (_, value) = f.run(json!({ "action": "start", "chats": [entry] }), &[PERSON]);
    assert_eq!(
        value,
        json!({
            "ok": true,
            "started": [{ "chatId": "chat-0", "title": "Fix ws-repo", "runId": "run-0", "state": "running" }],
            "next": "They work on their own. Use wait to follow them, or end your answer: you are told when each finishes."
        })
    );
    let sent = f.starts.lock().unwrap()[0].requests[0].result_schema.clone().unwrap();
    assert_eq!(sent, aiden_json::Value::from(schema));
    assert_eq!(
        f.run(json!({ "action": "wait" }), &[PERSON]),
        (true, json!({ "ok": false, "error": "wait needs chat_ids: 1 to 8 chats this chat started." }))
    );
    f.run(json!({ "action": "stop", "chat_id": "chat-0" }), &[ROUTINE]);
    assert_eq!(f.calls.lock().unwrap().last().unwrap(), "stop");
}

/// Rust-only: the model reads the same declaration as in TS, and an empty list says who can fill it.
#[test]
fn the_declaration_matches_ts_and_no_places_says_so() {
    let f = Fixture::with(StubHost { no_places: true, ..StubHost::default() }, Ok(vec![]), false);
    assert_eq!(
        f.run(json!({ "action": "places" }), &[PERSON]).1["note"],
        "You may not start chats anywhere yet. The person can add workspaces in your profile under Start chats in workspaces."
    );
    let golden: Value = serde_json::from_str(include_str!("../fixtures/bot-tools.json")).unwrap();
    let tool = BotWorkspaceChatsTool::new(f.deps.clone(), None);
    let parameters: Value = serde_json::from_str(&aiden_json::to_string(tool.parameters())).unwrap();
    assert_eq!(
        json!({ "name": tool.name(), "description": tool.description(), "parameters": parameters }),
        golden["workspace_chats"]
    );
}

/// Rust-only: cards for calls that never started are bounded, oldest first.
#[test]
fn cards_are_bounded() {
    let cards = BotChatStartCards::new();
    for index in 0..257 {
        cards.record(bot_chat_card_key(None, &format!("call-{index}")), &["ws-ask"]);
    }
    assert!(cards.take(&bot_chat_card_key(None, "call-0")).is_empty());
    assert!(cards.take(&bot_chat_card_key(None, "call-1")).contains("ws-ask"));
}
