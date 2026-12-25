//! `main/services/mcp-mac-apps.ts`: the Mac app behind a Mac app connector (iMCP) — where it is
//! installed and whether it is open. Aiden never installs, updates or quits the app, and opens it
//! only when the person chooses Open in Settings → Connectors.

use std::time::Duration;

use async_trait::async_trait;

use crate::catalog::ConnectorCatalogEntry;
use crate::presets::{McpPresetHost, assert_mcp_preset_server, mac_app_server_commands};
use crate::server::{McpServer, McpTransport};

/// `McpMacAppStatus`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpMacAppStatus {
    /// Whether this host can offer the connector at all.
    pub supported: bool,
    /// Whether an installed, vendor-owned copy was found.
    pub installed: bool,
    /// The installed copy's server command.
    pub command: Option<String>,
    /// The installed copy's version.
    pub version: Option<String>,
    /// Whether the app is running.
    pub open: bool,
}

/// One string value from a bundle's `Info.plist` (`BundleInfoKey`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BundleInfoKey {
    /// `CFBundleIdentifier`.
    BundleIdentifier,
    /// `CFBundleShortVersionString`.
    ShortVersion,
}

impl BundleInfoKey {
    /// The plist key.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BundleIdentifier => "CFBundleIdentifier",
            Self::ShortVersion => "CFBundleShortVersionString",
        }
    }
}

/// `McpMacAppProbe`: the platform facts the rules read, injected so they run on any host.
#[async_trait]
pub trait McpMacAppProbe: Send + Sync {
    /// `darwin`, `linux`, …
    fn platform(&self) -> String;
    /// The person's home directory.
    fn homedir(&self) -> String;
    /// The executable and its enclosing bundle have the expected vendor signatures.
    async fn is_trusted_server(&self, file: &str) -> bool;
    /// One string value from the bundle's `Info.plist`.
    async fn bundle_info(&self, bundle: &str, key: BundleInfoKey) -> Option<String>;
    /// A process with exactly this name runs as this user.
    async fn is_running(&self, process_name: &str) -> bool;
    /// Open the app bundle as if the person double-clicked it.
    async fn open(&self, bundle: &str) -> Result<(), String>;
}

/// `desktopStdioLaunch`: use a trusted launcher for app presets even if the approved pathname is
/// replaced.
pub fn desktop_stdio_launch(server: &McpServer, launcher: impl Fn() -> String) -> Result<StdioLaunch, String> {
    desktop_stdio_launch_for(server, &McpPresetHost::current(), launcher)
}

/// `desktopStdioLaunch` against an explicit host (tests pass their own).
pub fn desktop_stdio_launch_for(
    server: &McpServer,
    host: &McpPresetHost,
    launcher: impl Fn() -> String,
) -> Result<StdioLaunch, String> {
    let preset = assert_mcp_preset_server(server, host)?;
    let Some(command) = &server.command else {
        return Err("This MCP server needs a command to run.".to_owned());
    };
    if preset.as_ref().is_some_and(|preset| preset.transport() == "stdio") {
        return Ok(StdioLaunch { command: launcher(), args: vec![command.clone()], env: Default::default() });
    }
    Ok(StdioLaunch { command: command.clone(), args: server.args.clone(), env: server.env.clone() })
}

/// The command, arguments and environment one stdio launch runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StdioLaunch {
    /// Executable.
    pub command: String,
    /// Arguments.
    pub args: Vec<String>,
    /// Environment.
    pub env: std::collections::BTreeMap<String, String>,
}

struct InstalledMacApp {
    bundle: String,
    command: String,
    version: Option<String>,
}

/// The installed copy: the first Applications folder whose bundle has the server and declares the
/// app's bundle identifier. An app with the same name from someone else is not it.
async fn find_mac_app(preset: &ConnectorCatalogEntry, probe: &dyn McpMacAppProbe) -> Option<InstalledMacApp> {
    let app = preset.mac_app.as_ref()?;
    for command in mac_app_server_commands(app, &probe.homedir()) {
        let bundle = command.strip_suffix(&format!("/{}", app.server_path))?.to_owned();
        if !probe.is_trusted_server(&command).await {
            continue;
        }
        if probe.bundle_info(&bundle, BundleInfoKey::BundleIdentifier).await.as_deref() != Some(app.bundle_id.as_str())
        {
            continue;
        }
        let version = probe.bundle_info(&bundle, BundleInfoKey::ShortVersion).await;
        return Some(InstalledMacApp { bundle, command, version });
    }
    None
}

/// `mcpMacAppStatus`.
pub async fn mcp_mac_app_status(preset: &ConnectorCatalogEntry, probe: &dyn McpMacAppProbe) -> McpMacAppStatus {
    if probe.platform() != "darwin" {
        return McpMacAppStatus { supported: false, installed: false, open: false, ..McpMacAppStatus::default() };
    }
    let app = preset.mac_app.as_ref().map(|app| app.process_name.clone()).unwrap_or_default();
    let (installed, open) = tokio::join!(find_mac_app(preset, probe), probe.is_running(&app));
    match installed {
        None => McpMacAppStatus { supported: true, installed: false, open: false, ..McpMacAppStatus::default() },
        Some(installed) => McpMacAppStatus {
            supported: true,
            installed: true,
            command: Some(installed.command),
            version: installed.version,
            open,
        },
    }
}

/// `isMcpMacAppOpen`: its server only answers while the app runs.
pub async fn is_mcp_mac_app_open(preset: &ConnectorCatalogEntry, probe: &dyn McpMacAppProbe) -> bool {
    if probe.platform() != "darwin" {
        return false;
    }
    let Some(app) = preset.mac_app.as_ref() else { return false };
    probe.is_running(&app.process_name).await
}

/// `openMcpMacApp`: open the installed copy, the one whose server Aiden runs.
pub async fn open_mcp_mac_app(
    preset: &ConnectorCatalogEntry,
    probe: &dyn McpMacAppProbe,
    is_current: impl Fn() -> bool,
) -> Result<(), String> {
    if probe.platform() != "darwin" {
        return Err(format!("{} works only on a Mac.", preset.name));
    }
    let installed = find_mac_app(preset, probe).await;
    let Some(installed) = installed else {
        return Err(format!("{} isn’t in your Applications folder.", preset.name));
    };
    if !is_current() {
        return Err("Opening this app requires the active application document.".to_owned());
    }
    probe.open(&installed.bundle).await
}

/// Whether an approved iMCP path still is the vendor-signed server inside its app.
pub fn trusted_imcp_server(file: &std::path::Path) -> bool {
    check_trusted_imcp_server(file)
}

fn check_trusted_imcp_server(file: &std::path::Path) -> bool {
    let launcher = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("aiden-imcp-launcher")))
        .filter(|path| path.is_file());
    match launcher {
        Some(launcher) => run(std::process::Command::new(launcher).arg("--check").arg(file)).is_some(),
        None => false,
    }
}

/// `nodeMacAppProbe`: system tools at fixed paths, never a PATH lookup.
pub struct SystemMacAppProbe {
    /// Platform of the running host.
    pub platform: String,
    /// Home directory.
    pub homedir: String,
}

impl SystemMacAppProbe {
    /// The real probe.
    pub fn new() -> Self {
        let platform = std::env::consts::OS.to_owned();
        let platform = if platform == "macos" { "darwin".to_owned() } else { platform };
        Self { platform, homedir: aiden_core::EnvSnapshot::capture_all().get("HOME").unwrap_or_default().to_owned() }
    }
}

impl Default for SystemMacAppProbe {
    fn default() -> Self {
        Self::new()
    }
}

/// `run`: what `command` printed when it succeeded; one that takes longer than main gives it, or
/// says more, has failed (`timeout: 5_000, maxBuffer: 64 * 1024`).
fn run(command: &mut std::process::Command) -> Option<String> {
    aiden_core::run_bounded_command(command, Duration::from_secs(5), 64 * 1024).ok()
}

#[async_trait]
impl McpMacAppProbe for SystemMacAppProbe {
    fn platform(&self) -> String {
        self.platform.clone()
    }

    fn homedir(&self) -> String {
        self.homedir.clone()
    }

    async fn is_trusted_server(&self, file: &str) -> bool {
        let path = std::path::Path::new(file);
        let executable = std::fs::metadata(path).is_ok_and(|meta| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                meta.permissions().mode() & 0o111 != 0
            }
            #[cfg(not(unix))]
            {
                let _ = meta;
                true
            }
        });
        executable && trusted_imcp_server(path)
    }

    async fn bundle_info(&self, bundle: &str, key: BundleInfoKey) -> Option<String> {
        let plist = format!("{bundle}/Contents/Info.plist");
        let mut plutil = std::process::Command::new("/usr/bin/plutil");
        let value = run(plutil.args(["-extract", key.as_str(), "raw", "-o", "-", &plist]))?.trim().to_owned();
        (!value.is_empty()).then_some(value)
    }

    async fn is_running(&self, process_name: &str) -> bool {
        // `pgrep -U <uid> -x <name>`: only this user's process with exactly that name.
        let mut pgrep = std::process::Command::new("/usr/bin/pgrep");
        #[cfg(unix)]
        pgrep.args(["-U", &rustix::process::getuid().as_raw().to_string()]);
        run(pgrep.args(["-x", process_name])).is_some()
    }

    async fn open(&self, bundle: &str) -> Result<(), String> {
        let opened = run(std::process::Command::new("/usr/bin/open").arg(bundle));
        opened.map(drop).ok_or_else(|| format!("Couldn’t open {bundle}."))
    }
}

/// A local server record as the stdio transport would run it (`resolveMcpConnectionCredentials`
/// checks the launch approval and Mac app status before this).
pub fn is_local_stdio(server: &McpServer) -> bool {
    server.transport == McpTransport::Stdio && server.command.is_some()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// rust-only: main runs each with `execFile(file, args, { timeout: 5_000, maxBuffer: 64 * 1024 })` (mcp-mac-apps.ts:109-119)
    #[test]
    fn a_check_whose_program_does_not_answer_has_failed() {
        let (done, answers) = std::sync::mpsc::channel();
        for script in ["exec sleep 60", "echo co.dododo.iMCP; sleep 20 & exit 0", "yes"] {
            let done = done.clone();
            std::thread::spawn(move || {
                done.send((script, run(std::process::Command::new("/bin/sh").args(["-c", script])))).ok();
            });
        }
        for _ in 0..3 {
            let (script, answer) = answers.recv_timeout(Duration::from_secs(30)).expect("every check ends");
            assert_eq!(answer, None, "{script}");
        }
        assert_eq!(run(std::process::Command::new("/bin/echo").arg("1.4")).as_deref(), Some("1.4\n"));
    }
}
