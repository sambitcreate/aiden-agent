//! Connect cards: what a card shows now, and the person's answer to one
//! (`connectCardStatus`, `grantBotConnection` and `dismissBotConnection` in `bot-session-main.ts`).
//! The chat in the window and a paired device read the same status.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use aiden_bot_runtime::live_projection::{BotConnectCardEntry, BotConnectCardStatus};
use aiden_bots::application_service::BotApplicationService;
use aiden_bots::connection_dismissals::BotConnectionDismissalStore;
use aiden_bots::suggest_connection::{
    BotConnectionReadinessDeps, ConnectCardEntry, ConnectCardStatus, ConnectCardStatusDeps, ConnectCardType,
    connection_source_id_for, is_bot_connection_ready, resolve_connect_card_status,
};
use aiden_config::PortableConfigStores;

use super::runtime::DESKTOP_AUDIENCE_ID;
use super::tools::{DesktopBotServices, configured_mcp_servers, connector_sign_in_unreadable, connector_signed_in};

const CONNECT_FIRST: &str = "Connect this app in Aiden first.";

/// What connect cards are checked against.
#[derive(Clone)]
pub struct ConnectCards {
    pub(super) stores: Arc<PortableConfigStores>,
    pub(super) app_service: BotApplicationService,
    pub(super) dismissals: Arc<BotConnectionDismissalStore>,
    pub(super) services: Weak<DesktopBotServices>,
}

impl ConnectCards {
    /// The app is set up in Aiden and usable.
    pub fn is_connected(&self, plugin_id: &str) -> bool {
        self.read_connected(plugin_id).unwrap_or(false)
    }

    /// Whether the app is usable, or an error when its key or sign-in could not be read.
    fn read_connected(&self, plugin_id: &str) -> Result<bool, String> {
        let Some(services) = self.services.upgrade() else { return Ok(false) };
        let unread = Arc::new(AtomicBool::new(false));
        let (key_unread, sign_in_unread) = (Arc::clone(&unread), Arc::clone(&unread));
        let manager = services.mcp_manager();
        let stores = Arc::clone(&self.stores);
        let (key_manager, oauth_manager) = (Arc::clone(&manager), manager);
        let ready = is_bot_connection_ready(
            plugin_id,
            &BotConnectionReadinessDeps {
                list_servers: Box::new(move || configured_mcp_servers(&stores)),
                has_preset_key: Box::new(move |server| {
                    let found = key_manager.preset_key_for(server).is_some();
                    key_unread.fetch_or(!found && key_manager.preset_key_unreadable(server), Ordering::Relaxed);
                    found
                }),
                has_oauth_tokens: Box::new(move |server, preset| {
                    let found = connector_signed_in(&oauth_manager, server, preset);
                    let unreadable = !found && connector_sign_in_unreadable(&oauth_manager, server);
                    sign_in_unread.fetch_or(unreadable, Ordering::Relaxed);
                    found
                }),
                host: aiden_mcp::presets::McpPresetHost::current(),
            },
        );
        if !ready && unread.load(Ordering::Relaxed) {
            Err("The app's key or sign-in could not be read.".to_owned())
        } else {
            Ok(ready)
        }
    }

    /// `connectCardStatus`: connected, connected but left out of this Bot's access, or answered
    /// with Not now.
    pub fn status(&self, bot_id: &str, plugin_id: &str, reason: &str, current: ConnectCardStatus) -> ConnectCardStatus {
        let card = ConnectCardEntry {
            kind: ConnectCardType::ConnectCard,
            plugin_id: plugin_id.to_owned(),
            reason: reason.to_owned(),
            status: current,
        };
        let (connected, app_service, dismissals) =
            (self.clone(), self.app_service.clone(), Arc::clone(&self.dismissals));
        let deps = ConnectCardStatusDeps {
            is_connected: Arc::new(move |plugin: &str| connected.is_connected(plugin)),
            bot_lacks_connection: Arc::new(move |id: &str, source_id: &str| {
                app_service.bot_lacks_connection(id, source_id).unwrap_or(false)
            }),
            is_dismissed: Arc::new(move |id: &str, plugin: &str| dismissals.is_dismissed(id, plugin).unwrap_or(false)),
        };
        resolve_connect_card_status(bot_id, &card, &deps)
    }

    /// The live chat's reading of one card.
    pub(super) fn live_status(&self, bot_id: &str, card: &BotConnectCardEntry) -> Result<BotConnectCardStatus, String> {
        let current = match card.status {
            BotConnectCardStatus::Pending => ConnectCardStatus::Pending,
            BotConnectCardStatus::Connected => ConnectCardStatus::Connected,
            BotConnectCardStatus::Dismissed => ConnectCardStatus::Dismissed,
            BotConnectCardStatus::NeedsAccess => ConnectCardStatus::NeedsAccess,
        };
        Ok(match self.status(bot_id, &card.plugin_id, &card.reason, current) {
            // Not connected, or it can't be told now: then the chat asks again.
            ConnectCardStatus::Pending => {
                self.read_connected(&card.plugin_id)?;
                BotConnectCardStatus::Pending
            }
            ConnectCardStatus::Connected => BotConnectCardStatus::Connected,
            ConnectCardStatus::Dismissed => BotConnectCardStatus::Dismissed,
            ConnectCardStatus::NeedsAccess => BotConnectCardStatus::NeedsAccess,
        })
    }

    /// "Add to this Bot" (`grantBotConnection`): the person's tap adds one app already set up in
    /// Aiden to this Bot's Custom access.
    pub fn grant(&self, bot_id: &str, plugin_id: &str) -> Result<(), String> {
        let source_id = connection_source_id_for(plugin_id).filter(|_| self.is_connected(plugin_id));
        let source_id = source_id.ok_or_else(|| CONNECT_FIRST.to_owned())?;
        self.app_service
            .grant_bot_connection(DESKTOP_AUDIENCE_ID, bot_id, &source_id)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// Not now (`dismissBotConnection`).
    pub fn dismiss(&self, bot_id: &str, plugin_id: &str) -> Result<(), String> {
        self.dismissals.dismiss(bot_id, plugin_id).map(|_| ()).map_err(|error| error.to_string())
    }
}
