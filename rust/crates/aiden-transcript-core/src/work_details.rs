//! `renderer/lib/work-details.ts`: when an activity trail opens on its own.

/// `WorkDetailsMode` (`renderer/shared/appearance.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum WorkDetailsMode {
    /// Summary only.
    Compact,
    /// The default.
    #[default]
    Standard,
    /// Eligible trails open.
    Detailed,
    /// Every trail opens.
    Verbose,
}

impl WorkDetailsMode {
    /// Parse a stored value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "compact" => Some(Self::Compact),
            "standard" => Some(Self::Standard),
            "detailed" => Some(Self::Detailed),
            "verbose" => Some(Self::Verbose),
            _ => None,
        }
    }
}

/// `workDetailsOpen`.
pub fn work_details_open(mode: WorkDetailsMode, eligible: bool) -> bool {
    mode == WorkDetailsMode::Verbose || (mode == WorkDetailsMode::Detailed && eligible)
}

/// `latestWorkDetailsStart`: the index of the last ordinary input (`role == "user"`), else 0.
pub fn latest_work_details_start<'a>(roles: impl DoubleEndedIterator<Item = &'a str> + ExactSizeIterator) -> usize {
    let len = roles.len();
    roles.rev().position(|role| role == "user").map_or(0, |from_end| len - 1 - from_end)
}
