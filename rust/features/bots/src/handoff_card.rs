//! A step the Bot handed back to the person (`renderer/components/bots/handoff-card.tsx`,
//! `renderer/shared/bot-handoffs.ts`): "Needs you: Enter the 2FA code for your bank." with the
//! reason and, first, **Take control** alone (the page or screen that helps, when there is one).
//! Once the person has taken control the card offers **I'm done** and **Skip**. A sign-in asks
//! the person to sign in to one site for the Bot; a Bot on another Mac (`finishOn`) finishes there.

use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Pal;
use aiden_ui::typo::Type;
use rune::{Cx, El, Icon, Tx, col, row, text};

use crate::Look;
use crate::bot_avatar::{BotAvatarProps, BotAvatarSize, PhotoLoading, bot_avatar};
use crate::shared_cards::{NoticeCard, notice_card};
use crate::sprite::{BotAvatar, DEFAULT_BOT_AVATAR};

/// `BOT_HANDOFF_TOOL_NAME`.
pub const BOT_HANDOFF_TOOL_NAME: &str = "hand_off";
/// `BOT_SIGN_IN_TOOL_NAME`.
pub const BOT_SIGN_IN_TOOL_NAME: &str = "sign_in";
/// `BOT_HANDOFF_ACTION_MAX_CHARS`.
pub const BOT_HANDOFF_ACTION_MAX_CHARS: usize = 160;
/// `BOT_HANDOFF_WHY_MAX_CHARS`.
pub const BOT_HANDOFF_WHY_MAX_CHARS: usize = 400;
/// `BOT_HANDOFF_NOTE_MAX_CHARS`.
pub const BOT_HANDOFF_NOTE_MAX_CHARS: usize = 4_000;
/// `BOT_HANDOFF_URL_MAX_CHARS`.
pub const BOT_HANDOFF_URL_MAX_CHARS: usize = 2_048;
/// `TAKE_CONTROL`: every hand-off's first button.
pub const TAKE_CONTROL: &str = "Take control";
/// `IM_DONE`: every hand-off's answer once the person did the step.
pub const IM_DONE: &str = "I’m done";

/// `BotHandoffKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotHandoffKind {
    Action,
    SignIn,
}

impl BotHandoffKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Action => "action",
            Self::SignIn => "sign_in",
        }
    }
}

/// `BotHandoffOutcome`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotHandoffOutcome {
    Done,
    Skipped,
}

impl BotHandoffOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Skipped => "skipped",
        }
    }
}

/// `BotHandoffSource`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotHandoffSource {
    Tool,
    Rule,
}

/// `BotHandoffTarget`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotHandoffTarget {
    Browser,
    Computer,
}

impl BotHandoffTarget {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::Computer => "computer",
        }
    }
}

/// `BotHandoffRule`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotHandoffRule {
    pub id: String,
    pub label: String,
}

/// `{ url }` for a card's Open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffOpenUrl {
    pub url: String,
}

/// `BotPendingHandoff` (the subset the card reads, plus the paired-Mac fields).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotPendingHandoff {
    pub bot_id: Option<String>,
    pub wait_id: Option<String>,
    pub tool_call_id: Option<String>,
    pub kind: BotHandoffKind,
    /// The card's title after "Needs you: "; for a sign-in, "Sign in to <host>".
    pub action: String,
    pub why: Option<String>,
    /// An https page that helps; for a sign-in, always the site's origin.
    pub open: Option<HandoffOpenUrl>,
    /// Sign-in only: the normalized https origin.
    pub origin: Option<String>,
    /// Where the step happens.
    pub target: Option<BotHandoffTarget>,
    pub source: BotHandoffSource,
    /// Set when `source` is "rule".
    pub rule: Option<BotHandoffRule>,
    /// A paired Mac's card that takes no note (Remote contract revision 40).
    pub takes_note: Option<bool>,
    /// A paired Mac's step on the Bot's own screen there (Remote contract revision 43).
    pub on_mac: bool,
}

impl BotPendingHandoff {
    pub fn new(kind: BotHandoffKind, action: impl Into<String>) -> Self {
        Self {
            bot_id: None,
            wait_id: None,
            tool_call_id: None,
            kind,
            action: action.into(),
            why: None,
            open: None,
            origin: None,
            target: None,
            source: BotHandoffSource::Tool,
            rule: None,
            takes_note: None,
            on_mac: false,
        }
    }
}

/// `linkHost`: the page Open goes to, as the card names it ("bank.example").
pub fn handoff_link_host(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if scheme.is_empty() || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    if host.is_empty() {
        return None;
    }
    Some(host.to_ascii_lowercase())
}

fn on_bot_screen(handoff: &BotPendingHandoff) -> bool {
    handoff.kind == BotHandoffKind::Action && (handoff.target.is_some() || handoff.on_mac)
}

fn on_computer(handoff: &BotPendingHandoff) -> bool {
    handoff.kind == BotHandoffKind::SignIn && handoff.target == Some(BotHandoffTarget::Computer)
}

fn screen_control_label(name: Option<&str>, target: BotHandoffTarget) -> String {
    let owner = match name {
        Some(name) if !name.is_empty() => format!("{name}’s"),
        _ => "the Bot’s".to_owned(),
    };
    format!("{TAKE_CONTROL} of {owner} {}", target.as_str())
}

/// The site a sign-in names ("github.com"): its origin, else its page, else its title.
pub fn handoff_sign_in_host(handoff: &BotPendingHandoff) -> String {
    for url in [handoff.origin.as_deref(), handoff.open.as_ref().map(|o| o.url.as_str())] {
        if let Some(host) = url.and_then(handoff_link_host) {
            return host;
        }
    }
    handoff.action.strip_prefix("Sign in to ").unwrap_or(&handoff.action).to_owned()
}

/// What the composer says while a sign-in waits: it is answered on the card, never with a note.
pub fn handoff_sign_in_composer_text(name: &str) -> String {
    format!("Sign in for {name} with {TAKE_CONTROL} above, then choose {IM_DONE}.")
}

/// What the composer says while a password-or-code card waits: it is answered on the card.
pub fn handoff_no_note_composer_text(name: &str) -> String {
    format!(
        "Enter it yourself, then choose {IM_DONE} above. This card takes no note, so a password or code never reaches {name}."
    )
}

/// The card's title: whose turn it is, or what to sign in to and for whom.
pub fn handoff_card_title(name: &str, handoff: &BotPendingHandoff) -> String {
    if handoff.kind == BotHandoffKind::SignIn {
        format!("Sign in to {} for {name}", handoff_sign_in_host(handoff))
    } else {
        format!("Needs you: {}", handoff.action)
    }
}

/// Whether an answer to this card may carry a note (`botHandoffTakesNote`).
pub fn bot_handoff_takes_note(handoff: &BotPendingHandoff) -> bool {
    if handoff.takes_note == Some(false) {
        return false;
    }
    match &handoff.rule {
        Some(rule) => rule.id != "locked.credentials",
        None => true,
    }
}

/// What `HandoffCard` and `HandoffActions` need from their host.
pub trait HandoffHost {
    fn handoff(&self) -> &BotPendingHandoff;
    fn handoff_name(&self) -> &str;
    fn handoff_avatar(&self) -> BotAvatar {
        DEFAULT_BOT_AVATAR
    }
    /// A Bot of this Mac, whose photo the tile may show; `None` on another Mac.
    fn handoff_bot_id(&self) -> Option<&str> {
        None
    }
    /// An answer or Open is on its way: the buttons wait for it.
    fn handoff_busy(&self) -> bool {
        false
    }
    /// The other Mac the Bot lives on, by name: a sign-in is finished there.
    fn handoff_finish_on(&self) -> Option<&str> {
        None
    }
    /// The person took control: the card offers I'm done and Skip.
    fn handoff_taken(&self) -> bool {
        false
    }
    fn set_handoff_taken(&mut self, taken: bool);
    fn on_handoff_take(&mut self) {}
    fn on_handoff_open(&mut self);
    fn on_handoff_finish(&mut self) {}
    fn on_handoff_answer(&mut self, outcome: BotHandoffOutcome);
}

struct HandoffShape {
    sign_in: bool,
    elsewhere: bool,
    answer_after_take: &'static str,
}

fn handoff_shape(h: &impl HandoffHost) -> HandoffShape {
    let handoff = h.handoff();
    let sign_in = handoff.kind == BotHandoffKind::SignIn;
    let elsewhere = h.handoff_finish_on().is_some() && (sign_in || on_bot_screen(handoff));
    let done_first = !(elsewhere && sign_in);
    HandoffShape { sign_in, elsewhere, answer_after_take: if done_first { "handoff-done" } else { "handoff-skip" } }
}

fn mark_taken_here<H: HandoffHost + 'static>(h: &mut H, shape: &HandoffShape, tx: &mut Tx) {
    if !h.handoff_taken() {
        h.set_handoff_taken(true);
        h.on_handoff_take();
        tx.focus(shape.answer_after_take, true);
    } else {
        h.on_handoff_take();
    }
}

/// `HandoffActions`: the two-step buttons of a hand-off card.
pub fn handoff_actions_with<H: HandoffHost + 'static>(h: &H, p: &Pal, t: &Type) -> El {
    let handoff = h.handoff();
    let name = h.handoff_name();
    let busy = h.handoff_busy();
    let finish_on = h.handoff_finish_on();
    let taken = h.handoff_taken();
    let shape = handoff_shape(h);
    let sign_in = shape.sign_in;
    let host = if handoff.kind != BotHandoffKind::SignIn {
        handoff.open.as_ref().and_then(|o| handoff_link_host(&o.url))
    } else {
        None
    };
    let mut out = row().key("handoff-actions").flex_wrap().items_center().gap(8.0);
    if shape.elsewhere {
        let finish_on = finish_on.unwrap_or_default();
        let finish_label = format!("Finish on {finish_on}");
        let make_finish = |variant: Variant, taken_now: bool| -> El {
            Button::<H>::new("handoff-finish", finish_label.clone())
                .variant(variant)
                .size(Size::Small)
                .icon(&lucide::LAPTOP)
                .disabled(busy)
                .on_press(move |s: &mut H, tx: &mut Tx| {
                    let card_shape = handoff_shape(s);
                    let was_taken = s.handoff_taken();
                    if taken_now {
                        if was_taken {
                            s.on_handoff_take();
                        } else {
                            s.set_handoff_taken(true);
                            s.on_handoff_take();
                            tx.focus(card_shape.answer_after_take, true);
                        }
                    } else {
                        mark_taken_here(s, &card_shape, tx);
                    }
                    s.on_handoff_finish();
                })
                .build(p, t)
        };
        if !taken {
            out = out.child(make_finish(Variant::Accent, false));
            return out;
        }
        out = out.child(make_finish(Variant::Transparent, true));
        out = out.child(
            Button::<H>::new("handoff-skip", "Skip")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(busy)
                .on_press(|s: &mut H, _tx: &mut Tx| s.on_handoff_answer(BotHandoffOutcome::Skipped))
                .build(p, t),
        );
        if !sign_in {
            out = out.child(
                Button::<H>::new("handoff-done", IM_DONE)
                    .variant(Variant::Accent)
                    .size(Size::Small)
                    .disabled(busy)
                    .on_press(|s: &mut H, _tx: &mut Tx| s.on_handoff_answer(BotHandoffOutcome::Done))
                    .build(p, t),
            );
        }
        return out;
    }
    // What Take control opens, if anything, and how it is named and drawn.
    let opens = if sign_in {
        handoff.open.is_some()
    } else if on_bot_screen(handoff) {
        handoff.target.is_some()
    } else {
        handoff.open.is_some()
    };
    let take_label = if sign_in {
        if on_computer(handoff) {
            screen_control_label(Some(name), BotHandoffTarget::Computer)
        } else {
            format!("{TAKE_CONTROL} to sign in")
        }
    } else if on_bot_screen(handoff) && handoff.target.is_some() {
        screen_control_label(Some(name), handoff.target.unwrap_or(BotHandoffTarget::Browser))
    } else if let Some(host) = &host {
        format!("{TAKE_CONTROL} at {host}")
    } else {
        TAKE_CONTROL.to_owned()
    };
    let glyph: Option<&'static Icon> = if sign_in {
        if on_computer(handoff) { Some(&lucide::MONITOR) } else { Some(&lucide::LOG_IN) }
    } else if on_bot_screen(handoff) && handoff.target.is_some() {
        Some(match handoff.target {
            Some(BotHandoffTarget::Computer) => &lucide::MONITOR,
            _ => &lucide::GLOBE,
        })
    } else if handoff.open.is_some() {
        Some(&lucide::EXTERNAL_LINK)
    } else {
        None
    };
    if !taken {
        let mut button = Button::<H>::new("handoff-take", TAKE_CONTROL)
            .variant(Variant::Accent)
            .size(Size::Small)
            .disabled(busy)
            .aria_label(take_label.clone())
            .on_press(move |s: &mut H, tx: &mut Tx| {
                let card_shape = handoff_shape(s);
                mark_taken_here(s, &card_shape, tx);
                if opens {
                    s.on_handoff_open();
                }
            });
        if let Some(glyph) = glyph {
            button = button.icon(glyph);
        }
        out = out.child(button.build(p, t));
        return out;
    }
    if opens {
        out = out.child(
            Button::<H>::new("handoff-open-again", "Open again")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(busy)
                .aria_label(format!("Open again: {take_label}"))
                .on_press(|s: &mut H, _tx: &mut Tx| s.on_handoff_open())
                .build(p, t),
        );
    }
    out = out.child(
        Button::<H>::new("handoff-skip", "Skip")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .disabled(busy)
            .on_press(|s: &mut H, _tx: &mut Tx| s.on_handoff_answer(BotHandoffOutcome::Skipped))
            .build(p, t),
    );
    out = out.child(
        Button::<H>::new("handoff-done", IM_DONE)
            .variant(Variant::Accent)
            .size(Size::Small)
            .disabled(busy)
            .on_press(|s: &mut H, _tx: &mut Tx| s.on_handoff_answer(BotHandoffOutcome::Done))
            .build(p, t),
    );
    out
}

/// The `HandoffCard` view: the shared Bot notice card, elevated like an approval, with the Bot's
/// own face in the tile and the two-step actions.
pub fn handoff_card_with<H: HandoffHost + 'static>(h: &H, p: &Pal, t: &Type) -> El {
    let handoff = h.handoff();
    let name = h.handoff_name();
    let sign_in = handoff.kind == BotHandoffKind::SignIn;
    let finish_on = h.handoff_finish_on();
    let elsewhere = sign_in && finish_on.is_some();
    let host = if !sign_in { handoff.open.as_ref().and_then(|o| handoff_link_host(&o.url)) } else { None };
    let mut avatar_props = BotAvatarProps::new(h.handoff_avatar(), name).size(BotAvatarSize::Small);
    if let Some(bot_id) = h.handoff_bot_id() {
        avatar_props = avatar_props.bot_id(bot_id).photo_loading(PhotoLoading::Immediate);
    }
    let tile = bot_avatar(&avatar_props, p);
    let mut body = col().key("handoff-body").gap(2.0);
    if let Some(why) = &handoff.why
        && !why.is_empty()
    {
        body = body.child(text(why.clone()).font(t.small).color(p.text2).wrap());
    }
    if let Some(rule) = &handoff.rule {
        body = body.child(text(format!("From your rule: {}", rule.label)).font(t.small).color(p.text3).wrap());
    }
    if let Some(host) = &host
        && !on_bot_screen(handoff)
    {
        body = body.child(text(format!("Opens {host}")).font(t.small).color(p.text3).wrap());
    }
    if on_bot_screen(handoff)
        && finish_on.is_none()
        && let Some(target) = handoff.target
    {
        let line = if target == BotHandoffTarget::Computer {
            format!("Opens on {name}’s own computer, with you in control. {name} waits until you answer.")
        } else {
            format!(
                "Opens in {name}’s own browser{}, not in yours.",
                host.as_ref().map(|h| format!(" at {h}")).unwrap_or_default()
            )
        };
        body = body.child(text(line).font(t.small).color(p.text3).wrap());
    }
    if on_bot_screen(handoff)
        && let Some(finish_on) = finish_on
    {
        body = body.child(
            text(format!("This step is on {name}’s own screen on {finish_on}.")).font(t.small).color(p.text3).wrap(),
        );
    }
    if !sign_in && bot_handoff_takes_note(handoff) {
        body = body.child(
            text(format!(
                "{name} reads any note you send. Enter passwords, codes and card numbers on the page, never in the chat."
            ))
            .font(t.small)
            .color(p.text3)
            .wrap(),
        );
    }
    if sign_in && !elsewhere {
        let line = if on_computer(handoff) {
            format!(
                "Opens on {name}’s own computer, with you in control. {name} waits until you answer, and never sees your password."
            )
        } else {
            format!("Opens in {name}’s own browser. {name} never sees your password.")
        };
        body = body.child(text(line).font(t.small).color(p.text3).wrap());
    }
    let mut card = NoticeCard::new("handoff-card", format!("{name} needs you"), handoff_card_title(name, handoff))
        .icon_tile(tile)
        .elevated(true);
    card.body = Some(body);
    card.actions = vec![handoff_actions_with::<H>(h, p, t)];
    notice_card(card, p, t)
}

/// The mounted `HandoffCard` view.
pub fn handoff_card<H: HandoffHost + 'static>(h: &H, cx: &mut Cx<H>) -> El {
    let look = Look::fallback(cx.system_dark());
    handoff_card_with(h, &look.p, &look.t)
}

/// The mounted standalone `HandoffActions` view (the Bot panel repeats the buttons).
pub fn handoff_actions<H: HandoffHost + 'static>(h: &H, cx: &mut Cx<H>) -> El {
    let look = Look::fallback(cx.system_dark());
    handoff_actions_with(h, &look.p, &look.t)
}
