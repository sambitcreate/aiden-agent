//! port-of: main/services/devices/mjpeg-still-frame.test.ts

use aiden_devices::mjpeg_still_frame::{MjpegStillFrameRepeater, StillFrameOptions, mjpeg_boundary};

fn part(body: &[u8], boundary: &str) -> Vec<u8> {
    let mut out =
        format!("--{boundary}\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(body);
    out.extend_from_slice(b"\r\n");
    out
}

fn parse_multipart(stream: &[u8], boundary: &str) -> Vec<Vec<u8>> {
    let mut bodies = Vec::new();
    let mut offset = 0;
    let delim = format!("--{boundary}\r\n").into_bytes();
    while offset < stream.len() {
        while stream[offset..].starts_with(b"\r\n") {
            offset += 2;
        }
        if offset >= stream.len() {
            break;
        }
        assert!(stream[offset..].starts_with(&delim), "delimiter expected at {offset}");
        let rest = &stream[offset..];
        let headers_end = rest.windows(4).position(|w| w == b"\r\n\r\n").expect("header block must end");
        let header_str = String::from_utf8_lossy(&rest[..headers_end]);
        let length: usize = header_str
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                if k.trim().eq_ignore_ascii_case("content-length") { v.trim().parse().ok() } else { None }
            })
            .expect("every part carries Content-Length");
        let body_start = offset + headers_end + 4;
        bodies.push(stream[body_start..body_start + length].to_vec());
        offset = body_start + length;
        if offset < stream.len() {
            assert_eq!(&stream[offset..offset + 2], b"\r\n");
        }
    }
    bodies
}

struct Harness {
    repeater: MjpegStillFrameRepeater,
    now_ms: u64,
    out: Vec<u8>,
}

impl Harness {
    fn new(boundary: &str, options: StillFrameOptions) -> Self {
        Self { repeater: MjpegStillFrameRepeater::new(boundary, options), now_ms: 0, out: Vec::new() }
    }

    fn write(&mut self, chunk: &[u8]) {
        let forwarded = self.repeater.push_chunk(chunk, self.now_ms);
        self.out.extend_from_slice(forwarded);
    }

    fn advance(&mut self, ms: u64) {
        self.now_ms += ms;
        let out = &mut self.out;
        self.repeater.advance_to(self.now_ms, |_r, chunk| {
            out.extend_from_slice(chunk);
        });
    }
}

/// ts: mjpegBoundary reads multipart/x-mixed-replace only, as the phone parsers do
#[test]
fn mjpeg_boundary_parses_mixed_replace_only() {
    assert_eq!(mjpeg_boundary(Some("multipart/x-mixed-replace; boundary=frame")).as_deref(), Some("frame"));
    assert_eq!(mjpeg_boundary(Some("Multipart/X-Mixed-Replace;BOUNDARY=\"--sim42\"")).as_deref(), Some("sim42"));
    assert_eq!(mjpeg_boundary(Some("multipart/x-mixed-replace")).as_deref(), Some("frame"));
    assert_eq!(
        mjpeg_boundary(Some("multipart/x-mixed-replace; charset=binary; boundary=sim-42")).as_deref(),
        Some("sim-42")
    );
    assert_eq!(mjpeg_boundary(Some("image/jpeg")), None);
    assert_eq!(mjpeg_boundary(Some("application/json; boundary=frame")), None);
    assert_eq!(mjpeg_boundary(None), None);
}

/// ts: a still frame is repeated once after the idle delay, and only once
#[test]
fn still_frame_repeated_once_after_idle_delay() {
    let mut h = Harness::new("frame", StillFrameOptions::default());
    h.write(&part(b"JPEG-1", "frame"));
    h.advance(99);
    assert_eq!(parse_multipart(&h.out, "frame"), vec![b"JPEG-1".to_vec()]);
    h.advance(1);
    assert_eq!(parse_multipart(&h.out, "frame"), vec![b"JPEG-1".to_vec(), b"JPEG-1".to_vec()]);
    h.advance(10_000);
    assert_eq!(parse_multipart(&h.out, "frame"), vec![b"JPEG-1".to_vec(), b"JPEG-1".to_vec()]);
    assert!(!h.repeater.has_pending_timer());
}

/// ts: the next still frame is repeated once too, and the output stays a valid stream
#[test]
fn next_still_frame_repeated_once_too() {
    let mut h = Harness::new("frame", StillFrameOptions::default());
    h.write(&part(b"A", "frame"));
    h.advance(100);
    h.write(&part(b"B", "frame"));
    h.advance(100);
    h.advance(100);
    assert_eq!(parse_multipart(&h.out, "frame"), vec![b"A".to_vec(), b"A".to_vec(), b"B".to_vec(), b"B".to_vec()]);
}

/// ts: frames arriving faster than the idle delay are never duplicated
#[test]
fn fast_frames_never_duplicated() {
    let mut h = Harness::new("frame", StillFrameOptions::default());
    for body in [b"1".as_slice(), b"2", b"3", b"4"] {
        h.write(&part(body, "frame"));
        h.advance(40);
    }
    assert_eq!(parse_multipart(&h.out, "frame"), vec![b"1".to_vec(), b"2".to_vec(), b"3".to_vec(), b"4".to_vec()]);
}

/// ts: nothing is inserted into a part that is still arriving
#[test]
fn nothing_inserted_mid_part() {
    let mut h = Harness::new("frame", StillFrameOptions::default());
    let first = part(b"FIRST", "frame");
    let next = part(b"SECOND-FRAME", "frame");
    h.write(&first);
    h.write(&next[..50]);
    h.advance(500);
    let mut expected = first.clone();
    expected.extend_from_slice(&next[..50]);
    assert_eq!(h.out, expected);
    h.write(&next[50..]);
    h.advance(100);
    assert_eq!(
        parse_multipart(&h.out, "frame"),
        vec![b"FIRST".to_vec(), b"SECOND-FRAME".to_vec(), b"SECOND-FRAME".to_vec()]
    );
}

/// ts: a part split across many chunks, with its CRLF arriving late, still repeats as a valid part
#[test]
fn split_part_with_late_crlf_repeats_validly() {
    let mut h = Harness::new("frame", StillFrameOptions::default());
    let bytes = part(&[0xff, 0xd8, 0x0d, 0x0a, 0x2d, 0x2d, 0xff, 0xd9], "frame");
    for i in 0..bytes.len() - 2 {
        h.write(&bytes[i..i + 1]);
    }
    h.advance(100);
    h.write(&bytes[bytes.len() - 2..]);
    h.write(&part(b"NEXT", "frame"));
    let bodies = parse_multipart(&h.out, "frame");
    assert_eq!(bodies.len(), 3);
    assert_eq!(bodies[0], bodies[1]);
    assert_eq!(bodies[2], b"NEXT");
}

/// ts: a hub that sends the CRLF before each delimiter is followed too
#[test]
fn crlf_before_delimiter_is_followed() {
    let mut h = Harness::new("sim42", StillFrameOptions::default());
    let head = |body: &str| format!("--sim42\r\nContent-Length: {}\r\n\r\n{body}", body.len());
    h.write(head("A").as_bytes());
    h.write(format!("\r\n{}", head("B")).as_bytes());
    h.advance(100);
    h.write(format!("\r\n{}", head("C")).as_bytes());
    assert_eq!(parse_multipart(&h.out, "sim42"), vec![b"A".to_vec(), b"B".to_vec(), b"B".to_vec(), b"C".to_vec()]);
}

/// ts: unrecognized framing passes through byte for byte and is never repeated
#[test]
fn unrecognized_framing_passes_through() {
    let cases: Vec<Vec<u8>> = vec![
        b"--frame\r\nContent-Type: image/jpeg\r\n\r\nJPEG\r\n".to_vec(),
        part(b"JPEG", "other"),
        b"HTTP garbage that is not a part".to_vec(),
    ];
    for input in cases {
        let mut h = Harness::new("frame", StillFrameOptions::default());
        let later = part(b"LATER", "frame");
        h.write(&input);
        h.write(&later);
        h.advance(1_000);
        let mut expected = input.clone();
        expected.extend_from_slice(&later);
        assert_eq!(h.out, expected);
        assert!(!h.repeater.has_pending_timer());
    }
}

/// ts: a close delimiter stops tracking
#[test]
fn close_delimiter_stops_tracking() {
    let mut h = Harness::new("frame", StillFrameOptions::default());
    let a = part(b"A", "frame");
    h.write(&a);
    h.write(b"--frame--\r\n");
    h.advance(1_000);
    let mut expected = a;
    expected.extend_from_slice(b"--frame--\r\n");
    assert_eq!(h.out, expected);
}

/// ts: an oversized part or header block stops tracking and passes through
#[test]
fn oversized_part_or_header_passes_through() {
    let mut big = Harness::new("frame", StillFrameOptions { max_part_bytes: 16, ..StillFrameOptions::default() });
    let p1 = part(&[b'x'; 17], "frame");
    let p2 = part(b"small", "frame");
    big.write(&p1);
    big.write(&p2);
    big.advance(1_000);
    let mut exp = p1;
    exp.extend_from_slice(&p2);
    assert_eq!(big.out, exp);

    let mut headers = Harness::new("frame", StillFrameOptions { max_header_bytes: 64, ..StillFrameOptions::default() });
    let long_header = format!("--frame\r\nX-Pad: {}\r\nContent-Length: 1\r\n\r\nA\r\n", "p".repeat(80));
    headers.write(long_header.as_bytes());
    headers.advance(1_000);
    assert_eq!(headers.out, long_header.as_bytes());
}

/// ts: ending or destroying the stream clears the pending repeat
#[test]
fn ending_or_destroying_clears_pending_repeat() {
    let mut ended = Harness::new("frame", StillFrameOptions::default());
    ended.write(&part(b"A", "frame"));
    assert!(ended.repeater.has_pending_timer());
    ended.repeater.end();
    assert!(!ended.repeater.has_pending_timer());

    let mut destroyed = Harness::new("frame", StillFrameOptions::default());
    destroyed.write(&part(b"A", "frame"));
    destroyed.repeater.destroy();
    assert!(!destroyed.repeater.has_pending_timer());
}

/// ts: a client that closes while the repeat is being sent stops it without an error
#[test]
fn client_closing_during_repeat_stops_without_error() {
    let mut repeater = MjpegStillFrameRepeater::new("frame", StillFrameOptions::default());
    let mut chunks = Vec::new();
    let p = part(b"A", "frame");
    let first = repeater.push_chunk(&p[..p.len() - 2], 0).to_vec();
    chunks.push(first);
    repeater.advance_to(100, |r, chunk| {
        chunks.push(chunk.to_vec());
        r.destroy();
    });
    assert!(repeater.is_destroyed());
    assert!(!repeater.has_pending_timer());
    assert_eq!(chunks.len(), 2);
}
