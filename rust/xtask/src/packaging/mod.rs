//! Signed packaging, helper bundling, and update-feed tooling for `aiden-desktop` (macOS + Linux).
//!
//! All external commands (codesign, notarytool, stapler, spctl, ditto, hdiutil, dpkg-deb, rpmbuild,
//! caller-supplied appimagetool) run through [`CommandRunner`] with fixed absolute paths and direct
//! argv arrays (never a shell). Packaging never performs network downloads and never bundles
//! secrets or PostHog keys unless an explicit distribution build path supplies them.

pub mod audit;
pub mod helpers;
pub mod links;
pub mod linux;
pub mod macos;
pub mod signing;

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256, Sha512};
use walkdir::WalkDir;

/// Product display name.
pub const AIDEN_APP_NAME: &str = "Aiden Agent";
/// Name of a trial copy (`package macos --trial`): it runs beside the installed app, on a profile of
/// its own (`aiden-desktop`'s `launch::trial`).
pub const AIDEN_TRIAL_APP_NAME: &str = "Aiden Agent Trial";
/// macOS bundle identifier of a trial copy, so that macOS keeps its permissions and banners apart
/// from the installed app's.
pub const AIDEN_TRIAL_BUNDLE_ID: &str = "com.sambitcreate.aiden-agent.trial";
/// File in `Contents/Resources` that makes a copy of the app a trial copy
/// (`aiden-desktop`'s `launch::trial::TRIAL_MARKER`).
pub const TRIAL_MARKER_FILE: &str = "trial-copy";
/// macOS bundle identifier and Linux desktop entry stem (`package.json` `build.appId`).
pub const AIDEN_BUNDLE_ID: &str = "com.sambitcreate.aiden-agent";
/// Linux DEB/RPM package name (`aiden-updater::linux_package::LINUX_PACKAGE_NAME`).
pub const AIDEN_PACKAGE_NAME: &str = "aiden-agent";
/// Pinned Apple Developer ID team identifier (`scripts/computer-use-signing-pins.mjs`).
pub const AIDEN_SIGNING_TEAM_ID: &str = "5WP229CBB8";
/// Fixed GitHub Releases update feed URL (`scripts/run-macos-distribution.mjs`).
pub const AIDEN_UPDATE_FEED_URL: &str = "https://github.com/sambitcreate/aiden-agent/releases/latest/download";

/// Result of one external packaging command.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandOutput {
    /// Exit status code (`None` on signal or spawn error).
    pub code: Option<i32>,
    /// Captured stdout.
    pub stdout: String,
    /// Captured stderr.
    pub stderr: String,
}

/// Command runner abstraction so packaging tests never invoke real signing/notarization/packaging tools.
pub trait CommandRunner {
    /// Execute `program` directly with `args` and extra `env` pairs (never via a shell).
    fn run(&self, program: &Path, args: &[String], env: &[(String, String)]) -> Result<CommandOutput, String>;
}

/// Real OS process runner (`LC_ALL=C`, fixed program path, direct argv).
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemCommandRunner;

impl CommandRunner for SystemCommandRunner {
    fn run(&self, program: &Path, args: &[String], env: &[(String, String)]) -> Result<CommandOutput, String> {
        let mut cmd = Command::new(program);
        cmd.args(args).env("LC_ALL", "C");
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.output().map_err(|e| format!("{}: {e}", program.display()))?;
        Ok(CommandOutput {
            code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }
}

/// Standard RFC 4648 base64 encoder (used for SHA-512 feed digests without adding a crate dep).
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Validate a stable `major.minor.patch` release version (`prepare-linux-update-feed.mjs`).
pub fn is_stable_release_version(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()) && !(part.len() > 1 && part.starts_with('0'))
        })
}

/// Contents of the embedded `app-update.yml` written into release bundles when auto-updates are enabled.
pub fn app_update_yml_contents() -> String {
    format!("provider: generic\nurl: {AIDEN_UPDATE_FEED_URL}\nupdaterCacheDirName: aiden-agent-updater\n")
}

/// Compute lowercase hex SHA-256 of a regular non-symlink file.
pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.file_type().is_file() || meta.file_type().is_symlink() {
        return Err(format!("{} is not a regular non-symlink file", path.display()));
    }
    let mut file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| format!("{}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Compute base64 SHA-512 and exact byte size of a non-empty regular non-symlink file.
pub fn sha512_base64_and_size(path: &Path) -> Result<(String, u64), String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.file_type().is_file() || meta.file_type().is_symlink() || meta.len() == 0 {
        return Err(format!("{} must be a non-empty regular non-symlink file", path.display()));
    }
    let mut file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut hasher = Sha512::new();
    let mut buf = vec![0u8; 1024 * 1024];
    let mut size = 0u64;
    loop {
        let n = file.read(&mut buf).map_err(|e| format!("{}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        size = size.saturating_add(n as u64);
    }
    Ok((base64_encode(&hasher.finalize()), size))
}

/// Write a deterministic sorted `SHA256SUMS` file in `output_dir` for `asset_names`.
pub fn write_sha256sums(output_dir: &Path, asset_names: &[String]) -> Result<PathBuf, String> {
    let mut sorted: Vec<&String> = asset_names.iter().collect();
    sorted.sort();
    sorted.dedup();
    let mut body = String::new();
    for name in sorted {
        let asset = output_dir.join(name);
        let hex = sha256_file_hex(&asset)?;
        body.push_str(&format!("{hex}  {name}\n"));
    }
    let path = output_dir.join("SHA256SUMS");
    std::fs::write(&path, body).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(path)
}

/// Copy a regular file with explicit Unix mode (0644 or 0755), refusing symlinks.
pub fn copy_regular_file(src: &Path, dst: &Path, mode: u32) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(src).map_err(|e| format!("{}: {e}", src.display()))?;
    if !meta.file_type().is_file() || meta.file_type().is_symlink() {
        return Err(format!("refusing to copy non-regular or symlinked file: {}", src.display()));
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    std::fs::copy(src, dst).map_err(|e| format!("copy {} -> {}: {e}", src.display(), dst.display()))?;
    set_unix_mode(dst, mode)?;
    Ok(())
}

/// Set Unix permission mode on `path` (no-op on non-Unix).
pub fn set_unix_mode(path: &Path, mode: u32) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .map_err(|e| format!("chmod {:o} {}: {e}", mode, path.display()))?;
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
    Ok(())
}

/// Read `[workspace.package] version` from `<repo_root>/rust/Cargo.toml`, if present.
pub fn read_workspace_package_version(repo_root: &Path) -> Result<Option<String>, String> {
    let manifest = repo_root.join("rust").join("Cargo.toml");
    if !manifest.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&manifest).map_err(|e| format!("read {}: {e}", manifest.display()))?;
    let mut in_workspace_pkg = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            in_workspace_pkg = line == "[workspace.package]";
            continue;
        }
        if !in_workspace_pkg {
            continue;
        }
        if let Some(rest) = line.strip_prefix("version") {
            let rest = rest.trim_start();
            if let Some(val) = rest.strip_prefix('=') {
                let trimmed = val.trim().trim_matches('"').trim_matches('\'');
                if !trimmed.is_empty() {
                    return Ok(Some(trimmed.to_owned()));
                }
            }
        }
    }
    Ok(None)
}

/// Reconcile the requested packaging `--version` against both `rust/Cargo.toml`
/// (`[workspace.package] version`) and `<binary> --version` so a packaged app never reports a
/// stale compiled version (which would otherwise trigger an endless self-update loop).
pub fn validate_package_version_reconciled(
    repo_root: &Path,
    binary_path: &Path,
    expected_version: &str,
    runner: &dyn CommandRunner,
) -> Result<(), String> {
    if let Some(workspace_ver) = read_workspace_package_version(repo_root)?
        && workspace_ver != expected_version
    {
        return Err(format!(
            "packaging --version {expected_version} does not match rust/Cargo.toml [workspace.package] version ({workspace_ver}); bump rust/Cargo.toml and rebuild aiden-desktop before packaging"
        ));
    }
    let out = runner.run(binary_path, &["--version".to_owned()], &[])?;
    if out.code != Some(0) {
        return Err(format!(
            "could not verify compiled binary version via {} --version (exit {:?})",
            binary_path.display(),
            out.code
        ));
    }
    let reported = out.stdout.trim();
    if reported != expected_version {
        return Err(format!(
            "compiled binary {} reports version '{reported}', expected '{expected_version}'; bump rust/Cargo.toml and rebuild before packaging",
            binary_path.display()
        ));
    }
    Ok(())
}

fn copy_dir_tree_impl(
    src: &Path,
    dst: &Path,
    skip_names: &[&str],
    allow_internal_symlinks: bool,
) -> Result<(), String> {
    let src_meta = std::fs::symlink_metadata(src).map_err(|e| format!("{}: {e}", src.display()))?;
    if !src_meta.file_type().is_dir() || src_meta.file_type().is_symlink() {
        return Err(format!("expected regular directory: {}", src.display()));
    }
    std::fs::create_dir_all(dst).map_err(|e| format!("create {}: {e}", dst.display()))?;
    set_unix_mode(dst, 0o755)?;
    let skip: BTreeSet<&str> = skip_names.iter().copied().collect();
    for entry in WalkDir::new(src).follow_links(false).sort_by_file_name() {
        let entry = entry.map_err(|e| format!("walk {}: {e}", src.display()))?;
        let rel = entry.path().strip_prefix(src).map_err(|e| format!("strip prefix: {e}"))?;
        if rel.as_os_str().is_empty() {
            continue;
        }
        if rel.components().any(|c| skip.contains(c.as_os_str().to_string_lossy().as_ref())) {
            continue;
        }
        let target = dst.join(rel);
        let ft = entry.file_type();
        if ft.is_symlink() {
            if !allow_internal_symlinks {
                return Err(format!("refusing to bundle symlink inside tree: {}", entry.path().display()));
            }
            let link_target =
                std::fs::read_link(entry.path()).map_err(|e| format!("read_link {}: {e}", entry.path().display()))?;
            if !symlink_stays_within_root(rel, &link_target) {
                return Err(format!(
                    "refusing to bundle escaping symlink {} -> {}",
                    entry.path().display(),
                    link_target.display()
                ));
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
            }
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&link_target, &target)
                    .map_err(|e| format!("symlink {}: {e}", target.display()))?;
            }
            #[cfg(not(unix))]
            {
                return Err(format!("symlinks unsupported on this platform: {}", entry.path().display()));
            }
        } else if ft.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| format!("create {}: {e}", target.display()))?;
            set_unix_mode(&target, 0o755)?;
        } else if ft.is_file() {
            let mode = executable_mode(entry.path());
            copy_regular_file(entry.path(), &target, mode)?;
        }
    }
    Ok(())
}

/// Verify lexically that a relative symlink at `entry_rel` (relative to the copied bundle root)
/// pointing to `link_target` cannot escape the bundle root.
fn symlink_stays_within_root(entry_rel: &Path, link_target: &Path) -> bool {
    use std::path::Component;
    if link_target.is_absolute() {
        return false;
    }
    let mut depth: isize = 0;
    if let Some(parent) = entry_rel.parent() {
        for comp in parent.components() {
            if matches!(comp, Component::Normal(_)) {
                depth += 1;
            }
        }
    }
    for comp in link_target.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(_) => depth += 1,
            Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    true
}

/// Copy a directory tree recursively, excluding `skip_names`, rejecting any symlink, and
/// normalizing directory modes to 0755 and regular file modes to 0755/0644.
pub fn copy_dir_tree(src: &Path, dst: &Path, skip_names: &[&str]) -> Result<(), String> {
    copy_dir_tree_impl(src, dst, skip_names, false)
}

/// Copy a macOS `.app` or `.framework` tree recursively, preserving relative symlinks that remain
/// strictly contained within `src` while rejecting any absolute or escaping symlink.
pub fn copy_dir_tree_preserving_internal_symlinks(src: &Path, dst: &Path, skip_names: &[&str]) -> Result<(), String> {
    copy_dir_tree_impl(src, dst, skip_names, true)
}

fn executable_mode(path: &Path) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::symlink_metadata(path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0) { 0o755 } else { 0o644 }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        0o644
    }
}

fn is_main_desktop_binary(rel_str: &str, is_linux: bool) -> bool {
    if is_linux { rel_str == AIDEN_PACKAGE_NAME } else { rel_str == "Contents/MacOS/aiden-desktop" }
}

fn contains_posthog_project_key(buf: &[u8]) -> bool {
    let mut i = 0;
    while i + 24 <= buf.len() {
        if &buf[i..i + 4] == b"phc_" {
            let mut count = 0;
            for &b in &buf[i + 4..] {
                if b.is_ascii_alphanumeric() || b == b'_' {
                    count += 1;
                    if count >= 20 {
                        return true;
                    }
                } else {
                    break;
                }
            }
        }
        i += 1;
    }
    false
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn scan_file_for_secrets(path: &Path, allow_posthog_key: bool) -> Result<Option<&'static str>, String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut buf = vec![0u8; 64 * 1024 + 128];
    let mut carry = 0usize;
    const PEM_HEADERS: [&[u8]; 4] = [
        b"-----BEGIN PRIVATE KEY-----",
        b"-----BEGIN RSA PRIVATE KEY-----",
        b"-----BEGIN OPENSSH PRIVATE KEY-----",
        b"-----BEGIN EC PRIVATE KEY-----",
    ];
    loop {
        let n = file.read(&mut buf[carry..]).map_err(|e| format!("read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        let total = carry + n;
        let slice = &buf[..total];
        for header in PEM_HEADERS {
            if contains_bytes(slice, header) {
                return Ok(Some("embedded private key PEM header"));
            }
        }
        if !allow_posthog_key {
            if contains_posthog_project_key(slice) {
                return Ok(Some("bundled PostHog project key (phc_...) outside allowed distribution binary"));
            }
            if contains_bytes(slice, b"AIDEN_POSTHOG_PROJECT_KEY=") {
                return Ok(Some("AIDEN_POSTHOG_PROJECT_KEY assignment in staged artifact"));
            }
        }
        let keep = total.min(128);
        buf.copy_within(total - keep..total, 0);
        carry = keep;
    }
    Ok(None)
}

/// Audit a staged bundle tree for forbidden secrets, PostHog keys outside `--distribution`,
/// test/fixture binaries, cross-platform leaks, and group/other-writable permissions.
pub fn audit_staged_tree(root: &Path, is_linux: bool) -> Result<(), Vec<String>> {
    audit_staged_tree_with_options(root, is_linux, false)
}

/// Distribution-aware staged bundle tree audit (`distribution = false` rejects PostHog `phc_`
/// keys everywhere including binaries; `distribution = true` permits a compiled-in `phc_` key
/// inside the main desktop binary only while still rejecting private keys and leaked resource keys).
pub fn audit_staged_tree_with_options(root: &Path, is_linux: bool, distribution: bool) -> Result<(), Vec<String>> {
    audit_tree(root, is_linux, distribution, None)
}

/// [`audit_staged_tree_with_options`] for a macOS bundle that may hold the pinned vendor apps. These
/// programs carry their maker's own public PostHog key, so a vendor program may hold one, but only at its own
/// place and only when its SHA-256 is the pinned one. Every other rule still applies to it.
pub fn audit_macos_bundle_with_vendors(
    root: &Path,
    distribution: bool,
    pins: &signing::VendorPins,
) -> Result<(), Vec<String>> {
    audit_tree(root, false, distribution, Some(pins))
}

fn is_pinned_vendor_program(path: &Path, rel: &str, pins: &signing::VendorPins) -> bool {
    let pinned = match rel {
        "Contents/Helpers/CuaDriver.app/Contents/MacOS/cua-driver" => &pins.cua_driver_sha256,
        "Contents/Helpers/lume.app/Contents/MacOS/lume" => &pins.lume_binary_sha256,
        "Contents/Resources/bot-computers/cua-driver-linux-arm64/cua-driver" => &pins.linux_guest_driver_sha256,
        _ => return false,
    };
    sha256_file_hex(path).is_ok_and(|actual| actual == *pinned)
}

fn audit_tree(
    root: &Path,
    is_linux: bool,
    distribution: bool,
    vendors: Option<&signing::VendorPins>,
) -> Result<(), Vec<String>> {
    let mut problems = Vec::new();
    for entry in WalkDir::new(root).follow_links(false).sort_by_file_name() {
        let Ok(entry) = entry else {
            problems.push(format!("failed walking {}", root.display()));
            continue;
        };
        let path = entry.path();
        let Ok(rel) = path.strip_prefix(root) else { continue };
        let rel_str = rel.to_string_lossy();
        let name = entry.file_name().to_string_lossy();

        // Check group/other-writable entries on Unix.
        #[cfg(unix)]
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            use std::os::unix::fs::PermissionsExt;
            let mode = meta.permissions().mode();
            if !meta.file_type().is_symlink() && mode & 0o022 != 0 {
                problems.push(format!("shared writable entry ({:o}): {rel_str}", mode & 0o7777));
            }
        }

        // Reject forbidden secrets and signing/SSH keys by filename.
        let lower = name.to_ascii_lowercase();
        if lower == ".env"
            || lower.starts_with(".env.")
            || lower.ends_with(".p12")
            || lower.ends_with(".pfx")
            || lower.ends_with(".pem")
            || lower.ends_with(".key")
            || lower.ends_with(".p8")
            || lower.ends_with(".keychain")
            || lower.ends_with(".keychain-db")
            || lower == "id_rsa"
            || lower.starts_with("id_rsa.")
            || lower == "id_ed25519"
            || lower.starts_with("id_ed25519.")
            || lower == "id_ecdsa"
            || lower.starts_with("id_ecdsa.")
        {
            problems.push(format!("forbidden secret/key artifact in bundle: {rel_str}"));
        }
        // Reject `.npmrc` outside the design templates (`verify-macos-package.mjs:238,285` permits
        // `design-app-template/.npmrc` and `design-board-runner/.npmrc` only).
        if lower == ".npmrc" && !rel_str.contains("design-app-template/") && !rel_str.contains("design-board-runner/") {
            problems.push(format!("forbidden .npmrc outside design templates: {rel_str}"));
        }
        // Only pinned lume.app on macOS may carry an embedded provisioning profile.
        if lower.ends_with(".mobileprovision") && (is_linux || !rel_str.contains("lume.app/")) {
            problems.push(format!("unexpected provisioning profile in bundle: {rel_str}"));
        }

        // Reject test/fixture/stamp helper build artifacts.
        if name.ends_with("-test") || name.ends_with("-fixture") || name.ends_with(".stamp") {
            problems.push(format!("forbidden test/fixture/stamp artifact in bundle: {rel_str}"));
        }

        // Reject Windows/Android artifacts in macOS & Linux bundles.
        if lower.ends_with(".exe") || lower.ends_with(".dll") || lower.ends_with(".apk") {
            problems.push(format!("unexpected Windows/Android artifact in bundle: {rel_str}"));
        }

        if is_linux {
            // Reject macOS-only artifacts in Linux bundles (`verify-linux-package.mjs`).
            if lower.ends_with(".icns")
                || lower.ends_with(".dylib")
                || name == "Aiden Foundation Models Helper.app"
                || name == "Aiden CUA-S1 Forms Helper.app"
                || name == "CuaDriver.app"
                || name == "lume.app"
                || name == "aiden-imcp-launcher"
                || name == "aiden-worktree-file-io"
                || rel_str.contains("cua-driver-artifact.json")
                || rel_str.contains("lume-artifact.json")
            {
                problems.push(format!("macOS-only artifact in Linux bundle: {rel_str}"));
            }
        }

        // Content scan regular files for private keys and PostHog project keys.
        if entry.file_type().is_file() {
            let allow_posthog = (distribution && is_main_desktop_binary(&rel_str, is_linux))
                || vendors.is_some_and(|pins| is_pinned_vendor_program(path, &rel_str, pins));
            match scan_file_for_secrets(path, allow_posthog) {
                Ok(Some(reason)) => problems.push(format!("{reason}: {rel_str}")),
                Ok(None) => {}
                Err(err) => problems.push(err),
            }
        }
    }
    if problems.is_empty() { Ok(()) } else { Err(problems) }
}
