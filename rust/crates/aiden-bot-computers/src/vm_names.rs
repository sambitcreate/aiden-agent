//! Deterministic, argv-safe VM names (`main/services/bot-computers/vm-names.ts`).

use regex::Regex;
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

/// The shared base every Bot's computer is cloned from.
pub const BOT_COMPUTER_BASE_VM: &str = "aiden-base";

/// A staging name for building a new base beside the current one.
pub const BOT_COMPUTER_STAGING_BASE_VM: &str = "aiden-base-next";

const BOT_VM_PREFIX: &str = "aiden-bot-";

static BOT_VM_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^aiden-bot-[0-9a-f]{16}$").expect("bot vm regex"));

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

/// Whether `name` is an Aiden-owned VM name (`aiden-base` or `aiden-bot-<16 hex>`).
pub fn is_aiden_vm_name(name: &str) -> bool {
    name == BOT_COMPUTER_BASE_VM || BOT_VM_RE.is_match(name)
}

/// Whether `name` is safe to pass to Lume (`is_aiden_vm_name` or `aiden-base-next`).
pub fn is_lume_vm_name_safe(name: &str) -> bool {
    is_aiden_vm_name(name) || name == BOT_COMPUTER_STAGING_BASE_VM
}
