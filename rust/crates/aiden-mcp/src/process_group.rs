//! `main/shared/process-group.ts`: which processes belong to a stdio server's group, proven by
//! kernel start ids so a reused PID or PGID is never mistaken for one of ours.
//!
//! Every probe here blocks; callers on the async runtime use the blocking pool.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use crate::coalesce::Coalesced;

/// `ProcessIncarnationSurvivor`: a PID plus the kernel start identifier proving which process it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessIncarnationSurvivor {
    /// The process id.
    pub pid: i32,
    /// The kernel start id (`proc:<ticks>` on Linux, `lstart:<ps lstart>` on macOS).
    pub start_id: String,
}

/// Whether a signal can be delivered to any member of `pgid` (`processGroupExists`).
pub fn process_group_exists(pgid: i32) -> bool {
    if pgid <= 0 {
        return false;
    }
    match rustix::process::Pid::from_raw(pgid) {
        Some(pid) => rustix::process::test_kill_process_group(pid).is_ok(),
        None => false,
    }
}

/// The kernel-recorded start identifier for `pid`.
pub fn read_process_start_id(pid: i32) -> Option<String> {
    if pid <= 0 {
        return None;
    }
    #[cfg(target_os = "linux")]
    if let Some((_, start)) = linux_proc_stat(pid) {
        return Some(start);
    }
    let output = probe_output(
        std::process::Command::new("ps")
            .args(["-o", "lstart=", "-p", &pid.to_string()])
            .env("LC_ALL", "C")
            .env("TZ", "UTC"),
    )?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() { None } else { Some(format!("lstart:{text}")) }
}

/// The process group and `proc:<start ticks>` id in `/proc/<pid>/stat` (`readLinuxProcStat`).
#[cfg(target_os = "linux")]
fn linux_proc_stat(pid: i32) -> Option<(i32, String)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut fields = stat.get(stat.rfind(')')? + 2..)?.split_whitespace();
    let pgid = fields.nth(2)?.parse::<i32>().ok().filter(|pgid| *pgid > 0)?;
    let start = fields.nth(16)?.parse::<u64>().ok()?;
    Some((pgid, format!("proc:{start}")))
}

/// One `ps -A` for every group being checked at the same moment (main #1119).
fn shared_observed_processes() -> Option<Vec<ObservedProcess>> {
    static SCAN: Coalesced<Option<Arc<Vec<ObservedProcess>>>> = Coalesced::new();
    SCAN.run(|| list_observed_processes().map(Arc::new)).map(Arc::unwrap_or_clone)
}

/// A process scan with the members of `pgid` carrying the same exact start ids as
/// [`read_process_start_id`] (`exactStartIdForPgids`). On Linux `ps` only knows the second a
/// process started, which never equals the boot-tick id recorded for the leader.
pub(crate) fn exact_start_ids(processes: Vec<ObservedProcess>, pgid: i32) -> Vec<ObservedProcess> {
    #[cfg(target_os = "linux")]
    let processes = processes
        .into_iter()
        .map(|mut process| {
            if process.pgid == pgid {
                // A `/proc` row in another group means the `ps` row is stale (the PID was reused).
                process.start_id =
                    linux_proc_stat(process.pid).filter(|(group, _)| *group == pgid).map(|(_, start)| start);
            }
            process
        })
        .collect();
    #[cfg(not(target_os = "linux"))]
    let _ = pgid;
    processes
}

/// The shared scan, exact for `pgid`.
pub(crate) fn observed_group(pgid: i32) -> Option<Vec<ObservedProcess>> {
    Some(exact_start_ids(shared_observed_processes()?, pgid))
}

/// One `ps` row (`ObservedProcessEntry`).
#[derive(Debug, Clone)]
pub struct ObservedProcess {
    /// PID.
    pub pid: i32,
    /// Parent PID.
    pub ppid: i32,
    /// Process-group id.
    pub pgid: i32,
    /// Owner uid, when `ps` reports one.
    pub uid: Option<u32>,
    /// Zombie state.
    pub zombie: bool,
    /// Kernel start id.
    pub start_id: Option<String>,
}

/// How long one `ps`/`lsof` probe may run (`process-group.ts`: `spawnSync(.., { timeout: 2_000 })`).
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(2_000);

/// Runs a process-group probe like `spawnSync` with `timeout: 2_000`: spawned under the spawn
/// lock, stdout read to the end, and killed once [`PROBE_TIMEOUT`] passes, which counts as no
/// answer. A `ps` slowed by a busy machine must not hold the first stdio message (and with it
/// the MCP handshake) past the connect deadline.
pub fn probe_output(command: &mut std::process::Command) -> Option<std::process::Output> {
    probe_output_within(command, PROBE_TIMEOUT)
}

fn probe_output_within(command: &mut std::process::Command, timeout: Duration) -> Option<std::process::Output> {
    use std::io::Read as _;
    command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    let mut child = aiden_core::spawn_lock::spawn(command).ok()?;
    let mut stdout = child.stdout.take()?;
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = stdout.read_to_end(&mut bytes).map(|_| bytes);
        sender.send(read).ok();
    });
    match receiver.recv_timeout(timeout) {
        Ok(Ok(stdout)) => {
            let status = child.wait().ok()?;
            Some(std::process::Output { status, stdout, stderr: Vec::new() })
        }
        _ => {
            child.kill().ok();
            child.wait().ok();
            None
        }
    }
}

/// `listObservedProcesses`: live and zombie POSIX processes with start identifiers.
pub fn list_observed_processes() -> Option<Vec<ObservedProcess>> {
    let output = probe_output(
        std::process::Command::new("ps")
            .args(["-A", "-o", "pid=,ppid=,pgid=,uid=,stat=,lstart="])
            .env("LC_ALL", "C")
            .env("TZ", "UTC"),
    )?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut processes = Vec::new();
    for line in text.lines() {
        let mut columns = line.split_whitespace();
        let (Some(pid), Some(ppid), Some(pgid)) = (
            columns.next().and_then(|value| value.parse::<i32>().ok()),
            columns.next().and_then(|value| value.parse::<i32>().ok()),
            columns.next().and_then(|value| value.parse::<i32>().ok()),
        ) else {
            continue;
        };
        let uid = columns.next().and_then(|value| value.parse::<u32>().ok());
        let Some(stat) = columns.next() else { continue };
        let lstart = columns.collect::<Vec<_>>().join(" ");
        processes.push(ObservedProcess {
            pid,
            ppid,
            pgid,
            uid,
            zombie: stat.starts_with('Z'),
            start_id: (!lstart.is_empty()).then(|| format!("lstart:{lstart}")),
        });
    }
    Some(processes)
}

/// `ps lstart` counts whole seconds, and the two probes may straddle one (`LSTART_TOLERANCE_MS`).
const LSTART_TOLERANCE_SECONDS: i64 = 2;

/// `startIdNotOlderThan`: whether `candidate` started no earlier than `leader`. Ids that cannot be
/// compared do not rule a process out; they are no proof of membership either.
fn start_id_not_older_than(candidate: Option<&str>, leader: Option<&str>) -> bool {
    let (Some(candidate), Some(leader)) = (candidate, leader) else { return true };
    if let (Some(candidate), Some(leader)) = (candidate.strip_prefix("proc:"), leader.strip_prefix("proc:")) {
        return match (candidate.parse::<u64>(), leader.parse::<u64>()) {
            (Ok(candidate), Ok(leader)) => candidate >= leader,
            _ => true,
        };
    }
    let seconds = |id: &str| id.strip_prefix("lstart:").and_then(lstart_seconds);
    match (seconds(candidate), seconds(leader)) {
        (Some(candidate), Some(leader)) => candidate >= leader - LSTART_TOLERANCE_SECONDS,
        _ => true,
    }
}

/// Seconds since the epoch of a UTC `ps lstart` (`Sat Dec 19 06:58:53 2026`).
fn lstart_seconds(text: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let mut fields = text.split_whitespace().skip(1);
    let month = fields.next()?;
    let month = MONTHS.iter().position(|name| *name == month)? as i64 + 1;
    let day = fields.next()?.parse::<i64>().ok()?;
    let mut time = fields.next()?.split(':').map(|part| part.parse::<i64>().ok());
    let (hour, minute, second) = (time.next()??, time.next()??, time.next()??);
    let year = fields.next()?.parse::<i64>().ok()?;
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = era * 146_097 + year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year - 719_468;
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// `observePreExitProcessGroupMembers`: non-zombie same-UID members while our verified leader is
/// still there. A zombie leader counts: until it is reaped its PID, and so the group, is ours.
///
/// Never shares or waits for another scan: the leader may be reaped in the meantime.
pub fn observe_pre_exit_members(pgid: i32, leader_start_id: &str) -> Vec<ProcessIncarnationSurvivor> {
    let Some(processes) = list_observed_processes() else { return Vec::new() };
    let processes = exact_start_ids(processes, pgid);
    let Some(leader) = processes.iter().find(|process| process.pid == pgid) else {
        return Vec::new();
    };
    if leader.pgid != pgid || leader.ppid != std::process::id() as i32 {
        return Vec::new();
    }
    if leader.start_id.as_deref() != Some(leader_start_id) {
        return Vec::new();
    }
    let uid = current_uid();
    processes
        .iter()
        .filter(|process| {
            process.pgid == pgid
                && process.pid != pgid
                && !process.zombie
                && (uid.is_none() || process.uid == uid)
                && process.start_id.is_some()
                && start_id_not_older_than(process.start_id.as_deref(), Some(leader_start_id))
        })
        .filter_map(|process| {
            process.start_id.clone().map(|start_id| ProcessIncarnationSurvivor { pid: process.pid, start_id })
        })
        .collect()
}

/// What [`select_verified_process_group_survivors`] judges (`VerifyProcessGroupSurvivorsInput`).
#[derive(Debug, Clone, Copy, Default)]
pub struct SurvivorProof<'a> {
    /// The group.
    pub pgid: i32,
    /// One process snapshot.
    pub processes: &'a [ObservedProcess],
    /// The start id recorded for our leader.
    pub leader_start_id: Option<&'a str>,
    /// The process that spawned the leader.
    pub parent_pid: Option<i32>,
    /// Our user; other users' processes are never ours.
    pub current_uid: Option<u32>,
    /// Members observed while the verified leader was still live.
    pub pre_exit_members: &'a [ProcessIncarnationSurvivor],
    /// Processes proven to hold our transport's own stdio pipe.
    pub pipe_verified_pids: Option<&'a BTreeSet<i32>>,
}

/// `selectVerifiedProcessGroupSurvivors`: the live members of the group proven to belong to this
/// incarnation, directly or through an ancestor in the group. A group whose leader id now
/// belongs to somebody else yields nothing, and neither does a member that is only "newer".
pub fn select_verified_process_group_survivors(proof: &SurvivorProof<'_>) -> Vec<ProcessIncarnationSurvivor> {
    let SurvivorProof { pgid, processes, leader_start_id, parent_pid, current_uid, .. } = *proof;
    if pgid <= 0 {
        return Vec::new();
    }
    if let Some(leader) = processes.iter().find(|process| process.pid == pgid) {
        let own_unreaped = parent_pid == Some(leader.ppid)
            && leader_start_id.is_some()
            && leader.start_id.as_deref() == leader_start_id;
        if !own_unreaped {
            return Vec::new();
        }
    }
    // Zombies stay in: one observed before the leader exited still vouches for its children.
    let members: Vec<(&ObservedProcess, &str)> = processes
        .iter()
        .filter(|process| process.pgid == pgid && process.pid != pgid)
        .filter(|process| current_uid.is_none() || process.uid == current_uid)
        .filter_map(|process| process.start_id.as_deref().map(|start_id| (process, start_id)))
        .filter(|(_, start_id)| start_id_not_older_than(Some(start_id), leader_start_id))
        .collect();
    let by_pid: BTreeMap<i32, &ObservedProcess> = processes.iter().map(|process| (process.pid, process)).collect();
    let verified_roots: BTreeSet<i32> = members
        .iter()
        .filter(|(process, start_id)| {
            proof.pre_exit_members.iter().any(|entry| entry.pid == process.pid && entry.start_id == *start_id)
                || (!process.zombie && proof.pipe_verified_pids.is_some_and(|pids| pids.contains(&process.pid)))
                || parent_pid.is_some_and(|parent| is_descendant_of(process, parent, &by_pid))
        })
        .map(|(process, _)| process.pid)
        .collect();
    if verified_roots.is_empty() {
        return Vec::new();
    }
    let group: BTreeMap<i32, &ObservedProcess> = members.iter().map(|(process, _)| (process.pid, *process)).collect();
    members
        .iter()
        .filter(|(process, _)| !process.zombie && is_descendant_in_group(process, &verified_roots, &group))
        .map(|(process, start_id)| ProcessIncarnationSurvivor { pid: process.pid, start_id: (*start_id).to_owned() })
        .collect()
}

/// `captureProcessGroupSurvivors`: survivors proven to belong to this incarnation.
pub fn capture_process_group_survivors(
    pgid: i32,
    leader_start_id: Option<&str>,
    pre_exit_members: &[ProcessIncarnationSurvivor],
    transport_fds: &[i32],
) -> Vec<ProcessIncarnationSurvivor> {
    if pgid <= 0 || !process_group_exists(pgid) {
        return Vec::new();
    }
    let Some(processes) = observed_group(pgid) else { return Vec::new() };
    let uid = current_uid();
    let proof = SurvivorProof {
        pgid,
        processes: &processes,
        leader_start_id,
        parent_pid: Some(std::process::id() as i32),
        current_uid: uid,
        pre_exit_members,
        pipe_verified_pids: None,
    };
    let verified = select_verified_process_group_survivors(&proof);
    if transport_fds.is_empty() {
        return verified;
    }
    // Pipes are inspected only for members nothing else has proven yet.
    let unverified: Vec<&ObservedProcess> = processes
        .iter()
        .filter(|process| {
            process.pgid == pgid
                && process.pid != pgid
                && !process.zombie
                && (uid.is_none() || process.uid == uid)
                && process.start_id.is_some()
                && start_id_not_older_than(process.start_id.as_deref(), leader_start_id)
                && !verified.iter().any(|survivor| survivor.pid == process.pid)
        })
        .collect();
    if unverified.is_empty() {
        return verified;
    }
    let pipe_verified = find_transport_pipe_verified_pids(&unverified, transport_fds);
    select_verified_process_group_survivors(&SurvivorProof { pipe_verified_pids: Some(&pipe_verified), ..proof })
}

pub(crate) fn current_uid() -> Option<u32> {
    #[cfg(unix)]
    {
        Some(rustix::process::getuid().as_raw())
    }
    #[cfg(not(unix))]
    {
        None
    }
}

pub(crate) fn is_descendant_of(
    process: &ObservedProcess,
    ancestor_pid: i32,
    by_pid: &BTreeMap<i32, &ObservedProcess>,
) -> bool {
    if process.pid == ancestor_pid {
        return false;
    }
    let mut visited = BTreeSet::new();
    visited.insert(process.pid);
    let mut parent = process.ppid;
    while parent > 0 {
        if parent == ancestor_pid {
            return true;
        }
        if !visited.insert(parent) {
            return false;
        }
        let Some(entry) = by_pid.get(&parent) else { return false };
        parent = entry.ppid;
    }
    false
}

/// Whether `member` is a verified root or descends from one through `group` only.
pub(crate) fn is_descendant_in_group(
    member: &ObservedProcess,
    roots: &BTreeSet<i32>,
    group: &BTreeMap<i32, &ObservedProcess>,
) -> bool {
    if roots.contains(&member.pid) {
        return true;
    }
    let mut visited = BTreeSet::new();
    visited.insert(member.pid);
    let mut parent = member.ppid;
    while parent > 0 {
        if roots.contains(&parent) {
            return true;
        }
        if !visited.insert(parent) {
            return false;
        }
        let Some(entry) = group.get(&parent) else { return false };
        parent = entry.ppid;
    }
    false
}

/// `processGroupStillRuns`: whether anything non-zombie is in the group.
pub fn process_group_still_runs(pgid: i32) -> bool {
    if !process_group_exists(pgid) {
        return false;
    }
    let output = probe_output(std::process::Command::new("ps").args(["-A", "-o", "pgid=,stat="]).env("LC_ALL", "C"));
    match output {
        Some(output) if output.status.success() => String::from_utf8_lossy(&output.stdout).lines().any(|line| {
            let mut columns = line.split_whitespace();
            let group = columns.next().and_then(|value| value.parse::<i32>().ok());
            let stat = columns.next().unwrap_or_default();
            group == Some(pgid) && !stat.is_empty() && !stat.starts_with('Z')
        }),
        _ => true,
    }
}

/// PIDs proven to hold the other end of one of our transport pipes: `lsof` on macOS, `/proc` on
/// Linux (our stdio is always a pipe there, so no socketpair lookup is needed).
fn find_transport_pipe_verified_pids(candidates: &[&ObservedProcess], transport_fds: &[i32]) -> BTreeSet<i32> {
    #[cfg(target_os = "macos")]
    {
        let self_pid = std::process::id() as i32;
        let pids = std::iter::once(self_pid.to_string())
            .chain(candidates.iter().map(|process| process.pid.to_string()))
            .collect::<Vec<_>>()
            .join(",");
        let output = probe_output(std::process::Command::new("lsof").args(["-nP", "-p", &pids, "-F", "pftdDn"]));
        let Some(output) = output else { return BTreeSet::new() };
        let text = String::from_utf8_lossy(&output.stdout);
        let candidate_pids = candidates.iter().map(|process| process.pid).collect();
        let matched = parse_darwin_lsof_shared_pipe_pids(
            &text,
            self_pid,
            &transport_fds.iter().copied().collect(),
            &candidate_pids,
        );
        // The PID may have been reused while `lsof` ran.
        candidates
            .iter()
            .filter(|process| matched.contains(&process.pid) && read_process_start_id(process.pid) == process.start_id)
            .map(|process| process.pid)
            .collect()
    }
    #[cfg(target_os = "linux")]
    {
        let link = |path: String| std::fs::read_link(path).ok().and_then(|target| target.to_str().map(str::to_owned));
        let ours: BTreeSet<String> = transport_fds
            .iter()
            .filter_map(|fd| link(format!("/proc/self/fd/{fd}")))
            .filter(|target| target.starts_with("pipe:["))
            .collect();
        candidates
            .iter()
            .filter(|process| {
                let Ok(entries) = std::fs::read_dir(format!("/proc/{}/fd", process.pid)) else { return false };
                let holds_ours = entries
                    .flatten()
                    .any(|entry| link(entry.path().display().to_string()).is_some_and(|target| ours.contains(&target)));
                // The PID may have been reused while its descriptors were read.
                holds_ours && linux_proc_stat(process.pid).map(|(_, start)| start) == process.start_id
            })
            .map(|process| process.pid)
            .collect()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (candidates, transport_fds);
        BTreeSet::new()
    }
}

/// One descriptor in `lsof -F pftdDn` output.
#[derive(Debug, Default)]
struct LsofDescriptor {
    fd: Option<i32>,
    kind: Option<String>,
    dev_char: Option<String>,
    dev_num: Option<String>,
    peer: Option<String>,
    named: bool,
}

/// `parseDarwinLsofSharedPipePids`: the candidates that hold the peer of an anonymous `PIPE` or
/// `unix` socketpair `self_pid` holds on one of `transport_fds`. Named sockets, all-zero
/// addresses, malformed suffixes and unconnected endpoints prove nothing.
pub fn parse_darwin_lsof_shared_pipe_pids(
    text: &str,
    self_pid: i32,
    transport_fds: &BTreeSet<i32>,
    candidate_pids: &BTreeSet<i32>,
) -> BTreeSet<i32> {
    struct Endpoint {
        pid: i32,
        kind: String,
        local: String,
        peer: Option<String>,
    }
    let mut ours: Vec<Endpoint> = Vec::new();
    let mut theirs: Vec<Endpoint> = Vec::new();
    let mut file = |pid: Option<i32>, descriptor: LsofDescriptor| {
        let LsofDescriptor { fd: Some(fd), kind: Some(kind), dev_char, dev_num, peer, named: false } = descriptor
        else {
            return;
        };
        let (Some(pid), Some(local)) = (pid, dev_char.or(dev_num)) else { return };
        let endpoint = Endpoint { pid, kind, local, peer };
        if pid == self_pid && transport_fds.contains(&fd) {
            ours.push(endpoint);
        } else if candidate_pids.contains(&pid) {
            theirs.push(endpoint);
        }
    };
    let mut pid: Option<i32> = None;
    let mut current = LsofDescriptor::default();
    for line in text.lines() {
        let mut chars = line.chars();
        let Some(tag) = chars.next() else { continue };
        let value = chars.as_str();
        match tag {
            'p' => {
                file(pid, std::mem::take(&mut current));
                pid = value.parse::<i32>().ok().filter(|value| *value > 0);
            }
            'f' => {
                file(pid, std::mem::take(&mut current));
                let digits = value.strip_suffix(['r', 'w', 'u']).unwrap_or(value);
                current.fd = digits.parse::<i32>().ok();
            }
            't' => current.kind = (value == "PIPE" || value == "unix").then(|| value.to_owned()),
            'd' => current.dev_char = kernel_hex(value),
            'D' => current.dev_num = kernel_hex(value),
            'n' if !value.trim().is_empty() => match lsof_peer_address(value.trim()) {
                Some(address) => current.peer = Some(address),
                None => current.named = true,
            },
            _ => {}
        }
    }
    file(pid, current);
    theirs
        .iter()
        .filter(|candidate| {
            ours.iter().any(|own| {
                own.kind == candidate.kind
                    && (own.peer.is_some() || candidate.peer.is_some())
                    && own.peer.as_ref().is_none_or(|peer| *peer == candidate.local)
                    && candidate.peer.as_ref().is_none_or(|peer| *peer == own.local)
            })
        })
        .map(|candidate| candidate.pid)
        .collect()
}

/// The peer in an anonymous endpoint's name: `->0x<hex>`, then `, cnt=<bytes>` when the pipe holds
/// unread bytes, then a parenthesised note.
fn lsof_peer_address(name: &str) -> Option<String> {
    let rest = name.strip_prefix("->")?;
    let end = rest.find(|ch: char| ch == ',' || ch.is_whitespace()).unwrap_or(rest.len());
    let (address, mut suffix) = rest.split_at(end);
    if let Some(count) = suffix.strip_prefix(',') {
        let count = count.trim_start().strip_prefix("cnt=")?;
        let digits = count.find(|ch: char| !ch.is_ascii_digit()).unwrap_or(count.len());
        if digits == 0 {
            return None;
        }
        suffix = &count[digits..];
    }
    let note = suffix.trim_start();
    let noted = note.len() < suffix.len()
        && note.strip_prefix('(').and_then(|note| note.strip_suffix(')')).is_some_and(|note| !note.contains(')'));
    if !suffix.is_empty() && !noted {
        return None;
    }
    kernel_hex(address)
}

fn kernel_hex(value: &str) -> Option<String> {
    let trimmed = value.trim().to_ascii_lowercase();
    let digits = trimmed.strip_prefix("0x")?;
    if !digits.chars().all(|ch| ch.is_ascii_hexdigit()) || digits.chars().all(|ch| ch == '0') {
        return None;
    }
    Some(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_probe_that_outlives_its_timeout_is_killed_and_gives_no_answer() {
        use aiden_core::Clock as _;
        let clock = aiden_core::SystemClock::new();
        let started = clock.monotonic();
        let output = probe_output_within(std::process::Command::new("sleep").arg("30"), Duration::from_millis(200));
        assert!(output.is_none(), "a timed-out probe must count as no answer");
        let elapsed = clock.monotonic() - started;
        assert!(elapsed < Duration::from_secs(10), "the probe was not killed at its bound: {elapsed:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_probe_within_its_timeout_returns_its_output() {
        let output = probe_output(std::process::Command::new("echo").arg("lstart")).expect("echo answers");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "lstart");
    }

    #[test]
    fn a_process_older_than_the_leader_is_ruled_out_to_the_second_ps_reports() {
        let leader = Some("lstart:Sat Dec 19 06:58:53 2026");
        assert_eq!(lstart_seconds("Thu Jan 1 00:00:00 1970"), Some(0));
        assert_eq!(lstart_seconds("Sat Dec 19 06:58:53 2026"), Some(1_797_663_533));
        assert!(start_id_not_older_than(Some("lstart:Sat Dec 19 06:58:51 2026"), leader));
        assert!(!start_id_not_older_than(Some("lstart:Sat Dec 19 06:58:50 2026"), leader));
        assert!(!start_id_not_older_than(Some("proc:99"), Some("proc:100")));
    }
}
