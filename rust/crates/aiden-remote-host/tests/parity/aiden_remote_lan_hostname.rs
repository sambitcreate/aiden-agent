//! port-of: main/services/aiden-remote-lan-hostname.test.ts

use aiden_remote_host::lan_hostname::{LanHostnames, LanPlatform, lan_hostnames};
use aiden_remote_host::util::BoxFut;

fn reader(
    result: Result<&'static str, &'static str>,
) -> impl Fn() -> BoxFut<'static, Result<String, String>> + Send + Sync {
    move || Box::pin(async move { result.map(str::to_owned).map_err(str::to_owned) })
}

/// ts: macOS offers the Bonjour LocalHostName, not the Unix host name
#[tokio::test]
async fn macos_offers_the_bonjour_localhostname_not_the_unix_host_name() {
    let names = lan_hostnames(LanPlatform::Darwin, "Mac", &reader(Ok("Sambits-MacBook-Max\n"))).await;
    assert_eq!(names.endpoint, "sambits-macbook-max.local");
    assert_eq!(names.certificate, vec!["sambits-macbook-max.local", "Mac"]);
}

/// ts: macOS ignores a router-assigned Unix name such as Mac-995.lan
#[tokio::test]
async fn macos_ignores_a_router_assigned_unix_name_such_as_mac_995_lan() {
    let names = lan_hostnames(LanPlatform::Darwin, "Mac-995.lan", &reader(Ok("Studio"))).await;
    assert_eq!(names.endpoint, "studio.local");
    assert!(names.certificate.contains(&"Mac-995.lan".to_owned()));
}

/// ts: macOS falls back to the Unix host name when the Bonjour name is unreadable or invalid
#[tokio::test]
async fn macos_falls_back_to_the_unix_host_name_when_the_bonjour_name_is_unreadable_or_invalid() {
    for result in [Err("scutil: no such key"), Ok(""), Ok("bad name.with dots")] {
        let names = lan_hostnames(LanPlatform::Darwin, "studio", &reader(result)).await;
        assert_eq!(names, LanHostnames { endpoint: "studio".into(), certificate: vec!["studio".into()] });
    }
}

/// ts: Linux keeps the Unix host name and never runs scutil
#[tokio::test]
async fn linux_keeps_the_unix_host_name_and_never_runs_scutil() {
    let must_not_run = || -> BoxFut<'static, Result<String, String>> { panic!("must not be called") };
    let names = lan_hostnames(LanPlatform::Other, "workstation", &must_not_run).await;
    assert_eq!(names, LanHostnames { endpoint: "workstation".into(), certificate: vec!["workstation".into()] });
}
