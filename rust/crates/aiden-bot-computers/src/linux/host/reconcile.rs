//! What a launch puts right: the one-time removal of macOS computers, VMs an earlier Aiden left
//! running, and records and VMs that no longer match (`reconcile` in `host.ts`). It never starts a VM
//! or downloads anything.

use indexmap::IndexMap;
use std::path::{Path, PathBuf};

use super::computers::drop_pending_note;
use super::status::{is_linux_build, ready};
use super::turns::vm_key;
use super::{BotComputerHostService, state_error, tail};
use crate::linux::BOT_COMPUTER_LINUX_MIGRATION_BOT_NOTE;
use crate::linux::shared::BotComputerSetupState;
use crate::linux::store::{
    BotComputerGuestOs, BotComputersMacosMigrationRecord, BotComputersSetupRecord, BotComputersState,
};
use crate::lume_cli::LumeCommand;
use crate::lume_output::{LumeVmInfo, LumeVmOs, LumeVmState, parse_lume_vm_list};
use crate::resources::allocated_bytes;
use crate::types::{BOT_COMPUTER_SECRET_FAMILY, BotComputerError};
use crate::vm_names::{BOT_COMPUTER_BASE_VM, BOT_COMPUTER_STAGING_BASE_VM, is_lume_vm_name_safe};

/// Lume's VMs that are Aiden's, by name.
type Listed = IndexMap<String, LumeVmInfo>;

/// What is left of the macOS computers.
struct MacosLeftovers {
    vms: Vec<LumeVmInfo>,
    installers: Vec<PathBuf>,
}

fn interrupted(vm: &LumeVmInfo) -> bool {
    vm.state == LumeVmState::Provisioning && vm.stale == Some(true)
}

/// Whether a base record is a macOS one's.
fn macos_build(state: &BotComputersState) -> bool {
    state.setup.guest_os != Some(BotComputerGuestOs::Linux)
        && state.setup.base_build.as_deref().is_some_and(|build| !is_linux_build(build))
}

fn is_installer(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.ends_with(".ipsw") || name.ends_with(".ipsw.part")
}

/// The disk a file takes, or its size when that can't be told.
fn file_bytes(file: &Path) -> u64 {
    let Ok(info) = std::fs::symlink_metadata(file) else { return 0 };
    #[cfg(unix)]
    {
        let used = std::os::unix::fs::MetadataExt::blocks(&info) * 512;
        if used > 0 {
            return used;
        }
    }
    info.len()
}

impl BotComputerHostService {
    /// Put right what an earlier launch left behind.
    pub async fn reconcile(&self) -> Result<(), BotComputerError> {
        if !(self.deps.support)().ok || !self.deps.root.exists() {
            return Ok(());
        }
        let before = self.read_state().await?;
        let has_vms = self.dirs.vms.exists();
        let mut listed = if has_vms { self.list_vms().await? } else { None };
        let migrated = before.macos_migration.as_ref().is_some_and(|migration| migration.completed_at.is_some());
        // Without a list the macOS computers can't be told; the next launch tries again.
        if !migrated && (listed.is_some() || !has_vms) {
            self.remove_macos_computers(&before, listed.get_or_insert_default()).await?;
            if !has_vms {
                listed = None;
            }
        }
        self.deliver_migration_notes().await;
        if let Some(mut listed) = listed {
            self.stop_orphans(&mut listed).await?;
            self.delete_interrupted_bases(&mut listed).await?;
            self.recover_base(&mut listed).await?;
            self.mark_stale(&before, &listed).await?;
        }
        self.emit(None);
        Ok(())
    }

    async fn list_vms(&self) -> Result<Option<Listed>, BotComputerError> {
        let result = self.lume(LumeCommand::List, 30_000, None).await?;
        if result.exit_code != Some(0) {
            self.log(&format!("lume ls failed: {}", tail(&result.stderr)), None);
            return Ok(None);
        }
        let vms = parse_lume_vm_list(&result.stdout).map_err(state_error)?;
        // Never another app's VMs.
        let ours = vms.into_iter().filter(|vm| is_lume_vm_name_safe(&vm.name));
        Ok(Some(ours.map(|vm| (vm.name.clone(), vm)).collect()))
    }

    /// Once: turn off and delete Aiden's macOS computers, their installers and their password. Every
    /// Bot keeps "has a computer", and gets a Linux one once there is a base.
    async fn remove_macos_computers(
        &self,
        before: &BotComputersState,
        listed: &mut Listed,
    ) -> Result<(), BotComputerError> {
        let images = std::fs::read_dir(&self.dirs.images).into_iter().flatten().flatten();
        let left = MacosLeftovers {
            vms: listed
                .values()
                .filter(|vm| vm.os == Some(LumeVmOs::MacOs) || (vm.os.is_none() && macos_build(before)))
                .cloned()
                .collect(),
            installers: images
                .filter(|file| file.file_name().to_str().is_some_and(is_installer))
                .map(|file| file.path())
                .collect(),
        };
        let linux = before.setup.guest_os == Some(BotComputerGuestOs::Linux);
        let macos_setup = !linux
            && (macos_build(before)
                || before.setup.ipsw_path.as_deref().is_some_and(|path| path.to_ascii_lowercase().ends_with(".ipsw")));
        if !left.vms.is_empty() || !left.installers.is_empty() || macos_setup || before.macos_migration.is_some() {
            let host = self.clone();
            let removed = self.to_the_end(async move { host.remove_leftovers(left).await }).await?;
            listed.retain(|name, _| !removed.contains(name));
        } else if linux {
            let now = self.now();
            self.update_state(|state| {
                state.macos_migration.get_or_insert_with(|| BotComputersMacosMigrationRecord {
                    completed_at: Some(now),
                    notice_dismissed: true,
                    ..BotComputersMacosMigrationRecord::default()
                });
            })
            .await?;
        }
        Ok(())
    }

    /// The names of the VMs that are gone.
    async fn remove_leftovers(&self, left: MacosLeftovers) -> Result<Vec<String>, BotComputerError> {
        let _turn = self.turns.enter_everything().await;
        let (mut freed, mut removed, mut all_gone) = (0, Vec::new(), true);
        for vm in left.vms {
            if self.vms_in_use().await?.contains(&vm.name) {
                all_gone = false;
                continue;
            }
            let dir = self.dirs.vms.join(&vm.name);
            let used = tokio::task::spawn_blocking(move || allocated_bytes(&dir, 20_000)).await.unwrap_or(0);
            match self.delete_vm(&vm.name).await {
                Ok(()) => {
                    freed += if used > 0 { used } else { vm.disk_allocated_bytes.unwrap_or(0) };
                    removed.push(vm.name);
                }
                Err(failed) => {
                    all_gone = false;
                    self.log("Deleting a legacy macOS Bot computer did not finish.", Some(&failed.message));
                }
            }
        }
        for file in left.installers {
            let used = file_bytes(&file);
            match std::fs::remove_file(&file) {
                Ok(()) => freed += used,
                Err(failed) => {
                    all_gone = false;
                    self.log("Deleting a legacy Apple restore image did not finish.", Some(&failed.to_string()));
                }
            }
        }
        let state = self.read_state().await?;
        let macos_password = state.setup.guest_os != Some(BotComputerGuestOs::Linux)
            || state.macos_migration.as_ref().is_some_and(|migration| migration.pending_secret_cleanup);
        let mut password_left = false;
        if macos_password && let Err(failed) = self.deps.secrets.delete_family(BOT_COMPUTER_SECRET_FAMILY).await {
            (password_left, all_gone) = (true, false);
            self.log("Removing old guest password did not finish.", Some(&failed));
        }
        let (now, writes_notes) = (self.now(), self.deps.migration_notes.is_some());
        let (mut computers, mut bots) = (Vec::new(), Vec::new());
        self.update_state(|state| {
            if state.setup.guest_os != Some(BotComputerGuestOs::Linux) {
                state.setup = BotComputersSetupRecord::default();
                for vm in state.vms.values_mut().filter(|vm| !vm.migrated_from_macos) {
                    vm.base_build = String::new();
                    vm.guest_driver = None;
                    vm.migrated_from_macos = true;
                    computers.push(vm.id.clone());
                }
                bots = computers.iter().flat_map(|id| state.bots_on(id)).collect();
            }
            let migration = state.macos_migration.get_or_insert_default();
            if writes_notes {
                for bot_id in &bots {
                    if !migration.pending_migration_notes.contains(bot_id) {
                        migration.pending_migration_notes.push(bot_id.clone());
                    }
                }
            }
            migration.completed_at = all_gone.then_some(now);
            migration.freed_bytes += freed;
            migration.notice_dismissed = false;
            migration.pending_secret_cleanup = password_left;
        })
        .await?;
        {
            let mut inner = self.inner.lock().unwrap();
            for id in &computers {
                inner.stale.remove(id);
            }
        }
        if (all_gone || freed > 0 || !bots.is_empty())
            && let Some(on_removed) = &self.deps.on_removed
        {
            on_removed();
        }
        Ok(removed)
    }

    /// Tell each Bot whose macOS computer was removed, in its memory. One that fails is tried again on
    /// the next launch.
    async fn deliver_migration_notes(&self) {
        let Some(writer) = self.deps.migration_notes.clone() else { return };
        let pending = self.read_state().await.ok().and_then(|state| state.macos_migration);
        for bot_id in pending.map(|migration| migration.pending_migration_notes).unwrap_or_default() {
            let written = match writer.write(&bot_id, BOT_COMPUTER_LINUX_MIGRATION_BOT_NOTE).await {
                Ok(()) => {
                    let forgotten = self.update_state(|state| drop_pending_note(state, &bot_id)).await;
                    forgotten.map(drop).map_err(|failed| failed.message)
                }
                Err(failed) => Err(failed),
            };
            if let Err(failed) = written {
                self.log("Writing Linux migration note to Bot memory did not finish.", Some(&failed));
            }
        }
    }

    /// Turn off VMs an earlier Aiden that quit or crashed left running.
    async fn stop_orphans(&self, listed: &mut Listed) -> Result<(), BotComputerError> {
        let state = self.read_state().await?;
        for vm in listed.values_mut().filter(|vm| vm.state == LumeVmState::Running) {
            // A start waits for this turn, and one that began before it shows as in use.
            let id = state.vms.values().find(|record| record.vm_name == vm.name).map(|record| &record.id);
            let _turn = match id {
                Some(id) => Some(self.turns.enter(vm_key(id), None).await),
                None => None,
            };
            if self.vms_in_use().await?.contains(&vm.name) {
                continue;
            }
            match self.stop_vm(&vm.name, true).await {
                Ok(_) => vm.state = LumeVmState::Stopped,
                Err(failed) => self.log("Stopping an orphaned VM did not finish.", Some(&failed.message)),
            }
        }
        Ok(())
    }

    /// Delete a base whose build was cut off.
    async fn delete_interrupted_bases(&self, listed: &mut Listed) -> Result<(), BotComputerError> {
        for name in [BOT_COMPUTER_BASE_VM, BOT_COMPUTER_STAGING_BASE_VM] {
            if !listed.get(name).is_some_and(interrupted) || self.vms_in_use().await?.contains(name) {
                continue;
            }
            match self.delete_vm(name).await {
                Ok(()) => drop(listed.shift_remove(name)),
                Err(failed) => self.log("Deleting an interrupted base did not finish.", Some(&failed.message)),
            }
            if name == BOT_COMPUTER_BASE_VM && !ready(&self.read_state().await?) {
                self.show_setup(BotComputerSetupState::Failed {
                    message: "Set up was interrupted. Choose Set up to try again.".to_owned(),
                    resumable: true,
                });
            }
        }
        Ok(())
    }

    /// An update cut off while it swapped the bases left only the new one, so finish the swap. With
    /// neither, Bot computers are not set up any more.
    async fn recover_base(&self, listed: &mut Listed) -> Result<(), BotComputerError> {
        if listed.contains_key(BOT_COMPUTER_BASE_VM) || !ready(&self.read_state().await?) {
            return Ok(());
        }
        // Refused while Set up or Update base is making one.
        let Ok(_copying) = self.begin_copy() else { return Ok(()) };
        let staging = listed.get(BOT_COMPUTER_STAGING_BASE_VM);
        if let Some(staging) = staging.filter(|vm| vm.state != LumeVmState::Provisioning && vm.stale != Some(true)) {
            match self.finish_swap(staging).await {
                Ok(()) => return Ok(()),
                Err(failed) => {
                    self.log("Recovering base computer from staging copy did not finish.", Some(&failed.message));
                }
            }
        }
        self.update_state(|state| {
            state.setup =
                BotComputersSetupRecord { guest_os: state.setup.guest_os, ..BotComputersSetupRecord::default() };
        })
        .await?;
        Ok(())
    }

    async fn finish_swap(&self, staging: &LumeVmInfo) -> Result<(), BotComputerError> {
        if staging.state == LumeVmState::Running {
            self.stop_vm(BOT_COMPUTER_STAGING_BASE_VM, true).await?;
        }
        let failed = "Aiden couldn't recover the base computer.";
        self.clone_vm(BOT_COMPUTER_STAGING_BASE_VM, BOT_COMPUTER_BASE_VM, failed).await?;
        if let Err(failed) = self.delete_vm(BOT_COMPUTER_STAGING_BASE_VM).await {
            self.log("Deleting recovered staging base did not finish.", Some(&failed.message));
        }
        Ok(())
    }

    /// Mark the computers whose VM is missing or half made. One made since the list was read isn't
    /// judged by it.
    async fn mark_stale(&self, before: &BotComputersState, listed: &Listed) -> Result<(), BotComputerError> {
        let state = self.read_state().await?;
        for (id, vm) in &state.vms {
            let judged = before.vms.get(id).is_some_and(|old| old.created_at == vm.created_at);
            if !judged || self.turns.active(None) || self.turns.active(Some(&vm_key(id))) {
                continue;
            }
            let whole = vm.migrated_from_macos || listed.get(&vm.vm_name).is_some_and(|vm| !interrupted(vm));
            let mut inner = self.inner.lock().unwrap();
            if whole {
                inner.stale.remove(id);
            } else {
                inner.stale.insert(id.clone());
            }
        }
        Ok(())
    }

    /// The person closed the notice that their macOS computers were removed.
    pub async fn dismiss_migration_notice(&self) -> Result<(), BotComputerError> {
        let shown = self
            .read_state()
            .await?
            .macos_migration
            .is_some_and(|migration| migration.completed_at.is_some() && !migration.notice_dismissed);
        if !shown {
            return Ok(());
        }
        self.update_state(|state| {
            if let Some(migration) = &mut state.macos_migration {
                migration.notice_dismissed = migration.completed_at.is_some();
            }
        })
        .await?;
        self.emit(None);
        Ok(())
    }
}
