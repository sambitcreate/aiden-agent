//! port-of: main/services/devices/android-device-actions.test.ts

use std::process::Command;

use aiden_devices::android_device_actions::{
    android_action_commands, device_shell_quote, parse_android_focused_package, read_android_device_settings,
    run_android_device_action, text_size_from_android,
};
use aiden_devices::device_actions::{
    DeviceCommandOptions, DeviceCommandResult, DeviceCommandRunner, DeviceHostContext, DeviceHostHelpers,
};
use aiden_devices::shared::{
    DeviceActionInput, DeviceActionKind, DeviceAppearance, DeviceLiquidGlass, DeviceOrientationValue, DevicePermission,
    DevicePermissionDecision, DevicePushPayload, DeviceSettings, DeviceTextSize, DeviceToggle,
};

fn target(action: DeviceActionKind) -> DeviceActionInput {
    DeviceActionInput { host_id: "local".to_string(), device_id: "emulator-5554".to_string(), action }
}

struct FakeRunner<F> {
    calls: Vec<Vec<String>>,
    respond: F,
}

impl<F> FakeRunner<F>
where
    F: FnMut(&[String]) -> DeviceCommandResult,
{
    fn new(respond: F) -> Self {
        Self { calls: Vec::new(), respond }
    }
}

impl<F> DeviceCommandRunner for FakeRunner<F>
where
    F: FnMut(&[String]) -> DeviceCommandResult,
{
    fn run(
        &mut self,
        command: &str,
        args: &[String],
        _options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        let mut full = vec![command.to_string()];
        full.extend(args.iter().cloned());
        self.calls.push(full);
        Ok((self.respond)(args))
    }
}

fn device_argv(words: &[String]) -> Vec<String> {
    let joined = words.join(" ");
    let escaped = joined.replace('\\', "\\\\").replace('"', "\\\"").replace('$', "\\$").replace('`', "\\`");
    let script = format!("eval \"set -- {escaped}\"; for a in \"$@\"; do printf \"%s\\0\" \"$a\"; done");
    let out = Command::new("/bin/sh").args(["-c", &script]).output().unwrap();
    let s = String::from_utf8_lossy(&out.stdout);
    let mut parts: Vec<String> = s.split('\0').map(String::from).collect();
    if parts.last().is_some_and(String::is_empty) {
        parts.pop();
    }
    parts
}

/// ts: each Android action is adb with the serial first and no host shell
#[test]
fn each_android_action_is_adb_with_serial_first() {
    let cases: Vec<(DeviceActionKind, Vec<Vec<&str>>)> = vec![
        (
            DeviceActionKind::SetAppearance { value: DeviceAppearance::Dark },
            vec![vec!["shell", "cmd", "uimode", "night", "yes"]],
        ),
        (
            DeviceActionKind::SetTextSize { value: DeviceTextSize::ExtraLarge },
            vec![vec!["shell", "settings", "put", "system", "font_scale", "1.3"]],
        ),
        (
            DeviceActionKind::SetToggle { setting: DeviceToggle::NetworkEnabled, value: false },
            vec![vec!["shell", "svc", "wifi", "disable"], vec!["shell", "svc", "data", "disable"]],
        ),
        (
            DeviceActionKind::SetToggle { setting: DeviceToggle::ReduceMotion, value: true },
            vec![
                vec!["shell", "settings", "put", "global", "animator_duration_scale", "0"],
                vec!["shell", "settings", "put", "global", "transition_animation_scale", "0"],
                vec!["shell", "settings", "put", "global", "window_animation_scale", "0"],
            ],
        ),
        (
            DeviceActionKind::SetOrientation { value: DeviceOrientationValue::LandscapeLeft },
            vec![
                vec!["shell", "settings", "put", "system", "accelerometer_rotation", "1"],
                vec!["shell", "cmd", "window", "user-rotation", "free"],
                vec!["emu", "sensor", "set", "acceleration", "9.81:0:0"],
            ],
        ),
        (
            DeviceActionKind::SetLocation { latitude: 59.3293, longitude: 18.0686 },
            vec![vec!["emu", "geo", "fix", "18.0686", "59.3293"]],
        ),
        (DeviceActionKind::ClearLocation, vec![]),
        (
            DeviceActionKind::LaunchApp { app_id: "com.example.my_app".to_string() },
            vec![vec!["shell", "monkey", "-p", "com.example.my_app", "-c", "android.intent.category.LAUNCHER", "1"]],
        ),
        (
            DeviceActionKind::TerminateApp { app_id: "com.example.app".to_string() },
            vec![vec!["shell", "am", "force-stop", "com.example.app"]],
        ),
    ];
    for (act, expected) in cases {
        let cmds = android_action_commands(&target(act)).unwrap();
        assert!(cmds.iter().all(|c| c.command.command == "adb"));
        let got: Vec<Vec<String>> = cmds.into_iter().map(|c| c.command.args).collect();
        let exp: Vec<Vec<String>> = expected
            .into_iter()
            .map(|args| {
                let mut v = vec!["-s".to_string(), "emulator-5554".to_string()];
                v.extend(args.into_iter().map(String::from));
                v
            })
            .collect();
        assert_eq!(got, exp);
    }
}

/// ts: a physical device rotates with the window-manager lock instead of the emulator sensor
#[test]
fn physical_device_rotates_with_wm_lock() {
    let steps = android_action_commands(&DeviceActionInput {
        host_id: "local".to_string(),
        device_id: "R5CT1234".to_string(),
        action: DeviceActionKind::SetOrientation { value: DeviceOrientationValue::LandscapeRight },
    })
    .unwrap();
    assert_eq!(steps[0].command.args, vec!["-s", "R5CT1234", "shell", "cmd", "window", "user-rotation", "lock", "3"]);
}

/// ts: a URL reaches the device's shell as one argument, metacharacters and all
#[test]
fn url_reaches_device_shell_as_one_argument() {
    let url = "https://example.test/a?b=1&c=$(echo pwned);d='x'`echo hi`";
    let steps = android_action_commands(&target(DeviceActionKind::OpenUrl { url: url.to_string() })).unwrap();
    assert_eq!(&steps[0].command.args[..3], &["-s", "emulator-5554", "shell"]);
    assert_eq!(
        device_argv(&steps[0].command.args[3..]),
        vec!["am", "start", "-a", "android.intent.action.VIEW", "-d", url]
    );
    assert_eq!(device_shell_quote("com.example.app"), "com.example.app");
    assert_eq!(device_argv(&[device_shell_quote("it's here")]), vec!["it's here"]);
}

/// ts: a permission group grants each runtime permission and tolerates undeclared ones
#[test]
fn permission_group_grants_each_and_tolerates_undeclared() {
    let steps = android_action_commands(&target(DeviceActionKind::SetPermission {
        permission: DevicePermission::Location,
        decision: DevicePermissionDecision::Reset,
        app_id: "com.example.app".to_string(),
    }))
    .unwrap();
    let got: Vec<&[String]> = steps.iter().map(|s| &s.command.args[3..]).collect();
    assert_eq!(
        got,
        vec![
            &["pm", "revoke", "com.example.app", "android.permission.ACCESS_FINE_LOCATION"][..],
            &["pm", "revoke", "com.example.app", "android.permission.ACCESS_COARSE_LOCATION"][..],
        ]
    );

    let mut runner = FakeRunner::new(|args: &[String]| {
        if args.iter().any(|a| a == "android.permission.ACCESS_COARSE_LOCATION") {
            DeviceCommandResult { code: 255, ..DeviceCommandResult::default() }
        } else {
            DeviceCommandResult::default()
        }
    });
    {
        let mut ctx = DeviceHostContext {
            node_path: "/node".to_string(),
            hub_origin: "http://127.0.0.1:1".to_string(),
            helpers: DeviceHostHelpers::default(),
            env: None,
            runner: &mut runner,
        };
        run_android_device_action(
            &mut ctx,
            &target(DeviceActionKind::SetPermission {
                permission: DevicePermission::Location,
                decision: DevicePermissionDecision::Grant,
                app_id: "com.example.app".to_string(),
            }),
        )
        .unwrap();
    }
    assert_eq!(runner.calls.len(), 2);
}

/// ts: actions Android cannot run are refused before anything runs
#[test]
fn unsupported_android_actions_refused() {
    for act in [
        DeviceActionKind::SendPush {
            app_id: "com.a.b".to_string(),
            payload: DevicePushPayload::Text("Hi".to_string()),
        },
        DeviceActionKind::SetLiquidGlass { value: DeviceLiquidGlass::Clear },
        DeviceActionKind::SetToggle { setting: DeviceToggle::VoiceOver, value: true },
        DeviceActionKind::SetPermission {
            permission: DevicePermission::Faceid,
            decision: DevicePermissionDecision::Grant,
            app_id: "com.a.b".to_string(),
        },
    ] {
        assert!(android_action_commands(&target(act)).unwrap_err().to_string().contains("do not support"));
    }
}

/// ts: a failed step, or an emulator console KO, stops the action with the device's message
#[test]
fn failed_step_or_ko_stops_action() {
    let mut failing = FakeRunner::new(|_| DeviceCommandResult {
        code: 1,
        stderr: "Error: Unknown option\nadb: device offline".to_string(),
        stdout: String::new(),
    });
    let mut ctx = DeviceHostContext {
        node_path: "/node".to_string(),
        hub_origin: "http://127.0.0.1:1".to_string(),
        helpers: DeviceHostHelpers::default(),
        env: None,
        runner: &mut failing,
    };
    let err = run_android_device_action(
        &mut ctx,
        &target(DeviceActionKind::SetAppearance { value: DeviceAppearance::Light }),
    )
    .unwrap_err();
    assert!(err.contains("The emulator could not change the appearance: adb: device offline"));

    let mut ko = FakeRunner::new(|_| DeviceCommandResult {
        code: 0,
        stdout: "KO: unknown command\n".to_string(),
        stderr: String::new(),
    });
    let mut ctx2 = DeviceHostContext {
        node_path: "/node".to_string(),
        hub_origin: "http://127.0.0.1:1".to_string(),
        helpers: DeviceHostHelpers::default(),
        env: None,
        runner: &mut ko,
    };
    let err2 =
        run_android_device_action(&mut ctx2, &target(DeviceActionKind::SetLocation { latitude: 1.0, longitude: 2.0 }))
            .unwrap_err();
    assert!(err2.contains("could not set the location: KO: unknown command"));

    let mut net = FakeRunner::new(|args: &[String]| DeviceCommandResult {
        code: if args.iter().any(|a| a == "wifi") { 1 } else { 0 },
        ..DeviceCommandResult::default()
    });
    {
        let mut ctx3 = DeviceHostContext {
            node_path: "/node".to_string(),
            hub_origin: "http://127.0.0.1:1".to_string(),
            helpers: DeviceHostHelpers::default(),
            env: None,
            runner: &mut net,
        };
        assert!(
            run_android_device_action(
                &mut ctx3,
                &target(DeviceActionKind::SetToggle { setting: DeviceToggle::NetworkEnabled, value: true })
            )
            .is_err()
        );
    }
    assert_eq!(net.calls.len(), 1);
}

/// ts: settings read what adb reports and leave unreadable values unknown
#[test]
fn settings_read_what_adb_reports() {
    let focus = "  mCurrentFocus=Window{1a2b3c u0 com.example.shop/com.example.shop.MainActivity}\n  mFocusedApp=ActivityRecord{9 u0 com.example.shop/.MainActivity t12}";
    let mut runner = FakeRunner::new(move |args: &[String]| {
        let cmd = args[3..].join(" ");
        match cmd.as_str() {
            "cmd uimode night" => {
                DeviceCommandResult { stdout: "Night mode: yes\n".to_string(), ..DeviceCommandResult::default() }
            }
            "settings get system font_scale" => {
                DeviceCommandResult { stdout: "1.15\n".to_string(), ..DeviceCommandResult::default() }
            }
            "settings get global animator_duration_scale" => {
                DeviceCommandResult { stdout: "0.0\n".to_string(), ..DeviceCommandResult::default() }
            }
            "settings get global wifi_on" => {
                DeviceCommandResult { stdout: "0\n".to_string(), ..DeviceCommandResult::default() }
            }
            "dumpsys window" => DeviceCommandResult { stdout: focus.to_string(), ..DeviceCommandResult::default() },
            _ => DeviceCommandResult { code: 1, ..DeviceCommandResult::default() },
        }
    });
    let mut ctx = DeviceHostContext {
        node_path: "/node".to_string(),
        hub_origin: "http://127.0.0.1:1".to_string(),
        helpers: DeviceHostHelpers::default(),
        env: None,
        runner: &mut runner,
    };
    assert_eq!(
        read_android_device_settings(&mut ctx, "emulator-5554"),
        DeviceSettings {
            appearance: Some(DeviceAppearance::Dark),
            text_size: Some(DeviceTextSize::Large),
            reduce_motion: Some(true),
            network_enabled: Some(false),
            foreground_app: Some("com.example.shop".to_string()),
            ..DeviceSettings::default()
        }
    );

    let mut offline = FakeRunner::new(|_| DeviceCommandResult { code: 1, ..DeviceCommandResult::default() });
    let mut ctx2 = DeviceHostContext {
        node_path: "/node".to_string(),
        hub_origin: "http://127.0.0.1:1".to_string(),
        helpers: DeviceHostHelpers::default(),
        env: None,
        runner: &mut offline,
    };
    assert_eq!(read_android_device_settings(&mut ctx2, "emulator-5554"), DeviceSettings::default());

    let mut unset = FakeRunner::new(|args: &[String]| {
        if args.iter().any(|a| a == "font_scale" || a == "animator_duration_scale") {
            DeviceCommandResult { stdout: "null".to_string(), ..DeviceCommandResult::default() }
        } else {
            DeviceCommandResult { code: 1, ..DeviceCommandResult::default() }
        }
    });
    let mut ctx3 = DeviceHostContext {
        node_path: "/node".to_string(),
        hub_origin: "http://127.0.0.1:1".to_string(),
        helpers: DeviceHostHelpers::default(),
        env: None,
        runner: &mut unset,
    };
    assert_eq!(read_android_device_settings(&mut ctx3, "emulator-5554"), DeviceSettings::default());
}

/// ts: font scales map onto the four shared text sizes
#[test]
fn font_scales_map_to_four_text_sizes() {
    let mapped: Vec<DeviceTextSize> = [0.85, 1.0, 1.15, 1.3, 2.0].into_iter().map(text_size_from_android).collect();
    assert_eq!(
        mapped,
        vec![
            DeviceTextSize::Small,
            DeviceTextSize::Default,
            DeviceTextSize::Large,
            DeviceTextSize::ExtraLarge,
            DeviceTextSize::ExtraLarge
        ]
    );
    assert_eq!(parse_android_focused_package("mCurrentFocus=null"), None);
    assert_eq!(parse_android_focused_package("mCurrentFocus=Window{1 u0 StatusBar}"), None);
}
