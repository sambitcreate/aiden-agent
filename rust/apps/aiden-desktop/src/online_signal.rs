//! The OS online signal behind the follow chip's window `online` listener
//! (`renderer/components/follow-through-chips.tsx`: "Back online after a drop: followed pull
//! requests may have moved meanwhile", `window.addEventListener("online", ...)`).
//!
//! Electron fires `online` when Chromium's `navigator.onLine` goes from false to true, and
//! Chromium reads that from the OS's own reachability state, never from a probe of the network:
//! on macOS SystemConfiguration's reachability of `0.0.0.0` (`NetworkChangeNotifierMac`:
//! reachable and no connection required), on Linux the kernel's link table
//! (`AddressTrackerLinux`: a non-loopback link that is running with a carrier). The desktop reads the
//! same sources and sends no packet:
//! - macOS: `SCNetworkReachabilityCreateWithAddress(0.0.0.0)` with its change callback on a
//!   private dispatch queue (no polling);
//! - Linux: `/sys/class/net/*/{operstate,carrier}`, read every two seconds (the app has no
//!   netlink socket; the files mirror the same link flags).
//!
//! [`OnlineWatcher::report`] turns each reading into the one event Chromium fires: an offline
//! reading followed by an online one sends [`crate::app::AppEvent::WentOnline`]; the first reading
//! and repeats send nothing. Tests drive the same watcher with their own readings.

use std::sync::{Arc, Mutex, PoisonError};

use crate::app::{AppEvent, UiEvent, UiSender};

/// `navigator.onLine` transitions: only offline -> online is an `online` event.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct OnlineTransitions {
    online: Option<bool>,
}

impl OnlineTransitions {
    /// Records one reading; `true` when it is the `online` event (the previous reading was offline).
    pub fn observe(&mut self, online: bool) -> bool {
        let went_online = self.online == Some(false) && online;
        self.online = Some(online);
        went_online
    }
}

/// Turns OS readings into the window's `online` event.
pub struct OnlineWatcher {
    ui: UiSender,
    transitions: Mutex<OnlineTransitions>,
}

impl OnlineWatcher {
    /// A watcher that sends [`AppEvent::WentOnline`] through `ui`.
    pub fn new(ui: UiSender) -> Arc<Self> {
        Arc::new(Self { ui, transitions: Mutex::new(OnlineTransitions::default()) })
    }

    /// One reading of the OS's online state.
    pub fn report(&self, online: bool) {
        let went_online = self.transitions.lock().unwrap_or_else(PoisonError::into_inner).observe(online);
        if went_online {
            self.ui.send(UiEvent::App(AppEvent::WentOnline));
        }
    }
}

/// `window` `online` in the app: the follow chip's listener (`follow_through_went_online`), and
/// paired computers are tried again at once (`getPeerHostManager` wakes on network changes).
pub fn apply_went_online(app: &mut crate::app::App, tx: &mut rune::Tx) {
    aiden_feature_composer::follow_through_went_online(app, tx);
    app.peers.manager.wake();
}

/// Starts watching the OS's online state for the window (the real binary only; tests report
/// their own readings). Returns `false` on a platform with no source.
pub fn watch_os(ui: UiSender) -> bool {
    let watcher = OnlineWatcher::new(ui);
    platform::watch(watcher)
}

/// `NetworkChangeNotifierMac::CalculateConnectionType`: online when reachable and no connection
/// (a VPN or dial-up) must be brought up first.
pub fn mac_reachability_online(flags: u32) -> bool {
    const REACHABLE: u32 = 1 << 1;
    const CONNECTION_REQUIRED: u32 = 1 << 2;
    flags & REACHABLE != 0 && flags & CONNECTION_REQUIRED == 0
}

/// One `/sys/class/net/<name>` entry: its name, `operstate` and `carrier`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxLink {
    /// Interface name.
    pub name: String,
    /// `operstate` (`up`, `down`, `dormant`, `unknown`, ...).
    pub operstate: String,
    /// `carrier` is `1`.
    pub carrier: bool,
}

/// `AddressTrackerLinux`'s online links: a non-loopback link that is running with a carrier
/// (`IFF_RUNNING | IFF_LOWER_UP`). A driver that reports no operational state (`unknown`) counts
/// by its carrier, as the kernel's flags do.
pub fn linux_online(links: &[LinuxLink]) -> bool {
    links.iter().any(|link| link.name != "lo" && matches!(link.operstate.trim(), "up" | "unknown") && link.carrier)
}

#[cfg(target_os = "macos")]
mod platform {
    #![allow(unsafe_code, reason = "SystemConfiguration and libdispatch are C APIs; the calls are confined here")]

    use std::ffi::{c_char, c_void};
    use std::sync::Arc;

    use super::{OnlineWatcher, mac_reachability_online};

    type ReachabilityRef = *const c_void;
    type Callout = extern "C" fn(ReachabilityRef, u32, *mut c_void);

    #[repr(C)]
    struct ReachabilityContext {
        version: isize,
        info: *mut c_void,
        retain: *const c_void,
        release: *const c_void,
        copy_description: *const c_void,
    }

    /// `struct sockaddr_in` (BSD layout, with `sin_len`).
    #[repr(C)]
    struct SockaddrIn {
        sin_len: u8,
        sin_family: u8,
        sin_port: u16,
        sin_addr: u32,
        sin_zero: [u8; 8],
    }

    const AF_INET: u8 = 2;

    #[link(name = "SystemConfiguration", kind = "framework")]
    unsafe extern "C" {
        fn SCNetworkReachabilityCreateWithAddress(
            allocator: *const c_void,
            address: *const SockaddrIn,
        ) -> ReachabilityRef;
        fn SCNetworkReachabilityGetFlags(target: ReachabilityRef, flags: *mut u32) -> u8;
        fn SCNetworkReachabilitySetCallback(
            target: ReachabilityRef,
            callout: Option<Callout>,
            context: *mut ReachabilityContext,
        ) -> u8;
        fn SCNetworkReachabilitySetDispatchQueue(target: ReachabilityRef, queue: *mut c_void) -> u8;
    }

    unsafe extern "C" {
        fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> *mut c_void;
    }

    extern "C" fn changed(_target: ReachabilityRef, flags: u32, info: *mut c_void) {
        // SAFETY: `info` is the `OnlineWatcher` leaked in `watch`, alive for the process.
        let watcher = unsafe { &*(info as *const OnlineWatcher) };
        watcher.report(mac_reachability_online(flags));
    }

    /// Reachability of `0.0.0.0` with its callback on a private serial queue. The target, queue
    /// and watcher live for the rest of the process, as the window's listener does.
    pub(super) fn watch(watcher: Arc<OnlineWatcher>) -> bool {
        let address = SockaddrIn {
            sin_len: u8::try_from(std::mem::size_of::<SockaddrIn>()).unwrap_or(16),
            sin_family: AF_INET,
            sin_port: 0,
            sin_addr: 0,
            sin_zero: [0; 8],
        };
        // SAFETY: a valid `sockaddr_in` for 0.0.0.0; a null allocator is the default allocator.
        let target = unsafe { SCNetworkReachabilityCreateWithAddress(std::ptr::null(), &address) };
        if target.is_null() {
            return false;
        }
        let info = Arc::into_raw(watcher) as *mut c_void;
        // SAFETY: `info` points at the leaked watcher; the context is copied by the call.
        let mut context = ReachabilityContext {
            version: 0,
            info,
            retain: std::ptr::null(),
            release: std::ptr::null(),
            copy_description: std::ptr::null(),
        };
        // SAFETY: `target` is a live reachability ref and `changed` matches `SCNetworkReachabilityCallBack`.
        if unsafe { SCNetworkReachabilitySetCallback(target, Some(changed), &mut context) } == 0 {
            return false;
        }
        let label = c"aiden.online-signal";
        // SAFETY: a NUL-terminated label; a null attribute makes a serial queue.
        let queue = unsafe { dispatch_queue_create(label.as_ptr(), std::ptr::null()) };
        // SAFETY: `target` and `queue` are live; the queue is never released.
        if queue.is_null() || unsafe { SCNetworkReachabilitySetDispatchQueue(target, queue) } == 0 {
            return false;
        }
        // The first reading, so the next change is compared with it.
        let mut flags = 0u32;
        // SAFETY: `target` is live and `flags` is a valid out pointer.
        if unsafe { SCNetworkReachabilityGetFlags(target, &mut flags) } != 0 {
            // SAFETY: `info` is the leaked watcher.
            let watcher = unsafe { &*(info as *const OnlineWatcher) };
            watcher.report(mac_reachability_online(flags));
        }
        true
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use super::{LinuxLink, OnlineWatcher, linux_online};

    const POLL: Duration = Duration::from_secs(2);

    fn read_links(root: &Path) -> Vec<LinuxLink> {
        let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
        entries
            .flatten()
            .map(|entry| {
                let dir = entry.path();
                let read = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap_or_default();
                LinuxLink {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    operstate: read("operstate").trim().to_owned(),
                    carrier: read("carrier").trim() == "1",
                }
            })
            .collect()
    }

    pub(super) fn watch(watcher: Arc<OnlineWatcher>) -> bool {
        std::thread::Builder::new()
            .name("aiden-online-signal".to_owned())
            .spawn(move || {
                // A channel nobody sends on: `recv_timeout` is the wait between readings.
                let (_keep, wait) = std::sync::mpsc::channel::<()>();
                loop {
                    watcher.report(linux_online(&read_links(Path::new("/sys/class/net"))));
                    drop(wait.recv_timeout(POLL));
                }
            })
            .is_ok()
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod platform {
    use std::sync::Arc;

    use super::OnlineWatcher;

    /// `hostPlatformCapabilities`: the desktop ships on macOS and Linux only.
    pub(super) fn watch(_watcher: Arc<OnlineWatcher>) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_offline_reading_followed_by_an_online_one_is_the_online_event() {
        let mut transitions = OnlineTransitions::default();
        assert!(!transitions.observe(true), "the first reading is not an event");
        assert!(!transitions.observe(true), "staying online is not an event");
        assert!(!transitions.observe(false), "going offline is not the online event");
        assert!(!transitions.observe(false));
        assert!(transitions.observe(true), "back online after a drop");
        assert!(!transitions.observe(true));
    }

    #[test]
    fn mac_reachability_needs_reachable_without_a_required_connection() {
        assert!(mac_reachability_online(1 << 1));
        assert!(mac_reachability_online((1 << 1) | (1 << 18)), "a cellular (WWAN) route is online");
        assert!(!mac_reachability_online(0));
        assert!(!mac_reachability_online((1 << 1) | (1 << 2)), "a VPN that must connect first is offline");
    }

    #[test]
    fn linux_needs_a_non_loopback_link_that_is_up_with_a_carrier() {
        let link = |name: &str, operstate: &str, carrier: bool| LinuxLink {
            name: name.to_owned(),
            operstate: operstate.to_owned(),
            carrier,
        };
        assert!(!linux_online(&[link("lo", "unknown", true)]));
        assert!(!linux_online(&[link("lo", "up", true), link("eth0", "down", false)]));
        assert!(!linux_online(&[link("wlan0", "up", false)]));
        assert!(!linux_online(&[link("eth0", "dormant", true)]));
        assert!(linux_online(&[link("lo", "unknown", true), link("wlan0", "up", true)]));
        assert!(linux_online(&[link("usb0", "unknown", true)]), "no operstate: the carrier decides");
    }
}
