//! `main/services/pi-runtime-failure.ts`: keeps host-only failure provenance off JSON, IPC,
//! and Pi journal payloads.

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

/// `PiRuntimePrivateFailure`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PiRuntimePrivateFailure {
    /// `inference-startup`.
    InferenceStartup,
    /// `inference`.
    Inference,
    /// `policy`.
    Policy,
}

impl PiRuntimePrivateFailure {
    /// The wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InferenceStartup => "inference-startup",
            Self::Inference => "inference",
            Self::Policy => "policy",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Key {
    api: String,
    provider: String,
    model: String,
    timestamp_bits: u64,
    error_message: Option<String>,
}

impl Key {
    fn new(api: &str, provider: &str, model: &str, timestamp: f64, error_message: Option<&str>) -> Self {
        Self {
            api: api.to_owned(),
            provider: provider.to_owned(),
            model: model.to_owned(),
            timestamp_bits: timestamp.to_bits(),
            error_message: error_message.map(ToOwned::to_owned),
        }
    }
}

const MAX_RECORDS: usize = 512;

fn registry() -> &'static Mutex<VecDeque<(Key, PiRuntimePrivateFailure)>> {
    static REGISTRY: OnceLock<Mutex<VecDeque<(Key, PiRuntimePrivateFailure)>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// Records host-only failure provenance for an assistant message identity without serializing
/// anything into JSON, IPC, or journal payloads.
pub fn mark_private_failure_key(
    api: &str,
    provider: &str,
    model: &str,
    timestamp: f64,
    error_message: Option<&str>,
    failure: PiRuntimePrivateFailure,
) {
    let key = Key::new(api, provider, model, timestamp, error_message);
    let mut guard = registry().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, existing)) = guard.iter_mut().find(|(k, _)| *k == key) {
        *existing = failure;
        return;
    }
    if guard.len() >= MAX_RECORDS {
        guard.pop_front();
    }
    guard.push_back((key, failure));
}

/// Looks up any host-only failure provenance recorded for the assistant message identity.
pub fn lookup_private_failure_key(
    api: &str,
    provider: &str,
    model: &str,
    timestamp: f64,
    error_message: Option<&str>,
) -> Option<PiRuntimePrivateFailure> {
    let key = Key::new(api, provider, model, timestamp, error_message);
    let guard = registry().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.iter().rev().find(|(k, _)| *k == key).map(|(_, f)| *f)
}
