use super::*;

fn info(platform: &str, arch: &str, version: Option<&str>) -> HostPlatformInfo {
    HostPlatformInfo::from_host_os(platform, arch, version, PathBuf::from("/tmp/aiden-bot-computers"))
}

#[test]
fn only_an_apple_silicon_mac_on_a_new_enough_macos_hosts_bot_computers() {
    for (platform, arch) in [("darwin", "arm64"), ("macos", "aarch64")] {
        let ok = info(platform, arch, Some("26.0.1"));
        assert!(ok.supported && ok.unsupported_reason.is_none(), "{platform}/{arch}");
        let old = info(platform, arch, Some("15.6"));
        assert!(!old.supported);
        assert_eq!(old.unsupported_reason, Some(BotComputerUnsupportedReason::HostOs));
        let unknown = info(platform, arch, None);
        assert_eq!(unknown.unsupported_reason, Some(BotComputerUnsupportedReason::HostOs));
    }
    for (platform, arch) in [("linux", "x86_64"), ("linux", "aarch64"), ("darwin", "x64"), ("macos", "x86_64")] {
        let refused = info(platform, arch, Some("27.0"));
        assert!(!refused.supported, "{platform}/{arch} must not host Bot computers");
        assert_eq!(refused.unsupported_reason, Some(BotComputerUnsupportedReason::Platform));
    }
}
