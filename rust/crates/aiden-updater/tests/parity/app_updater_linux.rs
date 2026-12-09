#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test fixtures fail loudly")]
//! port-of: main/services/app-updater-linux.test.ts

use std::os::unix::fs::PermissionsExt;

use aiden_testkit::TempRoot;
use aiden_updater::linux::{
    LinuxAppImageUpdateRuntime, app_image_identity, can_update_linux_app_image, is_regular_app_image,
    replace_app_image_atomically,
};
use base64::Engine;
use sha2::{Digest, Sha512};

struct Fixture {
    _root: TempRoot,
    root: std::path::PathBuf,
    runtime: LinuxAppImageUpdateRuntime,
}

fn fixture() -> Fixture {
    let temp = TempRoot::new();
    let root = std::fs::canonicalize(temp.path()).unwrap().join("appimage");
    std::fs::create_dir_all(&root).unwrap();
    let app_dir = root.join("mount");
    let resources = app_dir.join("resources");
    std::fs::create_dir_all(&resources).unwrap();
    let executable = app_dir.join("aiden-agent");
    let image = root.join("Aiden.AppImage");
    std::fs::write(&image, [0x7f, 0x45, 0x4c, 0x46, 2, 1, 1, 0, 0x41, 0x49, 2, 0]).unwrap();
    std::fs::set_permissions(&image, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(&executable, "executable").unwrap();
    std::fs::write(resources.join("app-update.yml"), "provider: github\n").unwrap();
    let runtime = LinuxAppImageUpdateRuntime {
        app_image: Some(image),
        app_dir: Some(app_dir.clone()),
        resources_path: resources,
        executable_path: executable,
        mount_info: Some(format!("1 0 0:1 / {} ro - fuse.Aiden Aiden ro", app_dir.display())),
        uid: None,
    };
    Fixture { _root: temp, root, runtime }
}

/// ts: Linux updates require packaged production plus verified AppImage eligibility
#[test]
fn linux_updates_require_packaged_production_plus_verified_appimage_eligibility() {
    use aiden_core::Platform;
    use aiden_updater::{AppUpdaterEnvironment, RuntimeProfile, should_enable_app_updates};
    for packaged in [false, true] {
        for production in [false, true] {
            for has_config in [false, true] {
                for eligible in [false, true] {
                    let environment = AppUpdaterEnvironment {
                        is_packaged: packaged,
                        platform: Platform::Linux,
                        runtime_profile: if production {
                            RuntimeProfile::Production
                        } else {
                            RuntimeProfile::Development
                        },
                        update_config_exists: has_config,
                        linux_appimage_eligible: eligible,
                        linux_package_eligible: false,
                    };
                    assert_eq!(
                        should_enable_app_updates(&environment),
                        packaged && production && has_config && eligible,
                        "{packaged} {production} {has_config} {eligible}"
                    );
                }
            }
        }
    }
}

/// ts: mounted portable AppImage is eligible but extraction and distro packages are not
#[test]
fn mounted_portable_appimage_is_eligible_but_extraction_and_distro_packages_are_not() {
    let f = fixture();
    assert!(can_update_linux_app_image(&f.runtime));
    assert!(!can_update_linux_app_image(&LinuxAppImageUpdateRuntime {
        mount_info: Some(String::new()),
        ..f.runtime.clone()
    }));
    assert!(!can_update_linux_app_image(&LinuxAppImageUpdateRuntime { app_image: None, ..f.runtime.clone() }));
    assert!(!can_update_linux_app_image(&LinuxAppImageUpdateRuntime {
        executable_path: std::path::PathBuf::from("/usr/bin/true"),
        ..f.runtime.clone()
    }));
    for kind in ["deb", "rpm", "pacman", "unknown"] {
        std::fs::write(f.runtime.resources_path.join("package-type"), kind).unwrap();
        assert!(!can_update_linux_app_image(&f.runtime), "{kind}");
    }
    std::fs::write(f.runtime.resources_path.join("package-type"), "appimage").unwrap();
    assert!(can_update_linux_app_image(&f.runtime));
}

/// ts: image and embedded metadata must remain regular and replacement-ready
#[test]
fn image_and_embedded_metadata_must_remain_regular_and_replacement_ready() {
    let f = fixture();
    let image = f.runtime.app_image.clone().unwrap();
    let link = f.root.join("linked.AppImage");
    std::os::unix::fs::symlink(&image, &link).unwrap();
    assert!(!can_update_linux_app_image(&LinuxAppImageUpdateRuntime {
        app_image: Some(link.clone()),
        ..f.runtime.clone()
    }));
    assert!(!is_regular_app_image(&link, None));
    use std::os::unix::fs::MetadataExt;
    let uid = std::fs::symlink_metadata(&image).unwrap().uid();
    assert!(!can_update_linux_app_image(&LinuxAppImageUpdateRuntime { uid: Some(uid + 1), ..f.runtime.clone() }));
    std::fs::set_permissions(&image, std::fs::Permissions::from_mode(0o555)).unwrap();
    assert!(!can_update_linux_app_image(&f.runtime));
    std::fs::set_permissions(&image, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!can_update_linux_app_image(&f.runtime));
    std::fs::set_permissions(&image, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(f.runtime.resources_path.join("app-update.yml"), "").unwrap();
    assert!(!can_update_linux_app_image(&f.runtime));
    std::fs::write(f.runtime.resources_path.join("app-update.yml"), "provider: github\n").unwrap();
    std::fs::write(&image, "ordinary executable").unwrap();
    assert!(!can_update_linux_app_image(&f.runtime));
}

/// ts: AppImage replacement verifies its digest and atomically preserves the current filename
#[test]
fn appimage_replacement_verifies_its_digest_and_atomically_preserves_the_current_filename() {
    let f = fixture();
    let image = f.runtime.app_image.clone().unwrap();
    let installer = f.root.join("Aiden-9.9.9.AppImage");
    let mut next = std::fs::read(&image).unwrap();
    next.extend_from_slice(b"new-version");
    std::fs::write(&installer, &next).unwrap();
    let original = app_image_identity(&image).unwrap();
    let sha512 = base64::engine::general_purpose::STANDARD.encode(Sha512::digest(&next));
    let runtime = f.runtime.clone();
    let replaced =
        replace_app_image_atomically(&original, &installer, &sha512, &|| can_update_linux_app_image(&runtime)).unwrap();
    assert_eq!(replaced, original.path);
    assert_eq!(std::fs::read(&original.path).unwrap(), next);
    assert_eq!(std::fs::metadata(&original.path).unwrap().permissions().mode() & 0o777, 0o755);
    use std::os::unix::fs::MetadataExt;
    assert_ne!(std::fs::metadata(&original.path).unwrap().ino(), original.ino);
    assert!(
        std::fs::read_dir(&f.root).unwrap().all(|entry| !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".aiden-update-"))
    );
}

/// ts: failed AppImage checksum and changed installation retain the original file and clean temporary data
#[test]
fn failed_appimage_checksum_and_changed_installation_retain_the_original_file_and_clean_temporary_data() {
    let f = fixture();
    let image = f.runtime.app_image.clone().unwrap();
    let installer = f.root.join("next.AppImage");
    let original = std::fs::read(&image).unwrap();
    let mut next = original.clone();
    next.extend_from_slice(b"new-version");
    std::fs::write(&installer, &next).unwrap();
    let identity = app_image_identity(&image).unwrap();
    let sha512 = base64::engine::general_purpose::STANDARD.encode(Sha512::digest(&next));
    let wrong = base64::engine::general_purpose::STANDARD.encode(Sha512::digest(b"wrong"));
    let error = replace_app_image_atomically(&identity, &installer, &wrong, &|| true).unwrap_err();
    assert!(error.to_string().contains("checksum"), "{error}");
    assert_eq!(std::fs::read(&identity.path).unwrap(), original);
    let checks = std::sync::atomic::AtomicUsize::new(0);
    let error = replace_app_image_atomically(&identity, &installer, &sha512, &|| {
        checks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
    })
    .unwrap_err();
    assert!(error.to_string().contains("changed"), "{error}");
    assert_eq!(std::fs::read(&identity.path).unwrap(), original);
    let moved = f.root.join("replacement.AppImage");
    std::fs::write(&moved, &original).unwrap();
    std::fs::rename(&moved, &identity.path).unwrap();
    let error = replace_app_image_atomically(&identity, &installer, &sha512, &|| true).unwrap_err();
    assert!(error.to_string().contains("unavailable"), "{error}");
    assert_eq!(std::fs::read(&identity.path).unwrap(), original);
    assert!(
        std::fs::read_dir(&f.root).unwrap().all(|entry| !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".aiden-update-"))
    );
}
