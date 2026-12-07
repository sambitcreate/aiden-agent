//! Keep-going goals, `/until` command checks, PR follow-through persistence, managed worktree
//! check draining, `propose_goal` / `todo` / `ask_user_question` support, and the Rune GoalBar /
//! GoalProposalCard views (`main/services/goal/`, `main/services/follow-through/`,
//! `renderer/components/goal-bar.tsx`).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aiden_chat_orchestration::follow_through::{
    BACKGROUND_JOB_MARKER, ChatFollowThroughV1, PullRequestFollowRecord, RunningCheckMeta, RunningJobEntry,
    SavedFollowThroughState, load_follow_through_state, load_running_jobs, reap_process_group, recover_running_jobs,
    retained_check_exited, save_follow_through_state, save_running_jobs,
};
use aiden_chat_orchestration::goal::{
    GoalBarAction, GoalBarIcon, GoalBarTone, GoalCause, GoalProposalView, GoalRecordV1, GoalSource, GoalStatus,
    GoalVerdictKind, GoalView, create_goal, goal_bar_view, goal_continuation_note, goal_reviewer_prompt,
    mark_goal_done, mark_goal_needs_you, parse_goal_verdict, pause_goal, restore_goal, resume_goal,
    until_goal_objective, validate_goal_check,
};
use aiden_icons::lucide;
use aiden_json::{Object, Value};
use aiden_pi_ai::{Message, MessageContent, UserMessage};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use rune::{El, LiveRegion, col, icon, row, text};

use crate::app::{App, UiEvent, UiSender};
use crate::turns::Event;

/// An active `/until` shell check running in its own Unix process group.
pub struct RunningCheckHandle {
    pub job_id: String,
    pub pgid: u32,
    pub workspace_id: String,
    pub command: String,
    pub cancel: Arc<AtomicBool>,
    pub finished: Arc<AtomicBool>,
}

/// An active `ask_user_question` prompt waiting on the user (or withdrawn when leaving the chat).
pub struct PendingQuestion {
    pub heading: String,
    pub reply: Option<std::sync::mpsc::Sender<String>>,
}

/// Desktop-owned state for goals, proposals, PR follows, running/retained checks, and questions.
pub struct GoalsState {
    pub boot: String,
    pub goals: BTreeMap<String, GoalRecordV1>,
    pub proposals: BTreeMap<String, GoalProposalView>,
    pub pr_follows: Vec<PullRequestFollowRecord>,
    pub retained_checks: Vec<RunningJobEntry>,
    pub running_checks: HashMap<String, RunningCheckHandle>,
    pub pending_questions: HashMap<String, PendingQuestion>,
    pub pending_reviews: HashMap<String, u64>,
    pub suppress_graceful_shutdown: bool,
    user_data: PathBuf,
}

static BOOT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl GoalsState {
    /// Restores goals, PR follows, and runs crash-recovery reaping on `<userData>/background-jobs/running.json`.
    pub fn open(user_data: &Path, boot: String, now: i64) -> Self {
        let boot = format!("{boot}-{}", BOOT_SEQ.fetch_add(1, Ordering::Relaxed));
        let retained_checks = recover_running_jobs(user_data);
        let saved = load_follow_through_state(user_data);
        let mut goals = BTreeMap::new();
        let mut changed = false;
        for record in saved.goals {
            let restored = restore_goal(&record, now, &boot);
            if restored != record {
                changed = true;
            }
            goals.insert(restored.chat_id.clone(), restored);
        }
        let state = Self {
            boot,
            goals,
            proposals: BTreeMap::new(),
            pr_follows: saved.follows,
            retained_checks,
            running_checks: HashMap::new(),
            pending_questions: HashMap::new(),
            pending_reviews: HashMap::new(),
            suppress_graceful_shutdown: false,
            user_data: user_data.to_path_buf(),
        };
        if changed {
            state.persist();
        }
        state
    }

    pub fn persist(&self) {
        let saved = SavedFollowThroughState {
            follows: self.pr_follows.clone(),
            checks: Vec::new(),
            check_backs: Vec::new(),
            goals: self.goals.values().cloned().collect(),
        };
        drop(save_follow_through_state(&self.user_data, &saved));
    }

    pub fn shutdown_checks(&mut self) {
        if self.suppress_graceful_shutdown {
            return;
        }
        let handles: Vec<RunningCheckHandle> = self.running_checks.drain().map(|(_, h)| h).collect();
        for handle in handles {
            handle.cancel.store(true, Ordering::SeqCst);
            if handle.pgid > 0 {
                reap_process_group(handle.pgid, 150);
            }
        }
        drop(save_running_jobs(&self.user_data, &self.retained_checks));
    }
}

impl Drop for GoalsState {
    fn drop(&mut self) {
        self.shutdown_checks();
    }
}

/// Checks whether a managed worktree folder is still a valid Git worktree checkout (contains a
/// `.git` file pointing at the parent repo, not a replaced plain directory).
pub fn assert_managed_worktree_valid(workspace: &Value) -> Result<(), String> {
    let managed = workspace.get("managedWorktree").is_some_and(|v| !v.is_null());
    if !managed {
        return Ok(());
    }
    let Some(folder) = workspace.get("folderPath").and_then(Value::as_str) else {
        return Err("This managed worktree folder is missing.".to_owned());
    };
    let dot_git = Path::new(folder).join(".git");
    match std::fs::symlink_metadata(&dot_git) {
        Ok(meta) if meta.is_file() => Ok(()),
        _ => Err("This managed worktree was replaced or is no longer a valid git worktree.".to_owned()),
    }
}

impl App {
    /// Returns the chat's current goal view, if any (`chats:goal:get`).
    pub fn goal_for(&self, chat_id: &str) -> Option<GoalView> {
        self.goals.goals.get(chat_id).map(GoalRecordV1::view)
    }

    /// Returns the chat's current follow-through state (`chats:followThrough`).
    pub fn follow_through_for(&self, chat_id: &str) -> ChatFollowThroughV1 {
        let pull_requests =
            self.goals.pr_follows.iter().filter(|f| f.chat_id == chat_id).map(PullRequestFollowRecord::view).collect();
        ChatFollowThroughV1 { chat_id: chat_id.to_owned(), pull_requests }
    }

    /// Sets a `/until <command>` command goal on `chat_id` and starts the check immediately if idle
    /// (`chats:goal:set` with `source: "until"`).
    pub fn set_goal_check(&mut self, chat_id: &str, command: &str) -> Result<GoalView, String> {
        let check = validate_goal_check(command)
            .ok_or_else(|| "The check must be one command line of up to 1,000 characters.".to_owned())?;
        let chat = self
            .services
            .chats
            .get(chat_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "This chat no longer exists.".to_owned())?;
        if chat.get("providerId").and_then(Value::as_str).is_none_or(str::is_empty)
            || chat.get("model").and_then(Value::as_str).is_none_or(str::is_empty)
        {
            return Err("Choose a model for this chat first.".to_owned());
        }
        let workspace_id = chat
            .get("workspaceId")
            .and_then(Value::as_str)
            .ok_or_else(|| "Folder access is off for this chat, so the check can't run.".to_owned())?
            .to_owned();
        let workspace = self
            .services
            .stores
            .get_workspace(&workspace_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "Folder access is off for this chat, so the check can't run.".to_owned())?;
        if workspace.get("permission").and_then(Value::as_str) == Some("none") {
            return Err("Folder access is off for this chat, so the check can't run.".to_owned());
        }
        let folder = workspace
            .get("folderPath")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Folder access is off for this chat, so the check can't run.".to_owned())?
            .to_owned();
        assert_managed_worktree_valid(&workspace)?;

        // Stop any earlier check on this chat.
        self.stop_running_check_for_chat(chat_id);

        let now = self.now();
        let objective = until_goal_objective(&check.command);
        let record = create_goal(
            self.env.ids.uuid(),
            chat_id.to_owned(),
            &objective,
            GoalSource::Until,
            self.goals.boot.clone(),
            now,
            Some(check.clone()),
        )?;
        let view = record.view();
        self.goals.goals.insert(chat_id.to_owned(), record.clone());
        self.goals.persist();
        self.spawn_goal_check(chat_id, &workspace_id, PathBuf::from(folder), record);
        self.sync();
        Ok(view)
    }

    #[allow(clippy::disallowed_methods, reason = "polls a real OS child process on its own thread")]
    fn spawn_goal_check(&mut self, chat_id: &str, workspace_id: &str, cwd: PathBuf, goal: GoalRecordV1) {
        let Some(check) = goal.check.clone() else { return };
        let job_id = format!("job_{}", &self.env.ids.uuid().replace('-', "")[..8]);
        let cancel = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let user_data = self.paths.user_data.clone();
        let ui: UiSender = self.services.ui.clone();

        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", &check.command])
            .current_dir(&cwd)
            .env(BACKGROUND_JOB_MARKER, &job_id)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            cmd.process_group(0);
        }
        let Ok(mut child) = aiden_core::spawn_lock::spawn(&mut cmd) else {
            return;
        };
        let pgid = child.id();

        // Persist in `<userData>/background-jobs/running.json`.
        let mut entries = load_running_jobs(&user_data);
        entries.retain(|e| e.id != job_id);
        entries.push(RunningJobEntry {
            id: job_id.clone(),
            pid: pgid,
            process_start: aiden_chat_orchestration::follow_through::process_start_time(pgid),
            check: Some(RunningCheckMeta { chat_id: chat_id.to_owned(), workspace_id: workspace_id.to_owned() }),
        });
        drop(save_running_jobs(&user_data, &entries));

        self.goals.running_checks.insert(
            chat_id.to_owned(),
            RunningCheckHandle {
                job_id: job_id.clone(),
                pgid,
                workspace_id: workspace_id.to_owned(),
                command: check.command.clone(),
                cancel: Arc::clone(&cancel),
                finished: Arc::clone(&finished),
            },
        );

        let chat_id_owned = chat_id.to_owned();
        let goal_id = goal.id.clone();
        let revision = goal.revision;
        let command_owned = check.command;
        std::thread::spawn(move || {
            let exit_code = loop {
                if cancel.load(Ordering::SeqCst) {
                    reap_process_group(pgid, 150);
                    drop(child.wait());
                    break None;
                }
                match child.try_wait() {
                    Ok(Some(status)) => break status.code(),
                    Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                    Err(_) => break None,
                }
            };
            // Always reap any lingering background children in this check's process group.
            reap_process_group(pgid, 100);
            finished.store(true, Ordering::SeqCst);

            let mut entries = load_running_jobs(&user_data);
            entries.retain(|e| e.id != job_id);
            drop(save_running_jobs(&user_data, &entries));

            let cancelled = cancel.load(Ordering::SeqCst);
            ui.send(UiEvent::Turns(Event::GoalCheckFinished {
                chat_id: chat_id_owned,
                goal_id,
                revision,
                exit_code,
                cancelled,
                command: command_owned,
            }));
        });
    }

    #[allow(clippy::disallowed_methods, reason = "waits (bounded) for a real OS check process to exit")]
    pub fn stop_running_check_for_chat(&mut self, chat_id: &str) {
        if let Some(handle) = self.goals.running_checks.remove(chat_id) {
            handle.cancel.store(true, Ordering::SeqCst);
            reap_process_group(handle.pgid, 150);
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while !handle.finished.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    /// Drains all checks running in `workspace_id`, pausing their goals with `"stopped before it finished"`.
    pub fn drain_checks_for_workspace(&mut self, workspace_id: &str) {
        let affected: Vec<String> = self
            .goals
            .running_checks
            .iter()
            .filter(|(_, h)| h.workspace_id == workspace_id)
            .map(|(chat_id, _)| chat_id.clone())
            .collect();
        let now = self.now();
        for chat_id in affected {
            let cmd = self.goals.running_checks.get(&chat_id).map(|h| h.command.clone()).unwrap_or_default();
            self.stop_running_check_for_chat(&chat_id);
            if let Some(goal) = self.goals.goals.get(&chat_id).cloned()
                && goal.status == GoalStatus::Active
            {
                let reason = format!("The check `{cmd}` was stopped before it finished");
                let paused = pause_goal(&goal, now, GoalCause::AccessChanged, Some(reason));
                self.goals.goals.insert(chat_id, paused);
            }
        }
        self.goals.persist();
        self.sync();
    }

    /// Sets a reviewed keep-going goal on `chat_id` (`source: Slash | Proposal`).
    pub fn set_reviewed_goal(
        &mut self,
        chat_id: &str,
        objective: &str,
        source: GoalSource,
    ) -> Result<GoalView, String> {
        let now = self.now();
        let record = create_goal(
            self.env.ids.uuid(),
            chat_id.to_owned(),
            objective,
            source,
            self.goals.boot.clone(),
            now,
            None,
        )?;
        let view = record.view();
        self.goals.goals.insert(chat_id.to_owned(), record);
        self.goals.proposals.remove(chat_id);
        self.goals.persist();
        self.sync();
        Ok(view)
    }

    pub fn pause_goal(&mut self, chat_id: &str) -> Option<GoalView> {
        let goal = self.goals.goals.get(chat_id)?.clone();
        self.stop_running_check_for_chat(chat_id);
        self.goals.pending_reviews.remove(chat_id);
        let paused = pause_goal(&goal, self.now(), GoalCause::Person, None);
        let view = paused.view();
        self.goals.goals.insert(chat_id.to_owned(), paused);
        self.goals.persist();
        self.sync();
        Some(view)
    }

    pub fn resume_goal(&mut self, chat_id: &str) -> Option<GoalView> {
        let goal = self.goals.goals.get(chat_id)?.clone();
        let resumed = resume_goal(&goal, self.now(), &self.goals.boot);
        let view = resumed.view();
        self.goals.goals.insert(chat_id.to_owned(), resumed);
        self.goals.persist();
        self.sync();
        Some(view)
    }

    pub fn clear_goal(&mut self, chat_id: &str) {
        self.stop_running_check_for_chat(chat_id);
        self.goals.pending_reviews.remove(chat_id);
        self.goals.goals.remove(chat_id);
        self.goals.persist();
        self.sync();
    }

    pub fn dismiss_goal_proposal(&mut self, chat_id: &str) {
        self.goals.proposals.remove(chat_id);
        self.sync();
    }

    pub fn start_goal_proposal(&mut self, chat_id: &str) {
        let Some(proposal) = self.goals.proposals.remove(chat_id) else {
            return;
        };
        let objective = proposal.objective;
        if let Err(err) = self.set_reviewed_goal(chat_id, &objective, GoalSource::Proposal) {
            self.toast_error_now(&err, None);
            return;
        }
        if let Err(err) = self.send_message(&objective) {
            self.toast_error_now(&err, None);
        }
    }

    /// Ends active PR follows for chats in `workspace_id` once its folder access is revoked
    /// (`permission: "none"`). Every permission write (the IPC-equivalent
    /// [`App::update_workspace_permission`] and the workspace panel) calls this.
    pub fn workspace_access_changed(&mut self, workspace_id: &str, permission: &str) {
        if permission == "none" {
            let now = self.now();
            let mut changed = false;
            for follow in &mut self.goals.pr_follows {
                if follow.state != "following" {
                    continue;
                }
                let chat_ws = self
                    .services
                    .chats
                    .get_meta(&follow.chat_id)
                    .ok()
                    .flatten()
                    .and_then(|m| m.get("workspaceId").and_then(Value::as_str).map(str::to_owned));
                if chat_ws.as_deref() == Some(workspace_id) {
                    follow.state = "ended".to_owned();
                    follow.ended_reason = Some("access-changed".to_owned());
                    follow.ended_at = Some(now);
                    changed = true;
                }
            }
            if changed {
                self.goals.persist();
            }
        }
    }

    /// Ends active PR follows for chats in `workspace_id` when folder access is revoked (`permission: "none"`).
    pub fn update_workspace_permission(&mut self, workspace_id: &str, permission: &str) -> Result<(), String> {
        let mut ws = self
            .services
            .stores
            .get_workspace(workspace_id)
            .map_err(|e| e.to_string())?
            .and_then(|v| v.as_object().cloned())
            .ok_or_else(|| "The workspace does not exist.".to_owned())?;
        ws.insert("permission", Value::String(permission.into()));
        self.services.stores.save_workspace(&Value::Object(ws), None).map_err(|e| e.to_string())?;
        self.workspace_access_changed(workspace_id, permission);
        self.reload_workspaces();
        self.sync();
        Ok(())
    }

    /// Moves an empty chat to `dest_workspace_id`, refusing while a check/goal is active or a
    /// crash-retained check process group has not exited yet (`chats:moveEmptyToWorkspace`).
    pub fn move_empty_chat_to_workspace(&mut self, chat_id: &str, dest_workspace_id: &str) -> Result<Object, String> {
        if self.goals.running_checks.contains_key(chat_id) {
            return Err("Stop this chat's check before moving it to another workspace.".to_owned());
        }
        if self.goals.goals.get(chat_id).is_some_and(|g| g.status == GoalStatus::Active) {
            return Err("Pause or clear this chat's goal before moving it to another workspace.".to_owned());
        }
        // Retry any crash-retained checks for this chat.
        let mut still_running = false;
        let mut retained_changed = false;
        self.goals.retained_checks.retain(|entry| {
            let matches_chat = entry.check.as_ref().is_some_and(|c| c.chat_id == chat_id);
            if !matches_chat {
                return true;
            }
            if retained_check_exited(entry) {
                retained_changed = true;
                false
            } else {
                still_running = true;
                true
            }
        });
        if retained_changed {
            drop(save_running_jobs(&self.paths.user_data, &self.goals.retained_checks));
        }
        if still_running {
            return Err(
                "Could not confirm this chat's previous check stopped. Wait for it to exit and try again.".to_owned()
            );
        }
        let updated = self
            .services
            .chats
            .move_to_workspace(chat_id, dest_workspace_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "This chat no longer exists.".to_owned())?;
        self.reload_chats();
        self.sync();
        Ok(updated)
    }

    /// Creates a managed git worktree under `<userData>/worktrees/<branch>` (`git:createWorktree`).
    pub fn create_managed_worktree(
        &mut self,
        parent_workspace_id: &str,
        branch: &str,
    ) -> Result<(String, PathBuf), String> {
        let parent = self
            .services
            .stores
            .get_workspace(parent_workspace_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "The parent workspace does not exist.".to_owned())?;
        let parent_folder = parent
            .get("folderPath")
            .and_then(Value::as_str)
            .ok_or_else(|| "The parent workspace has no folder.".to_owned())?;
        let worktrees_root = self.paths.user_data.join("worktrees");
        std::fs::create_dir_all(&worktrees_root).map_err(|e| e.to_string())?;
        let target = worktrees_root.join(branch);
        let out = Command::new("git")
            .args(["-C", parent_folder, "worktree", "add", "-b", branch])
            .arg(&target)
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
        }
        let head = Command::new("git")
            .args(["-C", parent_folder, "rev-parse", "HEAD"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "HEAD".to_owned());
        let id = self.env.ids.uuid();
        let saved =
            self.services.stores.add_folder_workspace(&id, &target, Some(branch), "full").map_err(|e| e.to_string())?;
        let mut ws = saved.as_object().cloned().unwrap_or_default();
        let mut mw = Object::new();
        mw.insert("repositoryPath", Value::String(parent_folder.into()));
        mw.insert("worktreePath", Value::String(target.to_string_lossy().into_owned().into()));
        mw.insert("branch", Value::String(branch.into()));
        mw.insert("createdFromHead", Value::String(head.into()));
        ws.insert("managedWorktree", Value::Object(mw));
        self.services.stores.save_workspace(&Value::Object(ws), None).map_err(|e| e.to_string())?;
        self.reload_workspaces();
        self.sync();
        Ok((id, target))
    }

    /// Deletes a managed git worktree, draining running checks first (`git:deleteManagedWorktree`).
    pub fn delete_managed_worktree(&mut self, worktree_id: &str, force: bool) -> Result<(), String> {
        let ws = self
            .services
            .stores
            .get_workspace(worktree_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "The managed worktree does not exist.".to_owned())?;
        let folder = ws
            .get("folderPath")
            .and_then(Value::as_str)
            .ok_or_else(|| "The managed worktree has no folder.".to_owned())?
            .to_owned();
        let parent_folder = ws
            .get("managedWorktree")
            .and_then(|mw| mw.get("repositoryPath"))
            .and_then(Value::as_str)
            .map(str::to_owned);

        // Always drain running checks before checking ignored files or mutating Git.
        self.drain_checks_for_workspace(worktree_id);

        if !force {
            let status = Command::new("git")
                .args(["-C", &folder, "status", "--ignored", "--porcelain"])
                .output()
                .map_err(|e| e.to_string())?;
            let stdout = String::from_utf8_lossy(&status.stdout);
            if stdout.lines().any(|line| line.starts_with("!! ")) {
                return Err("This worktree contains ignored files that would be removed.".to_owned());
            }
        }
        if let Some(parent_folder) = parent_folder {
            let mut args = vec!["-C", parent_folder.as_str(), "worktree", "remove"];
            if force {
                args.push("--force");
            }
            args.push(&folder);
            let out = Command::new("git").args(&args).output().map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
            }
        }
        self.services.stores.remove_workspace(worktree_id).map_err(|e| e.to_string())?;
        self.reload_workspaces();
        self.sync();
        Ok(())
    }

    /// Called when an ordinary turn finishes (`GenerationEventBody::Done`): if `chat_id` has an
    /// active reviewed goal, spawns a tool-free reviewer request to decide `done` vs `continue`.
    pub fn maybe_review_goal_after_turn(&mut self, chat_id: &str) {
        let Some(goal) = self.goals.goals.get(chat_id).cloned() else { return };
        if goal.status != GoalStatus::Active || goal.check.is_some() {
            return;
        }
        if self.goals.pending_reviews.get(chat_id) == Some(&goal.revision) {
            return;
        }
        let selection = self.chat_model_selection_for(chat_id);
        if selection.provider_id.is_empty() || selection.model.is_empty() {
            return;
        }
        let Some((model, _)) = aiden_chat_orchestration::ModelCatalog::resolve(
            &self.services.providers,
            &selection.provider_id,
            &selection.model,
        ) else {
            return;
        };
        let Some(runtime) = self.services.pi_runtime.clone() else { return };
        let ui = self.services.ui.clone();
        self.goals.pending_reviews.insert(chat_id.to_owned(), goal.revision);
        let prompt = goal_reviewer_prompt(&goal.objective, false);
        let now = self.now() as f64;
        let chat_id_owned = chat_id.to_owned();
        let goal_id = goal.id.clone();
        let revision = goal.revision;

        // Build tool-free messages (just the review prompt).
        let messages = vec![Message::User(UserMessage { content: MessageContent::Text(prompt), timestamp: now })];

        std::thread::spawn(move || {
            let reply_text = runtime.complete_tool_free(&model, messages).ok();
            ui.send(UiEvent::Turns(Event::GoalReviewFinished {
                chat_id: chat_id_owned,
                goal_id,
                revision,
                reply_text,
            }));
        });
    }

    /// Handles `Event::GoalCheckFinished` on the UI thread.
    pub fn on_goal_check_finished(
        &mut self,
        chat_id: &str,
        goal_id: &str,
        revision: u64,
        exit_code: Option<i32>,
        cancelled: bool,
        command: &str,
    ) {
        self.goals.running_checks.remove(chat_id);
        let Some(current) = self.goals.goals.get(chat_id).cloned() else { return };
        if current.id != goal_id || current.revision != revision || current.status != GoalStatus::Active {
            return;
        }
        let now = self.now();
        let next = if cancelled {
            pause_goal(
                &current,
                now,
                GoalCause::AccessChanged,
                Some(format!("The check `{command}` was stopped before it finished")),
            )
        } else if exit_code == Some(0) {
            mark_goal_done(&current, now, Some(format!("`{command}` passed")))
        } else if current.rounds >= current.max_rounds {
            pause_goal(&current, now, GoalCause::RoundLimit, None)
        } else {
            pause_goal(&current, now, GoalCause::Failed, Some(format!("`{command}` failed")))
        };
        self.goals.goals.insert(chat_id.to_owned(), next);
        self.goals.persist();
        self.sync();
    }

    /// Handles `Event::GoalReviewFinished` on the UI thread.
    pub fn on_goal_review_finished(&mut self, chat_id: &str, goal_id: &str, revision: u64, reply_text: Option<String>) {
        self.goals.pending_reviews.remove(chat_id);
        let Some(current) = self.goals.goals.get(chat_id).cloned() else { return };
        if current.id != goal_id || current.revision != revision || current.status != GoalStatus::Active {
            return;
        }
        let now = self.now();
        let Some(verdict) = reply_text.as_deref().and_then(|t| parse_goal_verdict(t, false)) else {
            let paused = pause_goal(&current, now, GoalCause::Reviewer, None);
            self.goals.goals.insert(chat_id.to_owned(), paused);
            self.goals.persist();
            self.sync();
            return;
        };
        match verdict.verdict {
            GoalVerdictKind::Done => {
                let done = mark_goal_done(&current, now, Some(verdict.reason));
                self.goals.goals.insert(chat_id.to_owned(), done);
                self.goals.persist();
                self.sync();
            }
            GoalVerdictKind::Blocked => {
                let needs = mark_goal_needs_you(&current, now, GoalCause::Blocked, Some(verdict.reason));
                self.goals.goals.insert(chat_id.to_owned(), needs);
                self.goals.persist();
                self.sync();
            }
            GoalVerdictKind::Paused => {
                let paused = pause_goal(&current, now, GoalCause::Asked, Some(verdict.reason));
                self.goals.goals.insert(chat_id.to_owned(), paused);
                self.goals.persist();
                self.sync();
            }
            GoalVerdictKind::Continue => {
                if current.rounds >= current.max_rounds {
                    let paused = pause_goal(&current, now, GoalCause::RoundLimit, None);
                    self.goals.goals.insert(chat_id.to_owned(), paused);
                    self.goals.persist();
                    self.sync();
                    return;
                }
                let mut next = current.clone();
                next.rounds += 1;
                next.updated_at = now;
                next.revision += 1;
                next.last_continue_reason = Some(verdict.reason.clone());
                let prompt = goal_continuation_note(&next, Some(&verdict.reason), None);
                self.goals.goals.insert(chat_id.to_owned(), next);
                self.goals.persist();
                self.sync();
                if let Err(err) = self.send_message_to_chat(chat_id, &prompt) {
                    self.toast_error_now(&err, None);
                }
            }
            GoalVerdictKind::Wait => {}
        }
    }

    /// Withdraws any pending `ask_user_question` when the chat pane unmounts (e.g. navigating to Settings)
    /// so the running round continues to completion rather than being cancelled.
    pub fn withdraw_pending_questions_on_unmount(&mut self) {
        // `pendingAttentionRecorder.runDetached` before the questions settle: the Inbox keeps
        // them (and the run's approvals) as Unavailable rows until the chat runs again.
        let streams: std::collections::BTreeSet<String> =
            self.turns.pending_questions.values().map(|prompt| prompt.stream_id.clone()).collect();
        for stream_id in streams {
            self.pending_attention_recorder().run_detached(&stream_id);
        }
        let prompt_ids: Vec<String> = self.turns.pending_questions.values().map(|p| p.prompt_id.clone()).collect();
        self.turns.pending_questions.clear();
        for prompt_id in prompt_ids {
            self.services.extensions.cancel_question(&prompt_id);
        }
        for (_, mut q) in self.goals.pending_questions.drain() {
            if let Some(tx) = q.reply.take() {
                drop(tx.send("The user navigated away before answering.".to_owned()));
            }
        }
    }
}

/// Renders the active `GoalBar` or `GoalProposalCard` (and any pending `ask_user_question` card)
/// above the composer for the open chat (`renderer/components/goal-bar.tsx`).
pub fn goal_footer_view(s: &App) -> Option<El> {
    let chat_id = s.open_chat_id()?;
    let (p, t, _) = crate::hosts::kit(s);
    let p = &p;
    let t = &t;
    let reduced = s.applied.reduce_motion;

    let mut stack = col().w_full().gap(6.0);
    let mut has_any = false;

    if let Some(q) = s.goals.pending_questions.get(chat_id) {
        has_any = true;
        stack = stack.child(
            col()
                .key("ask-user-question-card")
                .w_full()
                .padding(12.0)
                .radius(RADII.card)
                .fill(p.well)
                .child(text(q.heading.clone()).role("heading").level(3).font(t.small_strong).color(p.text)),
        );
    }

    let goal = s.goals.goals.get(chat_id);
    let proposal = s.goals.proposals.get(chat_id);

    if let Some(proposal) = proposal
        && goal.is_none_or(|g| g.status != GoalStatus::Active)
    {
        has_any = true;
        let chat_start = chat_id.to_owned();
        let chat_dismiss = chat_id.to_owned();
        let card = row()
            .key("goal-proposal-card")
            .role("group")
            .label(format!("Suggested goal: {}", proposal.objective))
            .w_full()
            .min_w(0.0)
            .items_start()
            .gap(10.0)
            .px(12.0)
            .py(8.0)
            .radius(RADII.card)
            .fill(p.well)
            .child(
                row()
                    .w(28.0)
                    .h(28.0)
                    .items_center()
                    .justify_center()
                    .radius(RADII.pill)
                    .fill(p.control)
                    .child(icon(&lucide::REPEAT, 14.0).color(p.text2).a11y_hidden()),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text("Keep going until:").font(t.small_strong).color(p.text))
                    .child(
                        text(proposal.objective.clone())
                            .key("goal-proposal-objective")
                            .font(t.small)
                            .color(p.text2)
                            .wrap(),
                    ),
            )
            .child(
                row()
                    .gap(4.0)
                    .items_center()
                    .child(
                        Button::<App>::new("goal-proposal-start", "Start")
                            .variant(Variant::Filled)
                            .size(Size::Small)
                            .reduced(reduced)
                            .on_press(move |app, _tx| app.start_goal_proposal(&chat_start))
                            .build(p, t),
                    )
                    .child(
                        Button::<App>::new("goal-proposal-dismiss", "Not now")
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .reduced(reduced)
                            .on_press(move |app, _tx| app.dismiss_goal_proposal(&chat_dismiss))
                            .build(p, t),
                    ),
            );
        stack = stack.child(card);
    } else if let Some(goal) = goal {
        has_any = true;
        let view = goal_bar_view(&goal.view());
        let (badge_fill, badge_ink) = match view.tone {
            GoalBarTone::Neutral => (p.control, p.text2),
            GoalBarTone::Warning => {
                let s = p.status(Tone::Warning);
                (s.surface, s.ink)
            }
            GoalBarTone::Green => {
                let s = p.status(Tone::Green);
                (s.surface, s.ink)
            }
        };
        let glyph = match view.icon {
            GoalBarIcon::Working => &lucide::REPEAT,
            GoalBarIcon::Paused => &lucide::PAUSE,
            GoalBarIcon::NeedsYou => &lucide::CIRCLE_ALERT,
            GoalBarIcon::Done => &lucide::CIRCLE_CHECK,
        };
        let mut actions_row = row().gap(4.0).items_center();
        for action in view.actions {
            let chat_act = chat_id.to_owned();
            let variant = if view.primary == Some(action) { Variant::Filled } else { Variant::Transparent };
            let btn = Button::<App>::new(format!("goal-action-{}", action.label()), action.label())
                .variant(variant)
                .size(Size::Small)
                .reduced(reduced)
                .on_press(move |app, _tx| match action {
                    GoalBarAction::Pause => {
                        app.pause_goal(&chat_act);
                    }
                    GoalBarAction::Resume | GoalBarAction::KeepGoing | GoalBarAction::ContinueHere => {
                        app.resume_goal(&chat_act);
                    }
                    GoalBarAction::Clear => {
                        app.clear_goal(&chat_act);
                    }
                })
                .build(p, t);
            actions_row = actions_row.child(btn);
        }
        let bar = row()
            .key("goal-bar")
            .role("group")
            .label(format!("Goal: {}", goal.objective))
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(10.0)
            .px(12.0)
            .py(8.0)
            .radius(RADII.card)
            .fill(p.well)
            .child(
                row()
                    .w(28.0)
                    .h(28.0)
                    .items_center()
                    .justify_center()
                    .radius(RADII.pill)
                    .fill(badge_fill)
                    .child(icon(glyph, 14.0).color(badge_ink).a11y_hidden()),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .live_region(LiveRegion::Polite)
                    .child(text(view.title).font(t.small_strong).color(p.text).truncate())
                    .child(text(view.detail.clone()).font(t.small).color(p.text2).truncate().help(view.detail)),
            )
            .child(actions_row);
        stack = stack.child(bar);
    }

    has_any.then_some(stack)
}
