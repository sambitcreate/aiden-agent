//! Live on loudspeakers must not hear itself (`echoCancellation` in `live-audio-devices.ts`): its
//! microphone and speaker are one echo-cancelled unit. The unit and the devices are fakes.

use std::sync::LazyLock;

use base64::Engine as _;

use super::audio_devices::{DESK, choose, connect_to_google, open_devices, start_live};
use super::*;
use crate::voice_dictation::FakeGeminiLive;

/// 100 ms at the unit's 24 kHz, and the bytes they are at Google's 16 kHz.
const TENTH: [f32; 2_400] = [0.25; 2_400];
const TENTH_AT_GOOGLE: usize = 3_200;

/// The app over the desk's devices, the built-in ones the system's, and a fake Google.
fn desk() -> (AppHarness, FakeGeminiLive) {
    aiden_desktop::providers::services::install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default().with_workspace("Live E2E"));
    app.finish_lm_studio_onboarding();
    app.live_audio.plug_in(&DESK);
    app.live_audio.use_by_default("built-in-mic", "built-in-speaker");
    let google = connect_to_google(&mut app);
    (app, google)
}

/// Google says `samples` of half volume. The socket calls back on an async runtime.
fn reply(google: &FakeGeminiLive, samples: usize) {
    static SOCKET: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| tokio::runtime::Runtime::new().unwrap());
    let _socket = SOCKET.enter();
    let pcm: Vec<u8> = std::iter::repeat_n(16_384_i16.to_le_bytes(), samples).flatten().collect();
    let data = base64::engine::general_purpose::STANDARD.encode(pcm);
    google.hears(json!({ "serverContent": {
        "modelTurn": { "parts": [{ "inlineData": { "data": data, "mimeType": "audio/pcm;rate=24000" } }] },
        "generationComplete": true,
        "turnComplete": true,
    } }));
}

/// Whether the unit's loudspeaker is given a reply to play now.
fn unit_plays(unit: &rune::FakeVoice) -> bool {
    let mut heard = [0.0; 480];
    unit.drain_speaker(&mut heard) > 0 && heard.iter().any(|sample| (sample - 0.5).abs() < 0.01)
}

#[test]
fn live_hears_and_speaks_through_one_echo_cancelled_unit() {
    let _seams = aiden_e2e::hold_process_seams();
    let (mut app, google) = desk();
    app.live_audio.add_voice_unit();
    start_live(&mut app);
    let units = app.live_audio.voices();
    assert_eq!(units.len(), 1, "the wish for echo cancellation reaches the devices");
    let unit = &units[0];
    assert!(unit.is_running() && unit.echo_cancellation() && !unit.muted());
    assert!(app.live_audio.recorded().is_empty(), "no second microphone hears the loudspeaker");

    assert_eq!(unit.push_mic(&TENTH), TENTH.len());
    app.wait_until("Google hears it", |_| google.audio_bytes() == TENTH_AT_GOOGLE);
    reply(&google, 24_000);
    app.wait_until("the unit plays the reply", |_| unit_plays(unit));

    // Muted, Live says nothing to Google but its reply goes on.
    app.click_key("live-ribbon-mute");
    app.wait_until("muted", |a| a.state().live.controller.view().microphone_muted);
    app.wait_until("the unit still plays", |_| unit_plays(unit));
    assert!(unit.is_running());

    app.click_key("live-ribbon-end");
    app.wait_until("the unit is closed", |_| !unit.is_running() && unit.dispose_count() == 1);
    assert!(app.live_audio.recorded().is_empty());
}

#[test]
fn live_still_talks_when_the_unit_does_not_start() {
    let _seams = aiden_e2e::hold_process_seams();
    let (mut app, google) = desk();
    app.live_audio.add_voice_unit();
    app.live_audio.fail_voice_units(Some("AudioUnitInitialize failed (OSStatus -10875)"));
    start_live(&mut app);
    assert_eq!(app.live_audio.recorded(), [None], "the system's microphone on its own");
    assert!(app.live_audio.speak(&[0.25; 1_600]));
    app.wait_until("Google hears it", |_| google.audio_bytes() == TENTH_AT_GOOGLE);
    let unit = app.live_audio.voices().remove(0);
    app.wait_until("the unit is closed", |_| unit.dispose_count() == 1);
    app.click_key("live-ribbon-end");
    app.wait_until("the microphone is released", |a| !a.live_audio.speak(&[0.25; 1_600]));
}

#[test]
fn live_keeps_to_a_chosen_microphone_the_unit_can_not_use() {
    let _seams = aiden_e2e::hold_process_seams();
    let (mut app, google) = desk();
    app.live_audio.add_voice_unit();
    open_devices(&mut app);
    choose(&mut app, "input", "MacBook Pro Microphone");
    app.click_button("Back to app");
    start_live(&mut app);
    let unit = app.live_audio.voices().remove(0);
    assert!(unit.is_running(), "the chosen microphone is the system's");

    reply(&google, 48_000);
    app.wait_until("the unit plays the reply", |_| unit_plays(&unit));
    let before = app.live_audio.played().len();

    // Headphones with a microphone take over the system's devices during the call.
    app.live_audio.use_by_default("desk-mic", "desk-speaker");
    unit.trigger_device_change();
    app.wait_until("the chosen microphone", |a| a.live_audio.recorded() == [Some("built-in-mic".to_owned())]);
    assert!(!unit.is_running() && unit.rebuild_count() == 0, "the other one never opened");
    assert!(app.live_audio.speak(&[0.25; 1_600]));
    app.wait_until("Google hears it", |_| google.audio_bytes() >= TENTH_AT_GOOGLE);
    app.wait_until("the rest of the reply has a speaker", |a| a.live_audio.played().len() == before + 1);

    // The next call finds them there and never opens the unit.
    app.click_key("live-ribbon-end");
    app.wait_until("the microphone is released", |a| !a.live_audio.speak(&[0.25; 1_600]));
    app.wait_until("Live ended", |a| !a.state().live.controller.view().active);
    app.advance_clock(500);
    app.wait_until("the composer Live button", |a| a.h.by_key("composer-live-button").is_some());
    app.advance_clock(400);
    app.click_key("composer-live-button");
    app.wait_until("Live listens", |a| a.state().live.controller.view().microphone_active);
    assert_eq!(app.live_audio.voices().len(), 1);
    assert_eq!(app.live_audio.recorded(), vec![Some("built-in-mic".to_owned()); 2]);
    app.click_key("live-ribbon-end");
    app.wait_until("Live ended", |a| !a.state().live.controller.view().active);
}
