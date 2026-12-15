//! Typed Android Emulator actions and settings reader (`adb` argv builders).
//! Port of `main/services/devices/android-device-actions.ts`.

use std::sync::LazyLock;

use regex::Regex;

use crate::device_actions::{
    DeviceActionCommand, DeviceActionUnavailableError, DeviceCommandOptions, DeviceHostContext,
};
use crate::shared::{
    DeviceActionInput, DeviceActionKind, DeviceAppearance, DeviceOrientationValue, DevicePermission,
    DevicePermissionDecision, DevicePlatform, DeviceSettings, DeviceTextSize, DeviceToggle, device_action_supported,
    is_app_id,
};

const ADB_ACTION_TIMEOUT_MS: u64 = 30_000;
const ADB_SETTINGS_TIMEOUT_MS: u64 = 10_000;

static DEVICE_SHELL_SAFE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_./:=@%+,-]+$").unwrap_or_else(|_| unreachable!("static regex")));

static EMULATOR_SERIAL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^emulator-\d+$").unwrap_or_else(|_| unreachable!("static regex")));

static FOCUSED_PACKAGE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"m(?:CurrentFocus|FocusedApp)=\w+\{[^ ]+ u\d+ ([^/ }]+)[/ }]")
        .unwrap_or_else(|_| unreachable!("static regex"))
});

static KO_LINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^KO\b").unwrap_or_else(|_| unreachable!("static regex")));

pub fn text_size_from_android(scale: f64) -> DeviceTextSize {
    if scale <= 0.9 {
        DeviceTextSize::Small
    } else if scale >= 1.25 {
        DeviceTextSize::ExtraLarge
    } else if scale >= 1.1 {
        DeviceTextSize::Large
    } else {
        DeviceTextSize::Default
    }
}

fn android_text_size_scale(size: DeviceTextSize) -> &'static str {
    match size {
        DeviceTextSize::Small => "0.85",
        DeviceTextSize::Default => "1.0",
        DeviceTextSize::Large => "1.15",
        DeviceTextSize::ExtraLarge => "1.3",
    }
}

pub fn android_runtime_permissions(permission: DevicePermission) -> &'static [&'static str] {
    match permission {
        DevicePermission::Camera => &["android.permission.CAMERA"],
        DevicePermission::Microphone => &["android.permission.RECORD_AUDIO"],
        DevicePermission::Photos => {
            &["android.permission.READ_MEDIA_IMAGES", "android.permission.READ_EXTERNAL_STORAGE"]
        }
        DevicePermission::Contacts => &["android.permission.READ_CONTACTS", "android.permission.WRITE_CONTACTS"],
        DevicePermission::Calendar => &["android.permission.READ_CALENDAR", "android.permission.WRITE_CALENDAR"],
        DevicePermission::Location => {
            &["android.permission.ACCESS_FINE_LOCATION", "android.permission.ACCESS_COARSE_LOCATION"]
        }
        DevicePermission::Notifications => &["android.permission.POST_NOTIFICATIONS"],
        DevicePermission::Motion => &["android.permission.ACTIVITY_RECOGNITION"],
        DevicePermission::Reminders | DevicePermission::MediaLibrary | DevicePermission::Faceid => &[],
    }
}

fn android_gravity(o: DeviceOrientationValue) -> &'static str {
    match o {
        DeviceOrientationValue::Portrait => "0:9.81:0",
        DeviceOrientationValue::LandscapeLeft => "9.81:0:0",
        DeviceOrientationValue::PortraitUpsideDown => "0:-9.81:0",
        DeviceOrientationValue::LandscapeRight => "-9.81:0:0",
    }
}

fn android_rotation(o: DeviceOrientationValue) -> &'static str {
    match o {
        DeviceOrientationValue::Portrait => "0",
        DeviceOrientationValue::LandscapeLeft => "1",
        DeviceOrientationValue::PortraitUpsideDown => "2",
        DeviceOrientationValue::LandscapeRight => "3",
    }
}

const ANIMATION_SCALES: &[&str] = &["animator_duration_scale", "transition_animation_scale", "window_animation_scale"];

pub fn device_shell_quote(value: &str) -> String {
    if DEVICE_SHELL_SAFE.is_match(value) { value.to_string() } else { format!("'{}'", value.replace('\'', "'\"'\"'")) }
}

pub fn is_emulator_serial(serial: &str) -> bool {
    EMULATOR_SERIAL_RE.is_match(serial)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AndroidActionStep {
    pub command: DeviceActionCommand,
    pub optional: bool,
}

fn adb(serial: &str, args: &[&str]) -> AndroidActionStep {
    let mut full = vec!["-s".to_string(), serial.to_string()];
    full.extend(args.iter().map(|s| (*s).to_string()));
    AndroidActionStep { command: DeviceActionCommand::new("adb", full), optional: false }
}

fn adb_shell(serial: &str, args: &[&str]) -> AndroidActionStep {
    let mut full = vec!["-s".to_string(), serial.to_string(), "shell".to_string()];
    full.extend(args.iter().map(|a| device_shell_quote(a)));
    AndroidActionStep { command: DeviceActionCommand::new("adb", full), optional: false }
}

fn action_type_name(action: &DeviceActionKind) -> &'static str {
    match action {
        DeviceActionKind::SetAppearance { .. } => "setAppearance",
        DeviceActionKind::SetTextSize { .. } => "setTextSize",
        DeviceActionKind::SetToggle { .. } => "setToggle",
        DeviceActionKind::SetLiquidGlass { .. } => "setLiquidGlass",
        DeviceActionKind::SetColorFilter { .. } => "setColorFilter",
        DeviceActionKind::OpenUrl { .. } => "openUrl",
        DeviceActionKind::LaunchApp { .. } => "launchApp",
        DeviceActionKind::TerminateApp { .. } => "terminateApp",
        DeviceActionKind::SendPush { .. } => "sendPush",
        DeviceActionKind::SetPermission { .. } => "setPermission",
        DeviceActionKind::SetLocation { .. } => "setLocation",
        DeviceActionKind::ClearLocation => "clearLocation",
        DeviceActionKind::SetOrientation { .. } => "setOrientation",
    }
}

pub fn android_action_commands(
    input: &DeviceActionInput,
) -> Result<Vec<AndroidActionStep>, DeviceActionUnavailableError> {
    let setting = match &input.action {
        DeviceActionKind::SetToggle { setting, .. } => Some(*setting),
        _ => None,
    };
    let permission = match &input.action {
        DeviceActionKind::SetPermission { permission, .. } => Some(*permission),
        _ => None,
    };
    if !device_action_supported(DevicePlatform::Android, action_type_name(&input.action), setting, permission) {
        return Err(DeviceActionUnavailableError("Android Emulators do not support this setting.".to_string()));
    }

    let serial = &input.device_id;
    match &input.action {
        DeviceActionKind::SetAppearance { value } => Ok(vec![adb_shell(
            serial,
            &["cmd", "uimode", "night", if *value == DeviceAppearance::Dark { "yes" } else { "no" }],
        )]),
        DeviceActionKind::SetTextSize { value } => {
            Ok(vec![adb_shell(serial, &["settings", "put", "system", "font_scale", android_text_size_scale(*value)])])
        }
        DeviceActionKind::SetToggle { setting, value } => {
            if *setting == DeviceToggle::NetworkEnabled {
                let state = if *value { "enable" } else { "disable" };
                return Ok(vec![
                    adb_shell(serial, &["svc", "wifi", state]),
                    adb_shell(serial, &["svc", "data", state]),
                ]);
            }
            let v = if *value { "0" } else { "1" };
            Ok(ANIMATION_SCALES.iter().map(|key| adb_shell(serial, &["settings", "put", "global", key, v])).collect())
        }
        DeviceActionKind::SetOrientation { value } => {
            if is_emulator_serial(serial) {
                Ok(vec![
                    adb_shell(serial, &["settings", "put", "system", "accelerometer_rotation", "1"]),
                    adb_shell(serial, &["cmd", "window", "user-rotation", "free"]),
                    adb(serial, &["emu", "sensor", "set", "acceleration", android_gravity(*value)]),
                ])
            } else {
                Ok(vec![adb_shell(serial, &["cmd", "window", "user-rotation", "lock", android_rotation(*value)])])
            }
        }
        DeviceActionKind::SetLocation { latitude, longitude } => {
            let lon = longitude.to_string();
            let lat = latitude.to_string();
            Ok(vec![adb(serial, &["emu", "geo", "fix", &lon, &lat])])
        }
        DeviceActionKind::ClearLocation => Ok(vec![]),
        DeviceActionKind::SetPermission { permission, decision, app_id } => {
            let verb = if *decision == DevicePermissionDecision::Grant { "grant" } else { "revoke" };
            Ok(android_runtime_permissions(*permission)
                .iter()
                .map(|perm| {
                    let mut step = adb_shell(serial, &["pm", verb, app_id.as_str(), perm]);
                    step.optional = true;
                    step
                })
                .collect())
        }
        DeviceActionKind::OpenUrl { url } => {
            Ok(vec![adb_shell(serial, &["am", "start", "-a", "android.intent.action.VIEW", "-d", url.as_str()])])
        }
        DeviceActionKind::LaunchApp { app_id } => Ok(vec![adb_shell(
            serial,
            &["monkey", "-p", app_id.as_str(), "-c", "android.intent.category.LAUNCHER", "1"],
        )]),
        DeviceActionKind::TerminateApp { app_id } => {
            Ok(vec![adb_shell(serial, &["am", "force-stop", app_id.as_str()])])
        }
        _ => Err(DeviceActionUnavailableError("Android Emulators do not support this setting.".to_string())),
    }
}

fn android_action_label(action: &DeviceActionKind) -> &'static str {
    match action {
        DeviceActionKind::SetAppearance { .. } => "change the appearance",
        DeviceActionKind::SetTextSize { .. } => "change the text size",
        DeviceActionKind::SetToggle { .. } => "change the setting",
        DeviceActionKind::SetLiquidGlass { .. } => "change Liquid Glass",
        DeviceActionKind::SetColorFilter { .. } => "change the color filter",
        DeviceActionKind::OpenUrl { .. } => "open the link",
        DeviceActionKind::LaunchApp { .. } => "launch the app",
        DeviceActionKind::TerminateApp { .. } => "quit the app",
        DeviceActionKind::SendPush { .. } => "deliver the notification",
        DeviceActionKind::SetPermission { .. } => "change the permission",
        DeviceActionKind::SetLocation { .. } => "set the location",
        DeviceActionKind::ClearLocation => "clear the location",
        DeviceActionKind::SetOrientation { .. } => "rotate",
    }
}

pub fn run_android_device_action(ctx: &mut DeviceHostContext<'_>, input: &DeviceActionInput) -> Result<(), String> {
    let steps = android_action_commands(input).map_err(|e| e.to_string())?;
    for step in steps {
        let opts = DeviceCommandOptions { timeout_ms: Some(ADB_ACTION_TIMEOUT_MS), ..DeviceCommandOptions::default() };
        let res = ctx.runner.run(&step.command.command, &step.command.args, &opts)?;
        let failed = res.code != 0 || KO_LINE_RE.is_match(&res.stdout);
        if failed && !step.optional {
            let combined = format!("{}\n{}", res.stderr, res.stdout);
            let detail = combined.trim().lines().last().map(str::trim).filter(|s| !s.is_empty());
            let label = android_action_label(&input.action);
            return match detail {
                Some(d) => Err(format!("The emulator could not {label}: {d}")),
                None => Err(format!("The emulator could not {label}.")),
            };
        }
    }
    Ok(())
}

pub fn parse_android_focused_package(dump: &str) -> Option<String> {
    let caps = FOCUSED_PACKAGE_RE.captures(dump)?;
    let name = caps.get(1)?.as_str();
    is_app_id(name).then(|| name.to_string())
}

pub fn read_android_device_settings(ctx: &mut DeviceHostContext<'_>, serial: &str) -> DeviceSettings {
    let mut read_shell = |args: &[&str]| -> Option<String> {
        let step = adb_shell(serial, args);
        let opts =
            DeviceCommandOptions { timeout_ms: Some(ADB_SETTINGS_TIMEOUT_MS), ..DeviceCommandOptions::default() };
        let res = ctx.runner.run(&step.command.command, &step.command.args, &opts).ok()?;
        let val = res.stdout.trim();
        if res.code == 0 && !val.is_empty() { Some(val.to_string()) } else { None }
    };

    let night = read_shell(&["cmd", "uimode", "night"]);
    let font_scale = read_shell(&["settings", "get", "system", "font_scale"]);
    let animator = read_shell(&["settings", "get", "global", "animator_duration_scale"]);
    let wifi = read_shell(&["settings", "get", "global", "wifi_on"]);
    let focus = read_shell(&["dumpsys", "window"]);

    let appearance = night.as_deref().and_then(|n| {
        if n.contains("yes") {
            Some(DeviceAppearance::Dark)
        } else if n.contains("no") {
            Some(DeviceAppearance::Light)
        } else {
            None
        }
    });
    let text_size = font_scale
        .as_deref()
        .filter(|s| *s != "null")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .map(text_size_from_android);
    let reduce_motion = animator
        .as_deref()
        .filter(|s| *s != "null")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .map(|v| v == 0.0);
    let network_enabled = wifi.as_deref().and_then(|w| match w {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    });
    let foreground_app = focus.as_deref().and_then(parse_android_focused_package);

    DeviceSettings {
        appearance,
        text_size,
        reduce_motion,
        network_enabled,
        foreground_app,
        ..DeviceSettings::default()
    }
}
