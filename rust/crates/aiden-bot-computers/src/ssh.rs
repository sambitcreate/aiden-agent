//! Hardened system SSH client, key generation, known_hosts pinning, and guest command execution
//! (`main/services/bot-computers/ssh.ts`).

use async_trait::async_trait;
use regex::Regex;
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use tokio::time::Instant;

use crate::bounded_process::{
    BoundedProcessOptions, BoundedProcessResult, CancelToken, OverflowPolicy, run_bounded_process,
};
use crate::types::{BotComputerError, BotComputerErrorCode, BotComputerGuestCommandResult};

/// Fixed host key alias shared by the base and every clone.
pub const BOT_COMPUTER_HOST_KEY_ALIAS: &str = "aiden-bot-computer";
/// Fixed guest SSH user.
pub const BOT_COMPUTER_GUEST_USER: &str = "lume";

/// Paths under `<userData>/bot-computers/` for SSH keys and isolated HOME (`GuestSshPaths`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestSshPaths {
    pub private_key: PathBuf,
    pub public_key: PathBuf,
    pub known_hosts: PathBuf,
    pub home: PathBuf,
}

/// Build the standard SSH paths under `root` (`guestSshPaths`).
pub fn guest_ssh_paths(root: &Path) -> GuestSshPaths {
    GuestSshPaths {
        private_key: root.join("id_ed25519"),
        public_key: root.join("id_ed25519.pub"),
        known_hosts: root.join("known_hosts"),
        home: root.join("home"),
    }
}

/// POSIX single-quote escaping for a remote shell argument (`quoteRemoteArg`).
pub fn quote_remote_arg(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

fn config_path(value: &Path) -> Result<String, BotComputerError> {
    let s = value.to_string_lossy();
    if !value.is_absolute() || s.contains('"') || s.contains('\\') || s.contains('\0') || s.contains('\n') {
        return Err(BotComputerError::new(BotComputerErrorCode::Invalid, "The SSH file path can't be used."));
    }
    Ok(format!("\"{s}\""))
}

/// SSH target (`GuestSshTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestSshTarget {
    pub host: String,
    pub user: String,
}

/// Build hardened `/usr/bin/ssh` arguments (`guestSshArgs`).
pub fn guest_ssh_args(
    target: &GuestSshTarget,
    paths: &GuestSshPaths,
    connect_timeout_seconds: u32,
) -> Result<Vec<String>, BotComputerError> {
    if target.host.parse::<IpAddr>().is_err() {
        return Err(BotComputerError::new(
            BotComputerErrorCode::Invalid,
            "The computer's address is not an IP address.",
        ));
    }
    if target.user != BOT_COMPUTER_GUEST_USER {
        return Err(BotComputerError::new(BotComputerErrorCode::Invalid, "Unexpected guest user."));
    }
    Ok(vec![
        "-F".to_owned(),
        "/dev/null".to_owned(),
        "-i".to_owned(),
        paths.private_key.to_string_lossy().into_owned(),
        "-o".to_owned(),
        "IdentitiesOnly=yes".to_owned(),
        "-o".to_owned(),
        format!("UserKnownHostsFile={}", config_path(&paths.known_hosts)?),
        "-o".to_owned(),
        "GlobalKnownHostsFile=/dev/null".to_owned(),
        "-o".to_owned(),
        "StrictHostKeyChecking=yes".to_owned(),
        "-o".to_owned(),
        format!("HostKeyAlias={BOT_COMPUTER_HOST_KEY_ALIAS}"),
        "-o".to_owned(),
        "BatchMode=yes".to_owned(),
        "-o".to_owned(),
        "PasswordAuthentication=no".to_owned(),
        "-o".to_owned(),
        "KbdInteractiveAuthentication=no".to_owned(),
        "-o".to_owned(),
        "ForwardAgent=no".to_owned(),
        "-o".to_owned(),
        "ForwardX11=no".to_owned(),
        "-o".to_owned(),
        "ClearAllForwardings=yes".to_owned(),
        "-o".to_owned(),
        "UpdateHostKeys=no".to_owned(),
        "-o".to_owned(),
        format!("ConnectTimeout={connect_timeout_seconds}"),
        "-o".to_owned(),
        "ServerAliveInterval=15".to_owned(),
        "-o".to_owned(),
        "ServerAliveCountMax=2".to_owned(),
        "-o".to_owned(),
        "LogLevel=ERROR".to_owned(),
        "-l".to_owned(),
        target.user.clone(),
        "--".to_owned(),
        target.host.clone(),
    ])
}

static LC_VAR_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^LC_[A-Z]+$").expect("lc regex"));

/// Build isolated SSH environment (no `SSH_AUTH_SOCK`) (`guestSshEnvironment`).
pub fn guest_ssh_environment(base: &BTreeMap<String, String>, home: &Path) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert("PATH".to_owned(), "/usr/bin:/bin:/usr/sbin:/sbin".to_owned());
    env.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
    for (k, v) in base {
        let allowed = matches!(k.as_str(), "LANG" | "TMPDIR" | "USER") || LC_VAR_RE.is_match(k);
        if allowed && !v.is_empty() && !v.contains('\0') {
            env.insert(k.clone(), v.clone());
        }
    }
    env
}

/// Wrap a guest shell command under a remote `perl` alarm (`guestRemoteCommand`).
pub fn guest_remote_command(command: &str, timeout_ms: u64) -> Result<String, BotComputerError> {
    if command.is_empty() || command.contains('\0') {
        return Err(BotComputerError::new(BotComputerErrorCode::Invalid, "A guest command is required."));
    }
    let seconds = timeout_ms.div_ceil(1000).max(1);
    Ok(format!(
        "perl -e {} /bin/sh -c {}",
        quote_remote_arg(&format!("alarm {seconds}; exec @ARGV")),
        quote_remote_arg(command)
    ))
}

/// Process runner injected in tests.
#[async_trait]
pub trait ProcessRunner: Send + Sync {
    async fn run(
        &self,
        command: &str,
        args: &[String],
        options: BoundedProcessOptions,
    ) -> Result<BoundedProcessResult, BotComputerError>;
}

/// Default runner delegating to [`run_bounded_process`].
pub struct SystemProcessRunner;

#[async_trait]
impl ProcessRunner for SystemProcessRunner {
    async fn run(
        &self,
        command: &str,
        args: &[String],
        options: BoundedProcessOptions,
    ) -> Result<BoundedProcessResult, BotComputerError> {
        run_bounded_process(command, args, options).await
    }
}

/// Options for [`run_guest_command`].
pub struct GuestCommandOptions {
    pub timeout_ms: u64,
    pub max_output_bytes: usize,
    pub cancel: Option<CancelToken>,
    pub stdin: Option<String>,
    pub stdin_file: Option<PathBuf>,
}

/// Execute a command inside the guest over hardened system SSH (`runGuestCommand`).
pub async fn run_guest_command(
    target: &GuestSshTarget,
    command: &str,
    options: GuestCommandOptions,
    paths: &GuestSshPaths,
    env: BTreeMap<String, String>,
    ssh_command: Option<&str>,
    runner: &dyn ProcessRunner,
) -> Result<BotComputerGuestCommandResult, BotComputerError> {
    if options.timeout_ms == 0 {
        return Err(BotComputerError::new(BotComputerErrorCode::Invalid, "A guest command needs a timeout."));
    }
    if options.max_output_bytes == 0 {
        return Err(BotComputerError::new(BotComputerErrorCode::Invalid, "A guest command needs an output limit."));
    }
    let mut args = guest_ssh_args(target, paths, 10)?;
    args.push(guest_remote_command(command, options.timeout_ms)?);
    let started = Instant::now();
    let result = runner
        .run(
            ssh_command.unwrap_or("/usr/bin/ssh"),
            &args,
            BoundedProcessOptions {
                env,
                timeout_ms: options.timeout_ms.saturating_add(5_000),
                cancel: options.cancel,
                max_stdout_bytes: options.max_output_bytes,
                max_stderr_bytes: options.max_output_bytes.min(64 * 1024),
                overflow: OverflowPolicy::Truncate,
                stdin: options.stdin,
                stdin_file: options.stdin_file,
                cwd: None,
                on_spawn: None,
                kill_on_abort: false,
            },
        )
        .await?;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(BotComputerGuestCommandResult {
        exit_code: result.exit_code,
        stdout: result.stdout,
        stderr: result.stderr,
        truncated: result.truncated,
        timed_out: result.timed_out || (result.exit_code != Some(0) && elapsed_ms >= options.timeout_ms),
    })
}

static PUBKEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(ssh-ed25519) ([A-Za-z0-9+/]{60,100}={0,2})(?: [\x20-\x7e]{0,100})?$").expect("pubkey regex")
});

/// Parse one `ssh-ed25519` public key line (`parsePublicKey`).
pub fn parse_public_key(text: &str) -> Result<String, BotComputerError> {
    let line = text.trim().lines().next().unwrap_or("");
    let caps = PUBKEY_RE.captures(line).ok_or_else(|| {
        BotComputerError::new(BotComputerErrorCode::StartFailed, "The Bot computer key is unreadable.")
    })?;
    Ok(format!("{} {}", &caps[1], &caps[2]))
}

fn is_regular_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink())
}

fn set_mode_0600(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
}

/// Generate Aiden's ed25519 key pair once and keep it owner-only (`ensureKeyPair`).
pub async fn ensure_key_pair(
    paths: &GuestSshPaths,
    env: BTreeMap<String, String>,
    keygen_command: Option<&str>,
    runner: &dyn ProcessRunner,
    cancel: Option<CancelToken>,
) -> Result<String, BotComputerError> {
    if is_regular_file(&paths.private_key) && is_regular_file(&paths.public_key) {
        set_mode_0600(&paths.private_key);
        let pub_text = std::fs::read_to_string(&paths.public_key).map_err(|_| {
            BotComputerError::new(BotComputerErrorCode::StartFailed, "The Bot computer key is unreadable.")
        })?;
        return parse_public_key(&pub_text);
    }
    let _ = std::fs::remove_file(&paths.private_key);
    let _ = std::fs::remove_file(&paths.public_key);
    let args = vec![
        "-q".to_owned(),
        "-t".to_owned(),
        "ed25519".to_owned(),
        "-N".to_owned(),
        String::new(),
        "-C".to_owned(),
        BOT_COMPUTER_HOST_KEY_ALIAS.to_owned(),
        "-f".to_owned(),
        paths.private_key.to_string_lossy().into_owned(),
    ];
    let result = runner
        .run(
            keygen_command.unwrap_or("/usr/bin/ssh-keygen"),
            &args,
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
        return Err(BotComputerError::new(
            BotComputerErrorCode::StartFailed,
            "Aiden couldn't make the key for Bot computers.",
        ));
    }
    set_mode_0600(&paths.private_key);
    let pub_text = std::fs::read_to_string(&paths.public_key)
        .map_err(|_| BotComputerError::new(BotComputerErrorCode::StartFailed, "The Bot computer key is unreadable."))?;
    parse_public_key(&pub_text)
}

/// Pin a base's SSH host key under [`BOT_COMPUTER_HOST_KEY_ALIAS`] (`writeKnownHost`).
pub fn write_known_host(paths: &GuestSshPaths, host_public_key: &str) -> Result<(), BotComputerError> {
    let prefix = format!("{BOT_COMPUTER_HOST_KEY_ALIAS} ");
    let line = format!("{prefix}{}", parse_public_key(host_public_key)?);
    let mut pinned: Vec<String> = match std::fs::read_to_string(&paths.known_hosts) {
        Ok(raw) => raw
            .lines()
            .filter(|entry| {
                entry
                    .strip_prefix(&prefix)
                    .is_some_and(|rest| parse_public_key(rest).is_ok_and(|norm| format!("{prefix}{norm}") == *entry))
            })
            .map(str::to_owned)
            .collect(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(err) => return Err(BotComputerError::new(BotComputerErrorCode::StartFailed, err.to_string())),
    };
    if !pinned.contains(&line) {
        pinned.push(line);
    }
    if let Some(parent) = paths.known_hosts.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| BotComputerError::new(BotComputerErrorCode::StartFailed, e.to_string()))?;
    }
    let tmp = paths.known_hosts.with_extension(format!("tmp.{}", uuid::Uuid::new_v4()));
    let content = format!("{}\n", pinned.join("\n"));
    std::fs::write(&tmp, content.as_bytes())
        .map_err(|e| BotComputerError::new(BotComputerErrorCode::StartFailed, e.to_string()))?;
    set_mode_0600(&tmp);
    std::fs::rename(&tmp, &paths.known_hosts)
        .map_err(|e| BotComputerError::new(BotComputerErrorCode::StartFailed, e.to_string()))?;
    Ok(())
}
