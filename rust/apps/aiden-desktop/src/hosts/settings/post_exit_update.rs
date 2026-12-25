//! What `main.rs` still does for an update once the app is gone.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_updater::AppUpdateService;

/// Action executed in `main.rs` ONLY AFTER `rune_app(...).run()` completes protected shutdown
/// and `ProfileLease` (`<userData>/aiden-rust.lock`) has been released.
enum PostExitUpdateAction {
    InstallAndRelaunch(AppUpdateService),
    InstallOnly(AppUpdateService),
    RelaunchExecutable(PathBuf),
    Custom(Box<dyn FnOnce() + Send>),
}

/// Shared slot bridging [`crate::app::App`] and `main.rs` so update installation and relaunch
/// never race against the live process's `ProfileLease`.
#[derive(Clone, Default)]
pub struct PostExitUpdateSlot {
    inner: Arc<Mutex<Option<PostExitUpdateAction>>>,
}

impl PostExitUpdateSlot {
    /// Empty slot.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether a post-exit install/relaunch action is already armed.
    pub fn is_armed(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// Arm macOS/AppImage install + relaunch after lease release ("Update and restart").
    pub fn arm_install_and_relaunch(&self, service: AppUpdateService) {
        *self.inner.lock().unwrap_or_else(|e| e.into_inner()) = Some(PostExitUpdateAction::InstallAndRelaunch(service));
    }

    /// Arm quiet macOS/AppImage install without relaunch after lease release (ordinary quit).
    pub fn arm_install_only(&self, service: AppUpdateService) {
        *self.inner.lock().unwrap_or_else(|e| e.into_inner()) = Some(PostExitUpdateAction::InstallOnly(service));
    }

    /// Arm relaunch of an already-upgraded executable (Linux DEB/RPM after `pkexec` succeeded).
    pub fn arm_relaunch_executable(&self, executable: PathBuf) {
        *self.inner.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(PostExitUpdateAction::RelaunchExecutable(executable));
    }

    /// Arm a custom post-exit callback (used by tests verifying lease-release ordering).
    pub fn arm_custom(&self, action: Box<dyn FnOnce() + Send>) {
        *self.inner.lock().unwrap_or_else(|e| e.into_inner()) = Some(PostExitUpdateAction::Custom(action));
    }

    /// Forget the armed action: the quit it belonged to was cancelled.
    pub fn withdraw(&self) {
        *self.inner.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Execute the armed post-exit action once `ProfileLease` has been dropped. Returns whether
    /// another app starts because of it.
    pub fn run_after_lease_release(&self) -> bool {
        let action = self.inner.lock().unwrap_or_else(|e| e.into_inner()).take();
        match action {
            Some(PostExitUpdateAction::InstallAndRelaunch(service)) => {
                service.install_update_with_relaunch(true) == aiden_updater::AppUpdateRestartResult::Accepted
            }
            Some(PostExitUpdateAction::InstallOnly(service)) => {
                let _ = service.install_downloaded_update_without_relaunch();
                false
            }
            Some(PostExitUpdateAction::RelaunchExecutable(executable)) => {
                !executable.as_os_str().is_empty() && std::process::Command::new(executable).spawn_locked().is_ok()
            }
            Some(PostExitUpdateAction::Custom(action)) => {
                action();
                true
            }
            None => false,
        }
    }
}
