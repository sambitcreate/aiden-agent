//! The first send of a draft that chose New worktree (`renderer/lib/draft-worktree-send.ts`).
//!
//! Main creates the worktree and saves the chat there; this state machine drives the progress row
//! in between and, when creation fails, waits for the user: Retry, use the worktree an earlier
//! attempt already created, run in this checkout instead, or cancel and get the text back.

use std::collections::BTreeMap;

use thiserror::Error;

use crate::first_message::{FirstMessageWorktreeInfo, FirstMessageWorktreeProgress, FirstMessageWorktreeRequest};
use crate::first_message_commit::{ExistingWorktree, WorktreeCommitError};

/// The rejection used when the user cancels; the composer restores the text without an error toast.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("Sending was cancelled.")]
pub struct WorktreeSendCancelledError;

/// What the progress row shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorktreeSendProgress {
    /// `preparing`, `fetching`, `creating` or `ready`.
    pub phase: Option<String>,
    /// The resolved branch.
    pub branch: Option<String>,
    /// Where the worktree starts.
    pub start_point: Option<String>,
}

/// The draft's running or failed worktree send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeSendView {
    /// Creating.
    Running {
        /// The request being made.
        request: FirstMessageWorktreeRequest,
        /// What the row shows.
        progress: WorktreeSendProgress,
    },
    /// Waiting for the user.
    Failed {
        /// The request that failed.
        request: FirstMessageWorktreeRequest,
        /// What the row showed.
        progress: WorktreeSendProgress,
        /// The short sentence.
        reason: String,
        /// Git's message.
        detail: Option<String>,
        /// Set when this draft already has a worktree with other settings.
        existing: Option<ExistingWorktree>,
    },
    /// Run in this checkout instead was chosen; the plain send is running.
    Checkout {
        /// The request that failed.
        request: FirstMessageWorktreeRequest,
        /// What the row showed.
        progress: WorktreeSendProgress,
    },
}

/// What the person chose at a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorktreeSendDecision {
    /// Send again with the same draft.
    Retry,
    /// Use the worktree an earlier attempt created.
    UseExisting,
    /// Run in this checkout instead.
    Checkout,
    /// Cancel and get the text back.
    Cancel,
}

/// What `createInWorktree` answered to the blocking [`WorktreeSends::run`] driver: the IPC call's
/// rejection outside, the saved chat or the worktree failure inside.
pub type WorktreeCreateAnswer<C> = Result<Result<C, WorktreeCommitError>, String>;

/// What `createInWorktree` answered to the event-driven machine (`Err` is an IPC rejection).
pub type WorktreeCreateReply<C, W> = Result<WorktreeCreateResult<C, W>, String>;

/// `onView`: told each view a send shows.
pub type WorktreeSendViewSink = Box<dyn FnMut(&WorktreeSendView)>;

/// What a send needs from its host.
pub trait WorktreeSendApi {
    /// The saved chat's id.
    type Chat;

    /// `createInWorktree(input)`.
    fn create_in_worktree(&mut self, request: &FirstMessageWorktreeRequest) -> WorktreeCreateAnswer<Self::Chat>;
    /// `createInCheckout(input)`.
    fn create_in_checkout(&mut self) -> Result<Self::Chat, String>;
    /// `onProgress(handler)`: the host forwards worktree progress here.
    #[allow(clippy::type_complexity, reason = "the signature implementors already match; kept source-compatible")]
    fn on_progress(&mut self, progress: &mut dyn FnMut(&str, Option<&str>, Option<&str>));
}

/// The saved result of a worktree send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeFirstSendResult<C> {
    /// The saved chat.
    pub chat: C,
    /// The worktree, when the chat ran there.
    pub worktree: Option<String>,
    /// The worktree branch kept after running in this checkout instead.
    pub kept_worktree_branch: Option<String>,
    /// The chat was saved after the user answered a failure.
    pub answered: bool,
}

/// What the progress view shows as the user's message.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorktreeSendMessage {
    /// The message text.
    pub text: String,
    /// The message's attachments, as the composer holds them.
    pub attachments: Vec<aiden_json::Value>,
    /// `"voice"` when Aiden Live sent this first message ("By voice").
    pub input_source: Option<String>,
}

/// Identifies one started send (`startWorktreeFirstSend`'s handle).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorktreeSendId(u64);

/// A send in progress.
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveWorktreeSend {
    /// The draft id.
    pub draft_id: String,
    /// The view.
    pub view: WorktreeSendView,
    /// The user's message (`text`, `attachments`, `inputSource`).
    pub message: WorktreeSendMessage,
    /// The send this entry belongs to; `decide` on the entry answers that send.
    pub send: Option<WorktreeSendId>,
}

/// What `createInWorktree` answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeCreateResult<C, W = ()> {
    /// `{ ok: true, chat, worktree, workspace? }`.
    Created {
        /// The saved chat.
        chat: C,
        /// The worktree it was saved in.
        worktree: FirstMessageWorktreeInfo,
        /// The created workspace record, forwarded inline.
        workspace: Option<W>,
    },
    /// `{ ok: false, code, reason, … }`.
    Failed(WorktreeCommitError),
}

/// A settled worktree send (`WorktreeFirstSendResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeFirstSendOutcome<C, W = ()> {
    /// The saved chat.
    pub chat: C,
    /// The worktree, when the chat was saved there.
    pub worktree: Option<FirstMessageWorktreeInfo>,
    /// The created workspace record, when main sent it.
    pub workspace: Option<W>,
    /// Run in this checkout after a worktree was already created: it is kept, not deleted.
    pub kept_worktree_branch: Option<String>,
    /// The chat was saved after the user answered a failure.
    pub answered: bool,
}

/// What the host does next for a send.
#[derive(Debug)]
pub enum WorktreeSendStep<C, W = ()> {
    /// Call `createInWorktree` with this request, then [`WorktreeSends::worktree_result`].
    CreateInWorktree(FirstMessageWorktreeRequest),
    /// Call `createInCheckout`, then [`WorktreeSends::checkout_result`].
    CreateInCheckout,
    /// The failure is shown; waiting for [`WorktreeSends::decide`].
    AwaitingDecision,
    /// The send settled (`result` resolved or rejected).
    Done(Result<WorktreeFirstSendOutcome<C, W>, RunWorktreeSendError>),
    /// The call did not apply to this send in its current state (ignored, as in TS).
    Ignored,
}

/// The saved turn handed to another view of its chat (`ContinuedWorktreeTurn`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContinuedWorktreeTurn {
    /// The turn id.
    pub turn_id: String,
    /// Where the chat was saved (the new worktree, or this checkout).
    pub workspace_id: Option<String>,
    /// The turn was sent with `/visualize`.
    pub visualize: bool,
}

/// A registered continuation (`registerWorktreeSendContinuation`'s unregister handle).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorktreeSendContinuationId(u64);

type Continuation = Box<dyn FnMut(ContinuedWorktreeTurn)>;

enum SendPhase {
    Running,
    Waiting { existing: Option<ExistingWorktree>, created: Option<String> },
    Checkout { created: Option<String> },
    Settled,
}

struct SendState {
    draft_id: String,
    request: FirstMessageWorktreeRequest,
    progress: WorktreeSendProgress,
    phase: SendPhase,
    released: bool,
    answered: bool,
    message: WorktreeSendMessage,
    on_view: Option<WorktreeSendViewSink>,
}

/// The registry of sends, readable by any view of the draft.
#[derive(Default)]
pub struct WorktreeSends {
    active: BTreeMap<String, ActiveWorktreeSend>,
    continuations: BTreeMap<String, String>,
    sends: BTreeMap<WorktreeSendId, SendState>,
    next_id: u64,
    listeners: BTreeMap<u64, Box<dyn FnMut()>>,
    view_continuations: BTreeMap<String, (WorktreeSendContinuationId, Continuation)>,
}

impl std::fmt::Debug for WorktreeSends {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorktreeSends")
            .field("active", &self.active)
            .field("continuations", &self.continuations)
            .field("sends", &self.sends.len())
            .finish_non_exhaustive()
    }
}

/// `existingWorktreeOf(result)`: the worktree an earlier attempt created, from a settings-changed
/// answer.
fn existing_worktree_of(error: &WorktreeCommitError) -> Option<ExistingWorktree> {
    match error {
        WorktreeCommitError::SettingsChanged { worktree, .. } => Some(worktree.clone()),
        WorktreeCommitError::Failed { .. } => None,
    }
}

impl WorktreeSends {
    fn next(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn notify(&mut self) {
        for listener in self.listeners.values_mut() {
            listener();
        }
    }

    /// `subscribeActiveWorktreeSends(listener)`: called whenever any draft's active send changes.
    pub fn subscribe(&mut self, listener: impl FnMut() + 'static) -> u64 {
        let id = self.next();
        self.listeners.insert(id, Box::new(listener));
        id
    }

    /// The unsubscribe returned by [`Self::subscribe`].
    pub fn unsubscribe(&mut self, subscription: u64) {
        self.listeners.remove(&subscription);
    }

    /// `show(view)`: publish the draft's active send and tell `onView`, unless settled or released.
    fn show(&mut self, id: WorktreeSendId, view: WorktreeSendView) {
        let Some(state) = self.sends.get_mut(&id) else {
            return;
        };
        if matches!(state.phase, SendPhase::Settled) || state.released {
            return;
        }
        let entry = ActiveWorktreeSend {
            draft_id: state.draft_id.clone(),
            view: view.clone(),
            message: state.message.clone(),
            send: Some(id),
        };
        if let Some(on_view) = state.on_view.as_mut() {
            on_view(&view);
        }
        let draft_id = state.draft_id.clone();
        self.active.insert(draft_id, entry);
        self.notify();
    }

    fn running(&mut self, id: WorktreeSendId) {
        let Some(state) = self.sends.get(&id) else {
            return;
        };
        let view = WorktreeSendView::Running { request: state.request.clone(), progress: state.progress.clone() };
        self.show(id, view);
    }

    fn settle(&mut self, id: WorktreeSendId) {
        if let Some(state) = self.sends.get_mut(&id) {
            state.phase = SendPhase::Settled;
            if state.released {
                self.sends.remove(&id);
            }
        }
    }

    /// `startWorktreeFirstSend({ worktree, message, onView })`: shows the running view and returns
    /// the send's handle with the first `createInWorktree` step.
    pub fn start<C, W>(
        &mut self,
        worktree: FirstMessageWorktreeRequest,
        message: WorktreeSendMessage,
        on_view: Option<WorktreeSendViewSink>,
    ) -> (WorktreeSendId, WorktreeSendStep<C, W>) {
        let id = WorktreeSendId(self.next());
        let draft_id = worktree.idempotency_key.clone();
        self.sends.insert(
            id,
            SendState {
                draft_id,
                request: worktree.clone(),
                progress: WorktreeSendProgress::default(),
                phase: SendPhase::Running,
                released: false,
                answered: false,
                message,
                on_view,
            },
        );
        self.running(id);
        (id, WorktreeSendStep::CreateInWorktree(worktree))
    }

    /// `onProgress(event)`: progress for this draft only; shown unless a failure is waiting.
    pub fn progress(&mut self, event: &FirstMessageWorktreeProgress) {
        let ids: Vec<WorktreeSendId> = self
            .sends
            .iter()
            .filter(|(_, state)| {
                !matches!(state.phase, SendPhase::Settled) && state.draft_id.eq_ignore_ascii_case(&event.draft_id)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            let Some(state) = self.sends.get_mut(&id) else { continue };
            state.progress = WorktreeSendProgress {
                phase: Some(event.phase.clone()),
                branch: event.branch.clone().filter(|branch| !branch.is_empty()),
                start_point: event.start_point.clone().filter(|start| !start.is_empty()),
            };
            if !matches!(state.phase, SendPhase::Waiting { .. }) {
                self.running(id);
            }
        }
    }

    /// The answer of `createInWorktree` (`Err` is an IPC rejection: an ordinary send failure).
    pub fn worktree_result<C, W>(
        &mut self,
        id: WorktreeSendId,
        result: WorktreeCreateReply<C, W>,
    ) -> WorktreeSendStep<C, W> {
        let Some(state) = self.sends.get_mut(&id) else {
            return WorktreeSendStep::Ignored;
        };
        if !matches!(state.phase, SendPhase::Running) {
            return WorktreeSendStep::Ignored;
        }
        let error = match result {
            Err(rejection) => {
                self.settle(id);
                return WorktreeSendStep::Done(Err(RunWorktreeSendError::Rejected(rejection)));
            }
            Ok(WorktreeCreateResult::Created { chat, worktree, workspace }) => {
                let answered = state.answered;
                self.settle(id);
                return WorktreeSendStep::Done(Ok(WorktreeFirstSendOutcome {
                    chat,
                    worktree: Some(worktree),
                    workspace,
                    kept_worktree_branch: None,
                    answered,
                }));
            }
            Ok(WorktreeCreateResult::Failed(error)) => error,
        };
        let existing = existing_worktree_of(&error);
        // A worktree that reported ready before the chat failed to save is kept.
        let created = existing.as_ref().map(|existing| existing.branch.clone()).or_else(|| {
            (state.progress.phase.as_deref() == Some("ready")).then(|| state.progress.branch.clone()).flatten()
        });
        let (reason, detail) = match &error {
            WorktreeCommitError::Failed { reason, detail } => (reason.clone(), detail.clone()),
            WorktreeCommitError::SettingsChanged { reason, .. } => (reason.clone(), None),
        };
        let view = WorktreeSendView::Failed {
            request: state.request.clone(),
            progress: state.progress.clone(),
            reason,
            detail,
            existing: existing.clone(),
        };
        self.show(id, view);
        if let Some(state) = self.sends.get_mut(&id) {
            state.phase = SendPhase::Waiting { existing, created };
        }
        WorktreeSendStep::AwaitingDecision
    }

    /// `decide(decision)` on a send's handle: ignored unless the send waits for an answer.
    pub fn decide<C, W>(&mut self, id: WorktreeSendId, decision: WorktreeSendDecision) -> WorktreeSendStep<C, W> {
        let Some(state) = self.sends.get_mut(&id) else {
            return WorktreeSendStep::Ignored;
        };
        let SendPhase::Waiting { existing, created } = std::mem::replace(&mut state.phase, SendPhase::Running) else {
            return WorktreeSendStep::Ignored;
        };
        if decision == WorktreeSendDecision::Cancel {
            self.settle(id);
            return WorktreeSendStep::Done(Err(RunWorktreeSendError::Cancelled(WorktreeSendCancelledError)));
        }
        state.answered = true;
        if decision == WorktreeSendDecision::Checkout {
            state.phase = SendPhase::Checkout { created };
            let view = WorktreeSendView::Checkout { request: state.request.clone(), progress: state.progress.clone() };
            self.show(id, view);
            return WorktreeSendStep::CreateInCheckout;
        }
        if decision == WorktreeSendDecision::UseExisting
            && let Some(existing) = existing
        {
            // Resend exactly as the attempt that created it, so main reuses it.
            state.request.base_ref = existing.base_ref;
            state.request.from_origin = existing.from_origin;
            state.request.branch_name = existing.branch_name;
        }
        state.progress = WorktreeSendProgress::default();
        let request = state.request.clone();
        self.running(id);
        WorktreeSendStep::CreateInWorktree(request)
    }

    /// `activeWorktreeSend(draftId).decide(decision)`: answers the send the draft's view shows.
    pub fn decide_active<C, W>(&mut self, draft_id: &str, decision: WorktreeSendDecision) -> WorktreeSendStep<C, W> {
        match self.active.get(draft_id).and_then(|entry| entry.send) {
            Some(id) => self.decide(id, decision),
            None => WorktreeSendStep::Ignored,
        }
    }

    /// The answer of `createInCheckout` after Run in this checkout instead.
    pub fn checkout_result<C, W>(&mut self, id: WorktreeSendId, result: Result<C, String>) -> WorktreeSendStep<C, W> {
        let Some(state) = self.sends.get_mut(&id) else {
            return WorktreeSendStep::Ignored;
        };
        let SendPhase::Checkout { created } = &state.phase else {
            return WorktreeSendStep::Ignored;
        };
        let created = created.clone();
        let answered = state.answered;
        self.settle(id);
        match result {
            Err(rejection) => WorktreeSendStep::Done(Err(RunWorktreeSendError::Rejected(rejection))),
            Ok(chat) => WorktreeSendStep::Done(Ok(WorktreeFirstSendOutcome {
                chat,
                worktree: None,
                workspace: None,
                kept_worktree_branch: created,
                answered,
            })),
        }
    }

    /// `release()`: stop publishing this send; its draft's active entry goes away unless a newer
    /// send replaced it.
    pub fn release(&mut self, id: WorktreeSendId) {
        let Some(state) = self.sends.get_mut(&id) else {
            return;
        };
        state.released = true;
        let draft_id = state.draft_id.clone();
        if matches!(state.phase, SendPhase::Settled) {
            self.sends.remove(&id);
        }
        if self.active.get(&draft_id).and_then(|entry| entry.send) == Some(id) {
            self.active.remove(&draft_id);
            self.notify();
        }
    }

    /// `registerWorktreeSendContinuation(chatId, start)`: the view now showing `chat_id` registers
    /// how it starts a reply; it replaces any earlier view's registration.
    pub fn register_worktree_send_continuation(
        &mut self,
        chat_id: &str,
        start: impl FnMut(ContinuedWorktreeTurn) + 'static,
    ) -> WorktreeSendContinuationId {
        let id = WorktreeSendContinuationId(self.next());
        self.view_continuations.insert(chat_id.to_owned(), (id, Box::new(start)));
        id
    }

    /// The unregister returned by [`Self::register_worktree_send_continuation`]: removes the
    /// registration only while it is still the current one.
    pub fn unregister_worktree_send_continuation(&mut self, chat_id: &str, registration: WorktreeSendContinuationId) {
        if self.view_continuations.get(chat_id).is_some_and(|(id, _)| *id == registration) {
            self.view_continuations.remove(chat_id);
        }
    }

    /// `continueWorktreeSendInView(chatId, turn)`: start the reply in the view showing `chat_id`;
    /// false when none is.
    pub fn continue_worktree_send_in_view(&mut self, chat_id: &str, turn: ContinuedWorktreeTurn) -> bool {
        match self.view_continuations.get_mut(chat_id) {
            Some((_, start)) => {
                start(turn);
                true
            }
            None => false,
        }
    }

    /// The draft's send.
    pub fn active(&self, draft_id: &str) -> Option<&ActiveWorktreeSend> {
        self.active.get(draft_id)
    }

    /// Registers that the view showing `chat_id` can start its reply.
    pub fn register_continuation(&mut self, chat_id: &str, view: &str) {
        self.continuations.insert(chat_id.to_owned(), view.to_owned());
    }

    /// The view currently showing `chat_id`, when any.
    pub fn continuation(&self, chat_id: &str) -> Option<&str> {
        self.continuations.get(chat_id).map(String::as_str)
    }

    /// Runs one send to completion, answering failures through `decide` (called once per failure,
    /// in order).
    pub fn run<A: WorktreeSendApi>(
        &mut self,
        api: &mut A,
        request: &FirstMessageWorktreeRequest,
        mut decide: impl FnMut(&WorktreeSendView) -> WorktreeSendDecision,
    ) -> Result<WorktreeFirstSendResult<A::Chat>, RunWorktreeSendError> {
        let draft_id = request.idempotency_key.to_ascii_lowercase();
        let mut request = request.clone();
        let mut answered = false;
        loop {
            let mut progress = WorktreeSendProgress::default();
            let view = WorktreeSendView::Running { request: request.clone(), progress: progress.clone() };
            self.active.insert(draft_id.clone(), legacy_entry(&draft_id, view.clone()));
            let mut progress_events = Vec::new();
            api.on_progress(&mut |phase, branch, start_point| {
                progress_events.push((phase.to_owned(), branch.map(str::to_owned), start_point.map(str::to_owned)));
            });
            for (phase, branch, start_point) in progress_events {
                progress = WorktreeSendProgress { phase: Some(phase), branch, start_point };
            }
            let result = api.create_in_worktree(&request).map_err(RunWorktreeSendError::Rejected)?;
            let error = match result {
                Ok(chat) => {
                    self.active.remove(&draft_id);
                    return Ok(WorktreeFirstSendResult {
                        chat,
                        worktree: Some(request.idempotency_key.clone()),
                        kept_worktree_branch: None,
                        answered,
                    });
                }
                Err(error) => error,
            };
            let existing = existing_worktree_of(&error);
            // A worktree that reported ready before the chat failed to save is kept.
            let created = existing
                .as_ref()
                .map(|existing| existing.branch.clone())
                .or_else(|| (progress.phase.as_deref() == Some("ready")).then(|| progress.branch.clone()).flatten());
            let view = WorktreeSendView::Failed {
                request: request.clone(),
                progress: progress.clone(),
                reason: match &error {
                    WorktreeCommitError::Failed { reason, .. }
                    | WorktreeCommitError::SettingsChanged { reason, .. } => reason.clone(),
                },
                detail: match &error {
                    WorktreeCommitError::Failed { detail, .. } => detail.clone(),
                    _ => None,
                },
                existing: existing.clone(),
            };
            self.active.insert(draft_id.clone(), legacy_entry(&draft_id, view.clone()));
            match decide(&view) {
                WorktreeSendDecision::Cancel => {
                    self.active.remove(&draft_id);
                    return Err(RunWorktreeSendError::Cancelled(WorktreeSendCancelledError));
                }
                WorktreeSendDecision::Checkout => {
                    self.active.insert(
                        draft_id.clone(),
                        legacy_entry(
                            &draft_id,
                            WorktreeSendView::Checkout { request: request.clone(), progress: progress.clone() },
                        ),
                    );
                    let chat = api.create_in_checkout().map_err(RunWorktreeSendError::Rejected)?;
                    self.active.remove(&draft_id);
                    return Ok(WorktreeFirstSendResult {
                        chat,
                        worktree: None,
                        kept_worktree_branch: created,
                        answered: true,
                    });
                }
                WorktreeSendDecision::UseExisting => {
                    answered = true;
                    if let Some(existing) = existing {
                        // Resend exactly as the attempt that created it, so main reuses it.
                        request.branch_name = existing.branch_name.clone();
                        request.base_ref = existing.base_ref.clone();
                        request.from_origin = existing.from_origin;
                    }
                }
                WorktreeSendDecision::Retry => {
                    answered = true;
                }
            }
        }
    }
}

fn legacy_entry(draft_id: &str, view: WorktreeSendView) -> ActiveWorktreeSend {
    ActiveWorktreeSend { draft_id: draft_id.to_owned(), view, message: WorktreeSendMessage::default(), send: None }
}

/// Why a send ended without a chat.
#[derive(Debug, Error)]
pub enum RunWorktreeSendError {
    /// The user cancelled.
    #[error(transparent)]
    Cancelled(WorktreeSendCancelledError),
    /// The IPC call itself failed (an ordinary send failure).
    #[error("{0}")]
    Rejected(String),
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    struct FakeApi {
        results: VecDeque<Result<Result<&'static str, WorktreeCommitError>, String>>,
        checkout: &'static str,
        requests: Vec<FirstMessageWorktreeRequest>,
        progressed: Vec<(String, Option<String>, Option<String>)>,
    }

    impl WorktreeSendApi for FakeApi {
        type Chat = &'static str;

        fn create_in_worktree(
            &mut self,
            request: &FirstMessageWorktreeRequest,
        ) -> Result<Result<Self::Chat, WorktreeCommitError>, String> {
            self.requests.push(request.clone());
            self.results.pop_front().expect("scripted result")
        }

        fn create_in_checkout(&mut self) -> Result<Self::Chat, String> {
            Ok(self.checkout)
        }

        fn on_progress(&mut self, progress: &mut dyn FnMut(&str, Option<&str>, Option<&str>)) {
            for (phase, branch, start) in &self.progressed {
                progress(phase, branch.as_deref(), start.as_deref());
            }
        }
    }

    fn request() -> FirstMessageWorktreeRequest {
        FirstMessageWorktreeRequest {
            source_workspace_id: "ws".to_owned(),
            base_ref: "main".to_owned(),
            from_origin: false,
            branch_name: None,
            idempotency_key: "00000000-0000-4000-8000-000000000001".to_owned(),
        }
    }

    fn failure() -> WorktreeCommitError {
        WorktreeCommitError::Failed { reason: "Aiden couldn't create the new worktree.".to_owned(), detail: None }
    }

    #[test]
    fn a_successful_send_reports_progress_and_returns_the_chat_saved_in_the_worktree() {
        let mut api = FakeApi {
            results: VecDeque::from([Ok(Ok("chat"))]),
            checkout: "checkout",
            requests: Vec::new(),
            progressed: vec![
                ("creating".to_owned(), Some("aiden/fix".to_owned()), Some("main".to_owned())),
                ("ready".to_owned(), Some("aiden/fix".to_owned()), Some("main".to_owned())),
            ],
        };
        let mut sends = WorktreeSends::default();
        let result = sends.run(&mut api, &request(), |_| WorktreeSendDecision::Retry).expect("ok");
        assert_eq!(result.chat, "chat");
        assert!(result.worktree.is_some());
        assert!(!result.answered);
        assert_eq!(api.requests.len(), 1);
        assert!(sends.active(&request().idempotency_key).is_none(), "no view remains after success");
    }

    #[test]
    fn a_failure_waits_for_the_user_and_retry_resends_with_the_same_idempotency_key() {
        let mut api = FakeApi {
            results: VecDeque::from([Ok(Err(failure())), Ok(Ok("chat"))]),
            checkout: "checkout",
            requests: Vec::new(),
            progressed: Vec::new(),
        };
        let mut sends = WorktreeSends::default();
        let mut decisions = vec![WorktreeSendDecision::Retry];
        let mut seen = 0;
        let result = sends
            .run(&mut api, &request(), |_| {
                seen += 1;
                decisions.pop().unwrap_or(WorktreeSendDecision::Cancel)
            })
            .expect("retried");
        assert_eq!(seen, 1);
        assert!(result.answered);
        assert_eq!(api.requests.len(), 2);
        assert_eq!(api.requests[0].idempotency_key, api.requests[1].idempotency_key);
    }

    #[test]
    fn run_in_this_checkout_sends_without_a_worktree_and_keeps_the_created_branch() {
        let mut api = FakeApi {
            results: VecDeque::from([Ok(Err(failure()))]),
            checkout: "checkout-chat",
            requests: Vec::new(),
            progressed: vec![("ready".to_owned(), Some("aiden/fix".to_owned()), Some("main".to_owned()))],
        };
        let mut sends = WorktreeSends::default();
        let result = sends.run(&mut api, &request(), |_| WorktreeSendDecision::Checkout).expect("checkout");
        assert_eq!(result.chat, "checkout-chat");
        assert_eq!(result.kept_worktree_branch.as_deref(), Some("aiden/fix"));
        assert!(result.worktree.is_none());
        assert!(result.answered);
    }

    #[test]
    fn cancel_rejects_as_a_cancellation_so_the_composer_gets_the_text_back_quietly() {
        let mut api = FakeApi {
            results: VecDeque::from([Ok(Err(failure()))]),
            checkout: "checkout",
            requests: Vec::new(),
            progressed: Vec::new(),
        };
        let mut sends = WorktreeSends::default();
        let error = sends.run(&mut api, &request(), |_| WorktreeSendDecision::Cancel).expect_err("cancelled");
        assert!(matches!(error, RunWorktreeSendError::Cancelled(_)));
        assert!(sends.active(&request().idempotency_key).is_none());
    }

    #[test]
    fn settings_that_changed_offer_the_worktree_that_attempt_created_and_resend_its_settings() {
        let existing = ExistingWorktree {
            workspace_id: "ws-wt".to_owned(),
            branch: "aiden/fix".to_owned(),
            base_ref: "release".to_owned(),
            from_origin: true,
            branch_name: Some("aiden/fix".to_owned()),
        };
        let mut api = FakeApi {
            results: VecDeque::from([
                Ok(Err(WorktreeCommitError::SettingsChanged {
                    reason: "already created worktree aiden/fix from origin/release".to_owned(),
                    worktree: existing.clone(),
                })),
                Ok(Ok("chat")),
            ]),
            checkout: "checkout",
            requests: Vec::new(),
            progressed: Vec::new(),
        };
        let mut sends = WorktreeSends::default();
        let mut saw_existing = false;
        let result = sends
            .run(&mut api, &request(), |view| {
                if let WorktreeSendView::Failed { existing: Some(found), .. } = view {
                    saw_existing = found.branch == "aiden/fix";
                }
                WorktreeSendDecision::UseExisting
            })
            .expect("reused");
        assert!(saw_existing);
        assert!(result.answered);
        assert_eq!(api.requests[1].base_ref, "release");
        assert!(api.requests[1].from_origin);
        assert_eq!(api.requests[1].branch_name.as_deref(), Some("aiden/fix"));
    }
}
