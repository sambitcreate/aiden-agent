//! Parity tests for `main/services/local-speech-downloads.test.ts`.
//! port-of: main/services/local-speech-downloads.test.ts

use std::fs;
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use aiden_voice::local_speech::catalog::{ArchiveFormat, SpeechCapabilities, SpeechModelFamily};
use aiden_voice::local_speech::downloads::{
    DownloadModelSpec, DownloadPhase, LocalModelDownloadStatus, SpeechModelManager, SpeechModelManagerOptions,
    disk_failure_message, extract_failure_message, partial_download_bytes,
};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    IgnoreRange,
    WrongOffset,
    CutAfterHalf,
    Stall,
    Oversize,
    Unsatisfiable,
    Short,
}

struct ServerState {
    mode: Mode,
    requests: Vec<Option<String>>,
    /// Stalled connections the app has closed.
    closed: usize,
}

struct TestServer {
    url: String,
    state: Arc<Mutex<ServerState>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl TestServer {
    /// Waits for the app to close the connection the server left hanging.
    fn assert_stalled_connection_closed(&self) {
        let started = std::time::Instant::now();
        while self.state.lock().unwrap().closed == 0 {
            assert!(started.elapsed() < Duration::from_secs(10), "the download left its connection open");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Unblock accept()
        let _ = std::net::TcpStream::connect(
            self.url.trim_start_matches("http://").split('/').next().unwrap_or("127.0.0.1:0"),
        );
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn serve(bytes: Vec<u8>, initial_mode: Mode) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local_addr");
    let state = Arc::new(Mutex::new(ServerState { mode: initial_mode, requests: Vec::new(), closed: 0 }));
    let stop = Arc::new(AtomicBool::new(false));
    let state_clone = Arc::clone(&state);
    let stop_clone = Arc::clone(&stop);

    let handle = thread::spawn(move || {
        while !stop_clone.load(Ordering::SeqCst) {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            if stop_clone.load(Ordering::SeqCst) {
                break;
            }
            let bytes_clone = bytes.clone();
            let st_clone = Arc::clone(&state_clone);
            let stop_conn = Arc::clone(&stop_clone);
            thread::spawn(move || {
                let mut req_buf = [0u8; 4096];
                let Ok(n) = stream.read(&mut req_buf) else {
                    return;
                };
                let req_str = String::from_utf8_lossy(&req_buf[..n]);
                let range_hdr = req_str.lines().find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("range").then(|| v.trim().to_string())
                });

                let mode = {
                    let mut st = st_clone.lock().unwrap();
                    st.requests.push(range_hdr.clone());
                    st.mode
                };

                let parsed_start = range_hdr
                    .as_deref()
                    .and_then(|r| r.strip_prefix("bytes=")?.strip_suffix('-')?.parse::<usize>().ok());
                let mut start = if mode == Mode::IgnoreRange { 0 } else { parsed_start.unwrap_or(0) };
                if mode == Mode::WrongOffset
                    && let Some(ps) = parsed_start
                {
                    start = ps.saturating_sub(10);
                }
                if mode == Mode::Unsatisfiable && parsed_start.is_some() {
                    let _ = stream.write_all(
                        b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    return;
                }

                let mut body = bytes_clone;
                if mode == Mode::Oversize {
                    body.extend_from_slice(&[0u8; 10]);
                }
                let slice = &body[start.min(body.len())..];

                if mode == Mode::Short {
                    let half = &slice[..slice.len() / 2];
                    let status = if start > 0 { "206 Partial Content" } else { "200 OK" };
                    let cr = if start > 0 {
                        format!(
                            "Content-Range: bytes {}-{}/{}\r\n",
                            start,
                            start + half.len().saturating_sub(1),
                            body.len()
                        )
                    } else {
                        String::new()
                    };
                    let hdr =
                        format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n{cr}Connection: close\r\n\r\n", half.len());
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(half);
                    return;
                }

                let status = if start > 0 { "206 Partial Content" } else { "200 OK" };
                let cr = if start > 0 {
                    format!("Content-Range: bytes {}-{}/{}\r\n", start, body.len().saturating_sub(1), body.len())
                } else {
                    String::new()
                };
                let hdr =
                    format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n{cr}Connection: close\r\n\r\n", slice.len());
                let _ = stream.write_all(hdr.as_bytes());

                if mode == Mode::Stall {
                    let _ = stream.write_all(&slice[..100.min(slice.len())]);
                    let _ = stream.flush();
                    // Hold socket open until client closes or read returns EOF/error.
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
                    let mut drain = [0u8; 16];
                    let timed_out = stream.read(&mut drain).is_err_and(|err| {
                        matches!(err.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)
                    });
                    if !timed_out {
                        st_clone.lock().unwrap().closed += 1;
                    }
                    let _ = &stop_conn;
                    return;
                }
                if mode == Mode::CutAfterHalf {
                    let _ = stream.write_all(&slice[..slice.len() / 2]);
                    let _ = stream.flush();
                    return;
                }
                let _ = stream.write_all(slice);
                let _ = stream.flush();
            });
        }
    });

    TestServer { url: format!("http://{addr}/fixture.tar.bz2"), state, stop, handle: Some(handle) }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn fixture_archive() -> (Vec<u8>, String) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("sherpa-onnx-fixture");
    fs::create_dir_all(top.join("test_wavs")).unwrap();
    fs::write(top.join("model.int8.onnx"), vec![7u8; 200_000]).unwrap();
    fs::write(top.join("tokens.txt"), "a 0\nb 1\n").unwrap();
    fs::write(top.join("test_wavs").join("0.wav"), vec![1u8; 1000]).unwrap();
    fs::write(top.join("model.onnx"), vec![2u8; 5000]).unwrap();
    let archive = dir.path().join("fixture.tar.bz2");
    let status = Command::new("tar")
        .args(["-cjf"])
        .arg(&archive)
        .arg("-C")
        .arg(dir.path())
        .arg("sherpa-onnx-fixture")
        .status()
        .expect("run tar");
    assert!(status.success());
    let bytes = fs::read(&archive).unwrap();
    let hash = sha256_hex(&bytes);
    (bytes, hash)
}

fn fixture_spec(url: &str, bytes: u64, sha256: &str) -> DownloadModelSpec {
    DownloadModelSpec {
        id: "fixture".to_string(),
        name: "Fixture".to_string(),
        description: "x".to_string(),
        family: SpeechModelFamily::SenseVoice,
        url: url.to_string(),
        bytes,
        sha256: sha256.to_string(),
        format: ArchiveFormat::TarBz2,
        files: vec![
            ("model".to_string(), "model.int8.onnx".to_string()),
            ("tokens".to_string(), "tokens.txt".to_string()),
        ],
        languages: vec!["en".to_string()],
        capabilities: SpeechCapabilities {
            auto_detect: false,
            language_hint: false,
            translate_to_english: false,
            max_window_seconds: Some(30),
        },
        accuracy: 0.5,
        speed: 0.5,
        recommended: true,
        quant: None,
        has_host_restriction: false,
    }
}

/// ts: installs a verified archive and prunes files outside the spec
#[test]
fn installs_a_verified_archive_and_prunes_files_outside_the_spec() {
    let (bytes, sha256) = fixture_archive();
    let server = serve(bytes.clone(), Mode::Normal);
    let root = tempfile::tempdir().unwrap();
    let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
    opts.catalog = Some(vec![fixture_spec(&server.url, bytes.len() as u64, &sha256)]);
    let manager = SpeechModelManager::new(opts);
    manager.download_model("fixture").unwrap();
    assert!(manager.is_model_installed("fixture"));
    let mut files: Vec<String> = fs::read_dir(root.path().join("fixture"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    assert_eq!(files, vec!["model.int8.onnx", "tokens.txt"]);
}

/// ts: a hash mismatch deletes the partial and reports corruption
#[test]
fn a_hash_mismatch_deletes_the_partial_and_reports_corruption() {
    let (bytes, _) = fixture_archive();
    let server = serve(bytes.clone(), Mode::Normal);
    let root = tempfile::tempdir().unwrap();
    let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
    opts.catalog = Some(vec![fixture_spec(&server.url, bytes.len() as u64, &"0".repeat(64))]);
    let manager = SpeechModelManager::new(opts);
    let err = manager.download_model("fixture").unwrap_err();
    assert!(err.to_ascii_lowercase().contains("corrupted"), "{err}");
    assert!(!manager.is_model_installed("fixture"));
    assert!(!root.path().join(".partial/fixture.tar.bz2.part").exists());
}

/// ts: an interrupted download resumes with Range after a relaunch
#[test]
fn an_interrupted_download_resumes_with_range_after_a_relaunch() {
    let (bytes, sha256) = fixture_archive();
    let server = serve(bytes.clone(), Mode::CutAfterHalf);
    let root = tempfile::tempdir().unwrap();
    let make_mgr = || {
        let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
        opts.catalog = Some(vec![fixture_spec(&server.url, bytes.len() as u64, &sha256)]);
        SpeechModelManager::new(opts)
    };
    assert!(make_mgr().download_model("fixture").is_err());
    let partial = fs::metadata(root.path().join(".partial/fixture.tar.bz2.part")).unwrap().len();
    assert!(partial > 0 && partial < bytes.len() as u64);
    server.state.lock().unwrap().mode = Mode::Normal;
    let second = make_mgr();
    second.download_model("fixture").unwrap();
    let last_req = server.state.lock().unwrap().requests.last().cloned().flatten();
    assert_eq!(last_req.as_deref(), Some(format!("bytes={partial}-").as_str()));
    assert!(second.is_model_installed("fixture"));
}

/// ts: a server that ignores Range restarts from zero and still verifies
#[test]
fn a_server_that_ignores_range_restarts_from_zero_and_still_verifies() {
    let (bytes, sha256) = fixture_archive();
    let server = serve(bytes.clone(), Mode::CutAfterHalf);
    let root = tempfile::tempdir().unwrap();
    let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
    opts.catalog = Some(vec![fixture_spec(&server.url, bytes.len() as u64, &sha256)]);
    let manager = SpeechModelManager::new(opts);
    assert!(manager.download_model("fixture").is_err());
    server.state.lock().unwrap().mode = Mode::IgnoreRange;
    manager.download_model("fixture").unwrap();
    assert!(manager.is_model_installed("fixture"));
}

/// ts: a 206 at the wrong offset discards the partial and restarts
#[test]
fn a_206_at_the_wrong_offset_discards_the_partial_and_restarts() {
    let (bytes, sha256) = fixture_archive();
    let server = serve(bytes.clone(), Mode::CutAfterHalf);
    let root = tempfile::tempdir().unwrap();
    let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
    opts.catalog = Some(vec![fixture_spec(&server.url, bytes.len() as u64, &sha256)]);
    let manager = SpeechModelManager::new(opts);
    assert!(manager.download_model("fixture").is_err());
    server.state.lock().unwrap().mode = Mode::WrongOffset;
    let err = manager.download_model("fixture").unwrap_err();
    assert!(err.to_ascii_lowercase().contains("restart") || err.to_ascii_lowercase().contains("try again"), "{err}");
    server.state.lock().unwrap().mode = Mode::Normal;
    manager.download_model("fixture").unwrap();
    assert!(manager.is_model_installed("fixture"));
}

/// ts: an oversize stream is cut and rejected
#[test]
fn an_oversize_stream_is_cut_and_rejected() {
    let (bytes, sha256) = fixture_archive();
    let server = serve(bytes.clone(), Mode::Oversize);
    let root = tempfile::tempdir().unwrap();
    let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
    opts.catalog = Some(vec![fixture_spec(&server.url, bytes.len() as u64, &sha256)]);
    let manager = SpeechModelManager::new(opts);
    let err = manager.download_model("fixture").unwrap_err();
    assert!(err.to_ascii_lowercase().contains("size") || err.to_ascii_lowercase().contains("corrupted"), "{err}");
}

/// ts: a stalled stream aborts with a retryable error
#[test]
fn a_stalled_stream_aborts_with_a_retryable_error() {
    let (bytes, sha256) = fixture_archive();
    let server = serve(bytes.clone(), Mode::Stall);
    let root = tempfile::tempdir().unwrap();
    let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
    opts.catalog = Some(vec![fixture_spec(&server.url, bytes.len() as u64, &sha256)]);
    opts.stall_timeout = Duration::from_millis(200);
    let manager = SpeechModelManager::new(opts);
    let err = manager.download_model("fixture").unwrap_err();
    assert!(err.to_ascii_lowercase().contains("stalled"), "{err}");
    assert!(root.path().join(".partial/fixture.tar.bz2.part").exists());
    server.assert_stalled_connection_closed();
}

/// ts: progress passes through verify before extract
#[test]
fn progress_passes_through_verify_before_extract() {
    let (bytes, sha256) = fixture_archive();
    let server = serve(bytes.clone(), Mode::Normal);
    let root = tempfile::tempdir().unwrap();
    let phases: Arc<Mutex<Vec<DownloadPhase>>> = Arc::new(Mutex::new(Vec::new()));
    let phases_cb = Arc::clone(&phases);
    let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
    opts.catalog = Some(vec![fixture_spec(&server.url, bytes.len() as u64, &sha256)]);
    opts.progress = Some(Arc::new(move |p| {
        let mut guard = phases_cb.lock().unwrap();
        if guard.last() != Some(&p.phase) {
            guard.push(p.phase);
        }
    }));
    let manager = SpeechModelManager::new(opts);
    manager.download_model("fixture").unwrap();
    assert_eq!(*phases.lock().unwrap(), vec![DownloadPhase::Download, DownloadPhase::Verify, DownloadPhase::Extract]);
}

/// ts: replacing an installed model keeps it when the swap fails, and swaps it cleanly otherwise
#[test]
fn replacing_an_installed_model_keeps_it_when_swap_fails_and_swaps_cleanly_otherwise() {
    let (bytes, sha256) = fixture_archive();
    let server = serve(bytes.clone(), Mode::Normal);
    let root = tempfile::tempdir().unwrap();
    let fail_swap = Arc::new(AtomicBool::new(false));
    let installed = root.path().join("fixture");
    let fail_clone = Arc::clone(&fail_swap);
    let installed_clone = installed.clone();

    let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
    opts.catalog = Some(vec![fixture_spec(&server.url, bytes.len() as u64, &sha256)]);
    opts.rename = Some(Arc::new(move |from: &Path, to: &Path| {
        if fail_clone.load(Ordering::SeqCst) && from.to_string_lossy().ends_with(".extracting") && to == installed_clone
        {
            return Err(io::Error::other("EIO: i/o error, rename"));
        }
        fs::rename(from, to)
    }));
    let manager = SpeechModelManager::new(opts);
    manager.download_model("fixture").unwrap();
    let tokens_before = fs::read_to_string(installed.join("tokens.txt")).unwrap();

    fail_swap.store(true, Ordering::SeqCst);
    let err = manager.download_model("fixture").unwrap_err();
    assert!(err.contains("EIO"), "{err}");
    assert!(manager.is_model_installed("fixture"));
    assert_eq!(fs::read_to_string(installed.join("tokens.txt")).unwrap(), tokens_before);
    let non_partial: Vec<String> = fs::read_dir(root.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n != ".partial")
        .collect();
    assert_eq!(non_partial, vec!["fixture"]);

    fail_swap.store(false, Ordering::SeqCst);
    manager.download_model("fixture").unwrap();
    assert!(manager.is_model_installed("fixture"));
    let non_partial_after: Vec<String> = fs::read_dir(root.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n != ".partial")
        .collect();
    assert_eq!(non_partial_after, vec!["fixture"]);
}

/// ts: cleanupLeftovers removes stale staging and unknown partials
#[test]
fn cleanup_leftovers_removes_stale_staging_and_unknown_partials() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join(".partial")).unwrap();
    fs::write(root.path().join(".partial/gone.tar.bz2.part"), "x").unwrap();
    fs::write(root.path().join(".partial/fixture.tar.bz2.part"), "12345").unwrap();
    fs::write(root.path().join(".partial/big.tar.bz2.part"), "x".repeat(11)).unwrap();
    fs::create_dir_all(root.path().join("fixture.extracting")).unwrap();
    fs::create_dir_all(root.path().join(".fixture.staging-123")).unwrap();
    fs::create_dir_all(root.path().join("fixture")).unwrap();
    fs::write(root.path().join("fixture/tokens.txt"), "new").unwrap();
    fs::create_dir_all(root.path().join("fixture.replaced-1700000000000")).unwrap();
    fs::write(root.path().join("fixture.replaced-1700000000000/tokens.txt"), "old").unwrap();
    fs::create_dir_all(root.path().join("big.replaced-1700000000000")).unwrap();
    fs::write(root.path().join("big.replaced-1700000000000/tokens.txt"), "kept").unwrap();

    let mut big = fixture_spec("http://127.0.0.1:1/y", 10, &"0".repeat(64));
    big.id = "big".to_string();
    let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
    opts.catalog = Some(vec![fixture_spec("http://127.0.0.1:1/x", 10, &"0".repeat(64)), big]);
    let manager = SpeechModelManager::new(opts);
    manager.cleanup_leftovers().unwrap();

    assert!(!root.path().join(".partial/gone.tar.bz2.part").exists());
    assert!(!root.path().join(".partial/big.tar.bz2.part").exists());
    assert_eq!(fs::read_to_string(root.path().join(".partial/fixture.tar.bz2.part")).unwrap(), "12345");
    assert!(!root.path().join("fixture.extracting").exists());
    assert!(!root.path().join(".fixture.staging-123").exists());
    assert!(!root.path().join("fixture.replaced-1700000000000").exists());
    assert_eq!(fs::read_to_string(root.path().join("fixture/tokens.txt")).unwrap(), "new");
    assert!(!root.path().join("big.replaced-1700000000000").exists());
    assert_eq!(fs::read_to_string(root.path().join("big/tokens.txt")).unwrap(), "kept");
}

/// ts: listModels projects catalog metadata and derived size labels
#[test]
fn list_models_projects_catalog_metadata_and_derived_size_labels() {
    let root = tempfile::tempdir().unwrap();
    let manager = SpeechModelManager::new(SpeechModelManagerOptions::new(root.path().to_path_buf()));
    let models = manager.list_models();
    let v3 = models.iter().find(|m| m.id == "parakeet-v3").expect("parakeet-v3");
    assert_eq!(v3.size_label, "487 MB");
    assert_eq!(v3.quant, "int8");
    assert!(!v3.installed);
    assert!(v3.capabilities.auto_detect);
    assert_eq!(v3.languages.len(), 25);
    assert!(!models.iter().any(|m| m.id == "parakeet-v3-metal"));
}

/// ts: a host catalog recommends only its first recommended model
#[test]
fn a_host_catalog_recommends_only_its_first_recommended_model() {
    let root = tempfile::tempdir().unwrap();
    let mut gpu = fixture_spec("http://127.0.0.1:1/a", 10, &"0".repeat(64));
    gpu.id = "gpu".to_string();
    gpu.quant = Some("Q8_0".to_string());
    let mut cpu = fixture_spec("http://127.0.0.1:1/b", 10, &"0".repeat(64));
    cpu.id = "cpu".to_string();
    let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
    opts.catalog = Some(vec![gpu, cpu]);
    let manager = SpeechModelManager::new(opts);
    let summary: Vec<(String, bool, String)> =
        manager.list_models().into_iter().map(|m| (m.id, m.recommended, m.quant)).collect();
    assert_eq!(
        summary,
        vec![("gpu".to_string(), true, "Q8_0".to_string()), ("cpu".to_string(), false, "int8".to_string()),]
    );
}

/// ts: a single-file model installs the verified download as its one file
#[test]
fn a_single_file_model_installs_the_verified_download_as_its_one_file() {
    let bytes = vec![9u8; 300_000];
    let sha256 = sha256_hex(&bytes);
    let server = serve(bytes.clone(), Mode::CutAfterHalf);
    let root = tempfile::tempdir().unwrap();
    let mut single = fixture_spec(&server.url, bytes.len() as u64, &sha256);
    single.family = SpeechModelFamily::ParakeetGguf;
    single.format = ArchiveFormat::File;
    single.files = vec![("model".to_string(), "model-Q8_0.gguf".to_string())];
    let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
    opts.catalog = Some(vec![single]);
    let manager = SpeechModelManager::new(opts);

    assert!(manager.download_model("fixture").is_err());
    assert!(!manager.is_model_installed("fixture"));
    server.state.lock().unwrap().mode = Mode::Normal;
    manager.download_model("fixture").unwrap();
    let last_req = server.state.lock().unwrap().requests.last().cloned().flatten().unwrap_or_default();
    assert!(last_req.starts_with("bytes=") && last_req.ends_with('-'), "{last_req}");
    assert!(manager.is_model_installed("fixture"));
    assert_eq!(fs::read(root.path().join("fixture/model-Q8_0.gguf")).unwrap(), bytes);
    assert!(!root.path().join(".partial/fixture.tar.bz2.part").exists());
    assert!(!root.path().join("fixture.extracting").exists());
}

/// ts: cancel keeps the partial and the next download resumes from it
#[test]
fn cancel_keeps_the_partial_and_the_next_download_resumes_from_it() {
    let (bytes, sha256) = fixture_archive();
    let server = serve(bytes.clone(), Mode::Stall);
    let root = tempfile::tempdir().unwrap();
    let manager_cell: Arc<Mutex<Option<Arc<SpeechModelManager>>>> = Arc::new(Mutex::new(None));
    let cancelled = Arc::new(AtomicBool::new(false));
    let cell_cb = Arc::clone(&manager_cell);
    let cancelled_cb = Arc::clone(&cancelled);

    let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
    opts.catalog = Some(vec![fixture_spec(&server.url, bytes.len() as u64, &sha256)]);
    opts.stall_timeout = Duration::from_millis(500);
    opts.progress = Some(Arc::new(move |p| {
        if !cancelled_cb.load(Ordering::SeqCst)
            && p.phase == DownloadPhase::Download
            && p.downloaded > 0
            && let Some(mgr) = cell_cb.lock().unwrap().as_ref()
            && mgr.cancel_download("fixture")
        {
            cancelled_cb.store(true, Ordering::SeqCst);
        }
    }));
    let manager = Arc::new(SpeechModelManager::new(opts));
    *manager_cell.lock().unwrap() = Some(Arc::clone(&manager));

    let err = manager.download_model("fixture").unwrap_err();
    assert!(err.to_ascii_lowercase().contains("cancelled"), "{err}");
    assert!(manager.local_model_download_states().is_empty());
    let partial = fs::metadata(root.path().join(".partial/fixture.tar.bz2.part")).unwrap().len();
    assert!(partial > 0 && partial < bytes.len() as u64);
    server.assert_stalled_connection_closed();

    server.state.lock().unwrap().mode = Mode::Normal;
    manager.download_model("fixture").unwrap();
    let last_req = server.state.lock().unwrap().requests.last().cloned().flatten();
    assert_eq!(last_req.as_deref(), Some(format!("bytes={partial}-").as_str()));
    assert!(manager.is_model_installed("fixture"));
}

/// ts: a 416 for an incomplete partial fails verification and discards it
#[test]
fn a_416_for_an_incomplete_partial_fails_verification_and_discards_it() {
    let (bytes, sha256) = fixture_archive();
    let server = serve(bytes.clone(), Mode::CutAfterHalf);
    let root = tempfile::tempdir().unwrap();
    let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
    opts.catalog = Some(vec![fixture_spec(&server.url, bytes.len() as u64, &sha256)]);
    let manager = SpeechModelManager::new(opts);
    assert!(manager.download_model("fixture").is_err());
    server.state.lock().unwrap().mode = Mode::Unsatisfiable;
    let err = manager.download_model("fixture").unwrap_err();
    assert!(err.to_ascii_lowercase().contains("corrupted"), "{err}");
    assert!(!root.path().join(".partial/fixture.tar.bz2.part").exists());
    let states = manager.local_model_download_states();
    assert_eq!(states[0].status, LocalModelDownloadStatus::Failed);
}

/// ts: deleteModel removes the installed model and any partial
#[test]
fn delete_model_removes_the_installed_model_and_any_partial() {
    let (bytes, sha256) = fixture_archive();
    let server = serve(bytes.clone(), Mode::Normal);
    let root = tempfile::tempdir().unwrap();
    let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
    opts.catalog = Some(vec![fixture_spec(&server.url, bytes.len() as u64, &sha256)]);
    let manager = SpeechModelManager::new(opts);
    manager.download_model("fixture").unwrap();
    fs::write(root.path().join(".partial/fixture.tar.bz2.part"), "x").unwrap();
    manager.delete_model("fixture").unwrap();
    assert!(!manager.is_model_installed("fixture"));
    assert!(!root.path().join(".partial/fixture.tar.bz2.part").exists());
}

/// ts: a partial that cannot be written reports a disk error, not an interruption
#[test]
fn a_partial_that_cannot_be_written_reports_a_disk_error_not_an_interruption() {
    let (bytes, sha256) = fixture_archive();
    let server = serve(bytes.clone(), Mode::Normal);
    let root = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join(".partial/fixture.tar.bz2.part")).unwrap();
    let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
    opts.catalog = Some(vec![fixture_spec(&server.url, bytes.len() as u64, &sha256)]);
    let manager = SpeechModelManager::new(opts);
    let err = manager.download_model("fixture").unwrap_err();
    assert!(err.to_ascii_lowercase().contains("disk"), "{err}");
    assert!(!err.to_ascii_lowercase().contains("interrupted"), "{err}");
    assert!(!err.to_ascii_lowercase().contains("free up space"), "{err}");
    assert!(err.contains("Check that Aiden can write to its data folder and try again."), "{err}");
    assert!(!manager.is_model_installed("fixture"));
}

/// ts: a non-regular entry at the partial path is a disk failure whatever its size
#[test]
fn a_non_regular_entry_at_the_partial_path_is_a_disk_failure_whatever_its_size() {
    let root = tempfile::tempdir().unwrap();
    let partial = root.path().join("fixture.tar.bz2.part");
    fs::create_dir(&partial).unwrap();
    let err = partial_download_bytes(&partial).unwrap_err();
    assert!(err.to_ascii_lowercase().contains("disk") && err.contains("EISDIR"), "{err}");
    assert!(!err.to_ascii_lowercase().contains("interrupted"), "{err}");
    assert!(partial.is_dir());
}

/// ts: a regular partial reports its byte count and a missing one reports zero
#[test]
fn a_regular_partial_reports_its_byte_count_and_a_missing_one_reports_zero() {
    let root = tempfile::tempdir().unwrap();
    let partial = root.path().join("fixture.tar.bz2.part");
    assert_eq!(partial_download_bytes(&partial).unwrap(), 0);
    fs::write(&partial, "12345").unwrap();
    assert_eq!(partial_download_bytes(&partial).unwrap(), 5);
}

/// ts: a partial that cannot be inspected is a disk failure, not a fresh download
#[test]
fn a_partial_that_cannot_be_inspected_is_a_disk_failure_not_a_fresh_download() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join(".partial"), "not a folder").unwrap();
    let err = partial_download_bytes(&root.path().join(".partial/fixture.tar.bz2.part")).unwrap_err();
    assert!(err.to_ascii_lowercase().contains("disk") && err.contains("ENOTDIR"), "{err}");
}

/// ts: only a full disk or exhausted quota asks the user to free up space
#[test]
fn only_a_full_disk_or_exhausted_quota_asks_the_user_to_free_up_space() {
    for code in ["ENOSPC", "EDQUOT"] {
        assert!(disk_failure_message(Some(code)).contains("Free up space and try again."));
    }
    for code in ["EACCES", "EISDIR", "EROFS"] {
        let msg = disk_failure_message(Some(code));
        assert!(!msg.to_ascii_lowercase().contains("free up space"), "{msg}");
        assert!(msg.contains("Check that Aiden can write to its data folder and try again."), "{msg}");
    }
}

/// ts: a body that ends cleanly but short keeps the partial and resumes later
#[test]
fn a_body_that_ends_cleanly_but_short_keeps_the_partial_and_resumes_later() {
    let (bytes, sha256) = fixture_archive();
    let server = serve(bytes.clone(), Mode::Short);
    let root = tempfile::tempdir().unwrap();
    let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
    opts.catalog = Some(vec![fixture_spec(&server.url, bytes.len() as u64, &sha256)]);
    let manager = SpeechModelManager::new(opts);
    let err = manager.download_model("fixture").unwrap_err();
    assert!(err.to_ascii_lowercase().contains("interrupted"), "{err}");
    let partial = fs::metadata(root.path().join(".partial/fixture.tar.bz2.part")).unwrap().len();
    assert!(partial > 0 && partial < bytes.len() as u64);
    server.state.lock().unwrap().mode = Mode::Normal;
    manager.download_model("fixture").unwrap();
    let last_req = server.state.lock().unwrap().requests.last().cloned().flatten();
    assert_eq!(last_req.as_deref(), Some(format!("bytes={partial}-").as_str()));
    assert!(manager.is_model_installed("fixture"));
}

/// ts: an archive that tar cannot unpack reports retry advice, not the raw tar command
#[test]
fn an_archive_that_tar_cannot_unpack_reports_retry_advice_not_the_raw_tar_command() {
    let bytes = b"this is not a bzip2 archive".to_vec();
    let sha256 = sha256_hex(&bytes);
    let server = serve(bytes.clone(), Mode::Normal);
    let root = tempfile::tempdir().unwrap();
    let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
    opts.catalog = Some(vec![fixture_spec(&server.url, bytes.len() as u64, &sha256)]);
    let manager = SpeechModelManager::new(opts);
    let err = manager.download_model("fixture").unwrap_err();
    assert!(!err.contains("Command failed") && !err.contains("tar "), "{err}");
    assert!(err.to_ascii_lowercase().contains("try again"), "{err}");
    assert!(!manager.is_model_installed("fixture"));
}

/// ts: a tar failure from a full disk or a timeout is reported as a disk problem
#[test]
fn a_tar_failure_from_a_full_disk_or_a_timeout_is_reported_as_a_disk_problem() {
    let full = extract_failure_message("tar: model.onnx: Write failed: No space left on device\n", false, None);
    assert_eq!(full, disk_failure_message(Some("ENOSPC")));
    let timeout = extract_failure_message("", true, Some("SIGTERM"));
    assert!(
        timeout.to_ascii_lowercase().contains("took too long") && timeout.to_ascii_lowercase().contains("free space"),
        "{timeout}"
    );
    let bad = extract_failure_message("tar: Unrecognized archive format", false, None);
    assert!(!bad.to_ascii_lowercase().contains("free up space"), "{bad}");
}

fn manager_over(root: &Path, spec: DownloadModelSpec) -> SpeechModelManager {
    let mut opts = SpeechModelManagerOptions::new(root.to_path_buf());
    opts.catalog = Some(vec![spec]);
    SpeechModelManager::new(opts)
}

/// Runs `probe` until it answers, for at most five seconds.
fn wait_for<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let (_open, tick) = std::sync::mpsc::channel::<()>();
    for _ in 0..500 {
        if let Some(found) = probe() {
            return found;
        }
        tick.recv_timeout(Duration::from_millis(10)).ok();
    }
    panic!("{what} did not happen in time");
}

/// `deleteModel` resolves the id in the catalog first (local-speech-downloads.ts:546-549). The id
/// comes from a paired phone: `..` once named the profile folder itself.
#[test]
fn delete_model_refuses_ids_that_are_not_models() {
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path().join("voice-models");
    fs::create_dir_all(root.join("fixture")).unwrap();
    fs::write(root.join("fixture/tokens.txt"), "kept").unwrap();
    fs::write(profile.path().join("settings.json"), "{}").unwrap();
    let manager = manager_over(&root, fixture_spec("http://127.0.0.1:1/x", 10, &"0".repeat(64)));
    for id in ["..", ".", ".partial", "", "gone"] {
        assert_eq!(manager.delete_model(id).unwrap_err(), format!("Unknown model \"{id}\"."));
    }
    assert!(profile.path().join("settings.json").exists());
    assert_eq!(fs::read_to_string(root.join("fixture/tokens.txt")).unwrap(), "kept");
}

/// local-speech-downloads.ts:265 and :549, across the managers the desktop makes per download, and
/// `stopDownloads` (:541-544), which cancels and waits.
#[test]
fn a_running_download_is_neither_started_twice_nor_deleted_and_stops_on_request() {
    let (bytes, sha256) = fixture_archive();
    let server = serve(bytes.clone(), Mode::Stall);
    let root = tempfile::tempdir().unwrap();
    let spec = fixture_spec(&server.url, bytes.len() as u64, &sha256);
    let manager = Arc::new(manager_over(root.path(), spec.clone()));
    let other = manager_over(root.path(), spec);
    let running = Arc::clone(&manager);
    let download = thread::spawn(move || running.download_model("fixture"));
    wait_for("the first bytes", || {
        fs::metadata(root.path().join(".partial/fixture.tar.bz2.part")).is_ok_and(|m| m.len() > 0).then_some(())
    });

    for manager in [manager.as_ref(), &other] {
        assert_eq!(manager.download_model("fixture").unwrap_err(), "This model is already downloading.");
        assert_eq!(manager.delete_model("fixture").unwrap_err(), "Cancel the model download before deleting it.");
    }
    other.cleanup_leftovers().unwrap();
    assert!(root.path().join(".partial/fixture.tar.bz2.part").exists(), "a running download keeps its partial");

    assert!(manager.stop_downloads(Duration::from_secs(5)), "every download settled");
    assert_eq!(download.join().unwrap().unwrap_err(), "Download cancelled.");
    assert!(manager.local_model_download_states().is_empty());
    other.delete_model("fixture").unwrap();
}

/// A cancel aborts the request itself (local-speech-downloads.ts:533-539): it does not wait for a
/// server that has not answered.
#[test]
fn a_cancel_does_not_wait_for_a_server_that_never_answers() {
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/x", silent.local_addr().unwrap());
    let root = tempfile::tempdir().unwrap();
    let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
    opts.catalog = Some(vec![fixture_spec(&url, 10, &"0".repeat(64))]);
    opts.connect_timeout = Duration::from_secs(3600);
    let manager = Arc::new(SpeechModelManager::new(opts));
    let running = Arc::clone(&manager);
    let download = thread::spawn(move || running.download_model("fixture"));
    let (stream, _) = silent.accept().unwrap();
    assert!(manager.stop_downloads(Duration::from_secs(5)));
    assert_eq!(download.join().unwrap().unwrap_err(), "Download cancelled.");
    drop(stream);
}

/// local-speech-downloads.ts:82, :369: no answer within the connect limit.
#[test]
fn a_server_that_never_answers_is_reported_as_unreachable() {
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/x", silent.local_addr().unwrap());
    let root = tempfile::tempdir().unwrap();
    let mut opts = SpeechModelManagerOptions::new(root.path().to_path_buf());
    opts.catalog = Some(vec![fixture_spec(&url, 10, &"0".repeat(64))]);
    opts.connect_timeout = Duration::from_millis(200);
    let err = SpeechModelManager::new(opts).download_model("fixture").unwrap_err();
    assert_eq!(err, "Could not reach the download server. Press Download to try again.");
}

/// local-speech-downloads.ts:293-296: a partial of the full size is verified, not fetched again.
#[test]
fn a_complete_partial_is_verified_without_a_request() {
    let (bytes, sha256) = fixture_archive();
    let root = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join(".partial")).unwrap();
    fs::write(root.path().join(".partial/fixture.tar.bz2.part"), &bytes).unwrap();
    // Port 1 answers nobody.
    let manager = manager_over(root.path(), fixture_spec("http://127.0.0.1:1/x", bytes.len() as u64, &sha256));
    manager.cleanup_leftovers().unwrap();
    manager.download_model("fixture").unwrap();
    assert!(manager.is_model_installed("fixture"));
}

/// local-speech-downloads.ts:340-347: a failed download stays listed where it stopped.
#[test]
fn a_failed_download_keeps_how_far_it_got() {
    let (bytes, sha256) = fixture_archive();
    let server = serve(bytes.clone(), Mode::CutAfterHalf);
    let root = tempfile::tempdir().unwrap();
    let manager = manager_over(root.path(), fixture_spec(&server.url, bytes.len() as u64, &sha256));
    let err = manager.download_model("fixture").unwrap_err();
    assert_eq!(err, "The download was interrupted. Press Download to resume.");
    let states = manager.local_model_download_states();
    assert_eq!(states.len(), 1);
    assert_eq!((states[0].status, states[0].phase), (LocalModelDownloadStatus::Failed, DownloadPhase::Download));
    assert_eq!(states[0].percentage, 45, "half of the download's share");
    assert_eq!(states[0].error.as_deref(), Some(err.as_str()));
}
