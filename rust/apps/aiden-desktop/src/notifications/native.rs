//! The system's own notification service through `rune-notify`: `UNUserNotificationCenter` in the
//! installed Mac app, `org.freedesktop.Notifications` in the installed Linux app.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_core::{IdSource as _, Platform, RandomIds};
use aiden_remote_host::pairing_requests::{PairingRequestNotificationContent, PairingRequestNotifierSystem};

use super::{BannerClick, CommandNotifications};

/// The installed Linux app's entry (`com.sambitcreate.aiden-agent.desktop`) and icon, where the
/// notification server finds what to show beside the text.
const DESKTOP_ENTRY: &str = "com.sambitcreate.aiden-agent";
const ICON_NAME: &str = "aiden-agent";
/// Banners whose click is still known; the oldest is forgotten first.
const CLICKS_KEPT: usize = 256;

/// Whether this program is an app the system knows. macOS shows notifications for a signed `.app`
/// only, and asks the person once for the right to.
pub(super) fn is_installed_app(platform: Platform, executable: Option<&Path>, debug_assertions: bool) -> bool {
    aiden_profile::is_packaged_build_for(platform, executable, debug_assertions)
        && (platform != Platform::MacOs || executable.is_some_and(is_signed))
}

/// `Aiden.app/Contents/_CodeSignature` of `Aiden.app/Contents/MacOS/aiden-desktop`.
fn is_signed(executable: &Path) -> bool {
    let contents = executable.parent().and_then(Path::parent);
    contents.is_some_and(|contents| contents.join("_CodeSignature/CodeResources").is_file())
}

/// What a click on each shown banner does.
#[derive(Default)]
pub(super) struct Clicks(Mutex<VecDeque<(String, BannerClick)>>);

impl Clicks {
    fn remember(&self, id: &str, click: BannerClick) {
        let mut waiting = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        while waiting.len() >= CLICKS_KEPT {
            waiting.pop_front();
        }
        waiting.push_back((id.to_owned(), click));
    }

    /// The banner `id` was clicked, so it is gone. One of an earlier launch is not known.
    fn clicked(&self, id: &str) {
        let click = {
            let mut waiting = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            waiting.iter().position(|(known, _)| known == id).and_then(|at| waiting.remove(at))
        };
        if let Some((_, click)) = click {
            click();
        }
    }
}

pub(super) struct NativeNotifications {
    clicks: Arc<Clicks>,
    /// Used while the system's service does not answer (a Linux desktop without one, or not yet).
    otherwise: CommandNotifications,
}

impl NativeNotifications {
    /// Call it on the main thread before the app runs. `activation` gets the token a Wayland
    /// window needs to take the focus, before the click is carried out.
    pub(super) fn start(activation: impl Fn(Option<String>) + Send + Sync + 'static) -> Self {
        let identity = rune_notify::Identity::new(DESKTOP_ENTRY, "Aiden").icon_name(ICON_NAME);
        if let Err(error) = rune_notify::register(&identity) {
            eprintln!("aiden: notifications carry no name: {error}");
        }
        let clicks = Arc::new(Clicks::default());
        let known = Arc::clone(&clicks);
        rune_notify::on_click(move |click| {
            activation(click.activation_token().map(str::to_owned));
            known.clicked(&click.id);
        });
        rune_notify::prepare();
        Self { clicks, otherwise: CommandNotifications::new() }
    }
}

impl PairingRequestNotifierSystem for NativeNotifications {
    fn is_supported(&self) -> bool {
        rune_notify::available() || self.otherwise.is_supported()
    }

    fn notify(&self, content: &PairingRequestNotificationContent, click: BannerClick) -> Result<(), ()> {
        if !rune_notify::available() {
            return self.otherwise.notify(content, click);
        }
        // The system keeps banners of earlier launches, and a known id would replace one.
        let id = RandomIds.uuid();
        self.clicks.remember(&id, click);
        // Electron's banners make the system's sound unless they ask not to.
        let banner = rune_notify::Notification::new(id, content.title.as_str()).body(content.body.as_str()).sound(true);
        if rune_notify::post(&banner) { Ok(()) } else { Err(()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_click_is_carried_out_once_and_only_for_its_own_banner() {
        let clicks = Clicks::default();
        let counts: Vec<Arc<AtomicUsize>> = (0..=CLICKS_KEPT).map(|_| Arc::default()).collect();
        for (at, count) in counts.iter().enumerate() {
            let count = Arc::clone(count);
            clicks.remember(
                &at.to_string(),
                Arc::new(move || {
                    count.fetch_add(1, Ordering::SeqCst);
                }),
            );
        }
        for id in ["7", "7", "0", "from an earlier launch"] {
            clicks.clicked(id);
        }
        let done: Vec<usize> = (0..counts.len()).filter(|at| counts[*at].load(Ordering::SeqCst) > 0).collect();
        assert_eq!(done, [7], "the oldest banner is forgotten, the others wait");
        assert_eq!(counts[7].load(Ordering::SeqCst), 1);
    }

    #[test]
    fn only_a_signed_app_of_a_release_uses_the_systems_own_service() {
        let dir = tempfile::tempdir().expect("a folder");
        let contents = dir.path().join("Aiden.app/Contents");
        let executable = contents.join("MacOS/aiden-desktop");
        std::fs::create_dir_all(contents.join("_CodeSignature")).expect("the bundle");
        assert!(!is_installed_app(Platform::MacOs, Some(&executable), false), "not signed");
        std::fs::write(contents.join("_CodeSignature/CodeResources"), "").expect("the signature");
        assert!(is_installed_app(Platform::MacOs, Some(&executable), false));
        assert!(!is_installed_app(Platform::MacOs, Some(&executable), true), "a debug build");
        assert!(!is_installed_app(Platform::MacOs, Some(&dir.path().join("aiden-desktop")), false), "no bundle");
        assert!(is_installed_app(Platform::Linux, Some(Path::new("/opt/aiden/aiden-desktop")), false));
        assert!(!is_installed_app(Platform::Linux, Some(Path::new("/opt/aiden/aiden-desktop")), true));
    }
}
