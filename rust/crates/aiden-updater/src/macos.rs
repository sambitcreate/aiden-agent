//! macOS staged ZIP inspection, codesign/notarization verification, and atomic `.app` bundle swap.
//!
//! All external tools are invoked via fixed absolute paths with direct argv arrays (never a shell).
//! Tests inject a fake command runner so no real certificates, notarization, or `/Applications`
//! mutations ever occur during tests.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_core::spawn_lock::SpawnLocked as _;
use crate::feed::{MAX_UPDATE_ASSET_BYTES, verify_file_sha512_and_size};

/// Aiden's pinned Apple Developer ID team identifier (`scripts/computer-use-signing-pins.mjs`).
pub const AIDEN_SIGNING_TEAM_ID: &str = "5WP229CBB8";
/// Aiden's macOS bundle identifier (`package.json` `build.appId`).
pub const AIDEN_MACOS_BUNDLE_ID: &str = "com.sambitcreate.aiden-agent";
/// Expected top-level macOS bundle name inside the update ZIP.
pub const AIDEN_MACOS_APP_NAME: &str = "Aiden Agent.app";

/// Fixed absolute macOS tool paths (no `PATH` lookup, no shell).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacOsInstallTools {
    /// `/usr/bin/ditto` (archive extraction preserving macOS metadata/symlinks).
    pub ditto: PathBuf,
    /// `/usr/bin/codesign`.
    pub codesign: PathBuf,
    /// `/usr/bin/xcrun` (`stapler validate`).
    pub xcrun: PathBuf,
    /// `/usr/sbin/spctl` (`--assess --type execute`).
    pub spctl: PathBuf,
    /// `/usr/bin/open` (relaunch after swap).
    pub open: PathBuf,
}

impl Default for MacOsInstallTools {
    fn default() -> Self {
        Self {
            ditto: PathBuf::from("/usr/bin/ditto"),
            codesign: PathBuf::from("/usr/bin/codesign"),
            xcrun: PathBuf::from("/usr/bin/xcrun"),
            spctl: PathBuf::from("/usr/sbin/spctl"),
            open: PathBuf::from("/usr/bin/open"),
        }
    }
}

/// Signature and notarization policy enforced on an extracted macOS update bundle before swapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacOsCodeSignaturePolicy {
    /// Required `CFBundleIdentifier`.
    pub expected_bundle_id: String,
    /// Required Apple Developer ID `TeamIdentifier`.
    pub expected_team_id: String,
    /// Whether `xcrun stapler validate` and `spctl --assess` must succeed.
    pub require_notarized: bool,
}

impl Default for MacOsCodeSignaturePolicy {
    fn default() -> Self {
        Self {
            expected_bundle_id: AIDEN_MACOS_BUNDLE_ID.to_owned(),
            expected_team_id: AIDEN_SIGNING_TEAM_ID.to_owned(),
            require_notarized: true,
        }
    }
}

/// Output of one fixed-argv macOS tool invocation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MacOsCommandResult {
    /// Process exit code (`None` for signal or spawn error).
    pub code: Option<i32>,
    /// Captured stdout.
    pub stdout: String,
    /// Captured stderr.
    pub stderr: String,
}

/// Run `file` with fixed `args` directly (no shell), `LC_ALL=C`.
pub fn run_macos_command(file: &Path, args: &[String]) -> MacOsCommandResult {
    match Command::new(file).args(args).env("LC_ALL", "C").output_locked() {
        Ok(out) => MacOsCommandResult {
            code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        },
        Err(_) => MacOsCommandResult { code: None, ..MacOsCommandResult::default() },
    }
}

/// Why a macOS staged verification or bundle swap failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MacOsInstallError {
    /// The downloaded archive failed SHA-512 or size checks.
    #[error("The downloaded macOS update archive failed integrity verification.")]
    ArchiveIntegrityFailed,
    /// The ZIP central directory contained an unsafe entry (traversal, absolute path, or bomb).
    #[error("The downloaded macOS update archive contains an unsafe entry: {0}")]
    UnsafeArchive(&'static str),
    /// Extraction failed.
    #[error("Could not extract the macOS update archive.")]
    ExtractFailed,
    /// The extracted bundle is missing, symlinked, or lacks `Contents/Info.plist`.
    #[error("The extracted macOS update does not contain a valid Aiden Agent.app bundle.")]
    InvalidBundleLayout,
    /// `Info.plist` version or bundle id did not match the announced update.
    #[error("The extracted macOS bundle metadata does not match the announced update.")]
    MetadataMismatch,
    /// `CFBundleExecutable` Mach-O architecture does not match the host CPU architecture.
    #[error("The extracted macOS executable does not match this Mac's CPU architecture.")]
    ArchitectureMismatch,
    /// `codesign --verify` or team identifier check failed.
    #[error("The macOS update bundle failed code signature verification.")]
    CodesignFailed,
    /// `xcrun stapler validate` or `spctl --assess` failed.
    #[error("The macOS update bundle failed notarization assessment.")]
    NotarizationFailed,
    /// The target `.app` bundle path is invalid or not replaceable.
    #[error("The target macOS app bundle cannot be replaced.")]
    InvalidTargetBundle,
    /// Atomic bundle swap failed (original bundle was restored when possible).
    #[error("Could not replace the macOS app bundle: {0}")]
    SwapFailed(String),
    /// Filesystem I/O error.
    #[error("{0}")]
    Io(String),
}

impl From<std::io::Error> for MacOsInstallError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

/// Designated requirement matching Apple Developer ID Application for `(bundle_id, team_id)`.
pub fn codesign_requirement(bundle_id: &str, team_id: &str) -> String {
    format!(
        "anchor apple generic and identifier \"{bundle_id}\" and certificate 1[field.1.2.840.113635.100.6.2.6] /* exists */ and certificate leaf[field.1.2.840.113635.100.6.13] /* exists */ and certificate leaf[subject.OU] = \"{team_id}\""
    )
}

/// Extract a `<string>` value for `<key>key_name</key>` from an XML `Info.plist`.
pub fn extract_plist_string_value(plist_xml: &str, key_name: &str) -> Option<String> {
    let needle = format!("<key>{key_name}</key>");
    let idx = plist_xml.find(&needle)?;
    let after_key = &plist_xml[idx + needle.len()..];
    let start_tag = after_key.find("<string>")?;
    let after_start = &after_key[start_tag + "<string>".len()..];
    let end_tag = after_start.find("</string>")?;
    let value = after_start[..end_tag].trim();
    if value.is_empty() { None } else { Some(value.to_owned()) }
}

const ZIP_EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
const ZIP_CD_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
const ZIP_LFH_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
const MAX_ZIP_ENTRIES: usize = 65_535;
const MAX_ZIP_UNCOMPRESSED_TOTAL: u64 = MAX_UPDATE_ASSET_BYTES * 2;
const UNIX_FILE_TYPE_MASK: u32 = 0o170_000;
const UNIX_FILE_TYPE_REGULAR: u32 = 0o100_000;
const UNIX_FILE_TYPE_DIR: u32 = 0o040_000;
const UNIX_SPECIAL_PERM_MASK: u32 = 0o006_000;

/// Inspect a ZIP archive's central directory and local headers before extraction, rejecting path
/// traversal, absolute paths, backslashes, NUL bytes, symlink/special-file entries, duplicate
/// normalized paths (case-insensitive), local/central mismatches, unexpected top-level entries,
/// and zip bombs.
pub fn validate_zip_archive_entries(zip_path: &Path) -> Result<usize, MacOsInstallError> {
    let mut file = std::fs::File::open(zip_path)?;
    let file_len = file.metadata()?.len();
    if !(22..=MAX_UPDATE_ASSET_BYTES).contains(&file_len) {
        return Err(MacOsInstallError::UnsafeArchive("archive size out of bounds"));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    validate_zip_bytes(&bytes)
}

/// Accept only strictly scoped AppleDouble metadata entries under top-level `__MACOSX/`
/// for `Aiden Agent.app` (as emitted by macOS `ditto --sequesterRsrc`).
///
/// Path traversal (`..`), absolute paths, backslashes, NUL bytes, symlinks/special files,
/// duplicates, and local/central header mismatches are already rejected by [`validate_zip_bytes`].
fn is_safe_macosx_metadata_entry(name: &str, expected_app_prefix: &str) -> bool {
    if name == "__MACOSX" || name == "__MACOSX/" {
        return true;
    }
    let Some(rest) = name.strip_prefix("__MACOSX/") else {
        return false;
    };
    if rest == AIDEN_MACOS_APP_NAME || rest == expected_app_prefix {
        return true;
    }
    if let Some(appledouble_root) = rest.strip_prefix("._") {
        return appledouble_root == AIDEN_MACOS_APP_NAME;
    }
    let Some(inner) = rest.strip_prefix(expected_app_prefix) else {
        return false;
    };
    if inner.is_empty() || inner.ends_with('/') {
        return true;
    }
    let basename = inner.rsplit('/').next().unwrap_or("");
    basename.starts_with("._") && basename.len() > 2
}

/// Pure-Rust ZIP central directory + local file header validator over archive bytes.
pub fn validate_zip_bytes(bytes: &[u8]) -> Result<usize, MacOsInstallError> {
    if bytes.len() < 22 {
        return Err(MacOsInstallError::UnsafeArchive("truncated archive"));
    }
    let search_start = bytes.len().saturating_sub(65_535 + 22);
    let mut eocd_pos = None;
    let mut i = bytes.len() - 22;
    loop {
        if bytes[i..i + 4] == ZIP_EOCD_SIG {
            eocd_pos = Some(i);
            break;
        }
        if i == search_start {
            break;
        }
        i -= 1;
    }
    let eocd = eocd_pos.ok_or(MacOsInstallError::UnsafeArchive("missing ZIP end-of-central-directory"))?;
    let entry_count = u16::from_le_bytes([bytes[eocd + 10], bytes[eocd + 11]]) as usize;
    let cd_size = u32::from_le_bytes([bytes[eocd + 12], bytes[eocd + 13], bytes[eocd + 14], bytes[eocd + 15]]) as usize;
    let cd_offset =
        u32::from_le_bytes([bytes[eocd + 16], bytes[eocd + 17], bytes[eocd + 18], bytes[eocd + 19]]) as usize;

    if entry_count == 0 || entry_count > MAX_ZIP_ENTRIES {
        return Err(MacOsInstallError::UnsafeArchive("invalid entry count"));
    }
    let cd_end =
        cd_offset.checked_add(cd_size).ok_or(MacOsInstallError::UnsafeArchive("central directory overflow"))?;
    if cd_end > bytes.len() || cd_end > eocd {
        return Err(MacOsInstallError::UnsafeArchive("central directory out of bounds"));
    }

    let mut cursor = cd_offset;
    let mut total_uncompressed: u64 = 0;
    let mut seen_paths = std::collections::BTreeSet::new();
    let expected_prefix = format!("{AIDEN_MACOS_APP_NAME}/");

    for _ in 0..entry_count {
        if cursor + 46 > cd_end || bytes[cursor..cursor + 4] != ZIP_CD_SIG {
            return Err(MacOsInstallError::UnsafeArchive("corrupt central directory header"));
        }
        let cd_method = u16::from_le_bytes([bytes[cursor + 10], bytes[cursor + 11]]);
        let compressed =
            u32::from_le_bytes([bytes[cursor + 20], bytes[cursor + 21], bytes[cursor + 22], bytes[cursor + 23]])
                as usize;
        let uncompressed =
            u32::from_le_bytes([bytes[cursor + 24], bytes[cursor + 25], bytes[cursor + 26], bytes[cursor + 27]]) as u64;
        let name_len = u16::from_le_bytes([bytes[cursor + 28], bytes[cursor + 29]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[cursor + 30], bytes[cursor + 31]]) as usize;
        let comment_len = u16::from_le_bytes([bytes[cursor + 32], bytes[cursor + 33]]) as usize;
        let external_attrs =
            u32::from_le_bytes([bytes[cursor + 38], bytes[cursor + 39], bytes[cursor + 40], bytes[cursor + 41]]);
        let local_offset =
            u32::from_le_bytes([bytes[cursor + 42], bytes[cursor + 43], bytes[cursor + 44], bytes[cursor + 45]])
                as usize;

        let unix_mode = external_attrs >> 16;
        let unix_type = unix_mode & UNIX_FILE_TYPE_MASK;
        if unix_type != 0 && unix_type != UNIX_FILE_TYPE_REGULAR && unix_type != UNIX_FILE_TYPE_DIR {
            return Err(MacOsInstallError::UnsafeArchive("symlink or special file entry"));
        }
        if (unix_mode & UNIX_SPECIAL_PERM_MASK) != 0 {
            return Err(MacOsInstallError::UnsafeArchive("setuid or setgid entry"));
        }

        let name_start = cursor + 46;
        let name_end = name_start + name_len;
        if name_end > cd_end {
            return Err(MacOsInstallError::UnsafeArchive("entry name out of bounds"));
        }
        let name_bytes = &bytes[name_start..name_end];
        let name =
            std::str::from_utf8(name_bytes).map_err(|_| MacOsInstallError::UnsafeArchive("non-UTF8 entry name"))?;
        if name.is_empty()
            || name.starts_with('/')
            || name.contains('\\')
            || name.contains('\0')
            || name.split('/').any(|part| part == ".." || part == ".")
        {
            return Err(MacOsInstallError::UnsafeArchive("path traversal or absolute entry"));
        }
        let is_app_entry = name == AIDEN_MACOS_APP_NAME || name.starts_with(&expected_prefix);
        let is_safe_appledouble = is_safe_macosx_metadata_entry(name, &expected_prefix);
        if !is_app_entry && !is_safe_appledouble {
            return Err(MacOsInstallError::UnsafeArchive("entry outside Aiden Agent.app"));
        }

        let normalized_key = name.trim_end_matches('/').to_ascii_lowercase();
        if !seen_paths.insert(normalized_key) {
            return Err(MacOsInstallError::UnsafeArchive("duplicate archive entry"));
        }

        // Cross-check the local file header against the central directory entry.
        let lfh_header_end =
            local_offset.checked_add(30).ok_or(MacOsInstallError::UnsafeArchive("local header overflow"))?;
        if lfh_header_end > cd_offset || bytes[local_offset..local_offset + 4] != ZIP_LFH_SIG {
            return Err(MacOsInstallError::UnsafeArchive("corrupt or missing local file header"));
        }
        let lfh_method = u16::from_le_bytes([bytes[local_offset + 8], bytes[local_offset + 9]]);
        let lfh_name_len = u16::from_le_bytes([bytes[local_offset + 26], bytes[local_offset + 27]]) as usize;
        let lfh_extra_len = u16::from_le_bytes([bytes[local_offset + 28], bytes[local_offset + 29]]) as usize;
        if lfh_method != cd_method || lfh_name_len != name_len {
            return Err(MacOsInstallError::UnsafeArchive("local and central header mismatch"));
        }
        let lfh_name_start = local_offset + 30;
        let lfh_name_end =
            lfh_name_start.checked_add(lfh_name_len).ok_or(MacOsInstallError::UnsafeArchive("local name overflow"))?;
        let lfh_data_end = lfh_name_end
            .checked_add(lfh_extra_len)
            .and_then(|v| v.checked_add(compressed))
            .ok_or(MacOsInstallError::UnsafeArchive("local entry data overflow"))?;
        if lfh_data_end > cd_offset {
            return Err(MacOsInstallError::UnsafeArchive("local entry overlaps central directory"));
        }
        if &bytes[lfh_name_start..lfh_name_end] != name_bytes {
            return Err(MacOsInstallError::UnsafeArchive("local and central entry name mismatch"));
        }

        total_uncompressed = total_uncompressed
            .checked_add(uncompressed)
            .filter(|&sum| sum <= MAX_ZIP_UNCOMPRESSED_TOTAL)
            .ok_or(MacOsInstallError::UnsafeArchive("uncompressed size exceeds cap"))?;

        cursor = name_end + extra_len + comment_len;
        if cursor > cd_end {
            return Err(MacOsInstallError::UnsafeArchive("central directory entry overrun"));
        }
    }
    Ok(entry_count)
}

const CPU_TYPE_X86_64: u32 = 0x0100_0007;
const CPU_TYPE_ARM64: u32 = 0x0100_000c;

/// Validate that a Mach-O executable (thin 64-bit or universal fat) contains a slice matching `arch`.
pub fn verify_macho_architecture(executable: &Path, expected_arch: &str) -> Result<(), MacOsInstallError> {
    let want_cpu = match expected_arch {
        "arm64" | "aarch64" => CPU_TYPE_ARM64,
        "x64" | "x86_64" => CPU_TYPE_X86_64,
        _ => return Err(MacOsInstallError::ArchitectureMismatch),
    };
    let mut file = std::fs::File::open(executable)?;
    let mut header = [0u8; 4096];
    let n = file.read(&mut header)?;
    if n < 8 {
        return Err(MacOsInstallError::ArchitectureMismatch);
    }
    let magic = &header[..4];
    // Thin 64-bit Mach-O: 0xfeedfacf (little-endian: cf fa ed fe) or big-endian (fe ed fa cf).
    if magic == [0xcf, 0xfa, 0xed, 0xfe] {
        let cpu = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
        return if cpu == want_cpu { Ok(()) } else { Err(MacOsInstallError::ArchitectureMismatch) };
    }
    if magic == [0xfe, 0xed, 0xfa, 0xcf] {
        let cpu = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
        return if cpu == want_cpu { Ok(()) } else { Err(MacOsInstallError::ArchitectureMismatch) };
    }
    // Universal fat binary: 0xcafebabe (32-bit fat entries, 20 bytes each) or 0xcafebabf (64-bit, 32 bytes each).
    let entry_size = match magic {
        [0xca, 0xfe, 0xba, 0xbe] => 20usize,
        [0xca, 0xfe, 0xba, 0xbf] => 32usize,
        _ => return Err(MacOsInstallError::ArchitectureMismatch),
    };
    let nfat = u32::from_be_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if nfat == 0 || nfat > 16 || 8 + nfat * entry_size > n {
        return Err(MacOsInstallError::ArchitectureMismatch);
    }
    for i in 0..nfat {
        let off = 8 + i * entry_size;
        let cpu = u32::from_be_bytes([header[off], header[off + 1], header[off + 2], header[off + 3]]);
        if cpu == want_cpu {
            return Ok(());
        }
    }
    Err(MacOsInstallError::ArchitectureMismatch)
}

fn has_hardened_runtime_flag(code_display: &str) -> bool {
    code_display.lines().any(|line| {
        let trimmed = line.trim();
        let Some(after_cd) = trimmed.strip_prefix("CodeDirectory ") else {
            return false;
        };
        let Some(flags_idx) = after_cd.find("flags=0x") else {
            return false;
        };
        let after_flags = &after_cd[flags_idx + "flags=0x".len()..];
        let Some(open_paren) = after_flags.find('(') else {
            return false;
        };
        let hex_part = &after_flags[..open_paren];
        if hex_part.is_empty() || !hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        let rest = &after_flags[open_paren + 1..];
        let Some(close_paren) = rest.find(')') else {
            return false;
        };
        rest[..close_paren].split(',').any(|flag| flag.trim() == "runtime")
    })
}

/// Verify an extracted macOS `.app` bundle's layout, `Info.plist` metadata, code signature,
/// hardened runtime flag, Developer ID authority + team identifier, and notarization status
/// using fixed commands/arguments.
pub fn verify_macos_app_bundle_with(
    app_bundle: &Path,
    expected_version: &str,
    policy: &MacOsCodeSignaturePolicy,
    tools: &MacOsInstallTools,
    run: &mut dyn FnMut(&Path, &[String]) -> MacOsCommandResult,
) -> Result<(), MacOsInstallError> {
    verify_macos_app_bundle_for_arch(app_bundle, expected_version, None, policy, tools, run)
}

/// Architecture-aware variant of [`verify_macos_app_bundle_with`] that also validates the
/// Mach-O CPU architecture of `CFBundleExecutable` when `expected_arch` is `Some`.
pub fn verify_macos_app_bundle_for_arch(
    app_bundle: &Path,
    expected_version: &str,
    expected_arch: Option<&str>,
    policy: &MacOsCodeSignaturePolicy,
    tools: &MacOsInstallTools,
    run: &mut dyn FnMut(&Path, &[String]) -> MacOsCommandResult,
) -> Result<(), MacOsInstallError> {
    let meta = std::fs::symlink_metadata(app_bundle)?;
    if !meta.file_type().is_dir() || meta.file_type().is_symlink() {
        return Err(MacOsInstallError::InvalidBundleLayout);
    }
    let plist_path = app_bundle.join("Contents").join("Info.plist");
    let plist_meta = std::fs::symlink_metadata(&plist_path).map_err(|_| MacOsInstallError::InvalidBundleLayout)?;
    if !plist_meta.file_type().is_file() || plist_meta.file_type().is_symlink() {
        return Err(MacOsInstallError::InvalidBundleLayout);
    }
    let plist_xml = std::fs::read_to_string(&plist_path)?;
    let short_version = extract_plist_string_value(&plist_xml, "CFBundleShortVersionString")
        .ok_or(MacOsInstallError::MetadataMismatch)?;
    let bundle_id =
        extract_plist_string_value(&plist_xml, "CFBundleIdentifier").ok_or(MacOsInstallError::MetadataMismatch)?;
    let executable_name =
        extract_plist_string_value(&plist_xml, "CFBundleExecutable").ok_or(MacOsInstallError::MetadataMismatch)?;
    if short_version != expected_version || bundle_id != policy.expected_bundle_id {
        return Err(MacOsInstallError::MetadataMismatch);
    }
    if executable_name.contains('/') || executable_name.contains("..") {
        return Err(MacOsInstallError::InvalidBundleLayout);
    }
    let exe_path = app_bundle.join("Contents").join("MacOS").join(&executable_name);
    let exe_meta = std::fs::symlink_metadata(&exe_path).map_err(|_| MacOsInstallError::InvalidBundleLayout)?;
    if !exe_meta.file_type().is_file() || exe_meta.file_type().is_symlink() {
        return Err(MacOsInstallError::InvalidBundleLayout);
    }
    if let Some(arch) = expected_arch {
        verify_macho_architecture(&exe_path, arch)?;
    }

    let app_str = app_bundle.to_string_lossy().into_owned();
    let req = codesign_requirement(&policy.expected_bundle_id, &policy.expected_team_id);
    let verify_args = vec![
        "--verify".to_owned(),
        "--deep".to_owned(),
        "--strict".to_owned(),
        "--verbose=2".to_owned(),
        format!("-R={req}"),
        app_str.clone(),
    ];
    let verify = run(&tools.codesign, &verify_args);
    if verify.code != Some(0) {
        return Err(MacOsInstallError::CodesignFailed);
    }

    let inspect_args = vec!["-dvvv".to_owned(), "--verbose=4".to_owned(), app_str.clone()];
    let inspect = run(&tools.codesign, &inspect_args);
    if inspect.code != Some(0) {
        return Err(MacOsInstallError::CodesignFailed);
    }
    let combined = format!("{}\n{}", inspect.stdout, inspect.stderr);
    let team_needle = format!("TeamIdentifier={}", policy.expected_team_id);
    if !combined.lines().any(|line| line.trim() == team_needle) {
        return Err(MacOsInstallError::CodesignFailed);
    }
    if !combined.lines().any(|line| line.trim().starts_with("Authority=Developer ID Application:")) {
        return Err(MacOsInstallError::CodesignFailed);
    }
    if !has_hardened_runtime_flag(&combined) {
        return Err(MacOsInstallError::CodesignFailed);
    }

    if policy.require_notarized {
        let stapler_args = vec!["stapler".to_owned(), "validate".to_owned(), app_str.clone()];
        if run(&tools.xcrun, &stapler_args).code != Some(0) {
            return Err(MacOsInstallError::NotarizationFailed);
        }
        let spctl_args =
            vec!["--assess".to_owned(), "--type".to_owned(), "execute".to_owned(), "--verbose=4".to_owned(), app_str];
        if run(&tools.spctl, &spctl_args).code != Some(0) {
            return Err(MacOsInstallError::NotarizationFailed);
        }
    }
    Ok(())
}

/// Options for [`stage_and_swap_macos_bundle_with`].
pub struct MacOsBundleSwapOptions<'a> {
    /// Currently installed `.app` bundle path to replace.
    pub target_app_bundle: &'a Path,
    /// Downloaded update ZIP path.
    pub archive_zip: &'a Path,
    /// Expected base64 SHA-512 digest of `archive_zip`.
    pub expected_sha512: &'a str,
    /// Expected exact byte size of `archive_zip`.
    pub expected_size: u64,
    /// Expected `CFBundleShortVersionString` of the updated bundle.
    pub expected_version: &'a str,
    /// Optional expected Mach-O CPU architecture (`"arm64"` or `"x64"`).
    pub expected_arch: Option<&'a str>,
    /// Signature and notarization policy.
    pub policy: &'a MacOsCodeSignaturePolicy,
    /// Fixed macOS tool paths.
    pub tools: &'a MacOsInstallTools,
    /// Whether to invoke `/usr/bin/open -n <target_app_bundle>` after swapping.
    pub relaunch: bool,
    /// Whether to skip pure-Rust ZIP central-directory pre-validation (tests with synthetic fake archives only).
    pub skip_zip_header_check: bool,
    /// Injected command runner.
    pub run: &'a mut dyn FnMut(&Path, &[String]) -> MacOsCommandResult,
}

fn unique_suffix() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    format!("{:x}-{:x}", std::process::id(), COUNTER.fetch_add(1, Ordering::SeqCst))
}

/// Verify `archive_zip`, extract into a private staging directory beside `target_app_bundle`,
/// verify `Info.plist` + codesign + notarization, and atomically swap over `target_app_bundle`
/// with rollback on rename failure.
pub fn stage_and_swap_macos_bundle_with(options: MacOsBundleSwapOptions<'_>) -> Result<PathBuf, MacOsInstallError> {
    let target_meta =
        std::fs::symlink_metadata(options.target_app_bundle).map_err(|_| MacOsInstallError::InvalidTargetBundle)?;
    if !target_meta.file_type().is_dir() || target_meta.file_type().is_symlink() {
        return Err(MacOsInstallError::InvalidTargetBundle);
    }
    let parent = options.target_app_bundle.parent().ok_or(MacOsInstallError::InvalidTargetBundle)?;

    verify_file_sha512_and_size(options.archive_zip, options.expected_sha512, options.expected_size)
        .map_err(|_| MacOsInstallError::ArchiveIntegrityFailed)?;
    if !options.skip_zip_header_check {
        validate_zip_archive_entries(options.archive_zip)?;
    }

    let suffix = unique_suffix();
    let staging_dir = parent.join(format!(".aiden-update-stage-{suffix}"));
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&staging_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        drop(std::fs::set_permissions(&staging_dir, std::fs::Permissions::from_mode(0o700)));
    }

    let swap_result = (|| -> Result<PathBuf, MacOsInstallError> {
        let ditto_args = vec![
            "-x".to_owned(),
            "-k".to_owned(),
            options.archive_zip.to_string_lossy().into_owned(),
            staging_dir.to_string_lossy().into_owned(),
        ];
        let extract = (options.run)(&options.tools.ditto, &ditto_args);
        if extract.code != Some(0) {
            return Err(MacOsInstallError::ExtractFailed);
        }

        let extracted_app = staging_dir.join(AIDEN_MACOS_APP_NAME);
        verify_macos_app_bundle_for_arch(
            &extracted_app,
            options.expected_version,
            options.expected_arch,
            options.policy,
            options.tools,
            options.run,
        )?;

        let backup_app = parent.join(format!(".aiden-update-backup-{suffix}.app"));
        std::fs::rename(options.target_app_bundle, &backup_app)
            .map_err(|e| MacOsInstallError::SwapFailed(format!("could not move current bundle aside: {e}")))?;

        if let Err(err) = std::fs::rename(&extracted_app, options.target_app_bundle) {
            // Roll back the original bundle so Aiden remains intact.
            drop(std::fs::rename(&backup_app, options.target_app_bundle));
            return Err(MacOsInstallError::SwapFailed(format!("could not install verified bundle: {err}")));
        }

        drop(std::fs::remove_dir_all(&backup_app));
        if options.relaunch {
            let open_args = vec!["-n".to_owned(), options.target_app_bundle.to_string_lossy().into_owned()];
            drop((options.run)(&options.tools.open, &open_args));
        }
        Ok(options.target_app_bundle.to_path_buf())
    })();

    drop(std::fs::remove_dir_all(&staging_dir));
    swap_result
}
