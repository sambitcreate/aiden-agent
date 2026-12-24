//! How many files this process may have open at once.
//!
//! macOS starts a Finder app with a soft limit of 256, which a few connectors, databases and
//! terminals use up. Electron and the CLI never see it: Node raises the soft limit to the hard one
//! before anything runs, and every program they start inherits that. Aiden does the same up to
//! [`WANTED`], because an unlimited value makes some programs walk every possible descriptor.

use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

/// Far more than Aiden uses, and below macOS's `kern.maxfilesperproc`.
const WANTED: u64 = 65_536;
/// macOS's `OPEN_MAX`, which every version of it accepts.
const ALWAYS_ACCEPTED: u64 = 10_240;

/// Raises the soft limit towards the hard limit. Call it first in `main`, before any thread or
/// child process starts. Returns the limit now in force; `None` means unlimited.
pub fn raise_open_file_limit() -> Option<u64> {
    let limit = getrlimit(Resource::Nofile);
    for wanted in [WANTED, ALWAYS_ACCEPTED] {
        let Some(current) = raised(limit, wanted) else { continue };
        if setrlimit(Resource::Nofile, Rlimit { current: Some(current), ..limit }).is_ok() {
            break;
        }
    }
    getrlimit(Resource::Nofile).current
}

/// The soft limit to ask for, or `None` when the current one is already as high.
fn raised(limit: Rlimit, wanted: u64) -> Option<u64> {
    let allowed = limit.maximum.map_or(wanted, |maximum| maximum.min(wanted));
    limit.current.is_some_and(|current| current < allowed).then_some(allowed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_soft_limit_is_raised_within_the_hard_one_and_never_lowered() {
        let limit = |current, maximum| Rlimit { current, maximum };
        assert_eq!(raised(limit(Some(256), None), WANTED), Some(65_536), "a Finder app");
        assert_eq!(raised(limit(Some(1_024), Some(4_096)), WANTED), Some(4_096));
        assert_eq!(raised(limit(Some(4_096), Some(4_096)), WANTED), None);
        assert_eq!(raised(limit(Some(1_048_576), None), WANTED), None);
        assert_eq!(raised(limit(None, None), WANTED), None);
    }
}
