//! port-of: packages/cli/tests/serve-startup.test.mjs

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_analytics::build_config::{AnalyticsBuildConfig, Channel};
use aiden_analytics::transport::{PostError, PostHogPoster, PostSignal};
use aiden_core::{Clock as _, EnvSnapshot, SystemClock};
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::access::BonjourInput;
use aiden_server::serve_analytics::{SERVER_ANALYTICS_NOTICE, ServerAnalyticsContext, ServerStderr};
use aiden_server::serve_lifetime::{daemon_socket, remote_daemon_command};
use aiden_server::serve_startup::{
    CliBonjourPublisher, OutputSink, PairTransport, PairingBootstrapDisplay, PairingDisplay, PairingTerminalOptions,
    ServeCommandContext, StartupPairingOptions, TailscaleNodeInfo, TailscaleNodePort, TailscalePairingServicePort,
    TailscaleServiceStatus, begin_tailscale_pairing, clean_up_retired_insights, daemon_remote_summary,
    linux_mdns_install_hint, render_pairing_terminal, render_qr_rows, serve_command, show_startup_pairing,
};
use base64::Engine as _;
use regex::Regex;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::net::UnixListener;
use tokio::time::{Instant, sleep};
use tokio_util::sync::CancellationToken;

use crate::support::{
    FakeControlDaemon, Sandbox, alloc_port_candidates, parse_cli_json, remote_https_request,
    unauthenticated_remote_request,
};

fn sink_pair() -> (Arc<Mutex<String>>, OutputSink) {
    let buf = Arc::new(Mutex::new(String::new()));
    let writer_buf = Arc::clone(&buf);
    let writer = Arc::new(move |chunk: &str| {
        writer_buf.lock().unwrap_or_else(PoisonError::into_inner).push_str(chunk);
    });
    (buf, writer)
}

fn future_iso(offset_ms: i64) -> String {
    let target_ms = SystemClock::new().now_ms() + offset_ms;
    let dt = OffsetDateTime::from_unix_timestamp_nanos(i128::from(target_ms) * 1_000_000).unwrap();
    dt.format(&Rfc3339).unwrap()
}

/// ts: aiden serve starts Remote by default, reports it, and opens no pairing window without a terminal
#[tokio::test(flavor = "multi_thread")]
async fn aiden_serve_starts_remote_by_default_and_opens_no_pairing_window_without_terminal() {
    let box_env = Sandbox::new("aiden-serve-startup-");
    let server = box_env.start_foreground(&["serve"], None, "Aiden Remote listening").await;

    let status = parse_cli_json(&box_env.run_cli(&["serve", "status"], None));
    assert_eq!(status["running"], json!(true));
    assert_eq!(status["remote"]["on"], json!(true));
    let lan_port = status["remote"]["lanPort"].as_u64().expect("integer lanPort");
    let lan_endpoint = status["remote"]["lanEndpoint"].as_str().expect("lanEndpoint string");
    let ep_re = Regex::new(&format!(r"^https://[^/]+:{lan_port}/api/aiden/v1$")).unwrap();
    assert!(ep_re.is_match(lan_endpoint), "unexpected lanEndpoint: {lan_endpoint}");

    // The listener is real and admits nobody without a paired credential.
    let code = unauthenticated_remote_request(&box_env.agent_dir, u16::try_from(lan_port).unwrap()).await;
    assert_eq!(code, 401);

    // Piped output is a log, not a person: no code is shown and no single-use secret is minted.
    let combined = format!("{}{}", server.stdout(), server.stderr());
    assert!(
        !Regex::new(r"Setup code|Scan the code").unwrap().is_match(&combined),
        "unexpected pairing output: {combined}"
    );
    assert_eq!(parse_cli_json(&box_env.run_cli(&["remote", "pair-status"], None)), json!({ "state": "none" }));
}

/// ts: aiden serve --no-remote serves without Remote
#[tokio::test(flavor = "multi_thread")]
async fn aiden_serve_no_remote_serves_without_remote() {
    let box_env = Sandbox::new("aiden-serve-startup-");
    let _server = box_env.start_foreground(&["serve", "--no-remote"], None, "Aiden Remote is off").await;

    let status = parse_cli_json(&box_env.run_cli(&["serve", "status"], None));
    assert_eq!(status["running"], json!(true));
    assert_eq!(status["remote"], json!({ "on": false }));
    let remote = box_env.run_cli(&["remote", "status"], None);
    assert!(!remote.status.success());
    let stderr = String::from_utf8_lossy(&remote.stderr);
    assert!(stderr.contains("Remote is off"), "stderr: {stderr}");
}

/// ts: aiden serve --daemon passes the Remote choice to the background server
#[tokio::test(flavor = "multi_thread")]
async fn aiden_serve_daemon_passes_remote_choice_to_background_server() {
    for (extra, expected_on) in [(&[][..], true), (&["--no-remote"][..], false)] {
        let mut box_env = Sandbox::new("aiden-serve-startup-");
        box_env.stop_server_on_drop();
        let mut start_args = vec!["serve", "--daemon"];
        start_args.extend_from_slice(extra);
        let started = parse_cli_json(&box_env.run_cli(&start_args, None));
        assert_eq!(started["remote"]["on"], json!(expected_on), "{started}");
        assert_eq!(parse_cli_json(&box_env.run_cli(&["serve", "status"], None))["remote"]["on"], json!(expected_on));
        assert_eq!(parse_cli_json(&box_env.run_cli(&["serve", "stop"], None))["stopped"], json!(true));
        assert_eq!(parse_cli_json(&box_env.run_cli(&["serve", "status"], None))["remote"], json!({ "on": false }));
    }
}

/// ts: aiden serve rejects contradictory pairing and Remote flags before starting
#[test]
fn aiden_serve_rejects_contradictory_pairing_and_remote_flags_before_starting() {
    let box_env = Sandbox::new("aiden-serve-startup-");
    let cases: &[(&[&str], &str)] = &[
        (&["--no-remote", "--pair", "lan"], "--pair needs Remote"),
        (&["--daemon", "--pair", "tailscale"], "aiden remote pair"),
        (&["--remote", "--no-remote"], "Choose one"),
        (&["--pair", "wifi"], "--pair lan|tailscale"),
        (&["--tui"], "Usage: aiden serve"),
    ];
    for (args, pattern) in cases {
        let mut full = vec!["serve"];
        full.extend_from_slice(args);
        let result = box_env.run_cli(&full, None);
        assert!(!result.status.success(), "expected failure for {args:?}");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.contains(pattern), "args={args:?} stderr={stderr}");
    }
    assert_eq!(parse_cli_json(&box_env.run_cli(&["serve", "status"], None))["running"], json!(false));
}

/// ts: aiden serve in a terminal shows a LAN pairing code that the server is waiting on
#[tokio::test(flavor = "multi_thread")]
async fn aiden_serve_in_terminal_shows_lan_pairing_code_server_waits_on() {
    let box_env = Sandbox::new("aiden-serve-startup-");
    let mut server = box_env.start_foreground_in_pty(&["serve"], 120, &[], "Setup code:").await;

    let setup_re = Regex::new(r"Setup code:\s+\S+").unwrap();
    // A terminal under load can send the carriage return of a line end twice.
    let nearby_re = Regex::new(r"Nearby address:\r*\nhttps://[^/\s]+:\d+/api/aiden/v1\r*\n").unwrap();
    let expiry_re = Regex::new(r"expires in [45]m").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let text = format!("{}{}", server.stdout(), server.stderr());
        if setup_re.is_match(&text) && text.contains("expires in") {
            assert!(nearby_re.is_match(&text), "missing nearby address in:\n{text}");
            assert!(expiry_re.is_match(&text), "missing expiry in:\n{text}");
            break;
        }
        assert!(Instant::now() < deadline, "did not print full pairing output:\n{text}");
        sleep(Duration::from_millis(50)).await;
    }

    let pairing = remote_daemon_command(&box_env.agent_dir, "remote", &["pair-status".to_owned()], &box_env.env)
        .await
        .expect("remote pair-status");
    assert_eq!(pairing["state"], json!("awaiting_scan"));
    assert!(pairing["sessionId"].as_str().is_some_and(|s| s.starts_with("pairing_")));

    server.send_sigterm();
    let status = server.wait_exit().await;
    assert_eq!(status.code(), Some(0), "pty output:\n{}", server.stdout());
}

/// ts: aiden serve --no-pair in a terminal serves Remote without minting a pairing code
#[tokio::test(flavor = "multi_thread")]
async fn aiden_serve_no_pair_in_terminal_serves_remote_without_minting_pairing_code() {
    let box_env = Sandbox::new("aiden-serve-startup-");
    let mut server = box_env.start_foreground_in_pty(&["serve", "--no-pair"], 120, &[], "Aiden Remote listening").await;

    // Give it the window a default run would use to open pairing.
    let settle_until = Instant::now() + Duration::from_millis(600);
    while Instant::now() < settle_until {
        let pairing = remote_daemon_command(&box_env.agent_dir, "remote", &["pair-status".to_owned()], &box_env.env)
            .await
            .unwrap();
        assert_eq!(pairing, json!({ "state": "none" }));
        sleep(Duration::from_millis(150)).await;
    }

    let combined = format!("{}{}", server.stdout(), server.stderr());
    assert!(!Regex::new(r"Setup code|aiden-pair:").unwrap().is_match(&combined));
    let summary = daemon_remote_summary(&box_env.agent_dir, Duration::from_secs(5), &box_env.env).await;
    assert_eq!(summary["on"], json!(true));

    server.send_sigterm();
    let status = server.wait_exit().await;
    assert_eq!(status.code(), Some(0), "pty output:\n{}", server.stdout());
}

struct TailscalePairingDouble {
    calls: Mutex<Vec<Vec<String>>>,
    mode: Mutex<String>,
    connected: Mutex<bool>,
    denied: Mutex<bool>,
    node: TailscaleNodeInfo,
    connect_error: Option<String>,
    denied_after_connect: bool,
}

impl TailscalePairingDouble {
    fn new(
        connection_mode: &str,
        tailscale_connected: bool,
        node: Option<TailscaleNodeInfo>,
        connect_error: Option<&str>,
        denied_after_connect: bool,
    ) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            mode: Mutex::new(connection_mode.to_owned()),
            connected: Mutex::new(tailscale_connected),
            denied: Mutex::new(false),
            node: node.unwrap_or_else(|| TailscaleNodeInfo {
                installed: true,
                dns_name: Some("box.tail1234.ts.net".to_owned()),
                https_available: Some(true),
                error_code: None,
            }),
            connect_error: connect_error.map(str::to_owned),
            denied_after_connect,
        }
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn mode(&self) -> String {
        self.mode.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl TailscaleNodePort for TailscalePairingDouble {
    fn status(&self) -> BoxFut<'_, Result<TailscaleNodeInfo, String>> {
        Box::pin(async move {
            self.calls.lock().unwrap_or_else(PoisonError::into_inner).push(vec!["node".to_owned()]);
            Ok(self.node.clone())
        })
    }
}

impl TailscalePairingServicePort for TailscalePairingDouble {
    fn status(&self) -> BoxFut<'_, Result<TailscaleServiceStatus, String>> {
        Box::pin(async move {
            let mode = self.mode.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let connected = *self.connected.lock().unwrap_or_else(PoisonError::into_inner);
            let denied = *self.denied.lock().unwrap_or_else(PoisonError::into_inner);
            Ok(TailscaleServiceStatus {
                connection_mode: mode,
                tailscale_connected: connected,
                tailscale_error_code: denied.then_some("permission_denied".to_owned()),
            })
        })
    }

    fn set_connection_mode(&self, next: &str) -> BoxFut<'_, Result<(), String>> {
        let next = next.to_owned();
        Box::pin(async move {
            self.calls.lock().unwrap_or_else(PoisonError::into_inner).push(vec!["mode".to_owned(), next.clone()]);
            *self.mode.lock().unwrap_or_else(PoisonError::into_inner) = next;
            Ok(())
        })
    }

    fn connect_tailscale(&self) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async move {
            self.calls.lock().unwrap_or_else(PoisonError::into_inner).push(vec!["connect".to_owned()]);
            if let Some(ref err) = self.connect_error {
                return Err(err.clone());
            }
            if self.denied_after_connect {
                *self.denied.lock().unwrap_or_else(PoisonError::into_inner) = true;
                return Ok(());
            }
            *self.connected.lock().unwrap_or_else(PoisonError::into_inner) = true;
            Ok(())
        })
    }

    fn begin_pairing(&self, transport: &str) -> BoxFut<'_, Result<Value, String>> {
        let transport = transport.to_owned();
        Box::pin(async move {
            self.calls.lock().unwrap_or_else(PoisonError::into_inner).push(vec!["pair".to_owned(), transport.clone()]);
            if !*self.connected.lock().unwrap_or_else(PoisonError::into_inner) {
                return Err("Connect the Aiden Tailscale Serve route before pairing.".to_owned());
            }
            Ok(json!({ "sessionId": "pairing_test", "transport": transport }))
        })
    }
}

/// ts: Tailscale pairing on a fresh LAN profile adds Tailscale and connects Serve before opening the window
#[tokio::test]
async fn tailscale_pairing_on_fresh_lan_profile_adds_tailscale_and_connects_serve() {
    let fresh = TailscalePairingDouble::new("lan", false, None, None, false);
    let result = begin_tailscale_pairing(&fresh, &fresh).await.unwrap();
    assert_eq!(result, json!({ "sessionId": "pairing_test", "transport": "tailscale" }));
    assert_eq!(
        fresh.calls(),
        vec![
            vec!["node".to_owned()],
            vec!["mode".to_owned(), "both".to_owned()],
            vec!["connect".to_owned()],
            vec!["pair".to_owned(), "tailscale".to_owned()],
        ]
    );
    assert_eq!(fresh.mode(), "both", "LAN keeps working next to Tailscale");

    let ready = TailscalePairingDouble::new("tailscale", true, None, None, false);
    begin_tailscale_pairing(&ready, &ready).await.unwrap();
    assert_eq!(ready.calls(), vec![vec!["pair".to_owned(), "tailscale".to_owned()]]);
}

/// ts: Tailscale pairing leaves foreign routes alone and names the setup step instead of a bare retry
#[tokio::test]
async fn tailscale_pairing_leaves_foreign_routes_alone_and_names_setup_step() {
    let conflict = TailscalePairingDouble::new("lan", false, None, Some("tailscale_route_conflict"), false);
    let err = begin_tailscale_pairing(&conflict, &conflict).await.unwrap_err();
    assert!(
        Regex::new(r"(?s)left it unchanged.*aiden remote mode both.*aiden remote tailscale-review.*aiden remote tailscale-takeover <token>")
            .unwrap()
            .is_match(&err),
        "conflict message: {err}"
    );
    assert_eq!(
        conflict.calls(),
        vec![
            vec!["node".to_owned()],
            vec!["mode".to_owned(), "both".to_owned()],
            vec!["connect".to_owned()],
            vec!["mode".to_owned(), "lan".to_owned()],
        ]
    );

    let code_cases: &[(&str, &str)] = &[
        (
            "tailscale_route_outcome_unknown",
            r"(?s)did not confirm.*aiden remote tailscale-reconcile.*aiden remote pair tailscale",
        ),
        ("tailscale_route_verification_failed", r"(?s)did not confirm.*aiden remote tailscale-reconcile"),
        ("tailscale_route_recovery_failed", r"(?s)did not confirm.*aiden remote tailscale-reconcile"),
        ("tailscale_route_busy", r"(?s)changing the Tailscale route right now.*aiden remote pair tailscale"),
        ("tailscale_ownership_commit_failed", r"(?s)could not save.*writable.*aiden remote pair tailscale"),
        ("tailscale_status_invalid_response", r"(?s)could not read.*tailscale status"),
        (
            "tailscale_something_new",
            r"(?s)did not finish \(tailscale_something_new\).*aiden remote check.*aiden remote pair lan",
        ),
    ];
    for (code, pattern) in code_cases {
        let failed = TailscalePairingDouble::new("lan", false, None, Some(code), false);
        let msg = begin_tailscale_pairing(&failed, &failed).await.unwrap_err();
        assert!(Regex::new(pattern).unwrap().is_match(&msg), "{code}: {msg}");
        assert_ne!(msg, *code);
        assert_eq!(failed.mode(), "lan", "{code}: added mode is put back");
    }

    let denied = TailscalePairingDouble::new("lan", false, None, None, true);
    let msg = begin_tailscale_pairing(&denied, &denied).await.unwrap_err();
    assert!(
        Regex::new(r"(?s)sudo tailscale set --operator=\$USER.*aiden remote pair tailscale").unwrap().is_match(&msg)
    );
    assert_eq!(denied.mode(), "lan");

    let node_cases = [
        (
            TailscaleNodeInfo {
                installed: false,
                dns_name: None,
                https_available: None,
                error_code: Some("not_installed".to_owned()),
            },
            r"(?s)not installed.*sudo tailscale up.*aiden remote pair tailscale",
        ),
        (
            TailscaleNodeInfo { installed: true, dns_name: None, https_available: None, error_code: None },
            r"(?s)sudo tailscale up.*aiden remote pair tailscale",
        ),
        (
            TailscaleNodeInfo {
                installed: true,
                dns_name: Some("box.tail1234.ts.net".to_owned()),
                https_available: Some(false),
                error_code: None,
            },
            r"(?s)HTTPS.*aiden remote pair tailscale",
        ),
    ];
    for (node, pattern) in node_cases {
        let blocked = TailscalePairingDouble::new("lan", false, Some(node), None, false);
        let msg = begin_tailscale_pairing(&blocked, &blocked).await.unwrap_err();
        assert!(Regex::new(pattern).unwrap().is_match(&msg), "msg={msg}");
        assert_eq!(blocked.calls(), vec![vec!["node".to_owned()]]);
    }
}

/// ts: aiden serve --pair tailscale without Tailscale says how to set it up and keeps LAN mode
#[tokio::test(flavor = "multi_thread")]
async fn aiden_serve_pair_tailscale_without_tailscale_explains_setup_and_keeps_lan() {
    let box_env = Sandbox::new("aiden-serve-startup-");
    let mut server = box_env
        .start_foreground_in_pty(
            &["serve", "--pair", "tailscale", "--no-tailscale"],
            120,
            &[],
            "Could not open a Tailscale pairing window",
        )
        .await;

    let setup_help_re = Regex::new(
        r"(?s)Tailscale is not installed on this server\. Install it .*sudo tailscale up.*aiden remote pair tailscale",
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let text = format!("{}{}", server.stdout(), server.stderr());
        if text.contains("aiden remote pair tailscale") {
            assert!(setup_help_re.is_match(&text), "unexpected output:\n{text}");
            assert!(!text.contains("Setup code"));
            break;
        }
        assert!(Instant::now() < deadline, "did not emit full Tailscale error:\n{text}");
        sleep(Duration::from_millis(50)).await;
    }

    let again =
        remote_daemon_command(&box_env.agent_dir, "remote", &["pair".to_owned(), "tailscale".to_owned()], &box_env.env)
            .await
            .unwrap_err();
    assert!(again.message.contains("Tailscale is not installed on this server"), "{}", again.message);

    let status =
        remote_daemon_command(&box_env.agent_dir, "remote", &["status".to_owned()], &box_env.env).await.unwrap();
    assert_eq!(status["connectionMode"], json!("lan"));
    assert_eq!(
        remote_daemon_command(&box_env.agent_dir, "remote", &["pair-status".to_owned()], &box_env.env).await.unwrap(),
        json!({ "state": "none" })
    );

    server.send_sigterm();
    let status = server.wait_exit().await;
    assert_eq!(status.code(), Some(0), "pty output:\n{}", server.stdout());
}

/// ts: serve status reports Remote as unknown instead of waiting on a daemon that never answers
#[tokio::test(flavor = "multi_thread")]
async fn serve_status_reports_remote_unknown_when_daemon_never_answers() {
    let dir = tempfile::Builder::new().prefix("aiden-serve-wedged-").tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    fs::create_dir_all(&agent_dir).unwrap();
    fs::set_permissions(&agent_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let listener = UnixListener::bind(daemon_socket(&agent_dir)).unwrap();
    let held = Arc::new(Mutex::new(Vec::new()));
    let held_clone = Arc::clone(&held);
    let cancel = CancellationToken::new();
    let loop_cancel = cancel.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = loop_cancel.cancelled() => break,
                res = listener.accept() => {
                    if let Ok((stream, _)) = res {
                        held_clone.lock().unwrap_or_else(PoisonError::into_inner).push(stream);
                    }
                }
            }
        }
    });

    let env = EnvSnapshot::capture_all();
    let started = Instant::now();
    let summary = daemon_remote_summary(&agent_dir, Duration::from_millis(200), &env).await;
    assert_eq!(summary["on"], json!("unknown"));
    assert!(summary["error"].as_str().is_some_and(|e| e.contains("did not answer")), "{summary}");
    assert!(started.elapsed() < Duration::from_secs(5), "status returns on its own short deadline");
    cancel.cancel();
}

/// ts: startup pairing on a Tailscale-only server pairs over Tailscale and reports a failed window
#[tokio::test(flavor = "multi_thread")]
async fn startup_pairing_on_tailscale_only_server_pairs_over_tailscale_and_reports_failure() {
    let expires_at = future_iso(60_000);
    let pairing = json!({
        "sessionId": "pairing_test",
        "qrPayload": "aiden-pair:test",
        "manualCode": "ABCD-1234",
        "bootstrap": { "expiresAt": expires_at }
    });
    let daemon = FakeControlDaemon::start(move |command, args| {
        if command == "serve" {
            return Ok(json!({ "remote": { "on": true, "connectionMode": "tailscale" } }));
        }
        if args.first().map(String::as_str) == Some("pair") {
            return Ok(pairing.clone());
        }
        Ok(json!({ "sessionId": "pairing_test", "state": "failed" }))
    })
    .await;

    let (out_buf, out_sink) = sink_pair();
    let (err_buf, err_sink) = sink_pair();
    let env = EnvSnapshot::capture_all();
    let started = Instant::now();
    show_startup_pairing(
        &daemon.agent_dir,
        None,
        CancellationToken::new(),
        StartupPairingOptions {
            out: out_sink,
            err: err_sink,
            columns: Some(120),
            poll_interval: Duration::from_millis(50),
            wait_for_tailscale_address: None,
        },
        &env,
    )
    .await;

    assert_eq!(
        daemon.asked(),
        vec![
            "serve status",
            "remote tailscale-prepare",
            "remote status",
            "remote pair tailscale",
            "remote pair-status",
        ]
    );
    let out_text = out_buf.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let err_text = err_buf.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert!(Regex::new(r"(?m)^Setup code:\nABCD-1234$").unwrap().is_match(&out_text), "out={out_text}");
    assert!(err_text.contains("Pairing failed. Run `aiden remote pair tailscale` to try again"), "err={err_text}");
    assert!(!out_text.contains("expired"));
    assert!(started.elapsed() < Duration::from_secs(10));
}

fn modules_from_rows(rows: &[String]) -> Vec<Vec<bool>> {
    let token_re = Regex::new(r"(\x1b\[[0-9;]*m)|([^\x1b])").unwrap();
    let fg_re = Regex::new(r"38;5;(\d+)").unwrap();
    let bg_re = Regex::new(r"48;5;(\d+)").unwrap();
    let mut grid = Vec::new();
    for row in rows {
        let mut top = Vec::new();
        let mut bottom = Vec::new();
        let mut foreground: u16 = 39;
        let mut background: u16 = 49;
        for cap in token_re.captures_iter(row) {
            if let Some(sgr) = cap.get(1) {
                let s = sgr.as_str();
                if let Some(m) = fg_re.captures(s) {
                    foreground = m[1].parse().unwrap();
                }
                if let Some(m) = bg_re.captures(s) {
                    background = m[1].parse().unwrap();
                }
                if s == "\x1b[0m" {
                    foreground = 39;
                    background = 49;
                }
                continue;
            }
            let cell = cap.get(2).unwrap().as_str();
            assert!(background == 16 || background == 231, "cell background {background}");
            let upper = if cell == "▀" { foreground } else { background };
            assert!(upper == 16 || upper == 231, "cell foreground {upper}");
            assert!(cell == " " || cell == "▀", "cell {cell}");
            top.push(upper == 16);
            bottom.push(background == 16);
        }
        grid.push(top);
        grid.push(bottom);
    }
    grid
}

fn is_finder(grid: &[Vec<bool>], top: usize, left: usize) -> bool {
    for r in 0usize..7 {
        for c in 0usize..7 {
            let ring = r.abs_diff(3).max(c.abs_diff(3));
            let expected = ring != 2;
            let actual = grid.get(top + r).and_then(|row| row.get(left + c)).copied();
            if actual != Some(expected) {
                return false;
            }
        }
    }
    true
}

fn pairing_for(endpoint: &str, trust: Value) -> PairingDisplay {
    let expires_at = future_iso(300_000);
    let bootstrap_json = json!({
        "protocolVersion": 1,
        "instanceId": "8b0c1f4e-6a35-4bb1-9d0e-0f5f4d6c2a11",
        "endpoint": endpoint,
        "serverSpkiSha256": "sha256/q5y0GfHk4X3kQm8p0bY2sV1yA5mJ8dW3nR7tC9eL2uY=",
        "secret": "s".repeat(43),
        "expiresAt": expires_at,
    });
    let qr_payload = json!({
        "kind": "aiden-pairing-v1",
        "bootstrap": bootstrap_json,
        "trust": trust,
    })
    .to_string();
    PairingDisplay {
        session_id: "pairing_test".to_owned(),
        qr_payload: Some(qr_payload),
        manual_code: Some("FF18-6D5S-23KW-ZHPS-CAF3".to_owned()),
        bootstrap: PairingBootstrapDisplay {
            endpoint: Some(endpoint.to_owned()),
            server_spki_sha256: Some("sha256/q5y0GfHk4X3kQm8p0bY2sV1yA5mJ8dW3nR7tC9eL2uY=".to_owned()),
            expires_at: Some(expires_at),
        },
    }
}

/// ts: a Tailscale pairing code fits an 80-column terminal as a black-on-white QR code with its address alone on a line
#[test]
fn tailscale_pairing_code_fits_80_col_terminal_black_on_white_qr() {
    let endpoint = "https://bitcreate1.taile1def.ts.net/api/aiden/v1";
    let pairing = pairing_for(endpoint, json!({ "mode": "system" }));
    let rows = render_qr_rows(pairing.qr_payload.as_deref().unwrap()).unwrap();
    let sgr_re = Regex::new(r"\x1b\[[0-9;]*m").unwrap();
    let width = sgr_re.replace_all(&rows[0], "").chars().count();
    assert!(width <= 80, "{width} columns would wrap in an 80-column terminal");
    for row in &rows {
        assert!(row.ends_with("\x1b[0m"), "each row resets colors");
    }
    let grid = modules_from_rows(&rows);
    let dark_rows: Vec<usize> =
        grid.iter().enumerate().filter_map(|(i, line)| line.iter().any(|&v| v).then_some(i)).collect();
    let dark_cols: Vec<usize> =
        (0..width).filter(|&col| grid.iter().any(|line| line.get(col).copied().unwrap_or(false))).collect();
    let (top, bottom) = (*dark_rows.first().unwrap(), *dark_rows.last().unwrap());
    let (left, right) = (*dark_cols.first().unwrap(), *dark_cols.last().unwrap());
    assert!(
        top >= 4 && left >= 4 && width - 1 - right >= 4 && grid.len() - 1 - bottom >= 4,
        "quiet zone {top}/{left}/{}/{}",
        width - 1 - right,
        grid.len() - 1 - bottom
    );
    assert_eq!(bottom - top, right - left, "a square symbol");
    for (r, c) in [(top, left), (top, right - 6), (bottom - 6, left)] {
        assert!(is_finder(&grid, r, c), "finder pattern at {r},{c}");
    }
    assert!(!is_finder(&grid, bottom - 6, right - 6), "no finder in bottom-right corner");

    let text = render_pairing_terminal(&pairing, PairingTerminalOptions { columns: Some(100), now_ms: None }).unwrap();
    assert!(Regex::new(r"(?m)^Pair over Tailscale$").unwrap().is_match(&text));
    assert!(
        Regex::new(&format!(r"(?m)^Private address:\n{}$", regex::escape(endpoint))).unwrap().is_match(&text),
        "{text}"
    );
    assert!(Regex::new(r"(?m)^Setup code:\nFF18-6D5S-23KW-ZHPS-CAF3$").unwrap().is_match(&text));
    assert!(
        text.contains("On iPhone or iPad, choose Add Computer. Scan the QR code if shown, or enter the private address and setup code.")
    );
}

/// ts: a pairing code too wide for the terminal is left out instead of wrapping into an unscannable code
#[test]
fn pairing_code_too_wide_for_terminal_is_omitted_instead_of_wrapping() {
    let ca_b64 = base64::engine::general_purpose::STANDARD.encode(vec![7u8; 420]);
    let pairing = pairing_for(
        "https://bitcreate1.local:49320/api/aiden/v1",
        json!({ "mode": "private-ca", "caCertificateDerBase64": ca_b64 }),
    );
    let narrow = render_pairing_terminal(&pairing, PairingTerminalOptions { columns: Some(80), now_ms: None }).unwrap();
    assert!(Regex::new(r"(?m)^Pair on this local network$").unwrap().is_match(&narrow));
    assert!(
        Regex::new(r"needs a window at least \d+ characters wide, and this one is 80\. Widen the window and run `aiden remote pair lan`")
            .unwrap()
            .is_match(&narrow),
        "{narrow}"
    );
    assert!(!narrow.contains('▀') && !narrow.contains("\x1b[48;5;"), "no QR cells in narrow output");
    assert!(
        Regex::new(r"(?m)^Nearby address:\nhttps://bitcreate1\.local:49320/api/aiden/v1$").unwrap().is_match(&narrow)
    );
    assert!(narrow.contains(
        "On iPhone or iPad, choose Add Computer. Scan the QR code if shown, or enter the nearby address and setup code."
    ));
    assert!(narrow.contains("Your phone must be on the same network as this computer."));

    let wide = render_pairing_terminal(&pairing, PairingTerminalOptions { columns: Some(200), now_ms: None }).unwrap();
    assert!(wide.contains('▀'), "a wide window shows the code");
}

/// ts: startup pairing names both pair commands when the server's network is unknown and LAN fails
#[tokio::test(flavor = "multi_thread")]
async fn startup_pairing_names_both_pair_commands_when_network_unknown_and_lan_fails() {
    let daemon = FakeControlDaemon::start(|command, args| {
        if command == "serve" {
            return Err("status unavailable".to_owned());
        }
        if args.first().map(String::as_str) == Some("pair") {
            return Err("Local-network access is not enabled.".to_owned());
        }
        Ok(json!({ "state": "none" }))
    })
    .await;

    let (out_buf, out_sink) = sink_pair();
    let (err_buf, err_sink) = sink_pair();
    let env = EnvSnapshot::capture_all();
    show_startup_pairing(
        &daemon.agent_dir,
        None,
        CancellationToken::new(),
        StartupPairingOptions {
            out: out_sink,
            err: err_sink,
            columns: Some(120),
            poll_interval: Duration::from_millis(50),
            wait_for_tailscale_address: None,
        },
        &env,
    )
    .await;

    assert_eq!(daemon.asked(), vec!["serve status", "remote pair lan"]);
    let err_text = err_buf.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert!(
        err_text.contains(
            "Could not open a LAN pairing window. Local-network access is not enabled. Run `aiden remote pair lan` or `aiden remote pair tailscale` to try again."
        ),
        "err={err_text}"
    );
    let _ = out_buf;
}

/// ts: Linux discovery keeps retrying when avahi-publish-service exits, warns once, and stops when Remote stops
#[tokio::test(flavor = "multi_thread")]
async fn linux_discovery_retries_avahi_warns_once_and_stops_when_remote_stops() {
    let bin = tempfile::Builder::new().prefix("aiden-avahi-").tempdir().unwrap();
    let runs = bin.path().join("runs");
    let script_path = bin.path().join("avahi-publish-service");
    fs::write(&script_path, format!("#!/bin/sh\necho run >> \"{}\"\nexit 1\n", runs.display())).unwrap();
    fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755)).unwrap();

    let base_env = EnvSnapshot::capture_all();
    let saved_path = base_env.get("PATH").unwrap_or("/usr/bin:/bin");
    let mut pairs: Vec<(String, String)> =
        base_env.iter().filter(|(k, _)| *k != "PATH").map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    pairs.push(("PATH".to_owned(), format!("{}:{saved_path}", bin.path().display())));
    let env = EnvSnapshot::from_pairs(pairs);

    let (warn_buf, warn_sink) = sink_pair();
    let publisher = CliBonjourPublisher::new(Duration::from_millis(50), "linux", env, warn_sink);
    let count =
        || -> usize { fs::read_to_string(&runs).map(|s| s.lines().filter(|l| !l.is_empty()).count()).unwrap_or(0) };

    publisher
        .start_discovery(BonjourInput {
            instance_id: "i".to_owned(),
            display_name: "Aiden".to_owned(),
            port: 49_320,
            hostname: Some("box.local".to_owned()),
        })
        .await
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while count() < 3 && Instant::now() < deadline {
        sleep(Duration::from_millis(25)).await;
    }
    assert!(count() >= 3, "publisher should retry after exit (ran {} times)", count());

    publisher.stop_discovery();
    let stopped_at = count();
    sleep(Duration::from_millis(300)).await;
    assert!(count() <= stopped_at + 1, "no more attempts once Remote stops (was {stopped_at}, now {})", count());

    let warnings = warn_buf.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let matches = warnings.matches("avahi-publish-service exited").count();
    assert_eq!(matches, 1, "exit reported once, got {matches} in:\n{warnings}");
    let hint = linux_mdns_install_hint(&fs::read_to_string("/etc/os-release").unwrap_or_default());
    assert!(warnings.contains(&format!("Start it ({hint}), or pair")), "{warnings}");
}

/// Paired Remote client reads live workspaces over HTTPS, and `remote revoke` revokes its credential
/// and blocks subsequent requests (Findings 3 & 7).
#[tokio::test(flavor = "multi_thread")]
async fn paired_remote_client_reads_workspaces_and_revoke_blocks_subsequent_requests() {
    let box_env = Sandbox::new("aiden-serve-remote-");
    let mut server = box_env.start_foreground(&["serve"], None, "Aiden Remote listening").await;

    let project = box_env.root_path.join("project");
    fs::create_dir_all(&project).unwrap();
    let added = remote_daemon_command(
        &box_env.agent_dir,
        "workspace",
        &["add".to_owned(), project.to_string_lossy().into_owned()],
        &box_env.env,
    )
    .await
    .unwrap();
    let ws_id = added["id"].as_str().unwrap().to_owned();
    assert!(ws_id.starts_with("cli-"), "expected cli- id, got {ws_id}");
    assert_eq!(added["access"], json!("ask"));

    let status =
        remote_daemon_command(&box_env.agent_dir, "remote", &["status".to_owned()], &box_env.env).await.unwrap();
    let lan_port = u16::try_from(status["lanPort"].as_u64().unwrap()).unwrap();

    // Open a LAN pairing session and complete pairing over real HTTPS.
    let pair =
        remote_daemon_command(&box_env.agent_dir, "remote", &["pair".to_owned(), "lan".to_owned()], &box_env.env)
            .await
            .unwrap();
    let secret = pair["bootstrap"]["secret"].as_str().unwrap().to_owned();
    let complete_body = json!({
        "secret": secret,
        "deviceName": "Test iPhone",
        "deviceType": "iphone",
        "clientVersion": "1.0.0"
    })
    .to_string();
    let (complete_status, complete_resp) = remote_https_request(
        &box_env.agent_dir,
        lan_port,
        "POST",
        "/api/aiden/v1/pairing/exchange",
        None,
        Some(&complete_body),
    )
    .await;
    assert_eq!(complete_status, 200, "pairing exchange failed: {complete_resp}");
    let paired: Value = serde_json::from_str(&complete_resp).unwrap();
    let token = paired["credential"].as_str().unwrap().to_owned();
    let device_id = paired["deviceId"].as_str().unwrap().to_owned();

    // Paired client reads the real workspaces through Remote's workspace_api + RouterExtensions.
    let (ws_status, ws_body) =
        remote_https_request(&box_env.agent_dir, lan_port, "GET", "/api/aiden/v1/workspaces", Some(&token), None).await;
    assert_eq!(ws_status, 200, "GET /workspaces failed: {ws_body}");
    let ws_json: Value = serde_json::from_str(&ws_body).unwrap();
    let workspaces = ws_json["workspaces"].as_array().expect("workspaces array");
    assert!(workspaces.iter().any(|w| w["id"].as_str() == Some(ws_id.as_str())), "missing workspace in {ws_json}");

    // `remote devices` lists the paired device.
    let devices =
        remote_daemon_command(&box_env.agent_dir, "remote", &["devices".to_owned()], &box_env.env).await.unwrap();
    assert!(
        devices.as_array().unwrap().iter().any(|d| d["id"].as_str() == Some(device_id.as_str())),
        "devices={devices}"
    );
    // Only what `listDevices` projects: never the digests, the salt or the push registration the state file keeps.
    let fields: Vec<&str> = devices[0].as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(fields, ["id", "name", "type", "clientVersion", "capabilities", "createdAt", "lastSeenAt"]);
    assert_eq!(devices[0]["name"], json!("Test iPhone"));
    assert_eq!(devices[0]["type"], json!("iphone"));
    assert!(devices[0]["capabilities"].as_array().is_some_and(|granted| !granted.is_empty()));

    // `remote approve-root`, `remote roots`, and `remote remove-root` manage real approved roots.
    let approved_root = remote_daemon_command(
        &box_env.agent_dir,
        "remote",
        &["approve-root".to_owned(), project.to_string_lossy().into_owned()],
        &box_env.env,
    )
    .await
    .unwrap();
    let root_id = approved_root["id"].as_str().unwrap().to_owned();
    let roots = remote_daemon_command(&box_env.agent_dir, "remote", &["roots".to_owned()], &box_env.env).await.unwrap();
    assert!(roots.as_array().unwrap().iter().any(|r| r["id"].as_str() == Some(root_id.as_str())));
    let removed =
        remote_daemon_command(&box_env.agent_dir, "remote", &["remove-root".to_owned(), root_id], &box_env.env)
            .await
            .unwrap();
    assert_eq!(removed, json!(true));

    // `remote revoke <id>` revokes the device and subsequent HTTPS requests fail closed.
    let revoked = remote_daemon_command(&box_env.agent_dir, "remote", &["revoke".to_owned(), device_id], &box_env.env)
        .await
        .unwrap();
    assert_eq!(revoked["revoked"], json!(true));

    let (after_status, after_body) =
        remote_https_request(&box_env.agent_dir, lan_port, "GET", "/api/aiden/v1/workspaces", Some(&token), None).await;
    assert!(
        after_status == 401 || after_status == 403,
        "revoked token must be rejected, got {after_status}: {after_body}"
    );

    // `remote network local` updates connection mode cleanly.
    let net =
        remote_daemon_command(&box_env.agent_dir, "remote", &["network".to_owned(), "local".to_owned()], &box_env.env)
            .await
            .unwrap();
    assert_eq!(net["connectionMode"], json!("lan"));

    server.send_sigterm();
    assert_eq!(server.wait_exit().await.code(), Some(0));
}

/// Default `wait_for_tailscale_address: None` probes the returned Tailscale endpoint instead of
/// immediately returning `false` (Finding 12).
#[tokio::test(flavor = "multi_thread")]
async fn startup_pairing_default_tailscale_wait_probes_endpoint_until_cancelled() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let unused_port = listener.local_addr().unwrap().port();
    drop(listener);
    let endpoint = format!("https://127.0.0.1:{unused_port}/api/aiden/v1");
    let ep_clone = endpoint.clone();
    let daemon = FakeControlDaemon::start(move |command, args| {
        if command == "serve" {
            return Ok(json!({ "remote": { "on": true, "connectionMode": "tailscale" } }));
        }
        if args.first().map(String::as_str) == Some("status") {
            return Ok(json!({
                "connectionMode": "tailscale",
                "tailscaleConnected": true,
                "tailscaleEndpoint": ep_clone
            }));
        }
        Ok(json!({ "state": "none" }))
    })
    .await;

    let (out_buf, out_sink) = sink_pair();
    let (err_buf, err_sink) = sink_pair();
    let stop = CancellationToken::new();
    let stop_soon = stop.clone();
    tokio::spawn(async move {
        sleep(Duration::from_millis(250)).await;
        stop_soon.cancel();
    });
    let started = Instant::now();
    let env = EnvSnapshot::capture_all();
    show_startup_pairing(
        &daemon.agent_dir,
        Some(PairTransport::Tailscale),
        stop,
        StartupPairingOptions {
            out: out_sink,
            err: err_sink,
            columns: Some(120),
            poll_interval: Duration::from_millis(50),
            wait_for_tailscale_address: None,
        },
        &env,
    )
    .await;
    // Proves it actually waited and probed the closed port rather than returning immediately.
    assert!(started.elapsed() >= Duration::from_millis(200), "default probe returned too fast");
    let out_text = out_buf.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert!(out_text.contains("Checking that") && out_text.contains(&endpoint), "out={out_text}");
    let _ = err_buf;
}

struct RecordingPoster {
    bodies: Arc<Mutex<Vec<String>>>,
}

impl PostHogPoster for RecordingPoster {
    fn post(&self, _url: &str, body: &str, _signal: &PostSignal) -> Result<(), PostError> {
        self.bodies.lock().unwrap_or_else(PoisonError::into_inner).push(body.to_owned());
        Ok(())
    }
}

struct RecordingServerStderr {
    buf: Arc<Mutex<String>>,
    tty: bool,
}

impl ServerStderr for RecordingServerStderr {
    fn write(&self, text: &str) {
        self.buf.lock().unwrap_or_else(PoisonError::into_inner).push_str(text);
    }

    fn is_tty(&self) -> bool {
        self.tty
    }
}

/// `clean_up_retired_insights` removes retired files & keys while preserving unrelated keys, and
/// `serve_command` wires server analytics lifecycle & one-time terminal notice (Finding 13).
#[tokio::test(flavor = "multi_thread")]
async fn retired_insights_cleanup_and_serve_command_analytics_lifecycle() {
    let box_env = Sandbox::new("aiden-serve-analytics-");
    fs::write(box_env.agent_dir.join("aa-insights.json"), "{}").unwrap();
    fs::write(box_env.agent_dir.join("openrouter-insights.json"), "{}").unwrap();
    fs::write(box_env.agent_dir.join("telegram.json"), "{}").unwrap();
    fs::write(box_env.agent_dir.join("telegram-runtime.json"), "{}").unwrap();
    fs::create_dir_all(box_env.agent_dir.join("telegram-owners")).unwrap();
    fs::write(box_env.agent_dir.join("telegram-owners/default.json"), "{}").unwrap();
    let creds_dir = box_env.agent_dir.join("credentials");
    fs::create_dir_all(&creds_dir).unwrap();
    let insights_creds = creds_dir.join("insights.json");
    fs::write(
        &insights_creds,
        serde_json::to_string(&json!({
            "aa": "old-aa-key",
            "openrouter": "old-or-key",
            "telegram": "old-tg-key",
            "mcp:other": "keep-me"
        }))
        .unwrap(),
    )
    .unwrap();

    clean_up_retired_insights(&box_env.agent_dir).await;
    assert!(!box_env.agent_dir.join("aa-insights.json").exists());
    assert!(!box_env.agent_dir.join("openrouter-insights.json").exists());
    assert!(!box_env.agent_dir.join("telegram.json").exists());
    assert!(!box_env.agent_dir.join("telegram-runtime.json").exists());
    assert!(!box_env.agent_dir.join("telegram-owners").exists());
    let remaining: Value = serde_json::from_str(&fs::read_to_string(&insights_creds).unwrap()).unwrap();
    assert!(remaining.get("aa").is_none());
    assert!(remaining.get("openrouter").is_none());
    assert!(remaining.get("telegram").is_none());
    assert_eq!(remaining["mcp:other"], json!("keep-me"));

    // Foreground serve_command shows the one-time notice, emits `server_started` on ready, and flushes on exit.
    fs::write(box_env.root_path.join("package.json"), r#"{"version":"0.1.0"}"#).unwrap();
    let posted_bodies = Arc::new(Mutex::new(Vec::new()));
    let poster = Arc::new(RecordingPoster { bodies: Arc::clone(&posted_bodies) });
    let notice_buf = Arc::new(Mutex::new(String::new()));
    let analytics_ctx = ServerAnalyticsContext {
        agent_dir: box_env.agent_dir.clone(),
        app_dir: box_env.root_path.clone(),
        env: box_env.env.clone(),
        stderr: Arc::new(RecordingServerStderr { buf: Arc::clone(&notice_buf), tty: true }),
        build_config: Some(AnalyticsBuildConfig { project_key: Some("phc_test_key"), channel: Channel::Release }),
        create_transport: None,
        poster: Some(poster),
        now: None,
        random_uuid: None,
        crash_host: None,
        crash_flush_cap_ms: None,
        exit_flush_cap_ms: Some(1_000),
        opt_out_cap_ms: None,
        rethrow: None,
    };
    let (out_buf, out_sink) = sink_pair();
    let (err_buf, err_sink) = sink_pair();
    let shutdown = CancellationToken::new();
    let stop_on_listen = shutdown.clone();
    let err_wrapper: OutputSink = Arc::new(move |chunk| {
        err_sink(chunk);
        if chunk.contains("listening at") {
            let stop = stop_on_listen.clone();
            tokio::spawn(async move {
                sleep(Duration::from_millis(100)).await;
                stop.cancel();
            });
        }
    });
    let ctx = ServeCommandContext {
        stdout_is_tty: false,
        stderr_is_tty: true,
        stdout: out_sink,
        stderr: err_wrapper,
        shutdown,
        install_signals: false,
        port_candidates: Some(alloc_port_candidates()),
        analytics_context: Some(analytics_ctx),
        ..ServeCommandContext::default()
    };
    serve_command(&box_env.agent_dir, &["--no-remote".to_owned()], ctx, &box_env.env).await.unwrap();
    let notice_text = notice_buf.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert!(notice_text.contains(SERVER_ANALYTICS_NOTICE), "missing server analytics notice in: {notice_text}");
    let bodies = posted_bodies.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert!(
        bodies.iter().any(|b| b.contains("server_started")),
        "expected server_started event in posted analytics bodies: {bodies:?}"
    );
    let _ = (out_buf, err_buf);
}

/// rust-only (a main v0.74 title): linuxMdnsInstallHint gives distro-aware Arch/Omarchy, Fedora, Debian, and fallback guidance
#[test]
fn the_mdns_install_hint_fits_the_distribution() {
    let starts = |os_release: &str, command: &str| {
        let hint = linux_mdns_install_hint(os_release);
        assert!(hint.starts_with(&format!("`sudo {command} && sudo systemctl enable --now avahi-daemon`")), "{hint}");
    };
    starts("ID=omarchy\nID_LIKE=\"arch\"\n", "pacman -S avahi nss-mdns");
    starts("NAME=Other\nID=other\nID_LIKE='something Arch'\n", "pacman -S avahi nss-mdns");
    starts("ID=fedora\n", "dnf install avahi avahi-tools");
    starts("ID=ubuntu\nID_LIKE=debian\n", "apt install avahi-daemon avahi-utils");
    let fallback = linux_mdns_install_hint("");
    assert!(fallback.contains("apt install avahi-daemon avahi-utils") && fallback.contains("pacman -S avahi nss-mdns"));
}
