//! The system's notifications (`electron.Notification` in the TS app).
//!
//! Every sender goes through [`Banners`], which picks one backend for the whole launch: the
//! system's own service in the installed app ([`native`]), where a banner carries Aiden's name and
//! icon and a click opens what it is about; `osascript` or `notify-send` for a program that has no
//! app identity (`cargo run`), whose banners cannot be clicked; and nothing in tests.
//!
//! [`post_banner`] is the one way a banner of a task, a Bot or a goal gets its text
//! (`main/services/os-notification-core.ts`, #1197). Helpers, pairing requests and usage limits
//! keep their own fixed texts.

use std::path::PathBuf;
use std::process::Command;

use aiden_config::stores::PortableConfigStores;
use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_remote_host::pairing_requests::{PairingRequestNotificationContent, PairingRequestNotifierSystem};
use aiden_shared::notification_preview::{FormattedNotification, NotificationCategory, format_notification};

mod banners;
mod native;

pub use banners::{BannerClick, BannerPlace, Banners, open};

/// A banner as its sender has it, before the rule for private text.
#[derive(Debug, Clone, Copy)]
pub struct BannerText<'a> {
    pub title: &'a str,
    /// The title when nothing readable is left of `title`.
    pub fallback: &'a str,
    pub body: &'a str,
    pub category: NotificationCategory,
}

/// `areNotificationPreviewsEnabled`: whether banners may show message text (Settings →
/// Notifications). On unless the person turned it off, and off while the choice cannot be read.
/// A damaged settings file counts as unreadable: the store answers with the defaults then, and
/// main takes those for "on".
pub fn message_previews(stores: &PortableConfigStores) -> bool {
    if stores.settings.loaded_from_corrupt_file().unwrap_or(true) {
        return false;
    }
    let Ok(document) = stores.settings.load_shared() else { return false };
    document
        .get("settings")
        .and_then(|settings| settings.get("notificationPreviews"))
        .and_then(aiden_json::Value::as_bool)
        .unwrap_or(true)
}

/// `postOsNotification`: shows `text` as the rule allows, unless `suppressed`, which is asked
/// before and after the setting is read. `Ok(false)` when nothing was shown.
pub fn post_banner(
    text: BannerText<'_>,
    suppressed: &dyn Fn() -> bool,
    previews: &dyn Fn() -> bool,
    show: impl FnOnce(FormattedNotification) -> Result<(), String>,
) -> Result<bool, String> {
    if suppressed() {
        return Ok(false);
    }
    let previews = previews();
    if suppressed() {
        return Ok(false);
    }
    show(format_notification(text.title, text.fallback, text.body, text.category, previews)).map(|()| true)
}

/// Banners through the system's own tools, for a program the system does not know as an app.
#[derive(Debug, Clone)]
pub struct CommandNotifications {
    notifier: Option<Notifier>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Notifier {
    Osascript(PathBuf),
    NotifySend(PathBuf),
}

impl CommandNotifications {
    /// The tool of this build's platform.
    pub fn new() -> Self {
        Self::on(std::env::consts::OS, find_in_path("notify-send"))
    }

    fn on(platform: &str, notify_send: Option<PathBuf>) -> Self {
        let notifier = match platform {
            "macos" => Some(Notifier::Osascript(PathBuf::from("/usr/bin/osascript"))),
            "linux" => notify_send.map(Notifier::NotifySend),
            _ => None,
        };
        Self { notifier }
    }
}

impl Default for CommandNotifications {
    fn default() -> Self {
        Self::new()
    }
}

/// Shows nothing: tests never put a banner on the host's screen.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoNotifications;

impl PairingRequestNotifierSystem for NoNotifications {
    fn is_supported(&self) -> bool {
        false
    }

    fn notify(&self, _content: &PairingRequestNotificationContent, _click: BannerClick) -> Result<(), ()> {
        Err(())
    }
}

impl PairingRequestNotifierSystem for CommandNotifications {
    fn is_supported(&self) -> bool {
        self.notifier.is_some()
    }

    fn notify(&self, content: &PairingRequestNotificationContent, _click: BannerClick) -> Result<(), ()> {
        let mut command = match self.notifier.as_ref().ok_or(())? {
            Notifier::Osascript(program) => {
                let mut command = Command::new(program);
                command.args([
                    "-e",
                    &format!(
                        "display notification {} with title {}",
                        apple_script_literal(&content.body),
                        apple_script_literal(&content.title)
                    ),
                ]);
                command
            }
            Notifier::NotifySend(program) => {
                let mut command = Command::new(program);
                command.args(["--app-name", "Aiden", "--", &content.title, &content.body]);
                command
            }
        };
        let mut notifier = command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn_locked()
            .map_err(drop)?;
        // The sender goes on at once; the ended program is still collected.
        std::thread::Builder::new()
            .name("aiden-notifier".to_owned())
            .spawn(move || notifier.wait().map(drop))
            .map(drop)
            .map_err(drop)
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
#[path = "notifications/banner_tests.rs"]
mod banner_tests;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn apple_script_literals_escape_quotes_and_backslashes() {
        assert_eq!(apple_script_literal(r#"A "Mac" wants to connect"#), r#""A \"Mac\" wants to connect""#);
        assert_eq!(apple_script_literal(r"C:\Aiden"), r#""C:\\Aiden""#);
    }

    #[test]
    fn unsupported_platforms_report_no_notification_backend() {
        assert!(!CommandNotifications::on("win32", None).is_supported());
        assert!(!CommandNotifications::on("linux", None).is_supported());
        assert!(CommandNotifications::on("linux", Some(PathBuf::from("/usr/bin/notify-send"))).is_supported());
        assert!(CommandNotifications::on("macos", None).is_supported());
    }

    /// A text such as "-5 degrees" is a text to `notify-send`, not an option, and its ended
    /// program is collected: a zombie would still answer to its pid.
    #[cfg(unix)]
    #[test]
    fn a_text_that_starts_with_a_dash_reaches_the_notifier_and_its_program_is_collected() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("a folder");
        let program = dir.path().join("notify-send");
        let (words, pid) = (dir.path().join("words"), dir.path().join("pid"));
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\necho $$ > '{}.new'\nmv '{}.new' '{}'\n",
            words.display(),
            pid.display(),
            pid.display(),
            pid.display()
        );
        // A program that starts meanwhile must not hold the script open for writing.
        aiden_core::spawn_lock::with_spawn_lock(|| std::fs::write(&program, script)).expect("a notifier");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("it may run");
        let content = PairingRequestNotificationContent { title: "-t".to_owned(), body: "-5 degrees".to_owned() };
        CommandNotifications::on("linux", Some(program)).notify(&content, Arc::new(|| {})).expect("started");

        let wait_for = |what: &str, done: &dyn Fn() -> bool| {
            for _ in 0..500 {
                if done() {
                    return;
                }
                #[allow(clippy::disallowed_methods, reason = "waits for a real process")]
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("{what}");
        };
        wait_for("the notifier ran", &|| pid.exists());
        let sent = std::fs::read_to_string(&words).expect("its arguments");
        assert_eq!(sent.lines().collect::<Vec<_>>(), ["--app-name", "Aiden", "--", "-t", "-5 degrees"]);
        let pid = std::fs::read_to_string(&pid).expect("its pid").trim().to_owned();
        wait_for("the ended notifier is collected", &|| {
            !Command::new("/bin/ps").args(["-p", &pid]).output_locked().expect("ps").status.success()
        });
    }
}
