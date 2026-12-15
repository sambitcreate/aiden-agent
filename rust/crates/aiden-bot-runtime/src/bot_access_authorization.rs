//! Access request authorization and decision settlement
//! (`main/services/bot-runtime/bot-access-authorization.ts`).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_bots::file_tool_router::BotFileToolAccess;
use aiden_bots::folder_grant_journal::{BotFolderApprovalTally, BotFolderGrantInput, FolderIdentity};

use crate::bot_access_requests::{BotAccessAuthorizationReceipt, BotAccessRequestPrompt, BotAccessTallyProof};
use crate::bot_access_target::{BotAccessResolution, BotAccessTargetDeps};
use crate::bot_allow_list::{BotAllowList, BotFolderApprovalInput, BotFolderApprovalReceipt};
use crate::bot_run_access::{BotRunAccess, BotRunAccessGrant, BotRunAccessOwner, RunAccessIdentity, RunAccessOwner};
use crate::contracts::{BOT_RUN_ACCESS_MAX_AGE_MS, BotAccessChoice, BotAccessTarget};
use crate::error::{BotError, BotResult};

/// A fresh admission from the runtime authority, reduced to what the access authorizer checks.
pub struct BotAccessAdmission {
    /// Access mode (`"custom"` or `"full"`).
    pub access_mode: String,
    /// Files mode (`"scoped"`, `"full_mac"` or `"off"`).
    pub files_mode: String,
    /// Live revalidation fence.
    pub revalidate_before_effect: Arc<dyn Fn() -> BotResult<()> + Send + Sync>,
    /// Release the admission.
    pub release: Arc<dyn Fn() + Send + Sync>,
}

/// `createBotAccessRevalidator` dependencies.
#[derive(Clone)]
pub struct BotAccessRevalidatorDeps {
    /// Fresh policy revision.
    pub policy_revision: Arc<dyn Fn(&str) -> Pin<Box<dyn Future<Output = BotResult<String>> + Send>> + Send + Sync>,
    /// The Bot's canonical chat id.
    pub canonical_chat_id:
        Arc<dyn Fn(&str) -> Pin<Box<dyn Future<Output = BotResult<Option<String>>> + Send>> + Send + Sync>,
    /// Admit a fresh scoped Custom turn.
    pub admit: Arc<
        dyn Fn(String, String) -> Pin<Box<dyn Future<Output = BotResult<BotAccessAdmission>> + Send>> + Send + Sync,
    >,
}

/// A revalidate callback (`(botId, expectedRevision) => Promise<void>`).
pub type BotAccessRevalidator =
    Arc<dyn Fn(String, String) -> Pin<Box<dyn Future<Output = BotResult<()>> + Send>> + Send + Sync>;

/// `createBotAccessRevalidator`: the shared pure wiring of both admission phases.
pub fn create_bot_access_revalidator(deps: BotAccessRevalidatorDeps) -> BotAccessRevalidator {
    Arc::new(move |bot_id, expected_revision| {
        let deps = deps.clone();
        Box::pin(async move {
            let stale = || BotError::stale("This Bot's access changed. Ask for access again.");
            if (deps.policy_revision)(&bot_id).await? != expected_revision {
                return Err(stale());
            }
            let Some(chat_id) = (deps.canonical_chat_id)(&bot_id).await? else {
                return Err(BotError::stale("This Bot's task is no longer available."));
            };
            let admission = (deps.admit)(bot_id.clone(), chat_id).await?;
            let outcome = async {
                if admission.access_mode != "custom"
                    || admission.files_mode != "scoped"
                    || (deps.policy_revision)(&bot_id).await? != expected_revision
                {
                    return Err(stale());
                }
                match (admission.revalidate_before_effect)() {
                    Ok(()) => Ok(()),
                    Err(error) if matches!(error, BotError::RuntimeAuthority { .. }) => {
                        Err(BotError::stale(error.message()))
                    }
                    Err(error) => Err(error),
                }
            }
            .await;
            (admission.release)();
            outcome
        })
    })
}

/// Owner assertion passed to `grantFolder`.
pub type GrantOwnerAssert = Arc<dyn Fn() -> BotResult<()> + Send + Sync>;

/// The folder grant callback.
pub type BotAccessGrantFolder = Arc<
    dyn Fn(BotFolderGrantInput, GrantOwnerAssert) -> Pin<Box<dyn Future<Output = BotResult<String>> + Send>>
        + Send
        + Sync,
>;

/// The committed-history lookup callback.
pub type BotAccessFolderCommitted =
    Arc<dyn Fn(String, String) -> Pin<Box<dyn Future<Output = BotResult<bool>> + Send>> + Send + Sync>;

/// `BotAccessAuthorizerDeps`.
#[derive(Clone)]
pub struct BotAccessAuthorizerDeps {
    /// Time source.
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Audience id.
    pub audience_id: String,
    /// Per-run access grants.
    pub run_access: BotRunAccess,
    /// Resolve a requested folder.
    pub resolve_target:
        Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = BotResult<BotAccessResolution>> + Send>> + Send + Sync>,
    /// Fresh scoped Custom admission and exact policy revision.
    pub revalidate: BotAccessRevalidator,
    /// Returns the exact journaled publication revision.
    pub grant_folder: BotAccessGrantFolder,
    /// Exact durable operation lookup.
    pub folder_committed: Option<BotAccessFolderCommitted>,
    /// Called after an authority change.
    pub changed: Arc<dyn Fn(&str) + Send + Sync>,
    /// Capture the private tally proof after exact live validation.
    pub capture_decision:
        Option<Arc<dyn Fn(&BotAccessRequestPrompt, BotAccessChoice) -> Option<BotAccessTallyProof> + Send + Sync>>,
}

/// The authorize callback (`(prompt, choice) => Promise<void | receipt>`).
pub type BotAccessAuthorizer = Arc<
    dyn Fn(
            BotAccessRequestPrompt,
            BotAccessChoice,
        ) -> Pin<Box<dyn Future<Output = BotResult<Option<BotAccessAuthorizationReceipt>>> + Send>>
        + Send
        + Sync,
>;

fn dead_owner() -> BotError {
    BotError::stale("This access request is no longer active. Ask again.")
}

fn assert_owner(prompt: &BotAccessRequestPrompt, now: i64) -> BotResult<()> {
    let Some(owner) = &prompt.owner else {
        return Err(dead_owner());
    };
    if owner.signal.aborted() || owner.deadline < 0 || now >= owner.deadline {
        return Err(dead_owner());
    }
    Ok(())
}

/// `createBotAccessAuthorizer`.
pub fn create_bot_access_authorizer(deps: BotAccessAuthorizerDeps) -> BotAccessAuthorizer {
    Arc::new(move |prompt, choice| {
        let deps = deps.clone();
        Box::pin(async move {
            let prompt = prompt;
            // A retained prompt may belong to a publication whose receipt read failed.
            if prompt.target == BotAccessTarget::Folder
                && prompt.grant.is_some()
                && prompt.choices.contains(&BotAccessChoice::Always)
                && let Some(folder_committed) = &deps.folder_committed
            {
                match folder_committed(prompt.bot_id.clone(), prompt.wait_id.clone()).await {
                    Ok(true) => {
                        return Ok(Some(BotAccessAuthorizationReceipt {
                            saved_for_future: Some(true),
                            ..Default::default()
                        }));
                    }
                    Ok(false) => {}
                    Err(error) if choice == BotAccessChoice::Always => return Err(error),
                    Err(_) => {}
                }
            }
            let auth = prompt.authorization.clone();
            let owner = prompt.owner.clone();
            let now = (deps.now)();
            assert_owner(&prompt, now)?;
            let owner_validate = owner.as_ref().ok_or_else(dead_owner)?.validate.clone();
            owner_validate().await?;
            assert_owner(&prompt, (deps.now)())?;
            let always_shape_ok = choice != BotAccessChoice::Always
                || (auth.target == BotAccessTarget::Folder
                    && prompt
                        .grant
                        .as_ref()
                        .is_some_and(|grant| grant.folder_path == auth.root && grant.root_id == auth.root_id)
                    && prompt.target == BotAccessTarget::Folder);
            if auth.request_ids.is_empty()
                || !auth.choices.contains(&choice)
                || auth.target != prompt.target
                || !always_shape_ok
            {
                return Err(BotError::new("That answer doesn't match the card."));
            }
            match (deps.revalidate)(prompt.bot_id.clone(), auth.policy_revision.clone()).await {
                Ok(()) => {}
                Err(error) if matches!(error, BotError::RuntimeAuthority { .. }) => {
                    return Err(BotError::stale(error.message()));
                }
                Err(error) => return Err(error),
            }
            let requested = match auth.target {
                BotAccessTarget::WholeMac => "whole_mac".to_owned(),
                BotAccessTarget::Folder => auth.root.clone(),
            };
            let target = (deps.resolve_target)(requested).await?;
            let target_matches = match (&target, auth.target) {
                (BotAccessResolution::WholeMac, BotAccessTarget::WholeMac) => true,
                (
                    BotAccessResolution::Folder { root, device, inode, inventory_revision, always, .. },
                    BotAccessTarget::Folder,
                ) => {
                    let always_ok = choice != BotAccessChoice::Always
                        || match always {
                            crate::bot_access_target::BotAccessAlways::New => auth.root_id.is_none(),
                            crate::bot_access_target::BotAccessAlways::Existing { root_id } => {
                                Some(root_id) == auth.root_id.as_ref()
                            }
                            crate::bot_access_target::BotAccessAlways::None { .. } => false,
                        };
                    let root_string = root.to_string_lossy();
                    root_string == auth.root
                        && auth
                            .identity
                            .as_ref()
                            .is_some_and(|identity| identity.device == *device && identity.inode == *inode)
                        && *inventory_revision == auth.inventory_revision
                        && always_ok
                }
                _ => false,
            };
            if !target_matches {
                return Err(BotError::stale("That folder changed. Ask for access again."));
            }
            assert_owner(&prompt, (deps.now)())?;
            let tally = deps.capture_decision.as_ref().and_then(|capture| capture(&prompt, choice));
            let decision_receipt = tally
                .as_ref()
                .map(|tally| BotAccessAuthorizationReceipt { tally: Some(tally.clone()), ..Default::default() });
            if choice == BotAccessChoice::NotNow {
                return Ok(decision_receipt);
            }
            let mut revision = auth.policy_revision.clone();
            if choice == BotAccessChoice::Always {
                let identity =
                    auth.identity.clone().ok_or_else(|| BotError::new("That answer doesn't match the card."))?;
                let input = BotFolderGrantInput {
                    audience_id: deps.audience_id.clone(),
                    bot_id: prompt.bot_id.clone(),
                    folder_path: auth.root.clone(),
                    root_id: auth.root_id.clone(),
                    expected_revision: auth.policy_revision.clone(),
                    expected_inventory_revision: auth.inventory_revision.clone(),
                    expected_identity: FolderIdentity { device: identity.device, inode: identity.inode },
                    operation_id: prompt.wait_id.clone(),
                    approval_tally: tally.as_ref().map(|tally| BotFolderApprovalTally {
                        version: 1,
                        authorization_fingerprint: tally.authorization_fingerprint.clone(),
                        offered: tally.offered,
                        decided_at: tally.decided_at,
                    }),
                };
                let owner_prompt = prompt.clone();
                let now_fn = Arc::clone(&deps.now);
                let owner_assert: GrantOwnerAssert = Arc::new(move || assert_owner(&owner_prompt, (now_fn)()));
                match (deps.grant_folder)(input, owner_assert).await {
                    Ok(value) => revision = value,
                    Err(error) => {
                        let committed = match &deps.folder_committed {
                            Some(folder_committed) => {
                                folder_committed(prompt.bot_id.clone(), prompt.wait_id.clone()).await?
                            }
                            None => false,
                        };
                        if !committed {
                            return Err(error);
                        }
                        let _ =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (deps.changed)(&prompt.bot_id)));
                        return Ok(Some(BotAccessAuthorizationReceipt {
                            saved_for_future: Some(true),
                            tally,
                            ..Default::default()
                        }));
                    }
                }
            }
            let outcome: BotResult<()> = async {
                (deps.revalidate)(prompt.bot_id.clone(), revision.clone()).await?;
                let owner = prompt.owner.as_ref().ok_or_else(dead_owner)?;
                (owner.validate)().await?;
                let requested = match auth.target {
                    BotAccessTarget::WholeMac => "whole_mac".to_owned(),
                    BotAccessTarget::Folder => auth.root.clone(),
                };
                let final_target = (deps.resolve_target)(requested).await?;
                let final_matches = match (&final_target, auth.target) {
                    (BotAccessResolution::WholeMac, BotAccessTarget::WholeMac) => true,
                    (
                        BotAccessResolution::Folder { root, device, inode, inventory_revision, .. },
                        BotAccessTarget::Folder,
                    ) => {
                        root.to_string_lossy() == auth.root
                            && auth
                                .identity
                                .as_ref()
                                .is_some_and(|identity| identity.device == *device && identity.inode == *inode)
                            && (choice != BotAccessChoice::Once || *inventory_revision == auth.inventory_revision)
                    }
                    _ => false,
                };
                if !final_matches {
                    return Err(BotError::stale("That folder changed. Ask for access again."));
                }
                assert_owner(&prompt, (deps.now)())?;
                let now = (deps.now)();
                let grant = BotRunAccessGrant {
                    request_ids: auth.request_ids.clone(),
                    target: auth.target,
                    key: if auth.target == BotAccessTarget::WholeMac {
                        "whole_mac".to_owned()
                    } else {
                        auth.root.clone()
                    },
                    root: auth.root.clone(),
                    label: prompt.label.clone(),
                    identity: auth.identity.as_ref().map(|identity| RunAccessIdentity {
                        device: identity.device.clone(),
                        inode: identity.inode.clone(),
                    }),
                    policy_revision: revision.clone(),
                    access: BotFileToolAccess::Write,
                    owner: RunAccessOwner { kind: "access".to_owned(), id: prompt.wait_id.clone() },
                    granted_at: now,
                    expires_at: now.saturating_add(BOT_RUN_ACCESS_MAX_AGE_MS).min(owner.deadline),
                };
                deps.run_access.grant(&prompt.bot_id, grant.clone())?;
                if choice == BotAccessChoice::Always
                    && let Some(owner) = &prompt.owner
                {
                    deps.run_access.record_publication(
                        &prompt.bot_id,
                        grant,
                        BotRunAccessOwner { signal: owner.signal.clone(), deadline: owner.deadline },
                    )?;
                }
                Ok(())
            }
            .await;
            if let Err(error) = outcome {
                if choice != BotAccessChoice::Always {
                    return Err(error);
                }
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (deps.changed)(&prompt.bot_id)));
                return Ok(Some(BotAccessAuthorizationReceipt {
                    saved_for_future: Some(true),
                    tally,
                    ..Default::default()
                }));
            }
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (deps.changed)(&prompt.bot_id)));
            Ok(decision_receipt)
        })
    })
}

/// The receipts lookup for decision settlement.
pub type BotAccessDecisionReceipts = Arc<
    dyn Fn(String, String) -> Pin<Box<dyn Future<Output = BotResult<Vec<BotFolderApprovalReceipt>>> + Send>>
        + Send
        + Sync,
>;

/// `createBotAccessDecisionSettlement` dependencies.
#[derive(Clone)]
pub struct BotAccessDecisionSettlementDeps {
    /// Time source.
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Allow-list service.
    pub allow_list: BotAllowList,
    /// Original journal receipts.
    pub receipts: BotAccessDecisionReceipts,
}

/// `createBotAccessDecisionSettlement`.
#[derive(Clone)]
pub struct BotAccessDecisionSettlement {
    deps: BotAccessDecisionSettlementDeps,
    pending_always: Arc<Mutex<HashMap<String, BotAccessTallyProof>>>,
}

impl BotAccessDecisionSettlement {
    /// Build the decision settlement.
    pub fn new(deps: BotAccessDecisionSettlementDeps) -> Self {
        Self { deps, pending_always: Arc::new(Mutex::new(HashMap::new())) }
    }

    fn offered(prompt: &BotAccessRequestPrompt) -> bool {
        prompt.choices.contains(&BotAccessChoice::Always) && prompt.approval_count.is_some()
    }

    fn choice_of(answer: crate::bot_approval_tallies::BotApprovalAnswer) -> BotAccessChoice {
        match answer {
            crate::bot_approval_tallies::BotApprovalAnswer::Allow => BotAccessChoice::Once,
            crate::bot_approval_tallies::BotApprovalAnswer::AllowAlways => BotAccessChoice::Always,
            crate::bot_approval_tallies::BotApprovalAnswer::Deny => BotAccessChoice::NotNow,
        }
    }

    /// Capture the private tally proof after exact live validation.
    pub fn capture_decision(
        &self,
        prompt: &BotAccessRequestPrompt,
        choice: BotAccessChoice,
    ) -> Option<BotAccessTallyProof> {
        if prompt.target != BotAccessTarget::Folder {
            return None;
        }
        let fingerprint = prompt.authorization_fingerprint.clone()?;
        if choice == BotAccessChoice::Always
            && let Some(previous) = self.pending_always.lock().ok().and_then(|map| map.get(&prompt.wait_id).cloned())
        {
            return Some(previous);
        }
        let proof = BotAccessTallyProof {
            authorization_fingerprint: fingerprint,
            offered: Self::offered(prompt),
            decided_at: (self.deps.now)(),
        };
        if choice == BotAccessChoice::Always
            && let Ok(mut map) = self.pending_always.lock()
        {
            map.insert(prompt.wait_id.clone(), proof.clone());
        }
        Some(proof)
    }

    /// Forget inactive pending Always proofs.
    pub fn forget_inactive(&self, wait_ids: &HashSet<String>) {
        if let Ok(mut map) = self.pending_always.lock() {
            map.retain(|id, _| wait_ids.contains(id));
        }
    }

    /// Authorize with saved-decision recovery.
    pub async fn authorize(
        &self,
        prompt: BotAccessRequestPrompt,
        choice: BotAccessChoice,
        authorize: BotAccessAuthorizer,
    ) -> BotResult<Option<BotAccessAuthorizationReceipt>> {
        if prompt.target == BotAccessTarget::Folder
            && let Some(fingerprint) = &prompt.authorization_fingerprint
        {
            let saved = self.deps.allow_list.decision(&prompt.bot_id, &prompt.wait_id, fingerprint).await?;
            if let Some(saved) = saved
                && saved.source == crate::bot_approval_tallies::BotApprovalSource::Person
            {
                return Ok(Some(BotAccessAuthorizationReceipt {
                    effective_choice: Some(Self::choice_of(saved.answer)),
                    saved_for_future: (saved.answer == crate::bot_approval_tallies::BotApprovalAnswer::AllowAlways)
                        .then_some(true),
                    ..Default::default()
                }));
            }
        }
        authorize(prompt, choice).await
    }

    /// Settle a choice after authorization.
    pub async fn settle(
        &self,
        prompt: BotAccessRequestPrompt,
        choice: BotAccessChoice,
        receipt: Option<BotAccessAuthorizationReceipt>,
    ) -> BotResult<Option<BotAccessAuthorizationReceipt>> {
        if prompt.target != BotAccessTarget::Folder {
            return Ok(receipt);
        }
        let Some(fingerprint) = prompt.authorization_fingerprint.clone() else {
            return Ok(receipt);
        };
        if choice == BotAccessChoice::Always {
            let records = (self.deps.receipts)(prompt.bot_id.clone(), prompt.wait_id.clone()).await?;
            for record in records {
                self.deps
                    .allow_list
                    .settle_folder(BotFolderApprovalInput {
                        bot_id: record.bot_id,
                        path: record.path,
                        decision_id: record.decision_id,
                        authorization_fingerprint: record.authorization_fingerprint,
                        source: record.source,
                        answer: crate::bot_allow_list::FolderAnswer::Always,
                        offered: record.offered,
                        decided_at: Some(record.decided_at),
                        label: None,
                        origin: Some(crate::bot_approval_tallies::BotApprovalOrigin::Historical),
                    })
                    .await?;
            }
            return Ok(receipt);
        }
        let receipt = receipt.unwrap_or_default();
        let tally = receipt.tally.clone();
        let offered = tally.as_ref().map_or_else(|| Self::offered(&prompt), |tally| tally.offered);
        let answer = match choice {
            BotAccessChoice::Once => crate::bot_allow_list::FolderAnswer::Once,
            BotAccessChoice::Always => crate::bot_allow_list::FolderAnswer::Always,
            BotAccessChoice::NotNow => crate::bot_allow_list::FolderAnswer::NotNow,
        };
        let result = self
            .deps
            .allow_list
            .settle_folder(BotFolderApprovalInput {
                bot_id: prompt.bot_id.clone(),
                path: prompt.authorization.root.clone(),
                decision_id: prompt.wait_id.clone(),
                authorization_fingerprint: fingerprint,
                source: crate::bot_approval_tallies::BotApprovalSource::Person,
                answer,
                offered,
                decided_at: tally.as_ref().map(|tally| tally.decided_at),
                label: Some(prompt.label.clone()),
                origin: Some(if tally.is_some() {
                    crate::bot_approval_tallies::BotApprovalOrigin::Live
                } else {
                    crate::bot_approval_tallies::BotApprovalOrigin::Historical
                }),
            })
            .await?;
        Ok(Some(BotAccessAuthorizationReceipt { hint: result.hint, ..receipt }))
    }

    /// Recover an absent prompt's publication receipt from the journal.
    pub async fn reconcile_absent(&self, bot_id: &str, decision_id: &str) -> BotResult<bool> {
        let records = (self.deps.receipts)(bot_id.to_owned(), decision_id.to_owned()).await?;
        for record in &records {
            self.deps
                .allow_list
                .settle_folder(BotFolderApprovalInput {
                    bot_id: record.bot_id.clone(),
                    path: record.path.clone(),
                    decision_id: record.decision_id.clone(),
                    authorization_fingerprint: record.authorization_fingerprint.clone(),
                    source: record.source,
                    answer: crate::bot_allow_list::FolderAnswer::Always,
                    offered: record.offered,
                    decided_at: Some(record.decided_at),
                    label: None,
                    origin: Some(crate::bot_approval_tallies::BotApprovalOrigin::Historical),
                })
                .await?;
        }
        Ok(!records.is_empty())
    }
}

/// Helper to build a resolver closure over `BotAccessTargetDeps`.
pub fn access_target_resolver(
    deps: Arc<BotAccessTargetDeps>,
) -> Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = BotResult<BotAccessResolution>> + Send>> + Send + Sync> {
    Arc::new(move |requested| {
        let deps = Arc::clone(&deps);
        Box::pin(async move { crate::bot_access_target::resolve_bot_access_target(&requested, &deps).await })
    })
}
