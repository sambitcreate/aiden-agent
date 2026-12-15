//! Pinned restore image metadata and host OS version checks (`main/services/bot-computers/release.ts`).

use regex::Regex;
use std::sync::LazyLock;

/// Pinned restore image metadata (`BOT_COMPUTER_RESTORE_IMAGE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestoreImagePin {
    pub version: &'static str,
    pub build: &'static str,
    pub url: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

/// Pinned restore image constant (manual-only download on explicit user action).
pub const BOT_COMPUTER_RESTORE_IMAGE: RestoreImagePin = RestoreImagePin {
    version: "26.6.2",
    build: "25G83",
    url: "https://updates.cdn-apple.com/2026SummerFCS/fullrestores/140-75212/A2A24B94-1FC1-45A3-93F7-C51B02AF1F4D/UniversalMac_26.6.2_25G83_Restore.ipsw",
    bytes: 19_772_231_540,
    sha256: "885503b7f4b06609e9a512f2befd40f59730640a3f1233e3892d60affdd51c95",
};

/// Approximate disk size of a freshly installed base computer.
pub const BOT_COMPUTER_BASE_SIZE_BYTES: u64 = 50_000_000_000;

/// Base disk reserve (60 GiB) for clones and logs.
pub const BOT_COMPUTER_BASE_DISK_RESERVE_BYTES: u64 = 60 * 1024 * 1024 * 1024;

/// Default guest memory (8 GiB) required free for each running VM.
pub const BOT_COMPUTER_VM_MEMORY_BYTES: u64 = 8 * 1024 * 1024 * 1024;

/// Minimum host OS version required for the pinned guest.
pub const BOT_COMPUTER_MIN_HOST_MACOS: &str = "26.0";

static VERSION_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+(?:\.\d+){0,2}$").expect("version regex"));

/// Compare dotted version strings numerically (`compareMacosVersions`).
pub fn compare_macos_versions(left: &str, right: &str) -> i32 {
    let parse = |s: &str| -> Vec<u64> { s.split('.').map(|p| p.parse::<u64>().unwrap_or(0)).collect() };
    let a = parse(left);
    let b = parse(right);
    for i in 0..a.len().max(b.len()) {
        let av = a.get(i).copied().unwrap_or(0);
        let bv = b.get(i).copied().unwrap_or(0);
        if av < bv {
            return -1;
        }
        if av > bv {
            return 1;
        }
    }
    0
}

/// Whether the host OS version supports the pinned guest (`hostMacosSupportsBotComputers`).
pub fn host_macos_supports_bot_computers(host_version: Option<&str>) -> bool {
    let Some(version) = host_version else {
        return false;
    };
    if !VERSION_RE.is_match(version) {
        return false;
    }
    compare_macos_versions(version, BOT_COMPUTER_MIN_HOST_MACOS) >= 0
}
