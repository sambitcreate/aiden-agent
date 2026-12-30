//! port-of: renderer/components/scheduled-task-editor.test.tsx
//!
//! The approval cases render `ChatApprovalCard` from `aiden-feature-approvals`; the two
//! source-regex cases are ported as behaviour (choose a provider, then read the selects).

use aiden_feature_approvals::fake::{FakeApprovalsHost, view as approval_view};
use aiden_feature_approvals::{ApprovalsState, PendingApproval};
use aiden_feature_scheduled::task_view::{
    EditorMcpServer, EditorProvider, parse_link_filter_lines, scheduled_task_mcp_server_choices,
    scheduled_task_provider_guardrail,
};
use aiden_rune_test::Harness;
use aiden_schedule::trigger::{ScheduledTaskLinkFilter, ScheduledTaskTrigger, ScheduledTaskWatchSource};
use aiden_schedule::types::{ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission};
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use pretty_assertions::assert_eq;

use crate::support::{
    MockView, click_named, has_text, has_text_containing, is_disabled, mount_editor, review_and_save, texts,
};

// ---- ChatApprovalCard ----

fn approval(patch: aiden_json::Value) -> aiden_json::Value {
    let mut base = aiden_json::json!({
        "kind": "scheduled-task", "action": "create", "taskId": null, "expectedUpdatedAt": null,
        "enabled": true, "name": "Inbox brief", "prompt": "Summarize unread messages without sending replies.",
        "script": null, "cron": "0 9 * * *", "timezone": "America/New_York", "nextRunAt": 1_900_000_000_000.0,
        "notify": true, "mode": "llm", "permission": "full", "workspaceId": null, "workspaceName": null,
        "mcpServerIds": ["mail-1"], "mcpServerNames": ["Email"], "providerId": "local",
        "providerName": "Local provider", "model": "brief-model", "modelName": "Brief model",
        "legacyGlobalMcp": false, "schedulerEnabled": false,
    });
    if let (Some(dst), Some(src)) = (base.as_object_mut(), patch.as_object()) {
        for (k, v) in src.iter() {
            if v.is_null() && k.as_str() == "providerName" {
                dst.remove(k.as_str());
            } else {
                dst.insert(k.as_str(), v.clone());
            }
        }
    }
    base
}

/// TS `renderApproval(details)`: the pending `schedule_task` card, every text it shows.
fn render_approval(details: aiden_json::Value) -> String {
    let mut pending = PendingApproval::new("approval-1", "schedule_task", "Create daily brief");
    pending.details = Some(details);
    pending.scopes = vec![ToolApprovalScope::Once];
    let mut state = ApprovalsState::default();
    state.present(pending, 1);
    let mut h = Harness::mount(FakeApprovalsHost::new(state), approval_view, (720.0, 1400.0), false);
    h.settle();
    texts(&h).join("\n")
}

/// ts: task approval discloses instructions, runtime, exact connectors and paused scheduling
#[test]
fn task_approval_discloses_instructions_runtime_exact_connectors_and_paused_scheduling() {
    let markup = render_approval(approval(aiden_json::json!({})));
    for text in [
        "Summarize unread messages without sending replies.",
        "Local provider",
        "Brief model",
        "Email",
        "mail-1",
        "America/New_York",
        "will not run automatically",
    ] {
        assert!(markup.contains(text), "Missing approval disclosure: {text}\n{markup}");
    }
    assert!(markup.contains("Allow once"));
    assert!(!markup.contains("Remember this exact action"));
}

/// ts: task approval says whether results post in this chat or the task's own chat
#[test]
fn task_approval_says_whether_results_post_in_this_chat_or_the_tasks_own_chat() {
    let here = render_approval(approval(aiden_json::json!({ "postsIn": "this_chat" })));
    assert!(here.contains("Posts in") && here.contains("This chat"), "{here}");
    let own = render_approval(approval(aiden_json::json!({ "postsIn": "own_chat" })));
    assert!(own.contains("Posts in") && own.contains("Its own chat"), "{own}");
    assert!(!render_approval(approval(aiden_json::json!({}))).contains("Posts in"), "older approvals carry no row");
    assert!(
        !render_approval(approval(aiden_json::json!({ "postsIn": "somewhere" }))).contains("Allow once"),
        "an unknown value withholds Allow"
    );
}

/// ts: malformed schedule approval withholds Allow instead of presenting incomplete consent
#[test]
fn malformed_schedule_approval_withholds_allow_instead_of_presenting_incomplete_consent() {
    let markup = render_approval(approval(aiden_json::json!({ "providerName": null })));
    assert!(markup.contains("Invalid privileged approval blocked"), "{markup}");
    assert!(!markup.contains("Allow once"));
}

/// ts: a trigger task's approval names its trigger instead of a schedule and promises no next run
#[test]
fn a_trigger_tasks_approval_names_its_trigger_instead_of_a_schedule_and_promises_no_next_run() {
    let markup = render_approval(approval(aiden_json::json!({
        "cron": "", "nextRunAt": 0.0, "schedulerEnabled": true,
        "whenLabel": "Every 15 min, when example.com/status changes",
    })));
    assert!(markup.contains("Every 15 min, when example.com/status changes"), "{markup}");
    assert!(!markup.contains("Next run"));
    assert!(markup.contains("Allow once"));
    assert!(
        !render_approval(approval(aiden_json::json!({ "cron": "" }))).contains("Allow once"),
        "an empty cron without a trigger withholds Allow"
    );
}

// ---- The editor ----

fn openai() -> EditorProvider {
    EditorProvider {
        id: "openai".to_owned(),
        label: "OpenAI".to_owned(),
        models: vec!["gpt-5.6".to_owned(), "gpt-5.6-mini".to_owned()],
        default_model: Some("gpt-5.6".to_owned()),
        needs_key: true,
        has_key: true,
        attended_only: false,
    }
}

fn llm_task() -> ScheduledTaskInput {
    ScheduledTaskInput {
        name: "Inbox brief".to_owned(),
        enabled: Some(true),
        mode: Some(ScheduledTaskMode::Llm),
        cron: "0 9 * * 1-5".to_owned(),
        timezone: Some("UTC".to_owned()),
        prompt: Some("Summarize unread mail.".to_owned()),
        permission: Some(ScheduledTaskPermission::ReadOnly),
        mcp_server_ids: Some(Vec::new()),
        web_search_enabled: Some(false),
        notify: Some(true),
        ..ScheduledTaskInput::default()
    }
}

fn select_value(h: &Harness<MockView>, name: &str) -> String {
    let node = h.by_role("combobox", name).unwrap_or_else(|| panic!("no select {name}"));
    crate::support::subtree_texts(h, node.key()).concat()
}

/// ts: scheduled task editor offers an explicit App default and pins provider/model on choice
#[test]
fn scheduled_task_editor_offers_an_explicit_app_default_and_pins_provider_model_on_choice() {
    let mut h = mount_editor(llm_task(), |host| host.state.providers = vec![openai()]);
    assert_eq!(select_value(&h, "Scheduled task provider"), "App default (follows your selection)");
    assert!(h.by_role("combobox", "Scheduled task model").is_none(), "no model while the app default runs it");

    click_named(&mut h, "combobox", "Scheduled task provider");
    assert!(h.by_role("option", "App default (follows your selection)").is_some());
    click_named(&mut h, "option", "OpenAI");
    let ed = h.state().state.editor.as_ref().unwrap().effective();
    assert_eq!((ed.provider_id.as_deref(), ed.model.as_deref()), (Some("openai"), Some("gpt-5.6")));
    assert_eq!(select_value(&h, "Scheduled task model"), "GPT 5.6");

    click_named(&mut h, "combobox", "Scheduled task provider");
    click_named(&mut h, "option", "App default (follows your selection)");
    let ed = h.state().state.editor.as_ref().unwrap().effective();
    assert_eq!((ed.provider_id, ed.model), (None, None));

    // An Assistant-owned task keeps its provider and model.
    let mut owned = mount_editor(llm_task(), |host| {
        host.state.providers = vec![openai()];
        host.state.editor =
            Some(aiden_feature_scheduled::editor::ScheduledEditorState { assistant_owned: true, ..Default::default() });
    });
    assert!(is_disabled(&owned, "combobox", "Scheduled task provider"));
    owned.settle();
}

/// ts: provider guardrail is a soft inline warning only for LLM tasks that may not run
#[test]
fn provider_guardrail_is_a_soft_inline_warning_only_for_llm_tasks_that_may_not_run() {
    let antigravity = EditorProvider {
        id: "antigravity".to_owned(),
        label: "Google Antigravity".to_owned(),
        models: vec!["gemini-3.8-flash".to_owned()],
        ..openai()
    };
    let providers = vec![openai(), antigravity];
    let warning = |app_default: Option<&str>, pinned: Option<&str>| {
        let mut input = llm_task();
        input.provider_id = pinned.map(str::to_owned);
        input.model = pinned.map(|_| "gpt-5.6".to_owned());
        let list = providers.clone();
        let default = app_default.map(str::to_owned);
        let h = mount_editor(input, move |host| {
            host.state.providers = list;
            host.state.last_provider_id = default;
        });
        h.by_key("sched-editor-provider-warning").map(|n| {
            assert_eq!(n.info.role, "status");
            crate::support::subtree_texts(&h, n.key()).concat()
        })
    };
    // No app default at all.
    assert_eq!(
        warning(None, None).as_deref(),
        Some("No provider pinned. If no app default is available, this task cannot run.")
    );
    // An agent-backed default exists but cannot run unattended; the warning says so by name.
    assert_eq!(
        warning(Some("antigravity"), None).as_deref(),
        Some(
            "No provider pinned, and the app default (Google Antigravity) runs only in chats you have open. Pin a provider so this task can run."
        )
    );
    // A usable default, or a pinned provider, shows nothing.
    assert_eq!(warning(Some("openai"), None), None);
    assert_eq!(warning(None, Some("openai")), None);
    // The helper agrees with what the editor shows.
    assert_eq!(scheduled_task_provider_guardrail(ScheduledTaskMode::Llm, None, Some("openai"), Some(&providers)), None);
}

/// ts: the Model select stays bound to the helper's pinned model and never re-filters its options
#[test]
fn the_model_select_stays_bound_to_the_helpers_pinned_model_and_never_re_filters_its_options() {
    let mut input = llm_task();
    input.provider_id = Some("openai".to_owned());
    input.model = Some("gpt-5.6".to_owned());
    let mut h = mount_editor(input, |host| {
        host.state.providers = vec![
            openai(),
            EditorProvider {
                id: "anthropic".to_owned(),
                label: "Anthropic".to_owned(),
                models: vec!["claude".to_owned()],
                default_model: None,
                ..openai()
            },
        ];
        host.state.hidden_models = Some(aiden_json::json!({ "openai": ["gpt-5.6"] }));
    });
    // The Select value is the helper's pinned (possibly hidden) model, prepended to the options.
    assert_eq!(select_value(&h, "Scheduled task model"), "GPT 5.6");
    click_named(&mut h, "combobox", "Scheduled task model");
    let labels: Vec<String> = h.all_by_role("option").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(labels, ["GPT 5.6", "GPT 5.6 Mini"]);
    h.press("Escape");
    h.settle();
    // A stale pinned model from another provider never leaks into the new provider.
    click_named(&mut h, "combobox", "Scheduled task provider");
    click_named(&mut h, "option", "Anthropic");
    let ed = h.state().state.editor.as_ref().unwrap().effective();
    assert_eq!(ed.model.as_deref(), Some("claude"));
}

/// ts: a selected MCP server that no longer exists is listed by its id, not a generic label
#[test]
fn a_selected_mcp_server_that_no_longer_exists_is_listed_by_its_id_not_a_generic_label() {
    let server = |id: &str, name: &str, enabled: bool| EditorMcpServer {
        id: id.to_owned(),
        name: name.to_owned(),
        enabled,
        hidden: false,
    };
    let choices = scheduled_task_mcp_server_choices(
        &[server("gmail", "Gmail", true), server("notion", "Notion", false), server("linear", "Linear", false)],
        &["notion".to_owned(), "github-work".to_owned()],
    );
    assert_eq!(choices.unavailable_mcp_ids, ["notion", "github-work"]);
    let rows: Vec<(String, String, bool)> =
        choices.visible_mcp_servers.into_iter().map(|s| (s.id, s.name, s.enabled)).collect();
    assert_eq!(
        rows,
        [
            ("gmail".to_owned(), "Gmail".to_owned(), true),
            // A disabled but still configured selection keeps its own name.
            ("notion".to_owned(), "Notion".to_owned(), false),
            ("github-work".to_owned(), "Unavailable connector (github-work)".to_owned(), false),
        ]
    );
}

/// ts: a selected server switched off for the model is shown as unavailable with that reason, and unselected ones are not offered
#[test]
fn a_selected_server_switched_off_for_the_model_is_shown_as_unavailable_with_that_reason_and_unselected_ones_are_not_offered()
 {
    let server = |id: &str, name: &str, hidden: bool| EditorMcpServer {
        id: id.to_owned(),
        name: name.to_owned(),
        enabled: true,
        hidden,
    };
    let choices = scheduled_task_mcp_server_choices(
        &[server("gmail", "Gmail", false), server("drive", "Drive", true), server("notes", "Notes", true)],
        &["drive".to_owned()],
    );
    assert_eq!(choices.unavailable_mcp_ids, ["drive"]);
    let rows: Vec<(String, bool, Option<String>)> =
        choices.visible_mcp_servers.into_iter().map(|s| (s.id, s.enabled, s.unavailable_reason)).collect();
    assert_eq!(
        rows,
        [
            ("gmail".to_owned(), true, None),
            (
                "drive".to_owned(),
                false,
                Some("Off for the model in Settings → Skills & Connectors → Connectors".to_owned())
            ),
        ]
    );
}

fn watch_task(source: ScheduledTaskWatchSource, every: u32, full: bool) -> ScheduledTaskInput {
    ScheduledTaskInput {
        cron: String::new(),
        permission: Some(if full { ScheduledTaskPermission::Full } else { ScheduledTaskPermission::ReadOnly }),
        trigger: Some(Some(ScheduledTaskTrigger::Watch {
            source,
            every_minutes: every,
            every_seconds: None,
            agent_proposed: None,
        })),
        ..llm_task()
    }
}

fn watch_alerts(h: &Harness<MockView>) -> Vec<String> {
    h.all_by_role("alert").iter().filter_map(|n| n.name().map(str::to_owned)).collect()
}

/// ts: the watch fields flag a bad address and say a script watch needs Full permission
#[test]
fn the_watch_fields_flag_a_bad_address_and_say_a_script_watch_needs_full_permission() {
    let url = |u: &str| ScheduledTaskWatchSource::Url { url: u.to_owned() };
    let bad = mount_editor(watch_task(url("http://example.com"), 15, false), |_| {});
    assert!(watch_alerts(&bad).iter().any(|a| a.contains("Use an https address")), "{:?}", watch_alerts(&bad));
    let good = mount_editor(watch_task(url("https://example.com"), 15, false), |_| {});
    assert!(watch_alerts(&good).is_empty(), "{:?}", watch_alerts(&good));
    let script = ScheduledTaskWatchSource::Script { script: "check.sh".to_owned() };
    let with_scripts = |host: &mut MockView| {
        host.state.editor = Some(aiden_feature_scheduled::editor::ScheduledEditorState {
            scripts: vec!["check.sh".to_owned()],
            ..Default::default()
        });
    };
    let read_only = mount_editor(watch_task(script.clone(), 45, false), with_scripts);
    assert!(has_text_containing(&read_only, "needs Full permission"));
    let full = mount_editor(watch_task(script, 45, true), with_scripts);
    assert!(has_text_containing(&full, "AIDEN_CHECK_STATE"));
}

/// ts: link filters are written one field = value per line; lines without a field are ignored
#[test]
fn link_filters_are_written_one_field_value_per_line_lines_without_a_field_are_ignored() {
    assert_eq!(
        parse_link_filter_lines("action = opened\n= nope\nnot a filter\npull_request.state=closed = yes"),
        [
            ScheduledTaskLinkFilter { path: "action".to_owned(), equals: "opened".to_owned() },
            ScheduledTaskLinkFilter { path: "pull_request.state".to_owned(), equals: "closed = yes".to_owned() },
        ]
    );
}

/// rust-only: the link editor fields make a link trigger with its gap, filters, chosen fields,
/// repeat check and signature header.
#[test]
fn the_link_editor_fields_make_and_save_a_link_trigger() {
    let mut h = mount_editor(llm_task(), |_| {});
    click_named(&mut h, "combobox", "When the task runs");
    click_named(&mut h, "option", "When its link is called");
    for text in [
        "Link",
        "Made after saving",
        "At most every",
        "Only when",
        "Fields to pass",
        "Same call when",
        "Signature header",
    ] {
        assert!(has_text_containing(&h, text) || has_text(&h, text), "missing link field: {text}");
    }
    click_named(&mut h, "combobox", "Shortest gap between runs");
    click_named(&mut h, "option", "10 min");
    h.focus("sched-editor-link-filters");
    h.type_text("action = opened");
    h.focus("sched-editor-link-fields");
    h.type_text("pull_request.title, sender.login");
    h.focus("sched-editor-link-dedupe");
    h.type_text("delivery.id");
    h.focus("sched-editor-link-signature");
    h.type_text("x-signature-256");
    h.settle();
    let expected = ScheduledTaskTrigger::Webhook {
        gap_minutes: 10,
        signature_header: Some("x-signature-256".to_owned()),
        filters: Some(vec![ScheduledTaskLinkFilter { path: "action".to_owned(), equals: "opened".to_owned() }]),
        dedupe_path: Some("delivery.id".to_owned()),
        include_fields: Some(vec!["pull_request.title".to_owned(), "sender.login".to_owned()]),
    };
    assert_eq!(h.state().state.editor.as_ref().unwrap().save_input().trigger, Some(Some(expected.clone())));
    review_and_save(&mut h);
    assert_eq!(h.state().saved.len(), 1);
    assert_eq!(h.state().saved[0].trigger, Some(Some(expected)));
}
