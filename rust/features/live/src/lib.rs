//! Live voice Rune UI feature (v0.5): composer Live button, Live ribbon, screen
//! source picker, live guard, voice approvals, and Aiden Live settings.

#![forbid(unsafe_code)]

pub mod composer_live_button;
pub mod live_dock;
pub mod live_guard;
pub mod live_preferences;
pub mod live_ribbon;
pub mod live_screen_source_picker;
pub mod live_session;
pub mod settings;
pub mod wave_island;

pub use composer_live_button::{
    ComposerSlotPress, ComposerSlotView, LIVE_LAUNCH_IDLE, LIVE_PRESS_GUARD_MS, LIVE_SWAP_DELAY_MS, LiveLaunchCallback,
    LiveLaunchState, LiveLauncher, LiveLauncherState, LiveSlotSwap, SlotAction, composer_live_button,
    composer_live_label, composer_primary_action, composer_slot_view, press_composer_live,
};
pub use live_dock::{
    LiveCornerPill, LiveDock, LiveDockClickAction, LiveDockEffect, LiveDockInput, LiveStartGate, LiveStopArm,
    live_corner_pill, live_dock_click_action, live_dock_trigger_label,
};
pub use live_guard::LiveGuard;
pub use live_preferences::{LivePreferenceSaver, LivePreferencesPatch, PendingPreferenceSave};
pub use live_ribbon::{
    LIVE_RIBBON_END_KEY, LiveCornerComposer, LiveCornerContainer, LiveCornerDock, LiveCornerPanel, LiveOutlineColors,
    LivePreferencesListener, LiveRibbonAction, LiveRibbonMark, LiveRibbonMenuPreferences, LiveRibbonMenuState,
    LiveRibbonMotion, LiveRibbonOffset, LiveRibbonOffsetListener, LiveRibbonPlacementState, LiveRibbonState,
    LiveRibbonStateKind, LiveRibbonView, LiveRibbonWaveInfo, LiveRibbonWaveProps, LiveRibbonWaveState,
    apply_live_ribbon_action, live_corner_clearance, live_outline, live_ribbon, live_ribbon_amplitude,
    live_ribbon_layer, live_ribbon_menu, live_ribbon_menu_items, live_ribbon_offset_key, live_ribbon_state,
    live_ribbon_wave, measure_live_ribbon_footprint, place_live_ribbon, ribbon_view,
};
pub use live_screen_source_picker::{LiveScreenSource, live_screen_source_picker};
pub use settings::{
    AidenLiveSettings, LiveChatAccessSettings, LiveVoiceApprovalSettings, live_chat_access_settings_view,
    live_voice_approval_settings_view, live_voice_language_list,
};
