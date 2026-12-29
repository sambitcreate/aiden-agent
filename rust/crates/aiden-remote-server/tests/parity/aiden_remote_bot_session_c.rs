//! port-of: main/services/aiden-remote-bot-session.test.ts

mod routine_change_cards;
mod silent_replies;

use std::collections::HashMap;

use aiden_bots::plans::model::{
    BotPlanItem, BotPlanItemView, BotPlanStatus, BotPlanStepStatus, BotPlanStepView, BotPlanView, PlanFileAccess,
    bot_plan_item_view,
};
use aiden_json::Value;
use aiden_remote_server::bots::session::project_aiden_remote_bot_plan;
use serde_json::{Value as SjValue, json as sjson};

use crate::aiden_remote_bot_session_support::*;

fn bot_item(id: &str, path: &str, access: PlanFileAccess, grant: bool) -> BotPlanItem {
    BotPlanItem::Files { id: id.to_owned(), path: path.to_owned(), access, grant }
}

fn host_plan_for_item(item: BotPlanItem) -> BotPlanView {
    let view_item = bot_plan_item_view(&item, 0);
    BotPlanView {
        plan_id: "folder-plan".to_owned(),
        bot_id: BOT_ID.to_owned(),
        status: BotPlanStatus::Pending,
        title: "Read /Users/owner/private/report".to_owned(),
        why: "Review ~/private/why".to_owned(),
        steps: vec![BotPlanStepView {
            text: "Open /Users/owner/private/step".to_owned(),
            status: BotPlanStepStatus::Pending,
        }],
        items: vec![view_item],
        expires_at: None,
        revision: 1,
        from: Some("/Users/owner/private/from".to_owned()),
    }
}

fn phone_plan_for_item(item: BotPlanItem) -> Value {
    let dto = project_aiden_remote_bot_plan(&host_plan_for_item(item));
    assert!(dto.is_some());
    dto.unwrap()
}

fn first_item(dto: &Value) -> Value {
    dto.get("items").and_then(Value::as_array).and_then(|items| items.first()).cloned().unwrap()
}

/// ts: only the person's own message is tagged: a routine's input and a question answer never carry a submissionId
#[tokio::test]
async fn only_the_persons_own_message_is_tagged_a_routines_input_and_a_question_answer_never_carry_a_submissionid() {
    let entries = vec![
        user(1, "Plan dinners"),
        notice(2, sjson!({ "notice": "routine", "label": "Morning brief", "requestId": "routine:t:1" })),
        user(3, "Check my inbox."),
        sjson!({
            "id": 4, "kind": "pi.tool-result",
            "model": [{ "role": "toolResult", "toolName": "ask_user_question", "isError": false,
                "content": [{ "type": "text", "text": "Answer: Blue" }], "details": { "answerText": "Blue" } }],
        }),
        assistant(5, "Done."),
        user(6, "Thanks"),
    ];
    let submissions: HashMap<String, String> = HashMap::from([
        ("1".to_owned(), "17".to_owned()),
        ("3".to_owned(), "18".to_owned()),
        ("4".to_owned(), "19".to_owned()),
        ("5".to_owned(), "20".to_owned()),
        ("6".to_owned(), "bad id".to_owned()),
    ]);
    let projected = aiden_remote_server::bots::session::project_bot_session_entries(&entries, &submissions);
    let rows: Vec<SjValue> = projected
        .iter()
        .map(|entry| {
            if entry.get("type").and_then(Value::as_str) == Some("message") {
                sjson!([
                    entry.get("role").and_then(Value::as_str),
                    entry.get("text").and_then(Value::as_str),
                    entry.get("submissionId").and_then(Value::as_str),
                ])
            } else {
                sjson!([entry.get("type").and_then(Value::as_str)])
            }
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            sjson!(["user", "Plan dinners", "17"]),
            sjson!(["user", "Check my inbox.", null]),
            sjson!(["user", "Blue", null]),
            sjson!(["assistant", "Done.", null]),
            sjson!(["user", "Thanks", null]),
        ],
    );
}

/// ts: Bot messaging projects to existing labelled messages, including bounded saved answers
#[tokio::test]
async fn bot_messaging_projects_to_existing_labelled_messages_including_bounded_saved_answers() {
    let rows = aiden_remote_server::bots::session::project_bot_session_entries(
        &[
            sjson!({ "id": 1, "kind": "aiden.bot-notice", "data": { "notice": "bot_message", "kind": "request", "botId": "j", "botName": "Jester", "text": "Clean question" } }),
            sjson!({ "id": 2, "kind": "aiden.bot-message-input", "data": { "kind": "request", "deliveryId": "d", "botId": "j", "botName": "Jester", "text": "Clean question", "deadline": 100 }, "model": [{ "role": "user", "content": "<bot_message>frame instructions</bot_message>", "timestamp": 1 }] }),
            sjson!({ "id": 3, "kind": "aiden.bot-message-status", "data": { "deliveryId": "d", "botId": "c", "botName": "COS", "outcome": "waiting_approval", "summary": "Create 3 events" } }),
            sjson!({ "id": 4, "kind": "aiden.bot-message-status", "data": { "deliveryId": "d", "botId": "c", "botName": "COS", "outcome": "replied_while_paused", "text": "Saved answer. ".repeat(900) } }),
        ],
        &HashMap::new(),
    );
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows[0],
        aiden_json::json!({ "type": "message", "id": "entry_2", "role": "user", "label": "Jester asked", "text": "Clean question", "createdAt": "1970-01-01T00:00:00.001Z" }),
    );
    assert_eq!(
        rows[1],
        aiden_json::json!({ "type": "message", "id": "entry_3", "role": "user", "label": "COS", "text": "COS is waiting for you to approve: Create 3 events" }),
    );
    assert_eq!(rows[2].get("type").and_then(Value::as_str), Some("message"));
    let text = rows[2].get("text").and_then(Value::as_str).unwrap();
    assert!(text.starts_with("COS replied\n\nSaved answer"), "{text}");
    assert!(text.chars().count() <= 16_000);
    for row in &rows {
        assert_eq!(aiden_remote_proto::bot::session::parse_bot_session_entry(row).unwrap(), *row);
    }
    assert!(!aiden_json::to_string(&Value::Array(rows.clone())).contains("frame instructions"));
    let after_crash = aiden_remote_server::bots::session::project_bot_session_entries(
        &[
            sjson!({ "id": 5, "kind": "aiden.bot-notice", "data": { "notice": "bot_message", "kind": "request", "deliveryId": "old", "botId": "j", "botName": "Jester", "text": "Stale Bot text" } }),
            sjson!({ "id": 6, "kind": "pi.user", "model": [{ "role": "user", "content": "My own message", "timestamp": 2 }] }),
            sjson!({ "id": 7, "kind": "aiden.bot-message-input", "data": { "kind": "reply", "deliveryId": "new", "botId": "c", "botName": "COS", "text": "Current Bot answer", "deadline": 100 }, "model": [{ "role": "user", "content": "<bot_message>private frame</bot_message>", "timestamp": 3 }] }),
        ],
        &HashMap::new(),
    );
    assert_eq!(
        after_crash,
        vec![
            aiden_json::json!({ "type": "message", "id": "entry_6", "role": "user", "text": "My own message", "createdAt": "1970-01-01T00:00:00.002Z" }),
            aiden_json::json!({ "type": "message", "id": "entry_7", "role": "user", "label": "COS replied", "text": "Current Bot answer", "createdAt": "1970-01-01T00:00:00.003Z" }),
        ],
    );
}

/// ts: plan text is bounded and redacted member by member without projecting private proposal identities
#[tokio::test]
async fn plan_text_is_bounded_and_redacted_member_by_member_without_projecting_private_proposal_identities() {
    let view = BotPlanView {
        plan_id: "plan-56".to_owned(),
        bot_id: "private-bot".to_owned(),
        status: BotPlanStatus::Pending,
        title: "Read /Users/owner/private/report sk-abcdefghijklmnop and prepare".to_owned(),
        why: format!("\u{202e}{}", "😀".repeat(301)),
        from: Some("COS\u{0000}".to_owned()),
        steps: vec![BotPlanStepView {
            text: format!("\u{FFFD}{}", "😀".repeat(201)),
            status: BotPlanStepStatus::Pending,
        }],
        items: vec![
            BotPlanItemView {
                id: "private-item".to_owned(),
                line: format!("Files · change /Users/owner/{}", "folder/".repeat(100)),
                details: vec!["/Users/owner/private/folder".to_owned(), format!("Tool {}", "😀".repeat(200))],
                used: None,
                max: None,
                file_scope: None,
            },
            BotPlanItemView {
                id: "private-count".to_owned(),
                line: "Create events".to_owned(),
                details: Vec::new(),
                used: Some(3),
                max: Some(5),
                file_scope: None,
            },
        ],
        expires_at: None,
        revision: 78,
    };
    let dto = project_aiden_remote_bot_plan(&view).expect("dto");
    let parsed = aiden_remote_proto::bot::session::parse_bot_session(&aiden_json::json!({
        "botId": BOT_ID, "epoch": "e1", "seq": 0, "state": "running", "interrupted": false,
        "entries": [], "hasOlder": false, "question": null, "approval": null, "plan": dto,
    }))
    .unwrap();
    assert_eq!(parsed.get("plan"), Some(&dto));
    assert_eq!(dto.get("title").and_then(Value::as_str), Some("Read [path] [redacted] and prepare"));
    let items = dto.get("items").and_then(Value::as_array).unwrap();
    assert_eq!(items[0].get("line").and_then(Value::as_str), Some("Files · change [path]"));
    let details = items[0].get("details").and_then(Value::as_array).unwrap();
    assert_eq!(details[0].as_str(), Some("[path]"));
    assert_eq!(details[1].as_str().unwrap().chars().count(), 160);
    assert_eq!(dto.get("why").and_then(Value::as_str).unwrap().chars().count(), 300);
    let step_text = dto.get("steps").and_then(Value::as_array).unwrap()[0].get("text").and_then(Value::as_str).unwrap();
    assert_eq!(step_text.chars().count(), 200);
    assert_eq!(dto.get("from").and_then(Value::as_str), Some("COS"));
    assert!(step_text.starts_with('\u{FFFD}'));
    assert_eq!(items[1], aiden_json::json!({ "line": "Create events (up to 5)", "details": [], "used": 3, "max": 5 }),);
    let wire = aiden_json::to_string(&dto);
    for secret in ["owner", "abcdefghijklmnop", "private-bot", "private-item", "revision", "authorization"] {
        assert!(!wire.contains(secret), "{secret} leaked");
    }
}

/// ts: phone file approval distinguishes enforced sensitive folders through the real host formatter
#[tokio::test]
async fn phone_file_approval_distinguishes_enforced_sensitive_folders_through_the_real_host_formatter() {
    let file = |folder: &str| phone_plan_for_item(bot_item("files", folder, PlanFileAccess::Write, true));
    let taxes = file("/Users/sam/Documents/Taxes");
    let keys = file("/Users/sam/.ssh");
    assert_ne!(taxes.get("items"), keys.get("items"));
    assert_eq!(
        first_item(&taxes).get("line").and_then(Value::as_str),
        Some("Files · change /Users/sam/Documents/Taxes for this plan")
    );
    assert_eq!(
        first_item(&keys).get("line").and_then(Value::as_str),
        Some("Files · change /Users/sam/.ssh for this plan")
    );
    assert_eq!(taxes.get("title").and_then(Value::as_str), Some("Read [path]"));
    assert_eq!(taxes.get("why").and_then(Value::as_str), Some("Review [path]"));
    assert_eq!(taxes.get("from").and_then(Value::as_str), Some("[path]"));
    assert_eq!(
        taxes.get("steps").and_then(Value::as_array).unwrap()[0].get("text").and_then(Value::as_str),
        Some("Open [path]")
    );
}

/// ts: phone file approval retains the whole outside folder with spaces and read/change lifetime
#[tokio::test]
async fn phone_file_approval_retains_the_whole_outside_folder_with_spaces_and_readchange_lifetime() {
    for (access, verb, lifetime) in [
        (PlanFileAccess::Read, "read", "Read only · allowed once, for this plan only"),
        (PlanFileAccess::Write, "change", "Read and change · allowed once, for this plan only"),
    ] {
        let dto = phone_plan_for_item(bot_item("files", "/Volumes/Backup/Family Photos", access, true));
        let item = first_item(&dto);
        assert_eq!(
            item.get("line").and_then(Value::as_str),
            Some(format!("Files · {verb} /Volumes/Backup/Family Photos for this plan").as_str())
        );
        assert_eq!(item.get("details"), Some(&aiden_json::json!(["/Volumes/Backup/Family Photos", lifetime])),);
    }
}

/// ts: phone pending long rule keeps its cap after trimming the actual host-built label
#[tokio::test]
async fn phone_pending_long_rule_keeps_its_cap_after_trimming_the_actual_hostbuilt_label() {
    let label = "Ask before changing any calendar invitation for anyone outside the house ".repeat(2);
    let label: String = label.chars().take(120).collect();
    let dto = phone_plan_for_item(BotPlanItem::Rule {
        id: "rule".to_owned(),
        rule_id: "custom-rule".to_owned(),
        rule_fingerprint: "fp".to_owned(),
        label,
        max: 25,
    });
    let item = first_item(&dto);
    let line = item.get("line").and_then(Value::as_str).unwrap();
    assert!(line.ends_with(" (up to 25)"), "{line}");
    assert!(line.chars().count() <= 120, "{line}");
    assert_eq!(item.get("used").and_then(Value::as_f64), Some(0.0));
    assert_eq!(item.get("max").and_then(Value::as_f64), Some(25.0));
}

/// ts: phone files use home-relative locations and preserve root, Unicode and long folder names
#[tokio::test]
async fn phone_files_use_homerelative_locations_and_preserve_root_unicode_and_long_folder_names() {
    let project =
        |folder: &str| first_item(&phone_plan_for_item(bot_item("files", folder, PlanFileAccess::Read, false)));
    let home = std::env::var("HOME").unwrap();
    assert_eq!(
        project(&format!("{home}/Documents/Tax Records")).get("line").and_then(Value::as_str),
        Some("Files · read ~/Documents/Tax Records"),
    );
    assert_eq!(project(&home).get("line").and_then(Value::as_str), Some("Files · read ~"));
    assert_eq!(project("/").get("line").and_then(Value::as_str), Some("Files · read /"));
    assert_eq!(
        project("/Volumes/家族/👩‍👧 Photos").get("line").and_then(Value::as_str),
        Some("Files · read /Volumes/家族/👩‍👧 Photos")
    );
    let folder = format!("/Volumes/{}Family Photos", "long parent/".repeat(20));
    let item = project(&folder);
    let line = item.get("line").and_then(Value::as_str).unwrap();
    assert!(line.ends_with("/Family Photos"), "{line}");
    assert!(line.contains('…'), "{line}");
    assert!(line.chars().count() <= 120);
    let details: Vec<String> = item
        .get("details")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|d| d.as_str().map(str::to_owned))
        .collect();
    assert_eq!(details.join(""), folder);
    assert!(details.len() <= 6);
    for detail in &details {
        assert!(detail.chars().count() <= 160);
    }
    let basename = format!("{}final", "Very long family photo folder ".repeat(8));
    let long = project(&format!("/Volumes/{basename}"));
    let long_line = long.get("line").and_then(Value::as_str).unwrap();
    assert!(long_line.contains("Very long family"), "{long_line}");
    assert!(long_line.ends_with("final"), "{long_line}");
    let long_details: String =
        long.get("details").and_then(Value::as_array).unwrap().iter().filter_map(|d| d.as_str()).collect();
    assert_eq!(long_details, format!("/Volumes/{basename}"));
}

/// ts: phone counted caps survive long connector/site labels and redaction
#[tokio::test]
async fn phone_counted_caps_survive_long_connectorsite_labels_and_redaction() {
    let items = vec![
        BotPlanItem::Connector {
            id: "c".to_owned(),
            app: "Calendar ".repeat(20),
            action: "change /Users/owner/private/files".to_owned(),
            tools: vec![aiden_bots::plans::model::BotPlanTool {
                model_name: "private".to_owned(),
                server_id: "private".to_owned(),
                remote_name: "private".to_owned(),
                title: "Open ~/private/tool".to_owned(),
            }],
            max: 25,
        },
        BotPlanItem::Site { id: "s".to_owned(), host: format!("{}.example.com", "a".repeat(150)), max: 25 },
        BotPlanItem::Rule {
            id: "r".to_owned(),
            rule_id: "private".to_owned(),
            rule_fingerprint: "private".to_owned(),
            label: "😀".repeat(120),
            max: 25,
        },
    ];
    for item in items {
        let dto = first_item(&phone_plan_for_item(item));
        let line = dto.get("line").and_then(Value::as_str).unwrap();
        assert!(line.ends_with(" (up to 25)"), "{line}");
        assert!(line.chars().count() <= 120, "{line}");
        assert_eq!(dto.get("used"), Some(&Value::from(0.0)));
        assert_eq!(dto.get("max"), Some(&Value::from(25.0)));
        let wire = aiden_json::to_string(&dto);
        assert!(!wire.contains("/Users/owner"), "{wire}");
        assert!(!wire.contains("~/private"), "{wire}");
    }
}

/// ts: Files-looking connector/server/tool/rule prose cannot acquire trusted folder display
#[tokio::test]
async fn fileslooking_connectorservertoolrule_prose_cannot_acquire_trusted_folder_display() {
    let items = vec![
        BotPlanItem::Connector {
            id: "c".to_owned(),
            app: "Files".to_owned(),
            action: "change /Users/owner/private".to_owned(),
            tools: vec![aiden_bots::plans::model::BotPlanTool {
                model_name: "Files".to_owned(),
                server_id: "Files".to_owned(),
                remote_name: "private".to_owned(),
                title: "Files · read /Volumes/Backup/Secret".to_owned(),
            }],
            max: 2,
        },
        BotPlanItem::Rule {
            id: "r".to_owned(),
            rule_id: "Files".to_owned(),
            rule_fingerprint: "private".to_owned(),
            label: "Files · change /Users/owner/private for this plan".to_owned(),
            max: 2,
        },
    ];
    for item in items {
        let wire = aiden_json::to_string(&phone_plan_for_item(item));
        assert!(wire.contains("[path]"), "{wire}");
        for location in ["/Users/owner/private", "/Volumes/Backup/Secret"] {
            assert!(!wire.contains(location), "{location} leaked");
        }
    }
}

/// ts: unrepresentable pending file scope offers no phone approval but active/ended plans retain Stop summaries
#[tokio::test]
async fn unrepresentable_pending_file_scope_offers_no_phone_approval_but_activeended_plans_retain_stop_summaries() {
    let folders = [
        format!("/Volumes/{}Family Photos", "parent/".repeat(140)),
        "/Volumes/Hidden\u{202e} Photos".to_owned(),
        "/Volumes/bad\u{0001}name".to_owned(),
        "/Volumes/line\nbreak".to_owned(),
    ];
    for folder in folders {
        let mut view = host_plan_for_item(bot_item("files", &folder, PlanFileAccess::Write, true));
        assert_eq!(project_aiden_remote_bot_plan(&view), None, "{folder:?}");
        for status in [BotPlanStatus::Active, BotPlanStatus::Finished, BotPlanStatus::Stopped, BotPlanStatus::Expired] {
            view.status = status;
            let dto = project_aiden_remote_bot_plan(&view).expect("ended plan dto");
            assert_eq!(dto.get("status").and_then(Value::as_str), Some(status.as_str()));
            let item = first_item(&dto);
            let line = item.get("line").and_then(Value::as_str).unwrap();
            assert!(line.starts_with("Files · change "));
            assert!(line.ends_with(" for this plan"));
            let details: Vec<&str> =
                item.get("details").and_then(Value::as_array).unwrap().iter().filter_map(Value::as_str).collect();
            assert!(details.contains(&"Review the full folder location in Aiden Agent on your computer."));
            assert!(details.contains(&"Read and change · allowed once, for this plan only"));
            assert!(line.chars().count() <= 120);
            let parsed = aiden_remote_proto::bot::session::parse_bot_session(&aiden_json::json!({
                "botId": BOT_ID, "epoch": "e1", "seq": 0, "state": "running", "interrupted": false,
                "entries": [], "hasOlder": false, "question": null, "approval": null, "plan": dto,
            }))
            .unwrap();
            assert_eq!(parsed.get("plan").and_then(|p| p.get("status")).and_then(Value::as_str), Some(status.as_str()));
        }
    }
}

/// ts: canonical file displays are produced by real host items without forwarding display metadata
#[tokio::test]
async fn canonical_file_displays_are_produced_by_real_host_items_without_forwarding_display_metadata() {
    let fixture = contract_fixture();
    let projected = vec![
        first_item(&phone_plan_for_item(bot_item("i1", "/Volumes/Backup/Family Photos", PlanFileAccess::Write, true))),
        first_item(&phone_plan_for_item(bot_item("i1", "~/Documents/Tax Records", PlanFileAccess::Read, false))),
    ];
    let expected: Vec<Value> =
        fixture["botPlans"]["pending"]["items"].as_array().unwrap().iter().skip(2).map(|item| aj(item)).collect();
    assert_eq!(projected, expected);
    let read_only = vec![first_item(&phone_plan_for_item(bot_item(
        "i1",
        "/Volumes/Archive/Tax Records",
        PlanFileAccess::Read,
        true,
    )))];
    assert_eq!(read_only, aj(&fixture["botPlans"]["readOnlyFolderPlan"]["items"]).as_array().unwrap().clone());
    let wire = aiden_json::to_string(&Value::Array(projected));
    for private_member in ["fileScope", "\"path\"", "\"access\"", "\"grant\"", "\"id\""] {
        assert!(!wire.contains(private_member), "{private_member} leaked: {wire}");
    }
}

/// ts: phone file review fits every detail slot exactly and refuses the next scalar without losing scope
#[tokio::test]
async fn phone_file_review_fits_every_detail_slot_exactly_and_refuses_the_next_scalar_without_losing_scope() {
    for (grant, capacity) in [(true, 800usize), (false, 960usize)] {
        let folder = format!("/{}", "界".repeat(capacity - 1));
        let view = host_plan_for_item(bot_item("files", &folder, PlanFileAccess::Read, grant));
        let dto = project_aiden_remote_bot_plan(&view).expect("dto");
        let details: Vec<String> = first_item(&dto)
            .get("details")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .filter_map(|d| d.as_str().map(str::to_owned))
            .collect();
        assert_eq!(details.len(), 6);
        assert_eq!(details[..if grant { 5 } else { 6 }].join(""), folder);
        let mut beyond = view;
        beyond.items[0] =
            bot_plan_item_view(&bot_item("files", &format!("{folder}界"), PlanFileAccess::Read, grant), 0);
        assert_eq!(project_aiden_remote_bot_plan(&beyond), None);
    }
}

/// ts: an active unsafe ancestor still shows a safe folder name without changing its location
#[tokio::test]
async fn an_active_unsafe_ancestor_still_shows_a_safe_folder_name_without_changing_its_location() {
    let mut view =
        host_plan_for_item(bot_item("files", "/Volumes/hidden\u{202e}/Family Photos", PlanFileAccess::Read, true));
    assert_eq!(project_aiden_remote_bot_plan(&view), None);
    view.status = BotPlanStatus::Active;
    let dto = project_aiden_remote_bot_plan(&view).expect("dto");
    let item = first_item(&dto);
    assert_eq!(item.get("line").and_then(Value::as_str), Some("Files · read …/Family Photos for this plan"));
    assert_eq!(
        item.get("details"),
        Some(&aiden_json::json!([
            "Review the full folder location in Aiden Agent on your computer.",
            "Read only · allowed once, for this plan only",
        ])),
    );
}
