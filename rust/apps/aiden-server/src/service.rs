//! `aiden service install|uninstall|status`: run `aiden serve` as a login service
//! (`packages/cli/src/service.ts`).
//!
//! Linux uses a systemd user unit, macOS a launchd LaunchAgent. The service runs the same
//! `serve --no-pair` that `serve --daemon` spawns; the network choice lives in Remote's own state.

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, IsTerminal as _, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use aiden_core::EnvSnapshot;
use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_remote_host::state::TailscaleOwnership;
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::tailscale::{
    ControllerOptions, SystemTailscaleRunner, TailscaleCommandRunner, TailscaleController, resolve_tailscale_binary,
};
use regex::Regex;
use tokio_util::sync::CancellationToken;

use crate::reachability::{
    NetworkQuestion, RemoteNetwork, ServerReachability, TAILSCALE_FACTS_TIMEOUT_MS, TailscaleFacts, TailscaleHost,
    current_node_platform, looks_like_cloud_server, lookup_user_by_uid, network_question, read_system_tailscale_facts,
    remote_daemon_command, remote_server_status, show_startup_pairing, tailscale_ready, tailscale_setup_message,
};
pub use crate::serve_analytics::{
    SERVER_ANALYTICS_FILE, SERVER_ANALYTICS_NOTICE, ServerAnalyticsContext, ServerStderr, show_server_notice,
};
pub use crate::serve_lifetime::{DaemonStatus, ServeLease as ServiceLease, lease_guard_path};

/// launchd job label.
pub const LAUNCHD_LABEL: &str = "com.sambitcreate.aiden-agent.serve";
/// systemd user unit name.
pub const SYSTEMD_UNIT: &str = "aiden.service";
/// Usage string for `aiden service`.
pub const SERVICE_USAGE: &str =
    "Usage: aiden service install [--network local|tailscale|both] [--no-pair] | uninstall | status";

const PROFILE_KEY: &str = "AIDEN_CODING_AGENT_DIR";
const ROUTE_REMOVED: &str =
    "Removed Aiden's Tailscale route. `aiden remote network tailscale` (or `both`) adds it back later.";
const ROUTE_BY_HAND: &str = "Remove it by hand with `tailscale serve --https=443 --set-path=/api/aiden/v1 off`.";
const UNFINISHED_CHANGE: &str = "Aiden's Tailscale route may have an unfinished change, so it was left alone. Remove it by hand with `tailscale serve --https=443 --set-path=/api/aiden/v1 off`.";

static NOT_LOADED_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new("(?i)not loaded|not found|does not exist|no such process|could not find").ok());
static UNIT_FILE_MISSING_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new("(?i)unit file .* does not exist").ok());
static SYSTEMD_ENV_LINE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\s*Environment\s*=").ok());
static SYSTEMD_ENV_FORBIDDEN_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*(?:EnvironmentFile|UnsetEnvironment)\s*=").ok());
static SYSTEMD_PROFILE_VALUE_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"^Environment="AIDEN_CODING_AGENT_DIR=((?:[^"\\]|\\["\\])*)"$"#).ok());
static LAUNCHD_PROFILE_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"<key>AIDEN_CODING_AGENT_DIR</key><string>([^<]*)</string>").ok());
static LAUNCHCTL_ENV_BLOCK_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?m)^\tenvironment = \{\n([\s\S]*?)^\t\}").ok());
static LAUNCHCTL_RUNNING_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\bstate = running\b").ok());

/// Result of invoking a host service-manager command (`ServiceRunner`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandOutput {
    /// Exit status, or `None` if spawning failed / killed by signal.
    pub status: Option<i32>,
    /// Captured stdout.
    pub stdout: String,
    /// Captured stderr.
    pub stderr: String,
}

/// Host command runner (`ServiceRunner`).
pub type ServiceRunner = Arc<dyn Fn(&str, &[String]) -> CommandOutput + Send + Sync>;

/// Optional process environment reader for Linux `/proc/<pid>/environ` (raw NUL-delimited bytes).
pub type ProcessEnvironmentReader = Arc<dyn Fn(u32) -> Result<Vec<u8>, String> + Send + Sync>;

/// The machine the service is installed on (`ServiceHost`). Tests pass a fake.
#[derive(Clone)]
pub struct ServiceHost {
    /// `"linux"`, `"darwin"`, `"win32"`, etc.
    pub platform: String,
    /// User home directory.
    pub home: PathBuf,
    /// User id (`gui/<uid>` for launchd).
    pub uid: u32,
    /// Username (`loginctl` / `tailscale --operator`).
    pub user: String,
    /// Optional `XDG_CONFIG_HOME`.
    pub xdg_config_home: Option<PathBuf>,
    /// Stable account home for the service-wide lease, independent of profile and `HOME` overrides.
    pub lease_home: Option<PathBuf>,
    /// Command runner (`systemctl`, `loginctl`, `launchctl`, `busctl`).
    pub run: ServiceRunner,
    /// Optional override for reading `/proc/<pid>/environ` on Linux.
    pub read_process_environment: Option<ProcessEnvironmentReader>,
}

/// What the service runs: `<node> <entry> serve --no-pair` with these settings (`ServiceLaunch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceLaunch {
    /// Executable path (Node or binary).
    pub node: String,
    /// Built CLI entry script.
    pub entry: String,
    /// Profile / agent directory.
    pub agent_dir: String,
    /// `PATH` exported to the service.
    pub path: String,
}

/// Supported service managers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServiceManager {
    /// Linux `systemd --user`.
    Systemd,
    /// macOS `launchd` LaunchAgent.
    Launchd,
}

impl ServiceManager {
    /// String form (`"systemd"` | `"launchd"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Systemd => "systemd",
            Self::Launchd => "launchd",
        }
    }
}

/// Build the real [`ServiceHost`] for the current machine (`systemHost`), reading account
/// username and stable `lease_home` from the OS user database rather than `HOME`/`USER`/`LOGNAME`.
pub fn system_host() -> Result<ServiceHost, String> {
    system_host_with_env(&EnvSnapshot::capture_all())
}

/// Build the real [`ServiceHost`] using `env` for `HOME`/`XDG_CONFIG_HOME` while resolving
/// `user` and `lease_home` from the OS user database by real uid.
pub fn system_host_with_env(env: &EnvSnapshot) -> Result<ServiceHost, String> {
    #[cfg(unix)]
    let uid = rustix::process::getuid().as_raw();
    #[cfg(not(unix))]
    let uid = 0;
    let info = lookup_user_by_uid(uid)?;
    let home = aiden_profile::home_dir(env).unwrap_or_else(|| info.homedir.clone());
    let xdg_config_home = env.get("XDG_CONFIG_HOME").filter(|value| !value.is_empty()).map(PathBuf::from);
    let run: ServiceRunner = Arc::new(|command, args| {
        if command == "sudo" {
            return match Command::new(command).args(args).status_locked() {
                Ok(status) => CommandOutput { status: status.code(), stdout: String::new(), stderr: String::new() },
                Err(error) => CommandOutput { status: None, stdout: String::new(), stderr: error.to_string() },
            };
        }
        match Command::new(command).args(args).output_locked() {
            Ok(output) => CommandOutput {
                status: output.status.code(),
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            },
            Err(error) => CommandOutput { status: None, stdout: String::new(), stderr: error.to_string() },
        }
    });
    Ok(ServiceHost {
        platform: current_node_platform().to_owned(),
        home,
        uid: info.uid,
        user: info.username,
        xdg_config_home,
        lease_home: Some(info.homedir),
        run,
        read_process_environment: None,
    })
}

/// True for a process a service manager started: launchd names the job, systemd sets an
/// invocation ID (except when running on a terminal) (`runsUnderServiceManager`).
pub fn runs_under_service_manager(env: &EnvSnapshot, on_terminal: bool) -> bool {
    env.get("XPC_SERVICE_NAME") == Some(LAUNCHD_LABEL)
        || (env.get("INVOCATION_ID").is_some_and(|value| !value.is_empty()) && !on_terminal)
}

fn serve_args(launch: &ServiceLaunch) -> Result<Vec<String>, String> {
    for value in [&launch.node, &launch.entry, &launch.agent_dir, &launch.path] {
        if value.contains(['\r', '\n', '\0']) {
            return Err("Service paths cannot contain line breaks.".to_owned());
        }
    }
    let mut args = vec![launch.node.clone()];
    if !launch.entry.is_empty() {
        args.push(launch.entry.clone());
    }
    args.push("serve".to_owned());
    args.push("--no-pair".to_owned());
    Ok(args)
}

fn systemd_quote(value: &str, escape_dollars: bool) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            '$' if escape_dollars => out.push_str("$$"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// systemd unit text. Arguments are quoted and `%`, `$`, `\` and `"` escaped (`systemdUnit`).
pub fn systemd_unit(launch: &ServiceLaunch) -> Result<String, String> {
    let exec_start = serve_args(launch)?.into_iter().map(|arg| systemd_quote(&arg, true)).collect::<Vec<_>>().join(" ");
    let env_agent = systemd_quote(&format!("{PROFILE_KEY}={}", launch.agent_dir), false);
    let env_path = systemd_quote(&format!("PATH={}", launch.path), false);
    Ok([
        "[Unit]",
        "Description=Aiden server (aiden serve)",
        "",
        "[Service]",
        "Type=simple",
        &format!("ExecStart={exec_start}"),
        &format!("Environment={env_agent}"),
        &format!("Environment={env_path}"),
        "Restart=on-failure",
        "RestartSec=5",
        "",
        "[Install]",
        "WantedBy=default.target",
        "",
    ]
    .join("\n"))
}

fn xml_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            other => out.push(other),
        }
    }
    out
}

/// launchd property list. Output goes to the same `serve.log` as `serve --daemon` (`launchdPlist`).
pub fn launchd_plist(launch: &ServiceLaunch) -> Result<String, String> {
    let args = serve_args(launch)?;
    let log = Path::new(&launch.agent_dir).join("serve.log");
    let log_str = log.to_string_lossy();
    let mut lines = vec![
        r#"<?xml version="1.0" encoding="UTF-8"?>"#.to_owned(),
        r#"<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">"#
            .to_owned(),
        r#"<plist version="1.0">"#.to_owned(),
        "<dict>".to_owned(),
        format!("  <key>Label</key><string>{LAUNCHD_LABEL}</string>"),
        "  <key>ProgramArguments</key>".to_owned(),
        "  <array>".to_owned(),
    ];
    for arg in args {
        lines.push(format!("    <string>{}</string>", xml_escape(&arg)));
    }
    lines.extend([
        "  </array>".to_owned(),
        "  <key>EnvironmentVariables</key>".to_owned(),
        "  <dict>".to_owned(),
        format!("    <key>{PROFILE_KEY}</key><string>{}</string>", xml_escape(&launch.agent_dir)),
        format!("    <key>PATH</key><string>{}</string>", xml_escape(&launch.path)),
        "  </dict>".to_owned(),
        "  <key>RunAtLoad</key><true/>".to_owned(),
        "  <key>KeepAlive</key>".to_owned(),
        "  <dict><key>SuccessfulExit</key><false/></dict>".to_owned(),
        "  <key>ThrottleInterval</key><integer>5</integer>".to_owned(),
        format!("  <key>StandardOutPath</key><string>{}</string>", xml_escape(&log_str)),
        format!("  <key>StandardErrorPath</key><string>{}</string>", xml_escape(&log_str)),
        "</dict>".to_owned(),
        "</plist>".to_owned(),
        String::new(),
    ]);
    Ok(lines.join("\n"))
}

fn manager(host: &ServiceHost) -> Result<ServiceManager, String> {
    match host.platform.as_str() {
        "linux" => Ok(ServiceManager::Systemd),
        "darwin" => Ok(ServiceManager::Launchd),
        _ => Err("`aiden service` supports Linux (systemd) and macOS (launchd). Run `aiden serve --daemon` instead."
            .to_owned()),
    }
}

/// Path to the service definition file on `host` (`serviceFile`).
pub fn service_file(host: &ServiceHost) -> Result<PathBuf, String> {
    match manager(host)? {
        ServiceManager::Systemd => {
            let base = host.xdg_config_home.clone().unwrap_or_else(|| host.home.join(".config"));
            Ok(base.join("systemd").join("user").join(SYSTEMD_UNIT))
        }
        ServiceManager::Launchd => {
            Ok(host.home.join("Library").join("LaunchAgents").join(format!("{LAUNCHD_LABEL}.plist")))
        }
    }
}

fn run_cmd(host: &ServiceHost, command: &str, args: &[&str]) -> CommandOutput {
    let owned: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    (host.run)(command, &owned)
}

fn must(host: &ServiceHost, command: &str, args: &[&str], failure: &str) -> Result<String, String> {
    let result = run_cmd(host, command, args);
    if result.status != Some(0) {
        let detail = if !result.stderr.trim().is_empty() {
            result.stderr.trim().to_owned()
        } else if !result.stdout.trim().is_empty() {
            result.stdout.trim().to_owned()
        } else {
            match result.status {
                Some(code) => format!("exit {code}"),
                None => "exit null".to_owned(),
            }
        };
        return Err(format!("{failure} ({command} {}: {detail})", args.join(" ")));
    }
    Ok(result.stdout)
}

fn write_file_mode(path: &Path, content: &str, mode: u32) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(mode)
            .open(path)
            .map_err(|error| error.to_string())?;
        file.write_all(content.as_bytes()).map_err(|error| error.to_string())?;
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
        fs::write(path, content).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn create_dir_mode(path: &Path, mode: u32) -> Result<(), String> {
    if path.exists() {
        return Ok(());
    }
    let mut missing = Vec::new();
    let mut cur = path;
    while !cur.exists() {
        missing.push(cur.to_path_buf());
        match cur.parent() {
            Some(parent) if parent != cur => cur = parent,
            _ => break,
        }
    }
    for dir in missing.into_iter().rev() {
        match fs::create_dir(&dir) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).ok();
                }
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    let _ = mode;
    Ok(())
}

/// Result of [`install_service`] (`InstallResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallResult {
    /// Service manager that was configured.
    pub manager: ServiceManager,
    /// Service definition file written.
    pub file: PathBuf,
    /// Something the person still has to do, such as enabling lingering or automatic login.
    pub warning: Option<String>,
    /// The service file this install replaced, kept until the new server is known to start.
    pub previous: Option<String>,
}

/// Put back the service file a failed reinstall replaced, and start it again (`restoreService`).
pub fn restore_service(host: &ServiceHost, previous: &str) -> Result<(), String> {
    let kind = manager(host)?;
    let file = service_file(host)?;
    if kind == ServiceManager::Systemd {
        write_file_mode(&file, previous, 0o644)?;
        let _ = run_cmd(host, "systemctl", &["--user", "daemon-reload"]);
        let _ = run_cmd(host, "systemctl", &["--user", "restart", SYSTEMD_UNIT]);
        return Ok(());
    }
    let target_job = format!("gui/{}/{LAUNCHD_LABEL}", host.uid);
    let target_domain = format!("gui/{}", host.uid);
    let file_str = file.to_string_lossy().into_owned();
    let _ = run_cmd(host, "launchctl", &["bootout", &target_job]);
    write_file_mode(&file, previous, 0o644)?;
    let _ = run_cmd(host, "launchctl", &["bootstrap", &target_domain, &file_str]);
    Ok(())
}

/// Write the service file, then (re)start the service so it runs the new file (`installService`).
pub fn install_service(host: &ServiceHost, launch: &ServiceLaunch) -> Result<InstallResult, String> {
    let kind = manager(host)?;
    let file = service_file(host)?;
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    // launchd opens serve.log in the agent directory before the process starts, so it must exist.
    create_dir_mode(Path::new(&launch.agent_dir), 0o700)?;
    let previous =
        if file.exists() { Some(fs::read_to_string(&file).map_err(|error| error.to_string())?) } else { None };
    if kind == ServiceManager::Systemd {
        let unit = systemd_unit(launch)?;
        write_file_mode(&file, &unit, 0o644)?;
        let apply = (|| {
            must(
                host,
                "systemctl",
                &["--user", "daemon-reload"],
                "systemd user services are not available in this session. Log in as this user over SSH (not with su or sudo), or run `aiden serve --daemon` instead",
            )?;
            must(host, "systemctl", &["--user", "enable", SYSTEMD_UNIT], "Could not enable the Aiden service")?;
            must(host, "systemctl", &["--user", "restart", SYSTEMD_UNIT], "Could not start the Aiden service")?;
            Ok::<(), String>(())
        })();
        if let Err(error) = apply {
            if let Some(ref prev) = previous {
                restore_service(host, prev).ok();
                return Err(error);
            }
            let _ = run_cmd(host, "systemctl", &["--user", "disable", "--now", SYSTEMD_UNIT]);
            fs::remove_file(&file).ok();
            let _ = run_cmd(host, "systemctl", &["--user", "daemon-reload"]);
            return Err(error);
        }
        let linger = run_cmd(host, "loginctl", &["show-user", &host.user, "--property=Linger", "--value"]);
        if linger.status == Some(0) && linger.stdout.trim() == "yes" {
            return Ok(InstallResult { manager: kind, file, warning: None, previous });
        }
        if run_cmd(host, "loginctl", &["enable-linger", &host.user]).status == Some(0) {
            return Ok(InstallResult { manager: kind, file, warning: None, previous });
        }
        return Ok(InstallResult {
            manager: kind,
            file,
            warning: Some(
                "The server stops when you log out and does not start at boot until you run `sudo loginctl enable-linger $USER` once."
                    .to_owned(),
            ),
            previous,
        });
    }
    let plist = launchd_plist(launch)?;
    write_file_mode(&file, &plist, 0o644)?;
    let target = format!("gui/{}", host.uid);
    let target_job = format!("{target}/{LAUNCHD_LABEL}");
    let file_str = file.to_string_lossy().into_owned();
    let apply = (|| {
        let _ = run_cmd(host, "launchctl", &["bootout", &target_job]);
        must(host, "launchctl", &["enable", &target_job], "Could not enable the Aiden service")?;
        must(
            host,
            "launchctl",
            &["bootstrap", &target, &file_str],
            "Could not load the Aiden service. Run `aiden service install` from a session logged in to this Mac's desktop",
        )?;
        Ok::<(), String>(())
    })();
    if let Err(error) = apply {
        match previous {
            None => {
                fs::remove_file(&file).ok();
            }
            Some(ref prev) => {
                restore_service(host, prev).ok();
            }
        }
        return Err(error);
    }
    Ok(InstallResult {
        manager: kind,
        file,
        warning: Some(
            "On a Mac the server runs while you are logged in. For a Mac without a screen, turn on automatic login in System Settings → Users & Groups."
                .to_owned(),
        ),
        previous,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ServiceIdentity {
    loaded: bool,
    profile: Option<String>,
    file_contents: Option<String>,
}

fn is_canonical_absolute_posix(value: &str) -> bool {
    if !value.starts_with('/') {
        return false;
    }
    if value == "/" {
        return true;
    }
    if value.ends_with('/') {
        return false;
    }
    value[1..].split('/').all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

fn checked_profile(value: &str) -> Result<String, String> {
    if value.contains(['\r', '\n', '\0']) || !is_canonical_absolute_posix(value) {
        return Err("The installed Aiden service has an unrecognized profile; it was not changed.".to_owned());
    }
    Ok(value.to_owned())
}

fn xml_unescape_strict(encoded: &str) -> Result<String, String> {
    let mut out = String::with_capacity(encoded.len());
    let bytes = encoded.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            let rest = &encoded[i..];
            if rest.starts_with("&amp;") {
                out.push('&');
                i += 5;
            } else if rest.starts_with("&lt;") {
                out.push('<');
                i += 4;
            } else if rest.starts_with("&gt;") {
                out.push('>');
                i += 4;
            } else if rest.starts_with("&quot;") {
                out.push('"');
                i += 6;
            } else {
                return Err("Unrecognized installed service profile.".to_owned());
            }
        } else if let Some(ch) = encoded[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    Ok(out)
}

fn unescape_systemd_quoted(raw: &str) -> Result<String, String> {
    let mut unescaped = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('"') => unescaped.push('"'),
                Some('\\') => unescaped.push('\\'),
                _ => return Err("Unrecognized installed service profile.".to_owned()),
            }
        } else {
            unescaped.push(ch);
        }
    }
    if unescaped.replace("%%", "").contains('%') {
        return Err("Unrecognized installed service profile.".to_owned());
    }
    Ok(unescaped.replace("%%", "%"))
}

fn file_profile(host: &ServiceHost, content: &str) -> Result<String, String> {
    if manager(host)? == ServiceManager::Launchd {
        if !content.contains(&format!("<key>Label</key><string>{LAUNCHD_LABEL}</string>"))
            || !content.contains("<key>ProgramArguments</key>")
            || !content.contains("<string>serve</string>\n    <string>--no-pair</string>")
            || !content.contains("<key>EnvironmentVariables</key>")
        {
            return Err("Unrecognized installed service profile.".to_owned());
        }
        let Some(re) = LAUNCHD_PROFILE_RE.as_ref() else {
            return Err("Unrecognized installed service profile.".to_owned());
        };
        let matches: Vec<_> = re.captures_iter(content).collect();
        let key_count = content.matches("<key>AIDEN_CODING_AGENT_DIR</key>").count();
        if matches.len() != 1 || key_count != 1 {
            return Err("Unrecognized installed service profile.".to_owned());
        }
        let encoded = matches[0].get(1).map(|m| m.as_str()).unwrap_or("");
        let decoded = xml_unescape_strict(encoded)?;
        return checked_profile(&decoded);
    }
    if !content.starts_with("[Unit]\nDescription=Aiden server (aiden serve)\n\n[Service]\nType=simple\n")
        || !content.contains(" \"serve\" \"--no-pair\"\n")
        || !content.contains("\nRestart=on-failure\nRestartSec=5\n\n[Install]\nWantedBy=default.target\n")
    {
        return Err("Unrecognized installed service profile.".to_owned());
    }
    let Some(env_re) = SYSTEMD_ENV_LINE_RE.as_ref() else {
        return Err("Unrecognized installed service profile.".to_owned());
    };
    let Some(forbidden_re) = SYSTEMD_ENV_FORBIDDEN_RE.as_ref() else {
        return Err("Unrecognized installed service profile.".to_owned());
    };
    let Some(profile_re) = SYSTEMD_PROFILE_VALUE_RE.as_ref() else {
        return Err("Unrecognized installed service profile.".to_owned());
    };
    let assignments: Vec<&str> = content.split('\n').filter(|line| env_re.is_match(line)).collect();
    let profile_prefix = format!("Environment=\"{PROFILE_KEY}=");
    let lines: Vec<&str> = assignments.iter().copied().filter(|line| line.starts_with(&profile_prefix)).collect();
    if assignments.len() != 2
        || lines.len() != 1
        || !assignments.iter().any(|line| line.starts_with("Environment=\"PATH="))
        || forbidden_re.is_match(content)
    {
        return Err("Unrecognized installed service profile.".to_owned());
    }
    let Some(captures) = profile_re.captures(lines[0]) else {
        return Err("Unrecognized installed service profile.".to_owned());
    };
    let raw = captures.get(1).map(|m| m.as_str()).unwrap_or("");
    if raw.replace("%%", "").contains('%') {
        return Err("Unrecognized installed service profile.".to_owned());
    }
    let decoded = unescape_systemd_quoted(raw)?;
    checked_profile(&decoded)
}

fn manager_property(host: &ServiceHost, property: &str) -> Result<(String, serde_json::Value), String> {
    let result = run_cmd(
        host,
        "busctl",
        &[
            "--user",
            "--json=short",
            "get-property",
            "org.freedesktop.systemd1",
            "/org/freedesktop/systemd1/unit/aiden_2eservice",
            "org.freedesktop.systemd1.Service",
            property,
        ],
    );
    if result.status != Some(0) {
        return Err("Cannot inspect the installed Aiden service; it was not changed.".to_owned());
    }
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&result.stdout) else {
        return Err("Cannot inspect the installed Aiden service; it was not changed.".to_owned());
    };
    let Some(object) = parsed.as_object() else {
        return Err("Cannot inspect the installed Aiden service; it was not changed.".to_owned());
    };
    let Some(ty) = object.get("type").and_then(serde_json::Value::as_str) else {
        return Err("Cannot inspect the installed Aiden service; it was not changed.".to_owned());
    };
    let Some(data) = object.get("data") else {
        return Err("Cannot inspect the installed Aiden service; it was not changed.".to_owned());
    };
    Ok((ty.to_owned(), data.clone()))
}

fn service_identity(host: &ServiceHost) -> Result<ServiceIdentity, String> {
    let file = service_file(host)?;
    let file_contents = if file.exists() { Some(fs::read_to_string(&file).map_err(|e| e.to_string())?) } else { None };
    let kind = manager(host)?;
    if kind == ServiceManager::Launchd {
        let target = format!("gui/{}/{LAUNCHD_LABEL}", host.uid);
        let result = run_cmd(host, "launchctl", &["print", &target]);
        if result.status == Some(0) {
            let Some(block_re) = LAUNCHCTL_ENV_BLOCK_RE.as_ref() else {
                return Err("Cannot identify the loaded Aiden service profile; it was not changed.".to_owned());
            };
            let blocks: Vec<_> = block_re.captures_iter(&result.stdout).collect();
            if blocks.len() != 1 {
                return Err("Cannot identify the loaded Aiden service profile; it was not changed.".to_owned());
            }
            let block_body = blocks[0].get(1).map(|m| m.as_str()).unwrap_or("");
            let prefix = format!("\t\t{PROFILE_KEY} => ");
            let lines: Vec<&str> = block_body.split('\n').filter(|line| line.starts_with(&prefix)).collect();
            if lines.len() != 1 {
                return Err("Cannot identify the loaded Aiden service profile; it was not changed.".to_owned());
            }
            let profile = checked_profile(&lines[0][prefix.len()..])?;
            return Ok(ServiceIdentity { loaded: true, profile: Some(profile), file_contents });
        }
        if result.status != Some(113) || !result.stderr.contains(&format!("Could not find service \"{LAUNCHD_LABEL}\""))
        {
            return Err("Cannot inspect the installed Aiden service; it was not changed.".to_owned());
        }
    } else {
        let state = run_cmd(host, "systemctl", &["--user", "show", SYSTEMD_UNIT, "--property=LoadState", "--value"]);
        if state.status != Some(0) {
            return Err("Cannot inspect the installed Aiden service; it was not changed.".to_owned());
        }
        let load_state = state.stdout.trim();
        if load_state == "loaded" {
            let fragment =
                run_cmd(host, "systemctl", &["--user", "show", SYSTEMD_UNIT, "--property=FragmentPath", "--value"]);
            let fragment_path = fragment.stdout.strip_suffix('\n').unwrap_or(&fragment.stdout);
            if fragment.status != Some(0) || Path::new(fragment_path) != file {
                return Err("The loaded Aiden service has an unrecognized service file; it was not changed.".to_owned());
            }
            let (env_ty, env_data) = manager_property(host, "Environment")?;
            let (files_ty, files_data) = manager_property(host, "EnvironmentFiles")?;
            let (unset_ty, unset_data) = manager_property(host, "UnsetEnvironment")?;
            let env_arr = env_data.as_array();
            let files_arr = files_data.as_array();
            let unset_arr = unset_data.as_array();
            if env_ty != "as"
                || !env_arr.is_some_and(|items| items.iter().all(serde_json::Value::is_string))
                || files_ty != "a(sb)"
                || !files_arr.is_some_and(Vec::is_empty)
                || unset_ty != "as"
                || !unset_arr.is_some_and(Vec::is_empty)
            {
                return Err("Cannot identify the loaded Aiden service profile; it was not changed.".to_owned());
            }
            let key_prefix = format!("{PROFILE_KEY}=");
            let matches: Vec<&str> = env_arr
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
                .filter(|item| item.starts_with(&key_prefix))
                .collect();
            if matches.len() != 1 {
                return Err("Cannot identify the loaded Aiden service profile; it was not changed.".to_owned());
            }
            let profile = checked_profile(&matches[0][key_prefix.len()..])?;
            let (pid_ty, pid_data) = manager_property(host, "MainPID")?;
            let Some(pid_u64) = pid_data.as_u64() else {
                return Err("Cannot inspect the running Aiden service; it was not changed.".to_owned());
            };
            let Ok(pid) = u32::try_from(pid_u64) else {
                return Err("Cannot inspect the running Aiden service; it was not changed.".to_owned());
            };
            if pid_ty != "u" {
                return Err("Cannot inspect the running Aiden service; it was not changed.".to_owned());
            }
            if pid > 0 {
                let process_env_bytes = match &host.read_process_environment {
                    Some(reader) => reader(pid)
                        .map_err(|_| "Cannot inspect the running Aiden service; it was not changed.".to_owned())?,
                    None => fs::read(format!("/proc/{pid}/environ"))
                        .map_err(|_| "Cannot inspect the running Aiden service; it was not changed.".to_owned())?,
                };
                let key_prefix_bytes = key_prefix.as_bytes();
                let actual: Vec<&[u8]> = process_env_bytes
                    .split(|&byte| byte == 0)
                    .filter(|entry| entry.starts_with(key_prefix_bytes))
                    .collect();
                let matches_profile = actual.len() == 1
                    && std::str::from_utf8(&actual[0][key_prefix_bytes.len()..]).ok() == Some(profile.as_str());
                if !matches_profile {
                    return Err(
                        "The running Aiden service differs from its loaded profile; it was not changed.".to_owned()
                    );
                }
            }
            return Ok(ServiceIdentity { loaded: true, profile: Some(profile), file_contents });
        }
        if load_state != "not-found" {
            return Err("Cannot inspect the installed Aiden service; it was not changed.".to_owned());
        }
    }
    if file_contents.is_some() && kind == ServiceManager::Systemd {
        let mut dirs = Vec::new();
        if let Some(parent) = file.parent() {
            dirs.push(parent.join(format!("{SYSTEMD_UNIT}.d")));
        }
        dirs.extend([
            PathBuf::from("/etc/systemd/user/aiden.service.d"),
            PathBuf::from("/run/systemd/user/aiden.service.d"),
            PathBuf::from("/usr/local/lib/systemd/user/aiden.service.d"),
            PathBuf::from("/usr/lib/systemd/user/aiden.service.d"),
        ]);
        for dir in dirs {
            if let Ok(entries) = fs::read_dir(&dir)
                && entries.flatten().any(|entry| entry.file_name().to_string_lossy().ends_with(".conf"))
            {
                return Err("Cannot identify the installed Aiden service profile with overrides; it was not changed."
                    .to_owned());
            }
        }
    }
    let profile = match &file_contents {
        Some(contents) => Some(file_profile(host, contents)?),
        None => None,
    };
    Ok(ServiceIdentity { loaded: false, profile, file_contents })
}

/// Stop the service and remove its file (`uninstallService`). Returns `false` when nothing was
/// installed.
pub fn uninstall_service(host: &ServiceHost, loaded: bool) -> Result<bool, String> {
    let kind = manager(host)?;
    let file = service_file(host)?;
    if !file.exists() && !loaded {
        return Ok(false);
    }
    let target_job = format!("gui/{}/{LAUNCHD_LABEL}", host.uid);
    let (command, args): (&str, Vec<&str>) = if kind == ServiceManager::Systemd {
        ("systemctl", vec!["--user", "stop", SYSTEMD_UNIT])
    } else {
        ("launchctl", vec!["bootout", &target_job])
    };
    let stopped = run_cmd(host, command, &args);
    let output = format!("{}\n{}", stopped.stderr, stopped.stdout).trim().to_owned();
    let benign_not_loaded =
        stopped.status.is_some() && !loaded && NOT_LOADED_RE.as_ref().is_some_and(|re| re.is_match(&output));
    if stopped.status != Some(0) && !benign_not_loaded {
        let detail = if output.is_empty() {
            match stopped.status {
                Some(code) => format!("exit {code}"),
                None => "exit null".to_owned(),
            }
        } else {
            output
        };
        return Err(format!(
            "Could not stop the Aiden service ({command} {}: {detail}). It is still installed; fix that and run `aiden service uninstall` again.",
            args.join(" ")
        ));
    }
    if kind == ServiceManager::Systemd {
        let disabled = run_cmd(host, "systemctl", &["--user", "disable", SYSTEMD_UNIT]);
        let disable_out = format!("{}\n{}", disabled.stderr, disabled.stdout).trim().to_owned();
        let benign_missing = disabled.status.is_some()
            && !file.exists()
            && UNIT_FILE_MISSING_RE.as_ref().is_some_and(|re| re.is_match(&disable_out));
        if disabled.status != Some(0) && !benign_missing {
            let detail = if disable_out.is_empty() {
                match disabled.status {
                    Some(code) => format!("exit {code}"),
                    None => "exit null".to_owned(),
                }
            } else {
                disable_out
            };
            return Err(format!(
                "Could not disable the Aiden service ({detail}). Its file and route were left in place."
            ));
        }
    }
    fs::remove_file(&file).ok();
    if kind == ServiceManager::Systemd {
        let _ = run_cmd(host, "systemctl", &["--user", "daemon-reload"]);
    }
    Ok(true)
}

/// Service status snapshot (`serviceStatus`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ServiceStatus {
    /// Service definition file exists.
    pub installed: bool,
    /// Service manager kind.
    pub manager: ServiceManager,
    /// Service definition file path.
    pub file: PathBuf,
    /// Whether the service is currently active / running.
    pub active: bool,
    /// Where to view logs.
    pub logs: String,
}

/// Inspect the installed service status (`serviceStatus`).
pub fn service_status(host: &ServiceHost) -> Result<ServiceStatus, String> {
    let kind = manager(host)?;
    let file = service_file(host)?;
    let installed = file.exists();
    if kind == ServiceManager::Systemd {
        let active = run_cmd(host, "systemctl", &["--user", "is-active", SYSTEMD_UNIT]).stdout.trim() == "active";
        return Ok(ServiceStatus {
            installed,
            manager: kind,
            file,
            active,
            logs: format!("journalctl --user -u {SYSTEMD_UNIT}"),
        });
    }
    let target = format!("gui/{}/{LAUNCHD_LABEL}", host.uid);
    let printed = run_cmd(host, "launchctl", &["print", &target]);
    let active =
        printed.status == Some(0) && LAUNCHCTL_RUNNING_RE.as_ref().is_some_and(|re| re.is_match(&printed.stdout));
    Ok(ServiceStatus {
        installed,
        manager: kind,
        file,
        active,
        logs: "serve.log in the Aiden agent directory".to_owned(),
    })
}

/// Parsed flags for `aiden service install` (`parseInstallFlags`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallFlags {
    /// Explicit `--network` choice, if given.
    pub network: Option<RemoteNetwork>,
    /// Whether to show a pairing code after install (`--no-pair` sets `false`).
    pub pair: bool,
}

/// Parse `aiden service install` flags (`parseInstallFlags`).
pub fn parse_install_flags(args: &[&str]) -> Result<InstallFlags, String> {
    let mut network: Option<RemoteNetwork> = None;
    let mut pair = true;
    let mut index = 0;
    while index < args.len() {
        let arg = args[index];
        if arg == "--no-pair" {
            pair = false;
        } else if arg == "--network" || arg.starts_with("--network=") {
            let value = if arg == "--network" {
                index += 1;
                args.get(index).copied().unwrap_or("")
            } else {
                &arg["--network=".len()..]
            };
            network = Some(
                RemoteNetwork::parse(value)
                    .ok_or_else(|| "Usage: aiden service install --network local|tailscale|both".to_owned())?,
            );
        } else {
            return Err(SERVICE_USAGE.to_owned());
        }
        index += 1;
    }
    Ok(InstallFlags { network, pair })
}

/// Sources for [`choose_network`] (`NetworkChoiceSources`).
#[derive(Default)]
pub struct NetworkChoiceSources {
    /// Override for reading Tailscale facts.
    pub facts: Option<Arc<dyn Fn() -> BoxFut<'static, TailscaleFacts> + Send + Sync>>,
    /// Override for checking cloud metadata.
    pub cloud: Option<Arc<dyn Fn() -> BoxFut<'static, bool> + Send + Sync>>,
    /// Override for interactive network prompt.
    pub ask: Option<Arc<dyn Fn(NetworkQuestion) -> BoxFut<'static, RemoteNetwork> + Send + Sync>>,
}

/// Interactive network-choice prompt over `input`/`output` (`askNetwork` in `service.ts`).
pub fn ask_network_io<R: BufRead, W: Write>(
    question: &NetworkQuestion,
    input: &mut R,
    output: &mut W,
) -> RemoteNetwork {
    output.write_all(question.text.as_bytes()).ok();
    output.flush().ok();
    let default_digit = question.recommended.choice_digit();
    let mut line = String::new();
    loop {
        write!(output, "Choose 1, 2 or 3 [{default_digit}]: ").ok();
        output.flush().ok();
        line.clear();
        match input.read_line(&mut line) {
            Ok(0) | Err(_) => return question.recommended,
            Ok(_) => {}
        }
        let trimmed = line.trim();
        let answer = if trimmed.is_empty() { default_digit } else { trimmed };
        match answer {
            "1" => return RemoteNetwork::Local,
            "2" => return RemoteNetwork::Tailscale,
            "3" => return RemoteNetwork::Both,
            _ => {}
        }
    }
}

async fn ask_network(question: NetworkQuestion) -> RemoteNetwork {
    let fallback = question.recommended;
    tokio::task::spawn_blocking(move || {
        let stdin = io::stdin();
        let stdout = io::stdout();
        let mut reader = stdin.lock();
        let mut writer = stdout.lock();
        ask_network_io(&question, &mut reader, &mut writer)
    })
    .await
    .unwrap_or(fallback)
}

/// The install's network: asked in a terminal with the suggestion as the default; without one,
/// the suggestion only when Tailscale is ready (`chooseNetwork`).
pub async fn choose_network(host: &ServiceHost, interactive: bool, sources: NetworkChoiceSources) -> RemoteNetwork {
    let ts_host = TailscaleHost { platform: host.platform.clone(), uid: host.uid, user: host.user.clone() };
    let facts_fut = async {
        match sources.facts {
            Some(ref read) => read().await,
            None => read_system_tailscale_facts(&ts_host, TAILSCALE_FACTS_TIMEOUT_MS, None).await,
        }
    };
    let cloud_fut = async {
        match sources.cloud {
            Some(ref cloud) => cloud().await,
            None => looks_like_cloud_server(300).await,
        }
    };
    let (facts, cloud) = tokio::join!(facts_fut, cloud_fut);
    let question = network_question(&facts, cloud, &host.platform);
    if interactive {
        return match sources.ask {
            Some(ask) => ask(question).await,
            None => ask_network(question).await,
        };
    }
    if tailscale_ready(&facts) { question.recommended } else { RemoteNetwork::Local }
}

/// Offline route release dependencies (`OfflineRouteRelease`).
#[derive(Default)]
pub struct OfflineRouteRelease {
    /// `None` = auto-detect system Tailscale; `Some(None)` = Tailscale not installed; `Some(Some(r))` = fake runner.
    pub runner: Option<Option<Arc<dyn TailscaleCommandRunner>>>,
    /// Optional isolated UDP route-lock port for parallel tests.
    pub route_lock_port: Option<u16>,
}

fn tailscale_reason(code: &str) -> &str {
    match code {
        "tailscale_route_conflict" => "the route there is no longer Aiden's",
        "tailscale_not_installed" => "Tailscale is not installed",
        other => other,
    }
}

fn clear_saved_tailscale_ownership(path: &Path) -> Result<(), String> {
    let _lease = acquire_lease(path)?;
    let mut doc: serde_json::Value = match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|error| format!("Cannot read {}: {error}", path.display()))?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => serde_json::json!({}),
        Err(error) => return Err(format!("Cannot read {}: {error}", path.display())),
    };
    let Some(map) = doc.as_object_mut() else {
        return Err(format!("Cannot read {}: expected JSON object", path.display()));
    };
    map.remove("tailscaleOwnership");
    crate::serve_lifetime::atomic_json(path, &doc)
}

/// Take down Aiden's Tailscale Serve route before/after the service goes away
/// (`releaseTailscaleRoute`).
pub async fn release_tailscale_route(agent_dir: &Path, offline: OfflineRouteRelease) -> Option<String> {
    let status = remote_server_status(agent_dir, 5_000).await;
    if let Some(ref s) = status
        && s.remote_off != Some(true)
        && s.unanswered != Some(true)
    {
        if s.tailscale_route_state.as_deref() == Some("reconciliation_required") {
            return Some(UNFINISHED_CHANGE.to_owned());
        }
        if s.tailscale_connected != Some(true) {
            return None;
        }
        return match remote_daemon_command(agent_dir, "remote", &["tailscale-disconnect"]).await {
            Ok(_) => Some(ROUTE_REMOVED.to_owned()),
            Err(error) => Some(format!("Could not remove Aiden's Tailscale route ({error}). {ROUTE_BY_HAND}")),
        };
    }

    let remote_file = agent_dir.join("remote.json");
    let saved: serde_json::Value =
        fs::read_to_string(&remote_file).ok().and_then(|text| serde_json::from_str(&text).ok())?;
    let obj = saved.as_object()?;
    if obj.get("tailscalePendingOutcome").is_some_and(|value| !value.is_null() && value.as_bool() != Some(false)) {
        return Some(UNFINISHED_CHANGE.to_owned());
    }
    let ownership_val = obj.get("tailscaleOwnership")?;
    let ownership_obj = ownership_val.as_object()?;
    let target = ownership_obj.get("target").and_then(serde_json::Value::as_str).filter(|s| !s.is_empty())?.to_owned();
    let path = ownership_obj.get("path").and_then(serde_json::Value::as_str).unwrap_or("/api/aiden/v1").to_owned();
    let ownership = TailscaleOwnership { path, target: target.clone() };

    let runner = match offline.runner {
        Some(injected) => injected,
        None => SystemTailscaleRunner::detect(current_node_platform()),
    };
    let options = ControllerOptions { route_lock_port: offline.route_lock_port, ..Default::default() };
    let controller = TailscaleController::new(runner, options);
    let remote_file_clear = remote_file.clone();
    let clear_ownership = Arc::new(move || -> BoxFut<'static, Result<(), String>> {
        let path = remote_file_clear.clone();
        Box::pin(async move { clear_saved_tailscale_ownership(&path) })
    });

    match controller.disconnect(&target, Some(ownership), Some(clear_ownership)).await {
        Ok(()) => Some(ROUTE_REMOVED.to_owned()),
        Err(reason) => {
            Some(format!("Could not remove Aiden's Tailscale route ({}). {ROUTE_BY_HAND}", tailscale_reason(&reason)))
        }
    }
}

/// The Tailscale network a server already uses, read from its saved Remote settings
/// (`savedNetwork`).
pub fn saved_network(agent_dir: &Path) -> Option<RemoteNetwork> {
    let text = fs::read_to_string(agent_dir.join("remote.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    match value.get("connectionMode").and_then(serde_json::Value::as_str) {
        Some("tailscale") => Some(RemoteNetwork::Tailscale),
        Some("both") => Some(RemoteNetwork::Both),
        _ => None,
    }
}

/// Which networks really reach the server (`reachableNetwork`).
pub fn reachable_network(status: Option<&ServerReachability>) -> Option<RemoteNetwork> {
    let status = status?;
    if status.enabled == Some(false) || status.running == Some(false) {
        return None;
    }
    if status.tailscale_route_state.as_deref() == Some("reconciliation_required") {
        return None;
    }
    let mode = status.connection_mode.as_deref();
    let lan = matches!(mode, Some("lan" | "both"));
    let tailscale = matches!(mode, Some("tailscale" | "both")) && status.tailscale_connected == Some(true);
    match (lan, tailscale) {
        (true, true) => Some(RemoteNetwork::Both),
        (true, false) => Some(RemoteNetwork::Local),
        (false, true) => Some(RemoteNetwork::Tailscale),
        (false, false) => None,
    }
}

/// Whether a failed network change was Tailscale refusing this user Serve settings
/// (`isTailscalePermissionDenied`).
pub fn is_tailscale_permission_denied(message: &str) -> bool {
    message == "tailscale_permission_denied"
        || tailscale_setup_message("tailscale_permission_denied").as_deref() == Some(message)
}

/// Acquire an exclusive cross-process lease on `file` (`acquireLease`), delegating to
/// [`crate::serve_lifetime::acquire_lease`] so legacy live-owner checks, `argv` recording, and
/// fsynced atomic metadata share one implementation.
pub fn acquire_lease(file: &Path) -> Result<ServiceLease, String> {
    crate::serve_lifetime::acquire_lease(file, false, None)
}

/// Signal that interrupts a foreground pairing window after `service install`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceSignal {
    /// `SIGINT` (Ctrl+C).
    SigInt,
    /// `SIGTERM`.
    SigTerm,
    /// `SIGHUP` (dropped SSH session).
    SigHup,
}

async fn wait_for_server(agent_dir: &Path, timeout_ms: u64, env: &EnvSnapshot) -> Result<bool, String> {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
    while tokio::time::Instant::now() < deadline {
        if crate::serve_lifetime::daemon_status(agent_dir, env)?.running {
            return Ok(true);
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        tokio::time::sleep(remaining.min(Duration::from_millis(250))).await;
    }
    Ok(false)
}

/// `ServerStderr` adapter forwarding into an [`OutputWriter`].
struct WriterStderr {
    writer: OutputWriter,
    tty: bool,
}

impl ServerStderr for WriterStderr {
    fn write(&self, text: &str) {
        (self.writer)(text);
    }

    fn is_tty(&self) -> bool {
        self.tty
    }
}

/// Build the default [`ServerAnalyticsContext`] for `agent_dir` (`serverAnalyticsContext`).
pub fn server_analytics_context(
    agent_dir: &Path,
    env: &EnvSnapshot,
    write_err: OutputWriter,
    stderr_tty: bool,
) -> ServerAnalyticsContext {
    let app_dir = env
        .get("AIDEN_CLI_ENTRY")
        .filter(|value| !value.is_empty())
        .and_then(|entry| Path::new(entry).parent().map(Path::to_path_buf))
        .or_else(|| std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)))
        .unwrap_or_else(|| agent_dir.to_path_buf());
    ServerAnalyticsContext {
        agent_dir: agent_dir.to_path_buf(),
        app_dir,
        env: env.clone(),
        stderr: Arc::new(WriterStderr { writer: write_err, tty: stderr_tty }),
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

/// Live `std::io::Write` sink forwarding UTF-8 chunks directly to an [`OutputWriter`] as soon as
/// they are written (used so pairing codes appear while the window is open, not after it closes).
struct LiveCallbackWriter {
    writer: OutputWriter,
    pending: Vec<u8>,
}

impl LiveCallbackWriter {
    fn new(writer: OutputWriter) -> Self {
        Self { writer, pending: Vec::new() }
    }

    fn drain_valid_utf8(&mut self) {
        loop {
            if self.pending.is_empty() {
                return;
            }
            match std::str::from_utf8(&self.pending) {
                Ok(text) => {
                    (self.writer)(text);
                    self.pending.clear();
                    return;
                }
                Err(err) => {
                    let valid = err.valid_up_to();
                    if valid > 0 {
                        if let Ok(prefix) = std::str::from_utf8(&self.pending[..valid]) {
                            (self.writer)(prefix);
                        }
                        self.pending.drain(..valid);
                        continue;
                    }
                    if let Some(invalid_len) = err.error_len() {
                        (self.writer)("\u{FFFD}");
                        self.pending.drain(..invalid_len);
                        continue;
                    }
                    // Trailing incomplete UTF-8 sequence; wait for the next write or flush.
                    return;
                }
            }
        }
    }
}

impl Write for LiveCallbackWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(buf);
        self.drain_valid_utf8();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.pending.is_empty() {
            let text = String::from_utf8_lossy(&self.pending).into_owned();
            self.pending.clear();
            (self.writer)(&text);
        }
        Ok(())
    }
}

impl Drop for LiveCallbackWriter {
    fn drop(&mut self) {
        self.flush().ok();
    }
}

/// Ready-check callback for [`service_command`].
pub type ReadyCheckFn = Arc<dyn Fn(PathBuf, u64) -> BoxFut<'static, bool> + Send + Sync>;
/// Remote daemon command callback for [`service_command`].
pub type RemoteCommandFn = Arc<dyn Fn(Vec<String>) -> BoxFut<'static, Result<serde_json::Value, String>> + Send + Sync>;
/// Pairing callback for [`service_command`].
pub type PairWindowFn = Arc<dyn Fn(String, CancellationToken) -> BoxFut<'static, Option<String>> + Send + Sync>;
/// Route-release callback for [`service_command`].
pub type ReleaseRouteFn = Arc<dyn Fn(PathBuf) -> BoxFut<'static, Result<Option<String>, String>> + Send + Sync>;
/// Operator-elevation callback for [`service_command`].
pub type AllowOperatorFn = Arc<dyn Fn(ServiceHost) -> BoxFut<'static, bool> + Send + Sync>;
/// Daemon running check callback for [`service_command`].
pub type DaemonRunningFn = Arc<dyn Fn(PathBuf) -> BoxFut<'static, bool> + Send + Sync>;
/// Daemon stop callback for [`service_command`].
pub type StopDaemonFn = Arc<dyn Fn(PathBuf) -> BoxFut<'static, Result<(), String>> + Send + Sync>;
/// Output writer callback for [`service_command`].
pub type OutputWriter = Arc<dyn Fn(&str) + Send + Sync>;

/// What [`service_command`] talks to once the service is installed (`ServiceCommandOptions`).
#[derive(Default)]
pub struct ServiceCommandOptions {
    /// Timeout waiting for the newly installed service to become ready (default 30_000 ms).
    pub ready_timeout_ms: Option<u64>,
    /// Override waiting for the service's server to answer.
    pub ready: Option<ReadyCheckFn>,
    /// Override sending a `remote` command to the running server.
    pub remote: Option<RemoteCommandFn>,
    /// Override showing the pairing code; receives `(transport, cancel_token)`.
    pub pair: Option<PairWindowFn>,
    /// Whether stdout/stdin is a terminal.
    pub tty: Option<bool>,
    /// Analytics notice context override (defaults to [`server_analytics_context`]).
    pub analytics: Option<ServerAnalyticsContext>,
    /// Override releasing the stopped service profile's owned route.
    pub release_route: Option<ReleaseRouteFn>,
    /// Override asking and running `sudo tailscale set --operator=<user>`.
    pub allow_tailscale_operator: Option<AllowOperatorFn>,
    /// Override CLI entry path (`AIDEN_CLI_ENTRY`).
    pub cli_entry: Option<PathBuf>,
    /// Override executable path (`process.execPath`).
    pub exec_path: Option<String>,
    /// Override environment snapshot (for `PATH` and `AIDEN_CLI_ENTRY`).
    pub env: Option<EnvSnapshot>,
    /// Override network choice sources when `--network` is omitted.
    pub network_sources: Option<NetworkChoiceSources>,
    /// Override checking if a hand-started daemon is running.
    pub daemon_running: Option<DaemonRunningFn>,
    /// Override stopping a hand-started daemon.
    pub stop_daemon: Option<StopDaemonFn>,
    /// Optional signal channel to simulate `SIGINT`/`SIGTERM`/`SIGHUP` during pairing.
    pub signal_rx: Option<tokio::sync::mpsc::UnboundedReceiver<ServiceSignal>>,
    /// Stdout sink override (defaults to `print!`).
    pub out: Option<OutputWriter>,
    /// Stderr sink override (defaults to `eprint!`).
    pub err: Option<OutputWriter>,
}

/// Look up the Tailscale binary for `allowTailscaleOperator` (`resolveTailscaleBinary`).
pub fn tailscale_operator_command(host: &ServiceHost) -> Option<(String, String)> {
    let binary = resolve_tailscale_binary(&host.platform)?;
    let display = if binary == "/usr/bin/tailscale" { "tailscale" } else { binary.as_str() };
    Some((binary.clone(), format!("sudo {display} set --operator={}", host.user)))
}

/// Prompt the user on `input`/`output` and run `sudo <binary> set --operator=<user>` through
/// `host.run` (`allowTailscaleOperator` in `service.ts`).
pub fn allow_tailscale_operator_with_io<R: BufRead, W: Write>(
    host: &ServiceHost,
    binary: Option<String>,
    input: &mut R,
    output: &mut W,
) -> bool {
    let Some(binary) = binary else {
        return false;
    };
    let display = if binary == "/usr/bin/tailscale" { "tailscale" } else { binary.as_str() };
    let command = format!("sudo {display} set --operator={}", host.user);
    writeln!(
        output,
        "Tailscale lets only root change Serve settings on this computer, so Aiden could not add its private route."
    )
    .ok();
    write!(output, "Run `{command}` now so {} may? It asks for your password. [Y/n]: ", host.user).ok();
    output.flush().ok();
    let mut line = String::new();
    match input.read_line(&mut line) {
        Ok(0) | Err(_) => return false,
        Ok(_) => {}
    }
    let answer = line.trim().to_ascii_lowercase();
    if !answer.is_empty() && answer != "y" && answer != "yes" {
        return false;
    }
    let operator_flag = format!("--operator={}", host.user);
    run_cmd(host, "sudo", &[&binary, "set", &operator_flag]).status == Some(0)
}

/// On a fresh Linux install only root may change Tailscale Serve. In a terminal, offer the
/// one-time `sudo tailscale set --operator=<user>` and run it through `host.run`
/// (`allowTailscaleOperator`).
pub async fn allow_tailscale_operator(host: &ServiceHost) -> bool {
    let host = host.clone();
    let binary = resolve_tailscale_binary(&host.platform);
    tokio::task::spawn_blocking(move || {
        let stdin = io::stdin();
        let stdout = io::stdout();
        let mut reader = stdin.lock();
        let mut writer = stdout.lock();
        allow_tailscale_operator_with_io(&host, binary, &mut reader, &mut writer)
    })
    .await
    .unwrap_or(false)
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn resolve_node_executable(env: &EnvSnapshot) -> Result<String, String> {
    let binary_name = if cfg!(windows) { "node.exe" } else { "node" };
    if let Some(path_var) = env.get("PATH") {
        for dir in std::env::split_paths(path_var) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let candidate = dir.join(binary_name);
            if is_executable_file(&candidate) {
                let resolved = fs::canonicalize(&candidate).unwrap_or_else(|_| {
                    if candidate.is_absolute() {
                        candidate
                    } else {
                        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")).join(candidate)
                    }
                });
                return Ok(resolved.to_string_lossy().into_owned());
            }
        }
    }
    for fallback_dir in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
        let candidate = Path::new(fallback_dir).join(binary_name);
        if is_executable_file(&candidate) {
            let resolved = fs::canonicalize(&candidate).unwrap_or(candidate);
            return Ok(resolved.to_string_lossy().into_owned());
        }
    }
    Err("Cannot locate an absolute `node` executable in PATH for AIDEN_CLI_ENTRY.".to_owned())
}

/// `aiden service install|uninstall|status` (`serviceCommand`).
pub async fn service_command(
    agent_dir: &Path,
    args: &[&str],
    host: &ServiceHost,
    options: ServiceCommandOptions,
) -> Result<(), String> {
    let action = args.first().copied().unwrap_or("");
    if action != "install" && action != "uninstall" {
        return service_command_unlocked(agent_dir, args, host, options, None).await;
    }
    let lease_root = host.lease_home.as_ref().unwrap_or(&host.home);
    let lease = acquire_lease(&lease_root.join(".aiden").join("service-manager"))?;
    service_command_unlocked(agent_dir, args, host, options, Some(lease)).await
}

async fn service_command_unlocked(
    agent_dir: &Path,
    args: &[&str],
    host: &ServiceHost,
    mut options: ServiceCommandOptions,
    mut lease: Option<ServiceLease>,
) -> Result<(), String> {
    let action = args.first().copied().unwrap_or("");
    let rest = if args.len() > 1 { &args[1..] } else { &[] };
    let write_out = options.out.take().unwrap_or_else(|| Arc::new(|text| print!("{text}")));
    let write_err = options.err.take().unwrap_or_else(|| Arc::new(|text| eprint!("{text}")));
    let out = |line: &str| write_out(&format!("{line}\n"));
    let env = options.env.take().unwrap_or_else(EnvSnapshot::capture_all);

    if action == "status" && rest.is_empty() {
        let status = service_status(host)?;
        let server = match &options.daemon_running {
            Some(check) => DaemonStatus {
                running: check(agent_dir.to_path_buf()).await,
                pid: None,
                started_at: None,
                socket: crate::serve_lifetime::daemon_socket(agent_dir).to_string_lossy().into_owned(),
                log: agent_dir.join(crate::serve_lifetime::SERVE_LOG).to_string_lossy().into_owned(),
            },
            None => crate::serve_lifetime::daemon_status(agent_dir, &env)?,
        };
        let payload = serde_json::json!({
            "installed": status.installed,
            "manager": status.manager,
            "file": status.file,
            "active": status.active,
            "logs": status.logs,
            "server": server,
        });
        let pretty = serde_json::to_string_pretty(&payload).map_err(|error| error.to_string())?;
        out(&pretty);
        return Ok(());
    }

    if action == "uninstall" && rest.is_empty() {
        let identity = service_identity(host)?;
        let Some(ref profile) = identity.profile else {
            out("The Aiden service was not installed.");
            return Ok(());
        };
        if service_identity(host)? != identity {
            return Err("The installed Aiden service changed while inspecting it; it was not changed.".to_owned());
        }
        if !uninstall_service(host, identity.loaded)? {
            out("The Aiden service was not installed.");
            return Ok(());
        }
        out("Removed the Aiden service. The server no longer starts on its own.");
        let released = match options.release_route {
            Some(release_fn) => release_fn(PathBuf::from(profile)).await?,
            None => release_tailscale_route(Path::new(profile), OfflineRouteRelease::default()).await,
        };
        if let Some(line) = released {
            out(&line);
        }
        return Ok(());
    }

    if action != "install" {
        return Err(SERVICE_USAGE.to_owned());
    }

    let flags = parse_install_flags(rest)?;
    let _ = manager(host)?;

    let (exec_path, entry_str) = if let Some(raw_entry) =
        options.cli_entry.or_else(|| env.get("AIDEN_CLI_ENTRY").filter(|s| !s.is_empty()).map(PathBuf::from))
    {
        let entry_path = fs::canonicalize(&raw_entry).map_err(|error| error.to_string())?;
        let entry_str = entry_path.to_string_lossy().into_owned();
        if !entry_str.ends_with(".js") {
            return Err(
                "Build the CLI first (`npm run cli:build`); the service runs the built dist/app/cli.js.".to_owned()
            );
        }
        let node_bin = match options.exec_path {
            Some(path) => path,
            None => resolve_node_executable(&env)?,
        };
        (node_bin, entry_str)
    } else {
        let exe = match options.exec_path {
            Some(path) => path,
            None => {
                let current = std::env::current_exe()
                    .map_err(|error| format!("Cannot determine the Aiden server executable: {error}"))?;
                let canonical = fs::canonicalize(&current).unwrap_or(current);
                canonical.to_string_lossy().into_owned()
            }
        };
        (exe, String::new())
    };

    let stderr_tty = io::stderr().is_terminal();
    let default_analytics;
    let analytics_ctx = match options.analytics.as_ref() {
        Some(ctx) => ctx,
        None => {
            default_analytics = server_analytics_context(agent_dir, &env, Arc::clone(&write_err), stderr_tty);
            &default_analytics
        }
    };
    show_server_notice(analytics_ctx);

    let kept = if flags.network.is_some() { None } else { saved_network(agent_dir) };
    if let Some(kept_network) = kept {
        out(&format!(
            "Keeping the server's network: {}. Choose another with `--network` or `aiden remote network`.",
            kept_network.label()
        ));
    }
    let interactive = options.tty.unwrap_or_else(|| io::stdin().is_terminal() && io::stdout().is_terminal());
    let stdout_tty = options.tty.unwrap_or_else(|| io::stdout().is_terminal());
    let network = match flags.network.or(kept) {
        Some(chosen) => chosen,
        None => choose_network(host, interactive, options.network_sources.unwrap_or_default()).await,
    };

    let identity = service_identity(host)?;
    if identity.loaded {
        let Some(ref contents) = identity.file_contents else {
            return Err("The loaded Aiden service differs from its installed file; it was not changed.".to_owned());
        };
        if Some(file_profile(host, contents)?) != identity.profile {
            return Err("The loaded Aiden service differs from its installed file; it was not changed.".to_owned());
        }
    }
    if service_identity(host)? != identity {
        return Err("The installed Aiden service changed while inspecting it; it was not changed.".to_owned());
    }

    let check_running = |dir: PathBuf| {
        let custom = options.daemon_running.clone();
        let env_ref = env.clone();
        async move {
            match custom {
                Some(check) => Ok(check(dir).await),
                None => crate::serve_lifetime::daemon_status(&dir, &env_ref).map(|status| status.running),
            }
        }
    };
    let stopped = check_running(agent_dir.to_path_buf()).await?;
    if stopped {
        match options.stop_daemon {
            Some(ref stop_fn) => stop_fn(agent_dir.to_path_buf()).await?,
            None => {
                crate::serve_lifetime::stop_daemon(agent_dir, crate::serve_lifetime::DEFAULT_STOP_TIMEOUT, &env)
                    .await
                    .map(|_| ())?;
            }
        }
        out("Stopped the server that was already running; the service runs it from now on.");
    }

    let resolved_agent_dir = if agent_dir.is_absolute() {
        agent_dir.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")).join(agent_dir)
    };
    let launch_path = env.get("PATH").unwrap_or("/usr/local/bin:/usr/bin:/bin").to_owned();
    let ready_ms = options.ready_timeout_ms.unwrap_or(30_000);

    let mut installed: Option<InstallResult> = None;
    let start_result: Result<(), String> = async {
        if service_identity(host)? != identity {
            return Err("The installed Aiden service changed while inspecting it; it was not changed.".to_owned());
        }
        let result = install_service(
            host,
            &ServiceLaunch {
                node: exec_path,
                entry: entry_str,
                agent_dir: resolved_agent_dir.to_string_lossy().into_owned(),
                path: launch_path,
            },
        )?;
        out(&format!("Installed {}.", result.file.display()));
        let logs = if result.manager == ServiceManager::Systemd {
            format!("journalctl --user -u {SYSTEMD_UNIT}")
        } else {
            agent_dir.join("serve.log").to_string_lossy().into_owned()
        };
        installed = Some(result);
        let ready = match &options.ready {
            Some(ready_fn) => ready_fn(agent_dir.to_path_buf(), ready_ms).await,
            None => wait_for_server(agent_dir, ready_ms, &env).await?,
        };
        if !ready {
            let secs = (ready_ms as f64 / 1000.0).round() as u64;
            return Err(format!("The service did not start the server within {secs}s. See {logs}."));
        }
        Ok(())
    }
    .await;

    if let Err(error) = start_result {
        let message = format!("{}.", error.trim_end_matches('.'));
        if let Some(ref inst) = installed {
            if let Some(ref previous) = inst.previous {
                restore_service(host, previous).ok();
                return Err(format!("{message} Put back the service that was installed before."));
            }
            if let Err(remove_error) = uninstall_service(host, false) {
                return Err(format!("{message} {remove_error}"));
            }
            let restart = if stopped && !check_running(agent_dir.to_path_buf()).await.unwrap_or(false) {
                " The server that was running before is stopped; start it again with `aiden serve --daemon`."
            } else {
                ""
            };
            return Err(format!("{message} Removed the service it installed.{restart}"));
        }
        if !stopped || check_running(agent_dir.to_path_buf()).await.unwrap_or(false) {
            return Err(error);
        }
        return Err(format!(
            "{message} The server that was running before is stopped; start it again with `aiden serve --daemon`."
        ));
    }

    let Some(installed) = installed else {
        return Err("Service installation did not produce a result.".to_owned());
    };
    let logs = if installed.manager == ServiceManager::Systemd {
        format!("journalctl --user -u {SYSTEMD_UNIT}")
    } else {
        agent_dir.join("serve.log").to_string_lossy().into_owned()
    };

    let agent_dir_owned = agent_dir.to_path_buf();
    let remote_fn: RemoteCommandFn = options.remote.unwrap_or_else(|| {
        Arc::new(move |remote_args: Vec<String>| {
            let dir = agent_dir_owned.clone();
            Box::pin(async move {
                let refs: Vec<&str> = remote_args.iter().map(String::as_str).collect();
                remote_daemon_command(&dir, "remote", &refs).await.map_err(|error| error.to_string())
            })
        })
    });

    let mut reachable: Option<RemoteNetwork> = Some(network);
    let mut tailscale_failed = false;

    let set_network_result: Result<(), String> = async {
        let first = remote_fn(vec!["network".to_owned(), network.as_str().to_owned()]).await;
        match first {
            Ok(_) => Ok(()),
            Err(error) => {
                if network == RemoteNetwork::Local
                    || !interactive
                    || host.platform != "linux"
                    || !is_tailscale_permission_denied(&error)
                {
                    return Err(error);
                }
                let allowed = match &options.allow_tailscale_operator {
                    Some(allow_fn) => allow_fn(host.clone()).await,
                    None => allow_tailscale_operator(host).await,
                };
                if !allowed {
                    return Err(error);
                }
                remote_fn(vec!["network".to_owned(), network.as_str().to_owned()]).await.map(|_| ())
            }
        }
    }
    .await;

    if let Err(error) = set_network_result {
        tailscale_failed = network != RemoteNetwork::Local;
        let status: Option<ServerReachability> = remote_fn(vec!["status".to_owned()])
            .await
            .ok()
            .and_then(|value| serde_json::from_value::<ServerReachability>(value).ok());
        reachable = reachable_network(status.as_ref());
        write_err(&format!("aiden: Could not set up {}. {error}\n", network.label()));
        if let Some(reach) = reachable {
            out(&format!(
                "For now the server is reachable over {}. Change it later with `aiden remote network local|tailscale|both`.",
                reach.label()
            ));
        } else if status.as_ref().and_then(|s| s.tailscale_route_state.as_deref()) == Some("reconciliation_required") {
            out(
                "Aiden's Tailscale route may have an unfinished change, so it is unclear which networks reach the server. Run `aiden remote tailscale-reconcile`, then `aiden remote network local|tailscale|both`.",
            );
        } else {
            out(
                "For now no phone can reach the server. Fix the step above, or use the local network with `aiden remote network local`.",
            );
        }
    }

    let boot = if installed.manager == ServiceManager::Systemd && installed.warning.is_some() {
        ""
    } else if installed.manager == ServiceManager::Systemd {
        " It starts again after a reboot."
    } else {
        " It starts again when you log in."
    };
    let reach_suffix = match reachable {
        Some(reach) => format!(" and reachable over {}", reach.label()),
        None => String::new(),
    };
    out(&format!("The Aiden server is running as a service{reach_suffix}.{boot}"));
    if let Some(ref warning) = installed.warning {
        out(warning);
    }
    out(&format!("Logs: {logs}. Stop it for good with `aiden service uninstall`."));

    if let Some(ref mut held) = lease {
        held.release();
    }

    let Some(reachable) = reachable else {
        return Ok(());
    };
    if tailscale_failed {
        out(&format!(
            "Once the step above is fixed, run `aiden remote network {}`, then `aiden remote pair tailscale` for a Tailscale code. A phone on this computer's network can pair now with `aiden remote pair lan`.",
            network.as_str()
        ));
        return Ok(());
    }
    let transport = if reachable == RemoteNetwork::Local { "lan" } else { "tailscale" };
    if !flags.pair || !stdout_tty {
        out(&format!("Pair a phone with `aiden remote pair {transport}`."));
        return Ok(());
    }

    out("Scan this code with Aiden on your phone. Press Ctrl+C to skip; the server keeps running.");
    let cancel = CancellationToken::new();
    let cancel_for_signal = cancel.clone();
    let signal_guard = if let Some(mut rx) = options.signal_rx {
        Some(tokio::spawn(async move {
            if let Some(sig) = rx.recv().await {
                match sig {
                    ServiceSignal::SigInt | ServiceSignal::SigTerm | ServiceSignal::SigHup => {
                        cancel_for_signal.cancel();
                    }
                }
            }
        }))
    } else {
        #[cfg(unix)]
        {
            Some(tokio::spawn(async move {
                use tokio::signal::unix::{SignalKind, signal};
                let mut sigint = signal(SignalKind::interrupt()).ok();
                let mut sigterm = signal(SignalKind::terminate()).ok();
                let mut sighup = signal(SignalKind::hangup()).ok();
                let wait_int = async {
                    match sigint.as_mut() {
                        Some(s) => {
                            let _ = s.recv().await;
                        }
                        None => std::future::pending::<()>().await,
                    }
                };
                let wait_term = async {
                    match sigterm.as_mut() {
                        Some(s) => {
                            let _ = s.recv().await;
                        }
                        None => std::future::pending::<()>().await,
                    }
                };
                let wait_hup = async {
                    match sighup.as_mut() {
                        Some(s) => {
                            let _ = s.recv().await;
                        }
                        None => std::future::pending::<()>().await,
                    }
                };
                tokio::select! {
                    () = wait_int => cancel_for_signal.cancel(),
                    () = wait_term => cancel_for_signal.cancel(),
                    () = wait_hup => cancel_for_signal.cancel(),
                    () = cancel_for_signal.cancelled() => {}
                }
            }))
        }
        #[cfg(not(unix))]
        {
            None
        }
    };

    let session = match options.pair {
        Some(pair_fn) => pair_fn(transport.to_owned(), cancel.clone()).await,
        None => {
            let mut live_out = LiveCallbackWriter::new(Arc::clone(&write_out));
            let mut live_err = LiveCallbackWriter::new(Arc::clone(&write_err));
            show_startup_pairing(agent_dir, Some(transport), cancel.clone(), &mut live_out, &mut live_err, None).await
        }
    };

    // Give a freshly emitted signal task a chance to observe cancellation if it raced with `pair` returning.
    if !cancel.is_cancelled() {
        tokio::task::yield_now().await;
    }

    if cancel.is_cancelled()
        && let Some(session_id) = session
        && remote_fn(vec!["pair-cancel".to_owned(), session_id]).await.is_ok()
    {
        out("Closed the pairing code.");
    }

    if let Some(handle) = signal_guard {
        handle.abort();
    }

    Ok(())
}
