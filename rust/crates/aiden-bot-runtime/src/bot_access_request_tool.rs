//! The `request_access` tool for Bot turns (`main/services/bot-runtime/bot-access-request-tool.ts`).

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolFailure, ToolUpdates};
use aiden_agent_core::validate::validate_tool_arguments;
use aiden_bots::file_tool_router::{BotFileToolAccess, BotFileToolLocation};
use aiden_bots::issues::service::BotIssueRaise;
use aiden_bots::issues::store::{
    BotAccessAuthorization as IssueAccessAuthorization, BotAccessIdentity as IssueAccessIdentity, BotIssueAccess,
    BotIssueAction, BotIssueKind, BotIssueResolution,
};
use aiden_bots::plans::model::AccessIdentity;
use aiden_json::Object;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::bot_access_requests::{
    BotAccessDecision, BotAccessOwner, BotAccessRequestInput, BotAccessRequests, stale_error,
};
use crate::bot_access_target::{BotAccessAlways, BotAccessResolution, RefusedReason, covered_by_bot_locations};
use crate::bot_approvals::AssertCurrent;
use crate::bot_run_access::{BotRunAccess, BotRunAccessCurrentCall};
use crate::bot_tool_policy::bot_run_unattended;
use crate::contracts::{
    BOT_ACCESS_LABEL_MAX_CHARS, BOT_ACCESS_PATH_MAX_BYTES, BOT_ACCESS_REQUEST_MEMO, BOT_ACCESS_WHY_MAX_CHARS,
    BOT_REQUEST_ACCESS_TOOL_NAME, BOT_RUN_ACCESS_MAX_AGE_MS, BotAccessAuthorization, BotAccessChoice, BotAccessTarget,
    bot_access_choices_for, bot_whole_computer_label, without_bot_handoff_controls,
};
use crate::error::{BotError, BotResult, now_ms, random_uuid};
use crate::tools::{BotToolCall, BotToolCandidate, BotToolReplay, arguments_to_serde, error_tool_result, to_aiden};

/// The request port (`Pick<BotAccessRequests, "request">`).
pub type BotAccessRequestFn = Arc<
    dyn Fn(BotAccessRequestInput) -> Pin<Box<dyn Future<Output = BotResult<BotAccessDecision>> + Send>> + Send + Sync,
>;
/// Resolve a requested target.
pub type BotAccessTargetResolver =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = BotResult<BotAccessResolution>> + Send>> + Send + Sync>;
/// Current fixed file locations.
pub type BotFileLocationsFn =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = BotResult<Vec<BotFileToolLocation>>> + Send>> + Send + Sync>;
/// Policy revision lookup.
pub type BotPolicyRevisionFn =
    Arc<dyn Fn(&str) -> Pin<Box<dyn Future<Output = BotResult<String>> + Send>> + Send + Sync>;
/// Raise an issue.
pub type BotRaiseIssueFn =
    Arc<dyn Fn(BotIssueRaise) -> Pin<Box<dyn Future<Output = BotResult<()>> + Send>> + Send + Sync>;
/// Resolve an issue.
pub type BotResolveIssueFn =
    Arc<dyn Fn(&str, &str, BotIssueResolution) -> Pin<Box<dyn Future<Output = BotResult<()>> + Send>> + Send + Sync>;
/// Folder offer callback.
pub type BotFolderOfferFn =
    Arc<dyn Fn(&str, &str) -> Pin<Box<dyn Future<Output = BotResult<Option<u32>>> + Send>> + Send + Sync>;

/// `BotAccessRequestToolDeps`.
#[derive(Clone)]
pub struct BotAccessRequestToolDeps {
    /// The access request registry's request port.
    pub requests: BotAccessRequestFn,
    /// Per-run access grants.
    pub run_access: BotRunAccess,
    /// Resolve a requested path.
    pub resolve_target: BotAccessTargetResolver,
    /// Current fixed file locations.
    pub current_locations: BotFileLocationsFn,
    /// Exact file locations actually installed with these tools.
    pub bound_locations: Vec<BotFileToolLocation>,
    /// Current policy revision.
    pub policy_revision: BotPolicyRevisionFn,
    /// Raise a Needs you issue on unattended turns.
    pub raise_issue: BotRaiseIssueFn,
    /// Resolve a matching fixed issue.
    pub resolve_issue: Option<BotResolveIssueFn>,
    /// Time source.
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    /// Folder repeat-offer lookup.
    pub folder_offer: Option<BotFolderOfferFn>,
}

impl BotAccessRequestToolDeps {
    fn clock(&self) -> i64 {
        self.now.as_ref().map_or_else(now_ms, |now| now())
    }
}

/// A request port over a `BotAccessRequests` registry.
pub fn access_requests_fn(requests: &BotAccessRequests) -> BotAccessRequestFn {
    let requests = requests.clone();
    Arc::new(move |input| {
        let requests = requests.clone();
        Box::pin(async move { requests.request(input).await })
    })
}

/// Validate a saved location using the current tool task, never the completed Always task's API.
pub async fn bot_saved_location_for_call(
    bot_id: &str,
    run_access: &BotRunAccess,
    policy_revision: &BotPolicyRevisionFn,
    call: &BotToolCall,
    expected_revision: Option<&str>,
) -> BotResult<Option<BotFileToolLocation>> {
    call.assert_active()?;
    let ids = call.request_ids()?;
    if call.signal.aborted() || bot_run_unattended(&ids) {
        return Ok(None);
    }
    let revision = policy_revision(bot_id).await?;
    if expected_revision.is_some_and(|expected| expected != revision) {
        return Ok(None);
    }
    let expected_ids = ids.clone();
    let call_for_validate = call.clone();
    let policy_for_validate = Arc::clone(policy_revision);
    let bot_for_validate = bot_id.to_owned();
    let revision_for_validate = revision.clone();
    let validate: AssertCurrent = Arc::new(move || {
        let call = call_for_validate.clone();
        let policy = Arc::clone(&policy_for_validate);
        let bot_id = bot_for_validate.clone();
        let revision = revision_for_validate.clone();
        let expected_ids = expected_ids.clone();
        Box::pin(async move {
            call.assert_active()?;
            let current_ids = call.request_ids()?;
            let still_joined = expected_ids.iter().any(|id| {
                id.as_ref().is_some_and(|id| current_ids.iter().any(|cur| cur.as_deref() == Some(id.as_str())))
            });
            if bot_run_unattended(&current_ids) || !still_joined || policy(&bot_id).await? != revision {
                return Err(stale_error("This task's access changed. Ask again."));
            }
            Ok(())
        })
    });
    run_access
        .saved_location(bot_id, &ids, &revision, BotRunAccessCurrentCall { signal: call.signal.clone(), validate })
        .await
}

fn params_of(value: &Value) -> BotResult<(String, String)> {
    let Some(record) = value.as_object() else {
        return Err(BotError::new("Give a folder path and why you need it."));
    };
    if record.keys().any(|key| key != "path" && key != "why")
        || !record.get("path").is_some_and(Value::is_string)
        || !record.get("why").is_some_and(Value::is_string)
    {
        return Err(BotError::new("Give a folder path and why you need it."));
    }
    let why_raw = record.get("why").and_then(Value::as_str).unwrap_or("");
    let why = without_bot_handoff_controls(why_raw).trim().to_owned();
    if why.is_empty() || !crate::contracts::is_bounded_bot_text(&why, BOT_ACCESS_WHY_MAX_CHARS) {
        return Err(BotError::new("Give a short reason, up to 400 characters."));
    }
    let path = record.get("path").and_then(Value::as_str).unwrap_or("");
    if path.is_empty()
        || path.chars().count() > BOT_ACCESS_PATH_MAX_BYTES
        || path.len() > BOT_ACCESS_PATH_MAX_BYTES
        || path.contains('\0')
    {
        return Err(BotError::new("Keep the folder path under 4,096 bytes."));
    }
    Ok((path.to_owned(), why))
}

fn refused_message(reason: RefusedReason) -> String {
    match reason {
        RefusedReason::FilesystemRoot => {
            format!("Ask for \"whole_mac\" to use the whole {}.", aiden_bots::plans::model::local_computer_noun())
        }
        RefusedReason::Private => "That folder belongs to Aiden and can't be shared with a Bot.".to_owned(),
        RefusedReason::NotFound => "That folder doesn't exist.".to_owned(),
        RefusedReason::NotAbsolute => "Give the folder's full path, like ~/Documents/Taxes.".to_owned(),
        RefusedReason::TooLong => "Keep the folder path under 4,096 bytes.".to_owned(),
    }
}

fn target_kind_str(target: BotAccessTarget) -> &'static str {
    match target {
        BotAccessTarget::Folder => "folder",
        BotAccessTarget::WholeMac => "whole_mac",
    }
}

fn to_issue_authorization(auth: &BotAccessAuthorization) -> IssueAccessAuthorization {
    IssueAccessAuthorization {
        policy_revision: auth.policy_revision.clone(),
        request_ids: auth.request_ids.clone(),
        target: target_kind_str(auth.target).to_owned(),
        root: auth.root.clone(),
        identity: auth
            .identity
            .as_ref()
            .map(|identity| IssueAccessIdentity { device: identity.device.clone(), inode: identity.inode.clone() }),
        root_id: auth.root_id.clone(),
        choices: auth.choices.iter().map(|choice| crate::contracts::choice_str(*choice).to_owned()).collect(),
        inventory_revision: auth.inventory_revision.clone(),
    }
}

fn details_outcome(target: BotAccessTarget, label: &str, outcome: &str) -> Value {
    json!({ "target": target_kind_str(target), "label": label, "outcome": outcome })
}

fn result_for(target: BotAccessTarget, label: &str, outcome: &str, text: String) -> AgentToolResult {
    crate::tools::details_result(text, details_outcome(target, label, outcome))
}

fn parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "minLength": 1,
                "maxLength": BOT_ACCESS_PATH_MAX_BYTES,
            },
            "why": {
                "type": "string",
                "minLength": 1,
                "maxLength": BOT_ACCESS_WHY_MAX_CHARS,
            },
        },
        "required": ["path", "why"],
        "additionalProperties": false,
    })
}

const DESCRIPTION: &str = "Ask the person to read and change a folder outside your current access. Use an absolute path, ~/Documents/Taxes, or \"whole_mac\". The person can allow this task once, always allow an eligible folder, or say Not now. On unattended turns this leaves a Needs you issue; carry on without that access. After approval, use file tools with location \"run.access\". Only one extra folder is available per task; another approval replaces it. Never request Aiden private storage.";

struct SchemaTool {
    parameters: aiden_json::Value,
}

#[async_trait::async_trait]
impl AgentTool for SchemaTool {
    fn name(&self) -> &str {
        BOT_REQUEST_ACCESS_TOOL_NAME
    }
    fn label(&self) -> &str {
        "Request access"
    }
    fn description(&self) -> &str {
        DESCRIPTION
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }
    fn execution_mode(&self) -> Option<aiden_tools::seam::ExecutionMode> {
        Some(aiden_tools::seam::ExecutionMode::Sequential)
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        Err(ToolFailure("An access request needs the Bot's live task.".to_owned()))
    }
}

struct BoundAccessRequestTool {
    bot_id: String,
    deps: BotAccessRequestToolDeps,
    call: BotToolCall,
    parameters: aiden_json::Value,
}

#[async_trait::async_trait]
impl AgentTool for BoundAccessRequestTool {
    fn name(&self) -> &str {
        BOT_REQUEST_ACCESS_TOOL_NAME
    }
    fn label(&self) -> &str {
        "Request access"
    }
    fn description(&self) -> &str {
        DESCRIPTION
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }
    fn execution_mode(&self) -> Option<aiden_tools::seam::ExecutionMode> {
        Some(aiden_tools::seam::ExecutionMode::Sequential)
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: Object,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let raw = arguments_to_serde(&arguments);
        validate_tool_arguments(BOT_REQUEST_ACCESS_TOOL_NAME, &self.parameters, &arguments, None)
            .map_err(ToolFailure)?;
        let (path, why) = params_of(&raw).map_err(|error| ToolFailure(error.message().to_owned()))?;
        let call = &self.call;
        let deps = &self.deps;
        call.assert_active().map_err(|error| ToolFailure(error.message().to_owned()))?;
        if call.signal.aborted() {
            return Err(ToolFailure(call.signal.reason_or("The access request was aborted.")));
        }
        let target =
            (deps.resolve_target)(path.clone()).await.map_err(|error| ToolFailure(error.message().to_owned()))?;
        if let BotAccessResolution::Refused { reason } = target {
            return Ok(error_tool_result(refused_message(reason), Value::Null));
        }
        let revision =
            (deps.policy_revision)(&self.bot_id).await.map_err(|error| ToolFailure(error.message().to_owned()))?;
        let fixed = (deps.current_locations)().await.map_err(|error| ToolFailure(error.message().to_owned()))?;
        if (deps.policy_revision)(&self.bot_id).await.map_err(|error| ToolFailure(error.message().to_owned()))?
            != revision
        {
            return Err(ToolFailure("This Bot's access changed. Ask for access again.".to_owned()));
        }
        let ids = call.request_ids().map_err(|error| ToolFailure(error.message().to_owned()))?;
        let request_ids: Vec<String> = ids.iter().filter_map(Clone::clone).collect();
        if ids.is_empty() || request_ids.is_empty() {
            return Err(ToolFailure("The owning Bot task is unavailable. Ask again in a new task.".to_owned()));
        }
        call.assert_active().map_err(|error| ToolFailure(error.message().to_owned()))?;
        let (target_kind, root, label, place, identity, inventory_revision, order_target) = match &target {
            BotAccessResolution::WholeMac => (
                BotAccessTarget::WholeMac,
                "/".to_owned(),
                bot_whole_computer_label().to_owned(),
                None,
                None,
                None,
                BotAccessTarget::WholeMac,
            ),
            BotAccessResolution::Folder { root, label, place, device, inode, inventory_revision, .. } => (
                BotAccessTarget::Folder,
                root.to_string_lossy().into_owned(),
                label.clone(),
                Some(place.clone()),
                Some(AccessIdentity { device: device.clone(), inode: inode.clone() }),
                inventory_revision.clone(),
                BotAccessTarget::Folder,
            ),
            BotAccessResolution::Refused { .. } => unreachable!(),
        };
        let key = if target_kind == BotAccessTarget::WholeMac { "whole_mac".to_owned() } else { root.clone() };
        let issue_key = format!("access:{key}");
        let dedupe_key = if issue_key.chars().count() <= 400 {
            issue_key
        } else {
            let digest = Sha256::digest(key.as_bytes());
            format!("access:{}", digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>())
        };
        let run = deps.run_access.location(&self.bot_id, &ids, &revision);
        let mut locations = fixed.clone();
        if let Some(run) = &run {
            locations.push(run.clone());
        }
        if covered_by_bot_locations(Path::new(&root), &locations, BotFileToolAccess::Write) {
            if let Some(resolve_issue) = &deps.resolve_issue {
                resolve_issue(&self.bot_id, &dedupe_key, BotIssueResolution::Fixed)
                    .await
                    .map_err(|error| ToolFailure(error.message().to_owned()))?;
            }
            if let Some(run) = &run
                && covered_by_bot_locations(Path::new(&root), std::slice::from_ref(run), BotFileToolAccess::Write)
            {
                return Ok(result_for(
                    order_target,
                    &label,
                    "already_allowed",
                    format!(
                        "You can already read and change {label}. Use file tools with location \"run.access\" to reach it."
                    ),
                ));
            }
            let bound = deps.bound_locations.iter().find(|location| {
                covered_by_bot_locations(Path::new(&root), std::slice::from_ref(location), BotFileToolAccess::Write)
                    && fixed.iter().any(|current| {
                        current.id == location.id
                            && current.root == location.root
                            && current.expected_identity == location.expected_identity
                            && covered_by_bot_locations(
                                Path::new(&root),
                                std::slice::from_ref(current),
                                BotFileToolAccess::Write,
                            )
                    })
            });
            if let Some(bound) = bound {
                return Ok(result_for(
                    order_target,
                    &label,
                    "already_allowed",
                    format!(
                        "You can already read and change {label}. Use file tools with location {} to reach it.",
                        json!(bound.id)
                    ),
                ));
            }
            let saved = bot_saved_location_for_call(
                &self.bot_id,
                &deps.run_access,
                &deps.policy_revision,
                call,
                Some(&revision),
            )
            .await
            .map_err(|error| ToolFailure(error.message().to_owned()))?;
            if let Some(saved) = saved
                && covered_by_bot_locations(Path::new(&root), std::slice::from_ref(&saved), BotFileToolAccess::Write)
            {
                return Ok(result_for(
                    order_target,
                    &label,
                    "already_allowed",
                    format!(
                        "You can already read and change {label}. Use file tools with location \"run.saved\" to reach it. Your separate \"run.access\" folder is unchanged."
                    ),
                ));
            }
            return Ok(result_for(
                order_target,
                &label,
                "already_allowed",
                format!(
                    "{label} is approved for future tasks. This task's bound file tools cannot reach that new fixed location. Start a new task to use it."
                ),
            ));
        }
        if deps.run_access.declined(&self.bot_id, &ids, &key) {
            return Ok(result_for(
                order_target,
                &label,
                "declined_earlier",
                "The person already said not now to this in this task. Carry on without it.".to_owned(),
            ));
        }
        let always_kind = match &target {
            BotAccessResolution::WholeMac => {
                &BotAccessAlways::None { reason: crate::bot_access_target::BotAccessAlwaysReason::Home }
            }
            BotAccessResolution::Folder { always, .. } => always,
            BotAccessResolution::Refused { .. } => unreachable!(),
        };
        let always_offered =
            target_kind == BotAccessTarget::Folder && !matches!(always_kind, BotAccessAlways::None { .. });
        let choices = bot_access_choices_for(target_kind, always_offered);
        let grant = if target_kind == BotAccessTarget::Folder && always_offered {
            let root_id = match always_kind {
                BotAccessAlways::Existing { root_id } => Some(root_id.clone()),
                _ => None,
            };
            Some((root.clone(), root_id))
        } else {
            None
        };
        let mut unique_request_ids = Vec::new();
        for id in &request_ids {
            if !unique_request_ids.contains(id) {
                unique_request_ids.push(id.clone());
            }
        }
        let authorization = BotAccessAuthorization {
            policy_revision: revision.clone(),
            request_ids: unique_request_ids,
            target: target_kind,
            root: root.clone(),
            identity: identity.clone(),
            root_id: grant.as_ref().and_then(|(_, root_id)| root_id.clone()),
            choices: choices.clone(),
            inventory_revision: if target_kind == BotAccessTarget::Folder { inventory_revision.clone() } else { None },
        };
        if bot_run_unattended(&ids) {
            let actions = match &grant {
                Some(_) => vec![BotIssueAction::DismissAccess, BotIssueAction::AllowFolder],
                None => {
                    vec![BotIssueAction::DismissAccess, BotIssueAction::OpenSettings { section: "access".to_owned() }]
                }
            };
            let issue = BotIssueRaise {
                bot_id: self.bot_id.clone(),
                kind: BotIssueKind::AccessNeeded,
                dedupe_key,
                title: format!("Wants to use {label}"),
                body: why.chars().take(280).collect(),
                routine_id: None,
                access: Some(BotIssueAccess {
                    label: label.clone(),
                    folder_path: grant.as_ref().map(|(root, _)| root.clone()),
                    root_id: grant.as_ref().and_then(|(_, root_id)| root_id.clone()),
                    authorization: to_issue_authorization(&authorization),
                }),
                actions,
                quiet: false,
            };
            (deps.raise_issue)(issue).await.map_err(|error| ToolFailure(error.message().to_owned()))?;
            return Ok(result_for(
                order_target,
                &label,
                "asked_later",
                "Nobody can answer a card on this turn, so the person will see this request in your chat. Carry on without it and say what is waiting on it.".to_owned(),
            ));
        }
        let memo = call
            .require_memo(BOT_ACCESS_REQUEST_MEMO, json!({ "requestId": random_uuid() }))
            .map_err(|error| ToolFailure(error.message().to_owned()))?;
        let logical_request_id = memo
            .get("requestId")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolFailure("The access request memo is unavailable.".to_owned()))?
            .to_owned();
        let offer = match &grant {
            Some((root, _)) => match &deps.folder_offer {
                Some(folder_offer) => {
                    (folder_offer)(&self.bot_id, root).await.map_err(|error| ToolFailure(error.message().to_owned()))?
                }
                None => None,
            },
            None => None,
        };
        let deadline = deps.clock() + BOT_RUN_ACCESS_MAX_AGE_MS;
        let call_for_validate = call.clone();
        let authorization_ids = authorization.request_ids.clone();
        let validate: AssertCurrent = Arc::new(move || {
            let call = call_for_validate.clone();
            let authorization_ids = authorization_ids.clone();
            Box::pin(async move {
                call.assert_active()?;
                let current_ids = call.request_ids()?;
                if current_ids.is_empty()
                    || bot_run_unattended(&current_ids)
                    || !authorization_ids
                        .iter()
                        .any(|id| current_ids.iter().any(|current| current.as_deref() == Some(id.as_str())))
                {
                    return Err(stale_error("This access request is no longer part of an attended task."));
                }
                if call.signal.aborted() {
                    return Err(BotError::Aborted(call.signal.reason_or("The access request was aborted.")));
                }
                Ok(())
            })
        });
        validate().await.map_err(|error| ToolFailure(error.message().to_owned()))?;
        let owner = BotAccessOwner { signal: call.signal.clone(), deadline, validate };
        let input = BotAccessRequestInput {
            bot_id: self.bot_id.clone(),
            tool_call_id: call.call_id.clone(),
            logical_request_id,
            target: order_target,
            label: label.clone(),
            place,
            why,
            choices,
            approval_count: offer,
            authorization,
            grant: grant.as_ref().map(|(folder_path, root_id)| crate::bot_access_requests::BotAccessGrant {
                folder_path: folder_path.clone(),
                root_id: root_id.clone(),
            }),
            owner: Some(owner),
            signal: Some(call.signal.clone()),
        };
        let answer = match (deps.requests)(input).await {
            Ok(answer) => answer,
            Err(error) if error.is_stale() => {
                return Ok(result_for(
                    order_target,
                    &label,
                    "access_changed",
                    "Access changed while this request was waiting. Ask for access again if it is still needed."
                        .to_owned(),
                ));
            }
            Err(error) => return Err(ToolFailure(error.message().to_owned())),
        };
        if answer.choice == BotAccessChoice::NotNow {
            deps.run_access.decline(&self.bot_id, &request_ids, &key);
            return Ok(result_for(
                order_target,
                &label,
                "not_now",
                format!("The person said not now. Carry on without {label} and tell them what you couldn't do."),
            ));
        }
        let outcome = crate::contracts::choice_str(answer.choice);
        let text = if answer.saved_for_future == Some(true) {
            format!(
                "The person approved {label} for future tasks. This acknowledgement records that earlier approval and does not grant temporary access or restore removed access. Check current access on a new task."
            )
        } else {
            let mut text = format!(
                "The person allowed {label} for this task. Use the file tools with location \"run.access\" to reach it."
            );
            if answer.choice == BotAccessChoice::Always {
                text.push_str(" It stays allowed from your next task.");
            }
            text
        };
        let mut result = result_for(order_target, &label, outcome, text);
        if let Some(hint) = answer.hint {
            result.content.push(aiden_pi_ai::Content::text(format!("\n\n{hint}")));
        }
        let _ = (BOT_ACCESS_LABEL_MAX_CHARS, to_aiden);
        Ok(result)
    }
}

/// `botAccessRequestCandidate`.
pub fn bot_access_request_candidate(bot_id: &str, deps: BotAccessRequestToolDeps) -> BotToolCandidate {
    let parameters = to_aiden(&parameters());
    let schema: Arc<dyn AgentTool> = Arc::new(SchemaTool { parameters: parameters.clone() });
    let bot_id = bot_id.to_owned();
    let deps_for_bind = deps.clone();
    BotToolCandidate::bound(schema, Some(BotToolReplay::Safe), move |call| {
        Arc::new(BoundAccessRequestTool {
            bot_id: bot_id.clone(),
            deps: deps_for_bind.clone(),
            call,
            parameters: parameters.clone(),
        })
    })
    .interactive()
}
