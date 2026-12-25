//! port-of: main/services/app-updater-linux-package.test.ts
//!
//! DEB/RPM self-update (`app-updater-linux-package.ts`). A distro install updates itself only when
//! the system package manager really owns the running copy, nothing on its path can be replaced by
//! the person, and the package tools exist. The install runs the shipped root helper
//! (`scripts/aiden-package-install.sh`) through pkexec, which re-verifies the download as root, and
//! then reads the installed version back before reporting success. Nothing is looked up on `PATH`
//! and nothing runs through a shell.

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_core::spawn_lock::SpawnLocked as _;
use base64::Engine;

/// The distro package formats Aiden publishes and can update in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxPackageKind {
    /// Debian/Ubuntu (`apt-get`).
    Deb,
    /// Fedora/RHEL (`dnf`).
    Rpm,
}

impl LinuxPackageKind {
    /// The helper argument and `package-type` spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deb => "deb",
            Self::Rpm => "rpm",
        }
    }
}

/// The root-run installer, relative to the install folder.
pub const LINUX_PACKAGE_HELPER: &str = "Helpers/aiden-package-install";

/// The package name in both the DEB and RPM metadata.
pub const LINUX_PACKAGE_NAME: &str = "aiden-agent";

/// Fixed absolute tool paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxPackageTools {
    /// `pkexec`.
    pub pkexec: PathBuf,
    /// `apt-get`.
    pub apt_get: PathBuf,
    /// `dpkg-deb`.
    pub dpkg_deb: PathBuf,
    /// `dpkg-query`.
    pub dpkg_query: PathBuf,
    /// `dnf`.
    pub dnf: PathBuf,
    /// `rpm`.
    pub rpm: PathBuf,
}

impl Default for LinuxPackageTools {
    /// `LINUX_PACKAGE_TOOLS`.
    fn default() -> Self {
        Self {
            pkexec: "/usr/bin/pkexec".into(),
            apt_get: "/usr/bin/apt-get".into(),
            dpkg_deb: "/usr/bin/dpkg-deb".into(),
            dpkg_query: "/usr/bin/dpkg-query".into(),
            dnf: "/usr/bin/dnf".into(),
            rpm: "/usr/bin/rpm".into(),
        }
    }
}

/// The running install's facts (`LinuxPackageUpdateRuntime`).
#[derive(Debug, Clone, Default)]
pub struct LinuxPackageUpdateRuntime {
    /// `process.resourcesPath`.
    pub resources_path: PathBuf,
    /// `process.execPath`.
    pub executable_path: PathBuf,
    /// `$APPIMAGE`, when running from one.
    pub app_image: Option<PathBuf>,
    /// The person's uid.
    pub uid: Option<u32>,
    /// Tool paths (default [`LinuxPackageTools::default`]).
    pub tools: Option<LinuxPackageTools>,
    /// Where dpkg records which files each package owns (default `/var/lib/dpkg/info`).
    pub dpkg_info_dir: Option<PathBuf>,
    /// The owner a package-manager install gives the app's files (default root).
    pub system_uid: Option<u32>,
}

fn is_executable_file(file: &Path) -> bool {
    std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// `linuxPackageKind`: the package format electron-builder recorded in the app's resources.
pub fn linux_package_kind(resources_path: &Path) -> Option<LinuxPackageKind> {
    let kind = std::fs::read_to_string(resources_path.join("package-type")).ok()?;
    match kind.trim() {
        "deb" => Some(LinuxPackageKind::Deb),
        "rpm" => Some(LinuxPackageKind::Rpm),
        _ => None,
    }
}

/// No folder on the way to the install may let the person rename or replace entries: each must
/// belong to root (or the package's owner) and be closed to group/other writes, or be a sticky
/// folder whose next entry belongs to the package's owner.
fn ancestors_protected(install_dir: &Path, system_uid: u32) -> std::io::Result<bool> {
    let mut child = install_dir.to_path_buf();
    let mut current = install_dir.parent().map(Path::to_path_buf);
    while let Some(dir) = current {
        let info = std::fs::symlink_metadata(&dir)?;
        if !info.is_dir() || (info.uid() != 0 && info.uid() != system_uid) {
            return Ok(false);
        }
        if info.mode() & 0o022 != 0 {
            let sticky = info.mode() & 0o1000 != 0;
            if !sticky || std::fs::symlink_metadata(&child)?.uid() != system_uid {
                return Ok(false);
            }
        }
        current = dir.parent().map(Path::to_path_buf);
        child = dir;
    }
    Ok(true)
}

/// A self-updating distro install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxPackageInstall {
    /// The package format.
    pub kind: LinuxPackageKind,
    /// The root-owned helper root runs to install the update.
    pub helper: PathBuf,
}

/// `inspectLinuxPackage`.
pub fn inspect_linux_package(runtime: &LinuxPackageUpdateRuntime) -> Option<LinuxPackageInstall> {
    inspect(runtime).ok().flatten()
}

fn inspect(runtime: &LinuxPackageUpdateRuntime) -> std::io::Result<Option<LinuxPackageInstall>> {
    // An AppImage that happens to carry a package-type file is never a distro install.
    if runtime.app_image.is_some() {
        return Ok(None);
    }
    let Some(kind) = linux_package_kind(&runtime.resources_path) else { return Ok(None) };
    let tools = runtime.tools.clone().unwrap_or_default();
    let system_uid = runtime.system_uid.unwrap_or(0);
    let executable = std::fs::canonicalize(&runtime.executable_path)?;
    let Some(install_dir) = executable.parent().map(Path::to_path_buf) else { return Ok(None) };
    let resources = std::fs::canonicalize(&runtime.resources_path)?;
    if resources == install_dir || !resources.starts_with(&install_dir) {
        return Ok(None);
    }
    // Installed by the package manager: system-owned and not writable by the person, including
    // the helper root runs to install the update.
    let helper = install_dir.join(LINUX_PACKAGE_HELPER);
    let helper_dir = helper.parent().map(Path::to_path_buf).unwrap_or_default();
    for file in [&executable, &install_dir, &resources, &helper_dir, &helper] {
        let info = std::fs::symlink_metadata(file)?;
        if info.uid() != system_uid || info.mode() & 0o022 != 0 {
            return Ok(None);
        }
    }
    if !is_executable_file(&helper) || !ancestors_protected(&install_dir, system_uid)? {
        return Ok(None);
    }
    let config = std::fs::symlink_metadata(resources.join("app-update.yml"))?;
    if !config.is_file() || config.len() == 0 || config.len() > 65_536 {
        return Ok(None);
    }
    let mut needed = match kind {
        LinuxPackageKind::Deb => vec![&tools.apt_get, &tools.dpkg_deb, &tools.dpkg_query],
        LinuxPackageKind::Rpm => vec![&tools.dnf, &tools.rpm],
    };
    // The person approves the install in the desktop's own password prompt.
    if runtime.uid != Some(0) {
        needed.push(&tools.pkexec);
    }
    if !needed.iter().all(|tool| is_executable_file(tool)) {
        return Ok(None);
    }
    if kind == LinuxPackageKind::Deb {
        let info_dir = runtime.dpkg_info_dir.clone().unwrap_or_else(|| "/var/lib/dpkg/info".into());
        let owned = std::fs::read_to_string(info_dir.join(format!("{LINUX_PACKAGE_NAME}.list")))?;
        let executable = executable.to_string_lossy();
        if !owned.split('\n').any(|line| line == executable) {
            return Ok(None);
        }
    }
    Ok(Some(LinuxPackageInstall { kind, helper }))
}

/// `canUpdateLinuxPackage`: the package format of an install that can update itself.
pub fn can_update_linux_package(runtime: &LinuxPackageUpdateRuntime) -> Option<LinuxPackageKind> {
    inspect_linux_package(runtime).map(|install| install.kind)
}

/// A finished command (`CommandResult`); `code` is `None` for a signal or spawn failure.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandResult {
    /// The exit code.
    pub code: Option<i32>,
    /// Captured stdout.
    pub stdout: String,
    /// Captured stderr.
    pub stderr: String,
}

/// `runCommand`: run `file` with `args` directly (no shell), `LC_ALL=C`.
pub fn run_command(file: &Path, args: &[String]) -> CommandResult {
    match Command::new(file).args(args).env("LC_ALL", "C").output_locked() {
        Ok(out) => CommandResult {
            code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        },
        Err(_) => CommandResult { code: None, ..CommandResult::default() },
    }
}

/// `LinuxPackageInstallOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxPackageInstallOutcome {
    /// The new version is installed.
    Installed,
    /// The person closed the password prompt.
    Cancelled,
    /// Refused, failed, or the wrong version afterwards.
    Failed,
}

/// `LinuxPackageInstallOptions`.
pub struct LinuxPackageInstallOptions<'a> {
    /// The downloaded package's format.
    pub kind: LinuxPackageKind,
    /// The running install, checked again right before pkexec.
    pub runtime: &'a LinuxPackageUpdateRuntime,
    /// The downloaded package, checked against the feed.
    pub installer: &'a Path,
    /// Base64 SHA-512 from the release feed.
    pub sha512: &'a str,
    /// The version the feed announced.
    pub version: &'a str,
    /// The person's uid.
    pub uid: Option<u32>,
    /// The command runner (default [`run_command`]).
    pub run: &'a mut dyn FnMut(&Path, &[String]) -> CommandResult,
    /// Tool paths (default [`LinuxPackageTools::default`]).
    pub tools: Option<&'a LinuxPackageTools>,
    /// Diagnostics.
    pub log: Option<&'a mut dyn FnMut(&str)>,
}

fn valid_sha512(text: &str) -> bool {
    text.len() == 88
        && text.ends_with("==")
        && text[..86].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

fn valid_version(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.trim().split('\n').collect();
    let joined = lines[lines.len().saturating_sub(6)..].join(" | ");
    joined.chars().take(800).collect()
}

/// `installLinuxPackageUpdate`: install a downloaded Aiden DEB or RPM with the system package
/// manager after the person approves it in the desktop's password prompt (pkexec).
pub fn install_linux_package_update(options: LinuxPackageInstallOptions<'_>) -> LinuxPackageInstallOutcome {
    let default_tools = LinuxPackageTools::default();
    let tools = options.tools.unwrap_or(&default_tools);
    let mut ignore = |_: &str| {};
    let log: &mut dyn FnMut(&str) = match options.log {
        Some(log) => log,
        None => &mut ignore,
    };
    let run = options.run;
    if !valid_sha512(options.sha512) || !valid_version(options.version) || !options.installer.is_absolute() {
        return LinuxPackageInstallOutcome::Failed;
    }
    let Some(install) = inspect_linux_package(options.runtime).filter(|i| i.kind == options.kind) else {
        log("The installed package or its update helper is no longer protected; update it with your package manager.");
        return LinuxPackageInstallOutcome::Failed;
    };
    let Ok(digest) = base64::engine::general_purpose::STANDARD.decode(options.sha512) else {
        return LinuxPackageInstallOutcome::Failed;
    };
    let sha512_hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    let args = vec![
        options.kind.as_str().to_owned(),
        options.installer.to_string_lossy().into_owned(),
        sha512_hex,
        options.version.to_owned(),
    ];
    let elevated = options.uid == Some(0);
    let result = if elevated {
        run(&install.helper, &args)
    } else {
        let mut with_helper = vec![install.helper.to_string_lossy().into_owned()];
        with_helper.extend(args);
        run(&tools.pkexec, &with_helper)
    };
    // pkexec exits 126 when the person closes the password prompt.
    if !elevated && result.code == Some(126) {
        return LinuxPackageInstallOutcome::Cancelled;
    }
    if result.code == Some(3) {
        log(&format!("The downloaded package is not the verified {LINUX_PACKAGE_NAME} {}.", options.version));
        return LinuxPackageInstallOutcome::Failed;
    }
    if result.code != Some(0) {
        let code = result.code.map_or_else(|| "signal".to_owned(), |c| c.to_string());
        let detail = if result.stderr.is_empty() { &result.stdout } else { &result.stderr };
        log(&format!("The package manager could not install the update (exit {code}): {}", tail(detail)));
        return LinuxPackageInstallOutcome::Failed;
    }
    let (check_file, check_args): (&Path, Vec<String>) = match options.kind {
        LinuxPackageKind::Deb => {
            (&tools.dpkg_query, vec!["--showformat=${Version}".into(), "--show".into(), LINUX_PACKAGE_NAME.into()])
        }
        LinuxPackageKind::Rpm => {
            (&tools.rpm, vec!["-q".into(), "--queryformat".into(), "%{VERSION}".into(), LINUX_PACKAGE_NAME.into()])
        }
    };
    let installed = run(check_file, &check_args);
    if installed.code != Some(0) || installed.stdout.trim() != options.version {
        let found = installed.stdout.trim();
        log(&format!(
            "After installing, the system reports {LINUX_PACKAGE_NAME} {}.",
            if found.is_empty() { "missing" } else { found }
        ));
        return LinuxPackageInstallOutcome::Failed;
    }
    LinuxPackageInstallOutcome::Installed
}
