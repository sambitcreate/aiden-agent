//! On-device speech model load lifecycle tracking (`main/services/local-speech-model-state.ts`).

/// Lifecycle state emitted for a local speech model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalSpeechModelLifecycle {
    /// Model is loading into memory.
    Loading,
    /// Model is ready to transcribe.
    Ready,
    /// Model was unloaded.
    Unloaded,
    /// Model failed to load.
    Failed(String),
}

/// Event broadcast to UI surfaces ("Loading model…").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalSpeechStateEvent {
    /// Catalog model id.
    pub model_id: String,
    /// Lifecycle state.
    pub state: LocalSpeechModelLifecycle,
}

/// Tracks which on-device model is loaded and emits clean load/ready/unloaded/failed transitions.
pub struct LocalSpeechModelState {
    current: Option<String>,
    events: Vec<LocalSpeechStateEvent>,
}

impl Default for LocalSpeechModelState {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalSpeechModelState {
    /// Create a fresh tracker with no model loaded.
    #[must_use]
    pub const fn new() -> Self {
        Self { current: None, events: Vec::new() }
    }

    /// Currently loaded model id, if any.
    #[must_use]
    pub fn loaded(&self) -> Option<&str> {
        self.current.as_deref()
    }

    /// Recorded lifecycle events.
    #[must_use]
    pub fn events(&self) -> &[LocalSpeechStateEvent] {
        &self.events
    }

    /// Mark the host as holding no model; emits `Unloaded` if one was loaded.
    pub fn mark_unloaded(&mut self) {
        if let Some(previous) = self.current.take() {
            self.events.push(LocalSpeechStateEvent { model_id: previous, state: LocalSpeechModelLifecycle::Unloaded });
        }
    }

    /// Begin tracking a load/use request for `model_id`.
    #[must_use]
    pub fn request(&self, model_id: &str) -> LocalSpeechLoadRequest {
        LocalSpeechLoadRequest { model_id: model_id.to_owned(), pending: false }
    }
}

/// Per-request load announcement token bound to [`LocalSpeechModelState`].
pub struct LocalSpeechLoadRequest {
    model_id: String,
    pending: bool,
}

impl LocalSpeechLoadRequest {
    /// Announce `Loading` if this request is not already pending and the model is not currently loaded.
    pub fn announce_load(&mut self, state: &mut LocalSpeechModelState) {
        if self.pending || state.current.as_deref() == Some(self.model_id.as_str()) {
            return;
        }
        self.pending = true;
        state
            .events
            .push(LocalSpeechStateEvent { model_id: self.model_id.clone(), state: LocalSpeechModelLifecycle::Loading });
    }

    /// Mark the load/request as succeeded.
    pub fn succeed(&mut self, state: &mut LocalSpeechModelState) {
        let previous = state.current.replace(self.model_id.clone());
        if let Some(prev) = previous
            && prev != self.model_id
        {
            state.events.push(LocalSpeechStateEvent { model_id: prev, state: LocalSpeechModelLifecycle::Unloaded });
        }
        if !self.pending {
            return;
        }
        self.pending = false;
        state
            .events
            .push(LocalSpeechStateEvent { model_id: self.model_id.clone(), state: LocalSpeechModelLifecycle::Ready });
    }

    /// Settle a pending load as failed (or unloaded if aborted by user cancel).
    pub fn fail(&mut self, state: &mut LocalSpeechModelState, error: &str, aborted: bool) {
        if !self.pending {
            return;
        }
        self.pending = false;
        state.events.push(LocalSpeechStateEvent {
            model_id: self.model_id.clone(),
            state: if aborted {
                LocalSpeechModelLifecycle::Unloaded
            } else {
                LocalSpeechModelLifecycle::Failed(error.to_owned())
            },
        });
    }
}
