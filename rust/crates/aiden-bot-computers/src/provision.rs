//! Making the shared Debian 13 + XFCE base computer after `lume create --os linux`
//! (`main/services/bot-computers/provision.ts`).
//!
//! Cloud-init puts Aiden's SSH key and a random sudo password on the disk at first boot. Aiden then
//! pins the guest's SSH host key and runs every step over system ssh. The sudo password only ever
//! travels on stdin, never in a command line.

use async_trait::async_trait;
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use crate::bounded_process::CancelToken;
use crate::release::{AptSnapshot, BOT_COMPUTER_LINUX_APT_SNAPSHOT};
use crate::ssh::{BOT_COMPUTER_GUEST_USER, BOT_COMPUTER_HOST_KEY_ALIAS, quote_remote_arg};
use crate::types::BOT_COMPUTER_LINUX_SHELL_USER;
use crate::types::{BotComputerError, BotComputerErrorCode, BotComputerGuestCommandResult};

pub const BOT_COMPUTER_LINUX_SHARED_MOUNT: &str = "/mnt/aiden-shared";
/// The tag Lume shares the Computer folder under; it appears inside the mount as `Computer`.
pub const BOT_COMPUTER_LINUX_VIRTIOFS_TAG: &str = "com.apple.virtio-fs.automount";
pub const BOT_COMPUTER_LINUX_SHARED_TARGET: &str = "/mnt/aiden-shared/Computer";
pub const BOT_COMPUTER_LINUX_BOTS_TARGET: &str = "/mnt/aiden-shared/Computer/bots";

/// The guest's own screen server. Lume's listens on every address, so it stays off; this one
/// listens on a socket only the desktop user can open, and Aiden reaches it through ssh.
pub const BOT_COMPUTER_LINUX_VNC_DIR: &str = "/home/lume/.local/share/aiden";
pub const BOT_COMPUTER_LINUX_VNC_SOCKET: &str = "/home/lume/.local/share/aiden/vnc.sock";
pub const BOT_COMPUTER_LINUX_VNC_PASSWD: &str = "/home/lume/.local/share/aiden/vnc.passwd";
pub const BOT_COMPUTER_LINUX_VNC_SERVICE: &str = "aiden-vnc.service";

const SUDO: &str = "/usr/bin/sudo -S -p ''";
const HOME: &str = "/home/lume";

/// The user service that shares `DISPLAY=:0` over the private socket (`linuxGuestVncUnit`).
pub fn linux_guest_vnc_unit() -> String {
    [
        "[Unit]".to_owned(),
        "Description=Aiden Bot Computer X11 VNC Server".to_owned(),
        "After=graphical-session.target".to_owned(),
        String::new(),
        "[Service]".to_owned(),
        "Type=simple".to_owned(),
        r#"Environment="DISPLAY=:0""#.to_owned(),
        format!(r#"Environment="XAUTHORITY={HOME}/.Xauthority""#),
        format!("ExecStartPre=/bin/rm -f {BOT_COMPUTER_LINUX_VNC_SOCKET}"),
        format!(
            "ExecStart=/usr/bin/X0tigervnc -display :0 -rfbport -1 -rfbunixpath {BOT_COMPUTER_LINUX_VNC_SOCKET} -rfbunixmode 0600 -SecurityTypes VncAuth -PasswordFile {BOT_COMPUTER_LINUX_VNC_PASSWD} -AlwaysShared"
        ),
        "Restart=on-failure".to_owned(),
        "RestartSec=1".to_owned(),
        "StartLimitIntervalSec=0".to_owned(),
        String::new(),
        "[Install]".to_owned(),
        "WantedBy=default.target".to_owned(),
    ]
    .join("\n")
}

/// Run over ssh with this run's screen password on stdin: replaces the password file, waits for the
/// desktop, starts the screen server and waits for its socket (`linuxGuestVncStartScript`).
pub fn linux_guest_vnc_start_script() -> String {
    let dir = quote_remote_arg(BOT_COMPUTER_LINUX_VNC_DIR);
    let passwd = quote_remote_arg(BOT_COMPUTER_LINUX_VNC_PASSWD);
    let sock = quote_remote_arg(BOT_COMPUTER_LINUX_VNC_SOCKET);
    let service = quote_remote_arg(BOT_COMPUTER_LINUX_VNC_SERVICE);
    [
        "IFS= read -r pw || exit 64".to_owned(),
        format!("umask 077 && mkdir -p {dir} && chmod 700 {dir}"),
        format!(r#"printf '%s\n' "$pw" | /usr/bin/tigervncpasswd -f > {passwd}.tmp || exit 65"#),
        format!("chmod 600 {passwd}.tmp && mv -f {passwd}.tmp {passwd}"),
        r#"u="$(id -un)" && uid="$(id -u)""#.to_owned(),
        r#"for i in $(seq 1 30); do if [ -s "$HOME/.Xauthority" ] && pgrep -u "$u" xfce4-session >/dev/null 2>&1; then break; fi; sleep 1; done"#.to_owned(),
        r#"[ -s "$HOME/.Xauthority" ] || exit 66"#.to_owned(),
        r#"export XDG_RUNTIME_DIR="/run/user/$uid""#.to_owned(),
        r#"export DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$uid/bus""#.to_owned(),
        format!("systemctl --user daemon-reload && systemctl --user restart {service} || exit 67"),
        format!(
            "for i in $(seq 1 30); do if systemctl --user is-active --quiet {service} && [ -S {sock} ]; then exit 0; fi; sleep 0.5; done"
        ),
        "exit 68".to_owned(),
    ]
    .join("\n")
}

/// The desktop, browsers, accessibility bus, screen server and fonts, from the pinned mirrors.
pub const BOT_COMPUTER_LINUX_DESKTOP_PACKAGES: &[&str] = &[
    "openssh-server",
    "xfce4",
    "xfce4-terminal",
    "lightdm",
    "dbus-x11",
    "xserver-xorg",
    "tigervnc-scraping-server",
    "tigervnc-tools",
    "chromium",
    "firefox-esr",
    "at-spi2-core",
    "libatk-adaptor",
    "fonts-dejavu-core",
    "fonts-noto-core",
];

/// `LinuxProvisionStepId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxProvisionStep {
    CaptureHostKey,
    WaitCloudInit,
    HardenSshd,
    InstallPackages,
    ConfigureDesktop,
    BotShellUser,
    SharedFolder,
    VerifyDesktop,
    GuestDriver,
    ShutDown,
}

impl LinuxProvisionStep {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CaptureHostKey => "capture_host_key",
            Self::WaitCloudInit => "wait_cloud_init",
            Self::HardenSshd => "harden_sshd",
            Self::InstallPackages => "install_packages",
            Self::ConfigureDesktop => "configure_desktop",
            Self::BotShellUser => "bot_shell_user",
            Self::SharedFolder => "shared_folder",
            Self::VerifyDesktop => "verify_desktop",
            Self::GuestDriver => "guest_driver",
            Self::ShutDown => "shut_down",
        }
    }
}

/// `LINUX_BASE_PROVISION_STEPS`.
pub const LINUX_BASE_PROVISION_STEPS: &[LinuxProvisionStep] = &[
    LinuxProvisionStep::CaptureHostKey,
    LinuxProvisionStep::WaitCloudInit,
    LinuxProvisionStep::HardenSshd,
    LinuxProvisionStep::InstallPackages,
    LinuxProvisionStep::ConfigureDesktop,
    LinuxProvisionStep::BotShellUser,
    LinuxProvisionStep::SharedFolder,
    LinuxProvisionStep::VerifyDesktop,
    LinuxProvisionStep::GuestDriver,
    LinuxProvisionStep::ShutDown,
];

/// What a step needs from the host (`LinuxProvisionContext`).
#[async_trait]
pub trait LinuxProvisionContext: Send + Sync {
    /// The guest's `ssh-ed25519` host key, read over Lume's private VM network.
    async fn scan_host_key(&self) -> Result<String, BotComputerError>;
    async fn write_known_host(&self, host_public_key: &str) -> Result<(), BotComputerError>;
    /// System ssh with Aiden's key; `stdin` carries the sudo password.
    async fn guest_ssh(
        &self,
        command: &str,
        stdin: Option<&str>,
        timeout_ms: u64,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError>;
    /// Stop the base and wait for it to shut down cleanly.
    async fn stop_base(&self) -> Result<(), BotComputerError>;
    fn public_key(&self) -> &str;
    fn password(&self) -> &str;
    fn snapshot(&self) -> AptSnapshot<'_> {
        BOT_COMPUTER_LINUX_APT_SNAPSHOT
    }
    /// The Mac's side of the shared folder, to prove files cross it both ways.
    fn shared_dir(&self) -> Option<&Path> {
        None
    }
    /// Installs the guest's cua-driver. A base without it still works from the screen alone.
    async fn install_guest_driver(&self) -> Result<(), BotComputerError> {
        Ok(())
    }
    fn cancel(&self) -> Option<&CancelToken> {
        None
    }
}

fn invalid(message: &str) -> BotComputerError {
    BotComputerError::new(BotComputerErrorCode::Invalid, message)
}

fn cancelled() -> BotComputerError {
    BotComputerError::new(BotComputerErrorCode::Cancelled, "Setting up Bot computers was cancelled.")
}

fn check_step(step: LinuxProvisionStep, result: &BotComputerGuestCommandResult) -> Result<(), BotComputerError> {
    if result.exit_code == Some(0) && !result.timed_out {
        return Ok(());
    }
    let detail = if result.timed_out {
        "it timed out".to_owned()
    } else {
        format!("exit {}", result.exit_code.map_or_else(|| "null".to_owned(), |code| code.to_string()))
    };
    Err(BotComputerError::new(
        BotComputerErrorCode::StartFailed,
        format!("Preparing the Linux base computer failed at \"{}\" ({detail}).", step.as_str()),
    ))
}

static CODENAME_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9-]+$").expect("codename regex"));

fn mirror_url(raw: &str) -> Result<String, BotComputerError> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(invalid("APT snapshot URLs must not contain whitespace or control characters."));
    }
    let plain = || invalid("APT snapshot URLs must be plain https URLs.");
    let url = url::Url::parse(raw).map_err(|_| plain())?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(plain());
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// `printf '%s\n' <text> > <path>`, both quoted for the guest's shell.
fn write_file(text: &str, path: &str) -> String {
    format!(r"printf '%s\n' {} > {path}", quote_remote_arg(text))
}

fn wait_cloud_init_script(public_key: &str) -> String {
    let line = quote_remote_arg(&format!("{public_key} {BOT_COMPUTER_HOST_KEY_ALIAS}"));
    [
        r#"if command -v cloud-init >/dev/null 2>&1; then cloud-init status --wait >/dev/null 2>&1 || [ "$?" -eq 2 ]; fi"#.to_owned(),
        r#"umask 077 && mkdir -p "$HOME/.ssh" && touch "$HOME/.ssh/authorized_keys""#.to_owned(),
        format!(
            r#"(grep -qxF {line} "$HOME/.ssh/authorized_keys" || printf '%s\n' {line} >> "$HOME/.ssh/authorized_keys")"#
        ),
        r#"chmod 700 "$HOME/.ssh" && chmod 600 "$HOME/.ssh/authorized_keys""#.to_owned(),
    ]
    .join(" && ")
}

/// Runs as root through its own `sh -c '…'`, so nothing in it may use a single quote.
fn harden_sshd_script() -> String {
    let lines = [
        "# Written by Aiden: Bot computers accept key logins only.",
        "PasswordAuthentication no",
        "KbdInteractiveAuthentication no",
        "PermitRootLogin no",
        "PubkeyAuthentication yes",
        "AllowStreamLocalForwarding yes",
        "GatewayPorts no",
    ]
    .map(|line| format!("\"{line}\" "))
    .concat();
    format!(
        r#"{SUDO} /bin/sh -c 'umask 022 && mkdir -p /etc/ssh/sshd_config.d && printf "%s\n" {lines}> {BOT_COMPUTER_SSHD_DROP_IN} && (systemctl reload ssh >/dev/null 2>&1 || systemctl reload sshd >/dev/null 2>&1 || true) && /usr/sbin/sshd -T 2>/dev/null | grep -qx "passwordauthentication no"'"#
    )
}

fn install_packages_script(snapshot: AptSnapshot<'_>) -> Result<String, BotComputerError> {
    if !CODENAME_RE.is_match(snapshot.codename) {
        return Err(invalid("The Debian codename is malformed."));
    }
    let codename = snapshot.codename;
    let sources = format!(
        "deb {} {codename} main contrib non-free-firmware\ndeb {} {codename}-security main contrib non-free-firmware",
        mirror_url(snapshot.archive_url)?,
        mirror_url(snapshot.security_url)?
    );
    Ok([
        "rm -f /etc/apt/sources.list.d/debian.sources /etc/apt/sources.list.d/*.sources".to_owned(),
        write_file(&sources, "/etc/apt/sources.list"),
        // The mirrors are frozen, so their release files are past their own expiry.
        write_file("Acquire::Check-Valid-Until \"false\";", "/etc/apt/apt.conf.d/99-aiden-snapshot"),
        "export DEBIAN_FRONTEND=noninteractive".to_owned(),
        "apt-get update -o Acquire::Retries=3".to_owned(),
        format!("apt-get install -y --no-install-recommends {}", BOT_COMPUTER_LINUX_DESKTOP_PACKAGES.join(" ")),
        "apt-get clean".to_owned(),
    ]
    .join(" && "))
}

const ATSPI_ENV: &str =
    "GTK_MODULES=gail:atk-bridge\nGNOME_ACCESSIBILITY=1\nQT_ACCESSIBILITY=1\nACCESSIBILITY_ENABLED=1";

const SESSION_PREP: &str = "#!/bin/sh
xset s off -dpms s noblank 2>/dev/null || true
xfconf-query -c xfce4-screensaver -p /saver/enabled -n -t bool -s false 2>/dev/null || true
xfconf-query -c xfce4-screensaver -p /lock/enabled -n -t bool -s false 2>/dev/null || true
xfconf-query -c xfce4-power-manager -p /xfce4-power-manager/dpms-enabled -n -t bool -s false 2>/dev/null || true
xfconf-query -c xfce4-power-manager -p /xfce4-power-manager/blank-on-ac -n -t int -s 0 2>/dev/null || true
xfconf-query -c xfce4-power-manager -p /xfce4-power-manager/lock-screen-suspend-hibernate -n -t bool -s false 2>/dev/null || true";

const SESSION_PREP_ENTRY: &str = "[Desktop Entry]
Type=Application
Name=Aiden Session Prep
Exec=/usr/local/bin/aiden-session-prep
X-GNOME-Autostart-enabled=true";

/// Cloud-init's own config names the base's MAC address, and a clone gets a new one: it would never
/// get an address. This matches any `en*` interface.
const NETPLAN_DHCP: &str = "network:
  version: 2
  ethernets:
    aiden-virtio:
      match:
        name: \"en*\"
      dhcp4: true
      dhcp-identifier: mac";

fn configure_desktop_script() -> String {
    let user = BOT_COMPUTER_GUEST_USER;
    let autologin = format!("[Seat:*]\nautologin-user={user}\nautologin-user-timeout=0\nuser-session=xfce");
    let profile = ATSPI_ENV.split('\n').map(|line| format!("export {line}")).collect::<Vec<_>>().join("\n");
    let unit_dir = format!("{HOME}/.config/systemd/user");
    let unit_dir_arg = quote_remote_arg(&unit_dir);
    let unit = quote_remote_arg(&format!("{unit_dir}/{BOT_COMPUTER_LINUX_VNC_SERVICE}"));
    [
        "umask 022".to_owned(),
        "mkdir -p /etc/lightdm/lightdm.conf.d /etc/environment.d /etc/profile.d /etc/apt/apt.conf.d /etc/xdg/autostart /etc/cloud/cloud.cfg.d /etc/netplan /usr/local/bin".to_owned(),
        write_file(&autologin, "/etc/lightdm/lightdm.conf.d/50-aiden-autologin.conf"),
        write_file(ATSPI_ENV, "/etc/environment.d/50-aiden-atspi.conf"),
        write_file(&profile, "/etc/profile.d/aiden-atspi.sh"),
        write_file(
            "APT::Periodic::Update-Package-Lists \"0\";\nAPT::Periodic::Unattended-Upgrade \"0\";",
            "/etc/apt/apt.conf.d/20auto-upgrades",
        ),
        write_file(SESSION_PREP, "/usr/local/bin/aiden-session-prep"),
        "chmod 755 /usr/local/bin/aiden-session-prep".to_owned(),
        write_file(SESSION_PREP_ENTRY, "/etc/xdg/autostart/aiden-no-lock.desktop"),
        format!("install -d -m 755 -o {user} -g {user} {HOME}/.local {HOME}/.local/share"),
        format!("install -d -m 700 -o {user} -g {user} {}", quote_remote_arg(BOT_COMPUTER_LINUX_VNC_DIR)),
        format!("install -d -m 755 -o {user} -g {user} {HOME}/.config {HOME}/.config/systemd {unit_dir_arg}"),
        write_file(&linux_guest_vnc_unit(), &unit),
        format!("chown {user}:{user} {unit} && chmod 644 {unit}"),
        format!("loginctl enable-linger {user} >/dev/null 2>&1 || true"),
        write_file("network: {config: disabled}", "/etc/cloud/cloud.cfg.d/99-disable-network-config.cfg"),
        "rm -f /etc/netplan/50-cloud-init.yaml".to_owned(),
        write_file(NETPLAN_DHCP, "/etc/netplan/50-aiden-dhcp.yaml"),
        "chmod 600 /etc/netplan/50-aiden-dhcp.yaml".to_owned(),
        "if command -v netplan >/dev/null 2>&1; then netplan generate >/dev/null 2>&1 || true; fi".to_owned(),
        "systemctl set-default graphical.target >/dev/null 2>&1 || true".to_owned(),
        "systemctl enable lightdm >/dev/null 2>&1 || true".to_owned(),
        "systemctl mask sleep.target suspend.target hibernate.target hybrid-sleep.target >/dev/null 2>&1 || true".to_owned(),
        "systemctl disable --now apt-daily.timer apt-daily-upgrade.timer unattended-upgrades.service >/dev/null 2>&1 || true".to_owned(),
        "systemctl restart lightdm >/dev/null 2>&1 || true".to_owned(),
        format!(
            "for i in $(seq 1 30); do if [ -s {HOME}/.Xauthority ] && pgrep -u {user} xfce4-session >/dev/null 2>&1; then break; fi; sleep 1; done"
        ),
    ]
    .join(" && ")
}

/// A Bot's commands run as their own user without sudo, so signing in by hand can end all of them
/// without touching the desktop. `lume` may switch to that user and end its processes, nothing more.
fn bot_shell_user_script(public_key: &str) -> String {
    let user = BOT_COMPUTER_LINUX_SHELL_USER;
    let desktop = BOT_COMPUTER_GUEST_USER;
    let line = quote_remote_arg(&format!("{public_key} {BOT_COMPUTER_HOST_KEY_ALIAS}"));
    let sudoers = format!(
        "# Written by Aiden: scoped Bot shell isolation (decision 4a).\n{desktop} ALL=({user}) NOPASSWD: ALL\n{desktop} ALL=(root) NOPASSWD: /usr/bin/pkill -KILL -u {user}, /usr/bin/pkill -0 -u {user}, /usr/bin/pgrep -u {user}"
    );
    // Sorts after cloud-init's `90-cloud-init-users`: the last matching sudoers rule wins.
    let rules = "/etc/sudoers.d/99-aiden-bot-shell";
    [
        format!("if ! id -u {user} >/dev/null 2>&1; then useradd -m -s /bin/bash -U {user}; fi"),
        format!("chmod 700 {HOME} /home/{user}"),
        format!("passwd -l {user} >/dev/null 2>&1 || true"),
        format!("deluser {user} sudo >/dev/null 2>&1 || true"),
        format!("install -d -m 700 -o {user} -g {user} /home/{user}/.ssh"),
        format!("touch /home/{user}/.ssh/authorized_keys"),
        format!(
            r"(grep -qxF {line} /home/{user}/.ssh/authorized_keys || printf '%s\n' {line} >> /home/{user}/.ssh/authorized_keys)"
        ),
        format!("chown {user}:{user} /home/{user}/.ssh/authorized_keys"),
        format!("chmod 600 /home/{user}/.ssh/authorized_keys"),
        write_file(&sudoers, &format!("{rules}.tmp")),
        format!("chmod 440 {rules}.tmp"),
        format!("if command -v visudo >/dev/null 2>&1; then visudo -cf {rules}.tmp >/dev/null; fi"),
        format!("mv -f {rules}.tmp {rules}"),
        "rm -f /etc/sudoers.d/90-aiden-bot-shell".to_owned(),
    ]
    .join(" && ")
}

/// One guest user's half of the shared-folder check.
struct FolderProbe {
    user: &'static str,
    file_name: String,
    token: String,
}

fn shared_folder_script(nonce: &str, host_file: Option<(&str, &str)>, probes: &[FolderProbe]) -> String {
    let mount = quote_remote_arg(BOT_COMPUTER_LINUX_SHARED_MOUNT);
    let target = quote_remote_arg(BOT_COMPUTER_LINUX_SHARED_TARGET);
    let bots = quote_remote_arg(BOT_COMPUTER_LINUX_BOTS_TARGET);
    let fstab = quote_remote_arg(&format!(
        "{BOT_COMPUTER_LINUX_VIRTIOFS_TAG} {BOT_COMPUTER_LINUX_SHARED_MOUNT} virtiofs rw,nofail,x-systemd.automount 0 0"
    ));
    let users = probes.iter().map(|probe| probe.user).collect::<Vec<_>>().join(" ");
    let shell_user = BOT_COMPUTER_LINUX_SHELL_USER;
    let mut lines = vec![
        format!("mkdir -p {mount}"),
        format!(r"(grep -qxF {fstab} /etc/fstab || printf '%s\n' {fstab} >> /etc/fstab)"),
        format!("(mountpoint -q {mount} || mount {mount})"),
        format!("mountpoint -q {mount}"),
        format!("[ -d {target} ]"),
        format!(
            r#"for u in {users}; do s="/home/$u/Shared"; if [ -L "$s" ] || [ ! -e "$s" ]; then ln -sfn {target} "$s" && chown -h "$u:$u" "$s"; else exit 65; fi; done"#
        ),
        format!(
            r#"for u in {users}; do b="/home/$u/Bots"; if [ -L "$b" ] || [ ! -e "$b" ]; then ln -sfn {bots} "$b" && chown -h "$u:$u" "$b"; else exit 65; fi; done"#
        ),
        format!(
            r#"b="/home/{shell_user}/bots"; if [ -L "$b" ] || [ ! -e "$b" ]; then ln -sfn {bots} "$b" && chown -h "{shell_user}:{shell_user}" "$b"; else exit 65; fi"#
        ),
    ];
    for FolderProbe { user, file_name, token } in probes {
        let shared = format!("/home/{user}/Shared");
        let token = quote_remote_arg(token);
        let command = if let Some((host_name, host_token)) = host_file {
            let from_mac = quote_remote_arg(&format!("{shared}/{host_name}"));
            let to_mac = quote_remote_arg(&format!("{shared}/{file_name}"));
            format!(
                r#"[ "$(cat {from_mac})" = {} ] && printf '%s\n' {token} > {to_mac} && chmod 644 {to_mac}"#,
                quote_remote_arg(host_token)
            )
        } else {
            let scratch = quote_remote_arg(&format!("{shared}/.aiden-probe-{user}-{nonce}"));
            format!(r#"printf '%s\n' {token} > {scratch} && [ "$(cat {scratch})" = {token} ] && rm -f {scratch}"#)
        };
        lines.push(format!("su -s /bin/sh {user} -c {}", quote_remote_arg(&command)));
    }
    lines.join(" && ")
}

/// Probe files, removed whatever happens to the step.
struct RemoveFiles(Vec<PathBuf>);

impl Drop for RemoveFiles {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Mount the shared folder, link it into both users' homes, and prove each of them reads a file the
/// Mac wrote and writes one the Mac can read.
async fn share_folder(context: &dyn LinuxProvisionContext) -> Result<(), BotComputerError> {
    let mut raw = [0u8; 8];
    getrandom::fill(&mut raw).expect("the system random source");
    let nonce: String = raw.iter().map(|byte| format!("{byte:02x}")).collect();
    let host_name = format!(".aiden-shared-host-{nonce}");
    let host_token = format!("aiden-host-{nonce}");
    let probes = [BOT_COMPUTER_GUEST_USER, BOT_COMPUTER_LINUX_SHELL_USER].map(|user| FolderProbe {
        user,
        file_name: format!(".aiden-shared-guest-{user}-{nonce}"),
        token: format!("aiden-guest-{user}-{nonce}"),
    });
    let shared_dir = context.shared_dir();
    let _cleanup = RemoveFiles(shared_dir.map_or_else(Vec::new, |dir| {
        probes.iter().map(|probe| dir.join(&probe.file_name)).chain([dir.join(&host_name)]).collect()
    }));
    if let Some(dir) = shared_dir {
        let failed = |_| {
            BotComputerError::new(
                BotComputerErrorCode::StartFailed,
                "Aiden couldn't write to the base computer's shared folder.",
            )
        };
        let path = dir.join(&host_name);
        std::fs::write(&path, format!("{host_token}\n")).map_err(failed)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).map_err(failed)?;
        }
    }
    let host_file = shared_dir.map(|_| (host_name.as_str(), host_token.as_str()));
    run_as_root(context, LinuxProvisionStep::SharedFolder, &shared_folder_script(&nonce, host_file, &probes), 60_000)
        .await?;
    let Some(dir) = shared_dir else { return Ok(()) };
    for FolderProbe { user, file_name, token } in &probes {
        let written = std::fs::read_to_string(dir.join(file_name)).unwrap_or_default();
        if written.trim() != token {
            return Err(BotComputerError::new(
                BotComputerErrorCode::StartFailed,
                format!(
                    "Preparing the base computer failed at \"shared_folder\" ({user} guest-to-host file was unreadable)."
                ),
            ));
        }
    }
    Ok(())
}

fn verify_desktop_script() -> String {
    [
        "command -v xfce4-session >/dev/null".to_owned(),
        "command -v X0tigervnc >/dev/null".to_owned(),
        "command -v tigervncpasswd >/dev/null".to_owned(),
        "command -v chromium >/dev/null".to_owned(),
        "command -v firefox-esr >/dev/null".to_owned(),
        format!("id -u {BOT_COMPUTER_LINUX_SHELL_USER} >/dev/null"),
        r#"/usr/sbin/sshd -T 2>/dev/null | grep -qx "passwordauthentication no""#.to_owned(),
        "systemctl is-active --quiet lightdm || systemctl start lightdm >/dev/null 2>&1 || true".to_owned(),
    ]
    .join(" && ")
}

/// A guest command that is already complete, with the sudo password on its stdin.
async fn run_with_password(
    context: &dyn LinuxProvisionContext,
    step: LinuxProvisionStep,
    command: &str,
    timeout_ms: u64,
) -> Result<(), BotComputerError> {
    let stdin = format!("{}\n", context.password());
    check_step(step, &context.guest_ssh(command, Some(&stdin), timeout_ms).await?)
}

async fn run_as_root(
    context: &dyn LinuxProvisionContext,
    step: LinuxProvisionStep,
    script: &str,
    timeout_ms: u64,
) -> Result<(), BotComputerError> {
    run_with_password(context, step, &format!("{SUDO} /bin/sh -c {}", quote_remote_arg(script)), timeout_ms).await
}

async fn run_step(context: &dyn LinuxProvisionContext, step: LinuxProvisionStep) -> Result<(), BotComputerError> {
    match step {
        LinuxProvisionStep::CaptureHostKey => {
            let host_key = context.scan_host_key().await?;
            context.write_known_host(&host_key).await
        }
        LinuxProvisionStep::WaitCloudInit => {
            let script = wait_cloud_init_script(context.public_key());
            check_step(step, &context.guest_ssh(&script, None, 15 * 60_000).await?)
        }
        LinuxProvisionStep::HardenSshd => run_with_password(context, step, &harden_sshd_script(), 60_000).await,
        LinuxProvisionStep::InstallPackages => {
            run_as_root(context, step, &install_packages_script(context.snapshot())?, 20 * 60_000).await
        }
        LinuxProvisionStep::ConfigureDesktop => run_as_root(context, step, &configure_desktop_script(), 120_000).await,
        LinuxProvisionStep::BotShellUser => {
            run_as_root(context, step, &bot_shell_user_script(context.public_key()), 60_000).await
        }
        LinuxProvisionStep::SharedFolder => share_folder(context).await,
        LinuxProvisionStep::VerifyDesktop => run_as_root(context, step, &verify_desktop_script(), 60_000).await,
        LinuxProvisionStep::GuestDriver => context.install_guest_driver().await,
        LinuxProvisionStep::ShutDown => {
            // `lume stop` ends a Linux VM in about a second, before ext4 has written everything.
            run_with_password(context, step, &format!("{SUDO} /bin/sh -c 'sync && sync'"), 30_000).await?;
            context.stop_base().await
        }
    }
}

/// Every step in order, stopping at the first failure or Cancel (`provisionLinuxBase`).
pub async fn provision_linux_base(
    context: &dyn LinuxProvisionContext,
    on_step: &(dyn Fn(LinuxProvisionStep) + Send + Sync),
) -> Result<(), BotComputerError> {
    for &step in LINUX_BASE_PROVISION_STEPS {
        if context.cancel().is_some_and(CancelToken::is_cancelled) {
            return Err(cancelled());
        }
        on_step(step);
        run_step(context, step).await?;
    }
    Ok(())
}

/// Where a base build is (`onStep`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxBasePhase {
    Create,
    Provision(Option<LinuxProvisionStep>),
}

/// `LinuxBaseBuildDependencies`.
#[async_trait]
pub trait LinuxBaseBuild: Send + Sync {
    /// Remove a leftover VM of the same name; none is fine.
    async fn delete_vm(&self) -> Result<(), BotComputerError>;
    /// Create the VM, put the grown image in place as its disk, and write the first-boot disk.
    async fn create(&self) -> Result<(), BotComputerError>;
    /// Start it with the first-boot disk attached; resolves its address once ssh answers.
    async fn start(&self) -> Result<String, BotComputerError>;
    fn provision_context(&self, ip: &str) -> Box<dyn LinuxProvisionContext>;
    async fn stop(&self) -> Result<(), BotComputerError>;
    async fn remove_seed_iso(&self) -> Result<(), BotComputerError>;
    /// Delete the verified download, once the base is complete.
    async fn remove_image(&self) -> Result<(), BotComputerError>;
    fn on_step(&self, _phase: LinuxBasePhase) {}
    fn cancel(&self) -> Option<&CancelToken> {
        None
    }
}

/// Create, start, provision and shut down a base (`buildLinuxBaseVm`). A failure removes the
/// half-made VM and the first-boot disk, and keeps the download so a retry needs no network.
pub async fn build_linux_base_vm(build: &dyn LinuxBaseBuild) -> Result<(), BotComputerError> {
    let not_cancelled =
        || if build.cancel().is_some_and(CancelToken::is_cancelled) { Err(cancelled()) } else { Ok(()) };
    let made: Result<(), BotComputerError> = async {
        not_cancelled()?;
        build.on_step(LinuxBasePhase::Create);
        build.delete_vm().await?;
        build.create().await?;
        not_cancelled()?;
        build.on_step(LinuxBasePhase::Provision(None));
        let ip = build.start().await?;
        not_cancelled()?;
        let context = build.provision_context(&ip);
        let on_step = |step| build.on_step(LinuxBasePhase::Provision(Some(step)));
        provision_linux_base(context.as_ref(), &on_step).await
    }
    .await;
    if made.is_err() {
        let _ = build.stop().await;
        let _ = build.delete_vm().await;
    }
    let _ = build.remove_seed_iso().await;
    made?;
    build.remove_image().await
}

pub const BOT_COMPUTER_SSHD_DROP_IN: &str = "/etc/ssh/sshd_config.d/100-aiden.conf";

const PASSWORD_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
const PASSWORD_CHARS: usize = 32;

/// A random guest password from an alphabet without lookalikes (`generateGuestPassword`).
pub fn generate_guest_password() -> String {
    // A byte past the last whole round of the alphabet would favour its first letters.
    let limit = 256 / PASSWORD_ALPHABET.len() * PASSWORD_ALPHABET.len();
    let mut password = String::with_capacity(PASSWORD_CHARS);
    while password.len() < PASSWORD_CHARS {
        let mut raw = [0u8; PASSWORD_CHARS];
        getrandom::fill(&mut raw).expect("the system random source");
        let letters = raw.iter().map(|byte| usize::from(*byte)).filter(|byte| *byte < limit);
        password.extend(
            letters
                .map(|byte| char::from(PASSWORD_ALPHABET[byte % PASSWORD_ALPHABET.len()]))
                .take(PASSWORD_CHARS - password.len()),
        );
    }
    password
}

/// Put a verified Debian disk in place and grow it sparsely to `target_bytes`
/// (`prepareLinuxBaseDisk`). Debian grows its own partition on first boot. `std::fs::copy` clones on
/// APFS, so the copy takes no extra space there.
pub fn prepare_linux_base_disk(source: &Path, target: &Path, target_bytes: u64) -> Result<(), BotComputerError> {
    let (true, true, Some(folder), Some(name)) =
        (source.is_absolute(), target.is_absolute(), target.parent(), target.file_name())
    else {
        return Err(invalid("Linux disk paths must be absolute."));
    };
    let info = std::fs::symlink_metadata(source).ok().filter(std::fs::Metadata::is_file);
    let Some(info) = info else {
        return Err(invalid("The verified Debian disk image is missing."));
    };
    if target_bytes < info.len() {
        return Err(invalid("Target Linux disk size must be at least as large as the source image."));
    }
    let staging = folder.join(format!("{}.aiden-tmp-{}", name.to_string_lossy(), uuid::Uuid::new_v4()));
    let place = || -> std::io::Result<()> {
        std::fs::create_dir_all(folder)?;
        std::fs::copy(source, &staging)?;
        std::fs::OpenOptions::new().write(true).open(&staging)?.set_len(target_bytes)?;
        std::fs::rename(&staging, target)
    };
    place().map_err(|error| {
        let _ = std::fs::remove_file(&staging);
        BotComputerError::new(BotComputerErrorCode::StartFailed, format!("Aiden couldn't prepare the disk: {error}"))
    })
}
