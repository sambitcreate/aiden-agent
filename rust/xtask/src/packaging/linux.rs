//! Linux AppImage, DEB, and RPM packaging pipeline, deterministic payload inventory, and update
//! feed generation (`latest-linux.yml` / `latest-linux-arm64.yml`).
//!
//! Packaging never downloads `appimagetool` or any other tool from the network; callers must supply
//! preinstalled tool paths when building final archives, or run in stage-only mode.

use std::path::{Path, PathBuf};

use serde::Serialize;
use walkdir::WalkDir;

use crate::model_snapshot::validate_models_dev_snapshot;

use super::helpers::{bundle_linux_helpers, copy_shared_resources, copy_speech_libraries, verify_elf_arch};
use super::{
    AIDEN_APP_NAME, AIDEN_BUNDLE_ID, AIDEN_PACKAGE_NAME, CommandRunner, app_update_yml_contents,
    audit_staged_tree_with_options, copy_dir_tree, copy_regular_file, is_stable_release_version, set_unix_mode,
    sha256_file_hex, sha512_base64_and_size, validate_package_version_reconciled, write_sha256sums,
};

/// Linux package formats published by Aiden.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LinuxPackageFormat {
    /// Type-2 AppImage.
    AppImage,
    /// Debian/Ubuntu `.deb`.
    Deb,
    /// Fedora/RHEL `.rpm`.
    Rpm,
}

impl LinuxPackageFormat {
    /// Value written into `resources/package-type` (`aiden-updater::linux` / `linux_package`).
    pub const fn package_type_str(self) -> &'static str {
        match self {
            Self::AppImage => "appimage",
            Self::Deb => "deb",
            Self::Rpm => "rpm",
        }
    }

    /// Canonical release asset filename matching `aiden-updater::feed::linux_update_asset_names`.
    pub fn asset_filename(self, arch: &str, version: &str) -> String {
        let x64 = arch == "x64";
        match self {
            Self::AppImage => format!("Aiden-Agent-{version}-{}-linux.AppImage", if x64 { "x86_64" } else { "arm64" }),
            Self::Deb => format!("Aiden-Agent-{version}-{}-linux.deb", if x64 { "amd64" } else { "arm64" }),
            Self::Rpm => format!("Aiden-Agent-{version}-{}-linux.rpm", if x64 { "x86_64" } else { "aarch64" }),
        }
    }
}

/// Configuration for staging and packaging Linux `aiden-desktop` artifacts.
#[derive(Debug, Clone)]
pub struct LinuxPackageConfig {
    /// Release version (`major.minor.patch`).
    pub version: String,
    /// Target architecture (`x64` or `arm64`).
    pub arch: String,
    /// Formats to stage/package.
    pub formats: Vec<LinuxPackageFormat>,
    /// Path to the built Linux `aiden-desktop` binary.
    pub binary_path: PathBuf,
    /// Repository root containing `resources/`, `build/`, and `scripts/`.
    pub repo_root: PathBuf,
    /// Output directory.
    pub output_dir: PathBuf,
    /// Embed `resources/app-update.yml` and emit `latest-linux*.yml` when all 3 formats are built.
    pub enable_auto_updates: bool,
    /// Distribution build flag.
    pub distribution: bool,
    /// Directory containing `@transcribe-cpp/*` and `sherpa-onnx-*` packages (default `<repo_root>/node_modules`).
    pub speech_packages_dir: PathBuf,
    /// Verify ELF architecture headers on desktop, helper, and speech binaries (disable only for synthetic fixtures).
    pub verify_binary_format: bool,
    /// Verify `--version` matches `rust/Cargo.toml` and `<binary> --version` (disable only for synthetic fixtures).
    pub verify_binary_version: bool,
    /// Invoke `appimagetool` / `dpkg-deb` / `rpmbuild` to produce final artifacts (false = stage only).
    pub build_packages: bool,
    /// Caller-supplied preinstalled `appimagetool` path (never downloaded by packaging).
    pub appimagetool: Option<PathBuf>,
    /// Fixed path to `dpkg-deb`.
    pub dpkg_deb: PathBuf,
    /// Fixed path to `rpmbuild`.
    pub rpmbuild: PathBuf,
}

impl LinuxPackageConfig {
    /// Default fixed system paths for `dpkg-deb` and `rpmbuild`.
    pub fn default_dpkg_deb() -> PathBuf {
        PathBuf::from("/usr/bin/dpkg-deb")
    }
    /// Default fixed system path for `rpmbuild`.
    pub fn default_rpmbuild() -> PathBuf {
        PathBuf::from("/usr/bin/rpmbuild")
    }
}

/// Outputs produced by [`package_linux_release`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxPackageOutputs {
    /// Staged directories per format.
    pub staged_dirs: Vec<(LinuxPackageFormat, PathBuf)>,
    /// Deterministic payload inventory JSON paths per format.
    pub inventories: Vec<(LinuxPackageFormat, PathBuf)>,
    /// Built package files (`AppImage`, `.deb`, `.rpm`).
    pub packages: Vec<(LinuxPackageFormat, PathBuf)>,
    /// Emitted `latest-linux.yml` or `latest-linux-arm64.yml` when all 3 formats built & auto-updates enabled.
    pub update_feed: Option<PathBuf>,
    /// Emitted `SHA256SUMS` path when packages were produced.
    pub sha256sums: Option<PathBuf>,
}

/// Render the `.desktop` entry (`com.sambitcreate.aiden-agent.desktop`).
pub fn render_linux_desktop_entry(exec_line: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName={AIDEN_APP_NAME}\nComment=A desktop AI workspace agent for local and hosted models\nExec={exec_line}\nIcon={AIDEN_PACKAGE_NAME}\nTerminal=false\nCategories=Development;\nStartupWMClass={AIDEN_PACKAGE_NAME}\nMimeType=x-scheme-handler/aiden;\n"
    )
}

/// Render Debian `DEBIAN/control` (`package.json` `build.deb.depends`).
pub fn render_deb_control(version: &str, arch: &str) -> String {
    let deb_arch = if arch == "x64" { "amd64" } else { "arm64" };
    format!(
        "Package: {AIDEN_PACKAGE_NAME}\nVersion: {version}\nSection: devel\nPriority: optional\nArchitecture: {deb_arch}\nMaintainer: Sambit Biswas\nDepends: libgtk-3-0, libnotify4, libnss3, libxss1, libxtst6, xdg-utils, libatspi2.0-0, libuuid1, libsecret-1-0, libasound2t64 (>= 1.0.17) | libasound2 (>= 1.0.17)\nDescription: Private AI workspace agent\n A desktop AI workspace agent for local and hosted models.\n"
    )
}

/// Reject shell/RPM macro metacharacters in `payload_root` before rendering an RPM `.spec` file.
pub fn validate_rpm_payload_path(payload_root: &Path) -> Result<(), String> {
    let raw = payload_root.to_string_lossy();
    if raw.is_empty() || raw.chars().any(|c| matches!(c, '"' | '$' | '`' | '%' | '\n' | '\r' | '\0')) {
        return Err(format!("RPM payload path contains unsupported shell/RPM-macro metacharacters: {raw}"));
    }
    Ok(())
}

fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Render RPM `.spec` (`package.json` `build.rpm.depends`) with POSIX single-quoted paths.
pub fn render_rpm_spec(version: &str, payload_root: &Path) -> String {
    let payload_raw = payload_root.to_string_lossy();
    let payload_dot = shell_single_quote(&format!("{payload_raw}/."));
    let desktop_src = shell_single_quote(&format!("{payload_raw}/../{AIDEN_BUNDLE_ID}.desktop"));
    let icon_src = shell_single_quote(&format!("{payload_raw}/resources/app-icon.png"));
    format!(
        "Name: {AIDEN_PACKAGE_NAME}\nVersion: {version}\nRelease: 1\nSummary: Private AI workspace agent\nLicense: Proprietary\nRequires: gtk3, libnotify, nss, libXScrnSaver, (libXtst or libXtst6), xdg-utils, at-spi2-core, (libuuid or libuuid1), (libsecret or libsecret-1-0), (alsa-lib or libasound2)\nAutoReqProv: no\n\n%description\nA desktop AI workspace agent for local and hosted models.\n\n%install\nrm -rf %{{buildroot}}\nmkdir -p %{{buildroot}}/opt/\"Aiden Agent\" %{{buildroot}}/usr/bin %{{buildroot}}/usr/share/applications %{{buildroot}}/usr/share/icons/hicolor/512x512/apps\ncp -a {payload_dot} %{{buildroot}}/opt/\"Aiden Agent\"/\nln -sf \"/opt/Aiden Agent/{AIDEN_PACKAGE_NAME}\" %{{buildroot}}/usr/bin/{AIDEN_PACKAGE_NAME}\ninstall -m 0644 {desktop_src} %{{buildroot}}/usr/share/applications/{AIDEN_BUNDLE_ID}.desktop\ninstall -m 0644 {icon_src} %{{buildroot}}/usr/share/icons/hicolor/512x512/apps/{AIDEN_PACKAGE_NAME}.png\n\n%files\n%defattr(-,root,root,0755)\n\"/opt/Aiden Agent\"\n/usr/bin/{AIDEN_PACKAGE_NAME}\n/usr/share/applications/{AIDEN_BUNDLE_ID}.desktop\n/usr/share/icons/hicolor/512x512/apps/{AIDEN_PACKAGE_NAME}.png\n"
    )
}

#[derive(Serialize)]
struct InventoryEntry {
    path: String,
    #[serde(rename = "type")]
    kind: &'static str,
    mode: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
}

#[derive(Serialize)]
struct LinuxPayloadInventory {
    #[serde(rename = "schemaVersion")]
    schema_version: u32,
    #[serde(rename = "hashAlgorithm")]
    hash_algorithm: &'static str,
    entries: Vec<InventoryEntry>,
}

/// Compute and write a deterministic schema-v1 payload inventory matching `scripts/linux-payload-inventory.mjs`.
pub fn write_linux_payload_inventory(payload_root: &Path, manifest_path: &Path) -> Result<(), String> {
    let mut entries = Vec::new();
    for entry in WalkDir::new(payload_root).follow_links(false).sort_by_file_name() {
        let entry = entry.map_err(|e| format!("walk {}: {e}", payload_root.display()))?;
        let rel = entry.path().strip_prefix(payload_root).map_err(|e| format!("strip prefix: {e}"))?;
        let rel_path = if rel.as_os_str().is_empty() {
            ".".to_owned()
        } else {
            rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
        };
        let meta = std::fs::symlink_metadata(entry.path()).map_err(|e| format!("{}: {e}", entry.path().display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!("symlink not permitted in Linux payload inventory: {rel_path}"));
        }
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            meta.permissions().mode() & 0o7777
        };
        #[cfg(not(unix))]
        let mode = if meta.is_dir() { 0o755 } else { 0o644 };

        if meta.is_dir() {
            entries.push(InventoryEntry { path: rel_path, kind: "directory", mode, size: None, sha256: None });
        } else if meta.is_file() {
            let hash = sha256_file_hex(entry.path())?;
            entries.push(InventoryEntry {
                path: rel_path,
                kind: "file",
                mode,
                size: Some(meta.len()),
                sha256: Some(hash),
            });
        }
    }
    if entries.len() > 1 {
        entries[1..].sort_by(|a, b| a.path.cmp(&b.path));
    }
    let doc = LinuxPayloadInventory { schema_version: 1, hash_algorithm: "sha256", entries };
    let json = serde_json::to_string_pretty(&doc).map_err(|e| format!("serialize inventory: {e}"))?;
    std::fs::write(manifest_path, format!("{json}\n"))
        .map_err(|e| format!("write {}: {e}", manifest_path.display()))?;
    set_unix_mode(manifest_path, 0o600)?;
    Ok(())
}

fn copy_linux_resources(
    config: &LinuxPackageConfig,
    format: LinuxPackageFormat,
    resources_dst: &Path,
) -> Result<(), String> {
    std::fs::create_dir_all(resources_dst).map_err(|e| format!("create {}: {e}", resources_dst.display()))?;
    set_unix_mode(resources_dst, 0o755)?;
    let resources_src = config.repo_root.join("resources");

    for icon in ["app-icon.png", "app-icon-monochrome.png"] {
        let src = resources_src.join(icon);
        if !src.is_file() {
            return Err(format!("missing Linux icon resource: {}", src.display()));
        }
        copy_regular_file(&src, &resources_dst.join(icon), 0o644)?;
    }

    let catalog_src = resources_src.join("model-capabilities.json");
    let catalog_text =
        std::fs::read_to_string(&catalog_src).map_err(|e| format!("read {}: {e}", catalog_src.display()))?;
    let catalog_json: serde_json::Value =
        serde_json::from_str(&catalog_text).map_err(|e| format!("parse {}: {e}", catalog_src.display()))?;
    validate_models_dev_snapshot(&catalog_json).map_err(|e| format!("invalid model-capabilities.json: {e}"))?;
    copy_regular_file(&catalog_src, &resources_dst.join("model-capabilities.json"), 0o644)?;

    for (rel_dir, skip) in [
        ("generative-ui", &["README.md", ".gitignore"][..]),
        ("design-app-template", &[][..]),
        ("design-board-runner", &["node_modules"][..]),
    ] {
        let src = resources_src.join(rel_dir);
        if !src.is_dir() {
            return Err(format!("missing required Linux resource directory: {}", src.display()));
        }
        copy_dir_tree(&src, &resources_dst.join(rel_dir), skip)?;
    }

    let vad = resources_src.join("speech").join("silero_vad.onnx");
    if !vad.is_file() {
        return Err(format!("missing required Silero VAD model resource: {}", vad.display()));
    }
    copy_regular_file(&vad, &resources_dst.join("speech").join("silero_vad.onnx"), 0o644)?;

    copy_shared_resources(&config.repo_root, resources_dst)?;
    copy_speech_libraries(
        &config.speech_packages_dir,
        resources_dst,
        "linux",
        &config.arch,
        config.verify_binary_format,
    )?;

    // Write `resources/package-type` (`appimage`, `deb`, `rpm`) matching `linux.rs` and `linux_package.rs`.
    let pkg_type = resources_dst.join("package-type");
    std::fs::write(&pkg_type, format!("{}\n", format.package_type_str()))
        .map_err(|e| format!("write {}: {e}", pkg_type.display()))?;
    set_unix_mode(&pkg_type, 0o644)?;

    if config.enable_auto_updates {
        let update_cfg = resources_dst.join("app-update.yml");
        std::fs::write(&update_cfg, app_update_yml_contents())
            .map_err(|e| format!("write {}: {e}", update_cfg.display()))?;
        set_unix_mode(&update_cfg, 0o644)?;
    }
    Ok(())
}

fn populate_install_tree(
    config: &LinuxPackageConfig,
    format: LinuxPackageFormat,
    install_root: &Path,
) -> Result<(), String> {
    std::fs::create_dir_all(install_root).map_err(|e| format!("create {}: {e}", install_root.display()))?;
    set_unix_mode(install_root, 0o755)?;
    // Canonical executable name on Linux is `aiden-agent` (`package.json` `build.linux.executableName`).
    copy_regular_file(&config.binary_path, &install_root.join(AIDEN_PACKAGE_NAME), 0o755)?;
    copy_linux_resources(config, format, &install_root.join("resources"))?;
    bundle_linux_helpers(
        &config.repo_root,
        &config.binary_path,
        install_root,
        &config.arch,
        config.verify_binary_format,
    )?;
    if let Err(problems) = audit_staged_tree_with_options(install_root, true, config.distribution) {
        return Err(format!("Linux payload audit failed ({}):\n{}", format.package_type_str(), problems.join("\n")));
    }
    Ok(())
}

/// Stage Linux payloads (AppImage/DEB/RPM), audit permissions and contents, emit deterministic
/// inventories, optionally build final packages via caller-supplied/system tools, and write
/// `latest-linux*.yml` + `SHA256SUMS`.
pub fn package_linux_release(
    config: &LinuxPackageConfig,
    runner: &dyn CommandRunner,
) -> Result<LinuxPackageOutputs, String> {
    if !is_stable_release_version(&config.version) {
        return Err(format!("invalid release version: {}", config.version));
    }
    if !matches!(config.arch.as_str(), "x64" | "arm64") {
        return Err(format!("unsupported Linux arch: {}", config.arch));
    }
    if config.formats.is_empty() {
        return Err("at least one Linux package format must be requested".to_owned());
    }
    if !config.binary_path.is_file() {
        return Err(format!("missing aiden-desktop binary: {}", config.binary_path.display()));
    }
    if config.verify_binary_format {
        verify_elf_arch(&config.binary_path, &config.arch)?;
    }
    if config.verify_binary_version {
        validate_package_version_reconciled(&config.repo_root, &config.binary_path, &config.version, runner)?;
    }
    if config.enable_auto_updates && config.build_packages {
        let required = [LinuxPackageFormat::AppImage, LinuxPackageFormat::Deb, LinuxPackageFormat::Rpm];
        if !required.iter().all(|req| config.formats.contains(req)) {
            return Err(
                "Linux --enable-auto-updates with --build-packages requires all three formats (appimage, deb, rpm) so latest-linux*.yml pins every asset."
                    .to_owned(),
            );
        }
    }

    std::fs::create_dir_all(&config.output_dir).map_err(|e| format!("create {}: {e}", config.output_dir.display()))?;

    let mut staged_dirs = Vec::new();
    let mut inventories = Vec::new();
    let mut packages = Vec::new();
    let mut checksum_assets = Vec::new();

    for &format in &config.formats {
        match format {
            LinuxPackageFormat::AppImage => {
                let appdir = config.output_dir.join(format!("stage-appimage-{}", config.arch));
                if appdir.exists() {
                    std::fs::remove_dir_all(&appdir).map_err(|e| format!("clean {}: {e}", appdir.display()))?;
                }
                populate_install_tree(config, format, &appdir)?;
                let desktop = appdir.join(format!("{AIDEN_BUNDLE_ID}.desktop"));
                std::fs::write(&desktop, render_linux_desktop_entry(&format!("{AIDEN_PACKAGE_NAME} %U")))
                    .map_err(|e| format!("write {}: {e}", desktop.display()))?;
                set_unix_mode(&desktop, 0o644)?;
                copy_regular_file(
                    &appdir.join("resources").join("app-icon.png"),
                    &appdir.join(format!("{AIDEN_PACKAGE_NAME}.png")),
                    0o644,
                )?;
                let apprun = appdir.join("AppRun");
                std::fs::write(
                    &apprun,
                    format!("#!/bin/sh\nset -eu\nHERE=\"$(dirname \"$(readlink -f \"$0\")\")\"\nexec \"$HERE/{AIDEN_PACKAGE_NAME}\" \"$@\"\n"),
                )
                .map_err(|e| format!("write {}: {e}", apprun.display()))?;
                set_unix_mode(&apprun, 0o755)?;

                let inv_path = config.output_dir.join(format!("inventory-appimage-{}.json", config.arch));
                write_linux_payload_inventory(&appdir, &inv_path)?;
                inventories.push((format, inv_path));
                staged_dirs.push((format, appdir.clone()));

                if config.build_packages {
                    let Some(tool) = config.appimagetool.as_deref() else {
                        return Err(
                            "AppImage creation requires a preinstalled --appimagetool path (packaging never downloads AppImage tools)."
                                .to_owned(),
                        );
                    };
                    let asset_name = format.asset_filename(&config.arch, &config.version);
                    let out_path = config.output_dir.join(&asset_name);
                    let args = vec![appdir.to_string_lossy().into_owned(), out_path.to_string_lossy().into_owned()];
                    let arch_env = if config.arch == "x64" { "x86_64" } else { "aarch64" };
                    let res = runner.run(tool, &args, &[("ARCH".to_owned(), arch_env.to_owned())])?;
                    if res.code != Some(0) {
                        return Err(format!("appimagetool failed (exit {:?})", res.code));
                    }
                    if !out_path.is_file() {
                        return Err(format!(
                            "appimagetool exited 0 without creating expected AppImage: {}",
                            out_path.display()
                        ));
                    }
                    checksum_assets.push(asset_name);
                    packages.push((format, out_path));
                }
            }
            LinuxPackageFormat::Deb => {
                let deb_root = config.output_dir.join(format!("stage-deb-{}", config.arch));
                if deb_root.exists() {
                    std::fs::remove_dir_all(&deb_root).map_err(|e| format!("clean {}: {e}", deb_root.display()))?;
                }
                let opt_dir = deb_root.join("opt").join(AIDEN_APP_NAME);
                populate_install_tree(config, format, &opt_dir)?;

                let debian_dir = deb_root.join("DEBIAN");
                std::fs::create_dir_all(&debian_dir).map_err(|e| format!("create {}: {e}", debian_dir.display()))?;
                set_unix_mode(&debian_dir, 0o755)?;
                let control = debian_dir.join("control");
                std::fs::write(&control, render_deb_control(&config.version, &config.arch))
                    .map_err(|e| format!("write {}: {e}", control.display()))?;
                set_unix_mode(&control, 0o644)?;

                let apps_dir = deb_root.join("usr").join("share").join("applications");
                std::fs::create_dir_all(&apps_dir).map_err(|e| format!("create {}: {e}", apps_dir.display()))?;
                let desktop = apps_dir.join(format!("{AIDEN_BUNDLE_ID}.desktop"));
                std::fs::write(
                    &desktop,
                    render_linux_desktop_entry(&format!("\"/opt/{AIDEN_APP_NAME}/{AIDEN_PACKAGE_NAME}\" %U")),
                )
                .map_err(|e| format!("write {}: {e}", desktop.display()))?;
                set_unix_mode(&desktop, 0o644)?;

                let icons_dir = deb_root.join("usr/share/icons/hicolor/512x512/apps");
                copy_regular_file(
                    &opt_dir.join("resources").join("app-icon.png"),
                    &icons_dir.join(format!("{AIDEN_PACKAGE_NAME}.png")),
                    0o644,
                )?;

                let bin_dir = deb_root.join("usr").join("bin");
                std::fs::create_dir_all(&bin_dir).map_err(|e| format!("create {}: {e}", bin_dir.display()))?;
                let launcher = bin_dir.join(AIDEN_PACKAGE_NAME);
                std::fs::write(
                    &launcher,
                    format!("#!/bin/sh\nexec \"/opt/{AIDEN_APP_NAME}/{AIDEN_PACKAGE_NAME}\" \"$@\"\n"),
                )
                .map_err(|e| format!("write {}: {e}", launcher.display()))?;
                set_unix_mode(&launcher, 0o755)?;

                let inv_path = config.output_dir.join(format!("inventory-deb-{}.json", config.arch));
                write_linux_payload_inventory(&opt_dir, &inv_path)?;
                inventories.push((format, inv_path));
                staged_dirs.push((format, deb_root.clone()));

                if config.build_packages {
                    let asset_name = format.asset_filename(&config.arch, &config.version);
                    let out_path = config.output_dir.join(&asset_name);
                    let args = vec![
                        "--root-owner-group".to_owned(),
                        "--build".to_owned(),
                        deb_root.to_string_lossy().into_owned(),
                        out_path.to_string_lossy().into_owned(),
                    ];
                    let res = runner.run(&config.dpkg_deb, &args, &[])?;
                    if res.code != Some(0) {
                        return Err(format!("dpkg-deb failed (exit {:?})", res.code));
                    }
                    if !out_path.is_file() {
                        return Err(format!("dpkg-deb exited 0 without creating expected DEB: {}", out_path.display()));
                    }
                    checksum_assets.push(asset_name);
                    packages.push((format, out_path));
                }
            }
            LinuxPackageFormat::Rpm => {
                let rpm_stage = config.output_dir.join(format!("stage-rpm-{}", config.arch));
                if rpm_stage.exists() {
                    std::fs::remove_dir_all(&rpm_stage).map_err(|e| format!("clean {}: {e}", rpm_stage.display()))?;
                }
                let payload = rpm_stage.join("payload");
                populate_install_tree(config, format, &payload)?;

                let desktop = rpm_stage.join(format!("{AIDEN_BUNDLE_ID}.desktop"));
                std::fs::write(
                    &desktop,
                    render_linux_desktop_entry(&format!("\"/opt/{AIDEN_APP_NAME}/{AIDEN_PACKAGE_NAME}\" %U")),
                )
                .map_err(|e| format!("write {}: {e}", desktop.display()))?;
                set_unix_mode(&desktop, 0o644)?;

                let spec = rpm_stage.join(format!("{AIDEN_PACKAGE_NAME}.spec"));
                validate_rpm_payload_path(&payload)?;
                std::fs::write(&spec, render_rpm_spec(&config.version, &payload))
                    .map_err(|e| format!("write {}: {e}", spec.display()))?;
                set_unix_mode(&spec, 0o644)?;

                let inv_path = config.output_dir.join(format!("inventory-rpm-{}.json", config.arch));
                write_linux_payload_inventory(&payload, &inv_path)?;
                inventories.push((format, inv_path));
                staged_dirs.push((format, rpm_stage.clone()));

                if config.build_packages {
                    let asset_name = format.asset_filename(&config.arch, &config.version);
                    let rpm_arch = if config.arch == "x64" { "x86_64" } else { "aarch64" };
                    let topdir = rpm_stage.join("rpmbuild");
                    let args = vec![
                        "-bb".to_owned(),
                        "--define".to_owned(),
                        format!("_topdir {}", topdir.display()),
                        "--target".to_owned(),
                        rpm_arch.to_owned(),
                        spec.to_string_lossy().into_owned(),
                    ];
                    let res = runner.run(&config.rpmbuild, &args, &[])?;
                    if res.code != Some(0) {
                        return Err(format!("rpmbuild failed (exit {:?})", res.code));
                    }
                    let out_path = config.output_dir.join(&asset_name);
                    let built_rpm = topdir
                        .join("RPMS")
                        .join(rpm_arch)
                        .join(format!("{AIDEN_PACKAGE_NAME}-{}-1.{rpm_arch}.rpm", config.version));
                    if built_rpm.is_file() {
                        copy_regular_file(&built_rpm, &out_path, 0o644)?;
                    }
                    if !out_path.is_file() {
                        return Err(format!(
                            "rpmbuild exited 0 without producing expected RPM at {} or {}",
                            built_rpm.display(),
                            out_path.display()
                        ));
                    }
                    checksum_assets.push(asset_name);
                    packages.push((format, out_path));
                }
            }
        }
    }

    // Write `latest-linux.yml` or `latest-linux-arm64.yml` in the exact byte format expected by
    // `aiden-updater::feed::prepare_linux_update_feed` when all 3 formats are built.
    let update_feed = if config.enable_auto_updates && config.build_packages {
        let required = [LinuxPackageFormat::AppImage, LinuxPackageFormat::Deb, LinuxPackageFormat::Rpm];
        if !required.iter().all(|f| packages.iter().any(|(pf, _)| pf == f)) {
            return Err("cannot emit Linux update feed: not all required package formats were produced".to_owned());
        }
        let mut body = format!("version: {}\nfiles:\n", config.version);
        let mut appimage_pair: Option<(String, String)> = None;
        for f in required {
            let name = f.asset_filename(&config.arch, &config.version);
            let (sha512, size) = sha512_base64_and_size(&config.output_dir.join(&name))?;
            if f == LinuxPackageFormat::AppImage {
                appimage_pair = Some((name.clone(), sha512.clone()));
            }
            body.push_str(&format!("  - url: {name}\n    sha512: {sha512}\n    size: {size}\n"));
        }
        if let Some((ai_name, ai_sha)) = appimage_pair {
            body.push_str(&format!("path: {ai_name}\nsha512: {ai_sha}\n"));
        }
        let feed_name = if config.arch == "x64" { "latest-linux.yml" } else { "latest-linux-arm64.yml" };
        let feed_path = config.output_dir.join(feed_name);
        std::fs::write(&feed_path, body).map_err(|e| format!("write {}: {e}", feed_path.display()))?;
        checksum_assets.push(feed_name.to_owned());
        Some(feed_path)
    } else {
        None
    };

    let sha256sums =
        if checksum_assets.is_empty() { None } else { Some(write_sha256sums(&config.output_dir, &checksum_assets)?) };

    Ok(LinuxPackageOutputs { staged_dirs, inventories, packages, update_feed, sha256sums })
}
