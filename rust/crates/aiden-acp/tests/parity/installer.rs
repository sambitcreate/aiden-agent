//! port-of: main/services/acp/installer.test.ts

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_acp::harness::{AcpPlatformAsset, AcpPlatformKey, AcpRelease, AcpReleaseMember};
use aiden_acp::installer::{
    AcpDownloadResponse, AcpInstallerDependencies, AcpRuntimeInstaller, AcpRuntimeState, build_stored_zip,
};
use aiden_acp::shared::AcpHarnessInstallPhase;
use async_trait::async_trait;
use futures_util::stream;
use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

const SERVER: &[u8] = b"#!/bin/sh\necho server\n";
const HELPER: &[u8] = b"#!/bin/sh\necho helper\n";

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let d = h.finalize();
    let mut out = String::with_capacity(64);
    for b in d {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn good_archive() -> Vec<u8> {
    build_stored_zip(&[("server", SERVER), ("helper", HELPER)])
}

fn make_release(archive: &[u8], version: &str, members: Option<Vec<AcpReleaseMember>>) -> AcpRelease {
    let mut platforms = BTreeMap::new();
    platforms.insert(
        AcpPlatformKey::DarwinArm64,
        AcpPlatformAsset {
            url: "https://dl.example.com/runtime.zip".into(),
            sha256: sha256_hex(archive),
            archive_bytes: archive.len() as u64,
            members: members.unwrap_or_else(|| {
                vec![
                    AcpReleaseMember { name: "server".into(), bytes: SERVER.len() as u64 },
                    AcpReleaseMember { name: "helper".into(), bytes: HELPER.len() as u64 },
                ]
            }),
            executable: "server".into(),
            args: Vec::new(),
        },
    );
    AcpRelease { version: version.into(), platforms }
}

struct MockDeps {
    archive: Vec<u8>,
    fetches: Arc<AtomicUsize>,
    validations: Arc<AtomicUsize>,
    free: u64,
    validate_err: Option<String>,
    stall_gate: Option<Arc<Notify>>,
}

impl MockDeps {
    fn new(archive: Vec<u8>) -> Self {
        Self {
            archive,
            fetches: Arc::new(AtomicUsize::new(0)),
            validations: Arc::new(AtomicUsize::new(0)),
            free: 10 * 1024 * 1024 * 1024,
            validate_err: None,
            stall_gate: None,
        }
    }
}

#[async_trait]
impl AcpInstallerDependencies for MockDeps {
    async fn fetch(&self, _url: &str, cancel: CancellationToken) -> Result<AcpDownloadResponse, String> {
        self.fetches.fetch_add(1, Ordering::SeqCst);
        let data = self.archive.clone();
        if let Some(gate) = self.stall_gate.clone() {
            let head = data[..10.min(data.len())].to_vec();
            let s = stream::unfold((Some(head), gate, cancel), |(chunk, gate, cancel)| async move {
                if let Some(c) = chunk {
                    return Some((Ok(c), (None, gate, cancel)));
                }
                tokio::select! {
                    _ = gate.notified() => None,
                    _ = cancel.cancelled() => None,
                }
            });
            return Ok(AcpDownloadResponse { status: 200, body: Some(Box::pin(s)) });
        }
        Ok(AcpDownloadResponse { status: 200, body: Some(Box::pin(stream::once(async move { Ok(data) }))) })
    }

    async fn free_bytes(&self, _directory: &Path) -> Result<u64, String> {
        Ok(self.free)
    }

    async fn validate(
        &self,
        _runtime_dir: &Path,
        _asset: &AcpPlatformAsset,
        _cancel: CancellationToken,
    ) -> Result<(), String> {
        self.validations.fetch_add(1, Ordering::SeqCst);
        if let Some(err) = &self.validate_err {
            return Err(err.clone());
        }
        Ok(())
    }
}

/// ts: a supported platform starts not installed and states the download and space needed
#[tokio::test]
async fn a_supported_platform_starts_not_installed_and_states_the_download_and_space_needed() {
    let dir = tempfile::tempdir().unwrap();
    let archive = good_archive();
    let deps = Arc::new(MockDeps::new(archive.clone()));
    let installer = AcpRuntimeInstaller::new(
        make_release(&archive, "2.0.0", None),
        Some(AcpPlatformKey::DarwinArm64),
        dir.path(),
        deps.clone(),
    );
    let state = installer.load().await;
    match state {
        AcpRuntimeState::NotInstalled { download_bytes, required_bytes, .. } => {
            assert_eq!(download_bytes, archive.len() as u64);
            assert!(required_bytes > 256 * 1024 * 1024);
        }
        other => panic!("expected NotInstalled, got {other:?}"),
    }
    assert_eq!(deps.fetches.load(Ordering::SeqCst), 0);
    assert!(installer.acquire().unwrap_err().message.contains("not installed"));
}

/// ts: a platform without a pinned build is unsupported
#[tokio::test]
async fn a_platform_without_a_pinned_build_is_unsupported() {
    let dir = tempfile::tempdir().unwrap();
    let archive = good_archive();
    let installer = AcpRuntimeInstaller::new(
        make_release(&archive, "2.0.0", None),
        Some(AcpPlatformKey::LinuxX64),
        dir.path(),
        Arc::new(MockDeps::new(archive)),
    );
    assert!(matches!(installer.load().await, AcpRuntimeState::Unsupported { .. }));
    assert!(installer.install().await.is_err());
}

/// ts: install verifies, validates and activates the exact pinned members
#[tokio::test]
async fn install_verifies_validates_and_activates_the_exact_pinned_members() {
    let dir = tempfile::tempdir().unwrap();
    let archive = good_archive();
    let deps = Arc::new(MockDeps::new(archive.clone()));
    let installer = AcpRuntimeInstaller::new(
        make_release(&archive, "2.0.0", None),
        Some(AcpPlatformKey::DarwinArm64),
        dir.path(),
        deps.clone(),
    );
    let phases: Arc<Mutex<Vec<AcpHarnessInstallPhase>>> = Arc::new(Mutex::new(Vec::new()));
    let phases_cb = Arc::clone(&phases);
    installer.on_change(move |st| {
        if let AcpRuntimeState::Installing { progress, .. } = st {
            let mut g = phases_cb.lock().unwrap();
            if g.last().copied() != Some(progress.phase) {
                g.push(progress.phase);
            }
        }
    });

    installer.install().await.unwrap();
    assert_eq!(deps.validations.load(Ordering::SeqCst), 1);
    assert!(matches!(installer.state(), AcpRuntimeState::Installed { .. }));
    let lease = installer.acquire().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for name in ["server", "helper"] {
            let mode = std::fs::metadata(lease.runtime_dir.join(name)).unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0o111, "{name} is executable");
        }
    }
    lease.release();
    assert_eq!(
        *phases.lock().unwrap(),
        vec![
            AcpHarnessInstallPhase::Downloading,
            AcpHarnessInstallPhase::Verifying,
            AcpHarnessInstallPhase::Extracting,
            AcpHarnessInstallPhase::Validating,
            AcpHarnessInstallPhase::Activating,
        ]
    );
}

/// ts: a tampered download is refused and nothing is installed
#[tokio::test]
async fn a_tampered_download_is_refused_and_nothing_is_installed() {
    let dir = tempfile::tempdir().unwrap();
    let archive = good_archive();
    let mut tampered = archive.clone();
    let idx = tampered.len() - 30;
    tampered[idx] ^= 0xff;
    let installer = AcpRuntimeInstaller::new(
        make_release(&archive, "2.0.0", None),
        Some(AcpPlatformKey::DarwinArm64),
        dir.path(),
        Arc::new(MockDeps::new(tampered)),
    );
    let err = installer.install().await.unwrap_err();
    assert!(err.message.contains("size or SHA-256"));
    assert!(matches!(installer.state(), AcpRuntimeState::Failed { .. }));
    assert!(!dir.path().join("darwin-arm64").join("versions").exists());
}

/// ts: a download larger than pinned is cut off
#[tokio::test]
async fn a_download_larger_than_pinned_is_cut_off() {
    let dir = tempfile::tempdir().unwrap();
    let archive = good_archive();
    let mut oversized = archive.clone();
    oversized.extend_from_slice(&[0u8; 64]);
    let installer = AcpRuntimeInstaller::new(
        make_release(&archive, "2.0.0", None),
        Some(AcpPlatformKey::DarwinArm64),
        dir.path(),
        Arc::new(MockDeps::new(oversized)),
    );
    let err = installer.install().await.unwrap_err();
    assert!(err.message.contains("larger than expected"));
}

/// ts: archives with unexpected, missing or resized members are refused
#[tokio::test]
async fn archives_with_unexpected_missing_or_resized_members_are_refused() {
    let extra = build_stored_zip(&[("server", SERVER), ("helper", HELPER), ("payload", b"x")]);
    let d1 = tempfile::tempdir().unwrap();
    let i1 = AcpRuntimeInstaller::new(
        make_release(&extra, "2.0.0", None),
        Some(AcpPlatformKey::DarwinArm64),
        d1.path(),
        Arc::new(MockDeps::new(extra)),
    );
    assert!(i1.install().await.unwrap_err().message.contains("expected files"));

    let traversal = build_stored_zip(&[("server", SERVER), ("../helper", HELPER)]);
    let d2 = tempfile::tempdir().unwrap();
    let i2 = AcpRuntimeInstaller::new(
        make_release(&traversal, "2.0.0", None),
        Some(AcpPlatformKey::DarwinArm64),
        d2.path(),
        Arc::new(MockDeps::new(traversal)),
    );
    let e2 = i2.install().await.unwrap_err().message;
    assert!(e2.contains("unexpected") || e2.contains("could not be extracted"));

    let resized = build_stored_zip(&[("server", SERVER), ("helper", b"different length helper\n")]);
    let d3 = tempfile::tempdir().unwrap();
    let i3 = AcpRuntimeInstaller::new(
        make_release(&resized, "2.0.0", None),
        Some(AcpPlatformKey::DarwinArm64),
        d3.path(),
        Arc::new(MockDeps::new(resized)),
    );
    assert!(i3.install().await.unwrap_err().message.contains("unexpected files"));
}

/// ts: low disk space is reported before anything is downloaded
#[tokio::test]
async fn low_disk_space_is_reported_before_anything_is_downloaded() {
    let dir = tempfile::tempdir().unwrap();
    let archive = good_archive();
    let mut deps = MockDeps::new(archive.clone());
    deps.free = 1024;
    let deps = Arc::new(deps);
    let installer = AcpRuntimeInstaller::new(
        make_release(&archive, "2.0.0", None),
        Some(AcpPlatformKey::DarwinArm64),
        dir.path(),
        deps.clone(),
    );
    let err = installer.install().await.unwrap_err();
    assert!(err.message.contains("MB free"));
    assert_eq!(deps.fetches.load(Ordering::SeqCst), 0);
}

/// ts: a runtime that fails its identity check is never activated
#[tokio::test]
async fn a_runtime_that_fails_its_identity_check_is_never_activated() {
    let dir = tempfile::tempdir().unwrap();
    let archive = good_archive();
    let mut deps = MockDeps::new(archive.clone());
    deps.validate_err = Some("The installed runtime is not Google Antigravity.".into());
    let installer = AcpRuntimeInstaller::new(
        make_release(&archive, "2.0.0", None),
        Some(AcpPlatformKey::DarwinArm64),
        dir.path(),
        Arc::new(deps),
    );
    let err = installer.install().await.unwrap_err();
    assert!(err.message.contains("not Google Antigravity"));
    assert!(matches!(installer.state(), AcpRuntimeState::Failed { .. }));
    assert!(installer.acquire().is_err());
}

/// ts: cancelling an install leaves nothing behind
#[tokio::test]
async fn cancelling_an_install_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let archive = good_archive();
    let mut deps = MockDeps::new(archive.clone());
    deps.stall_gate = Some(Arc::new(Notify::new()));
    let installer = Arc::new(AcpRuntimeInstaller::new(
        make_release(&archive, "2.0.0", None),
        Some(AcpPlatformKey::DarwinArm64),
        dir.path(),
        Arc::new(deps),
    ));
    let inst_clone = Arc::clone(&installer);
    let handle = tokio::spawn(async move { inst_clone.install().await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(matches!(installer.state(), AcpRuntimeState::Installing { .. }));
    installer.cancel();
    assert!(handle.await.unwrap().is_err());
    match installer.state() {
        AcpRuntimeState::Failed { message, .. } => assert!(message.contains("cancelled")),
        other => panic!("expected Failed, got {other:?}"),
    }
    assert!(!dir.path().join("darwin-arm64").join("versions").exists());
}

/// ts: removal waits for running processes, and a restart recognises an intact install only
#[tokio::test]
async fn removal_waits_for_running_processes_and_a_restart_recognises_an_intact_install_only() {
    let dir = tempfile::tempdir().unwrap();
    let archive = good_archive();
    let rel = make_release(&archive, "2.0.0", None);
    let installer = AcpRuntimeInstaller::new(
        rel.clone(),
        Some(AcpPlatformKey::DarwinArm64),
        dir.path(),
        Arc::new(MockDeps::new(archive.clone())),
    );
    installer.install().await.unwrap();
    let lease = installer.acquire().unwrap();
    assert!(installer.remove().await.unwrap_err().message.contains("Stop running chats"));
    lease.release();

    let reopened = AcpRuntimeInstaller::new(
        rel.clone(),
        Some(AcpPlatformKey::DarwinArm64),
        dir.path(),
        Arc::new(MockDeps::new(archive.clone())),
    );
    assert!(matches!(reopened.load().await, AcpRuntimeState::Installed { .. }));
    let leased = reopened.acquire().unwrap();
    std::fs::remove_file(leased.runtime_dir.join("helper")).unwrap();
    leased.release();

    let damaged =
        AcpRuntimeInstaller::new(rel, Some(AcpPlatformKey::DarwinArm64), dir.path(), Arc::new(MockDeps::new(archive)));
    assert!(matches!(damaged.load().await, AcpRuntimeState::NotInstalled { .. }));

    installer.remove().await.unwrap();
    assert!(matches!(installer.state(), AcpRuntimeState::NotInstalled { .. }));
    assert!(!dir.path().join("darwin-arm64").exists());
}

/// ts: a pin newer than the installed runtime offers an update
#[tokio::test]
async fn a_pin_newer_than_the_installed_runtime_offers_an_update() {
    let dir = tempfile::tempdir().unwrap();
    let archive = good_archive();
    let installer = AcpRuntimeInstaller::new(
        make_release(&archive, "2.0.0", None),
        Some(AcpPlatformKey::DarwinArm64),
        dir.path(),
        Arc::new(MockDeps::new(archive)),
    );
    installer.install().await.unwrap();

    let new_server = b"#!/bin/sh\necho new\n";
    let newer = build_stored_zip(&[("server", new_server), ("helper", HELPER)]);
    let next_rel = make_release(
        &newer,
        "2.1.0",
        Some(vec![
            AcpReleaseMember { name: "server".into(), bytes: new_server.len() as u64 },
            AcpReleaseMember { name: "helper".into(), bytes: HELPER.len() as u64 },
        ]),
    );
    let next = AcpRuntimeInstaller::new(
        next_rel,
        Some(AcpPlatformKey::DarwinArm64),
        dir.path(),
        Arc::new(MockDeps::new(newer)),
    );
    match next.load().await {
        AcpRuntimeState::UpdateAvailable { installed_version, .. } => assert_eq!(installed_version, "2.0.0"),
        other => panic!("expected UpdateAvailable, got {other:?}"),
    }
}

/// ts: loading after an interrupted install removes its staging files
#[tokio::test]
async fn loading_after_an_interrupted_install_removes_its_staging_files() {
    let dir = tempfile::tempdir().unwrap();
    let archive = good_archive();
    let installer = AcpRuntimeInstaller::new(
        make_release(&archive, "2.0.0", None),
        Some(AcpPlatformKey::DarwinArm64),
        dir.path(),
        Arc::new(MockDeps::new(archive)),
    );
    let staging = dir.path().join("darwin-arm64").join("staging-left-behind");
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(staging.join("runtime.zip"), "partial").unwrap();
    installer.load().await;
    let remaining: Vec<_> = std::fs::read_dir(dir.path().join("darwin-arm64")).unwrap().collect();
    assert!(remaining.is_empty());
}
