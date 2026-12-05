//! port-of: renderer/shared/slash-commands.test.ts

use aiden_json::{Value, json};
use aiden_slash::catalog::{
    ComposerInstruction, DraftPolicy, SLASH_COMMANDS, SLASH_LIMITS, SessionSlashAction, SkillCatalogEntry,
    SkillInvocationErrorCode, SkillInvocationV1, SlashCommandAction, SlashCommandArgument, SlashCommandAvailability,
    SlashCommandBehavior, SlashCommandDefinition, SlashCommandIcon, parse_skill_catalog, parse_skill_invocation_v1,
    parse_skill_provenance_v1, skill_provenance,
};

fn invocation_id(character: char) -> String {
    format!("sk1_{}", character.to_string().repeat(43))
}

fn find(name: &str) -> &'static SlashCommandDefinition {
    SLASH_COMMANDS.iter().find(|command| command.name == name).unwrap()
}

fn with(value: &Value, key: &str, field: Value) -> Value {
    let mut out = value.clone();
    out.as_object_mut().unwrap().insert(key, field);
    out
}

/// ts: curated slash catalog freezes unique command names, aliases, and required adapters
#[test]
fn curated_slash_catalog_freezes_unique_command_names_aliases_and_required_adapters() {
    assert_eq!(SLASH_COMMANDS.len(), 36);
    let tokens: Vec<&str> = SLASH_COMMANDS
        .iter()
        .flat_map(|command| std::iter::once(command.name).chain(command.aliases.iter().copied()))
        .collect();
    let unique: std::collections::BTreeSet<_> = tokens.iter().collect();
    assert_eq!(unique.len(), tokens.len());
    assert_eq!(
        SLASH_COMMANDS.iter().map(|command| command.name).collect::<Vec<_>>(),
        [
            "new",
            "model",
            "settings",
            "hotkeys",
            "name",
            "copy",
            "fork",
            "clone",
            "export",
            "delete",
            "compact",
            "compact-LLM",
            "compact-VCC",
            "session",
            "resume",
            "login",
            "logout",
            "providers",
            "assistant",
            "terminal",
            "environment",
            "quick-view",
            "review",
            "sidebar",
            "editor",
            "worktree",
            "access",
            "connectors",
            "skills",
            "theme",
            "btw",
            "visualize",
            "goal",
            "until",
            "follow",
            "design",
        ]
    );
    // The catalog is a `static` of `Copy` values: immutable by construction.
    assert_eq!(find("hotkeys").action, SlashCommandAction::Settings { section: "shortcut" });
    assert_eq!(find("access").action, SlashCommandAction::ComposerControl { control: "access" });
    assert_eq!(find("providers").action, SlashCommandAction::Settings { section: "providers" });
    assert_eq!(find("theme").action, SlashCommandAction::Command { command_id: "settings.search" });
    for name in ["fork", "clone", "export", "session", "logout", "worktree"] {
        assert_eq!(find(name).action.kind(), "session", "{name}");
    }
    assert_eq!(find("visualize").action, SlashCommandAction::ComposerInstruction(ComposerInstruction::Visualize));
    assert_eq!(find("btw").action, SlashCommandAction::ComposerInstruction(ComposerInstruction::Btw));
    assert_eq!(find("visualize").aliases, ["generative-ui", "generative_ui"]);
    assert_eq!(find("connectors").aliases, ["mcp"]);
    assert_eq!(find("connectors").action, SlashCommandAction::Settings { section: "mcp" });
    assert!(!SLASH_COMMANDS.iter().any(|command| command.name == "plugins" || command.aliases.contains(&"plugins")));
    assert_eq!(
        *find("environment"),
        SlashCommandDefinition {
            name: "environment",
            aliases: &[],
            title: "Toggle Environment",
            description: "Show or hide Review, Subagents, and Files.",
            keywords: &["review", "subagents", "files", "git"],
            icon: SlashCommandIcon::Environment,
            action: SlashCommandAction::Command { command_id: "environment.toggle" },
            behavior: SlashCommandBehavior::Immediate,
            availability: SlashCommandAvailability::WorkspaceEnvironment,
            argument: SlashCommandArgument::None,
            draft_policy: DraftPolicy::Preserve,
        }
    );
    assert_eq!(
        *find("quick-view"),
        SlashCommandDefinition {
            name: "quick-view",
            aliases: &[],
            title: "Toggle Quick View",
            description: "Show or hide the compact workspace summary.",
            keywords: &["summary", "preview", "status", "git"],
            icon: SlashCommandIcon::Environment,
            action: SlashCommandAction::Command { command_id: "quick-view.toggle" },
            behavior: SlashCommandBehavior::Immediate,
            availability: SlashCommandAvailability::WorkspaceEnvironment,
            argument: SlashCommandArgument::None,
            draft_policy: DraftPolicy::Preserve,
        }
    );
    assert_eq!(
        find("compact-LLM").action,
        SlashCommandAction::Session { action: SessionSlashAction::Compact, engine: Some("llm") }
    );

    assert_eq!(SLASH_LIMITS.query_characters, 256);
    assert_eq!(SLASH_LIMITS.catalog_entries, 500);
    assert_eq!(SLASH_LIMITS.visible_results, 100);
}

/// ts: skill invocation parser requires an exact opaque reference
#[test]
fn skill_invocation_parser_requires_an_exact_opaque_reference() {
    let valid =
        json!({"version": 1, "invocationId": invocation_id('a'), "displayName": "Review", "source": "workspace"});
    assert_eq!(
        parse_skill_invocation_v1(&valid),
        Ok(SkillInvocationV1 { invocation_id: invocation_id('a'), display_name: "Review".into(), source: "workspace" })
    );
    assert_eq!(parse_skill_invocation_v1(&valid).unwrap().to_value(), valid);
    for value in [
        Value::Null,
        with(&valid, "version", json!(2)),
        with(&valid, "path", json!("/private")),
        with(&valid, "invocationId", json!(format!(" {} ", invocation_id('a')))),
        with(&valid, "invocationId", json!("/Users/private/SKILL.md")),
        with(&valid, "invocationId", json!(format!("{}\n", invocation_id('a')))),
        with(&valid, "displayName", json!("Review\u{202e}secret")),
        with(&valid, "displayName", json!("re\u{00ad}view")),
        with(&valid, "displayName", json!("review\u{061c}")),
        with(&valid, "displayName", json!("review\u{fe0f}")),
        with(&valid, "source", json!("remote")),
    ] {
        assert!(parse_skill_invocation_v1(&value).is_err(), "{value:?}");
    }
}

/// ts: skill invocation exact-key checks do not join attacker-controlled field names
#[test]
fn skill_invocation_exact_key_checks_do_not_join_attacker_controlled_field_names() {
    let huge_key = "x".repeat(2 * 1024 * 1024);
    let value = with(
        &json!({"version": 1, "invocationId": invocation_id('a'), "displayName": "Review", "source": "global"}),
        &huge_key,
        json!(true),
    );
    let error = parse_skill_invocation_v1(&value).unwrap_err();
    assert!(error.to_string().len() < 100);
}

/// ts: skill invocation rejects huge display hints before normalization
#[test]
fn skill_invocation_rejects_huge_display_hints_before_normalization() {
    let error = parse_skill_invocation_v1(&json!({
        "version": 1, "invocationId": invocation_id('a'), "displayName": "x".repeat(1_000_000), "source": "workspace"
    }))
    .unwrap_err();
    assert_eq!(error.code, SkillInvocationErrorCode::InvalidReference);
}

/// ts: catalog parser is exact, bounded, unique, and strips no hidden internal object
#[test]
fn catalog_parser_is_exact_bounded_unique_and_strips_no_hidden_internal_object() {
    let entry = json!({
        "invocationId": invocation_id('a'), "name": "Review", "description": "Review changes",
        "source": "configured", "available": true
    });
    assert_eq!(
        parse_skill_catalog(&json!([entry.clone()])),
        Ok(vec![SkillCatalogEntry {
            invocation_id: invocation_id('a'),
            name: "Review".into(),
            description: "Review changes".into(),
            source: "configured",
            available: true,
            unavailable_reason: None,
        }])
    );
    assert!(parse_skill_catalog(&json!([with(&entry, "instructions", json!("private"))])).is_err());
    assert!(parse_skill_catalog(&json!([with(&entry, "path", json!("/private"))])).is_err());
    let duplicate = parse_skill_catalog(&json!([entry.clone(), entry.clone()])).unwrap_err();
    assert!(duplicate.to_string().contains("Duplicate"));
    assert!(parse_skill_catalog(&Value::Array(vec![entry.clone(); 501])).is_err());
    assert!(parse_skill_catalog(&json!([with(&entry, "available", json!(false))])).is_err());
    assert!(parse_skill_catalog(&json!([with(&entry, "unavailableReason", json!("should not exist"))])).is_err());
}

/// ts: persisted skill provenance contains display metadata only
#[test]
fn persisted_skill_provenance_contains_display_metadata_only() {
    let provenance = skill_provenance("Review", "configured").unwrap();
    assert_eq!(provenance.name, "Review");
    assert_eq!(provenance.source, "configured");
    let serialized = format!("{provenance:?}");
    for word in ["invocationId", "invocation_id", "instructions", "path", "tool", "secret"] {
        assert!(!serialized.contains(word), "{serialized}");
    }
}

/// ts: persisted skill provenance is exact, bounded, and fail-closed
#[test]
fn persisted_skill_provenance_is_exact_bounded_and_fail_closed() {
    let provenance = json!({"version": 1, "name": "Review", "source": "workspace"});
    let parsed = parse_skill_provenance_v1(&provenance).unwrap();
    assert_eq!((parsed.name.as_str(), parsed.source), ("Review", "workspace"));
    assert_eq!(parse_skill_provenance_v1(&with(&provenance, "invocationId", json!("private"))), None);
    assert_eq!(parse_skill_provenance_v1(&with(&provenance, "name", json!("bad\u{202e}"))), None);
    assert_eq!(
        parse_skill_provenance_v1(&with(&provenance, "name", json!("x".repeat(SLASH_LIMITS.safe_name_characters + 1)))),
        None
    );
}
