//! port-of: main/services/devices/android-device-features.test.ts

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use aiden_devices::android_device_feature_actions::{
    ANDROID_ERASE_TIMEOUT_MS, ANDROID_TEXT_CHUNK_BYTES, AndroidEraseDeps, android_boot_completed_command,
    android_emulator_ports, android_kill_emulator_command, android_pull_command, android_recording_remote_path,
    android_remove_remote_file_command, android_screenrecord_command, android_stop_screenrecord_command,
    android_wipe_boot_command, chunk_device_text, erase_android_emulator, free_emulator_port,
};
use aiden_devices::device_actions::{DeviceCommandOptions, DeviceCommandResult, DeviceCommandRunner, DeviceErasePhase};
use aiden_devices::device_features::{
    DeviceFeatureFileOps, DeviceFeatureHubClient, DeviceFeatureServicePort, DeviceFeatures, HostClipboard,
    ResolvedLocalTarget,
};
use aiden_devices::device_recording::{
    ChildExit, DeviceRecorder, DeviceRecorderDeps, DeviceRecordingRemote, RecorderChild, RecorderSignal,
};
use aiden_devices::shared::{
    DEVICE_CLIPBOARD_MAX_BYTES, DeviceConsent, DeviceFeatureTarget, DeviceHostInfo, DeviceHostKind, DeviceHostState,
    DeviceHostStatus, DeviceKind, DevicePlatform, DeviceRecordingStatus, DeviceSaveResult, DeviceServiceState,
    DeviceSummary, LocalTimestamp, ToolVersionSummary,
};

const SERIAL: &str = "emulator-5554";
const AVD: &str = "Pixel_9_API_35";

fn android_target() -> DeviceFeatureTarget {
    DeviceFeatureTarget {
        platform: DevicePlatform::Android,
        host_id: "local".to_string(),
        device_id: SERIAL.to_string(),
    }
}

fn ts_now() -> LocalTimestamp {
    LocalTimestamp { year: 2026, month: 10, day: 8, hour: 9, minute: 30, second: 0 }
}

/// ts: recording argv: screenrecord, a targeted stop, pull, and remove, all scoped to one serial and one file
#[test]
fn recording_argv_scoped_to_serial_and_file() {
    let remote = android_recording_remote_path("rec_12345678").unwrap();
    assert_eq!(remote, "/sdcard/aiden-rec-rec_12345678.mp4");
    assert!(android_recording_remote_path("../bad").is_err());

    let sr = android_screenrecord_command(SERIAL, &remote, 300);
    assert_eq!(sr.command, "adb");
    assert_eq!(sr.args, vec!["-s", SERIAL, "shell", "screenrecord", "--time-limit", "180", &remote]);

    let stop = android_stop_screenrecord_command(SERIAL, &remote);
    assert_eq!(stop.args, vec!["-s", SERIAL, "shell", "pkill", "-INT", "-f", &remote]);

    let pull = android_pull_command(SERIAL, &remote, "/tmp/out.mp4");
    assert_eq!(pull.args, vec!["-s", SERIAL, "pull", &remote, "/tmp/out.mp4"]);

    let rm = android_remove_remote_file_command(SERIAL, &remote);
    assert_eq!(rm.args, vec!["-s", SERIAL, "shell", "rm", "-f", &remote]);
}

/// ts: erase boots the AVD once with -wipe-data on a port no emulator uses
#[test]
fn erase_boots_avd_on_free_port() {
    let ports = android_emulator_ports();
    assert_eq!(free_emulator_port("List of devices attached\nemulator-5554\tdevice\n", &ports), Some(5556));
    assert_eq!(free_emulator_port("", &[5554]), Some(5554));
    assert_eq!(free_emulator_port("emulator-5554\tdevice\n", &[5554]), None);

    let cmd = android_wipe_boot_command(AVD, 5556).unwrap();
    assert_eq!(cmd.command, "emulator");
    assert_eq!(
        cmd.args,
        vec![
            "-avd",
            AVD,
            "-wipe-data",
            "-no-snapshot-load",
            "-no-window",
            "-no-audio",
            "-no-boot-anim",
            "-port",
            "5556"
        ]
    );
    assert!(android_wipe_boot_command("-evil", 5556).is_err());
    assert_eq!(
        android_boot_completed_command("emulator-5556").args,
        vec!["-s", "emulator-5556", "shell", "getprop", "sys.boot_completed"]
    );
    assert_eq!(android_kill_emulator_command("emulator-5556").args, vec!["-s", "emulator-5556", "emu", "kill"]);
}

/// ts: paste text is split into serve-emu-sized pieces without breaking a character
#[test]
fn paste_text_split_without_breaking_utf8() {
    let emoji = "😀".repeat(100); // 400 bytes
    let chunks = chunk_device_text(&emoji, ANDROID_TEXT_CHUNK_BYTES);
    assert!(chunks.len() >= 2);
    assert!(chunks.iter().all(|c| c.len() <= ANDROID_TEXT_CHUNK_BYTES));
    assert_eq!(chunks.concat(), emoji);
}

struct FakeEraseDeps {
    now: u64,
    shutdown_err: Option<String>,
    shutdown_called: bool,
    boot_polls_before_ready: usize,
    boot_polls: usize,
    in_use_failures: usize,
    fatal_wipe_err: Option<String>,
    wipe_result: Option<DeviceCommandResult>,
    killed_serial: Option<String>,
    wipe_ports: Vec<String>,
}

impl FakeEraseDeps {
    fn new() -> Self {
        Self {
            now: 0,
            shutdown_err: None,
            shutdown_called: false,
            boot_polls_before_ready: 1,
            boot_polls: 0,
            in_use_failures: 0,
            fatal_wipe_err: None,
            wipe_result: None,
            killed_serial: None,
            wipe_ports: Vec::new(),
        }
    }
}

impl AndroidEraseDeps for FakeEraseDeps {
    fn run(
        &mut self,
        _command: &str,
        args: &[String],
        _options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        if args == ["devices"] {
            return Ok(DeviceCommandResult {
                stdout: "List of devices attached\n".to_string(),
                ..DeviceCommandResult::default()
            });
        }
        if args.iter().any(|a| a == "sys.boot_completed") {
            self.boot_polls += 1;
            let out = if self.boot_polls >= self.boot_polls_before_ready { "1\n" } else { "" };
            return Ok(DeviceCommandResult { stdout: out.to_string(), ..DeviceCommandResult::default() });
        }
        if args.iter().any(|a| a == "kill") {
            self.killed_serial = args.get(1).cloned();
            return Ok(DeviceCommandResult::default());
        }
        Ok(DeviceCommandResult::default())
    }
    fn start_wipe_boot(&mut self, _command: &str, args: &[String], _timeout_ms: u64) -> Result<(), String> {
        if let Some(idx) = args.iter().position(|a| a == "-port") {
            self.wipe_ports.push(args[idx + 1].clone());
        }
        if self.in_use_failures > 0 {
            self.in_use_failures -= 1;
            self.wipe_result = Some(DeviceCommandResult {
                code: 1,
                stderr: "ERROR | Running multiple emulators with the same AVD".to_string(),
                stdout: String::new(),
            });
        } else if let Some(ref err) = self.fatal_wipe_err {
            self.wipe_result = Some(DeviceCommandResult { code: 1, stderr: err.clone(), stdout: String::new() });
        } else {
            self.wipe_result = None;
        }
        Ok(())
    }
    fn poll_wipe_boot(&mut self) -> Option<DeviceCommandResult> {
        self.wipe_result.take()
    }
    fn finish_wipe_boot(&mut self) -> DeviceCommandResult {
        DeviceCommandResult::default()
    }
    fn shutdown(&mut self) -> Result<(), String> {
        self.shutdown_called = true;
        if let Some(ref e) = self.shutdown_err { Err(e.clone()) } else { Ok(()) }
    }
    fn sleep(&mut self, ms: u64) {
        self.now += ms;
    }
    fn now_ms(&self) -> u64 {
        self.now
    }
}

/// ts: erasing a running emulator shuts it down through the hub, wipe-boots it, and stops it once booted
#[test]
fn erasing_running_emulator_shuts_down_wipes_and_stops() {
    let mut deps = FakeEraseDeps::new();
    let mut phases = Vec::new();
    erase_android_emulator(&mut deps, AVD, true, |p| phases.push(p)).unwrap();
    assert!(deps.shutdown_called);
    assert_eq!(deps.wipe_ports, vec!["5554"]);
    assert_eq!(deps.killed_serial.as_deref(), Some("emulator-5554"));
    assert_eq!(phases, vec![DeviceErasePhase::ShuttingDown, DeviceErasePhase::Erasing, DeviceErasePhase::Erased]);
}

/// ts: a stopped AVD is wiped without a shutdown, and a failed shutdown never wipes
#[test]
fn stopped_avd_skips_shutdown_and_failed_shutdown_never_wipes() {
    let mut deps = FakeEraseDeps::new();
    erase_android_emulator(&mut deps, AVD, false, |_| {}).unwrap();
    assert!(!deps.shutdown_called);
    assert_eq!(deps.wipe_ports.len(), 1);

    let mut failing = FakeEraseDeps::new();
    failing.shutdown_err = Some("hub busy".to_string());
    let err = erase_android_emulator(&mut failing, AVD, true, |_| {}).unwrap_err();
    assert!(err.contains("did not shut down, so it was not erased: hub busy"));
    assert!(failing.wipe_ports.is_empty());
}

/// ts: a wipe boot waits while the old emulator still holds the AVD, and reports any other failure
#[test]
fn wipe_boot_retries_avd_lock_and_reports_other_failure() {
    let mut deps = FakeEraseDeps::new();
    deps.in_use_failures = 2;
    erase_android_emulator(&mut deps, AVD, false, |_| {}).unwrap();
    assert_eq!(deps.wipe_ports.len(), 3);

    let mut broken = FakeEraseDeps::new();
    broken.fatal_wipe_err = Some("ERROR | Unknown AVD name".to_string());
    let err = erase_android_emulator(&mut broken, AVD, false, |_| {}).unwrap_err();
    assert!(err.contains("could not be erased: Unknown AVD name"));
}

/// ts: a wipe boot that never finishes is stopped at the deadline
#[test]
fn wipe_boot_never_finishing_stops_at_deadline() {
    let mut deps = FakeEraseDeps::new();
    deps.boot_polls_before_ready = usize::MAX;
    let err = erase_android_emulator(&mut deps, AVD, false, |_| {}).unwrap_err();
    assert!(err.contains("did not finish erasing in time"));
    assert!(deps.now >= ANDROID_ERASE_TIMEOUT_MS);
    assert_eq!(deps.killed_serial.as_deref(), Some("emulator-5554"));
}

// ── Feature-level Android harness ─────────────────────────────────────────

struct AChildState {
    exit: Option<ChildExit>,
    signals: Vec<RecorderSignal>,
    hang: bool,
}
#[derive(Clone)]
struct AChildHandle(Rc<RefCell<AChildState>>);
struct AChild(AChildHandle);
impl RecorderChild for AChild {
    fn exit_status(&self) -> Option<ChildExit> {
        self.0.0.borrow().exit
    }
    fn kill(&mut self, signal: RecorderSignal) {
        let mut st = self.0.0.borrow_mut();
        st.signals.push(signal);
        if signal == RecorderSignal::SigInt && st.hang {
            return;
        }
        st.exit = Some(ChildExit { code: Some(0), signal: None });
    }
}

struct ARecDeps {
    next_id: usize,
    hang: bool,
    files: Rc<RefCell<HashMap<PathBuf, Vec<u8>>>>,
    children: Vec<AChildHandle>,
}
impl DeviceRecorderDeps for ARecDeps {
    fn spawn(
        &mut self,
        _command: &str,
        _args: &[String],
        _env: Option<&HashMap<String, String>>,
    ) -> Result<Box<dyn RecorderChild>, String> {
        let h = AChildHandle(Rc::new(RefCell::new(AChildState { exit: None, signals: Vec::new(), hang: self.hang })));
        self.children.push(h.clone());
        Ok(Box::new(AChild(h)))
    }
    fn temp_dir(&mut self) -> Result<PathBuf, String> {
        Ok(PathBuf::from("/private/recordings"))
    }
    fn file_size(&self, file: &Path) -> Option<u64> {
        self.files.borrow().get(file).map(|v| v.len() as u64)
    }
    fn remove_file(&mut self, file: &Path) {
        self.files.borrow_mut().remove(file);
    }
    fn new_id(&mut self) -> String {
        self.next_id += 1;
        format!("recording-{:04}", self.next_id)
    }
    fn now_ms(&self) -> i64 {
        1_791_460_800_000
    }
}

struct DummyRunner {
    calls: usize,
}
impl DeviceCommandRunner for DummyRunner {
    fn run(
        &mut self,
        _command: &str,
        _args: &[String],
        _options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        self.calls += 1;
        Ok(DeviceCommandResult::default())
    }
}

struct AService {
    state: DeviceServiceState,
    runner: DummyRunner,
    refreshes: usize,
}
impl AService {
    fn new(booted: bool) -> Self {
        let device = DeviceSummary {
            host_id: "local".to_string(),
            id: if booted { SERIAL.to_string() } else { AVD.to_string() },
            name: AVD.to_string(),
            platform: DevicePlatform::Android,
            version: "Android 15.0".to_string(),
            booted,
            kind: DeviceKind::Other,
        };
        let mut host_statuses = BTreeMap::new();
        host_statuses.insert("local".to_string(), DeviceHostState { status: DeviceHostStatus::Ready, detail: None });
        Self {
            state: DeviceServiceState {
                host_status: DeviceHostStatus::Ready,
                host_statuses,
                hosts: vec![DeviceHostInfo {
                    id: "local".to_string(),
                    kind: DeviceHostKind::Local,
                    name: "This Mac".to_string(),
                    status: DeviceHostStatus::Ready,
                    detail: None,
                    tools: None,
                    tool_inspection_error: None,
                    platforms: None,
                }],
                consent: DeviceConsent {
                    streaming: true,
                    agent_access: false,
                    peer_sharing: false,
                    mobile_sharing: false,
                },
                devices: vec![device],
                sessions: vec![],
                tool_versions: ToolVersionSummary { hub: "0.12.0".to_string(), agent: "0.21.12".to_string() },
                unavailable_reason: None,
                ssh_hosts: None,
            },
            runner: DummyRunner { calls: 0 },
            refreshes: 0,
        }
    }
}
impl DeviceFeatureServicePort for AService {
    fn local_target(&mut self, host_id: &str, device_id: &str, booted: bool) -> Result<ResolvedLocalTarget, String> {
        if host_id != "local" {
            return Err("This works only with simulators on this Mac.".to_string());
        }
        let found = self
            .state
            .devices
            .iter()
            .find(|d| d.id == device_id)
            .cloned()
            .ok_or_else(|| "That device is no longer available.".to_string())?;
        if booted && !found.booted {
            return Err("Open the emulator first.".to_string());
        }
        Ok(ResolvedLocalTarget { device: found, hub_origin: "http://127.0.0.1:1".to_string(), env: None })
    }
    fn refresh_local(&mut self) -> Result<(), String> {
        self.refreshes += 1;
        Ok(())
    }
    fn state(&self) -> DeviceServiceState {
        self.state.clone()
    }
    fn screenshot(&mut self, _host_id: &str, _device_id: &str) -> Result<Vec<u8>, String> {
        Ok(vec![0x89, 0x50, 0x4e, 0x47])
    }
    fn shutdown_local(&mut self, _host_id: &str, _device_id: &str) -> Result<(), String> {
        Ok(())
    }
    fn runner(&mut self) -> &mut dyn DeviceCommandRunner {
        &mut self.runner
    }
}

struct AClip {
    text: String,
    written: Vec<String>,
}
impl HostClipboard for AClip {
    fn read_text(&self) -> String {
        self.text.clone()
    }
    fn available_formats(&self) -> Vec<String> {
        vec!["text/plain".to_string()]
    }
    fn write_text(&mut self, text: &str) {
        self.written.push(text.to_string());
    }
}

struct AFiles(Rc<RefCell<HashMap<PathBuf, Vec<u8>>>>);
impl DeviceFeatureFileOps for AFiles {
    fn move_file(&mut self, from: &Path, to: &Path) -> Result<(), String> {
        let mut m = self.0.borrow_mut();
        let b = m.remove(from).ok_or_else(|| "missing".to_string())?;
        m.insert(to.to_path_buf(), b);
        Ok(())
    }
    fn remove_file(&mut self, file: &Path) -> Result<(), String> {
        self.0.borrow_mut().remove(file);
        Ok(())
    }
    fn write_file(&mut self, file: &Path, bytes: &[u8]) -> Result<(), String> {
        self.0.borrow_mut().insert(file.to_path_buf(), bytes.to_vec());
        Ok(())
    }
}

struct AHub {
    texts: Vec<String>,
}
impl DeviceFeatureHubClient for AHub {
    fn post_text(&mut self, _hub_origin: &str, _serial: &str, text: &str) -> Result<(), String> {
        self.texts.push(text.to_string());
        Ok(())
    }
}

struct ARemote {
    steps: Rc<RefCell<Vec<String>>>,
    stop_ok: bool,
    collect_ok: bool,
    files: Rc<RefCell<HashMap<PathBuf, Vec<u8>>>>,
}
impl DeviceRecordingRemote for ARemote {
    fn stop(&mut self) -> Result<(), String> {
        self.steps.borrow_mut().push("stop".to_string());
        if self.stop_ok { Ok(()) } else { Err("offline".to_string()) }
    }
    fn collect(&mut self, local_file: &Path) -> Result<(), String> {
        self.steps.borrow_mut().push("collect".to_string());
        if self.collect_ok {
            self.files.borrow_mut().insert(local_file.to_path_buf(), b"mp4".to_vec());
            Ok(())
        } else {
            Err("pull failed".to_string())
        }
    }
    fn cleanup(&mut self) -> Result<(), String> {
        self.steps.borrow_mut().push("cleanup".to_string());
        Ok(())
    }
}

type AHarness = DeviceFeatures<AService, ARecDeps, AClip, AFiles, AHub>;

fn android_harness(text: &str, hang: bool) -> (AHarness, Rc<RefCell<HashMap<PathBuf, Vec<u8>>>>) {
    let files = Rc::new(RefCell::new(HashMap::new()));
    let features = DeviceFeatures::new(
        AService::new(true),
        DeviceRecorder::new(ARecDeps { next_id: 0, hang, files: Rc::clone(&files), children: Vec::new() }),
        AClip { text: text.to_string(), written: Vec::new() },
        AFiles(Rc::clone(&files)),
        AHub { texts: Vec::new() },
    );
    (features, files)
}

/// ts: an emulator recording stops on the device, is pulled into the temp file, and its device copy is deleted
#[test]
fn emulator_recording_stops_pulls_and_cleans_up() {
    let (mut f, files) = android_harness("", false);
    let steps = Rc::new(RefCell::new(Vec::new()));
    let s = Rc::clone(&steps);
    let fl = Rc::clone(&files);
    let rec = f
        .start_recording(
            "chat-1",
            &android_target(),
            Some(Box::new(move |_, _| Box::new(ARemote { steps: s, stop_ok: true, collect_ok: true, files: fl }))),
        )
        .unwrap();
    f.stop_recording(&rec.id).unwrap();
    f.recorder.deps.children[0].0.borrow_mut().exit = Some(ChildExit { code: Some(0), signal: None });
    f.recorder.tick();
    assert_eq!(f.recorder.get(&rec.id).unwrap().status, DeviceRecordingStatus::Ready);
    assert_eq!(*steps.borrow(), vec!["stop", "collect", "cleanup"]);
}

/// ts: an emulator recording that reaches screenrecord's own limit is still pulled and cleaned up
#[test]
fn emulator_recording_hitting_limit_is_pulled_and_cleaned() {
    let (mut f, files) = android_harness("", false);
    let steps = Rc::new(RefCell::new(Vec::new()));
    let s = Rc::clone(&steps);
    let fl = Rc::clone(&files);
    let rec = f
        .start_recording(
            "chat-1",
            &android_target(),
            Some(Box::new(move |_, _| Box::new(ARemote { steps: s, stop_ok: true, collect_ok: true, files: fl }))),
        )
        .unwrap();
    f.recorder.deps.children[0].0.borrow_mut().exit = Some(ChildExit { code: Some(0), signal: None });
    f.recorder.tick();
    assert_eq!(f.recorder.get(&rec.id).unwrap().status, DeviceRecordingStatus::Ready);
    assert_eq!(*steps.borrow(), vec!["collect", "cleanup"]);
}

/// ts: an emulator recording fails cleanly when its file cannot be pulled or its recorder ignores the stop
#[test]
fn emulator_recording_fails_cleanly_on_pull_error() {
    let (mut f, files) = android_harness("", false);
    let steps = Rc::new(RefCell::new(Vec::new()));
    let s = Rc::clone(&steps);
    let fl = Rc::clone(&files);
    let rec = f
        .start_recording(
            "chat-1",
            &android_target(),
            Some(Box::new(move |_, _| Box::new(ARemote { steps: s, stop_ok: true, collect_ok: false, files: fl }))),
        )
        .unwrap();
    f.stop_recording(&rec.id).unwrap();
    f.recorder.deps.children[0].0.borrow_mut().exit = Some(ChildExit { code: Some(0), signal: None });
    f.recorder.tick();
    assert_eq!(f.recorder.get(&rec.id).unwrap().status, DeviceRecordingStatus::Failed);
    assert!(steps.borrow().contains(&"cleanup".to_string()));
}

/// ts: an emulator recording whose on-device stop fails is not pulled or offered as finished
#[test]
fn emulator_recording_unconfirmed_stop_not_pulled() {
    let (mut f, files) = android_harness("", false);
    let steps = Rc::new(RefCell::new(Vec::new()));
    let s = Rc::clone(&steps);
    let fl = Rc::clone(&files);
    let rec = f
        .start_recording(
            "chat-1",
            &android_target(),
            Some(Box::new(move |_, _| Box::new(ARemote { steps: s, stop_ok: false, collect_ok: true, files: fl }))),
        )
        .unwrap();
    let stopped = f.stop_recording(&rec.id).unwrap();
    assert_eq!(stopped.status, DeviceRecordingStatus::Failed);
    assert!(!steps.borrow().contains(&"collect".to_string()));
    assert!(steps.borrow().contains(&"cleanup".to_string()));
}

/// ts: a deleted chat, a shut-down emulator, and app quit each stop and delete emulator recordings
#[test]
fn deleted_chat_shutdown_and_quit_end_emulator_recordings() {
    let (mut f, files) = android_harness("", false);
    f.start_recording("chat-1", &android_target(), None).unwrap();
    f.discard_for_chat("chat-1");
    assert!(f.recorder.list().is_empty());

    f.start_recording("chat-2", &android_target(), None).unwrap();
    let mut off = f.service.state();
    off.devices[0].booted = false;
    f.on_service_state_changed(&off);
    assert!(f.recorder.list().is_empty());

    f.start_recording("chat-3", &android_target(), None).unwrap();
    f.stop_all(false);
    assert!(f.recorder.list().is_empty());
    assert!(files.borrow().is_empty());
}

/// ts: paste types the host clipboard into the emulator through serve-emu, in pieces, capped at 64 KB
#[test]
fn paste_types_in_pieces_capped_at_64kb() {
    let big_valid = "a".repeat(650);
    let (mut f, _) = android_harness(&big_valid, false);
    assert_eq!(f.paste_from_host(&android_target()).unwrap(), 650);
    assert_eq!(f.hub_client.texts.len(), 3);
    assert_eq!(f.hub_client.texts.concat(), big_valid);

    let (mut too_big, _) = android_harness(&"x".repeat(DEVICE_CLIPBOARD_MAX_BYTES + 1), false);
    assert!(too_big.paste_from_host(&android_target()).unwrap_err().contains("64 KB"));
    assert!(too_big.hub_client.texts.is_empty());
}

/// ts: copying from an emulator is refused with the reason, and nothing reaches the host clipboard
#[test]
fn copying_from_emulator_refused_with_reason() {
    let (mut f, _) = android_harness("", false);
    assert!(f.copy_to_host(&android_target()).unwrap_err().contains("adb"));
    assert!(f.clipboard.written.is_empty());
}

/// ts: a target naming the wrong platform is refused before anything runs
#[test]
fn wrong_platform_refused() {
    let (mut f, _) = android_harness("hi", false);
    let wrong = DeviceFeatureTarget {
        platform: DevicePlatform::Ios,
        host_id: "local".to_string(),
        device_id: SERIAL.to_string(),
    };
    assert!(f.paste_from_host(&wrong).unwrap_err().contains("no longer available"));
    assert!(f.hub_client.texts.is_empty());
}

/// ts: an erase mislabelled as iOS never runs simctl on an emulator and leaves its recording alone
#[test]
fn erase_mislabelled_ios_never_runs_simctl() {
    let (mut f, _) = android_harness("", false);
    let rec = f.start_recording("chat-1", &android_target(), None).unwrap();
    let wrong = DeviceFeatureTarget {
        platform: DevicePlatform::Ios,
        host_id: "local".to_string(),
        device_id: SERIAL.to_string(),
    };
    assert!(f.erase_ios(&wrong, |_| {}).unwrap_err().contains("no longer available"));
    assert_eq!(f.service.runner.calls, 0);
    assert_eq!(f.recorder.get(&rec.id).unwrap().status, DeviceRecordingStatus::Recording);
}

/// ts: erasing an emulator ends its recordings, shuts it down through the hub, and returns its AVD id
#[test]
fn erasing_emulator_ends_recordings_and_returns_avd() {
    let (mut f, _) = android_harness("", false);
    let rec = f.start_recording("chat-1", &android_target(), None).unwrap();
    let mut deps = FakeEraseDeps::new();
    let (was_booted, avd_id) = f.erase_android(&android_target(), &mut deps, |_| {}).unwrap();
    assert!(was_booted);
    assert_eq!(avd_id, AVD);
    assert!(f.recorder.get(&rec.id).is_none());
    assert!(deps.shutdown_called);
    assert_eq!(f.service.refreshes, 1);
}

/// ts: a second erase of the same emulator is refused while the first runs
#[test]
fn concurrent_erase_same_emulator_refused() {
    let (mut f, _) = android_harness("", false);
    f.mark_erasing_avd(AVD);
    let mut deps = FakeEraseDeps::new();
    assert!(f.erase_android(&android_target(), &mut deps, |_| {}).unwrap_err().contains("already being erased"));
    f.unmark_erasing_avd(AVD);
}

/// ts: Save screenshot writes an emulator's PNG under its AVD name
#[test]
fn save_screenshot_writes_emulator_png_under_avd_name() {
    let (mut f, files) = android_harness("", false);
    let mut offered = String::new();
    let res = f
        .save_screenshot("local", SERIAL, ts_now(), |name| {
            offered = name.to_string();
            Ok(Some(PathBuf::from("/Users/me/Downloads/emu.png")))
        })
        .unwrap();
    assert_eq!(offered, "Pixel_9_API_35-2026-10-08-093000.png");
    assert_eq!(res, DeviceSaveResult::Saved { path: "/Users/me/Downloads/emu.png".to_string() });
    assert_eq!(files.borrow().get(Path::new("/Users/me/Downloads/emu.png")).unwrap(), &vec![0x89, 0x50, 0x4e, 0x47]);
}
