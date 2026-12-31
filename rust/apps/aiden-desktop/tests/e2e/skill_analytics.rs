//! Rust-only e2e (TS covers it in `main/services/skill-invocation-turn.test.ts`): a skill turn sent
//! from the desktop composer reports `skill_used` once its message is saved (`reportSkillUsed`),
//! and a user skill reports only its source, never its name.
//!
//! E2E has no project key, so `AIDEN_ANALYTICS_DEBUG=1` routes every message through the outgoing
//! guard into the dev log, which is what this reads (as `crash_reporting.rs` does).

use aiden_e2e::{AppHarness, Options};
use aiden_json::json;

use crate::remote_restart_and_media::{pair, text};

/// The outgoing events named `event`.
fn reported(app: &AppHarness, event: &str) -> Vec<String> {
    let path = app.paths().user_data.join("logs").join("aiden-dev.log");
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|line| line.contains("[analytics debug]") && line.contains(event))
        .map(str::to_owned)
        .collect()
}

fn skill_used_lines(app: &AppHarness) -> Vec<String> {
    reported(app, "skill_used")
}

#[test]
fn a_desktop_skill_turn_reports_skill_used_with_only_its_source() {
    // The reporter is one per process; no other harness may launch (and replace it) meanwhile.
    let _seams = aiden_e2e::hold_process_seams();
    let options = Options::default()
        .with_env("AIDEN_ANALYTICS_DEBUG", "1")
        .with_env("AIDEN_ANALYTICS", "1")
        .with_env("DO_NOT_TRACK", "0");
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        aiden_desktop::turns::skills::save_skill(
            s,
            &aiden_json::json!({
                "id": "release-notes-fixture",
                "name": "Release notes fixture",
                "description": "A user skill whose name must never reach analytics.",
                "instructions": "Summarize the change as release notes.",
                "enabled": true,
            }),
        )
        .expect("skills:save succeeds");
        s.sync();
    });

    // An ordinary send reports no skill use.
    app.send("Hello without a skill");
    app.wait_until("first reply saved", |a| a.has_text_containing(aiden_e2e::E2E_ASSISTANT_RESPONSE));
    assert!(skill_used_lines(&app).is_empty(), "an ordinary send reports no skill_used");

    app.click_button("New Agent");
    app.wait_until("composer visible", |a| a.h.by_key(aiden_desktop::view::COMPOSER_INPUT_KEY).is_some());
    app.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, "$");
    app.wait_until("Skills listbox", |a| a.role("listbox", "Skills").is_some());
    let listbox = app.role("listbox", "Skills").expect("Skills listbox");
    let option = app
        .within(&listbox.info.path, "option")
        .into_iter()
        .find(|n| n.name().is_some_and(|name| name.contains("Release notes fixture")))
        .expect("Release notes fixture option");
    app.h.click_node(&option);
    app.pump();
    app.fill(aiden_desktop::view::COMPOSER_INPUT_KEY, "Write notes for the parser fix");
    app.h.rt.key(rune::KeyEvent { key: rune::Key::Enter, mods: rune::Mods::default() });
    app.pump();

    app.wait_until("skill_used reported", |a| !skill_used_lines(a).is_empty());
    let lines = skill_used_lines(&app);
    assert_eq!(lines.len(), 1, "one skill turn reports once: {lines:?}");
    assert!(lines[0].contains("\"source\":\"user\""), "a user skill reports source user: {}", lines[0]);
    assert!(!lines[0].contains("skill_id"), "a user skill's id is never reported: {}", lines[0]);
    assert!(
        !lines[0].contains("Release notes") && !lines[0].contains("release-notes-fixture"),
        "a user skill's name never reaches analytics: {}",
        lines[0]
    );
}

/// `skillAnalytics` of the Remote chat service (`aiden-remote-service-main.ts`): a skill that a
/// paired phone runs here counts once, as one from the composer does.
#[test]
fn a_phones_skill_turn_is_counted_once() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let _seams = aiden_e2e::hold_process_seams();
    let options = Options::default()
        .with_workspace("Aiden E2E workspace")
        .with_env("AIDEN_ANALYTICS_DEBUG", "1")
        .with_env("AIDEN_ANALYTICS", "1")
        .with_env("DO_NOT_TRACK", "0")
        .with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1");
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    crate::chat_message_queue::save_skill(&mut app, "Release notes", "Write release notes, newest first.");
    let phone = pair(&mut app, "iphone", false);
    let chat_id = phone.create_chat("skill-count-key-0001");
    let skills = phone.listed(&format!("/chats/{chat_id}/skills"), "skills");
    let skill = skills.iter().find(|skill| text(skill, "name") == "Release notes").expect("the skill on the phone");
    let turns = format!("/chats/{chat_id}/turns");
    let body = json!({ "text": "For the parser fix", "skill": {
        "version": 1, "invocationId": text(skill, "invocationId"), "displayName": "Release notes",
        "source": text(skill, "source"),
    } });
    for _ in 0..2 {
        // The second one is the phone's retry of the same send.
        let (status, sent) = phone.post(&turns, "skill-count-key-0002", &body);
        assert_eq!(status, 202, "{sent:?}");
        let stream = format!("/streams/{}", text(&sent, "streamId"));
        app.wait_until("the phone's reply ends", |_| text(&phone.get(&stream).1, "state") == "done");
    }
    app.wait_until("skill_used reported", |a| !skill_used_lines(a).is_empty());
    let lines = skill_used_lines(&app);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("\"source\":\"user\"") && !lines[0].contains("Release notes"), "{}", lines[0]);
}

/// `reportApprovalModeChanged(scope, before, after)`: the window counts a mode the person chose, for
/// this computer (`settings:set`) or one workspace (`workspaces:update`), and never the mode it had.
#[test]
fn a_chosen_approval_mode_is_counted_once_wherever_it_is_chosen() {
    use aiden_approvals::approval_mode::ApprovalMode;
    use aiden_feature_composer::{ComposerApprovalsPatch, ComposerHost as _};

    let _seams = aiden_e2e::hold_process_seams();
    let options = Options::default()
        .with_workspace("Aiden E2E workspace")
        .with_env("AIDEN_ANALYTICS_DEBUG", "1")
        .with_env("AIDEN_ANALYTICS", "1")
        .with_env("DO_NOT_TRACK", "0");
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    let before = reported(&app, "approval_mode_changed").len();
    app.h.update(|s, _| {
        for mode in ["never", "never", "ask"] {
            s.services.settings.set(&json!({ "approvalMode": mode })).expect("the mode is saved");
        }
    });
    for mode in [Some(ApprovalMode::Never), Some(ApprovalMode::Never), None] {
        let patch = ComposerApprovalsPatch { approval_mode: Some(mode), permission: None };
        app.with_app(|s| s.change_workspace_approvals(patch)).expect("the workspace's mode is saved");
        // The first one ends the workspace's full access, so what works there stops first.
        app.wait_until("the mode to be saved", |a| !a.state().approvals_saving());
    }
    app.wait_until("the last choice", |a| reported(a, "approval_mode_changed").len() >= before + 4);
    let lines = reported(&app, "approval_mode_changed").split_off(before);
    let counted: Vec<(bool, bool)> = lines
        .iter()
        .map(|line| (line.contains("\"scope\":\"workspace\""), line.contains("\"mode\":\"never\"")))
        .collect();
    assert_eq!(counted, [(false, true), (false, false), (true, true), (true, false)], "{lines:?}");
    assert!(lines[3].contains("\"mode\":\"global\""), "the workspace follows this computer again: {}", lines[3]);
}
