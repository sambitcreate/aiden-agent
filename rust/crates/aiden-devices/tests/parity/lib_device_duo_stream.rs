//! port-of: renderer/lib/device-duo-stream.test.ts

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, VecDeque};
use std::rc::Rc;

use aiden_devices::client::{
    AbortSignal, CanvasImage, DeviceFrameSink, DeviceGrantSource, DeviceScreen, DeviceStreamClient, DeviceStreamEvents,
    DeviceStreamStatus, DeviceStreamTarget, DuoControlState, DuoPanelSinks, GrantCallback, SocketMessage,
    StreamResponse,
};
use aiden_devices::shared::DeviceStreamGrant;
use serde_json::{Value, json};

use crate::stream_test_support::{
    FakeDecoder, FakeSocket, FakeStreamBody, FetchCallback, Harness, HarnessOptions, SocketHandle, envelope,
};

struct DuoEvents {
    statuses: Rc<RefCell<Vec<DeviceStreamStatus>>>,
    unavailable: Rc<RefCell<Vec<Option<String>>>>,
    unauthorized: Rc<Cell<usize>>,
}

impl DeviceStreamEvents for DuoEvents {
    fn on_status(&self, status: DeviceStreamStatus, _detail: Option<&str>) {
        self.statuses.borrow_mut().push(status);
    }
    fn on_screen(&self, _screen: DeviceScreen) {}
    fn on_unauthorized(&self) {
        self.unauthorized.set(self.unauthorized.get() + 1);
    }
    fn on_mjpeg_fallback(&self, _url: &str) {}
    fn on_input_connected(&self, _connected: bool, _detail: Option<&str>) {}
    fn on_duo_control(&self, _state: &DuoControlState) {}
    fn on_duo_unavailable(&self, detail: Option<&str>) {
        self.unavailable.borrow_mut().push(detail.map(str::to_owned));
    }
}

struct VecSink {
    entries: Rc<RefCell<Vec<CanvasImage>>>,
}

impl DeviceFrameSink for VecSink {
    fn present(&self, source: &CanvasImage, _width: u32, _height: u32) -> bool {
        self.entries.borrow_mut().push(source.clone());
        true
    }
}

struct FeedRecord {
    url: String,
    signal: AbortSignal,
    body: FakeStreamBody,
}

#[derive(Clone, Default)]
struct MintQueue {
    pending: Rc<RefCell<VecDeque<GrantCallback>>>,
    minted: Rc<Cell<u32>>,
}

impl MintQueue {
    fn mint(&self, callback: GrantCallback) {
        self.pending.borrow_mut().push_back(callback);
    }

    fn settle(&self) {
        for _ in 0..50 {
            let next = self.pending.borrow_mut().pop_front();
            let Some(callback) = next else { break };
            let count = self.minted.get() + 1;
            self.minted.set(count);
            callback(Ok(DeviceStreamGrant {
                origin: "http://127.0.0.1:4100".to_string(),
                token: format!("fresh-{count}"),
                // Minted grants are already near expiry, so every open mints again.
                expires_at: 0,
            }));
        }
    }
}

#[derive(Default)]
struct DuoHarnessOptions {
    grants: bool,
}

struct DuoHarness {
    client: DeviceStreamClient,
    harness: Harness,
    feeds: Rc<RefCell<Vec<FeedRecord>>>,
    sockets: Rc<RefCell<Vec<FakeSocket>>>,
    decoders: Rc<RefCell<Vec<FakeDecoder>>>,
    presented: Rc<RefCell<Vec<CanvasImage>>>,
    covers: Rc<RefCell<Vec<CanvasImage>>>,
    inners: Rc<RefCell<Vec<CanvasImage>>>,
    unavailable: Rc<RefCell<Vec<Option<String>>>>,
    statuses: Rc<RefCell<Vec<DeviceStreamStatus>>>,
    unauthorized: Rc<Cell<usize>>,
    panels: Rc<DuoPanelSinks>,
    panel_status: Rc<Cell<u16>>,
    refused: Rc<RefCell<BTreeSet<String>>>,
    mint: MintQueue,
}

fn token_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|url| url.query_pairs().find(|(key, _)| key == "t").map(|(_, value)| value.into_owned()))
        .unwrap_or_default()
}

fn duo_harness(options: DuoHarnessOptions) -> DuoHarness {
    let harness = Harness::new(HarnessOptions { webcodecs: true, ..HarnessOptions::default() });
    let feeds: Rc<RefCell<Vec<FeedRecord>>> = Rc::new(RefCell::new(Vec::new()));
    let sockets = harness.sockets.clone();
    let decoders = harness.decoders.clone();
    let presented = Rc::new(RefCell::new(Vec::new()));
    let covers = Rc::new(RefCell::new(Vec::new()));
    let inners = Rc::new(RefCell::new(Vec::new()));
    let unavailable = Rc::new(RefCell::new(Vec::new()));
    let statuses = Rc::new(RefCell::new(Vec::new()));
    let unauthorized = Rc::new(Cell::new(0usize));
    let panel_status = Rc::new(Cell::new(200u16));
    let refused = Rc::new(RefCell::new(BTreeSet::new()));
    let mint = MintQueue::default();

    let feeds_for_fetch = feeds.clone();
    let refused_for_fetch = refused.clone();
    let panel_status_for_fetch = panel_status.clone();
    harness.handlers.borrow_mut().avcc =
        Some(Box::new(move |url: String, signal: AbortSignal, callback: FetchCallback| {
            if !url.contains("stream.avcc") {
                callback(Ok(StreamResponse { status: 200, body: Some(Box::new(FakeStreamBody::from_bytes(vec![1]))) }));
                return;
            }
            if url.contains("/panel/") && panel_status_for_fetch.get() != 200 {
                callback(Ok(StreamResponse { status: panel_status_for_fetch.get(), body: None }));
                return;
            }
            let token = token_of(&url);
            if refused_for_fetch.borrow().contains(&token) {
                callback(Ok(StreamResponse { status: 401, body: None }));
                return;
            }
            let body = FakeStreamBody::new();
            feeds_for_fetch.borrow_mut().push(FeedRecord { url, signal, body: body.clone() });
            callback(Ok(StreamResponse { status: 200, body: Some(Box::new(body)) }));
        }));

    let sockets_for_factory = sockets.clone();
    *harness.socket_factory.borrow_mut() = Some(Rc::new(move |url: String| -> SocketHandle {
        let (socket, handle) = FakeSocket::new(&url);
        // A browser WebSocket is already connecting (readyState 1) by the time the client
        // assigns its handlers; tests deliver messages once start has settled.
        socket.state.ready_state.set(1);
        sockets_for_factory.borrow_mut().push(socket);
        handle
    }));

    let events = Rc::new(DuoEvents {
        statuses: statuses.clone(),
        unavailable: unavailable.clone(),
        unauthorized: unauthorized.clone(),
    });
    let grant =
        DeviceStreamGrant { origin: "http://127.0.0.1:4100".to_string(), token: "tok".to_string(), expires_at: 60_000 };
    let grants = if options.grants {
        let queue = mint.clone();
        Some(DeviceGrantSource::new(move |callback: GrantCallback| queue.mint(callback), || 0))
    } else {
        None
    };
    let target = DeviceStreamTarget {
        host_id: "peer-1".to_string(),
        device_id: "duo".to_string(),
        grant,
        platform: None,
        prefer_mjpeg: false,
        panel_id: None,
        video_only: false,
        grants,
    };
    let events_trait: Rc<dyn DeviceStreamEvents> = events;
    let main_sink: Rc<dyn DeviceFrameSink> = Rc::new(VecSink { entries: presented.clone() });
    let client = DeviceStreamClient::new(target, main_sink, events_trait, harness.runtime.clone());
    let panels = Rc::new(DuoPanelSinks {
        cover: Rc::new(VecSink { entries: covers.clone() }),
        inner: Rc::new(VecSink { entries: inners.clone() }),
        on_screen: None,
    });
    DuoHarness {
        client,
        harness,
        feeds,
        sockets,
        decoders,
        presented,
        covers,
        inners,
        unavailable,
        statuses,
        unauthorized,
        panels,
        panel_status,
        refused,
        mint,
    }
}

impl DuoHarness {
    fn settle(&self) {
        self.mint.settle();
    }

    fn config(&self, screen_id: u32, physical: bool, orientation: &str) {
        let json = json!({
            "width": if screen_id == 1 { 1398 } else { 2007 },
            "height": if screen_id == 1 { 2034 } else { 2853 },
            "orientation": orientation,
            "screenId": screen_id,
            "supportsHingeAngle": true,
            "supportsPhysicalOrientation": physical,
            "hingePose": "open",
        });
        let mut packet = vec![aiden_devices::client::IOS_TAG_SCREEN_CONFIG];
        packet.extend_from_slice(&serde_json::to_vec(&json).expect("json"));
        self.sockets.borrow()[0].message(SocketMessage::Binary(packet));
    }

    fn frame(&self, _label: &str) -> CanvasImage {
        CanvasImage::new(2007, 2853)
    }

    fn push_description(&self, feed_index: usize) {
        let body = self.feeds.borrow()[feed_index].body.clone();
        body.push(envelope(1, &[1, 0x64, 0, 0x1f]));
    }

    fn output(&self, decoder_index: usize, frame: CanvasImage) {
        self.decoders.borrow()[decoder_index].output(frame);
    }

    fn last_decoder(&self) -> FakeDecoder {
        self.decoders.borrow().last().cloned().expect("decoder")
    }

    fn panel_tokens(&self) -> Vec<String> {
        self.feeds.borrow().iter().filter(|feed| feed.url.contains("/panel/")).map(|feed| token_of(&feed.url)).collect()
    }

    fn unauthorized(&self) -> usize {
        self.unauthorized.get()
    }

    fn last_unavailable(&self) -> Option<String> {
        self.unavailable.borrow().last().cloned().flatten()
    }

    fn last_status(&self) -> Option<DeviceStreamStatus> {
        self.statuses.borrow().last().copied()
    }

    fn set_supported(&self, supported: bool) {
        self.harness.supported.set(supported);
    }

    fn set_panel_status(&self, status: u16) {
        self.panel_status.set(status);
    }
}

/// ts: fixed display feeds replace the primary video, share one input socket, and route only the active display
#[test]
fn fixed_display_feeds_replace_the_primary_video_share_one_input_socket_and_route_only_the_active_display() {
    let h = duo_harness(DuoHarnessOptions::default());
    h.client.start();
    h.settle();
    h.config(3, false, "portrait");
    h.push_description(0);
    assert_eq!(h.decoders.borrow().len(), 1);
    h.client.set_duo_panels(Some(h.panels.clone()));
    assert!(h.feeds.borrow()[0].signal.is_aborted(), "the primary feed stops");
    h.settle();
    assert_eq!(h.sockets.borrow().len(), 1, "HID is not replaced");
    for (index, id) in [(1usize, 1u32), (2usize, 3u32)] {
        let url = h.feeds.borrow()[index].url.clone();
        let parsed = url::Url::parse(&url).expect("url");
        assert!(parsed.path().ends_with(&format!("/helper/duo/panel/{id}/stream.avcc")), "{}", parsed.path());
        // Panel feeds go through the same proxy grant as the primary stream.
        let params: std::collections::HashMap<_, _> = parsed.query_pairs().into_owned().collect();
        assert_eq!(params.get("t").map(String::as_str), Some("tok"));
        assert_eq!(params.get("host").map(String::as_str), Some("peer-1"));
    }
    h.push_description(1);
    h.push_description(2);
    assert_eq!(h.decoders.borrow().len(), 3);
    let inner = h.frame("inner");
    // The superseded primary decoder can no longer paint.
    h.output(0, h.frame("stale"));
    assert!(h.presented.borrow().is_empty());
    // The inactive cover's shutdown frame is dropped.
    h.output(1, h.frame("cover-blank"));
    assert!(h.covers.borrow().is_empty());
    assert!(h.presented.borrow().is_empty());
    h.output(2, inner.clone());
    assert_eq!(*h.inners.borrow(), vec![inner.clone()]);
    assert_eq!(*h.presented.borrow(), vec![inner], "the flat canvas keeps the active display");
    h.config(1, false, "portrait");
    h.output(2, h.frame("inner-blank"));
    assert_eq!(h.inners.borrow().len(), 1);
    let cover = h.frame("cover");
    h.output(1, cover.clone());
    assert_eq!(*h.covers.borrow(), vec![cover]);
    // Detaching closes the panels and resumes the primary video.
    h.client.set_duo_panels(None);
    assert!(h.feeds.borrow()[1].signal.is_aborted());
    assert!(h.feeds.borrow()[2].signal.is_aborted());
    h.settle();
    {
        let feeds = h.feeds.borrow();
        assert!(!feeds[3].url.contains("/panel/"));
    }
    h.output(1, h.frame("late"));
    assert_eq!(h.covers.borrow().len(), 1);
    h.client.stop();
    assert!(h.feeds.borrow()[3].signal.is_aborted());
    assert!(h.sockets.borrow()[0].closed());
}

/// ts: with physical orientation one elected feed runs, and a display election reopens only video
#[test]
fn with_physical_orientation_one_elected_feed_runs_and_a_display_election_reopens_only_video() {
    let h = duo_harness(DuoHarnessOptions::default());
    h.client.start();
    h.settle();
    h.config(1, true, "portrait");
    h.client.set_duo_panels(Some(h.panels.clone()));
    h.settle();
    assert_eq!(h.feeds.borrow().len(), 2, "one active feed replaces the primary");
    assert!(!h.feeds.borrow()[1].url.contains("/panel/"));
    h.push_description(1);
    let elected = h.frame("elected-cover");
    h.last_decoder().output(elected.clone());
    assert_eq!(*h.presented.borrow(), vec![elected], "the main sink owns elected frames");
    assert!(h.covers.borrow().is_empty());
    h.config(3, true, "portrait");
    assert!(h.feeds.borrow()[1].signal.is_aborted());
    h.settle();
    assert_eq!(h.feeds.borrow().len(), 3);
    h.push_description(2);
    let before = h.presented.borrow().len();
    let previous_decoder = h.decoders.borrow().len() - 2;
    h.output(previous_decoder, h.frame("old-election"));
    assert_eq!(h.presented.borrow().len(), before, "the former display cannot paint after handoff");
    // Duplicate native readback does not reconnect.
    h.config(3, true, "portrait");
    h.settle();
    assert_eq!(h.feeds.borrow().len(), 3);
    assert_eq!(h.sockets.borrow().len(), 1);
    h.client.stop();
}

/// ts: a display feed that cannot be decoded or is not served hands the 3D view back without failing the stream
#[test]
fn a_display_feed_that_cannot_be_decoded_or_is_not_served_hands_the_3d_view_back_without_failing_the_stream() {
    let h = duo_harness(DuoHarnessOptions::default());
    h.client.start();
    h.settle();
    h.config(3, false, "portrait");
    h.set_supported(false);
    h.client.set_duo_panels(Some(h.panels.clone()));
    h.settle();
    h.push_description(1);
    assert!(h.last_unavailable().unwrap_or_default().contains("cannot decode"));
    h.client.set_duo_panels(None);
    h.set_panel_status(404);
    h.set_supported(true);
    h.client.set_duo_panels(Some(h.panels.clone()));
    h.settle();
    assert!(h.last_unavailable().unwrap_or_default().contains("does not provide fixed Duo"));
    assert!(!h.statuses.borrow().contains(&DeviceStreamStatus::Error), "the primary stream keeps running");
    assert_eq!(h.sockets.borrow().len(), 1);
    h.client.stop();
}

/// ts: display feeds attached before the first primary frame bring the stream live
#[test]
fn display_feeds_attached_before_the_first_primary_frame_bring_the_stream_live() {
    let h = duo_harness(DuoHarnessOptions::default());
    h.client.start();
    h.settle();
    h.config(3, false, "portrait");
    h.client.set_duo_panels(Some(h.panels.clone()));
    h.settle();
    h.push_description(2);
    assert!(!h.statuses.borrow().contains(&DeviceStreamStatus::Streaming));
    h.last_decoder().output(h.frame("inner"));
    assert_eq!(h.last_status(), Some(DeviceStreamStatus::Streaming));
    h.client.stop();
}

/// ts: panels attach only to a hinged simulator, and raw touches skip the rotation remap
#[test]
fn panels_attach_only_to_a_hinged_simulator_and_raw_touches_skip_the_rotation_remap() {
    let h = duo_harness(DuoHarnessOptions::default());
    h.client.start();
    h.settle();
    h.client.set_duo_panels(Some(h.panels.clone()));
    h.settle();
    assert_eq!(h.feeds.borrow().len(), 1, "no hinge report yet: the primary feed stays");
    h.config(3, false, "landscape_left");
    h.client.send_raw_touch("begin", 0.2, 0.7);
    h.client.send_touch("begin", 0.2, 0.7);
    let touches: Vec<Value> = h.sockets.borrow()[0]
        .sent()
        .iter()
        .filter_map(|item| match item {
            aiden_devices::client::SocketSend::Binary(bytes)
                if bytes.first() == Some(&aiden_devices::client::IOS_MSG_TOUCH) =>
            {
                serde_json::from_slice(&bytes[1..]).ok()
            }
            _ => None,
        })
        .collect();
    assert_eq!(touches[0], json!({ "type": "begin", "x": 0.2, "y": 0.7 }));
    // The flat path remaps a rotated portrait framebuffer; the Duo's 3D path already mapped it.
    assert_ne!(touches[1], touches[0]);
    h.client.stop();
}

/// ts: each display feed opens with a freshly minted grant, and a refused feed renews only itself
#[test]
fn each_display_feed_opens_with_a_freshly_minted_grant_and_a_refused_feed_renews_only_itself() {
    let h = duo_harness(DuoHarnessOptions { grants: true });
    h.client.start();
    h.settle();
    h.config(3, false, "portrait");
    // Opening Duo 3D after the parent grant's minute must not present the parent's grant.
    h.refused.borrow_mut().insert("tok".to_string());
    h.client.set_duo_panels(Some(h.panels.clone()));
    h.settle();
    assert_eq!(h.panel_tokens(), vec!["fresh-1", "fresh-1"]);

    // The proxy refuses the feeds' grant: the feeds renew themselves and the parent session stays.
    h.refused.borrow_mut().insert("fresh-2".to_string());
    h.client.set_duo_panels(None);
    h.client.set_duo_panels(Some(h.panels.clone()));
    h.settle();
    // fresh-2 was refused before any body was served; the renewed feeds stream on fresh-3.
    assert_eq!(h.mint.minted.get(), 3);
    assert_eq!(h.panel_tokens()[2..], ["fresh-3".to_string(), "fresh-3".to_string()]);
    assert_eq!(h.unauthorized(), 0);
    assert_eq!(h.sockets.borrow().len(), 1);
    assert!(!h.sockets.borrow()[0].closed());
    assert!(h.unavailable.borrow().is_empty());

    // Refused again right after renewing, the feed hands the 3D view back; the parent still runs.
    for index in 4..=12 {
        h.refused.borrow_mut().insert(format!("fresh-{index}"));
    }
    h.client.set_duo_panels(None);
    h.client.set_duo_panels(Some(h.panels.clone()));
    h.settle();
    assert!(h.last_unavailable().unwrap_or_default().contains("refused access"));
    assert_eq!(h.unauthorized(), 0);
    assert!(!h.sockets.borrow()[0].closed());
    h.client.stop();
}

/// ts: detaching the display feeds resumes the primary video with a fresh grant
#[test]
fn detaching_the_display_feeds_resumes_the_primary_video_with_a_fresh_grant() {
    let h = duo_harness(DuoHarnessOptions { grants: true });
    h.client.start();
    h.settle();
    h.config(3, false, "portrait");
    h.client.set_duo_panels(Some(h.panels.clone()));
    h.settle();
    // By the time the 3D view closes, the parent's original grant has expired.
    h.refused.borrow_mut().insert("tok".to_string());
    h.client.set_duo_panels(None);
    h.settle();
    let url = h.feeds.borrow().last().map(|feed| feed.url.clone()).expect("primary feed");
    assert!(!url.contains("/panel/"));
    assert_eq!(token_of(&url), "fresh-2");
    assert_eq!(h.unauthorized(), 0);
    assert_eq!(h.sockets.borrow().len(), 1);
    h.client.stop();
}
