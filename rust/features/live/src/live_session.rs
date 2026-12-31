//! What a Live session shows outside the ribbon: the mark's state, the setup dialog and the error
//! HUD (`renderer/components/assistant/{assistant-live,aiden-live-mark}.tsx`), and which of the
//! dock's surfaces are on screen (`AssistantDockPresentation`).

use std::cell::Cell;
use std::rc::Rc;

use aiden_icons::lucide;
use aiden_live::assistant_live_controller::{
    AssistantLiveCaption, AssistantLiveMicrophonePermission, AssistantLiveView, LiveCaptionDirection,
};
use aiden_theme::generated::RADII;
use aiden_ui::activity_mark::{self, ActivityMark, MarkProps};
use aiden_ui::components::button::{self, Button, Size, Variant};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer, hover_card,
};
use aiden_ui::components::text::{BadgeColor, badge, badge_icon, callout, callout_box, glyph};
use aiden_ui::pal::{Tone, to_shadow};
use aiden_ui::{Motion, Pal, ShapeExt, Type};
use rune::{El, LiveRegion, ScrollSpec, Span, TextStyle, Tx, col, el, rich, row, text};

use crate::live_ribbon::LiveRibbonMark;

/// `assistantLiveTranscriptFollowsLatest`: whether the captions keep the latest turn in view.
#[must_use]
pub fn assistant_live_transcript_follows_latest(scroll_height: f32, scroll_top: f32, client_height: f32) -> bool {
    scroll_height - scroll_top - client_height <= 24.0
}

/// `assistantLiveMarkState`: errors first, then connection work, then what Live is doing.
#[must_use]
pub fn assistant_live_mark_state(live: &AssistantLiveView) -> LiveRibbonMark {
    if !live.available && !live.setup_complete {
        return LiveRibbonMark::Unavailable;
    }
    if live.error.is_some() || matches!(live.state.as_str(), "failed" | "disconnected") {
        return LiveRibbonMark::Error;
    }
    if live.state == "closing" {
        return LiveRibbonMark::Ready;
    }
    if live.busy || matches!(live.state.as_str(), "connecting" | "resuming") {
        return LiveRibbonMark::Connecting;
    }
    if !live.active {
        return LiveRibbonMark::Ready;
    }
    if live.computer_use_acting {
        return LiveRibbonMark::Acting;
    }
    match live.captions.last() {
        Some(latest) if latest.direction == LiveCaptionDirection::Output && !latest.sealed => LiveRibbonMark::Speaking,
        Some(latest) if latest.direction == LiveCaptionDirection::Input && latest.final_ => LiveRibbonMark::Thinking,
        _ => LiveRibbonMark::Listening,
    }
}

/// `aidenLiveMark`: the Helix mark a state draws, and whether it moves. Ready rests on a still
/// pose so an idle session costs nothing.
#[must_use]
pub fn aiden_live_mark(state: LiveRibbonMark) -> (ActivityMark, bool) {
    match state {
        LiveRibbonMark::Connecting => (ActivityMark::HelixTwist, true),
        LiveRibbonMark::Listening => (ActivityMark::HelixSwell, true),
        LiveRibbonMark::Thinking | LiveRibbonMark::Speaking | LiveRibbonMark::Acting => {
            (ActivityMark::HelixDuplex, true)
        }
        LiveRibbonMark::Error | LiveRibbonMark::Unavailable => (ActivityMark::HelixFlat, false),
        LiveRibbonMark::Ready => (ActivityMark::HelixCalm, false),
    }
}

/// The level a mark is drawn at: 0–1, and 0 for a level that is not a number.
fn bounded_level(level: f64) -> f64 {
    if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 }
}

/// How the mark is drawn: its size, and the clock it moves on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveMarkLook {
    pub size: f32,
    pub reduce_motion: bool,
    /// Seconds.
    pub time: f64,
}

/// `<AidenLiveMark>`.
#[must_use]
pub fn aiden_live_mark_view(state: LiveRibbonMark, level: f64, look: LiveMarkLook, p: &Pal) -> El {
    let (mark, active) = aiden_live_mark(state);
    let opacity = match state {
        LiveRibbonMark::Ready => 0.82,
        LiveRibbonMark::Error | LiveRibbonMark::Unavailable => 0.55,
        _ => 1.0,
    };
    let ink = if state == LiveRibbonMark::Error { p.support[0].fill } else { p.accent };
    let props = MarkProps { mark, size: look.size, active, level: Some(bounded_level(level)) };
    el().size(look.size, look.size).a11y_hidden().child(activity_mark::view(
        props,
        ink.alpha(ink.a * opacity),
        look.reduce_motion,
        look.time,
    ))
}

/// Which of the dock's surfaces are on screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiveDockSurfaces {
    /// The floating ribbon: a session is running.
    pub ribbon: bool,
    /// The details of an error, above the corner pill.
    pub hud: bool,
    /// The corner pill: a session is starting or stopping, or there is an error to see.
    pub pill: bool,
    /// The setup dialog.
    pub setup: bool,
}

/// `AssistantDockPresentation`'s conditions. Live that is off, or that this computer cannot run,
/// shows nothing, even during a session.
#[must_use]
pub fn live_dock_surfaces(live: &AssistantLiveView, enabled: bool, setup_completed: bool) -> LiveDockSurfaces {
    if !live.visible || !enabled {
        return LiveDockSurfaces::default();
    }
    let error = live.error.is_some();
    LiveDockSurfaces {
        ribbon: live.active,
        hud: !live.active && error,
        pill: !live.active && (live.busy || live.state == "closing" || error),
        setup: live.setup_open && !setup_completed,
    }
}

/// What the dock reads out while no ribbon does.
#[must_use]
pub fn live_dock_status(live: &AssistantLiveView) -> &'static str {
    if live.active {
        ""
    } else if live.error.is_some() {
        "Disconnected — see details"
    } else if !live.busy {
        ""
    } else if live.state == "closing" {
        "Stopping…"
    } else {
        "Connecting…"
    }
}

/// [`live_dock_status`] as a polite status, read out and never drawn (`sr-only`).
#[must_use]
pub fn live_dock_status_view(live: &AssistantLiveView) -> El {
    row()
        .key("live-dock-status")
        .role("status")
        .label(live_dock_status(live))
        .live_region(LiveRegion::Polite)
        .absolute(0.0, 0.0)
        .size(1.0, 1.0)
}

/// What the setup dialog asks its window to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveSetupAction {
    /// Not now, or Stop while Live is starting.
    Close,
    Start,
    /// `onOpenSettings`: "providers", "computerUse" or "scheduledTasks".
    OpenSettings(&'static str),
    RequestMicrophone,
    ChooseScreen,
    ReleaseScreen,
    PrepareComputerUse,
    /// The privacy card opened or closed.
    Privacy(bool),
}

/// The setup dialog's key.
pub const LIVE_SETUP_KEY: &str = "live-setup";
const PRIVACY_KEY: &str = "live-setup-privacy";

/// Everything a readiness row draws.
struct Readiness<'a> {
    key: &'a str,
    icon: &'static rune::Icon,
    title: &'a str,
    detail: String,
    ready: bool,
    busy: bool,
    action: &'a str,
    on_action: LiveSetupAction,
    /// Extra controls beside the ready mark.
    trailing: Option<El>,
}

fn readiness_row<S: 'static>(
    r: Readiness<'_>,
    on_action: impl Fn(&mut S, LiveSetupAction, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let words = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(r.title).font(t.strong).color(p.text))
        .child(text(r.detail).font(t.small).color(p.text2).wrap());
    let icon = el()
        .size(32.0, 32.0)
        .items_center()
        .justify_center()
        .radius(10.0)
        .fill(p.background)
        .border(1.0, p.separator)
        .a11y_hidden()
        .child(glyph(r.icon, 16.0, p.text2));
    let mut line = row().key(r.key).min_h(68.0).items_center().gap(12.0).padding(12.0).child(icon).child(words);
    line = if r.ready {
        let green = p.status(Tone::Green);
        line.child(
            el().key(format!("{}-ready", r.key))
                .role("img")
                .label("Ready")
                .size(24.0, 24.0)
                .items_center()
                .justify_center()
                .circle()
                .fill(green.surface)
                .child(glyph(&lucide::CHECK, 14.0, green.ink)),
        )
    } else {
        let action = r.on_action;
        line.child(
            Button::new(format!("{}-action", r.key), if r.busy { "Working…" } else { r.action })
                .size(Size::Small)
                .variant(Variant::Transparent)
                .trailing_icon(&lucide::CHEVRON_RIGHT)
                .disabled(r.busy)
                .on_press(move |s: &mut S, tx| on_action(s, action, tx))
                .build(p, t),
        )
    };
    match r.trailing {
        Some(trailing) => line.child(trailing),
        None => line,
    }
}

/// The window the setup dialog opens in.
#[derive(Clone, Copy, Debug)]
pub struct LiveSetupLook<'a> {
    pub viewport: (f32, f32),
    /// The control that opened setup, for focus return.
    pub opener: &'a str,
    /// The privacy card is open.
    pub privacy_open: bool,
    pub mark: LiveMarkLook,
}

/// `AssistantLiveSetupDialog`: what Live needs and what it may use, before anything is captured.
#[must_use]
pub fn assistant_live_setup_dialog<S: 'static>(
    live: &AssistantLiveView,
    look: LiveSetupLook<'_>,
    on_action: impl Fn(&mut S, LiveSetupAction, &mut Tx) + Clone + 'static,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let press = |action: LiveSetupAction| {
        let on_action = on_action.clone();
        move |s: &mut S, tx: &mut Tx| on_action(s, action, tx)
    };
    let mut state = DialogState::new();
    state.open = true;
    state.busy = live.busy;
    state.allow_cancel_while_busy = true;
    state.opener = Some(look.opener.to_owned());

    let mark = if live.setup_complete { LiveRibbonMark::Ready } else { LiveRibbonMark::Connecting };
    let promise = if live.computer_use_offered || live.screen_share_available {
        "Voice, screen context, and accessibility actions stay visible and stoppable."
    } else {
        "Voice, chats, and actions inside Aiden stay visible and stoppable."
    };
    let hero = row()
        .key("live-setup-hero")
        .items_center()
        .gap(12.0)
        .pt(4.0)
        .pb(12.0)
        .child(aiden_live_mark_view(mark, 0.0, look.mark, p))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .items_center()
                        .gap(8.0)
                        .child(text("Aiden, ready to listen and act").font(t.strong).color(p.text))
                        .child(badge("Beta", BadgeColor::Blue, false, p, t)),
                )
                .child(text(promise).font(t.small).color(p.text2).wrap()),
        );

    let mut rows = vec![
        readiness_row(
            Readiness {
                key: "live-setup-model",
                icon: &lucide::RADIO,
                title: "Google Live model",
                detail: live.availability_detail.clone(),
                ready: live.available,
                busy: false,
                action: "Connect",
                on_action: LiveSetupAction::OpenSettings("providers"),
                trailing: None,
            },
            on_action.clone(),
            p,
            t,
        ),
        readiness_row(
            Readiness {
                key: "live-setup-microphone",
                icon: &lucide::MIC,
                title: "Microphone",
                detail: format!(
                    "{} Choose input and output devices in Settings → Voice & Speech → Aiden Live.",
                    live.microphone_permission_detail
                ),
                ready: live.microphone_permission == AssistantLiveMicrophonePermission::Granted,
                busy: false,
                action: "Allow",
                on_action: LiveSetupAction::RequestMicrophone,
                trailing: None,
            },
            on_action.clone(),
            p,
            t,
        ),
    ];
    if live.screen_share_available {
        let detail = match &live.screen_source_label {
            Some(label) => format!("Ready to share {label} — one frame a second, only while Live runs."),
            None => "Optional. Share one screen or window so Aiden can see what you see.".to_owned(),
        };
        let trailing = live.screen_source_label.as_ref().map(|_| {
            let small = |key: &str, label: &str, disabled: bool, action| {
                Button::new(key, label)
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .disabled(disabled)
                    .on_press(press(action))
                    .build(p, t)
            };
            row()
                .items_center()
                .gap(4.0)
                .child(small(
                    "live-setup-change-screen",
                    "Change",
                    live.screen_busy || live.busy,
                    LiveSetupAction::ChooseScreen,
                ))
                .child(small("live-setup-remove-screen", "Remove", live.busy, LiveSetupAction::ReleaseScreen))
        });
        rows.push(readiness_row(
            Readiness {
                key: "live-setup-screen",
                icon: &lucide::MONITOR,
                title: "Screen share",
                detail,
                ready: live.screen_source_label.is_some(),
                busy: live.screen_busy || live.busy,
                action: "Choose…",
                on_action: LiveSetupAction::ChooseScreen,
                trailing,
            },
            on_action.clone(),
            p,
            t,
        ));
    }
    if let Some(error) = &live.screen_error {
        rows.push(callout(error.clone(), None, Some(Tone::Red), p, t).key("live-setup-screen-error"));
    }
    if live.computer_use_offered {
        let permissions = live.computer_use_permissions.as_ref();
        let allowed = permissions.is_some_and(|it| it.accessibility == Some(true) && it.screen_recording == Some(true));
        rows.push(readiness_row(
            Readiness {
                key: "live-setup-computer-use",
                icon: &lucide::MOUSE_POINTER_2,
                title: "Screen and Accessibility",
                detail: if allowed && live.computer_use_enabled {
                    "Aiden can inspect the screen and propose one action at a time.".to_owned()
                } else {
                    format!("Optional, to let Aiden use other apps. {}", live.computer_use_detail)
                },
                ready: live.computer_use_ready && live.computer_use_enabled,
                busy: live.computer_use_busy,
                action: "Allow",
                on_action: LiveSetupAction::PrepareComputerUse,
                trailing: None,
            },
            on_action.clone(),
            p,
            t,
        ));
    }
    rows.push(readiness_row(
        Readiness {
            key: "live-setup-scheduled",
            icon: &lucide::SETTINGS_2,
            title: "Scheduled tasks",
            detail: "Ask Live to create recurring or one-time tasks in Aiden.".to_owned(),
            ready: true,
            busy: false,
            action: "Review",
            on_action: LiveSetupAction::OpenSettings("scheduledTasks"),
            trailing: None,
        },
        on_action.clone(),
        p,
        t,
    ));
    let mut list = col().key("live-setup-readiness").radius(14.0).fill(p.well);
    for (index, line) in rows.into_iter().enumerate() {
        if index > 0 {
            list = list.child(el().w_full().h(1.0).fill(p.separator));
        }
        list = list.child(line);
    }

    let mut body = col().w_full().child(hero);
    if let Some(error) = &live.error {
        body = body.child(callout(error.clone(), None, Some(Tone::Red), p, t).key("live-setup-error").mb(12.0));
    }
    body = body.child(list);
    if let Some(error) = &live.computer_use_error {
        let red = p.status(Tone::Red);
        let open = Button::new("live-setup-computer-use-error", error.clone())
            .variant(Variant::Transparent)
            .icon(&lucide::CIRCLE_ALERT)
            .trailing_icon(&lucide::CHEVRON_RIGHT)
            .tint(red.ink)
            .on_press(press(LiveSetupAction::OpenSettings("computerUse")))
            .build(p, t);
        body = body.child(row().role("alert").mt(12.0).radius(RADII.card).fill(red.surface).child(open));
    }
    // The pointer is already over the button when it is clicked, so a click never closes the card
    // its hover opened; leaving the button, by pointer or keyboard, does.
    let (hover, focus) = (on_action.clone(), on_action.clone());
    let privacy = Button::new(PRIVACY_KEY, "About Aiden Live privacy")
        .icon(&lucide::INFO)
        .icon_only()
        .size(Size::Small)
        .variant(Variant::Transparent)
        .tint(p.text3)
        .expanded(look.privacy_open)
        .on_press(press(LiveSetupAction::Privacy(true)))
        .build(p, t)
        .on_hover_change(move |s: &mut S, inside, tx| hover(s, LiveSetupAction::Privacy(inside), tx))
        .on_focus_change(move |s: &mut S, on, tx| {
            if !on {
                focus(s, LiveSetupAction::Privacy(false), tx);
            }
        });
    body = body.child(row().w_full().justify_end().mt(8.0).child(privacy));
    if look.privacy_open {
        let kept = "Audio and captions remain in memory for this Live session and are not added to chat history.";
        let words = if live.computer_use_ready && live.computer_use_enabled {
            format!("Starting Live enables screen actions without per-action prompts until you stop. {kept}")
        } else {
            kept.to_owned()
        };
        let card = col()
            .gap(4.0)
            .child(text("Live session privacy").font(t.small_strong).color(p.text))
            .child(text(words).font(t.small).color(p.text2).wrap());
        body = body.child(hover_card("live-setup-privacy-card", PRIVACY_KEY, card, m, p));
    }

    let footer = dialog_footer(
        DialogActions::<S> {
            key: LIVE_SETUP_KEY,
            cancel_label: Some(if live.busy { "Stop" } else { "Not now" }),
            confirm_label: Some(if live.busy { "Starting…" } else { "Start Live" }),
            confirm_hidden: false,
            confirm_disabled: live_setup_start_disabled(live),
            confirm_destructive: false,
            on_cancel: Box::new(press(LiveSetupAction::Close)),
            on_confirm: Box::new(press(LiveSetupAction::Start)),
        },
        &state,
        p,
        t,
    );
    dialog(
        DialogFrame {
            key: LIVE_SETUP_KEY,
            title: "Set up Aiden Live",
            description: Some(
                "Give Aiden only the access it needs. Nothing is captured until you start a Live session.",
            ),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: look.viewport,
        },
        &state,
        body,
        Some(footer),
        press(LiveSetupAction::Close),
        m,
        p,
        t,
    )
}

/// Why Start Live waits: setup is unfinished, a screen is being chosen, or Live is busy.
#[must_use]
pub fn live_setup_start_disabled(live: &AssistantLiveView) -> bool {
    !live.setup_complete || live.busy || live.screen_busy || live.start_blocked_reason.is_some()
}

/// `STATE_LABEL`.
fn state_label(state: &str) -> &'static str {
    match state {
        "connecting" => "Connecting…",
        "open" => "Live",
        "resuming" => "Resuming…",
        "closing" => "Stopping…",
        "closed" => "Stopped",
        "failed" => "Unavailable",
        "disconnected" => "Disconnected",
        _ => "Ready",
    }
}

/// Whether the HUD's captions follow the latest turn: they do until the person scrolls up, and
/// again once they come back near the end.
#[derive(Clone, Debug)]
pub struct LiveTranscriptFollow(Rc<Cell<bool>>);

impl Default for LiveTranscriptFollow {
    fn default() -> Self {
        Self(Rc::new(Cell::new(true)))
    }
}

impl LiveTranscriptFollow {
    /// Whether the latest turn stays in view.
    #[must_use]
    pub fn follows(&self) -> bool {
        self.0.get()
    }
}

/// The captions' key.
pub const LIVE_HUD_TRANSCRIPT_KEY: &str = "live-hud-transcript";

fn transcript(captions: &[AssistantLiveCaption], follow: &LiveTranscriptFollow, p: &Pal, t: &Type) -> El {
    let followed = Rc::clone(&follow.0);
    // `.gemini-live-hud-transcript`: 13 over 20, between the two text sizes.
    let words = TextStyle { size: 13.0, line_height: 20.0, ..t.regular };
    let mut log = col()
        .key(LIVE_HUD_TRANSCRIPT_KEY)
        .role("log")
        .label("Live captions")
        .live_region(LiveRegion::Polite)
        .max_h(168.0)
        .padding(12.0)
        .gap(10.0)
        .scroll(ScrollSpec { stick_bottom: follow.follows() })
        .on_scroll_offset(move |at| {
            let height = at.max[1] + at.viewport[1];
            followed.set(assistant_live_transcript_follows_latest(height, at.offset[1], at.viewport[1]));
        });
    if captions.is_empty() {
        return log.child(text("Start speaking when you’re ready.").font(words).color(p.text2).wrap());
    }
    for turn in captions.iter().skip(captions.len().saturating_sub(4)) {
        let who = if turn.direction == LiveCaptionDirection::Input { "You" } else { "Aiden" };
        log = log.child(
            rich(format!("{who} {}", turn.text), vec![Span::new(0, who.len()).weight(600.0)])
                .key(format!("live-hud-turn-{}", turn.id))
                .font(words)
                .color(p.text)
                .wrap(),
        );
    }
    log
}

/// `AssistantLiveHud`: the conversation's state and captions, with Stop. It shows with an error,
/// which the ribbon is gone for.
#[must_use]
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn assistant_live_hud<S: 'static>(
    live: &AssistantLiveView,
    mark: LiveRibbonMark,
    follow: &LiveTranscriptFollow,
    viewport_w: f32,
    look: LiveMarkLook,
    on_stop: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let mut title = row().w_full().min_w(0.0).flex_wrap().items_center().gap(6.0).child(
        text(state_label(&live.state))
            .key("live-hud-state")
            .role("status")
            .live_region(LiveRegion::Polite)
            .font(t.strong)
            .color(p.text),
    );
    if live.screen_active {
        let source = live.screen_source_label.as_deref().unwrap_or("screen");
        title = title.child(
            badge_icon(format!("Sharing {source}"), Some(&lucide::MONITOR), BadgeColor::Blue, false, p, t)
                .min_w(0.0)
                .shrink(),
        );
    }
    let model = live.model.as_ref().map_or_else(|| "Google Gemini".to_owned(), |m| format!("Google Gemini · {m}"));
    let header = row()
        .w_full()
        .items_center()
        .gap(12.0)
        .padding(12.0)
        .child(aiden_live_mark_view(mark, live.microphone_level, LiveMarkLook { size: 40.0, ..look }, p))
        .child(col().grow(1.0).min_w(0.0).child(title).child(text(model).font(t.small).color(p.text3).truncate()))
        .child(
            Button::new("live-hud-stop", "Stop Live")
                .icon_only()
                .size(Size::Small)
                .variant(Variant::Filled)
                .disabled(live.busy)
                .on_press(on_stop)
                .build(p, t)
                // `<Square className="size-3.5 fill-current" />`.
                .child(
                    el().size(12.0, 12.0).radius(1.5).fill(button::look(p, Variant::Filled, false).ink).a11y_hidden(),
                ),
        );
    let mut hud = col()
        .key("live-hud")
        .role("region")
        .label("Aiden Live conversation")
        .w((viewport_w - 32.0).clamp(0.0, 352.0))
        .radius(16.0)
        .fill(p.window_base);
    // The corners clip inside the surface: Rune clips an element's own shadow with it.
    let mut body = col()
        .w_full()
        .clip_rounded(16.0)
        .child(header)
        .child(el().w_full().h(1.0).fill(p.separator))
        .child(transcript(&live.captions, follow, p, t));
    for shadow in p.elevation.popover {
        hud = hud.box_shadow(to_shadow(shadow));
    }
    if let Some(error) = &live.error {
        let words = text(error.clone()).font(t.small).color(p.status(Tone::Red).ink).min_w(0.0).wrap();
        let failed = callout_box(Some(Tone::Red), p).role("alert").child(words);
        body = body.child(failed.key("live-hud-error").w_full());
    }
    hud.child(body)
}
