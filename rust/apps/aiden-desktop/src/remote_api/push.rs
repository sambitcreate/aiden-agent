//! Alerts on paired phones while their app is closed (contract revision 76, `docs/push.md`).
//!
//! One push service per runtime hears this app's runs, Bot messages and Bots waiting for the
//! person. It sends nothing while the build names no relay.

use std::sync::{Arc, OnceLock};

use aiden_bot_runtime::bot_handoffs::BotHandoffs;
use aiden_bots::bot_store::BotStore;
use aiden_bots::delivery::funnel::BotDeliveryInput;
use aiden_remote_server::push::host::HostPush;
use aiden_remote_server::push::{PushRegistry, PushRoutes, PushSender, PushService, PushServiceDeps};

use super::inbox_hints::ServedChats;
use super::{DesktopRemoteRuntime, lock};

/// Where the Bot delivery funnel sends what a phone should hear; silent until the Remote runtime
/// follows it.
#[derive(Clone, Default)]
pub struct BotPushSink(Arc<OnceLock<HostPush>>);

impl BotPushSink {
    /// The funnel's `push`.
    pub fn deliver(&self, input: &BotDeliveryInput) {
        if let Some(push) = self.0.get() {
            push.deliver(input);
        }
    }
}

/// What this app's Bots tell the push service.
pub struct BotPushSources {
    /// The Bots' names.
    pub bots: Arc<BotStore>,
    /// Bots waiting for the person at this computer.
    pub handoffs: Arc<BotHandoffs>,
    /// The delivery funnel's messages.
    pub sink: BotPushSink,
}

/// The runtime's alerts and the routes phones register through.
pub(super) struct DesktopPush {
    host: HostPush,
    routes: Arc<PushRoutes>,
}

impl DesktopRemoteRuntime {
    /// `/device/push*`, built once per runtime and following this app from then on.
    pub fn push(
        self: &Arc<Self>,
        registry: Arc<dyn PushRegistry>,
        instance_id: &str,
        runtime: tokio::runtime::Handle,
    ) -> Arc<PushRoutes> {
        let mut created = false;
        let push = self.push.get_or_init(|| {
            created = true;
            let clock = Arc::clone(&self.deps.clock);
            let service = PushService::new(PushServiceDeps {
                registry,
                sender: Arc::clone(&self.deps.push_sender),
                random: Arc::clone(&self.deps.random),
                now: Arc::new(move || clock.now_ms()),
                instance_id: instance_id.to_owned(),
            });
            let bots = self.deps.bot_push.as_ref().map(|sources| Arc::clone(&sources.bots));
            let name = Arc::new(move |bot_id: &str| Some(bots.as_ref()?.get(bot_id).ok()??.name));
            let chats = Arc::new(ServedChats(Arc::downgrade(self)));
            let host = HostPush::new(service.clone(), chats, name, instance_id, runtime);
            DesktopPush { host, routes: PushRoutes::new(service) }
        });
        if created {
            if let Some(journal) = self.deps.run_records.journal() {
                lock(&self.host_feed_hooks).push(push.host.follow_runs(journal));
            }
            if let Some(sources) = &self.deps.bot_push {
                sources.sink.0.set(push.host.clone()).ok();
                let (host, handoffs) = (push.host.clone(), Arc::downgrade(&sources.handoffs));
                let stop = sources.handoffs.on_change(move |bot_id| {
                    let waiting = handoffs.upgrade().map(|handoffs| handoffs.pending(Some(bot_id)));
                    let ids = waiting.into_iter().flatten().map(|wait| wait.wait_id).collect();
                    host.hand_off(bot_id, ids);
                });
                lock(&self.host_feed_hooks).push(Box::new(move || stop.call()));
            }
        }
        Arc::clone(&push.routes)
    }

    /// Ends sends in flight and forgets the Live Activities (Remote Access turned off, or quit).
    pub fn suspend_push(&self) {
        if let Some(push) = self.push.get() {
            push.host.service().suspend();
        }
    }

    /// Sends again (Remote Access is back on).
    pub fn resume_push(&self) {
        if let Some(push) = self.push.get() {
            push.host.service().resume();
        }
    }

    /// Forgets a revoked phone's Live Activities; its registration goes with its state record.
    pub(super) fn revoke_push_device(&self, device_id: &str) {
        if let Some(push) = self.push.get() {
            push.host.service().revoke_device(device_id);
        }
    }
}
