//! port-of: main/services/skill-registry.test.ts

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use aiden_agent_core::{AgentTool, CancelSignal, ToolUpdates};
use aiden_json::{Object, Value, json};
use aiden_shared::skill_provenance::SkillInvocationErrorCode;
use aiden_skills::core::*;
use aiden_skills::registry::*;
use aiden_skills::tool::*;
use async_trait::async_trait;

fn workspace(id: &str, folder: Option<&str>) -> RegistryWorkspace {
    RegistryWorkspace {
        id: id.to_owned(),
        folder_path: folder.map(str::to_owned),
        permission: WorkspacePermission::Ask,
        disabled_skills: Vec::new(),
    }
}

fn configured(id: &str, name: &str, description: &str, instructions: &str, enabled: bool) -> ConfiguredSkill {
    ConfiguredSkill {
        id: id.to_owned(),
        name: name.to_owned(),
        description: description.to_owned(),
        instructions: instructions.to_owned(),
        enabled,
    }
}

fn default_configured() -> ConfiguredSkill {
    configured("configured-one", "Review", "Configured review.", "Configured instructions.", true)
}

fn discovered(source: SkillSource, id: &str, name: &str, description: &str, instructions: &str) -> DiscoveredSkill {
    DiscoveredSkill {
        id: id.to_owned(),
        name: name.to_owned(),
        description: description.to_owned(),
        instructions: instructions.to_owned(),
        model_invocable: None,
        user_invocable: None,
        source,
        path: format!("/trusted/{}/SKILL.md", source.as_str()),
    }
}

fn default_discovered(source: SkillSource) -> DiscoveredSkill {
    discovered(
        source,
        &format!("{}:/trusted/{}/SKILL.md", source.as_str(), source.as_str()),
        "Review",
        &format!("{} review.", source.as_str()),
        &format!("{} instructions.", source.as_str()),
    )
}

struct Harness {
    now: Mutex<f64>,
    configured: Mutex<Vec<ConfiguredSkill>>,
    discovered: Mutex<Vec<DiscoveredSkill>>,
    builtin: Mutex<Vec<SkillRegistryCandidate>>,
    workspaces: Mutex<HashMap<String, RegistryWorkspace>>,
    roots: Mutex<Vec<Option<String>>>,
    enabled: AtomicBool,
    disable_during_discover: AtomicBool,
    configured_reads: AtomicUsize,
    registry: OnceLock<SkillRegistry>,
}

impl Harness {
    fn new() -> Arc<Self> {
        let harness = Arc::new(Self {
            now: Mutex::new(100.0),
            configured: Mutex::new(Vec::new()),
            discovered: Mutex::new(Vec::new()),
            builtin: Mutex::new(Vec::new()),
            workspaces: Mutex::new(HashMap::from([("one".to_owned(), workspace("one", Some("/trusted/one")))])),
            roots: Mutex::new(Vec::new()),
            enabled: AtomicBool::new(true),
            disable_during_discover: AtomicBool::new(false),
            configured_reads: AtomicUsize::new(0),
            registry: OnceLock::new(),
        });
        harness.registry.set(SkillRegistry::new(harness.clone()).unwrap()).ok();
        harness
    }

    fn registry(&self) -> &SkillRegistry {
        self.registry.get().unwrap()
    }

    fn set_now(&self, value: f64) {
        *self.now.lock().unwrap() = value;
    }

    fn set_configured(&self, skills: Vec<ConfiguredSkill>) {
        *self.configured.lock().unwrap() = skills;
    }

    fn set_discovered(&self, skills: Vec<DiscoveredSkill>) {
        *self.discovered.lock().unwrap() = skills;
    }

    fn set_builtin(&self, skills: Vec<SkillRegistryCandidate>) {
        *self.builtin.lock().unwrap() = skills;
    }

    fn roots(&self) -> Vec<Option<String>> {
        self.roots.lock().unwrap().clone()
    }
}

#[async_trait]
impl SkillRegistryDependencies for Harness {
    async fn list_builtin(&self) -> Vec<SkillRegistryCandidate> {
        self.builtin.lock().unwrap().clone()
    }

    async fn get_workspace(&self, id: &str) -> Option<RegistryWorkspace> {
        self.workspaces.lock().unwrap().get(id).cloned()
    }

    async fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    async fn list_configured(&self) -> Vec<ConfiguredSkill> {
        self.configured_reads.fetch_add(1, Ordering::SeqCst);
        self.configured.lock().unwrap().clone()
    }

    async fn discover(&self, workspace_root: Option<&str>) -> Vec<DiscoveredSkill> {
        self.roots.lock().unwrap().push(workspace_root.map(str::to_owned));
        if self.disable_during_discover.swap(false, Ordering::SeqCst) {
            self.enabled.store(false, Ordering::SeqCst);
        }
        self.discovered
            .lock()
            .unwrap()
            .iter()
            .filter(|skill| workspace_root.is_some() || skill.source == SkillSource::Global)
            .cloned()
            .collect()
    }

    fn now(&self) -> f64 {
        *self.now.lock().unwrap()
    }

    fn invocation_key(&self) -> &[u8] {
        &[7; 32]
    }

    fn cache_ttl_ms(&self) -> f64 {
        50.0
    }

    fn cache_limit(&self) -> usize {
        4
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
}

async fn loadable_names(tools: &[Arc<dyn AgentTool>], names: &[&str]) -> Vec<String> {
    let mut loaded = Vec::new();
    for name in names {
        if tools.is_empty() {
            break;
        }
        let mut args = Object::new();
        args.insert("name", Value::from(*name));
        if tools[0].execute("probe", args, CancelSignal::new(), ToolUpdates::new()).await.is_ok() {
            loaded.push((*name).to_owned());
        }
    }
    loaded
}

fn tool_names(tools: &[Arc<dyn AgentTool>]) -> HashSet<String> {
    tools.iter().map(|tool| tool.name().to_owned()).collect()
}

/// ts: one snapshot applies configured, workspace, and global collision precedence
#[test]
fn one_snapshot_applies_configured_workspace_and_global_collision_precedence() {
    let h = Harness::new();
    h.set_configured(vec![default_configured()]);
    h.set_discovered(vec![default_discovered(SkillSource::Global), default_discovered(SkillSource::Workspace)]);
    let runtime = runtime();
    let snapshot = runtime.block_on(h.registry().snapshot("one")).unwrap();
    assert_eq!(snapshot.available.len(), 1);
    assert_eq!(snapshot.available[0].source(), SkillSource::Configured);
    assert_eq!(snapshot.available[0].instructions(), "Configured instructions.");
    assert_eq!(
        snapshot.catalog.iter().map(|entry| (entry.source, entry.available)).collect::<Vec<_>>(),
        vec![(SkillSource::Configured, true), (SkillSource::Workspace, false), (SkillSource::Global, false)]
    );
    assert!(snapshot.catalog[1].unavailable_reason.as_deref().unwrap_or("").contains("configured skill"));
    assert_eq!(
        runtime.block_on(h.registry().resolve("one", &snapshot.catalog[0].invocation_id)).unwrap(),
        snapshot.skills[0]
    );
}

/// ts: disabled configured skills do not shadow discovered skills
#[test]
fn disabled_configured_skills_do_not_shadow_discovered_skills() {
    let h = Harness::new();
    h.set_configured(vec![configured(
        "configured-one",
        "Review",
        "Configured review.",
        "Configured instructions.",
        false,
    )]);
    h.set_discovered(vec![default_discovered(SkillSource::Global), default_discovered(SkillSource::Workspace)]);
    let runtime = runtime();
    let snapshot = runtime.block_on(h.registry().snapshot("one")).unwrap();
    assert_eq!(snapshot.available.len(), 1);
    assert_eq!(snapshot.available[0].source(), SkillSource::Workspace);
    assert!(
        snapshot
            .catalog
            .iter()
            .find(|entry| entry.source == SkillSource::Configured)
            .and_then(|entry| entry.unavailable_reason.as_deref())
            .unwrap_or("")
            .contains("Disabled")
    );
    assert!(
        snapshot
            .catalog
            .iter()
            .find(|entry| entry.source == SkillSource::Global)
            .and_then(|entry| entry.unavailable_reason.as_deref())
            .unwrap_or("")
            .contains("workspace skill")
    );
    assert_eq!(
        workspace_skill_choices(&snapshot).iter().map(|row| (row.source, row.available)).collect::<Vec<_>>(),
        vec![(SkillSource::Workspace, true)]
    );
}

/// ts: same-source duplicate winners are stable and duplicate ids fail closed
#[test]
fn same_source_duplicate_winners_are_stable_and_duplicate_ids_fail_closed() {
    let h = Harness::new();
    h.set_configured(vec![
        configured("z", "Review", "z", "z", true),
        configured("a", "Review", "a", "a", true),
        configured("duplicate", "Other", "o", "o", true),
        configured("duplicate", "Another", "a", "a", true),
    ]);
    let runtime = runtime();
    let snapshot = runtime.block_on(h.registry().snapshot("one")).unwrap();
    assert_eq!(
        snapshot
            .available
            .iter()
            .find(|skill| skill.name() == "Review")
            .map(|skill| skill.candidate.stable_id.as_str()),
        Some("configured:a")
    );
    assert!(
        snapshot
            .skills
            .iter()
            .filter(|skill| skill.candidate.stable_id == "configured:duplicate")
            .all(|skill| !skill.available)
    );
}

/// ts: cache reuse, explicit invalidation, and expiry mint coherent revisions
#[test]
fn cache_reuse_explicit_invalidation_and_expiry_mint_coherent_revisions() {
    let h = Harness::new();
    h.set_configured(vec![default_configured()]);
    let runtime = runtime();
    let first = runtime.block_on(h.registry().snapshot("one")).unwrap();
    assert_eq!(runtime.block_on(h.registry().snapshot("one")).unwrap(), first);
    assert_eq!(h.roots().len(), 1);
    h.set_now(151.0);
    let unchanged = runtime.block_on(h.registry().snapshot("one")).unwrap();
    assert_eq!(unchanged.revision, first.revision);
    assert_eq!(unchanged.catalog[0].invocation_id, first.catalog[0].invocation_id);
    h.set_configured(vec![configured(
        "configured-one",
        "Review",
        "Configured review.",
        "Configured instructions.",
        false,
    )]);
    h.registry().invalidate(Some("one"));
    let invalidated = runtime.block_on(h.registry().snapshot("one")).unwrap();
    assert_ne!(invalidated.revision, first.revision);
    assert_ne!(invalidated.catalog[0].invocation_id, first.catalog[0].invocation_id);
    assert_eq!(invalidated.catalog[0].available, false);
    h.set_now(202.0);
    h.set_configured(vec![configured(
        "configured-one",
        "Changed",
        "Configured review.",
        "Configured instructions.",
        true,
    )]);
    let expired = runtime.block_on(h.registry().snapshot("one")).unwrap();
    assert_eq!(expired.catalog[0].name, "Changed");
    assert_eq!(h.roots().len(), 4);
}

/// ts: cache eviction cannot expire an unchanged invocation id
#[test]
fn cache_eviction_cannot_expire_an_unchanged_invocation_id() {
    let h = Harness::new();
    h.set_configured(vec![default_configured()]);
    let runtime = runtime();
    let first = runtime.block_on(h.registry().snapshot("one")).unwrap();
    for id in ["two", "three", "four", "five"] {
        h.workspaces.lock().unwrap().insert(id.to_owned(), workspace(id, Some(&format!("/trusted/{id}"))));
        runtime.block_on(h.registry().snapshot(id)).unwrap();
    }
    let reloaded = runtime.block_on(h.registry().snapshot("one")).unwrap();
    assert_eq!(reloaded.revision, first.revision);
    assert_eq!(reloaded.catalog[0].invocation_id, first.catalog[0].invocation_id);
}

/// ts: the renderer catalog cap never suppresses internal tools or resolution
#[test]
fn the_renderer_catalog_cap_never_suppresses_internal_tools_or_resolution() {
    let h = Harness::new();
    h.set_configured(
        (0..500)
            .map(|index| {
                configured(
                    &format!("disabled-{index:03}"),
                    &format!("Disabled {index}"),
                    "",
                    "disabled instructions",
                    false,
                )
            })
            .collect(),
    );
    h.set_discovered(vec![discovered(
        SkillSource::Workspace,
        "workspace:/trusted/one/.agents/winner/SKILL.md",
        "Workspace winner",
        "Workspace review.",
        "Workspace instructions.",
    )]);
    let runtime = runtime();
    let snapshot = runtime.block_on(h.registry().snapshot("one")).unwrap();
    assert_eq!(snapshot.catalog.len(), 500);
    assert!(snapshot.catalog.iter().any(|entry| entry.name == "Workspace winner"));
    let winner = snapshot.available.iter().find(|skill| skill.name() == "Workspace winner").unwrap().clone();
    let tools = build_skill_tools(&snapshot, true, Arc::new(AlwaysEnabled));
    assert_eq!(runtime.block_on(loadable_names(&tools, &["Workspace winner"])), vec!["Workspace winner"]);
    assert_eq!(runtime.block_on(h.registry().resolve("one", &winner.invocation_id)).unwrap(), winner);
    assert!(format_available_skills(&snapshot, None, true).unwrap().contains("Workspace winner"));
}

/// ts: workspace ids are resolved authoritatively and path spoof strings are rejected
#[test]
fn workspace_ids_are_resolved_authoritatively_and_path_spoof_strings_are_rejected() {
    let h = Harness::new();
    h.set_discovered(vec![default_discovered(SkillSource::Workspace)]);
    let runtime = runtime();
    runtime.block_on(h.registry().snapshot("one")).unwrap();
    assert_eq!(h.roots(), vec![Some("/trusted/one".to_owned())]);
    let error = runtime.block_on(h.registry().snapshot("/renderer/supplied/path")).unwrap_err();
    assert_eq!(error.code, SkillInvocationErrorCode::WorkspaceChanged);
    assert_eq!(h.roots(), vec![Some("/trusted/one".to_owned())]);
}

/// ts: workspace path changes replace the snapshot immediately and expire old ids
#[test]
fn workspace_path_changes_replace_the_snapshot_immediately_and_expire_old_ids() {
    let h = Harness::new();
    h.set_configured(vec![default_configured()]);
    let runtime = runtime();
    let first = runtime.block_on(h.registry().snapshot("one")).unwrap();
    h.workspaces.lock().unwrap().insert("one".to_owned(), workspace("one", Some("/trusted/moved")));
    let moved = runtime.block_on(h.registry().snapshot("one")).unwrap();
    assert_eq!(moved.workspace_root.as_deref(), Some("/trusted/moved"));
    assert_ne!(moved.revision, first.revision);
    let error = runtime.block_on(h.registry().resolve("one", &first.catalog[0].invocation_id)).unwrap_err();
    assert_eq!(error.code, SkillInvocationErrorCode::InvalidReference);
}

/// ts: send-time resolution bypasses a still-live catalog cache
#[test]
fn send_time_resolution_bypasses_a_still_live_catalog_cache() {
    let h = Harness::new();
    h.set_configured(vec![default_configured()]);
    let runtime = runtime();
    let first = runtime.block_on(h.registry().snapshot("one")).unwrap();
    let invocation_id = first.catalog[0].invocation_id.clone();
    assert_eq!(runtime.block_on(h.registry().resolve_fresh("one", &invocation_id)).unwrap().name(), "Review");
    h.set_configured(vec![configured("configured-one", "Review", "Configured review.", "Changed instructions.", true)]);
    let error = runtime.block_on(h.registry().resolve_fresh("one", &invocation_id)).unwrap_err();
    assert_eq!(error.code, SkillInvocationErrorCode::InvalidReference);
    assert_eq!(runtime.block_on(h.registry().snapshot("one")).unwrap().catalog[0].invocation_id, invocation_id);
}

/// ts: every workspace permission transition invalidates invocation IDs
#[test]
fn every_workspace_permission_transition_invalidates_invocation_ids() {
    let h = Harness::new();
    h.set_configured(vec![default_configured()]);
    let runtime = runtime();
    let ask = runtime.block_on(h.registry().snapshot("one")).unwrap();
    h.workspaces.lock().unwrap().insert(
        "one".to_owned(),
        RegistryWorkspace { permission: WorkspacePermission::Full, ..workspace("one", Some("/trusted/one")) },
    );
    let full = runtime.block_on(h.registry().snapshot("one")).unwrap();
    h.workspaces.lock().unwrap().insert(
        "one".to_owned(),
        RegistryWorkspace { permission: WorkspacePermission::None, ..workspace("one", Some("/trusted/one")) },
    );
    let none = runtime.block_on(h.registry().snapshot("one")).unwrap();
    assert_ne!(ask.catalog[0].invocation_id, full.catalog[0].invocation_id);
    assert_ne!(full.catalog[0].invocation_id, none.catalog[0].invocation_id);
}

/// ts: catalog projection and prompt never expose instructions or paths
#[test]
fn catalog_projection_and_prompt_never_expose_instructions_or_paths() {
    let h = Harness::new();
    h.set_discovered(vec![
        discovered(
            SkillSource::Workspace,
            "workspace:/private/secret/SKILL.md",
            "Review <carefully>",
            "Check A & B.",
            "TOP SECRET INSTRUCTIONS",
        )
        .with_path("/private/secret/SKILL.md"),
    ]);
    let runtime = runtime();
    let snapshot = runtime.block_on(h.registry().snapshot("one")).unwrap();
    let serialized =
        aiden_json::to_string(&Value::Array(snapshot.catalog.iter().map(SkillCatalogEntry::to_json).collect()));
    for forbidden in ["TOP SECRET", "/private/secret", "toolKey", "instructions", "path"] {
        assert!(!serialized.contains(forbidden), "{forbidden} in {serialized}");
    }
    let prompt = format_available_skills(&snapshot, None, true).unwrap_or_default();
    assert!(prompt.contains("Review &lt;carefully&gt;"));
    assert!(prompt.contains("Check A &amp; B"));
    assert!(!prompt.contains("TOP SECRET") && !prompt.contains("/private/secret"));
    assert_eq!(format_available_skills(&snapshot, Some(&HashSet::new()), true), None);
}

trait WithPath {
    fn with_path(self, path: &str) -> Self;
}

impl WithPath for DiscoveredSkill {
    fn with_path(mut self, path: &str) -> Self {
        self.path = path.to_owned();
        self
    }
}

/// ts: unavailable catalog entries resolve to the identical reason
#[test]
fn unavailable_catalog_entries_resolve_to_the_identical_reason() {
    let h = Harness::new();
    h.set_configured(vec![configured(
        "configured-one",
        "Review",
        "Configured review.",
        "Configured instructions.",
        false,
    )]);
    let runtime = runtime();
    let snapshot = runtime.block_on(h.registry().snapshot("one")).unwrap();
    let entry = snapshot.catalog[0].clone();
    let error = runtime.block_on(h.registry().resolve("one", &entry.invocation_id)).unwrap_err();
    assert_eq!(error.code, SkillInvocationErrorCode::SkillUnavailable);
    assert_eq!(Some(error.message), entry.unavailable_reason);
}

/// ts: No Access does not read workspace skills and does not suppress global skills
#[test]
fn no_access_does_not_read_workspace_skills_and_does_not_suppress_global_skills() {
    let h = Harness::new();
    h.workspaces.lock().unwrap().insert(
        "one".to_owned(),
        RegistryWorkspace { permission: WorkspacePermission::None, ..workspace("one", Some("/trusted/one")) },
    );
    h.set_discovered(vec![
        discovered(SkillSource::Workspace, "w", "Workspace only", "", "workspace"),
        discovered(SkillSource::Global, "g", "Global helper", "", "global"),
    ]);
    let runtime = runtime();
    let snapshot = runtime.block_on(h.registry().snapshot("one")).unwrap();
    assert_eq!(snapshot.available.iter().map(|skill| skill.name()).collect::<Vec<_>>(), vec!["Global helper"]);
    assert!(!snapshot.catalog.iter().any(|entry| entry.source == SkillSource::Workspace));
    assert_eq!(h.roots(), vec![None]);
}

/// ts: an effective per-generation No Access override withholds workspace skill tools
#[test]
fn an_effective_per_generation_no_access_override_withholds_workspace_skill_tools() {
    let h = Harness::new();
    h.set_discovered(vec![
        discovered(SkillSource::Workspace, "w", "Workspace only", "", "workspace"),
        discovered(SkillSource::Global, "g", "Global helper", "", "global"),
    ]);
    let runtime = runtime();
    let snapshot = runtime.block_on(h.registry().snapshot("one")).unwrap();
    let tools = build_skill_tools(&snapshot, false, Arc::new(AlwaysEnabled));
    assert_eq!(runtime.block_on(loadable_names(&tools, &["Workspace only", "Global helper"])), vec!["Global helper"]);
    let prompt = format_available_skills(&snapshot, None, false).unwrap_or_default();
    assert!(prompt.contains("Global helper"));
    assert!(!prompt.contains("Workspace only"));
}

/// ts: tool, prompt, catalog, and explicit resolution share one collision-heavy snapshot
#[test]
fn tool_prompt_catalog_and_explicit_resolution_share_one_collision_heavy_snapshot() {
    let h = Harness::new();
    h.set_configured(vec![default_configured(), configured("disabled", "Disabled", "", "disabled", false)]);
    h.set_discovered(vec![
        default_discovered(SkillSource::Workspace),
        default_discovered(SkillSource::Global),
        discovered(SkillSource::Global, "global:other", "Other", "Other help.", "Other instructions."),
    ]);
    let runtime = runtime();
    let snapshot = runtime.block_on(h.registry().snapshot("one")).unwrap();
    let tools = build_skill_tools(&snapshot, true, Arc::new(AlwaysEnabled));
    let prompt = format_available_skills(&snapshot, Some(&tool_names(&tools)), true).unwrap_or_default();
    assert_eq!(tools.len(), 1);
    for skill in snapshot.available.clone() {
        assert!(prompt.contains(&format!("<name>{}</name>", skill.name())));
        assert_eq!(runtime.block_on(loadable_names(&tools, &[skill.name()])), vec![skill.name()]);
        assert_eq!(runtime.block_on(h.registry().resolve("one", &skill.invocation_id)).unwrap(), skill);
    }
    for entry in snapshot.catalog.iter().filter(|entry| !entry.available) {
        assert!(runtime.block_on(h.registry().resolve("one", &entry.invocation_id)).is_err());
    }
}

/// ts: global disable hides cached skills and rejects stale invocations without reading skill files
#[test]
fn global_disable_hides_cached_skills_and_rejects_stale_invocations_without_reading_skill_files() {
    let h = Harness::new();
    h.set_discovered(vec![default_discovered(SkillSource::Global), default_discovered(SkillSource::Workspace)]);
    let runtime = runtime();
    let before = runtime.block_on(h.registry().snapshot("one")).unwrap();
    let selected = before.available[0].clone();
    assert!(!before.catalog.is_empty());
    let reads = h.roots().len();
    h.enabled.store(false, Ordering::SeqCst);
    let disabled = runtime.block_on(h.registry().snapshot("one")).unwrap();
    assert_eq!(disabled.available, Vec::new());
    assert_eq!(disabled.skills, Vec::new());
    assert_eq!(disabled.catalog, Vec::new());
    assert_eq!(format_available_skills(&disabled, None, true), None);
    assert_eq!(build_skill_tools(&disabled, true, Arc::new(AlwaysEnabled)).len(), 0);
    assert!(runtime.block_on(h.registry().resolve_fresh("one", &selected.invocation_id)).is_err());
    assert_eq!(h.configured_reads.load(Ordering::SeqCst), 1);
    assert_eq!(h.roots().len(), reads);
    h.enabled.store(true, Ordering::SeqCst);
    assert!(!runtime.block_on(h.registry().snapshot("one")).unwrap().available.is_empty());
    assert_eq!(
        h.configured_reads.load(Ordering::SeqCst),
        2,
        "re-enabling refreshes rather than reviving a stale cache"
    );
}

/// ts: a skill scan completing after global disable cannot publish instructions
#[test]
fn a_skill_scan_completing_after_global_disable_cannot_publish_instructions() {
    let h = Harness::new();
    h.set_configured(vec![default_configured()]);
    h.set_discovered(vec![default_discovered(SkillSource::Global)]);
    h.disable_during_discover.store(true, Ordering::SeqCst);
    let runtime = runtime();
    assert_eq!(runtime.block_on(h.registry().snapshot("one")).unwrap().skills, Vec::new());
}

/// ts: invocation policies independently gate catalogs, tools, and authoritative user resolution
#[test]
fn invocation_policies_independently_gate_catalogs_tools_and_authoritative_user_resolution() {
    let h = Harness::new();
    let mut both = discovered(SkillSource::Global, "both", "Both", "", "both");
    both.id = "both".to_owned();
    let mut user = discovered(SkillSource::Global, "user", "User", "", "user");
    user.model_invocable = Some(false);
    let mut model = discovered(SkillSource::Global, "model", "Model", "", "model");
    model.user_invocable = Some(false);
    let mut neither = discovered(SkillSource::Global, "neither", "Neither", "", "neither");
    neither.model_invocable = Some(false);
    neither.user_invocable = Some(false);
    h.set_discovered(vec![both, user, model, neither]);
    let runtime = runtime();
    let snapshot = runtime.block_on(h.registry().snapshot("one")).unwrap();
    let mut names: Vec<&str> = snapshot.catalog.iter().map(|entry| entry.name.as_str()).collect();
    names.sort();
    assert_eq!(names, vec!["Both", "User"]);
    let tools = build_skill_tools(&snapshot, true, Arc::new(AlwaysEnabled));
    assert_eq!(runtime.block_on(loadable_names(&tools, &["Both", "User", "Model", "Neither"])), vec!["Both", "Model"]);
    let mut resources: Vec<String> =
        pi_resources_for_skill_snapshot(Some(&snapshot)).into_iter().map(|skill| skill.name).collect();
    resources.sort();
    assert_eq!(resources, vec!["Both".to_owned(), "Model".to_owned()]);
    let prompt = format_available_skills(&snapshot, None, true).unwrap();
    assert!(prompt.contains("<name>Model</name>"));
    assert!(!prompt.contains("<name>User</name>") && !prompt.contains("<name>Neither</name>"));
    assert!(!prompt.contains("global instructions"));
    for skill in &snapshot.skills {
        if skill.candidate.user_invocable == Some(false) {
            let message = runtime.block_on(h.registry().resolve("one", &skill.invocation_id)).unwrap_err().message;
            assert!(message.contains("does not allow user invocation"));
            let fresh = runtime.block_on(h.registry().resolve_fresh("one", &skill.invocation_id)).unwrap_err().message;
            assert!(fresh.contains("does not allow user invocation"));
        } else {
            assert_eq!(
                runtime.block_on(h.registry().resolve_fresh("one", &skill.invocation_id)).unwrap().name(),
                skill.name()
            );
        }
    }
}

/// ts: policy edits expire user selections while existing model tools retain their snapshotted policy
#[test]
fn policy_edits_expire_user_selections_while_existing_model_tools_retain_their_snapshotted_policy() {
    let h = Harness::new();
    let original = discovered(SkillSource::Global, "review", "Review", "Global review.", "global instructions");
    h.set_discovered(vec![original.clone()]);
    let runtime = runtime();
    let before = runtime.block_on(h.registry().snapshot("one")).unwrap();
    let tools = build_skill_tools(&before, true, Arc::new(AlwaysEnabled));
    let mut changed = original;
    changed.model_invocable = Some(false);
    changed.user_invocable = Some(false);
    h.set_discovered(vec![changed]);
    let error = runtime.block_on(h.registry().resolve_fresh("one", &before.catalog[0].invocation_id)).unwrap_err();
    assert!(error.message.contains("expired or changed"));
    h.registry().invalidate(None);
    let after = runtime.block_on(h.registry().snapshot("one")).unwrap();
    assert_ne!(after.fingerprint, before.fingerprint);
    assert_eq!(after.catalog.len(), 0);
    assert_eq!(build_skill_tools(&after, true, Arc::new(AlwaysEnabled)).len(), 0);
    let mut args = Object::new();
    args.insert("name", Value::from(before.available[0].name()));
    let result =
        runtime.block_on(tools[0].execute("in-flight", args, CancelSignal::new(), ToolUpdates::new())).unwrap();
    assert!(aiden_json::to_string(&json!(result.first_text().unwrap().to_owned())).contains("global instructions"));
}

/// ts: an invocation opt-out never reveals a shadowed lower-priority skill
#[test]
fn an_invocation_opt_out_never_reveals_a_shadowed_lower_priority_skill() {
    let h = Harness::new();
    let mut workspace =
        discovered(SkillSource::Workspace, "workspace", "Review", "workspace review.", "workspace instructions");
    workspace.model_invocable = Some(false);
    workspace.user_invocable = Some(false);
    h.set_discovered(vec![workspace, default_discovered(SkillSource::Global)]);
    let runtime = runtime();
    let snapshot = runtime.block_on(h.registry().snapshot("one")).unwrap();
    assert_eq!(snapshot.catalog.iter().filter(|entry| entry.available).count(), 0);
    assert_eq!(build_skill_tools(&snapshot, true, Arc::new(AlwaysEnabled)).len(), 0);
    assert_eq!(format_available_skills(&snapshot, None, true), None);
    let shadowed = snapshot.skills.iter().find(|skill| skill.source() == SkillSource::Global).unwrap();
    let error = runtime.block_on(h.registry().resolve_fresh("one", &shadowed.invocation_id)).unwrap_err();
    assert!(error.message.contains("Shadowed"));
}

/// ts: owned product skill wins a discovered collision and obeys the global gate
#[test]
fn owned_product_skill_wins_a_discovered_collision_and_obeys_the_global_gate() {
    let builtin = SkillRegistryCandidate::new(
        "builtin:aiden-app",
        "aiden-app",
        "Owned help",
        "Use owned help",
        SkillSource::Builtin,
        true,
    );
    let h = Harness::new();
    h.set_builtin(vec![builtin.clone()]);
    h.set_configured(vec![configured(
        "configured-one",
        "aiden-app",
        "Untrusted replacement",
        "Untrusted replacement",
        true,
    )]);
    let runtime = runtime();
    let snapshot = runtime.block_on(h.registry().snapshot("one")).unwrap();
    let entry = snapshot.available.iter().find(|candidate| candidate.name() == "aiden-app").unwrap();
    assert_eq!(entry.source(), SkillSource::Builtin);
    assert_eq!(entry.instructions(), "Use owned help");
    let off = Harness::new();
    off.set_builtin(vec![builtin]);
    off.enabled.store(false, Ordering::SeqCst);
    assert_eq!(runtime.block_on(off.registry().snapshot("one")).unwrap().available.len(), 0);
}

/// ts: a surface can drop a built-in skill it cannot use from the prompt, tools and catalog alike
#[test]
fn a_surface_can_drop_a_builtin_skill_it_cannot_use_from_the_prompt_tools_and_catalog_alike() {
    let app = SkillRegistryCandidate::new(
        "builtin:aiden-app",
        "aiden-app",
        "Owned help",
        "Use owned help",
        SkillSource::Builtin,
        true,
    );
    let desktop = SkillRegistryCandidate::new(
        "builtin:desktop-only",
        "desktop-only",
        "Desktop pages",
        "Only on desktop",
        SkillSource::Builtin,
        true,
    );
    let h = Harness::new();
    h.set_builtin(vec![app, desktop]);
    let runtime = runtime();
    let full = runtime.block_on(h.registry().snapshot("one")).unwrap();
    let phone = without_skills(&full, &HashSet::from(["builtin:desktop-only".to_owned()]));
    assert_eq!(phone.catalog.iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(), vec!["aiden-app"]);
    let phone_tools = build_skill_tools(&phone, true, Arc::new(AlwaysEnabled));
    assert_eq!(runtime.block_on(loadable_names(&phone_tools, &["aiden-app", "desktop-only"])), vec!["aiden-app"]);
    let full_tools = build_skill_tools(&full, true, Arc::new(AlwaysEnabled));
    assert_eq!(
        runtime.block_on(loadable_names(&full_tools, &["aiden-app", "desktop-only"])),
        vec!["aiden-app", "desktop-only"]
    );
    assert!(!format_available_skills(&phone, None, true).unwrap_or_default().contains("desktop-only"));
    assert!(format_available_skills(&full, None, true).unwrap_or_default().contains("desktop-only"));
    assert!(Arc::ptr_eq(&without_skills(&full, &HashSet::from(["builtin:missing".to_owned()])), &full));
}

/// ts: a skill switched off for a workspace leaves the model's view but still runs by name
#[test]
fn a_skill_switched_off_for_a_workspace_leaves_the_models_view_but_still_runs_by_name() {
    let h = Harness::new();
    h.set_discovered(vec![
        discovered(SkillSource::Global, "review", "Review", "", "review instructions"),
        discovered(SkillSource::Global, "deploy", "Deploy", "", "deploy instructions"),
        {
            let mut notes = discovered(SkillSource::Global, "notes", "Notes", "", "notes instructions");
            notes.model_invocable = Some(false);
            notes
        },
    ]);
    let runtime = runtime();
    let before = runtime.block_on(h.registry().snapshot("one")).unwrap();
    h.workspaces.lock().unwrap().insert(
        "one".to_owned(),
        RegistryWorkspace { disabled_skills: vec!["review".to_owned()], ..workspace("one", Some("/trusted/one")) },
    );
    let after = runtime.block_on(h.registry().snapshot("one")).unwrap();
    assert_ne!(after.fingerprint, before.fingerprint, "a changed off-list replaces the cached snapshot");
    assert_eq!(
        model_invocable_skills(&after, true).iter().map(|skill| skill.name()).collect::<Vec<_>>(),
        vec!["Deploy"]
    );
    let skill_tool = &build_skill_tools(&after, true, Arc::new(AlwaysEnabled))[0];
    let mut args = Object::new();
    args.insert("name", Value::from("Review"));
    let error =
        runtime.block_on(skill_tool.execute("call", args, CancelSignal::new(), ToolUpdates::new())).unwrap_err();
    assert!(error.0.contains("No skill named \"Review\""), "{}", error.0);
    assert_eq!(
        pi_resources_for_skill_snapshot(Some(&after)).iter().map(|skill| skill.name.as_str()).collect::<Vec<_>>(),
        vec!["Deploy"]
    );
    assert!(!format_available_skills(&after, None, true).unwrap_or_default().contains("<name>Review</name>"));
    let review = after.catalog.iter().find(|entry| entry.name == "Review").unwrap();
    assert_eq!(runtime.block_on(h.registry().resolve_fresh("one", &review.invocation_id)).unwrap().name(), "Review");
    assert_eq!(
        workspace_skill_choices(&after)
            .iter()
            .map(|row| (row.name.as_str(), row.off_here, row.user_only))
            .collect::<Vec<_>>(),
        vec![("Deploy", false, false), ("Notes", false, true), ("Review", true, false)]
    );
    // Other workspaces keep the skill.
    h.workspaces.lock().unwrap().insert("two".to_owned(), workspace("two", Some("/trusted/two")));
    assert!(
        model_invocable_skills(&runtime.block_on(h.registry().snapshot("two")).unwrap(), true)
            .iter()
            .any(|skill| skill.name() == "Review")
    );
}
