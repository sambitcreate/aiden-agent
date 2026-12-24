//! rust-only: "Hold to dictate" through the desktop's GlobalShortcuts portal on Linux
//! (`main/services/linux-dictation-portal.ts` and `main/services/keybindings-main.ts`): the
//! desktop takes the chord over from Aiden's own dictation toggle, and gives it back when it says
//! no or its session ends. A script stands in for the portal helper; no real portal is asked.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::Arc;

use aiden_desktop::dictation_linux::LinuxPortalHost;
use aiden_desktop::menu;
use aiden_e2e::{AppHarness, Options};
use aiden_keymap::CommandId;
use aiden_keymap::overrides::KeybindingMutation;

const CHORD: &str = "Command+Shift+D";
const BEHAVIOR: &str = "shortcut-behavior-trigger";

/// Settings → Voice & Speech with the dictation shortcut on and a portal helper that keeps its
/// arguments in `args`, waits for the file `go`, then runs `answer`.
fn launched(dir: &Path, answer: &str) -> AppHarness {
    let helper = dir.join("portal-helper");
    let wait = "while [ ! -e go ]; do sleep 0.02; done";
    let script = format!("#!/bin/sh\ncd '{}'\nprintf '%s ' \"$@\" > args\n{wait}\n{answer}\n", dir.display());
    std::fs::write(&helper, script).expect("write the helper");
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).expect("make it executable");

    let mut app = AppHarness::launch(Options::default().with_env("AIDEN_DEV_GLOBAL_SHORTCUTS", "1"));
    app.finish_lm_studio_onboarding();
    app.with_app(|s| {
        s.dictation.linux_portal = Arc::new(LinuxPortalHost::with_platform_override(true, true, Some(helper)));
        let command_id = CommandId::DictationToggle;
        let bind = KeybindingMutation::Bind { command_id, binding: CHORD.to_owned(), replace: false };
        menu::save_keybinding_override(s, bind).expect("the dictation shortcut is on");
    });
    assert!(app.state().menu.is_registered(CHORD), "Aiden holds the chord itself");
    app.click_button("Settings");
    app.click_button("Voice & Speech");
    app.wait_until("the shortcut behavior", |app| app.h.by_key(BEHAVIOR).is_some());
    app
}

/// Picks "Hold to dictate" and waits until the desktop is asked, then lets it answer.
fn choose_hold(app: &mut AppHarness, dir: &Path) {
    let scroll = |app: &mut AppHarness, key: &'static str| {
        app.h.update(move |_, tx| tx.scroll_into_view(key));
        app.pump();
        app.h.settle();
    };
    scroll(app, BEHAVIOR);
    assert!(app.h.click(BEHAVIOR));
    app.pump();
    app.h.settle();
    assert!(app.h.click("mode-opt-hold"));
    app.wait_until("the desktop is asked", |_| dir.join("args").exists());
    assert!(!app.state().menu.is_registered(CHORD), "the desktop cannot take a chord that Aiden holds");
    std::fs::write(dir.join("go"), "").expect("let the desktop answer");
    app.wait_until("the answer", |app| !app.state().voice_ui.shortcut.behavior_busy);
}

fn saved_mode(app: &AppHarness) -> Option<String> {
    let settings = app.state().services.settings.get_raw().ok()?;
    settings.get("dictationActivationMode").and_then(aiden_json::Value::as_str).map(str::to_owned)
}

#[test]
fn the_desktop_takes_the_hold_shortcut_over_and_gives_it_back_when_its_session_ends() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut app = launched(
        dir.path(),
        "echo '{\"type\":\"bound\",\"triggerDescription\":\"Ctrl+Shift+D\"}'\n\
         while [ ! -e end ]; do sleep 0.02; done\necho '{\"type\":\"closed\"}'",
    );
    choose_hold(&mut app, dir.path());
    let args = std::fs::read_to_string(dir.path().join("args")).expect("the helper's arguments");
    assert_eq!(args, "bind CTRL+SHIFT+d ", "the desktop is offered the person's own chord");
    assert_eq!(saved_mode(&app).as_deref(), Some("hold"));
    assert!(!app.state().menu.is_registered(CHORD), "one chord never starts two dictations");
    let status = app.state().menu.shortcut_status().get(&CommandId::DictationToggle).copied();
    assert_eq!(status, Some(true), "the shortcut works, through the desktop");

    std::fs::write(dir.path().join("end"), "").expect("end the session");
    app.wait_until("the toggle is back", |app| app.state().menu.is_registered(CHORD));
}

#[test]
fn a_desktop_that_says_no_leaves_the_toggle_as_it_was() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut app = launched(dir.path(), "echo '{\"type\":\"error\",\"code\":\"cancelled\"}'\nexit 2");
    choose_hold(&mut app, dir.path());
    assert!(app.state().menu.is_registered(CHORD));
    assert_ne!(saved_mode(&app).as_deref(), Some("hold"));
}

/// Another chord ends the desktop's session: it was agreed for the old one.
#[test]
fn changing_the_dictation_shortcut_ends_the_desktops_session() {
    let dir = tempfile::tempdir().expect("temp dir");
    let bound = "echo '{\"type\":\"bound\",\"triggerDescription\":\"\"}'\nread -r _\nwhile :; do sleep 0.05; done";
    let mut app = launched(dir.path(), bound);
    choose_hold(&mut app, dir.path());
    assert!(app.state().dictation.linux_portal.active());
    app.with_app(|s| {
        let command_id = CommandId::DictationToggle;
        let bind = KeybindingMutation::Bind { command_id, binding: "Command+Alt+D".to_owned(), replace: false };
        menu::save_keybinding_override(s, bind).expect("the shortcut is saved");
    });
    assert!(!app.state().dictation.linux_portal.active());
    assert!(app.state().menu.is_registered("Command+Alt+D"));
}
