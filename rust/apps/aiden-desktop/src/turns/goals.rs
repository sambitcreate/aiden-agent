//! Keep-going goals, `/until` command checks, PR follow-through persistence, managed worktree
//! check draining, `propose_goal` / `todo` / `ask_user_question` support, and the Rune GoalBar /
//! GoalProposalCard views (`main/services/goal/`, `main/services/follow-through/`,
//! `renderer/components/goal-bar.tsx`).
//!
//! The goal itself lives in [`crate::turns::goal_engine::GoalEngine`] (the `aiden-goals` loop,
//! as `goal-main.ts`); this module holds the window's side: the `/goal` and `/until` commands,
//! the bar and the suggested-goal card, and the check processes the loop asks for.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use aiden_chat_orchestration::follow_through::{
    ChatFollowThroughV1, PullRequestFollowRecord, load_follow_through_state,
};
use aiden_chat_orchestration::goal::{GoalCause, GoalCheck, GoalSource, GoalStatus, GoalView};
use aiden_git::service::{DEFAULT_MUTATION_TIMEOUT_MS, DEFAULT_READ_TIMEOUT_MS, WORKSPACE_SUMMARY_READ_TIMEOUT_MS};
use aiden_goals::GoalCheckRunner;
use aiden_json::{Object, Value};
use aiden_theme::generated::RADII;
use rune::{El, col, text};

use crate::app::{App, ToastKind};
use crate::turns::goal_engine::GoalEngine;

/// Git for the window, which waits for it: one that does not end in time is stopped.
fn git_within(git: &mut Command, timeout_ms: u64) -> Result<aiden_core::BoundedOutput, String> {
    let output = aiden_core::bounded_output(git, Duration::from_millis(timeout_ms), 64 * 1024 * 1024)
        .map_err(|error| error.to_string())?;
    if output.status.is_none() {
        return Err("Git did not finish in time.".to_owned());
    }
    Ok(output)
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
    /// Goal checks (`/until`), one command at a time per chat.
    pub checks: Arc<GoalCheckRunner>,
    /// What watches every chat's runs and background jobs.
    pub follow_through: crate::follow_through::DesktopFollowThrough,
    pub pending_questions: HashMap<String, PendingQuestion>,
    pub pending_goal: Option<PendingGoal>,
    pub suppress_graceful_shutdown: bool,
}

static BOOT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// The saved goals (`follow-through/state.json` `goals`), and the `/until` checks saved by releases
/// before they became goals: those come back as paused goals, in chats that can still have one. A
/// check whose chat can't be read now stays saved, for the next launch.
fn saved_goals(
    user_data: &Path,
    services: &crate::app::Services,
    env: &crate::app::LaunchEnv,
) -> (Vec<aiden_goals::GoalRecordV1>, Vec<serde_json::Value>) {
    let raw = std::fs::read_to_string(user_data.join("follow-through").join("state.json")).unwrap_or_default();
    let doc: serde_json::Value = serde_json::from_str(&raw).unwrap_or(serde_json::Value::Null);
    let mut goals = doc.get("goals").map(aiden_goals::parse_goal_records).unwrap_or_default();
    let checks = doc.get("checks").and_then(serde_json::Value::as_array).cloned().unwrap_or_default();
    if checks.is_empty() {
        return (goals, checks);
    }
    let eligible = |chat_id: &str| match services.chats.get_meta(chat_id) {
        Ok(meta) => {
            let info = meta.as_ref().map(super::goal_engine::goal_chat_info);
            Some(aiden_goals::goal_chat_refusal(info.as_ref()).is_none())
        }
        Err(error) => {
            eprintln!("aiden: a saved check's chat could not be read; it stays for the next launch: {error}");
            None
        }
    };
    let (migrated, kept) = aiden_goals::migrate_done_when_records(
        &checks,
        &goals,
        &mut aiden_goals::MigrateDoneWhen {
            now: env.clock.now_ms(),
            new_id: &mut || format!("goal-{}", env.ids.uuid()),
            eligible: &eligible,
        },
    );
    goals.extend(migrated);
    let values: Vec<serde_json::Value> = goals.iter().filter_map(|goal| serde_json::to_value(goal).ok()).collect();
    let saved_checks = kept.clone();
    crate::github_pr::update_follow_through_state(user_data, |doc| {
        doc.insert("checks".into(), serde_json::Value::Array(saved_checks));
        doc.insert("goals".into(), serde_json::Value::Array(values));
    });
    (goals, kept)
}

/// How long launch waits for a process left by a crash to end before forcing it.
const LAUNCH_REAP_GRACE: Duration = Duration::from_millis(200);
/// How long quitting waits for a stopped check's processes.
const CHECK_STOP_WAIT: Duration = Duration::from_secs(5);

impl GoalsState {
    /// Restores goals (an active one from an earlier run comes back paused), PR follows, and runs
    /// crash-recovery reaping on `<userData>/background-jobs/running.json`.
    pub fn open(user_data: &Path, services: &crate::app::Services, env: &crate::app::LaunchEnv) -> Self {
        let boot = format!("{}-{}", env.ids.uuid(), BOOT_SEQ.fetch_add(1, Ordering::Relaxed));
        let reaped = services.background_jobs.reap_previous_launch_within(LAUNCH_REAP_GRACE);
        if reaped > 0 {
            eprintln!("aiden: stopped {reaped} background job(s) left from the last launch");
        }
        let saved = load_follow_through_state(user_data);
        let (goals, kept_checks) = saved_goals(user_data, services, env);
        let engine = GoalEngine::new(
            services,
            user_data.to_path_buf(),
            env.clock.clone(),
            env.ids.clone(),
            boot.clone(),
            &env.env_snapshot,
            &goals,
            kept_checks,
            env.redirect.is_none(),
        );
        let follow_through = crate::follow_through::DesktopFollowThrough::new(
            Arc::clone(&services.background_jobs),
            &services.host_runs,
            &engine.links,
            env.clock.clone(),
        );
        // Connect running server… never lists what a chat's own job serves.
        let chat_jobs = Arc::downgrade(&services.background_jobs);
        services
            .design
            .background_jobs
            .own_groups_of(Arc::new(move || chat_jobs.upgrade().map(|jobs| jobs.running_groups()).unwrap_or_default()));
        services.github.watch_answers(Arc::clone(&follow_through.answering));
        let checks = Arc::clone(&engine.checks);
        Self {
            boot,
            engine,
            pr_follows: saved.follows,
            checks,
            follow_through,
            pending_questions: HashMap::new(),
            pending_goal: None,
            suppress_graceful_shutdown: false,
        }
    }

    /// `shutdownFollowThrough`: the running checks and jobs end with Aiden. Safe to call twice.
    #[allow(clippy::disallowed_methods, reason = "waits (bounded) for real OS check processes to exit")]
    pub fn shutdown_checks(&mut self) {
        if self.suppress_graceful_shutdown {
            return;
        }
        self.engine.shutdown();
        self.checks.close();
        let deadline = std::time::Instant::now() + CHECK_STOP_WAIT;
        while !self.checks.list().is_empty() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        self.follow_through.shutdown();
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
        // The goal was set with this message, so an early Stop cannot take it back.
        if let Some(live) = self.turns.live.get_mut(chat_id) {
            live.prompt = None;
        }
    }

    /// `closeWorkspaceFollowThrough`: stops every check and background job running in
    /// `workspace_id`; their goals hear "stopped before it finished" and pause.
    pub fn drain_checks_for_workspace(&mut self, workspace_id: &str) -> Result<(), String> {
        let checks = Arc::clone(&self.goals.checks);
        self.goals.engine.links.block_on(checks.interrupt_workspace(workspace_id));
        let stopped = self
            .services
            .background_jobs
            .stop_workspace(workspace_id, aiden_chat_orchestration::background_jobs::JobEndReason::AccessChanged);
        self.sync();
        stopped
    }

    /// Changes a workspace's folder access through `workspaceApplicationService.update`: replies,
    /// checks, background jobs, terminals and pages there stop first, and once the change is saved
    /// its chats' pull request follows end and their active goals pause.
    pub fn update_workspace_permission(&mut self, workspace_id: &str, permission: &str) -> Result<(), String> {
        let changes = self.workspace_permission_for(workspace_id) != permission;
        if changes {
            self.close_workspace_panes(workspace_id);
        }
        self.update_workspace(workspace_id, &aiden_json::json!({ "permission": permission }))?;
        if changes {
            let now = self.now();
            for follow in self.goals.pr_follows.iter_mut().filter(|follow| follow.state == "following") {
                let chat = self.services.chats.get_meta(&follow.chat_id).ok().flatten();
                if chat.as_ref().and_then(|chat| chat.get("workspaceId")).and_then(Value::as_str) == Some(workspace_id)
                {
                    follow.state = "ended".to_owned();
                    follow.ended_reason = Some("access-changed".to_owned());
                    follow.ended_at = Some(now);
                }
            }
        }
        Ok(())
    }

    /// Moves an empty chat to `dest_workspace_id`, refusing while a check/goal is active or a
    /// crash-retained check process group has not exited yet (`chats:moveEmptyToWorkspace`).
    pub fn move_empty_chat_to_workspace(&mut self, chat_id: &str, dest_workspace_id: &str) -> Result<Object, String> {
        self.follow_through_allows_move(chat_id)?;
        let busy = self.turns.live.contains_key(chat_id) || self.goals.engine.links.is_chat_busy(chat_id);
        let Some(_moving) = self.workspace_changes.chat_moves.try_begin(chat_id, busy) else {
            return Err("Stop this chat’s reply before changing workspaces.".to_owned());
        };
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

    /// `beginFollowThroughMove(chatId)`: why the chat's background work keeps it where it is.
    pub(crate) fn follow_through_allows_move(&self, chat_id: &str) -> Result<(), String> {
        let notice_pending = {
            let notices = self.goals.follow_through.notices.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            notices.as_ref().is_some_and(|delivery| delivery.has_pending(chat_id))
        };
        if notice_pending {
            return Err("Wait for this chat’s follow-up message before changing workspaces.".to_owned());
        }
        let following = crate::github_pr::follow_views(self, chat_id).iter().any(|follow| follow.state == "following");
        if following || self.goals.checks.is_running(chat_id) {
            return Err("Stop this chat’s check or pull request follow before changing workspaces.".to_owned());
        }
        // `goalTurnHooks().moveRefusal(chatId)`.
        if let Some(refusal) = self.goals.engine.goal_loop.move_refusal(chat_id) {
            return Err(refusal.to_owned());
        }
        // Retries any check a crash left whose end could not be confirmed.
        self.services.background_jobs.confirm_chat_checks_stopped(chat_id)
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
        let mut add = Command::new("git");
        add.args(["-C", parent_folder, "worktree", "add", "-b", branch]).arg(&target);
        let out = git_within(&mut add, DEFAULT_MUTATION_TIMEOUT_MS)?;
        if !out.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
        }
        let mut head = Command::new("git");
        head.args(["-C", parent_folder, "rev-parse", "HEAD"]);
        let head = git_within(&mut head, DEFAULT_READ_TIMEOUT_MS)
            .ok()
            .filter(aiden_core::BoundedOutput::success)
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "HEAD".to_owned());
        let id = self.env.ids.uuid();
        let saved =
            self.services.stores.add_folder_workspace(&id, &target, Some(branch), "full").map_err(|e| e.to_string())?;
        let mut ws = saved.as_object().cloned().unwrap_or_default();
        let mut mw = Object::new();
        crate::worktree_delete::record_root_source(&self.services.stores, parent_workspace_id, &mut mw);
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
        self.drain_checks_for_workspace(worktree_id)?;

        if !force {
            let mut status = Command::new("git");
            status.args(["-C", &folder, "status", "--ignored", "--porcelain"]);
            let status = git_within(&mut status, WORKSPACE_SUMMARY_READ_TIMEOUT_MS)?;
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
            let out = git_within(Command::new("git").args(&args), DEFAULT_MUTATION_TIMEOUT_MS)?;
            if !out.success() {
                return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
            }
        }
        self.services.stores.remove_workspace(worktree_id).map_err(|e| e.to_string())?;
        // `removeWorkspace`: the workspace's saved artifacts go with its record.
        crate::artifacts_ui::remove_workspace_artifacts(&self.paths.user_data, worktree_id);
        crate::worktree_delete::forget_worktree_rules(self, worktree_id);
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
