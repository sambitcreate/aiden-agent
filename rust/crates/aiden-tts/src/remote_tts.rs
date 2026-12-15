//! Playback-only Remote Read Aloud adapter (`main/services/aiden-remote-tts.ts`).

use crate::gemini_wire::TtsWireAudioMime;
use crate::service::{TtsOwner, TtsService, TtsStartError};
use crate::settings::{TTS_LIMITS, TtsJobSnapshot, TtsSourceRef, parse_tts_start_request};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

pub const REMOTE_TTS_FEATURE: &str = "tts-v1";

pub trait RemoteTtsAuthority: Send + Sync {
    fn device_id(&self) -> &str;
    fn chat_id(&self) -> &str;
    fn current(&self) -> bool;
    fn authorize(&self) -> Result<(), String>;
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct RemoteTtsError {
    pub code: String,
    pub message: String,
    pub status: u16,
}

impl RemoteTtsError {
    pub fn new(code: impl Into<String>, message: impl Into<String>, status: u16) -> Self {
        Self { code: code.into(), message: message.into(), status }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteTtsStatus {
    pub enabled: bool,
    pub ready: bool,
    pub settings_revision: String,
    pub source: Option<TtsSourceRef>,
    pub job: Option<TtsJobSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteTtsAudioChunk {
    pub mime_type: TtsWireAudioMime,
    pub sample_rate: u32,
    pub channels: u16,
    pub segment_bytes: usize,
    pub next_offset: usize,
    pub complete: bool,
    pub bytes_base64: String,
}

#[derive(Debug, Clone, Default)]
struct IntentEntry {
    pending: usize,
    retained: bool,
}

struct RemoteSession {
    owner: Arc<TtsOwner>,
    device_id: String,
    authority: Arc<Mutex<Arc<dyn RemoteTtsAuthority>>>,
    request_id: Option<String>,
    source_intents: HashSet<String>,
    request_intents: HashSet<String>,
    job_id: Option<String>,
    source: Option<TtsSourceRef>,
    touched_at: u64,
}

#[derive(Default)]
struct RemoteState {
    sessions: HashMap<(String, String), RemoteSession>,
    closed: bool,
    revoked_devices: HashSet<String>,
    source_intents: HashMap<String, IntentEntry>,
    request_intents: HashMap<String, IntentEntry>,
    cancelled_intents: HashSet<String>,
}

/// `service.start`, as the remote service calls it.
pub type RemoteTtsStart = Arc<
    dyn Fn(&Arc<TtsOwner>, &crate::settings::TtsStartRequest) -> Result<TtsJobSnapshot, TtsStartError> + Send + Sync,
>;

pub struct AidenRemoteTtsService {
    service: Arc<TtsService>,
    start_job: RemoteTtsStart,
    now_fn: Arc<dyn Fn() -> u64 + Send + Sync>,
    state: Mutex<RemoteState>,
}

impl AidenRemoteTtsService {
    pub fn new(service: Arc<TtsService>) -> Self {
        let clock = aiden_core::SystemClock::new();
        Self::with_clock(
            service,
            Arc::new(move || u64::try_from(aiden_core::Clock::now_ms(&clock).max(0)).unwrap_or(0)),
        )
    }

    pub fn with_clock(service: Arc<TtsService>, now_fn: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        let local = Arc::clone(&service);
        Self::with_start(service, now_fn, Arc::new(move |owner, request| local.start(owner, request)))
    }

    /// [`Self::with_clock`] starting jobs through `start_job`.
    pub fn with_start(
        service: Arc<TtsService>,
        now_fn: Arc<dyn Fn() -> u64 + Send + Sync>,
        start_job: RemoteTtsStart,
    ) -> Self {
        Self { service, start_job, now_fn, state: Mutex::new(RemoteState::default()) }
    }

    fn intent_hash(device_id: &str, chat_id: &str, value: &Value) -> String {
        let mut hasher = Sha256::new();
        let payload = serde_json::json!([device_id, chat_id, value]).to_string();
        hasher.update(payload.as_bytes());
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write as _;
            if write!(&mut hex, "{b:02x}").is_err() {
                break;
            }
        }
        hex
    }

    /// The 30-second sweep (TS `idleTimer`): stops sessions idle for two minutes and drops the
    /// ones whose phone lost access. The host that mounts the service runs it on a timer.
    pub fn reclaim_idle(&self) {
        self.reclaim_idle_locked(&mut self.state.lock().unwrap_or_else(|e| e.into_inner()), false);
    }

    fn reclaim_idle_locked(&self, st: &mut RemoteState, capacity: bool) {
        if st.closed {
            return;
        }
        let now = (self.now_fn)();
        let keys: Vec<(String, String)> = st.sessions.keys().cloned().collect();
        for key in keys {
            let Some(session) = st.sessions.get(&key) else {
                continue;
            };
            let idle = now.saturating_sub(session.touched_at) > 120_000;
            if idle {
                self.service.stop(&session.owner);
            }
            if (session.owner.is_destroyed() || (capacity && idle))
                && let Some(removed) = st.sessions.remove(&key)
            {
                removed.owner.invalidate();
            }
        }
    }

    fn lookup_locked<'a>(
        &self,
        st: &'a mut RemoteState,
        authority: &Arc<dyn RemoteTtsAuthority>,
    ) -> Result<Option<&'a mut RemoteSession>, RemoteTtsError> {
        if st.closed || st.revoked_devices.contains(authority.device_id()) || !authority.current() {
            return Err(RemoteTtsError::new("credential_revoked", "Read Aloud access is no longer available.", 403));
        }
        let key = (authority.device_id().to_owned(), authority.chat_id().to_owned());
        let now = (self.now_fn)();
        if let Some(session) = st.sessions.get_mut(&key) {
            *session.authority.lock().unwrap_or_else(|e| e.into_inner()) = Arc::clone(authority);
            session.touched_at = now;
            if session.owner.is_destroyed() {
                return Err(RemoteTtsError::new(
                    "credential_revoked",
                    "Read Aloud access is no longer available.",
                    403,
                ));
            }
            return Ok(Some(session));
        }
        Ok(None)
    }

    fn get_or_create_session_locked(
        &self,
        st: &mut RemoteState,
        authority: &Arc<dyn RemoteTtsAuthority>,
    ) -> Result<(String, String), RemoteTtsError> {
        if self.lookup_locked(st, authority)?.is_some() {
            return Ok((authority.device_id().to_owned(), authority.chat_id().to_owned()));
        }
        if st.sessions.len() >= 256 {
            self.reclaim_idle_locked(st, true);
        }
        if st.sessions.len() >= 256 {
            return Err(RemoteTtsError::new(
                "rate_limited",
                "The Read Aloud session limit was reached on your computer.",
                429,
            ));
        }
        let key = (authority.device_id().to_owned(), authority.chat_id().to_owned());
        let auth_cell = Arc::new(Mutex::new(Arc::clone(authority)));
        let auth_for_cb = Arc::clone(&auth_cell);
        // The owner the authorizer belongs to, so a failed or no-longer-current authorization
        // invalidates the session (TS `session.invalidate()`): its retained audio is purged.
        let self_owner: Arc<std::sync::OnceLock<std::sync::Weak<TtsOwner>>> = Arc::default();
        let owner_for_cb = Arc::clone(&self_owner);
        let owner = TtsOwner::remote(
            format!("remote-tts:{}", Uuid::new_v4()),
            Arc::new(move |chat_id: &str| {
                let invalidate = || {
                    if let Some(owner) = owner_for_cb.get().and_then(std::sync::Weak::upgrade) {
                        owner.invalidate();
                    }
                };
                let auth = auth_for_cb.lock().unwrap_or_else(|e| e.into_inner()).clone();
                if !auth.current() {
                    invalidate();
                    return Err("Remote speech authorization changed.".to_owned());
                }
                if chat_id != auth.chat_id() {
                    return Err("Remote speech authorization changed.".to_owned());
                }
                auth.authorize().inspect_err(|_| invalidate())
            }),
        );
        self_owner.get_or_init(|| Arc::downgrade(&owner));
        let now = (self.now_fn)();
        st.sessions.insert(
            key.clone(),
            RemoteSession {
                owner,
                device_id: authority.device_id().to_owned(),
                authority: auth_cell,
                request_id: None,
                source_intents: HashSet::new(),
                request_intents: HashSet::new(),
                job_id: None,
                source: None,
                touched_at: now,
            },
        );
        Ok(key)
    }

    pub fn status(&self, authority: Option<&Arc<dyn RemoteTtsAuthority>>) -> Result<RemoteTtsStatus, RemoteTtsError> {
        let (owner, job_id, chat_id) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(auth) = authority {
                let session = self.lookup_locked(&mut st, auth)?;
                let owner = session
                    .as_ref()
                    .map(|s| Arc::clone(&s.owner))
                    .unwrap_or_else(|| TtsOwner::desktop("remote-tts-status"));
                let job_id = session.as_ref().and_then(|s| s.job_id.clone());
                (owner, job_id, Some(auth.chat_id().to_owned()))
            } else {
                (TtsOwner::desktop("remote-tts-status"), None, None)
            }
        };
        let status = self.service.status(&owner, chat_id.as_deref());
        if authority.is_some_and(|a| !a.current()) || owner.is_destroyed() {
            return Err(RemoteTtsError::new("credential_revoked", "Read Aloud access was revoked.", 403));
        }
        let job = job_id.and_then(|id| self.service.job_status(&owner, &id));
        Ok(RemoteTtsStatus {
            enabled: status.settings.enabled,
            ready: status.synthesis_ready,
            settings_revision: status.settings_revision,
            source: status.latest_source.source,
            job,
        })
    }

    pub fn start(
        &self,
        authority: &Arc<dyn RemoteTtsAuthority>,
        input: &Value,
    ) -> Result<TtsJobSnapshot, RemoteTtsError> {
        let request = parse_tts_start_request(input)
            .map_err(|_| RemoteTtsError::new("invalid_request", "Invalid Read Aloud request.", 400))?;
        if request.source.chat_id != authority.chat_id() {
            return Err(RemoteTtsError::new("invalid_request", "Read Aloud source does not match this chat.", 400));
        }
        let request_intent =
            Self::intent_hash(authority.device_id(), authority.chat_id(), &Value::String(request.request_id.clone()));
        let source_intent = Self::intent_hash(
            authority.device_id(),
            authority.chat_id(),
            &serde_json::json!([&request.source.message_id, &request.source.source_revision]),
        );

        let (key, owner) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let key = self.get_or_create_session_locked(&mut st, authority)?;
            let Some(session) = st.sessions.get(&key) else {
                return Err(RemoteTtsError::new(
                    "credential_revoked",
                    "Read Aloud access is no longer available.",
                    403,
                ));
            };
            let owner = Arc::clone(&session.owner);
            (key, owner)
        };

        if let Err(err) = owner.authorize_source(authority.chat_id()) {
            owner.invalidate();
            return Err(RemoteTtsError::new("credential_revoked", err, 403));
        }

        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.cancelled_intents.contains(&request_intent) {
                return Err(RemoteTtsError::new("invalid_request", "Read Aloud was stopped before it started.", 409));
            }
            let session_has_req = st.sessions.get(&key).is_some_and(|s| s.request_intents.contains(&request_intent));
            let session_has_src = st.sessions.get(&key).is_some_and(|s| s.source_intents.contains(&source_intent));
            if (st.request_intents.contains_key(&request_intent) && !session_has_req)
                || (st.source_intents.contains_key(&source_intent) && !session_has_src)
            {
                return Err(RemoteTtsError::new(
                    "not_found",
                    "This soundbite session expired. It will not be generated again automatically.",
                    404,
                ));
            }
            if (!st.source_intents.contains_key(&source_intent) && st.source_intents.len() >= 16_384)
                || (!st.request_intents.contains_key(&request_intent) && st.request_intents.len() >= 16_384)
            {
                return Err(RemoteTtsError::new(
                    "rate_limited",
                    "The Read Aloud intent limit was reached on your computer.",
                    429,
                ));
            }

            st.source_intents.entry(source_intent.clone()).or_default().pending += 1;
            st.request_intents.entry(request_intent.clone()).or_default().pending += 1;
            if let Some(session) = st.sessions.get_mut(&key) {
                session.source_intents.insert(source_intent.clone());
                session.request_intents.insert(request_intent.clone());
                session.request_id = Some(request.request_id.clone());
            }
        }

        let start_res = (self.start_job)(&owner, &request);
        let retain = match &start_res {
            Ok(_) => true,
            Err(TtsStartError { safe }) => safe.generation_may_have_been_billed,
        };

        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let RemoteState { source_intents, request_intents, sessions, .. } = &mut *st;
            settle_intent(
                source_intents,
                &source_intent,
                retain,
                sessions.get_mut(&key).map(|s| &mut s.source_intents),
            );
            settle_intent(
                request_intents,
                &request_intent,
                retain,
                sessions.get_mut(&key).map(|s| &mut s.request_intents),
            );
            if let Ok(job) = &start_res
                && let Some(session) = sessions.get_mut(&key)
                && session.request_id.as_deref() == Some(request.request_id.as_str())
            {
                session.job_id = Some(job.job_id.clone());
                session.source = Some(request.source.clone());
            }
        }

        start_res.map_err(|e| RemoteTtsError::new("invalid_request", e.safe.message, 409))
    }

    pub fn read(
        &self,
        authority: &Arc<dyn RemoteTtsAuthority>,
        job_id: &str,
        segment: usize,
        offset: usize,
    ) -> Result<RemoteTtsAudioChunk, RemoteTtsError> {
        let (owner, expected_source) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(session) = self.lookup_locked(&mut st, authority)? else {
                return Err(RemoteTtsError::new("not_found", "This soundbite is unavailable.", 404));
            };
            if session.job_id.as_deref() != Some(job_id) {
                return Err(RemoteTtsError::new("not_found", "This soundbite is unavailable.", 404));
            }
            (Arc::clone(&session.owner), session.source.clone())
        };

        let status = self.service.status(&owner, Some(authority.chat_id()));
        let latest = status.latest_source.source.as_ref();
        if latest.map(|s| s.source_revision.as_str()) != expected_source.as_ref().map(|s| s.source_revision.as_str())
            || latest.map(|s| s.message_id.as_str()) != expected_source.as_ref().map(|s| s.message_id.as_str())
        {
            return Err(RemoteTtsError::new("not_found", "The response changed before its audio could be read.", 404));
        }
        if !status.settings.enabled {
            return Err(RemoteTtsError::new(
                "capability_denied",
                "Turn on Read Aloud in Aiden Agent on your computer.",
                403,
            ));
        }
        let Some(audio) = self.service.read_audio(&owner, job_id, segment, offset, TTS_LIMITS.audio_read_max_bytes)
        else {
            return Err(RemoteTtsError::new(
                "not_found",
                "This soundbite is no longer retained. It will not be generated again automatically.",
                404,
            ));
        };
        Ok(RemoteTtsAudioChunk {
            mime_type: audio.mime_type,
            sample_rate: audio.sample_rate,
            channels: audio.channels,
            segment_bytes: audio.segment_bytes,
            next_offset: audio.next_offset,
            complete: audio.complete,
            bytes_base64: BASE64.encode(&audio.bytes),
        })
    }

    pub fn stop(&self, authority: &Arc<dyn RemoteTtsAuthority>, input: &Value) -> Result<(), RemoteTtsError> {
        let Some(obj) = input.as_object() else {
            return Err(RemoteTtsError::new("invalid_request", "Invalid Read Aloud stop request.", 400));
        };
        if obj.len() != 1 || !obj.contains_key("requestId") {
            return Err(RemoteTtsError::new("invalid_request", "Invalid Read Aloud stop request.", 400));
        }
        let Some(request_id) = obj.get("requestId").and_then(Value::as_str) else {
            return Err(RemoteTtsError::new("invalid_request", "Invalid Read Aloud stop request.", 400));
        };
        if request_id.is_empty() || request_id.len() > 128 {
            return Err(RemoteTtsError::new("invalid_request", "Invalid Read Aloud request identity.", 400));
        }
        let intent =
            Self::intent_hash(authority.device_id(), authority.chat_id(), &Value::String(request_id.to_owned()));
        let owner_to_stop = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let matching_owner = self
                .lookup_locked(&mut st, authority)?
                .and_then(|s| (s.request_id.as_deref() == Some(request_id)).then(|| Arc::clone(&s.owner)));
            if st.cancelled_intents.len() >= 16_384 && !st.cancelled_intents.contains(&intent) {
                if let Some(o) = matching_owner {
                    drop(st);
                    self.service.stop(&o);
                }
                return Err(RemoteTtsError::new("rate_limited", "Read Aloud intent limit reached.", 429));
            }
            st.cancelled_intents.insert(intent);
            matching_owner
        };
        if let Some(owner) = owner_to_stop {
            self.service.stop(&owner);
        }
        Ok(())
    }

    pub fn suspend(&self) {
        let owners: Vec<Arc<TtsOwner>> = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.closed = true;
            st.sessions.values().map(|s| Arc::clone(&s.owner)).collect()
        };
        for owner in owners {
            self.service.stop(&owner);
        }
    }

    pub fn resume(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).closed = false;
    }

    pub fn revoke_device(&self, device_id: &str) {
        let owners: Vec<Arc<TtsOwner>> = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.revoked_devices.len() >= 16_384 {
                drop(st);
                self.close();
                return;
            }
            st.revoked_devices.insert(device_id.to_owned());
            let keys: Vec<(String, String)> =
                st.sessions.iter().filter(|(_, s)| s.device_id == device_id).map(|(k, _)| k.clone()).collect();
            keys.into_iter().filter_map(|k| st.sessions.remove(&k).map(|s| s.owner)).collect()
        };
        for owner in owners {
            owner.invalidate();
        }
    }

    pub fn close(&self) {
        let owners: Vec<Arc<TtsOwner>> = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.closed = true;
            let owners = st.sessions.values().map(|s| Arc::clone(&s.owner)).collect();
            st.sessions.clear();
            st.source_intents.clear();
            st.request_intents.clear();
            st.cancelled_intents.clear();
            owners
        };
        for owner in owners {
            owner.invalidate();
        }
    }
}

fn settle_intent(
    ledger: &mut HashMap<String, IntentEntry>,
    key: &str,
    retain: bool,
    local: Option<&mut HashSet<String>>,
) {
    let remove = if let Some(entry) = ledger.get_mut(key) {
        entry.pending = entry.pending.saturating_sub(1);
        entry.retained |= retain;
        entry.pending == 0 && !entry.retained
    } else {
        false
    };
    if remove {
        ledger.remove(key);
        if let Some(set) = local {
            set.remove(key);
        }
    }
}
