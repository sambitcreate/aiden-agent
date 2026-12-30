//! port-of: main/services/skills-discovery.test.ts

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use aiden_json::{Value, json};
use aiden_skills::core::{ConfiguredSkill, DiscoveredSkill, SkillSource, WorkspacePermission};
use aiden_skills::discovery::*;
use aiden_skills::registry::*;
use aiden_skills::tool::*;
use async_trait::async_trait;

/// Tests that read or clear the process discovery caches must not interleave with each other.
static CACHE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

fn lock_caches() -> std::sync::MutexGuard<'static, ()> {
    CACHE_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn write_skill(dir: &Path, name: &str, body: &str) {
    let skill_dir = dir.join(name);
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(skill_dir.join("SKILL.md"), body).unwrap();
}

fn temp(prefix: &str) -> tempfile::TempDir {
    tempfile::Builder::new().prefix(prefix).tempdir().unwrap()
}

struct NoHooks;

#[async_trait]
impl SkillDiscoveryTestHooks for NoHooks {}

/// ts: discovers legacy global .agents skills
#[test]
fn discovers_legacy_global_agents_skills() {
    let home = temp("aiden-skills-home-");
    write_skill(
        &home.path().join(".agents"),
        "legacy-global",
        "---\nname: legacy-global\ndescription: Legacy layout skill.\n---\n# Instructions\n",
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let skills = runtime.block_on(discover_skills(None, home.path(), 1.0));
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0].name, "legacy-global");
    assert_eq!(skills[0].source, SkillSource::Global);
}

/// ts: discovers nested global .agents/skills skills
#[test]
fn discovers_nested_global_agents_skills_skills() {
    let home = temp("aiden-skills-home-");
    write_skill(
        &home.path().join(".agents").join("skills"),
        "nested-global",
        "---\nname: nested-global\ndescription: Nested layout skill.\n---\n# Instructions\n",
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let skills = runtime.block_on(discover_skills(None, home.path(), 1.0));
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0].name, "nested-global");
    assert_eq!(skills[0].source, SkillSource::Global);
}

/// ts: discovers global .claude/skills skills
#[test]
fn discovers_global_claude_skills_skills() {
    let home = temp("aiden-skills-home-");
    write_skill(
        &home.path().join(".claude").join("skills"),
        "claude-skill",
        "---\nname: claude-skill\ndescription: Claude layout skill.\n---\n# Instructions\n",
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let skills = runtime.block_on(discover_skills(None, home.path(), 1.0));
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0].name, "claude-skill");
}

/// ts: discovers global .aiden/{skill,skills} skills
#[test]
fn discovers_global_aiden_skill_skills_skills() {
    let home = temp("aiden-skills-home-");
    write_skill(
        &home.path().join(".aiden").join("skill"),
        "aiden-skill-one",
        "---\nname: aiden-skill-one\ndescription: Aiden skill layout.\n---\n# Instructions\n",
    );
    write_skill(
        &home.path().join(".aiden").join("skills"),
        "aiden-skill-two",
        "---\nname: aiden-skill-two\ndescription: Aiden skills layout.\n---\n# Instructions\n",
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let skills = runtime.block_on(discover_skills(None, home.path(), 1.0));
    assert_eq!(skills.len(), 2);
    assert!(skills.iter().any(|skill| skill.name == "aiden-skill-one"));
    assert!(skills.iter().any(|skill| skill.name == "aiden-skill-two"));
}

/// ts: discovers workspace skills
#[test]
fn discovers_workspace_skills() {
    let home = temp("aiden-skills-home-");
    let workspace = temp("aiden-skills-workspace-");
    write_skill(
        &workspace.path().join(".agents").join("skills"),
        "workspace-skill",
        "---\nname: workspace-skill\ndescription: Workspace skill.\n---\n# Instructions\n",
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let skills = runtime.block_on(discover_skills(Some(workspace.path()), home.path(), 1.0));
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0].name, "workspace-skill");
    assert_eq!(skills[0].source, SkillSource::Workspace);
}

/// ts: workspace skills override global skills by name
#[test]
fn workspace_skills_override_global_skills_by_name() {
    let home = temp("aiden-skills-home-");
    let workspace = temp("aiden-skills-workspace-");
    write_skill(
        &home.path().join(".agents").join("skills"),
        "shared",
        "---\nname: shared\ndescription: Global version.\n---\nGlobal instructions\n",
    );
    write_skill(
        &workspace.path().join(".agents").join("skills"),
        "shared",
        "---\nname: shared\ndescription: Workspace version.\n---\nWorkspace instructions\n",
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let skills = runtime.block_on(discover_skills(Some(workspace.path()), home.path(), 1.0));
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0].description, "Workspace version.");
    assert_eq!(skills[0].source, SkillSource::Workspace);
}

/// ts: authoritative discovery retains colliding candidates for registry resolution
#[test]
fn authoritative_discovery_retains_colliding_candidates_for_registry_resolution() {
    let home = temp("aiden-skills-home-");
    let workspace = temp("aiden-skills-workspace-");
    write_skill(&home.path().join(".agents").join("skills"), "shared", "---\nname: shared\n---\nGlobal instructions\n");
    write_skill(
        &workspace.path().join(".agents").join("skills"),
        "shared",
        "---\nname: shared\n---\nWorkspace instructions\n",
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let candidates = runtime.block_on(discover_skill_candidates(Some(workspace.path()), home.path(), &NoHooks));
    let mut sources: Vec<&str> = candidates.iter().map(|skill| skill.source.as_str()).collect();
    sources.sort();
    assert_eq!(sources, vec!["global", "workspace"]);
}

/// ts: native, Claude, and Agents roots retain their documented precedence
#[test]
fn native_claude_and_agents_roots_retain_their_documented_precedence() {
    let home = temp("aiden-skills-home-");
    write_skill(&home.path().join(".agents").join("skills"), "shared", "---\nname: shared\n---\nAgents\n");
    write_skill(&home.path().join(".claude").join("skills"), "shared", "---\nname: shared\n---\nClaude\n");
    write_skill(&home.path().join(".aiden").join("skills"), "shared", "---\nname: shared\n---\nAiden\n");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let legacy = runtime.block_on(discover_skills(None, home.path(), 1.0));
    assert_eq!(legacy[0].instructions, "Aiden");
    let candidates = runtime.block_on(discover_skill_candidates(None, home.path(), &NoHooks));
    assert_eq!(
        candidates.iter().map(|skill| skill.instructions.as_str()).collect::<Vec<_>>(),
        vec!["Aiden", "Claude", "Agents"]
    );
}

/// ts: filesystem discovery enforces an aggregate candidate and traversal budget
#[test]
fn filesystem_discovery_enforces_an_aggregate_candidate_and_traversal_budget() {
    let home = temp("aiden-skills-home-");
    let workspace = temp("aiden-skills-workspace-");
    let root = workspace.path().join(".aiden").join("skills");
    fs::create_dir_all(&root).unwrap();
    write_skill(&home.path().join(".aiden").join("skills"), "global-survivor", "global");
    let total = SKILL_DISCOVERY_LIMITS.candidates_per_source + 25;
    for index in 0..total {
        write_skill(&root, &format!("skill-{index:04}"), &format!("instructions {index}"));
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let candidates = runtime.block_on(discover_skill_candidates(Some(workspace.path()), home.path(), &NoHooks));
    assert_eq!(candidates.len(), SKILL_DISCOVERY_LIMITS.candidates_per_source + 1);
    assert_eq!(candidates.iter().filter(|skill| skill.source == SkillSource::Workspace).count(), 1_000);
    assert!(candidates.iter().any(|skill| skill.name == "global-survivor"));
}

/// ts: skips skills without instructions
#[test]
fn skips_skills_without_instructions() {
    let home = temp("aiden-skills-home-");
    write_skill(&home.path().join(".agents").join("skills"), "empty", "---\nname: empty\n---\n");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    assert_eq!(runtime.block_on(discover_skills(None, home.path(), 1.0)), Vec::new());
}

/// ts: skips an oversized skill without reading beyond the bounded contract
#[test]
fn skips_an_oversized_skill_without_reading_beyond_the_bounded_contract() {
    let home = temp("aiden-skills-home-");
    write_skill(
        &home.path().join(".agents").join("skills"),
        "oversized",
        &format!("---\nname: oversized\n---\n{}", "x".repeat(aiden_skills::INSTRUCTION_BYTES + 1)),
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    assert_eq!(runtime.block_on(discover_skills(None, home.path(), 1.0)), Vec::new());
}

/// ts: rejects skill files and directories that escape through symbolic links
#[cfg(unix)]
#[test]
fn rejects_skill_files_and_directories_that_escape_through_symbolic_links() {
    use std::os::unix::fs::symlink;
    let home = temp("aiden-skills-home-");
    let outside = temp("aiden-skills-outside-");
    let file_target = outside.path().join("private.md");
    fs::write(&file_target, "CANARY_PRIVATE_KEY_MATERIAL").unwrap();
    let file_skill = home.path().join(".agents").join("skills").join("file-link");
    fs::create_dir_all(&file_skill).unwrap();
    symlink(&file_target, file_skill.join("SKILL.md")).unwrap();
    let directory_target = outside.path().join("directory-link");
    write_skill(&directory_target.join("skills"), "nested", "---\nname: escaped\n---\nPRIVATE_DIRECTORY");
    symlink(&directory_target, home.path().join(".claude")).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    assert_eq!(runtime.block_on(discover_skills(None, home.path(), 1.0)), Vec::new());
}

/// ts: rejects an ancestor symlink replacement between validation and open
#[cfg(unix)]
#[test]
fn rejects_an_ancestor_symlink_replacement_between_validation_and_open() {
    use std::os::unix::fs::symlink;
    let home = temp("aiden-skills-home-");
    let outside = temp("aiden-skills-outside-");
    let skills_root = home.path().join(".agents").join("skills");
    let original = skills_root.join("raced");
    let parked = skills_root.join("raced-original");
    write_skill(&skills_root, "raced", "SAFE_INSTRUCTIONS");
    write_skill(outside.path(), "replacement", "CANARY_PRIVATE_INSTRUCTIONS");
    let replaced = Arc::new(AtomicBool::new(false));
    let hook = Hook::default();
    *hook.on_open.lock().unwrap() = Some(Box::new({
        let original = original.clone();
        let parked = parked.clone();
        let replacement = outside.path().join("replacement");
        let replaced = replaced.clone();
        move || {
            if replaced.swap(true, Ordering::SeqCst) {
                return;
            }
            fs::rename(&original, &parked).unwrap();
            symlink(&replacement, &original).unwrap();
        }
    }));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let candidates = runtime.block_on(discover_skill_candidates(None, home.path(), &hook));
    assert!(replaced.load(Ordering::SeqCst));
    assert_eq!(candidates, Vec::new());
}

/// ts: rejects a skill root replacement before its canonical identity is trusted
#[cfg(unix)]
#[test]
fn rejects_a_skill_root_replacement_before_its_canonical_identity_is_trusted() {
    use std::os::unix::fs::symlink;
    let home = temp("aiden-skills-home-");
    let outside = temp("aiden-skills-outside-");
    let root = home.path().join(".agents");
    let parked = home.path().join(".agents-original");
    write_skill(&root.join("skills"), "safe", "SAFE_INSTRUCTIONS");
    write_skill(&outside.path().join("skills"), "escaped", "CANARY_PRIVATE_INSTRUCTIONS");
    let replaced = Arc::new(AtomicBool::new(false));
    let hook = Hook::default();
    *hook.on_root.lock().unwrap() = Some(Box::new({
        let root = root.clone();
        let parked = parked.clone();
        let outside = outside.path().to_path_buf();
        let replaced = replaced.clone();
        move |candidate: &Path| {
            if candidate != root || replaced.swap(true, Ordering::SeqCst) {
                return;
            }
            fs::rename(&root, &parked).unwrap();
            symlink(&outside, &root).unwrap();
        }
    }));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let candidates = runtime.block_on(discover_skill_candidates(None, home.path(), &hook));
    assert!(replaced.load(Ordering::SeqCst));
    assert_eq!(candidates, Vec::new());
}

type RootHook = Box<dyn Fn(&Path) + Send + Sync>;
type OpenHook = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Hook {
    on_root: Mutex<Option<RootHook>>,
    on_open: Mutex<Option<OpenHook>>,
}

#[async_trait]
impl SkillDiscoveryTestHooks for Hook {
    async fn before_skill_root_realpath(&self, root: &Path) {
        let callback = self.on_root.lock().unwrap().take();
        if let Some(callback) = callback {
            callback(root);
        }
    }

    async fn before_skill_file_open(&self, _skill_md: &Path) {
        let callback = self.on_open.lock().unwrap().take();
        if let Some(callback) = callback {
            callback();
        }
    }
}

/// ts: caches repeated discovery for the same roots
#[test]
fn caches_repeated_discovery_for_the_same_roots() {
    let _gate = lock_caches();
    invalidate_skill_discovery_cache();
    let home = temp("aiden-skills-home-");
    write_skill(
        &home.path().join(".agents").join("skills"),
        "first",
        "---\nname: first\ndescription: First skill.\n---\n# Instructions\n",
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let initial = runtime.block_on(discover_skills(None, home.path(), 1.0));
    assert_eq!(initial.len(), 1);
    write_skill(
        &home.path().join(".agents").join("skills"),
        "second",
        "---\nname: second\ndescription: Second skill.\n---\n# Instructions\n",
    );
    let cached = runtime.block_on(discover_skills(None, home.path(), 1.0));
    assert_eq!(cached.len(), 1);
    assert_eq!(cached[0].name, "first");
    invalidate_skill_discovery_cache();
}

/// ts: returns empty array when no skill directories exist
#[test]
fn returns_empty_array_when_no_skill_directories_exist() {
    let home = temp("aiden-skills-home-");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    assert_eq!(runtime.block_on(discover_skills(None, home.path(), 1.0)), Vec::new());
}

/// ts: YAML skill metadata reaches the catalog and tools without losing multiline descriptions
#[test]
fn yaml_skill_metadata_reaches_the_catalog_and_tools_without_losing_multiline_descriptions() {
    let home = temp("aiden-skills-yaml-");
    let fixtures = [
        (
            "folded",
            "name: folded\ndescription: >-\n  Review code changes\n  and explain actionable findings.",
            "Review code changes and explain actionable findings.",
        ),
        (
            "literal",
            "name: literal\ndescription: |\n  Find matching files.\n  Explain why each file matters.",
            "Find matching files. Explain why each file matters.",
        ),
        (
            "quoted",
            "name: 'quoted' # a comment\ndescription: \"Explain \\\"quoted\\\" text: # literally.\"",
            "Explain \"quoted\" text: # literally.",
        ),
        (
            "nested",
            "name: nested\ndescription: Top-level description.\nmetadata:\n  name: wrong-name\n  description: Wrong description.",
            "Top-level description.",
        ),
        (
            "single-quoted",
            "name: single-quoted\ndescription: 'Explain the author''s intent.'",
            "Explain the author's intent.",
        ),
    ];
    for (directory, metadata, _) in fixtures {
        write_skill(
            &home.path().join(".aiden").join("skills"),
            directory,
            &format!(
                "\u{feff}---\r\n{}\r\n---\r\n# Instructions\r\n\r\nKeep this body.\r\n",
                metadata.replace('\n', "\r\n")
            ),
        );
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let candidates = runtime.block_on(discover_skill_candidates(None, home.path(), &NoHooks));
    let deps = Arc::new(StaticDeps { candidates: candidates.clone(), workspace: None });
    let registry = SkillRegistry::new(deps).unwrap();
    let snapshot = runtime
        .block_on(registry.snapshot_resolved(RegistryWorkspace::new("workspace", WorkspacePermission::Ask)))
        .unwrap();
    let tools = build_skill_tools(&snapshot, true, Arc::new(AlwaysEnabled));
    assert_eq!(snapshot.available.len(), fixtures.len());
    for (directory, _, description) in fixtures {
        let skill = snapshot.available.iter().find(|entry| entry.name() == directory).expect(directory);
        assert_eq!(skill.description(), description);
        assert_eq!(skill.instructions(), "# Instructions\r\n\r\nKeep this body.");
        assert_eq!(
            snapshot.catalog.iter().find(|entry| entry.name == directory).map(|entry| entry.description.as_str()),
            Some(description)
        );
        let args = json!({ "name": directory }).as_object().unwrap().clone();
        let result = runtime
            .block_on(tools[0].execute(
                "load",
                args,
                aiden_agent_core::CancelSignal::new(),
                aiden_agent_core::ToolUpdates::new(),
            ))
            .unwrap();
        assert!(result.first_text().unwrap().contains("Keep this body"));
        assert!(format_available_skills(&snapshot, None, true).unwrap().contains(description));
    }
}

struct StaticDeps {
    candidates: Vec<DiscoveredSkill>,
    workspace: Option<RegistryWorkspace>,
}

#[async_trait]
impl SkillRegistryDependencies for StaticDeps {
    async fn get_workspace(&self, id: &str) -> Option<RegistryWorkspace> {
        self.workspace.as_ref().filter(|workspace| workspace.id == id).cloned()
    }

    async fn list_configured(&self) -> Vec<ConfiguredSkill> {
        Vec::new()
    }

    async fn discover(&self, _workspace_root: Option<&str>) -> Vec<DiscoveredSkill> {
        self.candidates.clone()
    }

    fn now(&self) -> f64 {
        1.0
    }

    fn invocation_key(&self) -> &[u8] {
        &[19; 32]
    }
}

/// ts: malformed or non-string YAML metadata does not admit a skill or hide valid neighbors
#[test]
fn malformed_or_non_string_yaml_metadata_does_not_admit_a_skill_or_hide_valid_neighbors() {
    let home = temp("aiden-skills-yaml-invalid-");
    let invalid = [
        "name: [unterminated",
        "name: duplicate\nname: other",
        "&key name: first\n? *key\n: second",
        "&key description: First description.\n? *key\n: Second description.",
        "metadata: &key name\n? *key\n: alias-only-name",
        "? [name]\n: complex-key-name",
        "- name: sequence-root",
        "scalar-root",
        "name: 42",
        "description: false",
        "name: { nested: value }",
        "description: [first, second]",
        "name: !!unknown tagged",
        "metadata: &identity alias-name\nname: *identity",
        "metadata: &loop [*loop]\ndescription: *loop",
        // Added in v0.75.0, which reads an unquoted colon as text only in plain values.
        "name: !!unknown a: b",
        "name: duplicate\nname: duplicate\ndescription: Use when: x",
        "description: { nested: value: extra }",
        "description: [first: second]",
        "description: - item: value",
        "description: ? key: value",
        "description: : value",
        "description: ] foo: bar",
        "description: } foo: bar",
        "description: , foo: bar",
        "description: 1.5",
        "description: -2e3",
        "description: 0x1F",
    ];
    for (index, metadata) in invalid.iter().enumerate() {
        write_skill(
            &home.path().join(".aiden").join("skills"),
            &format!("a-invalid-{index}"),
            &format!("---\n{metadata}\n---\nInstructions"),
        );
    }
    write_skill(&home.path().join(".aiden").join("skills"), "z-valid", "---\nname: valid\n---\nValid instructions");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let skills = runtime.block_on(discover_skill_candidates(None, home.path(), &NoHooks));
    assert_eq!(skills.iter().map(|skill| skill.name.as_str()).collect::<Vec<_>>(), vec!["valid"]);
}

/// rust-only: v0.75.0 "unquoted colons in top-level plain scalars are recovered in memory for LF and CRLF files"
#[test]
fn unquoted_colons_in_top_level_plain_scalars_are_text_in_lf_and_crlf_files() {
    let home = temp("aiden-skills-unquoted-colon-");
    let root = home.path().join(".aiden").join("skills");
    let fixtures = [
        (
            "---\nname: lf-colon-space\ndescription: Use when: reviewing pull requests\n---\nInstructions.\n",
            "lf-colon-space",
            "Use when: reviewing pull requests",
        ),
        (
            "\u{feff}---\r\nname: crlf-colon-space\r\ndescription: Use when: debugging: prod issues\r\n---\r\nInstructions.\r\n",
            "crlf-colon-space",
            "Use when: debugging: prod issues",
        ),
        ("---\nname: trailing-colon\ndescription: Use when:\n---\nInstructions.\n", "trailing-colon", "Use when:"),
        (
            "---\r\nname: embedded-quotes\r\ndescription: Explain \"strict\" mode when: enabled\r\n---\r\nInstructions.\r\n",
            "embedded-quotes",
            "Explain \"strict\" mode when: enabled",
        ),
        (
            "---\nname: inline-comments # note: keep short\ndescription: Use when: writing C# code # internal: note\ndisable-model-invocation: true # see: docs\n---\nInstructions.\n",
            "inline-comments",
            "Use when: writing C# code",
        ),
        // Text that begins with a digit, and dates and times: YAML 1.2 has no such numbers.
        ("---\nname: colon\ndescription: 3D: make models\n---\nInstructions.", "colon", "3D: make models"),
        ("---\nname: dash\ndescription: 2-step helper\n---\nInstructions.", "dash", "2-step helper"),
        ("---\nname: 2026-01-01\ndescription: 12:30\n---\nInstructions.", "2026-01-01", "12:30"),
        ("---\nname: infinity\ndescription: nan\n---\nInstructions.", "infinity", "nan"),
    ];
    for (content, name, _) in &fixtures {
        write_skill(&root, name, content);
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let skills = runtime.block_on(discover_skill_candidates(None, home.path(), &NoHooks));
    assert_eq!(skills.len(), fixtures.len());
    for (_, name, description) in fixtures {
        let skill = skills.iter().find(|skill| skill.name == name).expect(name);
        assert_eq!((skill.description.as_str(), skill.instructions.as_str()), (description, "Instructions."), "{name}");
        assert_eq!(skill.model_invocable, Some(name != "inline-comments"), "{name}");
    }
}

/// ts: nested skill names cannot shadow a separately authored skill
#[test]
fn nested_skill_names_cannot_shadow_a_separately_authored_skill() {
    let home = temp("aiden-skills-yaml-identity-");
    let root = home.path().join(".aiden").join("skills");
    write_skill(&root, "a-first", "---\nname: first\nmetadata:\n  name: target\n---\nFirst instructions");
    write_skill(&root, "z-target", "---\nname: target\n---\nTarget instructions");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let skills = runtime.block_on(discover_skills(None, home.path(), 1.0));
    assert_eq!(skills.len(), 2);
    assert_eq!(
        skills.iter().find(|skill| skill.name == "target").map(|skill| skill.instructions.as_str()),
        Some("Target instructions")
    );
}

/// ts: YAML parsing preserves legacy bodies, folder fallback, and description-only skills
#[test]
fn yaml_parsing_preserves_legacy_bodies_folder_fallback_and_description_only_skills() {
    let home = temp("aiden-skills-yaml-fallback-");
    let root = home.path().join(".aiden").join("skills");
    let fixtures = [
        (
            "plain",
            "# Plain instructions\n\n---\nKeep the separator.",
            "",
            "# Plain instructions\n\n---\nKeep the separator.",
        ),
        ("empty", "---\n---\nEmpty metadata body.", "", "Empty metadata body."),
        (
            "nested-only",
            "---\nmetadata:\n  name: nested-name\n  description: Nested metadata.\n---\nFolder identity body.",
            "",
            "Folder identity body.",
        ),
        (
            "description-only",
            "---\ndescription: >\n  Use this description\n  as instructions.\n---",
            "Use this description as instructions.",
            "Use this description as instructions.",
        ),
        (
            "ignored-alias",
            "---\nmetadata: &loop [*loop]\n---\nIgnore unrelated aliases.",
            "",
            "Ignore unrelated aliases.",
        ),
        (
            "anchored-key",
            "---\n&key name: anchored-key\nmetadata: *key\n---\nAnchored scalar identity.",
            "",
            "Anchored scalar identity.",
        ),
    ];
    for (name, content, _, _) in fixtures {
        write_skill(&root, name, content);
    }
    write_skill(&root, "unclosed", "---\nname: unclosed\nNo closing delimiter.");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let skills = runtime.block_on(discover_skill_candidates(None, home.path(), &NoHooks));
    assert_eq!(skills.len(), fixtures.len());
    for (name, _, description, instructions) in fixtures {
        let skill = skills.iter().find(|entry| entry.name == name).expect(name);
        assert_eq!(skill.description, description);
        assert_eq!(skill.instructions, instructions);
    }
}

/// ts: fresh skill resolution rejects selections after YAML description edits or parse errors
#[test]
fn fresh_skill_resolution_rejects_selections_after_yaml_description_edits_or_parse_errors() {
    let home = temp("aiden-skills-yaml-reload-");
    let root = home.path().join(".aiden").join("skills");
    write_skill(&root, "review", "---\nname: review\ndescription: >\n  Review the first draft.\n---\nInstructions");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let registry = SkillRegistry::new(Arc::new(ScanDeps {
        home: home.path().to_path_buf(),
        workspace: RegistryWorkspace::new("workspace", WorkspacePermission::Ask),
    }))
    .unwrap();
    let initial = runtime.block_on(registry.snapshot("workspace")).unwrap().available[0].clone();
    write_skill(&root, "review", "---\nname: review\ndescription: >\n  Review the second draft.\n---\nInstructions");
    assert_eq!(
        runtime.block_on(registry.resolve_fresh("workspace", &initial.invocation_id)).unwrap_err().code,
        aiden_shared::skill_provenance::SkillInvocationErrorCode::InvalidReference
    );
    registry.invalidate(None);
    let updated = runtime.block_on(registry.snapshot("workspace")).unwrap().available[0].clone();
    assert_eq!(updated.description(), "Review the second draft.");
    assert_ne!(updated.invocation_id, initial.invocation_id);
    write_skill(&root, "review", "---\nname: [broken\n---\nInstructions");
    assert_eq!(
        runtime.block_on(registry.resolve_fresh("workspace", &updated.invocation_id)).unwrap_err().code,
        aiden_shared::skill_provenance::SkillInvocationErrorCode::InvalidReference
    );
}

struct ScanDeps {
    home: PathBuf,
    workspace: RegistryWorkspace,
}

#[async_trait]
impl SkillRegistryDependencies for ScanDeps {
    async fn get_workspace(&self, id: &str) -> Option<RegistryWorkspace> {
        (self.workspace.id == id).then(|| self.workspace.clone())
    }

    async fn list_configured(&self) -> Vec<ConfiguredSkill> {
        Vec::new()
    }

    async fn discover(&self, workspace_root: Option<&str>) -> Vec<DiscoveredSkill> {
        discover_skill_candidates(workspace_root.map(Path::new), &self.home, &NoHooks).await
    }

    fn now(&self) -> f64 {
        1.0
    }

    fn invocation_key(&self) -> &[u8] {
        &[19; 32]
    }
}

/// ts: strict invocation booleans default to both and isolate malformed policies
#[test]
fn strict_invocation_booleans_default_to_both_and_isolate_malformed_policies() {
    let home = temp("aiden-skill-policy-");
    let root = home.path().join(".agents").join("skills");
    let cases = [
        ("legacy", "", true, true),
        ("user", "disable-model-invocation: true", false, true),
        ("model", "user-invocable: false", true, false),
        ("neither", "disable-model-invocation: true\nuser-invocable: false", false, false),
        ("both", "disable-model-invocation: false\nuser-invocable: true", true, true),
    ];
    for (name, metadata, _, _) in cases {
        write_skill(&root, name, &format!("---\nname: {name}\n{metadata}\n---\nInstructions"));
    }
    let invalid = [
        "disable-model-invocation: \"true\"",
        "user-invocable: \"false\"",
        "user-invocable: null",
        "user-invocable: [false]",
        "user-invocable: false\nuser-invocable: true",
        "flag: &flag false\nuser-invocable: *flag",
    ];
    for (index, metadata) in invalid.iter().enumerate() {
        write_skill(&root, &format!("invalid-{index}"), &format!("---\n{metadata}\n---\nInstructions"));
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let skills = runtime.block_on(discover_skill_candidates(None, home.path(), &NoHooks));
    assert_eq!(skills.len(), cases.len());
    for (name, _, model_invocable, user_invocable) in cases {
        let skill = skills.iter().find(|candidate| candidate.name == name).expect(name);
        assert_eq!(skill.model_invocable, Some(model_invocable), "{name}");
        assert_eq!(skill.user_invocable, Some(user_invocable), "{name}");
    }
}

fn install_plugin(
    home: &Path,
    key: &str,
    skills: &[(&str, &str)],
    manifest: Option<Value>,
    scope: Option<&str>,
    project_path: Option<&Path>,
) -> PathBuf {
    let root = home.join("installed").join(key.replace('@', "-"));
    for (name, content) in skills {
        write_skill(&root.join("skills"), name, content);
    }
    if let Some(manifest) = manifest {
        fs::create_dir_all(root.join(".claude-plugin")).unwrap();
        fs::write(root.join(".claude-plugin").join("plugin.json"), aiden_json::to_string(&manifest)).unwrap();
    }
    let inventory_path = home.join(".claude").join("plugins").join("installed_plugins.json");
    fs::create_dir_all(inventory_path.parent().unwrap()).unwrap();
    let mut inventory = fs::read_to_string(&inventory_path)
        .ok()
        .and_then(|text| aiden_json::parse(&text).ok())
        .unwrap_or_else(|| json!({ "plugins": {} }));
    let entry = json!({
        "scope": scope.unwrap_or("user"),
        "installPath": root.to_string_lossy(),
        "projectPath": project_path.map(|path| path.to_string_lossy().into_owned()),
    });
    inventory.as_object_mut().unwrap().get_mut("plugins").unwrap().as_object_mut().unwrap().insert(key, json!([entry]));
    fs::write(&inventory_path, aiden_json::to_string(&inventory)).unwrap();
    root
}

fn enable_plugins(base: &Path, enabled: Value, local: bool) {
    let file = base.join(".claude").join(if local { "settings.local.json" } else { "settings.json" });
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, aiden_json::to_string(&json!({ "enabledPlugins": enabled }))).unwrap();
}

/// ts: enabled installed plugin skills reach the authoritative catalog with namespace and invocation policies
#[test]
fn enabled_installed_plugin_skills_reach_the_authoritative_catalog_with_namespace_and_invocation_policies() {
    let home = temp("aiden-plugins-");
    let root = install_plugin(
        home.path(),
        "review@shop",
        &[
            (
                "review",
                "---\nname: audit\ndescription: Review code.\ndisable-model-invocation: true\n---\nReview carefully.",
            ),
            ("hidden", "---\nuser-invocable: false\n---\nAutomatic only."),
            ("blank", "---\nname: \" \"\n---\nBlank identity."),
        ],
        Some(json!({ "name": "engineering" })),
        None,
        None,
    );
    install_plugin(home.path(), "disabled@shop", &[("review", "Disabled instructions.")], None, None, None);
    install_plugin(home.path(), "unconfigured@shop", &[("review", "Unconfigured instructions.")], None, None, None);
    enable_plugins(home.path(), json!({ "review@shop": true, "disabled@shop": false }), false);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let candidates = runtime.block_on(discover_skill_candidates(None, home.path(), &NoHooks));
    assert_eq!(
        candidates.iter().map(|skill| (skill.name.as_str(), skill.source.as_str())).collect::<Vec<_>>(),
        vec![("engineering:hidden", "global"), ("engineering:audit", "global")]
    );
    let audit = candidates.iter().find(|skill| skill.name == "engineering:audit").unwrap();
    assert_eq!(audit.instructions, "Review carefully.");
    assert_eq!(audit.model_invocable, Some(false));
    assert_eq!(candidates.iter().find(|skill| skill.name == "engineering:hidden").unwrap().user_invocable, Some(false));
    assert_eq!(
        audit.path,
        fs::canonicalize(root.join("skills").join("review").join("SKILL.md")).unwrap().to_string_lossy().into_owned()
    );
    let deps = Arc::new(StaticDeps { candidates, workspace: None });
    let registry = SkillRegistry::new(deps).unwrap();
    let snapshot =
        runtime.block_on(registry.snapshot_resolved(RegistryWorkspace::new("w", WorkspacePermission::None))).unwrap();
    assert_eq!(snapshot.catalog.iter().map(|skill| skill.name.as_str()).collect::<Vec<_>>(), vec!["engineering:audit"]);
}

/// ts: project plugin enablement and installed scope stay workspace-bound and require workspace access
#[test]
fn project_plugin_enablement_and_installed_scope_stay_workspace_bound_and_require_workspace_access() {
    let home = temp("aiden-plugins-scope-");
    let workspace = home.path().join("project");
    let other = home.path().join("other");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&other).unwrap();
    install_plugin(
        home.path(),
        "project@shop",
        &[("review", "Project instructions.")],
        None,
        Some("project"),
        Some(&workspace),
    );
    install_plugin(home.path(), "user@shop", &[("review", "User instructions.")], None, None, None);
    enable_plugins(home.path(), json!({ "project@shop": true, "user@shop": true }), false);
    enable_plugins(&workspace, json!({ "user@shop": false }), false);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    assert_eq!(
        runtime
            .block_on(discover_skill_candidates(Some(&workspace), home.path(), &NoHooks))
            .iter()
            .map(|skill| (skill.name.as_str(), skill.source.as_str()))
            .collect::<Vec<_>>(),
        vec![("project:review", "workspace")]
    );
    assert_eq!(
        runtime
            .block_on(discover_skill_candidates(Some(&other), home.path(), &NoHooks))
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>(),
        vec!["user:review"]
    );
    enable_plugins(&workspace, json!({ "user@shop": true }), true);
    let candidates = runtime.block_on(discover_skill_candidates(Some(&workspace), home.path(), &NoHooks));
    assert_eq!(
        candidates.iter().map(|skill| skill.source.as_str()).collect::<Vec<_>>(),
        vec!["workspace", "workspace"]
    );
    let deps = Arc::new(StaticDeps {
        candidates,
        workspace: Some(RegistryWorkspace {
            folder_path: Some(workspace.to_string_lossy().into_owned()),
            ..RegistryWorkspace::new("w", WorkspacePermission::None)
        }),
    });
    let registry = SkillRegistry::new(deps).unwrap();
    let snapshot = runtime.block_on(registry.snapshot("w")).unwrap();
    assert_eq!(snapshot.available.len(), 0);
    assert_eq!(snapshot.catalog.len(), 2);
    assert!(snapshot.catalog.iter().all(|skill| !skill.available));
}

/// ts: manifest collections and root skills use bounded plugin containment and preserve authored overrides
#[test]
fn manifest_collections_and_root_skills_use_bounded_plugin_containment_and_preserve_authored_overrides() {
    let home = temp("aiden-plugins-paths-");
    let root = install_plugin(
        home.path(),
        "tools@shop",
        &[("normal", "Normal body.")],
        Some(json!({ "skills": ["./extra", "./linked", "../../outside", "/tmp", "./extra/SKILL.md"] })),
        None,
        None,
    );
    fs::create_dir_all(root.join("extra")).unwrap();
    fs::write(root.join("extra").join("SKILL.md"), "---\nname: custom\n---\nCustom body.").unwrap();
    fs::write(root.join("SKILL.md"), "---\nname: root\n---\nRoot body.").unwrap();
    // The standard collection holds `<name>/SKILL.md` skills; a SKILL.md at its top is not one.
    fs::write(root.join("skills").join("SKILL.md"), "---\nname: collection\n---\nCollection readme.").unwrap();
    let outside = home.path().join("outside");
    write_skill(&outside, "escaped", "Escaped body.");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, root.join("linked")).unwrap();
    enable_plugins(home.path(), json!({ "tools@shop": true }), false);
    write_skill(&home.path().join(".aiden").join("skills"), "override", "---\nname: tools:normal\n---\nUser override.");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let skills = runtime.block_on(discover_skills(None, home.path(), 1.0));
    let mut names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
    names.sort();
    assert_eq!(names, vec!["tools:custom", "tools:normal", "tools:root"]);
    assert_eq!(
        skills.iter().find(|skill| skill.name == "tools:normal").map(|skill| skill.instructions.as_str()),
        Some("User override.")
    );
    let candidates = runtime.block_on(discover_skill_candidates(None, home.path(), &NoHooks));
    assert_eq!(candidates.iter().filter(|skill| skill.name == "tools:custom").count(), 1);
    write_skill(&root, "audit", "Root collection audit instructions.");
    assert!(
        !runtime
            .block_on(discover_skill_candidates(None, home.path(), &NoHooks))
            .iter()
            .any(|skill| skill.name == "tools:audit"),
        "the implicit root fallback must remain direct-only"
    );
    for collection in [".", "./"] {
        fs::write(
            root.join(".claude-plugin").join("plugin.json"),
            aiden_json::to_string(&json!({ "skills": collection })),
        )
        .unwrap();
        let declared = runtime.block_on(discover_skill_candidates(None, home.path(), &NoHooks));
        assert_eq!(
            declared.iter().find(|skill| skill.name == "tools:audit").map(|skill| skill.instructions.as_str()),
            Some("Root collection audit instructions.")
        );
        assert_eq!(declared.iter().filter(|skill| skill.name == "tools:custom").count(), 1);
        assert!(!declared.iter().any(|skill| skill.name == "tools:escaped"));
    }
    // A manifest that names one SKILL.md gets that skill, not every skill nested beside it.
    write_skill(&root.join("extra"), "stray", "Undeclared nested body.");
    fs::write(
        root.join(".claude-plugin").join("plugin.json"),
        aiden_json::to_string(&json!({ "skills": "./extra/SKILL.md" })),
    )
    .unwrap();
    let single = runtime.block_on(discover_skill_candidates(None, home.path(), &NoHooks));
    assert_eq!(single.iter().filter(|skill| skill.name == "tools:custom").count(), 1);
    assert!(
        !single.iter().any(|skill| skill.name == "tools:stray"),
        "a declared SKILL.md does not import its folder's nested skills"
    );
}

/// ts: malformed plugin metadata and nonboolean enablement fail closed without hiding ordinary skills
#[test]
fn malformed_plugin_metadata_and_nonboolean_enablement_fail_closed_without_hiding_ordinary_skills() {
    let home = temp("aiden-plugins-invalid-");
    write_skill(&home.path().join(".claude").join("skills"), "ordinary", "Ordinary body.");
    install_plugin(home.path(), "plugin@shop", &[("review", "Plugin body.")], None, None, None);
    enable_plugins(home.path(), json!({ "plugin@shop": ["^1.0.0"] }), false);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    assert_eq!(
        runtime
            .block_on(discover_skill_candidates(None, home.path(), &NoHooks))
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>(),
        vec!["ordinary"]
    );
    enable_plugins(home.path(), json!({ "plugin@shop": true }), false);
    let mut names: Vec<String> = runtime
        .block_on(discover_skill_candidates(None, home.path(), &NoHooks))
        .iter()
        .map(|skill| skill.name.clone())
        .collect();
    names.sort();
    assert_eq!(names, vec!["ordinary", "plugin:review"]);
    // "unsafe:" plus 75 characters is past the 80-character name limit, so the skill is left out.
    install_plugin(
        home.path(),
        "unsafe@shop",
        &[("review", &format!("---\nname: {}\n---\nOverlong name.", "x".repeat(75)))],
        None,
        None,
        None,
    );
    enable_plugins(home.path(), json!({ "plugin@shop": true, "unsafe@shop": true }), false);
    let mut names: Vec<String> = runtime
        .block_on(discover_skill_candidates(None, home.path(), &NoHooks))
        .iter()
        .map(|skill| skill.name.clone())
        .collect();
    names.sort();
    assert_eq!(names, vec!["ordinary", "plugin:review"]);
    fs::write(home.path().join(".claude").join("plugins").join("installed_plugins.json"), "{").unwrap();
    assert_eq!(
        runtime
            .block_on(discover_skill_candidates(None, home.path(), &NoHooks))
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>(),
        vec!["ordinary"]
    );
}

/// ts: discoverSkillCandidatesWithCachedGlobals reuses global skills across worktrees while scanning each workspace fresh
#[test]
fn discover_skill_candidates_with_cached_globals_reuses_global_skills_across_worktrees_while_scanning_each_workspace_fresh()
 {
    let _gate = lock_caches();
    let root = temp("aiden-skills-global-cache-");
    let home = root.path().join("home");
    let ws1 = root.path().join("ws1");
    let ws2 = root.path().join("ws2");
    write_skill(&home.join(".claude").join("skills"), "global-one", "Global instructions.");
    write_skill(&ws1.join(".claude").join("skills"), "ws-one", "Workspace 1.");
    write_skill(&ws2.join(".claude").join("skills"), "ws-two", "Workspace 2.");
    invalidate_skill_discovery_cache();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let first = runtime.block_on(discover_skill_candidates_with_cached_globals(Some(&ws1), &home, 1.0));
    assert_eq!(first.iter().map(|skill| skill.name.as_str()).collect::<Vec<_>>(), vec!["ws-one", "global-one"]);
    write_skill(&home.join(".claude").join("skills"), "global-two", "Global 2.");
    let second = runtime.block_on(discover_skill_candidates_with_cached_globals(Some(&ws2), &home, 2.0));
    assert_eq!(second.iter().map(|skill| skill.name.as_str()).collect::<Vec<_>>(), vec!["ws-two", "global-one"]);
    let uncached = runtime.block_on(discover_skill_candidates(Some(&ws2), &home, &NoHooks));
    let mut names: Vec<&str> = uncached.iter().map(|skill| skill.name.as_str()).collect();
    names.sort();
    assert_eq!(names, vec!["global-one", "global-two", "ws-two"]);
    invalidate_skill_discovery_cache();
    let refreshed = runtime.block_on(discover_skill_candidates_with_cached_globals(Some(&ws2), &home, 2.0));
    let mut names: Vec<&str> = refreshed.iter().map(|skill| skill.name.as_str()).collect();
    names.sort();
    assert_eq!(names, vec!["global-one", "global-two", "ws-two"]);
    invalidate_skill_discovery_cache();
}

/// rust-only: main reads the frontmatter with the `yaml` library (skills-discovery.ts:85); these are
/// its answers (2.9.0, main's options) for names and descriptions that go on over several lines.
#[test]
fn names_and_descriptions_over_several_lines_read_as_mains_yaml_library_reads_them() {
    let read = [
        ("description:\n  \"Solve x\n  and y\"\n", "Solve x and y"),
        ("description:\n  Solve x\n  and y\n", "Solve x and y"),
        ("description: first words\n  second words\n", "first words second words"),
        ("description: \"first\n  second\"\n", "first second"),
        ("description: 'it''s\n  here'\n", "it's here"),
        ("description: # why\n\n  # more\n  text # end\n", "text"),
        ("description: a\n\n  b\n\n\n  c\nname: z\n", "a b c"),
        ("description: \"a \\\n   b\\n\n\n  c\\u2014d \\ud83d\\ude00\"\n", "a b c\u{2014}d \u{1f600}"),
        ("description: a\n  - b [c] {d} \"e\"\n", "a - b [c] {d} \"e\""),
        ("description: https://a.b\n  c:d\n", "https://a.b c:d"),
        ("description: |  # note\n  a\n  b\n", "a b"),
        ("description:\n  >-\n  a\n  b\n", "a b"),
        ("tools:\n- Read\n- Write\ndescription: a\n", "a"),
        ("tools: [Read, # it\n  \"Write\"]\ndescription: a\n", "a"),
        ("description: a\r\n  b\r\n", "a b"),
    ];
    for (text, description) in read {
        let parsed = parse_skill_md(&format!("---\n{text}---\nBody")).unwrap_or_else(|| panic!("refused: {text:?}"));
        assert_eq!(parsed.frontmatter.description.as_deref(), Some(description), "{text:?}");
    }
    // Only a description becomes one line; a name keeps the line break that an empty line stands for.
    let name = parse_skill_md("---\nname: \"b\n\n  c\"\n---\nBody").expect("a skill").frontmatter.name;
    assert_eq!(name.as_deref(), Some("b\nc"));

    let refused = [
        "description: a\n  b: c\n",
        "description: Use when: a\n  b\n",
        "description:\n  a: b\n",
        "description:\n  - a\n",
        "description:\n  a\n  b:\n",
        "description: \"a\"\n  b\n",
        "description: a # c\n  b\n",
        "description: \"a\nb\"\n",
        "description: \"a\n  b\n",
        "description: a\n\tb\n",
        "description: \"\\q\"\n",
        "description:\n  true\n",
        "description:\nname: a\n",
        "description: [a,\nb]\n",
        "description: *a\n  b\n",
    ];
    for text in refused {
        assert_eq!(parse_skill_md(&format!("---\n{text}---\nBody")), None, "{text:?}");
    }
}
