//! rust-only: "Hold to dictate" through the desktop's GlobalShortcuts portal on Linux
//! (`main/services/linux-dictation-portal.ts` and `main/services/keybindings-main.ts`): the
//! desktop takes the chord over from Aiden's own dictation toggle, and gives it back when it says
//! no or its session ends. A script stands in for the portal helper; no real portal is asked.

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::Arc;

use aiden_desktop::dictation_linux::LinuxPortalHost;
use aiden_desktop::menu;
use aiden_e2e::{AppHarness, Options};
use aiden_keymap::CommandId;
use aiden_keymap::overrides::KeybindingMutation;
use aiden_voice::preferences::DictationActivationMode;

use super::{DictationPillStage, FocusedField, json, patch_settings, route_openai_to, transcription_server};

const CHORD: &str = "Command+Shift+D";
const BEHAVIOR: &str = "shortcut-behavior-trigger";

/// Settings → Voice & Speech with the dictation shortcut on and a portal helper that keeps its
/// arguments in `args`, waits for the file `go`, then runs `answer`. Whatever it waits for, it stops
/// when `dir` is gone: nothing ends the helper of an app that a test simply drops.
fn launched(dir: &Path, answer: &str) -> AppHarness {
    launched_with(dir, answer, Options::default())
}

fn launched_with(dir: &Path, answer: &str, options: Options) -> AppHarness {
    let helper = dir.join("portal-helper");
    let wait = "while [ ! -e go ] && [ -d \"$PWD\" ]; do sleep 0.02; done";
    let script = format!("#!/bin/sh\ncd '{}'\nprintf '%s ' \"$@\" > args\n{wait}\n{answer}\n", dir.display());
    std::fs::write(&helper, script).expect("write the helper");
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).expect("make it executable");

    let mut app = AppHarness::launch(options.with_env("AIDEN_DEV_GLOBAL_SHORTCUTS", "1"));
    app.finish_lm_studio_onboarding();
    app.with_app(|s| {
        // Linux has no way of its own to tell when a key comes up.
        s.env.platform = aiden_core::Platform::Linux;
        s.dictation.set_linux_portal(Arc::new(LinuxPortalHost::with_platform_override(true, true, Some(helper))));
    });
    bind_chord(&mut app, CHORD);
    assert!(app.state().menu.is_registered(CHORD), "Aiden holds the chord itself");
    app.click_button("Settings");
    app.click_button("Voice & Speech");
    app.wait_until("the shortcut behavior", |app| app.h.by_key(BEHAVIOR).is_some());
    app
}

fn bind_chord(app: &mut AppHarness, chord: &str) {
    let binding = chord.to_owned();
    app.with_app(|s| {
        let command_id = CommandId::DictationToggle;
        menu::save_keybinding_override(s, KeybindingMutation::Bind { command_id, binding, replace: false })
            .expect("the dictation shortcut is saved");
    });
}

/// Opens the shortcut behavior menu and picks `option`.
fn choose(app: &mut AppHarness, option: &str) {
    let scroll = |app: &mut AppHarness, key: &'static str| {
        app.h.update(move |_, tx| tx.scroll_into_view(key));
        app.pump();
        app.h.settle();
    };
    scroll(app, BEHAVIOR);
    assert!(app.h.click(BEHAVIOR));
    app.pump();
    app.h.settle();
    assert!(app.h.click(option));
    app.pump();
    app.h.settle();
}

/// Picks "Hold to dictate" and waits until the desktop is asked.
fn ask_to_hold(app: &mut AppHarness, dir: &Path) {
    choose(app, "mode-opt-hold");
    app.wait_until("the desktop is asked", |_| dir.join("args").exists());
}

/// [`ask_to_hold`], then the desktop answers.
fn choose_hold(app: &mut AppHarness, dir: &Path) {
    ask_to_hold(app, dir);
    assert!(!app.state().menu.is_registered(CHORD), "the desktop cannot take a chord that Aiden holds");
    std::fs::write(dir.join("go"), "").expect("let the desktop answer");
    app.wait_until("the answer", |app| !app.state().voice_ui.shortcut.behavior_busy);
}

fn saved_mode(app: &AppHarness) -> Option<String> {
    let settings = app.state().services.settings.get_raw().ok()?;
    settings.get("dictationActivationMode").and_then(aiden_json::Value::as_str).map(str::to_owned)
}

/// The behavior Settings shows and dictation follows.
fn shown_mode(app: &AppHarness) -> DictationActivationMode {
    app.state().voice_ui.shortcut.activation_mode
}

/// A desktop that agrees, then reports each file in turn as an event: `down1`, `up1`, `down2`… The
/// file `end` ends its session while the shortcut is down.
const PRESSES: &str = "echo '{\"type\":\"bound\",\"triggerDescription\":\"\"}'\n\
    for i in 1 2 3; do\n\
    while [ ! -e down$i ] && [ -d \"$PWD\" ]; do sleep 0.01; done\necho '{\"type\":\"activated\"}'\n\
    while [ ! -e up$i ] && [ -d \"$PWD\" ]; do [ -e end ] && exit; sleep 0.01; done\necho '{\"type\":\"deactivated\"}'\n\
    done\nread -r _";

/// The desktop took the shortcut over ([`PRESSES`]) and a voice provider is ready. Returns what is
/// pasted into the focused field.
fn holding(dir: &Path) -> (AppHarness, Arc<std::sync::Mutex<Vec<String>>>) {
    let (base_url, _seen) = transcription_server("hello");
    let mut app = launched_with(dir, PRESSES, Options::default().with_env("OPENAI_API_KEY", "sk-test-voice"));
    route_openai_to(&mut app, &base_url);
    patch_settings(&mut app, json!({ "voiceProvider": "openai" }));
    let field = FocusedField::default();
    let pasted = Arc::clone(&field.0);
    app.h.update(move |s, _| s.dictation.set_paster(Box::new(field.clone())));
    choose_hold(&mut app, dir);
    (app, pasted)
}

/// The desktop reports `event`, which arrives in real time while the app's clock moves with frames.
fn desktop(dir: &Path, event: &str) {
    std::fs::write(dir.join(event), "").expect("report the event");
}

fn listening(app: &AppHarness) -> bool {
    matches!(app.state().dictation_pill.stage, DictationPillStage::Listening { .. })
        && app.state().dictation.pill_visible()
}

/// Main: `shortcut.ts` (`subscribeLinuxDictationRelease`) and `dictation.ts` (`startReleaseWatch`).
#[test]
fn letting_the_desktops_hold_shortcut_go_stops_the_recording() {
    super::install_memory_keyring_for_test();
    let dir = tempfile::tempdir().expect("temp dir");
    let (mut app, pasted) = holding(dir.path());
    desktop(dir.path(), "down1");
    app.wait_until("the recording", listening);
    for _ in 0..40 {
        app.pump();
    }
    assert!(listening(&app), "it records while the shortcut is down");
    desktop(dir.path(), "up1");
    app.wait_until("the transcript", |_| !pasted.lock().unwrap().is_empty());
}

#[test]
fn a_tap_on_the_desktops_shortcut_keeps_recording_until_the_next_tap() {
    super::install_memory_keyring_for_test();
    let dir = tempfile::tempdir().expect("temp dir");
    let (mut app, pasted) = holding(dir.path());
    // The session stays: only what a release means changes.
    choose(&mut app, "mode-opt-hybrid");
    assert_eq!(shown_mode(&app), DictationActivationMode::Hybrid);

    // Both reach the app before it draws another frame, as a tap.
    desktop(dir.path(), "down1");
    desktop(dir.path(), "up1");
    aiden_e2e::pause(std::time::Duration::from_millis(300));
    app.wait_until("the recording", listening);
    for _ in 0..40 {
        app.pump();
    }
    assert!(listening(&app), "a tap latches");
    assert!(pasted.lock().unwrap().is_empty());
    desktop(dir.path(), "down2");
    desktop(dir.path(), "up2");
    app.wait_until("the transcript", |_| !pasted.lock().unwrap().is_empty());
}

/// Something that ends the desktop's hold.
type Lose<'a> = &'a dyn Fn(&mut AppHarness, &Path);

/// Main: `notifyLinuxDictationLoss` cancels the dictation (`dictation.ts`, `shortcut.ts`).
#[test]
fn a_lost_hold_shortcut_cancels_the_recording_it_started() {
    super::install_memory_keyring_for_test();
    let desktop_ends = |_: &mut AppHarness, dir: &Path| desktop(dir, "end");
    let rebind = |app: &mut AppHarness, _: &Path| bind_chord(app, "Command+Alt+D");
    let press_to_toggle = |app: &mut AppHarness, _: &Path| choose(app, "mode-opt-toggle");
    let ways: [(&str, Lose<'_>); 3] =
        [("closed", &desktop_ends), ("rebound", &rebind), ("press to toggle", &press_to_toggle)];
    for (way, lose) in ways {
        let dir = tempfile::tempdir().expect("temp dir");
        let (mut app, pasted) = holding(dir.path());
        desktop(dir.path(), "down1");
        app.wait_until("the recording", listening);
        lose(&mut app, dir.path());
        app.wait_until("the pill goes away", |app| !app.state().dictation.pill_visible());
        for _ in 0..40 {
            app.pump();
        }
        assert!(pasted.lock().unwrap().is_empty(), "{way}: nothing is transcribed");
        let history = aiden_e2e::read_json(&app.paths().user_data.join("dictation-history/index.json"));
        assert_eq!(history.get("entries"), Some(&json!([])), "{way}: nothing is kept");
    }
}

/// The desktop's agreement lasts for one run: the next one says Press to toggle and asks again.
/// Main: `resolveDictationActivationMode` with `dictationHoldToTalk` from `dictationPlatformBehavior`
/// and `linuxDictationPortal.active()`.
#[test]
fn a_saved_hold_shows_press_to_toggle_until_the_desktop_agrees_again() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut app = launched(dir.path(), "echo '{\"type\":\"bound\",\"triggerDescription\":\"\"}'\nread -r _");
    patch_settings(&mut app, json!({ "dictationActivationMode": "hold" }));
    app.click_button("Memory");
    app.click_button("Voice & Speech");
    app.wait_until("the shortcut behavior", |app| app.h.by_key(BEHAVIOR).is_some());
    assert_eq!(shown_mode(&app), DictationActivationMode::Toggle);

    choose_hold(&mut app, dir.path());
    assert!(app.state().dictation.linux_portal().active(), "choosing it again asks the desktop");
    assert_eq!(shown_mode(&app), DictationActivationMode::Hold);
}

#[test]
fn press_to_toggle_takes_the_desktops_question_back() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut app = launched(dir.path(), "echo '{\"type\":\"bound\",\"triggerDescription\":\"\"}'\nread -r _");
    ask_to_hold(&mut app, dir.path());
    assert_eq!(shown_mode(&app), DictationActivationMode::Hold);
    // The page still shows the question after a visit elsewhere.
    app.click_button("Memory");
    app.click_button("Voice & Speech");
    app.wait_until("the shortcut behavior", |app| app.h.by_key(BEHAVIOR).is_some());
    assert_eq!(shown_mode(&app), DictationActivationMode::Hold);
    choose(&mut app, "mode-opt-toggle");
    assert!(!app.state().voice_ui.shortcut.behavior_busy);
    app.wait_until("the toggle is back", |app| app.state().menu.is_registered(CHORD));
    assert!(!app.state().dictation.linux_portal().active());
    assert_eq!(saved_mode(&app).as_deref(), Some("toggle"));
}

/// The desktop agreed to the chord it was asked for. A chord saved meanwhile must not be ignored.
#[test]
fn a_chord_saved_while_the_desktop_asks_wins_over_the_one_it_agreed_to() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut app = launched(dir.path(), "echo '{\"type\":\"bound\",\"triggerDescription\":\"\"}'\nread -r _");
    ask_to_hold(&mut app, dir.path());
    bind_chord(&mut app, "Command+Alt+D");
    desktop(dir.path(), "go");
    app.wait_until("the answer", |app| !app.state().voice_ui.shortcut.behavior_busy);
    assert!(!app.state().dictation.linux_portal().active(), "the desktop would still react to the old chord");
    assert!(app.state().menu.is_registered("Command+Alt+D"));
    assert_eq!(shown_mode(&app), DictationActivationMode::Toggle);
}

#[test]
fn the_desktop_takes_the_hold_shortcut_over_and_gives_it_back_when_its_session_ends() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut app = launched(
        dir.path(),
        "echo '{\"type\":\"bound\",\"triggerDescription\":\"Ctrl+Shift+D\"}'\n\
         while [ ! -e end ] && [ -d \"$PWD\" ]; do sleep 0.02; done\necho '{\"type\":\"closed\"}'",
    );
    choose_hold(&mut app, dir.path());
    let args = std::fs::read_to_string(dir.path().join("args")).expect("the helper's arguments");
    assert_eq!(args, "bind CTRL+SHIFT+d ", "the desktop is offered the person's own chord");
    assert_eq!(saved_mode(&app).as_deref(), Some("hold"));
    assert_eq!(shown_mode(&app), DictationActivationMode::Hold);
    assert!(!app.state().menu.is_registered(CHORD), "one chord never starts two dictations");
    let status = app.state().menu.shortcut_status().get(&CommandId::DictationToggle).copied();
    assert_eq!(status, Some(true), "the shortcut works, through the desktop");

    std::fs::write(dir.path().join("end"), "").expect("end the session");
    app.wait_until("the toggle is back", |app| app.state().menu.is_registered(CHORD));
    assert_eq!(shown_mode(&app), DictationActivationMode::Toggle, "nothing reports a release any more");
}

#[test]
fn a_desktop_that_says_no_leaves_the_toggle_as_it_was() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut app = launched(dir.path(), "echo '{\"type\":\"error\",\"code\":\"cancelled\"}'\nexit 2");
    choose_hold(&mut app, dir.path());
    assert!(app.state().menu.is_registered(CHORD));
    assert_ne!(saved_mode(&app).as_deref(), Some("hold"));
    assert_eq!(shown_mode(&app), DictationActivationMode::Toggle);

    // Retry asks the desktop again; it does not save Hold by itself.
    std::fs::remove_file(dir.path().join("args")).expect("forget the first question");
    app.click_button("Retry");
    app.wait_until("the desktop is asked again", |_| dir.path().join("args").exists());
    app.wait_until("the second answer", |app| !app.state().voice_ui.shortcut.behavior_busy);
    assert_ne!(saved_mode(&app).as_deref(), Some("hold"));
}

/// Another chord ends the desktop's session: it was agreed for the old one.
#[test]
fn changing_the_dictation_shortcut_ends_the_desktops_session() {
    let dir = tempfile::tempdir().expect("temp dir");
    let bound = "echo '{\"type\":\"bound\",\"triggerDescription\":\"\"}'\nread -r _\nwhile [ -d \"$PWD\" ]; do sleep 0.05; done";
    let mut app = launched(dir.path(), bound);
    choose_hold(&mut app, dir.path());
    assert!(app.state().dictation.linux_portal().active());
    bind_chord(&mut app, "Command+Alt+D");
    assert!(!app.state().dictation.linux_portal().active());
    assert!(app.state().menu.is_registered("Command+Alt+D"));
}
