//! Composer Live button state and rules (`renderer/components/composer-live-button.tsx`,
//! `renderer/lib/live-launcher.ts`).

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::El;

/// How long an empty draft waits before Send turns into Live.
pub const LIVE_SWAP_DELAY_MS: u64 = 400;
/// Presses this soon after the swap are ignored.
pub const LIVE_PRESS_GUARD_MS: u64 = 350;

/// Inputs that decide whether the composer offers Live.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiveLaunchState {
    /// The draft is empty (no text, chips or attachments).
    pub draft_empty: bool,
    /// Live is offered here (platform supports it, gate on).
    pub live_offered: bool,
    /// The chat can start Live.
    pub can_use: bool,
    /// A session is already running.
    pub session_on: bool,
    /// A turn is running (Stop owns the slot).
    pub running: bool,
    /// Dictation is listening or opening the microphone.
    pub dictating: bool,
    /// Setup was completed once.
    pub needs_setup: bool,
    /// Current unix time in milliseconds.
    pub now_ms: u64,
    /// When the slot last changed to `live`.
    pub live_shown_at: u64,
}

impl LiveLaunchState {
    /// Whether Live should replace Send in the primary slot.
    #[must_use]
    pub const fn offers_live(&self) -> bool {
        self.draft_empty && self.live_offered && self.can_use && !self.session_on && !self.running && !self.dictating
    }

    /// The primary action: `stop`, `send`, `live`, or `send` while the swap delay runs.
    #[must_use]
    pub fn primary_action(&self) -> &'static str {
        if self.running {
            return "stop";
        }
        if !self.offers_live() {
            return "send";
        }
        if self.live_shown_at == 0 || self.now_ms.saturating_sub(self.live_shown_at) < LIVE_SWAP_DELAY_MS {
            return "send";
        }
        "live"
    }
}

/// Whether Live is offered for these inputs.
#[must_use]
pub const fn should_offer_live(
    draft_empty: bool,
    live_offered: bool,
    can_use: bool,
    session_on: bool,
    running: bool,
    dictating: bool,
) -> bool {
    draft_empty && live_offered && can_use && !session_on && !running && !dictating
}

/// The Live button's name: first use opens setup rather than starting.
#[must_use]
pub fn composer_live_label(needs_setup: bool) -> String {
    if needs_setup { "Set up Aiden Live".to_owned() } else { "Start Aiden Live".to_owned() }
}

/// A press of the composer's Live button; false when it lands in the swap guard.
#[must_use]
pub fn press_composer_live(live_shown_at: u64, now_ms: u64) -> bool {
    !(live_shown_at > 0 && now_ms.saturating_sub(live_shown_at) < LIVE_PRESS_GUARD_MS)
}

/// Renders the composer Live button in the primary slot.
pub fn composer_live_button<S: 'static>(
    state: &LiveLaunchState,
    on_press: impl Fn(&mut S, &mut rune::Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let label = if state.needs_setup {
        composer_live_label(true)
    } else if state.session_on {
        "Aiden Live is on".to_owned()
    } else {
        composer_live_label(false)
    };
    let accessible = label.clone();
    Button::new("composer-live-button", label)
        .variant(Variant::Filled)
        .size(Size::Small)
        .icon(&aiden_icons::lucide::AUDIO_LINES)
        .icon_only()
        .on_press(on_press)
        .build(p, t)
        .label(accessible.clone())
        .help(accessible)
}
