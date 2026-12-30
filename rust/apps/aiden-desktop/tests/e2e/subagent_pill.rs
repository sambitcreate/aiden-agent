//! port-of: tests/e2e/subagent-pill.spec.ts

use std::path::Path;

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario, ToolScenarioHandle};
use aiden_fake_provider::StreamedReplyController;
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

/// Whether the first subagent card (`[data-subagent-group]`) sits inside the window.
fn subagent_card_in_viewport(app: &AppHarness) -> bool {
    let (width, height) = app.options().viewport;
    app.h.elements().iter().any(|e| {
        let [x, y, w, h] = e.rect;
        e.key.as_deref().is_some_and(|k| k.starts_with("subagent-group:"))
            && y + h > 0.0
            && y < height
            && x + w > 0.0
            && x < width
    })
}

/// Scrolls the transcript up until `top_text` (its first line) shows, as reading back up the chat
/// does (`scrollTranscriptToTop`).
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

/// The pill's own text (`pill.toContainText`).
fn pill_text(app: &AppHarness) -> String {
    let Some(pill) = app.h.by_key(SUBAGENT_PILL_KEY) else { return String::new() };
    let [px, py, pw, ph] = pill.info.rect;
    app.h
        .elements()
        .iter()
        .filter(|e| {
            let [x, y, w, h] = e.rect;
            !e.inert && x >= px && y >= py && x + w <= px + pw + 0.5 && y + h <= py + ph + 0.5
        })
        .filter_map(|e| e.text.clone().or_else(|| e.label.clone()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A long earlier answer, then two scouts at work whose card is on screen. The test holds their replies.
fn two_scouts_at_work() -> (AppHarness, StreamedReplyController, StreamedReplyController, ToolScenarioHandle) {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();

    // An earlier answer long enough that the transcript can scroll away from the card.
    let earlier_prompt = "Subagent pill test: write a long note first.";
    let earlier = app.provider.enqueue_streamed_reply(earlier_prompt).expect("enqueue earlier");
    app.send_with_button(earlier_prompt);
    for index in 1..=40 {
        earlier.push(&format!("Paragraph {index} of the earlier note.\n\n"));
    }
    earlier.finish(false);
    app.wait_until("earlier note finishes", |a| a.has_text_containing("Paragraph 40 of the earlier note."));

    // Two scouts whose replies the test holds open, so the batch keeps working.
    let alpha = app.provider.enqueue_streamed_reply("E2E pill child alpha").expect("enqueue alpha");
    let beta = app.provider.enqueue_streamed_reply("E2E pill child beta").expect("enqueue beta");
    let prompt = "Subagent pill test: split the survey across two scouts.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({
                    "execution": "foreground",
                    "tasks": [
                        { "role": "scout", "label": "Survey the notes", "task": "E2E pill child alpha" },
                        { "role": "scout", "label": "Survey the tests", "task": "E2E pill child beta" }
                    ]
                })),
            }],
            final_text: "Both scouts reported back.".to_owned(),
        })
        .expect("enqueue scenario");
    app.send_with_button(prompt);

    app.wait_until("card header visible", |a| a.starting_with("button", "Kicked off 2 scouts.").is_some());
    (app, alpha, beta, scenario)
}

/// ts: one subagent indicator at a time: the card while it is on screen, the pill once it scrolls away
#[test]
fn one_subagent_indicator_at_a_time_the_card_while_it_is_on_screen_the_pill_once_it_scrolls_away() {
    let (mut app, alpha, beta, scenario) = two_scouts_at_work();
    snap(&mut app, "subagent-pill-card.png");

    // The card is the only indicator while it is on screen: no launch row, pill or toolbar count.
    // Playwright's `toHaveCount(0)` retries; the card's on-screen report lands a frame after it draws.
    app.wait_until("no pill while the card is on screen", |a| a.h.by_key(SUBAGENT_PILL_KEY).is_none());
    app.wait_until("no Subagent launch row", |a| !a.has_text("Subagent"));
    app.wait_until("no running count button", |a| {
        !a.all("button").iter().any(|n| {
            n.name().is_some_and(|name| name.contains("subagent running") || name.contains("subagents running"))
        })
    });

    // Reading back up the chat moves the card away, and the pill takes over.
    scroll_transcript_to_top(&mut app, "Paragraph 1 of the earlier note.");
    app.wait_until("earliest paragraph in view", |a| text_in_viewport(a, "Paragraph 1 of the earlier note."));
    app.wait_until("floating pill takes over", |a| a.h.by_key(SUBAGENT_PILL_KEY).is_some());
    let shown = pill_text(&app);
    assert!(shown.contains("running") || shown.contains("queued"), "pill says running/queued: {shown:?}");
    snap(&mut app, "subagent-pill-floating.png");

    // Show in chat brings the card back, and the pill steps aside again.
    let trigger = app.h.by_key(SUBAGENT_PILL_TRIGGER_KEY).expect("pill details trigger");
    assert!(trigger.name().is_some_and(|n| n.contains("subagent details")), "{:?}", trigger.name());
    app.click_key(SUBAGENT_PILL_TRIGGER_KEY);
    app.wait_until("Subagents tray opens", |a| a.role("dialog", "Subagents").is_some());
    snap(&mut app, "subagent-pill-tray.png");
    app.click_button("Show in chat");
    app.wait_until("tray closes", |a| a.role("dialog", "Subagents").is_none());
    app.wait_until("card back in view", subagent_card_in_viewport);
    app.wait_until("pill steps aside", |a| a.h.by_key(SUBAGENT_PILL_KEY).is_none());

    // The tray's shortcut still opens it while the card stands in for the pill.
    app.press("mod+shift+s");
    app.wait_until("tray opens from its shortcut", |a| a.role("dialog", "Subagents").is_some());
    app.press("Escape");
    app.wait_until("tray closes on Escape", |a| a.role("dialog", "Subagents").is_none());
    assert!(app.h.by_key(SUBAGENT_PILL_KEY).is_none());

    // The batch finishes in view: its summary was seen, so no finished pill waits for later.
    alpha.push("The notes are fine.");
    alpha.finish(false);
    beta.push("The tests are fine.");
    beta.finish(false);
    app.wait_until("final reply visible", |a| a.has_text_containing("Both scouts reported back."));
    assert!(scenario.state().error.is_none());
    app.wait_until("card header says Ran 2 scouts", |a| a.starting_with("button", "Ran 2 scouts.").is_some());
    scroll_transcript_to_top(&mut app, "Paragraph 1 of the earlier note.");
    app.wait_until("earliest paragraph in view", |a| text_in_viewport(a, "Paragraph 1 of the earlier note."));
    app.pump();
    assert!(app.h.by_key(SUBAGENT_PILL_KEY).is_none(), "seen finished batch must not bring up a stale pill");
}

/// rust-only: a batch that ended behind the open tray was seen once the tray closed over its card, so no
/// finished pill comes when the card scrolls away (`subagentBatchSettled && subagentCardOnScreen && !trayOpen`
/// in `chat-pane.tsx`, looked at whenever one of the three changes)
#[test]
fn a_batch_that_ended_behind_the_open_tray_leaves_no_pill() {
    let (mut app, alpha, beta, _scenario) = two_scouts_at_work();
    app.wait_until("no pill while the card is on screen", |a| a.h.by_key(SUBAGENT_PILL_KEY).is_none());
    app.press("mod+shift+s");
    app.wait_until("the tray", |a| a.role("dialog", "Subagents").is_some());
    alpha.push("The notes are fine.");
    alpha.finish(false);
    beta.push("The tests are fine.");
    beta.finish(false);
    app.wait_until("the scouts ended", |a| a.starting_with("button", "Ran 2 scouts.").is_some());
    app.wait_until("the final reply", |a| a.has_text_containing("Both scouts reported back."));
    app.press("Escape");
    app.wait_until("the tray closed", |a| a.role("dialog", "Subagents").is_none());
    assert!(subagent_card_in_viewport(&app));
    scroll_transcript_to_top(&mut app, "Paragraph 1 of the earlier note.");
    for _ in 0..20 {
        app.pump();
    }
    assert!(app.h.by_key(SUBAGENT_PILL_KEY).is_none(), "a seen batch leaves no pill");
}
