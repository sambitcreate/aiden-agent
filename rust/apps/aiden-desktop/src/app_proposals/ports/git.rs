//! `aiden_git`, and the review a commit or push approval holds it to.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};

use aiden_approvals::coordinator::AbortSignal;
use aiden_chat_orchestration::app_tools::git::{Comparison, GitManagePort, TOOL_NAME};
use aiden_core::utf16_prefix;
use aiden_git::{CancelToken, CommitInput, CommitMode, DiffInput, GitService, PushCapability, PushInput};
use aiden_json::{Object, Value, json};

use super::super::host::StopLink;
use super::record;

type ChatWorkspaces = Mutex<HashMap<String, (String, PathBuf)>>;

/// What the person approved, held until the call runs.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pin {
    Commit { snapshot: String },
    Push { branch: String, head: String, remote: String, destination: String, identity: String },
}

/// More approvals than one app has open at a time.
const MAX_PINS: usize = 256;

/// Approved commits and pushes by tool call.
pub struct GitPins {
    git: Arc<GitService>,
    pins: Mutex<VecDeque<(String, Pin)>>,
}

/// One app's pins, and the address of its chat-workspace map.
type AppPins = (usize, Weak<GitPins>);

/// Each app's pins by its chat-workspace map, which is all an approval review is given.
static PINS: LazyLock<Mutex<Vec<AppPins>>> = LazyLock::new(Default::default);

fn key(workspaces: &ChatWorkspaces) -> usize {
    std::ptr::from_ref(workspaces) as usize
}

impl GitPins {
    /// For the app whose chats `workspaces` names.
    pub fn open(git: Arc<GitService>, workspaces: &ChatWorkspaces) -> Arc<Self> {
        let pins = Arc::new(Self { git, pins: Mutex::default() });
        let key = key(workspaces);
        let mut all = PINS.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|(other, pins)| *other != key && pins.strong_count() > 0);
        all.push((key, Arc::downgrade(&pins)));
        pins
    }

    fn hold(&self, call_id: &str, pin: Pin) {
        let mut pins = self.pins.lock().unwrap_or_else(PoisonError::into_inner);
        pins.retain(|(id, _)| id != call_id);
        if pins.len() == MAX_PINS {
            pins.pop_front();
        }
        pins.push_back((call_id.to_owned(), pin));
    }

    fn take(&self, call_id: &str) -> Option<Pin> {
        let mut pins = self.pins.lock().unwrap_or_else(PoisonError::into_inner);
        let at = pins.iter().position(|(id, _)| id == call_id)?;
        pins.remove(at).map(|(_, pin)| pin)
    }

    fn approve(&self, folder: &Path, call_id: &str, args: &Object) -> Result<Option<String>, String> {
        let flag = |name: &str| args.get(name) == Some(&Value::Bool(true));
        match args.get("action").and_then(Value::as_str) {
            Some("push") => {
                let capability = self.git.push_capability(folder, None).map_err(|error| error.to_string())?;
                let pin = push_pin(&capability)?;
                let Pin::Push { branch, head, remote, destination, .. } = &pin else { return Ok(None) };
                let upstream = if flag("setUpstream") { " (set upstream)" } else { "" };
                let head = utf16_prefix(head, 12);
                let summary = format!("Push branch {branch} (head {head}) to {remote}/{destination}{upstream}");
                self.hold(call_id, pin);
                Ok(Some(summary))
            }
            Some("commit") => {
                let review = self.git.review(folder, None).map_err(|error| error.to_string())?;
                let snapshot = commit_snapshot(&review.commit)?;
                self.hold(call_id, Pin::Commit { snapshot });
                let message = args.get("message").and_then(Value::as_str).unwrap_or_default();
                Ok(Some(format!(
                    "Commit on branch {} ({}, {} changed file(s); runs repository hooks). Complete message \
                     (JSON-quoted): {}",
                    review.branch.as_deref().unwrap_or("HEAD"),
                    if flag("stageAll") { "staging all changes" } else { "staged changes only" },
                    review.files.len(),
                    aiden_json::to_string(&message.into())
                )))
            }
            _ => Ok(None),
        }
    }
}

/// Pins the commit or push a card asks about and answers what the card says; `None` for another
/// call. An error blocks the call: there is nothing safe to approve.
pub fn git_approval(
    workspaces: &ChatWorkspaces,
    chat_id: &str,
    call_id: &str,
    tool_name: &str,
    args: &Object,
) -> Result<Option<String>, String> {
    if tool_name != TOOL_NAME {
        return Ok(None);
    }
    let folder =
        workspaces.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).map(|(_, folder)| folder.clone());
    let pins = {
        let all = PINS.lock().unwrap_or_else(PoisonError::into_inner);
        all.iter().find(|(other, _)| *other == key(workspaces)).and_then(|(_, pins)| pins.upgrade())
    };
    let (folder, pins) = folder.zip(pins).ok_or("The repository to approve is unavailable.")?;
    pins.approve(&folder, call_id, args)
}

fn commit_snapshot(state: &aiden_git::CommitState) -> Result<String, String> {
    state
        .snapshot
        .clone()
        .filter(|_| state.allowed)
        .ok_or_else(|| state.reason.clone().unwrap_or_else(|| "Repository is not ready to commit.".to_owned()))
}

fn push_pin(capability: &PushCapability) -> Result<Pin, String> {
    let ready = || {
        capability.allowed.then_some(())?;
        Some((
            capability.branch.clone()?,
            capability.expected_head.clone()?,
            capability.suggested_remote.clone()?,
            capability.destination_branch.clone()?,
        ))
    };
    let (branch, head, remote, destination) = ready()
        .ok_or_else(|| capability.reason.clone().unwrap_or_else(|| "Repository is not ready to push.".to_owned()))?;
    let identity =
        capability.remote_identities.get(&remote).cloned().ok_or("Remote identity could not be verified.")?;
    Ok(Pin::Push { branch, head, remote, destination, identity })
}

/// The repository in one workspace folder.
pub struct GitPort {
    pub pins: Arc<GitPins>,
    pub folder: PathBuf,
}

impl GitPort {
    /// Runs `work` until the call is stopped.
    fn run<T>(
        &self,
        signal: Option<&AbortSignal>,
        work: impl FnOnce(&GitService, &Path, Option<&CancelToken>) -> Result<T, aiden_git::GitError>,
    ) -> Result<T, String> {
        let cancel = CancelToken::new();
        let stop = cancel.clone();
        let _link = StopLink::new(signal, move || stop.cancel());
        work(&self.pins.git, &self.folder, Some(&cancel)).map_err(|error| error.to_string())
    }
}

impl GitManagePort for GitPort {
    fn status(&self, signal: Option<&AbortSignal>) -> Result<Value, String> {
        let review = self.run(signal, |git, folder, cancel| git.review(folder, cancel))?;
        if !review.is_repo {
            return Err("This workspace is not a Git repository.".to_owned());
        }
        let push = self.run(signal, |git, folder, cancel| git.push_capability(folder, cancel)).ok();
        let entry = |path: &str, status: &str| json!({ "path": path, "status": status });
        let (mut staged, mut unstaged, mut untracked) = (Vec::new(), Vec::new(), Vec::new());
        for file in &review.files {
            let status = file.status.as_str();
            if file.staged {
                staged.push(entry(&file.path, status));
            }
            if status == "untracked" {
                untracked.push(Value::from(file.path.as_str()));
            } else if file.unstaged {
                unstaged.push(entry(&file.path, status));
            }
        }
        let count = |read: fn(&PushCapability) -> u64| Some(json!(push.as_ref().map_or(0, read)));
        Ok(record([
            ("branch", Some(review.branch.as_deref().unwrap_or("HEAD").into())),
            ("upstream", push.as_ref().and_then(|push| push.upstream.as_deref()).map(Value::from)),
            ("ahead", count(|push| push.ahead)),
            ("behind", count(|push| push.behind)),
            ("staged", Some(staged.into())),
            ("unstaged", Some(unstaged.into())),
            ("untracked", Some(untracked.into())),
        ]))
    }

    fn diff(&self, path: &str, signal: Option<&AbortSignal>) -> Result<(String, bool), String> {
        let review = self.run(signal, |git, folder, cancel| git.review(folder, cancel))?;
        let snapshot = review.commit.snapshot.ok_or("Could not read a git snapshot for diff.")?;
        let input = DiffInput { expected_snapshot: snapshot, path: path.to_owned() };
        let diff = self.run(signal, |git, folder, cancel| git.diff(folder, &input, cancel))?;
        Ok((diff.patch, diff.truncated))
    }

    fn branches(&self, signal: Option<&AbortSignal>) -> Result<Vec<String>, String> {
        self.run(signal, |git, folder, cancel| git.local_branch_names(folder, cancel))
    }

    fn compare(&self, target: &str, signal: Option<&AbortSignal>) -> Result<Comparison, String> {
        let full = ["refs/heads/", "refs/remotes/"].iter().any(|prefix| target.starts_with(prefix));
        let target = if full {
            target.to_owned()
        } else {
            let local = self.branches(signal).unwrap_or_default().iter().any(|branch| branch == target);
            let kind = if !local && target.contains('/') { "remotes" } else { "heads" };
            format!("refs/{kind}/{target}")
        };
        let compared = self.run(signal, |git, folder, cancel| git.compare(folder, &target, cancel))?;
        let label = if compared.target_label.is_empty() { compared.target_ref } else { compared.target_label };
        Ok(Comparison {
            base_ref: label,
            ahead: usize::try_from(compared.ahead).unwrap_or(usize::MAX),
            behind: usize::try_from(compared.behind).unwrap_or(usize::MAX),
            files: compared
                .files
                .iter()
                .map(|file| json!({ "path": file.path.as_str(), "status": file.status.as_str() }))
                .collect(),
        })
    }

    fn create_branch(&self, name: &str, signal: Option<&AbortSignal>) -> Result<Value, String> {
        self.run(signal, |git, folder, cancel| git.create_branch(folder, name, cancel))?;
        Ok(json!({ "branch": name }))
    }

    fn checkout(&self, name: &str, signal: Option<&AbortSignal>) -> Result<Value, String> {
        self.run(signal, |git, folder, cancel| git.checkout(folder, name, cancel))?;
        Ok(json!({ "branch": name }))
    }

    fn commit(
        &self,
        call_id: &str,
        message: &str,
        stage_all: bool,
        signal: Option<&AbortSignal>,
    ) -> Result<Value, String> {
        let expected_snapshot = match self.pins.take(call_id) {
            Some(Pin::Commit { snapshot }) => snapshot,
            _ => commit_snapshot(&self.run(signal, |git, folder, cancel| git.review(folder, cancel))?.commit)?,
        };
        let mode = if stage_all { CommitMode::All } else { CommitMode::Staged };
        let input = CommitInput { expected_snapshot, message: message.to_owned(), mode };
        let done = self.run(signal, |git, folder, cancel| git.commit(folder, &input, cancel))?;
        let short = utf16_prefix(&done.commit, 8);
        let summary = format!("Committed {short} on {}: {}", done.branch, done.subject);
        Ok(json!({ "commitSha": done.commit.as_str(), "summary": summary }))
    }

    fn push(&self, call_id: &str, set_upstream: bool, signal: Option<&AbortSignal>) -> Result<Value, String> {
        let pin = match self.pins.take(call_id) {
            Some(pin @ Pin::Push { .. }) => pin,
            _ => push_pin(&self.run(signal, |git, folder, cancel| git.push_capability(folder, cancel))?)?,
        };
        let Pin::Push { branch, head, remote, destination, identity } = pin else {
            return Err("Repository is not ready to push.".to_owned());
        };
        let input = PushInput {
            destination_branch: destination,
            expected_branch: branch,
            expected_head: head,
            expected_remote_identity: identity,
            remote,
            set_upstream,
        };
        let done = self.run(signal, |git, folder, cancel| git.push(folder, &input, cancel))?;
        let summary = format!("Pushed {} to {}/{}.", done.branch, done.remote, done.destination_branch);
        Ok(json!({ "pushed": true, "summary": summary }))
    }
}
