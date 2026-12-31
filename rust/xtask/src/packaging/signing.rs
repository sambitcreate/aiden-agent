//! macOS release preflight, codesign orchestration, and notarization/stapling verification.
//!
//! Mirrors `scripts/check-macos-release.mjs` and `scripts/sign-macos.mjs` with fixed absolute
//! paths and direct argv arrays (never a shell). Secrets stay in caller-supplied env maps and
//! are never logged or written into bundle artifacts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use regex::Regex;

use super::helpers::{MACOS_BROWSER_ENGINE_APP, MACOS_MINIMAL_HELPERS, MACOS_SIGNED_HELPER_APPS, PTY_HELPER};
use super::{AIDEN_SIGNING_TEAM_ID, CommandRunner, sha256_file_hex};

/// Pinned `cua-driver` binary SHA-256 (`scripts/computer-use-signing-pins.mjs:22`).
pub const CUA_DRIVER_BINARY_SHA256: &str = "000aa657665192698111adec176cd84f22cc46c29cf0feedab797609cd4756bf";
/// Pinned `cua-driver` upstream signing identifier (`scripts/computer-use-signing-pins.mjs:23`).
pub const CUA_DRIVER_SIGNING_IDENTIFIER: &str = "cua-driver";
/// Pinned `cua-driver` upstream Apple Team ID (`scripts/computer-use-signing-pins.mjs:24`).
pub const CUA_DRIVER_SIGNING_TEAM_ID: &str = "YCK386LBJ7";
/// First-party Computer Use broker inside `CuaDriver.app` (`scripts/computer-use-signing-pins.mjs:6`).
pub const CUA_DRIVER_HELPER_EXECUTABLE: &str = "aiden-cua-broker";

/// Pinned Linux arm64 `cua-driver` for Bot computers, its SHA-256 (`scripts/computer-use-signing-pins.mjs`).
pub const CUA_DRIVER_LINUX_ARM64_SHA256: &str = "e4efa6c995d5d040758e21df2e2e11d6c2cd3cf8fea2c30aa96d3e83503df243";
/// Its exact size in bytes.
pub const CUA_DRIVER_LINUX_ARM64_BYTES: u64 = 34_385_040;
/// Where the app looks for it, under `Contents/Resources` (`main/services/computer-use/binary.ts:306-310`).
pub const LINUX_GUEST_DRIVER: &str = "bot-computers/cua-driver-linux-arm64/cua-driver";

/// Pinned `lume.app` bundle identifier (`scripts/bot-computers-lume-pins.mjs:22`).
pub const LUME_BUNDLE_IDENTIFIER: &str = "com.trycua.lume";
/// Pinned `lume` binary SHA-256 (`scripts/bot-computers-lume-pins.mjs:25`).
pub const LUME_BINARY_SHA256: &str = "0a51a37a11b94f82f431f259cf4437f2b2fac52881b16c44de94e081c8e98955";
/// Pinned `lume` binary exact size in bytes (`scripts/bot-computers-lume-pins.mjs:26`).
pub const LUME_BINARY_BYTES: u64 = 21_890_832;
/// Pinned `lume.app` upstream Apple Team ID (`scripts/bot-computers-lume-pins.mjs:27`).
pub const LUME_SIGNING_TEAM_ID: &str = "YCK386LBJ7";
/// Required entitlements preserved on upstream `lume.app` (`scripts/bot-computers-lume-pins.mjs:78-81`).
pub const LUME_ENTITLEMENTS: [&str; 2] = ["com.apple.security.virtualization", "com.apple.vm.networking"];

/// Reviewed vendor hash, size, and signature pins checked before and after macOS signing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VendorPins {
    /// Expected SHA-256 hex digest of `CuaDriver.app/Contents/MacOS/cua-driver`.
    pub cua_driver_sha256: String,
    /// Expected `codesign` identifier of `cua-driver`.
    pub cua_driver_identifier: String,
    /// Expected Apple Team ID of `cua-driver`.
    pub cua_driver_team_id: String,
    /// Expected SHA-256 hex digest of the Linux `cua-driver` a Bot computer gets.
    pub linux_guest_driver_sha256: String,
    /// Expected exact byte size of that file.
    pub linux_guest_driver_bytes: u64,
    /// Expected SHA-256 hex digest of `lume.app/Contents/MacOS/lume`.
    pub lume_binary_sha256: String,
    /// Expected exact byte size of `lume.app/Contents/MacOS/lume`.
    pub lume_binary_bytes: u64,
    /// Expected bundle identifier of `lume.app`.
    pub lume_bundle_id: String,
    /// Expected Apple Team ID of `lume.app`.
    pub lume_team_id: String,
}

impl VendorPins {
    /// Production vendor pins matching `scripts/computer-use-signing-pins.mjs` and
    /// `scripts/bot-computers-lume-pins.mjs`.
    pub fn production() -> Self {
        Self {
            cua_driver_sha256: CUA_DRIVER_BINARY_SHA256.to_owned(),
            cua_driver_identifier: CUA_DRIVER_SIGNING_IDENTIFIER.to_owned(),
            cua_driver_team_id: CUA_DRIVER_SIGNING_TEAM_ID.to_owned(),
            linux_guest_driver_sha256: CUA_DRIVER_LINUX_ARM64_SHA256.to_owned(),
            linux_guest_driver_bytes: CUA_DRIVER_LINUX_ARM64_BYTES,
            lume_binary_sha256: LUME_BINARY_SHA256.to_owned(),
            lume_binary_bytes: LUME_BINARY_BYTES,
            lume_bundle_id: LUME_BUNDLE_IDENTIFIER.to_owned(),
            lume_team_id: LUME_SIGNING_TEAM_ID.to_owned(),
        }
    }
}

/// Format an Apple codesign designated requirement (`scripts/computer-use-signing-pins.mjs:102-105`).
pub fn apple_requirement(identifier: &str, team_id: &str) -> String {
    format!("anchor apple generic and identifier \"{identifier}\" and certificate leaf[subject.OU] = \"{team_id}\"")
}

/// Validate that a caller-supplied `--sign-identity` string selects a genuine Developer ID
/// Application certificate for `team_id` (rejecting ad-hoc `-`, Apple Development, empty, etc.).
pub fn assert_developer_id_signing_identity(identity: &str, team_id: &str) -> Result<(), String> {
    let trimmed = identity.trim();
    if trimmed.is_empty() || trimmed == "-" {
        return Err(
            "Distribution signing requires a Developer ID Application identity (ad-hoc/empty refused).".to_owned()
        );
    }
    for forbidden in ["Apple Development", "Mac Developer", "Apple Distribution", "3rd Party Mac Developer"] {
        if trimmed.contains(forbidden) {
            return Err(format!("Non-Developer-ID signing identity refused: {trimmed}"));
        }
    }
    let team_suffix = format!("({team_id})");
    if !trimmed.starts_with("Developer ID Application:") || !trimmed.contains(&team_suffix) {
        return Err(format!(
            "Signing identity must be 'Developer ID Application: ... ({team_id})', received: {trimmed}"
        ));
    }
    Ok(())
}

const SECURITY_BIN: &str = "/usr/bin/security";
const CODESIGN_BIN: &str = "/usr/bin/codesign";
const XCRUN_BIN: &str = "/usr/bin/xcrun";
const SPCTL_BIN: &str = "/usr/sbin/spctl";

/// Supported Apple notarization credential strategies (`scripts/check-macos-release.mjs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotarizationStrategy {
    /// `APPLE_API_KEY`, `APPLE_API_KEY_ID`, `APPLE_API_ISSUER`.
    ApiKey,
    /// `APPLE_ID`, `APPLE_APP_SPECIFIC_PASSWORD`, `APPLE_TEAM_ID`.
    AppleId,
    /// `APPLE_KEYCHAIN_PROFILE` (+ optional `APPLE_KEYCHAIN`).
    KeychainProfile,
}

impl NotarizationStrategy {
    /// Human-readable strategy name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ApiKey => "api-key",
            Self::AppleId => "apple-id",
            Self::KeychainProfile => "keychain-profile",
        }
    }
}

/// Result of [`check_macos_release_preflight`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacReleasePreflight {
    /// Validated notarization strategy.
    pub credentials: NotarizationStrategy,
    /// `"imported"` when `CSC_LINK` is provided, else `"keychain"`.
    pub signing_source: &'static str,
}

fn env_present(env: &BTreeMap<String, String>, key: &str) -> bool {
    env.get(key).is_some_and(|v| !v.trim().is_empty())
}

fn require_fields(env: &BTreeMap<String, String>, fields: &[&str], label: &str) -> Result<(), String> {
    let missing: Vec<&str> = fields.iter().copied().filter(|f| !env_present(env, f)).collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!("{label} notarization credentials are incomplete: {}", missing.join(", ")))
    }
}

/// Validate notarization credentials from `env`, requiring **exactly one** complete strategy
/// (`scripts/check-macos-release.mjs:23-63`).
pub fn validate_notarization_credentials(env: &BTreeMap<String, String>) -> Result<NotarizationStrategy, String> {
    let mut strategies = Vec::new();
    if env_present(env, "APPLE_ID") || env_present(env, "APPLE_APP_SPECIFIC_PASSWORD") {
        require_fields(env, &["APPLE_ID", "APPLE_APP_SPECIFIC_PASSWORD", "APPLE_TEAM_ID"], "Apple ID")?;
        if env.get("APPLE_TEAM_ID").map(String::as_str) != Some(AIDEN_SIGNING_TEAM_ID) {
            return Err("APPLE_TEAM_ID does not match Aiden's pinned signing team.".to_owned());
        }
        strategies.push(NotarizationStrategy::AppleId);
    }
    if env_present(env, "APPLE_API_KEY") || env_present(env, "APPLE_API_KEY_ID") || env_present(env, "APPLE_API_ISSUER")
    {
        require_fields(env, &["APPLE_API_KEY", "APPLE_API_KEY_ID", "APPLE_API_ISSUER"], "App Store Connect API key")?;
        strategies.push(NotarizationStrategy::ApiKey);
    }
    if env_present(env, "APPLE_KEYCHAIN_PROFILE") || env_present(env, "APPLE_KEYCHAIN") {
        require_fields(env, &["APPLE_KEYCHAIN_PROFILE"], "Keychain profile")?;
        strategies.push(NotarizationStrategy::KeychainProfile);
    }
    match strategies.as_slice() {
        [] => {
            Err("Distribution requires Apple notarization credentials (API key, Apple ID, or Keychain profile)."
                .to_owned())
        }
        [only] => Ok(*only),
        many => {
            let names: Vec<&str> = many.iter().map(|s| s.as_str()).collect();
            Err(format!("Configure exactly one notarization credential strategy, found {}.", names.join(", ")))
        }
    }
}

/// Assert that `/usr/bin/security find-identity -v -p codesigning` output contains a valid
/// Developer ID Application identity for Aiden's pinned team (`scripts/check-macos-release.mjs:65-76`).
pub fn assert_developer_id_identity(identity_output: &str, team_id: &str) -> Result<(), String> {
    let pattern = format!(
        r#"(?m)^\s*\d+\)\s+[0-9A-Fa-f]{{40}}\s+"Developer ID Application:[^"\n]+\({}\)"\s*$"#,
        regex::escape(team_id)
    );
    let re = Regex::new(&pattern).map_err(|e| format!("invalid team id regex: {e}"))?;
    if re.is_match(identity_output) {
        Ok(())
    } else {
        Err(format!("No valid Developer ID Application identity for Aiden team {team_id} is available."))
    }
}

/// Run the macOS distribution preflight checks (`scripts/check-macos-release.mjs:78-104`).
pub fn check_macos_release_preflight(
    platform: &str,
    env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
) -> Result<MacReleasePreflight, String> {
    if platform != "macos" && platform != "darwin" {
        return Err("Aiden macOS distributions must be built and notarized on macOS.".to_owned());
    }
    let credentials = validate_notarization_credentials(env)?;
    if let Some(csc_name) = env.get("CSC_NAME").map(|v| v.trim()).filter(|v| !v.is_empty()) {
        for forbidden in ["Apple Development", "Mac Developer", "Apple Distribution", "3rd Party Mac Developer"] {
            if csc_name.contains(forbidden) {
                return Err("CSC_NAME selects a non-Developer-ID signing identity.".to_owned());
            }
        }
    }
    if !env_present(env, "CSC_LINK") {
        let args = vec!["find-identity".to_owned(), "-v".to_owned(), "-p".to_owned(), "codesigning".to_owned()];
        let out = runner.run(Path::new(SECURITY_BIN), &args, &[])?;
        if out.code != Some(0) {
            return Err("security find-identity failed.".to_owned());
        }
        let combined = format!("{}\n{}", out.stdout, out.stderr);
        assert_developer_id_identity(&combined, AIDEN_SIGNING_TEAM_ID)?;
    }
    Ok(MacReleasePreflight {
        credentials,
        signing_source: if env_present(env, "CSC_LINK") { "imported" } else { "keychain" },
    })
}

fn run_checked(runner: &dyn CommandRunner, bin: &str, args: &[String], label: &str) -> Result<(), String> {
    let out = runner.run(Path::new(bin), args, &[])?;
    if out.code == Some(0) { Ok(()) } else { Err(format!("{label} failed (exit {:?})", out.code)) }
}

/// Verify pinned upstream vendor artifacts (both `cua-driver` binaries + `lume.app` bundle) for regular
/// non-symlink files, exact SHA-256/byte size, upstream Apple Team ID designated requirements,
/// and Lume's virtualization/vm.networking entitlements (`scripts/sign-macos.mjs:57-111`).
/// Without `all_required` a vendor app that is not in the bundle is passed over: `package macos`
/// leaves one out only when asked to.
pub fn verify_pinned_vendors(
    app_bundle: &Path,
    pins: &VendorPins,
    all_required: bool,
    runner: &dyn CommandRunner,
) -> Result<(), String> {
    let helpers = app_bundle.join("Contents").join("Helpers");
    let is_there = |name: &str| all_required || std::fs::symlink_metadata(helpers.join(name)).is_ok();
    if is_there("CuaDriver.app") {
        verify_pinned_cua_driver(&helpers, pins, runner)?;
    }
    let guest = app_bundle.join("Contents/Resources").join(LINUX_GUEST_DRIVER);
    if all_required || std::fs::symlink_metadata(&guest).is_ok() {
        verify_pinned_guest_driver(&guest, pins)?;
    }
    if is_there("lume.app") { verify_pinned_lume(&helpers, pins, runner) } else { Ok(()) }
}

fn verify_pinned_cua_driver(helpers: &Path, pins: &VendorPins, runner: &dyn CommandRunner) -> Result<(), String> {
    let cua_driver = helpers.join("CuaDriver.app").join("Contents").join("MacOS").join("cua-driver");
    let cua_meta = std::fs::symlink_metadata(&cua_driver)
        .map_err(|_| format!("missing pinned cua-driver: {}", cua_driver.display()))?;
    if !cua_meta.file_type().is_file() || cua_meta.file_type().is_symlink() {
        return Err(format!("packaged cua-driver is not a regular non-symlink file: {}", cua_driver.display()));
    }
    let actual_cua_sha = sha256_file_hex(&cua_driver)?;
    if actual_cua_sha != pins.cua_driver_sha256 {
        return Err(format!(
            "pinned cua-driver SHA-256 mismatch: expected {}, got {actual_cua_sha}",
            pins.cua_driver_sha256
        ));
    }
    let cua_req = apple_requirement(&pins.cua_driver_identifier, &pins.cua_driver_team_id);
    let cua_args = vec![
        "--verify".to_owned(),
        "--strict".to_owned(),
        "--verbose=2".to_owned(),
        format!("-R={cua_req}"),
        cua_driver.to_string_lossy().into_owned(),
    ];
    run_checked(runner, CODESIGN_BIN, &cua_args, "verify pinned cua-driver")
}

fn verify_pinned_guest_driver(guest: &Path, pins: &VendorPins) -> Result<(), String> {
    // Linux code, so it has no Apple signature: size and SHA-256 are the whole check.
    let guest_meta = std::fs::symlink_metadata(guest)
        .map_err(|_| format!("missing pinned Linux guest cua-driver: {}", guest.display()))?;
    if !guest_meta.file_type().is_file() {
        return Err(format!("packaged Linux guest cua-driver is not a regular file: {}", guest.display()));
    }
    let guest_sha = sha256_file_hex(guest)?;
    if guest_meta.len() != pins.linux_guest_driver_bytes || guest_sha != pins.linux_guest_driver_sha256 {
        return Err(format!(
            "pinned Linux guest cua-driver mismatch: expected {} bytes / {}, got {} bytes / {guest_sha}",
            pins.linux_guest_driver_bytes,
            pins.linux_guest_driver_sha256,
            guest_meta.len()
        ));
    }
    Ok(())
}

fn verify_pinned_lume(helpers: &Path, pins: &VendorPins, runner: &dyn CommandRunner) -> Result<(), String> {
    let lume_app = helpers.join("lume.app");
    let lume_app_meta =
        std::fs::symlink_metadata(&lume_app).map_err(|_| format!("missing pinned lume.app: {}", lume_app.display()))?;
    if !lume_app_meta.file_type().is_dir() || lume_app_meta.file_type().is_symlink() {
        return Err(format!("packaged lume.app is not a regular non-symlink bundle: {}", lume_app.display()));
    }
    let lume_bin = lume_app.join("Contents").join("MacOS").join("lume");
    let lume_meta = std::fs::symlink_metadata(&lume_bin)
        .map_err(|_| format!("missing pinned lume binary: {}", lume_bin.display()))?;
    if !lume_meta.file_type().is_file() || lume_meta.file_type().is_symlink() {
        return Err(format!("packaged lume binary is not a regular non-symlink file: {}", lume_bin.display()));
    }
    let actual_lume_sha = sha256_file_hex(&lume_bin)?;
    if lume_meta.len() != pins.lume_binary_bytes || actual_lume_sha != pins.lume_binary_sha256 {
        return Err(format!(
            "pinned lume binary mismatch: expected {} bytes / {}, got {} bytes / {actual_lume_sha}",
            pins.lume_binary_bytes,
            pins.lume_binary_sha256,
            lume_meta.len()
        ));
    }
    let lume_req = apple_requirement(&pins.lume_bundle_id, &pins.lume_team_id);
    let lume_args = vec![
        "--verify".to_owned(),
        "--deep".to_owned(),
        "--strict".to_owned(),
        "--verbose=2".to_owned(),
        format!("-R={lume_req}"),
        lume_app.to_string_lossy().into_owned(),
    ];
    run_checked(runner, CODESIGN_BIN, &lume_args, "verify pinned lume.app")?;

    let ent_args =
        vec!["-d".to_owned(), "--entitlements".to_owned(), ":-".to_owned(), lume_app.to_string_lossy().into_owned()];
    let ent_out = runner.run(Path::new(CODESIGN_BIN), &ent_args, &[])?;
    if ent_out.code != Some(0) {
        return Err(format!("inspect pinned lume.app entitlements failed (exit {:?})", ent_out.code));
    }
    let ent_combined = format!("{}\n{}", ent_out.stdout, ent_out.stderr);
    for required_ent in LUME_ENTITLEMENTS {
        if !ent_combined.contains(required_ent) {
            return Err(format!("pinned lume.app is missing required entitlement: {required_ent}"));
        }
    }
    Ok(())
}

/// Sign `app_bundle` inside-out with hardened runtime, timestamp, and pinned entitlements using
/// production vendor pins (`scripts/sign-macos.mjs`).
pub fn sign_macos_bundle(
    repo_root: &Path,
    app_bundle: &Path,
    identity: &str,
    runner: &dyn CommandRunner,
) -> Result<(), String> {
    sign_macos_bundle_with_pins(repo_root, app_bundle, identity, true, &VendorPins::production(), runner)
}

/// Sign `Aiden Browser Engine.app` strictly inside-out so no nested CEF helper `.app`,
/// framework binary, or shared library remains ad-hoc or without hardened runtime (`D10-1b-R2`).
fn sign_browser_engine_bundle<F>(
    browser_app: &Path,
    inherit_entitlements: &Path,
    sign_one: &F,
) -> Result<Vec<PathBuf>, String>
where
    F: Fn(&Path, Option<&Path>) -> Result<(), String>,
{
    let mut verified_targets = Vec::new();
    let frameworks_dir = browser_app.join("Contents").join("Frameworks");

    if frameworks_dir.is_dir() {
        // 2a. Inside `Chromium Embedded Framework.framework`: sign nested `.dylib`/`.so` and
        // nested `.app`/`.xpc` deepest-first, then the framework bundle itself.
        let cef_fw = frameworks_dir.join("Chromium Embedded Framework.framework");
        if cef_fw.is_dir() {
            let mut nested_libs = Vec::new();
            let mut nested_bundles = Vec::new();
            for entry in walkdir::WalkDir::new(&cef_fw).follow_links(false).sort_by_file_name().into_iter().flatten() {
                let p = entry.path();
                if p == cef_fw {
                    continue;
                }
                let Some(name) = entry.file_name().to_str() else { continue };
                if entry.file_type().is_file() && (name.ends_with(".dylib") || name.ends_with(".so")) {
                    nested_libs.push(p.to_path_buf());
                } else if entry.file_type().is_dir() && (name.ends_with(".app") || name.ends_with(".xpc")) {
                    nested_bundles.push(p.to_path_buf());
                }
            }
            // Deepest first for nested bundles, deterministic path order for libraries.
            nested_bundles.sort_by(|a, b| b.components().count().cmp(&a.components().count()).then_with(|| a.cmp(b)));
            for lib in nested_libs {
                sign_one(&lib, None)?;
            }
            for bundle in &nested_bundles {
                sign_one(bundle, Some(inherit_entitlements))?;
            }
            sign_one(&cef_fw, None)?;
            verified_targets.push(cef_fw);
        }

        // 2b. Sign all nested helper `.app` bundles (e.g. `aiden-browser-engine Helper*.app`)
        // and any other `.framework`/`.dylib` directly under `Contents/Frameworks/`.
        let mut child_entries: Vec<std::path::PathBuf> = std::fs::read_dir(&frameworks_dir)
            .map_err(|e| format!("read_dir {}: {e}", frameworks_dir.display()))?
            .filter_map(|e| e.ok().map(|d| d.path()))
            .collect();
        child_entries.sort();

        for path in child_entries {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
            if name == "Chromium Embedded Framework.framework" {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.file_type().is_dir() && name.ends_with(".app") {
                sign_one(&path, Some(inherit_entitlements))?;
                verified_targets.push(path);
            } else if meta.file_type().is_dir() && name.ends_with(".framework") {
                sign_one(&path, None)?;
                verified_targets.push(path);
            } else if meta.file_type().is_file() && (name.ends_with(".dylib") || name.ends_with(".so")) {
                sign_one(&path, None)?;
            }
        }
    }

    // 2c. Finally sign the outer `Aiden Browser Engine.app` bundle itself.
    sign_one(browser_app, Some(inherit_entitlements))?;
    verified_targets.push(browser_app.to_path_buf());
    Ok(verified_targets)
}

/// Configurable variant of [`sign_macos_bundle`] allowing tests to supply synthetic vendor pins
/// while enforcing exact signing targets, entitlements, and before/after vendor pin checks.
pub fn sign_macos_bundle_with_pins(
    repo_root: &Path,
    app_bundle: &Path,
    identity: &str,
    require_developer_id: bool,
    pins: &VendorPins,
    runner: &dyn CommandRunner,
) -> Result<(), String> {
    if require_developer_id {
        assert_developer_id_signing_identity(identity, AIDEN_SIGNING_TEAM_ID)?;
    } else if identity.trim().is_empty() {
        return Err("macOS signing identity must not be empty.".to_owned());
    }
    let main_entitlements = repo_root.join("resources").join("entitlements.mac.plist");
    let inherit_entitlements = repo_root.join("resources").join("entitlements.mac.inherit.plist");
    let minimal_entitlements = repo_root.join("resources").join("entitlements.computer-use.plist");
    for plist in [&main_entitlements, &inherit_entitlements, &minimal_entitlements] {
        if !plist.is_file() {
            return Err(format!("missing entitlements plist: {}", plist.display()));
        }
    }

    // 1. Verify pinned third-party hashes/requirements/entitlements before touching anything.
    verify_pinned_vendors(app_bundle, pins, require_developer_id, runner)?;

    // An ad-hoc signature carries no time, so Apple's time server is not asked for one.
    let timestamp = if identity.trim() == "-" { "--timestamp=none" } else { "--timestamp" };
    let sign_as = |target: &Path, entitlements: Option<&Path>, identifier: Option<&str>| -> Result<(), String> {
        let mut args = vec!["--force".to_owned(), "--options".to_owned(), "runtime".to_owned(), timestamp.to_owned()];
        if let Some(plist) = entitlements {
            args.extend(["--entitlements".to_owned(), plist.to_string_lossy().into_owned()]);
        }
        if let Some(identifier) = identifier {
            args.extend(["--identifier".to_owned(), identifier.to_owned()]);
        }
        args.extend(["--sign".to_owned(), identity.to_owned(), target.to_string_lossy().into_owned()]);
        run_checked(runner, CODESIGN_BIN, &args, &format!("codesign {}", target.display()))
    };
    let sign_one = |target: &Path, entitlements: Option<&Path>| sign_as(target, entitlements, None);

    // 2. Sign CEF browser sidecar strictly inside-out when bundled (nested CEF dylibs,
    // Chromium Embedded Framework.framework, all Helper*.app bundles, then outer app).
    let browser_app = app_bundle.join("Contents").join("Frameworks").join(MACOS_BROWSER_ENGINE_APP);
    let browser_verify_targets = if browser_app.is_dir() {
        sign_browser_engine_bundle(&browser_app, &inherit_entitlements, &sign_one)?
    } else {
        Vec::new()
    };

    // 3. Sign bundled native speech `.dylib` files under Contents/Resources/.
    let resources_dir = app_bundle.join("Contents").join("Resources");
    if resources_dir.is_dir() {
        let mut dylibs = Vec::new();
        for entry in walkdir::WalkDir::new(&resources_dir).follow_links(false).sort_by_file_name().into_iter().flatten()
        {
            if entry.file_type().is_file() && entry.file_name().to_str().is_some_and(|n| n.ends_with(".dylib")) {
                dylibs.push(entry.into_path());
            }
        }
        for dylib in dylibs {
            sign_one(&dylib, None)?;
        }
    }

    // 4. Sign minimal-entitlement helper CLI binaries (Helpers/ + MacOS/aiden-imcp-launcher).
    let helpers_dir = app_bundle.join("Contents").join("Helpers");
    for name in MACOS_MINIMAL_HELPERS {
        let helper = helpers_dir.join(name);
        if helper.is_file() {
            // The app checks this one's name before it starts it.
            sign_as(&helper, Some(&minimal_entitlements), (name == PTY_HELPER).then_some(PTY_HELPER))?;
        }
    }
    if require_developer_id {
        let helper = helpers_dir.join(PTY_HELPER).to_string_lossy().into_owned();
        let requirement = format!("-R={}", apple_requirement(PTY_HELPER, AIDEN_SIGNING_TEAM_ID));
        let args = ["--verify".to_owned(), "--strict".to_owned(), requirement, helper];
        run_checked(runner, CODESIGN_BIN, &args, "codesign --verify the terminal helper")?;
    }
    let sibling_imcp = app_bundle.join("Contents").join("MacOS").join("aiden-imcp-launcher");
    if sibling_imcp.is_file() {
        sign_one(&sibling_imcp, Some(&minimal_entitlements))?;
    }

    // 5. Sign first-party `CuaDriver.app` broker + bundle with Developer ID + minimal entitlements,
    // NEVER re-signing the pinned upstream `cua-driver` binary (`scripts/sign-macos.mjs:134-152`).
    let cua_app = helpers_dir.join("CuaDriver.app");
    let cua_broker = cua_app.join("Contents").join("MacOS").join(CUA_DRIVER_HELPER_EXECUTABLE);
    let has_cua_app = require_developer_id || cua_app.is_dir();
    if has_cua_app {
        if !cua_broker.is_file() {
            return Err(format!("missing Computer Use broker inside CuaDriver.app: {}", cua_broker.display()));
        }
        sign_one(&cua_broker, Some(&minimal_entitlements))?;
        sign_one(&cua_app, Some(&minimal_entitlements))?;
    }

    // 6. Sign first-party Swift helper .app bundles with INHERITED entitlements (`sign-macos.mjs:139-155`).
    for bundle_name in MACOS_SIGNED_HELPER_APPS {
        let helper_app = helpers_dir.join(bundle_name);
        if helper_app.is_dir() {
            sign_one(&helper_app, Some(&inherit_entitlements))?;
        }
    }

    // 7. Sign main Aiden Agent.app bundle with main entitlements (lume.app is never re-signed).
    sign_one(app_bundle, Some(&main_entitlements))?;

    // 8. Re-verify pinned vendor bundles (untouched) and verify browser sidecar nested bundles,
    // CuaDriver broker/bundle, and main bundle.
    verify_pinned_vendors(app_bundle, pins, require_developer_id, runner)?;
    let cua_targets = [cua_broker.as_path(), cua_app.as_path()].into_iter().filter(|_| has_cua_app);
    for target in browser_verify_targets.iter().map(PathBuf::as_path).chain(cua_targets).chain([app_bundle]) {
        let verify_args = vec![
            "--verify".to_owned(),
            "--deep".to_owned(),
            "--strict".to_owned(),
            "--verbose=2".to_owned(),
            target.to_string_lossy().into_owned(),
        ];
        run_checked(runner, CODESIGN_BIN, &verify_args, &format!("codesign --verify {}", target.display()))?;
    }
    Ok(())
}

/// Submit `submit_artifact` (`.zip` or `.dmg`) to Apple notarization via `xcrun notarytool submit --wait`,
/// staple `staple_target` (`.app` or `.dmg`), validate the staple, and run `spctl --assess` on `app_bundle`.
pub fn notarize_and_staple_macos(
    submit_artifact: &Path,
    staple_target: &Path,
    app_bundle: &Path,
    env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
) -> Result<(), String> {
    let strategy = validate_notarization_credentials(env)?;
    let mut submit_args = vec![
        "notarytool".to_owned(),
        "submit".to_owned(),
        submit_artifact.to_string_lossy().into_owned(),
        "--wait".to_owned(),
    ];
    match strategy {
        NotarizationStrategy::ApiKey => {
            let key = env.get("APPLE_API_KEY").cloned().unwrap_or_default();
            let key_id = env.get("APPLE_API_KEY_ID").cloned().unwrap_or_default();
            let issuer = env.get("APPLE_API_ISSUER").cloned().unwrap_or_default();
            submit_args.extend(["--key".to_owned(), key, "--key-id".to_owned(), key_id, "--issuer".to_owned(), issuer]);
        }
        NotarizationStrategy::AppleId => {
            let apple_id = env.get("APPLE_ID").cloned().unwrap_or_default();
            let password = env.get("APPLE_APP_SPECIFIC_PASSWORD").cloned().unwrap_or_default();
            let team_id = env.get("APPLE_TEAM_ID").cloned().unwrap_or_default();
            submit_args.extend([
                "--apple-id".to_owned(),
                apple_id,
                "--password".to_owned(),
                password,
                "--team-id".to_owned(),
                team_id,
            ]);
        }
        NotarizationStrategy::KeychainProfile => {
            let profile = env.get("APPLE_KEYCHAIN_PROFILE").cloned().unwrap_or_default();
            submit_args.extend(["--keychain-profile".to_owned(), profile]);
            if let Some(keychain) = env.get("APPLE_KEYCHAIN").filter(|v| !v.trim().is_empty()) {
                submit_args.extend(["--keychain".to_owned(), keychain.clone()]);
            }
        }
    }
    run_checked(runner, XCRUN_BIN, &submit_args, "xcrun notarytool submit")?;

    let staple_args = vec!["stapler".to_owned(), "staple".to_owned(), staple_target.to_string_lossy().into_owned()];
    run_checked(runner, XCRUN_BIN, &staple_args, "xcrun stapler staple")?;

    let validate_args = vec!["stapler".to_owned(), "validate".to_owned(), staple_target.to_string_lossy().into_owned()];
    run_checked(runner, XCRUN_BIN, &validate_args, "xcrun stapler validate")?;

    let spctl_args = vec![
        "--assess".to_owned(),
        "--type".to_owned(),
        "execute".to_owned(),
        "--verbose=4".to_owned(),
        app_bundle.to_string_lossy().into_owned(),
    ];
    run_checked(runner, SPCTL_BIN, &spctl_args, "spctl --assess")
}
