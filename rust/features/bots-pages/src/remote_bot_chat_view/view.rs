//! What a paired Bot's chat looks like: the same column, messages, cards and message box as a Bot
//! of this computer (`renderer/main/remote-bot-chat-view.tsx`).

use aiden_icons::lucide;
use aiden_ui::components::bot_cards::{popup_menu, popup_menu_row};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::empty_state;
use aiden_ui::{Pal, ShapeExt, Type};
use rune::{Align, El, Key, KeyEvent, ScrollSpec, Side, Tx, col, el, row};

use super::find::{Find, find_bar};
use super::rows::Rows;
use super::{
    RemoteBotChatAction, RemoteBotChatHooks, RemoteBotChatViewState, RemoteBotOperation, cards, message_box, open_find,
};
use crate::chat_pane::{BotChatPaneEdits, BotPaneText, activity_word, elapsed_label, still_going_text};
use crate::chat_pane_view::cards::{interrupted, paused};
use crate::chat_pause::BotSessionState;
use crate::composer_extras::BotComposerExtras;
use crate::look::{GUTTER, in_column, jump_button, page, quiet_note, skeleton, status_line, toasts, watch_end, words};
use crate::remote_bot_session::remote_bot_session_gap_description;
use crate::remote_bot_session_follower::RemoteBotStream;

pub(super) type Cb<S> = crate::ActionCallback<S, RemoteBotChatAction>;

/// Whether the Bot works on something now.
pub(super) fn running(state: &RemoteBotChatViewState) -> bool {
    state.session().is_some_and(|session| session.snapshot.state.is_running())
}

/// What a press does.
pub(super) fn press<S: 'static>(cb: &Cb<S>, action: RemoteBotChatAction) -> impl Fn(&mut S, &mut Tx) + 'static {
    let cb = cb.clone();
    move |s: &mut S, _tx: &mut Tx| cb(s, action.clone())
}

/// A small button of a card or a row.
#[allow(clippy::too_many_arguments, reason = "view helper mirroring the React button props")]
pub(super) fn act<S: 'static>(
    key: impl Into<String>,
    label: &str,
    variant: Variant,
    disabled: bool,
    cb: &Cb<S>,
    action: RemoteBotChatAction,
    p: &Pal,
    t: &Type,
) -> El {
    Button::<S>::new(key, label)
        .variant(variant)
        .size(Size::Small)
        .disabled(disabled)
        .on_press(press(cb, action))
        .build(p, t)
}

/// [`crate::paired_bot_chat::remote_bot_chat_view_with_hooks`] plus what the host mounts inside the
/// composer.
#[allow(clippy::too_many_arguments, reason = "view function mirrors component props plus hooks")]
pub fn remote_bot_chat_view_with_composer<S: 'static>(
    state: &RemoteBotChatViewState,
    edits: &BotChatPaneEdits,
    edits_access: fn(&mut S) -> &mut BotChatPaneEdits,
    hooks: &RemoteBotChatHooks<'_>,
    mut composer: BotComposerExtras<S>,
    on_action: Cb<S>,
    on_text: crate::ActionCallback<S, BotPaneText>,
    p: &Pal,
    t: &Type,
) -> El {
    let root =
        col().key("remote-bot-chat-view").w_full().h_full().min_w(0.0).min_h(0.0).fill(p.window_base).focusable(true);
    let mut root = root.child(header(state, hooks, &on_action, p, t));
    if let Some(instead) = page_state(state, &on_action, p, t) {
        return root.child(page(instead));
    }
    let find = Find::of(state);
    if state.session().is_none() {
        return root.child(skeleton("rb-loading", p));
    }

    let transcript = conversation(state, hooks, &find, &on_action, p, t);
    let mut frame = col().key("rb-transcript-frame").w_full().min_w(0.0).min_h(0.0).grow(1.0).child(transcript);
    if state.find_open {
        let bar = find_bar(state, edits, edits_access, &find, &on_action, &on_text, p, t);
        frame = frame.child(bar.pin(None, Some(8.0), Some(12.0), None).paint_order(2));
    }
    if state.scrolled_away {
        let cb = on_action.clone();
        let down = move |s: &mut S, tx: &mut Tx| {
            tx.scroll_to_bottom("remote-bot-transcript");
            cb(s, RemoteBotChatAction::ScrolledAway(false));
        };
        frame = frame.child(jump_button("rb-scroll-to-bottom", down, p, t));
    }
    root = root.child(frame);

    let mut footer = col().key("rb-footer").gap(8.0).children(cards::needs_you(state, hooks, &on_action, p, t));
    if state.question_on_show() {
        footer = footer.children(message_box::question(state, edits, edits_access, &on_action, &on_text, p, t));
    } else {
        footer = footer
            .children(composer.palette.take())
            .child(message_box::message_box(state, edits, edits_access, &composer, &on_action, &on_text, p, t))
            // The composer's Send answers the card, so Stop stands under it while it waits.
            .children(message_box::handoff_stop(state, &on_action, p, t));
    }
    root = root.child(col().w_full().min_w(0.0).items_center().px(GUTTER).pb(20.0).child(in_column(footer)));

    if !state.toasts.is_empty() {
        let toast = |(i, (_, line)): (usize, &(String, String))| {
            row().key(format!("rb-toast-{i}")).child(words(line.clone(), t.small, p.text).min_w(0.0).wrap())
        };
        root = root.child(toasts("rb-toasts", state.toasts.iter().enumerate().map(toast).collect(), p));
    }
    page_keys(root, state, hooks.host_answers_keys, find, on_action)
}

/// What stands in the chat's place: the host or the Bot is gone, or nothing can be read.
fn page_state<S: 'static>(state: &RemoteBotChatViewState, on_action: &Cb<S>, p: &Pal, t: &Type) -> Option<El> {
    let act = |key: &str, label: &str, variant: Variant, action: RemoteBotChatAction| {
        Button::<S>::new(key, label).variant(variant).on_press(press(on_action, action)).build(p, t)
    };
    let all_bots = || Some(act("rb-all-bots", "All Bots", Variant::Filled, RemoteBotChatAction::OpenBotList));
    let show = |key: &str, title: &str, why: String, action: Option<El>| {
        Some(empty_state(title, Some(why), action, false, p, t).key(key.to_owned()))
    };
    let host = &state.host_name;
    if state.host_unpaired {
        let why = "Pair it again in Settings to use its Bots here.".to_owned();
        return show("rb-unpaired", "This device isn't paired anymore", why, all_bots());
    }
    if !state.shares_sessions() {
        let features: Vec<&str> = state.host_features.iter().map(String::as_str).collect();
        let why = remote_bot_session_gap_description(&features, host);
        return show("rb-not-shared", "This Bot's chat isn't shared", why, all_bots());
    }
    if state.follower.gone {
        let why =
            format!("This Bot may have been deleted on {host}, or this {} may no longer use it.", state.computer_noun);
        return show("rb-gone", "Bot not found", why, all_bots());
    }
    let Some(session) = state.session() else {
        let failed = state.follower.failed.clone()?;
        let title = "This chat didn’t open";
        let retry = act("rb-try-again", "Try again", Variant::Accent, RemoteBotChatAction::Reload);
        return show("rb-open-failed", title, failed, Some(retry)).map(|page| page.role("alert").label(title));
    };
    if session.snapshot.state == BotSessionState::NeedsModel {
        let why = format!("Choose a model for {} on {host}.", state.bot_name);
        return show("rb-needs-model", &format!("{} needs an AI model", state.bot_name), why, None);
    }
    None
}

/// The Bot's face and name, the computer it lives on, Find and the ••• menu.
fn header<S: 'static>(
    state: &RemoteBotChatViewState,
    hooks: &RemoteBotChatHooks<'_>,
    on_action: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let face = match &hooks.render_avatar {
        Some(render) => el().child(render(running(state))),
        None => el()
            .size(22.0, 22.0)
            .circle()
            .fill(p.control)
            .items_center()
            .justify_center()
            .child(rune::icon(&lucide::BOT, 12.0).color(p.text2)),
    };
    let title = row()
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(face.key("rb-header-avatar").a11y_hidden().shrink())
        .child(words(state.bot_name.clone(), t.strong, p.text).min_w(0.0).truncate())
        .child(words(format!("on {}", state.host_name), t.small, p.text3).min_w(0.0).truncate());
    let (left, right) = hooks.header_pads.unwrap_or((28.0, 16.0));
    let mut out = row()
        .key("rb-header")
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .pl(left)
        .pr(right)
        .min_h(52.0)
        .window_drag()
        .child(title);
    if state.session().is_none() {
        return out;
    }
    let cb_find = on_action.clone();
    let bar = |key: &str, label: String, glyph| {
        Button::<S>::new(key, label).icon(glyph).icon_only().size(Size::Small).variant(Variant::Bar)
    };
    let find = bar("rb-find-open", "Find in chat".to_owned(), &lucide::SEARCH)
        .on_press(move |s: &mut S, tx: &mut Tx| open_find(tx, |action| cb_find(s, action)))
        .build(p, t);
    out = out.child(find);
    if !state.serves_handoffs() {
        return out;
    }
    let label = format!("More for {}", state.bot_name);
    let more = bar("rb-more", label.clone(), &lucide::ELLIPSIS)
        .expanded(state.more_menu_open)
        .disabled(state.is_busy(RemoteBotOperation::Pause))
        .on_press(press(on_action, RemoteBotChatAction::ToggleMoreMenu))
        .build(p, t);
    out = out.child(more);
    if state.more_menu_open {
        let (what, action) = if state.paused() {
            ("Resume Bot", RemoteBotChatAction::Unpause)
        } else {
            ("Pause Bot", RemoteBotChatAction::Pause)
        };
        let item = popup_menu_row("rb-more-pause", what, None, false, p, t, press(on_action, action));
        let list = col().key("rb-more-menu").role("menu").label(label).child(item);
        let cb = on_action.clone();
        let close = move |s: &mut S| cb(s, RemoteBotChatAction::ToggleMoreMenu);
        out = out.child(popup_menu(list, "rb-more", Side::Bottom, Align::End, p, close));
    }
    out
}

/// The scrolling column: the messages, what the Bot does now, and the notices at its end.
fn conversation<S: 'static>(
    state: &RemoteBotChatViewState,
    hooks: &RemoteBotChatHooks<'_>,
    find: &Find,
    on_action: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut lines: Vec<El> = Vec::new();
    if state.follower.stream == RemoteBotStream::Waiting {
        let line = format!("Reconnecting to {}…", state.host_name);
        lines.push(quiet_note("rb-reconnecting", &line, p, t).role("status"));
    }
    if state.session().is_some_and(|session| session.has_older) {
        lines.push(if state.older_on_host_only {
            let line = format!("Older messages are on {}. Update Aiden there to see them here.", state.host_name);
            quiet_note("rb-older-on-host", &line, p, t)
        } else {
            let (busy, older) = (state.follower.loading_older(), RemoteBotChatAction::LoadOlder);
            let more = act("rb-load-older", "Load older messages", Variant::Muted, busy, on_action, older, p, t);
            row().w_full().justify_center().child(more)
        });
    }
    let rows = Rows { state, hooks, find, on_action, p, t };
    lines.extend(state.transcript_rows().iter().filter_map(|item| rows.draw(item)));
    lines.extend(rows.pending());
    lines.extend(activity(state, hooks, p, t));
    // A plan the person approved: its checklist, and Stop.
    if let Some(plan) = state.plan().filter(|plan| plan.status != "pending") {
        lines.push(cards::active_plan(state, plan, hooks, on_action, p, t));
    }
    if state.paused() {
        let busy = state.is_busy(RemoteBotOperation::Pause);
        let resume = RemoteBotChatAction::Unpause;
        let resume = act("rb-resume-btn", "Resume", Variant::Accent, busy, on_action, resume, p, t);
        lines.push(paused("rb-paused-card", &state.bot_name, resume, p, t));
    }
    if let Some(session) = state.session().filter(|session| session.snapshot.state.is_interrupted()) {
        lines.push(interrupted_card(state, &session.snapshot.state, on_action, p, t));
    }

    let mut transcript = col()
        .key("remote-bot-transcript")
        .role("region")
        .label("Chat")
        .focusable(true)
        .tab_index(-1)
        .w_full()
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: true })
        .items_center()
        .px(GUTTER)
        .py(24.0)
        .gap(12.0)
        // As in React: the saved reply takes the streamed one's place, and nothing fades in or out.
        .instant_changes();
    for line in lines {
        transcript = transcript.child(in_column(line));
    }
    let cb = on_action.clone();
    let transcript = watch_end(transcript, state.scrolled_away, running(state), move |s: &mut S, away| {
        cb(s, RemoteBotChatAction::ScrolledAway(away));
    });
    aiden_ui::components::shell::edge_faded(p, transcript)
}

/// What the Bot does now, and a word when it has been at it for long.
fn activity(state: &RemoteBotChatViewState, hooks: &RemoteBotChatHooks<'_>, p: &Pal, t: &Type) -> Vec<El> {
    let Some(activity) = state.status_activity() else { return Vec::new() };
    let word = activity_word(&activity.phase, activity.app.as_deref(), state.activity_wording());
    let elapsed = elapsed_label(activity.started_at, state.now_ms);
    let line = status_line("rb-status-line", word.clone(), &activity.phase, &word, None, elapsed, hooks.moves, p, t);
    let mut out = vec![line];
    if let Some(note) = still_going_text(&activity.phase, activity.started_at, activity.started_at, state.now_ms) {
        out.push(el().key("rb-still-going").role("note").child(words(note, t.small, p.text3).wrap()));
    }
    out
}

fn interrupted_card<S: 'static>(
    state: &RemoteBotChatViewState,
    session: &BotSessionState,
    on_action: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let busy = state.is_busy(RemoteBotOperation::Interrupted);
    let access_changed = session.blocked() == Some("access_changed");
    let dismiss = RemoteBotChatAction::DismissTurn;
    let dismiss = act("rb-interrupted-dismiss", "Dismiss", Variant::Transparent, busy, on_action, dismiss, p, t);
    let (key, label, disabled, action) = if access_changed {
        ("rb-interrupted-settings", "Open Settings", false, RemoteBotChatAction::ReviewAccess)
    } else {
        ("rb-interrupted-resume", "Resume", busy, RemoteBotChatAction::ResumeTurn)
    };
    let go_on = act(key, label, Variant::Accent, disabled, on_action, action, p, t);
    interrupted("rb-interrupted-card", &state.bot_name, access_changed, vec![dismiss, go_on], p, t)
}

/// The page's own keys: ⌘F opens Find, ⌘G and ⇧⌘G step through it, and Escape closes it. The window
/// hears ⌘↩ and ⌘⌫ for an approval, wherever the keyboard is in it.
fn page_keys<S: 'static>(
    root: El,
    state: &RemoteBotChatViewState,
    host_answers_keys: bool,
    find: Find,
    on_action: Cb<S>,
) -> El {
    let approval_keys = state.approval_keys().filter(|_| !host_answers_keys);
    let find_open = state.find_open;
    let return_focus = state.find_return_focus.clone();
    root.on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
        if ev.key == Key::Escape && find_open {
            on_action(s, RemoteBotChatAction::CloseFind);
            if let Some(target) = &return_focus {
                tx.return_focus(target.clone(), tx.focus_visible());
            }
            return true;
        }
        let is_find =
            matches!(ev.key, Key::Command('f' | 'F')) || matches!(&ev.key, Key::Text(c) if c.eq_ignore_ascii_case("f"));
        if is_find && (ev.mods.cmd || ev.mods.ctrl) && !ev.mods.alt && !ev.mods.shift {
            open_find(tx, |action| on_action(s, action));
            return true;
        }
        if find_open && super::find::is_step_key(ev) {
            let forward = !ev.mods.shift;
            on_action(s, if forward { RemoteBotChatAction::FindNext } else { RemoteBotChatAction::FindPrevious });
            find.reveal_next(forward, tx);
            return true;
        }
        if !tx.text_focused()
            && let Some((wait_id, allow)) = approval_keys.as_ref().and_then(|keys| keys.answer(ev))
        {
            on_action(s, RemoteBotChatAction::ApprovalShortcut { wait_id, allow });
            return true;
        }
        false
    })
}
