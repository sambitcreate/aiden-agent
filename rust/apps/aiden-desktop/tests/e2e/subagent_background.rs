//! port-of: tests/e2e/subagent-background.spec.ts

use std::path::Path;

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_composer::{SUBAGENT_PILL_KEY, SUBAGENT_PILL_TRIGGER_KEY};
use aiden_feature_transcript::list::SCROLL_KEY;
use aiden_json::{Object, Value};

fn object(val: Value) -> Object {
    val.as_object().expect("json object").clone()
}

fn snap(app: &mut AppHarness, name: &str) {
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        app.h.advance(400.0);
        app.pump();
        std::fs::create_dir_all(&dir).unwrap();
        drop(app.h.snap_to(Path::new(&dir).join(name)));
    }
}

/// The sidebar chat row's `role="img"` Working mark (`chat-row-status.tsx`).
fn sidebar_has_working_indicator(app: &AppHarness) -> bool {
    app.all("image").iter().any(|n| n.name() == Some("Working") && n.key().ends_with("-working"))
}

/// Whether an element showing `text` sits inside the window (Playwright's `toBeInViewport`).
fn text_in_viewport(app: &AppHarness, text: &str) -> bool {
    let (width, height) = app.options().viewport;
    app.h.elements().iter().any(|e| {
        let [x, y, w, h] = e.rect;
        !e.inert
            && e.text.as_deref().is_some_and(|t| t.contains(text))
            && x >= 0.0
            && y >= 0.0
            && x + w <= width + 1.0
            && y + h <= height + 1.0
    })
}

/// Scrolls the transcript up until `top_text` shows (`scrollTranscriptToTop`).
fn scroll_transcript_to_top(app: &mut AppHarness, top_text: &str) {
    for _ in 0..60 {
        if text_in_viewport(app, top_text) {
            break;
        }
        assert!(app.h.wheel(SCROLL_KEY, 2000.0), "transcript scrollport wheels up");
        app.pump();
    }
    app.pump();
}

/// ts: background subagents stay live after parent turn settles with cross-turn pill, sidebar Working state, and Stop all
#[test]
fn background_subagents_stay_live_after_parent_turn_settles_with_cross_turn_pill_sidebar_working_state_and_stop_all() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();

    // Seed enough content so scrolling up moves the background card off screen and reveals the pill.
    let intro_prompt = "Background E2E intro: write a long overview.";
    let intro = app.provider.enqueue_streamed_reply(intro_prompt).expect("enqueue intro");
    app.send_with_button(intro_prompt);
    for index in 1..=40 {
        intro.push(&format!("Intro paragraph {index}.\n\n"));
    }
    intro.finish(false);
    app.wait_until("intro settles", |a| a.has_text_containing("Intro paragraph 40."));

    // Launch a background scout (default execution: "background") whose stream stays open after parent settles.
    let bg_child = app.provider.enqueue_streamed_reply("E2E background child alpha").expect("enqueue bg child");
    let prompt = "Background E2E: kick off a scout in the background.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({
                    "tasks": [{
                        "role": "scout",
                        "label": "Audit logs in background",
                        "task": "E2E background child alpha"
                    }]
                })),
            }],
            final_text: "I started the background scout and will let you know when it finishes.".to_owned(),
        })
        .expect("enqueue scenario");
    app.send_with_button(prompt);

    // Parent turn finishes immediately while the background scout is still working.
    app.wait_until("parent turn settles", |a| {
        a.has_text_containing("I started the background scout and will let you know when it finishes.")
    });
    assert!(scenario.state().error.is_none());

    // Post-turn transcript card shows "Working in the background:".
    app.wait_until("post-turn background card visible", |a| {
        a.starting_with("button", "Working in the background:").is_some()
    });
    snap(&mut app, "subagent-background-card.png");

    // Sidebar chat row reflects the active background helper while the parent chat is idle.
    assert!(sidebar_has_working_indicator(&app), "sidebar must show Working while background helper runs");

    // Scroll away from the card to verify the latched floating pill + Hide + Stop all controls.
    scroll_transcript_to_top(&mut app, "Intro paragraph 1.");
    app.wait_until("floating background pill visible", |a| a.h.by_key(SUBAGENT_PILL_KEY).is_some());
    assert!(app.button("Hide background subagents").is_some());

    // Open the tray and verify Stop all is available while the parent turn is idle.
    app.click_key(SUBAGENT_PILL_TRIGGER_KEY);
    app.wait_until("Subagents tray opens", |a| a.role("dialog", "Subagents").is_some());
    assert!(app.button("Stop all").is_some());
    snap(&mut app, "subagent-background-tray.png");

    // Stop the background helper from the tray and verify it settles cleanly.
    app.click_button("Stop all");
    bg_child.finish(false);
    app.wait_until("background helper stops cleanly", |a| {
        a.button("Stop all").is_none()
            && !sidebar_has_working_indicator(a)
            && a.starting_with("button", "Ran 1 scout.").is_some()
    });
}
