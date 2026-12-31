//! The open chat's follow-through (`chats:followThrough`, `follow-through-main.ts`
//! `chatFollowThrough`) and the composer's follow-through chips host
//! (`renderer/components/follow-through-chips.tsx`, `use-composer-context-chips.ts`).
//!
//! The state is the shared contract, `aiden_shared::follow_through::ChatFollowThroughV1`: this
//! chat's background jobs, followed pull requests and pending check-backs. It is re-read from the
//! live services (no copy of their state) at most once a second while the window polls, and at
//! once after the person stops, cancels or nudges something.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use aiden_core::Clock as _;

use aiden_chat_orchestration::background_jobs::{BackgroundJobView, JOB_TAIL_CHARS, JobEndReason, signal_name};
use aiden_feature_composer::{FollowThroughChipsHost, FollowThroughChipsState, JobOutputView};
use aiden_github::follow_through::pull_request_follows::FollowNudgeKind;
use aiden_github::follow_through::{PullRequestFollowEndReason, wake_up_time};
use aiden_shared::follow_through::{
    BackgroundJobSummaryView, ChatFollowThroughV1, CheckBackView, PullRequestFollowView, empty_chat_follow_through,
    has_active_follow_through,
};
use rune::Tx;

use crate::app::App;

/// How often the open chat's follow-through is re-read while the window polls.
const REFRESH_EVERY: Duration = Duration::from_secs(1);
/// `refetchInterval: 4_000` on a shown job's output.
const OUTPUT_EVERY: Duration = Duration::from_secs(4);

#[derive(Debug, Default)]
pub struct DesktopFollowThroughChips {
    /// The chat `state` describes.
    pub chat_id: Option<String>,
    pub state: Option<ChatFollowThroughV1>,
    pub ui: FollowThroughChipsState,
    outputs: HashMap<String, JobOutputView>,
    /// Jobs asked to stop that still run, of any chat.
    stopping: HashSet<String>,
    /// When (the app clock's monotonic time) the follow-through and the shown outputs were last read.
    last_refresh: Option<Duration>,
    last_output_read: Option<Duration>,
}

/// `BackgroundJobView` in the shared IPC shape (`chats:followThrough` `jobs`).
pub fn job_summary(job: &BackgroundJobView) -> BackgroundJobSummaryView {
    BackgroundJobSummaryView {
        id: job.id.clone(),
        chat_id: job.chat_id.clone(),
        workspace_id: job.workspace_id.clone(),
        command: job.command.clone(),
        description: job.description.clone(),
        state: job.state.as_str().to_owned(),
        started_at: job.started_at as f64,
        ended_at: job.ended_at.map(|at| at as f64),
        exit_code: job.exit_code,
        signal: job.signal.map(signal_name),
        end_reason: job.end_reason.map(|reason| reason.as_str().to_owned()),
        output_bytes: 0,
        ports: (!job.ports.is_empty()).then(|| job.ports.clone()),
        origin: job.origin.clone(),
    }
}

/// `chatFollowThrough(chatId)` from the live services.
pub fn chat_follow_through(app: &App, chat_id: &str) -> ChatFollowThroughV1 {
    let mut state = empty_chat_follow_through(chat_id);
    state.jobs = app.services.background_jobs.list(chat_id).iter().map(job_summary).collect();
    state.pull_requests = crate::github_pr::follow_views(app, chat_id)
        .into_iter()
        .map(|f| PullRequestFollowView {
            host: f.host,
            repository: f.repository,
            number: f.number,
            url: f.url,
            title: f.title,
            started_at: f.started_at as f64,
            started_by: f.started_by,
            state: f.state,
            status: f.status,
            notices_sent: f.notices_sent,
            ended_at: f.ended_at.map(|at| at as f64),
            ended_reason: f.ended_reason,
            last_checked_at: f.last_checked_at.map(|at| at as f64),
            problem: f.problem,
        })
        .collect();
    state.check_backs = app
        .services
        .github
        .check_backs
        .list(chat_id)
        .into_iter()
        .map(|c| CheckBackView { id: c.id, fire_at: c.fire_at as f64, note: c.note, set_at: c.set_at as f64 })
        .collect();
    state
}

/// `useChatFollowThrough(chatId, started && hasFolder && !accessOff)`: the chat this window reads.
fn enabled_chat(app: &App) -> Option<String> {
    let chat_id = app.open_chat_id()?.to_owned();
    let workspace = app.top_bar_workspace_entry()?;
    if workspace.folder_path.as_deref().is_none_or(str::is_empty)
        || app.workspace_permission_for(&workspace.id) == "none"
    {
        return None;
    }
    Some(chat_id)
}

/// Re-reads the open chat's follow-through now.
pub fn refresh(app: &mut App) -> bool {
    let chat_id = enabled_chat(app);
    let state = chat_id.as_deref().map(|id| chat_follow_through(app, id));
    let now = app.env.clock.monotonic();
    let chips = &mut app.follow_through_chips;
    chips.last_refresh = Some(now);
    let mut changed = false;
    let was_active = has_active_follow_through(chips.state.as_ref());
    let now_active = has_active_follow_through(state.as_ref());
    if chips.chat_id != chat_id {
        chips.chat_id = chat_id;
        let had_ui = chips.ui.open.is_some()
            || !chips.ui.outputs_shown.is_empty()
            || !chips.ui.cancelling.is_empty()
            || !chips.outputs.is_empty();
        chips.ui = FollowThroughChipsState::default();
        chips.outputs.clear();
        if was_active || now_active || had_ui {
            changed = true;
        }
    }
    // A row whose cancel already landed is gone from the list: forget it.
    if let Some(next) = &state {
        chips.ui.cancelling.retain(|id| next.check_backs.iter().any(|c| &c.id == id));
    }
    if chips.state != state {
        chips.state = state;
        if was_active || now_active {
            changed = true;
        }
    }
    if !now_active && chips.ui.open.is_some() {
        chips.ui.open = None;
        changed = true;
    }
    changed
}

fn read_output(app: &mut App, job_id: &str) {
    let Some(chat_id) = app.follow_through_chips.chat_id.clone() else { return };
    let view = match app.services.background_jobs.read(&chat_id, job_id, JOB_TAIL_CHARS) {
        Ok((_, output, truncated)) => JobOutputView::Text { output, truncated },
        Err(_) => JobOutputView::Unavailable,
    };
    app.follow_through_chips.outputs.insert(job_id.to_owned(), view);
    // The person is looking at the chat's jobs: its quiet window starts over.
    app.goals.follow_through.settlement.person_active(&chat_id);
}

/// The poll hook: re-reads the follow-through once a second and shown outputs every 4 s.
pub fn tick(app: &mut App, tx: &mut Tx) -> bool {
    let now = app.env.clock.monotonic();
    let due = app.follow_through_chips.last_refresh.is_none_or(|at| now.saturating_sub(at) >= REFRESH_EVERY);
    let mut changed = due && refresh(app);
    let shown: Vec<String> = app.follow_through_chips.ui.outputs_shown.iter().cloned().collect();
    if !shown.is_empty()
        && app.follow_through_chips.ui.open.is_some()
        && app.follow_through_chips.last_output_read.is_none_or(|at| now.saturating_sub(at) >= OUTPUT_EVERY)
    {
        app.follow_through_chips.last_output_read = Some(now);
        let before = app.follow_through_chips.outputs.clone();
        for id in &shown {
            read_output(app, id);
        }
        changed |= before != app.follow_through_chips.outputs;
    }
    if has_active_follow_through(app.follow_through_chips.state.as_ref()) {
        // Jobs end, follows move and check-backs fire on their own: look again soon.
        let period = if app.follow_through_chips.ui.open.is_some() { REFRESH_EVERY } else { REFRESH_EVERY * 5 };
        app.periodic_wakes.ask(tx, "follow-through-chips", period);
    }
    changed
}

/// `botWakeUpWhen(fireAt, now, zone)`: "at 3:10 PM", "tomorrow at 3:10 PM", "on Dec 18 at 3:10 PM".
pub fn check_back_when(fire_at: i64, now: i64, zone: &str) -> String {
    let clock = wake_up_time::check_back_clock(fire_at, zone);
    let day = wake_up_time::local_clock_parts(fire_at, zone).date;
    if day == wake_up_time::local_clock_parts(now, zone).date {
        return format!("at {clock}");
    }
    if day == wake_up_time::local_clock_parts(now + 24 * 60 * 60 * 1_000, zone).date {
        return format!("tomorrow at {clock}");
    }
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let mut parts = day.split('-').skip(1);
    let month = parts.next().and_then(|m| m.parse::<usize>().ok()).and_then(|m| MONTHS.get(m.wrapping_sub(1)));
    let date = parts.next().and_then(|d| d.parse::<u32>().ok());
    match (month, date) {
        (Some(month), Some(date)) => format!("on {month} {date} at {clock}"),
        _ => format!("at {clock}"),
    }
}

impl FollowThroughChipsHost for App {
    fn follow_through(&self) -> Option<&ChatFollowThroughV1> {
        self.follow_through_chips.state.as_ref()
    }

    fn follow_through_chips_state(&self) -> &FollowThroughChipsState {
        &self.follow_through_chips.ui
    }

    fn follow_through_chips_state_mut(&mut self) -> &mut FollowThroughChipsState {
        &mut self.follow_through_chips.ui
    }

    fn follow_through_now(&self) -> f64 {
        self.now() as f64
    }

    fn check_back_when(&self, fire_at: f64, now: f64) -> String {
        check_back_when(fire_at as i64, now as i64, &aiden_schedule::tz::system_timezone())
    }

    fn background_job_output(&self, job_id: &str) -> JobOutputView {
        self.follow_through_chips.outputs.get(job_id).cloned().unwrap_or(JobOutputView::Loading)
    }

    fn read_background_job_output(&mut self, job_id: &str, _tx: &mut Tx) {
        read_output(self, job_id);
    }

    fn stop_background_job(&mut self, job_id: &str, _tx: &mut Tx) {
        let Some(chat_id) = self.follow_through_chips.chat_id.clone() else { return };
        if !self.follow_through_chips.stopping.insert(job_id.to_owned()) {
            return;
        }
        let (jobs, id) = (Arc::clone(&self.services.background_jobs), job_id.to_owned());
        let stopped = job_id.to_owned();
        let landed = move |app: &mut App, answer: Result<(), String>| {
            app.follow_through_chips.stopping.remove(&stopped);
            if let Err(error) = answer {
                app.toast_error_now(if error.is_empty() { "The job could not be stopped." } else { &error }, None);
            }
            refresh(app);
        };
        let asked = self.run_apart(move || jobs.stop(&chat_id, &id, JobEndReason::Person).map(drop), landed);
        if let Err(error) = asked {
            self.follow_through_chips.stopping.remove(job_id);
            self.toast_error_now(&error, None);
        }
    }

    fn background_job_stopping(&self, job_id: &str) -> bool {
        self.follow_through_chips.stopping.contains(job_id)
    }

    fn stop_following_pull_request(&mut self, follow: &PullRequestFollowView, _tx: &mut Tx) {
        let Some(chat_id) = self.follow_through_chips.chat_id.clone() else { return };
        self.services.github.pr_follows.stop(
            &chat_id,
            &follow.host,
            &follow.repository,
            follow.number,
            PullRequestFollowEndReason::Person,
        );
        refresh(self);
    }

    fn nudge_followed_pull_requests(&mut self, _tx: &mut Tx) {
        if let Some(chat_id) = self.follow_through_chips.chat_id.clone() {
            self.services.github.pr_follows.nudge(&chat_id, FollowNudgeKind::Action);
        }
    }

    fn nudge_all_followed_pull_requests(&mut self, _tx: &mut Tx) {
        self.services.github.pr_follows.nudge_all(FollowNudgeKind::Ambient);
    }

    fn cancel_check_back(&mut self, id: &str, _tx: &mut Tx) {
        let Some(chat_id) = self.follow_through_chips.chat_id.clone() else { return };
        if let Err(error) = self.services.github.cancel_check_back(&chat_id, id) {
            // The row comes back when the cancel fails.
            self.follow_through_chips.ui.cancelling.remove(id);
            self.toast_error_now(&error, None);
        }
        refresh(self);
    }

    fn open_follow_through_link(&mut self, url: &str, workspace_id: Option<&str>, tx: &mut Tx) {
        let options = aiden_browser::link_opener::OpenLinkOptions {
            workspace_id: workspace_id.map(str::to_owned),
            ..Default::default()
        };
        aiden_feature_transcript::link_open::open_link(self, url, options, tx);
    }
}
