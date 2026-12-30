//! Aiden-native custom Markdown subagent discovery and TOCTOU verification
//! (`main/services/subagents/agent-discovery.ts`).
//!
//! Discovers only `builtin (4 roles) < user (~/.aiden/agents/*.md) < project
//! (<workspaceRoot>/.aiden/agents/*.md)`, with depth <= 2, <= 64 files per root, <= 32 KiB per
//! file, `.md` only, pinned `realpath` containment and `O_NOFOLLOW` reads. Re-reads and re-hashes
//! from disk on both approval and launch.

use std::fs;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::agent_trust_store::{
    CustomAgentSource, DigestTrustVerdict, SubagentAgentTrustStore, SubagentAgentVerdictInput,
};
use crate::custom_agents::{
    MAX_CUSTOM_AGENT_DISCOVERY_DEPTH, MAX_CUSTOM_AGENT_FILE_BYTES, MAX_CUSTOM_AGENT_FILES_PER_ROOT,
    ParsedCustomSubagentDefinition, is_valid_custom_agent_name, parse_custom_subagent_definition,
};
use crate::wire::SubagentRole;

/// `DiscoveredSubagentStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoveredSubagentStatus {
    Approved,
    WaitingForApproval,
    Changed,
    Invalid,
}

impl DiscoveredSubagentStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::WaitingForApproval => "waiting-for-approval",
            Self::Changed => "changed",
            Self::Invalid => "invalid",
        }
    }
}

impl From<DigestTrustVerdict> for DiscoveredSubagentStatus {
    fn from(v: DigestTrustVerdict) -> Self {
        match v {
            DigestTrustVerdict::Approved => Self::Approved,
            DigestTrustVerdict::WaitingForApproval => Self::WaitingForApproval,
            DigestTrustVerdict::Changed => Self::Changed,
        }
    }
}

/// `BuiltinSubagentEntry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinSubagentEntry {
    pub name: SubagentRole,
    pub base_role: SubagentRole,
    pub description: &'static str,
}

/// `CustomSubagentEntry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomSubagentEntry {
    pub source: CustomAgentSource,
    pub canonical_root: String,
    pub workspace_id: Option<String>,
    pub workspace_name: Option<String>,
    pub relative_path: String,
    pub status: DiscoveredSubagentStatus,
    pub shadows_builtin: bool,
    pub definition: Option<ParsedCustomSubagentDefinition>,
    pub error: Option<String>,
}

/// `BUILTIN_SUBAGENT_DESCRIPTIONS`.
pub fn builtin_subagent_description(role: SubagentRole) -> &'static str {
    match role {
        SubagentRole::Scout => "Read-only workspace investigator for gathering concrete code evidence.",
        SubagentRole::Planner => "Read-only architect for grounded, ordered implementation plans.",
        SubagentRole::Reviewer => "Read-only adversarial reviewer for correctness, security, and regression checks.",
        SubagentRole::Implementer => {
            "Coding helper that edits files and runs checks within approved workspace permissions."
        }
    }
}

/// `builtinSubagentEntries`.
pub fn builtin_subagent_entries() -> Vec<BuiltinSubagentEntry> {
    [SubagentRole::Scout, SubagentRole::Planner, SubagentRole::Reviewer, SubagentRole::Implementer]
        .into_iter()
        .map(|role| BuiltinSubagentEntry {
            name: role,
            base_role: role,
            description: builtin_subagent_description(role),
        })
        .collect()
}

fn is_path_inside_dir(root: &Path, candidate: &Path) -> bool {
    candidate != root && candidate.starts_with(root)
}

/// `normalizeRelativeAgentPath`.
pub fn normalize_relative_agent_path(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    let posix = raw.replace('\\', "/");
    let b = posix.as_bytes();
    if posix.starts_with('/') || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') {
        return None;
    }
    let segments: Vec<&str> = posix.split('/').collect();
    if segments.is_empty() || segments.len() > MAX_CUSTOM_AGENT_DISCOVERY_DEPTH + 1 {
        return None;
    }
    if segments.iter().any(|s| s.is_empty() || *s == "." || *s == "..") {
        return None;
    }
    if !segments.last()?.to_lowercase().ends_with(".md") {
        return None;
    }
    Some(segments.join("/"))
}

fn read_contained_markdown_file(real_agents_root: &Path, relative_path: &str) -> Result<String, String> {
    let normalized =
        normalize_relative_agent_path(relative_path).ok_or_else(|| "Invalid custom agent relative path.".to_owned())?;
    let segments: Vec<&str> = normalized.split('/').collect();
    let mut target = real_agents_root.to_path_buf();
    for s in &segments {
        target.push(s);
    }
    if !is_path_inside_dir(real_agents_root, &target) {
        return Err("Custom agent path escapes agents directory.".to_owned());
    }
    let mut current = real_agents_root.to_path_buf();
    for seg in &segments[..segments.len() - 1] {
        current.push(seg);
        let ok = fs::symlink_metadata(&current).ok().filter(|m| !m.file_type().is_symlink() && m.is_dir()).is_some();
        if !ok {
            return Err(if fs::symlink_metadata(&current).is_ok() {
                "Symlinked directory inside agents folder is not allowed.".to_owned()
            } else {
                "Agent directory could not be verified.".to_owned()
            });
        }
        match fs::canonicalize(&current) {
            Ok(real) if is_path_inside_dir(real_agents_root, &real) => {}
            Ok(_) => return Err("Agent directory escapes agents root.".to_owned()),
            Err(_) => return Err("Agent directory could not be verified.".to_owned()),
        }
    }
    let parent = target.parent().map(Path::to_path_buf).unwrap_or_default();
    let real_parent = fs::canonicalize(&parent)
        .ok()
        .filter(|p| p == real_agents_root || is_path_inside_dir(real_agents_root, p))
        .ok_or_else(|| "Agent parent directory escapes agents root.".to_owned())?;
    let contained = real_parent.join(target.file_name().unwrap_or_default());
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(&contained)
        .map_err(|e| match e.raw_os_error() {
            Some(code)
                if code == rustix::io::Errno::LOOP.raw_os_error()
                    || code == rustix::io::Errno::MLINK.raw_os_error() =>
            {
                "Symlinked custom agent files are not allowed.".to_owned()
            }
            _ if e.kind() == std::io::ErrorKind::NotFound => "Custom agent file no longer exists.".to_owned(),
            _ => "Custom agent file could not be read.".to_owned(),
        })?;
    let meta = file.metadata().map_err(|_| "Custom agent file could not be read.".to_owned())?;
    if !meta.is_file() {
        return Err("Agent entry must be a regular file.".to_owned());
    }
    let too_big = || format!("Custom agent file exceeds {MAX_CUSTOM_AGENT_FILE_BYTES} bytes.");
    if meta.len() as usize > MAX_CUSTOM_AGENT_FILE_BYTES {
        return Err(too_big());
    }
    let mut buf = Vec::new();
    file.take(MAX_CUSTOM_AGENT_FILE_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "Custom agent file could not be read.".to_owned())?;
    if buf.len() > MAX_CUSTOM_AGENT_FILE_BYTES {
        return Err(too_big());
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

struct ResolvedAgentsDir {
    canonical_scope_root: PathBuf,
    real_agents_dir: PathBuf,
}

fn resolve_agents_directory(parent_base_dir: &Path, require_parent_containment: bool) -> Option<ResolvedAgentsDir> {
    let real_base = fs::canonicalize(parent_base_dir).ok()?;
    if !fs::metadata(&real_base).ok()?.is_dir() {
        return None;
    }
    let aiden_dir = real_base.join(".aiden");
    let agents_dir = aiden_dir.join("agents");
    for dir in [&aiden_dir, &agents_dir] {
        let m = fs::symlink_metadata(dir).ok()?;
        if m.file_type().is_symlink() || !m.is_dir() {
            return None;
        }
    }
    let real_agents_dir = fs::canonicalize(&agents_dir).ok()?;
    if require_parent_containment && !is_path_inside_dir(&real_base, &real_agents_dir) {
        return None;
    }
    Some(ResolvedAgentsDir {
        canonical_scope_root: if require_parent_containment { real_base } else { real_agents_dir.clone() },
        real_agents_dir,
    })
}

fn locale_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| b.cmp(a))
}

fn scan_custom_agents_root(
    source: CustomAgentSource,
    base_dir: &Path,
    trust_store: &SubagentAgentTrustStore,
    workspace_id: Option<&str>,
    workspace_name: Option<&str>,
) -> Vec<CustomSubagentEntry> {
    let Some(resolved) = resolve_agents_directory(base_dir, source == CustomAgentSource::Project) else {
        return Vec::new();
    };
    let mut relative_files: Vec<String> = Vec::new();
    fn walk(root: &Path, dir: &Path, prefix: &str, depth: usize, out: &mut Vec<String>) {
        if out.len() >= MAX_CUSTOM_AGENT_FILES_PER_ROOT {
            return;
        }
        let Ok(read) = fs::read_dir(dir) else { return };
        let mut entries: Vec<fs::DirEntry> = read.flatten().collect();
        entries.sort_by(|l, r| locale_cmp(&l.file_name().to_string_lossy(), &r.file_name().to_string_lossy()));
        for dirent in entries {
            if out.len() >= MAX_CUSTOM_AGENT_FILES_PER_ROOT {
                break;
            }
            let Ok(ft) = dirent.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let name = dirent.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let next_rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            let next_path = dir.join(&name);
            if ft.is_dir() {
                if depth < MAX_CUSTOM_AGENT_DISCOVERY_DEPTH
                    && let Ok(real_child) = fs::canonicalize(&next_path)
                    && is_path_inside_dir(root, &real_child)
                {
                    walk(root, &real_child, &next_rel, depth + 1, out);
                }
                continue;
            }
            if !ft.is_file() || !name.to_lowercase().ends_with(".md") {
                continue;
            }
            out.push(next_rel);
        }
    }
    walk(&resolved.real_agents_dir, &resolved.real_agents_dir, "", 0, &mut relative_files);

    let canonical_root = resolved.canonical_scope_root.to_string_lossy().into_owned();
    let base_entry = |relative_path: String| CustomSubagentEntry {
        source,
        canonical_root: canonical_root.clone(),
        workspace_id: workspace_id.filter(|s| !s.is_empty()).map(str::to_owned),
        workspace_name: workspace_name.filter(|s| !s.is_empty()).map(str::to_owned),
        relative_path,
        status: DiscoveredSubagentStatus::Invalid,
        shadows_builtin: false,
        definition: None,
        error: None,
    };
    let mut entries = Vec::new();
    for relative_path in relative_files {
        let content = match read_contained_markdown_file(&resolved.real_agents_dir, &relative_path) {
            Ok(c) => c,
            Err(e) => {
                entries.push(CustomSubagentEntry { error: Some(e), ..base_entry(relative_path) });
                continue;
            }
        };
        let def = match parse_custom_subagent_definition(&content) {
            Ok(d) => d,
            Err(e) => {
                entries.push(CustomSubagentEntry { error: Some(e), ..base_entry(relative_path) });
                continue;
            }
        };
        let verdict = trust_store.verdict(SubagentAgentVerdictInput {
            source,
            canonical_root: &canonical_root,
            canonical_path: &relative_path,
            digest: &def.digest,
            shadows_builtin: def.shadows_builtin,
        });
        entries.push(CustomSubagentEntry {
            status: verdict.into(),
            shadows_builtin: def.shadows_builtin,
            definition: Some(def),
            ..base_entry(relative_path)
        });
    }
    entries
}

/// One configured workspace for [`discover_subagent_agents`].
#[derive(Debug, Clone, Default)]
pub struct DiscoverWorkspace {
    pub workspace_id: Option<String>,
    pub workspace_name: Option<String>,
    pub workspace_root: PathBuf,
}

/// `DiscoveredCustomSubagentsInventory`.
#[derive(Debug, Clone)]
pub struct DiscoveredCustomSubagentsInventory {
    pub builtins: Vec<BuiltinSubagentEntry>,
    pub user: Vec<CustomSubagentEntry>,
    pub project: Vec<CustomSubagentEntry>,
}

/// `discoverSubagentAgents`.
pub fn discover_subagent_agents(
    home_dir: &Path,
    workspaces: &[DiscoverWorkspace],
    trust_store: &SubagentAgentTrustStore,
) -> DiscoveredCustomSubagentsInventory {
    let user = scan_custom_agents_root(CustomAgentSource::User, home_dir, trust_store, None, None);
    let mut project = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for ws in workspaces {
        let Ok(real_root) = fs::canonicalize(&ws.workspace_root) else { continue };
        if !seen.insert(real_root.clone()) {
            continue;
        }
        project.extend(scan_custom_agents_root(
            CustomAgentSource::Project,
            &real_root,
            trust_store,
            ws.workspace_id.as_deref(),
            ws.workspace_name.as_deref(),
        ));
    }
    DiscoveredCustomSubagentsInventory { builtins: builtin_subagent_entries(), user, project }
}

/// `ApprovedCustomAgentInventoryItem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedCustomAgentInventoryItem {
    pub name: String,
    pub base_role: SubagentRole,
    pub description: String,
    pub source: CustomAgentSource,
}

fn workspaces_for(root: Option<&Path>) -> Vec<DiscoverWorkspace> {
    root.map(|r| vec![DiscoverWorkspace { workspace_root: r.to_path_buf(), ..DiscoverWorkspace::default() }])
        .unwrap_or_default()
}

/// `listApprovedCustomSubagentsForWorkspace`: approved agents for `subagent({ action: "list" })`,
/// honoring `builtin < user < project` precedence without falling back past an unapproved project.
pub fn list_approved_custom_subagents_for_workspace(
    home_dir: &Path,
    workspace_root: Option<&Path>,
    trust_store: &SubagentAgentTrustStore,
) -> Vec<ApprovedCustomAgentInventoryItem> {
    let inventory = discover_subagent_agents(home_dir, &workspaces_for(workspace_root), trust_store);
    let mut by_name: indexmap::IndexMap<String, ApprovedCustomAgentInventoryItem> = indexmap::IndexMap::new();
    for entry in &inventory.user {
        if entry.status == DiscoveredSubagentStatus::Approved
            && let Some(ref d) = entry.definition
        {
            by_name.insert(
                d.name.clone(),
                ApprovedCustomAgentInventoryItem {
                    name: d.name.clone(),
                    base_role: d.base_role,
                    description: d.description.clone(),
                    source: CustomAgentSource::User,
                },
            );
        }
    }
    for entry in &inventory.project {
        let Some(ref d) = entry.definition else { continue };
        if entry.status == DiscoveredSubagentStatus::Approved {
            by_name.insert(
                d.name.clone(),
                ApprovedCustomAgentInventoryItem {
                    name: d.name.clone(),
                    base_role: d.base_role,
                    description: d.description.clone(),
                    source: CustomAgentSource::Project,
                },
            );
        } else {
            by_name.shift_remove(&d.name);
        }
    }
    let mut out: Vec<_> = by_name.into_values().collect();
    out.sort_by(|l, r| locale_cmp(&l.name, &r.name));
    out
}

/// `ResolvedApprovedCustomSubagent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedApprovedCustomSubagent {
    pub source: CustomAgentSource,
    pub canonical_root: String,
    pub relative_path: String,
    pub definition: ParsedCustomSubagentDefinition,
}

/// `resolveApprovedCustomSubagentForLaunch`: launch-time TOCTOU resolution.
pub fn resolve_approved_custom_subagent_for_launch(
    agent_name: &str,
    home_dir: &Path,
    workspace_root: Option<&Path>,
    trust_store: &SubagentAgentTrustStore,
) -> Result<ResolvedApprovedCustomSubagent, String> {
    if !is_valid_custom_agent_name(agent_name) {
        return Err("Invalid custom agent name.".to_owned());
    }
    if trust_store.has_read_error() {
        return Err("Custom agent trust store could not be loaded; refusing custom agent launch.".to_owned());
    }
    let inventory = discover_subagent_agents(home_dir, &workspaces_for(workspace_root), trust_store);
    let matches = |list: &[CustomSubagentEntry]| -> Vec<CustomSubagentEntry> {
        list.iter().filter(|e| e.definition.as_ref().is_some_and(|d| d.name == agent_name)).cloned().collect()
    };
    for (source, list, label) in [
        (CustomAgentSource::Project, &inventory.project, "project"),
        (CustomAgentSource::User, &inventory.user, "user"),
    ] {
        let found = matches(list);
        if found.len() > 1 {
            return Err(format!(
                "Multiple {label} custom agents declare name \"{agent_name}\". Keep agent names unique."
            ));
        }
        if let Some(m) = found.into_iter().next() {
            let Some(def) = m.definition.filter(|_| m.status == DiscoveredSubagentStatus::Approved) else {
                let cap = if label == "project" { "Project" } else { "User" };
                return Err(format!(
                    "{cap} custom agent \"{agent_name}\" is {}. Approve it in Settings → Subagents → Agents before running it.",
                    m.status.as_str()
                ));
            };
            let base = if source == CustomAgentSource::Project {
                PathBuf::from(&m.canonical_root)
            } else {
                home_dir.to_path_buf()
            };
            return verify_custom_agent_on_disk_before_use(source, &base, &m.relative_path, &def.digest, trust_store);
        }
    }
    Err(format!(
        "Custom agent \"{agent_name}\" was not found or is not approved. Use action \"list\" to see approved custom agents."
    ))
}

fn verify_custom_agent_on_disk_before_use(
    source: CustomAgentSource,
    base_dir: &Path,
    relative_path: &str,
    expected_digest: &str,
    trust_store: &SubagentAgentTrustStore,
) -> Result<ResolvedApprovedCustomSubagent, String> {
    let resolved = resolve_agents_directory(base_dir, source == CustomAgentSource::Project)
        .ok_or_else(|| "Custom agent directory is no longer available.".to_owned())?;
    let content = read_contained_markdown_file(&resolved.real_agents_dir, relative_path)?;
    let def =
        parse_custom_subagent_definition(&content).map_err(|e| format!("Custom agent definition is invalid: {e}"))?;
    if def.digest != expected_digest {
        return Err("Custom agent definition changed on disk. Re-approve it before running.".to_owned());
    }
    let canonical_root = resolved.canonical_scope_root.to_string_lossy().into_owned();
    let verdict = trust_store.verdict(SubagentAgentVerdictInput {
        source,
        canonical_root: &canonical_root,
        canonical_path: relative_path,
        digest: &def.digest,
        shadows_builtin: def.shadows_builtin,
    });
    if verdict != DigestTrustVerdict::Approved {
        return Err(format!(
            "Custom agent \"{}\" is {}. Approve it in Settings → Subagents → Agents.",
            def.name,
            verdict.as_str()
        ));
    }
    Ok(ResolvedApprovedCustomSubagent {
        source,
        canonical_root,
        relative_path: relative_path.to_owned(),
        definition: def,
    })
}

/// `approveCustomSubagentOnDisk`: approval-time TOCTOU verification.
pub fn approve_custom_subagent_on_disk(
    source: CustomAgentSource,
    home_dir: &Path,
    workspace_root: Option<&Path>,
    relative_path: &str,
    expected_digest: &str,
    trust_store: &SubagentAgentTrustStore,
) -> Result<ResolvedApprovedCustomSubagent, String> {
    let base_dir = if source == CustomAgentSource::Project { workspace_root } else { Some(home_dir) };
    let base_dir =
        base_dir.ok_or_else(|| "Workspace root is required to approve a project custom agent.".to_owned())?;
    let resolved = resolve_agents_directory(base_dir, source == CustomAgentSource::Project)
        .ok_or_else(|| "Custom agent directory is unavailable.".to_owned())?;
    let normalized =
        normalize_relative_agent_path(relative_path).ok_or_else(|| "Invalid custom agent relative path.".to_owned())?;
    let content = read_contained_markdown_file(&resolved.real_agents_dir, &normalized)?;
    let def =
        parse_custom_subagent_definition(&content).map_err(|e| format!("Custom agent definition is invalid: {e}"))?;
    if def.digest != expected_digest {
        return Err(
            "Custom agent definition changed on disk before approval. Review the updated definition and try again."
                .to_owned(),
        );
    }
    let canonical_root = resolved.canonical_scope_root.to_string_lossy().into_owned();
    trust_store.approve(source, &canonical_root, &normalized, &def.digest, &def.name)?;
    Ok(ResolvedApprovedCustomSubagent { source, canonical_root, relative_path: normalized, definition: def })
}

/// `createSubagentAgentsService` (`subagent-agents-service.ts`): profile-owned trust store plus
/// discovery, registering `<profile>/subagent-agents-trust.json` and `~/.aiden/agents` as protected
/// agent config roots (additively, never clobbering hooks protection).
pub struct SubagentAgentsService {
    pub trust_store: SubagentAgentTrustStore,
    profile_root: std::sync::Arc<dyn Fn() -> PathBuf + Send + Sync>,
    home_dir: std::sync::Arc<dyn Fn() -> PathBuf + Send + Sync>,
    last_load_error: std::sync::Mutex<Option<String>>,
}

impl SubagentAgentsService {
    pub fn new(
        profile_root: impl Fn() -> PathBuf + Send + Sync + 'static,
        home_dir: impl Fn() -> PathBuf + Send + Sync + 'static,
    ) -> Self {
        let profile_root: std::sync::Arc<dyn Fn() -> PathBuf + Send + Sync> = std::sync::Arc::new(profile_root);
        let pr = profile_root.clone();
        let svc = Self {
            trust_store: SubagentAgentTrustStore::new(move || pr()),
            profile_root,
            home_dir: std::sync::Arc::new(home_dir),
            last_load_error: std::sync::Mutex::new(None),
        };
        svc.register_protected_roots();
        svc
    }

    fn register_protected_roots(&self) {
        aiden_tools::coding::add_protected_agent_config_roots(&[
            (self.profile_root)().join(crate::agent_trust_store::SUBAGENT_AGENTS_TRUST_FILENAME),
            (self.home_dir)().join(".aiden").join("agents"),
        ]);
    }

    /// `load` (`ensureLoaded`): re-registers protected roots and reloads the trust store.
    pub fn load(&self) {
        self.register_protected_roots();
        let res = self.trust_store.load();
        *self.last_load_error.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = res.err();
    }

    pub fn last_load_error(&self) -> Option<String> {
        self.last_load_error.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub fn list_approved_for_workspace(&self, workspace_root: Option<&Path>) -> Vec<ApprovedCustomAgentInventoryItem> {
        self.load();
        list_approved_custom_subagents_for_workspace(&(self.home_dir)(), workspace_root, &self.trust_store)
    }

    pub fn resolve_for_launch(
        &self,
        agent_name: &str,
        workspace_root: Option<&Path>,
    ) -> Result<ResolvedApprovedCustomSubagent, String> {
        self.load();
        resolve_approved_custom_subagent_for_launch(agent_name, &(self.home_dir)(), workspace_root, &self.trust_store)
    }
}
