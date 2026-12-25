//! Live's device code over a scripted recorder and the silent output. No device opens.

use std::io::Write;

use aiden_feature_live::settings::LiveAudioDevices;

use super::*;

/// A recorder that writes whatever the test appends.
struct ScriptedRecorder(Arc<AtomicBool>);

impl CaptureRecorder for ScriptedRecorder {
    fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn wav(samples: &[i16]) -> Vec<u8> {
    aiden_voice::wav_audio::encode_mono_int16_wav(samples, MIC_RATE as u32)
}

fn append(path: &Path, samples: &[i16]) {
    let bytes: Vec<u8> = samples.iter().flat_map(|sample| sample.to_le_bytes()).collect();
    std::fs::OpenOptions::new().append(true).open(path).unwrap().write_all(&bytes).unwrap();
}

fn scripted(dir: &Path) -> (Arc<LiveMicrophone>, Arc<AtomicBool>) {
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancelled);
    let microphone = LiveMicrophone::new(
        dir.to_path_buf(),
        Arc::new(move |path| {
            std::fs::write(path, wav(&[])).unwrap();
            Ok(Box::new(ScriptedRecorder(Arc::clone(&flag))))
        }),
    );
    (microphone, cancelled)
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn recorded_speech_reaches_live_unchanged_and_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mic.wav");
    let spoken: Vec<i16> = (1..=1_000).collect();
    std::fs::write(&path, wav(&spoken)).unwrap();
    let mut follower = Follower::default();
    let mut heard: Vec<u8> = Vec::new();
    for (data, _) in follower.read(&path, || 1.0).unwrap() {
        assert_eq!(data.len(), 640, "20 ms packets");
        heard.extend(data);
    }
    append(&path, &(1_001..=1_280).collect::<Vec<i16>>());
    for (data, _) in follower.read(&path, || 1.02).unwrap() {
        heard.extend(data);
    }
    let samples: Vec<i16> = heard.chunks(2).map(|pair| i16::from_le_bytes([pair[0], pair[1]])).collect();
    // The resampler keeps one sample of look-ahead at most.
    assert!(samples.len() >= 960, "{} samples", samples.len());
    assert_eq!(samples, (1..=samples.len() as i16).collect::<Vec<i16>>());
}

#[test]
fn a_packet_is_stamped_when_it_was_spoken_not_when_the_file_was_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mic.wav");
    std::fs::write(&path, wav(&vec![100; MIC_PACKET_SAMPLES * 5])).unwrap();
    let mut follower = Follower::default();
    // The recording began at 2.0 s; its first 100 ms land together at 2.1 s.
    let first = follower.read(&path, || 2.1).unwrap();
    assert!((first[0].1 - 2.02).abs() < 0.002, "{}", first[0].1);
    assert!(first.iter().all(|(_, until)| *until <= 2.1 + 1e-9));
    // A late read of the next 100 ms keeps the same clock instead of claiming 2.9 s.
    append(&path, &vec![100; MIC_PACKET_SAMPLES * 5]);
    let second = follower.read(&path, || 2.9).unwrap();
    assert!(second.last().unwrap().1 <= 2.2 + 1e-9, "{}", second.last().unwrap().1);
}

#[test]
fn a_session_hears_packets_until_it_ends_and_leaves_no_recording() {
    let dir = tempfile::tempdir().unwrap();
    let (microphone, cancelled) = scripted(&dir.path().join("capture"));
    let stream = microphone.open().unwrap();
    let context = microphone.context();
    let worklet = microphone.worklet();
    let heard = Arc::new(Mutex::new(Vec::<(Vec<u8>, f64)>::new()));
    let sink = Arc::clone(&heard);
    worklet.set_on_message(Some(Arc::new(move |message| {
        if let WorkletMessage::Pcm { data, captured_until: Some(until) } = message {
            locked(&sink).push((data, until));
        }
    })));
    live_runtime().expect("live runtime").block_on(context.resume()).unwrap();
    std::thread::sleep(Duration::from_millis(60));
    let path = dir.path().join("capture/mic-1.wav");
    append(&path, &vec![900; MIC_PACKET_SAMPLES * 2]);
    wait_for("the spoken packets", || !locked(&heard).is_empty());
    let (data, until) = locked(&heard)[0].clone();
    assert!(data.chunks(2).all(|pair| i16::from_le_bytes([pair[0], pair[1]]) == 900), "the spoken audio, not zeros");
    assert!(until <= context.current_time(), "packets use the context's clock");

    for track in stream.tracks() {
        track.stop();
    }
    assert!(cancelled.load(Ordering::SeqCst), "the microphone is released");
    assert!(!path.exists(), "the recording is deleted");
    assert!(live_runtime().expect("live runtime").block_on(context.resume()).is_err(), "an ended capture can't resume");
}

#[test]
fn a_crash_leftover_is_removed_and_other_files_stay() {
    let dir = tempfile::tempdir().unwrap();
    let captures = capture_dir(dir.path());
    std::fs::create_dir_all(&captures).unwrap();
    for name in ["mic-3.wav", "frame-1.png", "notes.txt"] {
        std::fs::write(captures.join(name), b"x").unwrap();
    }
    std::fs::write(dir.path().join("live-mic.wav"), b"x").unwrap();
    drop(LiveMicrophone::device(dir.path(), &LiveAudio::new(LiveAudioDevices::default())));
    assert!(!captures.join("mic-3.wav").exists());
    assert!(!captures.join("frame-1.png").exists());
    assert!(!dir.path().join("live-mic.wav").exists());
    assert!(captures.join("notes.txt").exists());
}

fn silent() -> Playback {
    Playback(PlaybackContext::new(
        Arc::new(|spec, _| rune::AudioOutput::open_silent(spec).map_err(|error| error.to_string())),
        "default".to_owned(),
    ))
}

fn source(playback: &Playback, samples: usize) -> (Arc<dyn PlaybackSourcePort>, Arc<AtomicBool>) {
    let buffer = playback.create_buffer(1, samples, PLAYBACK_RATE);
    buffer.copy_from(&vec![0.5; samples]);
    let source = playback.create_source();
    source.set_buffer(buffer);
    let ended = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&ended);
    source.set_on_ended(Some(Box::new(move || flag.store(true, Ordering::SeqCst))));
    (source, ended)
}

#[test]
fn a_reply_longer_than_the_ring_is_pushed_whole() {
    let playback = silent();
    live_runtime().expect("live runtime").block_on(playback.set_sink_id("default".to_owned())).unwrap();
    let output = playback.0.output().unwrap();
    let samples = output.capacity_frames() + 4_800;
    let (source, ended) = source(&playback, samples);
    source.start();
    wait_for("the reply to end", || ended.load(Ordering::SeqCst));
    let position = output.position();
    // Frames the device has taken but the speakers haven't played yet are in its latency.
    let in_device = (position.latency().as_secs_f64() * f64::from(PLAYBACK_RATE)).round() as u64;
    assert_eq!(position.heard_frames() + position.queued_frames() + in_device, samples as u64, "{position:?}");
}

#[test]
fn stopping_a_reply_silences_it_and_never_reports_it_ended() {
    let playback = silent();
    let (source, ended) = source(&playback, PLAYBACK_RATE as usize * 2);
    source.start();
    let output = playback.0.output().unwrap();
    wait_for("speech to start", || output.position().queued_frames() > 0);
    source.stop();
    assert_eq!(output.position().queued_frames(), 0, "unheard speech is dropped");
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(output.position().queued_frames(), 0, "and nothing more is pushed");
    assert!(!ended.load(Ordering::SeqCst));
}

#[test]
fn an_output_that_cannot_open_fails_the_start() {
    let playback = Playback(PlaybackContext::new(Arc::new(|_, _| Err("no speakers".to_owned())), "default".to_owned()));
    assert_eq!(
        live_runtime().expect("live runtime").block_on(playback.set_sink_id("default".to_owned())),
        Err("no speakers".to_owned())
    );
}

#[test]
fn a_still_is_scaled_to_lives_frame_size() {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(2_560, 1_440, image::Rgba([20, 60, 120, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let jpeg = live_frame(png.get_ref()).unwrap().expect("fits the budget");
    assert_eq!(&jpeg[..2], &[0xff, 0xd8]);
    let size = image::ImageReader::with_format(std::io::Cursor::new(&jpeg), image::ImageFormat::Jpeg)
        .into_dimensions()
        .unwrap();
    assert_eq!(size, (1_280, 720));
}
