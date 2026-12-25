//! port-of: main/services/approval-rules/rules.test.ts
//!
//! The rules page's resolution, store and gate steps (plan §3.5): Block wins, then the most
//! specific rule (site > tool > connector); a rule a Bot or a workspace owns answers only for that
//! owner; an Always-allow rule never reaches the person's Mac; in Never ask only Block rules apply.

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_approvals::approval_rules::APPROVAL_RULES_MAX;
use aiden_approvals::approval_rules::{
    ApprovalRule, ApprovalRuleDecision as D, ApprovalRuleOwner, ApprovalRuleSubject, ApprovalRuleTarget,
    approval_text_rules_for, normalize_approval_rules_document, parse_approval_rule_add_input,
    parse_approval_rule_change_input, resolve_approval_rule,
};
use aiden_approvals::rules_page::{
    ApprovalRuleBook, FileApprovalRuleStore, MemoryApprovalRuleStore, RuleBookError, file_approval_rule_store,
};
use aiden_approvals::{gate::GateDecision, gate::plan_action_gate};
use aiden_json::{Value, json};
use aiden_testkit::TempRoot;

fn rule(target: ApprovalRuleTarget, decision: D, owner: ApprovalRuleOwner, id: &str) -> ApprovalRule {
    ApprovalRule {
        id: id.to_owned(),
        target,
        decision,
        owner,
        hand_off: false,
        label: None,
        created_at: "2026-11-12T00:00:00.000Z".to_owned(),
    }
}

const MAC: ApprovalRuleOwner = ApprovalRuleOwner::Mac;

fn site(host: &str) -> ApprovalRuleTarget {
    ApprovalRuleTarget::Site { host: host.to_owned() }
}
fn tool(name: &str) -> ApprovalRuleTarget {
    ApprovalRuleTarget::Tool { tool: name.to_owned() }
}
fn connector(server: &str) -> ApprovalRuleTarget {
    ApprovalRuleTarget::Connector { server_id: server.to_owned() }
}
fn connector_tool(server: &str, name: &str) -> ApprovalRuleTarget {
    ApprovalRuleTarget::ConnectorTool { server_id: server.to_owned(), tool: name.to_owned() }
}
fn gmail_send() -> ApprovalRuleTarget {
    connector_tool("gmail", "send_email")
}
fn subject(value: Value) -> ApprovalRuleSubject {
    let object = value.as_object().expect("subject object");
    let connector = object.get("connector").and_then(|connector| {
        Some((connector.get("serverId")?.as_str()?.to_owned(), connector.get("tool")?.as_str()?.to_owned()))
    });
    ApprovalRuleSubject {
        tool: object.get("tool").and_then(Value::as_str).map(str::to_owned),
        connector,
        host: object.get("host").and_then(Value::as_str).map(str::to_owned),
        workspace_id: object.get("workspaceId").and_then(Value::as_str).map(str::to_owned),
        source_workspace_id: None,
        bot_id: object.get("botId").and_then(Value::as_str).map(str::to_owned),
    }
}

/// ts: Block wins over a more specific Allow, and over an Allow owned by the Bot
#[test]
fn block_wins_over_a_more_specific_allow_and_over_an_allow_owned_by_the_bot() {
    let rules = vec![
        rule(site("shop.example"), D::Allow, MAC.clone(), "r1"),
        rule(connector("gmail"), D::Block, MAC.clone(), "r2"),
        rule(gmail_send(), D::Allow, ApprovalRuleOwner::Bot { bot_id: "ada".into() }, "r3"),
    ];
    assert_eq!(
        resolve_approval_rule(
            &rules,
            &subject(json!({"connector": {"serverId": "gmail", "tool": "send_email"}, "botId": "ada"}))
        )
        .map(|found| found.decision),
        Some(D::Block)
    );
    let site_block = vec![
        rule(site("shop.example"), D::Allow, MAC.clone(), "r1"),
        rule(tool("browser_click"), D::Block, MAC.clone(), "r2"),
    ];
    assert_eq!(
        resolve_approval_rule(&site_block, &subject(json!({"tool": "browser_click", "host": "shop.example"})))
            .map(|found| found.decision),
        Some(D::Block)
    );
}

/// ts: without a Block, the most specific rule decides: site, then tool, then connector
#[test]
fn without_a_block_the_most_specific_rule_decides_site_then_tool_then_connector() {
    let connector_rule = rule(connector("gmail"), D::Allow, MAC.clone(), "r1");
    let tool_rule = rule(gmail_send(), D::Ask, MAC.clone(), "r2");
    assert_eq!(
        resolve_approval_rule(
            &[connector_rule.clone(), tool_rule.clone()],
            &subject(json!({"connector": {"serverId": "gmail", "tool": "send_email"}}))
        )
        .map(|found| found.rule.id.clone()),
        Some("r2".to_owned())
    );
    assert_eq!(
        resolve_approval_rule(
            &[connector_rule, tool_rule],
            &subject(json!({"connector": {"serverId": "gmail", "tool": "list_threads"}}))
        )
        .map(|found| found.decision),
        Some(D::Allow)
    );

    let site_rule = rule(site("example.com"), D::Allow, MAC.clone(), "r1");
    let click = rule(tool("browser_click"), D::Ask, MAC.clone(), "r2");
    assert_eq!(
        resolve_approval_rule(
            &[click.clone(), site_rule.clone()],
            &subject(json!({"tool": "browser_click", "host": "www.shop.example.com"}))
        )
        .map(|found| found.decision),
        Some(D::Allow)
    );
    assert_eq!(
        resolve_approval_rule(
            &[click.clone(), site_rule.clone()],
            &subject(json!({"tool": "browser_click", "host": "example.org"}))
        )
        .map(|found| found.decision),
        Some(D::Ask)
    );
    assert_eq!(
        resolve_approval_rule(&[click, site_rule], &subject(json!({"tool": "browser_type", "host": "notexample.com"}))),
        None
    );
}

/// ts: a rule a Bot or a workspace owns answers only for that owner, and beats the Mac's at equal specificity
#[test]
fn a_rule_a_bot_or_a_workspace_owns_answers_only_for_that_owner_and_beats_the_macs_at_equal_specificity() {
    let legacy = rule(gmail_send(), D::Allow, ApprovalRuleOwner::Bot { bot_id: "ada".into() }, "r1");
    let own = rule(gmail_send(), D::Allow, ApprovalRuleOwner::Workspace { workspace_id: "w1".into() }, "r2");
    let mac = rule(gmail_send(), D::Ask, MAC.clone(), "r3");
    let rules = vec![mac, legacy, own];
    let connector = |bot: Option<&str>, workspace: Option<&str>| {
        let mut value = json!({"connector": {"serverId": "gmail", "tool": "send_email"}});
        let object = value.as_object_mut().expect("object");
        if let Some(bot) = bot {
            object.insert("botId", Value::from(bot));
        }
        if let Some(workspace) = workspace {
            object.insert("workspaceId", Value::from(workspace));
        }
        subject(value)
    };
    assert_eq!(
        resolve_approval_rule(&rules, &connector(Some("ada"), None)).map(|r| r.rule.id.clone()),
        Some("r1".into())
    );
    assert_eq!(
        resolve_approval_rule(&rules, &connector(Some("jo"), None)).map(|r| r.rule.id.clone()),
        Some("r3".into())
    );
    assert_eq!(
        resolve_approval_rule(&rules, &connector(None, Some("w1"))).map(|r| r.rule.id.clone()),
        Some("r2".into())
    );
    assert_eq!(
        resolve_approval_rule(&rules, &connector(None, Some("w2"))).map(|r| r.rule.id.clone()),
        Some("r3".into())
    );
    assert_eq!(
        resolve_approval_rule(&[rules[1].clone()], &connector(None, Some("ada"))),
        None,
        "a Bot id is never a workspace id"
    );
    assert_eq!(resolve_approval_rule(&[rules[1].clone()], &connector(None, None)), None);
}

/// ts: natural-language rules are for Bots, matched by their owner only
#[test]
fn natural_language_rules_are_for_bots_matched_by_their_owner_only() {
    let mine = rule(
        ApprovalRuleTarget::Text { text: "book a flight".into() },
        D::Ask,
        ApprovalRuleOwner::Bot { bot_id: "ada".into() },
        "r1",
    );
    let all = rule(ApprovalRuleTarget::Text { text: "post on social media".into() }, D::Block, MAC.clone(), "r2");
    assert_eq!(resolve_approval_rule(&[mine.clone(), all.clone()], &subject(json!({"tool": "book a flight"}))), None);
    assert_eq!(
        approval_text_rules_for(&[mine.clone(), all.clone()], "ada")
            .iter()
            .map(|rule| rule.id.clone())
            .collect::<Vec<_>>(),
        vec!["r1".to_owned(), "r2".to_owned()]
    );
    assert_eq!(
        approval_text_rules_for(&[mine, all], "jo").iter().map(|rule| rule.id.clone()).collect::<Vec<_>>(),
        vec!["r2".to_owned()]
    );
}

/// ts: a stored document never widens: words cannot allow, Do it myself needs an Ask rule in words, duplicates keep the stricter rule
#[test]
fn a_stored_document_never_widens_words_cannot_allow_do_it_myself_needs_an_ask_rule_in_words_duplicates_keep_the_stricter_rule()
 {
    let document = normalize_approval_rules_document(&json!({
        "version": 1,
        "rules": [
            { "id": "a", "target": { "kind": "text", "text": "book a flight" }, "decision": "allow", "owner": { "kind": "mac" }, "createdAt": "2026-11-12T00:00:00Z" },
            { "id": "b", "target": { "kind": "tool", "tool": "browser_click" }, "decision": "ask", "owner": { "kind": "mac" }, "handOff": true, "createdAt": "2026-11-12T00:00:00Z" },
            { "id": "c", "target": { "kind": "site", "host": "WWW.Shop.Example" }, "decision": "allow", "owner": { "kind": "mac" }, "createdAt": "2026-11-12T00:00:00Z" },
            { "id": "d", "target": { "kind": "site", "host": "shop.example" }, "decision": "block", "owner": { "kind": "mac" }, "createdAt": "2026-11-12T00:00:00Z" },
            { "id": "e", "target": { "kind": "tool", "tool": "x" }, "decision": "allow", "owner": { "kind": "team" }, "createdAt": "2026-11-12T00:00:00Z" },
            { "id": "f", "target": { "kind": "text", "text": "pay\u{202E}a bill" }, "decision": "ask", "owner": { "kind": "mac" }, "createdAt": "2026-11-12T00:00:00Z" }
        ]
    }));
    assert_eq!(
        document.rules.iter().map(|rule| (rule.id.clone(), rule.decision, rule.hand_off)).collect::<Vec<_>>(),
        vec![("b".to_owned(), D::Ask, false), ("c".to_owned(), D::Block, false)]
    );
    assert_eq!(document.rules[1].target, site("shop.example"));
    assert_eq!(
        normalize_approval_rules_document(&json!({"version": 2, "rules": []})).rules,
        Vec::<ApprovalRule>::new()
    );
}

/// ts: the book adds one rule per owner and target, changes and removes it, and keeps its cap
#[test]
fn the_book_adds_one_rule_per_owner_and_target_changes_and_removes_it_and_keeps_its_cap() {
    let store = Arc::new(MemoryApprovalRuleStore::default());
    let ids = Arc::new(Mutex::new(0));
    let next_id = {
        let ids = ids.clone();
        move || {
            let mut value = ids.lock().unwrap();
            *value += 1;
            format!("id{}", *value)
        }
    };
    let book = ApprovalRuleBook::with(store, Box::new(|| 1_786_000_000_000), Box::new(next_id));
    let changes = Arc::new(AtomicUsize::new(0));
    let counter = changes.clone();
    book.on_change(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    let first = book
        .add(&aiden_approvals::approval_rules::ApprovalRuleAddInput {
            target: site("shop.example"),
            decision: D::Allow,
            owner: Some(MAC.clone()),
            hand_off: false,
            label: None,
        })
        .expect("first");
    let again = book
        .add(&aiden_approvals::approval_rules::ApprovalRuleAddInput {
            target: site("shop.example"),
            decision: D::Block,
            owner: Some(MAC.clone()),
            hand_off: false,
            label: None,
        })
        .expect("again");
    assert_eq!(again.id, first.id);
    assert_eq!(book.list().expect("list").len(), 1);
    assert_eq!(book.list().expect("list")[0].decision, D::Block);
    let words = book
        .add(&aiden_approvals::approval_rules::ApprovalRuleAddInput {
            target: ApprovalRuleTarget::Text { text: "book a flight".into() },
            decision: D::Ask,
            owner: Some(MAC.clone()),
            hand_off: true,
            label: None,
        })
        .expect("words");
    assert!(words.hand_off);
    assert!(book.change(&words.id, Some(D::Block), None).expect("change"));
    assert!(
        !book.list().expect("list").into_iter().find(|rule| rule.id == words.id).expect("words").hand_off,
        "Block clears Do it myself"
    );
    assert!(book.change(&words.id, Some(D::Allow), None).is_err());
    let error = book.change(&first.id, None, Some(true)).expect_err("hand off");
    assert!(error.to_string().contains("Always ask rule in your own words"), "{error}");
    assert!(book.remove(&first.id).expect("remove"));
    assert!(!book.remove(&first.id).expect("remove again"));
    assert_eq!(changes.load(Ordering::SeqCst), 5, "three adds, one change, one removal");

    let count = Arc::new(Mutex::new(0usize));
    let cap_ids = {
        let count = count.clone();
        move || {
            let mut value = count.lock().unwrap();
            *value += 1;
            format!("x{value}")
        }
    };
    let full = ApprovalRuleBook::with(Arc::new(MemoryApprovalRuleStore::default()), Box::new(|| 0), Box::new(cap_ids));
    for index in 0..APPROVAL_RULES_MAX {
        full.add(&aiden_approvals::approval_rules::ApprovalRuleAddInput {
            target: tool(&format!("t{index}")),
            decision: D::Ask,
            owner: Some(MAC.clone()),
            hand_off: false,
            label: None,
        })
        .expect("add");
    }
    assert!(matches!(
        full.add(&aiden_approvals::approval_rules::ApprovalRuleAddInput {
            target: tool("one-more"),
            decision: D::Ask,
            owner: Some(MAC.clone()),
            hand_off: false,
            label: None,
        }),
        Err(RuleBookError::Limit)
    ));
}

/// ts: the book forgets a deleted owner's rules and nobody else's
#[test]
fn the_book_forgets_a_deleted_owners_rules_and_nobody_elses() {
    let book = ApprovalRuleBook::new(Arc::new(MemoryApprovalRuleStore::default()));
    book.add(&aiden_approvals::approval_rules::ApprovalRuleAddInput {
        target: tool("browser_click"),
        decision: D::Block,
        owner: Some(ApprovalRuleOwner::Bot { bot_id: "ada".into() }),
        hand_off: false,
        label: None,
    })
    .expect("ada");
    book.add(&aiden_approvals::approval_rules::ApprovalRuleAddInput {
        target: tool("browser_click"),
        decision: D::Block,
        owner: Some(ApprovalRuleOwner::Bot { bot_id: "jo".into() }),
        hand_off: false,
        label: None,
    })
    .expect("jo");
    book.add(&aiden_approvals::approval_rules::ApprovalRuleAddInput {
        target: tool("browser_click"),
        decision: D::Allow,
        owner: Some(MAC.clone()),
        hand_off: false,
        label: None,
    })
    .expect("mac");
    assert_eq!(book.forget_owner(&ApprovalRuleOwner::Bot { bot_id: "ada".into() }).expect("forget"), 1);
    assert_eq!(
        book.list().expect("list").into_iter().map(|rule| rule.owner).collect::<Vec<_>>(),
        vec![ApprovalRuleOwner::Bot { bot_id: "jo".into() }, MAC]
    );
}

/// ts: Add and Change inputs are strict: no Bot owner from the page, no allow in words, no unknown fields
#[test]
fn add_and_change_inputs_are_strict_no_bot_owner_from_the_page_no_allow_in_words_no_unknown_fields() {
    assert_eq!(
        parse_approval_rule_add_input(&json!({
            "target": { "kind": "site", "host": "https://www.Shop.example/cart" },
            "decision": "block"
        }))
        .expect("valid"),
        aiden_approvals::approval_rules::ApprovalRuleAddInput {
            target: site("shop.example"),
            decision: D::Block,
            owner: None,
            hand_off: false,
            label: None,
        }
    );
    for input in [
        json!({"target": {"kind": "text", "text": "book a flight"}, "decision": "allow"}),
        json!({"target": {"kind": "tool", "tool": "browser_click"}, "decision": "allow", "owner": {"kind": "bot", "botId": "ada"}}),
        json!({"target": {"kind": "tool", "tool": "browser_click"}, "decision": "allow", "scope": "everything"}),
        json!({"target": {"kind": "site", "host": "localhost"}, "decision": "allow"}),
        json!({"target": {"kind": "tool", "tool": "a b"}, "decision": "allow"}),
        json!({"target": {"kind": "tool", "tool": "share_image"}, "decision": "allow"}),
        json!({"target": {"kind": "tool", "tool": "generate_image"}, "decision": "allow"}),
    ] {
        assert!(parse_approval_rule_add_input(&input).is_err(), "{input:?}");
    }
    assert!(parse_approval_rule_change_input(&json!({"ref": {"source": "rule", "id": "r1"}})).is_err());
    assert!(
        parse_approval_rule_change_input(&json!({
            "ref": {"source": "bot-allow", "botId": "ada", "entryId": "e", "extra": 1},
            "decision": "ask"
        }))
        .is_err()
    );
    let change = parse_approval_rule_change_input(&json!({
        "ref": {"source": "workspace-mac", "workspaceId": "w1", "grant": "shell"},
        "decision": "ask"
    }))
    .expect("valid");
    assert_eq!(change.decision, Some(D::Ask));
    assert_eq!(
        change.row_ref,
        aiden_approvals::approval_rules::ApprovalRuleRowRef::WorkspaceMac {
            workspace_id: "w1".into(),
            grant: aiden_approvals::approval_mode::MacGrantClass::Shell
        }
    );
}

fn short(mode: &str, action: Value) -> String {
    let context = json!({"surface": "workspace", "access": "ask", "mode": mode});
    let ctx = aiden_json::from_value_ref(&context).expect("context");
    let act = aiden_json::from_value_ref(&action).expect("action");
    let decision = plan_action_gate(&ctx, &act);
    let value = aiden_json::to_value(&decision).expect("decision");
    let outcome = value.get("outcome").and_then(Value::as_str).unwrap_or_default();
    let step = value.get("step").and_then(Value::as_str).unwrap_or_default().to_owned();
    match outcome {
        "block" => format!("block:{}", value.get("reason").and_then(Value::as_str).unwrap_or_default()),
        "allow" => format!("allow:{}", value.get("via").and_then(Value::as_str).unwrap_or(step.as_str())),
        other => format!("{other}@{step}"),
    }
}

fn send() -> Value {
    json!({"toolName": "gmail_send_email", "consequential": true})
}
fn read() -> Value {
    json!({"toolName": "gmail_list_threads"})
}
fn shell() -> Value {
    json!({"toolName": "run_command", "consequential": true, "mac": true, "macClass": "shell"})
}
fn share() -> Value {
    json!({"toolName": "share_image", "explicitOnly": true})
}
fn with(base: Value, extra: Value) -> Value {
    let mut base = base;
    let (Some(target), Some(source)) = (base.as_object_mut(), extra.as_object()) else {
        return base;
    };
    for (key, value) in source {
        target.insert(key.clone(), value.clone());
    }
    base
}

/// ts: gate: a Block rule refuses in every mode, before explicit-only and the Mac
#[test]
fn gate_a_block_rule_refuses_in_every_mode_before_explicit_only_and_the_mac() {
    for mode in ["ask", "auto", "never"] {
        for action in [send(), read(), shell(), share(), with(shell(), json!({"macGranted": true}))] {
            let name = action.get("toolName").and_then(Value::as_str).unwrap_or_default().to_owned();
            assert_eq!(short(mode, with(action, json!({"pageRule": "block"}))), "block:rule", "{mode} {name}");
        }
    }
}

/// ts: gate: an Ask rule asks in Ask and Auto, even for a read, and does not apply in Never ask
#[test]
fn gate_an_ask_rule_asks_in_ask_and_auto_even_for_a_read_and_does_not_apply_in_never_ask() {
    assert_eq!(short("ask", with(read(), json!({"pageRule": "ask"}))), "ask@ask-rule");
    assert_eq!(short("auto", with(send(), json!({"pageRule": "ask"}))), "ask@ask-rule", "never judged into running");
    assert_eq!(short("never", with(send(), json!({"pageRule": "ask"}))), "allow:never-ask");
    assert_eq!(
        short("ask", with(with(shell(), json!({"macGranted": true})), json!({"pageRule": "ask"}))),
        "ask@ask-rule",
        "asks even where the workspace allowed the shell"
    );
    assert_eq!(short("never", share()), "ask@explicit-only");
    assert_eq!(
        short("never", with(share(), json!({"pageRule": "allow"}))),
        "ask@explicit-only",
        "an Allow rule never skips an explicit-only card"
    );
    let routine = plan_action_gate(
        &aiden_json::from_value_ref(
            &json!({"surface": "bot", "access": "ask", "mode": "ask", "attendance": "routine"}),
        )
        .expect("ctx"),
        &aiden_json::from_value_ref(&with(read(), json!({"pageRule": "ask"}))).expect("action"),
    );
    assert_eq!(
        routine,
        GateDecision::Block {
            step: aiden_approvals::gate::GateStep::AskRule,
            reason: aiden_approvals::gate::GateBlockReason::UnattendedRule
        }
    );
}

/// ts: gate: an Allow rule runs a consequential action without a card, but never the person's Mac
#[test]
fn gate_an_allow_rule_runs_a_consequential_action_without_a_card_but_never_the_persons_mac() {
    assert_eq!(short("ask", with(send(), json!({"pageRule": "allow"}))), "allow:rule");
    assert_eq!(short("auto", with(send(), json!({"pageRule": "allow"}))), "allow:rule");
    assert_eq!(short("ask", with(shell(), json!({"pageRule": "allow"}))), "ask@consequential");
    assert_eq!(short("auto", with(shell(), json!({"pageRule": "allow"}))), "ask@consequential");
    assert_eq!(
        short(
            "ask",
            with(with(send(), json!({"rule": {"behavior": "hand_off", "locked": true}})), json!({"pageRule": "allow"}))
        ),
        "hand-off@money",
        "money stays with the person"
    );
    assert_eq!(
        short(
            "ask",
            with(with(send(), json!({"rule": {"behavior": "ask", "locked": false}})), json!({"pageRule": "allow"}))
        ),
        "ask@ask-rule",
        "a Bot's own Ask first rule still asks"
    );
}

fn rules_dir(contents: Option<&str>) -> (TempRoot, Arc<FileApprovalRuleStore>) {
    let root = TempRoot::new();
    if let Some(contents) = contents {
        fs::write(root.path().join("approval-rules.json"), contents).expect("write");
    }
    let dir = root.path().to_path_buf();
    let store = file_approval_rule_store(move || dir.clone(), || 1_786_000_000_000);
    (root, Arc::new(store))
}

const BLOCK_BANK: &str = r#"{"id":"r1","target":{"kind":"site","host":"bank.example"},"decision":"block","owner":{"kind":"mac"},"createdAt":"2026-11-12T00:00:00.000Z"}"#;

/// ts: ${name} is never read around or written over, until the person sets it aside
#[test]
fn an_unreadable_file_is_never_read_around_or_written_over_until_the_person_sets_it_aside() {
    let cases = [
        ("a file that doesn't parse", format!(r#"{{"version":1,"rules":[{BLOCK_BANK}"#)),
        ("a file from a newer Aiden", format!(r#"{{"version":2,"rules":[{BLOCK_BANK}],"groups":[]}}"#)),
        (
            "a file holding a rule this Aiden can't read",
            format!(
                r#"{{"version":1,"rules":[{BLOCK_BANK},{{"id":"r2","target":{{"kind":"app","app":"Mail"}},"decision":"block","owner":{{"kind":"mac"}},"createdAt":"2026-11-12T00:00:00.000Z"}}]}}"#
            ),
        ),
    ];
    for (name, contents) in cases {
        let (root, store) = rules_dir(Some(&contents));
        let book = ApprovalRuleBook::new(store);
        assert_eq!(book.list().unwrap_err(), RuleBookError::Unreadable, "{name}");
        assert!(!book.readable(), "{name}");
        assert!(
            book.add(&aiden_approvals::approval_rules::ApprovalRuleAddInput {
                target: tool("browser_click"),
                decision: D::Allow,
                owner: Some(MAC.clone()),
                hand_off: false,
                label: None,
            })
            .is_err(),
            "{name}"
        );
        book.refresh().expect("refresh");
        assert_eq!(
            book.list().unwrap_err(),
            RuleBookError::Unreadable,
            "Try again reads the same file the same way ({name})"
        );
        assert_eq!(
            fs::read_to_string(root.path().join("approval-rules.json")).expect("read"),
            contents,
            "the file is untouched ({name})"
        );

        book.set_aside().expect("set aside");
        assert_eq!(book.list().expect("list"), vec![], "{name}");
        let aside: Vec<_> = fs::read_dir(root.path())
            .expect("dir")
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("approval-rules.json.unreadable-"))
            .collect();
        assert_eq!(aside.len(), 1, "{name}");
        assert_eq!(
            fs::read_to_string(aside[0].path()).expect("aside bytes"),
            contents,
            "the bytes are kept beside it ({name})"
        );
        book.add(&aiden_approvals::approval_rules::ApprovalRuleAddInput {
            target: site("bank.example"),
            decision: D::Block,
            owner: Some(MAC.clone()),
            hand_off: false,
            label: None,
        })
        .expect("add after aside");
        let dir = root.path().to_path_buf();
        let reopened = ApprovalRuleBook::new(Arc::new(file_approval_rule_store(move || dir.clone(), || 0)));
        assert_eq!(
            reopened.list().expect("reopen").iter().map(|rule| rule.decision).collect::<Vec<_>>(),
            vec![D::Block],
            "{name}"
        );
    }
}

/// ts: a readable file is never set aside, and its rules come back on the next launch
#[test]
fn a_readable_file_is_never_set_aside_and_its_rules_come_back_on_the_next_launch() {
    let contents = format!(r#"{{"version":1,"rules":[{BLOCK_BANK}]}}"#);
    let (root, store) = rules_dir(Some(&contents));
    let book = ApprovalRuleBook::new(store);
    book.set_aside().expect("set aside");
    assert_eq!(
        book.list().expect("list").into_iter().map(|rule| rule.target).collect::<Vec<_>>(),
        vec![site("bank.example")]
    );
    let mut names: Vec<String> = fs::read_dir(root.path())
        .expect("dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, vec!["approval-rules.json".to_owned()]);
}

/// ts: the book refuses a rule it couldn't read back, so nothing it saves is lost on the next launch
#[test]
fn the_book_refuses_a_rule_it_couldnt_read_back_so_nothing_it_saves_is_lost_on_the_next_launch() {
    let book = ApprovalRuleBook::new(Arc::new(MemoryApprovalRuleStore::default()));
    for target in [
        ApprovalRuleTarget::Text { text: "pay \u{202E}a bill".into() },
        ApprovalRuleTarget::Text { text: "x".repeat(121) },
        site("localhost"),
        tool("create event"),
    ] {
        let error = book
            .add(&aiden_approvals::approval_rules::ApprovalRuleAddInput {
                target: target.clone(),
                decision: D::Block,
                owner: Some(MAC.clone()),
                hand_off: false,
                label: None,
            })
            .expect_err("refused");
        assert!(error.to_string().contains("can’t be saved"), "{target:?}: {error}");
    }
    let family = book
        .add(&aiden_approvals::approval_rules::ApprovalRuleAddInput {
            target: ApprovalRuleTarget::Text { text: "message my family 👩‍👧".into() },
            decision: D::Block,
            owner: Some(MAC.clone()),
            hand_off: false,
            label: None,
        })
        .expect("family");
    assert_eq!(family.target, ApprovalRuleTarget::Text { text: "message my family 👩‍👧".into() });
    let long = book
        .add(&aiden_approvals::approval_rules::ApprovalRuleAddInput {
            target: ApprovalRuleTarget::Text { text: "🛫".repeat(120) },
            decision: D::Ask,
            owner: Some(MAC.clone()),
            hand_off: false,
            label: None,
        })
        .expect("long");
    let ApprovalRuleTarget::Text { text } = long.target else { panic!("text") };
    assert_eq!(text.chars().count(), 120, "counted in characters, as a Bot's editor counts");
}

/// ts: gate: a rules file that can't be read asks once in every mode, and an unattended run refuses
#[test]
fn gate_a_rules_file_that_cant_be_read_asks_once_in_every_mode_and_an_unattended_run_refuses() {
    for mode in ["ask", "auto", "never"] {
        assert_eq!(short(mode, with(read(), json!({"pageRule": "unreadable"}))), "ask@explicit-only", "{mode}");
        assert_eq!(short(mode, with(send(), json!({"pageRule": "unreadable"}))), "ask@explicit-only", "{mode}");
    }
    let routine = plan_action_gate(
        &aiden_json::from_value_ref(
            &json!({"surface": "bot", "access": "ask", "mode": "never", "attendance": "routine"}),
        )
        .expect("ctx"),
        &aiden_json::from_value_ref(&with(read(), json!({"pageRule": "unreadable"}))).expect("action"),
    );
    assert_eq!(decision_outcome(&routine), "block");
}

fn decision_outcome(decision: &GateDecision) -> &'static str {
    decision.outcome()
}

/// rust-only: Node has no lock to hold while it calls a listener.
#[test]
fn a_listener_may_stop_listening_while_it_is_told_of_a_change() {
    let store = Arc::new(MemoryApprovalRuleStore::default());
    let book = Arc::new(ApprovalRuleBook::with(store, Box::new(|| 1_786_000_000_000), Box::new(|| "id1".to_owned())));
    let changes = Arc::new(AtomicUsize::new(0));
    let (listening, counter) = (Arc::downgrade(&book), changes.clone());
    let id = Arc::new(AtomicUsize::new(0));
    let own = Arc::clone(&id);
    let subscribed = book.on_change(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        if let Some(book) = listening.upgrade() {
            book.off_change(own.load(Ordering::SeqCst) as u64);
        }
    });
    id.store(usize::try_from(subscribed).unwrap(), Ordering::SeqCst);
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for decision in [D::Allow, D::Block] {
            book.add(&aiden_approvals::approval_rules::ApprovalRuleAddInput {
                target: site("shop.example"),
                decision,
                owner: Some(MAC.clone()),
                hand_off: false,
                label: None,
            })
            .unwrap();
        }
        done.send(()).ok();
    });
    assert!(wait.recv_timeout(std::time::Duration::from_secs(5)).is_ok(), "the listener hangs");
    assert_eq!(changes.load(Ordering::SeqCst), 1);
}
