//! What the system says about a terminal's processes: `ps`, `stty` and `kill`.

use std::path::Path;
use std::process::{Command, Stdio};

use aiden_core::Platform;
use aiden_core::spawn_lock::SpawnLocked as _;

/// Maximum length of a reported foreground command name (`MAX_COMMAND_NAME_CHARS`).
const MAX_COMMAND_NAME_CHARS: usize = 64;
/// How a session names its shell.
#[derive(Clone, Copy, Debug)]
pub(super) enum ShellRef {
    /// The child of this `script(1)`.
    Under(u32),
    /// The shell itself.
    Known(u32),
}

/// Pure `stty` resize arguments: BSD `-f` on macOS, GNU/util-linux `-F` on Linux.
pub fn stty_resize_args(platform: Platform, tty: &str, cols: u16, rows: u16) -> Vec<String> {
    let flag = if platform == Platform::MacOs { "-f" } else { "-F" };
    vec![flag.to_owned(), tty.to_owned(), "cols".to_owned(), cols.to_string(), "rows".to_owned(), rows.to_string()]
}

/// The terminal device of `root_pid`'s child (the shell `script(1)` started), as a `/dev` path.
pub(super) fn find_pty_device(root_pid: u32) -> Option<String> {
    let output = Command::new("ps")
        .args(["-A", "-o", "pid=", "-o", "ppid=", "-o", "tty="])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    parse_pty_device(&text, root_pid)
}

/// Parses `ps -A -o pid= -o ppid= -o tty=` for the device of `root_pid`'s child.
pub fn parse_pty_device(ps_output: &str, root_pid: u32) -> Option<String> {
    ps_output.lines().find_map(|line| {
        let mut it = line.split_whitespace();
        let _pid = it.next()?.parse::<u32>().ok()?;
        let ppid = it.next()?.parse::<u32>().ok()?;
        let tty = it.next()?;
        if ppid != root_pid || tty.starts_with('?') || tty == "-" {
            return None;
        }
        // Only names `ps` prints for terminals: never a path elsewhere.
        if !tty.chars().all(|c| c.is_ascii_alphanumeric() || c == '/') || tty.contains("..") {
            return None;
        }
        Some(format!("/dev/{tty}"))
    })
}

pub(super) fn command_base_name(value: &str) -> String {
    let trimmed = value.trim();
    let base = Path::new(trimmed).file_name().and_then(|s| s.to_str()).unwrap_or(trimmed);
    base.trim_start_matches('-').to_owned()
}

/// The foreground program's name, or `None` when that program is the shell itself (`foregroundCommandName`).
pub fn foreground_command_name(process_title: &str, shell: &str) -> Option<String> {
    let name = command_base_name(process_title);
    if name.is_empty() || name == command_base_name(shell) {
        return None;
    }
    Some(name.chars().take(MAX_COMMAND_NAME_CHARS).collect())
}

#[derive(Clone, Debug)]
struct PsRow {
    pid: u32,
    ppid: u32,
    pgid: u32,
    tpgid: i64,
    stat: String,
    comm: String,
}

fn parse_ps_rows(output: &str) -> Vec<PsRow> {
    let mut rows = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(pid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Some(ppid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Some(pgid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Some(tpgid) = parts.next().and_then(|s| s.parse::<i64>().ok()) else { continue };
        let Some(stat) = parts.next() else { continue };
        let comm = parts.collect::<Vec<_>>().join(" ");
        if comm.is_empty() {
            continue;
        }
        rows.push(PsRow { pid, ppid, pgid, tpgid, stat: stat.to_owned(), comm });
    }
    rows
}

/// Parses `ps -A -o pid= -o ppid= -o pgid= -o tpgid= -o stat= -o comm=` output to find the
/// foreground program running inside a `script(1)`-hosted shell rooted at `root_pid`.
/// With `include_same_group`, a busy child in the shell's own process group (a `$(...)` or a
/// builtin loop) counts too, as the close check's second reading does; the tab poll reads the
/// terminal's foreground group only.
pub fn parse_foreground_command_from_ps(
    ps_output: &str,
    root_pid: u32,
    shell: &str,
    include_same_group: bool,
) -> Option<String> {
    let rows = parse_ps_rows(ps_output);
    let shell_base = command_base_name(shell);

    // Find the interactive shell child of `script(1)` (or `root_pid` itself if direct).
    let shell_row = rows
        .iter()
        .find(|r| r.ppid == root_pid && !r.stat.starts_with('Z') && command_base_name(&r.comm) == shell_base)
        .or_else(|| rows.iter().find(|r| r.ppid == root_pid && !r.stat.starts_with('Z')))
        .or_else(|| rows.iter().find(|r| r.pid == root_pid && !r.stat.starts_with('Z')))?;
    foreground_command_of(&rows, shell_row, shell, include_same_group)
}

fn foreground_command_of(rows: &[PsRow], shell_row: &PsRow, shell: &str, include_same_group: bool) -> Option<String> {
    let shell_base = command_base_name(shell);

    // 1. If the shell's controlling terminal has a distinct foreground process group (`tpgid`),
    //    report the process leading or belonging to that group.
    if shell_row.tpgid > 0 {
        let fg_pgid = shell_row.tpgid as u32;
        if fg_pgid != shell_row.pgid {
            // The close check counts a script run by the shell's own interpreter (it reads as the
            // shell by name); the tab shows only a program with a name of its own.
            let fallback = include_same_group.then(|| shell_base.clone());
            if let Some(leader) = rows.iter().find(|r| r.pid == fg_pgid && !r.stat.starts_with('Z')) {
                return foreground_command_name(&leader.comm, shell).or(fallback);
            }
            if let Some(member) = rows.iter().find(|r| r.pgid == fg_pgid && !r.stat.starts_with('Z')) {
                return foreground_command_name(&member.comm, shell).or(fallback);
            }
            return fallback;
        }
    }

    // 2. Check for a live child process of the shell in the same process group (e.g. `$(...)` subshell).
    if !include_same_group {
        return None;
    }
    if let Some(child) =
        rows.iter().find(|r| r.ppid == shell_row.pid && r.pgid == shell_row.pgid && !r.stat.starts_with('Z'))
    {
        return foreground_command_name(&child.comm, shell).or(Some(shell_base));
    }

    None
}

/// The shell's foreground program now, or `None` when that is the shell itself.
pub(super) fn query_foreground_command(shell: ShellRef, shell_name: &str) -> Option<String> {
    let text = run_ps(&["pid=", "ppid=", "pgid=", "tpgid=", "stat=", "comm="])?;
    match shell {
        ShellRef::Under(root_pid) => parse_foreground_command_from_ps(&text, root_pid, shell_name, false),
        ShellRef::Known(pid) => {
            let rows = parse_ps_rows(&text);
            let shell_row = rows.iter().find(|row| row.pid == pid && !row.stat.starts_with('Z'))?;
            foreground_command_of(&rows, shell_row, shell_name, false)
        }
    }
}

/// `ps -A` with these columns, or `None` when it failed. Separate `-o` flags: a comma list with
/// `=` headers is not portable to BSD `ps`.
pub(crate) fn run_ps(columns: &[&str]) -> Option<String> {
    let output = Command::new("ps")
        .arg("-A")
        .args(columns.iter().flat_map(|column| ["-o", column]))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `(pid, ppid)` of every process.
fn process_parents() -> Vec<(u32, u32)> {
    let Some(text) = run_ps(&["pid=", "ppid="]) else { return Vec::new() };
    text.lines()
        .filter_map(|line| {
            let mut it = line.split_whitespace();
            Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
        })
        .collect()
}

/// The shell `script(1)` started: its only child.
pub(super) fn find_shell_pid(root_pid: u32) -> Option<u32> {
    process_parents().into_iter().find(|(_, ppid)| *ppid == root_pid).map(|(pid, _)| pid)
}

/// Every process under `root_pid`, parents first; never `root_pid` itself.
pub(super) fn descendants_of(root_pid: u32) -> Vec<i64> {
    let pairs = process_parents();
    let mut stack = vec![root_pid];
    let mut found: Vec<u32> = Vec::new();
    while let Some(parent) = stack.pop() {
        for &(pid, ppid) in &pairs {
            if ppid == parent && pid != root_pid && !found.contains(&pid) {
                found.push(pid);
                stack.push(pid);
            }
        }
    }
    found.into_iter().map(i64::from).collect()
}

/// Sends `SIGHUP` to what runs under `script(1)`, as its terminal going away does. `script`
/// itself ends when the shell does.
pub(super) fn hang_up(root_pid: u32) {
    signal_processes("-HUP", &descendants_of(root_pid));
}

/// Signals these pids (a negative one is a process group). A process may have exited meanwhile.
pub(super) fn signal_processes(signal: &str, pids: &[i64]) {
    if pids.is_empty() {
        return;
    }
    drop(
        Command::new("kill")
            .arg(signal)
            .arg("--")
            .args(pids.iter().map(i64::to_string))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status_locked(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_foreground_sleep_under_script_and_shell() {
        let ps = "\
 100 1 100 -1 S /usr/bin/script
 101 100 101 102 S /bin/zsh
 102 101 102 102 S+ /bin/sleep
";
        assert_eq!(parse_foreground_command_from_ps(ps, 100, "/bin/zsh", true).as_deref(), Some("sleep"));
    }

    #[test]
    fn idle_shell_reports_no_foreground_command() {
        let ps = "\
 100 1 100 -1 S /usr/bin/script
 101 100 101 101 S+ /bin/zsh
";
        assert_eq!(parse_foreground_command_from_ps(ps, 100, "/bin/zsh", true), None);
    }

    #[test]
    fn foreground_command_name_ignores_shell_itself() {
        assert_eq!(foreground_command_name("-zsh", "/bin/zsh"), None);
        assert_eq!(foreground_command_name("/usr/bin/sleep", "/bin/zsh").as_deref(), Some("sleep"));
    }

    /// rust-only: `ps` terminal names become `/dev` paths on macOS and Linux; detached rows are skipped.
    #[test]
    fn pty_device_is_read_from_the_shells_controlling_terminal() {
        let mac = " 100 1 ??\n 101 100 ttys012\n";
        assert_eq!(parse_pty_device(mac, 100).as_deref(), Some("/dev/ttys012"));
        let linux = " 100 1 ?\n 101 100 pts/3\n";
        assert_eq!(parse_pty_device(linux, 100).as_deref(), Some("/dev/pts/3"));
        assert_eq!(parse_pty_device(" 101 100 ??\n", 100), None);
        assert_eq!(parse_pty_device(" 101 100 ../etc\n", 100), None);
    }

    /// rust-only: the tab ignores a script run by the shell's interpreter; the close check counts it.
    #[test]
    fn shell_named_foreground_group_counts_only_for_close() {
        let ps = "\
 100 1 100 -1 S /usr/bin/script
 101 100 101 105 S /bin/bash
 105 101 105 105 S+ /bin/bash
";
        assert_eq!(parse_foreground_command_from_ps(ps, 100, "/bin/bash", false), None);
        assert_eq!(parse_foreground_command_from_ps(ps, 100, "/bin/bash", true).as_deref(), Some("bash"));
    }

    /// rust-only: a shell the PTY helper runs is known by its own pid, so its children are its jobs.
    #[test]
    fn a_shell_known_by_pid_is_not_mistaken_for_its_job() {
        let rows = parse_ps_rows(" 101 90 101 102 S /bin/zsh\n 102 101 102 102 S+ /bin/sleep\n");
        assert_eq!(foreground_command_of(&rows, &rows[0], "/bin/zsh", false).as_deref(), Some("sleep"));
        let idle = parse_ps_rows(" 101 90 101 101 S+ /bin/zsh\n 103 101 103 101 S /bin/sleep\n");
        assert_eq!(foreground_command_of(&idle, &idle[0], "/bin/zsh", false), None);
    }
}
