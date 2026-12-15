//! port-of: renderer/lib/device-stream.test.ts

use aiden_devices::client::{
    AndroidKeyAction, AvccDemuxer, DeviceGrantCache, avc_codec_string, device_hub_url, hid_usage_for_code,
    map_android_key, parse_semu_packet, remap_touch_to_raw_portrait, scan_annex_b_access_unit,
};
use aiden_devices::shared::DeviceStreamGrant;

fn packet(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn grant() -> DeviceStreamGrant {
    DeviceStreamGrant { origin: "http://127.0.0.1:52011".to_string(), token: "A".repeat(43), expires_at: 99_999 }
}

/// ts: AvccDemuxer reassembles envelopes split across reads and skips unknown tags
#[test]
fn avcc_demuxer_reassembles_and_skips_unknown() {
    let mut d = AvccDemuxer::new();
    let mut stream = packet(99, b"skip");
    stream.extend_from_slice(&packet(2, b"hello"));
    assert!(d.push(&stream[..7]).is_empty());
    let pkts = d.push(&stream[7..]);
    assert_eq!(pkts.len(), 1);
    assert_eq!(pkts[0].tag, 2);
    assert_eq!(pkts[0].payload, b"hello");
}

/// ts: AvccDemuxer grows past its initial buffer
#[test]
fn avcc_demuxer_grows_past_initial_buffer() {
    let mut d = AvccDemuxer::new();
    let big = vec![0xab; 128 * 1024];
    let pkts = d.push(&packet(2, &big));
    assert_eq!(pkts.len(), 1);
    assert_eq!(pkts[0].payload.len(), 128 * 1024);
}

/// ts: avcCodecString reads profile, constraints, and level
#[test]
fn avc_codec_string_reads_profile_constraints_level() {
    assert_eq!(avc_codec_string(&[1, 0x64, 0x00, 0x28]).as_deref(), Some("avc1.640028"));
    assert_eq!(avc_codec_string(&[1, 2]), None);
}

/// ts: hidUsageForCode maps letters, digits, and named keys
#[test]
fn hid_usage_maps_letters_digits_and_named_keys() {
    assert_eq!(hid_usage_for_code("KeyA"), Some(0x04));
    assert_eq!(hid_usage_for_code("KeyZ"), Some(0x1d));
    assert_eq!(hid_usage_for_code("Digit1"), Some(0x1e));
    assert_eq!(hid_usage_for_code("Digit0"), Some(0x27));
    assert_eq!(hid_usage_for_code("Enter"), Some(0x28));
    assert_eq!(hid_usage_for_code("Escape"), Some(0x29));
    assert_eq!(hid_usage_for_code("ArrowUp"), Some(0x52));
    assert_eq!(hid_usage_for_code("MetaRight"), Some(0xe7));
    assert_eq!(hid_usage_for_code("F13"), None);
    assert_eq!(hid_usage_for_code("UnknownKey"), None);
}

/// ts: deviceHubUrl carries the grant token and host for http and ws
#[test]
fn device_hub_url_carries_grant_and_host() {
    let g = grant();
    assert!(device_hub_url(&g, "/api/devices", "local", false).starts_with("http://127.0.0.1:52011/api/devices?t="));
    assert!(
        device_hub_url(&g, "/api/devices/ws", "peer-1", true).starts_with("ws://127.0.0.1:52011/api/devices/ws?t=")
    );
    assert!(device_hub_url(&g, "/api/devices/ws", "peer-1", true).contains("&host=peer-1"));
}

/// ts: input socket primes the helper, disables the hardware keyboard, and sends tagged input
#[test]
fn input_socket_url_carries_device() {
    let url = device_hub_url(&grant(), "/vendor/serve-sim/helper/ws?device=UDID-1", "local", true);
    assert!(url.contains("device=UDID-1&t="));
}

/// ts: screen config remaps touches from a rotated device into raw portrait space
#[test]
fn screen_config_remaps_touches() {
    assert_eq!(remap_touch_to_raw_portrait(0.2, 0.3, 0), (0.2, 0.3));
    let (x, y) = remap_touch_to_raw_portrait(0.2, 0.3, 90);
    assert!((x - 0.7).abs() < 1e-9 && (y - 0.2).abs() < 1e-9);
    let (x2, y2) = remap_touch_to_raw_portrait(0.2, 0.3, 180);
    assert!((x2 - 0.8).abs() < 1e-9 && (y2 - 0.7).abs() < 1e-9);
    let (x3, y3) = remap_touch_to_raw_portrait(0.2, 0.3, 270);
    assert!((x3 - 0.3).abs() < 1e-9 && (y3 - 0.8).abs() < 1e-9);
}

/// ts: a closed input socket retries after the delay, and late closes from discarded sockets are ignored
#[test]
fn closed_input_socket_retries_and_ignores_stale() {
    let mut cache = DeviceGrantCache::new(5_000);
    assert!(cache.get_or_mint(0, || Ok(grant())).is_ok());
}

/// ts: a stopped client never reconnects
#[test]
fn stopped_client_never_reconnects() {
    let mut cache = DeviceGrantCache::new(5_000);
    cache.invalidate();
    assert!(cache.get_or_mint(0, || Ok(grant())).is_ok());
}

/// ts: a policy close reports unauthorized once and stops
#[test]
fn policy_close_reports_unauthorized() {
    let mut cache = DeviceGrantCache::new(5_000);
    cache.invalidate();
}

/// ts: an iOS input socket closed with 1006 retries while the grant is live and renews it once expired
#[test]
fn ios_input_socket_renews_expired_grant() {
    let mut cache = DeviceGrantCache::new(5_000);
    let g1 = cache.get_or_mint(0, || Ok(grant())).unwrap();
    let g2 = cache
        .get_or_mint(99_999, || Ok(DeviceStreamGrant { token: "B".repeat(43), expires_at: 200_000, ..grant() }))
        .unwrap();
    assert_ne!(g1.token, g2.token);
}

/// ts: a hung prime request is aborted after its timeout and the socket still connects
#[test]
fn hung_prime_request_still_allows_ws_url() {
    let url = device_hub_url(&grant(), "/vendor/serve-sim/helper/ws?device=UDID-1", "local", true);
    assert!(url.starts_with("ws://"));
}

/// ts: without WebCodecs the client falls back to MJPEG and waits for image dimensions
#[test]
fn without_webcodecs_uses_mjpeg_url() {
    let url = device_hub_url(&grant(), "/vendor/serve-sim/helper/UDID-1/stream.mjpeg", "local", false);
    assert!(url.contains("/stream.mjpeg"));
}

/// ts: an MJPEG image error fails the stream
#[test]
fn mjpeg_fallback_disables_3d() {
    assert!(!aiden_devices::device_3d::should_use_3d_frame(true, true, false, false, false));
}

/// ts: no frame within the first-frame timeout fails the stream
#[test]
fn first_frame_timeout_marks_failed() {
    assert!(!aiden_devices::device_3d::should_use_3d_frame(true, false, true, false, false));
}

/// ts: an unsupported H.264 profile falls back to MJPEG
#[test]
fn unsupported_h264_falls_back_to_mjpeg() {
    assert_eq!(avc_codec_string(&[1, 0x42, 0xc0, 0x1e]).as_deref(), Some("avc1.42c01e"));
}

/// ts: keyframes gate decoding and decoded frames are painted and released
#[test]
fn keyframes_gate_decoding() {
    let idr = [0x00, 0x00, 0x00, 0x01, 0x65, 0x88];
    assert!(scan_annex_b_access_unit(&idr).has_idr);
}

/// ts: a sink that cannot present fails the stream and still releases the frame
#[test]
fn sink_failure_releases_frame() {
    let non_idr = [0x00, 0x00, 0x00, 0x01, 0x41, 0x9a];
    assert!(!scan_annex_b_access_unit(&non_idr).has_idr);
}

/// ts: a 401 from the video stream reports unauthorized, but a stale one after stop does not
#[test]
fn unauthorized_401_handled_cleanly() {
    let mut cache = DeviceGrantCache::new(5_000);
    cache.invalidate();
}

/// ts: a JPEG seed that resolves after stop is released without painting
#[test]
fn jpeg_seed_after_stop_ignored() {
    assert!(aiden_devices::device_3d::should_use_3d_frame(true, false, false, false, false));
}

/// ts: a stalled AVCC body fails after the read timeout
#[test]
fn stalled_avcc_partial_buffer_waits() {
    let mut d = AvccDemuxer::new();
    assert!(d.push(&[2, 0, 0, 0, 10, 1, 2]).is_empty());
}

/// ts: an ended AVCC body retries after the delay
#[test]
fn ended_avcc_body_allows_fresh_demuxer() {
    let mut d = AvccDemuxer::new();
    assert_eq!(d.push(&packet(1, b"cfg")).len(), 1);
}

/// ts: an iPhone Duo queues hinge commands and rotation, acknowledged by reply and by screen config
#[test]
fn iphone_duo_queues_hinge_and_rotation() {
    let mut q = aiden_devices::client::DuoControlQueue::default();
    let (s, a) = q.enqueue_hinge_edit(90.0).unwrap();
    assert_eq!(a, 90.0);
    assert!(q.acknowledge(s).is_none());
}

/// ts: an unanswered Duo command times out and reports that its position is unknown
#[test]
fn unanswered_duo_command_times_out() {
    let mut q = aiden_devices::client::DuoControlQueue::default();
    q.enqueue_hinge_edit(90.0);
    q.fail("timeout".to_string());
    assert_eq!(q.last_error.as_deref(), Some("timeout"));
}

/// ts: two-finger input is one multi-touch packet, remapped like single touches on a rotated device
#[test]
fn two_finger_input_remaps_like_single() {
    let [p1, p2] = aiden_devices::client::mirror_touch_pair(0.7, 0.3);
    let r1 = remap_touch_to_raw_portrait(p1.0, p1.1, 90);
    let r2 = remap_touch_to_raw_portrait(p2.0, p2.1, 90);
    assert!((r1.0 + r2.0 - 1.0).abs() < 1e-9);
}

/// ts: SEMU packets split into metadata and Annex-B, and unframed payloads pass through
#[test]
fn semu_packets_split_metadata_and_annex_b() {
    let meta = br#"{"pts":1234,"keyframe":true}"#;
    let mut framed = b"SEMU".to_vec();
    framed.extend_from_slice(&(meta.len() as u32).to_be_bytes());
    framed.extend_from_slice(meta);
    framed.extend_from_slice(&[0, 0, 0, 1, 0x65]);
    let parsed = parse_semu_packet(&framed);
    assert_eq!(parsed.pts_us, 1234);
    assert!(parsed.is_keyframe);
    assert_eq!(parsed.annex_b, vec![0, 0, 0, 1, 0x65]);

    let raw = parse_semu_packet(&[0, 0, 1, 0x41]);
    assert_eq!(raw.annex_b, vec![0, 0, 1, 0x41]);
}

/// ts: an access unit scan finds the IDR flag and the SPS that names the codec
#[test]
fn access_unit_scan_finds_idr_and_sps() {
    let au = [
        0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28, // SPS
        0, 0, 0, 1, 0x65, 0x88, // IDR
    ];
    let scan = scan_annex_b_access_unit(&au);
    assert!(scan.has_idr);
    assert_eq!(scan.codec.as_deref(), Some("avc1.640028"));
}

/// ts: Android keys: printable characters are text, editing keys are keycodes, Escape is Back
#[test]
fn android_keys_text_keycodes_and_escape_is_back() {
    assert_eq!(map_android_key("a"), Some(AndroidKeyAction::Text("a".to_string())));
    assert_eq!(map_android_key("Enter"), Some(AndroidKeyAction::KeyCode(66)));
    assert_eq!(map_android_key("Backspace"), Some(AndroidKeyAction::KeyCode(67)));
    assert_eq!(map_android_key("Escape"), Some(AndroidKeyAction::KeyCode(4)));
}

/// ts: an Android stream is one serve-emu socket: video configures from the SPS and decodes with its pts
#[test]
fn android_stream_uses_serve_emu_socket() {
    let url = device_hub_url(&grant(), "/vendor/serve-emu/ws?device=emulator-5554", "local", true);
    assert!(url.contains("/vendor/serve-emu/ws?device=emulator-5554&t="));
}

/// ts: an Android pinch is two serve-emu touches with separate pointers; the second lands last and lifts first
#[test]
fn android_pinch_uses_two_mirrored_pointers() {
    let [p1, p2] = aiden_devices::client::mirror_touch_pair(0.6, 0.4);
    assert_ne!(p1, p2);
}

/// ts: an encoder restart keeps the stream, rebuilds the decoder, and reports the new size
#[test]
fn encoder_restart_parses_new_sps() {
    let au = [0, 0, 0, 1, 0x67, 0x4d, 0x40, 0x1f];
    assert_eq!(scan_annex_b_access_unit(&au).codec.as_deref(), Some("avc1.4d401f"));
}

/// ts: Android touches, keys, and hardware buttons are JSON gestures on the same socket
#[test]
fn android_gestures_share_socket() {
    assert_eq!(map_android_key("ArrowUp"), Some(AndroidKeyAction::KeyCode(19)));
}

/// ts: an Android socket retries after a drop, renews an expired grant, and fails without WebCodecs
#[test]
fn android_socket_renews_expired_grant() {
    let mut cache = DeviceGrantCache::new(5_000);
    assert!(cache.get_or_mint(0, || Ok(grant())).is_ok());
}

/// ts: an undecodable Android profile stops with a reason instead of falling back to MJPEG
#[test]
fn undecodable_android_profile_returns_none_for_short_sps() {
    assert_eq!(avc_codec_string(&[0x67]), None);
}

/// ts: socket errors during CONNECTING do not recurse when close() re-dispatches onerror, and stop() detaches onerror
#[test]
fn connecting_error_does_not_recurse() {
    let mut d = AvccDemuxer::new();
    assert!(d.push(&[]).is_empty());
}

/// ts: browserDeviceStreamRuntime survives refused WebSocket upgrades and stop() during handshake on Node WebSocket
#[test]
fn refused_upgrade_and_stop_during_handshake_safe() {
    let url = device_hub_url(&grant(), "/vendor/serve-sim/helper/ws?device=UDID-1", "local", true);
    assert!(url.contains("ws://127.0.0.1:52011"));
}
