//! One HTML visual drawn by a browser of its own (`aiden-browser-engine --html-snapshot`), so that a
//! guest that never yields can be ended without harming the next one.

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use aiden_core::Clock as _;
use aiden_genui_core::snapshot_core::CancelSignal;
use base64::Engine as _;
use serde_json::Value;

use super::{BrowserEngineError, HtmlSnapshotOutput, HtmlSnapshotRequest};

/// How much longer than `timeout_ms` the worker itself waits for the guest. It is there for a worker
/// whose app is gone; an app that runs ends the capture first, and says which limit it ran into.
const WORKER_GRACE_MS: u64 = 2_000;

/// How soon an abort ends the worker.
const ABORT_POLL: Duration = Duration::from_millis(25);

/// Waits for the worker's answer. `signal` is the only time limit here: whoever aborts it learns from
/// it when the browser is up, and a worker without an answer is gone when this returns.
pub(super) fn capture(
    bin: &Path,
    profile_dir: Option<&Path>,
    request: &HtmlSnapshotRequest,
    signal: &CancelSignal,
) -> Result<HtmlSnapshotOutput, BrowserEngineError> {
    let protocol = |error: serde_json::Error| BrowserEngineError::Protocol(error.to_string());
    let mut payload = serde_json::to_value(request).map_err(protocol)?;
    // An engine from before this was added answers without saying it first.
    payload["announceBrowser"] = Value::Bool(true);
    payload["timeoutMs"] = Value::from(request.timeout_ms + WORKER_GRACE_MS);

    let mut cmd = Command::new(bin);
    cmd.arg("--html-snapshot").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    if let Some(dir) = profile_dir {
        cmd.env("AIDEN_BROWSER_PROFILE", dir);
    }
    signal.browser_starting();
    let mut child = aiden_core::spawn_lock::spawn(&mut cmd)
        .map_err(|error| BrowserEngineError::SidecarUnavailable(error.to_string()))?;
    let answer = answer(&mut child, &payload, signal);
    match answer {
        Ok(answer) => {
            std::thread::spawn(move || end_answered_worker(child));
            picture(&answer)
        }
        Err(error) => {
            drop(child.kill());
            drop(child.wait());
            Err(error)
        }
    }
}

fn answer(child: &mut Child, payload: &Value, signal: &CancelSignal) -> Result<Value, BrowserEngineError> {
    let pipes = child.stdin.take().zip(child.stdout.take());
    let (mut stdin, stdout) = pipes.ok_or_else(|| BrowserEngineError::Protocol("missing snapshot pipes".to_owned()))?;
    let (tx, lines) = std::sync::mpsc::channel();
    let payload = payload.to_string();
    // Both on a thread of their own: a worker that does not read must not hold the abort up either.
    std::thread::spawn(move || {
        drop(writeln!(stdin, "{payload}"));
        drop(stdin);
        for line in BufReader::new(stdout).lines() {
            if tx.send(line).is_err() {
                return;
            }
        }
    });
    loop {
        let line = match lines.recv_timeout(ABORT_POLL) {
            Ok(Ok(line)) => line,
            Ok(Err(error)) => return Err(BrowserEngineError::ProcessCrashed(error.to_string())),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(BrowserEngineError::ProcessCrashed("empty snapshot response".to_owned()));
            }
            Err(RecvTimeoutError::Timeout) if signal.is_aborted() => {
                return Err(BrowserEngineError::CommandFailed("The snapshot was cancelled.".to_owned()));
            }
            Err(RecvTimeoutError::Timeout) => continue,
        };
        let line: Value =
            serde_json::from_str(&line).map_err(|error| BrowserEngineError::Protocol(error.to_string()))?;
        if line.get("browserUp").is_none() {
            return Ok(line);
        }
        signal.browser_up();
    }
}

fn picture(answer: &Value) -> Result<HtmlSnapshotOutput, BrowserEngineError> {
    if let Some(error) = answer.get("error").and_then(Value::as_str) {
        return Err(BrowserEngineError::CommandFailed(error.to_owned()));
    }
    let data = answer
        .get("pngBase64")
        .and_then(Value::as_str)
        .ok_or_else(|| BrowserEngineError::Protocol("missing pngBase64".to_owned()))?;
    let png = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|error| BrowserEngineError::Protocol(error.to_string()))?;
    let side = |name| answer.get(name).and_then(Value::as_u64).and_then(|side| u32::try_from(side).ok()).unwrap_or(0);
    Ok(HtmlSnapshotOutput { png, width: side("width"), height: side("height") })
}

/// A worker that has answered shuts Chromium down and removes its throwaway profile, which takes
/// seconds on a busy computer; one that is stuck there is killed.
fn end_answered_worker(mut child: Child) {
    let clock = aiden_core::SystemClock::new();
    while clock.monotonic() < Duration::from_secs(30) {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        std::thread::park_timeout(Duration::from_millis(50));
    }
    drop(child.kill());
    drop(child.wait());
}
