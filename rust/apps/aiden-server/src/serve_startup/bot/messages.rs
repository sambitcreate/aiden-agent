//! What one Bot of `aiden serve` writes to another (`createBotMessageLifecycle` and `roster` in
//! `packages/cli/src/bot-durable.ts:198-246`): the message is saved, the other Bot answers it in a turn
//! of its own, and the answer starts a turn of the sender.

use aiden_bot_runtime::bot_message_sessions::{
    BotCourierApprovals, BotSessionServiceCourierAdapter, tokio_bot_message_timer,
};
use aiden_bot_runtime::tools::BotToolCandidate;
use aiden_bot_runtime::tools::host::message_bot_offer_candidate;
use aiden_bots::messages::candidate::{MessageBotOfferBot, MessageBotOfferDeps};
use aiden_bots::messages::courier::{
    BotMessageCourier, BotMessageCourierDeps, BotMessagePost, BotMessagePostResult, BotMessageRefusal,
    BotMessageStateListener,
};
use aiden_bots::messages::ledger::{BotMessageLedgerOptions, create_bot_message_ledger};
use aiden_bots::messages::lifecycle::{BotMessageLifecycle, BotMessageLifecycleOptions};
use aiden_bots::messages::roster::{BotRosterDeps, BotRosterEntry, BotRosterSpendingError, project_bot_message_roster};
use aiden_bots::messages::tool::MessageBotToolDeps;

use super::super::*;
use super::host::STOPPING;
use super::inventory::blocking_here;
use super::old_folder::remove_file;

fn report(error: &str) {
    eprintln!("aiden: Bot messages: {}", aiden_shared::redaction::redact_diagnostic_text(error));
}

fn unavailable(message: impl Into<String>) -> BotMessagePostResult {
    BotMessagePostResult::Refused {
        code: BotMessageRefusal::Unavailable,
        message: message.into(),
        retry_after: None,
        bots: None,
    }
}

/// What earlier versions of this server kept in the ledger's place: a list of the messages they had
/// already sent.
const OLD_MESSAGES: &str = "bot-messages.json.serve-old";

/// Moves such a list out of the way. The ledger can't read it, and would turn the messages off.
fn set_old_messages_aside(file: &Path) -> Result<(), String> {
    let Some(kept) = read_json::<Value>(file)? else { return Ok(()) };
    if kept["messages"].is_array() && kept.get("rows").is_none() {
        fs::rename(file, file.with_file_name(OLD_MESSAGES)).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// The messages between the Bots of one server.
pub(in crate::serve_startup) struct BotMessages {
    lifecycle: BotMessageLifecycle,
    /// Whether it follows the Bots. Held while it starts, so that a server that stops waits for that.
    started: Mutex<bool>,
}

impl BotRosterDeps for CliBots {
    fn paused(&self, id: &str) -> Result<bool, String> {
        self.is_paused(id)
    }

    fn has_model(&self, id: &str) -> Result<bool, String> {
        if self.capability_store.get_bot_model_authority(id).map_err(|error| error.to_string())?.is_none() {
            return Ok(false);
        }
        self.authority.admit(id).map(|_| true)
    }

    fn spending_refusal(&self, id: &str, name: &str) -> Result<Option<String>, BotRosterSpendingError> {
        self.spending.refusal(id, Some(name), None).map_err(BotRosterSpendingError::Other)
    }

    fn report(&self, id: &str, error: &str) {
        report(&format!("Bot {id} can't be reached: {error}"));
    }
}

impl CliBots {
    /// The Bots a Bot may write to, and why one can't be reached now.
    fn message_roster(&self) -> Result<Vec<BotRosterEntry>, String> {
        let bots = self.bot_store.list().map_err(|error| error.to_string())?;
        Ok(project_bot_message_roster(&bots, self))
    }

    fn messages(self: &Arc<Self>) -> Arc<BotMessages> {
        let create = || {
            let courier = Arc::new(self.courier());
            let lifecycle = BotMessageLifecycle::new(BotMessageLifecycleOptions {
                create: Arc::new(move || Arc::clone(&courier) as _),
                report: Arc::new(report),
            });
            Arc::new(BotMessages { lifecycle, started: Mutex::default() })
        };
        Arc::clone(self.messages.get_or_init(create))
    }

    fn courier(self: &Arc<Self>) -> BotMessageCourier {
        let runtime = tokio::runtime::Handle::current();
        let file = self.agent_dir.join("bots").join("bot-messages.json");
        // A file that can't be read is the ledger's to report.
        drop(set_old_messages_aside(&file).inspect_err(|error| report(error)));
        let (saved, now) = (Arc::clone(&self.clock), Arc::clone(&self.clock));
        // This server owns the messages, so they don't hold on to it.
        let (roster, switch) = (Arc::downgrade(self), Arc::downgrade(self));
        let (known, host, wakes) = (Arc::clone(&self.bot_store), Arc::clone(&self.host), runtime.clone());
        BotMessageCourier::new(BotMessageCourierDeps {
            ledger: create_bot_message_ledger(BotMessageLedgerOptions::new(
                move || file.clone(),
                move || saved.now_ms(),
            )),
            sessions: Arc::new(BotSessionServiceCourierAdapter::new(self.bot_service.clone(), runtime.clone())),
            roster: Arc::new(move || roster.upgrade().ok_or_else(|| STOPPING.to_owned())?.message_roster()),
            bot_exists: Some(Arc::new(move |bot_id| {
                known.get(bot_id).map(|bot| bot.is_some()).map_err(|error| error.to_string())
            })),
            enabled: Arc::new(move || switch.upgrade().is_some_and(|bots| bots.global_bot_messaging_enabled())),
            approvals: Arc::new(BotCourierApprovals::new(self.approvals.clone())),
            on_state_change: Arc::new(move |listener: BotMessageStateListener| {
                let wakes = wakes.clone();
                let follows = host.on_state(Arc::new(move |bot_id, _| {
                    // It reads the Bot again, and the turn that tells this may hold it.
                    let (listener, bot_id) = (Arc::clone(&listener), bot_id.to_owned());
                    drop(wakes.spawn_blocking(move || listener(&bot_id)));
                }));
                Box::new(move || follows.call())
            }),
            // As on main's CLI, only the conversations tell the person of a message.
            deliver: None,
            now: Arc::new(move || now.now_ms()),
            set_timer: tokio_bot_message_timer(runtime),
            report: Some(Arc::new(report)),
        })
    }

    /// Goes on with the messages that wait for an answer, and follows the Bots from now on.
    pub(in crate::serve_startup) fn follow_messages(self: &Arc<Self>) {
        let messages = self.messages();
        let mut started = messages.started.lock().unwrap_or_else(PoisonError::into_inner);
        if !*started && !self.stopping.is_cancelled() && self.bot_service.has_sessions() {
            blocking_here(|| messages.lifecycle.start());
            *started = true;
        }
    }

    /// `bots enable-durable` turns the Bots on in a server that runs already.
    fn open_sessions(&self) -> Result<(), String> {
        if self.bot_service.has_sessions() {
            return Ok(());
        }
        let runtime = tokio::runtime::Handle::current();
        blocking_here(|| runtime.block_on(self.bot_service.initialize())).map(drop)
    }

    /// Takes one Bot's message to another. It is saved when this returns, and answered later.
    pub fn post_bot_message(self: &Arc<Self>, message: BotMessagePost) -> BotMessagePostResult {
        self.host.bind(self);
        if let Err(error) = self.open_sessions() {
            return unavailable(error);
        }
        self.follow_messages();
        blocking_here(|| self.messages().lifecycle.post(message))
    }

    /// Removes what a deleted Bot wrote and was written.
    pub(in crate::serve_startup) fn forget_messages(self: &Arc<Self>, bot_id: &str) -> Result<(), String> {
        blocking_here(|| self.messages().lifecycle.forget_bot(bot_id))?;
        remove_file(&self.agent_dir.join("bots").join(OLD_MESSAGES))
    }

    /// Takes no more messages. The ones that wait for an answer go on at the next start.
    pub(in crate::serve_startup) fn stop_messages(&self) {
        if let Some(messages) = self.messages.get() {
            // One that starts right now is waited for.
            let _started = messages.started.lock().unwrap_or_else(PoisonError::into_inner);
            blocking_here(|| messages.lifecycle.dispose());
        }
    }

    /// `message_bot`, when the person's switch and this Bot's own setting allow it.
    pub(in crate::serve_startup) fn message_tool(
        self: &Arc<Self>,
        bot_id: &str,
    ) -> Result<Option<BotToolCandidate>, String> {
        let (posts, lists) = (Arc::downgrade(self), Arc::downgrade(self));
        let (switch, bots) = (Arc::downgrade(self), Arc::clone(&self.bot_store));
        message_bot_offer_candidate(
            bot_id,
            &MessageBotOfferDeps {
                tool: MessageBotToolDeps::new(
                    Arc::new(move |message| match posts.upgrade() {
                        Some(bots) => bots.post_bot_message(message),
                        None => unavailable(STOPPING),
                    }),
                    Arc::new(move || lists.upgrade().ok_or_else(|| STOPPING.to_owned())?.message_roster()),
                ),
                messaging_enabled: Arc::new(move || {
                    Ok(switch.upgrade().is_some_and(|bots| bots.global_bot_messaging_enabled()))
                }),
                bot: Arc::new(move |id| {
                    let bot = bots.get(id).map_err(|error| error.to_string())?;
                    Ok(bot.map(|bot| MessageBotOfferBot { messages_other_bots: bot.messages_other_bots }))
                }),
            },
        )
    }
}
