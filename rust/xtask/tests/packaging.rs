//! Offline tests for `aiden-xtask` signed packaging, helper bundling, speech library bundling,
//! vendor pin verification, feed/checksum emission, version reconciliation, and secret/permission
//! audits. Uses temp fixtures and injected `CommandRunner` only — never runs real codesign,
//! notarytool, hdiutil, dpkg-deb, rpmbuild, or appimagetool, and never touches the network.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "packaging test fixtures fail loudly")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_xtask::packaging::audit::{
    DEFAULT_MAX_EH_FRAME_BYTES, MACOS_MIN_DEPLOYMENT_TARGET, audit_cargo_config_toml, audit_macos_binary_otool,
    verify_binary_unwind_check,
};
use aiden_xtask::packaging::helpers::{
    LINUX_REQUIRED_HELPERS, MACOS_MINIMAL_HELPERS, MACOS_SIGNED_HELPER_APPS, PTY_HELPER, verify_elf_arch,
    verify_macho_arch,
};
use aiden_xtask::packaging::linux::{LinuxPackageConfig, LinuxPackageFormat, package_linux_release};
use aiden_xtask::packaging::macos::{MacPackageConfig, package_macos_release};
use aiden_xtask::packaging::signing::{
    CUA_DRIVER_HELPER_EXECUTABLE, LUME_ENTITLEMENTS, NotarizationStrategy, VendorPins, assert_developer_id_identity,
    assert_developer_id_signing_identity, check_macos_release_preflight, validate_notarization_credentials,
};
use aiden_xtask::packaging::{
    AIDEN_APP_NAME, AIDEN_PACKAGE_NAME, AIDEN_SIGNING_TEAM_ID, CommandOutput, CommandRunner, app_update_yml_contents,
    audit_macos_bundle_with_vendors, audit_staged_tree, audit_staged_tree_with_options,
    copy_dir_tree_preserving_internal_symlinks, sha256_file_hex, sha512_base64_and_size,
};

struct RecordedCall {
    program: PathBuf,
    args: Vec<String>,
}

struct FakePackagingRunner {
    calls: Mutex<Vec<RecordedCall>>,
    security_stdout: String,
    binary_version: String,
    lume_entitlements_stdout: String,
    stapled_app: AtomicBool,
    skip_rpm_output: AtomicBool,
    fail_unwind_check: bool,
    otool_stdout: String,
    fail_program: Option<String>,
}

impl FakePackagingRunner {
    fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            security_stdout: format!(
                "  1) 0123456789ABCDEF0123456789ABCDEF01234567 \"Developer ID Application: Sambit Biswas ({AIDEN_SIGNING_TEAM_ID})\"\n"
            ),
            binary_version: "1.0.0".into(),
            lume_entitlements_stdout: format!(
                "<plist><dict><key>{}</key><true/><key>{}</key><true/></dict></plist>",
                LUME_ENTITLEMENTS[0], LUME_ENTITLEMENTS[1]
            ),
            stapled_app: AtomicBool::new(false),
            skip_rpm_output: AtomicBool::new(false),
            fail_unwind_check: false,
            otool_stdout:
                "Load command 10\n  cmd LC_DYLD_CHAINED_FIXUPS\nSection\n  sectname __eh_frame\n  size 0x00200000\n"
                    .into(),
            fail_program: None,
        }
    }
}

impl CommandRunner for FakePackagingRunner {
    fn run(&self, program: &Path, args: &[String], _env: &[(String, String)]) -> Result<CommandOutput, String> {
        self.calls.lock().unwrap().push(RecordedCall { program: program.to_path_buf(), args: args.to_vec() });
        if let Some(fail) = &self.fail_program
            && program.to_string_lossy().contains(fail)
        {
            return Ok(CommandOutput { code: Some(1), stdout: String::new(), stderr: "injected failure".into() });
        }
        if args == ["--version"] {
            return Ok(CommandOutput {
                code: Some(0),
                stdout: format!("{}\n", self.binary_version),
                stderr: String::new(),
            });
        }
        if args == ["--unwind-check"] {
            if self.fail_unwind_check {
                return Ok(CommandOutput {
                    code: Some(1),
                    stdout: String::new(),
                    stderr: "aiden: unwind-check failed: dropped=0/34\n".into(),
                });
            }
            return Ok(CommandOutput {
                code: Some(0),
                stdout: "unwind-check ok: 17 frames, 34 drops\n".into(),
                stderr: String::new(),
            });
        }
        match program.to_str() {
            Some("/usr/bin/otool") => {
                return Ok(CommandOutput { code: Some(0), stdout: self.otool_stdout.clone(), stderr: String::new() });
            }
            Some("/usr/bin/security") => {
                return Ok(CommandOutput {
                    code: Some(0),
                    stdout: self.security_stdout.clone(),
                    stderr: String::new(),
                });
            }
            Some("/usr/bin/codesign") if args.first().map(String::as_str) == Some("-d") => {
                return Ok(CommandOutput {
                    code: Some(0),
                    stdout: self.lume_entitlements_stdout.clone(),
                    stderr: String::new(),
                });
            }
            Some("/usr/bin/xcrun") if args.len() >= 3 && args[0] == "stapler" && args[1] == "staple" => {
                if args[2].ends_with(".app") {
                    self.stapled_app.store(true, Ordering::SeqCst);
                }
            }
            Some("/usr/bin/ditto") if args.len() >= 7 && args[0] == "-c" => {
                assert!(args.iter().any(|a| a == "--norsrc"), "ditto must pass --norsrc: {args:?}");
                assert!(args.iter().any(|a| a == "--noextattr"), "ditto must pass --noextattr: {args:?}");
                assert!(
                    !args.iter().any(|a| a == "--sequesterRsrc"),
                    "ditto must NOT pass --sequesterRsrc (emits __MACOSX): {args:?}"
                );
                // Emit distinct bytes before vs after stapling so tests verify final ZIP is post-staple!
                let payload = if self.stapled_app.load(Ordering::SeqCst) {
                    b"PK\x05\x06fake-mac-zip-POST-STAPLE-payload".as_slice()
                } else {
                    b"PK\x05\x06fake-mac-zip-pre-staple-submission".as_slice()
                };
                std::fs::write(args.last().unwrap(), payload).unwrap();
            }
            Some("/usr/bin/hdiutil") if args.len() >= 9 && args[0] == "create" => {
                std::fs::write(&args[8], b"fake-dmg-payload").unwrap();
            }
            Some("/usr/bin/dpkg-deb") if args.len() >= 4 => {
                std::fs::write(&args[3], b"!<arch>\ndebian-binary").unwrap();
            }
            Some("/usr/bin/rpmbuild") if args.len() >= 6 => {
                if !self.skip_rpm_output.load(Ordering::SeqCst) {
                    let topdir = args[2].strip_prefix("_topdir ").unwrap();
                    let rpm_arch = &args[4];
                    let rpm_dir = Path::new(topdir).join("RPMS").join(rpm_arch);
                    std::fs::create_dir_all(&rpm_dir).unwrap();
                    std::fs::write(
                        rpm_dir.join(format!("{AIDEN_PACKAGE_NAME}-1.0.0-1.{rpm_arch}.rpm")),
                        b"\xed\xab\xee\xdb-fake-rpm",
                    )
                    .unwrap();
                }
            }
            Some(p) if p.ends_with("appimagetool") && args.len() >= 2 => {
                let mut ai = b"\x7fELF\x02\x01\x01\x00AI\x02".to_vec();
                ai.extend_from_slice(b"fake-appimage-payload");
                std::fs::write(&args[1], ai).unwrap();
            }
            _ => {}
        }
        Ok(CommandOutput { code: Some(0), stdout: String::new(), stderr: String::new() })
    }
}

fn macho_arm64_bytes() -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&0xfeed_facfu32.to_le_bytes()); // 64-bit LE Mach-O
    b.extend_from_slice(&0x0100_000cu32.to_le_bytes()); // CPU_TYPE_ARM64
    b.extend_from_slice(&[0u8; 24]);
    b
}

fn elf_x64_bytes() -> Vec<u8> {
    let mut b = vec![0u8; 32];
    b[..4].copy_from_slice(b"\x7fELF");
    b[18..20].copy_from_slice(&0x003eu16.to_le_bytes()); // EM_X86_64
    b
}

fn valid_model_catalog_json() -> String {
    let mut providers = serde_json::Map::new();
    for (idx, provider) in
        ["openai", "anthropic", "google", "openrouter", "xai", "groq", "mistral", "deepseek", "together", "fireworks"]
            .iter()
            .enumerate()
    {
        let mut models = serde_json::Map::new();
        for m in 0..10 {
            models.insert(
                format!("{provider}-model-{idx}-{m}"),
                serde_json::json!({
                    "id": format!("{provider}-model-{idx}-{m}"),
                    "name": format!("Model {m}"),
                    "limit": { "context": 128000, "output": 8192 },
                    "cost": { "input": 1.0, "output": 2.0 },
                    "modalities": { "input": ["text"], "output": ["text"] }
                }),
            );
        }
        providers.insert((*provider).to_owned(), serde_json::json!({ "id": provider, "models": models }));
    }
    serde_json::to_string(&serde_json::Value::Object(providers)).unwrap()
}

fn seed_common_repo(root: &Path, workspace_version: &str) {
    let res = root.join("resources");
    std::fs::create_dir_all(res.join("generative-ui")).unwrap();
    std::fs::create_dir_all(res.join("design-app-template")).unwrap();
    std::fs::create_dir_all(res.join("design-board-runner")).unwrap();
    std::fs::create_dir_all(res.join("speech")).unwrap();
    std::fs::create_dir_all(res.join("computer-use")).unwrap();
    std::fs::create_dir_all(res.join("bot-computers")).unwrap();
    std::fs::write(res.join("app-icon.icns"), b"icns").unwrap();
    std::fs::write(res.join("app-icon.png"), b"png").unwrap();
    std::fs::write(res.join("app-icon-monochrome.png"), b"mono").unwrap();
    std::fs::write(res.join("model-capabilities.json"), valid_model_catalog_json()).unwrap();
    std::fs::write(res.join("generative-ui/katex.min.js"), b"/*katex*/").unwrap();
    std::fs::write(res.join("generative-ui/README.md"), b"skip me").unwrap();
    std::fs::write(res.join("design-app-template/package.json"), b"{}").unwrap();
    std::fs::write(res.join("design-app-template/.npmrc"), b"registry=https://registry.npmjs.org/\n").unwrap();
    std::fs::write(res.join("design-board-runner/index.mjs"), b"export {};\n").unwrap();
    std::fs::write(res.join("speech/silero_vad.onnx"), b"onnx").unwrap();
    std::fs::write(res.join("entitlements.mac.plist"), b"<plist><dict/></plist>").unwrap();
    std::fs::write(res.join("entitlements.mac.inherit.plist"), b"<plist><dict/></plist>").unwrap();
    std::fs::write(res.join("entitlements.computer-use.plist"), b"<plist><dict/></plist>").unwrap();
    std::fs::write(res.join("computer-use/cua-driver-artifact.json"), b"{}").unwrap();
    std::fs::write(res.join("computer-use/LICENSE.cua-driver.md"), b"MIT").unwrap();
    std::fs::write(res.join("bot-computers/lume-artifact.json"), b"{}").unwrap();
    std::fs::write(res.join("bot-computers/LICENSE.lume.md"), b"MIT").unwrap();

    let mut driver = elf_x64_bytes();
    driver[18] = 0xb7; // arm64
    let driver_file = root.join("build/computer-use/cua-driver-linux-arm64/cua-driver");
    std::fs::create_dir_all(driver_file.parent().unwrap()).unwrap();
    std::fs::write(&driver_file, &driver).unwrap();
    std::fs::write(
        res.join("computer-use/cua-driver-linux-arm64-artifact.json"),
        serde_json::json!({ "binarySha256": sha256_file_hex(&driver_file).unwrap() }).to_string(),
    )
    .unwrap();
    let viewer = root.join("build/renderer/visual-viewer");
    std::fs::create_dir_all(&viewer).unwrap();
    std::fs::write(viewer.join("viewer.js"), b"/*viewer*/").unwrap();
    std::fs::write(viewer.join("viewer.css"), b"/*viewer*/").unwrap();
    std::fs::write(root.join("THIRD_PARTY_NOTICES.md"), b"notices").unwrap();

    std::fs::create_dir_all(root.join("scripts")).unwrap();
    std::fs::write(root.join("scripts/aiden-package-install.sh"), b"#!/bin/sh\nset -eu\n").unwrap();

    std::fs::create_dir_all(root.join("rust/.cargo")).unwrap();
    std::fs::write(
        root.join("rust/Cargo.toml"),
        format!("[workspace]\n\n[workspace.package]\nversion = \"{workspace_version}\"\n"),
    )
    .unwrap();
    std::fs::write(root.join("rust/THIRD_PARTY_NOTICES.md"), b"Rust notices").unwrap();
    std::fs::write(
        root.join("rust/.cargo/config.toml"),
        "[env]\nMACOSX_DEPLOYMENT_TARGET = { value = \"13.0\", force = false }\nLIBSQLITE3_FLAGS = { value = \"-USQLITE_ENABLE_RTREE -DSQLITE_ENABLE_FTS5 -DSQLITE_ENABLE_JSON1\", force = false }\n",
    )
    .unwrap();
}

fn seed_macos_speech_packages(root: &Path) {
    let nm = root.join("node_modules");
    let transcribe = nm.join("@transcribe-cpp/darwin-arm64-metal");
    let sherpa = nm.join("sherpa-onnx-darwin-arm64");
    std::fs::create_dir_all(&transcribe).unwrap();
    std::fs::create_dir_all(&sherpa).unwrap();
    std::fs::write(transcribe.join("libtranscribe.dylib"), macho_arm64_bytes()).unwrap();
    std::fs::write(sherpa.join("libsherpa-onnx-c-api.dylib"), macho_arm64_bytes()).unwrap();
    std::fs::write(sherpa.join("libonnxruntime.dylib"), macho_arm64_bytes()).unwrap();
}

fn seed_linux_speech_packages(root: &Path) {
    let nm = root.join("node_modules");
    let transcribe = nm.join("@transcribe-cpp/linux-x64-cpu-vulkan");
    let sherpa = nm.join("sherpa-onnx-linux-x64");
    std::fs::create_dir_all(&transcribe).unwrap();
    std::fs::create_dir_all(&sherpa).unwrap();
    std::fs::write(transcribe.join("libtranscribe.so"), elf_x64_bytes()).unwrap();
    std::fs::write(sherpa.join("libsherpa-onnx-c-api.so"), elf_x64_bytes()).unwrap();
    std::fs::write(sherpa.join("libonnxruntime.so.1"), elf_x64_bytes()).unwrap();
}

/// Cargo leaves the terminal helper beside the app, which these tests put beside `root`.
fn helper_folder<'a>(root: &'a Path, native: &'a Path, helper: &str) -> &'a Path {
    if helper == PTY_HELPER { root.parent().unwrap() } else { native }
}

fn seed_macos_helpers(root: &Path) -> VendorPins {
    let native = root.join("build/native");
    std::fs::create_dir_all(&native).unwrap();
    for helper in MACOS_MINIMAL_HELPERS {
        std::fs::write(helper_folder(root, &native, helper).join(helper), macho_arm64_bytes()).unwrap();
    }
    // Decoy test/fixture/stamp files that MUST NEVER be bundled.
    std::fs::write(native.join("aiden-worktree-remover-test"), macho_arm64_bytes()).unwrap();
    std::fs::write(native.join("aiden-subagent-shell-setsid-fixture"), macho_arm64_bytes()).unwrap();
    std::fs::write(native.join("aiden-lease-flock.stamp"), b"stamp").unwrap();

    for app in MACOS_SIGNED_HELPER_APPS {
        let macos = native.join(app).join("Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        std::fs::write(macos.join("helper"), macho_arm64_bytes()).unwrap();
    }
    let cua = root.join("build/computer-use/CuaDriver.app/Contents/MacOS");
    std::fs::create_dir_all(&cua).unwrap();
    let cua_driver_path = cua.join("cua-driver");
    std::fs::write(&cua_driver_path, macho_arm64_bytes()).unwrap();
    std::fs::write(cua.join(CUA_DRIVER_HELPER_EXECUTABLE), macho_arm64_bytes()).unwrap();

    let lume = root.join("build/bot-computers/lume.app/Contents/MacOS");
    std::fs::create_dir_all(&lume).unwrap();
    let lume_bin_path = lume.join("lume");
    let mut lume_bytes = macho_arm64_bytes();
    lume_bytes.extend_from_slice(b"synthetic-lume-payload");
    std::fs::write(&lume_bin_path, &lume_bytes).unwrap();

    let guest = root.join("build/computer-use/cua-driver-linux-arm64/cua-driver");

    VendorPins {
        linux_guest_driver_sha256: sha256_file_hex(&guest).unwrap(),
        linux_guest_driver_bytes: std::fs::metadata(&guest).unwrap().len(),
        cua_driver_sha256: sha256_file_hex(&cua_driver_path).unwrap(),
        lume_binary_sha256: sha256_file_hex(&lume_bin_path).unwrap(),
        lume_binary_bytes: lume_bytes.len() as u64,
        ..VendorPins::production()
    }
}

fn seed_linux_helpers(root: &Path) {
    let native = root.join("build/native");
    std::fs::create_dir_all(&native).unwrap();
    for helper in LINUX_REQUIRED_HELPERS {
        std::fs::write(helper_folder(root, &native, helper).join(helper), elf_x64_bytes()).unwrap();
    }
    std::fs::write(native.join("aiden-worktree-remover-test"), elf_x64_bytes()).unwrap();
    std::fs::write(native.join("aiden-worktree-remover.stamp"), b"stamp").unwrap();
}

#[test]
fn macos_signed_packaging_enforces_post_staple_zip_broker_signing_entitlements_and_speech_libs() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    seed_common_repo(&repo, "1.0.0");
    seed_macos_speech_packages(&repo);
    let pins = seed_macos_helpers(&repo);
    let bin = tmp.path().join("aiden-desktop");
    std::fs::write(&bin, macho_arm64_bytes()).unwrap();
    assert!(verify_macho_arch(&bin, "arm64").is_ok());
    assert!(verify_macho_arch(&bin, "x64").is_err());

    let out_dir = tmp.path().join("out");
    let mut notary_env = BTreeMap::new();
    notary_env.insert("APPLE_KEYCHAIN_PROFILE".into(), "aiden-notary".into());

    let runner = FakePackagingRunner::new();
    let cfg = MacPackageConfig {
        version: "1.0.0".into(),
        arch: "arm64".into(),
        binary_path: bin,
        repo_root: repo.clone(),
        output_dir: out_dir.clone(),
        enable_auto_updates: true,
        distribution: true,
        speech_packages_dir: repo.join("node_modules"),
        browser_engine: None,
        allow_missing_vendor_apps: false,
        trial: false,
        require_browser_engine: false,
        verify_binary_format: true,
        verify_binary_version: true,
        host_platform: "macos".into(),
        vendor_pins: pins,
        signing_identity: Some(format!("Developer ID Application: Sambit Biswas ({AIDEN_SIGNING_TEAM_ID})")),
        notarization_env: Some(notary_env),
        create_archives: true,
    };

    let result = package_macos_release(&cfg, &runner).unwrap();
    assert_eq!(result.app_bundle, out_dir.join(format!("{AIDEN_APP_NAME}.app")));
    assert!(result.app_bundle.join("Contents/MacOS/aiden-desktop").is_file());
    let plist = std::fs::read_to_string(result.app_bundle.join("Contents/Info.plist")).unwrap();
    assert!(plist.contains("<key>CFBundleURLTypes</key>"), "macOS Info.plist must register aiden:// URL scheme");
    assert!(plist.contains("<string>aiden</string>"), "macOS Info.plist must register aiden scheme");
    assert!(result.app_bundle.join("Contents/MacOS/aiden-imcp-launcher").is_file());
    assert!(result.app_bundle.join("Contents/Resources/app-update.yml").is_file());
    assert!(result.app_bundle.join("Contents/Resources/model-capabilities.json").is_file());
    assert!(result.app_bundle.join("Contents/Resources/design-app-template/.npmrc").is_file());
    assert!(result.app_bundle.join("Contents/Resources/design-board-runner/index.mjs").is_file());
    assert!(
        result.app_bundle.join("Contents/Resources/@transcribe-cpp/darwin-arm64-metal/libtranscribe.dylib").is_file()
    );
    assert!(result.app_bundle.join("Contents/Resources/sherpa-onnx-darwin-arm64/libsherpa-onnx-c-api.dylib").is_file());
    assert!(result.app_bundle.join("Contents/Resources/sherpa-onnx-darwin-arm64/libonnxruntime.dylib").is_file());
    assert!(!result.app_bundle.join("Contents/Resources/generative-ui/README.md").exists());
    for resource in [
        "visual-viewer/viewer.js",
        "visual-viewer/viewer.css",
        "bot-computers/cua-driver-linux-arm64/cua-driver",
        "bot-computers/cua-driver-linux-arm64-artifact.json",
        "THIRD_PARTY_NOTICES.md",
        "THIRD_PARTY_NOTICES.rust.md",
    ] {
        assert!(result.app_bundle.join("Contents/Resources").join(resource).is_file(), "missing {resource}");
    }
    assert!(result.missing_vendor_apps.is_empty());
    assert!(!out_dir.join(".notarize-submission.zip").exists(), "temp submission ZIP must be cleaned up");

    // Exact allowlisted helpers present; test/fixture/stamp decoys absent.
    for h in MACOS_MINIMAL_HELPERS {
        assert!(result.app_bundle.join("Contents/Helpers").join(h).is_file(), "missing helper {h}");
    }
    assert!(!result.app_bundle.join("Contents/Helpers/aiden-worktree-remover-test").exists());
    assert!(!result.app_bundle.join("Contents/Helpers/aiden-lease-flock.stamp").exists());

    // Final ZIP must contain the POST-STAPLE bytes, and latest-mac.yml/SHA256SUMS must hash that exact final ZIP.
    let final_zip_bytes = std::fs::read(result.zip_path.as_ref().unwrap()).unwrap();
    assert_eq!(final_zip_bytes, b"PK\x05\x06fake-mac-zip-POST-STAPLE-payload");
    let (expected_sha512, expected_size) = sha512_base64_and_size(result.zip_path.as_ref().unwrap()).unwrap();
    let feed = std::fs::read_to_string(result.update_feed.as_ref().unwrap()).unwrap();
    assert!(feed.contains(&format!("sha512: {expected_sha512}\n    size: {expected_size}")));
    let sums = std::fs::read_to_string(result.sha256sums.as_ref().unwrap()).unwrap();
    let zip_sha = sha256_file_hex(result.zip_path.as_ref().unwrap()).unwrap();
    assert!(sums.contains(&format!("{zip_sha}  Aiden-Agent-1.0.0-arm64-mac.zip")));

    // Verify exact command ordering: preflight -> sign -> temp ditto -> notarytool -> stapler staple app -> final ditto -> hdiutil -> notarytool dmg!
    let calls = runner.calls.lock().unwrap();
    let idx_preflight = calls.iter().position(|c| c.program == Path::new("/usr/bin/security")).unwrap();
    let idx_sign_main = calls
        .iter()
        .position(|c| {
            c.program == Path::new("/usr/bin/codesign")
                && c.args.iter().any(|a| a == "--sign")
                && c.args.last().is_some_and(|t| t.ends_with("Aiden Agent.app"))
        })
        .unwrap();
    let idx_sub_ditto = calls
        .iter()
        .position(|c| {
            c.program == Path::new("/usr/bin/ditto")
                && c.args.last().is_some_and(|p| p.ends_with(".notarize-submission.zip"))
        })
        .unwrap();
    let idx_staple_app = calls
        .iter()
        .position(|c| {
            c.program == Path::new("/usr/bin/xcrun")
                && c.args[..2] == ["stapler", "staple"]
                && c.args[2].ends_with("Aiden Agent.app")
        })
        .unwrap();
    let idx_final_ditto = calls
        .iter()
        .position(|c| {
            c.program == Path::new("/usr/bin/ditto")
                && c.args.last().is_some_and(|p| p.ends_with("Aiden-Agent-1.0.0-arm64-mac.zip"))
        })
        .unwrap();
    let idx_dmg = calls.iter().position(|c| c.program == Path::new("/usr/bin/hdiutil")).unwrap();
    assert!(idx_preflight < idx_sign_main);
    assert!(idx_sign_main < idx_sub_ditto);
    assert!(idx_sub_ditto < idx_staple_app);
    assert!(idx_staple_app < idx_final_ditto, "final ZIP MUST be created AFTER stapler staple <app>");
    assert!(idx_final_ditto < idx_dmg);

    // Verify exact signing targets and entitlements:
    // - CuaDriver.app/Contents/MacOS/aiden-cua-broker & CuaDriver.app signed with entitlements.computer-use.plist
    // - cua-driver binary and lume.app NEVER passed to codesign --sign
    // - First-party Swift helper apps signed with entitlements.mac.inherit.plist
    // - Bundled speech dylibs signed
    let sign_calls: Vec<(&[String], &str)> = calls
        .iter()
        .filter(|c| c.program == Path::new("/usr/bin/codesign") && c.args.iter().any(|a| a == "--sign"))
        .map(|c| (c.args.as_slice(), c.args.last().map(String::as_str).unwrap_or("")))
        .collect();
    let find_ent = |suffix: &str| -> Option<&str> {
        let (args, _) = sign_calls.iter().find(|(_, target)| target.ends_with(suffix))?;
        let pos = args.iter().position(|a| a == "--entitlements")?;
        args.get(pos + 1).map(String::as_str)
    };
    assert!(
        find_ent("CuaDriver.app/Contents/MacOS/aiden-cua-broker").unwrap().ends_with("entitlements.computer-use.plist")
    );
    assert!(find_ent("Contents/Helpers/CuaDriver.app").unwrap().ends_with("entitlements.computer-use.plist"));
    assert!(find_ent("Aiden Foundation Models Helper.app").unwrap().ends_with("entitlements.mac.inherit.plist"));
    assert!(find_ent("Aiden CUA-S1 Forms Helper.app").unwrap().ends_with("entitlements.mac.inherit.plist"));
    // The app starts its terminal helper only under this name, so the build proves it verifies.
    let pty = sign_calls.iter().find(|(_, target)| target.ends_with("Contents/Helpers/aiden-pty")).unwrap().0;
    assert!(pty.windows(2).any(|pair| pair == ["--identifier", "aiden-pty"]), "{pty:?}");
    let requirement = format!(
        "-R=anchor apple generic and identifier \"aiden-pty\" and certificate leaf[subject.OU] = \"{AIDEN_SIGNING_TEAM_ID}\""
    );
    assert!(calls.iter().any(|call| {
        call.args.contains(&requirement) && call.args.last().is_some_and(|target| target.ends_with("Helpers/aiden-pty"))
    }));
    assert!(find_ent("Aiden Agent.app").unwrap().ends_with("entitlements.mac.plist"));
    assert!(sign_calls.iter().any(|(_, t)| t.ends_with("libtranscribe.dylib")));
    assert!(!sign_calls.iter().any(|(_, t)| t.ends_with("cua-driver")), "pinned cua-driver must NEVER be re-signed");
    assert!(!sign_calls.iter().any(|(_, t)| t.contains("lume.app")), "pinned lume.app must NEVER be re-signed");
}

#[test]
fn macos_distribution_refuses_unsigned_non_dev_id_missing_notary_bad_vendor_pins_and_version_mismatch() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    seed_common_repo(&repo, "1.0.0");
    seed_macos_speech_packages(&repo);
    let pins = seed_macos_helpers(&repo);
    let bin = tmp.path().join("aiden-desktop");
    std::fs::write(&bin, macho_arm64_bytes()).unwrap();
    let mut notary_env = BTreeMap::new();
    notary_env.insert("APPLE_KEYCHAIN_PROFILE".into(), "aiden-notary".into());

    let base_cfg = MacPackageConfig {
        version: "1.0.0".into(),
        arch: "arm64".into(),
        binary_path: bin,
        repo_root: repo.clone(),
        output_dir: tmp.path().join("out"),
        enable_auto_updates: true,
        distribution: true,
        speech_packages_dir: repo.join("node_modules"),
        browser_engine: None,
        allow_missing_vendor_apps: false,
        trial: false,
        require_browser_engine: false,
        verify_binary_format: true,
        verify_binary_version: true,
        host_platform: "macos".into(),
        vendor_pins: pins.clone(),
        signing_identity: Some(format!("Developer ID Application: Sambit Biswas ({AIDEN_SIGNING_TEAM_ID})")),
        notarization_env: Some(notary_env),
        create_archives: true,
    };
    let runner = FakePackagingRunner::new();

    // 1. Unsigned distribution fails closed.
    let unsigned = MacPackageConfig { signing_identity: None, ..base_cfg.clone() };
    assert!(package_macos_release(&unsigned, &runner).is_err());

    // 2. Non-Developer-ID / ad-hoc signing identity fails closed.
    let dev_cert = MacPackageConfig {
        signing_identity: Some(format!("Apple Development: Dev ({AIDEN_SIGNING_TEAM_ID})")),
        ..base_cfg.clone()
    };
    assert!(package_macos_release(&dev_cert, &runner).is_err());
    assert!(assert_developer_id_signing_identity("-", AIDEN_SIGNING_TEAM_ID).is_err());

    // 3. Missing notarization credentials fails closed.
    let no_notary = MacPackageConfig { notarization_env: None, ..base_cfg.clone() };
    assert!(package_macos_release(&no_notary, &runner).is_err());

    // 4. --enable-auto-updates without --archives fails closed.
    let no_archives = MacPackageConfig { create_archives: false, ..base_cfg.clone() };
    assert!(package_macos_release(&no_archives, &runner).is_err());

    // 5. Mismatched --version vs rust/Cargo.toml or binary --version fails closed (D10-1a-05).
    let wrong_ver = MacPackageConfig { version: "2.0.0".into(), ..base_cfg.clone() };
    let err = package_macos_release(&wrong_ver, &runner).unwrap_err();
    assert!(err.contains("rust/Cargo.toml"));

    let mut wrong_bin_runner = FakePackagingRunner::new();
    wrong_bin_runner.binary_version = "0.1.0".into();
    let err = package_macos_release(&base_cfg, &wrong_bin_runner).unwrap_err();
    assert!(err.contains("0.1.0"));

    // 6. Tampered vendor pin (wrong cua-driver SHA-256 or missing Lume entitlement) fails closed!
    let bad_cua_pin = MacPackageConfig {
        vendor_pins: VendorPins { cua_driver_sha256: "0".repeat(64), ..pins.clone() },
        ..base_cfg.clone()
    };
    let err = package_macos_release(&bad_cua_pin, &runner).unwrap_err();
    assert!(err.contains("cua-driver SHA-256 mismatch"));
    let bad_guest_pin =
        MacPackageConfig { vendor_pins: VendorPins { linux_guest_driver_bytes: 1, ..pins }, ..base_cfg.clone() };
    let err = package_macos_release(&bad_guest_pin, &runner).unwrap_err();
    assert!(err.contains("Linux guest cua-driver mismatch"), "{err}");

    let mut missing_lume_ent_runner = FakePackagingRunner::new();
    missing_lume_ent_runner.lume_entitlements_stdout =
        "<plist><dict><key>com.apple.security.virtualization</key><true/></dict></plist>".into();
    let err = package_macos_release(&base_cfg, &missing_lume_ent_runner).unwrap_err();
    assert!(err.contains("com.apple.vm.networking"));
}

#[test]
fn macos_preflight_validates_credentials_team_id_and_developer_id_identity() {
    let empty = BTreeMap::new();
    assert!(validate_notarization_credentials(&empty).is_err());

    let mut mixed = BTreeMap::new();
    mixed.insert("APPLE_KEYCHAIN_PROFILE".into(), "p".into());
    mixed.insert("APPLE_API_KEY".into(), "/key.p8".into());
    mixed.insert("APPLE_API_KEY_ID".into(), "K".into());
    mixed.insert("APPLE_API_ISSUER".into(), "I".into());
    assert!(validate_notarization_credentials(&mixed).is_err());

    let mut wrong_team = BTreeMap::new();
    wrong_team.insert("APPLE_ID".into(), "a@b.c".into());
    wrong_team.insert("APPLE_APP_SPECIFIC_PASSWORD".into(), "pw".into());
    wrong_team.insert("APPLE_TEAM_ID".into(), "WRONGTEAM1".into());
    assert!(validate_notarization_credentials(&wrong_team).is_err());

    let mut non_dev_id = BTreeMap::new();
    non_dev_id.insert("APPLE_KEYCHAIN_PROFILE".into(), "p".into());
    non_dev_id.insert("CSC_NAME".into(), "Apple Development: Dev".into());
    let runner = FakePackagingRunner::new();
    assert!(check_macos_release_preflight("macos", &non_dev_id, &runner).is_err());
    assert!(check_macos_release_preflight("linux", &non_dev_id, &runner).is_err());

    let mut valid = BTreeMap::new();
    valid.insert("APPLE_KEYCHAIN_PROFILE".into(), "p".into());
    let ok = check_macos_release_preflight("macos", &valid, &runner).unwrap();
    assert_eq!(ok.credentials, NotarizationStrategy::KeychainProfile);

    assert!(
        assert_developer_id_identity(
            "  1) 0123456789ABCDEF0123456789ABCDEF01234567 \"Apple Development: X (5WP229CBB8)\"",
            AIDEN_SIGNING_TEAM_ID
        )
        .is_err()
    );
}

#[test]
fn linux_packaging_builds_all_formats_speech_libs_and_fails_closed_on_missing_rpm_or_partial_feed() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    seed_common_repo(&repo, "1.0.0");
    seed_linux_speech_packages(&repo);
    seed_linux_helpers(&repo);
    let bin = tmp.path().join("aiden-desktop");
    std::fs::write(&bin, elf_x64_bytes()).unwrap();
    assert!(verify_elf_arch(&bin, "x64").is_ok());
    assert!(verify_elf_arch(&bin, "arm64").is_err());

    let out_dir = tmp.path().join("out-linux");
    let runner = FakePackagingRunner::new();

    // Missing --appimagetool when build_packages=true MUST fail closed (never download!).
    let missing_tool_cfg = LinuxPackageConfig {
        version: "1.0.0".into(),
        arch: "x64".into(),
        formats: vec![LinuxPackageFormat::AppImage],
        binary_path: bin.clone(),
        repo_root: repo.clone(),
        output_dir: out_dir.clone(),
        enable_auto_updates: false,
        distribution: true,
        speech_packages_dir: repo.join("node_modules"),
        verify_binary_format: true,
        verify_binary_version: true,
        build_packages: true,
        appimagetool: None,
        dpkg_deb: LinuxPackageConfig::default_dpkg_deb(),
        rpmbuild: LinuxPackageConfig::default_rpmbuild(),
    };
    let err = package_linux_release(&missing_tool_cfg, &runner).unwrap_err();
    assert!(err.contains("appimagetool"));

    // Auto-updates with incomplete formats MUST fail closed (D10-1b-12).
    let fake_appimagetool = tmp.path().join("appimagetool");
    std::fs::write(&fake_appimagetool, b"#!/bin/sh\n").unwrap();
    let partial_feed_cfg = LinuxPackageConfig {
        formats: vec![LinuxPackageFormat::AppImage, LinuxPackageFormat::Deb],
        enable_auto_updates: true,
        appimagetool: Some(fake_appimagetool.clone()),
        ..missing_tool_cfg.clone()
    };
    assert!(package_linux_release(&partial_feed_cfg, &runner).is_err());

    // rpmbuild exiting 0 without producing the expected RPM file MUST fail closed!
    let full_cfg = LinuxPackageConfig {
        formats: vec![LinuxPackageFormat::AppImage, LinuxPackageFormat::Deb, LinuxPackageFormat::Rpm],
        enable_auto_updates: true,
        appimagetool: Some(fake_appimagetool),
        ..missing_tool_cfg
    };
    runner.skip_rpm_output.store(true, Ordering::SeqCst);
    let err = package_linux_release(&full_cfg, &runner).unwrap_err();
    assert!(err.contains("rpmbuild exited 0 without producing expected RPM"));
    runner.skip_rpm_output.store(false, Ordering::SeqCst);

    // RPM payload path metacharacter guard (H10-1-04).
    assert!(aiden_xtask::packaging::linux::validate_rpm_payload_path(Path::new("/tmp/ok-dir")).is_ok());
    for bad in ["/tmp/bad%macro", "/tmp/bad$var", "/tmp/bad`cmd`", "/tmp/bad\"quote"] {
        assert!(aiden_xtask::packaging::linux::validate_rpm_payload_path(Path::new(bad)).is_err());
    }

    // Full 3-format build succeeds with speech libraries, inventory, feed, and SHA256SUMS.
    let out = package_linux_release(&full_cfg, &runner).unwrap();
    assert_eq!(out.packages.len(), 3);
    assert_eq!(out.inventories.len(), 3);

    let deb_stage = out.staged_dirs.iter().find(|(f, _)| *f == LinuxPackageFormat::Deb).unwrap().1.clone();
    let opt = deb_stage.join("opt").join(AIDEN_APP_NAME);
    for resource in ["visual-viewer/viewer.js", "visual-viewer/viewer.css", "THIRD_PARTY_NOTICES.md"] {
        assert!(opt.join("resources").join(resource).is_file(), "missing {resource}");
    }
    assert!(opt.join(AIDEN_PACKAGE_NAME).is_file());
    let appimage_stage = out.staged_dirs.iter().find(|(f, _)| *f == LinuxPackageFormat::AppImage).unwrap().1.clone();
    let rpm_stage = out.staged_dirs.iter().find(|(f, _)| *f == LinuxPackageFormat::Rpm).unwrap().1.clone();
    for (label, path) in [
        ("appimage", appimage_stage.join("com.sambitcreate.aiden-agent.desktop")),
        ("deb", deb_stage.join("usr/share/applications/com.sambitcreate.aiden-agent.desktop")),
        ("rpm", rpm_stage.join("com.sambitcreate.aiden-agent.desktop")),
    ] {
        let desktop_entry = std::fs::read_to_string(&path).unwrap();
        assert!(
            desktop_entry.contains("MimeType=x-scheme-handler/aiden;\n"),
            "{label} .desktop entry must advertise x-scheme-handler/aiden"
        );
        assert!(desktop_entry.contains(" %U\n"), "{label} .desktop entry Exec must pass %U for aiden:// links");
    }
    assert!(opt.join("aiden-global-shortcuts-portal").is_file());
    assert!(opt.join("resources/@transcribe-cpp/linux-x64-cpu-vulkan/libtranscribe.so").is_file());
    assert!(opt.join("resources/sherpa-onnx-linux-x64/libsherpa-onnx-c-api.so").is_file());
    assert!(opt.join("resources/sherpa-onnx-linux-x64/libonnxruntime.so.1").is_file());
    for h in LINUX_REQUIRED_HELPERS {
        assert!(opt.join("Helpers").join(h).is_file(), "missing Linux helper {h}");
    }
    assert!(!opt.join("Helpers/aiden-bot-inbox-writer").exists(), "retired Telegram helper must not be bundled");
    assert!(opt.join("Helpers/aiden-package-install").is_file());
    assert_eq!(std::fs::read_to_string(opt.join("resources/package-type")).unwrap().trim(), "deb");
    assert_eq!(std::fs::read_to_string(opt.join("resources/app-update.yml")).unwrap(), app_update_yml_contents());

    let feed = std::fs::read_to_string(out.update_feed.as_ref().unwrap()).unwrap();
    assert!(feed.starts_with("version: 1.0.0\nfiles:\n  - url: Aiden-Agent-1.0.0-x86_64-linux.AppImage\n"));
    assert!(feed.contains("  - url: Aiden-Agent-1.0.0-amd64-linux.deb\n"));
    assert!(feed.contains("  - url: Aiden-Agent-1.0.0-x86_64-linux.rpm\n"));
    assert!(out.sha256sums.as_ref().unwrap().is_file());
}

#[test]
fn audit_rejects_secrets_posthog_keys_p8_ssh_keys_pem_test_binaries_and_allows_dist_binary_only() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("bundle");
    std::fs::create_dir_all(root.join("Helpers")).unwrap();
    std::fs::create_dir_all(root.join("Contents/MacOS")).unwrap();
    std::fs::write(root.join(".env"), b"SECRET=1").unwrap();
    std::fs::write(root.join("cert.p12"), b"p12").unwrap();
    std::fs::write(root.join("AuthKey_1234.p8"), b"api-key").unwrap();
    std::fs::write(root.join("id_rsa"), b"ssh-key").unwrap();
    std::fs::write(root.join("id_ed25519"), b"ssh-key").unwrap();
    std::fs::write(root.join(".npmrc"), b"//registry.npmjs.org/:_authToken=secret\n").unwrap();
    std::fs::write(root.join("leaked.txt"), b"-----BEGIN PRIVATE KEY-----\nabc\n").unwrap();
    std::fs::write(root.join("Helpers/aiden-worktree-remover-test"), b"bin").unwrap();
    std::fs::write(root.join("Helpers/aiden-imcp-launcher"), b"bin").unwrap();
    std::fs::write(root.join("Contents/MacOS/aiden-desktop"), b"bin-with-phc_1234567890abcdefghij1234-key").unwrap();
    let writable = root.join("writable.txt");
    std::fs::write(&writable, b"x").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&writable, std::fs::Permissions::from_mode(0o666)).unwrap();
    }

    let problems = audit_staged_tree(&root, true).unwrap_err();
    assert!(problems.iter().any(|p| p.contains(".env")));
    assert!(problems.iter().any(|p| p.contains("cert.p12")));
    assert!(problems.iter().any(|p| p.contains("AuthKey_1234.p8")));
    assert!(problems.iter().any(|p| p.contains("id_rsa")));
    assert!(problems.iter().any(|p| p.contains("id_ed25519")));
    assert!(problems.iter().any(|p| p.contains("forbidden .npmrc")));
    assert!(problems.iter().any(|p| p.contains("embedded private key PEM header")));
    assert!(problems.iter().any(|p| p.contains("PostHog project key")));
    assert!(problems.iter().any(|p| p.contains("aiden-worktree-remover-test")));
    assert!(problems.iter().any(|p| p.contains("macOS-only")));
    #[cfg(unix)]
    assert!(problems.iter().any(|p| p.contains("shared writable")));

    // Distribution mode allows compiled-in PostHog key ONLY in the main desktop binary,
    // while still rejecting a PostHog key leaked in any resource/config file.
    let dist_root = tmp.path().join("dist-mac");
    std::fs::create_dir_all(dist_root.join("Contents/MacOS")).unwrap();
    std::fs::create_dir_all(dist_root.join("Contents/Resources")).unwrap();
    std::fs::write(dist_root.join("Contents/MacOS/aiden-desktop"), b"phc_1234567890abcdefghij1234").unwrap();
    assert!(audit_staged_tree_with_options(&dist_root, false, false).is_err(), "non-dist must reject PostHog key");
    assert!(audit_staged_tree_with_options(&dist_root, false, true).is_ok(), "dist allows key in main binary");
    std::fs::write(dist_root.join("Contents/Resources/config.json"), b"phc_1234567890abcdefghij1234").unwrap();
    assert!(
        audit_staged_tree_with_options(&dist_root, false, true).is_err(),
        "dist must still reject PostHog key leaked in resource file"
    );
}

#[test]
fn a_vendor_program_may_hold_its_makers_analytics_key_only_when_it_is_the_pinned_one() {
    const KEY: &[u8] = b"vendor phc_1234567890abcdefghij1234 program";
    let tmp = tempfile::tempdir().unwrap();
    let hex_sha256 = |bytes: &[u8]| {
        let file = tmp.path().join("hashed");
        std::fs::write(&file, bytes).unwrap();
        sha256_file_hex(&file).unwrap()
    };
    let pins = VendorPins {
        cua_driver_sha256: hex_sha256(KEY),
        lume_binary_sha256: hex_sha256(KEY),
        linux_guest_driver_sha256: hex_sha256(KEY),
        ..VendorPins::production()
    };
    for (index, rel) in [
        "Contents/Helpers/CuaDriver.app/Contents/MacOS/cua-driver",
        "Contents/Helpers/lume.app/Contents/MacOS/lume",
        "Contents/Resources/bot-computers/cua-driver-linux-arm64/cua-driver",
    ]
    .into_iter()
    .enumerate()
    {
        let root = tmp.path().join(index.to_string());
        let program = root.join(rel);
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, KEY).unwrap();
        for distribution in [false, true] {
            assert_eq!(audit_macos_bundle_with_vendors(&root, distribution, &pins), Ok(()), "{rel}");
        }
        // Another program in its place, or the same bytes elsewhere, is refused as before.
        let refused = audit_macos_bundle_with_vendors(&root, true, &VendorPins::production()).unwrap_err();
        assert!(refused.iter().any(|p| p.contains("PostHog project key") && p.contains(rel)), "{refused:?}");
        std::fs::write(program.with_file_name("other"), KEY).unwrap();
        let refused = audit_macos_bundle_with_vendors(&root, true, &pins).unwrap_err();
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(refused[0].ends_with("/other"), "{refused:?}");
        // The key is the only thing a vendor's program is excused for.
        std::fs::write(&program, b"-----BEGIN PRIVATE KEY-----").unwrap();
        let pem = hex_sha256(b"-----BEGIN PRIVATE KEY-----");
        let pins = VendorPins {
            cua_driver_sha256: pem.clone(),
            lume_binary_sha256: pem.clone(),
            linux_guest_driver_sha256: pem,
            ..VendorPins::production()
        };
        let refused = audit_macos_bundle_with_vendors(&root, true, &pins).unwrap_err();
        assert!(refused.iter().any(|p| p.contains("private key PEM") && p.contains(rel)), "{refused:?}");
    }
}

#[test]
fn packaging_refuses_missing_helpers_speech_libs_required_resources_and_escaping_symlinks() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    seed_common_repo(&repo, "1.0.0");
    seed_macos_speech_packages(&repo);
    let pins = seed_macos_helpers(&repo);
    let bin = tmp.path().join("aiden-desktop");
    std::fs::write(&bin, macho_arm64_bytes()).unwrap();
    let runner = FakePackagingRunner::new();

    let dev_cfg = MacPackageConfig {
        version: "1.0.0".into(),
        arch: "arm64".into(),
        binary_path: bin,
        repo_root: repo.clone(),
        output_dir: tmp.path().join("mac-dev"),
        enable_auto_updates: false,
        distribution: false,
        speech_packages_dir: repo.join("node_modules"),
        browser_engine: None,
        allow_missing_vendor_apps: false,
        trial: false,
        require_browser_engine: false,
        verify_binary_format: true,
        verify_binary_version: true,
        host_platform: "macos".into(),
        vendor_pins: pins,
        signing_identity: None,
        notarization_env: None,
        create_archives: false,
    };
    let dev_res = package_macos_release(&dev_cfg, &runner).unwrap();
    assert!(!dev_res.app_bundle.join("Contents/Resources/app-update.yml").exists());
    assert!(dev_res.update_feed.is_none());

    // Internal framework symlink copies cleanly; escaping symlink is refused!
    #[cfg(unix)]
    {
        let fw_src = tmp.path().join("fw-src");
        std::fs::create_dir_all(fw_src.join("Versions/A")).unwrap();
        std::fs::write(fw_src.join("Versions/A/lib"), b"ok").unwrap();
        std::os::unix::fs::symlink("A", fw_src.join("Versions/Current")).unwrap();
        let fw_dst = tmp.path().join("fw-dst");
        assert!(copy_dir_tree_preserving_internal_symlinks(&fw_src, &fw_dst, &[]).is_ok());
        assert_eq!(std::fs::read_link(fw_dst.join("Versions/Current")).unwrap(), Path::new("A"));

        std::os::unix::fs::symlink("../../../etc/passwd", fw_src.join("Versions/Escape")).unwrap();
        let fw_bad = tmp.path().join("fw-bad");
        assert!(copy_dir_tree_preserving_internal_symlinks(&fw_src, &fw_bad, &[]).is_err());
    }

    // Missing required resource dir (`design-app-template`) fails closed!
    std::fs::remove_dir_all(repo.join("resources/design-app-template")).unwrap();
    let err = package_macos_release(&dev_cfg, &runner).unwrap_err();
    assert!(err.contains("design-app-template"));
    std::fs::create_dir_all(repo.join("resources/design-app-template")).unwrap();
    std::fs::write(repo.join("resources/design-app-template/package.json"), b"{}").unwrap();

    // Missing required speech library fails closed!
    std::fs::remove_file(repo.join("node_modules/@transcribe-cpp/darwin-arm64-metal/libtranscribe.dylib")).unwrap();
    let err = package_macos_release(&dev_cfg, &runner).unwrap_err();
    assert!(err.contains("libtranscribe.dylib"));
}

/// Vendored parts come from the network, so a copy to try can be made without them; it must not take
/// the place of the installed app in macOS either.
#[test]
fn a_trial_copy_is_an_app_of_its_own_and_may_lack_vendored_parts() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    seed_common_repo(&repo, "1.0.0");
    seed_macos_speech_packages(&repo);
    let pins = seed_macos_helpers(&repo);
    std::fs::remove_dir_all(repo.join("build/computer-use")).unwrap();
    std::fs::remove_dir_all(repo.join("build/bot-computers")).unwrap();
    let bin = tmp.path().join("aiden-desktop");
    std::fs::write(&bin, macho_arm64_bytes()).unwrap();
    let engine = tmp.path().join("built elsewhere.app");
    std::fs::create_dir_all(engine.join("Contents/MacOS")).unwrap();
    std::fs::write(engine.join("Contents/MacOS/aiden-browser-engine"), macho_arm64_bytes()).unwrap();
    let runner = FakePackagingRunner::new();
    let trial = MacPackageConfig {
        version: "1.0.0".into(),
        arch: "arm64".into(),
        binary_path: bin,
        repo_root: repo.clone(),
        output_dir: tmp.path().join("try"),
        enable_auto_updates: false,
        distribution: false,
        speech_packages_dir: repo.join("node_modules"),
        browser_engine: Some(engine),
        allow_missing_vendor_apps: true,
        trial: true,
        require_browser_engine: true,
        verify_binary_format: true,
        verify_binary_version: true,
        host_platform: "macos".into(),
        vendor_pins: pins,
        signing_identity: Some("-".into()),
        notarization_env: None,
        create_archives: false,
    };
    let out = package_macos_release(&trial, &runner).unwrap();
    assert_eq!(out.app_bundle, tmp.path().join("try/Aiden Agent Trial.app"));
    assert_eq!(out.missing_vendor_apps, ["CuaDriver.app", "lume.app", "cua-driver-linux-arm64"]);
    assert!(out.app_bundle.join("Contents/Resources/trial-copy").is_file());
    assert!(
        out.app_bundle
            .join("Contents/Frameworks/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine")
            .is_file()
    );
    let plist = std::fs::read_to_string(out.app_bundle.join("Contents/Info.plist")).unwrap();
    assert!(plist.contains("<string>com.sambitcreate.aiden-agent.trial</string>"), "{plist}");
    assert!(!plist.contains("CFBundleURLTypes") && !plist.contains("<string>Aiden Agent</string>"), "{plist}");
    // Nothing is asked of Apple's time server for an ad-hoc signature.
    for call in runner.calls.lock().unwrap().iter().filter(|call| call.args.iter().any(|arg| arg == "--sign")) {
        assert!(call.args.iter().any(|arg| arg == "--timestamp=none"), "{:?}", call.args);
    }

    let whole = MacPackageConfig { allow_missing_vendor_apps: false, ..trial.clone() };
    let err = package_macos_release(&whole, &runner).unwrap_err();
    assert!(err.contains("cua-driver"), "{err}");
    for release in [
        MacPackageConfig { distribution: true, allow_missing_vendor_apps: false, ..trial.clone() },
        MacPackageConfig { enable_auto_updates: true, trial: false, ..trial.clone() },
    ] {
        let err = package_macos_release(&release, &runner).unwrap_err();
        assert!(err.contains("--trial and --allow-missing-vendor-apps"), "{err}");
    }

    // A library of the build Mac alone stops the package.
    let library = b"/opt/homebrew/lib/libssl.3.dylib\0\0\0\0\0\0\0\0";
    let size = u32::try_from(24 + library.len()).unwrap();
    let mut linked = macho_arm64_bytes();
    linked[16..24].copy_from_slice(&[1u32.to_le_bytes(), size.to_le_bytes()].concat());
    for word in [0xc, size, 24, 0, 0, 0] {
        linked.extend(word.to_le_bytes());
    }
    linked.extend(library);
    std::fs::write(repo.join("node_modules/sherpa-onnx-darwin-arm64/libonnxruntime.dylib"), linked).unwrap();
    let err = package_macos_release(&trial, &runner).unwrap_err();
    assert!(err.contains("libonnxruntime.dylib loads /opt/homebrew/lib/libssl.3.dylib"), "{err}");
}

fn seed_macos_browser_engine(root: &Path) {
    let app = root.join("rust/target/Aiden Browser Engine.app");
    std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    std::fs::write(app.join("Contents/MacOS/aiden-browser-engine"), macho_arm64_bytes()).unwrap();
    std::fs::write(app.join("Contents/Info.plist"), b"<plist><dict/></plist>").unwrap();

    let fw = app.join("Contents/Frameworks/Chromium Embedded Framework.framework");
    std::fs::create_dir_all(fw.join("Libraries")).unwrap();
    std::fs::write(fw.join("Chromium Embedded Framework"), macho_arm64_bytes()).unwrap();
    std::fs::write(fw.join("Libraries/libcef_sandbox.dylib"), macho_arm64_bytes()).unwrap();
    std::fs::write(fw.join("Libraries/libvulkan.dylib"), macho_arm64_bytes()).unwrap();

    for suffix in ["Helper", "Helper (GPU)", "Helper (Renderer)", "Helper (Plugin)", "Helper (Alerts)"] {
        let hname = format!("aiden-browser-engine {suffix}");
        let happ = app.join("Contents/Frameworks").join(format!("{hname}.app"));
        std::fs::create_dir_all(happ.join("Contents/MacOS")).unwrap();
        std::fs::write(happ.join("Contents/MacOS").join(&hname), macho_arm64_bytes()).unwrap();
        std::fs::write(happ.join("Contents/Info.plist"), b"<plist><dict/></plist>").unwrap();
    }
}

#[test]
fn macos_signed_packaging_signs_nested_browser_engine_inside_out_with_hardened_runtime() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    seed_common_repo(&repo, "1.0.0");
    seed_macos_speech_packages(&repo);
    let pins = seed_macos_helpers(&repo);
    seed_macos_browser_engine(&repo);

    let bin = tmp.path().join("aiden-desktop");
    std::fs::write(&bin, macho_arm64_bytes()).unwrap();
    let out_dir = tmp.path().join("out");
    let mut notary_env = BTreeMap::new();
    notary_env.insert("APPLE_KEYCHAIN_PROFILE".into(), "aiden-notary".into());

    let runner = FakePackagingRunner::new();
    let cfg = MacPackageConfig {
        version: "1.0.0".into(),
        arch: "arm64".into(),
        binary_path: bin,
        repo_root: repo.clone(),
        output_dir: out_dir,
        enable_auto_updates: true,
        distribution: true,
        speech_packages_dir: repo.join("node_modules"),
        browser_engine: None,
        allow_missing_vendor_apps: false,
        trial: false,
        require_browser_engine: true,
        verify_binary_format: true,
        verify_binary_version: true,
        host_platform: "macos".into(),
        vendor_pins: pins,
        signing_identity: Some(format!("Developer ID Application: Sambit Biswas ({AIDEN_SIGNING_TEAM_ID})")),
        notarization_env: Some(notary_env),
        create_archives: true,
    };

    let result = package_macos_release(&cfg, &runner).unwrap();
    assert!(
        result
            .app_bundle
            .join("Contents/Frameworks/Aiden Browser Engine.app/Contents/MacOS/aiden-browser-engine")
            .is_file()
    );

    let calls = runner.calls.lock().unwrap();
    let sign_calls: Vec<(usize, &[String], &str)> = calls
        .iter()
        .enumerate()
        .filter(|(_, c)| c.program == Path::new("/usr/bin/codesign") && c.args.iter().any(|a| a == "--sign"))
        .map(|(i, c)| (i, c.args.as_slice(), c.args.last().map(String::as_str).unwrap_or("")))
        .collect();

    let find_sign = |suffix: &str| -> (usize, &[String]) {
        sign_calls
            .iter()
            .find(|(_, _, t)| t.ends_with(suffix))
            .map(|(i, a, _)| (*i, *a))
            .unwrap_or_else(|| panic!("expected codesign --sign call ending with {suffix}"))
    };

    // Every nested CEF library, framework, helper app, and outer browser app must be signed with
    // `--options runtime --timestamp` strictly inside-out before main `Aiden Agent.app`.
    let (idx_sandbox, args_sandbox) = find_sign("Chromium Embedded Framework.framework/Libraries/libcef_sandbox.dylib");
    let (idx_vulkan, args_vulkan) = find_sign("Chromium Embedded Framework.framework/Libraries/libvulkan.dylib");
    let (idx_cef_fw, args_cef_fw) = find_sign("Contents/Frameworks/Chromium Embedded Framework.framework");
    let (idx_outer_browser, args_outer_browser) = find_sign("Contents/Frameworks/Aiden Browser Engine.app");
    let (idx_main_app, _) = find_sign("out/Aiden Agent.app");

    for (label, args) in [
        ("libcef_sandbox.dylib", args_sandbox),
        ("libvulkan.dylib", args_vulkan),
        ("CEF framework", args_cef_fw),
        ("Aiden Browser Engine.app", args_outer_browser),
    ] {
        assert!(args.windows(2).any(|w| w == ["--options", "runtime"]), "{label} missing --options runtime");
        assert!(args.iter().any(|a| a == "--timestamp"), "{label} missing --timestamp");
    }
    assert!(idx_sandbox < idx_cef_fw && idx_vulkan < idx_cef_fw, "CEF dylibs must be signed before framework");
    assert!(idx_cef_fw < idx_outer_browser, "CEF framework must be signed before outer browser app");
    assert!(idx_outer_browser < idx_main_app, "browser app must be signed before main Aiden Agent.app");

    let has_inherit = |args: &[String]| {
        args.windows(2).any(|w| w[0] == "--entitlements" && w[1].ends_with("entitlements.mac.inherit.plist"))
    };
    assert!(has_inherit(args_outer_browser), "outer Aiden Browser Engine.app needs inherit entitlements");

    for suffix in ["Helper", "Helper (GPU)", "Helper (Renderer)", "Helper (Plugin)", "Helper (Alerts)"] {
        let helper_suffix = format!("Contents/Frameworks/aiden-browser-engine {suffix}.app");
        let (idx_helper, args_helper) = find_sign(&helper_suffix);
        assert!(args_helper.windows(2).any(|w| w == ["--options", "runtime"]), "{helper_suffix} missing runtime");
        assert!(args_helper.iter().any(|a| a == "--timestamp"), "{helper_suffix} missing timestamp");
        assert!(has_inherit(args_helper), "{helper_suffix} missing inherit entitlements");
        assert!(idx_helper < idx_outer_browser, "{helper_suffix} must be signed before outer browser app");
    }

    // Step 8 must run `codesign --verify --deep --strict` on the CEF framework, all 5 Helper apps,
    // and outer Aiden Browser Engine.app.
    let verified_targets: Vec<&str> = calls
        .iter()
        .filter(|c| {
            c.program == Path::new("/usr/bin/codesign")
                && c.args.iter().any(|a| a == "--verify")
                && c.args.iter().any(|a| a == "--deep")
                && c.args.iter().any(|a| a == "--strict")
        })
        .filter_map(|c| c.args.last().map(String::as_str))
        .collect();
    assert!(verified_targets.iter().any(|t| t.ends_with("Chromium Embedded Framework.framework")));
    assert!(verified_targets.iter().any(|t| t.ends_with("Aiden Browser Engine.app")));
    for suffix in ["Helper", "Helper (GPU)", "Helper (Renderer)", "Helper (Plugin)", "Helper (Alerts)"] {
        let helper_suffix = format!("aiden-browser-engine {suffix}.app");
        assert!(
            verified_targets.iter().any(|t| t.ends_with(&helper_suffix)),
            "missing codesign --verify for {helper_suffix}"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn macos_real_ditto_norsrc_noextattr_emits_no_macosx_entries_and_extracts_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let app = tmp.path().join(format!("{AIDEN_APP_NAME}.app"));
    std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    std::fs::write(app.join("Contents/Info.plist"), b"<plist><dict/></plist>").unwrap();
    std::fs::write(app.join("Contents/MacOS/aiden-desktop"), macho_arm64_bytes()).unwrap();
    std::fs::write(app.join("Contents/CodeResources"), b"stapled-ticket-fixture").unwrap();

    // Attach xattrs like macOS `codesign` (`com.apple.provenance`) so `--sequesterRsrc` would emit `__MACOSX`.
    for target in [&app, &app.join("Contents/Info.plist"), &app.join("Contents/MacOS/aiden-desktop")] {
        let status = std::process::Command::new("/usr/bin/xattr")
            .args(["-w", "com.aiden.test-provenance", "signed-fixture"])
            .arg(target)
            .status()
            .unwrap();
        assert!(status.success(), "xattr failed on {}", target.display());
    }

    let zip_path = tmp.path().join("Aiden-Agent-1.0.0-arm64-mac.zip");
    let status = std::process::Command::new("/usr/bin/ditto")
        .args(["-c", "-k", "--norsrc", "--noextattr", "--keepParent"])
        .arg(&app)
        .arg(&zip_path)
        .status()
        .unwrap();
    assert!(status.success(), "real ditto failed");

    // Parse central directory entry names directly from the real ZIP bytes.
    let bytes = std::fs::read(&zip_path).unwrap();
    let eocd = (0..=bytes.len() - 22).rev().find(|&i| &bytes[i..i + 4] == b"PK\x05\x06").unwrap();
    let count = u16::from_le_bytes([bytes[eocd + 10], bytes[eocd + 11]]) as usize;
    let cd_offset =
        u32::from_le_bytes([bytes[eocd + 16], bytes[eocd + 17], bytes[eocd + 18], bytes[eocd + 19]]) as usize;
    let mut cursor = cd_offset;
    let mut names = Vec::with_capacity(count);
    for _ in 0..count {
        assert_eq!(&bytes[cursor..cursor + 4], b"PK\x01\x02");
        let nlen = u16::from_le_bytes([bytes[cursor + 28], bytes[cursor + 29]]) as usize;
        let elen = u16::from_le_bytes([bytes[cursor + 30], bytes[cursor + 31]]) as usize;
        let clen = u16::from_le_bytes([bytes[cursor + 32], bytes[cursor + 33]]) as usize;
        let name = std::str::from_utf8(&bytes[cursor + 46..cursor + 46 + nlen]).unwrap().to_owned();
        names.push(name);
        cursor += 46 + nlen + elen + clen;
    }

    assert!(!names.is_empty());
    assert!(
        names.iter().all(|n| n == "Aiden Agent.app" || n.starts_with("Aiden Agent.app/")),
        "unexpected non-app entries in --norsrc --noextattr ZIP: {names:?}"
    );
    assert!(
        !names.iter().any(|n| n.contains("__MACOSX") || n.contains("/._") || n.starts_with("._")),
        "ZIP must contain zero __MACOSX/AppleDouble entries: {names:?}"
    );
    assert!(names.iter().any(|n| n == "Aiden Agent.app/Contents/CodeResources"));

    let extract_dir = tmp.path().join("extracted");
    std::fs::create_dir_all(&extract_dir).unwrap();
    let extract_status = std::process::Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(&zip_path)
        .arg(&extract_dir)
        .status()
        .unwrap();
    assert!(extract_status.success());
    assert!(!extract_dir.join("__MACOSX").exists());
    assert_eq!(
        std::fs::read(extract_dir.join("Aiden Agent.app/Contents/CodeResources")).unwrap(),
        b"stapled-ticket-fixture"
    );
}

#[test]
fn w4_4_cargo_config_sets_macos_13_and_keeps_fts5_and_json() {
    let config_path = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join(".cargo/config.toml");
    let text = std::fs::read_to_string(&config_path).expect("read rust/.cargo/config.toml");
    let audit = audit_cargo_config_toml(&text).expect("rust/.cargo/config.toml must pass W4-4 audit");
    assert_eq!(audit.macosx_deployment_target.as_deref(), Some(MACOS_MIN_DEPLOYMENT_TARGET));
    let flags = audit.libsqlite3_flags.expect("LIBSQLITE3_FLAGS set");
    assert!(flags.contains("-DSQLITE_ENABLE_FTS5"));
    assert!(flags.contains("-DSQLITE_ENABLE_JSON1"));
    assert!(flags.contains("-USQLITE_ENABLE_RTREE"));
}

#[test]
fn w4_4_unwind_check_and_otool_audit_fail_closed() {
    let runner = FakePackagingRunner::new();
    verify_binary_unwind_check(Path::new("/tmp/aiden-desktop"), &runner).expect("healthy unwind-check passes");
    assert!(runner.calls.lock().unwrap().iter().any(|c| c.args == ["--unwind-check"]));

    let mut bad_runner = FakePackagingRunner::new();
    bad_runner.fail_unwind_check = true;
    let err = verify_binary_unwind_check(Path::new("/tmp/aiden-desktop"), &bad_runner).unwrap_err();
    assert!(err.contains("--unwind-check"), "expected unwind-check failure, got: {err}");

    struct FakeOtoolRunner {
        stdout: String,
    }
    impl CommandRunner for FakeOtoolRunner {
        fn run(&self, _program: &Path, _args: &[String], _env: &[(String, String)]) -> Result<CommandOutput, String> {
            Ok(CommandOutput { code: Some(0), stdout: self.stdout.clone(), stderr: String::new() })
        }
    }

    let ok_otool = FakeOtoolRunner {
        stdout: "Load command 10\n cmd LC_DYLD_CHAINED_FIXUPS\nSection\n sectname __eh_frame\n size 0x00200000\n"
            .into(),
    };
    let report =
        audit_macos_binary_otool(Path::new("/tmp/aiden-desktop"), Some(DEFAULT_MAX_EH_FRAME_BYTES), &ok_otool).unwrap();
    assert!(report.has_chained_fixups);
    assert_eq!(report.eh_frame_bytes, Some(0x20_0000));

    let missing_fixups = FakeOtoolRunner { stdout: "Section\n sectname __eh_frame\n size 0x00100000\n".into() };
    assert!(
        audit_macos_binary_otool(Path::new("/tmp/aiden-desktop"), Some(DEFAULT_MAX_EH_FRAME_BYTES), &missing_fixups)
            .is_err()
    );

    let oversized_eh = FakeOtoolRunner {
        stdout: "Load command 10\n cmd LC_DYLD_CHAINED_FIXUPS\nSection\n sectname __eh_frame\n size 0x01100000\n"
            .into(),
    };
    assert!(
        audit_macos_binary_otool(Path::new("/tmp/aiden-desktop"), Some(DEFAULT_MAX_EH_FRAME_BYTES), &oversized_eh)
            .is_err()
    );
}

#[test]
fn w4_4_package_macos_release_enforces_unwind_check_otool_and_cargo_config_gates() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    seed_common_repo(&repo, "1.0.0");
    seed_macos_speech_packages(&repo);
    let pins = seed_macos_helpers(&repo);
    let bin = tmp.path().join("aiden-desktop");
    std::fs::write(&bin, macho_arm64_bytes()).unwrap();

    let cfg = MacPackageConfig {
        version: "1.0.0".into(),
        arch: "arm64".into(),
        binary_path: bin,
        repo_root: repo.clone(),
        output_dir: tmp.path().join("out"),
        enable_auto_updates: false,
        distribution: false,
        speech_packages_dir: repo.join("node_modules"),
        browser_engine: None,
        allow_missing_vendor_apps: false,
        trial: false,
        require_browser_engine: false,
        verify_binary_format: true,
        verify_binary_version: false,
        host_platform: "macos".into(),
        vendor_pins: pins,
        signing_identity: None,
        notarization_env: None,
        create_archives: false,
    };

    // 1. Healthy run invokes both `/usr/bin/otool -l` and `--unwind-check` even with verify_binary_version=false.
    let ok_runner = FakePackagingRunner::new();
    package_macos_release(&cfg, &ok_runner).expect("healthy W4-4 macOS packaging succeeds");
    {
        let calls = ok_runner.calls.lock().unwrap();
        assert!(
            calls
                .iter()
                .any(|c| c.program == Path::new("/usr/bin/otool") && c.args.first().map(String::as_str) == Some("-l"))
        );
        assert!(calls.iter().any(|c| c.args == ["--unwind-check"]));
    }

    // 2. Failing `--unwind-check` fails closed unconditionally (even when verify_binary_version=false).
    let mut bad_unwind = FakePackagingRunner::new();
    bad_unwind.fail_unwind_check = true;
    let err = package_macos_release(&cfg, &bad_unwind).unwrap_err();
    assert!(err.contains("--unwind-check"), "expected unwind-check failure, got: {err}");

    // 3. Missing `LC_DYLD_CHAINED_FIXUPS` fails closed in `package_macos_release`.
    let mut no_fixups = FakePackagingRunner::new();
    no_fixups.otool_stdout = "Section\n  sectname __eh_frame\n  size 0x00100000\n".into();
    let err = package_macos_release(&cfg, &no_fixups).unwrap_err();
    assert!(err.contains("LC_DYLD_CHAINED_FIXUPS"), "expected chained-fixups failure, got: {err}");

    // 4. Oversized `__eh_frame` (> 12 MiB) fails closed in `package_macos_release`.
    let mut big_eh = FakePackagingRunner::new();
    big_eh.otool_stdout =
        "Load command 10\n  cmd LC_DYLD_CHAINED_FIXUPS\nSection\n  sectname __eh_frame\n  size 0x01100000\n".into();
    let err = package_macos_release(&cfg, &big_eh).unwrap_err();
    assert!(err.contains("__eh_frame"), "expected __eh_frame budget failure, got: {err}");

    // 5. Bad `rust/.cargo/config.toml` (MACOSX_DEPLOYMENT_TARGET < 13.0) fails closed in `package_macos_release`.
    std::fs::write(
        repo.join("rust/.cargo/config.toml"),
        "[env]\nMACOSX_DEPLOYMENT_TARGET = \"12.9\"\nLIBSQLITE3_FLAGS = \"-DSQLITE_ENABLE_FTS5 -DSQLITE_ENABLE_JSON1\"\n",
    )
    .unwrap();
    let err = package_macos_release(&cfg, &ok_runner).unwrap_err();
    assert!(err.contains("MACOSX_DEPLOYMENT_TARGET"), "expected cargo config audit failure, got: {err}");
}
