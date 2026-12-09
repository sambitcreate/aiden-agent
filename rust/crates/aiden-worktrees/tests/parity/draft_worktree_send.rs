//! port-of: renderer/lib/draft-worktree-send.test.ts
//!
//! The TS suite sends through the real `chatsApi` wrappers over a fake main process. Here the
//! [`Main`] harness plays that fake: it answers each `createInWorktree` / `createInCheckout` step of
//! the [`WorktreeSends`] machine from a queue of replies (immediate, deferred until the test
//! finishes it, an IPC rejection, or progress emitted before the answer), and records what was sent.
//!
//! Not ported here: `seedDraftWorktreeFromGitInfo seeds baseRef on frame 0 and respects
//! unborn/detached/remote flags` exercises `renderer/lib/chat-draft-git-memory.ts` and
//! `createChatDraft`, whose Rust home is the chat-draft memory in `aiden-shell-core`, not this
//! module.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use aiden_worktrees::draft_send::{
    ContinuedWorktreeTurn, RunWorktreeSendError, WorktreeCreateResult, WorktreeFirstSendOutcome, WorktreeSendDecision,
    WorktreeSendId, WorktreeSendMessage, WorktreeSendStep, WorktreeSendView, WorktreeSends,
};
use aiden_worktrees::first_message::{
    FirstMessageWorktreeBaseSource, FirstMessageWorktreeInfo, FirstMessageWorktreeProgress, FirstMessageWorktreeRequest,
};
use aiden_worktrees::first_message_commit::{ExistingWorktree, WorktreeCommitError};

const DRAFT_ID: &str = "6f1c2a3b-4d5e-4f60-8a7b-9c0d1e2f3a4b";
const OTHER_DRAFT: &str = "7a2b3c4d-5e6f-4a70-8b8c-9d0e1f2a3b4c";
const MESSAGE: &str = "Fix the login bug";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Chat {
    id: String,
    workspace_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Workspace {
    id: String,
    name: String,
    folder_path: String,
}

type Outcome = WorktreeFirstSendOutcome<Chat, Workspace>;
type Step = WorktreeSendStep<Chat, Workspace>;

fn request(draft_id: &str) -> FirstMessageWorktreeRequest {
    FirstMessageWorktreeRequest {
        source_workspace_id: "ws-repo".to_owned(),
        base_ref: "main".to_owned(),
        from_origin: true,
        branch_name: None,
        idempotency_key: draft_id.to_owned(),
    }
}

fn saved_chat(workspace_id: &str) -> Chat {
    Chat { id: DRAFT_ID.to_owned(), workspace_id: workspace_id.to_owned() }
}

fn worktree_info(reused: bool) -> FirstMessageWorktreeInfo {
    FirstMessageWorktreeInfo {
        workspace_id: "ws-worktree".to_owned(),
        branch: "aiden/fix-the-login-bug".to_owned(),
        base_ref: "main".to_owned(),
        start_point: "origin/main".to_owned(),
        base_commit: "a".repeat(40),
        base_source: FirstMessageWorktreeBaseSource::Fetched,
        reused,
    }
}

fn created(workspace: Option<Workspace>, reused: bool) -> Reply {
    Reply::Worktree(Ok(WorktreeCreateResult::Created {
        chat: saved_chat("ws-worktree"),
        worktree: worktree_info(reused),
        workspace,
    }))
}

fn failed(reason: &str, detail: Option<&str>) -> Reply {
    Reply::Worktree(Ok(WorktreeCreateResult::Failed(WorktreeCommitError::Failed {
        reason: reason.to_owned(),
        detail: detail.map(str::to_owned),
    })))
}

fn settings_changed(reason: &str, branch: &str, base_ref: &str) -> Reply {
    Reply::Worktree(Ok(WorktreeCreateResult::Failed(WorktreeCommitError::SettingsChanged {
        reason: reason.to_owned(),
        worktree: ExistingWorktree {
            workspace_id: "ws-worktree".to_owned(),
            branch: branch.to_owned(),
            base_ref: base_ref.to_owned(),
            from_origin: false,
            branch_name: None,
        },
    })))
}

fn progress(
    draft_id: &str,
    phase: &str,
    branch: Option<&str>,
    start_point: Option<&str>,
) -> FirstMessageWorktreeProgress {
    FirstMessageWorktreeProgress {
        draft_id: draft_id.to_owned(),
        phase: phase.to_owned(),
        branch: branch.map(str::to_owned),
        start_point: start_point.map(str::to_owned),
    }
}

/// What the fake `chats:createWithFirstMessage` answers next.
enum Reply {
    /// The worktree send's answer (`Err` is a thrown IPC error).
    Worktree(Result<WorktreeCreateResult<Chat, Workspace>, String>),
    /// The plain first-message send's answer.
    Checkout(Chat),
    /// A promise the test resolves later.
    Deferred,
    /// Main emits progress while handling the call, then answers.
    EmitThen(FirstMessageWorktreeProgress, Box<Reply>),
}

/// One `chats:createWithFirstMessage` call: its `worktree` field and message text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Sent {
    worktree: Option<FirstMessageWorktreeRequest>,
    content: String,
}

struct Main {
    sends: WorktreeSends,
    replies: VecDeque<Reply>,
    sent: Vec<Sent>,
    results: BTreeMap<WorktreeSendId, Result<Outcome, RunWorktreeSendError>>,
}

impl Main {
    fn new() -> Self {
        Self { sends: WorktreeSends::default(), replies: VecDeque::new(), sent: Vec::new(), results: BTreeMap::new() }
    }

    fn start_with(
        &mut self,
        draft_id: &str,
        message: WorktreeSendMessage,
        views: Option<Rc<RefCell<Vec<WorktreeSendView>>>>,
    ) -> WorktreeSendId {
        let on_view = views.map(|views| {
            Box::new(move |view: &WorktreeSendView| views.borrow_mut().push(view.clone()))
                as Box<dyn FnMut(&WorktreeSendView)>
        });
        let (id, step) = self.sends.start::<Chat, Workspace>(request(draft_id), message, on_view);
        self.drive(id, step);
        id
    }

    fn start(&mut self, draft_id: &str, views: Option<Rc<RefCell<Vec<WorktreeSendView>>>>) -> WorktreeSendId {
        self.start_with(draft_id, WorktreeSendMessage { text: MESSAGE.to_owned(), ..Default::default() }, views)
    }

    fn answer(&mut self, id: WorktreeSendId, reply: Reply) -> Option<Step> {
        match reply {
            Reply::Deferred => None,
            Reply::EmitThen(event, reply) => {
                self.sends.progress(&event);
                self.answer(id, *reply)
            }
            Reply::Worktree(result) => Some(self.sends.worktree_result(id, result)),
            Reply::Checkout(chat) => Some(self.sends.checkout_result(id, Ok(chat))),
        }
    }

    fn drive(&mut self, id: WorktreeSendId, mut step: Step) {
        loop {
            step = match step {
                WorktreeSendStep::CreateInWorktree(worktree) => {
                    self.sent.push(Sent { worktree: Some(worktree), content: MESSAGE.to_owned() });
                    let reply = self.replies.pop_front().expect("No reply queued");
                    match self.answer(id, reply) {
                        Some(step) => step,
                        None => return,
                    }
                }
                WorktreeSendStep::CreateInCheckout => {
                    self.sent.push(Sent { worktree: None, content: MESSAGE.to_owned() });
                    let reply = self.replies.pop_front().expect("No reply queued");
                    match self.answer(id, reply) {
                        Some(step) => step,
                        None => return,
                    }
                }
                WorktreeSendStep::Done(result) => {
                    self.results.insert(id, result);
                    return;
                }
                WorktreeSendStep::AwaitingDecision | WorktreeSendStep::Ignored => return,
            };
        }
    }

    /// Resolves a deferred `createInWorktree`.
    fn finish(&mut self, id: WorktreeSendId, reply: Reply) {
        let step = self.answer(id, reply).expect("a settled reply");
        self.drive(id, step);
    }

    fn decide(&mut self, id: WorktreeSendId, decision: WorktreeSendDecision) {
        let step = self.sends.decide(id, decision);
        self.drive(id, step);
    }

    /// `activeWorktreeSend(draftId)!.decide(decision)`.
    fn decide_active(&mut self, draft_id: &str, decision: WorktreeSendDecision) {
        let id = self.sends.active(draft_id).and_then(|entry| entry.send).expect("an active send");
        self.decide(id, decision);
    }

    fn result(&mut self, id: WorktreeSendId) -> Result<Outcome, RunWorktreeSendError> {
        self.results.remove(&id).expect("the send settled")
    }

    fn status(&self, draft_id: &str) -> Option<&'static str> {
        self.sends.active(draft_id).map(|entry| match entry.view {
            WorktreeSendView::Running { .. } => "running",
            WorktreeSendView::Failed { .. } => "failed",
            WorktreeSendView::Checkout { .. } => "checkout",
        })
    }

    fn requests(&self) -> Vec<Option<FirstMessageWorktreeRequest>> {
        self.sent.iter().map(|sent| sent.worktree.clone()).collect()
    }
}

fn view_progress(view: &WorktreeSendView) -> &aiden_worktrees::draft_send::WorktreeSendProgress {
    match view {
        WorktreeSendView::Running { progress, .. }
        | WorktreeSendView::Failed { progress, .. }
        | WorktreeSendView::Checkout { progress, .. } => progress,
    }
}

fn status_of(view: &WorktreeSendView) -> &'static str {
    match view {
        WorktreeSendView::Running { .. } => "running",
        WorktreeSendView::Failed { .. } => "failed",
        WorktreeSendView::Checkout { .. } => "checkout",
    }
}

fn is_cancelled(result: &Result<Outcome, RunWorktreeSendError>) -> bool {
    matches!(result, Err(RunWorktreeSendError::Cancelled(_)))
}

/// ts: a successful send reports this draft's progress and returns the chat saved in the new worktree
#[test]
fn a_successful_send_reports_this_drafts_progress_and_returns_the_chat_saved_in_the_new_worktree() {
    let mut main = Main::new();
    main.replies.push_back(Reply::Deferred);
    let views = Rc::new(RefCell::new(Vec::new()));
    let send = main.start(DRAFT_ID, Some(Rc::clone(&views)));
    main.sends.progress(&progress(DRAFT_ID, "fetching", None, Some("origin/main")));
    main.sends.progress(&progress("11111111-2222-4333-8444-555555555555", "creating", Some("other"), None));
    main.sends.progress(&progress(DRAFT_ID, "creating", Some("aiden/fix-the-login-bug"), Some("origin/main")));
    main.finish(send, created(None, false));
    let outcome = main.result(send).unwrap();

    assert_eq!(outcome.chat.workspace_id, "ws-worktree");
    assert_eq!(outcome.worktree.as_ref().map(|info| info.branch.as_str()), Some("aiden/fix-the-login-bug"));
    assert_eq!(main.requests(), vec![Some(request(DRAFT_ID))]);
    let shown: Vec<(&str, Option<String>, Option<String>)> = views
        .borrow()
        .iter()
        .map(|view| (status_of(view), view_progress(view).phase.clone(), view_progress(view).branch.clone()))
        .collect();
    assert_eq!(
        shown,
        vec![
            ("running", None, None),
            ("running", Some("fetching".to_owned()), None),
            ("running", Some("creating".to_owned()), Some("aiden/fix-the-login-bug".to_owned())),
        ],
        "another draft's progress is ignored"
    );
    main.sends.progress(&progress(DRAFT_ID, "ready", Some("late"), None));
    assert_eq!(views.borrow().len(), 3, "nothing is shown after the send settles");
}

/// ts: a first message Aiden Live sent keeps its By voice label while the worktree is made
///
/// The TS test renders `DraftWorktreeSendView` and matches "By voice"; the label is drawn from the
/// active send's `inputSource`, which is what this asserts.
#[test]
fn a_first_message_aiden_live_sent_keeps_its_by_voice_label_while_the_worktree_is_made() {
    let mut main = Main::new();
    main.replies.push_back(Reply::Deferred);
    let send = main.start_with(
        DRAFT_ID,
        WorktreeSendMessage {
            text: MESSAGE.to_owned(),
            attachments: Vec::new(),
            input_source: Some("voice".to_owned()),
        },
        None,
    );
    let shown = |main: &Main| main.sends.active(DRAFT_ID).and_then(|active| active.message.input_source.clone());
    assert_eq!(shown(&main).as_deref(), Some("voice"));
    main.finish(send, created(None, false));
    main.result(send).unwrap();
    main.sends.release(send);

    main.replies.push_back(Reply::Deferred);
    let typed = main.start(DRAFT_ID, None);
    assert_eq!(shown(&main), None, "a typed first message has no label");
    main.finish(typed, created(None, false));
    main.result(typed).unwrap();
    main.sends.release(typed);
}

/// ts: a failure waits for the user; Retry resends with the same idempotency key
#[test]
fn a_failure_waits_for_the_user_retry_resends_with_the_same_idempotency_key() {
    let mut main = Main::new();
    main.replies.push_back(failed("Couldn't fetch origin.", Some("fatal: unable to access")));
    main.replies.push_back(created(None, false));
    let views = Rc::new(RefCell::new(Vec::new()));
    let send = main.start(DRAFT_ID, Some(Rc::clone(&views)));
    let last = views.borrow().last().cloned().unwrap();
    let WorktreeSendView::Failed { reason, detail, .. } = &last else { panic!("expected failed, got {last:?}") };
    assert_eq!(reason, "Couldn't fetch origin.");
    assert_eq!(detail.as_deref(), Some("fatal: unable to access"));
    assert_eq!(main.sent.len(), 1, "nothing is retried until the user chooses");

    main.decide(send, WorktreeSendDecision::Retry);
    let outcome = main.result(send).unwrap();
    assert_eq!(outcome.chat.workspace_id, "ws-worktree");
    assert_eq!(
        main.requests().iter().map(|worktree| worktree.as_ref().map(|w| w.idempotency_key.clone())).collect::<Vec<_>>(),
        vec![Some(DRAFT_ID.to_owned()), Some(DRAFT_ID.to_owned())]
    );
}

/// ts: Run in this checkout instead sends the same message without a worktree
#[test]
fn run_in_this_checkout_instead_sends_the_same_message_without_a_worktree() {
    let mut main = Main::new();
    main.replies.push_back(failed("Not enough free space.", None));
    main.replies.push_back(Reply::Checkout(saved_chat("ws-repo")));
    let views = Rc::new(RefCell::new(Vec::new()));
    let send = main.start(DRAFT_ID, Some(Rc::clone(&views)));
    main.decide(send, WorktreeSendDecision::Checkout);
    let outcome = main.result(send).unwrap();
    assert_eq!(outcome.chat.workspace_id, "ws-repo");
    assert_eq!(outcome.worktree, None);
    assert_eq!(outcome.kept_worktree_branch, None, "no worktree was made, so none is kept");
    let plain = &main.sent[1];
    assert_eq!(plain.worktree, None, "the second request is the plain first-message send");
    assert_eq!(plain.content, "Fix the login bug");
    assert_eq!(views.borrow().last().map(status_of), Some("checkout"));
}

/// ts: Cancel rejects as a cancellation, so the composer gets the text back quietly
#[test]
fn cancel_rejects_as_a_cancellation_so_the_composer_gets_the_text_back_quietly() {
    let mut main = Main::new();
    main.replies.push_back(failed("Couldn't create the worktree.", None));
    let send = main.start(DRAFT_ID, None);
    main.decide(send, WorktreeSendDecision::Cancel);
    assert!(is_cancelled(&main.result(send)));
    assert_eq!(main.sent.len(), 1);
    assert!(!is_cancelled(&Err(RunWorktreeSendError::Rejected("other".to_owned()))));
}

/// ts: settings that changed since an earlier attempt offer the worktree that attempt created
#[test]
fn settings_that_changed_since_an_earlier_attempt_offer_the_worktree_that_attempt_created() {
    let mut main = Main::new();
    // That attempt asked for Auto, from develop, without fetching.
    main.replies.push_back(settings_changed(
        "This chat already has a worktree on aiden/first-try.",
        "aiden/first-try",
        "develop",
    ));
    main.replies.push_back(created(None, true));
    let views = Rc::new(RefCell::new(Vec::new()));
    let send = main.start(DRAFT_ID, Some(Rc::clone(&views)));
    let existing = match views.borrow().last() {
        Some(WorktreeSendView::Failed { existing, .. }) => existing.as_ref().map(|existing| existing.branch.clone()),
        _ => None,
    };
    assert_eq!(existing.as_deref(), Some("aiden/first-try"));
    main.decide(send, WorktreeSendDecision::UseExisting);
    main.result(send).unwrap();
    let second = main.sent[1].worktree.clone();
    assert_eq!(
        second,
        Some(FirstMessageWorktreeRequest { base_ref: "develop".to_owned(), from_origin: false, ..request(DRAFT_ID) })
    );
}

/// ts: an IPC rejection fails the send like any other first message
#[test]
fn an_ipc_rejection_fails_the_send_like_any_other_first_message() {
    let mut main = Main::new();
    main.replies.push_back(Reply::Worktree(Err("Main is unavailable.".to_owned())));
    let send = main.start(DRAFT_ID, None);
    let error = main.result(send).unwrap_err();
    assert!(error.to_string().contains("Main is unavailable"), "{error}");
}

/// ts: a failure stays with its draft until answered, even with no view open
#[test]
fn a_failure_stays_with_its_draft_until_answered_even_with_no_view_open() {
    let mut main = Main::new();
    main.replies.push_back(failed("Couldn't create the worktree.", None));
    main.replies.push_back(created(None, false));
    let changes = Rc::new(RefCell::new(0_u32));
    let counter = Rc::clone(&changes);
    let subscription = main.sends.subscribe(move || *counter.borrow_mut() += 1);
    // Nothing renders the send: the user left the draft while it ran.
    let send = main.start(DRAFT_ID, None);
    // Coming back, the draft's view finds the failure and answers it.
    let returned = main.sends.active(DRAFT_ID).cloned();
    assert_eq!(main.status(DRAFT_ID), Some("failed"));
    assert_eq!(returned.as_ref().map(|active| active.message.text.as_str()), Some("Fix the login bug"));
    assert!(*changes.borrow() > 0, "views are told the send changed");
    main.decide_active(DRAFT_ID, WorktreeSendDecision::Retry);
    let outcome = main.result(send).unwrap();
    assert_eq!(outcome.chat.workspace_id, "ws-worktree");
    assert_eq!(main.status(DRAFT_ID), Some("running"), "kept until the caller releases it");
    main.sends.release(send);
    assert!(main.sends.active(DRAFT_ID).is_none());
    main.sends.unsubscribe(subscription);
}

/// ts: two drafts' worktree sends never answer or show each other's state
#[test]
fn two_drafts_worktree_sends_never_answer_or_show_each_others_state() {
    let mut main = Main::new();
    main.replies.push_back(failed("First draft failed.", None));
    main.replies.push_back(Reply::Deferred);
    let first = main.start(DRAFT_ID, None);
    let second = main.start(OTHER_DRAFT, None);
    main.sends.progress(&progress(OTHER_DRAFT, "creating", Some("aiden/other"), None));

    assert_eq!(main.status(DRAFT_ID), Some("failed"));
    assert_eq!(main.status(OTHER_DRAFT), Some("running"));
    let branch = |main: &Main, draft: &str| {
        main.sends.active(draft).and_then(|active| view_progress(&active.view).branch.clone())
    };
    assert_eq!(branch(&main, OTHER_DRAFT).as_deref(), Some("aiden/other"));
    assert_eq!(branch(&main, DRAFT_ID), None);

    // Answering the running draft does nothing to the failed one.
    main.decide_active(OTHER_DRAFT, WorktreeSendDecision::Cancel);
    assert_eq!(main.status(DRAFT_ID), Some("failed"));
    main.decide_active(DRAFT_ID, WorktreeSendDecision::Cancel);
    assert!(is_cancelled(&main.result(first)));
    main.sends.release(first);
    assert!(main.sends.active(DRAFT_ID).is_none());
    assert_eq!(main.status(OTHER_DRAFT), Some("running"));

    main.finish(second, created(None, false));
    assert_eq!(main.result(second).unwrap().chat.workspace_id, "ws-worktree");
    main.sends.release(second);
}

/// ts: running in this checkout after a worktree was made reports the worktree as kept
#[test]
fn running_in_this_checkout_after_a_worktree_was_made_reports_the_worktree_as_kept() {
    let mut main = Main::new();
    main.replies.push_back(settings_changed(
        "This draft already created worktree aiden/first-try from main.",
        "aiden/first-try",
        "main",
    ));
    main.replies.push_back(Reply::Checkout(saved_chat("ws-repo")));
    main.replies.push_back(Reply::Deferred);
    let send = main.start(DRAFT_ID, None);
    main.decide(send, WorktreeSendDecision::Checkout);
    assert_eq!(main.result(send).unwrap().kept_worktree_branch.as_deref(), Some("aiden/first-try"));
    main.sends.release(send);

    // A worktree that reported ready before the chat failed to save is kept too.
    main.replies.clear();
    main.replies.push_back(Reply::EmitThen(
        progress(OTHER_DRAFT, "ready", Some("aiden/made-it"), None),
        Box::new(failed("Aiden couldn't save the chat.", None)),
    ));
    main.replies.push_back(Reply::Checkout(saved_chat("ws-repo")));
    let saved = main.start(OTHER_DRAFT, None);
    main.decide(saved, WorktreeSendDecision::Checkout);
    assert_eq!(main.result(saved).unwrap().kept_worktree_branch.as_deref(), Some("aiden/made-it"));
    main.sends.release(saved);
}

/// ts: a save after the user answered a failure says so; one that needed no answer does not
#[test]
fn a_save_after_the_user_answered_a_failure_says_so_one_that_needed_no_answer_does_not() {
    let mut main = Main::new();
    main.replies.push_back(created(None, false));
    let direct = main.start(DRAFT_ID, None);
    assert!(!main.result(direct).unwrap().answered);
    main.sends.release(direct);

    main.replies.push_back(failed("Couldn't create the worktree.", None));
    main.replies.push_back(Reply::Checkout(saved_chat("ws-repo")));
    let answered = main.start(DRAFT_ID, None);
    main.decide_active(DRAFT_ID, WorktreeSendDecision::Checkout);
    assert!(main.result(answered).unwrap().answered);
    main.sends.release(answered);
}

/// ts: a continued send's reply starts in the view now showing the chat, once, and only there
#[test]
fn a_continued_sends_reply_starts_in_the_view_now_showing_the_chat_once_and_only_there() {
    let mut sends = WorktreeSends::default();
    let started: Rc<RefCell<Vec<(&str, ContinuedWorktreeTurn)>>> = Rc::default();
    let sink = Rc::clone(&started);
    let leave = sends.register_worktree_send_continuation(DRAFT_ID, move |turn| {
        sink.borrow_mut().push(("first view", turn));
    });
    // The pane that took over replaces the one that left.
    let sink = Rc::clone(&started);
    let unregister_returned = sends.register_worktree_send_continuation(DRAFT_ID, move |turn| {
        sink.borrow_mut().push(("returned view", turn));
    });
    sends.unregister_worktree_send_continuation(DRAFT_ID, leave);
    let turn = ContinuedWorktreeTurn {
        turn_id: "turn-1".to_owned(),
        workspace_id: Some("ws-worktree".to_owned()),
        visualize: false,
    };
    assert!(sends.continue_worktree_send_in_view(DRAFT_ID, turn.clone()));
    assert_eq!(*started.borrow(), vec![("returned view", turn.clone())]);
    assert!(
        !sends.continue_worktree_send_in_view(
            OTHER_DRAFT,
            ContinuedWorktreeTurn { turn_id: "turn-2".to_owned(), ..turn.clone() }
        ),
        "no view shows that chat"
    );
    sends.unregister_worktree_send_continuation(DRAFT_ID, unregister_returned);
    assert!(
        !sends.continue_worktree_send_in_view(
            DRAFT_ID,
            ContinuedWorktreeTurn { turn_id: "turn-3".to_owned(), ..turn.clone() }
        ),
        "nobody is looking: abandon"
    );
    assert_eq!(started.borrow().len(), 1);
}

/// ts: a /visualize turn continued from another view still asks for a visual
#[test]
fn a_visualize_turn_continued_from_another_view_still_asks_for_a_visual() {
    let mut sends = WorktreeSends::default();
    let received: Rc<RefCell<Vec<ContinuedWorktreeTurn>>> = Rc::default();
    let sink = Rc::clone(&received);
    let unregister = sends.register_worktree_send_continuation(DRAFT_ID, move |turn| sink.borrow_mut().push(turn));
    sends.continue_worktree_send_in_view(
        DRAFT_ID,
        ContinuedWorktreeTurn {
            turn_id: "turn-v".to_owned(),
            workspace_id: Some("ws-repo".to_owned()),
            visualize: true,
        },
    );
    sends.continue_worktree_send_in_view(
        DRAFT_ID,
        ContinuedWorktreeTurn {
            turn_id: "turn-plain".to_owned(),
            workspace_id: Some("ws-repo".to_owned()),
            visualize: false,
        },
    );
    sends.unregister_worktree_send_continuation(DRAFT_ID, unregister);
    assert_eq!(
        received.borrow().iter().map(|turn| (turn.turn_id.clone(), turn.visualize)).collect::<Vec<_>>(),
        vec![("turn-v".to_owned(), true), ("turn-plain".to_owned(), false)]
    );
}

/// ts: a successful worktree send forwards the created workspace record inline
#[test]
fn a_successful_worktree_send_forwards_the_created_workspace_record_inline() {
    let mut main = Main::new();
    let workspace = Workspace {
        id: "ws-worktree".to_owned(),
        name: "repo · aiden/fix-the-login-bug".to_owned(),
        folder_path: "/tmp/wt".to_owned(),
    };
    main.replies.push_back(created(Some(workspace.clone()), false));
    let send = main.start(DRAFT_ID, None);
    let outcome = main.result(send).unwrap();
    assert_eq!(outcome.workspace, Some(workspace));
    main.sends.release(send);
}
