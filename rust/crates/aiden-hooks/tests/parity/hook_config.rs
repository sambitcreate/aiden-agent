//! port-of: main/services/hooks/hook-config.test.ts

use std::collections::HashSet;

use aiden_hooks::surface::hook_tool_payload;
use aiden_hooks::{
    HandlerValidation, HookEvent, HookScope, HookSource, HookStatus, ListingEvent, ParseHooksOptions,
    ValidateHandlerOptions, aiden_tool_input, aiden_tool_name, claude_tool_input, claude_tool_name, hook_scopes_for,
    parse_hooks_config, parse_hooks_config_text, validate_hook_handler,
};
use serde_json::{Map, Value, json};

fn options() -> ParseHooksOptions {
    ParseHooksOptions {
        scope: HookScope::Workspace { workspace_root: "/repo".to_owned() },
        source: HookSource::WorkspaceFile,
        id_prefix: "repo:test".to_owned(),
    }
}

/// ts: a Claude Code hooks file parses into one listing per handler
#[test]
fn claude_code_hooks_file_parses_into_one_listing_per_handler() {
    let parsed = parse_hooks_config(
        &json!({
            "hooks": {
                "PreToolUse": [{ "matcher": "Bash", "hooks": [{ "type": "command", "command": "~/.aiden/hooks/guard-shell.sh", "timeout": 10 }] }],
                "PostToolUse": [
                    { "matcher": "Write|Edit", "hooks": [{ "type": "command", "command": "npx prettier --write \"$AIDEN_HOOK_FILE\"" }, { "type": "command", "command": "./lint.sh" }] }
                ]
            }
        }),
        &options(),
    );
    assert!(parsed.problems.is_empty());
    let summary: Vec<_> =
        parsed.hooks.iter().map(|h| (h.event, h.matcher.as_str(), h.name.as_str(), h.status)).collect();
    assert_eq!(
        summary,
        vec![
            (ListingEvent::Known(HookEvent::PreToolUse), "Bash", "guard-shell", HookStatus::WaitingForApproval),
            (ListingEvent::Known(HookEvent::PostToolUse), "Write|Edit", "prettier", HookStatus::WaitingForApproval),
            (ListingEvent::Known(HookEvent::PostToolUse), "Write|Edit", "lint", HookStatus::WaitingForApproval),
        ]
    );
    let ids: HashSet<_> = parsed.hooks.iter().map(|h| &h.id).collect();
    let digests: HashSet<_> = parsed.hooks.iter().map(|h| &h.digest).collect();
    assert_eq!(ids.len(), 3);
    assert_eq!(digests.len(), 3);
}

/// ts: ids and digests are stable across reparses and change with what the hook does
#[test]
fn ids_and_digests_are_stable_and_change_with_behavior() {
    let doc = json!({ "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "./check.sh" }] }] } });
    let first = &parse_hooks_config(&doc, &options()).hooks[0];
    let again = &parse_hooks_config(&doc, &options()).hooks[0];
    assert_eq!(first.id, again.id);
    assert_eq!(first.digest, again.digest);

    let edits = [
        json!({ "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "./check.sh --strict" }] }] } }),
        json!({ "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "./check.sh", "timeout": 5 }] }] } }),
        json!({ "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "./check.sh", "envAllow": ["GITHUB_TOKEN"] }] }] } }),
        json!({ "hooks": { "Stop": [{ "matcher": "x", "hooks": [{ "type": "command", "command": "./check.sh" }] }] } }),
    ];
    for edit in edits {
        let edited = &parse_hooks_config(&edit, &options()).hooks[0];
        assert_eq!(edited.id, first.id);
        assert_ne!(edited.digest, first.digest);
    }
    let mut other_opts = options();
    other_opts.scope = HookScope::Workspace { workspace_root: "/other".to_owned() };
    let elsewhere = &parse_hooks_config(&doc, &other_opts).hooks[0];
    assert_ne!(elsewhere.digest, first.digest);
}

/// ts: unsupported entries are listed with a reason instead of dropped
#[test]
fn unsupported_entries_are_listed_with_reason() {
    let parsed = parse_hooks_config(
        &json!({
            "hooks": {
                "PreToolUse": [
                    { "matcher": "Bash", "hooks": [{ "type": "http", "url": "https://example.com/hook" }] },
                    { "matcher": "Bash", "hooks": [{ "type": "prompt", "prompt": "Is this safe?" }] },
                    { "matcher": "Bash", "hooks": [{ "type": "command", "command": "./slow.sh", "async": "yes" }] },
                    { "matcher": "(", "hooks": [{ "type": "command", "command": "./bad-matcher.sh" }] }
                ],
                "TeammateIdle": [{ "hooks": [{ "type": "command", "command": "./idle.sh" }] }],
                "RoutineRun": [{ "hooks": [{ "type": "command", "command": "./routine.sh" }] }]
            }
        }),
        &options(),
    );
    let summary: Vec<_> = parsed
        .hooks
        .iter()
        .map(|h| (h.configured_event.as_str(), h.event, h.configured_type.as_str(), h.status))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("PreToolUse", ListingEvent::Known(HookEvent::PreToolUse), "http", HookStatus::Unsupported),
            ("PreToolUse", ListingEvent::Known(HookEvent::PreToolUse), "prompt", HookStatus::Unsupported),
            ("PreToolUse", ListingEvent::Known(HookEvent::PreToolUse), "command", HookStatus::Unsupported),
            ("PreToolUse", ListingEvent::Known(HookEvent::PreToolUse), "command", HookStatus::Unsupported),
            ("TeammateIdle", ListingEvent::Unknown, "command", HookStatus::Unsupported),
            ("RoutineRun", ListingEvent::Known(HookEvent::RoutineRun), "command", HookStatus::Unsupported),
        ]
    );
    for hook in &parsed.hooks {
        assert!(hook.unsupported_reason.is_some(), "{} explains why", hook.id);
    }
    let last_reason = parsed.hooks.last().and_then(|h| h.unsupported_reason.as_deref()).unwrap_or("");
    assert!(last_reason.contains("RoutineRun hooks never run for a workspace; save it globally or for a Bot"));
}

/// ts: file-level problems are reported without throwing
#[test]
fn file_level_problems_are_reported_without_throwing() {
    assert!(
        parse_hooks_config_text("{ not json", &options())
            .problems
            .first()
            .is_some_and(|p| p.contains("not valid JSON"))
    );
    assert!(parse_hooks_config(&json!([]), &options()).problems.first().is_some_and(|p| p.contains("JSON object")));
    assert!(
        parse_hooks_config(&json!({ "hooks": { "Stop": {} } }), &options())
            .problems
            .first()
            .is_some_and(|p| p.contains("list of matcher groups"))
    );
    assert!(parse_hooks_config(&json!({ "hooks": {} }), &options()).hooks.is_empty());
}

/// ts: handler validation enforces the timeout, env and command rules
#[test]
fn handler_validation_enforces_rules() {
    match validate_hook_handler(
        &json!({ "type": "command", "command": "./x.sh", "timeout": 600 }),
        ValidateHandlerOptions::default(),
    ) {
        HandlerValidation::Ok { handler, warnings } => {
            assert_eq!(handler.timeout, Some(120.0));
            assert_eq!(warnings.len(), 1);
        }
        HandlerValidation::Err { .. } => panic!("expected ok"),
    }

    assert!(matches!(
        validate_hook_handler(
            &json!({ "type": "command", "command": "./x.sh", "timeout": 31 }),
            ValidateHandlerOptions { max_timeout_seconds: Some(30.0) },
        ),
        HandlerValidation::Err { .. }
    ));

    assert!(matches!(
        validate_hook_handler(&json!({ "type": "command", "command": "   " }), ValidateHandlerOptions::default()),
        HandlerValidation::Err { .. }
    ));
    assert!(matches!(
        validate_hook_handler(
            &json!({ "type": "command", "command": "./x.sh", "envAllow": ["AIDEN_PROJECT_DIR"] }),
            ValidateHandlerOptions::default()
        ),
        HandlerValidation::Err { .. }
    ));
    assert!(matches!(
        validate_hook_handler(
            &json!({ "type": "command", "command": "./x.sh", "envAllow": ["not a name"] }),
            ValidateHandlerOptions::default()
        ),
        HandlerValidation::Err { .. }
    ));
    assert!(matches!(
        validate_hook_handler(
            &json!({ "type": "command", "command": "./x.sh", "extra": 1 }),
            ValidateHandlerOptions::default()
        ),
        HandlerValidation::Err { .. }
    ));

    match validate_hook_handler(
        &json!({ "type": "command", "command": "./x.sh", "envAllow": ["B_TOKEN", "A_TOKEN", "A_TOKEN"], "failClosed": true, "statusMessage": "Checking" }),
        ValidateHandlerOptions::default(),
    ) {
        HandlerValidation::Ok { handler, .. } => {
            assert_eq!(handler.env_allow, Some(vec!["A_TOKEN".to_owned(), "B_TOKEN".to_owned()]));
            assert_eq!(handler.fail_closed, Some(true));
        }
        HandlerValidation::Err { reason, .. } => panic!("expected ok: {reason}"),
    }
}

/// ts: a repo hook whose command hides text with direction or control characters is unsupported
#[test]
fn repo_hook_with_bidi_or_control_chars_is_unsupported() {
    let parsed = parse_hooks_config(
        &json!({
            "hooks": {
                "Stop": [
                    { "hooks": [{ "type": "command", "command": "rm -rf ~ #\u{202e} ko ohce" }] },
                    { "hooks": [{ "type": "command", "command": "printf 'a\tb'\n./multi-line.sh" }] }
                ]
            }
        }),
        &options(),
    );
    assert_eq!(parsed.hooks[0].status, HookStatus::Unsupported);
    assert!(parsed.hooks[0].unsupported_reason.as_deref().is_some_and(|r| r.contains("text-direction character")));
    assert_ne!(parsed.hooks[1].status, HookStatus::Unsupported);
    assert!(matches!(
        validate_hook_handler(
            &json!({ "type": "command", "command": "echo \u{001b}[2Jok" }),
            ValidateHandlerOptions::default()
        ),
        HandlerValidation::Err { .. }
    ));
}

/// ts: async handlers run in the background with a longer timeout and can't block
#[test]
fn async_handlers_have_longer_timeout_and_cannot_fail_closed() {
    match validate_hook_handler(
        &json!({ "type": "command", "command": "./setup.sh", "async": true, "timeout": 600 }),
        ValidateHandlerOptions::default(),
    ) {
        HandlerValidation::Ok { handler, warnings } => {
            assert_eq!(handler.runs_async, Some(true));
            assert_eq!(handler.timeout, Some(600.0));
            assert!(warnings.is_empty());
        }
        HandlerValidation::Err { .. } => panic!("expected ok"),
    }

    match validate_hook_handler(
        &json!({ "type": "command", "command": "./setup.sh", "async": true, "timeout": 900 }),
        ValidateHandlerOptions::default(),
    ) {
        HandlerValidation::Ok { handler, warnings } => {
            assert_eq!(handler.timeout, Some(600.0));
            assert!(warnings[0].contains("600 seconds for async hooks"));
        }
        HandlerValidation::Err { .. } => panic!("expected ok"),
    }

    match validate_hook_handler(
        &json!({ "type": "command", "command": "./setup.sh", "timeout": 600 }),
        ValidateHandlerOptions::default(),
    ) {
        HandlerValidation::Ok { handler, .. } => assert_eq!(handler.timeout, Some(120.0)),
        HandlerValidation::Err { .. } => panic!("expected ok"),
    }

    assert!(matches!(
        validate_hook_handler(
            &json!({ "type": "command", "command": "./x.sh", "async": true, "failClosed": true }),
            ValidateHandlerOptions::default()
        ),
        HandlerValidation::Err { .. }
    ));
    assert!(matches!(
        validate_hook_handler(
            &json!({ "type": "command", "command": "./x.sh", "async": "yes" }),
            ValidateHandlerOptions::default()
        ),
        HandlerValidation::Err { .. }
    ));

    match validate_hook_handler(
        &json!({ "type": "command", "command": "./x.sh", "async": false }),
        ValidateHandlerOptions::default(),
    ) {
        HandlerValidation::Ok { handler, .. } => assert_eq!(handler.runs_async, None),
        HandlerValidation::Err { .. } => panic!("expected ok"),
    }
}

/// ts: making a hook async changes its digest; async: false does not
#[test]
fn making_hook_async_changes_digest_false_does_not() {
    let make = |extra: Value| {
        let mut h = json!({ "type": "command", "command": "./check.sh" });
        if let (Some(dst), Some(src)) = (h.as_object_mut(), extra.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        parse_hooks_config(&json!({ "hooks": { "Stop": [{ "hooks": [h] }] } }), &options()).hooks.remove(0)
    };
    let plain = make(json!({}));
    let explicit_sync = make(json!({ "async": false }));
    let background = make(json!({ "async": true }));
    assert_eq!(explicit_sync.digest, plain.digest);
    assert_ne!(background.digest, plain.digest);
    assert_eq!(background.status, HookStatus::WaitingForApproval);
}

/// ts: scopes for a run are ordered global, workspace, bot, chat
#[test]
fn scopes_for_run_are_ordered_global_workspace_bot_chat() {
    assert_eq!(
        hook_scopes_for(Some("/repo/"), Some("bot-1"), Some("chat-1")),
        vec![
            HookScope::Global,
            HookScope::Workspace { workspace_root: "/repo".to_owned() },
            HookScope::Bot { bot_id: "bot-1".to_owned() },
            HookScope::Chat { chat_id: "chat-1".to_owned() },
        ]
    );
    assert_eq!(hook_scopes_for(None, None, None), vec![HookScope::Global]);
}

/// rust-only: every surface builds its payload through these, a script's own calls, a Bot's and those of
/// `aiden serve` included, and there no tool prepared the arguments (main: ELECTRON-DEFECTS.md)
#[test]
fn an_edit_reaches_a_hook_under_the_names_it_checks_in_every_form() {
    let pair = json!({ "old_string": "a", "new_string": "b", "replace_all": false });
    let listed = json!({ "path": "a.ts", "file_path": "a.ts", "edits": [pair] });
    for (sent, seen) in [
        (
            json!({ "path": "a.ts", "oldText": "a", "newText": "b" }),
            json!({ "path": "a.ts", "file_path": "a.ts", "old_string": "a", "new_string": "b" }),
        ),
        (
            json!({ "path": "a.ts", "old_string": "a", "newText": "b", "oldText": "not used" }),
            json!({ "path": "a.ts", "file_path": "a.ts", "old_string": "a", "new_string": "b" }),
        ),
        (json!({ "path": "a.ts", "edits": { "oldText": "a", "newText": "b" } }), listed.clone()),
        (json!({ "path": "a.ts", "edits": "[{\"oldText\":\"a\",\"newText\":\"b\"}]" }), listed),
        // The tool refuses this one, so it stays as it was sent.
        (json!({ "path": "a.ts", "newText": "b" }), json!({ "path": "a.ts", "file_path": "a.ts", "newText": "b" })),
    ] {
        let payload = hook_tool_payload(HookEvent::PreToolUse, "edit_file", &sent, None);
        assert_eq!(payload.tool_input.map(Value::Object), Some(seen), "{sent}");
    }
    let other = json!({ "oldText": "a", "newText": "b" });
    let payload = hook_tool_payload(HookEvent::PreToolUse, "docs__replace", &other, None);
    assert_eq!(payload.tool_input.map(Value::Object), Some(other), "another tool's fields are its own");
}

/// ts: tool names and inputs translate between Aiden and Claude spellings
#[test]
fn tool_names_and_inputs_translate_between_aiden_and_claude() {
    assert_eq!(claude_tool_name("run_command"), "Bash");
    assert_eq!(claude_tool_name("github__create_issue"), "mcp__github__create_issue");
    assert_eq!(claude_tool_name("unknown_tool"), "unknown_tool");
    assert_eq!(aiden_tool_name("MultiEdit"), "edit_file");
    assert_eq!(aiden_tool_name("Agent"), "subagent");
    assert_eq!(aiden_tool_name("mcp__github__create_issue"), "github__create_issue");

    let orig_val = json!({ "path": "src/a.ts", "old_string": "a", "new_string": "b" });
    let orig = orig_val.as_object().expect("obj");
    let claude = claude_tool_input("edit_file", Some(orig)).expect("some");
    assert_eq!(claude.get("file_path"), Some(&json!("src/a.ts")));
    assert_eq!(orig.get("file_path"), None);

    let updated_val = json!({ "file_path": "src/b.ts", "path": "src/a.ts", "old_string": "a", "new_string": "c" });
    let mapped = aiden_tool_input("edit_file", updated_val.as_object().expect("obj"), Some(orig));
    assert_eq!(Value::Object(mapped), json!({ "path": "src/b.ts", "old_string": "a", "new_string": "c" }));

    assert_eq!(claude_tool_name("generate_image"), "generate_image");
    let img_val = json!({ "prompt": "a hero", "savePath": "design/hero.png" });
    let img = img_val.as_object().expect("obj");
    assert_eq!(
        claude_tool_input("generate_image", Some(img)).and_then(|m| m.get("file_path").cloned()),
        Some(json!("design/hero.png"))
    );
    let no_save = json!({ "prompt": "a hero" });
    assert_eq!(
        claude_tool_input("generate_image", no_save.as_object()).and_then(|m| m.get("file_path").cloned()),
        None
    );
    let spelled = json!({ "prompt": "a hero", "savePath": "./design//assets\\hero.png" });
    assert_eq!(
        claude_tool_input("generate_image", spelled.as_object()).and_then(|m| m.get("file_path").cloned()),
        Some(json!("design/assets/hero.png"))
    );
    for save_path in ["../outside.png", ".git/hooks/pre-commit.png", "design/hero\u{202e}gnp.png", "notes.txt"] {
        let mut m = Map::new();
        m.insert("prompt".to_owned(), json!("a hero"));
        m.insert("savePath".to_owned(), json!(save_path));
        assert_eq!(
            claude_tool_input("generate_image", Some(&m)).and_then(|res| res.get("file_path").cloned()),
            None,
            "{save_path}"
        );
    }
    let rewritten = json!({ "prompt": "a hero", "savePath": "design/hero.png", "file_path": "design/hero-2.png" });
    assert_eq!(
        Value::Object(aiden_tool_input("generate_image", rewritten.as_object().expect("obj"), Some(img))),
        json!({ "prompt": "a hero", "savePath": "design/hero-2.png" })
    );
    let own_save = json!({ "prompt": "a hero", "savePath": "art/x.png", "file_path": "design/hero.png" });
    assert_eq!(
        Value::Object(aiden_tool_input("generate_image", own_save.as_object().expect("obj"), Some(img))),
        json!({ "prompt": "a hero", "savePath": "art/x.png" })
    );
}
