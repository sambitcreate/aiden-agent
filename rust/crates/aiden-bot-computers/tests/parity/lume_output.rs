//! port-of: main/services/bot-computers/lume-output.test.ts

use std::path::Path;

use aiden_bot_computers::lume_output::{
    LumeErrorKind, LumeVmInfo, LumeVmOs, LumeVmState, LumeVncEndpoint, classify_lume_error, is_loopback_host,
    parse_lume_vm_info, parse_lume_vm_list,
};

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../main/services/bot-computers/fixtures").join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("missing fixture {}: {e}", path.display()))
}

/// ts: a running VM reports its IP and loopback VNC endpoint, never its password
#[test]
fn a_running_vm_reports_its_ip_and_loopback_vnc_endpoint_never_its_password() {
    let info = parse_lume_vm_info(&fixture("lume-get-running.json")).unwrap();
    assert_eq!(
        info,
        LumeVmInfo {
            name: "aiden-bot-5d41402abc4b2a76".to_owned(),
            os: Some(LumeVmOs::MacOs),
            state: LumeVmState::Running,
            ip: Some("192.168.64.7".to_owned()),
            ssh_available: Some(true),
            vnc: Some(LumeVncEndpoint { host: "127.0.0.1".to_owned(), port: 62295 }),
            stale: None,
            disk_allocated_bytes: Some(31_138_512_896),
        }
    );
    assert!(!serde_json::to_string(&info).unwrap().contains("Zq7Tn2"));
}

/// ts: a stopped VM has no address or screen
#[test]
fn a_stopped_vm_has_no_address_or_screen() {
    assert_eq!(
        parse_lume_vm_info(&fixture("lume-get-stopped.json")).unwrap(),
        LumeVmInfo {
            name: "aiden-bot-5d41402abc4b2a76".to_owned(),
            os: Some(LumeVmOs::MacOs),
            state: LumeVmState::Stopped,
            ip: None,
            vnc: None,
            stale: None,
            ssh_available: None,
            disk_allocated_bytes: Some(31_138_512_896),
        }
    );
}

/// ts: ls lists every VM and marks an interrupted create as stale
#[test]
fn ls_lists_every_vm_and_marks_an_interrupted_create_as_stale() {
    let list = parse_lume_vm_list(&fixture("lume-ls.json")).unwrap();
    let summary: Vec<(&str, LumeVmState, bool)> =
        list.iter().map(|i| (i.name.as_str(), i.state, i.stale.unwrap_or(false))).collect();
    assert_eq!(
        summary,
        vec![
            ("aiden-base", LumeVmState::Stopped, false),
            ("aiden-bot-5d41402abc4b2a76", LumeVmState::Running, false),
            ("aiden-bot-7d793037a0760186", LumeVmState::Provisioning, true),
        ]
    );
}

/// ts: log lines Lume prints to stdout before the JSON are skipped
#[test]
fn log_lines_lume_prints_to_stdout_before_the_json_are_skipped() {
    let noisy = format!(
        "[2026-10-21T09:14:03Z] ERROR: Failed to get disk size name=aiden-base error=x\n{}",
        fixture("lume-get-stopped.json")
    );
    assert_eq!(parse_lume_vm_info(&noisy).unwrap().state, LumeVmState::Stopped);
    assert!(parse_lume_vm_list("No virtual machines found in storage '/tmp/vms'\n").unwrap().is_empty());
    assert!(parse_lume_vm_info("not json").unwrap_err().contains("can't read"));
}

/// ts: errors map to the VM limit, low disk, a missing VM, a stale VM, or a stopped one
#[test]
fn errors_map_to_the_vm_limit_a_missing_vm_a_stale_vm_or_a_stopped_one() {
    assert_eq!(classify_lume_error(&fixture("lume-error-vm-limit.txt"), Some(1)), LumeErrorKind::VmLimit);
    assert_eq!(classify_lume_error(&fixture("lume-error-not-found.txt"), Some(1)), LumeErrorKind::NotFound);
    assert_eq!(classify_lume_error("Error: VM 'aiden-base' not found\n", Some(1)), LumeErrorKind::NotFound);
    assert_eq!(
        classify_lume_error("Error: Virtual machine is still being provisioned: aiden-base\n", Some(1)),
        LumeErrorKind::Stale
    );
    assert_eq!(
        classify_lume_error("Error: Virtual machine not running: aiden-base\n", Some(1)),
        LumeErrorKind::NotRunning
    );
    assert_eq!(classify_lume_error("Error: Disk full\n", Some(1)), LumeErrorKind::Other);
    assert_eq!(
        classify_lume_error("Error: Not enough free space on host volume /Users\n", Some(1)),
        LumeErrorKind::LowDisk
    );
    assert_eq!(
        classify_lume_error("Error: host limit of 2 running macOS guests reached\n", Some(1)),
        LumeErrorKind::VmLimit
    );
    assert_eq!(classify_lume_error(&fixture("lume-error-vm-limit.txt"), Some(0)), LumeErrorKind::Other);
}

/// ts: only loopback hosts count as private (G22)
#[test]
fn only_loopback_hosts_count_as_private_g22() {
    for host in ["127.0.0.1", "::1", "[::1]", "localhost"] {
        assert!(is_loopback_host(host), "{host}");
    }
    for host in ["192.168.1.20", "0.0.0.0", "10.0.0.5", "fe80::1"] {
        assert!(!is_loopback_host(host), "{host}");
    }
}
