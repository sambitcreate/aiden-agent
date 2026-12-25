//! Quick Chat approval card e2e: when a Quick Chat run waits on tool approval, Quick Chat renders
//! the shared approval card (`aiden-feature-approvals`, matching React `floating-chat-app.tsx`'s
//! `ChatApprovalCard` placement and styling) and answering it resolves the same pending approval
//! gate that the main window uses.

use std::path::Path;

use aiden_desktop::quick_chat::view::INPUT_KEY;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_approvals::CARD_KEY;
use aiden_json::{Object, Value, json};
use aiden_shell_core::quick_chat::QuickChatOpenSource;

pub(crate) fn open_quick_chat(app: &mut AppHarness) {
    app.h.update(|s, _| {
        assert!(aiden_desktop::quick_chat::toggle(s, QuickChatOpenSource::Command), "toggle opens Quick Chat");
    });
    app.pump();
    assert!(app.quick_chat_visible(), "Quick Chat window must be open");
    assert!(app.quick_chat.by_key(INPUT_KEY).is_some(), "Quick Chat input must appear");
}

pub(crate) fn quick_chat_send(app: &mut AppHarness, text: &str) {
    app.quick_chat.focus(INPUT_KEY);
    app.quick_chat.type_text(text);
    app.quick_chat.press("Enter");
    app.pump();
}

fn qc_text(app: &AppHarness) -> String {
    app.quick_chat.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join(" ")
}

pub(crate) fn qc_button_key(app: &AppHarness, label: &str) -> Option<String> {
    app.quick_chat
        .elements()
        .into_iter()
        .find(|e| {
            e.role == "button" && !e.exiting && (e.label.as_deref() == Some(label) || e.text.as_deref() == Some(label))
        })
        .and_then(|e| e.key)
}

fn snap_quick_chat(app: &mut AppHarness, name: &str) {
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        std::fs::create_dir_all(&dir).expect("create snap dir");
        drop(app.quick_chat.snap_to(Path::new(&dir).join(name)));
    }
}

#[test]
fn quick_chat_shows_approval_card_allows_once_and_finishes_run() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        s.services.settings.set(&json!({ "approvalMode": "ask" })).expect("Ask mode saved");
    });

    let prompt = "Run the tests in Quick Chat";
    let mut arguments = Object::new();
    arguments.insert("command", Value::from("true"));
    arguments.insert("description", Value::from("Run npm test"));
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall { name: "run_command".to_owned(), arguments }],
            final_text: "Tests ran from Quick Chat.".to_owned(),
        })
        .expect("tool scenario");

    open_quick_chat(&mut app);
    quick_chat_send(&mut app, prompt);

    app.wait_until("Quick Chat renders the approval card above the modal composer", |a| {
        let Some(card) = a.quick_chat.by_key(CARD_KEY) else { return false };
        let Some(composer) = a.quick_chat.by_key("quick-chat-composer-modal") else { return false };
        qc_button_key(a, "Allow once").is_some()
            && qc_button_key(a, "Deny").is_some()
            && card.info.rect[1] + card.info.rect[3] <= composer.info.rect[1] + 1.0
    });
    // Let the footer layout transition finish settling for a crisp screenshot.
    for _ in 0..20 {
        app.pump();
    }
    snap_quick_chat(&mut app, "quick-chat-approval.png");

    // Verify placement and shared approval card copy (`Run on your Mac?` + command well `$ true`).
    let card_rect = app.quick_chat.by_key(CARD_KEY).expect("approval card rect").info.rect;
    let composer_rect = app.quick_chat.by_key("quick-chat-composer-modal").expect("modal composer rect").info.rect;
    assert!(
        card_rect[1] + card_rect[3] <= composer_rect[1] + 1.0,
        "approval card ({card_rect:?}) must render above the modal composer ({composer_rect:?})"
    );
    let visible_text = qc_text(&app);
    assert!(visible_text.contains("Run on your Mac?"), "approval card must show headline, got: {visible_text}");
    assert!(visible_text.contains("true"), "approval card must show command in well, got: {visible_text}");

    let chat_id = app.quick_chat_state().chat.as_ref().expect("active Quick Chat").id.clone();

    let allow_key = qc_button_key(&app, "Allow once").expect("Allow once button");
    assert!(app.quick_chat.click(&allow_key), "click Allow once in Quick Chat");
    app.pump();

    app.wait_until("Quick Chat run finishes after Allow once", |a| {
        a.quick_chat.by_key(CARD_KEY).is_none()
            && !a.state().turns.live.contains_key(&chat_id)
            && qc_text(a).contains("Tests ran from Quick Chat.")
    });
    assert_eq!(scenario.state().issued_tool_names, ["run_command"]);
    assert_eq!(scenario.state().results.len(), 1, "tool must have executed once");
    let (_, result) = &scenario.state().results[0];
    assert!(
        !format!("{result:?}").to_lowercase().contains("denied"),
        "Allow once runs the command instead of denying it: {result:?}"
    );
}

#[test]
fn quick_chat_deny_resolves_pending_approval_and_finishes_run() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        s.services.settings.set(&json!({ "approvalMode": "ask" })).expect("Ask mode saved");
    });

    let prompt = "Try a command and deny it";
    let mut arguments = Object::new();
    arguments.insert("command", Value::from("echo should-not-run"));
    arguments.insert("description", Value::from("Echo denied command"));
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall { name: "run_command".to_owned(), arguments }],
            final_text: "Command was denied.".to_owned(),
        })
        .expect("tool scenario");

    open_quick_chat(&mut app);
    quick_chat_send(&mut app, prompt);

    app.wait_until("Quick Chat renders the approval card above the composer", |a| {
        let Some(card) = a.quick_chat.by_key(CARD_KEY) else { return false };
        let Some(composer) = a.quick_chat.by_key("quick-chat-composer-modal") else { return false };
        qc_button_key(a, "Deny").is_some() && card.info.rect[1] + card.info.rect[3] <= composer.info.rect[1] + 1.0
    });
    for _ in 0..20 {
        app.pump();
    }
    let chat_id = app.quick_chat_state().chat.as_ref().expect("active Quick Chat").id.clone();

    let deny_key = qc_button_key(&app, "Deny").expect("Deny button");
    assert!(app.quick_chat.click(&deny_key), "click Deny in Quick Chat");
    app.pump();

    app.wait_until("Quick Chat run finishes after Deny", |a| {
        a.quick_chat.by_key(CARD_KEY).is_none()
            && !a.state().turns.live.contains_key(&chat_id)
            && qc_text(a).contains("Command was denied.")
    });
    assert_eq!(scenario.state().issued_tool_names, ["run_command"]);
    assert!(
        scenario.state().results.iter().any(|(_, v)| format!("{v:?}").to_lowercase().contains("denied")),
        "tool result should reflect denial, got {:?}",
        scenario.state().results
    );
}

/// React's `FloatingChatApp` renders `ChatApprovalCard` without `keyboardShortcuts`: ⌘↩ in Quick
/// Chat never answers the card. Its ▾ menu's "Allow in this workspace" answers the same gate the
/// main window uses with the workspace scope, so the run's next identical call runs without a
/// second card.
#[test]
fn quick_chat_card_ignores_cmd_enter_and_its_menu_allows_in_this_workspace() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        s.services.settings.set(&json!({ "approvalMode": "ask" })).expect("Ask mode saved");
    });

    let prompt = "Run the tests twice from Quick Chat";
    let call = |description: &str| {
        let mut arguments = Object::new();
        arguments.insert("command", Value::from("true"));
        arguments.insert("description", Value::from(description));
        ScriptedCall { name: "run_command".to_owned(), arguments }
    };
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![call("Run npm test"), call("Run npm test again")],
            final_text: "Both test runs finished.".to_owned(),
        })
        .expect("tool scenario");

    open_quick_chat(&mut app);
    quick_chat_send(&mut app, prompt);
    app.wait_until("Quick Chat shows the approval card", |a| {
        a.quick_chat.by_key(CARD_KEY).is_some() && qc_button_key(a, "Allow once").is_some()
    });
    let chat_id = app.quick_chat_state().chat.as_ref().expect("active Quick Chat").id.clone();

    // ⌘↩ with an empty composer: the card stays and the gate stays open.
    app.quick_chat.focus(INPUT_KEY);
    app.quick_chat.press("Meta+Enter");
    for _ in 0..10 {
        app.pump();
    }
    assert!(app.quick_chat.by_key(CARD_KEY).is_some(), "⌘↩ must not answer Quick Chat's approval card");
    assert!(scenario.state().results.is_empty(), "no tool result before an answer");
    assert!(app.state().turns.approval_since.contains_key(&chat_id), "the main window's gate still waits");

    // ▾ → "Allow in this workspace" (`run_command` offers Once and Workspace).
    assert!(app.quick_chat.click("approval-more"), "open the More ways to allow menu");
    app.wait_until("the remember menu lists Allow in this workspace", |a| {
        a.quick_chat.by_key("approval-remember-workspace").is_some()
    });
    assert!(app.quick_chat.click("approval-remember-workspace"), "choose Allow in this workspace");
    app.pump();

    app.wait_until("both calls ran without a second card and the Quick Chat run finished", |a| {
        a.quick_chat.by_key(CARD_KEY).is_none()
            && !a.state().turns.live.contains_key(&chat_id)
            && qc_text(a).contains("Both test runs finished.")
    });
    let state = scenario.state();
    assert_eq!(state.issued_tool_names, ["run_command", "run_command"]);
    assert_eq!(state.results.len(), 2, "each call produced one result");
    for (_, result) in &state.results {
        assert!(
            !format!("{result:?}").to_lowercase().contains("denied"),
            "an allowed call runs instead of being denied: {result:?}"
        );
    }
    // The second call never showed a card: had it asked again, nobody answers it and the run
    // above never finishes.
}

/// React's `FloatingChatApp.handleApprovalDecision` shows a toast on error and clears
/// `approvalDeciding` instead of displaying an inline error on the approval card.
#[test]
fn quick_chat_approval_decision_failure_toasts_without_inline_card_error() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        s.services.settings.set(&json!({ "approvalMode": "ask" })).expect("Ask mode saved");
    });

    let prompt = "Run a command whose approval expires";
    let mut arguments = Object::new();
    arguments.insert("command", Value::from("true"));
    arguments.insert("description", Value::from("Run expiring command"));
    let _scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall { name: "run_command".to_owned(), arguments }],
            final_text: "Done.".to_owned(),
        })
        .expect("tool scenario");

    open_quick_chat(&mut app);
    quick_chat_send(&mut app, prompt);

    app.wait_until("Quick Chat shows the approval card", |a| {
        a.quick_chat.by_key(CARD_KEY).is_some() && qc_button_key(a, "Allow once").is_some()
    });
    let chat_id = app.quick_chat_state().chat.as_ref().expect("active Quick Chat").id.clone();

    // Open the same chat in the main window so `s.approvals` holds the pending approval, then
    // point it at an approval id the backend gate no longer holds so the real
    // `AgentCommand::Approve` round-trip replies `settled: false`.
    app.h.update(|s, _| {
        s.navigate(aiden_shell_core::route::Route::Chat { chat_id: chat_id.clone() });
        s.sync();
    });
    app.pump();
    app.h.update(|s, _| {
        let stale_id = "stale-approval-id".to_owned();
        if let Some(pending) = s.approvals.pending.as_mut() {
            pending.approval_id = stale_id.clone();
            s.approvals.reply.present(&stale_id);
        }
        s.sync();
    });
    app.pump();
    app.wait_until("Quick Chat mirrors the stale approval id", |a| {
        a.quick_chat_state().approvals.pending.as_ref().is_some_and(|p| p.approval_id == "stale-approval-id")
    });

    let allow_key = qc_button_key(&app, "Allow once").expect("Allow once button");
    assert!(app.quick_chat.click(&allow_key), "click Allow once in Quick Chat");
    app.pump();

    // `quick-chat/main.tsx` mounts its own `<Toaster position="bottom-center" offset={16} />`:
    // the toast shows in the Quick Chat window, not in the main window.
    let error = "This approval is no longer waiting.";
    app.wait_until("Quick Chat shows the error toast and clears deciding", |a| {
        a.quick_chat.state().live_toasts().iter().any(|t| t == error)
            && !a.quick_chat_state().approvals.reply.is_deciding()
    });
    assert!(
        !app.state().live_toasts().iter().any(|t| t == error),
        "the main window must not toast a Quick Chat decision failure: {:?}",
        app.state().live_toasts()
    );
    let toast = app
        .quick_chat
        .elements()
        .into_iter()
        .find(|e| e.role == "status" && e.key.as_deref().is_some_and(|k| k.starts_with("toast-")))
        .expect("Quick Chat toast element");
    let (vw, vh) = app.quick_chat.viewport();
    if crate::snap_env("AIDEN_SNAP_DIR").is_some() {
        for _ in 0..40 {
            app.pump();
        }
        snap_quick_chat(&mut app, "quick-chat-decision-failure-toast.png");
    }
    // Where it rests once Sonner's slide-in ends.
    let [x, y, w, h] = toast.target;
    // Bottom centre: 16 above the bottom edge, centred (Sonner's mobile offsets at <= 600 wide).
    assert!((y + h - (vh - 16.0)).abs() <= 1.0, "toast rests 16 above the bottom: {:?} in {vw}x{vh}", toast.target);
    assert!(((x + w / 2.0) - vw / 2.0).abs() <= 1.0, "toast is centred: {:?} in {vw}x{vh}", toast.target);

    // The error is surfaced as a toast, never inline on Quick Chat's approval card.
    assert_eq!(
        app.quick_chat_state().approvals.reply.error_for("stale-approval-id"),
        None,
        "Quick Chat must not store an inline reply error on the card"
    );
    let card_path = app.quick_chat.elements().into_iter().find(|e| e.key.as_deref() == Some(CARD_KEY)).map(|e| e.path);
    let card_path = card_path.expect("approval card");
    let inline = app
        .quick_chat
        .elements()
        .into_iter()
        .any(|e| e.path.starts_with(&card_path) && e.text.as_deref().is_some_and(|t| t.contains(error)));
    assert!(!inline, "Quick Chat card must not render the error inline, got: {}", qc_text(&app));
    assert!(app.quick_chat.by_key(CARD_KEY).is_some(), "the approval card stays visible to retry");
}
