//! `bot.create` and `bot.mcp_grant`, on the card's own thread: what a Bot may use asks every connector, and
//! one that does not answer takes ten seconds.

use aiden_app_proposals::IsCurrent;
use aiden_bots::application_service::{AppBotAccessUpdate, CreateBotApplicationInput};
use aiden_bots::capability::shared::{
    BOT_WEB_SEARCH_CAPABILITY_LABEL, BotCapabilityCatalog, BotCustomSelection, BotFileScopeKind, BotNoticeDecision,
    BotNoticeStatus,
};
use aiden_bots::types::{BotCreateInput, parse_bot_avatar_appearance};
use aiden_chat_orchestration::app_tools::bots::grant_payload;
use aiden_mcp::exposure::mcp_server_offers_tools;

use super::{Approved, Committed, Host, changed, done};
use crate::app_proposals::OWNER_GONE;
use crate::bots::runtime::DESKTOP_AUDIENCE_ID;

const NOT_SUPPORTED: &str = "Bots are not supported on this platform.";

/// The least a Custom-access Bot can work with: the first ready model and its own folder.
fn minimal_access(catalog: BotCapabilityCatalog, web_search: bool, shell: bool) -> Result<AppBotAccessUpdate, String> {
    let (provider_id, model_id) = catalog
        .providers
        .iter()
        .filter(|provider| provider.available)
        .find_map(|provider| {
            provider.models.iter().find(|model| model.available).map(|model| (provider.id.clone(), model.id.clone()))
        })
        .ok_or("Configure at least one LLM provider model before creating a Custom-access Bot.")?;
    let home = catalog.file_scopes.iter().find(|scope| scope.available && scope.kind == BotFileScopeKind::BotHome);
    let web = catalog
        .other_capabilities
        .iter()
        .find(|capability| web_search && capability.available && capability.label == BOT_WEB_SEARCH_CAPABILITY_LABEL);
    Ok(AppBotAccessUpdate {
        access_mode: "custom".to_owned(),
        custom: Some(BotCustomSelection {
            provider_id,
            model_id,
            file_scope_ids: home.map(|scope| scope.id.clone()).into_iter().collect(),
            shell_enabled: shell && catalog.shell_available,
            connection_ids: Vec::new(),
            skill_ids: Vec::new(),
            other_capability_ids: web.map(|capability| capability.id.clone()).into_iter().collect(),
        }),
        catalog_revision: catalog.revision,
        confirmed_foreground: None,
        web_search_enabled: None,
        provider_id: None,
        model_id: None,
        vision_model: None,
    })
}

/// Whoever approved it can be gone by the time the connectors have answered.
fn assert_current(is_current: &IsCurrent) -> Result<(), String> {
    if is_current() { Ok(()) } else { Err(OWNER_GONE.to_owned()) }
}

/// Shows the change in the window.
fn show(host: &Host) {
    host.window.post(|s| s.sync());
}

pub fn create(host: &Host, change: &Approved, is_current: &IsCurrent) -> Committed {
    let bots = &host.bots;
    if !bots.capabilities.bots {
        return Err(NOT_SUPPORTED.to_owned());
    }
    let avatar = change
        .payload
        .get("avatar")
        .and_then(parse_bot_avatar_appearance)
        .ok_or("Invalid Bot avatar configuration.")?;
    let service = &bots.runtime.app_service;
    let web_search = change.flag("enableWebSearch");
    let full = change.text("accessMode") == Some("full");
    let access = if full {
        let confirmed = matches!(
            bots.access_notice()?,
            BotNoticeStatus::Acknowledged { accepted_decision: BotNoticeDecision::ContinueFull, .. }
        );
        if !confirmed {
            return Err("Full computer access for Bots has not been confirmed yet. Create a Custom-access Bot or \
                        confirm Full access in Settings → Devices & Bots → Bots first."
                .to_owned());
        }
        None
    } else {
        let catalog = service.capability_catalog(DESKTOP_AUDIENCE_ID, None).map_err(|error| error.to_string())?;
        Some(minimal_access(catalog, web_search, change.flag("enableShell"))?)
    };
    assert_current(is_current)?;
    let created = service
        .create_bot(CreateBotApplicationInput {
            audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
            bot_id: None,
            bot: BotCreateInput {
                name: change.need("name")?.to_owned(),
                description: change.text("description").filter(|text| !text.is_empty()).map(str::to_owned),
                instructions: change.text("instructions").unwrap_or_default().to_owned(),
                avatar,
            },
            preset_id: None,
            source: Some("new".to_owned()),
            access,
            grant_full_web_search: full && web_search,
        })
        .map_err(|error| error.to_string())?;
    show(host);
    let access = if full { "Full access" } else { "Custom minimal access" };
    done(format!("Created Bot \"{}\" ({access}).", created.name))
}

pub fn grant(host: &Host, change: &Approved, is_current: &IsCurrent) -> Committed {
    let bots = &host.bots;
    if !bots.capabilities.bots {
        return Err(NOT_SUPPORTED.to_owned());
    }
    let (bot_id, server_id) = (change.need("botId")?, change.need("mcpServerId")?);
    let server = host
        .mcp
        .configured_servers()
        .iter()
        .find(|server| server.id == server_id)
        .filter(|server| {
            server.enabled
                && server.auth_provider.is_none()
                && server.allowed_workspace_ids.is_empty()
                && mcp_server_offers_tools(Some(server.exposure))
        })
        .cloned()
        .ok_or_else(|| format!("MCP server \"{server_id}\" is not enabled or eligible for Bots."))?;
    if grant_payload(bot_id, &server.to_value()) != change.payload {
        return Err(changed("MCP server", &server.name));
    }
    assert_current(is_current)?;
    let outcome = bots
        .runtime
        .app_service
        .grant_bot_connection(DESKTOP_AUDIENCE_ID, bot_id, server_id)
        .map_err(|error| error.to_string())?;
    if outcome == "already_allowed" {
        return done(format!("Bot already has access to \"{}\".", server.name));
    }
    bots.refresh_connect_cards_async(bot_id);
    show(host);
    done(format!("Granted \"{}\" to the Bot.", server.name))
}
