//! A bubble overlay may act only on the Bots whose heads it draws.
//! Mirrors `main/windows/bot-bubbles-overlay-access.ts`.

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayAccessError(pub String);

impl fmt::Display for OverlayAccessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for OverlayAccessError {}

/// Access policy queried for every IPC event passing through the overlay guard.
pub trait BotBubbleOverlayAccess<E>: Send + Sync {
    /// Whether the request came from a bubble overlay window (any frame: fail closed).
    fn is_overlay_event(&self, event: &E) -> bool;
    /// Whether it came from that overlay's own main document (the bubble page, not a subframe or another page).
    fn is_trusted_overlay_event(&self, event: &E) -> bool;
    /// Bots whose heads the sending overlay draws (its display's heads).
    fn bubbled_bot_ids(&self, event: &E) -> HashSet<String>;
    /// The Bot a waiting approval belongs to, or `None` when nothing waits under that id.
    fn approval_bot_id(&self, wait_id: &str) -> Option<String>;
}

/// Overlay channels that name no Bot, or are always safe.
pub const OVERLAY_UNSCOPED_CHANNELS: &[&str] = &[
    "bots:bubbles:state",
    "bots:bubbles:setInteractive",
    "bots:bubbles:setDragging",
    "bots:bubbles:overlayInfo",
    "bots:bubbles:transitionShown",
    "bots:live:unsubscribe",
];

/// Overlay-reachable channels that are scoped to a Bot.
pub const OVERLAY_SCOPED_CHANNELS: &[&str] = &[
    "bots:get",
    "bots:getCanonicalPhoto",
    "bots:sessionState",
    "bots:pendingApprovals",
    "bots:stop",
    "bots:live:subscribe",
    "bots:live:summary",
    "bots:send",
    "bots:resume",
    "bots:dismiss",
    "bots:withdraw",
    "bots:answerQuestion",
    "bots:approve",
    "bots:bubbles:close",
    "bots:bubbles:move",
    "bots:bubbles:bringBack",
    "bots:bubbles:open",
];

enum BotArg {
    /// Request names no Bot (e.g. tucking the chat away).
    OpenNone,
    /// Request names a specific Bot id.
    BotId(String),
    /// Malformed or missing Bot id.
    Invalid,
}

fn first_argument(args: &[Value]) -> BotArg {
    match args.first().and_then(Value::as_str) {
        Some(id) => BotArg::BotId(id.to_owned()),
        None => BotArg::Invalid,
    }
}

fn bot_id_field(args: &[Value]) -> BotArg {
    match args.first().and_then(Value::as_object).and_then(|o| o.get("botId")).and_then(Value::as_str) {
        Some(id) => BotArg::BotId(id.to_owned()),
        None => BotArg::Invalid,
    }
}

fn extract_channel_bot_arg<E>(channel: &str, args: &[Value], access: &dyn BotBubbleOverlayAccess<E>) -> Option<BotArg> {
    match channel {
        "bots:get"
        | "bots:getCanonicalPhoto"
        | "bots:sessionState"
        | "bots:pendingApprovals"
        | "bots:stop"
        | "bots:live:subscribe"
        | "bots:live:summary" => Some(first_argument(args)),
        "bots:send"
        | "bots:resume"
        | "bots:dismiss"
        | "bots:withdraw"
        | "bots:answerQuestion"
        | "bots:bubbles:close"
        | "bots:bubbles:move"
        | "bots:bubbles:bringBack" => Some(bot_id_field(args)),
        "bots:approve" => {
            let wait_id = args.first().and_then(Value::as_object).and_then(|o| o.get("waitId")).and_then(Value::as_str);
            Some(match wait_id {
                Some(id) => match access.approval_bot_id(id) {
                    Some(bot_id) => BotArg::BotId(bot_id),
                    // Nobody waits on it, so it cannot be shown to be one of this overlay's Bots.
                    None => BotArg::Invalid,
                },
                None => BotArg::Invalid,
            })
        }
        "bots:bubbles:open" => {
            let raw = args.first().and_then(Value::as_object).and_then(|o| o.get("botId"));
            Some(match raw {
                Some(Value::Null) => BotArg::OpenNone,
                Some(Value::String(id)) => BotArg::BotId(id.clone()),
                _ => BotArg::Invalid,
            })
        }
        _ => None,
    }
}

fn assert_trusted_overlay<E>(access: &dyn BotBubbleOverlayAccess<E>, event: &E) -> Result<(), OverlayAccessError> {
    if !access.is_trusted_overlay_event(event) {
        return Err(OverlayAccessError("Invalid Bot bubble sender.".to_owned()));
    }
    Ok(())
}

pub fn assert_bot_bubble_overlay_bot_access<E>(
    access: &dyn BotBubbleOverlayAccess<E>,
    event: &E,
    channel: &str,
    args: &[Value],
) -> Result<(), OverlayAccessError> {
    if !access.is_overlay_event(event) {
        return Ok(());
    }
    let Some(bot_arg) = extract_channel_bot_arg(channel, args, access) else {
        return Ok(());
    };
    assert_trusted_overlay(access, event)?;
    match bot_arg {
        BotArg::OpenNone => Ok(()),
        BotArg::BotId(id) if access.bubbled_bot_ids(event).contains(&id) => Ok(()),
        BotArg::BotId(_) | BotArg::Invalid => {
            Err(OverlayAccessError("A bubble can act only on its own Bots.".to_owned()))
        }
    }
}

pub type OverlayIpcHandler<E> = Arc<dyn Fn(&E, &[Value]) -> Result<Value, OverlayAccessError> + Send + Sync>;

/// Wrap a handler registrar so overlay requests must come from the overlay's own page
/// and, on scoped channels, name one of its heads; an overlay's `bots:list` sees only
/// its heads' Bots.
pub fn guard_bot_bubble_overlay_handlers<E, F>(
    mut register: F,
    access: Arc<dyn BotBubbleOverlayAccess<E>>,
) -> impl FnMut(&str, OverlayIpcHandler<E>)
where
    E: 'static,
    F: FnMut(&str, OverlayIpcHandler<E>),
{
    move |channel: &str, handler: OverlayIpcHandler<E>| {
        let access = Arc::clone(&access);
        if channel == "bots:list" {
            register(
                channel,
                Arc::new(move |event, args| {
                    if !access.is_overlay_event(event) {
                        return handler(event, args);
                    }
                    assert_trusted_overlay(access.as_ref(), event)?;
                    let heads = access.bubbled_bot_ids(event);
                    let result = handler(event, args)?;
                    Ok(match result {
                        Value::Array(bots) => Value::Array(
                            bots.into_iter()
                                .filter(|bot| {
                                    bot.get("id").and_then(Value::as_str).is_some_and(|id| heads.contains(id))
                                })
                                .collect(),
                        ),
                        other => other,
                    })
                }),
            );
            return;
        }

        if OVERLAY_UNSCOPED_CHANNELS.contains(&channel) {
            let allow_untrusted = channel == "bots:live:unsubscribe";
            register(
                channel,
                Arc::new(move |event, args| {
                    if !allow_untrusted && access.is_overlay_event(event) {
                        assert_trusted_overlay(access.as_ref(), event)?;
                    }
                    handler(event, args)
                }),
            );
            return;
        }

        if !OVERLAY_SCOPED_CHANNELS.contains(&channel) {
            register(
                channel,
                Arc::new(move |event, args| {
                    if access.is_overlay_event(event) {
                        return Err(OverlayAccessError("A bubble can't do that.".to_owned()));
                    }
                    handler(event, args)
                }),
            );
            return;
        }

        let channel_owned = channel.to_owned();
        register(
            channel,
            Arc::new(move |event, args| {
                assert_bot_bubble_overlay_bot_access(access.as_ref(), event, &channel_owned, args)?;
                handler(event, args)
            }),
        );
    }
}
