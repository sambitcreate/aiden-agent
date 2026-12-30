//! What puts a dictation into the focused app: macOS's Accessibility paste, Linux's keystroke
//! tools, else the clipboard.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_json::Object;
use aiden_voice::paste::{self, PasteDeliveryResult};

/// The OS boundary dictation drives: paste delivery into the focused app (`deliverTranscript`)
/// and the hold-to-talk key watcher (`watchMacKeyUntilUp`). Production runs `osascript`; tests
/// install a system that stands in for the OS boundary only.
pub trait DictationPaster: Send + Sync {
    /// Deliver `text` (paste, or copy with a reason). Runs away from the window: it takes seconds.
    fn deliver(&self, text: &str, clipboard: &mut Vec<String>) -> PasteDeliveryResult;
    /// `deliverTranscript` with the saved settings (Linux reads `dictationLinuxPasteMethod`).
    ///
    /// # Errors
    /// The text reached neither the focused app nor the clipboard; the pill shows the message.
    fn deliver_with_settings(
        &self,
        text: &str,
        clipboard: &mut Vec<String>,
        _settings: &Object,
    ) -> Result<PasteDeliveryResult, String> {
        Ok(self.deliver(text, clipboard))
    }
    /// Spawns the key-release watcher `watch_mac_key_until_up` asked for.
    ///
    /// # Errors
    /// The spawn failure.
    fn spawn_key_watch(
        &self,
        program: &str,
        args: &[String],
        sink: aiden_voice::key_state::KeyWatchSink,
    ) -> Result<Box<dyn aiden_voice::key_state::KeyWatchChild>, String> {
        spawn_watch_process(program, args, sink)
    }
    /// `accessibility.isTrusted` (`isTrustedAccessibilityClient(false)`): never prompts.
    ///
    /// # Errors
    /// The probe failed.
    fn accessibility_trusted(&self) -> Result<bool, String> {
        Ok(false)
    }
    /// `accessibility.request`: shows macOS's prompt when Aiden isn't trusted yet.
    ///
    /// # Errors
    /// The request failed.
    fn request_accessibility(&self) -> Result<bool, String> {
        Ok(false)
    }
}

/// An `osascript` key watcher: a thread waits for its exit and reports it to the sink.
struct WatchProcess {
    child: Arc<Mutex<std::process::Child>>,
    done: Arc<std::sync::atomic::AtomicBool>,
}

impl aiden_voice::key_state::KeyWatchChild for WatchProcess {
    fn kill(&mut self) {
        // Already exited is fine: the watcher only needs it gone.
        self.child.lock().unwrap_or_else(PoisonError::into_inner).kill().ok();
    }
    fn is_done(&self) -> bool {
        self.done.load(std::sync::atomic::Ordering::SeqCst)
    }
}

fn spawn_watch_process(
    program: &str,
    args: &[String],
    sink: aiden_voice::key_state::KeyWatchSink,
) -> Result<Box<dyn aiden_voice::key_state::KeyWatchChild>, String> {
    let child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn_locked()
        .map_err(|e| e.to_string())?;
    let child = Arc::new(Mutex::new(child));
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (waiting, finished) = (Arc::clone(&child), Arc::clone(&done));
    // An OS-process watcher, not app timing: it polls `try_wait` so `kill` can take the lock.
    #[allow(clippy::disallowed_methods, reason = "polls an OS child process off the main thread")]
    std::thread::spawn(move || {
        loop {
            let status = waiting.lock().unwrap_or_else(PoisonError::into_inner).try_wait();
            match status {
                Ok(Some(status)) => {
                    finished.store(true, std::sync::atomic::Ordering::SeqCst);
                    sink.emit_exit(status.code());
                    return;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(_) => {
                    finished.store(true, std::sync::atomic::Ordering::SeqCst);
                    sink.emit_error();
                    return;
                }
            }
        }
    });
    Ok(Box::new(WatchProcess { child, done }))
}

/// The platform paster: macOS Accessibility paste with the Secure Input probe, Linux keystroke
/// paste (`linuxPaster()`), else copy.
#[derive(Default)]
pub struct SystemPaster {
    /// `linuxPaster()`: made on the first Linux delivery, then kept for its tool caches.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "only Linux pastes with keystroke tools"))]
    linux: std::sync::OnceLock<crate::dictation_linux::SharedLinuxPaster>,
}

/// `systemPreferences.isTrustedAccessibilityClient(false)`: asks macOS itself, never prompts.
#[cfg(target_os = "macos")]
fn mac_accessibility_trusted() -> bool {
    use rune::privacy::{Permission, PermissionStatus, status};
    status(Permission::Accessibility) == PermissionStatus::Granted
}

#[cfg(target_os = "macos")]
struct MacPasteDeps<'a> {
    clipboard: &'a mut Vec<String>,
}

#[cfg(target_os = "macos")]
impl paste::PasteDeps for MacPasteDeps<'_> {
    fn write_clipboard(&mut self, text: &str) {
        self.clipboard.push(text.to_owned());
    }
    fn is_accessibility_trusted(&self) -> bool {
        mac_accessibility_trusted()
    }
    fn is_secure_input_active(&mut self) -> Result<bool, String> {
        aiden_voice::paste::detect_mac_secure_input(aiden_voice::paste::run_jxa)
    }
    fn paste_with_preserved_clipboard(&mut self, text: &str) -> Result<bool, paste::PasteTransactionError> {
        aiden_voice::paste::run_atomic_mac_paste(text, |script, args| {
            let mut osascript = std::process::Command::new("/usr/bin/osascript");
            osascript.arg("-e").arg(script).arg("--").args(args);
            // One stopped after it pressed the keys has said so on its errors, which are kept.
            let out = aiden_core::bounded_output(&mut osascript, Duration::from_secs(5), 1024 * 1024)
                .map_err(|e| aiden_voice::paste::OsascriptError { message: e.to_string(), stderr: String::new() })?;
            if out.success() {
                Ok(String::from_utf8_lossy(&out.stdout).into_owned())
            } else {
                let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
                Err(aiden_voice::paste::OsascriptError { message: stderr.trim().to_owned(), stderr })
            }
        })
    }
}

/// `ACCESSIBILITY_SETTINGS_URL` (`main/platform.ts`).
pub const ACCESSIBILITY_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

impl DictationPaster for SystemPaster {
    #[cfg(target_os = "macos")]
    fn accessibility_trusted(&self) -> Result<bool, String> {
        Ok(mac_accessibility_trusted())
    }
    #[cfg(target_os = "macos")]
    fn request_accessibility(&self) -> Result<bool, String> {
        if mac_accessibility_trusted() {
            return Ok(true);
        }
        // `isTrustedAccessibilityClient(true)`: macOS shows its prompt and answers at once; the
        // row re-checks when the user comes back (`Check again`).
        rune::privacy::request(rune::privacy::Permission::Accessibility, |_| {});
        Ok(mac_accessibility_trusted())
    }
    #[cfg(target_os = "macos")]
    fn deliver(&self, text: &str, clipboard: &mut Vec<String>) -> PasteDeliveryResult {
        paste::paste_transcript(text, &mut MacPasteDeps { clipboard })
    }
    #[cfg(target_os = "linux")]
    fn deliver_with_settings(
        &self,
        text: &str,
        _clipboard: &mut Vec<String>,
        settings: &Object,
    ) -> Result<PasteDeliveryResult, String> {
        let method =
            aiden_voice::preferences::resolve_dictation_linux_paste_method(settings.get("dictationLinuxPasteMethod"));
        self.linux
            .get_or_init(|| crate::dictation_linux::SharedLinuxPaster::new(Arc::new(aiden_core::SystemClock::new())))
            .deliver(text, method)
    }
    #[cfg(not(target_os = "macos"))]
    fn deliver(&self, text: &str, clipboard: &mut Vec<String>) -> PasteDeliveryResult {
        // Linux pastes through `deliver_with_settings`; every other platform copies, as
        // `deliverTranscript` does without accessibility paste.
        clipboard.push(text.to_owned());
        PasteDeliveryResult {
            outcome: paste::PasteOutcome::Copied,
            reason: Some(paste::DictationCopiedReason::PasteUnavailable),
            message: Some("Copied — automatic paste is not available on this system.".to_owned()),
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use aiden_core::Clock as _;

    use super::*;

    /// The Dictation page and every paste ask this first.
    #[cfg(target_os = "macos")]
    #[test]
    fn asking_for_the_accessibility_permission_starts_no_program() {
        let clock = aiden_core::SystemClock::new();
        let since = clock.monotonic();
        let paster = SystemPaster::default();
        let first = paster.accessibility_trusted();
        assert!((0..49).all(|_| paster.accessibility_trusted() == first));
        let took = clock.monotonic() - since;
        eprintln!("window: asking 50 times for the Accessibility permission: {} ms", took.as_millis());
        assert!(took < Duration::from_millis(500), "{took:?}");
    }
}
