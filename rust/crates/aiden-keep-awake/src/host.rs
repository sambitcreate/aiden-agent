//! The host readings the desktop injects: seconds since the person last used the computer and
//! whether it runs on battery (`powerMonitor.getSystemIdleTime()` / `isOnBatteryPower()` in
//! Electron). Both are best effort; an unreadable value is `0` / AC, as Electron's are on a host
//! that cannot answer.

use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_core::run_bounded_command;

use crate::controller::IdleSeconds;

/// Whether the host runs on battery.
pub type OnBattery = Arc<dyn Fn() -> bool + Send + Sync>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The window asks for the idle time on its own thread, so a tool that does not answer counts as
/// no answer.
const ANSWER_WITHIN: Duration = Duration::from_secs(1);
const MAX_ANSWER_BYTES: u64 = 1024 * 1024;

fn command_stdout(program: &str, args: &[&str]) -> Option<String> {
    run_bounded_command(Command::new(program).args(args), ANSWER_WITHIN, MAX_ANSWER_BYTES).ok()
}

fn mac_idle_seconds() -> Option<i64> {
    // `ioreg -c IOHIDSystem -d 1` prints `"HIDIdleTime" = <nanoseconds>`.
    let output = command_stdout("/usr/sbin/ioreg", &["-c", "IOHIDSystem", "-d", "1"])
        .or_else(|| command_stdout("ioreg", &["-c", "IOHIDSystem", "-d", "1"]))?;
    let line = output.lines().find(|line| line.contains("HIDIdleTime"))?;
    let (_, value) = line.split_once('=')?;
    let nanos: i64 = value.trim().trim_end_matches(',').parse().ok()?;
    Some(nanos / 1_000_000_000)
}

fn linux_idle_seconds() -> Option<i64> {
    // The desktop's inhibit service (GNOME, KDE) answers over D-Bus; without `gdbus` this is 0,
    // the same best-effort posture Electron's Linux `getSystemIdleTime` has.
    let output = command_stdout(
        "gdbus",
        &[
            "call",
            "--session",
            "--dest",
            "org.freedesktop.ScreenSaver",
            "--object-path",
            "/ScreenSaver",
            "--method",
            "org.freedesktop.ScreenSaver.GetSessionIdleTime",
        ],
    )?;
    // `(uint32 120,)`
    let (_, value) = output.trim_end_matches(')').rsplit_once(' ')?;
    value.trim_end_matches(',').parse().ok()
}

fn read_idle_seconds() -> i64 {
    if cfg!(target_os = "macos") {
        mac_idle_seconds()
    } else if cfg!(target_os = "linux") {
        linux_idle_seconds()
    } else {
        None
    }
    .unwrap_or(0)
}

/// A source of idle seconds reading `now` from the app's clock. The reading is cached for a
/// second: the window syncs on every turn delta, and a shell call per delta would be waste.
pub fn system_idle_seconds(now: Arc<dyn Fn() -> i64 + Send + Sync>) -> IdleSeconds {
    let cache: Arc<Mutex<(i64, f64)>> = Arc::new(Mutex::new((i64::MIN, 0.0)));
    Arc::new(move || {
        let now = now();
        {
            let cached = lock(&cache);
            if now.saturating_sub(cached.0) < 1_000 {
                return cached.1;
            }
        }
        let seconds = read_idle_seconds() as f64;
        *lock(&cache) = (now, seconds);
        seconds
    })
}

/// How long a battery answer stands before it is read again.
const BATTERY_FRESH_MS: i64 = 10_000;

#[derive(Default)]
struct BatteryState {
    /// The last answer and when it was read.
    answer: Option<(i64, bool)>,
    reading: bool,
}

/// Whether the host runs on battery. A caller gets the last answer at once; the reading itself asks
/// a system tool, so it runs on its own thread and calls `changed` when the answer is new. Until the
/// first one, the host counts as on battery.
pub fn system_on_battery(now: Arc<dyn Fn() -> i64 + Send + Sync>, changed: Arc<dyn Fn() + Send + Sync>) -> OnBattery {
    on_battery_from(now, read_on_battery, changed)
}

fn on_battery_from(
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    read: impl Fn() -> bool + Clone + Send + Sync + 'static,
    changed: Arc<dyn Fn() + Send + Sync>,
) -> OnBattery {
    let state: Arc<Mutex<BatteryState>> = Arc::default();
    Arc::new(move || {
        let mut current = lock(&state);
        let fresh = current.answer.is_some_and(|(at, _)| (0..BATTERY_FRESH_MS).contains(&now().saturating_sub(at)));
        if !fresh && !current.reading {
            let (state, now, read, changed) =
                (Arc::clone(&state), Arc::clone(&now), read.clone(), Arc::clone(&changed));
            let reading = std::thread::Builder::new().name("aiden-power-source".to_owned()).spawn(move || {
                let answer = read();
                let previous = {
                    let mut current = lock(&state);
                    current.reading = false;
                    current.answer.replace((now(), answer))
                };
                if previous.map(|(_, answer)| answer) != Some(answer) {
                    changed();
                }
            });
            current.reading = reading.is_ok();
        }
        current.answer.is_none_or(|(_, on_battery)| on_battery)
    })
}

fn mac_on_battery() -> Option<bool> {
    let output =
        command_stdout("/usr/bin/pmset", &["-g", "batt"]).or_else(|| command_stdout("pmset", &["-g", "batt"]))?;
    if output.contains("Battery Power") {
        Some(true)
    } else if output.contains("AC Power") {
        Some(false)
    } else {
        None
    }
}

fn linux_on_battery() -> Option<bool> {
    let mut discharging = false;
    let mut online = false;
    let entries = std::fs::read_dir("/sys/class/power_supply").ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        let read = |name: &str| std::fs::read_to_string(path.join(name)).ok().map(|text| text.trim().to_owned());
        match read("type").as_deref() {
            Some("Battery") => {
                if read("status").as_deref() == Some("Discharging") {
                    discharging = true;
                }
            }
            Some("Mains" | "USB" | "AC") if read("online").as_deref() == Some("1") => {
                online = true;
            }
            _ => {}
        }
    }
    (discharging || online).then_some(discharging && !online)
}

fn read_on_battery() -> bool {
    if cfg!(target_os = "macos") {
        mac_on_battery()
    } else if cfg!(target_os = "linux") {
        linux_on_battery()
    } else {
        None
    }
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_battery_answer_is_read_off_the_callers_thread_and_kept_for_a_while() {
        let clock = Arc::new(AtomicI64::new(1_000));
        let battery = Arc::new(AtomicBool::new(false));
        let reads = Arc::new(AtomicUsize::new(0));
        let caller = std::thread::current().id();
        let (changed_tx, changed) = mpsc::channel();
        let on_battery = {
            let (clock, battery, reads) = (Arc::clone(&clock), Arc::clone(&battery), Arc::clone(&reads));
            let read = move || {
                assert_ne!(std::thread::current().id(), caller);
                reads.fetch_add(1, Ordering::SeqCst);
                battery.load(Ordering::SeqCst)
            };
            on_battery_from(
                Arc::new(move || clock.load(Ordering::SeqCst)),
                read,
                Arc::new(move || changed_tx.send(()).unwrap()),
            )
        };
        let wait = || changed.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(on_battery(), "unknown counts as on battery");
        wait();
        assert!(!on_battery());

        // Unplugged: the last answer stands until it is old, and the new one is announced.
        battery.store(true, Ordering::SeqCst);
        clock.fetch_add(BATTERY_FRESH_MS - 1, Ordering::SeqCst);
        assert!(!on_battery());
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        clock.fetch_add(1, Ordering::SeqCst);
        assert!(!on_battery(), "the caller never waits for the reading");
        wait();
        assert!(on_battery());
        assert_eq!(reads.load(Ordering::SeqCst), 2);
    }
}
