//! port-of: main/services/bot-computers/host.test.ts
//! A computer's screen: served inside the guest, and reached only through ssh on this Mac's
//! loopback.

use super::*;
use aiden_bot_computers::host::SystemVncExposureProbe;
use aiden_bot_computers::screen_tunnel::SshVncTunnelOpener;
use aiden_bot_computers::sessions::{BotComputerScreenFactory, BotComputerSessionsRegistry};
use aiden_bot_computers::ssh::{BOT_COMPUTER_GUEST_USER, guest_ssh_paths};
use aiden_bot_computers::types::{BotComputerCapture, BotComputerScreen, CaptureOptions, KeyEvent, PointerEvent};

const SCREEN_SOCKET: &str = "/home/lume/.local/share/aiden/vnc.sock";

/// main: Linux Bot computers disable Lume VNC, tunnel guest X0tigervnc on 127.0.0.1 passing real vncReachableBeyondLoopback, and tear down tunnels on stop or failure
#[tokio::test]
async fn a_screen_goes_through_a_loopback_tunnel_that_closes_with_the_computer_or_when_it_is_exposed() {
    // The real check, against the fake tunnel's real loopback port.
    let overrides = Overrides { vnc_exposed: Some(Arc::new(SystemVncExposureProbe)), ..Default::default() };
    with_host(overrides, |context| async move {
        set_up(&context).await;
        assert!(context.shared.tunnels.all().is_empty(), "making the base needs no screen");
        context.host.give("ada").await.unwrap();
        let asked = context.ssh_calls().len();
        let connection = start(&context.host, "ada").await.unwrap();
        let password = &connection.vnc.password;
        let calls = context.ssh_calls().split_off(asked);
        let screen = calls.iter().find(|call| call.script().contains("tigervncpasswd")).expect("the screen starts");
        assert_eq!(screen.stdin.as_deref(), Some(format!("{password}\n").as_str()));
        assert!(!calls.iter().any(|call| call.args.iter().any(|arg| arg.contains(password))));

        let tunnels = context.shared.tunnels.all();
        assert_eq!(tunnels.len(), 1);
        assert_eq!(tunnels[0].remote_socket, SCREEN_SOCKET);
        assert_eq!(tunnels[0].target, connection.ssh.host);
        assert_eq!((connection.vnc.host.as_str(), connection.vnc.port), ("127.0.0.1", tunnels[0].port()));
        assert!(!tunnels[0].is_closed());
        context.host.stop("ada", BotComputerStopReason::Person).await.unwrap();
        assert!(tunnels[0].is_closed());

        let exposed = FlagExposure(Arc::new(AtomicBool::new(true)));
        let exposed = context.relaunch_with(|spec| spec.vnc_exposed = Some(Arc::new(exposed)));
        assert_code(start(&exposed, "ada").await, BotComputerErrorCode::VncNotLoopback);
        let tunnels = context.shared.tunnels.all();
        assert_eq!(tunnels.len(), 2);
        assert!(tunnels[1].is_closed());
        assert!(!context.vm_running(&bot_computer_vm_name("ada").unwrap()));
    })
    .await;
}

struct FakeScreen(Arc<AtomicUsize>);

#[async_trait]
impl BotComputerScreen for FakeScreen {
    async fn capture(&self, _options: CaptureOptions) -> Result<BotComputerCapture, String> {
        Err("nobody looks at this screen".to_owned())
    }

    async fn pointer(&self, _event: PointerEvent) -> Result<(), String> {
        Ok(())
    }

    async fn key(&self, _event: KeyEvent) -> Result<(), String> {
        Ok(())
    }

    async fn close(&self) -> Result<(), String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// Opens screens, and notes on which ports.
#[derive(Default)]
struct FakeScreens {
    ports: Mutex<Vec<u16>>,
    closed: Arc<AtomicUsize>,
}

struct Opens(Arc<FakeScreens>);

#[async_trait]
impl BotComputerScreenFactory for Opens {
    async fn open(
        &self,
        connection: &BotComputerConnection,
        _cancel: CancelToken,
    ) -> Result<Arc<dyn BotComputerScreen>, BotComputerError> {
        self.0.ports.lock().unwrap().push(connection.vnc.port);
        Ok(Arc::new(FakeScreen(Arc::clone(&self.0.closed))))
    }
}

fn sessions(host: &BotComputerHostService) -> (BotComputerSessionsRegistry, Arc<FakeScreens>) {
    let screens = Arc::new(FakeScreens::default());
    let sessions = BotComputerSessionsRegistry::new(Arc::new(host.clone()), host.control(), None, None);
    sessions.set_screen_factory(Arc::new(Opens(Arc::clone(&screens))));
    (sessions, screens)
}

/// main: Linux screen session recovers cleanly after post-start SSH tunnel child exit without retrying the dead port
#[tokio::test]
async fn a_tunnel_that_ends_turns_the_computer_off_and_the_next_look_opens_a_new_one() {
    with_host(Overrides::default(), |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        let (sessions, screens) = sessions(&context.host);
        let first = sessions.screen("ada", None, BotComputerStartReason::Tool).await.unwrap();
        context.shared.tunnels.all()[0].drop_out();
        assert!(context.host.running_connection("ada").is_none(), "nobody is sent to the dead port");
        for _ in 0..500 {
            if run_state(&context.host, "ada").await == BotComputerRunState::Stopped {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Stopped);
        assert!(!context.vm_running(&bot_computer_vm_name("ada").unwrap()));
        wait_until("the old screen to close", || screens.closed.load(Ordering::SeqCst) == 1).await;

        let second = sessions.screen("ada", None, BotComputerStartReason::Tool).await.unwrap();
        assert!(!Arc::ptr_eq(&first, &second));
        let ports = screens.ports.lock().unwrap().clone();
        assert_eq!(ports.len(), 2);
        assert_eq!(ports[1], context.shared.tunnels.all()[1].port());
        assert_ne!(ports[0], ports[1]);
    })
    .await;
}

/// main: Linux screen startup rejects and tears down cleanly when the SSH tunnel exits while vncExposed is pending
#[tokio::test]
async fn a_tunnel_that_ends_while_the_computer_starts_fails_the_start_and_is_never_used() {
    let gate = Arc::new(StartGate::default());
    with_host(Overrides { vnc_exposed: Some(gate.probe()), ..Default::default() }, |context| async move {
        set_up(&context).await;
        context.host.give("ada").await.unwrap();
        let (sessions, screens) = sessions(&context.host);
        let held = gate.arm();
        let looking = tokio::spawn({
            let sessions = sessions.clone();
            async move { sessions.screen("ada", None, BotComputerStartReason::Tool).await }
        });
        held.at_gate.await.unwrap();
        context.shared.tunnels.all()[0].drop_out();
        held.release.send(()).unwrap();
        assert_code(looking.await.unwrap(), BotComputerErrorCode::StartFailed);
        assert!(screens.ports.lock().unwrap().is_empty());
        assert_eq!(run_state(&context.host, "ada").await, BotComputerRunState::Stopped);
        assert!(context.host.running_connection("ada").is_none());
        assert!(!context.vm_running(&bot_computer_vm_name("ada").unwrap()));

        sessions.screen("ada", None, BotComputerStartReason::Tool).await.unwrap();
        let port = context.shared.tunnels.all()[1].port();
        assert_eq!(*screens.ports.lock().unwrap(), [port]);
        assert_eq!(context.host.running_connection("ada").unwrap().vnc.port, port);
    })
    .await;
}

/* ───────────────────────────── the real tunnel, over a stand-in for ssh ───────────────────────────── */

/// Listens where `-L` says and answers as a VNC server, like ssh once it has signed in. `BEFORE` is
/// replaced by what a test wants to happen first.
const FAKE_SSH: &str = r#"#!/usr/bin/perl
use strict; use warnings; use Socket;
$| = 1;
my ($dir) = "DIR";
open(my $args, '>', "$dir/args") or die; print $args join("\n", @ARGV); close($args);
my ($spec) = grep { /^127\.0\.0\.1:\d+:\// } @ARGV;
my ($port) = $spec =~ /^127\.0\.0\.1:(\d+):/;
BEFORE
socket(my $server, PF_INET, SOCK_STREAM, 0) or die;
setsockopt($server, SOL_SOCKET, SO_REUSEADDR, 1);
bind($server, sockaddr_in($port, inet_aton("127.0.0.1"))) or die;
listen($server, 5);
open(my $pid, '>', "$dir/pid.new") or die; print $pid $$; close($pid);
rename("$dir/pid.new", "$dir/pid");
print "AIDEN_TUNNEL_READY\n";
while (accept(my $client, $server)) { syswrite($client, "RFB 003.008\n"); close($client); }
"#;

struct RealTunnel {
    dir: TempDir,
    opener: SshVncTunnelOpener,
    exits: Arc<AtomicUsize>,
}

impl RealTunnel {
    fn new(before: &str) -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let ssh = dir.path().join("ssh");
        let script = FAKE_SSH.replace("DIR", dir.path().to_str().unwrap()).replace("BEFORE", before);
        std::fs::write(&ssh, script).unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let opener = SshVncTunnelOpener {
            paths: guest_ssh_paths(dir.path()),
            env: BTreeMap::new(),
            ssh_command: ssh.to_str().unwrap().to_owned(),
            timeout: Duration::from_secs(20),
        };
        Self { dir, opener, exits: Arc::default() }
    }

    async fn open(&self, cancel: Option<CancelToken>) -> Result<Arc<dyn GuestVncTunnel>, BotComputerError> {
        let target = GuestSshTarget { host: "192.168.64.7".to_owned(), user: BOT_COMPUTER_GUEST_USER.to_owned() };
        let exits = Arc::clone(&self.exits);
        let on_exit = Arc::new(move || {
            exits.fetch_add(1, Ordering::SeqCst);
        });
        self.opener.open(&target, SCREEN_SOCKET, cancel, on_exit).await
    }
}

fn answers(port: u16) -> bool {
    std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
}

#[tokio::test]
async fn a_tunnel_listens_on_loopback_until_it_is_closed() {
    let real = RealTunnel::new("");
    let tunnel = real.open(None).await.unwrap();
    assert_eq!(tunnel.host(), "127.0.0.1");
    assert!(answers(tunnel.port()));
    let args = std::fs::read_to_string(real.dir.path().join("args")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    let forward = format!("127.0.0.1:{}:{SCREEN_SOCKET}", tunnel.port());
    assert!(args.windows(2).any(|pair| pair == ["-L", &forward]), "{args:?}");
    for option in ["StrictHostKeyChecking=yes", "ExitOnForwardFailure=yes", "GatewayPorts=no"] {
        assert!(args.contains(&option), "{option} is set");
    }
    tunnel.close().await;
    assert!(!answers(tunnel.port()), "closing ends ssh");
    assert_eq!(real.exits.load(Ordering::SeqCst), 0, "Aiden closed it, so it didn't end by itself");
}

#[tokio::test]
async fn a_tunnel_whose_ssh_ends_says_so_once() {
    let real = RealTunnel::new("");
    let tunnel = real.open(None).await.unwrap();
    let pid = std::fs::read_to_string(real.dir.path().join("pid")).unwrap();
    assert!(std::process::Command::new("/bin/kill").args(["-9", pid.trim()]).status().unwrap().success());
    wait_until("the exit to be told", || real.exits.load(Ordering::SeqCst) == 1).await;
    tunnel.close().await;
    assert_eq!(real.exits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn an_ssh_that_cant_sign_in_or_never_opens_fails_the_start() {
    let refused = RealTunnel::new(r#"print STDERR "Permission denied (publickey).\n"; exit 255;"#);
    assert_code(refused.open(None).await, BotComputerErrorCode::StartFailed);

    let mut silent = RealTunnel::new("sleep 60;");
    silent.opener.timeout = Duration::from_millis(300);
    let failed = silent.open(None).await.err().unwrap();
    assert_eq!(failed.code, BotComputerErrorCode::StartFailed);
    assert!(failed.message.contains("in time"), "{}", failed.message);

    silent.opener.timeout = Duration::from_secs(20);
    let cancel = CancelToken::new();
    let (opening, asked) = (silent.open(Some(cancel.clone())), Instant::now());
    let (outcome, ()) = tokio::join!(opening, async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel.cancel();
    });
    assert_code(outcome, BotComputerErrorCode::Cancelled);
    assert!(asked.elapsed() < Duration::from_secs(10));
    assert_eq!(refused.exits.load(Ordering::SeqCst) + silent.exits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_port_another_program_took_first_is_swapped_for_a_new_one() {
    let real = RealTunnel::new(
        r#"if (!-e "$dir/tried") {
    open(my $tried, '>', "$dir/tried") or die; print $tried $port; close($tried);
    print STDERR "bind [127.0.0.1]:$port: Address already in use\n"; exit 255;
}"#,
    );
    let tunnel = real.open(None).await.unwrap();
    assert!(real.dir.path().join("tried").exists(), "the first try lost its port");
    assert!(answers(tunnel.port()));
    tunnel.close().await;
}

/// Another program that answers on the port is never mistaken for the computer's screen, whether it
/// speaks something else or ssh never says that it signed in.
#[tokio::test]
async fn a_listener_that_isnt_the_computers_screen_is_refused() {
    const LISTEN: &str = r#"socket(my $other, PF_INET, SOCK_STREAM, 0) or die;
bind($other, sockaddr_in($port, inet_aton("127.0.0.1"))) or die; listen($other, 5);
"#;
    let mut web = RealTunnel::new(&format!(
        r#"{LISTEN}print "AIDEN_TUNNEL_READY\n";
while (accept(my $client, $other)) {{ syswrite($client, "HTTP/1.1 200 OK\r\n\r\n"); close($client); }}"#
    ));
    web.opener.timeout = Duration::from_millis(1_500);
    assert_code(web.open(None).await, BotComputerErrorCode::StartFailed);

    let impostor = RealTunnel::new(&format!(
        r#"{LISTEN}local $SIG{{ALRM}} = sub {{ exit 255 }}; alarm(1);
while (accept(my $client, $other)) {{ syswrite($client, "RFB 003.008\n"); close($client); }}"#
    ));
    assert_code(impostor.open(None).await, BotComputerErrorCode::StartFailed);
}
