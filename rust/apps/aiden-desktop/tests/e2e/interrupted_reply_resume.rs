//! port-of: tests/e2e/interrupted-reply-resume.spec.ts

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};

const RESUME_TURN: &str = "Continue where you left off.";

fn run_interrupted_case(ending: &str) {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let prompt = format!("Write the long report before the {ending}");
    let reply = app.provider.enqueue_streamed_reply(&prompt).expect("enqueue streamed reply");
    app.send(&prompt);
    reply.push("The first section of the report");
    app.wait_until("streamed text visible", |a| a.has_text_containing("The first section of the report"));

    let mut app = if ending == "crash" { app.relaunch_after_crash(|_| {}) } else { app.relaunch() };

    app.wait_until("prompt visible after relaunch", |a| a.has_text_containing(&prompt));
    app.wait_until("interrupted reply card visible", |a| a.has_text("This reply was interrupted"));
    assert!(app.button("Resume").is_some(), "Resume button should be visible");

    // Never automatic: nothing is sent until the person chooses Resume.
    for _ in 0..10 {
        app.pump();
    }
    assert!(!app.has_text_containing(RESUME_TURN), "must never resume automatically");

    app.click_button("Resume");
    app.wait_until("resume turn visible", |a| a.has_text_containing(RESUME_TURN));
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    assert!(!app.has_text("This reply was interrupted"), "interrupted card should disappear after Resume");
}

/// ts: a reply cut short by a ${ending} offers Resume after relaunch and never resumes on its own
#[test]
fn a_reply_cut_short_by_an_ending_offers_resume_after_relaunch_and_never_resumes_on_its_own() {
    for ending in ["crash", "quit"] {
        run_interrupted_case(ending);
    }
}

/// ts: a reply stopped with Stop does not offer Resume after relaunch
#[test]
fn a_reply_stopped_with_stop_does_not_offer_resume_after_relaunch() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    let prompt = "Write something I will stop";
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("enqueue streamed reply");
    app.send(prompt);
    reply.push("A start that gets stopped");
    app.wait_until("streamed text visible", |a| a.has_text_containing("A start that gets stopped"));

    app.click_button("Stop generating");
    app.wait_until("stop settled", |a| a.button("Stop generating").is_none());

    let mut app = app.relaunch();
    app.wait_until("prompt visible after relaunch", |a| a.has_text_containing(prompt));
    for _ in 0..10 {
        app.pump();
    }
    assert!(!app.has_text("This reply was interrupted"), "stopped reply must not offer Resume");
}
