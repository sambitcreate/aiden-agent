//! Launch ACP agent processes from an installed runtime (`main/services/acp/launcher.ts`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use uuid::Uuid;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use crate::errors::{AcpHarnessError, AcpHarnessErrorCode};
use crate::harness::{AcpHarnessDefinition, AcpLaunchContext, AcpLaunchPurpose};
use crate::installer::{AcpRuntimeInstaller, AcpRuntimeLease};
use crate::pid_ledger::{ACP_RUN_MARKER_ENV, AcpPidLedger};
use crate::process::{AcpProcess, AcpProcessOptions, LineCallback};

#[derive(Clone, Default)]
pub struct AcpLaunchObservers {
    /// Each redacted, ANSI-free stderr record.
    pub on_stderr_line: Option<LineCallback>,
    /// Raw stderr lines, only for an interactive sign-in that must read an authorization URL.
    pub on_raw_stderr_line: Option<LineCallback>,
}

#[async_trait]
pub trait AcpLaunchedProcess: Send + Sync {
    fn process(&self) -> &Arc<AcpProcess>;
    async fn dispose(&self);
}

#[async_trait]
pub trait AcpProcessLauncher: Send + Sync {
    async fn launch(
        &self,
        purpose: AcpLaunchPurpose,
        cwd: &str,
        observers: AcpLaunchObservers,
    ) -> Result<Arc<dyn AcpLaunchedProcess>, AcpHarnessError>;
}

/// `hookDirectory`.
pub fn hook_directory(state_dir: &str, temporary: Option<&str>) -> String {
    let preferred = Path::new(state_dir).join("hooks");
    let pref_str = preferred.to_string_lossy().into_owned();
    if !pref_str.chars().any(|c| c.is_whitespace() || c == ':' || c == ';') {
        return pref_str;
    }
    let tmp = temporary.map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    #[cfg(unix)]
    let uid = rustix::process::getuid().as_raw().to_string();
    #[cfg(not(unix))]
    let uid = "user".to_owned();
    tmp.join(format!("aiden-acp-hooks-{uid}")).to_string_lossy().into_owned()
}

pub struct AcpLauncherOptions {
    pub definition: Arc<dyn AcpHarnessDefinition>,
    pub installer: Arc<AcpRuntimeInstaller>,
    pub state_dir: PathBuf,
    pub tmp_root: PathBuf,
    pub ledger: Arc<AcpPidLedger>,
    pub browser_url_marker: Option<String>,
}

struct ManagedLaunchedProcess {
    id: u64,
    process: Arc<AcpProcess>,
    lease: Mutex<Option<AcpRuntimeLease>>,
    tmp_dir: PathBuf,
    live: Arc<Mutex<HashMap<u64, Arc<ManagedLaunchedProcess>>>>,
    disposing: tokio::sync::Mutex<bool>,
}

#[async_trait]
impl AcpLaunchedProcess for ManagedLaunchedProcess {
    fn process(&self) -> &Arc<AcpProcess> {
        &self.process
    }

    async fn dispose(&self) {
        let mut disposed = self.disposing.lock().await;
        if *disposed {
            return;
        }
        *disposed = true;
        self.process.close().await;
        if let Some(lease) = self.lease.lock().unwrap_or_else(|e| e.into_inner()).take() {
            lease.release();
        }
        drop(std::fs::remove_dir_all(&self.tmp_dir));
        self.live.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.id);
    }
}

pub struct AcpRuntimeLauncher {
    options: AcpLauncherOptions,
    live: Arc<Mutex<HashMap<u64, Arc<ManagedLaunchedProcess>>>>,
    next_id: AtomicU64,
    closed: AtomicBool,
    starting: Arc<tokio::sync::RwLock<()>>,
}

impl AcpRuntimeLauncher {
    pub fn new(options: AcpLauncherOptions) -> Self {
        Self {
            options,
            live: Arc::new(Mutex::new(HashMap::new())),
            next_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            starting: Arc::new(tokio::sync::RwLock::new(())),
        }
    }

    pub async fn launch_with(
        &self,
        purpose: AcpLaunchPurpose,
        cwd: &str,
        observers: AcpLaunchObservers,
        lease_override: Option<AcpRuntimeLease>,
    ) -> Result<Arc<dyn AcpLaunchedProcess>, AcpHarnessError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(AcpHarnessError::new(AcpHarnessErrorCode::Unavailable, "The agent runtime is shutting down."));
        }
        let _read_guard = self.starting.read().await;
        if self.closed.load(Ordering::SeqCst) {
            return Err(AcpHarnessError::new(AcpHarnessErrorCode::Unavailable, "The agent runtime is shutting down."));
        }
        let launched = self.start(purpose, cwd, observers, lease_override).await?;
        if self.closed.load(Ordering::SeqCst) {
            launched.dispose().await;
            return Err(AcpHarnessError::new(AcpHarnessErrorCode::Unavailable, "The agent runtime is shutting down."));
        }
        Ok(launched)
    }

    pub async fn shutdown(&self) {
        self.closed.store(true, Ordering::SeqCst);
        // Wait for every in-flight start to complete.
        let _write_guard = self.starting.write().await;
        let all_live: Vec<Arc<ManagedLaunchedProcess>> =
            self.live.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
        for item in all_live {
            item.dispose().await;
        }
    }

    pub async fn sweep(&self) {
        let _ = self.options.ledger.sweep().await;
        let Ok(entries) = std::fs::read_dir(&self.options.tmp_root) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("run-") {
                drop(std::fs::remove_dir_all(entry.path()));
            }
        }
    }

    async fn start(
        &self,
        purpose: AcpLaunchPurpose,
        cwd: &str,
        observers: AcpLaunchObservers,
        lease_override: Option<AcpRuntimeLease>,
    ) -> Result<Arc<ManagedLaunchedProcess>, AcpHarnessError> {
        let lease = match lease_override {
            Some(l) => l,
            None => self.options.installer.acquire()?,
        };
        let create_result: Result<Arc<ManagedLaunchedProcess>, AcpHarnessError> = async {
            std::fs::create_dir_all(&self.options.tmp_root)
                .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Spawn, e.to_string()))?;
            #[cfg(unix)]
            drop(std::fs::set_permissions(&self.options.tmp_root, std::fs::Permissions::from_mode(0o700)));

            let tmp_dir = self.options.tmp_root.join(format!("run-{}", &Uuid::new_v4().simple().to_string()[..12]));
            std::fs::create_dir_all(&tmp_dir)
                .map_err(|e| AcpHarnessError::new(AcpHarnessErrorCode::Spawn, e.to_string()))?;
            #[cfg(unix)]
            drop(std::fs::set_permissions(&tmp_dir, std::fs::Permissions::from_mode(0o700)));

            let browser_hook = self.write_browser_hook();
            let context = AcpLaunchContext {
                runtime_dir: lease.runtime_dir.to_string_lossy().into_owned(),
                asset: lease.asset.clone(),
                state_dir: self.options.state_dir.to_string_lossy().into_owned(),
                tmp_dir: tmp_dir.to_string_lossy().into_owned(),
                cwd: cwd.to_owned(),
                purpose,
                browser_hook,
            };
            let mut spec = match self.options.definition.prepare_launch(&context).await {
                Ok(s) => s,
                Err(e) => {
                    drop(std::fs::remove_dir_all(&tmp_dir));
                    return Err(e);
                }
            };
            let marker = Uuid::new_v4().simple().to_string();
            spec.env.insert(ACP_RUN_MARKER_ENV.to_owned(), marker.clone());

            let ledger_spawn = Arc::clone(&self.options.ledger);
            let ledger_exit = Arc::clone(&self.options.ledger);
            let cmd_for_ledger = spec.command.clone();
            let marker_for_ledger = marker.clone();
            let def_noise = Arc::clone(&self.options.definition);

            let proc = match AcpProcess::spawn(AcpProcessOptions {
                command: spec.command,
                args: spec.args,
                cwd: PathBuf::from(cwd),
                env: spec.env,
                on_stderr_line: observers.on_stderr_line,
                on_raw_stderr_line: observers.on_raw_stderr_line,
                on_stdout_noise: Some(Arc::new(move |line| def_noise.observe_stdout_noise(line))),
                on_spawn: Some(Arc::new(move |pid| {
                    ledger_spawn.record(pid, &cmd_for_ledger, Some(&marker_for_ledger));
                })),
                on_exit: Some(Arc::new(move |pid| ledger_exit.release(pid))),
            }) {
                Ok(p) => p,
                Err(e) => {
                    drop(std::fs::remove_dir_all(&tmp_dir));
                    return Err(e);
                }
            };

            let id = self.next_id.fetch_add(1, Ordering::SeqCst);
            let managed = Arc::new(ManagedLaunchedProcess {
                id,
                process: proc,
                lease: Mutex::new(Some(lease)),
                tmp_dir,
                live: Arc::clone(&self.live),
                disposing: tokio::sync::Mutex::new(false),
            });
            self.live.lock().unwrap_or_else(|e| e.into_inner()).insert(id, Arc::clone(&managed));
            Ok(managed)
        }
        .await;

        create_result
    }

    fn write_browser_hook(&self) -> Option<String> {
        let marker = self.options.browser_url_marker.as_deref()?;
        if cfg!(windows) {
            return None;
        }
        let dir = PathBuf::from(hook_directory(&self.options.state_dir.to_string_lossy(), None));
        std::fs::create_dir_all(&dir).ok()?;
        #[cfg(unix)]
        drop(std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)));
        let file = dir.join("capture-browser-url.sh");
        let script = format!("#!/bin/sh\nprintf '%s%s\\n' '{marker}' \"$1\" >&2\nexit 0\n");
        std::fs::write(&file, script).ok()?;
        #[cfg(unix)]
        drop(std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700)));
        Some(file.to_string_lossy().into_owned())
    }
}

#[async_trait]
impl AcpProcessLauncher for AcpRuntimeLauncher {
    async fn launch(
        &self,
        purpose: AcpLaunchPurpose,
        cwd: &str,
        observers: AcpLaunchObservers,
    ) -> Result<Arc<dyn AcpLaunchedProcess>, AcpHarnessError> {
        self.launch_with(purpose, cwd, observers, None).await
    }
}
