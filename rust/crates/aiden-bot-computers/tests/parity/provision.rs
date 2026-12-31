//! port-of: main/services/bot-computers/provision.test.ts
//! Making the Linux base computer: every step's order, what reaches the guest, and what a failure
//! leaves behind.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_bot_computers::provision::{
    BOT_COMPUTER_LINUX_VNC_PASSWD, BOT_COMPUTER_LINUX_VNC_SERVICE, BOT_COMPUTER_LINUX_VNC_SOCKET, LinuxBaseBuild,
    LinuxProvisionContext, LinuxProvisionStep, build_linux_base_vm, generate_guest_password,
    linux_guest_vnc_start_script, linux_guest_vnc_unit, provision_linux_base,
};
use aiden_bot_computers::release::BOT_COMPUTER_LINUX_APT_SNAPSHOT;
use aiden_bot_computers::types::{
    BOT_COMPUTER_LINUX_SHELL_USER, BotComputerError, BotComputerErrorCode, BotComputerGuestCommandResult,
};
use async_trait::async_trait;

const HOST_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKfakeHostKeyForAidenBotComputerTests0123456789 root@guest";
const PUBLIC_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAidenKeyForBotComputerProvisioningTests012345678";
const SECRET: &str = "LinuxRotatedSecretPassword012345";

fn exit(code: i32) -> BotComputerGuestCommandResult {
    BotComputerGuestCommandResult {
        exit_code: Some(code),
        stdout: String::new(),
        stderr: String::new(),
        truncated: false,
        timed_out: false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Event {
    ScanHostKey,
    KnownHost(String),
    Ssh { command: String, stdin: Option<String> },
    GuestDriver,
    Stop,
}

type Answer = Box<dyn Fn(&str) -> BotComputerGuestCommandResult + Send + Sync>;

struct Context {
    events: Arc<Mutex<Vec<Event>>>,
    answer: Answer,
    shared_dir: Option<PathBuf>,
}

impl Context {
    fn new(answer: impl Fn(&str) -> BotComputerGuestCommandResult + Send + Sync + 'static) -> Self {
        Self { events: Arc::default(), answer: Box::new(answer), shared_dir: None }
    }

    fn events(&self) -> Vec<Event> {
        self.events.lock().unwrap().clone()
    }

    fn log(&self, event: Event) {
        self.events.lock().unwrap().push(event);
    }
}

#[async_trait]
impl LinuxProvisionContext for Context {
    async fn scan_host_key(&self) -> Result<String, BotComputerError> {
        self.log(Event::ScanHostKey);
        Ok(HOST_KEY.to_owned())
    }

    async fn write_known_host(&self, host_public_key: &str) -> Result<(), BotComputerError> {
        self.log(Event::KnownHost(host_public_key.to_owned()));
        Ok(())
    }

    async fn guest_ssh(
        &self,
        command: &str,
        stdin: Option<&str>,
        _timeout_ms: u64,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError> {
        self.log(Event::Ssh { command: command.to_owned(), stdin: stdin.map(str::to_owned) });
        Ok((self.answer)(command))
    }

    async fn stop_base(&self) -> Result<(), BotComputerError> {
        self.log(Event::Stop);
        Ok(())
    }

    fn public_key(&self) -> &str {
        PUBLIC_KEY
    }

    fn password(&self) -> &str {
        SECRET
    }

    fn shared_dir(&self) -> Option<&Path> {
        self.shared_dir.as_deref()
    }

    async fn install_guest_driver(&self) -> Result<(), BotComputerError> {
        self.log(Event::GuestDriver);
        Ok(())
    }
}

/// ts: guest passwords are 32 unambiguous characters
#[test]
fn guest_passwords_are_32_unambiguous_characters() {
    let password = generate_guest_password();
    assert_eq!(password.len(), 32);
    assert!(password.chars().all(|ch| ch.is_ascii_alphanumeric() && !"IOl01".contains(ch)), "{password}");
    assert_ne!(password, generate_guest_password());
}

/// ts: Linux provisioning pins the host key, configures desktop/aiden-bot/virtiofs without password in argv, omits permissions, and shuts down
#[tokio::test]
async fn every_step_runs_in_order_and_the_password_only_travels_on_stdin() {
    let context = Context::new(|_| exit(0));
    let steps = Mutex::new(Vec::new());
    provision_linux_base(&context, &|step: LinuxProvisionStep| steps.lock().unwrap().push(step.as_str()))
        .await
        .unwrap();
    assert_eq!(
        *steps.lock().unwrap(),
        [
            "capture_host_key",
            "wait_cloud_init",
            "harden_sshd",
            "install_packages",
            "configure_desktop",
            "bot_shell_user",
            "shared_folder",
            "verify_desktop",
            "guest_driver",
            "shut_down",
        ]
    );

    let events = context.events();
    assert_eq!(events[..2], [Event::ScanHostKey, Event::KnownHost(HOST_KEY.to_owned())], "the key is pinned first");
    assert!(events.contains(&Event::GuestDriver));
    let commands: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            Event::Ssh { command, stdin } => {
                assert!(!command.contains(SECRET), "the password is in a command line");
                if command.contains("sudo") {
                    assert_eq!(stdin.as_deref(), Some(format!("{SECRET}\n").as_str()), "{command}");
                }
                Some(command.as_str())
            }
            _ => None,
        })
        .collect();
    let shell = BOT_COMPUTER_LINUX_SHELL_USER;
    let one_has = |parts: &[&str]| {
        assert!(commands.iter().any(|command| parts.iter().all(|part| command.contains(part))), "no {parts:?}");
    };
    one_has(&["cloud-init status --wait"]);
    one_has(&["PasswordAuthentication no", "PermitRootLogin no", "AllowStreamLocalForwarding yes", "GatewayPorts no"]);
    one_has(&[
        "rm -f /etc/apt/sources.list.d/debian.sources /etc/apt/sources.list.d/*.sources",
        BOT_COMPUTER_LINUX_APT_SNAPSHOT.archive_url,
        "xfce4",
        "tigervnc-scraping-server",
        "tigervnc-tools",
        "chromium",
        "firefox-esr",
        "at-spi2-core",
    ]);
    one_has(&[
        "autologin-user=lume",
        "sleep.target",
        BOT_COMPUTER_LINUX_VNC_SERVICE,
        "loginctl enable-linger",
        "/etc/netplan/50-aiden-dhcp.yaml",
        "99-disable-network-config.cfg",
        "systemctl restart lightdm",
        ".Xauthority",
    ]);
    one_has(&[
        &format!("useradd -m -s /bin/bash -U {shell}"),
        &format!("chmod 700 /home/lume /home/{shell}"),
        &format!("/home/{shell}/.ssh/authorized_keys"),
        "/etc/sudoers.d/99-aiden-bot-shell",
        &format!("ALL=({shell}) NOPASSWD: ALL"),
        &format!("/usr/bin/pkill -KILL -u {shell}"),
    ]);
    one_has(&["com.apple.virtio-fs.automount /mnt/aiden-shared virtiofs", "/mnt/aiden-shared/Computer"]);

    // The desktop user owns each folder on the way to the private one.
    let configure = commands.iter().find(|command| command.contains("autologin-user=lume")).unwrap();
    let share = configure
        .find("install -d -m 755 -o lume -g lume /home/lume/.local /home/lume/.local/share")
        .expect("the parents are made first");
    let private = configure.find("install -d -m 700 -o lume -g lume").expect("then the private folder");
    assert!(share < private);
    assert!(configure[private..].contains("/home/lume/.local/share/aiden"));

    // What the disk hasn't written yet would be lost when the VM stops.
    let [.., Event::Ssh { command, .. }, Event::Stop] = events.as_slice() else {
        panic!("a command, then the stop, end the build: {events:?}");
    };
    assert!(command.contains("sync && sync"), "{command}");
}

struct Build {
    calls: Mutex<Vec<&'static str>>,
    provisions: bool,
}

impl Build {
    fn call(&self, name: &'static str) -> Result<(), BotComputerError> {
        self.calls.lock().unwrap().push(name);
        Ok(())
    }
}

#[async_trait]
impl LinuxBaseBuild for Build {
    async fn delete_vm(&self) -> Result<(), BotComputerError> {
        self.call("delete")
    }

    async fn create(&self) -> Result<(), BotComputerError> {
        self.call("create")
    }

    async fn start(&self) -> Result<String, BotComputerError> {
        self.call("start")?;
        Ok("192.168.64.20".to_owned())
    }

    fn provision_context(&self, _ip: &str) -> Box<dyn LinuxProvisionContext> {
        let code = if self.provisions { 0 } else { 1 };
        Box::new(Context::new(move |_| exit(code)))
    }

    async fn stop(&self) -> Result<(), BotComputerError> {
        self.call("stop")
    }

    async fn remove_seed_iso(&self) -> Result<(), BotComputerError> {
        self.call("remove-seed")
    }

    async fn remove_image(&self) -> Result<(), BotComputerError> {
        self.call("remove-image")
    }
}

/// ts: a failing Linux provisioning step stops immediately; buildLinuxBaseVm cleans the seed ISO and keeps the image on failure
#[tokio::test]
async fn a_half_made_base_goes_and_its_download_stays() {
    let fails = Build { calls: Mutex::default(), provisions: false };
    build_linux_base_vm(&fails).await.unwrap_err();
    assert_eq!(
        *fails.calls.lock().unwrap(),
        ["delete", "create", "start", "stop", "delete", "remove-seed"],
        "the half-made computer and its first-boot disk go, the verified download stays"
    );
}

/// rust-only: a case main had until v0.75.0, "a failing step stops provisioning there"
#[tokio::test]
async fn a_failing_step_stops_provisioning_there() {
    let context = Context::new(|command| exit(i32::from(command.contains("useradd"))));
    let failed = provision_linux_base(&context, &|_| {}).await.unwrap_err();
    assert!(failed.message.contains("bot_shell_user"), "{}", failed.message);
    assert!(!context.events().contains(&Event::Stop), "no later step ran");
}

/// rust-only: a case main had until v0.75.0, "the restore image is deleted only after the base is complete"
#[tokio::test]
async fn the_image_is_deleted_only_after_the_base_is_complete() {
    let works = Build { calls: Mutex::default(), provisions: true };
    build_linux_base_vm(&works).await.unwrap();
    assert_eq!(*works.calls.lock().unwrap(), ["delete", "create", "start", "remove-seed", "remove-image"]);
}

/// ts: Linux guest VNC unit disables TCP (-rfbport -1), binds a mode-0600 Unix socket with VncAuth, and refreshes its password on stdin
#[test]
fn the_guests_screen_server_listens_on_a_private_socket_with_this_runs_password() {
    let unit = linux_guest_vnc_unit();
    for line in [r#"Environment="DISPLAY=:0""#, r#"Environment="XAUTHORITY=/home/lume/.Xauthority""#] {
        assert!(unit.lines().any(|found| found == line), "{line} missing:\n{unit}");
    }
    assert!(unit.contains(&format!("-rfbport -1 -rfbunixpath {BOT_COMPUTER_LINUX_VNC_SOCKET} -rfbunixmode 0600")));
    assert!(unit.contains(&format!("-SecurityTypes VncAuth -PasswordFile {BOT_COMPUTER_LINUX_VNC_PASSWD}")));
    assert!(!unit.contains("SecurityTypes None"));

    let script = linux_guest_vnc_start_script();
    assert!(script.starts_with("IFS= read -r pw"), "the password comes on stdin:\n{script}");
    assert!(script.contains("/usr/bin/tigervncpasswd -f"));
    assert!(script.contains(&format!("systemctl --user restart '{BOT_COMPUTER_LINUX_VNC_SERVICE}'")));
    assert!(script.contains(&format!("[ -S '{BOT_COMPUTER_LINUX_VNC_SOCKET}' ]")));
}

/// ts: Linux shared_folder verifies VirtioFS host-to-guest and guest-to-host file round trips for both users and fails on 0700 or failed mount
#[cfg(unix)]
#[tokio::test]
async fn the_shared_folder_step_proves_files_cross_both_ways_and_leaves_none_behind() {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let set_mode = |path: &Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().join("bot-home");
    let computer = parent.join("Computer");
    std::fs::create_dir_all(&computer).unwrap();
    set_mode(&parent, 0o700);

    // The shared folder keeps the Mac's owner, so the guest's users get in as anybody else would.
    let guest = |folder: PathBuf, mounts: bool| {
        move |command: &str| {
            if !command.contains("/mnt/aiden-shared/Computer") {
                return exit(0);
            }
            assert!(!command.contains("|| true"), "a failed mount must not be ignored");
            assert!(command.contains("mountpoint -q"));
            if !mounts {
                return exit(32);
            }
            if std::fs::metadata(&folder).unwrap().permissions().mode() & 0o007 != 0o007 {
                return exit(1);
            }
            let nonce: String = command
                .split(".aiden-shared-host-")
                .nth(1)
                .expect("the step names the file the Mac wrote")
                .chars()
                .take_while(char::is_ascii_hexdigit)
                .collect();
            let from_mac = std::fs::read_to_string(folder.join(format!(".aiden-shared-host-{nonce}"))).unwrap();
            assert_eq!(from_mac.trim(), format!("aiden-host-{nonce}"));
            for user in ["lume", BOT_COMPUTER_LINUX_SHELL_USER] {
                let name = format!(".aiden-shared-guest-{user}-{nonce}");
                std::fs::write(folder.join(name), format!("aiden-guest-{user}-{nonce}\n")).unwrap();
            }
            exit(0)
        }
    };
    let left = || std::fs::read_dir(&computer).unwrap().count();
    for (folder_mode, mounts, works) in [(0o777, true, true), (0o700, true, false), (0o777, false, false)] {
        set_mode(&computer, folder_mode);
        let mut context = Context::new(guest(computer.clone(), mounts));
        context.shared_dir = Some(computer.clone());
        let made = provision_linux_base(&context, &|_| {}).await;
        match made {
            Ok(()) => assert!(works, "mode {folder_mode:o}, mounted {mounts}"),
            Err(error) => {
                assert!(!works, "mode {folder_mode:o}, mounted {mounts}: {}", error.message);
                assert_eq!(error.code, BotComputerErrorCode::StartFailed);
                assert!(error.message.contains("shared_folder"), "{}", error.message);
            }
        }
        assert_eq!(left(), 0, "the probe files are gone");
    }
    assert_eq!(mode(&parent), 0o700, "the folder around it stays private");
}
