//! `aiden serve` reaps leftover background jobs at launch, exactly as the desktop does
//! (`recoverRunningJobs` in the Electron launch path). A job group from a previous run is gone;
//! its ledger row must not survive into the new process.

use std::sync::Arc;

use crate::support::{FakeProbe, Profile};

/// No TS case: adopted jobs say "Aiden stops them when it next starts"; the server keeps that
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aiden_serve_reaps_the_leftover_background_jobs_ledger_at_startup() {
    let profile = Profile::new("http://127.0.0.1:1");
    let ledger = aiden_chat_orchestration::follow_through::running_jobs_path(&profile.user_data);
    std::fs::create_dir_all(ledger.parent().unwrap()).unwrap();
    // A group that no process on this machine owns: crash recovery cannot attribute or find it.
    std::fs::write(&ledger, r#"{"version":1,"jobs":[{"id":"job_0000beef","pid":999999,"processStart":null}]}"#)
        .unwrap();
    assert!(aiden_chat_orchestration::follow_through::load_running_jobs(&profile.user_data).len() == 1);
    let _host = profile.open(Arc::new(FakeProbe { alive: Vec::new() }), true).await.unwrap();
    assert!(
        aiden_chat_orchestration::follow_through::load_running_jobs(&profile.user_data).is_empty(),
        "Host::open must reap the leftover job ledger"
    );
}

/// A live group from a previous run, attributed by its `AIDEN_BACKGROUND_JOB` marker, is ended
/// when the server opens the profile, not just dropped from the ledger.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aiden_serve_ends_a_live_leftover_job_group_at_startup() {
    use std::os::unix::process::CommandExt as _;
    let profile = Profile::new("http://127.0.0.1:1");
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "sleep 60"])
        .env(aiden_chat_orchestration::follow_through::BACKGROUND_JOB_MARKER, "job_0000cafe")
        .process_group(0)
        .spawn()
        .unwrap();
    let group = child.id();
    let entry = aiden_chat_orchestration::follow_through::RunningJobEntry {
        id: "job_0000cafe".to_owned(),
        pid: group,
        process_start: aiden_chat_orchestration::follow_through::process_start_time(group),
        check: None,
        design: false,
    };
    aiden_chat_orchestration::follow_through::save_running_jobs(&profile.user_data, &[entry]).unwrap();
    let _host = profile.open(Arc::new(FakeProbe { alive: Vec::new() }), true).await.unwrap();
    // The group was signalled; reap the shell so `ps` no longer lists it.
    let status = child.wait().unwrap();
    assert!(!status.success(), "the leftover was ended by a signal, not left to finish: {status:?}");
    assert!(aiden_chat_orchestration::follow_through::process_group_members(group).is_empty());
    assert!(aiden_chat_orchestration::follow_through::load_running_jobs(&profile.user_data).is_empty());
}
