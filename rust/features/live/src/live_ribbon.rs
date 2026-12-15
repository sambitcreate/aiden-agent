//! The floating Aiden Live ribbon (`renderer/components/assistant/live-ribbon.tsx`).

use std::sync::Arc;

use aiden_icons::lucide;
use aiden_live::live_activity::{LiveActivity, LiveActivityStore};
use aiden_live::live_session_bus::LiveSessionBus;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::glyph;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, col, row, text};

/// Actions the ribbon emits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveRibbonAction {
    /// Mute or unmute the microphone.
    ToggleMute,
    /// End the session.
    End,
    /// Take control back while Live acts.
    TakeOver,
    /// Confirm a guarded action.
    Confirm,
    /// Cancel a guarded action.
    Cancel,
    /// A press landed on Confirm or Cancel (`data-live-confirm-answer`), heard before the press
    /// acts, so the window's own take-over check can let it through.
    Answering,
    /// Answer an approval.
    Allow,
    /// Deny an approval.
    Deny,
}

/// State the ribbon renders.
#[derive(Clone, Debug, Default)]
pub struct LiveRibbonState {
    /// Session open.
    pub listening: bool,
    /// Microphone muted.
    pub muted: bool,
    /// Chosen voice id.
    pub voice: String,
    /// Playback speed.
    pub speed: f64,
    /// Theme accent ribbon colors.
    pub accent_colors: bool,
    /// Latest user caption line.
    pub user_caption: Option<String>,
    /// Latest Live caption line.
    pub live_caption: Option<String>,
    /// Live is connecting or resuming.
    pub connecting: bool,
    /// Live is stopping or starting: End waits.
    pub busy: bool,
    /// The session's error, shown instead of the captions.
    pub error: Option<String>,
    /// The shared screen's name while one is shared.
    pub screen_source: Option<String>,
}

/// Computed ribbon view from the activity store and session state.
pub struct LiveRibbonView {
    /// Session state.
    pub state: LiveRibbonState,
    /// Activity currently shown.
    pub activity: Option<LiveActivity>,
}

/// Builds the ribbon view.
#[must_use]
pub fn ribbon_view(state: LiveRibbonState, activity: Option<LiveActivity>) -> LiveRibbonView {
    LiveRibbonView { state, activity }
}

/// What a screen reader hears when the pill changes (`statusText`).
fn status_text(view: &LiveRibbonView) -> String {
    if view.state.connecting {
        return "Connecting…".to_owned();
    }
    match &view.activity {
        Some(LiveActivity::Approval { title, .. }) => format!("Needs you: {title}"),
        Some(LiveActivity::Confirm { label, .. }) => format!("Confirm: {label}"),
        Some(LiveActivity::Acting { label, .. }) => label.clone(),
        None if view.state.muted => "Live · mic off".to_owned(),
        None => "Listening".to_owned(),
    }
}

/// The words that answer what the pill asks, only when speech can answer it.
fn spoken_hint(activity: Option<&LiveActivity>) -> Option<&'static str> {
    match activity? {
        LiveActivity::Approval { voice: true, allow: Some(_), .. } => Some("Say “allow” or “deny”"),
        LiveActivity::Approval { voice: true, allow: None, .. } => Some("Say “deny”"),
        LiveActivity::Confirm { .. } => Some("Say “yes, do it”"),
        _ => None,
    }
}

/// The card above the pill: an error, else how to answer, else the latest lines.
fn ribbon_card(view: &LiveRibbonView, p: &Pal, t: &Type) -> Option<El> {
    let card = || col().px(14.0).py(10.0).gap(4.0).fill(p.popover).radius(RADII.popover);
    if let Some(error) = &view.state.error {
        return Some(
            card()
                .key("live-ribbon-error")
                .role("alert")
                .label(error.clone())
                .child(text(error.clone()).font(t.small).color(p.status(Tone::Red).ink)),
        );
    }
    if let Some(hint) = spoken_hint(view.activity.as_ref()) {
        return Some(card().key("live-ribbon-hint").child(text(hint).font(t.small).color(p.text2)));
    }
    let (you, aiden) = (&view.state.user_caption, &view.state.live_caption);
    if you.is_none() && aiden.is_none() {
        return None;
    }
    let mut log = card().key("live-ribbon-captions").role("log").label("Live captions");
    if let Some(line) = you {
        log = log.child(text(format!("You {line}")).font(t.small).color(p.text));
    }
    if let Some(line) = aiden {
        log = log.child(text(format!("Aiden {line}")).font(t.small).color(p.text2));
    }
    Some(log)
}

/// Renders the floating ribbon (guarded so Live's own app-control never presses it).
///
/// While the pill asks for an answer it shows only that answer's buttons: no mute and no End, so
/// neither can be hit by mistake. Allow shows only where the approval's own card offers it.
pub fn live_ribbon<S: 'static>(
    view: &LiveRibbonView,
    on_action: impl Fn(&mut S, LiveRibbonAction) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let action = |key: &str, label: &str, variant: Variant, action: LiveRibbonAction| {
        let on_action = on_action.clone();
        Button::new(key, label).variant(variant).on_press(move |s: &mut S, _tx| on_action(s, action)).build(p, t)
    };
    let answer = |key: &str, label: &str, variant: Variant, answer: LiveRibbonAction| {
        let on_action = on_action.clone();
        action(key, label, variant, answer).on_any_press(move |s: &mut S, _button, at, _tx| {
            if at.x >= 0.0 && at.y >= 0.0 && at.x <= at.w && at.y <= at.h {
                on_action(s, LiveRibbonAction::Answering);
            }
        })
    };
    let words = |title: String, detail: String| {
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(text(title).font(t.semibold).color(p.text).truncate())
            .child(text(detail).font(t.small).color(p.text2).truncate())
    };
    let mut pill = row().key("live-ribbon-pill").w_full().h(64.0).items_center().gap(8.0).px(12.0).fill(p.popover);
    pill = pill.radius(32.0);
    pill = match &view.activity {
        Some(LiveActivity::Acting { label, .. }) => pill
            .child(words(label.clone(), "Live is using Aiden".to_owned()).key("live-ribbon-acting"))
            .child(action("live-ribbon-take-over", "Take over", Variant::Filled, LiveRibbonAction::TakeOver)),
        Some(LiveActivity::Approval { title, chat_title, allow, .. }) => {
            let detail =
                if allow.is_some() { format!("In {chat_title}") } else { format!("Open “{chat_title}” to choose") };
            let pill = pill.child(words(title.clone(), detail).key("live-ribbon-approval")).child(action(
                "live-ribbon-approval-deny",
                "Deny",
                Variant::Filled,
                LiveRibbonAction::Deny,
            ));
            if allow.is_some() {
                pill.child(action("live-ribbon-approval-allow", "Allow", Variant::Accent, LiveRibbonAction::Allow))
            } else {
                pill
            }
        }
        Some(LiveActivity::Confirm { label, .. }) => pill
            .child(words(label.clone(), "Live is waiting for you".to_owned()).key("live-ribbon-confirm"))
            .child(answer("live-ribbon-confirm-no", "Cancel", Variant::Filled, LiveRibbonAction::Cancel))
            .child(answer("live-ribbon-confirm-yes", "Confirm", Variant::Accent, LiveRibbonAction::Confirm)),
        None => {
            let (mute, end) = (on_action.clone(), on_action.clone());
            let muted = view.state.muted;
            pill.child(row().grow(1.0))
                .child(
                    Button::new("live-ribbon-mute", "Mute microphone")
                        .variant(Variant::Transparent)
                        .size(Size::Large)
                        .icon(if muted { &lucide::MIC_OFF } else { &lucide::MIC })
                        .icon_only()
                        .pressed(muted)
                        .on_press(move |s: &mut S, _tx| mute(s, LiveRibbonAction::ToggleMute))
                        .build(p, t),
                )
                .child(
                    Button::new("live-ribbon-end", "End Live")
                        .variant(Variant::Transparent)
                        .size(Size::Large)
                        .icon(&lucide::X)
                        .icon_only()
                        .tint(p.support[0].fill)
                        .disabled(view.state.busy)
                        .on_press(move |s: &mut S, _tx| end(s, LiveRibbonAction::End))
                        .build(p, t),
                )
        }
    };
    let status = status_text(view);
    let mut ribbon = col().key("live-ribbon").role("region").label("Aiden Live").w(380.0).items_center().gap(8.0);
    if let Some(card) = ribbon_card(view, p, t) {
        ribbon = ribbon.child(card);
    }
    if let Some(source) = &view.state.screen_source {
        ribbon = ribbon.child(
            row()
                .key("live-ribbon-screen")
                .items_center()
                .gap(6.0)
                .child(glyph(&lucide::MONITOR, 14.0, p.text2))
                .child(text(format!("Sharing {source}")).font(t.small).color(p.text2)),
        );
    }
    ribbon.child(pill).child(row().key("live-ribbon-status").role("status").label(status).w(1.0).h(1.0))
}

/// Shared room state used by the desktop app: the session bus and activity store.
#[derive(Clone, Default)]
pub struct LiveRoom {
    /// Session bus.
    pub bus: LiveSessionBus,
    /// Ribbon activity.
    pub activity: Arc<std::sync::Mutex<LiveActivityStore>>,
}
