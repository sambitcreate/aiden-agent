//! port-of: renderer/lib/tts-player.test.ts

use aiden_tts::{AudioContextPort, AudioContextState, AudioSourcePort, DecodedAudioBuffer, TtsPlayer};
use pretty_assertions::assert_eq;
use std::sync::{Arc, Condvar, Mutex};

struct FakeSource {
    start_at: Mutex<f64>,
    stopped: Mutex<bool>,
    disconnected: Mutex<bool>,
    on_ended: Mutex<Option<Box<dyn FnOnce() + Send + 'static>>>,
}

impl FakeSource {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            start_at: Mutex::new(0.0),
            stopped: Mutex::new(false),
            disconnected: Mutex::new(false),
            on_ended: Mutex::new(None),
        })
    }

    fn take_on_ended(&self) -> Option<Box<dyn FnOnce() + Send + 'static>> {
        self.on_ended.lock().unwrap().take()
    }
}

impl AudioSourcePort for FakeSource {
    fn connect(&self) {}
    fn disconnect(&self) {
        *self.disconnected.lock().unwrap() = true;
    }
    fn start(&self, at_seconds: f64) {
        *self.start_at.lock().unwrap() = at_seconds;
    }
    fn stop(&self) {
        *self.stopped.lock().unwrap() = true;
    }
    fn set_on_ended(&self, cb: Option<Box<dyn FnOnce() + Send + 'static>>) {
        *self.on_ended.lock().unwrap() = cb;
    }
}

struct DecodeGate {
    ready: Mutex<Option<DecodedAudioBuffer>>,
    cv: Condvar,
}

impl DecodeGate {
    fn new() -> Arc<Self> {
        Arc::new(Self { ready: Mutex::new(None), cv: Condvar::new() })
    }
    fn wait(&self) -> DecodedAudioBuffer {
        let mut g = self.ready.lock().unwrap();
        while g.is_none() {
            g = self.cv.wait(g).unwrap();
        }
        g.unwrap()
    }
    fn release(&self, buf: DecodedAudioBuffer) {
        *self.ready.lock().unwrap() = Some(buf);
        self.cv.notify_all();
    }
}

struct FakeContext {
    state: Mutex<AudioContextState>,
    resumes: Mutex<usize>,
    sources: Mutex<Vec<Arc<FakeSource>>>,
    gate: Mutex<Option<Arc<DecodeGate>>>,
}

impl FakeContext {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(AudioContextState::Suspended),
            resumes: Mutex::new(0),
            sources: Mutex::new(Vec::new()),
            gate: Mutex::new(None),
        })
    }
}

impl AudioContextPort for FakeContext {
    fn state(&self) -> AudioContextState {
        *self.state.lock().unwrap()
    }
    fn current_time(&self) -> f64 {
        0.0
    }
    fn resume(&self) -> Result<(), String> {
        *self.state.lock().unwrap() = AudioContextState::Running;
        *self.resumes.lock().unwrap() += 1;
        Ok(())
    }
    fn suspend(&self) -> Result<(), String> {
        *self.state.lock().unwrap() = AudioContextState::Suspended;
        Ok(())
    }
    fn close(&self) -> Result<(), String> {
        *self.state.lock().unwrap() = AudioContextState::Closed;
        Ok(())
    }
    fn decode_audio_data(&self, _wav_bytes: &[u8]) -> Result<DecodedAudioBuffer, String> {
        let gate = self.gate.lock().unwrap().clone();
        if let Some(g) = gate { Ok(g.wait()) } else { Ok(DecodedAudioBuffer { duration: 1.0 }) }
    }
    fn create_buffer_source(&self) -> Arc<dyn AudioSourcePort> {
        let src = FakeSource::new();
        self.sources.lock().unwrap().push(Arc::clone(&src));
        src
    }
}

/// ts: late decoded segments stay suspended and completion reflects audible state
#[test]
fn late_decoded_segments_stay_suspended_and_completion_reflects_audible_state() {
    let ctx = FakeContext::new();
    let ctx_clone = Arc::clone(&ctx);
    let ended = Arc::new(Mutex::new(Vec::<bool>::new()));
    let ended_cb = Arc::clone(&ended);

    let player_cell: Arc<Mutex<Option<Arc<TtsPlayer>>>> = Arc::new(Mutex::new(None));
    let player_for_cb = Arc::clone(&player_cell);
    let player = Arc::new(TtsPlayer::new(
        Arc::new(move || Ok(Arc::clone(&ctx_clone) as Arc<dyn AudioContextPort>)),
        Some(Arc::new(move |_| {
            let p = player_for_cb.lock().unwrap().clone().unwrap();
            ended_cb.lock().unwrap().push(p.is_playing());
        })),
    ));
    *player_cell.lock().unwrap() = Some(Arc::clone(&player));

    player.prime().unwrap();
    player.play_segment(0, &[1]).unwrap();
    player.pause().unwrap();
    player.play_segment(1, &[2]).unwrap();

    assert_eq!(*ctx.resumes.lock().unwrap(), 1);
    assert_eq!(player.is_playing(), false);
    {
        let srcs = ctx.sources.lock().unwrap();
        let s0 = *srcs[0].start_at.lock().unwrap();
        let s1 = *srcs[1].start_at.lock().unwrap();
        assert!((s1 - (s0 + 1.0)).abs() < 1e-9);
    }

    player.resume().unwrap();
    assert_eq!(player.is_playing(), true);

    let cb0 = ctx.sources.lock().unwrap()[0].take_on_ended().unwrap();
    let cb1 = ctx.sources.lock().unwrap()[1].take_on_ended().unwrap();
    cb0();
    cb1();

    assert_eq!(*ended.lock().unwrap(), vec![true, false]);
    assert_eq!(player.segments_played(), 2);
    assert!(ctx.sources.lock().unwrap().iter().all(|s| *s.disconnected.lock().unwrap()));
    player.stop();
}

/// ts: stop fences decode continuations and late source callbacks
#[test]
fn stop_fences_decode_continuations_and_late_source_callbacks() {
    let ctx = FakeContext::new();
    let ctx_clone = Arc::clone(&ctx);
    let completions = Arc::new(Mutex::new(0usize));
    let comp_cb = Arc::clone(&completions);

    let player = Arc::new(TtsPlayer::new(
        Arc::new(move || Ok(Arc::clone(&ctx_clone) as Arc<dyn AudioContextPort>)),
        Some(Arc::new(move |_| {
            *comp_cb.lock().unwrap() += 1;
        })),
    ));

    player.prime().unwrap();
    player.play_segment(0, &[1]).unwrap();
    let late_ended = ctx.sources.lock().unwrap()[0].take_on_ended().unwrap();

    let gate = DecodeGate::new();
    *ctx.gate.lock().unwrap() = Some(Arc::clone(&gate));

    let p_bg = Arc::clone(&player);
    let handle = std::thread::spawn(move || {
        let _ = p_bg.play_segment(1, &[2]);
    });
    std::thread::park_timeout(std::time::Duration::from_millis(15));
    player.stop();
    gate.release(DecodedAudioBuffer { duration: 1.0 });
    handle.join().unwrap();
    late_ended();

    assert_eq!(ctx.sources.lock().unwrap().len(), 1);
    assert_eq!(ctx.state(), AudioContextState::Closed);
    assert_eq!(*completions.lock().unwrap(), 0);
    assert_eq!(player.is_playing(), false);
}
