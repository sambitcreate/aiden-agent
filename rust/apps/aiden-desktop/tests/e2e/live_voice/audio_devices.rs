//! The microphone and speaker Live uses (`live-audio-settings.tsx`, `live-audio-devices.ts`):
//! chosen in Settings, opened by the app's own audio code. The devices are the harness's fakes.

use super::*;
use crate::analytics_save_events::{reported, reporting};
use crate::voice_dictation::FakeGeminiLive;

pub(super) const DESK: [(&str, &str, &str); 4] = [
    ("audioinput", "built-in-mic", "MacBook Pro Microphone"),
    ("audioinput", "desk-mic", ""),
    ("audiooutput", "built-in-speaker", "MacBook Pro Speakers"),
    ("audiooutput", "desk-speaker", "Desk speakers"),
];

pub(super) fn open_devices(app: &mut AppHarness) {
    open_aiden_live_settings(app);
    app.wait_until("Audio devices", |a| a.starting_with("button", "Audio devices").is_some());
    if app.role("combobox", "Live input device").is_none() {
        reveal(app, "live-audio-group");
        app.click_key("live-audio-group");
    }
    app.wait_until("the device fields", |a| a.role("combobox", "Live input device").is_some());
}

pub(super) fn choose(app: &mut AppHarness, direction: &str, name: &str) {
    let select = format!("live-audio-{direction}-select");
    reveal(app, &select);
    app.click_key(&select);
    app.wait_until(name, |a| a.role("option", name).is_some());
    app.click_role("option", name);
}

fn press(app: &mut AppHarness, key: &str) {
    reveal(app, key);
    app.click_key(key);
}

fn summary(app: &AppHarness, text: &str) -> bool {
    app.has_text(text)
}

/// The production audio, with only the provider faked and the microphone allowed.
fn live_over_fake_devices(app: &mut AppHarness) -> Arc<FakeLive> {
    let fake = FakeLive::new(false);
    let api = Arc::new(FakeApi(Arc::clone(&fake)));
    app.h.update(|app, _| {
        let mut seams = app.live.seams();
        seams.api = api;
        seams.ask_for_microphone = Arc::new(|| Box::pin(async { Ok(true) }));
        seams.get_microphone_status = Arc::new(|| Box::pin(async { Ok("granted".to_owned()) }));
        app.live.install_seams_for_test(seams);
    });
    app.wait_until("Live ready", |a| {
        let view = a.state().live.controller.view();
        view.available && view.microphone_permission_ready
    });
    fake
}

#[test]
fn the_devices_page_lists_follows_and_saves_what_is_plugged_in() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Live E2E"));
    app.finish_lm_studio_onboarding();
    app.live_audio.plug_in(&DESK);
    assert_eq!(app.live_audio.followers(), 0, "nothing is asked of the devices before the page opens");
    open_devices(&mut app);
    app.wait_until("the devices", |a| summary(a, "Input: System default · Output: System default"));
    choose(&mut app, "input", "Microphone 2");
    choose(&mut app, "output", "Desk speakers");
    app.wait_until("the choice", |a| summary(a, "Input: Microphone 2 · Output: Desk speakers"));

    press(&mut app, "live-audio-test");
    app.wait_until("the test sound", |a| a.live_audio.played() == [Some("desk-speaker".to_owned())]);
    app.wait_until("the test ends", |a| a.role("button", "Test speaker").is_some());
    assert!(app.live_audio.recorded().is_empty(), "Settings never opens a microphone");

    // Unplugging shows at once; nothing else is chosen instead.
    app.live_audio.plug_in(&DESK[..3]);
    app.wait_until("the missing speaker", |a| {
        summary(a, "Input: Microphone 2 · Output: Selected device unavailable") && a.has_text("Needs attention")
    });
    press(&mut app, "live-audio-test");
    app.wait_until("the failed test", |a| {
        a.has_text("Could not play the test sound. Reconnect your speaker or choose System default.")
    });
    assert_eq!(app.live_audio.played().len(), 1, "no other speaker played it");

    app.live_audio.fail_listing(Some("coreaudiod is restarting"));
    press(&mut app, "live-audio-refresh");
    app.wait_until("the listing failure", |a| {
        a.has_text("Could not list audio devices. Check microphone permission, then refresh.")
    });
    app.live_audio.fail_listing(None);
    app.live_audio.plug_in(&DESK);
    app.wait_until("the speaker is back", |a| summary(a, "Input: Microphone 2 · Output: Desk speakers"));

    app.click_button("Back to app");
    app.wait_until("nothing is followed", |a| a.live_audio.followers() == 0);

    let mut app = app.relaunch();
    app.live_audio.plug_in(&DESK);
    open_devices(&mut app);
    app.wait_until("the saved choice", |a| summary(a, "Input: Microphone 2 · Output: Desk speakers"));
}

#[test]
fn live_hears_and_speaks_through_the_chosen_devices_and_no_others() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Live E2E"));
    app.resize((1280.0, 1400.0));
    app.finish_lm_studio_onboarding();
    app.live_audio.plug_in(&DESK);
    let fake = live_over_fake_devices(&mut app);
    open_devices(&mut app);
    choose(&mut app, "input", "Microphone 2");
    choose(&mut app, "output", "Desk speakers");
    app.wait_until("the choice", |a| summary(a, "Input: Microphone 2 · Output: Desk speakers"));

    app.click_button("Back to app");
    app.advance_clock(500);
    app.wait_until("the composer Live button", |a| a.h.by_key("composer-live-button").is_some());
    app.advance_clock(400);
    app.click_key("composer-live-button");
    app.wait_until("the Live setup dialog", |a| a.role("dialog", "Set up Aiden Live").is_some());

    // The speaker is gone: Live says so instead of talking through another one.
    app.live_audio.plug_in(&DESK[..3]);
    app.click_button("Start Live");
    app.wait_until("the speaker error", |a| {
        a.has_text("The selected speaker is unavailable. Reconnect it or choose another output in Aiden Live settings.")
    });
    assert_eq!(fake.starts.load(Ordering::SeqCst), 0, "Google is not reached");

    // So is the microphone.
    app.live_audio.plug_in(&[DESK[0], DESK[2], DESK[3]]);
    app.click_button("Start Live");
    app.wait_until("the microphone error", |a| {
        a.has_text(
            "The selected microphone is unavailable or busy. Reconnect it or choose another input in Aiden Live settings.",
        )
    });
    let calls = (fake.starts.load(Ordering::SeqCst), fake.snapshot.lock().unwrap().session_id.clone());
    assert_eq!(calls, (1, None), "the session that could not hear ends");
    assert!(app.live_audio.recorded().is_empty());

    app.live_audio.plug_in(&DESK);
    // Refused by the system, then in use by another app: neither starts a session that hears nothing.
    let refused = rune::AudioInputError::PermissionDenied("denied".to_owned());
    let busy = rune::AudioInputError::OpenFailed("AudioQueueStart failed (OSStatus -66681)".to_owned());
    for (failure, shown) in [
        (refused, "Microphone access was not granted. You can try again after allowing it in System Settings."),
        (
            busy,
            "The selected microphone is unavailable or busy. Reconnect it or choose another input in Aiden Live settings.",
        ),
    ] {
        app.live_audio.fail_microphones(Some(failure));
        app.click_button("Start Live");
        app.wait_until("the microphone error", |a| a.has_text(shown));
        assert_eq!(fake.snapshot.lock().unwrap().session_id, None, "the session that could not hear ends");
    }
    app.live_audio.fail_microphones(None);
    assert!(app.live_audio.recorded().is_empty());

    let before = app.live_audio.played().len();
    app.click_button("Start Live");
    // The speech output, then the connected sound.
    app.wait_until("Live runs", |a| a.live_audio.played().len() == before + 2);
    assert_eq!(app.live_audio.recorded(), [Some("desk-mic".to_owned())]);
    app.click_key("live-ribbon-end");
    app.wait_until("the disconnected sound", |a| a.live_audio.played().len() == before + 3);
    assert!(app.live_audio.played().iter().all(|speaker| speaker.as_deref() == Some("desk-speaker")));
}

/// The app's own session service over a socket that only looks like Google's.
pub(super) fn connect_to_google(app: &mut AppHarness) -> FakeGeminiLive {
    let google = FakeGeminiLive::for_conversation();
    let connector = google.connector();
    app.h.update(|app, _| {
        let stored = app.services.provider_services.store_pi_api_key("google", "fixture-google-key", false);
        stored.expect("key stored");
        app.live.set_connector(connector);
        let mut seams = app.live.seams();
        seams.ask_for_microphone = Arc::new(|| Box::pin(async { Ok(true) }));
        seams.get_microphone_status = Arc::new(|| Box::pin(async { Ok("granted".to_owned()) }));
        app.live.install_seams_for_test(seams);
    });
    google
}

/// Starts Live from the composer and waits until it listens.
pub(super) fn start_live(app: &mut AppHarness) {
    app.wait_until("Live ready", |a| a.state().live.controller.view().available);
    app.advance_clock(500);
    app.wait_until("the composer Live button", |a| a.h.by_key("composer-live-button").is_some());
    app.advance_clock(400);
    app.click_key("composer-live-button");
    app.wait_until("the Live setup dialog", |a| a.role("dialog", "Set up Aiden Live").is_some());
    app.click_button("Start Live");
    app.wait_until("Live listens", |a| a.state().live.controller.view().microphone_active);
}

/// The app's own session service and audio, from the button to Google's socket.
#[test]
fn a_session_over_the_apps_own_service_uses_the_chosen_microphone_and_is_counted() {
    let _seams = aiden_e2e::hold_process_seams();
    aiden_desktop::providers::services::install_memory_keyring_for_test();
    let mut app = AppHarness::launch(reporting(Options::default().with_workspace("Live E2E")));
    app.finish_lm_studio_onboarding();
    app.live_audio.plug_in(&DESK);
    let google = connect_to_google(&mut app);
    open_devices(&mut app);
    choose(&mut app, "input", "Microphone 2");
    app.click_button("Back to app");
    start_live(&mut app);
    assert_eq!(app.live_audio.recorded(), [Some("desk-mic".to_owned())]);
    app.wait_until("the session is counted", |a| reported(a, "voice_used").len() == 1);
    let counted = reported(&app, "voice_used").remove(0);
    assert!(counted.contains("live") && counted.contains("cloud"), "{counted}");
    // 100 ms said into the chosen microphone reaches Google, as 16-bit samples.
    assert!(app.live_audio.speak(&[0.25; 1_600]));
    app.wait_until("Google hears it", |_| google.audio_bytes() == 3_200);
    app.click_key("live-ribbon-end");
    app.wait_until("Live ended", |a| !a.state().live.controller.view().active);
    app.wait_until("the microphone is released", |a| !a.live_audio.speak(&[0.25; 1_600]));
}

#[test]
fn the_devices_page_calls_a_linux_computer_a_computer() {
    let options = Options::default().with_workspace("Live E2E").with_platform(aiden_core::Platform::Linux);
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    open_devices(&mut app);
    app.wait_until("the note about this computer", |a| {
        a.has_text(
            "Saved on this computer. Changes apply the next time you start Live. Allow microphone access to see available device names.",
        )
    });
}
