//! How much memory this computer can still give out, and whether that is little
//! (`main/services/browser/idle-lifecycle.ts`, `main/services/bot-computers/resources.ts`).

use std::sync::OnceLock;
use std::time::Duration;

const GIB: u64 = 1024 * 1024 * 1024;

/// Parsed `/usr/bin/vm_stat` page counts (`VmStatPages`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VmStatPages {
    /// Bytes per page.
    pub page_size: u64,
    /// Pages nobody uses.
    pub free: u64,
    /// Pages not used lately, which macOS gives away first.
    pub inactive: u64,
    /// Pages their owner said may go.
    pub purgeable: u64,
}

/// Parses `/usr/bin/vm_stat` output (`parseVmStat`).
///
/// # Errors
/// A count is missing or not a number.
pub fn parse_vm_stat(stdout: &str) -> Result<VmStatPages, String> {
    let number = |digits: &str| digits.parse::<u64>().map_err(|_| "vm_stat reported an unreadable number.".to_owned());
    let page_size = stdout
        .split_once("page size of ")
        .and_then(|(_, rest)| rest.split_once(" bytes"))
        .map(|(digits, _)| digits)
        .ok_or_else(|| "vm_stat did not report its page size.".to_owned())?;
    let page_size = number(page_size)?;
    if page_size == 0 {
        return Err("vm_stat reported a zero page size.".to_owned());
    }
    let pages = |label: &str| {
        let count = stdout
            .lines()
            .find_map(|line| line.strip_prefix("Pages ")?.strip_prefix(label)?.strip_prefix(':'))
            .ok_or_else(|| format!("vm_stat did not report {label} pages."))?
            .trim();
        number(count.strip_suffix('.').unwrap_or(count))
    };
    Ok(VmStatPages { page_size, free: pages("free")?, inactive: pages("inactive")?, purgeable: pages("purgeable")? })
}

/// Memory a program can take without pushing the computer into swap (`availableMemoryBytes`).
pub fn available_memory_bytes(pages: VmStatPages) -> u64 {
    pages.free.saturating_add(pages.inactive).saturating_add(pages.purgeable).saturating_mul(pages.page_size)
}

/// `/proc/meminfo`'s `name` in bytes (`parseProcMemInfoAvailableBytes`).
fn parse_meminfo(text: &str, name: &str) -> Option<u64> {
    let value = text.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?;
    value.trim().strip_suffix(" kB")?.trim_end().parse::<u64>().ok()?.checked_mul(1024)
}

/// Below how much available memory a computer with `total` bytes is short of it: a tenth, but at
/// least 1 GiB and at most 2 GiB (`lowMemoryThresholdBytes`).
fn low_memory_threshold(total: Option<u64>) -> u64 {
    (total.unwrap_or(0) / 10).clamp(GIB, 2 * GIB)
}

/// Whether `available` of `total` bytes is little. Not knowing is not.
fn is_low(available: Option<u64>, total: Option<u64>) -> bool {
    available.is_some_and(|available| available < low_memory_threshold(total))
}

/// Whether this computer is short of memory now (`isHostMemoryLow`); false when it does not say.
/// On a Mac this runs `vm_stat` and waits for it, at most a few seconds: never call it on the
/// window's thread.
pub fn host_memory_is_low() -> bool {
    static TOTAL: OnceLock<Option<u64>> = OnceLock::new();
    if cfg!(target_os = "macos") {
        let available = ask("/usr/bin/vm_stat", &[]).and_then(|text| parse_vm_stat(&text).ok());
        let total = *TOTAL.get_or_init(|| ask("/usr/sbin/sysctl", &["-n", "hw.memsize"])?.trim().parse().ok());
        is_low(available.map(available_memory_bytes), total)
    } else {
        let Ok(text) = std::fs::read_to_string("/proc/meminfo") else { return false };
        is_low(parse_meminfo(&text, "MemAvailable"), parse_meminfo(&text, "MemTotal"))
    }
}

fn ask(program: &str, args: &[&str]) -> Option<String> {
    let mut command = std::process::Command::new(program);
    command.args(args).env_clear().envs([("PATH", "/usr/bin:/bin:/usr/sbin:/sbin"), ("LANG", "C"), ("LC_ALL", "C")]);
    crate::run_bounded_command(&mut command, Duration::from_millis(1_500), 16 * 1024).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// main: main/services/browser/idle-lifecycle.test.ts:284 (v0.75.0) "platform memory parsers
    /// extract available memory accurately"
    #[test]
    fn available_memory_is_read_from_what_the_system_prints() {
        let vm_stat = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n\
                       Pages free:                               10000.\n\
                       Pages active:                            200000.\n\
                       Pages inactive:                           30000.\n\
                       Pages purgeable:                           5000.\n";
        assert_eq!(parse_vm_stat(vm_stat).map(available_memory_bytes), Ok(45_000 * 16_384));
        assert!(parse_vm_stat("garbage").is_err());
        assert!(parse_vm_stat(&vm_stat.replace("Pages purgeable", "Pages other")).is_err());

        let meminfo = "MemTotal:       16384000 kB\nMemFree:          200000 kB\nMemAvailable:    4000000 kB\n";
        assert_eq!(parse_meminfo(meminfo, "MemAvailable"), Some(4_000_000 * 1024));
        assert_eq!(parse_meminfo(meminfo, "MemTotal"), Some(16_384_000 * 1024));
        assert_eq!(parse_meminfo("MemFree: 200 kB\n", "MemAvailable"), None);
    }

    #[test]
    fn little_memory_is_a_tenth_between_one_and_two_gib() {
        assert_eq!(low_memory_threshold(Some(8 * GIB)), GIB);
        assert_eq!(low_memory_threshold(Some(16 * GIB)), 16 * GIB / 10);
        assert_eq!(low_memory_threshold(Some(64 * GIB)), 2 * GIB);
        assert_eq!(low_memory_threshold(None), GIB);

        assert!(is_low(Some(GIB - 1), Some(8 * GIB)));
        assert!(!is_low(Some(GIB), Some(8 * GIB)));
        assert!(is_low(Some(2 * GIB - 1), Some(64 * GIB)));
        assert!(!is_low(None, Some(8 * GIB)), "a computer that does not say is not short of memory");
    }

    #[test]
    fn this_computer_says_how_much_it_has() {
        if cfg!(target_os = "macos") {
            let pages = ask("/usr/bin/vm_stat", &[]).map(|text| parse_vm_stat(&text));
            assert!(matches!(pages, Some(Ok(pages)) if available_memory_bytes(pages) > 0), "{pages:?}");
            let total = ask("/usr/sbin/sysctl", &["-n", "hw.memsize"]).and_then(|text| text.trim().parse::<u64>().ok());
            assert!(total.is_some_and(|total| total >= GIB), "{total:?}");
        }
        assert_eq!(ask("/usr/bin/aiden-no-such-program", &[]), None);
    }
}
