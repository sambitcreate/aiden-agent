//! Read-aloud frontend controller (`renderer/lib/tts-client.ts`).

use crate::audio_store::TtsAudioReadResult;
use crate::service::TtsServiceStatus;
use crate::settings::{
    TTS_LIMITS, TtsErrorCode, TtsJobKind, TtsJobPhase, TtsJobSnapshot, TtsSafeError, TtsServiceEvent, TtsSourceRef,
    TtsStartRequest, TtsStatusV1,
};
use crate::source::TtsLatestSourceProjection;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadAloudState {
    pub status: Option<TtsStatusV1>,
    pub latest_source: Option<TtsLatestSourceProjection>,
    pub job: Option<TtsJobSnapshot>,
    pub playing: bool,
    pub paused: bool,
    pub busy: bool,
    pub error: Option<TtsSafeError>,
}

pub fn playback_unavailable_error() -> TtsSafeError {
    TtsSafeError {
        code: TtsErrorCode::PlaybackUnavailable,
        message: "Playback stopped before the response finished. Try reading aloud again.".to_owned(),
        retryable: false,
        generation_may_have_been_billed: true,
    }
}

pub trait TtsClientPlayer: Send + Sync {
    fn prime(&self) -> Result<(), String>;
    fn play_segment(&self, index: usize, bytes: &[u8]) -> Result<(), String>;
    fn pause(&self) -> Result<(), String>;
    fn resume(&self) -> Result<(), String>;
    fn stop(&self);
    fn is_playing(&self) -> bool;
    fn segments_played(&self) -> usize;
}

pub trait TtsClientApi: Send + Sync {
    fn status(&self, chat_id: Option<&str>) -> Result<TtsServiceStatus, String>;
    fn start(&self, request: &TtsStartRequest) -> Result<Result<TtsJobSnapshot, TtsSafeError>, String>;
    fn preview(&self) -> Result<Result<TtsJobSnapshot, TtsSafeError>, String>;
    fn read_audio(
        &self,
        job_id: &str,
        segment: usize,
        offset: usize,
        max_bytes: usize,
    ) -> Result<Option<TtsAudioReadResult>, String>;
    fn pause(&self) -> Result<Option<TtsJobSnapshot>, String>;
    fn resume(&self) -> Result<Option<TtsJobSnapshot>, String>;
    fn stop(&self) -> Result<(), String>;
}

struct PendingStart {
    kind: TtsJobKind,
    chat_id: Option<String>,
    snapshot: Option<TtsJobSnapshot>,
}

struct ControllerInner {
    state: ReadAloudState,
    player: Option<Arc<dyn TtsClientPlayer>>,
    scheduled_segments: HashSet<usize>,
    pumping_epoch: Option<u64>,
    finished_epoch: Option<u64>,
    epoch: u64,
    status_epoch: u64,
    disposed: bool,
    chat_id: Option<String>,
    pending: Option<PendingStart>,
}

type PlayerFactory = Arc<dyn Fn(Arc<dyn Fn(usize) + Send + Sync>) -> Arc<dyn TtsClientPlayer> + Send + Sync>;

pub struct ReadAloudController {
    inner: Arc<Mutex<ControllerInner>>,
    api: Arc<dyn TtsClientApi>,
    create_player: PlayerFactory,
}

impl ReadAloudController {
    pub fn new(api: Arc<dyn TtsClientApi>, create_player: PlayerFactory) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(Mutex::new(ControllerInner {
                state: ReadAloudState::default(),
                player: None,
                scheduled_segments: HashSet::new(),
                pumping_epoch: None,
                finished_epoch: None,
                epoch: 0,
                status_epoch: 0,
                disposed: false,
                chat_id: None,
                pending: None,
            })),
            api,
            create_player,
        })
    }

    pub fn activate(&self, chat_id: Option<&str>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.disposed = false;
        inner.chat_id = chat_id.map(str::to_owned);
        inner.state.latest_source = None;
    }

    pub fn head(&self) -> ReadAloudState {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).state.clone()
    }

    pub fn refresh_status(&self, chat_id: Option<&str>) {
        let (revision, effective_chat) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.disposed {
                return;
            }
            if let Some(id) = chat_id {
                inner.chat_id = Some(id.to_owned());
            }
            inner.status_epoch += 1;
            (inner.status_epoch, inner.chat_id.clone())
        };
        if let Ok(status) = self.api.status(effective_chat.as_deref()) {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.disposed || revision != inner.status_epoch {
                return;
            }
            inner.state.status = Some(TtsStatusV1 {
                settings: status.settings,
                settings_revision: status.settings_revision,
                credential_ready: status.credential_ready,
                credential_source_label: status.credential_source_label,
                synthesis_ready: status.synthesis_ready,
            });
            inner.state.latest_source = Some(status.latest_source);
        }
    }

    pub fn handle_event(self: &Arc<Self>, event: TtsServiceEvent) {
        match event {
            TtsServiceEvent::Status => {
                if !self.inner.lock().unwrap_or_else(|e| e.into_inner()).disposed {
                    self.refresh_status(None);
                }
            }
            TtsServiceEvent::Job { snapshot } => {
                let should_accept = {
                    let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if inner.disposed {
                        return;
                    }
                    if let Some(pending) = inner.pending.as_mut()
                        && pending.kind == snapshot.kind
                        && pending.chat_id == snapshot.chat_id
                    {
                        pending.snapshot = Some(snapshot.clone());
                    }
                    let same_job = inner.state.job.as_ref().is_some_and(|j| j.job_id == snapshot.job_id);
                    same_job && inner.player.is_some()
                };
                if should_accept {
                    self.accept_snapshot(snapshot);
                }
            }
        }
    }

    fn accept_snapshot(self: &Arc<Self>, snapshot: TtsJobSnapshot) {
        if matches!(snapshot.phase, TtsJobPhase::Cancelled | TtsJobPhase::Failed) {
            self.reset_playback();
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.state.error = snapshot.error.clone();
            inner.state.job = Some(snapshot);
            inner.state.busy = false;
            inner.state.playing = false;
            inner.state.paused = false;
            return;
        }
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.state.job = Some(snapshot);
        }
        self.sync_playback();
        self.pump();
    }

    fn is_current_locked(inner: &ControllerInner, epoch: u64, job_id: Option<&str>) -> bool {
        !inner.disposed
            && epoch == inner.epoch
            && match job_id {
                Some(id) => inner.state.job.as_ref().is_some_and(|j| j.job_id == id),
                None => true,
            }
    }

    fn sync_playback(&self) {
        let should_release_slot = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let playing = !inner.state.paused && inner.player.as_ref().is_some_and(|p| p.is_playing());
            let waiting = inner.state.job.as_ref().is_some_and(|job| {
                job.phase != TtsJobPhase::Completed || inner.scheduled_segments.len() < job.ready_segments
            });
            inner.state.playing = playing;
            inner.state.busy = !inner.state.paused && !playing && waiting;

            let finished = inner.state.job.as_ref().is_some_and(|job| {
                job.phase == TtsJobPhase::Completed
                    && !playing
                    && !inner.state.paused
                    && inner.player.as_ref().is_some_and(|p| p.segments_played() >= job.total_segments)
                    && inner.finished_epoch != Some(inner.epoch)
            });
            if finished {
                inner.finished_epoch = Some(inner.epoch);
                true
            } else {
                false
            }
        };
        if should_release_slot {
            drop(self.api.stop());
        }
    }

    pub fn pump(&self) {
        let (epoch, job_id, player) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let epoch = inner.epoch;
            let Some(job_id) = inner.state.job.as_ref().map(|j| j.job_id.clone()) else {
                return;
            };
            let Some(player) = inner.player.clone() else {
                return;
            };
            if inner.pumping_epoch == Some(epoch) {
                return;
            }
            inner.pumping_epoch = Some(epoch);
            (epoch, job_id, player)
        };

        let result = (|| -> Result<(), ()> {
            loop {
                let next_index = {
                    let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if !Self::is_current_locked(&inner, epoch, Some(&job_id)) {
                        return Ok(());
                    }
                    let Some(snapshot) = inner.state.job.as_ref() else {
                        return Ok(());
                    };
                    let index = inner.scheduled_segments.len();
                    if inner.state.paused || index >= snapshot.ready_segments || index >= player.segments_played() + 2 {
                        break;
                    }
                    index
                };

                let bytes = match self.read_segment(epoch, &job_id, next_index) {
                    Ok(Some(b)) => b,
                    Ok(None) => return Ok(()),
                    Err(()) => return Err(()),
                };
                if player.play_segment(next_index, &bytes).is_err() {
                    return Err(());
                }
                {
                    let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if !Self::is_current_locked(&inner, epoch, Some(&job_id)) {
                        return Ok(());
                    }
                    inner.scheduled_segments.insert(next_index);
                }
                self.sync_playback();
            }
            Ok(())
        })();

        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.pumping_epoch == Some(epoch) {
                inner.pumping_epoch = None;
            }
        }

        if result.is_err() {
            let still_current = {
                let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                Self::is_current_locked(&inner, epoch, Some(&job_id))
            };
            if still_current {
                self.stop();
                self.inner.lock().unwrap_or_else(|e| e.into_inner()).state.error = Some(playback_unavailable_error());
            }
        }
    }

    fn read_segment(&self, epoch: u64, job_id: &str, segment: usize) -> Result<Option<Vec<u8>>, ()> {
        let mut out = Vec::new();
        let mut offset = 0usize;
        let mut total: Option<usize> = None;

        loop {
            let read = self.api.read_audio(job_id, segment, offset, TTS_LIMITS.audio_read_max_bytes).map_err(|_| ())?;
            {
                let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if !Self::is_current_locked(&inner, epoch, Some(job_id)) {
                    return Ok(None);
                }
            }
            let Some(read) = read else {
                return Err(());
            };
            if read.segment_bytes == 0
                || read.segment_bytes > TTS_LIMITS.segment_audio_max_bytes
                || total.is_some_and(|t| t != read.segment_bytes)
                || read.bytes.is_empty()
                || read.bytes.len() > TTS_LIMITS.audio_read_max_bytes
                || read.next_offset != offset + read.bytes.len()
                || read.next_offset > read.segment_bytes
                || read.complete != (read.next_offset == read.segment_bytes)
            {
                return Err(());
            }
            total = Some(read.segment_bytes);
            out.extend_from_slice(&read.bytes);
            offset = read.next_offset;
            if read.complete {
                break;
            }
        }
        Ok(Some(out))
    }

    fn reset_playback(&self) {
        let player = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.epoch += 1;
            inner.scheduled_segments.clear();
            inner.pumping_epoch = None;
            inner.pending = None;
            inner.player.take()
        };
        if let Some(p) = player {
            p.stop();
        }
    }

    fn begin(self: &Arc<Self>, source: Option<TtsSourceRef>) -> Option<TtsSafeError> {
        if self.inner.lock().unwrap_or_else(|e| e.into_inner()).disposed {
            return None;
        }
        self.reset_playback();
        let epoch = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.pending = Some(PendingStart {
                kind: if source.is_some() { TtsJobKind::ReadAloud } else { TtsJobKind::Preview },
                chat_id: source.as_ref().map(|s| s.chat_id.clone()),
                snapshot: None,
            });
            inner.epoch
        };

        let weak_self = Arc::downgrade(self);
        let player = (self.create_player)(Arc::new(move |_idx| {
            if let Some(ctrl) = weak_self.upgrade() {
                let current = {
                    let inner = ctrl.inner.lock().unwrap_or_else(|e| e.into_inner());
                    Self::is_current_locked(&inner, epoch, None)
                };
                if current {
                    ctrl.sync_playback();
                    ctrl.pump();
                }
            }
        }));

        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.player = Some(Arc::clone(&player));
            inner.state.job = None;
            inner.state.busy = true;
            inner.state.playing = false;
            inner.state.paused = false;
            inner.state.error = None;
        }

        if player.prime().is_err() {
            return self.fail_begin(epoch);
        }
        if !Self::is_current_locked(&self.inner.lock().unwrap_or_else(|e| e.into_inner()), epoch, None) {
            return None;
        }
        if let Some(src) = &source
            && self.inner.lock().unwrap_or_else(|e| e.into_inner()).state.status.is_none()
        {
            self.refresh_status(Some(&src.chat_id));
        }
        if !Self::is_current_locked(&self.inner.lock().unwrap_or_else(|e| e.into_inner()), epoch, None) {
            return None;
        }

        let api_res = match source {
            Some(src) => {
                let settings_revision = self
                    .inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .state
                    .status
                    .as_ref()
                    .map(|s| s.settings_revision.clone())
                    .unwrap_or_default();
                let req = TtsStartRequest { request_id: Uuid::new_v4().to_string(), source: src, settings_revision };
                self.api.start(&req)
            }
            None => self.api.preview(),
        };

        if !Self::is_current_locked(&self.inner.lock().unwrap_or_else(|e| e.into_inner()), epoch, None) {
            return None;
        }

        match api_res {
            Ok(Ok(snapshot)) => {
                let buffered = {
                    let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    inner.pending.take().and_then(|p| p.snapshot)
                };
                let chosen = match buffered {
                    Some(b) if b.job_id == snapshot.job_id => b,
                    _ => snapshot,
                };
                self.accept_snapshot(chosen);
                None
            }
            Ok(Err(safe_err)) => {
                self.reset_playback();
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.state.busy = false;
                inner.state.error = Some(safe_err.clone());
                Some(safe_err)
            }
            Err(_) => self.fail_begin(epoch),
        }
    }

    fn fail_begin(&self, epoch: u64) -> Option<TtsSafeError> {
        if !Self::is_current_locked(&self.inner.lock().unwrap_or_else(|e| e.into_inner()), epoch, None) {
            return None;
        }
        self.stop();
        let err = playback_unavailable_error();
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).state.error = Some(err.clone());
        Some(err)
    }

    pub fn start(self: &Arc<Self>, source: TtsSourceRef) -> Option<TtsSafeError> {
        self.begin(Some(source))
    }

    pub fn preview(self: &Arc<Self>) -> Option<TtsSafeError> {
        self.begin(None)
    }

    pub fn pause(&self) {
        let (epoch, player) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.disposed || inner.state.job.is_none() {
                return;
            }
            let Some(player) = inner.player.clone() else {
                return;
            };
            inner.state.paused = true;
            inner.state.playing = false;
            inner.state.busy = false;
            (inner.epoch, player)
        };
        if player.pause().is_err() {
            let _ = self.fail_begin(epoch);
            return;
        }
        if !Self::is_current_locked(&self.inner.lock().unwrap_or_else(|e| e.into_inner()), epoch, None) {
            return;
        }
        match self.api.pause() {
            Ok(Some(snapshot)) => {
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if Self::is_current_locked(&inner, epoch, Some(&snapshot.job_id)) {
                    inner.state.job = Some(snapshot);
                }
            }
            Ok(None) => {}
            Err(_) => {
                let _ = self.fail_begin(epoch);
            }
        }
    }

    pub fn resume(&self) {
        let (epoch, player) = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.disposed || inner.state.job.is_none() {
                return;
            }
            let Some(player) = inner.player.clone() else {
                return;
            };
            (inner.epoch, player)
        };
        if player.resume().is_err() {
            let _ = self.fail_begin(epoch);
            return;
        }
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !Self::is_current_locked(&inner, epoch, None) {
                return;
            }
            inner.state.paused = false;
        }
        match self.api.resume() {
            Ok(snapshot_opt) => {
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if !Self::is_current_locked(&inner, epoch, None) {
                    return;
                }
                if let Some(snapshot) = snapshot_opt
                    && inner.state.job.as_ref().is_some_and(|j| j.job_id == snapshot.job_id)
                {
                    inner.state.job = Some(snapshot);
                }
            }
            Err(_) => {
                let _ = self.fail_begin(epoch);
                return;
            }
        }
        self.sync_playback();
        self.pump();
    }

    pub fn stop(&self) {
        let owned = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.state.busy
                || inner.pending.is_some()
                || inner
                    .state
                    .job
                    .as_ref()
                    .is_some_and(|j| !matches!(j.phase, TtsJobPhase::Cancelled | TtsJobPhase::Failed))
        };
        self.reset_playback();
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.state.job = None;
            inner.state.playing = false;
            inner.state.paused = false;
            inner.state.busy = false;
            inner.state.error = None;
        }
        if owned {
            drop(self.api.stop());
        }
    }

    pub fn dispose(&self) {
        self.stop();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.disposed = true;
        inner.status_epoch += 1;
    }
}
