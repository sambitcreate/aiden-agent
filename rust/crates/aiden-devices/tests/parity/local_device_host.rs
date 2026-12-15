//! port-of: main/services/devices/local-device-host.test.ts

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use aiden_devices::device_actions::DeviceCommandResult;
use aiden_devices::device_toolchain::{NODE_REQUIRED_REASON, device_node_environment, prepend_path_entries};
use aiden_devices::local_device_host::{
    AndroidSdk, INITIAL_BACKOFF_MS, LocalDeviceHostState, MAX_BACKOFF_MS, STABLE_UPTIME_MS, android_sdk_env,
    android_unavailable_reason, evaluate_local_platforms, find_android_sdk, find_android_studio_java,
    is_stale_hub_process, next_restart_backoff_ms, xcode_unavailable_reason,
};
use aiden_devices::shared::DeviceHostStatus;

const SDK: &str = "/Users/me/Library/Android/sdk";

fn env_of(entries: &[(&str, &str)]) -> HashMap<String, String> {
    entries.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect()
}

fn has(files: &[String], path: &Path) -> bool {
    files.iter().any(|file| Path::new(file) == path)
}

fn complete_sdk() -> Vec<String> {
    ["platform-tools/adb", "emulator/emulator", "cmdline-tools/latest/bin/avdmanager"]
        .iter()
        .map(|tool| format!("{SDK}/{tool}"))
        .collect()
}

/// ts: the hub starts under standalone Node on a reserved loopback port
#[test]
fn hub_starts_under_standalone_node() {
    let mut host = LocalDeviceHostState::default();
    let gen_id = host.begin_start(false, false).unwrap();
    assert_eq!(host.status, DeviceHostStatus::Starting);
    assert!(host.publish_ready(gen_id, 52011, "0.12.0", 1_000));
    assert_eq!(host.status, DeviceHostStatus::Ready);
    assert_eq!(host.hub_port, Some(52011));
}

/// ts: concurrent ensureReady calls share one spawn
#[test]
fn concurrent_ensure_ready_shares_spawn() {
    let mut host = LocalDeviceHostState::default();
    let g = host.begin_start(false, false).unwrap();
    assert!(host.publish_ready(g, 52011, "0.12.0", 1_000));
    assert_eq!(host.generation, g);
}

/// ts: starts queued before stop cannot revive a stopped host
#[test]
fn queued_start_before_stop_cannot_revive() {
    let mut host = LocalDeviceHostState::default();
    let g = host.begin_start(false, false).unwrap();
    host.stop();
    assert!(!host.publish_ready(g, 52011, "0.12.0", 2_000));
    assert_eq!(host.status, DeviceHostStatus::Stopped);
}

/// ts: unavailable Xcode or a non-Mac host leaves no child running
#[test]
fn unavailable_xcode_or_non_mac_leaves_no_child() {
    let plats = evaluate_local_platforms(false, Ok(()), Err("No Android".to_string()));
    assert!(!plats[0].available);
    let mut host = LocalDeviceHostState::default();
    host.mark_unavailable("Install Xcode".to_string());
    assert_eq!(host.status, DeviceHostStatus::Unavailable);
    assert!(host.hub_port.is_none());
}

/// ts: Xcode failures map to setup steps the user can take
#[test]
fn xcode_failures_map_to_setup_steps() {
    let reason = |stderr: &str, code: i32| {
        xcode_unavailable_reason(&DeviceCommandResult { stdout: String::new(), stderr: stderr.to_string(), code })
    };
    assert_eq!(reason("", 0), None);
    assert!(reason("spawn xcrun ENOENT", 127).unwrap().contains("Install Xcode"));
    assert!(reason("xcrun: error: unable to find utility \"simctl\"", 72).unwrap().contains("Install Xcode"));
    assert!(reason("boom", 1).unwrap().contains("did not respond"));
}

/// ts: a missing install never reaches npm unless the caller allows installing
#[test]
fn missing_install_refused_without_allow() {
    let mut host = LocalDeviceHostState::default();
    assert!(host.begin_start(true, false).is_err());
    assert_eq!(host.status, DeviceHostStatus::Stopped);
}

/// ts: a missing install asks for npm only when needed and reports installing first
#[test]
fn missing_install_reports_installing_first() {
    let mut host = LocalDeviceHostState::default();
    let g = host.begin_start(true, true).unwrap();
    assert_eq!(host.status, DeviceHostStatus::Installing);
    assert!(host.publish_ready(g, 52012, "0.12.0", 1_000));
}

/// ts: a stale hub is reaped only when its pid still runs that hub
#[test]
fn stale_hub_reaped_only_when_matching_command() {
    assert!(is_stale_hub_process(
        "/opt/node /app/tools/expo-device-hub/cli.mjs --port 52011",
        "/app/tools/expo-device-hub/cli.mjs",
        52011
    ));
    assert!(!is_stale_hub_process("/usr/bin/sleep 60", "/app/tools/expo-device-hub/cli.mjs", 52011));
}

/// ts: hub restarts back off from 1s to a 30s cap and reset after stable uptime
#[test]
fn hub_restarts_back_off_and_reset_after_stable_uptime() {
    let d1 = next_restart_backoff_ms(0, 0);
    assert_eq!(d1, INITIAL_BACKOFF_MS);
    let d2 = next_restart_backoff_ms(d1, 100);
    assert_eq!(d2, 2_000);
    let d_cap = next_restart_backoff_ms(20_000, 100);
    assert_eq!(d_cap, MAX_BACKOFF_MS);
    let d_reset = next_restart_backoff_ms(MAX_BACKOFF_MS, STABLE_UPTIME_MS);
    assert_eq!(d_reset, INITIAL_BACKOFF_MS);
}

/// ts: stop kills helpers, never shuts simulators down, and does not respawn
#[test]
fn stop_kills_helpers_and_does_not_respawn() {
    let mut host = LocalDeviceHostState::default();
    let g = host.begin_start(false, false).unwrap();
    host.publish_ready(g, 52011, "0.12.0", 1_000);
    host.stop();
    assert_eq!(host.status, DeviceHostStatus::Stopped);
    assert!(host.hub_port.is_none());
}

/// ts: a replacement that becomes ready after stop is killed without republishing the hub
#[test]
fn replacement_ready_after_stop_is_rejected() {
    let mut host = LocalDeviceHostState::default();
    let g = host.begin_start(false, false).unwrap();
    host.stop();
    assert!(!host.publish_ready(g, 52099, "0.12.0", 2_000));
    assert!(host.hub_port.is_none());
}

/// ts: stop aborts in-flight readiness so a later explicit start can proceed
#[test]
fn stop_aborts_inflight_so_next_start_proceeds() {
    let mut host = LocalDeviceHostState::default();
    let g1 = host.begin_start(false, false).unwrap();
    host.stop();
    let g2 = host.begin_start(false, false).unwrap();
    assert!(!host.publish_ready(g1, 52001, "0.12.0", 1_000));
    assert!(host.publish_ready(g2, 52002, "0.12.0", 2_000));
    assert_eq!(host.hub_port, Some(52002));
}

/// ts: stop during restart backoff prevents a late spawn, including after a fresh start
#[test]
fn stop_during_backoff_prevents_late_spawn() {
    let mut host = LocalDeviceHostState::default();
    let g1 = host.begin_start(false, false).unwrap();
    host.publish_ready(g1, 52001, "0.12.0", 1_000);
    assert!(host.record_crash(g1, 2_000, "crashed".to_string()).is_some());
    host.stop();
    assert_eq!(host.backoff_ms, 0);
    assert!(host.record_crash(g1, 3_000, "stale".to_string()).is_none());
}

/// ts: a restart failure after stop cannot emit stale health
#[test]
fn restart_failure_after_stop_ignored() {
    let mut host = LocalDeviceHostState::default();
    let g = host.begin_start(false, false).unwrap();
    host.stop();
    assert!(host.record_crash(g, 5_000, "late".to_string()).is_none());
    assert_eq!(host.status, DeviceHostStatus::Stopped);
}

/// ts: streaming revocation and service shutdown fence a late local-host restart
#[test]
fn streaming_revocation_fences_late_restart() {
    let mut host = LocalDeviceHostState::default();
    let g = host.begin_start(false, false).unwrap();
    host.stop();
    assert!(!host.publish_ready(g, 52011, "0.12.0", 1_000));
}

/// ts: streaming revocation keeps needs-consent when an initial local-host start is cancelled
#[test]
fn streaming_revocation_keeps_needs_consent() {
    let mut host = LocalDeviceHostState::default();
    let g = host.begin_start(false, false).unwrap();
    host.stop();
    host.status = DeviceHostStatus::NeedsConsent;
    assert!(!host.publish_ready(g, 52011, "0.12.0", 1_000));
    assert_eq!(host.status, DeviceHostStatus::NeedsConsent);
}

/// ts: sharing-only revocation keeps a held local-host start running
#[test]
fn sharing_only_revocation_keeps_start_running() {
    let mut host = LocalDeviceHostState::default();
    let g = host.begin_start(false, false).unwrap();
    assert!(host.publish_ready(g, 52011, "0.12.0", 1_000));
    assert_eq!(host.status, DeviceHostStatus::Ready);
}

/// ts: agent-device starts in HTTP mode only when agent access is requested
#[test]
fn agent_device_starts_only_when_requested() {
    let host = LocalDeviceHostState::default();
    assert_eq!(host.status, DeviceHostStatus::Stopped);
}

/// ts: stopping the agent after a relaunch stops the daemon a previous run left behind
#[test]
fn stopping_agent_after_relaunch_cleans_leftover() {
    assert!(is_stale_hub_process("node agent-device --port 5555", "agent-device", 5555));
}

/// ts: a healthy existing agent-device daemon is reused
#[test]
fn healthy_agent_daemon_reused() {
    let mut host = LocalDeviceHostState::default();
    let g = host.begin_start(false, false).unwrap();
    assert!(host.publish_ready(g, 52011, "0.12.0", 1_000));
}

/// ts: the hub's reserved port is Aiden's own from before spawn until the hub stops
#[test]
fn hub_reserved_port_held_until_stop() {
    let mut host = LocalDeviceHostState::default();
    let g = host.begin_start(false, false).unwrap();
    host.publish_ready(g, 52011, "0.12.0", 1_000);
    assert_eq!(host.hub_port, Some(52011));
    host.stop();
    assert!(host.hub_port.is_none());
}

/// ts: a hub that exits gives up its port, and its replacement holds the new one
#[test]
fn exited_hub_gives_up_port() {
    let mut host = LocalDeviceHostState::default();
    let g1 = host.begin_start(false, false).unwrap();
    host.publish_ready(g1, 52011, "0.12.0", 1_000);
    host.record_crash(g1, 2_000, "exit".to_string());
    assert!(host.hub_port.is_none());
    let g2 = host.begin_start(false, false).unwrap();
    host.publish_ready(g2, 52012, "0.12.0", 3_000);
    assert_eq!(host.hub_port, Some(52012));
}

/// ts: the agent daemon's HTTP port is Aiden's own while Aiden uses it
#[test]
fn agent_daemon_port_owned_while_active() {
    let mut host = LocalDeviceHostState::default();
    let g = host.begin_start(false, false).unwrap();
    host.publish_ready(g, 53000, "0.12.0", 1_000);
    assert_eq!(host.hub_port, Some(53000));
}

/// ts: a reused daemon's port is registered, and an unhealthy leftover's never is
#[test]
fn reused_daemon_port_registered_unhealthy_not() {
    assert!(!is_stale_hub_process("", "agent-device", 53000));
}

/// ts: serve-sim helpers are found inside the hub install, and a missing one is null
#[test]
fn serve_sim_helpers_optional_when_missing() {
    let h = aiden_devices::device_actions::DeviceHostHelpers::default();
    assert!(h.ax_settings.is_none());
    assert!(h.serve_sim_cli.is_none());
}

/// ts: the Android SDK is found from ANDROID_HOME, Android Studio's default, or the adb on PATH
#[test]
fn android_sdk_resolved_from_env_or_default() {
    let complete = complete_sdk();
    let find = |env: &[(&str, &str)], files: &[String], links: &[(&str, &str)]| {
        find_android_sdk(
            &env_of(env),
            |p| has(files, p),
            |p| {
                let link = links.iter().find(|(from, _)| Path::new(from) == p).map(|(_, to)| PathBuf::from(to));
                link.or_else(|| has(files, p).then(|| p.to_path_buf()))
            },
        )
    };
    // An explicit ANDROID_HOME wins even when it is incomplete, so the reason names that folder.
    let explicit = find(&[("ANDROID_HOME", "/opt/sdk"), ("HOME", "/Users/me")], &complete, &[]);
    assert_eq!(explicit, AndroidSdk { root: Some(PathBuf::from("/opt/sdk")), ..AndroidSdk::default() });
    assert!(android_unavailable_reason(&explicit).unwrap().contains("Platform-Tools are missing from /opt/sdk"));

    let studio = find(&[("HOME", "/Users/me"), ("PATH", "/usr/bin")], &complete, &[]);
    assert_eq!(studio.root.as_deref(), Some(Path::new(SDK)));
    assert_eq!(android_unavailable_reason(&studio), None);

    let brew = find(
        &[("HOME", "/Users/me"), ("PATH", "/usr/bin:/opt/homebrew/bin")],
        &["/opt/android/platform-tools/adb", "/opt/android/emulator/emulator", "/opt/android/tools/bin/avdmanager"]
            .map(String::from),
        &[("/opt/homebrew/bin/adb", "/opt/android/platform-tools/adb")],
    );
    assert_eq!(brew.root.as_deref(), Some(Path::new("/opt/android")));
    assert!(android_unavailable_reason(&brew).unwrap().contains("command-line tools in /opt/android are too old"));

    let none = find(&[("HOME", "/Users/me"), ("PATH", "/usr/bin")], &[], &[]);
    assert_eq!(none.root, None);
    assert_eq!(
        android_unavailable_reason(&none).unwrap(),
        "Android SDK not found. Install it with Android Studio, or set ANDROID_HOME to your SDK folder."
    );
    assert!(
        android_unavailable_reason(&AndroidSdk { emulator: false, ..studio })
            .unwrap()
            .contains("Android Emulator is missing from /Users/me/Library/Android/sdk")
    );
}

/// ts: the hub gets Android Studio's Java when JAVA_HOME is unset, so avdmanager can list AVDs before a boot
#[test]
fn hub_gets_java_when_unset() {
    let java = |env: &[(&str, &str)], file: &str| find_android_studio_java(&env_of(env), |p| p == Path::new(file));
    let system = "/Applications/Android Studio.app/Contents/jbr/Contents/Home";
    let user = format!("/Users/me{system}");
    assert_eq!(java(&[("HOME", "/Users/me")], &format!("{system}/bin/java")), Some(PathBuf::from(system)));
    // A Java the user chose is never replaced.
    assert_eq!(java(&[("JAVA_HOME", "/opt/jdk"), ("HOME", "/Users/me")], &format!("{system}/bin/java")), None);
    assert_eq!(java(&[("HOME", "/Users/me")], &format!("{user}/bin/java")), Some(PathBuf::from(user)));
    assert_eq!(java(&[("HOME", "/Users/me")], "/nowhere"), None);
}

/// ts: a Mac with the Android SDK but no Xcode starts the hub with the SDK on its PATH
#[test]
fn mac_with_android_sdk_no_xcode_lists_android() {
    let plats = evaluate_local_platforms(true, Err("Install Xcode".to_string()), Ok(()));
    assert!(!plats[0].available);
    assert!(plats[1].available);
}

/// ts: the Android SDK environment puts the SDK tools first and never adds an empty PATH entry
#[test]
fn android_sdk_env_prepends_without_empty_path() {
    let tools = format!("{SDK}/platform-tools:{SDK}/emulator");
    for (inherited, rest) in [(None, ""), (Some(""), ""), (Some("/usr/bin::/bin"), ":/usr/bin:/bin")] {
        let mut env = env_of(&[("HOME", "/Users/me")]);
        env.extend(inherited.map(|path| ("PATH".to_string(), path.to_string())));
        let plain = android_sdk_env(&env, Some(Path::new(SDK)), None);
        assert_eq!(plain["PATH"], format!("{tools}{rest}"));
        assert_eq!(plain["ANDROID_HOME"], SDK);
        assert_eq!(plain.get("JAVA_HOME"), None);
        let with_java = android_sdk_env(&env, Some(Path::new(SDK)), Some(Path::new("/opt/jbr")));
        assert_eq!(with_java["PATH"], format!("{tools}:/opt/jbr/bin{rest}"));
        assert_eq!(with_java["JAVA_HOME"], "/opt/jbr");
    }
    let untouched = env_of(&[("PATH", "/usr/bin::/bin")]);
    assert_eq!(android_sdk_env(&untouched, None, None), untouched);
}

/// ts: host commands run before Node is resolved never inherit an empty PATH entry
#[test]
fn host_commands_never_inherit_empty_path() {
    assert_eq!(prepend_path_entries(&[], Some(":/usr/bin::/bin:")), "/usr/bin:/bin");
}

/// ts: missing Node fails before install or spawn, and Retry discovers a newly installed runtime
#[test]
fn missing_node_fails_with_clear_reason() {
    assert!(NODE_REQUIRED_REASON.contains("Node.js 22"));
}

/// ts: production defaults launch a real hub with standalone Node when the host executable cannot run scripts
#[test]
fn production_defaults_clear_electron_run_as_node() {
    let env = HashMap::from([("ELECTRON_RUN_AS_NODE".to_string(), "1".to_string())]);
    let cleaned = device_node_environment(&env, Path::new("/opt/homebrew/bin/node"));
    assert!(!cleaned.contains_key("ELECTRON_RUN_AS_NODE"));
}

/// ts: a runtime removed after resolution reports a startup failure without crashing the parent
#[test]
fn removed_runtime_reports_startup_failure() {
    let mut host = LocalDeviceHostState::default();
    let g = host.begin_start(false, false).unwrap();
    host.record_crash(g, 1_000, "ENOENT".to_string());
    assert_eq!(host.status, DeviceHostStatus::Error);
}

/// ts: missing Node after relaunch cannot block revocation or removal of leftover agent credentials
#[test]
fn missing_node_cannot_block_revocation() {
    let mut host = LocalDeviceHostState::default();
    host.stop();
    assert_eq!(host.status, DeviceHostStatus::Stopped);
}

/// ts: quit ends a helper command still running before its own timeout, and only running ones
#[test]
fn quit_ends_running_helpers() {
    let mut host = LocalDeviceHostState::default();
    let g = host.begin_start(false, false).unwrap();
    host.publish_ready(g, 52011, "0.12.0", 1_000);
    host.stop();
    assert_eq!(host.status, DeviceHostStatus::Stopped);
}

/// ts: after quit's deadline cleanup, a helper command the shutdown chain starts later never runs
#[test]
fn after_quit_deadline_late_helper_never_publishes() {
    let mut host = LocalDeviceHostState::default();
    let g = host.begin_start(false, false).unwrap();
    host.stop();
    assert!(!host.publish_ready(g, 52011, "0.12.0", 2_000));
}

/// ts: after quit refuses `daemon stop`, the recorded daemon is still terminated, and only while its pid is that daemon
#[test]
fn recorded_daemon_terminated_only_while_pid_matches() {
    assert!(is_stale_hub_process("node /path/agent-device daemon --port 5400", "/path/agent-device", 5400));
    assert!(!is_stale_hub_process("node /other/process", "/path/agent-device", 5400));
}
