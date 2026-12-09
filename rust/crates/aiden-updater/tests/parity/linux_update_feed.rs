#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test fixtures fail loudly")]
//! port-of: scripts/prepare-linux-update-feed.test.mjs

use std::collections::BTreeMap;

use aiden_testkit::TempRoot;
use aiden_updater::feed::{linux_update_asset_names, prepare_linux_update_feed};

/// ts: Linux update feeds pin each architecture to its exact AppImage, DEB and RPM bytes
#[test]
fn linux_update_feeds_pin_each_architecture_to_its_exact_appimage_deb_and_rpm_bytes() {
    let root = TempRoot::new();
    let directory = root.path().join("feed");
    std::fs::create_dir_all(&directory).unwrap();
    let names: BTreeMap<&str, Vec<String>> = BTreeMap::from([
        ("x64", linux_update_asset_names("x64", "1.2.3").to_vec()),
        ("arm64", linux_update_asset_names("arm64", "1.2.3").to_vec()),
    ]);
    for arch in ["x64", "arm64"] {
        for name in &names[arch] {
            std::fs::write(directory.join(name), format!("{name}-bytes")).unwrap();
        }
        let feed = prepare_linux_update_feed(&directory, arch, "1.2.3", false).unwrap();
        assert_eq!(
            feed.file_name().unwrap().to_str().unwrap(),
            if arch == "x64" { "latest-linux.yml" } else { "latest-linux-arm64.yml" }
        );
        let contents = std::fs::read_to_string(&feed).unwrap();
        for name in &names[arch] {
            let bytes = format!("{name}-bytes");
            let digest = aiden_updater_test_support::sha512_base64(bytes.as_bytes());
            assert!(contents.contains(&format!("  - url: {name}\n    sha512: {digest}\n    size: {}\n", bytes.len())));
        }
        // Older AppImage builds read the legacy top-level fields.
        let app_image = &names[arch][0];
        let digest = aiden_updater_test_support::sha512_base64(format!("{app_image}-bytes").as_bytes());
        assert!(contents.contains(&format!("path: {app_image}\n")));
        assert!(contents.contains(&format!("sha512: {digest}\n")));
        prepare_linux_update_feed(&directory, arch, "1.2.3", true).unwrap();
        for name in &names[arch] {
            let original = std::fs::read_to_string(directory.join(name)).unwrap();
            std::fs::write(directory.join(name), "changed").unwrap();
            let error = prepare_linux_update_feed(&directory, arch, "1.2.3", true).unwrap_err();
            assert!(error.to_string().contains("does not match"), "{error}");
            std::fs::write(directory.join(name), original).unwrap();
        }
    }
    assert!(
        prepare_linux_update_feed(&directory, "x64", "1.2.3\nurl: evil", false)
            .unwrap_err()
            .to_string()
            .contains("stable release")
    );
    assert!(
        prepare_linux_update_feed(&directory, "ia32", "1.2.3", false).unwrap_err().to_string().contains("architecture")
    );
    assert!(prepare_linux_update_feed(&directory, "arm64", "1.2.4", false).unwrap_err().to_string().contains("ENOENT"));
    std::fs::remove_file(directory.join("Aiden-Agent-1.2.3-amd64-linux.deb")).unwrap();
    assert!(prepare_linux_update_feed(&directory, "x64", "1.2.3", false).unwrap_err().to_string().contains("ENOENT"));
    for name in linux_update_asset_names("arm64", "1.2.3") {
        let link = directory.join(name.replace("1.2.3", "1.2.5"));
        std::os::unix::fs::symlink(directory.join(&name), &link).unwrap();
    }
    assert!(
        prepare_linux_update_feed(&directory, "arm64", "1.2.5", false)
            .unwrap_err()
            .to_string()
            .contains("regular file")
    );
}

mod aiden_updater_test_support {
    use base64::Engine;
    use sha2::{Digest, Sha512};

    pub fn sha512_base64(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes))
    }
}
