//! port-of: main/shared/process-group.test.ts
//!
//! Which processes left in an MCP server's group are provably ours. The shell-command half of the
//! file is in `aiden-tools`' parity suite.

use std::collections::BTreeSet;
use std::io::{BufRead as _, BufReader};
use std::os::fd::AsRawFd as _;
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, Stdio};

use aiden_mcp::transport::{
    ObservedProcess, ProcessIncarnationSurvivor, SurvivorProof, capture_process_group_survivors,
    list_observed_processes, observe_pre_exit_members, parse_darwin_lsof_shared_pipe_pids, read_process_start_id,
    select_verified_process_group_survivors,
};
use pretty_assertions::assert_eq;
use rustix::process::{Pid, Signal, kill_process, test_kill_process};

fn row(pid: i32, ppid: i32, pgid: i32, uid: u32, zombie: bool, start: &str) -> ObservedProcess {
    ObservedProcess { pid, ppid, pgid, uid: Some(uid), zombie, start_id: Some(start.to_owned()) }
}

fn survivor(pid: i32, start: &str) -> ProcessIncarnationSurvivor {
    ProcessIncarnationSurvivor { pid, start_id: start.to_owned() }
}

fn runs(pid: i32) -> bool {
    test_kill_process(Pid::from_raw(pid).unwrap()).is_ok()
}

/// Ends the process when the test does.
struct Reaper(i32);

impl Drop for Reaper {
    fn drop(&mut self) {
        kill_process(Pid::from_raw(self.0).unwrap(), Signal::KILL).ok();
    }
}

fn spawn_group(script: &str) -> Child {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", script]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
    aiden_core::spawn_lock::spawn(&mut command).unwrap()
}

/// The pid the script prints on its first line. The stream stays open in `child`.
fn printed_pid(child: &mut Child) -> i32 {
    let mut line = String::new();
    BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    line.trim().parse().unwrap()
}

/// ts: selectVerifiedProcessGroupSurvivors fails closed for unproven leaderless groups even when startId >= leaderStartId
#[test]
fn select_fails_closed_for_unproven_leaderless_groups_even_when_start_id_is_not_older() {
    let processes = [row(900, 1, 800, 1000, false, "proc:200"), row(901, 900, 800, 1000, false, "proc:201")];
    let proof = SurvivorProof {
        pgid: 800,
        processes: &processes,
        leader_start_id: Some("proc:100"),
        parent_pid: Some(500),
        current_uid: Some(1000),
        ..SurvivorProof::default()
    };
    assert_eq!(select_verified_process_group_survivors(&proof), []);
    // The same PID with another start id is another process.
    let stale = [survivor(900, "proc:105")];
    assert_eq!(select_verified_process_group_survivors(&SurvivorProof { pre_exit_members: &stale, ..proof }), []);
}

/// ts: selectVerifiedProcessGroupSurvivors accepts pre-exit, pipe-verified, and unreaped-tree members and rejects reused leaders
#[test]
fn select_accepts_pre_exit_pipe_verified_and_unreaped_tree_members_and_rejects_reused_leaders() {
    let leaderless = [
        // Observed before the leader exited (now a zombie), with a live child in the group.
        row(910, 1, 810, 1000, true, "proc:110"),
        row(911, 910, 810, 1000, false, "proc:111"),
        // Holds our pipe, with a live child in the group and another user's child.
        row(920, 1, 810, 1000, false, "proc:120"),
        row(921, 920, 810, 1000, false, "proc:121"),
        row(922, 920, 810, 2000, false, "proc:122"),
        // In the group by number only.
        row(930, 1, 810, 1000, false, "proc:130"),
    ];
    let pre_exit = [survivor(910, "proc:110")];
    let pipes = BTreeSet::from([920]);
    let proof = SurvivorProof {
        pgid: 810,
        processes: &leaderless,
        leader_start_id: Some("proc:100"),
        parent_pid: Some(500),
        current_uid: Some(1000),
        pre_exit_members: &pre_exit,
        pipe_verified_pids: Some(&pipes),
    };
    assert_eq!(
        select_verified_process_group_survivors(&proof),
        [survivor(911, "proc:111"), survivor(920, "proc:120"), survivor(921, "proc:121")]
    );

    // Somebody else's leader already has our old id: nothing is ours, whatever the proof says.
    let reused: Vec<_> =
        std::iter::once(row(810, 777, 810, 1000, false, "proc:150")).chain(leaderless.iter().cloned()).collect();
    assert_eq!(select_verified_process_group_survivors(&SurvivorProof { processes: &reused, ..proof }), []);

    // Our own leader, not reaped yet: its live descendants are ours.
    let unreaped = [
        row(500, 400, 500, 1000, false, "proc:50"),
        row(820, 500, 820, 1000, true, "proc:100"),
        row(821, 820, 820, 1000, false, "proc:101"),
    ];
    let proof =
        SurvivorProof { pgid: 820, processes: &unreaped, pre_exit_members: &[], pipe_verified_pids: None, ..proof };
    assert_eq!(select_verified_process_group_survivors(&proof), [survivor(821, "proc:101")]);
}

/// ts: Darwin lsof parser verifies anonymous PIPE and unix socketpairs and rejects named or zero-address entries
#[test]
fn darwin_lsof_parser_verifies_anonymous_pipe_and_unix_socketpairs_and_rejects_named_or_zero_address_entries() {
    let output = [
        "p1000",
        "f25\ntPIPE\nd0x1111aaaa\nn->0x2222bbbb",
        "f27\ntunix\nd0x3333cccc\nn->0x4444dddd",
        // A named socket, an all-zero address and a descriptor that is not ours to use.
        "f29\ntunix\nd0x5555eeee\nn/var/run/syslog ->0x6666ffff",
        "f31\ntunix\nd0x0000000000000000\nn->0x7777aaaa",
        "f40\ntPIPE\nd0x8888bbbb\nn->0x9999cccc",
        "p2001\nf1\ntPIPE\nd0x2222bbbb\nn->0x1111aaaa",
        "p2002\nf2\ntunix\nd0x4444dddd\nn->0x3333cccc",
        "p2003\nf3\ntunix\nd0x6666ffff\nn/var/run/syslog ->0x5555eeee",
        "p2004\nf1\ntPIPE\nd0x9999cccc\nn->0x8888bbbb",
        // The right addresses on the wrong kind, and an unrelated pipe.
        "p2005\nf1\ntunix\nd0x2222bbbb\nn->0x1111aaaa",
        "p2006\nf1\ntPIPE\nd0xdeadbeef\nn->0xfeedface",
    ]
    .join("\n");
    let matched = parse_darwin_lsof_shared_pipe_pids(
        &output,
        1000,
        &BTreeSet::from([25, 27, 29, 31]),
        &BTreeSet::from([2001, 2002, 2003, 2004, 2005, 2006]),
    );
    assert_eq!(matched, BTreeSet::from([2001, 2002]));
}

/// ts: Darwin lsof parser accepts buffered anonymous pipes with cnt=N while rejecting named, zero, malformed, and unconnected endpoints
#[test]
fn darwin_lsof_parser_accepts_buffered_anonymous_pipes_while_rejecting_malformed_and_unconnected_endpoints() {
    let output = [
        "p1000",
        "f25\ntPIPE\nd0x1111aaaa\nn->0x2222bbbb, cnt=42",
        "f26\ntPIPE\nd0x1111cccc\nn->0x2222dddd (pipe)",
        "f27\ntPIPE\nd0x3333aaaa\nn->0x4444bbbb",
        "f28\ntPIPE\nd0x5555aaaa",
        "p3001\nf1\ntPIPE\nd0x2222bbbb\nn->0x1111aaaa",
        "p3002\nf2\ntPIPE\nd0x2222dddd\nn->0x1111cccc, cnt=128 (pipe)",
        // Everything below has the address descriptor 27 points at, and a bad name.
        "p3003\nf1\ntPIPE\nd0x4444bbbb\nn->/tmp/mcp.sock",
        "p3004\nf1\ntPIPE\nd0x4444bbbb\nn->0x00000000, cnt=5",
        "p3005\nf1\ntPIPE\nd0x4444bbbb\nn->0x3333aaaa, cnt=abc",
        "p3006\nf1\ntPIPE\nd0x4444bbbb\nn->0x3333aaaa, extra=1",
        "p3007\nf1\ntPIPE\nd0x4444bbbb\nn, cnt=42",
        "p3008\nf1\ntunix\nd0x4444bbbb\nn->(none)",
        // No peer on either end.
        "p3009\nf1\ntPIPE\nd0x5555aaaa",
    ]
    .join("\n");
    let matched =
        parse_darwin_lsof_shared_pipe_pids(&output, 1000, &BTreeSet::from([25, 26, 27, 28]), &(3001..=3009).collect());
    assert_eq!(matched, BTreeSet::from([3001, 3002]));
}

/// ts: captureProcessGroupSurvivors fails closed without proof and verifies pipe-inheriting survivors while rejecting unrelated leaderless groups
#[test]
fn capture_fails_closed_without_proof_and_verifies_pipe_inheriting_survivors_only() {
    // The job inherits our stdout and stderr pipes, then its wrapper exits.
    let mut owned = spawn_group("sleep 60 & echo $!; read -r go");
    let owned_group = owned.id() as i32;
    let owned_start = read_process_start_id(owned_group).expect("a start id");
    let owned_job = printed_pid(&mut owned);
    let _owned = Reaper(owned_job);
    // The same shape, sharing no pipe with us.
    let mut foreign = spawn_group("sleep 60 </dev/null >/dev/null 2>&1 & echo $!; read -r go");
    let foreign_group = foreign.id() as i32;
    let foreign_job = printed_pid(&mut foreign);
    let _foreign = Reaper(foreign_job);
    let fds = [owned.stdout.as_ref().unwrap().as_raw_fd(), owned.stderr.as_ref().unwrap().as_raw_fd()];
    // `wait` closes stdin, which is what lets each wrapper exit.
    owned.wait().unwrap();
    foreign.wait().unwrap();
    assert!(runs(owned_job) && runs(foreign_job), "both jobs must outlive their leaders");

    let start = Some(owned_start.as_str());
    assert_eq!(capture_process_group_survivors(owned_group, start, &[], &[]), []);
    assert_eq!(capture_process_group_survivors(foreign_group, start, &[], &[]), []);

    let captured = capture_process_group_survivors(owned_group, start, &[], &fds);
    assert_eq!(captured.iter().map(|survivor| survivor.pid).collect::<Vec<_>>(), [owned_job]);
    assert!(!captured[0].start_id.is_empty());
    assert_eq!(
        capture_process_group_survivors(foreign_group, start, &[], &fds),
        [],
        "a same-user group without our pipe is not ours"
    );
}

/// ts: observePreExitProcessGroupMembers proves a stdio-ignored descendant before leader exit
#[test]
fn observing_members_before_the_leader_exits_proves_a_descendant_with_no_shared_stdio() {
    let mut child = spawn_group("sleep 60 </dev/null >/dev/null 2>&1 & echo $!; read -r go");
    let group = child.id() as i32;
    let start = read_process_start_id(group).expect("a start id");
    let job = printed_pid(&mut child);
    let _job = Reaper(job);
    let observed = observe_pre_exit_members(group, &start);
    assert!(observed.iter().any(|member| member.pid == job && !member.start_id.is_empty()), "{observed:?}");

    child.wait().unwrap();
    assert!(runs(job));
    assert_eq!(capture_process_group_survivors(group, Some(&start), &[], &[]), []);
    let captured = capture_process_group_survivors(group, Some(&start), &observed, &[]);
    assert_eq!(captured.iter().map(|survivor| survivor.pid).collect::<Vec<_>>(), [job]);
}

/// Main #1119: a wrapper that already exited still proves its group until it is reaped.
#[test]
fn an_unreaped_leader_still_proves_a_descendant_with_no_shared_stdio() {
    let mut child = spawn_group("sleep 60 </dev/null >/dev/null 2>&1 & echo $!; read -r go");
    let group = child.id() as i32;
    let start = read_process_start_id(group).expect("a start id");
    let job = printed_pid(&mut child);
    let _job = Reaper(job);
    // The shell exits, and nothing waits for it yet.
    drop(child.stdin.take());
    let is_zombie = || {
        list_observed_processes().is_some_and(|all| all.iter().any(|process| process.pid == group && process.zombie))
    };
    while !is_zombie() {
        std::thread::yield_now();
    }
    let observed = observe_pre_exit_members(group, &start);
    assert_eq!(observed.iter().map(|member| member.pid).collect::<Vec<_>>(), [job]);
    assert_eq!(observe_pre_exit_members(group, "lstart:Thu Jan 1 00:00:00 1970"), []);
    child.wait().unwrap();
}
