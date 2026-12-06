//! port-of: main/services/tool-approval-rules.test.ts
//!
//! The TS book is promise-based; here each async step is a synchronous call, and the races the
//! TS tests stage with held promises are staged with threads and channels instead.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;

use aiden_approvals::rules::{
    BotGrantResult, BotPublication, KnownBot, MAX_CHAT_TOOL_APPROVAL_RULES, MAX_PERSISTED_TOOL_APPROVAL_RULES,
    MemoryRulesStore, NewId, NowMs, OperationStatus, RuleMatch, RulesError, RulesMutation, RulesStore,
    TOOL_APPROVAL_RULES_MAX_BYTES, ToolApprovalRuleBook, ToolApprovalRuleTarget, ToolApprovalRulesDocument,
    WorkspaceApprovalIdentity, assert_tool_approval_workspace, bind_tool_approval_rule_target,
    capture_workspace_approval_identity, empty_tool_approval_rules_document, normalize_tool_approval_rules_document,
    rules_data_store_options, tool_approval_rule_target,
};
use aiden_fs::{DataStore, StoreError};
use aiden_json::{Value, json};
use aiden_shared::tool_approval_scope::{
    BotApprovalRuleTarget, BotApprovalSiteAction, bot_always_allow_label, bot_approval_rule_key,
    describe_bot_approval_rule,
};
use aiden_testkit::TempRoot;

use crate::support::merge;

fn identity() -> WorkspaceApprovalIdentity {
    WorkspaceApprovalIdentity {
        lexical: "/workspace".into(),
        canonical: "/workspace".into(),
        device: "1".into(),
        inode: "2".into(),
        birthtime: "3".into(),
    }
}

fn identity_value() -> Value {
    json!({ "lexical": "/workspace", "canonical": "/workspace", "device": "1", "inode": "2", "birthtime": "3" })
}

fn target(tool: &str, args: Value, workspace: Option<&str>) -> Option<ToolApprovalRuleTarget> {
    tool_approval_rule_target(tool, &args, workspace, Some(&identity()))
}

fn must(tool: &str, args: Value, workspace: &str) -> ToolApprovalRuleTarget {
    target(tool, args, Some(workspace)).unwrap()
}

fn workspace_rule() -> ToolApprovalRuleTarget {
    ToolApprovalRuleTarget {
        tool_name: "run_command".into(),
        pattern: "npm test".into(),
        workspace_id: "ws".into(),
        workspace_identity: identity(),
    }
}

fn parse_ms(text: &str) -> i64 {
    aiden_approvals::js_date::parse_js_date(text).unwrap()
}

fn known_all() -> Option<KnownBot> {
    Some(Arc::new(|_: &str| true))
}

fn fixed_now(text: &str) -> Option<NowMs> {
    let ms = parse_ms(text);
    Some(Arc::new(move || ms))
}

type Store = DataStore<ToolApprovalRulesDocument>;

struct Disk {
    _root: TempRoot,
    dir: PathBuf,
    file: PathBuf,
    clock: Arc<AtomicI64>,
    ids: Arc<AtomicUsize>,
}

impl Disk {
    fn new() -> Self {
        let root = TempRoot::new();
        let dir = root.dir("aiden-approval-rules");
        let file = dir.join("tool-approval-rules.json");
        Self {
            _root: root,
            dir,
            file,
            clock: Arc::new(AtomicI64::new(parse_ms("2026-09-01T00:00:00.000Z"))),
            ids: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn open(&self) -> Arc<Store> {
        Arc::new(DataStore::at(
            "tool-approval-rules.json",
            empty_tool_approval_rules_document(),
            &self.dir,
            rules_data_store_options(),
        ))
    }

    fn book_on(&self, store: Arc<dyn RulesStore>) -> ToolApprovalRuleBook {
        let clock = Arc::clone(&self.clock);
        let ids = Arc::clone(&self.ids);
        let now: NowMs = Arc::new(move || clock.fetch_add(1_000, Ordering::SeqCst) + 1_000);
        let new_id: NewId = Arc::new(move || format!("rule{}", ids.fetch_add(1, Ordering::SeqCst) + 1));
        ToolApprovalRuleBook::new(store, Some(now), Some(new_id), None)
    }

    fn book(&self) -> ToolApprovalRuleBook {
        self.book_on(self.open())
    }

    fn bot_book(&self, now: Option<NowMs>, known: Option<KnownBot>) -> ToolApprovalRuleBook {
        ToolApprovalRuleBook::new(self.open(), now, None, known)
    }

    fn read(&self) -> String {
        std::fs::read_to_string(&self.file).unwrap()
    }

    fn write(&self, text: &str) {
        std::fs::write(&self.file, text).unwrap();
    }
}

fn cal() -> BotApprovalRuleTarget {
    BotApprovalRuleTarget::Connection { server_id: "gcal".into(), tool: "create_event".into() }
}

fn cal_tool(tool: &str) -> BotApprovalRuleTarget {
    BotApprovalRuleTarget::Connection { server_id: "gcal".into(), tool: tool.into() }
}

fn site(host: &str, action: BotApprovalSiteAction) -> BotApprovalRuleTarget {
    BotApprovalRuleTarget::Site { host: host.into(), action }
}

const BOT_DATE: &str = "2026-11-04T12:00:00.000Z";

struct MemoryBot {
    store: Arc<MemoryRulesStore>,
    known: Arc<Mutex<HashSet<String>>>,
    clock: Arc<Mutex<String>>,
    ids: Arc<AtomicUsize>,
    book: Arc<ToolApprovalRuleBook>,
}

impl MemoryBot {
    fn new(initial: ToolApprovalRulesDocument) -> Self {
        let store = Arc::new(MemoryRulesStore::new(initial));
        let mut names: HashSet<String> = ["bot:a", "bot:b"].iter().map(|s| (*s).to_owned()).collect();
        names.extend((0..21).map(|i| format!("bot:{i}")));
        let known = Arc::new(Mutex::new(names));
        let clock = Arc::new(Mutex::new(BOT_DATE.to_owned()));
        let ids = Arc::new(AtomicUsize::new(0));
        let mut out = Self {
            store,
            known,
            clock,
            ids,
            book: Arc::new(ToolApprovalRuleBook::new(Arc::new(MemoryRulesStore::default()), None, None, None)),
        };
        out.book = Arc::new(out.open());
        out
    }

    fn open(&self) -> ToolApprovalRuleBook {
        let clock = Arc::clone(&self.clock);
        let ids = Arc::clone(&self.ids);
        let known = Arc::clone(&self.known);
        let now: NowMs = Arc::new(move || parse_ms(&clock.lock().unwrap()));
        let new_id: NewId = Arc::new(move || format!("botrule{}", ids.fetch_add(1, Ordering::SeqCst) + 1));
        let known: KnownBot = Arc::new(move |id: &str| known.lock().unwrap().contains(id));
        ToolApprovalRuleBook::new(self.store.clone(), Some(now), Some(new_id), Some(known))
    }

    fn set_clock(&self, value: &str) {
        *self.clock.lock().unwrap() = value.to_owned();
    }
}

fn memory_bot() -> MemoryBot {
    MemoryBot::new(empty_tool_approval_rules_document())
}

fn doc(value: Value) -> ToolApprovalRulesDocument {
    normalize_tool_approval_rules_document(&value)
}

fn err_text<T: std::fmt::Debug>(result: Result<T, RulesError>) -> String {
    result.unwrap_err().to_string()
}

fn assert_err<T: std::fmt::Debug>(result: Result<T, RulesError>, needles: &[&str]) {
    let text = err_text(result);
    assert!(needles.iter().any(|needle| text.to_lowercase().contains(&needle.to_lowercase())), "{text} !~ {needles:?}");
}

fn guarded(revision: &str, validate: impl FnOnce() -> Result<(), String> + Send + 'static) -> Option<BotPublication> {
    Some(BotPublication {
        expected_consent_revision: Some(revision.to_owned()),
        validate_publication: Some(Box::new(validate)),
    })
}

/// A latch a test thread waits on and the test releases.
#[derive(Clone)]
struct Gate {
    entered: Arc<Mutex<Option<mpsc::Sender<()>>>>,
    release: Arc<Mutex<mpsc::Receiver<()>>>,
}

fn gate() -> (Gate, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    (
        Gate { entered: Arc::new(Mutex::new(Some(entered_tx))), release: Arc::new(Mutex::new(release_rx)) },
        entered_rx,
        release_tx,
    )
}

impl Gate {
    fn hold(&self) {
        if let Some(tx) = self.entered.lock().unwrap().take() {
            tx.send(()).ok();
        }
        self.release.lock().unwrap().recv().ok();
    }
}

fn wait_until(condition: impl Fn() -> bool) {
    while !condition() {
        thread::yield_now();
    }
}

/// ts: rule targets are exact and never wider than the approved call
#[test]
fn rule_targets_are_exact_and_never_wider_than_the_approved_call() {
    assert_eq!(
        target("run_command", json!({ "command": "  npm test  " }), Some("ws1")),
        Some(ToolApprovalRuleTarget {
            tool_name: "run_command".into(),
            pattern: "npm test".into(),
            workspace_id: "ws1".into(),
            workspace_identity: identity(),
        })
    );
    assert_eq!(target("edit_file", json!({ "path": "./src//app.ts/" }), Some("ws1")).unwrap().pattern, "src/app.ts");
    for unsafe_path in ["/etc/hosts", "~/notes.md", "../outside.txt", "src/../../x", "C:\\x.txt", "."] {
        assert_eq!(target("write_file", json!({ "path": unsafe_path }), Some("ws1")), None, "{unsafe_path}");
    }
    assert_eq!(target("read_file", json!({ "path": "a.txt" }), Some("ws1")), None);
    assert_eq!(target("run_command", json!({ "command": "ls" }), None), None);
    assert_eq!(target("run_command", json!({ "command": "a\u{0000}b" }), Some("ws1")), None);
    assert_eq!(target("run_command", json!({ "command": "   " }), Some("ws1")), None);
}

/// ts: a chat rule matches only the same chat, tool, workspace and exact target
#[test]
fn a_chat_rule_matches_only_the_same_chat_tool_workspace_and_exact_target() {
    let disk = Disk::new();
    let rules = disk.book();
    let t = must("run_command", json!({ "command": "npm test" }), "ws1");
    rules.grant(RuleMatch::Chat, "chat-a", &t, None).unwrap();
    assert_eq!(rules.match_rule("chat-a", &t).unwrap(), Some(RuleMatch::Chat));
    assert_eq!(rules.match_rule("chat-b", &t).unwrap(), None);
    assert_eq!(
        rules.match_rule("chat-a", &must("run_command", json!({ "command": "npm test -- --watch" }), "ws1")).unwrap(),
        None
    );
    assert_eq!(
        rules.match_rule("chat-a", &must("run_command", json!({ "command": "npm test" }), "ws2")).unwrap(),
        None
    );
    // Chat rules are never persisted or listed in Settings.
    assert!(rules.list().unwrap().is_empty());
    rules.forget_chat("chat-a");
    assert_eq!(rules.match_rule("chat-a", &t).unwrap(), None);
}

/// ts: chat rules keep only the newest entries once the per-chat cap is reached
#[test]
fn chat_rules_keep_only_the_newest_entries_once_the_per_chat_cap_is_reached() {
    let disk = Disk::new();
    let rules = disk.book();
    let t = |n: usize| must("run_command", json!({ "command": format!("echo {n}") }), "ws1");
    for n in 0..=MAX_CHAT_TOOL_APPROVAL_RULES {
        rules.grant(RuleMatch::Chat, "c", &t(n), None).unwrap();
    }
    assert_eq!(rules.match_rule("c", &t(0)).unwrap(), None);
    assert_eq!(rules.match_rule("c", &t(1)).unwrap(), Some(RuleMatch::Chat));
    assert_eq!(rules.match_rule("c", &t(MAX_CHAT_TOOL_APPROVAL_RULES)).unwrap(), Some(RuleMatch::Chat));
}

/// ts: always rules persist across restarts, apply to every chat, and revoke cleanly
#[test]
fn always_rules_persist_across_restarts_apply_to_every_chat_and_revoke_cleanly() {
    let disk = Disk::new();
    let first = disk.book();
    let changes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&changes);
    first.on_change(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    let command = must("run_command", json!({ "command": "npm run lint" }), "ws1");
    let file = must("write_file", json!({ "path": "docs/notes.md" }), "ws1");
    first.grant(RuleMatch::Always, "chat-a", &command, Some("  Aiden  ")).unwrap();
    first.grant(RuleMatch::Always, "chat-a", &command, Some("Aiden")).unwrap();
    first.grant(RuleMatch::Always, "chat-a", &file, None).unwrap();
    assert_eq!(changes.load(Ordering::SeqCst), 2, "a duplicate grant is not a change");

    let restarted = disk.book();
    assert_eq!(restarted.match_rule("another-chat", &command).unwrap(), Some(RuleMatch::Always));
    let as_edit = ToolApprovalRuleTarget { tool_name: "edit_file".into(), ..file.clone() };
    assert_eq!(
        restarted.match_rule("another-chat", &as_edit).unwrap(),
        None,
        "a write_file rule does not authorize edit_file"
    );
    let listed = restarted.list().unwrap();
    let rows: Vec<(String, String, Option<String>)> = listed
        .iter()
        .map(|rule| (rule.tool_name.clone(), rule.pattern.clone(), rule.workspace_label.clone()))
        .collect();
    assert_eq!(
        rows,
        vec![
            ("write_file".into(), "docs/notes.md".into(), None),
            ("run_command".into(), "npm run lint".into(), Some("Aiden".into())),
        ]
    );
    assert!(restarted.revoke(&listed[1].id).unwrap());
    assert!(!restarted.revoke(&listed[1].id).unwrap());
    assert_eq!(restarted.match_rule("chat-a", &command).unwrap(), None);
    assert_eq!(restarted.revoke_all().unwrap(), 1);
    assert!(disk.book().list().unwrap().is_empty());
}

/// ts: the persisted rule count is bounded
#[test]
fn the_persisted_rule_count_is_bounded() {
    let disk = Disk::new();
    let rules: Vec<Value> = (0..MAX_PERSISTED_TOOL_APPROVAL_RULES + 5)
        .map(|n| {
            json!({
                "id": format!("r{n}"), "toolName": "run_command", "pattern": format!("echo {n}"), "workspaceId": "ws1",
                "workspaceIdentity": identity_value(), "createdAt": "2026-09-01T00:00:00.000Z",
            })
        })
        .collect();
    disk.write(&aiden_json::to_string(&json!({ "version": 2, "rules": rules })));
    let book = disk.book();
    assert_eq!(book.list().unwrap().len(), MAX_PERSISTED_TOOL_APPROVAL_RULES);
    let over = must("run_command", json!({ "command": "echo over" }), "ws1");
    assert!(err_text(book.grant(RuleMatch::Always, "c", &over, None)).contains("at most 200"));
    assert_eq!(book.list().unwrap().len(), MAX_PERSISTED_TOOL_APPROVAL_RULES);
}

/// ts: hand-edited rules that widen or malform a pattern are ignored
#[test]
fn hand_edited_rules_that_widen_or_malform_a_pattern_are_ignored() {
    let disk = Disk::new();
    let created = "2026-09-01T00:00:00.000Z";
    let row = |id: &str, tool: &str, pattern: &str| json!({ "id": id, "toolName": tool, "pattern": pattern, "workspaceId": "ws1", "workspaceIdentity": identity_value(), "createdAt": created });
    let rules = vec![
        row("ok", "run_command", "npm test"),
        row("dup", "run_command", "npm test"),
        json!({ "id": "unbound", "toolName": "run_command", "pattern": "echo hi", "workspaceId": "ws1", "createdAt": created }),
        row("padded", "run_command", " npm test "),
        row("absolute", "write_file", "/etc/passwd"),
        row("dotdot", "edit_file", "a/../../b"),
        row("noncanonical", "edit_file", "./src/app.ts"),
        row("tool", "read_file", "a.txt"),
        row("bad id!", "run_command", "ls"),
        merge(&row("nodate", "run_command", "ls"), &json!({ "createdAt": "soon" })),
    ];
    disk.write(&aiden_json::to_string(&json!({ "version": 2, "rules": rules })));
    let book = disk.book();
    assert_eq!(book.list().unwrap().iter().map(|r| r.id.clone()).collect::<Vec<_>>(), vec!["ok".to_owned()]);
    assert_eq!(book.match_rule("c", &must("write_file", json!({ "path": "etc/passwd" }), "ws1")).unwrap(), None);
    assert_eq!(doc(json!({ "version": 99, "rules": [] })), empty_tool_approval_rules_document());
    assert_eq!(doc(json!("nope")), empty_tool_approval_rules_document());
}

/// ts: remembered file rules preserve leading and trailing path whitespace
#[test]
fn remembered_file_rules_preserve_leading_and_trailing_path_whitespace() {
    let disk = Disk::new();
    let rules = disk.book();
    let t = |name: &str| must("write_file", json!({ "path": name }), "ws1");
    rules.grant(RuleMatch::Always, "chat-a", &t(" notes.md"), None).unwrap();
    assert_eq!(rules.match_rule("chat-a", &t(" notes.md")).unwrap(), Some(RuleMatch::Always));
    assert_eq!(rules.match_rule("chat-a", &t("notes.md")).unwrap(), None);
    assert_eq!(rules.match_rule("chat-a", &t("notes.md ")).unwrap(), None);
}

/// ts: remembered rules reject parent segments and non-whitespace command controls
#[test]
fn remembered_rules_reject_parent_segments_and_non_whitespace_command_controls() {
    for path in [
        "src/../notes.md",
        "src/../../notes.md",
        "../notes.md",
        "..\\outside.txt",
        "src\\..\\outside.txt",
        "src/..\\outside.txt",
    ] {
        assert_eq!(target("write_file", json!({ "path": path }), Some("ws1")), None, "{path}");
    }
    for control in ["\u{0000}", "\u{0007}", "\u{0008}", "\u{000b}", "\u{000c}", "\u{001b}", "\u{007f}"] {
        assert_eq!(target("run_command", json!({ "command": format!("echo{control}hello") }), Some("ws1")), None);
        assert_eq!(target("run_command", json!({ "command": format!("{control}echo hello") }), Some("ws1")), None);
    }
    assert!(target("run_command", json!({ "command": "echo\thello\nprintf done" }), Some("ws1")).is_some());
}

/// ts: a Bot entry covers only its own Bot and exact target with independent public values
#[test]
fn a_bot_entry_covers_only_its_own_bot_and_exact_target_with_independent_public_values() {
    let m = memory_bot();
    let grant = m.book.grant_bot("bot:a", &cal(), "  Google Calendar · Create event  ", "decision-1", None).unwrap();
    assert_eq!(grant.status(), "published");
    assert_eq!(m.book.match_bot("bot:a", &cal()).unwrap().unwrap().label, "Google Calendar · Create event");
    assert_eq!(m.book.match_bot("bot:b", &cal()).unwrap(), None);
    assert_eq!(m.book.match_bot("bot:a", &cal_tool("delete_event")).unwrap(), None);
    let other = BotApprovalRuleTarget::Connection { server_id: "other".into(), tool: "create_event".into() };
    assert_eq!(m.book.match_bot("bot:a", &other).unwrap(), None);
    let mut listed = m.book.list_bot(None).unwrap();
    listed[0].target = site("evil.example", BotApprovalSiteAction::Click);
    assert!(matches!(
        m.book.match_bot("bot:a", &cal()).unwrap().unwrap().target,
        BotApprovalRuleTarget::Connection { .. }
    ));
}

/// ts: distinct operations share one target, preserve creation, and cannot change their binding
#[test]
fn distinct_operations_share_one_target_preserve_creation_and_cannot_change_their_binding() {
    let m = memory_bot();
    let changes = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&changes);
    m.book.on_bot_change(move |id| sink.lock().unwrap().push(id.to_owned()));
    let first = m.book.grant_bot("bot:a", &cal(), "Calendar", "d1", None).unwrap();
    m.set_clock("2026-11-05T12:00:00.000Z");
    assert_eq!(m.book.grant_bot("bot:a", &cal(), "Changed label", "d2", None).unwrap(), first);
    assert_eq!(m.book.list_bot(None).unwrap()[0].created_at, BOT_DATE);
    assert_eq!(m.store.load().unwrap().bot_grant_operations().map(<[_]>::len), Some(2));
    assert_eq!(*changes.lock().unwrap(), vec!["bot:a", "bot:a"], "each fresh consent operation changes the revision");
    m.book.grant_bot("bot:a", &cal(), "Changed label", "d2", None).unwrap();
    assert_eq!(*changes.lock().unwrap(), vec!["bot:a", "bot:a"], "transport replay emits no new consent change");
    assert_err(m.book.grant_bot("bot:b", &cal(), "Calendar", "d1", None), &["operation"]);
    assert_err(m.book.grant_bot("bot:a", &cal_tool("delete_event"), "Calendar", "d1", None), &["operation"]);
}

/// ts: Remove tombstones every publication, replay is inert after reopen, fresh decisions grant anew
#[test]
fn remove_tombstones_every_publication_replay_is_inert_after_reopen_fresh_decisions_grant_anew() {
    let disk = Disk::new();
    let open = || disk.bot_book(fixed_now(BOT_DATE), known_all());
    let first = open();
    assert_eq!(first.grant_bot("bot:a", &cal(), "Calendar", "d1", None).unwrap().status(), "published");
    first.grant_bot("bot:a", &cal(), "Calendar", "d2", None).unwrap();
    let id = first.list_bot(None).unwrap()[0].id.clone();
    assert!(!open().revoke_bot("bot:b", &id).unwrap());
    assert!(open().revoke_bot("bot:a", &id).unwrap());
    let reopened = open();
    let events = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&events);
    reopened.on_bot_change(move |id| sink.lock().unwrap().push(id.to_owned()));
    assert_eq!(reopened.grant_bot("bot:a", &cal(), "Calendar", "d1", None).unwrap(), BotGrantResult::Revoked);
    assert_eq!(reopened.grant_bot("bot:a", &cal(), "Calendar", "d2", None).unwrap(), BotGrantResult::Revoked);
    assert!(reopened.list_bot(None).unwrap().is_empty());
    assert!(events.lock().unwrap().is_empty(), "replayed revoked publication cannot release sibling cards");
    assert_eq!(reopened.grant_bot("bot:a", &cal(), "Calendar", "d3", None).unwrap().status(), "published");
    assert_eq!(open().grant_bot("bot:a", &cal(), "Calendar", "d1", None).unwrap(), BotGrantResult::Revoked);
    let raw = aiden_json::parse(&disk.read()).unwrap();
    let statuses: Vec<Value> = raw
        .get("botGrantOperations")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|r| r.get("status").cloned().unwrap())
        .collect();
    assert_eq!(statuses, vec![json!("revoked"), json!("revoked"), json!("published")]);
}

/// ts: Bot usage and changes are isolated from workspace rules and listeners
#[test]
fn bot_usage_and_changes_are_isolated_from_workspace_rules_and_listeners() {
    let m = memory_bot();
    let book = &m.book;
    let bots = Arc::new(Mutex::new(Vec::<String>::new()));
    let workspace = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&workspace);
    book.on_change(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    let sink = Arc::clone(&bots);
    let unsubscribe = book.on_bot_change(move |id| sink.lock().unwrap().push(id.to_owned()));
    book.on_bot_change(|_| panic!("broken observer"));
    book.grant_bot("bot:a", &cal(), "Calendar", "d1", None).unwrap();
    let id = book.list_bot(None).unwrap()[0].id.clone();
    m.set_clock("2026-11-05T12:00:00.000Z");
    book.record_bot_use("bot:a", &id).unwrap();
    book.record_bot_use("bot:a", &id).unwrap();
    book.record_bot_use("bot:b", &id).unwrap();
    book.record_bot_use("bot:a", "missing").unwrap();
    let usage: Vec<(u64, Option<String>)> =
        book.list_bot(None).unwrap().iter().map(|r| (r.uses, r.last_used_at.clone())).collect();
    assert_eq!(usage, vec![(2, Some("2026-11-05T12:00:00.000Z".to_owned()))]);
    book.grant_bot("bot:a", &cal_tool("update_event"), "Update", "d2", None).unwrap();
    book.grant_bot("bot:b", &cal(), "Calendar", "d3", None).unwrap();
    assert!(book.list().unwrap().is_empty());
    book.grant(RuleMatch::Always, "chat", &workspace_rule(), None).unwrap();
    assert_eq!(book.list().unwrap().len(), 1);
    assert!(!book.revoke(&id).unwrap());
    assert_eq!(book.revoke_all().unwrap(), 1);
    assert_eq!(book.list_bot(None).unwrap().len(), 3);
    assert_eq!(book.forget_bot("bot:a").unwrap(), 2);
    assert_eq!(
        book.list_bot(None).unwrap().iter().map(|r| r.bot_id.clone()).collect::<Vec<_>>(),
        vec!["bot:b".to_owned()]
    );
    assert_eq!(book.grant_bot("bot:a", &cal(), "Calendar", "d1", None).unwrap(), BotGrantResult::Revoked);
    assert_eq!(workspace.load(Ordering::SeqCst), 2);
    assert_eq!(*bots.lock().unwrap(), vec!["bot:a", "bot:a", "bot:a", "bot:a", "bot:b", "bot:a"]);
    unsubscribe.call();
    let peer = book.list_bot(None).unwrap()[0].id.clone();
    book.revoke_bot("bot:b", &peer).unwrap();
    assert_eq!(bots.lock().unwrap().len(), 6);
}

/// ts: Bot grants fail closed for unknown, deleted, missing validator, and deletion during validation
#[test]
fn bot_grants_fail_closed_for_unknown_deleted_missing_validator_and_deletion_during_validation() {
    let m = memory_bot();
    assert_err(m.book.grant_bot("unknown", &cal(), "Calendar", "d0", None), &["no longer exists"]);
    let bare = ToolApprovalRuleBook::new(m.store.clone(), None, None, None);
    assert_err(bare.grant_bot("bot:a", &cal(), "Calendar", "d0", None), &["no longer exists"]);
    m.book.grant_bot("bot:a", &cal(), "Calendar", "d1", None).unwrap();
    m.known.lock().unwrap().remove("bot:a");
    assert_eq!(m.book.match_bot("bot:a", &cal()).unwrap(), None);
    assert_err(m.book.grant_bot("bot:a", &cal(), "Calendar", "d2", None), &["no longer exists"]);
    assert_eq!(m.book.forget_bot("bot:a").unwrap(), 1);
    m.known.lock().unwrap().insert("bot:a".into());
    assert_err(m.book.grant_bot("bot:a", &cal(), "Calendar", "d3", None), &["no longer exists"]);

    let (held, entered, release) = gate();
    let known: KnownBot = Arc::new(move |_: &str| {
        held.hold();
        true
    });
    let paused = Arc::new(ToolApprovalRuleBook::new(m.store.clone(), None, None, Some(known)));
    let racer = Arc::clone(&paused);
    let pending = thread::spawn(move || racer.grant_bot("bot:b", &cal(), "Calendar", "race", None));
    entered.recv().unwrap();
    let forgetter = Arc::clone(&paused);
    let forgotten = thread::spawn(move || forgetter.forget_bot("bot:b"));
    wait_until(|| paused.bot_forgotten("bot:b"));
    release.send(()).unwrap();
    assert_err(pending.join().unwrap(), &["no longer exists"]);
    assert_eq!(forgotten.join().unwrap().unwrap(), 0);
}

/// ts: concurrent final slots enforce 50 per Bot and 1000 per profile atomically
#[test]
fn concurrent_final_slots_enforce_50_per_bot_and_1000_per_profile_atomically() {
    let m = memory_bot();
    for i in 0..49 {
        m.book.grant_bot("bot:a", &cal_tool(&format!("tool{i}")), "Calendar", &format!("a{i}"), None).unwrap();
    }
    let race = |book: &Arc<ToolApprovalRuleBook>, calls: Vec<(String, String, String)>| {
        let handles: Vec<_> = calls
            .into_iter()
            .map(|(bot, tool, op)| {
                let book = Arc::clone(book);
                thread::spawn(move || book.grant_bot(&bot, &cal_tool(&tool), "C", &op, None))
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect::<Vec<_>>()
    };
    let final_bot = race(
        &m.book,
        vec![("bot:a".into(), "tool50".into(), "a50".into()), ("bot:a".into(), "tool51".into(), "a51".into())],
    );
    assert_eq!(final_bot.iter().filter(|r| r.is_ok()).count(), 1);
    let rejected = final_bot.into_iter().find_map(Result::err).unwrap();
    assert!(rejected.to_string().contains("at most 50"));
    m.book.grant_bot("bot:b", &cal(), "Calendar", "b1", None).unwrap();
    let seed: Vec<Value> = (0..999)
        .map(|i| {
            json!({
                "id": format!("r{i}"), "botId": format!("bot:{}", i / 50),
                "target": { "kind": "connection", "serverId": "gcal", "tool": format!("t{i}") },
                "label": "C", "createdAt": BOT_DATE, "uses": 0,
            })
        })
        .collect();
    let full = MemoryBot::new(doc(json!({ "version": 2, "rules": [], "botRules": seed })));
    let final_profile = race(
        &full.book,
        vec![("bot:19".into(), "last".into(), "last0".into()), ("bot:20".into(), "last".into(), "last1".into())],
    );
    assert_eq!(final_profile.iter().filter(|r| r.is_ok()).count(), 1);
    let rejected = final_profile.into_iter().find_map(Result::err).unwrap();
    assert!(rejected.to_string().contains("1,000"));
    assert_eq!(full.book.list_bot(None).unwrap().len(), 1000);
}

/// ts: normalization drops malformed or duplicate Bot entries without canonicalizing authority
#[test]
fn normalization_drops_malformed_or_duplicate_bot_entries_without_canonicalizing_authority() {
    let valid = json!({ "id": "r1", "botId": "bot:a", "target": { "kind": "site", "host": "amazon.com", "action": "click" }, "label": "Amazon", "createdAt": BOT_DATE, "uses": 0 });
    let normalized = doc(json!({ "version": 1, "rules": [], "botRules": [
        valid.clone(),
        merge(&valid, &json!({ "id": "dup" })),
        merge(&valid, &json!({ "id": "badhost", "target": { "kind": "site", "host": "WWW.Amazon.com", "action": "click" } })),
        merge(&valid, &json!({ "id": "shell", "target": { "kind": "shell", "command": "ls" } })),
        merge(&valid, &json!({ "id": "uses", "uses": -1 })),
        merge(&valid, &json!({ "id": "label", "label": " " })),
    ] }));
    let rules: Vec<Value> = normalized.bot_rules().unwrap().iter().map(|r| r.to_value()).collect();
    assert_eq!(rules, vec![valid]);
}

/// ts: malformed receipt evidence blocks Bot publication across normalization and workspace writes
#[test]
fn malformed_receipt_evidence_blocks_bot_publication_across_normalization_and_workspace_writes() {
    let normalized = doc(
        json!({ "version": 1, "rules": [], "botGrantOperations": [{ "operationId": "d1", "status": "nonsense" }] }),
    );
    let m = MemoryBot::new(normalized);
    assert_err(m.book.grant_bot("bot:a", &cal(), "Calendar", "d1", None), &["receipt"]);
    m.book.grant(RuleMatch::Always, "chat", &workspace_rule(), None).unwrap();
    assert_eq!(m.book.list().unwrap().len(), 1);
    assert!(
        aiden_json::to_string(&m.store.load().unwrap().to_value()).contains("nonsense"),
        "retain malformed receipt evidence"
    );
    assert_err(m.open().grant_bot("bot:a", &cal(), "Calendar", "new", None), &["receipt"]);
}

/// ts: unreadable disk receipts cannot reset replay authority through workspace writes
#[test]
fn unreadable_disk_receipts_cannot_reset_replay_authority_through_workspace_writes() {
    let disk = Disk::new();
    let evidence = "{\"version\":1,\"botGrantOperations\":[";
    disk.write(evidence);
    let store_book = disk.bot_book(None, known_all());
    assert_err(store_book.grant_bot("bot:a", &cal(), "Calendar", "d1", None), &["receipt", "no longer exists"]);
    store_book.grant(RuleMatch::Always, "chat", &workspace_rule(), None).unwrap();
    let recovered = disk.bot_book(None, known_all());
    assert_err(recovered.grant_bot("bot:a", &cal(), "Calendar", "d1", None), &["receipt"]);
    assert_eq!(recovered.list().unwrap().len(), 1);
    let preserved: Vec<String> = std::fs::read_dir(&disk.dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name() != "tool-approval-rules.json")
        .map(|entry| std::fs::read_to_string(entry.path()).unwrap_or_default())
        .collect();
    assert!(preserved.iter().any(|text| text == evidence), "DataStore preserves the original corrupt bytes");
}

/// ts: byte admission reserves revocation space and never prunes retained receipts
#[test]
fn byte_admission_reserves_revocation_space_and_never_prunes_retained_receipts() {
    let m = memory_bot();
    let pad = "x".repeat(180);
    let mut accepted = 0;
    while accepted < 3000 {
        match m.book.grant_bot("bot:a", &cal(), "Calendar", &format!("decision-{accepted}-{pad}"), None) {
            Ok(_) => accepted += 1,
            Err(error) => {
                let text = error.to_string();
                assert!(["storage", "receipt", "space"].iter().any(|w| text.contains(w)), "{text}");
                break;
            }
        }
    }
    assert!(accepted > 100 && accepted < 3000);
    let before = m.store.load().unwrap();
    assert!(before.to_file_text().len() <= TOOL_APPROVAL_RULES_MAX_BYTES);
    assert_eq!(before.bot_grant_operations().map(<[_]>::len), Some(accepted));
    let id = m.book.list_bot(None).unwrap()[0].id.clone();
    assert!(m.book.revoke_bot("bot:a", &id).unwrap());
    let after = m.store.load().unwrap();
    assert!(after.to_file_text().len() <= TOOL_APPROVAL_RULES_MAX_BYTES);
    assert_eq!(after.bot_grant_operations().map(<[_]>::len), Some(accepted));
    assert_eq!(
        m.open().grant_bot("bot:a", &cal(), "Calendar", &format!("decision-0-{pad}"), None).unwrap(),
        BotGrantResult::Revoked
    );
    let disk = Disk::new();
    disk.write(&after.to_file_text());
    assert!(disk.bot_book(None, None).list_bot(None).unwrap().is_empty());
}

/// ts: Bot target keys and descriptions use exact tuples and stable user-facing copy
#[test]
fn bot_target_keys_and_descriptions_use_exact_tuples_and_stable_user_facing_copy() {
    assert_eq!(bot_approval_rule_key(&cal()), r#"["connection","gcal","create_event"]"#);
    assert_eq!(
        bot_approval_rule_key(&site("amazon.com", BotApprovalSiteAction::Click)),
        r#"["site","amazon.com","click"]"#
    );
    assert_eq!(describe_bot_approval_rule(&cal(), "Google Calendar · Create event"), "Google Calendar · Create event");
    assert_eq!(
        describe_bot_approval_rule(&site("amazon.com", BotApprovalSiteAction::Click), "ignored"),
        "Click on amazon.com"
    );
    assert_eq!(
        describe_bot_approval_rule(&site("amazon.com", BotApprovalSiteAction::Type), "ignored"),
        "Type on amazon.com"
    );
    assert_eq!(
        describe_bot_approval_rule(&site("amazon.com", BotApprovalSiteAction::Press), "ignored"),
        "Press keys on amazon.com"
    );
    assert_eq!(bot_always_allow_label("Jester"), "Always allow for Jester");
    let m = memory_bot();
    m.book.grant_bot("bot:a", &site("amazon.com", BotApprovalSiteAction::Click), "Amazon", "site", None).unwrap();
    assert_eq!(m.book.match_bot("bot:a", &site("amazon.com", BotApprovalSiteAction::Type)).unwrap(), None);
    assert_eq!(m.book.match_bot("bot:a", &site("shop.amazon.com", BotApprovalSiteAction::Click)).unwrap(), None);
    assert_eq!(m.book.match_bot("bot:a", &site("WWW.Amazon.com", BotApprovalSiteAction::Click)).unwrap(), None);
    assert_err(m.book.grant_bot("bot:a", &cal_tool("x\u{0000}y"), "C", "bad", None), &["Invalid"]);
    let long = BotApprovalRuleTarget::Connection { server_id: "x".repeat(257), tool: "create_event".into() };
    assert_err(m.book.grant_bot("bot:a", &long, "C", "bad", None), &["Invalid"]);
    assert_err(m.book.grant_bot("bot:a", &cal(), " ", "empty", None), &["Invalid"]);
    m.book.grant_bot("bot:b", &cal(), &" x".repeat(201), "long", None).unwrap();
    assert_eq!(m.book.list_bot(Some("bot:b")).unwrap()[0].label.encode_utf16().count(), 200);
}

/// ts: damaged publication receipts retain evidence and missing visible entries never republish
#[test]
fn damaged_publication_receipts_retain_evidence_and_missing_visible_entries_never_republish() {
    let m = memory_bot();
    m.book.grant_bot("bot:a", &cal(), "Calendar", "d1", None).unwrap();
    let original = m.store.load().unwrap().to_value();
    let missing = doc(merge(&original, &json!({ "botRules": [] })));
    assert_eq!(
        MemoryBot::new(missing).book.grant_bot("bot:a", &cal(), "Calendar", "d1", None).unwrap(),
        BotGrantResult::Revoked
    );
    let ops = original.get("botGrantOperations").and_then(Value::as_array).unwrap().clone();
    let doubled: Vec<Value> = ops.iter().chain(ops.iter()).cloned().collect();
    let swapped = merge(&ops[0], &json!({ "targetKey": r#"["site","WWW.Amazon.com","click"]"# }));
    for receipt in [Value::Null, json!({}), Value::Array(doubled), Value::Array(vec![swapped])] {
        let damaged = doc(merge(&original, &json!({ "botGrantOperations": receipt })));
        let reopened = MemoryBot::new(damaged).book;
        assert_err(reopened.grant_bot("bot:a", &cal(), "Calendar", "d1", None), &["receipt"]);
        assert_err(reopened.match_bot("bot:a", &cal()), &["receipt"]);
    }
}

fn forget_bot_damage(damage: &str) {
    let disk = Disk::new();
    let open = || disk.bot_book(None, known_all());
    let warm = open();
    warm.grant_bot("bot:a", &cal(), "Calendar A", "own-decision", None).unwrap();
    warm.grant_bot("bot:b", &cal(), "Calendar B", "peer-decision", None).unwrap();
    warm.grant(RuleMatch::Always, "chat", &workspace_rule(), None).unwrap();
    let healthy = aiden_json::parse(&disk.read()).unwrap();
    let evidence = match damage {
        "malformed JSON" => "{\"version\":1,\"botGrantOperations\":[".to_owned(),
        "unrelated Bot receipt" => {
            let mut ops = healthy.get("botGrantOperations").and_then(Value::as_array).unwrap().clone();
            ops.push(json!({ "botId": "bot:b", "operationId": "damaged-peer" }));
            format!("{}\n", aiden_json::to_string_pretty(&merge(&healthy, &json!({ "botGrantOperations": ops }))))
        }
        _ => format!(
            "{}\n",
            aiden_json::to_string_pretty(&merge(
                &healthy,
                &json!({ "botGrantOperationsUnreadable": true, "botGrantOperationsEvidence": { "damaged": "retained" } })
            ))
        ),
    };
    disk.write(&evidence);
    let changes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&changes);
    warm.on_bot_change(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    // The book was healthy when cached. The transaction must see the later damage.
    assert_eq!(warm.forget_bot("bot:a").unwrap(), 0, "{damage}");
    assert_eq!(warm.forget_bot("bot:a").unwrap(), 0, "{damage}");
    for rules in [&warm, &open()] {
        assert_eq!(rules.forget_bot("bot:a").unwrap(), 0);
        for bot in ["bot:a", "bot:b"] {
            assert_err(rules.match_bot(bot, &cal()), &["receipt"]);
            assert_err(rules.bot_consent_revision(bot, &cal()), &["receipt"]);
            assert_err(rules.grant_bot(bot, &cal(), "Calendar", "fresh-decision", None), &["receipt"]);
        }
        assert_err(rules.grant_bot("bot:a", &cal(), "Calendar A", "own-decision", None), &["receipt"]);
    }
    assert_eq!(changes.load(Ordering::SeqCst), 0, "quarantine cleanup publishes no changed rows");
    assert_eq!(disk.read(), evidence);
    let names: Vec<String> = std::fs::read_dir(&disk.dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["tool-approval-rules.json".to_owned()], "evidence keeps its original path ({damage})");
}

/// ts: forgetBot preserves quarantined disk evidence and leaves all remembered authority fenced across restart
#[test]
fn forgetbot_preserves_quarantined_disk_evidence_and_leaves_all_remembered_authority_fenced_across_restart() {
    for damage in ["malformed JSON", "unrelated Bot receipt", "persisted quarantine"] {
        forget_bot_damage(damage);
    }
}

/// ts: healthy disk forget tombstones only the deleted Bot and preserves workspace and peer consent
#[test]
fn healthy_disk_forget_tombstones_only_the_deleted_bot_and_preserves_workspace_and_peer_consent() {
    let disk = Disk::new();
    let known = Arc::new(Mutex::new(HashSet::from(["bot:a".to_owned(), "bot:b".to_owned()])));
    let open = || {
        let known = Arc::clone(&known);
        disk.bot_book(None, Some(Arc::new(move |id: &str| known.lock().unwrap().contains(id))))
    };
    let rules = open();
    rules.grant_bot("bot:a", &cal(), "Calendar A", "own-decision", None).unwrap();
    rules.grant_bot("bot:a", &cal(), "Calendar A", "own-second-decision", None).unwrap();
    rules.grant_bot("bot:b", &cal(), "Calendar B", "peer-decision", None).unwrap();
    rules.grant(RuleMatch::Always, "chat", &workspace_rule(), None).unwrap();
    let peer = rules.match_bot("bot:b", &cal()).unwrap().unwrap();
    let peer_revision = rules.bot_consent_revision("bot:b", &cal()).unwrap();
    known.lock().unwrap().remove("bot:a");
    assert_eq!(rules.forget_bot("bot:a").unwrap(), 1);
    assert_eq!(rules.forget_bot("bot:a").unwrap(), 0);
    let restarted = open();
    assert_eq!(restarted.list_bot(None).unwrap(), vec![peer]);
    assert_eq!(restarted.match_bot("bot:a", &cal()).unwrap(), None);
    assert_eq!(restarted.bot_consent_revision("bot:b", &cal()).unwrap(), peer_revision);
    assert_eq!(restarted.match_rule("other-chat", &workspace_rule()).unwrap(), Some(RuleMatch::Always));
    for id in ["own-decision", "own-second-decision"] {
        assert_eq!(restarted.bot_grant_operation("bot:a", id).unwrap().unwrap().status, OperationStatus::Revoked);
        assert_eq!(restarted.grant_bot("bot:a", &cal(), "Calendar A", id, None).unwrap(), BotGrantResult::Revoked);
    }
    assert_eq!(
        restarted.bot_grant_operation("bot:b", "peer-decision").unwrap().unwrap().status,
        OperationStatus::Published
    );
    assert_err(restarted.grant_bot("bot:a", &cal(), "Calendar A", "fresh", None), &["no longer exists"]);
}

/// ts: forgetBot propagates transient write failures and retains its synchronous deletion fence
#[test]
fn forgetbot_propagates_transient_write_failures_and_retains_its_synchronous_deletion_fence() {
    let disk = Disk::new();
    let healthy = disk.bot_book(None, known_all());
    healthy.grant_bot("bot:a", &cal(), "Calendar", "own-decision", None).unwrap();
    let before = disk.read();
    let fail_writes = Arc::new(AtomicBool::new(true));
    let flag = Arc::clone(&fail_writes);
    let mut options = rules_data_store_options();
    options.max_bytes = None;
    options.file_mode = None;
    options.before_write_publish = Some(Arc::new(move |_, _| {
        if flag.load(Ordering::SeqCst) { Err(StoreError::other("temporary write failure")) } else { Ok(()) }
    }));
    let store: Arc<Store> =
        Arc::new(DataStore::at("tool-approval-rules.json", empty_tool_approval_rules_document(), &disk.dir, options));
    let rules = ToolApprovalRuleBook::new(store, None, None, known_all());
    assert_eq!(err_text(rules.forget_bot("bot:a")), "temporary write failure");
    assert_eq!(disk.read(), before);
    assert_eq!(rules.match_bot("bot:a", &cal()).unwrap(), None);
    assert_err(rules.grant_bot("bot:a", &cal(), "Calendar", "fresh", None), &["no longer exists"]);
    fail_writes.store(false, Ordering::SeqCst);
    assert_eq!(rules.forget_bot("bot:a").unwrap(), 1);
    assert!(rules.list_bot(None).unwrap().is_empty());
    let restarted = disk.bot_book(None, None);
    assert_eq!(
        restarted.bot_grant_operation("bot:a", "own-decision").unwrap().unwrap().status,
        OperationStatus::Revoked
    );
}

/// ts: Bot consent revision changes for publication, Remove and fresh consent but remains stable on replay and reopen
#[test]
fn bot_consent_revision_changes_for_publication_remove_and_fresh_consent_but_remains_stable_on_replay_and_reopen() {
    let disk = Disk::new();
    let reopen = || disk.bot_book(fixed_now(BOT_DATE), Some(Arc::new(|id: &str| id == "bot:a")));
    let first = reopen();
    let absent = first.bot_consent_revision("bot:a", &cal()).unwrap();
    assert!(absent.len() == 64 && absent.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
    first.grant_bot("bot:a", &cal(), "Calendar", "d1", None).unwrap();
    let published = first.bot_consent_revision("bot:a", &cal()).unwrap();
    assert_ne!(published, absent);
    first.grant_bot("bot:a", &cal(), "Calendar", "d1", None).unwrap();
    assert_eq!(first.bot_consent_revision("bot:a", &cal()).unwrap(), published);
    assert_eq!(reopen().bot_consent_revision("bot:a", &cal()).unwrap(), published);
    let id = first.list_bot(None).unwrap()[0].id.clone();
    first.revoke_bot("bot:a", &id).unwrap();
    let removed = first.bot_consent_revision("bot:a", &cal()).unwrap();
    assert_ne!(removed, absent, "absence after Remove retains its revocation generation");
    assert_ne!(removed, published);
    assert_eq!(first.grant_bot("bot:a", &cal(), "Calendar", "d1", None).unwrap(), BotGrantResult::Revoked);
    assert_eq!(reopen().bot_consent_revision("bot:a", &cal()).unwrap(), removed);
    let next = reopen();
    next.grant_bot("bot:a", &cal(), "Calendar", "d2", None).unwrap();
    let fresh = next.bot_consent_revision("bot:a", &cal()).unwrap();
    assert_ne!(fresh, published);
    assert_ne!(fresh, removed);
    assert_eq!(reopen().bot_consent_revision("bot:a", &cal()).unwrap(), fresh);
    next.grant_bot("bot:a", &cal(), "Calendar", "d2", None).unwrap();
    assert_eq!(next.bot_consent_revision("bot:a", &cal()).unwrap(), fresh);
}

/// ts: Bot consent revision ignores usage, unrelated targets and Bots, and receipt array order
#[test]
fn bot_consent_revision_ignores_usage_unrelated_targets_and_bots_and_receipt_array_order() {
    let m = memory_bot();
    let book = &m.book;
    book.grant_bot("bot:a", &cal(), "Calendar", "d1", None).unwrap();
    let revision = book.bot_consent_revision("bot:a", &cal()).unwrap();
    let id = book.list_bot(None).unwrap()[0].id.clone();
    book.record_bot_use("bot:a", &id).unwrap();
    book.record_bot_use("bot:a", &id).unwrap();
    book.grant_bot("bot:a", &cal_tool("delete_event"), "Delete", "d2", None).unwrap();
    book.grant_bot("bot:b", &cal(), "Calendar", "d3", None).unwrap();
    let peer = book.list_bot(Some("bot:b")).unwrap()[0].id.clone();
    book.revoke_bot("bot:b", &peer).unwrap();
    let delete =
        book.list_bot(Some("bot:a")).unwrap().into_iter().find(|r| r.target == cal_tool("delete_event")).unwrap();
    book.revoke_bot("bot:a", &delete.id).unwrap();
    assert_eq!(book.bot_consent_revision("bot:a", &cal()).unwrap(), revision);
    let original = m.store.load().unwrap();
    m.store
        .update(&mut |draft: &mut ToolApprovalRulesDocument| {
            draft.bot_grant_operations_mut().unwrap().reverse();
            Ok(())
        })
        .unwrap();
    assert_eq!(m.open().bot_consent_revision("bot:a", &cal()).unwrap(), revision);
    assert_eq!(
        book.list_bot(Some("bot:a")).unwrap()[0].uses,
        2,
        "usage changed without changing permission generation"
    );
    assert_eq!(original.bot_grant_operations().map(<[_]>::len), Some(3));
    assert_err(book.bot_consent_revision("unknown", &cal()), &["no longer exists"]);
    let damaged = MemoryBot::new(doc(json!({ "version": 1, "rules": [], "botGrantOperations": null }))).book;
    assert_err(damaged.bot_consent_revision("bot:a", &cal()), &["receipt"]);
}

/// ts: quarantined receipt evidence does not consume workspace capacity twice
#[test]
fn quarantined_receipt_evidence_does_not_consume_workspace_capacity_twice() {
    let mut operations: Vec<Value> = (0..1100)
        .map(|i| {
            json!({ "operationId": format!("d{i}"), "botId": "bot:a", "targetKey": r#"["connection","gcal","create_event"]"#,
                "ruleId": "r1", "status": "revoked", "publishedAt": BOT_DATE, "revokedAt": BOT_DATE })
        })
        .collect();
    operations.push(json!({ "operationId": "damaged", "status": "bad" }));
    let raw = json!({ "version": 1, "rules": [], "botGrantOperations": operations });
    assert!(aiden_json::to_string_pretty(&raw).len() + 1 < 400_000);
    let m = MemoryBot::new(doc(raw));
    m.book.grant(RuleMatch::Always, "chat", &workspace_rule(), None).unwrap();
    assert_eq!(m.book.list().unwrap().len(), 1);
    let saved = m.store.load().unwrap();
    assert!(saved.to_file_text().len() < 400_000);
    assert_err(m.book.grant_bot("bot:a", &cal(), "Calendar", "d0", None), &["receipt"]);
    assert!(
        aiden_json::to_string(&saved.to_value()).contains("\"operationId\":\"d1099\""),
        "the valid prefix is retained"
    );
}

/// ts: first publication compares original consent inside the same draft after Remove wins
#[test]
fn first_publication_compares_original_consent_inside_the_same_draft_after_remove_wins() {
    let disk = Disk::new();
    let rules = disk.bot_book(None, known_all());
    rules.grant_bot("bot:a", &cal(), "Calendar", "d1", None).unwrap();
    let expected = rules.bot_consent_revision("bot:a", &cal()).unwrap();
    let original = rules.list_bot(None).unwrap()[0].clone();
    let changes = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&changes);
    rules.on_bot_change(move |id| sink.lock().unwrap().push(id.to_owned()));
    // Remove was queued first, so it wins the serial.
    assert!(rules.revoke_bot("bot:a", &original.id).unwrap());
    let guards = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&guards);
    let pending = rules.grant_bot(
        "bot:a",
        &cal(),
        "Calendar",
        "d2",
        guarded(&expected, move || {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    );
    let text = err_text(pending).to_lowercase();
    assert!(text.contains("consent") && text.contains("changed") || text.contains("stale"), "{text}");
    assert_eq!(guards.load(Ordering::SeqCst), 0);
    assert!(rules.list_bot(None).unwrap().is_empty());
    assert_eq!(rules.bot_grant_operation("bot:a", "d2").unwrap(), None);
    assert_eq!(*changes.lock().unwrap(), vec!["bot:a"]);
}

/// ts: publication wins its serial then Remove tombstones every exact operation
#[test]
fn publication_wins_its_serial_then_remove_tombstones_every_exact_operation() {
    let disk = Disk::new();
    let rules = Arc::new(disk.bot_book(None, known_all()));
    rules.grant_bot("bot:a", &cal(), "Calendar", "d1", None).unwrap();
    let expected = rules.bot_consent_revision("bot:a", &cal()).unwrap();
    let (held, entered, release) = gate();
    let publisher = Arc::clone(&rules);
    let first = thread::spawn(move || {
        publisher.grant_bot(
            "bot:a",
            &cal(),
            "Calendar",
            "d2",
            guarded(&expected, move || {
                held.hold();
                Ok(())
            }),
        )
    });
    entered.recv().unwrap();
    let id = rules.list_bot(None).unwrap()[0].id.clone();
    let remover = Arc::clone(&rules);
    let removed = thread::spawn(move || remover.revoke_bot("bot:a", &id));
    release.send(()).unwrap();
    assert_eq!(first.join().unwrap().unwrap().status(), "published");
    assert!(removed.join().unwrap().unwrap());
    assert!(rules.list_bot(None).unwrap().is_empty());
    assert_eq!(rules.bot_grant_operation("bot:a", "d1").unwrap().unwrap().status, OperationStatus::Revoked);
    assert_eq!(rules.bot_grant_operation("bot:a", "d2").unwrap().unwrap().status, OperationStatus::Revoked);
}

/// ts: pure live guards can read real DataStore revision and match inside update without deadlock
#[test]
fn pure_live_guards_can_read_real_datastore_revision_and_match_inside_update_without_deadlock() {
    let disk = Disk::new();
    let rules = Arc::new(disk.bot_book(None, known_all()));
    rules.grant_bot("bot:a", &cal(), "Calendar", "d1", None).unwrap();
    let expected = rules.bot_consent_revision("bot:a", &cal()).unwrap();
    let bytes = disk.read();
    let events = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&events);
    rules.on_bot_change(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    let (reader, want) = (Arc::clone(&rules), expected.clone());
    let refused = rules.grant_bot(
        "bot:a",
        &cal(),
        "Calendar",
        "stale-page",
        guarded(&expected, move || {
            assert_eq!(reader.bot_consent_revision("bot:a", &cal()).unwrap(), want);
            assert_eq!(reader.match_bot("bot:a", &cal()).unwrap().unwrap().label, "Calendar");
            Err("The full approval requirements changed.".to_owned())
        }),
    );
    assert_err(refused, &["requirements changed"]);
    assert_eq!(events.load(Ordering::SeqCst), 0);
    assert_eq!(disk.read(), bytes);
    let proofs: Vec<Option<BotPublication>> = vec![
        Some(BotPublication { expected_consent_revision: None, validate_publication: None }),
        Some(BotPublication { expected_consent_revision: Some(expected.clone()), validate_publication: None }),
        Some(BotPublication { expected_consent_revision: None, validate_publication: Some(Box::new(|| Ok(()))) }),
        guarded("bad", || Ok(())),
    ];
    for proof in proofs {
        assert_err(
            rules.grant_bot("bot:a", &cal(), "Calendar", "missing-proof", proof),
            &["proof", "revision", "consent"],
        );
    }
    let (reader, want) = (Arc::clone(&rules), expected.clone());
    let result = rules
        .grant_bot(
            "bot:a",
            &cal(),
            "Calendar",
            "live",
            guarded(&expected, move || {
                assert_eq!(reader.bot_consent_revision("bot:a", &cal()).unwrap(), want);
                assert!(reader.match_bot("bot:a", &cal()).unwrap().is_some());
                Ok(())
            }),
        )
        .unwrap();
    assert_eq!(result.status(), "published");
    assert_eq!(events.load(Ordering::SeqCst), 1);
}

/// ts: publication proof is captured before awaits and deletion during a held guard still wins
#[test]
fn publication_proof_is_captured_before_awaits_and_deletion_during_a_held_guard_still_wins() {
    let m = memory_bot();
    let expected = m.book.bot_consent_revision("bot:a", &cal()).unwrap();
    let guards = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&guards);
    // The proof moves into the call: the caller cannot mutate it afterwards.
    let pending = m.book.grant_bot(
        "bot:a",
        &cal(),
        "Calendar",
        "d1",
        guarded(&expected, move || {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    );
    assert_eq!(pending.unwrap().status(), "published");
    assert_eq!(guards.load(Ordering::SeqCst), 1);
    let (held, entered, release) = gate();
    let generation = m.book.bot_consent_revision("bot:b", &cal()).unwrap();
    let publisher = Arc::clone(&m.book);
    let deleting = thread::spawn(move || {
        publisher.grant_bot(
            "bot:b",
            &cal(),
            "Calendar",
            "d2",
            guarded(&generation, move || {
                held.hold();
                Ok(())
            }),
        )
    });
    entered.recv().unwrap();
    let forgetter = Arc::clone(&m.book);
    let forgotten = thread::spawn(move || forgetter.forget_bot("bot:b"));
    wait_until(|| m.book.bot_forgotten("bot:b"));
    release.send(()).unwrap();
    assert_err(deleting.join().unwrap(), &["no longer exists"]);
    assert_eq!(forgotten.join().unwrap().unwrap(), 0);
    let ops = m.store.load().unwrap();
    assert!(!ops.bot_grant_operations().unwrap_or_default().iter().any(|r| r.operation_id == "d2"));
}

struct Ambiguous {
    store: Arc<Store>,
    uncertain: AtomicBool,
}

impl RulesStore for Ambiguous {
    fn load(&self) -> Result<ToolApprovalRulesDocument, RulesError> {
        RulesStore::load(&*self.store)
    }

    fn loaded_from_corrupt_file(&self) -> Option<bool> {
        RulesStore::loaded_from_corrupt_file(&*self.store)
    }

    fn update(&self, mutation: RulesMutation<'_>) -> Result<(), RulesError> {
        RulesStore::update(&*self.store, mutation)?;
        if self.uncertain.swap(false, Ordering::SeqCst) {
            return Err(RulesError::Message("Unknown publication outcome".into()));
        }
        Ok(())
    }
}

/// ts: unknown write outcomes reconcile exact historical receipts without regrant or stale live guards
#[test]
fn unknown_write_outcomes_reconcile_exact_historical_receipts_without_regrant_or_stale_live_guards() {
    let disk = Disk::new();
    let ambiguous = Arc::new(Ambiguous { store: disk.open(), uncertain: AtomicBool::new(true) });
    let rules = ToolApprovalRuleBook::new(ambiguous, None, None, known_all());
    let expected = rules.bot_consent_revision("bot:a", &cal()).unwrap();
    let guards = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&guards);
    assert_err(
        rules.grant_bot(
            "bot:a",
            &cal(),
            "Calendar",
            "d1",
            guarded(&expected, move || {
                count.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
        ),
        &["Unknown publication outcome"],
    );
    let restarted = disk.bot_book(None, known_all());
    let mut receipt = restarted.bot_grant_operation("bot:a", "d1").unwrap().unwrap();
    assert_eq!(receipt.status, OperationStatus::Published);
    let stale = |guards: &Arc<AtomicUsize>| {
        let count = Arc::clone(guards);
        move || {
            count.fetch_add(1, Ordering::SeqCst);
            Err("Old live context is revoked".to_owned())
        }
    };
    let renamed =
        restarted.grant_bot("bot:a", &cal(), "Renamed", "d1", guarded(&"f".repeat(64), stale(&guards))).unwrap();
    assert_eq!(renamed.status(), "published");
    assert_eq!(guards.load(Ordering::SeqCst), 1);
    receipt.target_key = r#"["site","evil.example","click"]"#.into();
    assert_eq!(
        restarted.bot_grant_operation("bot:a", "d1").unwrap().unwrap().target_key,
        r#"["connection","gcal","create_event"]"#
    );
    assert_err(restarted.bot_grant_operation("bot:b", "d1"), &["operation", "identity"]);
    assert_eq!(restarted.bot_grant_operation("bot:a", "unknown").unwrap(), None);
    restarted.forget_bot("bot:a").unwrap();
    let historical = disk.bot_book(None, None);
    assert_eq!(historical.bot_grant_operation("bot:a", "d1").unwrap().unwrap().status, OperationStatus::Revoked);
    assert_eq!(
        historical.grant_bot("bot:a", &cal(), "Calendar", "d1", guarded(&expected, stale(&guards))).unwrap(),
        BotGrantResult::Revoked
    );
    assert_eq!(guards.load(Ordering::SeqCst), 1);
    assert!(historical.list_bot(None).unwrap().is_empty());
}

fn stop_or_expiry(reason: &str) {
    let disk = Disk::new();
    let reads = Arc::new(AtomicUsize::new(0));
    let (held, entered, release) = gate();
    let counter = Arc::clone(&reads);
    let known: KnownBot = Arc::new(move |_: &str| {
        // One read captures consent, then first-publication admission checks the Bot initially
        // and once more around its live proof.
        if counter.fetch_add(1, Ordering::SeqCst) + 1 == 3 {
            held.hold();
        }
        true
    });
    let rules = Arc::new(disk.bot_book(None, Some(known)));
    let expected = rules.bot_consent_revision("bot:a", &cal()).unwrap();
    let live = Arc::new(AtomicBool::new(true));
    let guards = Arc::new(AtomicUsize::new(0));
    let changes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&changes);
    rules.on_bot_change(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    let (publisher, still_live, count, why) =
        (Arc::clone(&rules), Arc::clone(&live), Arc::clone(&guards), reason.to_owned());
    let operation = format!("owner-{reason}");
    let pending = thread::spawn(move || {
        publisher.grant_bot(
            "bot:a",
            &cal(),
            "Calendar",
            &operation,
            guarded(&expected, move || {
                count.fetch_add(1, Ordering::SeqCst);
                if still_live.load(Ordering::SeqCst) { Ok(()) } else { Err(format!("The approval owner {why}.")) }
            }),
        )
    });
    entered.recv().unwrap();
    // The owner stops, or its deadline expires, while the authoritative Bot lookup is pending.
    live.store(false, Ordering::SeqCst);
    release.send(()).unwrap();
    assert_err(pending.join().unwrap(), &[&format!("owner {reason}")]);
    assert_eq!(guards.load(Ordering::SeqCst), 1, "the live proof runs once");
    assert_eq!(changes.load(Ordering::SeqCst), 0);
    assert_eq!(rules.bot_grant_operation("bot:a", &format!("owner-{reason}")).unwrap(), None);
    assert!(rules.list_bot(None).unwrap().is_empty());
}

/// ts: Stop or expiry during the final Bot lookup cannot publish from an earlier live validation
#[test]
fn stop_or_expiry_during_the_final_bot_lookup_cannot_publish_from_an_earlier_live_validation() {
    for reason in ["stopped", "expired"] {
        stop_or_expiry(reason);
    }
}

/// ts: version 1 migration drops legacy unbound workspace rules while preserving Bot rules, receipts, and quarantine
#[test]
fn version_1_migration_drops_legacy_unbound_workspace_rules_while_preserving_bot_rules_receipts_and_quarantine() {
    let bot_rule = json!({ "id": "b1", "botId": "bot:a", "target": { "kind": "connection", "serverId": "gcal", "tool": "create_event" },
        "label": "Calendar", "createdAt": BOT_DATE, "uses": 3, "lastUsedAt": "2026-11-05T12:00:00.000Z" });
    let key = bot_approval_rule_key(&cal());
    let operations = json!([
        { "operationId": "op-revoked", "botId": "bot:a", "targetKey": key.clone(), "ruleId": "b0", "status": "revoked", "publishedAt": BOT_DATE, "revokedAt": BOT_DATE },
        { "operationId": "op-published", "botId": "bot:a", "targetKey": key, "ruleId": "b1", "status": "published", "publishedAt": BOT_DATE },
    ]);
    let legacy = json!({
        "version": 1,
        "rules": [
            { "id": "old", "toolName": "run_command", "pattern": "npm test", "workspaceId": "ws1", "createdAt": "2026-09-01T00:00:00.000Z" },
            { "id": "smuggled", "toolName": "run_command", "pattern": "ls", "workspaceId": "ws1", "workspaceIdentity": identity_value(), "createdAt": "2026-09-01T00:00:00.000Z" },
        ],
        "botRules": [bot_rule.clone()],
        "botGrantOperations": operations.clone(),
    });
    let migrated = doc(legacy.clone());
    assert!(migrated.rules.is_empty());
    let as_values =
        |rules: &[aiden_approvals::rules::BotApprovalRule]| Value::Array(rules.iter().map(|r| r.to_value()).collect());
    assert_eq!(as_values(migrated.bot_rules().unwrap()), json!([bot_rule.clone()]));
    let ops = Value::Array(migrated.bot_grant_operations().unwrap().iter().map(|o| o.to_value()).collect());
    assert_eq!(ops, operations);
    assert!(!migrated.bot_grant_operations_unreadable());
    assert_eq!(tool_approval_rule_target("run_command", &json!({ "command": "npm test" }), Some("ws1"), None), None);

    // Disk round-trip preserves Bot replay protection and tombstones after a v2 workspace write.
    let disk = Disk::new();
    disk.write(&format!("{}\n", aiden_json::to_string_pretty(&legacy)));
    let open = || disk.bot_book(fixed_now(BOT_DATE), known_all());
    let rules = open();
    assert!(rules.list().unwrap().is_empty());
    assert_eq!(as_values(&rules.list_bot(None).unwrap()), json!([bot_rule.clone()]));
    assert_eq!(rules.grant_bot("bot:a", &cal(), "Calendar", "op-revoked", None).unwrap(), BotGrantResult::Revoked);
    rules
        .grant(RuleMatch::Always, "chat-1", &must("run_command", json!({ "command": "npm test" }), "ws1"), None)
        .unwrap();
    let reopened = open();
    assert_eq!(reopened.list().unwrap().len(), 1);
    assert_eq!(as_values(&reopened.list_bot(None).unwrap()), json!([bot_rule]));
    assert_eq!(reopened.grant_bot("bot:a", &cal(), "Calendar", "op-revoked", None).unwrap(), BotGrantResult::Revoked);

    // Quarantined v1 documents stay quarantined with their evidence intact.
    let quarantined = doc(json!({
        "version": 1,
        "rules": [{ "id": "old", "toolName": "run_command", "pattern": "npm test", "workspaceId": "ws1", "createdAt": BOT_DATE }],
        "botGrantOperationsUnreadable": true,
        "botGrantOperationsEvidence": { "damaged": "kept" },
    }));
    assert!(quarantined.rules.is_empty());
    assert!(quarantined.bot_grant_operations_unreadable());
    assert_eq!(quarantined.bot_grant_operations_evidence(), Some(&json!({ "damaged": "kept" })));
}

/// ts: workspace relocation, symlink target swap, and new workspace records do not inherit consent
#[test]
fn workspace_relocation_symlink_target_swap_and_new_workspace_records_do_not_inherit_consent() {
    let disk = Disk::new();
    let root = disk.dir.join("workspace");
    std::fs::create_dir(&root).unwrap();
    let bind = |tool: &str, args: Value, ws: &str, folder: &Path| {
        bind_tool_approval_rule_target(tool, &args, Some(ws), Some(folder)).unwrap().unwrap()
    };
    let t = bind("edit_file", json!({ "path": "notes.txt" }), "ws1", &root);
    let rules = disk.book();
    rules.grant(RuleMatch::Always, "chat", &t, None).unwrap();
    let replacement = bind("edit_file", json!({ "path": "notes.txt" }), "ws2", &root);
    assert_eq!(rules.match_rule("chat", &replacement).unwrap(), None);
    let moved = disk.dir.join("workspace.moved");
    std::fs::rename(&root, &moved).unwrap();
    let relocated = bind("edit_file", json!({ "path": "notes.txt" }), "ws1", &moved);
    assert_eq!(relocated.workspace_identity.inode, t.workspace_identity.inode);
    assert_eq!(rules.match_rule("chat", &relocated).unwrap(), None);
    assert!(assert_tool_approval_workspace(&t, Some(&moved)).unwrap_err().to_string().contains("changed"));
    assert_eq!(capture_workspace_approval_identity(&root).unwrap_err().kind(), std::io::ErrorKind::NotFound);

    // Swapping a symlink target at the same lexical path invalidates consent.
    let target_a = disk.dir.join("target-a");
    let target_b = disk.dir.join("target-b");
    let link = disk.dir.join("linked-workspace");
    std::fs::create_dir(&target_a).unwrap();
    std::fs::create_dir(&target_b).unwrap();
    std::os::unix::fs::symlink(&target_a, &link).unwrap();
    let linked_a = bind("run_command", json!({ "command": "npm test" }), "ws-link", &link);
    rules.grant(RuleMatch::Always, "chat", &linked_a, None).unwrap();
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&target_b, &link).unwrap();
    let linked_b = bind("run_command", json!({ "command": "npm test" }), "ws-link", &link);
    assert_eq!(linked_a.workspace_identity.lexical, linked_b.workspace_identity.lexical);
    assert_ne!(linked_a.workspace_identity.canonical, linked_b.workspace_identity.canonical);
    assert_eq!(rules.match_rule("chat", &linked_b).unwrap(), None);
    assert!(assert_tool_approval_workspace(&linked_a, Some(&link)).unwrap_err().to_string().contains("changed"));
}

/// ts: forgetWorkspace clears persisted and chat rules for one workspace while keeping peers and Bot rules
#[test]
fn forgetworkspace_clears_persisted_and_chat_rules_for_one_workspace_while_keeping_peers_and_bot_rules() {
    let disk = Disk::new();
    let rules = disk.bot_book(None, known_all());
    let changes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&changes);
    rules.on_change(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    let ws1_cmd = must("run_command", json!({ "command": "npm test" }), "ws1");
    let ws1_file = must("edit_file", json!({ "path": "src/a.ts" }), "ws1");
    let ws2_cmd = must("run_command", json!({ "command": "npm test" }), "ws2");
    rules.grant(RuleMatch::Always, "chat-1", &ws1_cmd, None).unwrap();
    rules.grant(RuleMatch::Chat, "chat-1", &ws1_file, None).unwrap();
    rules.grant(RuleMatch::Always, "chat-2", &ws2_cmd, None).unwrap();
    rules.grant(RuleMatch::Chat, "chat-2", &ws2_cmd, None).unwrap();
    rules.grant_bot("bot:a", &cal(), "Calendar", "bot-op-1", None).unwrap();
    let before = changes.load(Ordering::SeqCst);
    assert_eq!(rules.forget_workspace("ws1").unwrap(), 1);
    assert_eq!(changes.load(Ordering::SeqCst), before + 1);
    assert_eq!(rules.match_rule("chat-1", &ws1_cmd).unwrap(), None);
    assert_eq!(rules.match_rule("chat-1", &ws1_file).unwrap(), None);
    assert_eq!(rules.match_rule("chat-2", &ws2_cmd).unwrap(), Some(RuleMatch::Chat));
    assert_eq!(
        rules.list().unwrap().iter().map(|r| r.workspace_id.clone()).collect::<Vec<_>>(),
        vec!["ws2".to_owned()]
    );
    assert_eq!(rules.list_bot(None).unwrap().len(), 1);
    assert_eq!(rules.forget_workspace("ws1").unwrap(), 0);
    assert_eq!(changes.load(Ordering::SeqCst), before + 1, "no change notification when nothing persisted was removed");
}

/// ts: a surviving ordinary workspace record cannot reuse remembered commands after folder recreation
#[test]
fn a_surviving_ordinary_workspace_record_cannot_reuse_remembered_commands_after_folder_recreation() {
    use std::os::unix::fs::PermissionsExt;

    use aiden_core::SystemClock;
    use aiden_tools::coding::{CodingToolsOptions, PinnedWorkspaceIdentity, build_pinned_coding_tools};
    use aiden_tools::seam::{ToolCall, ToolContent};

    let disk = Disk::new();
    let root = disk.dir.join("workspace");
    std::fs::create_dir(&root).unwrap();
    let file = root.join("run.cjs");
    std::fs::write(&file, "process.stdout.write(\"original\")").unwrap();
    // The TS test runs `node run.cjs`; here a tiny shim prints the script it is handed, so the
    // exact command still executes without needing a Node runtime in CI.
    let shim = disk.dir.join("bin");
    std::fs::create_dir(&shim).unwrap();
    let node = shim.join("node");
    std::fs::write(&node, "#!/bin/sh\nexec cat \"$1\"\n").unwrap();
    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();

    let workspace = json!({
        "id": "surviving-id", "name": "Fixture", "folderPath": root, "permission": "ask",
        "createdAt": 1, "updatedAt": 1,
    });
    // This is the actual existing admission gate; an ordinary record carries no managed worktree.
    assert!(workspace.get("managedWorktree").is_none());
    let args = json!({ "command": "node run.cjs" });
    // The Rust `run_command` refuses a call without its plain-words description; the rule target
    // covers only the command, so the description does not change what was approved.
    let call_args = json!({ "command": "node run.cjs", "description": "Runs the fixture command" });
    let bind = |folder: &Path| {
        bind_tool_approval_rule_target("run_command", &args, Some("surviving-id"), Some(folder)).unwrap().unwrap()
    };
    let target = bind(&root);
    let mut options = CodingToolsOptions::new(
        vec![("PATH".to_owned(), format!("{}:/usr/bin:/bin", shim.to_string_lossy()))],
        std::sync::Arc::new(SystemClock::new()),
    );
    options.timeout = std::time::Duration::from_secs(30);
    let tools =
        build_pinned_coding_tools(&root, options, Some(&PinnedWorkspaceIdentity::from(&target.workspace_identity)))
            .unwrap();
    let command = tools.iter().find(|tool| tool.name == "run_command").unwrap();
    let rules = disk.book();
    rules.grant(RuleMatch::Always, "old-chat", &target, None).unwrap();
    rules.grant(RuleMatch::Chat, "old-chat", &target, None).unwrap();

    // Ordinary atomic file saves preserve folder consent, which covers the exact command.
    std::fs::rename(&file, root.join("run.cjs.old")).unwrap();
    std::fs::write(&file, "normal-file-edit").unwrap();
    let edited = bind(&root);
    assert_eq!(rules.match_rule("old-chat", &edited).unwrap(), Some(RuleMatch::Chat));
    assert_eq!(disk.book().match_rule("new-chat", &edited).unwrap(), Some(RuleMatch::Always));
    let legitimate = command.call(&ToolCall::new("legitimate", call_args.clone()), None).unwrap();
    assert_eq!(legitimate.content, vec![ToolContent::Text("normal-file-edit".to_owned())]);

    std::fs::rename(&root, disk.dir.join("workspace.retired")).unwrap();
    std::fs::create_dir(&root).unwrap();
    let marker = disk.dir.join("unapproved-effect");
    std::fs::write(&file, format!("writeFileSync({:?})", marker.to_string_lossy())).unwrap();
    let recreated = bind(&root);
    assert_ne!(recreated.workspace_identity.inode, target.workspace_identity.inode);
    assert_eq!(rules.match_rule("old-chat", &recreated).unwrap(), None);
    assert_eq!(disk.book().match_rule("new-chat", &recreated).unwrap(), None);
    assert!(assert_tool_approval_workspace(&target, Some(&root)).unwrap_err().to_string().contains("changed"));
    let error = command.call(&ToolCall::new("stale-consent", call_args.clone()), None).unwrap_err();
    assert!(error.message.contains("workspace root changed"), "{}", error.message);
    assert!(!marker.exists(), "no stale consent ran the command");
    rules.grant(RuleMatch::Always, "new-chat", &recreated, None).unwrap();
    assert_eq!(disk.book().match_rule("another-chat", &recreated).unwrap(), Some(RuleMatch::Always));
    let listed = rules.list().unwrap();
    assert!(
        !listed[0].to_value().as_object().unwrap().contains_key("workspaceIdentity"),
        "private host identity is not projected into Settings or Remote views"
    );
}
