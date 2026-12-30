//! Follow-through wired to the window's services (`main/services/follow-through/follow-through-main.ts`):
//! when each chat was answering, the quiet window that stops `stop_when_chat_settles` jobs, the
//! notice a finished background job sends its chat, and goal checks. Follows and check-backs live
//! in [`crate::github_pr`]; the goal loop in [`crate::turns::goal_engine`].

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, mpsc};

use aiden_approvals::coordinator::AbortSignal;
use aiden_chat_orchestration::answering_runs::{AnsweringRuns, CancelTimer, Schedule};
use aiden_chat_orchestration::background_jobs::{BackgroundJobView, BackgroundJobs, OnJobEnded, format_duration};
use aiden_chat_orchestration::chat_settlement::{ChatSettlement, ChatSettlementOptions};
use aiden_chat_orchestration::follow_through::BACKGROUND_JOB_MARKER;
use aiden_chat_orchestration::host_runs::{HostRunRegistry, HostRunSummary};
use aiden_chat_orchestration::notice_delivery::{NoticeDelivery, NoticesOnTheWay};
use aiden_core::{Clock, EnvSnapshot};
use aiden_github::follow_through::{AgentNoticeSource, AgentNoticeTone, AgentNoticeV1, agent_notice};
use aiden_goals::{CheckRunError, DONE_WHEN_TIMEOUT, DoneWhenRunResult, GoalCheckInput, GoalCheckRunnerDeps};
use aiden_shared::follow_through::{fence_as_data, tail_text};
use aiden_tools::bounded_shell::{
    BoundedShellHooks, BoundedShellOptions, agent_run_command_env, run_bounded_shell_command_with,
};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::app::{AppEvent, UiEvent, UiSender};
use crate::github_pr::GitHubEvent;
use crate::turns::goal_engine::GoalLinks;

/// `JOB_NOTICE_OUTPUT_CHARS`.
const JOB_NOTICE_OUTPUT_CHARS: usize = 3_000;
/// `MAX_CHECK_OUTPUT_BYTES`: a check printing more than this is stopped.
const MAX_CHECK_OUTPUT_BYTES: usize = 10 * 1024 * 1024;
/// How many ended runs and deleted chats are remembered.
const MAX_REMEMBERED: usize = 500;

/// The window's one notice delivery, once it has posted something.
pub type NoticeSlot = Arc<Mutex<Option<Arc<NoticeDelivery>>>>;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `jobEndedNotice`: what the chat reads when a job it did not stop ends.
pub fn job_ended_notice(job: &BackgroundJobView, tail: &str, now: i64) -> Result<(AgentNoticeV1, String), String> {
    let ok = job.state.as_str() == "exited";
    let elapsed = format_duration(job.ended_at.unwrap_or(now) - job.started_at);
    let ending = job.describe_end();
    let output = if tail.trim().is_empty() {
        "It printed nothing.".to_owned()
    } else {
        fence_as_data("End of its output", &tail_text(tail.trim_end(), JOB_NOTICE_OUTPUT_CHARS).text)
    };
    let notice = agent_notice(
        AgentNoticeSource::BackgroundJob,
        if ok { AgentNoticeTone::Success } else { AgentNoticeTone::Failure },
        if ok { "Background job finished" } else { "Background job failed" },
        &format!("{} · {ending} after {elapsed}", job.label()),
        false,
    )?;
    let text = [
        "[Aiden follow-up: background job]".to_owned(),
        format!("Background job {} (`{}`) {ending} after {elapsed}.", job.id, job.command),
        output,
        if ok {
            "Carry on with what this job was for, or tell the person it finished if that is all that was left."
        } else {
            "Look into why it ended and fix it if that is part of your task; otherwise tell the person."
        }
        .to_owned(),
    ]
    .join("\n\n");
    Ok((notice, text))
}

/// `onEnded`: hands the ended job's notice to the window's delivery, which wakes the chat.
pub fn on_job_ended(ui: UiSender, clock: Arc<dyn Clock>, notices: Arc<NoticesOnTheWay>) -> OnJobEnded {
    Arc::new(move |job, tail| {
        let Ok((notice, text)) = job_ended_notice(job, tail, clock.now_ms()) else { return };
        // Nobody waits for the outcome: the delivery keeps and logs what it could not post.
        let (reply, _) = mpsc::channel();
        ui.try_send(UiEvent::App(AppEvent::GitHub(GitHubEvent::Notice {
            chat_id: job.chat_id.clone(),
            notice,
            text,
            wake: true,
            reply,
            on_the_way: Some(notices.begin(&job.chat_id)),
        })));
    })
}

/// The newest [`MAX_REMEMBERED`] ids.
#[derive(Default)]
struct Remembered {
    ids: HashSet<String>,
    order: VecDeque<String>,
}

impl Remembered {
    /// False when it was there already.
    fn add(&mut self, id: &str) -> bool {
        if !self.ids.insert(id.to_owned()) {
            return false;
        }
        self.order.push_back(id.to_owned());
        if self.order.len() > MAX_REMEMBERED
            && let Some(oldest) = self.order.pop_front()
        {
            self.ids.remove(&oldest);
        }
        true
    }
}

#[derive(Default)]
struct Observed {
    settled_runs: Remembered,
    /// Recently deleted chats, so a run that ends after its chat is gone leaves no window behind.
    deleted_chats: Remembered,
}

/// The parts of follow-through that watch every chat's runs and jobs.
pub struct DesktopFollowThrough {
    pub answering: Arc<AnsweringRuns>,
    pub settlement: Arc<ChatSettlement>,
    /// The notice delivery, filled in when the window first posts one.
    pub notices: NoticeSlot,
    jobs: Arc<BackgroundJobs>,
    observed: Arc<Mutex<Observed>>,
    unsubscribe: Option<Box<dyn FnOnce() + Send>>,
}

impl std::fmt::Debug for DesktopFollowThrough {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopFollowThrough").finish_non_exhaustive()
    }
}

/// Timers on the background runtime; their callbacks may block while processes end.
fn runtime_schedule(links: Arc<GoalLinks>) -> Schedule {
    Arc::new(move |delay, run| {
        let Some(handle) = links.handle() else { return Box::new(|| {}) as CancelTimer };
        let task = handle.spawn(async move {
            tokio::time::sleep(delay).await;
            drop(tokio::task::spawn_blocking(run));
        });
        Box::new(move || task.abort())
    })
}

impl DesktopFollowThrough {
    /// Watches `host_runs` and `jobs` from now on (`startFollowThrough`).
    pub fn new(
        jobs: Arc<BackgroundJobs>,
        host_runs: &HostRunRegistry,
        links: &Arc<GoalLinks>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let notices = NoticeSlot::default();
        let schedule = runtime_schedule(Arc::clone(links));
        let answering = AnsweringRuns::new(
            {
                let links = Arc::clone(links);
                Arc::new(move |chat_id| links.is_chat_busy(chat_id))
            },
            Arc::new(move || clock.now_ms() as f64),
            Arc::clone(&schedule),
        );
        let settlement = ChatSettlement::new(ChatSettlementOptions {
            has_stoppable_jobs: {
                let jobs = Arc::downgrade(&jobs);
                Arc::new(move |chat_id| jobs.upgrade().is_some_and(|jobs| jobs.has_settle_stoppable(chat_id)))
            },
            // A queued message that sends starts an answer, which cancels the window.
            is_chat_busy: {
                let (links, notices) = (Arc::clone(links), Arc::clone(&notices));
                Arc::new(move |chat_id| {
                    links.is_chat_busy(chat_id)
                        || lock(&notices).as_ref().is_some_and(|delivery| delivery.has_pending(chat_id))
                })
            },
            stop_settled: {
                let jobs = Arc::downgrade(&jobs);
                Arc::new(move |chat_id| {
                    if let Some(jobs) = jobs.upgrade() {
                        jobs.stop_settled(chat_id);
                    }
                    Ok(())
                })
            },
            schedule,
            log: Some(Arc::new(|message, error| {
                eprintln!("aiden background jobs: {message} {}", aiden_shared::redaction::redact_diagnostic_text(error))
            })),
        });
        let observed = Arc::new(Mutex::new(Observed::default()));
        {
            let (settlement, observed) = (Arc::downgrade(&settlement), Arc::clone(&observed));
            jobs.on_chat_change(Arc::new(move |chat_id| {
                if !lock(&observed).deleted_chats.ids.contains(chat_id)
                    && let Some(settlement) = settlement.upgrade()
                {
                    settlement.jobs_changed(chat_id);
                }
            }));
        }
        let unsubscribe = {
            let (answering, settlement, observed) =
                (Arc::clone(&answering), Arc::clone(&settlement), Arc::clone(&observed));
            host_runs.on_change(Arc::new(move |run: &HostRunSummary, removed| {
                {
                    let mut observed = lock(&observed);
                    let seen = if !removed && run.state.is_terminal() {
                        !observed.settled_runs.add(&run.run_id)
                    } else {
                        removed && observed.settled_runs.ids.contains(&run.run_id)
                    };
                    if seen || observed.deleted_chats.ids.contains(&run.chat_id) {
                        return;
                    }
                }
                answering.host_run_changed(run, removed);
                settlement.host_run_changed(run, removed);
            }))
        };
        Self { answering, settlement, notices, jobs, observed, unsubscribe: Some(unsubscribe) }
    }

    /// `deleteChatFollowThrough`, the runs and jobs half: the chat's jobs stop and their logs go.
    pub fn delete_chat(&self, chat_id: &str) {
        self.answering.delete_chat(chat_id);
        self.settlement.clear(chat_id);
        lock(&self.observed).deleted_chats.add(chat_id);
        let (jobs, chat_id) = (Arc::clone(&self.jobs), chat_id.to_owned());
        // Ending processes may take their grace period; the window does not wait for it.
        std::thread::spawn(move || {
            jobs.stop_chat(&chat_id, aiden_chat_orchestration::background_jobs::JobEndReason::ChatDeleted, true);
        });
    }

    /// `shutdownFollowThrough`: no more windows, and every job Aiden started ends with it.
    pub fn shutdown(&mut self) {
        if let Some(unsubscribe) = self.unsubscribe.take() {
            unsubscribe();
        }
        self.settlement.shutdown();
        self.answering.shutdown();
        self.jobs.shutdown();
    }
}

/// Why a check can't run in the chat's folder, or where it runs (workspace id and folder).
pub type CheckFolder = Arc<dyn Fn(&str) -> Result<(String, PathBuf), String> + Send + Sync>;

/// `goalChecks`' `run`: the command in the chat's workspace folder, in its own recorded process
/// group, ended at ten minutes or when the check is stopped.
pub struct DesktopCheckDeps {
    pub folder: CheckFolder,
    pub jobs: Arc<BackgroundJobs>,
    pub env: EnvSnapshot,
    pub clock: Arc<dyn Clock>,
    pub changed: Arc<dyn Fn() + Send + Sync>,
}

impl std::fmt::Debug for DesktopCheckDeps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopCheckDeps").finish_non_exhaustive()
    }
}

#[async_trait]
impl GoalCheckRunnerDeps for DesktopCheckDeps {
    async fn run(&self, input: &GoalCheckInput, signal: CancellationToken) -> Result<DoneWhenRunResult, CheckRunError> {
        let (workspace_id, cwd) = (self.folder)(&input.chat_id).map_err(CheckRunError::Interrupted)?;
        if workspace_id != input.workspace_id {
            return Err(CheckRunError::Interrupted(
                "Folder access is off for this chat, so the check can't run.".to_owned(),
            ));
        }
        let id = self.jobs.new_job_id();
        let mut env = agent_run_command_env(&self.env);
        env.push((BACKGROUND_JOB_MARKER.to_owned(), id.clone()));
        let abort = AbortSignal::new();
        let options = BoundedShellOptions {
            command: input.command.clone(),
            cwd,
            env,
            timeout: DONE_WHEN_TIMEOUT,
            max_output_bytes: MAX_CHECK_OUTPUT_BYTES,
            signal: Some(abort.clone()),
            input: None,
            clock: Arc::clone(&self.clock),
        };
        let (jobs, chat_id) = (Arc::clone(&self.jobs), input.chat_id.clone());
        let (reply, mut result) = tokio::sync::oneshot::channel();
        // Its own thread: a runtime that goes away does not wait ten minutes for a check.
        std::thread::spawn(move || {
            let record = |group: i32| jobs.record_check_group(&id, group, &workspace_id, &chat_id);
            let hooks = BoundedShellHooks { record_group: Some(&record), ..BoundedShellHooks::default() };
            drop(reply.send(run_bounded_shell_command_with(&options, hooks)));
        });
        let result = tokio::select! {
            result = &mut result => result,
            () = signal.cancelled() => {
                abort.abort();
                result.await
            }
        };
        match result {
            Ok(Ok((result, _))) => Ok(DoneWhenRunResult {
                exit_code: if result.output_limit_exceeded { None } else { result.exit_code },
                timed_out: result.timed_out,
                aborted: result.aborted,
                output: [result.stdout, result.stderr]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n"),
            }),
            Ok(Err(error)) => Err(CheckRunError::Interrupted(error.to_string())),
            Err(_) => Err(CheckRunError::Failed("The check did not report a result.".to_owned())),
        }
    }

    fn on_change(&self, _chat_id: &str) {
        (self.changed)();
    }
}
