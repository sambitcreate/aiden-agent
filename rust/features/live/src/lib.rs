//! Live voice Rune UI feature (v0.5): composer Live button, Live ribbon, screen
//! source picker, live guard, voice approvals, and Aiden Live settings.

#![forbid(unsafe_code)]

pub mod composer_live_button;
pub mod live_guard;
pub mod live_ribbon;
pub mod live_screen_source_picker;
pub mod settings;

pub use composer_live_button::{
    LIVE_PRESS_GUARD_MS, LIVE_SWAP_DELAY_MS, composer_live_button, composer_live_label, press_composer_live,
    should_offer_live,
};
pub use live_guard::{
    LIVE_CONFIRM_ANSWER_ATTRIBUTE, LIVE_GUARD_ATTRIBUTE, LiveGuard, guard_attributes, is_confirm_answer_target,
};
pub use live_ribbon::{LiveRibbonAction, LiveRibbonState, LiveRibbonView, live_ribbon};
pub use live_screen_source_picker::{LiveScreenSource, live_screen_source_picker};
pub use settings::{
    AidenLiveSettings, LiveChatAccessSettings, LiveVoiceApprovalSettings, live_chat_access_settings_view,
    live_voice_approval_settings_view, live_voice_language_list,
};
