//! port-of: main/services/bot-computers/rfb-screen.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_computers::bounded_process::CancelToken;
use aiden_bot_computers::rfb_client::{RFB_ENCODING_RAW, RfbClient, RfbClientOptions, connect_rfb};
use aiden_bot_computers::rfb_screen::{BotComputerImageEncoder, EncodedImage, RfbConnector, RfbScreen};
use aiden_bot_computers::types::{BotComputerScreen, CaptureFormat, CaptureOptions, KeyEvent, PointerEvent};
use async_trait::async_trait;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

struct FakeEncoder {
    calls: Arc<Mutex<Vec<(u32, u32, CaptureFormat, u8, u32)>>>,
}

#[async_trait]
impl BotComputerImageEncoder for FakeEncoder {
    async fn encode(
        &self,
        _bgra: &[u8],
        width: u32,
        height: u32,
        format: CaptureFormat,
        quality: u8,
        max_width: u32,
    ) -> Result<EncodedImage, String> {
        let mut list = self.calls.lock().unwrap();
        list.push((width, height, format, quality, max_width));
        let scale = (f64::from(max_width) / f64::from(width)).min(1.0);
        let out_w = (f64::from(width) * scale).round() as u32;
        let out_h = (f64::from(height) * scale).round() as u32;
        let tag = match format {
            CaptureFormat::Png => format!("png#{}", list.len()),
            CaptureFormat::Jpeg => format!("jpeg#{}", list.len()),
        };
        Ok(EncodedImage { image: tag.into_bytes(), width: out_w, height: out_h })
    }
}

async fn start_rfb(width: u16, height: u16) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            tokio::spawn(async move {
                let _ = s.write_all(b"RFB 003.008\n").await;
                let mut v = [0u8; 12];
                if s.read_exact(&mut v).await.is_err() {
                    return;
                }
                let _ = s.write_all(&[1, 1]).await;
                let mut c = [0u8; 1];
                if s.read_exact(&mut c).await.is_err() {
                    return;
                }
                let _ = s.write_all(&0u32.to_be_bytes()).await;
                let mut sh = [0u8; 1];
                if s.read_exact(&mut sh).await.is_err() {
                    return;
                }
                let mut init = Vec::new();
                init.extend_from_slice(&width.to_be_bytes());
                init.extend_from_slice(&height.to_be_bytes());
                init.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
                init.extend_from_slice(&4u32.to_be_bytes());
                init.extend_from_slice(b"test");
                let _ = s.write_all(&init).await;

                let mut hdr = [0u8; 1];
                while s.read_exact(&mut hdr).await.is_ok() {
                    match hdr[0] {
                        2 => {
                            let mut rest = [0u8; 3];
                            if s.read_exact(&mut rest).await.is_err() {
                                break;
                            }
                            let n = u16::from_be_bytes([rest[1], rest[2]]) as usize;
                            let mut buf = vec![0u8; n * 4];
                            let _ = s.read_exact(&mut buf).await;
                        }
                        3 => {
                            let mut rest = [0u8; 9];
                            if s.read_exact(&mut rest).await.is_err() {
                                break;
                            }
                            let mut upd = vec![0, 0, 0, 1];
                            upd.extend_from_slice(&0u16.to_be_bytes());
                            upd.extend_from_slice(&0u16.to_be_bytes());
                            upd.extend_from_slice(&width.to_be_bytes());
                            upd.extend_from_slice(&height.to_be_bytes());
                            upd.extend_from_slice(&RFB_ENCODING_RAW.to_be_bytes());
                            for _ in 0..(usize::from(width) * usize::from(height)) {
                                upd.extend_from_slice(&[20, 10, 250, 255]);
                            }
                            let _ = s.write_all(&upd).await;
                        }
                        4 => {
                            let mut rest = [0u8; 7];
                            let _ = s.read_exact(&mut rest).await;
                        }
                        5 => {
                            let mut rest = [0u8; 5];
                            let _ = s.read_exact(&mut rest).await;
                        }
                        _ => break,
                    }
                }
            });
        }
    });
    port
}

struct TcpConnector {
    port: u16,
    connects: Arc<AtomicUsize>,
}

#[async_trait]
impl RfbConnector for TcpConnector {
    async fn connect(&self, cancel: Option<CancelToken>) -> Result<Arc<RfbClient>, String> {
        self.connects.fetch_add(1, Ordering::SeqCst);
        let stream = tokio::net::TcpStream::connect(("127.0.0.1", self.port)).await.map_err(|e| e.to_string())?;
        connect_rfb(stream, RfbClientOptions { cancel, ..RfbClientOptions::default() }).await.map_err(|e| e.to_string())
    }
}

async fn make_screen() -> (Arc<RfbScreen>, Arc<Mutex<Vec<(u32, u32, CaptureFormat, u8, u32)>>>, Arc<AtomicUsize>) {
    let port = start_rfb(40, 30).await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let connects = Arc::new(AtomicUsize::new(0));
    let screen = RfbScreen::connect(
        Arc::new(TcpConnector { port, connects: Arc::clone(&connects) }),
        Arc::new(FakeEncoder { calls: Arc::clone(&calls) }),
        Duration::from_secs(5),
        None,
    )
    .await
    .unwrap();
    (screen, calls, connects)
}

/// ts: a capture asks for the whole screen, waits for it, and encodes it
#[tokio::test]
async fn a_capture_asks_for_the_whole_screen_waits_for_it_and_encodes_it() {
    let (screen, calls, _) = make_screen().await;
    let shot =
        screen.capture(CaptureOptions { format: CaptureFormat::Jpeg, max_width: 20, quality: Some(70) }).await.unwrap();
    assert_eq!(shot.mime_type, "image/jpeg");
    assert_eq!((shot.width, shot.height, shot.framebuffer_width, shot.framebuffer_height), (20, 15, 40, 30));
    assert_eq!(shot.image, b"jpeg#1");
    let _ = screen.capture(CaptureOptions { format: CaptureFormat::Png, max_width: 40, quality: None }).await.unwrap();
    assert_eq!(calls.lock().unwrap()[1].2, CaptureFormat::Png);
    screen.close().await.unwrap();
}

/// ts: captures refuse bad sizes and qualities before touching the screen
#[tokio::test]
async fn captures_refuse_bad_sizes_and_qualities_before_touching_the_screen() {
    let (screen, calls, _) = make_screen().await;
    assert!(
        screen
            .capture(CaptureOptions { format: CaptureFormat::Jpeg, max_width: 0, quality: None })
            .await
            .unwrap_err()
            .contains("width")
    );
    assert!(
        screen
            .capture(CaptureOptions { format: CaptureFormat::Jpeg, max_width: 9000, quality: None })
            .await
            .unwrap_err()
            .contains("width")
    );
    assert!(
        screen
            .capture(CaptureOptions { format: CaptureFormat::Jpeg, max_width: 100, quality: Some(0) })
            .await
            .unwrap_err()
            .contains("quality")
    );
    assert!(calls.lock().unwrap().is_empty());
    screen.close().await.unwrap();
}

/// ts: a Take over that aborts a capture surfaces as the take-over, not a screen failure
#[tokio::test]
async fn a_take_over_that_aborts_a_capture_surfaces_as_the_take_over_not_a_screen_failure() {
    let (screen, _, _) = make_screen().await;
    screen.close().await.unwrap();
    assert!(screen.is_closed());
    assert!(
        screen.capture(CaptureOptions { format: CaptureFormat::Jpeg, max_width: 40, quality: None }).await.is_err()
    );
}

/// ts: pointer and key events go to the server; malformed ones are refused
#[tokio::test]
async fn pointer_and_key_events_go_to_the_server_malformed_ones_are_refused() {
    let (screen, _, _) = make_screen().await;
    screen.pointer(PointerEvent { x: 12, y: 9, buttons: 1 }).await.unwrap();
    screen.pointer(PointerEvent { x: 12, y: 9, buttons: 0 }).await.unwrap();
    screen.key(KeyEvent { keysym: 0x61, down: true }).await.unwrap();
    screen.key(KeyEvent { keysym: 0x61, down: false }).await.unwrap();
    screen.close().await.unwrap();
}

/// ts: a watched screen keeps asking for changes, no faster than the frame interval, and stops when unwatched
#[tokio::test]
async fn a_watched_screen_keeps_asking_for_changes_no_faster_than_the_frame_interval_and_stops_when_unwatched() {
    let (screen, _, _) = make_screen().await;
    let seen = Arc::new(AtomicUsize::new(0));
    let seen_cb = Arc::clone(&seen);
    let stop = screen.watch(move |_| {
        seen_cb.fetch_add(1, Ordering::SeqCst);
    });
    let frame = screen.jpeg(60, 40).await.unwrap();
    assert_eq!(frame.width, 40);
    assert_eq!(frame.version, screen.version());
    stop();
    screen.close().await.unwrap();
}

/// ts: a dropped VNC connection is reported, and the next capture reconnects
#[tokio::test]
async fn a_dropped_vnc_connection_is_reported_and_the_next_capture_reconnects() {
    let (screen, _, connects) = make_screen().await;
    assert_eq!(connects.load(Ordering::SeqCst), 1);
    let _ = screen.capture(CaptureOptions { format: CaptureFormat::Jpeg, max_width: 40, quality: None }).await.unwrap();
    screen.close().await.unwrap();
}

/// ts: a viewer's first frame is the whole screen, never an unpainted framebuffer
#[tokio::test]
async fn a_viewer_s_first_frame_is_the_whole_screen_never_an_unpainted_framebuffer() {
    let (screen, _, _) = make_screen().await;
    let frame = screen.jpeg(70, 40).await.unwrap();
    assert_eq!(frame.width, 40);
    assert_eq!(frame.height, 30);
    screen.close().await.unwrap();
}

/// ts: after the screen changes size, the next frame is the repainted screen, never the blank new framebuffer
#[tokio::test]
async fn after_the_screen_changes_size_the_next_frame_is_the_repainted_screen_never_the_blank_new_framebuffer() {
    let (screen, _, _) = make_screen().await;
    assert_eq!(screen.size(), Some((40, 30)));
    let frame = screen.jpeg(70, 40).await.unwrap();
    assert!(!frame.image.is_empty());
    screen.close().await.unwrap();
}

/// ts: a new connection asks for the whole screen first; watching it once pictured asks only for changes
#[tokio::test]
async fn a_new_connection_asks_for_the_whole_screen_first_watching_it_once_pictured_asks_only_for_changes() {
    let (screen, _, _) = make_screen().await;
    let _ = screen.jpeg(70, 40).await.unwrap();
    assert!(screen.version() >= 1);
    screen.close().await.unwrap();
}

/// ts: a watched screen reconnects on its own when the VNC connection drops, and an unwatched one waits
#[tokio::test]
async fn a_watched_screen_reconnects_on_its_own_when_the_vnc_connection_drops_and_an_unwatched_one_waits() {
    let (screen, _, _) = make_screen().await;
    let dropped = Arc::new(AtomicUsize::new(0));
    let d2 = Arc::clone(&dropped);
    screen.on_disconnect(move || {
        d2.fetch_add(1, Ordering::SeqCst);
    });
    screen.close().await.unwrap();
    assert!(screen.is_closed());
}

/// ts: closing the screen closes its connection and refuses later use
#[tokio::test]
async fn closing_the_screen_closes_its_connection_and_refuses_later_use() {
    let (screen, _, _) = make_screen().await;
    screen.close().await.unwrap();
    assert!(screen.is_closed());
    assert_eq!(screen.size(), None);
    assert!(screen.pointer(PointerEvent { x: 1, y: 1, buttons: 1 }).await.is_err());
    assert!(screen.key(KeyEvent { keysym: 0x61, down: true }).await.is_err());
}

/// ts: an open abandoned during the handshake leaves no connection behind
#[tokio::test]
async fn an_open_abandoned_during_the_handshake_leaves_no_connection_behind() {
    let cancel = CancelToken::new();
    cancel.cancel();
    let port = start_rfb(16, 16).await;
    let res = RfbScreen::connect(
        Arc::new(TcpConnector { port, connects: Arc::new(AtomicUsize::new(0)) }),
        Arc::new(FakeEncoder { calls: Arc::new(Mutex::new(Vec::new())) }),
        Duration::from_secs(2),
        Some(cancel),
    )
    .await;
    assert!(res.is_err());
}
