//! Manual-only pinned disk image downloader with Range resume, HTTPS-only redirects, stall
//! detection, and SHA-256 verification (`main/services/bot-computers/restore-image-download.ts`).

use async_trait::async_trait;
use regex::Regex;
use sha2::{Digest, Sha256};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::time::Instant;

use crate::bounded_process::CancelToken;
use crate::release::{BOT_COMPUTER_LINUX_BASE_DISK_RESERVE_BYTES, BOT_COMPUTER_LINUX_IMAGE};
use crate::shared::format_harness_bytes;
use crate::types::{BotComputerError, BotComputerErrorCode};

const CANCELLED_MSG: &str = "Setting up Bot computers was cancelled.";

/// Pinned restore image descriptor (`RestoreImagePin`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreImageSpec {
    pub version: String,
    pub build: String,
    pub url: String,
    pub bytes: u64,
    pub sha256: String,
}

impl Default for RestoreImageSpec {
    fn default() -> Self {
        Self {
            version: BOT_COMPUTER_LINUX_IMAGE.version.to_owned(),
            build: BOT_COMPUTER_LINUX_IMAGE.build.to_owned(),
            url: BOT_COMPUTER_LINUX_IMAGE.url.to_owned(),
            bytes: BOT_COMPUTER_LINUX_IMAGE.bytes,
            sha256: BOT_COMPUTER_LINUX_IMAGE.sha256.to_owned(),
        }
    }
}

/// Download progress phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreImagePhase {
    Downloading,
    Verifying,
}

/// Progress event (`RestoreImageProgress`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestoreImageProgress {
    pub phase: RestoreImagePhase,
    pub received_bytes: u64,
    pub total_bytes: u64,
}

/// Free disk space callback.
#[async_trait]
pub trait DiskSpaceProbe: Send + Sync {
    async fn free_disk_bytes(&self, dir: &Path) -> u64;
}

/// HTTP transport seam for the pinned restore image (`fetchImpl` in host tests).
/// Implementations write the response body into `partial_path` (resuming at `have`), following
/// the same status/Range rules as [`UreqRestoreImageFetcher`], and report received byte totals.
#[async_trait]
pub trait RestoreImageFetcher: Send + Sync {
    async fn download(
        &self,
        url: &str,
        have: u64,
        partial_path: &Path,
        total_bytes: u64,
        cancel: CancelToken,
        on_received: Arc<dyn Fn(u64) + Send + Sync>,
    ) -> Result<(), BotComputerError>;
}

/// Real transport: ureq, following Debian's mirror redirects itself. A blocking thread reads the answer and hands each
/// chunk over; the async side owns the file, the stall timer and Cancel, so Cancel takes effect at
/// once even while the server is silent, and an abandoned read can never touch the file again.
pub struct UreqRestoreImageFetcher {
    pub connect_timeout: Duration,
    pub stall_timeout: Duration,
    pub progress_interval: Duration,
}

enum Received {
    Head { status: u16, content_range: String },
    Chunk(Vec<u8>),
    End,
}

const DOWNLOAD_CHUNK_BYTES: usize = 64 * 1024;

fn download_failed(message: impl Into<String>) -> BotComputerError {
    BotComputerError::new(BotComputerErrorCode::DownloadFailed, message)
}

fn download_cancelled() -> BotComputerError {
    BotComputerError::new(BotComputerErrorCode::Cancelled, CANCELLED_MSG)
}

fn interrupted() -> BotComputerError {
    download_failed("The Debian Linux download was interrupted. Choose Set up to resume it.")
}

fn disk_write_failed() -> BotComputerError {
    download_failed("Aiden couldn't write the Debian Linux download to disk.")
}

const MAX_REDIRECTS: usize = 5;

/// Where a redirect goes. Debian's official address answers with a mirror; it may only move to
/// another HTTPS address, and only a few times. What arrives is still checked against the pin.
fn next_address(current: &str, location: Option<&str>, followed: usize) -> Result<String, BotComputerError> {
    let refused = |why: &str| download_failed(format!("The Debian Linux download redirected {why}"));
    let location = location.ok_or_else(|| refused("without a destination."))?;
    if followed >= MAX_REDIRECTS {
        return Err(refused("too many times."));
    }
    let next = url::Url::parse(current).and_then(|base| base.join(location));
    let next = next.map_err(|_| refused("to an invalid address."))?;
    if next.scheme() != "https" {
        return Err(refused("to an insecure address, so Aiden stopped it."));
    }
    Ok(next.into())
}

/// The blocking half: one request, then its body chunk by chunk until the receiver goes away.
fn read_answer(
    url: &str,
    have: u64,
    connect_timeout: Duration,
    read_timeout: Duration,
    out: &tokio::sync::mpsc::Sender<Result<Received, BotComputerError>>,
) {
    let config = aiden_net_trust::agent_config_for(url)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_connect(Some(connect_timeout))
        .timeout_recv_response(Some(connect_timeout))
        // Only ends this thread once a silent server has long been given up on; the stall timer
        // itself is the receiver's. Never `timeout_recv_body`: that is a budget for the whole body.
        .timeout_per_read(Some(read_timeout))
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let mut address = url.to_owned();
    let mut followed = 0;
    let response = loop {
        let mut request = agent.get(&address);
        if have > 0 {
            request = request.header("Range", &format!("bytes={have}-"));
        }
        let response = match request.call() {
            Ok(response) => response,
            Err(error) => {
                let _ = out.blocking_send(Err(match error {
                    ureq::Error::Timeout(_) => {
                        download_failed("Debian's download server didn't answer. Try again later.")
                    }
                    _ => interrupted(),
                }));
                return;
            }
        };
        if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            break response;
        }
        let location = response.headers().get("location").and_then(|value| value.to_str().ok());
        match next_address(&address, location, followed) {
            Ok(next) => address = next,
            Err(error) => {
                let _ = out.blocking_send(Err(error));
                return;
            }
        }
        followed += 1;
        // The person may have cancelled while the last answer was on its way.
        if out.is_closed() {
            return;
        }
    };
    let head = Received::Head {
        status: response.status().as_u16(),
        content_range: response
            .headers()
            .get("content-range")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_owned(),
    };
    if out.blocking_send(Ok(head)).is_err() {
        return;
    }
    #[allow(clippy::disallowed_methods, reason = "streams a download to disk")]
    let mut reader = response.into_body().into_reader();
    let mut buffer = vec![0u8; DOWNLOAD_CHUNK_BYTES];
    loop {
        let message = match reader.read(&mut buffer) {
            Ok(0) => Ok(Received::End),
            Ok(read) => Ok(Received::Chunk(buffer[..read].to_vec())),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => Err(interrupted()),
        };
        let last = !matches!(message, Ok(Received::Chunk(_)));
        if out.blocking_send(message).is_err() || last {
            return;
        }
    }
}

#[async_trait]
impl RestoreImageFetcher for UreqRestoreImageFetcher {
    async fn download(
        &self,
        url: &str,
        have: u64,
        partial_path: &Path,
        total_bytes: u64,
        cancel: CancelToken,
        on_received: Arc<dyn Fn(u64) + Send + Sync>,
    ) -> Result<(), BotComputerError> {
        if cancel.is_cancelled() {
            return Err(download_cancelled());
        }
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        {
            let url = url.to_owned();
            let connect_timeout = self.connect_timeout;
            let read_timeout = self.connect_timeout.max(self.stall_timeout) + Duration::from_secs(1);
            tokio::task::spawn_blocking(move || read_answer(&url, have, connect_timeout, read_timeout, &tx));
        }
        // TS arms a connect timer until the answer's headers arrive (ureq's, above), then a stall
        // timer that restarts on every chunk.
        let head = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(download_cancelled()),
            head = rx.recv() => head,
        };
        let (status, content_range) = match head {
            Some(Ok(Received::Head { status, content_range })) => (status, content_range),
            Some(Err(error)) => return Err(error),
            _ => return Err(interrupted()),
        };
        let start = match status {
            300..=399 => return Err(interrupted()),
            206 => {
                let matched = CONTENT_RANGE_RE.captures(&content_range).and_then(|c| c[1].parse::<u64>().ok());
                if matched != Some(have) {
                    let _ = std::fs::remove_file(partial_path);
                    return Err(download_failed(
                        "The download server resumed at the wrong place. Choose Set up to start again.",
                    ));
                }
                have
            }
            416 => return Ok(()),
            200..=299 => 0,
            _ => return Err(download_failed(format!("The Debian Linux download failed (HTTP {status})."))),
        };
        let mut open = std::fs::OpenOptions::new();
        open.create(true);
        if start > 0 {
            open.append(true);
        } else {
            open.write(true).truncate(true);
        }
        let mut file = open.open(partial_path).map_err(|_| disk_write_failed())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(partial_path, std::fs::Permissions::from_mode(0o600));
        }
        let mut received = start;
        let mut last_emit: Option<Instant> = None;
        on_received(received);
        loop {
            let message = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(download_cancelled()),
                message = rx.recv() => message,
                () = tokio::time::sleep(self.stall_timeout) => {
                    return Err(download_failed("The Debian Linux download stalled. Choose Set up to resume it."));
                }
            };
            let chunk = match message {
                Some(Ok(Received::Chunk(chunk))) => chunk,
                Some(Ok(Received::End)) => break,
                Some(Err(error)) => return Err(error),
                _ => return Err(interrupted()),
            };
            if received.saturating_add(chunk.len() as u64) > total_bytes {
                drop(file);
                let _ = std::fs::remove_file(partial_path);
                return Err(download_failed(
                    "The Debian Linux download was larger than expected, so Aiden stopped it.",
                ));
            }
            file.write_all(&chunk).map_err(|_| disk_write_failed())?;
            received += chunk.len() as u64;
            if last_emit.is_none_or(|at| at.elapsed() >= self.progress_interval) {
                last_emit = Some(Instant::now());
                on_received(received);
            }
        }
        on_received(received);
        if received < total_bytes {
            return Err(download_failed("The Debian Linux download ended early. Choose Set up to resume it."));
        }
        Ok(())
    }
}

/// Options for [`RestoreImageDownloader`].
pub struct RestoreImageDownloaderOptions {
    pub dir: PathBuf,
    pub image: RestoreImageSpec,
    pub disk_probe: Arc<dyn DiskSpaceProbe>,
    pub reserve_bytes: u64,
    pub connect_timeout: Duration,
    pub stall_timeout: Duration,
    pub progress_interval: Duration,
    /// HTTP transport override (tests pass a fake fetch); `None` uses ureq.
    pub fetcher: Option<Arc<dyn RestoreImageFetcher>>,
}

impl RestoreImageDownloaderOptions {
    pub fn new(dir: PathBuf, disk_probe: Arc<dyn DiskSpaceProbe>) -> Self {
        Self {
            dir,
            image: RestoreImageSpec::default(),
            disk_probe,
            reserve_bytes: BOT_COMPUTER_LINUX_BASE_DISK_RESERVE_BYTES,
            connect_timeout: Duration::from_secs(30),
            stall_timeout: Duration::from_secs(60),
            progress_interval: Duration::from_millis(250),
            fetcher: None,
        }
    }
}

struct ActiveDownload {
    cancel: CancelToken,
    result: tokio::sync::watch::Receiver<Option<Result<PathBuf, BotComputerError>>>,
}

/// Resumable, pinned restore image downloader (`createRestoreImageDownloader`).
#[derive(Clone)]
pub struct RestoreImageDownloader {
    pub image: RestoreImageSpec,
    dir: PathBuf,
    final_path: PathBuf,
    partial_path: PathBuf,
    disk_probe: Arc<dyn DiskSpaceProbe>,
    reserve_bytes: u64,
    fetcher: Arc<dyn RestoreImageFetcher>,
    active: Arc<Mutex<Option<ActiveDownload>>>,
}

static BUILD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$").expect("build regex"));
static CONTENT_RANGE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^bytes (\d+)-").expect("content-range regex"));

fn size_of(path: &Path) -> u64 {
    std::fs::metadata(path).ok().filter(|m| m.is_file()).map_or(0, |m| m.len())
}

fn sha256_file(path: &Path, cancel: &CancelToken) -> Result<String, BotComputerError> {
    let mut file = std::fs::File::open(path).map_err(|_| {
        BotComputerError::new(BotComputerErrorCode::DownloadFailed, "Could not open download to verify.")
    })?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        if cancel.is_cancelled() {
            return Err(BotComputerError::new(BotComputerErrorCode::Cancelled, CANCELLED_MSG));
        }
        let n = file
            .read(&mut buf)
            .map_err(|_| BotComputerError::new(BotComputerErrorCode::DownloadFailed, "Failed reading download."))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Hash off the async worker: the pinned image is over 3 GB, and Cancel and status must keep
/// working while it is checked.
async fn sha256_of(path: &Path, cancel: &CancelToken) -> Result<String, BotComputerError> {
    let path = path.to_path_buf();
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || sha256_file(&path, &cancel))
        .await
        .map_err(|_| download_failed("Failed reading download."))?
}

impl RestoreImageDownloader {
    pub fn new(options: RestoreImageDownloaderOptions) -> Result<Self, String> {
        if !BUILD_RE.is_match(&options.image.build) || options.image.build.contains("..") {
            return Err("The disk image build is malformed.".to_owned());
        }
        let final_path = options.dir.join(format!("debian-{}.raw", options.image.build));
        let partial_path = PathBuf::from(format!("{}.part", final_path.display()));
        Ok(Self {
            image: options.image,
            dir: options.dir,
            final_path,
            partial_path,
            disk_probe: options.disk_probe,
            reserve_bytes: options.reserve_bytes,
            fetcher: options.fetcher.unwrap_or_else(|| {
                Arc::new(UreqRestoreImageFetcher {
                    connect_timeout: options.connect_timeout,
                    stall_timeout: options.stall_timeout,
                    progress_interval: options.progress_interval,
                })
            }),
            active: Arc::new(Mutex::new(None)),
        })
    }

    pub fn final_path(&self) -> &Path {
        &self.final_path
    }

    pub fn partial_path(&self) -> &Path {
        &self.partial_path
    }

    pub fn partial_bytes(&self) -> u64 {
        size_of(&self.partial_path)
    }

    pub fn required_free_bytes(&self) -> u64 {
        if size_of(&self.final_path) == self.image.bytes {
            return self.reserve_bytes;
        }
        self.image.bytes.saturating_sub(size_of(&self.partial_path)).saturating_add(self.reserve_bytes)
    }

    pub fn cancel(&self) {
        if let Some(active) = self.active.lock().unwrap().as_ref() {
            active.cancel.cancel();
        }
    }

    pub async fn remove(&self) {
        let rx = {
            let guard = self.active.lock().unwrap();
            if let Some(active) = guard.as_ref() {
                active.cancel.cancel();
                Some(active.result.clone())
            } else {
                None
            }
        };
        if let Some(mut rx) = rx {
            while rx.borrow().is_none() {
                if rx.changed().await.is_err() {
                    break;
                }
            }
        }
        let _ = std::fs::remove_file(&self.final_path);
        let _ = std::fs::remove_file(&self.partial_path);
    }

    pub async fn download(
        &self,
        on_progress: Option<Arc<dyn Fn(RestoreImageProgress) + Send + Sync>>,
    ) -> Result<PathBuf, BotComputerError> {
        let mut rx = {
            let mut guard = self.active.lock().unwrap();
            if let Some(existing) = guard.as_ref() {
                existing.result.clone()
            } else {
                let cancel = CancelToken::new();
                let (tx, rx) = tokio::sync::watch::channel(None);
                *guard = Some(ActiveDownload { cancel: cancel.clone(), result: rx.clone() });
                let me = self.clone();
                tokio::spawn(async move {
                    let res = me.perform(cancel, on_progress).await;
                    // Clear the in-flight slot before publishing the result, so a retry that starts
                    // the moment it hears the answer opens a fresh attempt (and reuses the file).
                    *me.active.lock().unwrap() = None;
                    let _ = tx.send(Some(res));
                });
                rx
            }
        };
        loop {
            if let Some(res) = rx.borrow().as_ref() {
                return res.clone();
            }
            if rx.changed().await.is_err() {
                return Err(BotComputerError::new(BotComputerErrorCode::Cancelled, CANCELLED_MSG));
            }
        }
    }

    async fn perform(
        &self,
        cancel: CancelToken,
        on_progress: Option<Arc<dyn Fn(RestoreImageProgress) + Send + Sync>>,
    ) -> Result<PathBuf, BotComputerError> {
        let emit = |p: RestoreImageProgress| {
            if let Some(cb) = &on_progress {
                cb(p);
            }
        };
        std::fs::create_dir_all(&self.dir)
            .map_err(|e| BotComputerError::new(BotComputerErrorCode::DownloadFailed, e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700));
        }

        if size_of(&self.final_path) == self.image.bytes {
            emit(RestoreImageProgress {
                phase: RestoreImagePhase::Verifying,
                received_bytes: self.image.bytes,
                total_bytes: self.image.bytes,
            });
            if sha256_of(&self.final_path, &cancel).await? == self.image.sha256 {
                return Ok(self.final_path.clone());
            }
            let _ = std::fs::remove_file(&self.final_path);
        }

        let mut have = size_of(&self.partial_path);
        if have > self.image.bytes {
            let _ = std::fs::remove_file(&self.partial_path);
            have = 0;
        }
        let required = self.image.bytes.saturating_sub(have).saturating_add(self.reserve_bytes);
        let free = self.disk_probe.free_disk_bytes(&self.dir).await;
        if free < required {
            return Err(BotComputerError::new(
                BotComputerErrorCode::LowDisk,
                format!(
                    "Setting up Bot computers needs about {} of free disk space; this Mac has {}. Free up space and try again.",
                    format_harness_bytes(required),
                    format_harness_bytes(free)
                ),
            ));
        }
        if cancel.is_cancelled() {
            return Err(BotComputerError::new(BotComputerErrorCode::Cancelled, CANCELLED_MSG));
        }
        if have < self.image.bytes {
            self.fetch_into(have, cancel.clone(), on_progress.clone()).await?;
        }
        emit(RestoreImageProgress {
            phase: RestoreImagePhase::Verifying,
            received_bytes: self.image.bytes,
            total_bytes: self.image.bytes,
        });
        if size_of(&self.partial_path) != self.image.bytes
            || sha256_of(&self.partial_path, &cancel).await? != self.image.sha256
        {
            let _ = std::fs::remove_file(&self.partial_path);
            return Err(BotComputerError::new(
                BotComputerErrorCode::DownloadFailed,
                "The Debian Linux download didn't match Aiden's pinned copy, so it was deleted. Choose Set up to download it again.",
            ));
        }
        std::fs::rename(&self.partial_path, &self.final_path)
            .map_err(|e| BotComputerError::new(BotComputerErrorCode::DownloadFailed, e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&self.final_path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(self.final_path.clone())
    }

    async fn fetch_into(
        &self,
        have: u64,
        cancel: CancelToken,
        on_progress: Option<Arc<dyn Fn(RestoreImageProgress) + Send + Sync>>,
    ) -> Result<(), BotComputerError> {
        let total_bytes = self.image.bytes;
        let emitter: Arc<dyn Fn(u64) + Send + Sync> = Arc::new(move |received| {
            if let Some(cb) = &on_progress {
                cb(RestoreImageProgress {
                    phase: RestoreImagePhase::Downloading,
                    received_bytes: received,
                    total_bytes,
                });
            }
        });
        self.fetcher.download(&self.image.url, have, &self.partial_path, total_bytes, cancel, emitter).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    struct PlentyOfDisk;

    #[async_trait]
    impl DiskSpaceProbe for PlentyOfDisk {
        async fn free_disk_bytes(&self, _dir: &Path) -> u64 {
            u64::MAX / 2
        }
    }

    /// Paces the loopback server's own thread, as a slow network would.
    fn pause(time: Duration) {
        let (_open, never) = std::sync::mpsc::channel::<()>();
        let _ = never.recv_timeout(time);
    }

    /// Serves `body` after `head_delay`, in chunks `gap` apart; `stop_after` chunks then silence.
    fn serve(body: Vec<u8>, head_delay: Duration, gap: Duration, stop_after: usize) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request);
            pause(head_delay);
            let header = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(header.as_bytes());
            for chunk in body.chunks(1024).take(stop_after) {
                pause(gap);
                if stream.write_all(chunk).and_then(|()| stream.flush()).is_err() {
                    return;
                }
            }
            // Hold the connection open until the client hangs up.
            let _ = stream.read(&mut request);
        });
        port
    }

    fn downloader(dir: &Path, port: u16, body: &[u8], stall_timeout: Duration) -> RestoreImageDownloader {
        RestoreImageDownloader::new(RestoreImageDownloaderOptions {
            dir: dir.join("restore-images"),
            image: RestoreImageSpec {
                version: "13".to_owned(),
                build: "20261123-2671".to_owned(),
                url: format!("http://127.0.0.1:{port}/debian-13-generic-arm64-20261123-2671.raw"),
                bytes: body.len() as u64,
                sha256: Sha256::digest(body).iter().map(|b| format!("{b:02x}")).collect(),
            },
            disk_probe: Arc::new(PlentyOfDisk),
            reserve_bytes: 0,
            connect_timeout: Duration::from_secs(5),
            stall_timeout,
            progress_interval: Duration::ZERO,
            fetcher: None,
        })
        .unwrap()
    }

    fn body(kib: u32) -> Vec<u8> {
        (0..kib * 1024).map(|i| (i * 7 % 251) as u8).collect()
    }

    /// Debian's address may send Aiden to a mirror, but never off HTTPS and never in circles.
    #[test]
    fn a_redirect_goes_to_another_https_address_a_few_times_at_most() {
        let from = "https://cloud.debian.org/images/debian.raw";
        let follow = |location, followed| next_address(from, location, followed);
        let mirror = "https://mirror.debian.org/debian.raw";
        assert_eq!(follow(Some(mirror), 0).unwrap(), mirror);
        assert_eq!(follow(Some("/other/debian.raw"), 4).unwrap(), "https://cloud.debian.org/other/debian.raw");
        for (location, followed, why) in [
            (Some("http://insecure.mirror/debian.raw"), 0, "insecure address"),
            (Some("file:///etc/passwd"), 0, "insecure address"),
            (Some("https://"), 0, "invalid address"),
            (Some(mirror), MAX_REDIRECTS, "too many times"),
            (None, 0, "without a destination"),
        ] {
            let error = follow(location, followed).unwrap_err();
            assert_eq!(error.code, BotComputerErrorCode::DownloadFailed);
            assert!(error.message.contains(why), "{location:?}: {}", error.message);
        }
    }

    /// A slow but steady download outlasts the stall timeout in total and still finishes:
    /// the stall timer restarts on every chunk, as TS re-arms it per read.
    #[tokio::test]
    async fn a_slow_steady_download_longer_than_the_stall_timeout_still_finishes() {
        let body = body(8);
        let port = serve(body.clone(), Duration::ZERO, Duration::from_millis(400), usize::MAX);
        let dir = tempfile::tempdir().unwrap();
        let path = downloader(dir.path(), port, &body, Duration::from_secs(2)).download(None).await.unwrap();
        assert_eq!(std::fs::read(path).unwrap(), body);
    }

    /// The wait for the first answer belongs to the connect timer, however short the stall timer is.
    #[tokio::test]
    async fn a_server_slow_to_answer_is_waited_for_until_the_connect_timeout() {
        let body = body(2);
        let port = serve(body.clone(), Duration::from_millis(900), Duration::ZERO, usize::MAX);
        let dir = tempfile::tempdir().unwrap();
        let path = downloader(dir.path(), port, &body, Duration::from_millis(600)).download(None).await.unwrap();
        assert_eq!(std::fs::read(path).unwrap(), body);
    }

    #[tokio::test]
    async fn a_silent_server_stalls_the_download_and_keeps_what_arrived() {
        let body = body(4);
        let port = serve(body.clone(), Duration::ZERO, Duration::ZERO, 2);
        let dir = tempfile::tempdir().unwrap();
        let downloader = downloader(dir.path(), port, &body, Duration::from_millis(500));
        let error = downloader.download(None).await.unwrap_err();
        assert_eq!(error.message, "The Debian Linux download stalled. Choose Set up to resume it.");
        assert_eq!(downloader.partial_bytes(), 2048);
    }

    /// Cancel never waits for the server: the stall budget here is far longer than the test.
    #[tokio::test]
    async fn cancel_ends_a_silent_download_at_once() {
        let body = body(4);
        let port = serve(body.clone(), Duration::ZERO, Duration::ZERO, 2);
        let dir = tempfile::tempdir().unwrap();
        let downloader = downloader(dir.path(), port, &body, Duration::from_secs(20));
        let running = tokio::spawn({
            let downloader = downloader.clone();
            async move { downloader.download(None).await }
        });
        while downloader.partial_bytes() < 2048 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        downloader.cancel();
        let error = tokio::time::timeout(Duration::from_secs(5), running).await.unwrap().unwrap().unwrap_err();
        assert_eq!(error.code, BotComputerErrorCode::Cancelled);
        assert_eq!(downloader.partial_bytes(), 2048, "what arrived is kept for a resume");
    }
}
