//! port-of: renderer/shared/approval-card-model.test.ts

use aiden_approvals::card_model::{
    ApprovalCard, ApprovalCardInput, ApprovalCardKind, CardText, CommandTag, MacPart, approval_card_allows,
    build_approval_card, limits,
};
use aiden_json::{Value, json};

fn allow_labels(card: &ApprovalCard) -> Vec<&str> {
    card.buttons.iter().filter(|b| b.decision == "allow").map(|b| b.label.as_str()).collect()
}

fn decisions(card: &ApprovalCard) -> Vec<&str> {
    card.buttons.iter().map(|b| b.decision).collect()
}

fn hook(command: &str) -> Value {
    json!({"event": "PreToolUse", "matcher": "", "command": command, "timeoutSeconds": 30, "async": false, "failClosed": true, "envAllow": []})
}

fn merge(base: Value, extra: Value) -> Value {
    let mut out = base;
    if let (Some(target), Some(source)) = (out.as_object_mut(), extra.as_object()) {
        for (key, value) in source.iter() {
            target.insert(key.clone(), value.clone());
        }
    }
    out
}

fn card(tool: &str, summary: &str, can_allow: bool) -> ApprovalCardInput {
    ApprovalCardInput::new(tool, summary, can_allow)
}

fn with_details(tool: &str, summary: &str, details: Value) -> ApprovalCardInput {
    let mut input = card(tool, summary, true);
    input.details = Some(details);
    input
}

/// ts: a Mac command card carries the whole command, Deny first, and the scopes the host offers
#[test]
fn a_mac_command_card_carries_the_whole_command_deny_first_and_the_scopes_the_host_offers() {
    let mut input = card("run_command", "Run command: git status --short && npm test", true);
    input.scopes = vec!["chat".into()];
    let built = build_approval_card(&input);
    assert_eq!(built.kind, ApprovalCardKind::Mac);
    assert_eq!(built.mac, Some(MacPart::Shell));
    assert_eq!(built.title, "Run on your Mac?");
    assert_eq!(built.body, Some(CardText { format: "command", text: "git status --short && npm test".into() }));
    assert_eq!(built.buttons[0].decision, "deny");
    assert_eq!(allow_labels(&built), ["Allow once", "Allow in this chat"]);
    assert_eq!(built.allow_on_mac, None);
    assert!(approval_card_allows(&built, None));
    assert!(approval_card_allows(&built, Some("chat")));
    assert!(!approval_card_allows(&built, Some("always")), "a scope the card does not offer is refused");
}

/// ts: a card whose content does not fit, or whose details the host dropped, can only be denied
#[test]
fn a_card_whose_content_does_not_fit_or_whose_details_the_host_dropped_can_only_be_denied() {
    let mut input = card("run_command", &format!("Run command: {}", "x".repeat(limits::BODY + 1)), true);
    input.scopes = vec!["chat".into()];
    let long = build_approval_card(&input);
    assert_eq!(decisions(&long), ["deny"]);
    assert_eq!(long.allow_on_mac, Some("Allow it on your Mac."));
    assert!(!approval_card_allows(&long, None));

    let mut omitted = with_details("hooks", "Add a hook", json!({"kind": "hook-proposal"}));
    omitted.details_omitted = true;
    assert!(!approval_card_allows(&build_approval_card(&omitted), None));

    let malformed = build_approval_card(&with_details("hooks", "Add a hook", json!({"kind": "hook-proposal"})));
    assert_eq!(decisions(&malformed), ["deny"], "details that are not the shape their kind promises fail closed");

    let refused = build_approval_card(&card("web_fetch", "Fetch https://example.com", false));
    assert!(!approval_card_allows(&refused, None), "the host's own canAllow still wins");
}

/// ts: arguments read short values first, as the desktop shows them
#[test]
fn arguments_read_short_values_first_as_the_desktop_shows_them() {
    let built = build_approval_card(&with_details(
        "run_command",
        "Run command: ls",
        json!({
            "kind": "subagent-shell",
            "childLabel": "Research helper",
            "initialCwd": "/Users/me/projects/a-rather-long-folder-name",
            "workspaceLabel": "Docs",
            "command": "ls",
        }),
    ));
    let lengths: Vec<usize> = built.arguments.iter().map(|a| a.value.chars().count()).collect();
    let mut sorted = lengths.clone();
    sorted.sort_unstable();
    assert_eq!(lengths, sorted);
    assert_eq!(built.arguments.iter().map(|a| a.key.as_str()).collect::<Vec<_>>(), ["workspace", "who", "folder"]);
    assert_eq!(allow_labels(&built), ["Allow once"], "a specialized card never offers a remembered allow");
}

/// ts: a hook proposal is a held change with Apply and Dismiss and the hook it replaces
#[test]
fn a_hook_proposal_is_a_held_change_with_apply_and_dismiss_and_the_hook_it_replaces() {
    let details = merge(
        json!({
            "kind": "hook-proposal",
            "action": "update",
            "name": "Lint before commit",
            "scopeLabel": "This workspace (docs)",
            "warnings": ["It runs before every tool."],
            "previous": hook("npm run lint"),
            "digestPrefix": "abc123",
        }),
        hook("npm run lint -- --fix"),
    );
    let mut input = with_details("hooks", "Update hook", details);
    input.scopes = vec!["chat".into(), "always".into()];
    let built = build_approval_card(&input);
    assert_eq!(built.kind, ApprovalCardKind::HeldChange);
    assert_eq!(
        built.buttons.iter().map(|b| (b.label.as_str(), b.decision)).collect::<Vec<_>>(),
        [("Dismiss", "deny"), ("Apply", "allow")]
    );
    assert_eq!(built.buttons[1].answered, "Applied");
    assert!(built.body.as_ref().unwrap().text.contains("command: npm run lint -- --fix"));
    assert!(built.previous.as_ref().unwrap().text.contains("command: npm run lint\n"));
    assert_eq!(built.notes, Some(vec!["It runs before every tool.".to_owned()]));
}

/// ts: Computer Use: a plain call stays on the Mac, the access grant can be answered anywhere
#[test]
fn computer_use_a_plain_call_stays_on_the_mac_the_access_grant_can_be_answered_anywhere() {
    let plain = build_approval_card(&card("computer_use", "Click Send in Mail", true));
    assert_eq!(plain.mac, Some(MacPart::ComputerUse));
    assert!(!approval_card_allows(&plain, None));

    let grant =
        build_approval_card(&with_details("computer_use", "Use your Mac", json!({"kind": "computer-use-access"})));
    assert_eq!(grant.title, "Use your Mac with Computer Use?");
    assert!(approval_card_allows(&grant, None));
    assert_eq!(grant.notes, Some(vec!["macOS permissions for Computer Use are set up on the Mac.".to_owned()]));
}

/// ts: disclosure tools and kinds this model does not know are allowed only on the Mac
#[test]
fn disclosure_tools_and_kinds_this_model_does_not_know_are_allowed_only_on_the_mac() {
    for tool in ["classify", "generate_image"] {
        assert!(!approval_card_allows(&build_approval_card(&card(tool, "Send data", true)), None), "{tool}");
    }
    let unknown = build_approval_card(&with_details("x", "Something new", json!({"kind": "from-the-future"})));
    assert_eq!(decisions(&unknown), ["deny"]);
}

/// ts: a form fill shows every row it would type, or none at all when it has too many
#[test]
fn a_form_fill_shows_every_row_it_would_type_or_none_at_all_when_it_has_too_many() {
    let details = |count: usize| {
        let rows: Vec<Value> = (0..count)
            .map(|i| {
                json!({"order": i, "elementIndex": i, "label": format!("Field {i}"), "value": format!("Value {i}"), "sourceLabel": "Doc", "sourceLine": i})
            })
            .collect();
        json!({
            "kind": "form-fill-batch",
            "planId": "plan-1",
            "sourceDocument": "invoice.pdf",
            "sourceHashPrefix": "abcd",
            "targetApp": "Safari",
            "targetTitle": "Checkout",
            "rows": rows,
            "skippedRows": [],
            "fillCount": count,
            "reviewCount": 0,
        })
    };
    let small = build_approval_card(&with_details("form_fill", "Fill a form", details(2)));
    assert_eq!(small.kind, ApprovalCardKind::Batch);
    assert_eq!(small.buttons.iter().map(|b| b.label.as_str()).collect::<Vec<_>>(), ["Cancel", "Fill 2 fields"]);
    let rows: Vec<(&str, &str)> =
        small.rows.as_ref().unwrap().iter().map(|r| (r.label.as_str(), r.value.as_str())).collect();
    assert_eq!(rows, [("Field 0", "Value 0"), ("Field 1", "Value 1")]);

    let large = build_approval_card(&with_details("form_fill", "Fill a form", details(limits::ROWS + 1)));
    assert!(!approval_card_allows(&large, None));
}

/// ts: a Bot's Always button uses the label the host gives it
#[test]
fn a_bots_always_button_uses_the_label_the_host_gives_it() {
    let mut input = card("web_fetch", "Fetch https://example.com", true);
    input.scopes = vec!["always".into()];
    input.always_label = Some("Always allow this tool".into());
    input.notes = vec!["You’ve allowed this 4 times in the last 2 weeks.".into()];
    let built = build_approval_card(&input);
    assert_eq!(allow_labels(&built), ["Allow once", "Always allow this tool"]);
    assert!(approval_card_allows(&built, Some("always")));
    assert_eq!(built.notes, Some(vec!["You’ve allowed this 4 times in the last 2 weeks.".to_owned()]));
}

fn subagent_write(diff_preview: &str, diff_truncated: bool) -> Value {
    json!({
        "kind": "subagent-workspace-write",
        "operation": "edit",
        "childLabel": "Research helper",
        "path": "docs/notes.md",
        "workspaceLabel": "Docs",
        "worktreeLabel": null,
        "isManagedWorktree": false,
        "preDigestPrefix": "aa11",
        "postDigestPrefix": "bb22",
        "beforeBytes": 10,
        "afterBytes": 20,
        "diffPreview": diff_preview,
        "diffTruncated": diff_truncated,
        "commandWillRun": false,
        "refuseIfChanged": true,
    })
}

/// ts: a sub-agent's file change shows its diff, and is allowable only when the whole diff is there
#[test]
fn a_sub_agents_file_change_shows_its_diff_and_is_allowable_only_when_the_whole_diff_is_there() {
    let diff = "--- a/docs/notes.md\n+++ b/docs/notes.md\n-old\n+new";
    let small = build_approval_card(&with_details("write_file", "Edit docs/notes.md", subagent_write(diff, false)));
    assert_eq!(small.body, Some(CardText { format: "command", text: diff.into() }));
    assert!(approval_card_allows(&small, None));

    let truncated = build_approval_card(&with_details("write_file", "Edit docs/notes.md", subagent_write(diff, true)));
    assert!(!approval_card_allows(&truncated, None), "a diff the host cut short is allowed on the Mac");
    assert_eq!(truncated.allow_on_mac, Some("Allow it on your Mac."));

    let big = format!("+{}", "x".repeat(limits::BODY));
    let oversize = build_approval_card(&with_details("write_file", "Edit docs/notes.md", subagent_write(&big, false)));
    assert!(!approval_card_allows(&oversize, None), "a diff that does not fit the card is allowed on the Mac");

    let blank = build_approval_card(&with_details("write_file", "Edit docs/notes.md", subagent_write(" ", false)));
    assert!(!approval_card_allows(&blank, None), "a blank diff shows nothing to allow");
}

/// ts: a sub-agent's connector call shows its arguments, and is allowable only when they fit
#[test]
fn a_sub_agents_connector_call_shows_its_arguments_and_is_allowable_only_when_they_fit() {
    let mutation = |canonical: &str| {
        json!({
            "kind": "subagent-mcp-mutation",
            "childLabel": "Research helper",
            "serverId": "linear",
            "toolName": "create_issue",
            "connectionDigestPrefix": "c1",
            "schemaDigestPrefix": "s1",
            "profileDigestPrefix": "p1",
            "argumentDigestPrefix": "a1",
            "classification": "declared_mutating",
            "destructive": "additive",
            "idempotency": "not_declared",
            "openWorld": "closed",
            "taskSupport": "forbidden",
            "timeoutMs": 30_000,
            "canonicalArguments": canonical,
            "priorUnknownEffect": false,
            "automaticRetry": false,
            "rollbackAvailable": false,
        })
    };
    let args = r#"{"title":"Fix the login bug","team":"ENG"}"#;
    let small = build_approval_card(&with_details("mcp", "Call linear:create_issue", mutation(args)));
    assert_eq!(small.body, Some(CardText { format: "command", text: args.into() }));
    assert!(approval_card_allows(&small, None));

    let big = format!("\"{}\"", "x".repeat(limits::BODY));
    let oversize = build_approval_card(&with_details("mcp", "Call linear:create_issue", mutation(&big)));
    assert!(!approval_card_allows(&oversize, None));

    for blank in ["", "  \n "] {
        let empty = build_approval_card(&with_details("mcp", "Call linear:create_issue", mutation(blank)));
        assert!(!approval_card_allows(&empty, None), "arguments that show nothing are allowed on the Mac");
        assert_eq!(empty.allow_on_mac, Some("Allow it on your Mac."));
    }
}

/// ts: a sub-agent's run-wide grant is given on the Mac only, whatever it reaches
#[test]
fn a_sub_agents_run_wide_grant_is_given_on_the_mac_only_whatever_it_reaches() {
    for full_host_access in [false, true] {
        let built = build_approval_card(&with_details(
            "subagent",
            "Allow writes for this run",
            json!({
                "kind": "subagent-run-grant",
                "lane": "write",
                "runId": "run-1",
                "childLabel": "Research helper",
                "workspaceLabel": "Docs",
                "worktreeLabel": null,
                "isManagedWorktree": false,
                "workspaceRevisionPrefix": "r1",
                "fullHostAccess": full_host_access,
                "noRollback": false,
            }),
        ));
        assert_eq!(decisions(&built), ["deny"], "fullHostAccess {full_host_access}");
        assert_eq!(built.allow_on_mac, Some("Allow it on your Mac."));
    }
}

/// ts: a hook proposal can be applied from a device only when its event, matcher and command are all shown
#[test]
fn a_hook_proposal_can_be_applied_from_a_device_only_when_its_event_matcher_and_command_are_all_shown() {
    let proposal = |overrides: Value| {
        let base = merge(
            json!({"kind": "hook-proposal", "action": "create", "name": "Lint", "scopeLabel": "This workspace (docs)", "warnings": [], "digestPrefix": "abc123"}),
            hook("npm run lint"),
        );
        merge(base, overrides)
    };
    let whole = build_approval_card(&with_details("hooks", "Add hook", proposal(json!({"matcher": "Bash"}))));
    assert!(whole.body.as_ref().unwrap().text.contains("event: PreToolUse\nmatcher: Bash\ncommand: npm run lint"));
    assert!(approval_card_allows(&whole, None));

    let long_command = format!("echo {}", "x".repeat(limits::BODY));
    let long = build_approval_card(&with_details("hooks", "Add hook", proposal(json!({"command": long_command}))));
    assert!(!approval_card_allows(&long, None), "a command clipped to fit is applied on the Mac");

    // `{ matcher: undefined }`: the spread leaves the key without a value.
    let mut no_matcher = proposal(json!({}));
    no_matcher.as_object_mut().unwrap().remove("matcher");
    let built = build_approval_card(&with_details("hooks", "Add hook", no_matcher));
    assert!(!approval_card_allows(&built, None));
}

/// ts: plain words ride on a Mac command card only when the reader asked for them
#[test]
fn plain_words_ride_on_a_mac_command_card_only_when_the_reader_asked_for_them() {
    let reading = json!({
        "explanation": "Deletes the build folder and makes it again",
        "tags": [{"label": "Deletes files", "tone": "risk"}, {"label": "Makes folder build", "tone": "calm"}],
    });
    let base = || {
        let mut input = card("run_command", "Run command: rm -rf build && mkdir build", true);
        input.reading = Some(reading.clone());
        input
    };
    let mut asked = base();
    asked.plain_words = true;
    let words = build_approval_card(&asked);
    assert_eq!(words.explanation.as_deref(), Some("Deletes the build folder and makes it again"));
    assert_eq!(
        words.tags,
        Some(vec![
            CommandTag { label: "Deletes files".into(), tone: "risk" },
            CommandTag { label: "Makes folder build".into(), tone: "calm" },
        ])
    );
    assert_eq!(
        words.body,
        Some(CardText { format: "command", text: "rm -rf build && mkdir build".into() }),
        "the exact command is always there to flip to"
    );
    assert!(approval_card_allows(&words, None));

    let plain = build_approval_card(&base());
    assert_eq!(plain.explanation, None);
    assert_eq!(plain.tags, None);

    let mut not_shell = base();
    not_shell.source.tool_name = "web_fetch".into();
    not_shell.source.summary = "Fetch https://example.com".into();
    not_shell.plain_words = true;
    let not_shell = build_approval_card(&not_shell);
    assert_eq!(not_shell.explanation, None);
    assert_eq!(not_shell.tags, None);

    let mut malformed = base();
    malformed.plain_words = true;
    malformed.reading = Some(json!({"explanation": "Two\nlines", "tags": []}));
    let malformed = build_approval_card(&malformed);
    assert_eq!(malformed.explanation, None, "a reading that does not validate is dropped whole");
    assert_eq!(malformed.body, words.body);

    let mut no_words = base();
    no_words.plain_words = true;
    no_words.reading = Some(json!({"tags": [{"label": "Deletes files", "tone": "risk"}]}));
    let no_words = build_approval_card(&no_words);
    assert_eq!(no_words.explanation, None, "a call with no description still shows the command as today");
    assert_eq!(no_words.tags, Some(vec![CommandTag { label: "Deletes files".into(), tone: "risk" }]));
}
