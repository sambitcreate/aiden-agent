//! Port of `main/services/aiden-remote-background-jobs.ts` (`chat:jobs`, contract revision 49):
//! what the agent left running for a chat, the ports each job serves on this computer, and Stop.
//! The computer's one job registry answers; this file only projects it for the wire.

use std::sync::Arc;

use aiden_chat_orchestration::background_jobs::{BackgroundJobView, JobEndReason, JobState, is_background_job_id};
use aiden_json::Value;
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::ports::BackgroundJobsPort;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_remote_proto::background_jobs::{
    BackgroundJob, BackgroundJobs, MAX_BACKGROUND_JOB_LABEL, MAX_BACKGROUND_JOB_PORTS, MAX_BACKGROUND_JOBS,
};
use aiden_remote_proto::time::iso_millis;

/// `AidenRemoteBackgroundJobRegistry`: the computer's jobs.
pub trait BackgroundJobRegistry: Send + Sync {
    /// The chat's jobs.
    fn list(&self, chat_id: &str) -> Vec<BackgroundJobView>;
    /// Returns once the job has ended; an error for a job the chat does not have.
    fn stop(&self, chat_id: &str, job_id: &str) -> Result<(), String>;
}

fn clip(text: &str, maximum: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= maximum {
        return flat;
    }
    let mut cut: String = flat.chars().take(maximum - 1).collect();
    cut.push('…');
    cut
}

/// `projectAidenRemoteBackgroundJob(view)`.
fn project(view: &BackgroundJobView) -> BackgroundJob {
    let running = view.state == JobState::Running;
    let ended_by_itself = matches!(view.state, JobState::Exited | JobState::Failed);
    let label = clip(view.label(), MAX_BACKGROUND_JOB_LABEL);
    let time = |ms: i64| iso_millis(ms).unwrap_or_default();
    BackgroundJob {
        id: view.id.clone(),
        label: if label.is_empty() { "Background job".to_owned() } else { label },
        state: view.state.as_str().to_owned(),
        started_at: time(view.started_at),
        ended_at: (!running).then(|| time(view.ended_at.unwrap_or(view.started_at))),
        exit_code: view.exit_code.filter(|_| ended_by_itself).map(i64::from),
        end_reason: (view.state == JobState::Stopped)
            .then(|| view.end_reason.unwrap_or(JobEndReason::Person).as_str().to_owned()),
        from_command: view.origin.as_deref() == Some("command"),
        ports: if running {
            view.ports.iter().take(MAX_BACKGROUND_JOB_PORTS).map(|port| i64::from(*port)).collect()
        } else {
            Vec::new()
        },
    }
}

/// `AidenRemoteBackgroundJobService`.
pub struct RemoteBackgroundJobService {
    jobs: Arc<dyn BackgroundJobRegistry>,
}

impl RemoteBackgroundJobService {
    /// Over the computer's job registry.
    pub fn new(jobs: Arc<dyn BackgroundJobRegistry>) -> Self {
        Self { jobs }
    }

    fn listed(&self, chat_id: &str) -> Value {
        let mut views = self.jobs.list(chat_id);
        views.sort_by_key(|view| (view.state != JobState::Running, std::cmp::Reverse(view.started_at)));
        BackgroundJobs { jobs: views.iter().take(MAX_BACKGROUND_JOBS).map(project).collect() }.to_value()
    }
}

impl BackgroundJobsPort for RemoteBackgroundJobService {
    fn list(&self, chat_id: &str) -> HostResult<Value> {
        Ok(self.listed(chat_id))
    }

    /// Stops a running job (polite, then forced) and returns the chat's list. A finished one is
    /// returned as it is.
    fn stop<'a>(&'a self, chat_id: &'a str, job_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            if !is_background_job_id(job_id) || !self.jobs.list(chat_id).iter().any(|job| job.id == job_id) {
                return Err(HostError::service(ErrorCode::NotFound, "This chat has no such background job.", 404));
            }
            // A job may need its whole grace period to end.
            let (jobs, chat, job) = (Arc::clone(&self.jobs), chat_id.to_owned(), job_id.to_owned());
            tokio::task::spawn_blocking(move || jobs.stop(&chat, &job))
                .await
                .map_err(|error| HostError::msg(error.to_string()))?
                .map_err(HostError::msg)?;
            Ok(self.listed(chat_id))
        })
    }
}
