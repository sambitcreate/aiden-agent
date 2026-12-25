//! What the desktop app and `aiden serve` tell their [`PushService`]: run changes, Bot messages
//! and Bots waiting for the person. Nothing here runs while no relay is set up or Remote Access is
//! off.

use std::sync::Arc;

use aiden_bots::delivery::funnel::BotDeliveryInput;
use aiden_bots::delivery::log::BotDeliveryClass;
use aiden_json::Value;
use aiden_remote_host::host_runs::HostRunRegistry;
use aiden_remote_host::inbox_hints::InboxHintChatSource;
use aiden_remote_host::util::BoxFut;
use tokio::runtime::Handle;

use super::events::{AlertBot, PushEvent, event_for_bot_handoff, event_for_bot_issue, event_for_bot_routine};
use super::service::{PushChats, PushService};
use crate::access::WorkspaceApiBuilder;

/// A Bot's display name, or `None` once it is deleted. May read the disk.
pub type BotNameFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// The chats the host lists for phones.
struct ListedChats(Arc<dyn InboxHintChatSource>);

impl PushChats for ListedChats {
    fn visible_title<'a>(&'a self, chat_id: &'a str) -> BoxFut<'a, Option<String>> {
        Box::pin(async move {
            let (summaries, bot_chats) = self.0.host_feed_chats().await.ok()?;
            if bot_chats.contains(chat_id) {
                return None;
            }
            let text = |summary: &Value, key: &str| summary.get(key).and_then(Value::as_str).map(str::to_owned);
            let listed = summaries.iter().find(|summary| text(summary, "id").as_deref() == Some(chat_id))?;
            Some(text(listed, "title").unwrap_or_else(|| "Aiden".to_owned()))
        })
    }
}

/// A host's alerts. Cheap to clone.
#[derive(Clone)]
pub struct HostPush {
    service: PushService,
    chats: Arc<dyn PushChats>,
    bot_name: BotNameFn,
    instance_id: Arc<str>,
    runtime: Handle,
}

impl HostPush {
    /// Alerts through `service` about the chats `chats` lists and the Bots `bot_name` knows. It
    /// sends nothing until its host serves: [`Self::while_served`], or the service's `resume`.
    pub fn new(
        service: PushService,
        chats: Arc<dyn InboxHintChatSource>,
        bot_name: BotNameFn,
        instance_id: &str,
        runtime: Handle,
    ) -> Self {
        service.suspend();
        Self { service, chats: Arc::new(ListedChats(chats)), bot_name, instance_id: instance_id.into(), runtime }
    }

    /// The service behind it.
    pub fn service(&self) -> &PushService {
        &self.service
    }

    /// Alerts about every later change of `journal`'s runs, until the returned function is called.
    pub fn follow_runs(&self, journal: &Arc<HostRunRegistry>) -> Box<dyn FnOnce() + Send> {
        let (push, runs) = (self.clone(), Arc::downgrade(journal));
        journal.on_change(Arc::new(move |summary, removed| {
            let Some(runs) = runs.upgrade().filter(|_| push.service.is_on()) else { return };
            let chats = Arc::clone(&push.chats);
            let change = push.service.note_run_change(summary, removed, chats, &|id| runs.pending_prompt(id));
            push.runtime.spawn(change);
        }))
    }

    /// `build`, with alerts sent only while its API is served.
    pub fn while_served(&self, build: WorkspaceApiBuilder) -> WorkspaceApiBuilder {
        let service = self.service.clone();
        Arc::new(move |instance_id| {
            let (service, api) = (service.clone(), build(instance_id));
            Box::pin(async move {
                let mut api = api.await?;
                service.resume();
                let settle = api.settle.take();
                api.settle = Some(Arc::new(move || {
                    service.suspend();
                    settle
                        .as_ref()
                        .map_or_else(|| Box::pin(std::future::ready(())) as BoxFut<'static, ()>, |settle| settle())
                }));
                Ok(api)
            })
        })
    }

    /// Alerts about a Bot message the delivery funnel shows now (`setBotDeliveryPushSink`).
    pub fn deliver(&self, input: &BotDeliveryInput) {
        let input = input.clone();
        self.notify(input.bot_id.clone(), move |bot| delivery_event(bot, &input).into_iter().collect());
    }

    /// Alerts about each wait of a Bot that needs the person at the computer.
    pub fn hand_off(&self, bot_id: &str, wait_ids: Vec<String>) {
        if wait_ids.is_empty() {
            return;
        }
        self.notify(bot_id.to_owned(), move |bot| {
            wait_ids.iter().map(|wait_id| event_for_bot_handoff(bot, wait_id)).collect()
        });
    }

    fn notify(&self, bot_id: String, events: impl FnOnce(AlertBot<'_>) -> Vec<PushEvent> + Send + 'static) {
        // Read now: what happens while Remote Access is off is not told once it is on again.
        if !self.service.is_on() {
            return;
        }
        let (push, names) = (self.clone(), Arc::clone(&self.bot_name));
        self.runtime.spawn(async move {
            let found = tokio::task::spawn_blocking(move || names(&bot_id).map(|name| (bot_id, name))).await;
            let Ok(Some((id, name))) = found else { return };
            for event in events(AlertBot { id: &id, name: &name, instance_id: &push.instance_id }) {
                push.service.notify(event).await;
            }
        });
    }
}

/// The alert for a delivered Bot message; heads-ups and peer replies have none.
fn delivery_event(bot: AlertBot<'_>, input: &BotDeliveryInput) -> Option<PushEvent> {
    if input.quiet == Some(true) {
        return None;
    }
    let id = input.request_id.as_deref().unwrap_or(&input.dedupe_key);
    match input.class {
        BotDeliveryClass::Issue => {
            let reminder = input.title.starts_with("Reminder:");
            Some(event_for_bot_issue(bot, id, &input.body, reminder, input.required_capability.as_deref()))
        }
        BotDeliveryClass::RoutineResult | BotDeliveryClass::Digest => {
            Some(event_for_bot_routine(bot, id, &input.title, &input.body, input.status == "failed"))
        }
        _ => None,
    }
}
