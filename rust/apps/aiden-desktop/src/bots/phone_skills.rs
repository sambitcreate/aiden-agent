//! A Bot chat's skills as a paired phone lists them (`botSkillCatalog`,
//! `aiden-remote-service-main.ts:946-976`): only the skills this Bot may use now, never the
//! whole workspace list. The route has checked the phone; the Bot is admitted as it is for its turns,
//! under this computer's own answer to the Full Access notice. Main asks for the phone's own answer,
//! which no phone can give, so its phones are always told the skills are unavailable.

use std::sync::Arc;

use aiden_bot_runtime::bot_tool_assembly::filter_skill_snapshot;
use aiden_bots::runtime_authority::BotRuntimeAuthorityAdmission;
use aiden_bots::tool_authority::exact_bot_skill_tool_names;
use aiden_remote_server::chats::BotSkillCatalogLookup;
use aiden_shared::skill_provenance::{SkillInvocationError, SkillInvocationErrorCode};
use aiden_skills::{SkillCatalogEntry, SkillSource};

use super::runtime::{DESKTOP_AUDIENCE_ID, DesktopBotRuntime};
use super::skill_reviews::HomeSkillReviews;
use super::tools::{DesktopBotToolContext, bot_skills_facts, bot_tool_catalog};

/// Always lets go of the Bot's access, whatever the list ends with.
struct Held(BotRuntimeAuthorityAdmission);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.release();
    }
}

fn source(name: &str) -> Option<SkillSource> {
    [SkillSource::Builtin, SkillSource::Configured, SkillSource::Workspace, SkillSource::Global]
        .into_iter()
        .find(|source| source.as_str() == name)
}

/// The skills the Bot of `chat_id` may use, or why they cannot be told now.
fn listed(
    ctx: &DesktopBotToolContext,
    reviews: &HomeSkillReviews,
    bot_id: &str,
    chat_id: &str,
) -> Result<Vec<SkillCatalogEntry>, String> {
    let held = Held(ctx.authority.admit(DESKTOP_AUDIENCE_ID, bot_id, chat_id).map_err(|error| error.message)?);
    let authority = &held.0.authority;
    let catalog = bot_tool_catalog(ctx, bot_id, authority)?;
    let facts = bot_skills_facts(ctx, reviews, bot_id, authority)?;
    let names = exact_bot_skill_tool_names(authority, &catalog.skills, &facts.resolved, &facts.snapshot)?;
    held.0.revalidate_before_effect().map_err(|error| error.message)?;
    Ok(filter_skill_snapshot(&facts.snapshot, &names)
        .catalog
        .into_iter()
        .filter(|entry| entry.available)
        .filter_map(|entry| {
            Some(SkillCatalogEntry {
                source: source(&entry.source)?,
                invocation_id: entry.invocation_id,
                name: entry.name,
                description: entry.description,
                available: entry.available,
                unavailable_reason: None,
            })
        })
        .collect())
}

/// `botSkillCatalog(deviceId, botId, chatId, workspaceId)`. The Bot's own admission names its
/// workspace, so the phone's is not asked.
pub fn catalog(runtime: &Arc<DesktopBotRuntime>) -> BotSkillCatalogLookup {
    let (ctx, reviews) = (runtime.tool_ctx.clone(), runtime.services.skill_reviews.clone());
    Arc::new(move |_device_id: &str, bot_id: &str, chat_id: &str, _workspace_id: &str| {
        let (ctx, reviews) = (ctx.clone(), reviews.clone());
        let (bot_id, chat_id) = (bot_id.to_owned(), chat_id.to_owned());
        Box::pin(async move {
            let skills = tokio::task::spawn_blocking(move || listed(&ctx, &reviews, &bot_id, &chat_id)).await;
            skills.map_err(|error| error.to_string()).and_then(|skills| skills).map_err(|error| {
                eprintln!("aiden remote: a Bot's skills could not be listed for a phone: {error}");
                SkillInvocationError::new(
                    SkillInvocationErrorCode::SkillUnavailable,
                    "This Bot's skills are unavailable right now. Try again.",
                )
            })
        })
    })
}
