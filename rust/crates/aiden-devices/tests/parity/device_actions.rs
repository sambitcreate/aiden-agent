//! port-of: main/services/devices/device-actions.test.ts

use aiden_devices::device_actions::{
    DeviceActionCommand, DeviceActionUnavailableError, DeviceCommandOptions, DeviceCommandResult, DeviceCommandRunner,
    DeviceHostContext, DeviceHostHelpers, ios_action_command, read_device_settings, run_device_action,
    text_size_from_ios,
};
use aiden_devices::shared::{
    DeviceActionInput, DeviceActionKind, DeviceAppearance, DeviceColorFilter, DeviceLiquidGlass, DevicePermission,
    DevicePermissionDecision, DevicePushPayload, DeviceSettings, DeviceTextSize, DeviceToggle,
};
use serde_json::{Map, json};

const AX: &str = "/tools/serve-sim/dist/simax/serve-sim-ax-settings";
const CLI: &str = "/tools/serve-sim/dist/serve-sim.js";

fn helpers() -> DeviceHostHelpers {
    DeviceHostHelpers { ax_settings: Some(AX.to_string()), serve_sim_cli: Some(CLI.to_string()) }
}

fn input(action: DeviceActionKind) -> DeviceActionInput {
    DeviceActionInput { host_id: "local".to_string(), device_id: "UDID-1".to_string(), action }
}

struct FakeRunner<F> {
    calls: Vec<(String, Vec<String>, DeviceCommandOptions)>,
    respond: F,
}

impl<F> FakeRunner<F>
where
    F: FnMut(&[String]) -> Result<DeviceCommandResult, String>,
{
    fn new(respond: F) -> Self {
        Self { calls: Vec::new(), respond }
    }
}

impl<F> DeviceCommandRunner for FakeRunner<F>
where
    F: FnMut(&[String]) -> Result<DeviceCommandResult, String>,
{
    fn run(
        &mut self,
        command: &str,
        args: &[String],
        options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        self.calls.push((command.to_string(), args.to_vec(), options.clone()));
        (self.respond)(args)
    }
}

/// ts: each simctl action is one argv with the UDID after the verb
#[test]
fn each_simctl_action_is_one_argv() {
    let h = helpers();
    let cases: Vec<(DeviceActionKind, Vec<&str>)> = vec![
        (
            DeviceActionKind::SetAppearance { value: DeviceAppearance::Dark },
            vec!["simctl", "ui", "UDID-1", "appearance", "dark"],
        ),
        (
            DeviceActionKind::SetTextSize { value: DeviceTextSize::Large },
            vec!["simctl", "ui", "UDID-1", "content_size", "extra-extra-large"],
        ),
        (
            DeviceActionKind::SetToggle { setting: DeviceToggle::IncreaseContrast, value: false },
            vec!["simctl", "ui", "UDID-1", "increase_contrast", "disabled"],
        ),
        (DeviceActionKind::OpenUrl { url: "myapp://x".to_string() }, vec!["simctl", "openurl", "UDID-1", "myapp://x"]),
        (DeviceActionKind::LaunchApp { app_id: "com.a.b".to_string() }, vec!["simctl", "launch", "UDID-1", "com.a.b"]),
        (
            DeviceActionKind::TerminateApp { app_id: "com.a.b".to_string() },
            vec!["simctl", "terminate", "UDID-1", "com.a.b"],
        ),
        (
            DeviceActionKind::SetPermission {
                permission: DevicePermission::Photos,
                decision: DevicePermissionDecision::Revoke,
                app_id: "com.a.b".to_string(),
            },
            vec!["simctl", "privacy", "UDID-1", "revoke", "photos", "com.a.b"],
        ),
        (
            DeviceActionKind::SetLocation { latitude: 51.5, longitude: -0.12 },
            vec!["simctl", "location", "UDID-1", "set", "51.5,-0.12"],
        ),
        (DeviceActionKind::ClearLocation, vec!["simctl", "location", "UDID-1", "clear"]),
    ];
    for (act, expected) in cases {
        let cmd = ios_action_command("/node", &h, &input(act)).unwrap();
        assert_eq!(cmd.command, "xcrun");
        assert_eq!(cmd.args, expected.into_iter().map(String::from).collect::<Vec<_>>());
    }
}

/// ts: accessibility switches spawn serve-sim's helper inside the simulator
#[test]
fn accessibility_switches_spawn_helper() {
    let h = helpers();
    let spawn = |rest: &[&str]| {
        let mut args = vec!["simctl".to_string(), "spawn".to_string(), "UDID-1".to_string(), AX.to_string()];
        args.extend(rest.iter().map(|s| (*s).to_string()));
        DeviceActionCommand::new("xcrun", args)
    };
    assert_eq!(
        ios_action_command(
            "/node",
            &h,
            &input(DeviceActionKind::SetToggle { setting: DeviceToggle::VoiceOver, value: true })
        )
        .unwrap(),
        spawn(&["set", "voiceover", "on"])
    );
    assert_eq!(
        ios_action_command(
            "/node",
            &h,
            &input(DeviceActionKind::SetToggle { setting: DeviceToggle::ReduceMotion, value: false })
        )
        .unwrap(),
        spawn(&["set", "reduce-motion", "off"])
    );
    assert_eq!(
        ios_action_command("/node", &h, &input(DeviceActionKind::SetLiquidGlass { value: DeviceLiquidGlass::Tinted }))
            .unwrap(),
        spawn(&["set", "liquid-glass", "tinted"])
    );
    assert_eq!(
        ios_action_command(
            "/node",
            &h,
            &input(DeviceActionKind::SetColorFilter { value: DeviceColorFilter::Grayscale })
        )
        .unwrap(),
        spawn(&["set", "color-filter", "grayscale"])
    );
    let no_ax = DeviceHostHelpers { ax_settings: None, serve_sim_cli: Some(CLI.to_string()) };
    let err = ios_action_command(
        "/node",
        &no_ax,
        &input(DeviceActionKind::SetToggle { setting: DeviceToggle::ShowBorders, value: true }),
    )
    .unwrap_err();
    assert!(matches!(err, DeviceActionUnavailableError(_)));
}

/// ts: notification permission runs serve-sim's CLI as Node
#[test]
fn notification_permission_runs_serve_sim_cli() {
    let h = helpers();
    let cmd = ios_action_command(
        "/node",
        &h,
        &input(DeviceActionKind::SetPermission {
            permission: DevicePermission::Notifications,
            decision: DevicePermissionDecision::Grant,
            app_id: "com.a.b".to_string(),
        }),
    )
    .unwrap();
    assert_eq!(cmd.command, "/node");
    assert_eq!(cmd.args, vec![CLI, "permissions", "grant", "notifications", "com.a.b", "-d", "UDID-1"]);
    let no_cli = DeviceHostHelpers { ax_settings: Some(AX.to_string()), serve_sim_cli: None };
    assert!(
        ios_action_command(
            "/node",
            &no_cli,
            &input(DeviceActionKind::SetPermission {
                permission: DevicePermission::Notifications,
                decision: DevicePermissionDecision::Grant,
                app_id: "com.a.b".to_string(),
            })
        )
        .is_err()
    );
}

/// ts: a push sends its APNs payload on stdin; a bare string becomes the alert
#[test]
fn push_sends_apns_payload_on_stdin() {
    let mut runner = FakeRunner::new(|_| Ok(DeviceCommandResult::default()));
    {
        let mut ctx = DeviceHostContext {
            node_path: "/node".to_string(),
            hub_origin: "http://127.0.0.1:1".to_string(),
            helpers: helpers(),
            env: None,
            runner: &mut runner,
        };
        run_device_action(
            &mut ctx,
            &input(DeviceActionKind::SendPush {
                app_id: "com.a.b".to_string(),
                payload: DevicePushPayload::Text("Hi".to_string()),
            }),
        )
        .unwrap();
        let mut map = Map::new();
        map.insert("aps".to_string(), json!({ "badge": 2 }));
        run_device_action(
            &mut ctx,
            &input(DeviceActionKind::SendPush {
                app_id: "com.a.b".to_string(),
                payload: DevicePushPayload::Object(map),
            }),
        )
        .unwrap();
    }
    assert_eq!(runner.calls[0].1, vec!["simctl", "push", "UDID-1", "com.a.b", "-"]);
    assert_eq!(runner.calls[0].2.stdin.as_deref(), Some(r#"{"aps":{"alert":"Hi"}}"#));
    assert_eq!(runner.calls[1].2.stdin.as_deref(), Some(r#"{"aps":{"badge":2}}"#));
}

/// ts: a failed action surfaces the last stderr line
#[test]
fn failed_action_surfaces_last_stderr_line() {
    let mut runner = FakeRunner::new(|_| {
        Ok(DeviceCommandResult {
            stdout: String::new(),
            stderr: "noise\nInvalid device: UDID-1\n".to_string(),
            code: 1,
        })
    });
    let mut ctx = DeviceHostContext {
        node_path: "/node".to_string(),
        hub_origin: "http://127.0.0.1:1".to_string(),
        helpers: helpers(),
        env: None,
        runner: &mut runner,
    };
    let err = run_device_action(&mut ctx, &input(DeviceActionKind::ClearLocation)).unwrap_err();
    assert!(err.contains("could not clear the location: Invalid device: UDID-1"));
}

/// ts: a successful action runs once
#[test]
fn successful_action_runs_once() {
    let mut runner = FakeRunner::new(|_| Ok(DeviceCommandResult::default()));
    {
        let mut ctx = DeviceHostContext {
            node_path: "/node".to_string(),
            hub_origin: "http://127.0.0.1:1".to_string(),
            helpers: helpers(),
            env: None,
            runner: &mut runner,
        };
        run_device_action(&mut ctx, &input(DeviceActionKind::SetAppearance { value: DeviceAppearance::Light }))
            .unwrap();
    }
    assert_eq!(runner.calls.len(), 1);
}

/// ts: the settings read maps simctl and helper values and degrades failures to unknown
#[test]
fn settings_read_maps_values_and_degrades_failures() {
    let mut runner = FakeRunner::new(|args: &[String]| {
        if args.get(1).map(String::as_str) == Some("spawn") {
            return Ok(DeviceCommandResult {
                stdout: json!({
                    "reduce-motion": "on",
                    "show-borders": "off",
                    "reduce-transparency": "off",
                    "voiceover": "off",
                    "color-filter": "none",
                    "liquid-glass": "clear"
                })
                .to_string(),
                stderr: String::new(),
                code: 0,
            });
        }
        if args.get(3).map(String::as_str) == Some("appearance") {
            return Ok(DeviceCommandResult { stdout: "Dark\n".to_string(), ..DeviceCommandResult::default() });
        }
        if args.get(3).map(String::as_str) == Some("content_size") {
            return Ok(DeviceCommandResult {
                stdout: "accessibility-extra-large\n".to_string(),
                ..DeviceCommandResult::default()
            });
        }
        Err("timed out".to_string())
    });
    let mut ctx = DeviceHostContext {
        node_path: "/node".to_string(),
        hub_origin: "http://127.0.0.1:1".to_string(),
        helpers: helpers(),
        env: None,
        runner: &mut runner,
    };
    assert_eq!(
        read_device_settings(&mut ctx, "UDID-1"),
        DeviceSettings {
            appearance: Some(DeviceAppearance::Dark),
            text_size: Some(DeviceTextSize::ExtraLarge),
            reduce_motion: Some(true),
            increase_contrast: None,
            reduce_transparency: Some(false),
            show_borders: Some(false),
            voice_over: Some(false),
            liquid_glass: Some(DeviceLiquidGlass::Clear),
            color_filter: Some(DeviceColorFilter::None),
            network_enabled: None,
            foreground_app: None,
        }
    );

    let mut unknown_runner = FakeRunner::new(|args: &[String]| {
        Ok(DeviceCommandResult {
            stdout: if args.get(1).map(String::as_str) == Some("spawn") {
                "not json".to_string()
            } else {
                "unsupported".to_string()
            },
            ..DeviceCommandResult::default()
        })
    });
    let mut u_ctx = DeviceHostContext {
        node_path: "/node".to_string(),
        hub_origin: "http://127.0.0.1:1".to_string(),
        helpers: helpers(),
        env: None,
        runner: &mut unknown_runner,
    };
    assert_eq!(
        read_device_settings(&mut u_ctx, "UDID-1"),
        DeviceSettings { text_size: Some(DeviceTextSize::Default), ..DeviceSettings::default() }
    );

    let mut failed_runner = FakeRunner::new(|_| Ok(DeviceCommandResult { code: 2, ..DeviceCommandResult::default() }));
    let mut f_ctx = DeviceHostContext {
        node_path: "/node".to_string(),
        hub_origin: "http://127.0.0.1:1".to_string(),
        helpers: helpers(),
        env: None,
        runner: &mut failed_runner,
    };
    assert_eq!(read_device_settings(&mut f_ctx, "UDID-1"), DeviceSettings::default());

    let mut no_helper_runner =
        FakeRunner::new(|_| Ok(DeviceCommandResult { stdout: "light".to_string(), ..DeviceCommandResult::default() }));
    {
        let mut nh_ctx = DeviceHostContext {
            node_path: "/node".to_string(),
            hub_origin: "http://127.0.0.1:1".to_string(),
            helpers: DeviceHostHelpers::default(),
            env: None,
            runner: &mut no_helper_runner,
        };
        read_device_settings(&mut nh_ctx, "UDID-1");
    }
    assert!(no_helper_runner.calls.iter().all(|c| c.1.get(1).map(String::as_str) != Some("spawn")));
}

/// ts: iOS content-size categories map onto the four shared steps
#[test]
fn ios_content_size_categories_map_to_four_steps() {
    assert_eq!(text_size_from_ios("large"), DeviceTextSize::Default);
    assert_eq!(text_size_from_ios("medium"), DeviceTextSize::Small);
    assert_eq!(text_size_from_ios("extra-large"), DeviceTextSize::Large);
    assert_eq!(text_size_from_ios("accessibility-medium"), DeviceTextSize::ExtraLarge);
}
