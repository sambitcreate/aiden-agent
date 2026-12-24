//! What the Bots of `aiden serve` tell the person: each finished routine goes through the delivery log
//! and the Bot's quiet hours and daily limit, then to paired phones (`deliveryFunnel` in
//! `packages/cli/src/bots.ts`). A server shows no banner.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_bots::bot_store::BotStore;
use aiden_bots::delivery::{
    BotDeliveryClass, BotDeliveryFunnel, BotDeliveryFunnelDeps, BotDeliveryInput, BotDeliveryLog, BotDeliveryOutcome,
    BotDeliveryRoutineTask, StoredBotDeliveryGate,
};
use aiden_bots::scheduled_routines::BotRoutineDeliveryInput;
use aiden_core::Clock;
use aiden_remote_server::push::host::HostPush;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// How soon and how late held messages are looked at again.
const FLUSH_WAITS: (i64, i64) = (1_000, 5 * 60_000);
const FLUSH_AFTER_ERROR: Duration = Duration::from_secs(60);

/// The Bots' delivery log and what follows it.
pub(super) struct CliBotDeliveries {
    log: BotDeliveryLog,
    funnel: Arc<BotDeliveryFunnel>,
    push: Arc<Mutex<Option<HostPush>>>,
    clock: Arc<dyn Clock>,
    /// A message was held, or phones can hear held ones now.
    held: Notify,
}

impl CliBotDeliveries {
    pub(super) fn new(agent_dir: &Path, bots: &Arc<BotStore>, clock: Arc<dyn Clock>) -> Self {
        let time = Arc::clone(&clock);
        let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(move || time.now_ms());
        let dir = agent_dir.to_path_buf();
        let log = BotDeliveryLog::new(Arc::new(move || dir.clone()), Arc::clone(&now));
        let push: Arc<Mutex<Option<HostPush>>> = Arc::default();
        let (names, phones) = (Arc::clone(bots), Arc::clone(&push));
        let funnel = BotDeliveryFunnel::new(BotDeliveryFunnelDeps {
            log: log.clone(),
            gate: Arc::new(StoredBotDeliveryGate {
                bots: Arc::clone(bots),
                log: log.clone(),
                time_zone: aiden_schedule::tz::system_timezone,
            }),
            mac: Arc::new(|_| Ok(())),
            push: Some(Arc::new(move |input| {
                let phones = phones.lock().unwrap_or_else(PoisonError::into_inner).clone();
                if let Some(phones) = phones {
                    phones.deliver(input);
                }
            })),
            now,
            owns_peer_final: None,
            peer_publication: None,
            peer_settled: None,
            peer_pending: None,
            bot_name: Some(Arc::new(move |id| {
                names.get(id).map(|bot| bot.map(|bot| bot.name)).map_err(|error| error.to_string())
            })),
            in_front: None,
        });
        Self { log, funnel: Arc::new(funnel), push, clock, held: Notify::new() }
    }

    /// Records a finished routine and shows it now, or when the Bot may.
    pub(super) fn deliver(&self, input: BotRoutineDeliveryInput, notify: bool) -> Result<(), String> {
        let outcome = self.funnel.deliver(&BotDeliveryInput {
            bot_id: input.bot_id,
            class: BotDeliveryClass::RoutineResult,
            required_capability: None,
            dedupe_key: input.dedupe_key,
            title: input.title,
            body: input.body,
            status: input.status,
            routine_task: Some(BotDeliveryRoutineTask { id: input.task_id, notify }),
            request_id: Some(input.request_id),
            chat_id: None,
            quiet: None,
            publication: None,
        })?;
        if outcome == BotDeliveryOutcome::Deferred {
            self.held.notify_one();
        }
        Ok(())
    }

    /// Alerts phones through `push`, or no longer (`setPushDeliverySink`).
    pub(super) fn set_push(&self, push: Option<HostPush>) {
        let follows = push.is_some();
        *self.push.lock().unwrap_or_else(PoisonError::into_inner) = push;
        if follows {
            self.held.notify_one();
        }
    }

    /// Shows held messages once they are due, until `stop`.
    pub(super) async fn show_held(self: Arc<Self>, stop: CancellationToken) {
        let mut wait: Option<Duration> = None;
        loop {
            let due = async {
                match wait {
                    Some(wait) => tokio::time::sleep(wait).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = stop.cancelled() => return,
                () = self.held.notified() => {}
                () = due => {}
            }
            let (funnel, now) = (Arc::clone(&self.funnel), self.clock.now_ms());
            wait = match tokio::task::spawn_blocking(move || funnel.flush(now)).await {
                Ok(Ok(next)) => next.map(|next| {
                    let left = (next - self.clock.now_ms()).clamp(FLUSH_WAITS.0, FLUSH_WAITS.1);
                    Duration::from_millis(left.unsigned_abs())
                }),
                Ok(Err(error)) => {
                    eprintln!("aiden: held Bot messages could not be shown: {error}");
                    Some(FLUSH_AFTER_ERROR)
                }
                Err(_) => Some(FLUSH_AFTER_ERROR),
            };
        }
    }

    /// Drops a deleted Bot's log; a message still on its way writes nothing.
    pub(super) fn forget_bot(&self, bot_id: &str) -> Result<(), String> {
        self.log.forget_bot(bot_id).map_err(|error| error.to_string())
    }
}
