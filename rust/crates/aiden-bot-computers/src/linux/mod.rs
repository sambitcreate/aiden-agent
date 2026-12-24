//! What Linux Bot computers are made from: the pinned Debian image, their names, their saved state
//! and the first-boot disk (`release.ts`, `vm-names.ts`, `linux-base.ts`, `store.ts` and
//! `cloud-init-iso.ts` in `main/services/bot-computers` once Bot computers moved to Linux).
//!
//! Nothing here starts a VM or downloads anything. The host still runs the macOS lane, and refuses
//! to touch a Linux one ([`crate::shared::BOT_COMPUTER_LINUX_UNSUPPORTED`]).

pub mod cloud_init;
pub mod release;
pub mod shared;
pub mod state;
pub mod store;

pub use release::{
    AptSnapshot, BOT_COMPUTER_LINUX_APT_SNAPSHOT, BOT_COMPUTER_LINUX_DISK_BYTES, BOT_COMPUTER_LINUX_IMAGE,
    LinuxImagePin,
};

use crate::types::{BotComputerError, BotComputerErrorCode};
use crate::vm_names::BOT_COMPUTER_SHARED_VM;
use sha2::{Digest as _, Sha256};
use std::path::Path;

/// The guest account a Bot's commands run as (`BOT_COMPUTER_LINUX_SHELL_USER`).
pub const BOT_COMPUTER_LINUX_SHELL_USER: &str = "aiden-bot";

/// The memory note each Bot whose macOS computer was removed gets.
pub const BOT_COMPUTER_LINUX_MIGRATION_BOT_NOTE: &str = "Your computer was upgraded from macOS to Linux (Debian with XFCE); files and browser sign-ins from your old Mac computer were removed.";

fn invalid(message: impl Into<String>) -> BotComputerError {
    BotComputerError::new(BotComputerErrorCode::Invalid, message)
}

fn hex_prefix(text: &str, bytes: usize) -> String {
    Sha256::digest(text.as_bytes())[..bytes].iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A Linux computer's VM name (`botComputerPoolVmName`): the id never reaches a command line.
pub fn bot_computer_pool_vm_name(computer_id: &str) -> Result<String, BotComputerError> {
    match computer_id {
        "" => Err(invalid("A computer id is required.")),
        state::BOT_COMPUTER_SHARED_ID => Ok(BOT_COMPUTER_SHARED_VM.to_owned()),
        id => Ok(format!("aiden-vm-{}", hex_prefix(id, 8))),
    }
}

/// A Bot's folder name on a shared computer (`botComputerWorkspaceDirName`): one path segment with
/// nothing a shell reads specially.
pub fn bot_computer_workspace_dir_name(bot_id: &str) -> Result<String, BotComputerError> {
    let Some(first) = bot_id.bytes().next() else {
        return Err(invalid("A Bot id is required."));
    };
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-');
    if bot_id.len() <= 64
        && first.is_ascii_alphanumeric()
        && bot_id.bytes().all(|byte| plain(byte) || byte == b'.')
        && !bot_id.contains("..")
    {
        return Ok(bot_id.to_owned());
    }
    let mut prefix = String::new();
    let mut replacing = false;
    for ch in bot_id.chars() {
        let keep = ch.is_ascii() && plain(ch as u8);
        if keep || !replacing {
            prefix.push(if keep { ch } else { '-' });
        }
        replacing = !keep;
    }
    let prefix: String = prefix.trim_matches('-').chars().take(24).collect();
    let prefix = if prefix.is_empty() { "bot" } else { &prefix };
    Ok(format!("{prefix}-{}", hex_prefix(bot_id, 6)))
}

/// Put a verified Debian disk in place and grow it sparsely to `target_bytes`
/// (`prepareLinuxBaseDisk`). Debian grows its own partition on first boot. `std::fs::copy` clones on
/// APFS, so the copy takes no extra space there.
pub fn prepare_linux_base_disk(source: &Path, target: &Path, target_bytes: u64) -> Result<(), BotComputerError> {
    let (true, true, Some(folder), Some(name)) =
        (source.is_absolute(), target.is_absolute(), target.parent(), target.file_name())
    else {
        return Err(invalid("Linux disk paths must be absolute."));
    };
    let info = std::fs::symlink_metadata(source).ok().filter(std::fs::Metadata::is_file);
    let Some(info) = info else {
        return Err(invalid("The verified Debian disk image is missing."));
    };
    if target_bytes < info.len() {
        return Err(invalid("Target Linux disk size must be at least as large as the source image."));
    }
    let staging = folder.join(format!("{}.aiden-tmp-{}", name.to_string_lossy(), uuid::Uuid::new_v4()));
    let place = || -> std::io::Result<()> {
        std::fs::create_dir_all(folder)?;
        std::fs::copy(source, &staging)?;
        std::fs::OpenOptions::new().write(true).open(&staging)?.set_len(target_bytes)?;
        std::fs::rename(&staging, target)
    };
    place().map_err(|error| {
        let _ = std::fs::remove_file(&staging);
        BotComputerError::new(BotComputerErrorCode::StartFailed, format!("Aiden couldn't prepare the disk: {error}"))
    })
}
