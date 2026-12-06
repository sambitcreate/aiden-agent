//! port-of: tests/e2e/transcript-image-consent.spec.ts
//!
//! Zero network requests before explicit consent ("Load image" click), scoped to one message
//! row and one exact URL through streaming, handoff, another message, and relaunch/reload,
//! using a local loopback counting server (never real network).

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use aiden_e2e::{AppHarness, Options};

/// Valid 1x1 RGBA PNG matching `tests/e2e/transcript-image-consent.spec.ts` (note the TS fixture's
/// base64 string has a non-strict IDAT CRC which Chromium accepts and `image-png` rejects).
const PNG_BYTES: [u8; 70] = [
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 31, 21, 196,
    137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 240, 31, 0, 5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0,
    0, 73, 69, 78, 68, 174, 66, 96, 130,
];

#[derive(Default)]
struct RecordedRequests {
    paths: Vec<String>,
    headers: Vec<BTreeMap<String, String>>,
}

struct CountingImageServer {
    addr: SocketAddr,
    origin: String,
    recorded: Arc<Mutex<RecordedRequests>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl CountingImageServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback image server");
        let addr = listener.local_addr().expect("local addr");
        let recorded = Arc::new(Mutex::new(RecordedRequests::default()));
        let recorded_bg = Arc::clone(&recorded);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            for accepted in listener.incoming() {
                if stop_bg.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(mut stream) = accepted else {
                    break;
                };
                if stream.set_read_timeout(Some(Duration::from_secs(2))).is_err()
                    || stream.set_write_timeout(Some(Duration::from_secs(2))).is_err()
                {
                    continue;
                }
                let mut reader = BufReader::new(&stream);
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).is_err() || request_line.is_empty() {
                    continue;
                }
                let path = request_line.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let mut hdrs = BTreeMap::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() {
                        break;
                    }
                    let trimmed = line.trim_end_matches(['\r', '\n']);
                    if trimmed.is_empty() {
                        break;
                    }
                    if let Some((name, value)) = trimmed.split_once(':') {
                        hdrs.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
                    }
                }
                {
                    let mut guard = recorded_bg.lock().unwrap();
                    guard.paths.push(path);
                    guard.headers.push(hdrs);
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    PNG_BYTES.len()
                );
                if stream.write_all(head.as_bytes()).is_ok() && stream.write_all(&PNG_BYTES).is_ok() {
                    drop(stream.flush());
                }
            }
        });
        Self { addr, origin: format!("http://{addr}"), recorded, stop, handle: Some(handle) }
    }

    fn paths(&self) -> Vec<String> {
        self.recorded.lock().unwrap().paths.clone()
    }

    fn headers(&self) -> Vec<BTreeMap<String, String>> {
        self.recorded.lock().unwrap().headers.clone()
    }
}

impl Drop for CountingImageServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        drop(TcpStream::connect(self.addr));
        if let Some(handle) = self.handle.take()
            && handle.join().is_err()
        {
            // Ignore panic propagation during test teardown.
        }
    }
}

fn load_buttons(app: &AppHarness) -> usize {
    app.all("button").into_iter().filter(|b| b.name() == Some("Load image")).count()
}

fn loaded_images(app: &AppHarness) -> Vec<String> {
    app.h
        .elements()
        .into_iter()
        .filter(|e| {
            !e.inert && !e.exiting && e.role == "image" && e.key.as_deref().is_some_and(|k| k.contains("-image-"))
        })
        .filter_map(|e| e.label.or(e.text))
        .collect()
}

/// ts: transcript images make zero network requests before consent through streaming and reload
#[test]
fn transcript_images_make_zero_network_requests_before_consent_through_streaming_and_reload() {
    let server = CountingImageServer::start();
    let origin = server.origin.clone();
    let content = format!("![Chart]({origin}/first)\n\n![Other]({origin}/other)");

    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_loopback_transcript_images());
    app.finish_lm_studio_onboarding();

    // Streaming message 1: two external images show "Load image" consent buttons, zero requests.
    let stream1 = app.provider.enqueue_streamed_reply("Show chart").expect("stream 1");
    app.send("Show chart");
    stream1.push(&content);
    app.wait_until("two Load image buttons while streaming", |a| load_buttons(a) == 2);
    assert!(loaded_images(&app).is_empty());

    // Appending more streamed text still makes zero network requests.
    stream1.push("\n\nMore streamed text.");
    app.wait_until("More streamed text while streaming", |a| a.has_text_containing("More streamed text."));
    assert!(server.paths().is_empty(), "requests leaked before consent: {:?}", server.paths());

    // Focus the first "Load image" button and press Enter from the keyboard (consent for `/first`
    // in this message only).
    let first_btn = app.button("Load image").expect("first Load image button");
    app.h.focus(first_btn.key());
    assert_eq!(app.h.focused().as_deref(), Some(first_btn.key()));
    app.press("Enter");
    app.wait_until("Chart image loaded", |a| loaded_images(a) == vec!["Chart".to_owned()]);
    assert_eq!(server.paths(), vec!["/first".to_owned()]);
    assert_eq!(load_buttons(&app), 1);

    // Changing the URL in the streaming row revokes consent for the new URL (`/changed` not fetched).
    let changed = format!("![Chart]({origin}/changed)");
    let chat_id = app.state().open_chat_id().map(str::to_owned).expect("open chat");
    app.h.update(|s, _| {
        if let Some(live) = s.turns.live.get_mut(&chat_id) {
            live.text = changed.clone();
        }
        s.sync();
    });
    app.wait_until("one Load image button for changed URL", |a| load_buttons(a) == 1);
    assert_eq!(server.paths(), vec!["/first".to_owned()]);

    // Finish stream 1 so it saves with `content` (or finish with `first` URL and start message 2).
    app.h.update(|s, _| {
        if let Some(live) = s.turns.live.get_mut(&chat_id) {
            live.text = content.clone();
        }
        s.sync();
    });
    stream1.finish(false);
    app.wait_until("stream 1 settled", |a| a.state().turns.live.is_empty());

    // A second message row in the same chat starts with zero consent (2 Load image buttons).
    let stream2 = app.provider.enqueue_streamed_reply("Second chart").expect("stream 2");
    app.send("Second chart");
    stream2.push(&content);
    stream2.finish(false);
    app.wait_until("stream 2 settled", |a| a.state().turns.live.is_empty());
    // Message 1 kept `/first` loaded (1 button left) + Message 2 has 2 unconsented buttons = 3.
    app.wait_until("second message has unconsented Load image buttons", |a| load_buttons(a) == 3);
    assert_eq!(server.paths(), vec!["/first".to_owned()]);

    // Reload / relaunch: consent does not persist across reload, and zero new network requests occur.
    let mut app = app.relaunch();
    app.wait_until("reloaded transcript", |a| {
        a.has_text_containing("Show chart") && !a.state().transcript.messages.is_empty()
    });
    assert_eq!(load_buttons(&app), 4, "all four images across both saved replies ask again after reload");
    assert!(loaded_images(&app).is_empty());
    assert_eq!(server.paths(), vec!["/first".to_owned()]);

    // Verify no cookie, referer, or authorization headers left on the one consented fetch.
    let hdrs = server.headers();
    assert_eq!(hdrs.len(), 1);
    assert!(!hdrs[0].contains_key("cookie"), "cookie header leaked: {:?}", hdrs[0]);
    assert!(!hdrs[0].contains_key("referer"), "referer header leaked: {:?}", hdrs[0]);
    assert!(!hdrs[0].contains_key("authorization"), "authorization header leaked: {:?}", hdrs[0]);
}
