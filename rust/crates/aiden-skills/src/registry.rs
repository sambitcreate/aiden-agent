//! `main/services/skill-registry.ts`: one cached snapshot per workspace, authoritative resolution,
//! the workspace Skills settings rows, and the system-prompt listing.
//!
//! A skill switched off for a workspace stays in the registry so the person can still run it by
//! typing `$skill`, but the model no longer sees or calls it. Snapshot reuse is keyed by workspace
//! root, permission and off-list; the revision and every invocation id derive from the snapshot's
//! content fingerprint, so an unchanged rescan keeps its leases.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use aiden_chat_orchestration::prompt::{
    SkillMetadata, SkillRegistrySnapshot as PromptSkillSnapshot, format_available_skills as format_prompt_skills,
};
use aiden_shared::js;
use aiden_shared::skill_provenance::{SkillInvocationError, SkillInvocationErrorCode};
use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use indexmap::IndexMap;
use sha2::{Digest, Sha256};

use crate::core::{
    CATALOG_ENTRIES, ConfiguredSkill, DiscoveredSkill, ResolvedSkillCandidate, SKILL_TOOL_NAME, SkillCatalogEntry,
    SkillCatalogProjectionContext, SkillRegistryCandidate, SkillSource, WorkspacePermission, canonical_skill_identity,
    configured_skill_candidate, discovered_skill_candidate, mint_skill_invocation_id, project_skill_catalog_entry,
    resolve_skill_candidates, skill_tool_key,
};

/// `DEFAULT_CACHE_TTL_MS`.
pub const DEFAULT_CACHE_TTL_MS: f64 = 5_000.0;
/// `DEFAULT_CACHE_LIMIT`.
pub const DEFAULT_CACHE_LIMIT: usize = 50;

/// The workspace fields the registry reads (`Pick<Workspace, "id" | "folderPath" | "permission" | "disabledSkills">`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryWorkspace {
    /// Workspace id.
    pub id: String,
    /// Folder root, when the workspace has one.
    pub folder_path: Option<String>,
    /// Permission.
    pub permission: WorkspacePermission,
    /// Canonical identities of skills switched off for this workspace.
    pub disabled_skills: Vec<String>,
}

impl RegistryWorkspace {
    /// A workspace with the common defaults.
    pub fn new(id: impl Into<String>, permission: WorkspacePermission) -> Self {
        Self { id: id.into(), folder_path: None, permission, disabled_skills: Vec::new() }
    }
}

/// `RegisteredSkill`: a resolved skill with its lease identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredSkill {
    /// The resolved candidate.
    pub candidate: SkillRegistryCandidate,
    /// Whether it won its collisions.
    pub available: bool,
    /// Why it cannot run.
    pub unavailable_reason: Option<String>,
    /// Switched off for this workspace.
    pub workspace_off: bool,
    /// Opaque invocation id.
    pub invocation_id: String,
    /// Internal model-facing tool key.
    pub tool_key: String,
}

impl RegisteredSkill {
    /// The display name.
    pub fn name(&self) -> &str {
        &self.candidate.name
    }

    /// The description.
    pub fn description(&self) -> &str {
        &self.candidate.description
    }

    /// The instructions.
    pub fn instructions(&self) -> &str {
        &self.candidate.instructions
    }

    /// The source.
    pub fn source(&self) -> SkillSource {
        self.candidate.source
    }

    /// The discovered path.
    pub fn path(&self) -> Option<&str> {
        self.candidate.path.as_deref()
    }

    /// `modelInvocable !== false`.
    pub fn model_invocable(&self) -> bool {
        self.candidate.model_invocable.unwrap_or(true)
    }

    /// `userInvocable !== false`.
    pub fn user_invocable(&self) -> bool {
        self.candidate.user_invocable.unwrap_or(true)
    }
}

impl From<ResolvedSkillCandidate> for RegisteredSkill {
    fn from(resolved: ResolvedSkillCandidate) -> Self {
        Self {
            candidate: resolved.candidate,
            available: resolved.available,
            unavailable_reason: resolved.unavailable_reason,
            workspace_off: resolved.workspace_off,
            invocation_id: String::new(),
            tool_key: String::new(),
        }
    }
}

/// One workspace's registry snapshot (`SkillRegistrySnapshot`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillRegistrySnapshot {
    /// Workspace id.
    pub workspace_id: String,
    /// Workspace root.
    pub workspace_root: Option<String>,
    /// Permission.
    pub workspace_permission: WorkspacePermission,
    /// `rf_<fingerprint>`.
    pub revision: String,
    /// Main-only content identity.
    pub fingerprint: String,
    /// The renderer catalog.
    pub catalog: Vec<SkillCatalogEntry>,
    /// Every resolved skill, including user-only and switched-off ones.
    pub skills: Vec<RegisteredSkill>,
    /// The skills that won their collisions.
    pub available: Vec<RegisteredSkill>,
}

/// `SkillRegistryDependencies`: the real host supplies config, workspaces, settings and discovery.
#[async_trait]
pub trait SkillRegistryDependencies: Send + Sync {
    /// Bundled, owned skills.
    async fn list_builtin(&self) -> Vec<SkillRegistryCandidate> {
        Vec::new()
    }

    /// The workspace for an id, or `None`.
    async fn get_workspace(&self, id: &str) -> Option<RegistryWorkspace>;

    /// The global Skills switch.
    async fn is_enabled(&self) -> bool {
        true
    }

    /// The configured skills from `~/.aiden/config.json`.
    async fn list_configured(&self) -> Vec<ConfiguredSkill>;

    /// Discover skill files; `None` means "global roots only" (No Access).
    async fn discover(&self, workspace_root: Option<&str>) -> Vec<DiscoveredSkill>;

    /// Discovery that reuses cached global roots while scanning `workspace_root` fresh.
    async fn discover_with_cached_globals(&self, workspace_root: Option<&str>) -> Vec<DiscoveredSkill> {
        self.discover(workspace_root).await
    }

    /// A monotone millisecond clock.
    fn now(&self) -> f64;

    /// At least 32 bytes of app-local invocation key material.
    fn invocation_key(&self) -> &[u8];

    /// Cache TTL.
    fn cache_ttl_ms(&self) -> f64 {
        DEFAULT_CACHE_TTL_MS
    }

    /// Cache entry limit.
    fn cache_limit(&self) -> usize {
        DEFAULT_CACHE_LIMIT
    }

    /// Called after any invalidation (prompt caches, renderer notice).
    fn on_invalidate(&self) {}
}

/// `SkillRegistryOptions`: `getWorkspace`, `listConfigured` and `discover` are required.
pub struct SkillRegistryOptions {
    /// Dependencies.
    pub dependencies: Arc<dyn SkillRegistryDependencies>,
}

struct CacheEntry {
    expires_at: f64,
    workspace_root: Option<String>,
    workspace_permission: WorkspacePermission,
    disabled_skills_key: String,
    snapshot: Arc<SkillRegistrySnapshot>,
}

impl CacheEntry {
    /// It was read of `workspace` as it is now.
    fn is_of(&self, workspace: &RegistryWorkspace, disabled_key: &str) -> bool {
        self.workspace_root == workspace.folder_path
            && self.workspace_permission == workspace.permission
            && self.disabled_skills_key == disabled_key
    }
}

/// `SkillRegistry`.
pub struct SkillRegistry {
    dependencies: Arc<dyn SkillRegistryDependencies>,
    cache: Mutex<IndexMap<String, CacheEntry>>,
}

impl SkillRegistry {
    /// A registry over `dependencies`.
    pub fn new(dependencies: Arc<dyn SkillRegistryDependencies>) -> Result<Self, String> {
        if dependencies.invocation_key().len() < 32 {
            return Err("Skill registry invocation key must contain at least 32 bytes.".to_owned());
        }
        if dependencies.cache_ttl_ms() <= 0.0 || dependencies.cache_limit() == 0 {
            return Err("Skill registry cache bounds must be positive.".to_owned());
        }
        Ok(Self { dependencies, cache: Mutex::new(IndexMap::new()) })
    }

    /// The dependencies (hosts wire config/discovery through them).
    pub fn dependencies(&self) -> &Arc<dyn SkillRegistryDependencies> {
        &self.dependencies
    }

    /// `snapshot(workspaceId)`.
    pub async fn snapshot(&self, workspace_id: &str) -> Result<Arc<SkillRegistrySnapshot>, SkillInvocationError> {
        if workspace_id.is_empty() || js_utf16_len(workspace_id) > 256 {
            return Err(invalid_workspace());
        }
        let Some(workspace) = self.dependencies.get_workspace(workspace_id).await else {
            return Err(unavailable_workspace());
        };
        if workspace.id != workspace_id {
            return Err(unavailable_workspace());
        }
        self.snapshot_resolved(workspace).await
    }

    /// `snapshotResolved(workspace)`.
    pub async fn snapshot_resolved(
        &self,
        workspace: RegistryWorkspace,
    ) -> Result<Arc<SkillRegistrySnapshot>, SkillInvocationError> {
        if workspace.id.is_empty() || js_utf16_len(&workspace.id) > 256 {
            return Err(invalid_workspace());
        }
        // The global gate precedes cache reuse and all discovery/file reads.
        if !self.dependencies.is_enabled().await {
            self.invalidate(Some(&workspace.id));
            return Ok(Arc::new(self.project(&workspace, &[])));
        }
        let now = self.dependencies.now();
        let disabled_key = disabled_skills_key(&workspace);
        {
            let mut cache = lock(&self.cache);
            if let Some(cached) = cache.get(&workspace.id)
                && cached.expires_at > now
                && cached.is_of(&workspace, &disabled_key)
            {
                return Ok(Arc::clone(&cached.snapshot));
            }
            if !cache.contains_key(&workspace.id) && cache.len() >= self.dependencies.cache_limit() {
                // `Map.keys().next()`: the oldest inserted workspace.
                if let Some(oldest) = cache.keys().next().cloned() {
                    cache.shift_remove(&oldest);
                }
            }
        }

        let snapshot = self.load(&workspace, false).await;
        match snapshot {
            Ok(snapshot) => {
                let snapshot = Arc::new(snapshot);
                lock(&self.cache).insert(
                    workspace.id.clone(),
                    CacheEntry {
                        expires_at: now + self.dependencies.cache_ttl_ms(),
                        workspace_root: workspace.folder_path.clone(),
                        workspace_permission: workspace.permission,
                        disabled_skills_key: disabled_key,
                        snapshot: Arc::clone(&snapshot),
                    },
                );
                Ok(snapshot)
            }
            Err(error) => {
                lock(&self.cache).shift_remove(&workspace.id);
                Err(error)
            }
        }
    }

    /// The last snapshot of this workspace as it is now, and whether it still counts as fresh. Reads
    /// no skill folder. `None` when there is none, or the workspace has changed since.
    pub async fn last_snapshot(&self, workspace: &RegistryWorkspace) -> Option<(Arc<SkillRegistrySnapshot>, bool)> {
        if !self.dependencies.is_enabled().await {
            return Some((Arc::new(self.project(workspace, &[])), true));
        }
        let now = self.dependencies.now();
        let cache = lock(&self.cache);
        let cached =
            cache.get(&workspace.id).filter(|cached| cached.is_of(workspace, &disabled_skills_key(workspace)))?;
        Some((Arc::clone(&cached.snapshot), cached.expires_at > now))
    }

    /// `catalog(workspaceId)`.
    pub async fn catalog(&self, workspace_id: &str) -> Result<Vec<SkillCatalogEntry>, SkillInvocationError> {
        Ok(self.snapshot(workspace_id).await?.catalog.clone())
    }

    /// `resolve(workspaceId, invocationId)`.
    pub async fn resolve(
        &self,
        workspace_id: &str,
        invocation_id: &str,
    ) -> Result<RegisteredSkill, SkillInvocationError> {
        let snapshot = self.snapshot(workspace_id).await?;
        resolve_from_snapshot(&snapshot, invocation_id)
    }

    /// `resolveFresh(workspaceId, invocationId)`: bypasses registry and discovery caches at the
    /// authoritative send boundary.
    pub async fn resolve_fresh(
        &self,
        workspace_id: &str,
        invocation_id: &str,
    ) -> Result<RegisteredSkill, SkillInvocationError> {
        if workspace_id.is_empty() || js_utf16_len(workspace_id) > 256 {
            return Err(invalid_workspace());
        }
        let Some(workspace) = self.dependencies.get_workspace(workspace_id).await else {
            return Err(unavailable_workspace());
        };
        if workspace.id != workspace_id {
            return Err(unavailable_workspace());
        }
        let snapshot = self.load(&workspace, true).await?;
        resolve_from_snapshot(&snapshot, invocation_id)
    }

    /// `invalidate(workspaceId)`: `None` expires every workspace.
    pub fn invalidate(&self, workspace_id: Option<&str>) {
        {
            let mut cache = lock(&self.cache);
            match workspace_id {
                Some(id) => {
                    if let Some(entry) = cache.get_mut(id) {
                        entry.expires_at = f64::NEG_INFINITY;
                    }
                }
                None => {
                    for entry in cache.values_mut() {
                        entry.expires_at = f64::NEG_INFINITY;
                    }
                }
            }
        }
        self.dependencies.on_invalidate();
    }

    async fn load(
        &self,
        workspace: &RegistryWorkspace,
        fresh: bool,
    ) -> Result<SkillRegistrySnapshot, SkillInvocationError> {
        if !self.dependencies.is_enabled().await {
            return Ok(self.project(workspace, &[]));
        }
        let discover_with_cached = !fresh;
        let workspace_root =
            (workspace.permission != WorkspacePermission::None).then_some(workspace.folder_path.as_deref()).flatten();
        let discovered = if discover_with_cached {
            self.dependencies.discover_with_cached_globals(workspace_root).await
        } else {
            self.dependencies.discover(workspace_root).await
        };
        let configured = self.dependencies.list_configured().await;
        let builtin = self.dependencies.list_builtin().await;
        // A disable may race an in-flight disk scan. Never publish that snapshot.
        if !self.dependencies.is_enabled().await {
            return Ok(self.project(workspace, &[]));
        }
        let mut candidates = builtin;
        candidates.extend(configured.iter().map(configured_skill_candidate));
        candidates.extend(discovered.iter().map(|skill| discovered_skill_candidate(skill, Some(workspace.permission))));
        let resolved = apply_workspace_skill_choices(workspace, &resolve_skill_candidates(&candidates));
        Ok(self.project(workspace, &resolved))
    }

    fn project(&self, workspace: &RegistryWorkspace, resolved: &[ResolvedSkillCandidate]) -> SkillRegistrySnapshot {
        let fingerprint = skill_registry_fingerprint(workspace, resolved);
        let revision = format!("rf_{fingerprint}");
        let context = SkillCatalogProjectionContext {
            workspace_id: workspace.id.clone(),
            registry_revision: revision.clone(),
            invocation_key: self.dependencies.invocation_key().to_vec(),
        };
        let mut skills: Vec<RegisteredSkill> = Vec::new();
        let mut projected: Vec<(SkillCatalogEntry, bool)> = Vec::new();
        let mut invocation_ids: HashSet<String> = HashSet::new();
        for candidate in resolved {
            let Ok(entry) = project_skill_catalog_entry(candidate, &context) else {
                continue;
            };
            let Ok(invocation_id) = mint_skill_invocation_id(&context, &candidate.candidate) else {
                continue;
            };
            if !invocation_ids.insert(invocation_id.clone()) {
                continue;
            }
            let tool_key = skill_tool_key(&candidate.candidate);
            skills.push(RegisteredSkill {
                candidate: candidate.candidate.clone(),
                available: candidate.available,
                unavailable_reason: candidate.unavailable_reason.clone(),
                workspace_off: candidate.workspace_off,
                invocation_id,
                tool_key,
            });
            if candidate.candidate.user_invocable != Some(false) {
                projected.push((entry, candidate.available));
            }
        }
        let available: Vec<RegisteredSkill> = skills.iter().filter(|skill| skill.available).cloned().collect();
        projected.sort_by_key(|(_, available)| !*available);
        let catalog = projected.into_iter().take(CATALOG_ENTRIES).map(|(entry, _)| entry).collect();
        SkillRegistrySnapshot {
            workspace_id: workspace.id.clone(),
            workspace_root: workspace.folder_path.clone(),
            workspace_permission: workspace.permission,
            revision,
            fingerprint,
            catalog,
            skills,
            available,
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[async_trait]
impl crate::invocation::ResolveFreshSkill for SkillRegistry {
    async fn resolve_fresh(
        &self,
        workspace_id: &str,
        invocation_id: &str,
    ) -> Result<RegisteredSkill, SkillInvocationError> {
        SkillRegistry::resolve_fresh(self, workspace_id, invocation_id).await
    }
}

fn js_utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

fn invalid_workspace() -> SkillInvocationError {
    SkillInvocationError::new(SkillInvocationErrorCode::WorkspaceChanged, "Invalid skill workspace.")
}

fn unavailable_workspace() -> SkillInvocationError {
    SkillInvocationError::new(SkillInvocationErrorCode::WorkspaceChanged, "Skill workspace is unavailable.")
}

fn resolve_from_snapshot(
    snapshot: &SkillRegistrySnapshot,
    invocation_id: &str,
) -> Result<RegisteredSkill, SkillInvocationError> {
    let Some(skill) = snapshot.skills.iter().find(|skill| skill.invocation_id == invocation_id) else {
        return Err(SkillInvocationError::new(
            SkillInvocationErrorCode::InvalidReference,
            "Skill selection expired or changed.",
        ));
    };
    if skill.candidate.user_invocable == Some(false) {
        return Err(SkillInvocationError::new(
            SkillInvocationErrorCode::SkillUnavailable,
            "This skill does not allow user invocation.",
        ));
    }
    if !skill.available {
        return Err(SkillInvocationError::new(
            SkillInvocationErrorCode::SkillUnavailable,
            skill.unavailable_reason.clone().unwrap_or_else(|| "This skill is unavailable.".to_owned()),
        ));
    }
    Ok(skill.clone())
}

fn disabled_skills_key(workspace: &RegistryWorkspace) -> String {
    // Only equality matters for cache reuse; length-prefix each identity so no two lists alias.
    let mut out = String::new();
    for skill in &workspace.disabled_skills {
        out.push_str(&skill.len().to_string());
        out.push(':');
        out.push_str(skill);
        out.push(',');
    }
    out
}

/// `workspaceSkillOff`: whether the canonical name is on this workspace's off-list.
pub fn workspace_skill_off(workspace: &RegistryWorkspace, skill_name: &str) -> bool {
    if workspace.disabled_skills.is_empty() {
        return false;
    }
    let Ok(identity) = canonical_skill_identity(skill_name) else {
        return false;
    };
    workspace.disabled_skills.contains(&identity)
}

fn apply_workspace_skill_choices(
    workspace: &RegistryWorkspace,
    candidates: &[ResolvedSkillCandidate],
) -> Vec<ResolvedSkillCandidate> {
    if workspace.disabled_skills.is_empty() {
        return candidates.to_vec();
    }
    candidates
        .iter()
        .map(|candidate| {
            if candidate.candidate.model_invocable != Some(false)
                && workspace_skill_off(workspace, &candidate.candidate.name)
            {
                let mut next = candidate.clone();
                next.candidate.model_invocable = Some(false);
                next.workspace_off = true;
                next
            } else {
                candidate.clone()
            }
        })
        .collect()
}

fn skill_registry_fingerprint(workspace: &RegistryWorkspace, candidates: &[ResolvedSkillCandidate]) -> String {
    let mut hash = Sha256::new();
    let mut field = |value: Option<&str>| {
        let bytes = value.unwrap_or("<undefined>").as_bytes();
        hash.update(bytes.len().to_string().as_bytes());
        hash.update(b":");
        hash.update(bytes);
    };
    field(Some(&workspace.id));
    field(workspace.folder_path.as_deref());
    field(Some(workspace.permission.as_str()));
    for candidate in candidates {
        field(Some(&candidate.candidate.stable_id));
        field(Some(&candidate.candidate.name));
        field(Some(&candidate.candidate.description));
        field(Some(&candidate.candidate.instructions));
        field(Some(bool_text(candidate.candidate.model_invocable.unwrap_or(true))));
        field(Some(bool_text(candidate.candidate.user_invocable.unwrap_or(true))));
        field(Some(candidate.candidate.source.as_str()));
        field(Some(bool_text(candidate.candidate.enabled)));
        field(candidate.candidate.path.as_deref());
        field(candidate.candidate.blocked_reason.as_deref());
        field(Some(bool_text(candidate.available)));
        field(candidate.unavailable_reason.as_deref());
        field(Some(bool_text(candidate.workspace_off)));
    }
    URL_SAFE_NO_PAD.encode(hash.finalize())
}

fn bool_text(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

/// One row of a workspace's Skills settings (`WorkspaceSkillChoice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSkillChoice {
    /// Canonical identity stored in an off-list.
    pub key: String,
    /// Display name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Source.
    pub source: SkillSource,
    /// Whether it can run.
    pub available: bool,
    /// Why not.
    pub unavailable_reason: Option<String>,
    /// Switched off for this workspace.
    pub off_here: bool,
    /// The skill itself only runs when asked for by name, so the switch has no effect.
    pub user_only: bool,
}

/// `workspaceSkillChoices`.
pub fn workspace_skill_choices(snapshot: &SkillRegistrySnapshot) -> Vec<WorkspaceSkillChoice> {
    let mut winners: HashMap<String, &RegisteredSkill> = HashMap::new();
    for skill in &snapshot.skills {
        let Ok(key) = canonical_skill_identity(&skill.candidate.name) else {
            continue;
        };
        match winners.get(&key) {
            Some(current) if current.available || !skill.available => {}
            _ => {
                winners.insert(key, skill);
            }
        }
    }
    let mut rows: Vec<WorkspaceSkillChoice> = winners
        .into_iter()
        .map(|(key, skill)| WorkspaceSkillChoice {
            key,
            name: skill.candidate.name.clone(),
            description: skill.candidate.description.clone(),
            source: skill.candidate.source,
            available: skill.available,
            unavailable_reason: if skill.available {
                None
            } else {
                Some(skill.unavailable_reason.clone().unwrap_or_else(|| "Unavailable.".to_owned()))
            },
            off_here: skill.workspace_off,
            user_only: skill.candidate.model_invocable == Some(false) && !skill.workspace_off,
        })
        .collect();
    rows.sort_by(|left, right| js::locale_compare(&left.name, &right.name));
    rows
}

/// `withoutSkills`: drops built-in skills a surface cannot use from prompt, tools and catalog alike.
pub fn without_skills(
    snapshot: &Arc<SkillRegistrySnapshot>,
    stable_ids: &HashSet<String>,
) -> Arc<SkillRegistrySnapshot> {
    if !snapshot.skills.iter().any(|skill| stable_ids.contains(&skill.candidate.stable_id)) {
        return Arc::clone(snapshot);
    }
    let skills: Vec<RegisteredSkill> =
        snapshot.skills.iter().filter(|skill| !stable_ids.contains(&skill.candidate.stable_id)).cloned().collect();
    let invocation_ids: HashSet<String> = skills.iter().map(|skill| skill.invocation_id.clone()).collect();
    Arc::new(SkillRegistrySnapshot {
        catalog: snapshot
            .catalog
            .iter()
            .filter(|entry| invocation_ids.contains(&entry.invocation_id))
            .cloned()
            .collect(),
        skills,
        available: snapshot
            .available
            .iter()
            .filter(|skill| invocation_ids.contains(&skill.invocation_id))
            .cloned()
            .collect(),
        ..snapshot.as_ref().clone()
    })
}

/// `modelInvocableSkills`: the skills the prompt listing and the `skill` tool share.
pub fn model_invocable_skills(snapshot: &SkillRegistrySnapshot, allow_workspace_skills: bool) -> Vec<RegisteredSkill> {
    snapshot
        .available
        .iter()
        .filter(|skill| {
            skill.model_invocable() && (allow_workspace_skills || skill.candidate.source != SkillSource::Workspace)
        })
        .cloned()
        .collect()
}

/// `findSkillByName`: a listed name in any case or Unicode form, else the internal tool key.
pub fn find_skill_by_name<T: Clone>(
    skills: &[T],
    requested: &str,
    name: impl Fn(&T) -> &str,
    tool_key: impl Fn(&T) -> &str,
) -> Option<T> {
    let value = js::trim(requested);
    let canonical = canonical_skill_identity(value).ok();
    let by_name = canonical.as_ref().and_then(|canonical| {
        skills.iter().find(|skill| canonical_skill_identity(name(skill)).ok().as_ref() == Some(canonical))
    });
    by_name.cloned().or_else(|| skills.iter().find(|skill| tool_key(skill) == value).cloned())
}

/// `skillToolKeyForName`.
pub fn skill_tool_key_for_name(snapshot: &SkillRegistrySnapshot, requested: &str) -> Option<String> {
    let skills = model_invocable_skills(snapshot, true);
    find_skill_by_name(&skills, requested, RegisteredSkill::name, |skill| skill.tool_key.as_str())
        .map(|skill| skill.tool_key)
}

/// `formatAvailableSkills`: the system-prompt listing of the model-invocable skills.
pub fn format_available_skills(
    snapshot: &SkillRegistrySnapshot,
    allowed_tool_names: Option<&HashSet<String>>,
    allow_workspace_skills: bool,
) -> Option<String> {
    if allowed_tool_names.is_some_and(|set| !set.contains(SKILL_TOOL_NAME)) {
        return None;
    }
    let available = model_invocable_skills(snapshot, allow_workspace_skills);
    if available.is_empty() {
        return None;
    }
    let prompt_snapshot = PromptSkillSnapshot {
        skills: available
            .iter()
            .map(|skill| SkillMetadata {
                name: skill.candidate.name.clone(),
                description: (!skill.candidate.description.is_empty()).then(|| skill.candidate.description.clone()),
                source: skill.candidate.source.as_str().to_owned(),
                disable_model_invocation: false,
            })
            .collect(),
    };
    format_prompt_skills(&prompt_snapshot, None, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_list_uses_the_canonical_identity() {
        let workspace = RegistryWorkspace {
            disabled_skills: vec!["review".to_owned()],
            ..RegistryWorkspace::new("w", WorkspacePermission::Ask)
        };
        assert!(workspace_skill_off(&workspace, "ＲＥＶＩＥＷ"));
        assert!(!workspace_skill_off(&workspace, "Deploy"));
    }
}
