//! The Mac notification for a hand-off card (`bot-handoff-notifications.ts`).

use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_shared::notification_preview::{NotificationCategory, format_notification};

use crate::bot_access_requests::BotAccessRequests;
use crate::bot_handoffs::BotHandoffs;
use crate::contracts::{BotPendingAccessRequest, BotPendingHandoff};
use crate::error::BotResult;

const REMEMBERED_WAIT_IDS: usize = 256;

/// One notification to show.
pub struct BotHandoffNotification {
    /// Notification title (the Bot's name).
    pub title: String,
    /// Notification body.
    pub body: String,
    /// Called when the notification is clicked.
    pub on_click: Arc<dyn Fn() + Send + Sync>,
}

/// The Bot lookup.
pub type NotifierBotName = Arc<dyn Fn(&str) -> Pin<Box<dyn Future<Output = Option<String>> + Send>> + Send + Sync>;
/// Navigation when clicked.
pub type NotifierOnClick = Arc<dyn Fn(&str) -> Pin<Box<dyn Future<Output = BotResult<()>> + Send>> + Send + Sync>;

/// `BotHandoffNotifierDeps`.
#[derive(Clone)]
pub struct BotHandoffNotifierDeps {
    /// Whether any Aiden window has focus.
    pub is_app_focused: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Show one notification; `Err` is reported, never raised.
    pub show: Arc<dyn Fn(BotHandoffNotification) -> Result<(), String> + Send + Sync>,
    /// The Bot's display name.
    pub bot_name: NotifierBotName,
    /// Open the Bot's chat.
    pub on_click: NotifierOnClick,
    /// Whether the banner may show what the Bot asks for; `false` when that is not known.
    pub previews_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Whether the card still waits.
    pub is_pending: Option<Arc<dyn Fn(&str, &str) -> bool + Send + Sync>>,
    /// Error reporter (`stage` is `"delivery"` or `"navigation"`).
    pub on_error: Option<Arc<dyn Fn(&str, String) + Send + Sync>>,
}

/// A card that may open a notification.
pub enum BotNotificationCard<'a> {
    /// A hand-off card.
    Handoff(&'a BotPendingHandoff),
    /// An access request card.
    Access(&'a BotPendingAccessRequest),
}

impl BotNotificationCard<'_> {
    fn bot_id(&self) -> &str {
        match self {
            Self::Handoff(prompt) => &prompt.bot_id,
            Self::Access(prompt) => &prompt.bot_id,
        }
    }

    fn wait_id(&self) -> &str {
        match self {
            Self::Handoff(prompt) => &prompt.wait_id,
            Self::Access(prompt) => &prompt.wait_id,
        }
    }

    fn action(&self) -> String {
        match self {
            Self::Handoff(prompt) => prompt.action.clone(),
            Self::Access(prompt) => format!("use {}", prompt.label),
        }
    }
}

struct NotifierState {
    announced: HashSet<String>,
    order: VecDeque<String>,
}

/// `BotHandoffNotifier`.
#[derive(Clone)]
pub struct BotHandoffNotifier {
    deps: BotHandoffNotifierDeps,
    state: Arc<Mutex<NotifierState>>,
}

/// `createBotHandoffNotifier(deps)`.
pub fn create_bot_handoff_notifier(deps: BotHandoffNotifierDeps) -> BotHandoffNotifier {
    BotHandoffNotifier {
        deps,
        state: Arc::new(Mutex::new(NotifierState { announced: HashSet::new(), order: VecDeque::new() })),
    }
}

impl BotHandoffNotifier {
    fn report(&self, stage: &str, error: String) {
        if let Some(on_error) = &self.deps.on_error {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_error(stage, error)));
        }
    }

    fn remember(&self, wait_id: &str) {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.announced.insert(wait_id.to_owned()) {
            state.order.push_back(wait_id.to_owned());
        }
        while state.order.len() > REMEMBERED_WAIT_IDS {
            if let Some(old) = state.order.pop_front() {
                state.announced.remove(&old);
            }
        }
    }

    fn knows(&self, wait_id: &str) -> bool {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).announced.contains(wait_id)
    }

    /// A card opened. Resolves true when a notification was shown for it.
    pub fn opened(&self, prompt: BotNotificationCard<'_>) -> Pin<Box<dyn Future<Output = bool> + Send>> {
        let wait_id = prompt.wait_id().to_owned();
        let bot_id = prompt.bot_id().to_owned();
        let action = prompt.action();
        let known = self.knows(&wait_id);
        if known {
            return Box::pin(async { false });
        }
        // Claimed before any await, so two change events for one card post one notification.
        self.remember(&wait_id);
        let this = self.clone();
        Box::pin(async move {
            if (this.deps.is_app_focused)() {
                return false;
            }
            let name = match (this.deps.bot_name)(&bot_id).await {
                Some(name) => name.trim().to_owned(),
                None => String::new(),
            };
            if name.is_empty() {
                return false;
            }
            // Read before the last looks at the card and the window, which may change meanwhile.
            let previews = (this.deps.previews_enabled)();
            if let Some(is_pending) = &this.deps.is_pending
                && !is_pending(&bot_id, &wait_id)
            {
                return false;
            }
            if (this.deps.is_app_focused)() {
                return false;
            }
            let banner = format_notification(
                &name,
                "Your Bot",
                &format!("{name} needs you to: {action}"),
                NotificationCategory::NeedsInput,
                previews,
            );
            let on_click_owner = this.deps.on_click.clone();
            let on_click_bot = bot_id.clone();
            let error_this = this.clone();
            let on_click = Arc::new(move || {
                let owner = Arc::clone(&on_click_owner);
                let bot_id = on_click_bot.clone();
                let reporter = error_this.clone();
                match tokio::runtime::Handle::try_current() {
                    Ok(handle) => {
                        handle.spawn(async move {
                            if let Err(error) = owner(&bot_id).await {
                                reporter.report("navigation", error.message().to_owned());
                            }
                        });
                    }
                    Err(_) => reporter.report("navigation", "Aiden is not running.".to_owned()),
                }
            });
            let shown = (this.deps.show)(BotHandoffNotification { title: banner.title, body: banner.body, on_click });
            if let Err(error) = shown {
                this.report("delivery", error);
                return false;
            }
            true
        })
    }
}

/// Offer every card `handoffs` opens to `notifier`.
pub fn watch_bot_handoffs(
    handoffs: &BotHandoffs,
    notifier: &BotHandoffNotifier,
) -> crate::bot_handoffs::HandoffUnsubscribe {
    let handoffs_for_listener = handoffs.clone();
    let notifier = notifier.clone();
    handoffs.on_change(move |bot_id| {
        for prompt in handoffs_for_listener.pending(Some(bot_id)) {
            let notifier = notifier.clone();
            let spawn = async move {
                let _ = notifier.opened(BotNotificationCard::Handoff(&prompt)).await;
            };
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(spawn);
            }
        }
    })
}

/// Access cards share delivery, focus rechecks and attempt-id deduplication.
pub fn watch_bot_access_requests(
    requests: &BotAccessRequests,
    notifier: &BotHandoffNotifier,
) -> crate::bot_access_requests::AccessUnsubscribe {
    let requests_for_listener = requests.clone();
    let notifier = notifier.clone();
    requests.on_change(move |bot_id| {
        for request in requests_for_listener.pending(Some(bot_id)) {
            let notifier = notifier.clone();
            let spawn = async move {
                let _ = notifier.opened(BotNotificationCard::Access(&request)).await;
            };
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(spawn);
            }
        }
    })
}
