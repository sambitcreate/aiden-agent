//! port-of: main/services/bot-computers/restore-image-download.test.ts

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_computers::restore_image_download::{
    DiskSpaceProbe, RestoreImageDownloader, RestoreImageDownloaderOptions, RestoreImagePhase, RestoreImageSpec,
};
use aiden_bot_computers::types::BotComputerErrorCode;
use async_trait::async_trait;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    IgnoreRange,
    CutAfterHalf,
    Oversize,
    Unsatisfiable,
    Tampered,
    Redirect,
    Stall,
}

struct ServerState {
    mode: Mode,
    ranges: Vec<Option<String>>,
    body: Vec<u8>,
}

struct FixedDisk(u64);

#[async_trait]
impl DiskSpaceProbe for FixedDisk {
    async fn free_disk_bytes(&self, _dir: &Path) -> u64 {
        self.0
    }
}

fn make_body() -> Vec<u8> {
    let mut b = vec![0u8; 256 * 1024];
    for (i, byte) in b.iter_mut().enumerate() {
        *byte = ((i * 31 + 17) & 0xff) as u8;
    }
    b
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn start_server(state: Arc<Mutex<ServerState>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let state = Arc::clone(&state);
            std::thread::spawn(move || handle_conn(stream, state));
        }
    });
    format!("http://127.0.0.1:{port}/UniversalMac_26.6.2_25G83_Restore.ipsw")
}

fn handle_conn(mut stream: std::net::TcpStream, state: Arc<Mutex<ServerState>>) {
    let mut req_buf = [0u8; 4096];
    let n = stream.read(&mut req_buf).unwrap_or(0);
    let req = String::from_utf8_lossy(&req_buf[..n]);
    let range = req.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.eq_ignore_ascii_case("range").then(|| v.trim().to_owned())
    });
    let (mode, body) = {
        let mut st = state.lock().unwrap();
        st.ranges.push(range.clone());
        (st.mode, st.body.clone())
    };
    if mode == Mode::Redirect {
        let _ = stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/elsewhere.ipsw\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    }
    let parsed_start = range
        .as_deref()
        .and_then(|r| r.strip_prefix("bytes="))
        .and_then(|r| r.strip_suffix('-'))
        .and_then(|s| s.parse::<usize>().ok());
    if mode == Mode::Unsatisfiable && parsed_start.is_some() {
        let _ =
            stream.write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    }
    let start = if mode != Mode::IgnoreRange { parsed_start.unwrap_or(0) } else { 0 };
    let mut payload = match mode {
        Mode::Oversize => {
            let mut p = body.clone();
            p.extend(std::iter::repeat_n(1u8, 4096));
            p
        }
        Mode::Tampered => {
            let mut p = body.clone();
            for b in &mut p[1000..2000] {
                *b = 0;
            }
            p
        }
        _ => body,
    };
    if start > payload.len() {
        payload.clear();
    }
    let total_len = payload.len();
    let slice = &payload[start.min(total_len)..];
    let header = if start > 0 {
        format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
            slice.len(),
            start,
            total_len.saturating_sub(1),
            total_len
        )
    } else {
        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", slice.len())
    };
    let _ = stream.write_all(header.as_bytes());
    match mode {
        Mode::Stall => {
            let _ = stream.write_all(&slice[..1024.min(slice.len())]);
            let _ = stream.flush();
            let _ = std::sync::mpsc::channel::<()>().1.recv_timeout(Duration::from_secs(5));
        }
        Mode::CutAfterHalf => {
            let half = slice.len() / 2;
            let _ = stream.write_all(&slice[..half]);
            let _ = stream.flush();
        }
        _ => {
            let _ = stream.write_all(slice);
            let _ = stream.flush();
        }
    }
}

fn make_downloader(dir: &Path, url: String, body: &[u8], free_disk: u64) -> RestoreImageDownloader {
    RestoreImageDownloader::new(RestoreImageDownloaderOptions {
        dir: dir.to_path_buf(),
        image: RestoreImageSpec {
            version: "26.6.2".to_owned(),
            build: "25G83".to_owned(),
            url,
            bytes: body.len() as u64,
            sha256: sha256_hex(body),
        },
        disk_probe: Arc::new(FixedDisk(free_disk)),
        reserve_bytes: 1024,
        connect_timeout: Duration::from_secs(2),
        stall_timeout: Duration::from_millis(300),
        progress_interval: Duration::from_millis(0),
        fetcher: None,
    })
    .unwrap()
}

/// ts: a whole download is verified and kept under its build name, owner-only
#[tokio::test]
async fn a_whole_download_is_verified_and_kept_under_its_build_name_owner_only() {
    let body = make_body();
    let state = Arc::new(Mutex::new(ServerState { mode: Mode::Normal, ranges: Vec::new(), body: body.clone() }));
    let url = start_server(Arc::clone(&state));
    let dir = tempfile::tempdir().unwrap();
    let dl = make_downloader(&dir.path().join("restore-images"), url, &body, 1_000_000_000_000);
    let phases = Arc::new(Mutex::new(Vec::new()));
    let p_cb = Arc::clone(&phases);
    let file = dl.download(Some(Arc::new(move |p| p_cb.lock().unwrap().push(p.phase)))).await.unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), body);
    assert_eq!(file.file_name().and_then(|s| s.to_str()), Some("UniversalMac_25G83_Restore.ipsw"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert!(!dl.partial_path().exists());
    let ph = phases.lock().unwrap();
    assert!(ph.contains(&RestoreImagePhase::Downloading));
    assert_eq!(ph.last(), Some(&RestoreImagePhase::Verifying));
}

/// ts: an interrupted download keeps its partial and resumes with Range
#[tokio::test]
async fn an_interrupted_download_keeps_its_partial_and_resumes_with_range() {
    let body = make_body();
    let state = Arc::new(Mutex::new(ServerState { mode: Mode::CutAfterHalf, ranges: Vec::new(), body: body.clone() }));
    let url = start_server(Arc::clone(&state));
    let dir = tempfile::tempdir().unwrap();
    let dl = make_downloader(&dir.path().join("restore-images"), url, &body, 1_000_000_000_000);
    let err = dl.download(None).await.unwrap_err();
    assert_eq!(err.code, BotComputerErrorCode::DownloadFailed);
    let kept = dl.partial_bytes();
    assert!(kept > 0 && kept < body.len() as u64);
    state.lock().unwrap().mode = Mode::Normal;
    let file = dl.download(None).await.unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), body);
    assert_eq!(state.lock().unwrap().ranges.last().unwrap().as_deref(), Some(format!("bytes={kept}-").as_str()));
}

/// ts: a server that ignores Range restarts from zero, and 416 verifies the partial
#[tokio::test]
async fn a_server_that_ignores_range_restarts_from_zero_and_416_verifies_the_partial() {
    let body = make_body();
    let st1 = Arc::new(Mutex::new(ServerState { mode: Mode::IgnoreRange, ranges: Vec::new(), body: body.clone() }));
    let url1 = start_server(Arc::clone(&st1));
    let dir1 = tempfile::tempdir().unwrap();
    let rdir1 = dir1.path().join("restore-images");
    std::fs::create_dir_all(&rdir1).unwrap();
    let dl1 = make_downloader(&rdir1, url1, &body, 1_000_000_000_000);
    std::fs::write(dl1.partial_path(), &body[..5000]).unwrap();
    assert_eq!(std::fs::read(dl1.download(None).await.unwrap()).unwrap(), body);

    let st2 = Arc::new(Mutex::new(ServerState { mode: Mode::Unsatisfiable, ranges: Vec::new(), body: body.clone() }));
    let url2 = start_server(Arc::clone(&st2));
    let dir2 = tempfile::tempdir().unwrap();
    let rdir2 = dir2.path().join("restore-images");
    std::fs::create_dir_all(&rdir2).unwrap();
    let dl2 = make_downloader(&rdir2, url2, &body, 1_000_000_000_000);
    std::fs::write(dl2.partial_path(), &body).unwrap();
    assert_eq!(std::fs::read(dl2.download(None).await.unwrap()).unwrap(), body);
}

/// ts: a tampered download is refused and deleted; an oversize one is cut off
#[tokio::test]
async fn a_tampered_download_is_refused_and_deleted_an_oversize_one_is_cut_off() {
    let body = make_body();
    let st1 = Arc::new(Mutex::new(ServerState { mode: Mode::Tampered, ranges: Vec::new(), body: body.clone() }));
    let url1 = start_server(st1);
    let dir1 = tempfile::tempdir().unwrap();
    let dl1 = make_downloader(&dir1.path().join("restore-images"), url1, &body, 1_000_000_000_000);
    assert!(dl1.download(None).await.unwrap_err().message.contains("didn't match"));
    assert!(!dl1.partial_path().exists());
    assert!(!dl1.final_path().exists());

    let st2 = Arc::new(Mutex::new(ServerState { mode: Mode::Oversize, ranges: Vec::new(), body: body.clone() }));
    let url2 = start_server(st2);
    let dir2 = tempfile::tempdir().unwrap();
    let dl2 = make_downloader(&dir2.path().join("restore-images"), url2, &body, 1_000_000_000_000);
    assert!(dl2.download(None).await.unwrap_err().message.contains("larger than expected"));
    assert!(!dl2.partial_path().exists());
}

/// ts: low disk space is reported before anything is downloaded
#[tokio::test]
async fn low_disk_space_is_reported_before_anything_is_downloaded() {
    let body = make_body();
    let st = Arc::new(Mutex::new(ServerState { mode: Mode::Normal, ranges: Vec::new(), body: body.clone() }));
    let url = start_server(Arc::clone(&st));
    let dir = tempfile::tempdir().unwrap();
    let dl = make_downloader(&dir.path().join("restore-images"), url, &body, 1000);
    assert_eq!(dl.download(None).await.unwrap_err().code, BotComputerErrorCode::LowDisk);
    assert!(st.lock().unwrap().ranges.is_empty());
    assert_eq!(dl.required_free_bytes(), body.len() as u64 + 1024);
}

/// ts: a redirect is refused: only the pinned URL is fetched
#[tokio::test]
async fn a_redirect_is_refused_only_the_pinned_url_is_fetched() {
    let body = make_body();
    let st = Arc::new(Mutex::new(ServerState { mode: Mode::Redirect, ranges: Vec::new(), body: body.clone() }));
    let url = start_server(Arc::clone(&st));
    let dir = tempfile::tempdir().unwrap();
    let dl = make_downloader(&dir.path().join("restore-images"), url, &body, 1_000_000_000_000);
    assert_eq!(dl.download(None).await.unwrap_err().code, BotComputerErrorCode::DownloadFailed);
    assert_eq!(st.lock().unwrap().ranges.len(), 1);
}

/// ts: cancel keeps the partial, concurrent calls share one download, and remove deletes it
#[tokio::test]
async fn cancel_keeps_the_partial_concurrent_calls_share_one_download_and_remove_deletes_it() {
    let body = make_body();
    let st = Arc::new(Mutex::new(ServerState { mode: Mode::Stall, ranges: Vec::new(), body: body.clone() }));
    let url = start_server(Arc::clone(&st));
    let dir = tempfile::tempdir().unwrap();
    let dl = make_downloader(&dir.path().join("restore-images"), url, &body, 1_000_000_000_000);
    let d1 = dl.clone();
    let d2 = dl.clone();
    let f1 = tokio::spawn(async move { d1.download(None).await });
    let f2 = tokio::spawn(async move { d2.download(None).await });
    tokio::time::sleep(Duration::from_millis(120)).await;
    dl.cancel();
    let e1 = f1.await.unwrap().unwrap_err();
    let e2 = f2.await.unwrap().unwrap_err();
    assert_eq!(e1.code, BotComputerErrorCode::Cancelled);
    assert_eq!(e2.code, BotComputerErrorCode::Cancelled);
    assert_eq!(st.lock().unwrap().ranges.len(), 1);
    assert_eq!(dl.partial_bytes(), 1024);
    dl.remove().await;
    assert_eq!(dl.partial_bytes(), 0);
}

/// ts: a stalled download stops with a resumable message
#[tokio::test]
async fn a_stalled_download_stops_with_a_resumable_message() {
    let body = make_body();
    let st = Arc::new(Mutex::new(ServerState { mode: Mode::Stall, ranges: Vec::new(), body: body.clone() }));
    let url = start_server(st);
    let dir = tempfile::tempdir().unwrap();
    let dl = make_downloader(&dir.path().join("restore-images"), url, &body, 1_000_000_000_000);
    let err = dl.download(None).await.unwrap_err();
    assert!(err.message.contains("stalled"), "{}", err.message);
    assert_eq!(dl.partial_bytes(), 1024);
}
