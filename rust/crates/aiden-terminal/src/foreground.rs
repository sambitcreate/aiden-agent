//! What a shell is doing right now, for the tab's label and for confirming a close
//! (`readForegroundState` and `TerminalService.foregroundCommand` in `main/services/terminal.ts`).

use std::io::ErrorKind;
use std::time::Duration;

/// How long a close check watches a shell that holds its own terminal before it decides. One
/// `ps` reading is an instant: a loop of builtins can be between steps, and a prompt being drawn
/// can look busy.
pub const FOREGROUND_CONFIRM_MS: u64 = 100;
/// Linux reports CPU time in clock ticks of 1/100 s (`USER_HZ`).
const PROC_STAT_TICK_MS: u64 = 10;

/// Who holds the shell's terminal and what the shell is doing (`ForegroundState`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForegroundState {
    /// The process group holding the shell's terminal.
    pub group: u32,
    /// The shell is on a CPU or in an uninterruptible (disk) wait, so it is not waiting at its
    /// prompt.
    pub running: bool,
    /// Live processes other than the shell in the shell's own process group, as a `$(...)`
    /// subshell and anything it started are, even once init adopts them.
    pub children: usize,
    /// The shell's accumulated CPU time in milliseconds, or `None` when unknown.
    pub cpu_ms: Option<u64>,
}

/// `ps` CPU time: `[[dd-]hh:]mm:ss[.cc]`. macOS counts hundredths; Linux whole seconds.
fn parse_cpu_time(value: &str) -> Option<u64> {
    let number = |text: &str| -> Option<u64> {
        (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse().ok()).flatten()
    };
    let (days, clock) = match value.split_once('-') {
        Some((days, clock)) => (number(days)?, clock),
        None => (0, value),
    };
    let parts: Vec<&str> = clock.split(':').collect();
    let (hours, minutes, seconds) = match parts.as_slice() {
        [hours, minutes, seconds] => (number(hours)?, number(minutes)?, *seconds),
        [minutes, seconds] if days == 0 => (0, number(minutes)?, *seconds),
        _ => return None,
    };
    let (whole, fraction) = match seconds.split_once('.') {
        Some((whole, fraction)) => (number(whole)?, Some(fraction)),
        None => (number(seconds)?, None),
    };
    let fraction_ms = match fraction {
        Some(digits) => {
            number(digits)?;
            let padded: String = digits.chars().chain("000".chars()).take(3).collect();
            number(&padded)?
        }
        None => 0,
    };
    Some((((days * 24 + hours) * 60 + minutes) * 60 + whole) * 1_000 + fraction_ms)
}

/// Reads `ps -A -o pid= -o pgid= -o tpgid= -o stat= -o time=` for one shell. Sandboxed kernels
/// such as gVisor report group 0, which reads as unknown.
pub fn parse_foreground_state(output: &str, shell_pid: u32) -> Option<ForegroundState> {
    let mut shell: Option<(i64, &str, &str)> = None;
    let mut children = 0;
    for line in output.lines() {
        let mut fields = line.split_whitespace();
        let (pid, pgid, tpgid) = (fields.next(), fields.next(), fields.next());
        let (stat, time) = (fields.next().unwrap_or(""), fields.next().unwrap_or(""));
        if pid.and_then(|v| v.parse::<u32>().ok()) == Some(shell_pid) {
            shell = Some((tpgid.and_then(|v| v.parse().ok()).unwrap_or(0), stat, time));
        } else if pgid.and_then(|v| v.parse::<u32>().ok()) == Some(shell_pid) && !is_zombie(stat, tpgid) {
            children += 1;
        }
    }
    let (group, stat, time) = shell?;
    let group = u32::try_from(group).ok().filter(|group| *group > 0)?;
    // R is on a CPU; U (macOS) and D (Linux) wait on a disk. An idle prompt sleeps (S or I).
    Some(ForegroundState { group, running: stat.starts_with(['R', 'U', 'D']), children, cpu_ms: parse_cpu_time(time) })
}

/// A row without a `tpgid` column carries its state one column earlier.
fn is_zombie(stat: &str, tpgid: Option<&str>) -> bool {
    stat.starts_with('Z') || tpgid.is_some_and(|value| value.starts_with('Z'))
}

/// A process's user plus system CPU time from Linux `/proc/<pid>/stat`, in milliseconds.
pub fn parse_proc_stat_cpu_ms(stat: &str) -> Option<u64> {
    // The name is in parentheses and may hold spaces or parentheses itself.
    let (_, rest) = stat.rsplit_once(')')?;
    // After the name: state, ppid, … with utime and stime at the 12th and 13th.
    let mut fields = rest.split_whitespace().skip(11);
    let user: u64 = fields.next()?.parse().ok()?;
    let system: u64 = fields.next()?.parse().ok()?;
    Some((user + system) * PROC_STAT_TICK_MS)
}

/// What [`read_foreground_state`] reads from the system (`ForegroundStateIo`).
pub trait ForegroundStateIo {
    /// Whether `ps` counts whole seconds here, so CPU time comes from `/proc`.
    fn is_linux(&self) -> bool;
    /// The `ps` table described at [`parse_foreground_state`], or `None` when `ps` failed.
    fn ps(&self) -> Option<String>;
    /// Linux `/proc/<pid>/stat`.
    fn proc_stat(&self, pid: u32) -> std::io::Result<String>;
}

/// The real system.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemForegroundIo;

impl ForegroundStateIo for SystemForegroundIo {
    fn is_linux(&self) -> bool {
        cfg!(target_os = "linux")
    }

    fn ps(&self) -> Option<String> {
        crate::pty::run_ps(&["pid=", "pgid=", "tpgid=", "stat=", "time="])
    }

    fn proc_stat(&self, pid: u32) -> std::io::Result<String> {
        std::fs::read(format!("/proc/{pid}/stat")).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// `ESRCH`: the process ended while its `/proc` file was read.
const ESRCH: i32 = 3;

/// The shell's foreground state, or `None` when it is unknown or the shell is gone.
pub fn read_foreground_state(shell_pid: u32, io: &dyn ForegroundStateIo) -> Option<ForegroundState> {
    let state = parse_foreground_state(&io.ps()?, shell_pid)?;
    if !io.is_linux() {
        return Some(state);
    }
    // Linux `ps` counts whole seconds, too coarse for the confirm wait.
    match io.proc_stat(shell_pid) {
        Ok(stat) => Some(ForegroundState { cpu_ms: parse_proc_stat_cpu_ms(&stat), ..state }),
        // The shell exited after `ps` ran, so that reading is stale.
        Err(error) if error.kind() == ErrorKind::NotFound || error.raw_os_error() == Some(ESRCH) => None,
        Err(_) => Some(ForegroundState { cpu_ms: None, ..state }),
    }
}

/// What a close check reads from one terminal.
pub trait CloseCheck {
    /// The foreground program's name, or `None` when it is the shell itself or unknown.
    fn foreground_name(&mut self) -> Option<String>;
    /// The shell's state now.
    fn state(&mut self) -> Option<ForegroundState>;
    /// Waits `duration`, or returns `false` as soon as the shell exits.
    fn wait(&mut self, duration: Duration) -> bool;
    /// Whether the terminal is still open.
    fn is_open(&self) -> bool;
}

/// A fresh reading for confirming a close: the program a close would stop, or `None` when nothing
/// would be lost. `None` too when the terminal ends meanwhile. `typed` is whether someone has
/// typed or pasted here; until then, whatever the shell does is its own startup.
pub fn program_a_close_would_stop(
    terminal: &mut dyn CloseCheck,
    shell_pid: u32,
    shell_name: &str,
    typed: bool,
) -> Option<String> {
    if let Some(name) = terminal.foreground_name() {
        return Some(name);
    }
    // A script run by the shell's own interpreter (`./deploy.sh` under bash) reads as the shell by
    // name, so its process group tells them apart: one reading is proof. A loop of builtins or
    // `$(...)` runs in the shell's own group, so only watching the shell for a moment shows it.
    let first = terminal.state()?;
    if !terminal.is_open() {
        return None;
    }
    if first.group != shell_pid {
        return Some(shell_name.to_owned());
    }
    if !typed || !terminal.wait(Duration::from_millis(FOREGROUND_CONFIRM_MS)) || !terminal.is_open() {
        return None;
    }
    let second = terminal.state()?;
    if !terminal.is_open() {
        return None;
    }
    let worked = first.cpu_ms.zip(second.cpu_ms).is_some_and(|(before, after)| after > before);
    let busy = second.group != shell_pid || second.running || second.children > 0 || worked;
    // A program may have taken the terminal during the wait.
    busy.then(|| terminal.foreground_name().unwrap_or_else(|| shell_name.to_owned()))
}

/// The tab's foreground program. Prompt themes run short commands in the foreground, so a program
/// must hold across two polls before the tab shows it; going back to the shell reports at once.
#[derive(Clone, Debug, Default)]
pub struct ForegroundTracker {
    shown: Option<String>,
    candidate: Option<String>,
}

impl ForegroundTracker {
    /// Takes one poll's reading. Returns whether the shown program changed.
    pub fn observe(&mut self, reading: Option<String>) -> bool {
        let settled = reading.is_none() || reading == self.candidate;
        self.candidate.clone_from(&reading);
        if !settled || reading == self.shown {
            return false;
        }
        self.shown = reading;
        true
    }

    pub fn shown(&self) -> Option<&str> {
        self.shown.as_deref()
    }

    /// The shell exited: nothing runs in the tab any more.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}
