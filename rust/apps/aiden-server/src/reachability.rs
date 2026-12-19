//! Reachability checks, Tailscale diagnostics, setup messages, and startup pairing warm-up
//! (`packages/cli/src/reachability.ts`, `tailscale-setup-message.ts`, and the network/pairing
//! helpers used by `service.ts`).

use std::collections::BTreeMap;
use std::io::{IsTerminal as _, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use aiden_core::{Clock as _, EnvSnapshot, SystemClock};
use aiden_json::Value;
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::tailscale::controller::ResolveBinaryFn;
use aiden_remote_server::tailscale::{
    ConnectionStatus, ControllerOptions, SystemTailscaleRunner, TailscaleCommandExecutor, TailscaleCommandRunner,
    TailscaleController, aiden_tailscale_funnel_on_443,
};
use tokio::io::AsyncReadExt as _;
use tokio_util::sync::CancellationToken;

use crate::serve_lifetime;

/// How long `remote check` and the install question wait for Tailscale before treating it as not answering.
pub const TAILSCALE_FACTS_TIMEOUT_MS: u64 = 10_000;

const ADMIN_DNS_URL: &str = "https://login.tailscale.com/admin/dns";
const PAIR_TAILSCALE_AGAIN: &str = "then run `aiden remote pair tailscale`.";
const POLL_MS: u64 = 2_000;
const QUIET_ZONE: usize = 4;
const QR_BLACK: u8 = 16;
const QR_WHITE: u8 = 231;
const ANSI_RESET: &str = "\x1b[0m";

/// Who can reach this server: the local network only, Tailscale only, or both (`RemoteNetwork`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteNetwork {
    /// Local network only (`local`).
    Local,
    /// Tailscale only (`tailscale`).
    Tailscale,
    /// Both local network and Tailscale (`both`).
    Both,
}

/// All valid network choices in canonical order.
pub const REMOTE_NETWORKS: [RemoteNetwork; 3] = [RemoteNetwork::Local, RemoteNetwork::Tailscale, RemoteNetwork::Both];

impl RemoteNetwork {
    /// Wire/CLI spelling (`local`, `tailscale`, `both`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Tailscale => "tailscale",
            Self::Both => "both",
        }
    }

    /// Parse a CLI network choice.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "local" => Some(Self::Local),
            "tailscale" => Some(Self::Tailscale),
            "both" => Some(Self::Both),
            _ => None,
        }
    }

    /// Human-readable label (`NETWORK_LABEL` in `service.ts`).
    pub const fn label(self) -> &'static str {
        match self {
            Self::Local => "the local network only",
            Self::Tailscale => "Tailscale only",
            Self::Both => "the local network and Tailscale",
        }
    }

    /// Menu choice digit (`1`, `2`, `3`).
    pub const fn choice_digit(self) -> &'static str {
        match self {
            Self::Local => "1",
            Self::Tailscale => "2",
            Self::Both => "3",
        }
    }
}

/// What to do next for each Tailscale setup failure, naming the exact commands
/// (`tailscaleSetupMessage` in `packages/cli/src/tailscale-setup-message.ts`).
pub fn tailscale_setup_message(code: &str) -> Option<String> {
    match code {
        "tailscale_not_installed" => Some(format!(
            "Tailscale is not installed on this server. Install it (https://tailscale.com/download), sign in with `sudo tailscale up`, {PAIR_TAILSCALE_AGAIN}"
        )),
        "tailscale_not_connected" | "tailscale_status_unavailable" => Some(format!(
            "Tailscale is not signed in or not running on this server. Run `sudo tailscale up`, {PAIR_TAILSCALE_AGAIN}"
        )),
        "tailscale_https_unavailable" => Some(format!(
            "HTTPS certificates are off for this tailnet. Turn on HTTPS in the Tailscale admin console (DNS, HTTPS Certificates), {PAIR_TAILSCALE_AGAIN}"
        )),
        "tailscale_permission_denied" => Some(format!(
            "Tailscale refused to change Serve settings for this user. Run `sudo tailscale set --operator=$USER` once, {PAIR_TAILSCALE_AGAIN}"
        )),
        "tailscale_funnel_conflict" => Some(format!(
            "Tailscale Funnel is on for HTTPS port 443 on this computer, and Aiden will not put its private route behind a public Funnel. Turn that Funnel off, {PAIR_TAILSCALE_AGAIN}"
        )),
        "tailscale_route_conflict" => Some(
            "The Tailscale Serve path /api/aiden/v1 on this computer already points somewhere else, so Aiden left it unchanged. If it belongs to another Aiden install that is no longer running, run `aiden remote mode both`, then `aiden remote tailscale-review`, then `aiden remote tailscale-takeover <token>` with the token it prints; otherwise remove that route yourself (`tailscale serve status` shows it). Then run `aiden remote pair tailscale`."
                .to_owned(),
        ),
        "tailscale_route_live" => Some(
            "Another running Aiden install owns the Tailscale Serve path /api/aiden/v1 on this computer. Stop it (or pair through it) before pairing this server over Tailscale."
                .to_owned(),
        ),
        "tailscale_reconciliation_required" => Some(format!(
            "A previous Tailscale route change did not report its outcome. Run `aiden remote tailscale-reconcile`, {PAIR_TAILSCALE_AGAIN}"
        )),
        "tailscale_route_outcome_unknown"
        | "tailscale_route_verification_failed"
        | "tailscale_route_recovery_failed" => Some(format!(
            "Tailscale did not confirm Aiden's route change, so Aiden saved nothing. Run `aiden remote tailscale-reconcile` to check what Tailscale did, {PAIR_TAILSCALE_AGAIN}"
        )),
        "tailscale_route_busy" => Some(format!(
            "Another Aiden install on this computer is changing the Tailscale route right now. Wait a moment, {PAIR_TAILSCALE_AGAIN}"
        )),
        "tailscale_ownership_commit_failed" => Some(format!(
            "Aiden could not save its Tailscale route settings, so it put the route back as it was. Check that Aiden's data folder is writable, {PAIR_TAILSCALE_AGAIN}"
        )),
        "tailscale_status_invalid" | "tailscale_status_invalid_response" => Some(format!(
            "Tailscale gave an answer Aiden could not read. Check that `tailscale status` works and Tailscale is up to date, {PAIR_TAILSCALE_AGAIN}"
        )),
        _ => None,
    }
}

/// Maps a bare `tailscale_*` error code to a user-facing next step (`withTailscaleSetupMessage`).
pub fn with_tailscale_setup_message(message: &str) -> String {
    if let Some(setup) = tailscale_setup_message(message) {
        return setup;
    }
    let is_bare_code = message.starts_with("tailscale_")
        && message.len() > "tailscale_".len()
        && message.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    if is_bare_code {
        return format!(
            "Tailscale setup did not finish ({message}). `aiden remote check` shows which step is missing; pairing over the local network (`aiden remote pair lan`) still works."
        );
    }
    message.to_owned()
}

/// Minimal Remote status returned by the transport service (`setRemoteNetwork`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteTransportStatus {
    /// `"lan"`, `"tailscale"`, or `"both"`.
    pub connection_mode: String,
    /// Whether Aiden's Tailscale Serve route is currently connected.
    pub tailscale_connected: bool,
    /// Last Tailscale error code, if any.
    pub tailscale_error_code: Option<String>,
}

/// Remote service methods needed by [`connect_tailscale_transport`] and [`set_remote_network`].
pub trait RemoteTransportService: Send + Sync {
    /// Current Remote status.
    fn status(&self) -> BoxFut<'_, Result<RemoteTransportStatus, String>>;
    /// Switch connection mode (`lan` | `tailscale` | `both`).
    fn set_connection_mode(&self, mode: &str) -> BoxFut<'_, Result<(), String>>;
    /// Connect Aiden's Tailscale Serve route.
    fn connect_tailscale(&self) -> BoxFut<'_, Result<(), String>>;
}

/// Tailscale node status source (`Pick<AidenRemoteTailscaleController, "status">`).
pub trait TailscaleStatusSource: Send + Sync {
    /// Inspect Tailscale connection status.
    fn status(&self) -> BoxFut<'_, ConnectionStatus>;
}

impl TailscaleStatusSource for Arc<TailscaleController> {
    fn status(&self) -> BoxFut<'_, ConnectionStatus> {
        Box::pin(async move { TailscaleController::status(self).await })
    }
}

/// Make Tailscale reachable, in `mode` when given, otherwise next to LAN
/// (`connectTailscaleTransport` in `packages/cli/src/remote.ts`).
pub async fn connect_tailscale_transport(
    service: &dyn RemoteTransportService,
    tailscale: &dyn TailscaleStatusSource,
    mode: Option<&str>,
) -> Result<(), String> {
    let before = service.status().await?;
    let target = match mode {
        Some(value) => value.to_owned(),
        None => {
            if before.connection_mode == "lan" {
                "both".to_owned()
            } else {
                before.connection_mode.clone()
            }
        }
    };
    if before.tailscale_connected && before.connection_mode == target {
        return Ok(());
    }
    if !before.tailscale_connected {
        let node = tailscale.status().await;
        let blocked = if !node.installed {
            Some("tailscale_not_installed".to_owned())
        } else if let Some(code) = node.error_code {
            Some(format!("tailscale_{code}"))
        } else if node.dns_name.is_none() {
            Some("tailscale_not_connected".to_owned())
        } else if node.https_available != Some(true) {
            Some("tailscale_https_unavailable".to_owned())
        } else {
            None
        };
        if let Some(code) = blocked {
            return Err(with_tailscale_setup_message(&code));
        }
    }
    let changed = before.connection_mode != target;
    let attempt: Result<(), String> = async {
        if changed {
            service.set_connection_mode(&target).await?;
        }
        if !service.status().await?.tailscale_connected {
            service.connect_tailscale().await?;
        }
        if service.status().await?.tailscale_error_code.as_deref() == Some("permission_denied") {
            return Err("tailscale_permission_denied".to_owned());
        }
        Ok(())
    }
    .await;
    if let Err(error) = attempt {
        if changed {
            service.set_connection_mode(&before.connection_mode).await.ok();
        }
        return Err(with_tailscale_setup_message(&error));
    }
    Ok(())
}

/// Switch the server to `network` (`setRemoteNetwork` in `packages/cli/src/remote.ts`).
pub async fn set_remote_network(
    service: &dyn RemoteTransportService,
    tailscale: &dyn TailscaleStatusSource,
    network: RemoteNetwork,
) -> Result<RemoteTransportStatus, String> {
    if network == RemoteNetwork::Local {
        service.set_connection_mode("lan").await.map_err(|error| with_tailscale_setup_message(&error))?;
    } else {
        connect_tailscale_transport(service, tailscale, Some(network.as_str())).await?;
    }
    service.status().await
}

/// What this machine's Tailscale can do for the Aiden server, read without changing anything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TailscaleFacts {
    /// Tailscale binary is installed.
    pub installed: bool,
    /// Node is signed in and online with a DNS name.
    pub signed_in: bool,
    /// Normalized tailnet DNS name.
    pub dns_name: Option<String>,
    /// HTTPS certificates are enabled for this tailnet.
    pub https_certificates: bool,
    /// Public Funnel is enabled on HTTPS port 443.
    pub funnel_on_443: bool,
    /// Linux only: Serve changes need root or the Tailscale operator.
    pub operator_needed: Option<bool>,
    /// Linux, not root, and Tailscale's settings could not be read.
    pub operator_unverified: Option<bool>,
    /// An exit node is on without local network access.
    pub exit_node_without_lan: Option<bool>,
    /// Tailscale did not answer in time.
    pub unresponsive: Option<bool>,
}

/// Host identity used to inspect Tailscale permissions (`TailscaleHost`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscaleHost {
    /// `"linux"`, `"darwin"`, `"win32"`, etc.
    pub platform: String,
    /// Current user id.
    pub uid: u32,
    /// Current username.
    pub user: String,
}

/// Current process platform name matching Node's `process.platform`.
pub fn current_node_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "windows") {
        "win32"
    } else {
        std::env::consts::OS
    }
}

/// Account identity resolved from the operating system's user database (`os.userInfo()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemUserInfo {
    /// Numeric user ID.
    pub uid: u32,
    /// Login username from the system account database.
    pub username: String,
    /// Account home directory from the system account database (independent of `HOME`).
    pub homedir: PathBuf,
}

/// Parse one colon-separated passwd line (`name:pw:uid:gid:gecos:dir:shell`) for `target_uid`.
pub fn parse_passwd_entry_for_uid(text: &str, target_uid: u32) -> Option<SystemUserInfo> {
    let uid_str = target_uid.to_string();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut fields = trimmed.split(':');
        let name = fields.next()?;
        let _pw = fields.next()?;
        let uid = fields.next()?;
        let _gid = fields.next()?;
        let _gecos = fields.next()?;
        let dir = fields.next()?;
        let _shell = fields.next()?;
        if uid == uid_str && !name.is_empty() && !dir.is_empty() {
            return Some(SystemUserInfo { uid: target_uid, username: name.to_owned(), homedir: PathBuf::from(dir) });
        }
    }
    None
}

/// Parse macOS `dscacheutil -q user -a uid <uid>` output for `target_uid`.
pub fn parse_dscacheutil_user_for_uid(text: &str, target_uid: u32) -> Option<SystemUserInfo> {
    let mut name: Option<String> = None;
    let mut uid: Option<u32> = None;
    let mut dir: Option<PathBuf> = None;
    let finish = |name: Option<String>, uid: Option<u32>, dir: Option<PathBuf>| -> Option<SystemUserInfo> {
        let found_uid = uid?;
        let username = name.filter(|s| !s.is_empty())?;
        let homedir = dir.filter(|p| !p.as_os_str().is_empty())?;
        (found_uid == target_uid).then_some(SystemUserInfo { uid: found_uid, username, homedir })
    };
    for line in text.lines() {
        if line.trim().is_empty() {
            if let Some(info) = finish(name.take(), uid.take(), dir.take()) {
                return Some(info);
            }
            continue;
        }
        if let Some(val) = line.strip_prefix("name: ") {
            name = Some(val.trim().to_owned());
        } else if let Some(val) = line.strip_prefix("uid: ") {
            uid = val.trim().parse::<u32>().ok();
        } else if let Some(val) = line.strip_prefix("dir: ") {
            dir = Some(PathBuf::from(val.trim()));
        }
    }
    finish(name, uid, dir)
}

/// Look up `uid` in the operating system's account database (equivalent to Node's `os.userInfo()`),
/// ignoring `HOME`, `USER`, and `LOGNAME` environment overrides. Fails if no entry exists.
#[cfg(unix)]
pub fn lookup_user_by_uid(uid: u32) -> Result<SystemUserInfo, String> {
    let uid_str = uid.to_string();
    #[cfg(target_os = "macos")]
    {
        match std::process::Command::new("/usr/bin/dscacheutil")
            .args(["-q", "user", "-a", "uid", &uid_str])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        {
            Ok(output) if output.status.success() => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                if let Some(info) = parse_dscacheutil_user_for_uid(&stdout, uid) {
                    return Ok(info);
                }
                return Err(format!("Cannot find a system account entry for uid {uid}."));
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => {}
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        for getent in ["/usr/bin/getent", "getent"] {
            match std::process::Command::new(getent)
                .args(["passwd", &uid_str])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
            {
                Ok(output) => {
                    if output.status.success() {
                        let stdout = String::from_utf8_lossy(&output.stdout);
                        if let Some(info) = parse_passwd_entry_for_uid(&stdout, uid) {
                            return Ok(info);
                        }
                    }
                    // `getent` exists and answered definitively (e.g. exit 2 = not found).
                    return Err(format!("Cannot find a system account entry for uid {uid}."));
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => break,
            }
        }
    }
    if let Ok(passwd) = std::fs::read_to_string("/etc/passwd")
        && let Some(info) = parse_passwd_entry_for_uid(&passwd, uid)
    {
        return Ok(info);
    }
    Err(format!("Cannot find a system account entry for uid {uid}."))
}

/// Look up the current user on non-Unix platforms.
#[cfg(not(unix))]
pub fn lookup_user_by_uid(uid: u32) -> Result<SystemUserInfo, String> {
    let env = EnvSnapshot::capture_all();
    let username = env
        .get("USERNAME")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("Cannot find a system account entry for uid {uid}."))?
        .to_owned();
    let homedir =
        aiden_profile::home_dir(&env).ok_or_else(|| format!("Cannot find a home directory for uid {uid}."))?;
    Ok(SystemUserInfo { uid, username, homedir })
}

/// Reads the local host identity for Tailscale checks from the OS account database (`systemTailscaleHost`).
pub fn system_tailscale_host() -> Result<TailscaleHost, String> {
    #[cfg(unix)]
    let uid = rustix::process::getuid().as_raw();
    #[cfg(not(unix))]
    let uid = 0;
    let info = lookup_user_by_uid(uid)?;
    Ok(TailscaleHost { platform: current_node_platform().to_owned(), uid: info.uid, user: info.username })
}

fn parse_json_object(text: &str) -> Option<aiden_json::Object> {
    match aiden_json::parse(text).ok()? {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

async fn read_tailscale_facts_now(
    runner: Option<Arc<dyn TailscaleCommandRunner>>,
    host: &TailscaleHost,
) -> TailscaleFacts {
    let controller = TailscaleController::new(runner.clone(), ControllerOptions::default());
    let status = controller.status().await;
    let Some(runner) = runner else {
        return TailscaleFacts {
            installed: false,
            signed_in: false,
            https_certificates: false,
            funnel_on_443: false,
            ..Default::default()
        };
    };
    if !status.installed {
        return TailscaleFacts {
            installed: false,
            signed_in: false,
            https_certificates: false,
            funnel_on_443: false,
            ..Default::default()
        };
    }
    let signed_in = status.dns_name.is_some()
        && !matches!(status.error_code.as_deref(), Some("not_connected" | "status_unavailable"));
    let funnel_on_443 = status.serve_status.as_ref().is_some_and(aiden_tailscale_funnel_on_443);
    let mut facts = TailscaleFacts {
        installed: true,
        signed_in,
        dns_name: status.dns_name,
        https_certificates: status.https_available == Some(true),
        funnel_on_443,
        operator_needed: None,
        operator_unverified: None,
        exit_node_without_lan: None,
        unresponsive: None,
    };
    let prefs = runner.run(&["debug", "prefs"]).await.ok().and_then(|stdout| parse_json_object(&stdout));
    if host.platform == "linux" {
        if host.uid == 0 {
            facts.operator_needed = Some(false);
        } else if let Some(ref record) = prefs {
            let operator = record.get("OperatorUser").and_then(Value::as_str);
            facts.operator_needed = Some(operator != Some(host.user.as_str()));
        } else {
            facts.operator_unverified = Some(true);
        }
    }
    if let Some(ref record) = prefs {
        let has_exit_id = record.get("ExitNodeID").and_then(Value::as_str).is_some_and(|value| !value.is_empty());
        let has_exit_ip = record.get("ExitNodeIP").and_then(Value::as_str).is_some_and(|value| !value.is_empty());
        let allow_lan = record.get("ExitNodeAllowLANAccess").and_then(Value::as_bool) == Some(true);
        facts.exit_node_without_lan = Some((has_exit_id || has_exit_ip) && !allow_lan);
    }
    facts
}

/// Reads Tailscale's status, Serve config and settings (`readTailscaleFacts`).
/// Every read is optional: an unreadable fact is left out. A Tailscale that has not answered
/// within `timeout_ms` is reported as unresponsive rather than holding up the caller.
pub async fn read_tailscale_facts(
    runner: Option<Arc<dyn TailscaleCommandRunner>>,
    host: &TailscaleHost,
    timeout_ms: u64,
    cancel: Option<CancellationToken>,
) -> TailscaleFacts {
    match tokio::time::timeout(Duration::from_millis(timeout_ms), read_tailscale_facts_now(runner, host)).await {
        Ok(facts) => facts,
        Err(_) => {
            if let Some(token) = cancel {
                token.cancel();
            }
            TailscaleFacts {
                installed: true,
                signed_in: false,
                https_certificates: false,
                funnel_on_443: false,
                unresponsive: Some(true),
                ..Default::default()
            }
        }
    }
}

/// Reads this machine's Tailscale through its own CLI, with every command tied to the deadline:
/// a command still running when it passes is killed (`readSystemTailscaleFacts`).
pub async fn read_system_tailscale_facts(
    host: &TailscaleHost,
    timeout_ms: u64,
    resolve_binary: Option<ResolveBinaryFn>,
) -> TailscaleFacts {
    let cancel = CancellationToken::new();
    let cancel_exec = cancel.clone();
    let execute: TailscaleCommandExecutor = Arc::new(move |command, args, environment| {
        let binary = command.to_owned();
        let args = args.to_vec();
        let environment = environment.clone();
        let cancel_inner = cancel_exec.clone();
        Box::pin(async move {
            // Spawn the subprocess driver on its own task so that even if a caller drops the
            // outer future on timeout, `cancel_inner.cancelled()` still runs `child.kill().await`
            // and reaps the child immediately.
            let handle = tokio::spawn(async move {
                let mut cmd = tokio::process::Command::new(binary);
                cmd.args(&args)
                    .env_clear()
                    .envs(&environment)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true);
                let mut child = cmd.spawn().map_err(|error| error.to_string())?;
                let mut stdout_pipe = child.stdout.take();
                let mut stderr_pipe = child.stderr.take();
                let read_stdout = async move {
                    let mut buf = Vec::new();
                    if let Some(ref mut pipe) = stdout_pipe {
                        pipe.read_to_end(&mut buf).await.ok();
                    }
                    buf
                };
                let read_stderr = async move {
                    let mut buf = Vec::new();
                    if let Some(ref mut pipe) = stderr_pipe {
                        pipe.read_to_end(&mut buf).await.ok();
                    }
                    buf
                };
                let wait_all = async {
                    let (status, stdout, stderr) = tokio::join!(child.wait(), read_stdout, read_stderr);
                    (status, stdout, stderr)
                };
                tokio::select! {
                    () = cancel_inner.cancelled() => {
                        child.kill().await.ok();
                        Err("ABORTED".to_owned())
                    }
                    (status, stdout, stderr) = wait_all => {
                        let status = status.map_err(|error| error.to_string())?;
                        if !status.success() {
                            let stderr_text = String::from_utf8_lossy(&stderr);
                            if !stderr_text.is_empty() {
                                return Err(stderr_text.into_owned());
                            }
                            return Err(format!("tailscale exited with status {status}"));
                        }
                        String::from_utf8(stdout).map_err(|_| "tailscale_status_invalid_response".to_owned())
                    }
                }
            });
            handle.await.unwrap_or_else(|error| Err(error.to_string()))
        })
    });
    let environment: BTreeMap<String, String> =
        EnvSnapshot::capture_all().iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    let runner = SystemTailscaleRunner::with_hooks(&host.platform, environment, resolve_binary, Some(execute));
    read_tailscale_facts(runner, host, timeout_ms, Some(cancel)).await
}

/// Tailscale can carry the Aiden route right now, with nothing for the person to fix first
/// (`tailscaleReady`).
pub const fn tailscale_ready(facts: &TailscaleFacts) -> bool {
    facts.installed
        && facts.signed_in
        && facts.https_certificates
        && !facts.funnel_on_443
        && !matches!(facts.operator_needed, Some(true))
        && !matches!(facts.operator_unverified, Some(true))
}

/// Cloud providers answer at the link-local metadata address `169.254.169.254:80`
/// (`looksLikeCloudServer`).
pub async fn looks_like_cloud_server(timeout_ms: u64) -> bool {
    looks_like_cloud_server_at("169.254.169.254", 80, timeout_ms).await
}

/// Plain TCP connect probe against `host:port` with `timeout_ms`, skipping HTTP proxies.
pub async fn looks_like_cloud_server_at(host: &str, port: u16, timeout_ms: u64) -> bool {
    matches!(
        tokio::time::timeout(Duration::from_millis(timeout_ms), tokio::net::TcpStream::connect((host, port))).await,
        Ok(Ok(_))
    )
}

/// The network to suggest: Tailscale on a cloud server, both when Tailscale is ready,
/// else the local network (`recommendNetwork`).
pub const fn recommend_network(facts: &TailscaleFacts, cloud: bool) -> RemoteNetwork {
    if cloud {
        RemoteNetwork::Tailscale
    } else if tailscale_ready(facts) {
        RemoteNetwork::Both
    } else {
        RemoteNetwork::Local
    }
}

fn sign_in_fix(platform: &str) -> &'static str {
    if platform == "darwin" { "Open the Tailscale app and sign in." } else { "Run `sudo tailscale up` and sign in." }
}

/// One line on what Tailscale needs before Aiden can use it, or that it is ready
/// (`tailscaleSummary`).
pub fn tailscale_summary(facts: &TailscaleFacts, platform: &str) -> String {
    if facts.unresponsive == Some(true) {
        return format!(
            "Tailscale: did not answer within {}s. Check that `tailscale status` works.",
            TAILSCALE_FACTS_TIMEOUT_MS / 1000
        );
    }
    if !facts.installed {
        return "Tailscale: not installed on this server (https://tailscale.com/download).".to_owned();
    }
    if !facts.signed_in {
        return format!("Tailscale: installed but not signed in. {}", sign_in_fix(platform));
    }
    let dns = facts.dns_name.as_deref().unwrap_or("");
    if !facts.https_certificates {
        return format!(
            "Tailscale: signed in as {dns}, but HTTPS certificates are off. Turn them on at {ADMIN_DNS_URL}."
        );
    }
    if facts.operator_needed == Some(true) {
        return format!(
            "Tailscale: signed in as {dns}. Run `sudo tailscale set --operator=$USER` once so Aiden can add its route."
        );
    }
    if facts.funnel_on_443 {
        return format!(
            "Tailscale: signed in as {dns}, but public Funnel is on for HTTPS port 443. Turn it off first."
        );
    }
    if facts.operator_unverified == Some(true) {
        return format!(
            "Tailscale: signed in as {dns}, but Aiden could not check whether this user may change Tailscale Serve settings. If Tailscale setup fails, run `sudo tailscale set --operator=$USER` once."
        );
    }
    format!("Tailscale: ready as {dns}.")
}

/// The install question and its recommended default (`networkQuestion`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkQuestion {
    /// Formatted prompt text.
    pub text: String,
    /// Suggested default network.
    pub recommended: RemoteNetwork,
}

/// Build the install network question (`networkQuestion`).
pub fn network_question(facts: &TailscaleFacts, cloud: bool, platform: &str) -> NetworkQuestion {
    let recommended = recommend_network(facts, cloud);
    let mut lines = vec![
        "Who should be able to reach this server?".to_owned(),
        "  1) Local network only: phones on the same Wi-Fi or LAN".to_owned(),
        "  2) Tailscale only: your devices from anywhere".to_owned(),
        "  3) Both".to_owned(),
        String::new(),
        tailscale_summary(facts, platform),
    ];
    if cloud {
        lines.push(
            "This looks like a cloud server, so phones cannot reach it over a local network. Tailscale is the way in."
                .to_owned(),
        );
    }
    lines.push(String::new());
    NetworkQuestion { text: lines.join("\n"), recommended }
}

/// Outcome of one check step (`CheckState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckState {
    /// Step passed (`✓`).
    Ok,
    /// Step failed (`✗`).
    Fail,
    /// Advisory warning (`!`).
    Warn,
    /// Disabled / not required (`–`).
    Off,
}

impl CheckState {
    const fn mark(self) -> &'static str {
        match self {
            Self::Ok => "✓",
            Self::Fail => "✗",
            Self::Warn => "!",
            Self::Off => "–",
        }
    }
}

/// One line in a reachability checklist (`CheckItem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckItem {
    /// Pass / fail / warn / off.
    pub state: CheckState,
    /// User-facing explanation and fix.
    pub text: String,
}

/// Every Tailscale step in order. Steps that depend on an earlier failed one are left out
/// (`tailscaleChecklist`).
pub fn tailscale_checklist(facts: &TailscaleFacts, platform: &str) -> Vec<CheckItem> {
    if facts.unresponsive == Some(true) {
        return vec![CheckItem {
            state: CheckState::Fail,
            text: format!(
                "Tailscale did not answer within {}s. Check that it is running (`tailscale status`), then run `aiden remote check` again.",
                TAILSCALE_FACTS_TIMEOUT_MS / 1000
            ),
        }];
    }
    if !facts.installed {
        return vec![CheckItem {
            state: CheckState::Fail,
            text: "Tailscale is not installed. Install it from https://tailscale.com/download.".to_owned(),
        }];
    }
    let mut items = vec![CheckItem { state: CheckState::Ok, text: "Tailscale is installed".to_owned() }];
    if !facts.signed_in {
        items.push(CheckItem {
            state: CheckState::Fail,
            text: format!("Tailscale is not signed in or not running. {}", sign_in_fix(platform)),
        });
        return items;
    }
    let dns = facts.dns_name.as_deref().unwrap_or("");
    items.push(CheckItem { state: CheckState::Ok, text: format!("Signed in as {dns}") });
    items.push(if facts.https_certificates {
        CheckItem { state: CheckState::Ok, text: "HTTPS certificates are on".to_owned() }
    } else {
        CheckItem {
            state: CheckState::Fail,
            text: format!(
                "HTTPS certificates are off for this tailnet. Turn them on at {ADMIN_DNS_URL} (HTTPS Certificates)."
            ),
        }
    });
    if let Some(operator_needed) = facts.operator_needed {
        items.push(if operator_needed {
            CheckItem {
                state: CheckState::Fail,
                text:
                    "This user may not change Tailscale Serve settings. Run `sudo tailscale set --operator=$USER` once."
                        .to_owned(),
            }
        } else {
            CheckItem { state: CheckState::Ok, text: "This user may change Tailscale Serve settings".to_owned() }
        });
    } else if facts.operator_unverified == Some(true) {
        items.push(CheckItem {
            state: CheckState::Warn,
            text: "Could not read Tailscale's settings to check whether this user may change Serve. If Tailscale setup fails, run `sudo tailscale set --operator=$USER` once."
                .to_owned(),
        });
    }
    items.push(if facts.funnel_on_443 {
        CheckItem {
            state: CheckState::Fail,
            text: "Public Funnel is on for HTTPS port 443, and Aiden will not put its private route behind it. Turn that Funnel off."
                .to_owned(),
        }
    } else {
        CheckItem { state: CheckState::Ok, text: "No public Funnel on HTTPS port 443".to_owned() }
    });
    if facts.exit_node_without_lan == Some(true) {
        items.push(CheckItem {
            state: CheckState::Warn,
            text: "An exit node is on without local network access, so phones on the same Wi-Fi may not reach this server. Run `sudo tailscale set --exit-node-allow-lan-access=true` if you use the local network."
                .to_owned(),
        });
    }
    items
}

/// The parts of `remote status` the reachability check and service install read
/// (`ServerReachability`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerReachability {
    /// Whether Remote is enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// `"lan"`, `"tailscale"`, or `"both"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_mode: Option<String>,
    /// Whether the Remote listeners are running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running: Option<bool>,
    /// LAN HTTPS endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_endpoint: Option<String>,
    /// Tailscale HTTPS endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailscale_endpoint: Option<String>,
    /// Whether Tailscale Serve is connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailscale_connected: Option<bool>,
    /// Last Tailscale error code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailscale_error_code: Option<String>,
    /// What holds Aiden's Serve path (`AidenTailscaleRouteState`), when inspected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailscale_route_state: Option<String>,
    /// The server is running with Remote off (`--no-remote`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_off: Option<bool>,
    /// A server holds the control socket but did not answer in time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unanswered: Option<bool>,
}

/// Path to the daemon's Unix control socket (`serve.sock`).
pub fn daemon_socket_path(agent_dir: &Path) -> PathBuf {
    serve_lifetime::daemon_socket(agent_dir)
}

/// Verify the Unix control socket path fits the platform `sun_path` limit
/// (`assertDaemonSocketPathFits`).
pub fn assert_daemon_socket_path_fits(agent_dir: &Path, platform: &str) -> Result<(), String> {
    serve_lifetime::assert_daemon_socket_path_fits_for_platform(agent_dir, platform)
}

/// Errors returned by [`remote_daemon_command`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DaemonControlError {
    /// No daemon is listening (`ENOENT` or `ECONNREFUSED`).
    #[error("{0}")]
    NotRunning(String),
    /// The running daemon returned `{ "error": "..." }`.
    #[error("{0}")]
    Remote(String),
    /// Transport, framing, timeout, private-directory, or JSON decoding failure.
    #[error("{0}")]
    Other(String),
}

fn map_daemon_client_error(err: serve_lifetime::DaemonClientError) -> DaemonControlError {
    if matches!(err.code.as_deref(), Some("ENOENT" | "ECONNREFUSED")) {
        DaemonControlError::NotRunning(err.message)
    } else {
        DaemonControlError::Other(err.message)
    }
}

/// Send one newline-delimited JSON command over `<agent_dir>/serve.sock` (`remoteDaemonCommand`),
/// delegating to [`serve_lifetime::remote_daemon_command`] so private-directory checks and framing
/// share a single implementation.
pub async fn remote_daemon_command(
    agent_dir: &Path,
    command: &str,
    args: &[&str],
) -> Result<serde_json::Value, DaemonControlError> {
    let owned_args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let env = EnvSnapshot::capture_all();
    serve_lifetime::remote_daemon_command(agent_dir, command, &owned_args, &env).await.map_err(map_daemon_client_error)
}

/// `remote status` from the running server (`remoteServerStatus`).
pub async fn remote_server_status(agent_dir: &Path, timeout_ms: u64) -> Option<ServerReachability> {
    let budget = Duration::from_millis(timeout_ms);
    let env = EnvSnapshot::capture_all();
    let ask = async {
        match serve_lifetime::remote_daemon_command_with_timeout(
            agent_dir,
            "remote",
            &["status".to_owned()],
            budget,
            &env,
        )
        .await
        .map_err(map_daemon_client_error)
        {
            Ok(value) => serde_json::from_value::<ServerReachability>(value)
                .ok()
                .or_else(|| Some(ServerReachability { unanswered: Some(true), ..Default::default() })),
            Err(DaemonControlError::NotRunning(_)) => None,
            Err(error) if error.to_string().starts_with("Remote is off") => {
                Some(ServerReachability { remote_off: Some(true), ..Default::default() })
            }
            Err(_) => Some(ServerReachability { unanswered: Some(true), ..Default::default() }),
        }
    };
    match tokio::time::timeout(budget, ask).await {
        Ok(result) => result,
        Err(_) => Some(ServerReachability { unanswered: Some(true), ..Default::default() }),
    }
}

fn route_state_message(state: Option<&str>) -> Option<String> {
    match state? {
        "reconciliation_required" => tailscale_setup_message("tailscale_reconciliation_required"),
        "other_aiden_live" => tailscale_setup_message("tailscale_route_live"),
        "other_aiden_stale" | "unrelated_conflict" => tailscale_setup_message("tailscale_route_conflict"),
        "funnel_conflict" => tailscale_setup_message("tailscale_funnel_conflict"),
        _ => None,
    }
}

/// How the running server can be reached (`serverChecklist`).
pub fn server_checklist(
    server: Option<&ServerReachability>,
    facts: &TailscaleFacts,
    cloud: bool,
    answered: Option<bool>,
) -> Vec<CheckItem> {
    let Some(server) = server else {
        return vec![CheckItem {
            state: CheckState::Fail,
            text: "The Aiden server is not running. Start it with `aiden service install` or `aiden serve`.".to_owned(),
        }];
    };
    if server.unanswered == Some(true) {
        return vec![CheckItem {
            state: CheckState::Fail,
            text: "The Aiden server did not answer. It may be busy or stuck; see its log (`aiden service status` says where it is), or restart it.".to_owned(),
        }];
    }
    if server.remote_off == Some(true) {
        return vec![CheckItem {
            state: CheckState::Fail,
            text: "The server is running with Remote off. Restart it without `--no-remote`, or run it as a service with `aiden service install`.".to_owned(),
        }];
    }
    if server.running == Some(false) {
        return vec![CheckItem {
            state: CheckState::Fail,
            text: "Remote is on but not listening. See the server log (`aiden service status` says where it is)."
                .to_owned(),
        }];
    }
    let mode = server.connection_mode.as_deref().unwrap_or("");
    let mut items = Vec::new();
    if mode == "lan" || mode == "both" {
        items.push(match &server.lan_endpoint {
            Some(endpoint) if !endpoint.is_empty() => {
                CheckItem { state: CheckState::Ok, text: format!("Local network: on at {endpoint}") }
            }
            _ => CheckItem {
                state: CheckState::Fail,
                text: "Local network: on, but not listening. See the server log.".to_owned(),
            },
        });
        if cloud {
            items.push(CheckItem {
                state: CheckState::Warn,
                text: "This looks like a cloud server, so phones cannot reach it over a local network. Use Tailscale: `aiden remote network tailscale`.".to_owned(),
            });
        }
    } else {
        items.push(CheckItem {
            state: CheckState::Off,
            text: "Local network: off (Tailscale only). `aiden remote network both` turns it on.".to_owned(),
        });
    }
    if mode != "tailscale" && mode != "both" {
        items.push(if tailscale_ready(facts) {
            CheckItem {
                state: CheckState::Off,
                text: "Tailscale: off, though it is ready. `aiden remote network both` turns it on.".to_owned(),
            }
        } else {
            CheckItem { state: CheckState::Off, text: "Tailscale: off".to_owned() }
        });
        return items;
    }
    if server.tailscale_connected != Some(true) {
        let reason = server
            .tailscale_error_code
            .as_deref()
            .and_then(|code| tailscale_setup_message(&format!("tailscale_{code}")))
            .or_else(|| route_state_message(server.tailscale_route_state.as_deref()));
        items.push(CheckItem {
            state: CheckState::Fail,
            text: reason.unwrap_or_else(|| {
                format!("Tailscale: Aiden's route is not connected. Run `aiden remote network {mode}` to connect it.")
            }),
        });
        return items;
    }
    items.push(CheckItem { state: CheckState::Ok, text: "Tailscale: Aiden's route is connected".to_owned() });
    let endpoint = server.tailscale_endpoint.as_deref().unwrap_or("");
    if answered == Some(true) {
        items.push(CheckItem { state: CheckState::Ok, text: format!("{endpoint} answers") });
    }
    if answered == Some(false) {
        items.push(CheckItem {
            state: CheckState::Fail,
            text: format!(
                "{endpoint} did not answer. The first connection can take up to a minute while Tailscale gets the HTTPS certificate; run `aiden remote check` again shortly."
            ),
        });
    }
    items
}

/// Format a titled checklist with `✓`, `✗`, `!`, `–` markers (`formatChecklist`).
pub fn format_checklist(title: &str, items: &[CheckItem]) -> String {
    let mut lines = Vec::with_capacity(items.len() + 1);
    lines.push(title.to_owned());
    for item in items {
        lines.push(format!("  {} {}", item.state.mark(), item.text));
    }
    lines.join("\n")
}

/// Options for [`probe_aiden_health`].
#[derive(Debug, Clone, Default)]
pub struct HealthProbeOptions {
    /// Additional/custom PEM-encoded CA certificate(s) to trust (used in TLS tests).
    pub ca_pem: Option<Vec<u8>>,
    /// Cancellation token that aborts an in-flight probe immediately.
    pub cancel: Option<CancellationToken>,
}

fn build_health_probe_agent(timeout: Duration, ca_pem: Option<&[u8]>) -> Option<ureq::Agent> {
    let root_certs = match ca_pem {
        Some(pem) => {
            let mut certs = Vec::new();
            for item in ureq::tls::parse_pem(pem) {
                if let Ok(ureq::tls::PemItem::Certificate(cert)) = item {
                    certs.push(cert);
                }
            }
            if certs.is_empty() {
                return None;
            }
            ureq::tls::RootCerts::Specific(Arc::new(certs))
        }
        None => ureq::tls::RootCerts::WebPki,
    };
    let tls_config = ureq::tls::TlsConfig::builder().root_certs(root_certs).build();
    let config = ureq::Agent::config_builder()
        .tls_config(tls_config)
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .max_redirects(0)
        .proxy(None)
        .build();
    Some(ureq::Agent::new_with_config(config))
}

fn probe_aiden_health_blocking(agent: &ureq::Agent, url: &str) -> bool {
    let Ok(mut response) = agent.get(url).header("accept", "application/json").call() else {
        return false;
    };
    if response.status().as_u16() != 200 {
        return false;
    }
    let mut reader = response.body_mut().as_reader();
    let mut body = Vec::new();
    let mut chunk = [0_u8; 1024];
    loop {
        let Ok(read) = std::io::Read::read(&mut reader, &mut chunk) else {
            return false;
        };
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
        if body.len() > 4096 {
            return false;
        }
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return false;
    };
    parse_json_object(text).and_then(|record| record.get("ok").and_then(Value::as_bool)) == Some(true)
}

/// GET `<endpoint>/health` over HTTPS and accept only Aiden's own `{ "ok": true }` answer.
/// Never follows redirects; an abort or timeout shuts down the underlying connection immediately
/// (`probeAidenHealth`).
pub async fn probe_aiden_health(endpoint: &str, timeout_ms: u64, options: HealthProbeOptions) -> bool {
    if options.cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
        return false;
    }
    let trimmed = endpoint.trim_end_matches('/');
    if !trimmed.starts_with("https://") {
        return false;
    }
    let url = format!("{trimmed}/health");
    let timeout = Duration::from_millis(timeout_ms);
    let Some(agent) = build_health_probe_agent(timeout, options.ca_pem.as_deref()) else {
        return false;
    };
    let agent_for_cancel = agent.clone();
    let cancel = options.cancel;
    let probe = tokio::task::spawn_blocking(move || probe_aiden_health_blocking(&agent, &url));

    match cancel {
        Some(token) => tokio::select! {
            biased;
            () = token.cancelled() => {
                agent_for_cancel.shutdown();
                false
            }
            () = tokio::time::sleep(timeout) => {
                agent_for_cancel.shutdown();
                false
            }
            result = probe => result.unwrap_or(false),
        },
        None => tokio::select! {
            () = tokio::time::sleep(timeout) => {
                agent_for_cancel.shutdown();
                false
            }
            result = probe => result.unwrap_or(false),
        },
    }
}

/// Custom probe callback for [`wait_for_tailscale_address_with`].
pub type HealthProbeFn = Arc<dyn Fn(String, u64, CancellationToken) -> BoxFut<'static, bool> + Send + Sync>;

/// Wait until the Tailscale address answers, retrying for up to `budget_ms`
/// (`waitForTailscaleAddress`).
pub async fn wait_for_tailscale_address(endpoint: &str, cancel: CancellationToken, budget_ms: u64) -> bool {
    let default_probe: HealthProbeFn = Arc::new(|url, timeout_ms, token| {
        Box::pin(async move {
            probe_aiden_health(&url, timeout_ms, HealthProbeOptions { ca_pem: None, cancel: Some(token) }).await
        })
    });
    wait_for_tailscale_address_with(endpoint, cancel, budget_ms, default_probe).await
}

/// Wait until the Tailscale address answers, using an injected probe function.
pub async fn wait_for_tailscale_address_with(
    endpoint: &str,
    cancel: CancellationToken,
    budget_ms: u64,
    probe: HealthProbeFn,
) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(budget_ms);
    while !cancel.is_cancelled() {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return false;
        }
        let left_ms = u64::try_from(deadline.saturating_duration_since(now).as_millis()).unwrap_or(u64::MAX);
        if left_ms == 0 {
            return false;
        }
        if probe(endpoint.to_owned(), left_ms.min(15_000), cancel.clone()).await {
            return !cancel.is_cancelled();
        }
        let pause_ms = u64::try_from(deadline.saturating_duration_since(tokio::time::Instant::now()).as_millis())
            .unwrap_or(0)
            .min(1_000);
        if pause_ms > 0 {
            tokio::select! {
                () = cancel.cancelled() => return false,
                () = tokio::time::sleep(Duration::from_millis(pause_ms)) => {}
            }
        }
    }
    false
}

/// Wait callback used by [`check_tailscale_address`], [`prepare_tailscale_pairing`],
/// and [`show_startup_pairing`].
pub type AddressWaitFn = Arc<dyn Fn(String, CancellationToken) -> BoxFut<'static, bool> + Send + Sync>;

/// Confirm the Tailscale address answers, and say so when it does not (`checkTailscaleAddress`).
pub async fn check_tailscale_address(
    agent_dir: &Path,
    cancel: CancellationToken,
    out: &mut (dyn Write + Send),
    err: &mut (dyn Write + Send),
    wait: Option<AddressWaitFn>,
    known: Option<ServerReachability>,
) {
    let status = match known {
        Some(ref value) if value.tailscale_connected == Some(true) && value.tailscale_endpoint.is_some() => known,
        _ => remote_server_status(agent_dir, 20_000).await,
    };
    let endpoint = status.and_then(|s| if s.tailscale_connected == Some(true) { s.tailscale_endpoint } else { None });
    let Some(endpoint) = endpoint else {
        return;
    };
    if cancel.is_cancelled() {
        return;
    }
    writeln!(
        out,
        "Checking that {endpoint} answers. The first time can take up to a minute while Tailscale gets its HTTPS certificate."
    )
    .ok();
    out.flush().ok();
    let answered = match wait {
        Some(wait_fn) => wait_fn(endpoint.clone(), cancel.clone()).await,
        None => wait_for_tailscale_address(&endpoint, cancel.clone(), 45_000).await,
    };
    if answered {
        return;
    }
    if !cancel.is_cancelled() {
        writeln!(
            err,
            "aiden: {endpoint} did not answer yet. The code below still works once it does; `aiden remote check` shows what is missing."
        )
        .ok();
        err.flush().ok();
    }
}

/// Before a Tailscale pairing window: connect the route, then warm its HTTPS certificate
/// (`prepareTailscalePairing`).
pub async fn prepare_tailscale_pairing(
    agent_dir: &Path,
    cancel: CancellationToken,
    out: &mut (dyn Write + Send),
    err: &mut (dyn Write + Send),
    wait: Option<AddressWaitFn>,
) -> Result<(), String> {
    let prepared = match remote_daemon_command(agent_dir, "remote", &["tailscale-prepare"]).await {
        Ok(value) => serde_json::from_value::<ServerReachability>(value).ok(),
        Err(error) => {
            let message = error.to_string();
            // A server started from an older build has no prepare step; pairing connects the route itself.
            if message.starts_with("Usage: remote ") {
                return Ok(());
            }
            return Err(message);
        }
    };
    if !cancel.is_cancelled() {
        check_tailscale_address(agent_dir, cancel, out, err, wait, prepared).await;
    }
    Ok(())
}

/// Pairing bootstrap payload returned by `remote pair` (`AidenRemoteDesktopPairing`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingBootstrap {
    /// Endpoint URL (`https://...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// Server SPKI SHA-256 pin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_spki_sha256: Option<String>,
    /// ISO-8601 expiry timestamp.
    #[serde(default)]
    pub expires_at: String,
}

/// Pairing response returned by `remote pair` (`AidenRemoteDesktopPairing`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopPairing {
    /// Pairing session id.
    #[serde(default)]
    pub session_id: String,
    /// QR payload string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qr_payload: Option<String>,
    /// Manual setup code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_code: Option<String>,
    /// Bootstrap details.
    #[serde(default)]
    pub bootstrap: PairingBootstrap,
}

/// Render a QR code as half-block ANSI terminal rows (`renderQrRows` in `pairing-display.ts`).
pub fn render_qr_rows(payload: &str) -> Option<Vec<String>> {
    let code = qrcode::QrCode::with_error_correction_level(payload.as_bytes(), qrcode::EcLevel::L).ok()?;
    let size = code.width();
    let span = size + QUIET_ZONE * 2;
    let color = |row: usize, col: usize| -> u8 {
        if row >= QUIET_ZONE && col >= QUIET_ZONE && row - QUIET_ZONE < size && col - QUIET_ZONE < size {
            match code[(col - QUIET_ZONE, row - QUIET_ZONE)] {
                qrcode::Color::Dark => QR_BLACK,
                qrcode::Color::Light => QR_WHITE,
            }
        } else {
            QR_WHITE
        }
    };
    let mut rows = Vec::new();
    let mut row = 0;
    while row < span {
        let mut line = String::new();
        let mut foreground: Option<u8> = None;
        let mut background: Option<u8> = None;
        for col in 0..span {
            let top = color(row, col);
            let bottom = if row + 1 < span { color(row + 1, col) } else { QR_WHITE };
            if background != Some(bottom) {
                line.push_str(&format!("\x1b[48;5;{bottom}m"));
                background = Some(bottom);
            }
            if top == bottom {
                line.push(' ');
                continue;
            }
            if foreground != Some(top) {
                line.push_str(&format!("\x1b[38;5;{top}m"));
                foreground = Some(top);
            }
            line.push('▀');
        }
        line.push_str(ANSI_RESET);
        rows.push(line);
        row += 2;
    }
    Some(rows)
}

/// Characters one row of the QR code takes (`qrWidth`).
pub fn qr_width(payload: &str) -> Option<usize> {
    let code = qrcode::QrCode::with_error_correction_level(payload.as_bytes(), qrcode::EcLevel::L).ok()?;
    Some(code.width() + QUIET_ZONE * 2)
}

fn is_tailscale_endpoint(endpoint: Option<&str>) -> bool {
    let Some(endpoint) = endpoint else {
        return false;
    };
    url::Url::parse(endpoint).ok().and_then(|u| u.host_str().map(|h| h.ends_with(".ts.net"))).unwrap_or(false)
}

fn parse_iso_millis(value: &str) -> Option<i64> {
    let parsed = time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339).ok()?;
    i64::try_from(parsed.unix_timestamp_nanos() / 1_000_000).ok()
}

/// Terminal rendering of the pairing QR code, address, and manual setup code
/// (`renderPairingTerminal` in `pairing-display.ts`).
pub fn render_pairing_terminal(
    pairing: &DesktopPairing,
    columns: Option<usize>,
    now_ms: Option<i64>,
) -> Option<String> {
    let qr_payload = pairing.qr_payload.as_deref().filter(|value| !value.is_empty())?;
    let endpoint = pairing.bootstrap.endpoint.as_deref();
    let tailscale = is_tailscale_endpoint(endpoint);
    let mut lines = vec![
        String::new(),
        if tailscale { "Pair over Tailscale".to_owned() } else { "Pair on this local network".to_owned() },
        String::new(),
    ];
    let width = qr_width(qr_payload)?;
    if let Some(cols) = columns
        && cols > 0
        && cols < width
    {
        lines.push(format!(
            "The QR code needs a window at least {width} characters wide, and this one is {cols}. Widen the window and run `aiden remote pair {}` for a new code, or enter the address and setup code below by hand.",
            if tailscale { "tailscale" } else { "lan" }
        ));
    } else if let Some(qr_rows) = render_qr_rows(qr_payload) {
        lines.extend(qr_rows);
    }
    lines.push(String::new());
    if let Some(ep) = endpoint
        && !ep.is_empty()
    {
        lines.push(if tailscale { "Private address:".to_owned() } else { "Nearby address:".to_owned() });
        lines.push(ep.to_owned());
        lines.push(String::new());
    }
    if let Some(manual) = pairing.manual_code.as_deref().filter(|value| !value.is_empty()) {
        lines.push("Setup code:".to_owned());
        lines.push(manual.to_owned());
        lines.push(String::new());
    }
    if let Some(spki) = pairing.bootstrap.server_spki_sha256.as_deref()
        && spki.len() >= 9
    {
        let tail = &spki[spki.len() - 9..spki.len() - 1];
        lines.push(format!("Verification: {}", tail.to_uppercase()));
    }
    let connection = if tailscale { "private address" } else { "nearby address" };
    let how = format!(
        "Open pairing in Aiden On The Go. On iPhone or iPad, choose Add Computer. Scan the QR code if shown, or enter the {connection} and setup code.{}",
        if tailscale { "" } else { " Your phone must be on the same network as this computer." }
    );
    if let Some(expires_at) = parse_iso_millis(&pairing.bootstrap.expires_at) {
        let now = now_ms.unwrap_or_else(|| SystemClock::new().now_ms());
        let remaining_ms = u64::try_from((expires_at - now).max(0)).unwrap_or(0);
        let seconds = remaining_ms.div_ceil(1000);
        lines.push(format!("{how} The code expires in {}m {}s.", seconds / 60, seconds % 60));
    } else {
        lines.push(how);
    }
    Some(lines.join("\n"))
}

/// Parse the column count from `stty size` output (`"<rows> <cols>"`).
pub fn parse_stty_size_columns(output: &str) -> Option<usize> {
    let mut parts = output.split_whitespace();
    let _rows = parts.next()?.parse::<usize>().ok()?;
    let cols = parts.next()?.parse::<usize>().ok()?;
    (cols > 0).then_some(cols)
}

/// Detect the real column width of stdout when attached to a terminal (`process.stdout.columns`).
pub fn stdout_terminal_columns() -> Option<usize> {
    let stdout = std::io::stdout();
    if !stdout.is_terminal() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::fd::AsFd as _;
        if let Ok(owned) = stdout.as_fd().try_clone_to_owned()
            && let Ok(output) =
                std::process::Command::new("stty").arg("size").stdin(Stdio::from(owned)).stderr(Stdio::null()).output()
            && output.status.success()
            && let Some(cols) = parse_stty_size_columns(&String::from_utf8_lossy(&output.stdout))
        {
            return Some(cols);
        }
    }
    EnvSnapshot::capture_all()
        .get("COLUMNS")
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|&cols| cols > 0)
}

/// Open one pairing window through the daemon's own `remote pair` path, warming Tailscale first
/// when needed (`showStartupPairing` in `packages/cli/src/serve-command.ts`).
pub async fn show_startup_pairing(
    agent_dir: &Path,
    requested: Option<&str>,
    cancel: CancellationToken,
    out: &mut (dyn Write + Send),
    err: &mut (dyn Write + Send),
    wait_for_address: Option<AddressWaitFn>,
) -> Option<String> {
    let mode = if requested.is_some() {
        None
    } else {
        let env = EnvSnapshot::capture_all();
        match serve_lifetime::remote_daemon_command_with_timeout(
            agent_dir,
            "serve",
            &["status".to_owned()],
            Duration::from_secs(5),
            &env,
        )
        .await
        {
            Ok(value) => value
                .get("remote")
                .and_then(|r| r.get("connectionMode"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            _ => None,
        }
    };
    let guessed = requested.is_none() && mode.is_none();
    let transport = match requested {
        Some(value) => value,
        None => {
            if mode.as_deref() == Some("tailscale") {
                "tailscale"
            } else {
                "lan"
            }
        }
    };
    if cancel.is_cancelled() {
        return None;
    }
    let pairing: DesktopPairing = match async {
        if transport == "tailscale" {
            prepare_tailscale_pairing(agent_dir, cancel.clone(), out, err, wait_for_address).await?;
            if cancel.is_cancelled() {
                return Err(String::new());
            }
        }
        let raw = remote_daemon_command(agent_dir, "remote", &["pair", transport])
            .await
            .map_err(|error| error.to_string())?;
        serde_json::from_value::<DesktopPairing>(raw).map_err(|error| error.to_string())
    }
    .await
    {
        Ok(value) => value,
        Err(error) => {
            if !cancel.is_cancelled() && !error.is_empty() {
                let message = format!("{}.", error.trim_end_matches('.'));
                let retry = if guessed {
                    " Run `aiden remote pair lan` or `aiden remote pair tailscale` to try again."
                } else if transport == "lan" {
                    " Run `aiden remote pair lan` to try again."
                } else {
                    ""
                };
                let label = if transport == "lan" { "LAN" } else { "Tailscale" };
                writeln!(err, "aiden: Could not open a {label} pairing window. {message}{retry}").ok();
                err.flush().ok();
            }
            return None;
        }
    };
    if cancel.is_cancelled() {
        return Some(pairing.session_id);
    }
    let Some(rendered) = render_pairing_terminal(&pairing, stdout_terminal_columns(), None) else {
        return Some(pairing.session_id);
    };
    if cancel.is_cancelled() {
        return Some(pairing.session_id);
    }
    writeln!(out, "{rendered}").ok();
    out.flush().ok();
    let Some(expires_at) = parse_iso_millis(&pairing.bootstrap.expires_at) else {
        return Some(pairing.session_id);
    };
    let clock = SystemClock::new();
    while !cancel.is_cancelled() {
        let remaining = u64::try_from((expires_at - clock.now_ms()).max(0)).unwrap_or(0);
        let delay = remaining.min(POLL_MS);
        tokio::select! {
            () = cancel.cancelled() => return Some(pairing.session_id),
            () = tokio::time::sleep(Duration::from_millis(delay)) => {}
        }
        if cancel.is_cancelled() {
            return Some(pairing.session_id);
        }
        let Ok(status_val) = remote_daemon_command(agent_dir, "remote", &["pair-status"]).await else {
            return Some(pairing.session_id);
        };
        if cancel.is_cancelled() {
            return Some(pairing.session_id);
        }
        let status_session = status_val.get("sessionId").and_then(serde_json::Value::as_str);
        if status_session != Some(pairing.session_id.as_str()) {
            return Some(pairing.session_id);
        }
        match status_val.get("state").and_then(serde_json::Value::as_str) {
            Some("failed") => {
                writeln!(err, "aiden: Pairing failed. Run `aiden remote pair {transport}` to try again.").ok();
                err.flush().ok();
                return Some(pairing.session_id);
            }
            Some("paired") => {
                writeln!(
                    out,
                    "A device paired. Run `aiden remote pair lan` (or `aiden remote pair tailscale`) to add another."
                )
                .ok();
                out.flush().ok();
                return Some(pairing.session_id);
            }
            Some("expired") => {
                writeln!(
                    out,
                    "The pairing code expired. Run `aiden remote pair lan` (or `aiden remote pair tailscale`) for a new code."
                )
                .ok();
                out.flush().ok();
                return Some(pairing.session_id);
            }
            _ if clock.now_ms() >= expires_at => {
                writeln!(
                    out,
                    "The pairing code expired. Run `aiden remote pair lan` (or `aiden remote pair tailscale`) for a new code."
                )
                .ok();
                out.flush().ok();
                return Some(pairing.session_id);
            }
            _ => {}
        }
    }
    Some(pairing.session_id)
}

/// Optional dependencies for [`remote_check_command`] (`RemoteCheckDependencies`).
#[derive(Default)]
pub struct RemoteCheckDependencies {
    /// `None` = auto-detect system Tailscale; `Some(None)` = Tailscale not installed; `Some(Some(r))` = injected runner.
    pub runner: Option<Option<Arc<dyn TailscaleCommandRunner>>>,
    /// Host info override.
    pub host: Option<TailscaleHost>,
    /// Cloud check override.
    pub cloud: Option<Arc<dyn Fn() -> BoxFut<'static, bool> + Send + Sync>>,
    /// Live Tailscale HTTPS health probe override.
    pub probe: Option<Arc<dyn Fn(String) -> BoxFut<'static, bool> + Send + Sync>>,
    /// How long to wait for `remote status` (default 20_000 ms).
    pub status_timeout_ms: Option<u64>,
}

/// `aiden remote check`: every step between a phone and this server, with the fix for each one
/// that fails (`remoteCheckCommand`).
pub async fn remote_check_command(
    agent_dir: &Path,
    dependencies: RemoteCheckDependencies,
    out: &mut (dyn Write + Send),
) -> Result<bool, String> {
    let host = match dependencies.host {
        Some(host) => host,
        None => system_tailscale_host()?,
    };
    let status_timeout_ms = dependencies.status_timeout_ms.unwrap_or(20_000);

    let facts_fut = async {
        match dependencies.runner {
            None => read_system_tailscale_facts(&host, TAILSCALE_FACTS_TIMEOUT_MS, None).await,
            Some(runner) => read_tailscale_facts(runner, &host, TAILSCALE_FACTS_TIMEOUT_MS, None).await,
        }
    };
    let cloud_fut = async {
        match dependencies.cloud {
            Some(ref cloud) => cloud().await,
            None => looks_like_cloud_server(300).await,
        }
    };
    let server_fut = remote_server_status(agent_dir, status_timeout_ms);

    let (facts, cloud, server) = tokio::join!(facts_fut, cloud_fut, server_fut);

    let endpoint = server
        .as_ref()
        .and_then(|s| if s.tailscale_connected == Some(true) { s.tailscale_endpoint.clone() } else { None });
    let answered = match endpoint {
        Some(ep) => Some(match dependencies.probe {
            Some(ref probe) => probe(ep).await,
            None => probe_aiden_health(&ep, 20_000, HealthProbeOptions::default()).await,
        }),
        None => None,
    };

    let lan_only = server.as_ref().and_then(|s| s.connection_mode.as_deref()) == Some("lan");
    let tailscale: Vec<CheckItem> = tailscale_checklist(&facts, &host.platform)
        .into_iter()
        .map(|mut item| {
            if lan_only && item.state == CheckState::Fail {
                item.state = CheckState::Off;
            }
            item
        })
        .collect();
    let aiden = server_checklist(server.as_ref(), &facts, cloud, answered);

    writeln!(
        out,
        "{}\n\n{}",
        format_checklist("Tailscale on this computer", &tailscale),
        format_checklist("Aiden server", &aiden)
    )
    .ok();
    out.flush().ok();
    Ok(!tailscale.iter().chain(aiden.iter()).any(|item| item.state == CheckState::Fail))
}

/// CLI exit status wrapper for `aiden remote check`: returns `0` when all checks pass and `1`
/// when any step fails.
pub async fn remote_check_exit_code(
    agent_dir: &Path,
    dependencies: RemoteCheckDependencies,
    out: &mut (dyn Write + Send),
) -> i32 {
    match remote_check_command(agent_dir, dependencies, out).await {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(err) => {
            eprintln!("aiden: {err}");
            1
        }
    }
}
