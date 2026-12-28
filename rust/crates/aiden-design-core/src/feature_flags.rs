//! Studio feature flags (`main/services/studio/feature-flags.ts`).

use std::collections::BTreeMap;

/// Create Images experimental feature flag.
pub const CREATE_IMAGES_FEATURE_FLAG: &str = "AIDEN_EXPERIMENTAL_CREATE_IMAGES";
/// Design mode is on by default; `AIDEN_DESIGN_MODE=0` turns it off.
pub const DESIGN_MODE_KILL_SWITCH: &str = "AIDEN_DESIGN_MODE";
/// Live apps, DESIGN.md and v2 canvas tools are on by default with design mode; `AIDEN_DESIGN_LIVE=0` turns them off.
pub const DESIGN_LIVE_KILL_SWITCH: &str = "AIDEN_DESIGN_LIVE";

/// Environment lookup abstraction so callers can pass a map, slice, or OS environment.
pub trait EnvLookup {
    /// Look up `name` in the environment.
    fn get_var(&self, name: &str) -> Option<&str>;
}

impl EnvLookup for BTreeMap<String, String> {
    fn get_var(&self, name: &str) -> Option<&str> {
        self.get(name).map(String::as_str)
    }
}

impl EnvLookup for std::collections::HashMap<String, String> {
    fn get_var(&self, name: &str) -> Option<&str> {
        self.get(name).map(String::as_str)
    }
}

impl EnvLookup for aiden_core::EnvSnapshot {
    fn get_var(&self, name: &str) -> Option<&str> {
        self.get(name)
    }
}

impl EnvLookup for [(&str, &str)] {
    fn get_var(&self, name: &str) -> Option<&str> {
        self.iter().rev().find(|(k, _)| *k == name).map(|(_, v)| *v)
    }
}

impl<const N: usize> EnvLookup for [(&str, &str); N] {
    fn get_var(&self, name: &str) -> Option<&str> {
        self.as_slice().get_var(name)
    }
}

impl EnvLookup for [(&str, Option<&str>)] {
    fn get_var(&self, name: &str) -> Option<&str> {
        self.iter().rev().find(|(k, _)| *k == name).and_then(|(_, v)| *v)
    }
}

/// Studio capabilities summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioCapabilities {
    /// Whether Create Images is enabled.
    pub create_images: bool,
    /// Whether Design Mode is enabled.
    pub design_mode: bool,
    /// DESIGN.md and live apps in design mode (on with design mode unless `AIDEN_DESIGN_LIVE=0`).
    pub design_live: bool,
}

fn flag_on(env: &(impl EnvLookup + ?Sized), name: &str) -> bool {
    let Some(raw) = env.get_var(name) else {
        return false;
    };
    let value = aiden_shared::js::trim(raw).to_ascii_lowercase();
    value == "1" || value == "true"
}

fn flag_off(env: &(impl EnvLookup + ?Sized), name: &str) -> bool {
    let Some(raw) = env.get_var(name) else {
        return false;
    };
    let value = aiden_shared::js::trim(raw).to_ascii_lowercase();
    matches!(value.as_str(), "0" | "false" | "off" | "no")
}

/// Create Images stays dark until explicitly enabled.
pub fn create_images_enabled(env: &(impl EnvLookup + ?Sized)) -> bool {
    flag_on(env, CREATE_IMAGES_FEATURE_FLAG)
}

/// Design mode (chat beside a design canvas) is on unless the kill switch turns it off.
pub fn design_mode_enabled(env: &(impl EnvLookup + ?Sized)) -> bool {
    !flag_off(env, DESIGN_MODE_KILL_SWITCH)
}

/// Read on every check, so a changed environment takes effect at the next turn.
pub fn design_live_enabled(env: &(impl EnvLookup + ?Sized)) -> bool {
    design_mode_enabled(env) && !flag_off(env, DESIGN_LIVE_KILL_SWITCH)
}

/// The shared studio asset store and `aiden-asset:` protocol exist only while Create Images is on.
pub fn studio_assets_enabled(env: &(impl EnvLookup + ?Sized)) -> bool {
    create_images_enabled(env)
}

/// Compute all studio capabilities from `env`.
pub fn studio_capabilities(env: &(impl EnvLookup + ?Sized)) -> StudioCapabilities {
    StudioCapabilities {
        create_images: create_images_enabled(env),
        design_mode: design_mode_enabled(env),
        design_live: design_live_enabled(env),
    }
}
