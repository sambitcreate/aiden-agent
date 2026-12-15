//! port-of: renderer/lib/use-voice-recorder.test.tsx

use aiden_tts::{LiveTranscriptSnapshot, LocalLiveSession, VoiceRecorderController, VoiceRecorderHost};
use aiden_voice::budget::VoiceProviderResolution;
use pretty_assertions::assert_eq;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

struct FakeHost {
    model_id: String,
    live_session: Option<LocalLiveSession>,
    transcript_reply: String,
    channels: Mutex<Vec<String>>,
    pushed: Mutex<Vec<(String, Vec<i16>)>>,
    transcribed: Mutex<Vec<(Vec<i16>, String)>>,
    contexts_closed: AtomicUsize,
    tracks_stopped: AtomicUsize,
    cloud_transcribed: AtomicUsize,
}

impl FakeHost {
    fn new(model_id: &str, live_session: Option<LocalLiveSession>, reply: &str) -> Arc<Self> {
        Arc::new(Self {
            model_id: model_id.to_owned(),
            live_session,
            transcript_reply: reply.to_owned(),
            channels: Mutex::new(Vec::new()),
            pushed: Mutex::new(Vec::new()),
            transcribed: Mutex::new(Vec::new()),
            contexts_closed: AtomicUsize::new(0),
            tracks_stopped: AtomicUsize::new(0),
            cloud_transcribed: AtomicUsize::new(0),
        })
    }
}

impl VoiceRecorderHost for FakeHost {
    fn resolve_provider(&self) -> VoiceProviderResolution {
        self.channels.lock().unwrap().push("voice:resolveProvider".into());
        VoiceProviderResolution::ReadyLocal { model_id: self.model_id.clone(), automatic: true }
    }
    fn warm_local_model(&self, _model_id: &str) {
        self.channels.lock().unwrap().push("localVoice:warm".into());
    }
    fn local_live_start(&self, _model_id: &str) -> Option<LocalLiveSession> {
        if self.live_session.is_some() {
            self.channels.lock().unwrap().push("voice:localLiveStart".into());
        }
        self.live_session.clone()
    }
    fn local_live_push(&self, session_id: &str, pcm16: &[i16]) {
        self.channels.lock().unwrap().push("voice:localLivePush".into());
        self.pushed.lock().unwrap().push((session_id.to_owned(), pcm16.to_vec()));
    }
    fn local_live_stop(&self, _session_id: &str) {
        self.channels.lock().unwrap().push("voice:localLiveStop".into());
    }
    fn transcribe_local(&self, pcm16: &[i16], model_id: &str) -> Result<String, String> {
        self.channels.lock().unwrap().push("voice:transcribeLocal".into());
        self.transcribed.lock().unwrap().push((pcm16.to_vec(), model_id.to_owned()));
        Ok(self.transcript_reply.clone())
    }
    fn transcribe_cloud(&self, _wav: &[u8], _provider: aiden_tts::VoiceProviderChoice) -> Result<String, String> {
        self.cloud_transcribed.fetch_add(1, Ordering::SeqCst);
        Err("on-device capture must not take the cloud blob path".to_owned())
    }
    fn release_audio_graph(&self) {
        self.contexts_closed.fetch_add(1, Ordering::SeqCst);
    }
    fn stop_mic_tracks(&self) {
        self.tracks_stopped.fetch_add(1, Ordering::SeqCst);
    }
    /// The fake capture worklet answers `flush` with 100 ms of audio (TS `FakeAudioWorkletNode`).
    fn flush_capture(&self) -> Vec<f32> {
        vec![0.25; 1_600]
    }
}

/// ts: composer dictation on device sends the raw recording to the model and delivers its transcript
#[test]
fn composer_dictation_on_device_sends_the_raw_recording_to_the_model_and_delivers_its_transcript() {
    let host = FakeHost::new("parakeet-v3", None, "  hello there  ");
    let heard = Arc::new(Mutex::new(Vec::new()));
    let heard_cb = Arc::clone(&heard);
    let ctrl = VoiceRecorderController::new(
        Arc::clone(&host) as Arc<dyn VoiceRecorderHost>,
        None,
        Arc::new(move |text| heard_cb.lock().unwrap().push(text)),
    );

    ctrl.start();
    assert_eq!(ctrl.state().recording, true);
    ctrl.stop();

    assert_eq!(*heard.lock().unwrap(), vec!["hello there"]);
    assert_eq!(ctrl.state().recording, false);
    let sent = host.transcribed.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0.len() * 2, 3_200);
    assert_eq!(sent[0].0, vec![8192i16; 1_600], "the raw captured PCM reaches the model without a decode step");
    assert_eq!(sent[0].1, "parakeet-v3");
    assert_eq!(host.cloud_transcribed.load(Ordering::SeqCst), 0, "no audio blob or MediaRecorder-style path runs");
}

/// ts: a model that can keep up shows live words while recording, and the final decode replaces them
#[test]
fn a_model_that_can_keep_up_shows_live_words_while_recording_and_the_final_decode_replaces_them() {
    let host = FakeHost::new(
        "parakeet-v3-metal",
        Some(LocalLiveSession { session_id: "live-1".into(), streaming: false }),
        "Hello there, friend.",
    );
    let heard = Arc::new(Mutex::new(Vec::new()));
    let heard_cb = Arc::clone(&heard);
    let ctrl = VoiceRecorderController::new(
        Arc::clone(&host) as Arc<dyn VoiceRecorderHost>,
        None,
        Arc::new(move |text| heard_cb.lock().unwrap().push(text)),
    );

    ctrl.start();
    assert!(host.channels.lock().unwrap().contains(&"voice:localLiveStart".to_owned()));
    let chunk = vec![0.25f32; 1_600];
    for _ in 0..3 {
        ctrl.push_samples(&chunk);
    }
    {
        let pushed = host.pushed.lock().unwrap();
        assert!(!pushed.is_empty());
        assert_eq!(pushed[0].0, "live-1");
        assert_eq!(pushed[0].1.len() * 2, 6_400);
    }

    ctrl.handle_stream_text("other", "not", "mine");
    ctrl.handle_stream_text("live-1", "hello", "there");
    assert_eq!(
        ctrl.state().live_transcript,
        LiveTranscriptSnapshot { committed: "hello".into(), tentative: "there".into() }
    );

    ctrl.stop();
    assert_eq!(*heard.lock().unwrap(), vec!["Hello there, friend."]);
    assert_eq!(ctrl.state().live_transcript, LiveTranscriptSnapshot::default());
    let order = host.channels.lock().unwrap();
    let stop_idx = order.iter().position(|c| c == "voice:localLiveStop").unwrap();
    let trans_idx = order.iter().position(|c| c == "voice:transcribeLocal").unwrap();
    assert!(stop_idx < trans_idx);
    assert!(host.transcribed.lock().unwrap()[0].0.len() * 2 > 6_400);
}

/// ts: a streaming model's session is handed to the final transcription instead of stopped
#[test]
fn a_streaming_models_session_is_handed_to_the_final_transcription_instead_of_stopped() {
    let host = FakeHost::new(
        "parakeet-unified-en-0.6b",
        Some(LocalLiveSession { session_id: "live-2".into(), streaming: true }),
        "Streamed words.",
    );
    let heard = Arc::new(Mutex::new(Vec::new()));
    let heard_cb = Arc::clone(&heard);
    let ctrl = VoiceRecorderController::new(
        Arc::clone(&host) as Arc<dyn VoiceRecorderHost>,
        None,
        Arc::new(move |text| heard_cb.lock().unwrap().push(text)),
    );

    ctrl.start();
    let chunk = vec![0.25f32; 1_600];
    for _ in 0..3 {
        ctrl.push_samples(&chunk);
    }
    ctrl.stop();
    assert_eq!(*heard.lock().unwrap(), vec!["Streamed words."]);
    assert!(!host.channels.lock().unwrap().contains(&"voice:localLiveStop".to_owned()));
    let pushed = &host.pushed.lock().unwrap()[0].1;
    let final_pcm = &host.transcribed.lock().unwrap()[0].0;
    assert!(final_pcm.len() >= pushed.len());
    assert_eq!(&final_pcm[..pushed.len()], pushed.as_slice());
}

/// ts: a composer recording that reaches the on-device limit stops and transcribes what was kept, once
#[test]
fn a_composer_recording_that_reaches_the_on_device_limit_stops_and_transcribes_what_was_kept_once() {
    let host = FakeHost::new("parakeet-v3", None, "kept words");
    let heard = Arc::new(Mutex::new(Vec::new()));
    let heard_cb = Arc::clone(&heard);
    let ctrl = VoiceRecorderController::new(
        Arc::clone(&host) as Arc<dyn VoiceRecorderHost>,
        Some(1_000),
        Arc::new(move |text| heard_cb.lock().unwrap().push(text)),
    );

    ctrl.start();
    assert_eq!(ctrl.state().recording, true);
    let chunk = vec![0.25f32; 1_600];
    ctrl.push_samples(&chunk);
    ctrl.push_samples(&chunk);

    assert_eq!(*heard.lock().unwrap(), vec!["kept words"]);
    assert_eq!(ctrl.state().recording, false);
    assert_eq!(host.contexts_closed.load(Ordering::SeqCst), 1);
    assert!(host.tracks_stopped.load(Ordering::SeqCst) >= 1);

    // Late stop or audio arriving after the limit sends nothing more.
    ctrl.stop();
    ctrl.push_samples(&chunk);
    let sent = host.transcribed.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0.len() * 2, 2_000);
    assert_eq!(*heard.lock().unwrap(), vec!["kept words"]);
}
