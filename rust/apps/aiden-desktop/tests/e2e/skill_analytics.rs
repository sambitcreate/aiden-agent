//! Rust-only e2e (TS covers it in `main/services/skill-invocation-turn.test.ts`): a skill turn sent
//! from the desktop composer reports `skill_used` once its message is saved (`reportSkillUsed`),
//! and a user skill reports only its source, never its name.
//!
//! E2E has no project key, so `AIDEN_ANALYTICS_DEBUG=1` routes every message through the outgoing
//! guard into the dev log, which is what this reads (as `crash_reporting.rs` does).

use aiden_e2e::{AppHarness, Options};

fn skill_used_lines(app: &AppHarness) -> Vec<String> {
    let path = app.paths().user_data.join("logs").join("aiden-dev.log");
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|line| line.contains("[analytics debug]") && line.contains("skill_used"))
        .map(str::to_owned)
        .collect()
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
