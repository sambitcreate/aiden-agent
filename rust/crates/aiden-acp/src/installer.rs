//! Consent-gated installer for a pinned ACP agent release (`main/services/acp/installer.ts`).

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use flate2::read::DeflateDecoder;
use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use crate::errors::{AcpHarnessError, AcpHarnessErrorCode, abort_error, error_message};
use crate::harness::{AcpPlatformAsset, AcpPlatformKey, AcpRelease};
use crate::shared::AcpHarnessInstallPhase;

pub const FREE_SPACE_MARGIN: u64 = 256 * 1024 * 1024;
const COMPLETE_MARKER: &str = ".install-complete.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpInstallProgress {
    pub phase: AcpHarnessInstallPhase,
    pub received_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpRuntimeState {
    Unsupported { reason: String },
    NotInstalled { version: String, download_bytes: u64, required_bytes: u64 },
    Installing { version: String, progress: AcpInstallProgress },
    Installed { version: String, runtime_dir: PathBuf },
    UpdateAvailable { installed_version: String, version: String, download_bytes: u64, required_bytes: u64 },
    Failed { version: String, message: String, download_bytes: u64, required_bytes: u64 },
}

pub struct AcpDownloadResponse {
    pub status: u16,
    pub body: Option<BoxStream<'static, Result<Vec<u8>, std::io::Error>>>,
}

#[async_trait]
pub trait AcpInstallerDependencies: Send + Sync {
    async fn fetch(&self, url: &str, cancel: CancellationToken) -> Result<AcpDownloadResponse, String>;
    async fn free_bytes(&self, directory: &Path) -> Result<u64, String>;
    async fn validate(
        &self,
        runtime_dir: &Path,
        asset: &AcpPlatformAsset,
        cancel: CancellationToken,
    ) -> Result<(), String>;
    async fn after_extract(&self, _runtime_dir: &Path) -> Result<(), String> {
        Ok(())
    }
}

pub struct AcpRuntimeLease {
    pub runtime_dir: PathBuf,
    pub asset: AcpPlatformAsset,
    pub version: String,
    on_release: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl std::fmt::Debug for AcpRuntimeLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpRuntimeLease")
            .field("runtime_dir", &self.runtime_dir)
            .field("version", &self.version)
            .finish()
    }
}

impl AcpRuntimeLease {
    pub fn new(
        runtime_dir: PathBuf,
        asset: AcpPlatformAsset,
        version: String,
        on_release: impl FnOnce() + Send + 'static,
    ) -> Self {
        Self { runtime_dir, asset, version, on_release: Mutex::new(Some(Box::new(on_release))) }
    }

    pub fn release(&self) {
        if let Some(cb) = self.on_release.lock().unwrap_or_else(|e| e.into_inner()).take() {
            cb();
        }
    }
}

impl Drop for AcpRuntimeLease {
    fn drop(&mut self) {
        self.release();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ActivePointer {
    version: String,
    sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompleteMarker {
    version: String,
    sha256: String,
    installed_at: String,
}

pub fn required_install_bytes(asset: &AcpPlatformAsset) -> u64 {
    let members_total: u64 = asset.members.iter().map(|m| m.bytes).sum();
    asset.archive_bytes.saturating_add(members_total).saturating_add(FREE_SPACE_MARGIN)
}

struct ActiveInstall {
    cancel: CancellationToken,
    progress: AcpInstallProgress,
    done: Arc<Notify>,
    result: Option<Result<(), AcpHarnessError>>,
}

pub type RuntimeStateListener = Arc<dyn Fn(&AcpRuntimeState) + Send + Sync>;

struct InstallerInner {
    installing: Option<ActiveInstall>,
    failure: Option<String>,
    active: Option<ActivePointer>,
    leases: usize,
    removing: bool,
    listeners: Vec<(u64, RuntimeStateListener)>,
    next_listener_id: u64,
}

pub struct AcpRuntimeInstaller {
    release: AcpRelease,
    platform: Option<AcpPlatformKey>,
    asset: Option<AcpPlatformAsset>,
    base_dir: PathBuf,
    deps: Arc<dyn AcpInstallerDependencies>,
    inner: Arc<Mutex<InstallerInner>>,
}

impl AcpRuntimeInstaller {
    pub fn new(
        release: AcpRelease,
        platform: Option<AcpPlatformKey>,
        base_dir: impl Into<PathBuf>,
        deps: Arc<dyn AcpInstallerDependencies>,
    ) -> Self {
        let asset = platform.and_then(|k| release.platforms.get(&k).cloned());
        Self {
            release,
            platform,
            asset,
            base_dir: base_dir.into(),
            deps,
            inner: Arc::new(Mutex::new(InstallerInner {
                installing: None,
                failure: None,
                active: None,
                leases: 0,
                removing: false,
                listeners: Vec::new(),
                next_listener_id: 1,
            })),
        }
    }

    pub fn download_host(&self) -> Option<String> {
        let asset = self.asset.as_ref()?;
        let parsed = Url::parse(&asset.url).ok()?;
        let host = parsed.host_str()?;
        match parsed.port() {
            Some(port) => Some(format!("{host}:{port}")),
            None => Some(host.to_owned()),
        }
    }

    pub fn platform_dir(&self) -> PathBuf {
        self.base_dir.join(self.platform.map_or("unsupported", AcpPlatformKey::as_str))
    }

    fn version_dir(&self, sha256: &str) -> PathBuf {
        self.platform_dir().join("versions").join(sha256)
    }

    fn pointer_file(&self) -> PathBuf {
        self.platform_dir().join("active.json")
    }

    pub async fn load(&self) -> AcpRuntimeState {
        let active = self.read_pointer();
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.active = active;
        }
        let is_installing = self.inner.lock().unwrap_or_else(|e| e.into_inner()).installing.is_some();
        if !is_installing && let Ok(entries) = std::fs::read_dir(self.platform_dir()) {
            for entry in entries.flatten() {
                let still_idle = self.inner.lock().unwrap_or_else(|e| e.into_inner()).installing.is_none();
                if !still_idle {
                    break;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with("staging-") {
                    drop(std::fs::remove_dir_all(entry.path()));
                }
            }
        }
        self.state()
    }

    pub fn on_change(&self, listener: impl Fn(&AcpRuntimeState) + Send + Sync + 'static) -> u64 {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let id = inner.next_listener_id;
        inner.next_listener_id += 1;
        inner.listeners.push((id, Arc::new(listener)));
        id
    }

    pub fn off_change(&self, id: u64) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.listeners.retain(|(lid, _)| *lid != id);
    }

    pub fn state(&self) -> AcpRuntimeState {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        self.compute_state(&inner)
    }

    fn compute_state(&self, inner: &InstallerInner) -> AcpRuntimeState {
        let Some(asset) = &self.asset else {
            return AcpRuntimeState::Unsupported {
                reason: "Google does not publish this runtime for this computer.".to_owned(),
            };
        };
        let download_bytes = asset.archive_bytes;
        let required_bytes = required_install_bytes(asset);
        if let Some(inst) = &inner.installing {
            return AcpRuntimeState::Installing {
                version: self.release.version.clone(),
                progress: inst.progress.clone(),
            };
        }
        if let Some(active) = &inner.active
            && active.sha256 == asset.sha256
        {
            return AcpRuntimeState::Installed {
                version: self.release.version.clone(),
                runtime_dir: self.version_dir(&asset.sha256),
            };
        }
        if let Some(message) = &inner.failure {
            return AcpRuntimeState::Failed {
                version: self.release.version.clone(),
                message: message.clone(),
                download_bytes,
                required_bytes,
            };
        }
        if let Some(active) = &inner.active {
            return AcpRuntimeState::UpdateAvailable {
                installed_version: active.version.clone(),
                version: self.release.version.clone(),
                download_bytes,
                required_bytes,
            };
        }
        AcpRuntimeState::NotInstalled { version: self.release.version.clone(), download_bytes, required_bytes }
    }

    pub fn in_use(&self) -> bool {
        self.lease_count() > 0
    }

    /// Leases handed out by [`Self::acquire`] and not yet released.
    pub fn lease_count(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).leases
    }

    pub fn acquire(&self) -> Result<AcpRuntimeLease, AcpHarnessError> {
        let asset = self.asset.as_ref().ok_or_else(|| {
            AcpHarnessError::new(
                AcpHarnessErrorCode::Install,
                "The runtime is not installed. Install it in Settings → Models & Providers → Providers.",
            )
        })?;
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let matches = inner.active.as_ref().is_some_and(|a| a.sha256 == asset.sha256);
        if inner.removing || !matches {
            let msg = if inner.active.is_some() && !inner.removing {
                "This version of Aiden needs a newer runtime. Update it in Settings → Models & Providers → Providers."
            } else {
                "The runtime is not installed. Install it in Settings → Models & Providers → Providers."
            };
            return Err(AcpHarnessError::new(AcpHarnessErrorCode::Install, msg));
        }
        inner.leases += 1;
        let inner_arc = Arc::clone(&self.inner);
        Ok(AcpRuntimeLease::new(
            self.version_dir(&asset.sha256),
            asset.clone(),
            self.release.version.clone(),
            move || {
                let mut guard = inner_arc.lock().unwrap_or_else(|e| e.into_inner());
                guard.leases = guard.leases.saturating_sub(1);
            },
        ))
    }

    fn emit(&self) {
        let (state, listeners) = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let state = self.compute_state(&inner);
            let listeners: Vec<RuntimeStateListener> = inner.listeners.iter().map(|(_, cb)| Arc::clone(cb)).collect();
            (state, listeners)
        };
        for cb in listeners {
            cb(&state);
        }
    }

    fn set_progress(&self, phase: Option<AcpHarnessInstallPhase>, received: Option<u64>) {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(inst) = &mut inner.installing {
                if let Some(p) = phase {
                    inst.progress.phase = p;
                }
                if let Some(r) = received {
                    inst.progress.received_bytes = Some(r);
                }
            }
        }
        self.emit();
    }

    pub async fn install(&self) -> Result<(), AcpHarnessError> {
        let asset = self
            .asset
            .clone()
            .ok_or_else(|| AcpHarnessError::new(AcpHarnessErrorCode::Install, "This computer is not supported."))?;
        enum InstallAction {
            Wait(Arc<Notify>),
            AlreadyInstalled,
            Start(CancellationToken, Arc<Notify>),
        }
        let action = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.removing {
                return Err(AcpHarnessError::new(
                    AcpHarnessErrorCode::Install,
                    "Wait for the removal to finish first.",
                ));
            }
            if let Some(existing) = &inner.installing {
                InstallAction::Wait(Arc::clone(&existing.done))
            } else if inner.active.as_ref().is_some_and(|a| a.sha256 == asset.sha256) {
                InstallAction::AlreadyInstalled
            } else {
                let cancel = CancellationToken::new();
                let done = Arc::new(Notify::new());
                inner.failure = None;
                inner.installing = Some(ActiveInstall {
                    cancel: cancel.clone(),
                    progress: AcpInstallProgress {
                        phase: AcpHarnessInstallPhase::Downloading,
                        received_bytes: Some(0),
                        total_bytes: Some(asset.archive_bytes),
                    },
                    done: Arc::clone(&done),
                    result: None,
                });
                InstallAction::Start(cancel, done)
            }
        };
        let (cancel, done_notify) = match action {
            InstallAction::AlreadyInstalled => return Ok(()),
            InstallAction::Wait(notify) => {
                notify.notified().await;
                let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                return if let Some(msg) = &guard.failure {
                    Err(AcpHarnessError::new(AcpHarnessErrorCode::Install, msg.clone()))
                } else {
                    Ok(())
                };
            }
            InstallAction::Start(cancel, done) => (cancel, done),
        };
        self.emit();

        let res = self.install_once(&asset, cancel.clone()).await;
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            match &res {
                Ok(()) => inner.failure = None,
                Err(err) => {
                    inner.failure = Some(if cancel.is_cancelled() {
                        "Installation cancelled. Nothing was changed.".to_owned()
                    } else {
                        error_message(&err.message)
                    });
                }
            }
            if let Some(mut inst) = inner.installing.take() {
                inst.result = Some(res.clone());
            }
        }
        done_notify.notify_waiters();
        self.emit();
        res
    }

    pub fn cancel(&self) {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(inst) = &inner.installing {
            inst.cancel.cancel();
        }
    }

    pub async fn remove(&self) -> Result<(), AcpHarnessError> {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.installing.is_some() {
                return Err(AcpHarnessError::new(
                    AcpHarnessErrorCode::Install,
                    "Wait for the installation to finish first.",
                ));
            }
            if inner.leases > 0 {
                return Err(AcpHarnessError::new(
                    AcpHarnessErrorCode::Install,
                    "Stop running chats that use this runtime before removing it.",
                ));
            }
            inner.removing = true;
            inner.active = None;
        }
        let remove_res = std::fs::remove_dir_all(self.platform_dir());
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.removing = false;
            inner.failure = None;
        }
        self.emit();
        if let Err(err) = remove_res
            && err.kind() != std::io::ErrorKind::NotFound
        {
            return Err(AcpHarnessError::new(AcpHarnessErrorCode::Install, err.to_string()));
        }
        Ok(())
    }

    async fn install_once(&self, asset: &AcpPlatformAsset, cancel: CancellationToken) -> Result<(), AcpHarnessError> {
        let platform_dir = self.platform_dir();
        create_private_dir(&platform_dir)?;
        let required = required_install_bytes(asset);
        let free = self
            .deps
            .free_bytes(&platform_dir)
            .await
            .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Install, e))?;
        if free < required {
            let need_mb = required.div_ceil(1_000_000);
            let avail_mb = free / 1_000_000;
            return Err(AcpHarnessError::new(
                AcpHarnessErrorCode::Install,
                format!("Installing needs about {need_mb} MB free, but only {avail_mb} MB is available."),
            ));
        }

        let staging = platform_dir.join(format!("staging-{}", Uuid::new_v4()));
        create_private_dir(&staging)?;

        let result = async {
            let archive = staging.join("runtime.zip");
            self.download(asset, &archive, cancel.clone()).await?;
            self.set_progress(Some(AcpHarnessInstallPhase::Extracting), None);
            let extracted = staging.join("extracted");
            extract_exact_members(&archive, &extracted, asset, &cancel)?;
            drop(std::fs::remove_file(&archive));
            #[cfg(unix)]
            for member in &asset.members {
                let p = extracted.join(&member.name);
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755))
                    .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Install, e.to_string()))?;
            }
            drop(self.deps.after_extract(&extracted).await);
            self.set_progress(Some(AcpHarnessInstallPhase::Validating), None);
            self.deps
                .validate(&extracted, asset, cancel.clone())
                .await
                .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Install, e))?;
            if cancel.is_cancelled() {
                return Err(abort_error(None));
            }
            self.set_progress(Some(AcpHarnessInstallPhase::Activating), None);
            let marker = CompleteMarker {
                version: self.release.version.clone(),
                sha256: asset.sha256.clone(),
                installed_at: "1970-01-01T00:00:00.000Z".to_owned(),
            };
            let marker_json = format!(
                "{}\n",
                serde_json::to_string(&marker)
                    .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Install, e.to_string()))?
            );
            let marker_path = extracted.join(COMPLETE_MARKER);
            std::fs::write(&marker_path, marker_json)
                .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Install, e.to_string()))?;
            #[cfg(unix)]
            drop(std::fs::set_permissions(&marker_path, std::fs::Permissions::from_mode(0o600)));

            let destination = self.version_dir(&asset.sha256);
            if let Some(parent) = destination.parent() {
                create_private_dir(parent)?;
            }
            drop(std::fs::remove_dir_all(&destination));
            std::fs::rename(&extracted, &destination)
                .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Install, e.to_string()))?;

            let pointer = ActivePointer { version: self.release.version.clone(), sha256: asset.sha256.clone() };
            self.write_pointer(&pointer)?;
            {
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.active = Some(pointer);
            }
            self.prune_other_versions(&asset.sha256);
            Ok(())
        }
        .await;

        drop(std::fs::remove_dir_all(&staging));
        result
    }

    async fn download(
        &self,
        asset: &AcpPlatformAsset,
        destination: &Path,
        cancel: CancellationToken,
    ) -> Result<(), AcpHarnessError> {
        let response = tokio::select! {
            _ = cancel.cancelled() => return Err(abort_error(None)),
            r = self.deps.fetch(&asset.url, cancel.clone()) => r.map_err(|_| {
                if cancel.is_cancelled() {
                    abort_error(None)
                } else {
                    AcpHarnessError::new(
                        AcpHarnessErrorCode::Install,
                        "Could not reach Google's download server. Check your connection and try again.",
                    )
                }
            })?,
        };
        if !(200..300).contains(&response.status) || response.body.is_none() {
            return Err(AcpHarnessError::new(
                AcpHarnessErrorCode::Install,
                format!("The download failed (HTTP {}). Try again later.", response.status),
            ));
        }
        let mut stream = match response.body {
            Some(s) => s,
            None => {
                return Err(AcpHarnessError::new(
                    AcpHarnessErrorCode::Install,
                    "The download failed. Try again later.",
                ));
            }
        };
        let mut file = std::fs::File::create(destination)
            .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Install, e.to_string()))?;
        #[cfg(unix)]
        drop(std::fs::set_permissions(destination, std::fs::Permissions::from_mode(0o600)));

        let mut hasher = Sha256::new();
        let mut received: u64 = 0;
        let mut last_report: u64 = 0;

        loop {
            let next_chunk = tokio::select! {
                _ = cancel.cancelled() => return Err(abort_error(None)),
                item = stream.next() => item,
            };
            let Some(chunk_res) = next_chunk else {
                break;
            };
            let chunk = chunk_res.map_err(|_| {
                if cancel.is_cancelled() {
                    abort_error(None)
                } else {
                    AcpHarnessError::new(AcpHarnessErrorCode::Install, "The download was interrupted. Try again.")
                }
            })?;
            received = received.saturating_add(chunk.len() as u64);
            if received > asset.archive_bytes {
                return Err(AcpHarnessError::new(
                    AcpHarnessErrorCode::Install,
                    "The download was larger than expected. Nothing was installed.",
                ));
            }
            hasher.update(&chunk);
            file.write_all(&chunk).map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Install, e.to_string()))?;
            if received.saturating_sub(last_report) > 1_000_000 || received == asset.archive_bytes {
                last_report = received;
                self.set_progress(None, Some(received));
            }
        }
        drop(file);
        if cancel.is_cancelled() {
            return Err(abort_error(None));
        }
        self.set_progress(Some(AcpHarnessInstallPhase::Verifying), Some(received));
        let digest = hex_digest(&hasher.finalize());
        if received != asset.archive_bytes || digest != asset.sha256 {
            return Err(AcpHarnessError::new(
                AcpHarnessErrorCode::Install,
                "The download failed its size or SHA-256 check. Nothing was installed.",
            ));
        }
        let meta = std::fs::metadata(destination)
            .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Install, e.to_string()))?;
        if meta.len() != asset.archive_bytes {
            return Err(AcpHarnessError::new(
                AcpHarnessErrorCode::Install,
                "The download failed its size check. Nothing was installed.",
            ));
        }
        Ok(())
    }

    fn read_pointer(&self) -> Option<ActivePointer> {
        let raw = std::fs::read_to_string(self.pointer_file()).ok()?;
        let parsed: ActivePointer = serde_json::from_str(&raw).ok()?;
        if parsed.sha256.len() != 64 || !parsed.sha256.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            return None;
        }
        let marker_raw = std::fs::read_to_string(self.version_dir(&parsed.sha256).join(COMPLETE_MARKER)).ok()?;
        let marker: ActivePointer = serde_json::from_str(&marker_raw).ok()?;
        if marker.sha256 != parsed.sha256 {
            return None;
        }
        if let Some(asset) = self.release.platforms.values().find(|c| c.sha256 == parsed.sha256) {
            for member in &asset.members {
                let info = std::fs::metadata(self.version_dir(&parsed.sha256).join(&member.name)).ok()?;
                if !info.is_file() || info.len() != member.bytes {
                    return None;
                }
            }
        }
        Some(parsed)
    }

    fn write_pointer(&self, pointer: &ActivePointer) -> Result<(), AcpHarnessError> {
        let file = self.pointer_file();
        let tmp = file.with_extension(format!("json.{}.{}.tmp", std::process::id(), Uuid::new_v4().simple()));
        let body = format!(
            "{}\n",
            serde_json::to_string(pointer)
                .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Install, e.to_string()))?
        );
        std::fs::write(&tmp, body).map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Install, e.to_string()))?;
        #[cfg(unix)]
        drop(std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)));
        std::fs::rename(&tmp, &file).map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Install, e.to_string()))?;
        Ok(())
    }

    fn prune_other_versions(&self, keep: &str) {
        if self.in_use() {
            return;
        }
        let versions = self.platform_dir().join("versions");
        let Ok(entries) = std::fs::read_dir(&versions) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name != keep {
                drop(std::fs::remove_dir_all(entry.path()));
            }
        }
    }
}

fn create_private_dir(path: &Path) -> Result<(), AcpHarnessError> {
    std::fs::create_dir_all(path).map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Install, e.to_string()))?;
    #[cfg(unix)]
    drop(std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)));
    Ok(())
}

fn hex_digest(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        write!(&mut out, "{b:02x}").ok();
    }
    out
}

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let slice: [u8; 2] = buf.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(slice))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let slice: [u8; 4] = buf.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(slice))
}

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xedb8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    crc ^ 0xffff_ffff
}

/// Pure-Rust strict ZIP extractor for pinned ACP releases (`extractExactMembers`).
/// Parses the EOCD + Central Directory, verifies exact entry count, exact member names,
/// no encryption, stored (0) or deflate (8), no path traversal, CRC-32, and exact sizes.
pub fn extract_exact_members(
    archive: &Path,
    destination: &Path,
    asset: &AcpPlatformAsset,
    cancel: &CancellationToken,
) -> Result<(), AcpHarnessError> {
    create_private_dir(destination)?;
    let data = std::fs::read(archive).map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Install, e.to_string()))?;
    if data.len() < 22 {
        return Err(AcpHarnessError::new(
            AcpHarnessErrorCode::Install,
            "The archive could not be extracted. Nothing was installed.",
        ));
    }
    // Locate End of Central Directory record (signature 0x06054b50).
    let search_start = data.len().saturating_sub(22 + 65535);
    let mut eocd_off = None;
    for i in (search_start..=data.len() - 22).rev() {
        if read_u32_le(&data, i) == Some(0x0605_4b50) {
            let comment_len = read_u16_le(&data, i + 20).unwrap_or(0) as usize;
            if i + 22 + comment_len == data.len() {
                eocd_off = Some(i);
                break;
            }
        }
    }
    let Some(eocd) = eocd_off else {
        return Err(AcpHarnessError::new(
            AcpHarnessErrorCode::Install,
            "The archive could not be extracted. Nothing was installed.",
        ));
    };
    let entry_count = read_u16_le(&data, eocd + 10).unwrap_or(0) as usize;
    let cd_size = read_u32_le(&data, eocd + 12).unwrap_or(0) as usize;
    let cd_offset = read_u32_le(&data, eocd + 16).unwrap_or(0) as usize;

    let expected: HashMap<&str, u64> = asset.members.iter().map(|m| (m.name.as_str(), m.bytes)).collect();
    if entry_count != expected.len() {
        return Err(AcpHarnessError::new(
            AcpHarnessErrorCode::Install,
            "The archive does not contain the expected files. Nothing was installed.",
        ));
    }

    let cd_end = cd_offset.saturating_add(cd_size);
    if cd_end > data.len() {
        return Err(AcpHarnessError::new(
            AcpHarnessErrorCode::Install,
            "The archive could not be extracted. Nothing was installed.",
        ));
    }

    let mut seen: HashSet<String> = HashSet::new();
    let mut pos = cd_offset;
    for _ in 0..entry_count {
        if cancel.is_cancelled() {
            return Err(abort_error(None));
        }
        if pos + 46 > cd_end || read_u32_le(&data, pos) != Some(0x0201_4b50) {
            return Err(AcpHarnessError::new(
                AcpHarnessErrorCode::Install,
                "The archive could not be extracted. Nothing was installed.",
            ));
        }
        let flags = read_u16_le(&data, pos + 8).unwrap_or(0);
        let method = read_u16_le(&data, pos + 10).unwrap_or(0);
        let expected_crc = read_u32_le(&data, pos + 16).unwrap_or(0);
        let comp_size = read_u32_le(&data, pos + 20).unwrap_or(0) as usize;
        let uncomp_size = u64::from(read_u32_le(&data, pos + 24).unwrap_or(0));
        let name_len = read_u16_le(&data, pos + 28).unwrap_or(0) as usize;
        let extra_len = read_u16_le(&data, pos + 30).unwrap_or(0) as usize;
        let comment_len = read_u16_le(&data, pos + 32).unwrap_or(0) as usize;
        let local_off = read_u32_le(&data, pos + 42).unwrap_or(0) as usize;
        let name_bytes = data.get(pos + 46..pos + 46 + name_len).ok_or_else(|| {
            AcpHarnessError::new(
                AcpHarnessErrorCode::Install,
                "The archive could not be extracted. Nothing was installed.",
            )
        })?;
        let name = std::str::from_utf8(name_bytes).map_err(|_| {
            AcpHarnessError::new(
                AcpHarnessErrorCode::Install,
                "The archive contains unexpected files. Nothing was installed.",
            )
        })?;
        pos += 46 + name_len + extra_len + comment_len;

        let expected_size = expected.get(name).copied();
        let encrypted = (flags & 1) != 0;
        let unsafe_entry = name.contains('/')
            || name.contains('\\')
            || name.starts_with('.')
            || expected_size.is_none()
            || seen.contains(name)
            || expected_size != Some(uncomp_size)
            || encrypted
            || (method != 0 && method != 8);
        if unsafe_entry {
            return Err(AcpHarnessError::new(
                AcpHarnessErrorCode::Install,
                "The archive contains unexpected files. Nothing was installed.",
            ));
        }
        seen.insert(name.to_owned());

        // Read local file header.
        if local_off + 30 > data.len() || read_u32_le(&data, local_off) != Some(0x0403_4b50) {
            return Err(AcpHarnessError::new(
                AcpHarnessErrorCode::Install,
                "The archive could not be extracted. Nothing was installed.",
            ));
        }
        let l_name_len = read_u16_le(&data, local_off + 26).unwrap_or(0) as usize;
        let l_extra_len = read_u16_le(&data, local_off + 28).unwrap_or(0) as usize;
        let data_start = local_off + 30 + l_name_len + l_extra_len;
        let data_end = data_start.saturating_add(comp_size);
        let compressed = data.get(data_start..data_end).ok_or_else(|| {
            AcpHarnessError::new(
                AcpHarnessErrorCode::Install,
                "The archive could not be extracted. Nothing was installed.",
            )
        })?;

        let extracted_bytes = if method == 0 {
            compressed.to_vec()
        } else {
            let mut decoder = DeflateDecoder::new(compressed);
            let mut out = Vec::with_capacity(uncomp_size as usize);
            decoder.read_to_end(&mut out).map_err(|_| {
                AcpHarnessError::new(
                    AcpHarnessErrorCode::Install,
                    "The archive could not be extracted. Nothing was installed.",
                )
            })?;
            out
        };

        if extracted_bytes.len() as u64 != uncomp_size || crc32_ieee(&extracted_bytes) != expected_crc {
            return Err(AcpHarnessError::new(AcpHarnessErrorCode::Install, "An extracted file has the wrong size."));
        }

        let dest_file = destination.join(name);
        std::fs::write(&dest_file, &extracted_bytes)
            .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Install, e.to_string()))?;
        #[cfg(unix)]
        drop(std::fs::set_permissions(&dest_file, std::fs::Permissions::from_mode(0o700)));
    }

    if seen.len() != expected.len() {
        return Err(AcpHarnessError::new(AcpHarnessErrorCode::Install, "The archive is missing files."));
    }
    Ok(())
}

/// Build a minimal stored ZIP archive (useful for installer tests).
pub fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut locals: Vec<u8> = Vec::new();
    let mut centrals: Vec<u8> = Vec::new();
    let mut offset: u32 = 0;

    for (name, bytes) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32_ieee(bytes);
        let len = bytes.len() as u32;
        let name_len = name_bytes.len() as u16;

        // Local header (30 bytes)
        locals.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        locals.extend_from_slice(&20u16.to_le_bytes());
        locals.extend_from_slice(&0u16.to_le_bytes());
        locals.extend_from_slice(&0u16.to_le_bytes());
        locals.extend_from_slice(&0u16.to_le_bytes());
        locals.extend_from_slice(&0u16.to_le_bytes());
        locals.extend_from_slice(&crc.to_le_bytes());
        locals.extend_from_slice(&len.to_le_bytes());
        locals.extend_from_slice(&len.to_le_bytes());
        locals.extend_from_slice(&name_len.to_le_bytes());
        locals.extend_from_slice(&0u16.to_le_bytes());
        locals.extend_from_slice(name_bytes);
        locals.extend_from_slice(bytes);

        // Central header (46 bytes)
        centrals.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        centrals.extend_from_slice(&20u16.to_le_bytes());
        centrals.extend_from_slice(&20u16.to_le_bytes());
        centrals.extend_from_slice(&0u16.to_le_bytes());
        centrals.extend_from_slice(&0u16.to_le_bytes());
        centrals.extend_from_slice(&0u16.to_le_bytes());
        centrals.extend_from_slice(&0u16.to_le_bytes());
        centrals.extend_from_slice(&crc.to_le_bytes());
        centrals.extend_from_slice(&len.to_le_bytes());
        centrals.extend_from_slice(&len.to_le_bytes());
        centrals.extend_from_slice(&name_len.to_le_bytes());
        centrals.extend_from_slice(&0u16.to_le_bytes());
        centrals.extend_from_slice(&0u16.to_le_bytes());
        centrals.extend_from_slice(&0u16.to_le_bytes());
        centrals.extend_from_slice(&0u16.to_le_bytes());
        centrals.extend_from_slice(&0u32.to_le_bytes());
        centrals.extend_from_slice(&offset.to_le_bytes());
        centrals.extend_from_slice(name_bytes);

        offset = offset.saturating_add(30 + u32::from(name_len) + len);
    }

    let central_size = centrals.len() as u32;
    let count = entries.len() as u16;
    let mut out = Vec::with_capacity(locals.len() + centrals.len() + 22);
    out.extend_from_slice(&locals);
    out.extend_from_slice(&centrals);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}
