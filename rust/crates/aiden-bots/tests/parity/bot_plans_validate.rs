//! port-of: main/services/bot-plans/validate.test.ts

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use aiden_bots::plans::{
    BotAuthoritySnapshot, BotPlanItem, BotPlanValidation, BotPlanValidationContext, BotToolFacts, FilesMode,
    McpAnnotations, McpToolDescriptor, McpToolGrant, ToolEffect, validate_bot_plan_proposal,
};
use aiden_bots::plans::{
    BotPlanAccessPort, PlanAccessGrant, PlanFileAccess, PlanScope, bot_plan_proposal_fingerprint,
    bot_plan_rule_fingerprint,
};
use aiden_bots::rules::types::{BotRule, BotRuleBehavior, default_bot_rules};
use serde_json::{Value, json};

const SEND_EMAIL_TOOL: &str = "mail__send_email";
const READ_INBOX_TOOL: &str = "mail__read_inbox";
const MAIL_SERVER_ID: &str = "conn-mail";

fn mail_tool(tool_id: &str, name: &str, effect: ToolEffect) -> McpToolGrant {
    McpToolGrant {
        tool_id: tool_id.to_owned(),
        name: name.to_owned(),
        effect,
        input_schema_fingerprint: format!("{name}-in"),
        output_schema_fingerprint: format!("{name}-out"),
        effect_fingerprint: format!("{name}-effect"),
        exact_fingerprint: format!("{name}-exact"),
    }
}

fn test_authority(home: &Path, browser: bool, shell: bool) -> BotAuthoritySnapshot {
    let metadata = std::fs::metadata(home).unwrap();
    use std::os::unix::fs::MetadataExt;
    let connection = aiden_bots::plans::ConnectionAuthority {
        source_id: MAIL_SERVER_ID.to_owned(),
        connection_fingerprint: "conn-fp".to_owned(),
        toolset_fingerprint: "toolset-fp".to_owned(),
        exact_fingerprint: "conn-exact".to_owned(),
        tools: vec![
            mail_tool("tool-send", "send_email", ToolEffect::Mutating),
            mail_tool("tool-read", "read_inbox", ToolEffect::Read),
        ],
    };
    let provider = aiden_bots::plans::ProviderAuthority {
        source_provider_id: "faux".to_owned(),
        source_model_id: "faux-model".to_owned(),
        connection_fingerprint: "p".to_owned(),
        provider_exact_fingerprint: "p".to_owned(),
        model_fingerprint: "m".to_owned(),
        model_exact_fingerprint: "m".to_owned(),
    };
    BotAuthoritySnapshot {
        audience_id: "desktop:local".to_owned(),
        bot_id: "bot-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        access_mode: aiden_bots::plans::AccessMode::Custom,
        bot_policy: aiden_bots::plans::PolicyRevision { revision: "1".to_owned(), epoch: "epoch:1".to_owned() },
        chat_policy: aiden_bots::plans::ChatPolicy {
            mode: "custom".to_owned(),
            revision: "1".to_owned(),
            epoch: "epoch:1".to_owned(),
        },
        catalog_revision: "catalog-1".to_owned(),
        provider: provider.clone(),
        vision_provider: None,
        files: aiden_bots::plans::FileAuthority {
            mode: FilesMode::Off,
            bot_home: false,
            full_mac: None,
            approved_locations: Vec::new(),
        },
        shell: aiden_bots::plans::ShellAuthority {
            enabled: shell,
            shell_fingerprint: shell.then(|| "s".to_owned()),
            exact_fingerprint: shell.then(|| "s".to_owned()),
        },
        connections: vec![connection],
        skills: Vec::new(),
        other_capabilities: if browser {
            vec![aiden_bots::plans::OtherCapabilityAuthority {
                kind: "browser".to_owned(),
                capability_fingerprint: "browser".to_owned(),
                exact_fingerprint: "browser".to_owned(),
            }]
        } else {
            Vec::new()
        },
        managed_home: aiden_bots::plans::ManagedHomeAuthority {
            bot_id: "bot-1".to_owned(),
            workspace_id: "bot-home-1".to_owned(),
            created_at: 1,
            incarnation: aiden_bots::plans::WorkspaceIncarnation {
                device: metadata.dev().to_string(),
                inode: metadata.ino().to_string(),
            },
        },
        working_directory: home.to_string_lossy().into_owned(),
    }
}

fn facts(authority: BotAuthoritySnapshot) -> BotToolFacts {
    let connection_tools = authority.connections[0].tools.clone();
    let tools = BTreeMap::from([
        (SEND_EMAIL_TOOL.to_owned(), connection_tools[0].clone()),
        (READ_INBOX_TOOL.to_owned(), connection_tools[1].clone()),
    ]);
    BotToolFacts::new(authority, false, 0, false).with_mcp_tools(tools).with_mcp_tool_descriptor(Some(Arc::new(
        |name: &str| {
            Ok((name == SEND_EMAIL_TOOL).then(|| McpToolDescriptor {
                name: "send_email".to_owned(),
                input_schema: json!({ "type": "object" }),
                annotations: Some(McpAnnotations {
                    title: Some("Send email".to_owned()),
                    read_only_hint: Some(false),
                    destructive_hint: None,
                    open_world_hint: None,
                }),
                description: None,
            }))
        },
    )))
}

struct Context {
    facts: BotToolFacts,
    rules: Vec<BotRule>,
    access: Option<Box<dyn BotPlanAccessPort>>,
}

fn context(browser: bool, shell: bool, access: Option<Box<dyn BotPlanAccessPort>>) -> Context {
    Context { facts: facts(test_authority(&std::env::temp_dir(), browser, shell)), rules: default_bot_rules(), access }
}

fn validate(context: &Context, covers: Vec<Value>) -> BotPlanValidation {
    let input = input_value(covers);
    let validation = BotPlanValidationContext {
        bot_id: "b".to_owned(),
        facts: context.facts.clone(),
        policy_revision: "p1".to_owned(),
        binding_revision: "b1".to_owned(),
        rules: context.rules.clone(),
        access: context.access.as_deref(),
    };
    validate_bot_plan_proposal(&input, &validation)
}

fn input_value(covers: Vec<Value>) -> Value {
    json!({
        "title": "Prepare the week",
        "why": "Keep things organized",
        "steps": [{ "text": "Arrange things" }],
        "covers": covers,
    })
}

fn connector() -> Value {
    json!({ "connector": "Mail", "action": "send updates", "tools": [SEND_EMAIL_TOOL], "max": 5 })
}

fn authorization_value() -> Value {
    json!({
        "policyRevision": "p1",
        "requestIds": ["req-1"],
        "target": "folder",
        "root": "/outside",
        "identity": { "device": "1", "inode": "2" },
        "choices": ["not_now", "once"],
    })
}

struct FakeAccess {
    outside: Option<Value>,
}

impl BotPlanAccessPort for FakeAccess {
    fn scope_of(&self, _bot_id: &str, _path: &str, _required: PlanFileAccess) -> PlanScope {
        match &self.outside {
            Some(authorization) => PlanScope::Outside { authorization: authorization.clone() },
            None => PlanScope::Invalid,
        }
    }

    fn allow_once(&self, _bot_id: &str, _grant: PlanAccessGrant) -> Result<(), aiden_bots::plans::PlanError> {
        Ok(())
    }

    fn revoke_plan(&self, _bot_id: &str, _plan_id: &str) {}
}

fn access_scope(outside: Option<Value>) -> Box<dyn BotPlanAccessPort> {
    Box::new(FakeAccess { outside })
}

/// ts: mutating tool captures live server identity, descriptor title and cap
#[test]
fn mutating_tool_captures_live_server_identity_descriptor_title_and_cap() {
    let result = validate(&context(false, false, None), vec![connector()]);
    assert_eq!(result.is_ok(), true);
    let proposal = result.proposal().unwrap();
    assert_eq!(
        proposal.items,
        vec![BotPlanItem::Connector {
            id: "i1".to_owned(),
            app: "Mail".to_owned(),
            action: "send updates".to_owned(),
            max: 5,
            tools: vec![aiden_bots::plans::BotPlanTool {
                model_name: SEND_EMAIL_TOOL.to_owned(),
                server_id: MAIL_SERVER_ID.to_owned(),
                remote_name: "send_email".to_owned(),
                title: "Send email".to_owned(),
            }],
        }]
    );
    assert_eq!(proposal.authorization.proposal_fingerprint, bot_plan_proposal_fingerprint(proposal));
    // TS also asserts `Object.isFrozen(items[0])`; Rust returns an owned value with no observable
    // frozen flag, so the immutable-proposal claim is the matching fingerprint above.
    assert_eq!(proposal.items.len(), 1);
}

/// ts: read-only and ungranted tools report each refusal without partial approval
#[test]
fn read_only_and_ungranted_tools_report_each_refusal_without_partial_approval() {
    let result = validate(
        &context(false, false, None),
        vec![json!({
            "connector": "Mail",
            "action": "send updates",
            "tools": [READ_INBOX_TOOL, "missing__tool"],
            "max": 5,
        })],
    );
    assert_eq!(result.is_ok(), false);
    let problems = result.problems().unwrap();
    assert_eq!(problems.len(), 2);
    assert!(problems[0].contains("doesn't need approval"));
}

/// ts: locked, hand-off, unknown and Computer Use declarations are refused
#[test]
fn locked_hand_off_unknown_and_computer_use_declarations_are_refused() {
    let mut c = context(false, false, None);
    c.rules = c
        .rules
        .iter()
        .map(|rule| {
            if rule.id == "default.purchase" {
                BotRule { behavior: BotRuleBehavior::HandOff, ..rule.clone() }
            } else {
                rule.clone()
            }
        })
        .collect();
    let result = validate(
        &c,
        vec![
            json!({ "rule": "locked.money" }),
            json!({ "rule": "default.purchase" }),
            json!({ "rule": "absent" }),
            json!({ "connector": "Mail", "action": "send updates", "tools": ["computer_use"], "max": 5 }),
        ],
    );
    assert_eq!(result.is_ok(), false);
    let problems = result.problems().unwrap();
    assert_eq!(problems.len(), 4);
    assert!(problems.iter().any(|problem| problem.contains("always asks on its own card")));
    let allowed = validate(&context(false, false, None), vec![json!({ "rule": "make a purchase or booking" })]);
    assert_eq!(allowed.is_ok(), true);
    match &allowed.proposal().unwrap().items[0] {
        BotPlanItem::Rule { rule_id, .. } => assert_eq!(rule_id, "default.purchase"),
        other => panic!("expected a rule item, got {other:?}"),
    }
}

/// ts: outside folder captures immutable pinned authorization and only one is allowed
#[test]
fn outside_folder_captures_immutable_pinned_authorization_and_only_one_is_allowed() {
    let access = aiden_bots::plans::bot_access_authorization_of(&authorization_value()).unwrap();
    let result = validate(
        &context(false, false, Some(access_scope(Some(authorization_value())))),
        vec![json!({ "files": "~/Taxes", "action": "read" })],
    );
    assert_eq!(result.is_ok(), true);
    let proposal = result.proposal().unwrap();
    assert_eq!(
        proposal.items,
        vec![BotPlanItem::Files {
            id: "i1".to_owned(),
            path: "/outside".to_owned(),
            access: PlanFileAccess::Read,
            grant: true,
        }]
    );
    assert_eq!(proposal.authorization.folder.as_ref(), Some(&access));
    // TS's `assert.notEqual(folder, authorization)` is object identity; Rust returns an owned,
    // re-validated clone, which the type system already guarantees is not the caller's value.
    assert_eq!(proposal.authorization.folder.as_ref().unwrap().root, "/outside");

    for broken in [context(false, false, None), context(false, false, Some(access_scope(Some(Value::Null))))] {
        assert_eq!(validate(&broken, vec![json!({ "files": "/outside", "action": "write" })]).is_ok(), false);
    }
    assert_eq!(
        validate(
            &context(false, false, Some(access_scope(Some(authorization_value())))),
            vec![json!({ "files": "/outside", "action": "write" }), json!({ "files": "/other", "action": "read" }),],
        )
        .is_ok(),
        false
    );
    assert_eq!(
        validate(
            &context(false, false, Some(access_scope(Some(authorization_value())))),
            vec![json!({ "files": "/", "action": "write" })],
        )
        .is_ok(),
        false
    );
}

/// ts: browser capability and shell are required, payment sites never qualify
#[test]
fn browser_capability_and_shell_are_required_payment_sites_never_qualify() {
    assert_eq!(
        validate(&context(false, false, None), vec![json!({ "site": "example.com", "action": "browse" })]).is_ok(),
        false
    );
    let site = validate(
        &context(true, true, None),
        vec![json!({ "site": "https://Docs.Example.com/path:80", "action": "browse" }), json!({ "shell": "bot_home" })],
    );
    assert_eq!(site.is_ok(), true);
    assert_eq!(
        site.proposal().unwrap().items,
        vec![
            BotPlanItem::Site { id: "i1".to_owned(), host: "docs.example.com".to_owned(), max: 10 },
            BotPlanItem::Shell { id: "i2".to_owned() },
        ]
    );
    for site in ["paypal.com", "localhost", "https://user:password@example.com"] {
        assert_eq!(
            validate(&context(true, false, None), vec![json!({ "site": site, "action": "browse" })]).is_ok(),
            false,
            "{site}"
        );
    }
    assert_eq!(validate(&context(false, false, None), vec![json!({ "shell": "bot_home" })]).is_ok(), false);
}

/// ts: invalid site hostnames are proposal problems before a task memo is saved
#[test]
fn invalid_site_hostnames_are_proposal_problems_before_a_task_memo_is_saved() {
    for site in ["my_site.example.com", &format!("{}.example.com", "a".repeat(254))] {
        let result = validate(&context(true, false, None), vec![json!({ "site": site, "action": "browse" })]);
        assert_eq!(result.is_ok(), false, "{site}");
        assert_eq!(result.problems().unwrap(), [format!("{site} isn't a site hostname.")]);
    }
    let international =
        validate(&context(true, false, None), vec![json!({ "site": "https://bücher.example/", "action": "browse" })]);
    assert_eq!(international.is_ok(), true);
    assert_eq!(
        international.proposal().unwrap().items,
        vec![BotPlanItem::Site { id: "i1".to_owned(), host: "xn--bcher-kva.example".to_owned(), max: 10 }]
    );
}

/// ts: shape and bounds are strict, caps default and text is cleaned
#[test]
fn shape_and_bounds_are_strict_caps_default_and_text_is_cleaned() {
    for covers in [
        vec![json!({ "connector": "Mail", "action": "send updates", "tools": [SEND_EMAIL_TOOL], "max": 26 })],
        vec![json!({ "connector": "Mail", "action": "send updates", "tools": [SEND_EMAIL_TOOL], "max": 1.5 })],
        vec![json!({ "connector": "Mail", "action": "send updates", "tools": [SEND_EMAIL_TOOL], "extra": true })],
        vec![json!({ "shell": "other" })],
    ] {
        assert_eq!(validate(&context(false, false, None), covers).is_ok(), false);
    }
    let uncapped = json!({ "connector": "Mail", "action": "send updates", "tools": [SEND_EMAIL_TOOL] });
    let mut input = input_value(vec![uncapped]);
    input["title"] = Value::String("  Prepare\n\u{202e}the  week\u{0}  ".to_owned());
    let validation = BotPlanValidationContext {
        bot_id: "b".to_owned(),
        facts: context(false, false, None).facts,
        policy_revision: "p1".to_owned(),
        binding_revision: "b1".to_owned(),
        rules: default_bot_rules(),
        access: None,
    };
    let result = validate_bot_plan_proposal(&input, &validation);
    assert_eq!(result.is_ok(), true);
    let proposal = result.proposal().unwrap();
    assert_eq!(proposal.title, "Prepare the week");
    match &proposal.items[0] {
        BotPlanItem::Connector { max, .. } => assert_eq!(*max, 10),
        other => panic!("expected a connector item, got {other:?}"),
    }
    let mut extra = input_value(vec![connector()]);
    extra["untrusted"] = json!(1);
    assert_eq!(validate_bot_plan_proposal(&extra, &validation).is_ok(), false);
}

/// ts: rule fingerprint binds normalized definition and behavior, proposal binds all captured authority
#[test]
fn rule_fingerprint_binds_normalized_definition_and_behavior_proposal_binds_all_captured_authority() {
    let rule = BotRule {
        id: "custom.1".to_owned(),
        action_class: None,
        text: Some("Book a flight.".to_owned()),
        behavior: BotRuleBehavior::Ask,
        locked: false,
    };
    assert_eq!(
        bot_plan_rule_fingerprint(&rule),
        bot_plan_rule_fingerprint(&BotRule { text: Some("Book  a flight".to_owned()), ..rule.clone() })
    );
    assert_ne!(
        bot_plan_rule_fingerprint(&rule),
        bot_plan_rule_fingerprint(&BotRule { text: Some("Book a hotel".to_owned()), ..rule.clone() })
    );
    assert_ne!(
        bot_plan_rule_fingerprint(&rule),
        bot_plan_rule_fingerprint(&BotRule { behavior: BotRuleBehavior::HandOff, ..rule.clone() })
    );
    let result = validate(&context(false, false, None), vec![connector()]);
    assert_eq!(result.is_ok(), true);
    let proposal = result.proposal().unwrap();
    let mut changed = proposal.clone();
    changed.authorization.binding_revision = "different".to_owned();
    assert_ne!(bot_plan_proposal_fingerprint(proposal), bot_plan_proposal_fingerprint(&changed));
}
