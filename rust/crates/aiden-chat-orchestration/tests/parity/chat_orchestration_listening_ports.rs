//! port-of: main/services/follow-through/listening-ports.test.ts

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use aiden_chat_orchestration::listening_ports::{
    EnvironmentMarks, ExecLimits, ExecResult, FsError, JobSockets, MAX_DESIGN_JOB_FDS, PidSocket, ProcessFolders,
    ProcessRow, SocketAddress, SocketReaderDeps, SocketsByProcess, default_listening_ports, is_loopback_address,
    job_process_tree, listening_sockets_by_process, parse_lsof_cwd, parse_lsof_listening, parse_lsof_listening_sockets,
    parse_proc_net_tcp, parse_proc_net_tcp_sockets, port_holders, ports_of_processes, process_environment_marks,
    process_folders, process_names, process_subtree, process_table, read_job_sockets,
};

const TCP_HEADER: &str =
    "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode";

fn tcp_row(local: &str, inode: &str, state: &str) -> String {
    format!(
        "   0: {local} 00000000:0000 {state} 00000000:00000000 00:00000000 00000000  1000        0 {inode} 1 0000000000000000 100 0 0 10 0"
    )
}

type ExecFn = Box<dyn Fn(&str, &[String], ExecLimits) -> ExecResult + Send + Sync>;
type ReadFileFn = Box<dyn Fn(&str) -> Result<String, FsError> + Send + Sync>;
type ReadDirFn = Box<dyn Fn(&str) -> Result<Vec<String>, FsError> + Send + Sync>;
type ReadLinkFn = Box<dyn Fn(&str) -> Result<String, FsError> + Send + Sync>;
type ExistsFn = Box<dyn Fn(u32) -> bool + Send + Sync>;

struct FakeDeps {
    platform: String,
    self_pid: u32,
    exec: ExecFn,
    read_file: ReadFileFn,
    read_dir: ReadDirFn,
    read_link: ReadLinkFn,
    exists: ExistsFn,
}

impl FakeDeps {
    fn darwin() -> Self {
        Self {
            platform: "darwin".to_owned(),
            self_pid: 900,
            exec: Box::new(|_, _, _| ExecResult::Ok { stdout: String::new(), stderr: String::new(), exit_code: 1 }),
            read_file: Box::new(|_| Ok(TCP_HEADER.to_owned())),
            read_dir: Box::new(|_| Ok(Vec::new())),
            read_link: Box::new(|_| Ok(String::new())),
            exists: Box::new(|_| true),
        }
    }

    fn linux(
        tcp: Result<String, FsError>,
        tcp6: Result<String, FsError>,
        fds: BTreeMap<u32, Result<Vec<String>, FsError>>,
    ) -> Self {
        let fds_dir = fds.clone();
        Self {
            platform: "linux".to_owned(),
            self_pid: 900,
            exec: Box::new(|_, _, _| ExecResult::Ok { stdout: String::new(), stderr: String::new(), exit_code: 1 }),
            read_file: Box::new(move |file| if file.ends_with("tcp6") { tcp6.clone() } else { tcp.clone() }),
            read_dir: Box::new(move |folder| {
                let pid: u32 = folder.split('/').nth(2).unwrap().parse().unwrap();
                match fds_dir.get(&pid) {
                    Some(Ok(list)) => Ok((0..list.len()).map(|i| i.to_string()).collect()),
                    Some(Err(err)) => Err(err.clone()),
                    None => Ok(Vec::new()),
                }
            }),
            read_link: Box::new(move |link| {
                let parts: Vec<&str> = link.split('/').collect();
                let pid: u32 = parts[2].parse().unwrap();
                let fd: usize = parts[4].parse().unwrap();
                match fds.get(&pid) {
                    Some(Ok(list)) => Ok(list[fd].clone()),
                    _ => Err(FsError::new("ENOENT")),
                }
            }),
            exists: Box::new(|_| true),
        }
    }
}

impl SocketReaderDeps for FakeDeps {
    fn platform(&self) -> &str {
        &self.platform
    }

    fn self_pid(&self) -> u32 {
        self.self_pid
    }

    fn exec(&self, file: &str, args: &[String], limits: ExecLimits) -> ExecResult {
        (self.exec)(file, args, limits)
    }

    fn read_file(&self, path: &str) -> Result<String, FsError> {
        (self.read_file)(path)
    }

    fn read_dir(&self, path: &str) -> Result<Vec<String>, FsError> {
        (self.read_dir)(path)
    }

    fn read_link(&self, path: &str) -> Result<String, FsError> {
        (self.read_link)(path)
    }

    fn process_exists(&self, pid: u32) -> bool {
        (self.exists)(pid)
    }
}

/// ts: only listening sockets count from the kernel's TCP table, by socket inode
#[test]
fn only_listening_sockets_count_from_the_kernels_tcp_table_by_socket_inode() {
    let table = [
        TCP_HEADER,
        "   0: 0100007F:1435 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 41231 1 0000000000000000 100 0 0 10 0",
        "   1: 00000000:0BB8 0100007F:D2F0 01 00000000:00000000 00:00000000 00000000  1000        0 41299 1 0000000000000000 20 4 30 10 -1",
        "   2: 00000000:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 0 1 0000000000000000 100 0 0 10 0",
    ]
    .join("\n");
    assert_eq!(parse_proc_net_tcp(&table), BTreeMap::from([("41231".to_owned(), 5173)]));
}

/// ts: lsof's name lines give each process's ports after the last colon, IPv4 and IPv6 alike
#[test]
fn lsofs_name_lines_give_each_processs_ports_after_the_last_colon_ipv4_and_ipv6_alike() {
    assert_eq!(
        parse_lsof_listening("p4242\nf23\nn*:5173\nf24\nn[::1]:24678\np4243\nf25\nn127.0.0.1:3000\n"),
        BTreeMap::from([(4242, vec![5173, 24678]), (4243, vec![3000])])
    );
    assert!(parse_lsof_listening("").is_empty());
}

/// ts: a socket a job inherited from Aiden is Aiden's address, not the job's
#[test]
fn a_socket_a_job_inherited_from_aiden_is_aidens_address_not_the_jobs() {
    let by_process = BTreeMap::from([(100, vec![38229]), (200, vec![5173, 38229]), (300, vec![38229])]);
    assert_eq!(ports_of_processes(&by_process, &[200, 300], 100), vec![5173]);
    assert_eq!(ports_of_processes(&by_process, &[200, 100], 100), vec![5173]);
}

/// ts: lsof sockets keep their address
#[test]
fn lsof_sockets_keep_their_address() {
    let found = parse_lsof_listening_sockets(
        "p4242\nf23\nn127.0.0.1:5173\nf24\nn*:3000\np4243\nf25\nn[::1]:4321\nf26\nn[::]:8000\n",
    );
    assert_eq!(
        found.get(&4242),
        Some(&vec![
            SocketAddress { address: "127.0.0.1".to_owned(), port: 5173 },
            SocketAddress { address: "*".to_owned(), port: 3000 },
        ])
    );
    assert_eq!(
        found.get(&4243),
        Some(&vec![
            SocketAddress { address: "::1".to_owned(), port: 4321 },
            SocketAddress { address: "::".to_owned(), port: 8000 },
        ])
    );
}

/// ts: the lsof reader asks for numeric addresses and ports, listening TCP only, for exactly the pids
#[test]
fn the_lsof_reader_asks_for_numeric_addresses_and_ports_listening_tcp_only_for_exactly_the_pids() {
    let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let calls_ref = Arc::clone(&calls);
    let mut deps = FakeDeps::darwin();
    deps.exec = Box::new(move |file, args, _| {
        let mut row = vec![file.to_owned()];
        row.extend(args.iter().cloned());
        calls_ref.lock().unwrap().push(row);
        ExecResult::Ok { stdout: "p501\nn127.0.0.1:5173\n".to_owned(), stderr: String::new(), exit_code: 0 }
    });
    let result = listening_sockets_by_process(&[501, 502], &deps, false);
    assert!(matches!(result, SocketsByProcess::Ok { .. }));
    let guard = calls.lock().unwrap();
    let call = &guard[0];
    assert!(call.iter().any(|a| a == "-nP"));
    assert!(call.iter().any(|a| a == "-sTCP:LISTEN"));
    assert_eq!(call.iter().filter(|a| a.as_str() == "-p").count(), 1);
    let p_idx = call.iter().position(|a| a == "-p").unwrap();
    let mut pids: Vec<u32> = call[p_idx + 1].split(',').map(|s| s.parse().unwrap()).collect();
    pids.sort();
    assert_eq!(pids, vec![501, 502, 900]);
}

/// ts: /proc tcp and tcp6 rows give addresses
#[test]
fn proc_tcp_and_tcp6_rows_give_addresses() {
    let v4 = parse_proc_net_tcp_sockets(
        &[
            TCP_HEADER,
            &tcp_row("0100007F:1435", "11", "0A"),
            &tcp_row("00000000:0BB8", "12", "0A"),
            &tcp_row("0100007F:0050", "13", "01"),
        ]
        .join("\n"),
        4,
    );
    assert_eq!(
        v4,
        BTreeMap::from([
            ("11".to_owned(), SocketAddress { address: "127.0.0.1".to_owned(), port: 5173 }),
            ("12".to_owned(), SocketAddress { address: "0.0.0.0".to_owned(), port: 3000 }),
        ])
    );
    let v6 = parse_proc_net_tcp_sockets(
        &[
            TCP_HEADER,
            &tcp_row("00000000000000000000000001000000:10E1", "21", "0A"),
            &tcp_row("00000000000000000000000000000000:1F40", "22", "0A"),
            &tcp_row("0000000000000000FFFF00000100007F:1435", "23", "0A"),
            &tcp_row("B80D0120000000000000000001000000:0050", "24", "0A"),
        ]
        .join("\n"),
        6,
    );
    assert_eq!(
        v6,
        BTreeMap::from([
            ("21".to_owned(), SocketAddress { address: "::1".to_owned(), port: 4321 }),
            ("22".to_owned(), SocketAddress { address: "::".to_owned(), port: 8000 }),
            ("23".to_owned(), SocketAddress { address: "::ffff:127.0.0.1".to_owned(), port: 5173 }),
            ("24".to_owned(), SocketAddress { address: "2001:db8::1".to_owned(), port: 80 }),
        ])
    );
}

/// ts: isLoopbackAddress accepts 127.0.0.0/8, ::1 and ::ffff:127.x, and refuses *, 0.0.0.0, ::, 192.168.1.10 and localhost
#[test]
fn is_loopback_address_accepts_loopback_and_refuses_wildcards_and_names() {
    for address in [
        "127.0.0.1",
        "127.0.0.2",
        "127.255.255.254",
        "::1",
        "[::1]",
        "0:0:0:0:0:0:0:1",
        "::ffff:127.0.0.1",
        "::ffff:7f00:1",
    ] {
        assert!(is_loopback_address(address), "{address}");
    }
    for address in [
        "*",
        "0.0.0.0",
        "::",
        "[::]",
        "192.168.1.10",
        "localhost",
        "::ffff:192.168.1.10",
        "128.0.0.1",
        "fe80::1",
        "",
        "127.0.0",
    ] {
        assert!(!is_loopback_address(address), "{address}");
    }
}

/// ts: the ps tree gives the group and every descendant by parent pid
#[test]
fn the_ps_tree_gives_the_group_and_every_descendant_by_parent_pid() {
    let rows = vec![
        ProcessRow { pid: 100, ppid: 1, pgid: 100, uid: 501, ident: None },
        ProcessRow { pid: 101, ppid: 100, pgid: 100, uid: 501, ident: None },
        ProcessRow { pid: 102, ppid: 101, pgid: 102, uid: 501, ident: None },
        ProcessRow { pid: 103, ppid: 102, pgid: 102, uid: 501, ident: None },
        ProcessRow { pid: 104, ppid: 1, pgid: 100, uid: 501, ident: None },
        ProcessRow { pid: 200, ppid: 1, pgid: 200, uid: 501, ident: None },
        ProcessRow { pid: 201, ppid: 200, pgid: 200, uid: 501, ident: None },
    ];
    assert_eq!(job_process_tree(&rows, 100), vec![100, 101, 102, 103, 104]);
    assert!(job_process_tree(&rows, 300).is_empty());
}

/// ts: processTable parses ps and fails closed
#[test]
fn process_table_parses_ps_and_fails_closed() {
    let mut deps = FakeDeps::darwin();
    deps.exec = Box::new(|_, _, _| ExecResult::Ok {
        stdout: "  100     1   100   501\n  101   100   100   501\n\n".to_owned(),
        stderr: String::new(),
        exit_code: 0,
    });
    assert_eq!(
        process_table(&deps, false),
        Ok(vec![
            ProcessRow { pid: 100, ppid: 1, pgid: 100, uid: 501, ident: None },
            ProcessRow { pid: 101, ppid: 100, pgid: 100, uid: 501, ident: None },
        ])
    );
    for failure in ["timeout", "max-buffer", "error"] {
        let mut fail_deps = FakeDeps::darwin();
        fail_deps.exec = Box::new(move |_, _, _| ExecResult::Err { reason: failure });
        assert!(process_table(&fail_deps, false).is_err(), "{failure}");
    }
    let mut exit1 = FakeDeps::darwin();
    exit1.exec = Box::new(|_, _, _| ExecResult::Ok { stdout: String::new(), stderr: String::new(), exit_code: 1 });
    assert!(process_table(&exit1, false).is_err());
}

/// ts: on macOS, a timeout, a maxBuffer overrun or lsof's own error fails closed, never an empty list
#[test]
fn on_macos_timeout_maxbuffer_or_lsof_error_fails_closed() {
    for failure in ["timeout", "max-buffer", "error"] {
        let mut deps = FakeDeps::darwin();
        deps.exec = Box::new(move |_, _, _| ExecResult::Err { reason: failure });
        assert!(matches!(listening_sockets_by_process(&[501], &deps, false), SocketsByProcess::Err { .. }));
    }
    let mut errored = FakeDeps::darwin();
    errored.exec = Box::new(|_, _, _| ExecResult::Ok {
        stdout: String::new(),
        stderr: "lsof: WARNING: can't stat()".to_owned(),
        exit_code: 1,
    });
    assert!(matches!(listening_sockets_by_process(&[501], &errored, false), SocketsByProcess::Err { .. }));
    for exit_code in [0, 1] {
        let mut partial = FakeDeps::darwin();
        partial.exec = Box::new(move |_, _, _| ExecResult::Ok {
            stdout: "p501\nf3\nn127.0.0.1:5173\n".to_owned(),
            stderr: "lsof: can't read process 502\n".to_owned(),
            exit_code,
        });
        assert!(matches!(listening_sockets_by_process(&[501], &partial, false), SocketsByProcess::Err { .. }));
    }
    let mut other = FakeDeps::darwin();
    other.exec = Box::new(|_, _, _| ExecResult::Ok { stdout: String::new(), stderr: String::new(), exit_code: 2 });
    assert!(matches!(listening_sockets_by_process(&[501], &other, false), SocketsByProcess::Err { .. }));
}

/// ts: lsof exiting 1 with output is a success
#[test]
fn lsof_exiting_1_with_output_is_a_success() {
    let mut deps = FakeDeps::darwin();
    deps.exec = Box::new(|_, _, _| ExecResult::Ok {
        stdout: "p501\nf3\nn127.0.0.1:5173\n".to_owned(),
        stderr: String::new(),
        exit_code: 1,
    });
    assert_eq!(
        listening_sockets_by_process(&[501, 502], &deps, false),
        SocketsByProcess::Ok {
            by_pid: BTreeMap::from([
                (501, vec![SocketAddress { address: "127.0.0.1".to_owned(), port: 5173 }]),
                (502, vec![]),
            ]),
            incomplete: false,
        }
    );
    let mut none = FakeDeps::darwin();
    none.exec = Box::new(|_, _, _| ExecResult::Ok { stdout: String::new(), stderr: String::new(), exit_code: 1 });
    assert_eq!(
        listening_sockets_by_process(&[501], &none, false),
        SocketsByProcess::Ok { by_pid: BTreeMap::from([(501, vec![])]), incomplete: false }
    );
}

/// ts: a socket Aiden holds is left out on macOS
#[test]
fn a_socket_aiden_holds_is_left_out_on_macos() {
    let mut deps = FakeDeps::darwin();
    deps.self_pid = 900;
    deps.exec = Box::new(|_, _, _| ExecResult::Ok {
        stdout: "p900\nn0.0.0.0:7777\np501\nn0.0.0.0:7777\nn127.0.0.1:5173\n".to_owned(),
        stderr: String::new(),
        exit_code: 0,
    });
    assert_eq!(
        listening_sockets_by_process(&[501], &deps, false),
        SocketsByProcess::Ok {
            by_pid: BTreeMap::from([(501, vec![SocketAddress { address: "127.0.0.1".to_owned(), port: 5173 }])]),
            incomplete: false,
        }
    );
}

/// ts: on Linux, sockets come from the tables and each pid's fds, with addresses
#[test]
fn on_linux_sockets_come_from_the_tables_and_each_pids_fds_with_addresses() {
    let deps = FakeDeps::linux(
        Ok([TCP_HEADER, &tcp_row("0100007F:1435", "11", "0A"), &tcp_row("00000000:0BB8", "12", "0A")].join("\n")),
        Ok([TCP_HEADER, &tcp_row("00000000000000000000000001000000:10E1", "21", "0A")].join("\n")),
        BTreeMap::from([
            (501, Ok(vec!["socket:[11]".to_owned(), "pipe:[5]".to_owned(), "socket:[21]".to_owned()])),
            (502, Ok(vec!["socket:[12]".to_owned()])),
        ]),
    );
    assert_eq!(
        listening_sockets_by_process(&[501, 502], &deps, false),
        SocketsByProcess::Ok {
            by_pid: BTreeMap::from([
                (
                    501,
                    vec![
                        SocketAddress { address: "127.0.0.1".to_owned(), port: 5173 },
                        SocketAddress { address: "::1".to_owned(), port: 4321 },
                    ],
                ),
                (502, vec![SocketAddress { address: "0.0.0.0".to_owned(), port: 3000 }]),
            ]),
            incomplete: false,
        }
    );
}

/// ts: on Linux, an unreadable table fails closed
#[test]
fn on_linux_an_unreadable_table_fails_closed() {
    let deps1 = FakeDeps::linux(Err(FsError::new("EACCES")), Ok(TCP_HEADER.to_owned()), BTreeMap::new());
    assert!(matches!(listening_sockets_by_process(&[501], &deps1, false), SocketsByProcess::Err { .. }));
    let deps2 = FakeDeps::linux(Ok(TCP_HEADER.to_owned()), Err(FsError::new("EACCES")), BTreeMap::new());
    assert!(matches!(listening_sockets_by_process(&[501], &deps2, false), SocketsByProcess::Err { .. }));
}

/// ts: on Linux with IPv6 disabled, a missing tcp6 table is an empty one; a missing tcp table still fails
#[test]
fn on_linux_with_ipv6_disabled_missing_tcp6_is_empty_missing_tcp_fails() {
    let no_ipv6 = FakeDeps::linux(
        Ok([TCP_HEADER, &tcp_row("0100007F:1435", "11", "0A")].join("\n")),
        Err(FsError::new("ENOENT")),
        BTreeMap::from([(501, Ok(vec!["socket:[11]".to_owned()]))]),
    );
    assert_eq!(
        listening_sockets_by_process(&[501], &no_ipv6, false),
        SocketsByProcess::Ok {
            by_pid: BTreeMap::from([(501, vec![SocketAddress { address: "127.0.0.1".to_owned(), port: 5173 }])]),
            incomplete: false,
        }
    );
    let no_v4 = FakeDeps::linux(Err(FsError::new("ENOENT")), Ok(TCP_HEADER.to_owned()), BTreeMap::new());
    assert!(matches!(listening_sockets_by_process(&[501], &no_v4, false), SocketsByProcess::Err { .. }));
    let neither = FakeDeps::linux(Err(FsError::new("ENOENT")), Err(FsError::new("ENOENT")), BTreeMap::new());
    assert!(matches!(listening_sockets_by_process(&[501], &neither, false), SocketsByProcess::Err { .. }));
}

/// ts: an unreadable fd folder fails only the job that owns that pid
#[test]
fn an_unreadable_fd_folder_fails_only_the_job_that_owns_that_pid() {
    let deps = FakeDeps::linux(
        Ok([TCP_HEADER, &tcp_row("0100007F:1435", "11", "0A")].join("\n")),
        Ok(TCP_HEADER.to_owned()),
        BTreeMap::from([(501, Err(FsError::new("EACCES"))), (502, Ok(vec!["socket:[11]".to_owned()]))]),
    );
    match listening_sockets_by_process(&[501, 502], &deps, false) {
        SocketsByProcess::Err { pids, by_pid, .. } => {
            assert_eq!(pids, Some(vec![501]));
            assert_eq!(
                by_pid.unwrap().get(&502),
                Some(&vec![SocketAddress { address: "127.0.0.1".to_owned(), port: 5173 }])
            );
        }
        other => panic!("expected Err, got {other:?}"),
    }
    let mut gone = FakeDeps::linux(
        Ok(TCP_HEADER.to_owned()),
        Ok(TCP_HEADER.to_owned()),
        BTreeMap::from([(501, Err(FsError::new("ENOENT")))]),
    );
    gone.exists = Box::new(|_| false);
    assert_eq!(
        listening_sockets_by_process(&[501], &gone, false),
        SocketsByProcess::Ok { by_pid: BTreeMap::from([(501, vec![])]), incomplete: false }
    );
}

/// ts: more than 4 096 open fds fails closed for that pid
#[test]
fn more_than_4096_open_fds_fails_closed_for_that_pid() {
    let many: Vec<String> = (0..=MAX_DESIGN_JOB_FDS).map(|_| "pipe:[1]".to_owned()).collect();
    let over = FakeDeps::linux(
        Ok(TCP_HEADER.to_owned()),
        Ok(TCP_HEADER.to_owned()),
        BTreeMap::from([(501, Ok(many.clone()))]),
    );
    assert!(matches!(listening_sockets_by_process(&[501], &over, false), SocketsByProcess::Err { .. }));
    let exact = FakeDeps::linux(
        Ok(TCP_HEADER.to_owned()),
        Ok(TCP_HEADER.to_owned()),
        BTreeMap::from([(501, Ok(many[1..].to_vec()))]),
    );
    assert!(matches!(listening_sockets_by_process(&[501], &exact, false), SocketsByProcess::Ok { .. }));
}

/// ts: three jobs cost one ps and one lsof call
#[test]
fn three_jobs_cost_one_ps_and_one_lsof_call() {
    let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let calls_ref = Arc::clone(&calls);
    let ps = "100 1 100 501\n101 100 100 501\n200 1 200 501\n201 200 201 501\n300 1 300 501\n400 1 400 501";
    let mut deps = FakeDeps::darwin();
    deps.exec = Box::new(move |file, args, _| {
        let mut row = vec![file.to_owned()];
        row.extend(args.iter().cloned());
        calls_ref.lock().unwrap().push(row);
        if file.ends_with("ps") {
            ExecResult::Ok { stdout: ps.to_owned(), stderr: String::new(), exit_code: 0 }
        } else {
            ExecResult::Ok {
                stdout: "p101\nn127.0.0.1:5173\np201\nn*:3000\n".to_owned(),
                stderr: String::new(),
                exit_code: 1,
            }
        }
    });
    let groups = BTreeMap::from([("job_a".to_owned(), 100), ("job_b".to_owned(), 200), ("job_c".to_owned(), 300)]);
    let result = read_job_sockets(&groups, &deps, None);
    let guard = calls.lock().unwrap();
    assert_eq!(guard.len(), 2);
    let lsof = guard.iter().find(|c| !c[0].ends_with("ps")).unwrap();
    assert_eq!(lsof.iter().filter(|a| a.as_str() == "-p").count(), 1);
    let p_idx = lsof.iter().position(|a| a == "-p").unwrap();
    let mut pids: Vec<u32> = lsof[p_idx + 1].split(',').map(|s| s.parse().unwrap()).collect();
    pids.sort();
    assert_eq!(pids, vec![100, 101, 200, 201, 300, 900]);
    assert_eq!(
        result.get("job_a"),
        Some(&JobSockets::Ok {
            sockets: vec![PidSocket { pid: 101, address: "127.0.0.1".to_owned(), port: 5173 }],
            rows: None,
        })
    );
    assert_eq!(
        result.get("job_b"),
        Some(&JobSockets::Ok {
            sockets: vec![PidSocket { pid: 201, address: "*".to_owned(), port: 3000 }],
            rows: None,
        })
    );
    assert_eq!(result.get("job_c"), Some(&JobSockets::Ok { sockets: vec![], rows: None }));
}

/// ts: a failed ps or socket read fails every job it covers; a per-pid failure fails only its job
#[test]
fn failed_ps_fails_every_job_and_per_pid_failure_fails_only_its_job() {
    let groups = BTreeMap::from([("job_a".to_owned(), 100), ("job_b".to_owned(), 200)]);
    let mut ps_fail = FakeDeps::darwin();
    ps_fail.exec = Box::new(|_, _, _| ExecResult::Err { reason: "timeout" });
    let failed = read_job_sockets(&groups, &ps_fail, None);
    assert!(failed.values().all(|entry| matches!(entry, JobSockets::Err { .. })));

    let mut per_pid = FakeDeps::linux(
        Ok([TCP_HEADER, &tcp_row("0100007F:1435", "11", "0A")].join("\n")),
        Ok(TCP_HEADER.to_owned()),
        BTreeMap::from([(100, Err(FsError::new("EACCES"))), (200, Ok(vec!["socket:[11]".to_owned()]))]),
    );
    per_pid.exec = Box::new(|_, _, _| ExecResult::Ok {
        stdout: "100 1 100 501\n200 1 200 501\n".to_owned(),
        stderr: String::new(),
        exit_code: 0,
    });
    let result = read_job_sockets(&groups, &per_pid, None);
    assert!(matches!(result.get("job_a"), Some(JobSockets::Err { .. })));
    assert_eq!(
        result.get("job_b"),
        Some(&JobSockets::Ok {
            sockets: vec![PidSocket { pid: 200, address: "127.0.0.1".to_owned(), port: 5173 }],
            rows: None,
        })
    );
}

/// ts: the existing ports-only functions behave as before
#[test]
fn the_existing_ports_only_functions_behave_as_before() {
    assert!(default_listening_ports(&[]).is_empty());
    assert_eq!(parse_lsof_listening("p1\nn*:80\n"), BTreeMap::from([(1, vec![80])]));
}

/// ts: processTable reads the uid column and skips a line without it
#[test]
fn process_table_reads_uid_and_skips_line_without_it() {
    let mut deps = FakeDeps::darwin();
    deps.exec = Box::new(|_, _, _| ExecResult::Ok {
        stdout: "100 1 100 501\n101 100 100\n102 1 102 0\n".to_owned(),
        stderr: String::new(),
        exit_code: 0,
    });
    assert_eq!(
        process_table(&deps, false),
        Ok(vec![
            ProcessRow { pid: 100, ppid: 1, pgid: 100, uid: 501, ident: None },
            ProcessRow { pid: 102, ppid: 1, pgid: 102, uid: 0, ident: None },
        ])
    );
}

/// ts: processTable asks ps for pid, ppid, pgid and uid
#[test]
fn process_table_asks_ps_for_pid_ppid_pgid_and_uid() {
    let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let calls_ref = Arc::clone(&calls);
    let mut deps = FakeDeps::darwin();
    deps.exec = Box::new(move |file, args, _| {
        let mut row = vec![file.to_owned()];
        row.extend(args.iter().cloned());
        calls_ref.lock().unwrap().push(row);
        ExecResult::Ok { stdout: "1 0 1 0\n".to_owned(), stderr: String::new(), exit_code: 0 }
    });
    process_table(&deps, false).unwrap();
    assert_eq!(*calls.lock().unwrap(), vec![vec!["ps", "-A", "-o", "pid=,ppid=,pgid=,uid="]]);
}

/// ts: with identity, one ps also reads each process's start time and command, so an exec or a reused pid shows while padding doesn't
#[test]
fn with_identity_one_ps_reads_start_time_and_command() {
    let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let table = |stdout: &str| {
        let out = stdout.to_owned();
        let calls_ref = Arc::clone(&calls);
        let mut deps = FakeDeps::darwin();
        deps.exec = Box::new(move |file, args, _| {
            let mut row = vec![file.to_owned()];
            row.extend(args.iter().cloned());
            calls_ref.lock().unwrap().push(row);
            ExecResult::Ok { stdout: out.clone(), stderr: String::new(), exit_code: 0 }
        });
        process_table(&deps, true)
    };
    let ident_of = |stdout: &str, pid: u32| -> Option<String> {
        table(stdout).unwrap().into_iter().find(|r| r.pid == pid).and_then(|r| r.ident)
    };
    let before = ident_of("  100     1   100   501 Tue Nov 24 10:00:00 2026     /usr/local/bin/node\n", 100);
    {
        let guard = calls.lock().unwrap();
        assert_eq!(guard.len(), 1, "one ps call");
        assert_eq!(guard[0][0], "ps");
    }
    assert!(before.is_some());
    assert_eq!(
        ident_of(
            "100 1 100 501 Tue Nov 24 10:00:00 2026 /usr/local/bin/node\n99999 1 99999 501 Tue Nov 24 09:00:00 2026 x\n",
            100
        ),
        before
    );
    assert_ne!(ident_of("100 1 100 501 Tue Nov 24 10:00:00 2026 /bin/sleep\n", 100), before);
    assert_ne!(ident_of("100 1 100 501 Tue Nov 24 10:05:00 2026 /usr/local/bin/node\n", 100), before);
    assert_eq!(table("100 1 100 501\n"), Ok(vec![ProcessRow { pid: 100, ppid: 1, pgid: 100, uid: 501, ident: None }]));
}

/// ts: readJobSockets gives an attach root's rows their identity
#[test]
fn read_job_sockets_gives_attach_roots_their_identity() {
    let mut deps = FakeDeps::darwin();
    deps.exec = Box::new(|file, args, _| {
        if file.ends_with("ps") {
            let identity = args.iter().any(|a| a.contains("lstart"));
            let stdout = if identity {
                "300 1 300 501 Tue Nov 24 10:00:00 2026 /usr/local/bin/node\n"
            } else {
                "300 1 300 501\n"
            };
            ExecResult::Ok { stdout: stdout.to_owned(), stderr: String::new(), exit_code: 0 }
        } else {
            ExecResult::Ok { stdout: "p300\nn127.0.0.1:5173\n".to_owned(), stderr: String::new(), exit_code: 0 }
        }
    });
    let roots = BTreeMap::from([("attach:r".to_owned(), 300)]);
    let res = read_job_sockets(&BTreeMap::new(), &deps, Some(&roots));
    match res.get("attach:r") {
        Some(JobSockets::Ok { rows: Some(rows), .. }) => assert!(rows[0].ident.is_some()),
        other => panic!("expected Ok with ident, got {other:?}"),
    }
}

/// ts: processSubtree is a pid and its descendants by parent pid, not its process group
#[test]
fn process_subtree_is_pid_and_descendants_not_group() {
    let rows = vec![
        ProcessRow { pid: 100, ppid: 1, pgid: 100, uid: 501, ident: None },
        ProcessRow { pid: 101, ppid: 100, pgid: 100, uid: 501, ident: None },
        ProcessRow { pid: 102, ppid: 101, pgid: 102, uid: 501, ident: None },
        ProcessRow { pid: 103, ppid: 1, pgid: 100, uid: 501, ident: None },
        ProcessRow { pid: 104, ppid: 100, pgid: 100, uid: 501, ident: None },
    ];
    assert_eq!(process_subtree(&rows, 101), vec![101, 102]);
    assert_eq!(process_subtree(&rows, 100), vec![100, 101, 102, 104]);
    assert!(process_subtree(&rows, 999).is_empty());
}

/// ts: parseLsofCwd maps each pid to its folder, spaces and unicode included, skipping malformed lines
#[test]
fn parse_lsof_cwd_maps_each_pid_to_folder() {
    let output = "p123\nfcwd\nn/Users/x/app\np124\nfcwd\nn/Users/x/My App/ünï\npnope\nn/ignored\np125\nfcwd\nxjunk\n";
    assert_eq!(
        parse_lsof_cwd(output),
        BTreeMap::from([(123, "/Users/x/app".to_owned()), (124, "/Users/x/My App/ünï".to_owned())])
    );
}

/// ts: processFolders on macOS runs one lsof for the uid and keeps only the pids asked for
#[test]
fn process_folders_on_macos_runs_one_lsof_for_the_uid_and_keeps_only_the_pids_asked_for() {
    let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let calls_ref = Arc::clone(&calls);
    let mut deps = FakeDeps::darwin();
    deps.exec = Box::new(move |file, args, _| {
        let mut row = vec![file.to_owned()];
        row.extend(args.iter().cloned());
        calls_ref.lock().unwrap().push(row);
        ExecResult::Ok {
            stdout: "p10\nfcwd\nn/w/apps/web\np11\nfcwd\nn/w\np12\nfcwd\nn/elsewhere\n".to_owned(),
            stderr: String::new(),
            exit_code: 0,
        }
    });
    assert_eq!(
        process_folders(&[10, 11], &deps, 501, 4096, false),
        ProcessFolders::Ok {
            by_pid: BTreeMap::from([(10, "/w/apps/web".to_owned()), (11, "/w".to_owned())]),
            incomplete: false,
        }
    );
    let guard = calls.lock().unwrap();
    assert_eq!(guard.len(), 1);
    let call = &guard[0];
    assert_eq!(call[0], "/usr/sbin/lsof");
    let d_idx = call.iter().position(|a| a == "-d").unwrap();
    assert_eq!(call[d_idx + 1], "cwd");
    let u_idx = call.iter().position(|a| a == "-u").unwrap();
    assert_eq!(call[u_idx + 1], "501");
    let p_idx = call.iter().position(|a| a == "-p").unwrap();
    assert_eq!(call[p_idx + 1], "10,11");
}

/// ts: processFolders on macOS reads every process of the uid for a list too long to name
#[test]
fn process_folders_on_macos_reads_every_process_of_the_uid_for_a_list_too_long_to_name() {
    let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let calls_ref = Arc::clone(&calls);
    let mut deps = FakeDeps::darwin();
    deps.exec = Box::new(move |file, args, _| {
        let mut row = vec![file.to_owned()];
        row.extend(args.iter().cloned());
        calls_ref.lock().unwrap().push(row);
        ExecResult::Ok { stdout: "p10\nfcwd\nn/w\n".to_owned(), stderr: String::new(), exit_code: 0 }
    });
    let many: Vec<u32> = (10..1010).collect();
    assert_eq!(
        process_folders(&many, &deps, 501, 4096, true),
        ProcessFolders::Ok { by_pid: BTreeMap::from([(10, "/w".to_owned())]), incomplete: false }
    );
    let guard = calls.lock().unwrap();
    assert_eq!(guard.len(), 1);
    assert!(!guard[0].iter().any(|a| a == "-p"));
}

/// ts: processFolders on macOS: stderr is incomplete with partial and a failure without; a timeout always fails
#[test]
fn process_folders_on_macos_stderr_is_incomplete_with_partial_and_failure_without_timeout_always_fails() {
    let mut noisy = FakeDeps::darwin();
    noisy.exec = Box::new(|_, _, _| ExecResult::Ok {
        stdout: "p10\nfcwd\nn/w\n".to_owned(),
        stderr: "lsof: WARNING: can't stat()\n".to_owned(),
        exit_code: 1,
    });
    assert_eq!(
        process_folders(&[10, 11], &noisy, 501, 4096, true),
        ProcessFolders::Ok { by_pid: BTreeMap::from([(10, "/w".to_owned())]), incomplete: true }
    );
    assert!(matches!(process_folders(&[10], &noisy, 501, 4096, false), ProcessFolders::Err { .. }));

    let mut timeout = FakeDeps::darwin();
    timeout.exec = Box::new(|_, _, _| ExecResult::Err { reason: "timeout" });
    assert!(matches!(process_folders(&[10], &timeout, 501, 4096, true), ProcessFolders::Err { .. }));
    assert!(matches!(process_folders(&[10], &timeout, 501, 4096, false), ProcessFolders::Err { .. }));

    let mut exit2 = FakeDeps::darwin();
    exit2.exec = Box::new(|_, _, _| ExecResult::Ok { stdout: String::new(), stderr: String::new(), exit_code: 2 });
    assert!(matches!(process_folders(&[10], &exit2, 501, 4096, true), ProcessFolders::Err { .. }));
}

/// ts: processFolders on Linux reads /proc/<pid>/cwd for exactly the pids given and skips EACCES and ENOENT
#[test]
fn process_folders_on_linux_reads_proc_cwd_for_exact_pids_and_skips_eacces_and_enoent() {
    let read: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let read_ref = Arc::clone(&read);
    let mut deps = FakeDeps::linux(Ok(TCP_HEADER.to_owned()), Ok(TCP_HEADER.to_owned()), BTreeMap::new());
    deps.read_link = Box::new(move |link| {
        read_ref.lock().unwrap().push(link.to_owned());
        if link == "/proc/11/cwd" {
            return Err(FsError::new("EACCES"));
        }
        if link == "/proc/12/cwd" {
            return Err(FsError::new("ENOENT"));
        }
        Ok("/w/apps/web".to_owned())
    });
    assert_eq!(
        process_folders(&[10, 11, 12], &deps, 501, 4096, true),
        ProcessFolders::Ok { by_pid: BTreeMap::from([(10, "/w/apps/web".to_owned())]), incomplete: true }
    );
    assert_eq!(*read.lock().unwrap(), vec!["/proc/10/cwd", "/proc/11/cwd", "/proc/12/cwd"]);
    assert!(matches!(process_folders(&[10, 11], &deps, 501, 4096, false), ProcessFolders::Err { .. }));
    assert_eq!(
        process_folders(&[10], &deps, 501, 4096, false),
        ProcessFolders::Ok { by_pid: BTreeMap::from([(10, "/w/apps/web".to_owned())]), incomplete: false }
    );
}

/// ts: processFolders refuses more than maxPids processes
#[test]
fn process_folders_refuses_more_than_max_pids_processes() {
    let deps = FakeDeps::linux(Ok(TCP_HEADER.to_owned()), Ok(TCP_HEADER.to_owned()), BTreeMap::new());
    assert!(matches!(process_folders(&[10, 11, 12], &deps, 501, 2, true), ProcessFolders::Err { .. }));
}

/// ts: processNames keeps the last path segment of comm, cut to 64 characters, and fails closed
#[test]
fn process_names_keeps_last_segment_cut_to_64_chars_and_fails_closed() {
    let long = "x".repeat(80);
    let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let calls_ref = Arc::clone(&calls);
    let mut deps = FakeDeps::darwin();
    let stdout = format!("  10 /Applications/My Tools/node server\n  11 vite\n  12 /opt/{long}\n");
    deps.exec = Box::new(move |file, args, _| {
        let mut row = vec![file.to_owned()];
        row.extend(args.iter().cloned());
        calls_ref.lock().unwrap().push(row);
        ExecResult::Ok { stdout: stdout.clone(), stderr: String::new(), exit_code: 0 }
    });
    assert_eq!(
        process_names(&[10, 11, 12], &deps),
        Ok(BTreeMap::from([(10, "node server".to_owned()), (11, "vite".to_owned()), (12, "x".repeat(64))]))
    );
    assert_eq!(*calls.lock().unwrap(), vec![vec!["ps", "-o", "pid=,comm=", "-p", "10,11,12"]]);
    let mut fail = FakeDeps::darwin();
    fail.exec = Box::new(|_, _, _| ExecResult::Err { reason: "timeout" });
    assert!(process_names(&[10], &fail).is_err());
}

/// ts: portHolders on macOS asks lsof for the uid's listeners on the port and fails closed on stderr
#[test]
fn port_holders_on_macos_asks_lsof_for_the_uids_listeners_on_the_port_and_fails_closed_on_stderr() {
    let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let calls_ref = Arc::clone(&calls);
    let mut mac = FakeDeps::darwin();
    mac.exec = Box::new(move |file, args, _| {
        let mut row = vec![file.to_owned()];
        row.extend(args.iter().cloned());
        calls_ref.lock().unwrap().push(row);
        ExecResult::Ok {
            stdout: "p10\nf3\nn127.0.0.1:5173\np11\nf4\nn[::1]:5173\n".to_owned(),
            stderr: String::new(),
            exit_code: 0,
        }
    });
    assert_eq!(port_holders(5173, 501, &mac), Ok(vec![10, 11]));
    {
        let guard = calls.lock().unwrap();
        let call = &guard[0];
        assert!(call.iter().any(|a| a == "-iTCP:5173"));
        assert!(call.iter().any(|a| a == "-sTCP:LISTEN"));
        let u_idx = call.iter().position(|a| a == "-u").unwrap();
        assert_eq!(call[u_idx + 1], "501");
    }

    let mut noisy = FakeDeps::darwin();
    noisy.exec = Box::new(|_, _, _| ExecResult::Ok {
        stdout: "p10\nn127.0.0.1:5173\n".to_owned(),
        stderr: "lsof: oops\n".to_owned(),
        exit_code: 0,
    });
    assert!(port_holders(5173, 501, &noisy).is_err());

    let mut nobody = FakeDeps::darwin();
    nobody.exec = Box::new(|_, _, _| ExecResult::Ok { stdout: String::new(), stderr: String::new(), exit_code: 1 });
    assert_eq!(port_holders(5173, 501, &nobody), Ok(vec![]));
}

/// ts: portHolders on Linux maps the port's listening inode to this uid's process and never reads another uid's
#[test]
fn port_holders_on_linux_maps_listening_inode_to_this_uids_process_and_never_reads_another_uids() {
    let opened: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
    let opened_ref = Arc::clone(&opened);
    let mut linux = FakeDeps::linux(
        Ok([TCP_HEADER, &tcp_row("0100007F:1435", "11", "0A"), &tcp_row("0100007F:0BB8", "12", "0A")].join("\n")),
        Ok([TCP_HEADER, &tcp_row("00000000000000000000000001000000:1435", "21", "0A")].join("\n")),
        BTreeMap::from([
            (10, Ok(vec!["socket:[11]".to_owned()])),
            (20, Ok(vec!["socket:[21]".to_owned()])),
            (30, Ok(vec!["socket:[21]".to_owned()])),
        ]),
    );
    let inner_read_dir = linux.read_dir;
    linux.read_dir = Box::new(move |folder| {
        let pid: u32 = folder.split('/').nth(2).unwrap().parse().unwrap();
        opened_ref.lock().unwrap().push(pid);
        inner_read_dir(folder)
    });
    linux.exec = Box::new(|_, _, _| ExecResult::Ok {
        stdout: "10 1 10 501\n20 1 20 0\n30 1 30 501\n".to_owned(),
        stderr: String::new(),
        exit_code: 0,
    });
    assert_eq!(port_holders(5173, 501, &linux), Ok(vec![10, 30]));
    assert!(!opened.lock().unwrap().contains(&20), "another uid's fds are never read");
    assert_eq!(port_holders(4000, 501, &linux), Ok(vec![]));
}

/// ts: portHolders on Linux skips an unreadable process only while the readable ones account for every socket on the port
#[test]
fn port_holders_on_linux_skips_unreadable_process_only_while_readable_ones_account_for_every_socket() {
    let mut unreadable_sibling = FakeDeps::linux(
        Ok([TCP_HEADER, &tcp_row("0100007F:1435", "11", "0A"), &tcp_row("0100007F:0BB8", "12", "0A")].join("\n")),
        Ok(TCP_HEADER.to_owned()),
        BTreeMap::from([(10, Ok(vec!["socket:[11]".to_owned()])), (40, Err(FsError::new("EACCES")))]),
    );
    unreadable_sibling.exec = Box::new(|_, _, _| ExecResult::Ok {
        stdout: "10 1 10 501\n40 1 40 501\n".to_owned(),
        stderr: String::new(),
        exit_code: 0,
    });
    assert_eq!(port_holders(5173, 501, &unreadable_sibling), Ok(vec![10]));
    assert_eq!(port_holders(3000, 501, &unreadable_sibling), Err("a holder of port 3000 couldn't be read".to_owned()));
}

/// ts: portHolders on Linux fails closed when an unreadable process is right above the outermost holder it found
#[test]
fn port_holders_on_linux_fails_closed_when_unreadable_process_is_right_above_outermost_holder() {
    let mut unreadable_parent = FakeDeps::linux(
        Ok([TCP_HEADER, &tcp_row("0100007F:1435", "11", "0A")].join("\n")),
        Ok(TCP_HEADER.to_owned()),
        BTreeMap::from([(10, Ok(vec!["socket:[11]".to_owned()])), (40, Err(FsError::new("EACCES")))]),
    );
    unreadable_parent.exec = Box::new(|_, _, _| ExecResult::Ok {
        stdout: "40 1 40 501\n10 40 10 501\n".to_owned(),
        stderr: String::new(),
        exit_code: 0,
    });
    assert!(port_holders(5173, 501, &unreadable_parent).is_err());

    let mut unreadable_grandparent = FakeDeps::linux(
        Ok([TCP_HEADER, &tcp_row("0100007F:1435", "11", "0A")].join("\n")),
        Ok(TCP_HEADER.to_owned()),
        BTreeMap::from([(10, Ok(vec!["socket:[11]".to_owned()])), (30, Ok(vec![])), (40, Err(FsError::new("EACCES")))]),
    );
    unreadable_grandparent.exec = Box::new(|_, _, _| ExecResult::Ok {
        stdout: "40 1 40 501\n30 40 30 501\n10 30 10 501\n".to_owned(),
        stderr: String::new(),
        exit_code: 0,
    });
    assert_eq!(port_holders(5173, 501, &unreadable_grandparent), Ok(vec![10]));

    let mut chain = FakeDeps::linux(
        Ok([TCP_HEADER, &tcp_row("0100007F:1435", "11", "0A")].join("\n")),
        Ok(TCP_HEADER.to_owned()),
        BTreeMap::from([
            (10, Ok(vec!["socket:[11]".to_owned()])),
            (30, Ok(vec!["socket:[11]".to_owned()])),
            (40, Err(FsError::new("EACCES"))),
        ]),
    );
    chain.exec = Box::new(|_, _, _| ExecResult::Ok {
        stdout: "40 1 40 501\n30 40 30 501\n10 30 10 501\n".to_owned(),
        stderr: String::new(),
        exit_code: 0,
    });
    assert!(port_holders(5173, 501, &chain).is_err());
}

/// ts: listeningSocketsByProcess with partial keeps what lsof read next to a diagnostic
#[test]
fn listening_sockets_by_process_with_partial_keeps_what_lsof_read_next_to_a_diagnostic() {
    let mut noisy = FakeDeps::darwin();
    noisy.exec = Box::new(|_, _, _| ExecResult::Ok {
        stdout: "p501\nf3\nn127.0.0.1:5173\n".to_owned(),
        stderr: "lsof: can't read 502\n".to_owned(),
        exit_code: 1,
    });
    assert_eq!(
        listening_sockets_by_process(&[501, 502], &noisy, true),
        SocketsByProcess::Ok {
            by_pid: BTreeMap::from([
                (501, vec![SocketAddress { address: "127.0.0.1".to_owned(), port: 5173 }]),
                (502, vec![]),
            ]),
            incomplete: true,
        }
    );
    assert!(matches!(listening_sockets_by_process(&[501, 502], &noisy, false), SocketsByProcess::Err { .. }));
}

/// ts: readJobSockets answers jobs and attach roots from one ps and two socket reads
#[test]
fn read_job_sockets_answers_jobs_and_attach_roots_from_one_ps_and_two_socket_reads() {
    let ps_calls = Arc::new(Mutex::new(0usize));
    let lsof_calls = Arc::new(Mutex::new(0usize));
    let ps_c = Arc::clone(&ps_calls);
    let lsof_c = Arc::clone(&lsof_calls);
    let ps = "100 1 100 501\n101 100 100 501\n300 1 300 501\n301 300 300 501\n302 301 300 0";
    let mut deps = FakeDeps::darwin();
    deps.exec = Box::new(move |file, args, _| {
        if file.ends_with("ps") {
            *ps_c.lock().unwrap() += 1;
            ExecResult::Ok { stdout: ps.to_owned(), stderr: String::new(), exit_code: 0 }
        } else {
            *lsof_c.lock().unwrap() += 1;
            let p_idx = args.iter().position(|a| a == "-p").unwrap();
            let pids = &args[p_idx + 1];
            if pids.contains("101") {
                ExecResult::Ok { stdout: "p101\nn127.0.0.1:5173\n".to_owned(), stderr: String::new(), exit_code: 1 }
            } else {
                ExecResult::Ok { stdout: "p301\nn[::1]:4321\n".to_owned(), stderr: String::new(), exit_code: 1 }
            }
        }
    });
    let groups = BTreeMap::from([("job_a".to_owned(), 100)]);
    let roots = BTreeMap::from([("attach:ws\0docs".to_owned(), 301)]);
    let result = read_job_sockets(&groups, &deps, Some(&roots));
    assert_eq!(*ps_calls.lock().unwrap(), 1);
    assert_eq!(*lsof_calls.lock().unwrap(), 2);
    assert_eq!(
        result.get("job_a"),
        Some(&JobSockets::Ok {
            sockets: vec![PidSocket { pid: 101, address: "127.0.0.1".to_owned(), port: 5173 }],
            rows: None,
        })
    );
    assert_eq!(
        result.get("attach:ws\0docs"),
        Some(&JobSockets::Ok {
            sockets: vec![PidSocket { pid: 301, address: "::1".to_owned(), port: 4321 }],
            rows: Some(vec![
                ProcessRow { pid: 301, ppid: 300, pgid: 300, uid: 501, ident: None },
                ProcessRow { pid: 302, ppid: 301, pgid: 300, uid: 0, ident: None },
            ]),
        })
    );
}

/// ts: a diagnostic on one side's socket read never fails the other
#[test]
fn a_diagnostic_on_one_sides_socket_read_never_fails_the_other() {
    let ps = "100 1 100 501\n300 1 300 501\n";
    let noisy_on = |noisy: &'static str| {
        let mut deps = FakeDeps::darwin();
        deps.exec = Box::new(move |file, args, _| {
            if file.ends_with("ps") {
                return ExecResult::Ok { stdout: ps.to_owned(), stderr: String::new(), exit_code: 0 };
            }
            let p_idx = args.iter().position(|a| a == "-p").unwrap();
            let pids = &args[p_idx + 1];
            let stdout = if pids.starts_with("100") { "p100\nn127.0.0.1:5173\n" } else { "p300\nn127.0.0.1:4321\n" };
            let stderr = if pids.starts_with(noisy) { "lsof: WARNING\n" } else { "" };
            ExecResult::Ok { stdout: stdout.to_owned(), stderr: stderr.to_owned(), exit_code: 0 }
        });
        deps
    };
    let groups = BTreeMap::from([("job_a".to_owned(), 100)]);
    let roots = BTreeMap::from([("attach:r".to_owned(), 300)]);

    let roots_noisy = read_job_sockets(&groups, &noisy_on("300"), Some(&roots));
    assert!(matches!(roots_noisy.get("attach:r"), Some(JobSockets::Err { .. })));
    assert!(matches!(roots_noisy.get("job_a"), Some(JobSockets::Ok { .. })));

    let jobs_noisy = read_job_sockets(&groups, &noisy_on("100"), Some(&roots));
    assert!(matches!(jobs_noisy.get("job_a"), Some(JobSockets::Err { .. })));
    assert!(matches!(jobs_noisy.get("attach:r"), Some(JobSockets::Ok { .. })));
}

/// ts: an attach root whose pid is gone answers with no sockets and no rows
#[test]
fn an_attach_root_whose_pid_is_gone_answers_with_no_sockets_and_no_rows() {
    let mut gone = FakeDeps::darwin();
    gone.exec = Box::new(|file, _, _| {
        if file.ends_with("ps") {
            ExecResult::Ok { stdout: "100 1 100 501\n".to_owned(), stderr: String::new(), exit_code: 0 }
        } else {
            ExecResult::Ok { stdout: String::new(), stderr: String::new(), exit_code: 1 }
        }
    });
    let gone_res = read_job_sockets(&BTreeMap::new(), &gone, Some(&BTreeMap::from([("attach:r".to_owned(), 777)])));
    assert_eq!(gone_res.get("attach:r"), Some(&JobSockets::Ok { sockets: vec![], rows: Some(vec![]) }));
}

#[cfg(target_os = "linux")]
const INHERITED_SOCKET_CHILD_ENV: &str = "AIDEN_TEST_INHERITED_SOCKET_CHILD";

#[cfg(target_os = "linux")]
#[expect(clippy::disallowed_methods, reason = "a child-process helper: the parent test marks it with this variable")]
#[test]
fn linux_inherited_socket_child_helper() {
    if std::env::var_os(INHERITED_SOCKET_CHILD_ENV).is_none() {
        return;
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("child bind");
    let port = listener.local_addr().expect("child addr").port();
    println!("PORT {port}");
    drop(std::io::Write::flush(&mut std::io::stdout()));
    loop {
        std::thread::park();
    }
}

/// ts: on Linux, a child that inherits one of Aiden's listening sockets does not report it as its own
#[cfg(target_os = "linux")]
#[test]
fn on_linux_a_child_that_inherits_one_of_aidens_listening_sockets_does_not_report_it_as_its_own() {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::os::fd::OwnedFd;
    use std::process::{Child, Command, Stdio};

    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            drop(self.0.kill());
            drop(self.0.wait());
        }
    }

    let own_server = TcpListener::bind("127.0.0.1:0").expect("bind own listener");
    let own_port = own_server.local_addr().expect("own addr").port();
    let inherited_fd: OwnedFd = own_server.try_clone().expect("clone listener").into();

    let module = module_path!().split_once("::").map_or(module_path!(), |(_, m)| m);
    let helper_name = format!("{module}::linux_inherited_socket_child_helper");
    let mut child = Command::new(std::env::current_exe().expect("current_exe"))
        .args(["--exact", &helper_name, "--test-threads=1", "--nocapture"])
        .env(INHERITED_SOCKET_CHILD_ENV, "1")
        .stdin(Stdio::from(inherited_fd))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn inheriting child");

    let child_pid = child.id();
    let stdout = child.stdout.take().expect("child stdout");
    let _guard = ChildGuard(child);

    let mut child_port = None;
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        if let Some(idx) = line.find("PORT ")
            && let Ok(port) = line[idx + 5..].trim().parse::<u16>()
        {
            child_port = Some(port);
            break;
        }
    }
    let child_port = child_port.expect("child reported listening port");

    let ports = default_listening_ports(&[child_pid]);
    assert!(ports.contains(&child_port), "expected {child_port} in {ports:?}");
    assert!(!ports.contains(&own_port), "inherited own port {own_port} must not appear in {ports:?}");
    drop(own_server);
}

#[test]
fn on_linux_canned_proc_filters_inherited_socket_inode() {
    let mut deps = FakeDeps::linux(
        Ok([TCP_HEADER, &tcp_row("0100007F:1435", "11", "0A"), &tcp_row("0100007F:0BB8", "12", "0A")].join("\n")),
        Ok(TCP_HEADER.to_owned()),
        BTreeMap::from([
            (999, Ok(vec!["socket:[11]".to_owned()])),
            (400, Ok(vec!["socket:[11]".to_owned(), "socket:[12]".to_owned()])),
        ]),
    );
    deps.self_pid = 999;
    let res = listening_sockets_by_process(&[400], &deps, false);
    assert_eq!(
        res,
        SocketsByProcess::Ok {
            by_pid: BTreeMap::from([(400, vec![SocketAddress { address: "127.0.0.1".to_owned(), port: 3000 }])]),
            incomplete: false,
        }
    );
}

/// ts: on Linux, an attach root whose subtree holds another user's unreadable process answers its rows with the failed read
#[test]
fn on_linux_an_attach_root_whose_subtree_holds_another_users_unreadable_process_answers_its_rows_with_failed_read() {
    let mut deps = FakeDeps::linux(
        Ok([TCP_HEADER, &tcp_row("0100007F:1435", "11", "0A")].join("\n")),
        Ok(TCP_HEADER.to_owned()),
        BTreeMap::from([(301, Ok(vec!["socket:[11]".to_owned()])), (302, Err(FsError::new("EACCES")))]),
    );
    deps.exec = Box::new(|_, _, _| ExecResult::Ok {
        stdout: "300 1 300 501\n301 300 300 501\n302 301 300 0\n".to_owned(),
        stderr: String::new(),
        exit_code: 0,
    });
    let res = read_job_sockets(&BTreeMap::new(), &deps, Some(&BTreeMap::from([("attach:r".to_owned(), 301)])));
    match res.get("attach:r") {
        Some(JobSockets::Err { rows: Some(rows), .. }) => {
            assert_eq!(
                rows,
                &vec![
                    ProcessRow { pid: 301, ppid: 300, pgid: 300, uid: 501, ident: None },
                    ProcessRow { pid: 302, ppid: 301, pgid: 300, uid: 0, ident: None },
                ]
            );
        }
        other => panic!("expected Err with rows, got {other:?}"),
    }
}

/// ts: processEnvironmentMarks on Linux reads each /proc/<pid>/environ and fails closed per process
#[test]
fn process_environment_marks_on_linux_reads_each_proc_environ_and_fails_closed_per_process() {
    let mut linux = FakeDeps::linux(Ok(TCP_HEADER.to_owned()), Ok(TCP_HEADER.to_owned()), BTreeMap::new());
    linux.read_file = Box::new(|file| {
        let pid: u32 = file.split('/').nth(2).unwrap().parse().unwrap();
        match pid {
            10 => Ok("PATH=/bin\0AIDEN_BACKGROUND_JOB=job_0badc0de\0".to_owned()),
            11 => Ok("PATH=/bin\0".to_owned()),
            12 => Err(FsError::new("EACCES")),
            _ => Err(FsError::new("ENOENT")),
        }
    });
    linux.exists = Box::new(|pid| pid != 13);
    assert_eq!(
        process_environment_marks(&[10, 11, 12, 13, 14], "AIDEN_BACKGROUND_JOB=", &linux),
        EnvironmentMarks::Ok {
            marked: BTreeSet::from([10]),
            unreadable: BTreeSet::from([12, 13, 14]),
            gone: BTreeSet::from([13]),
            changed: BTreeSet::new(),
        }
    );
}

/// ts: processEnvironmentMarks on macOS compares ps -E with plain ps, so an environment ps can't show is unreadable
#[test]
fn process_environment_marks_on_macos_compares_ps_e_with_plain_ps_so_unshown_env_is_unreadable() {
    let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let calls_ref = Arc::clone(&calls);
    let mut mac = FakeDeps::darwin();
    mac.exec = Box::new(move |file, args, _| {
        let mut row = vec![file.to_owned()];
        row.extend(args.iter().cloned());
        calls_ref.lock().unwrap().push(row);
        let shown = args.iter().any(|a| a == "-E");
        let stdout = if shown {
            "   10 node server.mjs PATH=/bin AIDEN_BACKGROUND_JOB=job_0badc0de\n   11 node server.mjs PATH=/bin HOME=/Users/me\n   12 sleep 30\n   13 node other.mjs PATH=/bin\n"
        } else {
            "   10 node server.mjs\n   11 node server.mjs\n   12 sleep 30\n   14 node new.mjs\n"
        };
        ExecResult::Ok { stdout: stdout.to_owned(), stderr: String::new(), exit_code: 0 }
    });
    assert_eq!(
        process_environment_marks(&[10, 11, 12, 13, 14], "AIDEN_BACKGROUND_JOB=", &mac),
        EnvironmentMarks::Ok {
            marked: BTreeSet::from([10]),
            unreadable: BTreeSet::from([12, 13, 14]),
            gone: BTreeSet::from([13]),
            changed: BTreeSet::new(),
        }
    );
    assert_eq!(calls.lock().unwrap().len(), 2, "two ps calls cover every pid");

    let mut torn = FakeDeps::darwin();
    torn.exec = Box::new(|_, args, _| {
        let shown = args.iter().any(|a| a == "-E");
        let stdout = if shown {
            "   11 node server.mjs PATH=/bin HOME=/Users/me\n   15 python3 -c wait PATH=/bin\n"
        } else {
            "   11 node server.mjs\n   15 python3 -c settled\n"
        };
        ExecResult::Ok { stdout: stdout.to_owned(), stderr: String::new(), exit_code: 0 }
    });
    assert_eq!(
        process_environment_marks(&[11, 15], "AIDEN_BACKGROUND_JOB=", &torn),
        EnvironmentMarks::Ok {
            marked: BTreeSet::new(),
            unreadable: BTreeSet::from([15]),
            gone: BTreeSet::new(),
            changed: BTreeSet::from([15]),
        }
    );

    let mut timeout = FakeDeps::darwin();
    timeout.exec = Box::new(|_, _, _| ExecResult::Err { reason: "timeout" });
    assert!(matches!(
        process_environment_marks(&[10], "AIDEN_BACKGROUND_JOB=", &timeout),
        EnvironmentMarks::Err { .. }
    ));
}
