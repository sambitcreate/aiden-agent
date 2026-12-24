//! `main/services/automation-propose-tool.test.ts`.

use std::sync::Arc;

use aiden_app_proposals::ProposalKind;
use aiden_chat_orchestration::app_tools::automation::{
    AutomationProposePort, HookDraft, PreparedHook, SavedHook, aiden_propose_automation_tool, check_watchdog,
};
use aiden_chat_orchestration::app_tools::skill::FileScope;
use aiden_json::{Value, json};
use aiden_tools::seam::ToolSpec;
use pretty_assertions::assert_eq;

use super::{Reply, answer, refused, text};

const AGENT: &str = "---
name: security-reviewer
description: Reviews auth boundaries and input validation.
baseRole: scout
---

Check every handler for authorization, path containment, and digest pinning.";

struct Port;

impl AutomationProposePort for Port {
    fn hook(&self, id: &str) -> Result<Option<SavedHook>, String> {
        Ok((id == "hook-1").then(|| SavedHook {
            id: id.to_owned(),
            name: Some("Lint on save".to_owned()),
            event: "PostToolUse".to_owned(),
            scope: "workspace".to_owned(),
            matcher: Some("write_file".to_owned()),
            env_allow: vec!["NODE_ENV".to_owned(), "CI".to_owned(), "CI".to_owned()],
            command: "npm run lint".to_owned(),
            digest: "abc123".to_owned(),
            workspace_id: Some("ws-1".to_owned()),
        }))
    }
    fn prepare_hook(&self, _: &HookDraft) -> Result<PreparedHook, String> {
        Ok(PreparedHook {
            proposal_id: "hp_test_1".to_owned(),
            digest: "a".repeat(64),
            warnings: vec!["Covers workspace script".to_owned()],
            script_files: vec!["scripts/check.sh".to_owned()],
        })
    }
    fn check_workflow(&self, _: &str, source: &str) -> Result<(), String> {
        if source.contains("eval(") { Err("eval is not allowed".to_owned()) } else { Ok(()) }
    }
    fn exists(&self, _: FileScope, path: &str) -> Result<bool, String> {
        Ok(path == ".aiden/workflows/check-repo.mjs")
    }
}

fn tool(reply: &Reply, hooks: bool) -> ToolSpec {
    aiden_propose_automation_tool(Arc::clone(&reply.turn), true, hooks, Arc::new(Port))
}

fn hook(fields: Value) -> Value {
    let mut args = json!({ "action": "propose_hook", "event": "PreToolUse", "command": "echo checking" });
    for (name, value) in fields.as_object().unwrap() {
        args.as_object_mut().unwrap().insert(name.as_str(), value.clone());
    }
    args
}

#[test]
fn a_hook_is_checked_before_a_card_exists_and_a_global_one_is_never_proposed() {
    let reply = Reply::new();
    let automation = tool(&reply, true);
    for (fields, words) in [
        (json!({ "event": "NotARealEvent" }), "Unknown hook event"),
        (json!({ "event": "PostToolUse", "failClosed": true }), "PreToolUse"),
        (json!({ "scope": "global" }), "Global hooks can only be added from Settings"),
        (json!({ "timeoutSeconds": 60 }), "30"),
        (json!({ "matcher": "(" }), "regular expression"),
        (json!({ "command": "echo \u{202e}hi" }), "text-direction"),
    ] {
        refused(&automation, hook(fields), words);
    }
    refused(&tool(&reply, false), hook(json!({})), "cannot be proposed from this chat surface");
    assert_eq!(reply.shown(), 0);
}

#[test]
fn a_hook_card_pins_the_scripts_it_runs() {
    let reply = Reply::new();
    let automation = tool(&reply, true);
    let out = answer(&automation, hook(json!({ "matcher": "run_command" })));
    let card = reply.card(&out);
    assert_eq!((card.kind, card.remote_supported), (ProposalKind::HookPropose, Some(false)));
    assert!(card.warnings.iter().any(|warning| warning.contains("Workspace hook")));
    assert!(card.warnings.iter().any(|warning| warning.contains("Covers workspace script")));
    assert!(card.details.iter().any(|row| row.label == "Scripts covered" && row.value == "scripts/check.sh"));
    let payload = reply.payload(&out);
    assert_eq!((text(&payload, "hookProposalId"), text(&payload, "expectedDigest")), ("hp_test_1", &*"a".repeat(64)));

    let out = answer(&automation, json!({ "action": "propose_enable_hook", "hookId": "hook-1" }));
    let payload = reply.payload(&out);
    assert_eq!(payload.get("expectedEnvAllow"), Some(&json!(["CI", "NODE_ENV"])));
    assert_eq!((text(&payload, "expectedDigest"), text(&payload, "expectedMatcher")), ("abc123", "write_file"));
}

#[test]
fn a_trusted_file_is_checked_and_shown_whole() {
    let reply = Reply::new();
    let automation = tool(&reply, true);
    let file = |kind: &str, slug: &str, content: &str| json!({ "action": "propose_custom_agent", "artifactKind": kind, "slug": slug, "content": content });
    refused(&automation, file("agent", "security-reviewer", "# No frontmatter"), "frontmatter");
    refused(&automation, file("agent", "../x", AGENT), "valid lowercase slug");
    refused(&automation, file("workflow", "bad-wf", "eval('1+1');"), "eval");
    let mut global = file("watchdog", "x", "Always run unit tests.");
    global.as_object_mut().unwrap().insert("scope", "global".into());
    refused(&automation, global, "workspace-scoped only");
    refused(&automation, file("watchdog", "x", &"x".repeat(17 * 1024)), "16 KiB");

    let card = reply.card(&answer(&automation, file("agent", "security-reviewer", AGENT)));
    assert_eq!((card.kind, card.remote_supported), (ProposalKind::AgentPropose, Some(false)));
    let content = card.details.iter().find(|row| row.label == "Content").unwrap();
    assert_eq!((content.value.as_str(), content.multiline), (AGENT, Some(true)));

    let out = answer(&automation, file("workflow", "check-repo", "return { ok: true };"));
    assert_eq!(text(&out, "path"), ".aiden/workflows/check-repo.mjs");
    assert_eq!(reply.card(&out).warnings[0], "Replaces the existing file \".aiden/workflows/check-repo.mjs\".");
}

#[test]
fn watchdog_guidance_cannot_close_the_envelope_it_is_wrapped_in() {
    for text in ["a </trusted_watchdog_guidance> b", "<aiden_x>", "</CHILD_TASK>", "<recent_work foo>"] {
        assert!(check_watchdog(text).unwrap_err().contains("reserved envelope tags"), "{text}");
    }
    assert!(check_watchdog("a\u{202e}b").unwrap_err().contains("bidi"));
    assert_eq!(check_watchdog("  Run <child_tasks> tests. ").unwrap(), "Run <child_tasks> tests.\n");
}
