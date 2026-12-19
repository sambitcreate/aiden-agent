//! Unified command line for `aiden-server` (`packages/cli/src/cli.ts`, `cli-runtime.ts`,
//! `commands.ts`), plus backwards-compatible legacy `pair`, `status`, `revoke`, and
//! `serve --profile-dir` entry points.
//!
//! Additive native `aiden-server` commands/flags beyond `packages/cli` (retained for native CLI
//! workflows and smoke coverage):
//! - `settings show` — prints normalized `aiden.json` settings snapshot.
//! - `extensions list` — lists `<agentDir>/extensions` entries.
//! - `serve logs` — prints `<agentDir>/serve.log`.
//! - `serve --port <even-port>` — pins the Remote HTTPS bind port candidate.
//! - `serve --no-bonjour` — disables mDNS/Bonjour advertisement.
//! - `serve --json` — accepted no-op alias (JSON is already emitted by `serve status|stop|--daemon`).
//!
//! The environment is read once into an [`EnvSnapshot`]; nothing below reads it again.

use std::fs::OpenOptions;
use std::io::{BufRead as _, IsTerminal as _, Read as _, Write as _};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use aiden_core::{Clock as _, EnvSnapshot, Platform, RandomIds, SystemClock};
use aiden_git::{ExecPlatform, GitExecutableResolver, GitService, GitServiceOptions};
use aiden_json::Value;
use aiden_profile::{HostProbe, LeaseError, LockOwner, ProfileLease, RealHost, RuntimeProfileInput};
use aiden_providers::discovery::{DiscoveryProvider, ModelDiscovery};
use aiden_providers::http::UreqFetch;
use aiden_providers::onboarding::validate_onboarding_provider_credential;
use aiden_remote_host::lan_hostname::{LanPlatform, lan_hostnames};
use aiden_remote_host::pairing::PairingState;
use aiden_remote_host::workspace_files::{
    WorkspaceFileDocument, WorkspaceFileIndex, WorkspaceFileKind, list_workspace_files, read_workspace_file,
};
use aiden_remote_server::server::{BindMode, DRAIN_TIMEOUT};
use aiden_remote_server::speech::{AIDEN_REMOTE_MAX_PCM16_BYTES, validate_aiden_remote_pcm16_base64};
use aiden_telegram::bot_api::{HttpTelegramTransport, TelegramBotApi, TokenResolver};
use aiden_telegram::types::TelegramAppSettings;
use aiden_web::search::registry::normalize_web_search_settings;
use base64::Engine as _;
use tokio_util::sync::CancellationToken;

use crate::daemon_turns::{
    CLI_APP_TOPICS, CLI_COMMAND_HELP, CLI_COMMANDS, CliModelRuntime, DELETED_WORKING_DIRECTORY_MESSAGE,
    WorkspaceAccess, access_for, anthropic_oauth_login, load_cli_workspaces, migrate_aiden_mcp_config,
    openai_chatgpt_oauth_login, provider_offers_oauth_login, read_aiden_settings, resolve_cli_agent_dir,
    unknown_command_message, write_stdout_quiet_on_epipe,
};
use crate::guard::{ProfileSnapshot, SINGLETON_POLL, disallowed_writes, watch_singleton};
use crate::host::{Host, HostOptions, log_line};
use crate::reachability::{
    RemoteCheckDependencies, prepare_tailscale_pairing, remote_check_exit_code, stdout_terminal_columns,
};
use crate::serve_analytics::{ProcessStderr, ServerAnalyticsContext, telemetry_command};
use crate::serve_hosts::{
    CLI_APPS_TOKEN_STDERR_WARNING, CliAppConnection, cli_apps_command_via_socket, cli_daemon_control_socket_path,
    render_app_connection,
};
use crate::serve_lifetime::{
    SERVE_LOG, acquire_lease, atomic_json, bots_args_for_daemon, read_json, remote_daemon_command,
};
use crate::serve_parity::credentials::{CliProviderCredentials, InsightCredentials};
use crate::serve_parity::mcp_and_oauth::mcp_command_with_warnings;
use crate::serve_parity::providers_and_config::{
    CliAppControls, CliSpeech, catalog_command, import_providers, migrate_cli_azure_config, read_aiden_help,
    worktree_command,
};
use crate::serve_parity::sessions_usage_cache::{SessionManager, export_session, import_session, search_sessions};
use crate::serve_startup::{
    NoopBonjour, PairingDisplay, PairingTerminalOptions, ServeCommandContext, hooks_admin_command,
    render_pairing_terminal, schedule_admin_command, serve_command, workspace_admin_command,
};
use crate::service::{ServiceCommandOptions, service_command, system_host_with_env};

const USAGE: &str = "usage: aiden-server <serve|pair|status|revoke <device-id>> [--profile-dir <dir>] [--port <n>]";

/// Extra v0.6 CLI commands accepted beyond [`CLI_COMMANDS`] (parity aliases).
const EXTRA_V06_COMMANDS: &[&str] = &["settings", "extensions"];

/// Parsed legacy arguments (`serve|pair|status|revoke [--profile-dir <dir>] [--port <n>]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    /// `serve`, `pair`, `status` or `revoke`.
    pub command: String,
    /// `--profile-dir` (Electron's `--user-data-dir`).
    pub profile_dir: Option<String>,
    /// `--port`.
    pub port: Option<u16>,
    /// `revoke`'s paired device id.
    pub device_id: Option<String>,
}

/// Parses legacy `argv` (without the program name).
pub fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut iter = argv.iter();
    let command = iter.next().cloned().ok_or_else(|| USAGE.to_owned())?;
    if !matches!(command.as_str(), "serve" | "pair" | "status" | "revoke") {
        return Err(USAGE.to_owned());
    }
    let device_id = if command == "revoke" {
        Some(
            iter.next()
                .filter(|id| !id.starts_with("--"))
                .cloned()
                .ok_or_else(|| "Provide a paired device id.".to_owned())?,
        )
    } else {
        None
    };
    let mut args = Args { command, profile_dir: None, port: None, device_id };
    while let Some(flag) = iter.next() {
        let value = iter.next().ok_or_else(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--profile-dir" => args.profile_dir = Some(value.clone()),
            "--port" => {
                let port: u16 = value.parse().map_err(|_| "--port must be 1-65534 and even".to_owned())?;
                if port == 0 || !port.is_multiple_of(2) || port == u16::MAX {
                    return Err("--port must be 1-65534 and even".to_owned());
                }
                args.port = Some(port);
            }
            _ => return Err(USAGE.to_owned()),
        }
    }
    Ok(args)
}

/// The profile folders for `args` under `env`.
pub struct Paths {
    /// Profile id.
    pub profile: aiden_profile::RuntimeProfileId,
    /// userData.
    pub user_data: PathBuf,
    /// Portable root.
    pub config_dir: PathBuf,
    /// Home.
    pub home: PathBuf,
}

/// `resolveRuntimeProfile` for this process.
pub fn resolve_paths(args: &Args, env: &EnvSnapshot) -> Result<Paths, String> {
    let home = aiden_profile::home_dir(env).ok_or_else(|| "HOME is not set.".to_owned())?;
    let app_data = aiden_profile::electron_app_data(Platform::current(), env, &home);
    let profile = aiden_profile::resolve_runtime_profile(&RuntimeProfileInput {
        app_data_path: &app_data,
        explicit_user_data_path: args.profile_dir.as_deref(),
        home_path: &home,
        is_packaged: !cfg!(debug_assertions),
        environment: env,
    })
    .map_err(|e| e.to_string())?;
    Ok(Paths { profile: profile.id, user_data: profile.user_data_path, config_dir: profile.config_dir, home })
}

fn read_json_value(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    aiden_json::parse(&text).ok()
}

/// `status`: who holds the profile, the saved port and the paired-device count. No secrets.
pub fn status_text(paths: &Paths, probe: &dyn HostProbe) -> String {
    let electron = match aiden_profile::probe(&paths.user_data, probe) {
        Ok(LockOwner::Live { pid }) => format!("Aiden Agent (pid {pid})"),
        _ => "none".to_owned(),
    };
    let lease = match ProfileLease::acquire(&paths.user_data) {
        Ok(lease) => {
            lease.release().ok();
            "free".to_owned()
        }
        Err(LeaseError::Held) => "held by aiden-desktop or aiden-server".to_owned(),
        Err(LeaseError::Io(_)) => "unreadable".to_owned(),
    };
    let state = read_json_value(&paths.user_data.join("aiden-remote-v1.json"));
    let port = state.as_ref().and_then(|s| s.get("lanPort")).and_then(Value::as_f64).map_or_else(
        || "not set".to_owned(),
        |port| {
            let committed = state.as_ref().and_then(|s| s.get("lanPortCommitted")) == Some(&Value::Bool(true));
            format!("{port}{}", if committed { " (committed)" } else { "" })
        },
    );
    let paired = state.as_ref().and_then(|s| s.get("devices")).and_then(Value::as_array).map_or(0, |devices| {
        devices
            .iter()
            .filter(|d| {
                d.get("revokedAt").is_none_or(Value::is_null)
                    && matches!(
                        d.get("type").and_then(Value::as_str),
                        Some("iphone" | "ipad" | "android" | "mac" | "linux")
                    )
            })
            .count()
    });
    format!("profile lock: {electron}\nlease: {lease}\nport: {port}\npaired devices: {paired}\n")
}

async fn host_options(paths: &Paths, env: &EnvSnapshot) -> HostOptions {
    let probe = RealHost;
    let unix_name = probe.hostname();
    let platform = if cfg!(target_os = "macos") { LanPlatform::Darwin } else { LanPlatform::Other };
    let reader = |/* no args */| -> aiden_remote_host::util::BoxFut<'static, Result<String, String>> {
        Box::pin(async {
            let output = tokio::process::Command::new("/usr/sbin/scutil")
                .args(["--get", "LocalHostName"])
                .output()
                .await
                .map_err(|e| e.to_string())?;
            String::from_utf8(output.stdout).map_err(|e| e.to_string())
        })
    };
    let names = lan_hostnames(platform, &unix_name, &reader).await;
    HostOptions {
        user_data: paths.user_data.clone(),
        config_dir: paths.config_dir.clone(),
        home: paths.home.clone(),
        profile: paths.profile,
        clock: Arc::new(SystemClock::new()),
        ids: Arc::new(RandomIds),
        random: Arc::new(aiden_remote_crypto::OsRandom),
        state_deps: None,
        host_probe: Arc::new(RealHost),
        endpoint_host: names.endpoint.clone(),
        certificate_hostnames: names.certificate,
        computer_name: unix_name.trim_end_matches(".local").to_owned(),
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        child_env: aiden_tools::bounded_shell::agent_run_command_env(env),
        sse: aiden_remote_server::sse::SseTiming::default(),
        log: Arc::new(|entry| eprintln!("{}", log_line(entry))),
        identity_clock: None,
        tls_refresh_interval: crate::host::TLS_REFRESH_INTERVAL,
        port_candidates: None,
    }
}

async fn wait_for_stop(watch: tokio::task::JoinHandle<bool>) -> &'static str {
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
    let term = async {
        match terminate.as_mut() {
            Some(signal) => {
                signal.recv().await;
            }
            None => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => "interrupted",
        () = term => "terminated",
        foreign = watch => if foreign.unwrap_or(false) { "Aiden Agent opened this profile" } else { "stopped" },
    }
}

async fn serve_legacy(args: &Args, paths: &Paths, env: &EnvSnapshot) -> Result<(), String> {
    let before = cfg!(debug_assertions).then(|| ProfileSnapshot::take(&paths.user_data, &paths.config_dir));
    let host = Host::open(host_options(paths, env).await).await.map_err(|e| e.to_string())?;
    let running = host.serve(args.port, BindMode::Wildcard).await.map_err(|e| e.to_string())?;
    let port = running.local_addr.port();
    println!("Aiden Remote is serving {}", host.endpoint(port));
    println!("Server pin {}", host.tls.server_spki_sha256);
    let mut discovery = match host.publish_discovery(port).await {
        Ok(discovery) => discovery,
        Err(error) => {
            host.stop(running, Duration::ZERO).await;
            return Err(error.to_string());
        }
    };
    let watch_stop = CancellationToken::new();
    let watch =
        tokio::spawn(watch_singleton(paths.user_data.clone(), Arc::new(RealHost), SINGLETON_POLL, watch_stop.clone()));
    let reason = wait_for_stop(watch).await;
    watch_stop.cancel();
    eprintln!("Stopping: {reason}.");
    if let Some(registration) = discovery.as_mut() {
        registration.stop();
    }
    host.stop(running, DRAIN_TIMEOUT).await;
    drop(host);
    if let Some(before) = before {
        let after = ProfileSnapshot::take(&paths.user_data, &paths.config_dir);
        let refused = disallowed_writes(&after.changed_since(&before), &paths.user_data, &paths.config_dir);
        debug_assert!(refused.is_empty(), "aiden-server wrote outside WriteAllowlist::server(): {refused:?}");
    }
    Ok(())
}

/// Renders `payload` as a terminal QR code.
pub fn terminal_qr(payload: &str) -> Result<String, String> {
    let code = qrcode::QrCode::new(payload.as_bytes()).map_err(|e| e.to_string())?;
    Ok(code.render::<qrcode::render::unicode::Dense1x2>().quiet_zone(true).build())
}

async fn pair_legacy(args: &Args, paths: &Paths, env: &EnvSnapshot) -> Result<(), String> {
    let host = Host::open(host_options(paths, env).await).await.map_err(|e| e.to_string())?;
    let running = host.serve(args.port, BindMode::Wildcard).await.map_err(|e| e.to_string())?;
    let port = running.local_addr.port();
    let (_session, payload, manual) = host.begin_pairing(port).map_err(|e| e.to_string())?;
    println!("{}", terminal_qr(&payload)?);
    println!("Scan with Aiden On The Go, or enter the setup code {manual}.");
    println!("This window closes in 5 minutes.");
    let outcome = loop {
        match host.pairing.status().map(|s| (s.state, s.device_id)) {
            Some((PairingState::Finishing, Some(_))) => break Ok("Paired."),
            Some((PairingState::Expired, _)) | None => break Err("The pairing window expired.".to_owned()),
            Some((PairingState::Failed, _)) => break Err("Pairing failed. Try again.".to_owned()),
            _ => {}
        }
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break Err("Pairing cancelled.".to_owned()),
            () = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
    };
    host.pairing.close(None);
    host.stop(running, Duration::from_secs(5)).await;
    outcome.map(|message| println!("{message}"))
}

/// Legacy top-level `revoke <id>`: the runtime revocation transaction on this profile.
async fn revoke_legacy(args: &Args, paths: &Paths, env: &EnvSnapshot) -> Result<(), String> {
    let device_id = args.device_id.as_deref().ok_or_else(|| "Provide a paired device id.".to_owned())?;
    let host = Host::open(host_options(paths, env).await).await.map_err(|e| e.to_string())?;
    let revoked = host.revoke_device(device_id).await.map_err(|e| e.to_string())?;
    println!("{}", aiden_json::to_string(&aiden_json::json!({ "revoked": revoked })));
    Ok(())
}

// ---------------------------------------------------------------------------
// Unified v0.6 CLI dispatcher (`packages/cli/src/cli.ts`, `cli-runtime.ts`, `commands.ts`)

/// Static zero-analytics fast path (`--version`, `-v`, `-V`, `version`, `help`, `--help`, `-h`,
/// or empty argv). Never touches `agentDir`, `cwd`, or analytics.
pub fn static_answer(argv: &[String]) -> Option<String> {
    if argv.len() == 1 && matches!(argv[0].as_str(), "--version" | "-v" | "-V" | "version") {
        return Some(format!("{}\n", env!("CARGO_PKG_VERSION")));
    }
    if argv.is_empty() || argv[0] == "help" || (argv.len() == 1 && matches!(argv[0].as_str(), "--help" | "-h")) {
        return Some(CLI_COMMAND_HELP.to_owned());
    }
    None
}

fn is_legacy_invocation(argv: &[String]) -> bool {
    let Some(first) = argv.first().map(String::as_str) else {
        return false;
    };
    match first {
        "pair" | "status" | "revoke" => true,
        "serve" => argv.iter().skip(1).any(|a| a == "--profile-dir"),
        _ => false,
    }
}

fn is_known_v06_command(cmd: &str) -> bool {
    CLI_COMMANDS.contains(&cmd) || EXTRA_V06_COMMANDS.contains(&cmd)
}

fn write_stdout_line(text: &str) -> Result<(), String> {
    let mut out = std::io::stdout();
    write_stdout_quiet_on_epipe(&mut out, text)
}

fn write_pretty_serde(val: &serde_json::Value) -> Result<(), String> {
    let pretty = serde_json::to_string_pretty(val).map_err(|e| e.to_string())?;
    write_stdout_line(&format!("{pretty}\n"))
}

fn write_pretty_aiden(val: &Value) -> Result<(), String> {
    let pretty = aiden_json::to_string_pretty(val);
    write_stdout_line(&format!("{pretty}\n"))
}

fn exe_app_dir(agent_dir: &Path) -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| agent_dir.to_path_buf())
}

fn telemetry_context(agent_dir: &Path, env: &EnvSnapshot) -> ServerAnalyticsContext {
    ServerAnalyticsContext {
        agent_dir: agent_dir.to_path_buf(),
        app_dir: exe_app_dir(agent_dir),
        env: env.clone(),
        stderr: Arc::new(ProcessStderr::default()),
        build_config: None,
        create_transport: None,
        poster: None,
        now: None,
        random_uuid: None,
        crash_host: None,
        crash_flush_cap_ms: None,
        exit_flush_cap_ms: None,
        opt_out_cap_ms: None,
        rethrow: None,
    }
}

struct SplitServeFlags {
    forwarded: Vec<String>,
    daemon_extra_args: Vec<String>,
    port_candidates: Option<Vec<u32>>,
    no_bonjour: bool,
    no_tailscale: bool,
}

/// Extracts optional native-binary convenience flags (`--port <n>`, `--no-bonjour`,
/// `--no-tailscale`, `--json`) before delegating the remaining flags to [`serve_command`].
fn split_serve_cli_flags(args: &[String]) -> Result<SplitServeFlags, String> {
    let mut forwarded = Vec::with_capacity(args.len());
    let mut daemon_extra_args = Vec::new();
    let mut port_candidates: Option<Vec<u32>> = None;
    let mut no_bonjour = false;
    let mut no_tailscale = false;
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--port" => {
                index += 1;
                let raw = args.get(index).ok_or_else(|| "--port needs a value".to_owned())?;
                let port: u16 = raw.parse().map_err(|_| "--port must be 1-65534 and even".to_owned())?;
                if port == 0 || !port.is_multiple_of(2) || port == u16::MAX {
                    return Err("--port must be 1-65534 and even".to_owned());
                }
                port_candidates = Some(vec![u32::from(port)]);
                daemon_extra_args.push("--port".to_owned());
                daemon_extra_args.push(port.to_string());
            }
            "--no-bonjour" => {
                no_bonjour = true;
                daemon_extra_args.push("--no-bonjour".to_owned());
            }
            "--no-tailscale" => {
                no_tailscale = true;
                daemon_extra_args.push("--no-tailscale".to_owned());
            }
            "--json" => {
                // `serve status`, `serve stop`, and `serve --daemon` already emit JSON.
            }
            other => forwarded.push(other.to_owned()),
        }
        index += 1;
    }
    Ok(SplitServeFlags { forwarded, daemon_extra_args, port_candidates, no_bonjour, no_tailscale })
}

async fn run_serve_command(agent_dir: &Path, rest: &[String], env: &EnvSnapshot) -> Result<i32, String> {
    if rest.len() == 1 && rest[0] == "logs" {
        let log_path = agent_dir.join(SERVE_LOG);
        let text =
            std::fs::read_to_string(&log_path).map_err(|e| format!("Cannot read {}: {e}", log_path.display()))?;
        write_stdout_line(&text)?;
        return Ok(0);
    }
    let split = split_serve_cli_flags(rest)?;
    let ctx = ServeCommandContext {
        install_signals: true,
        terminal_columns: stdout_terminal_columns(),
        port_candidates: split.port_candidates,
        daemon_extra_args: split.daemon_extra_args,
        bonjour: if split.no_bonjour { Some(Arc::new(NoopBonjour)) } else { None },
        tailscale: if split.no_tailscale { Some(Arc::new(aiden_remote_server::access::NoTailscale)) } else { None },
        ..ServeCommandContext::default()
    };
    serve_command(agent_dir, &split.forwarded, ctx, env).await?;
    Ok(0)
}

async fn run_remote_command(agent_dir: &Path, rest: &[String], env: &EnvSnapshot) -> Result<i32, String> {
    if rest.first().map(String::as_str) == Some("check") {
        if rest.len() != 1 {
            return Err("Usage: aiden remote check".to_owned());
        }
        let mut out = std::io::stdout();
        let code = remote_check_exit_code(agent_dir, RemoteCheckDependencies::default(), &mut out).await;
        return Ok(code);
    }
    let stdout_is_tty = std::io::stdout().is_terminal();
    if rest.len() == 2 && rest[0] == "pair" && rest[1] == "tailscale" {
        let cancel = CancellationToken::new();
        let mut stderr = std::io::stderr();
        if stdout_is_tty {
            let mut stdout = std::io::stdout();
            prepare_tailscale_pairing(agent_dir, cancel, &mut stdout, &mut stderr, None).await?;
        } else {
            let mut progress_err = std::io::stderr();
            prepare_tailscale_pairing(agent_dir, cancel, &mut progress_err, &mut stderr, None).await?;
        }
    }
    let result = remote_daemon_command(agent_dir, "remote", rest, env).await.map_err(|e| e.message)?;
    if rest.first().map(String::as_str) == Some("pair") {
        if !stdout_is_tty {
            eprintln!("warning: the pairing payload below contains a single-use secret — keep it out of logs.");
        } else if let Ok(display) = serde_json::from_value::<PairingDisplay>(result.clone())
            && let Some(rendered) = render_pairing_terminal(
                &display,
                PairingTerminalOptions { columns: stdout_terminal_columns(), now_ms: None },
            )
        {
            write_stdout_line(&format!("{rendered}\n"))?;
            return Ok(0);
        }
    }
    write_pretty_serde(&result)?;
    Ok(0)
}

async fn run_apps_command(agent_dir: &Path, rest: &[String], env: &EnvSnapshot) -> Result<i32, String> {
    let stdout_is_tty = std::io::stdout().is_terminal();
    let result = match remote_daemon_command(agent_dir, "apps", rest, env).await {
        Ok(val) => (val, String::new()),
        Err(err)
            if matches!(err.code.as_deref(), Some("ENOENT" | "ECONNREFUSED"))
                && cli_daemon_control_socket_path(agent_dir).exists() =>
        {
            let rest_refs: Vec<&str> = rest.iter().map(String::as_str).collect();
            let out = cli_apps_command_via_socket(agent_dir, &rest_refs, stdout_is_tty).await?;
            (out.json, out.stderr)
        }
        Err(err) => return Err(err.message),
    };
    let (val, extra_stderr) = result;
    if !extra_stderr.is_empty() {
        eprint!("{extra_stderr}");
    }
    if rest.first().map(String::as_str) == Some("connect") {
        if stdout_is_tty {
            if let Ok(conn) = serde_json::from_value::<CliAppConnection>(val.clone()) {
                write_stdout_line(&format!("{}\n", render_app_connection(&conn)))?;
                return Ok(0);
            }
        } else if extra_stderr.is_empty() {
            eprintln!("{CLI_APPS_TOKEN_STDERR_WARNING}");
        }
    }
    write_pretty_serde(&val)?;
    Ok(0)
}

struct TerminalEchoGuard {
    disabled: bool,
}

impl TerminalEchoGuard {
    fn suppress_if_tty() -> Self {
        if !std::io::stdin().is_terminal() {
            return Self { disabled: false };
        }
        let ok = std::process::Command::new("/bin/stty")
            .arg("-echo")
            .stdin(std::process::Stdio::inherit())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        Self { disabled: ok }
    }
}

impl Drop for TerminalEchoGuard {
    fn drop(&mut self) {
        if self.disabled {
            drop(
                std::process::Command::new("/bin/stty")
                    .arg("echo")
                    .stdin(std::process::Stdio::inherit())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status(),
            );
        }
    }
}

fn read_secret_line_from_stdin(prompt: &str) -> Result<String, String> {
    let is_tty = std::io::stdin().is_terminal();
    if is_tty {
        let mut err = std::io::stderr();
        write!(err, "{prompt}: ").map_err(|e| e.to_string())?;
        err.flush().map_err(|e| e.to_string())?;
    }
    let _guard = TerminalEchoGuard::suppress_if_tty();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).map_err(|e| format!("Failed to read input: {e}"))?;
    drop(_guard);
    if is_tty {
        eprintln!();
    }
    Ok(line.trim().to_owned())
}

fn read_prompt_line_from_stdin(prompt: &str) -> Result<String, String> {
    let mut err = std::io::stderr();
    write!(err, "{prompt}: ").map_err(|e| e.to_string())?;
    err.flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).map_err(|e| format!("Failed to read input: {e}"))?;
    Ok(line.trim().to_owned())
}

fn device_id_from_settings(agent_dir: &Path) -> Option<String> {
    let path = agent_dir.join("settings.json");
    let mut doc = read_json::<serde_json::Value>(&path).ok().flatten().unwrap_or_else(|| serde_json::json!({}));
    if let Some(existing) = doc.get("deviceId").and_then(serde_json::Value::as_str).filter(|s| !s.is_empty()) {
        return Some(existing.to_owned());
    }
    let created = uuid::Uuid::new_v4().to_string();
    if let Some(obj) = doc.as_object_mut() {
        obj.insert("deviceId".to_owned(), serde_json::Value::String(created.clone()));
        let _ignored = atomic_json(&path, &doc);
    }
    Some(created)
}

async fn run_auth_command(agent_dir: &Path, rest: &[String], env: &EnvSnapshot) -> Result<serde_json::Value, String> {
    const AUTH_USAGE: &str = "Usage: auth list | login <provider> [oauth|api_key] | logout <provider>";
    let store = CliProviderCredentials::new(agent_dir.join("auth.json"));
    let action = rest.first().map_or("list", String::as_str);
    match action {
        "list" if rest.len() <= 1 => {
            let entries = store.list().await?;
            let providers: Vec<serde_json::Value> = entries
                .into_iter()
                .map(|entry| {
                    serde_json::json!({
                        "provider": entry.get("provider").cloned().unwrap_or(serde_json::Value::Null),
                        "type": entry.get("type").cloned().unwrap_or(serde_json::Value::Null),
                    })
                })
                .collect();
            Ok(serde_json::Value::Array(providers))
        }
        "logout" if rest.len() == 2 => {
            let provider = &rest[1];
            store.delete(provider).await?;
            Ok(serde_json::json!({ "provider": provider, "signedOut": true }))
        }
        "login" => {
            if rest.iter().any(|arg| arg == "--api-key" || arg.starts_with("--api-key=")) {
                return Err(
                    "Do not pass API keys on the command line (they leak into shell history and process lists). Run `aiden auth login <provider> api_key` and enter the key via hidden prompt or stdin."
                        .to_owned(),
                );
            }
            if !(2..=3).contains(&rest.len()) {
                return Err(AUTH_USAGE.to_owned());
            }
            let provider = &rest[1];
            let method = rest.get(2).map_or("oauth", String::as_str);
            if !matches!(method, "oauth" | "api_key") {
                return Err("Expected login with oauth or api_key, or logout.".to_owned());
            }
            let runtime = CliModelRuntime::open_with_env(agent_dir, env.clone())?;
            let registered = runtime.get_provider(provider);
            let builtin = aiden_pi_ai::catalog::provider(provider);
            if registered.is_none() && builtin.is_none() {
                return Err("Provider not found.".to_owned());
            }
            match method {
                "oauth" => {
                    if !provider_offers_oauth_login(provider) {
                        return Err(format!("This provider does not offer oauth login: {provider}"));
                    }
                    if !std::io::stdin().is_terminal() {
                        return Err(
                            "Interactive login needs a terminal. For headless jobs use provider environment keys or an existing auth.json."
                                .to_owned(),
                        );
                    }
                    let provider_owned = provider.clone();
                    let device_id = device_id_from_settings(agent_dir);
                    let cred = tokio::task::spawn_blocking(move || match provider_owned.as_str() {
                        "openai-codex" | "openai" => openai_chatgpt_oauth_login(
                            device_id.as_deref(),
                            || read_prompt_line_from_stdin("Paste the redirect URL or authorization code"),
                            |url| {
                                eprintln!("{url}");
                                Ok(())
                            },
                        ),
                        "anthropic" => anthropic_oauth_login(
                            || read_prompt_line_from_stdin("Paste the Anthropic authorization code#state"),
                            |url| {
                                eprintln!("{url}");
                                Ok(())
                            },
                        ),
                        other => {
                            let access = read_secret_line_from_stdin(&format!("OAuth access token for {other}"))?;
                            if access.is_empty() {
                                return Err("OAuth access token must not be empty.".to_owned());
                            }
                            let refresh = read_secret_line_from_stdin(&format!(
                                "OAuth refresh token for {other} (leave empty if none)"
                            ))?;
                            let expires = SystemClock::new().now_ms() + 3_600_000;
                            Ok(aiden_providers::pi_remote_catalog::oauth_credential(&access, &refresh, expires))
                        }
                    })
                    .await
                    .map_err(|e| e.to_string())??;
                    let cred_json: serde_json::Value =
                        serde_json::from_str(&aiden_json::to_string(&cred)).map_err(|e| e.to_string())?;
                    store.modify(provider, move |_| Ok(Some(cred_json))).await?;
                    Ok(serde_json::json!({ "provider": provider, "signedIn": true }))
                }
                "api_key" => {
                    let key = read_secret_line_from_stdin(&format!("API key for {provider}"))?;
                    if key.is_empty() {
                        return Err("API key must not be empty.".to_owned());
                    }
                    let models = registered.map(|p| p.models).unwrap_or_default();
                    let Some(first) = models.first() else {
                        return Err("This provider has no installed chat models.".to_owned());
                    };
                    let kind = if first.api == "anthropic-messages" { "anthropic" } else { "openai" };
                    let discovery_provider = DiscoveryProvider::new(provider, kind, &first.base_url);
                    let installed_model_ids: Vec<String> = models.iter().map(|m| m.id.clone()).collect();
                    let key_for_check = key.clone();
                    tokio::task::spawn_blocking(move || {
                        let discovery = ModelDiscovery::new(Arc::new(UreqFetch), Arc::new(SystemClock::new()));
                        validate_onboarding_provider_credential(
                            &discovery,
                            &discovery_provider,
                            &key_for_check,
                            &installed_model_ids,
                            &|| true,
                            &|_| Ok(()),
                        )
                    })
                    .await
                    .map_err(|e| e.to_string())??;
                    store
                        .modify(provider, move |_| Ok(Some(serde_json::json!({ "type": "api_key", "key": key }))))
                        .await?;
                    Ok(serde_json::json!({ "provider": provider, "signedIn": true }))
                }
                _ => Err("Expected login with oauth or api_key, or logout.".to_owned()),
            }
        }
        _ => Err(AUTH_USAGE.to_owned()),
    }
}

async fn run_provider_command(
    agent_dir: &Path,
    cwd: &Path,
    rest: &[String],
    env: &EnvSnapshot,
) -> Result<serde_json::Value, String> {
    let action = rest.first().map_or("list", String::as_str);
    if action == "list" && rest.len() <= 1 {
        let runtime =
            CliModelRuntime::open_with_env(agent_dir, env.clone()).unwrap_or_else(|_| CliModelRuntime::empty());
        let providers: Vec<serde_json::Value> =
            runtime.get_providers().into_iter().map(|p| serde_json::json!({ "id": p.id, "name": p.name })).collect();
        return Ok(serde_json::Value::Array(providers));
    }
    if action == "import"
        && let Some(path_arg) = rest.get(1)
        && rest.len() == 2
    {
        let full = if Path::new(path_arg).is_absolute() { PathBuf::from(path_arg) } else { cwd.join(path_arg) };
        let raw = std::fs::read_to_string(&full).map_err(|e| format!("Cannot read {}: {e}", full.display()))?;
        let parsed: serde_json::Value = serde_json::from_str(&raw).map_err(|e| format!("Invalid JSON: {e}"))?;
        return import_providers(agent_dir, &parsed).await;
    }
    Err("Usage: provider list | import <models.json>".to_owned())
}

async fn run_app_command(agent_dir: &Path, rest: &[String]) -> Result<serde_json::Value, String> {
    let action = rest.first().map_or("help", String::as_str);
    if action == "help" {
        let query = if rest.len() > 1 { rest[1..].join(" ") } else { "overview".to_owned() };
        let help = read_aiden_help(&query);
        return match help.get("error").and_then(serde_json::Value::as_str) {
            Some(error) => Err(error.to_owned()),
            None => Ok(help),
        };
    }
    let controls = CliAppControls::new(agent_dir);
    if action == "status" && rest.len() == 1 {
        let mut out = Vec::with_capacity(CLI_APP_TOPICS.len());
        for topic in CLI_APP_TOPICS {
            out.push(controls.snapshot(topic).await?);
        }
        return Ok(serde_json::Value::Array(out));
    }
    if action == "get" && rest.len() == 2 && CLI_APP_TOPICS.contains(&rest[1].as_str()) {
        return controls.snapshot(&rest[1]).await;
    }
    if action == "set" && (4..=5).contains(&rest.len()) {
        let control = &rest[1];
        let raw_val = &rest[2];
        let revision = &rest[3];
        let op_id = rest.get(4).cloned().unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let value = match raw_val.as_str() {
            "true" => serde_json::Value::Bool(true),
            "false" => serde_json::Value::Bool(false),
            other => serde_json::Value::String(other.to_owned()),
        };
        return controls
            .apply(&serde_json::json!({
                "control": control,
                "value": value,
                "expectedRevision": revision,
                "operationId": op_id,
            }))
            .await;
    }
    Err("Usage: aiden app help [query] | status | get <topic> | set <control> <value> <revision> [operation-id]"
        .to_owned())
}

fn run_settings_command(agent_dir: &Path, rest: &[String]) -> Result<serde_json::Value, String> {
    let action = rest.first().map_or("show", String::as_str);
    match action {
        "show" | "get" | "status" if rest.len() <= 1 => {
            let settings = read_aiden_settings(agent_dir)?;
            let raw =
                read_json::<serde_json::Value>(&agent_dir.join("aiden.json"))?.unwrap_or_else(|| serde_json::json!({}));
            Ok(serde_json::json!({
                "memoryEnabled": settings.memory_enabled,
                "skillsEnabled": settings.skills_enabled,
                "appControlPolicy": settings.app_control_policy.map(|p| p.as_str()),
                "webSearchEnabled": raw.get("webSearchEnabled").and_then(serde_json::Value::as_bool),
                "cacheWarmingEnabled": raw.get("cacheWarmingEnabled").and_then(serde_json::Value::as_bool),
                "longPromptCacheRetention": raw.get("longPromptCacheRetention").and_then(serde_json::Value::as_bool),
                "scheduledTasksEnabled": raw.get("scheduledTasksEnabled").and_then(serde_json::Value::as_bool),
            }))
        }
        _ => Err("Usage: aiden settings show".to_owned()),
    }
}

async fn resolve_telegram_token(agent_dir: &Path, env: &EnvSnapshot) -> Result<Option<String>, String> {
    if let Some(env_token) = env.get("AIDEN_TELEGRAM_TOKEN").map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(Some(env_token.to_owned()));
    }
    InsightCredentials::new(agent_dir).read("telegram").await
}

async fn run_telegram_command(
    agent_dir: &Path,
    cwd: &Path,
    rest: &[String],
    env: &EnvSnapshot,
) -> Result<serde_json::Value, String> {
    const TELEGRAM_USAGE: &str = "Usage: telegram status|connect|configure <settings.json>|disable|disconnect (stop serve before changing configuration)";
    let file = agent_dir.join("telegram.json");
    let action = rest.first().map_or("status", String::as_str);
    if action == "status" && rest.len() <= 1 {
        let settings = read_json::<TelegramAppSettings>(&file)?.unwrap_or_default();
        let has_token = resolve_telegram_token(agent_dir, env).await?.is_some();
        let mut out = serde_json::to_value(&settings).map_err(|e| e.to_string())?;
        if let Some(obj) = out.as_object_mut() {
            obj.insert("hasToken".to_owned(), serde_json::Value::Bool(has_token));
        }
        return Ok(out);
    }
    let mut lease = acquire_lease(&agent_dir.join("serve"), false, None)?;
    let outcome = async {
        match action {
            "disable" if rest.len() == 1 => {
                let mut current = read_json::<TelegramAppSettings>(&file)?.unwrap_or_default();
                current.telegram_enabled = Some(false);
                atomic_json(&file, &current)?;
                Ok(serde_json::json!({ "enabled": false }))
            }
            "disconnect" if rest.len() == 1 => {
                let disabled = TelegramAppSettings { telegram_enabled: Some(false), ..TelegramAppSettings::default() };
                atomic_json(&file, &disabled)?;
                InsightCredentials::new(agent_dir).delete("telegram").await?;
                Ok(serde_json::json!({ "disconnected": true }))
            }
            "connect" if rest.len() == 1 => {
                let token = env
                    .get("AIDEN_TELEGRAM_TOKEN")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .ok_or_else(|| "Set AIDEN_TELEGRAM_TOKEN for this explicit connection check.".to_owned())?;
                let tok_for_resolver = token.clone();
                let resolver: TokenResolver = Arc::new(move || {
                    let t = tok_for_resolver.clone();
                    Box::pin(async move { Some(t) })
                });
                let mut transport = HttpTelegramTransport::new(resolver);
                if let Some(base) = env.get("AIDEN_TELEGRAM_API_BASE").map(str::trim).filter(|s| !s.is_empty()) {
                    transport = transport.with_base_url(base.to_owned());
                }
                let api = TelegramBotApi::new(Arc::new(transport), None, None);
                let bot = api.get_me(None).await.map_err(|e| e.to_string())?;
                InsightCredentials::new(agent_dir).write("telegram", &token).await?;
                Ok(serde_json::json!({ "username": bot.username, "connected": true }))
            }
            "configure" if rest.len() == 2 => {
                let full = if Path::new(&rest[1]).is_absolute() { PathBuf::from(&rest[1]) } else { cwd.join(&rest[1]) };
                let raw = std::fs::read_to_string(&full).map_err(|e| format!("Cannot read {}: {e}", full.display()))?;
                let parsed: TelegramAppSettings =
                    serde_json::from_str(&raw).map_err(|e| format!("Invalid JSON: {e}"))?;
                let Some(enabled) = parsed.telegram_enabled else {
                    return Err(
                        "Provide telegramEnabled, telegramAllowedUserId, telegramWorkspaceId, telegramProviderId and telegramModel."
                            .to_owned(),
                    );
                };
                let Some(allowed_user_id) = parsed.telegram_allowed_user_id.filter(|&id| id > 0) else {
                    return Err(
                        "Provide telegramEnabled, telegramAllowedUserId, telegramWorkspaceId, telegramProviderId and telegramModel."
                            .to_owned(),
                    );
                };
                let Some(workspace_id) = parsed.telegram_workspace_id.filter(|s| !s.trim().is_empty()) else {
                    return Err(
                        "Provide telegramEnabled, telegramAllowedUserId, telegramWorkspaceId, telegramProviderId and telegramModel."
                            .to_owned(),
                    );
                };
                let Some(provider_id) = parsed.telegram_provider_id.filter(|s| !s.trim().is_empty()) else {
                    return Err(
                        "Provide telegramEnabled, telegramAllowedUserId, telegramWorkspaceId, telegramProviderId and telegramModel."
                            .to_owned(),
                    );
                };
                let Some(model) = parsed.telegram_model.filter(|s| !s.trim().is_empty()) else {
                    return Err(
                        "Provide telegramEnabled, telegramAllowedUserId, telegramWorkspaceId, telegramProviderId and telegramModel."
                            .to_owned(),
                    );
                };
                let workspaces = load_cli_workspaces(agent_dir)?;
                let ws = workspaces.into_iter().find(|w| w.id == workspace_id);
                let Some(workspace) = ws else {
                    return Err("Select a registered workspace with explicitly granted full access.".to_owned());
                };
                if access_for(agent_dir, Path::new(&workspace.folder_path)) != WorkspaceAccess::Full {
                    return Err("Select a registered workspace with explicitly granted full access.".to_owned());
                }
                let runtime = CliModelRuntime::open_with_env(agent_dir, env.clone())?;
                if runtime.get_model(&provider_id, &model).is_none() {
                    return Err("The provider/model is unavailable.".to_owned());
                }
                let normalized = TelegramAppSettings {
                    telegram_enabled: Some(enabled),
                    telegram_allowed_user_id: Some(allowed_user_id),
                    telegram_workspace_id: Some(workspace_id),
                    telegram_provider_id: Some(provider_id),
                    telegram_model: Some(model),
                    ..TelegramAppSettings::default()
                };
                atomic_json(&file, &normalized)?;
                serde_json::to_value(&normalized).map_err(|e| e.to_string())
            }
            _ => Err(TELEGRAM_USAGE.to_owned()),
        }
    }
    .await;
    lease.release();
    outcome
}

fn run_extensions_command(agent_dir: &Path, rest: &[String]) -> Result<serde_json::Value, String> {
    let action = rest.first().map_or("list", String::as_str);
    if action != "list" || rest.len() > 1 {
        return Err("Usage: aiden extensions list".to_owned());
    }
    let dir = agent_dir.join("extensions");
    let mut entries = Vec::new();
    if let Ok(read_dir) = std::fs::read_dir(&dir) {
        for entry in read_dir.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                entries.push(serde_json::json!({ "name": name, "path": entry.path().to_string_lossy() }));
            }
        }
    }
    Ok(serde_json::Value::Array(entries))
}

fn aiden_to_serde(value: &Value) -> Result<serde_json::Value, String> {
    serde_json::from_str(&aiden_json::to_string(value)).map_err(|e| e.to_string())
}

fn run_web_search_command(agent_dir: &Path, cwd: &Path, rest: &[String]) -> Result<serde_json::Value, String> {
    let file = agent_dir.join("web-search.json");
    let action = rest.first().map_or("show", String::as_str);
    match action {
        "show" if rest.len() <= 1 => {
            let raw_val = match std::fs::read_to_string(&file) {
                Ok(text) => aiden_json::parse(&text).map_err(|e| format!("Invalid JSON in web-search.json: {e}"))?,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Value::Null,
                Err(err) => return Err(format!("Cannot read {}: {err}", file.display())),
            };
            let normalized = normalize_web_search_settings(&raw_val)?;
            aiden_to_serde(&normalized.to_value())
        }
        "import" if rest.len() == 2 => {
            let full = if Path::new(&rest[1]).is_absolute() { PathBuf::from(&rest[1]) } else { cwd.join(&rest[1]) };
            let raw = std::fs::read_to_string(&full).map_err(|e| format!("Cannot read {}: {e}", full.display()))?;
            let parsed = aiden_json::parse(&raw).map_err(|e| format!("Invalid JSON: {e}"))?;
            let normalized = normalize_web_search_settings(&parsed)?;
            let out = aiden_to_serde(&normalized.to_value())?;
            atomic_json(&file, &out)?;
            Ok(out)
        }
        _ => Err("Usage: web-search show | import <settings.json>".to_owned()),
    }
}

fn read_regular_file_capped(path: &Path, max_bytes: usize, label: &str) -> Result<Vec<u8>, String> {
    let mut open_opts = OpenOptions::new();
    open_opts.read(true);
    #[cfg(unix)]
    open_opts.custom_flags(if cfg!(target_os = "linux") { 0o400000 } else { 0x0100 }); // O_NOFOLLOW
    let file = open_opts.open(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    let meta = file.metadata().map_err(|e| format!("Cannot stat {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{label} must be a regular file."));
    }
    if meta.len() > max_bytes as u64 {
        return Err(format!("{label} exceeds the maximum allowed size ({max_bytes} bytes)."));
    }
    let mut buf = Vec::new();
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    if buf.len() > max_bytes {
        return Err(format!("{label} exceeds the maximum allowed size ({max_bytes} bytes)."));
    }
    Ok(buf)
}

async fn run_speech_command(agent_dir: &Path, cwd: &Path, rest: &[String]) -> Result<serde_json::Value, String> {
    const SPEECH_USAGE: &str =
        "Usage: speech status|download <id>|select <id>|delete <id>|transcribe <pcm16-file> <model-id>";
    let mut lease = acquire_lease(&agent_dir.join("serve"), false, None)?;
    let speech = CliSpeech::new(agent_dir);
    let outcome = async {
        let action = rest.first().map_or("status", String::as_str);
        match action {
            "status" if rest.len() <= 1 => Ok(speech.status().await),
            "download" if rest.len() == 2 => speech.download(&rest[1]).await,
            "select" if rest.len() == 2 => speech.select(&rest[1]).await,
            "delete" if rest.len() == 2 => speech.delete(&rest[1]).await,
            "transcribe" if rest.len() == 3 => {
                let full = if Path::new(&rest[1]).is_absolute() { PathBuf::from(&rest[1]) } else { cwd.join(&rest[1]) };
                let bytes = read_regular_file_capped(&full, AIDEN_REMOTE_MAX_PCM16_BYTES, "Audio recording")?;
                let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
                validate_aiden_remote_pcm16_base64(&encoded).map_err(|e| e.to_string())?;
                speech.transcribe(&rest[2], &encoded).await
            }
            _ => Err(SPEECH_USAGE.to_owned()),
        }
    }
    .await;
    speech.stop().await;
    lease.release();
    outcome
}

fn project_workspace_file_index(index: WorkspaceFileIndex) -> serde_json::Value {
    let entries: Vec<serde_json::Value> = index
        .entries
        .into_iter()
        .map(|entry| {
            let kind = match entry.kind {
                WorkspaceFileKind::File => "file",
                WorkspaceFileKind::Directory => "directory",
                WorkspaceFileKind::Symlink => "symlink",
            };
            let mut obj = serde_json::Map::new();
            obj.insert("path".to_owned(), serde_json::Value::String(entry.path));
            obj.insert("name".to_owned(), serde_json::Value::String(entry.name));
            obj.insert("parentPath".to_owned(), serde_json::Value::String(entry.parent_path));
            obj.insert("depth".to_owned(), serde_json::json!(entry.depth));
            obj.insert("kind".to_owned(), serde_json::Value::String(kind.to_owned()));
            obj.insert("symbolic".to_owned(), serde_json::Value::Bool(entry.symbolic));
            if let Some(size) = entry.size {
                obj.insert("size".to_owned(), serde_json::json!(size));
            }
            if let Some(mtime) = entry.modified_at {
                obj.insert("modifiedAt".to_owned(), serde_json::json!(mtime));
            }
            serde_json::Value::Object(obj)
        })
        .collect();
    serde_json::json!({
        "entries": entries,
        "truncated": index.truncated,
        "skippedDirectories": index.skipped_directories,
    })
}

fn project_workspace_file_document(doc: WorkspaceFileDocument) -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    obj.insert("path".to_owned(), serde_json::Value::String(doc.path));
    obj.insert("content".to_owned(), serde_json::Value::String(doc.content));
    obj.insert("size".to_owned(), serde_json::json!(doc.size));
    obj.insert("modifiedAt".to_owned(), serde_json::json!(doc.modified_at));
    obj.insert("version".to_owned(), serde_json::Value::String(doc.version));
    if let Some(warning) = doc.warning {
        obj.insert("warning".to_owned(), serde_json::Value::String(warning));
    }
    serde_json::Value::Object(obj)
}

fn run_files_command(cwd: &Path, rest: &[String]) -> Result<serde_json::Value, String> {
    if rest.is_empty() || (rest.len() == 1 && rest[0] == "list") {
        let index = list_workspace_files(cwd).map_err(|e| e.to_string())?;
        return Ok(project_workspace_file_index(index));
    }
    if rest.len() == 2 && rest[0] == "read" {
        let doc = read_workspace_file(cwd, &rest[1], None, None).map_err(|e| e.to_string())?;
        return Ok(project_workspace_file_document(doc));
    }
    Err("Usage: files list | read <relative-path>".to_owned())
}

fn run_git_command(cwd: &Path, rest: &[String], env: &EnvSnapshot) -> Result<serde_json::Value, String> {
    const GIT_USAGE: &str = "Usage: git status | review | branches | worktrees";
    if rest.len() > 1 {
        return Err(GIT_USAGE.to_owned());
    }
    let action = rest.first().map_or("status", String::as_str);
    let clock = Arc::new(SystemClock::new());
    let platform = if cfg!(target_os = "macos") { ExecPlatform::Darwin } else { ExecPlatform::Linux };
    let git = GitService::new(GitServiceOptions {
        git_binary: None,
        max_buffer_bytes: None,
        read_timeout_ms: None,
        env: env.clone(),
        platform,
        clock: clock.clone(),
        resolver: Arc::new(GitExecutableResolver::system(clock)),
    });
    match action {
        "status" => aiden_to_serde(&git.info(cwd, None).map_err(|e| e.to_string())?.to_value()),
        "review" => aiden_to_serde(&git.review(cwd, None).map_err(|e| e.to_string())?.to_value()),
        "branches" => aiden_to_serde(&git.branches(cwd, None).map_err(|e| e.to_string())?.to_value()),
        "worktrees" => {
            let list = git.worktrees(cwd, None).map_err(|e| e.to_string())?;
            let projected: Vec<serde_json::Value> = list
                .into_iter()
                .map(|wt| {
                    serde_json::json!({
                        "path": wt.path.to_string_lossy(),
                        "head": wt.head,
                        "branch": wt.branch,
                        "bare": wt.bare,
                        "detached": wt.detached,
                        "current": wt.current,
                    })
                })
                .collect();
            Ok(serde_json::Value::Array(projected))
        }
        _ => Err(GIT_USAGE.to_owned()),
    }
}

const MAX_SESSION_SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;

/// Takes a capped (<= 64 MiB), regular-file, mtime+size-verified UTF-8 snapshot of `source`
/// (`snapshot` in `packages/cli/src/session-import.ts`).
fn read_verified_session_snapshot(source: &Path) -> Result<String, String> {
    let mut file = std::fs::File::open(source).map_err(|e| format!("Cannot read {}: {e}", source.display()))?;
    let before = file.metadata().map_err(|e| format!("Cannot stat {}: {e}", source.display()))?;
    if !before.is_file() || before.len() > MAX_SESSION_SNAPSHOT_BYTES as u64 {
        return Err("Import requires a regular file of at most 64 MiB.".to_owned());
    }
    let mut text = String::new();
    file.read_to_string(&mut text).map_err(|e| format!("Cannot read {}: {e}", source.display()))?;
    let after = file.metadata().map_err(|e| format!("Cannot stat {}: {e}", source.display()))?;
    let before_mtime = before.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    let after_mtime = after.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    if before.len() != after.len() || before_mtime != after_mtime {
        return Err("The source changed while being read. Retry when its writer is idle.".to_owned());
    }
    Ok(text)
}

fn export_session_via_private_snapshot(agent_dir: &Path, source: &Path, target: &Path) -> Result<(), String> {
    let snapshot_text = read_verified_session_snapshot(source)?;
    let staging = agent_dir.join("import-staging").join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
    std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    let snapshot_path = staging.join("snapshot.jsonl");
    let res = (|| -> Result<(), String> {
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&snapshot_path)
            .map_err(|e| e.to_string())?;
        out.write_all(snapshot_text.as_bytes()).map_err(|e| e.to_string())?;
        drop(out);
        let manager = SessionManager::open(&snapshot_path)?;
        export_session(&manager, target)
    })();
    let _cleanup = std::fs::remove_dir_all(&staging);
    res
}

async fn dispatch_v06(agent_dir: &Path, cwd: &Path, argv: &[String], env: &EnvSnapshot) -> Result<i32, String> {
    let cmd = argv.first().map_or("", String::as_str);
    let rest = if argv.len() > 1 { &argv[1..] } else { &[] };
    match cmd {
        "serve" => run_serve_command(agent_dir, rest, env).await,
        "service" => {
            let host = system_host_with_env(env)?;
            let rest_refs: Vec<&str> = rest.iter().map(String::as_str).collect();
            service_command(
                agent_dir,
                &rest_refs,
                &host,
                ServiceCommandOptions { env: Some(env.clone()), ..ServiceCommandOptions::default() },
            )
            .await?;
            Ok(0)
        }
        "telemetry" => {
            let ctx = telemetry_context(agent_dir, env);
            let rest_refs: Vec<&str> = rest.iter().map(String::as_str).collect();
            let report = telemetry_command(agent_dir, &rest_refs, &ctx).await?;
            write_pretty_aiden(&report.to_value())?;
            Ok(0)
        }
        "remote" => run_remote_command(agent_dir, rest, env).await,
        "apps" => run_apps_command(agent_dir, rest, env).await,
        "workspace" => {
            let val = workspace_admin_command(agent_dir, rest, env).await?;
            write_pretty_serde(&val)?;
            Ok(0)
        }
        "schedule" => {
            let val = schedule_admin_command(agent_dir, rest, env).await?;
            write_pretty_serde(&val)?;
            Ok(0)
        }
        "hooks" => {
            let is_interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
            let val = hooks_admin_command(agent_dir, rest, is_interactive, env).await?;
            write_pretty_serde(&val)?;
            Ok(0)
        }
        "bots" => {
            let daemon_args = bots_args_for_daemon(rest, cwd);
            let val = remote_daemon_command(agent_dir, "bots", &daemon_args, env).await.map_err(|e| e.message)?;
            write_pretty_serde(&val)?;
            Ok(0)
        }
        "auth" => {
            let val = run_auth_command(agent_dir, rest, env).await?;
            write_pretty_serde(&val)?;
            Ok(0)
        }
        "provider" => {
            let val = run_provider_command(agent_dir, cwd, rest, env).await?;
            write_pretty_serde(&val)?;
            Ok(0)
        }
        "mcp" => {
            let (val, warnings) = mcp_command_with_warnings(agent_dir, rest).await?;
            for warning in warnings {
                eprintln!("{warning}");
            }
            write_pretty_serde(&val)?;
            Ok(0)
        }
        "settings" => {
            let val = run_settings_command(agent_dir, rest)?;
            write_pretty_serde(&val)?;
            Ok(0)
        }
        "telegram" => {
            let val = run_telegram_command(agent_dir, cwd, rest, env).await?;
            write_pretty_serde(&val)?;
            Ok(0)
        }
        "extensions" => {
            let val = run_extensions_command(agent_dir, rest)?;
            write_pretty_serde(&val)?;
            Ok(0)
        }
        "app" => {
            let val = run_app_command(agent_dir, rest).await?;
            write_pretty_serde(&val)?;
            Ok(0)
        }
        "catalog" => {
            let val = catalog_command(agent_dir, rest, None).await?;
            write_pretty_serde(&val)?;
            Ok(0)
        }
        "web-search" => {
            let val = run_web_search_command(agent_dir, cwd, rest)?;
            write_pretty_serde(&val)?;
            Ok(0)
        }
        "search" => {
            let val = search_sessions(agent_dir, &rest.join(" "))?;
            write_pretty_serde(&val)?;
            Ok(0)
        }
        "import" => {
            let Some(source) = rest.first() else {
                return Err("Provide an Aiden export or session journal.".to_owned());
            };
            let full = if Path::new(source).is_absolute() { PathBuf::from(source) } else { cwd.join(source) };
            let val = import_session(agent_dir, cwd, &full)?;
            write_pretty_serde(&val)?;
            Ok(0)
        }
        "export" => {
            let Some(source) = rest.first() else {
                return Err("Usage: export <session.jsonl> [output.aiden-chat.json]".to_owned());
            };
            let full = std::fs::canonicalize(if Path::new(source).is_absolute() {
                PathBuf::from(source)
            } else {
                cwd.join(source)
            })
            .map_err(|e| e.to_string())?;
            let target = match rest.get(1) {
                Some(out) => {
                    if Path::new(out).is_absolute() {
                        PathBuf::from(out)
                    } else {
                        cwd.join(out)
                    }
                }
                None => PathBuf::from(format!("{}.aiden-chat.json", full.display())),
            };
            export_session_via_private_snapshot(agent_dir, &full, &target)?;
            write_pretty_serde(&serde_json::json!({ "output": target.to_string_lossy() }))?;
            Ok(0)
        }
        "speech" => {
            let val = run_speech_command(agent_dir, cwd, rest).await?;
            write_pretty_serde(&val)?;
            Ok(0)
        }
        "files" => {
            let val = run_files_command(cwd, rest)?;
            write_pretty_serde(&val)?;
            Ok(0)
        }
        "git" => {
            let val = run_git_command(cwd, rest, env)?;
            write_pretty_serde(&val)?;
            Ok(0)
        }
        "worktree" => {
            let val = worktree_command(agent_dir, cwd, rest)?;
            write_pretty_serde(&val)?;
            Ok(0)
        }
        "help" => {
            write_stdout_line(CLI_COMMAND_HELP)?;
            Ok(0)
        }
        other => Err(unknown_command_message(Some(other))),
    }
}

fn run_legacy(argv: &[String], env: &EnvSnapshot) -> ExitCode {
    let args = match parse_args(argv) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    let paths = match resolve_paths(&args, env) {
        Ok(paths) => paths,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    if args.command == "status" {
        print!("{}", status_text(&paths, &RealHost));
        return ExitCode::SUCCESS;
    }
    let runtime = aiden_remote_server::server::RemoteRuntime::default();
    let runtime = match runtime.get() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("Aiden could not start: {error}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(async {
        match args.command.as_str() {
            "pair" => pair_legacy(&args, &paths, env).await,
            "revoke" => revoke_legacy(&args, &paths, env).await,
            _ => serve_legacy(&args, &paths, env).await,
        }
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

/// The process entry point.
pub fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();

    // 1. Static zero-analytics fast path (`--version`, `-v`, `-V`, `version`, `help`, `--help`, `-h`, empty).
    if let Some(answer) = static_answer(&argv) {
        if let Err(err) = write_stdout_line(&answer) {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
        let _ignored = std::io::stdout().flush();
        return ExitCode::SUCCESS;
    }

    let env = EnvSnapshot::capture_all();

    // 2. Backwards-compatible v0.1/v0.2 legacy entry points (`pair`, `status`, `revoke`, `serve --profile-dir`).
    if is_legacy_invocation(&argv) {
        return run_legacy(&argv, &env);
    }

    // 3. Deleted working directory guard (`packages/cli/src/cli-runtime.ts`).
    let cwd = match std::env::current_dir() {
        Ok(dir) => dir,
        Err(_) => {
            eprintln!("{DELETED_WORKING_DIRECTORY_MESSAGE}");
            return ExitCode::FAILURE;
        }
    };

    // 4. Reject unknown commands before any migration touches `agentDir`.
    let first = argv.first().map(String::as_str);
    if !first.is_some_and(is_known_v06_command) {
        eprintln!("{}", unknown_command_message(first));
        return ExitCode::FAILURE;
    }

    // 5. Resolve `agentDir` and run idempotent legacy config migrations.
    let agent_dir = resolve_cli_agent_dir(&env);
    if let Err(err) = migrate_cli_azure_config(&agent_dir, Some(&cwd)) {
        eprintln!("{err}");
        return ExitCode::FAILURE;
    }
    let mut mcp_stderr = String::new();
    if let Err(err) = migrate_aiden_mcp_config(&agent_dir, &mut mcp_stderr) {
        eprintln!("aiden: MCP migration deferred ({err})");
    } else if !mcp_stderr.is_empty() {
        eprint!("{mcp_stderr}");
    }

    let runtime = aiden_remote_server::server::RemoteRuntime::default();
    let runtime = match runtime.get() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("Aiden could not start: {error}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(dispatch_v06(&agent_dir, &cwd, &argv, &env));
    let _ignored = std::io::stdout().flush();
    let _ignored = std::io::stderr().flush();
    match result {
        Ok(code) => ExitCode::from(u8::try_from(code.clamp(0, 255)).unwrap_or(1)),
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn revoke_takes_the_device_id_before_its_flags() {
        let args = parse_args(&argv(&["revoke", "device-1", "--profile-dir", "/tmp/p"])).unwrap();
        assert_eq!(args.device_id.as_deref(), Some("device-1"));
        assert_eq!(args.profile_dir.as_deref(), Some("/tmp/p"));
        assert_eq!(parse_args(&argv(&["revoke"])).unwrap_err(), "Provide a paired device id.");
        assert_eq!(
            parse_args(&argv(&["revoke", "--profile-dir", "/tmp/p"])).unwrap_err(),
            "Provide a paired device id."
        );
        assert_eq!(parse_args(&argv(&["serve"])).unwrap().device_id, None);
    }

    #[test]
    fn static_answer_handles_help_and_version_without_touching_state() {
        assert_eq!(static_answer(&argv(&[])).as_deref(), Some(CLI_COMMAND_HELP));
        assert_eq!(static_answer(&argv(&["help"])).as_deref(), Some(CLI_COMMAND_HELP));
        assert_eq!(static_answer(&argv(&["--help"])).as_deref(), Some(CLI_COMMAND_HELP));
        assert_eq!(static_answer(&argv(&["-h"])).as_deref(), Some(CLI_COMMAND_HELP));
        let expected_ver = format!("{}\n", env!("CARGO_PKG_VERSION"));
        assert_eq!(static_answer(&argv(&["--version"])).as_deref(), Some(expected_ver.as_str()));
        assert_eq!(static_answer(&argv(&["-v"])).as_deref(), Some(expected_ver.as_str()));
        assert_eq!(static_answer(&argv(&["-V"])).as_deref(), Some(expected_ver.as_str()));
        assert_eq!(static_answer(&argv(&["version"])).as_deref(), Some(expected_ver.as_str()));
        assert_eq!(static_answer(&argv(&["serve", "--help"])), None);
        assert_eq!(static_answer(&argv(&["telemetry", "status"])), None);
    }

    #[test]
    fn legacy_detection_preserves_profile_dir_and_top_level_pair_status_revoke() {
        assert!(is_legacy_invocation(&argv(&["pair"])));
        assert!(is_legacy_invocation(&argv(&["status", "--profile-dir", "/tmp/p"])));
        assert!(is_legacy_invocation(&argv(&["revoke", "dev-1"])));
        assert!(is_legacy_invocation(&argv(&["serve", "--profile-dir", "/tmp/p"])));
        assert!(!is_legacy_invocation(&argv(&["serve"])));
        assert!(!is_legacy_invocation(&argv(&["serve", "--no-remote", "--no-pair"])));
        assert!(!is_legacy_invocation(&argv(&["serve", "status"])));
        assert!(!is_legacy_invocation(&argv(&["remote", "revoke", "dev-1"])));
    }
}
