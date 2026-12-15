//! port-of: renderer/shared/bot-plans.test.ts

use aiden_json::{Value, json};
use aiden_shared::bots::plans::{
    BotPlanDecision, BotPlanFileScope, BotPlanItem, BotPlanItemView, BotPlanResponse, BotPlanStep, BotPlanStepStatus,
    BotPlanTool, PlanFileAccess, bot_plan_item_view, bot_plan_progress, parse_bot_plan_response,
};

fn connector(id: &str, app: &str, action: &str, max: u32, tools: Vec<&str>) -> BotPlanItem {
    BotPlanItem::Connector {
        id: id.into(),
        app: app.into(),
        action: action.into(),
        tools: tools
            .into_iter()
            .map(|title| BotPlanTool {
                model_name: format!("{app}__tool"),
                server_id: "s".into(),
                remote_name: "tool".into(),
                title: title.into(),
            })
            .collect(),
        max,
    }
}

/// ts: connector line names the app, action, cap and live tool titles
#[test]
fn connector_line_names_the_app_action_cap_and_live_tool_titles() {
    let item = BotPlanItem::Connector {
        id: "i1".into(),
        app: "Google Calendar".into(),
        action: "create events".into(),
        max: 5,
        tools: vec![BotPlanTool {
            model_name: "gcal__create_event".into(),
            server_id: "s".into(),
            remote_name: "create_event".into(),
            title: "Create event".into(),
        }],
    };
    assert_eq!(
        bot_plan_item_view(&item, 2),
        BotPlanItemView {
            id: "i1".into(),
            line: "Google Calendar · create events (up to 5)".into(),
            details: vec!["Create event".into()],
            used: Some(2),
            max: Some(5),
            file_scope: None,
        }
    );
}

/// ts: folder grant copy distinguishes read from change and limits its lifetime
#[test]
fn folder_grant_copy_distinguishes_read_from_change_and_limits_its_lifetime() {
    for (access, verb, detail) in
        [(PlanFileAccess::Read, "read", "Read only"), (PlanFileAccess::Write, "change", "Read and change")]
    {
        let item = BotPlanItem::Files { id: "i1".into(), path: "~/Documents/Taxes".into(), access, grant: true };
        assert_eq!(
            bot_plan_item_view(&item, 9),
            BotPlanItemView {
                id: "i1".into(),
                file_scope: Some(BotPlanFileScope { path: "~/Documents/Taxes".into(), access, grant: true }),
                line: format!("Files · {verb} ~/Documents/Taxes for this plan"),
                details: vec!["~/Documents/Taxes".into(), format!("{detail} · allowed once, for this plan only")],
                used: None,
                max: None,
            }
        );
    }
}

/// ts: progress counts done and skipped steps
#[test]
fn progress_counts_done_and_skipped_steps() {
    let steps = [
        BotPlanStep { text: "A".into(), status: BotPlanStepStatus::Done },
        BotPlanStep { text: "B".into(), status: BotPlanStepStatus::Skipped },
        BotPlanStep { text: "C".into(), status: BotPlanStepStatus::Pending },
    ];
    let progress = bot_plan_progress(&steps);
    assert_eq!((progress.done, progress.total), (2, 3));
}

/// ts: only counted items expose used and max
#[test]
fn only_counted_items_expose_used_and_max() {
    assert_eq!(
        bot_plan_item_view(&BotPlanItem::Shell { id: "i1".into() }, 3),
        BotPlanItemView {
            id: "i1".into(),
            line: "Commands · in its own folder".into(),
            details: Vec::new(),
            used: None,
            max: None,
            file_scope: None,
        }
    );
    assert_eq!(
        bot_plan_item_view(
            &BotPlanItem::Rule {
                id: "i2".into(),
                rule_id: "default.purchase".into(),
                rule_fingerprint: "fp".into(),
                label: "Make a purchase or booking".into(),
                max: 10,
            },
            2
        ),
        BotPlanItemView {
            id: "i2".into(),
            line: "Rule · Make a purchase or booking (up to 10)".into(),
            details: vec!["Steps your rule “Make a purchase or booking” would ask about".into()],
            used: Some(2),
            max: Some(10),
            file_scope: None,
        }
    );
    assert_eq!(
        bot_plan_item_view(&BotPlanItem::Site { id: "i3".into(), host: "example.com".into(), max: 4 }, 1),
        BotPlanItemView {
            id: "i3".into(),
            line: "example.com · click and type (up to 4)".into(),
            details: vec!["Clicks, typing and key presses on example.com and its subdomains".into()],
            used: Some(1),
            max: Some(4),
            file_scope: None,
        }
    );
}

/// ts: response parser refuses malformed decisions, identifiers and extra keys
#[test]
fn response_parser_refuses_malformed_decisions_identifiers_and_extra_keys() {
    assert_eq!(
        parse_bot_plan_response(&json!({"botId": "b", "planId": "p", "decision": "stop"})).unwrap(),
        BotPlanResponse { bot_id: "b".into(), plan_id: "p".into(), decision: BotPlanDecision::Stop }
    );
    let invalid: [Value; 6] = [
        Value::Null,
        json!([]),
        json!({"botId": "b", "planId": "p", "decision": "allow"}),
        json!({"botId": "b", "planId": "p", "decision": "approve", "extra": 1}),
        json!({"botId": "", "planId": "p", "decision": "approve"}),
        json!({"botId": "b", "planId": "../p", "decision": "stop"}),
    ];
    for value in invalid {
        assert!(parse_bot_plan_response(&value).is_err(), "{value:?}");
    }
}

/// ts: plan responses accept production Bot identities and refuse path/control characters
#[test]
fn plan_responses_accept_production_bot_identities_and_refuse_path_control_characters() {
    let bot_id = "bot:1cb9c9cc-ffb2-41b2-9df9-b329ba7897de";
    assert_eq!(
        parse_bot_plan_response(&json!({"botId": bot_id, "planId": "p", "decision": "approve"})).unwrap(),
        BotPlanResponse { bot_id: bot_id.into(), plan_id: "p".into(), decision: BotPlanDecision::Approve }
    );
    let longest = format!("bot:{}", "x".repeat(156));
    assert_eq!(longest.len(), 160);
    assert_eq!(
        parse_bot_plan_response(&json!({"botId": longest, "planId": "p", "decision": "stop"})).unwrap().bot_id,
        longest
    );
    for invalid in [
        format!("{longest}x"),
        "../bot".into(),
        "bot/../other".into(),
        "bot\\other".into(),
        "bot:\u{0000}escape".into(),
        "bot:\nnext".into(),
        "bot:\u{202e}hidden".into(),
    ] {
        assert!(
            parse_bot_plan_response(&json!({"botId": invalid, "planId": "p", "decision": "approve"})).is_err(),
            "{invalid:?}"
        );
    }
}

/// ts: only host-formatted files carry a snapshot of folder display provenance
#[test]
fn only_host_formatted_files_carry_a_snapshot_of_folder_display_provenance() {
    let mut item = BotPlanItem::Files {
        id: "i1".into(),
        path: "/Volumes/Backup/Family Photos".into(),
        access: PlanFileAccess::Read,
        grant: true,
    };
    let view = bot_plan_item_view(&item, 0);
    if let BotPlanItem::Files { path, access, grant, .. } = &mut item {
        *path = "/Volumes/Other".into();
        *access = PlanFileAccess::Write;
        *grant = false;
    }
    assert_eq!(
        view.file_scope,
        Some(BotPlanFileScope {
            path: "/Volumes/Backup/Family Photos".into(),
            access: PlanFileAccess::Read,
            grant: true,
        })
    );
    assert_eq!(view.line, "Files · read /Volumes/Backup/Family Photos for this plan");
    let prose = [
        connector("i2", "Files", "change /Volumes/Other for this plan", 5, Vec::new()),
        BotPlanItem::Rule {
            id: "i3".into(),
            rule_id: "r".into(),
            rule_fingerprint: "fp".into(),
            label: "Files · read /Volumes/Other".into(),
            max: 5,
        },
    ];
    for item in prose {
        assert_eq!(bot_plan_item_view(&item, 0).file_scope, None);
    }
}
