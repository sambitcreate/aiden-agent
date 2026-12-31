//! Live's device code over a synthetic microphone and the silent output. No device opens.

use aiden_feature_live::settings::LiveAudioDevices;

use super::*;

type Feeder = Arc<Mutex<Option<rune::AudioInputFeeder>>>;

/// A microphone that hears what the test pushes into the feeder.
fn synthetic() -> (Arc<LiveMicrophone>, Feeder) {
    let feeder = Feeder::default();
    let slot = Arc::clone(&feeder);
    let microphone = LiveMicrophone::new(Arc::new(move |config| {
        let (stream, feeder) = rune::AudioInputStream::open_synthetic(config)
            .map_err(|error| AssistantLiveError::Message(error.to_string()))?;
        *locked(&slot) = Some(feeder);
        Ok(LiveInput::Stream(stream))
    }));
    (microphone, feeder)
}

/// The `f32` a device reports for a 16-bit sample.
fn device_sample(sample: i16) -> f32 {
    f32::from(sample) / 32_767.0
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn captured_speech_reaches_live_unchanged_and_in_order() {
    let mut packets = Packets::new(MIC_RATE).unwrap();
    let spoken: Vec<f32> = (1..=1_280).map(device_sample).collect();
    let mut heard: Vec<u8> = Vec::new();
    // The device's buffers do not line up with the packets.
    for (index, buffer) in spoken.chunks(500).enumerate() {
        for (data, _) in packets.push(buffer, index as f64) {
            assert_eq!(data.len(), 640, "20 ms packets");
            heard.extend(data);
        }
    }
    let samples: Vec<i16> = heard.chunks(2).map(|pair| i16::from_le_bytes([pair[0], pair[1]])).collect();
    assert_eq!(samples, (1..=1_280).collect::<Vec<i16>>());
}

#[test]
fn a_packet_is_stamped_when_it_was_spoken_not_when_it_arrived() {
    let tenth = [0.1; MIC_RATE as usize / 10];
    let mut packets = Packets::new(MIC_RATE).unwrap();
    // The capture began at 2.0 s; its first 100 ms land together at 2.1 s.
    let first = packets.push(&tenth, 2.1);
    assert!((first[0].1 - 2.02).abs() < 0.002, "{}", first[0].1);
    assert!(first.iter().all(|(_, until)| *until <= 2.1 + 1e-9));
    // A late arrival of the next 100 ms keeps the same clock instead of claiming 2.9 s.
    let second = packets.push(&tenth, 2.9);
    assert!(second.last().unwrap().1 <= 2.2 + 1e-9, "{}", second.last().unwrap().1);
}

#[test]
fn a_session_hears_packets_until_it_ends_and_releases_the_microphone() {
    let (microphone, feeder) = synthetic();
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
    let feeder = locked(&feeder).take().unwrap();
    feeder.push_samples(&[device_sample(700); 640]);
    live_runtime().expect("live runtime").block_on(context.resume()).unwrap();
    std::thread::sleep(Duration::from_millis(60));
    feeder.push_samples(&[device_sample(900); 640]);
    wait_for("the spoken packets", || locked(&heard).len() == 2);
    for (data, until) in locked(&heard).iter() {
        assert!(
            data.chunks(2).all(|pair| i16::from_le_bytes([pair[0], pair[1]]) == 900),
            "what was said after Live began to listen"
        );
        assert!(*until <= context.current_time(), "packets use the context's clock");
    }

    for track in stream.tracks() {
        track.stop();
    }
    assert!(!feeder.is_active(), "the microphone is released");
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
        Arc::default(),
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
    let playback = Playback(PlaybackContext::new(
        Arc::new(|_, _| Err("no speakers".to_owned())),
        "default".to_owned(),
        Arc::default(),
    ));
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
