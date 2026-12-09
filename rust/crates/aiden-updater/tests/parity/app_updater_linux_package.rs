//! port-of: main/services/app-updater-linux-package.test.ts
#![cfg(unix)]

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use aiden_core::Platform;
use aiden_testkit::TempRoot;
use aiden_updater::linux_package::{
    CommandResult, LinuxPackageInstallOptions, LinuxPackageInstallOutcome, LinuxPackageKind, LinuxPackageTools,
    LinuxPackageUpdateRuntime, can_update_linux_package, install_linux_package_update,
};
use aiden_updater::{AppUpdaterEnvironment, RuntimeProfile, should_enable_app_updates};
use base64::Engine;
use sha2::{Digest, Sha512};

fn chmod(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn write_mode(path: &Path, text: &str, mode: u32) {
    std::fs::write(path, text).unwrap();
    chmod(path, mode);
}

struct Fixture {
    _temp: TempRoot,
    root: PathBuf,
    install_dir: PathBuf,
    helper: PathBuf,
    runtime: LinuxPackageUpdateRuntime,
    tools: LinuxPackageTools,
}

fn install_fixture(kind: &str) -> Fixture {
    let temp = TempRoot::new();
    let root = std::fs::canonicalize(temp.path()).unwrap().join("pkg");
    std::fs::create_dir_all(&root).unwrap();
    chmod(&root, 0o755);
    let install_dir = root.join("opt").join("Aiden Agent");
    let resources_path = install_dir.join("resources");
    std::fs::create_dir_all(&resources_path).unwrap();
    for dir in [root.join("opt"), install_dir.clone(), resources_path.clone()] {
        chmod(&dir, 0o755);
    }
    let executable_path = install_dir.join("aiden-agent");
    write_mode(&executable_path, "executable", 0o755);
    write_mode(&resources_path.join("app-update.yml"), "provider: github\n", 0o644);
    write_mode(&resources_path.join("package-type"), kind, 0o644);
    std::fs::create_dir(install_dir.join("Helpers")).unwrap();
    chmod(&install_dir.join("Helpers"), 0o755);
    let helper = install_dir.join("Helpers").join("aiden-package-install");
    write_mode(&helper, "#!/bin/sh\n", 0o755);
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let tools = LinuxPackageTools {
        pkexec: bin.join("pkexec"),
        apt_get: bin.join("apt-get"),
        dpkg_deb: bin.join("dpkg-deb"),
        dpkg_query: bin.join("dpkg-query"),
        dnf: bin.join("dnf"),
        rpm: bin.join("rpm"),
    };
    for tool in [&tools.pkexec, &tools.apt_get, &tools.dpkg_deb, &tools.dpkg_query, &tools.dnf, &tools.rpm] {
        write_mode(tool, "#!/bin/sh\n", 0o755);
    }
    let dpkg_info_dir = root.join("dpkg-info");
    std::fs::create_dir(&dpkg_info_dir).unwrap();
    std::fs::write(
        dpkg_info_dir.join("aiden-agent.list"),
        format!("/.\n/opt\n{}\n{}\n", install_dir.display(), executable_path.display()),
    )
    .unwrap();
    // The fixture's owner stands in for root, like TS `systemUid: process.getuid()`.
    let system_uid = std::fs::metadata(&root).unwrap().uid();
    let runtime = LinuxPackageUpdateRuntime {
        resources_path,
        executable_path,
        app_image: None,
        uid: Some(1000),
        tools: Some(tools.clone()),
        dpkg_info_dir: Some(dpkg_info_dir),
        system_uid: Some(system_uid),
    };
    Fixture { _temp: temp, root, install_dir, helper, runtime, tools }
}

/// The temp folder's own ancestors must pass the protection walk for the fixture to mean anything
/// (on macOS `/private/var/folders/...` belongs to the person and is closed to others).
fn fixture_usable(f: &Fixture) -> bool {
    can_update_linux_package(&f.runtime).is_some()
}

/// ts: Linux updates turn on for an eligible DEB or RPM install as well as an AppImage
#[test]
fn linux_updates_turn_on_for_an_eligible_deb_or_rpm_install_as_well_as_an_appimage() {
    let base = AppUpdaterEnvironment {
        is_packaged: true,
        platform: Platform::Linux,
        runtime_profile: RuntimeProfile::Production,
        update_config_exists: true,
        linux_appimage_eligible: false,
        linux_package_eligible: false,
    };
    assert!(should_enable_app_updates(&AppUpdaterEnvironment { linux_package_eligible: true, ..base }));
    assert!(should_enable_app_updates(&AppUpdaterEnvironment { linux_appimage_eligible: true, ..base }));
    assert!(!should_enable_app_updates(&base));
    assert!(!should_enable_app_updates(&AppUpdaterEnvironment {
        runtime_profile: RuntimeProfile::Development,
        linux_package_eligible: true,
        ..base
    }));
    assert!(!should_enable_app_updates(&AppUpdaterEnvironment {
        is_packaged: false,
        linux_package_eligible: true,
        ..base
    }));
}

/// ts: a system-owned DEB or RPM install with its package tools can update itself
#[test]
fn a_system_owned_deb_or_rpm_install_with_its_package_tools_can_update_itself() {
    for (name, kind) in [("deb", LinuxPackageKind::Deb), ("rpm", LinuxPackageKind::Rpm)] {
        let f = install_fixture(name);
        assert_eq!(can_update_linux_package(&f.runtime), Some(kind), "{name}");
    }
}

/// ts: AppImages, unknown formats, unowned or writable installs and missing tools keep manual updates
#[test]
fn appimages_unknown_formats_unowned_or_writable_installs_and_missing_tools_keep_manual_updates() {
    let f = install_fixture("deb");
    assert!(fixture_usable(&f));
    let rt = &f.runtime;
    let with = |change: &dyn Fn(&mut LinuxPackageUpdateRuntime)| {
        let mut runtime = rt.clone();
        change(&mut runtime);
        can_update_linux_package(&runtime)
    };
    assert_eq!(with(&|r| r.app_image = Some("/home/me/Aiden.AppImage".into())), None);
    // Installed by someone other than the package manager.
    assert_eq!(with(&|r| r.system_uid = Some(4242)), None);
    // dpkg does not own the running copy.
    let list = rt.dpkg_info_dir.clone().unwrap().join("aiden-agent.list");
    std::fs::write(&list, "/opt/Other/aiden-agent\n").unwrap();
    assert_eq!(can_update_linux_package(rt), None);
    std::fs::write(&list, format!("{}\n", rt.executable_path.display())).unwrap();
    assert_eq!(can_update_linux_package(rt), Some(LinuxPackageKind::Deb));

    // No password prompt available: only root can still install.
    std::fs::remove_file(&f.tools.pkexec).unwrap();
    assert_eq!(can_update_linux_package(rt), None);
    assert_eq!(with(&|r| r.uid = Some(0)), Some(LinuxPackageKind::Deb));
    write_mode(&f.tools.pkexec, "#!/bin/sh\n", 0o755);

    std::fs::remove_file(&f.tools.apt_get).unwrap();
    assert_eq!(can_update_linux_package(rt), None);
    write_mode(&f.tools.apt_get, "#!/bin/sh\n", 0o755);

    chmod(&f.install_dir, 0o777);
    assert_eq!(can_update_linux_package(rt), None);
    chmod(&f.install_dir, 0o755);

    let package_type = rt.resources_path.join("package-type");
    for kind in ["appimage", "pacman", "unknown"] {
        std::fs::write(&package_type, kind).unwrap();
        assert_eq!(can_update_linux_package(rt), None, "{kind}");
    }
    std::fs::write(&package_type, "deb").unwrap();
    let config = rt.resources_path.join("app-update.yml");
    std::fs::remove_file(&config).unwrap();
    assert_eq!(can_update_linux_package(rt), None);
    std::fs::write(&config, "provider: github\n").unwrap();
    assert_eq!(can_update_linux_package(rt), Some(LinuxPackageKind::Deb));

    // Root runs the helper, so the person must not be able to change it.
    chmod(&f.helper, 0o775);
    assert_eq!(can_update_linux_package(rt), None);
    std::fs::remove_file(&f.helper).unwrap();
    assert_eq!(can_update_linux_package(rt), None);
}

#[derive(Default, Clone)]
struct FakeSystem {
    helper_exit: Option<i32>,
    installed_version: Option<&'static str>,
}

type Calls = Vec<(PathBuf, Vec<String>)>;

const BYTES: &str = "package-bytes";

fn sha512_b64() -> String {
    base64::engine::general_purpose::STANDARD.encode(Sha512::digest(BYTES.as_bytes()))
}

fn sha512_hex() -> String {
    Sha512::digest(BYTES.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

struct Attempt<'a> {
    kind: LinuxPackageKind,
    installer: &'a Path,
    sha512: &'a str,
    version: &'a str,
    uid: u32,
}

fn attempt(f: &Fixture, system: &FakeSystem, a: Attempt<'_>) -> (LinuxPackageInstallOutcome, Calls) {
    let mut calls: Calls = Vec::new();
    let tools = f.tools.clone();
    let system = system.clone();
    let mut run = |file: &Path, args: &[String]| {
        calls.push((file.to_path_buf(), args.to_vec()));
        if file == tools.dpkg_query || file == tools.rpm {
            return CommandResult {
                code: Some(0),
                stdout: system.installed_version.unwrap_or("0.67.0").into(),
                stderr: String::new(),
            };
        }
        let exit = system.helper_exit.unwrap_or(0);
        CommandResult {
            code: Some(exit),
            stdout: String::new(),
            stderr: if exit != 0 { "E: install failed".into() } else { String::new() },
        }
    };
    let outcome = install_linux_package_update(LinuxPackageInstallOptions {
        kind: a.kind,
        runtime: &f.runtime,
        installer: a.installer,
        sha512: a.sha512,
        version: a.version,
        uid: Some(a.uid),
        run: &mut run,
        tools: Some(&f.tools),
        log: None,
    });
    (outcome, calls)
}

/// ts: an update hands root's helper the download, the feed digest and the version through pkexec
#[test]
fn an_update_hands_roots_helper_the_download_the_feed_digest_and_the_version_through_pkexec() {
    let f = install_fixture("deb");
    let installer = f.root.join("download.deb");
    let sha = sha512_b64();
    let (outcome, calls) = attempt(
        &f,
        &FakeSystem::default(),
        Attempt { kind: LinuxPackageKind::Deb, installer: &installer, sha512: &sha, version: "0.67.0", uid: 1000 },
    );
    assert_eq!(outcome, LinuxPackageInstallOutcome::Installed);
    let s = |p: &Path| p.to_string_lossy().into_owned();
    assert_eq!(
        calls[0],
        (f.tools.pkexec.clone(), vec![s(&f.helper), "deb".into(), s(&installer), sha512_hex(), "0.67.0".into()])
    );
    assert_eq!(
        calls[1],
        (f.tools.dpkg_query.clone(), vec!["--showformat=${Version}".into(), "--show".into(), "aiden-agent".into()])
    );
}

/// ts: root runs the helper directly, and RPM reads its version back with rpm
#[test]
fn root_runs_the_helper_directly_and_rpm_reads_its_version_back_with_rpm() {
    let f = install_fixture("rpm");
    let installer = f.root.join("download.rpm");
    let sha = sha512_b64();
    let (outcome, calls) = attempt(
        &f,
        &FakeSystem::default(),
        Attempt { kind: LinuxPackageKind::Rpm, installer: &installer, sha512: &sha, version: "0.67.0", uid: 0 },
    );
    assert_eq!(outcome, LinuxPackageInstallOutcome::Installed);
    assert_eq!(
        calls[0],
        (f.helper.clone(), vec!["rpm".into(), installer.to_string_lossy().into_owned(), sha512_hex(), "0.67.0".into()])
    );
    assert_eq!(calls[1].0, f.tools.rpm);
}

/// ts: a writable folder on the way to the install, even one added after startup, keeps the helper away from pkexec
#[test]
fn a_writable_folder_on_the_way_to_the_install_even_one_added_after_startup_keeps_the_helper_away_from_pkexec() {
    let f = install_fixture("deb");
    let opt = f.install_dir.parent().unwrap().to_path_buf();
    assert_eq!(can_update_linux_package(&f.runtime), Some(LinuxPackageKind::Deb));
    // A sticky folder (like /tmp) still protects an entry the person doesn't own.
    chmod(&opt, 0o1777);
    assert_eq!(can_update_linux_package(&f.runtime), Some(LinuxPackageKind::Deb));
    // Without the sticky bit the person could rename "Aiden Agent" and plant their own helper.
    chmod(&opt, 0o777);
    assert_eq!(can_update_linux_package(&f.runtime), None);
    let sha = sha512_b64();
    let deb = f.root.join("download.deb");
    let (outcome, calls) = attempt(
        &f,
        &FakeSystem::default(),
        Attempt { kind: LinuxPackageKind::Deb, installer: &deb, sha512: &sha, version: "0.67.0", uid: 1000 },
    );
    assert_eq!(outcome, LinuxPackageInstallOutcome::Failed);
    assert!(calls.is_empty());
    // The kind checked at install time must match the downloaded package.
    chmod(&opt, 0o755);
    let rpm = f.root.join("download.rpm");
    let (outcome, calls) = attempt(
        &f,
        &FakeSystem::default(),
        Attempt { kind: LinuxPackageKind::Rpm, installer: &rpm, sha512: &sha, version: "0.67.0", uid: 1000 },
    );
    assert_eq!(outcome, LinuxPackageInstallOutcome::Failed);
    assert!(calls.is_empty());
}

/// ts: a closed password prompt is a cancel; a refused package, a failed install or a wrong version is a failure
#[test]
fn a_closed_password_prompt_is_a_cancel_a_refused_package_a_failed_install_or_a_wrong_version_is_a_failure() {
    let f = install_fixture("deb");
    let installer = f.root.join("download.deb");
    let sha = sha512_b64();
    let run = |system: FakeSystem, installer: &Path, sha512: &str, version: &str| {
        let (outcome, calls) =
            attempt(&f, &system, Attempt { kind: LinuxPackageKind::Deb, installer, sha512, version, uid: 1000 });
        (outcome, calls.len())
    };
    use LinuxPackageInstallOutcome::{Cancelled, Failed};
    let exit = |code| FakeSystem { helper_exit: Some(code), ..FakeSystem::default() };
    assert_eq!(run(exit(126), &installer, &sha, "0.67.0"), (Cancelled, 1));
    assert_eq!(run(exit(3), &installer, &sha, "0.67.0"), (Failed, 1));
    assert_eq!(run(exit(100), &installer, &sha, "0.67.0"), (Failed, 1));
    let old = FakeSystem { installed_version: Some("0.66.0"), ..FakeSystem::default() };
    assert_eq!(run(old, &installer, &sha, "0.67.0"), (Failed, 2));
    // Malformed inputs never reach pkexec.
    assert_eq!(run(FakeSystem::default(), &installer, &sha, "0.67.0\nx"), (Failed, 0));
    assert_eq!(run(FakeSystem::default(), &installer, "not-a-digest", "0.67.0"), (Failed, 0));
    assert_eq!(run(FakeSystem::default(), Path::new("relative.deb"), &sha, "0.67.0"), (Failed, 0));
}

/// The real helper (`scripts/aiden-package-install.sh`), with its fixed PATH pointed at fake
/// package tools first. The fake dpkg-deb tampers with the download after root copied it; the fake
/// apt-get records what it got. These use GNU `stat -c` / `sha512sum`, so they run on Linux only,
/// like the TS `skip: process.platform !== "linux"`.
#[cfg(target_os = "linux")]
mod helper {
    use super::*;
    use std::process::{Command, Output};

    pub struct Harness {
        _temp: TempRoot,
        pub root: PathBuf,
        pub log: PathBuf,
        pub download: PathBuf,
        helper: PathBuf,
    }

    impl Harness {
        pub fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
            let mut cmd = Command::new(&self.helper);
            cmd.args(args).env("FAKE_SOURCE", &self.download);
            for (k, v) in env {
                cmd.env(k, v);
            }
            cmd.output().unwrap()
        }
    }

    pub fn harness() -> Harness {
        let temp = TempRoot::new();
        let root = std::fs::canonicalize(temp.path()).unwrap().join("helper");
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = root.join("install.log");
        let helper = root.join("aiden-package-install");
        let source = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../scripts/aiden-package-install.sh"),
        )
        .unwrap();
        let patched = source
            .lines()
            .map(|line| match line.strip_prefix("PATH=") {
                Some(rest) => format!("PATH={}:{rest}", bin.display()),
                None => line.to_owned(),
            })
            .collect::<Vec<_>>()
            .join("\n");
        write_mode(&helper, &format!("{patched}\n"), 0o755);
        write_mode(
            &bin.join("dpkg-deb"),
            "#!/bin/sh\nprintf 'tampered' > \"$FAKE_SOURCE\"\nprintf '%s' \"${FAKE_IDENTITY:-aiden-agent 0.67.0}\"\n",
            0o755,
        );
        write_mode(
            &bin.join("apt-get"),
            &format!(
                "#!/bin/sh\nprintf '%s\\n%s\\n%s\\n' \"$3\" \"$(sha512sum -- \"$3\" | cut -d ' ' -f 1)\" \"$(stat -c %a -- \"$(dirname -- \"$3\")\")\" > \"{}\"\n",
                log.display()
            ),
            0o755,
        );
        let download = root.join("download.deb");
        std::fs::write(&download, BYTES).unwrap();
        Harness { _temp: temp, root, log, download, helper }
    }
}

/// ts: root's helper installs only the copy it verified, even if the download changes afterwards
#[cfg(target_os = "linux")]
#[test]
fn roots_helper_installs_only_the_copy_it_verified_even_if_the_download_changes_afterwards() {
    let h = helper::harness();
    let dl = h.download.to_string_lossy().into_owned();
    let result = h.run(&["deb", &dl, &sha512_hex(), "0.67.0"], &[]);
    assert_eq!(result.status.code(), Some(0), "{}", String::from_utf8_lossy(&result.stderr));
    let log = std::fs::read_to_string(&h.log).unwrap();
    let lines: Vec<&str> = log.trim().split('\n').collect();
    // The download was tampered with after the copy; apt-get still got the verified bytes.
    assert_eq!(std::fs::read_to_string(&h.download).unwrap(), "tampered");
    assert_ne!(lines[0], dl);
    assert_eq!(lines[1], sha512_hex());
    assert_eq!(lines[2], "700");
    // The private copy is removed once the install finishes.
    assert!(!Path::new(lines[0]).parent().unwrap().exists());
}

/// ts: root's helper refuses changed bytes, another package or version, and malformed arguments
#[cfg(target_os = "linux")]
#[test]
fn roots_helper_refuses_changed_bytes_another_package_or_version_and_malformed_arguments() {
    let h = helper::harness();
    let dl = h.download.to_string_lossy().into_owned();
    let hex = sha512_hex();
    let code = |args: &[&str], env: &[(&str, &str)]| h.run(args, env).status.code();
    std::fs::write(&h.download, "changed before root copied it").unwrap();
    assert_eq!(code(&["deb", &dl, &hex, "0.67.0"], &[]), Some(3));
    std::fs::write(&h.download, BYTES).unwrap();
    assert_eq!(code(&["deb", &dl, &hex, "0.67.0"], &[("FAKE_IDENTITY", "evil 0.67.0")]), Some(3));
    std::fs::write(&h.download, BYTES).unwrap();
    assert_eq!(code(&["deb", &dl, &hex, "0.67.0"], &[("FAKE_IDENTITY", "aiden-agent 0.66.0")]), Some(3));
    assert!(!h.log.exists(), "apt-get never ran");
    std::fs::write(&h.download, BYTES).unwrap();
    assert_eq!(code(&["pacman", &dl, &hex, "0.67.0"], &[]), Some(2));
    assert_eq!(code(&["deb", "download.deb", &hex, "0.67.0"], &[]), Some(2));
    assert_eq!(code(&["deb", &dl, &sha512_b64(), "0.67.0"], &[]), Some(2));
    assert_eq!(code(&["deb", &dl, &hex, "0.67.0; rm -rf /"], &[]), Some(2));
    assert_eq!(code(&["deb", &dl, &hex], &[]), Some(2));
    assert!(!h.log.exists(), "apt-get never ran");
}

/// ts: root's helper refuses symlinks, FIFOs, empty files and oversized downloads
#[cfg(target_os = "linux")]
#[test]
fn roots_helper_refuses_symlinks_fifos_empty_files_and_oversized_downloads() {
    let h = helper::harness();
    let hex = sha512_hex();
    let code =
        |file: &Path, digest: &str| h.run(&["deb", &file.to_string_lossy(), digest, "0.67.0"], &[]).status.code();
    let link = h.root.join("link.deb");
    std::os::unix::fs::symlink(&h.download, &link).unwrap();
    assert_eq!(code(&link, &hex), Some(3));

    let fifo = h.root.join("pipe.deb");
    assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
    assert_eq!(code(&fifo, &hex), Some(3));

    let empty = h.root.join("empty.deb");
    std::fs::write(&empty, "").unwrap();
    let empty_sha: String = Sha512::digest(b"").iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(code(&empty, &empty_sha), Some(3));

    let huge = h.root.join("huge.deb");
    let file = std::fs::File::create(&huge).unwrap();
    file.set_len(1024 * 1024 * 1024 + 1).unwrap();
    assert_eq!(code(&huge, &hex), Some(3));

    assert!(!h.log.exists(), "apt-get never ran");
}
