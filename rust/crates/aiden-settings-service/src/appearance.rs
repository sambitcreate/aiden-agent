//! `AppearancePreviewState` and `createAppearanceChangePublisher`
//! (`main/services/appearance-preview-core.ts`).

use aiden_theme::AppearanceConfig;

/// Owns the newest safe appearance preview until that exact value is persisted, so an older
/// save completing after a newer preview never rolls readers back to the older palette.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppearancePreviewState {
    pending: Option<AppearanceConfig>,
}

/// `AppearancePreviewSnapshot`.
#[derive(Clone, Debug, PartialEq)]
pub struct AppearancePreviewSnapshot {
    pub appearance: AppearanceConfig,
    pub pending: bool,
}

fn fingerprint(config: &AppearanceConfig) -> String {
    aiden_json::to_string(&config.to_value())
}

impl AppearancePreviewState {
    /// A new preview becomes authoritative.
    pub fn preview(&mut self, config: AppearanceConfig) -> AppearanceConfig {
        self.pending = Some(config.clone());
        config
    }

    /// The preview while one is pending, else `persisted`.
    #[must_use]
    pub fn effective(&self, persisted: &AppearanceConfig) -> AppearanceConfig {
        self.pending.clone().unwrap_or_else(|| persisted.clone())
    }

    /// The effective appearance and whether it is still a preview.
    #[must_use]
    pub fn snapshot(&self, persisted: &AppearanceConfig) -> AppearancePreviewSnapshot {
        AppearancePreviewSnapshot { appearance: self.effective(persisted), pending: self.pending.is_some() }
    }

    /// A save finished: the preview clears only when it is exactly `config`.
    pub fn persisted(&mut self, config: AppearanceConfig) -> AppearanceConfig {
        if self.pending.as_ref().is_some_and(|pending| fingerprint(pending) == fingerprint(&config)) {
            self.pending = None;
        }
        self.pending.clone().unwrap_or(config)
    }

    /// Whether a preview is pending.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }
}

type Listener = Box<dyn Fn(&AppearanceConfig) + Send + Sync>;

/// Broadcasts previewed and persisted appearance updates to views and to listeners (window
/// chrome sync, the controls broadcast).
pub struct AppearanceChangePublisher {
    state: AppearancePreviewState,
    broadcast: Listener,
    listeners: Vec<(u64, Listener)>,
    next_id: u64,
}

impl std::fmt::Debug for AppearanceChangePublisher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppearanceChangePublisher")
            .field("state", &self.state)
            .field("listeners", &self.listeners.len())
            .finish()
    }
}

impl AppearanceChangePublisher {
    /// `createAppearanceChangePublisher(previewState, broadcastAppearance)`.
    pub fn new(state: AppearancePreviewState, broadcast: impl Fn(&AppearanceConfig) + Send + Sync + 'static) -> Self {
        Self { state, broadcast: Box::new(broadcast), listeners: Vec::new(), next_id: 0 }
    }

    /// Adds a listener; the returned id unsubscribes it.
    pub fn on_change(&mut self, listener: impl Fn(&AppearanceConfig) + Send + Sync + 'static) -> u64 {
        self.next_id += 1;
        self.listeners.push((self.next_id, Box::new(listener)));
        self.next_id
    }

    /// Removes listener `id`.
    pub fn unsubscribe(&mut self, id: u64) {
        self.listeners.retain(|(i, _)| *i != id);
    }

    fn emit(&self, appearance: AppearanceConfig) -> AppearanceConfig {
        (self.broadcast)(&appearance);
        for (_, listener) in &self.listeners {
            listener(&appearance);
        }
        appearance
    }

    /// A preview.
    pub fn preview(&mut self, config: AppearanceConfig) -> AppearanceConfig {
        let effective = self.state.preview(config);
        self.emit(effective)
    }

    /// A persisted value.
    pub fn persisted(&mut self, config: AppearanceConfig) -> AppearanceConfig {
        let effective = self.state.persisted(config);
        self.emit(effective)
    }

    /// The preview state.
    #[must_use]
    pub fn state(&self) -> &AppearancePreviewState {
        &self.state
    }
}
