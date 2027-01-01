//! Typed iOS Simulator actions, settings reader, and power feature commands.
//! Port of `main/services/devices/device-actions.ts`.

use std::collections::HashMap;

use crate::shared::{
    DEVICE_CLIPBOARD_MAX_BYTES, DeviceActionInput, DeviceActionKind, DeviceColorFilter, DeviceLiquidGlass,
    DevicePermission, DevicePlatform, DevicePushPayload, DeviceSettings, DeviceTextSize, DeviceToggle,
    MAX_DEVICE_PUSH_PAYLOAD_BYTES, check_device_clipboard_str,
};

pub const SIMCTL_ACTION_TIMEOUT_MS: u64 = 30_000;
pub const SIMCTL_SETTINGS_TIMEOUT_MS: u64 = 10_000;
pub const SIMCTL_SHUTDOWN_TIMEOUT_MS: u64 = 60_000;
pub const SIMCTL_ERASE_TIMEOUT_MS: u64 = 120_000;
pub const SIMCTL_CLIPBOARD_TIMEOUT_MS: u64 = 15_000;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceCommandOptions {
    pub timeout_ms: Option<u64>,
    pub stdin: Option<String>,
    pub env: Option<HashMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceCommandResult {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceHostHelpers {
    pub ax_settings: Option<String>,
    pub serve_sim_cli: Option<String>,
}

/// The exit code of a command that was stopped at its time limit.
pub const TIMED_OUT_EXIT: i32 = 124;

pub trait DeviceCommandRunner {
    fn run(
        &mut self,
        command: &str,
        args: &[String],
        options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String>;
}

pub struct DeviceHostContext<'a> {
    pub node_path: String,
    pub hub_origin: String,
    pub helpers: DeviceHostHelpers,
    pub env: Option<HashMap<String, String>>,
    pub runner: &'a mut dyn DeviceCommandRunner,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceActionCommand {
    pub command: String,
    pub args: Vec<String>,
    pub options: DeviceCommandOptions,
}

impl DeviceActionCommand {
    pub fn new(command: impl Into<String>, args: Vec<String>) -> Self {
        Self { command: command.into(), args, options: DeviceCommandOptions::default() }
    }

    pub fn with_stdin(mut self, stdin: impl Into<String>) -> Self {
        self.options.stdin = Some(stdin.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct DeviceActionUnavailableError(pub String);

fn ios_text_size_category(size: DeviceTextSize) -> &'static str {
    match size {
        DeviceTextSize::Small => "small",
        DeviceTextSize::Default => "large",
        DeviceTextSize::Large => "extra-extra-large",
        DeviceTextSize::ExtraLarge => "accessibility-large",
    }
}

pub fn text_size_from_ios(category: &str) -> DeviceTextSize {
    match category {
        "small" => DeviceTextSize::Small,
        "large" => DeviceTextSize::Default,
        "extra-extra-large" => DeviceTextSize::Large,
        "accessibility-large" => DeviceTextSize::ExtraLarge,
        c if c.starts_with("accessibility") => DeviceTextSize::ExtraLarge,
        c if c.contains("extra") => DeviceTextSize::Large,
        "extra-small" | "medium" => DeviceTextSize::Small,
        _ => DeviceTextSize::Default,
    }
}

fn ios_privacy_service(perm: DevicePermission) -> Option<&'static str> {
    match perm {
        DevicePermission::Camera => Some("camera"),
        DevicePermission::Microphone => Some("microphone"),
        DevicePermission::Photos => Some("photos"),
        DevicePermission::Contacts => Some("contacts"),
        DevicePermission::Calendar => Some("calendar"),
        DevicePermission::Reminders => Some("reminders"),
        DevicePermission::Motion => Some("motion"),
        DevicePermission::MediaLibrary => Some("media-library"),
        DevicePermission::Faceid => Some("faceid"),
        DevicePermission::Location => Some("location"),
        DevicePermission::Notifications => None,
    }
}

fn ios_ax_toggle(toggle: DeviceToggle) -> Option<&'static str> {
    match toggle {
        DeviceToggle::ReduceMotion => Some("reduce-motion"),
        DeviceToggle::ReduceTransparency => Some("reduce-transparency"),
        DeviceToggle::ShowBorders => Some("show-borders"),
        DeviceToggle::VoiceOver => Some("voiceover"),
        DeviceToggle::IncreaseContrast | DeviceToggle::NetworkEnabled => None,
    }
}

fn simctl(udid: &str, verb: &str, rest: &[&str]) -> DeviceActionCommand {
    let mut args = vec!["simctl".to_string(), verb.to_string(), udid.to_string()];
    args.extend(rest.iter().map(|s| (*s).to_string()));
    DeviceActionCommand::new("xcrun", args)
}

fn ax_settings(
    helpers: &DeviceHostHelpers,
    udid: &str,
    rest: &[&str],
) -> Result<DeviceActionCommand, DeviceActionUnavailableError> {
    let Some(helper) = helpers.ax_settings.as_deref() else {
        return Err(DeviceActionUnavailableError(
            "This simulator helper version cannot change accessibility settings.".to_string(),
        ));
    };
    let mut args = vec!["simctl".to_string(), "spawn".to_string(), udid.to_string(), helper.to_string()];
    args.extend(rest.iter().map(|s| (*s).to_string()));
    Ok(DeviceActionCommand::new("xcrun", args))
}

fn push_payload_json(payload: &DevicePushPayload) -> Result<String, DeviceActionUnavailableError> {
    let body = match payload {
        DevicePushPayload::Text(s) => serde_json::json!({ "aps": { "alert": s } }).to_string(),
        DevicePushPayload::Object(map) => {
            serde_json::to_string(map).map_err(|e| DeviceActionUnavailableError(e.to_string()))?
        }
    };
    if body.len() > MAX_DEVICE_PUSH_PAYLOAD_BYTES {
        return Err(DeviceActionUnavailableError("The notification payload is larger than 4 KB.".to_string()));
    }
    Ok(body)
}

pub fn ios_action_command(
    node_path: &str,
    helpers: &DeviceHostHelpers,
    input: &DeviceActionInput,
) -> Result<DeviceActionCommand, DeviceActionUnavailableError> {
    let udid = &input.device_id;
    match &input.action {
        DeviceActionKind::SetAppearance { value } => {
            let v = match value {
                crate::shared::DeviceAppearance::Light => "light",
                crate::shared::DeviceAppearance::Dark => "dark",
            };
            Ok(simctl(udid, "ui", &["appearance", v]))
        }
        DeviceActionKind::SetTextSize { value } => {
            Ok(simctl(udid, "ui", &["content_size", ios_text_size_category(*value)]))
        }
        DeviceActionKind::SetToggle { setting, value } => match setting {
            DeviceToggle::IncreaseContrast => {
                Ok(simctl(udid, "ui", &["increase_contrast", if *value { "enabled" } else { "disabled" }]))
            }
            DeviceToggle::NetworkEnabled => {
                Err(DeviceActionUnavailableError("iOS Simulators cannot turn the network off.".to_string()))
            }
            other => {
                let opt = ios_ax_toggle(*other)
                    .ok_or_else(|| DeviceActionUnavailableError("Unsupported toggle.".to_string()))?;
                ax_settings(helpers, udid, &["set", opt, if *value { "on" } else { "off" }])
            }
        },
        DeviceActionKind::SetLiquidGlass { value } => {
            let v = match value {
                DeviceLiquidGlass::Clear => "clear",
                DeviceLiquidGlass::Tinted => "tinted",
            };
            ax_settings(helpers, udid, &["set", "liquid-glass", v])
        }
        DeviceActionKind::SetColorFilter { value } => {
            let v = match value {
                DeviceColorFilter::None => "none",
                DeviceColorFilter::Grayscale => "grayscale",
                DeviceColorFilter::RedGreen => "red-green",
                DeviceColorFilter::GreenRed => "green-red",
                DeviceColorFilter::BlueYellow => "blue-yellow",
            };
            ax_settings(helpers, udid, &["set", "color-filter", v])
        }
        DeviceActionKind::OpenUrl { url } => Ok(simctl(udid, "openurl", &[url.as_str()])),
        DeviceActionKind::LaunchApp { app_id } => Ok(simctl(udid, "launch", &[app_id.as_str()])),
        DeviceActionKind::TerminateApp { app_id } => Ok(simctl(udid, "terminate", &[app_id.as_str()])),
        DeviceActionKind::SendPush { app_id, payload } => {
            let stdin = push_payload_json(payload)?;
            Ok(simctl(udid, "push", &[app_id.as_str(), "-"]).with_stdin(stdin))
        }
        DeviceActionKind::SetPermission { permission, decision, app_id } => {
            let dec = match decision {
                crate::shared::DevicePermissionDecision::Grant => "grant",
                crate::shared::DevicePermissionDecision::Revoke => "revoke",
                crate::shared::DevicePermissionDecision::Reset => "reset",
            };
            if *permission == DevicePermission::Notifications {
                let Some(cli) = helpers.serve_sim_cli.as_deref() else {
                    return Err(DeviceActionUnavailableError(
                        "This simulator helper version cannot change notification permissions.".to_string(),
                    ));
                };
                return Ok(DeviceActionCommand::new(
                    node_path,
                    vec![
                        cli.to_string(),
                        "permissions".to_string(),
                        dec.to_string(),
                        "notifications".to_string(),
                        app_id.clone(),
                        "-d".to_string(),
                        udid.clone(),
                    ],
                ));
            }
            let Some(svc) = ios_privacy_service(*permission) else {
                return Err(DeviceActionUnavailableError("Unsupported permission.".to_string()));
            };
            Ok(simctl(udid, "privacy", &[dec, svc, app_id.as_str()]))
        }
        DeviceActionKind::SetLocation { latitude, longitude } => {
            let coords = format!("{latitude},{longitude}");
            Ok(simctl(udid, "location", &["set", &coords]))
        }
        DeviceActionKind::ClearLocation => Ok(simctl(udid, "location", &["clear"])),
        DeviceActionKind::SetOrientation { .. } => {
            Err(DeviceActionUnavailableError("Rotate an iOS Simulator with the rail's Rotate button.".to_string()))
        }
    }
}

fn action_label(action: &DeviceActionKind) -> &'static str {
    match action {
        DeviceActionKind::SetAppearance { .. } => "change the appearance",
        DeviceActionKind::SetTextSize { .. } => "change the text size",
        DeviceActionKind::SetToggle { .. } => "change the accessibility setting",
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

fn last_line(stderr: &str) -> Option<&str> {
    stderr.trim().lines().last().map(str::trim).filter(|s| !s.is_empty())
}

pub fn run_device_action(ctx: &mut DeviceHostContext<'_>, input: &DeviceActionInput) -> Result<(), String> {
    let cmd = ios_action_command(&ctx.node_path, &ctx.helpers, input).map_err(|e| e.to_string())?;
    let mut opts = cmd.options;
    opts.timeout_ms = Some(SIMCTL_ACTION_TIMEOUT_MS);
    let result = ctx.runner.run(&cmd.command, &cmd.args, &opts)?;
    if result.code != 0 {
        let label = action_label(&input.action);
        return match last_line(&result.stderr) {
            Some(detail) => Err(format!("The simulator could not {label}: {detail}")),
            None => Err(format!("The simulator could not {label}.")),
        };
    }
    Ok(())
}

fn parse_ax_status(stdout: &str, settings: &mut DeviceSettings) {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(stdout) else {
        return;
    };
    let Some(obj) = val.as_object() else {
        return;
    };
    let on_off = |key: &str| match obj.get(key).and_then(|v| v.as_str()) {
        Some("on") => Some(true),
        Some("off") => Some(false),
        _ => None,
    };
    if let Some(v) = on_off("reduce-motion") {
        settings.reduce_motion = Some(v);
    }
    if let Some(v) = on_off("reduce-transparency") {
        settings.reduce_transparency = Some(v);
    }
    if let Some(v) = on_off("show-borders") {
        settings.show_borders = Some(v);
    }
    if let Some(v) = on_off("voiceover") {
        settings.voice_over = Some(v);
    }
    if let Some(s) = obj.get("liquid-glass").and_then(|v| v.as_str())
        && let Some(lg) = DeviceLiquidGlass::parse(s)
    {
        settings.liquid_glass = Some(lg);
    }
    if let Some(s) = obj.get("color-filter").and_then(|v| v.as_str())
        && let Some(cf) = DeviceColorFilter::parse(s)
    {
        settings.color_filter = Some(cf);
    }
}

pub fn read_device_settings(ctx: &mut DeviceHostContext<'_>, udid: &str) -> DeviceSettings {
    let mut read_cmd = |cmd: DeviceActionCommand| -> Option<String> {
        let opts =
            DeviceCommandOptions { timeout_ms: Some(SIMCTL_SETTINGS_TIMEOUT_MS), ..DeviceCommandOptions::default() };
        let res = ctx.runner.run(&cmd.command, &cmd.args, &opts).ok()?;
        let trimmed = res.stdout.trim();
        if res.code == 0 && !trimmed.is_empty() { Some(trimmed.to_string()) } else { None }
    };

    let appearance = read_cmd(simctl(udid, "ui", &["appearance"]))
        .map(|s| s.to_ascii_lowercase())
        .and_then(|s| crate::shared::DeviceAppearance::parse(&s));
    let text_size =
        read_cmd(simctl(udid, "ui", &["content_size"])).map(|s| text_size_from_ios(&s.to_ascii_lowercase()));
    let increase_contrast = read_cmd(simctl(udid, "ui", &["increase_contrast"]))
        .map(|s| s.to_ascii_lowercase())
        .and_then(|s| match s.as_str() {
            "enabled" => Some(true),
            "disabled" => Some(false),
            _ => None,
        });

    let mut settings = DeviceSettings { appearance, text_size, increase_contrast, ..DeviceSettings::default() };

    if let Ok(ax_cmd) = ax_settings(&ctx.helpers, udid, &["status"])
        && let Some(ax_out) = read_cmd(ax_cmd)
    {
        parse_ax_status(&ax_out, &mut settings);
    }

    settings
}

// ---------------------------------------------------------------------------
// Power features: erase, clipboard, screen recording (iOS)
// ---------------------------------------------------------------------------

fn require_ios(platform: DevicePlatform, feature: &str) -> Result<(), DeviceActionUnavailableError> {
    if platform != DevicePlatform::Ios {
        return Err(DeviceActionUnavailableError(format!("{feature} is not available for this device yet.")));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceEraseCommands {
    pub shutdown: DeviceActionCommand,
    pub erase: DeviceActionCommand,
}

pub fn device_erase_commands(
    platform: DevicePlatform,
    udid: &str,
) -> Result<DeviceEraseCommands, DeviceActionUnavailableError> {
    require_ios(platform, "Erasing")?;
    Ok(DeviceEraseCommands { shutdown: simctl(udid, "shutdown", &[]), erase: simctl(udid, "erase", &[]) })
}

pub fn device_clipboard_write_command(
    platform: DevicePlatform,
    udid: &str,
    text: &str,
) -> Result<DeviceActionCommand, DeviceActionUnavailableError> {
    require_ios(platform, "Pasting")?;
    Ok(simctl(udid, "pbcopy", &[]).with_stdin(text))
}

pub fn device_clipboard_read_command(
    platform: DevicePlatform,
    udid: &str,
) -> Result<DeviceActionCommand, DeviceActionUnavailableError> {
    require_ios(platform, "Copying")?;
    Ok(simctl(udid, "pbpaste", &[]))
}

pub fn device_record_video_command(
    platform: DevicePlatform,
    udid: &str,
    file: &str,
) -> Result<DeviceActionCommand, DeviceActionUnavailableError> {
    require_ios(platform, "Screen recording")?;
    Ok(DeviceActionCommand::new(
        "xcrun",
        vec![
            "simctl".to_string(),
            "io".to_string(),
            udid.to_string(),
            "recordVideo".to_string(),
            "--codec=h264".to_string(),
            "--force".to_string(),
            file.to_string(),
        ],
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceErasePhase {
    ShuttingDown,
    Erasing,
    Erased,
}

pub fn erase_device(
    runner: &mut dyn DeviceCommandRunner,
    platform: DevicePlatform,
    device_id: &str,
    booted: bool,
    mut on_phase: impl FnMut(DeviceErasePhase),
) -> Result<bool, String> {
    let cmds = device_erase_commands(platform, device_id).map_err(|e| e.to_string())?;
    if booted {
        on_phase(DeviceErasePhase::ShuttingDown);
        let res = runner.run(
            &cmds.shutdown.command,
            &cmds.shutdown.args,
            &DeviceCommandOptions { timeout_ms: Some(SIMCTL_SHUTDOWN_TIMEOUT_MS), ..DeviceCommandOptions::default() },
        )?;
        let already_off = res.stderr.to_ascii_lowercase().contains("current state: shutdown");
        if res.code != 0 && !already_off {
            return match last_line(&res.stderr) {
                Some(detail) => Err(format!("The simulator did not shut down, so it was not erased: {detail}")),
                None => Err("The simulator did not shut down, so it was not erased.".to_string()),
            };
        }
    }
    on_phase(DeviceErasePhase::Erasing);
    let res = runner.run(
        &cmds.erase.command,
        &cmds.erase.args,
        &DeviceCommandOptions { timeout_ms: Some(SIMCTL_ERASE_TIMEOUT_MS), ..DeviceCommandOptions::default() },
    )?;
    if res.code != 0 {
        return match last_line(&res.stderr) {
            Some(detail) => Err(format!("The simulator could not be erased: {detail}")),
            None => Err("The simulator could not be erased.".to_string()),
        };
    }
    on_phase(DeviceErasePhase::Erased);
    Ok(booted)
}

pub fn write_device_clipboard(
    runner: &mut dyn DeviceCommandRunner,
    platform: DevicePlatform,
    device_id: &str,
    value: &serde_json::Value,
) -> Result<usize, String> {
    let checked = match crate::shared::check_device_clipboard_text(value) {
        crate::shared::DeviceClipboardCheck::Ok { text, bytes } => (text, bytes),
        crate::shared::DeviceClipboardCheck::Err { reason } => return Err(reason),
    };
    let cmd = device_clipboard_write_command(platform, device_id, &checked.0).map_err(|e| e.to_string())?;
    let mut opts = cmd.options;
    opts.timeout_ms = Some(SIMCTL_CLIPBOARD_TIMEOUT_MS);
    let res = runner.run(&cmd.command, &cmd.args, &opts)?;
    if res.code != 0 {
        return match last_line(&res.stderr) {
            Some(detail) => Err(format!("The simulator clipboard could not be set: {detail}")),
            None => Err("The simulator clipboard could not be set.".to_string()),
        };
    }
    Ok(checked.1)
}

pub fn read_device_clipboard(
    runner: &mut dyn DeviceCommandRunner,
    platform: DevicePlatform,
    device_id: &str,
) -> Result<(String, usize), String> {
    let cmd = device_clipboard_read_command(platform, device_id).map_err(|e| e.to_string())?;
    let res = runner.run(
        &cmd.command,
        &cmd.args,
        &DeviceCommandOptions { timeout_ms: Some(SIMCTL_CLIPBOARD_TIMEOUT_MS), ..DeviceCommandOptions::default() },
    )?;
    if res.code != 0 {
        return match last_line(&res.stderr) {
            Some(detail) => Err(format!("The simulator clipboard could not be read: {detail}")),
            None => Err("The simulator clipboard could not be read.".to_string()),
        };
    }
    if res.stdout.is_empty() {
        return Err("The simulator clipboard has no text.".to_string());
    }
    match check_device_clipboard_str(&res.stdout) {
        crate::shared::DeviceClipboardCheck::Ok { text, bytes } => Ok((text, bytes)),
        crate::shared::DeviceClipboardCheck::Err { .. } => {
            Err(format!("The simulator clipboard text is larger than {} KB.", DEVICE_CLIPBOARD_MAX_BYTES / 1024))
        }
    }
}
