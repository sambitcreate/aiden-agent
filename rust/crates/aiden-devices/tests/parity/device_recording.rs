//! port-of: main/services/devices/device-recording.test.ts

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use aiden_devices::device_actions::DeviceActionCommand;
use aiden_devices::device_recording::{
    ChildExit, DeviceRecorder, DeviceRecorderDeps, DeviceRecordingRemote, DeviceRecordingStart, RecorderChild,
    RecorderSignal,
};
use aiden_devices::shared::{DevicePlatform, DeviceRecordingInfo, DeviceRecordingStatus, DeviceRecordingStopReason};

const UDID: &str = "5C1E4B7A-0000-4000-8000-000000000001";

struct SharedChildState {
    exit: Option<ChildExit>,
    signals: Vec<RecorderSignal>,
    hang_on_sigint: bool,
    file: PathBuf,
    files: Rc<RefCell<HashMap<PathBuf, u64>>>,
}

#[derive(Clone)]
struct FakeChildHandle(Rc<RefCell<SharedChildState>>);

impl FakeChildHandle {
    fn signals(&self) -> Vec<RecorderSignal> {
        self.0.borrow().signals.clone()
    }
    fn exit(&self, code: Option<i32>, signal: Option<RecorderSignal>) {
        self.0.borrow_mut().exit = Some(ChildExit { code, signal });
    }
}

struct FakeChild(FakeChildHandle);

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
        if signal == RecorderSignal::SigInt {
            let f = st.file.clone();
            st.files.borrow_mut().insert(f, 2048);
            st.exit = Some(ChildExit { code: Some(0), signal: None });
        } else {
            st.exit = Some(ChildExit { code: None, signal: Some(RecorderSignal::SigKill) });
        }
    }
}

struct FakeDeps {
    now: i64,
    next_id: usize,
    hang_on_sigint: bool,
    fail_spawn: bool,
    files: Rc<RefCell<HashMap<PathBuf, u64>>>,
    removed: Vec<PathBuf>,
    spawned: Vec<(String, Vec<String>, FakeChildHandle)>,
}

impl FakeDeps {
    fn new(hang_on_sigint: bool) -> Self {
        Self {
            now: 1_000,
            next_id: 0,
            hang_on_sigint,
            fail_spawn: false,
            files: Rc::new(RefCell::new(HashMap::new())),
            removed: Vec::new(),
            spawned: Vec::new(),
        }
    }
}

impl DeviceRecorderDeps for FakeDeps {
    fn spawn(
        &mut self,
        command: &str,
        args: &[String],
        _env: Option<&HashMap<String, String>>,
    ) -> Result<Box<dyn RecorderChild>, String> {
        if self.fail_spawn {
            return Err("spawn xcrun ENOENT".to_string());
        }
        let file = PathBuf::from(args.last().cloned().unwrap_or_default());
        let handle = FakeChildHandle(Rc::new(RefCell::new(SharedChildState {
            exit: None,
            signals: Vec::new(),
            hang_on_sigint: self.hang_on_sigint,
            file,
            files: Rc::clone(&self.files),
        })));
        self.spawned.push((command.to_string(), args.to_vec(), handle.clone()));
        Ok(Box::new(FakeChild(handle)))
    }
    fn temp_dir(&mut self) -> Result<PathBuf, String> {
        Ok(PathBuf::from("/private/recordings"))
    }
    fn file_size(&self, file: &Path) -> Option<u64> {
        self.files.borrow().get(file).copied()
    }
    fn remove_file(&mut self, file: &Path) {
        self.removed.push(file.to_path_buf());
        self.files.borrow_mut().remove(file);
    }
    fn new_id(&mut self) -> String {
        self.next_id += 1;
        format!("recording-{:04}", self.next_id)
    }
    fn now_ms(&self) -> i64 {
        self.now
    }
}

fn start_ios(
    rec: &mut DeviceRecorder<FakeDeps>,
    chat_id: &str,
    device_id: &str,
) -> Result<DeviceRecordingInfo, String> {
    let udid = device_id.to_string();
    rec.start(DeviceRecordingStart {
        chat_id: chat_id.to_string(),
        platform: DevicePlatform::Ios,
        host_id: "local".to_string(),
        device_id: device_id.to_string(),
        command: Box::new(move |file, _id| {
            DeviceActionCommand::new(
                "xcrun",
                vec![
                    "simctl".to_string(),
                    "io".to_string(),
                    udid,
                    "recordVideo".to_string(),
                    "--codec=h264".to_string(),
                    file.to_string_lossy().to_string(),
                ],
            )
        }),
        env: None,
        max_duration_ms: None,
        remote: None,
    })
}

/// ts: a recording starts one supervised child and stops with SIGINT into a finished file
#[test]
fn recording_starts_and_stops_with_sigint() {
    let mut rec = DeviceRecorder::new(FakeDeps::new(false));
    let changes: Rc<RefCell<Vec<Vec<DeviceRecordingInfo>>>> = Rc::new(RefCell::new(Vec::new()));
    let c = Rc::clone(&changes);
    rec.on_change(move |list| c.borrow_mut().push(list.to_vec()));

    let started = start_ios(&mut rec, "chat-1", UDID).unwrap();
    assert_eq!(started.status, DeviceRecordingStatus::Recording);
    assert_eq!(started.ends_by, started.started_at + 600_000);
    assert_eq!(rec.deps.spawned.len(), 1);
    assert_eq!(rec.deps.spawned[0].1.last().map(String::as_str), Some("/private/recordings/recording-0001.mp4"));
    assert!(start_ios(&mut rec, "chat-1", UDID).unwrap_err().contains("already being recorded"));

    rec.deps.now += 5_000;
    let stopped = rec.stop(&started.id, DeviceRecordingStopReason::User).unwrap();
    assert_eq!(rec.deps.spawned[0].2.signals(), vec![RecorderSignal::SigInt]);
    assert_eq!(stopped.status, DeviceRecordingStatus::Ready);
    assert_eq!(stopped.reason, Some(DeviceRecordingStopReason::User));
    assert_eq!(stopped.stopped_at, Some(started.started_at + 5_000));
    assert_eq!(rec.pending_timer_count(), 0);
    assert!(changes.borrow().iter().any(|l| l.first().map(|i| i.status) == Some(DeviceRecordingStatus::Stopping)));

    let (_, file) = rec.take(&started.id).unwrap();
    assert_eq!(file, PathBuf::from("/private/recordings/recording-0001.mp4"));
    assert!(rec.list().is_empty());
    assert_eq!(start_ios(&mut rec, "chat-1", UDID).unwrap().status, DeviceRecordingStatus::Recording);
}

/// ts: the duration cap stops a recording by itself
#[test]
fn duration_cap_stops_recording() {
    let mut rec = DeviceRecorder::new(FakeDeps::new(false));
    let started = start_ios(&mut rec, "chat-1", UDID).unwrap();
    rec.deps.now += 599_999;
    rec.tick();
    assert_eq!(rec.get(&started.id).unwrap().status, DeviceRecordingStatus::Recording);
    rec.deps.now += 1;
    rec.tick();
    assert_eq!(rec.deps.spawned[0].2.signals(), vec![RecorderSignal::SigInt]);
    let info = rec.get(&started.id).unwrap();
    assert_eq!(info.status, DeviceRecordingStatus::Ready);
    assert_eq!(info.reason, Some(DeviceRecordingStopReason::MaxDuration));
}

/// ts: a recorder that ignores SIGINT is killed and its recording fails
#[test]
fn recorder_ignoring_sigint_is_killed_and_fails() {
    let mut rec = DeviceRecorder::new(FakeDeps::new(true));
    let started = start_ios(&mut rec, "chat-1", UDID).unwrap();
    let stopping = rec.stop(&started.id, DeviceRecordingStopReason::User).unwrap();
    assert_eq!(stopping.status, DeviceRecordingStatus::Stopping);
    rec.deps.now += 15_000;
    rec.tick();
    let info = rec.get(&started.id).unwrap();
    assert_eq!(rec.deps.spawned[0].2.signals(), vec![RecorderSignal::SigInt, RecorderSignal::SigKill]);
    assert_eq!(info.status, DeviceRecordingStatus::Failed);
    assert!(info.error.as_deref().unwrap().contains("did not finish writing"));
}

/// ts: a recorder that exits by itself settles, and an empty file fails
#[test]
fn recorder_exiting_by_itself_settles_and_empty_fails() {
    let mut rec = DeviceRecorder::new(FakeDeps::new(false));
    let started = start_ios(&mut rec, "chat-1", UDID).unwrap();
    rec.deps.spawned[0].2.exit(Some(1), None);
    rec.tick();
    let info = rec.get(&started.id).unwrap();
    assert_eq!(info.status, DeviceRecordingStatus::Failed);
    assert_eq!(info.reason, Some(DeviceRecordingStopReason::Exited));
    assert!(info.error.as_deref().unwrap().contains("exit code 1"));
    assert!(rec.take(&started.id).is_none());
}

/// ts: a failed recording nobody discarded is deleted with its file after an hour; a ready one waits to be saved
#[test]
fn failed_recording_swept_after_one_hour_ready_waits() {
    let mut rec = DeviceRecorder::new(FakeDeps::new(false));
    let failed = start_ios(&mut rec, "chat-1", UDID).unwrap();
    let failed_file = PathBuf::from(rec.deps.spawned[0].1.last().unwrap());
    rec.deps.files.borrow_mut().insert(failed_file.clone(), 4096);
    rec.deps.spawned[0].2.exit(Some(1), None);
    rec.tick();

    let ready = start_ios(&mut rec, "chat-2", "5C1E4B7A-0000-4000-8000-000000000002").unwrap();
    rec.stop(&ready.id, DeviceRecordingStopReason::User).unwrap();
    assert_eq!(rec.get(&failed.id).unwrap().status, DeviceRecordingStatus::Failed);

    rec.deps.now += 59 * 60_000;
    rec.tick();
    assert_eq!(rec.get(&failed.id).unwrap().status, DeviceRecordingStatus::Failed);

    rec.deps.now += 60_000;
    rec.tick();
    assert!(rec.get(&failed.id).is_none());
    assert!(rec.deps.removed.contains(&failed_file));
    assert!(!rec.deps.files.borrow().contains_key(&failed_file));
    assert_eq!(rec.get(&ready.id).unwrap().status, DeviceRecordingStatus::Ready);
    assert!(rec.take(&ready.id).is_some());
}

/// ts: a failed recording the viewer discards leaves no sweep behind
#[test]
fn discarded_failed_recording_leaves_no_sweep() {
    let mut rec = DeviceRecorder::new(FakeDeps::new(false));
    let started = start_ios(&mut rec, "chat-1", UDID).unwrap();
    rec.deps.spawned[0].2.exit(Some(1), None);
    rec.tick();
    rec.discard(&started.id);
    assert_eq!(rec.pending_timer_count(), 0);
}

/// ts: a child that fails to spawn fails its recording instead of wedging stop and discard
#[test]
fn spawn_failure_fails_recording_without_wedging() {
    let mut deps = FakeDeps::new(false);
    deps.fail_spawn = true;
    let mut rec = DeviceRecorder::new(deps);
    let started = start_ios(&mut rec, "chat-1", UDID).unwrap();
    let info = rec.get(&started.id).unwrap();
    assert_eq!(info.status, DeviceRecordingStatus::Failed);
    assert_eq!(info.reason, Some(DeviceRecordingStopReason::Exited));
    assert!(rec.take(&started.id).is_none());
    let _ = rec.stop(&started.id, DeviceRecordingStopReason::User).unwrap();
    rec.discard_where(|_| true);
    assert!(rec.list().is_empty());
    assert_eq!(rec.pending_timer_count(), 0);
}

/// ts: a recorder binary that cannot be spawned fails its recording on a real child process
#[test]
fn missing_binary_fails_on_real_spawn() {
    struct RealSpawnDeps {
        removed: Vec<PathBuf>,
    }
    impl DeviceRecorderDeps for RealSpawnDeps {
        fn spawn(
            &mut self,
            command: &str,
            args: &[String],
            _env: Option<&HashMap<String, String>>,
        ) -> Result<Box<dyn RecorderChild>, String> {
            std::process::Command::new(command).args(args).spawn().map_err(|e| e.to_string())?;
            unreachable!()
        }
        fn temp_dir(&mut self) -> Result<PathBuf, String> {
            Ok(PathBuf::from("/private/recordings"))
        }
        fn file_size(&self, _file: &Path) -> Option<u64> {
            None
        }
        fn remove_file(&mut self, file: &Path) {
            self.removed.push(file.to_path_buf());
        }
        fn new_id(&mut self) -> String {
            "recording-0001".to_string()
        }
        fn now_ms(&self) -> i64 {
            1_000
        }
    }
    let mut rec = DeviceRecorder::new(RealSpawnDeps { removed: Vec::new() });
    let started = rec
        .start(DeviceRecordingStart {
            chat_id: "chat-1".to_string(),
            platform: DevicePlatform::Ios,
            host_id: "local".to_string(),
            device_id: UDID.to_string(),
            command: Box::new(|file, _| {
                DeviceActionCommand::new(
                    "/nonexistent/aiden-test/xcrun",
                    vec![
                        "simctl".to_string(),
                        "io".to_string(),
                        UDID.to_string(),
                        "recordVideo".to_string(),
                        file.to_string_lossy().to_string(),
                    ],
                )
            }),
            env: None,
            max_duration_ms: None,
            remote: None,
        })
        .unwrap();
    assert_eq!(rec.get(&started.id).unwrap().status, DeviceRecordingStatus::Failed);
    rec.discard_where(|_| true);
    assert!(rec.list().is_empty());
    assert_eq!(rec.deps.removed, vec![PathBuf::from("/private/recordings/recording-0001.mp4")]);
}

struct FakeRemote {
    steps: Rc<RefCell<Vec<String>>>,
    stop_ok: bool,
    collect_ok: bool,
    files: Rc<RefCell<HashMap<PathBuf, u64>>>,
    local_out: Rc<RefCell<Option<PathBuf>>>,
    child_to_exit: Option<FakeChildHandle>,
}

impl DeviceRecordingRemote for FakeRemote {
    fn stop(&mut self) -> Result<(), String> {
        self.steps.borrow_mut().push("stop".to_string());
        if self.stop_ok {
            if let Some(ref c) = self.child_to_exit {
                c.exit(Some(0), None);
            }
            Ok(())
        } else {
            Err("adb: device offline".to_string())
        }
    }
    fn collect(&mut self, local_file: &Path) -> Result<(), String> {
        self.steps.borrow_mut().push("collect".to_string());
        *self.local_out.borrow_mut() = Some(local_file.to_path_buf());
        self.files.borrow_mut().insert(local_file.to_path_buf(), 1234);
        if self.collect_ok { Ok(()) } else { Err("adb: error: failed to copy".to_string()) }
    }
    fn cleanup(&mut self) -> Result<(), String> {
        self.steps.borrow_mut().push("cleanup".to_string());
        Ok(())
    }
}

/// ts: an emulator recording whose pull fails is not offered as a finished file
#[test]
fn emulator_recording_pull_failure_not_offered() {
    let mut rec = DeviceRecorder::new(FakeDeps::new(false));
    let steps = Rc::new(RefCell::new(Vec::new()));
    let local_out = Rc::new(RefCell::new(None));
    let files = Rc::clone(&rec.deps.files);
    // Start with a remote that exits child on stop via hang_on_sigint=false + manual exit in stop
    let started = rec
        .start(DeviceRecordingStart {
            chat_id: "chat-1".to_string(),
            platform: DevicePlatform::Android,
            host_id: "local".to_string(),
            device_id: "emulator-5554".to_string(),
            command: Box::new(|_f, id| {
                DeviceActionCommand::new(
                    "adb",
                    vec![
                        "-s".to_string(),
                        "emulator-5554".to_string(),
                        "shell".to_string(),
                        "screenrecord".to_string(),
                        format!("/sdcard/aiden-rec-{id}.mp4"),
                    ],
                )
            }),
            env: None,
            max_duration_ms: None,
            remote: Some(Box::new(FakeRemote {
                steps: Rc::clone(&steps),
                stop_ok: true,
                collect_ok: false,
                files,
                local_out: Rc::clone(&local_out),
                child_to_exit: None,
            })),
        })
        .unwrap();
    let _ = rec.stop(&started.id, DeviceRecordingStopReason::User).unwrap();
    rec.deps.spawned[0].2.exit(Some(0), None);
    rec.tick();
    let stopped = rec.get(&started.id).unwrap();
    assert_eq!(stopped.status, DeviceRecordingStatus::Failed);
    assert!(stopped.error.as_deref().unwrap().contains("could not be copied from the emulator"));
    assert!(rec.take(&started.id).is_none());
    let local = local_out.borrow().clone().unwrap();
    assert!(!rec.deps.files.borrow().contains_key(&local));
    assert_eq!(*steps.borrow(), vec!["stop", "collect", "cleanup"]);
}

/// ts: an emulator recording whose on-device stop was never confirmed fails instead of saving an unfinished file
#[test]
fn emulator_recording_unconfirmed_stop_fails() {
    let mut rec = DeviceRecorder::new(FakeDeps::new(false));
    let steps = Rc::new(RefCell::new(Vec::new()));
    let local_out = Rc::new(RefCell::new(None));
    let files = Rc::clone(&rec.deps.files);
    let started = rec
        .start(DeviceRecordingStart {
            chat_id: "chat-1".to_string(),
            platform: DevicePlatform::Android,
            host_id: "local".to_string(),
            device_id: "emulator-5554".to_string(),
            command: Box::new(|_f, id| {
                DeviceActionCommand::new(
                    "adb",
                    vec![
                        "-s".to_string(),
                        "emulator-5554".to_string(),
                        "shell".to_string(),
                        "screenrecord".to_string(),
                        format!("/sdcard/aiden-rec-{id}.mp4"),
                    ],
                )
            }),
            env: None,
            max_duration_ms: None,
            remote: Some(Box::new(FakeRemote {
                steps: Rc::clone(&steps),
                stop_ok: false,
                collect_ok: true,
                files,
                local_out: Rc::clone(&local_out),
                child_to_exit: None,
            })),
        })
        .unwrap();
    let stopped = rec.stop(&started.id, DeviceRecordingStopReason::User).unwrap();
    assert_eq!(rec.deps.spawned[0].2.signals(), vec![RecorderSignal::SigInt]);
    assert_eq!(stopped.status, DeviceRecordingStatus::Failed);
    assert!(stopped.error.as_deref().unwrap().contains("did not finish writing"));
    assert!(rec.take(&started.id).is_none());
    assert!(local_out.borrow().is_none());
    assert!(steps.borrow().contains(&"cleanup".to_string()));
}

/// ts: a start still preparing its temp file when its chat is discarded never spawns a recorder
#[test]
fn pending_start_cancelled_on_discard_never_spawns() {
    let mut rec = DeviceRecorder::new(FakeDeps::new(false));
    rec.begin_pending_start("chat-1", "local", UDID).unwrap();
    rec.begin_pending_start("chat-2", "local", "5C1E4B7A-0000-4000-8000-000000000002").unwrap();
    rec.discard_where(|info| info.chat_id == "chat-1");
    assert!(start_ios(&mut rec, "chat-1", UDID).unwrap_err().contains("cancelled"));
    let other = start_ios(&mut rec, "chat-2", "5C1E4B7A-0000-4000-8000-000000000002").unwrap();
    assert_eq!(other.status, DeviceRecordingStatus::Recording);
    assert_eq!(rec.deps.spawned.len(), 1);
    assert_eq!(rec.list().iter().map(|i| i.chat_id.as_str()).collect::<Vec<_>>(), vec!["chat-2"]);
    assert_eq!(start_ios(&mut rec, "chat-3", UDID).unwrap().status, DeviceRecordingStatus::Recording);
    rec.discard_where(|_| true);
    assert_eq!(rec.pending_timer_count(), 0);
}

/// ts: discarding stops a running recorder and deletes its file, by id or by chat
#[test]
fn discarding_stops_and_deletes_by_id_or_chat() {
    let mut rec = DeviceRecorder::new(FakeDeps::new(false));
    let first = start_ios(&mut rec, "chat-1", UDID).unwrap();
    let second = start_ios(&mut rec, "chat-2", "5C1E4B7A-0000-4000-8000-000000000002").unwrap();
    rec.discard_where(|info| info.chat_id == "chat-1");
    assert_eq!(rec.deps.spawned[0].2.signals(), vec![RecorderSignal::SigInt]);
    assert_eq!(rec.deps.removed, vec![PathBuf::from("/private/recordings/recording-0001.mp4")]);
    assert_eq!(rec.list().iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec![second.id.as_str()]);
    rec.discard(&second.id);
    assert!(rec.get(&first.id).is_none());
    assert!(rec.list().is_empty());
    assert_eq!(rec.deps.removed.len(), 2);
    assert_eq!(rec.pending_timer_count(), 0);
}

/// ts: quit's deadline force-kills recorders still stopping, deletes their files, and skips the device pull
#[test]
fn quit_deadline_force_kills_and_skips_pull() {
    let mut rec = DeviceRecorder::new(FakeDeps::new(true));
    let ios = start_ios(&mut rec, "chat-1", UDID).unwrap();
    let steps = Rc::new(RefCell::new(Vec::new()));
    let local_out = Rc::new(RefCell::new(None));
    let files = Rc::clone(&rec.deps.files);
    let _android = rec
        .start(DeviceRecordingStart {
            chat_id: "chat-2".to_string(),
            platform: DevicePlatform::Android,
            host_id: "local".to_string(),
            device_id: "emulator-5554".to_string(),
            command: Box::new(|_f, id| {
                DeviceActionCommand::new(
                    "adb",
                    vec![
                        "-s".to_string(),
                        "emulator-5554".to_string(),
                        "shell".to_string(),
                        "screenrecord".to_string(),
                        format!("/sdcard/aiden-rec-{id}.mp4"),
                    ],
                )
            }),
            env: None,
            max_duration_ms: None,
            remote: Some(Box::new(FakeRemote {
                steps: Rc::clone(&steps),
                stop_ok: true,
                collect_ok: true,
                files,
                local_out,
                child_to_exit: None,
            })),
        })
        .unwrap();

    let _ = rec.stop(&ios.id, DeviceRecordingStopReason::User).unwrap();
    assert_eq!(rec.get(&ios.id).unwrap().status, DeviceRecordingStatus::Stopping);

    rec.terminate();
    rec.discard_where(|_| true);

    assert_eq!(rec.deps.spawned[0].2.signals(), vec![RecorderSignal::SigInt, RecorderSignal::SigKill]);
    assert_eq!(rec.deps.spawned[1].2.signals(), vec![RecorderSignal::SigKill]);
    assert!(!steps.borrow().contains(&"collect".to_string()));
    assert!(steps.borrow().contains(&"cleanup".to_string()));
    assert!(rec.list().is_empty());
    assert_eq!(rec.pending_timer_count(), 0);
}
