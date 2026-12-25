//! The desktop's system-notification backend (`electron.Notification` in the TS app), used by
//! the Remote host's pairing-request notifier.
//!
//! macOS posts through `/usr/bin/osascript`; Linux uses `notify-send`. Both spawn detached and
//! never block the Remote host's request path. The notification click cannot reopen the Rune
//! window through these CLIs, so the click callback is retained for a future native backend and
//! the copy tells the person to open Aiden themselves.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_remote_host::pairing_requests::{PairingRequestNotificationContent, PairingRequestNotifierSystem};

/// The platform notification backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemNotifications;

impl SystemNotifications {
    /// The backend for this build's platform.
    pub fn new() -> Self {
        Self
    }

    fn supported_on(platform: &str, notify_send: Option<&Path>) -> bool {
        match platform {
            "macos" | "darwin" => Path::new("/usr/bin/osascript").exists(),
            "linux" => notify_send.is_some(),
            _ => false,
        }
    }
}

/// Shows nothing: tests never put a banner on the host's screen.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoNotifications;

impl PairingRequestNotifierSystem for NoNotifications {
    fn is_supported(&self) -> bool {
        false
    }

    fn notify(
        &self,
        _content: &PairingRequestNotificationContent,
        _click: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<(), ()> {
        Err(())
    }
}

impl PairingRequestNotifierSystem for SystemNotifications {
    fn is_supported(&self) -> bool {
        Self::supported_on(std::env::consts::OS, find_in_path("notify-send").as_deref())
    }

    fn notify(
        &self,
        content: &PairingRequestNotificationContent,
        _click: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<(), ()> {
        let mut command = if cfg!(target_os = "macos") {
            let mut command = std::process::Command::new("/usr/bin/osascript");
            command.args([
                "-e",
                &format!(
                    "display notification {} with title {}",
                    apple_script_literal(&content.body),
                    apple_script_literal(&content.title)
                ),
            ]);
            command
        } else {
            let Some(binary) = find_in_path("notify-send") else {
                return Err(());
            };
            let mut command = std::process::Command::new(binary);
            command.args(["--app-name", "Aiden", &content.title, &content.body]);
            command
        };
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn_locked()
            .map(drop)
            .map_err(|_| ())
    }
}

/// An AppleScript double-quoted literal with the two characters that need escaping.
pub fn apple_script_literal(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len() + 2);
    escaped.push('"');
    for character in value.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            other => escaped.push(other),
        }
    }
    escaped.push('"');
    escaped
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    #[allow(clippy::disallowed_methods, reason = "the app resolves its notifier on the live PATH")]
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths).map(|directory| directory.join(name)).find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apple_script_literals_escape_quotes_and_backslashes() {
        assert_eq!(apple_script_literal(r#"A "Mac" wants to connect"#), r#""A \"Mac\" wants to connect""#);
        assert_eq!(apple_script_literal(r"C:\Aiden"), r#""C:\\Aiden""#);
    }

    #[test]
    fn unsupported_platforms_report_no_notification_backend() {
        assert!(!SystemNotifications::supported_on("win32", None));
        assert!(!SystemNotifications::supported_on("linux", None));
        assert!(SystemNotifications::supported_on("linux", Some(Path::new("/usr/bin/notify-send"))));
    }
}
