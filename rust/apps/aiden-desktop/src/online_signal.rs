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

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_github::follow_through::pull_request_follows::FollowNudgeKind;

use crate::app::{AppEvent, UiEvent, UiSender};

static OS_ONLINE: AtomicBool = AtomicBool::new(true);

/// Latest OS reachability reading from [`OnlineWatcher`] (zero network probes).
pub fn is_os_online() -> bool {
    OS_ONLINE.load(Ordering::SeqCst)
}

/// Update the cached OS online state (called by [`OnlineWatcher`] and deterministic tests).
pub fn set_os_online(online: bool) {
    OS_ONLINE.store(online, Ordering::SeqCst);
}

/// `powerMonitor.getSystemIdleState(..) === "locked"`, read from the window server's session; never
/// on Linux, whose desktops have no one place to ask.
pub(crate) fn is_screen_locked() -> bool {
    #[cfg(target_os = "macos")]
    return platform::screen_locked();
    #[cfg(not(target_os = "macos"))]
    false
}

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
        set_os_online(online);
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
    crate::scheduled_ext::handle_system_resume(app);
}

/// The computer woke up, its screen was unlocked, the window came to the front, or the network
/// interfaces changed. Paired computers are tried again while any is supervised
/// (`peer-host-manager-main.ts`, `if (current.supervising > 0)`), followed pull requests look again,
/// a check-back that came due meanwhile fires (`main/index.ts:4035-4042`), and schedules go on.
pub fn apply_peer_wake(app: &mut crate::app::App) {
    if app.peers.manager.supervising() > 0 {
        app.peers.manager.wake();
    }
    app.services.github.pr_follows.nudge_all(FollowNudgeKind::Ambient);
    app.services.github.rearm_check_backs();
    crate::scheduled_ext::handle_system_resume(app);
}

/// Interval between two looks for a wake-up, an unlock or a changed network
/// (`peer-host-manager-main.ts`: 15 s).
pub const PEER_WAKE_POLL_INTERVAL_MS: u64 = 15_000;
/// Minimum wall-vs-monotonic clock drift (or single-tick wall jump) that indicates the machine
/// slept and resumed.
pub const SLEEP_GAP_THRESHOLD_MS: i64 = 5_000;

/// One look at the computer by the wake watcher.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WakeReading {
    /// Wall-clock milliseconds.
    pub wall_ms: i64,
    /// Milliseconds of a clock that stands still while the computer sleeps.
    pub mono_ms: i64,
    /// The network interfaces, where the system lists them.
    pub fingerprint: Option<String>,
    /// The screen is locked.
    pub locked: bool,
}

/// Electron's `resume` and `unlock-screen` (`powerMonitor`) and a changed network, from readings
/// in a row (`main/services/peer-host-manager-main.ts`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PeerWakeMonitor {
    last: Option<WakeReading>,
}

impl PeerWakeMonitor {
    /// Records one reading; `true` when the computer slept, was unlocked or changed its network
    /// since the one before. The first reading is only what the next is compared with.
    pub fn observe(&mut self, reading: WakeReading) -> bool {
        let Some(last) = &mut self.last else {
            self.last = Some(reading);
            return false;
        };
        // During sleep wall time goes on while the monotonic clock stands still, or the reading
        // comes much later than it was due.
        let wall = reading.wall_ms.saturating_sub(last.wall_ms);
        let mono = reading.mono_ms.saturating_sub(last.mono_ms);
        let slept = wall - mono >= SLEEP_GAP_THRESHOLD_MS
            || wall >= (PEER_WAKE_POLL_INTERVAL_MS as i64) + SLEEP_GAP_THRESHOLD_MS;
        let unlocked = last.locked && !reading.locked;
        let fingerprint = reading.fingerprint.or_else(|| last.fingerprint.clone());
        let moved = last.fingerprint.is_some() && last.fingerprint != fingerprint;
        *last = WakeReading { fingerprint, ..reading };
        slept || unlocked || moved
    }
}

/// Turns the readings of the wake watcher into [`AppEvent::PeerWake`]; tests report their own.
pub struct PeerWakeWatcher {
    ui: UiSender,
    monitor: PeerWakeMonitor,
}

impl PeerWakeWatcher {
    /// A watcher that tells the window through `ui`.
    pub fn new(ui: UiSender) -> Self {
        Self { ui, monitor: PeerWakeMonitor::default() }
    }

    /// One reading; `false` once the window is gone.
    pub fn report(&mut self, reading: WakeReading) -> bool {
        !self.monitor.observe(reading) || self.ui.try_send(UiEvent::App(AppEvent::PeerWake))
    }
}

/// Starts watching the OS's online state, and for a wake-up, an unlock or a changed network,
/// for the window (the real binary only; tests report their own readings).
pub fn watch_os(ui: UiSender) -> bool {
    let wake_ui = ui.clone();
    start_peer_wake_watcher(wake_ui);
    let watcher = OnlineWatcher::new(ui);
    platform::watch(watcher)
}

fn current_wall_ms() -> i64 {
    aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())
}

fn read_network_fingerprint() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let mut entries: Vec<String> = std::fs::read_dir("/sys/class/net")
            .ok()?
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name == "lo" {
                    return None;
                }
                let state = std::fs::read_to_string(entry.path().join("operstate")).unwrap_or_default();
                let carrier = std::fs::read_to_string(entry.path().join("carrier")).unwrap_or_default();
                Some(format!("{name}:{}:{}", state.trim(), carrier.trim()))
            })
            .collect();
        entries.sort();
        Some(entries.join("|"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[allow(clippy::disallowed_methods, reason = "monotonic clock detects wall-clock sleep jumps on the OS watcher thread")]
fn start_peer_wake_watcher(ui: UiSender) {
    if let Err(err) = std::thread::Builder::new().name("aiden-peer-wake".to_owned()).spawn(move || {
        let start = std::time::Instant::now();
        let mut watcher = PeerWakeWatcher::new(ui);
        let interval = std::time::Duration::from_millis(PEER_WAKE_POLL_INTERVAL_MS);
        let (_keep, wait) = std::sync::mpsc::channel::<()>();
        let read = || WakeReading {
            wall_ms: current_wall_ms(),
            mono_ms: i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX),
            fingerprint: read_network_fingerprint(),
            locked: is_screen_locked(),
        };
        while watcher.report(read()) {
            if matches!(wait.recv_timeout(interval), Err(std::sync::mpsc::RecvTimeoutError::Disconnected)) {
                break;
            }
        }
    }) {
        eprintln!("aiden: peer wake watcher not started: {err}");
    }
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

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGSessionCopyCurrentDictionary() -> *const c_void;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(allocator: *const c_void, text: *const c_char, encoding: u32) -> *const c_void;
        fn CFDictionaryGetValue(dictionary: *const c_void, key: *const c_void) -> *const c_void;
        fn CFGetTypeID(value: *const c_void) -> usize;
        fn CFBooleanGetTypeID() -> usize;
        fn CFBooleanGetValue(value: *const c_void) -> u8;
        fn CFRelease(value: *const c_void);
    }

    /// The session dictionary's `CGSSessionScreenIsLocked`, which is absent while unlocked.
    pub(super) fn screen_locked() -> bool {
        const UTF8: u32 = 0x0800_0100;
        // SAFETY: no arguments; a null result means there is no window-server session.
        let session = unsafe { CGSessionCopyCurrentDictionary() };
        if session.is_null() {
            return false;
        }
        // SAFETY: a NUL-terminated key; a null allocator is the default allocator.
        let key = unsafe { CFStringCreateWithCString(std::ptr::null(), c"CGSSessionScreenIsLocked".as_ptr(), UTF8) };
        let mut locked = false;
        if !key.is_null() {
            // SAFETY: both references are live; the value is borrowed from `session` and read as a
            // boolean only when it is one. `key` was created here and is released once.
            unsafe {
                let value = CFDictionaryGetValue(session, key);
                locked =
                    !value.is_null() && CFGetTypeID(value) == CFBooleanGetTypeID() && CFBooleanGetValue(value) != 0;
                CFRelease(key);
            }
        }
        // SAFETY: a "copy" function's result, released once.
        unsafe { CFRelease(session) };
        locked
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
                    wait.recv_timeout(POLL).ok();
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

    #[test]
    fn a_wake_up_an_unlock_and_a_changed_network_are_told_apart_from_an_ordinary_reading() {
        let mut monitor = PeerWakeMonitor::default();
        let mut observe = |wall_ms: i64, mono_ms: i64, network: Option<&str>, locked: bool| {
            monitor.observe(WakeReading { wall_ms, mono_ms, fingerprint: network.map(str::to_owned), locked })
        };
        assert!(!observe(100_000, 0, Some("en0:up"), false), "the first reading");
        assert!(!observe(115_000, 15_000, Some("en0:up"), false), "nothing happened");
        assert!(observe(175_000, 30_000, Some("en0:up"), false), "slept: wall time jumped");
        assert!(observe(190_000, 45_000, Some("en0:up|utun0:up"), false), "another network");
        assert!(!observe(205_000, 60_000, None, false), "an unread network is not another one");
        assert!(!observe(220_000, 75_000, Some("en0:up|utun0:up"), true), "locking is not a wake-up");
        assert!(!observe(235_000, 90_000, Some("en0:up|utun0:up"), true), "still locked");
        assert!(observe(250_000, 105_000, Some("en0:up|utun0:up"), false), "unlocked without a sleep");
        assert!(!observe(265_000, 120_000, Some("en0:up|utun0:up"), false));
    }
}
