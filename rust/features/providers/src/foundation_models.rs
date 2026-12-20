//! The Apple Foundation Models card in Settings → Providers → Advanced
//! (`renderer/components/settings/providers-settings.tsx`): whether this Mac can write chat
//! titles, and a manual re-check.

use aiden_theme::generated::{RADII, SETTINGS};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::info_hint_trigger;
use aiden_ui::components::text::{BadgeColor, badge, badge_icon};
use rune::{El, LiveRegion, col, el, row, text};

use crate::Look;
use crate::host::{
    FoundationModelsConnectionStatus, FoundationModelsState, ProvidersHost, ProvidersRequest, ProvidersUi, RequestId,
};

/// Element keys.
pub const CARD_KEY: &str = "providers-foundation-models";
pub const REFRESH_KEY: &str = "providers-foundation-models-refresh";
pub const HINT_KEY: &str = "providers-foundation-models-hint";

/// `foundationModelsBadge`: (label, colour, icon).
pub fn state_badge(state: FoundationModelsState) -> (&'static str, BadgeColor, Option<&'static rune::Icon>) {
    match state {
        FoundationModelsState::Ready => ("Ready", BadgeColor::Green, Some(&aiden_icons::lucide::CHECK)),
        FoundationModelsState::ModelPreparing => {
            ("Preparing", BadgeColor::Blue, Some(&aiden_icons::lucide::LOADER_CIRCLE))
        }
        FoundationModelsState::AppleIntelligenceDisabled => ("Apple Intelligence off", BadgeColor::Gray, None),
        FoundationModelsState::DeviceNotEligible | FoundationModelsState::UnsupportedOs => {
            ("Not supported", BadgeColor::Gray, None)
        }
        FoundationModelsState::HelperUnavailable
        | FoundationModelsState::Unavailable
        | FoundationModelsState::Error => ("Unavailable", BadgeColor::Gray, None),
    }
}

/// `refreshFoundationModels`: one forced check per press, never while one runs.
pub fn refresh<H: ProvidersHost>(s: &mut H) {
    if s.providers_ui().foundation_models_refresh.is_some() {
        return;
    }
    let id = s.request(ProvidersRequest::FoundationModelsStatus { force: true });
    s.providers_ui_mut().foundation_models_refresh = Some(id);
}

/// A check finished. Only a refresh the person started reports its failure; a failed check keeps
/// the last answer.
pub(crate) fn done<H: ProvidersHost>(
    s: &mut H,
    id: RequestId,
    result: Result<Option<FoundationModelsConnectionStatus>, String>,
) {
    let ui = s.providers_ui_mut();
    let refreshed = ui.foundation_models_refresh == Some(id);
    if refreshed {
        ui.foundation_models_refresh = None;
    }
    match result {
        Ok(status) => ui.foundation_models = status,
        Err(error) if refreshed => s.toast_error(&error, None),
        Err(_) => {}
    }
}

/// The card for `status`.
pub(crate) fn card<H: ProvidersHost + 'static>(
    ui: &ProvidersUi,
    status: &FoundationModelsConnectionStatus,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let refreshing = ui.foundation_models_refresh.is_some();
    let hint = info_hint_trigger(HINT_KEY, "Apple Foundation Models in Aiden", ui.foundation_models_hint.is_open(), p)
        .on_press(|s: &mut H| s.providers_ui_mut().foundation_models_hint.click())
        .on_hover_change(|s: &mut H, on, _| {
            let now = s.now_ms() as f64;
            if on {
                s.providers_ui_mut().foundation_models_hint.pointer_enter(false, now)
            } else {
                s.providers_ui_mut().foundation_models_hint.pointer_leave(now)
            }
        })
        .on_focus_change(|s: &mut H, on, _| {
            if on {
                s.providers_ui_mut().foundation_models_hint.focus_trigger()
            } else {
                s.providers_ui_mut().foundation_models_hint.focus_elsewhere()
            }
        })
        .on_key(|s: &mut H, ev, _| s.providers_ui_mut().foundation_models_hint.key(&ev.key));
    let (label, color, glyph) = state_badge(status.state);
    let copy = col()
        .grow(1.0)
        .w(0.0)
        .min_w(0.0)
        .child(
            row()
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .child(text("Apple Foundation Models").font(t.strong).color(p.text))
                .child(hint)
                .child(badge("On-device", BadgeColor::Blue, false, p, t))
                .child(badge_icon(label, glyph, color, false, p, t)),
        )
        .child(
            text(status.detail.clone())
                .key("providers-foundation-models-detail")
                .font(t.small)
                .color(p.text3)
                .mt(4.0)
                .live_region(LiveRegion::Polite)
                .wrap(),
        );
    let refresh_icon = if refreshing { &aiden_icons::lucide::LOADER_CIRCLE } else { &aiden_icons::lucide::REFRESH_CW };
    let refresh_button = Button::new(REFRESH_KEY, "Refresh Apple Foundation Models status")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(refresh_icon)
        .icon_only()
        .disabled(refreshing)
        // Disabled while it checks: drop focus as Chromium does, so it never lands on (and opens)
        // a neighbouring hint.
        .on_press(|s: &mut H, tx| {
            refresh(s);
            tx.blur();
        })
        .build(p, t);
    row()
        .key(CARD_KEY)
        .role("group")
        .label("Apple Foundation Models")
        .busy(refreshing)
        .w_full()
        .items_start()
        .gap(12.0)
        .px(SETTINGS.row_inset)
        .py(12.0)
        .child(
            el().mt(2.0)
                .size(32.0, 32.0)
                .radius(RADII.control)
                .fill(p.control)
                .items_center()
                .justify_center()
                .child(crate::page::provider_mark("apple-foundation-models", "Apple Foundation Models", 16.0, p)),
        )
        .child(copy)
        .child(refresh_button)
        .child(el().pin(None, Some(SETTINGS.row_inset), Some(0.0), Some(SETTINGS.row_inset)).h(1.0).fill(p.separator))
}
