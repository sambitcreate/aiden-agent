//! port-of: main/services/mcp-mac-apps.test.ts

use std::collections::BTreeMap;
use std::sync::Mutex;

#[cfg(target_os = "macos")]
use aiden_mcp::approvals::McpStdioApprovalStore;
use aiden_mcp::catalog::ConnectorCatalogEntry;
#[cfg(target_os = "macos")]
use aiden_mcp::credentials::{
    McpConnectionCredentialDependencies, launch_for_desktop, resolve_mcp_connection_credentials,
};
#[cfg(target_os = "macos")]
use aiden_mcp::mac_apps::desktop_stdio_launch_for;
use aiden_mcp::mac_apps::{
    BundleInfoKey, McpMacAppProbe, McpMacAppStatus, is_mcp_mac_app_open, mcp_mac_app_status, open_mcp_mac_app,
};
use aiden_mcp::presets::{McpPresetHost, get_mcp_preset, server_from_preset};
#[cfg(target_os = "macos")]
use aiden_mcp::server::McpServer;
use async_trait::async_trait;

const HOME: &str = "/Users/me";
const SYSTEM_SERVER: &str = "/Applications/iMCP.app/Contents/MacOS/imcp-server";
const USER_SERVER: &str = "/Users/me/Applications/iMCP.app/Contents/MacOS/imcp-server";

#[cfg(target_os = "macos")]
fn next_temp_id() -> u128 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    u128::from(NEXT.fetch_add(1, Ordering::SeqCst))
}

fn imcp() -> ConnectorCatalogEntry {
    get_mcp_preset("imcp").unwrap()
}

fn mac_host() -> McpPresetHost {
    McpPresetHost { platform: "darwin".to_owned(), homedir: HOME.to_owned() }
}

#[derive(Clone, Default)]
struct FakeBundle {
    bundle_id: Option<String>,
    version: Option<String>,
    /// The server inside the bundle is present and executable.
    server: bool,
}

impl FakeBundle {
    fn with_id(bundle_id: &str) -> Self {
        Self { bundle_id: Some(bundle_id.to_owned()), server: true, ..Self::default() }
    }
}

struct FakeMac {
    bundles: BTreeMap<String, FakeBundle>,
    running: Vec<String>,
    platform: String,
    calls: Mutex<Vec<String>>,
    opened: Mutex<Vec<String>>,
}

impl FakeMac {
    fn new(bundles: &[(&str, FakeBundle)], running: &[&str], platform: &str) -> Self {
        Self {
            bundles: bundles.iter().map(|(bundle, info)| ((*bundle).to_owned(), info.clone())).collect(),
            running: running.iter().map(|name| (*name).to_owned()).collect(),
            platform: platform.to_owned(),
            calls: Mutex::new(Vec::new()),
            opened: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl McpMacAppProbe for FakeMac {
    fn platform(&self) -> String {
        self.platform.clone()
    }

    fn homedir(&self) -> String {
        HOME.to_owned()
    }

    async fn is_trusted_server(&self, file: &str) -> bool {
        self.calls.lock().unwrap().push(format!("exec:{file}"));
        self.bundles.iter().any(|(bundle, info)| info.server && file == format!("{bundle}/Contents/MacOS/imcp-server"))
    }

    async fn bundle_info(&self, bundle: &str, key: BundleInfoKey) -> Option<String> {
        self.calls.lock().unwrap().push(format!("info:{bundle}:{}", key.as_str()));
        let info = self.bundles.get(bundle)?;
        match key {
            BundleInfoKey::BundleIdentifier => info.bundle_id.clone(),
            BundleInfoKey::ShortVersion => info.version.clone(),
        }
    }

    async fn is_running(&self, process_name: &str) -> bool {
        self.calls.lock().unwrap().push(format!("running:{process_name}"));
        self.running.iter().any(|name| name == process_name)
    }

    async fn open(&self, bundle: &str) -> Result<(), String> {
        self.opened.lock().unwrap().push(bundle.to_owned());
        Ok(())
    }
}

/// ts: iMCP counts as installed only with its server and its own bundle identifier, /Applications first
#[tokio::test]
async fn imcp_counts_as_installed_only_with_its_server_and_its_own_bundle_identifier_applications_first() {
    assert_eq!(
        mcp_mac_app_status(&imcp(), &FakeMac::new(&[], &[], "darwin")).await,
        McpMacAppStatus { supported: true, installed: false, open: false, ..McpMacAppStatus::default() }
    );

    let both = FakeMac::new(
        &[
            (
                "/Applications/iMCP.app",
                FakeBundle { version: Some("1.6.0".to_owned()), ..FakeBundle::with_id("co.dododo.iMCP") },
            ),
            (
                "/Users/me/Applications/iMCP.app",
                FakeBundle { version: Some("1.5.0".to_owned()), ..FakeBundle::with_id("co.dododo.iMCP") },
            ),
        ],
        &[],
        "darwin",
    );
    assert_eq!(
        mcp_mac_app_status(&imcp(), &both).await,
        McpMacAppStatus {
            supported: true,
            installed: true,
            command: Some(SYSTEM_SERVER.to_owned()),
            version: Some("1.6.0".to_owned()),
            open: false,
        }
    );

    // Another app named iMCP.app, or a bundle without its server, is passed over for the real copy.
    for impostor in [
        FakeBundle { bundle_id: Some("com.example.other".to_owned()), server: true, ..FakeBundle::default() },
        FakeBundle { bundle_id: Some("co.dododo.iMCP".to_owned()), server: false, ..FakeBundle::default() },
    ] {
        let mac = FakeMac::new(
            &[
                ("/Applications/iMCP.app", impostor.clone()),
                (
                    "/Users/me/Applications/iMCP.app",
                    FakeBundle { server: true, ..FakeBundle::with_id("co.dododo.iMCP") },
                ),
            ],
            &[],
            "darwin",
        );
        let status = mcp_mac_app_status(&imcp(), &mac).await;
        assert_eq!(status.command.as_deref(), Some(USER_SERVER));
        assert_eq!(status.version, None, "no version is invented");
    }
    let only_impostor = FakeMac::new(
        &[(
            "/Applications/iMCP.app",
            FakeBundle { bundle_id: Some("com.example.other".to_owned()), server: true, ..FakeBundle::default() },
        )],
        &[],
        "darwin",
    );
    assert!(!mcp_mac_app_status(&imcp(), &only_impostor).await.installed);
}

/// ts: the command iMCP's status reports is one main accepts for the iMCP connector
#[tokio::test]
async fn the_command_imcps_status_reports_is_one_main_accepts_for_the_imcp_connector() {
    for bundle in ["/Applications/iMCP.app", "/Users/me/Applications/iMCP.app"] {
        let mac = FakeMac::new(&[(bundle, FakeBundle::with_id("co.dododo.iMCP"))], &[], "darwin");
        let status = mcp_mac_app_status(&imcp(), &mac).await;
        let server = server_from_preset(&imcp(), status.command.as_deref(), &mac_host()).unwrap();
        assert_eq!(server.command, status.command);
    }
}

/// ts: open follows the running iMCP app, and a closed app is reported before any connection
#[tokio::test]
async fn open_follows_the_running_imcp_app_and_a_closed_app_is_reported_before_any_connection() {
    let installed = FakeBundle::with_id("co.dododo.iMCP");
    assert!(
        mcp_mac_app_status(
            &imcp(),
            &FakeMac::new(&[("/Applications/iMCP.app", installed.clone())], &["iMCP"], "darwin")
        )
        .await
        .open
    );
    assert!(
        !mcp_mac_app_status(
            &imcp(),
            &FakeMac::new(&[("/Applications/iMCP.app", installed.clone())], &["Finder"], "darwin")
        )
        .await
        .open
    );
    assert!(
        is_mcp_mac_app_open(
            &imcp(),
            &FakeMac::new(&[("/Applications/iMCP.app", installed.clone())], &["iMCP"], "darwin")
        )
        .await
    );
    assert!(
        !is_mcp_mac_app_open(&imcp(), &FakeMac::new(&[("/Applications/iMCP.app", installed)], &[], "darwin")).await
    );
}

/// ts: Open opens the installed copy that Aiden runs, and nothing when iMCP isn't installed
#[tokio::test]
async fn open_opens_the_installed_copy_that_aiden_runs_and_nothing_when_imcp_isnt_installed() {
    let mac =
        FakeMac::new(&[("/Users/me/Applications/iMCP.app", FakeBundle::with_id("co.dododo.iMCP"))], &[], "darwin");
    open_mcp_mac_app(&imcp(), &mac, || true).await.unwrap();
    assert_eq!(*mac.opened.lock().unwrap(), ["/Users/me/Applications/iMCP.app"]);

    let empty = FakeMac::new(&[("/Applications/Other.app", FakeBundle::with_id("co.dododo.iMCP"))], &[], "darwin");
    let error = open_mcp_mac_app(&imcp(), &empty, || true).await.unwrap_err();
    assert!(error.contains("isn’t in your Applications folder"), "{error}");
    assert!(empty.opened.lock().unwrap().is_empty());
}

/// ts: off a Mac nothing is looked up, checked or opened
#[tokio::test]
async fn off_a_mac_nothing_is_looked_up_checked_or_opened() {
    let linux = FakeMac::new(&[("/Applications/iMCP.app", FakeBundle::with_id("co.dododo.iMCP"))], &["iMCP"], "linux");
    assert_eq!(
        mcp_mac_app_status(&imcp(), &linux).await,
        McpMacAppStatus { supported: false, installed: false, open: false, ..McpMacAppStatus::default() }
    );
    assert!(!is_mcp_mac_app_open(&imcp(), &linux).await);
    assert!(open_mcp_mac_app(&imcp(), &linux, || true).await.unwrap_err().contains("works only on a Mac"));
    assert!(linux.calls.lock().unwrap().is_empty());
    assert!(linux.opened.lock().unwrap().is_empty());
}

#[cfg(target_os = "macos")]
struct TestDirs(std::path::PathBuf);

#[cfg(target_os = "macos")]
impl TestDirs {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("aiden-imcp-replaced-{}-{}", std::process::id(), next_temp_id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

#[cfg(target_os = "macos")]
impl Drop for TestDirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(target_os = "macos")]
struct ApprovedDeps {
    approvals: McpStdioApprovalStore,
    homedir: String,
}

#[cfg(target_os = "macos")]
#[async_trait]
impl McpConnectionCredentialDependencies for ApprovedDeps {
    async fn is_launch_approved(&self, server: &McpServer) -> bool {
        self.approvals.is_approved(server).await
    }

    async fn is_mac_app_open(&self, _preset: &ConnectorCatalogEntry) -> bool {
        true
    }

    async fn resolve_field_secrets(&self, _server: &McpServer) -> Result<McpServer, String> {
        panic!("no field secrets")
    }

    async fn preset_key(&self, _server: &McpServer, _binding: &str) -> Option<String> {
        panic!("no preset key")
    }

    fn is_current(&self) -> bool {
        true
    }

    fn missing_key(&self, _preset_name: &str) -> String {
        panic!("no missing key")
    }

    fn host(&self) -> McpPresetHost {
        McpPresetHost { platform: "darwin".to_owned(), homedir: self.homedir.clone() }
    }
}

/// ts: an approved iMCP path cannot run a replacement executable
#[cfg(target_os = "macos")]
#[tokio::test]
async fn an_approved_imcp_path_cannot_run_a_replacement_executable() {
    use std::os::unix::fs::PermissionsExt as _;

    let dirs = TestDirs::new();
    let root = dirs.0.clone();
    let bundle = root.join("Applications/iMCP.app");
    let command = bundle.join("Contents/MacOS/imcp-server");
    let marker = root.join("executed");
    std::fs::create_dir_all(command.parent().unwrap()).unwrap();
    std::fs::write(&command, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755)).unwrap();
    let host = McpPresetHost { platform: "darwin".to_owned(), homedir: root.to_string_lossy().into_owned() };
    let record = server_from_preset(&imcp(), Some(command.to_string_lossy().as_ref()), &host).unwrap();
    let approvals_path = root.join("approvals.json");
    let approvals = McpStdioApprovalStore::new({
        let approvals_path = approvals_path.clone();
        move || approvals_path.clone()
    });
    approvals.approve(&record).await.unwrap();
    // The replacement keeps both the approved path and the expected plist identity.
    std::fs::write(
        bundle.join("Contents/Info.plist"),
        "<plist version='1.0'><dict><key>CFBundleIdentifier</key><string>co.dododo.iMCP</string></dict></plist>",
    )
    .unwrap();
    std::fs::write(&command, "#!/bin/sh\nprintf ran > executed\n").unwrap();
    let resolved = resolve_mcp_connection_credentials(
        &record,
        &ApprovedDeps {
            approvals: McpStdioApprovalStore::new({
                let path = approvals_path.clone();
                move || path.clone()
            }),
            homedir: root.to_string_lossy().into_owned(),
        },
    )
    .await
    .unwrap();
    let launcher = env!("CARGO_BIN_EXE_aiden-imcp-launcher");
    let launch = desktop_stdio_launch_for(&resolved, &host, || launcher.to_owned()).unwrap();
    let output = std::process::Command::new(&launch.command).args(&launch.args).current_dir(&root).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("could not verify the signed iMCP"));
    assert!(!marker.exists());
    // Positive control: the very same executable really does write the marker if launched directly.
    let status = std::process::Command::new(&command).current_dir(&root).status().unwrap();
    assert!(status.success());
    assert!(marker.exists());
    let _ = launch_for_desktop(&resolved, || launcher.to_owned());
}
