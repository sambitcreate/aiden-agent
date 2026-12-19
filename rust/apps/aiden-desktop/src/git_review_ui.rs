//! Environment → Review: the change list, frozen per-file diffs, and the commit and push
//! dialogs (`renderer/components/review-panel.tsx`, `git-commit-dialog.tsx`,
//! `git-push-dialog.tsx`), plus the Environment overview's Commit/Push/Compare rows.
//!
//! Every action goes through [`aiden_git`]'s reviewed snapshot: a diff needs the review's
//! authoritative snapshot, a commit needs it again, and a push needs the reviewed head and
//! remote identity. No UI path runs a raw Git command.

use std::path::PathBuf;
use std::sync::mpsc;

use aiden_git::{
    CancelToken, CommitInput, CommitMode, CommitResult, Comparison, ComparisonDiffInput, DiffInput, FileDiff, GitError,
    GitReview, PushCapability, PushInput, PushResult, ReviewFileStatus,
};
use aiden_github::chat_pr_service::{
    ChatPullRequestCreateOutcome, ChatPullRequestDetectResult, ChatPullRequestLinkResult, CreatePullRequestInput,
    DetectAfterPushInput,
};
use aiden_github::chat_pull_requests::{ChatPullRequestAvailability, ChatPullRequestSource, ChatPullRequestView};
use aiden_shell::look::HEADER_BAND;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{SelectSize, hover_border, select_trigger};
use aiden_ui::components::overlay::{
    DialogFrame, DialogLayer, DialogSize, DialogState, MenuEntry, MenuHandlers, MenuItem, dialog, menu,
};
use aiden_ui::focus::FocusExt as _;
use aiden_ui::toast::ToastKind;
use aiden_ui::{Pal, Type};
use rune::{El, TextEdit, Tx, col, el, row, text, text_input};

use crate::app::App;
use crate::hosts::kit;

pub const REVIEW_LIST_KEY: &str = "git-review-list";
pub const REVIEW_REFRESH_KEY: &str = "git-review-refresh";
pub const REVIEW_COMMIT_KEY: &str = "git-review-commit";
pub const REVIEW_PUSH_KEY: &str = "git-review-push";
pub const REVIEW_FILE_ROW_PREFIX: &str = "git-review-file:";
pub const REVIEW_DIFF_KEY: &str = "git-review-diff";
pub const COMMIT_DIALOG_KEY: &str = "git-commit-dialog";
pub const COMMIT_MESSAGE_KEY: &str = "git-commit-message";
pub const COMMIT_MODE_STAGED_KEY: &str = "git-commit-mode-staged";
pub const COMMIT_MODE_ALL_KEY: &str = "git-commit-mode-all";
pub const COMMIT_CONFIRM_KEY: &str = "git-commit-confirm";
pub const PUSH_DIALOG_KEY: &str = "git-push-dialog";
pub const PUSH_DESTINATION_KEY: &str = "git-push-destination";
pub const PUSH_UPSTREAM_KEY: &str = "git-push-upstream";
pub const PUSH_CONFIRM_KEY: &str = "git-push-confirm";
/// NOTE S-final3: "Push & create pull request" and the Pushed state's controls.
pub const PUSH_AND_CREATE_KEY: &str = "git-push-and-create";
pub const PUSHED_STATUS_KEY: &str = "git-pushed-status";
pub const PUSHED_DETECTING_KEY: &str = "git-pushed-detecting";
pub const PUSHED_NONE_KEY: &str = "git-pushed-none";
pub const PUSH_CREATE_PR_KEY: &str = "git-pushed-create-pr";
pub const PUSHED_LINK_PREFIX: &str = "git-pushed-link:";
pub const PR_CREATE_DIALOG_KEY: &str = "git-pr-create-dialog";
pub const PR_CREATE_TITLE_KEY: &str = "git-pr-create-title";
pub const PR_CREATE_BASE_KEY: &str = "git-pr-create-base";
pub const PR_CREATE_DRAFT_KEY: &str = "git-pr-create-draft";
pub const PR_CREATE_BODY_KEY: &str = "git-pr-create-body";
pub const PR_CREATE_CONFIRM_KEY: &str = "git-pr-create-confirm";

/// `host/repository#number`.
pub fn pr_key(view: &ChatPullRequestView) -> String {
    format!("{}/{}#{}", view.host, view.repository, view.number)
}
pub const PUSH_REMOTE_PREFIX: &str = "git-push-remote:";
/// The remote `Select` trigger (`aria-label="Push remote"`).
pub const PUSH_REMOTE_KEY: &str = "git-push-remote";
pub const COMPARE_TARGET_KEY: &str = "git-compare-target";
pub const COMPARE_TARGET_PREFIX: &str = "git-compare-branch:";

/// `motion-safe:animate-spin`: one linear turn a second.
const SPIN: &[rune::Beat] = &[
    rune::Beat::new(0.0).rotate(0.0).easing(rune::Easing::LINEAR),
    rune::Beat::new(1.0).rotate(std::f32::consts::TAU).easing(rune::Easing::LINEAR),
];

/// How often the Review tab rereads Git while it is open (`useGitReview`'s stale time).
const REVIEW_POLL_MS: i64 = 1_500;

/// Review, diff, compare and the open commit/push dialogs.
#[derive(Default)]
pub struct GitPanel {
    /// What opened the commit or push dialog, when it wasn't Review's own button; focus returns
    /// there.
    pub dialog_opener: Option<&'static str>,
    pub review: Option<GitReview>,
    pub review_error: Option<String>,
    pub selected_path: Option<String>,
    pub diff: Option<FileDiff>,
    pub diff_error: Option<String>,
    pub commit_dialog: DialogState,
    pub commit_message: TextEdit,
    /// Whether the commit message holds focus (a focused field takes the `control` fill).
    pub commit_message_focused: bool,
    pub commit_mode_all: bool,
    pub commit_error: Option<String>,
    pub push_dialog: DialogState,
    pub capability: Option<PushCapability>,
    pub push_error: Option<String>,
    pub push_remote: String,
    pub push_destination: TextEdit,
    /// Whether the destination branch field holds focus.
    pub push_destination_focused: bool,
    pub push_destination_initialized: bool,
    pub set_upstream: bool,
    /// The remote `Select`'s open menu and highlighted row.
    pub push_remote_menu_open: bool,
    pub push_remote_menu_highlight: Option<usize>,
    pub compare: Option<Comparison>,
    pub compare_error: Option<String>,
    pub compare_target: String,
    /// When the review was last read (`0` = never).
    pub last_review_ms: i64,
    /// When the push capability was last read.
    pub last_capability_ms: i64,
    /// NOTE S-final3: the commit or push running off the UI thread (`gitApi.commit`/`gitApi.push`
    /// are async in TS; the window stays responsive while hooks and the network run).
    pub job: Option<GitJob>,
    /// NOTE S-final3: the Push dialog's "Pushed" state (`pushedResult`) and its pull-request
    /// follow-up: detection, linked refs and the Create pull request dialog.
    pub pushed: Option<PushedState>,
    pub pr_create: PrCreateUi,
}

/// What a background Git job answers.
pub enum GitJobOutcome {
    Commit(Result<CommitResult, GitError>),
    Push(Result<PushResult, GitError>),
}

/// A commit or push in flight.
pub struct GitJob {
    rx: mpsc::Receiver<GitJobOutcome>,
    /// Cancelled when the app goes away (TS aborts the main-process call with its window).
    pub cancel: CancelToken,
    /// `push(thenCreate)`: open Create pull request once pushed.
    then_create: bool,
    /// The chat the dialog belongs to (`chatId`) and the workspace it pushed.
    chat_id: Option<String>,
    workspace_id: String,
}

/// A background pull-request answer for the Pushed state.
pub enum PrFollowUp {
    Detected(Option<ChatPullRequestDetectResult>),
    Linked { key: String, number: u64, result: Result<ChatPullRequestLinkResult, String> },
    Created(Result<ChatPullRequestCreateOutcome, String>),
}

/// The Push dialog after a push from a chat.
pub struct PushedState {
    pub result: PushResult,
    pub chat_id: String,
    pub workspace_id: String,
    pub detecting: bool,
    pub detect: Option<ChatPullRequestDetectResult>,
    pub linked_refs: Vec<String>,
    rx: Option<mpsc::Receiver<PrFollowUp>>,
    tx: Option<mpsc::Sender<PrFollowUp>>,
}

/// `PullRequestCreateDialog`'s state.
#[derive(Default)]
pub struct PrCreateUi {
    pub dialog: DialogState,
    pub title: TextEdit,
    pub title_focused: bool,
    pub base: String,
    pub base_menu_open: bool,
    pub base_menu_highlight: Option<usize>,
    pub body: TextEdit,
    pub body_focused: bool,
    pub draft: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub base_options: Vec<String>,
}

impl Drop for GitPanel {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.cancel();
        }
    }
}

fn git_service(s: &App) -> std::sync::Arc<aiden_git::GitService> {
    crate::workspace_folder::shared_git_service(s)
}

fn review_folder(s: &App) -> Option<(String, String, PathBuf)> {
    crate::quick_view::active_workspace_info(s)
}

fn status_letter(status: ReviewFileStatus) -> &'static str {
    match status {
        ReviewFileStatus::Added => "A",
        ReviewFileStatus::Conflicted => "U",
        ReviewFileStatus::Copied => "C",
        ReviewFileStatus::Deleted => "D",
        ReviewFileStatus::Modified => "M",
        ReviewFileStatus::Renamed => "R",
        ReviewFileStatus::Untracked => "?",
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn parent_path(path: &str) -> String {
    path.rsplit_once('/').map(|(parent, _)| parent.to_owned()).unwrap_or_default()
}

impl App {
    /// `gitApi.review`: read the workspace review (and the push state when it is absent).
    pub fn git_review_refresh(&mut self) {
        let Some((_, _, folder)) = review_folder(self) else {
            self.git.review = None;
            self.git.review_error = Some("This workspace has no accessible folder.".to_owned());
            return;
        };
        self.environment_ui.git_busy = true;
        self.git.last_review_ms = self.now();
        let service = git_service(self);
        let result = service.review(&folder, None);
        self.environment_ui.git_busy = false;
        match result {
            Ok(review) => {
                self.git.review_error = None;
                let selected = self.git.selected_path.clone();
                self.git.review = Some(review);
                if let Some(path) = selected {
                    if self.git.review.as_ref().is_some_and(|review| review.files.iter().any(|file| file.path == path))
                    {
                        self.git_review_select(&path);
                    } else {
                        self.git.selected_path = None;
                        self.git.diff = None;
                        self.git.diff_error = None;
                    }
                }
                self.git_refresh_capability();
            }
            Err(error) => {
                self.git.review = None;
                self.git.review_error = Some(error.message);
            }
        }
        self.sync();
    }

    /// `gitApi.pushCapability`: the reviewed push state.
    pub fn git_refresh_capability(&mut self) {
        let Some((_, _, folder)) = review_folder(self) else {
            self.git.capability = None;
            return;
        };
        self.git.last_capability_ms = self.now();
        let service = git_service(self);
        match service.push_capability(&folder, None) {
            Ok(capability) => {
                self.git.push_error = None;
                if !self.git.push_destination_initialized
                    && let Some(destination) = &capability.destination_branch
                {
                    self.git.push_destination = TextEdit::new(destination);
                    self.git.push_destination_initialized = true;
                }
                if self.git.push_remote.is_empty()
                    && let Some(suggested) = &capability.suggested_remote
                {
                    self.git.push_remote = suggested.clone();
                }
                self.git.capability = Some(capability);
            }
            Err(error) => {
                self.git.capability = None;
                self.git.push_error = Some(error.message);
            }
        }
    }

    /// Selects a reviewed file and loads its frozen diff.
    pub fn git_review_select(&mut self, path: &str) {
        self.git.selected_path = Some(path.to_owned());
        self.git.diff = None;
        self.git.diff_error = None;
        let Some((_, _, folder)) = review_folder(self) else { return };
        let service = git_service(self);
        if !self.git.compare_target.is_empty() {
            let Some(comparison) = self.git.compare.clone() else { return };
            let input = ComparisonDiffInput {
                expected_head: comparison.expected_head,
                expected_target: comparison.expected_target,
                merge_base: comparison.merge_base,
                path: path.to_owned(),
                target_ref: comparison.target_ref,
            };
            match service.comparison_diff(&folder, &input, None) {
                Ok(diff) => self.git.diff = Some(diff),
                Err(error) => self.git.diff_error = Some(error.message),
            }
            return;
        }
        let Some(snapshot) = self.git.review.as_ref().and_then(|review| review.commit.snapshot.clone()) else {
            self.git.diff_error = Some("This review cannot be frozen safely. Refresh changes.".to_owned());
            return;
        };
        match service.diff(&folder, &DiffInput { expected_snapshot: snapshot, path: path.to_owned() }, None) {
            Ok(diff) => self.git.diff = Some(diff),
            Err(error) => self.git.diff_error = Some(error.message),
        }
    }

    /// Opens the commit dialog on the current review.
    pub fn git_open_commit(&mut self, tx: &mut Tx) {
        if self.git.review.is_none() {
            self.git_review_refresh();
        }
        let Some(review) = self.git.review.clone() else {
            let error = self.git.review_error.clone();
            self.toast_error_now("Aiden could not read the changes.", error.as_deref());
            return;
        };
        if !review.commit.allowed {
            let reason =
                review.commit.reason.clone().unwrap_or_else(|| "These changes cannot be committed.".to_owned());
            self.toast_error_now(&reason, None);
            return;
        }
        self.git_show_commit_dialog(REVIEW_COMMIT_KEY, tx);
    }

    /// Mounts the commit dialog for `opener` on the loaded review, which explains itself when the
    /// snapshot can't be committed.
    pub fn git_show_commit_dialog(&mut self, opener: &'static str, tx: &mut Tx) {
        let Some(review) = self.git.review.as_ref() else { return };
        self.git.commit_mode_all = review.summary.staged_files == 0;
        self.git.commit_error = None;
        self.git.commit_message = TextEdit::default();
        self.git.dialog_opener = Some(opener);
        self.git.commit_dialog.open(&mut self.shell.layers, Some(opener));
        tx.focus(COMMIT_MESSAGE_KEY, false);
    }

    /// `gitApi.commit` for the reviewed snapshot, off the UI thread (hooks may take a while).
    pub fn git_commit(&mut self, _tx: &mut Tx) {
        let (Some(review), Some((workspace_id, _, folder))) = (self.git.review.clone(), review_folder(self)) else {
            return;
        };
        let Some(snapshot) = review.commit.snapshot.clone() else { return };
        let message = self.git.commit_message.text.trim().to_owned();
        if message.is_empty() || self.git.commit_error.is_some() || self.git.job.is_some() {
            return;
        }
        let mode = if self.git.commit_mode_all { CommitMode::All } else { CommitMode::Staged };
        let input = CommitInput { expected_snapshot: snapshot, message, mode };
        let service = git_service(self);
        self.start_git_job(workspace_id, None, false, move |cancel| {
            GitJobOutcome::Commit(service.commit(&folder, &input, Some(cancel)))
        });
    }

    /// Runs `work` on its own thread with `git_busy` set; [`poll`] lands its answer.
    fn start_git_job(
        &mut self,
        workspace_id: String,
        chat_id: Option<String>,
        then_create: bool,
        work: impl FnOnce(&CancelToken) -> GitJobOutcome + Send + 'static,
    ) {
        let (tx, rx) = mpsc::channel();
        let cancel = CancelToken::new();
        let token = cancel.clone();
        let spawned = std::thread::Builder::new().name("aiden-git-action".into()).spawn(move || {
            // The receiver is gone only when the review closed; nobody is left to show the outcome.
            drop(tx.send(work(&token)));
        });
        if spawned.is_err() {
            self.toast_error_now("Aiden could not start the Git operation.", None);
            return;
        }
        self.environment_ui.git_busy = true;
        self.git.job = Some(GitJob { rx, cancel, then_create, chat_id, workspace_id });
        self.sync();
    }

    fn finish_commit(&mut self, result: Result<CommitResult, GitError>, tx: &mut Tx) {
        match result {
            Ok(result) => {
                self.git.commit_dialog.close(&mut self.shell.layers);
                self.toast_now(
                    ToastKind::Success,
                    &format!("Committed \u{201c}{}\u{201d} to {}.", result.subject, result.branch),
                    None,
                );
                if let Some(warning) = result.warning {
                    self.toast_now(ToastKind::Warning, &warning, None);
                }
                self.git_review_refresh();
                if let Some(workspace_id) = self.top_bar_workspace_entry().map(|ws| ws.id.clone()) {
                    self.git_changed(&workspace_id);
                }
                self.refresh_workspace_git_probe();
                tx.focus(self.git.dialog_opener.unwrap_or(REVIEW_COMMIT_KEY), false);
            }
            Err(error) => {
                self.git.commit_error = Some(error.message);
            }
        }
    }

    /// Opens the push dialog on the reviewed push state.
    pub fn git_open_push(&mut self, tx: &mut Tx) {
        self.git_refresh_capability();
        let Some(capability) = self.git.capability.clone() else {
            let error = self.git.push_error.clone();
            self.toast_error_now("Push state unavailable.", error.as_deref());
            return;
        };
        if !capability.allowed {
            let reason =
                capability.reason.clone().unwrap_or_else(|| "This branch cannot be pushed from Aiden.".to_owned());
            self.toast_error_now(&reason, None);
            return;
        }
        self.git_show_push_dialog(REVIEW_PUSH_KEY, tx);
    }

    /// Mounts the push dialog for `opener` on the loaded push state.
    pub fn git_show_push_dialog(&mut self, opener: &'static str, tx: &mut Tx) {
        self.git.push_error = None;
        self.git.set_upstream = true;
        self.git.dialog_opener = Some(opener);
        self.git.push_dialog.open(&mut self.shell.layers, Some(opener));
        tx.focus(PUSH_DESTINATION_KEY, false);
    }

    /// `gitApi.push` for the reviewed head, remote and destination, off the UI thread (pre-push
    /// hooks and the network may take a while). `then_create` is "Push & create pull request".
    pub fn git_push_then(&mut self, then_create: bool) {
        let (Some(capability), Some((workspace_id, _, folder))) = (self.git.capability.clone(), review_folder(self))
        else {
            return;
        };
        if self.git.job.is_some() {
            return;
        }
        let (Some(branch), Some(head)) = (capability.branch.clone(), capability.expected_head.clone()) else { return };
        let Some(identity) = capability.remote_identities.get(&self.git.push_remote).cloned() else { return };
        let destination = self.git.push_destination.text.trim().to_owned();
        if destination.is_empty() {
            self.git.push_error = Some("Enter a valid destination branch.".to_owned());
            return;
        }
        self.git.push_error = None;
        let input = PushInput {
            destination_branch: destination,
            expected_branch: branch,
            expected_head: head,
            expected_remote_identity: identity,
            remote: self.git.push_remote.clone(),
            set_upstream: self.git.set_upstream,
        };
        let service = git_service(self);
        let chat_id = self.open_chat_id().map(str::to_owned);
        self.start_git_job(workspace_id, chat_id, then_create, move |cancel| {
            GitJobOutcome::Push(service.push(&folder, &input, Some(cancel)))
        });
    }

    /// The Push dialog's Push button.
    pub fn git_push(&mut self, _tx: &mut Tx) {
        self.git_push_then(false);
    }

    fn finish_push(&mut self, job: &GitJob, result: Result<PushResult, GitError>, tx: &mut Tx) {
        match result {
            Ok(result) => {
                self.toast_now(
                    ToastKind::Success,
                    &format!("Pushed {} to {}/{}.", result.branch, result.remote, result.destination_branch),
                    None,
                );
                if let Some(warning) = result.warning.clone() {
                    self.toast_now(ToastKind::Warning, &warning, None);
                }
                self.git_review_refresh();
                if let Some(workspace_id) = self.top_bar_workspace_entry().map(|ws| ws.id.clone()) {
                    self.git_changed(&workspace_id);
                }
                self.refresh_workspace_git_probe();
                match job.chat_id.clone() {
                    // Keep the dialog open: the pushed branch may already have a PR to link, or
                    // the person asked to create one.
                    Some(chat_id) => {
                        let can_create = result.pull_request_repository.is_some();
                        let (follow_tx, follow_rx) = mpsc::channel();
                        self.git.pushed = Some(PushedState {
                            result,
                            chat_id,
                            workspace_id: job.workspace_id.clone(),
                            detecting: false,
                            detect: None,
                            linked_refs: Vec::new(),
                            rx: Some(follow_rx),
                            tx: Some(follow_tx),
                        });
                        self.detect_pull_requests();
                        if job.then_create && can_create {
                            self.open_pr_create(tx);
                        } else {
                            tx.focus("git-push-cancel", false);
                        }
                    }
                    None => {
                        self.git.push_dialog.close(&mut self.shell.layers);
                        tx.focus(self.git.dialog_opener.unwrap_or(REVIEW_PUSH_KEY), false);
                    }
                }
            }
            Err(error) => {
                self.git.push_error = Some(error.message);
                self.git_refresh_capability();
            }
        }
    }

    /// `detectPullRequests`: look for an open PR on the pushed branch (off the UI thread).
    fn detect_pull_requests(&mut self) {
        let service = std::sync::Arc::clone(&self.services.github.pr_service);
        let Some(pushed) = self.git.pushed.as_mut() else { return };
        let Some(repository) = pushed.result.pull_request_repository.clone() else {
            pushed.detect = Some(ChatPullRequestDetectResult {
                availability: ChatPullRequestAvailability::Unsupported,
                message: Some(
                    "This push destination cannot be identified for GitHub pull requests. Link an existing PR by URL \
                     from the composer."
                        .to_owned(),
                ),
                retry_at: None,
                matches: Vec::new(),
                refreshed: Vec::new(),
            });
            return;
        };
        let Some(sender) = pushed.tx.clone() else { return };
        pushed.detecting = true;
        let chat_id = pushed.chat_id.clone();
        let input = DetectAfterPushInput {
            workspace_id: pushed.workspace_id.clone(),
            head_branch: pushed.result.destination_branch.clone(),
            expected_head_sha: Some(pushed.result.commit.as_str().into()),
            repository: Some(repository.as_str().into()),
        };
        drop(std::thread::Builder::new().name("aiden-pr-detect".into()).spawn(move || {
            // A closed receiver means the Pushed dialog closed; the result has nowhere to go.
            drop(sender.send(PrFollowUp::Detected(service.detect_after_push(&chat_id, input).ok())));
        }));
    }

    /// "Link PR" on a detected pull request (`pullRequestsApi.linkRef(…, "branch-discovered")`).
    pub fn link_detected_pull_request(&mut self, view: &ChatPullRequestView) {
        let service = std::sync::Arc::clone(&self.services.github.pr_service);
        let Some(pushed) = self.git.pushed.as_ref() else { return };
        let Some(sender) = pushed.tx.clone() else { return };
        let pr_ref = aiden_github::chat_pull_requests::ChatPullRequestRef {
            host: view.host.clone(),
            repository: view.repository.clone(),
            number: view.number,
        };
        let key = pr_key(view);
        let number = view.number;
        let chat_id = pushed.chat_id.clone();
        drop(std::thread::Builder::new().name("aiden-pr-link".into()).spawn(move || {
            let result = service.link_existing(&chat_id, &pr_ref, ChatPullRequestSource::BranchDiscovered);
            // A closed receiver means the Pushed dialog closed; nobody is left to show the result.
            drop(sender.send(PrFollowUp::Linked { key, number, result }));
        }));
    }

    /// Opens "Create pull request" for the pushed branch (`PullRequestCreateDialog`).
    pub fn open_pr_create(&mut self, tx: &mut Tx) {
        let Some(pushed) = self.git.pushed.as_ref() else { return };
        let title = pushed.result.destination_branch.clone();
        let (options, default_base) = match review_folder(self) {
            Some((_, _, folder)) => match git_service(self).branches(&folder, None) {
                Ok(branches) => {
                    let mut names: std::collections::BTreeSet<String> = branches.branches.iter().cloned().collect();
                    for remote in &branches.remote_branches {
                        if let Some((_, short)) = remote.split_once('/')
                            && !short.is_empty()
                        {
                            names.insert(short.to_owned());
                        }
                    }
                    let fallback = branches.info.default_branch.clone().or_else(|| {
                        branches
                            .remote_branches
                            .iter()
                            .find(|name| name.ends_with("/main") || name.ends_with("/master"))
                            .and_then(|name| name.split_once('/').map(|(_, short)| short.to_owned()))
                    });
                    (names.into_iter().collect(), fallback)
                }
                Err(_) => (Vec::new(), None),
            },
            None => (Vec::new(), None),
        };
        let ui = &mut self.git.pr_create;
        ui.title = TextEdit::new(title);
        ui.base = default_base.clone().unwrap_or_default();
        ui.base_options = options;
        if let Some(base) = default_base
            && !ui.base_options.contains(&base)
        {
            ui.base_options.push(base);
            ui.base_options.sort();
        }
        ui.body = TextEdit::default();
        ui.draft = false;
        ui.busy = false;
        ui.error = None;
        ui.base_menu_open = false;
        ui.dialog.open(&mut self.shell.layers, Some(PUSH_CREATE_PR_KEY));
        tx.focus(PR_CREATE_TITLE_KEY, false);
    }

    /// `pullRequestsApi.create` (off the UI thread).
    pub fn create_pull_request(&mut self) {
        let service = std::sync::Arc::clone(&self.services.github.pr_service);
        let Some(pushed) = self.git.pushed.as_ref() else { return };
        let Some(sender) = pushed.tx.clone() else { return };
        let ui = &self.git.pr_create;
        let title = ui.title.text.trim().to_owned();
        if ui.busy || title.is_empty() || ui.base.is_empty() {
            return;
        }
        let body = ui.body.text.trim().to_owned();
        let input = CreatePullRequestInput {
            workspace_id: pushed.workspace_id.clone(),
            title,
            body: (!body.is_empty()).then_some(body),
            base_branch: ui.base.clone(),
            head_branch: pushed.result.destination_branch.clone(),
            expected_head_sha: Some(pushed.result.commit.as_str().into()),
            repository: pushed.result.pull_request_repository.as_deref().map(Into::into),
            draft: ui.draft,
        };
        let chat_id = pushed.chat_id.clone();
        self.git.pr_create.busy = true;
        self.git.pr_create.error = None;
        drop(std::thread::Builder::new().name("aiden-pr-create".into()).spawn(move || {
            // A closed receiver means the Pushed dialog closed; nobody is left to show the result.
            drop(sender.send(PrFollowUp::Created(service.create(&chat_id, input))));
        }));
    }

    fn land_follow_up(&mut self, event: PrFollowUp, tx: &mut Tx) {
        match event {
            PrFollowUp::Detected(result) => {
                if let Some(pushed) = self.git.pushed.as_mut() {
                    pushed.detecting = false;
                    pushed.detect = result;
                }
                crate::github_pr::chat_links_changed(self);
            }
            PrFollowUp::Linked { key, number, result } => match result {
                Ok(ChatPullRequestLinkResult::Ok { .. }) => {
                    if let Some(pushed) = self.git.pushed.as_mut() {
                        pushed.linked_refs.push(key);
                    }
                    self.toast_now(ToastKind::Success, &format!("Linked pull request #{number} to this chat."), None);
                    crate::github_pr::chat_links_changed(self);
                }
                Ok(ChatPullRequestLinkResult::Err { message }) => self.toast_error_now(&message, None),
                Err(message) => self.toast_error_now(
                    if message.is_empty() { "The pull request could not be linked." } else { &message },
                    None,
                ),
            },
            PrFollowUp::Created(result) => {
                self.git.pr_create.busy = false;
                match result {
                    Ok(ChatPullRequestCreateOutcome::Created { pull_request }) => {
                        self.git.pr_create.dialog.close(&mut self.shell.layers);
                        self.git.push_dialog.close(&mut self.shell.layers);
                        self.git.pushed = None;
                        self.toast_now(
                            ToastKind::Success,
                            &format!("Pull request #{} created and linked.", pull_request.number),
                            None,
                        );
                        crate::github_pr::chat_links_changed(self);
                        tx.focus(self.git.dialog_opener.unwrap_or(REVIEW_PUSH_KEY), false);
                    }
                    Ok(ChatPullRequestCreateOutcome::Ambiguous { .. }) => {
                        self.git.pr_create.error = Some(
                            "GitHub reported more than one matching pull request \u{2014} choose it under Pull \
                             Requests in the composer."
                                .to_owned(),
                        );
                    }
                    Ok(ChatPullRequestCreateOutcome::Pending { message })
                    | Ok(ChatPullRequestCreateOutcome::Failed { message }) => {
                        self.git.pr_create.error = Some(message);
                    }
                    Err(message) => {
                        self.git.pr_create.error = Some(if message.is_empty() {
                            "The pull request could not be created.".to_owned()
                        } else {
                            message
                        });
                    }
                }
            }
        }
    }

    /// Closes the Push dialog (and its Pushed state) unless a push is running.
    pub fn close_push_dialog(&mut self) {
        if self.git.job.is_some() {
            return;
        }
        self.git.push_dialog.close(&mut self.shell.layers);
        self.git.pr_create.dialog.close(&mut self.shell.layers);
        self.git.pushed = None;
        self.sync();
    }

    /// `gitApi.compare`: the selected branch against the merge base.
    pub fn git_compare(&mut self) {
        let target = self.git.compare_target.trim().to_owned();
        if target.is_empty() {
            return;
        }
        let Some((_, _, folder)) = review_folder(self) else { return };
        let service = git_service(self);
        match service.compare(&folder, &format!("refs/heads/{target}"), None) {
            Ok(comparison) => {
                self.git.compare_error = None;
                self.git.compare = Some(comparison);
                self.git.selected_path = None;
                self.git.diff = None;
            }
            Err(error) => {
                self.git.compare = None;
                self.git.compare_error = Some(error.message);
            }
        }
        self.sync();
    }

    /// Switches Review back to the working tree (leaving Compare).
    pub fn git_compare_clear(&mut self) {
        self.git.compare = None;
        self.git.compare_target.clear();
        self.git.compare_error = None;
        self.git.selected_path = None;
        self.git.diff = None;
        self.sync();
    }
}

/// Lands a finished commit/push and the Pushed state's pull-request answers; wakes the UI while
/// one runs. NOTE S-final3.
fn poll_jobs(s: &mut App, tx: &mut Tx) -> bool {
    let mut changed = false;
    let outcome = match s.git.job.as_ref().map(|job| job.rx.try_recv()) {
        Some(Ok(outcome)) => Some(outcome),
        Some(Err(mpsc::TryRecvError::Disconnected)) => Some(GitJobOutcome::Commit(Err(GitError::new(
            aiden_git::GitErrorCode::CommandFailed,
            "The Git operation stopped.",
        )))),
        _ => None,
    };
    if let Some(outcome) = outcome
        && let Some(job) = s.git.job.take()
    {
        s.environment_ui.git_busy = false;
        match outcome {
            GitJobOutcome::Commit(result) => s.finish_commit(result, tx),
            GitJobOutcome::Push(result) => s.finish_push(&job, result, tx),
        }
        s.sync();
        changed = true;
    }
    let mut events = Vec::new();
    if let Some(rx) = s.git.pushed.as_ref().and_then(|pushed| pushed.rx.as_ref()) {
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
    }
    for event in events {
        s.land_follow_up(event, tx);
        changed = true;
    }
    if changed {
        s.sync();
    }
    let waiting =
        s.git.job.is_some() || s.git.pushed.as_ref().is_some_and(|pushed| pushed.detecting) || s.git.pr_create.busy;
    if waiting {
        tx.wake_after(std::time::Duration::from_millis(16));
    }
    changed
}

/// Polls Review while its tab or a dialog is visible.
pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let mut changed = poll_jobs(s, tx);
    let review_visible =
        s.environment_ui.tools_open && s.environment_ui.active_tab == crate::environment_ui::EnvironmentTab::Review;
    let dialog_visible = s.git.commit_dialog.open || s.git.push_dialog.open;
    if (!review_visible && !dialog_visible) || s.git.job.is_some() {
        return changed;
    }
    let now = s.now();
    if now.saturating_sub(s.git.last_review_ms) >= REVIEW_POLL_MS && review_folder(s).is_some() {
        s.git_review_refresh();
        changed = true;
    }
    if dialog_visible && s.git.pushed.is_none() && now.saturating_sub(s.git.last_capability_ms) >= REVIEW_POLL_MS {
        s.git_refresh_capability();
        changed = true;
    }
    changed
}

/// The Review tab body: tabs, the reviewed file list and the selected diff.
pub fn review_body(s: &App) -> El {
    let (p, t, _) = kit(s);
    if s.environment_ui.review_subtab == crate::environment_ui::ReviewSubtab::Compare {
        return compare_body(s, &p, &t);
    }
    let mut list = col().key(REVIEW_LIST_KEY).role("list").label("Changes").w_full().gap(1.0);
    let Some(review) = &s.git.review else {
        let message = s.git.review_error.as_deref().unwrap_or("Loading changes\u{2026}");
        return col().w_full().gap(8.0).padding(12.0).child(text(message).font(t.small).color(p.text2));
    };
    let branch = review.branch.clone().unwrap_or_else(|| "current branch".to_owned());
    let commit_disabled = !review.commit.allowed;
    let commit = Button::<App>::new(REVIEW_COMMIT_KEY, "Commit")
        .variant(Variant::Accent)
        .size(Size::Small)
        .disabled(commit_disabled)
        .on_press(|s: &mut App, tx| s.git_open_commit(tx))
        .build(&p, &t);
    let push = Button::<App>::new(REVIEW_PUSH_KEY, "Push")
        .variant(Variant::Bar)
        .size(Size::Small)
        .disabled(!s.git.capability.as_ref().is_some_and(|capability| capability.allowed))
        .on_press(|s: &mut App, tx| s.git_open_push(tx))
        .build(&p, &t);
    let refresh = Button::<App>::new(REVIEW_REFRESH_KEY, "Refresh")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .on_press(|s: &mut App, _| s.git_review_refresh())
        .build(&p, &t);
    let header = row()
        .w_full()
        .gap(6.0)
        .items_center()
        .child(text(branch.clone()).font(t.small_strong).color(p.text).truncate())
        .child(el().grow(1.0))
        .child(refresh)
        .child(push)
        .child(commit);
    if review.files.is_empty() {
        // `review-panel.tsx`'s clean state: a green check pill, a strong title and the secondary
        // promise that new edits appear here.
        let green = p.status(aiden_ui::pal::Tone::Green);
        list = list.child(
            col()
                .key("git-review-clean")
                .w_full()
                .items_center()
                .justify_center()
                .gap(8.0)
                .px(24.0)
                .py(24.0)
                .child(
                    el().size(36.0, 36.0)
                        .radius(RADII.pill)
                        .fill(green.surface)
                        .items_center()
                        .justify_center()
                        .child(rune::icon(&aiden_icons::lucide::CHECK, 18.0).color(green.ink).a11y_hidden()),
                )
                .child(text("Working tree is clean").font(t.strong).color(p.text))
                .child(
                    text("New edits will appear here without moving you away from the conversation.")
                        .font(t.small)
                        .color(p.text2)
                        .max_w(384.0)
                        .wrap(),
                ),
        );
    }
    for file in &review.files {
        let path = file.path.clone();
        let selected = s.git.selected_path.as_deref() == Some(path.as_str());
        let mut label = String::new();
        let parent = parent_path(&path);
        if !parent.is_empty() {
            label.push_str(&parent);
            label.push('/');
        }
        label.push_str(file_name(&path));
        let mut row_el =
            row()
                .key(format!("{REVIEW_FILE_ROW_PREFIX}{path}"))
                .role("button")
                .label(format!("{} {}", status_letter(file.status), label))
                .w_full()
                .gap(6.0)
                .padding(7.0)
                .radius(RADII.control)
                .fill(if selected { p.list_selection } else { p.window_base })
                .focus_selected(selected)
                .on_press({
                    let path = path.clone();
                    move |s: &mut App| s.git_review_select(&path)
                })
                .child(
                    text(status_letter(file.status))
                        .font(t.mini)
                        .color(if file.status == ReviewFileStatus::Conflicted { p.support[0].fill } else { p.text3 }),
                )
                .child(text(label).font(t.small).color(p.text).truncate());
        let stats = format!("+{} \u{2212}{}", file.additions.unwrap_or(0), file.deletions.unwrap_or(0));
        row_el = row_el.child(el().grow(1.0)).child(text(stats).font(t.mini).color(p.text3));
        list = list.child(row_el);
    }
    let summary = format!(
        "{} {} \u{00b7} +{} \u{2212}{}",
        review.summary.file_count,
        if review.summary.file_count == 1 { "file" } else { "files" },
        review.summary.additions,
        review.summary.deletions
    );
    let mut body = col()
        .key("environment-review-changes")
        .role("tabpanel")
        .label("Changes")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(8.0)
        .padding(12.0)
        .child(header)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .items_center()
                .child(text(summary).font(t.mini).color(p.text3))
                .child(el().grow(1.0))
                .child(text(format!("HEAD \u{00b7} {}", branch)).font(t.mini).color(p.text3)),
        )
        .child(list);
    // A clean tree's commit reason restates the empty state; React shows only the empty state.
    if let Some(reason) = review.commit.reason.as_ref().filter(|_| !review.files.is_empty()) {
        body = body.child(text(reason.clone()).font(t.small).color(p.support[2].fill));
    } else if let Some(error) = &s.git.review_error {
        body = body.child(text(error.clone()).font(t.small).color(p.support[2].fill));
    }
    if s.git.selected_path.is_some() {
        body = body.child(diff_pane(s));
    }
    body
}

fn diff_pane(s: &App) -> El {
    let (p, t, _) = kit(s);
    let mut pane = col()
        .key(REVIEW_DIFF_KEY)
        .role("region")
        .label("File diff")
        .w_full()
        .gap(0.0)
        .radius(RADII.control)
        .fill(p.control)
        .padding(8.0);
    if let Some(error) = &s.git.diff_error {
        return pane.child(text(error.clone()).font(t.small).color(p.support[2].fill));
    }
    let Some(diff) = &s.git.diff else {
        return pane.child(text("Loading diff\u{2026}").font(t.small).color(p.text2));
    };
    if diff.binary {
        return pane
            .child(text("Binary file").font(t.small_strong).color(p.text))
            .child(text(diff.path.clone()).font(t.small).color(p.text2));
    }
    for (lines, line) in diff.patch.lines().enumerate() {
        if lines >= 220 {
            pane = pane.child(text("\u{2026}").font(t.mini).color(p.text3));
            break;
        }
        let (color, weight) = if line.starts_with("+++") || line.starts_with("---") {
            (p.text3, t.mini)
        } else if line.starts_with('+') {
            (p.support[1].fill, t.mini)
        } else if line.starts_with('-') {
            (p.support[0].fill, t.mini)
        } else if line.starts_with("@@") {
            (p.text2, t.mini)
        } else {
            (p.text3, t.mini)
        };
        pane = pane.child(text(line.to_owned()).font(weight).color(color));
    }
    if diff.truncated {
        pane = pane.child(text("Diff truncated by Aiden.").font(t.mini).color(p.text3));
    }
    pane
}

fn compare_body(s: &App, p: &Pal, t: &Type) -> El {
    let mut body = col()
        .key("environment-review-compare")
        .role("tabpanel")
        .label("Compare")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(8.0)
        .padding(12.0);
    let branches = &s.environment_ui.git_probe.branches;
    let mut choices = col().role("listbox").label("Compare with branch").gap(2.0);
    for branch in branches.iter().filter(|branch| branch.as_str() != "main") {
        let selected = s.git.compare_target == *branch;
        choices = choices.child(
            row()
                .key(format!("{COMPARE_TARGET_PREFIX}{branch}"))
                .role("button")
                .label(format!("Compare with {branch}"))
                .w_full()
                .padding(6.0)
                .radius(RADII.control)
                .fill(if selected { p.list_selection } else { p.window_base })
                .focus_selected(selected)
                .on_press({
                    let branch = branch.clone();
                    move |s: &mut App| {
                        s.git.compare_target = branch.clone();
                        s.git_compare();
                    }
                })
                .child(text(branch.clone()).font(t.small).color(p.text).truncate()),
        );
    }
    body = body.child(text("Compare with a local or last-fetched branch").font(t.small_strong).color(p.text));
    body = body.child(choices);
    if let Some(error) = &s.git.compare_error {
        body = body.child(text(error.clone()).font(t.small).color(p.support[2].fill));
    }
    let Some(comparison) = &s.git.compare else { return body };
    body = body.child(
        text(format!(
            "{} ahead, {} behind \u{00b7} base {}",
            comparison.ahead,
            comparison.behind,
            comparison.merge_base.chars().take(8).collect::<String>()
        ))
        .font(t.mini)
        .color(p.text3),
    );
    let mut files = col().key(REVIEW_LIST_KEY).role("list").label("Compared files").w_full().gap(1.0);
    for file in &comparison.files {
        let path = file.path.clone();
        let selected = s.git.selected_path.as_deref() == Some(path.as_str());
        files = files.child(
            row()
                .key(format!("{REVIEW_FILE_ROW_PREFIX}{path}"))
                .role("button")
                .label(format!("{} {path}", status_letter(file.status)))
                .w_full()
                .gap(6.0)
                .padding(7.0)
                .radius(RADII.control)
                .fill(if selected { p.list_selection } else { p.window_base })
                .focus_selected(selected)
                .on_press({
                    let path = path.clone();
                    move |s: &mut App| s.git_review_select(&path)
                })
                .child(text(status_letter(file.status)).font(t.mini).color(p.text3))
                .child(text(path).font(t.small).color(p.text).truncate()),
        );
    }
    body = body.child(files);
    if s.git.selected_path.is_some() {
        body = body.child(diff_pane(s));
    }
    body
}

/// The Commit dialog.
pub fn commit_dialog(s: &App) -> El {
    let (p, t, m) = kit(s);
    let review = s.git.review.as_ref();
    let branch = review.and_then(|review| review.branch.clone()).unwrap_or_else(|| "current branch".to_owned());
    let description =
        format!("Commit the reviewed snapshot to {branch}. Git hooks and signing settings apply; push stays separate.");
    let staged_files = review.map(|review| review.summary.staged_files).unwrap_or(0);
    let staged_available = staged_files > 0;
    let all_selected = s.git.commit_mode_all || !staged_available;
    let busy = s.environment_ui.git_busy;
    // `Textarea` (`rows=3`, `min-h-20 max-h-40`) under its `Label`, autofocused as in React.
    let message_field = text_input(&s.git.commit_message, t.regular)
        .key(COMMIT_MESSAGE_KEY)
        .role("textbox")
        .label("Commit message")
        .placeholder("Describe this change", p.text2)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .spellcheck(true)
        .grow(1.0)
        .on_edit(|s: &mut App| &mut s.git.commit_message)
        .no_focus_ring()
        .on_focus_change(|s: &mut App, on: bool, _tx: &mut Tx| s.git.commit_message_focused = on)
        .autofocus();
    let mut message_shell = row()
        .key(format!("{COMMIT_MESSAGE_KEY}-shell"))
        .w_full()
        .min_h(80.0)
        .max_h(160.0)
        .px(12.0)
        .py(8.0)
        .radius(RADII.control)
        .border(1.0, p.border_field)
        .hover_border(aiden_ui::components::field::hover_border(&p))
        .fill(if s.git.commit_message_focused { p.control } else { p.input })
        .focus_within_flat()
        .child(message_field);
    if busy {
        message_shell = message_shell.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true);
    }
    let message =
        col().w_full().gap(6.0).child(text("Commit message").font(t.strong).color(p.text)).child(message_shell);
    let selection_description = |all: bool| {
        if all {
            format!(
                "{} changed {}, including untracked files.",
                review.map(|review| review.summary.file_count).unwrap_or(0),
                if review.map(|review| review.summary.file_count) == Some(1) { "file" } else { "files" }
            )
        } else {
            format!(
                "{staged_files} staged {}; unstaged portions stay in the working tree.",
                if staged_files == 1 { "file" } else { "files" }
            )
        }
    };
    // `RadioGroup` of well cards: `rounded-control bg-well px-3 py-2.5`, `list-selection` when
    // checked, `list-hover` on hover, `opacity-45` when unavailable.
    let mode_card = |key: &'static str, title: &'static str, all: bool, enabled: bool| {
        let checked = all_selected == all;
        let description = selection_description(all);
        let mut card = row()
            .key(key)
            .role("radio")
            .label(format!("{title} {description}"))
            .checked(checked)
            .focus_selected(checked)
            .focusable(enabled && !busy)
            .w_full()
            .items_start()
            .gap(8.0)
            .px(12.0)
            .py(10.0)
            .radius(RADII.control)
            .fill(if checked { p.list_selection } else { p.well })
            .focus_default(&p)
            .child(el().pt(2.0).child(aiden_ui::components::controls::radio_dot(checked, &p)))
            .child(
                col()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(title).font(t.regular).color(p.text))
                    .child(text(description).font(t.small).color(p.text2).wrap()),
            );
        if enabled && !busy {
            card =
                card.hover_fill(if checked { p.list_selection } else { p.list_hover }).on_press(move |s: &mut App| {
                    s.git.commit_mode_all = all;
                    s.sync();
                });
        } else {
            card = card.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true);
        }
        card
    };
    let allowed = review.is_some_and(|review| review.commit.allowed);
    let mut body = col().w_full().gap(16.0);
    if allowed {
        body = body.child(message).child(
            col()
                .role("radiogroup")
                .label("Changes to include")
                .gap(8.0)
                .child(mode_card(COMMIT_MODE_STAGED_KEY, "Staged changes only", false, staged_available))
                .child(mode_card(COMMIT_MODE_ALL_KEY, "All current changes", true, true)),
        );
    }
    // React's single status line: busy (blue), else the blocking reason (warning), else the error.
    let disabled_reason = if busy { None } else { review.and_then(|review| review.commit.reason.clone()) };
    if busy {
        body = body.child(status_callout(
            &aiden_icons::lucide::REFRESH_CW,
            "Creating an immutable local commit\u{2026}".to_owned(),
            aiden_ui::pal::Tone::Accent,
            &p,
            &t,
        ));
    } else if let Some(reason) = disabled_reason.clone() {
        body = body.child(status_callout(
            &aiden_icons::lucide::CIRCLE_ALERT,
            reason,
            aiden_ui::pal::Tone::Warning,
            &p,
            &t,
        ));
    } else if let Some(error) = &s.git.commit_error {
        body = body.child(
            status_callout(&aiden_icons::lucide::CIRCLE_ALERT, error.clone(), aiden_ui::pal::Tone::Red, &p, &t)
                .role("alert"),
        );
    }
    let disabled = busy
        || disabled_reason.is_some()
        || s.git.commit_message.text.trim().is_empty()
        || review.and_then(|review| review.commit.snapshot.as_ref()).is_none()
        || (!all_selected && !staged_available);
    // `dismissDisabled={busy}` and `confirmHidden={!review.commit.allowed}`.
    let mut footer = row().w_full().justify_end().gap(6.0).child(
        Button::<App>::new("git-commit-cancel", "Cancel")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .disabled(busy)
            .on_press(|s: &mut App, _| {
                s.git.commit_dialog.close(&mut s.shell.layers);
                s.sync();
            })
            .build(&p, &t),
    );
    if allowed {
        footer = footer.child(
            Button::<App>::new(COMMIT_CONFIRM_KEY, if busy { "Committing\u{2026}" } else { "Commit" })
                .variant(Variant::Accent)
                .size(Size::Small)
                .disabled(disabled)
                .on_press(|s: &mut App, tx| s.git_commit(tx))
                .build(&p, &t),
        );
    }
    dialog(
        DialogFrame {
            key: COMMIT_DIALOG_KEY,
            title: "Commit changes",
            description: Some(&description),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &s.git.commit_dialog,
        body,
        Some(footer),
        // `dismissDisabled={busy}`.
        |s: &mut App, _| {
            if s.git.job.is_none() {
                s.git.commit_dialog.close(&mut s.shell.layers);
            }
        },
        &m,
        &p,
        &t,
    )
}

/// React's compact `Callout` (`flex-row gap-2 rounded-control px-3 py-2 text-small`): a 16 px icon
/// and the message on the tone's status surface, in its status ink.
fn status_callout(icon: &'static rune::Icon, message: String, tone: aiden_ui::pal::Tone, p: &Pal, t: &Type) -> El {
    let ink = p.status(tone);
    row()
        .role("status")
        .w_full()
        .items_start()
        .gap(8.0)
        .px(12.0)
        .py(8.0)
        .radius(RADII.control)
        .fill(ink.surface)
        .child(el().pt(2.0).child(rune::icon(icon, 16.0).color(ink.ink).a11y_hidden()))
        .child(text(message).font(t.small).color(ink.ink).min_w(0.0).grow(1.0).wrap())
}

/// The Push dialog.
pub fn push_dialog(s: &App) -> El {
    let (p, t, m) = kit(s);
    let capability = s.git.capability.as_ref();
    let busy = s.environment_ui.git_busy;
    let description = format!(
        "Push the reviewed {} commit. Aiden uses a normal non-force push and does not fetch first.",
        capability.and_then(|capability| capability.branch.clone()).unwrap_or_else(|| "current branch".to_owned())
    );
    let field_label = |s: &str| text(s.to_owned()).font(t.strong).color(p.text);
    let mut body = col().w_full().gap(16.0);
    let pushed = s.git.pushed.as_ref();
    let allowed = capability.is_some_and(|capability| capability.allowed) && pushed.is_none();
    if let Some(pushed) = pushed {
        body = body.child(pushed_body(s, pushed, &p, &t));
    } else if let Some(capability) = capability.filter(|capability| capability.allowed) {
        // `Select` of remotes.
        let open = !busy && s.git.push_remote_menu_open;
        let mut remote_field = col().w_full().gap(6.0).child(field_label("Remote")).child(select_trigger(
            PUSH_REMOTE_KEY,
            "Push remote",
            if s.git.push_remote.is_empty() { "Choose remote" } else { &s.git.push_remote },
            open,
            (SelectSize::Default, busy),
            |s: &mut App| {
                s.git.push_remote_menu_open = !s.git.push_remote_menu_open;
                s.git.push_remote_menu_highlight = None;
            },
            &p,
            &t,
        ));
        if open {
            let entries: Vec<MenuEntry> = capability
                .remotes
                .iter()
                .map(|remote| MenuEntry::Radio {
                    item: MenuItem::new(remote, remote),
                    checked: *remote == s.git.push_remote,
                })
                .collect();
            remote_field = remote_field.child(menu(
                &format!("{PUSH_REMOTE_KEY}-menu"),
                PUSH_REMOTE_KEY,
                &entries,
                s.git.push_remote_menu_highlight,
                MenuHandlers {
                    select: std::rc::Rc::new(|s: &mut App, id: &str, tx: &mut Tx| {
                        s.git.push_remote = id.to_owned();
                        s.git.push_remote_menu_open = false;
                        s.git.push_remote_menu_highlight = None;
                        tx.focus(PUSH_REMOTE_KEY, true);
                        s.sync();
                    }),
                    highlight: std::rc::Rc::new(|s: &mut App, row: Option<usize>| {
                        s.git.push_remote_menu_highlight = row;
                    }),
                    dismiss: Box::new(|s: &mut App, _tx: &mut Tx| {
                        s.git.push_remote_menu_open = false;
                        s.git.push_remote_menu_highlight = None;
                    }),
                },
                &m,
                &p,
                &t,
            ));
        }
        // `Input` (no spellcheck or autocorrect).
        let destination_field = text_input(&s.git.push_destination, t.regular)
            .key(PUSH_DESTINATION_KEY)
            .role("textbox")
            .label("Destination branch")
            .single_line()
            .caret(p.text, p.list_selection)
            .color(p.text)
            .grow(1.0)
            .on_edit(|s: &mut App| &mut s.git.push_destination)
            .no_focus_ring()
            .on_focus_change(|s: &mut App, on: bool, _tx: &mut Tx| s.git.push_destination_focused = on);
        let mut destination_shell = row()
            .key(format!("{PUSH_DESTINATION_KEY}-shell"))
            .w_full()
            .items_center()
            .h(32.0)
            .px(12.0)
            .radius(RADII.control)
            .border(1.0, p.border_field)
            .hover_border(hover_border(&p))
            .fill(if s.git.push_destination_focused { p.control } else { p.input })
            .focus_within_flat()
            .child(destination_field);
        if busy {
            destination_shell = destination_shell.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true);
        }
        let destination = col().w_full().gap(6.0).child(field_label("Destination branch")).child(destination_shell);
        // `grid-cols-[minmax(0,0.8fr)_minmax(0,1.2fr)] gap-3`.
        body = body.child(
            row()
                .w_full()
                .gap(12.0)
                .items_start()
                .child(col().min_w(0.0).w(0.0).grow(0.8).child(remote_field))
                .child(col().min_w(0.0).w(0.0).grow(1.2).child(destination)),
        );
        // The upstream `Switch` in a well label row.
        let toggle_upstream = |s: &mut App| {
            if !s.environment_ui.git_busy {
                s.git.set_upstream = !s.git.set_upstream;
                s.sync();
            }
        };
        body = body.child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .px(12.0)
                .py(10.0)
                .radius(RADII.control)
                .fill(p.well)
                .on_press(toggle_upstream)
                .child(
                    col()
                        .min_w(0.0)
                        .grow(1.0)
                        .pr(12.0)
                        .gap(2.0)
                        .child(text("Remember as upstream").font(t.regular).color(p.text))
                        .child(
                            text(
                                "Future ahead/behind counts use the last-fetched tracking ref. Aiden still never \
                                 fetches implicitly.",
                            )
                            .font(t.small)
                            .color(p.text2)
                            .wrap(),
                        ),
                )
                .child(switch(
                    PUSH_UPSTREAM_KEY,
                    "Remember destination as upstream",
                    s.git.set_upstream,
                    toggle_upstream,
                    &p,
                )),
        );
        body = body.child(
            row().w_full().px(12.0).py(8.0).radius(RADII.control).fill(p.well).child(
                text("Pre-push hooks and configured Git authentication may run. Force push and submodule recursion are never used.")
                    .font(t.small)
                    .color(p.text2).w_full().wrap(),
            ),
        );
        // NOTE S-final3: `{chatId ? <Button>Push & create pull request</Button> : null}`.
        if s.open_chat_id().is_some() {
            body = body.child(
                row().w_full().justify_end().child(
                    Button::<App>::new(PUSH_AND_CREATE_KEY, "Push & create pull request")
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .icon(&aiden_icons::lucide::GIT_PULL_REQUEST)
                        .disabled(push_disabled(s))
                        .on_press(|s: &mut App, _| s.git_push_then(true))
                        .build(&p, &t),
                ),
            );
        }
    }
    let disabled_reason =
        if busy || pushed.is_some() { None } else { capability.and_then(|capability| capability.reason.clone()) };
    if busy {
        body = body.child(status_callout(
            &aiden_icons::lucide::CLOUD_UPLOAD,
            "Pushing the frozen commit\u{2026} Workspace switching and dismissal stay locked.".to_owned(),
            aiden_ui::pal::Tone::Accent,
            &p,
            &t,
        ));
    } else if let Some(reason) = disabled_reason.clone() {
        body = body.child(status_callout(
            &aiden_icons::lucide::CIRCLE_ALERT,
            reason,
            aiden_ui::pal::Tone::Warning,
            &p,
            &t,
        ));
    } else if let Some(error) = s.git.push_error.as_ref().filter(|_| pushed.is_none()) {
        body = body.child(
            status_callout(&aiden_icons::lucide::CIRCLE_ALERT, error.clone(), aiden_ui::pal::Tone::Red, &p, &t)
                .role("alert"),
        );
    }
    let disabled = push_disabled(s);
    // `cancelLabel ?? (confirmHidden ? "Close" : "Cancel")`.
    let mut footer = row().w_full().justify_end().gap(6.0).child(
        Button::<App>::new("git-push-cancel", if allowed { "Cancel" } else { "Close" })
            .variant(Variant::Transparent)
            .size(Size::Small)
            .disabled(busy)
            .on_press(|s: &mut App, _| s.close_push_dialog())
            .build(&p, &t),
    );
    if allowed {
        footer = footer.child(
            Button::<App>::new(PUSH_CONFIRM_KEY, if busy { "Pushing\u{2026}" } else { "Push" })
                .variant(Variant::Accent)
                .size(Size::Small)
                .disabled(disabled)
                .on_press(|s: &mut App, tx| s.git_push(tx))
                .build(&p, &t),
        );
    }
    let (title, description) = if pushed.is_some() {
        ("Pushed", "Link the pull request for this branch, or create one.".to_owned())
    } else {
        ("Push branch", description)
    };
    dialog(
        DialogFrame {
            key: PUSH_DIALOG_KEY,
            title,
            description: Some(&description),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &s.git.push_dialog,
        body.busy(busy),
        Some(footer),
        |s: &mut App, _| s.close_push_dialog(),
        &m,
        &p,
        &t,
    )
}

/// The Environment overview rows: Commit, Push and Compare, mirroring
/// `ChangesRows`' actions (`environment-overview.tsx`).
pub fn overview_rows(s: &App) -> Option<El> {
    let (p, t, _) = kit(s);
    if !s.environment_ui.git_probe.is_repo {
        return None;
    }
    let review = s.git.review.as_ref();
    let changed = review.map(|review| review.summary.file_count).unwrap_or(0) > 0;
    let commit = Button::<App>::new("environment-overview-commit", "Commit")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .disabled(review.is_none_or(|review| !review.commit.allowed))
        .on_press(|s: &mut App, tx| s.git_open_commit(tx))
        .build(&p, &t);
    let push = Button::<App>::new("environment-overview-push", "Push")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .disabled(!s.git.capability.as_ref().is_some_and(|capability| capability.allowed))
        .on_press(|s: &mut App, tx| s.git_open_push(tx))
        .build(&p, &t);
    let compare = Button::<App>::new("environment-overview-compare", "Compare branch")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .on_press(|s: &mut App, tx| {
            s.environment_ui.tools_open = true;
            s.environment_ui.select_tab(crate::environment_ui::EnvironmentTab::Review);
            s.set_review_mode(crate::environment_ui::ReviewSubtab::Compare);
            s.git_review_refresh();
            tx.focus(COMPARE_TARGET_KEY, false);
        })
        .build(&p, &t);
    let summary = review.map_or_else(
        || "Changes unavailable".to_owned(),
        |review| {
            format!(
                "{} files \u{00b7} +{} \u{2212}{}",
                review.summary.file_count, review.summary.additions, review.summary.deletions
            )
        },
    );
    Some(
        col()
            .key("environment-overview-git")
            .role("group")
            .label("Working tree")
            .w_full()
            .gap(3.0)
            .child(
                row()
                    .w_full()
                    .gap(4.0)
                    .items_center()
                    .child(text(summary).font(t.small).color(if changed { p.text } else { p.text3 }).truncate())
                    .child(el().grow(1.0))
                    .child(commit)
                    .child(push),
            )
            .child(compare),
    )
}

/// Dialogs mounted with the other workspace surfaces.
pub fn dialogs(s: &App) -> Vec<El> {
    // NOTE R-sched-A2: `aiden_ui::dialog` always renders, so only an open dialog mounts (a
    // closed Push branch dialog took focus at launch and blocked onboarding in every e2e).
    let mut out = Vec::new();
    if s.git.commit_dialog.open {
        out.push(commit_dialog(s));
    }
    if s.git.push_dialog.open {
        out.push(push_dialog(s));
    }
    if s.git.pr_create.dialog.open && s.git.pushed.is_some() {
        out.push(pr_create_dialog(s));
    }
    out
}

/// The Push dialog's Push buttons are disabled (`confirmDisabled`).
fn push_disabled(s: &App) -> bool {
    let capability = s.git.capability.as_ref();
    s.environment_ui.git_busy
        || capability.and_then(|capability| capability.reason.as_ref()).is_some()
        || s.git.push_destination.text.trim().is_empty()
        || s.git.push_remote.is_empty()
        || capability.is_none_or(|capability| {
            capability.branch.is_none()
                || capability.expected_head.is_none()
                || !capability.remote_identities.contains_key(&s.git.push_remote)
        })
}

/// `PR #N · title`.
fn pr_line(view: &ChatPullRequestView) -> String {
    match view.title.as_deref().filter(|title| !title.is_empty()) {
        Some(title) => format!("PR #{} \u{00b7} {title}", view.number),
        None => format!("PR #{}", view.number),
    }
}

/// The "Pushed" state (`pushedResult`): the success callout, then GitHub's answer for the branch.
fn pushed_body(s: &App, pushed: &PushedState, p: &Pal, t: &Type) -> El {
    let result = &pushed.result;
    let green = p.status(aiden_ui::pal::Tone::Green);
    let mut out = col().w_full().gap(12.0).child(
        row()
            .key(PUSHED_STATUS_KEY)
            .role("status")
            .w_full()
            .items_center()
            .gap(8.0)
            .px(12.0)
            .py(8.0)
            .radius(RADII.control)
            .fill(green.surface)
            .child(rune::icon(&aiden_icons::lucide::CHECK, 16.0).color(green.ink).a11y_hidden())
            .child(
                text(format!("Pushed {} to {}/{}.", result.branch, result.remote, result.destination_branch))
                    .font(t.small)
                    .color(green.ink)
                    .min_w(0.0)
                    .truncate(),
            ),
    );
    if pushed.detecting {
        out = out.child(
            row()
                .key(PUSHED_DETECTING_KEY)
                .role("status")
                .w_full()
                .items_center()
                .gap(8.0)
                .px(12.0)
                .py(8.0)
                .radius(RADII.control)
                .fill(p.well)
                .child(
                    rune::icon(&aiden_icons::lucide::REFRESH_CW, 16.0)
                        .color(p.text2)
                        .a11y_hidden()
                        .sequence(rune::Sequence::new(SPIN).repeating()),
                )
                .child(text("Checking GitHub for a pull request on this branch\u{2026}").font(t.small).color(p.text2)),
        );
        return out;
    }
    let Some(detect) = &pushed.detect else { return out };
    if detect.matches.is_empty() && detect.refreshed.is_empty() {
        let ready = detect.availability == ChatPullRequestAvailability::Ready;
        let message = if ready {
            format!("No pull request exists for {} yet.", result.destination_branch)
        } else {
            detect.message.clone().unwrap_or_else(|| "Aiden could not check GitHub for a pull request.".to_owned())
        };
        let mut none = row()
            .key(PUSHED_NONE_KEY)
            .w_full()
            .items_center()
            .justify_between()
            .gap(8.0)
            .px(12.0)
            .py(8.0)
            .radius(RADII.control)
            .fill(p.well)
            .child(text(message).font(t.small).color(p.text2).min_w(0.0).grow(1.0).wrap());
        if ready {
            none = none.child(
                Button::<App>::new(PUSH_CREATE_PR_KEY, "Create pull request")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .icon(&aiden_icons::lucide::GIT_PULL_REQUEST)
                    .on_press(|s: &mut App, tx| s.open_pr_create(tx))
                    .build(p, t),
            );
        }
        return out.child(none);
    }
    let mut list = col().w_full().gap(6.0);
    for view in &detect.refreshed {
        let url = view.url.clone();
        let checks = crate::github_pr::checks_label(view.checks_state.flatten()).unwrap_or("Linked");
        list = list.child(
            row()
                .key(format!("{PUSHED_LINK_PREFIX}refreshed:{}", pr_key(view)))
                .role("button")
                .label(pr_line(view))
                .focusable(true)
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .px(8.0)
                .py(6.0)
                .radius(RADII.control)
                .hover_fill(p.list_hover)
                .focus_fill(p.list_selection)
                .on_press(move |s: &mut App| drop(crate::links::open_external(s, &url)))
                .child(crate::github_pr::state_icon(view, p))
                .child(text(pr_line(view)).font(t.small).color(p.text).min_w(0.0).grow(1.0).truncate())
                .child(text(checks).font(t.mini).color(p.text3)),
        );
    }
    for view in &detect.matches {
        let key = pr_key(view);
        let linked = pushed.linked_refs.contains(&key);
        let action = if linked {
            aiden_ui::components::text::badge_icon(
                "Linked",
                Some(&aiden_icons::lucide::CHECK),
                aiden_ui::components::text::BadgeColor::Green,
                true,
                p,
                t,
            )
        } else {
            let target = view.clone();
            Button::<App>::new(format!("{PUSHED_LINK_PREFIX}{key}"), "Link PR")
                .variant(Variant::Muted)
                .size(Size::Small)
                .on_press(move |s: &mut App, _| s.link_detected_pull_request(&target))
                .build(p, t)
        };
        list = list.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .px(8.0)
                .py(6.0)
                .radius(RADII.control)
                .child(crate::github_pr::state_icon(view, p))
                .child(text(pr_line(view)).font(t.small).color(p.text).min_w(0.0).grow(1.0).truncate())
                .child(action),
        );
    }
    let _ = s;
    out.child(list)
}

/// `PullRequestCreateDialog` for the pushed branch.
pub fn pr_create_dialog(s: &App) -> El {
    let (p, t, m) = kit(s);
    let Some(pushed) = s.git.pushed.as_ref() else { return el() };
    let ui = &s.git.pr_create;
    let busy = ui.busy;
    let head = pushed.result.destination_branch.clone();
    let description = match &pushed.result.pull_request_repository {
        Some(repository) => format!(
            "Open a pull request for {head}. The destination repository is {repository}. To target another \
             repository, create the PR on GitHub and link its URL here."
        ),
        None => format!("Open a pull request for {head}. The new PR is linked to this chat automatically."),
    };
    let field_label = |s: &str| text(s.to_owned()).font(t.strong).color(p.text);
    let field_shell = |key: &str, focused: bool, child: El| {
        let mut shell = row()
            .key(format!("{key}-shell"))
            .w_full()
            .items_center()
            .min_h(32.0)
            .px(12.0)
            .radius(RADII.control)
            .border(1.0, p.border_field)
            .hover_border(hover_border(&p))
            .fill(if focused { p.control } else { p.input })
            .focus_within_flat()
            .child(child);
        if busy {
            shell = shell.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true);
        }
        shell
    };
    let title_input = text_input(&ui.title, t.regular)
        .key(PR_CREATE_TITLE_KEY)
        .role("textbox")
        .label("Title")
        .placeholder("Add a title", p.text2)
        .single_line()
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .on_edit(|s: &mut App| &mut s.git.pr_create.title)
        .no_focus_ring()
        .on_focus_change(|s: &mut App, on: bool, _tx: &mut Tx| s.git.pr_create.title_focused = on)
        .autofocus();
    let mut body =
        col().w_full().gap(16.0).child(col().w_full().gap(6.0).child(field_label("Title")).child(field_shell(
            PR_CREATE_TITLE_KEY,
            ui.title_focused,
            title_input,
        )));
    // `grid-cols-[minmax(0,1fr)_auto] items-end gap-3`: the base `Select` and the draft `Switch`.
    let open = !busy && ui.base_menu_open;
    let mut base_field = col().min_w(0.0).grow(1.0).gap(6.0).child(field_label("Base branch")).child(select_trigger(
        PR_CREATE_BASE_KEY,
        "Base branch",
        if ui.base.is_empty() { "Choose base branch" } else { &ui.base },
        open,
        (SelectSize::Default, busy),
        |s: &mut App| {
            s.git.pr_create.base_menu_open = !s.git.pr_create.base_menu_open;
            s.git.pr_create.base_menu_highlight = None;
        },
        &p,
        &t,
    ));
    if open {
        let entries: Vec<MenuEntry> = ui
            .base_options
            .iter()
            .map(|name| MenuEntry::Radio { item: MenuItem::new(name, name), checked: *name == ui.base })
            .collect();
        base_field = base_field.child(menu(
            &format!("{PR_CREATE_BASE_KEY}-menu"),
            PR_CREATE_BASE_KEY,
            &entries,
            ui.base_menu_highlight,
            MenuHandlers {
                select: std::rc::Rc::new(|s: &mut App, id: &str, tx: &mut Tx| {
                    s.git.pr_create.base = id.to_owned();
                    s.git.pr_create.base_menu_open = false;
                    s.git.pr_create.base_menu_highlight = None;
                    tx.focus(PR_CREATE_BASE_KEY, true);
                }),
                highlight: std::rc::Rc::new(|s: &mut App, row: Option<usize>| {
                    s.git.pr_create.base_menu_highlight = row;
                }),
                dismiss: Box::new(|s: &mut App, _tx: &mut Tx| {
                    s.git.pr_create.base_menu_open = false;
                    s.git.pr_create.base_menu_highlight = None;
                }),
            },
            &m,
            &p,
            &t,
        ));
    }
    let toggle_draft = |s: &mut App| {
        if !s.git.pr_create.busy {
            s.git.pr_create.draft = !s.git.pr_create.draft;
        }
    };
    body = body.child(
        row().w_full().items_end().gap(12.0).child(base_field).child(
            row()
                .items_center()
                .gap(8.0)
                .pb(8.0)
                .child(switch(PR_CREATE_DRAFT_KEY, "Create as draft", ui.draft, toggle_draft, &p))
                .child(text(if ui.draft { "Draft" } else { "Ready" }).font(t.small).color(p.text2)),
        ),
    );
    let body_input = text_input(&ui.body, t.regular)
        .key(PR_CREATE_BODY_KEY)
        .role("textbox")
        .label("Description")
        .placeholder("Optional description", p.text2)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .on_edit(|s: &mut App| &mut s.git.pr_create.body)
        .no_focus_ring()
        .on_focus_change(|s: &mut App, on: bool, _tx: &mut Tx| s.git.pr_create.body_focused = on);
    body = body.child(col().w_full().gap(6.0).child(field_label("Description")).child(
        field_shell(PR_CREATE_BODY_KEY, ui.body_focused, body_input).items_start().min_h(80.0).max_h(192.0).py(8.0),
    ));
    if let Some(error) = &ui.error {
        body = body.child(
            status_callout(&aiden_icons::lucide::CIRCLE_ALERT, error.clone(), aiden_ui::pal::Tone::Red, &p, &t)
                .role("alert"),
        );
    }
    let confirm = if busy {
        "Creating\u{2026}"
    } else if ui.draft {
        "Create draft pull request"
    } else {
        "Create pull request"
    };
    let footer = row()
        .w_full()
        .justify_end()
        .gap(6.0)
        .child(
            Button::<App>::new("git-pr-create-cancel", "Cancel")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(busy)
                .on_press(|s: &mut App, _| s.git.pr_create.dialog.close(&mut s.shell.layers))
                .build(&p, &t),
        )
        .child(
            Button::<App>::new(PR_CREATE_CONFIRM_KEY, confirm)
                .variant(Variant::Accent)
                .size(Size::Small)
                .disabled(busy || ui.title.text.trim().is_empty() || ui.base.is_empty() || head.is_empty())
                .on_press(|s: &mut App, _| s.create_pull_request())
                .build(&p, &t),
        );
    dialog(
        DialogFrame {
            key: PR_CREATE_DIALOG_KEY,
            title: "Create pull request",
            description: Some(&description),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &ui.dialog,
        body.busy(busy),
        Some(footer),
        |s: &mut App, _| {
            if !s.git.pr_create.busy {
                s.git.pr_create.dialog.close(&mut s.shell.layers);
            }
        },
        &m,
        &p,
        &t,
    )
}

/// The header band's spacing constant, re-exported so callers stack surface layers consistently.
pub const SURFACE_TOP: f32 = HEADER_BAND;
