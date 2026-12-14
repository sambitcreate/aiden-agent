//! Rust-only (the TS cases of `renderer/components/follow-through-chips.test.tsx` run against the
//! Rune view in aiden-feature-composer's parity suite): the follow-through chips above the composer
//! in the real app, read from the real services as `useChatFollowThrough` reads
//! `chats:followThrough` — a background job the chat started (a real `sleep` child) and a
//! check-back it set. Set `AIDEN_SNAP_DIR` for light and dark screenshots of the open lists.

use std::path::Path;

use aiden_chat_orchestration::background_jobs::StartJobInput;
use aiden_e2e::{AppHarness, Options};
use aiden_github::follow_through::check_backs::CheckBackOutcome;
use aiden_github::follow_through::wake_up_time::WakeUpWhen;

fn snap_both_themes(app: &mut AppHarness, stem: &str) {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    drop(std::fs::create_dir_all(&dir));
    for (mode, suffix) in [(aiden_theme::AppearanceMode::Light, "light"), (aiden_theme::AppearanceMode::Dark, "dark")] {
        app.h.update(|s, _| {
            s.appearance.mode = mode;
            s.apply_appearance();
        });
        app.advance_clock(400);
        app.pump();
        drop(app.h.snap_to(Path::new(&dir).join(format!("{stem}-{suffix}.png"))));
    }
    app.h.update(|s, _| {
        s.appearance.mode = aiden_theme::AppearanceMode::Light;
        s.apply_appearance();
    });
    app.pump();
}

/// A chat in a folder workspace with one running background job.
fn chat_with_a_job(app: &mut AppHarness) -> (String, String) {
    app.finish_lm_studio_onboarding();
    app.send("Start the dev server");
    app.wait_for_reply("Start the dev server");
    let chat_id = app.state().transcript.chat_id.clone();
    let workspace_id = app.state().top_bar_workspace_entry().expect("a workspace").id.clone();
    let cwd = app.workspace_dir().to_path_buf();
    let job = app
        .state()
        .services
        .background_jobs
        .start(StartJobInput {
            chat_id: &chat_id,
            workspace_id: &workspace_id,
            cwd: &cwd,
            command: "sleep 60",
            description: Some("Run the dev server"),
            env: Vec::new(),
            stop_when_chat_settles: false,
        })
        .expect("the job starts");
    (chat_id, job.id)
}

#[test]
fn a_running_job_shows_its_chip_above_the_composer_and_stop_ends_it() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let (chat_id, job_id) = chat_with_a_job(&mut app);

    app.wait_until("the jobs chip", |a| a.button("1 background job running").is_some());
    assert!(app.has_text_containing("1 in background"));
    app.click_button("1 background job running");
    let dialog = app.role("dialog", "Background jobs").expect("the Background jobs list");
    let prefix = format!("{}/", dialog.info.path);
    let texts: Vec<String> = app
        .h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && e.path.starts_with(&prefix))
        .filter_map(|e| e.text)
        .collect();
    assert!(texts.iter().any(|t| t == "Run the dev server"), "{texts:?}");
    assert!(texts.iter().any(|t| t.starts_with("Running for ")), "{texts:?}");
    assert!(app.has_text_containing("Jobs stop when you quit Aiden or turn off folder access."));
    snap_both_themes(&mut app, "follow-through-jobs");

    app.click_button("Stop");
    app.wait_until("the job stops", |a| {
        a.state().services.background_jobs.get(&chat_id, &job_id).is_some_and(|job| job.state.as_str() != "running")
    });
    app.wait_until("the chip goes", |a| a.button("1 background job running").is_none());
    assert!(app.role("dialog", "Background jobs").is_none(), "the list closes with its last running job");
}

#[test]
fn a_check_back_shows_its_chip_and_cancel_removes_it() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    let (chat_id, job_id) = chat_with_a_job(&mut app);
    let set = app.state().services.github.check_backs.set(
        &chat_id,
        WakeUpWhen::InMinutes(30),
        "See whether the deploy finished",
        None,
    );
    assert!(matches!(set, CheckBackOutcome::Ok(_)), "{set:?}");

    let chip = |a: &AppHarness| {
        a.all("button").into_iter().find(|n| n.name().is_some_and(|name| name.starts_with("Checking back ")))
    };
    app.wait_until("the check-back chip", |a| chip(a).is_some());
    let node = chip(&app).expect("the check-back chip");
    app.h.click_node(&node);
    app.pump();
    assert!(app.role("dialog", "Check-backs").is_some());
    assert!(app.has_text_containing("See whether the deploy finished"));
    snap_both_themes(&mut app, "follow-through-check-backs");

    let cancel = app
        .all("button")
        .into_iter()
        .find(|n| n.name().is_some_and(|name| name.starts_with("Cancel check-back")))
        .expect("Cancel check-back");
    app.h.click_node(&cancel);
    app.pump();
    assert!(app.state().services.github.check_backs.list(&chat_id).is_empty(), "the check-back is cancelled");
    app.wait_until("the check-back chip goes", |a| chip(a).is_none());
    assert!(app.button("1 background job running").is_some(), "the job chip stays");
    drop(app.state().services.background_jobs.stop(
        &chat_id,
        &job_id,
        aiden_chat_orchestration::background_jobs::JobEndReason::Stopped,
    ));
}
