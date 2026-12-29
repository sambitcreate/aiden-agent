//! Desktop host of the MCP Apps connectors show (`main/services/mcp-apps-main.ts` and
//! `main/handlers/mcp-apps.ts`): the store in the profile, the chat's notification, the app's own
//! requests to its server, Aiden's approval policy for its tool calls, the note its model context
//! adds to the next turn, and the developer log.
//!
//! App content is untrusted. An app's frame reaches Aiden only through the transcript's host bridge,
//! and every request it makes is checked again here.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_bot_runtime::bot_extension::{BotExtensionRuntimeConfig, BotRuntimeToolFinishedFn};
use aiden_bot_runtime::bot_tool_policy::bot_turn_from_desktop;
use aiden_bot_runtime::mcp::apps::{McpAppBotPolicy, mcp_app_owner_exists};
use aiden_bots::bot_store::BotStore;
use aiden_chat_orchestration::child_chats::links::ChatLinkStore;
use aiden_chat_orchestration::mcp::{McpManager, load_mcp_servers_from_value};
use aiden_chat_orchestration::mcp_apps::{McpAppRequests, McpAppsLog, McpAppsPresenter, McpAppsTurn, mcp_apps_note};
use aiden_chat_orchestration::service::PublicToolCallIdFn;
use aiden_chats::store::ChatStore;
use aiden_config::PortableConfigStores;
use aiden_core::Clock;
use aiden_feature_transcript::mcp_app_frame::{self, McpAppReply};
use aiden_mcp::apps::store::McpAppStore;
use aiden_shared::mcp_apps::{McpAppIndexEntryV1, mcp_app_bot_chat_id, mcp_app_bot_id_of};
use serde_json::json;

use crate::app::{App, AppEvent, UiEvent, UiSender};

mod access;
mod bot;
mod requests;

pub use bot::BotAppPorts;
pub use requests::{Saving, request};

/// Work of an app that needs the window.
#[derive(Debug)]
pub enum McpAppsEvent {
    /// `mcp:apps:changed`: the chat's list of apps changed.
    Changed { chat_id: String },
    /// The answer to a frame's request in `chat_id`.
    Reply { chat_id: String, reply: Box<McpAppReply> },
    /// An app's files are ready for the next system save panel, or all saved.
    SaveNext(Saving),
}

/// What the app's chats, connectors and approval policy are read from.
pub struct McpAppsDeps {
    /// `<userData>`: apps live in `<userData>/mcp-apps`.
    pub user_data: PathBuf,
    /// The person's home folder, where a folderless chat's hooks run.
    pub home: PathBuf,
    pub stores: Arc<PortableConfigStores>,
    pub chats: Arc<ChatStore>,
    pub mcp: Arc<McpManager>,
    pub links: Arc<ChatLinkStore>,
    pub hooks: aiden_hooks::HookService,
    pub bots: Arc<BotStore>,
    /// What a Bot's app policy reads.
    pub bot_ports: BotAppPorts,
    pub clock: Arc<dyn Clock>,
    pub ui: UiSender,
}

/// The app's MCP Apps: their store, their requests and their notes to the model.
pub struct ConnectorApps {
    presenter: McpAppsPresenter,
    access: Arc<access::ChatAccess>,
    requests: McpAppRequests,
    chats: Arc<ChatStore>,
    bots: Arc<BotStore>,
    swept: AtomicBool,
}

impl ConnectorApps {
    /// The MCP Apps host over the app's stores.
    pub fn new(deps: McpAppsDeps) -> Arc<Self> {
        let log: McpAppsLog = Arc::new(|event, detail| {
            eprintln!(
                "aiden: mcp-apps {event} {}",
                aiden_shared::redaction::redact_diagnostic_text(&detail.to_string())
            );
        });
        let store = {
            let log = Arc::clone(&log);
            // A Bot's conversation keeps its newest apps; say what went.
            let evicted = move |chat_id: &str, count: usize| {
                log("evicted", json!({ "botConversation": mcp_app_bot_id_of(chat_id).is_some(), "count": count }));
            };
            Arc::new(McpAppStore::with_clock(&deps.user_data, Arc::clone(&deps.clock)).on_evict(Box::new(evicted)))
        };
        let ui = deps.ui;
        let presenter = McpAppsPresenter {
            store: Arc::clone(&store),
            notify_changed: Arc::new(move |chat_id| {
                ui.send(UiEvent::App(AppEvent::McpApps(McpAppsEvent::Changed { chat_id: chat_id.to_owned() })));
            }),
            log: Arc::clone(&log),
            clock: Arc::clone(&deps.clock),
        };
        let access = Arc::new(access::ChatAccess {
            stores: deps.stores,
            chats: Arc::clone(&deps.chats),
            mcp: deps.mcp,
            links: deps.links,
            hooks: deps.hooks,
            home: deps.home,
            bots: McpAppBotPolicy::new(Arc::new(deps.bot_ports)),
        });
        let host = Arc::clone(&access) as Arc<dyn aiden_chat_orchestration::mcp_apps::McpAppRequestHost>;
        let requests = McpAppRequests::new(store, host, log, deps.clock);
        Arc::new(Self {
            presenter,
            access,
            requests,
            chats: deps.chats,
            bots: deps.bots,
            swept: AtomicBool::new(false),
        })
    }

    /// The store. Its first reader also removes the apps of chats and Bots whose delete could not
    /// finish.
    pub fn store(&self) -> Arc<McpAppStore> {
        let store = Arc::clone(&self.presenter.store);
        if !self.swept.swap(true, Ordering::Relaxed) && store.dir().exists() {
            let (sweep, chats, bots) = (Arc::clone(&store), Arc::clone(&self.chats), Arc::clone(&self.bots));
            // A chat or Bot that can't be read now keeps its apps.
            let chat = move |id: &str| !matches!(chats.get_meta(id), Ok(None));
            let bot = move |id: &str| !matches!(bots.get(id), Ok(None));
            let run = move || {
                sweep.sweep(|owner| mcp_app_owner_exists(owner, &chat, &bot));
            };
            drop(std::thread::Builder::new().name("aiden-mcp-apps-sweep".to_owned()).spawn(run));
        }
        store
    }

    /// `mcp:apps:list`: the chat's apps; none while its file can't be read.
    pub fn list(&self, chat_id: &str) -> Vec<McpAppIndexEntryV1> {
        self.store().index(chat_id).unwrap_or_default()
    }

    /// The app's own requests.
    pub fn requests(&self) -> &McpAppRequests {
        &self.requests
    }

    /// `createChatMcpAppsExtension`: one attended desktop turn's extension.
    pub fn turn_extension(
        self: &Arc<Self>,
        chat_id: &str,
        generation_id: &str,
        public_tool_call_id: PublicToolCallIdFn,
    ) -> Arc<dyn aiden_agent_runtime::RuntimeExtension> {
        self.store();
        let (apps, noted) = (Arc::downgrade(self), chat_id.to_owned());
        self.presenter.turn_extension(McpAppsTurn {
            chat_id: chat_id.to_owned(),
            generation_id: generation_id.to_owned(),
            public_tool_call_id,
            turn_note: Arc::new(move || {
                let (apps, chat_id) = (apps.upgrade(), noted.clone());
                Box::pin(async move { apps?.turn_note(&chat_id).await })
            }),
        })
    }

    /// `mcpAppsTurnNoteForChat`: what the chat's apps tell the model with the person's next message.
    pub async fn turn_note(&self, chat_id: &str) -> Option<String> {
        let store = self.store();
        // Most chats have no apps: skip reading the policy for them.
        if store.index(chat_id).ok()?.is_empty() {
            return None;
        }
        let admitted: HashSet<String> = self.access.admitted_servers(chat_id).await.ok()?;
        if admitted.is_empty() {
            return None;
        }
        mcp_apps_note(&store, chat_id, |server_id| admitted.contains(server_id))
    }

    /// `mcpAppsTurnNoteForBot`.
    pub async fn bot_turn_note(&self, bot_id: &str) -> Option<String> {
        self.turn_note(&mcp_app_bot_chat_id(bot_id)).await
    }

    /// `mcpAppBotToolFinished` over `takeBotMcpApp`: a Bot's call finished, and the app its result
    /// names goes in the Bot's conversation. Only a run the person started at this desk shows its
    /// app at once; any other app waits, unread, for Open app.
    pub fn bot_tool_finished(self: &Arc<Self>) -> BotRuntimeToolFinishedFn {
        let apps = Arc::downgrade(self);
        Arc::new(move |bot_id, call_id, details, request_ids| {
            let Some(apps) = apps.upgrade() else { return };
            apps.store();
            let (bot_id, call_id, details) = (bot_id.to_owned(), call_id.to_owned(), details.clone());
            let attended = bot_turn_from_desktop(request_ids);
            tokio::spawn(async move {
                apps.presenter.present_for_bot(&bot_id, &call_id, Some(&details), attended).await;
            });
        })
    }

    /// `deleteChatMcpApps`: a deleted chat's apps and their stored context go with it.
    pub fn delete_chat(&self, chat_id: &str) -> Result<(), String> {
        self.presenter.store.delete_chat(chat_id)
    }

    /// `deleteBotMcpApps`: the apps of a deleted Bot's conversation go with it.
    pub fn delete_bot(&self, bot_id: &str) -> Result<(), String> {
        self.delete_chat(&mcp_app_bot_chat_id(bot_id))
    }
}

/// Shows the apps a Bot's calls name, and puts what they told the model after its turns' tails.
pub fn connect_bot(config: &mut BotExtensionRuntimeConfig, apps: Option<Arc<ConnectorApps>>, bot_id: &str) {
    let Some(apps) = apps else { return };
    config.tool_finished = Some(apps.bot_tool_finished());
    let (tail, bot_id) = (config.prompt_tail.take(), bot_id.to_owned());
    config.prompt_tail = Some(Arc::new(move |tool_names: &[String]| {
        let tail = tail.as_ref().map(|tail| tail(tool_names));
        let (apps, bot_id) = (Arc::clone(&apps), bot_id.clone());
        Box::pin(async move {
            let tail = match tail {
                Some(tail) => tail.await?,
                None => String::new(),
            };
            Ok(match apps.bot_turn_note(&bot_id).await {
                Some(note) if tail.is_empty() => note,
                Some(note) => format!("{tail}\n\n{note}"),
                None => tail,
            })
        })
    }));
}

/// The connections to the connectors of `stores`, which may show apps.
pub fn manager(
    stores: &Arc<PortableConfigStores>,
    paths: &crate::app::AppPaths,
    env: &crate::app::LaunchEnv,
) -> Arc<McpManager> {
    let stores = Arc::clone(stores);
    let servers = move || stores.portable.load().map(|doc| load_mcp_servers_from_value(&doc)).unwrap_or_default();
    let approvals = paths.user_data.join("mcp-stdio-approvals.json");
    let manager = McpManager::new(Arc::new(servers), approvals, env.env_snapshot.clone(), env.clock.clone());
    Arc::new(manager.with_connector_apps())
}

/// The MCP Apps host over `services`, attached to the turns and Bots that show apps.
pub fn attach(
    services: &crate::app::Services,
    paths: &crate::app::AppPaths,
    clock: Arc<dyn Clock>,
    hooks: &aiden_hooks::HookService,
) {
    let bots = &services.bots.runtime;
    let apps = ConnectorApps::new(McpAppsDeps {
        user_data: paths.user_data.clone(),
        home: paths.home.clone(),
        stores: Arc::clone(&services.stores),
        chats: Arc::clone(&services.chats),
        mcp: Arc::clone(&services.mcp),
        links: Arc::clone(&services.child_chats.links),
        hooks: hooks.clone(),
        bots: Arc::clone(&bots.bot_store),
        bot_ports: BotAppPorts {
            app_service: bots.app_service.clone(),
            authority: Arc::clone(&bots.authority),
            rules: Arc::clone(&bots.rule_store),
            stores: Arc::clone(&services.stores),
            hooks: hooks.clone(),
        },
        clock,
        ui: services.ui.clone(),
    });
    services.extensions.set_mcp_apps(Arc::clone(&apps));
    bots.services.set_mcp_apps(apps);
}

/// Applies one [`McpAppsEvent`].
pub fn apply_event(app: &mut App, event: McpAppsEvent, tx: &mut rune::Tx) {
    match event {
        McpAppsEvent::Changed { chat_id } => mcp_app_frame::index_changed(app, &chat_id),
        McpAppsEvent::Reply { chat_id, reply } => mcp_app_frame::deliver(app, &chat_id, *reply),
        McpAppsEvent::SaveNext(save) => requests::save_next(app, save, tx),
    }
}
