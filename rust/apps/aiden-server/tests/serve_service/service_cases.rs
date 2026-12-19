//! port-of: packages/cli/tests/service.test.mjs

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::EnvSnapshot;
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::tailscale::ConnectionStatus;
use aiden_server::reachability::{
    NetworkQuestion, RemoteNetwork, RemoteTransportService, RemoteTransportStatus, ServerReachability, TailscaleFacts,
    TailscaleStatusSource, lookup_user_by_uid, parse_dscacheutil_user_for_uid, parse_passwd_entry_for_uid,
    set_remote_network,
};
use aiden_server::serve_analytics::{read_server_analytics_state, telemetry_command};
use aiden_server::serve_lifetime::pid_alive;
use aiden_server::service::{
    CommandOutput, InstallFlags, LAUNCHD_LABEL, NetworkChoiceSources, OfflineRouteRelease, SERVER_ANALYTICS_NOTICE,
    ServerAnalyticsContext, ServerStderr, ServiceCommandOptions, ServiceHost, ServiceLaunch, ServiceManager,
    ServiceRunner, ServiceSignal, acquire_lease, allow_tailscale_operator_with_io, ask_network_io, choose_network,
    install_service, launchd_plist, lease_guard_path, parse_install_flags, reachable_network, release_tailscale_route,
    saved_network, server_analytics_context, service_command, service_file, service_status, system_host_with_env,
    systemd_unit, uninstall_service,
};
use regex::Regex;
use tempfile::TempDir;

fn base_launch() -> ServiceLaunch {
    ServiceLaunch {
        node: "/opt/node 22/bin/node".to_owned(),
        entry: r#"/home/sam/my "aiden"/packages/cli/dist/app/cli.js"#.to_owned(),
        agent_dir: "/home/sam/.aiden/agent 100%".to_owned(),
        path: "/usr/local/bin:/usr/bin:/bin:/home/sam/$bin".to_owned(),
    }
}

type AnswerFn = Arc<dyn Fn(&[String]) -> CommandOutput + Send + Sync>;

struct FakeHost {
    _tmp: TempDir,
    host: ServiceHost,
    calls: Arc<Mutex<Vec<String>>>,
    home: PathBuf,
    local: ServiceLaunch,
}

fn fake_host(platform: &str, answers: Vec<(&'static str, AnswerFn)>) -> FakeHost {
    let tmp = tempfile::Builder::new().prefix("aiden-service-").tempdir().unwrap();
    let home = tmp.path().to_path_buf();
    let calls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let calls_run = Arc::clone(&calls);
    let run: ServiceRunner = Arc::new(move |command, args| {
        let mut parts = Vec::with_capacity(args.len() + 1);
        parts.push(command.to_owned());
        parts.extend(args.iter().cloned());
        let line = parts.join(" ");
        let snapshot = {
            let mut guard = calls_run.lock().unwrap();
            guard.push(line.clone());
            guard.clone()
        };
        if let Some((_, answer)) = answers.iter().find(|(prefix, _)| line.starts_with(prefix)) {
            return answer(&snapshot);
        }
        if line.starts_with("systemctl --user show") {
            return CommandOutput { status: Some(0), stdout: "not-found\n".to_owned(), stderr: String::new() };
        }
        if line.starts_with("launchctl print") {
            return CommandOutput {
                status: Some(113),
                stdout: String::new(),
                stderr: format!("Could not find service \"{LAUNCHD_LABEL}\""),
            };
        }
        CommandOutput { status: Some(0), stdout: String::new(), stderr: String::new() }
    });
    let mut local = base_launch();
    local.agent_dir = home.join("fresh profile").join("agent").to_string_lossy().into_owned();
    let host = ServiceHost {
        platform: platform.to_owned(),
        home: home.clone(),
        uid: 501,
        user: "sam".to_owned(),
        xdg_config_home: None,
        lease_home: None,
        run,
        read_process_environment: None,
    };
    FakeHost { _tmp: tmp, host, calls, home, local }
}

fn const_answer(output: CommandOutput) -> AnswerFn {
    Arc::new(move |_| output.clone())
}

fn ok_stdout(stdout: &str) -> AnswerFn {
    const_answer(CommandOutput { status: Some(0), stdout: stdout.to_owned(), stderr: String::new() })
}

fn temp_entry_js() -> (TempDir, PathBuf) {
    let dir = tempfile::Builder::new().prefix("aiden-service-entry-").tempdir().unwrap();
    let entry = dir.path().join("cli.js");
    fs::write(&entry, "").unwrap();
    (dir, entry)
}

fn create_private_dir(path: &Path) {
    fs::create_dir_all(path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

struct RecordingStderr {
    on_write: Arc<dyn Fn(&str) + Send + Sync>,
    tty: bool,
}

impl ServerStderr for RecordingStderr {
    fn write(&self, text: &str) {
        (self.on_write)(text);
    }

    fn is_tty(&self) -> bool {
        self.tty
    }
}

/// ts: service install shows the usage-data notice before the service starts, and bad flags show none
#[tokio::test]
async fn service_install_shows_usage_data_notice_before_service_starts_and_bad_flags_show_none() {
    let fake = fake_host("linux", vec![("loginctl show-user", ok_stdout("yes\n"))]);
    let entry = fake.home.join("cli.js");
    fs::write(&entry, "").unwrap();
    create_private_dir(Path::new(&fake.local.agent_dir));

    let notices: Arc<Mutex<Vec<(String, usize)>>> = Arc::new(Mutex::new(Vec::new()));
    let notices_cb = Arc::clone(&notices);
    let calls_cb = Arc::clone(&fake.calls);
    let analytics = ServerAnalyticsContext {
        agent_dir: PathBuf::from(&fake.local.agent_dir),
        app_dir: fake.home.clone(),
        env: EnvSnapshot::from_pairs(std::iter::empty::<(String, String)>()),
        stderr: Arc::new(RecordingStderr {
            on_write: Arc::new(move |text| {
                let service_calls = calls_cb.lock().unwrap().len();
                notices_cb.lock().unwrap().push((text.to_owned(), service_calls));
            }),
            tty: false,
        }),
        build_config: None,
        create_transport: Some(Arc::new(|_| Err("service install never sends".to_owned()))),
        poster: None,
        now: Some(Arc::new(|| 1_700_000_000_000)),
        random_uuid: None,
        crash_host: None,
        crash_flush_cap_ms: None,
        exit_flush_cap_ms: None,
        opt_out_cap_ms: None,
        rethrow: None,
    };

    let make_opts = || ServiceCommandOptions {
        ready: Some(Arc::new(|_, _| Box::pin(async { true }))),
        remote: Some(Arc::new(|_| Box::pin(async { Ok(serde_json::json!({})) }))),
        pair: Some(Arc::new(|_, _| Box::pin(async { None }))),
        tty: Some(false),
        analytics: Some(analytics.clone()),
        cli_entry: Some(entry.clone()),
        out: Some(Arc::new(|_| {})),
        err: Some(Arc::new(|_| {})),
        ..Default::default()
    };

    assert!(
        service_command(Path::new(&fake.local.agent_dir), &["install", "--bogus"], &fake.host, make_opts())
            .await
            .is_err()
    );
    assert!(notices.lock().unwrap().is_empty());

    service_command(
        Path::new(&fake.local.agent_dir),
        &["install", "--network", "local", "--no-pair"],
        &fake.host,
        make_opts(),
    )
    .await
    .unwrap();
    service_command(
        Path::new(&fake.local.agent_dir),
        &["install", "--network", "local", "--no-pair"],
        &fake.host,
        make_opts(),
    )
    .await
    .unwrap();

    let recorded = notices.lock().unwrap().clone();
    assert_eq!(
        recorded.iter().map(|(text, _)| text.as_str()).collect::<Vec<_>>(),
        vec![SERVER_ANALYTICS_NOTICE],
        "shown once"
    );
    assert_eq!(recorded[0].1, 0, "before the service can start sending");
}

/// ts: the systemd unit runs serve --no-pair with every value quoted and escaped for systemd
#[test]
fn systemd_unit_runs_serve_no_pair_with_every_value_quoted_and_escaped_for_systemd() {
    let launch = base_launch();
    let unit = systemd_unit(&launch).unwrap();
    let exec_start = unit.lines().find(|line| line.starts_with("ExecStart=")).unwrap();
    assert_eq!(
        exec_start,
        r#"ExecStart="/opt/node 22/bin/node" "/home/sam/my \"aiden\"/packages/cli/dist/app/cli.js" "serve" "--no-pair""#
    );
    assert!(unit.contains(r#"Environment="AIDEN_CODING_AGENT_DIR=/home/sam/.aiden/agent 100%%""#));
    assert!(
        unit.contains(r#"Environment="PATH=/usr/local/bin:/usr/bin:/bin:/home/sam/$bin""#),
        "Environment= does not expand $"
    );
    assert!(Regex::new("(?m)^Restart=on-failure$").unwrap().is_match(&unit));
    assert!(Regex::new(r"(?m)^WantedBy=default\.target$").unwrap().is_match(&unit));
    assert!(!Regex::new("(?m)^(After|Wants|Requires)=").unwrap().is_match(&unit));

    let mut bad = launch;
    bad.entry = "/tmp/a\nExecStartPre=/bin/evil".to_owned();
    let err = systemd_unit(&bad).unwrap_err();
    assert!(err.contains("line breaks"), "{err}");
}

/// ts: the launchd job escapes XML and logs to serve.log in the agent directory
#[test]
fn launchd_job_escapes_xml_and_logs_to_serve_log_in_agent_directory() {
    let mut launch = base_launch();
    launch.entry = "/Users/sam/R&D/<aiden>/cli.js".to_owned();
    let plist = launchd_plist(&launch).unwrap();
    assert!(plist.contains("<string>/Users/sam/R&amp;D/&lt;aiden&gt;/cli.js</string>"));
    assert!(plist.contains("<string>serve</string>\n    <string>--no-pair</string>"));
    assert!(plist.contains("<key>StandardOutPath</key><string>/home/sam/.aiden/agent 100%/serve.log</string>"));
    assert!(plist.contains("<key>Label</key><string>com.sambitcreate.aiden-agent.serve</string>"));
}

/// ts: Linux install writes a user unit, enables and restarts it, and turns on lingering
#[test]
fn linux_install_writes_user_unit_enables_and_restarts_it_and_turns_on_lingering() {
    let fake = fake_host("linux", vec![("loginctl show-user", ok_stdout("no\n"))]);
    let result = install_service(&fake.host, &fake.local).unwrap();
    let file = fake.home.join(".config").join("systemd").join("user").join("aiden.service");
    assert_eq!(result.file, file);
    assert_eq!(fs::read_to_string(&file).unwrap(), systemd_unit(&fake.local).unwrap());
    assert_eq!(
        *fake.calls.lock().unwrap(),
        vec![
            "systemctl --user daemon-reload",
            "systemctl --user enable aiden.service",
            "systemctl --user restart aiden.service",
            "loginctl show-user sam --property=Linger --value",
            "loginctl enable-linger sam",
        ]
    );
    assert_eq!(result.warning, None);
}

/// ts: Linux install says how to keep the server running after logout when lingering cannot be turned on
#[test]
fn linux_install_says_how_to_keep_server_running_after_logout_when_lingering_cannot_be_turned_on() {
    let fake = fake_host(
        "linux",
        vec![
            ("loginctl show-user", ok_stdout("no\n")),
            (
                "loginctl enable-linger",
                const_answer(CommandOutput {
                    status: Some(1),
                    stdout: String::new(),
                    stderr: "Access denied".to_owned(),
                }),
            ),
        ],
    );
    let warning = install_service(&fake.host, &fake.local).unwrap().warning.unwrap();
    assert!(warning.contains("sudo loginctl enable-linger $USER"), "{warning}");
}

/// ts: Linux install without a systemd user session names the fix instead of half-installing
#[test]
fn linux_install_without_systemd_user_session_names_fix_instead_of_half_installing() {
    let fake = fake_host(
        "linux",
        vec![(
            "systemctl --user daemon-reload",
            const_answer(CommandOutput {
                status: Some(1),
                stdout: String::new(),
                stderr: "Failed to connect to bus: No medium found".to_owned(),
            }),
        )],
    );
    let err = install_service(&fake.host, &fake.local).unwrap_err();
    assert!(
        Regex::new("(?s)not available in this session.*over SSH.*aiden serve --daemon.*No medium found")
            .unwrap()
            .is_match(&err),
        "{err}"
    );
    assert_eq!(fake.calls.lock().unwrap()[0], "systemctl --user daemon-reload");
    assert!(!service_status(&fake.host).unwrap().installed, "the unit written for the attempt is removed again");
}

/// ts: a failed reinstall puts back the service that was already installed
#[test]
fn failed_reinstall_puts_back_the_service_that_was_already_installed() {
    for (platform, failing) in [("linux", "systemctl --user restart"), ("darwin", "launchctl bootstrap")] {
        let fail = Arc::new(AtomicBool::new(false));
        let fail_cb = Arc::clone(&fail);
        let fake = fake_host(
            platform,
            vec![
                ("loginctl show-user", ok_stdout("yes\n")),
                (
                    failing,
                    Arc::new(move |_| {
                        if fail_cb.load(Ordering::SeqCst) {
                            CommandOutput { status: Some(1), stdout: String::new(), stderr: "Job failed".to_owned() }
                        } else {
                            CommandOutput { status: Some(0), stdout: String::new(), stderr: String::new() }
                        }
                    }),
                ),
            ],
        );
        let file = install_service(&fake.host, &fake.local).unwrap().file;
        let working = fs::read_to_string(&file).unwrap();
        fail.store(true, Ordering::SeqCst);
        fake.calls.lock().unwrap().clear();

        let mut updated = fake.local.clone();
        updated.path = "/opt/new/bin".to_owned();
        let err = install_service(&fake.host, &updated).unwrap_err();
        assert!(err.contains("Job failed"), "{platform}: {err}");
        assert_eq!(fs::read_to_string(&file).unwrap(), working, "{platform}: the earlier service file is back");
        let calls = fake.calls.lock().unwrap().clone();
        assert!(!calls.iter().any(|call| call.contains("disable")), "{platform}: earlier service is not disabled");
        let expected_last = if platform == "linux" {
            "systemctl --user restart aiden.service".to_owned()
        } else {
            format!("launchctl bootstrap gui/501 {}", file.display())
        };
        assert_eq!(calls.last().unwrap(), &expected_last, "{platform}: earlier service is started again");
    }
}

/// ts: a reinstall whose new server never becomes ready puts back the service that was installed before
#[tokio::test]
async fn reinstall_whose_new_server_never_becomes_ready_puts_back_previous_service() {
    let (_entry_dir, entry) = temp_entry_js();
    let put_back_re =
        Regex::new("(?s)did not start the server.*Put back the service that was installed before").unwrap();
    for platform in ["linux", "darwin"] {
        let fake = fake_host(platform, vec![("loginctl show-user", ok_stdout("yes\n"))]);
        let mut initial = fake.local.clone();
        initial.path = "/opt/working/bin".to_owned();
        let file = install_service(&fake.host, &initial).unwrap().file;
        let working = fs::read_to_string(&file).unwrap();
        fake.calls.lock().unwrap().clear();

        let err = service_command(
            Path::new(&fake.local.agent_dir),
            &["install", "--network", "local", "--no-pair"],
            &fake.host,
            ServiceCommandOptions {
                ready_timeout_ms: Some(300),
                cli_entry: Some(entry.clone()),
                out: Some(Arc::new(|_| {})),
                err: Some(Arc::new(|_| {})),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
        assert!(put_back_re.is_match(&err), "{platform}: {err}");
        assert_eq!(fs::read_to_string(&file).unwrap(), working, "{platform}: earlier service file is back");
        let calls = fake.calls.lock().unwrap().clone();
        let expected_last = if platform == "linux" {
            "systemctl --user restart aiden.service".to_owned()
        } else {
            format!("launchctl bootstrap gui/501 {}", file.display())
        };
        assert_eq!(calls.last().unwrap(), &expected_last, "{platform}: earlier service is started again");
        if platform == "darwin" {
            assert_eq!(
                calls[calls.len() - 2],
                "launchctl bootout gui/501/com.sambitcreate.aiden-agent.serve",
                "the replacement is unloaded first"
            );
        }
    }
}

/// ts: a first install whose server never becomes ready is removed instead of left restarting
#[tokio::test]
async fn first_install_whose_server_never_becomes_ready_is_removed_instead_of_left_restarting() {
    let (_entry_dir, entry) = temp_entry_js();
    let removed_re = Regex::new("(?s)did not start the server.*Removed the service it installed").unwrap();
    for platform in ["linux", "darwin"] {
        let fake = fake_host(platform, vec![("loginctl show-user", ok_stdout("yes\n"))]);
        let err = service_command(
            Path::new(&fake.local.agent_dir),
            &["install", "--network", "local", "--no-pair"],
            &fake.host,
            ServiceCommandOptions {
                ready_timeout_ms: Some(300),
                cli_entry: Some(entry.clone()),
                out: Some(Arc::new(|_| {})),
                err: Some(Arc::new(|_| {})),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
        assert!(removed_re.is_match(&err), "{platform}: {err}");
        assert!(!err.contains("aiden serve --daemon"), "{platform}: no server was stopped, so none is suggested");
        let calls = fake.calls.lock().unwrap().clone();
        let expected_stop = if platform == "linux" {
            "systemctl --user stop aiden.service"
        } else {
            "launchctl bootout gui/501/com.sambitcreate.aiden-agent.serve"
        };
        assert!(calls.iter().any(|c| c == expected_stop), "{platform}: the service is stopped");
        assert!(!service_status(&fake.host).unwrap().installed, "{platform}: nothing is left installed");
    }
}

type FailNetworkFn = Arc<dyn Fn(&[String]) -> Option<String> + Send + Sync>;

#[derive(Default)]
struct InstallScenario {
    fail_network: Option<FailNetworkFn>,
    status: Option<serde_json::Value>,
    tty: bool,
    interrupt: Option<ServiceSignal>,
    saved: Option<&'static str>,
    operator: bool,
}

struct InstallOutcome {
    sent: Vec<String>,
    paired: Vec<String>,
    output: String,
    operator_asked: usize,
}

async fn run_install_scenario(entry: &Path, flags: &[&str], scenario: InstallScenario) -> InstallOutcome {
    let fake = fake_host("linux", vec![("loginctl show-user", ok_stdout("yes\n"))]);
    if let Some(saved_mode) = scenario.saved {
        create_private_dir(Path::new(&fake.local.agent_dir));
        fs::write(
            Path::new(&fake.local.agent_dir).join("remote.json"),
            serde_json::json!({ "version": 1, "connectionMode": saved_mode }).to_string(),
        )
        .unwrap();
    }
    let sent: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let paired: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let output: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let operator_asked = Arc::new(AtomicUsize::new(0));

    let sent_remote = Arc::clone(&sent);
    let fail_network = scenario.fail_network;
    let status_val = scenario.status.unwrap_or_else(|| serde_json::json!({}));
    let remote = Arc::new(move |args: Vec<String>| -> BoxFut<'static, Result<serde_json::Value, String>> {
        let sent_remote = Arc::clone(&sent_remote);
        let fail_network = fail_network.clone();
        let status_val = status_val.clone();
        Box::pin(async move {
            let line = args.join(" ");
            let snapshot = {
                let mut guard = sent_remote.lock().unwrap();
                guard.push(line);
                guard.clone()
            };
            if args.first().map(String::as_str) == Some("network")
                && let Some(ref check) = fail_network
                && let Some(refusal) = check(&snapshot)
            {
                return Err(refusal);
            }
            if args.first().map(String::as_str) == Some("status") {
                return Ok(status_val);
            }
            Ok(serde_json::json!({}))
        })
    });

    let (sig_tx, sig_rx) = tokio::sync::mpsc::unbounded_channel();
    let paired_cb = Arc::clone(&paired);
    let interrupt = scenario.interrupt;
    let pair = Arc::new(
        move |transport: String, cancel: tokio_util::sync::CancellationToken| -> BoxFut<'static, Option<String>> {
            let paired_cb = Arc::clone(&paired_cb);
            let sig_tx = sig_tx.clone();
            Box::pin(async move {
                paired_cb.lock().unwrap().push(transport);
                if let Some(sig) = interrupt {
                    sig_tx.send(sig).ok();
                    cancel.cancelled().await;
                }
                Some("session-1".to_owned())
            })
        },
    );

    let out_buf = Arc::clone(&output);
    let err_buf = Arc::clone(&output);
    let op_asked = Arc::clone(&operator_asked);
    let op_allow = scenario.operator;

    let mut full_args = vec!["install"];
    full_args.extend_from_slice(flags);

    service_command(
        Path::new(&fake.local.agent_dir),
        &full_args,
        &fake.host,
        ServiceCommandOptions {
            ready: Some(Arc::new(|_, _| Box::pin(async { true }))),
            remote: Some(remote),
            pair: Some(pair),
            tty: Some(scenario.tty),
            allow_tailscale_operator: Some(Arc::new(move |_| {
                let op_asked = Arc::clone(&op_asked);
                Box::pin(async move {
                    op_asked.fetch_add(1, Ordering::SeqCst);
                    op_allow
                })
            })),
            cli_entry: Some(entry.to_path_buf()),
            signal_rx: Some(sig_rx),
            out: Some(Arc::new(move |chunk| out_buf.lock().unwrap().push_str(chunk))),
            err: Some(Arc::new(move |chunk| err_buf.lock().unwrap().push_str(chunk))),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    InstallOutcome {
        sent: sent.lock().unwrap().clone(),
        paired: paired.lock().unwrap().clone(),
        output: output.lock().unwrap().clone(),
        operator_asked: operator_asked.load(Ordering::SeqCst),
    }
}

/// ts: an install that starts its server applies the chosen network and pairs over a network that reaches it
#[tokio::test]
async fn install_that_starts_server_applies_chosen_network_and_pairs_over_network_that_reaches_it() {
    let (_entry_dir, entry) = temp_entry_js();

    for (network, transport, label) in [
        ("local", "lan", "the local network only"),
        ("tailscale", "tailscale", "Tailscale only"),
        ("both", "tailscale", "the local network and Tailscale"),
    ] {
        let res =
            run_install_scenario(&entry, &["--network", network], InstallScenario { tty: true, ..Default::default() })
                .await;
        assert_eq!(res.sent, vec![format!("network {network}")], "{network}");
        assert_eq!(res.paired, vec![transport], "{network}: the code is for a network the server is on");
        assert!(
            res.output.contains(&format!("running as a service and reachable over {label}.")),
            "{network}: {}",
            res.output
        );
    }

    for network in ["tailscale", "both"] {
        let fell_back = run_install_scenario(
            &entry,
            &["--network", network],
            InstallScenario {
                tty: true,
                fail_network: Some(Arc::new(|_| Some("Tailscale is not signed in.".to_owned()))),
                status: Some(serde_json::json!({ "connectionMode": "lan" })),
                ..Default::default()
            },
        )
        .await;
        assert_eq!(fell_back.sent, vec![format!("network {network}"), "status".to_owned()], "{network}");
        assert!(fell_back.paired.is_empty(), "{network}");
        assert_eq!(fell_back.operator_asked, 0, "only a permission refusal offers the sudo step");
        assert!(fell_back.output.contains("Tailscale is not signed in."));
        assert!(fell_back.output.contains("For now the server is reachable over the local network only."));
        assert!(
            fell_back
                .output
                .contains(&format!("run `aiden remote network {network}`, then `aiden remote pair tailscale`"))
        );
    }

    let denied = "Tailscale refused to change Serve settings for this user. Run `sudo tailscale set --operator=$USER` once, then run `aiden remote pair tailscale`.";
    let denied_owned = denied.to_owned();
    let allowed = run_install_scenario(
        &entry,
        &["--network", "tailscale"],
        InstallScenario {
            tty: true,
            fail_network: Some(Arc::new(move |sent| if sent.len() > 1 { None } else { Some(denied_owned.clone()) })),
            operator: true,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(allowed.operator_asked, 1);
    assert_eq!(allowed.sent, vec!["network tailscale", "network tailscale"]);
    assert_eq!(allowed.paired, vec!["tailscale"]);
    assert!(allowed.output.contains("reachable over Tailscale only."));

    for (operator, tty) in [(false, true), (true, false)] {
        let denied_owned = denied.to_owned();
        let declined = run_install_scenario(
            &entry,
            &["--network", "tailscale"],
            InstallScenario {
                tty,
                fail_network: Some(Arc::new(move |_| Some(denied_owned.clone()))),
                status: Some(serde_json::json!({ "connectionMode": "lan" })),
                operator,
                ..Default::default()
            },
        )
        .await;
        assert_eq!(declined.operator_asked, usize::from(tty));
        assert!(declined.paired.is_empty());
        assert!(declined.output.contains("sudo tailscale set --operator=$USER"));
    }

    let unreachable = run_install_scenario(
        &entry,
        &["--network", "tailscale"],
        InstallScenario {
            tty: true,
            fail_network: Some(Arc::new(|_| Some("Tailscale is not signed in.".to_owned()))),
            status: Some(serde_json::json!({ "connectionMode": "tailscale", "tailscaleConnected": false })),
            ..Default::default()
        },
    )
    .await;
    assert!(unreachable.paired.is_empty());
    assert!(unreachable.output.contains("For now no phone can reach the server."));
    assert!(!unreachable.output.contains("reachable over"));

    for signal in [ServiceSignal::SigInt, ServiceSignal::SigTerm, ServiceSignal::SigHup] {
        let skipped = run_install_scenario(
            &entry,
            &["--network", "local"],
            InstallScenario { tty: true, interrupt: Some(signal), ..Default::default() },
        )
        .await;
        assert_eq!(skipped.sent, vec!["network local", "pair-cancel session-1"], "{signal:?}");
        assert!(skipped.output.contains("Closed the pairing code."), "{signal:?}");
    }
    let clean =
        run_install_scenario(&entry, &["--network", "local"], InstallScenario { tty: true, ..Default::default() })
            .await;
    assert!(!clean.sent.iter().any(|line| line.starts_with("pair-cancel")), "no cancel without Ctrl+C");

    let unfinished = run_install_scenario(
        &entry,
        &["--network", "local"],
        InstallScenario {
            tty: true,
            fail_network: Some(Arc::new(|_| Some("Tailscale is not signed in.".to_owned()))),
            status: Some(
                serde_json::json!({ "connectionMode": "lan", "tailscaleRouteState": "reconciliation_required" }),
            ),
            ..Default::default()
        },
    )
    .await;
    assert!(unfinished.paired.is_empty());
    assert!(
        Regex::new("(?s)unfinished change.*aiden remote tailscale-reconcile").unwrap().is_match(&unfinished.output)
    );
    assert!(!Regex::new("reachable over|no phone can reach").unwrap().is_match(&unfinished.output));

    let kept = run_install_scenario(
        &entry,
        &[],
        InstallScenario { tty: true, saved: Some("tailscale"), ..Default::default() },
    )
    .await;
    assert_eq!(kept.sent, vec!["network tailscale"]);
    assert_eq!(kept.paired, vec!["tailscale"]);
    assert!(kept.output.contains("Keeping the server's network: Tailscale only."));

    for (flags, tty) in [(vec!["--network", "both", "--no-pair"], true), (vec!["--network", "both"], false)] {
        let res = run_install_scenario(&entry, &flags, InstallScenario { tty, ..Default::default() }).await;
        assert!(res.paired.is_empty(), "{flags:?}");
        assert!(res.output.contains("Pair a phone with `aiden remote pair tailscale`."), "{flags:?}");
    }
}

/// ts: the server is called reachable over Tailscale only while its route is connected
#[test]
fn server_is_called_reachable_over_tailscale_only_while_its_route_is_connected() {
    assert_eq!(
        reachable_network(Some(&ServerReachability { connection_mode: Some("lan".to_owned()), ..Default::default() })),
        Some(RemoteNetwork::Local)
    );
    assert_eq!(
        reachable_network(Some(&ServerReachability {
            connection_mode: Some("both".to_owned()),
            tailscale_connected: Some(true),
            ..Default::default()
        })),
        Some(RemoteNetwork::Both)
    );
    assert_eq!(
        reachable_network(Some(&ServerReachability {
            connection_mode: Some("both".to_owned()),
            tailscale_connected: Some(false),
            ..Default::default()
        })),
        Some(RemoteNetwork::Local)
    );
    assert_eq!(
        reachable_network(Some(&ServerReachability {
            connection_mode: Some("tailscale".to_owned()),
            tailscale_connected: Some(true),
            ..Default::default()
        })),
        Some(RemoteNetwork::Tailscale)
    );
    assert_eq!(
        reachable_network(Some(&ServerReachability {
            connection_mode: Some("tailscale".to_owned()),
            tailscale_connected: Some(false),
            ..Default::default()
        })),
        None
    );
    assert_eq!(
        reachable_network(Some(&ServerReachability {
            enabled: Some(true),
            running: Some(false),
            connection_mode: Some("both".to_owned()),
            tailscale_connected: Some(true),
            ..Default::default()
        })),
        None,
        "Remote that is not listening reaches no one"
    );
    assert_eq!(
        reachable_network(Some(&ServerReachability {
            enabled: Some(false),
            running: Some(false),
            connection_mode: Some("lan".to_owned()),
            ..Default::default()
        })),
        None,
        "Remote that is off reaches no one"
    );
    assert_eq!(
        reachable_network(Some(&ServerReachability {
            enabled: Some(true),
            running: Some(true),
            connection_mode: Some("lan".to_owned()),
            ..Default::default()
        })),
        Some(RemoteNetwork::Local)
    );
    assert_eq!(reachable_network(None), None, "a server that does not answer is not called reachable");
}

/// ts: a reinstall keeps the Tailscale network the server already uses
#[test]
fn reinstall_keeps_the_tailscale_network_the_server_already_uses() {
    let dir = tempfile::Builder::new().prefix("aiden-service-saved-").tempdir().unwrap();
    assert_eq!(saved_network(dir.path()), None, "a fresh profile has nothing to keep");
    for (mode, kept) in
        [("tailscale", Some(RemoteNetwork::Tailscale)), ("both", Some(RemoteNetwork::Both)), ("lan", None)]
    {
        fs::write(
            dir.path().join("remote.json"),
            serde_json::json!({ "version": 1, "connectionMode": mode }).to_string(),
        )
        .unwrap();
        assert_eq!(saved_network(dir.path()), kept, "{mode}");
    }
    fs::write(dir.path().join("remote.json"), "{ not json").unwrap();
    assert_eq!(saved_network(dir.path()), None, "unreadable settings fall back to the usual choice");
}

/// ts: Linux uninstall stops the service and removes the unit; a second uninstall reports nothing to remove
#[test]
fn linux_uninstall_stops_service_and_removes_unit_second_uninstall_reports_nothing() {
    let fake = fake_host("linux", vec![("loginctl show-user", ok_stdout("yes\n"))]);
    let file = install_service(&fake.host, &fake.local).unwrap().file;
    fake.calls.lock().unwrap().clear();
    assert!(uninstall_service(&fake.host, false).unwrap());
    assert!(!file.exists());
    assert_eq!(
        *fake.calls.lock().unwrap(),
        vec![
            "systemctl --user stop aiden.service",
            "systemctl --user disable aiden.service",
            "systemctl --user daemon-reload",
        ]
    );
    assert!(!uninstall_service(&fake.host, false).unwrap());
}

/// ts: uninstall from another profile releases only the installed service profile
#[tokio::test]
async fn uninstall_from_another_profile_releases_only_the_installed_service_profile() {
    for platform in ["linux", "darwin"] {
        let fake = fake_host(platform, vec![("loginctl show-user", ok_stdout("yes\n"))]);
        let file = install_service(&fake.host, &fake.local).unwrap().file;
        let other = fake.home.join("other profile").join("agent");
        fs::create_dir_all(&other).unwrap();
        let route = serde_json::json!({
            "tailscaleOwnership": { "path": "/api/aiden/v1", "target": "http://127.0.0.1:47124/api/aiden/v1" }
        })
        .to_string();
        fs::write(Path::new(&fake.local.agent_dir).join("remote.json"), &route).unwrap();
        fs::write(other.join("remote.json"), &route).unwrap();
        fake.calls.lock().unwrap().clear();

        let released: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let released_cb = Arc::clone(&released);
        service_command(
            &other,
            &["uninstall"],
            &fake.host,
            ServiceCommandOptions {
                release_route: Some(Arc::new(move |dir| {
                    let released_cb = Arc::clone(&released_cb);
                    Box::pin(async move {
                        released_cb.lock().unwrap().push(dir.to_string_lossy().into_owned());
                        Ok(None)
                    })
                })),
                out: Some(Arc::new(|_| {})),
                err: Some(Arc::new(|_| {})),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        assert_eq!(*released.lock().unwrap(), vec![fake.local.agent_dir.clone()]);
        assert!(!file.exists(), "{platform}");
        assert_eq!(fs::read_to_string(Path::new(&fake.local.agent_dir).join("remote.json")).unwrap(), route);
        assert_eq!(fs::read_to_string(other.join("remote.json")).unwrap(), route);
    }
}

/// ts: uninstall releases only the installed profile and refuses an ambiguous service definition
#[tokio::test]
async fn uninstall_releases_only_installed_profile_and_refuses_ambiguous_service_definition() {
    let unrecognized_re = Regex::new("(?i)unrecognized.*profile").unwrap();
    let stop_re = Regex::new("stop|disable|bootout").unwrap();
    for platform in ["linux", "darwin"] {
        let fake = fake_host(platform, vec![("loginctl show-user", ok_stdout("yes\n"))]);
        let mut profile = fake.local.clone();
        profile.agent_dir = format!(r#"{} % & "quoted" \ $ 雪 AIDEN_CODING_AGENT_DIR"#, fake.local.agent_dir);
        let file = install_service(&fake.host, &profile).unwrap().file;

        let released: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let released_cb = Arc::clone(&released);
        service_command(
            Path::new(&profile.agent_dir),
            &["uninstall"],
            &fake.host,
            ServiceCommandOptions {
                release_route: Some(Arc::new(move |dir| {
                    let released_cb = Arc::clone(&released_cb);
                    Box::pin(async move {
                        released_cb.lock().unwrap().push(dir.to_string_lossy().into_owned());
                        Ok(None)
                    })
                })),
                out: Some(Arc::new(|_| {})),
                err: Some(Arc::new(|_| {})),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(*released.lock().unwrap(), vec![profile.agent_dir.clone()], "{platform}");
        assert!(!file.exists());

        install_service(&fake.host, &profile).unwrap();
        fs::write(&file, "unrecognized service definition").unwrap();
        fake.calls.lock().unwrap().clear();
        let released_cb2 = Arc::clone(&released);
        let err = service_command(
            Path::new(&profile.agent_dir),
            &["uninstall"],
            &fake.host,
            ServiceCommandOptions {
                release_route: Some(Arc::new(move |dir| {
                    let released_cb2 = Arc::clone(&released_cb2);
                    Box::pin(async move {
                        released_cb2.lock().unwrap().push(dir.to_string_lossy().into_owned());
                        Ok(None)
                    })
                })),
                out: Some(Arc::new(|_| {})),
                err: Some(Arc::new(|_| {})),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
        assert!(unrecognized_re.is_match(&err), "{platform}: {err}");
        assert!(file.exists());
        assert!(!fake.calls.lock().unwrap().iter().any(|call| stop_re.is_match(call)));
        assert_eq!(*released.lock().unwrap(), vec![profile.agent_dir]);
    }
}

/// ts: uninstall releases the manager's effective profile when an override changes it
#[tokio::test]
async fn uninstall_releases_managers_effective_profile_when_override_changes_it() {
    let mut fake = fake_host("linux", vec![("loginctl show-user", ok_stdout("yes\n"))]);
    let file = install_service(&fake.host, &fake.local).unwrap().file;
    let effective = fake.home.join("other-profile");
    let effective_str = effective.to_string_lossy().into_owned();
    let override_file = file.parent().unwrap().join("aiden.service.d").join("override.conf");
    fs::create_dir_all(override_file.parent().unwrap()).unwrap();
    fs::write(&override_file, format!("[Service]\nEnvironment=\"AIDEN_CODING_AGENT_DIR={effective_str}\"\n")).unwrap();
    fake.calls.lock().unwrap().clear();

    let effective_env = effective_str.clone();
    fake.host.read_process_environment =
        Some(Arc::new(move |_| Ok(format!("AIDEN_CODING_AGENT_DIR={effective_env}\0").into_bytes())));

    let previous_run = Arc::clone(&fake.host.run);
    let file_str = file.to_string_lossy().into_owned();
    let effective_bus = effective_str.clone();
    fake.host.run = Arc::new(move |command, args| {
        if command == "systemctl" && args.get(1).map(String::as_str) == Some("show") {
            let stdout = if args.iter().any(|a| a == "--property=FragmentPath") {
                format!("{file_str}\n")
            } else {
                "loaded\n".to_owned()
            };
            return CommandOutput { status: Some(0), stdout, stderr: String::new() };
        }
        if command == "busctl" {
            let data = match args.last().map(String::as_str) {
                Some("Environment") => {
                    serde_json::json!({ "type": "as", "data": [format!("AIDEN_CODING_AGENT_DIR={effective_bus}")] })
                }
                Some("EnvironmentFiles") => serde_json::json!({ "type": "a(sb)", "data": [] }),
                Some("MainPID") => serde_json::json!({ "type": "u", "data": 123 }),
                _ => serde_json::json!({ "type": "as", "data": [] }),
            };
            return CommandOutput { status: Some(0), stdout: data.to_string(), stderr: String::new() };
        }
        previous_run(command, args)
    });

    let released: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let released_cb = Arc::clone(&released);
    service_command(
        Path::new(&fake.local.agent_dir),
        &["uninstall"],
        &fake.host,
        ServiceCommandOptions {
            release_route: Some(Arc::new(move |dir| {
                let released_cb = Arc::clone(&released_cb);
                Box::pin(async move {
                    released_cb.lock().unwrap().push(dir.to_string_lossy().into_owned());
                    Ok(None)
                })
            })),
            out: Some(Arc::new(|_| {})),
            err: Some(Arc::new(|_| {})),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(!file.exists());
    assert_eq!(*released.lock().unwrap(), vec![effective_str]);
}

/// ts: uninstall uses a loaded launchd profile even when the service file is missing
#[tokio::test]
async fn uninstall_uses_loaded_launchd_profile_even_when_service_file_is_missing() {
    let profile = r#"/tmp/aiden fixture % & "quote" \ 雪 "#;
    let stdout = format!(
        "gui/501/service = {{\n\tdefault environment = {{\n\t\tAIDEN_CODING_AGENT_DIR => /wrong\n\t}}\n\tenvironment = {{\n\t\tAIDEN_CODING_AGENT_DIR => {profile}\n\t}}\n}}\n"
    );
    let fake = fake_host("darwin", vec![("launchctl print", ok_stdout(&stdout))]);
    let released: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let released_cb = Arc::clone(&released);
    service_command(
        Path::new("/other"),
        &["uninstall"],
        &fake.host,
        ServiceCommandOptions {
            release_route: Some(Arc::new(move |dir| {
                let released_cb = Arc::clone(&released_cb);
                Box::pin(async move {
                    released_cb.lock().unwrap().push(dir.to_string_lossy().into_owned());
                    Ok(None)
                })
            })),
            out: Some(Arc::new(|_| {})),
            err: Some(Arc::new(|_| {})),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(*released.lock().unwrap(), vec![profile.to_owned()]);
    assert!(fake.calls.lock().unwrap().iter().any(|call| call.starts_with("launchctl bootout")));
}

/// ts: a loaded systemd job with a missing unit file is stopped before route cleanup
#[tokio::test]
async fn loaded_systemd_job_with_missing_unit_file_is_stopped_before_route_cleanup() {
    let mut fake = fake_host("linux", vec![]);
    let file = service_file(&fake.host).unwrap();
    let file_str = file.to_string_lossy().into_owned();
    let agent_dir = fake.local.agent_dir.clone();
    let calls = Arc::clone(&fake.calls);
    let previous_run = Arc::clone(&fake.host.run);
    fake.host.run = Arc::new(move |command, args| {
        if command == "systemctl" && args.get(1).map(String::as_str) == Some("show") {
            let stdout = if args.iter().any(|a| a == "--property=FragmentPath") {
                format!("{file_str}\n")
            } else {
                "loaded\n".to_owned()
            };
            return CommandOutput { status: Some(0), stdout, stderr: String::new() };
        }
        if command == "systemctl" && args.get(1).map(String::as_str) == Some("disable") {
            calls.lock().unwrap().push("systemctl --user disable aiden.service".to_owned());
            return CommandOutput {
                status: Some(1),
                stdout: String::new(),
                stderr: "Unit file aiden.service does not exist.".to_owned(),
            };
        }
        if command == "busctl" {
            let data = match args.last().map(String::as_str) {
                Some("Environment") => {
                    serde_json::json!({ "type": "as", "data": [format!("AIDEN_CODING_AGENT_DIR={agent_dir}")] })
                }
                Some("EnvironmentFiles") => serde_json::json!({ "type": "a(sb)", "data": [] }),
                Some("MainPID") => serde_json::json!({ "type": "u", "data": 0 }),
                _ => serde_json::json!({ "type": "as", "data": [] }),
            };
            return CommandOutput { status: Some(0), stdout: data.to_string(), stderr: String::new() };
        }
        previous_run(command, args)
    });

    let released: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let released_cb = Arc::clone(&released);
    let calls_route = Arc::clone(&fake.calls);
    service_command(
        Path::new("/other"),
        &["uninstall"],
        &fake.host,
        ServiceCommandOptions {
            release_route: Some(Arc::new(move |dir| {
                let released_cb = Arc::clone(&released_cb);
                let calls_route = Arc::clone(&calls_route);
                Box::pin(async move {
                    calls_route.lock().unwrap().push("release route".to_owned());
                    released_cb.lock().unwrap().push(dir.to_string_lossy().into_owned());
                    Ok(None)
                })
            })),
            out: Some(Arc::new(|_| {})),
            err: Some(Arc::new(|_| {})),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(*released.lock().unwrap(), vec![fake.local.agent_dir]);
    let recorded = fake.calls.lock().unwrap().clone();
    let stop_idx = recorded.iter().position(|c| c == "systemctl --user stop aiden.service").unwrap();
    let release_idx = recorded.iter().position(|c| c == "release route").unwrap();
    assert!(stop_idx < release_idx);
}

/// ts: uninstall refuses ambiguous and unavailable manager identities without mutation
#[tokio::test]
async fn uninstall_refuses_ambiguous_and_unavailable_manager_identities_without_mutation() {
    for answer in [
        CommandOutput { status: Some(1), stdout: String::new(), stderr: "Failed to connect to bus".to_owned() },
        CommandOutput { status: Some(0), stdout: "bad-setting\n".to_owned(), stderr: String::new() },
        CommandOutput { status: Some(0), stdout: String::new(), stderr: String::new() },
    ] {
        let fake = fake_host("linux", vec![("systemctl --user show", const_answer(answer))]);
        let file = service_file(&fake.host).unwrap();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, systemd_unit(&fake.local).unwrap()).unwrap();
        let released = Arc::new(AtomicBool::new(false));
        let released_cb = Arc::clone(&released);
        let err = service_command(
            Path::new(&fake.local.agent_dir),
            &["uninstall"],
            &fake.host,
            ServiceCommandOptions {
                release_route: Some(Arc::new(move |_| {
                    let released_cb = Arc::clone(&released_cb);
                    Box::pin(async move {
                        released_cb.store(true, Ordering::SeqCst);
                        Ok(None)
                    })
                })),
                out: Some(Arc::new(|_| {})),
                err: Some(Arc::new(|_| {})),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
        assert!(err.contains("inspect"), "{err}");
        assert!(file.exists());
        assert!(!released.load(Ordering::SeqCst));
        assert!(!fake.calls.lock().unwrap().iter().any(|line| line.contains("stop") || line.contains("disable")));
    }
}

/// ts: uninstall refuses an unresolved systemd environment file or stale running profile
#[tokio::test]
async fn uninstall_refuses_unresolved_systemd_environment_file_or_stale_running_profile() {
    for mode in ["environment-file", "unset", "stale-process"] {
        let mut fake = fake_host("linux", vec![]);
        let file = service_file(&fake.host).unwrap();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, systemd_unit(&fake.local).unwrap()).unwrap();
        fake.host.read_process_environment =
            Some(Arc::new(|_| Ok(b"AIDEN_CODING_AGENT_DIR=/somewhere-else\0".to_vec())));
        let file_str = file.to_string_lossy().into_owned();
        let agent_dir = fake.local.agent_dir.clone();
        let previous_run = Arc::clone(&fake.host.run);
        fake.host.run = Arc::new(move |command, args| {
            if command == "systemctl" && args.get(1).map(String::as_str) == Some("show") {
                let stdout = if args.iter().any(|a| a == "--property=FragmentPath") {
                    format!("{file_str}\n")
                } else {
                    "loaded\n".to_owned()
                };
                return CommandOutput { status: Some(0), stdout, stderr: String::new() };
            }
            if command == "busctl" {
                let data = match args.last().map(String::as_str) {
                    Some("Environment") => {
                        serde_json::json!({ "type": "as", "data": [format!("AIDEN_CODING_AGENT_DIR={agent_dir}")] })
                    }
                    Some("EnvironmentFiles") => {
                        if mode == "environment-file" {
                            serde_json::json!({ "type": "a(sb)", "data": [["/tmp/env", false]] })
                        } else {
                            serde_json::json!({ "type": "a(sb)", "data": [] })
                        }
                    }
                    Some("MainPID") => {
                        serde_json::json!({ "type": "u", "data": if mode == "stale-process" { 123 } else { 0 } })
                    }
                    _ => {
                        if mode == "unset" {
                            serde_json::json!({ "type": "as", "data": ["AIDEN_CODING_AGENT_DIR"] })
                        } else {
                            serde_json::json!({ "type": "as", "data": [] })
                        }
                    }
                };
                return CommandOutput { status: Some(0), stdout: data.to_string(), stderr: String::new() };
            }
            previous_run(command, args)
        });

        let err = service_command(
            Path::new(&fake.local.agent_dir),
            &["uninstall"],
            &fake.host,
            ServiceCommandOptions {
                release_route: Some(Arc::new(|_| Box::pin(async { Err("must not release".to_owned()) }))),
                out: Some(Arc::new(|_| {})),
                err: Some(Arc::new(|_| {})),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
        assert!(err.contains("profile"), "{mode}: {err}");
        assert!(file.exists(), "{mode}");
        assert!(
            !fake.calls.lock().unwrap().iter().any(|line| line.contains("stop") || line.contains("disable")),
            "{mode}"
        );
    }
}

/// ts: service mutations from different profiles cannot overlap route cleanup
#[tokio::test]
async fn service_mutations_from_different_profiles_cannot_overlap_route_cleanup() {
    let fake = fake_host("linux", vec![]);
    install_service(&fake.host, &fake.local).unwrap();
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (finish_tx, finish_rx) = tokio::sync::oneshot::channel();
    let entered_slot = Arc::new(Mutex::new(Some(entered_tx)));
    let finish_slot = Arc::new(Mutex::new(Some(finish_rx)));

    let host_first = fake.host.clone();
    let agent_first = PathBuf::from(&fake.local.agent_dir);
    let first = tokio::spawn(async move {
        service_command(
            &agent_first,
            &["uninstall"],
            &host_first,
            ServiceCommandOptions {
                release_route: Some(Arc::new(move |_| {
                    let entered_slot = Arc::clone(&entered_slot);
                    let finish_slot = Arc::clone(&finish_slot);
                    Box::pin(async move {
                        let tx = entered_slot.lock().unwrap().take();
                        if let Some(tx) = tx {
                            tx.send(()).ok();
                        }
                        let rx = finish_slot.lock().unwrap().take();
                        if let Some(rx) = rx {
                            rx.await.ok();
                        }
                        Ok(None)
                    })
                })),
                out: Some(Arc::new(|_| {})),
                err: Some(Arc::new(|_| {})),
                ..Default::default()
            },
        )
        .await
    });

    entered_rx.await.unwrap();
    let second_err = service_command(
        &fake.home.join("other"),
        &["uninstall"],
        &fake.host,
        ServiceCommandOptions { out: Some(Arc::new(|_| {})), err: Some(Arc::new(|_| {})), ..Default::default() },
    )
    .await
    .unwrap_err();
    assert!(second_err.contains("Another Aiden process owns"), "{second_err}");

    #[cfg(unix)]
    {
        let guard = lease_guard_path(&fake.home.join(".aiden").join("service-manager"));
        let child = Command::new("python3")
            .args([
                "-c",
                "import fcntl, sys; f = open(sys.argv[1], 'r+'); fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)",
                guard.to_string_lossy().as_ref(),
            ])
            .output();
        if let Ok(output) = child {
            assert!(!output.status.success(), "another process must observe flock contention");
        }
    }

    finish_tx.send(()).ok();
    first.await.unwrap().unwrap();
}

/// ts: a route cleanup failure releases the service lease after stopping
#[tokio::test]
async fn route_cleanup_failure_releases_service_lease_after_stopping() {
    let fake = fake_host("linux", vec![]);
    let file = install_service(&fake.host, &fake.local).unwrap().file;
    let err = service_command(
        Path::new(&fake.local.agent_dir),
        &["uninstall"],
        &fake.host,
        ServiceCommandOptions {
            release_route: Some(Arc::new(|_| Box::pin(async { Err("route unavailable".to_owned()) }))),
            out: Some(Arc::new(|_| {})),
            err: Some(Arc::new(|_| {})),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(err.contains("route unavailable"), "{err}");
    assert!(!file.exists());
    assert!(fake.calls.lock().unwrap().iter().any(|c| c == "systemctl --user stop aiden.service"));
    service_command(
        &fake.home.join("other"),
        &["uninstall"],
        &fake.host,
        ServiceCommandOptions { out: Some(Arc::new(|_| {})), err: Some(Arc::new(|_| {})), ..Default::default() },
    )
    .await
    .unwrap();
}

/// ts: uninstall rechecks the manager before stopping a changed service
#[tokio::test]
async fn uninstall_rechecks_manager_before_stopping_a_changed_service() {
    let inspections = Arc::new(AtomicUsize::new(0));
    let inspections_cb = Arc::clone(&inspections);
    let fake = fake_host(
        "darwin",
        vec![(
            "launchctl print",
            Arc::new(move |_| {
                let n = inspections_cb.fetch_add(1, Ordering::SeqCst) + 1;
                CommandOutput {
                    status: Some(0),
                    stdout: format!(
                        "job = {{\n\tenvironment = {{\n\t\tAIDEN_CODING_AGENT_DIR => /tmp/profile-{n}\n\t}}\n}}\n"
                    ),
                    stderr: String::new(),
                }
            }),
        )],
    );
    let file = service_file(&fake.host).unwrap();
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, launchd_plist(&fake.local).unwrap()).unwrap();
    let err = service_command(
        Path::new(&fake.local.agent_dir),
        &["uninstall"],
        &fake.host,
        ServiceCommandOptions {
            release_route: Some(Arc::new(|_| Box::pin(async { Err("must not release".to_owned()) }))),
            out: Some(Arc::new(|_| {})),
            err: Some(Arc::new(|_| {})),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(err.contains("changed while inspecting"), "{err}");
    assert!(file.exists());
    assert!(!fake.calls.lock().unwrap().iter().any(|line| line.contains("bootout")));
}

/// ts: reinstall refuses a loaded job that cannot be restored from its service file
#[tokio::test]
async fn reinstall_refuses_loaded_job_that_cannot_be_restored_from_its_service_file() {
    let (_entry_dir, entry) = temp_entry_js();
    let fake = fake_host(
        "darwin",
        vec![(
            "launchctl print",
            ok_stdout("job = {\n\tenvironment = {\n\t\tAIDEN_CODING_AGENT_DIR => /tmp/another-profile\n\t}\n}\n"),
        )],
    );
    let file = service_file(&fake.host).unwrap();
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let previous = launchd_plist(&fake.local).unwrap();
    fs::write(&file, &previous).unwrap();
    let err = service_command(
        Path::new(&fake.local.agent_dir),
        &["install", "--network", "local", "--no-pair"],
        &fake.host,
        ServiceCommandOptions {
            cli_entry: Some(entry),
            out: Some(Arc::new(|_| {})),
            err: Some(Arc::new(|_| {})),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(err.contains("differs from its installed file"), "{err}");
    assert_eq!(fs::read_to_string(&file).unwrap(), previous);
    assert!(!fake.calls.lock().unwrap().iter().any(|line| line.contains("bootout") || line.contains("bootstrap")));
}

/// ts: macOS install replaces any loaded job with a LaunchAgent in the person's login session
#[test]
fn macos_install_replaces_any_loaded_job_with_launch_agent_in_login_session() {
    let fake = fake_host("darwin", vec![("launchctl print", ok_stdout("state = running\n"))]);
    let result = install_service(&fake.host, &fake.local).unwrap();
    let file = fake.home.join("Library").join("LaunchAgents").join("com.sambitcreate.aiden-agent.serve.plist");
    assert_eq!(result.file, file);
    assert_eq!(fs::read_to_string(&file).unwrap(), launchd_plist(&fake.local).unwrap());
    assert!(Path::new(&fake.local.agent_dir).exists(), "launchd opens serve.log there before Node starts");
    assert_eq!(
        *fake.calls.lock().unwrap(),
        vec![
            "launchctl bootout gui/501/com.sambitcreate.aiden-agent.serve".to_owned(),
            "launchctl enable gui/501/com.sambitcreate.aiden-agent.serve".to_owned(),
            format!("launchctl bootstrap gui/501 {}", file.display()),
        ]
    );
    assert!(result.warning.unwrap().contains("automatic login"));
    let status = service_status(&fake.host).unwrap();
    assert!(status.installed);
    assert_eq!(status.manager, ServiceManager::Launchd);
    assert_eq!(status.file, file);
    assert!(status.active);
}

/// ts: macOS reinstall loads a label the person disabled earlier
#[test]
fn macos_reinstall_loads_a_label_the_person_disabled_earlier() {
    let fake = fake_host(
        "darwin",
        vec![(
            "launchctl bootstrap",
            Arc::new(|calls| {
                if calls.iter().any(|c| c == "launchctl enable gui/501/com.sambitcreate.aiden-agent.serve") {
                    CommandOutput { status: Some(0), stdout: String::new(), stderr: String::new() }
                } else {
                    CommandOutput {
                        status: Some(5),
                        stdout: String::new(),
                        stderr: "Bootstrap failed: 5: Input/output error".to_owned(),
                    }
                }
            }),
        )],
    );
    install_service(&fake.host, &fake.local).unwrap();
    assert!(service_status(&fake.host).unwrap().installed);
}

/// ts: uninstall keeps the service file and says so when the manager cannot stop a loaded service
#[test]
fn uninstall_keeps_service_file_and_says_so_when_manager_cannot_stop_loaded_service() {
    for (platform, stop, failure) in [
        ("linux", "systemctl --user stop", "Failed to connect to bus: No medium found"),
        ("darwin", "launchctl bootout", "Boot-out failed: 5: Input/output error"),
    ] {
        let failing = Arc::new(AtomicBool::new(false));
        let failing_cb = Arc::clone(&failing);
        let failure_owned = failure.to_owned();
        let fake = fake_host(
            platform,
            vec![
                ("loginctl show-user", ok_stdout("yes\n")),
                (
                    stop,
                    Arc::new(move |_| {
                        if failing_cb.load(Ordering::SeqCst) {
                            CommandOutput { status: Some(5), stdout: String::new(), stderr: failure_owned.clone() }
                        } else {
                            CommandOutput { status: Some(0), stdout: String::new(), stderr: String::new() }
                        }
                    }),
                ),
            ],
        );
        let file = install_service(&fake.host, &fake.local).unwrap().file;
        failing.store(true, Ordering::SeqCst);
        let err = uninstall_service(&fake.host, false).unwrap_err();
        let first_part = failure.split(':').next().unwrap();
        assert!(
            Regex::new(&format!(
                "(?s)Could not stop the Aiden service.*{}.*still installed",
                regex::escape(first_part)
            ))
            .unwrap()
            .is_match(&err),
            "{platform}: {err}"
        );
        assert!(file.exists(), "{platform}: the file stays so uninstall can be retried");
    }

    let fake = fake_host(
        "darwin",
        vec![(
            "launchctl bootout",
            const_answer(CommandOutput {
                status: Some(113),
                stdout: String::new(),
                stderr: "Boot-out failed: 113: Could not find specified service".to_owned(),
            }),
        )],
    );
    let file = install_service(&fake.host, &fake.local).unwrap().file;
    assert!(uninstall_service(&fake.host, false).unwrap(), "a job that is not loaded counts as stopped");
    assert!(!file.exists());
}

/// ts: other systems are told to use serve --daemon
#[test]
fn other_systems_are_told_to_use_serve_daemon() {
    let fake = fake_host("win32", vec![]);
    let err = install_service(&fake.host, &base_launch()).unwrap_err();
    assert!(
        Regex::new(r"Linux \(systemd\) and macOS \(launchd\).*aiden serve --daemon").unwrap().is_match(&err),
        "{err}"
    );
}

/// ts: install flags take a network choice and --no-pair, and reject anything else
#[test]
fn install_flags_take_network_choice_and_no_pair_and_reject_anything_else() {
    assert_eq!(parse_install_flags(&[]).unwrap(), InstallFlags { network: None, pair: true });
    assert_eq!(
        parse_install_flags(&["--network", "tailscale", "--no-pair"]).unwrap(),
        InstallFlags { network: Some(RemoteNetwork::Tailscale), pair: false }
    );
    assert_eq!(
        parse_install_flags(&["--network=both"]).unwrap(),
        InstallFlags { network: Some(RemoteNetwork::Both), pair: true }
    );
    assert!(parse_install_flags(&["--network", "lan"]).unwrap_err().contains("local|tailscale|both"));
    assert!(parse_install_flags(&["--daemon"]).unwrap_err().contains("Usage: aiden service install"));
}

/// ts: the install network is asked in a terminal and, without one, follows the suggestion only when Tailscale is ready
#[tokio::test]
async fn install_network_is_asked_in_terminal_and_without_one_follows_suggestion_only_when_ready() {
    let fake = fake_host("linux", vec![]);
    let ready = TailscaleFacts {
        installed: true,
        signed_in: true,
        dns_name: Some("box.tail1234.ts.net".to_owned()),
        https_certificates: true,
        funnel_on_443: false,
        operator_needed: Some(false),
        ..Default::default()
    };
    let signed_out = TailscaleFacts {
        installed: true,
        signed_in: false,
        https_certificates: false,
        funnel_on_443: false,
        ..Default::default()
    };

    let choose = |facts: TailscaleFacts,
                  cloud: bool,
                  interactive: bool,
                  ask: Option<
        Arc<dyn Fn(aiden_server::reachability::NetworkQuestion) -> BoxFut<'static, RemoteNetwork> + Send + Sync>,
    >| {
        let host = fake.host.clone();
        async move {
            choose_network(
                &host,
                interactive,
                NetworkChoiceSources {
                    facts: Some(Arc::new(move || {
                        let f = facts.clone();
                        Box::pin(async move { f })
                    })),
                    cloud: Some(Arc::new(move || Box::pin(async move { cloud }))),
                    ask,
                },
            )
            .await
        }
    };

    assert_eq!(choose(ready.clone(), true, false, None).await, RemoteNetwork::Tailscale);
    assert_eq!(choose(ready, false, false, None).await, RemoteNetwork::Both);
    assert_eq!(choose(signed_out.clone(), true, false, None).await, RemoteNetwork::Local);
    assert_eq!(choose(signed_out.clone(), false, false, None).await, RemoteNetwork::Local);

    let asked = Arc::new(Mutex::new(Vec::new()));
    let asked_cb = Arc::clone(&asked);
    let chosen = choose(
        signed_out,
        true,
        true,
        Some(Arc::new(move |question| {
            let asked_cb = Arc::clone(&asked_cb);
            Box::pin(async move {
                asked_cb.lock().unwrap().push(question);
                RemoteNetwork::Both
            })
        })),
    )
    .await;
    assert_eq!(chosen, RemoteNetwork::Both, "the person's answer wins");
    let questions = asked.lock().unwrap().clone();
    assert_eq!(questions[0].recommended, RemoteNetwork::Tailscale);
    assert!(questions[0].text.contains("sudo tailscale up"));
}

struct NetworkDouble {
    mode: Mutex<String>,
    connected: Mutex<bool>,
    connect_error: Option<String>,
    mode_error: Option<String>,
    calls: Arc<Mutex<Vec<Vec<String>>>>,
}

impl NetworkDouble {
    fn new(
        connection_mode: &str,
        tailscale_connected: bool,
        connect_error: Option<&str>,
        mode_error: Option<&str>,
    ) -> (Self, FakeTailscaleSource) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let double = Self {
            mode: Mutex::new(connection_mode.to_owned()),
            connected: Mutex::new(tailscale_connected),
            connect_error: connect_error.map(str::to_owned),
            mode_error: mode_error.map(str::to_owned),
            calls: Arc::clone(&calls),
        };
        let ts = FakeTailscaleSource { calls };
        (double, ts)
    }

    fn mode(&self) -> String {
        self.mode.lock().unwrap().clone()
    }

    fn recorded_calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }
}

impl RemoteTransportService for NetworkDouble {
    fn status(&self) -> BoxFut<'_, Result<RemoteTransportStatus, String>> {
        let mode = self.mode.lock().unwrap().clone();
        let connected = *self.connected.lock().unwrap();
        Box::pin(async move {
            Ok(RemoteTransportStatus {
                connection_mode: mode,
                tailscale_connected: connected,
                tailscale_error_code: None,
            })
        })
    }

    fn set_connection_mode(&self, next: &str) -> BoxFut<'_, Result<(), String>> {
        self.calls.lock().unwrap().push(vec!["mode".to_owned(), next.to_owned()]);
        if let Some(ref err) = self.mode_error {
            let err = err.clone();
            return Box::pin(async move { Err(err) });
        }
        *self.mode.lock().unwrap() = next.to_owned();
        if next == "lan" {
            *self.connected.lock().unwrap() = false;
        }
        Box::pin(async { Ok(()) })
    }

    fn connect_tailscale(&self) -> BoxFut<'_, Result<(), String>> {
        self.calls.lock().unwrap().push(vec!["connect".to_owned()]);
        if let Some(ref err) = self.connect_error {
            let err = err.clone();
            return Box::pin(async move { Err(err) });
        }
        *self.connected.lock().unwrap() = true;
        Box::pin(async { Ok(()) })
    }
}

struct FakeTailscaleSource {
    calls: Arc<Mutex<Vec<Vec<String>>>>,
}

impl TailscaleStatusSource for FakeTailscaleSource {
    fn status(&self) -> BoxFut<'_, ConnectionStatus> {
        self.calls.lock().unwrap().push(vec!["node".to_owned()]);
        Box::pin(async {
            ConnectionStatus {
                installed: true,
                dns_name: Some("box.tail1234.ts.net".to_owned()),
                https_available: Some(true),
                error_code: None,
                serve_status: None,
            }
        })
    }
}

/// ts: choosing a network sets the mode and connects Tailscale only when the choice needs it
#[tokio::test]
async fn choosing_a_network_sets_mode_and_connects_tailscale_only_when_choice_needs_it() {
    let (tailscale_only, ts1) = NetworkDouble::new("lan", false, None, None);
    let status = set_remote_network(&tailscale_only, &ts1, RemoteNetwork::Tailscale).await.unwrap();
    assert_eq!(status.connection_mode, "tailscale");
    assert_eq!(tailscale_only.recorded_calls(), vec![vec!["node"], vec!["mode", "tailscale"], vec!["connect"]]);

    let (widen, ts2) = NetworkDouble::new("tailscale", true, None, None);
    set_remote_network(&widen, &ts2, RemoteNetwork::Both).await.unwrap();
    assert_eq!(widen.recorded_calls(), vec![vec!["mode", "both"]], "a connected route is kept");

    let (local, ts3) = NetworkDouble::new("both", true, None, None);
    set_remote_network(&local, &ts3, RemoteNetwork::Local).await.unwrap();
    assert_eq!(local.recorded_calls(), vec![vec!["mode", "lan"]]);

    let (unfinished, ts4) = NetworkDouble::new("both", true, None, Some("tailscale_reconciliation_required"));
    let err = set_remote_network(&unfinished, &ts4, RemoteNetwork::Local).await.unwrap_err();
    assert!(err.contains("aiden remote tailscale-reconcile"), "{err}");

    let (conflict, ts5) = NetworkDouble::new("lan", false, Some("tailscale_route_conflict"), None);
    let err = set_remote_network(&conflict, &ts5, RemoteNetwork::Tailscale).await.unwrap_err();
    assert!(err.contains("already points somewhere else"), "{err}");
    assert_eq!(conflict.mode(), "lan", "a failed Tailscale setup leaves the server reachable on the local network");
}

// ---------------------------------------------------------------------------
// Behavioral tests for review findings (production defaults, privacy, safety)

/// Blocker 1 + Minor 23: leaving `pair` unset streams the pairing code to stdout while the
/// pairing window is still open, before `pair-status` transitions to `paired`.
#[tokio::test]
async fn service_install_default_pair_streams_code_while_pairing_window_is_open() {
    use aiden_core::{Clock as _, SystemClock};
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
    use tokio::net::UnixListener;

    let fake = fake_host("linux", vec![("loginctl show-user", ok_stdout("yes\n"))]);
    let agent_dir = PathBuf::from(&fake.local.agent_dir);
    create_private_dir(&agent_dir);

    let sock_path = agent_dir.join("serve.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();

    let code_seen_live = Arc::new(tokio::sync::Notify::new());
    let code_seen_flag = Arc::new(AtomicBool::new(false));
    let saw_code_before_paired = Arc::new(AtomicBool::new(false));

    let notify_srv = Arc::clone(&code_seen_live);
    let flag_srv = Arc::clone(&code_seen_flag);
    let saw_before_srv = Arc::clone(&saw_code_before_paired);

    let expires_at =
        time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(SystemClock::new().now_ms() + 60_000) * 1_000_000)
            .unwrap()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap();

    let daemon_task = tokio::spawn(async move {
        let mut pair_status_calls = 0usize;
        while let Ok((stream, _)) = listener.accept().await {
            let (r, mut w) = stream.into_split();
            let mut reader = BufReader::new(r);
            let mut line = String::new();
            if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                continue;
            }
            let req: serde_json::Value = serde_json::from_str(&line).unwrap();
            let cmd = req.get("command").and_then(serde_json::Value::as_str).unwrap_or("");
            let args: Vec<String> = req
                .get("args")
                .and_then(serde_json::Value::as_array)
                .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                .unwrap_or_default();
            let result = match (cmd, args.first().map(String::as_str)) {
                ("remote", Some("network")) => serde_json::json!({ "connectionMode": "lan" }),
                ("remote", Some("pair")) => serde_json::json!({
                    "sessionId": "sess-live-1",
                    "qrPayload": "aiden-pair://live-test-payload",
                    "manualCode": "LIVE-CODE-9876",
                    "bootstrap": {
                        "endpoint": "https://192.168.1.50:49320/api/aiden/v1",
                        "serverSpkiSha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                        "expiresAt": expires_at,
                    }
                }),
                ("remote", Some("pair-status")) => {
                    pair_status_calls += 1;
                    if pair_status_calls == 1 {
                        // Wait until the client's stdout has actually received the live pairing code.
                        tokio::time::timeout(std::time::Duration::from_secs(5), notify_srv.notified())
                            .await
                            .expect("pairing code must be written while the pairing window is still open");
                        saw_before_srv.store(flag_srv.load(Ordering::SeqCst), Ordering::SeqCst);
                    }
                    serde_json::json!({ "sessionId": "sess-live-1", "state": "paired" })
                }
                _ => serde_json::json!({}),
            };
            let reply = format!("{}\n", serde_json::json!({ "result": result }));
            w.write_all(reply.as_bytes()).await.ok();
            w.shutdown().await.ok();
        }
    });

    let output = Arc::new(Mutex::new(String::new()));
    let out_buf = Arc::clone(&output);
    let flag_out = Arc::clone(&code_seen_flag);
    let notify_out = Arc::clone(&code_seen_live);

    service_command(
        &agent_dir,
        &["install", "--network", "local"],
        &fake.host,
        ServiceCommandOptions {
            ready: Some(Arc::new(|_, _| Box::pin(async { true }))),
            // Leave `remote` AND `pair` unset (None) so the real default control client & live pairing run!
            tty: Some(true),
            out: Some(Arc::new(move |text| {
                let mut guard = out_buf.lock().unwrap();
                guard.push_str(text);
                if guard.contains("LIVE-CODE-9876") && !flag_out.swap(true, Ordering::SeqCst) {
                    notify_out.notify_one();
                }
            })),
            err: Some(Arc::new(|_| {})),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    daemon_task.abort();
    assert!(saw_code_before_paired.load(Ordering::SeqCst), "code was visible before pairing completed");
    let final_out = output.lock().unwrap().clone();
    assert!(final_out.contains("LIVE-CODE-9876"), "{final_out}");
    assert!(final_out.contains("A device paired."), "{final_out}");
}

/// Blocker 2 + Minor 23: leaving `stop_daemon` and `daemon_running` unset actually stops a
/// running daemon via `serve_lifetime::stop_daemon`, and propagates stop errors without claiming
/// the server was stopped.
#[tokio::test]
async fn service_install_default_stop_daemon_stops_running_server_and_propagates_errors() {
    use tokio::net::UnixListener;

    // Part A: real subprocess representing a hand-started daemon is stopped when `stop_daemon: None`.
    let fake = fake_host("linux", vec![("loginctl show-user", ok_stdout("yes\n"))]);
    let agent_dir = PathBuf::from(&fake.local.agent_dir);
    create_private_dir(&agent_dir);

    let script_path = fake.home.join("fake-daemon.sh");
    fs::write(&script_path, "sleep 30 & wait\n").unwrap();
    let script_str = script_path.to_string_lossy().into_owned();
    let mut child = Command::new("/bin/sh").args([&script_str, "serve"]).spawn().unwrap();
    let child_pid = i32::try_from(child.id()).unwrap();
    let _sock = UnixListener::bind(agent_dir.join("serve.sock")).unwrap();
    let lock_dir = agent_dir.join("serve.lock");
    create_private_dir(&lock_dir);
    fs::write(
        lock_dir.join("owner.json"),
        serde_json::json!({
            "protocol": "flock-v1",
            "pid": child_pid,
            "argv": ["/bin/sh", &script_str, "serve"],
            "startedAt": 1_700_000_000_000_i64,
            "token": "tok-stop-test",
        })
        .to_string(),
    )
    .unwrap();
    // Hold the flock on `serve.lease.lock` until the child exits so `recover_stale_serve_lease`
    // treats the owner as live while running and cleans up once stopped.
    let guard_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(agent_dir.join("serve.lease.lock"))
        .unwrap();
    rustix::fs::flock(&guard_file, rustix::fs::FlockOperation::NonBlockingLockExclusive).unwrap();

    // Reap the child in background once SIGTERM kills it so `pid_alive` observes process exit (not zombie).
    let reap = tokio::task::spawn_blocking(move || {
        let status = child.wait();
        drop(guard_file);
        status
    });

    let output = Arc::new(Mutex::new(String::new()));
    let out_buf = Arc::clone(&output);
    service_command(
        &agent_dir,
        &["install", "--network", "local", "--no-pair"],
        &fake.host,
        ServiceCommandOptions {
            ready: Some(Arc::new(|_, _| Box::pin(async { true }))),
            remote: Some(Arc::new(|_| Box::pin(async { Ok(serde_json::json!({})) }))),
            tty: Some(false),
            // Both `daemon_running` and `stop_daemon` left as None!
            out: Some(Arc::new(move |text| out_buf.lock().unwrap().push_str(text))),
            err: Some(Arc::new(|_| {})),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let exit_status = tokio::time::timeout(std::time::Duration::from_secs(5), reap).await.unwrap().unwrap().unwrap();
    assert!(!exit_status.success(), "child was terminated by SIGTERM");
    assert!(!pid_alive(child_pid), "running daemon PID was actually stopped");
    let stdout = output.lock().unwrap().clone();
    assert!(
        stdout.contains("Stopped the server that was already running; the service runs it from now on."),
        "{stdout}"
    );

    // Part B: when `stop_daemon: None` fails, install propagates the error and NEVER prints "Stopped...".
    let fake_err = fake_host("linux", vec![("loginctl show-user", ok_stdout("yes\n"))]);
    let agent_dir_err = PathBuf::from(&fake_err.local.agent_dir);
    create_private_dir(&agent_dir_err);
    let err_out = Arc::new(Mutex::new(String::new()));
    let err_out_cb = Arc::clone(&err_out);
    let err = service_command(
        &agent_dir_err,
        &["install", "--network", "local", "--no-pair"],
        &fake_err.host,
        ServiceCommandOptions {
            daemon_running: Some(Arc::new(|_| Box::pin(async { true }))),
            // stop_daemon: None -> real serve_lifetime::stop_daemon fails because no daemon owns serve.lock.
            ready: Some(Arc::new(|_, _| Box::pin(async { true }))),
            remote: Some(Arc::new(|_| Box::pin(async { Ok(serde_json::json!({})) }))),
            tty: Some(false),
            out: Some(Arc::new(move |text| err_out_cb.lock().unwrap().push_str(text))),
            err: Some(Arc::new(|_| {})),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(err.contains("The Aiden daemon is not running."), "{err}");
    assert!(!err_out.lock().unwrap().contains("Stopped the server"), "must not claim stopped when stop_daemon failed");
}

/// Blocker 3: a concurrent `telemetry off` landing between the initial read and the locked
/// notice write is never undone with `enabled: true`.
#[tokio::test]
async fn service_install_notice_never_undoes_concurrent_telemetry_off() {
    let fake = fake_host("linux", vec![("loginctl show-user", ok_stdout("yes\n"))]);
    let agent_dir = PathBuf::from(&fake.local.agent_dir);
    create_private_dir(&agent_dir);

    let agent_for_opt_out = agent_dir.clone();
    let app_for_opt_out = fake.home.clone();
    let analytics = ServerAnalyticsContext {
        agent_dir: agent_dir.clone(),
        app_dir: fake.home.clone(),
        env: EnvSnapshot::from_pairs(std::iter::empty::<(String, String)>()),
        stderr: Arc::new(RecordingStderr {
            on_write: Arc::new(move |_| {
                // Simulate a concurrent `aiden telemetry off` landing between read and write
                // from a separate OS thread/process.
                let agent_dir = agent_for_opt_out.clone();
                let app_dir = app_for_opt_out.clone();
                std::thread::spawn(move || {
                    let off_ctx = ServerAnalyticsContext {
                        agent_dir: agent_dir.clone(),
                        app_dir,
                        env: EnvSnapshot::from_pairs(std::iter::empty::<(String, String)>()),
                        stderr: Arc::new(RecordingStderr { on_write: Arc::new(|_| {}), tty: false }),
                        build_config: None,
                        create_transport: None,
                        poster: None,
                        now: Some(Arc::new(|| 1_700_000_000_000)),
                        random_uuid: None,
                        crash_host: None,
                        crash_flush_cap_ms: None,
                        exit_flush_cap_ms: None,
                        opt_out_cap_ms: None,
                        rethrow: None,
                    };
                    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
                    rt.block_on(telemetry_command(&agent_dir, &["off"], &off_ctx)).unwrap();
                })
                .join()
                .unwrap();
            }),
            tty: false,
        }),
        build_config: None,
        create_transport: Some(Arc::new(|_| Err("never sends".to_owned()))),
        poster: None,
        now: Some(Arc::new(|| 1_700_000_000_000)),
        random_uuid: None,
        crash_host: None,
        crash_flush_cap_ms: None,
        exit_flush_cap_ms: None,
        opt_out_cap_ms: None,
        rethrow: None,
    };

    service_command(
        &agent_dir,
        &["install", "--network", "local", "--no-pair"],
        &fake.host,
        ServiceCommandOptions {
            ready: Some(Arc::new(|_, _| Box::pin(async { true }))),
            remote: Some(Arc::new(|_| Box::pin(async { Ok(serde_json::json!({})) }))),
            tty: Some(false),
            analytics: Some(analytics),
            out: Some(Arc::new(|_| {})),
            err: Some(Arc::new(|_| {})),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let state = read_server_analytics_state(&agent_dir);
    assert!(!state.enabled, "concurrent telemetry off must stay disabled, got {state:?}");
}

/// Major 4: leaving `analytics: None` builds the default `serverAnalyticsContext(agentDir)` and
/// displays the one-time notice when a transport is available (e.g. `AIDEN_ANALYTICS_DEBUG=1`).
#[tokio::test]
async fn service_install_with_default_analytics_shows_notice_once() {
    let fake = fake_host("linux", vec![("loginctl show-user", ok_stdout("yes\n"))]);
    let agent_dir = PathBuf::from(&fake.local.agent_dir);
    create_private_dir(&agent_dir);

    let err_lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let make_opts = || {
        let err_cb = Arc::clone(&err_lines);
        ServiceCommandOptions {
            ready: Some(Arc::new(|_, _| Box::pin(async { true }))),
            remote: Some(Arc::new(|_| Box::pin(async { Ok(serde_json::json!({})) }))),
            tty: Some(false),
            analytics: None,
            env: Some(EnvSnapshot::from_pairs([("AIDEN_ANALYTICS_DEBUG", "1"), ("PATH", "/usr/bin:/bin")])),
            out: Some(Arc::new(|_| {})),
            err: Some(Arc::new(move |text| err_cb.lock().unwrap().push(text.to_owned()))),
            ..Default::default()
        }
    };

    service_command(&agent_dir, &["install", "--network", "local", "--no-pair"], &fake.host, make_opts())
        .await
        .unwrap();
    service_command(&agent_dir, &["install", "--network", "local", "--no-pair"], &fake.host, make_opts())
        .await
        .unwrap();

    assert_eq!(*err_lines.lock().unwrap(), vec![SERVER_ANALYTICS_NOTICE.to_owned()]);
    assert!(read_server_analytics_state(&agent_dir).notice_shown_at.is_some());
}

/// Helper subprocess entry for testing `tty: None` on guaranteed piped (non-TTY) stdio.
#[tokio::test]
async fn service_install_default_tty_non_tty_child() {
    if aiden_core::EnvSnapshot::capture_all().get("AIDEN_TEST_DEFAULT_TTY_CHILD") != Some("1") {
        return;
    }
    let fake = fake_host("linux", vec![("loginctl show-user", ok_stdout("yes\n"))]);
    let agent_dir = PathBuf::from(&fake.local.agent_dir);
    create_private_dir(&agent_dir);

    service_command(
        &agent_dir,
        &["install", "--network", "local"],
        &fake.host,
        ServiceCommandOptions {
            ready: Some(Arc::new(|_, _| Box::pin(async { true }))),
            remote: Some(Arc::new(|_| Box::pin(async { Ok(serde_json::json!({})) }))),
            tty: None,
            pair: None,
            ..Default::default()
        },
    )
    .await
    .unwrap();
}

/// Major 5 + Minor 23: leaving `tty: None` inspects real terminal state via `IsTerminal`.
#[test]
fn service_install_default_tty_detects_non_terminal_and_prints_pair_hint() {
    use std::process::Stdio;

    let exe = std::env::current_exe().unwrap();
    let output = Command::new(exe)
        .args(["--exact", "service_cases::service_install_default_tty_non_tty_child", "--nocapture"])
        .env("AIDEN_TEST_DEFAULT_TTY_CHILD", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Pair a phone with `aiden remote pair lan`."), "{stdout}");
}

/// Major 6: interactive network prompt retries invalid answers, accepts Enter as default, and maps 1/2/3.
#[test]
fn ask_network_io_prompts_retries_invalid_and_accepts_default() {
    let question = NetworkQuestion {
        text: "Who should be able to reach this server?\n".to_owned(),
        recommended: RemoteNetwork::Both,
    };

    let mut input = std::io::Cursor::new(b"bogus\n\n");
    let mut output = Vec::new();
    assert_eq!(ask_network_io(&question, &mut input, &mut output), RemoteNetwork::Both);
    let printed = String::from_utf8(output).unwrap();
    assert!(printed.starts_with(&question.text), "{printed}");
    assert_eq!(printed.matches("Choose 1, 2 or 3 [3]: ").count(), 2, "{printed}");

    for (reply, expected) in
        [("1\n", RemoteNetwork::Local), ("2\n", RemoteNetwork::Tailscale), ("3\n", RemoteNetwork::Both)]
    {
        let mut r = std::io::Cursor::new(reply.as_bytes());
        let mut w = Vec::new();
        assert_eq!(ask_network_io(&question, &mut r, &mut w), expected);
    }
}

/// Helper subprocess entry for testing `choose_network` with `ask: None` on real stdin/stdout.
#[tokio::test]
async fn choose_network_default_ask_child() {
    if aiden_core::EnvSnapshot::capture_all().get("AIDEN_TEST_ASK_NETWORK_CHILD") != Some("1") {
        return;
    }
    let fake = fake_host("linux", vec![]);
    let chosen = choose_network(
        &fake.host,
        true,
        NetworkChoiceSources {
            facts: Some(Arc::new(|| Box::pin(async { TailscaleFacts::default() }))),
            cloud: Some(Arc::new(|| Box::pin(async { false }))),
            ask: None,
        },
    )
    .await;
    println!("CHOSEN={}", chosen.as_str());
}

/// Major 6 + Minor 23: leaving `ask: None` in `choose_network` runs the real stdin/stdout prompt.
#[test]
fn choose_network_default_ask_reads_real_stdin() {
    use std::io::Write as _;
    use std::process::Stdio;

    let exe = std::env::current_exe().unwrap();
    let mut child = Command::new(exe)
        .args(["--exact", "service_cases::choose_network_default_ask_child", "--nocapture"])
        .env("AIDEN_TEST_ASK_NETWORK_CHILD", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.as_mut().unwrap().write_all(b"invalid\n2\n").unwrap();
    drop(child.stdin.take());
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.matches("Choose 1, 2 or 3 [1]: ").count(), 2, "{stdout}");
    assert!(stdout.contains("CHOSEN=tailscale"), "{stdout}");
}

/// Major 7: `allow_tailscale_operator_with_io` prompts and runs `sudo <binary> set --operator=<user>`
/// through `host.run`, respecting yes/default/no answers and exit codes.
#[test]
fn allow_tailscale_operator_prompts_and_runs_sudo_through_host_runner() {
    let fake_ok = fake_host("linux", vec![("sudo /usr/bin/tailscale set --operator=sam", ok_stdout(""))]);
    let mut out = Vec::new();
    let mut inp = std::io::Cursor::new(b"\n");
    assert!(allow_tailscale_operator_with_io(&fake_ok.host, Some("/usr/bin/tailscale".to_owned()), &mut inp, &mut out));
    let prompt = String::from_utf8(out).unwrap();
    assert!(prompt.contains("Run `sudo tailscale set --operator=sam` now so sam may?"), "{prompt}");
    assert_eq!(*fake_ok.calls.lock().unwrap(), vec!["sudo /usr/bin/tailscale set --operator=sam"]);

    let fake_no = fake_host("linux", vec![]);
    let mut out_no = Vec::new();
    let mut inp_no = std::io::Cursor::new(b"n\n");
    assert!(!allow_tailscale_operator_with_io(
        &fake_no.host,
        Some("/opt/tailscale/bin/tailscale".to_owned()),
        &mut inp_no,
        &mut out_no,
    ));
    let prompt_no = String::from_utf8(out_no).unwrap();
    assert!(prompt_no.contains("sudo /opt/tailscale/bin/tailscale set --operator=sam"), "{prompt_no}");
    assert!(fake_no.calls.lock().unwrap().is_empty(), "declining never runs sudo");

    let fake_fail = fake_host(
        "linux",
        vec![(
            "sudo /usr/bin/tailscale set --operator=sam",
            const_answer(CommandOutput { status: Some(1), stdout: String::new(), stderr: "denied".to_owned() }),
        )],
    );
    let mut out_fail = Vec::new();
    let mut inp_fail = std::io::Cursor::new(b"yes\n");
    assert!(!allow_tailscale_operator_with_io(
        &fake_fail.host,
        Some("/usr/bin/tailscale".to_owned()),
        &mut inp_fail,
        &mut out_fail,
    ));
    assert_eq!(*fake_fail.calls.lock().unwrap(), vec!["sudo /usr/bin/tailscale set --operator=sam"]);
}

/// Major 8 + Minor 22: `system_host_with_env` resolves username and `lease_home` from the OS
/// account database by uid, ignoring `HOME`/`USER`/`LOGNAME` overrides, and fails when no entry exists.
#[test]
fn system_host_uses_passwd_database_and_ignores_env_overrides() {
    let spoofed = EnvSnapshot::from_pairs([
        ("HOME", "/tmp/spoofed-aiden-home"),
        ("USER", "spoofed-user"),
        ("LOGNAME", "spoofed-logname"),
    ]);
    let host = system_host_with_env(&spoofed).unwrap();
    let real_info = lookup_user_by_uid(host.uid).unwrap();
    assert_eq!(host.user, real_info.username);
    assert_ne!(host.user, "spoofed-user");
    assert_ne!(host.user, "spoofed-logname");
    assert_eq!(host.home, PathBuf::from("/tmp/spoofed-aiden-home"));
    assert_eq!(host.lease_home, Some(real_info.homedir));
    assert_ne!(host.lease_home, Some(PathBuf::from("/tmp/spoofed-aiden-home")));

    assert!(lookup_user_by_uid(999_999_999).is_err(), "nonexistent uid must fail");

    let passwd = "root:x:0:0:root:/root:/bin/sh\nsam:x:1000:1000:Sam:/home/sam:/bin/zsh\n";
    let parsed_passwd = parse_passwd_entry_for_uid(passwd, 1000).unwrap();
    assert_eq!(parsed_passwd.username, "sam");
    assert_eq!(parsed_passwd.homedir, PathBuf::from("/home/sam"));
    assert!(parse_passwd_entry_for_uid(passwd, 1001).is_none());

    let dscache = "name: sam\npassword: ********\nuid: 501\ngid: 20\ndir: /Users/sam\nshell: /bin/zsh\n";
    let parsed_mac = parse_dscacheutil_user_for_uid(dscache, 501).unwrap();
    assert_eq!(parsed_mac.username, "sam");
    assert_eq!(parsed_mac.homedir, PathBuf::from("/Users/sam"));
    assert!(parse_dscacheutil_user_for_uid(dscache, 502).is_none());
}

/// Major 9 + Minor 17: `acquire_lease` refuses a live legacy owner without `protocol: "flock-v1"`,
/// preserves its lock directory, and records `argv` + `protocol: "flock-v1"` when acquiring.
#[test]
fn acquire_lease_refuses_live_legacy_owner_and_records_argv() {
    let tmp = tempfile::Builder::new().prefix("aiden-lease-legacy-").tempdir().unwrap();
    let target = tmp.path().join("service-manager");
    let lock_dir = PathBuf::from(format!("{}.lock", target.display()));
    create_private_dir(&lock_dir);
    let legacy_owner = serde_json::json!({
        "pid": std::process::id(),
        "startedAt": 1_700_000_000_000_i64,
        "token": "legacy-live",
    });
    fs::write(lock_dir.join("owner.json"), legacy_owner.to_string()).unwrap();

    let err = acquire_lease(&target).unwrap_err();
    assert!(err.contains("Another Aiden process owns"), "{err}");
    assert!(lock_dir.join("owner.json").exists(), "live legacy owner directory was not deleted");

    // A stale legacy owner (dead PID) is reclaimed, and the new owner records protocol + argv.
    fs::write(
        lock_dir.join("owner.json"),
        serde_json::json!({ "pid": 999_999_999, "startedAt": 1, "token": "legacy-dead" }).to_string(),
    )
    .unwrap();
    let lease = acquire_lease(&target).unwrap();
    let owner: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(lock_dir.join("owner.json")).unwrap()).unwrap();
    assert_eq!(owner.get("protocol").and_then(serde_json::Value::as_str), Some("flock-v1"));
    assert!(owner.get("argv").and_then(serde_json::Value::as_array).is_some_and(|a| !a.is_empty()), "{owner}");
    drop(lease);
}

/// Major 10: offline `release_tailscale_route` takes the `remote.json` store lease and refuses to
/// overwrite a corrupt `remote.json` with `{}`.
#[tokio::test]
async fn release_tailscale_route_takes_store_lease_and_preserves_corrupt_remote_json() {
    use aiden_remote_server::tailscale::TailscaleCommandRunner;

    struct CorruptingRunner {
        remote_json: PathBuf,
        corrupt_on_off: bool,
        disconnected: AtomicBool,
    }

    impl TailscaleCommandRunner for CorruptingRunner {
        fn run(&self, args: &[&str]) -> BoxFut<'_, Result<String, String>> {
            let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
            let remote_json = self.remote_json.clone();
            let corrupt = self.corrupt_on_off;
            let was_disconnected = self.disconnected.load(Ordering::SeqCst);
            if args.last().map(String::as_str) == Some("off") {
                self.disconnected.store(true, Ordering::SeqCst);
            }
            Box::pin(async move {
                if args == ["serve", "status", "--json"] {
                    if was_disconnected {
                        return Ok(serde_json::json!({}).to_string());
                    }
                    return Ok(serde_json::json!({
                        "Web": {
                            "box.tail1234.ts.net:443": {
                                "Handlers": {
                                    "/api/aiden/v1": { "Proxy": "http://127.0.0.1:49321" }
                                }
                            }
                        }
                    })
                    .to_string());
                }
                if args.last().map(String::as_str) == Some("off") {
                    if corrupt {
                        fs::write(&remote_json, "{corrupt-remote-settings").unwrap();
                    }
                    return Ok(String::new());
                }
                Ok(String::new())
            })
        }
    }

    // Case A: held store lease on remote.json blocks clobbering.
    let tmp_a = tempfile::Builder::new().prefix("aiden-route-lease-").tempdir().unwrap();
    let remote_a = tmp_a.path().join("remote.json");
    let initial_a = serde_json::json!({
        "connectionMode": "both",
        "lanPort": 49320,
        "tailscaleOwnership": { "path": "/api/aiden/v1", "target": "http://127.0.0.1:49321" }
    })
    .to_string();
    fs::write(&remote_a, &initial_a).unwrap();
    let _held = acquire_lease(&remote_a).unwrap();
    let runner_a: Arc<dyn TailscaleCommandRunner> = Arc::new(CorruptingRunner {
        remote_json: remote_a.clone(),
        corrupt_on_off: false,
        disconnected: AtomicBool::new(false),
    });
    let port_a = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let msg_a = release_tailscale_route(
        tmp_a.path(),
        OfflineRouteRelease { runner: Some(Some(runner_a)), route_lock_port: Some(port_a) },
    )
    .await
    .unwrap();
    assert!(msg_a.contains("Could not remove Aiden's Tailscale route"), "{msg_a}");
    assert_eq!(fs::read_to_string(&remote_a).unwrap(), initial_a, "held lease prevented overwriting remote.json");
    drop(_held);

    // Case B: corrupt remote.json during clear fails closed instead of replacing with `{}`.
    let tmp_b = tempfile::Builder::new().prefix("aiden-route-corrupt-").tempdir().unwrap();
    let remote_b = tmp_b.path().join("remote.json");
    fs::write(&remote_b, &initial_a).unwrap();
    let runner_b: Arc<dyn TailscaleCommandRunner> = Arc::new(CorruptingRunner {
        remote_json: remote_b.clone(),
        corrupt_on_off: true,
        disconnected: AtomicBool::new(false),
    });
    let port_b = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let msg_b = release_tailscale_route(
        tmp_b.path(),
        OfflineRouteRelease { runner: Some(Some(runner_b)), route_lock_port: Some(port_b) },
    )
    .await
    .unwrap();
    assert!(msg_b.contains("Could not remove Aiden's Tailscale route"), "{msg_b}");
    assert_eq!(
        fs::read_to_string(&remote_b).unwrap(),
        "{corrupt-remote-settings",
        "corrupt remote.json must never be overwritten with empty object"
    );

    // Case C: clean offline disconnect removes only tailscaleOwnership and keeps other Remote settings.
    let tmp_c = tempfile::Builder::new().prefix("aiden-route-clean-").tempdir().unwrap();
    let remote_c = tmp_c.path().join("remote.json");
    fs::write(&remote_c, &initial_a).unwrap();
    let runner_c: Arc<dyn TailscaleCommandRunner> = Arc::new(CorruptingRunner {
        remote_json: remote_c.clone(),
        corrupt_on_off: false,
        disconnected: AtomicBool::new(false),
    });
    let port_c = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let msg_c = release_tailscale_route(
        tmp_c.path(),
        OfflineRouteRelease { runner: Some(Some(runner_c)), route_lock_port: Some(port_c) },
    )
    .await
    .unwrap();
    assert!(msg_c.contains("Removed Aiden's Tailscale route."), "{msg_c}");
    let after_c: serde_json::Value = serde_json::from_str(&fs::read_to_string(&remote_c).unwrap()).unwrap();
    assert_eq!(after_c.get("connectionMode").and_then(serde_json::Value::as_str), Some("both"));
    assert_eq!(after_c.get("lanPort").and_then(serde_json::Value::as_i64), Some(49320));
    assert!(after_c.get("tailscaleOwnership").is_none());
}

/// Major 11: `install_service` sets `0700` only on newly created directories and never chmods
/// existing directories.
#[cfg(unix)]
#[test]
fn install_service_does_not_chmod_existing_directories() {
    use std::os::unix::fs::PermissionsExt as _;

    let fake = fake_host("linux", vec![("loginctl show-user", ok_stdout("yes\n"))]);
    let existing_agent = PathBuf::from(&fake.local.agent_dir);
    fs::create_dir_all(&existing_agent).unwrap();
    fs::set_permissions(&existing_agent, fs::Permissions::from_mode(0o755)).unwrap();

    let systemd_dir = fake.home.join(".config").join("systemd").join("user");
    fs::create_dir_all(&systemd_dir).unwrap();
    fs::set_permissions(&systemd_dir, fs::Permissions::from_mode(0o755)).unwrap();

    install_service(&fake.host, &fake.local).unwrap();
    assert_eq!(fs::metadata(&existing_agent).unwrap().permissions().mode() & 0o777, 0o755);
    assert_eq!(fs::metadata(&systemd_dir).unwrap().permissions().mode() & 0o777, 0o755);

    let mut fresh_launch = fake.local.clone();
    let brand_new = fake.home.join("brand-new-agent");
    fresh_launch.agent_dir = brand_new.to_string_lossy().into_owned();
    install_service(&fake.host, &fresh_launch).unwrap();
    assert_eq!(fs::metadata(&brand_new).unwrap().permissions().mode() & 0o777, 0o700);
}

/// Major 12: native v0.6 install launches `<aiden-server> serve --no-pair` without requiring a `.js`
/// entry script, and uninstall recognizes the installed profile cleanly.
#[tokio::test]
async fn service_install_defaults_to_native_executable_without_js_entry() {
    let exe = fs::canonicalize(std::env::current_exe().unwrap()).unwrap();
    let exe_str = exe.to_string_lossy().into_owned();

    for platform in ["linux", "darwin"] {
        let fake = fake_host(platform, vec![("loginctl show-user", ok_stdout("yes\n"))]);
        let agent_dir = PathBuf::from(&fake.local.agent_dir);
        create_private_dir(&agent_dir);

        service_command(
            &agent_dir,
            &["install", "--network", "local", "--no-pair"],
            &fake.host,
            ServiceCommandOptions {
                ready: Some(Arc::new(|_, _| Box::pin(async { true }))),
                remote: Some(Arc::new(|_| Box::pin(async { Ok(serde_json::json!({})) }))),
                tty: Some(false),
                cli_entry: None,
                exec_path: None,
                env: Some(EnvSnapshot::from_pairs([("PATH", "/usr/bin:/bin")])),
                out: Some(Arc::new(|_| {})),
                err: Some(Arc::new(|_| {})),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let file = service_file(&fake.host).unwrap();
        let contents = fs::read_to_string(&file).unwrap();
        if platform == "linux" {
            assert!(contents.contains(&format!("ExecStart=\"{exe_str}\" \"serve\" \"--no-pair\"\n")), "{contents}");
        } else {
            assert!(
                contents.contains(&format!(
                    "<string>{exe_str}</string>\n    <string>serve</string>\n    <string>--no-pair</string>"
                )),
                "{contents}"
            );
        }

        // Uninstall must recognize and parse the native service file cleanly.
        service_command(
            &agent_dir,
            &["uninstall"],
            &fake.host,
            ServiceCommandOptions {
                release_route: Some(Arc::new(|_| Box::pin(async { Ok(None) }))),
                out: Some(Arc::new(|_| {})),
                err: Some(Arc::new(|_| {})),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(!file.exists(), "{platform}: native service file removed");
    }
}

/// Major 13: `service status` uses `serve_lifetime::daemon_status`, reporting `pid`, `startedAt`,
/// `socket`, `log` and recovering stale serve leases.
#[tokio::test]
async fn service_status_reports_full_daemon_status_and_recovers_stale_lease() {
    use tokio::net::UnixListener;

    let fake = fake_host("linux", vec![]);
    let agent_dir = PathBuf::from(&fake.local.agent_dir);
    create_private_dir(&agent_dir);

    // Stale serve lease (dead PID) + stale socket -> recovered and reported as not running.
    let stale_lock = agent_dir.join("serve.lock");
    create_private_dir(&stale_lock);
    fs::write(
        stale_lock.join("owner.json"),
        serde_json::json!({ "protocol": "flock-v1", "pid": 999_999_999, "startedAt": 123, "token": "stale" })
            .to_string(),
    )
    .unwrap();
    fs::write(agent_dir.join("serve.sock"), "").unwrap();

    let out_stale = Arc::new(Mutex::new(String::new()));
    let out_stale_cb = Arc::clone(&out_stale);
    service_command(
        &agent_dir,
        &["status"],
        &fake.host,
        ServiceCommandOptions {
            out: Some(Arc::new(move |text| out_stale_cb.lock().unwrap().push_str(text))),
            err: Some(Arc::new(|_| {})),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let stale_json: serde_json::Value = serde_json::from_str(&out_stale.lock().unwrap()).unwrap();
    assert_eq!(stale_json["server"]["running"], serde_json::Value::Bool(false));
    assert!(stale_json["server"]["socket"].as_str().unwrap().ends_with("serve.sock"));
    assert!(stale_json["server"]["log"].as_str().unwrap().ends_with("serve.log"));
    assert!(!stale_lock.exists(), "stale serve lease was recovered");

    // Live daemon -> reported with running=true, pid, startedAt, socket, log.
    let script_path = fake.home.join("fake-status-daemon.sh");
    fs::write(&script_path, "sleep 30 & wait\n").unwrap();
    let script_str = script_path.to_string_lossy().into_owned();
    let mut child = Command::new("/bin/sh").args([&script_str, "serve"]).spawn().unwrap();
    let child_pid = i64::from(child.id());
    let _sock = UnixListener::bind(agent_dir.join("serve.sock")).unwrap();
    create_private_dir(&stale_lock);
    fs::write(
        stale_lock.join("owner.json"),
        serde_json::json!({
            "protocol": "flock-v1",
            "pid": child_pid,
            "argv": ["/bin/sh", &script_str, "serve"],
            "startedAt": 1_700_000_000_000_i64,
            "token": "live-status",
        })
        .to_string(),
    )
    .unwrap();
    let guard_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(agent_dir.join("serve.lease.lock"))
        .unwrap();
    rustix::fs::flock(&guard_file, rustix::fs::FlockOperation::NonBlockingLockExclusive).unwrap();

    let out_live = Arc::new(Mutex::new(String::new()));
    let out_live_cb = Arc::clone(&out_live);
    service_command(
        &agent_dir,
        &["status"],
        &fake.host,
        ServiceCommandOptions {
            out: Some(Arc::new(move |text| out_live_cb.lock().unwrap().push_str(text))),
            err: Some(Arc::new(|_| {})),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    child.kill().ok();
    child.wait().ok();
    drop(guard_file);

    let live_json: serde_json::Value = serde_json::from_str(&out_live.lock().unwrap()).unwrap();
    assert_eq!(live_json["server"]["running"], serde_json::Value::Bool(true));
    assert_eq!(live_json["server"]["pid"], serde_json::json!(child_pid));
    assert_eq!(live_json["server"]["startedAt"], serde_json::json!(1_700_000_000_000_i64));
    assert!(live_json["server"]["socket"].as_str().unwrap().ends_with("serve.sock"));
    assert!(live_json["server"]["log"].as_str().unwrap().ends_with("serve.log"));
}

/// Minor 18: non-UTF-8 entries in unrelated `/proc/<pid>/environ` variables do not break profile
/// verification.
#[tokio::test]
async fn service_identity_accepts_non_utf8_unrelated_proc_environ_entries() {
    let mut fake = fake_host("linux", vec![]);
    let file = service_file(&fake.host).unwrap();
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, systemd_unit(&fake.local).unwrap()).unwrap();

    let agent_dir = fake.local.agent_dir.clone();
    let mut raw_env = b"RAW_BINARY=\xff\xfe\x80\0AIDEN_CODING_AGENT_DIR=".to_vec();
    raw_env.extend_from_slice(agent_dir.as_bytes());
    raw_env.extend_from_slice(b"\0TRAILING=\x99\0");
    fake.host.read_process_environment = Some(Arc::new(move |_| Ok(raw_env.clone())));

    let file_str = file.to_string_lossy().into_owned();
    let profile_bus = agent_dir.clone();
    let previous_run = Arc::clone(&fake.host.run);
    fake.host.run = Arc::new(move |command, args| {
        if command == "systemctl" && args.get(1).map(String::as_str) == Some("show") {
            let stdout = if args.iter().any(|a| a == "--property=FragmentPath") {
                format!("{file_str}\n")
            } else {
                "loaded\n".to_owned()
            };
            return CommandOutput { status: Some(0), stdout, stderr: String::new() };
        }
        if command == "busctl" {
            let data = match args.last().map(String::as_str) {
                Some("Environment") => {
                    serde_json::json!({ "type": "as", "data": [format!("AIDEN_CODING_AGENT_DIR={profile_bus}")] })
                }
                Some("EnvironmentFiles") => serde_json::json!({ "type": "a(sb)", "data": [] }),
                Some("UnsetEnvironment") => serde_json::json!({ "type": "as", "data": [] }),
                Some("MainPID") => serde_json::json!({ "type": "u", "data": 4242 }),
                _ => serde_json::json!({}),
            };
            return CommandOutput { status: Some(0), stdout: data.to_string(), stderr: String::new() };
        }
        previous_run(command, args)
    });

    service_command(
        Path::new(&agent_dir),
        &["uninstall"],
        &fake.host,
        ServiceCommandOptions {
            release_route: Some(Arc::new(|_| Box::pin(async { Ok(None) }))),
            out: Some(Arc::new(|_| {})),
            err: Some(Arc::new(|_| {})),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(!file.exists());
}

/// Minor 19: a loaded service whose on-disk file is unrecognized reports
/// `"Unrecognized installed service profile."` matching TS.
#[tokio::test]
async fn service_install_reports_unrecognized_installed_service_profile_for_foreign_file() {
    let mut fake = fake_host("darwin", vec![]);
    let file = service_file(&fake.host).unwrap();
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "<plist><dict><key>Label</key><string>foreign</string></dict></plist>").unwrap();

    let agent_dir = fake.local.agent_dir.clone();
    create_private_dir(Path::new(&agent_dir));
    let previous_run = Arc::clone(&fake.host.run);
    let profile_loaded = agent_dir.clone();
    fake.host.run = Arc::new(move |command, args| {
        if command == "launchctl" && args.first().map(String::as_str) == Some("print") {
            return CommandOutput {
                status: Some(0),
                stdout: format!("\tenvironment = {{\n\t\tAIDEN_CODING_AGENT_DIR => {profile_loaded}\n\t}}\n"),
                stderr: String::new(),
            };
        }
        previous_run(command, args)
    });

    let err = service_command(
        Path::new(&agent_dir),
        &["install", "--network", "local", "--no-pair"],
        &fake.host,
        ServiceCommandOptions {
            ready: Some(Arc::new(|_, _| Box::pin(async { true }))),
            remote: Some(Arc::new(|_| Box::pin(async { Ok(serde_json::json!({})) }))),
            tty: Some(false),
            out: Some(Arc::new(|_| {})),
            err: Some(Arc::new(|_| {})),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert_eq!(err, "Unrecognized installed service profile.");
}

/// Batch-3 Minor 2: when `AIDEN_CLI_ENTRY` is set, `service install` resolves `node` from `PATH`
/// to an absolute executable path instead of writing bare `"node"`.
#[cfg(unix)]
#[tokio::test]
async fn service_install_with_aiden_cli_entry_resolves_absolute_node_path() {
    use std::os::unix::fs::PermissionsExt as _;

    let bin_tmp = tempfile::Builder::new().prefix("aiden-node-bin-").tempdir().unwrap();
    let fake_node = bin_tmp.path().join("node");
    fs::write(&fake_node, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&fake_node, fs::Permissions::from_mode(0o755)).unwrap();
    let expected_node = fs::canonicalize(&fake_node).unwrap().to_string_lossy().into_owned();
    assert!(Path::new(&expected_node).is_absolute());

    let (_entry_dir, entry) = temp_entry_js();
    let expected_entry = fs::canonicalize(&entry).unwrap().to_string_lossy().into_owned();
    let env = EnvSnapshot::from_pairs([
        ("AIDEN_CLI_ENTRY", entry.to_string_lossy().as_ref()),
        ("PATH", bin_tmp.path().to_string_lossy().as_ref()),
    ]);

    for platform in ["linux", "darwin"] {
        let fake = fake_host(platform, vec![("loginctl show-user", ok_stdout("yes\n"))]);
        let agent_dir = PathBuf::from(&fake.local.agent_dir);
        create_private_dir(&agent_dir);

        service_command(
            &agent_dir,
            &["install", "--network", "local", "--no-pair"],
            &fake.host,
            ServiceCommandOptions {
                ready: Some(Arc::new(|_, _| Box::pin(async { true }))),
                remote: Some(Arc::new(|_| Box::pin(async { Ok(serde_json::json!({})) }))),
                tty: Some(false),
                cli_entry: None,
                exec_path: None,
                env: Some(env.clone()),
                out: Some(Arc::new(|_| {})),
                err: Some(Arc::new(|_| {})),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let contents = fs::read_to_string(service_file(&fake.host).unwrap()).unwrap();
        if platform == "linux" {
            assert!(
                contents
                    .contains(&format!("ExecStart=\"{expected_node}\" \"{expected_entry}\" \"serve\" \"--no-pair\"\n")),
                "{contents}"
            );
            assert!(!contents.contains("ExecStart=\"node\" "), "must not emit bare node: {contents}");
        } else {
            assert!(
                contents.contains(&format!(
                    "<string>{expected_node}</string>\n    <string>{expected_entry}</string>\n    <string>serve</string>\n    <string>--no-pair</string>"
                )),
                "{contents}"
            );
            assert!(!contents.contains("<string>node</string>"), "must not emit bare node: {contents}");
        }
    }
}

/// Batch-3 Minor 3: `server_analytics_context` defaults `app_dir` to the executable's directory
/// (matching `cli.rs`), not the process current working directory.
#[test]
fn server_analytics_context_defaults_app_dir_to_executable_dir() {
    let agent_tmp = tempfile::Builder::new().prefix("aiden-svc-analytics-").tempdir().unwrap();
    let expected_app_dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let ctx = server_analytics_context(agent_tmp.path(), &EnvSnapshot::default(), Arc::new(|_| {}), false);
    assert_eq!(ctx.app_dir, expected_app_dir);

    let custom_entry = agent_tmp.path().join("bundle").join("cli.js");
    let with_entry = EnvSnapshot::from_pairs([("AIDEN_CLI_ENTRY", custom_entry.to_string_lossy().as_ref())]);
    let ctx_entry = server_analytics_context(agent_tmp.path(), &with_entry, Arc::new(|_| {}), false);
    assert_eq!(ctx_entry.app_dir, agent_tmp.path().join("bundle"));
}
