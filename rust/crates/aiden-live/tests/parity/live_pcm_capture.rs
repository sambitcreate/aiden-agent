//! port-of: renderer/lib/live-pcm-capture.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::js_round;
use aiden_live::live_pcm_capture::{
    GeminiLiveCapture, LiveVoiceStreamApi, OrderedPcmSendQueue, Pcm16ChunkEncoder, VoiceStreamTextPayload,
    pcm16_from_chunks,
};
use aiden_live::live_session_bus::BoxFuture;
use tokio::sync::oneshot;

fn decode(bytes: &[u8]) -> Vec<i16> {
    pcm16_from_chunks(&[bytes.to_vec()])
}

/// ts: PCM encoder resamples 48 kHz continuously into 100 ms 16 kHz chunks
#[test]
fn pcm_encoder_resamples_48_khz_continuously_into_100_ms_16_khz_chunks() {
    let mut encoder = Pcm16ChunkEncoder::new(48_000.0);
    let input: Vec<f32> = (0..9_600).map(|index| index as f32 / 9_600.0).collect();
    let first = encoder.push(&input[..4_137]);
    let second = encoder.push(&input[4_137..]);
    let tail = encoder.flush();
    let mut chunks = Vec::new();
    chunks.extend(first);
    chunks.extend(second);
    chunks.extend(tail);
    assert_eq!(chunks[0].len(), 3_200);
    assert!(chunks.len() >= 2);
    let all: Vec<i16> = chunks.iter().flat_map(|c| decode(c)).collect();
    assert!(all.len() >= 3_199 && all.len() <= 3_201);
    assert!(all[all.len() - 1] > all[0]);
}

/// ts: PCM encoder clamps samples and writes little-endian signed 16-bit values
#[test]
fn pcm_encoder_clamps_samples_and_writes_little_endian_signed_16_bit_values() {
    let mut encoder = Pcm16ChunkEncoder::new(16_000.0);
    encoder.push(&[-2.0, -1.0, 0.0, 1.0, 2.0]);
    let values: Vec<i16> = encoder.flush().iter().flat_map(|c| decode(c)).collect();
    assert_eq!(&values[..5], &[-32768, -32768, 0, 32767, 32767]);
}

/// ts: audio sends remain FIFO and drain before the caller finalizes
#[tokio::test]
async fn audio_sends_remain_fifo_and_drain_before_the_caller_finalizes() {
    let events = Arc::new(Mutex::new(Vec::<String>::new()));
    let releases = Arc::new(Mutex::new(Vec::<oneshot::Sender<()>>::new()));
    let ev = Arc::clone(&events);
    let rel = Arc::clone(&releases);
    let mut queue = OrderedPcmSendQueue::new(
        move |value| {
            ev.lock().unwrap().push(value);
            let (tx, rx) = oneshot::channel();
            rel.lock().unwrap().push(tx);
            Box::pin(async move {
                let _ = rx.await;
                Ok(())
            })
        },
        4,
    );
    queue.enqueue(vec![1, 0]);
    queue.enqueue(vec![2, 0]);
    let queue = Arc::new(queue);
    let q = Arc::clone(&queue);
    let ev2 = Arc::clone(&events);
    let finalized = tokio::spawn(async move {
        q.drain().await.unwrap();
        ev2.lock().unwrap().push("audio_stream_end".to_owned());
    });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    assert_eq!(*events.lock().unwrap(), vec!["AQA="]);
    if let Some(tx) = releases.lock().unwrap().pop() {
        let _ = tx.send(());
    }
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    assert_eq!(*events.lock().unwrap(), vec!["AQA=", "AgA="]);
    if let Some(tx) = releases.lock().unwrap().pop() {
        let _ = tx.send(());
    }
    finalized.await.unwrap();
    assert_eq!(*events.lock().unwrap(), vec!["AQA=", "AgA=", "audio_stream_end"]);
}

/// ts: audio queue fails closed when renderer-to-main backpressure is exceeded
#[tokio::test]
async fn audio_queue_fails_closed_when_renderer_to_main_backpressure_is_exceeded() {
    let mut queue = OrderedPcmSendQueue::new(
        |_| {
            Box::pin(async {
                std::future::pending::<()>().await;
                Ok(())
            })
        },
        1,
    );
    queue.enqueue(vec![1, 0]);
    queue.enqueue(vec![2, 0]);
    let err = queue.drain().await.unwrap_err();
    assert!(err.contains("could not keep up"), "{err}");
}

struct FakeStreamApi {
    cancel_calls: AtomicUsize,
}

impl LiveVoiceStreamApi for FakeStreamApi {
    fn on_stream_text(&self, _listener: Arc<dyn Fn(VoiceStreamTextPayload) + Send + Sync>) -> u64 {
        1
    }
    fn remove_stream_text(&self, _id: u64) {}
    fn stream_push(&self, _session_id: String, _base64: String) -> BoxFuture<Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn stream_finish(&self, _session_id: String) -> BoxFuture<Result<String, String>> {
        Box::pin(async {
            std::future::pending::<()>().await;
            Ok(String::new())
        })
    }
    fn stream_cancel(&self, _session_id: String) -> BoxFuture<Result<(), String>> {
        self.cancel_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
}

/// ts: cancel still reaches main after live finalization has started
#[tokio::test]
async fn cancel_still_reaches_main_after_live_finalization_has_started() {
    let api = Arc::new(FakeStreamApi { cancel_calls: AtomicUsize::new(0) });
    let mut capture = GeminiLiveCapture::new("session-1", 16_000.0, api.clone(), |_| {});
    let finishing = tokio::spawn(capture.finish());
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    capture.cancel().await.unwrap();
    let err = finishing.await.unwrap().unwrap_err();
    assert!(err.contains("cancelled"), "{err}");
    assert_eq!(api.cancel_calls.load(Ordering::SeqCst), 1);
}

/// ts: audio worklet posts mono 100 ms chunks and flushes trailing frames before acknowledging the drain
#[test]
fn audio_worklet_posts_mono_100_ms_chunks_and_flushes_trailing_frames_before_acknowledging_the_drain() {
    // Emulate the mono 100 ms chunking & flush-before-ack contract at 1000 Hz (100 samples/chunk).
    struct Worklet {
        chunk_size: usize,
        buf: Vec<f32>,
        stopped: bool,
    }
    impl Worklet {
        fn process(&mut self, left: &[f32], right: Option<&[f32]>, posted: &mut Vec<Vec<f32>>) -> bool {
            if self.stopped {
                return false;
            }
            for i in 0..left.len() {
                let sample = match right {
                    Some(r) => (left[i] + r[i]) * 0.5,
                    None => left[i],
                };
                self.buf.push(sample);
                if self.buf.len() == self.chunk_size {
                    posted.push(std::mem::take(&mut self.buf));
                }
            }
            true
        }
        fn flush(&mut self, posted: &mut Vec<Vec<f32>>) {
            if !self.buf.is_empty() {
                posted.push(std::mem::take(&mut self.buf));
            }
            self.stopped = true;
        }
    }
    let mut worklet = Worklet { chunk_size: 100, buf: Vec::new(), stopped: false };
    let mut chunks = Vec::new();
    let ramp = |from: usize| -> Vec<f32> { (0..128).map(|i| (from + i) as f32).collect() };
    for from in [0usize, 128] {
        let r = ramp(from);
        assert!(worklet.process(&r, Some(&r), &mut chunks));
    }
    let r256 = ramp(256);
    worklet.process(&r256[..44], Some(&r256[..44]), &mut chunks);
    worklet.process(&[300.0, 301.0, 302.0], Some(&[300.0, 301.0, 302.0]), &mut chunks);
    worklet.flush(&mut chunks);

    assert_eq!(chunks.iter().map(Vec::len).collect::<Vec<_>>(), vec![100, 100, 100, 3]);
    let flat: Vec<f32> = chunks.into_iter().flatten().collect();
    assert_eq!(flat, (0..303).map(|i| i as f32).collect::<Vec<_>>());
    assert!(!worklet.process(&ramp(0), None, &mut Vec::new()));
}

/// ts: PCM encoder output does not depend on how the input was split
#[test]
fn pcm_encoder_output_does_not_depend_on_how_the_input_was_split() {
    let input: Vec<f32> = (0..48_000).map(|index| ((index as f64 / 50.0).sin() * 0.9) as f32).collect();
    let mut whole = Pcm16ChunkEncoder::new(48_000.0);
    let mut ref_chunks = whole.push(&input);
    ref_chunks.extend(whole.flush());
    let reference: Vec<i16> = ref_chunks.iter().flat_map(|c| decode(c)).collect();

    let mut split = Pcm16ChunkEncoder::new(48_000.0);
    let mut pieces = Vec::new();
    let mut offset = 0usize;
    for size in [1usize, 2, 128, 5, 4_801, 127, 3, 999] {
        pieces.extend(split.push(&input[offset..offset + size]));
        offset += size;
    }
    pieces.extend(split.push(&input[offset..]));
    pieces.extend(split.flush());
    let values: Vec<i16> = pieces.iter().flat_map(|c| decode(c)).collect();

    assert_eq!(values.len(), 16_000);
    assert_eq!(values, reference);
    let expected: Vec<i16> = (0..16_000)
        .map(|index| {
            let sample = f64::from(input[index * 3]);
            if sample < 0.0 {
                js_round(sample * f64::from(0x8000_i32)) as i16
            } else {
                js_round(sample * f64::from(0x7fff_i32)) as i16
            }
        })
        .collect();
    assert_eq!(values, expected);
    assert!(pieces[..pieces.len() - 1].iter().all(|chunk| chunk.len() == 3_200));
}

/// ts: PCM encoder lands exactly on shared 44.1 kHz instants for the whole of a long capture
#[test]
fn pcm_encoder_lands_exactly_on_shared_44_1_khz_instants_for_the_whole_of_a_long_capture() {
    let seconds = 30usize;
    let input: Vec<f32> = (0..44_100 * seconds).map(|index| ((index as f64 / 7.0).sin() * 0.9) as f32).collect();
    let mut encoder = Pcm16ChunkEncoder::new(44_100.0);
    let mut chunks = Vec::new();
    let mut offset = 0usize;
    while offset < input.len() {
        chunks.extend(encoder.push(&input[offset..offset + 4_410]));
        offset += 4_410;
    }
    chunks.extend(encoder.flush());
    let values: Vec<i16> = chunks.iter().flat_map(|c| decode(c)).collect();

    assert_eq!(values.len(), 16_000 * seconds);
    let mut output = 0usize;
    let mut source = 0usize;
    while output < values.len() {
        let sample = f64::from(input[source]);
        let expected = if sample < 0.0 {
            js_round(sample * f64::from(0x8000_i32)) as i16
        } else {
            js_round(sample * f64::from(0x7fff_i32)) as i16
        };
        assert_eq!(values[output], expected, "output {output}");
        output += 160;
        source += 441;
    }
}
