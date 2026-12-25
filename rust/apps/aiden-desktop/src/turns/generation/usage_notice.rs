//! The system notification of a chat's reply that waited for a usage limit and then stopped waiting
//! (`onGiveUp` and `notifyGiveUp`, `main/services/usage-limit-main.ts`).

use std::sync::Arc;

use aiden_goals::GoalNotification;
use aiden_limits::usage_limit_core::usage_limit_give_up_notification;
use aiden_limits::usage_limit_stream::UsageLimitGiveUp;
use aiden_limits::zone::LocalZone;

use super::UsageLimitWaitBridge;
use crate::app::UiEvent;
use crate::turns::Event;

/// What the usage-limit stream calls when a chat's request gives up. A limit that nobody waited
/// for says so in the chat only.
pub(super) fn on_give_up(
    bridge: &UsageLimitWaitBridge,
    chat_id: &str,
    zone: Arc<dyn LocalZone>,
) -> Option<Arc<dyn Fn(UsageLimitGiveUp) + Send + Sync>> {
    if chat_id.is_empty() {
        return None;
    }
    let (ui, clock, chat_id) = (bridge.ui.clone(), Arc::clone(&bridge.clock), chat_id.to_owned());
    Some(Arc::new(move |gave_up| {
        let now = clock.now_ms() as f64;
        let UsageLimitGiveUp { provider_label, reason, reset_at, waited, max_wait_ms, .. } = gave_up;
        let notice =
            usage_limit_give_up_notification(&provider_label, reason, reset_at, waited, max_wait_ms, now, &*zone);
        if let Some((title, body)) = notice {
            let notice = GoalNotification { title, body };
            ui.send(UiEvent::Turns(Event::UsageLimitGaveUp { chat_id: chat_id.clone(), notice }));
        }
    }))
}
