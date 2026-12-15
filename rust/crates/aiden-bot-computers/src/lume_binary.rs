//! Vendored Lume binary verification: pins, bundle identity, SHA-256, and codesign
//! (`main/services/bot-computers/lume-binary.ts`).

use async_trait::async_trait;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::bounded_process::{BoundedProcessOptions, CancelToken, OverflowPolicy, run_bounded_process};
use crate::lume_cli::LumeInvocation;
use crate::types::{BotComputerError, BotComputerErrorCode};

/// Compiled security pins for the vendored Lume helper (`LUME_PINS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LumePins {
    pub version: &'static str,
    pub tag: &'static str,
    pub bundle_identifier: &'static str,
    pub bundle_version: &'static str,
    pub binary_sha256: &'static str,
    pub binary_bytes: u64,
    pub upstream_signing_team_id: &'static str,
    pub archive_sha256: &'static str,
}

pub const LUME_PINS: LumePins = LumePins {
    version: "0.6.1",
    tag: "lume-v0.6.1",
    bundle_identifier: "com.trycua.lume",
    bundle_version: "0.6.1",
    binary_sha256: "a369d63746690afe79626e357241df2f95b523e7f6f60ac9bc7665762abfc904",
    binary_bytes: 21_425_024,
    upstream_signing_team_id: "YCK386LBJ7",
    archive_sha256: "2675b7981b7d3eb525cd27f40a385c986052eb71b3360c0b2579644725f1bad8",
};

/// Apple codesign designated requirement for Lume (`lumeSigningRequirement`).
pub fn lume_signing_requirement() -> String {
    format!(
        r#"anchor apple generic and identifier "{}" and certificate leaf[subject.OU] = "{}""#,
        LUME_PINS.bundle_identifier, LUME_PINS.upstream_signing_team_id
    )
}

/// Tool runner + file hasher injected in tests.
#[async_trait]
pub trait LumeVerifyDeps: Send + Sync {
    async fn run_tool(&self, command: &str, args: &[String]) -> Result<(Option<i32>, String), BotComputerError>;
    async fn hash_file(&self, path: &Path) -> Result<String, BotComputerError>;
}

/// Real system verifier using `/usr/bin/plutil`, `/usr/bin/codesign`, and SHA-256.
pub struct SystemLumeVerifyDeps;

#[async_trait]
impl LumeVerifyDeps for SystemLumeVerifyDeps {
    async fn run_tool(&self, command: &str, args: &[String]) -> Result<(Option<i32>, String), BotComputerError> {
        let mut env = BTreeMap::new();
        env.insert("PATH".to_owned(), "/usr/bin:/bin:/usr/sbin:/sbin".to_owned());
        let res = run_bounded_process(
            command,
            args,
            BoundedProcessOptions {
                env,
                timeout_ms: 15_000,
                max_stdout_bytes: 64 * 1024,
                overflow: OverflowPolicy::Fail,
                ..BoundedProcessOptions::default()
            },
        )
        .await?;
        Ok((if res.timed_out { None } else { res.exit_code }, res.stdout))
    }

    async fn hash_file(&self, path: &Path) -> Result<String, BotComputerError> {
        let bytes = std::fs::read(path)
            .map_err(|_| BotComputerError::new(BotComputerErrorCode::LumeFailed, "Could not read Lume binary."))?;
        let digest = Sha256::digest(&bytes);
        Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
    }
}

/// Options for [`resolve_lume_installation`].
pub struct LumeInstallationOptions<'a> {
    pub platform: &'a str,
    pub arch: &'a str,
    pub is_packaged: bool,
    pub resources_path: PathBuf,
    pub app_path: PathBuf,
    pub cancel: Option<CancelToken>,
    pub deps: &'a dyn LumeVerifyDeps,
}

/// Verified Lume installation (`LumeInstallation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LumeInstallation {
    pub app_path: PathBuf,
    pub binary_path: PathBuf,
    pub invocation: LumeInvocation,
}

/// Path to `lume.app` in packaged vs development builds (`lumeAppPath`).
pub fn lume_app_path(is_packaged: bool, resources_path: &Path, app_path: &Path) -> PathBuf {
    if is_packaged {
        resources_path.join("..").join("Helpers").join("lume.app")
    } else {
        app_path.join("build").join("bot-computers").join("lume.app")
    }
}

fn check_cancelled(cancel: &Option<CancelToken>) -> Result<(), BotComputerError> {
    if cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
        return Err(BotComputerError::new(
            BotComputerErrorCode::Cancelled,
            "Checking the computer helper was cancelled.",
        ));
    }
    Ok(())
}

/// Locate and verify the vendored Lume helper (`resolveLumeInstallation`).
pub async fn resolve_lume_installation(
    options: LumeInstallationOptions<'_>,
) -> Result<LumeInstallation, BotComputerError> {
    check_cancelled(&options.cancel)?;
    if options.platform != "darwin" || options.arch != "arm64" {
        return Err(BotComputerError::new(
            BotComputerErrorCode::Unsupported,
            "Bot computers need a Mac with Apple silicon.",
        ));
    }
    let app = lume_app_path(options.is_packaged, &options.resources_path, &options.app_path);
    let binary = app.join("Contents").join("MacOS").join("lume");
    let missing = if options.is_packaged {
        "The packaged computer helper is missing or invalid."
    } else {
        "The pinned Lume helper has not been vendored. Run npm run bot-computers:vendor."
    };

    let app_meta = std::fs::symlink_metadata(&app)
        .map_err(|_| BotComputerError::new(BotComputerErrorCode::LumeFailed, missing))?;
    if !app_meta.is_dir() || app_meta.file_type().is_symlink() {
        return Err(BotComputerError::new(BotComputerErrorCode::LumeFailed, missing));
    }
    let bin_meta = std::fs::symlink_metadata(&binary)
        .map_err(|_| BotComputerError::new(BotComputerErrorCode::LumeFailed, missing))?;
    if !bin_meta.is_file() || bin_meta.file_type().is_symlink() || bin_meta.len() != LUME_PINS.binary_bytes {
        return Err(BotComputerError::new(BotComputerErrorCode::LumeFailed, missing));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if (bin_meta.permissions().mode() & 0o111) == 0 {
            return Err(BotComputerError::new(BotComputerErrorCode::LumeFailed, missing));
        }
    }

    let resolved_app =
        std::fs::canonicalize(&app).map_err(|_| BotComputerError::new(BotComputerErrorCode::LumeFailed, missing))?;
    let resolved_binary =
        std::fs::canonicalize(&binary).map_err(|_| BotComputerError::new(BotComputerErrorCode::LumeFailed, missing))?;
    check_cancelled(&options.cancel)?;
    if resolved_binary != resolved_app.join("Contents").join("MacOS").join("lume") {
        return Err(BotComputerError::new(
            BotComputerErrorCode::LumeFailed,
            "The computer helper escaped its signed bundle.",
        ));
    }
    let digest = options.deps.hash_file(&resolved_binary).await?;
    if digest != LUME_PINS.binary_sha256 {
        return Err(BotComputerError::new(
            BotComputerErrorCode::LumeFailed,
            format!("The computer helper does not match Aiden's pinned Lume {}.", LUME_PINS.version),
        ));
    }
    check_cancelled(&options.cancel)?;

    let plist = resolved_app.join("Contents").join("Info.plist");
    let plist_str = plist.to_string_lossy().into_owned();
    for (key, expected) in
        [("CFBundleIdentifier", LUME_PINS.bundle_identifier), ("CFBundleVersion", LUME_PINS.bundle_version)]
    {
        let args = vec![
            "-extract".to_owned(),
            key.to_owned(),
            "raw".to_owned(),
            "-o".to_owned(),
            "-".to_owned(),
            plist_str.clone(),
        ];
        let (code, stdout) = options.deps.run_tool("/usr/bin/plutil", &args).await?;
        if code != Some(0) || stdout.trim() != expected {
            return Err(BotComputerError::new(
                BotComputerErrorCode::LumeFailed,
                "The computer helper has an unexpected bundle identity.",
            ));
        }
    }

    let verify_args = vec![
        "--verify".to_owned(),
        "--strict".to_owned(),
        "--deep".to_owned(),
        "--verbose=2".to_owned(),
        format!("-R={}", lume_signing_requirement()),
        resolved_app.to_string_lossy().into_owned(),
    ];
    let (code, _) = options.deps.run_tool("/usr/bin/codesign", &verify_args).await?;
    if code != Some(0) {
        return Err(BotComputerError::new(
            BotComputerErrorCode::LumeFailed,
            "The computer helper failed its pinned signing requirement.",
        ));
    }
    check_cancelled(&options.cancel)?;

    let cmd = resolved_binary.to_string_lossy().into_owned();
    Ok(LumeInstallation {
        app_path: resolved_app,
        binary_path: resolved_binary,
        invocation: LumeInvocation { command: cmd, prefix_args: Vec::new() },
    })
}
