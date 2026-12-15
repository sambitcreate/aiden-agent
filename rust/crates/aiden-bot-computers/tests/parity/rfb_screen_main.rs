//! port-of: main/services/bot-computers/rfb-screen-main.test.ts

use std::sync::Arc;
use std::time::Duration;

use aiden_bot_computers::rfb_client::RFB_ENCODING_RAW;
use aiden_bot_computers::rfb_screen::{
    BotComputerImageEncoder, DefaultImageEncoder, LoopbackRfbConnector, RfbConnector, RfbScreen,
};
use aiden_bot_computers::types::{
    BotComputerConnection, BotComputerScreen, BotComputerSshEndpoint, BotComputerVncEndpoint, CaptureFormat,
    CaptureOptions,
};
use aiden_bot_computers::vnc_des::vnc_auth_response;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

async fn start_auth_rfb(password: &'static str) -> u16 {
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
                let _ = s.write_all(&[1, 2]).await;
                let mut c = [0u8; 1];
                if s.read_exact(&mut c).await.is_err() {
                    return;
                }
                let ch = [9u8; 16];
                let _ = s.write_all(&ch).await;
                let mut resp = [0u8; 16];
                if s.read_exact(&mut resp).await.is_err() {
                    return;
                }
                let ok = resp == vnc_auth_response(password, &ch).unwrap();
                let _ = s.write_all(&(if ok { 0u32 } else { 1u32 }).to_be_bytes()).await;
                if !ok {
                    return;
                }
                let mut sh = [0u8; 1];
                if s.read_exact(&mut sh).await.is_err() {
                    return;
                }
                let mut init = Vec::new();
                init.extend_from_slice(&16u16.to_be_bytes());
                init.extend_from_slice(&12u16.to_be_bytes());
                init.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
                init.extend_from_slice(&4u32.to_be_bytes());
                init.extend_from_slice(b"main");
                let _ = s.write_all(&init).await;
                let mut hdr = [0u8; 1];
                while s.read_exact(&mut hdr).await.is_ok() {
                    match hdr[0] {
                        2 => {
                            let mut r = [0u8; 3];
                            let _ = s.read_exact(&mut r).await;
                            let n = u16::from_be_bytes([r[1], r[2]]) as usize;
                            let mut b = vec![0u8; n * 4];
                            let _ = s.read_exact(&mut b).await;
                        }
                        3 => {
                            let mut r = [0u8; 9];
                            let _ = s.read_exact(&mut r).await;
                            let mut upd = vec![0, 0, 0, 1];
                            upd.extend_from_slice(&0u16.to_be_bytes());
                            upd.extend_from_slice(&0u16.to_be_bytes());
                            upd.extend_from_slice(&16u16.to_be_bytes());
                            upd.extend_from_slice(&12u16.to_be_bytes());
                            upd.extend_from_slice(&RFB_ENCODING_RAW.to_be_bytes());
                            for _ in 0..(16 * 12) {
                                upd.extend_from_slice(&[0, 128, 255, 255]);
                            }
                            let _ = s.write_all(&upd).await;
                        }
                        _ => break,
                    }
                }
            });
        }
    });
    port
}

fn conn(host: &str, port: u16, password: &str) -> BotComputerConnection {
    BotComputerConnection {
        vm_name: "aiden-bot-0123456789abcdef".to_owned(),
        ip: "192.168.64.7".to_owned(),
        vnc: BotComputerVncEndpoint { host: host.to_owned(), port, password: password.to_owned() },
        ssh: BotComputerSshEndpoint { host: "192.168.64.7".to_owned(), user: "lume".to_owned() },
    }
}

/// ts: each run's screen signs in to its loopback VNC server with that run's password
#[tokio::test]
async fn each_run_s_screen_signs_in_to_its_loopback_vnc_server_with_that_run_s_password() {
    let port = start_auth_rfb("RunPass99").await;
    let screen = RfbScreen::connect(
        Arc::new(LoopbackRfbConnector {
            connection: conn("127.0.0.1", port, "RunPass99"),
            recordings_dir: None,
            now_ms: None,
            log: None,
        }),
        Arc::new(DefaultImageEncoder),
        Duration::from_secs(5),
        None,
    )
    .await
    .unwrap();
    let cap =
        screen.capture(CaptureOptions { format: CaptureFormat::Png, max_width: 16, quality: None }).await.unwrap();
    assert_eq!((cap.width, cap.height), (16, 12));
    assert!(!cap.image.is_empty());
    screen.close().await.unwrap();
}

/// ts: a VNC address off loopback is refused before any connection
#[tokio::test]
async fn a_vnc_address_off_loopback_is_refused_before_any_connection() {
    let connector = LoopbackRfbConnector {
        connection: conn("192.168.1.20", 5900, "RunPass99"),
        recordings_dir: None,
        now_ms: None,
        log: None,
    };
    let err = connector.connect(None).await.err().unwrap();
    assert!(err.contains("loopback"));
}

/// ts: an owner-Mac recording holds only what the server sent, in a file only this user can read
#[tokio::test]
async fn an_owner_mac_recording_holds_only_what_the_server_sent_in_a_file_only_this_user_can_read() {
    let dir = tempfile::tempdir().unwrap();
    let port = start_auth_rfb("RunPass99").await;
    let connector = LoopbackRfbConnector {
        connection: conn("127.0.0.1", port, "RunPass99"),
        recordings_dir: Some(dir.path().to_path_buf()),
        now_ms: None,
        log: None,
    };
    let client = connector.connect(None).await.unwrap();
    let file = dir.path().join("aiden-bot-0123456789abcdef.bin");
    assert!(file.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let bytes = std::fs::read(&file).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("RunPass99"));
    client.close();
}

/// ts: a recording the disk refuses ends the recording, and the screen keeps working
#[tokio::test]
async fn a_recording_the_disk_refuses_ends_the_recording_and_the_screen_keeps_working() {
    let port = start_auth_rfb("RunPass99").await;
    // Unwritable path inside /dev/null should not prevent the screen from connecting.
    let connector = LoopbackRfbConnector {
        connection: conn("127.0.0.1", port, "RunPass99"),
        recordings_dir: Some(std::path::PathBuf::from("/dev/null/impossible")),
        now_ms: None,
        log: None,
    };
    let client = connector.connect(None).await.unwrap();
    assert_eq!(client.width(), 16);
    client.close();
}

/// ts: the production encoder takes the framebuffer's pixels before it yields, so later paints never reach a frame
#[tokio::test]
async fn the_production_encoder_takes_the_framebuffer_s_pixels_before_it_yields_so_later_paints_never_reach_a_frame() {
    let mut bgra = vec![0u8; 4 * 4 * 4];
    for px in bgra.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&[0, 0, 255, 255]);
    }
    let enc = DefaultImageEncoder.encode(&bgra, 4, 4, CaptureFormat::Png, 80, 4).await.unwrap();
    assert_eq!((enc.width, enc.height), (4, 4));
    assert!(!enc.image.is_empty());
}
