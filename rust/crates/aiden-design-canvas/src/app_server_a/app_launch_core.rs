//! Pure rules for running a detected web app in design mode (`app-launch-core.ts`, plan 2b D5–D9).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use aiden_design_core::design_app::{FrameworkId, PackageManagerName};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::app_server_a::app_records::InstallRecordState;
use crate::app_server_a::listening_ports::is_loopback_address;
use crate::app_server_a::server_core::{
    DetectedApp, ManagerCommand, YarnFlavour, agent_shell_command_environment, node_command_environment,
    run_script_command, script_dev_command, script_text_words,
};

const NEVER_READY_PORTS: [u16; 2] = [9229, 24678];
const LOOPBACK_HOST: &str = "127.0.0.1";

const TELEMETRY_OFF: [(&str, &str); 6] = [
    ("NEXT_TELEMETRY_DISABLED", "1"),
    ("ASTRO_TELEMETRY_DISABLED", "1"),
    ("NUXT_TELEMETRY_DISABLED", "1"),
    ("GATSBY_TELEMETRY_DISABLED", "1"),
    ("NG_CLI_ANALYTICS", "false"),
    ("DO_NOT_TRACK", "1"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlagStyle {
    Vite,
    HostPort,
    Next,
    Gatsby,
    Env,
}

fn flag_style(command: &[&str]) -> FlagStyle {
    let key = command.join(" ");
    match key.as_str() {
        "vite" | "react-router dev" | "remix vite:dev" => FlagStyle::Vite,
        "astro dev" | "nuxt dev" | "nuxi dev" | "ng serve" | "vinxi dev" => FlagStyle::HostPort,
        "next dev" => FlagStyle::Next,
        "gatsby develop" => FlagStyle::Gatsby,
        _ => FlagStyle::Env,
    }
}

/// The framework dev command the script runs, when it runs the framework's own CLI.
pub fn runs_framework_cli(script_text: &str, framework: Option<FrameworkId>) -> Option<&'static [&'static str]> {
    framework.and_then(|fw| script_dev_command(script_text, fw))
}

fn has_flag(words: &[String], flags: &[&str]) -> bool {
    words.iter().any(|word| {
        flags
            .iter()
            .any(|flag| word == flag || (word.starts_with(flag) && word.as_bytes().get(flag.len()) == Some(&b'=')))
    })
}

/// Whether the script already sets a host flag.
pub fn script_sets_host(script_text: &str) -> bool {
    has_flag(&script_text_words(script_text), &["--host", "--hostname", "-H"])
}

/// Whether the script already sets a port flag.
pub fn script_sets_port(script_text: &str) -> bool {
    has_flag(&script_text_words(script_text), &["--port", "-p", "--strictPort"])
}

/// Options for [`launch_environment`] and [`launch_plan`].
#[derive(Debug, Clone)]
pub struct LaunchPlanOptions {
    /// Node's and the manager's bin folders, put first on PATH.
    pub bin_dirs: Vec<String>,
    /// Provider key environment variables to remove.
    pub provider_keys: BTreeSet<String>,
    /// Target platform (`"darwin"`, `"linux"`, `"win32"`).
    pub platform: Option<String>,
}

/// Computed launch command, extra args, and scrubbed environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchPlan {
    /// Arguments appended to the script (only when it runs the framework's own CLI).
    pub extra_args: Vec<String>,
    /// `<manager> run <script> [--] <extraArgs...>`.
    pub run: ManagerCommand,
    /// Scrubbed child process environment.
    pub env: BTreeMap<String, String>,
}

fn scrubbed(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    name == "NODE_ENV"
        || name == "INIT_CWD"
        || upper.starts_with("ELECTRON_")
        || upper.starts_with("AIDEN_")
        || name.starts_with("npm_")
        || name.to_ascii_lowercase().starts_with("npm_config_")
}

fn current_platform_str() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "darwin"
    }
    #[cfg(target_os = "linux")]
    {
        "linux"
    }
    #[cfg(target_os = "windows")]
    {
        "win32"
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        std::env::consts::OS
    }
}

/// The scrubbed environment a design job's install and server run with (D7).
pub fn launch_environment(env: &BTreeMap<String, String>, options: &LaunchPlanOptions) -> BTreeMap<String, String> {
    let platform = options.platform.as_deref().unwrap_or(current_platform_str());
    let base = node_command_environment(&agent_shell_command_environment(env, platform), &options.bin_dirs, platform);
    let mut result = BTreeMap::new();
    for (name, value) in base {
        if scrubbed(&name) || options.provider_keys.contains(&name) {
            continue;
        }
        result.insert(name, value);
    }
    result.insert("BROWSER".to_owned(), "none".to_owned());
    result.insert("FORCE_COLOR".to_owned(), "0".to_owned());
    result.insert("COREPACK_ENABLE_DOWNLOAD_PROMPT".to_owned(), "0".to_owned());
    for (name, value) in TELEMETRY_OFF {
        result.entry(name.to_owned()).or_insert_with(|| value.to_owned());
    }
    result
}

/// The run argv and environment (D7).
pub fn launch_plan(
    app: &DetectedApp,
    scripts: &BTreeMap<String, String>,
    port: u16,
    env: &BTreeMap<String, String>,
    options: &LaunchPlanOptions,
) -> Result<LaunchPlan, String> {
    let Some(script) = app.script.as_deref() else {
        return Err("This app has no dev script to run.".to_owned());
    };
    let text = scripts.get(script).map(String::as_str).unwrap_or("");
    let command = runs_framework_cli(text, app.framework);
    let style = command.map(flag_style).unwrap_or(FlagStyle::Env);
    let sets_host = script_sets_host(text);
    let sets_port = script_sets_port(text);
    let port_text = port.to_string();
    let mut extra_args = Vec::new();
    let mut launch_env = launch_environment(env, options);
    match style {
        FlagStyle::Vite => {
            if !sets_host {
                extra_args.push("--host".to_owned());
                extra_args.push(LOOPBACK_HOST.to_owned());
            }
            if !sets_port {
                extra_args.push("--port".to_owned());
                extra_args.push(port_text);
                extra_args.push("--strictPort".to_owned());
            }
        }
        FlagStyle::HostPort => {
            if !sets_host {
                extra_args.push("--host".to_owned());
                extra_args.push(LOOPBACK_HOST.to_owned());
            }
            if !sets_port {
                extra_args.push("--port".to_owned());
                extra_args.push(port_text);
            }
        }
        FlagStyle::Next => {
            if !sets_host {
                extra_args.push("--hostname".to_owned());
                extra_args.push(LOOPBACK_HOST.to_owned());
            }
            if !sets_port {
                extra_args.push("--port".to_owned());
                extra_args.push(port_text.clone());
            }
            launch_env.insert("PORT".to_owned(), port_text);
        }
        FlagStyle::Gatsby => {
            if !sets_host {
                extra_args.push("-H".to_owned());
                extra_args.push(LOOPBACK_HOST.to_owned());
            }
            if !sets_port {
                extra_args.push("-p".to_owned());
                extra_args.push(port_text);
            }
        }
        FlagStyle::Env => {
            launch_env.insert("HOST".to_owned(), LOOPBACK_HOST.to_owned());
            launch_env.insert("PORT".to_owned(), port_text);
        }
    }
    let run = run_script_command(&app.package_manager, script, &extra_args)?;
    Ok(LaunchPlan { extra_args, run, env: launch_env })
}

const EXTRA_PROVIDER_KEYS: [&str; 1] = ["AWS_BEARER_TOKEN_BEDROCK"];

/// Every provider key variable pi-ai knows, plus fixed extras, that is set in `env`.
pub fn provider_key_names<F>(
    env: &BTreeMap<String, String>,
    providers: &[&str],
    mut find_env_keys: F,
) -> BTreeSet<String>
where
    F: FnMut(&str, &BTreeMap<String, String>) -> Option<Vec<String>>,
{
    let mut names = BTreeSet::new();
    for key in EXTRA_PROVIDER_KEYS {
        if env.contains_key(key) {
            names.insert(key.to_owned());
        }
    }
    for &provider in providers {
        if let Some(found) = find_env_keys(provider, env) {
            for name in found {
                names.insert(name);
            }
        }
    }
    names
}

/// The port the server is ready on (D8).
pub fn ready_port(owned: &[u16], printed: &[u16], planned: u16) -> Option<u16> {
    let mut unique = Vec::new();
    let mut seen = HashSet::new();
    for &port in owned {
        if !NEVER_READY_PORTS.contains(&port) && seen.insert(port) {
            unique.push(port);
        }
    }
    if let Some(&port) = printed.iter().find(|p| unique.contains(p)) {
        return Some(port);
    }
    if unique.contains(&planned) {
        return Some(planned);
    }
    if unique.len() == 1 { Some(unique[0]) } else { None }
}

/// Trait for socket-like records exposing an address.
pub trait HasAddress {
    /// Bound address string.
    fn address(&self) -> &str;
}

impl HasAddress for crate::app_server_a::listening_ports::SocketAddress {
    fn address(&self) -> &str {
        &self.address
    }
}

impl HasAddress for crate::app_server_a::listening_ports::PidSocket {
    fn address(&self) -> &str {
        &self.address
    }
}

/// The sockets not on loopback (D9): wildcards, LAN, and any other address.
pub fn exposed_sockets<T: HasAddress + Clone>(sockets: &[T]) -> Vec<T> {
    sockets.iter().filter(|s| !is_loopback_address(s.address())).cloned().collect()
}

/// Minimal install record shape needed by [`needs_install`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallRecordLike {
    /// Started vs done.
    pub state: InstallRecordState,
    /// Package manager used.
    pub manager: PackageManagerName,
    /// Lockfile hash.
    pub lock_hash: String,
}

/// Decision returned by [`needs_install`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallDecision {
    /// Run install.
    Install,
    /// Skip install.
    Skip,
    /// Lockfile lives outside the workspace and cannot be installed here.
    OutsideWorkspace,
}

/// Input for [`needs_install`].
#[derive(Debug, Clone)]
pub struct NeedsInstallInput<'a> {
    /// Whether `node_modules` / PnP is present.
    pub installed: bool,
    /// Levels above the workspace the lockfile lives.
    pub lockfile_levels_up: usize,
    /// Existing Aiden install record, if any.
    pub record: Option<&'a InstallRecordLike>,
    /// Current lockfile hash.
    pub lock_hash: &'a str,
    /// Current package manager.
    pub manager: PackageManagerName,
    /// True if install was explicitly requested.
    pub forced: bool,
}

/// D6 install decision.
pub fn needs_install(input: &NeedsInstallInput<'_>) -> InstallDecision {
    if input.lockfile_levels_up >= 1 {
        return if input.installed && !input.forced {
            InstallDecision::Skip
        } else {
            InstallDecision::OutsideWorkspace
        };
    }
    if input.forced || !input.installed {
        return InstallDecision::Install;
    }
    let Some(record) = input.record else {
        return InstallDecision::Skip;
    };
    if record.state == InstallRecordState::Started {
        return InstallDecision::Install;
    }
    if record.lock_hash != input.lock_hash || record.manager != input.manager {
        InstallDecision::Install
    } else {
        InstallDecision::Skip
    }
}

/// What a launch consent covers (D5).
#[derive(Debug, Clone, PartialEq)]
pub struct LaunchSurface {
    /// Workspace folder real path.
    pub checkout: String,
    /// App root (POSIX relative).
    pub app_root: String,
    /// Install root (POSIX relative).
    pub install_root: String,
    /// Levels above workspace for lockfile.
    pub lockfile_levels_up: usize,
    /// Package manager name, if decided.
    pub manager: Option<PackageManagerName>,
    /// Optional yarn flavour.
    pub yarn: Option<YarnFlavour>,
    /// Dev script name.
    pub script: String,
    /// `app:<name>` and `install:<name>` script texts (`None` when absent).
    pub scripts: BTreeMap<String, Option<String>>,
    /// `packageManager` field from app and install `package.json`.
    pub package_manager: (Option<Value>, Option<Value>),
    /// `devEngines` field from app and install `package.json`.
    pub dev_engines: (Option<Value>, Option<Value>),
    /// Install argv, or `None` when none applies.
    pub install_argv: Option<Vec<String>>,
    /// Run argv (without host/port flags).
    pub run_argv: Vec<String>,
    /// `(relative name, sha256 | "missing")`.
    pub files: Vec<(String, String)>,
}

fn canonical_json(value: &Value) -> Value {
    match value {
        Value::Array(arr) => Value::Array(arr.iter().map(canonical_json).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for k in keys {
                if let Some(v) = map.get(k) {
                    out.insert(k.clone(), canonical_json(v));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn raw_json(value: Option<&Value>) -> Value {
    match value {
        None => Value::Null,
        Some(v) => Value::String(serde_json::to_string(&canonical_json(v)).unwrap_or_else(|_| "null".to_owned())),
    }
}

/// The canonical JSON object the fingerprint hashes: keys sorted, absent values `null`.
pub fn launch_fingerprint_input(surface: &LaunchSurface) -> Value {
    let mut script_names: Vec<&String> = surface.scripts.keys().collect();
    script_names.sort();
    let scripts_arr: Vec<Value> = script_names
        .into_iter()
        .map(|name| {
            let val = match surface.scripts.get(name).and_then(Option::as_deref) {
                Some(s) => Value::String(s.to_owned()),
                None => Value::Null,
            };
            Value::Array(vec![Value::String(name.clone()), val])
        })
        .collect();

    let mut files_sorted = surface.files.clone();
    files_sorted.sort_by(|(l, _), (r, _)| l.cmp(r));
    let files_arr: Vec<Value> = files_sorted
        .into_iter()
        .map(|(name, hash)| Value::Array(vec![Value::String(name), Value::String(hash)]))
        .collect();

    let mut pm_obj = Map::new();
    pm_obj.insert("app".to_owned(), raw_json(surface.package_manager.0.as_ref()));
    pm_obj.insert("install".to_owned(), raw_json(surface.package_manager.1.as_ref()));

    let mut dev_engines_obj = Map::new();
    dev_engines_obj.insert("app".to_owned(), raw_json(surface.dev_engines.0.as_ref()));
    dev_engines_obj.insert("install".to_owned(), raw_json(surface.dev_engines.1.as_ref()));

    let mut root = Map::new();
    root.insert("v".to_owned(), Value::Number(3.into()));
    root.insert("checkout".to_owned(), Value::String(surface.checkout.clone()));
    root.insert("appRoot".to_owned(), Value::String(surface.app_root.clone()));
    root.insert("installRoot".to_owned(), Value::String(surface.install_root.clone()));
    root.insert("lockfileLevelsUp".to_owned(), Value::Number((surface.lockfile_levels_up as u64).into()));
    root.insert(
        "manager".to_owned(),
        match surface.manager {
            Some(m) => Value::String(m.as_str().to_owned()),
            None => Value::Null,
        },
    );
    root.insert(
        "yarn".to_owned(),
        match surface.yarn {
            Some(YarnFlavour::Classic) => Value::String("classic".to_owned()),
            Some(YarnFlavour::Berry) => Value::String("berry".to_owned()),
            None => Value::Null,
        },
    );
    root.insert("script".to_owned(), Value::String(surface.script.clone()));
    root.insert("scripts".to_owned(), Value::Array(scripts_arr));
    root.insert("packageManager".to_owned(), Value::Object(pm_obj));
    root.insert("devEngines".to_owned(), Value::Object(dev_engines_obj));
    root.insert(
        "installArgv".to_owned(),
        match &surface.install_argv {
            Some(argv) => Value::Array(argv.iter().cloned().map(Value::String).collect()),
            None => Value::Null,
        },
    );
    root.insert("runArgv".to_owned(), Value::Array(surface.run_argv.iter().cloned().map(Value::String).collect()));
    root.insert("files".to_owned(), Value::Array(files_arr));
    Value::Object(root)
}

const LOCKFILE_NAMES: [&str; 6] =
    ["package-lock.json", "npm-shrinkwrap.json", "pnpm-lock.yaml", "yarn.lock", "bun.lock", "bun.lockb"];

/// A-M1: whether `after` differs from `before` only by the lockfile an install wrote in the install root,
/// and the install argv that follows from it.
pub fn install_only_added_lockfile(before: &LaunchSurface, after: &LaunchSurface) -> bool {
    if before.lockfile_levels_up != 0 || after.lockfile_levels_up != 0 {
        return false;
    }
    let (Some(before_argv), Some(after_argv)) = (&before.install_argv, &after.install_argv) else {
        return false;
    };
    if before_argv.first() != after_argv.first() || before_argv.is_empty() {
        return false;
    }
    let previous: HashMap<&str, &str> = before.files.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    if previous.len() != before.files.len() || after.files.len() != before.files.len() + 1 {
        return false;
    }
    let added: Vec<(&str, &str)> = after
        .files
        .iter()
        .filter(|(name, _)| !previous.contains_key(name.as_str()))
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    if added.len() != 1 {
        return false;
    }
    let (name, hash) = added[0];
    let folder = if after.install_root == "." { String::new() } else { format!("{}/", after.install_root) };
    if hash == "missing" || !name.starts_with(&folder) || !LOCKFILE_NAMES.contains(&&name[folder.len()..]) {
        return false;
    }
    if after
        .files
        .iter()
        .any(|(file, value)| file.as_str() != name && previous.get(file.as_str()).copied() != Some(value.as_str()))
    {
        return false;
    }
    let rest = |surface: &LaunchSurface| {
        let mut stripped = surface.clone();
        stripped.files = Vec::new();
        stripped.install_argv = None;
        serde_json::to_string(&canonical_json(&launch_fingerprint_input(&stripped))).unwrap_or_default()
    };
    rest(before) == rest(after)
}

/// SHA-256 hex digest of the canonical launch surface.
pub fn launch_fingerprint(surface: &LaunchSurface) -> String {
    let canonical = canonical_json(&launch_fingerprint_input(surface));
    let json = serde_json::to_string(&canonical).unwrap_or_default();
    let digest = Sha256::digest(json.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// Node's EADDRINUSE, Vite's "Port ... is already in use", CRA's "Something is already running on port".
pub fn is_address_in_use(tail: &str) -> bool {
    let lower = tail.to_ascii_lowercase();
    lower.contains("eaddrinuse")
        || lower.contains("address already in use")
        || lower.contains("is already in use")
        || lower.contains("something is already running on port")
}

/// The hint for a crash that looks like missing dependencies.
pub fn missing_module_hint(tail: &str) -> Option<&'static str> {
    if tail.contains("Cannot find module")
        || tail.contains("ERR_MODULE_NOT_FOUND")
        || tail.contains("Module not found")
        || tail.contains("Failed to resolve import")
    {
        Some("Try design_app restart with install: true.")
    } else {
        None
    }
}

/// The last `lines` lines, then at most the last `max_chars` characters.
pub fn last_lines(text: &str, lines: usize, max_chars: usize) -> String {
    let trimmed = text.trim_end();
    if trimmed.is_empty() || lines == 0 || max_chars == 0 {
        return String::new();
    }
    let split: Vec<&str> = trimmed.split('\n').collect();
    let start = split.len().saturating_sub(lines);
    let kept = split[start..].join("\n");
    let total_chars = kept.chars().count();
    if total_chars > max_chars { kept.chars().skip(total_chars - max_chars).collect() } else { kept }
}
