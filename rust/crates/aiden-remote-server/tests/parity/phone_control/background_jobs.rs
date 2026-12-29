//! The router fixture's background jobs: the production service over a computer's three jobs, one
//! finished and two running (`aiden-remote-router.test.ts`).

use std::sync::{Arc, Mutex};

use aiden_chat_orchestration::background_jobs::{BackgroundJobView, JobEndReason, JobState};
use aiden_remote_host::ports::BackgroundJobsPort;
use aiden_remote_server::background_jobs::{BackgroundJobRegistry, RemoteBackgroundJobService};

use crate::support::Calls;

const NOW: i64 = 1_800_000_000_000;

struct Computer {
    jobs: Mutex<Vec<BackgroundJobView>>,
    calls: Calls,
}

fn job(id: &str, command: &str, started_ms_ago: i64) -> BackgroundJobView {
    BackgroundJobView {
        id: id.to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        state: JobState::Running,
        command: command.to_owned(),
        description: None,
        started_at: NOW - started_ms_ago,
        ended_at: None,
        exit_code: None,
        signal: None,
        stop_when_chat_settles: false,
        end_reason: None,
        origin: None,
        ports: Vec::new(),
        pid: 4_321,
    }
}

impl BackgroundJobRegistry for Computer {
    fn list(&self, chat_id: &str) -> Vec<BackgroundJobView> {
        self.jobs.lock().unwrap().iter().filter(|job| job.chat_id == chat_id).cloned().collect()
    }

    fn stop(&self, chat_id: &str, job_id: &str) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("job-stop:{chat_id}:{job_id}"));
        let mut jobs = self.jobs.lock().unwrap();
        let job = jobs.iter_mut().find(|job| job.id == job_id).ok_or("No such job.")?;
        job.state = JobState::Stopped;
        job.end_reason = Some(JobEndReason::Person);
        job.ended_at = Some(NOW);
        Ok(())
    }
}

pub fn service(calls: Calls) -> Arc<dyn BackgroundJobsPort> {
    let jobs = vec![
        BackgroundJobView {
            state: JobState::Failed,
            exit_code: Some(1),
            ended_at: Some(NOW - 60_000),
            ..job("job_00000001", "npm run build", 90_000)
        },
        BackgroundJobView {
            description: Some("Run the dev server".to_owned()),
            ports: vec![5173],
            ..job("job_1a2b3c4d", "npm run dev", 120_000)
        },
        BackgroundJobView {
            origin: Some("command".to_owned()),
            ports: vec![3000],
            ..job("job_5e6f7a8b", "node api.js &", 5_000)
        },
    ];
    Arc::new(RemoteBackgroundJobService::new(Arc::new(Computer { jobs: Mutex::new(jobs), calls })))
}

/// What a phone reads of one job the fixture's three do not show.
#[test]
fn a_job_is_named_by_its_command_cut_to_fit_and_keeps_its_ports_to_itself_once_stopped() {
    let long = format!("run \n {}", "x".repeat(400));
    let mut stopped = job("job_0000000a", &long, 1_000);
    stopped.state = JobState::Stopped;
    stopped.ports = vec![1, 2, 3];
    stopped.exit_code = Some(143);
    let mut busy = job("job_0000000b", "   ", 2_000);
    busy.ports = vec![1, 2, 3, 4, 5, 6];
    let calls = Calls::default();
    let service = RemoteBackgroundJobService::new(Arc::new(Computer { jobs: Mutex::new(vec![stopped, busy]), calls }));
    let listed = service.list("chat-1").unwrap();
    // The phones' own parser takes it.
    let parsed = aiden_remote_proto::background_jobs::parse_background_jobs(&listed).unwrap().jobs;
    assert_eq!(parsed[0].label, "Background job");
    assert_eq!(parsed[0].ports, [1, 2, 3, 4, 5]);
    assert_eq!(parsed[1].label.chars().count(), 200);
    assert!(parsed[1].label.starts_with("run xxx") && parsed[1].label.ends_with('…'));
    assert_eq!((parsed[1].exit_code, parsed[1].ports.len()), (None, 0));
    assert_eq!(parsed[1].end_reason.as_deref(), Some("person"));
    assert_eq!(parsed[1].ended_at.as_deref(), Some(parsed[1].started_at.as_str()), "a job never seen ending");
    assert_eq!(service.list("another-chat").unwrap(), aiden_json::json!({ "jobs": [] }));
}
