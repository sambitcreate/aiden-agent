//! port-of: main/services/bot-runtime/bot-allow-target.test.ts

use aiden_bot_runtime::bot_allow_target::bot_approval_target_of;
use aiden_bots::rules::classify::{BotActionAnnotations, BotClassifiableAction, BotDestructive};
use aiden_shared::tool_approval_scope::{BotApprovalRuleTarget, BotApprovalSiteAction, bot_approval_rule_key};

fn connection() -> BotClassifiableAction {
    BotClassifiableAction::Mcp {
        model_name: "gcal__create_event".to_owned(),
        server_id: "gcal".to_owned(),
        remote_name: "create_event".to_owned(),
        summary: "Create event".to_owned(),
        description: None,
        annotations: Some(BotActionAnnotations {
            title: Some("Create event".to_owned()),
            read_only_hint: None,
            destructive_hint: None,
            open_world_hint: None,
        }),
        destructive: BotDestructive::Additive,
        operations: None,
        never_remembered: None,
    }
}

fn browser_action(tool: &str, url: &str) -> BotClassifiableAction {
    BotClassifiableAction::Browser {
        tool: tool.to_owned(),
        url: Some(url.to_owned()),
        locator: None,
        selector: None,
        key: None,
        field: None,
    }
}

/// ts: a connection class uses the exact server and remote tool, with a bounded plain title
#[test]
fn a_connection_class_uses_the_exact_server_and_remote_tool_with_a_bounded_plain_title() {
    let class = connection();
    let (target, title) = bot_approval_target_of("gcal__create_event", Some(&class)).unwrap();
    assert_eq!(
        target,
        BotApprovalRuleTarget::Connection { server_id: "gcal".to_owned(), tool: "create_event".to_owned() }
    );
    assert_eq!(title, "Create event");
    let mut no_annotations = connection();
    if let BotClassifiableAction::Mcp { annotations, .. } = &mut no_annotations {
        *annotations = None;
    }
    assert_eq!(bot_approval_target_of("gcal__create_event", Some(&no_annotations)).unwrap().1, "create_event");
    let mut dirty = connection();
    if let BotClassifiableAction::Mcp { annotations, .. } = &mut dirty {
        *annotations = Some(BotActionAnnotations {
            title: Some(" \u{202E}Create\n event\u{0000} ".to_owned()),
            read_only_hint: None,
            destructive_hint: None,
            open_world_hint: None,
        });
    }
    assert_eq!(bot_approval_target_of("gcal__create_event", Some(&dirty)).unwrap().1, "Create event");
    let mut long = connection();
    if let BotClassifiableAction::Mcp { annotations, .. } = &mut long {
        *annotations = Some(BotActionAnnotations {
            title: Some("x".repeat(300)),
            read_only_hint: None,
            destructive_hint: None,
            open_world_hint: None,
        });
    }
    assert_eq!(bot_approval_target_of("gcal__create_event", Some(&long)).unwrap().1.chars().count(), 200);
}

/// ts: site classes normalize letter case and one leading www, preserving exact host and action
#[test]
fn site_classes_normalize_letter_case_and_one_leading_www_preserving_exact_host_and_action() {
    let first =
        bot_approval_target_of("browser_click", Some(&browser_action("browser_click", "https://WWW.Amazon.com/cart")))
            .unwrap();
    let second =
        bot_approval_target_of("browser_click", Some(&browser_action("browser_click", "https://amazon.com/"))).unwrap();
    assert_eq!(
        first,
        (
            BotApprovalRuleTarget::Site { host: "amazon.com".to_owned(), action: BotApprovalSiteAction::Click },
            "amazon.com".to_owned()
        )
    );
    assert_eq!(bot_approval_rule_key(&first.0), bot_approval_rule_key(&second.0));
    for action in ["type", "press"] {
        let tool = format!("browser_{action}");
        let (target, _) =
            bot_approval_target_of(&tool, Some(&browser_action(&tool, "http://mail.amazon.com:8080/"))).unwrap();
        let expected_action = if action == "type" { BotApprovalSiteAction::Type } else { BotApprovalSiteAction::Press };
        assert_eq!(target, BotApprovalRuleTarget::Site { host: "mail.amazon.com".to_owned(), action: expected_action });
    }
}

/// ts: unsupported surfaces, tools, identities and URLs have no class
#[test]
fn unsupported_surfaces_tools_identities_and_urls_have_no_class() {
    let connection = connection();
    for name in ["computer_use", "computer", "computer_shell", "run_command", "share_image"] {
        assert_eq!(bot_approval_target_of(name, Some(&connection)), None);
    }
    assert_eq!(bot_approval_target_of("browser_click", None), None);
    let computer = BotClassifiableAction::Computer {
        action: "click".to_owned(),
        intent: None,
        app: None,
        window_title: None,
        element: None,
    };
    assert_eq!(bot_approval_target_of("computer", Some(&computer)), None);
    for server_id in ["", "bad\nserver", &"x".repeat(257)] {
        let mut action = connection.clone();
        if let BotClassifiableAction::Mcp { server_id: id, .. } = &mut action {
            *id = server_id.to_owned();
        }
        assert_eq!(bot_approval_target_of("gcal__create_event", Some(&action)), None);
    }
    for url in ["file:///x", "about:blank", "javascript:alert(1)", "broken", "https://[::1]/"] {
        assert_eq!(bot_approval_target_of("browser_click", Some(&browser_action("browser_click", url))), None);
    }
    assert_eq!(
        bot_approval_target_of("browser_type", Some(&browser_action("browser_click", "https://amazon.com"))),
        None
    );
}

/// ts: payment providers never become remembered classes, while ordinary sibling sites stay eligible
#[test]
fn payment_providers_never_become_remembered_classes_while_ordinary_sibling_sites_stay_eligible() {
    for host in ["pay.google.com", "checkout.shopify.com", "pay.shopify.com", "paypal.com", "pay.google.com."] {
        let url = format!("https://{host}/checkout");
        assert_eq!(
            bot_approval_target_of("browser_click", Some(&browser_action("browser_click", &url))),
            None,
            "{host}"
        );
    }
    let (target, _) = bot_approval_target_of(
        "browser_click",
        Some(&browser_action("browser_click", "https://mail.google.com/inbox")),
    )
    .unwrap();
    assert_eq!(
        target,
        BotApprovalRuleTarget::Site { host: "mail.google.com".to_owned(), action: BotApprovalSiteAction::Click }
    );
}
