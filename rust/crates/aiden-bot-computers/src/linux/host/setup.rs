//! Set up and Update base, Settings' choices, and Remove everything (`performSetup` in `host.ts`).

use std::collections::BTreeSet;
use std::sync::Arc;
use tokio::sync::watch;
use tokio::task::JoinSet;

use super::runtime::{Settled, settled};
use super::status::ready;
use super::{BotComputerHostService, MIN_MEMORY_BYTES, SetupTask, error, invalid, quitting, setup_cancelled, turns};
use crate::bounded_process::CancelToken;
use crate::linux::guest_driver_install::guest_driver_ready;
use crate::linux::image_download::{RestoreImagePhase, RestoreImageProgress};
use crate::linux::shared::{
    BOT_COMPUTER_SET_UP_OFF, BotComputerRunState, BotComputerSetupState, BotComputersSettings,
    BotComputersSettingsPatch, parse_bot_computers_settings_patch,
};
use crate::linux::store::{BotComputerGuestOs, BotComputersMacosMigrationRecord, BotComputersSetupRecord};
use crate::lume_cli::LumeCommand;
use crate::lume_output::parse_lume_vm_list;
use crate::resources::{ResourceNeeds, require_resources};
use crate::types::{BOT_COMPUTER_SECRET_FAMILY, BotComputerError, BotComputerErrorCode, BotComputerStopReason};
use crate::vm_names::is_lume_vm_name_safe;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SetupMode {
    SetUp,
    /// Build the new base beside the old one, and swap it in at the end.
    Update,
}

impl BotComputerHostService {
    pub(super) fn show_setup(&self, setup: BotComputerSetupState) {
        self.inner.lock().unwrap().setup_state = Some(setup);
        self.emit(None);
    }

    /// Build the base. With a working one, Set up (which is also Settings' "Try again" after a failed
    /// update) updates it instead: it never rebuilds, in place, the base the computers came from.
    pub async fn set_up(&self) -> Result<(), BotComputerError> {
        self.set_up_or_update().await
    }

    pub async fn update_base(&self) -> Result<(), BotComputerError> {
        self.set_up_or_update().await
    }

    async fn set_up_or_update(&self) -> Result<(), BotComputerError> {
        if self.deps.set_up_off {
            return Err(BotComputerError::new(BotComputerErrorCode::Unsupported, BOT_COMPUTER_SET_UP_OFF));
        }
        while let Some(gate) = self.turns.everything() {
            turns::passed(gate).await;
        }
        let state = self.read_state().await?;
        let mode = if ready(&state) { SetupMode::Update } else { SetupMode::SetUp };
        let current = state.setup.base_build.as_ref() == Some(&self.deps.image.build);
        let result = {
            let mut inner = self.inner.lock().unwrap();
            if let Some(task) = &inner.setup_task {
                task.result.clone()
            } else {
                if mode == SetupMode::Update && current {
                    return Ok(());
                }
                self.ensure_supported()?;
                if inner.shutting_down {
                    return Err(quitting());
                }
                let cancel = CancelToken::new();
                let (done, result) = watch::channel(None);
                inner.setup_task = Some(SetupTask { cancel: cancel.clone(), result: result.clone() });
                let host = self.clone();
                tokio::spawn(async move { host.run_setup(mode, cancel, done).await });
                result
            }
        };
        settled(result).await
    }

    async fn run_setup(
        &self,
        mode: SetupMode,
        cancel: CancelToken,
        done: watch::Sender<Option<Result<(), BotComputerError>>>,
    ) {
        let outcome = self.perform_setup(mode, &cancel).await;
        let (shown, result) = match outcome {
            Ok(element_control) => {
                if mode == SetupMode::SetUp
                    && let Some(report) = &self.deps.analytics_set_up
                {
                    report(element_control);
                }
                (None, Ok(()))
            }
            Err(failed) => {
                let resumable = self.downloader.partial_bytes() > 0 || self.downloader.final_path().exists();
                let cancelled = failed.code == BotComputerErrorCode::Cancelled;
                let has_base = self.read_state().await.is_ok_and(|state| ready(&state));
                if !cancelled {
                    self.log("Bot computer setup failed.", Some(&failed.message));
                }
                let message = if cancelled {
                    "Set up was cancelled. Choose Set up to continue where it stopped.".to_owned()
                } else {
                    failed.message.clone()
                };
                let shown = (!cancelled || (resumable && !has_base))
                    .then_some(BotComputerSetupState::Failed { message, resumable });
                (shown, if cancelled { Ok(()) } else { Err(failed) })
            }
        };
        {
            let mut inner = self.inner.lock().unwrap();
            inner.setup_state = shown;
            inner.setup_task = None;
        }
        self.emit(None);
        // Whoever asked may have closed Settings.
        let _ = done.send(Some(result));
    }

    pub fn cancel_set_up(&self) {
        if let Some(task) = &self.inner.lock().unwrap().setup_task {
            task.cancel.cancel();
        }
        self.downloader.cancel();
    }

    /// Whether the finished base has a working guest driver.
    async fn perform_setup(&self, mode: SetupMode, cancel: &CancelToken) -> Result<bool, BotComputerError> {
        // An update swaps the base at the end: a copy of the old one finishes first.
        self.copies_settled().await;
        // The bundled Lume is checked before anything is downloaded.
        self.invocation().await?;
        // Booting the base needs a running computer's memory, so say so before downloading. While
        // Bot computers run, theirs is not free yet (an idle one may stop for the base), so then only
        // the check before the install applies.
        if self.occupied() == 0 {
            self.require_base_memory().await?;
        }
        let image = self.download_image(cancel).await?;
        let path = image.to_string_lossy().into_owned();
        self.update_state(|state| state.setup.ipsw_path = Some(path)).await?;
        self.acquire_base_slot(cancel).await?;
        let built = async {
            self.require_base_memory().await?;
            self.build_base(mode, &image, cancel).await
        }
        .await;
        self.release_base_slot();
        let guest_driver = built?;
        let element_control = guest_driver_ready(guest_driver.as_ref().map(|driver| driver.version.as_str()));
        let now = self.now();
        self.update_state(|state| {
            state.setup = BotComputersSetupRecord {
                guest_os: Some(BotComputerGuestOs::Linux),
                base_build: Some(self.deps.image.build.clone()),
                base_version: Some(self.deps.image.version.clone()),
                ipsw_path: None,
                guest_driver,
            };
            let migration = state.macos_migration.get_or_insert_with(|| BotComputersMacosMigrationRecord {
                completed_at: Some(now),
                ..BotComputersMacosMigrationRecord::default()
            });
            // One still under way shows its notice once it is over.
            migration.notice_dismissed = migration.completed_at.is_some();
        })
        .await?;
        if let Some(ready) = &self.deps.on_setup_ready {
            ready();
        }
        Ok(element_control)
    }

    async fn require_base_memory(&self) -> Result<(), BotComputerError> {
        let needs = ResourceNeeds { dir: &self.deps.root, disk_bytes: None, memory_bytes: Some(MIN_MEMORY_BYTES) };
        require_resources(self.deps.resources.as_ref(), needs).await
    }

    async fn download_image(&self, cancel: &CancelToken) -> Result<PathBuf, BotComputerError> {
        if cancel.is_cancelled() {
            return Err(setup_cancelled());
        }
        self.show_setup(BotComputerSetupState::Downloading {
            received_bytes: self.downloader.partial_bytes(),
            total_bytes: self.deps.image.bytes,
        });
        let host = self.clone();
        let on_progress = move |progress: RestoreImageProgress| {
            host.show_setup(match progress.phase {
                RestoreImagePhase::Verifying => BotComputerSetupState::Verifying,
                RestoreImagePhase::Downloading => BotComputerSetupState::Downloading {
                    received_bytes: progress.received_bytes,
                    total_bytes: progress.total_bytes,
                },
            });
        };
        let download = self.downloader.download(Some(Arc::new(on_progress)));
        tokio::pin!(download);
        let image = tokio::select! {
            image = &mut download => image,
            () = cancel.cancelled() => {
                self.downloader.cancel();
                download.await
            }
        };
        if cancel.is_cancelled() {
            return Err(setup_cancelled());
        }
        image
    }

    /// Change Settings' choices. A computer already running takes up a new idle time at once.
    pub async fn update_settings(
        &self,
        patch: BotComputersSettingsPatch,
    ) -> Result<BotComputersSettings, BotComputerError> {
        let input = serde_json::to_value(patch).map_err(|failed| invalid(failed.to_string()))?;
        let patch = parse_bot_computers_settings_patch(&input, self.max_running_limit().await).map_err(invalid)?;
        let settings = self
            .update_state(|state| {
                let settings = &mut state.settings;
                settings.max_running = patch.max_running.unwrap_or(settings.max_running);
                settings.idle_stop_minutes = patch.idle_stop_minutes.unwrap_or(settings.idle_stop_minutes);
                settings.default_computer_mode = patch.default_computer_mode.unwrap_or(settings.default_computer_mode);
            })
            .await?
            .settings;
        if patch.idle_stop_minutes.is_some() {
            let runtimes: Vec<_> = {
                let inner = self.inner.lock().unwrap();
                inner.runtimes.iter().map(|(id, entry)| (id.clone(), Arc::clone(entry))).collect()
            };
            for (id, entry) in runtimes {
                let running = entry.lock().state == BotComputerRunState::Running;
                if running {
                    self.arm_idle(&id, &entry, settings.idle_stop_minutes);
                }
            }
        }
        self.slot_freed.notify_waiters();
        self.emit(None);
        Ok(settings)
    }

    /// Delete every computer, the base, the download and the password. Every Give, Assign, Reset and
    /// Delete asked for first finishes, and nothing starts until it is over.
    pub async fn remove_everything(&self) -> Result<(), BotComputerError> {
        let host = self.clone();
        self.to_the_end(async move {
            let _turn = host.turns.enter_everything().await;
            host.cancel_set_up();
            let setup: Option<Settled<()>> =
                host.inner.lock().unwrap().setup_task.as_ref().map(|task| task.result.clone());
            if let Some(setup) = setup {
                // However it ended, it is over.
                drop(settled(setup).await);
            }
            let running: Vec<String> = host.inner.lock().unwrap().runtimes.keys().cloned().collect();
            let mut computers: BTreeSet<String> = running.iter().cloned().collect();
            if let Ok(state) = host.read_state().await {
                computers.extend(state.vms.into_keys());
            }
            for id in &running {
                host.clear_queue(id, "Bot computers were removed.", true);
            }
            let mut stopping = JoinSet::new();
            for id in running {
                let host = host.clone();
                stopping.spawn(async move {
                    if let Err(failed) = host.stop_vm_runtime(&id, BotComputerStopReason::Quit, None).await {
                        host.log("Stopping a computer before removal did not finish.", Some(&failed.message));
                    }
                });
            }
            while stopping.join_next().await.is_some() {}
            host.delete_listed_vms().await;
            host.downloader.remove().await;
            host.remove_files()?;
            host.deps
                .secrets
                .delete_family(BOT_COMPUTER_SECRET_FAMILY)
                .await
                .map_err(|failed| error(BotComputerErrorCode::LumeFailed, failed))?;
            let bots: Vec<String> = host.assignments.lock().unwrap().keys().cloned().collect();
            // While the assignments still say which computer each Bot was on.
            for id in &computers {
                host.control.forget_scope(id);
            }
            for bot_id in bots {
                host.control.forget(&bot_id);
                host.activity.set(&bot_id, None);
            }
            host.clear_state().await?;
            {
                let mut inner = host.inner.lock().unwrap();
                for (_, entry) in inner.runtimes.drain(..) {
                    entry.lock().disarm_idle();
                }
                inner.stale.clear();
                inner.creation_tokens.clear();
                inner.setup_state = None;
            }
            host.emit(None);
            if let Some(removed) = &host.deps.on_removed {
                removed();
            }
            Ok(())
        })
        .await
    }

    async fn delete_listed_vms(&self) {
        if !self.dirs.vms.exists() {
            return;
        }
        let listed = match self.lume(LumeCommand::List, 30_000, None).await {
            Ok(listed) if listed.exit_code == Some(0) => parse_lume_vm_list(&listed.stdout),
            Ok(listed) => Err(super::tail(&listed.stderr).to_owned()),
            Err(failed) => Err(failed.message),
        };
        match listed {
            Ok(vms) => {
                for vm in vms.iter().filter(|vm| is_lume_vm_name_safe(&vm.name)) {
                    if let Err(failed) = self.delete_vm(&vm.name).await {
                        self.log("Deleting a VM did not finish.", Some(&failed.message));
                    }
                }
            }
            Err(failed) => self.log("Listing VMs before removal did not finish.", Some(&failed)),
        }
    }

    fn remove_files(&self) -> Result<(), BotComputerError> {
        let gone = |removed: std::io::Result<()>| match removed {
            Err(failed) if failed.kind() != std::io::ErrorKind::NotFound => {
                Err(error(BotComputerErrorCode::LumeFailed, format!("Aiden couldn't delete every file: {failed}")))
            }
            _ => Ok(()),
        };
        for dir in self.dirs.all() {
            gone(std::fs::remove_dir_all(dir))?;
        }
        for file in [&self.ssh_paths.private_key, &self.ssh_paths.public_key, &self.ssh_paths.known_hosts] {
            gone(std::fs::remove_file(file))?;
        }
        Ok(())
    }
}
