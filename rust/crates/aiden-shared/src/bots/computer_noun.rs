//! `renderer/shared/computer-noun.ts`: the one place that names the computer Aiden runs on.

/// `LocalComputerNoun`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LocalComputerNoun {
    /// `"Mac"` on macOS.
    Mac,
    /// `"computer"` everywhere else.
    Computer,
}

impl LocalComputerNoun {
    /// The word itself.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mac => "Mac",
            Self::Computer => "computer",
        }
    }
}

/// `localComputerNoun`: "Mac" on macOS, "computer" on Linux and anything else.
pub fn local_computer_noun(platform: Option<&str>) -> LocalComputerNoun {
    if platform == Some("darwin") { LocalComputerNoun::Mac } else { LocalComputerNoun::Computer }
}

/// `localComputerNoun(...).` as the word.
pub fn local_computer_noun_str(platform: Option<&str>) -> &'static str {
    local_computer_noun(platform).as_str()
}

/// `thisComputerLabel`: "This Mac" or "This computer".
pub fn this_computer_label(platform: Option<&str>) -> String {
    format!("This {}", local_computer_noun_str(platform))
}

/// `runtimeComputerPlatform`: Node's `process.platform` or the browser's identity.
pub fn runtime_computer_platform() -> Option<&'static str> {
    if cfg!(target_os = "macos") {
        Some("darwin")
    } else if cfg!(target_os = "linux") {
        Some("linux")
    } else if cfg!(target_os = "windows") {
        Some("win32")
    } else if cfg!(target_os = "freebsd") {
        Some("freebsd")
    } else {
        None
    }
}
