//! Android power-feature argv builders and erase orchestration (screenrecord, paste chunking, wipe-boot).
//! Port of `main/services/devices/android-device-feature-actions.ts`.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;

use crate::android_device_actions::device_shell_quote;
use crate::device_actions::{
    DeviceActionCommand, DeviceCommandOptions, DeviceCommandResult, DeviceCommandRunner, DeviceErasePhase,
};
use crate::shared::DEVICE_ID_PATTERN;

pub const ANDROID_SCREENRECORD_LIMIT_S: u32 = 180;
pub const ANDROID_TEXT_CHUNK_BYTES: usize = 300;
pub const ANDROID_ERASE_TIMEOUT_MS: u64 = 6 * 60_000;
pub const ANDROID_ERASE_POLL_MS: u64 = 2_000;
const ADB_QUICK_TIMEOUT_MS: u64 = 10_000;
const ANDROID_ERASE_LOCK_RETRIES: usize = 30;

static RECORDING_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{8,64}$").unwrap_or_else(|_| unreachable!("static regex")));

static EMULATOR_LINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^emulator-(\d+)\s").unwrap_or_else(|_| unreachable!("static regex")));

static LOG_PREFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Z_]+\s*\|\s*").unwrap_or_else(|_| unreachable!("static regex")));

fn adb(serial: &str, args: &[&str]) -> DeviceActionCommand {
    let mut full = vec!["-s".to_string(), serial.to_string()];
    full.extend(args.iter().map(|s| (*s).to_string()));
    DeviceActionCommand::new("adb", full)
}

fn adb_shell(serial: &str, args: &[&str]) -> DeviceActionCommand {
    let mut full = vec!["-s".to_string(), serial.to_string(), "shell".to_string()];
    full.extend(args.iter().map(|a| device_shell_quote(a)));
    DeviceActionCommand::new("adb", full)
}

pub fn android_recording_remote_path(recording_id: &str) -> Result<String, String> {
    if !RECORDING_ID_RE.is_match(recording_id) {
        return Err("A valid recording id is required.".to_string());
    }
    Ok(format!("/sdcard/aiden-rec-{recording_id}.mp4"))
}

pub fn android_screenrecord_command(serial: &str, remote_path: &str, limit_seconds: u32) -> DeviceActionCommand {
    let seconds = limit_seconds.clamp(1, ANDROID_SCREENRECORD_LIMIT_S);
    let secs = seconds.to_string();
    adb_shell(serial, &["screenrecord", "--time-limit", &secs, remote_path])
}

pub fn android_stop_screenrecord_command(serial: &str, remote_path: &str) -> DeviceActionCommand {
    adb_shell(serial, &["pkill", "-INT", "-f", remote_path])
}

pub fn android_pull_command(serial: &str, remote_path: &str, local_path: &str) -> DeviceActionCommand {
    adb(serial, &["pull", remote_path, local_path])
}

pub fn android_remove_remote_file_command(serial: &str, remote_path: &str) -> DeviceActionCommand {
    adb_shell(serial, &["rm", "-f", remote_path])
}

/// Splits text into pieces of at most `max_bytes` of UTF-8, never inside a character.
pub fn chunk_device_text(text: &str, max_bytes: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut size = 0usize;
    for ch in text.chars() {
        let bytes = ch.len_utf8();
        if size + bytes > max_bytes && !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
            size = 0;
        }
        current.push(ch);
        size += bytes;
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

pub fn android_emulator_ports() -> Vec<u16> {
    (0..64).map(|i| 5554 + i * 2).collect()
}

pub fn free_emulator_port(adb_devices: &str, candidates: &[u16]) -> Option<u16> {
    let mut used = HashSet::new();
    for caps in EMULATOR_LINE_RE.captures_iter(adb_devices) {
        if let Ok(port) = caps[1].parse::<u16>() {
            used.insert(port);
        }
    }
    candidates
        .iter()
        .copied()
        .find(|&p| !used.contains(&p) && !used.contains(&p.saturating_sub(1)) && !used.contains(&p.saturating_add(1)))
}

pub fn android_wipe_boot_command(avd_name: &str, port: u16) -> Result<DeviceActionCommand, String> {
    if !DEVICE_ID_PATTERN.is_match(avd_name) {
        return Err("A valid Android Virtual Device is required.".to_string());
    }
    Ok(DeviceActionCommand::new(
        "emulator",
        vec![
            "-avd".to_string(),
            avd_name.to_string(),
            "-wipe-data".to_string(),
            "-no-snapshot-load".to_string(),
            "-no-window".to_string(),
            "-no-audio".to_string(),
            "-no-boot-anim".to_string(),
            "-port".to_string(),
            port.to_string(),
        ],
    ))
}

pub fn android_boot_completed_command(serial: &str) -> DeviceActionCommand {
    adb_shell(serial, &["getprop", "sys.boot_completed"])
}

pub fn android_kill_emulator_command(serial: &str) -> DeviceActionCommand {
    adb(serial, &["emu", "kill"])
}

fn last_output_line(result: &DeviceCommandResult) -> Option<String> {
    let combined = format!("{}\n{}", result.stderr, result.stdout);
    combined.lines().map(|l| LOG_PREFIX_RE.replace(l, "").trim().to_string()).rfind(|l| !l.is_empty())
}

pub trait AndroidEraseDeps {
    fn run(
        &mut self,
        command: &str,
        args: &[String],
        options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String>;
    fn start_wipe_boot(&mut self, command: &str, args: &[String], timeout_ms: u64) -> Result<(), String>;
    fn poll_wipe_boot(&mut self) -> Option<DeviceCommandResult>;
    fn finish_wipe_boot(&mut self) -> DeviceCommandResult;
    fn shutdown(&mut self) -> Result<(), String>;
    fn sleep(&mut self, ms: u64);
    fn now_ms(&self) -> u64;
}

/// Resets an AVD to its factory state.
pub fn erase_android_emulator<D: AndroidEraseDeps>(
    deps: &mut D,
    avd_name: &str,
    booted: bool,
    mut on_phase: impl FnMut(DeviceErasePhase),
) -> Result<(), String> {
    if !DEVICE_ID_PATTERN.is_match(avd_name) {
        return Err("A valid Android Virtual Device is required.".to_string());
    }
    if booted {
        on_phase(DeviceErasePhase::ShuttingDown);
        if let Err(detail) = deps.shutdown() {
            return if detail.is_empty() {
                Err("The emulator did not shut down, so it was not erased.".to_string())
            } else {
                Err(format!("The emulator did not shut down, so it was not erased: {detail}"))
            };
        }
    }
    on_phase(DeviceErasePhase::Erasing);
    let deadline = deps.now_ms().saturating_add(ANDROID_ERASE_TIMEOUT_MS);
    let ports = android_emulator_ports();

    for attempt in 0..=ANDROID_ERASE_LOCK_RETRIES {
        let listed = deps.run(
            "adb",
            &["devices".to_string()],
            &DeviceCommandOptions { timeout_ms: Some(ADB_QUICK_TIMEOUT_MS), ..DeviceCommandOptions::default() },
        )?;
        let port = free_emulator_port(if listed.code == 0 { &listed.stdout } else { "" }, &ports)
            .ok_or_else(|| "No emulator port is free, so the emulator was not erased.".to_string())?;
        let serial = format!("emulator-{port}");
        let boot = android_wipe_boot_command(avd_name, port)?;
        let remaining = deadline.saturating_sub(deps.now_ms()).max(1);
        deps.start_wipe_boot(&boot.command, &boot.args, remaining)?;

        let mut is_booted = false;
        let mut early_result: Option<DeviceCommandResult> = None;
        while deps.now_ms() < deadline {
            if let Some(ended) = deps.poll_wipe_boot() {
                early_result = Some(ended);
                break;
            }
            let check = android_boot_completed_command(&serial);
            let res = deps.run(
                &check.command,
                &check.args,
                &DeviceCommandOptions { timeout_ms: Some(ADB_QUICK_TIMEOUT_MS), ..DeviceCommandOptions::default() },
            )?;
            if res.code == 0 && res.stdout.trim() == "1" {
                is_booted = true;
                break;
            }
            deps.sleep(ANDROID_ERASE_POLL_MS);
        }

        if is_booted || early_result.is_none() {
            let kill = android_kill_emulator_command(&serial);
            drop(deps.run(
                &kill.command,
                &kill.args,
                &DeviceCommandOptions { timeout_ms: Some(ADB_QUICK_TIMEOUT_MS), ..DeviceCommandOptions::default() },
            ));
            drop(deps.finish_wipe_boot());
            if !is_booted {
                return Err("The emulator did not finish erasing in time.".to_string());
            }
            on_phase(DeviceErasePhase::Erased);
            return Ok(());
        }

        let Some(ended) = early_result else {
            continue;
        };
        let combined = format!("{}\n{}", ended.stderr, ended.stdout).to_ascii_lowercase();
        if combined.contains("multiple emulators with the same avd")
            && attempt < ANDROID_ERASE_LOCK_RETRIES
            && deps.now_ms() < deadline
        {
            deps.sleep(ANDROID_ERASE_POLL_MS);
            continue;
        }
        return match last_output_line(&ended) {
            Some(detail) => Err(format!("The emulator could not be erased: {detail}")),
            None => Err("The emulator could not be erased.".to_string()),
        };
    }

    Err("The emulator could not be erased.".to_string())
}

// Keep DeviceCommandRunner imported for callers using it with android feature commands.
#[allow(dead_code)]
fn _assert_runner_trait(_: &dyn DeviceCommandRunner) {}
