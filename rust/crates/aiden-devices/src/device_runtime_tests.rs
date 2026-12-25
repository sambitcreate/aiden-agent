//! Production ports and the actions that can destroy data, against fake binaries on a private PATH.
//! No real `xcrun`, `adb`, `emulator`, `ssh` or `node` runs here.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

#[derive(Default)]
struct ScriptedHost {
    adb_devices: String,
    path: String,
    commands: Mutex<Vec<(String, Vec<String>)>>,
    killed: Mutex<bool>,
    wipe_fails: bool,
}

impl ScriptedHost {
    fn commands(&self) -> Vec<(String, Vec<String>)> {
        self.commands.lock().unwrap().clone()
    }
}

fn ready() -> HostReady {
    HostReady { node_path: "/fake/node".into(), hub_origin: "http://127.0.0.1:1".into(), ..HostReady::default() }
}

impl LocalDeviceHostPort for ScriptedHost {
    fn platform_availability(&self, platform: DevicePlatform) -> DevicePlatformAvailability {
        DevicePlatformAvailability { platform, available: platform == DevicePlatform::Android, reason: None }
    }
    fn hub_installed(&self) -> bool {
        true
    }
    fn agent_installed(&self) -> bool {
        false
    }
    fn current(&self) -> Option<HostReady> {
        Some(ready())
    }
    fn ensure_ready(
        &self,
        _allow_install: bool,
        _on_phase: &mut dyn FnMut(DeviceHostStatus, Option<&str>),
    ) -> Result<HostReady, HostPortError> {
        Ok(ready())
    }
    fn ensure_agent_ready(&self, _allow_install: bool) -> Result<AgentDeviceReady, HostPortError> {
        Err(HostPortError::ToolsMissing("agent-device".into()))
    }
    fn run(&self, command: &str, args: &[String], _timeout_ms: Option<u64>) -> Result<DeviceCommandResult, String> {
        self.commands.lock().unwrap().push((command.to_string(), args.to_vec()));
        let ok = |stdout: &str| DeviceCommandResult { stdout: stdout.to_string(), stderr: String::new(), code: 0 };
        if command == "emulator" && args.iter().any(|a| a == "-wipe-data") {
            if self.wipe_fails {
                return Ok(DeviceCommandResult { stdout: String::new(), stderr: "ERROR | no disk".into(), code: 1 });
            }
            // Like the real emulator, it runs until it is told to quit.
            for _ in 0..1_000 {
                if *self.killed.lock().unwrap() {
                    break;
                }
                wait_ms(5);
            }
            return Ok(ok(""));
        }
        if args.ends_with(&["emu".to_string(), "kill".to_string()]) {
            *self.killed.lock().unwrap() = true;
        }
        if args.iter().any(|a| a.contains("sys.boot_completed")) {
            return Ok(ok(if self.wipe_fails { "" } else { "1\n" }));
        }
        Ok(ok(if args == ["devices"] { &self.adb_devices } else { "" }))
    }
    fn command_env(&self) -> Option<HashMap<String, String>> {
        Some(HashMap::from([("PATH".to_string(), self.path.clone())]))
    }
    fn stop_agent(&self) {}
    fn stop(&self) {}
}

struct NoNetwork;

impl DeviceFetchPort for NoNetwork {
    fn fetch(&self, _: &str, _: &str, _: Option<&[u8]>, _: u64) -> Result<FetchResponse, String> {
        Err("no network in tests".to_string())
    }
}

struct NoProxy;

impl DeviceProxyFactory for NoProxy {
    fn start(&self, _: HubResolver) -> Result<Box<dyn DeviceProxyHandle>, String> {
        Err("no proxy in tests".to_string())
    }
}

fn android_service(host: Arc<ScriptedHost>, dir: &Path) -> DeviceService {
    let ports = DeviceServicePorts {
        host,
        fetch: Arc::new(NoNetwork),
        peers: None,
        ssh: None,
        start_proxy: Arc::new(NoProxy),
        input: None,
        run_maintenance: None,
        now_ms: Arc::new(|| 0),
    };
    let mut service = DeviceService::new(dir.to_path_buf(), true, ports);
    service.consent.streaming = true;
    service.devices = parse_android_devices(None, "Pixel_8\n", LOCAL_DEVICE_HOST_ID);
    service
}

const TWO_RUNNING: &str = "List of devices attached\nemulator-5554\tdevice\nemulator-5556\tdevice\n";

#[test]
fn erasing_an_avd_never_touches_another_running_emulator() {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(ScriptedHost { adb_devices: TWO_RUNNING.into(), ..Default::default() });
    let mut service = android_service(Arc::clone(&host), dir.path());
    assert_eq!(service.erase_device(LOCAL_DEVICE_HOST_ID, "Pixel_8"), Ok(false));

    let commands = host.commands();
    let wipe = commands.iter().find(|(c, a)| c == "emulator" && a.iter().any(|x| x == "-wipe-data")).unwrap();
    assert!(wipe.1.ends_with(&["-port".to_string(), "5558".to_string()]), "{wipe:?}");
    for (_, args) in &commands {
        assert!(!args.iter().any(|a| a == "emulator-5554" || a == "emulator-5556"), "{args:?}");
        assert!(!args.iter().any(|a| a.contains("/data/media")), "{args:?}");
    }
    assert!(commands.iter().any(|(_, a)| a == &["-s", "emulator-5558", "emu", "kill"]));
}

#[test]
fn a_wipe_that_fails_is_reported_as_not_erased() {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(ScriptedHost { wipe_fails: true, ..Default::default() });
    let mut service = android_service(host, dir.path());
    let error = service.erase_device(LOCAL_DEVICE_HOST_ID, "Pixel_8").unwrap_err();
    assert_eq!(error, "The emulator could not be erased: no disk");
}

#[test]
fn input_that_cannot_be_delivered_is_an_error_not_a_success() {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(ScriptedHost::default());
    let mut service = android_service(Arc::clone(&host), dir.path());
    service.devices.extend(parse_simctl_devices(
        r#"{"devices":{"com.apple.CoreSimulator.SimRuntime.iOS-26-0":[{"udid":"UDID-1","name":"iPhone","state":"Booted","isAvailable":true}]}}"#,
        LOCAL_DEVICE_HOST_ID,
    ));
    assert!(service.send_input_event(LOCAL_DEVICE_HOST_ID, "UDID-1", "home").is_err());
    assert!(service.send_input_event(LOCAL_DEVICE_HOST_ID, "Pixel_8", "rotate").is_err());
    assert!(service.send_input_event(LOCAL_DEVICE_HOST_ID, "Pixel_8", "tap:1;reboot,2").is_err());
    assert!(host.commands().is_empty());
}

fn script(dir: &Path, name: &str, body: &str) {
    let file = dir.join(name);
    fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
}

fn recorder(dir: &Path) -> (ProductionDeviceRecorderPort, Arc<ScriptedHost>) {
    let path = format!("{}:/usr/bin:/bin", dir.display());
    let host = Arc::new(ScriptedHost { path, ..Default::default() });
    let started = monotonic_now();
    let now = Arc::new(move || i64::try_from(started.elapsed().as_millis()).unwrap());
    let port: Arc<dyn LocalDeviceHostPort> = Arc::clone(&host) as _;
    (ProductionDeviceRecorderPort::new(dir.to_path_buf(), port, now), host)
}

#[test]
fn a_stopped_ios_recording_becomes_ready_without_another_call() {
    let dir = tempfile::tempdir().unwrap();
    // Like the real tool, it sets its own SIGINT handler before it writes. A shell `trap` cannot when
    // the tests run from a shell's background job, which starts every process with SIGINT ignored.
    script(
        dir.path(),
        "xcrun",
        r#"exec perl -e '
sub put { open my $out, ">", $ARGV[-1] or die; print $out $_[0]; close $out }
$SIG{INT} = sub { select undef, undef, undef, 0.3; put("finished"); exit 0 };
put("started");
sleep 1 while 1;
' -- "$@""#,
    );
    let (port, _) = recorder(dir.path());
    let info = port.start("chat", LOCAL_DEVICE_HOST_ID, "UDID-1", DevicePlatform::Ios).unwrap();
    let file = dir.path().join("recordings").join(format!("{}.mp4", info.id));
    for _ in 0..200 {
        if file.exists() {
            break;
        }
        wait_ms(10);
    }
    let stopping = port.stop(&info.id, DeviceRecordingStopReason::User).unwrap();
    assert_eq!(stopping.status, crate::shared::DeviceRecordingStatus::Stopping);
    let mut last = port.list();
    for _ in 0..200 {
        if last[0].status == crate::shared::DeviceRecordingStatus::Ready {
            break;
        }
        wait_ms(20);
        last = port.list();
    }
    assert_eq!(last[0].status, crate::shared::DeviceRecordingStatus::Ready, "{last:?}");
    assert_eq!(fs::read_to_string(file).unwrap(), "finished");
    port.terminate_all();
}

#[test]
fn an_android_recording_is_capped_then_stopped_pulled_and_removed_on_the_emulator() {
    let dir = tempfile::tempdir().unwrap();
    script(dir.path(), "adb", &format!("echo \"$@\" > '{}/argv'\nsleep 0.1", dir.path().display()));
    let (port, host) = recorder(dir.path());
    let info = port.start("chat", LOCAL_DEVICE_HOST_ID, "emulator-5554", DevicePlatform::Android).unwrap();
    assert_eq!(info.ends_by - info.started_at, i64::try_from(crate::shared::ANDROID_RECORDING_MAX_MS).unwrap());
    drop(port.stop(&info.id, DeviceRecordingStopReason::User).unwrap());
    let remote = format!("/sdcard/aiden-rec-{}.mp4", info.id);
    let step = |needle: &str| {
        host.commands().iter().any(|(_, a)| a.join(" ").contains(needle) && a.join(" ").contains(&remote))
    };
    for _ in 0..200 {
        if step("rm") {
            break;
        }
        wait_ms(20);
    }
    assert!(step("pkill") && step("pull") && step("rm"), "{:?}", host.commands());
    let argv = fs::read_to_string(dir.path().join("argv")).unwrap();
    assert!(argv.contains("--time-limit") && argv.contains(&remote), "{argv}");
    port.terminate_all();
}

/// A recorder holding one finished or failed recording.
struct HeldRecording {
    info: DeviceRecordingInfo,
    file: PathBuf,
    held: Mutex<bool>,
}

impl DeviceRecorderPort for HeldRecording {
    fn start(&self, _: &str, _: &str, _: &str, _: DevicePlatform) -> Result<DeviceRecordingInfo, String> {
        Err("busy".to_string())
    }
    fn stop(&self, _: &str, _: DeviceRecordingStopReason) -> Result<DeviceRecordingInfo, String> {
        Ok(self.info.clone())
    }
    fn list(&self) -> Vec<DeviceRecordingInfo> {
        if *self.held.lock().unwrap() { vec![self.info.clone()] } else { vec![] }
    }
    fn discard_for_device(&self, _: &str, _: &str) {}
    fn take(&self, id: &str) -> Option<(DeviceRecordingInfo, PathBuf)> {
        (id == self.info.id && std::mem::take(&mut *self.held.lock().unwrap()))
            .then(|| (self.info.clone(), self.file.clone()))
    }
    fn discard(&self, _: &str) {
        *self.held.lock().unwrap() = false;
        drop(fs::remove_file(&self.file));
    }
    fn terminate_all(&self) {}
}

#[test]
fn a_finished_recording_is_moved_where_the_person_chose_or_deleted_on_cancel() {
    use crate::shared::DeviceRecordingStatus as Status;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("recording.mp4");
    let save = |status: Status, destination: Option<&Path>| {
        fs::write(&file, "video").unwrap();
        let info = DeviceRecordingInfo {
            id: "rec-1".to_string(),
            chat_id: "chat".to_string(),
            platform: DevicePlatform::Ios,
            host_id: LOCAL_DEVICE_HOST_ID.to_string(),
            device_id: "UDID-1".to_string(),
            status,
            started_at: 0,
            ends_by: 600_000,
            stopped_at: None,
            reason: None,
            error: (status == Status::Failed).then(|| "The disk is full.".to_string()),
        };
        let recorder = Arc::new(HeldRecording { info, file: file.clone(), held: Mutex::new(true) });
        let mut service = android_service(Arc::default(), dir.path());
        service.set_recorder(Some(recorder));
        let saved = service.save_recording("rec-1", destination);
        (saved, service.recordings().len(), file.exists())
    };
    let chosen = dir.path().join("phone.mp4");
    assert_eq!(
        save(Status::Recording, Some(&chosen)),
        (Err("Stop the recording before saving it.".to_string()), 1, true)
    );
    assert_eq!(save(Status::Ready, None), (Ok(false), 0, false));
    assert!(!chosen.exists());
    assert_eq!(save(Status::Ready, Some(&chosen)), (Ok(true), 0, false));
    assert_eq!(fs::read_to_string(&chosen).unwrap(), "video");
    assert_eq!(save(Status::Failed, Some(&chosen)), (Err("The disk is full.".to_string()), 0, false));
    let (saved, _, left) = save(Status::Ready, Some(&dir.path().join("missing/phone.mp4")));
    assert!(saved.is_err() && !left, "a recording that cannot be written is not left behind");
}

fn run_sh(script: &str, options: &DeviceCommandOptions) -> DeviceCommandResult {
    SystemProcessRunner.run("/bin/sh", &["-c".to_string(), script.to_string()], options).unwrap()
}

#[test]
fn commands_time_out_receive_their_input_and_report_a_missing_binary() {
    let started = monotonic_now();
    let held = run_sh("echo early; sleep 30", &DeviceCommandOptions { timeout_ms: Some(200), ..Default::default() });
    assert_eq!((held.code, held.stdout.as_str()), (124, "early\n"));
    assert!(started.elapsed() < Duration::from_secs(10));

    let input = "x".repeat(200_000);
    let echoed = run_sh("cat", &DeviceCommandOptions { stdin: Some(input.clone()), ..Default::default() });
    assert_eq!((echoed.code, echoed.stdout.len()), (0, input.len()));

    let env = HashMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]);
    let only = run_sh("echo \"${HOME:-unset}\"", &DeviceCommandOptions { env: Some(env), ..Default::default() });
    assert_eq!(only.stdout, "unset\n");

    let missing = SystemProcessRunner.run("/nonexistent/xcrun", &[], &DeviceCommandOptions::default()).unwrap();
    assert_eq!(missing.code, 127);
}

/// Answers `ssh -G` with fixed output.
struct SshConfig(&'static str);

impl DeviceProcessRunner for SshConfig {
    fn run(&self, command: &str, args: &[String], _: &DeviceCommandOptions) -> Result<DeviceCommandResult, String> {
        assert_eq!((command, args[0].as_str(), args[args.len() - 2].as_str()), ("ssh", "-G", "--"));
        Ok(DeviceCommandResult { stdout: self.0.to_string(), stderr: String::new(), code: 0 })
    }
}

#[test]
fn an_ssh_target_is_this_mac_only_when_it_reaches_it_directly() {
    let local = |output: &'static str| {
        let port = ProductionSshPort { runner: Arc::new(SshConfig(output)) };
        port.is_local_target(&SshDeviceHostConfig {
            id: "ssh-abcdef".to_string(),
            label: "Mini".to_string(),
            target: "mini".to_string(),
            identity_file: None,
            port: None,
        })
    };
    assert!(local("hostname 127.0.0.1\nport 22\n"));
    assert!(local("hostname localhost\nport 22\n"));
    // A forwarded port or a jump host leads to another machine.
    assert!(!local("hostname 127.0.0.1\nport 2222\n"));
    assert!(!local("hostname 127.0.0.1\nport 22\nproxyjump bastion\n"));
    // TEST-NET-1 is never this Mac's.
    assert!(!local("hostname 192.0.2.7\nport 22\n"));
}

/// Serves `reply` once on loopback, then holds the connection open for `hold_ms`.
fn serve_once(reply: &'static [u8], hold_ms: u64) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/x?y=1", listener.local_addr().unwrap().port());
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0u8; 4096];
        assert!(stream.read(&mut request).unwrap() > 0);
        stream.write_all(reply).unwrap();
        wait_ms(hold_ms);
    });
    url
}

#[test]
fn hub_replies_are_dechunked_and_end_without_waiting_for_the_connection_to_close() {
    let url = serve_once(
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n7\r\n{\"ok\":t\r\n4\r\nrue}\r\n0\r\n\r\n",
        5_000,
    );
    let started = monotonic_now();
    let reply = simple_http_request("GET", &url, None, None, 10_000).unwrap();
    assert_eq!(reply.json(), Some(json!({ "ok": true })));
    assert!(started.elapsed() < Duration::from_secs(3));

    let cut = serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc", 0);
    assert!(simple_http_request("GET", &cut, None, None, 5_000).is_err(), "a cut-off body is not an answer");
    assert!(simple_http_request("GET", "http://example.com/", None, None, 100).is_err());
}

#[test]
fn an_endless_event_feed_is_read_for_a_moment_and_parsed() {
    let url = serve_once(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {\"events\":[{\"id\":1,\"kind\":\"app\",\"summary\":\"Launched Maps\"}]}\n\ndata: {\"event\":{\"id\":2,\"kind\":\"\",\"msg\":\"tap\"}}\n\n",
        5_000,
    );
    let reply = loopback_request("GET", &url, None, None, 300, true).unwrap();
    assert_eq!(parse_event_feed(&reply.text()).unwrap(), ["app  Launched Maps", "tap"]);
    let logcat = "event: logs\ndata: {\"lines\":[{\"line\":\"I Tag: hi\",\"at\":\"\"}]}\n\n";
    assert_eq!(parse_event_feed(logcat).unwrap(), ["I Tag: hi"]);
    assert!(parse_event_feed("data: {\"error\":\"adb died\"}\n\n").unwrap_err().contains("adb died"));
}

#[test]
fn only_the_recorded_agent_daemon_is_ever_signalled() {
    let dir = tempfile::tempdir().unwrap();
    let env = HashMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]);
    let deps = Arc::new(crate::local_device_host::SystemLocalDeviceHostDeps {
        base_dir: dir.path().to_path_buf(),
        platform: "darwin".to_string(),
        env,
        now_ms: Arc::new(|| 0),
    });
    let host = crate::local_device_host::LocalDeviceHost::new(
        Arc::clone(&deps) as Arc<dyn crate::local_device_host::LocalDeviceHostDeps>
    );
    let daemon = dir.path().join("tools").join(AGENT_DEVICE.name).join("1.0.0/dist/src/internal/daemon.js");
    let stranger = dir.path().join("elsewhere/dist/src/daemon.js");
    for file in [&daemon, &stranger] {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "while [ -e \"$0\" ]; do sleep 0.1; done").unwrap();
    }
    fs::create_dir_all(dir.path().join("agent-state")).unwrap();
    let record = |pid: u32, started: Option<&str>| {
        let state = json!({ "pid": pid, "processStartTime": started, "httpPort": 1, "token": "t" });
        fs::write(dir.path().join("agent-state/daemon.json"), state.to_string()).unwrap();
    };
    let survives = |script: &Path, started: Option<&str>| {
        let mut child = Command::new("/bin/sh").arg(script).spawn().unwrap();
        let lstart =
            crate::local_device_host::LocalDeviceHostDeps::read_process_field(deps.as_ref(), child.id(), "lstart")
                .unwrap();
        record(child.id(), started.or(Some(lstart.as_str())).filter(|s| !s.is_empty()));
        host.terminate_recorded_daemon();
        wait_ms(300);
        let alive = child.try_wait().unwrap().is_none();
        drop(child.kill());
        drop(child.wait());
        alive
    };
    assert!(survives(&stranger, None), "another process is left alone");
    assert!(survives(&daemon, Some("Thu Jan  1 00:00:00 1970")), "a reused pid is left alone");
    assert!(survives(&daemon, Some("")), "a record without a start time is left alone");
    assert!(!survives(&daemon, None), "the recorded daemon ends");
}

#[test]
fn stopping_an_ssh_host_nobody_connected_to_never_runs_ssh() {
    struct Forbidden;
    impl DeviceProcessRunner for Forbidden {
        fn run(&self, c: &str, a: &[String], _: &DeviceCommandOptions) -> Result<DeviceCommandResult, String> {
            panic!("{c} {a:?} must not run")
        }
    }
    let config = SshDeviceHostConfig {
        id: "ssh-1".into(),
        label: "Mini".into(),
        target: "mini.invalid".into(),
        port: None,
        identity_file: None,
    };
    let host = ProductionSshPort { runner: Arc::new(Forbidden) }.create(&config);
    host.stop_agent();
    host.stop();
    assert!(host.current().is_none());
}

#[test]
fn the_agent_token_file_is_owner_only() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("agent.json");
    fs::write(&file, "old").unwrap();
    write_private_file(&file, b"secret").unwrap();
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}
