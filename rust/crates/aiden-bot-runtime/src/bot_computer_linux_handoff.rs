//! A sign-in card's Open on the Bot's own Linux computer
//! (`main/services/bot-runtime/bot-computer-handoff.ts`).
//!
//! The person takes the computer over first, so no tool shows the model the screen while they sign
//! in. Before the page opens, the guest driver is stopped and every process of the Bots' shell user
//! is ended, so nothing a Bot started earlier runs while they type. When the card settles the
//! computer is given back, unless another card still holds it or the person has it some other way.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_bot_computers::control::BotComputerControlRegistry;
use aiden_bot_computers::guest_driver_install::guest_driver_suspend_script;
use aiden_bot_computers::linux::BOT_COMPUTER_LINUX_SHELL_USER;
use aiden_bot_computers::shared::BotComputerController;
use aiden_bot_computers::ssh::quote_remote_arg;
use aiden_bot_computers::types::{
    BotComputerConnection, BotComputerError, BotComputerGuestCommandResult, BotComputerStartReason, BotComputerStatus,
    BotComputerTakeOverSource,
};

use crate::bot_handoffs::BotHandoffs;
use crate::error::{BotError, BotResult};

/// The browser the sign-in page opens in.
pub const BOT_COMPUTER_SIGN_IN_BROWSER: &str = "chromium";
const GUEST_COMMAND_TIMEOUT_MS: u64 = 30_000;
const GUEST_COMMAND_OUTPUT_BYTES: usize = 4_096;

/// The guest command that ends every process of the Bots' shell user. It fails (76) when that user
/// is missing or any of its processes lives on, and then no page opens.
pub fn bot_computer_stop_shell_user_script() -> String {
    [
        format!("u={}", quote_remote_arg(BOT_COMPUTER_LINUX_SHELL_USER)).as_str(),
        r#"/usr/bin/id -u "$u" >/dev/null 2>&1 || exit 76"#,
        r#"if /usr/bin/pgrep -u "$u" >/dev/null 2>&1; then"#,
        r#"  /usr/bin/sudo -n /usr/bin/pkill -KILL -u "$u" >/dev/null 2>&1 || true"#,
        "  i=0",
        r#"  while /usr/bin/pgrep -u "$u" >/dev/null 2>&1 && [ "$i" -lt 20 ]; do"#,
        "    /bin/sleep 0.1",
        r#"    /usr/bin/sudo -n /usr/bin/pkill -KILL -u "$u" >/dev/null 2>&1 || true"#,
        "    i=$((i+1))",
        "  done",
        r#"  /usr/bin/pgrep -u "$u" >/dev/null 2>&1 && exit 76"#,
        "fi",
        "exit 0",
    ]
    .join("\n")
}

/// The guest command that opens the sign-in page on the computer's desktop. `url` is a checked https
/// origin.
pub fn bot_computer_sign_in_open_script(url: &str) -> String {
    let url = quote_remote_arg(url);
    [
        format!("b=$(command -v {BOT_COMPUTER_SIGN_IN_BROWSER} || command -v chromium-browser) || exit 127"),
        "u=$(/usr/bin/id -u) || exit 1".to_owned(),
        format!(
            "DISPLAY=:0 XAUTHORITY=\"$HOME/.Xauthority\" XDG_RUNTIME_DIR=\"/run/user/$u\" DBUS_SESSION_BUS_ADDRESS=\"unix:path=/run/user/$u/bus\" ACCESSIBILITY_ENABLED=1 GNOME_ACCESSIBILITY=1 nohup \"$b\" --new-window {url} </dev/null >/dev/null 2>&1 &"
        ),
    ]
    .join("\n")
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

/// The computer each open sign-in card holds, by card. Bots that share one can each have a card.
type Held = Arc<Mutex<HashMap<String, String>>>;

fn held_key(bot_id: &str, wait_id: &str) -> String {
    format!("{bot_id}\u{0}{wait_id}")
}

/// Lets go of what the card held. `now` is the computer it holds instead, if any.
fn hold(deps: &BotComputerHandoffDeps, held: &Held, bot_id: &str, wait_id: &str, now: Option<String>) {
    let unused = {
        let mut held = held.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = held_key(bot_id, wait_id);
        let before = match now {
            Some(now) => held.insert(key, now),
            None => held.remove(&key),
        };
        before.filter(|before| !held.values().any(|scope| scope == before))
    };
    // The person may have given it back already, or taken it again from the viewer. By computer, not
    // by Bot: the Bot may have moved to another one since.
    if let Some(scope) = unused
        && deps.control.controller_for_scope(&scope) == BotComputerController::Person
        && deps.control.taken_over_by_scope(&scope) == Some(BotComputerTakeOverSource::SignIn)
    {
        deps.control.give_back_scope(&scope);
    }
}

fn release(deps: &BotComputerHandoffDeps, held: &Held, bot_id: &str, wait_id: &str) {
    hold(deps, held, bot_id, wait_id, None);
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
    let held: Held = Arc::default();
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
            if deps.host.computer(&bot_id).await.is_none() {
                return Ok(false);
            }
            if let Err(error) = deps.host.ensure_running(&bot_id, BotComputerStartReason::Viewer).await {
                if let Some(report) = &deps.on_error {
                    report(error.message);
                }
                return Ok(false);
            }
            // A start can take long: the card may be gone by now, or the Bot on another computer.
            if deps.handoffs.get(&bot_id, &wait_id).is_none() {
                return Ok(false);
            }
            let Some(computer) = deps.host.computer(&bot_id).await else {
                return Ok(false);
            };
            // Before anything shows on the screen. A person already in control keeps it as they took it.
            let taken = deps.control.controller(&bot_id) != BotComputerController::Person;
            if taken {
                deps.control.take_over(&bot_id, BotComputerTakeOverSource::SignIn);
            }
            // Another card may already hold this computer: then it stays with the person until both settle.
            if taken || deps.control.taken_over_by(&bot_id) == Some(BotComputerTakeOverSource::SignIn) {
                hold(&deps, &held, &bot_id, &wait_id, Some(computer.computer_id));
            }
            let mut commands = vec![
                (guest_driver_suspend_script(), "stop its screen helper"),
                (bot_computer_stop_shell_user_script(), "stop its background processes"),
            ];
            if let Some(url) = &url {
                commands.push((bot_computer_sign_in_open_script(url), "open the page"));
            }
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
