//! 1:1 Rune port of `renderer/components/remote-bots-section.tsx`: `remoteBotLine`,
//! `remoteBotGroupsMatching`, and `RemoteBotsSection` (the Bots on paired Macs in the Bots
//! sidebar).

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_peer::hosts::host_chat_adapter::HostAvailability;
use aiden_peer::hosts::new_chat_targets::{NewChatMachine, RemoteBotChoice, RemoteBotGroup};
pub use aiden_shared::bots::remote_bot_seen::RemoteBotSeen;
use aiden_shared::bots::remote_bot_seen::is_remote_bot_unread;
use aiden_shared::bots::util::js_trim;
use aiden_shared::search_fold::matches_search;
use aiden_theme::generated::RADII;
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::CLEAR;
use aiden_ui::typo::weight;
use aiden_ui::{FocusExt, Pal, ShapeExt, Type};
use rune::{El, Tx, col, el, icon, row, text};

use crate::sidebar_remote::remote_host_marker;

/// `BOT_INTERRUPTED_ROW_LABEL` (`renderer/main/bots/bot-session-state.ts`).
pub const BOT_INTERRUPTED_ROW_LABEL: &str = "Interrupted — tap to resume";
/// `BOT_PAUSED_ROW_LABEL`.
pub const BOT_PAUSED_ROW_LABEL: &str = "Paused";
/// `BOT_NEEDS_MODEL_LABEL`.
pub const BOT_NEEDS_MODEL_LABEL: &str = "Needs an AI model";
/// `BOT_WORKING_LINE` (`renderer/main/bots/bot-sidebar-rows.ts`).
pub const BOT_WORKING_LINE: &str = "Thinking…";
/// `BOT_WAITING_LINE`.
pub const BOT_WAITING_LINE: &str = "Waiting for you";

/// The kind of `RemoteBotLine`: waiting outranks working, then why it stopped, then the last
/// message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteBotLineKind {
    Waiting,
    Working,
    Status,
    Preview,
}

/// `RemoteBotLine`: the visible text and the spoken word for the row's one line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBotLine {
    pub kind: RemoteBotLineKind,
    pub text: String,
    pub spoken: String,
}

/// `remoteBotLine`: a paired Mac's Bot's one line, in the order this Mac's own Bot rows use.
pub fn remote_bot_line(bot: &RemoteBotChoice) -> Option<RemoteBotLine> {
    if bot.needs_you {
        return Some(RemoteBotLine {
            kind: RemoteBotLineKind::Waiting,
            text: BOT_WAITING_LINE.to_owned(),
            spoken: "needs you".to_owned(),
        });
    }
    if bot.working {
        return Some(RemoteBotLine {
            kind: RemoteBotLineKind::Working,
            text: BOT_WORKING_LINE.to_owned(),
            spoken: "working".to_owned(),
        });
    }
    if let Some(status) = bot.status.as_deref() {
        let (text, spoken) = match status {
            "paused" => (BOT_PAUSED_ROW_LABEL, "paused"),
            "interrupted" => (BOT_INTERRUPTED_ROW_LABEL, "interrupted"),
            "needs_model" => (BOT_NEEDS_MODEL_LABEL, "needs an AI model"),
            _ => return None,
        };
        return Some(RemoteBotLine {
            kind: RemoteBotLineKind::Status,
            text: text.to_owned(),
            spoken: spoken.to_owned(),
        });
    }
    if let Some(preview) = bot.preview.as_deref().filter(|preview| !preview.is_empty()) {
        return Some(RemoteBotLine {
            kind: RemoteBotLineKind::Preview,
            text: preview.to_owned(),
            spoken: preview.to_owned(),
        });
    }
    None
}

/// `remoteBotGroupsMatching`: the paired Macs' Bots that match the sidebar's search; a Mac with
/// none is left out. A Mac that lists no Bots only for a reason shows that reason until the
/// person searches.
pub fn remote_bot_groups_matching(groups: &[RemoteBotGroup], query: &str) -> Vec<RemoteBotGroup> {
    let searching = !js_trim(query).is_empty();
    groups
        .iter()
        .filter_map(|group| {
            let bots: Vec<RemoteBotChoice> = group
                .bots
                .iter()
                .filter(|bot| matches_search(&[bot.name.as_str(), bot.purpose.as_deref().unwrap_or("")], query))
                .cloned()
                .collect();
            if !bots.is_empty() || (!searching && group.host.disabled_reason.is_some()) {
                Some(RemoteBotGroup { host: group.host.clone(), bots })
            } else {
                None
            }
        })
        .collect()
}

/// `onOpen(hostId, botId)` for one Bot row, shared across the rows of a section.
type RemoteBotOpenHandler<S> = Rc<dyn Fn(&mut S, &str, &str, &mut Tx)>;

/// Draws a row's Bot face (`BotAvatar` at 36 pt: its photo once read, else its character). The
/// avatar view belongs to the Bots feature, so the host that mounts both passes it in.
pub type RemoteBotAvatarSlot<'a> = &'a dyn Fn(&NewChatMachine, &RemoteBotChoice) -> El;

/// `RemoteBotsSection`: Bots that live on paired Macs, grouped by Mac, as rows in the Bots
/// sidebar. `None` when there are no groups.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn remote_bots_section<S: 'static>(
    groups: &[RemoteBotGroup],
    opening: Option<&str>,
    selected: Option<&str>,
    seen: &RemoteBotSeen,
    avatar: RemoteBotAvatarSlot<'_>,
    on_open: impl Fn(&mut S, &str, &str, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    if groups.is_empty() {
        return None;
    }
    let on_open: RemoteBotOpenHandler<S> = Rc::new(on_open);
    let mut root = col().key("remote-bots").w_full().gap(20.0);
    for group in groups {
        let host = &group.host;
        let stale = host.host.availability != HostAvailability::Online;
        let title = format!("On {}", host.host.label);
        let mut section = col()
            .key(format!("remote-bots-section-{}", host.host.id))
            .role("region")
            .label(title.clone())
            .w_full()
            .gap(2.0);
        section = section.child(
            row().items_center().gap(6.0).px(8.0).mb(4.0).child(remote_host_marker(&host.host.label, stale, p)).child(
                text(title.clone())
                    .key(format!("remote-bots-{}", host.host.id))
                    .role("heading")
                    .level(2)
                    .label(title)
                    .font(t.small_strong)
                    .color(p.text3),
            ),
        );
        if let Some(reason) = &host.disabled_reason {
            section = section.child(text(reason.clone()).font(t.small).color(p.text3).px(8.0).mb(4.0).wrap());
        }
        if !group.bots.is_empty() {
            let mut list = col().key(format!("remote-bots-list-{}", host.host.id)).role("list").w_full().gap(2.0);
            for bot in &group.bots {
                let key = format!("{}/{}", host.host.id, bot.id);
                let busy = opening == Some(key.as_str());
                let current = selected == Some(key.as_str());
                let unread = !current && is_remote_bot_unread(seen, &host.host.id, &bot.id, bot.last_reply_at);
                list = list.child(remote_bot_row(
                    host,
                    bot,
                    &key,
                    busy,
                    current,
                    unread,
                    avatar,
                    Rc::clone(&on_open),
                    p,
                    t,
                ));
            }
            section = section.child(list);
        }
        root = root.child(section);
    }
    Some(root)
}

#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
fn remote_bot_row<S: 'static>(
    host: &NewChatMachine,
    bot: &RemoteBotChoice,
    key: &str,
    busy: bool,
    current: bool,
    unread: bool,
    avatar: RemoteBotAvatarSlot<'_>,
    on_open: RemoteBotOpenHandler<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let line = remote_bot_line(bot);
    let unavailable = host.disabled_reason.is_some();

    let mut label = format!("{}, on {}", bot.name, host.host.label);
    if let Some(line) = &line
        && line.kind != RemoteBotLineKind::Preview
    {
        label.push_str(&format!(", {}", line.spoken));
    }
    if unread {
        label.push_str(", unread");
    }
    let description = match &line {
        Some(line) if line.kind == RemoteBotLineKind::Preview => Some(line.text.clone()),
        _ => bot.purpose.clone(),
    };

    let avatar_box = if !busy && bot.avatar.is_some() {
        el().shrink().a11y_hidden().child(avatar(host, bot))
    } else {
        row()
            .w(36.0)
            .h(36.0)
            .shrink()
            .items_center()
            .justify_center()
            .radius(RADII.card)
            .fill(p.control)
            .a11y_hidden()
            .child(icon(if busy { &lucide::LOADER_CIRCLE } else { &lucide::BOT }, 16.0).color(p.text2))
    };

    let name_style = rune::TextStyle { weight: weight::MEDIUM, ..t.regular };
    let mut name_row = row().items_center().gap(6.0).min_w(0.0).a11y_hidden();
    name_row = name_row.child(text(bot.name.clone()).font(name_style).color(p.text).truncate().min_w(0.0).shrink());
    // "Needs you" outranks the dot, as on this Mac's own rows.
    if unread && line.as_ref().is_none_or(|line| line.kind != RemoteBotLineKind::Waiting) {
        name_row = name_row
            .child(el().role("img").label("Unread").help("New reply").w(8.0).h(8.0).shrink().circle().fill(p.accent));
    }

    let mut body = col().min_w(0.0).grow(1.0).gap(2.0).child(name_row);
    if let Some(line) = &line {
        let mut line_row = row().items_center().gap(6.0).min_w(0.0).a11y_hidden();
        if line.kind == RemoteBotLineKind::Waiting {
            line_row = line_row.child(badge("Needs you", BadgeColor::Warning, true, p, t));
        }
        line_row = line_row.child(text(line.text.clone()).font(t.small).color(p.text2).truncate().min_w(0.0));
        body = body.child(line_row);
    }

    let rest = if current { p.list_selection } else { CLEAR };
    let mut button = row()
        .key(format!("remote-bot-row-{key}"))
        .role("button")
        .label(label)
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(10.0)
        .px(8.0)
        .py(6.0)
        .radius(RADII.control)
        .fill(rest)
        .hover_fill(if current { p.list_selection } else { p.list_hover })
        .press_fill(p.list_selection)
        .focus_fill(p.list_selection)
        .focus_default(p)
        .focusable(!unavailable)
        .child(avatar_box)
        .child(body);
    if let Some(description) = description.filter(|text| !text.is_empty()) {
        button = button.description(description);
    }
    if current {
        button = button.current(rune::Current::Page);
    }
    if busy {
        button = button.busy(true).aria_disabled(true);
    }
    let host_id = host.host.id.clone();
    let bot_id = bot.id.clone();
    if unavailable {
        button = button.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    } else {
        button = button.on_press_tx(move |s: &mut S, tx: &mut Tx| on_open(s, &host_id, &bot_id, tx));
    }
    col().role("listitem").w_full().child(button)
}
