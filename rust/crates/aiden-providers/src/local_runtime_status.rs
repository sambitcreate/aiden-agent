//! Port of `main/services/local-runtime-status.ts`: ask a local server (Ollama, LM Studio)
//! whether a model is already resident in memory, and report "loading" while a chat request warms
//! it. Only a local provider is probed, and only for a turn the user started.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use aiden_json::Value;
use aiden_provider_prefs::helpers::is_local_provider_deployment;
use aiden_provider_prefs::types::Provider;

use crate::discovery::{is_lm_studio_provider_id, is_ollama_provider_id};
use crate::http::{FetchRequest, HttpFetch};

/// `LocalModelLoadState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalModelLoadState {
    /// Resident in memory.
    Loaded,
    /// Known, but not resident.
    Unloaded,
    /// The backend is not probeable or the probe failed.
    Unknown,
}

use LocalModelLoadState::{Loaded, Unknown, Unloaded};

/// `LOCAL_RUNTIME_PROBE_TIMEOUT_MS`.
pub const LOCAL_RUNTIME_PROBE_TIMEOUT_MS: u64 = 2_000;
/// `LOCAL_RUNTIME_POLL_INTERVAL_MS`.
pub const LOCAL_RUNTIME_POLL_INTERVAL_MS: u64 = 500;
/// A status listing is small; a larger body is not one.
const MAX_STATUS_BYTES: usize = 4 * 1_048_576;

/// `normalizeLocalModelId`: `foo` and `foo:latest` are the same model.
pub fn normalize_local_model_id(model_id: &str) -> String {
    let id = model_id.trim().to_lowercase();
    id.strip_suffix(":latest").map(str::to_owned).unwrap_or(id)
}

/// `localModelIdsMatch`.
pub fn local_model_ids_match(left: &str, right: &str) -> bool {
    let (a, b) = (normalize_local_model_id(left), normalize_local_model_id(right));
    !a.is_empty() && !b.is_empty() && (a == b || a.starts_with(&format!("{b}:")) || b.starts_with(&format!("{a}:")))
}

/// The first non-empty string among `keys` (`(typeof x === "string" && x) || …`).
fn first_text<'a>(row: &'a Value, keys: &[&str]) -> &'a str {
    keys.iter().filter_map(|key| row.get(key)?.as_str()).find(|text| !text.is_empty()).unwrap_or_default()
}

/// `parseOllamaPsLoaded` over `/api/ps`.
pub fn parse_ollama_ps_loaded(value: &Value, model_id: &str) -> LocalModelLoadState {
    let Some(models) = value.get("models").and_then(Value::as_array) else { return Unknown };
    if models.iter().any(|row| local_model_ids_match(first_text(row, &["model", "name"]), model_id)) {
        Loaded
    } else {
        Unloaded
    }
}

fn row_state(row: &Value) -> Option<LocalModelLoadState> {
    match row.get("state").and_then(Value::as_str) {
        Some("loaded") => Some(Loaded),
        Some("not-loaded") => Some(Unloaded),
        _ => None,
    }
}

/// `parseLmStudioModelsLoaded` over `/api/v0/models` (`data`, `state`) or `/api/v1/models`
/// (`models`, `loaded_instances`).
pub fn parse_lm_studio_models_loaded(value: &Value, model_id: &str) -> LocalModelLoadState {
    let (rows, keys): (_, &[&str]) = if let Some(rows) = value.get("data").and_then(Value::as_array) {
        (rows, &["id"])
    } else if let Some(rows) = value.get("models").and_then(Value::as_array) {
        (rows, &["key", "id"])
    } else {
        return Unknown;
    };
    let v1 = keys.len() > 1;
    let mut matched = false;
    for row in rows.iter().filter(|row| local_model_ids_match(first_text(row, keys), model_id)) {
        matched = true;
        if v1 && let Some(instances) = row.get("loaded_instances").and_then(Value::as_array) {
            return if instances.is_empty() { Unloaded } else { Loaded };
        }
        if let Some(state) = row_state(row) {
            return state;
        }
    }
    // When JIT is off, `/api/v0/models` may only list loaded models.
    if matched { Unknown } else { Unloaded }
}

fn fetch_json(fetch: &dyn HttpFetch, base_url: &str, path: &str) -> Option<Value> {
    let mut url = url::Url::parse(base_url).ok()?;
    url.set_path(path);
    url.set_query(None);
    url.set_fragment(None);
    let request = FetchRequest {
        redirect: Some("error"),
        ..FetchRequest::get(url.to_string(), Vec::new(), LOCAL_RUNTIME_PROBE_TIMEOUT_MS, MAX_STATUS_BYTES)
    };
    let response = fetch.fetch(&request).ok().filter(|response| (200..300).contains(&response.status))?;
    aiden_json::parse(std::str::from_utf8(&response.body).ok()?).ok()
}

fn probe_ollama(fetch: &dyn HttpFetch, base_url: &str, model_id: &str) -> LocalModelLoadState {
    fetch_json(fetch, base_url, "/api/ps").map_or(Unknown, |value| parse_ollama_ps_loaded(&value, model_id))
}

fn probe_lm_studio(fetch: &dyn HttpFetch, base_url: &str, model_id: &str) -> LocalModelLoadState {
    ["/api/v0/models", "/api/v1/models"]
        .into_iter()
        .filter_map(|path| fetch_json(fetch, base_url, path))
        .map(|value| parse_lm_studio_models_loaded(&value, model_id))
        .find(|state| *state != Unknown)
        .unwrap_or(Unknown)
}

/// `probeLocalModelLoaded`: `Unknown` for a hosted provider, an unknown server or a failed probe.
pub fn probe_local_model_loaded(fetch: &dyn HttpFetch, provider: &Provider, model_id: &str) -> LocalModelLoadState {
    if model_id.trim().is_empty()
        || !is_local_provider_deployment(provider.deployment.as_deref(), Some(&provider.base_url))
    {
        return Unknown;
    }
    let base_url = provider.base_url.as_str();
    if is_ollama_provider_id(&provider.id) {
        return probe_ollama(fetch, base_url, model_id);
    }
    if is_lm_studio_provider_id(&provider.id) {
        return probe_lm_studio(fetch, base_url, model_id);
    }
    // Custom local: try both shapes without inventing a status.
    match probe_ollama(fetch, base_url, model_id) {
        Unknown => probe_lm_studio(fetch, base_url, model_id),
        state => state,
    }
}

/// What a [`LocalModelLoadMonitor`] reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalModelLoadEvent {
    /// `onLoading`.
    Loading,
    /// `onReady` (only after `Loading`).
    Ready,
}

#[derive(Default)]
struct MonitorState {
    stopped: Mutex<bool>,
    wake: Condvar,
    announced: AtomicBool,
}

/// `startLocalModelLoadMonitor`'s handle. Dropping it stops the polling.
pub struct LocalModelLoadMonitor {
    state: Arc<MonitorState>,
    report: Arc<dyn Fn(LocalModelLoadEvent) + Send + Sync>,
}

impl LocalModelLoadMonitor {
    /// Poll `provider` on a worker thread while a chat request may be warming `model_id`.
    pub fn start(
        fetch: Arc<dyn HttpFetch>,
        provider: Provider,
        model_id: String,
        interval: Duration,
        report: Arc<dyn Fn(LocalModelLoadEvent) + Send + Sync>,
    ) -> Self {
        let monitor = Self { state: Arc::default(), report };
        let (state, report) = (Arc::clone(&monitor.state), Arc::clone(&monitor.report));
        std::thread::spawn(move || {
            loop {
                let probed = probe_local_model_loaded(fetch.as_ref(), &provider, &model_id);
                let mut stopped = state.stopped.lock().unwrap_or_else(PoisonError::into_inner);
                if *stopped {
                    return;
                }
                match probed {
                    Unloaded => {
                        if !state.announced.swap(true, Ordering::SeqCst) {
                            report(LocalModelLoadEvent::Loading);
                        }
                    }
                    Loaded => {
                        *stopped = true;
                        if state.announced.load(Ordering::SeqCst) {
                            report(LocalModelLoadEvent::Ready);
                        }
                        return;
                    }
                    // Never fake a loading label.
                    Unknown => {
                        *stopped = true;
                        return;
                    }
                }
                let (guard, _) = state
                    .wake
                    .wait_timeout_while(stopped, interval, |stopped| !*stopped)
                    .unwrap_or_else(PoisonError::into_inner);
                if *guard {
                    return;
                }
            }
        });
        monitor
    }

    /// `monitor.announcedLoading`.
    pub fn announced_loading(&self) -> bool {
        self.state.announced.load(Ordering::SeqCst)
    }

    /// Stop polling; `true` when this call stopped it.
    pub fn stop(&self) -> bool {
        let mut stopped = self.state.stopped.lock().unwrap_or_else(PoisonError::into_inner);
        let running = !*stopped;
        *stopped = true;
        self.state.wake.notify_all();
        running
    }

    /// The stream's first activity: stop, and report ready when loading was announced and no
    /// probe has reported it yet (`stopLoadMonitor(entry, true)`).
    pub fn finish(&self) {
        if self.stop() && self.announced_loading() {
            (self.report)(LocalModelLoadEvent::Ready);
        }
    }
}

impl Drop for LocalModelLoadMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

impl std::fmt::Debug for LocalModelLoadMonitor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalModelLoadMonitor").field("announced", &self.announced_loading()).finish_non_exhaustive()
    }
}
