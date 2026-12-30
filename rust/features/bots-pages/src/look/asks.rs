//! The cards that wait for the person over the message box, and the quiet ones in the conversation.
//! Each chat gives its own keys, words and buttons; the frame is one for both.

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::bot_cards::{ask_card, ask_icon_tile, ask_well, popup_menu, popup_menu_row};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::notice_card::{NoticeCard, NoticeTone, notice_card};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, ShapeExt, Type};
use rune::{Align, El, Side, Tx, col, el, icon, row};

use super::{FaceView, words};
use crate::remote_bot_session::{BotPendingAccessRequest, BotPlanView};

/// The Bot's face on a card, or a plain Bot tile where the host draws none.
pub(crate) fn face_tile(face: Option<&FaceView>, large: bool, p: &Pal) -> El {
    if let Some(face) = face {
        return face(large).a11y_hidden();
    }
    let side = if large { 44.0 } else { 32.0 };
    el().size(side, side)
        .squircle(if large { 14.0 } else { RADII.control })
        .fill(p.control)
        .items_center()
        .justify_center()
        .a11y_hidden()
        .child(icon(&lucide::BOT, if large { 20.0 } else { 16.0 }).color(p.text2))
}

/// Lines of small text, one under the other, in the ink each carries.
pub(crate) fn lines(of: impl IntoIterator<Item = (String, rune::Color)>, t: &Type) -> El {
    let mut out = col().w_full().min_w(0.0).gap(4.0);
    for (line, ink) in of {
        out = out.child(words(line, t.small, ink).w_full().min_w(0.0).wrap());
    }
    out
}

fn centred(line: impl Into<String>, ink: rune::Color, t: &Type) -> El {
    words(line, t.small, ink).w_full().min_w(0.0).wrap().align(Align::Center)
}

/// The card's own parts of a tool approval (`ChatApprovalCard`'s plain body).
pub(crate) struct ApprovalAsk {
    pub(crate) key: &'static str,
    pub(crate) label: String,
    pub(crate) headline: String,
    pub(crate) summary: String,
    pub(crate) requester: String,
    /// Quiet lines under the request.
    pub(crate) notes: Vec<El>,
    pub(crate) error: Option<El>,
    pub(crate) actions: El,
}

pub(crate) fn approval_ask(ask: ApprovalAsk, p: &Pal, t: &Type) -> El {
    let ApprovalAsk { key, label, headline, summary, requester, notes, error, actions } = ask;
    let mut body = col().w_full().min_w(0.0).child(
        ask_well(p)
            .key(format!("{key}-summary"))
            .mt(12.0)
            .max_h(128.0)
            .scroll(rune::ScrollSpec::default())
            .child(words(summary, t.code, p.text).w_full().min_w(0.0).wrap()),
    );
    body = body.child(centred(format!("{requester} is paused until you choose."), p.text2, t).mt(10.0));
    for note in notes {
        body = body.child(note.mt(4.0));
    }
    body = body.children(error.map(|error| error.mt(6.0)));
    let title = words(headline, t.strong, p.text).min_w(0.0).wrap().align(Align::Center);
    ask_card(key, &label, ask_icon_tile(&lucide::SHIELD_QUESTION_MARK, p), None, title, Some(body), None, actions, p, t)
        .role("region")
}

/// A quiet centred line under a request.
pub(crate) fn ask_note(line: String, p: &Pal, t: &Type) -> El {
    centred(line, p.text3, t)
}

/// `AccessRequestCard`: a folder or the whole computer, why, and how often it was allowed.
pub(crate) fn access_ask(
    key: &str,
    label: &str,
    request: &BotPendingAccessRequest,
    face: Option<&FaceView>,
    actions: El,
    p: &Pal,
    t: &Type,
) -> El {
    let folder = request.target == "folder";
    let glyph = if folder { &lucide::FOLDER_OPEN } else { &lucide::LAPTOP };
    let title = row()
        .min_w(0.0)
        .max_w(448.0)
        .items_center()
        .justify_center()
        .gap(6.0)
        .child(icon(glyph, 16.0).color(p.text3).a11y_hidden())
        .child(words(label, t.strong, p.text).min_w(0.0).wrap());
    let mut body = col().w_full().min_w(0.0).mt(10.0).gap(2.0);
    if let Some(place) = request.place.clone().filter(|_| folder) {
        body = body.child(centred(place, p.text3, t));
    }
    body = body.child(centred(request.why.clone(), p.text2, t));
    if let Some(count) = request.approval_count.filter(|_| folder) {
        let line = format!("You’ve allowed this folder {count} times in the last 2 weeks.");
        body = body.child(centred(line, p.text3, t).mt(4.0));
    }
    ask_card(key, label, face_tile(face, true, p), None, title, Some(body), None, actions, p, t)
}

/// The menu behind the chevron: one broader way to allow, and what it covers.
#[allow(clippy::too_many_arguments, reason = "one menu with one row")]
pub(crate) fn remember_menu<S: 'static>(
    menu_key: &str,
    row_key: &str,
    trigger_key: &str,
    label: &str,
    hint: &str,
    p: &Pal,
    t: &Type,
    choose: impl Fn(&mut S, &mut Tx) + 'static,
    close: impl Fn(&mut S) + 'static,
) -> El {
    let list = col().key(menu_key.to_owned()).role("menu").label("More ways to allow").w(320.0).child(popup_menu_row(
        row_key,
        label,
        Some(hint),
        false,
        p,
        t,
        choose,
    ));
    aiden_ui::live_guard::live_guard_you(popup_menu(list, trigger_key, Side::Top, Align::End, p, close))
}

/// The keys of one plan card's parts.
pub(crate) struct PlanKeys {
    pub(crate) card: &'static str,
    pub(crate) steps: &'static str,
    pub(crate) items: &'static str,
    pub(crate) error: &'static str,
}

/// Every detail of what the plan covers, once the person opens it.
pub(crate) fn plan_details(prefix: &str, plan: &BotPlanView, p: &Pal, t: &Type) -> El {
    let mut list = col().key(format!("{prefix}-plan-details-list")).role("list").w_full().min_w(0.0).gap(2.0);
    for (item_id, item) in &plan.items {
        for (idx, detail) in item.details.iter().enumerate() {
            let line = words(detail, t.small, p.text3).w_full().min_w(0.0).wrap();
            let key = format!("{prefix}-plan-detail-{item_id}-{idx}");
            list = list.child(el().key(key).role("listitem").w_full().min_w(0.0).child(line));
        }
    }
    col().key(format!("{prefix}-plan-details")).role("region").label("Plan details").w_full().min_w(0.0).child(list)
}

/// Opens and closes [`plan_details`].
pub(crate) fn details_toggle<S: 'static>(
    prefix: &str,
    expanded: bool,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let label = if expanded { "Hide details" } else { "Show details" };
    Button::<S>::new(format!("{prefix}-plan-details-toggle"), label)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .expanded(expanded)
        .on_press(on_press)
        .build(p, t)
}

/// What stands under a plan's title: why, its steps, what it covers and its details.
fn plan_review(keys: &PlanKeys, plan: &BotPlanView, active: bool, details: Option<El>, p: &Pal, t: &Type) -> El {
    let small = |line: String, ink| words(line, t.small, ink).min_w(0.0).grow(1.0).wrap();
    let ink = if active { p.text2 } else { p.text };
    let mut steps = col().key(keys.steps).role("list").label("Plan steps").w_full().min_w(0.0).mt(8.0).gap(4.0);
    for (index, step) in plan.steps.iter().enumerate() {
        let line = row().role("listitem").w_full().min_w(0.0).items_start().gap(8.0);
        steps = steps.child(if active {
            line.child(step_marker(&step.status, p)).child(small(step.text.clone(), ink))
        } else {
            let place = words(format!("{}.", index + 1), t.small, ink).min_w(14.0).nowrap().a11y_hidden();
            line.pl(6.0).gap(4.0).child(place).child(small(step.text.clone(), ink))
        });
    }
    let mut coverage = col().key(keys.items).role("list").label("Plan coverage").w_full().min_w(0.0).mt(8.0).gap(4.0);
    for (_, item) in &plan.items {
        let line = match (item.used, item.max) {
            (Some(used), Some(max)) if active => format!("{} · {used} of {max} used", item.line),
            _ => item.line.clone(),
        };
        coverage = coverage.child(row().role("listitem").w_full().min_w(0.0).child(small(line, ink)));
    }
    let review = if active { col().w_full().min_w(0.0) } else { ask_well(p).mt(12.0) };
    review
        .child(words(plan.why.clone(), t.small, ink).w_full().min_w(0.0).wrap())
        .child(steps)
        .child(coverage)
        .children(details.map(|details| details.mt(8.0)))
}

/// A step's state: done, skipped, or still to come.
fn step_marker(status: &str, p: &Pal) -> El {
    let (glyph, ink, fill, label) = match status {
        "done" => (&lucide::CHECK, p.status(Tone::Green).ink, p.status(Tone::Green).surface, "Done"),
        "skipped" => (&lucide::MINUS, p.text3, aiden_ui::pal::CLEAR, "Skipped"),
        _ => (&lucide::CIRCLE, p.text3, aiden_ui::pal::CLEAR, "Pending"),
    };
    el().role("img")
        .label(label)
        .size(18.0, 18.0)
        .circle()
        .fill(fill)
        .items_center()
        .justify_center()
        .child(icon(glyph, 14.0).color(ink).a11y_hidden())
}

fn plan_error(keys: &PlanKeys, error: Option<&str>, p: &Pal, t: &Type) -> Option<El> {
    let line = words(error?, t.small, p.status(Tone::Red).ink).min_w(0.0).wrap();
    Some(row().key(keys.error).role("alert").w_full().mt(6.0).child(line))
}

/// `PlanCard` while it waits for an answer.
#[allow(clippy::too_many_arguments, reason = "the parts of one card")]
pub(crate) fn plan_ask(
    keys: &PlanKeys,
    eyebrow: &str,
    plan: &BotPlanView,
    face: Option<&FaceView>,
    details: Option<El>,
    toggle: Option<El>,
    error: Option<&str>,
    actions: El,
    p: &Pal,
    t: &Type,
) -> El {
    let title = words("Approve this plan?", t.strong, p.text).min_w(0.0).wrap().align(Align::Center);
    let named = words(plan.title.clone(), t.small_strong, p.text).w_full().min_w(0.0).wrap().align(Align::Center);
    let body = col()
        .w_full()
        .min_w(0.0)
        .child(named.mt(4.0))
        .child(plan_review(keys, plan, false, details, p, t))
        .children(toggle.map(|toggle| row().w_full().justify_center().mt(8.0).child(toggle)))
        .children(plan_error(keys, error, p, t).map(|line| line.justify_center()));
    let tile = face_tile(face, true, p);
    ask_card(keys.card, eyebrow, tile, Some(eyebrow.to_owned()), title, Some(body), None, actions, p, t)
}

/// `PlanCard` once the person approved it: a checklist in the conversation.
#[allow(clippy::too_many_arguments, reason = "the parts of one card")]
pub(crate) fn plan_active(
    keys: &PlanKeys,
    label: String,
    eyebrow: String,
    plan: &BotPlanView,
    face: Option<&FaceView>,
    details: Option<El>,
    error: Option<&str>,
    actions: Vec<El>,
    p: &Pal,
    t: &Type,
) -> El {
    // The eyebrow stands over the title, which the notice card has no place for.
    let head = col()
        .min_w(0.0)
        .child(words(eyebrow, t.small, p.text3).min_w(0.0).wrap())
        .child(words(plan.title.clone(), t.strong, p.text).min_w(0.0).wrap().mt(2.0))
        .child(plan_review(keys, plan, true, details, p, t).mt(2.0))
        .children(plan_error(keys, error, p, t));
    let mut card = col()
        .key(keys.card)
        .role("group")
        .label(label)
        .w_full()
        .min_w(0.0)
        .radius(RADII.card)
        .fill(p.popover)
        .padding(12.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_start()
                .gap(10.0)
                .child(face_tile(face, false, p))
                .child(head.grow(1.0).pt(2.0)),
        )
        .child(row().w_full().flex_wrap().items_center().justify_end().gap(8.0).mt(10.0).children(actions));
    for shadow in p.elevation.popover {
        card = card.box_shadow(aiden_ui::pal::to_shadow(shadow));
    }
    aiden_ui::live_guard::live_guard_you(card)
}

/// `BotNoticeCard` in the conversation: an icon tile, a title, quiet lines and its answers.
#[allow(clippy::too_many_arguments, reason = "the parts of one card")]
pub(crate) fn note_card(
    key: impl Into<String>,
    label: impl Into<String>,
    icon: (&'static rune::Icon, NoticeTone),
    title: impl Into<String>,
    body: Option<El>,
    actions: Vec<El>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut card = NoticeCard::new(key, label, title).icon(icon.0, icon.1).actions(actions);
    card.body = body;
    notice_card(card, p, t).w_full()
}

/// The hand-off card: whose turn it is, beside the Bot's face.
#[allow(clippy::too_many_arguments, reason = "the parts of one card")]
pub(crate) fn handoff_note(
    key: String,
    label: String,
    title: String,
    body: Option<El>,
    face: Option<&FaceView>,
    actions: Vec<El>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut card =
        NoticeCard::new(key, label, title).icon_tile(face_tile(face, false, p)).actions(actions).elevated(true);
    card.body = body;
    notice_card(card, p, t).w_full()
}

/// The Needs-you line over the card on show: how many wait, and the way between them.
pub(crate) fn needs_you_header<S: 'static>(
    key: &str,
    index: usize,
    count: usize,
    previous: Button<S>,
    next: Button<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let step = |button: Button<S>, glyph| {
        button
            .icon(glyph)
            .icon_only()
            .size(aiden_ui::components::button::Size::Small)
            .variant(aiden_ui::components::button::Variant::Transparent)
            .build(p, t)
    };
    row()
        .key(key.to_owned())
        .role("navigation")
        .label("Needs you")
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .px(8.0)
        .child(
            row()
                .items_center()
                .gap(4.0)
                .child(words("Needs you", rune::TextStyle { weight: 600.0, ..t.small }, p.text))
                .child(words(format!("· {} of {count}", index + 1), t.small, p.text2)),
        )
        .child(row().gap(4.0).child(step(previous, &lucide::CHEVRON_LEFT)).child(step(next, &lucide::CHEVRON_RIGHT)))
}
