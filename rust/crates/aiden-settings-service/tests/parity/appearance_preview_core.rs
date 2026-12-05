//! port-of: main/services/appearance-preview-core.test.ts

use std::sync::{Arc, Mutex};

use aiden_settings_service::{AppearanceChangePublisher, AppearancePreviewSnapshot, AppearancePreviewState};
use aiden_theme::{AppearanceConfig, AppearanceMode, PresetId, Scheme, preset_variant};

/// ts: a newer appearance preview survives an older persistence completion
#[test]
fn newer_preview_survives_older_persistence() {
    let mut state = AppearancePreviewState::default();
    let original = AppearanceConfig::default();
    let first = AppearanceConfig { mode: AppearanceMode::Dark, ..original.clone() };
    let newer = AppearanceConfig { dark: preset_variant(PresetId::Moss, Scheme::Dark), ..first.clone() };

    assert_eq!(state.effective(&original), original);
    assert_eq!(state.preview(first.clone()), first);
    assert_eq!(state.effective(&original), first);
    assert_eq!(state.preview(newer.clone()), newer);
    assert_eq!(state.persisted(first), newer);
    assert_eq!(state.persisted(newer.clone()), newer);
    assert_eq!(state.effective(&original), original);
}

/// ts: a failed save keeps the preview authoritative for reopened and reloaded readers
#[test]
fn failed_save_keeps_preview_authoritative() {
    let mut state = AppearancePreviewState::default();
    let persisted = AppearanceConfig::default();
    let preview = AppearanceConfig {
        mode: AppearanceMode::Dark,
        dark: preset_variant(PresetId::Berry, Scheme::Dark),
        ..persisted.clone()
    };
    state.preview(preview.clone());
    assert_eq!(state.effective(&persisted), preview, "Appearance page reopen");
    assert_eq!(state.effective(&persisted), preview, "renderer theme reload");
    assert_eq!(state.snapshot(&persisted), AppearancePreviewSnapshot { appearance: preview.clone(), pending: true });
    state.persisted(preview.clone());
    assert_eq!(state.snapshot(&preview), AppearancePreviewSnapshot { appearance: preview, pending: false });
}

/// ts: appearance change publisher notifies both broadcast and main listeners for preview and persistence
#[test]
fn publisher_notifies_broadcast_and_listeners() {
    let broadcasts = Arc::new(Mutex::new(Vec::new()));
    let main_updates = Arc::new(Mutex::new(Vec::new()));
    let sink = broadcasts.clone();
    let mut publisher = AppearanceChangePublisher::new(AppearancePreviewState::default(), move |a| {
        sink.lock().unwrap().push(a.dark.translucent_sidebar);
    });
    let base = AppearanceConfig::default();
    let mut dark = base.dark.clone();
    dark.translucent_sidebar = false;
    let preview_dark_solid = AppearanceConfig { mode: AppearanceMode::Dark, dark, ..base.clone() };
    let updates = main_updates.clone();
    let id = publisher.on_change(move |a| updates.lock().unwrap().push(a.dark.translucent_sidebar));

    publisher.preview(preview_dark_solid.clone());
    publisher.persisted(base.clone());
    publisher.persisted(preview_dark_solid);
    publisher.unsubscribe(id);
    publisher.persisted(base);

    assert_eq!(*broadcasts.lock().unwrap(), [false, false, false, true]);
    assert_eq!(*main_updates.lock().unwrap(), [false, false, false]);
}
