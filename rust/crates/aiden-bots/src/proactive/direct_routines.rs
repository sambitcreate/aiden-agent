//! Direct person-turn routine creation, enabling, updates, and approved-read scope helpers (`#1130` / B-20).

use aiden_schedule::types::BotRoutineSchedule;

use crate::scheduled_routines::{BotRoutine, BotRoutineService, ScheduledTaskSaveInput, project_bot_routine};

/// Direct create input for `routines` tool `action: "create"` on person-started untainted turns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRoutineDirectCreateInput {
    pub name: String,
    pub prompt: String,
    pub schedule: BotRoutineSchedule,
}

/// Direct patch input for `routines` tool `action: "enable" | "update"` on person-started untainted turns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotRoutineDirectPatchInput {
    pub name: Option<String>,
    pub prompt: Option<String>,
    pub schedule: Option<BotRoutineSchedule>,
    pub enabled: Option<bool>,
}

impl BotRoutineService {
    /// Create and immediately activate a model-authored routine on a person-started turn.
    pub fn create_direct(&self, bot_id: &str, input: BotRoutineDirectCreateInput) -> Result<BotRoutine, String> {
        self.require_bot(bot_id)?;
        let task = self.deps.scheduler.save(
            ScheduledTaskSaveInput {
                name: input.name,
                mode: "llm".into(),
                timezone: Some((self.deps.default_timezone)()),
                prompt: Some(input.prompt),
                permission: Some("read-only".into()),
                bot_id: Some(bot_id.to_owned()),
                routine_schedule: Some(input.schedule),
                model_authored_prompt: Some(true),
                enabled: Some(true),
                ..Default::default()
            },
            None,
        )?;
        if let Some(ref cb) = self.deps.notify_changed {
            cb(bot_id, &task.id, false);
        }
        Ok(project_bot_routine(&task, self.now()))
    }

    /// Turn a paused routine on (or update an existing routine) directly on a person-started turn.
    pub fn patch_direct(
        &self,
        bot_id: &str,
        id: &str,
        patch: BotRoutineDirectPatchInput,
        force_enable: bool,
    ) -> Result<BotRoutine, String> {
        self.require_bot(bot_id)?;
        let existing = self.owned(bot_id, id)?;
        if existing.wake_up.is_some() {
            return Err("Wake-ups cannot be enabled or edited as routines.".into());
        }
        let rewritten = patch.prompt.as_deref().is_some_and(|p| existing.prompt.as_deref() != Some(p));
        let task = self.deps.scheduler.save(
            ScheduledTaskSaveInput {
                id: Some(existing.id.clone()),
                name: patch.name.unwrap_or_else(|| existing.name.clone()),
                mode: "llm".into(),
                cron: existing.cron.clone(),
                timezone: Some(existing.timezone.clone()),
                prompt: patch.prompt.or_else(|| existing.prompt.clone()),
                permission: Some("read-only".into()),
                bot_id: existing.bot_id.clone(),
                routine_schedule: patch.schedule.or_else(|| existing.routine_schedule.clone()),
                approved_read_actions: rewritten.then(Vec::new),
                model_authored_prompt: rewritten.then_some(true),
                enabled: if force_enable { Some(true) } else { patch.enabled },
                ..Default::default()
            },
            Some(existing.updated_at),
        )?;
        if !existing.enabled
            && task.enabled
            && let Some(cb) = self.deps.routine_resumed.clone()
        {
            // Not on the calling Bot tool: settling the "Paused" card writes to the same Bot's
            // session, which the running call can hold (scheduled-bot-routines.ts:1308-1314).
            let (bot_id, routine_id) = (bot_id.to_owned(), task.id.clone());
            std::thread::spawn(move || cb(&bot_id, &routine_id).ok());
        }
        if let Some(ref cb) = self.deps.notify_changed {
            cb(bot_id, &task.id, false);
        }
        Ok(project_bot_routine(&task, self.now()))
    }

    /// Enable a paused routine directly (`enable`).
    pub fn enable(
        &self,
        bot_id: &str,
        id: &str,
        patch: Option<BotRoutineDirectPatchInput>,
    ) -> Result<BotRoutine, String> {
        self.patch_direct(bot_id, id, patch.unwrap_or_default(), true)
    }

    /// Update an existing routine directly without a client CAS token (`updateDirect`).
    pub fn update_direct(
        &self,
        bot_id: &str,
        id: &str,
        patch: BotRoutineDirectPatchInput,
    ) -> Result<BotRoutine, String> {
        self.patch_direct(bot_id, id, patch, false)
    }

    /// Pre-approved read-only connector action slugs for `(bot_id, task_id)`.
    pub fn approved_read_actions(&self, bot_id: &str, task_id: &str) -> Option<Vec<String>> {
        let task = self.deps.store.get(task_id)?;
        (task.bot_id.as_deref() == Some(bot_id) && task.wake_up.is_none())
            .then_some(task.approved_read_actions)
            .flatten()
    }

    /// Update a routine's person-approved read-only connector action slugs.
    pub fn set_approved_read_actions(
        &self,
        bot_id: &str,
        id: &str,
        actions: Vec<String>,
    ) -> Result<BotRoutine, String> {
        self.require_bot(bot_id)?;
        let existing = self.owned(bot_id, id)?;
        let task = self.deps.scheduler.save(
            ScheduledTaskSaveInput {
                id: Some(existing.id.clone()),
                name: existing.name.clone(),
                mode: "llm".into(),
                cron: existing.cron.clone(),
                timezone: Some(existing.timezone.clone()),
                prompt: existing.prompt.clone(),
                permission: Some("read-only".into()),
                bot_id: existing.bot_id.clone(),
                routine_schedule: existing.routine_schedule.clone(),
                approved_read_actions: Some(actions),
                enabled: Some(existing.enabled),
                ..Default::default()
            },
            Some(existing.updated_at),
        )?;
        if let Some(ref cb) = self.deps.notify_changed {
            cb(bot_id, &task.id, false);
        }
        Ok(project_bot_routine(&task, self.now()))
    }
}
