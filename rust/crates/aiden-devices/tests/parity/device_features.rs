//! port-of: main/services/devices/device-features.test.ts

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use aiden_devices::device_actions::{DeviceCommandOptions, DeviceCommandResult, DeviceCommandRunner};
use aiden_devices::device_features::{
    DeviceFeatureFileOps, DeviceFeatureHubClient, DeviceFeatureServicePort, DeviceFeatures, HostClipboard,
    ResolvedLocalTarget,
};
use aiden_devices::device_recording::{ChildExit, DeviceRecorder, DeviceRecorderDeps, RecorderChild, RecorderSignal};
use aiden_devices::shared::{
    DeviceConsent, DeviceFeatureTarget, DeviceHostInfo, DeviceHostKind, DeviceHostState, DeviceHostStatus, DeviceKind,
    DevicePlatform, DeviceRecordingStatus, DeviceSaveResult, DeviceServiceState, DeviceSummary, LocalTimestamp,
    ToolVersionSummary,
};

const UDID: &str = "5C1E4B7A-0000-4000-8000-000000000001";

fn target() -> DeviceFeatureTarget {
    DeviceFeatureTarget { platform: DevicePlatform::Ios, host_id: "local".to_string(), device_id: UDID.to_string() }
}

fn ts_now() -> LocalTimestamp {
    LocalTimestamp { year: 2026, month: 10, day: 8, hour: 9, minute: 30, second: 0 }
}

struct FakeChildState {
    exit: Option<ChildExit>,
    signals: Vec<RecorderSignal>,
    hang_on_sigint: bool,
    file: PathBuf,
    files: Rc<RefCell<HashMap<PathBuf, Vec<u8>>>>,
}

#[derive(Clone)]
struct ChildHandle(Rc<RefCell<FakeChildState>>);

struct FakeChild(ChildHandle);

impl RecorderChild for FakeChild {
    fn exit_status(&self) -> Option<ChildExit> {
        self.0.0.borrow().exit
    }
    fn kill(&mut self, signal: RecorderSignal) {
        let mut st = self.0.0.borrow_mut();
        st.signals.push(signal);
        if signal == RecorderSignal::SigInt && st.hang_on_sigint {
            return;
        }
        let f = st.file.clone();
        st.files.borrow_mut().insert(f, b"mp4".to_vec());
        st.exit = Some(ChildExit { code: Some(0), signal: None });
    }
}

struct FakeRecDeps {
    next_id: usize,
    hang_on_sigint: bool,
    files: Rc<RefCell<HashMap<PathBuf, Vec<u8>>>>,
    children: Vec<ChildHandle>,
}

impl DeviceRecorderDeps for FakeRecDeps {
    fn spawn(
        &mut self,
        _command: &str,
        args: &[String],
        _env: Option<&HashMap<String, String>>,
    ) -> Result<Box<dyn RecorderChild>, String> {
        let file = PathBuf::from(args.last().cloned().unwrap_or_default());
        let h = ChildHandle(Rc::new(RefCell::new(FakeChildState {
            exit: None,
            signals: Vec::new(),
            hang_on_sigint: self.hang_on_sigint,
            file,
            files: Rc::clone(&self.files),
        })));
        self.children.push(h.clone());
        Ok(Box::new(FakeChild(h)))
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

struct FakeRunner {
    commands: Vec<(Vec<String>, DeviceCommandOptions)>,
    events: Rc<RefCell<Vec<String>>>,
}

impl DeviceCommandRunner for FakeRunner {
    fn run(
        &mut self,
        _command: &str,
        args: &[String],
        options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        self.commands.push((args.to_vec(), options.clone()));
        let verb = args.get(1).map(String::as_str).unwrap_or("");
        self.events.borrow_mut().push(format!("run:{verb}"));
        Ok(DeviceCommandResult {
            stdout: if verb == "pbpaste" { "from device".to_string() } else { String::new() },
            stderr: String::new(),
            code: 0,
        })
    }
}

struct FakeService {
    state: DeviceServiceState,
    events: Rc<RefCell<Vec<String>>>,
    runner: FakeRunner,
}

impl FakeService {
    fn new(booted: bool) -> Self {
        let events = Rc::new(RefCell::new(Vec::new()));
        let device = DeviceSummary {
            host_id: "local".to_string(),
            id: UDID.to_string(),
            name: "iPhone 17 Pro".to_string(),
            platform: DevicePlatform::Ios,
            version: "iOS 27.0".to_string(),
            booted,
            kind: DeviceKind::Iphone,
        };
        let mut host_statuses = BTreeMap::new();
        host_statuses.insert("local".to_string(), DeviceHostState { status: DeviceHostStatus::Ready, detail: None });
        let state = DeviceServiceState {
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
            devices: vec![device],
            sessions: vec![],
            tool_versions: ToolVersionSummary { hub: "0.12.0".to_string(), agent: "0.21.12".to_string() },
            unavailable_reason: None,
            ssh_hosts: None,
        };
        Self { state, events: Rc::clone(&events), runner: FakeRunner { commands: Vec::new(), events } }
    }
}

impl DeviceFeatureServicePort for FakeService {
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
            .ok_or_else(|| "That simulator is no longer available.".to_string())?;
        if booted && !found.booted {
            return Err("Open the simulator first.".to_string());
        }
        Ok(ResolvedLocalTarget { device: found, hub_origin: "http://127.0.0.1:1".to_string(), env: None })
    }
    fn refresh_local(&mut self) -> Result<(), String> {
        self.events.borrow_mut().push("refresh".to_string());
        Ok(())
    }
    fn state(&self) -> DeviceServiceState {
        self.state.clone()
    }
    fn screenshot(&mut self, _host_id: &str, _device_id: &str) -> Result<Vec<u8>, String> {
        Ok(vec![0x89, 0x50, 0x4e, 0x47])
    }
    fn shutdown_local(&mut self, _host_id: &str, _device_id: &str) -> Result<(), String> {
        Err("iOS erase shuts down with simctl itself".to_string())
    }
    fn runner(&mut self) -> &mut dyn DeviceCommandRunner {
        &mut self.runner
    }
}

struct FakeClipboard {
    text: String,
    formats: Vec<String>,
    written: Vec<String>,
}

impl HostClipboard for FakeClipboard {
    fn read_text(&self) -> String {
        self.text.clone()
    }
    fn available_formats(&self) -> Vec<String> {
        self.formats.clone()
    }
    fn write_text(&mut self, text: &str) {
        self.written.push(text.to_string());
    }
}

struct FakeFiles(Rc<RefCell<HashMap<PathBuf, Vec<u8>>>>);

impl DeviceFeatureFileOps for FakeFiles {
    fn move_file(&mut self, from: &Path, to: &Path) -> Result<(), String> {
        let mut map = self.0.borrow_mut();
        let bytes = map.remove(from).ok_or_else(|| "missing temp file".to_string())?;
        map.insert(to.to_path_buf(), bytes);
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

struct PanicHubClient;
impl DeviceFeatureHubClient for PanicHubClient {
    fn post_text(&mut self, _hub_origin: &str, _serial: &str, _text: &str) -> Result<(), String> {
        Err("iOS features never call the hub".to_string())
    }
}

type Harness = DeviceFeatures<FakeService, FakeRecDeps, FakeClipboard, FakeFiles, PanicHubClient>;

fn harness(
    booted: bool,
    host_text: &str,
    host_formats: Vec<&str>,
    hang: bool,
) -> (Harness, Rc<RefCell<HashMap<PathBuf, Vec<u8>>>>) {
    let files = Rc::new(RefCell::new(HashMap::new()));
    let service = FakeService::new(booted);
    let recorder = DeviceRecorder::new(FakeRecDeps {
        next_id: 0,
        hang_on_sigint: hang,
        files: Rc::clone(&files),
        children: Vec::new(),
    });
    let clipboard = FakeClipboard {
        text: host_text.to_string(),
        formats: host_formats.into_iter().map(String::from).collect(),
        written: Vec::new(),
    };
    let features = DeviceFeatures::new(service, recorder, clipboard, FakeFiles(Rc::clone(&files)), PanicHubClient);
    (features, files)
}

/// ts: erase stops the simulator's recordings, shuts it down, erases it, and refreshes the listing
#[test]
fn erase_stops_recordings_shuts_down_erases_and_refreshes() {
    let (mut f, _) = harness(true, "hello", vec!["text/plain"], false);
    let rec = f.start_recording("chat-1", &target()).unwrap();
    let (was_booted, dev_id) = f.erase_ios(&target(), |_| {}).unwrap();
    assert!(was_booted);
    assert_eq!(dev_id, UDID);
    assert_eq!(f.recorder.deps.children[0].0.borrow().signals, vec![RecorderSignal::SigInt]);
    assert!(f.recorder.get(&rec.id).is_none());
    assert_eq!(*f.service.events.borrow(), vec!["run:shutdown", "run:erase", "refresh"]);
}

/// ts: a simulator labelled Android is refused before its recording ends or any command runs
#[test]
fn mislabelled_android_target_refused() {
    let (mut f, _) = harness(true, "hello", vec!["text/plain"], false);
    let rec = f.start_recording("chat-1", &target()).unwrap();
    let mut bad = target();
    bad.platform = DevicePlatform::Android;
    assert!(f.erase_ios(&bad, |_| {}).unwrap_err().contains("no longer available"));
    assert!(f.paste_from_host(&bad).unwrap_err().contains("no longer available"));
    assert!(f.copy_to_host(&bad).unwrap_err().contains("no longer available"));
    assert!(f.start_recording("chat-2", &bad).unwrap_err().contains("no longer available"));
    assert_eq!(f.recorder.get(&rec.id).unwrap().status, DeviceRecordingStatus::Recording);
    assert!(f.recorder.deps.children[0].0.borrow().signals.is_empty());
    assert!(f.service.events.borrow().is_empty());
}

/// ts: erase is refused for a simulator the listing does not have, and only for this Mac
#[test]
fn erase_refused_for_unknown_or_remote_simulator() {
    let (mut f, _) = harness(true, "hello", vec!["text/plain"], false);
    let mut unknown = target();
    unknown.device_id = "5C1E4B7A-0000-4000-8000-0000000000FF".to_string();
    assert!(f.erase_ios(&unknown, |_| {}).unwrap_err().contains("no longer available"));
    let mut remote = target();
    remote.host_id = "peer-mac".to_string();
    assert!(f.erase_ios(&remote, |_| {}).unwrap_err().contains("simulators on this Mac"));
    assert!(f.service.events.borrow().is_empty());
}

/// ts: paste sends host clipboard text over stdin and refuses non-text clipboards
#[test]
fn paste_sends_stdin_and_refuses_nontext() {
    let (mut f, _) = harness(true, "héllo", vec!["text/plain"], false);
    assert_eq!(f.paste_from_host(&target()).unwrap(), 6);
    assert_eq!(f.service.runner.commands[0].0, vec!["simctl", "pbcopy", UDID]);
    assert_eq!(f.service.runner.commands[0].1.stdin.as_deref(), Some("héllo"));

    let (mut img, _) = harness(true, "", vec!["image/png"], false);
    assert!(img.paste_from_host(&target()).unwrap_err().contains("Only text can be pasted"));

    let (mut empty, _) = harness(true, "", vec![], false);
    assert!(empty.paste_from_host(&target()).unwrap_err().contains("has no text"));
    assert!(img.service.runner.commands.is_empty() && empty.service.runner.commands.is_empty());

    let (mut off, _) = harness(false, "hello", vec!["text/plain"], false);
    assert!(off.paste_from_host(&target()).unwrap_err().contains("Open the simulator first"));
}

/// ts: copy puts the simulator's text on the host clipboard
#[test]
fn copy_puts_simulator_text_on_host_clipboard() {
    let (mut f, _) = harness(true, "hello", vec!["text/plain"], false);
    assert_eq!(f.copy_to_host(&target()).unwrap(), 11);
    assert_eq!(f.clipboard.written, vec!["from device"]);
}

/// ts: a stopped recording is moved where the user chooses, with a dated default name
#[test]
fn stopped_recording_moved_to_chosen_path() {
    let (mut f, files) = harness(true, "hello", vec!["text/plain"], false);
    let rec = f.start_recording("chat-1", &target()).unwrap();
    assert!(
        f.save_recording(&rec.id, ts_now(), |_| Ok(Some(PathBuf::from("/x.mp4"))))
            .unwrap_err()
            .contains("Stop the recording")
    );
    assert_eq!(f.stop_recording(&rec.id).unwrap().status, DeviceRecordingStatus::Ready);

    let mut offered = String::new();
    let saved = f
        .save_recording(&rec.id, ts_now(), |name| {
            offered = name.to_string();
            Ok(Some(PathBuf::from("/Users/me/Downloads/demo.mp4")))
        })
        .unwrap();
    assert_eq!(saved, DeviceSaveResult::Saved { path: "/Users/me/Downloads/demo.mp4".to_string() });
    assert!(offered.starts_with("iPhone-17-Pro-2026-10-08-"));
    assert!(offered.ends_with(".mp4"));
    assert_eq!(
        files.borrow().get(Path::new("/Users/me/Downloads/demo.mp4")).map(Vec::as_slice),
        Some(b"mp4".as_slice())
    );
    assert!(!files.borrow().contains_key(Path::new("/private/recordings/recording-0001.mp4")));
    assert!(f.is_saved_path(Path::new("/Users/me/Downloads/demo.mp4")));
    assert!(!f.is_saved_path(Path::new("/etc/passwd")));
}

/// ts: cancelling the save dialog deletes the recording
#[test]
fn cancelling_save_deletes_recording() {
    let (mut f, files) = harness(true, "hello", vec!["text/plain"], false);
    let rec = f.start_recording("chat-1", &target()).unwrap();
    f.stop_recording(&rec.id).unwrap();
    assert_eq!(f.save_recording(&rec.id, ts_now(), |_| Ok(None)).unwrap(), DeviceSaveResult::Cancelled);
    assert!(files.borrow().is_empty());
    assert!(f.recorder.list().is_empty());
}

/// ts: a simulator that shuts down, a deleted chat, and app quit each end recordings
#[test]
fn shutdown_deleted_chat_and_quit_end_recordings() {
    let (mut f, files) = harness(true, "hello", vec!["text/plain"], false);
    f.start_recording("chat-1", &target()).unwrap();
    let mut off_state = f.service.state();
    off_state.devices[0].booted = false;
    f.on_service_state_changed(&off_state);
    assert_eq!(f.recorder.deps.children[0].0.borrow().signals, vec![RecorderSignal::SigInt]);
    assert!(f.recorder.list().is_empty());
    assert!(files.borrow().is_empty());

    f.start_recording("chat-2", &target()).unwrap();
    f.discard_for_chat("chat-1");
    assert_eq!(f.recorder.list().len(), 1);
    f.discard_for_chat("chat-2");
    assert!(f.recorder.list().is_empty());

    f.start_recording("chat-3", &target()).unwrap();
    f.stop_all(false);
    assert!(f.recorder.list().is_empty());
    assert!(files.borrow().is_empty());
}

/// ts: a recording still resolving its simulator when its chat is deleted or the app quits never starts
#[test]
fn resolving_recording_cancelled_on_chat_delete_or_quit() {
    let (mut f, _) = harness(true, "hello", vec!["text/plain"], false);
    f.recorder.begin_pending_start("chat-1", "local", UDID).unwrap();
    f.discard_for_chat("chat-1");
    assert!(f.start_recording("chat-1", &target()).unwrap_err().contains("cancelled"));
    let kept = f.start_recording("chat-2", &target()).unwrap();
    assert_eq!(kept.chat_id, "chat-2");
    assert_eq!(f.recorder.deps.children.len(), 1, "another chat's recording still starts");
    assert_eq!(f.recorder.list().iter().map(|info| info.chat_id.as_str()).collect::<Vec<_>>(), vec!["chat-2"]);
    f.discard_for_chat("chat-2");
    assert!(f.recorder.list().is_empty());

    f.recorder.begin_pending_start("chat-3", "local", UDID).unwrap();
    f.stop_all(false);
    assert!(f.start_recording("chat-3", &target()).unwrap_err().contains("cancelled"));
    assert_eq!(f.recorder.deps.children.len(), 1, "no recorder starts after quit");
    assert!(f.recorder.list().is_empty());
}

/// ts: screenshots save to the chosen file and can then be revealed
#[test]
fn screenshots_save_and_can_be_revealed() {
    let (mut f, files) = harness(true, "hello", vec!["text/plain"], false);
    let mut offered = String::new();
    let saved = f
        .save_screenshot("local", UDID, ts_now(), |name| {
            offered = name.to_string();
            Ok(Some(PathBuf::from("/Users/me/Downloads/shot.png")))
        })
        .unwrap();
    assert_eq!(offered, "iPhone-17-Pro-2026-10-08-093000.png");
    assert_eq!(saved, DeviceSaveResult::Saved { path: "/Users/me/Downloads/shot.png".to_string() });
    assert_eq!(files.borrow().get(Path::new("/Users/me/Downloads/shot.png")).unwrap(), &vec![0x89, 0x50, 0x4e, 0x47]);
    assert!(f.is_saved_path(Path::new("/Users/me/Downloads/shot.png")));
    assert_eq!(f.save_screenshot("local", UDID, ts_now(), |_| Ok(None)).unwrap(), DeviceSaveResult::Cancelled);
}

/// ts: a framed 3D screenshot saves the renderer's image under a distinct name and can be revealed
#[test]
fn framed_3d_screenshot_saves_under_distinct_name() {
    let (mut f, files) = harness(true, "hello", vec!["text/plain"], false);
    let mut offered = String::new();
    let png = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3];
    let saved = f
        .save_framed_screenshot("local", UDID, &png, ts_now(), |name| {
            offered = name.to_string();
            Ok(Some(PathBuf::from("/Users/me/Downloads/framed.png")))
        })
        .unwrap();
    assert_eq!(offered, "iPhone-17-Pro-framed-2026-10-08-093000.png");
    assert_eq!(saved, DeviceSaveResult::Saved { path: "/Users/me/Downloads/framed.png".to_string() });
    assert_eq!(files.borrow().get(Path::new("/Users/me/Downloads/framed.png")).unwrap(), &png);
    assert!(f.is_saved_path(Path::new("/Users/me/Downloads/framed.png")));
    assert_eq!(
        f.save_framed_screenshot("local", UDID, &png, ts_now(), |_| Ok(None)).unwrap(),
        DeviceSaveResult::Cancelled
    );
}

/// ts: quit kills a recorder that ignores SIGINT once its deadline passes, and deletes the recording
#[test]
fn quit_kills_hanging_recorder_on_deadline() {
    let (mut f, files) = harness(true, "hello", vec!["text/plain"], true);
    let rec = f.start_recording("chat-1", &target()).unwrap();
    let _ = f.stop_recording(&rec.id).unwrap();
    assert_eq!(f.recorder.deps.children[0].0.borrow().signals, vec![RecorderSignal::SigInt]);
    f.stop_all(true);
    assert_eq!(f.recorder.deps.children[0].0.borrow().signals, vec![RecorderSignal::SigInt, RecorderSignal::SigKill]);
    assert!(f.recorder.list().is_empty());
    assert!(files.borrow().is_empty());
}
