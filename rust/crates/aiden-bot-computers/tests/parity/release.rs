//! From `main/services/bot-computers/release.test.ts` as it is on main since #946.

use aiden_bot_computers::release::{
    BOT_COMPUTER_LINUX_APT_SNAPSHOT, BOT_COMPUTER_LINUX_BASE_SIZE_BYTES, BOT_COMPUTER_LINUX_DISK_BYTES,
    BOT_COMPUTER_LINUX_IMAGE, BOT_COMPUTER_LINUX_MEMORY_BYTES, BOT_COMPUTER_MIN_HOST_MACOS, compare_macos_versions,
    host_macos_supports_bot_computers,
};

const GIB: u64 = 1024 * 1024 * 1024;

fn https(url: &str, host: &str) -> url::Url {
    let url = url::Url::parse(url).unwrap();
    assert_eq!((url.scheme(), url.host_str(), url.query()), ("https", Some(host), None));
    url
}

fn lowercase_hex(text: &str) -> bool {
    text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// main: Bot computers require macOS 14 or later on Apple silicon
#[test]
fn bot_computers_require_macos_14_or_later_on_apple_silicon() {
    assert_eq!(BOT_COMPUTER_MIN_HOST_MACOS, "14.0");
    for supported in ["14.0", "15.7.1", "26.0"] {
        assert!(host_macos_supports_bot_computers(Some(supported)), "{supported}");
    }
    for refused in [Some("13.6.1"), None, Some("garbage")] {
        assert!(!host_macos_supports_bot_computers(refused), "{refused:?}");
    }
    assert_eq!(compare_macos_versions("14.10", "14.9"), 1);
}

/// main: the Linux image pin is a fixed Debian 13 generic arm64 raw URL with verified hashes and a pinned snapshot
#[test]
fn the_linux_image_and_its_package_mirrors_are_pinned() {
    let image = BOT_COMPUTER_LINUX_IMAGE;
    let url = https(image.url, "cloud.debian.org");
    assert_eq!((image.version, image.codename), ("13", "trixie"));
    let file = format!("/{0}/debian-{1}-generic-arm64-{0}.raw", image.build, image.version);
    assert!(url.path().ends_with(&file), "{url}");
    assert!(image.sha256.len() == 64 && lowercase_hex(image.sha256));
    assert!(image.sha512.len() == 128 && lowercase_hex(image.sha512));
    const { assert!(BOT_COMPUTER_LINUX_IMAGE.bytes >= GIB) };
    const { assert!(BOT_COMPUTER_LINUX_DISK_BYTES >= BOT_COMPUTER_LINUX_IMAGE.bytes) };
    assert_eq!(BOT_COMPUTER_LINUX_MEMORY_BYTES, 4 * GIB);
    assert_eq!(BOT_COMPUTER_LINUX_BASE_SIZE_BYTES, 8_000_000_000);

    let snapshot = BOT_COMPUTER_LINUX_APT_SNAPSHOT;
    for (mirror, archive) in [(snapshot.archive_url, "debian"), (snapshot.security_url, "debian-security")] {
        let url = https(mirror, "snapshot.debian.org");
        let stamp = url.path().strip_prefix(&format!("/archive/{archive}/")).unwrap();
        let (day, time) = stamp.split_once('T').unwrap();
        assert_eq!((day.len(), time.len()), (8, 7), "{stamp}");
        assert!(image.build.starts_with(day), "{archive} is frozen on the image's own day");
    }
}
