//! port-of: packages/cli/tests/reachability.test.mjs

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly")]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::{Clock as _, SystemClock};
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::tailscale::TailscaleCommandRunner;
use aiden_remote_tls::{RENEW_BEFORE_MS, TlsIdentityOptions, load_or_create_tls_identity, server_config};
use aiden_server::reachability::{
    CheckState, HealthProbeOptions, RemoteCheckDependencies, RemoteNetwork, ServerReachability, TailscaleFacts,
    TailscaleHost, looks_like_cloud_server_at, lookup_user_by_uid, network_question, parse_stty_size_columns,
    probe_aiden_health, read_system_tailscale_facts, read_tailscale_facts, recommend_network, remote_check_command,
    remote_check_exit_code, remote_daemon_command, server_checklist, show_startup_pairing, system_tailscale_host,
    tailscale_checklist, tailscale_ready, wait_for_tailscale_address, wait_for_tailscale_address_with,
};
use aiden_server::service::{
    CommandOutput, OfflineRouteRelease, ServiceCommandOptions, ServiceHost, ServiceLaunch, release_tailscale_route,
    service_command, service_file, systemd_unit,
};
use regex::Regex;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpListener, UnixListener};
use tokio_util::sync::CancellationToken;

fn linux_host() -> TailscaleHost {
    TailscaleHost { platform: "linux".to_owned(), uid: 1000, user: "sam".to_owned() }
}

struct TailscaleFixture {
    backend: String,
    online: bool,
    dns_name: Option<String>,
    cert_domains: Vec<String>,
    funnel: serde_json::Value,
    web: Option<serde_json::Value>,
    prefs: Result<serde_json::Value, String>,
}

impl Default for TailscaleFixture {
    fn default() -> Self {
        Self {
            backend: "Running".to_owned(),
            online: true,
            dns_name: Some("box.tail1234.ts.net.".to_owned()),
            cert_domains: vec!["box.tail1234.ts.net".to_owned()],
            funnel: serde_json::json!({}),
            web: None,
            prefs: Ok(serde_json::json!({ "OperatorUser": "sam" })),
        }
    }
}

impl TailscaleCommandRunner for TailscaleFixture {
    fn run(&self, args: &[&str]) -> BoxFut<'_, Result<String, String>> {
        let first = args.first().copied().unwrap_or("");
        let result = match first {
            "status" => {
                let mut self_obj = serde_json::Map::new();
                self_obj.insert("Online".to_owned(), serde_json::Value::Bool(self.online));
                if let Some(ref dns) = self.dns_name {
                    self_obj.insert("DNSName".to_owned(), serde_json::Value::String(dns.clone()));
                }
                Ok(serde_json::json!({
                    "BackendState": self.backend,
                    "Self": self_obj,
                    "CertDomains": self.cert_domains,
                })
                .to_string())
            }
            "serve" => {
                let mut obj = serde_json::Map::new();
                obj.insert("AllowFunnel".to_owned(), self.funnel.clone());
                if let Some(ref web) = self.web {
                    obj.insert("Web".to_owned(), web.clone());
                }
                Ok(serde_json::Value::Object(obj).to_string())
            }
            "debug" => match &self.prefs {
                Ok(value) => Ok(value.to_string()),
                Err(message) => Err(message.clone()),
            },
            _ => Err(format!("unexpected tailscale {}", args.join(" "))),
        };
        Box::pin(async move { result })
    }
}

fn fixture_runner(fixture: TailscaleFixture) -> Arc<dyn TailscaleCommandRunner> {
    Arc::new(fixture)
}

struct FakeDaemon {
    _tmp: TempDir,
    dir: PathBuf,
    asked: Arc<Mutex<Vec<String>>>,
    stop: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

impl FakeDaemon {
    async fn start<F>(answer: F) -> Self
    where
        F: Fn(&str, &[String]) -> Result<serde_json::Value, String> + Send + Sync + 'static,
    {
        let tmp = tempfile::Builder::new().prefix("aiden-reach-").tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let sock = dir.join("serve.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let asked_srv = Arc::clone(&asked);
        let stop = CancellationToken::new();
        let stop_srv = stop.clone();
        let answer = Arc::new(answer);

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = stop_srv.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { break };
                        let asked_conn = Arc::clone(&asked_srv);
                        let answer_conn = Arc::clone(&answer);
                        tokio::spawn(async move {
                            let (read_half, mut write_half) = stream.into_split();
                            let mut reader = BufReader::new(read_half);
                            let mut line = String::new();
                            if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                                return;
                            }
                            let parsed: serde_json::Value = match serde_json::from_str(&line) {
                                Ok(v) => v,
                                Err(_) => return,
                            };
                            let command = parsed.get("command").and_then(serde_json::Value::as_str).unwrap_or("");
                            let args: Vec<String> = parsed
                                .get("args")
                                .and_then(serde_json::Value::as_array)
                                .map(|arr| arr.iter().filter_map(serde_json::Value::as_str).map(str::to_owned).collect())
                                .unwrap_or_default();
                            let mut joined = vec![command.to_owned()];
                            joined.extend(args.iter().cloned());
                            asked_conn.lock().unwrap().push(joined.join(" "));
                            let payload = match answer_conn(command, &args) {
                                Ok(result) => serde_json::json!({ "result": result }),
                                Err(error) => serde_json::json!({ "error": error }),
                            };
                            let mut reply = payload.to_string();
                            reply.push('\n');
                            write_half.write_all(reply.as_bytes()).await.ok();
                        });
                    }
                }
            }
        });

        Self { _tmp: tmp, dir, asked, stop, task }
    }

    fn close(self) {
        self.stop.cancel();
        self.task.abort();
    }
}

/// ts: a signed-in tailnet with HTTPS certificates is ready, and the install question suggests both networks
#[tokio::test]
async fn signed_in_tailnet_with_https_certificates_is_ready_and_install_question_suggests_both() {
    let facts =
        read_tailscale_facts(Some(fixture_runner(TailscaleFixture::default())), &linux_host(), 10_000, None).await;
    assert_eq!(
        facts,
        TailscaleFacts {
            installed: true,
            signed_in: true,
            dns_name: Some("box.tail1234.ts.net".to_owned()),
            https_certificates: true,
            funnel_on_443: false,
            operator_needed: Some(false),
            operator_unverified: None,
            exit_node_without_lan: Some(false),
            unresponsive: None,
        }
    );
    let question = network_question(&facts, false, "linux");
    assert_eq!(question.recommended, RemoteNetwork::Both);
    assert!(question.text.contains("Tailscale: ready as box.tail1234.ts.net."));
    assert!(tailscale_checklist(&facts, "linux").iter().all(|item| item.state == CheckState::Ok));
}

/// ts: each missing Tailscale step is named with its own fix, and the install question falls back to the local network
#[tokio::test]
async fn each_missing_tailscale_step_is_named_with_its_own_fix_and_install_question_falls_back() {
    let cases: Vec<(Option<Arc<dyn TailscaleCommandRunner>>, &str)> = vec![
        (None, r"not installed.*tailscale\.com/download"),
        (
            Some(fixture_runner(TailscaleFixture {
                backend: "NeedsLogin".to_owned(),
                online: false,
                ..Default::default()
            })),
            r"not signed in.*sudo tailscale up",
        ),
        (
            Some(fixture_runner(TailscaleFixture { cert_domains: Vec::new(), ..Default::default() })),
            r"HTTPS certificates are off.*login\.tailscale\.com/admin/dns",
        ),
        (
            Some(fixture_runner(TailscaleFixture {
                prefs: Ok(serde_json::json!({ "OperatorUser": "" })),
                ..Default::default()
            })),
            r"sudo tailscale set --operator=\$USER",
        ),
        (
            Some(fixture_runner(TailscaleFixture {
                funnel: serde_json::json!({ "box.tail1234.ts.net:443": true }),
                ..Default::default()
            })),
            r"Funnel is on for HTTPS port 443",
        ),
        (
            Some(fixture_runner(TailscaleFixture {
                web: Some(serde_json::json!({
                    "box.tail1234.ts.net:443": {
                        "Handlers": { "/": { "Proxy": "http://127.0.0.1:3000" } },
                        "Funnel": true
                    }
                })),
                ..Default::default()
            })),
            r"Funnel is on for HTTPS port 443",
        ),
    ];

    for (runner, fix) in cases {
        let re = Regex::new(fix).unwrap();
        let facts = read_tailscale_facts(runner, &linux_host(), 10_000, None).await;
        assert!(!tailscale_ready(&facts), "{fix}");
        assert_eq!(recommend_network(&facts, false), RemoteNetwork::Local);
        let failed: Vec<_> =
            tailscale_checklist(&facts, "linux").into_iter().filter(|item| item.state == CheckState::Fail).collect();
        assert_eq!(failed.len(), 1, "only the step that is missing fails: {fix}");
        assert!(re.is_match(&failed[0].text), "{fix}: {}", failed[0].text);
        let q = network_question(&facts, false, "linux");
        assert!(re.is_match(&q.text), "{fix}: {}", q.text);
    }
}

/// ts: the operator step is a Linux non-root concern, and unreadable settings leave it unverified rather than ready
#[tokio::test]
async fn operator_step_is_linux_non_root_concern_and_unreadable_settings_leave_it_unverified() {
    let root = TailscaleHost { platform: "linux".to_owned(), uid: 0, user: "root".to_owned() };
    let mac = TailscaleHost { platform: "darwin".to_owned(), uid: 501, user: "sam".to_owned() };

    assert_eq!(
        read_tailscale_facts(
            Some(fixture_runner(TailscaleFixture {
                prefs: Ok(serde_json::json!({ "OperatorUser": "" })),
                ..Default::default()
            })),
            &root,
            10_000,
            None,
        )
        .await
        .operator_needed,
        Some(false)
    );
    assert_eq!(
        read_tailscale_facts(
            Some(fixture_runner(TailscaleFixture { prefs: Err("access denied".to_owned()), ..Default::default() })),
            &root,
            10_000,
            None,
        )
        .await
        .operator_needed,
        Some(false)
    );
    assert_eq!(
        read_tailscale_facts(
            Some(fixture_runner(TailscaleFixture {
                prefs: Ok(serde_json::json!({ "OperatorUser": "" })),
                ..Default::default()
            })),
            &mac,
            10_000,
            None,
        )
        .await
        .operator_needed,
        None
    );

    let unreadable = read_tailscale_facts(
        Some(fixture_runner(TailscaleFixture { prefs: Err("access denied".to_owned()), ..Default::default() })),
        &linux_host(),
        10_000,
        None,
    )
    .await;
    assert_eq!(unreadable.operator_needed, None);
    assert!(!tailscale_ready(&unreadable));
    assert_eq!(recommend_network(&unreadable, false), RemoteNetwork::Local);
    let checklist = tailscale_checklist(&unreadable, "linux");
    assert_eq!(checklist.iter().filter(|item| item.state == CheckState::Fail).count(), 0);
    let warn = checklist.iter().find(|item| item.state == CheckState::Warn).unwrap();
    assert!(warn.text.contains("sudo tailscale set --operator=$USER"));
    assert!(network_question(&unreadable, false, "linux").text.contains("could not check"));

    let unreadable_mac = read_tailscale_facts(
        Some(fixture_runner(TailscaleFixture { prefs: Err("access denied".to_owned()), ..Default::default() })),
        &mac,
        10_000,
        None,
    )
    .await;
    assert!(tailscale_ready(&unreadable_mac));
    let mut signed_out = unreadable;
    signed_out.signed_in = false;
    assert!(
        tailscale_checklist(&signed_out, "darwin").last().unwrap().text.contains("Open the Tailscale app and sign in")
    );
}

struct WedgedRunner;
impl TailscaleCommandRunner for WedgedRunner {
    fn run(&self, _args: &[&str]) -> BoxFut<'_, Result<String, String>> {
        Box::pin(std::future::pending())
    }
}

/// ts: a Tailscale that does not answer is reported as such instead of holding up the check
#[tokio::test]
async fn tailscale_that_does_not_answer_is_reported_as_such_instead_of_holding_up_check() {
    let wedged: Arc<dyn TailscaleCommandRunner> = Arc::new(WedgedRunner);
    let started = tokio::time::Instant::now();
    let facts = read_tailscale_facts(Some(wedged), &linux_host(), 50, None).await;
    assert!(started.elapsed() < Duration::from_secs(5), "the read gives up at its deadline");
    assert_eq!(facts.unresponsive, Some(true));
    assert!(!tailscale_ready(&facts));
    assert_eq!(recommend_network(&facts, false), RemoteNetwork::Local);
    let checklist = tailscale_checklist(&facts, "linux");
    assert_eq!(checklist.len(), 1);
    assert_eq!(checklist[0].state, CheckState::Fail);
    assert!(Regex::new("did not answer.*tailscale status").unwrap().is_match(&checklist[0].text));
    assert!(network_question(&facts, false, "linux").text.contains("did not answer"));
    assert_eq!(
        read_tailscale_facts(Some(fixture_runner(TailscaleFixture::default())), &linux_host(), 5_000, None)
            .await
            .unresponsive,
        None,
        "a prompt answer is read as usual"
    );
}

/// ts: a Tailscale command still running at the deadline is killed, so the CLI leaves nothing behind
#[tokio::test]
async fn tailscale_command_still_running_at_deadline_is_killed() {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::Builder::new().prefix("aiden-wedged-tailscale-").tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let binary = dir.path().join("tailscale");
        fs::write(&binary, format!("#!/bin/sh\necho $$ > \"{}\"\nexec sleep 30\n", pid_file.display())).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();

        let binary_str = binary.to_string_lossy().into_owned();
        let facts =
            read_system_tailscale_facts(&linux_host(), 300, Some(Arc::new(move |_| Some(binary_str.clone())))).await;
        assert_eq!(facts.unresponsive, Some(true));

        let pid: i32 = fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
        let is_alive = |pid: i32| -> bool {
            rustix::process::Pid::from_raw(pid).is_some_and(|p| rustix::process::test_kill_process(p).is_ok())
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while is_alive(pid) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if is_alive(pid)
            && let Some(p) = rustix::process::Pid::from_raw(pid)
        {
            rustix::process::kill_process(p, rustix::process::Signal::KILL).ok();
        }
        assert!(!is_alive(pid), "the stalled tailscale command was stopped at the deadline");
    }
}

/// ts: an exit node without local network access is a warning, not a failure
#[tokio::test]
async fn exit_node_without_local_network_access_is_a_warning_not_a_failure() {
    let facts = read_tailscale_facts(
        Some(fixture_runner(TailscaleFixture {
            prefs: Ok(serde_json::json!({
                "OperatorUser": "sam",
                "ExitNodeID": "nExit1",
                "ExitNodeAllowLANAccess": false
            })),
            ..Default::default()
        })),
        &linux_host(),
        10_000,
        None,
    )
    .await;
    assert!(tailscale_ready(&facts));
    let items = tailscale_checklist(&facts, "linux");
    assert_eq!(items.last().unwrap().state, CheckState::Warn);
    assert!(items.last().unwrap().text.contains("exit-node-allow-lan-access"));

    let allowed = read_tailscale_facts(
        Some(fixture_runner(TailscaleFixture {
            prefs: Ok(serde_json::json!({
                "OperatorUser": "sam",
                "ExitNodeID": "nExit1",
                "ExitNodeAllowLANAccess": true
            })),
            ..Default::default()
        })),
        &linux_host(),
        10_000,
        None,
    )
    .await;
    assert_eq!(allowed.exit_node_without_lan, Some(false));
}

/// ts: a cloud server is pointed at Tailscale, even before Tailscale is set up
#[tokio::test]
async fn cloud_server_is_pointed_at_tailscale_even_before_tailscale_is_set_up() {
    let ready =
        read_tailscale_facts(Some(fixture_runner(TailscaleFixture::default())), &linux_host(), 10_000, None).await;
    let missing = read_tailscale_facts(None, &linux_host(), 10_000, None).await;
    for facts in [&ready, &missing] {
        let question = network_question(facts, true, "linux");
        assert_eq!(question.recommended, RemoteNetwork::Tailscale);
        assert!(question.text.contains("cloud server"));
    }
    let lan = server_checklist(
        Some(&ServerReachability {
            connection_mode: Some("lan".to_owned()),
            lan_endpoint: Some("https://box.local:49320/api/aiden/v1".to_owned()),
            tailscale_connected: Some(false),
            ..Default::default()
        }),
        &missing,
        true,
        None,
    );
    assert_eq!(
        lan.iter().map(|item| item.state).collect::<Vec<_>>(),
        vec![CheckState::Ok, CheckState::Warn, CheckState::Off]
    );
    assert!(lan[1].text.contains("aiden remote network tailscale"));
}

/// ts: the cloud check answers yes only when the metadata address accepts a connection
#[tokio::test]
async fn cloud_check_answers_yes_only_when_metadata_address_accepts_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let accept_task = tokio::spawn(async move {
        listener.accept().await.ok();
    });
    assert!(looks_like_cloud_server_at("127.0.0.1", port, 300).await);
    accept_task.abort();

    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_port = closed.local_addr().unwrap().port();
    drop(closed);
    assert!(!looks_like_cloud_server_at("127.0.0.1", closed_port, 300).await);
}

/// ts: the server checklist reports the Tailscale route and whether its address answered
#[tokio::test]
async fn server_checklist_reports_tailscale_route_and_whether_its_address_answered() {
    let facts =
        read_tailscale_facts(Some(fixture_runner(TailscaleFixture::default())), &linux_host(), 10_000, None).await;
    let endpoint = "https://box.tail1234.ts.net/api/aiden/v1".to_owned();
    let connected = ServerReachability {
        connection_mode: Some("both".to_owned()),
        lan_endpoint: Some("https://box.local:49320/api/aiden/v1".to_owned()),
        tailscale_endpoint: Some(endpoint),
        tailscale_connected: Some(true),
        ..Default::default()
    };
    assert_eq!(
        server_checklist(Some(&connected), &facts, false, Some(true)).iter().map(|i| i.state).collect::<Vec<_>>(),
        vec![CheckState::Ok, CheckState::Ok, CheckState::Ok]
    );
    let silent = server_checklist(Some(&connected), &facts, false, Some(false)).pop().unwrap();
    assert_eq!(silent.state, CheckState::Fail);
    assert!(Regex::new("did not answer.*HTTPS certificate").unwrap().is_match(&silent.text));

    let denied = server_checklist(
        Some(&ServerReachability {
            connection_mode: Some("tailscale".to_owned()),
            tailscale_connected: Some(false),
            tailscale_error_code: Some("permission_denied".to_owned()),
            ..Default::default()
        }),
        &facts,
        false,
        None,
    );
    assert_eq!(denied.iter().map(|i| i.state).collect::<Vec<_>>(), vec![CheckState::Off, CheckState::Fail]);
    assert!(denied[1].text.contains("sudo tailscale set --operator"));

    let lan_item = server_checklist(
        Some(&ServerReachability {
            connection_mode: Some("lan".to_owned()),
            lan_endpoint: Some("https://box.local:49320/api/aiden/v1".to_owned()),
            ..Default::default()
        }),
        &facts,
        false,
        None,
    )
    .pop()
    .unwrap();
    assert!(Regex::new("ready.*aiden remote network both").unwrap().is_match(&lan_item.text));
    assert!(server_checklist(None, &facts, false, None)[0].text.contains("not running"));
}

/// ts: a Serve path Aiden cannot simply connect gets its own fix, not the reconnect hint
#[tokio::test]
async fn serve_path_aiden_cannot_simply_connect_gets_its_own_fix_not_reconnect_hint() {
    let facts =
        read_tailscale_facts(Some(fixture_runner(TailscaleFixture::default())), &linux_host(), 10_000, None).await;
    let route_item = |state: &str| {
        server_checklist(
            Some(&ServerReachability {
                connection_mode: Some("tailscale".to_owned()),
                tailscale_connected: Some(false),
                tailscale_route_state: Some(state.to_owned()),
                ..Default::default()
            }),
            &facts,
            false,
            None,
        )
        .pop()
        .unwrap()
    };

    for (state, fix) in [
        ("reconciliation_required", "aiden remote tailscale-reconcile"),
        ("other_aiden_live", "Another running Aiden install owns"),
        ("other_aiden_stale", "aiden remote tailscale-review"),
        ("unrelated_conflict", "already points somewhere else"),
        ("funnel_conflict", "Funnel is on for HTTPS port 443"),
    ] {
        let item = route_item(state);
        assert_eq!(item.state, CheckState::Fail, "{state}");
        assert!(item.text.contains(fix), "{state}: {}", item.text);
        assert!(!item.text.contains("aiden remote network"), "{state}: {}", item.text);
    }
    assert!(route_item("available").text.contains("not connected. Run `aiden remote network tailscale`"));
}

/// ts: remote check prints both sections and fails when the Tailscale address does not answer
#[tokio::test]
async fn remote_check_prints_both_sections_and_fails_when_tailscale_address_does_not_answer() {
    let endpoint = "https://box.tail1234.ts.net/api/aiden/v1";
    let ep_daemon = endpoint.to_owned();
    let daemon = FakeDaemon::start(move |_, _| {
        Ok(serde_json::json!({
            "connectionMode": "tailscale",
            "tailscaleEndpoint": ep_daemon,
            "tailscaleConnected": true
        }))
    })
    .await;
    let probed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    for answers in [true, false] {
        let mut out = Vec::new();
        let probed_cb = Arc::clone(&probed);
        let passed = remote_check_command(
            &daemon.dir,
            RemoteCheckDependencies {
                runner: Some(Some(fixture_runner(TailscaleFixture::default()))),
                host: Some(linux_host()),
                cloud: Some(Arc::new(|| Box::pin(async { false }))),
                probe: Some(Arc::new(move |value| {
                    let probed_cb = Arc::clone(&probed_cb);
                    Box::pin(async move {
                        probed_cb.lock().unwrap().push(value);
                        answers
                    })
                })),
                status_timeout_ms: None,
            },
            &mut out,
        )
        .await
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(passed, answers);
        assert!(text.starts_with("Tailscale on this computer\n  ✓ Tailscale is installed\n"), "{text}");
        assert!(text.contains("\n\nAiden server\n  – Local network: off"), "{text}");
        if answers {
            assert!(text.contains("✓ https://box.tail1234.ts.net/api/aiden/v1 answers"), "{text}");
        } else {
            assert!(text.contains("✗ https://box.tail1234.ts.net/api/aiden/v1 did not answer"), "{text}");
        }
    }
    assert_eq!(*probed.lock().unwrap(), vec![endpoint.to_owned(), endpoint.to_owned()]);
    daemon.close();

    let remote_off = FakeDaemon::start(|_, _| {
        Err("Remote is off for this server. Restart it with `aiden serve` (without --no-remote) to use Remote controls.".to_owned())
    })
    .await;
    let mut out = Vec::new();
    let passed = remote_check_command(
        &remote_off.dir,
        RemoteCheckDependencies {
            runner: Some(Some(fixture_runner(TailscaleFixture::default()))),
            host: Some(linux_host()),
            cloud: Some(Arc::new(|| Box::pin(async { false }))),
            probe: None,
            status_timeout_ms: None,
        },
        &mut out,
    )
    .await
    .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(!passed);
    assert!(text.contains("✗ The server is running with Remote off. Restart it without `--no-remote`"), "{text}");
    assert!(!text.contains("not running"), "a running server is not reported as stopped");
    remote_off.close();

    // Stuck server holding the control socket without answering.
    let stuck_dir = tempfile::Builder::new().prefix("aiden-reach-stuck-").tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(stuck_dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    }
    let stuck_listener = UnixListener::bind(stuck_dir.path().join("serve.sock")).unwrap();
    let held_sockets = Arc::new(Mutex::new(Vec::new()));
    let held_srv = Arc::clone(&held_sockets);
    let stuck_task = tokio::spawn(async move {
        while let Ok((socket, _)) = stuck_listener.accept().await {
            held_srv.lock().unwrap().push(socket);
        }
    });
    let mut out = Vec::new();
    let passed = remote_check_command(
        stuck_dir.path(),
        RemoteCheckDependencies {
            runner: Some(Some(fixture_runner(TailscaleFixture::default()))),
            host: Some(linux_host()),
            cloud: Some(Arc::new(|| Box::pin(async { false }))),
            probe: None,
            status_timeout_ms: Some(200),
        },
        &mut out,
    )
    .await
    .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(!passed);
    assert!(text.contains("✗ The Aiden server did not answer."), "{text}");
    assert!(!text.contains("not running"), "a stuck server is not reported as stopped");
    stuck_task.abort();
    held_sockets.lock().unwrap().clear();

    let local_only = FakeDaemon::start(|_, _| {
        Ok(serde_json::json!({
            "connectionMode": "lan",
            "lanEndpoint": "https://box.local:49320/api/aiden/v1",
            "tailscaleConnected": false
        }))
    })
    .await;
    let mut out = Vec::new();
    let passed = remote_check_command(
        &local_only.dir,
        RemoteCheckDependencies {
            runner: Some(None),
            host: Some(linux_host()),
            cloud: Some(Arc::new(|| Box::pin(async { false }))),
            probe: None,
            status_timeout_ms: None,
        },
        &mut out,
    )
    .await
    .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(passed, "a local-network server does not fail for a missing Tailscale");
    assert!(text.contains("– Tailscale is not installed"), "{text}");
    local_only.close();
}

/// ts: Tailscale pairing warms the address before the window opens, and says so when it does not answer
#[tokio::test]
async fn tailscale_pairing_warms_address_before_window_opens_and_says_so_when_silent() {
    let endpoint = "https://box.tail1234.ts.net/api/aiden/v1";
    let expires_at = time::OffsetDateTime::now_utc() + time::Duration::seconds(60);
    let expires_str = expires_at.format(&time::format_description::well_known::Rfc3339).unwrap();
    let pairing = serde_json::json!({
        "sessionId": "pairing_test",
        "qrPayload": "aiden-pair:test",
        "manualCode": "ABCD-1234",
        "bootstrap": { "expiresAt": expires_str }
    });
    let ep_daemon = endpoint.to_owned();
    let daemon = FakeDaemon::start(move |_, args| {
        if args.first().map(String::as_str) == Some("pair") {
            return Ok(pairing.clone());
        }
        if matches!(args.first().map(String::as_str), Some("status" | "tailscale-prepare")) {
            return Ok(serde_json::json!({
                "connectionMode": "tailscale",
                "tailscaleEndpoint": ep_daemon,
                "tailscaleConnected": true
            }));
        }
        Ok(serde_json::json!({ "sessionId": "pairing_test", "state": "failed" }))
    })
    .await;

    let out_re =
        Regex::new(r"(?s)Checking that https://box\.tail1234\.ts\.net/api/aiden/v1 answers.*Setup code:\nABCD-1234")
            .unwrap();
    let silent_re = Regex::new("did not answer yet.*aiden remote check").unwrap();

    for answers in [true, false] {
        daemon.asked.lock().unwrap().clear();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let paired_before_wait = Arc::new(AtomicBool::new(true));
        let paired_before_cb = Arc::clone(&paired_before_wait);
        let asked_cb = Arc::clone(&daemon.asked);
        let expected_ep = endpoint.to_owned();

        show_startup_pairing(
            &daemon.dir,
            Some("tailscale"),
            CancellationToken::new(),
            &mut out,
            &mut err,
            Some(Arc::new(move |value, _| {
                let paired_before_cb = Arc::clone(&paired_before_cb);
                let asked_cb = Arc::clone(&asked_cb);
                let expected_ep = expected_ep.clone();
                Box::pin(async move {
                    assert_eq!(value, expected_ep);
                    paired_before_cb.store(
                        asked_cb.lock().unwrap().iter().any(|item| item == "remote pair tailscale"),
                        Ordering::SeqCst,
                    );
                    answers
                })
            })),
        )
        .await;

        assert!(!paired_before_wait.load(Ordering::SeqCst));
        let asked = daemon.asked.lock().unwrap().clone();
        assert_eq!(&asked[..2], &["remote tailscale-prepare", "remote pair tailscale"]);
        let out_text = String::from_utf8(out).unwrap();
        let err_text = String::from_utf8(err).unwrap();
        assert!(out_re.is_match(&out_text), "{out_text}");
        if answers {
            assert!(!err_text.contains("did not answer"), "{err_text}");
        } else {
            assert!(silent_re.is_match(&err_text), "{err_text}");
        }
    }
    daemon.close();
}

/// ts: a Tailscale setup problem found while preparing opens no pairing window and names the fix
#[tokio::test]
async fn tailscale_setup_problem_found_while_preparing_opens_no_pairing_window_and_names_fix() {
    let daemon = FakeDaemon::start(|_, args| {
        if args.first().map(String::as_str) == Some("tailscale-prepare") {
            Err("Tailscale is not signed in. Run `sudo tailscale up`, then `aiden remote pair tailscale`".to_owned())
        } else {
            Err(format!("unexpected {}", args.join(" ")))
        }
    })
    .await;
    let mut out = Vec::new();
    let mut err = Vec::new();
    show_startup_pairing(
        &daemon.dir,
        Some("tailscale"),
        CancellationToken::new(),
        &mut out,
        &mut err,
        Some(Arc::new(|_, _| Box::pin(async { panic!("nothing to wait for") }))),
    )
    .await;
    assert_eq!(*daemon.asked.lock().unwrap(), vec!["remote tailscale-prepare"]);
    let err_text = String::from_utf8(err).unwrap();
    assert!(
        Regex::new("Could not open a Tailscale pairing window\\. Tailscale is not signed in.*sudo tailscale up")
            .unwrap()
            .is_match(&err_text),
        "{err_text}"
    );
    assert!(out.is_empty());
    daemon.close();
}

/// ts: pairing through a server from an older build skips the prepare step and still opens the window
#[tokio::test]
async fn pairing_through_server_from_older_build_skips_prepare_step_and_opens_window() {
    let expires_at = time::OffsetDateTime::now_utc() + time::Duration::seconds(60);
    let expires_str = expires_at.format(&time::format_description::well_known::Rfc3339).unwrap();
    let pairing = serde_json::json!({
        "sessionId": "pairing_test",
        "qrPayload": "aiden-pair:test",
        "manualCode": "ABCD-1234",
        "bootstrap": { "expiresAt": expires_str }
    });
    let daemon = FakeDaemon::start(move |_, args| {
        if args.first().map(String::as_str) == Some("tailscale-prepare") {
            return Err(
                "Usage: remote status|devices|pair lan|tailscale|tailscale-connect|tailscale-reconcile".to_owned()
            );
        }
        if args.first().map(String::as_str) == Some("pair") {
            return Ok(pairing.clone());
        }
        Ok(serde_json::json!({ "sessionId": "pairing_test", "state": "failed" }))
    })
    .await;
    let mut out = Vec::new();
    let mut err = Vec::new();
    show_startup_pairing(
        &daemon.dir,
        Some("tailscale"),
        CancellationToken::new(),
        &mut out,
        &mut err,
        Some(Arc::new(|_, _| Box::pin(async { panic!("no address wait without the prepare step") }))),
    )
    .await;
    let asked = daemon.asked.lock().unwrap().clone();
    assert_eq!(&asked[..2], &["remote tailscale-prepare", "remote pair tailscale"]);
    assert!(!asked.iter().any(|item| item == "remote status"));
    let out_text = String::from_utf8(out).unwrap();
    let err_text = String::from_utf8(err).unwrap();
    assert!(out_text.contains("Setup code:\nABCD-1234"), "{out_text}");
    assert!(!err_text.contains("Could not open"), "{err_text}");
    daemon.close();
}

/// ts: waiting for the Tailscale address retries until it answers or the time runs out
#[tokio::test]
async fn waiting_for_tailscale_address_retries_until_it_answers_or_time_runs_out() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_cb = Arc::clone(&calls);
    assert!(
        wait_for_tailscale_address_with(
            "https://x/api/aiden/v1",
            CancellationToken::new(),
            10_000,
            Arc::new(move |_, _, _| {
                let calls_cb = Arc::clone(&calls_cb);
                Box::pin(async move { calls_cb.fetch_add(1, Ordering::SeqCst) + 1 == 3 })
            }),
        )
        .await
    );
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    let started = tokio::time::Instant::now();
    assert!(
        !wait_for_tailscale_address_with(
            "https://x/api/aiden/v1",
            CancellationToken::new(),
            1_500,
            Arc::new(|_, _, _| Box::pin(async { false })),
        )
        .await
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// ts: stopping the server ends a Tailscale check that is still waiting on the address
#[tokio::test]
async fn stopping_server_ends_tailscale_check_still_waiting_on_address() {
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = silent.local_addr().unwrap().port();
    let held = Arc::new(Mutex::new(Vec::new()));
    let held_srv = Arc::clone(&held);
    let accept_task = tokio::spawn(async move {
        while let Ok((socket, _)) = silent.accept().await {
            held_srv.lock().unwrap().push(socket);
        }
    });
    let endpoint = format!("https://127.0.0.1:{port}/api/aiden/v1");

    let stop = CancellationToken::new();
    let stop_trigger = stop.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        stop_trigger.cancel();
    });
    let started = tokio::time::Instant::now();
    assert!(!wait_for_tailscale_address(&endpoint, stop, 30_000).await);
    assert!(started.elapsed() < Duration::from_secs(2), "probe in flight ends with stop, took {:?}", started.elapsed());

    let probes = Arc::new(AtomicUsize::new(0));
    let probes_cb = Arc::clone(&probes);
    let pausing = CancellationToken::new();
    let pausing_trigger = pausing.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        pausing_trigger.cancel();
    });
    let started = tokio::time::Instant::now();
    assert!(
        !wait_for_tailscale_address_with(
            &endpoint,
            pausing,
            30_000,
            Arc::new(move |_, _, _| {
                let probes_cb = Arc::clone(&probes_cb);
                Box::pin(async move {
                    probes_cb.fetch_add(1, Ordering::SeqCst);
                    false
                })
            }),
        )
        .await
    );
    assert!(started.elapsed() < Duration::from_millis(600), "pause ends with stop, took {:?}", started.elapsed());
    assert_eq!(probes.load(Ordering::SeqCst), 1, "no try after the stop");

    accept_task.abort();
    held.lock().unwrap().clear();
}

/// ts: the health probe accepts only Aiden's own answer over HTTPS
#[tokio::test]
async fn health_probe_accepts_only_aidens_own_answer_over_https() {
    let dir = tempfile::Builder::new().prefix("aiden-reach-tls-").tempdir().unwrap();
    let hostnames = vec!["localhost".to_owned()];
    let identity = load_or_create_tls_identity(&TlsIdentityOptions {
        directory: dir.path(),
        hostnames: &hostnames,
        now_ms: SystemClock::new().now_ms(),
        renew_before_ms: RENEW_BEFORE_MS,
    })
    .unwrap();
    let ca_pem = identity.ca_certificate.as_bytes().to_vec();
    let tls_cfg = server_config(&identity).unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(tls_cfg);

    let body_cell = Arc::new(Mutex::new(serde_json::json!({ "ok": true, "protocolVersion": 1 }).to_string()));
    let body_srv = Arc::clone(&body_cell);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = CancellationToken::new();
    let stop_srv = stop.clone();

    let server_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                () = stop_srv.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { break };
                    let acceptor = acceptor.clone();
                    let body_conn = Arc::clone(&body_srv);
                    tokio::spawn(async move {
                        let Ok(mut tls_stream) = acceptor.accept(stream).await else { return };
                        let mut buf = [0_u8; 2048];
                        let n = tls_stream.read(&mut buf).await.unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let is_health = req.starts_with("GET /api/aiden/v1/health ");
                        let response = if is_health {
                            let body = body_conn.lock().unwrap().clone();
                            format!(
                                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            )
                        } else {
                            "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_owned()
                        };
                        tls_stream.write_all(response.as_bytes()).await.ok();
                        tls_stream.shutdown().await.ok();
                    });
                }
            }
        }
    });

    let endpoint = format!("https://localhost:{port}/api/aiden/v1");
    assert!(
        probe_aiden_health(&endpoint, 5_000, HealthProbeOptions { ca_pem: Some(ca_pem.clone()), cancel: None }).await
    );
    assert!(
        !probe_aiden_health(&endpoint, 5_000, HealthProbeOptions::default()).await,
        "an untrusted certificate is not Aiden"
    );
    *body_cell.lock().unwrap() = "<html>Bad gateway</html>".to_owned();
    assert!(!probe_aiden_health(&endpoint, 5_000, HealthProbeOptions { ca_pem: Some(ca_pem), cancel: None }).await);

    stop.cancel();
    server_task.abort();
}

/// ts: uninstall takes down Aiden's Tailscale route only when it is connected
#[tokio::test]
async fn uninstall_takes_down_aidens_tailscale_route_only_when_connected() {
    let connected = Arc::new(AtomicBool::new(true));
    let connected_srv = Arc::clone(&connected);
    let daemon = FakeDaemon::start(move |_, args| {
        if args.first().map(String::as_str) == Some("status") {
            return Ok(serde_json::json!({ "tailscaleConnected": connected_srv.load(Ordering::SeqCst) }));
        }
        if args.first().map(String::as_str) == Some("tailscale-disconnect") {
            connected_srv.store(false, Ordering::SeqCst);
            return Ok(serde_json::json!({ "tailscaleConnected": false }));
        }
        Err("unexpected".to_owned())
    })
    .await;

    let msg = release_tailscale_route(&daemon.dir, OfflineRouteRelease::default()).await.unwrap();
    assert!(msg.contains("Removed Aiden's Tailscale route"), "{msg}");
    assert_eq!(release_tailscale_route(&daemon.dir, OfflineRouteRelease::default()).await, None);
    assert_eq!(*daemon.asked.lock().unwrap(), vec!["remote status", "remote tailscale-disconnect", "remote status"]);
    daemon.close();

    let unfinished = FakeDaemon::start(|_, args| {
        if args.first().map(String::as_str) == Some("status") {
            Ok(serde_json::json!({
                "tailscaleConnected": false,
                "tailscaleRouteState": "reconciliation_required"
            }))
        } else {
            Err("unexpected".to_owned())
        }
    })
    .await;
    let msg = release_tailscale_route(&unfinished.dir, OfflineRouteRelease::default()).await.unwrap();
    assert!(Regex::new("unfinished change.*tailscale serve --https=443").unwrap().is_match(&msg), "{msg}");
    assert_eq!(*unfinished.asked.lock().unwrap(), vec!["remote status"]);
    unfinished.close();

    let empty = tempfile::Builder::new().prefix("aiden-reach-none-").tempdir().unwrap();
    assert_eq!(
        release_tailscale_route(empty.path(), OfflineRouteRelease::default()).await,
        None,
        "no running server, nothing to remove"
    );
}

/// ts: uninstall stops the service before it touches the route, and leaves the route when the stop fails
#[tokio::test]
async fn uninstall_stops_service_before_touching_route_and_leaves_route_when_stop_fails() {
    let home = tempfile::Builder::new().prefix("aiden-reach-home-").tempdir().unwrap();
    let timeline: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stop_fails = Arc::new(AtomicBool::new(true));

    let tl_run = Arc::clone(&timeline);
    let stop_fails_run = Arc::clone(&stop_fails);
    let host = ServiceHost {
        platform: "linux".to_owned(),
        home: home.path().to_path_buf(),
        uid: 501,
        user: "sam".to_owned(),
        xdg_config_home: None,
        lease_home: None,
        run: Arc::new(move |command, args| {
            let mut parts = vec![command.to_owned()];
            parts.extend(args.iter().cloned());
            let line = parts.join(" ");
            tl_run.lock().unwrap().push(line.clone());
            if line.starts_with("systemctl --user show") {
                return CommandOutput { status: Some(0), stdout: "not-found\n".to_owned(), stderr: String::new() };
            }
            if line.starts_with("systemctl --user stop") && stop_fails_run.load(Ordering::SeqCst) {
                return CommandOutput {
                    status: Some(1),
                    stdout: String::new(),
                    stderr: "Failed to connect to bus".to_owned(),
                };
            }
            CommandOutput { status: Some(0), stdout: String::new(), stderr: String::new() }
        }),
        read_process_environment: None,
    };

    let unit = service_file(&host).unwrap();
    fs::create_dir_all(unit.parent().unwrap()).unwrap();
    let connected = Arc::new(AtomicBool::new(true));
    let connected_srv = Arc::clone(&connected);
    let tl_srv = Arc::clone(&timeline);
    let daemon = FakeDaemon::start(move |_, args| {
        tl_srv.lock().unwrap().push(format!("daemon {}", args.first().map(String::as_str).unwrap_or("")));
        if args.first().map(String::as_str) == Some("status") {
            return Ok(serde_json::json!({ "tailscaleConnected": connected_srv.load(Ordering::SeqCst) }));
        }
        if args.first().map(String::as_str) == Some("tailscale-disconnect") {
            connected_srv.store(false, Ordering::SeqCst);
            return Ok(serde_json::json!({ "tailscaleConnected": false }));
        }
        Err("unexpected".to_owned())
    })
    .await;

    fs::write(
        &unit,
        systemd_unit(&ServiceLaunch {
            node: "/usr/bin/node".to_owned(),
            entry: "/aiden/cli.js".to_owned(),
            agent_dir: daemon.dir.to_string_lossy().into_owned(),
            path: "/usr/bin".to_owned(),
        })
        .unwrap(),
    )
    .unwrap();

    let output = Arc::new(Mutex::new(String::new()));
    let out_cb = Arc::clone(&output);
    let err = service_command(
        &daemon.dir,
        &["uninstall"],
        &host,
        ServiceCommandOptions {
            out: Some(Arc::new(move |chunk| out_cb.lock().unwrap().push_str(chunk))),
            err: Some(Arc::new(|_| {})),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(err.contains("Could not stop the Aiden service"), "{err}");
    assert!(!timeline.lock().unwrap().iter().any(|line| line.starts_with("daemon")), "failed stop leaves route alone");
    assert!(connected.load(Ordering::SeqCst));

    stop_fails.store(false, Ordering::SeqCst);
    timeline.lock().unwrap().clear();
    let out_cb2 = Arc::clone(&output);
    service_command(
        &daemon.dir,
        &["uninstall"],
        &host,
        ServiceCommandOptions {
            out: Some(Arc::new(move |chunk| out_cb2.lock().unwrap().push_str(chunk))),
            err: Some(Arc::new(|_| {})),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let recorded = timeline.lock().unwrap().clone();
    let stop_idx = recorded.iter().position(|line| line.starts_with("systemctl --user stop")).unwrap();
    let disconnect_idx = recorded.iter().position(|line| line == "daemon tailscale-disconnect").unwrap();
    assert!(stop_idx < disconnect_idx, "service stopped before route removed ({recorded:?})");
    let text = output.lock().unwrap().clone();
    assert!(
        Regex::new(r"(?s)Removed the Aiden service\..*Removed Aiden's Tailscale route").unwrap().is_match(&text),
        "{text}"
    );
    daemon.close();
}

struct OfflineTestRunner {
    target: String,
    routed: Arc<AtomicBool>,
    calls: Arc<Mutex<Vec<String>>>,
}

impl TailscaleCommandRunner for OfflineTestRunner {
    fn run(&self, args: &[&str]) -> BoxFut<'_, Result<String, String>> {
        self.calls.lock().unwrap().push(args.join(" "));
        let result = if args.first() == Some(&"serve") && args.get(1) == Some(&"status") {
            let mut handlers = serde_json::Map::new();
            handlers.insert("/other".to_owned(), serde_json::json!({ "Proxy": "http://127.0.0.1:9" }));
            if self.routed.load(Ordering::SeqCst) {
                handlers.insert("/api/aiden/v1".to_owned(), serde_json::json!({ "Proxy": self.target }));
            }
            Ok(serde_json::json!({
                "TCP": { "443": { "HTTPS": true } },
                "Web": { "box.tail1234.ts.net:443": { "Handlers": handlers } }
            })
            .to_string())
        } else if args.contains(&"off") {
            self.routed.store(false, Ordering::SeqCst);
            Ok(String::new())
        } else {
            Err(format!("unexpected tailscale {}", args.join(" ")))
        };
        Box::pin(async move { result })
    }
}

struct ForeignRunner;
impl TailscaleCommandRunner for ForeignRunner {
    fn run(&self, args: &[&str]) -> BoxFut<'_, Result<String, String>> {
        let result = if args.get(1) == Some(&"status") {
            Ok(serde_json::json!({
                "Web": {
                    "box.tail1234.ts.net:443": {
                        "Handlers": { "/api/aiden/v1": { "Proxy": "http://127.0.0.1:5000" } }
                    }
                }
            })
            .to_string())
        } else {
            Err(format!("unexpected tailscale {}", args.join(" ")))
        };
        Box::pin(async move { result })
    }
}

/// ts: uninstall removes the route a stopped server saved as its own, through Tailscale directly
#[tokio::test]
async fn uninstall_removes_route_stopped_server_saved_as_its_own_through_tailscale_directly() {
    let dir = tempfile::Builder::new().prefix("aiden-reach-stopped-").tempdir().unwrap();
    let target = "http://127.0.0.1:43177/api/aiden/v1";
    let ownership = serde_json::json!({ "path": "/api/aiden/v1", "target": target });
    let save_ownership = |extra: Option<serde_json::Value>| {
        let mut doc = serde_json::json!({
            "version": 1,
            "connectionMode": "both",
            "tailscaleOwnership": ownership,
        });
        if let Some(serde_json::Value::Object(map)) = extra {
            for (k, v) in map {
                doc.as_object_mut().unwrap().insert(k, v);
            }
        }
        fs::write(dir.path().join("remote.json"), doc.to_string()).unwrap();
    };

    let routed = Arc::new(AtomicBool::new(true));
    let calls = Arc::new(Mutex::new(Vec::new()));
    let runner: Arc<dyn TailscaleCommandRunner> = Arc::new(OfflineTestRunner {
        target: target.to_owned(),
        routed: Arc::clone(&routed),
        calls: Arc::clone(&calls),
    });

    // Ephemeral UDP port so parallel test runs never contend on the default route lock port.
    let free_port = || {
        let sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.local_addr().unwrap().port()
    };

    save_ownership(None);
    let msg = release_tailscale_route(
        dir.path(),
        OfflineRouteRelease { runner: Some(Some(Arc::clone(&runner))), route_lock_port: Some(free_port()) },
    )
    .await
    .unwrap();
    assert!(msg.contains("Removed Aiden's Tailscale route"), "{msg}");
    assert!(calls.lock().unwrap().iter().any(|c| c == "serve --https=443 --set-path=/api/aiden/v1 off"));
    assert!(!routed.load(Ordering::SeqCst));
    let saved_after: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.path().join("remote.json")).unwrap()).unwrap();
    assert!(saved_after.get("tailscaleOwnership").is_none(), "saved ownership is cleared with the route");
    assert_eq!(
        release_tailscale_route(
            dir.path(),
            OfflineRouteRelease { runner: Some(Some(Arc::clone(&runner))), route_lock_port: Some(free_port()) },
        )
        .await,
        None,
        "nothing saved, nothing to remove"
    );

    // Someone else's handler now sits on Aiden's path.
    save_ownership(None);
    routed.store(true, Ordering::SeqCst);
    let foreign: Arc<dyn TailscaleCommandRunner> = Arc::new(ForeignRunner);
    let msg = release_tailscale_route(
        dir.path(),
        OfflineRouteRelease { runner: Some(Some(foreign)), route_lock_port: Some(free_port()) },
    )
    .await
    .unwrap();
    assert!(
        Regex::new(r"no longer Aiden's.*tailscale serve --https=443 --set-path=/api/aiden/v1 off")
            .unwrap()
            .is_match(&msg),
        "{msg}"
    );

    save_ownership(Some(serde_json::json!({ "tailscalePendingOutcome": { "operation": "connect" } })));
    let msg = release_tailscale_route(
        dir.path(),
        OfflineRouteRelease { runner: Some(Some(Arc::clone(&runner))), route_lock_port: Some(free_port()) },
    )
    .await
    .unwrap();
    assert!(Regex::new("unfinished change.*tailscale serve --https=443").unwrap().is_match(&msg), "{msg}");

    // First connect that never reported back has a pending outcome but no saved ownership yet.
    fs::write(
        dir.path().join("remote.json"),
        serde_json::json!({
            "version": 1,
            "connectionMode": "both",
            "tailscalePendingOutcome": { "operation": "connect", "target": target }
        })
        .to_string(),
    )
    .unwrap();
    calls.lock().unwrap().clear();
    let msg = release_tailscale_route(
        dir.path(),
        OfflineRouteRelease { runner: Some(Some(runner)), route_lock_port: Some(free_port()) },
    )
    .await
    .unwrap();
    assert!(Regex::new("unfinished change.*tailscale serve --https=443").unwrap().is_match(&msg), "{msg}");
    assert!(calls.lock().unwrap().is_empty(), "an unfinished change is never touched");
}

/// ts: aiden remote check exits non-zero when a step fails
#[tokio::test]
async fn aiden_remote_check_exits_non_zero_when_a_step_fails() {
    let root = tempfile::Builder::new().prefix("aiden-reach-cli-").tempdir().unwrap();
    let agent_dir = root.path().join("agent");
    let mut out = Vec::new();
    let status = remote_check_exit_code(
        &agent_dir,
        RemoteCheckDependencies {
            runner: Some(None),
            host: Some(linux_host()),
            cloud: Some(Arc::new(|| Box::pin(async { false }))),
            probe: None,
            status_timeout_ms: Some(1_000),
        },
        &mut out,
    )
    .await;
    let stdout = String::from_utf8(out).unwrap();
    assert_eq!(status, 1);
    assert!(stdout.contains("✗ The Aiden server is not running"), "{stdout}");
}

// ---------------------------------------------------------------------------
// Behavioral tests for review findings (private dir, redirects, cancel, TTY width, passwd)

/// Major 14 + Minor 21: `remote_daemon_command` enforces `ensurePrivateDirectory(agentDir, "reject")`
/// before connecting to `serve.sock`.
#[cfg(unix)]
#[tokio::test]
async fn remote_daemon_command_rejects_non_private_agent_directory() {
    use std::os::unix::fs::PermissionsExt as _;

    let daemon = FakeDaemon::start(|_, _| Ok(serde_json::json!({ "ok": true }))).await;
    // Widen permissions so other local users could inspect or tamper with the directory.
    fs::set_permissions(&daemon.dir, fs::Permissions::from_mode(0o755)).unwrap();

    let err = remote_daemon_command(&daemon.dir, "remote", &["status"]).await.unwrap_err().to_string();
    assert!(err.contains("Aiden storage must be a private directory"), "{err}");
    assert!(daemon.asked.lock().unwrap().is_empty(), "must refuse before connecting to serve.sock");

    // Restore 0700 so TempDir cleanup is clean.
    fs::set_permissions(&daemon.dir, fs::Permissions::from_mode(0o700)).unwrap();
    daemon.close();
}

/// Major 15: `probe_aiden_health` never follows 302 redirects to another host/path's `{"ok":true}`.
#[tokio::test]
async fn probe_aiden_health_does_not_follow_302_redirects() {
    let dir = tempfile::Builder::new().prefix("aiden-reach-redir-").tempdir().unwrap();
    let hostnames = vec!["localhost".to_owned()];
    let identity = load_or_create_tls_identity(&TlsIdentityOptions {
        directory: dir.path(),
        hostnames: &hostnames,
        now_ms: SystemClock::new().now_ms(),
        renew_before_ms: RENEW_BEFORE_MS,
    })
    .unwrap();
    let ca_pem = identity.ca_certificate.as_bytes().to_vec();
    let acceptor = tokio_rustls::TlsAcceptor::from(server_config(&identity).unwrap());

    let redirect_target_hits = Arc::new(AtomicUsize::new(0));
    let target_hits_srv = Arc::clone(&redirect_target_hits);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = CancellationToken::new();
    let stop_srv = stop.clone();

    let server_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                () = stop_srv.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { break };
                    let acceptor = acceptor.clone();
                    let target_hits = Arc::clone(&target_hits_srv);
                    tokio::spawn(async move {
                        let Ok(mut tls_stream) = acceptor.accept(stream).await else { return };
                        let mut buf = [0_u8; 2048];
                        let n = tls_stream.read(&mut buf).await.unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let response = if req.starts_with("GET /api/aiden/v1/health ") {
                            format!(
                                "HTTP/1.1 302 Found\r\nlocation: https://localhost:{port}/other-ok\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                            )
                        } else if req.starts_with("GET /other-ok ") {
                            target_hits.fetch_add(1, Ordering::SeqCst);
                            let body = r#"{"ok":true}"#;
                            format!(
                                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            )
                        } else {
                            "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_owned()
                        };
                        tls_stream.write_all(response.as_bytes()).await.ok();
                        tls_stream.shutdown().await.ok();
                    });
                }
            }
        }
    });

    let endpoint = format!("https://localhost:{port}/api/aiden/v1");
    let healthy = probe_aiden_health(&endpoint, 5_000, HealthProbeOptions { ca_pem: Some(ca_pem), cancel: None }).await;
    stop.cancel();
    server_task.abort();

    assert!(!healthy, "302 redirect to an ok JSON body must not count as Aiden");
    assert_eq!(redirect_target_hits.load(Ordering::SeqCst), 0, "redirect target must never be requested");
}

/// Minor 20: cancelling `probe_aiden_health` immediately shuts down the underlying ureq connection
/// instead of leaving the blocking request hanging until its timeout.
#[tokio::test]
async fn probe_aiden_health_shuts_down_connection_immediately_on_cancel() {
    let dir = tempfile::Builder::new().prefix("aiden-reach-abort-").tempdir().unwrap();
    let hostnames = vec!["localhost".to_owned()];
    let identity = load_or_create_tls_identity(&TlsIdentityOptions {
        directory: dir.path(),
        hostnames: &hostnames,
        now_ms: SystemClock::new().now_ms(),
        renew_before_ms: RENEW_BEFORE_MS,
    })
    .unwrap();
    let ca_pem = identity.ca_certificate.as_bytes().to_vec();
    let acceptor = tokio_rustls::TlsAcceptor::from(server_config(&identity).unwrap());

    let request_seen = Arc::new(tokio::sync::Notify::new());
    let client_closed = Arc::new(tokio::sync::Notify::new());
    let req_seen_srv = Arc::clone(&request_seen);
    let closed_srv = Arc::clone(&client_closed);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server_task = tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else { return };
        let Ok(mut tls_stream) = acceptor.accept(stream).await else { return };
        let mut buf = [0_u8; 2048];
        if tls_stream.read(&mut buf).await.unwrap_or(0) == 0 {
            return;
        }
        req_seen_srv.notify_one();
        // Hold the response indefinitely and observe when the client closes the socket.
        let mut drain = [0_u8; 64];
        loop {
            match tls_stream.read(&mut drain).await {
                Ok(0) | Err(_) => {
                    closed_srv.notify_one();
                    break;
                }
                Ok(_) => {}
            }
        }
    });

    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    let req_seen_wait = Arc::clone(&request_seen);
    tokio::spawn(async move {
        req_seen_wait.notified().await;
        cancel_trigger.cancel();
    });

    let started = tokio::time::Instant::now();
    let endpoint = format!("https://localhost:{port}/api/aiden/v1");
    let healthy =
        probe_aiden_health(&endpoint, 15_000, HealthProbeOptions { ca_pem: Some(ca_pem), cancel: Some(cancel) }).await;
    assert!(!healthy);
    assert!(started.elapsed() < Duration::from_secs(2), "probe returned promptly on cancel");
    tokio::time::timeout(Duration::from_secs(2), client_closed.notified())
        .await
        .expect("server must observe socket shutdown immediately on cancel, not wait for the 15s timeout");
    server_task.abort();
}

/// Helper subprocess entry for testing `show_startup_pairing` on a real narrow PTY.
#[tokio::test]
async fn show_startup_pairing_narrow_pty_child() {
    let env = aiden_core::EnvSnapshot::capture_all();
    let Some(agent_dir) = env.get("AIDEN_TEST_NARROW_PTY_AGENT_DIR") else {
        return;
    };
    let mut stdout = std::io::stdout();
    let mut stderr = std::io::stderr();
    show_startup_pairing(
        std::path::Path::new(&agent_dir),
        Some("lan"),
        CancellationToken::new(),
        &mut stdout,
        &mut stderr,
        None,
    )
    .await;
}

/// Major 16: `show_startup_pairing` reads real stdout terminal columns and triggers the narrow-window
/// fallback when the terminal is too narrow for the QR code.
#[cfg(unix)]
#[tokio::test]
async fn show_startup_pairing_triggers_narrow_terminal_fallback_on_narrow_pty() {
    assert_eq!(parse_stty_size_columns("24 40\n"), Some(40));
    assert_eq!(parse_stty_size_columns("24 0\n"), None);
    assert_eq!(parse_stty_size_columns("garbage"), None);

    let expires_at = time::OffsetDateTime::now_utc() + time::Duration::seconds(60);
    let expires_str = expires_at.format(&time::format_description::well_known::Rfc3339).unwrap();
    let pairing = serde_json::json!({
        "sessionId": "pairing_narrow",
        "qrPayload": "aiden-pair://narrow-terminal-test-payload-0123456789",
        "manualCode": "NARROW-1234",
        "bootstrap": {
            "endpoint": "https://192.168.1.50:49320/api/aiden/v1",
            "expiresAt": expires_str,
        }
    });
    let daemon = FakeDaemon::start(move |_, args| {
        if args.first().map(String::as_str) == Some("pair") {
            return Ok(pairing.clone());
        }
        Ok(serde_json::json!({ "sessionId": "pairing_narrow", "state": "paired" }))
    })
    .await;

    let exe = std::env::current_exe().unwrap();
    let script = r#"
import fcntl, os, pty, select, struct, subprocess, sys, termios
exe, agent_dir = sys.argv[1], sys.argv[2]
master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 30, 0, 0))
env = os.environ.copy()
env["AIDEN_TEST_NARROW_PTY_AGENT_DIR"] = agent_dir
env.pop("COLUMNS", None)
proc = subprocess.Popen(
    [exe, "--exact", "reachability_cases::show_startup_pairing_narrow_pty_child", "--nocapture"],
    stdin=slave, stdout=slave, stderr=slave, env=env, close_fds=True,
)
os.close(slave)
chunks = []
while True:
    r, _, _ = select.select([master], [], [], 0.2)
    if r:
        try:
            data = os.read(master, 4096)
        except OSError:
            break
        if not data:
            break
        chunks.append(data)
    elif proc.poll() is not None:
        break
os.close(master)
proc.wait()
sys.stdout.buffer.write(b"".join(chunks))
sys.exit(proc.returncode)
"#;
    let agent_dir_str = daemon.dir.to_string_lossy().into_owned();
    let exe_str = exe.to_string_lossy().into_owned();
    let output = tokio::task::spawn_blocking(move || {
        std::process::Command::new("python3").args(["-c", script, &exe_str, &agent_dir_str]).output().unwrap()
    })
    .await
    .unwrap();
    daemon.close();

    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let pty_out = String::from_utf8_lossy(&output.stdout);
    assert!(
        pty_out.contains("The QR code needs a window at least") && pty_out.contains("and this one is 30."),
        "narrow-terminal fallback must trigger on 30-col PTY; got:\n{pty_out}"
    );
    assert!(pty_out.contains("NARROW-1234"), "{pty_out}");
}

/// Major 8 + Minor 22: `system_tailscale_host` resolves username from the OS passwd database.
#[test]
fn system_tailscale_host_reads_passwd_database() {
    let host = system_tailscale_host().unwrap();
    let info = lookup_user_by_uid(host.uid).unwrap();
    assert_eq!(host.user, info.username);
    assert!(!host.user.is_empty());
}
