//! Rune view for the local Bot chat pane (`renderer/main/bots/bot-chat-pane.tsx`).

use std::rc::Rc;

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, ShapeExt, Type};
use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, edit_access, el, row, text_input};
use serde_json::Value;

use crate::activity_recap::{BotActivityRecapProps, BotActivityRecapState, WorkDetailsMode, bot_activity_recap};
use crate::approvals::{BotApprovalCardSlotProps, BotApprovalPrompt, bot_approval_group_key};
use crate::chat_pane::{
    BOT_ACCESS_CHANGED_TEXT, BOT_FAILED_TURN_TEXT, BOT_INTERRUPTED_TEXT, BOT_NEEDS_MODEL_LABEL,
    BOT_UNKNOWN_COST_CONFIRMATION, BotCard, BotChatPaneAction, BotChatPaneEdits, BotChatPaneState, BotPaneText,
    BotStatusKind, BotUsageLimitWait, BotVoiceInputState, BusySendMode, activity_word, bot_issue_action_label,
    elapsed_label, file_base_name, json_str, proposal_when, still_going_text, url_host,
};
use crate::chat_pause::BotSessionState;
use crate::remote_bot_session::{BotPendingAccessRequest, BotPlanView, RemoteBotHandoff};
use crate::transcript_rows::BotTranscriptRow;
use crate::turns::BotSkippedRoutineEntry;

type Cb<S> = crate::ActionCallback<S, BotChatPaneAction>;

/// Reference to a shared transcript image passed to [`BotChatPaneViewHooks::resolve_shared_image`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotSharedImageRef<'a> {
    pub bot_id: &'a str,
    pub id: &'a str,
    pub name: &'a str,
    pub mime_type: &'a str,
    pub size: usize,
    pub data: &'a str,
}

/// Host-supplied approval-card renderer callback type for [`BotChatPaneViewHooks`].
pub type ApprovalCardRenderer<S> = Rc<dyn Fn(&BotApprovalCardSlotProps, &Cb<S>, &Pal, &Type) -> El>;

/// Host-supplied shared-image resolver callback type for [`BotChatPaneViewHooks`].
pub type SharedImageResolver = Rc<dyn Fn(&BotSharedImageRef<'_>) -> Option<rune::Image>>;

/// Host-supplied rendering and image-resolution hooks for [`bot_chat_pane_view_with_hooks`].
///
/// Every hook defaults to `None`, falling back to the built-in Rune views so existing tests and
/// standalone mounts work out of the box while `aiden-desktop` can inject the real
/// `ChatApprovalCard` and decoded `rune::Image` previews.
pub struct BotChatPaneViewHooks<S> {
    /// Custom approval-card renderer (e.g. `aiden-feature-approvals`'s `ChatApprovalCard`).
    /// Receives [`BotApprovalCardSlotProps`] (with Bot identity, Always option, repeat-count note,
    /// and `aiden-approvals` headline), the pane's action callback, palette, and type scale.
    pub render_approval_card: Option<ApprovalCardRenderer<S>>,
    /// Custom shared-image resolver returning a decoded [`rune::Image`] for a transcript image row.
    pub resolve_shared_image: Option<SharedImageResolver>,
}

impl<S> Default for BotChatPaneViewHooks<S> {
    fn default() -> Self {
        Self { render_approval_card: None, resolve_shared_image: None }
    }
}

impl<S> Clone for BotChatPaneViewHooks<S> {
    fn clone(&self) -> Self {
        Self {
            render_approval_card: self.render_approval_card.clone(),
            resolve_shared_image: self.resolve_shared_image.clone(),
        }
    }
}

#[allow(clippy::too_many_arguments, reason = "view helper mirroring the React component props")]
fn button<S: 'static>(
    key: impl Into<String>,
    label: impl Into<String>,
    variant: Variant,
    size: Size,
    disabled: bool,
    cb: Cb<S>,
    action: BotChatPaneAction,
    p: &Pal,
    t: &Type,
) -> El {
    Button::<S>::new(key, label)
        .variant(variant)
        .size(size)
        .disabled(disabled)
        .on_press(move |s: &mut S, _tx: &mut Tx| {
            cb(s, action.clone());
        })
        .build(p, t)
}

#[allow(clippy::too_many_arguments, reason = "view helper mirroring the React component props")]
fn button_tx<S: 'static>(
    key: impl Into<String>,
    label: impl Into<String>,
    variant: Variant,
    size: Size,
    disabled: bool,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    Button::<S>::new(key, label).variant(variant).size(size).disabled(disabled).on_press(on_press).build(p, t)
}

fn status_text(key: &str, message: &str, p: &Pal, t: &Type) -> El {
    el().key(key.to_owned()).role("status").child(text(message.to_owned(), t.small, p.text2))
}

fn card_group(key: impl Into<String>, label: impl Into<String>, children: Vec<El>, p: &Pal, _t: &Type) -> El {
    let label: String = label.into();
    let mut card = col()
        .key(key.into())
        .role("group")
        .label(label.clone())
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .padding(12.0)
        .radius(12.0)
        .fill(p.popover)
        .clip_rounded(12.0);
    for child in children {
        card = card.child(child);
    }
    card
}

/// The message action menu (`Copy` / `Reply`) for one transcript message.
fn message_actions<S: 'static>(
    state: &BotChatPaneState,
    id: &str,
    body: &str,
    from: &str,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let menu_id = format!("bcp-message-menu-{id}");
    let open = state.message_menu.as_deref() == Some(id);
    let mut wrapper = row()
        .key(format!("bcp-message-{id}"))
        .role("group")
        .label(format!("{from}’s message"))
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .items_start()
        .child(
            text(body.to_owned(), t.regular, p.text).key(format!("bcp-message-text-{id}")).min_w(0.0).grow(1.0).wrap(),
        );
    let id_owned = id.to_owned();
    let cb_menu = cb.clone();
    let trigger = Button::<S>::new(format!("bcp-message-actions-{id}"), "Message actions")
        .aria_label(format!("Message actions for {from}’s message"))
        .icon(&aiden_icons::lucide::ELLIPSIS)
        .icon_only()
        .size(Size::Small)
        .variant(Variant::Transparent)
        .on_press(move |s: &mut S, _tx: &mut Tx| {
            let next = if open { None } else { Some(id_owned.clone()) };
            cb_menu(s, BotChatPaneAction::ToggleMessageMenu { id: next });
        })
        .build(p, t);
    let cb_menu = cb.clone();
    let id_owned = id.to_owned();
    let trigger = trigger.on_key(move |s: &mut S, ev: &KeyEvent, _tx: &mut Tx| {
        if ev.key == Key::ContextMenu || (ev.key == Key::Function(10) && ev.mods.shift) {
            cb_menu(s, BotChatPaneAction::ToggleMessageMenu { id: Some(id_owned.clone()) });
            true
        } else {
            false
        }
    });
    let cb_ctx = cb.clone();
    let id_owned = id.to_owned();
    let trigger = trigger.on_secondary_press(move |s: &mut S, _press, _tx: &mut Tx| {
        cb_ctx(s, BotChatPaneAction::ToggleMessageMenu { id: Some(id_owned.clone()) });
    });
    let trigger = trigger.press_on_return();
    wrapper = wrapper.child(trigger);
    if open {
        let body_owned = body.to_owned();
        let cb_copy = cb.clone();
        let copy_item = el()
            .key(format!("bcp-message-copy-{id}"))
            .role("menuitem")
            .label("Copy")
            .focusable(true)
            .on_press(move |s: &mut S| cb_copy(s, BotChatPaneAction::Copy { text: body_owned.clone() }))
            .child(text("Copy".to_owned(), t.small, p.text));
        let body_owned = body.to_owned();
        let cb_reply = cb.clone();
        let reply_item = el()
            .key(format!("bcp-message-reply-{id}"))
            .role("menuitem")
            .label("Reply")
            .focusable(true)
            .on_press(move |s: &mut S| cb_reply(s, BotChatPaneAction::Reply { text: body_owned.clone() }))
            .child(text("Reply".to_owned(), t.small, p.text));
        wrapper = wrapper.child(
            col()
                .key(format!("{menu_id}-menu"))
                .role("menu")
                .label("Message actions")
                .gap(2.0)
                .child(copy_item)
                .child(reply_item),
        );
    }
    wrapper
}

fn connect_card<S: 'static>(row_id: &str, card: &Value, busy: bool, cb: &Cb<S>, p: &Pal, t: &Type) -> El {
    let plugin_id = json_str(card, "pluginId").unwrap_or_default();
    let status = json_str(card, "status").unwrap_or_else(|| "pending".to_owned());
    let reason = json_str(card, "reason").unwrap_or_default();
    let name = plugin_name(&plugin_id);
    match status.as_str() {
        "connected" | "dismissed" => {
            let mut children = vec![row().items_center().gap(8.0).child(text(name.clone(), t.regular, p.text)).child(
                if status == "connected" {
                    text("Connected".to_owned(), t.small, p.status(Tone::Green).ink)
                } else {
                    text("Not connected".to_owned(), t.small, p.text2)
                },
            )];
            if children.is_empty() {
                children.push(el());
            }
            card_group(format!("bcp-connect-{row_id}"), name, children, p, t)
        }
        _ => {
            let title = format!("Connect {name}");
            let cb_not_now = cb.clone();
            let pid = plugin_id.clone();
            let not_now = button(
                format!("bcp-connect-not-now-{row_id}"),
                "Not now",
                Variant::Transparent,
                Size::Small,
                busy,
                cb_not_now,
                BotChatPaneAction::DismissConnection { plugin_id: pid },
                p,
                t,
            )
            .label(format!("Not now for {name}"));
            let cb_connect = cb.clone();
            let pid = plugin_id.clone();
            let adds_to_bot = status == "needs_access";
            let action = if adds_to_bot {
                BotChatPaneAction::AddConnection { plugin_id: pid }
            } else {
                BotChatPaneAction::Connect { plugin_id: pid }
            };
            let connect = button(
                format!("bcp-connect-btn-{row_id}"),
                "Connect",
                Variant::Accent,
                Size::Small,
                busy,
                cb_connect,
                action,
                p,
                t,
            )
            .label(title.clone());
            card_group(
                format!("bcp-connect-{row_id}"),
                title,
                vec![
                    text(name, t.strong, p.text),
                    text(reason, t.small, p.text2),
                    row().gap(8.0).child(not_now).child(connect),
                ],
                p,
                t,
            )
        }
    }
}

fn plugin_name(id: &str) -> String {
    match id {
        "gmail" => "Gmail".to_owned(),
        "notion" => "Notion".to_owned(),
        "slack" => "Slack".to_owned(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
                None => "App".to_owned(),
            }
        }
    }
}

fn text(s: String, style: rune::TextStyle, color: rune::Color) -> El {
    rune::text(s).font(style).color(color)
}

fn approval_card<S: 'static>(
    state: &BotChatPaneState,
    group: &[BotApprovalPrompt],
    hooks: &BotChatPaneViewHooks<S>,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let props = state.approval_card_slot_props(group);
    if let Some(render) = &hooks.render_approval_card {
        return render(&props, cb, p, t);
    }
    let first = &props.prompt;
    let wait_ids = &props.wait_ids;
    let busy = props.busy;
    let mut children: Vec<El> = Vec::new();
    children.push(text(first.summary.clone(), t.small, p.text));
    children.push(text(format!("{} is paused until you choose.", props.requester), t.small, p.text2));
    for note in &props.notes {
        children.push(text(note.clone(), t.small, p.text3));
    }
    if props.offer_auto {
        let cb_auto = cb.clone();
        children.push(
            row()
                .gap(6.0)
                .items_center()
                .child(text("Or let a model approve routine actions like this.".to_owned(), t.small, p.text3))
                .child(button(
                    "bcp-approval-auto",
                    "Switch to Auto",
                    Variant::Transparent,
                    Size::Small,
                    busy,
                    cb_auto,
                    BotChatPaneAction::SwitchToAutoMode,
                    p,
                    t,
                )),
        );
    }
    if let Some(err) = &props.error {
        children.push(el().key("bcp-approval-error").role("alert").child(text(
            err.clone(),
            t.small,
            p.status(Tone::Red).ink,
        )));
    }
    let deny_wait = wait_ids[0].clone();
    let cb_deny = cb.clone();
    let deny = button(
        "bcp-appr-deny",
        "Deny",
        Variant::Filled,
        Size::Small,
        busy,
        cb_deny,
        BotChatPaneAction::AnswerApproval { wait_id: deny_wait, decision: "deny".to_owned(), scope: None },
        p,
        t,
    );
    let allow_label = if busy { "Sending…" } else { "Allow once" };
    let allow_wait = wait_ids[0].clone();
    let cb_allow = cb.clone();
    let allow = button(
        "bcp-appr-allow",
        allow_label,
        Variant::Accent,
        Size::Small,
        busy,
        cb_allow,
        BotChatPaneAction::AnswerApproval { wait_id: allow_wait, decision: "allow".to_owned(), scope: None },
        p,
        t,
    );
    let mut buttons = row().gap(8.0).child(deny).child(allow);
    if let Some((always_label, hint)) = &props.always_option {
        let cb_menu = cb.clone();
        let wait = wait_ids[0].clone();
        let more = button(
            "bcp-appr-more",
            "More",
            Variant::Accent,
            Size::Small,
            busy,
            cb_menu,
            BotChatPaneAction::ToggleApprovalMenu { wait_id: wait.clone() },
            p,
            t,
        )
        .label("More ways to allow");
        buttons = buttons.child(more);
        if state.approval_menu_open.as_deref() == Some(wait_ids[0].as_str()) {
            let cb_always = cb.clone();
            let wait = wait_ids[0].clone();
            let item = el()
                .key("bcp-appr-always")
                .role("menuitem")
                .label(always_label.clone())
                .focusable(true)
                .on_press(move |s: &mut S| cb_always(s, BotChatPaneAction::ChooseAlways { wait_id: wait.clone() }))
                .child(text(always_label.clone(), t.small, p.text))
                .child(text(hint.clone(), t.small, p.text3));
            buttons = buttons.child(col().key("bcp-appr-menu").role("menu").gap(2.0).child(item));
        }
    }
    children.push(buttons);
    col()
        .key("bcp-approval-card")
        .role("region")
        .label(props.card_label)
        .gap(6.0)
        .padding(12.0)
        .radius(12.0)
        .fill(p.popover)
        .children(children)
}

fn handoff_card<S: 'static>(
    state: &BotChatPaneState,
    handoff: &RemoteBotHandoff,
    with_details: bool,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let taken = state.handoff_taken.contains(&handoff.wait_id);
    let busy = state.handoff_actions_busy();
    let sign_in = handoff.kind == "sign_in";
    let host = handoff.open_url.as_deref().and_then(url_host);
    let sign_in_host = handoff
        .origin
        .as_deref()
        .or(handoff.open_url.as_deref())
        .and_then(url_host)
        .or_else(|| handoff.action.strip_prefix("Sign in to ").map(str::to_owned))
        .unwrap_or_else(|| handoff.action.clone());
    let title = if sign_in {
        format!("Sign in to {sign_in_host} for {}", state.bot_name)
    } else {
        format!("Needs you: {}", handoff.action)
    };
    let on_bot_screen = handoff.kind == "action" && handoff.target.is_some();
    let on_computer = sign_in && handoff.target.as_deref() == Some("computer");
    let opens = if sign_in {
        handoff.open_url.is_some()
    } else if on_bot_screen {
        handoff.target.is_some()
    } else {
        handoff.open_url.is_some()
    };
    let take_label = if sign_in {
        if on_computer {
            format!("Take control of {}’s computer", state.bot_name)
        } else {
            "Take control to sign in".to_owned()
        }
    } else if on_bot_screen {
        format!("Take control of {}’s {}", state.bot_name, handoff.target.clone().unwrap_or_default())
    } else if let Some(host) = &host {
        format!("Take control at {host}")
    } else {
        "Take control".to_owned()
    };
    // The panel's copy can show beside the chat's card, so the two keep separate keys.
    let prefix = if with_details { "bcp" } else { "bcp-panel" };
    let mut actions: Vec<El> = Vec::new();
    if !taken {
        let cb_take = cb.clone();
        let wait = handoff.wait_id.clone();
        actions.push(
            button(
                format!("{prefix}-ho-take"),
                "Take control",
                Variant::Accent,
                Size::Small,
                busy,
                cb_take,
                BotChatPaneAction::TakeHandoff { wait_id: wait },
                p,
                t,
            )
            .label(take_label.clone()),
        );
    } else {
        if opens {
            let cb_open = cb.clone();
            let wait = handoff.wait_id.clone();
            actions.push(
                button(
                    format!("{prefix}-ho-open-again"),
                    "Open again",
                    Variant::Transparent,
                    Size::Small,
                    busy,
                    cb_open,
                    BotChatPaneAction::OpenHandoff { wait_id: wait },
                    p,
                    t,
                )
                .label(format!("Open again: {take_label}")),
            );
        }
        let cb_skip = cb.clone();
        let wait = handoff.wait_id.clone();
        actions.push(button(
            format!("{prefix}-ho-skip"),
            "Skip",
            Variant::Transparent,
            Size::Small,
            busy,
            cb_skip,
            BotChatPaneAction::AnswerHandoff { wait_id: wait, outcome: "skipped".to_owned() },
            p,
            t,
        ));
        let cb_done = cb.clone();
        let wait = handoff.wait_id.clone();
        actions.push(button(
            format!("{prefix}-ho-done"),
            "I’m done",
            Variant::Accent,
            Size::Small,
            busy,
            cb_done,
            BotChatPaneAction::AnswerHandoff { wait_id: wait, outcome: "done".to_owned() },
            p,
            t,
        ));
    }
    let mut children: Vec<El> = vec![text(title.clone(), t.strong, p.text)];
    if with_details {
        if let Some(why) = &handoff.why {
            children.push(text(why.clone(), t.small, p.text2));
        }
        if let Some(origin) = &handoff.origin
            && sign_in
            && host.is_none()
        {
            let _ = origin;
        }
        if let Some(host) = &host
            && !sign_in
            && !on_bot_screen
        {
            children.push(text(format!("Opens {host}"), t.small, p.text3));
        }
        if on_bot_screen && handoff.target.as_deref() == Some("computer") {
            children.push(text(
                format!(
                    "Opens on {}’s own computer, with you in control. {} waits until you answer.",
                    state.bot_name, state.bot_name
                ),
                t.small,
                p.text3,
            ));
        } else if on_bot_screen && !sign_in && handoff.target.as_deref() == Some("browser") {
            let at_host = host.as_ref().map(|h| format!(" at {h}")).unwrap_or_default();
            children.push(text(
                format!("Opens in {}’s own browser{at_host}, not in yours.", state.bot_name),
                t.small,
                p.text3,
            ));
        }
        if !sign_in && handoff.takes_note {
            children.push(text(
                format!("{} reads any note you send. Enter passwords, codes and card numbers on the page, never in the chat.", state.bot_name),
                t.small,
                p.text3,
            ));
        }
        if sign_in {
            children.push(text(
                if on_computer {
                    format!("Opens on {}’s own computer, with you in control. {} waits until you answer, and never sees your password.", state.bot_name, state.bot_name)
                } else {
                    format!("Opens in {}’s own browser. {} never sees your password.", state.bot_name, state.bot_name)
                },
                t.small,
                p.text3,
            ));
        }
    }
    children.push(row().gap(8.0).children(actions));
    card_group(format!("{prefix}-handoff-card"), format!("{} needs you", state.bot_name), children, p, t)
}

/// The panel's copy of the hand-off card while it floats over the chat (`BotPanelHandoff`).
pub fn bot_panel_handoff<S: 'static>(state: &BotChatPaneState, on_action: Cb<S>, p: &Pal, t: &Type) -> El {
    match state.handoff() {
        Some(handoff) => handoff_card(state, handoff, false, &on_action, p, t),
        None => el(),
    }
}

fn access_card<S: 'static>(
    state: &BotChatPaneState,
    acc: &BotPendingAccessRequest,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let label = open_access_title(&state.bot_name, acc);
    let busy = state.access_busy.is_some();
    let mut children: Vec<El> = vec![text(label.clone(), t.strong, p.text)];
    if acc.target == "folder"
        && let Some(place) = &acc.place
    {
        children.push(text(place.clone(), t.small, p.text3));
    }
    children.push(text(acc.why.clone(), t.small, p.text2));
    if acc.target == "folder"
        && let Some(count) = acc.approval_count
    {
        children.push(text(format!("You’ve allowed this folder {count} times in the last 2 weeks."), t.small, p.text3));
    }
    let cb_deny = cb.clone();
    let deny = button(
        "bcp-access-deny",
        "Deny",
        Variant::Filled,
        Size::Small,
        busy,
        cb_deny,
        BotChatPaneAction::AnswerAccess { wait_id: acc.wait_id.clone(), choice: "not_now".to_owned() },
        p,
        t,
    );
    let mut buttons = row().gap(8.0).child(deny);
    if acc.choices.iter().any(|c| c == "once") {
        let cb_once = cb.clone();
        buttons = buttons.child(button(
            "bcp-access-once",
            "Allow once",
            Variant::Accent,
            Size::Small,
            busy,
            cb_once,
            BotChatPaneAction::AnswerAccess { wait_id: acc.wait_id.clone(), choice: "once".to_owned() },
            p,
            t,
        ));
    }
    if acc.choices.iter().any(|c| c == "always") {
        let cb_more = cb.clone();
        let more = button(
            "bcp-access-more",
            "More ways to allow",
            Variant::Accent,
            Size::Small,
            busy,
            cb_more,
            BotChatPaneAction::ToggleAccessMenu,
            p,
            t,
        )
        .label("More ways to allow");
        buttons = buttons.child(more);
        if state.access_menu_open {
            let cb_always = cb.clone();
            let wait_id = acc.wait_id.clone();
            let item = el()
                .key("bcp-access-always")
                .role("menuitem")
                .label("Always for this folder")
                .focusable(true)
                .on_press(move |s: &mut S| {
                    cb_always(
                        s,
                        BotChatPaneAction::AnswerAccess { wait_id: wait_id.clone(), choice: "always".to_owned() },
                    );
                })
                .child(text("Always for this folder".to_owned(), t.small, p.text));
            buttons = buttons.child(col().key("bcp-access-menu").role("menu").child(item));
        }
    }
    children.push(buttons);
    card_group("bcp-access-card", label, children, p, t)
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

fn plan_card<S: 'static>(
    state: &BotChatPaneState,
    plan: &BotPlanView,
    active: bool,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    if plan.status != "pending" && !active {
        let (done, total) = plan_progress(plan);
        return text(format!("Plan ended · {done} of {total} steps"), t.small, p.text3);
    }
    let expanded = state.plan_details_open.as_deref() == Some(plan.plan_id.as_str());
    let plan_details_region = |p: &Pal, t: &Type| -> Option<El> {
        if !expanded {
            return None;
        }
        let mut detail_list = col().key("bcp-plan-details-list").role("list").w_full().min_w(0.0).gap(2.0);
        for (item_id, item) in &plan.items {
            for (idx, detail) in item.details.iter().enumerate() {
                detail_list = detail_list.child(
                    el().key(format!("bcp-plan-detail-{item_id}-{idx}"))
                        .role("listitem")
                        .w_full()
                        .min_w(0.0)
                        .child(text(detail.clone(), t.small, p.text3).w_full().min_w(0.0).wrap()),
                );
            }
        }
        Some(
            col()
                .key("bcp-plan-details")
                .role("region")
                .label("Plan details")
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(detail_list),
        )
    };
    let details_toggle = |cb: &Cb<S>, p: &Pal, t: &Type| -> El {
        let cb_toggle = cb.clone();
        let pid = plan.plan_id.clone();
        Button::<S>::new("bcp-plan-details-toggle", if expanded { "Hide details" } else { "Show details" })
            .variant(Variant::Transparent)
            .size(Size::Small)
            .expanded(expanded)
            .on_press(move |s: &mut S, _tx: &mut Tx| {
                cb_toggle(s, BotChatPaneAction::TogglePlanDetails { plan_id: pid.clone() });
            })
            .build(p, t)
    };
    if !active {
        let eyebrow = match &plan.from {
            Some(from) => format!("{from} asked {} to do this", state.bot_name),
            None => format!("{} has a plan", state.bot_name),
        };
        let busy = state.plan_busy.as_deref() == Some(plan.plan_id.as_str());
        let error = state.plan_errors.get(&plan.plan_id).cloned();
        let mut children: Vec<El> = vec![
            text(eyebrow.clone(), t.small, p.text3).w_full().min_w(0.0).wrap(),
            text("Approve this plan?".to_owned(), t.strong, p.text).w_full().min_w(0.0).wrap(),
            text(plan.title.clone(), t.small, p.text).w_full().min_w(0.0).wrap(),
            text(plan.why.clone(), t.small, p.text2).w_full().min_w(0.0).wrap(),
        ];
        let mut list = col().key("bcp-plan-steps").role("list").label("Plan steps").w_full().min_w(0.0).gap(2.0);
        for step in &plan.steps {
            list = list.child(
                el().role("listitem")
                    .w_full()
                    .min_w(0.0)
                    .child(text(step.text.clone(), t.small, p.text).w_full().min_w(0.0).wrap()),
            );
        }
        children.push(list);
        let mut items = col().key("bcp-plan-items").role("list").label("Plan coverage").w_full().min_w(0.0).gap(2.0);
        for (_, item) in &plan.items {
            items = items.child(
                el().role("listitem")
                    .w_full()
                    .min_w(0.0)
                    .child(text(item.line.clone(), t.small, p.text).w_full().min_w(0.0).wrap()),
            );
        }
        children.push(items);
        if let Some(details) = plan_details_region(p, t) {
            children.push(details);
        }
        children.push(row().w_full().items_center().child(details_toggle(cb, p, t)));
        if let Some(err) = &error {
            children.push(el().key("bcp-plan-error").role("alert").child(text(
                err.clone(),
                t.small,
                p.status(Tone::Red).ink,
            )));
        }
        let pid = plan.plan_id.clone();
        let cb_deny = cb.clone();
        let deny = button(
            "bcp-plan-deny",
            "Deny",
            Variant::Filled,
            Size::Small,
            busy,
            cb_deny,
            BotChatPaneAction::AnswerPlan { plan_id: pid.clone(), decision: "not_now".to_owned() },
            p,
            t,
        );
        let cb_allow = cb.clone();
        let allow = button(
            "bcp-plan-approve",
            "Allow once",
            Variant::Accent,
            Size::Small,
            busy,
            cb_allow,
            BotChatPaneAction::AnswerPlan { plan_id: pid, decision: "approve".to_owned() },
            p,
            t,
        );
        children.push(row().gap(8.0).child(deny).child(allow));
        return card_group("bcp-plan-card", eyebrow, children, p, t);
    }
    // Active / approved plan checklist.
    let eyebrow = plan.expires_at.map_or("Approved".to_owned(), |at| {
        format!("Approved · ends in {} min", ((at - state.now_ms).max(0) + 59_999) / 60_000)
    });
    let error = state.plan_errors.get(&plan.plan_id).cloned();
    let busy = state.plan_busy.as_deref() == Some(plan.plan_id.as_str());
    let mut children: Vec<El> = vec![
        text(eyebrow, t.small, p.text3).w_full().min_w(0.0).wrap(),
        text(plan.title.clone(), t.strong, p.text).w_full().min_w(0.0).wrap(),
        text(plan.why.clone(), t.small, p.text2).w_full().min_w(0.0).wrap(),
    ];
    let mut steps = col().key("bcp-plan-steps").role("list").label("Plan steps").w_full().min_w(0.0).gap(2.0);
    for step in &plan.steps {
        let label = match step.status.as_str() {
            "done" => "Done",
            "skipped" => "Skipped",
            _ => "Pending",
        };
        steps = steps.child(
            row()
                .role("listitem")
                .w_full()
                .min_w(0.0)
                .items_start()
                .gap(6.0)
                .child(text(label.to_owned(), t.small, p.text3))
                .child(text(step.text.clone(), t.small, p.text).min_w(0.0).grow(1.0).wrap()),
        );
    }
    children.push(steps);
    let mut items = col().key("bcp-plan-items").role("list").label("Plan coverage").w_full().min_w(0.0).gap(2.0);
    for (_, item) in &plan.items {
        let line = match (item.used, item.max) {
            (Some(used), Some(max)) => format!("{} · {used} of {max} used", item.line),
            _ => item.line.clone(),
        };
        items = items.child(
            el().role("listitem").w_full().min_w(0.0).child(text(line, t.small, p.text).w_full().min_w(0.0).wrap()),
        );
    }
    children.push(items);
    if let Some(details) = plan_details_region(p, t) {
        children.push(details);
    }
    if let Some(err) = &error {
        children.push(el().key("bcp-plan-error").role("alert").child(text(
            err.clone(),
            t.small,
            p.status(Tone::Red).ink,
        )));
    }
    let cb_stop = cb.clone();
    let stop = button(
        "bcp-plan-stop",
        "Stop plan",
        Variant::Filled,
        Size::Small,
        busy,
        cb_stop,
        BotChatPaneAction::AnswerPlan { plan_id: plan.plan_id.clone(), decision: "stop".to_owned() },
        p,
        t,
    );
    children.push(row().gap(8.0).child(stop).child(details_toggle(cb, p, t)));
    card_group("bcp-active-plan", format!("{}’s approved plan", state.bot_name), children, p, t)
}

#[allow(clippy::too_many_arguments, reason = "view helper mirroring the React component props")]
fn routine_proposal_view<S: 'static>(
    state: &BotChatPaneState,
    row_id: &str,
    entry_id: &str,
    proposal: &Value,
    status: &str,
    routine_id: Option<&str>,
    superseded_by: Option<&str>,
    shown_suggestion: Option<&str>,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let proposal_id = json_str(proposal, "proposalId").unwrap_or_default();
    let name = json_str(proposal, "name").unwrap_or_default();
    let prompt = json_str(proposal, "prompt").unwrap_or_default();
    let when = proposal_when(proposal);
    let label = format!("Routine suggestion: {name}");
    let receipt = state.proposal_receipts.get(&proposal_id);
    let effective_status = receipt.map(|(s, _)| s.as_str()).unwrap_or(status);
    let effective_routine = receipt.and_then(|(_, r)| r.clone()).or_else(|| routine_id.map(str::to_owned));
    let _ = effective_routine;
    if effective_status == "dismissed" && superseded_by.is_some() {
        return text(format!("{name} · replaced by a newer suggestion"), t.small, p.text3);
    }
    if effective_status == "accepted" {
        return text(format!("Added {name} · {when}"), t.small, p.text2);
    }
    if effective_status == "dismissed" {
        let why = state.proposal_why_not.get(&proposal_id).map(String::as_str);
        if why == Some("asking") {
            let mut group = col()
                .key(format!("bcp-why-not-{proposal_id}"))
                .role("group")
                .label(format!("Why not {name}?"))
                .gap(6.0);
            for (code, text_label) in [
                ("not_useful", "Not useful"),
                ("wrong_time", "Wrong time"),
                ("already_have", "Already have this"),
                ("other", "Something else"),
            ] {
                let cb_reason = cb.clone();
                let pid = proposal_id.clone();
                group = group.child(button(
                    format!("bcp-why-not-{proposal_id}-{code}"),
                    text_label,
                    Variant::Filled,
                    Size::Small,
                    state.proposal_busy.is_some(),
                    cb_reason,
                    BotChatPaneAction::WhyNotReason { proposal_id: pid, reason: code.to_owned() },
                    p,
                    t,
                ));
            }
            return group;
        }
        let receipt_text = if why == Some("given") {
            format!("Not added: {name}. Noted, thanks.")
        } else {
            format!("Not added: {name}")
        };
        let mut line = row().key(format!("bcp-proposal-receipt-{row_id}")).gap(6.0).items_center().child(text(
            receipt_text,
            t.small,
            p.text2,
        ));
        if why == Some("offered") {
            let cb_why = cb.clone();
            let pid = proposal_id.clone();
            line = line.child(
                button(
                    format!("bcp-why-not-btn-{proposal_id}"),
                    "Why not?",
                    Variant::Transparent,
                    Size::Small,
                    false,
                    cb_why,
                    BotChatPaneAction::WhyNot { proposal_id: pid },
                    p,
                    t,
                )
                .label(format!("Why not {name}?")),
            );
        }
        return line;
    }
    if shown_suggestion != Some(entry_id) {
        let cb_show = cb.clone();
        let id = entry_id.to_owned();
        return row()
            .key(format!("bcp-folded-{entry_id}"))
            .gap(6.0)
            .items_center()
            .child(text(format!("Waiting: {label}"), t.small, p.text2))
            .child(
                button(
                    format!("bcp-show-{entry_id}"),
                    "Show",
                    Variant::Transparent,
                    Size::Small,
                    false,
                    cb_show,
                    BotChatPaneAction::ShowSuggestion { id },
                    p,
                    t,
                )
                .label(format!("Show {label}")),
            );
    }
    let busy = state.proposal_busy.as_deref() == Some(proposal_id.as_str());
    let adding = busy;
    let cb_not = cb.clone();
    let pid = proposal_id.clone();
    let not_now = button(
        format!("bcp-proposal-not-now-{row_id}"),
        "Not now",
        Variant::Transparent,
        Size::Small,
        busy,
        cb_not,
        BotChatPaneAction::RespondProposal { proposal_id: pid, decision: "dismiss".to_owned(), reason: None },
        p,
        t,
    );
    let cb_add = cb.clone();
    let pid = proposal_id.clone();
    let add = button(
        format!("bcp-proposal-add-{row_id}"),
        if adding { "Adding…" } else { "Add" },
        Variant::Accent,
        Size::Small,
        busy,
        cb_add,
        BotChatPaneAction::RespondProposal { proposal_id: pid, decision: "accept".to_owned(), reason: None },
        p,
        t,
    );
    card_group(
        format!("bcp-proposal-{row_id}"),
        label,
        vec![
            text("Add a routine?".to_owned(), t.strong, p.text),
            text(format!("{name} · {when}"), t.small, p.text),
            text(prompt, t.small, p.text2),
            row().gap(8.0).child(not_now).child(add),
        ],
        p,
        t,
    )
}

#[allow(clippy::too_many_arguments, reason = "view helper mirroring the React component props")]
fn skill_proposal_view<S: 'static>(
    state: &BotChatPaneState,
    row_id: &str,
    entry_id: &str,
    proposal: &Value,
    status: &str,
    shown_suggestion: Option<&str>,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let proposal_id = json_str(proposal, "proposalId").unwrap_or_default();
    let name = json_str(proposal, "name").unwrap_or_default();
    let description = json_str(proposal, "description").unwrap_or_default();
    let label = format!("Skill: {name}");
    let card = BotCard::Skill { proposal_id: proposal_id.clone() };
    match if status == "pending" { state.card_receipt(&card).unwrap_or(status) } else { status } {
        "added" => return text(format!("Added skill: {name}"), t.small, p.text2),
        "dismissed" => return text(format!("Not added: {name}"), t.small, p.text2),
        _ => {}
    }
    if shown_suggestion != Some(entry_id) {
        let cb_show = cb.clone();
        let id = entry_id.to_owned();
        return row()
            .key(format!("bcp-folded-{entry_id}"))
            .gap(6.0)
            .items_center()
            .child(text(format!("Waiting: {label}"), t.small, p.text2))
            .child(
                button(
                    format!("bcp-show-{entry_id}"),
                    "Show",
                    Variant::Transparent,
                    Size::Small,
                    false,
                    cb_show,
                    BotChatPaneAction::ShowSuggestion { id },
                    p,
                    t,
                )
                .label(format!("Show {label}")),
            );
    }
    let sending = state.card_busy(&card);
    let busy = sending.is_some();
    let adding = sending == Some("add");
    let title = if json_str(proposal, "origin").as_deref() == Some("folder") {
        "Use this skill?"
    } else if proposal.get("update").and_then(Value::as_bool) == Some(true) {
        "Update a skill?"
    } else {
        "Add a skill?"
    };
    let preview = json_str(proposal, "preview").unwrap_or_default();
    let cb_not = cb.clone();
    let not_now = button(
        format!("bcp-skill-not-now-{row_id}"),
        "Not now",
        Variant::Transparent,
        Size::Small,
        busy,
        cb_not,
        BotChatPaneAction::AnswerCard { card: card.clone(), decision: "dismiss".to_owned() },
        p,
        t,
    );
    let cb_add = cb.clone();
    let add = button(
        format!("bcp-skill-add-{row_id}"),
        if adding { "Adding…" } else { "Add" },
        Variant::Accent,
        Size::Small,
        busy,
        cb_add,
        BotChatPaneAction::AnswerCard { card, decision: "add".to_owned() },
        p,
        t,
    );
    card_group(
        format!("bcp-skill-{row_id}"),
        label,
        vec![
            text(title.to_owned(), t.strong, p.text),
            text(format!("{name} · {description}"), t.small, p.text),
            text(preview, t.small, p.text2),
            row().gap(8.0).child(not_now).child(add),
        ],
        p,
        t,
    )
}

fn shown_suggestion_id(state: &BotChatPaneState, rows: &[BotTranscriptRow]) -> Option<String> {
    let waiting: Vec<&str> = rows
        .iter()
        .filter_map(|row| match row {
            BotTranscriptRow::RoutineProposal { id, status, superseded_by: None, .. } if status == "pending" => {
                Some(id.as_str())
            }
            BotTranscriptRow::SkillProposal { id, status, .. } if status == "pending" => Some(id.as_str()),
            BotTranscriptRow::LessonProposal { id, status, .. } if status == "pending" => Some(id.as_str()),
            _ => None,
        })
        .collect();
    if let Some(chosen) = &state.chosen_suggestion
        && waiting.contains(&chosen.as_str())
    {
        return Some(chosen.clone());
    }
    waiting.last().map(|s| (*s).to_owned())
}

/// Renders `BotChatPane` (`bot-chat-pane.tsx`) with default built-in views.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props and edits the view binds")]
pub fn bot_chat_pane_view<S: 'static>(
    state: &BotChatPaneState,
    edits: &BotChatPaneEdits,
    edits_access: fn(&mut S) -> &mut BotChatPaneEdits,
    on_action: Cb<S>,
    on_text: crate::ActionCallback<S, BotPaneText>,
    p: &Pal,
    t: &Type,
) -> El {
    let hooks = BotChatPaneViewHooks::default();
    bot_chat_pane_view_with_hooks(state, edits, edits_access, on_action, on_text, &hooks, p, t)
}

/// Composer key hook run before the composer's own keys; `true` means it consumed the key.
pub type ComposerKeyPreview<S> = Rc<dyn Fn(&mut S, &KeyEvent, &mut Tx) -> bool>;

/// Optional composer extras mounted by the host inside the Bot composer (the slash menu).
pub struct BotComposerExtras<S> {
    /// Content drawn just above the composer input.
    pub palette: Option<El>,
    /// Key handler run before the composer's own keys; returns `true` when it consumed the key.
    pub on_key_preview: Option<ComposerKeyPreview<S>>,
}

/// Renders `BotChatPane` (`bot-chat-pane.tsx`) with host-supplied rendering and image-resolution
/// hooks (`ChatApprovalCard` slot and decoded `rune::Image` previews).
#[allow(clippy::too_many_arguments, reason = "mirrors the React props and edits the view binds")]
pub fn bot_chat_pane_view_with_hooks<S: 'static>(
    state: &BotChatPaneState,
    edits: &BotChatPaneEdits,
    edits_access: fn(&mut S) -> &mut BotChatPaneEdits,
    on_action: Cb<S>,
    on_text: crate::ActionCallback<S, BotPaneText>,
    hooks: &BotChatPaneViewHooks<S>,
    p: &Pal,
    t: &Type,
) -> El {
    bot_chat_pane_view_with_hooks_and_composer(state, edits, edits_access, on_action, on_text, hooks, None, p, t)
}

/// [`bot_chat_pane_view_with_hooks`] plus optional host composer extras (a slash menu above the
/// composer input and a key hook that navigates and accepts it before the composer's own keys).
#[allow(clippy::too_many_arguments, reason = "mirrors the React props and edits the view binds")]
pub fn bot_chat_pane_view_with_hooks_and_composer<S: 'static>(
    state: &BotChatPaneState,
    edits: &BotChatPaneEdits,
    edits_access: fn(&mut S) -> &mut BotChatPaneEdits,
    on_action: Cb<S>,
    on_text: crate::ActionCallback<S, BotPaneText>,
    hooks: &BotChatPaneViewHooks<S>,
    composer: Option<BotComposerExtras<S>>,
    p: &Pal,
    t: &Type,
) -> El {
    let host_provides_header = composer.is_some();
    let composer_palette = composer.as_ref().and_then(|c| c.palette.clone());
    let composer_key = composer.and_then(|c| c.on_key_preview);
    let _cb = on_action.clone();
    let mut root =
        col().key("bot-chat-pane").w_full().grow(1.0).min_w(0.0).min_h(0.0).fill(p.background).gap(8.0).padding(12.0);
    if state.bot_found {
        let cb_panel = on_action.clone();
        let panel_label = if state.panel_open { "Hide panel" } else { "Show panel" };
        let mut header = row().key("bcp-header").w_full().gap(8.0).items_center();
        if !host_provides_header {
            header = header.child(text(state.bot_name.clone(), t.strong, p.text));
        } else {
            header = header.justify_end();
        }
        header = header.child(
            button(
                "bcp-panel-toggle",
                panel_label,
                Variant::Bar,
                Size::Small,
                false,
                cb_panel,
                BotChatPaneAction::TogglePanel,
                p,
                t,
            )
            .label(panel_label),
        );
        root = root.child(header);
    }

    if !state.bot_found {
        return root.child(
            col().key("bcp-not-found").gap(6.0).child(text("Bot not found".to_owned(), t.strong, p.text)).child(text(
                "This Bot may have been deleted.".to_owned(),
                t.small,
                p.text2,
            )),
        );
    }

    if state.snapshot.is_none() && state.snapshot_loads == 0 {
        return root.child(el().key("bcp-loading").role("status").label("Loading chat").child(text(
            "Loading…".to_owned(),
            t.small,
            p.text2,
        )));
    }

    if state.snapshot.is_none() {
        if let Some(_failed) = &state.live_failed {
            let cb_retry = on_action.clone();
            return root.child(
                col()
                    .key("bcp-open-failed")
                    .role("alert")
                    .label("This chat didn’t open")
                    .gap(6.0)
                    .child(text("This chat didn’t open".to_owned(), t.strong, p.text))
                    .child(text(format!("Aiden couldn’t load {}’s chat.", state.bot_name), t.small, p.text2))
                    .child(button(
                        "bcp-retry-open",
                        "Try again",
                        Variant::Accent,
                        Size::Medium,
                        false,
                        cb_retry,
                        BotChatPaneAction::Reload,
                        p,
                        t,
                    )),
            );
        }
        return root.child(el().key("bcp-loading").role("status").label("Loading chat").child(text(
            "Loading…".to_owned(),
            t.small,
            p.text2,
        )));
    }

    let session = state.session_state();
    if matches!(session, BotSessionState::NeedsModel) {
        let cb_setup = on_action.clone();
        return root.child(
            col()
                .key("bcp-needs-model")
                .role("status")
                .gap(6.0)
                .child(text(BOT_NEEDS_MODEL_LABEL.to_owned(), t.strong, p.text))
                .child(text(format!("Set up an AI model so {} can reply.", state.bot_name), t.small, p.text2))
                .child(button(
                    "bcp-needs-model-setup",
                    "Set up",
                    Variant::Accent,
                    Size::Small,
                    false,
                    cb_setup,
                    BotChatPaneAction::OpenProviders,
                    p,
                    t,
                )),
        );
    }

    let mut needs_you_state = state.clone();
    needs_you_state.resolve_needs_you();
    let current_slot = needs_you_state.current_needs_you_key();
    let slot_position = state.needs_you_position();

    // Status announcement live region (always mounted).
    let status_activity = state.status_activity();
    let announced = status_activity.as_ref().map(|a| state.status_speech(a)).unwrap_or_default();
    root = root.child(
        el().key("bot-status-announcement")
            .role("status")
            .absolute(0.0, 0.0)
            .size(1.0, 1.0)
            .a11y_hidden()
            .child(text(announced, t.small, p.text)),
    );

    // ---- Transcript ---------------------------------------------------------------------
    let rows = state.transcript_rows();
    let shown_suggestion = shown_suggestion_id(state, &rows);
    let mut transcript = col()
        .key("bcp-transcript")
        .role("region")
        .label("Chat")
        .w_full()
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: true })
        .gap(6.0);
    if state.live_failed.is_some() && state.live_stale {
        let cb_retry = on_action.clone();
        transcript = transcript.child(
            row()
                .key("bcp-stale-alert")
                .role("alert")
                .gap(8.0)
                .items_center()
                .child(text(
                    format!("This is the last view of {}’s chat; Aiden couldn’t read the latest.", state.bot_name),
                    t.small,
                    p.text,
                ))
                .child(button(
                    "bcp-stale-retry",
                    "Try again",
                    Variant::Filled,
                    Size::Small,
                    false,
                    cb_retry,
                    BotChatPaneAction::Reload,
                    p,
                    t,
                )),
        );
    }
    for row_item in &rows {
        match row_item {
            BotTranscriptRow::User { id, text: body } => {
                transcript = transcript.child(message_actions(state, id, body, "You", &on_action, p, t));
            }
            BotTranscriptRow::HandoffResult { id, text, note, .. } => {
                let full = match note {
                    Some(note) => format!("{text}\n{note}"),
                    None => text.clone(),
                };
                transcript = transcript.child(message_actions(state, id, &full, "You", &on_action, p, t));
            }
            BotTranscriptRow::BotMessage { id, label, bot_name, text: body } => {
                transcript = transcript.child(
                    col()
                        .key(format!("bcp-bm-{id}"))
                        .gap(2.0)
                        .child(text(label.clone(), t.small, p.text2))
                        .child(message_actions(state, &format!("bm-{id}"), body, bot_name, &on_action, p, t)),
                );
            }
            BotTranscriptRow::BotMessageStatus { id, label, text: body } => {
                let mut node = col().key(format!("bcp-bms-{id}")).gap(2.0).child(el().role("note").child(text(
                    label.clone(),
                    t.small,
                    p.text2,
                )));
                if let Some(body) = body {
                    node = node.child(text(body.clone(), t.regular, p.text));
                }
                transcript = transcript.child(node);
            }
            BotTranscriptRow::Routine { id, label, text: body } => {
                transcript = transcript.child(
                    col()
                        .key(format!("bcp-routine-{id}"))
                        .gap(2.0)
                        .child(text(label.clone(), t.small, p.text2))
                        .child(message_actions(state, id, body, "You", &on_action, p, t)),
                );
            }
            BotTranscriptRow::Peer { id, direction, peer_name, message_kind, exchange_id } => {
                let kind = match message_kind {
                    crate::turns::BotPeerMessageKind::Result => "Exchange update",
                    crate::turns::BotPeerMessageKind::Fyi => "FYI",
                    crate::turns::BotPeerMessageKind::Request => "Request",
                    crate::turns::BotPeerMessageKind::Question => "Question",
                    crate::turns::BotPeerMessageKind::Status => "Status",
                };
                let dir = if direction == &crate::turns::BotPeerDirection::Sent { "to" } else { "from" };
                transcript = transcript.child(
                    row()
                        .key(format!("bcp-peer-{id}"))
                        .role("note")
                        .gap(8.0)
                        .items_center()
                        .child(text(format!("{kind} {dir} {peer_name}"), t.small, p.text2))
                        .child(button(
                            format!("bcp-peer-view-{id}"),
                            "View exchange",
                            Variant::Transparent,
                            Size::Small,
                            false,
                            on_action.clone(),
                            BotChatPaneAction::ViewExchange { exchange_id: exchange_id.clone() },
                            p,
                            t,
                        )),
                );
            }
            BotTranscriptRow::Assistant { id, text: body, .. } => {
                transcript = transcript.child(message_actions(state, id, body, &state.bot_name, &on_action, p, t));
            }
            BotTranscriptRow::Recap { id, steps, duration_ms, live } => {
                let (level, _) = state.chat_activity();
                let previous = state.recap_open.get(id).copied();
                let recap_state = BotActivityRecapState { choice: previous };
                let props = BotActivityRecapProps {
                    steps,
                    duration_ms: *duration_ms,
                    live: *live,
                    level,
                    mode: WorkDetailsMode::Standard,
                    retain_details: false,
                };
                let cb_recap = on_action.clone();
                let recap_id = id.clone();
                transcript = transcript.child(bot_activity_recap(
                    &props,
                    &recap_state,
                    move |s: &mut S, open: bool| {
                        cb_recap(s, BotChatPaneAction::ToggleRecap { id: recap_id.clone(), open });
                    },
                    p,
                    t,
                ));
            }
            BotTranscriptRow::Stopped { id } => {
                transcript = transcript.child(el().key(format!("bcp-stopped-{id}")).role("note").child(text(
                    "You stopped this reply.".to_owned(),
                    t.small,
                    p.text3,
                )));
            }
            BotTranscriptRow::Queued { id, submission_id, text: body } => {
                let removing = state.removing.contains(submission_id);
                let cb_rm = on_action.clone();
                let sid = submission_id.clone();
                let next_sid = state
                    .snapshot()
                    .and_then(|s| s.queued.iter().position(|q| &q.submission_id == submission_id))
                    .and_then(|idx| {
                        state.snapshot().and_then(|s| s.queued.get(idx + 1)).map(|q| q.submission_id.clone())
                    });
                let remove_btn = button_tx(
                    format!("bcp-queued-remove-{submission_id}"),
                    "Remove",
                    Variant::Transparent,
                    Size::Small,
                    removing,
                    move |s: &mut S, tx: &mut Tx| {
                        cb_rm(s, BotChatPaneAction::RemoveQueued { submission_id: sid.clone() });
                        match &next_sid {
                            Some(next) => tx.focus_when_shown(format!("bcp-queued-remove-{next}"), false),
                            None => tx.focus_when_shown("bcp-composer", false),
                        }
                    },
                    p,
                    t,
                )
                .label(format!("Remove queued message: {body}"));
                transcript = transcript.child(
                    row()
                        .key(format!("bcp-queued-{id}"))
                        .gap(8.0)
                        .items_center()
                        .child(text(body.clone(), t.small, p.text3))
                        .child(text("Queued".to_owned(), t.small, p.text3))
                        .child(remove_btn),
                );
            }
            BotTranscriptRow::File { id, path, operation } => {
                let name = file_base_name(path);
                let cb_open = on_action.clone();
                let pth = path.clone();
                let chip = button(
                    format!("bcp-file-{id}"),
                    name.clone(),
                    Variant::Filled,
                    Size::Medium,
                    false,
                    cb_open,
                    BotChatPaneAction::OpenFile { path: pth },
                    p,
                    t,
                )
                .label(format!("Open {name}"));
                let op = if operation == &crate::turns::BotFileOperation::Edited { "Edited" } else { "Created" };
                transcript = transcript.child(row().gap(4.0).child(chip).child(text(op.to_owned(), t.small, p.text2)));
            }
            BotTranscriptRow::Image { id, name, mime_type, size, data } => {
                let image_ref = BotSharedImageRef { bot_id: &state.bot_id, id, name, mime_type, size: *size, data };
                let resolved = hooks
                    .resolve_shared_image
                    .as_ref()
                    .and_then(|resolver| resolver(&image_ref))
                    .or_else(|| state.shared_images.get(id).cloned());
                if let Some(image) = resolved {
                    let mut picture = el()
                        .key(format!("bcp-image-{id}"))
                        .role("img")
                        .label(name.clone())
                        .squircle(aiden_theme::generated::RADII.card)
                        .pixels(image.pixels());
                    if let Some([w, h]) = image.size() {
                        let (w, h) = ((w as f32).max(1.0), (h as f32).max(1.0));
                        let scale = (320.0 / w).min(240.0 / h).min(1.0);
                        picture = picture.w(w * scale).h(h * scale);
                    }
                    let cb_preview = on_action.clone();
                    let action = BotChatPaneAction::PreviewImage {
                        id: id.clone(),
                        name: name.clone(),
                        mime_type: mime_type.clone(),
                        data: data.clone(),
                    };
                    let trigger = row()
                        .key(format!("bcp-image-preview-{id}"))
                        .role("button")
                        .label(format!("Preview {name}"))
                        .focusable(true)
                        .press_on_return()
                        .on_press(move |s: &mut S| cb_preview(s, action.clone()))
                        .child(picture);
                    transcript = transcript.child(trigger);
                } else if data.is_empty() {
                    let icon = rune::icon(&aiden_icons::lucide::IMAGE, 16.0).color(p.text2);
                    transcript = transcript.child(
                        row()
                            .key(format!("bcp-image-{id}"))
                            .role("img")
                            .label(name.clone())
                            .items_center()
                            .gap(6.0)
                            .child(icon)
                            .child(text(format!("Image: {name}"), t.small, p.text2)),
                    );
                } else {
                    let icon = rune::icon(&aiden_icons::lucide::IMAGE, 16.0).color(p.text2);
                    let cb_preview = on_action.clone();
                    let action = BotChatPaneAction::PreviewImage {
                        id: id.clone(),
                        name: name.clone(),
                        mime_type: mime_type.clone(),
                        data: data.clone(),
                    };
                    let tile = row()
                        .key(format!("bcp-image-{id}"))
                        .role("img")
                        .label(name.clone())
                        .items_center()
                        .gap(6.0)
                        .child(icon)
                        .child(text(name.clone(), t.small, p.text2));
                    let trigger = row()
                        .key(format!("bcp-image-preview-{id}"))
                        .role("button")
                        .label(format!("Preview {name}"))
                        .focusable(true)
                        .press_on_return()
                        .on_press(move |s: &mut S| cb_preview(s, action.clone()))
                        .child(tile);
                    transcript = transcript.child(trigger);
                }
            }
            BotTranscriptRow::Notice { id, notice } => {
                let message = if notice == &crate::turns::BotNoticeKind::SessionReset {
                    "This conversation was reset."
                } else {
                    BOT_INTERRUPTED_TEXT
                };
                transcript = transcript.child(el().key(format!("bcp-notice-{id}")).role("note").child(text(
                    message.to_owned(),
                    t.small,
                    p.text3,
                )));
            }
            BotTranscriptRow::Connect { id, card } => {
                transcript = transcript.child(connect_card(id, card, state.connect_busy.is_some(), &on_action, p, t));
            }
            BotTranscriptRow::Failed { id, retry_text, error_message } => {
                let retryable = retry_text.is_some();
                let mut children: Vec<El> = vec![text(BOT_FAILED_TURN_TEXT.to_owned(), t.strong, p.text)];
                if let Some(msg) = error_message {
                    children.push(text(msg.clone(), t.small, p.text2));
                }
                if retryable {
                    let cb_retry = on_action.clone();
                    let fid = id.clone();
                    children.push(button(
                        format!("bcp-retry-{id}"),
                        "Retry",
                        Variant::Filled,
                        Size::Small,
                        state.retrying,
                        cb_retry,
                        BotChatPaneAction::Retry { failed_id: fid },
                        p,
                        t,
                    ));
                }
                transcript = transcript.child(card_group(
                    format!("bcp-failed-{id}"),
                    format!("{} couldn’t finish a reply", state.bot_name),
                    children,
                    p,
                    t,
                ));
            }
            BotTranscriptRow::MemoryUpdate { id } => {
                let cb_mem = on_action.clone();
                transcript = transcript.child(
                    row().key(format!("bcp-memory-{id}")).items_center().gap(6.0).child(
                        button(
                            format!("bcp-memory-open-{id}"),
                            "Memory updated",
                            Variant::Transparent,
                            Size::Small,
                            false,
                            cb_mem,
                            BotChatPaneAction::OpenMemory,
                            p,
                            t,
                        )
                        .label("Memory updated. Open Memory"),
                    ),
                );
            }
            BotTranscriptRow::RoutineProposal { id, proposal, status, routine_id, superseded_by } => {
                transcript = transcript.child(routine_proposal_view(
                    state,
                    id,
                    id,
                    proposal,
                    status,
                    routine_id.as_deref(),
                    superseded_by.as_deref(),
                    shown_suggestion.as_deref(),
                    &on_action,
                    p,
                    t,
                ));
            }
            BotTranscriptRow::SkillProposal { id, proposal, status } => {
                transcript = transcript.child(skill_proposal_view(
                    state,
                    id,
                    id,
                    proposal,
                    status,
                    shown_suggestion.as_deref(),
                    &on_action,
                    p,
                    t,
                ));
            }
            BotTranscriptRow::LessonProposal { id, lesson, status } => {
                let text_lines = lesson.get("lesson").and_then(Value::as_str).unwrap_or("");
                if status == "pending" && shown_suggestion.as_deref() != Some(id) {
                    let cb_show = on_action.clone();
                    let sid = id.clone();
                    transcript = transcript.child(
                        row()
                            .key(format!("bcp-folded-{id}"))
                            .gap(6.0)
                            .items_center()
                            .child(text(format!("Waiting: Lesson: {text_lines}"), t.small, p.text2))
                            .child(button(
                                format!("bcp-show-{id}"),
                                "Show",
                                Variant::Transparent,
                                Size::Small,
                                false,
                                cb_show,
                                BotChatPaneAction::ShowSuggestion { id: sid },
                                p,
                                t,
                            )),
                    );
                } else {
                    transcript = transcript.child(lesson_card(state, id, lesson, status, &on_action, p, t));
                }
            }
            BotTranscriptRow::LessonLearned { id, lesson, status } => {
                let line = format!("Learned: {}", json_str(lesson, "lesson").unwrap_or_default());
                let card = BotCard::Learned { lesson_id: json_str(lesson, "lessonId").unwrap_or_default() };
                let undone = status == "retired";
                transcript = transcript.child(undo_line(state, id, &line, undone, card, &on_action, p, t));
            }
            BotTranscriptRow::MemoryTidy { id, change_id } => {
                if let Some(change_id) = change_id {
                    let card = BotCard::MemoryTidy { change_id: change_id.clone() };
                    transcript = transcript.child(undo_line(state, id, "Tidied memory", false, card, &on_action, p, t));
                }
            }
            BotTranscriptRow::SettingsChange { id, change, status } => {
                transcript = transcript.child(settings_receipt(state, id, change, status, &on_action, p, t));
            }
            BotTranscriptRow::WakeUp { id, wake_up_id, fire_at } => {
                transcript = transcript.child(wake_up_row(state, id, wake_up_id, *fire_at, &on_action, p, t));
            }
            BotTranscriptRow::RoutinesSkipped { id, routines, .. } => {
                let count = routines.len();
                let title = format!("{count} {} skipped while paused", if count == 1 { "routine" } else { "routines" });
                let mut group = col().key(format!("bcp-routines-skipped-{id}")).role("group").label(title).gap(2.0);
                for routine in routines {
                    group = group.child(skipped_routine_row(state, id, routine, &on_action, p, t));
                }
                transcript = transcript.child(group);
            }
        }
    }

    // Pending sends (echoes) after the transcript.
    for send in state.shown_sends() {
        if send.queued {
            transcript = transcript.child(
                row()
                    .key(format!("bcp-pending-queued-{}", send.request_id))
                    .gap(8.0)
                    .items_center()
                    .child(text(send.text.clone(), t.small, p.text3))
                    .child(text("Queued".to_owned(), t.small, p.text3)),
            );
        } else {
            let id = format!("pending-{}", send.request_id);
            let node = message_actions(state, &id, &send.text, "You", &on_action, p, t);
            transcript = transcript.child(el().key(format!("bcp-pending-send-{}", send.request_id)).child(node));
        }
    }
    if state.scroll_height > state.scroll_viewport && !state.scroll_follow {
        let cb_scroll = on_action.clone();
        transcript = transcript.child(button(
            "bcp-scroll-to-bottom",
            "Scroll to bottom",
            Variant::Filled,
            Size::Small,
            false,
            cb_scroll,
            BotChatPaneAction::ScrollToBottom,
            p,
            t,
        ));
    }
    root = root.child(transcript);

    // ---- Status line --------------------------------------------------------------------
    if let Some(activity) = &status_activity {
        let speech = state.status_speech(activity);
        let word = activity_word(&activity.phase, activity.app.as_deref(), state.wording);
        let detail = if state.wording == crate::chat_pane::BotActivityWording::Follows && word != "Thinking" {
            activity.step.as_ref().and_then(|s| s.detail.clone())
        } else {
            None
        };
        let elapsed = elapsed_label(activity.started_at, state.now_ms);
        let mut line = row().key("bcp-status-line").role("group").label(speech).gap(6.0).items_center();
        let mut visible = word.clone();
        if let Some(detail) = detail {
            visible.push_str(&format!(" · {detail}"));
        }
        if let Some(elapsed) = elapsed {
            visible.push_str(&format!(" · {elapsed}"));
        }
        line = line.child(text(visible, t.small, p.text2));
        root = root.child(line);
        if let Some(note) = still_going_text(&activity.phase, activity.started_at, state.last_progress_at, state.now_ms)
        {
            root = root.child(el().key("bcp-still-going").role("note").child(text(note.to_owned(), t.small, p.text3)));
        }
    }

    // ---- Status slot card ----------------------------------------------------------------
    if let Some(kind) = state.status_card() {
        match kind {
            BotStatusKind::SpendingReached | BotStatusKind::SpendingNearing => {
                if let Some(notice) = state.spending_notice() {
                    if kind == BotStatusKind::SpendingNearing {
                        root = root.child(text(notice.title, t.small, p.text2));
                    } else {
                        let cb_limits = on_action.clone();
                        let cb_allow = on_action.clone();
                        let mut children: Vec<El> = vec![
                            text(notice.title.clone(), t.strong, p.text),
                            text(notice.body.clone(), t.small, p.text2),
                        ];
                        let change = button(
                            "bcp-spending-limits",
                            "Change limits",
                            Variant::Transparent,
                            Size::Small,
                            false,
                            cb_limits,
                            BotChatPaneAction::OpenLimits,
                            p,
                            t,
                        );
                        let allow = button(
                            "bcp-spending-allow-more",
                            notice.allow_more_label.clone(),
                            Variant::Filled,
                            Size::Small,
                            state.allow_more_in_flight,
                            cb_allow,
                            BotChatPaneAction::AllowMore,
                            p,
                            t,
                        );
                        children.push(row().gap(8.0).child(change).child(allow));
                        root = root.child(
                            col()
                                .key("bcp-spending-card")
                                .role("alert")
                                .label("Spending limit reached")
                                .gap(6.0)
                                .children(children),
                        );
                    }
                }
            }
            BotStatusKind::Paused => {
                let cb_resume = on_action.clone();
                let title = format!("{} is paused.", state.bot_name);
                let resume = button(
                    "bcp-paused-resume",
                    "Resume",
                    Variant::Accent,
                    Size::Small,
                    false,
                    cb_resume,
                    BotChatPaneAction::UnpauseBot,
                    p,
                    t,
                );
                root = root.child(card_group(
                    "bcp-paused-card",
                    title.clone(),
                    vec![
                        text(title.clone(), t.strong, p.text),
                        text(
                            format!("{} won’t reply or run routines until you resume it.", state.bot_name),
                            t.small,
                            p.text2,
                        ),
                        resume,
                    ],
                    p,
                    t,
                ));
            }
            BotStatusKind::SavedResume => {
                root = root.child(saved_resume_callout(state, &on_action, p, t));
            }
            BotStatusKind::Interrupted => {
                root = root.child(interrupted_card(state, &session, &on_action, p, t));
            }
            BotStatusKind::ModelError => {
                if let BotSessionState::ModelError { message } = &session {
                    let cb_providers = on_action.clone();
                    let cb_model = on_action.clone();
                    let label = format!("{} can’t reach its AI model", state.bot_name);
                    let open_providers = button(
                        "bcp-model-providers",
                        "Open Providers",
                        Variant::Transparent,
                        Size::Small,
                        false,
                        cb_providers,
                        BotChatPaneAction::OpenProviders,
                        p,
                        t,
                    );
                    let choose = button(
                        "bcp-model-choose",
                        "Choose a model",
                        Variant::Filled,
                        Size::Small,
                        false,
                        cb_model,
                        BotChatPaneAction::OpenBotSettings,
                        p,
                        t,
                    );
                    root = root.child(
                        col()
                            .key("bcp-model-error")
                            .role("alert")
                            .label(label.clone())
                            .gap(6.0)
                            .padding(12.0)
                            .radius(12.0)
                            .fill(p.popover)
                            .child(text(label, t.strong, p.text))
                            .child(text(message.clone(), t.small, p.text2))
                            .child(row().gap(8.0).child(open_providers).child(choose)),
                    );
                }
            }
            BotStatusKind::Plan => {
                if let Some(plan) = state.plan() {
                    let active = plan.status == "active";
                    root = root.child(plan_card(state, plan, active, &on_action, p, t));
                }
            }
            BotStatusKind::UsageLimit => {
                if let Some(wait) = &state.usage_limit {
                    root = root.child(usage_limit_card(state, wait, &on_action, p, t));
                }
            }
        }
    }
    if let Some(err) = &state.resume_journal_error {
        root = root.child(el().key("bcp-resume-error").role("alert").child(text(
            err.clone(),
            t.small,
            p.status(Tone::Red).ink,
        )));
    }
    if !state.saved_resumes.is_empty() && state.status_card() == Some(BotStatusKind::Interrupted) {
        // A saved Resume belongs to the interrupted turn, so it shows with that card too.
        root = root.child(saved_resume_callout(state, &on_action, p, t));
    }

    // ---- Cost consent dialog --------------------------------------------------------------
    if state.cost_consent.is_some() {
        let cb_cancel = on_action.clone();
        let cb_confirm = on_action.clone();
        let cancel = button(
            "bcp-cost-cancel",
            "Cancel",
            Variant::Transparent,
            Size::Small,
            false,
            cb_cancel,
            BotChatPaneAction::CancelCostConsent,
            p,
            t,
        );
        let confirm = button(
            "bcp-cost-confirm",
            "Resume",
            Variant::Accent,
            Size::Small,
            false,
            cb_confirm,
            BotChatPaneAction::ConfirmCostConsent,
            p,
            t,
        );
        root = root.child(
            col()
                .key("bcp-cost-consent")
                .role("alertdialog")
                .label(format!("Resume {} with an unconfirmed charge?", state.bot_name))
                .gap(8.0)
                .padding(12.0)
                .radius(12.0)
                .fill(p.popover)
                .child(text(format!("Resume {} with an unconfirmed charge?", state.bot_name), t.strong, p.text))
                .child(text(BOT_UNKNOWN_COST_CONFIRMATION.to_owned(), t.small, p.text2))
                .child(row().gap(8.0).child(cancel).child(confirm)),
        );
    }

    // ---- Needs-you slot -------------------------------------------------------------------
    let mut footer = col().key("needs-you-footer").gap(6.0);
    footer = footer.child(
        el().key("needs-you-announcement").role("status").absolute(0.0, 0.0).size(1.0, 1.0).a11y_hidden().child(text(
            needs_you_state.needs_you_announcement.clone(),
            t.small,
            p.text,
        )),
    );
    if let Some((index, count)) = slot_position {
        let cb_prev = on_action.clone();
        let cb_next = on_action.clone();
        let prev = button(
            "needs-you-previous",
            "Previous",
            Variant::Transparent,
            Size::Small,
            false,
            cb_prev,
            BotChatPaneAction::NeedsYouPrevious,
            p,
            t,
        );
        let next = button(
            "needs-you-next",
            "Next",
            Variant::Transparent,
            Size::Small,
            false,
            cb_next,
            BotChatPaneAction::NeedsYouNext,
            p,
            t,
        );
        footer = footer.child(
            row()
                .key("needs-you-header")
                .role("navigation")
                .label("Needs you")
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(text(format!("Needs you · {} of {count}", index + 1), t.small, p.text2))
                .child(row().gap(4.0).child(prev).child(next)),
        );
    }
    if let Some(current) = &current_slot {
        let mut slot_body = col().key("needs-you-slot").gap(6.0);
        if let Some(rest) = current.strip_prefix("handoff:")
            && let Some(h) = state.handoff().filter(|h| h.wait_id == rest)
        {
            slot_body = slot_body.child(handoff_card(state, h, true, &on_action, p, t));
        } else if current.starts_with("approval:") {
            let key = current.clone();
            if let Some(group) = state
                .approval_groups()
                .into_iter()
                .find(|g| g.first().is_some_and(|first| format!("approval:{}", bot_approval_group_key(first)) == key))
            {
                slot_body = slot_body.child(approval_card(state, &group, hooks, &on_action, p, t));
            }
        } else if current.starts_with("access:") {
            if let Some(acc) = state.access_request() {
                slot_body = slot_body.child(access_card(state, acc, &on_action, p, t));
            }
        } else if current.starts_with("plan:") {
            if let Some(plan) = state.pending_plan() {
                slot_body = slot_body.child(plan_card(state, plan, false, &on_action, p, t));
            }
        } else if let Some(issue_id) = current.strip_prefix("issue:") {
            if let Some(issue) = state.open_issue(issue_id) {
                slot_body = slot_body.child(issue_card(state, issue_id, issue, &on_action, p, t));
            }
        } else if let Some(change_id) = current.strip_prefix("change:")
            && let Some(change) = state.held_change(change_id)
        {
            slot_body = slot_body.child(held_settings_card(state, change_id, change, &on_action, p, t));
        }
        footer = footer.child(slot_body);
    } else if let Some(status) = &state.approval_status {
        let status_line =
            el().key("bcp-approval-status").role("status").child(text(status.label().to_owned(), t.small, p.text2));
        footer = footer.child(col().key("needs-you-slot").child(status_line));
    }

    // ---- Question composer or Composer ----------------------------------------------------
    let question_on_show = state.question().is_some() && state.question_on_show();
    if question_on_show {
        if let Some(question) = state.question()
            && let Some(q) = state.current_question()
        {
            let mut qcard = col().key("bcp-question-card").gap(6.0);
            let last = state.question_index + 1 >= question.questions.len();
            if question.questions.len() > 1 {
                let place = format!("{} of {}", state.question_index + 1, question.questions.len());
                qcard = qcard.child(text(place, t.small, p.text3));
            }
            qcard = qcard.child(el().key("bcp-question-title").role("heading").label(q.question.clone()).child(text(
                q.question.clone(),
                t.strong,
                p.text,
            )));
            for option in &q.options {
                let selected = !state.question_custom_open
                    && if q.multi_select {
                        state.question_selected.contains(&option.label)
                    } else {
                        state.question_choice.as_deref() == Some(option.label.as_str())
                    };
                let cb_opt = on_action.clone();
                let label = match &option.description {
                    Some(desc) => format!("{} {desc}", option.label),
                    None => option.label.clone(),
                };
                let opt_label = option.label.clone();
                let opt = button_tx(
                    format!("bcp-question-option-{}", option.label),
                    option.label.clone(),
                    if selected { Variant::Accent } else { Variant::Muted },
                    Size::Small,
                    state.question_answering,
                    move |s: &mut S, _tx: &mut Tx| {
                        cb_opt(s, BotChatPaneAction::SelectQuestionOption { label: opt_label.clone() });
                    },
                    p,
                    t,
                )
                .label(label)
                .checked(selected);
                qcard = qcard.child(opt);
            }
            let cb_custom = on_action.clone();
            qcard = qcard.child(button(
                "bcp-question-custom-toggle",
                "Type your own answer",
                Variant::Transparent,
                Size::Small,
                state.question_answering,
                cb_custom,
                BotChatPaneAction::ToggleQuestionCustom,
                p,
                t,
            ));
            if state.question_custom_open {
                let cb_text = on_text.clone();
                let input = text_input(&edits.question_custom, t.regular)
                    .key("bcp-question-custom")
                    .label(format!("Custom answer for {}", q.question))
                    .color(p.text)
                    .on_edit(edit_access(move |s: &mut S| &mut edits_access(s).question_custom))
                    .on_input_change(move |s: &mut S, _tx| {
                        let value = edits_access(s).question_custom.text.clone();
                        cb_text(s, BotPaneText::QuestionCustom(value));
                    });
                qcard = qcard.child(input);
            }
            let can_submit = state.question_answer().is_some();
            let cb_submit = on_action.clone();
            qcard = qcard.child(button(
                "bcp-question-submit",
                if last { "Submit" } else { "Next" },
                Variant::Accent,
                Size::Small,
                !can_submit || state.question_answering,
                cb_submit,
                BotChatPaneAction::SubmitQuestion,
                p,
                t,
            ));
            footer = footer.child(qcard);
            let cb_stop = on_action.clone();
            footer = footer.child(button(
                "bcp-question-stop",
                "Stop",
                Variant::Filled,
                Size::Small,
                false,
                cb_stop,
                BotChatPaneAction::Stop,
                p,
                t,
            ));
        }
    } else {
        if let Some(msg) = state.composer_readiness_message()
            && state.composer_blocked()
        {
            footer = footer.child(status_text("bcp-composer-readiness", &msg, p, t));
        }
        // Composer text field.
        let placeholder = state.composer_placeholder();
        let cb_text = on_text.clone();
        let blocked = state.composer_blocked();
        let running = state.is_running();
        let has_handoff = state.handoff().is_some();
        let cb_enter = on_action.clone();
        let cb_escape = on_action.clone();
        let cb_shortcut = on_action.clone();
        // Without a card to answer, ⌘↩ and ⌘⌫ stay the message box's own keys.
        let shortcut_offered = state.approval_shortcut_offered();
        let mode = state.busy_mode;
        let input = text_input(&edits.composer, t.regular)
            .key("bcp-composer")
            .role("textbox")
            .label(placeholder.clone())
            .placeholder(placeholder, p.text2)
            .color(p.text)
            .on_edit(edit_access(move |s: &mut S| &mut edits_access(s).composer))
            .on_input_change(move |s: &mut S, _tx| {
                let value = edits_access(s).composer.text.clone();
                cb_text(s, BotPaneText::Composer(value));
            })
            .on_key_preview(move |s: &mut S, ev: &KeyEvent, _tx: &mut Tx| {
                if let Some(on_key) = &composer_key
                    && on_key(s, ev, _tx)
                {
                    return true;
                }
                if shortcut_offered && (ev.mods.cmd || ev.mods.ctrl) && !ev.mods.alt && !ev.mods.shift {
                    match ev.key {
                        Key::Enter => {
                            cb_shortcut(s, BotChatPaneAction::ApprovalShortcutAllow);
                            return true;
                        }
                        Key::Backspace => {
                            cb_shortcut(s, BotChatPaneAction::ApprovalShortcutDeny);
                            return true;
                        }
                        _ => {}
                    }
                }
                false
            })
            .on_submit(move |s: &mut S, _tx: &mut Tx| {
                if blocked {
                    return;
                }
                let action = if has_handoff {
                    BotChatPaneAction::Send
                } else if running {
                    match mode {
                        BusySendMode::Steer => BotChatPaneAction::Steer,
                        BusySendMode::Queue => BotChatPaneAction::Queue,
                    }
                } else {
                    BotChatPaneAction::Send
                };
                cb_enter(s, action);
            })
            .on_key(move |s: &mut S, ev: &KeyEvent, _tx: &mut Tx| {
                if ev.key == Key::Escape {
                    let empty = edits_access(s).composer.text.is_empty();
                    if empty && running {
                        cb_escape(s, BotChatPaneAction::Stop);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            });
        if let Some(palette) = composer_palette {
            footer = footer.child(palette);
        }
        let mut composer_card = col()
            .key("bcp-composer-card")
            .w_full()
            .min_w(0.0)
            .radius(aiden_theme::generated::RADII.card)
            .fill(p.input)
            .border(1.0, p.border_field)
            .px(12.0)
            .py(10.0)
            .gap(8.0)
            .child(input.w_full().min_w(0.0));
        if state.attached_photos > 0 || !state.attachments.is_empty() {
            let count = state.attached_photos.max(state.attachments.len());
            let label = if count == 1 {
                "1 attachment is ready.".to_owned()
            } else {
                format!("{count} attachments are ready.")
            };
            let mut strip = col().key("bcp-attachments").gap(4.0).child(text(label, t.small, p.text2));
            if !state.attachments.is_empty() {
                let mut chips =
                    row().key("bcp-attachment-chips").w_full().min_w(0.0).flex_wrap().gap(6.0).items_center();
                for att in &state.attachments {
                    let cb_remove = on_action.clone();
                    let att_id = att.id.clone();
                    let remove_label = format!("Remove {}", att.name);
                    let remove_btn =
                        Button::<S>::new(format!("bcp-attachment-remove-{}", att.id), remove_label.clone())
                            .aria_label(remove_label)
                            .icon(&aiden_icons::lucide::X)
                            .icon_only()
                            .size(Size::Small)
                            .variant(Variant::Transparent)
                            .on_press(move |s: &mut S, _tx: &mut Tx| {
                                cb_remove(s, BotChatPaneAction::RemoveAttachment { id: att_id.clone() });
                            })
                            .build(p, t);
                    chips = chips.child(
                        row()
                            .key(format!("bcp-attachment-{}", att.id))
                            .items_center()
                            .gap(4.0)
                            .child(text(att.name.clone(), t.small, p.text))
                            .child(remove_btn),
                    );
                }
                strip = strip.child(chips);
            }
            composer_card = composer_card.child(strip);
        }
        let mut actions = row().key("bcp-composer-actions").gap(6.0).items_center();
        if running && !has_handoff {
            let label = match state.busy_mode {
                BusySendMode::Steer => "Steer response",
                BusySendMode::Queue => "Queue message",
            };
            let press_label = match state.busy_mode {
                BusySendMode::Steer => "Steer",
                BusySendMode::Queue => "Queue",
            };
            let cb_busy = on_action.clone();
            let mode = state.busy_mode;
            let send_disabled = state.draft.trim().is_empty() && state.attached_photos == 0;
            let busy_btn = Button::<S>::new("bcp-busy-send", press_label)
                .aria_label(label)
                .variant(Variant::Accent)
                .size(Size::Small)
                .disabled(send_disabled)
                .on_press(move |s: &mut S, _tx: &mut Tx| {
                    cb_busy(
                        s,
                        match mode {
                            BusySendMode::Steer => BotChatPaneAction::Steer,
                            BusySendMode::Queue => BotChatPaneAction::Queue,
                        },
                    );
                })
                .build(p, t);
            let cb_ctx = on_action.clone();
            let busy_btn = busy_btn.on_secondary_press(move |s: &mut S, _press, _tx: &mut Tx| {
                cb_ctx(s, BotChatPaneAction::ToggleBusyMenu);
            });
            actions = actions.child(busy_btn);
            let cb_choose = on_action.clone();
            actions = actions.child(
                Button::<S>::new("bcp-busy-choose", "Choose message action")
                    .aria_label("Choose message action")
                    .icon(&aiden_icons::lucide::CHEVRON_DOWN)
                    .icon_only()
                    .size(Size::Small)
                    .variant(Variant::Accent)
                    .on_press(move |s: &mut S, _tx: &mut Tx| cb_choose(s, BotChatPaneAction::ToggleBusyMenu))
                    .build(p, t),
            );
            if state.busy_menu_open {
                let cb_steer = on_action.clone();
                let cb_queue = on_action.clone();
                let steer = el()
                    .key("bcp-busy-menu-steer")
                    .role("menuitemradio")
                    .label("Steer Add guidance without stopping")
                    .checked(state.busy_mode == BusySendMode::Steer)
                    .focusable(true)
                    .on_press(move |s: &mut S| {
                        cb_steer(s, BotChatPaneAction::ChooseBusyMode { mode: BusySendMode::Steer })
                    })
                    .child(text("Steer Add guidance without stopping".to_owned(), t.small, p.text));
                let queue = el()
                    .key("bcp-busy-menu-queue")
                    .role("menuitemradio")
                    .label("Queue Run after this response")
                    .checked(state.busy_mode == BusySendMode::Queue)
                    .focusable(true)
                    .on_press(move |s: &mut S| {
                        cb_queue(s, BotChatPaneAction::ChooseBusyMode { mode: BusySendMode::Queue })
                    })
                    .child(text("Queue Run after this response".to_owned(), t.small, p.text));
                actions = actions.child(col().key("bcp-busy-menu").role("menu").child(steer).child(queue));
            }
            let cb_stop = on_action.clone();
            actions = actions.child(
                Button::<S>::new("bcp-stop-generating", "Stop")
                    .aria_label("Stop generating")
                    .icon(&aiden_icons::lucide::SQUARE)
                    .icon_only()
                    .size(Size::Small)
                    .variant(Variant::Filled)
                    .on_press(move |s: &mut S, _tx: &mut Tx| cb_stop(s, BotChatPaneAction::Stop))
                    .build(p, t),
            );
        } else {
            let cb_attach = on_action.clone();
            actions = actions.child(
                Button::<S>::new("bcp-attach", "Attach files or images")
                    .aria_label("Attach files or images")
                    .icon(&aiden_icons::lucide::PAPERCLIP)
                    .icon_only()
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .disabled(blocked)
                    .on_press(move |s: &mut S, _tx: &mut Tx| cb_attach(s, BotChatPaneAction::OpenAttachmentPicker))
                    .build(p, t),
            );
            let cb_voice = on_action.clone();
            let (voice_label, voice_variant, voice_disabled) = match state.voice_state {
                BotVoiceInputState::Idle => ("Start voice input", Variant::Transparent, blocked),
                BotVoiceInputState::Recording => ("Stop voice input", Variant::Accent, blocked),
                BotVoiceInputState::Transcribing => ("Transcribing voice…", Variant::Filled, true),
            };
            actions = actions.child(
                Button::<S>::new("bcp-voice", voice_label)
                    .aria_label(voice_label)
                    .icon(&aiden_icons::lucide::MIC)
                    .icon_only()
                    .size(Size::Small)
                    .variant(voice_variant)
                    .disabled(voice_disabled)
                    .on_press(move |s: &mut S, _tx: &mut Tx| cb_voice(s, BotChatPaneAction::ToggleVoiceInput))
                    .build(p, t),
            );
            let cb_send = on_action.clone();
            let disabled = blocked;
            actions = actions.child(button(
                "bcp-send",
                "Send message",
                Variant::Accent,
                Size::Small,
                disabled,
                cb_send,
                BotChatPaneAction::Send,
                p,
                t,
            ));
        }
        composer_card = composer_card.child(actions);
        footer = footer.child(composer_card);
    }

    if state.handoff().is_some() && !question_on_show && state.is_running() {
        let cb_stop = on_action.clone();
        footer = footer.child(button(
            "bcp-handoff-stop",
            "Stop",
            Variant::Filled,
            Size::Small,
            false,
            cb_stop,
            BotChatPaneAction::Stop,
            p,
            t,
        ));
    }
    root = root.child(footer);

    // ---- Toasts ---------------------------------------------------------------------------
    if !state.toasts.is_empty() {
        let mut stack = col().key("bcp-toasts").gap(4.0);
        for (i, toast) in state.toasts.iter().enumerate() {
            let mut item = row().key(format!("bcp-toast-{i}")).gap(8.0).items_center();
            item =
                item.child(el().key(format!("bcp-toast-text-{i}")).child(text(toast.message.clone(), t.small, p.text)));
            if toast.action_label.as_deref() == Some("Manage") {
                let cb_manage = on_action.clone();
                item = item.child(button(
                    format!("bcp-toast-action-{i}"),
                    "Manage",
                    Variant::Transparent,
                    Size::Small,
                    false,
                    cb_manage,
                    BotChatPaneAction::OpenApprovalsSettings,
                    p,
                    t,
                ));
            }
            stack = stack.child(item);
        }
        root = root.child(stack);
    }

    root
}

/// `BotUsageLimitCard`: when the waiting reply tries again, and Retry now.
fn usage_limit_card<S: 'static>(
    state: &BotChatPaneState,
    wait: &BotUsageLimitWait,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let name = &state.bot_name;
    let provider = Some(wait.provider_label.trim()).filter(|label| !label.is_empty()).unwrap_or("the provider");
    let trying = wait.trying || wait.next_try_at <= state.now_ms;
    let mut children = Vec::new();
    if trying {
        children.push(text(format!("Trying {provider} again…"), t.strong, p.text));
    } else {
        children.push(text(format!("Waiting for {provider}’s usage limit"), t.strong, p.text));
        let line =
            format!("Next try {}. {name} keeps the same model and carries on when the limit clears.", wait.next_try);
        children.push(text(line, t.small, p.text2));
        let retry = BotChatPaneAction::RetryUsageLimit;
        children.push(button(
            "bcp-usage-limit-retry",
            "Retry now",
            Variant::Transparent,
            Size::Small,
            false,
            cb.clone(),
            retry,
            p,
            t,
        ));
    }
    card_group("bcp-usage-limit", format!("{name} is waiting for a usage limit"), children, p, t)
}

/// A quiet receipt line with at most one action.
fn receipt_row(key: String, line: String, action: Option<El>, p: &Pal, t: &Type) -> El {
    row().key(key).gap(6.0).items_center().child(text(line, t.small, p.text2)).children(action)
}

#[allow(clippy::too_many_arguments, reason = "view helper mirroring the React component props")]
fn card_button<S: 'static>(
    key: String,
    label: &str,
    variant: Variant,
    disabled: bool,
    card: &BotCard,
    decision: &str,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let action = BotChatPaneAction::AnswerCard { card: card.clone(), decision: decision.to_owned() };
    button(key, label, variant, Size::Small, disabled, cb.clone(), action, p, t)
}

/// `LearnedLine`: "Learned: … · Undo" or "Tidied memory · Undo".
#[allow(clippy::too_many_arguments, reason = "view helper mirroring the React component props")]
fn undo_line<S: 'static>(
    state: &BotChatPaneState,
    id: &str,
    line: &str,
    undone: bool,
    card: BotCard,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let undone = undone || state.card_receipt(&card).is_some();
    let shown = if undone { format!("{line} (undone)") } else { line.to_owned() };
    let busy = state.card_busy(&card).is_some();
    let undo = (!undone)
        .then(|| card_button(format!("bcp-undo-{id}"), "Undo", Variant::Transparent, busy, &card, "undo", cb, p, t));
    receipt_row(format!("bcp-learned-{id}"), shown, undo, p, t)
}

/// `LessonProposalCard`.
fn lesson_card<S: 'static>(
    state: &BotChatPaneState,
    id: &str,
    lesson: &Value,
    status: &str,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let words = json_str(lesson, "lesson").unwrap_or_default();
    let card = BotCard::Lesson { lesson_id: json_str(lesson, "lessonId").unwrap_or_default() };
    match if status == "pending" { state.card_receipt(&card).unwrap_or(status) } else { status } {
        "pending" => {}
        "active" => {
            return receipt_row(format!("bcp-lesson-{id}"), format!("Added lesson: {words}"), None, p, t);
        }
        _ => return receipt_row(format!("bcp-lesson-{id}"), format!("Not added: {words}"), None, p, t),
    }
    let title = match json_str(lesson, "routineName") {
        Some(name) if !name.is_empty() => format!("I learned something about {name}"),
        _ => "I learned something".to_owned(),
    };
    let busy = state.card_busy(&card).is_some();
    let mut children = vec![text(title, t.strong, p.text), text(words.clone(), t.small, p.text)];
    if let Some(runs) = lesson.get("runs").and_then(Value::as_u64).filter(|runs| *runs > 0) {
        let line = format!("Based on {runs} recent run{}", if runs == 1 { "" } else { "s" });
        children.push(text(line, t.small, p.text2));
    }
    let not_now = card_button(
        format!("bcp-lesson-not-now-{id}"),
        "Not now",
        Variant::Transparent,
        busy,
        &card,
        "dismiss",
        cb,
        p,
        t,
    );
    let add = card_button(format!("bcp-lesson-add-{id}"), "Add", Variant::Accent, busy, &card, "keep", cb, p, t);
    children.push(row().gap(8.0).child(not_now).child(add));
    card_group(format!("bcp-lesson-{id}"), format!("Lesson: {words}"), children, p, t)
}

fn string_list(value: &Value, key: &str) -> Vec<String> {
    let items = value.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    items.iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

/// `SettingsChangeReceipt`: "Settings updated · … · Undo".
fn settings_receipt<S: 'static>(
    state: &BotChatPaneState,
    id: &str,
    change: &Value,
    status: &str,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let card = BotCard::Settings { change_id: json_str(change, "changeId").unwrap_or_else(|| id.to_owned()) };
    let applied_here = json_str(change, "mode").as_deref() == Some("applied");
    let settled = match status {
        "pending" if !applied_here => "applied",
        "pending" => state.card_receipt(&card).unwrap_or("pending"),
        settled => settled,
    };
    let only_instructions = string_list(change, "fields") == ["instructions"];
    let label = if only_instructions { "Instructions updated" } else { "Settings updated" };
    let mut line = label.to_owned();
    if !only_instructions {
        line.push_str(&format!(" · {}", string_list(change, "lines").join(", ")));
    }
    match settled {
        "restored" => line.push_str(" · Restored"),
        "undo_refused" => line.push_str(" · Changed again since, so not undone"),
        _ => {}
    }
    let undoable = settled == "pending" && change.get("undoable").and_then(Value::as_bool) != Some(false);
    let undo = undoable.then(|| {
        let busy = state.card_busy(&card).is_some();
        let words = if busy { "Undoing…" } else { "Undo" };
        card_button(format!("bcp-settings-undo-{id}"), words, Variant::Transparent, busy, &card, "undo", cb, p, t)
            .label(format!("Undo: {label}"))
    });
    receipt_row(format!("bcp-settings-change-{id}"), line, undo, p, t)
}

/// `HeldSettingsCard`: a change the Bot asked for that waits for the person.
fn held_settings_card<S: 'static>(
    state: &BotChatPaneState,
    change_id: &str,
    change: &Value,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let name = &state.bot_name;
    let card = BotCard::Settings { change_id: change_id.to_owned() };
    let sending = state.card_busy(&card);
    let busy = sending.is_some();
    let fields = string_list(change, "fields");
    let title =
        if fields.iter().any(|field| field == "instructions") { "Update instructions?" } else { "Update settings?" };
    let reason = match json_str(change, "heldReason").as_deref() {
        Some("outside_content") => format!(
            "{name} asked to change its settings after this chat read content from outside it, like a web page or an app's data."
        ),
        Some("widens") => format!("{name} asked to reach out to you more on its own."),
        _ => format!("{name} asked to change its settings in a run you didn't start."),
    };
    let mut children = vec![text(title.to_owned(), t.strong, p.text), text(reason, t.small, p.text2)];
    let other: Vec<String> = string_list(change, "lines").into_iter().filter(|line| line != "Instructions").collect();
    if !other.is_empty() {
        children.push(text(other.join(" · "), t.small, p.text2));
    }
    let instructions = json_str(change, "instructions");
    if let Some(proposed) = &instructions {
        // The whole proposed text shows before Apply can replace the Bot's instructions with it.
        children.push(text(format!("Apply replaces {name}'s instructions with this text."), t.small, p.text2));
        children.push(text(proposed.clone(), t.small, p.text).key("bcp-held-instructions"));
    }
    let mut actions = row().gap(8.0).child(card_button(
        "bcp-held-dismiss".to_owned(),
        "Dismiss",
        Variant::Transparent,
        busy,
        &card,
        "dismiss",
        cb,
        p,
        t,
    ));
    if let Some(instructions) = instructions {
        actions = actions.child(button(
            "bcp-held-edit",
            "Edit",
            Variant::Filled,
            Size::Small,
            busy,
            cb.clone(),
            BotChatPaneAction::EditHeldInstructions { change_id: change_id.to_owned(), instructions },
            p,
            t,
        ));
    }
    let apply = if sending == Some("apply") { "Applying…" } else { "Apply" };
    actions =
        actions.child(card_button("bcp-held-apply".to_owned(), apply, Variant::Accent, busy, &card, "apply", cb, p, t));
    children.push(actions);
    card_group("bcp-held-settings", title, children, p, t)
}

/// `BotIssueCard`: what happened and every action the host offers for it.
fn issue_card<S: 'static>(
    state: &BotChatPaneState,
    issue_id: &str,
    issue: &Value,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let title = json_str(issue, "title").unwrap_or_default();
    let mut children = vec![text(title.clone(), t.strong, p.text)];
    if let Some(body) = json_str(issue, "body").filter(|body| !body.is_empty()) {
        children.push(text(body, t.small, p.text2));
    }
    let busy = state.card_busy(&BotCard::Issue { issue_id: issue_id.to_owned() }).is_some();
    let offered = issue.get("actions").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let mut actions = row().gap(8.0);
    for (index, action) in offered.iter().enumerate() {
        actions = actions.child(button(
            format!("bcp-issue-act-{issue_id}-{index}"),
            bot_issue_action_label(action),
            if index + 1 == offered.len() { Variant::Accent } else { Variant::Transparent },
            Size::Small,
            busy,
            cb.clone(),
            BotChatPaneAction::AnswerIssue { issue_id: issue_id.to_owned(), action: action.clone() },
            p,
            t,
        ));
    }
    children.push(actions);
    card_group("bcp-issue-card", title, children, p, t)
}

/// One routine of `RoutinesSkippedCard`: Run now runs it once, now.
fn skipped_routine_row<S: 'static>(
    state: &BotChatPaneState,
    id: &str,
    routine: &BotSkippedRoutineEntry,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let card = BotCard::SkippedRoutine { routine_id: routine.routine_id.clone() };
    let key = format!("bcp-skipped-{id}-{}", routine.routine_id);
    if state.card_receipt(&card).is_some() {
        return receipt_row(key, format!("Started: {}", routine.name), None, p, t).role("status");
    }
    let times = if routine.count == 1 { "once".to_owned() } else { format!("{} times", routine.count) };
    let busy = state.card_busy(&card).is_some();
    let words = if busy { "Starting…" } else { "Run now" };
    let run = card_button(format!("{key}-run"), words, Variant::Transparent, busy, &card, "run_now", cb, p, t)
        .label(format!("Run now: {}", routine.name));
    receipt_row(key, format!("Skipped while paused ({times}): {}", routine.name), Some(run), p, t)
}

/// `WakeUpChip`: Cancel shows only while the wake-up still waits.
fn wake_up_row<S: 'static>(
    state: &BotChatPaneState,
    id: &str,
    wake_up_id: &str,
    fire_at: i64,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let when = crate::wake_ups::bot_wake_up_when(fire_at, state.now_ms);
    let card = BotCard::WakeUp { wake_up_id: wake_up_id.to_owned() };
    // Shown at once; the line comes back when the cancel fails.
    let cancelled = state.card_busy(&card).is_some() || state.card_receipt(&card).is_some();
    let line = if cancelled { format!("Wake-up {when} (cancelled)") } else { format!("Wake-up {when}") };
    let offered = !cancelled && fire_at > state.now_ms && state.waiting_wake_ups.contains(wake_up_id);
    let cancel = offered.then(|| {
        card_button(format!("bcp-wakeup-cancel-{id}"), "Cancel", Variant::Transparent, false, &card, "cancel", cb, p, t)
            .label(format!("Cancel wake-up {when}"))
    });
    receipt_row(format!("bcp-wakeup-{id}"), line, cancel, p, t)
}

fn saved_resume_callout<S: 'static>(state: &BotChatPaneState, cb: &Cb<S>, p: &Pal, t: &Type) -> El {
    let mut row_el = row().key("bcp-saved-resume").role("status").gap(8.0).items_center();
    row_el = row_el.child(text(
        "A saved Resume request is awaiting confirmation. Retry keeps its original request and cost acknowledgement."
            .to_owned(),
        t.small,
        p.text2,
    ));
    for attempt in &state.saved_resumes {
        let cb_retry = cb.clone();
        let rid = attempt.request_id.clone();
        row_el = row_el.child(button(
            format!("bcp-retry-saved-{}", attempt.request_id),
            "Retry saved Resume",
            Variant::Filled,
            Size::Small,
            state.resume_sending,
            cb_retry,
            BotChatPaneAction::RetrySavedResume { request_id: rid },
            p,
            t,
        ));
    }
    row_el
}

fn interrupted_card<S: 'static>(
    state: &BotChatPaneState,
    session: &BotSessionState,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let label = format!("{} was interrupted", state.bot_name);
    let access_changed = session.blocked() == Some("access_changed");
    let mut children: Vec<El> = vec![text(BOT_INTERRUPTED_TEXT.to_owned(), t.strong, p.text)];
    if access_changed {
        children.push(text(BOT_ACCESS_CHANGED_TEXT.to_owned(), t.small, p.text2));
    }
    let cb_dismiss = cb.clone();
    let dismiss = button(
        "bcp-interrupted-dismiss",
        "Dismiss",
        Variant::Transparent,
        Size::Small,
        false,
        cb_dismiss,
        BotChatPaneAction::Dismiss,
        p,
        t,
    );
    let mut actions = row().gap(8.0).child(dismiss);
    if access_changed {
        let cb_settings = cb.clone();
        actions = actions.child(button(
            "bcp-interrupted-settings",
            "Open Settings",
            Variant::Accent,
            Size::Small,
            false,
            cb_settings,
            BotChatPaneAction::OpenBotSettings,
            p,
            t,
        ));
    } else {
        let cb_resume = cb.clone();
        actions = actions.child(button(
            "bcp-interrupted-resume",
            "Resume",
            Variant::Accent,
            Size::Small,
            false,
            cb_resume,
            BotChatPaneAction::Resume,
            p,
            t,
        ));
    }
    children.push(actions);
    card_group("bcp-interrupted-card", label, children, p, t)
}
