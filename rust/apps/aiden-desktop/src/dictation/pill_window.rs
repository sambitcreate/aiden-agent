//! The dictation pill's window: its state, its Rune spec and what it draws.

use std::sync::Arc;

use aiden_feature_voice::pill::{DictationPillStage, DictationPillState, SavedAudioRetry};

use super::{
    DictationStatePayload, PILL_HEIGHT, PILL_WIDTH, PILL_WINDOW_KEY, PillAppearanceSync, PillBridge, PillCommand,
};

/// The pill window's title. Hyprland's window rules match it.
const PILL_WINDOW_TITLE: &str = "Aiden Dictation";

/// `PILL_FONT_MIN_PX` and `PILL_FONT_MAX_PX`.
const PILL_FONT_PX: (f32, f32) = (12.0, 15.0);

/// The pill's `fallback-consent` line.
const PILL_RECORDED_RETRY: &str = "Retry saved audio? May cost more.";

/// The pill window's state: a mirror of the main app's [`DictationPillState`].
pub struct PillWindow {
    bridge: Arc<PillBridge>,
    /// NOTE S-final3: Retry's hover and keyboard focus, which reveal its "Retry" label.
    retry_hover: bool,
    retry_focus: bool,
}

fn pill_placeholder() -> PillWindow {
    unreachable!("PillWindow is always constructed through its init")
}

/// The Rune spec for the pill: a hidden, non-activating, borderless 280×56 panel.
pub fn pill_window_spec(bridge: Arc<PillBridge>) -> rune::WindowSpec<PillWindow> {
    let mut spec = rune::AppSpec::new(PILL_WINDOW_TITLE, (PILL_WIDTH, PILL_HEIGHT), pill_placeholder, pill_view);
    spec.min_size = Some((0.0, 0.0));
    spec.families = aiden_ui::typo::FONT_SLOTS;
    let mut app = rune::App::new(spec)
        .font_smoothing(aiden_ui::platform::launch_font_smoothing())
        .init(move || PillWindow { bridge, retry_hover: false, retry_focus: false });
    app = app.frame_latency(1).prewarm_effects(rune::PrewarmEffects::NONE).release_gpu_when_closed();
    let opts = rune::WindowOptions::launcher_panel().macos(|native| native.shadow(false));
    rune::WindowSpec::from_app(PILL_WINDOW_KEY, app).options(opts)
}

fn pill_view(w: &PillWindow, cx: &mut rune::Cx<PillWindow>) -> rune::El {
    let (mut state, look, pointer_cursors) = {
        let shared = w.bridge.lock();
        let applied = shared.appearance.as_ref().and_then(PillAppearanceSync::applied);
        let look = applied.map_or_else(
            || aiden_feature_settings::Look::fallback(false),
            |applied| aiden_feature_settings::Look {
                // `useClampedPillFontSize`: the window does not grow with the interface size.
                t: aiden_ui::Type::sized(applied, applied.ui_font_size().clamp(PILL_FONT_PX.0, PILL_FONT_PX.1)),
                ..aiden_feature_settings::Look::applied(applied, applied.reduce_motion)
            },
        );
        let pointer_cursors = shared.appearance.as_ref().is_some_and(PillAppearanceSync::pointer_cursors);
        (shared.state.clone(), look, pointer_cursors)
    };
    crate::view::use_pointer_cursors(cx, pointer_cursors);
    state.retry_revealed = w.retry_hover || w.retry_focus;
    aiden_feature_voice::pill::dictation_pill_view_with_reveal(
        &state,
        |w: &mut PillWindow| w.bridge.send(PillCommand::Retry),
        |w: &mut PillWindow| w.bridge.send(PillCommand::Dismiss),
        |w: &mut PillWindow, reveal| match reveal {
            aiden_feature_voice::pill::RetryReveal::Hover(on) => w.retry_hover = on,
            aiden_feature_voice::pill::RetryReveal::Focus(on) => w.retry_focus = on,
        },
        look.m.reduced,
        &look.p,
        &look.t,
    )
}

fn pill_stage(payload: &DictationStatePayload) -> Option<DictationPillStage> {
    Some(match payload.state.as_str() {
        "recording" => DictationPillStage::Listening { preview: String::new() },
        "stopping" | "finalizing" | "fallback" => DictationPillStage::Transcribing,
        // Retry sends the saved recording, the close button cancels.
        "fallback-consent" => DictationPillStage::Error { message: PILL_RECORDED_RETRY.to_owned(), retryable: true },
        "delivering" => DictationPillStage::Cleaning,
        "pasted" => DictationPillStage::Done { label: "Pasted".to_owned() },
        "copied" => DictationPillStage::Copied { reason: payload.reason, message: payload.message.clone() },
        "error" => DictationPillStage::Error {
            message: payload.message.clone().unwrap_or_else(|| "Dictation failed.".to_owned()),
            retryable: payload.retryable,
        },
        "cancelled" => DictationPillStage::Idle,
        _ => return None,
    })
}

/// The pill says what the coordinator reported.
pub(super) fn show_state(pill: &mut DictationPillState, payload: &DictationStatePayload) {
    if let Some(stage) = pill_stage(payload) {
        pill.saved_to_history = payload.saved_to_history;
        pill.saved_audio = match payload.state.as_str() {
            "fallback-consent" => SavedAudioRetry::Asked,
            "fallback" => SavedAudioRetry::Running,
            _ => SavedAudioRetry::No,
        };
        if payload.state == "recording" {
            pill.hint = payload.message.clone().unwrap_or_default();
            pill.elapsed_seconds = 0;
        }
        pill.stage = stage;
    }
}
