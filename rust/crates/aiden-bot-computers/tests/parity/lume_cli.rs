//! port-of: main/services/bot-computers/lume-cli.test.ts

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use aiden_bot_computers::bounded_process::{BoundedProcessOptions, CancelToken, OverflowPolicy, run_bounded_process};
use aiden_bot_computers::lume_cli::{
    LumeCommand, LumeInvocation, LumeLinuxVm, LumeRun, RunLumeOptions, lume_args, lume_environment, run_lume,
};
use aiden_bot_computers::types::BotComputerErrorCode;
use aiden_bot_computers::vm_names::{BOT_COMPUTER_BASE_VM, bot_computer_vm_name, is_aiden_vm_name};

const STORAGE: &str = "/Users/person/Library/Application Support/Aiden Agent/bot-computers/vms";

fn option<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

/// ts: every operation names Aiden's storage; clone names it as source and destination
#[test]
fn every_operation_names_aiden_s_storage_clone_names_it_as_source_and_destination() {
    let bot_vm = bot_computer_vm_name("bot-ada").unwrap();
    let commands = [
        LumeCommand::Create {
            name: BOT_COMPUTER_BASE_VM.to_owned(),
            ipsw: "/tmp/restore.ipsw".to_owned(),
            unattended: "tahoe".to_owned(),
        },
        LumeCommand::Run(LumeRun {
            name: bot_vm.clone(),
            vnc_password: Some("Zq7Tn2Lw9Rk4Hm6X".to_owned()),
            shared_dir: "/Users/person/Bots/ada/Computer".to_owned(),
            log_file: None,
            mount: None,
            disk_path: None,
        }),
        LumeCommand::Get { name: bot_vm.clone() },
        LumeCommand::List,
        LumeCommand::Stop { name: bot_vm.clone(), force: false, timeout_seconds: None },
        LumeCommand::Delete { name: bot_vm.clone() },
        LumeCommand::Ssh {
            name: BOT_COMPUTER_BASE_VM.to_owned(),
            command: "uname -a".to_owned(),
            timeout_seconds: None,
        },
    ];
    for cmd in &commands {
        let args = lume_args(cmd, STORAGE).unwrap();
        assert_eq!(option(&args, "--storage"), Some(STORAGE));
    }
    let clone =
        lume_args(&LumeCommand::Clone { source: BOT_COMPUTER_BASE_VM.to_owned(), target: bot_vm }, STORAGE).unwrap();
    assert_eq!(option(&clone, "--source-storage"), Some(STORAGE));
    assert_eq!(option(&clone, "--dest-storage"), Some(STORAGE));
    assert!(!clone.iter().any(|a| a == "--storage"));
}

/// ts: run is detached and headless without host audio or clipboard devices, with the shared folder tagged read-write
#[test]
fn run_is_detached_and_headless_with_the_shared_folder_tagged_read_write() {
    let bot_vm = bot_computer_vm_name("bot-ada").unwrap();
    let args = lume_args(
        &LumeCommand::Run(LumeRun {
            name: bot_vm,
            vnc_password: Some("Zq7Tn2Lw9Rk4Hm6X".to_owned()),
            shared_dir: "/Users/person/Bots/ada/Computer".to_owned(),
            log_file: Some("/tmp/ada.log".to_owned()),
            mount: None,
            disk_path: None,
        }),
        STORAGE,
    )
    .unwrap();
    assert!(args.iter().any(|a| a == "--detach"));
    assert_eq!(option(&args, "--display"), Some("none"));
    assert_eq!(option(&args, "--shared-dir"), Some("/Users/person/Bots/ada/Computer:rw"));
    assert_eq!(option(&args, "--log-file"), Some("/tmp/ada.log"));
}

/// ts: delete always passes --force and ssh puts its options before the VM name
#[test]
fn delete_always_passes_force_and_ssh_puts_its_options_before_the_vm_name() {
    let bot_vm = bot_computer_vm_name("bot-ada").unwrap();
    assert!(lume_args(&LumeCommand::Delete { name: bot_vm.clone() }, STORAGE).unwrap().iter().any(|a| a == "--force"));
    let ssh = lume_args(
        &LumeCommand::Ssh { name: bot_vm.clone(), command: "echo hi; ls ~".to_owned(), timeout_seconds: Some(20) },
        STORAGE,
    )
    .unwrap();
    assert_eq!(&ssh[ssh.len() - 2..], &[bot_vm, "echo hi; ls ~".to_owned()]);
    assert_eq!(option(&ssh, "--timeout"), Some("20"));
}

/// ts: a shared folder with a colon, a relative path or a foreign VM name is refused
#[test]
fn a_shared_folder_with_a_colon_a_relative_path_or_a_foreign_vm_name_is_refused() {
    let bot_vm = bot_computer_vm_name("bot-ada").unwrap();
    let cases = [
        (
            LumeCommand::Run(LumeRun {
                name: bot_vm.clone(),
                vnc_password: Some("Zq7Tn2Lw9Rk4Hm6X".to_owned()),
                shared_dir: "/Users/person/a:b/Computer".to_owned(),
                log_file: None,
                mount: None,
                disk_path: None,
            }),
            STORAGE,
        ),
        (
            LumeCommand::Run(LumeRun {
                name: bot_vm,
                vnc_password: Some("Zq7Tn2Lw9Rk4Hm6X".to_owned()),
                shared_dir: "relative/Computer".to_owned(),
                log_file: None,
                mount: None,
                disk_path: None,
            }),
            STORAGE,
        ),
        (LumeCommand::Get { name: "my-own-vm".to_owned() }, STORAGE),
        (
            LumeCommand::Run(LumeRun {
                name: "macos-sequoia:latest".to_owned(),
                vnc_password: Some("Zq7Tn2Lw9Rk4Hm6X".to_owned()),
                shared_dir: "/tmp/x".to_owned(),
                log_file: None,
                mount: None,
                disk_path: None,
            }),
            STORAGE,
        ),
        (
            LumeCommand::Create {
                name: BOT_COMPUTER_BASE_VM.to_owned(),
                ipsw: "latest".to_owned(),
                unattended: "tahoe".to_owned(),
            },
            STORAGE,
        ),
        (LumeCommand::List, "relative/vms"),
    ];
    for (cmd, store) in cases {
        let err = lume_args(&cmd, store).unwrap_err();
        assert_eq!(err.code, BotComputerErrorCode::Invalid);
    }
}

/// ts: VM names hash the Bot id and never carry it
#[test]
fn vm_names_hash_the_bot_id_and_never_carry_it() {
    let name = bot_computer_vm_name("bot:with/odd~chars").unwrap();
    assert!(is_aiden_vm_name(&name));
    assert_eq!(name, bot_computer_vm_name("bot:with/odd~chars").unwrap());
    assert_ne!(name, bot_computer_vm_name("bot:with/odd~chars2").unwrap());
    assert!(is_aiden_vm_name(BOT_COMPUTER_BASE_VM));
    assert!(!is_aiden_vm_name("aiden-bot-XYZ"));
}

/// ts: the environment is an allowlist with privacy switches and an isolated home
#[test]
fn the_environment_is_an_allowlist_with_privacy_switches_and_an_isolated_home() {
    let mut base = BTreeMap::new();
    for (k, v) in [
        ("PATH", "/opt/homebrew/bin:/usr/bin"),
        ("HOME", "/Users/person"),
        ("LANG", "en_GB.UTF-8"),
        ("LC_ALL", "en_GB.UTF-8"),
        ("TMPDIR", "/var/folders/x"),
        ("USER", "person"),
        ("SSH_AUTH_SOCK", "/tmp/agent.sock"),
        ("LUME_TELEMETRY_ENABLED", "true"),
        ("GITHUB_TOKEN", "ghp_secret"),
        ("NODE_OPTIONS", "--inspect"),
    ] {
        base.insert(k.to_owned(), v.to_owned());
    }
    let home = "/Users/person/Library/Application Support/Aiden Agent/bot-computers/home";
    let env = lume_environment(&base, home).unwrap();
    assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin:/bin:/usr/sbin:/sbin"));
    assert_eq!(env.get("LUME_TELEMETRY_ENABLED").map(String::as_str), Some("false"));
    assert_eq!(env.get("LUME_UPDATE_CHECK").map(String::as_str), Some("false"));
    assert_eq!(env.get("DO_NOT_TRACK").map(String::as_str), Some("1"));
    assert_eq!(env.get("HOME").map(String::as_str), Some(home));
    assert!(env.get("XDG_CONFIG_HOME").unwrap().starts_with(home));
    assert_eq!(env.get("LANG").map(String::as_str), Some("en_GB.UTF-8"));
    assert_eq!(env.get("LC_ALL").map(String::as_str), Some("en_GB.UTF-8"));
    for leaked in ["SSH_AUTH_SOCK", "GITHUB_TOKEN", "NODE_OPTIONS"] {
        assert!(!env.contains_key(leaked), "{leaked}");
    }
    for v in env.values() {
        assert!(!v.starts_with("/Users/person/."), "{v}");
    }
}

/// ts: runLume spawns the fixed invocation and returns a failing exit as a result
#[tokio::test]
async fn run_lume_spawns_the_fixed_invocation_and_returns_a_failing_exit_as_a_result() {
    let dir = tempfile::tempdir().unwrap();
    let bot_vm = bot_computer_vm_name("bot-ada").unwrap();
    let script = dir.path().join("fake-lume.sh");
    let log = dir.path().join("calls.log");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s|%s\\n' \"$LUME_TELEMETRY_ENABLED\" \"$*\" >> '{}'\necho 'Error: Virtual machine not found' >&2\nexit 1\n",
            log.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let env = lume_environment(&BTreeMap::new(), &dir.path().join("home").to_string_lossy()).unwrap();
    let res = run_lume(
        &LumeInvocation { command: "/bin/sh".to_owned(), prefix_args: vec![script.to_string_lossy().into_owned()] },
        &LumeCommand::Get { name: bot_vm },
        RunLumeOptions {
            storage: dir.path().join("vms").to_string_lossy().into_owned(),
            env: env.clone(),
            cancel: None,
            timeout_ms: 10_000,
            max_stdout_bytes: 1024 * 1024,
            on_spawn: None,
            kill_on_abort: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(res.exit_code, Some(1));
    assert!(res.stderr.contains("Virtual machine not found"));
    let logged = std::fs::read_to_string(&log).unwrap();
    assert!(logged.starts_with("false|"));
    assert!(logged.contains("--storage"));

    let mut bad_env = env;
    bad_env.insert("LUME_TELEMETRY_ENABLED".to_owned(), "true".to_owned());
    let err = run_lume(
        &LumeInvocation { command: "/bin/sh".to_owned(), prefix_args: vec![] },
        &LumeCommand::List,
        RunLumeOptions {
            storage: dir.path().join("vms").to_string_lossy().into_owned(),
            env: bad_env,
            cancel: None,
            timeout_ms: 10_000,
            max_stdout_bytes: 1024 * 1024,
            on_spawn: None,
            kill_on_abort: false,
        },
    )
    .await
    .unwrap_err();
    assert!(err.message.contains("telemetry"));
}

/// ts: output past the cap ends the child, and a hung child is killed at its timeout
#[tokio::test]
async fn output_past_the_cap_ends_the_child_and_a_hung_child_is_killed_at_its_timeout() {
    let err = run_bounded_process(
        "/bin/sh",
        &["-c".to_owned(), "dd if=/dev/zero bs=4096 count=16 2>/dev/null | tr '\\0' 'x'".to_owned()],
        BoundedProcessOptions {
            timeout_ms: 10_000,
            max_stdout_bytes: 1024,
            overflow: OverflowPolicy::Fail,
            ..BoundedProcessOptions::default()
        },
    )
    .await
    .unwrap_err();
    assert!(err.message.contains("too much output"));

    let truncated = run_bounded_process(
        "/bin/sh",
        &["-c".to_owned(), "dd if=/dev/zero bs=1024 count=5 2>/dev/null | tr '\\0' 'y'".to_owned()],
        BoundedProcessOptions {
            timeout_ms: 10_000,
            max_stdout_bytes: 100,
            overflow: OverflowPolicy::Truncate,
            ..BoundedProcessOptions::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(truncated.stdout.len(), 100);
    assert!(truncated.truncated);

    let started = tokio::time::Instant::now();
    let res = run_bounded_process(
        "/bin/sh",
        &["-c".to_owned(), "trap '' TERM; sleep 10".to_owned()],
        BoundedProcessOptions { timeout_ms: 250, ..BoundedProcessOptions::default() },
    )
    .await
    .unwrap();
    assert!(res.timed_out);
    assert!(started.elapsed() < Duration::from_secs(5));

    let cancel = CancelToken::new();
    let cancel_bg = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel_bg.cancel();
    });
    let err = run_bounded_process(
        "/bin/sh",
        &["-c".to_owned(), "sleep 10".to_owned()],
        BoundedProcessOptions { timeout_ms: 10_000, cancel: Some(cancel), ..BoundedProcessOptions::default() },
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, BotComputerErrorCode::Cancelled);
}

/// ts: killOnAbort ends a cancelled child at once, so one that handles TERM does nothing more
#[tokio::test]
async fn kill_on_abort_ends_a_cancelled_child_at_once_so_one_that_handles_term_does_nothing_more() {
    let dir = tempfile::tempdir().unwrap();
    let ready = dir.path().join("ready");
    let launched = dir.path().join("launched");
    let cancel = CancelToken::new();
    let cancel_bg = cancel.clone();
    let ready_bg = ready.clone();
    tokio::spawn(async move {
        while !ready_bg.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel_bg.cancel();
    });
    let script =
        format!("trap '' TERM; touch '{}'; sleep 0.3; touch '{}'; sleep 10", ready.display(), launched.display());
    let err = run_bounded_process(
        "/bin/sh",
        &["-c".to_owned(), script],
        BoundedProcessOptions {
            timeout_ms: 10_000,
            cancel: Some(cancel),
            kill_on_abort: true,
            ..BoundedProcessOptions::default()
        },
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, BotComputerErrorCode::Cancelled);
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert!(!launched.exists());
}

/// ts: onSpawn hears that the executable started, and never fires for one that couldn't be started
#[tokio::test]
async fn on_spawn_hears_that_the_executable_started_and_never_fires_for_one_that_couldn_t_be_started() {
    let dir = tempfile::tempdir().unwrap();
    let spawned = Arc::new(AtomicUsize::new(0));
    let cb_count = Arc::clone(&spawned);
    let on_spawn: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        cb_count.fetch_add(1, Ordering::SeqCst);
    });
    let ran = run_bounded_process(
        "/bin/sh",
        &["-c".to_owned(), "exit 3".to_owned()],
        BoundedProcessOptions {
            timeout_ms: 10_000,
            on_spawn: Some(Arc::clone(&on_spawn)),
            ..BoundedProcessOptions::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(ran.exit_code, Some(3));
    assert_eq!(spawned.load(Ordering::SeqCst), 1);

    let missing = dir.path().join("missing-lume");
    let err = run_bounded_process(
        &missing.to_string_lossy(),
        &[],
        BoundedProcessOptions { timeout_ms: 10_000, on_spawn: Some(on_spawn), ..BoundedProcessOptions::default() },
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, BotComputerErrorCode::LumeFailed);
    assert!(err.message.contains("is missing"));
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
}

#[test]
fn a_linux_create_sizes_the_vm_and_a_run_without_a_password_turns_lume_s_screen_server_off() {
    let vm = LumeLinuxVm {
        name: BOT_COMPUTER_BASE_VM.to_owned(),
        cpu: Some(2),
        memory_gb: Some(4),
        disk_size_gb: Some(40),
        display: Some("1280x800".to_owned()),
    };
    let args = lume_args(&LumeCommand::CreateLinux(vm.clone()), STORAGE).unwrap();
    assert_eq!(option(&args, "--os"), Some("linux"));
    assert_eq!(option(&args, "--cpu"), Some("2"));
    assert_eq!(option(&args, "--memory"), Some("4GB"));
    assert_eq!(option(&args, "--disk-size"), Some("40GB"));
    assert_eq!(option(&args, "--display"), Some("1280x800"));
    assert!(!args.iter().any(|arg| arg == "--ipsw" || arg == "--unattended"));
    for refused in [
        LumeLinuxVm { cpu: Some(0), ..vm.clone() },
        LumeLinuxVm { memory_gb: Some(1), ..vm.clone() },
        LumeLinuxVm { disk_size_gb: Some(9), ..vm.clone() },
        LumeLinuxVm { display: Some("wide".to_owned()), ..vm },
    ] {
        let error = lume_args(&LumeCommand::CreateLinux(refused.clone()), STORAGE).unwrap_err();
        assert_eq!(error.code, BotComputerErrorCode::Invalid, "{refused:?}");
    }

    let run = LumeRun {
        name: BOT_COMPUTER_BASE_VM.to_owned(),
        vnc_password: None,
        shared_dir: "/tmp/shared".to_owned(),
        log_file: None,
        mount: Some("/tmp/seed.iso".to_owned()),
        disk_path: None,
    };
    let args = lume_args(&LumeCommand::Run(run.clone()), STORAGE).unwrap();
    assert_eq!(option(&args, "--vnc"), Some("disabled"));
    assert_eq!(option(&args, "--mount"), Some("/tmp/seed.iso"));
    assert!(!args.iter().any(|arg| arg == "--vnc-password"));
    let relative = LumeRun { mount: Some("seed.iso".to_owned()), ..run };
    assert_eq!(lume_args(&LumeCommand::Run(relative), STORAGE).unwrap_err().code, BotComputerErrorCode::Invalid);
}
