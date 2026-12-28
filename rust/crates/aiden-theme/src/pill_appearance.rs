//! Appearance of the dictation pill (`renderer/lib/pill-appearance.ts`).
//!
//! The pill is its own hidden and reused window, so it follows the app's appearance instead of
//! owning one. It paints the appearance it was given at once, then takes the app's current one
//! whenever it is about to show. A slow read never replaces a newer change, and a damaged value is
//! ignored instead of becoming the default look.

use aiden_json::Value;

use crate::apply::{AppliedAppearance, SystemAppearance, apply};
use crate::config::AppearanceConfig;
use crate::normalize::parse_strict;

/// `parsePillAppearanceStorageValue`: a saved appearance, or `None` when it is missing, partial or
/// damaged.
#[must_use]
pub fn parse_saved_appearance(text: Option<&str>) -> Option<AppearanceConfig> {
    parse_strict(&aiden_json::parse(text?).ok()?).ok()
}

/// A read of the app's appearance, as of the pill's state when it began.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppearanceRead(u64);

/// `startPillAppearanceSync`. Every method that can change the look returns whether the pill must
/// repaint.
#[derive(Debug, Clone)]
pub struct PillAppearanceSync {
    active: bool,
    ready: bool,
    revision: u64,
    config: Option<AppearanceConfig>,
    system: SystemAppearance,
    applied: Option<AppliedAppearance>,
}

impl PillAppearanceSync {
    /// Follow the app from `saved`, painted at once when there is one.
    #[must_use]
    pub fn start(saved: Option<AppearanceConfig>, system: SystemAppearance) -> Self {
        let mut sync = Self { active: true, ready: false, revision: 0, config: saved, system, applied: None };
        sync.apply_current();
        sync
    }

    fn apply_current(&mut self) -> bool {
        let Some(config) = self.config.as_ref().filter(|_| self.active) else { return false };
        self.applied = Some(apply(config, self.system));
        true
    }

    fn adopt(&mut self, value: &Value) -> bool {
        let Some(config) = parse_strict(value).ok().filter(|_| self.active) else { return false };
        self.revision += 1;
        self.config = Some(config);
        self.apply_current()
    }

    /// Start reading the app's appearance; hand the answer to [`Self::finish_read`].
    #[must_use]
    pub fn begin_read(&self) -> AppearanceRead {
        AppearanceRead(self.revision)
    }

    /// The read answered, or failed with `None`. Anything that changed since it began wins.
    pub fn finish_read(&mut self, read: AppearanceRead, value: Option<&Value>) -> bool {
        // A failed read still settles: the appearance already painted stays usable.
        self.ready = true;
        match value {
            Some(value) if read.0 == self.revision => self.adopt(value),
            _ => false,
        }
    }

    /// The app's appearance changed (`settings:appearance-changed`).
    pub fn changed(&mut self, value: &Value) -> bool {
        self.adopt(value)
    }

    /// The system's scheme, contrast or motion preference changed.
    pub fn system_changed(&mut self, system: SystemAppearance) -> bool {
        self.system = system;
        self.apply_current()
    }

    /// The first read of the app's appearance settled, so the pill may show.
    #[must_use]
    pub fn ready(&self) -> bool {
        self.ready
    }

    /// What the pill draws with.
    #[must_use]
    pub fn applied(&self) -> Option<&AppliedAppearance> {
        self.applied.as_ref()
    }

    /// The saved `appearance.pointerCursors` (`renderer/pill/pill.css:364`).
    #[must_use]
    pub fn pointer_cursors(&self) -> bool {
        self.config.as_ref().is_some_and(|config| config.pointer_cursors)
    }

    /// Stop following; the last look stays.
    pub fn stop(&mut self) {
        self.active = false;
    }
}
