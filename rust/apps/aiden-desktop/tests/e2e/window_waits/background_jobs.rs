//! Stop on a background job whose program ignores the first ask: four seconds until it is killed.

use aiden_chat_orchestration::background_jobs::StartJobInput;
use aiden_e2e::{AppHarness, Options};

use super::timed;

/// Ignores the first ask to stop.
pub const STUBBORN: &str = "trap '' TERM; sleep 60";

pub fn chat_with_a_stubborn_job(app: &mut AppHarness) -> (String, String) {
    app.finish_lm_studio_onboarding();
    app.send("Start the dev server");
    app.wait_for_reply("Start the dev server");
    let chat_id = app.state().transcript.chat_id.clone();
    let workspace_id = app.state().top_bar_workspace_entry().expect("a workspace").id.clone();
    let cwd = app.workspace_dir().to_path_buf();
    let job = StartJobInput {
        chat_id: &chat_id,
        workspace_id: &workspace_id,
        cwd: &cwd,
        command: STUBBORN,
        description: Some("Run the dev server"),
        env: Vec::new(),
        stop_when_chat_settles: false,
    };
    let job = app.state().services.background_jobs.start(job).expect("the job starts");
    // The shell sets its trap first.
    aiden_e2e::pause(std::time::Duration::from_millis(300));
    (chat_id, job.id)
}

fn running(app: &AppHarness, chat: &str, job: &str) -> bool {
    app.state().services.background_jobs.get(chat, job).is_some_and(|job| job.state.as_str() == "running")
}

#[test]
fn a_job_that_takes_its_time_to_stop_is_shown_as_stopping() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let (chat, job) = chat_with_a_stubborn_job(&mut app);
    app.wait_until("the jobs chip", |a| a.button("1 background job running").is_some());
    app.click_button("1 background job running");

    timed(&mut app, "stopping a background job", |app| {
        app.click_button("Stop");
        app.pump();
    });
    assert!(running(&app, &chat, &job), "the window did not wait for the job to end");
    assert!(app.role("dialog", "Background jobs").is_some());
    assert!(app.is_disabled("button", "Stopping…"), "one press stops it");
    app.wait_until("the job stops", |a| !running(a, &chat, &job));
    app.wait_until("the chip goes", |a| a.button("1 background job running").is_none());
}
