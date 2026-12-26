//! One answer to a Bot's access card, from the window and from a paired phone
//! (`answerBotAccessRequest` in `main/services/bot-runtime/bot-access-requests-main.ts`).
//!
//! The folder is looked up again before anything is granted, the asking turn is checked again after the
//! last step, and an Always that was saved is told as saved even when that later check fails.

use std::collections::HashSet;
use std::sync::Arc;

use aiden_bot_runtime::bot_access_authorization::{
    BotAccessAdmission, BotAccessAuthorizer, BotAccessAuthorizerDeps, BotAccessDecisionSettlement,
    BotAccessDecisionSettlementDeps, BotAccessRevalidatorDeps, access_target_resolver, create_bot_access_authorizer,
    create_bot_access_revalidator,
};
use aiden_bot_runtime::bot_access_requests::{AccessUnsubscribe, BotAccessAnswerOutcome, BotAccessRequests};
use aiden_bot_runtime::bot_allow_list::{BotAllowList, BotFolderApprovalReceipt};
use aiden_bot_runtime::bot_approval_tallies::BotApprovalSource;
use aiden_bot_runtime::contracts::BotAccessChoice;
use aiden_bot_runtime::error::{BotError, BotResult};
use aiden_bots::application_service::{BotApplicationError, BotFolderApprovalReceipt as SavedReceipt};
use aiden_bots::runtime_authority::BotRuntimeFileAuthorityMode;

use super::execution_port::{DESKTOP_AUDIENCE_ID, canonical_chat_id};
use super::file_access::access_target_deps;
use super::tools::DesktopBotToolContext;

/// Answers access cards and records what the person said.
pub struct BotAccessAnswers {
    ctx: DesktopBotToolContext,
    requests: Arc<BotAccessRequests>,
    decisions: BotAccessDecisionSettlement,
}

fn application_error(error: BotApplicationError) -> BotError {
    match error {
        BotApplicationError::AccessRequestStale(message) | BotApplicationError::FolderGrantReplayStale(message) => {
            BotError::stale(message)
        }
        other => BotError::new(other.to_string()),
    }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> BotResult<T> + Send + 'static) -> BotResult<T> {
    tokio::task::spawn_blocking(work).await.map_err(|error| BotError::new(error.to_string()))?
}

fn receipt(saved: SavedReceipt) -> BotFolderApprovalReceipt {
    BotFolderApprovalReceipt {
        bot_id: saved.bot_id,
        decision_id: saved.decision_id,
        path: saved.path,
        authorization_fingerprint: saved.authorization_fingerprint,
        offered: saved.offered,
        decided_at: saved.decided_at,
        answer: saved.answer,
        source: BotApprovalSource::Person,
    }
}

impl BotAccessAnswers {
    /// Also forgets, for as long as the answer is held, what a card that went away was about to save.
    pub fn new(ctx: &DesktopBotToolContext, requests: &Arc<BotAccessRequests>) -> (Self, AccessUnsubscribe) {
        let (clock, app) = (Arc::clone(&ctx.clock), ctx.app_service.clone());
        let decisions = BotAccessDecisionSettlement::new(BotAccessDecisionSettlementDeps {
            now: Arc::new(move || clock.now_ms()),
            allow_list: BotAllowList::clone(&ctx.allow_list),
            receipts: Arc::new(move |bot_id, decision_id| {
                let app = app.clone();
                Box::pin(blocking(move || {
                    let saved = app
                        .bot_folder_approval_receipts(Some(&bot_id), Some(&decision_id))
                        .map_err(application_error)?;
                    Ok(saved.into_iter().map(receipt).collect())
                }))
            }),
        });
        let (settled, waiting) = (decisions.clone(), Arc::downgrade(requests));
        let unsubscribe = requests.on_change(move |_| {
            if let Some(requests) = waiting.upgrade() {
                let waits: HashSet<String> = requests.pending(None).into_iter().map(|row| row.wait_id).collect();
                settled.forget_inactive(&waits);
            }
        });
        (Self { ctx: ctx.clone(), requests: Arc::clone(requests), decisions }, unsubscribe)
    }

    /// Answer one card. An answer whose card is gone counts only when its folder was really saved.
    pub async fn answer(
        &self,
        bot_id: &str,
        wait_id: &str,
        choice: BotAccessChoice,
    ) -> BotResult<BotAccessAnswerOutcome> {
        if self.requests.get(bot_id, wait_id).is_none() {
            let recovered = self.decisions.reconcile_absent(bot_id, wait_id).await?;
            if recovered || self.committed(bot_id.to_owned(), wait_id.to_owned()).await? {
                return Ok(BotAccessAnswerOutcome::SavedForFuture);
            }
            if choice != BotAccessChoice::Always {
                return Ok(BotAccessAnswerOutcome::NotWaiting);
            }
        }
        let (authorizer, checked, settled) = (self.authorizer()?, self.decisions.clone(), self.decisions.clone());
        self.requests
            .answer(
                bot_id,
                wait_id,
                choice,
                Arc::new(move |prompt, choice| {
                    let (decisions, authorizer) = (checked.clone(), Arc::clone(&authorizer));
                    Box::pin(async move { decisions.authorize(prompt, choice, authorizer).await })
                }),
                Some(Arc::new(move |prompt, choice, receipt| {
                    let decisions = settled.clone();
                    Box::pin(async move { decisions.settle(prompt, choice, receipt).await })
                })),
            )
            .await
    }

    async fn committed(&self, bot_id: String, wait_id: String) -> BotResult<bool> {
        let app = self.ctx.app_service.clone();
        blocking(move || app.bot_folder_grant_committed(&bot_id, &wait_id).map_err(application_error)).await
    }

    fn authorizer(&self) -> BotResult<BotAccessAuthorizer> {
        let ctx = &self.ctx;
        let home = ctx.host_env.get().map(|env| env.home.clone());
        let home = home.ok_or_else(|| BotError::new("Aiden is still starting. Try again."))?;
        let targets = access_target_deps(home, ctx.profile_dir.clone(), ctx.config_dir.clone());
        let (clock, decisions) = (Arc::clone(&ctx.clock), self.decisions.clone());
        let (granting, committed, notified) = (ctx.app_service.clone(), ctx.app_service.clone(), ctx.clone());
        Ok(create_bot_access_authorizer(BotAccessAuthorizerDeps {
            now: Arc::new(move || clock.now_ms()),
            audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
            run_access: ctx.sessions.run_access().clone(),
            resolve_target: access_target_resolver(Arc::new(targets)),
            revalidate: create_bot_access_revalidator(self.revalidator()),
            grant_folder: Arc::new(move |input, owner_current| {
                let app = granting.clone();
                Box::pin(blocking(move || {
                    let (bot_id, operation_id) = (input.bot_id.clone(), input.operation_id.clone());
                    let assert = move || {
                        owner_current()
                            .map_err(|error| BotApplicationError::AccessRequestStale(error.message().to_owned()))
                    };
                    app.grant_bot_folder(input, Some(&assert)).map_err(application_error)?;
                    app.bot_folder_grant_policy_revision(&bot_id, &operation_id).map_err(application_error)
                }))
            }),
            folder_committed: Some(Arc::new(move |bot_id, operation_id| {
                let app = committed.clone();
                Box::pin(blocking(move || {
                    app.bot_folder_grant_committed(&bot_id, &operation_id).map_err(application_error)
                }))
            })),
            changed: Arc::new(move |bot_id| {
                notified.allow_list.changed(bot_id);
                notified.state_changes.notify(bot_id);
            }),
            capture_decision: Some(Arc::new(move |prompt, choice| decisions.capture_decision(prompt, choice))),
        }))
    }

    fn revalidator(&self) -> BotAccessRevalidatorDeps {
        let (policies, chats, authority) =
            (Arc::clone(&self.ctx.capability_store), self.ctx.app_service.clone(), Arc::clone(&self.ctx.authority));
        BotAccessRevalidatorDeps {
            policy_revision: Arc::new(move |bot_id| {
                let revision = policies.get_bot_policy(bot_id).map(|policy| policy.revision);
                Box::pin(std::future::ready(revision.map_err(|error| BotError::new(error.to_string()))))
            }),
            canonical_chat_id: Arc::new(move |bot_id| {
                Box::pin(std::future::ready(Ok(canonical_chat_id(&chats, bot_id).ok())))
            }),
            admit: Arc::new(move |bot_id, chat_id| {
                let admitted = authority.admit(DESKTOP_AUDIENCE_ID, &bot_id, &chat_id).map(|admission| {
                    let (access_mode, scoped) = (
                        admission.authority.access_mode.clone(),
                        admission.authority.files.mode == BotRuntimeFileAuthorityMode::Scoped,
                    );
                    let current = Arc::new(admission);
                    let releasing = Arc::clone(&current);
                    BotAccessAdmission {
                        access_mode,
                        files_mode: if scoped { "scoped" } else { "other" }.to_owned(),
                        revalidate_before_effect: Arc::new(move || {
                            current.revalidate_before_effect().map_err(BotError::from)
                        }),
                        release: Arc::new(move || releasing.release()),
                    }
                });
                Box::pin(std::future::ready(admitted.map_err(BotError::from)))
            }),
        }
    }
}

/// Finish what the history of saved approvals still owes, one Bot at a time, before any Bot runs
/// (`reconcileBotAllowList`). It only counts what was already saved: nothing new is allowed from it.
pub(super) async fn repair_approval_history(ctx: &DesktopBotToolContext) {
    let (bots, app) = (Arc::clone(&ctx.bot_store), ctx.app_service.clone());
    let read = blocking(move || {
        let bots = bots.list().map_err(|error| BotError::new(error.to_string()))?;
        let receipts = app.bot_folder_approval_receipts(None, None).map_err(application_error)?;
        Ok((bots, receipts))
    });
    let (bots, receipts) = match read.await {
        Ok(read) => read,
        Err(error) => return eprintln!("[bots] The Bots' approval history could not be read: {error}"),
    };
    for bot in bots {
        let own = receipts.iter().filter(|saved| saved.bot_id == bot.id).cloned().map(receipt).collect();
        if let Err(error) = ctx.allow_list.reconcile(&bot.id, own).await {
            eprintln!("[bots] A Bot's approval history could not be repaired: {error}");
        }
    }
}
