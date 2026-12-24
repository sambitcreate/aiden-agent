//! port-of: main/services/computer-use/computer-use-foundation.test.ts
//! Which vendored driver files Aiden accepts: only the pinned release, in its own bundle.

use super::*;

/// ts: driver installation resolution rejects unsupported platforms and symlinked helper apps
#[tokio::test]
async fn driver_installation_resolution_rejects_unsupported_platforms_and_symlinked_helper_apps() {
    let dir = TempDir::new().unwrap();
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let err = resolve_cua_driver_installation(
        &CuaDriverPathOptions {
            app_path: dir.path().to_path_buf(),
            is_packaged: false,
            platform: "darwin".to_owned(),
            resources_path: dir.path().to_path_buf(),
        },
        Some(cancelled),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "cancelled");

    let err_linux = resolve_cua_driver_installation(
        &CuaDriverPathOptions {
            app_path: dir.path().to_path_buf(),
            is_packaged: false,
            platform: "linux".to_owned(),
            resources_path: dir.path().to_path_buf(),
        },
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(err_linux.code, "unsupported_platform");

    let helper_parent = dir.path().join("build/computer-use");
    fs::create_dir_all(&helper_parent).unwrap();
    let actual = dir.path().join("actual.app");
    fs::create_dir_all(&actual).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&actual, helper_parent.join("CuaDriver.app")).unwrap();
    let err_sym = resolve_cua_driver_installation(
        &CuaDriverPathOptions {
            app_path: dir.path().to_path_buf(),
            is_packaged: false,
            platform: "darwin".to_owned(),
            resources_path: dir.path().to_path_buf(),
        },
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(err_sym.code, "driver_missing");

    // A helper bundle with a wrong-sized cua-driver fails the pinned size before plutil or hashing.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::remove_file(helper_parent.join("CuaDriver.app")).unwrap();
        let macos = helper_parent.join("CuaDriver.app/Contents/MacOS");
        fs::create_dir_all(&macos).unwrap();
        for name in [CUA_DRIVER_BROKER_EXECUTABLE, "cua-driver"] {
            fs::write(macos.join(name), "#!/bin/sh\necho wrong size\n").unwrap();
            fs::set_permissions(macos.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        }
        let err_size = resolve_cua_driver_installation(
            &CuaDriverPathOptions {
                app_path: dir.path().to_path_buf(),
                is_packaged: false,
                platform: "darwin".to_owned(),
                resources_path: dir.path().to_path_buf(),
            },
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err_size.code, "driver_integrity_failed");
        assert!(err_size.message.contains("pinned 0.38.0 release"), "{}", err_size.message);
    }
}

/// ts: the driver a Bot computer's guest gets is only the vendored, pinned executable inside a real helper bundle
#[tokio::test]
async fn the_driver_a_bot_computers_guest_gets_is_only_the_vendored_pinned_executable() {
    let dir = TempDir::new().unwrap();
    let opts = CuaDriverPathOptions {
        app_path: dir.path().to_path_buf(),
        is_packaged: false,
        platform: "darwin".to_owned(),
        resources_path: dir.path().to_path_buf(),
    };
    let err = resolve_vendored_cua_driver_executable(&opts, None).await.unwrap_err();
    assert_eq!(err.code, "driver_missing");
    assert!(err.message.contains("computer-use:vendor"));

    let mut linux_opts = opts.clone();
    linux_opts.platform = "linux".to_owned();
    assert_eq!(
        resolve_vendored_cua_driver_executable(&linux_opts, None).await.unwrap_err().code,
        "unsupported_platform"
    );

    let helper = dir.path().join("build/computer-use/CuaDriver.app");
    let driver = helper.join("Contents/MacOS/cua-driver");
    fs::create_dir_all(driver.parent().unwrap()).unwrap();
    fs::write(&driver, "#!/bin/sh\necho not pinned\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&driver, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let err_hash = resolve_vendored_cua_driver_executable(&opts, None).await.unwrap_err();
    assert_eq!(err_hash.code, "driver_integrity_failed");
    assert!(err_hash.message.contains("pinned 0.38.0 release"));

    let elsewhere = dir.path().join("elsewhere.app");
    fs::rename(&helper, &elsewhere).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&elsewhere, &helper).unwrap();
    assert_eq!(resolve_vendored_cua_driver_executable(&opts, None).await.unwrap_err().code, "driver_missing");

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(resolve_vendored_cua_driver_executable(&opts, Some(cancelled)).await.unwrap_err().code, "cancelled");
    // The licence notice travels with the copy, from inside the same helper bundle.
    assert_eq!(vendored_cua_driver_notice_path(&opts), helper.join("Contents/Resources/LICENSE.cua-driver.md"));
    let mut packaged = opts.clone();
    packaged.is_packaged = true;
    packaged.resources_path = PathBuf::from("/Applications/Aiden Agent.app/Contents/Resources");
    assert_eq!(
        vendored_cua_driver_notice_path(&packaged),
        PathBuf::from(
            "/Applications/Aiden Agent.app/Contents/Helpers/CuaDriver.app/Contents/Resources/LICENSE.cua-driver.md"
        )
    );
}

/// ts: the Linux arm64 guest driver resolver enforces platform, non-symlink directory, exact size, ELF aarch64, and cancellation
#[test]
fn the_linux_arm64_guest_driver_resolver_enforces_platform_directory_size_elf_and_cancellation() {
    let dir = TempDir::new().unwrap();
    let options = CuaDriverPathOptions {
        app_path: dir.path().to_path_buf(),
        is_packaged: false,
        platform: "darwin".to_owned(),
        resources_path: dir.path().to_path_buf(),
    };
    let resolve = |options: &CuaDriverPathOptions| resolve_vendored_linux_cua_driver_executable(options, None);
    assert_eq!(resolve(&options).unwrap_err().code, "driver_missing");
    let linux = CuaDriverPathOptions { platform: "linux".to_owned(), ..options.clone() };
    assert_eq!(resolve(&linux).unwrap_err().code, "unsupported_platform");

    let driver_dir = dir.path().join("build/computer-use/cua-driver-linux-arm64");
    let driver = driver_dir.join("cua-driver");
    fs::create_dir_all(&driver_dir).unwrap();
    fs::write(&driver, "wrong size").unwrap();
    let wrong_size = resolve(&options).unwrap_err();
    assert_eq!(wrong_size.code, "driver_integrity_failed");
    assert!(wrong_size.message.contains("size"), "{}", wrong_size.message);

    // The right size alone isn't enough: first the ELF header, then the pinned hash.
    let file = fs::File::create(&driver).unwrap();
    file.set_len(CUA_DRIVER_LINUX_ARM64_PIN.binary_bytes).unwrap();
    let not_elf = resolve(&options).unwrap_err();
    assert_eq!(not_elf.code, "driver_integrity_failed");
    assert!(not_elf.message.contains("not an aarch64 ELF binary"), "{}", not_elf.message);
    let mut header = [0u8; 20];
    header[..6].copy_from_slice(b"\x7fELF\x02\x01");
    header[18] = 183;
    std::io::Write::write_all(&mut &file, &header).unwrap();
    let wrong_hash = resolve(&options).unwrap_err();
    assert_eq!(wrong_hash.code, "driver_integrity_failed");
    assert!(wrong_hash.message.contains("pinned 0.38.0 release"), "{}", wrong_hash.message);

    let elsewhere = dir.path().join("elsewhere-linux");
    fs::rename(&driver_dir, &elsewhere).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&elsewhere, &driver_dir).unwrap();
    assert_eq!(resolve(&options).unwrap_err().code, "driver_missing");

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(resolve_vendored_linux_cua_driver_executable(&options, Some(&cancelled)).unwrap_err().code, "cancelled");
}

/// ts: runtime macOS and Linux arm64 upstream pins stay aligned with the checked-in provenance
#[test]
fn runtime_macos_and_linux_arm64_upstream_pins_stay_aligned_with_the_checked_in_provenance() {
    let provenance = |file: &str| -> serde_json::Value {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../resources/computer-use");
        serde_json::from_slice(&fs::read(dir.join(file)).unwrap()).unwrap()
    };
    let mac = provenance("cua-driver-artifact.json");
    assert_eq!(mac["version"], aiden_computer_use::contract::CUA_DRIVER_VERSION);
    assert_eq!(mac["binaryBytes"], aiden_computer_use::binary::CUA_DRIVER_BINARY_BYTES);
    assert_eq!(mac["binarySha256"], aiden_computer_use::binary::CUA_DRIVER_BINARY_SHA256);

    let linux = provenance("cua-driver-linux-arm64-artifact.json");
    let pin = CUA_DRIVER_LINUX_ARM64_PIN;
    assert_eq!(linux["version"], pin.version);
    assert_eq!(linux["tag"], pin.tag);
    assert_eq!(linux["url"], pin.url);
    assert_eq!(linux["archiveBytes"], pin.archive_bytes);
    assert_eq!(linux["sha256"], pin.archive_sha256);
    assert_eq!(linux["binaryBytes"], pin.binary_bytes);
    assert_eq!(linux["binarySha256"], pin.binary_sha256);
}
