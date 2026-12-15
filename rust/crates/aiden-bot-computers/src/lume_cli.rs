//! Lume CLI argv builder, allowlisted privacy environment, and runner (`main/services/bot-computers/lume-cli.ts`).

use regex::Regex;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, LazyLock};

use crate::bounded_process::{BoundedProcessOptions, CancelToken, OverflowPolicy, run_bounded_process};
use crate::types::{BotComputerError, BotComputerErrorCode};
use crate::vm_names::is_lume_vm_name_safe;

/// Fixed invocation for Lume (vendored binary, or fake in tests; never a PATH lookup).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LumeInvocation {
    pub command: String,
    pub prefix_args: Vec<String>,
}

/// Every Lume operation Aiden runs (no `serve`, `pull`, `update`, `push`, `ipsw`, or `setup`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LumeCommand {
    Create { name: String, ipsw: String, unattended: String },
    Clone { source: String, target: String },
    Run { name: String, vnc_password: String, shared_dir: String, log_file: Option<String> },
    Get { name: String },
    List,
    Stop { name: String, force: bool, timeout_seconds: Option<u32> },
    Delete { name: String },
    Ssh { name: String, command: String, timeout_seconds: Option<u32> },
}

impl LumeCommand {
    pub fn op_name(&self) -> &'static str {
        match self {
            Self::Create { .. } => "create",
            Self::Clone { .. } => "clone",
            Self::Run { .. } => "run",
            Self::Get { .. } => "get",
            Self::List => "list",
            Self::Stop { .. } => "stop",
            Self::Delete { .. } => "delete",
            Self::Ssh { .. } => "ssh",
        }
    }
}

/// Privacy environment variables set on every Lume child (`LUME_PRIVACY_ENVIRONMENT`).
pub const LUME_PRIVACY_ENVIRONMENT: &[(&str, &str)] =
    &[("LUME_TELEMETRY_ENABLED", "false"), ("LUME_UPDATE_CHECK", "false"), ("DO_NOT_TRACK", "1"), ("NO_COLOR", "1")];

static VNC_PASSWORD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9-]{8,64}$").expect("vnc password regex"));
static LC_VAR_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^LC_[A-Z]+$").expect("lc var regex"));

fn require_absolute<'a>(value: &'a str, what: &str) -> Result<&'a str, BotComputerError> {
    if value.is_empty() || value.contains('\0') || !Path::new(value).is_absolute() {
        return Err(BotComputerError::new(BotComputerErrorCode::Invalid, format!("{what} must be an absolute path.")));
    }
    Ok(value)
}

fn require_name(name: &str) -> Result<&str, BotComputerError> {
    if !is_lume_vm_name_safe(name) {
        return Err(BotComputerError::new(BotComputerErrorCode::Invalid, "That is not one of Aiden's computers."));
    }
    Ok(name)
}

fn require_seconds(value: Option<u32>, fallback: u32) -> Result<String, BotComputerError> {
    let seconds = value.unwrap_or(fallback);
    if seconds > 3_600 {
        return Err(BotComputerError::new(BotComputerErrorCode::Invalid, "A Lume timeout must be whole seconds."));
    }
    Ok(seconds.to_string())
}

/// Build the argv for one Lume command (`lumeArgs`).
pub fn lume_args(command: &LumeCommand, storage: &str) -> Result<Vec<String>, BotComputerError> {
    let storage = require_absolute(storage, "Aiden's VM storage")?;
    match command {
        LumeCommand::Create { name, ipsw, unattended } => {
            let ipsw = require_absolute(ipsw, "The restore image")?;
            if unattended != "tahoe" {
                return Err(BotComputerError::new(BotComputerErrorCode::Invalid, "Unknown unattended preset."));
            }
            Ok(vec![
                "create".to_owned(),
                require_name(name)?.to_owned(),
                "--os".to_owned(),
                "macOS".to_owned(),
                "--ipsw".to_owned(),
                ipsw.to_owned(),
                "--unattended".to_owned(),
                unattended.clone(),
                "--storage".to_owned(),
                storage.to_owned(),
            ])
        }
        LumeCommand::Clone { source, target } => Ok(vec![
            "clone".to_owned(),
            require_name(source)?.to_owned(),
            require_name(target)?.to_owned(),
            "--source-storage".to_owned(),
            storage.to_owned(),
            "--dest-storage".to_owned(),
            storage.to_owned(),
        ]),
        LumeCommand::Run { name, vnc_password, shared_dir, log_file } => {
            let shared_dir = require_absolute(shared_dir, "The shared folder")?;
            if shared_dir.contains(':') {
                return Err(BotComputerError::new(
                    BotComputerErrorCode::Invalid,
                    "The shared folder path can't contain a colon.",
                ));
            }
            if !VNC_PASSWORD_RE.is_match(vnc_password) {
                return Err(BotComputerError::new(
                    BotComputerErrorCode::Invalid,
                    "The VNC password has an unexpected shape.",
                ));
            }
            let mut args = vec![
                "run".to_owned(),
                require_name(name)?.to_owned(),
                "--detach".to_owned(),
                "--display".to_owned(),
                "none".to_owned(),
                "--vnc-password".to_owned(),
                vnc_password.clone(),
                "--shared-dir".to_owned(),
                format!("{shared_dir}:rw"),
                "--storage".to_owned(),
                storage.to_owned(),
            ];
            if let Some(log) = log_file {
                args.push("--log-file".to_owned());
                args.push(require_absolute(log, "The Lume log")?.to_owned());
            }
            Ok(args)
        }
        LumeCommand::Get { name } => Ok(vec![
            "get".to_owned(),
            require_name(name)?.to_owned(),
            "--format".to_owned(),
            "json".to_owned(),
            "--storage".to_owned(),
            storage.to_owned(),
        ]),
        LumeCommand::List => Ok(vec![
            "ls".to_owned(),
            "--format".to_owned(),
            "json".to_owned(),
            "--storage".to_owned(),
            storage.to_owned(),
        ]),
        LumeCommand::Stop { name, force, timeout_seconds } => {
            let mut args = vec![
                "stop".to_owned(),
                require_name(name)?.to_owned(),
                "--storage".to_owned(),
                storage.to_owned(),
                "--timeout".to_owned(),
                require_seconds(*timeout_seconds, 30)?,
            ];
            if *force {
                args.push("--force".to_owned());
            }
            Ok(args)
        }
        LumeCommand::Delete { name } => Ok(vec![
            "delete".to_owned(),
            require_name(name)?.to_owned(),
            "--force".to_owned(),
            "--storage".to_owned(),
            storage.to_owned(),
        ]),
        LumeCommand::Ssh { name, command, timeout_seconds } => {
            if command.is_empty() || command.contains('\0') {
                return Err(BotComputerError::new(BotComputerErrorCode::Invalid, "A guest command is required."));
            }
            Ok(vec![
                "ssh".to_owned(),
                "--storage".to_owned(),
                storage.to_owned(),
                "--timeout".to_owned(),
                require_seconds(*timeout_seconds, 60)?,
                require_name(name)?.to_owned(),
                command.clone(),
            ])
        }
    }
}

/// Build an allowlisted, privacy-hardened environment with an isolated HOME (`lumeEnvironment`).
pub fn lume_environment(
    base: &BTreeMap<String, String>,
    home: &str,
) -> Result<BTreeMap<String, String>, BotComputerError> {
    let home = require_absolute(home, "Lume's isolated home")?;
    let home_path = Path::new(home);
    let mut env = BTreeMap::new();
    env.insert("PATH".to_owned(), "/usr/bin:/bin:/usr/sbin:/sbin".to_owned());
    for &(k, v) in LUME_PRIVACY_ENVIRONMENT {
        env.insert(k.to_owned(), v.to_owned());
    }
    env.insert("LUME_LOG_LEVEL".to_owned(), "error".to_owned());
    env.insert("HOME".to_owned(), home.to_owned());
    env.insert("CFFIXED_USER_HOME".to_owned(), home.to_owned());
    env.insert("XDG_CONFIG_HOME".to_owned(), home_path.join(".config").to_string_lossy().into_owned());
    env.insert("XDG_CACHE_HOME".to_owned(), home_path.join(".cache").to_string_lossy().into_owned());
    env.insert("LUME_HOME".to_owned(), home_path.join(".lume").to_string_lossy().into_owned());

    for (key, value) in base {
        let allowed =
            matches!(key.as_str(), "LANG" | "TMPDIR" | "USER" | "__CF_USER_TEXT_ENCODING") || LC_VAR_RE.is_match(key);
        if allowed && !value.is_empty() && !value.contains('\0') {
            env.insert(key.clone(), value.clone());
        }
    }
    Ok(env)
}

/// Result of [`run_lume`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LumeRunResult {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Options for [`run_lume`].
pub struct RunLumeOptions {
    pub storage: String,
    pub env: BTreeMap<String, String>,
    pub cancel: Option<CancelToken>,
    pub timeout_ms: u64,
    pub max_stdout_bytes: usize,
    pub on_spawn: Option<Arc<dyn Fn() + Send + Sync>>,
    pub kill_on_abort: bool,
}

/// Run one Lume operation, bounded in time and output (`runLume`).
pub async fn run_lume(
    invocation: &LumeInvocation,
    command: &LumeCommand,
    options: RunLumeOptions,
) -> Result<LumeRunResult, BotComputerError> {
    if options.env.get("LUME_TELEMETRY_ENABLED").map(String::as_str) != Some("false")
        || options.env.get("LUME_UPDATE_CHECK").map(String::as_str) != Some("false")
    {
        return Err(BotComputerError::new(
            BotComputerErrorCode::Invalid,
            "Lume must run with telemetry and update checks off.",
        ));
    }
    let mut args = invocation.prefix_args.clone();
    args.extend(lume_args(command, &options.storage)?);
    let result = run_bounded_process(
        &invocation.command,
        &args,
        BoundedProcessOptions {
            env: options.env,
            timeout_ms: options.timeout_ms,
            cancel: options.cancel,
            max_stdout_bytes: options.max_stdout_bytes,
            max_stderr_bytes: 64 * 1024,
            overflow: OverflowPolicy::Fail,
            stdin: None,
            stdin_file: None,
            cwd: None,
            on_spawn: options.on_spawn,
            kill_on_abort: options.kill_on_abort,
        },
    )
    .await?;
    if result.timed_out {
        return Err(BotComputerError::new(
            BotComputerErrorCode::LumeFailed,
            format!("Lume did not finish {} in time.", command.op_name()),
        ));
    }
    Ok(LumeRunResult { exit_code: result.exit_code, stdout: result.stdout, stderr: result.stderr })
}
