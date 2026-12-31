//! Release binary & linker/unwind audit checks (`W4-4`).
//!
//! Enforces the mandatory `--unwind-check` gate on packaged binaries (protecting against compact
//! unwind table regressions when building with `rust/tools/rustc-release-wrapper.sh`), parses
//! macOS `otool -l` output for `LC_DYLD_CHAINED_FIXUPS` and `__eh_frame` size budgets, and
//! audits `rust/.cargo/config.toml` for `MACOSX_DEPLOYMENT_TARGET` and `LIBSQLITE3_FLAGS`.

use std::path::Path;

use super::CommandRunner;

/// Minimum macOS deployment target pinned in `rust/.cargo/config.toml` (Owner Decision Q6).
pub const MACOS_MIN_DEPLOYMENT_TARGET: &str = "13.0";
const MACOS_MIN_VERSION: (u32, u32) = (13, 0);

/// Expected stdout prefix emitted by `aiden-desktop --unwind-check` on success (`main.rs`).
pub const UNWIND_CHECK_OK_PREFIX: &str = "unwind-check ok:";

/// Default macOS `__eh_frame` byte ceiling (ld warns at 16 MiB; compact unwind targets well below).
pub const DEFAULT_MAX_EH_FRAME_BYTES: u64 = 12 * 1024 * 1024;

const OTOOL_BIN: &str = "/usr/bin/otool";

/// Parsed macOS Mach-O load-command and unwind-section audit from `otool -l`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MachoUnwindAudit {
    /// Whether `LC_DYLD_CHAINED_FIXUPS` is present (enabled by `MACOSX_DEPLOYMENT_TARGET >= 13.0`).
    pub has_chained_fixups: bool,
    /// Size in bytes of the `__eh_frame` section, if present in the binary.
    pub eh_frame_bytes: Option<u64>,
}

/// Parsed W4-4 environment flags from `rust/.cargo/config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CargoConfigAudit {
    pub macosx_deployment_target: Option<String>,
    pub libsqlite3_flags: Option<String>,
}

/// Runs `<binary_path> --unwind-check` through `runner` and fails closed unless it exits `0`
/// and reports [`UNWIND_CHECK_OK_PREFIX`].
///
/// Mandatory gate on every packaged build (especially when compiled with `-Zuse-sync-unwind=yes`
/// and `-Cllvm-args=--emit-compact-unwind-non-canonical`).
pub fn verify_binary_unwind_check(binary_path: &Path, runner: &dyn CommandRunner) -> Result<(), String> {
    let out = runner.run(binary_path, &["--unwind-check".to_owned()], &[])?;
    if out.code != Some(0) {
        return Err(format!(
            "packaged binary {} failed mandatory --unwind-check (exit {:?}): {}",
            binary_path.display(),
            out.code,
            out.stderr.trim()
        ));
    }
    if !out.stdout.trim().starts_with(UNWIND_CHECK_OK_PREFIX) {
        return Err(format!(
            "packaged binary {} --unwind-check output did not start with '{}': '{}'",
            binary_path.display(),
            UNWIND_CHECK_OK_PREFIX,
            out.stdout.trim()
        ));
    }
    Ok(())
}

/// Parses `otool -l <binary>` output for `LC_DYLD_CHAINED_FIXUPS` and `__eh_frame` section size.
pub fn parse_otool_macho_audit(otool_stdout: &str) -> MachoUnwindAudit {
    let mut audit = MachoUnwindAudit::default();
    let mut in_eh_frame = false;

    for raw in otool_stdout.lines() {
        let line = raw.trim();
        if line.contains("LC_DYLD_CHAINED_FIXUPS") {
            audit.has_chained_fixups = true;
        }
        if line.starts_with("sectname ") {
            let sect = line.trim_start_matches("sectname").trim();
            in_eh_frame = sect == "__eh_frame";
            continue;
        }
        if line.starts_with("Section") || line.starts_with("Load command ") {
            in_eh_frame = false;
            continue;
        }
        if in_eh_frame && let Some(rest) = line.strip_prefix("size ") {
            let token = rest.trim();
            let parsed = if let Some(hex) = token.strip_prefix("0x").or_else(|| token.strip_prefix("0X")) {
                u64::from_str_radix(hex, 16).ok()
            } else {
                token.parse::<u64>().ok()
            };
            if let Some(bytes) = parsed {
                audit.eh_frame_bytes = Some(bytes);
                in_eh_frame = false;
            }
        }
    }
    audit
}

/// Audits a macOS binary with `/usr/bin/otool -l`, requiring `LC_DYLD_CHAINED_FIXUPS` and
/// optionally enforcing a maximum `__eh_frame` size in bytes.
pub fn audit_macos_binary_otool(
    binary_path: &Path,
    max_eh_frame_bytes: Option<u64>,
    runner: &dyn CommandRunner,
) -> Result<MachoUnwindAudit, String> {
    let args = vec!["-l".to_owned(), binary_path.to_string_lossy().into_owned()];
    let out = runner.run(Path::new(OTOOL_BIN), &args, &[])?;
    if out.code != Some(0) {
        return Err(format!("otool -l {} failed (exit {:?}): {}", binary_path.display(), out.code, out.stderr.trim()));
    }
    let audit = parse_otool_macho_audit(&out.stdout);
    if !audit.has_chained_fixups {
        return Err(format!(
            "macOS binary {} is missing LC_DYLD_CHAINED_FIXUPS (expected MACOSX_DEPLOYMENT_TARGET={})",
            binary_path.display(),
            MACOS_MIN_DEPLOYMENT_TARGET
        ));
    }
    if let (Some(max_bytes), Some(actual)) = (max_eh_frame_bytes, audit.eh_frame_bytes)
        && actual > max_bytes
    {
        return Err(format!(
            "macOS binary {} __eh_frame size {} bytes exceeds budget {} bytes; build it with rust/tools/rustc-release-wrapper.sh",
            binary_path.display(),
            actual,
            max_bytes
        ));
    }
    Ok(audit)
}

/// Extracts a string value from a TOML assignment RHS (`"..."` or `{ value = "...", ... }`).
fn parse_toml_env_rhs(rhs: &str) -> Option<String> {
    let trimmed = rhs.trim();
    if let Some(quoted) = trimmed.strip_prefix('"') {
        let end = quoted.find('"')?;
        return Some(quoted[..end].to_owned());
    }
    if let Some(quoted) = trimmed.strip_prefix('\'') {
        let end = quoted.find('\'')?;
        return Some(quoted[..end].to_owned());
    }
    if let Some(inner) = trimmed.strip_prefix('{') {
        let body = inner.rsplit_once('}').map_or(inner, |(b, _)| b);
        for part in body.split(',') {
            let Some((k, v)) = part.split_once('=') else { continue };
            if k.trim() == "value" {
                return parse_toml_env_rhs(v);
            }
        }
    }
    None
}

/// Parses a macOS deployment target version (`"13"`, `"13.0"`, `"14.2.1"`) into `(major, minor)`.
fn parse_macos_version(raw: &str) -> Option<(u32, u32)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = match parts.next() {
        Some(m) => m.parse::<u32>().ok()?,
        None => 0,
    };
    for extra in parts {
        extra.parse::<u32>().ok()?;
    }
    Some((major, minor))
}

/// Parses `[env]` entries relevant to W4-4 from `rust/.cargo/config.toml` and validates:
/// - `MACOSX_DEPLOYMENT_TARGET` is `>=` [`MACOS_MIN_DEPLOYMENT_TARGET`] (`13.0`),
/// - `LIBSQLITE3_FLAGS` explicitly enables `SQLITE_ENABLE_FTS5` and keeps JSON support,
/// - `LIBSQLITE3_FLAGS` never disables FTS5 or JSON (`-USQLITE_ENABLE_FTS5`, `-DSQLITE_OMIT_JSON`).
pub fn audit_cargo_config_toml(toml_text: &str) -> Result<CargoConfigAudit, String> {
    let mut in_env = false;
    let mut saw_env = false;
    let mut macosx_deployment_target = None;
    let mut libsqlite3_flags = None;

    for raw in toml_text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_env = line == "[env]";
            saw_env |= in_env;
            continue;
        }
        if !in_env {
            continue;
        }
        let Some((key, rhs)) = line.split_once('=') else { continue };
        match key.trim() {
            "MACOSX_DEPLOYMENT_TARGET" => macosx_deployment_target = parse_toml_env_rhs(rhs),
            "LIBSQLITE3_FLAGS" => libsqlite3_flags = parse_toml_env_rhs(rhs),
            _ => {}
        }
    }

    if !saw_env {
        return Err(".cargo/config.toml missing [env] table".to_owned());
    }

    let Some(target) = macosx_deployment_target.as_deref() else {
        return Err(format!(
            "missing MACOSX_DEPLOYMENT_TARGET in [env] (expected >= '{}')",
            MACOS_MIN_DEPLOYMENT_TARGET
        ));
    };
    let Some(parsed_ver) = parse_macos_version(target) else {
        return Err(format!(
            "invalid MACOSX_DEPLOYMENT_TARGET='{}' (expected semver >= '{}')",
            target, MACOS_MIN_DEPLOYMENT_TARGET
        ));
    };
    if parsed_ver < MACOS_MIN_VERSION {
        return Err(format!(
            "MACOSX_DEPLOYMENT_TARGET='{}' is below minimum '{}' (required for LC_DYLD_CHAINED_FIXUPS)",
            target, MACOS_MIN_DEPLOYMENT_TARGET
        ));
    }
    let Some(flags) = libsqlite3_flags.as_deref() else {
        return Err("missing LIBSQLITE3_FLAGS in [env]".to_owned());
    };
    let tokens: Vec<&str> = flags.split_whitespace().collect();
    if !tokens.contains(&"-DSQLITE_ENABLE_FTS5") && !tokens.contains(&"SQLITE_ENABLE_FTS5") {
        return Err("LIBSQLITE3_FLAGS must explicitly keep -DSQLITE_ENABLE_FTS5 (required by aiden-memory)".to_owned());
    }
    if tokens.contains(&"-USQLITE_ENABLE_FTS5") {
        return Err("LIBSQLITE3_FLAGS must not undefine SQLITE_ENABLE_FTS5".to_owned());
    }
    if tokens.contains(&"-DSQLITE_OMIT_JSON") || tokens.contains(&"-USQLITE_ENABLE_JSON1") {
        return Err("LIBSQLITE3_FLAGS must keep SQLite JSON support (required by aiden-bot-runtime)".to_owned());
    }
    Ok(CargoConfigAudit { macosx_deployment_target, libsqlite3_flags })
}

/// Reads `<repo_root>/rust/.cargo/config.toml` and validates it with [`audit_cargo_config_toml`].
pub fn audit_cargo_config_file(repo_root: &Path) -> Result<CargoConfigAudit, String> {
    let config_path = repo_root.join("rust/.cargo/config.toml");
    let toml_text =
        std::fs::read_to_string(&config_path).map_err(|e| format!("read {}: {e}", config_path.display()))?;
    audit_cargo_config_toml(&toml_text).map_err(|e| format!("{} audit failed: {e}", config_path.display()))
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_MAX_EH_FRAME_BYTES, MACOS_MIN_DEPLOYMENT_TARGET, audit_cargo_config_toml, parse_otool_macho_audit,
    };

    #[test]
    fn parses_otool_chained_fixups_and_eh_frame_hex_size() {
        let sample = "\
Load command 12
      cmd LC_DYLD_CHAINED_FIXUPS
  cmdsize 16
Section
  sectname __text
   segname __TEXT
      size 0x0000000002400000
Section
  sectname __eh_frame
   segname __TEXT
      addr 0x0000000103100000
      size 0x0000000000280000
";
        let audit = parse_otool_macho_audit(sample);
        assert!(audit.has_chained_fixups);
        assert_eq!(audit.eh_frame_bytes, Some(0x28_0000));
        assert!(audit.eh_frame_bytes.is_some_and(|b| b <= DEFAULT_MAX_EH_FRAME_BYTES));
    }

    #[test]
    fn cargo_config_audit_validates_target_and_fts5_invariant() {
        let ok = format!(
            "[env]\nMACOSX_DEPLOYMENT_TARGET = {{ value = \"{MACOS_MIN_DEPLOYMENT_TARGET}\", force = false }}\nLIBSQLITE3_FLAGS = {{ value = \"-USQLITE_ENABLE_RTREE -DSQLITE_ENABLE_FTS5 -DSQLITE_ENABLE_JSON1\", force = false }}\n"
        );
        let parsed = audit_cargo_config_toml(&ok).expect("valid W4-4 config");
        assert_eq!(parsed.macosx_deployment_target.as_deref(), Some(MACOS_MIN_DEPLOYMENT_TARGET));

        // Newer deployment targets (>= 13.0) are accepted; < 13.0 and non-numeric strings fail.
        for valid_ver in ["13", "13.0", "13.5", "14.0", "15.1.2"] {
            let cfg = format!(
                "[env]\nMACOSX_DEPLOYMENT_TARGET = \"{valid_ver}\"\nLIBSQLITE3_FLAGS = \"-DSQLITE_ENABLE_FTS5 -DSQLITE_ENABLE_JSON1\"\n"
            );
            assert!(audit_cargo_config_toml(&cfg).is_ok(), "expected {valid_ver} to pass");
        }
        for invalid_ver in ["12.9", "11.0", "10.15", "abc", ""] {
            let cfg = format!(
                "[env]\nMACOSX_DEPLOYMENT_TARGET = \"{invalid_ver}\"\nLIBSQLITE3_FLAGS = \"-DSQLITE_ENABLE_FTS5 -DSQLITE_ENABLE_JSON1\"\n"
            );
            assert!(audit_cargo_config_toml(&cfg).is_err(), "expected {invalid_ver} to fail");
        }

        let missing_fts5 = "[env]\nMACOSX_DEPLOYMENT_TARGET = \"13.0\"\nLIBSQLITE3_FLAGS = \"-USQLITE_ENABLE_RTREE\"\n";
        assert!(audit_cargo_config_toml(missing_fts5).is_err());

        let omit_json = "[env]\nMACOSX_DEPLOYMENT_TARGET = \"13.0\"\nLIBSQLITE3_FLAGS = \"-DSQLITE_ENABLE_FTS5 -DSQLITE_OMIT_JSON\"\n";
        assert!(audit_cargo_config_toml(omit_json).is_err());
    }
}
