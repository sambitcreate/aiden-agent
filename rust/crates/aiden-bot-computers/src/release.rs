//! What every Linux Bot computer is made from: the pinned Debian image, its package mirrors, and
//! the size of the machine (`main/services/bot-computers/release.ts`).

use regex::Regex;
use std::sync::LazyLock;

/// The pinned Debian raw disk (`BOT_COMPUTER_LINUX_IMAGE`). `generic` ships the full kernel with
/// the virtio-gpu driver XFCE needs; `genericcloud` leaves it out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinuxImagePin {
    pub version: &'static str,
    pub codename: &'static str,
    pub build: &'static str,
    pub url: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
    pub sha512: &'static str,
}

pub const BOT_COMPUTER_LINUX_IMAGE: LinuxImagePin = LinuxImagePin {
    version: "13",
    codename: "trixie",
    build: "20261123-2671",
    url: "https://cloud.debian.org/images/cloud/trixie/20261123-2671/debian-13-generic-arm64-20261123-2671.raw",
    bytes: 3_221_225_472,
    sha256: "eede309c98bdeffcae251a2f0c5f7078427979768e357d5dea2319d779eaf9e7",
    sha512: "056644b92b6e70c96b8f6bd4b9c5635d61d8193f768489dd62ee33dd7251055ead9db6c83619345beae146f8782e5877a660590320c060471814ee0e88246495",
};

/// Package mirrors frozen at the pinned image's build, so every Mac installs the same versions
/// (`BOT_COMPUTER_LINUX_APT_SNAPSHOT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AptSnapshot<'a> {
    pub codename: &'a str,
    pub archive_url: &'a str,
    pub security_url: &'a str,
}

pub const BOT_COMPUTER_LINUX_APT_SNAPSHOT: AptSnapshot<'static> = AptSnapshot {
    codename: BOT_COMPUTER_LINUX_IMAGE.codename,
    archive_url: "https://snapshot.debian.org/archive/debian/20261123T203846Z",
    security_url: "https://snapshot.debian.org/archive/debian-security/20261123T220438Z",
};

const GIB: u64 = 1024 * 1024 * 1024;

pub const BOT_COMPUTER_LINUX_CPU_COUNT: u32 = 4;
pub const BOT_COMPUTER_LINUX_MEMORY_GB: u32 = 4;
pub const BOT_COMPUTER_LINUX_MEMORY_BYTES: u64 = BOT_COMPUTER_LINUX_MEMORY_GB as u64 * GIB;
pub const BOT_COMPUTER_LINUX_DISK_GB: u32 = 24;
pub const BOT_COMPUTER_LINUX_DISK_BYTES: u64 = BOT_COMPUTER_LINUX_DISK_GB as u64 * GIB;
/// About how much disk the finished base computer takes.
pub const BOT_COMPUTER_LINUX_BASE_SIZE_BYTES: u64 = 8_000_000_000;
/// Free disk Set up needs beside the download.
pub const BOT_COMPUTER_LINUX_BASE_DISK_RESERVE_BYTES: u64 = 16 * GIB;
pub const BOT_COMPUTER_LINUX_DISPLAY: &str = "1280x800";

/// Lume 0.8.0 needs macOS 14 on Apple silicon to run Linux VMs.
pub const BOT_COMPUTER_MIN_HOST_MACOS: &str = "14.0";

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

/// Whether this Mac's macOS can run a Bot computer (`hostMacosSupportsBotComputers`). Unknown
/// versions are refused.
pub fn host_macos_supports_bot_computers(host_version: Option<&str>) -> bool {
    host_version.is_some_and(|v| VERSION_RE.is_match(v) && compare_macos_versions(v, BOT_COMPUTER_MIN_HOST_MACOS) >= 0)
}
