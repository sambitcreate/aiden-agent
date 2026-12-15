//! port-of: main/services/devices/device-feature-actions.test.ts

use std::collections::HashMap;

use aiden_devices::device_actions::{
    DeviceCommandOptions, DeviceCommandResult, DeviceCommandRunner, DeviceErasePhase, device_clipboard_read_command,
    device_clipboard_write_command, device_erase_commands, device_record_video_command, erase_device,
    read_device_clipboard, write_device_clipboard,
};
use aiden_devices::shared::{DEVICE_CLIPBOARD_MAX_BYTES, DevicePlatform};
use serde_json::json;

const UDID: &str = "5C1E4B7A-0000-4000-8000-000000000001";

struct FakeRun {
    results: HashMap<String, DeviceCommandResult>,
    calls: Vec<(String, Vec<String>, DeviceCommandOptions)>,
}

impl FakeRun {
    fn new(results: Vec<(&str, DeviceCommandResult)>) -> Self {
        Self { results: results.into_iter().map(|(k, v)| (k.to_string(), v)).collect(), calls: Vec::new() }
    }

    fn verbs(&self) -> Vec<&str> {
        self.calls.iter().filter_map(|(_, args, _)| args.get(1).map(String::as_str)).collect()
    }
}

impl DeviceCommandRunner for FakeRun {
    fn run(
        &mut self,
        command: &str,
        args: &[String],
        options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        self.calls.push((command.to_string(), args.to_vec(), options.clone()));
        let verb = args.get(1).map(String::as_str).unwrap_or("");
        Ok(self.results.get(verb).cloned().unwrap_or_default())
    }
}

/// ts: every feature command is a single xcrun simctl argv with the UDID in place
#[test]
fn every_feature_command_is_single_simctl_argv() {
    let erase = device_erase_commands(DevicePlatform::Ios, UDID).unwrap();
    assert_eq!(erase.shutdown.command, "xcrun");
    assert_eq!(erase.shutdown.args, vec!["simctl", "shutdown", UDID]);
    assert_eq!(erase.erase.command, "xcrun");
    assert_eq!(erase.erase.args, vec!["simctl", "erase", UDID]);

    let pbcopy = device_clipboard_write_command(DevicePlatform::Ios, UDID, "$(rm -rf ~) 'x'").unwrap();
    assert_eq!(pbcopy.command, "xcrun");
    assert_eq!(pbcopy.args, vec!["simctl", "pbcopy", UDID]);
    assert_eq!(pbcopy.options.stdin.as_deref(), Some("$(rm -rf ~) 'x'"));

    let pbpaste = device_clipboard_read_command(DevicePlatform::Ios, UDID).unwrap();
    assert_eq!(pbpaste.command, "xcrun");
    assert_eq!(pbpaste.args, vec!["simctl", "pbpaste", UDID]);

    let rec = device_record_video_command(DevicePlatform::Ios, UDID, "/tmp/r/abc.mp4").unwrap();
    assert_eq!(rec.command, "xcrun");
    assert_eq!(rec.args, vec!["simctl", "io", UDID, "recordVideo", "--codec=h264", "--force", "/tmp/r/abc.mp4"]);
}

/// ts: a platform without an implementation is refused before anything runs
#[test]
fn unsupported_platform_refused_before_running() {
    assert!(
        device_erase_commands(DevicePlatform::Android, UDID)
            .unwrap_err()
            .to_string()
            .contains("not available for this device")
    );
    assert!(
        device_record_video_command(DevicePlatform::Android, UDID, "/tmp/x.mp4")
            .unwrap_err()
            .to_string()
            .contains("not available")
    );
    let mut runner = FakeRun::new(vec![]);
    assert!(
        erase_device(&mut runner, DevicePlatform::Android, UDID, true, |_| {}).unwrap_err().contains("not available")
    );
    assert!(
        write_device_clipboard(&mut runner, DevicePlatform::Android, UDID, &json!("hi"))
            .unwrap_err()
            .contains("not available")
    );
    assert!(runner.calls.is_empty());
}

/// ts: erasing a booted simulator shuts it down first, then erases, reporting each phase
#[test]
fn erasing_booted_simulator_shuts_down_then_erases() {
    let mut runner = FakeRun::new(vec![]);
    let mut phases = Vec::new();
    let was_booted = erase_device(&mut runner, DevicePlatform::Ios, UDID, true, |p| phases.push(p)).unwrap();
    assert!(was_booted);
    assert_eq!(runner.verbs(), vec!["shutdown", "erase"]);
    assert_eq!(phases, vec![DeviceErasePhase::ShuttingDown, DeviceErasePhase::Erasing, DeviceErasePhase::Erased]);
}

/// ts: erasing a simulator that is already off skips the shutdown
#[test]
fn erasing_off_simulator_skips_shutdown() {
    let mut runner = FakeRun::new(vec![]);
    let mut phases = Vec::new();
    erase_device(&mut runner, DevicePlatform::Ios, UDID, false, |p| phases.push(p)).unwrap();
    assert_eq!(runner.verbs(), vec!["erase"]);
    assert_eq!(phases, vec![DeviceErasePhase::Erasing, DeviceErasePhase::Erased]);
}

/// ts: a shutdown that lost a race to another shutdown still erases
#[test]
fn shutdown_race_still_erases() {
    let mut runner = FakeRun::new(vec![(
        "shutdown",
        DeviceCommandResult {
            code: 149,
            stderr: "Unable to shutdown device in current state: Shutdown".to_string(),
            stdout: String::new(),
        },
    )]);
    erase_device(&mut runner, DevicePlatform::Ios, UDID, true, |_| {}).unwrap();
    assert_eq!(runner.verbs(), vec!["shutdown", "erase"]);
}

/// ts: a failed shutdown never erases, and a failed erase reports simctl's reason
#[test]
fn failed_shutdown_never_erases_and_failed_erase_reports_reason() {
    let mut stuck = FakeRun::new(vec![(
        "shutdown",
        DeviceCommandResult { code: 1, stderr: "boom\nDevice is busy".to_string(), stdout: String::new() },
    )]);
    let mut phases = Vec::new();
    let err = erase_device(&mut stuck, DevicePlatform::Ios, UDID, true, |p| phases.push(p)).unwrap_err();
    assert!(err.contains("did not shut down, so it was not erased: Device is busy"));
    assert_eq!(stuck.verbs(), vec!["shutdown"]);
    assert_eq!(phases, vec![DeviceErasePhase::ShuttingDown]);

    let mut failing = FakeRun::new(vec![(
        "erase",
        DeviceCommandResult { code: 1, stderr: "Invalid device state".to_string(), stdout: String::new() },
    )]);
    let err2 = erase_device(&mut failing, DevicePlatform::Ios, UDID, false, |_| {}).unwrap_err();
    assert!(err2.contains("could not be erased: Invalid device state"));
}

/// ts: paste refuses empty, non-text, and oversized text before running simctl
#[test]
fn paste_refuses_empty_nontext_and_oversized() {
    let mut runner = FakeRun::new(vec![]);
    assert!(
        write_device_clipboard(&mut runner, DevicePlatform::Ios, UDID, &json!("")).unwrap_err().contains("no text")
    );
    assert!(
        write_device_clipboard(&mut runner, DevicePlatform::Ios, UDID, &json!({ "image": true }))
            .unwrap_err()
            .contains("Only text")
    );
    assert!(
        write_device_clipboard(
            &mut runner,
            DevicePlatform::Ios,
            UDID,
            &json!("x".repeat(DEVICE_CLIPBOARD_MAX_BYTES + 1))
        )
        .unwrap_err()
        .contains("64 KB")
    );
    assert!(runner.calls.is_empty());

    assert_eq!(write_device_clipboard(&mut runner, DevicePlatform::Ios, UDID, &json!("héllo")).unwrap(), 6);
    assert_eq!(runner.calls[0].2.stdin.as_deref(), Some("héllo"));
}

/// ts: copy returns the simulator's text and refuses an empty or oversized pasteboard
#[test]
fn copy_returns_text_and_refuses_empty_or_oversized() {
    let mut ok_run = FakeRun::new(vec![(
        "pbpaste",
        DeviceCommandResult { stdout: "hello\n".to_string(), ..DeviceCommandResult::default() },
    )]);
    assert_eq!(read_device_clipboard(&mut ok_run, DevicePlatform::Ios, UDID).unwrap(), ("hello\n".to_string(), 6));

    let mut empty_run = FakeRun::new(vec![]);
    assert!(read_device_clipboard(&mut empty_run, DevicePlatform::Ios, UDID).unwrap_err().contains("has no text"));

    let mut big_run = FakeRun::new(vec![(
        "pbpaste",
        DeviceCommandResult { stdout: "y".repeat(DEVICE_CLIPBOARD_MAX_BYTES + 1), ..DeviceCommandResult::default() },
    )]);
    assert!(read_device_clipboard(&mut big_run, DevicePlatform::Ios, UDID).unwrap_err().contains("larger than 64 KB"));

    let mut err_run = FakeRun::new(vec![(
        "pbpaste",
        DeviceCommandResult { code: 1, stderr: "No such device".to_string(), stdout: String::new() },
    )]);
    assert!(
        read_device_clipboard(&mut err_run, DevicePlatform::Ios, UDID)
            .unwrap_err()
            .contains("could not be read: No such device")
    );
}
