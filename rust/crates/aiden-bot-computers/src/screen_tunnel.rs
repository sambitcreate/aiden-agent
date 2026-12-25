//! Reaching a Linux Bot computer's screen: reading its host key once while the base is made, and
//! the ssh tunnel from this Mac's loopback to the guest's private screen socket
//! (`scanGuestHostKey` and `openGuestVncTunnel` in `main/services/bot-computers/ssh.ts`).

use aiden_core::loopback_ports::{PortRegistration, register_listening_port};
use async_trait::async_trait;
use regex::Regex;
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::time::Instant;

use crate::bounded_process::{BoundedProcessOptions, CancelToken, OverflowPolicy, terminate};
use crate::ssh::{GuestSshPaths, GuestSshTarget, ProcessRunner, guest_ssh_args, parse_public_key};
use crate::types::{BotComputerError, BotComputerErrorCode};

static KEYSCAN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\S+\s+(ssh-ed25519\s+\S+(?:\s+[\x20-\x7e]{0,100})?)$").expect("keyscan line regex"));

/// Read the guest's ed25519 host key over Lume's private VM network, to pin it before anything else
/// connects (`scanGuestHostKey`).
pub async fn scan_guest_host_key(
    host: &str,
    env: BTreeMap<String, String>,
    keyscan_command: Option<&str>,
    runner: &dyn ProcessRunner,
    cancel: Option<CancelToken>,
) -> Result<String, BotComputerError> {
    if host.parse::<IpAddr>().is_err() {
        return Err(BotComputerError::new(
            BotComputerErrorCode::Invalid,
            "The computer's address is not an IP address.",
        ));
    }
    let missing = || {
        BotComputerError::new(BotComputerErrorCode::StartFailed, "The base computer did not report its SSH host key.")
    };
    let result = runner
        .run(
            keyscan_command.unwrap_or("/usr/bin/ssh-keyscan"),
            &["-t", "ed25519", "-T", "10", host].map(str::to_owned),
            BoundedProcessOptions {
                env,
                timeout_ms: 15_000,
                cancel,
                max_stdout_bytes: 16 * 1024,
                max_stderr_bytes: 16 * 1024,
                overflow: OverflowPolicy::Fail,
                ..BoundedProcessOptions::default()
            },
        )
        .await?;
    if result.exit_code != Some(0) || result.timed_out {
        return Err(missing());
    }
    let line = result
        .stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .find_map(|line| KEYSCAN_RE.captures(line))
        .ok_or_else(missing)?;
    parse_public_key(&line[1])
}

pub const BOT_COMPUTER_SSH_TUNNEL_READY_MARKER: &str = "AIDEN_TUNNEL_READY";

/// The guest options of every other ssh, plus one forward from `127.0.0.1` to the guest's screen
/// socket (`guestSshTunnelArgs`).
pub fn guest_ssh_tunnel_args(
    target: &GuestSshTarget,
    paths: &GuestSshPaths,
    local_port: u16,
    remote_socket: &str,
) -> Result<Vec<String>, BotComputerError> {
    let invalid = |message: &str| BotComputerError::new(BotComputerErrorCode::Invalid, message);
    if local_port == 0 {
        return Err(invalid("The local VNC tunnel port is invalid."));
    }
    if !remote_socket.starts_with('/')
        || remote_socket.chars().any(|ch| ch.is_whitespace() || matches!(ch, ':' | '"' | '\\' | '\0'))
    {
        return Err(invalid("The guest VNC socket path is invalid."));
    }
    let mut args = Vec::new();
    for arg in guest_ssh_args(target, paths, 10)? {
        match arg.as_str() {
            // The one forward this ssh is for; it exits when it can't have it. ssh runs the local
            // command only once it has signed in and holds the port.
            "ClearAllForwardings=yes" => {
                let ready = format!("LocalCommand=printf '{BOT_COMPUTER_SSH_TUNNEL_READY_MARKER}\\n'");
                for (index, option) in
                    ["GatewayPorts=no", "ExitOnForwardFailure=yes", "PermitLocalCommand=yes", &ready].iter().enumerate()
                {
                    if index > 0 {
                        args.push("-o".to_owned());
                    }
                    args.push((*option).to_owned());
                }
            }
            "-l" => {
                args.extend(["-N".to_owned(), "-L".to_owned(), format!("127.0.0.1:{local_port}:{remote_socket}")]);
                args.push(arg);
            }
            _ => args.push(arg),
        }
    }
    Ok(args)
}

/// An open tunnel to one computer's screen (`GuestVncTunnel`).
#[async_trait]
pub trait GuestVncTunnel: Send + Sync {
    /// Always loopback; the host checks.
    fn host(&self) -> &str;
    fn port(&self) -> u16;
    async fn close(&self);
}

/// Opens tunnels; tests swap in a fake that needs no guest (`openVncTunnel`).
#[async_trait]
pub trait GuestVncTunnelOpener: Send + Sync {
    /// `on_exit` hears once if the tunnel ends by itself after it opened.
    async fn open(
        &self,
        target: &GuestSshTarget,
        remote_socket: &str,
        cancel: Option<CancelToken>,
        on_exit: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Arc<dyn GuestVncTunnel>, BotComputerError>;
}

/// The real opener: a system ssh child per tunnel.
pub struct SshVncTunnelOpener {
    pub paths: GuestSshPaths,
    pub env: BTreeMap<String, String>,
    pub ssh_command: String,
    pub timeout: Duration,
}

struct SshVncTunnel {
    port: u16,
    closing: CancelToken,
    ended: tokio::sync::watch::Receiver<bool>,
}

#[async_trait]
impl GuestVncTunnel for SshVncTunnel {
    fn host(&self) -> &str {
        "127.0.0.1"
    }

    fn port(&self) -> u16 {
        self.port
    }

    async fn close(&self) {
        self.closing.cancel();
        let _ = self.ended.clone().wait_for(|ended| *ended).await;
    }
}

impl Drop for SshVncTunnel {
    fn drop(&mut self) {
        self.closing.cancel();
    }
}

const OUTPUT_TAIL_BYTES: usize = 4_096;

/// Keeps the end of what ssh prints, and tells `marker` once its own line arrives.
async fn read_tail(mut pipe: impl AsyncRead + Unpin, tail: Arc<Mutex<Vec<u8>>>, marker: Option<CancelToken>) {
    let mut chunk = [0u8; 1024];
    while let Ok(read) = pipe.read(&mut chunk).await {
        if read == 0 {
            return;
        }
        let mut tail = tail.lock().unwrap();
        tail.extend_from_slice(&chunk[..read]);
        let extra = tail.len().saturating_sub(OUTPUT_TAIL_BYTES);
        tail.drain(..extra);
        if let Some(marker) = &marker
            && String::from_utf8_lossy(&tail).lines().any(|line| line == BOT_COMPUTER_SSH_TUNNEL_READY_MARKER)
        {
            marker.cancel();
        }
    }
}

/// Whether a VNC server answers on the port, so another program that took it is never mistaken for
/// the guest's screen.
async fn answers_as_vnc(port: u16) -> bool {
    let banner = async {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        let mut start = [0u8; 4];
        stream.read_exact(&mut start).await.ok()?;
        (&start == b"RFB ").then_some(())
    };
    tokio::time::timeout(Duration::from_millis(500), banner).await.ok().flatten().is_some()
}

fn start_failed(message: &str) -> BotComputerError {
    BotComputerError::new(BotComputerErrorCode::StartFailed, message)
}

enum Attempt {
    /// Another program took the port between choosing it and ssh listening on it.
    PortTaken,
    Failed(BotComputerError),
}

impl SshVncTunnelOpener {
    async fn wait_until_open(
        &self,
        child: &mut Child,
        port: u16,
        signed_in: &CancelToken,
        cancel: Option<&CancelToken>,
    ) -> Result<(), BotComputerError> {
        let cancelled = async {
            match cancel {
                Some(cancel) => cancel.cancelled().await,
                None => std::future::pending().await,
            }
        };
        // Nothing is asked of the port until ssh says it has signed in and holds it.
        let open = async {
            signed_in.cancelled().await;
            while !answers_as_vnc(port).await {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::select! {
            biased;
            () = cancelled => {
                Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "Starting the computer was cancelled."))
            }
            _ = child.wait() => Err(start_failed("Aiden couldn't open the computer's screen tunnel.")),
            () = open => Ok(()),
            () = tokio::time::sleep_until(Instant::now() + self.timeout) => {
                Err(start_failed("The computer's screen tunnel didn't open in time."))
            }
        }
    }

    async fn attempt(
        &self,
        target: &GuestSshTarget,
        remote_socket: &str,
        cancel: Option<&CancelToken>,
        on_exit: &Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Arc<dyn GuestVncTunnel>, Attempt> {
        let unavailable = || start_failed("Aiden couldn't open the computer's screen tunnel.");
        let port = aiden_core::spawn_lock::with_spawn_lock(|| std::net::TcpListener::bind(("127.0.0.1", 0)))
            .and_then(|listener| listener.local_addr())
            .map_err(|_| Attempt::Failed(unavailable()))?
            .port();
        // Aiden's own port for as long as ssh listens on it, so a live app frame never reaches it.
        let registration = register_listening_port(port);
        let args = guest_ssh_tunnel_args(target, &self.paths, port, remote_socket).map_err(Attempt::Failed)?;
        let mut ssh = Command::new(&self.ssh_command);
        ssh.args(args)
            .env_clear()
            .envs(&self.env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child =
            aiden_core::spawn_lock::with_spawn_lock(|| ssh.spawn()).map_err(|_| Attempt::Failed(unavailable()))?;
        let signed_in = CancelToken::new();
        let stderr = Arc::new(Mutex::new(Vec::new()));
        if let Some(pipe) = child.stdout.take() {
            tokio::spawn(read_tail(pipe, Arc::default(), Some(signed_in.clone())));
        }
        let reading = child.stderr.take().map(|pipe| tokio::spawn(read_tail(pipe, Arc::clone(&stderr), None)));
        if let Err(error) = self.wait_until_open(&mut child, port, &signed_in, cancel).await {
            terminate(&mut child, false).await;
            if let Some(reading) = reading {
                let _ = tokio::time::timeout(Duration::from_millis(250), reading).await;
            }
            let printed = String::from_utf8_lossy(&stderr.lock().unwrap()).to_lowercase();
            let taken = printed.contains("address already in use") || printed.contains("cannot listen to port");
            return Err(if taken && error.code != BotComputerErrorCode::Cancelled {
                Attempt::PortTaken
            } else {
                Attempt::Failed(error)
            });
        }
        Ok(self.supervise(child, port, registration, Arc::clone(on_exit)))
    }

    /// Holds the child until it is closed or ends by itself.
    fn supervise(
        &self,
        mut child: Child,
        port: u16,
        registration: PortRegistration,
        on_exit: Arc<dyn Fn() + Send + Sync>,
    ) -> Arc<dyn GuestVncTunnel> {
        let closing = CancelToken::new();
        let (ended, watch) = tokio::sync::watch::channel(false);
        let closed = closing.clone();
        tokio::spawn(async move {
            let by_itself = tokio::select! {
                biased;
                () = closed.cancelled() => false,
                _ = child.wait() => true,
            };
            if !by_itself {
                terminate(&mut child, false).await;
            }
            drop(registration);
            let _ = ended.send(true);
            if by_itself {
                on_exit();
            }
        });
        Arc::new(SshVncTunnel { port, closing, ended: watch })
    }
}

#[async_trait]
impl GuestVncTunnelOpener for SshVncTunnelOpener {
    async fn open(
        &self,
        target: &GuestSshTarget,
        remote_socket: &str,
        cancel: Option<CancelToken>,
        on_exit: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Arc<dyn GuestVncTunnel>, BotComputerError> {
        for _ in 0..3 {
            match self.attempt(target, remote_socket, cancel.as_ref(), &on_exit).await {
                Ok(tunnel) => return Ok(tunnel),
                Err(Attempt::Failed(error)) => return Err(error),
                Err(Attempt::PortTaken) => {}
            }
        }
        Err(start_failed("Aiden couldn't open the computer's screen tunnel."))
    }
}
