//! A hand-off card's Open in the Bot's own browser (`main/services/bot-runtime/bot-browser-handoff.ts`).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_browser::types::BrowserHoldReason;
use serde_json::json;

use crate::bot_browser_types::{
    BotBrowserCommandContext, BotBrowserOwner, BotBrowserService, BrowserOwnerMint, BrowserServiceLoader,
};
use crate::bot_handoffs::BotHandoffs;
use crate::contracts::BotHandoffSource;
use crate::error::{BotError, BotResult};

/// Workspace lookup for a Bot.
pub type HandoffWorkspaceLookup =
    Arc<dyn Fn(&str) -> Pin<Box<dyn Future<Output = BotResult<Option<String>>> + Send>> + Send + Sync>;
/// Whether a Bot's access currently includes Browser.
pub type HandoffBrowserAccessLookup = Arc<dyn Fn(&str) -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;

/// `BotBrowserHandoffDeps`.
#[derive(Clone)]
pub struct BotBrowserHandoffDeps {
    /// The browser service loader.
    pub service: BrowserServiceLoader,
    /// The Bot's waiting hand-offs.
    pub handoffs: BotHandoffs,
    /// The Bot's browser workspace (`None` when the Bot is gone).
    pub workspace: HandoffWorkspaceLookup,
    /// Whether the Bot's access includes Browser right now.
    pub has_browser_access: HandoffBrowserAccessLookup,
    /// A live application document to own the browser when no window shows it.
    pub mint_owner: BrowserOwnerMint,
    /// A hold that couldn't be released.
    pub on_release_error: Option<Arc<dyn Fn(String) + Send + Sync>>,
}

/// `BotBrowserHandoffOpener`.
pub type BotBrowserHandoffOpener = Arc<
    dyn Fn(
            String,
            String,
            Option<String>,
            String,
            Option<BotBrowserOwner>,
        ) -> Pin<Box<dyn Future<Output = BotResult<bool>> + Send>>
        + Send
        + Sync,
>;

#[derive(Clone)]
struct HeldTab {
    workspace_id: String,
    tab_id: String,
}

#[derive(Clone)]
struct CardTabs {
    bot_id: String,
    wait_id: String,
    hold: String,
    tabs: Vec<HeldTab>,
}

type HeldMap = Arc<Mutex<HashMap<String, CardTabs>>>;

fn held_key(bot_id: &str, wait_id: &str) -> String {
    format!("{bot_id}\u{0}{wait_id}")
}

fn reason_for(hold: &str) -> BrowserHoldReason {
    if hold == "sign_in" { BrowserHoldReason::SignIn } else { BrowserHoldReason::Handoff }
}

fn other_holder(held: &HashMap<String, CardTabs>, bot_id: &str, wait_id: &str, tab: &HeldTab) -> Option<CardTabs> {
    held.values()
        .find(|card| {
            card.bot_id == bot_id
                && card.wait_id != wait_id
                && card.tabs.iter().any(|each| each.workspace_id == tab.workspace_id && each.tab_id == tab.tab_id)
        })
        .cloned()
}

async fn release(deps: &BotBrowserHandoffDeps, held: &HeldMap, bot_id: &str, wait_id: &str) {
    let removed = {
        let mut map = held.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = held_key(bot_id, wait_id);
        let card = map.remove(&key);
        if let Some(card) = &card {
            let mut handed_over: Vec<(HeldTab, CardTabs)> = Vec::new();
            for tab in &card.tabs {
                if let Some(next) = other_holder(&map, bot_id, wait_id, tab) {
                    handed_over.push((tab.clone(), next));
                }
            }
            Some((card.clone(), handed_over))
        } else {
            None
        }
    };
    let Some((card, handed_over)) = removed else { return };
    match (deps.service)().await {
        Err(error) => {
            if let Some(report) = &deps.on_release_error {
                report(error.message().to_owned());
            }
        }
        Ok(service) => {
            for (tab, next) in handed_over {
                service.hold(&tab.workspace_id, &tab.tab_id, &next.wait_id, reason_for(&next.hold), false);
            }
            let mut workspaces: Vec<String> = Vec::new();
            for tab in &card.tabs {
                if !workspaces.contains(&tab.workspace_id) {
                    workspaces.push(tab.workspace_id.clone());
                }
            }
            for workspace in workspaces {
                service.release(&workspace, wait_id);
            }
        }
    }
}

async fn reopen(service: &Arc<dyn BotBrowserService>, held: &HeldMap, key: &str, workspace_id: &str) -> Option<String> {
    let tabs = held
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(key)
        .map(|card| card.tabs.clone())
        .unwrap_or_default();
    for tab in tabs {
        if tab.workspace_id != workspace_id {
            continue;
        }
        let result = service
            .command(
                workspace_id,
                json!({ "action": "select", "tabId": tab.tab_id }),
                BotBrowserCommandContext { source: "user".to_owned(), ..Default::default() },
            )
            .await;
        if result.is_ok() {
            return Some(tab.tab_id);
        }
        let mut map = held.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(card) = map.get_mut(key) {
            card.tabs.retain(|each| !(each.workspace_id == tab.workspace_id && each.tab_id == tab.tab_id));
            if card.tabs.is_empty() {
                map.remove(key);
            }
        }
    }
    None
}

/// `createBotBrowserHandoffOpener`.
pub fn create_bot_browser_handoff_opener(deps: BotBrowserHandoffDeps) -> BotBrowserHandoffOpener {
    let held: HeldMap = Arc::new(Mutex::new(HashMap::new()));
    let listener_deps = deps.clone();
    let listener_held = Arc::clone(&held);
    let _ = deps.handoffs.on_settled(move |prompt, _answer| {
        let deps = listener_deps.clone();
        let held = Arc::clone(&listener_held);
        let bot_id = prompt.bot_id.clone();
        let wait_id = prompt.wait_id.clone();
        let spawn = async move {
            if deps.handoffs.get(&bot_id, &wait_id).is_none() {
                release(&deps, &held, &bot_id, &wait_id).await;
            }
        };
        // The person's answer in the window settles a card outside a runtime: the Bot gets its tab back
        // then too.
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => drop(handle.spawn(spawn)),
            Err(_) => drop(std::thread::spawn(move || {
                match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    Ok(runtime) => runtime.block_on(spawn),
                    Err(error) => eprintln!("aiden: A Bot's browser tab was not given back. {error}"),
                }
            })),
        }
    });
    Arc::new(move |bot_id, wait_id, url, hold, owner| {
        let deps = deps.clone();
        let held = Arc::clone(&held);
        Box::pin(async move {
            if hold == "handoff" && !(deps.has_browser_access)(&bot_id).await {
                return Ok(false);
            }
            let Some(workspace_id) = (deps.workspace)(&bot_id).await? else { return Ok(false) };
            let service = (deps.service)().await?;
            let document = match owner {
                Some(owner) => Some(owner),
                None => {
                    if service.has_owner(&workspace_id) {
                        None
                    } else {
                        (deps.mint_owner)()
                    }
                }
            };
            if document.is_none() && !service.has_owner(&workspace_id) {
                return Ok(false);
            }
            if let Some(document) = document {
                service.transfer_owner(&workspace_id, document);
            }
            let key = held_key(&bot_id, &wait_id);
            let Some(prompt) = deps.handoffs.get(&bot_id, &wait_id) else { return Ok(false) };
            let target = deps.handoffs.browser_target(&bot_id, &wait_id);
            let mut tab_id: Option<String> = if prompt.source == BotHandoffSource::Rule {
                let Some(target) = target else { return Ok(false) };
                if target.workspace_id != workspace_id {
                    return Ok(false);
                }
                let current = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    service.get_approval_target(&workspace_id, Some(&target.tab_id))
                })) {
                    Ok(current) => current,
                    Err(_) => return Ok(false),
                };
                if current.url != target.url || current.document_revision != target.document_revision {
                    return Ok(false);
                }
                Some(target.tab_id)
            } else {
                reopen(&service, &held, &key, &workspace_id).await
            };
            if tab_id.is_none() && url.is_none() {
                if hold == "sign_in" {
                    return Ok(false);
                }
                let Some(current) = service.get_state(&workspace_id).active_tab_id else { return Ok(false) };
                let result = service
                    .command(
                        &workspace_id,
                        json!({ "action": "select", "tabId": current }),
                        BotBrowserCommandContext { source: "user".to_owned(), ..Default::default() },
                    )
                    .await
                    .map_err(BotError::new)?;
                tab_id = result.tab_id.or(Some(current));
            } else if tab_id.is_none()
                && let Some(url) = url.as_deref()
            {
                let command = if hold == "sign_in" {
                    json!({ "action": "create", "url": url, "show": true })
                } else {
                    json!({ "action": "open_link", "url": url })
                };
                let result = service
                    .command(
                        &workspace_id,
                        command,
                        BotBrowserCommandContext { source: "user".to_owned(), ..Default::default() },
                    )
                    .await
                    .map_err(BotError::new)?;
                tab_id = result.tab_id;
            }
            let Some(tab_id) = tab_id else { return Ok(false) };
            service.hold(&workspace_id, &tab_id, &wait_id, reason_for(&hold), prompt.source == BotHandoffSource::Rule);
            {
                let mut map = held.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut tabs = map.get(&key).map(|card| card.tabs.clone()).unwrap_or_default();
                tabs.retain(|tab| !(tab.workspace_id == workspace_id && tab.tab_id == tab_id));
                tabs.push(HeldTab { workspace_id: workspace_id.clone(), tab_id });
                map.insert(key.clone(), CardTabs { bot_id: bot_id.clone(), wait_id: wait_id.clone(), hold, tabs });
            }
            if deps.handoffs.get(&bot_id, &wait_id).is_none() {
                release(&deps, &held, &bot_id, &wait_id).await;
            }
            Ok(true)
        })
    })
}
