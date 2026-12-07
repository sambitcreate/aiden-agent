//! port-of: main/services/chat-fork-service.test.ts

#![allow(clippy::type_complexity, reason = "test hooks are boxed callbacks")]

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};

use aiden_chats::fork::{
    ChatForkCaller, ChatForkDeps, ChatForkError, ChatForkErrorCode, ChatForkJournal, ChatForkRequest, ChatForkService,
    ForkJournalInput, ForkSummaryRequest, WorkspaceAssignment, WorkspaceHold,
};
use aiden_chats::{AppendMeta, ChatStore, ForkSummaryUpdate, NewChat};
use aiden_json::{Object, Value, json};

use crate::support::{Scratch, id, messages, store};

fn message_id(chat: &Object, index: usize) -> String {
    messages(chat)[index].get("id").and_then(Value::as_str).unwrap().to_owned()
}

fn fixture(store: &ChatStore) -> (Object, [String; 4]) {
    let chat = store
        .create(NewChat {
            title: Some("Parser".into()),
            workspace_id: Some("workspace-fork".into()),
            ..Default::default()
        })
        .unwrap();
    let chat_id = id(&chat);
    store
        .append_message(&chat_id, &json!({ "role": "user", "content": "Why does it fail?" }), AppendMeta::default())
        .unwrap();
    store
        .append_message(&chat_id, &json!({ "role": "assistant", "content": "A missing token." }), AppendMeta::default())
        .unwrap();
    store.append_message(&chat_id, &json!({ "role": "user", "content": "Fix it." }), AppendMeta::default()).unwrap();
    let source = store
        .append_message(&chat_id, &json!({ "role": "assistant", "content": "Fixed." }), AppendMeta::default())
        .unwrap();
    let ids = [message_id(&source, 0), message_id(&source, 1), message_id(&source, 2), message_id(&source, 3)];
    (source, ids)
}

#[derive(Clone, Default)]
enum JournalOutcome {
    #[default]
    OkTrue,
    OkFalse,
    Err(String),
}

struct TestJournal {
    outcome: RefCell<JournalOutcome>,
    deleted: RefCell<Vec<String>>,
}

impl ChatForkJournal for TestJournal {
    fn fork_chat(&self, _input: &ForkJournalInput<'_>) -> Result<bool, String> {
        match &*self.outcome.borrow() {
            JournalOutcome::OkTrue => Ok(true),
            JournalOutcome::OkFalse => Ok(false),
            JournalOutcome::Err(error) => Err(error.clone()),
        }
    }

    fn delete_chat(&self, chat_id: &str) -> Result<(), String> {
        self.deleted.borrow_mut().push(chat_id.to_owned());
        Ok(())
    }
}

#[derive(Clone)]
struct WorkspaceRecord {
    folder: PathBuf,
    no_workspace: bool,
    permission: String,
}

struct WorkspaceWorld {
    root: PathBuf,
    records: RefCell<HashMap<String, WorkspaceRecord>>,
    assigned: RefCell<HashSet<String>>,
    next: Cell<usize>,
}

impl WorkspaceWorld {
    fn new(root: PathBuf, records: HashMap<String, WorkspaceRecord>) -> Rc<Self> {
        Rc::new(Self {
            root,
            records: RefCell::new(records),
            assigned: RefCell::new(HashSet::new()),
            next: Cell::new(0),
        })
    }

    fn fresh(&self) -> String {
        let next = self.next.get() + 1;
        self.next.set(next);
        let id = format!("hidden-{next}");
        let folder = self.root.join(&id);
        std::fs::create_dir_all(&folder).unwrap();
        self.records
            .borrow_mut()
            .insert(id.clone(), WorkspaceRecord { folder, no_workspace: true, permission: "none".into() });
        id
    }
}

struct World {
    store: Arc<ChatStore>,
    begin_blocked: Cell<bool>,
    blocked: RefCell<Option<String>>,
    published: RefCell<Vec<String>>,
    summaries: RefCell<Vec<String>>,
    degraded: RefCell<Vec<String>>,
    new_id: RefCell<Option<String>>,
    journal: Option<Rc<dyn ChatForkJournal>>,
    journal_required: Cell<bool>,
    supports_summaries: Cell<bool>,
    supports_continue: Cell<bool>,
    folders_missing: RefCell<HashSet<String>>,
    workspaces: Option<Rc<WorkspaceWorld>>,
}

impl Default for World {
    fn default() -> Self {
        Self {
            store: Arc::new(ChatStore::new(std::env::temp_dir(), Default::default())),
            begin_blocked: Cell::new(false),
            blocked: RefCell::new(None),
            published: RefCell::new(Vec::new()),
            summaries: RefCell::new(Vec::new()),
            degraded: RefCell::new(Vec::new()),
            new_id: RefCell::new(None),
            journal: None,
            journal_required: Cell::new(false),
            supports_summaries: Cell::new(false),
            supports_continue: Cell::new(false),
            folders_missing: RefCell::new(HashSet::new()),
            workspaces: None,
        }
    }
}

impl World {
    fn new(store: Arc<ChatStore>) -> Self {
        Self { store, ..Default::default() }
    }
}

impl ChatForkDeps for World {
    fn store(&self) -> &ChatStore {
        &self.store
    }

    fn begin_chat_copy(&self, _chat_id: &str) -> Option<Box<dyn Fn() + '_>> {
        if self.begin_blocked.get() { None } else { Some(Box::new(|| ())) }
    }

    fn workspace_exists(&self, workspace_id: &str) -> Result<bool, ChatForkError> {
        match self.workspaces.as_ref() {
            Some(world) => Ok(world.records.borrow().contains_key(workspace_id)),
            None => Ok(true),
        }
    }

    fn supports_continue(&self) -> bool {
        self.supports_continue.get()
    }

    fn prepare_workspace(&self, source_workspace_id: &str) -> Result<Option<WorkspaceAssignment>, ChatForkError> {
        let Some(world) = self.workspaces.as_ref() else { return Ok(None) };
        let no_workspace = match world.records.borrow().get(source_workspace_id) {
            Some(record) if record.no_workspace => true,
            Some(_) => {
                return Ok(Some(WorkspaceAssignment { workspace_id: source_workspace_id.to_owned(), release: None }));
            }
            None => return Ok(None),
        };
        let _ = no_workspace;
        let available = !world.assigned.borrow().contains(source_workspace_id)
            && self.store.list(Some(source_workspace_id)).unwrap().is_empty();
        let target = if available { source_workspace_id.to_owned() } else { world.fresh() };
        world.assigned.borrow_mut().insert(target.clone());
        let released = Rc::new(Cell::new(false));
        let ownership = Rc::clone(world);
        let target_id = target.clone();
        Ok(Some(WorkspaceAssignment {
            workspace_id: target,
            release: Some(Box::new(move || {
                if released.replace(true) {
                    return;
                }
                ownership.assigned.borrow_mut().remove(&target_id);
            })),
        }))
    }

    fn release_unused_workspace(&self, workspace_id: &str) -> Result<(), ChatForkError> {
        let Some(world) = self.workspaces.as_ref() else { return Ok(()) };
        if workspace_id == "default" {
            return Ok(());
        }
        let record = world.records.borrow().get(workspace_id).cloned();
        let Some(record) = record.filter(|record| record.no_workspace) else { return Ok(()) };
        if !self.store.list(Some(workspace_id)).unwrap().is_empty() {
            return Ok(());
        }
        world.records.borrow_mut().remove(workspace_id);
        drop(std::fs::remove_dir_all(&record.folder));
        Ok(())
    }

    fn workspace_folder_missing(&self, workspace_id: &str) -> Option<bool> {
        if !self.supports_continue.get() {
            return None;
        }
        if self.folders_missing.borrow().contains(workspace_id) {
            return Some(true);
        }
        let missing = match self.workspaces.as_ref().and_then(|world| world.records.borrow().get(workspace_id).cloned())
        {
            Some(record) => !record.folder.exists(),
            None => true,
        };
        Some(missing)
    }

    fn blocked_reason(&self, _chat_id: &str) -> Result<Option<String>, ChatForkError> {
        Ok(self.blocked.borrow().clone())
    }

    fn supports_summaries(&self) -> bool {
        self.supports_summaries.get()
    }

    fn start_summary(&self, chat_id: &str) {
        self.summaries.borrow_mut().push(chat_id.to_owned());
    }

    fn published(&self, chat: &Object) {
        self.published.borrow_mut().push(id(chat));
    }

    fn report_degraded(&self, error: &str) {
        self.degraded.borrow_mut().push(error.to_owned());
    }

    fn new_chat_id(&self) -> Option<String> {
        self.new_id.borrow().clone()
    }

    fn journal(&self) -> Option<&dyn ChatForkJournal> {
        self.journal.as_deref()
    }

    fn journal_required(&self) -> bool {
        self.journal_required.get()
    }
}

struct Hold {
    held: Rc<RefCell<HashSet<String>>>,
    id: String,
    aborted: Rc<Cell<bool>>,
}

impl WorkspaceHold for Hold {
    fn is_aborted(&self) -> bool {
        self.aborted.get()
    }
    fn release(&self) {
        (*self.held).borrow_mut().remove(&self.id);
    }
}

#[derive(Default)]
struct Caller {
    admitted: RefCell<Vec<String>>,
    held: Rc<RefCell<HashSet<String>>>,
    refuse: Option<String>,
    aborted: Rc<Cell<bool>>,
    assert_source: RefCell<Option<Box<dyn Fn(&Object) -> Result<(), ChatForkError>>>>,
    assert_installable: RefCell<Option<Box<dyn Fn(&Object) -> Result<(), ChatForkError>>>>,
    bot_copy: RefCell<Option<Object>>,
    bot_copies: Cell<usize>,
}

impl Caller {
    fn with_bot_copy(copy: Object) -> Self {
        Self { bot_copy: RefCell::new(Some(copy)), ..Default::default() }
    }
}

impl ChatForkCaller for Caller {
    fn admit_workspace(&self, workspace_id: &str) -> Result<Box<dyn WorkspaceHold + '_>, ChatForkError> {
        if self.refuse.as_deref() == Some(workspace_id) {
            return Err(ChatForkError::new(ChatForkErrorCode::Busy, "That workspace is being changed."));
        }
        self.admitted.borrow_mut().push(workspace_id.to_owned());
        (*self.held).borrow_mut().insert(workspace_id.to_owned());
        Ok(Box::new(Hold {
            held: Rc::clone(&self.held),
            id: workspace_id.to_owned(),
            aborted: Rc::clone(&self.aborted),
        }))
    }

    fn assert_source(&self, source: &Object) -> Result<(), ChatForkError> {
        match &*self.assert_source.borrow() {
            Some(check) => check(source),
            None => Ok(()),
        }
    }

    fn assert_installable(&self, chat: &Object) -> Result<(), ChatForkError> {
        match &*self.assert_installable.borrow() {
            Some(check) => check(chat),
            None => Ok(()),
        }
    }

    fn can_copy_bot_chat(&self) -> bool {
        self.bot_copy.borrow().is_some()
    }

    fn copy_bot_chat(&self, _source: &Object, _request: &ChatForkRequest<'_>) -> Option<Object> {
        self.bot_copies.set(self.bot_copies.get() + 1);
        self.bot_copy.borrow().clone()
    }
}

/// ts: a fork is published once and starts its summary
#[test]
fn a_fork_is_published_once_and_starts_its_summary() {
    let dir = Scratch::new("aiden-chat-fork-service-");
    let store = store(dir.path());
    let (source, ids) = fixture(&store);
    let world = World::new(Arc::clone(&store));
    world.supports_summaries.set(true);
    let forks = ChatForkService::new(&world);
    let caller = Caller::default();

    let fork = forks
        .fork(
            &ChatForkRequest {
                chat_id: &id(&source),
                fork_at: Some((&ids[1], "after")),
                summary: Some(ForkSummaryRequest::default()),
                ..Default::default()
            },
            &caller,
        )
        .unwrap();

    assert_eq!(
        messages(&fork).iter().filter_map(|m| m.get("content").and_then(Value::as_str)).collect::<Vec<_>>(),
        ["Why does it fail?", "A missing token."]
    );
    assert_eq!(
        fork.get("forkedFrom").and_then(|l| l.get("summary")).and_then(|s| s.get("state")).and_then(Value::as_str),
        Some("pending")
    );
    assert_eq!(*world.published.borrow(), [id(&fork)]);
    assert_eq!(*world.summaries.borrow(), [id(&fork)]);
}

/// ts: fork failures carry a code a remote client can act on
#[test]
fn fork_failures_carry_a_code_a_remote_client_can_act_on() {
    let dir = Scratch::new("aiden-chat-fork-service-");
    let store = store(dir.path());
    let (source, ids) = fixture(&store);
    let world = World::new(Arc::clone(&store));
    world.supports_summaries.set(true);
    let forks = ChatForkService::new(&world);
    let caller = Caller::default();
    let chat_id = id(&source);
    let fork = |fork_at: Option<(&str, &str)>, summary: Option<ForkSummaryRequest<'_>>| {
        forks.fork(&ChatForkRequest { chat_id: &chat_id, fork_at, summary, ..Default::default() }, &caller)
    };

    assert_eq!(
        forks.fork(&ChatForkRequest { chat_id: "missing-chat", ..Default::default() }, &caller).unwrap_err().code,
        ChatForkErrorCode::NotFound
    );
    let missing = "missing-message";
    assert_eq!(fork(Some((missing, "after")), None).unwrap_err().code, ChatForkErrorCode::MessageNotFound);
    // A prompt is not a settled reply, and nothing comes before the first prompt.
    assert_eq!(fork(Some((&ids[0], "after")), None).unwrap_err().code, ChatForkErrorCode::Ineligible);
    assert_eq!(fork(Some((&ids[0], "before")), None).unwrap_err().code, ChatForkErrorCode::Ineligible);
    // Nothing follows the last reply, so there is nothing to summarize.
    assert_eq!(
        fork(Some((&ids[3], "after")), Some(ForkSummaryRequest::default())).unwrap_err().code,
        ChatForkErrorCode::Ineligible
    );
    assert_eq!(store.list(None).unwrap().len(), 1);
}

/// ts: a summary needs a host that can summarize
#[test]
fn a_summary_needs_a_host_that_can_summarize() {
    let dir = Scratch::new("aiden-chat-fork-service-");
    let store = store(dir.path());
    let (source, ids) = fixture(&store);
    let world = World::new(Arc::clone(&store));
    let forks = ChatForkService::new(&world);
    let error = forks
        .fork(
            &ChatForkRequest {
                chat_id: &id(&source),
                fork_at: Some((&ids[1], "after")),
                summary: Some(ForkSummaryRequest::default()),
                ..Default::default()
            },
            &Caller::default(),
        )
        .unwrap_err();
    assert_eq!(error.code, ChatForkErrorCode::Unavailable);
}

/// ts: only one copy runs at a time and a busy source is refused
#[test]
fn only_one_copy_runs_at_a_time_and_a_busy_source_is_refused() {
    let dir = Scratch::new("aiden-chat-fork-service-");
    let store = store(dir.path());
    let (source, _ids) = fixture(&store);
    let busy_world = World::new(Arc::clone(&store));
    busy_world.begin_blocked.set(true);
    let busy = ChatForkService::new(&busy_world);
    let error =
        busy.fork(&ChatForkRequest { chat_id: &id(&source), ..Default::default() }, &Caller::default()).unwrap_err();
    assert_eq!(error.code, ChatForkErrorCode::Busy);

    // A first copy held inside workspace admission keeps the service busy, and finishing it
    // frees the service for the next copy.
    struct Gate {
        state: Mutex<(bool, bool)>,
        cv: Condvar,
    }
    struct GatedDeps {
        store: Arc<ChatStore>,
        gate: Arc<Gate>,
    }
    impl ChatForkDeps for GatedDeps {
        fn store(&self) -> &ChatStore {
            &self.store
        }
        fn begin_chat_copy(&self, _chat_id: &str) -> Option<Box<dyn Fn() + '_>> {
            Some(Box::new(|| ()))
        }
        fn workspace_exists(&self, _workspace_id: &str) -> Result<bool, ChatForkError> {
            let mut state = self.gate.state.lock().unwrap();
            state.0 = true;
            self.gate.cv.notify_all();
            while !state.1 {
                state = self.gate.cv.wait(state).unwrap();
            }
            Ok(true)
        }
    }
    let gate = Arc::new(Gate { state: Mutex::new((false, false)), cv: Condvar::new() });
    let gated = GatedDeps { store: Arc::clone(&store), gate: Arc::clone(&gate) };
    let forks = ChatForkService::new(&gated);
    let source_id = id(&source);
    std::thread::scope(|scope| {
        let first = scope
            .spawn(|| forks.fork(&ChatForkRequest { chat_id: &source_id, ..Default::default() }, &Caller::default()));
        let mut state = gate.state.lock().unwrap();
        while !state.0 {
            state = gate.cv.wait(state).unwrap();
        }
        drop(state);
        let error =
            forks.fork(&ChatForkRequest { chat_id: &source_id, ..Default::default() }, &Caller::default()).unwrap_err();
        assert_eq!(error.code, ChatForkErrorCode::Busy);
        let mut state = gate.state.lock().unwrap();
        state.1 = true;
        gate.cv.notify_all();
        drop(state);
        first.join().unwrap().unwrap();
    });
    forks.fork(&ChatForkRequest { chat_id: &source_id, ..Default::default() }, &Caller::default()).unwrap();
}

/// ts: a chat with unrecovered artifacts is not copied until they are resolved
#[test]
fn a_chat_with_unrecovered_artifacts_is_not_copied_until_they_are_resolved() {
    let dir = Scratch::new("aiden-chat-fork-service-");
    let store = store(dir.path());
    let (source, _ids) = fixture(&store);
    let world = World::new(Arc::clone(&store));
    *world.blocked.borrow_mut() = Some("Recover the visual artifact first.".into());
    let forks = ChatForkService::new(&world);
    let caller = Caller::default();

    let error = forks.fork(&ChatForkRequest { chat_id: &id(&source), ..Default::default() }, &caller).unwrap_err();
    assert_eq!(error.code, ChatForkErrorCode::Unavailable);
    assert_eq!(error.message, "Recover the visual artifact first.");
    assert_eq!(store.list(None).unwrap().len(), 1);

    *world.blocked.borrow_mut() = None;
    forks.fork(&ChatForkRequest { chat_id: &id(&source), ..Default::default() }, &caller).unwrap();
    assert_eq!(store.list(None).unwrap().len(), 2);
}

/// ts: a source that changed since the caller saw it is not forked
#[test]
fn a_source_that_changed_since_the_caller_saw_it_is_not_forked() {
    let dir = Scratch::new("aiden-chat-fork-service-");
    let store = store(dir.path());
    let (source, ids) = fixture(&store);
    let world = World::new(Arc::clone(&store));
    let forks = ChatForkService::new(&world);
    let checks = Cell::new(0);
    let caller = Caller {
        assert_source: RefCell::new(Some(Box::new(move |_source| {
            checks.set(checks.get() + 1);
            // The pre-check passes; the source changes before the store locks it.
            if checks.get() > 1 { Err(ChatForkError::new(ChatForkErrorCode::Unavailable, "stale")) } else { Ok(()) }
        }))),
        ..Default::default()
    };
    let error = forks
        .fork(
            &ChatForkRequest { chat_id: &id(&source), fork_at: Some((&ids[1], "after")), ..Default::default() },
            &caller,
        )
        .unwrap_err();
    assert!(error.message.contains("stale"));
    assert_eq!(store.list(None).unwrap().len(), 1);
}

/// ts: a workspace change aborts the fork and discards its prepared journal
#[test]
fn a_workspace_change_aborts_the_fork_and_discards_its_prepared_journal() {
    let dir = Scratch::new("aiden-chat-fork-service-");
    let store = store(dir.path());
    let (source, ids) = fixture(&store);
    let mut world = World::new(Arc::clone(&store));
    world.new_id = RefCell::new(Some("fork-target".into()));
    let aborted = Rc::new(Cell::new(false));
    // The journal preparation marks the workspace as changed.
    let journal = Rc::new(MarkingJournal { aborted: Rc::clone(&aborted), deleted: RefCell::new(Vec::new()) });
    world.journal = Some(journal.clone());
    let forks = ChatForkService::new(&world);
    let caller = Caller { aborted: Rc::clone(&aborted), ..Default::default() };

    let error = forks
        .fork(
            &ChatForkRequest { chat_id: &id(&source), fork_at: Some((&ids[1], "after")), ..Default::default() },
            &caller,
        )
        .unwrap_err();
    assert_eq!(error.code, ChatForkErrorCode::Busy);
    assert_eq!(*journal.deleted.borrow(), ["fork-target"]);
    assert_eq!(store.get("fork-target").unwrap(), None);
}

struct MarkingJournal {
    aborted: Rc<Cell<bool>>,
    deleted: RefCell<Vec<String>>,
}

impl ChatForkJournal for MarkingJournal {
    fn fork_chat(&self, _input: &ForkJournalInput<'_>) -> Result<bool, String> {
        self.aborted.set(true);
        Ok(true)
    }
    fn delete_chat(&self, chat_id: &str) -> Result<(), String> {
        self.deleted.borrow_mut().push(chat_id.to_owned());
        Ok(())
    }
}

/// ts: a journal that cannot be carried degrades the fork instead of failing it
#[test]
fn a_journal_that_cannot_be_carried_degrades_the_fork_instead_of_failing_it() {
    let dir = Scratch::new("aiden-chat-fork-service-");
    let store = store(dir.path());
    let (source, ids) = fixture(&store);
    let mut world = World::new(Arc::clone(&store));
    world.journal = Some(Rc::new(TestJournal {
        outcome: RefCell::new(JournalOutcome::Err("journal unavailable".into())),
        deleted: RefCell::new(Vec::new()),
    }));
    let forks = ChatForkService::new(&world);
    let fork = forks
        .fork(
            &ChatForkRequest { chat_id: &id(&source), fork_at: Some((&ids[2], "before")), ..Default::default() },
            &Caller::default(),
        )
        .unwrap();

    assert_eq!(
        messages(&fork).iter().filter_map(|m| m.get("content").and_then(Value::as_str)).collect::<Vec<_>>(),
        ["Why does it fail?", "A missing token."]
    );
    assert_eq!(*world.degraded.borrow(), ["journal unavailable"]);
}

/// ts: Bot chats fork only through a caller that can copy them
#[test]
fn bot_chats_fork_only_through_a_caller_that_can_copy_them() {
    let dir = Scratch::new("aiden-chat-fork-service-");
    let store = store(dir.path());
    let bot = store
        .create(NewChat {
            title: Some("Bot".into()),
            workspace_id: Some("workspace-fork".into()),
            bot_id: Some("bot-one".into()),
            ..Default::default()
        })
        .unwrap();
    let bot_id = id(&bot);
    store.append_message(&bot_id, &json!({ "role": "user", "content": "Hello" }), AppendMeta::default()).unwrap();
    let world = World::new(Arc::clone(&store));
    let forks = ChatForkService::new(&world);
    assert_eq!(
        forks.fork(&ChatForkRequest { chat_id: &bot_id, ..Default::default() }, &Caller::default()).unwrap_err().code,
        ChatForkErrorCode::NotFound
    );

    let mut copy = bot.clone();
    copy.insert("id", "bot-copy".into());
    let caller = Caller::with_bot_copy(copy);
    let copied = forks.fork(&ChatForkRequest { chat_id: &bot_id, ..Default::default() }, &caller).unwrap();
    assert_eq!(id(&copied), "bot-copy");
    assert_eq!(*world.published.borrow(), ["bot-copy"]);
}

/// ts: a host whose turns read only the journal refuses a fork it cannot journal
#[test]
fn a_host_whose_turns_read_only_the_journal_refuses_a_fork_it_cannot_journal() {
    let dir = Scratch::new("aiden-chat-fork-service-");
    let store = store(dir.path());
    let (source, ids) = fixture(&store);
    let mut world = World::new(Arc::clone(&store));
    world.new_id = RefCell::new(Some("fork-target".into()));
    world.journal_required.set(true);
    let journal = Rc::new(TestJournal {
        outcome: RefCell::new(JournalOutcome::Err("rename failed".into())),
        deleted: RefCell::new(Vec::new()),
    });
    world.journal = Some(journal.clone());
    let forks = ChatForkService::new(&world);
    let caller = Caller::default();
    let fork = |summary: bool| {
        let _ = summary;
        forks.fork(
            &ChatForkRequest { chat_id: &id(&source), fork_at: Some((&ids[2], "before")), ..Default::default() },
            &caller,
        )
    };

    assert_eq!(fork(true).unwrap_err().code, ChatForkErrorCode::Unavailable);
    // A partly written journal is discarded with the fork it was for.
    assert_eq!(*journal.deleted.borrow(), ["fork-target"]);
    journal.outcome.replace(JournalOutcome::OkFalse);
    assert_eq!(fork(true).unwrap_err().code, ChatForkErrorCode::Unavailable);
    assert_eq!(store.list(None).unwrap().iter().map(id).collect::<Vec<_>>(), [id(&source)]);
    assert!(world.degraded.borrow().is_empty());

    journal.outcome.replace(JournalOutcome::OkTrue);
    let forked = fork(true).unwrap();
    assert_eq!(
        messages(&forked).iter().filter_map(|m| m.get("content").and_then(Value::as_str)).collect::<Vec<_>>(),
        ["Why does it fail?", "A missing token."]
    );
}

/// ts: a caller can refuse the copy before it is installed
#[test]
fn a_caller_can_refuse_the_copy_before_it_is_installed() {
    let dir = Scratch::new("aiden-chat-fork-service-");
    let store = store(dir.path());
    let (source, ids) = fixture(&store);
    let world = World::new(Arc::clone(&store));
    world.supports_summaries.set(true);
    let forks = ChatForkService::new(&world);
    let caller = Caller {
        assert_installable: RefCell::new(Some(Box::new(|chat| {
            assert_eq!(
                messages(chat).iter().filter_map(|m| m.get("content").and_then(Value::as_str)).collect::<Vec<_>>(),
                ["Why does it fail?", "A missing token."]
            );
            Err(ChatForkError::new(ChatForkErrorCode::Ineligible, "too large to send"))
        }))),
        ..Default::default()
    };
    let error = forks
        .fork(
            &ChatForkRequest {
                chat_id: &id(&source),
                fork_at: Some((&ids[1], "after")),
                summary: Some(ForkSummaryRequest::default()),
                ..Default::default()
            },
            &caller,
        )
        .unwrap_err();
    assert_eq!(error.message, "too large to send");
    assert_eq!(store.list(None).unwrap().len(), 1);
    assert!(world.summaries.borrow().is_empty());
}

/// ts: feature-owned chats are ineligible for copy and fork
#[test]
fn feature_owned_chats_are_ineligible_for_copy_and_fork() {
    let dir = Scratch::new("aiden-chat-fork-owned-");
    let store = store(dir.path());
    let owned = store
        .create(NewChat {
            owner: Some(json!({ "kind": "design-project", "projectId": "project-1" })),
            ..Default::default()
        })
        .unwrap();
    let owned_id = id(&owned);
    store
        .append_message(&owned_id, &json!({ "role": "user", "content": "A pricing page" }), AppendMeta::default())
        .unwrap();
    let reply = store
        .append_message(&owned_id, &json!({ "role": "assistant", "content": "Here it is." }), AppendMeta::default())
        .unwrap();
    let world = World::new(Arc::clone(&store));
    let forks = ChatForkService::new(&world);
    let caller = Caller::default();
    // A pending artifact block must not mask the ownership refusal as "unavailable".
    *world.blocked.borrow_mut() = Some("Recover the visual artifact first.".into());

    assert_eq!(
        forks.fork(&ChatForkRequest { chat_id: &owned_id, ..Default::default() }, &caller).unwrap_err().code,
        ChatForkErrorCode::Ineligible
    );
    assert_eq!(
        forks
            .fork(
                &ChatForkRequest {
                    chat_id: &owned_id,
                    fork_at: Some((&message_id(&reply, 1), "after")),
                    ..Default::default()
                },
                &caller,
            )
            .unwrap_err()
            .code,
        ChatForkErrorCode::Ineligible
    );
    // Refused before any workspace admission.
    assert!(caller.admitted.borrow().is_empty());
    assert!(world.published.borrow().is_empty());
    assert_eq!(store.list(None).unwrap().len(), 1);
}

fn private_workspaces(dir: &Scratch, store: &Arc<ChatStore>, hidden: bool) -> (Rc<WorkspaceWorld>, PathBuf) {
    let root = dir.join("private-fork");
    std::fs::create_dir_all(&root).unwrap();
    let original = root.join("original");
    std::fs::create_dir_all(&original).unwrap();
    std::fs::write(original.join("private.txt"), "source-only content").unwrap();
    let mut records = HashMap::new();
    records.insert(
        "workspace-fork".to_owned(),
        WorkspaceRecord { folder: original.clone(), no_workspace: hidden, permission: "none".into() },
    );
    let world = WorkspaceWorld::new(root, records);
    let _ = store;
    (world, original)
}

/// ts: No workspace copy and populated forks isolate files and access, without changing the source
#[test]
fn no_workspace_copy_and_populated_forks_isolate_files_and_access_without_changing_the_source() {
    let dir = Scratch::new("aiden-private-fork-");
    let store = store(dir.path());
    let (source, ids) = fixture(&store);
    let (workspaces, original) = private_workspaces(&dir, &store, true);
    let mut world = World::new(Arc::clone(&store));
    world.workspaces = Some(Rc::clone(&workspaces));
    let forks = ChatForkService::new(&world);
    let caller = Caller::default();
    let chat_id = id(&source);
    let copies = [
        forks.fork(&ChatForkRequest { chat_id: &chat_id, ..Default::default() }, &caller).unwrap(),
        forks
            .fork(
                &ChatForkRequest { chat_id: &chat_id, fork_at: Some((&ids[1], "after")), ..Default::default() },
                &caller,
            )
            .unwrap(),
        forks
            .fork(
                &ChatForkRequest { chat_id: &chat_id, fork_at: Some((&ids[2], "before")), ..Default::default() },
                &caller,
            )
            .unwrap(),
    ];
    let workspace_ids: HashSet<String> = std::iter::once("workspace-fork".to_owned())
        .chain(copies.iter().map(|copy| copy.get("workspaceId").and_then(Value::as_str).unwrap().to_owned()))
        .collect();
    assert_eq!(workspace_ids.len(), 4);
    for copy in &copies {
        let workspace_id = copy.get("workspaceId").and_then(Value::as_str).unwrap();
        let record = workspaces.records.borrow().get(workspace_id).unwrap().clone();
        assert!(record.no_workspace);
        assert_ne!(record.folder, original);
        assert_eq!(std::fs::read_dir(&record.folder).unwrap().count(), 0);
        workspaces.records.borrow_mut().get_mut(workspace_id).unwrap().permission = "full".into();
        std::fs::write(record.folder.join("fork.txt"), "fork only").unwrap();
    }
    assert_eq!(workspaces.records.borrow().get("workspace-fork").unwrap().permission, "none");
    assert_eq!(std::fs::read_dir(&original).unwrap().count(), 1);
    assert_eq!(messages(&store.get(&chat_id).unwrap().unwrap()).len(), 4);
}

/// ts: named-workspace forks retain their folder and access
#[test]
fn named_workspace_forks_retain_their_folder_and_access() {
    let dir = Scratch::new("aiden-private-fork-");
    let store = store(dir.path());
    let (source, ids) = fixture(&store);
    let (workspaces, _original) = private_workspaces(&dir, &store, false);
    let mut world = World::new(Arc::clone(&store));
    world.workspaces = Some(Rc::clone(&workspaces));
    let forks = ChatForkService::new(&world);
    let copied = forks
        .fork(
            &ChatForkRequest { chat_id: &id(&source), fork_at: Some((&ids[1], "after")), ..Default::default() },
            &Caller::default(),
        )
        .unwrap();
    assert_eq!(copied.get("workspaceId").and_then(Value::as_str), source.get("workspaceId").and_then(Value::as_str));
    assert_eq!(workspaces.records.borrow().len(), 1);
    assert_eq!(workspaces.records.borrow().get("workspace-fork").unwrap().permission, "none");
}

/// ts: a refused private fork releases its unused folder, but a committed one survives cleanup
#[test]
fn a_refused_private_fork_releases_its_unused_folder_but_a_committed_one_survives_cleanup() {
    let dir = Scratch::new("aiden-private-fork-");
    let store = store(dir.path());
    let (source, _ids) = fixture(&store);
    let (workspaces, _original) = private_workspaces(&dir, &store, true);
    let mut world = World::new(Arc::clone(&store));
    world.workspaces = Some(Rc::clone(&workspaces));
    let forks = ChatForkService::new(&world);
    let refusing = Caller {
        assert_installable: RefCell::new(Some(Box::new(|_chat| {
            Err(ChatForkError::new(ChatForkErrorCode::Ineligible, "owner revoked"))
        }))),
        ..Default::default()
    };
    let chat_id = id(&source);
    let error = forks.fork(&ChatForkRequest { chat_id: &chat_id, ..Default::default() }, &refusing).unwrap_err();
    assert!(error.message.contains("owner revoked"));
    assert_eq!(workspaces.records.borrow().len(), 1);
    let copy = forks.fork(&ChatForkRequest { chat_id: &chat_id, ..Default::default() }, &Caller::default()).unwrap();
    let copy_workspace = copy.get("workspaceId").and_then(Value::as_str).unwrap().to_owned();
    world.release_unused_workspace(&copy_workspace).unwrap();
    assert!(workspaces.records.borrow().contains_key(&copy_workspace));
}

fn missing_folder_workspaces(dir: &Scratch, store: &Arc<ChatStore>) -> (Rc<WorkspaceWorld>, PathBuf, PathBuf) {
    let (world, original) = private_workspaces(dir, store, false);
    world.records.borrow_mut().get_mut("workspace-fork").unwrap().permission = "ask".into();
    let elsewhere = world.root.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    world.records.borrow_mut().insert(
        "elsewhere".to_owned(),
        WorkspaceRecord { folder: elsewhere, no_workspace: false, permission: "ask".into() },
    );
    let home = world.root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    world
        .records
        .borrow_mut()
        .insert("default".to_owned(), WorkspaceRecord { folder: home, no_workspace: true, permission: "ask".into() });
    let moved = original.with_file_name("original-moved");
    std::fs::rename(&original, &moved).unwrap();
    (world, original, moved)
}

/// ts: a chat whose folder is gone continues in another workspace with its history, and the original is untouched
#[test]
fn a_chat_whose_folder_is_gone_continues_in_another_workspace_with_its_history_and_the_original_is_untouched() {
    let dir = Scratch::new("aiden-private-fork-");
    let store = store(dir.path());
    let (source, ids) = fixture(&store);
    let (workspaces, _original, moved) = missing_folder_workspaces(&dir, &store);
    let mut world = World::new(Arc::clone(&store));
    world.workspaces = Some(Rc::clone(&workspaces));
    world.supports_continue.set(true);
    let forks = ChatForkService::new(&world);
    let caller = Caller::default();
    let chat_id = id(&source);
    let continued = forks
        .fork(&ChatForkRequest { chat_id: &chat_id, continue_in: Some("elsewhere"), ..Default::default() }, &caller)
        .unwrap();

    assert_eq!(continued.get("workspaceId").and_then(Value::as_str), Some("elsewhere"));
    assert_ne!(id(&continued), chat_id);
    assert_eq!(
        messages(&continued).iter().filter_map(|m| m.get("content").and_then(Value::as_str)).collect::<Vec<_>>(),
        ["Why does it fail?", "A missing token.", "Fix it.", "Fixed."]
    );
    assert_eq!(
        continued.get("forkedFrom").and_then(|l| l.get("chatId")).and_then(Value::as_str),
        Some(chat_id.as_str())
    );
    assert_eq!(
        continued.get("forkedFrom").and_then(|l| l.get("messageId")).and_then(Value::as_str),
        Some(ids[3].as_str())
    );
    // Both workspaces are held still while the copy is made.
    let mut admitted = caller.admitted.borrow().clone();
    admitted.sort();
    assert_eq!(admitted, ["elsewhere", "workspace-fork"]);

    let original = store.get(&chat_id).unwrap().unwrap();
    assert_eq!(original.get("workspaceId").and_then(Value::as_str), Some("workspace-fork"));
    assert_eq!(
        messages(&original).iter().filter_map(|m| m.get("id").and_then(Value::as_str)).collect::<Vec<_>>(),
        messages(&source).iter().filter_map(|m| m.get("id").and_then(Value::as_str)).collect::<Vec<_>>()
    );
    assert_eq!(original.get("forkedFrom"), None);
    // Nothing in the moved folder was touched or copied.
    assert_eq!(std::fs::read_dir(&moved).unwrap().count(), 1);
}

/// ts: a destination workspace that refuses its hold releases the source workspace's hold
#[test]
fn a_destination_workspace_that_refuses_its_hold_releases_the_source_workspaces_hold() {
    let dir = Scratch::new("aiden-private-fork-");
    let store = store(dir.path());
    let (source, _ids) = fixture(&store);
    let (workspaces, _original, _moved) = missing_folder_workspaces(&dir, &store);
    let mut world = World::new(Arc::clone(&store));
    world.workspaces = Some(Rc::clone(&workspaces));
    world.supports_continue.set(true);
    let forks = ChatForkService::new(&world);
    let chat_id = id(&source);

    let refusing = Caller { refuse: Some("elsewhere".into()), ..Default::default() };
    let error = forks
        .fork(&ChatForkRequest { chat_id: &chat_id, continue_in: Some("elsewhere"), ..Default::default() }, &refusing)
        .unwrap_err();
    assert_eq!(error.code, ChatForkErrorCode::Busy);
    assert!(refusing.held.borrow().is_empty());
    assert_eq!(store.list(None).unwrap().iter().map(id).collect::<Vec<_>>(), std::slice::from_ref(&chat_id));
    // Nothing is left held, so the next attempt goes through.
    let caller = Caller::default();
    let continued = forks
        .fork(&ChatForkRequest { chat_id: &chat_id, continue_in: Some("elsewhere"), ..Default::default() }, &caller)
        .unwrap();
    assert_eq!(continued.get("workspaceId").and_then(Value::as_str), Some("elsewhere"));
    assert!(caller.held.borrow().is_empty());
}

/// ts: No workspace as the destination uses its home, then a fresh hidden folder once the home is taken
#[test]
fn no_workspace_as_the_destination_uses_its_home_then_a_fresh_hidden_folder_once_the_home_is_taken() {
    let dir = Scratch::new("aiden-private-fork-");
    let store = store(dir.path());
    let (source, _ids) = fixture(&store);
    let (workspaces, _original, _moved) = missing_folder_workspaces(&dir, &store);
    let mut world = World::new(Arc::clone(&store));
    world.workspaces = Some(Rc::clone(&workspaces));
    world.supports_continue.set(true);
    let forks = ChatForkService::new(&world);
    let caller = Caller::default();
    let chat_id = id(&source);
    let first = forks
        .fork(&ChatForkRequest { chat_id: &chat_id, continue_in: Some("default"), ..Default::default() }, &caller)
        .unwrap();
    assert_eq!(first.get("workspaceId").and_then(Value::as_str), Some("default"));
    let second = forks
        .fork(&ChatForkRequest { chat_id: &chat_id, continue_in: Some("default"), ..Default::default() }, &caller)
        .unwrap();
    let second_workspace = second.get("workspaceId").and_then(Value::as_str).unwrap();
    assert_ne!(second_workspace, "default");
    let record = workspaces.records.borrow().get(second_workspace).unwrap().clone();
    assert!(record.no_workspace);
    assert_eq!(std::fs::read_dir(&record.folder).unwrap().count(), 0);
    assert_eq!(messages(&second).len(), 4);
}

/// ts: continuing is only for a chat whose folder is gone, into a usable workspace, with the whole conversation
#[test]
fn continuing_is_only_for_a_chat_whose_folder_is_gone_into_a_usable_workspace_with_the_whole_conversation() {
    let dir = Scratch::new("aiden-private-fork-");
    let store = store(dir.path());
    let (source, ids) = fixture(&store);
    let (workspaces, original, moved) = missing_folder_workspaces(&dir, &store);
    let mut world = World::new(Arc::clone(&store));
    world.workspaces = Some(Rc::clone(&workspaces));
    world.supports_continue.set(true);
    let forks = ChatForkService::new(&world);
    let caller = Caller::default();
    let chat_id = id(&source);
    let continue_in = |workspace: &str| {
        forks.fork(&ChatForkRequest { chat_id: &chat_id, continue_in: Some(workspace), ..Default::default() }, &caller)
    };

    assert_eq!(continue_in("workspace-fork").unwrap_err().code, ChatForkErrorCode::Ineligible);
    assert_eq!(continue_in("assistant").unwrap_err().code, ChatForkErrorCode::Ineligible);
    assert_eq!(continue_in("removed-workspace").unwrap_err().code, ChatForkErrorCode::NotFound);
    let elsewhere = workspaces.records.borrow().get("elsewhere").unwrap().clone();
    world.folders_missing.borrow_mut().insert("elsewhere".into());
    assert_eq!(continue_in("elsewhere").unwrap_err().code, ChatForkErrorCode::FolderMissing);
    world.folders_missing.borrow_mut().remove("elsewhere");
    assert_eq!(
        forks
            .fork(
                &ChatForkRequest {
                    chat_id: &chat_id,
                    continue_in: Some("elsewhere"),
                    fork_at: Some((&ids[1], "after")),
                    ..Default::default()
                },
                &caller,
            )
            .unwrap_err()
            .code,
        ChatForkErrorCode::Ineligible
    );
    assert_eq!(
        forks
            .fork(
                &ChatForkRequest {
                    chat_id: &chat_id,
                    continue_in: Some("elsewhere"),
                    summary: Some(ForkSummaryRequest::default()),
                    ..Default::default()
                },
                &caller,
            )
            .unwrap_err()
            .code,
        ChatForkErrorCode::Ineligible
    );
    // Once the folder is back the chat keeps working where it is.
    std::fs::rename(&moved, &original).unwrap();
    assert_eq!(continue_in("elsewhere").unwrap_err().code, ChatForkErrorCode::Ineligible);
    assert_eq!(store.list(None).unwrap().iter().map(id).collect::<Vec<_>>(), [chat_id]);
    let _ = elsewhere;
}

/// ts: a chat with no reply yet, or a Bot chat, is not continued elsewhere
#[test]
fn a_chat_with_no_reply_yet_or_a_bot_chat_is_not_continued_elsewhere() {
    let dir = Scratch::new("aiden-private-fork-");
    let store = store(dir.path());
    let (_source, _ids) = fixture(&store);
    let (workspaces, _original, _moved) = missing_folder_workspaces(&dir, &store);
    let mut world = World::new(Arc::clone(&store));
    world.workspaces = Some(Rc::clone(&workspaces));
    world.supports_continue.set(true);
    let forks = ChatForkService::new(&world);
    let caller = Caller::default();
    let fresh = store
        .create(NewChat {
            title: Some("Fresh".into()),
            workspace_id: Some("workspace-fork".into()),
            ..Default::default()
        })
        .unwrap();
    let fresh_id = id(&fresh);
    store.append_message(&fresh_id, &json!({ "role": "user", "content": "Hello?" }), AppendMeta::default()).unwrap();
    assert_eq!(
        forks
            .fork(
                &ChatForkRequest { chat_id: &fresh_id, continue_in: Some("elsewhere"), ..Default::default() },
                &caller
            )
            .unwrap_err()
            .code,
        ChatForkErrorCode::Ineligible
    );

    let bot = store
        .create(NewChat {
            title: Some("Bot".into()),
            workspace_id: Some("workspace-fork".into()),
            bot_id: Some("bot-one".into()),
            ..Default::default()
        })
        .unwrap();
    let bot_id = id(&bot);
    store.append_message(&bot_id, &json!({ "role": "user", "content": "Hello" }), AppendMeta::default()).unwrap();
    store.append_message(&bot_id, &json!({ "role": "assistant", "content": "Hi." }), AppendMeta::default()).unwrap();
    let because = Caller::default();
    assert_eq!(
        forks
            .fork(&ChatForkRequest { chat_id: &bot_id, continue_in: Some("elsewhere"), ..Default::default() }, &because)
            .unwrap_err()
            .code,
        ChatForkErrorCode::Ineligible
    );
    assert_eq!(because.bot_copies.get(), 0);
    assert_eq!(store.list(None).unwrap().len(), 3);
}

/// ts: a host that cannot check folders refuses to continue
#[test]
fn a_host_that_cannot_check_folders_refuses_to_continue() {
    let dir = Scratch::new("aiden-chat-fork-service-");
    let store = store(dir.path());
    let (source, _ids) = fixture(&store);
    let world = World::new(Arc::clone(&store));
    let forks = ChatForkService::new(&world);
    assert!(!forks.supports_continue());
    assert_eq!(
        forks
            .fork(
                &ChatForkRequest { chat_id: &id(&source), continue_in: Some("elsewhere"), ..Default::default() },
                &Caller::default(),
            )
            .unwrap_err()
            .code,
        ChatForkErrorCode::Unavailable
    );
}

// Keep the summary-settling helpers reachable for the fork-summary row's shared store fixtures.
#[allow(dead_code, reason = "shared fixture used by the fork summary port")]
fn settle_summary(store: &ChatStore, chat_id: &str, state: &str) {
    store
        .update_fork_summary(chat_id, &|summary, _chat| {
            let Some(mut summary) = summary.cloned() else { return ForkSummaryUpdate::Refuse };
            if let Some(object) = summary.as_object_mut() {
                object.insert("state", state.into());
            }
            ForkSummaryUpdate::Set(summary)
        })
        .unwrap();
}
