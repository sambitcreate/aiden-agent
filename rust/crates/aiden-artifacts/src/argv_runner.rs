//! Shell-free argv pipeline runner for workspace artifact actions (`main/services/workspace-artifacts/argv-runner.ts`).

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_agent_core::CancelSignal;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::template::{WorkspaceArtifactArgvStep, WorkspaceArtifactConnector, WorkspaceArtifactRedirect};

/// Result matching TS `BoundedShellCommandResult`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoundedCommandResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub output_limit_exceeded: bool,
    pub aborted: bool,
    pub background_stopped: bool,
}

/// Options for [`run_argv_plan`].
#[derive(Clone)]
pub struct ArgvPlanOptions {
    pub steps: Vec<WorkspaceArtifactArgvStep>,
    pub cwd: PathBuf,
    pub env: HashMap<String, String>,
    pub timeout_ms: u64,
    pub max_output_bytes: usize,
    pub signal: Option<CancelSignal>,
}

/// `findProgramOnPath`: finds `program` in the first absolute `PATH` entry with an executable file.
/// Relative `PATH` entries are skipped so a workspace cannot shadow `git`.
pub fn find_program_on_path(program: &str, env: &HashMap<String, String>) -> Option<PathBuf> {
    let path_val = env.get("PATH").or_else(|| env.get("Path")).map(String::as_str).unwrap_or("");
    for dir in std::env::split_paths(path_val) {
        if !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join(program);
        let Ok(meta) = std::fs::metadata(&candidate) else { continue };
        if !meta.is_file() {
            continue;
        }
        if meta.permissions().mode() & 0o111 != 0 {
            return Some(candidate);
        }
    }
    None
}

fn real_path_or_ancestor(candidate: &Path) -> Option<PathBuf> {
    let mut current = candidate.to_path_buf();
    loop {
        match std::fs::canonicalize(&current) {
            Ok(real) => return Some(real),
            Err(err) => {
                let code = err.raw_os_error();
                let is_enoent_or_enotdir = err.kind() == std::io::ErrorKind::NotFound
                    || code == Some(rustix::io::Errno::NOTDIR.raw_os_error());
                if !is_enoent_or_enotdir {
                    return None;
                }
                let parent = current.parent()?;
                if parent == current {
                    return None;
                }
                current = parent.to_path_buf();
            }
        }
    }
}

fn is_within(root: &Path, real: &Path) -> bool {
    real.strip_prefix(root).is_ok()
}

fn lexically_resolve(cwd: &Path, argument: &str) -> PathBuf {
    let mut out = cwd.to_path_buf();
    for comp in Path::new(argument).components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::Normal(p) => out.push(p),
            std::path::Component::RootDir => out = PathBuf::from("/"),
            std::path::Component::Prefix(p) => out.push(p.as_os_str()),
        }
    }
    out
}

fn leads_outside(root: Option<&Path>, cwd: &Path, argument: &str) -> bool {
    let Some(root) = root else { return true };
    let direct = cwd.join(argument);
    let resolved = lexically_resolve(cwd, argument);
    for candidate in [direct, resolved] {
        let Some(real) = real_path_or_ancestor(&candidate) else {
            return true;
        };
        if !is_within(root, &real) {
            return true;
        }
    }
    false
}

fn decode_capped_utf8(mut bytes: Vec<u8>, capped: bool) -> String {
    if capped
        && !bytes.is_empty()
        && let Err(e) = std::str::from_utf8(&bytes)
        && e.error_len().is_none()
    {
        bytes.truncate(e.valid_up_to());
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn terminate_pgid(pid: u32) {
    if let Some(pgid) = rustix::process::Pid::from_raw(pid as i32) {
        let _ignored = rustix::process::kill_process_group(pgid, rustix::process::Signal::TERM);
    }
}

fn kill_pgid(pid: u32) {
    if let Some(pgid) = rustix::process::Pid::from_raw(pid as i32) {
        let _ignored = rustix::process::kill_process_group(pgid, rustix::process::Signal::KILL);
    }
}

/// Kills the commands of a plan that is dropped before it ended, as when its runtime goes away.
struct KillLeftBehind(Arc<Mutex<Vec<u32>>>);

impl Drop for KillLeftBehind {
    fn drop(&mut self) {
        let left = std::mem::take(&mut *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        left.into_iter().for_each(kill_pgid);
    }
}

/// How long a stopped program may take to end by itself.
const KILL_GRACE: Duration = Duration::from_millis(1_000);

/// Ends when the plan was stopped and [`KILL_GRACE`] is over.
async fn stop_ran_out(requested: &tokio::sync::watch::Receiver<Option<tokio::time::Instant>>) {
    let mut requested = requested.clone();
    let since = requested.wait_for(Option::is_some).await.ok().and_then(|since| *since);
    match since {
        Some(since) => tokio::time::sleep_until(since + KILL_GRACE).await,
        // Nobody can stop the plan any more.
        None => std::future::pending().await,
    }
}

/// Ends when no process of the groups `pids` lead is left.
async fn groups_gone(pids: &[u32]) {
    let alive = |pid: &u32| {
        rustix::process::Pid::from_raw(*pid as i32)
            .is_some_and(|group| rustix::process::test_kill_process_group(group).is_ok())
    };
    while pids.iter().any(alive) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Out,
    Err,
    Null,
}

fn status_code(status: std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        code
    } else if let Some(sig) = status.signal() {
        128 + sig
    } else {
        1
    }
}

/// Runs a bounded shell command (used for shell sources and parameterless actions).
pub async fn run_bounded_shell(
    command: &str,
    cwd: &Path,
    env: &HashMap<String, String>,
    timeout_ms: u64,
    max_output_bytes: usize,
    signal: Option<CancelSignal>,
) -> BoundedCommandResult {
    if signal.as_ref().is_some_and(CancelSignal::is_cancelled) {
        return BoundedCommandResult { aborted: true, ..Default::default() };
    }
    let shell =
        env.get("SHELL").filter(|s| Path::new(s.as_str()).is_absolute()).map(String::as_str).unwrap_or("/bin/sh");
    let step = WorkspaceArtifactArgvStep {
        connector: WorkspaceArtifactConnector::Semi,
        pipeline: vec![crate::template::WorkspaceArtifactArgvCommand {
            argv: vec![shell.to_owned(), "-c".to_owned(), command.to_owned()],
            redirects: Vec::new(),
            paths: None,
            env: None,
        }],
    };
    run_argv_plan_inner(
        ArgvPlanOptions {
            steps: vec![step],
            cwd: cwd.to_path_buf(),
            env: env.clone(),
            timeout_ms,
            max_output_bytes,
            signal,
        },
        true,
    )
    .await
}

/// `runArgvPlan(options)`.
pub async fn run_argv_plan(options: ArgvPlanOptions) -> BoundedCommandResult {
    run_argv_plan_inner(options, false).await
}

async fn run_argv_plan_inner(options: ArgvPlanOptions, allow_abs_argv0: bool) -> BoundedCommandResult {
    if options.signal.as_ref().is_some_and(CancelSignal::is_cancelled) {
        return BoundedCommandResult { aborted: true, ..Default::default() };
    }

    let stdout_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let stderr_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let total_bytes = Arc::new(AtomicUsize::new(0));
    let output_limit_exceeded = Arc::new(AtomicBool::new(false));
    let timed_out = Arc::new(AtomicBool::new(false));
    let aborted = Arc::new(AtomicBool::new(false));
    let stopped = Arc::new(AtomicBool::new(false));
    let background_stopped = Arc::new(AtomicBool::new(false));
    let active_pids = Arc::new(Mutex::new(Vec::<u32>::new()));
    let _left_behind = KillLeftBehind(Arc::clone(&active_pids));
    let (stop_sender, stop_requested) = tokio::sync::watch::channel(None::<tokio::time::Instant>);

    let stop_all = {
        let stopped = Arc::clone(&stopped);
        let active_pids = Arc::clone(&active_pids);
        Arc::new(move || {
            stopped.store(true, Ordering::SeqCst);
            let pids: Vec<u32> = active_pids.lock().map(|g| g.clone()).unwrap_or_default();
            for pid in pids {
                terminate_pgid(pid);
            }
            stop_sender.send_if_modified(|since| {
                since.is_none().then(|| *since = Some(tokio::time::Instant::now())).is_some()
            });
        })
    };

    let capture = |target: Arc<Mutex<Vec<u8>>>, chunk: &[u8]| {
        let prev = total_bytes.fetch_add(chunk.len(), Ordering::SeqCst);
        let remaining = options.max_output_bytes.saturating_sub(prev);
        if remaining > 0
            && let Ok(mut buf) = target.lock()
        {
            buf.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
        }
        if prev + chunk.len() > options.max_output_bytes && !output_limit_exceeded.swap(true, Ordering::SeqCst) {
            stop_all();
        }
    };

    // Timeout task.
    let timeout_handle = {
        let timed_out = Arc::clone(&timed_out);
        let stop_all = Arc::clone(&stop_all);
        let timeout_ms = options.timeout_ms;
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(timeout_ms)).await;
            timed_out.store(true, Ordering::SeqCst);
            stop_all();
        })
    };

    // Abort watcher task.
    let abort_handle = options.signal.clone().map(|sig| {
        let aborted = Arc::clone(&aborted);
        let stop_all = Arc::clone(&stop_all);
        tokio::spawn(async move {
            sig.cancelled().await;
            aborted.store(true, Ordering::SeqCst);
            stop_all();
        })
    });

    let workspace_root = std::fs::canonicalize(&options.cwd).ok();
    let mut last_status = 0i32;

    for step in &options.steps {
        if stopped.load(Ordering::SeqCst) {
            break;
        }
        if step.connector == WorkspaceArtifactConnector::And && last_status != 0 {
            continue;
        }
        if step.connector == WorkspaceArtifactConnector::Or && last_status == 0 {
            continue;
        }

        // Resolve programs first.
        let mut programs: Vec<PathBuf> = Vec::with_capacity(step.pipeline.len());
        let mut missing_cmd = false;
        for cmd in &step.pipeline {
            let prog_name = cmd.argv.first().map(String::as_str).unwrap_or("");
            let found = if allow_abs_argv0 && Path::new(prog_name).is_absolute() {
                Some(PathBuf::from(prog_name))
            } else {
                find_program_on_path(prog_name, &options.env)
            };
            match found {
                Some(path) => programs.push(path),
                None => {
                    let msg = format!("{prog_name}: command not found\n");
                    capture(Arc::clone(&stderr_buf), msg.as_bytes());
                    last_status = 127;
                    missing_cmd = true;
                    break;
                }
            }
        }
        if missing_cmd {
            continue;
        }

        // Re-check workspace-file slots just before starting the pipeline.
        let mut escaped = false;
        'path_check: for cmd in &step.pipeline {
            if let Some(ref paths) = cmd.paths {
                for &idx in paths {
                    if let Some(arg) = cmd.argv.get(idx)
                        && leads_outside(workspace_root.as_deref(), &options.cwd, arg)
                    {
                        let prog = cmd.argv.first().map(String::as_str).unwrap_or("");
                        let msg = format!(
                            "{prog}: {arg}: leads outside the workspace through a symbolic link, so it was not run\n"
                        );
                        capture(Arc::clone(&stderr_buf), msg.as_bytes());
                        last_status = 126;
                        escaped = true;
                        break 'path_check;
                    }
                }
            }
        }
        if escaped {
            continue;
        }
        if stopped.load(Ordering::SeqCst) {
            break;
        }

        // Spawn pipeline using OS pipes between adjacent commands.
        let n = step.pipeline.len();
        let mut pipe_readers: Vec<Option<std::io::PipeReader>> = (0..n).map(|_| None).collect();
        let mut pipe_writers: Vec<Option<std::io::PipeWriter>> = (0..n).map(|_| None).collect();
        let mut pipe_err = false;
        for i in 0..n.saturating_sub(1) {
            match aiden_core::spawn_lock::with_spawn_lock(std::io::pipe) {
                Ok((r, w)) => {
                    pipe_writers[i] = Some(w);
                    pipe_readers[i + 1] = Some(r);
                }
                Err(e) => {
                    let msg = format!("pipe: {e}\n");
                    capture(Arc::clone(&stderr_buf), msg.as_bytes());
                    last_status = 126;
                    pipe_err = true;
                    break;
                }
            }
        }
        if pipe_err {
            continue;
        }

        let mut children = Vec::with_capacity(n);
        let mut io_tasks = Vec::new();
        let mut step_pids = Vec::new();

        for (i, cmd_spec) in step.pipeline.iter().enumerate() {
            let is_last = i + 1 == n;
            let mut fd1 = Target::Out;
            let mut fd2 = Target::Err;
            for &redir in &cmd_spec.redirects {
                match redir {
                    WorkspaceArtifactRedirect::OutToNull => fd1 = Target::Null,
                    WorkspaceArtifactRedirect::ErrToNull => fd2 = Target::Null,
                    WorkspaceArtifactRedirect::ErrToOut => fd2 = fd1,
                }
            }

            let stdin_stdio = pipe_readers[i].take().map_or_else(Stdio::null, Stdio::from);
            let next_writer = pipe_writers[i].take();

            let mut command = Command::new(&programs[i]);
            if let Some(argv0) = cmd_spec.argv.first() {
                command.arg0(argv0);
            }
            command.args(&cmd_spec.argv[1..]);
            command.current_dir(&options.cwd);
            command.env_clear();
            for (k, v) in &options.env {
                command.env(k, v);
            }
            if let Some(ref extra) = cmd_spec.env {
                for (k, v) in extra {
                    command.env(k, v);
                }
            }
            command.process_group(0);
            command.stdin(stdin_stdio);

            // Handle stdout + stderr redirection cleanly, including `2>&1` into a pipe!
            let stderr_writer = if !is_last && fd2 == Target::Out {
                next_writer.as_ref().and_then(|w| w.try_clone().ok())
            } else {
                None
            };
            if fd1 == Target::Null {
                command.stdout(Stdio::null());
            } else if !is_last {
                command.stdout(next_writer.map_or_else(Stdio::null, Stdio::from));
            } else {
                command.stdout(Stdio::piped());
            }

            if fd2 == Target::Null {
                command.stderr(Stdio::null());
            } else if let Some(sw) = stderr_writer {
                command.stderr(Stdio::from(sw));
            } else {
                command.stderr(Stdio::piped());
            }

            let spawned = aiden_core::spawn_lock::with_spawn_lock(|| command.spawn());

            match spawned {
                Ok(mut child) => {
                    if let Some(pid) = child.id() {
                        step_pids.push(pid);
                        if let Ok(mut guard) = active_pids.lock() {
                            guard.push(pid);
                        }
                        if stopped.load(Ordering::SeqCst) {
                            terminate_pgid(pid);
                        }
                    }
                    if is_last && let Some(mut out) = child.stdout.take() {
                        let stdout_buf = Arc::clone(&stdout_buf);
                        let total_bytes = Arc::clone(&total_bytes);
                        let output_limit_exceeded = Arc::clone(&output_limit_exceeded);
                        let stop_all = Arc::clone(&stop_all);
                        let max_bytes = options.max_output_bytes;
                        io_tasks.push(tokio::spawn(async move {
                            let mut buf = [0u8; 8192];
                            while let Ok(n) = out.read(&mut buf).await {
                                if n == 0 {
                                    break;
                                }
                                let prev = total_bytes.fetch_add(n, Ordering::SeqCst);
                                let rem = max_bytes.saturating_sub(prev);
                                if rem > 0
                                    && let Ok(mut target) = stdout_buf.lock()
                                {
                                    target.extend_from_slice(&buf[..n.min(rem)]);
                                }
                                if prev + n > max_bytes && !output_limit_exceeded.swap(true, Ordering::SeqCst) {
                                    stop_all();
                                }
                            }
                        }));
                    }
                    if let Some(mut err) = child.stderr.take() {
                        let target_buf = if is_last && fd2 == Target::Out {
                            Arc::clone(&stdout_buf)
                        } else {
                            Arc::clone(&stderr_buf)
                        };
                        let total_bytes = Arc::clone(&total_bytes);
                        let output_limit_exceeded = Arc::clone(&output_limit_exceeded);
                        let stop_all = Arc::clone(&stop_all);
                        let max_bytes = options.max_output_bytes;
                        io_tasks.push(tokio::spawn(async move {
                            let mut buf = [0u8; 8192];
                            while let Ok(n) = err.read(&mut buf).await {
                                if n == 0 {
                                    break;
                                }
                                let prev = total_bytes.fetch_add(n, Ordering::SeqCst);
                                let rem = max_bytes.saturating_sub(prev);
                                if rem > 0
                                    && let Ok(mut target) = target_buf.lock()
                                {
                                    target.extend_from_slice(&buf[..n.min(rem)]);
                                }
                                if prev + n > max_bytes && !output_limit_exceeded.swap(true, Ordering::SeqCst) {
                                    stop_all();
                                }
                            }
                        }));
                    }
                    children.push((i, Some(child)));
                }
                Err(e) => {
                    let prog = cmd_spec.argv.first().map(String::as_str).unwrap_or("");
                    let msg = format!("{prog}: {e}\n");
                    capture(Arc::clone(&stderr_buf), msg.as_bytes());
                    children.push((i, None));
                }
            }
        }

        // Wait for all children in the pipeline.
        let mut statuses = vec![126i32; n];
        for (i, child_opt) in children {
            let Some(mut child) = child_opt else { continue };
            let status = tokio::select! {
                res = child.wait() => res.ok(),
                () = stop_ran_out(&stop_requested) => {
                    // Its group is told to end; a program that ignores that is killed.
                    step_pids.iter().copied().for_each(kill_pgid);
                    child.wait().await.ok()
                }
            };
            if let Some(s) = status {
                statuses[i] = status_code(s);
            }
        }
        // What the programs started may outlive them in their group (`createProcessGroupTerminator`).
        if stopped.load(Ordering::SeqCst) {
            tokio::select! {
                () = groups_gone(&step_pids) => {}
                () = stop_ran_out(&stop_requested) => step_pids.iter().copied().for_each(kill_pgid),
            }
        }

        // Drain stdout/stderr pipes with 1_000ms grace (for background descendants holding pipes open).
        let drain = async {
            for t in io_tasks {
                drop(t.await);
            }
        };
        if tokio::time::timeout(KILL_GRACE, drain).await.is_err() {
            background_stopped.store(true, Ordering::SeqCst);
            for &pid in &step_pids {
                terminate_pgid(pid);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            for &pid in &step_pids {
                kill_pgid(pid);
            }
        }

        if let Ok(mut guard) = active_pids.lock() {
            guard.retain(|p| !step_pids.contains(p));
        }

        if let Some(&code) = statuses.last() {
            last_status = code;
        }
    }

    timeout_handle.abort();
    if let Some(h) = abort_handle {
        h.abort();
    }

    let is_stopped = stopped.load(Ordering::SeqCst);
    let is_timed_out = timed_out.load(Ordering::SeqCst);
    let is_over_limit = output_limit_exceeded.load(Ordering::SeqCst);
    let is_aborted = aborted.load(Ordering::SeqCst);
    let is_bg = background_stopped.load(Ordering::SeqCst) && !is_timed_out && !is_over_limit && !is_aborted;

    let out_bytes = stdout_buf.lock().map(|g| g.clone()).unwrap_or_default();
    let err_bytes = stderr_buf.lock().map(|g| g.clone()).unwrap_or_default();

    BoundedCommandResult {
        stdout: decode_capped_utf8(out_bytes, is_over_limit),
        stderr: decode_capped_utf8(err_bytes, is_over_limit),
        exit_code: if is_stopped { None } else { Some(last_status) },
        timed_out: is_timed_out,
        output_limit_exceeded: is_over_limit,
        aborted: is_aborted,
        background_stopped: is_bg,
    }
}
