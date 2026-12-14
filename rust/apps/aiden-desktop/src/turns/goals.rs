//! Keep-going goals, `/until` command checks, PR follow-through persistence, managed worktree
//! check draining, `propose_goal` / `todo` / `ask_user_question` support, and the Rune GoalBar /
//! GoalProposalCard views (`main/services/goal/`, `main/services/follow-through/`,
//! `renderer/components/goal-bar.tsx`).
//!
//! The goal itself lives in [`crate::turns::goal_engine::GoalEngine`] (the `aiden-goals` loop,
//! as `goal-main.ts`); this module holds the window's side: the `/goal` and `/until` commands,
//! the bar and the suggested-goal card, and the check processes the loop asks for.

use std::collections::HashMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aiden_chat_orchestration::follow_through::{
    BACKGROUND_JOB_MARKER, ChatFollowThroughV1, PullRequestFollowRecord, RunningCheckMeta, RunningJobEntry,
    load_follow_through_state, load_running_jobs, reap_process_group, recover_running_jobs, retained_check_exited,
    save_running_jobs,
};
use aiden_chat_orchestration::goal::{GoalCause, GoalCheck, GoalSource, GoalStatus, GoalView};
use aiden_goals::GoalCheckResult;
use aiden_json::{Object, Value};
use aiden_theme::generated::RADII;
use rune::{El, col, text};
use tokio::sync::oneshot;

use crate::app::{App, ToastKind, UiEvent, UiSender};
use crate::turns::Event;
use crate::turns::goal_engine::{GoalEngine, goal_check_result};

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

/// A `/goal` objective (or a started suggestion) waiting for its message to be saved: the goal is
/// set once the chat exists, before its answer starts (`chat-pane.tsx` `options.goal`).
pub struct PendingGoal {
    pub chat_id: String,
    pub objective: String,
    pub source: &'static str,
}

/// Desktop-owned state for goals, PR follows, running/retained checks, and questions.
pub struct GoalsState {
    pub boot: String,
    /// The keep-going loop, proposals, window rounds and their handlers.
    pub engine: GoalEngine,
    pub pr_follows: Vec<PullRequestFollowRecord>,
    pub retained_checks: Vec<RunningJobEntry>,
    pub running_checks: HashMap<String, RunningCheckHandle>,
    pub pending_questions: HashMap<String, PendingQuestion>,
    pub pending_goal: Option<PendingGoal>,
    pub suppress_graceful_shutdown: bool,
    user_data: PathBuf,
}

static BOOT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// The saved goals (`follow-through/state.json` `goals`).
fn saved_goals(user_data: &Path) -> Vec<aiden_goals::GoalRecordV1> {
    let raw = std::fs::read_to_string(user_data.join("follow-through").join("state.json")).unwrap_or_default();
    let doc: serde_json::Value = serde_json::from_str(&raw).unwrap_or(serde_json::Value::Null);
    doc.get("goals").map(aiden_goals::parse_goal_records).unwrap_or_default()
}

impl GoalsState {
    /// Restores goals (an active one from an earlier run comes back paused), PR follows, and runs
    /// crash-recovery reaping on `<userData>/background-jobs/running.json`.
    pub fn open(user_data: &Path, services: &crate::app::Services, env: &crate::app::LaunchEnv) -> Self {
        let boot = format!("{}-{}", env.ids.uuid(), BOOT_SEQ.fetch_add(1, Ordering::Relaxed));
        let retained_checks = recover_running_jobs(user_data);
        let saved = load_follow_through_state(user_data);
        let engine = GoalEngine::new(
            services,
            user_data.to_path_buf(),
            env.clock.clone(),
            env.ids.clone(),
            boot.clone(),
            &saved_goals(user_data),
        );
        Self {
            boot,
            engine,
            pr_follows: saved.follows,
            retained_checks,
            running_checks: HashMap::new(),
            pending_questions: HashMap::new(),
            pending_goal: None,
            suppress_graceful_shutdown: false,
            user_data: user_data.to_path_buf(),
        }
    }

    pub fn shutdown_checks(&mut self) {
        if self.suppress_graceful_shutdown {
            return;
        }
        self.engine.shutdown();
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

/// The loop's goal view in the desktop's goal shape.
pub fn desktop_goal_view(view: &aiden_goals::GoalView) -> GoalView {
    GoalView {
        id: view.id.clone(),
        chat_id: view.chat_id.clone(),
        objective: view.objective.clone(),
        status: GoalStatus::parse(view.status.as_str()).unwrap_or(GoalStatus::Paused),
        rounds: view.rounds,
        max_rounds: view.max_rounds,
        stalls: view.stalls,
        reason: view.reason.clone(),
        cause: view.cause.and_then(|cause| GoalCause::parse(cause.as_str())),
        source: GoalSource::parse(view.source.as_str()).unwrap_or(GoalSource::Slash),
        set_at: view.set_at,
        updated_at: view.updated_at,
        revision: view.revision,
        check: view.check.as_ref().map(|check| GoalCheck { command: check.command.clone() }),
        window_wanted: view.window_wanted.unwrap_or(false),
    }
}

fn chat_arg(chat_id: &str) -> serde_json::Value {
    serde_json::json!({ "chatId": chat_id })
}

impl App {
    /// Returns the chat's current goal view, if any (`chats:goal:get`).
    pub fn goal_for(&self, chat_id: &str) -> Option<GoalView> {
        self.goals.engine.goal_loop.get(chat_id).as_ref().map(desktop_goal_view)
    }

    /// Returns the chat's current follow-through state (`chats:followThrough`).
    pub fn follow_through_for(&self, chat_id: &str) -> ChatFollowThroughV1 {
        // NOTE R-github: the live follow service (restored at launch, polled, saved) is the source.
        let pull_requests = crate::github_pr::follow_views(self, chat_id);
        ChatFollowThroughV1 { chat_id: chat_id.to_owned(), pull_requests }
    }

    /// Sets a `/until <command>` goal on `chat_id` (`chats:goal:set` with `source: "until"`); the
    /// loop runs the check once the chat is idle.
    pub fn set_goal_check(&mut self, chat_id: &str, command: &str) -> Result<GoalView, String> {
        let arg = serde_json::json!({ "chatId": chat_id, "source": "until", "check": command });
        let view = self.goals.engine.invoke(aiden_goals::GOAL_SET_CHANNEL, arg)?;
        self.sync();
        parse_view(&view).ok_or_else(|| "The goal could not be set.".to_owned())
    }

    /// Sets a reviewed keep-going goal on an existing chat (`chats:goal:set`).
    pub fn set_reviewed_goal(
        &mut self,
        chat_id: &str,
        objective: &str,
        source: GoalSource,
    ) -> Result<GoalView, String> {
        let arg = serde_json::json!({ "chatId": chat_id, "source": source.as_str(), "objective": objective });
        let view = self.goals.engine.invoke(aiden_goals::GOAL_SET_CHANNEL, arg)?;
        self.sync();
        parse_view(&view).ok_or_else(|| "The goal could not be set.".to_owned())
    }

    /// `/goal <objective>` and a started suggestion: the objective is sent as the person's
    /// message, and the goal is set once it is saved, before its answer starts.
    pub fn queue_goal_for_send(&mut self, chat_id: &str, objective: &str, source: GoalSource) {
        self.goals.pending_goal =
            Some(PendingGoal { chat_id: chat_id.to_owned(), objective: objective.to_owned(), source: source.as_str() });
    }

    pub fn pause_goal(&mut self, chat_id: &str) -> Option<GoalView> {
        let view = self.goals.engine.invoke(aiden_goals::GOAL_PAUSE_CHANNEL, chat_arg(chat_id)).ok();
        self.sync();
        view.as_ref().and_then(parse_view)
    }

    /// `chats:goal:resume`: a resumed goal starts its next round once the chat is idle, so the
    /// channel runs on the runtime.
    pub fn resume_goal(&mut self, chat_id: &str) -> Option<GoalView> {
        let current = self.goal_for(chat_id);
        if current.is_some() {
            self.goals.engine.spawn_invoke(aiden_goals::GOAL_RESUME_CHANNEL, chat_arg(chat_id));
        }
        current
    }

    pub fn clear_goal(&mut self, chat_id: &str) {
        drop(self.goals.engine.invoke(aiden_goals::GOAL_CLEAR_CHANNEL, chat_arg(chat_id)));
        self.sync();
    }

    /// The `/goal` command's other forms (`composer.tsx` `goal:`).
    pub fn goal_command(&mut self, chat_id: &str, command: aiden_goals::GoalCommand) -> Result<(), String> {
        use aiden_goals::{GoalCommand, goal_bar_view};
        match command {
            GoalCommand::Invalid { message } => {
                self.toast_now(ToastKind::Info, &message, None);
                Err(message)
            }
            GoalCommand::Show => {
                match self.goals.engine.goal_loop.get(chat_id) {
                    None => self.toast_now(
                        ToastKind::Info,
                        "This chat has no goal. Type /goal and what Aiden should finish.",
                        None,
                    ),
                    Some(goal) => {
                        let view = goal_bar_view(&goal);
                        self.toast_now(ToastKind::Info, &format!("{}: {}", view.title, view.detail), None);
                    }
                }
                Ok(())
            }
            GoalCommand::Pause => {
                if self.pause_goal(chat_id).is_none() {
                    self.toast_now(ToastKind::Info, "This chat has no goal to pause.", None);
                }
                Ok(())
            }
            GoalCommand::Resume => {
                if self.resume_goal(chat_id).is_none() {
                    self.toast_now(ToastKind::Info, "This chat has no goal to resume.", None);
                }
                Ok(())
            }
            GoalCommand::Clear => {
                self.clear_goal(chat_id);
                Ok(())
            }
            GoalCommand::Set { .. } => Ok(()),
        }
    }

    /// The message carrying a pending goal's objective was saved: set the goal before its answer
    /// starts, so the kickoff note rides on that answer. A refusal leaves an ordinary answer.
    pub(crate) fn set_pending_goal_before_start(&mut self, chat_id: &str) {
        let Some(pending) = self.goals.pending_goal.take_if(|p| p.chat_id == chat_id) else { return };
        let arg = serde_json::json!({ "chatId": chat_id, "source": pending.source, "objective": pending.objective });
        if let Err(error) = self.goals.engine.invoke(aiden_goals::GOAL_SET_CHANNEL, arg) {
            self.toast_error_now(&error, None);
        }
    }

    pub fn dismiss_goal_proposal(&mut self, chat_id: &str) {
        drop(self.goals.engine.invoke(aiden_goals::GOAL_DISMISS_PROPOSAL_CHANNEL, chat_arg(chat_id)));
        self.sync();
    }

    /// Start on the suggested-goal card: the objective is sent as the person's message and the
    /// goal is set with it (`source: "proposal"`).
    pub fn start_goal_proposal(&mut self, chat_id: &str) {
        let Some(proposal) = self.goals.engine.proposals.get(chat_id) else {
            return;
        };
        self.queue_goal_for_send(chat_id, &proposal.objective, GoalSource::Proposal);
        if let Err(err) = self.send_message(&proposal.objective) {
            self.goals.pending_goal = None;
            self.toast_error_now(&err, None);
        }
    }

    /// The loop's `runCheck`: runs the `/until` command in the chat's folder in its own process
    /// group (recorded in `background-jobs/running.json`), and replies with what it came to.
    #[allow(clippy::disallowed_methods, reason = "polls a real OS child process on its own thread")]
    pub(crate) fn run_goal_check(
        &mut self,
        chat_id: &str,
        command: &str,
        cancel: Arc<AtomicBool>,
        reply: oneshot::Sender<GoalCheckResult>,
    ) {
        let folder = (|| {
            let chat = self.services.chats.get_meta(chat_id).ok().flatten()?;
            let workspace_id = chat.get("workspaceId").and_then(Value::as_str)?.to_owned();
            let workspace = self.services.stores.get_workspace(&workspace_id).ok().flatten()?;
            if workspace.get("permission").and_then(Value::as_str) == Some("none") {
                return None;
            }
            let folder = workspace.get("folderPath").and_then(Value::as_str).filter(|s| !s.is_empty())?.to_owned();
            Some((workspace_id, workspace, PathBuf::from(folder)))
        })();
        let Some((workspace_id, workspace, cwd)) = folder else {
            drop(reply.send(GoalCheckResult::Stopped {
                summary: "Folder access is off for this chat, so the check can't run.".to_owned(),
            }));
            return;
        };
        if let Err(summary) = assert_managed_worktree_valid(&workspace) {
            drop(reply.send(GoalCheckResult::Stopped { summary }));
            return;
        }
        // A new check stops the chat's running one first.
        self.stop_running_check_for_chat(chat_id);
        let job_id = format!("job_{}", &self.env.ids.uuid().replace('-', "")[..8]);
        let finished = Arc::new(AtomicBool::new(false));
        let user_data = self.paths.user_data.clone();
        let ui: UiSender = self.services.ui.clone();

        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", command])
            .current_dir(&cwd)
            .env(BACKGROUND_JOB_MARKER, &job_id)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            cmd.process_group(0);
        }
        let Ok(mut child) = aiden_core::spawn_lock::spawn(&mut cmd) else {
            drop(reply.send(GoalCheckResult::Stopped { summary: format!("The check `{command}` could not start") }));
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
            check: Some(RunningCheckMeta { chat_id: chat_id.to_owned(), workspace_id: workspace_id.clone() }),
        });
        drop(save_running_jobs(&user_data, &entries));

        self.goals.running_checks.insert(
            chat_id.to_owned(),
            RunningCheckHandle {
                job_id: job_id.clone(),
                pgid,
                workspace_id,
                command: command.to_owned(),
                cancel: Arc::clone(&cancel),
                finished: Arc::clone(&finished),
            },
        );

        let output = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let readers: Vec<std::thread::JoinHandle<()>> = [
            child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
            child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
        ]
        .into_iter()
        .flatten()
        .map(|mut stream| {
            let output = Arc::clone(&output);
            std::thread::spawn(move || {
                let mut buffer = [0_u8; 8192];
                while let Ok(read) = stream.read(&mut buffer) {
                    if read == 0 {
                        break;
                    }
                    let mut out = output.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if out.len() < super::goal_engine::MAX_CHECK_OUTPUT_BYTES {
                        out.extend_from_slice(&buffer[..read]);
                    }
                }
            })
        })
        .collect();
        let chat_id_owned = chat_id.to_owned();
        let command_owned = command.to_owned();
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
            for reader in readers {
                drop(reader.join());
            }
            finished.store(true, Ordering::SeqCst);

            let mut entries = load_running_jobs(&user_data);
            entries.retain(|e| e.id != job_id);
            drop(save_running_jobs(&user_data, &entries));

            let cancelled = cancel.load(Ordering::SeqCst);
            let text =
                String::from_utf8_lossy(&output.lock().unwrap_or_else(std::sync::PoisonError::into_inner)).into_owned();
            drop(reply.send(goal_check_result(&command_owned, exit_code, cancelled, &text)));
            ui.send(UiEvent::Turns(Event::GoalCheckFinished {
                chat_id: chat_id_owned,
                goal_id: String::new(),
                revision: 0,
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

    /// `goalChecks.stopWorkspace`: stops every check running in `workspace_id`; their goals hear
    /// "stopped before it finished" and pause.
    pub fn drain_checks_for_workspace(&mut self, workspace_id: &str) {
        let affected: Vec<String> = self
            .goals
            .running_checks
            .iter()
            .filter(|(_, h)| h.workspace_id == workspace_id)
            .map(|(chat_id, _)| chat_id.clone())
            .collect();
        for chat_id in affected {
            self.stop_running_check_for_chat(&chat_id);
        }
        self.sync();
    }

    /// A check process exited (its result already went to the loop): forget its handle.
    pub fn on_goal_check_finished(&mut self, chat_id: &str, command: &str) {
        if self
            .goals
            .running_checks
            .get(chat_id)
            .is_some_and(|h| h.command == command && h.finished.load(Ordering::SeqCst))
        {
            self.goals.running_checks.remove(chat_id);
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
            // The follows themselves are saved by `github_pr` (below); nothing else changed here.
            let _ = changed;
            // NOTE R-github: the live follows end too (saved by `github_pr`).
            let chat_ids: Vec<String> = self
                .services
                .chats
                .list(Some(workspace_id))
                .unwrap_or_default()
                .into_iter()
                .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_owned))
                .collect();
            self.services.github.access_changed(&chat_ids);
            // `goalTurnHooks().accessChanged(chatIds)`: their active goals pause.
            self.goals.engine.goal_loop.access_changed(&chat_ids);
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
        // `goalTurnHooks().moveRefusal(chatId)`.
        if let Some(refusal) = self.goals.engine.goal_loop.move_refusal(chat_id) {
            return Err(refusal.to_owned());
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
        // `removeWorkspace`: the workspace's saved artifacts go with its record.
        crate::artifacts_ui::remove_workspace_artifacts(&self.paths.user_data, worktree_id);
        self.reload_workspaces();
        self.sync();
        Ok(())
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

    let goal = s.goals.engine.goal_loop.get(chat_id);
    let proposal = s.goals.engine.proposals.get(chat_id);

    // NOTE(R-hooksgoals): the bar and card are the ported `aiden-feature-composer` views
    // (`renderer/components/goal-bar.tsx`), fed the loop's goal and proposal.
    if let Some(proposal) = proposal
        && goal.as_ref().is_none_or(|g| g.status != aiden_goals::GoalStatus::Active)
    {
        has_any = true;
        let chat_start = chat_id.to_owned();
        let chat_dismiss = chat_id.to_owned();
        stack = stack.child(aiden_feature_composer::goal_proposal_card_el(
            &proposal,
            false,
            move |app: &mut App| app.start_goal_proposal(&chat_start),
            move |app: &mut App| app.dismiss_goal_proposal(&chat_dismiss),
            reduced,
            p,
            t,
        ));
    } else if let Some(view) = goal {
        has_any = true;
        let chat_act = chat_id.to_owned();
        stack = stack.child(aiden_feature_composer::goal_bar_el(
            &view,
            None,
            move |app: &mut App, action| match action {
                aiden_goals::GoalBarAction::Pause => {
                    app.pause_goal(&chat_act);
                }
                aiden_goals::GoalBarAction::Resume
                | aiden_goals::GoalBarAction::KeepGoing
                | aiden_goals::GoalBarAction::ContinueHere => {
                    app.resume_goal(&chat_act);
                }
                aiden_goals::GoalBarAction::Clear => {
                    app.clear_goal(&chat_act);
                }
            },
            reduced,
            p,
            t,
        ));
    }

    has_any.then_some(stack)
}

fn parse_view(value: &serde_json::Value) -> Option<GoalView> {
    serde_json::from_value::<aiden_goals::GoalView>(value.clone()).ok().as_ref().map(desktop_goal_view)
}
