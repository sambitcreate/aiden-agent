//! Helper binary allowlists, binary architecture verification, and placement helpers.
//!
//! Copies only pre-built production helper artifacts produced by the repo's existing build scripts
//! (`build/native/*`, `build/computer-use/CuaDriver.app`, `build/bot-computers/lume.app`,
//! `scripts/aiden-package-install.sh`, optional `rust/target/Aiden Browser Engine.app`). Never
//! invokes network downloads, never reimplements TS build scripts, and never bundles `*-test` or
//! `*-fixture` binaries.

use std::io::Read;
use std::path::{Path, PathBuf};

use super::signing::LINUX_GUEST_DRIVER;
use super::{copy_dir_tree_preserving_internal_symlinks, copy_regular_file, set_unix_mode, sha256_file_hex};

/// Runs terminals (`crates/aiden-terminal/src/helper`). Cargo builds it beside the app, so it comes
/// from there and not from `build/native`.
pub const PTY_HELPER: &str = "aiden-pty";

/// Where the build left `name`.
fn helper_source(repo_root: &Path, app_binary: &Path, name: &str) -> PathBuf {
    if name == PTY_HELPER {
        app_binary.with_file_name(PTY_HELPER)
    } else {
        repo_root.join("build").join("native").join(name)
    }
}

/// Minimal-entitlement CLI helpers shipped in `Contents/Helpers/` on macOS (`scripts/sign-macos.mjs:34-42`).
pub const MACOS_MINIMAL_HELPERS: [&str; 8] = [
    PTY_HELPER,
    "aiden-imcp-launcher",
    "aiden-lease-flock",
    "aiden-subagent-file-mutator",
    "aiden-subagent-shell-runner",
    "aiden-subagent-run-store",
    "aiden-worktree-remover",
    "aiden-worktree-file-io",
];

/// First-party macOS helper `.app` bundles signed with hardened runtime + inherited entitlements.
pub const MACOS_SIGNED_HELPER_APPS: [&str; 2] = ["Aiden Foundation Models Helper.app", "Aiden CUA-S1 Forms Helper.app"];

/// Pinned upstream vendor `.app` bundles on macOS whose signatures MUST NOT be modified.
pub const MACOS_PINNED_VENDOR_APPS: [(&str, &str); 2] =
    [("build/computer-use/CuaDriver.app", "CuaDriver.app"), ("build/bot-computers/lume.app", "lume.app")];

/// Optional CEF browser sidecar bundle (`rust/target/Aiden Browser Engine.app` -> `Contents/Frameworks/`).
pub const MACOS_BROWSER_ENGINE_APP: &str = "Aiden Browser Engine.app";

/// Required native ELF helpers shipped in `Helpers/` on Linux (`scripts/verify-linux-package.mjs:36-44`).
pub const LINUX_REQUIRED_HELPERS: [&str; 8] = [
    PTY_HELPER,
    "aiden-global-shortcuts-portal",
    "aiden-secret-service-authority",
    "aiden-worktree-remover",
    "aiden-lease-flock",
    "aiden-subagent-run-store",
    "aiden-subagent-file-mutator",
    "aiden-subagent-shell-runner",
];

/// Root-run Linux DEB/RPM package install script (`scripts/aiden-package-install.sh`).
pub const LINUX_PACKAGE_INSTALL_HELPER_NAME: &str = "aiden-package-install";

/// Verify a native Mach-O binary matches `arch` (`arm64`, `x64`, or `universal`), mirroring
/// `scripts/native-helpers.mjs`.
pub fn verify_macho_arch(path: &Path, arch: &str) -> Result<(), String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut header = [0u8; 8];
    file.read_exact(&mut header).map_err(|_| format!("{}: truncated Mach-O header", path.display()))?;
    let magic_be = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
    let magic_le = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);

    const MACHO_MAGIC_64_LE: u32 = 0xfeed_facf;
    const FAT_MAGIC: u32 = 0xcafe_babe;
    const FAT_MAGIC_64: u32 = 0xcafe_babf;
    const CPU_X64: u32 = 0x0100_0007;
    const CPU_ARM64: u32 = 0x0100_000c;

    if magic_be == FAT_MAGIC || magic_be == FAT_MAGIC_64 {
        let count = (u32::from_be_bytes([header[4], header[5], header[6], header[7]]) as usize).min(64);
        let entry_size = if magic_be == FAT_MAGIC_64 { 32 } else { 20 };
        let mut slices = vec![0u8; count * entry_size];
        file.read_exact(&mut slices).map_err(|_| format!("{}: truncated fat Mach-O slices", path.display()))?;
        let mut has_x64 = false;
        let mut has_arm64 = false;
        for idx in 0..count {
            let off = idx * entry_size;
            let cpu = u32::from_be_bytes([slices[off], slices[off + 1], slices[off + 2], slices[off + 3]]);
            if cpu == CPU_X64 {
                has_x64 = true;
            } else if cpu == CPU_ARM64 {
                has_arm64 = true;
            }
        }
        let ok = match arch {
            "x64" => has_x64,
            "arm64" => has_arm64,
            "universal" => has_x64 && has_arm64,
            _ => false,
        };
        return if ok {
            Ok(())
        } else {
            Err(format!("{}: Mach-O universal slices do not match {arch}", path.display()))
        };
    }

    if magic_le != MACHO_MAGIC_64_LE {
        return Err(format!("{}: not a 64-bit Mach-O binary", path.display()));
    }
    let cpu = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    let ok = match arch {
        "x64" => cpu == CPU_X64,
        "arm64" => cpu == CPU_ARM64,
        _ => false,
    };
    if ok { Ok(()) } else { Err(format!("{}: Mach-O cpu {cpu:#x} does not match {arch}", path.display())) }
}

/// Verify a native Linux ELF binary matches `arch` (`x64` / `arm64`), mirroring `scripts/native-helpers.mjs`.
pub fn verify_elf_arch(path: &Path, arch: &str) -> Result<(), String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut header = [0u8; 20];
    file.read_exact(&mut header).map_err(|_| format!("{}: truncated ELF header", path.display()))?;
    if &header[..4] != b"\x7fELF" {
        return Err(format!("{}: not an ELF binary", path.display()));
    }
    let machine = u16::from_le_bytes([header[18], header[19]]);
    let expected = match arch {
        "x64" => 0x003e,
        "arm64" => 0x00b7,
        _ => return Err(format!("unsupported Linux arch: {arch}")),
    };
    if machine == expected {
        Ok(())
    } else {
        Err(format!("{}: ELF machine {machine:#x} does not match {arch}", path.display()))
    }
}

/// The page phones show inline visuals with (`npm run build:visual-viewer`), as
/// `aiden-browser`'s `visual_viewer_bundle_directory` looks for it in the app's resources.
const VISUAL_VIEWER_FILES: [&str; 2] = ["viewer.js", "viewer.css"];

/// Notices of the code Aiden contains: the app's own, then those only the Rust workspace adds.
const NOTICES: [(&str, &str); 2] = [
    ("THIRD_PARTY_NOTICES.md", "THIRD_PARTY_NOTICES.md"),
    ("rust/THIRD_PARTY_NOTICES.md", "THIRD_PARTY_NOTICES.rust.md"),
];

/// Copies what every platform's resources folder holds and no other step does.
pub fn copy_shared_resources(repo_root: &Path, resources_dst: &Path) -> Result<(), String> {
    for file in VISUAL_VIEWER_FILES {
        let src = repo_root.join("build/renderer/visual-viewer").join(file);
        if !src.is_file() {
            return Err(format!("missing built visual viewer: {} (run npm run build:visual-viewer)", src.display()));
        }
        copy_regular_file(&src, &resources_dst.join("visual-viewer").join(file), 0o644)?;
    }
    for (from, to) in NOTICES {
        let src = repo_root.join(from);
        if !src.is_file() {
            return Err(format!("missing third-party notices: {}", src.display()));
        }
        copy_regular_file(&src, &resources_dst.join(to), 0o644)?;
    }
    Ok(())
}

/// Copies the pinned Linux `cua-driver` that runs inside Bot computers, stored as data without the
/// executable bit (`aiden-computer-use`'s `resolve_vendored_linux_cua_driver_executable`).
/// `Ok(false)`: it was never vendored, and `allow_missing` says that is fine.
pub fn copy_bot_computer_driver(
    repo_root: &Path,
    resources_dst: &Path,
    allow_missing: bool,
    verify_binary_format: bool,
) -> Result<bool, String> {
    let artifact = repo_root.join("resources/computer-use/cua-driver-linux-arm64-artifact.json");
    let text = std::fs::read_to_string(&artifact).map_err(|e| format!("read {}: {e}", artifact.display()))?;
    let pinned: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("parse {}: {e}", artifact.display()))?;
    let bots = resources_dst.join("bot-computers");
    copy_regular_file(&artifact, &bots.join("cua-driver-linux-arm64-artifact.json"), 0o644)?;

    let src = repo_root.join("build/computer-use/cua-driver-linux-arm64/cua-driver");
    if !src.is_file() {
        return if allow_missing {
            Ok(false)
        } else {
            Err(format!("missing Bot computers' cua-driver: {} (run npm run computer-use:vendor)", src.display()))
        };
    }
    if verify_binary_format {
        verify_elf_arch(&src, "arm64")?;
    }
    let actual = sha256_file_hex(&src)?;
    if pinned["binarySha256"].as_str() != Some(actual.as_str()) {
        return Err(format!("{} is not the pinned version: SHA-256 {actual}", src.display()));
    }
    copy_regular_file(&src, &resources_dst.join(LINUX_GUEST_DRIVER), 0o644)?;
    Ok(true)
}

/// Where [`bundle_macos_helpers`] takes its parts from.
#[derive(Debug, Clone, Copy)]
pub struct MacHelperSources<'a> {
    /// Repository root holding `build/`.
    pub repo_root: &'a Path,
    /// The built `aiden-desktop`; `aiden-pty` is beside it.
    pub app_binary: &'a Path,
    /// The built browser engine app.
    pub browser_engine: &'a Path,
    /// Fail without the browser engine.
    pub require_browser_engine: bool,
    /// Go on without a vendored app (`CuaDriver.app`, `lume.app`) that was never fetched.
    pub allow_missing_vendor_apps: bool,
}

/// Copy and verify all required macOS helpers into `<app>/Contents/Helpers/` (and place
/// `aiden-imcp-launcher` beside `Contents/MacOS/aiden-desktop` as well for Rust lookup parity).
pub fn bundle_macos_helpers(
    from: MacHelperSources<'_>,
    app_bundle: &Path,
    arch: &str,
    verify_binary_format: bool,
) -> Result<Vec<PathBuf>, String> {
    let MacHelperSources { repo_root, app_binary, browser_engine: browser_src, .. } = from;
    let helpers_dir = app_bundle.join("Contents").join("Helpers");
    let macos_dir = app_bundle.join("Contents").join("MacOS");
    std::fs::create_dir_all(&helpers_dir).map_err(|e| format!("create {}: {e}", helpers_dir.display()))?;
    let mut bundled = Vec::new();

    for name in MACOS_MINIMAL_HELPERS {
        let src = helper_source(repo_root, app_binary, name);
        if !src.exists() {
            return Err(format!("missing built macOS helper artifact: {} (see rust/PACKAGING.md)", src.display()));
        }
        if verify_binary_format {
            verify_macho_arch(&src, arch)?;
        }
        let dst = helpers_dir.join(name);
        copy_regular_file(&src, &dst, 0o755)?;
        bundled.push(dst);

        // `aiden-mcp` / `aiden-chat-orchestration` / `bots/routine_events.rs` also resolve
        // `aiden-imcp-launcher` beside the desktop executable (`Contents/MacOS/aiden-imcp-launcher`).
        if name == "aiden-imcp-launcher" {
            let sibling = macos_dir.join(name);
            copy_regular_file(&src, &sibling, 0o755)?;
            bundled.push(sibling);
        }
    }

    for bundle_name in MACOS_SIGNED_HELPER_APPS {
        let src = repo_root.join("build").join("native").join(bundle_name);
        if !src.is_dir() {
            return Err(format!(
                "missing built macOS helper bundle: {} (build with existing scripts/build-*-helper.mjs first)",
                src.display()
            ));
        }
        let dst = helpers_dir.join(bundle_name);
        copy_dir_tree_preserving_internal_symlinks(&src, &dst, &[])?;
        bundled.push(dst);
    }

    for (rel_src, bundle_name) in MACOS_PINNED_VENDOR_APPS {
        let src = repo_root.join(rel_src);
        if !src.is_dir() {
            if from.allow_missing_vendor_apps {
                continue;
            }
            return Err(format!("missing vendored macOS bundle: {} (run existing vendor script first)", src.display()));
        }
        let dst = helpers_dir.join(bundle_name);
        copy_dir_tree_preserving_internal_symlinks(&src, &dst, &[])?;
        bundled.push(dst);
    }

    if browser_src.is_dir() {
        let dst = app_bundle.join("Contents").join("Frameworks").join(MACOS_BROWSER_ENGINE_APP);
        copy_dir_tree_preserving_internal_symlinks(browser_src, &dst, &[])?;
        bundled.push(dst);
    } else if from.require_browser_engine {
        return Err(format!(
            "missing browser engine sidecar: {} (build with `cargo xtask build-browser-engine --release`)",
            browser_src.display()
        ));
    } else {
        eprintln!(
            "warning: this app has no browser: no browser engine at {} (build it with \
             `cargo xtask build-browser-engine --release`)",
            browser_src.display()
        );
    }

    Ok(bundled)
}

/// Required native speech engine libraries (`aiden-voice-native/src/library.rs`) for `(platform, arch)`.
/// Returns `(package_dir_name, primary_library_filename, target_arch)`.
pub fn required_speech_packages(platform: &str, arch: &str) -> Vec<(&'static str, &'static str, &'static str)> {
    match (platform, arch) {
        ("macos", "arm64") => vec![
            ("@transcribe-cpp/darwin-arm64-metal", "libtranscribe.dylib", "arm64"),
            ("sherpa-onnx-darwin-arm64", "libsherpa-onnx-c-api.dylib", "arm64"),
        ],
        ("macos", "x64") => vec![("sherpa-onnx-darwin-x64", "libsherpa-onnx-c-api.dylib", "x64")],
        ("macos", "universal") => vec![
            ("@transcribe-cpp/darwin-arm64-metal", "libtranscribe.dylib", "arm64"),
            ("sherpa-onnx-darwin-arm64", "libsherpa-onnx-c-api.dylib", "arm64"),
            ("sherpa-onnx-darwin-x64", "libsherpa-onnx-c-api.dylib", "x64"),
        ],
        ("linux", "x64") => vec![
            ("@transcribe-cpp/linux-x64-cpu-vulkan", "libtranscribe.so", "x64"),
            ("sherpa-onnx-linux-x64", "libsherpa-onnx-c-api.so", "x64"),
        ],
        ("linux", "arm64") => vec![
            ("@transcribe-cpp/linux-arm64-cpu-vulkan", "libtranscribe.so", "arm64"),
            ("sherpa-onnx-linux-arm64", "libsherpa-onnx-c-api.so", "arm64"),
        ],
        _ => Vec::new(),
    }
}

/// Copy required `transcribe.cpp` and `sherpa-onnx` native speech libraries from
/// `speech_packages_dir` (default `<repo_root>/node_modules`) into `<resources_dst>/<pkg>/`,
/// matching `aiden-voice-native/src/library.rs` packaged lookup paths.
pub fn copy_speech_libraries(
    speech_packages_dir: &Path,
    resources_dst: &Path,
    platform: &str,
    arch: &str,
    verify_binary_format: bool,
) -> Result<Vec<PathBuf>, String> {
    let required = required_speech_packages(platform, arch);
    let mut copied = Vec::new();
    for (pkg_name, primary_lib, slice_arch) in required {
        let pkg_src = speech_packages_dir.join(pkg_name);
        let primary_src = pkg_src.join(primary_lib);
        if !primary_src.is_file() {
            return Err(format!(
                "missing required native speech library: {} (install dependencies or pass --speech-packages-dir)",
                primary_src.display()
            ));
        }
        if verify_binary_format {
            if platform == "macos" {
                verify_macho_arch(&primary_src, slice_arch)?;
            } else {
                verify_elf_arch(&primary_src, slice_arch)?;
            }
        }
        let pkg_dst = resources_dst.join(pkg_name);
        std::fs::create_dir_all(&pkg_dst).map_err(|e| format!("create {}: {e}", pkg_dst.display()))?;
        set_unix_mode(&pkg_dst, 0o755)?;

        let primary_dst = pkg_dst.join(primary_lib);
        copy_regular_file(&primary_src, &primary_dst, 0o755)?;
        copied.push(primary_dst);

        // Copy sibling runtime shared libraries (e.g. libonnxruntime.*, libggml.*) from the package dir.
        let read_dir = std::fs::read_dir(&pkg_src).map_err(|e| format!("read_dir {}: {e}", pkg_src.display()))?;
        let mut entries: Vec<PathBuf> = read_dir.filter_map(|e| e.ok().map(|d| d.path())).collect();
        entries.sort();
        for path in entries {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
            if name == primary_lib {
                continue;
            }
            let is_shared_lib = if platform == "macos" {
                name.ends_with(".dylib")
            } else {
                name.ends_with(".so") || name.contains(".so.")
            };
            if !is_shared_lib {
                continue;
            }
            let meta = std::fs::symlink_metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            if !meta.file_type().is_file() || meta.file_type().is_symlink() {
                continue;
            }
            if verify_binary_format {
                if platform == "macos" {
                    verify_macho_arch(&path, slice_arch)?;
                } else {
                    verify_elf_arch(&path, slice_arch)?;
                }
            }
            let dst = pkg_dst.join(name);
            copy_regular_file(&path, &dst, 0o755)?;
            copied.push(dst);
        }
    }
    Ok(copied)
}

/// Copy and verify all required Linux helpers into `<install_root>/Helpers/` (plus a sibling copy
/// of `aiden-global-shortcuts-portal` beside `<install_root>/aiden-agent` for Rust `dictation.rs`).
pub fn bundle_linux_helpers(
    repo_root: &Path,
    app_binary: &Path,
    install_root: &Path,
    arch: &str,
    verify_binary_format: bool,
) -> Result<Vec<PathBuf>, String> {
    let helpers_dir = install_root.join("Helpers");
    std::fs::create_dir_all(&helpers_dir).map_err(|e| format!("create {}: {e}", helpers_dir.display()))?;
    let mut bundled = Vec::new();

    for name in LINUX_REQUIRED_HELPERS {
        let src = helper_source(repo_root, app_binary, name);
        if !src.exists() {
            return Err(format!("missing built Linux helper artifact: {} (see rust/PACKAGING.md)", src.display()));
        }
        if verify_binary_format {
            verify_elf_arch(&src, arch)?;
        }
        let dst = helpers_dir.join(name);
        copy_regular_file(&src, &dst, 0o755)?;
        bundled.push(dst);

        // `dictation.rs` resolves `aiden-global-shortcuts-portal` beside the running executable.
        if name == "aiden-global-shortcuts-portal" {
            let sibling = install_root.join(name);
            copy_regular_file(&src, &sibling, 0o755)?;
            bundled.push(sibling);
        }
    }

    let install_script_src = repo_root.join("scripts").join("aiden-package-install.sh");
    if !install_script_src.is_file() {
        return Err(format!("missing Linux package install helper: {}", install_script_src.display()));
    }
    let install_script_dst = helpers_dir.join(LINUX_PACKAGE_INSTALL_HELPER_NAME);
    copy_regular_file(&install_script_src, &install_script_dst, 0o755)?;
    bundled.push(install_script_dst);

    Ok(bundled)
}
