//! port-of: main/services/bot-computers/ssh.test.ts
//! Reading a new computer's host key, and the options of the ssh that carries its screen. The
//! tunnel itself is tested in `linux_host/screens.rs`.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use aiden_bot_computers::bounded_process::{BoundedProcessOptions, BoundedProcessResult};
use aiden_bot_computers::screen_tunnel::{guest_ssh_tunnel_args, scan_guest_host_key};
use aiden_bot_computers::ssh::{BOT_COMPUTER_HOST_KEY_ALIAS, GuestSshTarget, ProcessRunner, guest_ssh_paths};
use aiden_bot_computers::types::{BotComputerError, BotComputerErrorCode};
use async_trait::async_trait;

const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKfakeHostKeyForAidenBotComputerTests0123456789";

/// Answers every command with `stdout`, and keeps what was run.
struct Keyscan {
    stdout: String,
    ran: Mutex<Vec<(String, Vec<String>)>>,
}

impl Keyscan {
    fn new(stdout: impl Into<String>) -> Self {
        Self { stdout: stdout.into(), ran: Mutex::default() }
    }

    async fn scan(&self, host: &str) -> Result<String, BotComputerError> {
        scan_guest_host_key(host, BTreeMap::new(), None, self, None).await
    }
}

#[async_trait]
impl ProcessRunner for Keyscan {
    async fn run(
        &self,
        command: &str,
        args: &[String],
        _options: BoundedProcessOptions,
    ) -> Result<BoundedProcessResult, BotComputerError> {
        self.ran.lock().unwrap().push((command.to_owned(), args.to_vec()));
        Ok(BoundedProcessResult {
            exit_code: Some(0),
            stdout: self.stdout.clone(),
            stderr: String::new(),
            truncated: false,
            timed_out: false,
        })
    }
}

/// main: scanGuestHostKey extracts and validates an ed25519 key from ssh-keyscan and refuses bad hosts or output
#[tokio::test]
async fn a_new_computers_host_key_comes_from_one_keyscan_of_its_address() {
    let scan = Keyscan::new(format!("# 192.168.64.22:22 SSH-2.0-OpenSSH_9.9p2 Debian-2\n192.168.64.22 {KEY}\n"));
    assert_eq!(scan.scan("192.168.64.22").await.unwrap(), KEY);
    let args = ["-t", "ed25519", "-T", "10", "192.168.64.22"].map(str::to_owned).to_vec();
    assert_eq!(*scan.ran.lock().unwrap(), [("/usr/bin/ssh-keyscan".to_owned(), args)]);

    let named = Keyscan::new(format!("evil.example {KEY}\n"));
    assert_eq!(named.scan("evil.example").await.unwrap_err().code, BotComputerErrorCode::Invalid);
    assert!(named.ran.lock().unwrap().is_empty(), "nothing runs for a name");

    let other_key = Keyscan::new("192.168.64.22 ssh-rsa AAAA\n");
    assert_eq!(other_key.scan("192.168.64.22").await.unwrap_err().code, BotComputerErrorCode::StartFailed);
}

/// main: guestSshTunnelArgs keeps every SSH hardening option, disables GatewayPorts, and forwards only on 127.0.0.1
#[test]
fn the_tunnels_ssh_keeps_every_guard_and_forwards_one_loopback_port() {
    let paths = guest_ssh_paths(Path::new("/Users/person/Library/Application Support/Aiden Agent/bot-computers"));
    let args_for = |host: &str, port: u16, socket: &str| {
        guest_ssh_tunnel_args(&GuestSshTarget { host: host.to_owned(), user: "lume".to_owned() }, &paths, port, socket)
    };
    let socket = "/home/lume/.local/share/aiden/vnc.sock";
    let args = args_for("192.168.64.9", 59123, socket).unwrap();
    let alias = format!("HostKeyAlias={BOT_COMPUTER_HOST_KEY_ALIAS}");
    for option in [
        "StrictHostKeyChecking=yes",
        alias.as_str(),
        "IdentitiesOnly=yes",
        "BatchMode=yes",
        "PasswordAuthentication=no",
        "ForwardAgent=no",
        "ForwardX11=no",
        "GatewayPorts=no",
        "ExitOnForwardFailure=yes",
    ] {
        assert!(args.windows(2).any(|pair| pair[0] == "-o" && pair[1] == option), "{option} missing: {args:?}");
    }
    assert!(args.iter().any(|arg| arg == "-N"));
    let forwards: Vec<&[String]> = args.windows(2).filter(|pair| pair[0] == "-L").collect();
    assert_eq!(forwards, [["-L".to_owned(), format!("127.0.0.1:59123:{socket}")]]);
    assert!(!args.iter().any(|arg| arg == "ClearAllForwardings=yes"), "that would drop the one forward");

    for (host, port, socket) in [
        ("192.168.64.9", 0, socket),
        ("192.168.64.9", 5900, "relative.sock"),
        ("192.168.64.9", 5900, "/tmp/bad:path"),
        ("not-an-ip", 5900, socket),
    ] {
        let refused = args_for(host, port, socket).unwrap_err();
        assert_eq!(refused.code, BotComputerErrorCode::Invalid, "{host} {port} {socket}");
    }
}
