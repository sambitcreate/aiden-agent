//! Aiden Live preference patches and their ordered saver
//! (`renderer/components/assistant/use-aiden-live-preferences.ts`).
//!
//! The ribbon menu and Settings share one saver: each change shows at once, saves run one after
//! another, and a reply from an older save never overwrites a newer choice. A failed save
//! reports an error and reloads the saved choice when it is still the newest.

use std::collections::VecDeque;

use aiden_live::aiden_live_settings::{
    AidenLivePreferences, AidenLiveRibbonColors, AidenLiveSettingsFields, aiden_live_preferences_from_fields,
};

/// The ribbon/Settings preferences patch (`AidenLivePreferencesPatch`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LivePreferencesPatch {
    /// New voice id.
    pub voice: Option<String>,
    /// New playback speed.
    pub speed: Option<f64>,
    /// New ribbon colour choice.
    pub ribbon_colors: Option<AidenLiveRibbonColors>,
}

impl LivePreferencesPatch {
    /// A voice change.
    pub fn voice(voice: impl Into<String>) -> Self {
        Self { voice: Some(voice.into()), ..Self::default() }
    }
    /// A speed change.
    pub fn speed(speed: f64) -> Self {
        Self { speed: Some(speed), ..Self::default() }
    }
    /// A ribbon colour change.
    pub fn ribbon_colors(colors: AidenLiveRibbonColors) -> Self {
        Self { ribbon_colors: Some(colors), ..Self::default() }
    }
    /// Whether the patch changes nothing.
    pub fn is_empty(&self) -> bool {
        self.voice.is_none() && self.speed.is_none() && self.ribbon_colors.is_none()
    }
    /// Applies this patch to stored fields.
    pub fn apply_to(&self, fields: &mut AidenLiveSettingsFields) {
        if let Some(voice) = &self.voice {
            fields.aiden_live_voice = Some(voice.clone());
        }
        if let Some(speed) = self.speed {
            fields.aiden_live_speed = Some(speed);
        }
        if let Some(colors) = self.ribbon_colors {
            fields.aiden_live_ribbon_colors = Some(colors);
        }
    }
    /// The patch as settings fields.
    pub fn to_fields(&self) -> AidenLiveSettingsFields {
        let mut fields = AidenLiveSettingsFields::default();
        self.apply_to(&mut fields);
        fields
    }
}

/// Resolves the three ribbon preferences from stored fields.
pub fn live_ribbon_preferences(fields: &AidenLiveSettingsFields) -> AidenLivePreferences {
    aiden_live_preferences_from_fields(fields)
}

/// One enqueued save waiting for the persist call.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingPreferenceSave {
    /// Monotonic generation; the newest generation wins replies.
    pub generation: u64,
    /// The patch to persist.
    pub patch: LivePreferencesPatch,
}

/// The ordered preference saver (`createLivePreferenceSaver`).
///
/// The UI calls [`Self::save`] immediately and takes the next queued patch with
/// [`Self::take_next`]; the persist bridge finishes it with [`Self::finish`].
#[derive(Clone, Debug, Default)]
pub struct LivePreferenceSaver {
    shown: AidenLiveSettingsFields,
    saved: AidenLiveSettingsFields,
    latest: u64,
    next_generation: u64,
    in_flight: Option<u64>,
    queue: VecDeque<PendingPreferenceSave>,
    errors: u32,
    reloads: u32,
}

impl LivePreferenceSaver {
    /// Creates a saver over the currently saved settings.
    pub fn new(saved: AidenLiveSettingsFields) -> Self {
        Self { shown: saved.clone(), saved, ..Self::default() }
    }

    /// The settings the UI shows (newest choice applied at once).
    pub fn shown(&self) -> &AidenLiveSettingsFields {
        &self.shown
    }

    /// The settings last persisted (or reloaded).
    pub fn saved(&self) -> &AidenLiveSettingsFields {
        &self.saved
    }

    /// Number of persists that failed.
    pub fn errors(&self) -> u32 {
        self.errors
    }

    /// Number of reloads after a newest persist failed.
    pub fn reloads(&self) -> u32 {
        self.reloads
    }

    /// Whether a persist is in flight.
    pub fn busy(&self) -> bool {
        self.in_flight.is_some()
    }

    /// Queued patches not yet taken.
    pub fn queued(&self) -> usize {
        self.queue.len()
    }

    /// Applies `patch` to the shown settings at once and enqueues its persist.
    pub fn save(&mut self, patch: LivePreferencesPatch) -> u64 {
        self.next_generation += 1;
        let generation = self.next_generation;
        self.latest = generation;
        patch.apply_to(&mut self.shown);
        self.queue.push_back(PendingPreferenceSave { generation, patch });
        generation
    }

    /// Takes the next persist once the previous one has finished; saves run one at a time.
    pub fn take_next(&mut self) -> Option<PendingPreferenceSave> {
        if self.in_flight.is_some() {
            return None;
        }
        let next = self.queue.pop_front()?;
        self.in_flight = Some(next.generation);
        Some(next)
    }

    /// Completes the persist `generation`. A reply is applied only when it is still the newest;
    /// a failure reports an error and reloads the saved choice when it is still the newest.
    pub fn finish(&mut self, generation: u64, result: Result<AidenLiveSettingsFields, String>) {
        if self.in_flight == Some(generation) {
            self.in_flight = None;
        }
        match result {
            Ok(saved) => {
                // An older save still changed the file: a later failure falls back to it.
                self.saved = saved;
                if generation == self.latest {
                    self.shown = self.saved.clone();
                }
            }
            Err(_) => {
                self.errors += 1;
                if generation == self.latest {
                    self.reloads += 1;
                    self.shown = self.saved.clone();
                }
            }
        }
    }
}
