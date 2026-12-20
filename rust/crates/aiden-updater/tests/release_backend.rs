//! Integration tests for the v1.0 release updater backend:
//! - Desktop packaged/source environment matrix (macOS `.app`, Linux AppImage & DEB/RPM, root vs non-root)
//! - `app-update.yml` and `latest-mac.yml` / `latest-linux*.yml` parsing, semver comparison, redaction
//! - Real loopback HTTP feed fetch, redirect handling, progress, SHA-512/size verification
//! - CancellationToken / disposal, stall watchdog, lazy schedule timers, manual dialog copy
//! - AppImage atomic replace through `ReleaseUpdaterBackend`
//! - Linux DEB/RPM `pkexec` argv, cancel/fail/version-readback, and root direct-exec
//! - macOS ZIP central-directory validation, fixed `codesign`/`stapler`/`spctl` argv, swap & rollback

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "integration test fixtures fail loudly")]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_core::Platform;
use aiden_updater::backend::{
    DefaultInstallExecutor, InstallExecutor, LoopbackHttpTransport, ReleaseUpdaterBackend,
    ReleaseUpdaterBackendOptions, StagedUpdate, TransportDownloadOptions, UpdateTransport, UpdateTransportError,
};
use aiden_updater::detect::{DesktopRuntimeProbe, DetectedDesktopUpdateRuntime, detect_desktop_environment};
use aiden_updater::feed::{
    AIDEN_UPDATE_FEED_URL, UpdateAssetTarget, is_newer_version, parse_app_update_config, parse_update_feed,
    prepare_linux_update_feed, prepare_mac_update_feed, redact_url_for_log, select_feed_asset,
};
use aiden_updater::macos::{
    AIDEN_MACOS_APP_NAME, AIDEN_MACOS_BUNDLE_ID, AIDEN_SIGNING_TEAM_ID, MacOsBundleSwapOptions,
    MacOsCodeSignaturePolicy, MacOsCommandResult, MacOsInstallError, MacOsInstallTools,
    stage_and_swap_macos_bundle_with, validate_zip_bytes,
};
use aiden_updater::{
    AppUpdateCheckOutcome, AppUpdateErrorKind, AppUpdateRestartRefusal, AppUpdateRestartResult, AppUpdateService,
    AppUpdateServiceDeps, AppUpdateSnapshot, RuntimeProfile, UpdaterBackend, UpdaterDialog, UpdaterService,
    should_enable_app_updates,
};
use base64::Engine;
use sha2::{Digest, Sha512};

fn sha512_b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes))
}

/// Build a valid stored (uncompressed) ZIP archive in pure Rust for testing central-directory
/// inspection without external zip crates.
fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut cd = Vec::new();
    for (name, data) in entries {
        let offset = out.len() as u32;
        let name_bytes = name.as_bytes();
        let len = data.len() as u32;
        // Local file header
        out.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // store
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // crc
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header
        cd.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&len.to_le_bytes());
        cd.extend_from_slice(&len.to_le_bytes());
        cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&offset.to_le_bytes());
        cd.extend_from_slice(name_bytes);
    }
    let cd_offset = out.len() as u32;
    let cd_size = cd.len() as u32;
    out.extend_from_slice(&cd);
    // EOCD
    out.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

type LoopbackRoute = (String, u16, Vec<(String, String)>, Vec<u8>);

fn spawn_loopback_server(routes: Vec<LoopbackRoute>) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://127.0.0.1:{}", addr.port());
    let routes = Arc::new(routes);
    let expected = routes.len().max(1);
    let handle = std::thread::spawn(move || {
        for _ in 0..expected {
            let Ok((mut stream, _)) = listener.accept() else { break };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            let _read = reader.read_line(&mut req_line);
            loop {
                let mut hdr = String::new();
                if reader.read_line(&mut hdr).unwrap_or(0) == 0 || hdr == "\r\n" || hdr == "\n" {
                    break;
                }
            }
            let path = req_line.split_whitespace().nth(1).unwrap_or("/").to_owned();
            if let Some((_, status, headers, body)) = routes.iter().find(|(p, _, _, _)| *p == path) {
                let reason = match status {
                    200 => "OK",
                    302 => "Found",
                    _ => "Error",
                };
                let mut resp =
                    format!("HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
                for (k, v) in headers {
                    resp.push_str(&format!("{k}: {v}\r\n"));
                }
                resp.push_str("\r\n");
                let _w1 = stream.write_all(resp.as_bytes());
                let _w2 = stream.write_all(body);
            } else {
                let _w3 = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        }
    });
    (base, handle)
}

fn make_macho_arm64() -> Vec<u8> {
    let mut b = vec![0xcf, 0xfa, 0xed, 0xfe];
    b.extend_from_slice(&0x0100_000cu32.to_le_bytes()); // CPU_TYPE_ARM64
    b.extend_from_slice(&[0u8; 24]);
    b
}

fn make_macho_x86_64() -> Vec<u8> {
    let mut b = vec![0xcf, 0xfa, 0xed, 0xfe];
    b.extend_from_slice(&0x0100_0007u32.to_le_bytes()); // CPU_TYPE_X86_64
    b.extend_from_slice(&[0u8; 24]);
    b
}

fn make_macho_universal() -> Vec<u8> {
    let mut b = vec![0xca, 0xfe, 0xba, 0xbe];
    b.extend_from_slice(&2u32.to_be_bytes());
    b.extend_from_slice(&0x0100_0007u32.to_be_bytes()); // x86_64
    b.extend_from_slice(&[0u8; 16]);
    b.extend_from_slice(&0x0100_000cu32.to_be_bytes()); // arm64
    b.extend_from_slice(&[0u8; 16]);
    b
}

struct ZipTestEntry<'a> {
    cd_name: &'a str,
    lfh_name: &'a str,
    cd_method: u16,
    lfh_method: u16,
    external_attrs: u32,
    data: &'a [u8],
}

fn build_custom_zip(entries: &[ZipTestEntry<'_>]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut cd = Vec::new();
    for entry in entries {
        let offset = out.len() as u32;
        let lfh_bytes = entry.lfh_name.as_bytes();
        let cd_bytes = entry.cd_name.as_bytes();
        let len = entry.data.len() as u32;
        out.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&entry.lfh_method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(lfh_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(lfh_bytes);
        out.extend_from_slice(entry.data);

        cd.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
        cd.extend_from_slice(&((3u16 << 8) | 20u16).to_le_bytes()); // UNIX creator
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&entry.cd_method.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&len.to_le_bytes());
        cd.extend_from_slice(&len.to_le_bytes());
        cd.extend_from_slice(&(cd_bytes.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&entry.external_attrs.to_le_bytes());
        cd.extend_from_slice(&offset.to_le_bytes());
        cd.extend_from_slice(cd_bytes);
    }
    let cd_offset = out.len() as u32;
    let cd_size = cd.len() as u32;
    out.extend_from_slice(&cd);
    out.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn make_fake_macos_bundle(root: &Path, version: &str, update_url: Option<&str>) -> PathBuf {
    let app = root.join(AIDEN_MACOS_APP_NAME);
    let macos = app.join("Contents").join("MacOS");
    let resources = app.join("Contents").join("Resources");
    std::fs::create_dir_all(&macos).unwrap();
    std::fs::create_dir_all(&resources).unwrap();
    let exe = macos.join("aiden-desktop");
    std::fs::write(&exe, make_macho_arm64()).unwrap();
    std::fs::write(
        app.join("Contents").join("Info.plist"),
        format!(
            "<plist><dict><key>CFBundleIdentifier</key><string>{AIDEN_MACOS_BUNDLE_ID}</string><key>CFBundleExecutable</key><string>aiden-desktop</string><key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>"
        ),
    )
    .unwrap();
    if let Some(url) = update_url {
        std::fs::write(resources.join("app-update.yml"), format!("provider: generic\nurl: {url}\n")).unwrap();
    }
    exe
}

#[test]
fn packaged_and_source_matrix_enforces_bundle_profile_and_config_gates() {
    let tmp = aiden_testkit::TempRoot::new();
    let bundle_exe = make_fake_macos_bundle(tmp.path(), "1.0.0", Some(AIDEN_UPDATE_FEED_URL));

    // Debug build inside .app -> unpackaged, zero updates.
    let debug_probe = DesktopRuntimeProbe {
        platform: Platform::MacOs,
        arch: "arm64".into(),
        executable_path: bundle_exe.clone(),
        debug_assertions: true,
        runtime_profile_env: None,
        app_image: None,
        app_dir: None,
        mount_info: None,
        uid: Some(501),
        #[cfg(unix)]
        linux_tools: None,
        #[cfg(unix)]
        dpkg_info_dir: None,
        #[cfg(unix)]
        system_uid: None,
    };
    let debug_rt = detect_desktop_environment(&debug_probe);
    assert!(!debug_rt.environment.is_packaged);
    assert_eq!(debug_rt.environment.runtime_profile, RuntimeProfile::Development);
    assert!(!should_enable_app_updates(&debug_rt.environment));

    // Loose release binary outside .app -> unpackaged even with AIDEN_RUNTIME_PROFILE=production.
    let loose_exe = tmp.path().join("target/release/aiden-desktop");
    std::fs::create_dir_all(loose_exe.parent().unwrap()).unwrap();
    std::fs::write(&loose_exe, b"bin").unwrap();
    let loose_rt = detect_desktop_environment(&DesktopRuntimeProbe {
        executable_path: loose_exe,
        debug_assertions: false,
        runtime_profile_env: Some("production".into()),
        ..debug_probe.clone()
    });
    assert!(!loose_rt.environment.is_packaged);
    assert!(!should_enable_app_updates(&loose_rt.environment));

    // Release binary inside .app + development profile override -> disabled.
    let dev_override = detect_desktop_environment(&DesktopRuntimeProbe {
        debug_assertions: false,
        runtime_profile_env: Some("development".into()),
        ..debug_probe.clone()
    });
    assert!(dev_override.environment.is_packaged);
    assert_eq!(dev_override.environment.runtime_profile, RuntimeProfile::Development);
    assert!(!should_enable_app_updates(&dev_override.environment));

    // Release binary inside .app + production + app-update.yml -> enabled, resources == Contents/Resources!
    let prod_rt = detect_desktop_environment(&DesktopRuntimeProbe { debug_assertions: false, ..debug_probe });
    assert!(prod_rt.environment.is_packaged);
    assert_eq!(prod_rt.environment.runtime_profile, RuntimeProfile::Production);
    assert!(prod_rt.environment.update_config_exists);
    assert_eq!(prod_rt.resources_path, tmp.path().join(AIDEN_MACOS_APP_NAME).join("Contents/Resources"));
    assert_eq!(prod_rt.app_bundle_path, Some(tmp.path().join(AIDEN_MACOS_APP_NAME)));
    assert!(should_enable_app_updates(&prod_rt.environment));

    // Release binary inside .app WITHOUT app-update.yml -> disabled.
    let tmp_no_cfg = aiden_testkit::TempRoot::new();
    let no_cfg_exe = make_fake_macos_bundle(tmp_no_cfg.path(), "1.0.0", None);
    let no_cfg_rt = detect_desktop_environment(&DesktopRuntimeProbe {
        platform: Platform::MacOs,
        arch: "arm64".into(),
        executable_path: no_cfg_exe,
        debug_assertions: false,
        runtime_profile_env: None,
        app_image: None,
        app_dir: None,
        mount_info: None,
        uid: Some(501),
        #[cfg(unix)]
        linux_tools: None,
        #[cfg(unix)]
        dpkg_info_dir: None,
        #[cfg(unix)]
        system_uid: None,
    });
    assert!(!no_cfg_rt.environment.update_config_exists);
    assert!(!should_enable_app_updates(&no_cfg_rt.environment));
}

#[test]
fn feed_config_parser_semver_and_redaction_fail_closed() {
    let cfg = parse_app_update_config(&format!("provider: generic\nurl: {AIDEN_UPDATE_FEED_URL}/\n"), false).unwrap();
    assert_eq!(cfg.feed_base_url, AIDEN_UPDATE_FEED_URL);

    let gh = parse_app_update_config("provider: github\nowner: sambitcreate\nrepo: aiden-agent\n", false).unwrap();
    assert_eq!(gh.feed_base_url, AIDEN_UPDATE_FEED_URL);

    // Reject non-GitHub hosts, http:// when !allow_loopback, credentials, and query strings.
    assert!(parse_app_update_config("provider: generic\nurl: https://evil.example.com/releases\n", false).is_err());
    assert!(parse_app_update_config("provider: generic\nurl: http://127.0.0.1:8080/releases\n", false).is_err());
    assert!(parse_app_update_config("provider: generic\nurl: http://127.0.0.1:8080/releases\n", true).is_ok());
    assert!(parse_app_update_config("provider: generic\nurl: https://user:pass@github.com/a/b\n", false).is_err());
    assert!(parse_app_update_config("provider: generic\nurl: https://github.com/a/b?token=secret\n", false).is_err());

    // Semver upgrade / downgrade / prerelease checks.
    assert!(is_newer_version("1.0.0", "1.0.1", false));
    assert!(is_newer_version("1.0.0", "1.1.0", false));
    assert!(!is_newer_version("1.0.0", "1.0.0", false));
    assert!(!is_newer_version("1.1.0", "1.0.9", false));
    assert!(!is_newer_version("1.0.0", "1.1.0-beta.1", false));
    assert!(is_newer_version("1.0.0", "1.1.0-beta.1", true));

    // Query-string redaction for logs (`safeUpdaterError`).
    let redacted =
        redact_url_for_log("failed GET https://objects.githubusercontent.com/file.zip?sig=TOPSECRET&exp=123 (retry)");
    assert!(!redacted.contains("TOPSECRET"));
    assert!(redacted.contains("https://objects.githubusercontent.com/file.zip?[redacted]"));

    // Prepare + parse round-trip for macOS and Linux feeds.
    let tmp = aiden_testkit::TempRoot::new();
    std::fs::write(tmp.path().join("Aiden-Agent-1.2.0-arm64-mac.zip"), b"zip-payload").unwrap();
    let mac_feed_path = prepare_mac_update_feed(tmp.path(), "arm64", "1.2.0", false).unwrap();
    prepare_mac_update_feed(tmp.path(), "arm64", "1.2.0", true).unwrap();
    let parsed_mac = parse_update_feed(&std::fs::read_to_string(mac_feed_path).unwrap()).unwrap();
    let zip_asset = select_feed_asset(&parsed_mac, &UpdateAssetTarget::MacZip { arch: "arm64".into() }).unwrap();
    assert_eq!(zip_asset.url, "Aiden-Agent-1.2.0-arm64-mac.zip");
    assert_eq!(zip_asset.size, 11);

    for name in [
        "Aiden-Agent-1.2.0-x86_64-linux.AppImage",
        "Aiden-Agent-1.2.0-amd64-linux.deb",
        "Aiden-Agent-1.2.0-x86_64-linux.rpm",
    ] {
        std::fs::write(tmp.path().join(name), name.as_bytes()).unwrap();
    }
    let linux_feed = prepare_linux_update_feed(tmp.path(), "x64", "1.2.0", false).unwrap();
    let parsed_linux = parse_update_feed(&std::fs::read_to_string(linux_feed).unwrap()).unwrap();
    assert_eq!(
        select_feed_asset(&parsed_linux, &UpdateAssetTarget::LinuxDeb).unwrap().url,
        "Aiden-Agent-1.2.0-amd64-linux.deb"
    );
    assert_eq!(
        select_feed_asset(&parsed_linux, &UpdateAssetTarget::LinuxRpm).unwrap().url,
        "Aiden-Agent-1.2.0-x86_64-linux.rpm"
    );

    // Reject path traversal and bad SHA-512 in feeds.
    let bad_feed =
        format!("version: 1.2.0\nfiles:\n  - url: ../escape.zip\n    sha512: {}\n    size: 10\n", sha512_b64(b"x"));
    assert!(parse_update_feed(&bad_feed).is_err());
}

struct RecordingExecutor {
    calls: Mutex<Vec<StagedUpdate>>,
    outcome: Mutex<AppUpdateRestartResult>,
}

impl RecordingExecutor {
    fn new(outcome: AppUpdateRestartResult) -> Arc<Self> {
        Arc::new(Self { calls: Mutex::new(Vec::new()), outcome: Mutex::new(outcome) })
    }
}

impl InstallExecutor for RecordingExecutor {
    fn install(&self, staged: &StagedUpdate, _runtime: &DetectedDesktopUpdateRuntime) -> AppUpdateRestartResult {
        self.calls.lock().unwrap().push(staged.clone());
        *self.outcome.lock().unwrap()
    }
}

#[test]
fn loopback_end_to_end_check_redirect_download_verify_and_install_handoff() {
    let tmp = aiden_testkit::TempRoot::new();
    let zip_bytes = build_stored_zip(&[
        ("Aiden Agent.app/Contents/Info.plist", b"<plist></plist>"),
        ("Aiden Agent.app/Contents/MacOS/aiden-desktop", b"new-binary-bytes"),
    ]);
    let digest = sha512_b64(&zip_bytes);
    let feed_yaml = format!(
        "version: 1.1.0\nfiles:\n  - url: Aiden-Agent-1.1.0-arm64-mac.zip\n    sha512: {digest}\n    size: {}\npath: Aiden-Agent-1.1.0-arm64-mac.zip\nsha512: {digest}\n",
        zip_bytes.len()
    );

    let (base, server) = spawn_loopback_server(vec![
        ("/latest-mac.yml".into(), 200, vec![], feed_yaml.into_bytes()),
        (
            "/Aiden-Agent-1.1.0-arm64-mac.zip".into(),
            302,
            vec![("Location".into(), "/cdn/Aiden-Agent-1.1.0-arm64-mac.zip?sig=secret".into())],
            vec![],
        ),
        ("/cdn/Aiden-Agent-1.1.0-arm64-mac.zip?sig=secret".into(), 200, vec![], zip_bytes.clone()),
    ]);

    let exe = make_fake_macos_bundle(tmp.path(), "1.0.0", Some(&base));
    let detected = detect_desktop_environment(&DesktopRuntimeProbe {
        platform: Platform::MacOs,
        arch: "arm64".into(),
        executable_path: exe,
        debug_assertions: false,
        runtime_profile_env: None,
        app_image: None,
        app_dir: None,
        mount_info: None,
        uid: Some(501),
        #[cfg(unix)]
        linux_tools: None,
        #[cfg(unix)]
        dpkg_info_dir: None,
        #[cfg(unix)]
        system_uid: None,
    });
    assert!(should_enable_app_updates(&detected.environment));

    let executor = RecordingExecutor::new(AppUpdateRestartResult::Accepted);
    let executor_for_backend: Arc<dyn InstallExecutor> = executor.clone();
    let staging_dir = tmp.path().join("staging");
    let dialogs: Arc<Mutex<Vec<UpdaterDialog>>> = Arc::default();
    let dialogs_c = Arc::clone(&dialogs);
    let env_for_service = detected.environment.clone();

    let service = AppUpdateService::new(AppUpdateServiceDeps {
        environment: env_for_service.clone(),
        load_backend: Arc::new(move || {
            let mut opts = ReleaseUpdaterBackendOptions::production(
                "1.0.0".into(),
                detected.clone(),
                staging_dir.clone(),
                Arc::new(LoopbackHttpTransport),
            );
            opts.executor = Arc::clone(&executor_for_backend);
            opts.allow_loopback_feed = true;
            Arc::new(ReleaseUpdaterBackend::new(opts)) as Arc<dyn UpdaterBackend>
        }),
        show_dialog: Arc::new(move |d| dialogs_c.lock().unwrap().push(d)),
        register_loopback_port: Arc::new(|_| Box::new(|| {})),
    })
    .with_app_version("1.0.0");

    let seen_states: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen_c = Arc::clone(&seen_states);
    let _sub = service.subscribe(Arc::new(move |snap| {
        seen_c.lock().unwrap().push(snap.status_name().to_owned());
    }));

    let mut facade = UpdaterService::with_app_service(env_for_service, service, false);
    assert!(facade.capabilities().app_updates);
    assert!(!facade.capabilities().app_update_needs_password);

    let outcome = facade.check_now_async(true).unwrap().wait().outcome;
    assert_eq!(outcome, AppUpdateCheckOutcome::Ready);
    assert_eq!(facade.snapshot(), AppUpdateSnapshot::Ready { version: "1.1.0".into() });
    let states = seen_states.lock().unwrap().clone();
    assert!(states.contains(&"checking".to_owned()));
    assert!(states.contains(&"downloading".to_owned()));
    assert_eq!(states.last().map(String::as_str), Some("ready"));

    let shown = dialogs.lock().unwrap().clone();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].title, "Update ready");
    assert!(shown[0].message.contains("1.1.0"));

    assert_eq!(facade.restart_to_update(), AppUpdateRestartResult::Accepted);
    let installed = executor.calls.lock().unwrap();
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].version, "1.1.0");
    assert_eq!(std::fs::read(&installed[0].installer_path).unwrap(), zip_bytes);
    server.join().unwrap();
}

struct StallingTransport {
    feed_yaml: String,
    started: Arc<(Mutex<bool>, Condvar)>,
    allow_finish: Arc<AtomicBool>,
}

impl UpdateTransport for StallingTransport {
    fn fetch_text(&self, _url: &str, _timeout_ms: u64, _max_bytes: usize) -> Result<String, UpdateTransportError> {
        Ok(self.feed_yaml.clone())
    }

    fn download_to_file(&self, options: TransportDownloadOptions<'_>) -> Result<u64, UpdateTransportError> {
        {
            let (lock, cv) = &*self.started;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        // Block cleanly on a channel waiting for cancellation (simulating a stalled download).
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        options.cancel.on_cancel(move || {
            let _sent = tx.send(());
        });
        let _recv = rx.recv_timeout(Duration::from_secs(5));
        if options.cancel.is_cancelled() || !self.allow_finish.load(Ordering::SeqCst) {
            return Err(UpdateTransportError::Cancelled);
        }
        Ok(0)
    }
}

#[test]
fn stall_watchdog_cancels_stalled_download_and_cleans_partial_file() {
    let tmp = aiden_testkit::TempRoot::new();
    let exe = make_fake_macos_bundle(tmp.path(), "1.0.0", Some("http://127.0.0.1:9999"));
    let detected = detect_desktop_environment(&DesktopRuntimeProbe {
        platform: Platform::MacOs,
        arch: "arm64".into(),
        executable_path: exe,
        debug_assertions: false,
        runtime_profile_env: None,
        app_image: None,
        app_dir: None,
        mount_info: None,
        uid: Some(501),
        #[cfg(unix)]
        linux_tools: None,
        #[cfg(unix)]
        dpkg_info_dir: None,
        #[cfg(unix)]
        system_uid: None,
    });
    let feed_yaml = format!(
        "version: 1.2.0\nfiles:\n  - url: Aiden-Agent-1.2.0-arm64-mac.zip\n    sha512: {}\n    size: 1024\n",
        sha512_b64(b"data")
    );
    let staging_dir = tmp.path().join("staging");
    let transport = Arc::new(StallingTransport {
        feed_yaml,
        started: Arc::new((Mutex::new(false), Condvar::new())),
        allow_finish: Arc::new(AtomicBool::new(false)),
    });
    let mut opts =
        ReleaseUpdaterBackendOptions::production("1.0.0".into(), detected.clone(), staging_dir.clone(), transport);
    opts.allow_loopback_feed = true;
    opts.stall_timeout_ms = 60;
    let backend = Arc::new(ReleaseUpdaterBackend::new(opts));
    let backend_c = Arc::clone(&backend);
    let service = AppUpdateService::new(AppUpdateServiceDeps {
        environment: detected.environment,
        load_backend: Arc::new(move || Arc::clone(&backend_c) as Arc<dyn UpdaterBackend>),
        show_dialog: Arc::new(|_| {}),
        register_loopback_port: Arc::new(|_| Box::new(|| {})),
    });

    let outcome = service.check_now(false).wait().outcome;
    assert_eq!(outcome, AppUpdateCheckOutcome::Failed);
    assert_eq!(
        service.snapshot(),
        AppUpdateSnapshot::Error { version: Some("1.2.0".into()), error: AppUpdateErrorKind::DownloadFailed }
    );
    assert!(backend.last_error().unwrap_or_default().contains("stalled"));
    // No leftover `.part` temp file in staging dir.
    let leftovers: Vec<_> = std::fs::read_dir(&staging_dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
        .collect();
    assert!(leftovers.is_empty(), "partial download must be removed on stall");
}

#[test]
fn corrupt_sha512_fails_closed_and_cleans_up_temp_file() {
    let tmp = aiden_testkit::TempRoot::new();
    let payload = b"corrupted-bytes".to_vec();
    let wrong_digest = sha512_b64(b"expected-different-bytes");
    let feed_yaml = format!(
        "version: 1.3.0\nfiles:\n  - url: Aiden-Agent-1.3.0-arm64-mac.zip\n    sha512: {wrong_digest}\n    size: {}\n",
        payload.len()
    );
    let (base, server) = spawn_loopback_server(vec![
        ("/latest-mac.yml".into(), 200, vec![], feed_yaml.into_bytes()),
        ("/Aiden-Agent-1.3.0-arm64-mac.zip".into(), 200, vec![], payload),
    ]);
    let exe = make_fake_macos_bundle(tmp.path(), "1.0.0", Some(&base));
    let detected = detect_desktop_environment(&DesktopRuntimeProbe {
        platform: Platform::MacOs,
        arch: "arm64".into(),
        executable_path: exe,
        debug_assertions: false,
        runtime_profile_env: None,
        app_image: None,
        app_dir: None,
        mount_info: None,
        uid: Some(501),
        #[cfg(unix)]
        linux_tools: None,
        #[cfg(unix)]
        dpkg_info_dir: None,
        #[cfg(unix)]
        system_uid: None,
    });
    let staging_dir = tmp.path().join("staging");
    let mut opts = ReleaseUpdaterBackendOptions::production(
        "1.0.0".into(),
        detected.clone(),
        staging_dir.clone(),
        Arc::new(LoopbackHttpTransport),
    );
    opts.allow_loopback_feed = true;
    let backend = Arc::new(ReleaseUpdaterBackend::new(opts));
    let backend_c = Arc::clone(&backend);
    let service = AppUpdateService::new(AppUpdateServiceDeps {
        environment: detected.environment,
        load_backend: Arc::new(move || Arc::clone(&backend_c) as Arc<dyn UpdaterBackend>),
        show_dialog: Arc::new(|_| {}),
        register_loopback_port: Arc::new(|_| Box::new(|| {})),
    });

    assert_eq!(service.check_now(false).wait().outcome, AppUpdateCheckOutcome::Failed);
    assert!(backend.staged_update().is_none());
    assert!(std::fs::read_dir(&staging_dir).unwrap().next().is_none());
    server.join().unwrap();
}

#[test]
fn start_with_schedule_is_lazy_and_stops_on_dispose_without_loading_backend() {
    let loaded = Arc::new(AtomicUsize::new(0));
    let loaded_c = Arc::clone(&loaded);
    let service = AppUpdateService::new(AppUpdateServiceDeps {
        environment: aiden_updater::AppUpdaterEnvironment {
            is_packaged: true,
            platform: Platform::MacOs,
            runtime_profile: RuntimeProfile::Production,
            update_config_exists: true,
            linux_appimage_eligible: false,
            linux_package_eligible: false,
        },
        load_backend: Arc::new(move || {
            loaded_c.fetch_add(1, Ordering::SeqCst);
            panic!("backend must never load if disposed before initial timer fires");
        }),
        show_dialog: Arc::new(|_| {}),
        register_loopback_port: Arc::new(|_| Box::new(|| {})),
    });
    service.start_with_schedule(Duration::from_secs(60), Duration::from_secs(60));
    assert_eq!(loaded.load(Ordering::SeqCst), 0);
    service.dispose();
    assert_eq!(loaded.load(Ordering::SeqCst), 0);
}

#[test]
fn macos_zip_validation_and_bundle_swap_verify_fixed_argv_and_rollback() {
    // ZIP safety validation.
    let good_zip = build_stored_zip(&[
        ("Aiden Agent.app/Contents/Info.plist", b"plist"),
        ("Aiden Agent.app/Contents/MacOS/aiden-desktop", b"bin"),
    ]);
    assert_eq!(validate_zip_bytes(&good_zip).unwrap(), 2);

    let traversal_zip = build_stored_zip(&[("Aiden Agent.app/../../etc/passwd", b"x")]);
    assert!(matches!(validate_zip_bytes(&traversal_zip), Err(MacOsInstallError::UnsafeArchive(_))));

    let outside_zip = build_stored_zip(&[("Other.app/Contents/Info.plist", b"x")]);
    assert!(matches!(validate_zip_bytes(&outside_zip), Err(MacOsInstallError::UnsafeArchive(_))));

    let abs_zip = build_stored_zip(&[("/Applications/Aiden Agent.app/Contents/Info.plist", b"x")]);
    assert!(matches!(validate_zip_bytes(&abs_zip), Err(MacOsInstallError::UnsafeArchive(_))));

    // Successful bundle swap with fixed command argv verification.
    let tmp = aiden_testkit::TempRoot::new();
    let _old_exe = make_fake_macos_bundle(tmp.path(), "1.0.0", Some(AIDEN_UPDATE_FEED_URL));
    let target_app = tmp.path().join(AIDEN_MACOS_APP_NAME);
    let archive_path = tmp.path().join("Aiden-Agent-1.1.0-arm64-mac.zip");
    std::fs::write(&archive_path, &good_zip).unwrap();

    let commands: Mutex<Vec<(PathBuf, Vec<String>)>> = Mutex::default();
    let policy = MacOsCodeSignaturePolicy::default();
    let tools = MacOsInstallTools::default();
    let mut runner = |bin: &Path, args: &[String]| -> MacOsCommandResult {
        commands.lock().unwrap().push((bin.to_path_buf(), args.to_vec()));
        if bin == Path::new("/usr/bin/ditto") {
            let extract_dir = Path::new(&args[3]);
            let _ = make_fake_macos_bundle(extract_dir, "1.1.0", Some(AIDEN_UPDATE_FEED_URL));
            return MacOsCommandResult { code: Some(0), ..Default::default() };
        }
        if bin == Path::new("/usr/bin/codesign") && args.first().map(String::as_str) == Some("-dvvv") {
            return MacOsCommandResult {
                code: Some(0),
                stderr: format!(
                    "CodeDirectory v=20500 size=512 flags=0x10000(runtime) hashes=12+7 location=embedded\nAuthority=Developer ID Application: Sambit Biswas ({AIDEN_SIGNING_TEAM_ID})\nTeamIdentifier={AIDEN_SIGNING_TEAM_ID}\n"
                ),
                ..Default::default()
            };
        }
        MacOsCommandResult { code: Some(0), ..Default::default() }
    };

    let swapped = stage_and_swap_macos_bundle_with(MacOsBundleSwapOptions {
        target_app_bundle: &target_app,
        archive_zip: &archive_path,
        expected_sha512: &sha512_b64(&good_zip),
        expected_size: good_zip.len() as u64,
        expected_version: "1.1.0",
        expected_arch: Some("arm64"),
        policy: &policy,
        tools: &tools,
        relaunch: true,
        skip_zip_header_check: false,
        run: &mut runner,
    })
    .unwrap();
    assert_eq!(swapped, target_app);
    assert!(std::fs::read_to_string(target_app.join("Contents/Info.plist")).unwrap().contains("1.1.0"));

    let recorded = commands.lock().unwrap();
    assert_eq!(recorded[0].0, Path::new("/usr/bin/ditto"));
    assert_eq!(recorded[0].1[..2], ["-x", "-k"]);
    assert_eq!(recorded[1].0, Path::new("/usr/bin/codesign"));
    assert_eq!(recorded[1].1[..4], ["--verify", "--deep", "--strict", "--verbose=2"]);
    assert!(recorded[1].1[4].contains(AIDEN_SIGNING_TEAM_ID));
    assert_eq!(recorded[2].0, Path::new("/usr/bin/codesign"));
    assert_eq!(recorded[2].1[..2], ["-dvvv", "--verbose=4"]);
    assert_eq!(recorded[3].0, Path::new("/usr/bin/xcrun"));
    assert_eq!(recorded[3].1[..2], ["stapler", "validate"]);
    assert_eq!(recorded[4].0, Path::new("/usr/sbin/spctl"));
    assert_eq!(recorded[4].1[..4], ["--assess", "--type", "execute", "--verbose=4"]);
    assert_eq!(recorded[5].0, Path::new("/usr/bin/open"));
    assert_eq!(recorded[5].1[0], "-n");

    // Failed codesign leaves existing 1.1.0 bundle untouched!
    let mut failing_codesign = |bin: &Path, args: &[String]| -> MacOsCommandResult {
        if bin == Path::new("/usr/bin/ditto") {
            let extract_dir = Path::new(&args[3]);
            let _ = make_fake_macos_bundle(extract_dir, "1.2.0", Some(AIDEN_UPDATE_FEED_URL));
            return MacOsCommandResult { code: Some(0), ..Default::default() };
        }
        if bin == Path::new("/usr/bin/codesign") {
            return MacOsCommandResult { code: Some(1), stderr: "invalid signature".into(), ..Default::default() };
        }
        MacOsCommandResult { code: Some(0), ..Default::default() }
    };
    let err = stage_and_swap_macos_bundle_with(MacOsBundleSwapOptions {
        target_app_bundle: &target_app,
        archive_zip: &archive_path,
        expected_sha512: &sha512_b64(&good_zip),
        expected_size: good_zip.len() as u64,
        expected_version: "1.2.0",
        expected_arch: Some("arm64"),
        policy: &policy,
        tools: &tools,
        relaunch: false,
        skip_zip_header_check: false,
        run: &mut failing_codesign,
    })
    .unwrap_err();
    assert_eq!(err, MacOsInstallError::CodesignFailed);
    assert!(
        std::fs::read_to_string(target_app.join("Contents/Info.plist")).unwrap().contains("1.1.0"),
        "failed codesign must leave the current bundle intact"
    );
}

#[cfg(unix)]
#[test]
fn appimage_full_download_and_atomic_replace_through_backend() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let tmp = aiden_testkit::TempRoot::new();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let app_dir = root.join("mount");
    let resources = app_dir.join("resources");
    std::fs::create_dir_all(&resources).unwrap();
    let exe = app_dir.join("aiden-agent");
    std::fs::write(&exe, b"bin").unwrap();

    let mut old_image_bytes = b"\x7fELF\x02\x01\x01\x00AI\x02old-appimage-v1".to_vec();
    old_image_bytes.extend_from_slice(&[0u8; 32]);
    let app_image = root.join("Aiden-Agent-Portable.AppImage");
    std::fs::write(&app_image, &old_image_bytes).unwrap();
    std::fs::set_permissions(&app_image, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut new_image_bytes = b"\x7fELF\x02\x01\x01\x00AI\x02new-appimage-v2".to_vec();
    new_image_bytes.extend_from_slice(&[7u8; 64]);
    let new_sha = sha512_b64(&new_image_bytes);
    let feed_yaml = format!(
        "version: 1.4.0\nfiles:\n  - url: Aiden-Agent-1.4.0-x86_64-linux.AppImage\n    sha512: {new_sha}\n    size: {}\npath: Aiden-Agent-1.4.0-x86_64-linux.AppImage\nsha512: {new_sha}\n",
        new_image_bytes.len()
    );

    let (base, server) = spawn_loopback_server(vec![
        ("/latest-linux.yml".into(), 200, vec![], feed_yaml.into_bytes()),
        ("/Aiden-Agent-1.4.0-x86_64-linux.AppImage".into(), 200, vec![], new_image_bytes.clone()),
    ]);
    std::fs::write(resources.join("app-update.yml"), format!("provider: generic\nurl: {base}\n")).unwrap();
    std::fs::write(resources.join("package-type"), "appimage\n").unwrap();

    let uid = std::fs::metadata(&app_image).unwrap().uid();
    let mount_info = format!("42 1 0:42 / {} ro - fuse.appimage /dev/fuse ro\n", app_dir.display());
    let detected = detect_desktop_environment(&DesktopRuntimeProbe {
        platform: Platform::Linux,
        arch: "x64".into(),
        executable_path: exe,
        debug_assertions: false,
        runtime_profile_env: None,
        app_image: Some(app_image.clone()),
        app_dir: Some(app_dir),
        mount_info: Some(mount_info),
        uid: Some(uid),
        linux_tools: None,
        dpkg_info_dir: None,
        system_uid: None,
    });
    assert!(detected.environment.linux_appimage_eligible);
    assert!(should_enable_app_updates(&detected.environment));

    let staging = root.join("staging");
    let mut opts = ReleaseUpdaterBackendOptions::production(
        "1.0.0".into(),
        detected.clone(),
        staging,
        Arc::new(LoopbackHttpTransport),
    );
    opts.allow_loopback_feed = true;
    opts.executor = Arc::new(DefaultInstallExecutor { relaunch_after_install: false, ..Default::default() });
    let backend = Arc::new(ReleaseUpdaterBackend::new(opts));
    let backend_c = Arc::clone(&backend);

    let service = AppUpdateService::new(AppUpdateServiceDeps {
        environment: detected.environment,
        load_backend: Arc::new(move || Arc::clone(&backend_c) as Arc<dyn UpdaterBackend>),
        show_dialog: Arc::new(|_| {}),
        register_loopback_port: Arc::new(|_| Box::new(|| {})),
    });
    assert_eq!(service.check_now(false).wait().outcome, AppUpdateCheckOutcome::Ready);
    assert_eq!(service.install_update_with_relaunch(false), AppUpdateRestartResult::Accepted);
    assert_eq!(service.snapshot(), aiden_updater::IDLE_APP_UPDATE_SNAPSHOT);
    // Original filename preserved, exact new bytes written, executable mode 0755 preserved.
    assert_eq!(std::fs::read(&app_image).unwrap(), new_image_bytes);
    assert_eq!(std::fs::metadata(&app_image).unwrap().permissions().mode() & 0o777, 0o755);
    server.join().unwrap();
}

#[cfg(unix)]
#[test]
fn linux_deb_capabilities_distinguish_root_vs_non_root_password_prompt() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let tmp = aiden_testkit::TempRoot::new();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let install_dir = root.join("opt/Aiden Agent");
    let resources = install_dir.join("resources");
    let helpers = install_dir.join("Helpers");
    let tools_dir = root.join("bin");
    let dpkg_info = root.join("dpkg-info");
    for d in [&install_dir, &resources, &helpers, &tools_dir, &dpkg_info] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let exe = install_dir.join("aiden-agent");
    std::fs::write(&exe, b"bin").unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let helper = helpers.join("aiden-package-install");
    std::fs::write(&helper, b"#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(resources.join("package-type"), "deb\n").unwrap();
    std::fs::write(resources.join("app-update.yml"), format!("provider: generic\nurl: {AIDEN_UPDATE_FEED_URL}\n"))
        .unwrap();
    std::fs::write(dpkg_info.join("aiden-agent.list"), format!("{}\n", exe.display())).unwrap();

    let make_tool = |name: &str| {
        let p = tools_dir.join(name);
        std::fs::write(&p, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    };
    let tools = aiden_updater::linux_package::LinuxPackageTools {
        pkexec: make_tool("pkexec"),
        apt_get: make_tool("apt-get"),
        dpkg_deb: make_tool("dpkg-deb"),
        dpkg_query: make_tool("dpkg-query"),
        dnf: make_tool("dnf"),
        rpm: make_tool("rpm"),
    };
    let owner_uid = std::fs::metadata(&exe).unwrap().uid();

    // Non-root user -> app_update_needs_password == true.
    let probe_user = DesktopRuntimeProbe {
        platform: Platform::Linux,
        arch: "x64".into(),
        executable_path: exe.clone(),
        debug_assertions: false,
        runtime_profile_env: None,
        app_image: None,
        app_dir: None,
        mount_info: None,
        uid: Some(1000),
        linux_tools: Some(tools.clone()),
        dpkg_info_dir: Some(dpkg_info.clone()),
        system_uid: Some(owner_uid),
    };
    let rt_user = detect_desktop_environment(&probe_user);
    assert!(rt_user.environment.linux_package_eligible);
    let svc_user = UpdaterService::for_desktop(rt_user.environment.clone(), rt_user.linux_package.clone());
    assert!(svc_user.capabilities().app_updates);
    assert!(svc_user.capabilities().app_update_needs_password);

    // Root user (uid 0) -> app_update_needs_password == false (TS app-updater.ts:168).
    let rt_root = detect_desktop_environment(&DesktopRuntimeProbe { uid: Some(0), ..probe_user });
    assert!(rt_root.environment.linux_package_eligible);
    let mut svc_root = UpdaterService::for_desktop(rt_root.environment, rt_root.linux_package.clone());
    assert!(svc_root.capabilities().app_updates);
    assert!(!svc_root.capabilities().app_update_needs_password);

    // Exercise pkexec outcome mapping on UpdaterService: exit 126 -> InstallCancelled, exit 3 -> InstallFailed,
    // exit 0 + matching dpkg-query version -> Accepted, and root invokes helper directly without pkexec.
    let deb_file = root.join("Aiden-Agent-1.5.0-amd64-linux.deb");
    let deb_bytes = b"deb-bytes";
    std::fs::write(&deb_file, deb_bytes).unwrap();
    let staged = aiden_updater::StagedLinuxPackage {
        kind: aiden_updater::linux_package::LinuxPackageKind::Deb,
        installer: deb_file,
        sha512: sha512_b64(deb_bytes),
        version: "1.5.0".into(),
    };
    let mut non_root_rt = rt_user.linux_package.clone().unwrap();
    non_root_rt.uid = Some(1000);
    let mut svc_install = UpdaterService::for_desktop(rt_user.environment.clone(), Some(non_root_rt.clone()));
    svc_install.stage_linux_package(staged.clone());
    assert_eq!(svc_install.snapshot(), AppUpdateSnapshot::Ready { version: "1.5.0".into() });

    let mut cancel_calls = Vec::new();
    let res_cancel = svc_install.install_staged_linux_package_with(&staged, &non_root_rt, &mut |file, args| {
        cancel_calls.push((file.to_path_buf(), args.to_vec()));
        aiden_updater::linux_package::CommandResult { code: Some(126), ..Default::default() }
    });
    assert_eq!(res_cancel, AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::InstallCancelled));
    assert_eq!(cancel_calls[0].0, tools.pkexec);
    assert_eq!(cancel_calls[0].1[0], helper.to_string_lossy());
    assert_eq!(cancel_calls[0].1[1], "deb");
    // Staged package remains ready after a cancelled password prompt.
    assert_eq!(svc_install.snapshot(), AppUpdateSnapshot::Ready { version: "1.5.0".into() });

    let res_bad = svc_install.install_staged_linux_package_with(&staged, &non_root_rt, &mut |_, _| {
        aiden_updater::linux_package::CommandResult { code: Some(3), ..Default::default() }
    });
    assert_eq!(res_bad, AppUpdateRestartResult::Refused(AppUpdateRestartRefusal::InstallFailed));

    // Root uid invokes helper directly without pkexec, then verifies version via dpkg-query.
    let root_rt = rt_root.linux_package.clone().unwrap();
    let mut root_calls = Vec::new();
    let res_ok = svc_root.install_staged_linux_package_with(&staged, &root_rt, &mut |file, args| {
        root_calls.push((file.to_path_buf(), args.to_vec()));
        if file == tools.dpkg_query {
            aiden_updater::linux_package::CommandResult {
                code: Some(0),
                stdout: "1.5.0\n".into(),
                ..Default::default()
            }
        } else {
            aiden_updater::linux_package::CommandResult { code: Some(0), ..Default::default() }
        }
    });
    assert_eq!(res_ok, AppUpdateRestartResult::Accepted);
    assert_eq!(root_calls[0].0, helper);
    assert_eq!(root_calls[1].0, tools.dpkg_query);
}

#[test]
fn macos_zip_rejects_symlinks_special_files_duplicates_and_local_central_mismatches() {
    // Symlink entry (0o120777 << 16).
    let symlink_zip = build_custom_zip(&[ZipTestEntry {
        cd_name: "Aiden Agent.app/Contents/escape",
        lfh_name: "Aiden Agent.app/Contents/escape",
        cd_method: 0,
        lfh_method: 0,
        external_attrs: 0o120_777 << 16,
        data: b"/tmp/target",
    }]);
    assert!(matches!(validate_zip_bytes(&symlink_zip), Err(MacOsInstallError::UnsafeArchive(_))));

    // FIFO special file (0o010644 << 16).
    let fifo_zip = build_custom_zip(&[ZipTestEntry {
        cd_name: "Aiden Agent.app/Contents/pipe",
        lfh_name: "Aiden Agent.app/Contents/pipe",
        cd_method: 0,
        lfh_method: 0,
        external_attrs: 0o010_644 << 16,
        data: b"",
    }]);
    assert!(matches!(validate_zip_bytes(&fifo_zip), Err(MacOsInstallError::UnsafeArchive(_))));

    // Setuid regular file (0o104755 << 16).
    let setuid_zip = build_custom_zip(&[ZipTestEntry {
        cd_name: "Aiden Agent.app/Contents/MacOS/aiden-desktop",
        lfh_name: "Aiden Agent.app/Contents/MacOS/aiden-desktop",
        cd_method: 0,
        lfh_method: 0,
        external_attrs: 0o104_755 << 16,
        data: b"bin",
    }]);
    assert!(matches!(validate_zip_bytes(&setuid_zip), Err(MacOsInstallError::UnsafeArchive(_))));

    // Case-insensitive duplicate (APFS/HFS+ collision).
    let dup_zip = build_custom_zip(&[
        ZipTestEntry {
            cd_name: "Aiden Agent.app/Contents/Info.plist",
            lfh_name: "Aiden Agent.app/Contents/Info.plist",
            cd_method: 0,
            lfh_method: 0,
            external_attrs: 0o100_644 << 16,
            data: b"good",
        },
        ZipTestEntry {
            cd_name: "Aiden Agent.app/Contents/info.plist",
            lfh_name: "Aiden Agent.app/Contents/info.plist",
            cd_method: 0,
            lfh_method: 0,
            external_attrs: 0o100_644 << 16,
            data: b"evil",
        },
    ]);
    assert!(matches!(validate_zip_bytes(&dup_zip), Err(MacOsInstallError::UnsafeArchive(_))));

    // Local vs central filename mismatch.
    let name_mismatch = build_custom_zip(&[ZipTestEntry {
        cd_name: "Aiden Agent.app/Contents/Info.plist",
        lfh_name: "Aiden Agent.app/Contents/Evil.plist",
        cd_method: 0,
        lfh_method: 0,
        external_attrs: 0o100_644 << 16,
        data: b"x",
    }]);
    assert!(matches!(validate_zip_bytes(&name_mismatch), Err(MacOsInstallError::UnsafeArchive(_))));

    // Local vs central compression method mismatch.
    let method_mismatch = build_custom_zip(&[ZipTestEntry {
        cd_name: "Aiden Agent.app/Contents/Info.plist",
        lfh_name: "Aiden Agent.app/Contents/Info.plist",
        cd_method: 0,
        lfh_method: 8,
        external_attrs: 0o100_644 << 16,
        data: b"x",
    }]);
    assert!(matches!(validate_zip_bytes(&method_mismatch), Err(MacOsInstallError::UnsafeArchive(_))));
}

#[test]
fn macos_zip_accepts_safe_macosx_metadata_and_real_ditto_and_rejects_malicious_macosx() {
    // 1. Strictly scoped `__MACOSX/` AppleDouble metadata for `Aiden Agent.app` is accepted.
    let benign_macosx = build_custom_zip(&[
        ZipTestEntry {
            cd_name: "Aiden Agent.app/Contents/Info.plist",
            lfh_name: "Aiden Agent.app/Contents/Info.plist",
            cd_method: 0,
            lfh_method: 0,
            external_attrs: 0o100_644 << 16,
            data: b"<plist/>",
        },
        ZipTestEntry {
            cd_name: "__MACOSX/",
            lfh_name: "__MACOSX/",
            cd_method: 0,
            lfh_method: 0,
            external_attrs: 0o040_755 << 16,
            data: b"",
        },
        ZipTestEntry {
            cd_name: "__MACOSX/._Aiden Agent.app",
            lfh_name: "__MACOSX/._Aiden Agent.app",
            cd_method: 0,
            lfh_method: 0,
            external_attrs: 0o100_644 << 16,
            data: b"\x00\x05\x16\x07",
        },
        ZipTestEntry {
            cd_name: "__MACOSX/Aiden Agent.app/",
            lfh_name: "__MACOSX/Aiden Agent.app/",
            cd_method: 0,
            lfh_method: 0,
            external_attrs: 0o040_755 << 16,
            data: b"",
        },
        ZipTestEntry {
            cd_name: "__MACOSX/Aiden Agent.app/Contents/",
            lfh_name: "__MACOSX/Aiden Agent.app/Contents/",
            cd_method: 0,
            lfh_method: 0,
            external_attrs: 0o040_755 << 16,
            data: b"",
        },
        ZipTestEntry {
            cd_name: "__MACOSX/Aiden Agent.app/Contents/._Info.plist",
            lfh_name: "__MACOSX/Aiden Agent.app/Contents/._Info.plist",
            cd_method: 0,
            lfh_method: 0,
            external_attrs: 0o100_644 << 16,
            data: b"\x00\x05\x16\x07",
        },
    ]);
    assert_eq!(validate_zip_bytes(&benign_macosx), Ok(6));

    // 2. Malicious or out-of-scope `__MACOSX` entries are rejected.
    for bad_name in [
        "__MACOSX/Other.app/._Info.plist",
        "__MACOSX/._Other.app",
        "__MACOSX/../Aiden Agent.app/._Info.plist",
        "__MACOSX/Aiden Agent.app/Contents/evil.sh",
        "__MACOSX/Aiden Agent.app/Contents/._",
    ] {
        let bad_zip = build_custom_zip(&[
            ZipTestEntry {
                cd_name: "Aiden Agent.app/Contents/Info.plist",
                lfh_name: "Aiden Agent.app/Contents/Info.plist",
                cd_method: 0,
                lfh_method: 0,
                external_attrs: 0o100_644 << 16,
                data: b"<plist/>",
            },
            ZipTestEntry {
                cd_name: bad_name,
                lfh_name: bad_name,
                cd_method: 0,
                lfh_method: 0,
                external_attrs: 0o100_644 << 16,
                data: b"bad",
            },
        ]);
        assert!(
            matches!(validate_zip_bytes(&bad_zip), Err(MacOsInstallError::UnsafeArchive(_))),
            "expected UnsafeArchive for {bad_name}"
        );
    }

    // Symlink inside `__MACOSX/` must still be rejected.
    let symlink_in_macosx = build_custom_zip(&[
        ZipTestEntry {
            cd_name: "Aiden Agent.app/Contents/Info.plist",
            lfh_name: "Aiden Agent.app/Contents/Info.plist",
            cd_method: 0,
            lfh_method: 0,
            external_attrs: 0o100_644 << 16,
            data: b"<plist/>",
        },
        ZipTestEntry {
            cd_name: "__MACOSX/Aiden Agent.app/Contents/._link",
            lfh_name: "__MACOSX/Aiden Agent.app/Contents/._link",
            cd_method: 0,
            lfh_method: 0,
            external_attrs: 0o120_777 << 16,
            data: b"/etc/passwd",
        },
    ]);
    assert!(matches!(validate_zip_bytes(&symlink_in_macosx), Err(MacOsInstallError::UnsafeArchive(_))));

    // 3. Real macOS `/usr/bin/ditto` + `/usr/bin/xattr` round-trip proving:
    //    (a) packaging's `--norsrc --noextattr` emits zero `__MACOSX` entries and passes validator + extraction;
    //    (b) legacy `--sequesterRsrc` emits real `__MACOSX` entries that are ALSO accepted safely.
    #[cfg(target_os = "macos")]
    {
        let tmp = aiden_testkit::TempRoot::new();
        let exe = make_fake_macos_bundle(tmp.path(), "1.9.0", Some(AIDEN_UPDATE_FEED_URL));
        std::fs::write(&exe, make_macho_arm64()).unwrap();
        let app = tmp.path().join(AIDEN_MACOS_APP_NAME);
        std::fs::write(app.join("Contents/CodeResources"), b"stapled-ticket-bytes").unwrap();

        for target in [&app, &app.join("Contents/Info.plist"), &exe] {
            let status = std::process::Command::new("/usr/bin/xattr")
                .args(["-w", "com.aiden.test-provenance", "1"])
                .arg(target)
                .status()
                .unwrap();
            assert!(status.success(), "xattr failed on {}", target.display());
        }

        // (a) Production packaging flags: `--norsrc --noextattr --keepParent`
        let clean_zip = tmp.path().join("clean-mac.zip");
        let status = std::process::Command::new("/usr/bin/ditto")
            .args(["-c", "-k", "--norsrc", "--noextattr", "--keepParent"])
            .arg(&app)
            .arg(&clean_zip)
            .status()
            .unwrap();
        assert!(status.success(), "ditto --norsrc --noextattr failed");
        let clean_bytes = std::fs::read(&clean_zip).unwrap();
        assert!(
            !clean_bytes.windows(8).any(|w| w == b"__MACOSX"),
            "clean ditto ZIP must contain zero __MACOSX metadata"
        );
        let clean_entries = aiden_updater::macos::validate_zip_archive_entries(&clean_zip).unwrap();
        assert!(clean_entries >= 4);

        // (b) `--sequesterRsrc` ZIP with real `__MACOSX` entries from xattrs
        let rsrc_zip = tmp.path().join("rsrc-mac.zip");
        let status = std::process::Command::new("/usr/bin/ditto")
            .args(["-c", "-k", "--sequesterRsrc", "--keepParent"])
            .arg(&app)
            .arg(&rsrc_zip)
            .status()
            .unwrap();
        assert!(status.success(), "ditto --sequesterRsrc failed");
        let rsrc_bytes = std::fs::read(&rsrc_zip).unwrap();
        assert!(
            rsrc_bytes.windows(8).any(|w| w == b"__MACOSX"),
            "fixture must exercise real __MACOSX entries emitted by ditto --sequesterRsrc"
        );
        let rsrc_entries = aiden_updater::macos::validate_zip_archive_entries(&rsrc_zip).unwrap();
        assert!(rsrc_entries > clean_entries);

        // Extract clean ZIP and verify stapled CodeResources survived intact.
        let extracted = tmp.path().join("extracted");
        std::fs::create_dir_all(&extracted).unwrap();
        let ex_status = std::process::Command::new("/usr/bin/ditto")
            .args(["-x", "-k"])
            .arg(&clean_zip)
            .arg(&extracted)
            .status()
            .unwrap();
        assert!(ex_status.success());
        assert_eq!(
            std::fs::read(extracted.join(AIDEN_MACOS_APP_NAME).join("Contents/CodeResources")).unwrap(),
            b"stapled-ticket-bytes"
        );
    }
}

#[test]
fn macos_feed_rejects_mismatched_arch_and_verify_enforces_arch_hardened_runtime_and_developer_id() {
    // Feed with ONLY an x64 ZIP must NEVER be selected on an arm64 host.
    let sha = sha512_b64(b"zip");
    let x64_only_yaml = format!(
        "version: 1.5.0\nfiles:\n  - url: Aiden-Agent-1.5.0-x64-mac.zip\n    sha512: {sha}\n    size: 3\npath: Aiden-Agent-1.5.0-x64-mac.zip\nsha512: {sha}\n"
    );
    let feed = parse_update_feed(&x64_only_yaml).unwrap();
    assert!(select_feed_asset(&feed, &UpdateAssetTarget::MacZip { arch: "arm64".into() }).is_none());
    assert!(select_feed_asset(&feed, &UpdateAssetTarget::MacZip { arch: "x64".into() }).is_some());

    // Bundle verification rejects x86_64-only executable on arm64 host, accepts universal fat.
    let tmp = aiden_testkit::TempRoot::new();
    let exe = make_fake_macos_bundle(tmp.path(), "1.5.0", Some(AIDEN_UPDATE_FEED_URL));
    let app = tmp.path().join(AIDEN_MACOS_APP_NAME);
    let policy = MacOsCodeSignaturePolicy { require_notarized: false, ..Default::default() };
    let tools = MacOsInstallTools::default();

    std::fs::write(&exe, make_macho_x86_64()).unwrap();
    let mut ok_codesign = |_bin: &Path, args: &[String]| -> MacOsCommandResult {
        if args.first().map(String::as_str) == Some("-dvvv") {
            MacOsCommandResult {
                code: Some(0),
                stderr: format!(
                    "CodeDirectory v=20500 size=512 flags=0x10000(runtime) hashes=12+7 location=embedded\nAuthority=Developer ID Application: Sambit Biswas ({AIDEN_SIGNING_TEAM_ID})\nTeamIdentifier={AIDEN_SIGNING_TEAM_ID}\n"
                ),
                ..Default::default()
            }
        } else {
            MacOsCommandResult { code: Some(0), ..Default::default() }
        }
    };
    assert_eq!(
        aiden_updater::macos::verify_macos_app_bundle_for_arch(
            &app,
            "1.5.0",
            Some("arm64"),
            &policy,
            &tools,
            &mut ok_codesign
        ),
        Err(MacOsInstallError::ArchitectureMismatch)
    );
    std::fs::write(&exe, make_macho_universal()).unwrap();
    assert!(
        aiden_updater::macos::verify_macos_app_bundle_for_arch(
            &app,
            "1.5.0",
            Some("arm64"),
            &policy,
            &tools,
            &mut ok_codesign
        )
        .is_ok()
    );

    // Stray APPIMAGE env on a loose Linux release binary must NOT set is_packaged = true (H10-1-08).
    let loose_linux = tmp.path().join("target/release/aiden-desktop");
    std::fs::create_dir_all(loose_linux.parent().unwrap()).unwrap();
    std::fs::write(&loose_linux, b"elf").unwrap();
    let stray_appimage = detect_desktop_environment(&DesktopRuntimeProbe {
        platform: Platform::Linux,
        arch: "x64".into(),
        executable_path: loose_linux,
        debug_assertions: false,
        runtime_profile_env: None,
        app_image: Some(PathBuf::from("/tmp/stray.AppImage")),
        app_dir: None,
        mount_info: None,
        uid: Some(1000),
        #[cfg(unix)]
        linux_tools: None,
        #[cfg(unix)]
        dpkg_info_dir: None,
        #[cfg(unix)]
        system_uid: None,
    });
    assert!(!stray_appimage.environment.is_packaged);
    assert!(!should_enable_app_updates(&stray_appimage.environment));

    // Reject backslash in feed base URL (H10-1-08).
    assert!(parse_app_update_config("provider: generic\nurl: https://github.com\\evil\n", false).is_err());

    // Reject missing hardened runtime flag even with valid Team ID and Developer ID Authority.
    let mut no_hardened = |_bin: &Path, args: &[String]| -> MacOsCommandResult {
        if args.first().map(String::as_str) == Some("-dvvv") {
            MacOsCommandResult {
                code: Some(0),
                stderr: format!(
                    "CodeDirectory v=20400 size=512 flags=0x0(none) hashes=12+7 location=embedded\nAuthority=Developer ID Application: Sambit Biswas ({AIDEN_SIGNING_TEAM_ID})\nTeamIdentifier={AIDEN_SIGNING_TEAM_ID}\n"
                ),
                ..Default::default()
            }
        } else {
            MacOsCommandResult { code: Some(0), ..Default::default() }
        }
    };
    assert_eq!(
        aiden_updater::macos::verify_macos_app_bundle_for_arch(
            &app,
            "1.5.0",
            Some("arm64"),
            &policy,
            &tools,
            &mut no_hardened
        ),
        Err(MacOsInstallError::CodesignFailed)
    );

    // Reject Apple Development authority even with matching Team ID and runtime flag.
    let mut dev_authority = |_bin: &Path, args: &[String]| -> MacOsCommandResult {
        if args.first().map(String::as_str) == Some("-dvvv") {
            MacOsCommandResult {
                code: Some(0),
                stderr: format!(
                    "CodeDirectory v=20500 size=512 flags=0x10000(runtime) hashes=12+7 location=embedded\nAuthority=Apple Development: Dev ({AIDEN_SIGNING_TEAM_ID})\nTeamIdentifier={AIDEN_SIGNING_TEAM_ID}\n"
                ),
                ..Default::default()
            }
        } else {
            MacOsCommandResult { code: Some(0), ..Default::default() }
        }
    };
    assert_eq!(
        aiden_updater::macos::verify_macos_app_bundle_for_arch(
            &app,
            "1.5.0",
            Some("arm64"),
            &policy,
            &tools,
            &mut dev_authority
        ),
        Err(MacOsInstallError::CodesignFailed)
    );
}

#[test]
fn manual_recovery_cancels_pending_retry_timer_and_install_clears_ready_snapshot() {
    struct SequenceBackend {
        calls: AtomicUsize,
        fail_first: AtomicBool,
    }
    impl UpdaterBackend for SequenceBackend {
        fn check_for_updates(
            &self,
        ) -> Result<Option<aiden_updater::AppUpdateDriverResult>, aiden_updater::AppUpdateDriverError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail_first.swap(false, Ordering::SeqCst) {
                return Err(aiden_updater::AppUpdateDriverError);
            }
            Ok(Some(aiden_updater::AppUpdateDriverResult {
                is_update_available: true,
                version: aiden_json::Value::String("2.0.0".into()),
            }))
        }
        fn download_update(
            &self,
            _token: &aiden_updater::CancellationToken,
        ) -> Result<(), aiden_updater::AppUpdateDriverError> {
            Ok(())
        }
        fn quit_and_install(&self) -> bool {
            true
        }
    }

    let backend = Arc::new(SequenceBackend { calls: AtomicUsize::new(0), fail_first: AtomicBool::new(true) });
    let backend_clone = Arc::clone(&backend);
    let env = aiden_updater::AppUpdaterEnvironment {
        platform: Platform::MacOs,
        is_packaged: true,
        runtime_profile: RuntimeProfile::Production,
        update_config_exists: true,
        linux_appimage_eligible: false,
        linux_package_eligible: false,
    };
    let service = AppUpdateService::new(AppUpdateServiceDeps {
        environment: env,
        load_backend: Arc::new(move || Arc::clone(&backend_clone) as Arc<dyn UpdaterBackend>),
        show_dialog: Arc::new(|_| {}),
        register_loopback_port: Arc::new(|_| Box::new(|| {})),
    })
    .with_retry_delays(vec![60]);

    // Start cadence with very long delays so only our explicit check + retry timer could fire.
    service.start_with_schedule(Duration::from_secs(3600), Duration::from_secs(3600));
    // 1. Background check fails and arms a 60ms retry timer.
    assert_eq!(service.check_now(false).wait().outcome, AppUpdateCheckOutcome::Failed);
    assert_eq!(backend.calls.load(Ordering::SeqCst), 1);

    // 2. Manual check immediately recovers -> cancels the 60ms retry timer!
    assert_eq!(service.check_now(false).wait().outcome, AppUpdateCheckOutcome::Ready);
    assert_eq!(backend.calls.load(Ordering::SeqCst), 2);
    assert_eq!(service.snapshot(), AppUpdateSnapshot::Ready { version: "2.0.0".into() });

    // Wait past the 60ms retry window using channel timeout (no thread::sleep).
    let (_tx, rx) = std::sync::mpsc::channel::<()>();
    let _timeout = rx.recv_timeout(Duration::from_millis(140));
    assert_eq!(backend.calls.load(Ordering::SeqCst), 2, "stale retry timer must be cancelled after manual recovery");

    // 3. Successful install clears Ready snapshot back to Idle and notifies listeners.
    let snapshots = Arc::new(Mutex::new(Vec::new()));
    let snapshots_clone = Arc::clone(&snapshots);
    let _sub = service.subscribe(Arc::new(move |snap| {
        snapshots_clone.lock().unwrap().push(snap.clone());
    }));
    assert_eq!(service.install_update_with_relaunch(false), AppUpdateRestartResult::Accepted);
    assert_eq!(service.snapshot(), aiden_updater::IDLE_APP_UPDATE_SNAPSHOT);
    assert!(!service.can_install_downloaded_update());
    assert_eq!(snapshots.lock().unwrap().last(), Some(&aiden_updater::IDLE_APP_UPDATE_SNAPSHOT));
    service.dispose();
}
