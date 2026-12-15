//! port-of: main/services/bot-computers/ssh.test.ts

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_computers::bounded_process::{BoundedProcessOptions, BoundedProcessResult, OverflowPolicy};
use aiden_bot_computers::ssh::{
    BOT_COMPUTER_HOST_KEY_ALIAS, GuestCommandOptions, GuestSshTarget, ProcessRunner, ensure_key_pair,
    guest_remote_command, guest_ssh_args, guest_ssh_environment, guest_ssh_paths, parse_public_key, run_guest_command,
    write_known_host,
};
use aiden_bot_computers::types::{BotComputerError, BotComputerGuestCommandResult};
use async_trait::async_trait;

const ROOT: &str = "/Users/person/Library/Application Support/Aiden Agent/bot-computers";
const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKfakeHostKeyForAidenBotComputerTests0123456789";

fn parse_opts(args: &[String]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut i = 0;
    while i + 1 < args.len() {
        if args[i] == "-o"
            && let Some((k, v)) = args[i + 1].split_once('=')
        {
            map.insert(k.to_owned(), v.to_owned());
        }
        i += 1;
    }
    map
}

/// ts: system ssh ignores user config and agents and trusts only the pinned host key
#[test]
fn system_ssh_ignores_user_config_and_agents_and_trusts_only_the_pinned_host_key() {
    let paths = guest_ssh_paths(Path::new(ROOT));
    let args = guest_ssh_args(&GuestSshTarget { host: "192.168.64.7".to_owned(), user: "lume".to_owned() }, &paths, 10)
        .unwrap();
    assert_eq!(&args[..2], &["-F", "/dev/null"]);
    let i_pos = args.iter().position(|a| a == "-i").unwrap();
    assert_eq!(args[i_pos + 1], paths.private_key.to_string_lossy());
    let opts = parse_opts(&args);
    assert_eq!(
        opts.get("UserKnownHostsFile").map(String::as_str),
        Some(format!("\"{}\"", paths.known_hosts.display()).as_str())
    );
    assert_eq!(opts.get("GlobalKnownHostsFile").map(String::as_str), Some("/dev/null"));
    assert_eq!(opts.get("StrictHostKeyChecking").map(String::as_str), Some("yes"));
    assert_eq!(opts.get("HostKeyAlias").map(String::as_str), Some(BOT_COMPUTER_HOST_KEY_ALIAS));
    assert_eq!(opts.get("BatchMode").map(String::as_str), Some("yes"));
    assert_eq!(opts.get("PasswordAuthentication").map(String::as_str), Some("no"));
    assert_eq!(opts.get("ForwardAgent").map(String::as_str), Some("no"));
    assert_eq!(opts.get("ClearAllForwardings").map(String::as_str), Some("yes"));
    assert_eq!(opts.get("IdentitiesOnly").map(String::as_str), Some("yes"));
    assert_eq!(&args[args.len() - 2..], &["--", "192.168.64.7"]);
    assert!(
        guest_ssh_args(
            &GuestSshTarget { host: "evil.example -oProxyCommand=x".to_owned(), user: "lume".to_owned() },
            &paths,
            10,
        )
        .is_err()
    );
}

/// ts: the ssh environment drops the agent socket
#[test]
fn the_ssh_environment_drops_the_agent_socket() {
    let mut base = BTreeMap::new();
    base.insert("SSH_AUTH_SOCK".to_owned(), "/tmp/agent".to_owned());
    base.insert("HOME".to_owned(), "/Users/person".to_owned());
    base.insert("LANG".to_owned(), "C".to_owned());
    base.insert("PATH".to_owned(), "/opt/bin".to_owned());
    let home = Path::new(ROOT).join("home");
    let env = guest_ssh_environment(&base, &home);
    assert!(!env.contains_key("SSH_AUTH_SOCK"));
    assert_eq!(env.get("HOME").map(String::as_str), Some(home.to_string_lossy().as_ref()));
    assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin:/bin:/usr/sbin:/sbin"));
    assert_eq!(env.get("LANG").map(String::as_str), Some("C"));
}

/// ts: the remote side runs under a perl alarm and survives hostile quoting
#[test]
fn the_remote_side_runs_under_a_perl_alarm_and_survives_hostile_quoting() {
    let command = r#"echo 'it'"'"'s'; rm -rf "$HOME/x" && printf '%s' "$(id)""#;
    let remote = guest_remote_command(command, 2_500).unwrap();
    assert!(remote.starts_with("perl -e 'alarm 3; exec @ARGV' /bin/sh -c '"));
    let prefix = "perl -e 'alarm 3; exec @ARGV' /bin/sh -c ";
    let rest = remote.strip_prefix(prefix).unwrap();
    let echoed = Command::new("/bin/sh").args(["-c", &format!("printf %s {rest}")]).output().unwrap();
    assert_eq!(String::from_utf8(echoed.stdout).unwrap(), command);
}

struct RecordingRunner {
    calls: Arc<Mutex<Vec<(String, Vec<String>, Option<String>, usize, OverflowPolicy)>>>,
    delay_ms: u64,
    exit_code: Option<i32>,
    stdout: String,
    truncated: bool,
}

#[async_trait]
impl ProcessRunner for RecordingRunner {
    async fn run(
        &self,
        command: &str,
        args: &[String],
        options: BoundedProcessOptions,
    ) -> Result<BoundedProcessResult, BotComputerError> {
        self.calls.lock().unwrap().push((
            command.to_owned(),
            args.to_vec(),
            options.stdin.clone(),
            options.max_stdout_bytes,
            options.overflow,
        ));
        if self.delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(self.delay_ms)).await;
        }
        Ok(BoundedProcessResult {
            exit_code: self.exit_code,
            stdout: self.stdout.clone(),
            stderr: String::new(),
            truncated: self.truncated,
            timed_out: false,
        })
    }
}

/// ts: a guest command passes secrets on stdin, bounds output, and reports the remote alarm as a timeout
#[tokio::test]
async fn a_guest_command_passes_secrets_on_stdin_bounds_output_and_reports_the_remote_alarm_as_a_timeout() {
    let paths = guest_ssh_paths(Path::new(ROOT));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let runner = RecordingRunner {
        calls: Arc::clone(&calls),
        delay_ms: 60,
        exit_code: Some(142),
        stdout: "partial".to_owned(),
        truncated: true,
    };
    let res = run_guest_command(
        &GuestSshTarget { host: "192.168.64.7".to_owned(), user: "lume".to_owned() },
        "sleep 100",
        GuestCommandOptions {
            timeout_ms: 40,
            max_output_bytes: 64,
            cancel: None,
            stdin: Some("secret\n".to_owned()),
            stdin_file: None,
        },
        &paths,
        BTreeMap::new(),
        None,
        &runner,
    )
    .await
    .unwrap();
    assert_eq!(
        res,
        BotComputerGuestCommandResult {
            exit_code: Some(142),
            stdout: "partial".to_owned(),
            stderr: String::new(),
            truncated: true,
            timed_out: true,
        }
    );
    {
        let recorded = calls.lock().unwrap();
        assert_eq!(recorded[0].0, "/usr/bin/ssh");
        assert_eq!(recorded[0].2.as_deref(), Some("secret\n"));
        assert_eq!(recorded[0].3, 64);
        assert_eq!(recorded[0].4, OverflowPolicy::Truncate);
        assert!(!recorded[0].1.iter().any(|a| a.contains("secret")));
    }

    assert!(
        run_guest_command(
            &GuestSshTarget { host: "192.168.64.7".to_owned(), user: "lume".to_owned() },
            "true",
            GuestCommandOptions { timeout_ms: 0, max_output_bytes: 64, cancel: None, stdin: None, stdin_file: None },
            &paths,
            BTreeMap::new(),
            None,
            &runner,
        )
        .await
        .is_err()
    );
}

/// ts: whether a guest command timed out comes from Aiden's own clock, whatever exit status ssh reports
#[tokio::test]
async fn whether_a_guest_command_timed_out_comes_from_aiden_s_own_clock_whatever_exit_status_ssh_reports() {
    let paths = guest_ssh_paths(Path::new(ROOT));
    let target = GuestSshTarget { host: "192.168.64.7".to_owned(), user: "lume".to_owned() };
    let check = |delay_ms: u64, exit_code: Option<i32>| {
        let paths = paths.clone();
        let target = target.clone();
        async move {
            let runner = RecordingRunner {
                calls: Arc::new(Mutex::new(Vec::new())),
                delay_ms,
                exit_code,
                stdout: String::new(),
                truncated: false,
            };
            run_guest_command(
                &target,
                "sleep 100",
                GuestCommandOptions {
                    timeout_ms: 40,
                    max_output_bytes: 64,
                    cancel: None,
                    stdin: None,
                    stdin_file: None,
                },
                &paths,
                BTreeMap::new(),
                None,
                &runner,
            )
            .await
            .unwrap()
            .timed_out
        }
    };
    assert!(check(60, Some(255)).await);
    assert!(check(60, None).await);
    assert!(check(60, Some(142)).await);
    assert!(!check(0, Some(255)).await);
    assert!(!check(0, Some(142)).await);
    assert!(!check(0, Some(1)).await);
    assert!(!check(60, Some(0)).await);
}

/// ts: the key pair is made once with ssh-keygen and kept owner-only
#[tokio::test]
async fn the_key_pair_is_made_once_with_ssh_keygen_and_kept_owner_only() {
    struct FakeKeygen {
        made: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl ProcessRunner for FakeKeygen {
        async fn run(
            &self,
            command: &str,
            args: &[String],
            _options: BoundedProcessOptions,
        ) -> Result<BoundedProcessResult, BotComputerError> {
            self.made.fetch_add(1, Ordering::SeqCst);
            assert_eq!(command, "/usr/bin/ssh-keygen");
            assert_eq!(&args[..5], &["-q", "-t", "ed25519", "-N", ""]);
            let f_pos = args.iter().position(|a| a == "-f").unwrap();
            let file = &args[f_pos + 1];
            std::fs::write(file, "PRIVATE").unwrap();
            std::fs::write(format!("{file}.pub"), format!("{KEY} aiden-bot-computer\n")).unwrap();
            Ok(BoundedProcessResult {
                exit_code: Some(0),
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                timed_out: false,
            })
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let local = guest_ssh_paths(dir.path());
    let made = Arc::new(AtomicUsize::new(0));
    let runner = FakeKeygen { made: Arc::clone(&made) };
    assert_eq!(ensure_key_pair(&local, BTreeMap::new(), None, &runner, None).await.unwrap(), KEY);
    assert_eq!(ensure_key_pair(&local, BTreeMap::new(), None, &runner, None).await.unwrap(), KEY);
    assert_eq!(made.load(Ordering::SeqCst), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(std::fs::metadata(&local.private_key).unwrap().permissions().mode() & 0o777, 0o600);
    }

    write_known_host(&local, &format!("{KEY} root@guest")).unwrap();
    assert_eq!(std::fs::read_to_string(&local.known_hosts).unwrap(), format!("{BOT_COMPUTER_HOST_KEY_ALIAS} {KEY}\n"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(std::fs::metadata(&local.known_hosts).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert!(parse_public_key("ssh-rsa AAAA").is_err());
}
