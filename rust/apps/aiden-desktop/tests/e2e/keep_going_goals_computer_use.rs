//! port-of: tests/e2e/keep-going-goals-computer-use.spec.ts

use aiden_chat_orchestration::goal::GoalStatus;
use aiden_computer_use::fake_driver::FakeCuaDriver;
use aiden_core::Platform;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_approvals::PendingApproval;
use aiden_json::{Object, Value, json};

const REVIEW_PROMPT: &str = "You are now checking whether the goal set in this chat is done";

fn snap(app: &mut AppHarness, name: &str) {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    for _ in 0..30 {
        app.pump();
    }
    app.h.settle();
    if let Some(shot) = app.h.snap() {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("snap dir");
        shot.write_png(&dir.join(format!("{name}.png"))).expect("write snap");
    }
}

/// ts: a round on screen can use Computer Use after the person allows it in the chat
#[test]
fn a_round_on_screen_can_use_computer_use_after_the_person_allows_it_in_the_chat() {
    let mut app = AppHarness::launch(
        Options::default()
            .with_platform(Platform::MacOs)
            .with_workspace("Aiden E2E workspace")
            .with_workspace_permission("ask"),
    );
    app.finish_lm_studio_onboarding();

    let driver = FakeCuaDriver::default_macos_desktop();
    app.state().services.computer_use.set_driver_factory_for_tests(Some(driver.factory()));
    let enabled = app.state().services.computer_use.set_enabled(true).expect("enable computer use");
    assert!(enabled.ready, "fake driver must report Computer Use ready: {enabled:?}");

    app.provider
        .answer_tool_free_completions(
            REVIEW_PROMPT,
            r#"{"verdict": "continue", "reason": "Finder has not been checked yet."}"#,
            Some(1),
        )
        .expect("script continue review");
    app.provider
        .answer_tool_free_completions(REVIEW_PROMPT, r#"{"verdict": "done", "reason": "Finder is listed."}"#, None)
        .expect("script done review");

    let mut args = Object::new();
    args.insert("action", Value::from("list_apps"));
    let round = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Keep going · round 2 of 50".to_owned(),
            calls: vec![ScriptedCall { name: "computer_use".to_owned(), arguments: args }],
            final_text: "Finder is running.".to_owned(),
        })
        .expect("enqueue computer_use scenario");

    app.send("/goal Check that Finder is running");
    app.wait_until("goal bar visible", |a| a.role("group", "Goal: Check that Finder is running").is_some());

    // The round runs in this window, so Computer Use asks here once per chat.
    app.wait_until("Allow in this chat button", |a| {
        a.button("Allow in this chat").is_some_and(|n| !a.is_disabled("button", "Allow in this chat") && a.hittable(&n))
    });
    app.click_button("Allow in this chat");

    app.wait_until("round completed", |_| round.state().completed);
    let state = round.state();
    assert_eq!(state.error, None);
    assert_eq!(state.issued_tool_names, vec!["computer_use".to_owned()]);
    let result_text = state.results.first().map(|(_, v)| aiden_json::to_string(v)).unwrap_or_default();
    assert!(result_text.contains("Finder"), "computer_use list_apps returned Finder: {result_text}");
    assert!(
        !result_text.contains("not available in this round") && !result_text.contains("not available in this turn"),
        "computer_use executed in the keep-going round: {result_text}"
    );

    app.wait_until("goal done", |a| {
        let chat_id = a.state().open_chat_id().unwrap_or_default();
        a.state().goal_for(chat_id).is_some_and(|g| g.status == GoalStatus::Done)
    });
}

/// Desktop wiring of `access-gate.ts`: a deny holds for the rest of the stream, so the round's
/// second `computer_use` call is refused without raising the card again.
#[test]
fn a_denied_computer_use_card_holds_for_the_rest_of_the_turn() {
    let mut app = AppHarness::launch(
        Options::default()
            .with_platform(Platform::MacOs)
            .with_workspace("Aiden E2E workspace")
            .with_workspace_permission("ask"),
    );
    app.finish_lm_studio_onboarding();
    let driver = FakeCuaDriver::default_macos_desktop();
    app.state().services.computer_use.set_driver_factory_for_tests(Some(driver.factory()));
    app.state().services.computer_use.set_enabled(true).expect("enable computer use");

    let mut args = Object::new();
    args.insert("action", Value::from("list_apps"));
    let call = || ScriptedCall { name: "computer_use".to_owned(), arguments: args.clone() };
    let round = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "List my apps twice".to_owned(),
            calls: vec![call(), call()],
            final_text: "I could not list your apps.".to_owned(),
        })
        .expect("enqueue computer_use scenario");

    app.send("List my apps twice");
    app.wait_until("access card", |a| a.role("region", "Use your Mac with Computer Use?").is_some());
    app.click_button("Deny");
    app.wait_until("round completed", |_| round.state().completed);
    let state = round.state();
    assert_eq!(state.issued_tool_names, vec!["computer_use".to_owned(), "computer_use".to_owned()]);
    let second = state.results.get(1).map(|(_, v)| aiden_json::to_string(v)).unwrap_or_default();
    assert!(
        second.contains(aiden_computer_use::access_gate::COMPUTER_USE_DECLINED_REASON),
        "the second call is refused as declined: {second}"
    );
    assert!(app.role("region", "Use your Mac with Computer Use?").is_none());
    let chat_id = app.state().open_chat_id().unwrap_or_default().to_owned();
    let allowed = app.state().services.chats.get_meta(&chat_id).ok().flatten();
    assert_ne!(allowed.and_then(|m| m.get("computerUseAllowed").and_then(Value::as_bool)), Some(true));
}

/// Real desktop UI verification + offscreen snapshot capture for Settings -> Computer Use,
/// Computer Use access approval card (ready + missing permissions), Continue callout, and
/// Form Fill approval card (light & dark via `AIDEN_SNAP_DARK=1`).
#[test]
fn computer_use_settings_and_approval_surfaces_render_and_operate_end_to_end() {
    let dark = crate::snap_env("AIDEN_SNAP_DARK").as_deref() == Some("1");
    let suffix = if dark { "dark" } else { "light" };
    let mut app = AppHarness::launch(Options {
        dark,
        platform: Some(Platform::MacOs),
        workspaces: vec!["Aiden E2E workspace".to_owned()],
        workspace_permission: Some("ask".to_owned()),
        ..Options::default()
    });
    app.finish_lm_studio_onboarding();

    let driver = FakeCuaDriver::default_macos_desktop();
    app.state().services.computer_use.set_driver_factory_for_tests(Some(driver.factory()));
    app.state().services.computer_use.set_form_fill_state_for_tests(Some("ready".to_owned()));

    // 1. Settings -> Computer Use (Off -> Enable dialog -> Enable -> Always allow -> Reset)
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::ComputerUse);
    app.wait_until("Computer Use settings", |a| a.role("switch", "Enable Computer Use beta").is_some());
    snap(&mut app, &format!("cu-settings-off-{suffix}"));

    app.click_key(aiden_feature_settings::computer_use::ENABLE_SWITCH_KEY);
    app.wait_until("Enable dialog", |a| a.role("dialog", "Let Aiden help with apps?").is_some());
    snap(&mut app, &format!("cu-settings-dialog-{suffix}"));

    app.click_button("Enable Computer Use");
    app.wait_until("Always allow visible", |a| a.role("switch", "Always allow Computer Use in every chat").is_some());
    assert!(app.has_text("Ready"));
    assert!(app.button("Remove model").is_some());
    snap(&mut app, &format!("cu-settings-on-{suffix}"));

    // Toggle Always allow on, then Reset chat permissions turns it back off; Remove model hides Form Fill row.
    app.click_role("switch", "Always allow Computer Use in every chat");
    app.wait_until("Always allow checked", |a| {
        a.has_state("switch", "Always allow Computer Use in every chat", "checked")
    });
    app.click_button("Reset");
    app.wait_until("Always allow unchecked after Reset", |a| {
        !a.has_state("switch", "Always allow Computer Use in every chat", "checked")
    });
    app.click_button("Remove model");
    app.wait_until("Form fill row hidden", |a| a.button("Remove model").is_none());

    // 2. Return to chat and capture Computer Use Continue Callout + Access Approval + Form Fill Approval cards
    app.click_button("Back to app");
    app.wait_until("Back in chat", |a| a.role("navigation", "Settings").is_none());

    // Continue callout above the real composer (when a chat paused on missing permissions)
    app.send("Hello");
    app.wait_until("chat created", |a| a.state().open_chat_id().is_some());
    let chat_id = app.state().open_chat_id().expect("open chat").to_owned();
    app.state().services.chats.set_computer_use_pending_continue(&chat_id, true).expect("mark pending continue");
    app.h.update(|s, _| s.sync());
    app.pump();
    app.wait_until("Continue callout visible", |a| a.role("region", "Computer Use is ready.").is_some());
    snap(&mut app, &format!("cu-continue-callout-{suffix}"));
    app.click_button("Dismiss");
    app.wait_until("Continue callout dismissed", |a| a.role("region", "Computer Use is ready.").is_none());

    let mut cu_pending = PendingApproval::new("snap-cu-1", "computer_use", "Use your computer in this chat");
    cu_pending.details = Some(json!({ "kind": "computer-use-access" }));
    cu_pending.scopes = vec![
        aiden_shared::tool_approval_scope::ToolApprovalScope::Chat,
        aiden_shared::tool_approval_scope::ToolApprovalScope::Always,
    ];
    app.h.update(|s, _| s.approvals.present(cu_pending, 1));
    app.pump();
    app.wait_until("CU approval card", |a| a.role("region", "Use your Mac with Computer Use?").is_some());
    snap(&mut app, &format!("cu-approval-ready-{suffix}"));

    let mut ff_pending = PendingApproval::new("snap-ff-1", "form_fill", "Fill 2 fields in Safari");
    ff_pending.details = Some(json!({
        "kind": "form-fill-batch",
        "planId": "plan_snap",
        "sourceDocument": "patient.txt",
        "sourceHashPrefix": "4f43b442e79b",
        "targetApp": "Safari",
        "targetTitle": "Registration",
        "rows": [
            {
                "order": 0,
                "elementIndex": 3,
                "label": "First name",
                "value": "Ada",
                "sourceLabel": "First name",
                "sourceLine": 1
            },
            {
                "order": 1,
                "elementIndex": 4,
                "label": "Last name",
                "value": "Lovelace",
                "sourceLabel": "Last name",
                "sourceLine": 2
            }
        ],
        "skippedRows": [
            { "label": "Submit", "reason": "Submit is never part of a fill batch." }
        ],
        "fillCount": 2,
        "reviewCount": 1,
        "submitExcluded": true
    }));
    app.h.update(|s, _| s.approvals.present(ff_pending, 1));
    app.pump();
    app.wait_until("Form fill card", |a| a.button("Fill 2 fields").is_some());
    snap(&mut app, &format!("form-fill-approval-{suffix}"));
}

/// Desktop wiring of `access-gate.ts` through the generation service's access hook: answering
/// the card with "Allow in this chat" makes the stream's gate save the chat's grant, so the next
/// turn's `computer_use` call runs without a card.
#[test]
fn the_access_gate_saves_the_chat_grant_so_the_next_turn_runs_without_a_card() {
    let mut app = AppHarness::launch(
        Options::default()
            .with_platform(Platform::MacOs)
            .with_workspace("Aiden E2E workspace")
            .with_workspace_permission("ask"),
    );
    app.finish_lm_studio_onboarding();
    let driver = FakeCuaDriver::default_macos_desktop();
    app.state().services.computer_use.set_driver_factory_for_tests(Some(driver.factory()));
    app.state().services.computer_use.set_enabled(true).expect("enable computer use");

    let mut args = Object::new();
    args.insert("action", Value::from("list_apps"));
    let first = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "List my apps".to_owned(),
            calls: vec![ScriptedCall { name: "computer_use".to_owned(), arguments: args.clone() }],
            final_text: "Finder is running.".to_owned(),
        })
        .expect("enqueue first computer_use scenario");
    app.send("List my apps");
    app.wait_until("access card", |a| a.role("region", "Use your Mac with Computer Use?").is_some());
    app.click_button("Allow in this chat");
    app.wait_until("first turn completed", |_| first.state().completed);
    let result = first.state().results.first().map(|(_, v)| aiden_json::to_string(v)).unwrap_or_default();
    assert!(result.contains("Finder"), "computer_use ran after the allow: {result}");
    let chat_id = app.state().open_chat_id().unwrap_or_default().to_owned();
    let chat = app.state().services.chats.get(&chat_id).ok().flatten();
    assert_eq!(chat.and_then(|c| c.get("computerUseAllowed").and_then(Value::as_bool)), Some(true));
    app.wait_until("first turn settled", |a| !a.state().open_chat_busy());

    let second = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "List them again".to_owned(),
            calls: vec![ScriptedCall { name: "computer_use".to_owned(), arguments: args }],
            final_text: "Finder is still running.".to_owned(),
        })
        .expect("enqueue second computer_use scenario");
    app.send("List them again");
    app.wait_until("second turn completed", |_| second.state().completed);
    assert!(app.role("region", "Use your Mac with Computer Use?").is_none());
    let result = second.state().results.first().map(|(_, v)| aiden_json::to_string(v)).unwrap_or_default();
    assert!(result.contains("Finder"), "the granted chat ran computer_use without a card: {result}");
}

/// Settings → Reset chat permissions stops a response already using Computer Use (TS
/// `resetComputerUseGrants` → `cancelActivatedStreams` → `llmClient.cancelComputerUseGenerations()`):
/// the turn waiting at the access card ends instead of running on once the card is answered.
#[test]
fn reset_chat_permissions_stops_a_response_already_using_computer_use() {
    let mut app = AppHarness::launch(
        Options::default()
            .with_platform(Platform::MacOs)
            .with_workspace("Aiden E2E workspace")
            .with_workspace_permission("ask"),
    );
    app.finish_lm_studio_onboarding();
    let driver = FakeCuaDriver::default_macos_desktop();
    app.state().services.computer_use.set_driver_factory_for_tests(Some(driver.factory()));
    app.state().services.computer_use.set_enabled(true).expect("enable computer use");

    let mut args = Object::new();
    args.insert("action", Value::from("list_apps"));
    let turn = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "List my apps".to_owned(),
            calls: vec![ScriptedCall { name: "computer_use".to_owned(), arguments: args }],
            final_text: "Finder is running.".to_owned(),
        })
        .expect("enqueue computer_use scenario");
    app.send("List my apps");
    app.wait_until("access card", |a| a.role("region", "Use your Mac with Computer Use?").is_some());
    assert!(app.state().open_chat_busy());

    app.state().services.computer_use.reset_chat_grants(&|| Ok(())).expect("reset chat permissions");
    app.wait_until("the response stopped", |a| !a.state().open_chat_busy());
    app.wait_until("the card left", |a| a.role("region", "Use your Mac with Computer Use?").is_none());
    assert!(turn.state().results.is_empty(), "computer_use never ran after the reset");
}

/// rust-only: a driver refusal through the app (#946). The driver says the screen is locked, and
/// the model is told to wait for the person instead of retrying in the foreground.
#[test]
fn a_click_on_a_locked_mac_tells_the_model_to_wait_for_the_person() {
    let mut app = AppHarness::launch(
        Options::default()
            .with_platform(Platform::MacOs)
            .with_workspace("Aiden E2E workspace")
            .with_workspace_permission("ask"),
    );
    app.finish_lm_studio_onboarding();
    let desktop = FakeCuaDriver::default_macos_desktop();
    let driver = FakeCuaDriver::with_handler(move |name, args| {
        Ok(if name == "click" {
            json!({
                "content": [{ "type": "text", "text": "refused" }],
                "structuredContent": { "effect": "refused", "route": "accessibility", "error": { "code": "screen_locked" } }
            })
        } else {
            desktop.call(name, args)
        })
    });
    app.state().services.computer_use.set_driver_factory_for_tests(Some(driver.factory()));
    app.state().services.computer_use.set_enabled(true).expect("enable computer use");

    let call = |arguments: Value| ScriptedCall {
        name: "computer_use".to_owned(),
        arguments: arguments.as_object().expect("arguments").clone(),
    };
    let turn = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Save the Finder window".to_owned(),
            calls: vec![
                call(json!({ "action": "capture", "mode": "ax", "app": "Finder" })),
                call(json!({ "action": "click", "element": 0 })),
            ],
            final_text: "Your Mac is locked.".to_owned(),
        })
        .expect("enqueue computer_use scenario");
    app.send("Save the Finder window");
    app.wait_until("access card", |a| a.role("region", "Use your Mac with Computer Use?").is_some());
    app.click_button("Allow in this chat");
    app.wait_until("turn completed", |_| turn.state().completed);

    let results = turn.state().results;
    let refused = results.get(1).map(|(_, value)| aiden_json::to_string(value)).unwrap_or_default();
    assert!(refused.contains("Wake and unlock the Mac"), "{refused}");
    assert!(refused.contains("do not retry in the foreground"), "{refused}");
    assert_eq!(driver.calls().iter().filter(|call| call.name == "click").count(), 1, "the click is not sent again");
}
