//! Ported from main/services/gemini-live/acceptance-evidence.test.ts (implementation: `main/services/gemini-live/acceptance-evidence.ts`)

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

/// Env var naming the evidence file.
pub const GEMINI_LIVE_ACCEPTANCE_EVIDENCE_ENV: &str = "AIDEN_GEMINI_LIVE_ACCEPTANCE_EVIDENCE_PATH";
/// Fixed evidence filename.
pub const GEMINI_LIVE_ACCEPTANCE_EVIDENCE_FILE: &str = "gemini-live-acceptance-evidence.jsonl";

/// Fixed events the smoke records.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GeminiLiveAcceptanceEvidenceEvent {
    /// Session ready.
    Ready,
    /// First provider audio/response.
    ProviderResponse,
    /// Stop requested.
    StopRequested,
    /// Session stopped.
    Stopped,
}

impl GeminiLiveAcceptanceEvidenceEvent {
    /// Wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::ProviderResponse => "provider_response",
            Self::StopRequested => "stop_requested",
            Self::Stopped => "stopped",
        }
    }
}

/// A fixed-event evidence recorder.
pub struct GeminiLiveAcceptanceEvidenceRecorder {
    path: PathBuf,
    started: u64,
    now: Box<dyn Fn() -> u64 + Send>,
    recorded: HashSet<GeminiLiveAcceptanceEvidenceEvent>,
    accepted_session_id: Option<String>,
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() && path.is_absolute() { PathBuf::from("/") } else { out }
}

/// Production-inert recorder requiring the exact path inside the isolated userData.
pub fn create_gemini_live_acceptance_evidence_recorder(
    environment: &HashMap<String, String>,
    user_data_path: &str,
    now: impl Fn() -> u64 + Send + 'static,
) -> Option<GeminiLiveAcceptanceEvidenceRecorder> {
    if environment.get("AIDEN_GEMINI_LIVE_REAL_ACCEPTANCE").map(|v| v.trim()) != Some("1") {
        return None;
    }
    let configured = environment.get(GEMINI_LIVE_ACCEPTANCE_EVIDENCE_ENV).map(|v| v.trim()).unwrap_or("");
    if configured.is_empty() || !Path::new(configured).is_absolute() {
        return None;
    }
    let expected = normalize(&Path::new(user_data_path).join(GEMINI_LIVE_ACCEPTANCE_EVIDENCE_FILE));
    if normalize(Path::new(configured)) != expected {
        return None;
    }
    let file = OpenOptions::new().write(true).create_new(true).open(&expected).ok()?;
    drop(file);
    let started = now();
    Some(GeminiLiveAcceptanceEvidenceRecorder {
        path: expected,
        started,
        now: Box::new(now),
        recorded: HashSet::new(),
        accepted_session_id: None,
    })
}

impl GeminiLiveAcceptanceEvidenceRecorder {
    /// Records one fixed event for the accepted session.
    pub fn record(&mut self, event: GeminiLiveAcceptanceEvidenceEvent, session_id: &str) {
        if self.accepted_session_id.is_none() {
            if event != GeminiLiveAcceptanceEvidenceEvent::Ready || session_id.is_empty() {
                return;
            }
            self.accepted_session_id = Some(session_id.to_owned());
        }
        if self.accepted_session_id.as_deref() != Some(session_id) {
            return;
        }
        if !self.recorded.insert(event) {
            return;
        }
        let elapsed = (self.now)().saturating_sub(self.started);
        let line =
            format!("{{\"event\":\"{}\",\"elapsedMs\":{elapsed},\"sessionId\":\"{}\"}}\n", event.as_str(), session_id);
        if let Ok(mut file) = OpenOptions::new().append(true).create(true).open(&self.path) {
            drop(file.write_all(line.as_bytes()));
        }
    }
}
