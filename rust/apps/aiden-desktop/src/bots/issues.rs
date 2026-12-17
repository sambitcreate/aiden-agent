//! The app's one Bot issue service (`bot-issues/service-main.ts`): the cards under "Needs you".
//!
//! Tools, routines, health checks and the `bots:issues:*` handlers share it, so a card raised by one
//! is the card another resolves.

use std::sync::Arc;

use aiden_bots::application_service::BotApplicationError;
use aiden_bots::delivery::{BotDeliveryClass, BotDeliveryFunnel, BotDeliveryInput};
use aiden_bots::folder_grant_journal::{BotFolderGrantInput, FolderIdentity};
use aiden_bots::issues::service::{
    BotAccessRequestStaleError, BotFolderGrantReplayStaleError, BotIssueAllowFolderError, BotIssueAllowFolderRequest,
    BotIssueDeliveryFunnel, BotIssueDeliveryInput, BotIssueResumeResult, BotIssueService, BotIssueServiceActions,
    BotIssueServiceDeps,
};
use aiden_bots::issues::store::BotIssueStore;
use aiden_bots::scheduled_routines::BotRoutineUpdateInput;

use super::execution_port::DESKTOP_AUDIENCE_ID;
use super::routine_events::host_for_profile;
use super::tools::DesktopBotToolContext;

struct DesktopIssueFunnel {
    funnel: Arc<BotDeliveryFunnel>,
}

impl BotIssueDeliveryFunnel for DesktopIssueFunnel {
    fn deliver(&self, input: BotIssueDeliveryInput) -> Result<String, String> {
        let class = BotDeliveryClass::parse(&input.class).unwrap_or(BotDeliveryClass::Issue);
        let delivery = BotDeliveryInput {
            bot_id: input.bot_id,
            class,
            required_capability: input.required_capability,
            dedupe_key: input.dedupe_key,
            title: input.title,
            body: input.body,
            status: input.status,
            routine_task: None,
            request_id: None,
            chat_id: None,
            quiet: input.quiet,
            publication: None,
        };
        self.funnel.deliver(&delivery).map(|_| "sent".to_owned())
    }
}

#[allow(clippy::type_complexity, reason = "mirrors the BotIssueServiceDeps appendEntry port")]
pub fn desktop_issue_service(
    ctx: &DesktopBotToolContext,
    delivery_funnel: Arc<BotDeliveryFunnel>,
    snooze_stall: Arc<dyn Fn(&str) + Send + Sync>,
    open_settings: Arc<dyn Fn(&str, &str) + Send + Sync>,
) -> BotIssueService {
    let store: BotIssueStore = (*ctx.issues).clone();
    let sessions = ctx.sessions.clone();
    let append_entry: Arc<dyn Fn(&str, &str, serde_json::Value) -> Result<(), String> + Send + Sync> =
        Arc::new(move |bot_id: &str, kind: &str, data: serde_json::Value| {
            let (sessions, bot_id, kind) = (sessions.clone(), bot_id.to_owned(), kind.to_owned());
            super::peers::run_sync(async move { sessions.append_entry(&bot_id, &kind, Some(data), None).await })
                .map(|_| ())
        });
    let funnel = Arc::new(DesktopIssueFunnel { funnel: delivery_funnel });
    let app_service = ctx.app_service.clone();
    let allow_folder = Arc::new(
        move |bot_id: &str,
              request: BotIssueAllowFolderRequest,
              operation_id: &str|
              -> Result<String, BotIssueAllowFolderError> {
            let auth = request.authorization;
            if auth.target != "folder" {
                return Err(BotIssueAllowFolderError::Other("This folder request is no longer valid.".to_owned()));
            }
            let Some(identity) = auth.identity.as_ref() else {
                return Err(BotIssueAllowFolderError::Other("This folder request is no longer valid.".to_owned()));
            };
            if !auth.choices.iter().any(|choice| choice == "always")
                || auth.root != request.folder_path
                || auth.root_id != request.root_id
            {
                return Err(BotIssueAllowFolderError::Other("This folder request is no longer valid.".to_owned()));
            }
            let input = BotFolderGrantInput {
                audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
                bot_id: bot_id.to_owned(),
                folder_path: auth.root.clone(),
                root_id: auth.root_id.clone(),
                expected_revision: auth.policy_revision.clone(),
                expected_inventory_revision: auth.inventory_revision.clone(),
                expected_identity: FolderIdentity { device: identity.device.clone(), inode: identity.inode.clone() },
                operation_id: operation_id.to_owned(),
                approval_tally: None,
            };
            match app_service.grant_bot_folder(input, None) {
                Ok(outcome) => Ok(outcome.to_owned()),
                Err(BotApplicationError::AccessRequestStale(message)) => {
                    Err(BotIssueAllowFolderError::Stale(BotAccessRequestStaleError(message)))
                }
                Err(BotApplicationError::FolderGrantReplayStale(message)) => {
                    Err(BotIssueAllowFolderError::ReplayStale(BotFolderGrantReplayStaleError(message)))
                }
                Err(error) => Err(BotIssueAllowFolderError::Other(error.to_string())),
            }
        },
    );
    let profile_dir = ctx.profile_dir.clone();
    let resume_routine = Arc::new(move |bot_id: &str, routine_id: &str| -> Result<BotIssueResumeResult, String> {
        // The routine service re-arms the schedule; writing the store alone would leave it asleep.
        let host =
            host_for_profile(&profile_dir).ok_or_else(|| "Routines are still starting. Try again.".to_owned())?;
        let Some(routine) = host.routines().list(bot_id).into_iter().find(|row| row.id == routine_id) else {
            return Ok(BotIssueResumeResult::Missing);
        };
        if !routine.enabled {
            host.routines().update(BotRoutineUpdateInput {
                bot_id: bot_id.to_owned(),
                id: routine_id.to_owned(),
                expected_updated_at: routine.updated_at,
                name: None,
                schedule: None,
                prompt: None,
                timezone: None,
                enabled: Some(true),
            })?;
        }
        Ok(BotIssueResumeResult::Resumed)
    });
    let stop_sessions = ctx.sessions.clone();
    let stop_run = Arc::new(move |bot_id: &str| -> Result<(), String> {
        let (sessions, bot_id) = (stop_sessions.clone(), bot_id.to_owned());
        super::peers::run_sync(async move { sessions.stop(&bot_id).await })
    });
    BotIssueService::new(BotIssueServiceDeps {
        store,
        append_entry,
        funnel,
        actions: BotIssueServiceActions {
            allow_folder: Some(allow_folder),
            resume_routine,
            stop_run,
            snooze_stall,
            open_settings,
        },
        now: {
            let clock = Arc::clone(&ctx.clock);
            Arc::new(move || clock.now_ms())
        },
        on_error: None,
    })
}
