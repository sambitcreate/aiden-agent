//! The cards that wait for the person over the message box: a tool approval, a hand-off, an access
//! request and a plan (`renderer/components/bots/*-card.tsx`).

use aiden_ui::components::bot_cards::ask_actions;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, row};

use super::{BotChatPaneHooks, Cb, button, press, text};
use crate::approvals::BotApprovalPrompt;
use crate::chat_pane::{BotChatPaneAction, BotChatPaneState, url_host};
use crate::look::FaceView;
use crate::look::asks::{
    ApprovalAsk, PlanKeys, access_ask, approval_ask, ask_note, details_toggle, handoff_note, lines, plan_active,
    plan_ask, plan_details, remember_menu,
};
use crate::remote_bot_session::{BotPendingAccessRequest, BotPlanView, RemoteBotHandoff};
use crate::shared_computers::opens_on_computer;

const PLAN_KEYS: PlanKeys =
    PlanKeys { card: "bcp-plan-card", steps: "bcp-plan-steps", items: "bcp-plan-items", error: "bcp-plan-error" };
const ACTIVE_PLAN_KEYS: PlanKeys = PlanKeys { card: "bcp-active-plan", ..PLAN_KEYS };

pub(super) fn approval_card<S: 'static>(
    state: &BotChatPaneState,
    group: &[BotApprovalPrompt],
    hooks: &BotChatPaneHooks<'_, S>,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let props = state.approval_card_slot_props(group);
    if let Some(render) = &hooks.render_approval_card {
        return render(&props, cb, p, t);
    }
    let (busy, wait) = (props.busy, props.wait_ids[0].clone());
    let mut notes: Vec<El> = props.notes.iter().map(|note| ask_note(note.clone(), p, t)).collect();
    if props.offer_auto {
        let switch = button(
            "bcp-approval-auto",
            "Switch to Auto",
            Variant::Transparent,
            Size::Small,
            busy,
            cb.clone(),
            BotChatPaneAction::SwitchToAutoMode,
            p,
            t,
        );
        notes.push(
            row()
                .w_full()
                .flex_wrap()
                .gap(6.0)
                .items_center()
                .justify_center()
                .child(text("Or let a model approve routine actions like this.".to_owned(), t.small, p.text3).wrap())
                .child(switch),
        );
    }
    let error = props.error.as_ref().map(|error| {
        let line = text(error.clone(), t.small, p.status(Tone::Red).ink).min_w(0.0).wrap();
        row().key("bcp-approval-error").role("alert").w_full().justify_center().child(line)
    });
    let answer = |decision: &str| {
        press(
            cb,
            BotChatPaneAction::AnswerApproval { wait_id: wait.clone(), decision: decision.to_owned(), scope: None },
        )
    };
    let deny = Button::<S>::new("bcp-appr-deny", "Deny").disabled(busy).on_press(answer("deny"));
    let allow = Button::<S>::new("bcp-appr-allow", if busy { "Sending…" } else { "Allow once" })
        .disabled(busy)
        .on_press(answer("allow"));
    let menu_open = state.approval_menu_open.as_deref() == Some(wait.as_str());
    let toggle = BotChatPaneAction::ToggleApprovalMenu { wait_id: wait.clone() };
    let more = props.always_option.as_ref().map(|_| {
        Button::<S>::new("bcp-appr-more", "More ways to allow")
            .expanded(menu_open)
            .disabled(busy)
            .on_press(press(cb, toggle.clone()))
    });
    let hints = (props.keyboard_shortcuts && !busy).then_some(("⌘⌫", "⌘↩"));
    let mut actions = ask_actions("bcp-appr-actions", deny, Some(allow), more, hints, p, t);
    if let Some((label, hint)) = props.always_option.as_ref().filter(|_| menu_open) {
        let cb = cb.clone();
        actions = actions.child(remember_menu(
            "bcp-appr-menu",
            "bcp-appr-always",
            "bcp-appr-more",
            label,
            hint,
            p,
            t,
            press(&cb, BotChatPaneAction::ChooseAlways { wait_id: wait.clone() }),
            move |s: &mut S| cb(s, toggle.clone()),
        ));
    }
    let ask = ApprovalAsk {
        key: "bcp-approval-card",
        label: props.card_label,
        headline: props.headline,
        summary: props.prompt.summary,
        requester: props.requester,
        notes,
        error,
        actions,
    };
    approval_ask(ask, p, t)
}

/// What the hand-off card says under its title.
fn handoff_lines(state: &BotChatPaneState, handoff: &RemoteBotHandoff, p: &Pal, t: &Type) -> El {
    let name = &state.bot_name;
    let sign_in = handoff.kind == "sign_in";
    let target = handoff.target.as_deref();
    let on_bot_screen = handoff.kind == "action" && target.is_some();
    let host = handoff.open_url.as_deref().and_then(url_host);
    let shared = (target == Some("computer")).then(|| state.computers.shared(&state.bot_id)).flatten();
    let mut said = Vec::new();
    if let Some(why) = &handoff.why {
        said.push((why.clone(), p.text2));
    }
    let mut quiet = |line: String| said.push((line, p.text3));
    if let Some(host) = host.as_ref().filter(|_| !sign_in && !on_bot_screen) {
        quiet(format!("Opens {host}"));
    }
    if on_bot_screen && target == Some("computer") {
        quiet(opens_on_computer(name, shared.as_ref(), false));
    } else if on_bot_screen && target == Some("browser") {
        let at_host = host.as_ref().map(|h| format!(" at {h}")).unwrap_or_default();
        quiet(format!("Opens in {name}’s own browser{at_host}, not in yours."));
    }
    if !sign_in && handoff.takes_note {
        quiet(format!(
            "{name} reads any note you send. Enter passwords, codes and card numbers on the page, never in the chat."
        ));
    }
    if sign_in {
        quiet(if target == Some("computer") {
            opens_on_computer(name, shared.as_ref(), true)
        } else {
            format!("Opens in {name}’s own browser. {name} never sees your password.")
        });
    }
    if let Some(shared) = &shared {
        quiet(shared.disclosure());
    }
    lines(said, t)
}

pub(super) fn handoff_card<S: 'static>(
    state: &BotChatPaneState,
    handoff: &RemoteBotHandoff,
    with_details: bool,
    face: Option<&FaceView>,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let name = &state.bot_name;
    let taken = state.handoff_taken.contains(&handoff.wait_id);
    let busy = state.handoff_actions_busy();
    let sign_in = handoff.kind == "sign_in";
    let host = handoff.open_url.as_deref().and_then(url_host);
    let title = if sign_in {
        let sign_in_host = handoff
            .origin
            .as_deref()
            .or(handoff.open_url.as_deref())
            .and_then(url_host)
            .or_else(|| handoff.action.strip_prefix("Sign in to ").map(str::to_owned))
            .unwrap_or_else(|| handoff.action.clone());
        format!("Sign in to {sign_in_host} for {name}")
    } else {
        format!("Needs you: {}", handoff.action)
    };
    let screen = handoff.target.as_deref().filter(|_| handoff.kind == "action");
    let opens = screen.is_some() || handoff.open_url.is_some();
    let (take_label, glyph) = if sign_in {
        let label = if handoff.target.as_deref() == Some("computer") {
            format!("Take control of {name}’s computer")
        } else {
            "Take control to sign in".to_owned()
        };
        (label, Some(&aiden_icons::lucide::LOG_IN))
    } else if let Some(screen) = screen {
        let glyph = if screen == "computer" { &aiden_icons::lucide::MONITOR } else { &aiden_icons::lucide::GLOBE };
        (format!("Take control of {name}’s {screen}"), Some(glyph))
    } else if let Some(host) = &host {
        (format!("Take control at {host}"), Some(&aiden_icons::lucide::EXTERNAL_LINK))
    } else {
        ("Take control".to_owned(), None)
    };
    // The panel's copy can show beside the chat's card, so the two keep separate keys.
    let prefix = if with_details { "bcp" } else { "bcp-panel" };
    let wait_id = || handoff.wait_id.clone();
    let act = |what: &str, label: &str, variant: Variant, action: BotChatPaneAction| {
        button(format!("{prefix}-ho-{what}"), label, variant, Size::Small, busy, cb.clone(), action, p, t)
    };
    let mut actions: Vec<El> = Vec::new();
    if taken {
        if opens {
            let again = BotChatPaneAction::OpenHandoff { wait_id: wait_id() };
            let again = act("open-again", "Open again", Variant::Transparent, again);
            actions.push(again.label(format!("Open again: {take_label}")));
        }
        let answer =
            |outcome: &str| BotChatPaneAction::AnswerHandoff { wait_id: wait_id(), outcome: outcome.to_owned() };
        actions.push(act("skip", "Skip", Variant::Transparent, answer("skipped")));
        actions.push(act("done", "I’m done", Variant::Accent, answer("done")));
    } else {
        let mut take = Button::<S>::new(format!("{prefix}-ho-take"), "Take control")
            .variant(Variant::Accent)
            .size(Size::Small)
            .disabled(busy)
            .on_press(press(cb, BotChatPaneAction::TakeHandoff { wait_id: wait_id() }));
        if let Some(glyph) = glyph {
            take = take.icon(glyph);
        }
        // "I'm done" takes this button's place: the keyboard goes to the card, not on to the message box,
        // where a second Return would mark the step done.
        actions.push(take.build(p, t).label(take_label).focus_return(crate::needs_you_card_key(super::SLOT)));
    }
    let body = with_details.then(|| handoff_lines(state, handoff, p, t));
    let label = format!("{name} needs you");
    handoff_note(format!("{prefix}-handoff-card"), label, title, body, face, actions, p, t)
}

pub(super) fn access_card<S: 'static>(
    state: &BotChatPaneState,
    acc: &BotPendingAccessRequest,
    face: Option<&FaceView>,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let busy = state.access_busy.is_some();
    let offers = |choice: &str| acc.choices.iter().any(|offered| offered == choice);
    let answer = |choice: &str| {
        press(cb, BotChatPaneAction::AnswerAccess { wait_id: acc.wait_id.clone(), choice: choice.to_owned() })
    };
    let deny = Button::<S>::new("bcp-access-deny", "Deny").disabled(busy).on_press(answer("not_now"));
    let once = offers("once")
        .then(|| Button::<S>::new("bcp-access-once", "Allow once").disabled(busy).on_press(answer("once")));
    let more = offers("always").then(|| {
        Button::<S>::new("bcp-access-more", "More ways to allow")
            .expanded(state.access_menu_open)
            .disabled(busy)
            .on_press(press(cb, BotChatPaneAction::ToggleAccessMenu))
    });
    let mut actions = ask_actions("bcp-access-actions", deny, once, more, None, p, t);
    if offers("always") && state.access_menu_open {
        let cb = cb.clone();
        let hint = format!(
            "{} can use this folder from now on. Remove it in Settings → Approvals & Automation → Approvals.",
            state.bot_name
        );
        actions = actions.child(remember_menu(
            "bcp-access-menu",
            "bcp-access-always",
            "bcp-access-more",
            "Always for this folder",
            &hint,
            p,
            t,
            answer("always"),
            move |s: &mut S| cb(s, BotChatPaneAction::ToggleAccessMenu),
        ));
    }
    access_ask("bcp-access-card", &open_access_title(&state.bot_name, acc), acc, face, actions, p, t)
}

pub fn open_access_title(bot_name: &str, acc: &BotPendingAccessRequest) -> String {
    let label = if acc.target != "whole_mac" || acc.label == "your whole Mac" || acc.label == "your whole computer" {
        acc.label.clone()
    } else {
        "your whole Mac".to_owned()
    };
    format!("{bot_name} wants to use {label}")
}

pub(crate) fn plan_progress(plan: &BotPlanView) -> (usize, usize) {
    let done = plan.steps.iter().filter(|s| s.status == "done" || s.status == "skipped").count();
    (done, plan.steps.len())
}

pub(super) fn plan_card<S: 'static>(
    state: &BotChatPaneState,
    plan: &BotPlanView,
    active: bool,
    face: Option<&FaceView>,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    if plan.status != "pending" && !active {
        let (done, total) = plan_progress(plan);
        return crate::look::quiet_note("bcp-plan-ended", &format!("Plan ended · {done} of {total} steps"), p, t);
    }
    let expanded = state.plan_details_open.as_deref() == Some(plan.plan_id.as_str());
    let details = expanded.then(|| plan_details("bcp", plan, p, t));
    let toggle = BotChatPaneAction::TogglePlanDetails { plan_id: plan.plan_id.clone() };
    let toggle = details_toggle("bcp", expanded, press(cb, toggle), p, t);
    let error = state.plan_errors.get(&plan.plan_id).map(String::as_str);
    let busy = state.plan_busy.as_deref() == Some(plan.plan_id.as_str());
    let answer = |decision: &str| {
        press(
            cb,
            BotChatPaneAction::AnswerPlan {
                plan_id: plan.plan_id.clone(),
                // Stop ends the plan however far it is.
                revision: (decision != "stop").then_some(plan.revision),
                decision: decision.to_owned(),
            },
        )
    };
    if active {
        let eyebrow = plan.expires_at.map_or("Approved".to_owned(), |at| {
            format!("Approved · ends in {} min", ((at - state.now_ms).max(0) + 59_999) / 60_000)
        });
        let stop = Button::<S>::new("bcp-plan-stop", "Stop plan")
            .variant(Variant::Filled)
            .size(Size::Small)
            .disabled(busy)
            .on_press(answer("stop"))
            .build(p, t);
        let label = format!("{}’s approved plan", state.bot_name);
        return plan_active(&ACTIVE_PLAN_KEYS, label, eyebrow, plan, face, details, error, vec![stop, toggle], p, t);
    }
    let eyebrow = match &plan.from {
        Some(from) => format!("{from} asked {} to do this", state.bot_name),
        None => format!("{} has a plan", state.bot_name),
    };
    let deny = Button::<S>::new("bcp-plan-deny", "Deny").disabled(busy).on_press(answer("not_now"));
    let allow = Button::<S>::new("bcp-plan-approve", "Allow once").disabled(busy).on_press(answer("approve"));
    let actions = ask_actions("bcp-plan-actions", deny, Some(allow), None, None, p, t);
    plan_ask(&PLAN_KEYS, &eyebrow, plan, face, details, Some(toggle), error, actions, p, t)
}
