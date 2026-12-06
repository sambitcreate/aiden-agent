//! port-of: main/services/skill-registry-core.test.ts

use aiden_json::Value;
use aiden_shared::skill_provenance::SkillInvocationErrorCode;
use aiden_skills::core::*;
use regex::Regex;

fn candidate(stable_id: &str, source: SkillSource, enabled: bool, name: &str) -> SkillRegistryCandidate {
    SkillRegistryCandidate::new(stable_id, name, "Review changes", "Do the work", source, enabled)
}

fn context(workspace_id: &str, registry_revision: &str) -> SkillCatalogProjectionContext {
    SkillCatalogProjectionContext {
        workspace_id: workspace_id.to_owned(),
        registry_revision: registry_revision.to_owned(),
        invocation_key: vec![7; 32],
    }
}

fn default_context() -> SkillCatalogProjectionContext {
    context("workspace-1", "revision-1")
}

/// ts: configured, workspace, and global collisions use one deterministic precedence
#[test]
fn configured_workspace_and_global_collisions_use_one_deterministic_precedence() {
    let resolved = resolve_skill_candidates(&[
        candidate("global-z", SkillSource::Global, true, "Review"),
        candidate("workspace-z", SkillSource::Workspace, true, "Review"),
        candidate("configured-z", SkillSource::Configured, true, "Review"),
    ]);
    assert_eq!(
        resolved.iter().find(|entry| entry.available).map(|e| e.candidate.stable_id.as_str()),
        Some("configured-z")
    );
    let reason = resolved
        .iter()
        .find(|entry| entry.candidate.stable_id == "workspace-z")
        .and_then(|entry| entry.unavailable_reason.clone())
        .unwrap_or_default();
    assert!(Regex::new("configured").unwrap().is_match(&reason));
}

/// ts: same-source collisions are stable and duplicate internal identities fail closed
#[test]
fn same_source_collisions_are_stable_and_duplicate_internal_identities_fail_closed() {
    let resolved = resolve_skill_candidates(&[
        candidate("configured-z", SkillSource::Configured, true, "Review"),
        candidate("configured-a", SkillSource::Configured, true, "Review"),
        candidate("configured-0", SkillSource::Configured, false, "Review"),
        candidate("duplicate", SkillSource::Configured, true, "Review"),
        candidate("duplicate", SkillSource::Global, true, "Review"),
    ]);
    assert_eq!(
        resolved.iter().find(|entry| entry.available).map(|e| e.candidate.stable_id.as_str()),
        Some("configured-a")
    );
    assert_eq!(resolved.iter().filter(|entry| entry.candidate.stable_id == "duplicate" && entry.available).count(), 0);
    let reason = resolved
        .iter()
        .find(|entry| entry.candidate.stable_id == "configured-0")
        .and_then(|entry| entry.unavailable_reason.clone())
        .unwrap_or_default();
    assert!(Regex::new("Disabled").unwrap().is_match(&reason));
}

/// ts: collision identity is Unicode-normalized and locale independent
#[test]
fn collision_identity_is_unicode_normalized_and_locale_independent() {
    assert_eq!(canonical_skill_identity("ＲＥＶＩＥＷ").unwrap(), "review");
    assert_eq!(canonical_skill_identity("e\u{301}").unwrap(), canonical_skill_identity("é").unwrap());
    assert_eq!(canonical_skill_identity("I").unwrap(), "i");
    assert_eq!(
        canonical_skill_identity("review\u{202e}secret").unwrap_err().code,
        SkillInvocationErrorCode::InvalidReference
    );
    let resolved = resolve_skill_candidates(&[
        candidate("one", SkillSource::Workspace, true, "e\u{301}"),
        candidate("two", SkillSource::Global, true, "é"),
    ]);
    assert_eq!(resolved.iter().filter(|entry| entry.available).count(), 1);
}

/// ts: non-ASCII skill names receive distinct stable model tool keys
#[test]
fn non_ascii_skill_names_receive_distinct_stable_model_tool_keys() {
    let first = skill_tool_key(&candidate("workspace:one", SkillSource::Workspace, true, "审查"));
    let second = skill_tool_key(&candidate("workspace:two", SkillSource::Workspace, true, "测试"));
    assert!(Regex::new(r"^skill_unnamed_[a-f0-9]{12}$").unwrap().is_match(&first), "{first}");
    assert_ne!(first, second);
}

/// ts: oversized instructions fail closed
#[test]
fn oversized_instructions_fail_closed() {
    let mut huge = candidate("huge", SkillSource::Configured, true, "Review");
    huge.instructions = "x".repeat(INSTRUCTION_BYTES + 1);
    let resolved = resolve_skill_candidates(&[huge]);
    assert_eq!(resolved[0].available, false);
    assert!(Regex::new("safety limit").unwrap().is_match(resolved[0].unavailable_reason.as_deref().unwrap_or("")));
}

/// ts: unsafe or oversized descriptions fail closed for every registry consumer
#[test]
fn unsafe_or_oversized_descriptions_fail_closed_for_every_registry_consumer() {
    for description in ["review\u{61c}".to_owned(), "x".repeat(SAFE_DESCRIPTION_CHARACTERS + 1)] {
        let mut bad = candidate("bad", SkillSource::Configured, true, "Review");
        bad.description = description;
        let resolved = resolve_skill_candidates(&[bad]);
        assert_eq!(resolved[0].available, false);
        assert_eq!(project_skill_catalog(&resolved, &default_context())[0].available, false);
    }
}

/// ts: opaque invocation IDs bind workspace, revision, source, and stable identity
#[test]
fn opaque_invocation_ids_bind_workspace_revision_source_and_stable_identity() {
    let item = candidate("configured-a", SkillSource::Configured, true, "Review");
    let first = mint_skill_invocation_id(&default_context(), &item).unwrap();
    assert!(Regex::new(r"^sk1_[A-Za-z0-9_-]{43}$").unwrap().is_match(&first), "{first}");
    assert_eq!(first, mint_skill_invocation_id(&default_context(), &item).unwrap());
    assert_ne!(first, mint_skill_invocation_id(&context("workspace-2", "revision-1"), &item).unwrap());
    assert_ne!(first, mint_skill_invocation_id(&context("workspace-1", "revision-2"), &item).unwrap());
    let mut workspace = item.clone();
    workspace.source = SkillSource::Workspace;
    assert_ne!(first, mint_skill_invocation_id(&default_context(), &workspace).unwrap());
    let mut short_key = default_context();
    short_key.invocation_key = vec![0; 8];
    assert_eq!(
        mint_skill_invocation_id(&short_key, &item).unwrap_err().code,
        SkillInvocationErrorCode::InvalidReference
    );
}

/// ts: catalog projection is exact and cannot leak internal fields
#[test]
fn catalog_projection_is_exact_and_cannot_leak_internal_fields() {
    let mut leaky = candidate("configured-a", SkillSource::Configured, true, "Review");
    leaky.path = Some("/Users/private/.aiden/skills/review/SKILL.md".to_owned());
    let resolved = resolve_skill_candidates(&[leaky]);
    let entry = project_skill_catalog_entry(&resolved[0], &default_context()).unwrap();
    let json = entry.to_json();
    let mut keys: Vec<String> = json.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(keys, vec!["available", "description", "invocationId", "name", "source"]);
    let serialized = aiden_json::to_string(&json);
    let forbidden = Regex::new("instructions|private|secret|toolKey|do-not-leak").unwrap();
    assert!(!forbidden.is_match(&serialized), "{serialized}");
    assert_eq!(project_skill_catalog(&resolved, &default_context()), vec![entry]);
}

/// ts: duplicate rejected identities cannot invalidate the renderer catalog
#[test]
fn duplicate_rejected_identities_cannot_invalidate_the_renderer_catalog() {
    let mut zulu = candidate("duplicate", SkillSource::Configured, true, "Review");
    zulu.description = "Zulu".to_owned();
    let mut alpha = candidate("duplicate", SkillSource::Configured, true, "Review");
    alpha.description = "Alpha".to_owned();
    let catalog = project_skill_catalog(&resolve_skill_candidates(&[zulu.clone(), alpha.clone()]), &default_context());
    let reversed = project_skill_catalog(&resolve_skill_candidates(&[alpha, zulu]), &default_context());
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].available, false);
    assert!(Regex::new("Duplicate").unwrap().is_match(catalog[0].unavailable_reason.as_deref().unwrap_or("")));
    assert_eq!(catalog, reversed);
    assert_eq!(catalog[0].description, "Alpha");
}

/// The catalog entry's JSON object has exactly the TS keys, and the shared parser accepts it.
#[test]
fn catalog_entries_round_trip_through_the_mutual_parser() {
    let resolved = resolve_skill_candidates(&[candidate("configured-a", SkillSource::Configured, true, "Review")]);
    let entry = project_skill_catalog_entry(&resolved[0], &default_context()).unwrap();
    let values: Vec<Value> = vec![entry.to_json()];
    assert_eq!(parse_skill_catalog(&values).unwrap(), vec![entry]);
}
