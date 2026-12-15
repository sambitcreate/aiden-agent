//! port-of: renderer/lib/live-speech-onsets.test.ts

use std::sync::{Arc, Mutex};

use aiden_live::live_session_bus::LiveSessionBus;
use aiden_live::live_speech_onsets::{
    LIVE_SPEECH_CAPTION_LAG_MS, LIVE_SPEECH_FENCE_GUARD_MS, LIVE_SPEECH_SILENCE_MS, LiveSpeechOnsets,
};

const PACKET_MS: f64 = 20.0;
const SPEECH: f64 = 0.4;
const QUIET: f64 = 0.005;

struct Mic {
    bus: LiveSessionBus,
    onsets: Arc<Mutex<LiveSpeechOnsets>>,
}

impl Mic {
    fn new(capture_time: Option<Arc<dyn Fn() -> f64 + Send + Sync>>) -> Self {
        let bus = LiveSessionBus::new();
        let onsets = Arc::new(Mutex::new(LiveSpeechOnsets::new({
            let bus = bus.clone();
            move || bus.begin_voice_input()
        })));
        let cell = Arc::clone(&onsets);
        let _ = bus.on_voice_input_fence(move |fence| {
            let captured = capture_time.as_ref().map(|f| f());
            cell.lock().unwrap().fenced(fence, captured);
        });
        Self { bus, onsets }
    }

    fn play(&self, level: f64, ms: f64) {
        let mut onsets = self.onsets.lock().unwrap();
        let mut elapsed = 0.0;
        while elapsed < ms {
            onsets.packet(level, PACKET_MS, None);
            elapsed += PACKET_MS;
        }
    }

    fn play_capture(&self, level: f64, ms: f64, captured: impl Fn() -> f64) {
        let mut onsets = self.onsets.lock().unwrap();
        let mut elapsed = 0.0;
        while elapsed < ms {
            onsets.packet(level, PACKET_MS, Some(captured()));
            elapsed += PACKET_MS;
        }
    }

    fn claim(&self) -> Option<u64> {
        self.onsets.lock().unwrap().claim()
    }

    fn heard(&self) {
        self.onsets.lock().unwrap().heard();
    }

    fn retire_finished(&self) {
        self.onsets.lock().unwrap().retire_finished();
    }

    fn reset(&self) {
        self.onsets.lock().unwrap().reset();
    }

    fn fence(&self) -> u64 {
        self.bus.voice_input_fence()
    }
}

/// ts: speech that began before a fence keeps its earlier mark when its first caption arrives after
#[test]
fn speech_that_began_before_a_fence_keeps_its_earlier_mark_when_its_first_caption_arrives_after() {
    let mic = Mic::new(None);
    mic.play(SPEECH, 400.0);
    let fence = mic.fence();
    mic.play(QUIET, 1_200.0);
    let mark = mic.claim();
    assert!(mark.is_some_and(|mark| mark <= fence), "the caption is late, the speech was not");
}

/// ts: speech still going on at a fence stays before it until a silence gap ends it
#[test]
fn speech_still_going_on_at_a_fence_stays_before_it_until_a_silence_gap_ends_it() {
    let mic = Mic::new(None);
    mic.play(SPEECH, 200.0);
    let fence = mic.fence();
    mic.play(QUIET, LIVE_SPEECH_SILENCE_MS - 2.0 * PACKET_MS);
    mic.play(SPEECH, 300.0);
    let mark = mic.claim();
    assert!(mark.is_some_and(|mark| mark <= fence));
}

/// ts: speech that starts after a fence and a silence gap gets a later mark once the old speech is out of reach
#[test]
fn speech_that_starts_after_a_fence_and_a_silence_gap_gets_a_later_mark_once_the_old_speech_is_out_of_reach() {
    let mic = Mic::new(None);
    mic.play(SPEECH, 300.0);
    let fence = mic.fence();
    mic.play(QUIET, LIVE_SPEECH_SILENCE_MS + LIVE_SPEECH_CAPTION_LAG_MS + PACKET_MS);
    mic.play(SPEECH, 300.0);
    let mark = mic.claim();
    assert!(mark.is_some_and(|mark| mark > fence));
}

/// ts: a caption with no speech heard leaves the mark to the caption itself
#[test]
fn a_caption_with_no_speech_heard_leaves_the_mark_to_the_caption_itself() {
    let mic = Mic::new(None);
    mic.play(QUIET, 2_000.0);
    assert_eq!(mic.claim(), None);
    mic.play(SPEECH, 100.0);
    mic.reset();
    assert_eq!(mic.claim(), None, "a stopped microphone forgets what it heard");
}

/// ts: speech already given to a finished utterance never shadows the next one
#[test]
fn speech_already_given_to_a_finished_utterance_never_shadows_the_next_one() {
    let mic = Mic::new(None);
    mic.play(SPEECH, 300.0);
    mic.play(QUIET, LIVE_SPEECH_SILENCE_MS + PACKET_MS);
    assert!(mic.claim().is_some());
    mic.retire_finished();
    let fence = mic.fence();
    mic.play(QUIET, LIVE_SPEECH_FENCE_GUARD_MS + PACKET_MS);
    mic.play(SPEECH, 300.0);
    let next = mic.claim();
    assert!(next.is_some_and(|mark| mark > fence), "fresh speech after the fence counts as fresh");
}

/// ts: finishing an utterance keeps speech that is still going on before a fence
#[test]
fn finishing_an_utterance_keeps_speech_that_is_still_going_on_before_a_fence() {
    let mic = Mic::new(None);
    mic.play(SPEECH, 300.0);
    assert!(mic.claim().is_some());
    mic.retire_finished();
    let fence = mic.fence();
    mic.play(SPEECH, 300.0);
    let next = mic.claim();
    assert!(next.is_some_and(|mark| mark <= fence), "the same unbroken speech began before the fence");
}

/// ts: an utterance split by a pause retires both of its stretches
#[test]
fn an_utterance_split_by_a_pause_retires_both_of_its_stretches() {
    let mic = Mic::new(None);
    mic.play(SPEECH, 300.0);
    mic.play(QUIET, LIVE_SPEECH_SILENCE_MS + PACKET_MS);
    assert!(mic.claim().is_some());
    mic.play(SPEECH, 300.0);
    mic.heard();
    mic.play(QUIET, LIVE_SPEECH_SILENCE_MS + PACKET_MS);
    mic.retire_finished();
    let fence = mic.fence();
    mic.play(QUIET, LIVE_SPEECH_FENCE_GUARD_MS + PACKET_MS);
    mic.play(SPEECH, 300.0);
    let next = mic.claim();
    assert!(next.is_some_and(|mark| mark > fence));
}

/// ts: fresh speech that has no caption yet survives an older utterance finishing
#[test]
fn fresh_speech_that_has_no_caption_yet_survives_an_older_utterance_finishing() {
    let mic = Mic::new(None);
    mic.play(SPEECH, 300.0);
    assert!(mic.claim().is_some());
    let fence = mic.fence();
    mic.play(QUIET, LIVE_SPEECH_FENCE_GUARD_MS + PACKET_MS);
    mic.play(SPEECH, 300.0);
    mic.play(QUIET, LIVE_SPEECH_SILENCE_MS + PACKET_MS);
    mic.retire_finished();
    let next = mic.claim();
    assert!(next.is_some_and(|mark| mark > fence));
}

/// ts: speech heard right after a fence counts as begun before it
#[test]
fn speech_heard_right_after_a_fence_counts_as_begun_before_it() {
    let mic = Mic::new(None);
    mic.play(QUIET, 1_000.0);
    let fence = mic.fence();
    mic.play(SPEECH, 300.0);
    let early = mic.claim();
    assert!(early.is_some_and(|mark| mark <= fence));
    mic.play(QUIET, LIVE_SPEECH_SILENCE_MS + PACKET_MS);
    mic.retire_finished();
    mic.play(QUIET, LIVE_SPEECH_FENCE_GUARD_MS);
    mic.play(SPEECH, 300.0);
    let later = mic.claim();
    assert!(later.is_some_and(|mark| mark > fence));
}

/// ts: speech captured before a fence stays before it however long the backlog that delays it
#[test]
fn speech_captured_before_a_fence_stays_before_it_however_long_the_backlog_that_delays_it() {
    let capture_clock = Arc::new(Mutex::new(10.0f64));
    let clock_for_fence = Arc::clone(&capture_clock);
    let mic = Mic::new(Some(Arc::new(move || *clock_for_fence.lock().unwrap())));
    let fence = mic.fence();
    mic.play_capture(QUIET, 1_000.0, || *capture_clock.lock().unwrap() - 0.5);
    mic.play_capture(SPEECH, 300.0, || *capture_clock.lock().unwrap());
    let early = mic.claim();
    assert!(early.is_some_and(|mark| mark <= fence), "captured before the fence");
    mic.play_capture(QUIET, LIVE_SPEECH_SILENCE_MS + PACKET_MS, || *capture_clock.lock().unwrap());
    mic.retire_finished();
    *capture_clock.lock().unwrap() += 2.0;
    mic.play_capture(SPEECH, 300.0, || *capture_clock.lock().unwrap());
    let fresh = mic.claim();
    assert!(fresh.is_some_and(|mark| mark > fence), "captured after the fence");
}

/// ts: with capture times, speech captured after a fence is fresh at once, even while a queue drains
#[test]
fn with_capture_times_speech_captured_after_a_fence_is_fresh_at_once_even_while_a_queue_drains() {
    let mic = Mic::new(Some(Arc::new(|| 20.0)));
    let fence = mic.fence();
    mic.play_capture(QUIET, 100.0, || 20.9);
    mic.play_capture(SPEECH, 300.0, || 21.0);
    let mark = mic.claim();
    assert!(mark.is_some_and(|mark| mark > fence));
}

/// ts: speech spoken before a fence but rendered just after it, by the microphone's latency, stays before it
#[test]
fn speech_spoken_before_a_fence_but_rendered_just_after_it_by_the_microphones_latency_stays_before_it() {
    let mic = Mic::new(Some(Arc::new(|| 10.0)));
    let fence = mic.fence();
    mic.play_capture(SPEECH, 300.0, || 10.25);
    let mark = mic.claim();
    assert!(mark.is_some_and(|mark| mark <= fence));
}
