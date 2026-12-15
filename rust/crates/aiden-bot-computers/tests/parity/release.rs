//! port-of: main/services/bot-computers/release.test.ts

use aiden_bot_computers::release::{
    BOT_COMPUTER_MIN_HOST_MACOS, BOT_COMPUTER_RESTORE_IMAGE, compare_macos_versions, host_macos_supports_bot_computers,
};

/// ts: the restore image pin is a fixed https URL on Apple's update CDN with a size and SHA-256
#[test]
fn the_restore_image_pin_is_a_fixed_https_url_on_apple_s_update_cdn_with_a_size_and_sha_256() {
    let url = url::Url::parse(BOT_COMPUTER_RESTORE_IMAGE.url).expect("valid url");
    assert_eq!(url.scheme(), "https");
    assert_eq!(url.host_str(), Some("updates.cdn-apple.com"));
    assert_eq!(url.query(), None);
    let suffix = format!("_{}_{}_Restore.ipsw", BOT_COMPUTER_RESTORE_IMAGE.version, BOT_COMPUTER_RESTORE_IMAGE.build);
    assert!(url.path().ends_with(&suffix));
    assert_eq!(BOT_COMPUTER_RESTORE_IMAGE.sha256.len(), 64);
    assert!(BOT_COMPUTER_RESTORE_IMAGE.sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    const { assert!(BOT_COMPUTER_RESTORE_IMAGE.bytes > 10_000_000_000) };
}

/// ts: the guest is never a newer major macOS than the host
#[test]
fn the_guest_is_never_a_newer_major_macos_than_the_host() {
    let guest_major = BOT_COMPUTER_RESTORE_IMAGE.version.split('.').next().unwrap();
    assert_eq!(BOT_COMPUTER_MIN_HOST_MACOS.split('.').next().unwrap(), guest_major);
    assert!(!host_macos_supports_bot_computers(Some("15.7.1")));
    assert!(host_macos_supports_bot_computers(Some("26.0")));
    assert!(host_macos_supports_bot_computers(Some("26.0.1")));
    assert!(host_macos_supports_bot_computers(Some("27.1")));
    assert!(!host_macos_supports_bot_computers(None));
    assert!(!host_macos_supports_bot_computers(Some("garbage")));
    assert_eq!(compare_macos_versions("26.10", "26.9"), 1);
}
