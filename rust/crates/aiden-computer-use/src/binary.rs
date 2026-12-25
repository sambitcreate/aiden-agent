//! Helper bundle resolution, SHA-256 verification, and bounded subprocess runner
//! (`main/services/computer-use/binary.ts` and `process.ts`).

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::contract::{CUA_DRIVER_BROKER_EXECUTABLE, CUA_DRIVER_VERSION, CuaDriverError, codesign_verify_arguments};

/// Pinned upstream `cua-driver` SHA-256 (`CUA_DRIVER_BINARY_SHA256`).
pub const CUA_DRIVER_BINARY_SHA256: &str = "000aa657665192698111adec176cd84f22cc46c29cf0feedab797609cd4756bf";
/// Pinned upstream `cua-driver` size, checked before the file is hashed (`CUA_DRIVER_BINARY_BYTES`).
pub const CUA_DRIVER_BINARY_BYTES: u64 = 57_123_936;
/// Pinned upstream signing identifier.
pub const CUA_DRIVER_UPSTREAM_SIGNING_IDENTIFIER: &str = "cua-driver";
/// Pinned upstream signing team ID.
pub const CUA_DRIVER_UPSTREAM_SIGNING_TEAM_ID: &str = "YCK386LBJ7";
/// Pinned upstream signing requirement (`CUA_DRIVER_UPSTREAM_PIN.signingRequirement`).
pub const CUA_DRIVER_UPSTREAM_SIGNING_REQUIREMENT: &str =
    "anchor apple generic and identifier \"cua-driver\" and certificate leaf[subject.OU] = \"YCK386LBJ7\"";

/// The pinned Linux arm64 driver of the same upstream release, for Linux Bot computers on Apple
/// silicon Macs (`CUA_DRIVER_LINUX_ARM64_UPSTREAM_PIN`). It has no macOS signature, so its exact
/// byte length and SHA-256 are the whole check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CuaDriverLinuxArm64Pin {
    /// Release version.
    pub version: &'static str,
    /// Upstream release tag.
    pub tag: &'static str,
    /// Release asset URL.
    pub url: &'static str,
    /// Archive size.
    pub archive_bytes: u64,
    /// Archive SHA-256.
    pub archive_sha256: &'static str,
    /// Executable size.
    pub binary_bytes: u64,
    /// Executable SHA-256.
    pub binary_sha256: &'static str,
}

/// See [`CuaDriverLinuxArm64Pin`].
pub const CUA_DRIVER_LINUX_ARM64_PIN: CuaDriverLinuxArm64Pin = CuaDriverLinuxArm64Pin {
    version: CUA_DRIVER_VERSION,
    tag: "cua-driver-rs-v0.84.1",
    url: "https://github.com/trycua/cua/releases/download/cua-driver-rs-v0.84.1/cua-driver-rs-0.84.1-linux-arm64-binary.tar.gz",
    archive_bytes: 29_594_397,
    archive_sha256: "a78b0641a23af47b96608c13b7b1fe01635a0e5f6a9a1b6a5bb9340519a33769",
    binary_bytes: 34_385_040,
    binary_sha256: "e4efa6c995d5d040758e21df2e2e11d6c2cd3cf8fea2c30aa96d3e83503df243",
};

/// Path resolution options (`CuaDriverPathOptions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CuaDriverPathOptions {
    /// App directory path.
    pub app_path: PathBuf,
    /// Whether this is a packaged build (`app.isPackaged`).
    pub is_packaged: bool,
    /// Host platform (`"darwin"`, `"linux"`, `"win32"`).
    pub platform: String,
    /// Resources directory path (`Contents/Resources` in packaged builds).
    pub resources_path: PathBuf,
}

/// Command invocation (`CuaDriverInvocation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CuaDriverInvocation {
    /// Executable command path.
    pub command: String,
    /// Prefix arguments passed before command-specific args.
    pub prefix_args: Vec<String>,
}

/// Resolved helper installation (`CuaDriverInstallation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CuaDriverInstallation {
    /// Path to `CuaDriver.app`.
    pub broker_app_path: PathBuf,
    /// Broker invocation.
    pub invocation: CuaDriverInvocation,
}

/// Bounded command execution options (`RunCuaDriverCommandOptions`).
#[derive(Debug, Clone)]
pub struct RunCommandOptions {
    /// Clean child environment.
    pub env: BTreeMap<String, String>,
    /// Optional cancellation token.
    pub cancel: Option<CancellationToken>,
    /// Execution timeout.
    pub timeout: Duration,
    /// Maximum stdout/stderr bytes captured (default 256 KiB).
    pub max_output_bytes: usize,
}

impl Default for RunCommandOptions {
    fn default() -> Self {
        Self { env: BTreeMap::new(), cancel: None, timeout: Duration::from_secs(6), max_output_bytes: 256 * 1024 }
    }
}

/// Captured bounded command output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    /// Captured stdout.
    pub stdout: String,
    /// Captured stderr.
    pub stderr: String,
    /// Exit status code.
    pub exit_code: i32,
}

fn check_cancelled(cancel: Option<&CancellationToken>) -> Result<(), CuaDriverError> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(CuaDriverError::new("cancelled", "Computer Use verification was cancelled."));
    }
    Ok(())
}

fn vendored_helper_app_path(options: &CuaDriverPathOptions) -> PathBuf {
    if options.is_packaged {
        let parent = options.resources_path.parent().unwrap_or(&options.resources_path);
        parent.join("Helpers").join("CuaDriver.app")
    } else {
        options.app_path.join("build").join("computer-use").join("CuaDriver.app")
    }
}

/// Licence notice path inside the helper bundle (`vendoredCuaDriverNoticePath`).
#[must_use]
pub fn vendored_cua_driver_notice_path(options: &CuaDriverPathOptions) -> PathBuf {
    vendored_helper_app_path(options).join("Contents").join("Resources").join("LICENSE.cua-driver.md")
}

fn verify_regular_executable(
    candidate: &Path,
    message: &str,
    cancel: Option<&CancellationToken>,
) -> Result<fs::Metadata, CuaDriverError> {
    check_cancelled(cancel)?;
    let meta = fs::symlink_metadata(candidate).map_err(|_| CuaDriverError::new("driver_missing", message))?;
    check_cancelled(cancel)?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(CuaDriverError::new("driver_missing", message));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return Err(CuaDriverError::new("driver_missing", message));
        }
    }
    Ok(meta)
}

/// The driver must be the pinned release: its exact size, then its SHA-256.
fn verify_pinned_driver(driver: &Path, size: u64, cancel: Option<&CancellationToken>) -> Result<(), CuaDriverError> {
    if size != CUA_DRIVER_BINARY_BYTES || hash_file(driver, cancel)? != CUA_DRIVER_BINARY_SHA256 {
        return Err(CuaDriverError::new(
            "driver_integrity_failed",
            format!("The cua-driver executable does not match Aiden's pinned {CUA_DRIVER_VERSION} release."),
        ));
    }
    Ok(())
}

fn hash_file(file_path: &Path, cancel: Option<&CancellationToken>) -> Result<String, CuaDriverError> {
    let mut file = File::open(file_path)
        .map_err(|_| CuaDriverError::new("driver_missing", "The cua-driver executable could not be read."))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        check_cancelled(cancel)?;
        let n = file
            .read(&mut buf)
            .map_err(|_| CuaDriverError::new("driver_missing", "The cua-driver executable could not be read."))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    check_cancelled(cancel)?;
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    Ok(hex)
}

/// Resolves and verifies the vendored upstream `cua-driver` executable inside the
/// helper bundle (`resolveVendoredCuaDriverExecutable`).
pub async fn resolve_vendored_cua_driver_executable(
    options: &CuaDriverPathOptions,
    cancel: Option<CancellationToken>,
) -> Result<PathBuf, CuaDriverError> {
    check_cancelled(cancel.as_ref())?;
    if options.platform != "darwin" {
        return Err(CuaDriverError::new("unsupported_platform", "The guest driver is copied only from a Mac."));
    }
    let broker_app_path = vendored_helper_app_path(options);
    let driver_path = broker_app_path.join("Contents").join("MacOS").join("cua-driver");
    let missing = if options.is_packaged {
        "The packaged cua-driver executable is missing or invalid."
    } else {
        "The pinned cua-driver has not been vendored. Run npm run computer-use:vendor."
    };
    let app_meta =
        fs::symlink_metadata(&broker_app_path).map_err(|_| CuaDriverError::new("driver_missing", missing))?;
    check_cancelled(cancel.as_ref())?;
    if !app_meta.is_dir() || app_meta.file_type().is_symlink() {
        return Err(CuaDriverError::new("driver_missing", missing));
    }
    let driver_size = verify_regular_executable(&driver_path, missing, cancel.as_ref())?.len();
    let resolved_app =
        fs::canonicalize(&broker_app_path).map_err(|_| CuaDriverError::new("driver_missing", missing))?;
    let resolved_driver = fs::canonicalize(&driver_path).map_err(|_| CuaDriverError::new("driver_missing", missing))?;
    let macos_dir = resolved_app.join("Contents").join("MacOS");
    if !resolved_driver.starts_with(&macos_dir) {
        return Err(CuaDriverError::new("invalid_driver_path", "The cua-driver executable escaped its helper bundle."));
    }
    verify_pinned_driver(&resolved_driver, driver_size, cancel.as_ref())?;
    let verify_args =
        codesign_verify_arguments(&resolved_driver.to_string_lossy(), Some(CUA_DRIVER_UPSTREAM_SIGNING_REQUIREMENT));
    let verify = run_cua_driver_command(
        &CuaDriverInvocation { command: "/usr/bin/codesign".to_owned(), prefix_args: Vec::new() },
        &verify_args,
        RunCommandOptions { cancel, ..RunCommandOptions::default() },
    )
    .await;
    match verify {
        Ok(_) => Ok(resolved_driver),
        Err(err) if err.code == "cancelled" => Err(err),
        Err(_) => Err(CuaDriverError::new(
            "driver_integrity_failed",
            "The cua-driver executable failed its pinned signing requirement.",
        )),
    }
}

fn vendored_linux_driver_dir(options: &CuaDriverPathOptions) -> PathBuf {
    if options.is_packaged {
        options.resources_path.join("bot-computers").join("cua-driver-linux-arm64")
    } else {
        options.app_path.join("build").join("computer-use").join("cua-driver-linux-arm64")
    }
}

/// A 64-bit little-endian ELF header for aarch64 (`isElfAarch64Header`).
fn is_elf_aarch64_header(header: &[u8]) -> bool {
    header.len() >= 20
        && header.starts_with(b"\x7fELF")
        && header[4] == 2
        && header[5] == 1
        && header[18..20] == [183, 0]
}

/// The vendored Linux arm64 `cua-driver` for Linux Bot computers
/// (`resolveVendoredLinuxCuaDriverExecutable`): a regular, non-symlink aarch64 ELF file with the
/// exact pinned size and SHA-256. It is stored without the executable bit, as data.
pub fn resolve_vendored_linux_cua_driver_executable(
    options: &CuaDriverPathOptions,
    cancel: Option<&CancellationToken>,
) -> Result<PathBuf, CuaDriverError> {
    check_cancelled(cancel)?;
    if options.platform != "darwin" {
        return Err(CuaDriverError::new("unsupported_platform", "The guest driver is copied only from a Mac."));
    }
    let missing = || {
        CuaDriverError::new(
            "driver_missing",
            if options.is_packaged {
                "The packaged Linux arm64 cua-driver executable is missing or invalid."
            } else {
                "The pinned Linux arm64 cua-driver has not been vendored. Run npm run computer-use:vendor."
            },
        )
    };
    let driver_dir = vendored_linux_driver_dir(options);
    let driver_path = driver_dir.join("cua-driver");
    // `symlink_metadata` doesn't follow a link, so a linked directory or file is refused here.
    if !fs::symlink_metadata(&driver_dir).map_err(|_| missing())?.is_dir() {
        return Err(missing());
    }
    let info = fs::symlink_metadata(&driver_path).map_err(|_| missing())?;
    if !info.is_file() {
        return Err(missing());
    }
    let integrity = |message: String| CuaDriverError::new("driver_integrity_failed", message);
    if info.len() != CUA_DRIVER_LINUX_ARM64_PIN.binary_bytes {
        return Err(integrity(format!(
            "The Linux arm64 cua-driver size does not match Aiden's pinned {CUA_DRIVER_VERSION} release."
        )));
    }
    let resolved_dir = fs::canonicalize(&driver_dir).map_err(|_| missing())?;
    let resolved_driver = fs::canonicalize(&driver_path).map_err(|_| missing())?;
    if !resolved_driver.starts_with(&resolved_dir) {
        return Err(CuaDriverError::new("invalid_driver_path", "The Linux arm64 cua-driver escaped its directory."));
    }
    check_cancelled(cancel)?;
    let mut header = Vec::with_capacity(20);
    File::open(&resolved_driver).and_then(|file| file.take(20).read_to_end(&mut header)).map_err(|_| missing())?;
    if !is_elf_aarch64_header(&header) {
        return Err(integrity("The vendored Linux arm64 cua-driver is not an aarch64 ELF binary.".to_owned()));
    }
    if hash_file(&resolved_driver, cancel)? != CUA_DRIVER_LINUX_ARM64_PIN.binary_sha256 {
        return Err(integrity(format!(
            "The Linux arm64 cua-driver does not match Aiden's pinned {CUA_DRIVER_VERSION} release."
        )));
    }
    Ok(resolved_driver)
}

fn signing_requirement(identifier: &str, team_identifier: &str) -> String {
    format!(
        "anchor apple generic and identifier \"{identifier}\" and certificate leaf[subject.OU] = \"{team_identifier}\""
    )
}

/// `codesign --display --verbose=4` fields (`CodeSigningDescription`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct CodeSigningDescription {
    executable: Option<String>,
    identifier: Option<String>,
    team_identifier: Option<String>,
}

fn parse_code_signing_description(output: &str) -> CodeSigningDescription {
    let mut result = CodeSigningDescription::default();
    for line in output.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)) {
        if let Some(value) = line.strip_prefix("Executable=") {
            result.executable = Some(value.to_owned());
        } else if let Some(value) = line.strip_prefix("Identifier=") {
            result.identifier = Some(value.to_owned());
        } else if let Some(value) = line.strip_prefix("TeamIdentifier=")
            && value != "not set"
        {
            result.team_identifier = Some(value.to_owned());
        }
    }
    result
}

fn codesign_command_options(cancel: Option<&CancellationToken>) -> RunCommandOptions {
    RunCommandOptions {
        env: crate::contract::build_cua_driver_environment(&std::collections::HashMap::new(), None),
        cancel: cancel.cloned(),
        timeout: Duration::from_secs(6),
        ..RunCommandOptions::default()
    }
}

fn codesign() -> CuaDriverInvocation {
    CuaDriverInvocation { command: "/usr/bin/codesign".to_owned(), prefix_args: Vec::new() }
}

/// `describeCode`: a missing signature is `identity_verification_failed`; cancellation stays.
async fn describe_code(
    target: &str,
    cancel: Option<&CancellationToken>,
) -> Result<CodeSigningDescription, CuaDriverError> {
    let args = ["--display".to_owned(), "--verbose=4".to_owned(), target.to_owned()];
    let output = run_cua_driver_command(&codesign(), &args, codesign_command_options(cancel)).await.map_err(|err| {
        if err.code == "cancelled" {
            err
        } else {
            CuaDriverError::new("identity_verification_failed", "A code signature is unavailable.")
        }
    })?;
    Ok(parse_code_signing_description(&format!("{}\n{}", output.stdout, output.stderr)))
}

/// `verifyCode`: `codesign --verify` with the pinned arguments.
async fn verify_code(
    target: &str,
    requirement: Option<&str>,
    cancel: Option<&CancellationToken>,
) -> Result<(), CuaDriverError> {
    run_cua_driver_command(
        &codesign(),
        &codesign_verify_arguments(target, requirement),
        codesign_command_options(cancel),
    )
    .await
    .map(drop)
}

fn is_team_identifier(value: &str) -> bool {
    value.len() == 10 && value.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// `currentAidenSigningTeam`: this running process must be Aiden's signed production app.
async fn current_aiden_signing_team(cancel: Option<&CancellationToken>) -> Result<String, CuaDriverError> {
    let target = format!("+{}", std::process::id());
    let description = describe_code(&target, cancel).await?;
    let team = description.team_identifier.clone().unwrap_or_default();
    if description.identifier.as_deref() != Some(crate::contract::CUA_DRIVER_HOST_BUNDLE_ID)
        || !is_team_identifier(&team)
    {
        return Err(CuaDriverError::new(
            "host_identity_invalid",
            "Computer Use requires a signed packaged build of Aiden.",
        ));
    }
    verify_code(&target, None, cancel).await.map_err(|err| {
        if err.code == "cancelled" {
            err
        } else {
            CuaDriverError::new("host_identity_invalid", "Aiden's running code signature could not be verified.")
        }
    })?;
    Ok(team)
}

/// `verifyCuaDriverBridgeProcess`: the exact, already-spawned bridge process must be the signed
/// helper's broker executable under Aiden's own signing team.
pub async fn verify_cua_driver_bridge_process(
    pid: u32,
    expected_executable: &Path,
    cancel: Option<CancellationToken>,
) -> Result<(), CuaDriverError> {
    check_cancelled(cancel.as_ref())?;
    if pid <= 1 {
        return Err(CuaDriverError::new("bridge_identity_invalid", "Computer Use started an invalid bridge."));
    }
    let expected_path = fs::canonicalize(expected_executable)
        .map_err(|_| CuaDriverError::new("bridge_identity_invalid", "The Computer Use bridge disappeared."))?;
    check_cancelled(cancel.as_ref())?;
    let team_identifier = current_aiden_signing_team(cancel.as_ref()).await?;
    let target = format!("+{pid}");
    let description = describe_code(&target, cancel.as_ref()).await?;
    let actual_path =
        description.executable.as_deref().and_then(|path| fs::canonicalize(path).ok()).unwrap_or_default();
    check_cancelled(cancel.as_ref())?;
    if actual_path != expected_path
        || description.identifier.as_deref() != Some(crate::contract::CUA_DRIVER_BROKER_BUNDLE_ID)
        || description.team_identifier.as_deref() != Some(team_identifier.as_str())
    {
        return Err(CuaDriverError::new(
            "bridge_identity_invalid",
            "The running Computer Use bridge did not match Aiden's signed helper.",
        ));
    }
    verify_code(&target, None, cancel.as_ref()).await.map_err(|err| {
        if err.code == "cancelled" {
            err
        } else {
            CuaDriverError::new(
                "bridge_identity_invalid",
                "The running Computer Use bridge signature could not be verified.",
            )
        }
    })
}

/// Resolves and verifies the helper bundle installation (`resolveCuaDriverInstallation`): the
/// packaged app's `Contents/Helpers/CuaDriver.app`, or `build/computer-use/CuaDriver.app` under the
/// app path in a development build, checked for its bundle identity, the pinned driver hash and
/// signature, and (packaged) Aiden's own signing team.
pub async fn resolve_cua_driver_installation(
    options: &CuaDriverPathOptions,
    cancel: Option<CancellationToken>,
) -> Result<CuaDriverInstallation, CuaDriverError> {
    check_cancelled(cancel.as_ref())?;
    if options.platform != "darwin" {
        return Err(CuaDriverError::new(
            "unsupported_platform",
            "Aiden Computer Use is not available on this platform.",
        ));
    }
    let broker_app_path = vendored_helper_app_path(options);
    let exec_dir = broker_app_path.join("Contents").join("MacOS");
    let driver_path = exec_dir.join("cua-driver");
    let broker_path = exec_dir.join(CUA_DRIVER_BROKER_EXECUTABLE);
    let info_plist_path = broker_app_path.join("Contents").join("Info.plist");
    let missing = if options.is_packaged {
        "The packaged Aiden Computer Use helper is missing or invalid."
    } else {
        "The pinned Computer Use helper has not been built. Run npm run computer-use:vendor."
    };
    let app_meta = fs::symlink_metadata(&broker_app_path).map_err(|_| {
        if cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
            CuaDriverError::new("cancelled", "Computer Use verification was cancelled.")
        } else {
            CuaDriverError::new("driver_missing", missing)
        }
    })?;
    check_cancelled(cancel.as_ref())?;
    if !app_meta.is_dir() || app_meta.file_type().is_symlink() {
        return Err(CuaDriverError::new("driver_missing", missing));
    }
    verify_regular_executable(
        &broker_path,
        "The Aiden Computer Use broker executable is missing or invalid.",
        cancel.as_ref(),
    )?;
    let driver_size = verify_regular_executable(
        &driver_path,
        "The pinned cua-driver executable is missing or invalid.",
        cancel.as_ref(),
    )?
    .len();
    let escaped =
        || CuaDriverError::new("invalid_driver_path", "The Computer Use executable escaped its signed helper bundle.");
    let resolved_app =
        fs::canonicalize(&broker_app_path).map_err(|_| CuaDriverError::new("driver_missing", missing))?;
    let resolved_driver = fs::canonicalize(&driver_path).map_err(|_| escaped())?;
    let resolved_broker = fs::canonicalize(&broker_path).map_err(|_| escaped())?;
    check_cancelled(cancel.as_ref())?;
    let macos_dir = resolved_app.join("Contents").join("MacOS");
    if !resolved_driver.starts_with(&macos_dir) || !resolved_broker.starts_with(&macos_dir) {
        return Err(escaped());
    }
    // A wrong-sized driver is refused before anything runs or is hashed.
    if driver_size != CUA_DRIVER_BINARY_BYTES {
        return Err(CuaDriverError::new(
            "driver_integrity_failed",
            format!("The cua-driver executable does not match Aiden's pinned {CUA_DRIVER_VERSION} release."),
        ));
    }

    let plist_args = [
        "-extract".to_owned(),
        "CFBundleIdentifier".to_owned(),
        "raw".to_owned(),
        "-o".to_owned(),
        "-".to_owned(),
        info_plist_path.to_string_lossy().into_owned(),
    ];
    let plist = run_cua_driver_command(
        &CuaDriverInvocation { command: "/usr/bin/plutil".to_owned(), prefix_args: Vec::new() },
        &plist_args,
        codesign_command_options(cancel.as_ref()),
    )
    .await
    .map_err(|err| {
        if err.code == "cancelled" {
            err
        } else {
            CuaDriverError::new("driver_integrity_failed", "The helper bundle metadata is invalid.")
        }
    })?;
    if plist.stdout.trim() != crate::contract::CUA_DRIVER_BROKER_BUNDLE_ID {
        return Err(CuaDriverError::new(
            "driver_integrity_failed",
            "The Computer Use helper has an unexpected bundle identity.",
        ));
    }

    verify_pinned_driver(&resolved_driver, driver_size, cancel.as_ref())?;
    verify_code(
        &resolved_driver.to_string_lossy(),
        Some(&signing_requirement(CUA_DRIVER_UPSTREAM_SIGNING_IDENTIFIER, CUA_DRIVER_UPSTREAM_SIGNING_TEAM_ID)),
        cancel.as_ref(),
    )
    .await
    .map_err(|err| {
        if err.code == "cancelled" {
            err
        } else {
            CuaDriverError::new(
                "driver_integrity_failed",
                "The cua-driver executable failed its pinned signing requirement.",
            )
        }
    })?;

    let app = resolved_app.to_string_lossy().into_owned();
    let broker = resolved_broker.to_string_lossy().into_owned();
    if options.is_packaged {
        let team_identifier = current_aiden_signing_team(cancel.as_ref()).await?;
        let helper_requirement = signing_requirement(crate::contract::CUA_DRIVER_BROKER_BUNDLE_ID, &team_identifier);
        let (app_ok, broker_ok) = tokio::join!(
            verify_code(&app, Some(&helper_requirement), cancel.as_ref()),
            verify_code(&broker, Some(&helper_requirement), cancel.as_ref()),
        );
        if app_ok.is_err() || broker_ok.is_err() {
            check_cancelled(cancel.as_ref())?;
            return Err(CuaDriverError::new(
                "driver_integrity_failed",
                "The Aiden Computer Use helper did not match Aiden's signing identity.",
            ));
        }
    } else {
        // Development helpers may be ad-hoc signed so packaging can be exercised. The runtime
        // bridge check still fails closed outside a signed production app.
        let (app_ok, broker_ok) =
            tokio::join!(verify_code(&app, None, cancel.as_ref()), verify_code(&broker, None, cancel.as_ref()));
        if app_ok.is_err() || broker_ok.is_err() {
            check_cancelled(cancel.as_ref())?;
            return Err(CuaDriverError::new(
                "driver_integrity_failed",
                "The Aiden Computer Use helper signature is invalid.",
            ));
        }
    }

    Ok(CuaDriverInstallation {
        broker_app_path: resolved_app,
        invocation: CuaDriverInvocation { command: broker, prefix_args: Vec::new() },
    })
}

/// Maximum stderr bytes a bounded command may write (`MAX_STDERR_BYTES`).
const MAX_STDERR_BYTES: usize = 16 * 1024;
/// Grace after SIGTERM before escalating to SIGKILL (`TERMINATE_GRACE_MS`).
const TERMINATE_GRACE: Duration = Duration::from_millis(500);
/// Grace after SIGKILL (or a refused SIGTERM) for the exit to land (`KILL_GRACE_MS`).
const KILL_GRACE: Duration = Duration::from_millis(1_000);

fn child_reaped(child: &mut tokio::process::Child) -> bool {
    matches!(child.try_wait(), Ok(Some(_)))
}

/// Terminates the exact direct child: SIGTERM, a bounded grace, then SIGKILL
/// (`terminateDirectChild` in `process.ts`). Once the child is known reaped its PID is never
/// signalled again, because the OS may already have reused it.
pub(crate) async fn terminate_direct_child(child: &mut tokio::process::Child) {
    if child_reaped(child) {
        return;
    }
    let Some(pid) = child.id() else {
        return;
    };
    let mut kill = Command::new("/bin/kill");
    kill.args(["-TERM", &pid.to_string()]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let signalled =
        aiden_core::spawn_lock::with_spawn_lock(|| kill.status()).await.is_ok_and(|status| status.success());
    // A refused signal means the child is already exiting. Let its exit land.
    if !signalled {
        drop(tokio::time::timeout(KILL_GRACE, child.wait()).await);
        return;
    }
    if tokio::time::timeout(TERMINATE_GRACE, child.wait()).await.is_ok() {
        return;
    }
    // Recheck after the timer to close the exit-vs-escalation race.
    if child_reaped(child) {
        return;
    }
    if child.start_kill().is_err() {
        return;
    }
    drop(tokio::time::timeout(KILL_GRACE, child.wait()).await);
}

fn signal_name(status: std::process::ExitStatus) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.signal().map(|signal| match signal {
            1 => "SIGHUP".to_owned(),
            2 => "SIGINT".to_owned(),
            3 => "SIGQUIT".to_owned(),
            6 => "SIGABRT".to_owned(),
            9 => "SIGKILL".to_owned(),
            11 => "SIGSEGV".to_owned(),
            13 => "SIGPIPE".to_owned(),
            15 => "SIGTERM".to_owned(),
            other => format!("signal {other}"),
        })
    }
    #[cfg(not(unix))]
    {
        let _ = status;
        None
    }
}

/// Reads one child pipe, reporting an overflow past `limit` bytes instead of truncating.
fn spawn_bounded_reader<R>(
    pipe: Option<R>,
    limit: usize,
    overflow_message: &'static str,
    overflow: tokio::sync::mpsc::UnboundedSender<&'static str>,
) -> tokio::task::JoinHandle<String>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut out = Vec::new();
        if let Some(mut pipe) = pipe {
            let mut buf = [0u8; 4096];
            loop {
                match pipe.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if out.len() + n > limit {
                            overflow.send(overflow_message).ok();
                            break;
                        }
                        out.extend_from_slice(&buf[..n]);
                    }
                }
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    })
}

/// Runs a bounded child command, supervising only the exact direct child
/// (`runCuaDriverCommand` in `process.ts`).
///
/// Timeout, cancellation and oversized output terminate the exact direct child (SIGTERM, then
/// SIGKILL) and settle once it is reaped, without waiting on stdio a descendant inherited. A
/// normal exit settles once the child's stdio closes, still bounded by the timeout.
pub async fn run_cua_driver_command(
    invocation: &CuaDriverInvocation,
    args: &[String],
    options: RunCommandOptions,
) -> Result<CommandOutput, CuaDriverError> {
    let cancelled = || CuaDriverError::new("cancelled", "cua-driver request was cancelled.");
    let timed_out = || CuaDriverError::with_retryable("timeout", "cua-driver did not respond in time.", true);
    if options.cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
        return Err(cancelled());
    }
    let mut cmd = Command::new(&invocation.command);
    // Keep an exact child handle instead of creating a process group: a delayed negative-PID
    // signal could target an unrelated reused PGID.
    cmd.args(&invocation.prefix_args)
        .args(args)
        .env_clear()
        .envs(&options.env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = aiden_core::spawn_lock::with_spawn_lock(|| cmd.spawn()).map_err(|err| {
        let code = if err.kind() == std::io::ErrorKind::NotFound { "driver_missing" } else { "spawn_failed" };
        CuaDriverError::new(code, "The pinned cua-driver helper is unavailable.")
    })?;

    let (overflow_tx, mut overflow_rx) = tokio::sync::mpsc::unbounded_channel::<&'static str>();
    let stdout_task = spawn_bounded_reader(
        child.stdout.take(),
        options.max_output_bytes,
        "cua-driver returned too much output.",
        overflow_tx.clone(),
    );
    let stderr_task = spawn_bounded_reader(
        child.stderr.take(),
        MAX_STDERR_BYTES,
        "cua-driver returned too much diagnostic output.",
        overflow_tx,
    );
    let stdout_abort = stdout_task.abort_handle();
    let stderr_abort = stderr_task.abort_handle();

    let deadline = tokio::time::sleep(options.timeout);
    tokio::pin!(deadline);
    let cancel = options.cancel.clone();
    let cancel_wait = async move {
        match cancel {
            Some(token) => token.cancelled().await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(cancel_wait);
    enum Step {
        Exited(std::io::Result<std::process::ExitStatus>),
        Terminate(CuaDriverError),
    }
    let step = tokio::select! {
        biased;
        () = &mut cancel_wait => Step::Terminate(cancelled()),
        () = &mut deadline => Step::Terminate(timed_out()),
        Some(message) = overflow_rx.recv() => Step::Terminate(CuaDriverError::new("output_too_large", message)),
        status = child.wait() => Step::Exited(status),
    };
    let status = match step {
        Step::Terminate(err) => {
            // Settle only after the exact direct child has been supervised.
            terminate_direct_child(&mut child).await;
            stdout_abort.abort();
            stderr_abort.abort();
            return Err(err);
        }
        Step::Exited(Err(_)) => {
            stdout_abort.abort();
            stderr_abort.abort();
            return Err(CuaDriverError::new("command_failed", "cua-driver command failed."));
        }
        Step::Exited(Ok(status)) => status,
    };

    // The child is reaped; wait for its stdio to close (`close`), still bounded.
    let outputs = async { (stdout_task.await.unwrap_or_default(), stderr_task.await.unwrap_or_default()) };
    let (stdout, stderr) = tokio::select! {
        biased;
        () = &mut cancel_wait => Err(cancelled()),
        () = &mut deadline => Err(timed_out()),
        Some(message) = overflow_rx.recv() => Err(CuaDriverError::new("output_too_large", message)),
        outputs = outputs => Ok(outputs),
    }
    .inspect_err(|_| {
        stdout_abort.abort();
        stderr_abort.abort();
    })?;
    if let Ok(message) = overflow_rx.try_recv() {
        return Err(CuaDriverError::new("output_too_large", message));
    }
    let code = status.code().unwrap_or(-1);
    if status.success() {
        return Ok(CommandOutput { stdout, stderr, exit_code: code });
    }
    let diagnostic: String = stderr.trim().chars().take(600).collect();
    let how = match signal_name(status) {
        Some(signal) => format!("after {signal}"),
        None => format!("with code {code}"),
    };
    Err(CuaDriverError::new(
        "command_failed",
        format!(
            "cua-driver exited {how}{}",
            if diagnostic.is_empty() { ".".to_owned() } else { format!(": {diagnostic}") }
        ),
    ))
}
