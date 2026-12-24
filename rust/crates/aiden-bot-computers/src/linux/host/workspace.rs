//! The Computer folder each VM shares with this Mac, and each Bot's folder in it.
//!
//! A guest can write into its folder while it runs, so it could swap a folder for a link that points
//! at this Mac's own files. Aiden therefore changes a folder's contents from this Mac only while its
//! computer is off. While it is on, the same change runs inside the guest, where a link can only lead
//! to the guest's own files.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::{BotComputerHostService, invalid, private_dir, set_mode};
use crate::linux::bot_computer_workspace_dir_name;
use crate::linux::provision::BOT_COMPUTER_LINUX_BOTS_TARGET;
use crate::linux::shared::{BOT_COMPUTER_SHARED_ID, BotComputerKind, BotComputerRunState};
use crate::linux::store::BotComputerVmRecord;
use crate::ssh::{GuestCommandOptions, GuestSshTarget, quote_remote_arg};
use crate::types::BotComputerError;
use crate::vm_names::bot_computer_vm_name;

const UNSAFE_FOLDER: &str = "The Bot's Computer folder contains an unsafe symbolic link or non-directory.";

fn unavailable(error: std::io::Error) -> BotComputerError {
    invalid(format!("Aiden couldn't prepare the Bot's Computer folder: {error}"))
}

/// Refuse a link or a file where a folder belongs; nothing there is fine.
fn refuse_link(path: &Path) -> Result<(), BotComputerError> {
    match std::fs::symlink_metadata(path) {
        Ok(info) if info.is_dir() => Ok(()),
        Ok(_) => Err(invalid(UNSAFE_FOLDER)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(unavailable(error)),
    }
}

/// Make a folder both the guest's users can write in, and resolve where it really is.
fn open_dir(path: &Path) -> Result<PathBuf, BotComputerError> {
    refuse_link(path)?;
    let make = || {
        std::fs::create_dir_all(path)?;
        let real = std::fs::canonicalize(path)?;
        set_mode(&real, 0o777)?;
        Ok(real)
    };
    make().map_err(unavailable)
}

/// [`open_dir`] for a folder that must stay inside `parent`, which is already resolved.
fn open_dir_in(parent: &Path, path: &Path, escaped: &str) -> Result<PathBuf, BotComputerError> {
    refuse_link(path)?;
    std::fs::create_dir_all(path).map_err(unavailable)?;
    let real = std::fs::canonicalize(path).map_err(unavailable)?;
    if real == parent || !real.starts_with(parent) {
        return Err(invalid(escaped));
    }
    set_mode(&real, 0o777).map_err(unavailable)?;
    Ok(real)
}

/// A Bot's folder in the guest.
fn guest_bot_dir(name: &str) -> String {
    quote_remote_arg(&format!("{BOT_COMPUTER_LINUX_BOTS_TARGET}/{name}"))
}

/// Computers whose folder is Aiden's to delete. An older `aiden-bot-*` one uses the Bot's own.
fn owns_folder(computer_id: &str) -> bool {
    computer_id == BOT_COMPUTER_SHARED_ID || computer_id.starts_with("vm-") || computer_id.starts_with("aiden-vm-")
}

impl BotComputerHostService {
    async fn change_in_guest(&self, computer_id: &str, script: &str) {
        let Some(connection) = self.existing_runtime(computer_id).and_then(|entry| entry.lock().connection.clone())
        else {
            return;
        };
        let options = GuestCommandOptions {
            timeout_ms: 15_000,
            max_output_bytes: 4_096,
            cancel: None,
            stdin: None,
            stdin_file: None,
        };
        let target = GuestSshTarget { host: connection.ssh.host, user: connection.ssh.user };
        if let Err(error) = self.guest_ssh(&target, script, options).await {
            self.log("Updating guest Bot workspace folder did not finish.", Some(&error.message));
        }
    }

    pub(super) fn base_shared_dir(&self) -> Result<(), BotComputerError> {
        private_dir(&self.dirs.base_shared_root).map_err(unavailable)?;
        open_dir(&self.dirs.base_shared).map(drop)
    }

    async fn computer_dir(
        &self,
        vm: &BotComputerVmRecord,
        assigned: &[String],
        primary: Option<&str>,
    ) -> Result<PathBuf, BotComputerError> {
        if vm.kind == BotComputerKind::Dedicated && vm.id.starts_with("aiden-bot-") {
            let made_for = |bot_id: &&str| bot_computer_vm_name(bot_id).is_ok_and(|name| name == vm.id);
            let everyone = || assigned.iter().map(String::as_str);
            let owner = vm
                .legacy_owner_bot_id
                .as_deref()
                .or_else(|| everyone().chain(primary).find(made_for))
                .or(primary)
                .or_else(|| everyone().next());
            if let Some(owner) = owner {
                return self.deps.bot_computer_dir.bot_computer_dir(owner).await.map_err(invalid);
            }
        }
        Ok(self.dirs.computers.join(&vm.id).join("Computer"))
    }

    /// The folder a computer shares with this Mac, with a folder in it for each of its Bots
    /// (`sharedDirForVm`). `stopped` says the VM is off even though a start of it has begun.
    pub(super) async fn shared_dir_for(
        &self,
        vm: &BotComputerVmRecord,
        assigned: &[String],
        primary: Option<&str>,
        stopped: bool,
    ) -> Result<PathBuf, BotComputerError> {
        let dir = self.computer_dir(vm, assigned, primary).await?;
        if !dir.is_absolute() || dir.to_string_lossy().contains(':') {
            return Err(invalid("The Bot's Computer folder path can't contain a colon."));
        }
        let mut names = Vec::new();
        for bot_id in assigned.iter().map(String::as_str).chain(primary) {
            let name = bot_computer_workspace_dir_name(bot_id)?;
            if !names.contains(&name) {
                names.push(name);
            }
        }
        refuse_link(&dir)?;
        if let Some(parent) = dir.parent() {
            private_dir_once(parent).map_err(unavailable)?;
        }
        if !stopped && self.is_live(&vm.id) {
            std::fs::create_dir_all(&dir).map_err(unavailable)?;
            let running =
                self.existing_runtime(&vm.id).is_some_and(|entry| entry.lock().state == BotComputerRunState::Running);
            if running && !names.is_empty() {
                let bots = quote_remote_arg(BOT_COMPUTER_LINUX_BOTS_TARGET);
                let folders = names.iter().map(|name| guest_bot_dir(name)).collect::<Vec<_>>().join(" ");
                let script =
                    format!("if [ ! -L {bots} ]; then mkdir -p -- {folders} && chmod 777 -- {bots} {folders}; fi");
                self.change_in_guest(&vm.id, &script).await;
            }
            return Ok(dir);
        }
        let real = open_dir(&dir)?;
        let bots = dir.join("bots");
        let real_bots = open_dir_in(&real, &bots, "The Bot's Computer folder escaped its root directory.")?;
        for name in &names {
            open_dir_in(&real_bots, &bots.join(name), "The Bot's workspace folder escaped its root directory.")?;
        }
        Ok(dir)
    }

    /// Delete a deleted computer's folder.
    pub(super) fn remove_computer_dir(&self, computer_id: &str) {
        if !owns_folder(computer_id) {
            return;
        }
        let dir = self.dirs.computers.join(computer_id);
        if std::fs::symlink_metadata(&dir).is_ok_and(|info| info.is_dir())
            && let Err(error) = std::fs::remove_dir_all(&dir)
        {
            self.log("Removing computer workspace folder did not finish.", Some(&error.to_string()));
        }
    }

    /// Delete a deleted Bot's folder from a computer other Bots keep.
    pub(super) async fn remove_bot_dir(&self, computer_id: &str, bot_id: &str) {
        let Ok(name) = bot_computer_workspace_dir_name(bot_id) else { return };
        if !owns_folder(computer_id) {
            return;
        }
        let assigned = || self.assigned(bot_id).as_deref() == Some(computer_id);
        let (stopping, starting) = self.existing_runtime(computer_id).map_or((None, None), |entry| {
            let entry = entry.lock();
            (entry.stopping.clone(), entry.start.clone().filter(|_| entry.connection.is_none()))
        });
        if let Some(stopping) = stopping {
            // How it stopped doesn't matter; whether it is on is asked again below.
            drop(super::runtime::settled(stopping).await);
        }
        if let Some(start) = starting {
            drop(super::runtime::settled(start.result.clone()).await);
        }
        if assigned() {
            return;
        }
        if self.is_live(computer_id) {
            let bots = quote_remote_arg(BOT_COMPUTER_LINUX_BOTS_TARGET);
            let folder = guest_bot_dir(&name);
            let script = format!("if [ -d {bots} ] && [ ! -L {bots} ]; then rm -rf -- {folder}; fi");
            self.change_in_guest(computer_id, &script).await;
            return;
        }
        let root = self.dirs.computers.join(computer_id).join("Computer");
        let bots = root.join("bots");
        let folder = bots.join(&name);
        let real_dir = |path: &Path| std::fs::symlink_metadata(path).is_ok_and(|info| info.is_dir());
        if ![&root, &bots, &folder].into_iter().all(|path| real_dir(path)) {
            return;
        }
        let inside = match (std::fs::canonicalize(&bots), std::fs::canonicalize(&folder)) {
            (Ok(bots), Ok(folder)) => folder != bots && folder.starts_with(&bots),
            _ => false,
        };
        if inside && let Err(error) = std::fs::remove_dir_all(&folder) {
            self.log("Removing Bot workspace folder did not finish.", Some(&error.to_string()));
        }
    }
}

/// Make a folder private when Aiden is the one making it; one that exists keeps its own mode.
fn private_dir_once(path: &Path) -> std::io::Result<()> {
    if path.is_dir() { Ok(()) } else { private_dir(path) }
}
