/// SIGTERM, then SIGKILL when the child is still there after a second.
fn stop_child(child: &mut Child) {
    signal_pid(child.id(), rustix::process::Signal::TERM);
    for _ in 0..40 {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        wait_ms(25);
    }
    let _ignored = child.kill();
    let _ignored = child.wait();
}

#[derive(Default)]
struct ProductionFetch;

const MAX_HUB_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

fn simple_http_request(
    method: &str,
    url: &str,
    content_type: Option<&str>,
    body: Option<&[u8]>,
    timeout_ms: u64,
) -> Result<FetchResponse, String> {
    loopback_request(method, url, content_type, body, timeout_ms, false)
}

/// One loopback HTTP/1.1 request, bounded in time and size. With `feed`, running out of time after
/// the response began is the normal end: what arrived so far is the answer.
fn loopback_request(
    method: &str,
    url: &str,
    content_type: Option<&str>,
    body: Option<&[u8]>,
    timeout_ms: u64,
    feed: bool,
) -> Result<FetchResponse, String> {
    let parsed = Url::parse(url).map_err(|e| e.to_string())?;
    let host = parsed.host_str().ok_or_else(|| "missing host".to_string())?;
    if parsed.scheme() != "http" || !matches!(host, "127.0.0.1" | "localhost") {
        return Err("only loopback HTTP is supported".to_string());
    }
    let port = parsed.port().unwrap_or(80);
    let path = &parsed[url::Position::BeforePath..url::Position::AfterQuery];
    let deadline = monotonic_now() + Duration::from_millis(timeout_ms.max(1));
    let address = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, port));
    let mut stream =
        TcpStream::connect_timeout(&address, Duration::from_millis(timeout_ms.max(1))).map_err(|e| e.to_string())?;
    drop(stream.set_write_timeout(Some(Duration::from_millis(timeout_ms.max(1)))));
    let body = body.unwrap_or(&[]);
    let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n");
    if let Some(ct) = content_type {
        request.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    if method != "GET" || !body.is_empty() {
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).map_err(|e| e.to_string())?;
    stream.write_all(body).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let left = deadline.saturating_duration_since(monotonic_now());
        if left.is_zero() {
            if feed {
                break;
            }
            return Err("The device hub did not answer in time.".to_string());
        }
        drop(stream.set_read_timeout(Some(left)));
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => raw.extend_from_slice(&chunk[..read]),
            Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.to_string()),
        }
        if raw.len() > MAX_HUB_RESPONSE_BYTES {
            return Err("The device hub's answer was too large.".to_string());
        }
        if !feed && response_complete(&raw) {
            break;
        }
    }
    parse_http_response(&raw, feed)
}

struct ResponseHead {
    body_at: usize,
    status: u16,
    content_type: Option<String>,
    content_length: Option<usize>,
    chunked: bool,
}

fn parse_response_head(raw: &[u8]) -> Option<ResponseHead> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let mut lines = head.split("\r\n");
    let status = lines.next()?.split_whitespace().nth(1)?.parse::<u16>().ok()?;
    let mut parsed =
        ResponseHead { body_at: split + 4, status, content_type: None, content_length: None, chunked: false };
    for (name, value) in lines.filter_map(|line| line.split_once(':')) {
        match name.trim().to_ascii_lowercase().as_str() {
            "content-type" => parsed.content_type = Some(value.trim().to_string()),
            "content-length" => parsed.content_length = value.trim().parse().ok(),
            "transfer-encoding" => parsed.chunked = value.to_ascii_lowercase().contains("chunked"),
            _ => {}
        }
    }
    Some(parsed)
}

/// Whether the whole body is here, so a hub that keeps the connection open does not cost the timeout.
fn response_complete(raw: &[u8]) -> bool {
    parse_response_head(raw).is_some_and(|head| {
        let body = &raw[head.body_at..];
        if head.chunked { body.ends_with(b"0\r\n\r\n") && decode_chunked(body).1 }
        else { head.content_length.is_some_and(|length| body.len() >= length) }
    })
}

/// The decoded body so far, and whether the last chunk arrived.
pub fn decode_chunked(mut body: &[u8]) -> (Vec<u8>, bool) {
    let mut decoded = Vec::with_capacity(body.len());
    while let Some(line_end) = body.windows(2).position(|w| w == b"\r\n") {
        let line = String::from_utf8_lossy(&body[..line_end]).to_string();
        let Ok(size) = usize::from_str_radix(line.split(';').next().unwrap_or_default().trim(), 16) else {
            return (decoded, false);
        };
        body = &body[line_end + 2..];
        if size == 0 {
            return (decoded, true);
        }
        if body.len() < size {
            decoded.extend_from_slice(body);
            return (decoded, false);
        }
        decoded.extend_from_slice(&body[..size]);
        body = body.get(size + 2..).unwrap_or_default();
    }
    (decoded, false)
}

fn parse_http_response(raw: &[u8], feed: bool) -> Result<FetchResponse, String> {
    let head = parse_response_head(raw).ok_or_else(|| "The device hub sent an invalid HTTP response.".to_string())?;
    let payload = &raw[head.body_at..];
    let (body, whole) = if head.chunked {
        decode_chunked(payload)
    } else if let Some(length) = head.content_length {
        (payload[..payload.len().min(length)].to_vec(), payload.len() >= length)
    } else {
        (payload.to_vec(), true)
    };
    if !whole && !feed {
        return Err("The device hub closed the connection early.".to_string());
    }
    let ok = (200..300).contains(&head.status);
    Ok(FetchResponse { ok, status: head.status, content_type: head.content_type, body })
}

impl DeviceFetchPort for ProductionFetch {
    fn fetch(
        &self,
        method: &str,
        url: &str,
        body: Option<&[u8]>,
        timeout_ms: u64,
    ) -> Result<FetchResponse, String> {
        let content_type = if method == "POST" { Some("application/json") } else { None };
        simple_http_request(method, url, content_type, body, timeout_ms)
    }

    fn fetch_feed(&self, url: &str, window_ms: u64) -> Result<FetchResponse, String> {
        loopback_request("GET", url, None, None, window_ms, true)
    }
}

struct ProductionProxyHandle {
    server: DeviceHubProxyServer,
}

impl DeviceProxyHandle for ProductionProxyHandle {
    fn mint_grant(&mut self, now_ms: i64) -> DeviceStreamGrant {
        self.server.mint_grant(now_ms)
    }
    fn close_host(&mut self, host_id: &str) {
        self.server.close_host(host_id);
    }
    fn close(&mut self) {
        self.server.close();
    }
}

struct ProductionProxyFactory {
    allowed_origins: Vec<String>,
    now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl DeviceProxyFactory for ProductionProxyFactory {
    fn start(
        &self,
        resolve_hub: Arc<dyn Fn(&str) -> Option<String> + Send + Sync>,
    ) -> Result<Box<dyn DeviceProxyHandle>, String> {
        let resolver = Arc::new(move |host_id: &str| resolve_hub(host_id).map(ProxyHubTarget::from_origin));
        let server = DeviceHubProxyServer::start(
            resolver,
            self.allowed_origins.clone(),
            BTreeMap::new(),
            Arc::clone(&self.now_ms),
        )?;
        Ok(Box::new(ProductionProxyHandle { server }))
    }
}

struct SystemRecorderChild {
    child: Mutex<Child>,
    exited: Mutex<Option<ChildExit>>,
}

impl RecorderChild for SystemRecorderChild {
    fn exit_status(&self) -> Option<ChildExit> {
        if let Ok(guard) = self.exited.lock()
            && let Some(exit) = *guard
        {
            return Some(exit);
        }
        if let Ok(mut child) = self.child.lock()
            && let Ok(Some(status)) = child.try_wait()
        {
            let exit = ChildExit { code: status.code(), signal: None };
            if let Ok(mut guard) = self.exited.lock() {
                *guard = Some(exit);
            }
            return Some(exit);
        }
        None
    }

    fn kill(&mut self, signal: RecorderSignal) {
        if let Ok(mut child) = self.child.lock() {
            match signal {
                RecorderSignal::SigInt => {
                    let pid = child.id();
                    signal_pid(pid, rustix::process::Signal::INT);
                }
                RecorderSignal::SigKill => {
                    let _ignored = child.kill();
                }
            }
        }
    }
}

struct SystemRecorderDeps {
    recordings_dir: PathBuf,
    now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl DeviceRecorderDeps for SystemRecorderDeps {
    fn spawn(
        &mut self,
        command: &str,
        args: &[String],
        env: Option<&HashMap<String, String>>,
    ) -> Result<Box<dyn RecorderChild>, String> {
        let mut cmd = Command::new(command);
        cmd.args(args);
        if let Some(env) = env {
            cmd.env_clear().envs(env);
        }
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let child = aiden_core::spawn_lock::spawn(&mut cmd).map_err(|e| e.to_string())?;
        Ok(Box::new(SystemRecorderChild { child: Mutex::new(child), exited: Mutex::new(None) }))
    }

    fn temp_dir(&mut self) -> Result<PathBuf, String> {
        fs::create_dir_all(&self.recordings_dir).map_err(|e| e.to_string())?;
        Ok(self.recordings_dir.clone())
    }

    fn file_size(&self, file: &Path) -> Option<u64> {
        fs::metadata(file).ok().map(|m| m.len())
    }

    fn remove_file(&mut self, file: &Path) {
        drop(fs::remove_file(file));
    }

    fn new_id(&mut self) -> String {
        uuid::Uuid::new_v4().to_string()
    }

    fn now_ms(&self) -> i64 {
        (self.now_ms)()
    }
}

enum RecorderMsg {
    Start {
        chat_id: String,
        host_id: String,
        device_id: String,
        platform: DevicePlatform,
        reply: std::sync::mpsc::SyncSender<Result<DeviceRecordingInfo, String>>,
    },
    Stop {
        id: String,
        reason: DeviceRecordingStopReason,
        reply: std::sync::mpsc::SyncSender<Result<DeviceRecordingInfo, String>>,
    },
    List {
        reply: std::sync::mpsc::SyncSender<Vec<DeviceRecordingInfo>>,
    },
    DiscardForDevice {
        host_id: String,
        device_id: String,
    },
    Take {
        id: String,
        reply: std::sync::mpsc::SyncSender<Option<(DeviceRecordingInfo, PathBuf)>>,
    },
    Discard {
        id: String,
    },
    TerminateAll {
        reply: std::sync::mpsc::SyncSender<()>,
    },
}

/// How often the recorder checks its children, the duration cap and the stop timeout.
const RECORDER_TICK: Duration = Duration::from_millis(250);

fn recording_start(
    host: &Arc<dyn LocalDeviceHostPort>,
    chat_id: String,
    host_id: String,
    device_id: String,
    platform: DevicePlatform,
) -> DeviceRecordingStart {
    let target = device_id.clone();
    let env = host.command_env();
    if platform == DevicePlatform::Ios {
        return DeviceRecordingStart {
            chat_id,
            platform,
            host_id,
            device_id,
            command: Box::new(move |file, _id| {
                crate::device_actions::device_record_video_command(platform, &target, &file.to_string_lossy())
                    .unwrap_or_else(|_| crate::device_actions::DeviceActionCommand::new("false", Vec::new()))
            }),
            env,
            max_duration_ms: None,
            remote: None,
        };
    }
    let runner = Arc::new(crate::device_features::HostFeatureRunner(Arc::clone(host)));
    let (command, remote) = crate::device_features::android_recording(runner, &target);
    DeviceRecordingStart {
        chat_id,
        platform,
        host_id,
        device_id,
        command,
        env,
        max_duration_ms: Some(crate::shared::ANDROID_RECORDING_MAX_MS),
        remote: Some(remote),
    }
}

struct ProductionDeviceRecorderPort {
    base_dir: PathBuf,
    host: Arc<dyn LocalDeviceHostPort>,
    now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    tx: Mutex<Option<std::sync::mpsc::Sender<RecorderMsg>>>,
}

impl ProductionDeviceRecorderPort {
    fn new(
        base_dir: PathBuf,
        host: Arc<dyn LocalDeviceHostPort>,
        now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self { base_dir, host, now_ms, tx: Mutex::new(None) }
    }

    fn ensure_worker(&self) -> Result<std::sync::mpsc::Sender<RecorderMsg>, String> {
        let mut guard = self.tx.lock().map_err(|_| "recorder lock poisoned".to_string())?;
        if let Some(tx) = guard.as_ref() {
            return Ok(tx.clone());
        }
        let (tx, rx) = std::sync::mpsc::channel::<RecorderMsg>();
        let recordings_dir = self.base_dir.join("recordings");
        let host = Arc::clone(&self.host);
        let now_ms = Arc::clone(&self.now_ms);
        std::thread::Builder::new()
            .name("device-recorder".to_string())
            .spawn(move || {
                let deps = SystemRecorderDeps { recordings_dir, now_ms };
                let mut recorder = DeviceRecorder::new(deps);
                loop {
                    let msg = match rx.recv_timeout(RECORDER_TICK) {
                        Ok(msg) => msg,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            recorder.tick();
                            continue;
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            recorder.terminate();
                            break;
                        }
                    };
                    match msg {
                        RecorderMsg::Start { chat_id, host_id, device_id, platform, reply } => {
                            let input = recording_start(&host, chat_id, host_id, device_id, platform);
                            let _ignored = reply.send(recorder.start(input));
                        }
                        RecorderMsg::Stop { id, reason, reply } => {
                            let _ignored = reply.send(recorder.stop(&id, reason));
                        }
                        RecorderMsg::List { reply } => {
                            recorder.tick();
                            let _ignored = reply.send(recorder.list());
                        }
                        RecorderMsg::DiscardForDevice { host_id, device_id } => {
                            recorder.discard_where(|info| info.host_id == host_id && info.device_id == device_id);
                        }
                        RecorderMsg::Take { id, reply } => {
                            let _ignored = reply.send(recorder.take(&id));
                        }
                        RecorderMsg::Discard { id } => recorder.discard(&id),
                        RecorderMsg::TerminateAll { reply } => {
                            recorder.terminate();
                            let _ignored = reply.send(());
                            break;
                        }
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        *guard = Some(tx.clone());
        Ok(tx)
    }
}

impl DeviceRecorderPort for ProductionDeviceRecorderPort {
    fn start(
        &self,
        chat_id: &str,
        host_id: &str,
        device_id: &str,
        platform: DevicePlatform,
    ) -> Result<DeviceRecordingInfo, String> {
        let tx = self.ensure_worker()?;
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        tx.send(RecorderMsg::Start {
            chat_id: chat_id.to_string(),
            host_id: host_id.to_string(),
            device_id: device_id.to_string(),
            platform,
            reply: reply_tx,
        })
        .map_err(|_| "recorder worker stopped".to_string())?;
        reply_rx.recv().map_err(|_| "recorder worker stopped".to_string())?
    }

    fn stop(&self, id: &str, reason: DeviceRecordingStopReason) -> Result<DeviceRecordingInfo, String> {
        let tx = self.ensure_worker()?;
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        tx.send(RecorderMsg::Stop { id: id.to_string(), reason, reply: reply_tx })
            .map_err(|_| "recorder worker stopped".to_string())?;
        reply_rx.recv().map_err(|_| "recorder worker stopped".to_string())?
    }

    fn list(&self) -> Vec<DeviceRecordingInfo> {
        let Ok(guard) = self.tx.lock() else {
            return Vec::new();
        };
        let Some(tx) = guard.as_ref() else {
            return Vec::new();
        };
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        if tx.send(RecorderMsg::List { reply: reply_tx }).is_err() {
            return Vec::new();
        }
        reply_rx.recv().unwrap_or_default()
    }

    fn discard_for_device(&self, host_id: &str, device_id: &str) {
        if let Ok(guard) = self.tx.lock()
            && let Some(tx) = guard.as_ref()
        {
            let _ignored = tx.send(RecorderMsg::DiscardForDevice {
                host_id: host_id.to_string(),
                device_id: device_id.to_string(),
            });
        }
    }

    fn take(&self, id: &str) -> Option<(DeviceRecordingInfo, PathBuf)> {
        let tx = self.tx.lock().ok()?.clone()?;
        let (reply, taken) = std::sync::mpsc::sync_channel(1);
        tx.send(RecorderMsg::Take { id: id.to_string(), reply }).ok()?;
        taken.recv().ok().flatten()
    }

    fn discard(&self, id: &str) {
        if let Ok(guard) = self.tx.lock()
            && let Some(tx) = guard.as_ref()
        {
            let _ignored = tx.send(RecorderMsg::Discard { id: id.to_string() });
        }
    }

    fn terminate_all(&self) {
        if let Ok(mut guard) = self.tx.lock()
            && let Some(tx) = guard.take()
        {
            // Waited for, so no recorder child outlives the app.
            let (reply, done) = std::sync::mpsc::sync_channel(1);
            if tx.send(RecorderMsg::TerminateAll { reply }).is_ok() {
                let _ignored = done.recv_timeout(Duration::from_secs(5));
            }
        }
    }
}

struct ProductionSshPort {
    runner: Arc<dyn DeviceProcessRunner>,
}

impl DeviceSshPort for ProductionSshPort {
    fn create(&self, config: &SshDeviceHostConfig) -> Arc<dyn SshHostPort> {
        Arc::new(ProductionSshHost {
            config: config.clone(),
            runner: Arc::clone(&self.runner),
            current: Mutex::new(None),
            agent: Mutex::new(None),
            activated: std::sync::atomic::AtomicBool::new(false),
            tools: Mutex::new(None),
            hub_tunnel: Mutex::new(None),
            agent_tunnel: Mutex::new(None),
        })
    }

    fn is_local_target(&self, config: &SshDeviceHostConfig) -> bool {
        let mut deps = SystemSshTargetDeps { runner: &*self.runner, candidates: HashSet::new() };
        crate::local_ssh_target::is_local_ssh_target(
            &config.target,
            config.port,
            config.identity_file.as_deref(),
            &mut deps,
        )
    }
}

/// `defaultLocalSshTargetDeps`: `ssh -G` (which opens no connection) and a bounded name lookup.
struct SystemSshTargetDeps<'a> {
    runner: &'a dyn DeviceProcessRunner,
    /// The addresses the target resolved to.
    candidates: HashSet<String>,
}

impl crate::local_ssh_target::LocalSshTargetDeps for SystemSshTargetDeps<'_> {
    fn ssh_config(&mut self, args: &[String]) -> Option<String> {
        let options = DeviceCommandOptions { timeout_ms: Some(5_000), stdin: None, env: None };
        let result = self.runner.run("ssh", args, &options).ok().filter(|result| result.code == 0)?;
        let config = crate::local_ssh_target::parse_ssh_config_output(&result.stdout);
        self.candidates.extend(config.get("hostname").map(|host| host.trim_matches(['[', ']']).to_string()));
        Some(result.stdout)
    }

    fn lookup(&mut self, hostname: &str) -> Result<Vec<String>, String> {
        use std::net::ToSocketAddrs;
        let (reply, answer) = std::sync::mpsc::channel();
        let name = hostname.to_string();
        std::thread::spawn(move || {
            let found = (name.as_str(), 22).to_socket_addrs().map(|all| all.map(|a| a.ip().to_string()).collect());
            let _ignored = reply.send(found.map_err(|e: std::io::Error| e.to_string()));
        });
        let found: Vec<String> =
            answer.recv_timeout(Duration::from_secs(2)).map_err(|_| "Name lookup timed out.".to_string())??;
        self.candidates.extend(found.iter().cloned());
        Ok(found)
    }

    /// Only an address of this Mac can be bound.
    fn local_addresses(&self) -> HashSet<String> {
        self.candidates
            .iter()
            .filter(|address| {
                address
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| !ip.is_unspecified() && aiden_core::spawn_lock::with_spawn_lock(|| std::net::UdpSocket::bind((ip, 0))).is_ok())
            })
            .cloned()
            .collect()
    }
}

struct ProductionSshHost {
    config: SshDeviceHostConfig,
    runner: Arc<dyn DeviceProcessRunner>,
    current: Mutex<Option<HostReady>>,
    agent: Mutex<Option<AgentDeviceReady>>,
    /// Set once a script started helpers there, so stopping never contacts a host nobody connected to.
    activated: std::sync::atomic::AtomicBool,
    tools: Mutex<Option<DeviceToolVersions>>,
    hub_tunnel: Mutex<Option<Child>>,
    agent_tunnel: Mutex<Option<Child>>,
}

fn close_tunnel(slot: &Mutex<Option<Child>>) {
    if let Ok(mut slot) = slot.lock()
        && let Some(mut child) = slot.take()
    {
        stop_child(&mut child);
    }
}

fn tunnel_open(slot: &Mutex<Option<Child>>) -> bool {
    slot.lock().is_ok_and(|mut slot| slot.as_mut().is_some_and(|child| matches!(child.try_wait(), Ok(None))))
}

impl ProductionSshHost {
    fn run_script(&self, mode: SshDeviceScriptMode, allow_install: bool) -> Result<DeviceCommandResult, String> {
        let script = remote_device_script("aiden", mode, allow_install);
        let args = ssh_script_args(&self.config, &script);
        let mut result = self.runner.run(
            "ssh",
            &args,
            &DeviceCommandOptions {
                // A start may install the pinned helpers there.
                timeout_ms: Some(match mode {
                    SshDeviceScriptMode::Start | SshDeviceScriptMode::AgentStart => 22 * 60_000,
                    SshDeviceScriptMode::Probe => 45_000,
                    _ => 10_000,
                }),
                stdin: None,
                env: None,
            },
        )?;
        if result.code == TIMED_OUT_EXIT {
            result.stderr.push_str("\nThe SSH command timed out.");
        }
        Ok(result)
    }

    /// Forwards one remote loopback port and waits until it answers, retrying with a fresh local
    /// port if another process took it first.
    fn forward(&self, remote_port: u16, route: &str) -> Result<(Child, u16), HostPortError> {
        for _ in 0..3 {
            let local_port = Self::reserve_local_port()
                .ok_or_else(|| HostPortError::Failed("No loopback port was available.".to_string()))?;
            let mut ssh = Command::new("ssh");
            ssh.args(ssh_tunnel_args(&self.config, local_port, remote_port));
            ssh.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            let mut child = aiden_core::spawn_lock::spawn(&mut ssh)
                .map_err(|e| HostPortError::Failed(e.to_string()))?;
            let started = monotonic_now();
            while started.elapsed() < Duration::from_secs(15) && matches!(child.try_wait(), Ok(None)) {
                let url = format!("http://127.0.0.1:{local_port}{route}");
                if simple_http_request("GET", &url, None, None, 2_000).is_ok_and(|r| r.ok) {
                    return Ok((child, local_port));
                }
                wait_ms(100);
            }
            stop_child(&mut child);
        }
        Err(HostPortError::Failed(format!("Could not forward {}'s device hub to this Mac.", self.config.label)))
    }

    fn reserve_local_port() -> Option<u16> {
        let listener = aiden_core::spawn_lock::with_spawn_lock(|| TcpListener::bind("127.0.0.1:0")).ok()?;
        let port = listener.local_addr().ok()?.port();
        drop(listener);
        Some(port)
    }
}

impl SshHostPort for ProductionSshHost {
    fn ensure_ready(
        &self,
        allow_install: bool,
        on_phase: &mut dyn FnMut(DeviceHostStatus, Option<&str>),
    ) -> Result<HostReady, HostPortError> {
        if let Some(ready) = self.current() {
            return Ok(ready);
        }
        on_phase(DeviceHostStatus::Starting, Some("Starting helpers…"));
        self.activated.store(true, std::sync::atomic::Ordering::SeqCst);
        let result = self
            .run_script(SshDeviceScriptMode::Start, allow_install)
            .map_err(HostPortError::Failed)?;
        if result.code != 0 {
            return Err(match classify_ssh_script_failure(&self.config.label, result.code, &result.stderr) {
                crate::ssh_device_host::SshHostError::MissingTool(tool) => HostPortError::ToolsMissing(tool),
                other => HostPortError::Failed(other.to_string()),
            });
        }
        let parsed = parse_ssh_start_output(&result.stdout).map_err(|e| HostPortError::Failed(e.to_string()))?;
        if let Some(tools) = parsed.tools.clone()
            && let Ok(mut guard) = self.tools.lock()
        {
            *guard = Some(tools);
        }
        let (child, local_port) = self.forward(parsed.hub_port, "/readyz")?;
        close_tunnel(&self.hub_tunnel);
        if let Ok(mut guard) = self.hub_tunnel.lock() {
            *guard = Some(child);
        }
        let ready = HostReady {
            node_path: parsed.node_path,
            hub_origin: format!("http://127.0.0.1:{local_port}"),
            helpers: DeviceHostHelpers::default(),
        };
        if let Ok(mut guard) = self.current.lock() {
            *guard = Some(ready.clone());
        }
        Ok(ready)
    }

    fn ensure_agent_ready(
        &self,
        allow_install: bool,
        _on_phase: &mut dyn FnMut(DeviceHostStatus, Option<&str>),
    ) -> Result<AgentDeviceReady, HostPortError> {
        if tunnel_open(&self.agent_tunnel)
            && let Some(ready) = self.agent.lock().ok().and_then(|agent| agent.clone())
        {
            return Ok(ready);
        }
        close_tunnel(&self.agent_tunnel);
        self.activated.store(true, std::sync::atomic::Ordering::SeqCst);
        let result = self
            .run_script(SshDeviceScriptMode::AgentStart, allow_install)
            .map_err(HostPortError::Failed)?;
        if result.code != 0 {
            return Err(match classify_ssh_script_failure(&self.config.label, result.code, &result.stderr) {
                crate::ssh_device_host::SshHostError::MissingTool(tool) => HostPortError::ToolsMissing(tool),
                other => HostPortError::Failed(other.to_string()),
            });
        }
        let parsed = parse_ssh_start_output(&result.stdout).map_err(|e| HostPortError::Failed(e.to_string()))?;
        let (Some(net_port), Some(token)) = (parsed.daemon_port, parsed.daemon_token.filter(|t| !t.is_empty())) else {
            return Err(HostPortError::Failed("SSH host did not start agent-device.".to_string()));
        };
        let (child, local_port) = self.forward(net_port, "/health")?;
        if let Ok(mut guard) = self.agent_tunnel.lock() {
            *guard = Some(child);
        }
        let ready = AgentDeviceReady {
            base_url: format!("http://127.0.0.1:{local_port}"),
            token,
            entry_path: String::new(),
        };
        if let Ok(mut guard) = self.agent.lock() {
            *guard = Some(ready.clone());
        }
        Ok(ready)
    }

    fn inspect(&self) -> Result<DeviceHostCheck, String> {
        let result = self.run_script(SshDeviceScriptMode::Probe, false)?;
        if result.code != 0 {
            let error = match classify_ssh_script_failure(&self.config.label, result.code, &result.stderr) {
                crate::ssh_device_host::SshHostError::MissingTool(tool) => format!("Missing helper: {tool}"),
                other => other.to_string(),
            };
            return Err(error);
        }
        Ok(parse_ssh_probe_output(&result.stdout))
    }

    fn current(&self) -> Option<HostReady> {
        if !tunnel_open(&self.hub_tunnel) {
            return None;
        }
        self.current.lock().ok().and_then(|c| c.clone())
    }

    fn run(
        &self,
        command: &str,
        args: &[String],
        timeout_ms: Option<u64>,
    ) -> Result<DeviceCommandResult, String> {
        self.run_with(command, args, &DeviceCommandOptions { timeout_ms, stdin: None, env: None })
    }

    fn run_with(
        &self,
        command: &str,
        args: &[String],
        options: &DeviceCommandOptions,
    ) -> Result<DeviceCommandResult, String> {
        let env: std::collections::BTreeMap<String, String> =
            options.env.clone().unwrap_or_default().into_iter().collect();
        let script = crate::ssh_device_script::remote_exec_script(
            command,
            &args.iter().map(String::as_str).collect::<Vec<_>>(),
            &env,
        );
        let full_args = ssh_script_args(&self.config, &script);
        self.runner.run(
            "ssh",
            &full_args,
            &DeviceCommandOptions {
                timeout_ms: options.timeout_ms.or(Some(30_000)),
                stdin: options.stdin.clone(),
                env: None,
            },
        )
    }

    fn tools(&self) -> Option<DeviceToolVersions> {
        self.tools.lock().ok().and_then(|t| t.clone())
    }

    fn stop_agent(&self) {
        close_tunnel(&self.agent_tunnel);
        let had_agent = self.agent.lock().ok().and_then(|mut agent| agent.take()).is_some();
        if had_agent {
            let _ignored = self.run_script(SshDeviceScriptMode::StopAgent, false);
        }
    }

    fn stop(&self) {
        close_tunnel(&self.hub_tunnel);
        close_tunnel(&self.agent_tunnel);
        if let Ok(mut guard) = self.current.lock() {
            *guard = None;
        }
        if let Ok(mut guard) = self.agent.lock() {
            *guard = None;
        }
        if self.activated.swap(false, std::sync::atomic::Ordering::SeqCst) {
            let _ignored = self.run_script(SshDeviceScriptMode::Stop, false);
        }
    }
}

impl DeviceService {
    /// The production service: real host commands, loopback hub HTTP, SSH and loopback proxy.
    /// `platform` is the host platform string (`darwin`, `linux`, `other`); `env` is the app's
    /// snapshot (PATH, HOME, ANDROID_HOME, …).
    pub fn production(
        base_dir: PathBuf,
        enabled: bool,
        platform: &str,
        env: HashMap<String, String>,
        home: Option<PathBuf>,
        now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        let runner: Arc<dyn DeviceProcessRunner> = Arc::new(SystemProcessRunner);
        let mut host_env = env.clone();
        if let Some(home) = home {
            host_env.entry("HOME".to_string()).or_insert_with(|| home.to_string_lossy().to_string());
        }
        let host_deps: Arc<dyn crate::local_device_host::LocalDeviceHostDeps> =
            Arc::new(crate::local_device_host::SystemLocalDeviceHostDeps {
                base_dir: base_dir.clone(),
                platform: platform.to_string(),
                env: host_env,
                now_ms: Arc::clone(&now_ms),
            });
        let host: Arc<dyn LocalDeviceHostPort> = Arc::new(crate::local_device_host::LocalDeviceHost::new(host_deps));
        let proxy_factory = Arc::new(ProductionProxyFactory {
            allowed_origins: renderer_proxy_origins(&env),
            now_ms: Arc::clone(&now_ms),
        });
        let recorder: Arc<dyn DeviceRecorderPort> = Arc::new(ProductionDeviceRecorderPort::new(
            base_dir.clone(),
            Arc::clone(&host),
            Arc::clone(&now_ms),
        ));
        let ports = DeviceServicePorts {
            host,
            fetch: Arc::new(ProductionFetch),
            peers: None,
            ssh: Some(Arc::new(ProductionSshPort { runner })),
            start_proxy: proxy_factory,
            input: None,
            run_maintenance: None,
            now_ms,
        };
        let mut service = Self::new(base_dir, enabled, ports);
        service.set_recorder(Some(recorder));
        if let Ok(mut guard) = service.ports_env.lock() {
            *guard = env;
        }
        service
    }
}

static SHARED_DEVICE_SERVICE: OnceLock<Mutex<Option<Arc<Mutex<DeviceService>>>>> = OnceLock::new();

fn shared_slot() -> &'static Mutex<Option<Arc<Mutex<DeviceService>>>> {
    SHARED_DEVICE_SERVICE.get_or_init(|| Mutex::new(None))
}

type ServiceViews = Vec<(Weak<Mutex<DeviceService>>, Arc<DeviceServiceView>)>;

/// Every registered service's view, so a reader finds it without taking the service lock.
static SERVICE_VIEWS: Mutex<ServiceViews> = Mutex::new(Vec::new());

/// The view of `service`. A registered service's view is found without waiting; any other
/// service is locked once.
pub fn device_service_view(service: &Arc<Mutex<DeviceService>>) -> Arc<DeviceServiceView> {
    let known = SERVICE_VIEWS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|(held, _)| std::ptr::eq(held.as_ptr(), Arc::as_ptr(service)))
        .map(|(_, view)| Arc::clone(view));
    known.unwrap_or_else(|| service.lock().unwrap_or_else(PoisonError::into_inner).view())
}

/// Registers the desktop's device service for the in-process Remote `/simulators*` host.
pub fn register_shared_device_service(service: Arc<Mutex<DeviceService>>) {
    let view = service.lock().unwrap_or_else(PoisonError::into_inner).view();
    {
        let mut views = SERVICE_VIEWS.lock().unwrap_or_else(PoisonError::into_inner);
        views.retain(|(held, _)| held.strong_count() > 0);
        views.push((Arc::downgrade(&service), view));
    }
    if let Ok(mut guard) = shared_slot().lock() {
        *guard = Some(service);
    }
}

/// The registered desktop device service, when the desktop app has one.
pub fn shared_device_service() -> Option<Arc<Mutex<DeviceService>>> {
    shared_slot().lock().ok().and_then(|g| g.clone())
}

/// Clears the registered service only when it is `service`: an app that is closing must not take
/// away the service a newer app registered.
pub fn unregister_shared_device_service(service: &Arc<Mutex<DeviceService>>) {
    if let Ok(mut guard) = shared_slot().lock()
        && guard.as_ref().is_some_and(|current| Arc::ptr_eq(current, service))
    {
        *guard = None;
    }
}

/// Clears the registered service (desktop teardown and tests).
pub fn clear_shared_device_service() {
    if let Ok(mut guard) = shared_slot().lock() {
        *guard = None;
    }
}
