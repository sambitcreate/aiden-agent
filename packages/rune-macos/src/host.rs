//! Owned, foreground Node host. Only the private pipes carry launch credentials.
use crate::remote::Connection;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const FRAME_LIMIT: usize = 65_536;
type Reply = Result<Value, String>;
type Pending = HashMap<String, mpsc::SyncSender<Reply>>;
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ready {
    pub protocol_version: u32,
    pub connection: Connection,
    pub credential: String,
}
pub enum Event {
    Auth(String, Value),
    OpenUrl(String),
    Exited,
}
struct Inner {
    child: Mutex<Child>,
    writer: mpsc::SyncSender<Vec<u8>>,
    pending: Mutex<Pending>,
    alive: AtomicBool,
    stopping: AtomicBool,
    cleanup: Cleanup,
}
struct Cleanup {
    node: PathBuf,
    entry: PathBuf,
    agent: PathBuf,
    config: PathBuf,
}
#[derive(Default)]
pub struct Launch {
    cancelled: AtomicBool,
    owned: Mutex<Option<Host>>,
}
impl Launch {
    pub fn cancel_and_stop(&self) {
        self.cancelled.store(true, Ordering::Release);
        let host = self.owned.lock().unwrap().take();
        if let Some(host) = host {
            host.stop();
        }
    }
}
impl Cleanup {
    fn connectors(&self, pid: u32) {
        let mut command = Command::new(&self.node);
        command
            .arg(&self.entry)
            .arg("--cleanup-owned-mcp")
            .arg(pid.to_string())
            .env_clear()
            .env("AIDEN_CODING_AGENT_DIR", &self.agent)
            .env("AIDEN_CONFIG_DIR", &self.config)
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .current_dir(&self.agent)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for key in ["HOME", "TMPDIR", "USER"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        if let Ok(mut helper) = command.spawn() {
            let deadline = Instant::now() + Duration::from_secs(4);
            loop {
                if matches!(helper.try_wait(), Ok(Some(_))) {
                    break;
                }
                if Instant::now() >= deadline {
                    let _ = helper.kill();
                    let _ = helper.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}
impl Drop for Inner {
    fn drop(&mut self) {
        if let Ok(child) = self.child.get_mut() {
            if !matches!(child.try_wait(), Ok(Some(_))) {
                self.cleanup.connectors(child.id());
                #[cfg(unix)]
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}
#[derive(Clone)]
pub struct Host(Arc<Inner>);

fn validate_ready(value: Value) -> Result<Ready, String> {
    let ready: Ready =
        serde_json::from_value(value).map_err(|_| "Invalid local server readiness response.")?;
    let url = reqwest::Url::parse(&ready.connection.endpoint)
        .map_err(|_| "Invalid local server address.")?;
    if ready.protocol_version != 1
        || url.scheme() != "https"
        || url.host_str() != Some("127.0.0.1")
        || url.port().is_none_or(|p| p == 0)
        || url.path() != "/api/aiden/v1"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || ready.connection.trust.mode != "private-ca"
        || ready.credential.len() < 32
    {
        return Err("The local server did not establish a private HTTPS connection.".into());
    }
    Ok(ready)
}

pub fn profile() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME").ok_or("The home directory is unavailable.")?;
    Ok(PathBuf::from(home).join("Library/Application Support/Aiden Rune/host"))
}
fn private_dir(path: &Path) -> Result<(), String> {
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err("The local Aiden storage directory is unsafe.".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if metadata.mode() & 0o077 != 0 || metadata.uid() != unsafe { libc::geteuid() } {
                return Err("Local Aiden storage must be private to your account.".into());
            }
        }
        return Ok(());
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .map_err(|_| "Could not create local Aiden storage.".into())
}
fn paths() -> Result<(PathBuf, PathBuf), String> {
    let executable = std::env::current_exe().map_err(|_| "Could not locate this app.")?;
    if executable
        .parent()
        .is_some_and(|p| p.file_name().is_some_and(|n| n == "MacOS"))
    {
        let contents = executable
            .parent()
            .unwrap()
            .parent()
            .ok_or("Invalid app bundle.")?;
        return Ok((
            contents.join("Helpers/node"),
            contents.join("Resources/host/app/embedded-host.js"),
        ));
    }
    // Unpackaged development only. Installed apps never execute an environment-selected runtime.
    match (
        std::env::var_os("AIDEN_RUNE_NODE"),
        std::env::var_os("AIDEN_RUNE_HOST_ENTRY"),
    ) {
        (Some(node), Some(entry)) => Ok((node.into(), entry.into())),
        _ => Err("Build and open Aiden Rune.app to use its bundled server.".into()),
    }
}
impl Host {
    #[cfg(test)]
    pub(crate) fn start_test_at(
        entry: &Path,
        root: &Path,
        events: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Self::start_at(
            Path::new("/usr/bin/python3"),
            entry,
            root,
            Arc::new(events),
            Duration::from_secs(3),
            Arc::new(Launch::default()),
        )
        .map(|(host, _)| host)
    }

    pub fn start(
        launch: Arc<Launch>,
        events: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<(Self, Ready), String> {
        let (node, entry) = paths()?;
        Self::start_at(
            &node,
            &entry,
            &profile()?,
            Arc::new(events),
            Duration::from_secs(40),
            launch,
        )
    }
    fn start_at(
        node: &Path,
        entry: &Path,
        root: &Path,
        events: Arc<dyn Fn(Event) + Send + Sync>,
        timeout: Duration,
        launch: Arc<Launch>,
    ) -> Result<(Self, Ready), String> {
        if launch.cancelled.load(Ordering::Acquire) {
            return Err("Local server startup was cancelled.".into());
        }
        if !node.is_absolute() || !entry.is_absolute() || !node.is_file() || !entry.is_file() {
            return Err(
                "The bundled Aiden server is incomplete. Rebuild or reinstall this prototype."
                    .into(),
            );
        }
        private_dir(root)?;
        let agent = root.join("agent");
        let config = root.join("config");
        private_dir(&agent)?;
        private_dir(&config)?;
        let mut command = Command::new(node);
        command
            .arg(entry)
            .current_dir(&agent)
            .env_clear()
            .env("AIDEN_CODING_AGENT_DIR", &agent)
            .env("AIDEN_CONFIG_DIR", &config)
            .env("PI_SKIP_VERSION_CHECK", "1")
            .env("PI_TELEMETRY", "0")
            .env("AIDEN_ANALYTICS", "0")
            .env("DO_NOT_TRACK", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for name in ["HOME", "USER", "LOGNAME", "TMPDIR", "LANG", "LC_ALL"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin:/usr/sbin:/sbin".into());
        command.env(
            "PATH",
            format!("{}:{path}", node.parent().unwrap().display()),
        );
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut owned = launch.owned.lock().unwrap();
        if launch.cancelled.load(Ordering::Acquire) {
            return Err("Local server startup was cancelled.".into());
        }
        let mut child = command
            .spawn()
            .map_err(|_| "Could not start the bundled Aiden server.")?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or("The server input pipe is unavailable.")?;
        let stdout = child
            .stdout
            .take()
            .ok_or("The server output pipe is unavailable.")?;
        let (writer, writes) = mpsc::sync_channel::<Vec<u8>>(8);
        let inner = Arc::new(Inner {
            child: Mutex::new(child),
            writer,
            pending: Mutex::new(HashMap::new()),
            alive: AtomicBool::new(true),
            stopping: AtomicBool::new(false),
            cleanup: Cleanup {
                node: node.into(),
                entry: entry.into(),
                agent,
                config,
            },
        });
        *owned = Some(Host(inner.clone()));
        drop(owned);
        std::thread::spawn(move || {
            for bytes in writes {
                if stdin.write_all(&bytes).and_then(|_| stdin.flush()).is_err() {
                    break;
                }
            }
        });
        let weak = Arc::downgrade(&inner);
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut ready_tx = Some(ready_tx);
            loop {
                let mut bytes = Vec::new();
                use std::io::Read;
                let read = reader
                    .by_ref()
                    .take((FRAME_LIMIT + 1) as u64)
                    .read_until(b'\n', &mut bytes);
                if !matches!(read, Ok(n) if n > 0 && n <= FRAME_LIMIT) {
                    break;
                }
                let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
                    break;
                };
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                match value["type"].as_str() {
                    Some("ready") => {
                        let Some(sender) = ready_tx.take() else {
                            break;
                        };
                        if sender.send(validate_ready(value)).is_err() {
                            break;
                        }
                    }
                    Some("response") => {
                        let Some(id) = value["id"].as_str() else {
                            break;
                        };
                        if let Some(sender) = inner.pending.lock().unwrap().remove(id) {
                            let result = if value.get("error").is_some() {
                                Err("The local server could not complete that action. Check the input and try again.".into())
                            } else {
                                Ok(value["result"].clone())
                            };
                            let _ = sender.send(result);
                        }
                    }
                    Some("auth") => events(Event::Auth(
                        value["channel"].as_str().unwrap_or("").into(),
                        value["value"].clone(),
                    )),
                    Some("open_url") => {
                        if let Some(url) = value["url"].as_str() {
                            events(Event::OpenUrl(url.into()));
                        }
                    }
                    _ => break,
                }
            }
            if let Some(inner) = weak.upgrade() {
                inner.alive.store(false, Ordering::Release);
                for (_, sender) in inner.pending.lock().unwrap().drain() {
                    let _ = sender.send(Err("The local Aiden server stopped.".into()));
                }
                if !inner.stopping.load(Ordering::Acquire) {
                    events(Event::Exited);
                }
            }
        });
        let host = Self(inner);
        let deadline = Instant::now() + timeout;
        let result = loop {
            if launch.cancelled.load(Ordering::Acquire) {
                break Err(mpsc::RecvTimeoutError::Disconnected);
            }
            match ready_rx.recv_timeout(Duration::from_millis(50)) {
                Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < deadline => continue,
                result => break result,
            }
        };
        match result {
            Ok(Ok(ready)) if host.is_alive() => Ok((host, ready)),
            result => {
                host.stop();
                Err(match result { Ok(Err(error)) => error, _ => "The local server did not become ready. Check the bundled host and try again.".into() })
            }
        }
    }
    pub fn is_alive(&self) -> bool {
        self.0.alive.load(Ordering::Acquire)
    }
    pub fn request(&self, method: &str, params: Value) -> Reply {
        self.request_timeout(method, params, Duration::from_secs(30))
    }
    fn request_timeout(&self, method: &str, params: Value, timeout: Duration) -> Reply {
        if !self.is_alive() {
            return Err("Start the local Aiden server first.".into());
        }
        let id = uuid::Uuid::new_v4().to_string();
        let mut bytes = serde_json::to_vec(&json!({"id":id,"method":method,"params":params}))
            .map_err(|_| "Could not encode local action.")?;
        bytes.push(b'\n');
        if bytes.len() > FRAME_LIMIT {
            return Err("The local action is too large.".into());
        }
        let (sender, receiver) = mpsc::sync_channel(1);
        {
            let mut pending = self.0.pending.lock().unwrap();
            if pending.len() >= 16 {
                return Err("Wait for the current local action to finish.".into());
            }
            pending.insert(id.clone(), sender);
        }
        if self.0.writer.try_send(bytes).is_err() {
            self.0.pending.lock().unwrap().remove(&id);
            return Err("The local server is busy or stopped.".into());
        }
        let reply = receiver.recv_timeout(timeout).unwrap_or_else(|_| {
            Err("The local action timed out. Refresh its status before retrying.".into())
        });
        self.0.pending.lock().unwrap().remove(&id);
        reply
    }
    pub fn stop(&self) {
        if !self.0.stopping.swap(true, Ordering::AcqRel) {
            let _ = self.request_timeout("shutdown", json!({}), Duration::from_secs(2));
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let mut child = self.0.child.lock().unwrap();
            if matches!(child.try_wait(), Ok(Some(_))) {
                break;
            }
            if Instant::now() >= deadline {
                self.0.cleanup.connectors(child.id());
                // This unreaped Child owns the PID; it cannot be reused before wait().
                // The process group was created solely for this foreground server.
                #[cfg(unix)]
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            drop(child);
            std::thread::sleep(Duration::from_millis(25));
        }
        self.0.alive.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ready(endpoint: &str) -> Value {
        json!({"type":"ready","protocolVersion":1,"credential":"fixture-credential-with-at-least-32-bytes", "connection":{"endpoint":endpoint,"instanceId":"fixture","deviceId":"device_fixture","displayName":"This Mac","serverSpkiSha256":"sha256/fixture","trust":{"mode":"private-ca","caCertificateDerBase64":"fixture"},"capabilities":[]}})
    }
    #[test]
    fn local_launch_never_adopts_a_network_endpoint() {
        for url in [
            "https://example.com:49320/api/aiden/v1",
            "http://127.0.0.1:49320/api/aiden/v1",
            "https://user@127.0.0.1:49320/api/aiden/v1",
            "https://127.0.0.1:49320/api/aiden/v1?token=a",
        ] {
            assert!(validate_ready(ready(url)).is_err());
        }
        assert!(validate_ready(ready("https://127.0.0.1:49320/api/aiden/v1")).is_ok());
    }
    #[test]
    fn owned_process_exchanges_requests_and_stops_without_touching_other_profiles() {
        let root = std::env::temp_dir().join(format!("rune-host-{}", uuid::Uuid::new_v4()));
        private_dir(&root).unwrap();
        let entry = root.join("fixture.py");
        let payload =
            serde_json::to_string(&ready("https://127.0.0.1:49320/api/aiden/v1")).unwrap();
        fs::write(&entry, format!("import sys,json,os\nprint({payload:?},flush=True)\nfor line in sys.stdin:\n r=json.loads(line)\n print(json.dumps({{'type':'response','id':r['id'],'result':{{'method':r['method'],'agent':os.environ['AIDEN_CODING_AGENT_DIR'],'config':os.environ['AIDEN_CONFIG_DIR'],'nodeOptions':os.environ.get('NODE_OPTIONS')}}}}),flush=True)\n if r['method']=='shutdown': break\n")).unwrap();
        let (host, _) = Host::start_at(
            Path::new("/usr/bin/python3"),
            &entry,
            &root,
            Arc::new(|_| {}),
            Duration::from_secs(3),
            Arc::new(Launch::default()),
        )
        .unwrap();
        let status = host.request("status", json!({})).unwrap();
        assert_eq!(status["method"], "status");
        assert_eq!(status["agent"], root.join("agent").to_str().unwrap());
        assert_eq!(status["config"], root.join("config").to_str().unwrap());
        assert!(status["nodeOptions"].is_null());
        host.stop();
        assert!(!host.is_alive());
        assert!(host.request("status", json!({})).is_err());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn cancelling_startup_reaps_the_owned_child_and_leaves_other_processes_running() {
        let root = std::env::temp_dir().join(format!("rune-cancel-{}", uuid::Uuid::new_v4()));
        private_dir(&root).unwrap();
        let entry = root.join("waiting.py");
        let marker = root.join("pid");
        fs::write(&entry,"import sys,os,json\nif len(sys.argv)>1 and sys.argv[1]=='--cleanup-owned-mcp': sys.exit(0)\nwith open('../pid.tmp','w') as marker: marker.write(str(os.getpid()))\nos.replace('../pid.tmp','../pid')\nfor line in sys.stdin:\n r=json.loads(line)\n if r['method']=='shutdown': break\n").unwrap();
        struct Unrelated(Child);
        impl Drop for Unrelated {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let mut unrelated = Unrelated(Command::new("/bin/sleep").arg("30").spawn().unwrap());
        let launch = Arc::new(Launch::default());
        let worker_launch = launch.clone();
        let worker_root = root.clone();
        let worker = std::thread::spawn(move || {
            Host::start_at(
                Path::new("/usr/bin/python3"),
                &entry,
                &worker_root,
                Arc::new(|_| {}),
                Duration::from_secs(10),
                worker_launch,
            )
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        while !marker.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            marker.exists(),
            "fixture child must be running before cancellation"
        );
        let pid: i32 = fs::read_to_string(&marker).unwrap().parse().unwrap();
        launch.cancel_and_stop();
        assert!(worker.join().unwrap().is_err());
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            -1,
            "owned child must be reaped"
        );
        assert!(
            unrelated.0.try_wait().unwrap().is_none(),
            "unrelated process must survive"
        );
        fs::remove_dir_all(root).unwrap();
    }
}
