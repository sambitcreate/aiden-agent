//! Marks a file Aiden saved from untrusted content (an MCP App download) with macOS's
//! `com.apple.quarantine` extended attribute (`main/services/download-quarantine.ts`).
//!
//! port-of: main/services/download-quarantine.test.ts

use std::path::Path;

/// Format the `com.apple.quarantine` attribute value (`flags;hex time;agent;event id`).
pub fn quarantine_value(now_ms: u64) -> String {
    let seconds = now_ms / 1000;
    let event_id = uuid::Uuid::new_v4().to_string().to_ascii_uppercase();
    format!("0083;{seconds:x};Aiden;{event_id}")
}

/// Set `com.apple.quarantine` on `file_path` on macOS; returns `false` on other platforms or on
/// failure.
pub fn quarantine_downloaded_file(file_path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        use aiden_core::spawn_lock::SpawnLocked as _;
        let now_ms = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()).max(0) as u64;
        let value = quarantine_value(now_ms);
        std::process::Command::new("/usr/bin/xattr")
            .args(["-w", "com.apple.quarantine", &value, "--"])
            .arg(file_path)
            .status_locked()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = file_path;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ts: the quarantine value names Aiden and the time, like a browser download
    #[test]
    fn quarantine_value_matches_macos_format() {
        let val = quarantine_value(1_700_000_000_000);
        let parts: Vec<&str> = val.split(';').collect();
        assert_eq!(parts.len(), 4);
        assert_eq!(parts[0], "0083");
        assert_eq!(parts[1], format!("{:x}", 1_700_000_000u64));
        assert_eq!(parts[2], "Aiden");
        assert_eq!(parts[3].len(), 36);
    }
}
