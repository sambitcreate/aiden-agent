//! A sign-in card's Open on the Bot's own computer
//! (`main/services/bot-runtime/bot-computer-handoff.ts`).

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_bot_computers::control::BotComputerControlRegistry;
use aiden_bot_computers::guest_driver_install::guest_driver_suspend_script;
use aiden_bot_computers::ssh::quote_remote_arg;
use aiden_bot_computers::types::{
    BotComputerConnection, BotComputerError, BotComputerGuestCommandResult, BotComputerStartReason, BotComputerStatus,
    BotComputerTakeOverSource,
};

use crate::bot_handoffs::BotHandoffs;
use crate::error::{BotError, BotResult};

/// Safari's bundle id: the sign-in page opens there, whatever the default browser is.
pub const BOT_COMPUTER_SIGN_IN_BROWSER: &str = "com.apple.Safari";
const GUEST_COMMAND_TIMEOUT_MS: u64 = 30_000;
const GUEST_COMMAND_OUTPUT_BYTES: usize = 4_096;

/// The guest command that opens the sign-in page.
pub fn bot_computer_sign_in_open_script(url: &str) -> String {
    format!("/usr/bin/open -b {BOT_COMPUTER_SIGN_IN_BROWSER} {}", quote_remote_arg(url))
}

/// Host operations the hand-off opener uses.
pub trait BotComputerHandoffHost: Send + Sync {
    /// The Bot's computer status.
    fn computer(&self, bot_id: &str) -> Pin<Box<dyn Future<Output = Option<BotComputerStatus>> + Send>>;
    /// Ensure running for the viewer.
    fn ensure_running(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
    ) -> Pin<Box<dyn Future<Output = Result<BotComputerConnection, BotComputerError>> + Send>>;
    /// Run one guest command.
    fn run_guest_command(
        &self,
        bot_id: &str,
        command: &str,
        timeout_ms: u64,
        max_output_bytes: usize,
    ) -> Pin<Box<dyn Future<Output = Result<BotComputerGuestCommandResult, BotComputerError>> + Send>>;
}

/// `BotComputerHandoffDeps`.
#[derive(Clone)]
pub struct BotComputerHandoffDeps {
    /// Host operations.
    pub host: Arc<dyn BotComputerHandoffHost>,
    /// Control lock registry.
    pub control: BotComputerControlRegistry,
    /// The Bot's waiting hand-offs.
    pub handoffs: BotHandoffs,
    /// Bot computers are on.
    pub enabled: bool,
    /// Why an Open opened nothing.
    pub on_error: Option<Arc<dyn Fn(String) + Send + Sync>>,
}

type HeldSet = Arc<Mutex<HashSet<String>>>;

fn held_key(bot_id: &str, wait_id: &str) -> String {
    format!("{bot_id}\u{0}{wait_id}")
}

fn release(deps: &BotComputerHandoffDeps, held: &HeldSet, bot_id: &str, wait_id: &str) {
    let removed = {
        let mut set = held.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        set.remove(&held_key(bot_id, wait_id))
    };
    if !removed {
        return;
    }
    if deps.control.controller(bot_id) == aiden_bot_computers::shared::BotComputerController::Person
        && deps.control.taken_over_by(bot_id) == Some(BotComputerTakeOverSource::SignIn)
    {
        deps.control.give_back(bot_id);
    }
}

async fn run_guest(deps: &BotComputerHandoffDeps, bot_id: &str, command: &str, what: &str) -> BotResult<()> {
    let result =
        deps.host.run_guest_command(bot_id, command, GUEST_COMMAND_TIMEOUT_MS, GUEST_COMMAND_OUTPUT_BYTES).await;
    match result {
        Ok(result) if result.exit_code == Some(0) => Ok(()),
        Ok(result) => {
            let code = result.exit_code.map_or_else(|| "none".to_owned(), |code| code.to_string());
            Err(BotError::new(format!("The Bot's computer couldn't {what} (exit {code}).")))
        }
        Err(error) => Err(BotError::new(error.message)),
    }
}

/// `BotComputerHandoffOpener`.
pub type BotComputerHandoffOpener =
    Arc<dyn Fn(String, String, Option<String>) -> Pin<Box<dyn Future<Output = BotResult<bool>> + Send>> + Send + Sync>;

/// `createBotComputerHandoffOpener`.
pub fn create_bot_computer_handoff_opener(deps: BotComputerHandoffDeps) -> BotComputerHandoffOpener {
    let held: HeldSet = Arc::new(Mutex::new(HashSet::new()));
    let listener_deps = deps.clone();
    let listener_held = Arc::clone(&held);
    let _ = deps.handoffs.on_settled(move |prompt, _answer| {
        let deps = listener_deps.clone();
        let held = Arc::clone(&listener_held);
        let bot_id = prompt.bot_id.clone();
        let wait_id = prompt.wait_id.clone();
        let settle = move || {
            if deps.handoffs.get(&bot_id, &wait_id).is_none() {
                release(&deps, &held, &bot_id, &wait_id);
            }
        };
        // A card can also settle outside a runtime (its Bot stopped or was deleted from the window):
        // the Bot's screen must be given back then too.
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => drop(handle.spawn(async move { settle() })),
            Err(_) => drop(std::thread::spawn(settle)),
        }
    });
    Arc::new(move |bot_id, wait_id, url| {
        let deps = deps.clone();
        let held = Arc::clone(&held);
        Box::pin(async move {
            if !deps.enabled || deps.handoffs.get(&bot_id, &wait_id).is_none() {
                return Ok(false);
            }
            let has_computer = match deps.host.computer(&bot_id).await {
                Some(_) => true,
                None => return Ok(false),
            };
            if !has_computer {
                return Ok(false);
            }
            match deps.host.ensure_running(&bot_id, BotComputerStartReason::Viewer).await {
                Ok(_) => {}
                Err(error) => {
                    if let Some(report) = &deps.on_error {
                        report(error.message);
                    }
                    return Ok(false);
                }
            }
            if deps.control.controller(&bot_id) != aiden_bot_computers::shared::BotComputerController::Person {
                deps.control.take_over(&bot_id, BotComputerTakeOverSource::SignIn);
                held.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(held_key(&bot_id, &wait_id));
            }
            let commands = {
                let mut commands = vec![(guest_driver_suspend_script(), "stop its screen helper")];
                if let Some(url) = &url {
                    commands.push((bot_computer_sign_in_open_script(url), "open the page"));
                }
                commands
            };
            for (command, what) in commands {
                if let Err(error) = run_guest(&deps, &bot_id, &command, what).await {
                    release(&deps, &held, &bot_id, &wait_id);
                    if let Some(report) = &deps.on_error {
                        report(error.message().to_owned());
                    }
                    return Ok(false);
                }
            }
            if deps.handoffs.get(&bot_id, &wait_id).is_none() {
                release(&deps, &held, &bot_id, &wait_id);
            }
            Ok(true)
        })
    })
}
