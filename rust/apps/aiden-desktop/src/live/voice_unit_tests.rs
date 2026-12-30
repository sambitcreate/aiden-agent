//! Live's echo-cancelled unit over Rune's fake one, and what replaces it. No device opens.

use std::any::Any;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aiden_live::assistant_live_controller::{
    AssistantLiveError, PlaybackBufferPort, PlaybackContextPort, PlaybackSourcePort, WorkletMessage,
};

use super::super::audio_devices::{LiveAudio, LiveAudioDevice, LiveAudioDevices, LiveAudioHost, OpenVoice};
use super::super::media::{LiveMicrophone, Playback, PlaybackContext};
use super::super::{live_runtime, locked};
use super::VOICE_RATE;

/// A computer with the microphones `mic` and `other-mic`, the speakers `speaker` and
/// `other-speaker`, and an echo-cancelled unit.
struct Desk {
    system: Mutex<LiveAudioDevices>,
    /// What the next units do instead of starting.
    failures: Mutex<Vec<&'static str>>,
    deaf: AtomicBool,
    no_microphone: AtomicBool,
    units: Mutex<Vec<rune::FakeVoice>>,
    microphones: Mutex<Vec<(Option<String>, rune::AudioInputFeeder)>>,
    outputs: Mutex<Vec<rune::AudioOutput>>,
}

impl LiveAudioHost for Desk {
    fn devices(&self) -> Result<Vec<LiveAudioDevice>, String> {
        Ok(Vec::new())
    }

    fn watch(&self, _changed: Arc<dyn Fn() + Send + Sync>) -> Option<Box<dyn Any + Send>> {
        None
    }

    fn open_microphone(&self, config: rune::AudioInputConfig) -> Result<rune::AudioInputStream, rune::AudioInputError> {
        if self.no_microphone.load(Ordering::SeqCst) {
            return Err(rune::AudioInputError::OpenFailed("no microphone".to_owned()));
        }
        let (stream, feeder) = rune::AudioInputStream::open_synthetic(config)?;
        locked(&self.microphones).push((stream.device_id(), feeder));
        Ok(stream)
    }

    fn open_output(&self, spec: rune::AudioOutputSpec) -> Result<rune::AudioOutput, String> {
        let output = rune::AudioOutput::open_silent(spec).map_err(|error| error.to_string())?;
        locked(&self.outputs).push(output.clone());
        Ok(output)
    }

    fn system_devices(&self) -> LiveAudioDevices {
        locked(&self.system).clone()
    }

    fn open_voice(&self, spec: rune::VoiceSpec) -> Result<OpenVoice, rune::VoiceError> {
        // Long enough that a test's look at the system's devices comes first.
        let unit = rune::FakeVoice::new().with_settle_delay(Duration::from_millis(200));
        let opened = rune::Voice::open_fake(spec, &unit)?;
        if let Some(reason) = locked(&self.failures).pop() {
            unit.fail_next_start(reason);
        }
        if !self.deaf.load(Ordering::SeqCst) {
            unit.push_mic(&[0.0; 240]);
        }
        locked(&self.units).push(unit);
        Ok(opened)
    }
}

/// A call as the controller holds it.
struct Call {
    desk: Arc<Desk>,
    microphone: Arc<LiveMicrophone>,
    playback: Playback,
    heard: Arc<Mutex<Vec<(i16, f64)>>>,
    _user_data: tempfile::TempDir,
}

fn devices(input: &str, output: &str) -> LiveAudioDevices {
    LiveAudioDevices { input: input.to_owned(), output: output.to_owned() }
}

fn desk() -> Arc<Desk> {
    Arc::new(Desk {
        system: Mutex::new(devices("mic", "speaker")),
        failures: Mutex::default(),
        deaf: AtomicBool::new(false),
        no_microphone: AtomicBool::new(false),
        units: Mutex::default(),
        microphones: Mutex::default(),
        outputs: Mutex::default(),
    })
}

impl Call {
    fn start(desk: Arc<Desk>, chosen: LiveAudioDevices) -> Self {
        let user_data = tempfile::tempdir().unwrap();
        let audio = LiveAudio::new(chosen);
        audio.set_host(desk.clone());
        let speaker = audio.begin_session();
        let playback = Playback(PlaybackContext::device(&audio));
        let runtime = live_runtime().expect("live runtime");
        runtime.block_on(playback.set_sink_id(speaker)).unwrap();
        let microphone = LiveMicrophone::device(user_data.path(), &audio);
        microphone.open().unwrap();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&heard);
        microphone.worklet().set_on_message(Some(Arc::new(move |message| {
            if let WorkletMessage::Pcm { data, captured_until: Some(until) } = message {
                let last = i16::from_le_bytes([data[data.len() - 2], data[data.len() - 1]]);
                locked(&sink).push((last, until));
            }
        })));
        runtime.block_on(microphone.context().resume()).unwrap();
        Self { desk, microphone, playback, heard, _user_data: user_data }
    }

    fn unit(&self, index: usize) -> rune::FakeVoice {
        locked(&self.desk.units)[index].clone()
    }

    /// Whether the microphone opened as number `index` still records.
    fn records(&self, index: usize) -> bool {
        locked(&self.desk.microphones)[index].1.is_active()
    }

    fn microphones(&self) -> Vec<Option<String>> {
        locked(&self.desk.microphones).iter().map(|(device, _)| device.clone()).collect()
    }

    /// Says `sample` until Live hears it.
    fn says(&self, sample: i16, speak: impl Fn(&[f32]) -> usize) {
        wait_for("Live to hear it", || {
            speak(&[f32::from(sample) / 32_767.0; 480]);
            locked(&self.heard).iter().any(|(heard, _)| *heard == sample)
        });
    }

    /// Plays `samples` as one reply.
    fn reply(&self, samples: usize) -> (Arc<dyn PlaybackSourcePort>, Arc<AtomicBool>) {
        let buffer: Arc<dyn PlaybackBufferPort> = self.playback.create_buffer(1, samples, VOICE_RATE);
        buffer.copy_from(&vec![0.5; samples]);
        let source = self.playback.create_source();
        source.set_buffer(buffer);
        let ended = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&ended);
        source.set_on_ended(Some(Box::new(move || flag.store(true, Ordering::SeqCst))));
        source.start();
        (source, ended)
    }
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// What the unit's speaker played of the next `samples`.
fn plays(unit: &rune::FakeVoice, samples: usize) -> usize {
    unit.drain_speaker(&mut vec![0.0; samples])
}

#[test]
fn a_call_uses_one_unit_for_both_directions_and_closes_it_at_its_end() {
    let call = Call::start(desk(), devices("default", "default"));
    let unit = call.unit(0);
    assert!(unit.is_running() && unit.echo_cancellation() && !unit.muted());
    call.says(700, |samples| unit.push_mic(samples));
    assert_eq!(call.microphones(), [], "no second microphone");

    // Longer than the unit's own two seconds.
    let samples = 3 * VOICE_RATE as usize;
    let (_, ended) = call.reply(samples);
    let played = std::cell::Cell::new(0);
    wait_for("the whole reply", || {
        played.set(played.get() + plays(&unit, 2_400));
        ended.load(Ordering::SeqCst) && plays(&unit, 1) == 0
    });
    let rest = samples - played.get();
    assert!(rest <= 960, "the next chunk is asked for just before this one ends: {rest}");
    assert_eq!(locked(&call.desk.outputs).len(), 1, "only the look at the speaker before the call");
    assert!(!locked(&call.desk.outputs)[0].is_playing(), "which played nothing");

    // Talked over: the rest of a reply is not played.
    let (source, ended) = call.reply(samples);
    wait_for("the reply", || plays(&unit, 240) > 0);
    source.stop();
    assert_eq!(plays(&unit, 2_400), 0);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!((plays(&unit, 2_400), ended.load(Ordering::SeqCst)), (0, false));

    // The end releases both directions, though a reply is still due.
    let (_, ended) = call.reply(samples);
    wait_for("the reply", || plays(&unit, 240) > 0);
    call.microphone.stop();
    wait_for("the unit to close", || !unit.is_running() && unit.dispose_count() == 1);
    wait_for("the reply to be over", || ended.load(Ordering::SeqCst));
    assert_eq!(locked(&call.desk.outputs).len(), 1, "and no speaker opens for the rest");
    assert_eq!(call.microphones(), []);
}

#[test]
fn a_unit_that_does_not_start_leaves_the_call_on_plain_streams() {
    let desk = desk();
    locked(&desk.failures).push("AudioUnitInitialize failed (OSStatus -10875)");
    let call = Call::start(desk, devices("default", "default"));
    assert_eq!(call.microphones(), [None]);
    call.says(700, |samples| locked(&call.desk.microphones)[0].1.push_samples(samples));
    let (_, ended) = call.reply(2_400);
    wait_for("the reply", || ended.load(Ordering::SeqCst));
    assert!(locked(&call.desk.outputs)[0].position().heard_frames() > 0, "the plain speaker plays");
    wait_for("the unit to close", || call.unit(0).dispose_count() == 1);
    call.microphone.stop();
    assert!(!call.records(0));
}

#[test]
fn a_unit_that_hears_nothing_leaves_the_call_on_plain_streams() {
    let desk = desk();
    desk.deaf.store(true, Ordering::SeqCst);
    let call = Call::start(desk, devices("default", "default"));
    assert_eq!(call.microphones(), [None]);
    wait_for("the unit to close", || !call.unit(0).is_running() && call.unit(0).dispose_count() == 1);
}

#[test]
fn a_chosen_device_uses_the_unit_only_while_it_is_the_systems() {
    for chosen in [devices("mic", "speaker"), devices("default", "speaker"), devices("mic", "default")] {
        let call = Call::start(desk(), chosen);
        assert!(call.unit(0).is_running());
        assert_eq!(call.microphones(), []);
    }
    for (chosen, microphone) in
        [(devices("other-mic", "default"), Some("other-mic")), (devices("default", "other-speaker"), None)]
    {
        let speaker = chosen.output.clone();
        let call = Call::start(desk(), chosen);
        assert!(locked(&call.desk.units).is_empty(), "the unit would use another device");
        assert_eq!(call.microphones(), [microphone.map(str::to_owned)]);
        let output = locked(&call.desk.outputs)[0].device_id();
        assert_eq!(output.as_deref(), Some(speaker.as_str()).filter(|speaker| *speaker != "default"));
    }
}

#[test]
fn a_call_on_the_systems_devices_follows_them() {
    let call = Call::start(desk(), devices("default", "default"));
    let unit = call.unit(0);
    call.says(700, |samples| unit.push_mic(samples));
    let (_, ended) = call.reply(24_000);
    wait_for("the reply", || plays(&unit, 240) > 0);
    *locked(&call.desk.system) = devices("other-mic", "other-speaker");
    let quiet = Instant::now();
    unit.trigger_device_change();
    wait_for("the unit to use them", || unit.rebuild_count() == 1 && unit.is_running());
    // The microphone heard nothing for a while: what it hears now was not said earlier.
    std::thread::sleep(Duration::from_millis(300));
    let clock = call.microphone.context();
    let before = clock.current_time();
    call.says(900, |samples| unit.push_mic(samples));
    let said = locked(&call.heard).iter().find(|(heard, _)| *heard == 900).unwrap().1;
    assert!(said >= before - 0.05, "said at {said}, after {before} ({:?} later)", quiet.elapsed());
    wait_for("the rest of the reply", || {
        plays(&unit, 2_400);
        ended.load(Ordering::SeqCst)
    });
    assert_eq!((locked(&call.desk.units).len(), call.microphones()), (1, Vec::new()), "still the same unit");
}

#[test]
fn a_chosen_device_is_kept_when_the_system_takes_another() {
    let call = Call::start(desk(), devices("mic", "speaker"));
    let unit = call.unit(0);
    let samples = VOICE_RATE as usize;
    let (_, ended) = call.reply(samples);
    wait_for("the reply", || plays(&unit, 1) == 1);
    let played = 1 + plays(&unit, 2_400);
    *locked(&call.desk.system) = devices("other-mic", "speaker");
    unit.trigger_device_change();
    wait_for("the unit to close", || unit.dispose_count() == 1);
    assert_eq!(unit.rebuild_count(), 0, "it never opened the other microphone");
    wait_for("the chosen microphone", || call.microphones() == [Some("mic".to_owned())]);
    call.says(900, |samples| locked(&call.desk.microphones)[0].1.push_samples(samples));
    // What the unit had not played yet comes out of the chosen speaker.
    wait_for("the rest of the reply", || ended.load(Ordering::SeqCst));
    let speaker = locked(&call.desk.outputs).last().unwrap().clone();
    assert_eq!(speaker.device_id().as_deref(), Some("speaker"));
    let position = speaker.position();
    // Taken by the device but not heard yet.
    let in_device = (position.latency().as_secs_f64() * f64::from(VOICE_RATE)).round() as u64;
    let rest = (position.heard_frames() + position.queued_frames() + in_device) as usize;
    assert_eq!(rest + played, samples, "{played} and {rest}");

    call.microphone.stop();
    assert!(!call.records(0));
}

#[test]
fn a_unit_that_breaks_during_a_call_is_opened_again_or_replaced() {
    let call = Call::start(desk(), devices("default", "default"));
    call.unit(0).fail_next_rebuild("AudioUnitInitialize failed (OSStatus -10875)");
    call.unit(0).trigger_device_change();
    wait_for("a new unit", || locked(&call.desk.units).len() == 2);
    let unit = call.unit(1);
    call.says(900, |samples| unit.push_mic(samples));
    let (_, ended) = call.reply(2_400);
    wait_for("the reply", || {
        plays(&unit, 240);
        ended.load(Ordering::SeqCst)
    });
    assert_eq!(call.microphones(), [], "echo is still cancelled");

    // Now no unit starts any more.
    locked(&call.desk.failures).push("AudioUnitInitialize failed (OSStatus -10875)");
    unit.fail_next_rebuild("AudioUnitInitialize failed (OSStatus -10875)");
    unit.trigger_device_change();
    wait_for("the plain microphone", || call.microphones() == [None]);
    call.says(1_100, |samples| locked(&call.desk.microphones)[0].1.push_samples(samples));
    let (_, ended) = call.reply(2_400);
    wait_for("the reply", || ended.load(Ordering::SeqCst));
}

#[test]
fn ending_a_call_whose_unit_was_just_lost_opens_nothing() {
    let call = Call::start(desk(), devices("default", "default"));
    let unit = call.unit(0);
    unit.fail_next_rebuild("gone");
    unit.trigger_device_change();
    wait_for("the unit to be given up", || unit.dispose_count() == 1);
    call.microphone.stop();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!((locked(&call.desk.units).len(), call.microphones()), (1, Vec::new()));
}

#[test]
fn a_microphone_that_cannot_open_is_still_the_persons_to_read() {
    let desk = desk();
    locked(&desk.failures).push("no input device");
    desk.no_microphone.store(true, Ordering::SeqCst);
    let audio = LiveAudio::new(devices("default", "default"));
    audio.set_host(desk);
    audio.begin_session();
    let refused = audio.open_microphone(rune::AudioInputConfig::new(16_000, 1)).err();
    assert!(matches!(refused, Some(AssistantLiveError::Device(_))), "{refused:?}");
}
