//! Scheduled script binding, private entry snapshot handoff, and process-group execution.
//!
//! Mirrors `main/services/schedule-script.ts`.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::watch;

use crate::store::SCRIPT_REVIEW_REQUIRED;
use crate::trigger::validate_script_name;
use crate::types::{ScheduledScriptBinding, ScheduledScriptIdentity};

pub const SCRIPT_TIMEOUT_MS: u64 = 60_000;
pub const SCRIPT_OUTPUT_LIMIT: usize = 1024 * 1024;
pub const SCRIPT_MAX_ENTRY_BYTES: usize = 2 * 1024 * 1024;
const KILL_GRACE_MS: u64 = 1_000;
const PIPE_DRAIN_MS: u64 = 1_000;
const MAX_MIRROR_DEPTH: usize = 64;
const MAX_MIRROR_ENTRIES: usize = 8_192;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptProcessResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
    pub timed_out: bool,
    pub output_limit_exceeded: bool,
    pub aborted: bool,
    pub background_stopped: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ScriptLookupInput {
    pub script: String,
    pub workspace_root: Option<PathBuf>,
    pub home_directory: Option<PathBuf>,
}

/// Probe interface for process group liveness (injectable for deterministic tests).
pub trait ProcessGroupProbe: Send + Sync {
    fn exists(&self, pgid: u32) -> bool;
    fn still_runs(&self, pgid: u32) -> Pin<Box<dyn Future<Output = bool> + Send + '_>>;
}

#[derive(Debug, Default)]
pub struct SystemProcessGroupProbe;

impl ProcessGroupProbe for SystemProcessGroupProbe {
    fn exists(&self, pgid: u32) -> bool {
        os_process_group_exists(pgid)
    }

    fn still_runs(&self, pgid: u32) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(async move { os_process_group_exists(pgid) })
    }
}

#[derive(Clone)]
pub struct BoundScriptRunOptions {
    pub cwd: PathBuf,
    pub timeout_ms: Option<u64>,
    pub output_limit: Option<usize>,
    pub cancel: Option<watch::Receiver<bool>>,
    pub group_probe: Option<Arc<dyn ProcessGroupProbe>>,
    pub env: BTreeMap<String, String>,
}

impl std::fmt::Debug for BoundScriptRunOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoundScriptRunOptions")
            .field("cwd", &self.cwd)
            .field("timeout_ms", &self.timeout_ms)
            .field("output_limit", &self.output_limit)
            .field("env_keys", &self.env.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl BoundScriptRunOptions {
    pub fn new(cwd: impl Into<PathBuf>) -> Self {
        Self {
            cwd: cwd.into(),
            timeout_ms: None,
            output_limit: None,
            cancel: None,
            group_probe: None,
            env: BTreeMap::new(),
        }
    }
}

fn is_path_inside(root: &Path, candidate: &Path) -> bool {
    candidate == root || candidate.starts_with(root)
}

fn script_roots(workspace_root: Option<&Path>, home_directory: Option<&Path>) -> Vec<PathBuf> {
    let global_root = match home_directory {
        Some(home) => home.join(".aiden"),
        None => {
            let env = aiden_core::EnvSnapshot::capture(["AIDEN_CONFIG_DIR", "HOME"]);
            if let Some(dir) = env.get("AIDEN_CONFIG_DIR") {
                let trimmed = dir.trim();
                if !trimmed.is_empty() { PathBuf::from(trimmed) } else { default_home_aiden(&env) }
            } else {
                default_home_aiden(&env)
            }
        }
    };
    let mut roots = Vec::new();
    if let Some(ws) = workspace_root {
        roots.push(ws.join(".aiden").join("scripts"));
    }
    roots.push(global_root.join("scripts"));
    roots
}

fn default_home_aiden(env: &aiden_core::EnvSnapshot) -> PathBuf {
    env.get("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".")).join(".aiden")
}

fn existing_script_in_root(root: &Path, script: &str) -> Result<Option<PathBuf>, String> {
    let candidate = root.join(script);
    let real_root = match std::fs::canonicalize(root) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let real_candidate = match std::fs::canonicalize(&candidate) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if !is_path_inside(&real_root, &real_candidate) {
        return Err(format!("Script \"{script}\" resolves outside {}.", root.display()));
    }
    let meta = std::fs::metadata(&real_candidate).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err(format!("Script \"{script}\" is not a regular file."));
    }
    Ok(Some(real_candidate))
}

pub fn resolve_scheduled_script(input: &ScriptLookupInput) -> Result<PathBuf, String> {
    let script = validate_script_name(&input.script)?;
    let roots = script_roots(input.workspace_root.as_deref(), input.home_directory.as_deref());
    for root in &roots {
        if let Some(resolved) = existing_script_in_root(root, &script)? {
            return Ok(resolved);
        }
    }
    let joined = roots.iter().map(|r| r.join(&script).display().to_string()).collect::<Vec<_>>().join(" or ");
    Err(format!("Script \"{script}\" was not found in {joined}."))
}

#[cfg(unix)]
fn stat_dev_ino(meta: &std::fs::Metadata) -> (String, String) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev().to_string(), meta.ino().to_string())
}

#[cfg(not(unix))]
fn stat_dev_ino(_meta: &std::fs::Metadata) -> (String, String) {
    ("0".to_string(), "0".to_string())
}

fn capture_identity(path: &Path, directory: bool) -> Result<ScheduledScriptIdentity, String> {
    let canonical = std::fs::canonicalize(path).map_err(|_| SCRIPT_REVIEW_REQUIRED.to_string())?;
    let meta = std::fs::metadata(&canonical).map_err(|_| SCRIPT_REVIEW_REQUIRED.to_string())?;
    if directory {
        if !meta.is_dir() {
            return Err(SCRIPT_REVIEW_REQUIRED.to_string());
        }
    } else if !meta.is_file() {
        return Err(SCRIPT_REVIEW_REQUIRED.to_string());
    }
    let (device, inode) = stat_dev_ino(&meta);
    Ok(ScheduledScriptIdentity { path: canonical.to_string_lossy().into_owned(), device, inode })
}

fn assert_identity(expected: &ScheduledScriptIdentity, directory: bool) -> Result<(), String> {
    let current = capture_identity(Path::new(&expected.path), directory)?;
    if current.path != expected.path || current.device != expected.device || current.inode != expected.inode {
        return Err(SCRIPT_REVIEW_REQUIRED.to_string());
    }
    Ok(())
}

fn normalize_binding(value: Option<&ScheduledScriptBinding>) -> Option<ScheduledScriptBinding> {
    let b = value?;
    if b.version != 1
        || b.environment != "agent-shell-v1"
        || (b.location != "workspace" && b.location != "global")
        || b.selection.trim().is_empty()
        || b.root.path.trim().is_empty()
        || b.file.path.trim().is_empty()
    {
        return None;
    }
    Some(b.clone())
}

/// Capture a reviewed script binding before displaying consent.
pub fn bind_scheduled_script(input: &ScriptLookupInput) -> Result<ScheduledScriptBinding, String> {
    let name = validate_script_name(&input.script)?;
    let roots = script_roots(input.workspace_root.as_deref(), input.home_directory.as_deref());
    for (index, root) in roots.iter().enumerate() {
        let Some(selected) = existing_script_in_root(root, &name)? else {
            continue;
        };
        let selection = root.join(&name);
        let location =
            if input.workspace_root.is_some() && index == 0 { "workspace".to_string() } else { "global".to_string() };
        let workspace = match &input.workspace_root {
            Some(ws) => Some(capture_identity(ws, true)?),
            None => None,
        };
        let binding = ScheduledScriptBinding {
            version: 1,
            environment: "agent-shell-v1".to_string(),
            location,
            selection: selection.to_string_lossy().into_owned(),
            root: capture_identity(root, true)?,
            file: capture_identity(&selected, false)?,
            workspace,
        };
        assert_scheduled_script_binding(Some(&binding), Some(input.workspace_root.as_deref()), Some(&name))?;
        return Ok(binding);
    }
    Err(format!("Script \"{name}\" was not found in an allowed .aiden/scripts folder."))
}

/// Verify that a stored script binding still matches the exact file, script root, and workspace.
///
/// `workspace_root`:
/// - `None`: do not check workspace binding against a caller workspace
/// - `Some(None)`: caller has no workspace, so `binding.workspace` must be `None`
/// - `Some(Some(ws))`: caller workspace must canonicalize to `binding.workspace.path`
pub fn assert_scheduled_script_binding(
    value: Option<&ScheduledScriptBinding>,
    workspace_root: Option<Option<&Path>>,
    expected_script: Option<&str>,
) -> Result<(), String> {
    let Some(binding) = normalize_binding(value) else {
        return Err(SCRIPT_REVIEW_REQUIRED.to_string());
    };
    let selection_path = Path::new(&binding.selection);
    if let Some(expected) = expected_script {
        let basename = selection_path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if basename != expected {
            return Err(SCRIPT_REVIEW_REQUIRED.to_string());
        }
    }
    if let Some(ws_opt) = workspace_root {
        match ws_opt {
            None => {
                if binding.workspace.is_some() {
                    return Err(SCRIPT_REVIEW_REQUIRED.to_string());
                }
            }
            Some(ws) => {
                let real_ws = std::fs::canonicalize(ws).ok();
                let expected_ws = binding.workspace.as_ref().map(|w| PathBuf::from(&w.path));
                if real_ws.is_none() || real_ws != expected_ws {
                    return Err(SCRIPT_REVIEW_REQUIRED.to_string());
                }
            }
        }
    }
    let selection_dir = selection_path.parent().unwrap_or_else(|| Path::new(""));
    let real_selection_dir = std::fs::canonicalize(selection_dir).ok();
    let real_selection = std::fs::canonicalize(selection_path).ok();
    if real_selection_dir.as_deref() != Some(Path::new(&binding.root.path))
        || real_selection.as_deref() != Some(Path::new(&binding.file.path))
    {
        return Err(SCRIPT_REVIEW_REQUIRED.to_string());
    }
    assert_identity(&binding.root, true)?;
    if let Some(ws) = &binding.workspace {
        assert_identity(ws, true)?;
    }
    assert_identity(&binding.file, false)?;
    let real_file = std::fs::canonicalize(&binding.file.path).ok();
    match real_file {
        Some(rf) if is_path_inside(Path::new(&binding.root.path), &rf) => Ok(()),
        _ => Err(SCRIPT_REVIEW_REQUIRED.to_string()),
    }
}

pub fn list_scheduled_scripts(
    workspace_root: Option<&Path>,
    home_directory: Option<&Path>,
) -> Result<Vec<String>, String> {
    let roots = script_roots(workspace_root, home_directory);
    let mut names = BTreeSet::new();
    for root in roots {
        let entries = match std::fs::read_dir(&root) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.to_string()),
        };
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if names.contains(&name) {
                continue;
            }
            if validate_script_name(&name).is_ok() && matches!(existing_script_in_root(&root, &name), Ok(Some(_))) {
                names.insert(name);
            }
        }
    }
    Ok(names.into_iter().collect())
}

struct EntrySnapshot {
    file: PathBuf,
    run_dir: PathBuf,
}

impl Drop for EntrySnapshot {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.run_dir));
    }
}

fn open_nofollow(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NOFOLLOW = 0x0100 on macOS, 0x20000 on Linux
        #[cfg(target_os = "macos")]
        const O_NOFOLLOW: i32 = 0x0100;
        #[cfg(target_os = "linux")]
        const O_NOFOLLOW: i32 = 0x20000;
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        const O_NOFOLLOW: i32 = 0;
        opts.custom_flags(O_NOFOLLOW);
    }
    opts.open(path)
}

fn create_private_dir(prefix: &str) -> Result<PathBuf, String> {
    let base = std::env::temp_dir();
    let mut rand_bytes = [0u8; 8];
    if getrandom::fill(&mut rand_bytes).is_err() {
        return Err("Failed to generate private script run directory.".to_string());
    }
    let suffix: String = rand_bytes.iter().map(|b| format!("{b:02x}")).collect();
    let dir = base.join(format!("{prefix}{suffix}"));
    std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        drop(std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)));
    }
    Ok(dir)
}

fn relative_components(anchor: &Path, target: &Path) -> Result<Vec<String>, String> {
    let rel = target.strip_prefix(anchor).map_err(|_| SCRIPT_REVIEW_REQUIRED.to_string())?;
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(os) => parts.push(os.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return Err(SCRIPT_REVIEW_REQUIRED.to_string()),
        }
    }
    Ok(parts)
}

fn snapshot_entry(binding: &ScheduledScriptBinding) -> Result<EntrySnapshot, String> {
    assert_scheduled_script_binding(Some(binding), None, None)?;
    let mut handle = open_nofollow(Path::new(&binding.file.path)).map_err(|_| SCRIPT_REVIEW_REQUIRED.to_string())?;
    let meta = handle.metadata().map_err(|_| SCRIPT_REVIEW_REQUIRED.to_string())?;
    let (dev, ino) = stat_dev_ino(&meta);
    if !meta.is_file() || dev != binding.file.device || ino != binding.file.inode {
        return Err(SCRIPT_REVIEW_REQUIRED.to_string());
    }
    assert_scheduled_script_binding(Some(binding), None, None)?;

    let mut bytes = Vec::new();
    let mut limited = (&mut handle).take((SCRIPT_MAX_ENTRY_BYTES + 1) as u64);
    limited.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() > SCRIPT_MAX_ENTRY_BYTES {
        return Err("Scheduled scripts must be at most 2 MB.".to_string());
    }

    let run_dir = create_private_dir("aiden-script-run-")?;
    let build_result = (|| -> Result<PathBuf, String> {
        let mirror = run_dir.join("root");
        std::fs::create_dir(&mirror).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            drop(std::fs::set_permissions(&mirror, std::fs::Permissions::from_mode(0o700)));
        }

        let file_path = Path::new(&binding.file.path);
        let directory = file_path.parent().ok_or_else(|| SCRIPT_REVIEW_REQUIRED.to_string())?;
        let anchor = match &binding.workspace {
            Some(ws) if is_path_inside(Path::new(&ws.path), file_path) => PathBuf::from(&ws.path),
            _ => Path::new(&binding.root.path).parent().unwrap_or_else(|| Path::new(&binding.root.path)).to_path_buf(),
        };
        let parts = relative_components(&anchor, directory)?;
        if parts.len() > MAX_MIRROR_DEPTH {
            return Err("The script path exceeds the safe run-directory depth.".to_string());
        }

        let file_name =
            file_path.file_name().and_then(|s| s.to_str()).ok_or_else(|| SCRIPT_REVIEW_REQUIRED.to_string())?;

        let mut source = anchor;
        let mut target = mirror;
        let mut entries_seen = 0usize;
        for depth in 0..=parts.len() {
            let child = if depth < parts.len() { parts[depth].as_str() } else { file_name };
            let rd = std::fs::read_dir(&source).map_err(|e| e.to_string())?;
            for entry in rd {
                let entry = entry.map_err(|e| e.to_string())?;
                entries_seen += 1;
                if entries_seen > MAX_MIRROR_ENTRIES {
                    return Err(
                        "The script's relative-import layout exceeds the safe run-directory budget.".to_string()
                    );
                }
                let entry_name = entry.file_name();
                if entry_name.to_string_lossy() != child {
                    #[cfg(unix)]
                    {
                        std::os::unix::fs::symlink(source.join(&entry_name), target.join(&entry_name))
                            .map_err(|e| e.to_string())?;
                    }
                }
            }
            if depth < parts.len() {
                source = source.join(child);
                target = target.join(child);
                std::fs::create_dir(&target).map_err(|e| e.to_string())?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    drop(std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)));
                }
            }
        }
        let copy_path = target.join(file_name);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&copy_path)
            .and_then(|mut f| std::io::Write::write_all(&mut f, &bytes))
            .map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            drop(std::fs::set_permissions(&copy_path, std::fs::Permissions::from_mode(0o700)));
        }
        Ok(copy_path)
    })();

    match build_result {
        Ok(file) => Ok(EntrySnapshot { file, run_dir }),
        Err(e) => {
            drop(std::fs::remove_dir_all(&run_dir));
            Err(e)
        }
    }
}

pub async fn run_bound_scheduled_script<F, Fut>(
    binding: Option<&ScheduledScriptBinding>,
    options: BoundScriptRunOptions,
    before_spawn: Option<F>,
) -> Result<ScriptProcessResult, String>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = ()>,
{
    let Some(binding) = binding else {
        return Err(SCRIPT_REVIEW_REQUIRED.to_string());
    };
    if let Some(cancel) = &options.cancel
        && *cancel.borrow()
    {
        return Ok(ScriptProcessResult {
            stdout: String::new(),
            stderr: String::new(),
            exit_code: None,
            signal: None,
            timed_out: false,
            output_limit_exceeded: false,
            aborted: true,
            background_stopped: false,
        });
    }
    let snapshot = snapshot_entry(binding)?;
    assert_scheduled_script_binding(Some(binding), None, None)?;
    if let Some(hook) = before_spawn {
        hook().await;
    }
    let result = run_scheduled_script(&snapshot.file, options).await;
    drop(snapshot);
    result
}

fn script_command(script_path: &Path) -> (String, Vec<String>) {
    let ext = script_path.extension().and_then(|s| s.to_str()).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let path_str = script_path.to_string_lossy().into_owned();
    match ext.as_str() {
        "sh" | "bash" => ("/bin/bash".to_string(), vec![path_str]),
        "js" | "mjs" | "cjs" => ("node".to_string(), vec![path_str]),
        "py" => ("python3".to_string(), vec![path_str]),
        _ => (path_str, Vec::new()),
    }
}

/// Build the sanitized agent command environment: strips `AIDEN_*` credentials
/// and extends `PATH` on macOS so Homebrew/local interpreters resolve.
pub fn agent_shell_command_environment(extra: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    let snap = aiden_core::EnvSnapshot::capture_all();
    for (k, v) in snap.iter() {
        if k.starts_with("AIDEN_") {
            continue;
        }
        env.insert(k.to_string(), v.to_string());
    }
    #[cfg(target_os = "macos")]
    {
        let current_path = env.get("PATH").cloned().unwrap_or_default();
        let mut parts: Vec<String> = current_path.split(':').filter(|s| !s.is_empty()).map(str::to_string).collect();
        for required in ["/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin", "/usr/bin", "/bin"] {
            if !parts.iter().any(|p| p == required) {
                parts.push(required.to_string());
            }
        }
        env.insert("PATH".to_string(), parts.join(":"));
    }
    for (k, v) in extra {
        env.insert(k.clone(), v.clone());
    }
    env
}

#[cfg(unix)]
fn os_send_group_signal(pgid: u32, sig: &str) -> bool {
    std::process::Command::new("/bin/kill")
        .arg(format!("-{sig}"))
        .arg(format!("-{pgid}"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(not(unix))]
fn os_send_group_signal(_pgid: u32, _sig: &str) -> bool {
    false
}

#[cfg(unix)]
fn os_process_group_exists(pgid: u32) -> bool {
    os_send_group_signal(pgid, "0")
}

#[cfg(not(unix))]
fn os_process_group_exists(_pgid: u32) -> bool {
    false
}

async fn terminate_process_group(pgid: u32, probe: &dyn ProcessGroupProbe) -> bool {
    let _ = os_send_group_signal(pgid, "TERM");
    let deadline = tokio::time::Instant::now() + Duration::from_millis(KILL_GRACE_MS);
    loop {
        if !probe.still_runs(pgid).await {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let _ = os_send_group_signal(pgid, "KILL");
    let kill_deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    loop {
        if !probe.still_runs(pgid).await {
            return true;
        }
        if tokio::time::Instant::now() >= kill_deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn read_capped<R: AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
    limit_tx: watch::Sender<bool>,
) -> (Vec<u8>, bool) {
    let mut buf = Vec::new();
    let mut exceeded = false;
    let mut chunk = [0u8; 4096];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() + n > limit {
                    let remaining = limit.saturating_sub(buf.len());
                    buf.extend_from_slice(&chunk[..remaining]);
                    exceeded = true;
                    limit_tx.send_replace(true);
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(_) => break,
        }
    }
    (buf, exceeded)
}

async fn wait_for_cancel(cancel: &mut Option<watch::Receiver<bool>>) {
    match cancel {
        Some(rx) => {
            if *rx.borrow() {
                return;
            }
            while rx.changed().await.is_ok() {
                if *rx.borrow() {
                    return;
                }
            }
            std::future::pending::<()>().await;
        }
        None => std::future::pending::<()>().await,
    }
}

pub async fn run_scheduled_script(
    script_path: &Path,
    options: BoundScriptRunOptions,
) -> Result<ScriptProcessResult, String> {
    let timeout_ms = options.timeout_ms.unwrap_or(SCRIPT_TIMEOUT_MS);
    let output_limit = options.output_limit.unwrap_or(SCRIPT_OUTPUT_LIMIT);
    let probe: Arc<dyn ProcessGroupProbe> = options.group_probe.unwrap_or_else(|| Arc::new(SystemProcessGroupProbe));
    let mut cancel_rx = options.cancel;
    if let Some(rx) = &cancel_rx
        && *rx.borrow()
    {
        return Ok(ScriptProcessResult {
            stdout: String::new(),
            stderr: String::new(),
            exit_code: None,
            signal: None,
            timed_out: false,
            output_limit_exceeded: false,
            aborted: true,
            background_stopped: false,
        });
    }

    let (program, args) = script_command(script_path);
    let env = agent_shell_command_environment(&options.env);

    let mut cmd = Command::new(&program);
    cmd.args(&args)
        .current_dir(&options.cwd)
        .env_clear()
        .envs(&env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(unix)]
    {
        cmd.process_group(0);
    }

    let mut child = cmd.spawn().map_err(|e| format!("Failed to start scheduled script {program}: {e}"))?;
    let pgid = child.id().unwrap_or(0);

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let (limit_tx, mut limit_rx) = watch::channel(false);

    let stdout_task = tokio::spawn({
        let tx = limit_tx.clone();
        async move {
            match stdout_pipe {
                Some(r) => read_capped(r, output_limit, tx).await,
                None => (Vec::new(), false),
            }
        }
    });
    let stderr_task = tokio::spawn({
        let tx = limit_tx;
        async move {
            match stderr_pipe {
                Some(r) => read_capped(r, output_limit, tx).await,
                None => (Vec::new(), false),
            }
        }
    });

    let mut timed_out = false;
    let mut output_limit_exceeded = false;
    let mut aborted = false;
    let mut background_stopped = false;
    let mut exit_code: Option<i32> = None;
    let mut signal_name: Option<String> = None;

    let timeout_sleep = tokio::time::sleep(Duration::from_millis(timeout_ms));
    tokio::pin!(timeout_sleep);

    let leader_exited = tokio::select! {
        status = child.wait() => {
            if let Ok(st) = status {
                exit_code = st.code();
                #[cfg(unix)]
                {
                    use std::os::unix::process::ExitStatusExt;
                    if let Some(sig) = st.signal() {
                        signal_name = Some(format!("SIG{sig}"));
                    }
                }
            }
            true
        }
        _ = &mut timeout_sleep => {
            timed_out = true;
            false
        }
        _ = wait_for_cancel(&mut cancel_rx) => {
            aborted = true;
            false
        }
        _ = async {
            while !*limit_rx.borrow() {
                if limit_rx.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        } => {
            output_limit_exceeded = true;
            false
        }
    };

    if !leader_exited {
        if pgid > 0 {
            let _ = terminate_process_group(pgid, probe.as_ref()).await;
        }
        drop(child.kill().await);
        drop(child.wait().await);
    } else {
        // Leader exited; check if descendants still hold output pipes or remain alive.
        let mut pipes_done = false;
        let drain_sleep = tokio::time::sleep(Duration::from_millis(PIPE_DRAIN_MS));
        tokio::pin!(drain_sleep);

        tokio::select! {
            _ = async {
                while !stdout_task.is_finished() || !stderr_task.is_finished() {
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
            } => {
                pipes_done = true;
            }
            _ = wait_for_cancel(&mut cancel_rx) => {
                aborted = true;
            }
            _ = &mut drain_sleep => {}
        }

        if aborted {
            if pgid > 0 {
                let _ = terminate_process_group(pgid, probe.as_ref()).await;
            }
        } else if !pipes_done && pgid > 0 && probe.exists(pgid) {
            let stopped = terminate_process_group(pgid, probe.as_ref()).await;
            if stopped {
                background_stopped = true;
            }
        }
    }

    // Collect output (abort tasks if a stubborn descendant kept pipes open despite probe mock).
    let (stdout_bytes, stdout_over) = match tokio::time::timeout(Duration::from_millis(250), stdout_task).await {
        Ok(Ok(pair)) => pair,
        _ => (Vec::new(), false),
    };
    let (stderr_bytes, stderr_over) = match tokio::time::timeout(Duration::from_millis(250), stderr_task).await {
        Ok(Ok(pair)) => pair,
        _ => (Vec::new(), false),
    };
    if stdout_over || stderr_over {
        output_limit_exceeded = true;
    }

    Ok(ScriptProcessResult {
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
        exit_code,
        signal: signal_name,
        timed_out,
        output_limit_exceeded,
        aborted,
        background_stopped,
    })
}
