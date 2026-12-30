//! Bot allow-list service: remembered approvals, folder history and publication
//! (`main/services/bot-runtime/bot-allow-list.ts`).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex};

use aiden_approvals::rules::{
    BOT_APPROVAL_RULES_PROFILE_MAX, BotGrantOperation, BotGrantResult, BotPublication, OperationStatus, RulesError,
    ToolApprovalRuleBook,
};
use aiden_shared::tool_approval_scope::{
    BOT_APPROVAL_RULES_PER_BOT_MAX, BotApprovalRuleTarget, bot_always_allow_label, bot_approval_rule_key,
    describe_bot_approval_rule,
};
use regex::Regex;

use crate::bot_approval_tallies::{
    BotApprovalAnswer, BotApprovalDecision, BotApprovalDecisionEntry, BotApprovalHintContext, BotApprovalOrigin,
    BotApprovalPublicationContext, BotApprovalPublicationStatus, BotApprovalRecordingContext, BotApprovalReplayOffer,
    BotApprovalSource, BotApprovalTallies, BotApprovalTallyKey, bot_approval_nudge_hint,
};
use crate::bot_approvals::{
    AssertCurrent, BotAllowListRelease, BotApprovalRequirements, BotApprovalRuleRemember, BotApprovals,
};
use crate::error::{BotError, BotResult};

/// `BotFolderApprovalReceipt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotFolderApprovalReceipt {
    /// Bot id.
    pub bot_id: String,
    /// Decision id.
    pub decision_id: String,
    /// Folder path.
    pub path: String,
    /// Authorization fingerprint.
    pub authorization_fingerprint: String,
    /// Whether Always was offered.
    pub offered: bool,
    /// Decision timestamp.
    pub decided_at: i64,
    /// Always.
    pub answer: String,
    /// Person.
    pub source: BotApprovalSource,
}

/// `folder answer` of a folder card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderAnswer {
    /// Allow once.
    Once,
    /// Always for this folder.
    Always,
    /// Not now.
    NotNow,
}

/// `BotFolderApprovalInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotFolderApprovalInput {
    /// Bot id.
    pub bot_id: String,
    /// Folder path.
    pub path: String,
    /// Decision id.
    pub decision_id: String,
    /// Authorization fingerprint.
    pub authorization_fingerprint: String,
    /// Decision source.
    pub source: BotApprovalSource,
    /// Answer.
    pub answer: FolderAnswer,
    /// Whether Always was offered.
    pub offered: bool,
    /// Original decision time.
    pub decided_at: Option<i64>,
    /// Display label.
    pub label: Option<String>,
    /// Live or historical provenance.
    pub origin: Option<BotApprovalOrigin>,
}

/// `BotApprovalSettlementInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalSettlementInput {
    /// Bot id.
    pub bot_id: String,
    /// Host-owned turn routing.
    pub hint_eligible: Option<bool>,
    /// Remembered target and display title.
    pub remember: BotApprovalRuleRemember,
    /// Original consent requirements.
    pub requirements: Option<BotApprovalRequirements>,
    /// The person's decision.
    pub decision: BotApprovalDecision,
}

/// `BotApprovalSettlementContext`.
#[derive(Clone, Default)]
pub struct BotApprovalSettlementContext {
    /// Ephemeral main-only publication guard.
    pub validate_publication: Option<AssertCurrent>,
}

/// `BotApprovalSettlement`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotApprovalSettlement {
    /// Nudge hint for the model.
    pub hint: Option<String>,
    /// Published rule release.
    pub publication: Option<BotAllowListRelease>,
}

/// A matched remembered rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalRuleMatch {
    /// Rule id.
    pub id: String,
}

/// An offered Always count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotAllowOffer {
    /// Repeat count (3..=20) or 0 for the first offer.
    pub count: u32,
}

/// One row in the allow-list (`BotAllowedEntry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotAllowedEntry {
    /// `"rule"` or `"folder"`.
    pub kind: String,
    /// Entry id.
    pub id: String,
    /// Bot id.
    pub bot_id: String,
    /// Display text.
    pub what: String,
    /// Creation time (ISO string).
    pub created_at: String,
    /// Rule uses.
    pub uses: u64,
    /// Last use (ISO string).
    pub last_used_at: Option<String>,
}

/// `BotAllowListPort`.
#[async_trait::async_trait]
pub trait BotAllowListPort: Send + Sync {
    /// Current consent revision for a target.
    async fn consent_revision(&self, bot_id: &str, target: &BotApprovalRuleTarget) -> BotResult<String>;
    /// Exact remembered rule for a target.
    async fn match_rule(&self, bot_id: &str, target: &BotApprovalRuleTarget)
    -> BotResult<Option<BotApprovalRuleMatch>>;
    /// Offer Always and its repeat nudge count.
    async fn offer(&self, bot_id: &str, target: &BotApprovalRuleTarget) -> BotResult<Option<BotAllowOffer>>;
    /// Record a rule use.
    async fn used(&self, bot_id: &str, rule_id: &str) -> BotResult<()>;
}

/// Folder-entry lookup callback.
pub type FolderEntriesLookup =
    Arc<dyn Fn(Option<&str>) -> Pin<Box<dyn Future<Output = BotResult<Vec<BotAllowedEntry>>> + Send>> + Send + Sync>;
/// Folder revoke callback.
pub type RevokeFolder =
    Arc<dyn Fn(String, String) -> Pin<Box<dyn Future<Output = BotResult<bool>> + Send>> + Send + Sync>;
/// Async string lookup callback.
pub type AsyncStringLookup =
    Arc<dyn Fn(&str) -> Pin<Box<dyn Future<Output = BotResult<Option<String>>> + Send>> + Send + Sync>;

/// `BotAllowListDeps`.
#[derive(Clone)]
pub struct BotAllowListDeps {
    /// The persisted rule book.
    pub rules: Arc<ToolApprovalRuleBook>,
    /// Folder rows.
    pub folder_entries: FolderEntriesLookup,
    /// Revoke one folder approval.
    pub revoke_folder: RevokeFolder,
    /// Decision receipts and tallies.
    pub tallies: BotApprovalTallies,
    /// Live approval waits.
    pub approvals: Arc<BotApprovals>,
    /// Bot display name.
    pub bot_name: AsyncStringLookup,
    /// Connection display name.
    pub connection_name: AsyncStringLookup,
    /// Error reporter.
    pub log: Option<Arc<dyn Fn(&str, String) + Send + Sync>>,
}

type ChangeListener = Arc<dyn Fn(&str) + Send + Sync>;

struct Inner {
    deps: BotAllowListDeps,
    listeners: Mutex<Vec<ChangeListener>>,
}

/// `BotAllowList`.
#[derive(Clone)]
pub struct BotAllowList {
    inner: Arc<Inner>,
}

fn rules_error(error: RulesError) -> BotError {
    BotError::new(error.to_string())
}

static URLS: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)(?:https?://|file://)\S*").ok());
static INVISIBLE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"[\p{Cc}\p{Cf}]").ok());

/// One bounded line for a card or a hint: no address, no control or invisible character.
fn clean(value: &str, fallback: &str) -> String {
    let (Some(urls), Some(invisible)) = (URLS.as_ref(), INVISIBLE.as_ref()) else { return fallback.to_owned() };
    let without_urls = urls.replace_all(value, "");
    let visible = invisible.replace_all(&without_urls, " ");
    let collapsed = visible.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut bounded = String::new();
    let mut units = 0usize;
    for scalar in collapsed.chars() {
        let length = scalar.len_utf16();
        if units + length > 200 {
            break;
        }
        bounded.push(scalar);
        units += length;
    }
    let trimmed = bounded.trim();
    if trimmed.is_empty() { fallback.to_owned() } else { trimmed.to_owned() }
}

fn operation_status(operation: &BotGrantOperation) -> BotApprovalPublicationStatus {
    match operation.status {
        OperationStatus::Published => BotApprovalPublicationStatus::Published,
        OperationStatus::Revoked => BotApprovalPublicationStatus::Revoked,
    }
}

fn block_on_local<T: Send + 'static>(future: impl Future<Output = T> + Send + 'static) -> Option<T> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
            return;
        };
        let _ = sender.send(runtime.block_on(future));
    });
    receiver.recv().ok()
}

impl BotAllowList {
    /// Build the allow-list service.
    pub fn new(deps: BotAllowListDeps) -> Self {
        let service = Self { inner: Arc::new(Inner { deps, listeners: Mutex::new(Vec::new()) }) };
        let inner = Arc::downgrade(&service.inner);
        let _ = service.inner.deps.rules.on_bot_change(move |bot_id| {
            if let Some(inner) = inner.upgrade() {
                let listeners: Vec<ChangeListener> =
                    inner.listeners.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
                for listener in listeners {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener(bot_id)));
                }
            }
        });
        service
    }

    fn log(&self, error: impl Into<String>) {
        if let Some(log) = &self.inner.deps.log {
            log("The Bot's remembered approval could not be saved.", error.into());
        }
    }

    async fn label(&self, target: &BotApprovalRuleTarget, title: &str) -> String {
        match target {
            BotApprovalRuleTarget::Connection { server_id, .. } => {
                let raw = (self.inner.deps.connection_name)(server_id)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "Connected app".to_owned());
                let app = clean(&raw, "Connected app");
                let action = clean(title, "Action");
                clean(&format!("{app} · {action}"), "Connected app")
            }
            BotApprovalRuleTarget::Site { .. } => clean(&describe_bot_approval_rule(target, title), "Website action"),
        }
    }

    /// What a nudge names: the action, the button, and where the rule lives.
    async fn hint_display(&self, bot_id: &str, target: &BotApprovalRuleTarget, title: &str) -> BotApprovalHintContext {
        let bot_name = (self.inner.deps.bot_name)(bot_id).await.ok().flatten();
        let bot_name = clean(bot_name.as_deref().unwrap_or("this Bot"), "this Bot");
        BotApprovalHintContext {
            label: self.label(target, title).await,
            choice: clean(&bot_always_allow_label(&bot_name), "Always allow"),
            place: Some("add a rule in Settings → Approvals & Automation → Approvals".to_owned()),
        }
    }

    async fn current_grant(
        &self,
        bot_id: &str,
        target: &BotApprovalRuleTarget,
        rule_id: &str,
    ) -> BotResult<Option<BotAllowListRelease>> {
        let rules = &self.inner.deps.rules;
        let revision = rules.bot_consent_revision(bot_id, target).map_err(rules_error)?;
        let rule = rules.match_bot(bot_id, target).map_err(rules_error)?;
        let Some(rule) = rule else { return Ok(None) };
        if rule.id != rule_id || revision != rules.bot_consent_revision(bot_id, target).map_err(rules_error)? {
            return Ok(None);
        }
        Ok(Some(BotAllowListRelease {
            target: target.clone(),
            rule_id: rule_id.to_owned(),
            consent_revision: revision,
        }))
    }

    /// The current consent revision.
    pub async fn consent_revision(&self, bot_id: &str, target: &BotApprovalRuleTarget) -> BotResult<String> {
        self.inner.deps.rules.bot_consent_revision(bot_id, target).map_err(rules_error)
    }

    /// Exact remembered rule for a target.
    pub async fn match_rule(
        &self,
        bot_id: &str,
        target: &BotApprovalRuleTarget,
    ) -> BotResult<Option<BotApprovalRuleMatch>> {
        match self.inner.deps.rules.match_bot(bot_id, target) {
            Ok(rule) => Ok(rule.map(|rule| BotApprovalRuleMatch { id: rule.id })),
            Err(_) => Ok(None),
        }
    }

    /// Record a use of a rule.
    pub async fn used(&self, bot_id: &str, rule_id: &str) -> BotResult<()> {
        self.inner.deps.rules.record_bot_use(bot_id, rule_id).map_err(rules_error)
    }

    /// Read a recorded approval decision.
    pub async fn decision(&self, bot_id: &str, id: &str, fingerprint: &str) -> BotResult<Option<BotApprovalDecision>> {
        self.inner.deps.tallies.decision(bot_id, id, fingerprint).await
    }

    /// Offer Always for an eligible card, with its repeat-nudge count.
    pub async fn offer(&self, bot_id: &str, target: &BotApprovalRuleTarget) -> Option<BotAllowOffer> {
        let rules = &self.inner.deps.rules;
        match rules.match_bot(bot_id, target) {
            Ok(Some(_)) => return None,
            Ok(None) => {}
            Err(_) => return None,
        }
        let rows = rules.list_bot(None).ok()?;
        if rows.len() >= BOT_APPROVAL_RULES_PROFILE_MAX
            || rows.iter().filter(|row| row.bot_id == bot_id).count() >= BOT_APPROVAL_RULES_PER_BOT_MAX
        {
            return None;
        }
        let nudge = self.inner.deps.tallies.nudge(bot_id, BotApprovalTallyKey::Target(target.clone())).await.ok()?;
        Some(BotAllowOffer { count: nudge.unwrap_or(0) })
    }

    /// Settle one approval card (`settle`).
    pub async fn settle(
        &self,
        input: BotApprovalSettlementInput,
        context: Option<BotApprovalSettlementContext>,
    ) -> BotResult<BotApprovalSettlement> {
        let deps = &self.inner.deps;
        let always = input.decision.source == BotApprovalSource::Person
            && input.decision.answer == BotApprovalAnswer::AllowAlways;
        let validate_publication = context.and_then(|context| context.validate_publication);
        let prior = if always {
            deps.tallies
                .publication(&input.bot_id, &input.decision.id, &input.decision.authorization_fingerprint)
                .await?
        } else {
            None
        };
        if let Some(prior) = &prior
            && bot_approval_rule_key(&prior.target) != bot_approval_rule_key(&input.remember.target)
        {
            return Err(BotError::new("The saved approval target changed."));
        }
        if always && prior.is_none() {
            let saved = deps
                .tallies
                .decision(&input.bot_id, &input.decision.id, &input.decision.authorization_fingerprint)
                .await?;
            if let Some(saved) = saved {
                if saved.answer != input.decision.answer || saved.source != input.decision.source {
                    return Err(BotError::new("The saved approval decision changed."));
                }
                self.log("The original approval publication context is unavailable.");
                return Ok(BotApprovalSettlement::default());
            }
            if let Some(requirements) = &input.requirements
                && (requirements.authorization_fingerprint != input.decision.authorization_fingerprint
                    || bot_approval_rule_key(&requirements.target) != bot_approval_rule_key(&input.remember.target))
            {
                return Err(BotError::new("The approval requirements do not match this decision."));
            }
        }
        let mut publication_context = prior.as_ref().map(|prior| prior.context.clone());
        if always && publication_context.is_none() {
            let Some(requirements) =
                input.requirements.as_ref().filter(|requirements| !requirements.consent_revision.is_empty())
            else {
                self.log("The original approval publication context is unavailable.");
                return Ok(BotApprovalSettlement::default());
            };
            if prior.is_some() {
                self.log("The original approval publication context is unavailable.");
                return Ok(BotApprovalSettlement::default());
            }
            publication_context = Some(BotApprovalPublicationContext {
                consent_revision: requirements.consent_revision.clone(),
                title: clean(&input.remember.title, "Action"),
                label: self.label(&input.remember.target, &input.remember.title).await,
            });
        }
        let target = prior.as_ref().map_or_else(|| input.remember.target.clone(), |prior| prior.target.clone());
        let saved_decision = if !always {
            deps.tallies.decision(&input.bot_id, &input.decision.id, &input.decision.authorization_fingerprint).await?
        } else {
            None
        };
        let hint_context = if saved_decision.is_none()
            && input.remember.offer.is_some()
            && input.decision.source == BotApprovalSource::Person
            && input.decision.answer == BotApprovalAnswer::Allow
        {
            Some(self.hint_display(&input.bot_id, &target, &input.remember.title).await)
        } else {
            None
        };
        let offered = prior.as_ref().map_or(input.remember.offer.is_some(), |prior| prior.offered);
        let recording_context = BotApprovalRecordingContext {
            hint_eligible: Some(input.hint_eligible.unwrap_or(true)),
            origin: Some(BotApprovalOrigin::Live),
            replay_offer: Some(BotApprovalReplayOffer::Stored),
            hint: hint_context.clone(),
        };
        let result = deps
            .tallies
            .record(
                &input.bot_id,
                BotApprovalTallyKey::Target(target.clone()),
                BotApprovalDecisionEntry {
                    decision: input.decision.clone(),
                    offered,
                    decided_at: None,
                    publication_context: publication_context.clone(),
                },
                Some(recording_context),
            )
            .await?;
        if !always {
            if input.hint_eligible == Some(false)
                || input.decision.source != BotApprovalSource::Person
                || input.decision.answer != BotApprovalAnswer::Allow
                || result.hint_count.is_none()
            {
                return Ok(BotApprovalSettlement::default());
            }
            let hint = match result.hint {
                Some(hint) => hint,
                None => {
                    let display = match hint_context {
                        Some(display) => display,
                        None => self.hint_display(&input.bot_id, &target, &input.remember.title).await,
                    };
                    bot_approval_nudge_hint(&display, result.hint_count.unwrap_or_default())
                }
            };
            return Ok(BotApprovalSettlement { hint: Some(hint), publication: None });
        }
        let mut guard_refused = false;
        let publication: BotResult<Option<BotAllowListRelease>> = async {
            let operation = deps.rules.bot_grant_operation(&input.bot_id, &input.decision.id).map_err(rules_error)?;
            if let Some(operation) = operation {
                if operation.target_key != bot_approval_rule_key(&target) {
                    return Err(BotError::new("The saved approval target changed."));
                }
                deps.tallies
                    .complete_publication(
                        &input.bot_id,
                        &input.decision.id,
                        &input.decision.authorization_fingerprint,
                        operation_status(&operation),
                    )
                    .await?;
                return Ok(None);
            }
            if let Some(prior) = &prior
                && prior.status != BotApprovalPublicationStatus::Pending
            {
                return Ok(None);
            }
            let Some(publication_context) = publication_context.as_ref() else {
                self.log("A new approval publication needs its live validation guard.");
                return Ok(None);
            };
            if validate_publication.is_none() {
                self.log("A new approval publication needs its live validation guard.");
                return Ok(None);
            }
            let validate = validate_publication.clone();
            let guard_refused_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let guard_flag = Arc::clone(&guard_refused_flag);
            let rules = Arc::clone(&deps.rules);
            let (bot_id, rule_target) = (input.bot_id.clone(), target.clone());
            let (label, decision_id) = (publication_context.label.clone(), input.decision.id.clone());
            let expected_consent_revision = Some(publication_context.consent_revision.clone());
            // The rule book asks the guard while it holds its file lock, so this waits off the async workers.
            let publish = tokio::task::spawn_blocking(move || {
                let publication = BotPublication {
                    expected_consent_revision,
                    validate_publication: Some(Box::new(move || {
                        let Some(validate) = validate else { return Ok(()) };
                        match block_on_local(validate()) {
                            Some(Ok(())) => Ok(()),
                            Some(Err(error)) => {
                                guard_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                                Err(error.message().to_owned())
                            }
                            None => {
                                guard_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                                Err("The approval publication guard is unavailable.".to_owned())
                            }
                        }
                    })),
                };
                rules.grant_bot(&bot_id, &rule_target, &label, &decision_id, Some(publication))
            })
            .await
            .map_err(|error| BotError::new(error.to_string()))?;
            let published = match publish {
                Ok(published) => published,
                Err(error) => {
                    if guard_refused_flag.load(std::sync::atomic::Ordering::SeqCst) {
                        guard_refused = true;
                    }
                    return Err(BotError::new(error.to_string()));
                }
            };
            let rule_id = match &published {
                BotGrantResult::Published(rule) => rule.id.clone(),
                BotGrantResult::Revoked => {
                    deps.tallies
                        .complete_publication(
                            &input.bot_id,
                            &input.decision.id,
                            &input.decision.authorization_fingerprint,
                            BotApprovalPublicationStatus::Revoked,
                        )
                        .await?;
                    return Ok(None);
                }
            };
            let receipt = deps.rules.bot_grant_operation(&input.bot_id, &input.decision.id).map_err(rules_error)?;
            if receipt.as_ref().is_some_and(|operation| operation.status == OperationStatus::Revoked) {
                deps.tallies
                    .complete_publication(
                        &input.bot_id,
                        &input.decision.id,
                        &input.decision.authorization_fingerprint,
                        BotApprovalPublicationStatus::Revoked,
                    )
                    .await?;
                return Ok(None);
            }
            let mut grant = self.current_grant(&input.bot_id, &target, &rule_id).await?;
            if grant.is_none() {
                return Ok(None);
            }
            deps.tallies
                .complete_publication(
                    &input.bot_id,
                    &input.decision.id,
                    &input.decision.authorization_fingerprint,
                    BotApprovalPublicationStatus::Published,
                )
                .await?;
            for prompt in deps.approvals.pending(Some(&input.bot_id)) {
                if prompt.wait_id == input.decision.id
                    || prompt.allow_list.as_ref().is_none_or(|allow_list| {
                        bot_approval_rule_key(&allow_list.target) != bot_approval_rule_key(&target)
                    })
                {
                    continue;
                }
                grant = self.current_grant(&input.bot_id, &target, &rule_id).await?;
                let Some(release) = grant.clone() else { break };
                let _ = deps.approvals.release_from_allow_list(&prompt.wait_id, release).await;
            }
            self.current_grant(&input.bot_id, &target, &rule_id).await
        }
        .await;
        match publication {
            Ok(publication) => Ok(BotApprovalSettlement { hint: None, publication }),
            Err(error) => {
                if guard_refused {
                    return Err(error);
                }
                self.log(error.message().to_owned());
                Ok(BotApprovalSettlement::default())
            }
        }
    }

    /// List remembered rules and folder approvals, newest first.
    pub async fn list(&self, bot_id: Option<&str>) -> BotResult<Vec<BotAllowedEntry>> {
        let deps = &self.inner.deps;
        let rules = deps.rules.list_bot(bot_id).map_err(rules_error)?;
        let folders: Vec<BotAllowedEntry> = (deps.folder_entries)(bot_id)
            .await?
            .into_iter()
            .filter(|row| row.kind == "folder" && bot_id.is_none_or(|id| row.bot_id == id))
            .collect();
        let mut entries: Vec<BotAllowedEntry> = rules
            .into_iter()
            .map(|rule| BotAllowedEntry {
                kind: "rule".to_owned(),
                id: rule.id.clone(),
                bot_id: rule.bot_id.clone(),
                what: describe_bot_approval_rule(&rule.target, &rule.label),
                created_at: rule.created_at.clone(),
                uses: rule.uses,
                last_used_at: rule.last_used_at.clone(),
            })
            .collect();
        entries.extend(folders);
        entries.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| a.id.cmp(&b.id)));
        Ok(entries)
    }

    /// Remove one rule or folder approval.
    pub async fn remove(&self, bot_id: &str, entry_id: &str) -> BotResult<bool> {
        let deps = &self.inner.deps;
        if !entry_id.starts_with("folder_") {
            return deps.rules.revoke_bot(bot_id, entry_id).map_err(rules_error);
        }
        let source_id = &entry_id[7..];
        if source_id.is_empty() {
            return Ok(false);
        }
        let exists = (deps.folder_entries)(Some(bot_id))
            .await?
            .iter()
            .any(|row| row.kind == "folder" && row.bot_id == bot_id && row.id == entry_id);
        if !exists {
            return Ok(false);
        }
        let removed = (deps.revoke_folder)(bot_id.to_owned(), source_id.to_owned()).await?;
        if removed {
            self.changed(bot_id);
        }
        Ok(removed)
    }

    /// Repeat-approval nudge for a folder.
    pub async fn folder_offer(&self, bot_id: &str, path: &str) -> Option<BotAllowOffer> {
        self.inner
            .deps
            .tallies
            .nudge(bot_id, BotApprovalTallyKey::Folder { path: path.to_owned() })
            .await
            .ok()
            .flatten()
            .map(|count| BotAllowOffer { count })
    }

    /// Settle one folder card.
    pub async fn settle_folder(&self, input: BotFolderApprovalInput) -> BotResult<BotApprovalSettlement> {
        let deps = &self.inner.deps;
        let answer = match input.answer {
            FolderAnswer::Once => BotApprovalAnswer::Allow,
            FolderAnswer::Always => BotApprovalAnswer::AllowAlways,
            FolderAnswer::NotNow => BotApprovalAnswer::Deny,
        };
        let decision = BotApprovalDecision {
            id: input.decision_id.clone(),
            authorization_fingerprint: input.authorization_fingerprint.clone(),
            answer,
            source: input.source,
        };
        let label = clean(input.label.as_deref().unwrap_or(&input.path), "this folder");
        let hint_context =
            BotApprovalHintContext { label: label.clone(), choice: "Always for this folder".to_owned(), place: None };
        let result = deps
            .tallies
            .record(
                &input.bot_id,
                BotApprovalTallyKey::Folder { path: input.path.clone() },
                BotApprovalDecisionEntry {
                    decision: decision.clone(),
                    offered: input.offered,
                    decided_at: input.decided_at,
                    publication_context: None,
                },
                Some(BotApprovalRecordingContext {
                    hint_eligible: Some(true),
                    origin: Some(input.origin.unwrap_or(BotApprovalOrigin::Live)),
                    replay_offer: Some(BotApprovalReplayOffer::Stored),
                    hint: Some(hint_context.clone()),
                }),
            )
            .await?;
        if input.answer == FolderAnswer::Always {
            deps.tallies
                .complete_publication(
                    &input.bot_id,
                    &decision.id,
                    &decision.authorization_fingerprint,
                    BotApprovalPublicationStatus::Published,
                )
                .await?;
            return Ok(BotApprovalSettlement::default());
        }
        if input.answer == FolderAnswer::Once
            && let Some(count) = result.hint_count
        {
            let hint = result.hint.unwrap_or_else(|| bot_approval_nudge_hint(&hint_context, count));
            return Ok(BotApprovalSettlement { hint: Some(hint), publication: None });
        }
        Ok(BotApprovalSettlement::default())
    }

    /// Read-only authority reconciliation. Missing operations remain pending.
    pub async fn reconcile(&self, bot_id: &str, folder_receipts: Vec<BotFolderApprovalReceipt>) -> BotResult<()> {
        let deps = &self.inner.deps;
        let mut failures: Vec<BotError> = Vec::new();
        let pending = deps.tallies.pending_publications(bot_id).await?;
        for receipt in pending {
            let outcome: BotResult<()> = async {
                let operation = deps.rules.bot_grant_operation(bot_id, &receipt.decision.id).map_err(rules_error)?;
                let Some(operation) = operation else { return Ok(()) };
                if operation.target_key != bot_approval_rule_key(&receipt.target) {
                    return Err(BotError::new("The saved approval target changed."));
                }
                deps.tallies
                    .complete_publication(
                        bot_id,
                        &receipt.decision.id,
                        &receipt.decision.authorization_fingerprint,
                        operation_status(&operation),
                    )
                    .await
            }
            .await;
            if let Err(error) = outcome {
                failures.push(error);
            }
        }
        for receipt in folder_receipts {
            if receipt.bot_id != bot_id {
                continue;
            }
            let outcome = self
                .settle_folder(BotFolderApprovalInput {
                    bot_id: receipt.bot_id,
                    path: receipt.path,
                    decision_id: receipt.decision_id,
                    authorization_fingerprint: receipt.authorization_fingerprint,
                    source: BotApprovalSource::Person,
                    answer: FolderAnswer::Always,
                    offered: receipt.offered,
                    decided_at: Some(receipt.decided_at),
                    label: None,
                    origin: Some(BotApprovalOrigin::Historical),
                })
                .await;
            if let Err(error) = outcome {
                failures.push(error);
            }
        }
        if let Some(error) = failures.into_iter().next() {
            return Err(error);
        }
        Ok(())
    }

    /// Forget a deleted Bot's rules and tallies.
    pub async fn forget_bot(&self, bot_id: &str) -> BotResult<()> {
        let rules = self.inner.deps.rules.clone();
        let bot_id_owned = bot_id.to_owned();
        let rules_result = tokio::task::spawn_blocking(move || rules.forget_bot(&bot_id_owned))
            .await
            .map_err(|error| BotError::new(error.to_string()))?;
        let tallies_result = self.inner.deps.tallies.forget_bot(bot_id).await;
        rules_result.map_err(rules_error)?;
        tallies_result?;
        Ok(())
    }

    /// Notify listeners that a Bot's allow-list changed.
    pub fn changed(&self, bot_id: &str) {
        let listeners: Vec<ChangeListener> =
            self.inner.listeners.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        for listener in listeners {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener(bot_id)));
        }
    }

    /// Listen for allow-list changes.
    pub fn on_change(&self, listener: impl Fn(&str) + Send + Sync + 'static) -> AllowListUnsubscribe {
        let listener: ChangeListener = Arc::new(listener);
        self.inner.listeners.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(Arc::clone(&listener));
        AllowListUnsubscribe { service: self.clone(), listener }
    }
}

/// Removes an allow-list change listener.
pub struct AllowListUnsubscribe {
    service: BotAllowList,
    listener: ChangeListener,
}

impl AllowListUnsubscribe {
    /// Stop listening.
    pub fn call(self) {
        let mut listeners = self.service.inner.listeners.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        listeners.retain(|listener| !Arc::ptr_eq(listener, &self.listener));
    }
}

#[async_trait::async_trait]
impl BotAllowListPort for BotAllowList {
    async fn consent_revision(&self, bot_id: &str, target: &BotApprovalRuleTarget) -> BotResult<String> {
        BotAllowList::consent_revision(self, bot_id, target).await
    }
    async fn match_rule(
        &self,
        bot_id: &str,
        target: &BotApprovalRuleTarget,
    ) -> BotResult<Option<BotApprovalRuleMatch>> {
        BotAllowList::match_rule(self, bot_id, target).await
    }
    async fn offer(&self, bot_id: &str, target: &BotApprovalRuleTarget) -> BotResult<Option<BotAllowOffer>> {
        Ok(BotAllowList::offer(self, bot_id, target).await)
    }
    async fn used(&self, bot_id: &str, rule_id: &str) -> BotResult<()> {
        BotAllowList::used(self, bot_id, rule_id).await
    }
}

/// `reconcileBotAllowListHistory`: startup reconciles each Bot independently.
pub async fn reconcile_bot_allow_list_history(
    service: &BotAllowList,
    bot_ids: &[String],
    receipts: &[BotFolderApprovalReceipt],
    failed: impl Fn(&str, BotError),
) {
    let captured_bot_ids = bot_ids.to_vec();
    let captured_receipts = receipts.to_vec();
    for bot_id in captured_bot_ids {
        let owned: Vec<BotFolderApprovalReceipt> =
            captured_receipts.iter().filter(|receipt| receipt.bot_id == bot_id).cloned().collect();
        if let Err(error) = service.reconcile(&bot_id, owned).await {
            failed(&bot_id, error);
        }
    }
}

/// `createBotAllowList`.
pub fn create_bot_allow_list(deps: BotAllowListDeps) -> BotAllowList {
    BotAllowList::new(deps)
}

/// A `BotAllowedEntry` folder row helper (for callers building folder entries).
pub fn folder_entry(bot_id: &str, id: &str, what: &str, created_at: &str) -> BotAllowedEntry {
    BotAllowedEntry {
        kind: "folder".to_owned(),
        id: id.to_owned(),
        bot_id: bot_id.to_owned(),
        what: what.to_owned(),
        created_at: created_at.to_owned(),
        uses: 0,
        last_used_at: None,
    }
}
