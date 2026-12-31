//! What New bot and Templates may choose from (`botsApi.getCapabilityCatalog()`). Reading it asks the
//! connectors, which may take seconds, so it is read apart from the window and the dialogs draw the last answer.

use std::sync::Arc;

use aiden_bots::capability::shared::BotNoticeStatus;
use aiden_feature_bots::bot_create_flow::{
    BOT_FULL_ACCESS_NOTICE_VERSION, BotAccessNotice, BotCapabilityCatalog, BotModelOption, BotProviderOption,
};

use super::DesktopBots;
use crate::app::App;

#[derive(Default)]
pub struct NewBotCatalog {
    pub(crate) last: Option<BotCapabilityCatalog>,
    reading: bool,
    /// `BotRuntime::offers_revision` when the dialogs that are open last asked.
    seen: Option<u64>,
}

impl NewBotCatalog {
    /// What was read may be old: the dialogs ask again.
    pub(crate) fn read_again(&mut self) {
        self.seen = None;
    }
}

/// Reads it when one of the dialogs opens, and again when it changed meanwhile.
pub(in crate::bots) fn follow(app: &mut App) {
    let ui = &mut app.bots_ui;
    if !(ui.create.create_open || ui.create.templates_open) {
        ui.tool_access.new_bot.seen = None;
        return;
    }
    let seen = Some(app.services.bots.runtime.offers_revision());
    let new_bot = &mut ui.tool_access.new_bot;
    if new_bot.reading || new_bot.seen == seen {
        return;
    }
    new_bot.seen = seen;
    new_bot.reading = true;
    let started = read_apart(app, |app, _| {
        app.bots_ui.tool_access.new_bot.reading = false;
        app.sync();
    });
    if started.is_err() {
        app.bots_ui.tool_access.new_bot.reading = false;
    }
}

/// Reads it now, keeps the answer, then runs `done` with it.
pub(crate) fn read_apart(
    app: &App,
    done: impl FnOnce(&mut App, Result<BotCapabilityCatalog, String>) + Send + 'static,
) -> Result<(), String> {
    let bots = Arc::clone(&app.services.bots);
    app.run_apart(
        move || read(&bots),
        move |app, read| {
            match &read {
                Ok(catalog) => app.bots_ui.tool_access.new_bot.last = Some(catalog.clone()),
                Err(error) => eprintln!("[bots] the capability list could not be read: {error}"),
            }
            done(app, read);
        },
    )
}

/// The person answered the notice.
pub(crate) fn show_notice(app: &mut App) {
    if let (Ok(notice), Some(last)) = (notice(&app.services.bots), &mut app.bots_ui.tool_access.new_bot.last) {
        last.notice = notice;
    }
}

fn read(bots: &DesktopBots) -> Result<BotCapabilityCatalog, String> {
    let catalog = bots.runtime.capability_catalog_snapshot()?.catalog;
    let providers = catalog.providers.into_iter().map(|provider| BotProviderOption {
        id: provider.id,
        label: provider.label,
        available: provider.available,
        models: provider
            .models
            .into_iter()
            .map(|model| BotModelOption {
                id: model.id,
                label: model.label,
                available: model.available,
                supports_images: model.supports_images.unwrap_or(false),
            })
            .collect(),
    });
    Ok(BotCapabilityCatalog { revision: catalog.revision, providers: providers.collect(), notice: notice(bots)? })
}

fn notice(bots: &DesktopBots) -> Result<BotAccessNotice, String> {
    let answered = match bots.access_notice()? {
        BotNoticeStatus::Pending => None,
        BotNoticeStatus::Acknowledged { accepted_at, accepted_decision } => Some((accepted_at, accepted_decision)),
    };
    Ok(BotAccessNotice {
        version: BOT_FULL_ACCESS_NOTICE_VERSION.to_owned(),
        requires_acknowledgement: answered.is_none(),
        accepted_decision: answered.as_ref().map(|(_, decision)| decision.as_str().to_owned()),
        accepted_at: answered.map(|(at, _)| at),
    })
}
