//! Bot plan authority: `main/services/bot-plans/authority.ts`.
//!
//! Captures a fresh exact admission, validates a proposal against live rules, tools, fixed
//! locations and one folder authorization, and fences every effect with the full binding
//! revision again after the final awaited read.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};

use aiden_core::Clock as _;

use crate::rules::types::{BotRule, bot_locked_rules};

use super::domain::{
    AccessMode, BotAccessAlways, BotAccessResolution, BotAdmission, BotFileToolLocation, BotRunAccessPort, BotToolCall,
    BotToolFacts, FilesMode, RunAccessGrant, RunAccessOwner, RunAccessOwnerKind, covered_by_bot_locations,
};
use super::model::{
    BOT_PLAN_MAX_MS, BotAccessAuthorization, BotAccessChoice, BotAccessTarget, BotPlanItem, BotPlanProposal,
    BotPlanValidation, PlanFileAccess, bot_access_authorization_of,
};
use super::ports::{BotPlanAccessPort, PlanAccessGrant, PlanScope};
use super::runtime::PlanError;
use super::support::{canonical_json, sha256_hex};
use super::validate::{
    BotPlanValidationContext, bot_plan_proposal_fingerprint, bot_plan_rule_fingerprint, validate_bot_plan_proposal,
};

/// `admit(botId)`.
pub type PlanAdmitFn = Arc<dyn Fn(&str) -> Result<BotAdmission, PlanError> + Send + Sync>;
/// `facts(botId, admission)`.
pub type PlanFactsFn = Arc<dyn Fn(&str, &BotAdmission) -> Result<BotToolFacts, PlanError> + Send + Sync>;
/// `rules(botId)`.
pub type PlanRulesFn = Arc<dyn Fn(&str) -> Result<Vec<BotRule>, PlanError> + Send + Sync>;
/// `locations(admission)`.
pub type PlanLocationsFn = Arc<dyn Fn(&BotAdmission) -> Result<Vec<BotFileToolLocation>, PlanError> + Send + Sync>;
/// `resolveTarget(requested)`.
pub type PlanResolveTargetFn = Arc<dyn Fn(&str) -> Result<BotAccessResolution, PlanError> + Send + Sync>;

/// `BotPlanAuthorityDeps`.
#[derive(Clone)]
pub struct BotPlanAuthorityDeps {
    /// Acquire a fresh exact Bot admission.
    pub admit: PlanAdmitFn,
    /// Fresh tool facts for the admission.
    pub facts: PlanFactsFn,
    /// The Bot's stored rules.
    pub rules: PlanRulesFn,
    /// Fixed file locations only; never `run.access` or `run.saved`.
    pub locations: PlanLocationsFn,
    /// Resolve a requested folder against the person's approved roots.
    pub resolve_target: PlanResolveTargetFn,
    /// Ephemeral run grants.
    pub run_access: Arc<dyn BotRunAccessPort>,
    /// Time source.
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    /// Home directory for `~` expansion.
    pub home_directory: Option<Arc<dyn Fn() -> PathBuf + Send + Sync>>,
}

/// `createBotPlanAuthority`: the live plan authority.
pub struct BotPlanAuthority {
    deps: BotPlanAuthorityDeps,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    home: Arc<dyn Fn() -> PathBuf + Send + Sync>,
}

struct Folder {
    root: PathBuf,
    device: String,
    inode: String,
}

fn platform_home() -> PathBuf {
    // A crate never reads the environment, so without `home_directory` a `~` path stays
    // relative and `folder_of` refuses it.
    PathBuf::new()
}

fn has_control_or_format(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0000..=0x001F
            | 0x007F..=0x009F
            | 0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

fn owner_ids(value: Option<&[String]>) -> Option<Vec<String>> {
    let value = value?;
    if value.is_empty() || value.len() > 256 {
        return None;
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut ids = Vec::with_capacity(value.len());
    for id in value {
        if id.trim().is_empty() || id.chars().count() > 256 || id.chars().any(has_control_or_format) {
            return None;
        }
        if !seen.insert(id.clone()) {
            return None;
        }
        ids.push(id.clone());
    }
    Some(ids)
}

fn same_ids(left: &[String], right: &[String]) -> bool {
    let mut left = left.to_vec();
    let mut right = right.to_vec();
    left.sort();
    right.sort();
    left == right
}

fn clock_now(deps: &BotPlanAuthorityDeps) -> Arc<dyn Fn() -> i64 + Send + Sync> {
    deps.now.clone().unwrap_or_else(|| Arc::new(|| aiden_core::SystemClock::new().now_ms()))
}

fn effective_rules(rules: &[BotRule]) -> Result<Vec<BotRule>, PlanError> {
    let locked = bot_locked_rules();
    let locked_ids: std::collections::BTreeSet<&str> = locked.iter().map(|rule| rule.id.as_str()).collect();
    let ordinary: Vec<BotRule> = rules.iter().filter(|rule| !locked_ids.contains(rule.id.as_str())).cloned().collect();
    if ordinary.iter().map(|rule| &rule.id).collect::<std::collections::BTreeSet<_>>().len() != ordinary.len() {
        return Err(PlanError::stale());
    }
    let mut effective = ordinary;
    effective.extend(locked);
    Ok(effective)
}

/// `botPlanBindingRevision`: the full authority plus every effective rule.
pub fn bot_plan_binding_revision(
    authority: &super::domain::BotAuthoritySnapshot,
    rules: &[BotRule],
) -> Result<String, PlanError> {
    let mut refs: Vec<(String, String)> =
        effective_rules(rules)?.iter().map(|rule| (rule.id.clone(), bot_plan_rule_fingerprint(rule))).collect();
    refs.sort_by(|a, b| a.0.cmp(&b.0));
    let rule_values: Vec<Value> =
        refs.into_iter().map(|(id, fingerprint)| json!({ "id": id, "fingerprint": fingerprint })).collect();
    let payload = json!({ "authority": authority.to_json(), "rules": rule_values });
    Ok(sha256_hex(&canonical_json(&payload)))
}

impl BotPlanAuthority {
    /// Build the authority from ports.
    pub fn new(deps: BotPlanAuthorityDeps) -> Self {
        let now = clock_now(&deps);
        let home = deps.home_directory.clone().unwrap_or_else(|| Arc::new(platform_home));
        Self { deps, now, home }
    }

    fn now(&self) -> i64 {
        (self.now)()
    }

    fn assert_live(&self, admission: &BotAdmission, bot_id: &str, call: Option<&BotToolCall>) -> Result<(), PlanError> {
        if admission.authority.bot_id != bot_id
            || admission.signal.aborted()
            || call.is_some_and(|call| call.signal.aborted())
        {
            return Err(PlanError::stale());
        }
        Ok(())
    }

    fn folder_of(&self, requested: &str) -> Result<Option<Folder>, PlanError> {
        if requested.is_empty()
            || requested == super::model::BOT_WHOLE_MAC_REQUEST
            || requested.len() > super::model::BOT_ACCESS_PATH_MAX_BYTES
            || requested.chars().any(has_control_or_format)
        {
            return Ok(None);
        }
        let home = (self.home)();
        let expanded = if requested == "~" {
            home.clone()
        } else if let Some(rest) = requested.strip_prefix("~/") {
            home.join(rest)
        } else {
            PathBuf::from(requested)
        };
        if !expanded.is_absolute() {
            return Ok(None);
        }
        let (root, metadata) = match std::fs::canonicalize(&expanded) {
            Ok(root) => {
                let mut metadata = std::fs::metadata(&root)?;
                let mut root = root;
                if !metadata.is_dir() {
                    root = root.parent().map(Path::to_path_buf).unwrap_or_else(|| root.clone());
                    metadata = std::fs::metadata(&root)?;
                }
                (root, metadata)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound || error.raw_os_error() == Some(20) => {
                return Ok(None);
            }
            Err(error) => return Err(PlanError::new(error.to_string())),
        };
        if !metadata.is_dir() || root == Path::new("/") {
            return Ok(None);
        }
        use std::os::unix::fs::MetadataExt;
        Ok(Some(Folder { root, device: metadata.dev().to_string(), inode: metadata.ino().to_string() }))
    }

    fn fixed_locations(&self, admission: &BotAdmission) -> Result<Vec<BotFileToolLocation>, PlanError> {
        let locations = (self.deps.locations)(admission)?;
        let mut fixed = Vec::with_capacity(locations.len());
        for mut location in locations {
            if location.id == super::model::BOT_RUN_ACCESS_LOCATION_ID
                || location.id == super::model::BOT_RUN_SAVED_LOCATION_ID
            {
                return Err(PlanError::stale());
            }
            let root = std::fs::canonicalize(&location.root).map_err(|error| PlanError::new(error.to_string()))?;
            let metadata = std::fs::metadata(&root).map_err(|error| PlanError::new(error.to_string()))?;
            use std::os::unix::fs::MetadataExt;
            if !metadata.is_dir()
                || location.expected_identity.as_ref().is_some_and(|identity| {
                    identity.device != metadata.dev().to_string() || identity.inode != metadata.ino().to_string()
                })
            {
                return Err(PlanError::stale());
            }
            location.root = root;
            fixed.push(location);
        }
        Ok(fixed)
    }

    fn authorization(
        admission: &BotAdmission,
        target: &BotAccessResolution,
        ids: &[String],
    ) -> Option<BotAccessAuthorization> {
        let BotAccessResolution::Folder { root, device, inode, always, inventory_revision, .. } = target else {
            return None;
        };
        let root_id = match always {
            BotAccessAlways::Existing { root_id } => Some(root_id.clone()),
            _ => None,
        };
        Some(BotAccessAuthorization {
            policy_revision: admission.authority.bot_policy.revision.clone(),
            request_ids: ids.to_vec(),
            target: BotAccessTarget::Folder,
            root: root.to_string_lossy().into_owned(),
            identity: Some(super::model::AccessIdentity { device: device.clone(), inode: inode.clone() }),
            root_id,
            choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Once],
            inventory_revision: inventory_revision.clone(),
        })
    }

    fn matches_target(&self, authorization: &BotAccessAuthorization, target: &BotAccessResolution) -> bool {
        let BotAccessResolution::Folder { root, device, inode, always, inventory_revision, .. } = target else {
            return false;
        };
        let root_matches = root.to_string_lossy() == authorization.root;
        let identity_matches = authorization
            .identity
            .as_ref()
            .is_some_and(|identity| &identity.device == device && &identity.inode == inode);
        let root_id = match always {
            BotAccessAlways::Existing { root_id } => Some(root_id.as_str()),
            _ => None,
        };
        root_matches
            && identity_matches
            && inventory_revision.as_deref() == authorization.inventory_revision.as_deref()
            && root_id == authorization.root_id.as_deref()
    }

    fn scope(
        &self,
        admission: &BotAdmission,
        fixed: &[BotFileToolLocation],
        requested: &str,
        access: PlanFileAccess,
        ids: Option<&[String]>,
    ) -> Result<PlanScope, PlanError> {
        let Some(folder) = self.folder_of(requested)? else {
            return Ok(PlanScope::Invalid);
        };
        // Fixed own-home access is authoritative even though B rejects private storage as a
        // source of NEW grants. The ordinary file router still fences it.
        if covered_by_bot_locations(&folder.root, fixed, access) {
            return Ok(PlanScope::Inside);
        }
        if admission.authority.access_mode != AccessMode::Custom
            || admission.authority.files.mode != FilesMode::Scoped
            || owner_ids(ids).is_none()
        {
            return Ok(PlanScope::Invalid);
        }
        let root = folder.root.to_string_lossy().into_owned();
        let target = (self.deps.resolve_target)(&root)?;
        let matches = matches!(
            &target,
            BotAccessResolution::Folder { root: target_root, device, inode, .. }
                if target_root == &folder.root && device == &folder.device && inode == &folder.inode
        );
        if !matches {
            return Ok(PlanScope::Invalid);
        }
        let ids = ids.unwrap_or(&[]);
        let Some(authorization) = Self::authorization(admission, &target, ids) else {
            return Ok(PlanScope::Invalid);
        };
        let value = serde_json::to_value(&authorization).unwrap_or(Value::Null);
        match bot_access_authorization_of(&value) {
            Some(_) => Ok(PlanScope::Outside { authorization: value }),
            None => Ok(PlanScope::Invalid),
        }
    }

    fn final_fence(
        &self,
        bot_id: &str,
        admission: &BotAdmission,
        expected_binding: &str,
        call: Option<&BotToolCall>,
    ) -> Result<(), PlanError> {
        if let Some(call) = call {
            call.assert_active()?;
        }
        admission.revalidate_before_effect()?;
        let rules = (self.deps.rules)(bot_id)?;
        self.assert_live(admission, bot_id, call)?;
        if bot_plan_binding_revision(&admission.authority, &rules)? != expected_binding {
            return Err(PlanError::stale());
        }
        Ok(())
    }

    /// `validate`: normalize, capture a fresh admission, then validate the proposal.
    pub fn validate(
        &self,
        bot_id: &str,
        input: &Value,
        call: Option<&BotToolCall>,
    ) -> Result<BotPlanValidation, PlanError> {
        self.validate_with_ids(bot_id, input, call, None)
    }

    fn validate_with_ids(
        &self,
        bot_id: &str,
        input: &Value,
        call: Option<&BotToolCall>,
        original_ids: Option<&[String]>,
    ) -> Result<BotPlanValidation, PlanError> {
        let mut normalized = input.clone();
        if let Some(call) = call {
            call.assert_active()?;
            if call.signal.aborted() {
                return Err(PlanError::stale());
            }
        }
        let admission = (self.deps.admit)(bot_id)?;
        let outcome = (|| -> Result<BotPlanValidation, PlanError> {
            self.assert_live(&admission, bot_id, call)?;
            let facts = (self.deps.facts)(bot_id, &admission)?;
            let rules = effective_rules(&(self.deps.rules)(bot_id)?)?;
            let fixed = self.fixed_locations(&admission)?;
            if canonical_json(&facts.authority.to_json()) != canonical_json(&admission.authority.to_json()) {
                return Err(PlanError::stale());
            }
            let binding_revision = bot_plan_binding_revision(&admission.authority, &rules)?;
            let ids = match original_ids {
                Some(ids) => owner_ids(Some(ids)),
                None => match call.and_then(|call| call.run_input_ids.as_ref()) {
                    Some(read) => owner_ids(Some(&read()?)),
                    None => None,
                },
            };
            // Canonicalize only file values; retain every key so the core's strict shape
            // validator still rejects extra or malformed input unchanged.
            if let Some(map) = normalized.as_object_mut()
                && let Some(covers) = map.get_mut("covers").and_then(Value::as_array_mut)
            {
                for item in covers {
                    if let Some(item) = item.as_object_mut()
                        && let Some(files) = item.get("files").and_then(Value::as_str).map(str::to_owned)
                        && let Some(folder) = self.folder_of(files.trim())?
                    {
                        item.insert("files".to_owned(), Value::String(folder.root.to_string_lossy().into_owned()));
                    }
                }
            }
            let scope = AuthorityScope { authority: self, admitted: &admission, fixed, ids };
            let context = BotPlanValidationContext {
                bot_id: bot_id.to_owned(),
                facts,
                policy_revision: admission.authority.bot_policy.revision.clone(),
                binding_revision: binding_revision.clone(),
                rules,
                access: Some(&scope),
            };
            let result = validate_bot_plan_proposal(&normalized, &context);
            if let BotPlanValidation::Ok(proposal) = &result
                && let Some(folder) = &proposal.authorization.folder
            {
                let target = (self.deps.resolve_target)(&folder.root)?;
                if !self.matches_target(folder, &target) {
                    return Err(PlanError::stale());
                }
            }
            self.final_fence(bot_id, &admission, &binding_revision, call)?;
            self.assert_live(&admission, bot_id, call)?;
            Ok(result)
        })();
        admission.release();
        outcome
    }

    /// `revalidate`: the captured proposal must validate to the same fingerprint.
    pub fn revalidate(&self, bot_id: &str, captured_proposal: &BotPlanProposal) -> Result<(), PlanError> {
        let fingerprint = bot_plan_proposal_fingerprint(captured_proposal);
        if captured_proposal.authorization.proposal_fingerprint != fingerprint {
            return Err(PlanError::stale());
        }
        let covers: Vec<Value> = captured_proposal
            .items
            .iter()
            .map(|item| match item {
                BotPlanItem::Connector { app, action, tools, max, .. } => json!({
                    "connector": app,
                    "action": action,
                    "tools": tools.iter().map(|tool| tool.model_name.clone()).collect::<Vec<_>>(),
                    "max": max,
                }),
                BotPlanItem::Site { host, max, .. } => json!({ "site": host, "action": "browse", "max": max }),
                BotPlanItem::Files { path, access, .. } => json!({ "files": path, "action": access.as_str() }),
                BotPlanItem::Shell { .. } => json!({ "shell": "bot_home" }),
                BotPlanItem::Rule { rule_id, max, .. } => json!({ "rule": rule_id, "max": max }),
            })
            .collect();
        let input = json!({
            "title": captured_proposal.title,
            "why": captured_proposal.why,
            "steps": captured_proposal.steps.iter().map(|text| json!({ "text": text })).collect::<Vec<_>>(),
            "covers": covers,
        });
        let original_ids = captured_proposal.authorization.folder.as_ref().map(|folder| folder.request_ids.clone());
        let result = self.validate_with_ids(bot_id, &input, None, original_ids.as_deref())?;
        let BotPlanValidation::Ok(proposal) = result else {
            return Err(PlanError::stale());
        };
        if proposal.authorization.proposal_fingerprint != fingerprint {
            return Err(PlanError::stale());
        }
        Ok(())
    }

    /// `access.scopeOf`.
    pub fn scope_of(&self, bot_id: &str, requested: &str, required: PlanFileAccess) -> Result<PlanScope, PlanError> {
        let admission = (self.deps.admit)(bot_id)?;
        let outcome = (|| -> Result<PlanScope, PlanError> {
            self.assert_live(&admission, bot_id, None)?;
            let rules = (self.deps.rules)(bot_id)?;
            let binding = bot_plan_binding_revision(&admission.authority, &rules)?;
            let fixed = self.fixed_locations(&admission)?;
            let result = self.scope(&admission, &fixed, requested, required, None)?;
            self.final_fence(bot_id, &admission, &binding, None)?;
            self.assert_live(&admission, bot_id, None)?;
            Ok(result)
        })();
        admission.release();
        outcome
    }

    /// `access.allowOnce`.
    pub fn allow_once(&self, bot_id: &str, grant: PlanAccessGrant) -> Result<(), PlanError> {
        let bot = bot_id.to_owned();
        let value = serde_json::to_value(&grant.authorization).unwrap_or(Value::Null);
        let Some(authorization) = bot_access_authorization_of(&value) else {
            return Err(PlanError::stale());
        };
        let ids = owner_ids(Some(&grant.request_ids));
        let valid_plan_id = !grant.plan_id.is_empty()
            && grant.plan_id.len() <= 64
            && grant.plan_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if authorization.target != BotAccessTarget::Folder
            || ids.is_none()
            || !same_ids(&authorization.request_ids, ids.as_deref().unwrap_or(&[]))
            || grant.path != authorization.root
            || !valid_plan_id
            || self.now() >= grant.expires_at
        {
            return Err(PlanError::stale());
        }
        let admission = (self.deps.admit)(&bot)?;
        let outcome = (|| -> Result<(), PlanError> {
            self.assert_live(&admission, &bot, None)?;
            if admission.authority.access_mode != AccessMode::Custom
                || admission.authority.files.mode != FilesMode::Scoped
                || admission.authority.bot_policy.revision != authorization.policy_revision
            {
                return Err(PlanError::stale());
            }
            let fixed = self.fixed_locations(&admission)?;
            let first_target = (self.deps.resolve_target)(&authorization.root)?;
            if covered_by_bot_locations(Path::new(&authorization.root), &fixed, grant.access)
                || !self.matches_target(&authorization, &first_target)
            {
                return Err(PlanError::stale());
            }
            let Some(folder) = self.folder_of(&authorization.root)? else {
                return Err(PlanError::stale());
            };
            let identity_matches = authorization
                .identity
                .as_ref()
                .is_some_and(|identity| identity.device == folder.device && identity.inode == folder.inode);
            if folder.root.to_string_lossy() != authorization.root || !identity_matches {
                return Err(PlanError::stale());
            }
            admission.revalidate_before_effect()?;
            // B's root inventory can change independently of this Bot's binding while the
            // awaited authority fence runs. Read its final target after that await.
            let final_target = (self.deps.resolve_target)(&authorization.root)?;
            if !self.matches_target(&authorization, &final_target) {
                return Err(PlanError::stale());
            }
            self.assert_live(&admission, &bot, None)?;
            let granted_at = self.now();
            let expires_at = grant.expires_at.min(granted_at + BOT_PLAN_MAX_MS);
            if granted_at < 0
                || granted_at >= expires_at
                || admission.authority.bot_policy.revision != authorization.policy_revision
            {
                return Err(PlanError::stale());
            }
            let label = Path::new(&authorization.root)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            (self.deps.run_access).grant(
                &bot,
                RunAccessGrant {
                    request_ids: authorization.request_ids.clone(),
                    target: BotAccessTarget::Folder,
                    key: authorization.root.clone(),
                    root: authorization.root.clone(),
                    label,
                    identity: authorization.identity.clone(),
                    policy_revision: authorization.policy_revision.clone(),
                    access: grant.access,
                    owner: RunAccessOwner { kind: RunAccessOwnerKind::Plan, id: grant.plan_id.clone() },
                    granted_at,
                    expires_at,
                },
            )
        })();
        admission.release();
        outcome
    }

    /// `access.revokePlan` / `revokeAccess`.
    pub fn revoke_plan(&self, bot_id: &str, plan_id: &str) {
        (self.deps.run_access)
            .revoke_owner(bot_id, RunAccessOwner { kind: RunAccessOwnerKind::Plan, id: plan_id.to_owned() });
    }

    /// `revokeAccess`.
    pub fn revoke_access(&self, bot_id: &str, plan_id: &str) {
        self.revoke_plan(bot_id, plan_id);
    }

    /// The access port for callers that hold an `Arc<BotPlanAuthority>`.
    pub fn access_port(self: &Arc<Self>) -> Arc<dyn BotPlanAccessPort> {
        let concrete: Arc<BotPlanAuthority> = Arc::clone(self);
        let port: Arc<dyn BotPlanAccessPort> = concrete;
        port
    }

    /// The deps, for hosts that need to clone ports.
    pub fn deps(&self) -> &BotPlanAuthorityDeps {
        &self.deps
    }
}

struct AuthorityScope<'a> {
    authority: &'a BotPlanAuthority,
    admitted: &'a BotAdmission,
    fixed: Vec<BotFileToolLocation>,
    ids: Option<Vec<String>>,
}

impl BotPlanAccessPort for AuthorityScope<'_> {
    fn scope_of(&self, bot_id: &str, path: &str, required: PlanFileAccess) -> PlanScope {
        if bot_id != self.admitted.authority.bot_id {
            return PlanScope::Invalid;
        }
        self.authority
            .scope(self.admitted, &self.fixed, path, required, self.ids.as_deref())
            .unwrap_or(PlanScope::Invalid)
    }

    fn allow_once(&self, _bot_id: &str, _grant: PlanAccessGrant) -> Result<(), PlanError> {
        Err(PlanError::new("The plan authority cannot install grants during validation."))
    }

    fn revoke_plan(&self, _bot_id: &str, _plan_id: &str) {}
}

impl BotPlanAccessPort for BotPlanAuthority {
    fn scope_of(&self, bot_id: &str, path: &str, required: PlanFileAccess) -> PlanScope {
        BotPlanAuthority::scope_of(self, bot_id, path, required).unwrap_or(PlanScope::Invalid)
    }

    fn allow_once(&self, bot_id: &str, grant: PlanAccessGrant) -> Result<(), PlanError> {
        BotPlanAuthority::allow_once(self, bot_id, grant)
    }

    fn revoke_plan(&self, bot_id: &str, plan_id: &str) {
        BotPlanAuthority::revoke_plan(self, bot_id, plan_id);
    }
}

/// `createBotPlanAuthority`.
pub fn create_bot_plan_authority(deps: BotPlanAuthorityDeps) -> BotPlanAuthority {
    BotPlanAuthority::new(deps)
}
