//! macOS `.app`, `.zip`, `.dmg`, and `latest-mac.yml` packaging pipeline for `aiden-desktop`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::model_snapshot::validate_models_dev_snapshot;

use super::audit::{
    DEFAULT_MAX_EH_FRAME_BYTES, audit_cargo_config_file, audit_macos_binary_otool, verify_binary_unwind_check,
};
use super::helpers::{bundle_macos_helpers, copy_speech_libraries, verify_elf_arch, verify_macho_arch};
use super::signing::{
    LINUX_GUEST_DRIVER, VendorPins, assert_developer_id_signing_identity, check_macos_release_preflight,
    notarize_and_staple_macos, sign_macos_bundle_with_pins,
};
use super::{
    AIDEN_APP_NAME, AIDEN_BUNDLE_ID, AIDEN_SIGNING_TEAM_ID, CommandRunner, app_update_yml_contents,
    audit_staged_tree_with_options, copy_dir_tree, copy_regular_file, is_stable_release_version, set_unix_mode,
    sha512_base64_and_size, validate_package_version_reconciled, write_sha256sums,
};

const DITTO_BIN: &str = "/usr/bin/ditto";
const HDIUTIL_BIN: &str = "/usr/bin/hdiutil";

/// Configuration for staging and packaging a macOS `aiden-desktop` distribution.
#[derive(Debug, Clone)]
pub struct MacPackageConfig {
    /// Release version (`major.minor.patch`).
    pub version: String,
    /// Target architecture (`arm64`, `x64`, `universal`).
    pub arch: String,
    /// Path to the built `aiden-desktop` binary.
    pub binary_path: PathBuf,
    /// Repository root containing `resources/`, `build/`, and `scripts/`.
    pub repo_root: PathBuf,
    /// Output directory where `Aiden Agent.app`, archives, `latest-mac.yml`, and `SHA256SUMS` are written.
    pub output_dir: PathBuf,
    /// Embed `Contents/Resources/app-update.yml` and emit `latest-mac.yml`.
    pub enable_auto_updates: bool,
    /// Distribution build flag (explicitly opted into by release builds; never enables secrets silently).
    pub distribution: bool,
    /// Path to directory holding `@transcribe-cpp/*` and `sherpa-onnx-*` packages (defaults to `<repo_root>/node_modules`).
    pub speech_packages_dir: PathBuf,
    /// Require `rust/target/Aiden Browser Engine.app` to exist.
    pub require_browser_engine: bool,
    /// Verify Mach-O headers on desktop, helper, and speech binaries (disable only for synthetic unit fixtures).
    pub verify_binary_format: bool,
    /// Verify `--version` matches `rust/Cargo.toml` and `<binary> --version` (disable only for synthetic fixtures).
    pub verify_binary_version: bool,
    /// Host OS name passed to [`check_macos_release_preflight`] (`"macos"` on macOS hosts).
    pub host_platform: String,
    /// Pinned vendor SHA-256/size/signature expectations (`VendorPins::production()` in CLI).
    pub vendor_pins: VendorPins,
    /// Optional Developer ID Application signing identity (required when `distribution || enable_auto_updates`).
    pub signing_identity: Option<String>,
    /// Optional notarization credentials environment (required when `distribution || enable_auto_updates`).
    pub notarization_env: Option<BTreeMap<String, String>>,
    /// Create `.zip` and `.dmg` release archives via `/usr/bin/ditto` and `/usr/bin/hdiutil`.
    pub create_archives: bool,
}

/// Outputs produced by [`package_macos_release`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacPackageOutputs {
    /// Staged `Aiden Agent.app` bundle path.
    pub app_bundle: PathBuf,
    /// Created `.zip` archive path, when `create_archives` is true.
    pub zip_path: Option<PathBuf>,
    /// Created `.dmg` archive path, when `create_archives` is true.
    pub dmg_path: Option<PathBuf>,
    /// Emitted `latest-mac.yml` path, when `enable_auto_updates && create_archives`.
    pub update_feed: Option<PathBuf>,
    /// Emitted `SHA256SUMS` path, when archives were produced.
    pub sha256sums: Option<PathBuf>,
    /// Bundled helper paths recorded during staging.
    pub helpers: Vec<PathBuf>,
}

/// Render `Contents/Info.plist` for `Aiden Agent.app` (`package.json` `build.mac.extendInfo`).
pub fn render_macos_info_plist(version: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>{AIDEN_APP_NAME}</string>
  <key>CFBundleExecutable</key>
  <string>aiden-desktop</string>
  <key>CFBundleIconFile</key>
  <string>app-icon.icns</string>
  <key>CFBundleIdentifier</key>
  <string>{AIDEN_BUNDLE_ID}</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>{AIDEN_APP_NAME}</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>{version}</string>
  <key>CFBundleVersion</key>
  <string>{version}</string>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.developer-tools</string>
  <key>LSMinimumSystemVersion</key>
  <string>14.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSMicrophoneUsageDescription</key>
  <string>Aiden Agent uses the microphone only when you choose voice input or dictation.</string>
  <key>NSAppleEventsUsageDescription</key>
  <string>Aiden Agent pastes dictated text into the app you are typing in.</string>
  <key>NSLocalNetworkUsageDescription</key>
  <string>Aiden Agent finds and connects to your other Macs on this network so you can use their chats and Bots.</string>
  <key>NSBonjourServices</key>
  <array>
    <string>_aiden-agent._tcp</string>
  </array>
  <key>CFBundleURLTypes</key>
  <array>
    <dict>
      <key>CFBundleURLName</key>
      <string>{AIDEN_APP_NAME}</string>
      <key>CFBundleURLSchemes</key>
      <array>
        <string>aiden</string>
      </array>
    </dict>
  </array>
</dict>
</plist>
"#
    )
}

/// Canonical macOS release archive filenames (`package.json` `build.mac.artifactName` / `build.dmg.artifactName`).
pub fn macos_zip_filename(version: &str, arch: &str) -> String {
    format!("Aiden-Agent-{version}-{arch}-mac.zip")
}

/// Canonical macOS DMG filename.
pub fn macos_dmg_filename(version: &str, arch: &str) -> String {
    format!("Aiden-Agent-Beta-{version}-{arch}.dmg")
}

fn copy_macos_resources(config: &MacPackageConfig, resources_dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(resources_dst).map_err(|e| format!("create {}: {e}", resources_dst.display()))?;
    set_unix_mode(resources_dst, 0o755)?;
    let resources_src = config.repo_root.join("resources");

    for icon in ["app-icon.icns", "app-icon.png", "app-icon-monochrome.png"] {
        let src = resources_src.join(icon);
        if !src.is_file() {
            return Err(format!("missing macOS icon resource: {}", src.display()));
        }
        copy_regular_file(&src, &resources_dst.join(icon), 0o644)?;
    }

    // Validate model-capabilities.json offline before bundling (AGENTS.md manual-only rule).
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
            return Err(format!("missing required macOS resource directory: {}", src.display()));
        }
        copy_dir_tree(&src, &resources_dst.join(rel_dir), skip)?;
    }

    let vad = resources_src.join("speech").join("silero_vad.onnx");
    if !vad.is_file() {
        return Err(format!("missing required Silero VAD model resource: {}", vad.display()));
    }
    copy_regular_file(&vad, &resources_dst.join("speech").join("silero_vad.onnx"), 0o644)?;

    copy_speech_libraries(
        &config.speech_packages_dir,
        resources_dst,
        "macos",
        &config.arch,
        config.verify_binary_format,
    )?;

    // The Linux `cua-driver` Aiden puts into a Bot computer, with its provenance file.
    for (from, rel) in [
        ("computer-use/cua-driver-artifact.json", "computer-use/cua-driver-artifact.json"),
        ("computer-use/LICENSE.cua-driver.md", "computer-use/LICENSE.cua-driver.md"),
        ("bot-computers/lume-artifact.json", "bot-computers/lume-artifact.json"),
        ("bot-computers/LICENSE.lume.md", "bot-computers/LICENSE.lume.md"),
        ("computer-use/cua-driver-linux-arm64-artifact.json", "bot-computers/cua-driver-linux-arm64-artifact.json"),
    ] {
        let src = resources_src.join(from);
        if !src.is_file() {
            return Err(format!("missing required macOS provenance/license resource: {}", src.display()));
        }
        copy_regular_file(&src, &resources_dst.join(rel), 0o644)?;
    }

    let guest_src = config.repo_root.join("build/computer-use/cua-driver-linux-arm64/cua-driver");
    if !guest_src.is_file() {
        return Err(format!(
            "missing vendored Linux guest cua-driver: {} (run existing vendor script first)",
            guest_src.display()
        ));
    }
    if config.verify_binary_format {
        verify_elf_arch(&guest_src, "arm64")?;
    }
    copy_regular_file(&guest_src, &resources_dst.join(LINUX_GUEST_DRIVER), 0o755)?;

    if config.enable_auto_updates {
        let update_cfg = resources_dst.join("app-update.yml");
        std::fs::write(&update_cfg, app_update_yml_contents())
            .map_err(|e| format!("write {}: {e}", update_cfg.display()))?;
        set_unix_mode(&update_cfg, 0o644)?;
    }
    Ok(())
}

/// Stage a deterministic `Aiden Agent.app` bundle, bundle helpers, audit for forbidden files/perms,
/// optionally codesign, archive `.zip` + `.dmg`, notarize/staple, and emit `latest-mac.yml` + `SHA256SUMS`.
pub fn package_macos_release(
    config: &MacPackageConfig,
    runner: &dyn CommandRunner,
) -> Result<MacPackageOutputs, String> {
    if !is_stable_release_version(&config.version) {
        return Err(format!("invalid release version: {}", config.version));
    }
    if !matches!(config.arch.as_str(), "arm64" | "x64" | "universal") {
        return Err(format!("unsupported macOS arch: {}", config.arch));
    }
    if !config.binary_path.is_file() {
        return Err(format!("missing aiden-desktop binary: {}", config.binary_path.display()));
    }
    // W4-4: mandatory Cargo env audit (MACOSX_DEPLOYMENT_TARGET >= 13.0, FTS5/JSON1 preserved).
    audit_cargo_config_file(&config.repo_root)?;
    if config.verify_binary_format {
        verify_macho_arch(&config.binary_path, &config.arch)?;
        // W4-4: mandatory Mach-O chained-fixups and __eh_frame budget audit.
        audit_macos_binary_otool(&config.binary_path, Some(DEFAULT_MAX_EH_FRAME_BYTES), runner)?;
    }
    if config.verify_binary_version {
        validate_package_version_reconciled(&config.repo_root, &config.binary_path, &config.version, runner)?;
    }
    // W4-4: mandatory W1-5 `--unwind-check` gate on every packaged binary before staging/signing.
    verify_binary_unwind_check(&config.binary_path, runner)?;

    // Distribution and auto-update releases fail closed unless Developer ID signing + Apple
    // notarization credentials and preflight checks all pass (`scripts/check-macos-release.mjs`).
    let require_signed_notarized = config.distribution || config.enable_auto_updates;
    if require_signed_notarized {
        let identity = config.signing_identity.as_deref().ok_or_else(|| {
            "macOS --distribution / --enable-auto-updates requires --sign-identity with a Developer ID Application certificate."
                .to_owned()
        })?;
        assert_developer_id_signing_identity(identity, AIDEN_SIGNING_TEAM_ID)?;
        let notary_env = config.notarization_env.as_ref().ok_or_else(|| {
            "macOS --distribution / --enable-auto-updates requires Apple notarization credentials (--notarize-*)."
                .to_owned()
        })?;
        let _preflight = check_macos_release_preflight(&config.host_platform, notary_env, runner)?;
        if config.enable_auto_updates && !config.create_archives {
            return Err(
                "macOS --enable-auto-updates requires --archives so signed, notarized ZIP and latest-mac.yml are emitted."
                    .to_owned(),
            );
        }
    } else if config.notarization_env.is_some() && config.signing_identity.is_none() {
        return Err("macOS notarization requires --sign-identity.".to_owned());
    }

    std::fs::create_dir_all(&config.output_dir).map_err(|e| format!("create {}: {e}", config.output_dir.display()))?;
    let app_bundle = config.output_dir.join(format!("{AIDEN_APP_NAME}.app"));
    if app_bundle.exists() {
        std::fs::remove_dir_all(&app_bundle).map_err(|e| format!("clean {}: {e}", app_bundle.display()))?;
    }

    let contents = app_bundle.join("Contents");
    let macos_dir = contents.join("MacOS");
    let resources_dir = contents.join("Resources");
    std::fs::create_dir_all(&macos_dir).map_err(|e| format!("create {}: {e}", macos_dir.display()))?;
    set_unix_mode(&app_bundle, 0o755)?;
    set_unix_mode(&contents, 0o755)?;
    set_unix_mode(&macos_dir, 0o755)?;

    copy_regular_file(&config.binary_path, &macos_dir.join("aiden-desktop"), 0o755)?;
    let info_plist = contents.join("Info.plist");
    std::fs::write(&info_plist, render_macos_info_plist(&config.version))
        .map_err(|e| format!("write {}: {e}", info_plist.display()))?;
    set_unix_mode(&info_plist, 0o644)?;

    copy_macos_resources(config, &resources_dir)?;
    let helpers = bundle_macos_helpers(
        &config.repo_root,
        &config.binary_path,
        &app_bundle,
        &config.arch,
        config.require_browser_engine,
        config.verify_binary_format,
    )?;

    if let Err(problems) = audit_staged_tree_with_options(&app_bundle, false, config.distribution) {
        return Err(format!("macOS bundle audit failed:\n{}", problems.join("\n")));
    }

    if let Some(identity) = config.signing_identity.as_deref() {
        sign_macos_bundle_with_pins(
            &config.repo_root,
            &app_bundle,
            identity,
            require_signed_notarized,
            &config.vendor_pins,
            runner,
        )?;
    }

    // Notarize and staple `Aiden Agent.app` via a temporary submission ZIP BEFORE creating the
    // final release ZIP and DMG so both shipped archives contain the stapled notarization ticket
    // and pass the updater's own `xcrun stapler validate` check.
    if let Some(notary_env) = config.notarization_env.as_ref() {
        let submission_zip = config.output_dir.join(".notarize-submission.zip");
        if submission_zip.exists() {
            let _rm = std::fs::remove_file(&submission_zip);
        }
        let sub_args = vec![
            "-c".to_owned(),
            "-k".to_owned(),
            "--norsrc".to_owned(),
            "--noextattr".to_owned(),
            "--keepParent".to_owned(),
            app_bundle.to_string_lossy().into_owned(),
            submission_zip.to_string_lossy().into_owned(),
        ];
        let out = runner.run(Path::new(DITTO_BIN), &sub_args, &[])?;
        if out.code != Some(0) {
            return Err(format!("ditto temporary notarization ZIP failed (exit {:?})", out.code));
        }
        let notary_res = notarize_and_staple_macos(&submission_zip, &app_bundle, &app_bundle, notary_env, runner);
        let _rm = std::fs::remove_file(&submission_zip);
        notary_res?;
    }

    if !config.create_archives {
        return Ok(MacPackageOutputs {
            app_bundle,
            zip_path: None,
            dmg_path: None,
            update_feed: None,
            sha256sums: None,
            helpers,
        });
    }

    let zip_name = macos_zip_filename(&config.version, &config.arch);
    let dmg_name = macos_dmg_filename(&config.version, &config.arch);
    let zip_path = config.output_dir.join(&zip_name);
    let dmg_path = config.output_dir.join(&dmg_name);

    // Use `--norsrc --noextattr` so macOS xattrs (such as `com.apple.provenance` added by codesign)
    // do not emit `__MACOSX/` AppleDouble entries into the update ZIP; stapled notarization tickets
    // live in regular bundle files (`Contents/CodeResources`) and are preserved intact.
    let ditto_args = vec![
        "-c".to_owned(),
        "-k".to_owned(),
        "--norsrc".to_owned(),
        "--noextattr".to_owned(),
        "--keepParent".to_owned(),
        app_bundle.to_string_lossy().into_owned(),
        zip_path.to_string_lossy().into_owned(),
    ];
    let out = runner.run(Path::new(DITTO_BIN), &ditto_args, &[])?;
    if out.code != Some(0) {
        return Err(format!("ditto ZIP archive creation failed (exit {:?})", out.code));
    }
    if !zip_path.is_file() {
        return Err(format!("ditto exited 0 without creating expected ZIP: {}", zip_path.display()));
    }

    let hdiutil_args = vec![
        "create".to_owned(),
        "-volname".to_owned(),
        format!("{AIDEN_APP_NAME} Beta"),
        "-srcfolder".to_owned(),
        app_bundle.to_string_lossy().into_owned(),
        "-ov".to_owned(),
        "-format".to_owned(),
        "UDZO".to_owned(),
        dmg_path.to_string_lossy().into_owned(),
    ];
    let out = runner.run(Path::new(HDIUTIL_BIN), &hdiutil_args, &[])?;
    if out.code != Some(0) {
        return Err(format!("hdiutil DMG creation failed (exit {:?})", out.code));
    }
    if !dmg_path.is_file() {
        return Err(format!("hdiutil exited 0 without creating expected DMG: {}", dmg_path.display()));
    }

    if let Some(notary_env) = config.notarization_env.as_ref() {
        notarize_and_staple_macos(&dmg_path, &dmg_path, &app_bundle, notary_env, runner)?;
    }

    let mut checksum_assets = vec![zip_name.clone(), dmg_name];
    let update_feed = if config.enable_auto_updates {
        let (sha512, size) = sha512_base64_and_size(&zip_path)?;
        let feed_contents = format!(
            "version: {}\nfiles:\n  - url: {zip_name}\n    sha512: {sha512}\n    size: {size}\npath: {zip_name}\nsha512: {sha512}\n",
            config.version
        );
        let feed_path = config.output_dir.join("latest-mac.yml");
        std::fs::write(&feed_path, feed_contents).map_err(|e| format!("write {}: {e}", feed_path.display()))?;
        checksum_assets.push("latest-mac.yml".to_owned());
        Some(feed_path)
    } else {
        None
    };

    let sha256sums = Some(write_sha256sums(&config.output_dir, &checksum_assets)?);
    Ok(MacPackageOutputs {
        app_bundle,
        zip_path: Some(zip_path),
        dmg_path: Some(dmg_path),
        update_feed,
        sha256sums,
        helpers,
    })
}
