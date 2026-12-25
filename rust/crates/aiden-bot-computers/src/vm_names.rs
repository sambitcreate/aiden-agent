//! Deterministic, argv-safe VM names (`main/services/bot-computers/vm-names.ts`).

use crate::shared::BOT_COMPUTER_SHARED_ID;
use crate::types::{BotComputerError, BotComputerErrorCode};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

/// The shared base every Bot's computer is cloned from.
pub const BOT_COMPUTER_BASE_VM: &str = "aiden-base";

/// The computer Bots share on Linux.
pub const BOT_COMPUTER_SHARED_VM: &str = "aiden-vm-shared";

/// A staging name for building a new base beside the current one.
pub const BOT_COMPUTER_STAGING_BASE_VM: &str = "aiden-base-next";

const BOT_VM_PREFIX: &str = "aiden-bot-";

static BOT_VM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^aiden-(?:bot|vm)-[0-9a-f]{16}$").expect("bot vm regex"));

/// Compute a Bot's deterministic VM name: `aiden-bot-` + first 16 hex chars of SHA-256(`bot_id`).
pub fn bot_computer_vm_name(bot_id: &str) -> Result<String, String> {
    if bot_id.is_empty() {
        return Err("A Bot id is required.".to_owned());
    }
    let digest = Sha256::digest(bot_id.as_bytes());
    let mut hex = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(format!("{BOT_VM_PREFIX}{hex}"))
}

/// Every VM name Aiden creates, the Linux computers' included. Anything else in its storage is not
/// Aiden's.
pub fn is_aiden_vm_name(name: &str) -> bool {
    name == BOT_COMPUTER_BASE_VM || name == BOT_COMPUTER_SHARED_VM || BOT_VM_RE.is_match(name)
}

/// Whether `name` is safe to pass to Lume (`is_aiden_vm_name` or `aiden-base-next`).
pub fn is_lume_vm_name_safe(name: &str) -> bool {
    is_aiden_vm_name(name) || name == BOT_COMPUTER_STAGING_BASE_VM
}

pub(crate) fn invalid(message: impl Into<String>) -> BotComputerError {
    BotComputerError::new(BotComputerErrorCode::Invalid, message)
}

fn hex_prefix(text: &str, bytes: usize) -> String {
    Sha256::digest(text.as_bytes())[..bytes].iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A Linux computer's VM name (`botComputerPoolVmName`): the id never reaches a command line.
pub fn bot_computer_pool_vm_name(computer_id: &str) -> Result<String, BotComputerError> {
    match computer_id {
        "" => Err(invalid("A computer id is required.")),
        BOT_COMPUTER_SHARED_ID => Ok(BOT_COMPUTER_SHARED_VM.to_owned()),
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
