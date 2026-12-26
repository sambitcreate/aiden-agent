//! The system notification of a chat's or a Bot's reply that waited for a usage limit and then stopped waiting
//! (`onGiveUp` and `notifyGiveUp`, `main/services/usage-limit-main.ts`).

use std::sync::Arc;

use aiden_generation_core::contracts::UsageOwner;
use aiden_goals::GoalNotification;
use aiden_limits::usage_limit_core::usage_limit_give_up_notification;
use aiden_limits::usage_limit_stream::UsageLimitGiveUp;
use aiden_limits::zone::LocalZone;
use aiden_shell_core::route::{Route, encode_uri_component};

use super::UsageLimitWaitBridge;
use crate::app::UiEvent;
use crate::turns::Event;

/// What the usage-limit stream calls when a request of `owner` gives up. A limit that nobody waited
/// for says so in the chat only. A click opens the chat or the Bot's chat.
pub(super) fn on_give_up(
    bridge: &UsageLimitWaitBridge,
    owner: &UsageOwner,
    zone: Arc<dyn LocalZone>,
) -> Option<Arc<dyn Fn(UsageLimitGiveUp) + Send + Sync>> {
    let opens = match owner {
        UsageOwner::Chat(chat_id) if chat_id.is_empty() => return None,
        UsageOwner::Chat(chat_id) => Route::Chat { chat_id: chat_id.clone() },
        UsageOwner::Bot(bot_id) => Route::parse(&format!("/bots/{}/chat", encode_uri_component(bot_id))),
    };
    let (ui, clock) = (bridge.ui.clone(), Arc::clone(&bridge.clock));
    Some(Arc::new(move |gave_up| {
        let now = clock.now_ms() as f64;
        let UsageLimitGiveUp { provider_label, reason, reset_at, waited, max_wait_ms, .. } = gave_up;
        let notice =
            usage_limit_give_up_notification(&provider_label, reason, reset_at, waited, max_wait_ms, now, &*zone);
        if let Some((title, body)) = notice {
            let notice = GoalNotification { title, body };
            ui.send(UiEvent::Turns(Event::UsageLimitGaveUp { opens: opens.clone(), notice }));
        }
    }))
}
