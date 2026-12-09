//! The host readings the desktop injects: seconds since the person last used the computer and
//! whether it runs on battery (`powerMonitor.getSystemIdleTime()` / `isOnBatteryPower()` in
//! Electron). Both are best effort; an unreadable value is `0` / AC, as Electron's are on a host
//! that cannot answer.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::controller::IdleSeconds;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn command_stdout(program: &str, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new(program).args(args).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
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

/// Whether the host runs on battery now.
pub fn system_on_battery() -> bool {
    if cfg!(target_os = "macos") {
        mac_on_battery()
    } else if cfg!(target_os = "linux") {
        linux_on_battery()
    } else {
        None
    }
    .unwrap_or(false)
}
