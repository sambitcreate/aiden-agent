//! The host operating system, as `process.platform` reports it to the TS code.

use serde::{Deserialize, Serialize};

/// Where Aiden runs. v1.0 ships on macOS and Linux only; Windows and other hosts are unsupported
/// and map to `Other` (master plan §4.1, `docs/electron-cutover.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    /// macOS (`darwin`).
    #[serde(rename = "darwin")]
    MacOs,
    /// Linux (X11 or Wayland).
    Linux,
    /// Anything else (`win32`, BSDs).
    Other,
}

impl Platform {
    /// The platform this binary was compiled for.
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else {
            Self::Other
        }
    }

    /// The Node `process.platform` value (`darwin`, `linux`, or `other`).
    pub const fn node_name(self) -> &'static str {
        match self {
            Self::MacOs => "darwin",
            Self::Linux => "linux",
            Self::Other => "other",
        }
    }

    /// Parse a Node `process.platform` value.
    pub fn from_node_name(name: &str) -> Self {
        match name {
            "darwin" => Self::MacOs,
            "linux" => Self::Linux,
            _ => Self::Other,
        }
    }

    /// Whether the primary modifier is Command (macOS) rather than Control.
    pub const fn uses_command_key(self) -> bool {
        matches!(self, Self::MacOs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_names_round_trip() {
        for p in [Platform::MacOs, Platform::Linux] {
            assert_eq!(Platform::from_node_name(p.node_name()), p);
        }
        assert_eq!(Platform::from_node_name("win32"), Platform::Other);
    }
}
