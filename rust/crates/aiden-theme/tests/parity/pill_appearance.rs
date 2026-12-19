//! port-of: renderer/lib/pill-appearance.test.ts
//!
//! The TS fake environment counts DOM listeners; here the app calls the sync directly, so the
//! same cases check which calls repaint the pill and with what.

use aiden_json::Value;
use aiden_theme::pill_appearance::{PillAppearanceSync, parse_saved_appearance};
use aiden_theme::{
    AppearanceConfig, AppearanceMode, PresetId, Scheme, SystemAppearance, ThemeSelection, preset_variant,
};

const ACCENT: &str = "#A12B6B";

/// `customAppearance(mode)`.
fn custom(mode: AppearanceMode) -> AppearanceConfig {
    let mut config = AppearanceConfig { mode, ..AppearanceConfig::default() };
    config.light = preset_variant(PresetId::Berry, Scheme::Light);
    config.light.preset = ThemeSelection::Custom;
    config.light.accent = ACCENT.to_owned();
    config.dark = preset_variant(PresetId::Slate, Scheme::Dark);
    config
}

fn started(saved: Option<AppearanceConfig>) -> PillAppearanceSync {
    PillAppearanceSync::start(saved, SystemAppearance::default())
}

fn drawn(sync: &PillAppearanceSync) -> &AppearanceConfig {
    &sync.applied().expect("the pill has a look").config
}

/// ts: strict pill cache parsing rejects missing, partial, and malformed values
#[test]
fn strict_parsing_rejects_missing_partial_and_malformed_values() {
    let valid = custom(AppearanceMode::Dark);
    assert_eq!(parse_saved_appearance(Some(&aiden_json::to_string(&valid.to_value()))), Some(valid));
    assert_eq!(parse_saved_appearance(None), None);
    assert_eq!(parse_saved_appearance(Some("{")), None);
    assert_eq!(parse_saved_appearance(Some("{}")), None);
}

/// ts: the same pill reacts to scheme, contrast, motion, and palette changes
#[test]
fn the_same_pill_reacts_to_scheme_contrast_motion_and_palette() {
    let mut sync = started(Some(AppearanceConfig::default()));
    let light = sync.applied().expect("painted at once").clone();
    assert!(!light.dark());

    let mut system = SystemAppearance { dark: true, ..SystemAppearance::default() };
    assert!(sync.system_changed(system));
    let dark = sync.applied().unwrap().clone();
    assert!(dark.dark());
    assert_ne!(dark.tokens, light.tokens);
    system.high_contrast = true;
    assert!(sync.system_changed(system));
    assert!(sync.applied().unwrap().system_high_contrast);
    system.reduced_motion = true;
    assert!(sync.system_changed(system));
    assert!(sync.applied().unwrap().reduce_motion);

    assert!(sync.changed(&custom(AppearanceMode::Light).to_value()));
    assert_eq!(drawn(&sync).light.preset, ThemeSelection::Custom);
    assert_eq!(drawn(&sync).light.accent, ACCENT);
    assert!(!sync.applied().unwrap().dark());

    let before = sync.applied().unwrap().clone();
    assert!(!sync.changed(&Value::from("not an appearance")), "an unrelated value repaints nothing");
    assert_eq!(sync.applied(), Some(&before));
}

/// ts: missing cache hydrates settings without clobbering a newer storage event
#[test]
fn a_slow_read_never_replaces_a_newer_change() {
    let mut sync = started(None);
    assert!(sync.applied().is_none());
    let read = sync.begin_read();
    assert!(sync.changed(&custom(AppearanceMode::Dark).to_value()));
    let stale = AppearanceConfig { mode: AppearanceMode::Light, ..AppearanceConfig::default() };
    assert!(!sync.finish_read(read, Some(&stale.to_value())));
    assert_eq!(drawn(&sync).mode, AppearanceMode::Dark);
}

/// ts: corrupt cache falls back to validated persisted appearance
#[test]
fn a_corrupt_cache_falls_back_to_the_persisted_appearance() {
    let recovered = custom(AppearanceMode::System);
    let mut sync = started(parse_saved_appearance(Some("{\"mode\":")));
    let read = sync.begin_read();
    assert!(sync.finish_read(read, Some(&recovered.to_value())));
    assert_eq!(*drawn(&sync), recovered);
}

/// ts: entrypoint default cache is reconciled with persisted appearance
#[test]
fn a_default_first_paint_is_reconciled_with_the_persisted_appearance() {
    let recovered = custom(AppearanceMode::Dark);
    let mut sync = started(Some(AppearanceConfig::default()));
    assert_eq!(*drawn(&sync), AppearanceConfig::default());
    let read = sync.begin_read();
    assert!(sync.finish_read(read, Some(&recovered.to_value())));
    assert_eq!(*drawn(&sync), recovered);
}

/// ts: appearance broadcasts update a hidden pill before it becomes visible
#[test]
fn a_change_reaches_a_hidden_pill_before_it_shows() {
    let stale = AppearanceConfig::default();
    let mut sync = started(Some(stale.clone()));
    let read = sync.begin_read();
    sync.finish_read(read, Some(&stale.to_value()));
    let newer = custom(AppearanceMode::Dark);
    assert!(sync.changed(&newer.to_value()));
    assert_eq!(*drawn(&sync), newer);
    let shown = sync.begin_read();
    sync.finish_read(shown, Some(&newer.to_value()));
    assert_eq!(*drawn(&sync), newer);
}

/// ts: visibility refreshes authoritative state and cleanup removes every listener
#[test]
fn showing_refreshes_and_a_stopped_pill_follows_nothing() {
    let mut sync = started(Some(AppearanceConfig::default()));
    let next = custom(AppearanceMode::Dark);
    let shown = sync.begin_read();
    assert!(sync.finish_read(shown, Some(&next.to_value())));
    assert_eq!(*drawn(&sync), next);

    let pending = sync.begin_read();
    sync.stop();
    let default = AppearanceConfig::default().to_value();
    assert!(!sync.system_changed(SystemAppearance { dark: true, ..SystemAppearance::default() }));
    assert!(!sync.changed(&default));
    assert!(!sync.finish_read(pending, Some(&default)));
    assert_eq!(*drawn(&sync), next);
}

/// ts: dictation readiness waits for initial authoritative appearance hydration
#[test]
fn the_pill_is_ready_once_the_first_read_settles() {
    let mut sync = started(Some(AppearanceConfig::default()));
    assert!(!sync.ready(), "the first paint alone does not let the pill show");
    let read = sync.begin_read();
    assert!(!sync.ready());
    sync.finish_read(read, None);
    assert!(sync.ready(), "a failed read keeps the first paint and lets the pill show");
    assert_eq!(*drawn(&sync), AppearanceConfig::default());
}
