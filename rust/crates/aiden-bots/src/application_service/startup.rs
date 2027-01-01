//! What each Bot needs before it can work, looked at when Bots start: its access, its model and its own
//! folder. A Bot that lacks one stands alone. The others go on, and [`BotApplicationService::bot_problem`]
//! says what is wrong with it. Main stops the whole list for it (`bot-application-service.ts:903-1010`).

use std::collections::HashSet;

use super::{
    AppBotAccessUpdate, AppCatalogSnapshot, AppChat, AppChatAccessUpdate, BotApplicationError, BotApplicationService,
    BotCustomSelection, BotDefinition, BotLifecycleBeginInput, BotLifecycleKind, BotLifecycleSubject,
    select_canonical_bot_chat,
};

/// What keeps a Bot from working.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotStartProblem {
    /// Its saved model or access is gone and nothing could take its place.
    Model,
    /// Its own folder is missing or is not the one Aiden made.
    Folder,
}

impl BotStartProblem {
    /// What the person is told.
    pub fn message(self) -> &'static str {
        match self {
            Self::Model => "This Bot's saved AI model can't be used. Choose one in its settings.",
            Self::Folder => {
                "This Bot's own folder is missing or was changed, so it can't work. Put the folder back, or \
                 delete the Bot and make a new one."
            }
        }
    }
}

/// What is known to be wrong with one Bot.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct BotProblems {
    model: bool,
    folder: bool,
}

impl BotProblems {
    fn first(self) -> Option<BotStartProblem> {
        match self {
            Self { folder: true, .. } => Some(BotStartProblem::Folder),
            Self { model: true, .. } => Some(BotStartProblem::Model),
            _ => None,
        }
    }
}

impl BotApplicationService {
    /// What keeps `bot_id` from working. A folder that was put back is seen here.
    pub fn bot_problem(&self, bot_id: &str) -> Option<BotStartProblem> {
        let known = self.problems_of(bot_id)?;
        if known.folder && self.deps.managed_workspace.resolve(bot_id).is_ok() {
            return self.keep_problems(bot_id, BotProblems { folder: false, ..known });
        }
        known.first()
    }

    /// Looks at the model and the folder of `bot_id` again, when something was wrong with it.
    pub fn check_bot_problem(&self, bot_id: &str) -> Result<Option<BotStartProblem>, BotApplicationError> {
        self.ensure_operational()?;
        if self.problems_of(bot_id).is_none() {
            return Ok(None);
        }
        let Some(bot) = self.deps.bot_store.get(bot_id)? else {
            return Ok(self.keep_problems(bot_id, BotProblems::default()));
        };
        let model = self.deps.mutation_gate.run(bot_id, || {
            let catalog = self.deps.catalog.snapshot_for_runtime(None, &[], &[]);
            Ok::<_, BotApplicationError>(
                self.recover_bot(&bot, &self.deps.chat_store.list_by_bot(bot_id)?, &catalog).is_err(),
            )
        })?;
        let folder = self.deps.managed_workspace.resolve(bot_id).is_err();
        Ok(self.keep_problems(bot_id, BotProblems { model, folder }))
    }

    fn problems_of(&self, bot_id: &str) -> Option<BotProblems> {
        self.st.lock().unwrap_or_else(|e| e.into_inner()).problems.get(bot_id).copied()
    }

    fn keep_problems(&self, bot_id: &str, problems: BotProblems) -> Option<BotStartProblem> {
        let mut state = self.st.lock().unwrap_or_else(|e| e.into_inner());
        let first = problems.first();
        match first {
            Some(_) => state.problems.insert(bot_id.to_owned(), problems),
            None => state.problems.remove(bot_id),
        };
        first
    }

    fn note_problem(&self, bot_id: &str, problem: BotStartProblem, error: &BotApplicationError) {
        eprintln!("[bots] {bot_id} can't work: {error}");
        let mut known = self.problems_of(bot_id).unwrap_or_default();
        match problem {
            BotStartProblem::Model => known.model = true,
            BotStartProblem::Folder => known.folder = true,
        }
        self.keep_problems(bot_id, known);
    }

    /// Gives every Bot its saved model, or notes that it needs one.
    pub(super) fn recover_bots(&self, bots: &[&BotDefinition], chats: &[AppChat], catalog: &RuntimeCatalog) {
        for bot in bots {
            if let Err(error) = self.recover_bot(bot, chats, catalog) {
                self.note_problem(&bot.id, BotStartProblem::Model, &error);
            }
        }
    }

    /// Every Bot has its own folder, or it is noted. Whether they all have one.
    pub(super) fn recover_homes(
        &self,
        bot_ids: &[String],
        open_bots: &[&BotDefinition],
        externally_sealed: bool,
    ) -> Result<bool, BotApplicationError> {
        let homes = self.deps.managed_workspace.inspect_homes()?;
        let known: HashSet<&str> = bot_ids.iter().map(String::as_str).collect();
        if homes.iter().any(|(home, _)| !known.contains(home.bot_id.as_str())) {
            return Err("Bot managed-home storage contains a home without a Bot identity.".into());
        }
        let mut all_there = true;
        for (home, problem) in &homes {
            if let Some(problem) = problem {
                all_there = false;
                self.note_problem(&home.bot_id, BotStartProblem::Folder, problem);
            }
        }
        let bound: HashSet<&str> = homes.iter().map(|(home, _)| home.bot_id.as_str()).collect();
        for bot in open_bots.iter().filter(|bot| !bound.contains(bot.id.as_str())) {
            if externally_sealed {
                all_there = false;
                let error = "Bot managed-home storage is missing after migration was sealed.".into();
                self.note_problem(&bot.id, BotStartProblem::Folder, &error);
                continue;
            }
            self.deps.mutation_gate.run(&bot.id, || {
                let res = self.deps.managed_workspace.reserve(&bot.id);
                let op = self.begin_pending(BotLifecycleBeginInput {
                    operation_id: self.mint_operation_id(),
                    kind: BotLifecycleKind::CreateBot,
                    bot_id: bot.id.clone(),
                    subject: BotLifecycleSubject::CreateBot {
                        workspace_id: res.workspace_id.clone(),
                        workspace_created_at: res.created_at,
                    },
                })?;
                self.finish_create_bot(op)
            })?;
        }
        if all_there {
            self.deps.managed_workspace.audit()?;
        }
        Ok(all_there)
    }

    /// Gives `bot` the model of its chat, or the first that can be used, when it has none saved.
    fn recover_bot(
        &self,
        bot: &BotDefinition,
        chats: &[AppChat],
        catalog: &RuntimeCatalog,
    ) -> Result<(), BotApplicationError> {
        let chats: Vec<AppChat> =
            chats.iter().filter(|c| c.bot_id.as_deref() == Some(bot.id.as_str())).cloned().collect();
        let canonical = select_canonical_bot_chat(&chats);
        let mut authority = self.deps.capability_store.get_bot_model_authority(&bot.id)?;
        if authority.is_none() {
            let retained = Self::retained_providers_for_chat(canonical.as_ref());
            let snap = self.deps.catalog.snapshot_for_runtime(Some(&bot.id), &[], &retained)?;
            let prov = if let Some(sp) = canonical.as_ref().and_then(|c| c.provider_id.as_deref()) {
                snap.providers.iter().find(|(_, sid, _)| sid == sp)
            } else {
                snap.providers.iter().find(|(_, _, ms)| ms.iter().any(|(_, _, avail)| *avail))
            };
            let model = prov.and_then(|(_, _, ms)| {
                if let Some(sm) = canonical.as_ref().and_then(|c| c.model.as_deref()) {
                    ms.iter().find(|(_, sid, _)| sid == sm)
                } else {
                    ms.iter().find(|(_, _, avail)| *avail)
                }
            });
            let (Some((p_opt, _, _)), Some((m_opt, _, _))) = (prov, model) else {
                return Err(BotApplicationError::CapabilityUnavailable(
                    "A Bot's saved provider and model could not be recovered.".into(),
                ));
            };
            let policy = self.deps.capability_store.get_bot_policy(&bot.id)?;
            if policy.access_mode != "full" {
                return Err(BotApplicationError::CapabilityUnavailable(
                    "A Custom Bot is missing its saved provider and model authority.".into(),
                ));
            }
            let sel = BotCustomSelection {
                provider_id: p_opt.clone(),
                model_id: m_opt.clone(),
                file_scope_ids: Vec::new(),
                shell_enabled: false,
                connection_ids: Vec::new(),
                skill_ids: Vec::new(),
                other_capability_ids: Vec::new(),
            };
            let binding =
                self.deps.catalog.bind_custom("desktop:local", Some(&bot.id), &sel, &snap.catalog.revision, &snap)?;
            self.deps.capability_store.update_bot_policy_with_snapshot(
                &bot.id,
                &policy.revision,
                &snap,
                &AppBotAccessUpdate {
                    access_mode: "full".into(),
                    catalog_revision: snap.catalog.revision.clone(),
                    confirmed_foreground: Some(true),
                    web_search_enabled: None,
                    provider_id: Some(sel.provider_id),
                    model_id: Some(sel.model_id),
                    custom: None,
                    vision_model: None,
                },
                None,
                Some((&binding.source_provider_id, &binding.source_model_id)),
                canonical.as_ref().map(|c| c.id.as_str()),
                &|| Ok(()),
            )?;
            authority = self.deps.capability_store.get_bot_model_authority(&bot.id)?;
        }
        let Some(auth) = authority else {
            return Err(BotApplicationError::CapabilityUnavailable(
                "A Bot's saved provider and model authority is unavailable.".into(),
            ));
        };
        if let Some(ref canon) = canonical {
            let cp = self.deps.capability_store.get_chat_policy(&canon.id)?;
            if cp.mode == "custom"
                && let Some(ref custom) = cp.custom
                && (custom.provider_id != auth.selection_provider_id || custom.model_id != auth.selection_model_id)
            {
                let runtime_catalog =
                    catalog.as_ref().map_err(|error| BotApplicationError::Other(error.to_string()))?;
                let mut next_custom = custom.clone();
                next_custom.provider_id = auth.selection_provider_id.clone();
                next_custom.model_id = auth.selection_model_id.clone();
                let bp = self.deps.capability_store.get_bot_policy(&bot.id)?;
                self.deps.capability_store.update_chat_policy(
                    &canon.id,
                    &cp.revision,
                    &runtime_catalog.catalog,
                    &AppChatAccessUpdate {
                        mode: "custom".into(),
                        catalog_revision: runtime_catalog.catalog.revision.clone(),
                        expected_bot_policy_revision: bp.revision,
                        custom: Some(next_custom),
                    },
                    &|| Ok(()),
                )?;
            }
            let bid = bot.id.clone();
            let _ = self.deps.chat_store.set_bot_model_selection(
                &canon.id,
                &auth.source_provider_id,
                &auth.source_model_id,
                &move |c| {
                    if c.bot_id.as_deref() != Some(bid.as_str()) {
                        return Err("The Bot model mirror changed owner during recovery.".into());
                    }
                    Ok(())
                },
            )?;
        }
        self.deps.capability_store.assert_bot_authority_matches_identity(&bot.id, false)
    }
}

/// What the Bots can choose from, or why it can't be read.
pub(super) type RuntimeCatalog = Result<AppCatalogSnapshot, BotApplicationError>;
