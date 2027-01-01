//! What a paired Bot waits for, one card at a time over the message box. The cards look like a
//! local Bot's; the answers go to the Bot's own computer.

use aiden_icons::lucide;
use aiden_ui::components::bot_cards::ask_actions;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, row};

use super::view::{Cb, act, press};
use super::{RemoteBotChatAction, RemoteBotChatHooks, RemoteBotChatViewState, RemoteBotOperation};
use crate::approvals::BotApprovalPrompt;
use crate::chat_pane::{approval_card_label, approval_headline, url_host};
use crate::chat_pane_view::{open_access_title, plan_progress};
use crate::look::asks::{
    ApprovalAsk, PlanKeys, access_ask, approval_ask, ask_note, details_toggle, handoff_note, lines, needs_you_header,
    plan_active, plan_ask, plan_details, remember_menu,
};
use crate::look::{FaceView, quiet_note, words};
use crate::remote_bot_session::{BotPendingAccessRequest, BotPlanView, RemoteBotApproval, RemoteBotHandoff};

/// Where the card on show stands.
pub(super) const SLOT: &str = "rb-needs-you-slot";

const PLAN_KEYS: PlanKeys =
    PlanKeys { card: "rb-plan-card", steps: "rb-plan-steps", items: "rb-plan-items", error: "rb-plan-error" };
const ACTIVE_PLAN_KEYS: PlanKeys = PlanKeys { card: "rb-active-plan", ..PLAN_KEYS };

/// The card on show, with the line that says how many wait.
pub(super) fn needs_you<S: 'static>(
    state: &RemoteBotChatViewState,
    hooks: &RemoteBotChatHooks<'_>,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> Vec<El> {
    let mut out = Vec::new();
    if let Some((index, count)) = state.slot_position() {
        let step = |key: &str, label: &str, action: RemoteBotChatAction| {
            Button::<S>::new(key, label).on_press(press(cb, action))
        };
        let previous = step("rb-slot-prev", "Previous", RemoteBotChatAction::NeedsYouPrevious);
        let next = step("rb-slot-next", "Next", RemoteBotChatAction::NeedsYouNext);
        out.push(needs_you_header("rb-needs-you-header", index, count, previous, next, p, t));
    }
    let face = hooks.face.as_ref();
    let current = state.current_slot_key();
    let card = current.as_deref().and_then(|key| {
        let (kind, id) = key.split_once(':')?;
        match kind {
            "handoff" => state.handoff().filter(|h| h.wait_id == id).map(|h| handoff_card(state, h, face, cb, p, t)),
            "approval" => state.approval().filter(|a| a.wait_id == id).map(|a| approval_card(state, a, cb, p, t)),
            "access" => {
                state.access_request().filter(|a| a.wait_id == id).map(|a| access_card(state, a, face, cb, p, t))
            }
            "plan" => state.pending_plan().map(|plan| plan_card(state, plan, face, cb, p, t)),
            _ => None,
        }
    });
    let card =
        card.zip(current).map(|(card, current)| crate::needs_you_card(SLOT, &current, state.needs_you_busy(), card));
    let slot = card.or_else(|| {
        let (status, _) = state.approval_status.as_ref()?;
        let line = words(status.clone(), t.small, p.text2).min_w(0.0).wrap();
        Some(row().key("rb-approval-status").role("status").w_full().justify_center().child(line))
    });
    out.extend(crate::needs_you_banner_stack("remote-bot-composer-banner-stack", slot, p, t));
    out
}

fn handoff_card<S: 'static>(
    state: &RemoteBotChatViewState,
    handoff: &RemoteBotHandoff,
    face: Option<&FaceView>,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let name = &state.bot_name;
    let taken = state.handoff_taken.contains(&handoff.wait_id);
    let busy = state.is_busy(RemoteBotOperation::Handoff);
    let sign_in = handoff.kind == "sign_in";
    // What only the Bot's own Mac can show: its sign-in, or a step on its own screen.
    let elsewhere = sign_in || handoff.on_bot_screen();
    let page = handoff.open_url.as_deref().and_then(url_host);
    let title = if sign_in {
        let site = handoff.origin.as_deref().and_then(url_host).or_else(|| page.clone());
        let named = handoff.action.strip_prefix("Sign in to ").unwrap_or(&handoff.action);
        format!("Sign in to {} for {name}", site.unwrap_or_else(|| named.to_owned()))
    } else {
        format!("Needs you: {}", handoff.action)
    };
    let act = |key: &str, label: &str, variant: Variant, action: RemoteBotChatAction| {
        act(key, label, variant, busy, cb, action, p, t)
    };
    let answer = |outcome: &str| RemoteBotChatAction::AnswerHandoff {
        wait_id: handoff.wait_id.clone(),
        outcome: outcome.to_owned(),
    };
    let mut actions: Vec<El> = Vec::new();
    if elsewhere {
        let variant = if taken { Variant::Transparent } else { Variant::Accent };
        let label = format!("Finish on {}", state.host_name);
        actions.push(act("rb-handoff-finish", &label, variant, RemoteBotChatAction::FinishHandoffOnHost));
    } else {
        let take_label = page.as_ref().map_or("Take control".to_owned(), |host| format!("Take control at {host}"));
        if !taken {
            let mut take = Button::<S>::new("rb-handoff-take", "Take control")
                .aria_label(take_label)
                .variant(Variant::Accent)
                .size(Size::Small)
                .disabled(busy)
                .on_press(press(cb, RemoteBotChatAction::TakeHandoff));
            if page.is_some() {
                take = take.icon(&lucide::EXTERNAL_LINK);
            }
            // "I'm done" takes this button's place: the keyboard goes to the card, not on to the message box,
            // where a second Return would mark the step done.
            actions.push(take.build(p, t).focus_return(crate::needs_you_card_key(SLOT)));
        } else if handoff.open_url.is_some() {
            let again = RemoteBotChatAction::OpenHandoffAgain;
            let again = act("rb-handoff-open-again", "Open again", Variant::Transparent, again);
            actions.push(again.label(format!("Open again: {take_label}")));
        }
    }
    if taken {
        actions.push(act("rb-handoff-skip", "Skip", Variant::Transparent, answer("skipped")));
        if !sign_in {
            actions.push(act("rb-handoff-done", "I’m done", Variant::Accent, answer("done")));
        }
    }
    let mut said: Vec<_> = handoff.why.clone().map(|why| (why, p.text2)).into_iter().collect();
    if let Some(page) = page.filter(|_| !elsewhere) {
        said.push((format!("Opens {page}"), p.text3));
    }
    if handoff.on_bot_screen() {
        said.push((format!("This step is on {name}’s own screen on {}.", state.host_name), p.text3));
    }
    if !sign_in && handoff.takes_note {
        let note = format!(
            "{name} reads any note you send. Enter passwords, codes and card numbers on the page, never in the chat."
        );
        said.push((note, p.text3));
    }
    let body = (!said.is_empty()).then(|| lines(said, t));
    handoff_note("rb-handoff-card".to_owned(), format!("{name} needs you"), title, body, face, actions, p, t)
}

fn approval_card<S: 'static>(
    state: &RemoteBotChatViewState,
    approval: &RemoteBotApproval,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let prompt = BotApprovalPrompt {
        bot_id: state.bot_id.clone(),
        wait_id: approval.wait_id.clone(),
        tool_call_id: approval.tool_call_id.clone(),
        tool_name: approval.tool_name.clone(),
        summary: approval.summary.clone(),
        ..BotApprovalPrompt::default()
    };
    let answer = |decision: &str| {
        let action =
            RemoteBotChatAction::AnswerApproval { wait_id: approval.wait_id.clone(), decision: decision.to_owned() };
        press(cb, action)
    };
    let deny = Button::<S>::new("rb-approval-deny", "Deny").on_press(answer("deny"));
    let allow =
        approval.can_allow.then(|| Button::<S>::new("rb-approval-allow", "Allow once").on_press(answer("allow")));
    let elsewhere = (!approval.can_allow).then(|| {
        let line = format!("Allow it on {}.", state.host_name);
        ask_note(line, p, t).key("rb-approval-elsewhere").role("note")
    });
    let ask = ApprovalAsk {
        key: "rb-approval-card",
        label: approval_card_label(&state.bot_name, &prompt),
        headline: approval_headline(&prompt),
        summary: approval.summary.clone(),
        requester: state.bot_name.clone(),
        notes: elsewhere.into_iter().collect(),
        error: None,
        actions: ask_actions("rb-approval-actions", deny, allow, None, Some(("⌘⌫", "⌘↩")), p, t),
    };
    approval_ask(ask, p, t)
}

fn access_card<S: 'static>(
    state: &RemoteBotChatViewState,
    request: &BotPendingAccessRequest,
    face: Option<&FaceView>,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let busy = state.is_busy(RemoteBotOperation::Access);
    let offers = |choice: &str| request.choices.iter().any(|offered| offered == choice);
    let answer = |choice: &str| {
        press(cb, RemoteBotChatAction::AnswerAccess { wait_id: request.wait_id.clone(), choice: choice.to_owned() })
    };
    let deny = Button::<S>::new("rb-access-deny", "Deny").disabled(busy).on_press(answer("not_now"));
    let once = offers("once")
        .then(|| Button::<S>::new("rb-access-once", "Allow once").disabled(busy).on_press(answer("once")));
    let more = offers("always").then(|| {
        Button::<S>::new("rb-access-more", "More ways to allow")
            .expanded(state.access_menu_open)
            .disabled(busy)
            .on_press(press(cb, RemoteBotChatAction::ToggleAccessMenu))
    });
    let mut actions = ask_actions("rb-access-actions", deny, once, more, None, p, t);
    if offers("always") && state.access_menu_open {
        let cb = cb.clone();
        let hint = format!(
            "{} can use this folder from now on. Remove it in Settings → Approvals & Automation → Approvals.",
            state.bot_name
        );
        actions = actions.child(remember_menu(
            "rb-access-menu",
            "rb-access-always",
            "rb-access-more",
            "Always for this folder",
            &hint,
            p,
            t,
            answer("always"),
            move |s: &mut S| cb(s, RemoteBotChatAction::ToggleAccessMenu),
        ));
    }
    access_ask("rb-access-card", &open_access_title(&state.bot_name, request), request, face, actions, p, t)
}

/// What the plan covers in full, if it is open, and the button for it.
fn details_of<S: 'static>(
    state: &RemoteBotChatViewState,
    plan: &BotPlanView,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> (Option<El>, El) {
    let expanded = state.plan_details_open.as_deref() == Some(plan.plan_id.as_str());
    let toggle = press(cb, RemoteBotChatAction::TogglePlanDetails { plan_id: plan.plan_id.clone() });
    (expanded.then(|| plan_details("rb", plan, p, t)), details_toggle("rb", expanded, toggle, p, t))
}

fn plan_card<S: 'static>(
    state: &RemoteBotChatViewState,
    plan: &BotPlanView,
    face: Option<&FaceView>,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let eyebrow = match &plan.from {
        Some(from) => format!("{from} asked {} to do this", state.bot_name),
        None => format!("{} has a plan", state.bot_name),
    };
    let busy = state.plan_busy(&plan.plan_id);
    let answer = |decision: &str| {
        press(
            cb,
            RemoteBotChatAction::AnswerPlan {
                plan_id: plan.plan_id.clone(),
                revision: Some(plan.revision),
                decision: decision.to_owned(),
            },
        )
    };
    let deny = Button::<S>::new("rb-plan-deny", "Deny").disabled(busy).on_press(answer("not_now"));
    let allow = Button::<S>::new("rb-plan-approve", "Allow once").disabled(busy).on_press(answer("approve"));
    let actions = ask_actions("rb-plan-actions", deny, Some(allow), None, None, p, t);
    let (details, toggle) = details_of(state, plan, cb, p, t);
    let error = state.plan_errors.get(&plan.plan_id).map(String::as_str);
    plan_ask(&PLAN_KEYS, &eyebrow, plan, face, details, Some(toggle), error, actions, p, t)
}

/// A plan the person approved, or one that ended.
pub(super) fn active_plan<S: 'static>(
    state: &RemoteBotChatViewState,
    plan: &BotPlanView,
    hooks: &RemoteBotChatHooks<'_>,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    if plan.status != "active" {
        let (done, total) = plan_progress(plan);
        return quiet_note("rb-plan-ended", &format!("Plan ended · {done} of {total} steps"), p, t);
    }
    let eyebrow = plan.expires_at.map_or("Approved".to_owned(), |at| {
        format!("Approved · ends in {} min", ((at - state.now_ms).max(0) + 59_999) / 60_000)
    });
    let stop =
        RemoteBotChatAction::AnswerPlan { plan_id: plan.plan_id.clone(), revision: None, decision: "stop".to_owned() };
    let busy = state.plan_busy(&plan.plan_id);
    let stop = act("rb-plan-stop", "Stop plan", Variant::Filled, busy, cb, stop, p, t);
    let label = format!("{}’s approved plan", state.bot_name);
    let (details, toggle) = details_of(state, plan, cb, p, t);
    let error = state.plan_errors.get(&plan.plan_id).map(String::as_str);
    plan_active(&ACTIVE_PLAN_KEYS, label, eyebrow, plan, hooks.face.as_ref(), details, error, vec![stop, toggle], p, t)
}
