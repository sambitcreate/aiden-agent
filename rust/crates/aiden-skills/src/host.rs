//! Host wiring for Agent Skills: one process registry over the portable config, the workspace
//! list and filesystem discovery, plus the synchronous projections the desktop and server turn
//! builders consume.
//!
//! `GenerationService` asks its [`aiden_chat_orchestration::service::ToolCatalog`] and
//! `PromptSource` synchronously, while the registry is async. [`HostSkills`] therefore drives the
//! registry's future to completion on the calling thread (the registry's own five-second cache
//! answers repeat reads); that future only touches the filesystem and the config stores, never a
//! reactor, so the `block_on` below cannot deadlock a tokio worker. A workspace whose snapshot
//! cannot be read yields no skill tools and no listing (fail closed), exactly as the registry does.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

use aiden_agent_core::AgentTool;
use aiden_chat_orchestration::prompt::{SkillMetadata, SkillRegistrySnapshot as PromptSkillSnapshot};
use aiden_core::{Clock, SystemClock};
use async_trait::async_trait;

use crate::core::DiscoveredSkill;
use crate::core::{ConfiguredSkill, SkillRegistryCandidate};
use crate::discovery::{
    AIDEN_DIR_NAME, NoSkillDiscoveryHooks, discover_skill_candidates_in,
    discover_skill_candidates_with_cached_globals_in,
};
use crate::registry::{RegistryWorkspace, SkillRegistry, SkillRegistryDependencies, SkillRegistrySnapshot};
use crate::tool::{SkillsEnabledGate, build_skill_tools};

/// The configured-skills lookup.
pub type ConfiguredSkillsLookup = Box<dyn Fn() -> Vec<ConfiguredSkill> + Send + Sync>;
/// The workspace lookup.
pub type WorkspaceLookup = Box<dyn Fn(&str) -> Option<RegistryWorkspace> + Send + Sync>;
/// The global Skills switch.
pub type SkillsSwitch = Arc<dyn Fn() -> bool + Send + Sync>;

/// The host closures a [`HostSkills`] reads on every snapshot.
pub struct SkillHostSources {
    /// The configured skills from `~/.aiden/config.json` (`ConfigStore::list_skills`).
    pub list_configured: ConfiguredSkillsLookup,
    /// The workspace record for an id. Returns `None` when it is unknown or unreadable.
    pub get_workspace: WorkspaceLookup,
    /// The global Skills switch (`settings.skillsEnabled !== false`).
    pub is_enabled: SkillsSwitch,
    /// The profile home discovery scans (`~`); `None` disables filesystem skills.
    pub home: Option<PathBuf>,
    /// The profile's Aiden config dir (`AIDEN_CONFIG_DIR` or `<home>/.aiden`), the global `.aiden`
    /// skill root. `None` falls back to `<home>/.aiden`.
    pub aiden_dir: Option<PathBuf>,
    /// Bundled skills. Empty when the build owns none.
    pub builtin: Vec<SkillRegistryCandidate>,
    /// The host clock (registry cache TTL and discovery cache).
    pub clock: Arc<dyn Clock>,
}

impl SkillHostSources {
    /// Host sources with no bundled skills and the process home.
    pub fn new(
        list_configured: impl Fn() -> Vec<ConfiguredSkill> + Send + Sync + 'static,
        get_workspace: impl Fn(&str) -> Option<RegistryWorkspace> + Send + Sync + 'static,
        is_enabled: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            list_configured: Box::new(list_configured),
            get_workspace: Box::new(get_workspace),
            is_enabled: Arc::new(is_enabled),
            home: None,
            aiden_dir: None,
            builtin: Vec::new(),
            clock: Arc::new(SystemClock::new()),
        }
    }

    /// Discover under `home` (the app's captured `HOME`).
    pub fn with_home(mut self, home: PathBuf) -> Self {
        self.home = Some(home);
        self
    }

    /// Discover global `.aiden` skills under the profile's config dir (`aidenConfigDir()`), so an
    /// `AIDEN_CONFIG_DIR` override moves them with the rest of the portable profile.
    pub fn with_aiden_dir(mut self, aiden_dir: PathBuf) -> Self {
        self.aiden_dir = Some(aiden_dir);
        self
    }

    /// Use the app's clock.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Add bundled skills.
    pub fn with_builtin(mut self, builtin: Vec<SkillRegistryCandidate>) -> Self {
        self.builtin = builtin;
        self
    }
}

struct HostDeps {
    sources: SkillHostSources,
    invocation_key: Vec<u8>,
    builtin: Vec<SkillRegistryCandidate>,
    clock: Arc<dyn Clock>,
}

impl HostDeps {
    fn aiden_dir(&self, home: &Path) -> PathBuf {
        self.sources.aiden_dir.clone().unwrap_or_else(|| home.join(AIDEN_DIR_NAME))
    }
}

#[async_trait]
impl SkillRegistryDependencies for HostDeps {
    async fn list_builtin(&self) -> Vec<SkillRegistryCandidate> {
        self.builtin.clone()
    }

    async fn get_workspace(&self, id: &str) -> Option<RegistryWorkspace> {
        (self.sources.get_workspace)(id)
    }

    async fn is_enabled(&self) -> bool {
        (self.sources.is_enabled)()
    }

    async fn list_configured(&self) -> Vec<ConfiguredSkill> {
        (self.sources.list_configured)()
    }

    async fn discover(&self, workspace_root: Option<&str>) -> Vec<DiscoveredSkill> {
        let Some(home) = self.sources.home.as_deref() else { return Vec::new() };
        let aiden = self.aiden_dir(home);
        discover_skill_candidates_in(workspace_root.map(Path::new), home, &aiden, &NoSkillDiscoveryHooks).await
    }

    async fn discover_with_cached_globals(&self, workspace_root: Option<&str>) -> Vec<DiscoveredSkill> {
        let Some(home) = self.sources.home.as_deref() else { return Vec::new() };
        let aiden = self.aiden_dir(home);
        discover_skill_candidates_with_cached_globals_in(
            workspace_root.map(Path::new),
            home,
            &aiden,
            self.clock.now_ms() as f64,
        )
        .await
    }

    fn now(&self) -> f64 {
        self.clock.now_ms() as f64
    }

    fn invocation_key(&self) -> &[u8] {
        &self.invocation_key
    }

    fn on_invalidate(&self) {
        crate::discovery::invalidate_skill_discovery_cache();
    }
}

/// A gate that reads the live global Skills switch.
pub struct LiveSkillsGate(Arc<dyn Fn() -> bool + Send + Sync>);

#[async_trait]
impl SkillsEnabledGate for LiveSkillsGate {
    async fn is_enabled(&self) -> bool {
        (self.0)()
    }
}

/// One process's skill registry and its synchronous turn projections.
pub struct HostSkills {
    registry: Arc<SkillRegistry>,
    enabled: SkillsSwitch,
    /// The workspaces whose skills are read for a [`KnownCatalog`].
    reading: Mutex<HashMap<String, Reading>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
    Now,
    /// Something changed while it was read: what it finds is old already.
    Outdated,
    Failed,
}

/// What is known of a workspace's skills without reading a folder.
pub struct KnownCatalog {
    pub entries: Vec<crate::core::SkillCatalogEntry>,
    /// Someone should [`HostSkills::read_again`], beside the window.
    pub stale: bool,
}

impl HostSkills {
    /// A registry over `sources` with a fresh 32-byte invocation key.
    pub fn new(sources: SkillHostSources) -> Result<Self, String> {
        let enabled = Arc::clone(&sources.is_enabled);
        let mut invocation_key = vec![0u8; 32];
        if getrandom::fill(&mut invocation_key).is_err() {
            return Err("The system random source failed.".to_owned());
        }
        let builtin = sources.builtin.clone();
        let clock = Arc::clone(&sources.clock);
        let deps = Arc::new(HostDeps { sources, invocation_key, builtin, clock });
        let registry = SkillRegistry::new(deps)?;
        Ok(Self::from_registry(Arc::new(registry), enabled))
    }

    /// A registry over an already-built dependency set (tests, alternative hosts).
    pub fn from_registry(registry: Arc<SkillRegistry>, enabled: SkillsSwitch) -> Self {
        Self { registry, enabled, reading: Mutex::default() }
    }

    /// The registry (explicit invocation turns resolve through it).
    pub fn registry(&self) -> &Arc<SkillRegistry> {
        &self.registry
    }

    /// The fresh resolver an explicit invocation turn redeems its lease through
    /// (`resolveSkillInvocation`).
    pub fn resolver(&self) -> Arc<dyn crate::invocation::ResolveFreshSkill> {
        Arc::clone(&self.registry) as Arc<dyn crate::invocation::ResolveFreshSkill>
    }

    /// The live switch as a tool gate.
    pub fn gate(&self) -> Arc<dyn SkillsEnabledGate> {
        Arc::new(LiveSkillsGate(self.enabled.clone()))
    }

    /// The snapshot for `workspace_id`; `None` when unavailable. The registry's own cache (keyed
    /// by folder, permission, off-list and the global switch) is the only one, so turning Skills
    /// off or a skill off in a workspace takes effect on the next turn.
    pub fn snapshot(&self, workspace_id: &str) -> Option<Arc<SkillRegistrySnapshot>> {
        block_on(self.registry.snapshot(workspace_id)).ok()
    }

    /// `SkillCatalogEntry` for a workspace (`GET /chats/:id/skills` and the renderer catalog).
    pub fn catalog(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<crate::core::SkillCatalogEntry>, aiden_shared::skill_provenance::SkillInvocationError> {
        block_on(self.registry.catalog(workspace_id))
    }

    /// The catalog as it was last read, for a view that is drawn again and again. At most one caller
    /// at a time is told that it is stale.
    pub fn known_catalog(&self, workspace_id: &str) -> KnownCatalog {
        let last = block_on(async {
            let workspace = self.registry.dependencies().get_workspace(workspace_id).await?;
            Some(self.registry.last_snapshot(&workspace).await)
        });
        let Some(last) = last else { return KnownCatalog { entries: Vec::new(), stale: false } };
        let (entries, fresh) = last.map_or_else(|| (Vec::new(), false), |(last, fresh)| (last.catalog.clone(), fresh));
        let stale = !fresh && !self.reading().contains_key(workspace_id);
        if stale {
            self.reading().insert(workspace_id.to_owned(), Reading::Now);
        }
        KnownCatalog { entries, stale }
    }

    /// Reads the folders of a stale [`KnownCatalog`] and says whether a view that drew the last one
    /// has to draw again. A workspace that can't be read is not tried again before it is invalidated.
    pub fn read_again(&self, workspace_id: &str) -> bool {
        let last = self.known_catalog(workspace_id).entries;
        let read = self.catalog(workspace_id);
        let mut reading = self.reading();
        let outdated = reading.get(workspace_id) == Some(&Reading::Outdated);
        if read.is_err() && !outdated {
            reading.insert(workspace_id.to_owned(), Reading::Failed);
            return false;
        }
        reading.remove(workspace_id);
        if outdated {
            self.registry.invalidate(Some(workspace_id));
        }
        // An outdated answer is asked for again by the next drawing.
        outdated || read.is_ok_and(|entries| entries != last)
    }

    fn reading(&self) -> MutexGuard<'_, HashMap<String, Reading>> {
        self.reading.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The catalog for a device that can't use the built-in skills `withheld` (by stable id).
    pub fn catalog_without(
        &self,
        workspace_id: &str,
        withheld: &[&str],
    ) -> Result<Vec<crate::core::SkillCatalogEntry>, aiden_shared::skill_provenance::SkillInvocationError> {
        let snapshot = block_on(self.registry.snapshot(workspace_id))?;
        Ok(without(&snapshot, withheld).catalog.clone())
    }

    /// The `skill` tool for a workspace's turn, honouring the effective no-access override. `withheld` names (by
    /// stable id) the built-in skills whose tools the turn doesn't have.
    pub fn tools(
        &self,
        workspace_id: &str,
        allow_workspace_skills: bool,
        withheld: &[&str],
    ) -> Vec<Arc<dyn AgentTool>> {
        let Some(snapshot) = self.snapshot(workspace_id) else { return Vec::new() };
        let snapshot = without(&snapshot, withheld);
        build_skill_tools(&snapshot, allow_workspace_skills, self.gate())
    }

    /// The system-prompt listing for a workspace (`formatAvailableSkills`).
    pub fn prompt_listing(&self, workspace_id: &str, allow_workspace_skills: bool) -> Option<String> {
        let snapshot = self.snapshot(workspace_id)?;
        crate::registry::format_available_skills(&snapshot, None, allow_workspace_skills)
    }

    /// The prompt snapshot `WorkspaceChatBasePromptInput::skill_snapshot` expects.
    pub fn prompt_snapshot(
        &self,
        workspace_id: &str,
        allow_workspace_skills: bool,
        withheld: &[&str],
    ) -> Option<PromptSkillSnapshot> {
        let snapshot = without(&self.snapshot(workspace_id)?, withheld);
        let available = crate::registry::model_invocable_skills(&snapshot, allow_workspace_skills);
        if available.is_empty() {
            return None;
        }
        Some(PromptSkillSnapshot {
            skills: available
                .iter()
                .map(|skill| SkillMetadata {
                    name: skill.candidate.name.clone(),
                    description: (!skill.candidate.description.is_empty()).then(|| skill.candidate.description.clone()),
                    source: skill.candidate.source.as_str().to_owned(),
                    disable_model_invocation: false,
                })
                .collect(),
        })
    }

    /// Drop the cached snapshot for a workspace (settings or workspace changes).
    pub fn invalidate(&self, workspace_id: Option<&str>) {
        self.registry.invalidate(workspace_id);
        self.reading().retain(|id, reading| {
            let other = workspace_id.is_some_and(|one| one != id);
            if !other && *reading == Reading::Now {
                *reading = Reading::Outdated;
            }
            other || *reading == Reading::Outdated
        });
    }
}

fn without(snapshot: &Arc<SkillRegistrySnapshot>, withheld: &[&str]) -> Arc<SkillRegistrySnapshot> {
    let ids: HashSet<String> = withheld.iter().map(|id| (*id).to_owned()).collect();
    crate::registry::without_skills(snapshot, &ids)
}

impl std::fmt::Debug for HostSkills {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("HostSkills").finish_non_exhaustive()
    }
}

/// Poll a future on this thread. Every future the registry runs is filesystem/config work with no
/// reactor dependency, so this cannot park forever waiting on I/O the runtime would have to drive.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let waker = Waker::noop();
    let mut context = Context::from_waker(waker);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

/// What the registry finds on disk (`discoverSkillCandidates`), for a synchronous host path.
pub fn discover_candidates(workspace_root: Option<&Path>, home: &Path, aiden_dir: &Path) -> Vec<DiscoveredSkill> {
    block_on(discover_skill_candidates_in(workspace_root, home, aiden_dir, &NoSkillDiscoveryHooks))
}

/// A configured skill value from `ConfigStore::list_skills` (`Skill`).
pub fn configured_skill_from_value(value: &aiden_json::Value) -> Option<ConfiguredSkill> {
    let object = value.as_object()?;
    let enabled = object.get("enabled")?.as_bool()?;
    Some(ConfiguredSkill {
        id: object.get("id")?.as_str()?.to_owned(),
        name: object.get("name")?.as_str()?.to_owned(),
        description: object.get("description")?.as_str()?.to_owned(),
        instructions: object.get("instructions")?.as_str()?.to_owned(),
        enabled,
    })
}

/// A workspace record (`Workspace`) as the registry reads it.
pub fn registry_workspace_from_value(value: &aiden_json::Value) -> Option<RegistryWorkspace> {
    let object = value.as_object()?;
    let id = object.get("id")?.as_str()?.to_owned();
    let folder_path = object
        .get("folderPath")
        .and_then(aiden_json::Value::as_str)
        .filter(|folder| !folder.is_empty())
        .map(str::to_owned);
    let permission = object
        .get("permission")
        .and_then(aiden_json::Value::as_str)
        .and_then(crate::core::WorkspacePermission::parse)
        .unwrap_or(crate::core::WorkspacePermission::Ask);
    let disabled_skills = object
        .get("disabledSkills")
        .and_then(aiden_json::Value::as_array)
        .map(|list| list.iter().filter_map(aiden_json::Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    Some(RegistryWorkspace { id, folder_path, permission, disabled_skills })
}

/// `skillsEnabled !== false` from a settings document (`{settings: {...}}`).
pub fn skills_enabled_from_settings(document: Option<&aiden_json::Value>) -> bool {
    document
        .and_then(|doc| doc.get("settings"))
        .and_then(|settings| settings.get("skillsEnabled"))
        .and_then(aiden_json::Value::as_bool)
        != Some(false)
}

/// A workspace id list from a local `config.json` document (`{workspaces: [...]}`).
pub fn workspace_ids_from_local(document: Option<&aiden_json::Value>) -> Vec<String> {
    document
        .and_then(|doc| doc.get("workspaces"))
        .and_then(aiden_json::Value::as_array)
        .map(|list| list.iter().filter_map(|value| value.get("id")?.as_str().map(str::to_owned)).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::WorkspacePermission;
    use aiden_json::json;

    #[test]
    fn host_sources_parse_config_and_workspace_records() {
        let skill = configured_skill_from_value(&json!({
            "id": "one", "name": "Review", "description": "d", "instructions": "i", "enabled": true
        }))
        .unwrap();
        assert_eq!(skill.name, "Review");
        let workspace = registry_workspace_from_value(&json!({
            "id": "w", "folderPath": "/tmp/w", "permission": "full", "disabledSkills": ["review"]
        }))
        .unwrap();
        assert_eq!(workspace.permission, crate::core::WorkspacePermission::Full);
        assert_eq!(workspace.disabled_skills, vec!["review"]);
        assert!(skills_enabled_from_settings(Some(&json!({ "settings": {} }))));
        assert!(!skills_enabled_from_settings(Some(&json!({ "settings": { "skillsEnabled": false } }))));
        assert_eq!(
            workspace_ids_from_local(Some(&json!({ "workspaces": [{ "id": "a" }, { "id": "b" }] }))),
            vec!["a", "b"]
        );
    }

    fn write_skill(dir: &std::path::Path, name: &str) {
        let skill = dir.join("skills").join(name);
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), format!("---\nname: {name}\ndescription: d\n---\nDo {name}.\n"))
            .unwrap();
    }

    fn names(skills: &HostSkills) -> Vec<String> {
        let mut names: Vec<String> = skills.catalog("w").unwrap().into_iter().map(|entry| entry.name).collect();
        names.sort();
        names
    }

    /// The message box asks at every frame: main's renderer draws what it last got.
    #[test]
    fn a_view_gets_the_last_catalog_and_one_reader_is_asked_for_the_next() {
        let (home, config_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        write_skill(config_dir.path(), "first");
        let looked_for = |id: &str| (id == "w").then(|| RegistryWorkspace::new(id, WorkspacePermission::Full));
        let sources = SkillHostSources::new(Vec::new, looked_for, || true)
            .with_home(home.path().to_path_buf())
            .with_aiden_dir(config_dir.path().to_path_buf());
        let skills = HostSkills::new(sources).unwrap();
        let known = || {
            let known = skills.known_catalog("w");
            (known.entries.into_iter().map(|entry| entry.name).collect::<Vec<_>>(), known.stale)
        };
        assert_eq!(known(), (vec![], true));
        assert_eq!(known(), (vec![], false), "one reader is enough");
        assert!(skills.read_again("w"), "the view draws what is new");
        assert_eq!(known(), (vec!["first".to_owned()], false));

        write_skill(config_dir.path(), "second");
        skills.invalidate(Some("w"));
        assert_eq!(known(), (vec!["first".to_owned()], true), "the last answer stays until the next");
        // It changes again before the folder is read: that answer is old when it comes.
        skills.invalidate(None);
        assert!(skills.read_again("w"));
        assert_eq!(known(), (vec!["first".to_owned(), "second".to_owned()], true));
        assert!(!skills.read_again("w"), "the same skills again are nothing to draw");
        assert!(!known().1);
        assert!(!skills.known_catalog("gone").stale, "a workspace that is gone has none");
    }

    #[test]
    fn global_aiden_skills_follow_the_profile_config_dir_and_the_live_switch() {
        let home = tempfile::tempdir().unwrap();
        let config_dir = tempfile::tempdir().unwrap();
        write_skill(&home.path().join(".aiden"), "home-default");
        write_skill(config_dir.path(), "redirected");
        let enabled = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let switch = Arc::clone(&enabled);
        let skills = HostSkills::new(
            SkillHostSources::new(
                Vec::new,
                |id| Some(RegistryWorkspace::new(id, crate::core::WorkspacePermission::Full)),
                move || switch.load(std::sync::atomic::Ordering::SeqCst),
            )
            .with_home(home.path().to_path_buf())
            .with_aiden_dir(config_dir.path().to_path_buf()),
        )
        .unwrap();
        // `AIDEN_CONFIG_DIR` moves the global `.aiden` root; `<home>/.aiden` is no longer read.
        assert_eq!(names(&skills), vec!["redirected".to_owned()]);
        assert!(!skills.tools("w", true, &[]).is_empty());
        // Turning Skills off is honoured on the very next turn, not after a cache window.
        enabled.store(false, std::sync::atomic::Ordering::SeqCst);
        assert!(skills.tools("w", true, &[]).is_empty());
        assert!(skills.prompt_snapshot("w", true, &[]).is_none());
    }
}
