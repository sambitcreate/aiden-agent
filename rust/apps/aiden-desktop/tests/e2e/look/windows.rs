//! The small windows of the picture walk: Quick Chat and the dictation pill. Their Electron side
//! is `stories/look/{quick-chat,pill}.jsx`, pictured by the `quick-chat-*` and `pill-*` stops.

use std::path::Path;

use aiden_desktop::quick_chat::view;
use aiden_feature_voice::pill::{DictationPillStage, DictationPillState, PILL_HEIGHT, PILL_WIDTH, dictation_pill_view};
use aiden_rune_test::Harness;
use serde_json::json;

pub(super) fn dir() -> Option<String> {
    let dir = crate::snap_env("AIDEN_SNAP_DIR")?;
    drop(std::fs::create_dir_all(&dir));
    Some(dir)
}

/// Quick Chat's starter, its open model menu and a short conversation.
#[test]
fn quick_chat_in_both_colours() {
    let Some(dir) = dir() else { return };
    for (dark, theme) in [(false, "light"), (true, "dark")] {
        let mut app = super::launch(&json!({ "size": "1280x800", "seed": "full" }), &json!({}), dark);
        app.h.update(|s, _| {
            aiden_desktop::quick_chat::toggle(s, aiden_shell_core::quick_chat::QuickChatOpenSource::Command);
        });
        let settle = |app: &mut aiden_e2e::AppHarness| {
            for _ in 0..40 {
                app.pump();
            }
        };
        let snap = |app: &mut aiden_e2e::AppHarness, name: &str| {
            settle(app);
            drop(app.quick_chat.snap_to(Path::new(&dir).join(format!("quick-chat-{name}-{theme}.png"))));
        };
        snap(&mut app, "starter");
        app.quick_chat.click(view::TARGET_CHIP_KEY);
        snap(&mut app, "target");
        app.quick_chat.press("Escape");
        settle(&mut app);
        app.quick_chat.click(aiden_feature_models::popover::TRIGGER_KEY);
        snap(&mut app, "models");
        app.quick_chat.press("Escape");
        settle(&mut app);
        let input = view::INPUT_KEY;
        app.quick_chat.focus(input);
        app.quick_chat.type_text("What is on my plate today?");
        app.quick_chat.press("Enter");
        app.wait_until("the answer", |app| {
            app.quick_chat
                .elements()
                .iter()
                .any(|e| e.text.as_deref().is_some_and(|text| text.contains(aiden_e2e::E2E_ASSISTANT_RESPONSE)))
        });
        app.wait_until("the turn to end", |app| {
            app.quick_chat.elements().iter().all(|e| e.text.as_deref() != Some("Responding…"))
        });
        snap(&mut app, "conversation");
        app.quick_chat.click(view::STATUS_PILL_KEY);
        snap(&mut app, "conversation-menu");
        app.quick_chat.click(view::ATTACH_WORKSPACE_BTN_KEY);
        snap(&mut app, "attach");
    }
}

/// The pill's states as `DictationPillState` gives them.
#[test]
fn the_pill_in_both_colours() {
    let Some(dir) = dir() else { return };
    let state = |stage| DictationPillState { stage, level_percent: 60, ..DictationPillState::default() };
    let copied = |reason| DictationPillStage::Copied { reason, message: None };
    let error = |message: &str, retryable| DictationPillStage::Error { message: message.to_owned(), retryable };
    let states = [
        ("listening", state(DictationPillStage::Listening { preview: String::new() })),
        ("words", state(DictationPillStage::Listening { preview: "Ask the team to review the plan".to_owned() })),
        ("finalizing", state(DictationPillStage::Transcribing)),
        ("pasted", state(DictationPillStage::Done { label: "Pasted".to_owned() })),
        ("copied", state(copied(None))),
        ("secure", state(copied(Some(aiden_voice::paste::DictationCopiedReason::SecureInput)))),
        ("error", state(error("The voice provider did not answer.", false))),
        ("retry", state(error("The voice provider did not answer.", true))),
        (
            "error-saved",
            DictationPillState { saved_to_history: true, ..state(error("The voice provider did not answer.", false)) },
        ),
    ];
    for (dark, theme) in [(false, "light"), (true, "dark")] {
        for (name, state) in &states {
            let mut h = Harness::mount_scaled(
                (state.clone(), dark),
                pill_window,
                (PILL_WIDTH, PILL_HEIGHT),
                dark,
                aiden_rune_test::RENDER_SCALE,
            );
            h.settle();
            drop(h.snap_to(Path::new(&dir).join(format!("pill-{name}-{theme}.png"))));
        }
    }
}

fn pill_window(s: &(DictationPillState, bool), _: &mut rune::Cx<(DictationPillState, bool)>) -> rune::El {
    let scheme = if s.1 { aiden_theme::Scheme::Dark } else { aiden_theme::Scheme::Light };
    let pal = aiden_ui::Pal::fallback(scheme);
    type State = (DictationPillState, bool);
    let ignore = |_: &mut State| {};
    let pill = dictation_pill_view(&s.0, ignore, ignore, &pal, &aiden_ui::Type::at(14.0, 13.0));
    rune::el().size(PILL_WIDTH, PILL_HEIGHT).fill(pal.window_base).child(pill)
}
