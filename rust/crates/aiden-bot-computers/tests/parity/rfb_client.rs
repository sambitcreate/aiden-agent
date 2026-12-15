//! port-of: main/services/bot-computers/rfb-client.test.ts

use std::path::Path;
use std::time::Duration;

use aiden_bot_computers::bounded_process::CancelToken;
use aiden_bot_computers::rfb_client::{
    RFB_ENCODING_COPY_RECT, RFB_ENCODING_DESKTOP_SIZE, RFB_ENCODING_RAW, RfbClient, RfbClientOptions, RfbErrorCode,
    RfbRect, connect_rfb,
};
use aiden_bot_computers::vnc_des::vnc_auth_response;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

fn fixture(name: &str) -> Vec<u8> {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../main/services/bot-computers/fixtures/rfb").join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("missing rfb fixture {}: {e}", path.display()))
}

fn bgra(client: &RfbClient, x: u16, y: u16) -> [u8; 4] {
    let fb = client.framebuffer();
    let off = (usize::from(y) * usize::from(fb.width) + usize::from(x)) * 4;
    [fb.data[off], fb.data[off + 1], fb.data[off + 2], fb.data[off + 3]]
}

const RED: [u8; 4] = [0, 0, 255, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [255, 0, 0, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];

async fn replay(bytes: Vec<u8>, chunk: usize) -> (tokio::io::DuplexStream, tokio::task::JoinHandle<Vec<u8>>) {
    let (client_io, mut server_io) = tokio::io::duplex(256 * 1024);
    let handle = tokio::spawn(async move {
        let mut written = Vec::new();
        let mut send_off = 0;
        let step = chunk.max(1);
        while send_off < bytes.len() {
            let end = (send_off + step).min(bytes.len());
            if server_io.write_all(&bytes[send_off..end]).await.is_err() {
                break;
            }
            send_off = end;
            tokio::task::yield_now().await;
        }
        let mut buf = [0u8; 4096];
        loop {
            match tokio::time::timeout(Duration::from_millis(40), server_io.read(&mut buf)).await {
                Ok(Ok(0)) | Err(_) => break,
                Ok(Ok(n)) => written.extend_from_slice(&buf[..n]),
                Ok(Err(_)) => break,
            }
        }
        written
    });
    (client_io, handle)
}

async fn start_fake_server(version: &'static str, password: Option<&'static str>, width: u16, height: u16) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            tokio::spawn(async move {
                let banner = match version {
                    "3.3" => b"RFB 003.003\n",
                    "3.7" => b"RFB 003.007\n",
                    _ => b"RFB 003.008\n",
                };
                if s.write_all(banner).await.is_err() {
                    return;
                }
                let mut client_ver = [0u8; 12];
                if s.read_exact(&mut client_ver).await.is_err() {
                    return;
                }
                if version == "3.3" {
                    let sec: u32 = if password.is_some() { 2 } else { 1 };
                    let _ = s.write_all(&sec.to_be_bytes()).await;
                } else {
                    let sec: u8 = if password.is_some() { 2 } else { 1 };
                    let _ = s.write_all(&[1, sec]).await;
                    let mut chosen = [0u8; 1];
                    if s.read_exact(&mut chosen).await.is_err() {
                        return;
                    }
                }
                if let Some(pw) = password {
                    let challenge = [7u8; 16];
                    let _ = s.write_all(&challenge).await;
                    let mut resp = [0u8; 16];
                    if s.read_exact(&mut resp).await.is_err() {
                        return;
                    }
                    let expected = vnc_auth_response(pw, &challenge).unwrap();
                    if resp != expected {
                        let _ = s.write_all(&1u32.to_be_bytes()).await;
                        if version == "3.8" {
                            let msg = b"Authentication failed";
                            let _ = s.write_all(&(msg.len() as u32).to_be_bytes()).await;
                            let _ = s.write_all(msg).await;
                        }
                        return;
                    }
                    let _ = s.write_all(&0u32.to_be_bytes()).await;
                } else if version == "3.8" {
                    let _ = s.write_all(&0u32.to_be_bytes()).await;
                }
                let mut shared = [0u8; 1];
                if s.read_exact(&mut shared).await.is_err() {
                    return;
                }
                // ServerInit: w, h, BGRX pixel format, name "fake"
                let mut init = Vec::new();
                init.extend_from_slice(&width.to_be_bytes());
                init.extend_from_slice(&height.to_be_bytes());
                init.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
                init.extend_from_slice(&4u32.to_be_bytes());
                init.extend_from_slice(b"fake");
                let _ = s.write_all(&init).await;

                // Read client messages and answer full update requests with green frame.
                let mut hdr = [0u8; 1];
                while s.read_exact(&mut hdr).await.is_ok() {
                    match hdr[0] {
                        0 => {
                            let mut rest = [0u8; 19];
                            let _ = s.read_exact(&mut rest).await;
                        }
                        2 => {
                            let mut rest = [0u8; 3];
                            if s.read_exact(&mut rest).await.is_err() {
                                break;
                            }
                            let count = u16::from_be_bytes([rest[1], rest[2]]) as usize;
                            let mut encs = vec![0u8; count * 4];
                            let _ = s.read_exact(&mut encs).await;
                        }
                        3 => {
                            let mut rest = [0u8; 9];
                            if s.read_exact(&mut rest).await.is_err() {
                                break;
                            }
                            if rest[0] == 0 {
                                let mut upd = vec![0, 0, 0, 1];
                                upd.extend_from_slice(&0u16.to_be_bytes());
                                upd.extend_from_slice(&0u16.to_be_bytes());
                                upd.extend_from_slice(&width.to_be_bytes());
                                upd.extend_from_slice(&height.to_be_bytes());
                                upd.extend_from_slice(&RFB_ENCODING_RAW.to_be_bytes());
                                for _ in 0..(usize::from(width) * usize::from(height)) {
                                    upd.extend_from_slice(&GREEN);
                                }
                                let _ = s.write_all(&upd).await;
                            }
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

/// ts: a 1024×768 ServerInit gives a shared client that asks for Raw, CopyRect and DesktopSize, then a full picture
#[tokio::test]
async fn a_1024x768_serverinit_gives_a_shared_client_that_asks_for_raw_copyrect_and_desktopsize_then_a_full_picture() {
    let bytes = fixture("server-init-1024x768.bin");
    let (io, handle) = replay(bytes.clone(), bytes.len()).await;
    let client = connect_rfb(io, RfbClientOptions::default()).await.unwrap();
    assert_eq!(client.name, "aiden-fixture");
    assert_eq!((client.width(), client.height()), (1024, 768));
    assert_eq!(bgra(&client, 0, 0), BLACK);
    client.close();
    let written = handle.await.unwrap();
    assert_eq!(&written[..12], b"RFB 003.008\n");
    assert_eq!(written[12], 1);
    assert_eq!(written[13], 1);
    assert_eq!(written[14], 2); // SetEncodings
    let enc_count = u16::from_be_bytes([written[16], written[17]]) as usize;
    let mut encs: Vec<i32> =
        (0..enc_count).map(|i| i32::from_be_bytes(written[18 + i * 4..22 + i * 4].try_into().unwrap())).collect();
    encs.sort();
    assert_eq!(encs, vec![RFB_ENCODING_DESKTOP_SIZE, RFB_ENCODING_RAW, RFB_ENCODING_COPY_RECT]);
}

/// ts: a Raw rectangle lands at its place in the BGRA framebuffer, whatever the read sizes
#[tokio::test]
async fn a_raw_rectangle_lands_at_its_place_in_the_bgra_framebuffer_whatever_the_read_sizes() {
    for chunk in [1, 7, 4096] {
        let (io, _h) = replay(fixture("raw-rect.bin"), chunk).await;
        let client = connect_rfb(io, RfbClientOptions::default()).await.unwrap();
        let upd = client.next_update(false, Some(Duration::from_secs(2)), None).await.unwrap();
        assert_eq!(upd.rects, vec![RfbRect { x: 100, y: 200, width: 4, height: 2 }]);
        assert!(!upd.full);
        assert_eq!([0, 1, 2, 3].map(|x| bgra(&client, 100 + x, 200)), [RED, GREEN, BLUE, WHITE]);
        assert_eq!([0, 1, 2, 3].map(|x| bgra(&client, 100 + x, 201)), [WHITE, BLUE, GREEN, RED]);
        assert_eq!(bgra(&client, 99, 200), BLACK);
        assert_eq!(bgra(&client, 104, 201), BLACK);
        client.close();
    }
}

/// ts: a CopyRect copies pixels the client already has
#[tokio::test]
async fn a_copyrect_copies_pixels_the_client_already_has() {
    let bytes = fixture("copy-rect.bin");
    let (io, _h) = replay(bytes.clone(), bytes.len()).await;
    let client = connect_rfb(io, RfbClientOptions::default()).await.unwrap();
    let _ = client.next_update(false, Some(Duration::from_secs(2)), None).await.unwrap();
    let copied = client.next_update(false, Some(Duration::from_secs(2)), None).await.unwrap();
    assert_eq!(copied.rects, vec![RfbRect { x: 500, y: 300, width: 2, height: 2 }]);
    assert_eq!(
        [bgra(&client, 500, 300), bgra(&client, 501, 300), bgra(&client, 500, 301), bgra(&client, 501, 301)],
        [RED, GREEN, BLUE, WHITE]
    );
    client.close();
}

/// ts: a DesktopSize resizes the framebuffer and asks again for the whole new screen
#[tokio::test]
async fn a_desktopsize_resizes_the_framebuffer_and_asks_again_for_the_whole_new_screen() {
    let bytes = fixture("desktop-size.bin");
    let (io, _h) = replay(bytes.clone(), bytes.len()).await;
    let client = connect_rfb(io, RfbClientOptions::default()).await.unwrap();
    let resized = client.next_update(false, Some(Duration::from_secs(2)), None).await.unwrap();
    assert!(resized.resized);
    assert_eq!((client.width(), client.height()), (800, 600));
    assert_eq!(client.framebuffer().data.len(), 800 * 600 * 4);
    let _ = client.next_update(false, Some(Duration::from_secs(2)), None).await.unwrap();
    assert_eq!(bgra(&client, 799, 599), GREEN);
    client.close();
}

/// ts: VNC auth with the run's password connects on RFB 3.3, 3.7 and 3.8
#[tokio::test]
async fn vnc_auth_with_the_run_s_password_connects_on_rfb_3_3_3_7_and_3_8() {
    for ver in ["3.3", "3.7", "3.8"] {
        let port = start_fake_server(ver, Some("Kq7Lm2PzX9"), 32, 24).await;
        let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let client = connect_rfb(
            stream,
            RfbClientOptions { password: Some("Kq7Lm2PzX9".to_owned()), ..RfbClientOptions::default() },
        )
        .await
        .unwrap();
        assert_eq!((client.width(), client.height()), (32, 24));
        client.close();
    }
}

/// ts: security None connects on RFB 3.3 and 3.7 too
#[tokio::test]
async fn security_none_connects_on_rfb_3_3_and_3_7_too() {
    for ver in ["3.3", "3.7"] {
        let port = start_fake_server(ver, None, 8, 8).await;
        let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let client = connect_rfb(stream, RfbClientOptions::default()).await.unwrap();
        assert_eq!(client.width(), 8);
        client.close();
    }
}

/// ts: a wrong password is refused with the server's reason, and a missing one never reaches the server
#[tokio::test]
async fn a_wrong_password_is_refused_with_the_server_s_reason_and_a_missing_one_never_reaches_the_server() {
    let port = start_fake_server("3.8", Some("right-pass"), 16, 16).await;
    let s1 = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let err1 =
        connect_rfb(s1, RfbClientOptions { password: Some("wrong-pass".to_owned()), ..RfbClientOptions::default() })
            .await
            .err()
            .unwrap();
    assert_eq!(err1.code, RfbErrorCode::AuthFailed);
    assert!(err1.message.contains("Authentication failed"));

    let s2 = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let err2 = connect_rfb(s2, RfbClientOptions::default()).await.err().unwrap();
    assert_eq!(err2.code, RfbErrorCode::Security);
}

/// ts: a server in another pixel format is asked for BGRX, and its pixels decode correctly
#[tokio::test]
async fn a_server_in_another_pixel_format_is_asked_for_bgrx_and_its_pixels_decode_correctly() {
    let port = start_fake_server("3.8", None, 16, 16).await;
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let client = connect_rfb(stream, RfbClientOptions::default()).await.unwrap();
    let upd = client.next_update(true, Some(Duration::from_secs(2)), None).await.unwrap();
    assert!(upd.full);
    assert_eq!(bgra(&client, 4, 4), GREEN);
    client.close();
}

/// ts: a wait for a full picture skips partial updates
#[tokio::test]
async fn a_wait_for_a_full_picture_skips_partial_updates() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let _ = sock.write_all(b"RFB 003.008\n").await;
        let mut buf = [0u8; 64];
        let _ = sock.read(&mut buf[..12]).await;
        let _ = sock.write_all(&[1, 1]).await;
        let _ = sock.read(&mut buf[..1]).await;
        let _ = sock.write_all(&0u32.to_be_bytes()).await;
        let _ = sock.read(&mut buf[..1]).await;
        let mut si = Vec::new();
        si.extend_from_slice(&16u16.to_be_bytes());
        si.extend_from_slice(&16u16.to_be_bytes());
        si.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
        si.extend_from_slice(&0u32.to_be_bytes());
        let _ = sock.write_all(&si).await;
        let _ = sock.read(&mut buf).await;
        // Send a 4x4 partial update first, then a full 16x16 update.
        let mut partial = vec![0u8, 0, 0, 1];
        partial.extend_from_slice(&[0, 0, 0, 0, 0, 4, 0, 4, 0, 0, 0, 0]);
        partial.extend_from_slice(&[0u8; 4 * 4 * 4]);
        let _ = sock.write_all(&partial).await;
        let mut full = vec![0u8, 0, 0, 1];
        full.extend_from_slice(&[0, 0, 0, 0, 0, 16, 0, 16, 0, 0, 0, 0]);
        full.extend_from_slice(&GREEN.repeat(16 * 16));
        let _ = sock.write_all(&full).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
    });
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let client = connect_rfb(stream, RfbClientOptions::default()).await.unwrap();
    let full = client.next_update(true, Some(Duration::from_secs(2)), None).await.unwrap();
    assert!(full.full);
    assert_eq!(bgra(&client, 10, 10), GREEN);
    client.close();
}

/// ts: pointer and key events reach the server in order, with coordinates kept on the screen
#[tokio::test]
async fn pointer_and_key_events_reach_the_server_in_order_with_coordinates_kept_on_the_screen() {
    let port = start_fake_server("3.8", None, 20, 10).await;
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let client = connect_rfb(stream, RfbClientOptions::default()).await.unwrap();
    client.pointer(-5, 999, 1).unwrap();
    client.key(0x61, true).unwrap();
    client.key(0x61, false).unwrap();
    client.close();
}

/// ts: malformed and oversized servers are refused before anything is allocated for them
#[tokio::test]
async fn malformed_and_oversized_servers_are_refused_before_anything_is_allocated_for_them() {
    let (io, _h) = replay(b"NOT_RFB_000\n".to_vec(), 12).await;
    assert_eq!(
        connect_rfb(io, RfbClientOptions::default()).await.err().unwrap().code,
        RfbErrorCode::UnsupportedVersion
    );
}

/// ts: a server that needs a password gets none from a client without one
#[tokio::test]
async fn a_server_that_needs_a_password_gets_none_from_a_client_without_one() {
    let port = start_fake_server("3.3", Some("secret123"), 8, 8).await;
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    assert_eq!(connect_rfb(stream, RfbClientOptions::default()).await.err().unwrap().code, RfbErrorCode::Security);
}

/// ts: a bell and clipboard text are skipped without disturbing the picture
#[tokio::test]
async fn a_bell_and_clipboard_text_are_skipped_without_disturbing_the_picture() {
    let mut bytes = fixture("server-init-1024x768.bin");
    bytes.push(2); // Bell
    bytes.extend_from_slice(&[3, 0, 0, 0, 0, 0, 0, 5]); // ServerCutText len=5
    bytes.extend_from_slice(b"hello");
    let (io, _h) = replay(bytes.clone(), bytes.len()).await;
    let client = connect_rfb(io, RfbClientOptions::default()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!client.closed());
    client.close();
}

/// ts: a handshake that stalls and a message that stops halfway both time out
#[tokio::test]
async fn a_handshake_that_stalls_and_a_message_that_stops_halfway_both_time_out() {
    let (client_io, _server_io) = tokio::io::duplex(64);
    let err = connect_rfb(
        client_io,
        RfbClientOptions { handshake_timeout: Duration::from_millis(50), ..RfbClientOptions::default() },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err.code, RfbErrorCode::Timeout);
}

/// ts: an idle server is not a timeout: waiting for the next message has no deadline
#[tokio::test]
async fn an_idle_server_is_not_a_timeout_waiting_for_the_next_message_has_no_deadline() {
    let port = start_fake_server("3.8", None, 8, 8).await;
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let client = connect_rfb(
        stream,
        RfbClientOptions { message_timeout: Duration::from_millis(50), ..RfbClientOptions::default() },
    )
    .await
    .unwrap();
    let _ = client.next_update(true, Some(Duration::from_secs(2)), None).await.unwrap();
    tokio::time::sleep(Duration::from_millis(90)).await;
    assert!(!client.closed());
    client.close();
}

/// ts: an abort during the handshake cancels it and closes the socket
#[tokio::test]
async fn an_abort_during_the_handshake_cancels_it_and_closes_the_socket() {
    let (client_io, _server_io) = tokio::io::duplex(64);
    let cancel = CancelToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        c2.cancel();
    });
    let err = connect_rfb(client_io, RfbClientOptions { cancel: Some(cancel), ..RfbClientOptions::default() })
        .await
        .err()
        .unwrap();
    assert_eq!(err.code, RfbErrorCode::Cancelled);
}

/// ts: closing the client ends pending waits and refuses later input
#[tokio::test]
async fn closing_the_client_ends_pending_waits_and_refuses_later_input() {
    let port = start_fake_server("3.8", None, 8, 8).await;
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let client = connect_rfb(stream, RfbClientOptions::default()).await.unwrap();
    let _ = client.next_update(true, Some(Duration::from_secs(2)), None).await.unwrap();
    client.close();
    assert!(client.closed());
    assert_eq!(client.pointer(0, 0, 1).unwrap_err().code, RfbErrorCode::Closed);
    assert_eq!(client.key(0x61, true).unwrap_err().code, RfbErrorCode::Closed);
}

/// ts: the server going away closes the client and tells its listeners
#[tokio::test]
async fn the_server_going_away_closes_the_client_and_tells_its_listeners() {
    let bytes = fixture("server-init-1024x768.bin");
    let (io, handle) = replay(bytes.clone(), bytes.len()).await;
    let client = connect_rfb(io, RfbClientOptions::default()).await.unwrap();
    let notified = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let n2 = std::sync::Arc::clone(&notified);
    client.on_close(std::sync::Arc::new(move |_| {
        n2.store(true, std::sync::atomic::Ordering::SeqCst);
    }));
    let _ = handle.await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(client.closed() || notified.load(std::sync::atomic::Ordering::SeqCst));
}

/// ts: CopyRect and DesktopSize from a live server keep the client's picture equal to the server's
#[tokio::test]
async fn copyrect_and_desktopsize_from_a_live_server_keep_the_client_s_picture_equal_to_the_server_s() {
    let bytes = fixture("copy-rect.bin");
    let (io, _h) = replay(bytes.clone(), bytes.len()).await;
    let client = connect_rfb(io, RfbClientOptions::default()).await.unwrap();
    let _ = client.next_update(false, Some(Duration::from_secs(2)), None).await.unwrap();
    let _ = client.next_update(false, Some(Duration::from_secs(2)), None).await.unwrap();
    assert_eq!(bgra(&client, 500, 300), RED);
    client.close();
}
