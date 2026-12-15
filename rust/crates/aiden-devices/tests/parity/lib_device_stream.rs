//! port-of: renderer/lib/device-stream.test.ts

use std::cell::{Cell, RefCell};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aiden_devices::client::{
    AvccChunk, AvccChunkKind, AvccDemuxer, CanvasImage, CloseHandler, DeviceFrameSink, DeviceKeyDetail, DeviceScreen,
    DeviceStreamClient, DeviceStreamEvents, DeviceStreamStatus, DeviceStreamTarget, DuoPose, EncodedChunkType,
    ErrorHandler, LoopbackStreamRuntime, MjpegImage, MjpegImageEvent, OpenHandler, SemuPacket, SocketSend,
    StreamResponse, StreamRuntime, StreamSocket, android_key_message_for, avc_codec_string, device_hub_url,
    hid_usage_for_code, parse_semu_packet, scan_access_unit,
};
use aiden_devices::device_stream::tagged_json;
use aiden_devices::shared::{DevicePlatform, DeviceStreamGrant};
use serde_json::{Value, json};

use crate::stream_test_support::{
    FakeClock, FakeDecoder, FakeImage, FakeSocket, FakeStreamBody as StreamBody, Handlers, Harness, HarnessOptions,
    SocketHandle, envelope, semu,
};

const KEY_UNIT: [u8; 19] = [0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28, 0xac, 0, 0, 1, 0x68, 0xee, 0, 0, 1, 0x65, 0x88];
const DELTA_UNIT: [u8; 6] = [0, 0, 0, 1, 0x41, 0x9a];

struct StreamHarness {
    client: DeviceStreamClient,
    clock: FakeClock,
    sockets: Rc<RefCell<Vec<FakeSocket>>>,
    fetches: Rc<RefCell<Vec<String>>>,
    log: Rc<RefCell<Vec<String>>>,
    presented: Rc<RefCell<Vec<(u32, u32)>>>,
    handlers: Rc<RefCell<Handlers>>,
    decoders: Rc<RefCell<Vec<FakeDecoder>>>,
    supported: Rc<Cell<bool>>,
    present_result: Rc<Cell<bool>>,
    bitmap_callbacks: Rc<RefCell<Vec<Box<dyn FnOnce(Result<CanvasImage, String>)>>>>,
}

struct TargetSetup {
    android: bool,
    prefer_mjpeg: bool,
    expires_at: i64,
    host_id: String,
    device_id: String,
    grants: Option<aiden_devices::client::DeviceGrantSource>,
}

fn new_client(h: &Harness, setup: &TargetSetup) -> DeviceStreamClient {
    let target = DeviceStreamTarget {
        host_id: setup.host_id.clone(),
        device_id: setup.device_id.clone(),
        grant: DeviceStreamGrant {
            origin: "http://127.0.0.1:4100".to_string(),
            token: "tok".to_string(),
            expires_at: setup.expires_at,
        },
        platform: setup.android.then_some(DevicePlatform::Android),
        prefer_mjpeg: setup.prefer_mjpeg,
        panel_id: None,
        video_only: false,
        grants: setup.grants.clone(),
    };
    DeviceStreamClient::new(target, h.sink.clone(), h.events.clone(), h.runtime.clone())
}

fn stream_harness(options: HarnessOptions) -> StreamHarness {
    let android = options.android;
    let prefer_mjpeg = options.prefer_mjpeg;
    let expires_at = options.expires_at;
    let h = Harness::new(options);
    let setup = TargetSetup {
        android,
        prefer_mjpeg,
        expires_at,
        host_id: "local".to_string(),
        device_id: if android { "emulator-5554".to_string() } else { "ABCD-1234".to_string() },
        grants: None,
    };
    let client = new_client(&h, &setup);
    StreamHarness {
        client,
        clock: h.clock.clone(),
        sockets: h.sockets.clone(),
        fetches: h.fetches.clone(),
        log: h.log.clone(),
        presented: h.presented.clone(),
        handlers: h.handlers.clone(),
        decoders: h.decoders.clone(),
        supported: h.supported.clone(),
        present_result: h.present_result.clone(),
        bitmap_callbacks: h.bitmap_callbacks.clone(),
    }
}

fn decode_packet(send: &SocketSend) -> (u8, Value) {
    match send {
        SocketSend::Binary(bytes) => {
            let tag = bytes.first().copied().unwrap_or(0);
            let body = serde_json::from_slice(&bytes[1..]).expect("packet json");
            (tag, body)
        }
        SocketSend::Text(text) => (0, serde_json::from_str(text).expect("text json")),
    }
}

fn dynamic_packet(tag: u8, body: &Value) -> Vec<u8> {
    tagged_json(tag, body)
}

fn screen_config_packet(body: &Value) -> Vec<u8> {
    let mut packet = vec![0x82];
    packet.extend_from_slice(&serde_json::to_vec(body).expect("json"));
    packet
}

fn sent_json(sent: &[SocketSend]) -> Vec<Value> {
    sent.iter()
        .filter_map(|item| match item {
            SocketSend::Text(text) => serde_json::from_str(text).ok(),
            SocketSend::Binary(_) => None,
        })
        .collect()
}

fn binary_packets(sent: &[SocketSend]) -> Vec<(u8, Value)> {
    sent.iter().filter(|item| matches!(item, SocketSend::Binary(_))).map(decode_packet).collect()
}

/// ts: AvccDemuxer reassembles envelopes split across reads and skips unknown tags
#[test]
fn avcc_demuxer_reassembles_envelopes_and_skips_unknown_tags() {
    let mut demuxer = AvccDemuxer::default();
    let bytes = [envelope(1, &[1, 0x64, 0x00, 0x1f]), envelope(9, &[7, 7]), envelope(2, &[5, 6, 7])].concat();
    assert!(demuxer.push(&bytes[..6]).is_empty());
    assert_eq!(
        demuxer.push(&bytes[6..]),
        [
            AvccChunk { kind: AvccChunkKind::Description, payload: vec![1, 0x64, 0x00, 0x1f] },
            AvccChunk { kind: AvccChunkKind::Keyframe, payload: vec![5, 6, 7] },
        ]
    );
}

/// ts: AvccDemuxer grows past its initial buffer
#[test]
fn avcc_demuxer_grows_past_initial_buffer() {
    let chunks = AvccDemuxer::default().push(&envelope(3, &vec![3; 200_000]));
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].kind, AvccChunkKind::Delta);
    assert_eq!(chunks[0].payload.len(), 200_000);
}

/// ts: avcCodecString reads profile, constraints, and level
#[test]
fn avc_codec_string_reads_profile_constraints_level() {
    assert_eq!(avc_codec_string(&[1, 0x64, 0x00, 0x1f]), "avc1.64001f");
    assert_eq!(avc_codec_string(&[1, 0x42]), "avc1.42E01E");
}

/// ts: hidUsageForCode maps letters, digits, and named keys
#[test]
fn hid_usage_for_code_maps_letters_digits_and_named_keys() {
    for (code, usage) in [
        ("KeyA", Some(0x04)),
        ("KeyZ", Some(0x1d)),
        ("Digit1", Some(0x1e)),
        ("Digit0", Some(0x27)),
        ("Enter", Some(0x28)),
        ("ArrowUp", Some(0x52)),
        ("MetaRight", Some(0xe7)),
        ("F13", None),
    ] {
        assert_eq!(hid_usage_for_code(code), usage, "{code}");
    }
}

/// ts: deviceHubUrl carries the grant token and host for http and ws
#[test]
fn device_hub_url_carries_grant_token_and_host() {
    let grant = DeviceStreamGrant { origin: "http://127.0.0.1:4100".into(), token: "tok".into(), expires_at: 60_000 };
    assert_eq!(
        device_hub_url(&grant, "/vendor/serve-sim/helper/ABCD-1234/stream.mjpeg", "local", false),
        "http://127.0.0.1:4100/vendor/serve-sim/helper/ABCD-1234/stream.mjpeg?t=tok&host=local"
    );
    assert_eq!(
        device_hub_url(&grant, "/vendor/serve-sim/helper/ws?device=ABCD-1234", "ssh-1", true),
        "ws://127.0.0.1:4100/vendor/serve-sim/helper/ws?device=ABCD-1234&t=tok&host=ssh-1"
    );
}

/// ts: input socket primes the helper, disables the hardware keyboard, and sends tagged input
#[test]
fn input_socket_primes_helper_disables_keyboard_and_sends_input() {
    let h = stream_harness(HarnessOptions::default());
    h.client.start();
    assert!(
        h.fetches.borrow()[0].ends_with("helper/ABCD-1234/stream.mjpeg?t=tok&host=local"),
        "{:?}",
        h.fetches.borrow()
    );
    assert_eq!(h.sockets.borrow().len(), 1);
    let socket = h.sockets.borrow()[0].clone();
    assert_eq!(socket.url(), "ws://127.0.0.1:4100/vendor/serve-sim/helper/ws?device=ABCD-1234&t=tok&host=local");
    socket.open();
    assert_eq!(
        decode_packet(&socket.sent()[0]),
        (aiden_devices::client::IOS_MSG_HARDWARE_KEYBOARD, json!({ "enabled": false }))
    );
    assert!(h.log.borrow().iter().any(|entry| entry == "input:true"));
    h.client.send_touch("begin", 0.25, 0.5);
    h.client.press_button("appSwitcher");
    h.client.press_button("lock");
    h.client.rotate();
    h.client.send_key("KeyB", "down", None);
    h.client.send_key("F13", "down", None);
    let packets: Vec<(u8, Value)> = socket.sent()[1..].iter().map(decode_packet).collect();
    assert_eq!(
        packets,
        vec![
            (aiden_devices::client::IOS_MSG_TOUCH, json!({ "type": "begin", "x": 0.25, "y": 0.5 })),
            (aiden_devices::client::IOS_MSG_BUTTON, json!({ "button": "app_switcher" })),
            (aiden_devices::client::IOS_MSG_BUTTON, json!({ "button": "lock" })),
            (aiden_devices::client::IOS_MSG_ORIENTATION, json!({ "orientation": "landscape_left" })),
            (aiden_devices::client::IOS_MSG_KEY, json!({ "type": "down", "usage": 0x05 })),
        ]
    );
    h.client.stop();
}

/// ts: screen config remaps touches from a rotated device into raw portrait space
#[test]
fn screen_config_remaps_touches_from_rotated_device() {
    let h = stream_harness(HarnessOptions::default());
    h.client.start();
    let socket = h.sockets.borrow()[0].clone();
    socket.open();
    let message = screen_config_packet(&json!({ "width": 390, "height": 844, "orientation": "landscape_left" }));
    socket.message(aiden_devices::client::SocketMessage::Binary(message));
    assert!(h.log.borrow().iter().any(|entry| entry == "screen:390x844:landscape_left"));
    h.client.send_touch("move", 0.2, 0.3);
    let sent = socket.sent();
    let (_, touch) = decode_packet(sent.last().expect("sent"));
    assert_eq!(touch["type"], "move");
    assert!((touch["x"].as_f64().expect("x") - 0.3).abs() < 1e-9);
    assert!((touch["y"].as_f64().expect("y") - 0.8).abs() < 1e-9);
    h.client.rotate();
    let sent = socket.sent();
    let (_, body) = decode_packet(sent.last().expect("sent"));
    assert_eq!(body, json!({ "orientation": "portrait_upside_down" }));
    h.client.stop();
}

/// ts: a closed input socket retries after the delay, and late closes from discarded sockets are ignored
#[test]
fn closed_input_socket_retries_and_late_closes_ignored() {
    let h = stream_harness(HarnessOptions::default());
    h.client.start();
    let first = h.sockets.borrow()[0].clone();
    first.open();
    first.drop_socket(1001, "going away");
    assert!(h.log.borrow().iter().any(|entry| entry == "input:false"));
    h.clock.advance(1000.0);
    assert_eq!(h.sockets.borrow().len(), 2);
    let input_events = h.log.borrow().iter().filter(|entry| entry.starts_with("input:")).count();
    first.drop_socket(1001, "");
    assert_eq!(h.log.borrow().iter().filter(|entry| entry.starts_with("input:")).count(), input_events);
    h.client.stop();
}

/// ts: a stopped client never reconnects
#[test]
fn stopped_client_never_reconnects() {
    let h = stream_harness(HarnessOptions::default());
    h.client.start();
    let socket = h.sockets.borrow()[0].clone();
    socket.open();
    h.client.stop();
    assert!(socket.closed());
    socket.drop_socket(1006, "");
    h.clock.advance(5000.0);
    assert_eq!(h.sockets.borrow().len(), 1);
    assert!(!h.log.borrow().iter().any(|entry| entry == "unauthorized"));
}

/// ts: a policy close reports unauthorized once and stops
#[test]
fn policy_close_reports_unauthorized_once_and_stops() {
    let h = stream_harness(HarnessOptions::default());
    h.client.start();
    h.sockets.borrow()[0].drop_socket(4401, "grant expired");
    assert_eq!(h.log.borrow().iter().filter(|entry| *entry == "unauthorized").count(), 1);
    h.clock.advance(3000.0);
    assert_eq!(h.sockets.borrow().len(), 1);
}

/// ts: an iOS input socket closed with 1006 retries while the grant is live and renews it once expired
#[test]
fn ios_socket_1006_retries_live_and_renews_once_expired() {
    let h = stream_harness(HarnessOptions::default());
    h.client.start();
    for index in 0..5 {
        h.sockets.borrow()[index].drop_socket(1006, "");
        h.clock.advance(1000.0);
    }
    assert_eq!(h.sockets.borrow().len(), 6);
    assert!(!h.log.borrow().iter().any(|entry| entry == "unauthorized"));
    h.client.stop();
    let expiring = stream_harness(HarnessOptions { expires_at: 3000, ..HarnessOptions::default() });
    expiring.client.start();
    expiring.sockets.borrow()[0].drop_socket(1006, "");
    assert_eq!(expiring.log.borrow().iter().filter(|entry| *entry == "unauthorized").count(), 1);
    expiring.clock.advance(3000.0);
    assert_eq!(expiring.sockets.borrow().len(), 1);
}

/// ts: a hung prime request is aborted after its timeout and the socket still connects
#[test]
fn hung_prime_request_aborted_after_timeout_and_socket_connects() {
    let h = stream_harness(HarnessOptions::default());
    let aborted = Rc::new(Cell::new(false));
    let aborted_clone = aborted.clone();
    h.handlers.borrow_mut().mjpeg = Some(Box::new(move |_url, signal, callback| {
        let slot: Rc<RefCell<Option<Box<dyn FnOnce(Result<StreamResponse, String>)>>>> =
            Rc::new(RefCell::new(Some(callback)));
        let flag = aborted_clone.clone();
        signal.on_abort(move || {
            flag.set(true);
            if let Some(callback) = slot.borrow_mut().take() {
                callback(Err("aborted".to_string()));
            }
        });
    }));
    h.client.start();
    assert_eq!(h.sockets.borrow().len(), 0);
    h.clock.advance(2000.0);
    assert!(aborted.get());
    assert_eq!(h.sockets.borrow().len(), 1);
    h.client.stop();
}

/// ts: without WebCodecs the client falls back to MJPEG and waits for image dimensions
#[test]
fn without_webcodecs_falls_back_to_mjpeg_and_waits_for_dimensions() {
    let h = stream_harness(HarnessOptions::default());
    h.client.start();
    let fallback = h.log.borrow().iter().find(|entry| entry.starts_with("mjpeg:")).cloned();
    assert_eq!(
        fallback.as_deref(),
        Some("mjpeg:http://127.0.0.1:4100/vendor/serve-sim/helper/ABCD-1234/stream.mjpeg?t=tok&host=local")
    );
    let image = FakeImage::new();
    h.client.set_mjpeg_image(Some(Rc::new(image.clone()) as Rc<dyn MjpegImage>));
    assert!(image.src().ends_with("stream.mjpeg?t=tok&host=local"));
    assert!(!h.log.borrow().iter().any(|entry| entry == "status:streaming"));
    h.clock.advance(250.0);
    assert!(!h.log.borrow().iter().any(|entry| entry == "status:streaming"));
    image.set_natural_size(390, 844);
    h.clock.advance(250.0);
    assert!(h.log.borrow().iter().any(|entry| entry == "status:streaming"));
    h.client.stop();
    assert_eq!(image.src(), "");
}

/// ts: an MJPEG image error fails the stream
#[test]
fn mjpeg_image_error_fails_stream() {
    let h = stream_harness(HarnessOptions::default());
    h.client.start();
    let image = FakeImage::new();
    h.client.set_mjpeg_image(Some(Rc::new(image.clone()) as Rc<dyn MjpegImage>));
    image.emit(MjpegImageEvent::Error);
    assert!(
        h.log
            .borrow()
            .iter()
            .any(|entry| entry == "status:error:Could not receive the simulator stream. Reconnect to try again.")
    );
    assert_eq!(image.src(), "");
}

/// ts: no frame within the first-frame timeout fails the stream
#[test]
fn no_frame_within_first_frame_timeout_fails() {
    let h = stream_harness(HarnessOptions { prefer_mjpeg: true, ..HarnessOptions::default() });
    h.client.start();
    h.clock.advance(15_000.0);
    assert!(
        h.log
            .borrow()
            .iter()
            .any(|entry| entry == "status:error:No video received from the simulator. Reconnect to try again.")
    );
}

/// ts: an unsupported H.264 profile falls back to MJPEG
#[test]
fn unsupported_h264_profile_falls_back_to_mjpeg() {
    let h = stream_harness(HarnessOptions { webcodecs: true, ..HarnessOptions::default() });
    h.supported.set(false);
    let body = StreamBody::new();
    let body_clone = body.clone();
    h.handlers.borrow_mut().avcc = Some(Box::new(move |_url, _signal, callback| {
        callback(Ok(StreamResponse { status: 200, body: Some(Box::new(body_clone.clone())) }));
    }));
    h.client.start();
    body.push(envelope(1, &[1, 0x64, 0x00, 0x33]));
    assert!(h.log.borrow().iter().any(|entry| entry.starts_with("mjpeg:")));
    h.client.stop();
}

/// ts: keyframes gate decoding and decoded frames are painted and released
#[test]
fn keyframes_gate_decoding_and_frames_painted_released() {
    let h = stream_harness(HarnessOptions { webcodecs: true, ..HarnessOptions::default() });
    let body = StreamBody::new();
    let body_clone = body.clone();
    h.handlers.borrow_mut().avcc = Some(Box::new(move |_url, _signal, callback| {
        callback(Ok(StreamResponse { status: 200, body: Some(Box::new(body_clone.clone())) }));
    }));
    h.client.start();
    body.push(envelope(3, &[9]));
    body.push(envelope(1, &[1, 0x42, 0xe0, 0x1e]));
    body.push(envelope(3, &[9]));
    body.push(envelope(2, &[8]));
    body.push(envelope(3, &[7]));
    let decoder = h.decoders.borrow()[0].clone();
    let kinds: Vec<EncodedChunkType> = decoder.decoded().iter().map(|chunk| chunk.kind).collect();
    assert_eq!(kinds, vec![EncodedChunkType::Key, EncodedChunkType::Delta]);
    let frame = CanvasImage::new(390, 844);
    decoder.output(frame.clone());
    assert_eq!(*h.presented.borrow(), vec![(390, 844)]);
    assert!(frame.is_closed());
    assert!(h.log.borrow().iter().any(|entry| entry == "status:streaming"));
    h.client.stop();
}

/// ts: a sink that cannot present fails the stream and still releases the frame
#[test]
fn sink_cannot_present_fails_and_releases_frame() {
    let h = stream_harness(HarnessOptions { webcodecs: true, ..HarnessOptions::default() });
    h.present_result.set(false);
    let body = StreamBody::new();
    let body_clone = body.clone();
    h.handlers.borrow_mut().avcc = Some(Box::new(move |_url, _signal, callback| {
        callback(Ok(StreamResponse { status: 200, body: Some(Box::new(body_clone.clone())) }));
    }));
    h.client.start();
    body.push(envelope(1, &[1, 0x42, 0xe0, 0x1e]));
    let frame = CanvasImage::new(10, 10);
    h.decoders.borrow()[0].output(frame.clone());
    assert!(frame.is_closed());
    assert!(
        h.log
            .borrow()
            .iter()
            .any(|entry| entry == "status:error:Could not display the simulator stream. Reconnect to try again.")
    );
}

/// ts: a 401 from the video stream reports unauthorized, but a stale one after stop does not
#[test]
fn video_401_reports_unauthorized_but_stale_after_stop_does_not() {
    let h = stream_harness(HarnessOptions { webcodecs: true, ..HarnessOptions::default() });
    h.handlers.borrow_mut().avcc =
        Some(Box::new(|_url, _signal, callback| callback(Ok(StreamResponse { status: 401, body: None }))));
    h.client.start();
    assert_eq!(h.log.borrow().iter().filter(|entry| *entry == "unauthorized").count(), 1);

    let stale = stream_harness(HarnessOptions { webcodecs: true, ..HarnessOptions::default() });
    let pending: Rc<RefCell<Option<Box<dyn FnOnce(Result<StreamResponse, String>)>>>> = Rc::new(RefCell::new(None));
    let pending_clone = pending.clone();
    stale.handlers.borrow_mut().avcc = Some(Box::new(move |_url, _signal, callback| {
        *pending_clone.borrow_mut() = Some(callback);
    }));
    stale.client.start();
    stale.client.stop();
    if let Some(callback) = pending.borrow_mut().take() {
        callback(Ok(StreamResponse { status: 401, body: None }));
    }
    assert!(!stale.log.borrow().iter().any(|entry| entry == "unauthorized"));
}

/// ts: a JPEG seed that resolves after stop is released without painting
#[test]
fn jpeg_seed_after_stop_released_without_painting() {
    let h = stream_harness(HarnessOptions { webcodecs: true, ..HarnessOptions::default() });
    let body = StreamBody::new();
    let body_clone = body.clone();
    h.handlers.borrow_mut().avcc = Some(Box::new(move |_url, _signal, callback| {
        callback(Ok(StreamResponse { status: 200, body: Some(Box::new(body_clone.clone())) }));
    }));
    h.client.start();
    body.push(envelope(4, &[0xff, 0xd8]));
    assert_eq!(h.bitmap_callbacks.borrow().len(), 1);
    h.client.stop();
    let bitmap = CanvasImage::new(1, 1);
    let callback = h.bitmap_callbacks.borrow_mut().pop().expect("bitmap callback");
    callback(Ok(bitmap.clone()));
    assert!(bitmap.is_closed());
    assert!(h.presented.borrow().is_empty());
}

/// ts: a stalled AVCC body fails after the read timeout
#[test]
fn stalled_avcc_body_fails_after_read_timeout() {
    let h = stream_harness(HarnessOptions { webcodecs: true, ..HarnessOptions::default() });
    let body = StreamBody::new();
    let body_clone = body.clone();
    h.handlers.borrow_mut().avcc = Some(Box::new(move |_url, _signal, callback| {
        callback(Ok(StreamResponse { status: 200, body: Some(Box::new(body_clone.clone())) }));
    }));
    h.client.start();
    body.push(envelope(1, &[1, 0x42, 0xe0, 0x1e]));
    let decoder = h.decoders.borrow()[0].clone();
    decoder.output(CanvasImage::new(10, 10));
    assert!(h.log.borrow().iter().any(|entry| entry == "status:streaming"));
    h.clock.advance(15_000.0);
    assert!(
        h.log
            .borrow()
            .iter()
            .any(|entry| entry == "status:error:The simulator stream stopped receiving video. Reconnect to try again.")
    );
}

/// ts: an ended AVCC body retries after the delay
#[test]
fn ended_avcc_body_retries_after_delay() {
    let h = stream_harness(HarnessOptions { webcodecs: true, ..HarnessOptions::default() });
    let bodies = [StreamBody::new(), StreamBody::new()];
    let calls = Rc::new(Cell::new(0usize));
    let calls_clone = calls.clone();
    let bodies_for_handler = bodies.clone();
    h.handlers.borrow_mut().avcc = Some(Box::new(move |_url, _signal, callback| {
        let index = calls_clone.get();
        calls_clone.set(index + 1);
        callback(Ok(StreamResponse { status: 200, body: Some(Box::new(bodies_for_handler[index.min(1)].clone())) }));
    }));
    h.client.start();
    bodies[0].end();
    assert_eq!(calls.get(), 1);
    h.clock.advance(1000.0);
    assert_eq!(calls.get(), 2);
    h.client.stop();
}

/// ts: an iPhone Duo queues hinge commands and rotation, acknowledged by reply and by screen config
#[test]
fn iphone_duo_queues_hinge_commands_and_rotation() {
    let h = stream_harness(HarnessOptions::default());
    h.client.start();
    let socket = h.sockets.borrow()[0].clone();
    socket.open();
    let sent_after = |index: usize| -> Vec<(u8, Value)> { binary_packets(&socket.sent()[index..]) };
    h.client.control_duo(aiden_devices::client::DuoCommand::Pose(DuoPose::Book));
    assert_eq!(socket.sent().len(), 1);
    let duo = json!({
        "width": 460, "height": 1000, "orientation": "portrait", "supportsHingeAngle": true
    });
    socket.message(aiden_devices::client::SocketMessage::Binary(screen_config_packet(
        &json!({ "width": 460, "height": 1000, "orientation": "portrait", "supportsHingeAngle": true, "hingeAngle": 180, "hingePose": "open", "screenId": 1 }),
    )));
    socket.message(aiden_devices::client::SocketMessage::Binary(screen_config_packet(
        &json!({ "width": 460, "height": 1000, "orientation": "portrait", "supportsHingeAngle": true, "hingeAngle": 999, "hingePose": "wobbly" }),
    )));
    let _ = &duo;
    h.client.control_duo(aiden_devices::client::DuoCommand::Pose(DuoPose::Book));
    h.client.control_duo(aiden_devices::client::DuoCommand::Angle(120.0));
    assert_eq!(
        sent_after(1),
        vec![(
            aiden_devices::client::IOS_MSG_DUO_CONTROL,
            json!({ "requestId": 1, "command": { "control": "pose", "value": "book" } })
        )]
    );
    socket.message(aiden_devices::client::SocketMessage::Binary(dynamic_packet(
        aiden_devices::client::IOS_TAG_CONTROL_REPLY,
        &json!({ "requestId": 1, "ok": true }),
    )));
    assert_eq!(
        sent_after(2),
        vec![(
            aiden_devices::client::IOS_MSG_DUO_CONTROL,
            json!({ "requestId": 2, "command": { "control": "angle", "value": 120.0 } })
        )]
    );
    socket.message(aiden_devices::client::SocketMessage::Binary(dynamic_packet(
        aiden_devices::client::IOS_TAG_CONTROL_REPLY,
        &json!({ "requestId": 2, "ok": false, "error": "native refused" }),
    )));
    assert_eq!(h.log.borrow().last().map(String::as_str), Some("duo:false:native refused"));
    h.client.rotate();
    h.client.rotate();
    assert_eq!(
        sent_after(3),
        vec![(aiden_devices::client::IOS_MSG_ORIENTATION, json!({ "orientation": "landscape_left" }))]
    );
    socket.message(aiden_devices::client::SocketMessage::Binary(screen_config_packet(
        &json!({ "width": 460, "height": 1000, "orientation": "landscape_left", "supportsHingeAngle": true }),
    )));
    assert_eq!(
        sent_after(4),
        vec![(aiden_devices::client::IOS_MSG_ORIENTATION, json!({ "orientation": "portrait_upside_down" }))]
    );
    socket.drop_socket(1011, "helper restarted");
    let log = h.log.borrow();
    let tail: Vec<&str> = log.iter().rev().take(2).rev().map(String::as_str).collect();
    assert_eq!(tail, vec!["duo:false:", "input:false"]);
    drop(log);
    h.client.stop();
}

/// ts: an unanswered Duo command times out and reports that its position is unknown
#[test]
fn unanswered_duo_command_times_out() {
    let h = stream_harness(HarnessOptions::default());
    h.client.start();
    let socket = h.sockets.borrow()[0].clone();
    socket.open();
    socket.message(aiden_devices::client::SocketMessage::Binary(screen_config_packet(
        &json!({ "width": 460, "height": 1000, "orientation": "portrait", "supportsHingeAngle": true }),
    )));
    h.client.control_duo(aiden_devices::client::DuoCommand::Pose(DuoPose::Tent));
    assert_eq!(h.log.borrow().last().map(String::as_str), Some("duo:true:"));
    h.clock.advance(5000.0);
    assert!(
        h.log.borrow().last().is_some_and(|line| line.starts_with("duo:false:Device control timed out")),
        "{:?}",
        h.log.borrow()
    );
    h.client.stop();
}

/// ts: two-finger input is one multi-touch packet, remapped like single touches on a rotated device
#[test]
fn two_finger_input_is_one_packet_remapped_like_single_touches() {
    let h = stream_harness(HarnessOptions::default());
    h.client.start();
    let socket = h.sockets.borrow()[0].clone();
    socket.open();
    h.client.send_multi_touch("begin", (0.25, 0.5), (0.75, 0.5));
    let sent = socket.sent();
    assert_eq!(
        decode_packet(sent.last().expect("sent")),
        (
            aiden_devices::client::IOS_MSG_MULTI_TOUCH,
            json!({ "type": "begin", "x1": 0.25, "y1": 0.5, "x2": 0.75, "y2": 0.5 })
        )
    );
    socket.message(aiden_devices::client::SocketMessage::Binary(screen_config_packet(
        &json!({ "width": 390, "height": 844, "orientation": "landscape_right" }),
    )));
    h.client.send_multi_touch("move", (0.2, 0.3), (0.8, 0.7));
    h.client.send_touch("move", 0.2, 0.3);
    h.client.send_touch("move", 0.8, 0.7);
    let sent = socket.sent();
    let decoded: Vec<(u8, Value)> = sent[sent.len() - 3..].iter().map(decode_packet).collect();
    assert_eq!(decoded[0].0, aiden_devices::client::IOS_MSG_MULTI_TOUCH);
    assert!((decoded[0].1["x1"].as_f64().expect("x1") - decoded[1].1["x"].as_f64().expect("x")).abs() < 1e-9);
    assert!((decoded[0].1["y1"].as_f64().expect("y1") - decoded[1].1["y"].as_f64().expect("y")).abs() < 1e-9);
    assert!((decoded[0].1["x2"].as_f64().expect("x2") - decoded[2].1["x"].as_f64().expect("x")).abs() < 1e-9);
    assert!((decoded[0].1["y2"].as_f64().expect("y2") - decoded[2].1["y"].as_f64().expect("y")).abs() < 1e-9);
    assert!((decoded[0].1["x1"].as_f64().expect("x1") - 0.7).abs() < 1e-9);
    assert!((decoded[0].1["y1"].as_f64().expect("y1") - 0.2).abs() < 1e-9);
    h.client.stop();
}

/// ts: SEMU packets split into metadata and Annex-B, and unframed payloads pass through
#[test]
fn semu_packets_split_into_metadata_and_annex_b() {
    let framed = semu(&DELTA_UNIT, false, 33_333);
    assert_eq!(
        parse_semu_packet(&framed),
        SemuPacket { data: &DELTA_UNIT, is_key: Some(false), timestamp: Some(33_333) }
    );
    let key_bytes = semu(&KEY_UNIT, true, 0);
    let key = parse_semu_packet(&key_bytes);
    assert_eq!(key.is_key, Some(true));
    let mut version_two = semu(&DELTA_UNIT, true, 1);
    version_two[4] = 2;
    assert_eq!(parse_semu_packet(&version_two), SemuPacket { data: &version_two, is_key: None, timestamp: None });
    assert_eq!(parse_semu_packet(&KEY_UNIT).is_key, None);
}

/// ts: an access unit scan finds the IDR flag and the SPS that names the codec
#[test]
fn access_unit_scan_finds_idr_and_sps() {
    let scanned = scan_access_unit(&KEY_UNIT);
    assert!(scanned.is_key);
    assert_eq!(avc_codec_string(scanned.sps.expect("sps")), "avc1.640028");
    let delta = scan_access_unit(&DELTA_UNIT);
    assert!(!delta.is_key && delta.sps.is_none());
}

/// ts: Android keys: printable characters are text, editing keys are keycodes, Escape is Back
#[test]
fn android_keys_are_text_keycodes_or_back() {
    let detail = |key: &str| DeviceKeyDetail::new(key);
    let cases = [
        ("a", json!({ "type": "text", "text": "a" })),
        ("Ä", json!({ "type": "text", "text": "Ä" })),
        (" ", json!({ "type": "text", "text": " " })),
        ("Enter", json!({ "type": "key", "keycode": 66 })),
        ("Backspace", json!({ "type": "key", "keycode": 67 })),
        ("Delete", json!({ "type": "key", "keycode": 112 })),
        ("ArrowLeft", json!({ "type": "key", "keycode": 21 })),
        ("Tab", json!({ "type": "key", "keycode": 61 })),
        ("Home", json!({ "type": "key", "keycode": 122 })),
        ("PageDown", json!({ "type": "key", "keycode": 93 })),
        ("Escape", json!({ "type": "back" })),
    ];
    for (key, expected) in cases {
        let message = android_key_message_for(&detail(key), "down").expect(key);
        assert_eq!(serde_json::from_str::<Value>(&message).expect("json"), expected, "{key}");
    }
    assert_eq!(android_key_message_for(&DeviceKeyDetail::new("c").meta(), "down"), None);
    assert_eq!(android_key_message_for(&DeviceKeyDetail::new("c").ctrl(), "down"), None);
    assert_eq!(android_key_message_for(&detail("Shift"), "down"), None);
    assert_eq!(android_key_message_for(&detail("a"), "up"), None);
}

/// ts: an Android stream is one serve-emu socket: video configures from the SPS and decodes with its pts
#[test]
fn android_stream_is_one_socket_configures_from_sps() {
    let h = stream_harness(HarnessOptions { webcodecs: true, android: true, ..HarnessOptions::default() });
    h.client.start();
    assert!(h.fetches.borrow().is_empty());
    assert_eq!(h.sockets.borrow().len(), 1);
    let socket = h.sockets.borrow()[0].clone();
    assert_eq!(
        socket.url(),
        "ws://127.0.0.1:4100/vendor/serve-emu/ws?device=emulator-5554&frame-meta=1&t=tok&host=local"
    );
    socket.open();
    assert!(h.log.borrow().iter().any(|entry| entry == "input:true"));
    socket.message(aiden_devices::client::SocketMessage::Binary(semu(&DELTA_UNIT, false, 1)));
    assert_eq!(sent_json(&socket.sent()), vec![json!({ "type": "reset-video", "ack": false })]);
    socket.message(aiden_devices::client::SocketMessage::Binary(semu(&KEY_UNIT, true, 0)));
    let decoder = h.decoders.borrow()[0].clone();
    assert_eq!(decoder.configs()[0].codec, "avc1.640028");
    assert_eq!(sent_json(&socket.sent()).len(), 2);
    socket.message(aiden_devices::client::SocketMessage::Binary(semu(&KEY_UNIT, true, 100)));
    socket.message(aiden_devices::client::SocketMessage::Binary(semu(&DELTA_UNIT, false, 16_767)));
    let decoded: Vec<(EncodedChunkType, u64)> =
        decoder.decoded().iter().map(|chunk| (chunk.kind, chunk.timestamp)).collect();
    assert_eq!(decoded, vec![(EncodedChunkType::Key, 100), (EncodedChunkType::Delta, 16_767)]);
    decoder.output(CanvasImage::new(1080, 2424));
    assert!(h.log.borrow().iter().any(|entry| entry == "screen:1080x2424:portrait"));
    assert!(h.log.borrow().iter().any(|entry| entry == "status:streaming"));
    h.client.stop();
    assert!(socket.closed());
}

/// ts: an Android pinch is two serve-emu touches with separate pointers; the second lands last and lifts first
#[test]
fn android_pinch_is_two_touches_with_separate_pointers() {
    let h = stream_harness(HarnessOptions { webcodecs: true, android: true, ..HarnessOptions::default() });
    h.client.start();
    let socket = h.sockets.borrow()[0].clone();
    socket.open();
    h.client.send_multi_touch("begin", (0.4, 0.5), (0.6, 0.5));
    h.client.send_multi_touch("move", (0.3, 0.5), (1.2, 0.5));
    h.client.send_multi_touch("end", (0.3, 0.5), (0.9, 0.5));
    let touches: Vec<String> = sent_json(&socket.sent())
        .into_iter()
        .filter(|message| message["type"] == "touch")
        .map(|message| {
            format!(
                "{}:{}@{}",
                message["action"].as_str().unwrap_or(""),
                message["pointerId"],
                message["x"].as_f64().unwrap_or(0.0)
            )
        })
        .collect();
    assert_eq!(touches, vec!["down:0@0.4", "down:1@0.6", "move:0@0.3", "move:1@1", "up:1@0.9", "up:0@0.3"]);
    h.client.stop();
}

/// ts: an encoder restart keeps the stream, rebuilds the decoder, and reports the new size
#[test]
fn encoder_restart_keeps_stream_rebuilds_decoder_reports_size() {
    let h = stream_harness(HarnessOptions { webcodecs: true, android: true, ..HarnessOptions::default() });
    h.client.start();
    let socket = h.sockets.borrow()[0].clone();
    socket.open();
    socket.message(aiden_devices::client::SocketMessage::Binary(semu(&KEY_UNIT, true, 0)));
    h.decoders.borrow()[0].output(CanvasImage::new(1080, 2424));
    h.log.borrow_mut().clear();
    socket.message(aiden_devices::client::SocketMessage::Text(
        json!({ "type": "video-session", "width": 2208, "height": 1840 }).to_string(),
    ));
    assert_eq!(h.decoders.borrow()[0].state(), "closed");
    assert_eq!(*h.log.borrow(), vec!["status:connecting".to_string()]);
    let requests = sent_json(&socket.sent());
    assert_eq!(requests.last(), Some(&json!({ "type": "reset-video", "ack": false })));
    assert!(!socket.closed());
    socket.message(aiden_devices::client::SocketMessage::Binary(semu(&KEY_UNIT, true, 5)));
    socket.message(aiden_devices::client::SocketMessage::Binary(semu(&KEY_UNIT, true, 6)));
    let rebuilt = h.decoders.borrow()[1].clone();
    rebuilt.output(CanvasImage::new(2208, 1840));
    assert!(h.log.borrow().iter().any(|entry| entry == "screen:2208x1840:landscape_left"));
    assert!(h.log.borrow().iter().any(|entry| entry == "status:streaming"));
    h.client.stop();
}

/// ts: Android touches, keys, and hardware buttons are JSON gestures on the same socket
#[test]
fn android_touches_keys_buttons_are_json_gestures() {
    let h = stream_harness(HarnessOptions { webcodecs: true, android: true, ..HarnessOptions::default() });
    h.client.start();
    let socket = h.sockets.borrow()[0].clone();
    socket.open();
    h.client.send_touch("begin", 0.25, 0.5);
    h.client.send_touch("move", 0.3, 0.5);
    h.client.send_touch("end", 0.3, 0.6);
    h.client.send_key("KeyA", "down", Some(DeviceKeyDetail::new("a")));
    h.client.send_key("KeyA", "up", Some(DeviceKeyDetail::new("a")));
    h.client.send_key("Escape", "down", Some(DeviceKeyDetail::new("Escape")));
    h.client.send_key("KeyB", "down", None);
    for button in ["home", "back", "recents", "power", "lock", "appSwitcher"] {
        h.client.press_button(button);
    }
    h.client.rotate();
    h.client.set_orientation(aiden_devices::shared::DeviceOrientationValue::LandscapeLeft);
    assert_eq!(
        sent_json(&socket.sent()),
        vec![
            json!({ "type": "touch", "action": "down", "x": 0.25, "y": 0.5 }),
            json!({ "type": "touch", "action": "move", "x": 0.3, "y": 0.5 }),
            json!({ "type": "touch", "action": "up", "x": 0.3, "y": 0.6 }),
            json!({ "type": "text", "text": "a" }),
            json!({ "type": "back" }),
            json!({ "type": "home" }),
            json!({ "type": "back" }),
            json!({ "type": "recents" }),
            json!({ "type": "power" }),
            json!({ "type": "power" }),
            json!({ "type": "recents" }),
        ]
    );
    assert_eq!(socket.sent().iter().filter(|item| matches!(item, SocketSend::Binary(_))).count(), 0);
    h.client.stop();
}

/// ts: an Android socket retries after a drop, renews an expired grant, and fails without WebCodecs
#[test]
fn android_socket_retries_renews_expired_and_fails_without_webcodecs() {
    let h = stream_harness(HarnessOptions { webcodecs: true, android: true, ..HarnessOptions::default() });
    h.client.start();
    h.sockets.borrow()[0].open();
    h.sockets.borrow()[0].drop_socket(1011, "device restarting");
    assert!(h.log.borrow().iter().any(|entry| entry == "status:connecting:device restarting"));
    h.clock.advance(1000.0);
    assert_eq!(h.sockets.borrow().len(), 2);
    h.sockets.borrow()[1].drop_socket(1006, "");
    assert!(!h.log.borrow().iter().any(|entry| entry == "unauthorized"));
    h.clock.advance(1000.0);
    assert_eq!(h.sockets.borrow().len(), 3);
    h.client.stop();

    let expiring = stream_harness(HarnessOptions {
        webcodecs: true,
        android: true,
        expires_at: 3000,
        ..HarnessOptions::default()
    });
    expiring.client.start();
    expiring.sockets.borrow()[0].drop_socket(1006, "");
    assert!(expiring.log.borrow().iter().any(|entry| entry == "unauthorized"));
    assert_eq!(expiring.clock.pending(), 0);

    let without = stream_harness(HarnessOptions { android: true, ..HarnessOptions::default() });
    without.client.start();
    assert_eq!(without.sockets.borrow().len(), 0);
    assert!(
        without
            .log
            .borrow()
            .iter()
            .any(|line| line.starts_with("status:error:This Mac cannot decode the emulator stream"))
    );
}

/// ts: an undecodable Android profile stops with a reason instead of falling back to MJPEG
#[test]
fn undecodable_android_profile_stops_with_reason() {
    let h = stream_harness(HarnessOptions { webcodecs: true, android: true, ..HarnessOptions::default() });
    h.supported.set(false);
    h.client.start();
    let socket = h.sockets.borrow()[0].clone();
    socket.open();
    socket.message(aiden_devices::client::SocketMessage::Binary(semu(&KEY_UNIT, true, 0)));
    assert!(
        h.log
            .borrow()
            .iter()
            .any(|entry| entry == "status:error:This Mac cannot decode the emulator's avc1.640028 video.")
    );
    assert!(!h.log.borrow().iter().any(|line| line.starts_with("mjpeg:")));
}

// -- Testing sockets that re-dispatch onerror on close while CONNECTING -------------------

struct SpecSocketState {
    ready_state: Cell<i32>,
    sent: RefCell<Vec<SocketSend>>,
    closed: Cell<bool>,
    close_calls: Cell<usize>,
    on_open: RefCell<Option<OpenHandler>>,
    on_message: RefCell<Option<aiden_devices::client::MessageHandler>>,
    on_close: RefCell<Option<CloseHandler>>,
    on_error: RefCell<Option<ErrorHandler>>,
}

#[derive(Clone)]
struct SpecSocket {
    state: Rc<SpecSocketState>,
}
struct SpecSocketImpl {
    state: Rc<SpecSocketState>,
}
impl StreamSocket for SpecSocketImpl {
    fn ready_state(&self) -> i32 {
        self.state.ready_state.get()
    }
    fn set_binary_type_arraybuffer(&mut self) {}
    fn send(&mut self, data: SocketSend) {
        self.state.sent.borrow_mut().push(data);
    }
    fn close(&mut self) {
        self.state.close_calls.set(self.state.close_calls.get() + 1);
        if self.state.ready_state.get() == 0 {
            let handler = self.state.on_error.borrow().clone();
            if let Some(handler) = handler {
                handler();
            }
            self.state.ready_state.set(2);
            return;
        }
        self.state.closed.set(true);
        self.state.ready_state.set(3);
    }
    fn set_on_open(&mut self, handler: Option<OpenHandler>) {
        *self.state.on_open.borrow_mut() = handler;
    }
    fn set_on_message(&mut self, handler: Option<aiden_devices::client::MessageHandler>) {
        *self.state.on_message.borrow_mut() = handler;
    }
    fn set_on_close(&mut self, handler: Option<CloseHandler>) {
        *self.state.on_close.borrow_mut() = handler;
    }
    fn set_on_error(&mut self, handler: Option<ErrorHandler>) {
        *self.state.on_error.borrow_mut() = handler;
    }
}
impl SpecSocket {
    fn new(_url: &str) -> (Self, SocketHandle) {
        let state = Rc::new(SpecSocketState {
            ready_state: Cell::new(0),
            sent: RefCell::new(Vec::new()),
            closed: Cell::new(false),
            close_calls: Cell::new(0),
            on_open: RefCell::new(None),
            on_message: RefCell::new(None),
            on_close: RefCell::new(None),
            on_error: RefCell::new(None),
        });
        let handle: SocketHandle = Rc::new(RefCell::new(SpecSocketImpl { state: state.clone() }));
        (Self { state }, handle)
    }
    fn fire_error(&self) {
        let handler = self.state.on_error.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }
    fn drop_socket(&self, code: u16, reason: &str) {
        self.state.ready_state.set(3);
        let handler = self.state.on_close.borrow().clone();
        if let Some(handler) = handler {
            handler(code, reason.to_string());
        }
    }
    fn close_calls(&self) -> usize {
        self.state.close_calls.get()
    }
    fn on_error_handler(&self) -> Option<ErrorHandler> {
        self.state.on_error.borrow().clone()
    }
    fn replace_on_error(&self, handler: ErrorHandler) {
        *self.state.on_error.borrow_mut() = Some(handler);
    }
}

/// ts: socket errors during CONNECTING do not recurse when close() re-dispatches onerror, and stop() detaches onerror
#[test]
fn socket_errors_during_connecting_do_not_recurse() {
    for android in [false, true] {
        let spec_sockets: Rc<RefCell<Vec<SpecSocket>>> = Rc::new(RefCell::new(Vec::new()));
        let setup = TargetSetup {
            android,
            prefer_mjpeg: false,
            expires_at: 60_000,
            host_id: "local".to_string(),
            device_id: if android { "emulator-5554".to_string() } else { "ABCD-1234".to_string() },
            grants: None,
        };
        let harness = Harness::new(HarnessOptions { webcodecs: true, android, ..HarnessOptions::default() });
        let client = new_client(&harness, &setup);
        *harness.socket_factory.borrow_mut() = Some(Rc::new({
            let spec_sockets = spec_sockets.clone();
            move |url: String| {
                let (socket, handle) = SpecSocket::new(&url);
                spec_sockets.borrow_mut().push(socket);
                handle
            }
        }));
        client.start();
        assert_eq!(spec_sockets.borrow().len(), 1);
        let first = spec_sockets.borrow()[0].clone();
        first.fire_error();
        assert_eq!(first.close_calls(), 1);
        let log = harness.log.clone();
        assert_eq!(log.borrow().iter().filter(|entry| *entry == "input:false").count(), 1);
        first.drop_socket(1006, "");
        assert_eq!(log.borrow().iter().filter(|entry| *entry == "input:false").count(), 1);
        harness.clock.advance(1000.0);
        assert_eq!(spec_sockets.borrow().len(), 2);
        let second = spec_sockets.borrow()[1].clone();
        let reentered = Rc::new(Cell::new(false));
        let assigned = second.on_error_handler();
        let reentered_clone = reentered.clone();
        second.replace_on_error(Rc::new(move || {
            reentered_clone.set(true);
            if let Some(handler) = &assigned {
                handler();
            }
        }));
        client.stop();
        assert_eq!(second.close_calls(), 1);
        assert!(!reentered.get());
        harness.clock.advance(3000.0);
        assert_eq!(spec_sockets.borrow().len(), 2);
    }
}

struct LoopbackEvents {
    disconnects: Rc<Cell<usize>>,
    unauthorized: Rc<Cell<usize>>,
}

impl DeviceStreamEvents for LoopbackEvents {
    fn on_status(&self, _status: DeviceStreamStatus, _detail: Option<&str>) {}
    fn on_screen(&self, _screen: DeviceScreen) {}
    fn on_unauthorized(&self) {
        self.unauthorized.set(self.unauthorized.get() + 1);
    }
    fn on_mjpeg_fallback(&self, _url: &str) {}
    fn on_input_connected(&self, connected: bool, _detail: Option<&str>) {
        if !connected {
            self.disconnects.set(self.disconnects.get() + 1);
        }
    }
}

struct AcceptSink;

impl DeviceFrameSink for AcceptSink {
    fn present(&self, _source: &CanvasImage, _width: u32, _height: u32) -> bool {
        true
    }
}

struct LoopbackTestServer {
    address: std::net::SocketAddr,
    refuse: Arc<AtomicBool>,
    held: Arc<AtomicUsize>,
    handshake_closed: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    held_streams: Arc<Mutex<Vec<TcpStream>>>,
    accept_thread: std::thread::JoinHandle<()>,
    workers: Arc<Mutex<Vec<std::thread::JoinHandle<()>>>>,
}

fn read_http_head(stream: &mut TcpStream, stop: &AtomicBool) -> Option<String> {
    let mut head = Vec::new();
    let mut buffer = [0u8; 1024];
    loop {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        match stream.read(&mut buffer) {
            Ok(0) => return None,
            Ok(read) => {
                head.extend_from_slice(&buffer[..read]);
                if head.windows(4).any(|window| window == b"\r\n\r\n") {
                    return Some(String::from_utf8_lossy(&head).to_string());
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(_) => return None,
        }
    }
}

impl LoopbackTestServer {
    #[expect(clippy::disallowed_methods, reason = "real wait for the loopback server thread")]
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("address");
        listener.set_nonblocking(true).expect("nonblocking");
        let refuse = Arc::new(AtomicBool::new(true));
        let held = Arc::new(AtomicUsize::new(0));
        let handshake_closed = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let held_streams: Arc<Mutex<Vec<TcpStream>>> = Arc::new(Mutex::new(Vec::new()));
        let workers: Arc<Mutex<Vec<std::thread::JoinHandle<()>>>> = Arc::new(Mutex::new(Vec::new()));
        let refuse_accept = refuse.clone();
        let held_accept = held.clone();
        let closed_accept = handshake_closed.clone();
        let stop_accept = stop.clone();
        let streams_accept = held_streams.clone();
        let workers_accept = workers.clone();
        let accept_thread = std::thread::spawn(move || {
            while !stop_accept.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ignored = stream.set_nonblocking(false);
                        let _ignored = stream.set_read_timeout(Some(Duration::from_millis(100)));
                        let _ignored = stream.set_write_timeout(Some(Duration::from_millis(500)));
                        let refuse_worker = refuse_accept.clone();
                        let held_worker = held_accept.clone();
                        let closed_worker = closed_accept.clone();
                        let stop_worker = stop_accept.clone();
                        let streams_worker = streams_accept.clone();
                        let worker = std::thread::spawn(move || {
                            let Some(head) = read_http_head(&mut stream, &stop_worker) else { return };
                            let is_upgrade = head.lines().any(|line| line.to_ascii_lowercase().starts_with("upgrade:"));
                            if is_upgrade {
                                if refuse_worker.load(Ordering::Relaxed) {
                                    let _ignored = stream.write_all(
                                        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                    );
                                    let _ignored = stream.flush();
                                    return;
                                }
                                held_worker.fetch_add(1, Ordering::Relaxed);
                                if let Ok(clone) = stream.try_clone() {
                                    streams_worker.lock().unwrap_or_else(|error| error.into_inner()).push(clone);
                                }
                                loop {
                                    if stop_worker.load(Ordering::Relaxed) {
                                        break;
                                    }
                                    let mut probe = [0u8; 64];
                                    match stream.read(&mut probe) {
                                        Ok(0) => {
                                            closed_worker.store(true, Ordering::Relaxed);
                                            break;
                                        }
                                        Ok(_) => {}
                                        Err(error)
                                            if matches!(
                                                error.kind(),
                                                std::io::ErrorKind::WouldBlock
                                                    | std::io::ErrorKind::TimedOut
                                                    | std::io::ErrorKind::Interrupted
                                            ) =>
                                        {
                                            continue;
                                        }
                                        Err(_) => {
                                            closed_worker.store(true, Ordering::Relaxed);
                                            break;
                                        }
                                    }
                                }
                                return;
                            }
                            let _ignored = stream.write_all(
                                b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 11\r\nConnection: close\r\n\r\nunavailable",
                            );
                            let _ignored = stream.flush();
                        });
                        workers_accept.lock().unwrap_or_else(|error| error.into_inner()).push(worker);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self { address, refuse, held, handshake_closed, stop, held_streams, accept_thread, workers }
    }

    fn finish(self) {
        let Self { address: _, refuse: _, held: _, handshake_closed: _, stop, held_streams, accept_thread, workers } =
            self;
        stop.store(true, Ordering::Relaxed);
        {
            let mut streams = held_streams.lock().unwrap_or_else(|error| error.into_inner());
            for stream in streams.drain(..) {
                let _ignored = stream.shutdown(Shutdown::Both);
            }
        }
        let _ignored = accept_thread.join();
        let handles: Vec<std::thread::JoinHandle<()>> = {
            let mut workers = workers.lock().unwrap_or_else(|error| error.into_inner());
            std::mem::take(&mut *workers)
        };
        for worker in handles {
            let _ignored = worker.join();
        }
    }
}

/// ts: browserDeviceStreamRuntime survives refused WebSocket upgrades and stop() during handshake on Node WebSocket
#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "real elapsed time while pumping the loopback runtime against a local server"
)]
fn browser_runtime_survives_refused_upgrades_and_stop_during_handshake() {
    let server = LoopbackTestServer::start();
    let runtime = LoopbackStreamRuntime::new();
    let pump = runtime.handle();
    let runtime: Rc<RefCell<dyn StreamRuntime>> = Rc::new(RefCell::new(runtime));
    let disconnects = Rc::new(Cell::new(0usize));
    let unauthorized = Rc::new(Cell::new(0usize));
    let events = Rc::new(LoopbackEvents { disconnects: disconnects.clone(), unauthorized: unauthorized.clone() });
    let client = DeviceStreamClient::new(
        DeviceStreamTarget {
            host_id: "local".to_string(),
            device_id: "ABCD-1234".to_string(),
            prefer_mjpeg: true,
            grant: DeviceStreamGrant {
                origin: format!("http://{}", server.address),
                token: "tok".to_string(),
                expires_at: 4_000_000_000_000,
            },
            platform: None,
            panel_id: None,
            video_only: false,
            grants: None,
        },
        Rc::new(AcceptSink),
        events,
        runtime,
    );
    client.start();
    let deadline = Instant::now() + Duration::from_secs(3);
    while disconnects.get() < 1 && Instant::now() < deadline {
        pump.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(disconnects.get() >= 1, "refused WebSocket upgrade should report input disconnected cleanly");

    // Next reconnect hangs during its upgrade handshake while stop() tears down the client.
    server.refuse.store(false, Ordering::Relaxed);
    let deadline = Instant::now() + Duration::from_secs(3);
    while server.held.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
        pump.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(server.held.load(Ordering::Relaxed) >= 1, "reconnect should reach the held upgrade");
    let before_stop = disconnects.get();
    client.stop();
    let deadline = Instant::now() + Duration::from_secs(1);
    while !server.handshake_closed.load(Ordering::Relaxed) && Instant::now() < deadline {
        pump.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    pump.pump();
    assert!(server.handshake_closed.load(Ordering::Relaxed), "stop() should close the handshake socket");
    assert_eq!(disconnects.get(), before_stop, "stopped client must not report a handshake error");
    client.stop();
    pump.pump();
    assert_eq!(unauthorized.get(), 0);
    server.finish();
}

/// Pumps a loopback runtime until `done` or the limit, and says whether it was done.
#[expect(clippy::disallowed_methods, reason = "real elapsed time while pumping the loopback runtime")]
fn pump_until(pump: &aiden_devices::client::LoopbackRuntimeHandle, done: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !done() && Instant::now() < deadline {
        pump.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    done()
}

/// Rust-only: the prime request's 2 s limit only frees the input socket if an abort rejects a
/// request whose server never answers, as a browser's `fetch` does.
#[test]
fn loopback_abort_rejects_a_request_the_server_never_answers() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}/stream.mjpeg", listener.local_addr().expect("address"));
    let mut runtime = LoopbackStreamRuntime::new();
    let pump = runtime.handle();
    let signal = aiden_devices::client::AbortSignal::new();
    let failed = Rc::new(RefCell::new(None));
    let seen = failed.clone();
    runtime.fetch(&url, signal.clone(), Box::new(move |result| *seen.borrow_mut() = Some(result.err())));
    let (_held, _) = listener.accept().expect("connection");
    pump.pump();
    assert!(failed.borrow().is_none());
    signal.abort();
    pump.pump();
    assert_eq!(failed.borrow().clone(), Some(Some("Aborted".to_string())));
}

/// Rust-only: a browser socket fires `close` even after the page closed it, and the client counts
/// on that to reconnect when an open socket errors.
#[test]
fn loopback_socket_reports_its_close_once_after_the_client_closes_it() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("ws://{}/ws", listener.local_addr().expect("address"));
    let mut runtime = LoopbackStreamRuntime::new();
    let pump = runtime.handle();
    let socket = runtime.create_socket(&url);
    let opened = Rc::new(Cell::new(false));
    let closes = Rc::new(RefCell::new(Vec::new()));
    let (seen_open, seen_close) = (opened.clone(), closes.clone());
    socket.borrow_mut().set_on_open(Some(Rc::new(move || seen_open.set(true))));
    socket.borrow_mut().set_on_close(Some(Rc::new(move |code, _| seen_close.borrow_mut().push(code))));
    let (mut server, _) = listener.accept().expect("connection");
    assert!(read_http_head(&mut server, &AtomicBool::new(false)).is_some());
    server
        .write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n")
        .expect("upgrade");
    assert!(pump_until(&pump, || opened.get()), "the socket opens");
    socket.borrow_mut().close();
    assert!(closes.borrow().is_empty(), "never from inside close()");
    assert!(pump_until(&pump, || !closes.borrow().is_empty()), "the close is reported");
    drop(server);
    pump.pump();
    socket.borrow_mut().close();
    pump.pump();
    assert_eq!(*closes.borrow(), [1006]);
}

/// Rust-only: an unread body stops taking bytes from its connection instead of growing without end.
#[test]
fn loopback_body_holds_back_a_stream_nobody_reads() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}/stream.avcc", listener.local_addr().expect("address"));
    let mut runtime = LoopbackStreamRuntime::new();
    let pump = runtime.handle();
    let signal = aiden_devices::client::AbortSignal::new();
    let response = Rc::new(RefCell::new(None));
    let seen = response.clone();
    runtime.fetch(&url, signal.clone(), Box::new(move |result| *seen.borrow_mut() = result.ok()));
    let (mut server, _) = listener.accept().expect("connection");
    assert!(read_http_head(&mut server, &AtomicBool::new(false)).is_some());
    server.set_write_timeout(Some(Duration::from_millis(500))).expect("timeout");
    server.write_all(b"HTTP/1.1 200 OK\r\n\r\n").expect("head");
    let chunk = vec![7u8; 1024 * 1024];
    let accepted = (0..64).take_while(|_| server.write_all(&chunk).is_ok()).count();
    assert!(accepted < 64, "the connection pushes back");
    assert!(pump_until(&pump, || response.borrow().is_some()), "the response opened");
    signal.abort();
}
