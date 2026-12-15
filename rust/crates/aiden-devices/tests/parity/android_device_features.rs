//! port-of: main/services/devices/android-device-features.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_devices::android_device_feature_actions::{
    ANDROID_ERASE_TIMEOUT_MS, ANDROID_TEXT_CHUNK_BYTES, AndroidEraseDeps, android_pull_command,
    android_recording_remote_path, android_remove_remote_file_command, android_screenrecord_command,
    android_stop_screenrecord_command, android_wipe_boot_command, chunk_device_text, erase_android_emulator,
    free_emulator_port,
};
use aiden_devices::device_actions::{DeviceCommandOptions, DeviceCommandResult, DeviceCommandRunner, DeviceErasePhase};
use aiden_devices::device_features::{
    DeviceFeatureFileOps, DeviceFeatureHubClient, DeviceFeatureServicePort, DeviceFeatures, FeatureCommandRunner,
    HostClipboard, ResolvedLocalTarget,
};
use aiden_devices::device_recording::{ChildExit, DeviceRecorder, DeviceRecorderDeps, RecorderChild, RecorderSignal};
use aiden_devices::shared::{
    DEVICE_CLIPBOARD_MAX_BYTES, DeviceConsent, DeviceFeatureTarget, DeviceHostInfo, DeviceHostKind, DeviceHostState,
    DeviceHostStatus, DeviceKind, DevicePlatform, DeviceRecordingStatus, DeviceSaveResult, DeviceServiceState,
    DeviceSummary, LocalTimestamp, ToolVersionSummary,
};

const SERIAL: &str = "emulator-5554";
const AVD: &str = "Pixel_9_API_36";
const REC_ID: &str = "rec_ABCDEFGH12";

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

fn phase_name(phase: DeviceErasePhase) -> &'static str {
    match phase {
        DeviceErasePhase::ShuttingDown => "shutting-down",
        DeviceErasePhase::Erasing => "erasing",
        DeviceErasePhase::Erased => "erased",
    }
}

/// ts: recording argv: screenrecord, a targeted stop, pull, and remove, all scoped to one serial and one file
#[test]
fn recording_argv_scoped_to_serial_and_file() {
    let remote = android_recording_remote_path(REC_ID).unwrap();
    assert_eq!(remote, format!("/sdcard/aiden-rec-{REC_ID}.mp4"));
    assert!(android_recording_remote_path("x; rm -rf /sdcard").is_err());

    let record = android_screenrecord_command(SERIAL, &remote, 180);
    assert_eq!(record.command, "adb");
    assert_eq!(record.args[..3].to_vec(), vec!["-s", SERIAL, "shell"]);
    let shell_words = |args: &[String]| args[args.iter().position(|a| a == "shell").unwrap() + 1..].to_vec();
    assert_eq!(shell_words(&record.args), vec!["screenrecord", "--time-limit", "180", remote.as_str()]);
    // Older images refuse anything past 180 s, so a longer request is clamped.
    let clamped = android_screenrecord_command(SERIAL, &remote, 600);
    assert_eq!(shell_words(&clamped.args)[1..3].to_vec(), vec!["--time-limit", "180"]);

    // The stop signals only the recorder writing this file, and the device shell reads the pattern as one word.
    assert_eq!(
        shell_words(&android_stop_screenrecord_command(SERIAL, &remote).args),
        vec!["pkill", "-INT", "-f", remote.as_str()]
    );
    assert_eq!(
        shell_words(&android_remove_remote_file_command(SERIAL, &remote).args),
        vec!["rm", "-f", remote.as_str()]
    );

    // `adb pull` never reaches a device shell, so a local path with spaces stays one argv entry.
    let local = "/Users/me/Library/Application Support/Aiden/devices/recordings/a b.mp4";
    let pull = android_pull_command(SERIAL, &remote, local);
    assert_eq!(pull.command, "adb");
    assert_eq!(pull.args, vec!["-s", SERIAL, "pull", remote.as_str(), local]);
}

/// ts: erase boots the AVD once with -wipe-data on a port no emulator uses
#[test]
fn erase_boots_avd_on_free_port() {
    let wipe = android_wipe_boot_command(AVD, 5558).unwrap();
    assert_eq!(wipe.command, "emulator");
    assert_eq!(
        wipe.args,
        vec![
            "-avd",
            AVD,
            "-wipe-data",
            "-no-snapshot-load",
            "-no-window",
            "-no-audio",
            "-no-boot-anim",
            "-port",
            "5558"
        ]
    );
    assert!(android_wipe_boot_command("-wipe-data", 5554).is_err());
    assert!(android_wipe_boot_command("a b", 5554).is_err());

    let listed =
        ["List of devices attached", "emulator-5554\tdevice", "emulator-5556\toffline", "54241FDCQ00033\tdevice", ""]
            .join("\n");
    let ports = aiden_devices::android_device_feature_actions::android_emulator_ports();
    assert_eq!(free_emulator_port(&listed, &ports), Some(5558));
    assert_eq!(free_emulator_port("List of devices attached\n", &ports), Some(5554));
    assert_eq!(free_emulator_port("emulator-5554\tdevice\n", &[5554]), None);
}

/// ts: paste text is split into serve-emu-sized pieces without breaking a character
#[test]
fn paste_text_split_without_breaking_utf8() {
    let ascii = "a".repeat(650);
    let sizes: Vec<usize> = chunk_device_text(&ascii, ANDROID_TEXT_CHUNK_BYTES).iter().map(|p| p.len()).collect();
    assert_eq!(sizes, vec![300, 300, 50]);
    let mixed = format!("{}héllo {}", "😀".repeat(80), "界".repeat(120));
    let pieces = chunk_device_text(&mixed, ANDROID_TEXT_CHUNK_BYTES);
    assert_eq!(pieces.concat(), mixed, "nothing is lost or reordered");
    for piece in &pieces {
        assert!(piece.len() <= ANDROID_TEXT_CHUNK_BYTES);
        assert!(std::str::from_utf8(piece.as_bytes()).is_ok());
    }
    assert!(chunk_device_text("", ANDROID_TEXT_CHUNK_BYTES).is_empty());
}

// ── The erase state machine ─────────────────────────────────────────────────

struct EraseHarness {
    clock: u64,
    log: Vec<String>,
    wipe_runs: usize,
    polls: usize,
    wipe_running: bool,
    scripted: Vec<DeviceCommandResult>,
    scripted_pending: Option<DeviceCommandResult>,
    boot_polls: usize,
    never_boots: bool,
    shutdown_fails: bool,
}

impl EraseHarness {
    fn new() -> Self {
        Self {
            clock: 0,
            log: Vec::new(),
            wipe_runs: 0,
            polls: 0,
            wipe_running: false,
            scripted: Vec::new(),
            scripted_pending: None,
            boot_polls: 0,
            never_boots: false,
            shutdown_fails: false,
        }
    }
    fn ok(stdout: &str) -> DeviceCommandResult {
        DeviceCommandResult { stdout: stdout.to_string(), stderr: String::new(), code: 0 }
    }
}

impl AndroidEraseDeps for EraseHarness {
    fn run(
        &mut self,
        command: &str,
        args: &[String],
        _options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        let line = format!("{command} {}", args.join(" ")).trim_end().to_string();
        self.log.push(line);
        if command == "adb" && args.first().map(String::as_str) == Some("devices") {
            return Ok(Self::ok("List of devices attached\nemulator-5554\tdevice\n"));
        }
        if args.iter().any(|a| a == "getprop") {
            self.polls += 1;
            let ready = self.wipe_running && !self.never_boots && self.polls > self.boot_polls;
            return Ok(Self::ok(if ready { "1\n" } else { "\n" }));
        }
        if args.iter().any(|a| a == "emu") && args.iter().any(|a| a == "kill") {
            self.wipe_running = false;
            return Ok(Self::ok("OK: killing emulator, bye bye\nOK\n"));
        }
        self.wipe_runs += 1;
        Ok(DeviceCommandResult::default())
    }
    fn start_wipe_boot(&mut self, command: &str, args: &[String], _timeout_ms: u64) -> Result<(), String> {
        self.log.push(format!("{command} {}", args.join(" ")));
        if let Some(scripted) = self.scripted.get(self.wipe_runs).cloned() {
            self.wipe_runs += 1;
            self.scripted_pending = Some(scripted);
            self.wipe_running = false;
        } else {
            self.wipe_running = true;
            self.scripted_pending = None;
        }
        Ok(())
    }
    fn poll_wipe_boot(&mut self) -> Option<DeviceCommandResult> {
        self.scripted_pending.take()
    }
    fn finish_wipe_boot(&mut self) -> DeviceCommandResult {
        DeviceCommandResult::default()
    }
    fn shutdown(&mut self) -> Result<(), String> {
        self.log.push("hub shutdown".to_string());
        if self.shutdown_fails {
            Err("emulator-5554 did not exit within 30s of the shutdown".to_string())
        } else {
            Ok(())
        }
    }
    fn sleep(&mut self, ms: u64) {
        self.clock += ms;
    }
    fn now_ms(&self) -> u64 {
        self.clock
    }
}

/// ts: erasing a running emulator shuts it down through the hub, wipe-boots it, and stops it once booted
#[test]
fn erasing_running_emulator_shuts_down_wipes_and_stops() {
    let mut h = EraseHarness::new();
    h.boot_polls = 2;
    let mut phases = Vec::new();
    erase_android_emulator(&mut h, AVD, true, |phase| phases.push(phase)).unwrap();
    let phase_names: Vec<&str> = phases.iter().copied().map(phase_name).collect();
    assert_eq!(phase_names, vec!["shutting-down", "erasing", "erased"]);
    let wipe = h.log.iter().position(|line| line.starts_with("emulator ")).unwrap();
    let shutdown = h.log.iter().position(|line| line == "hub shutdown").unwrap();
    assert!(shutdown < wipe, "the wipe never starts before the shutdown finished");
    // The original emulator still holds 5554, so the wipe boot takes the next console port.
    assert_eq!(
        h.log[wipe],
        format!("emulator -avd {AVD} -wipe-data -no-snapshot-load -no-window -no-audio -no-boot-anim -port 5556")
    );
    let polls = h.log.iter().filter(|line| *line == "adb -s emulator-5556 shell getprop sys.boot_completed").count();
    assert_eq!(polls, 3);
    assert_eq!(h.log.last().unwrap(), "adb -s emulator-5556 emu kill", "it exits only after Android finished booting");
}

/// ts: a stopped AVD is wiped without a shutdown, and a failed shutdown never wipes
#[test]
fn stopped_avd_skips_shutdown_and_failed_shutdown_never_wipes() {
    let mut off = EraseHarness::new();
    let mut off_phases = Vec::new();
    erase_android_emulator(&mut off, AVD, false, |phase| off_phases.push(phase)).unwrap();
    let names: Vec<&str> = off_phases.iter().copied().map(phase_name).collect();
    assert_eq!(names, vec!["erasing", "erased"]);
    assert!(!off.log.iter().any(|line| line == "hub shutdown"));

    let mut stuck = EraseHarness::new();
    stuck.shutdown_fails = true;
    let error = erase_android_emulator(&mut stuck, AVD, true, |_| {}).unwrap_err();
    assert!(error.contains("did not shut down, so it was not erased: emulator-5554 did not exit"), "{error}");
    assert!(!stuck.log.iter().any(|line| line.starts_with("emulator ")));
}

/// ts: a wipe boot waits while the old emulator still holds the AVD, and reports any other failure
#[test]
fn wipe_boot_retries_avd_lock_and_reports_other_failure() {
    let mut locked = EraseHarness::new();
    locked.scripted.push(DeviceCommandResult {
        code: 1,
        stderr: "FATAL        | Running multiple emulators with the same AVD is an experimental feature.Please use -read-only flag to enable this feature.".to_string(),
        stdout: String::new(),
    });
    let mut locked_phases = Vec::new();
    erase_android_emulator(&mut locked, AVD, false, |phase| locked_phases.push(phase)).unwrap();
    assert_eq!(locked.log.iter().filter(|line| line.starts_with("emulator ")).count(), 2);
    let names: Vec<&str> = locked_phases.iter().copied().map(phase_name).collect();
    assert_eq!(names, vec!["erasing", "erased"]);

    let mut broken = EraseHarness::new();
    broken.scripted.push(DeviceCommandResult {
        code: 1,
        stderr: "FATAL        | Unknown AVD name [Pixel_9_API_36]".to_string(),
        stdout: String::new(),
    });
    let mut broken_phases = Vec::new();
    let error = erase_android_emulator(&mut broken, AVD, false, |phase| broken_phases.push(phase)).unwrap_err();
    assert!(error.contains("could not be erased: Unknown AVD name [Pixel_9_API_36]"), "{error}");
    assert_eq!(broken.log.iter().filter(|line| line.starts_with("emulator ")).count(), 1);
    let names: Vec<&str> = broken_phases.iter().copied().map(phase_name).collect();
    assert_eq!(names, vec!["erasing"]);
    assert_eq!(names, vec!["erasing"]);
}

/// ts: a wipe boot that never finishes is stopped at the deadline
#[test]
fn wipe_boot_never_finishing_stops_at_deadline() {
    let mut h = EraseHarness::new();
    h.never_boots = true;
    let error = erase_android_emulator(&mut h, AVD, false, |_| {}).unwrap_err();
    assert!(error.contains("did not finish erasing in time"));
    assert_eq!(h.log.last().unwrap(), "adb -s emulator-5556 emu kill");
    assert!(
        h.log.iter().filter(|line| line.contains("getprop")).count() <= ANDROID_ERASE_TIMEOUT_MS as usize / 2_000 + 1
    );
}

// ── Features on an Android emulator ─────────────────────────────────────────

struct AdbChildInner {
    exit: Option<ChildExit>,
    signals: Vec<RecorderSignal>,
    args: Vec<String>,
    env: Option<HashMap<String, String>>,
}

type AdbHandle = Arc<Mutex<AdbChildInner>>;

struct AdbChild(AdbHandle);

impl AdbChildInner {
    fn signal_name(signal: RecorderSignal) -> &'static str {
        match signal {
            RecorderSignal::SigInt => "SIGINT",
            RecorderSignal::SigKill => "SIGKILL",
        }
    }
    fn signal_names(&self) -> Vec<&'static str> {
        self.signals.iter().copied().map(Self::signal_name).collect()
    }
}

impl RecorderChild for AdbChild {
    fn exit_status(&self) -> Option<ChildExit> {
        self.0.lock().unwrap().exit
    }
    fn kill(&mut self, signal: RecorderSignal) {
        let mut st = self.0.lock().unwrap();
        st.signals.push(signal);
        if st.exit.is_some() {
            return;
        }
        match signal {
            RecorderSignal::SigKill => st.exit = Some(ChildExit { code: None, signal: Some(RecorderSignal::SigKill) }),
            RecorderSignal::SigInt => st.exit = Some(ChildExit { code: Some(130), signal: None }),
        }
    }
}

fn child_exit(handle: &AdbHandle, code: i32) {
    let mut st = handle.lock().unwrap();
    if st.exit.is_some() {
        return;
    }
    st.exit = Some(ChildExit { code: Some(code), signal: None });
}

fn child_signals(handle: &AdbHandle) -> Vec<&'static str> {
    handle.lock().unwrap().signal_names()
}

struct AndroidShared {
    state: DeviceServiceState,
    device: DeviceSummary,
    commands: Vec<String>,
    events: Vec<String>,
    posts: Vec<(String, String)>,
    files: HashMap<PathBuf, Vec<u8>>,
    remote_files: HashMap<String, String>,
    children: Vec<AdbHandle>,
    host_text: String,
    host_written: Vec<String>,
    now: i64,
    next_id: usize,
    next_child_id: usize,
    ignore_stop: bool,
    pull_fails: bool,
    stop_fails: bool,
    wipe_running: bool,
    /// The host has no way to run the recorder's adb commands.
    host_gone: bool,
}

fn run_android_script(
    shared: &Arc<Mutex<AndroidShared>>,
    command: &str,
    args: &[String],
) -> Result<DeviceCommandResult, String> {
    let mut state = shared.lock().unwrap();
    state.commands.push(format!("{command} {}", args.join(" ")));
    if command == "emulator" {
        state.wipe_running = true;
        return Ok(DeviceCommandResult::default());
    }
    if args.iter().any(|a| a == "emu") && args.iter().any(|a| a == "kill") {
        state.wipe_running = false;
        return Ok(DeviceCommandResult { stdout: "OK".to_string(), stderr: String::new(), code: 0 });
    }
    if args.iter().any(|a| a == "getprop") {
        return Ok(DeviceCommandResult {
            stdout: if state.wipe_running { "1\n".to_string() } else { String::new() },
            stderr: String::new(),
            code: 0,
        });
    }
    let shell = args.iter().position(|a| a == "shell");
    let words: Vec<String> = shell.map(|index| args[index + 1..].to_vec()).unwrap_or_default();
    if words.first().map(String::as_str) == Some("pkill") {
        if state.stop_fails {
            return Ok(DeviceCommandResult {
                stdout: String::new(),
                stderr: "adb: device offline".to_string(),
                code: 1,
            });
        }
        let path = words.get(3).cloned().unwrap_or_default();
        let child = state
            .children
            .iter()
            .find(|handle| {
                let inner = handle.lock().unwrap();
                inner.args.last() == Some(&path) && inner.exit.is_none()
            })
            .cloned();
        if let Some(child) = &child
            && !state.ignore_stop
        {
            state.remote_files.insert(path, "mp4".to_string());
            child_exit(child, 0);
        }
        return Ok(DeviceCommandResult {
            stdout: String::new(),
            stderr: String::new(),
            code: if child.is_some() { 0 } else { 1 },
        });
    }
    if words.first().map(String::as_str) == Some("rm") {
        if let Some(path) = words.get(2) {
            state.remote_files.remove(path);
        }
        return Ok(DeviceCommandResult::default());
    }
    if args.get(2).map(String::as_str) == Some("pull") {
        let remote = args.get(3).cloned().unwrap_or_default();
        let local = args.get(4).cloned().unwrap_or_default();
        if state.pull_fails || !state.remote_files.contains_key(&remote) {
            return Ok(DeviceCommandResult {
                stdout: String::new(),
                stderr: format!("adb: error: failed to stat remote object '{remote}'"),
                code: 1,
            });
        }
        let bytes = state.remote_files.get(&remote).cloned().unwrap_or_default().into_bytes();
        state.files.insert(PathBuf::from(local), bytes);
        return Ok(DeviceCommandResult { stdout: "1 file pulled".to_string(), stderr: String::new(), code: 0 });
    }
    Ok(DeviceCommandResult::default())
}

struct SharedRunner {
    shared: Arc<Mutex<AndroidShared>>,
}

impl FeatureCommandRunner for SharedRunner {
    fn run(
        &self,
        command: &str,
        args: &[String],
        _options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        run_android_script(&self.shared, command, args)
    }
}

struct ARecDeps {
    shared: Arc<Mutex<AndroidShared>>,
}

impl DeviceRecorderDeps for ARecDeps {
    fn spawn(
        &mut self,
        command: &str,
        args: &[String],
        env: Option<&HashMap<String, String>>,
    ) -> Result<Box<dyn RecorderChild>, String> {
        let mut state = self.shared.lock().unwrap();
        let child = Arc::new(Mutex::new(AdbChildInner {
            exit: None,
            signals: Vec::new(),
            args: args.to_vec(),
            env: env.cloned(),
        }));
        let _ = command;
        state.children.push(Arc::clone(&child));
        state.next_child_id += 1;
        Ok(Box::new(AdbChild(child)))
    }
    fn temp_dir(&mut self) -> Result<PathBuf, String> {
        Ok(PathBuf::from("/private/recordings"))
    }
    fn file_size(&self, file: &Path) -> Option<u64> {
        self.shared.lock().unwrap().files.get(file).map(|bytes| bytes.len() as u64)
    }
    fn remove_file(&mut self, file: &Path) {
        self.shared.lock().unwrap().files.remove(file);
    }
    fn new_id(&mut self) -> String {
        let mut state = self.shared.lock().unwrap();
        state.next_id += 1;
        format!("rec_{:08}", state.next_id)
    }
    fn now_ms(&self) -> i64 {
        self.shared.lock().unwrap().now
    }
}

struct AService {
    shared: Arc<Mutex<AndroidShared>>,
    dummy: DummyRunner,
}
struct DummyRunner {
    shared: Arc<Mutex<AndroidShared>>,
}
impl DeviceCommandRunner for DummyRunner {
    fn run(
        &mut self,
        command: &str,
        args: &[String],
        _options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        run_android_script(&self.shared, command, args)
    }
}
impl DeviceFeatureServicePort for AService {
    fn local_target(&mut self, host_id: &str, device_id: &str, booted: bool) -> Result<ResolvedLocalTarget, String> {
        if host_id != "local" {
            return Err("This works only with simulators on this Mac.".to_string());
        }
        let state = self.shared.lock().unwrap();
        let found = state
            .state
            .devices
            .iter()
            .find(|d| d.id == device_id)
            .cloned()
            .ok_or_else(|| "That simulator is no longer available.".to_string())?;
        if booted && !found.booted {
            return Err("Open the simulator first.".to_string());
        }
        let env = HashMap::from([("PATH".to_string(), "/sdk/platform-tools:/usr/bin".to_string())]);
        Ok(ResolvedLocalTarget { device: found, hub_origin: "http://127.0.0.1:4100".to_string(), env: Some(env) })
    }
    fn refresh_local(&mut self) -> Result<(), String> {
        self.shared.lock().unwrap().events.push("refresh".to_string());
        Ok(())
    }
    fn state(&self) -> DeviceServiceState {
        self.shared.lock().unwrap().state.clone()
    }
    fn screenshot(&mut self, _host_id: &str, device_id: &str) -> Result<Vec<u8>, String> {
        self.shared.lock().unwrap().events.push(format!("screenshot:{device_id}"));
        Ok(vec![0x89, 0x50, 0x4e, 0x47])
    }
    fn shutdown_local(&mut self, _host_id: &str, device_id: &str) -> Result<(), String> {
        self.shared.lock().unwrap().events.push(format!("shutdown:{device_id}"));
        Ok(())
    }
    fn runner(&mut self) -> &mut dyn DeviceCommandRunner {
        &mut self.dummy
    }
    fn shared_runner(&self) -> Option<Arc<dyn FeatureCommandRunner>> {
        let gone = self.shared.lock().unwrap().host_gone;
        (!gone).then(|| Arc::new(SharedRunner { shared: Arc::clone(&self.shared) }) as Arc<dyn FeatureCommandRunner>)
    }
}

struct AClip {
    shared: Arc<Mutex<AndroidShared>>,
}
impl HostClipboard for AClip {
    fn read_text(&self) -> String {
        self.shared.lock().unwrap().host_text.clone()
    }
    fn available_formats(&self) -> Vec<String> {
        let state = self.shared.lock().unwrap();
        if state.host_text.is_empty() { Vec::new() } else { vec!["text/plain".to_string()] }
    }
    fn write_text(&mut self, text: &str) {
        self.shared.lock().unwrap().host_written.push(text.to_string());
    }
}

struct AFiles(Arc<Mutex<AndroidShared>>);
impl DeviceFeatureFileOps for AFiles {
    fn move_file(&mut self, from: &Path, to: &Path) -> Result<(), String> {
        let mut state = self.0.lock().unwrap();
        let bytes = state.files.remove(from).ok_or_else(|| "missing temp file".to_string())?;
        state.files.insert(to.to_path_buf(), bytes);
        Ok(())
    }
    fn remove_file(&mut self, file: &Path) -> Result<(), String> {
        self.0.lock().unwrap().files.remove(file);
        Ok(())
    }
    fn write_file(&mut self, file: &Path, bytes: &[u8]) -> Result<(), String> {
        self.0.lock().unwrap().files.insert(file.to_path_buf(), bytes.to_vec());
        Ok(())
    }
}

struct AHub {
    shared: Arc<Mutex<AndroidShared>>,
}
impl DeviceFeatureHubClient for AHub {
    fn post_text(&mut self, hub_origin: &str, serial: &str, text: &str) -> Result<(), String> {
        self.shared
            .lock()
            .unwrap()
            .posts
            .push((format!("{hub_origin}/vendor/serve-emu/api/text?device={serial}"), text.to_string()));
        Ok(())
    }
}

struct AHarness {
    features: DeviceFeatures<AService, ARecDeps, AClip, AFiles, AHub>,
    shared: Arc<Mutex<AndroidShared>>,
}

impl AHarness {
    fn commands(&self) -> Vec<String> {
        self.shared.lock().unwrap().commands.clone()
    }
    fn events(&self) -> Vec<String> {
        self.shared.lock().unwrap().events.clone()
    }
    fn posts(&self) -> Vec<(String, String)> {
        self.shared.lock().unwrap().posts.clone()
    }
    fn children(&self) -> Vec<AdbHandle> {
        self.shared.lock().unwrap().children.clone()
    }
    fn file(&self, path: &str) -> Option<Vec<u8>> {
        self.shared.lock().unwrap().files.get(Path::new(path)).cloned()
    }
    fn remote_files_count(&self) -> usize {
        self.shared.lock().unwrap().remote_files.len()
    }
    fn add_remote_file(&self, remote: &str, content: &str) {
        self.shared.lock().unwrap().remote_files.insert(remote.to_string(), content.to_string());
    }
    fn target(&self) -> DeviceFeatureTarget {
        let device_id = self.shared.lock().unwrap().device.id.clone();
        DeviceFeatureTarget { platform: DevicePlatform::Android, host_id: "local".to_string(), device_id }
    }
    fn advance(&mut self, ms: i64) {
        self.shared.lock().unwrap().now += ms;
        self.features.recorder.tick();
    }
    fn flush(&mut self) {
        self.features.recorder.tick();
    }
    fn set_booted(&mut self, booted: bool) {
        let state = {
            let mut shared = self.shared.lock().unwrap();
            shared.state.devices[0].booted = booted;
            shared.state.clone()
        };
        self.features.on_service_state_changed(&state);
    }
}

fn android_harness_with(
    booted: bool,
    host_text: &str,
    ignore_stop: bool,
    pull_fails: bool,
    stop_fails: bool,
) -> AHarness {
    let device = DeviceSummary {
        host_id: "local".to_string(),
        id: if booted { SERIAL } else { AVD }.to_string(),
        name: AVD.to_string(),
        platform: DevicePlatform::Android,
        version: "Android 16".to_string(),
        booted,
        kind: DeviceKind::Other,
    };
    let mut host_statuses = BTreeMap::new();
    host_statuses.insert("local".to_string(), DeviceHostState { status: DeviceHostStatus::Ready, detail: None });
    let service_state = DeviceServiceState {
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
        consent: DeviceConsent { streaming: true, agent_access: false, peer_sharing: false, mobile_sharing: false },
        devices: vec![device.clone()],
        sessions: vec![],
        tool_versions: ToolVersionSummary { hub: "0.12.0".to_string(), agent: "0.21.12".to_string() },
        unavailable_reason: None,
        ssh_hosts: None,
    };
    let shared = Arc::new(Mutex::new(AndroidShared {
        state: service_state,
        device,
        commands: Vec::new(),
        events: Vec::new(),
        posts: Vec::new(),
        files: HashMap::new(),
        remote_files: HashMap::new(),
        children: Vec::new(),
        host_text: host_text.to_string(),
        host_written: Vec::new(),
        now: 1_000,
        next_id: 0,
        next_child_id: 0,
        ignore_stop,
        pull_fails,
        stop_fails,
        wipe_running: false,
        host_gone: false,
    }));
    let recorder = DeviceRecorder::new(ARecDeps { shared: Arc::clone(&shared) });
    let features = DeviceFeatures::new(
        AService { shared: Arc::clone(&shared), dummy: DummyRunner { shared: Arc::clone(&shared) } },
        recorder,
        AClip { shared: Arc::clone(&shared) },
        AFiles(Arc::clone(&shared)),
        AHub { shared: Arc::clone(&shared) },
    );
    AHarness { features, shared }
}

fn android_harness(host_text: &str, hang: bool) -> AHarness {
    android_harness_with(true, host_text, hang, false, false)
}

fn recording_target() -> DeviceFeatureTarget {
    android_target()
}

fn phase_strings(phases: &[DeviceErasePhase]) -> Vec<&'static str> {
    phases.iter().copied().map(phase_name).collect()
}

/// Not in the TS suite, where every host can run commands: without a way to stop, pull and delete the
/// emulator's file nothing is recorded.
#[test]
fn an_emulator_recording_needs_its_host() {
    let mut h = android_harness("", false);
    h.shared.lock().unwrap().host_gone = true;
    assert!(h.features.start_recording("chat-1", &recording_target()).is_err());
    assert!(h.children().is_empty() && h.features.recordings().is_empty());
}

/// ts: an emulator recording stops on the device, is pulled into the temp file, and its device copy is deleted
#[test]
fn emulator_recording_stops_pulls_and_cleans_up() {
    let mut h = android_harness("", false);
    let started = h.features.start_recording("chat-1", &recording_target()).unwrap();
    assert_eq!(started.ends_by - started.started_at, aiden_devices::shared::ANDROID_RECORDING_MAX_MS as i64);
    let child = h.children()[0].clone();
    let remote = android_recording_remote_path(&started.id).unwrap();
    {
        let inner = child.lock().unwrap();
        assert_eq!(inner.args, vec!["-s", SERIAL, "shell", "screenrecord", "--time-limit", "180", remote.as_str()]);
        assert_eq!(
            inner.env.as_ref().and_then(|env| env.get("PATH")).map(String::as_str),
            Some("/sdk/platform-tools:/usr/bin")
        );
        assert_eq!(inner.signals.len(), 0, "the local adb is never signalled; the device's recorder finalizes");
    }
    let stopped = h.features.stop_recording(&started.id).unwrap();
    assert_eq!(stopped.status, DeviceRecordingStatus::Ready);
    assert!(child_signals(&child).is_empty());
    let local = format!("/private/recordings/{}.mp4", started.id);
    assert_eq!(h.file(&local).map(|bytes| bytes == b"mp4"), Some(true));
    assert_eq!(h.remote_files_count(), 0, "the emulator's copy is deleted");
    let commands = h.commands();
    let stop =
        commands.iter().position(|line| *line == format!("adb -s {SERIAL} shell pkill -INT -f {remote}")).unwrap();
    let pull = commands.iter().position(|line| *line == format!("adb -s {SERIAL} pull {remote} {local}")).unwrap();
    let remove = commands.iter().position(|line| *line == format!("adb -s {SERIAL} shell rm -f {remote}")).unwrap();
    assert!(stop < pull && pull < remove, "stop, then pull, then delete the device copy");

    let mut offered = String::new();
    let saved = h
        .features
        .save_recording(&started.id, ts_now(), |name| {
            offered = name.to_string();
            Ok(Some(PathBuf::from("/Users/me/Downloads/emu.mp4")))
        })
        .unwrap();
    let pattern = regex::Regex::new(&format!(r"^{AVD}-\d{{4}}-\d{{2}}-\d{{2}}-\d{{6}}\.mp4$")).unwrap();
    assert!(pattern.is_match(&offered), "{offered}");
    assert_eq!(saved, DeviceSaveResult::Saved { path: "/Users/me/Downloads/emu.mp4".to_string() });
}

/// ts: an emulator recording that reaches screenrecord's own limit is still pulled and cleaned up
#[test]
fn emulator_recording_hitting_limit_is_pulled_and_cleaned() {
    let mut h = android_harness("", false);
    let started = h.features.start_recording("chat-1", &recording_target()).unwrap();
    let remote = android_recording_remote_path(&started.id).unwrap();
    h.add_remote_file(&remote, "mp4");
    let child = h.children()[0].clone();
    child_exit(&child, 0);
    h.flush();
    let info = h.features.recordings()[0].clone();
    assert_eq!(info.status, DeviceRecordingStatus::Ready);
    assert_eq!(h.remote_files_count(), 0);
    assert!(h.file(&format!("/private/recordings/{}.mp4", started.id)).is_some());
}

/// ts: an emulator recording fails cleanly when its file cannot be pulled or its recorder ignores the stop
#[test]
fn emulator_recording_fails_cleanly_on_pull_error_or_ignored_stop() {
    let mut unpulled = android_harness_with(true, "", false, true, false);
    let first = unpulled.features.start_recording("chat-1", &recording_target()).unwrap();
    let failed = unpulled.features.stop_recording(&first.id).unwrap();
    assert_eq!(failed.status, DeviceRecordingStatus::Failed);
    assert!(failed.error.unwrap_or_default().contains("could not be copied from the emulator"));
    assert_eq!(unpulled.remote_files_count(), 0, "the device copy is removed even when the pull failed");

    let mut hung = android_harness_with(true, "", true, false, false);
    let second = hung.features.start_recording("chat-1", &recording_target()).unwrap();
    let _stopping = hung.features.stop_recording(&second.id).unwrap();
    hung.flush();
    hung.advance(15_000);
    let timed_out = hung.features.recorder.get(&second.id).unwrap();
    assert_eq!(timed_out.status, DeviceRecordingStatus::Failed);
    assert_eq!(child_signals(&hung.children()[0]), vec!["SIGKILL"]);
    let rm = hung
        .commands()
        .into_iter()
        .filter(|line| line.ends_with(&format!("rm -f {}", android_recording_remote_path(&second.id).unwrap())))
        .count();
    assert_eq!(rm, 1, "a killed recording still deletes its device copy");
}

/// ts: an emulator recording whose on-device stop fails is not pulled or offered as finished
#[test]
fn emulator_recording_unconfirmed_stop_not_pulled() {
    let mut h = android_harness_with(true, "", false, false, true);
    let started = h.features.start_recording("chat-1", &recording_target()).unwrap();
    let remote = android_recording_remote_path(&started.id).unwrap();
    h.add_remote_file(&remote, "partial");
    let stopped = h.features.stop_recording(&started.id).unwrap();
    assert_eq!(stopped.status, DeviceRecordingStatus::Failed);
    assert!(stopped.error.unwrap_or_default().contains("did not finish writing"));
    assert_eq!(child_signals(&h.children()[0]), vec!["SIGINT"], "the local adb is interrupted instead");
    assert!(
        !h.commands().iter().any(|line| line.starts_with(&format!("adb -s {SERIAL} pull "))),
        "an unfinished file is never pulled"
    );
    assert!(h.file(&format!("/private/recordings/{}.mp4", started.id)).is_none());
    assert_eq!(h.remote_files_count(), 0, "the device copy is still deleted");
}

/// ts: a deleted chat, a shut-down emulator, and app quit each stop and delete emulator recordings
#[test]
fn deleted_chat_shutdown_and_quit_end_emulator_recordings() {
    let mut h = android_harness("", false);
    h.features.start_recording("chat-1", &recording_target()).unwrap();
    h.features.discard_for_chat("chat-1");
    assert!(h.features.recordings().is_empty());
    assert_eq!(h.remote_files_count(), 0);
    assert!(h.shared.lock().unwrap().files.is_empty(), "the pulled temp file is deleted too");

    h.features.start_recording("chat-2", &recording_target()).unwrap();
    h.set_booted(false);
    h.flush();
    assert!(h.features.recordings().is_empty());
    assert_eq!(h.remote_files_count(), 0);

    h.set_booted(true);
    h.features.start_recording("chat-3", &recording_target()).unwrap();
    h.features.stop_all(false);
    assert!(h.features.recordings().is_empty());
    assert_eq!(h.remote_files_count() + h.shared.lock().unwrap().files.len(), 0);
}

/// ts: paste types the host clipboard into the emulator through serve-emu, in pieces, capped at 64 KB
#[test]
fn paste_types_in_pieces_capped_at_64kb() {
    let text = format!("{}é{}", "x".repeat(299), "y".repeat(400));
    let mut h = android_harness(&text, false);
    let bytes = h.features.paste_from_host(&recording_target()).unwrap();
    assert_eq!(bytes, text.len());
    let posts = h.posts();
    assert!(posts.len() >= 3);
    for (url, _) in &posts {
        assert_eq!(url, &format!("http://127.0.0.1:4100/vendor/serve-emu/api/text?device={SERIAL}"));
    }
    let joined: String = posts.iter().map(|(_, text)| text.as_str()).collect();
    assert_eq!(joined, text);

    let huge_text = "z".repeat(DEVICE_CLIPBOARD_MAX_BYTES + 1);
    let mut huge = android_harness(&huge_text, false);
    let error = huge.features.paste_from_host(&recording_target()).unwrap_err();
    assert!(error.contains("larger than 64 KB"), "{error}");
    assert!(huge.posts().is_empty());

    let mut off = android_harness_with(false, "hello", false, false, false);
    let off_target = off.target();
    let error = off.features.paste_from_host(&off_target).unwrap_err();
    assert!(error.contains("Open the simulator first"), "{error}");
}

/// ts: copying from an emulator is refused with the reason, and nothing reaches the host clipboard
#[test]
fn copying_from_emulator_refused_with_reason() {
    let mut h = android_harness("", false);
    let error = h.features.copy_to_host(&recording_target()).unwrap_err();
    assert!(error.contains("do not let adb read their clipboard"), "{error}");
    assert!(h.shared.lock().unwrap().host_written.is_empty());
    assert!(h.commands().is_empty());
}

/// ts: a target naming the wrong platform is refused before anything runs
#[test]
fn wrong_platform_refused() {
    let mut h = android_harness("hello", false);
    let wrong = DeviceFeatureTarget {
        platform: DevicePlatform::Ios,
        host_id: "local".to_string(),
        device_id: SERIAL.to_string(),
    };
    assert!(h.features.paste_from_host(&wrong).unwrap_err().contains("no longer available"));
    assert!(h.features.copy_to_host(&wrong).unwrap_err().contains("no longer available"));
    assert!(h.features.start_recording("chat-1", &wrong).unwrap_err().contains("no longer available"));
    assert_eq!(h.posts().len() + h.children().len(), 0);
    assert!(h.commands().is_empty(), "no simctl or adb ran for a mislabelled emulator");
}

/// ts: an erase mislabelled as iOS never runs simctl on an emulator and leaves its recording alone
#[test]
fn erase_mislabelled_ios_never_runs_simctl() {
    let mut h = android_harness("", false);
    let recording = h.features.start_recording("chat-1", &recording_target()).unwrap();
    let wrong = DeviceFeatureTarget {
        platform: DevicePlatform::Ios,
        host_id: "local".to_string(),
        device_id: SERIAL.to_string(),
    };
    assert!(h.features.erase_ios(&wrong, |_| {}).unwrap_err().contains("no longer available"));
    assert_eq!(
        h.features.recordings().into_iter().find(|info| info.id == recording.id).map(|i| i.status),
        Some(DeviceRecordingStatus::Recording)
    );
    assert!(child_signals(&h.children()[0]).is_empty());
    assert!(
        !h.commands().iter().any(|line| line.starts_with("xcrun") || line.contains("pkill")),
        "no simctl or pkill ran"
    );
    assert!(h.events().is_empty(), "no shutdown and no refresh");
}

struct FeatureEraseDeps {
    shared: Arc<Mutex<AndroidShared>>,
    log: Vec<String>,
    wipe_running: bool,
}
impl AndroidEraseDeps for FeatureEraseDeps {
    fn run(
        &mut self,
        command: &str,
        args: &[String],
        _options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        self.log.push(format!("{command} {}", args.join(" ")).trim_end().to_string());
        run_android_script(&self.shared, command, args)
    }
    fn start_wipe_boot(&mut self, command: &str, args: &[String], _timeout_ms: u64) -> Result<(), String> {
        let line = format!("{command} {}", args.join(" "));
        self.log.push(line.clone());
        let mut shared = self.shared.lock().unwrap();
        shared.commands.push(line);
        shared.wipe_running = true;
        self.wipe_running = true;
        Ok(())
    }
    fn poll_wipe_boot(&mut self) -> Option<DeviceCommandResult> {
        None
    }
    fn finish_wipe_boot(&mut self) -> DeviceCommandResult {
        self.wipe_running = false;
        self.shared.lock().unwrap().wipe_running = false;
        DeviceCommandResult::default()
    }
    fn shutdown(&mut self) -> Result<(), String> {
        let device_id = self.shared.lock().unwrap().device.id.clone();
        self.shared.lock().unwrap().events.push(format!("shutdown:{device_id}"));
        Ok(())
    }
    fn sleep(&mut self, ms: u64) {
        self.shared.lock().unwrap().now += i64::try_from(ms).unwrap_or(0);
    }
    fn now_ms(&self) -> u64 {
        u64::try_from(self.shared.lock().unwrap().now).unwrap_or(0)
    }
}

/// ts: erasing an emulator ends its recordings, shuts it down through the hub, and returns its AVD id
#[test]
fn erasing_emulator_ends_recordings_and_returns_avd_id() {
    let mut h = android_harness("", false);
    let recording = h.features.start_recording("chat-1", &recording_target()).unwrap();
    let mut phases = Vec::new();
    let mut deps = FeatureEraseDeps { shared: Arc::clone(&h.shared), log: Vec::new(), wipe_running: false };
    let (was_booted, device_id) =
        h.features.erase_android(&recording_target(), &mut deps, |phase| phases.push(phase)).unwrap();
    assert!(was_booted);
    assert_eq!(device_id, AVD);
    assert_eq!(phase_strings(&phases), vec!["shutting-down", "erasing", "erased"]);
    assert!(h.features.recordings().is_empty(), "recordings end before anything is erased");
    assert_eq!(h.events(), vec![format!("shutdown:{SERIAL}"), "refresh".to_string()]);
    let commands = h.commands();
    let wipe = commands
        .iter()
        .position(|line| line.starts_with(&format!("emulator -avd {AVD} -wipe-data -no-snapshot-load")))
        .unwrap();
    let removed = commands
        .iter()
        .position(|line| line.ends_with(&format!("rm -f {}", android_recording_remote_path(&recording.id).unwrap())))
        .unwrap();
    assert!(removed < wipe, "the recording's device copy is gone before the wipe");

    // A stopped AVD is erased by its name, without a shutdown.
    let mut off = android_harness_with(false, "", false, false, false);
    let mut off_deps = FeatureEraseDeps { shared: Arc::clone(&off.shared), log: Vec::new(), wipe_running: false };
    let off_target = off.target();
    let (was_booted, device_id) = off.features.erase_android(&off_target, &mut off_deps, |_| {}).unwrap();
    assert!(!was_booted);
    assert_eq!(device_id, AVD);
    assert_eq!(off.events(), vec!["refresh".to_string()]);
}

/// ts: a second erase of the same emulator is refused while the first runs
#[test]
fn concurrent_erase_same_emulator_refused() {
    let mut h = android_harness_with(false, "", false, false, false);
    h.features.mark_erasing_avd(AVD);
    let target = h.target();
    let mut deps = FeatureEraseDeps { shared: Arc::clone(&h.shared), log: Vec::new(), wipe_running: false };
    let error = h.features.erase_android(&target, &mut deps, |_| {}).unwrap_err();
    assert!(error.contains("already being erased"), "{error}");
    h.features.unmark_erasing_avd(AVD);
    let mut deps = FeatureEraseDeps { shared: Arc::clone(&h.shared), log: Vec::new(), wipe_running: false };
    h.features.erase_android(&target, &mut deps, |_| {}).unwrap();
    assert_eq!(h.commands().iter().filter(|line| line.starts_with("emulator ")).count(), 1);
}

/// ts: Save screenshot writes an emulator's PNG under its AVD name
#[test]
fn save_screenshot_writes_emulator_png_under_avd_name() {
    let mut h = android_harness("", false);
    let mut offered = String::new();
    let saved = h
        .features
        .save_screenshot("local", SERIAL, ts_now(), |name| {
            offered = name.to_string();
            Ok(Some(PathBuf::from("/Users/me/Downloads/emu.png")))
        })
        .unwrap();
    assert_eq!(offered, format!("{AVD}-2026-10-08-093000.png"));
    assert_eq!(saved, DeviceSaveResult::Saved { path: "/Users/me/Downloads/emu.png".to_string() });
    assert_eq!(h.events(), vec![format!("screenshot:{SERIAL}")]);
    assert_eq!(h.file("/Users/me/Downloads/emu.png"), Some(vec![0x89, 0x50, 0x4e, 0x47]));
}
