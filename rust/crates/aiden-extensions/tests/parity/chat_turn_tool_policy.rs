//! port-of: main/services/chat-turn-tool-policy.test.ts

use std::collections::BTreeSet;
use std::sync::{Arc, RwLock};

use aiden_extensions::chat_turn_tool_policy::{
    ChatToolOffers, ChatToolSurface, ChatTurnAudience, ChatTurnAudienceOptions, ChatTurnAudienceParams,
    ChatTurnOwnerScope, ChildChatsOfferInput, InlineVisualsMode, ScreenedMessage, TurnArgsRefusalRule, TurnToolRefusal,
    arg_is, chat_tool_offers, chat_turn_args_tool_refusal, chat_turn_args_tool_refusal_with_rules,
    chat_turn_audience_for, chat_turn_tool_refusal, chat_turn_tool_refusal_reason, declares_app_tools,
    declares_window_tools, default_turn_args_refusal_rules, first_turn_tool_refusal, offers_child_chats,
    person_wrote_chat_turn, refused_for_want_of_window, screened_prompt_answers_person, windowless_chat_turn,
};
use aiden_json::{Value, json};

fn workspace() -> ChatToolSurface {
    ChatToolSurface {
        usage_source: Some("chat".to_owned()),
        interaction_surface: None,
        bot: false,
        assistant: false,
        harness_provider: false,
        excluded_tool_names: BTreeSet::new(),
    }
}

fn attended() -> ChatTurnAudience {
    ChatTurnAudience::default()
}

/// ts: the chat's declarations depend on the chat alone
#[test]
fn the_chats_declarations_depend_on_the_chat_alone() {
    assert_eq!(chat_tool_offers(&workspace()), ChatToolOffers { hooks: true });
    assert_eq!(chat_tool_offers(&ChatToolSurface { bot: true, ..workspace() }), ChatToolOffers { hooks: false });
    assert_eq!(
        chat_tool_offers(&ChatToolSurface { usage_source: Some("schedule".to_owned()), ..workspace() }),
        ChatToolOffers { hooks: false }
    );
    assert_eq!(
        chat_tool_offers(&ChatToolSurface { interaction_surface: Some("telegram".to_owned()), ..workspace() }),
        ChatToolOffers { hooks: false }
    );
    assert_eq!(
        chat_tool_offers(&ChatToolSurface { excluded_tool_names: BTreeSet::from(["hooks".to_owned()]), ..workspace() }),
        ChatToolOffers { hooks: false }
    );
}

/// ts: an attended turn on this computer refuses nothing
#[test]
fn an_attended_turn_on_this_computer_refuses_nothing() {
    let audience = ChatTurnAudience { inline_visuals: Some(InlineVisualsMode::Automatic), ..attended() };
    for name in [
        "hooks",
        "computer_use",
        "form_fill",
        "subagent",
        "ask_user_question",
        "workspace_artifact",
        "render_artifact",
        "render_ui",
        "read_file",
    ] {
        assert_eq!(chat_turn_tool_refusal_reason(&workspace(), &audience, name), None, "{name}");
    }
}

/// ts: an unattended follow-up refuses what needs someone watching, and says why
#[test]
fn an_unattended_follow_up_refuses_what_needs_someone_watching_and_says_why() {
    let audience = ChatTurnAudience { unattended: true, ..attended() };
    let surface = workspace();
    for name in ["hooks", "computer_use", "form_fill"] {
        let reason = chat_turn_tool_refusal_reason(&surface, &audience, name).unwrap_or_default();
        assert!(
            reason.starts_with(&format!("{name} is not available in this turn: nobody is watching this follow-up")),
            "{name}: {reason}"
        );
    }
    assert_eq!(chat_turn_tool_refusal_reason(&surface, &audience, "subagent"), None);
    let refuse_args = chat_turn_args_tool_refusal(audience);
    for allowed in ["list", "status", "wait", "stop", "steer"] {
        assert_eq!(refuse_args("subagent", &json!({ "action": allowed })), None, "{allowed}");
    }
    for blocked in [
        json!({ "tasks": [{ "role": "scout", "label": "x", "task": "y" }] }),
        json!({ "action": "run", "execution": "background", "tasks": [{ "role": "scout", "label": "x", "task": "y" }] }),
        json!({ "action": "run", "execution": "foreground", "tasks": [{ "role": "scout", "label": "x", "task": "y" }] }),
        json!({ "action": "retry", "runId": "run-1" }),
        json!({ "action": "resume", "runId": "run-1", "instruction": "continue" }),
        json!({ "action": "detach", "runId": "run-1" }),
    ] {
        let reason = refuse_args("subagent", &blocked).unwrap_or_default();
        assert!(reason.contains("cannot launch, retry, resume, or detach helpers"), "{blocked:?}: {reason}");
    }
    assert_eq!(
        chat_turn_tool_refusal_reason(
            &surface,
            &ChatTurnAudience { unattended: true, ..attended() },
            "workspace_artifact"
        ),
        None
    );
    assert_eq!(
        chat_turn_tool_refusal_reason(&surface, &ChatTurnAudience { unattended: true, ..attended() }, "read_file"),
        None
    );
}

/// ts: a turn from a paired device refuses what only this computer can show or approve
#[test]
fn a_turn_from_a_paired_device_refuses_what_only_this_computer_can_show_or_approve() {
    let audience = ChatTurnAudience { remote_audience: true, ..attended() };
    let surface = workspace();
    let wa = chat_turn_tool_refusal_reason(&surface, &audience, "workspace_artifact").unwrap_or_default();
    assert!(wa.contains("not available in this turn: the request came from a paired device"), "{wa}");
    let hooks = chat_turn_tool_refusal_reason(&surface, &audience, "hooks").unwrap_or_default();
    assert!(hooks.contains("not available in this turn") && hooks.contains("paired device"), "{hooks}");
    for name in ["computer_use", "form_fill"] {
        let reason = chat_turn_tool_refusal_reason(&surface, &audience, name).unwrap_or_default();
        assert!(
            reason.contains("not available in this turn: the request came from a paired device, and Computer Use is granted only on this computer"),
            "{name}: {reason}"
        );
    }
    assert_eq!(chat_turn_tool_refusal_reason(&surface, &audience, "ask_user_question"), None);
}

/// ts: a paired device that cannot show question prompts has the question call refused
#[test]
fn a_paired_device_that_cannot_show_question_prompts_has_the_question_call_refused() {
    let audience = ChatTurnAudience { remote_audience: true, question_prompts_unavailable: true, ..attended() };
    let reason = chat_turn_tool_refusal_reason(&workspace(), &audience, "ask_user_question").unwrap_or_default();
    assert!(
        reason.starts_with(
            "ask_user_question is not available in this turn: the paired device that sent it cannot show question prompts"
        ),
        "{reason}"
    );
    assert_eq!(chat_turn_tool_refusal_reason(&workspace(), &audience, "read_file"), None);
}

/// ts: inline visuals On request draw only in a /visualize turn
#[test]
fn inline_visuals_on_request_draw_only_in_a_visualize_turn() {
    let plain = ChatTurnAudience { inline_visuals: Some(InlineVisualsMode::OnRequest), ..attended() };
    for name in ["render_ui", "render_artifact"] {
        let reason = chat_turn_tool_refusal_reason(&workspace(), &plain, name).unwrap_or_default();
        assert!(reason.contains("not available in this turn") && reason.contains("/visualize"), "{name}: {reason}");
    }
    let vis = ChatTurnAudience { inline_visuals: Some(InlineVisualsMode::OnRequest), visualize: true, ..attended() };
    assert_eq!(chat_turn_tool_refusal_reason(&workspace(), &vis, "render_ui"), None);
    assert_eq!(chat_turn_tool_refusal_reason(&workspace(), &vis, "render_artifact"), None);
}

/// ts: a generation's options and parameters decide which calls the turn refuses
#[test]
fn a_generations_options_and_parameters_decide_which_calls_the_turn_refuses() {
    let names = [
        "hooks",
        "computer_use",
        "form_fill",
        "subagent",
        "ask_user_question",
        "workspace_artifact",
        "render_ui",
        "render_artifact",
        "preview_visual",
        "read_file",
    ];
    let cases: Vec<(&str, ChatTurnAudienceOptions, ChatTurnAudienceParams, Vec<&str>)> = vec![
        (
            "an attended turn on this computer",
            ChatTurnAudienceOptions::default(),
            ChatTurnAudienceParams::default(),
            vec![],
        ),
        (
            "an unattended follow-up",
            ChatTurnAudienceOptions { unattended: true, ..Default::default() },
            ChatTurnAudienceParams::default(),
            vec!["hooks", "computer_use", "form_fill"],
        ),
        (
            "a paired device",
            ChatTurnAudienceOptions { visual_audience: Some("remote".to_owned()), ..Default::default() },
            ChatTurnAudienceParams::default(),
            vec!["hooks", "computer_use", "form_fill", "workspace_artifact"],
        ),
        (
            "a paired device that cannot show question prompts",
            ChatTurnAudienceOptions {
                visual_audience: Some("remote".to_owned()),
                question_prompts_unavailable: true,
                ..Default::default()
            },
            ChatTurnAudienceParams::default(),
            vec!["hooks", "computer_use", "form_fill", "ask_user_question", "workspace_artifact"],
        ),
        (
            "inline visuals On request without /visualize",
            ChatTurnAudienceOptions::default(),
            ChatTurnAudienceParams { inline_visuals: Some(InlineVisualsMode::OnRequest), visualize: false },
            vec!["render_ui", "render_artifact", "preview_visual"],
        ),
        (
            "inline visuals On request with /visualize",
            ChatTurnAudienceOptions::default(),
            ChatTurnAudienceParams { inline_visuals: Some(InlineVisualsMode::OnRequest), visualize: true },
            vec![],
        ),
        (
            "automatic inline visuals",
            ChatTurnAudienceOptions::default(),
            ChatTurnAudienceParams { inline_visuals: Some(InlineVisualsMode::Automatic), visualize: false },
            vec![],
        ),
        (
            "a paired device with inline visuals On request",
            ChatTurnAudienceOptions { visual_audience: Some("remote".to_owned()), ..Default::default() },
            ChatTurnAudienceParams { inline_visuals: Some(InlineVisualsMode::OnRequest), visualize: false },
            vec![
                "hooks",
                "computer_use",
                "form_fill",
                "workspace_artifact",
                "render_ui",
                "render_artifact",
                "preview_visual",
            ],
        ),
    ];
    for (label, opts, params, expected) in cases {
        let audience = chat_turn_audience_for(&opts, &params);
        let actual: Vec<&str> = names
            .iter()
            .copied()
            .filter(|n| chat_turn_tool_refusal_reason(&workspace(), &audience, n).is_some())
            .collect();
        assert_eq!(actual, expected, "{label}");
    }
}

/// ts: several turn refusals give the first reason that applies
#[test]
fn several_turn_refusals_give_the_first_reason_that_applies() {
    let list: Arc<RwLock<Vec<TurnToolRefusal>>> =
        Arc::new(RwLock::new(vec![Arc::new(
            |name: &str, _| {
                if name == "a" { Some("first".to_owned()) } else { None }
            },
        )]));
    let refuse = first_turn_tool_refusal(list.clone());
    list.write().unwrap().push(Arc::new(
        |name: &str, _| {
            if matches!(name, "a" | "b") { Some("second".to_owned()) } else { None }
        },
    ));
    assert_eq!(refuse("a", &json!({})).as_deref(), Some("first"));
    assert_eq!(refuse("b", &json!({})).as_deref(), Some("second"));
    assert_eq!(refuse("c", &json!({})), None);
}

/// ts: a chat turn main starts with no window refuses every call that needs one, including tools named later
#[test]
fn a_chat_turn_main_starts_with_no_window_refuses_every_call_that_needs_one_including_tools_named_later() {
    let window_only = Arc::new(RwLock::new(BTreeSet::new()));
    let mut audience = chat_turn_audience_for(
        &ChatTurnAudienceOptions { windowless: true, ..Default::default() },
        &Default::default(),
    );
    audience.window_only_tool_names = Some(window_only.clone());
    let refuse = chat_turn_tool_refusal(workspace(), audience);
    for name in ["computer_use", "form_fill", "hooks", "ask_user_question", "todo", "advisor"] {
        let reason = refuse(name, &json!({})).unwrap_or_default();
        assert!(
            reason.starts_with(&format!("{name} is not available in this turn:"))
                && reason.contains("no window owns it"),
            "{name}: {reason}"
        );
    }
    assert_eq!(refuse("browser_open", &json!({})), None);
    window_only.write().unwrap().insert("browser_open".to_owned());
    let reason = refuse("browser_open", &json!({})).unwrap_or_default();
    assert!(reason.contains("no window owns it"), "{reason}");
    for name in ["read_file", "workspace_artifact", "subagent", "render_artifact"] {
        assert_eq!(refuse(name, &json!({})), None, "{name}");
    }
}

/// ts: only a workspace chat turn with no window and no paired device is windowless
#[test]
fn only_a_workspace_chat_turn_with_no_window_and_no_paired_device_is_windowless() {
    let owed = ChatTurnOwnerScope {
        window: false,
        remote: false,
        usage_source: Some("chat".to_owned()),
        interaction_surface: None,
        assistant_mode: false,
        bot_bound: false,
    };
    let cases = [
        ("an owed turn or a follow-up", owed.clone(), true, true),
        ("a turn in the chat's window", ChatTurnOwnerScope { window: true, ..owed.clone() }, false, true),
        ("a paired device's turn", ChatTurnOwnerScope { remote: true, ..owed.clone() }, false, false),
        (
            "a scheduled run",
            ChatTurnOwnerScope { usage_source: Some("scheduled".to_owned()), ..owed.clone() },
            false,
            false,
        ),
        (
            "a Telegram turn",
            ChatTurnOwnerScope { interaction_surface: Some("telegram".to_owned()), ..owed.clone() },
            false,
            false,
        ),
        ("an Assistant turn", ChatTurnOwnerScope { assistant_mode: true, ..owed.clone() }, false, false),
        ("a Bot turn", ChatTurnOwnerScope { bot_bound: true, ..owed.clone() }, false, false),
    ];
    for (label, scope, wl, decl) in cases {
        assert_eq!(windowless_chat_turn(&scope), wl, "{label}");
        assert_eq!(declares_window_tools(&scope), decl, "{label}");
    }
}

/// ts: Aiden's settings and scheduling tools are declared only for a turn a person can attend and that may schedule
#[test]
fn aidens_settings_and_scheduling_tools_are_declared_only_for_a_turn_a_person_can_attend_and_that_may_schedule() {
    let owed = ChatTurnOwnerScope {
        window: false,
        remote: false,
        usage_source: Some("chat".to_owned()),
        interaction_surface: None,
        assistant_mode: false,
        bot_bound: false,
    };
    let cases = [
        ("a turn in the chat's window", ChatTurnOwnerScope { window: true, ..owed.clone() }, false, true, true),
        ("a paired device's turn", ChatTurnOwnerScope { remote: true, ..owed.clone() }, false, true, true),
        ("an owed turn or a follow-up", owed.clone(), false, true, true),
        (
            "a scheduled run with no window",
            ChatTurnOwnerScope { usage_source: Some("scheduled".to_owned()), ..owed.clone() },
            false,
            true,
            false,
        ),
        ("a turn that may not schedule", ChatTurnOwnerScope { window: true, ..owed.clone() }, false, false, false),
        ("a Bot turn", ChatTurnOwnerScope { window: true, bot_bound: true, ..owed.clone() }, false, true, false),
        (
            "a Telegram turn",
            ChatTurnOwnerScope { remote: true, interaction_surface: Some("telegram".to_owned()), ..owed.clone() },
            false,
            true,
            false,
        ),
        (
            "an unattended Assistant turn",
            ChatTurnOwnerScope { window: true, assistant_mode: true, ..owed.clone() },
            false,
            true,
            false,
        ),
        (
            "an attended Assistant turn",
            ChatTurnOwnerScope { window: true, assistant_mode: true, ..owed.clone() },
            true,
            true,
            true,
        ),
    ];
    for (label, scope, attended_assistant, sched, expected) in cases {
        assert_eq!(declares_app_tools(&scope, attended_assistant, sched), expected, "{label}");
    }
}

/// ts: a check-back is set only in a turn the person started; list and cancel work in every turn
#[test]
fn a_check_back_is_set_only_in_a_turn_the_person_started_list_and_cancel_work_in_every_turn() {
    let cases = [
        ("a turn in the chat's window", ChatTurnAudienceOptions::default(), true),
        (
            "a phone- or paired-Mac-sent turn",
            ChatTurnAudienceOptions { visual_audience: Some("remote".to_owned()), ..Default::default() },
            true,
        ),
        ("an unattended follow-up", ChatTurnAudienceOptions { unattended: true, ..Default::default() }, false),
        (
            "an owed turn answering a notice, with no window",
            ChatTurnAudienceOptions { windowless: true, ..Default::default() },
            false,
        ),
        (
            "an owed turn answering the person's queued message",
            ChatTurnAudienceOptions { windowless: true, answers_person: true, ..Default::default() },
            true,
        ),
        (
            "an unattended follow-up never counts as the person's",
            ChatTurnAudienceOptions { unattended: true, windowless: true, answers_person: true, ..Default::default() },
            false,
        ),
        ("a goal round", ChatTurnAudienceOptions { goal_round: true, ..Default::default() }, false),
        (
            "a lead chat's turn in a chat it started",
            ChatTurnAudienceOptions {
                lead_chat_turn: true,
                visual_audience: Some("remote".to_owned()),
                ..Default::default()
            },
            false,
        ),
    ];
    for (label, opts, may_set) in cases {
        let turn = chat_turn_audience_for(&opts, &Default::default());
        let refuse = first_turn_tool_refusal(Arc::new(RwLock::new(vec![
            chat_turn_tool_refusal(workspace(), turn.clone()),
            chat_turn_args_tool_refusal(turn),
        ])));
        let reason = refuse("check_back", &json!({ "action": "set", "in_minutes": 10, "note": "look again" }));
        if may_set {
            assert_eq!(reason, None, "{label}");
        } else {
            let r = reason.unwrap_or_default();
            assert!(r.starts_with("check_back cannot set a check-back in this turn: Aiden started it"), "{label}: {r}");
        }
        assert_eq!(refuse("check_back", &json!({ "action": "list" })), None, "{label}");
        assert_eq!(refuse("check_back", &json!({ "action": "cancel", "id": "cb_1" })), None, "{label}");
        assert_eq!(refuse("wake_up", &json!({ "action": "set" })), None, "{label}");
    }
    let woken = chat_turn_args_tool_refusal(chat_turn_audience_for(
        &ChatTurnAudienceOptions { unattended: true, ..Default::default() },
        &Default::default(),
    ));
    assert_eq!(woken("check_back", &Value::Null), None);
    assert_eq!(woken("check_back", &json!(["set"])), None);
}

/// ts: child_chats starts chats only in a turn the person started; its other actions work in every turn
#[test]
fn child_chats_starts_chats_only_in_a_turn_the_person_started_its_other_actions_work_in_every_turn() {
    let cases = [
        ("a turn in the chat's window", ChatTurnAudienceOptions::default(), true),
        (
            "a phone- or paired-Mac-sent turn",
            ChatTurnAudienceOptions { visual_audience: Some("remote".to_owned()), ..Default::default() },
            true,
        ),
        ("an unattended follow-up", ChatTurnAudienceOptions { unattended: true, ..Default::default() }, false),
        ("an owed turn with no window", ChatTurnAudienceOptions { windowless: true, ..Default::default() }, false),
        ("a goal round", ChatTurnAudienceOptions { goal_round: true, ..Default::default() }, false),
        (
            "a lead chat's turn in a chat it started",
            ChatTurnAudienceOptions {
                lead_chat_turn: true,
                visual_audience: Some("remote".to_owned()),
                ..Default::default()
            },
            false,
        ),
    ];
    for (label, opts, may_start) in cases {
        let turn = chat_turn_audience_for(&opts, &Default::default());
        let refuse = first_turn_tool_refusal(Arc::new(RwLock::new(vec![
            chat_turn_tool_refusal(workspace(), turn.clone()),
            chat_turn_args_tool_refusal(turn),
        ])));
        let reason = refuse(
            "child_chats",
            &json!({ "action": "start", "chats": [{ "title": "Docs", "task": "Update the docs" }] }),
        );
        if may_start {
            assert_eq!(reason, None, "{label}");
        } else {
            let r = reason.unwrap_or_default();
            assert!(
                r.starts_with("child_chats cannot start chats in this turn: starting chats needs the person here"),
                "{label}: {r}"
            );
        }
        for action in ["list", "read", "wait", "send", "stop"] {
            assert_eq!(
                refuse(
                    "child_chats",
                    &json!({ "action": action, "chat_id": "c1", "chat_ids": ["c1"], "text": "go on" })
                ),
                None,
                "{label}: {action}"
            );
        }
    }
}

/// ts: only a chat turn the person wrote counts as theirs; a scheduled run posting into the chat does not
#[test]
fn only_a_chat_turn_the_person_wrote_counts_as_theirs_a_scheduled_run_posting_into_the_chat_does_not() {
    let cases = [
        ("a turn in the chat's window", None, ChatTurnAudienceOptions::default(), true),
        (
            "a phone- or paired-Mac-sent turn",
            None,
            ChatTurnAudienceOptions { visual_audience: Some("remote".to_owned()), ..Default::default() },
            true,
        ),
        (
            "an owed turn answering the person's queued message",
            Some("chat"),
            ChatTurnAudienceOptions { windowless: true, answers_person: true, ..Default::default() },
            true,
        ),
        (
            "a scheduled task's run in the chat",
            Some("chat"),
            ChatTurnAudienceOptions { scheduled_run: true, ..Default::default() },
            false,
        ),
        (
            "an unattended follow-up",
            Some("chat"),
            ChatTurnAudienceOptions { unattended: true, ..Default::default() },
            false,
        ),
        (
            "an owed turn answering a notice",
            Some("chat"),
            ChatTurnAudienceOptions { windowless: true, ..Default::default() },
            false,
        ),
        ("a goal round", Some("chat"), ChatTurnAudienceOptions { goal_round: true, ..Default::default() }, false),
        ("a Telegram turn", Some("telegram"), ChatTurnAudienceOptions::default(), false),
    ];
    for (label, usage_source, opts, expected) in cases {
        assert_eq!(
            person_wrote_chat_turn(usage_source, &chat_turn_audience_for(&opts, &Default::default())),
            expected,
            "{label}"
        );
    }
}

/// ts: an args-aware rule is one row: a tool, which turns, which arguments and a reason
#[test]
fn an_args_aware_rule_is_one_row_a_tool_which_turns_which_arguments_and_a_reason() {
    let rule = || TurnArgsRefusalRule {
        tool: "subagent",
        turns: |t| t.goal_round,
        args: arg_is("execution", vec![Value::String("background".into())]),
        reason: "no background helpers in a goal round".to_owned(),
    };
    let refuse = chat_turn_args_tool_refusal_with_rules(
        chat_turn_audience_for(
            &ChatTurnAudienceOptions { goal_round: true, ..Default::default() },
            &Default::default(),
        ),
        vec![rule()],
    );
    assert_eq!(
        refuse("subagent", &json!({ "execution": "background" })).as_deref(),
        Some("no background helpers in a goal round")
    );
    assert_eq!(refuse("subagent", &json!({ "execution": "foreground" })), None);
    assert_eq!(refuse("subagent", &json!({})), None);

    let attended_refuse = chat_turn_args_tool_refusal_with_rules(
        chat_turn_audience_for(&Default::default(), &Default::default()),
        vec![rule()],
    );
    assert_eq!(attended_refuse("subagent", &json!({ "execution": "background" })), None);
}

/// ts: a goal round may run only read-only foreground helpers and read/control actions; the person's own turns may run any
#[test]
fn a_goal_round_may_run_only_read_only_foreground_helpers_and_read_control_actions_the_persons_own_turns_may_run_any() {
    let round = chat_turn_audience_for(
        &ChatTurnAudienceOptions { goal_round: true, windowless: true, ..Default::default() },
        &Default::default(),
    );
    let refuse_round = first_turn_tool_refusal(Arc::new(RwLock::new(vec![
        chat_turn_tool_refusal(workspace(), round.clone()),
        chat_turn_args_tool_refusal_with_rules(round, default_turn_args_refusal_rules(true)),
    ])));
    let person = chat_turn_audience_for(&Default::default(), &Default::default());
    let refuse_person = first_turn_tool_refusal(Arc::new(RwLock::new(vec![
        chat_turn_tool_refusal(workspace(), person.clone()),
        chat_turn_args_tool_refusal_with_rules(person, default_turn_args_refusal_rules(true)),
    ])));
    let task = |role: &str| json!({ "role": role, "label": role, "task": "look" });
    let cases: Vec<(&str, Value, Option<&str>)> = vec![
        (
            "foreground read-only roles",
            json!({ "execution": "foreground", "tasks": [task("scout"), task("planner"), task("reviewer")] }),
            None,
        ),
        (
            "foreground read-only with web and read connectors",
            json!({ "execution": "foreground", "tasks": [{ "role": "scout", "label": "scout", "task": "look", "capabilities": { "workspaceRead": true, "web": true, "mcp": [{ "serverId": "s", "tools": ["t"] }] } }] }),
            None,
        ),
        ("listing", json!({ "action": "list" }), None),
        ("status", json!({ "action": "status" }), None),
        ("wait", json!({ "action": "wait", "runId": "run-1" }), None),
        ("stop", json!({ "action": "stop", "runId": "run-1" }), None),
        ("steer", json!({ "action": "steer", "runId": "run-1", "instruction": "focus on tests" }), None),
        (
            "omitted execution defaults to background",
            json!({ "tasks": [task("scout")] }),
            Some("cannot launch background helpers"),
        ),
        (
            "explicit background launch",
            json!({ "execution": "background", "tasks": [task("scout")] }),
            Some("cannot launch background helpers"),
        ),
        (
            "implementer",
            json!({ "execution": "foreground", "tasks": [task("scout"), task("implementer")] }),
            Some("subagent can only run read-only helpers in a keep-going round"),
        ),
        (
            "reviewer asking for writes",
            json!({ "execution": "foreground", "tasks": [{ "role": "reviewer", "label": "reviewer", "task": "look", "capabilities": { "workspaceRead": true, "web": false, "mcp": [], "workspaceWrite": true } }] }),
            Some("subagent can only run read-only helpers in a keep-going round"),
        ),
        (
            "batch asking for shell",
            json!({ "execution": "foreground", "capabilities": { "workspaceRead": true, "web": false, "mcp": [], "shell": true }, "tasks": [task("scout")] }),
            Some("subagent can only run read-only helpers in a keep-going round"),
        ),
        (
            "mutating connectors",
            json!({ "execution": "foreground", "tasks": [{ "role": "scout", "label": "scout", "task": "look", "capabilities": { "workspaceRead": false, "web": false, "mcp": [], "mcpMutations": [{ "serverId": "s", "tools": ["write"] }] } }] }),
            Some("subagent can only run read-only helpers in a keep-going round"),
        ),
        (
            "nest helpers",
            json!({ "execution": "foreground", "tasks": [{ "role": "planner", "label": "planner", "task": "look", "capabilities": { "workspaceRead": true, "web": false, "mcp": [], "delegate": true } }] }),
            Some("subagent can only run read-only helpers in a keep-going round"),
        ),
        (
            "task with no role",
            json!({ "execution": "foreground", "tasks": [{ "label": "x", "task": "y" }] }),
            Some("subagent can only run read-only helpers in a keep-going round"),
        ),
        (
            "retry",
            json!({ "action": "retry", "runId": "run-1" }),
            Some("subagent can only run read-only helpers in a keep-going round"),
        ),
        (
            "resume",
            json!({ "action": "resume", "runId": "run-1", "instruction": "more" }),
            Some("subagent can only run read-only helpers in a keep-going round"),
        ),
        (
            "detach",
            json!({ "action": "detach", "runId": "run-1" }),
            Some("subagent can only run read-only helpers in a keep-going round"),
        ),
    ];
    for (label, args, pattern) in cases {
        let reason = refuse_round("subagent", &args);
        if let Some(pat) = pattern {
            let r = reason.unwrap_or_default();
            assert!(r.contains(pat), "{label}: expected {pat:?} in {r:?}");
        } else {
            assert_eq!(reason, None, "{label}");
        }
        assert_eq!(refuse_person("subagent", &args), None, "{label}: person's own turn");
    }
}

/// ts: a windowless goal round refuses window tools and approvals only the chat's window can give, pointing at Continue here; a round on screen has them
#[test]
fn a_windowless_goal_round_refuses_window_tools_and_approvals_only_the_chats_window_can_give_pointing_at_continue_here_a_round_on_screen_has_them()
 {
    let mut audience = chat_turn_audience_for(
        &ChatTurnAudienceOptions { goal_round: true, windowless: true, ..Default::default() },
        &Default::default(),
    );
    audience.window_only_tool_names = Some(Arc::new(RwLock::new(BTreeSet::from(["browser_navigate".to_owned()]))));
    for name in ["classify", "generate_image", "computer_use", "browser_navigate", "todo"] {
        let reason = chat_turn_tool_refusal_reason(&workspace(), &audience, name).unwrap_or_default();
        assert!(
            reason.starts_with(&format!("{name} is not available in this round: the chat isn't open on screen"))
                && reason.contains("Continue here"),
            "{name}: {reason}"
        );
        assert!(refused_for_want_of_window(&audience, name), "{name}");
    }
    assert_eq!(chat_turn_tool_refusal_reason(&workspace(), &audience, "bash"), None);
    assert!(!refused_for_want_of_window(&audience, "bash"));

    let owed_audience = chat_turn_audience_for(
        &ChatTurnAudienceOptions { windowless: true, ..Default::default() },
        &Default::default(),
    );
    assert_eq!(chat_turn_tool_refusal_reason(&workspace(), &owed_audience, "generate_image"), None);
    assert!(
        chat_turn_tool_refusal_reason(&workspace(), &owed_audience, "computer_use")
            .unwrap_or_default()
            .contains("no window owns it")
    );

    let on_screen = chat_turn_audience_for(
        &ChatTurnAudienceOptions { goal_round: true, ..Default::default() },
        &Default::default(),
    );
    for name in ["generate_image", "computer_use", "todo"] {
        assert_eq!(chat_turn_tool_refusal_reason(&workspace(), &on_screen, name), None, "{name}");
        assert!(!refused_for_want_of_window(&on_screen, name), "{name}");
    }
}

/// ts: propose_goal runs only in a turn the person started on this computer
#[test]
fn propose_goal_runs_only_in_a_turn_the_person_started_on_this_computer() {
    let refusal = |opts: ChatTurnAudienceOptions| {
        chat_turn_args_tool_refusal(chat_turn_audience_for(&opts, &Default::default()))(
            "propose_goal",
            &json!({ "objective": "Ship the release" }),
        )
    };
    assert_eq!(refusal(ChatTurnAudienceOptions::default()), None);
    assert_eq!(refusal(ChatTurnAudienceOptions { windowless: true, answers_person: true, ..Default::default() }), None);
    for (label, opts) in [
        ("a keep-going round", ChatTurnAudienceOptions { goal_round: true, ..Default::default() }),
        (
            "a keep-going round off screen",
            ChatTurnAudienceOptions { goal_round: true, windowless: true, ..Default::default() },
        ),
        ("an unattended follow-up", ChatTurnAudienceOptions { unattended: true, ..Default::default() }),
        ("a turn answering a notice", ChatTurnAudienceOptions { windowless: true, ..Default::default() }),
        (
            "a paired device's turn",
            ChatTurnAudienceOptions { visual_audience: Some("remote".to_owned()), ..Default::default() },
        ),
        (
            "a lead chat's turn in a chat it started",
            ChatTurnAudienceOptions { lead_chat_turn: true, ..Default::default() },
        ),
    ] {
        let r = refusal(opts).unwrap_or_default();
        assert!(r.starts_with("propose_goal is not available in this turn"), "{label}: {r}");
    }
}

/// ts: a queued turn answers the person only when its screened prompt is the person's own message
#[test]
fn a_queued_turn_answers_the_person_only_when_its_screened_prompt_is_the_persons_own_message() {
    let messages = vec![
        ScreenedMessage { id: "person".to_owned(), role: "user".to_owned(), has_notice: false },
        ScreenedMessage { id: "notice".to_owned(), role: "user".to_owned(), has_notice: true },
        ScreenedMessage { id: "reply".to_owned(), role: "assistant".to_owned(), has_notice: false },
    ];
    assert!(screened_prompt_answers_person(&messages, Some("person")));
    assert!(!screened_prompt_answers_person(&messages, Some("notice")));
    assert!(!screened_prompt_answers_person(&messages, Some("reply")));
    assert!(!screened_prompt_answers_person(&messages, Some("gone")));
    assert!(!screened_prompt_answers_person(&messages, None));
}

/// ts: child_chats is offered to a workspace chat nobody started, never to a started chat, an unreadable one or an outside app's turn
#[test]
fn child_chats_is_offered_to_a_workspace_chat_nobody_started_never_to_a_started_chat_an_unreadable_one_or_an_outside_apps_turn()
 {
    let offer = ChildChatsOfferInput {
        follow_through_available: true,
        temporary: false,
        workspace: true,
        lineage_started_by: Some(false),
        enabled: true,
        host_supports: true,
        excluded_tool_names: BTreeSet::new(),
    };
    assert!(offers_child_chats(&offer));
    assert!(!offers_child_chats(&ChildChatsOfferInput { lineage_started_by: Some(true), ..offer.clone() }));
    assert!(!offers_child_chats(&ChildChatsOfferInput { lineage_started_by: None, ..offer.clone() }));
    assert!(!offers_child_chats(&ChildChatsOfferInput {
        excluded_tool_names: BTreeSet::from(["child_chats".to_owned()]),
        ..offer.clone()
    }));
    assert!(offers_child_chats(&ChildChatsOfferInput {
        excluded_tool_names: BTreeSet::from(["ask_user_question".to_owned()]),
        ..offer.clone()
    }));
    assert!(!offers_child_chats(&ChildChatsOfferInput { enabled: false, ..offer.clone() }));
    assert!(!offers_child_chats(&ChildChatsOfferInput { workspace: false, ..offer.clone() }));
    assert!(!offers_child_chats(&ChildChatsOfferInput { temporary: true, ..offer }));
}

/// ts: a scheduled task's run (on its schedule, from a trigger, or Run now) can't set a check-back, suggest a goal or start chats
#[test]
fn a_scheduled_tasks_run_cant_set_a_check_back_suggest_a_goal_or_start_chats() {
    let opts = ChatTurnAudienceOptions { scheduled_run: true, ..Default::default() };
    let turn = chat_turn_audience_for(&opts, &Default::default());
    let refuse = first_turn_tool_refusal(Arc::new(RwLock::new(vec![
        chat_turn_tool_refusal(workspace(), turn.clone()),
        chat_turn_args_tool_refusal(turn),
    ])));
    assert!(
        refuse("check_back", &json!({ "action": "set", "in_minutes": 10, "note": "look again" }))
            .unwrap_or_default()
            .starts_with("check_back cannot set a check-back in this turn")
    );
    assert!(
        refuse("propose_goal", &json!({ "objective": "Ship the release" }))
            .unwrap_or_default()
            .starts_with("propose_goal is not available in this turn")
    );
    assert!(
        refuse("child_chats", &json!({ "action": "start", "chats": [{ "title": "Docs", "task": "Update the docs" }] }))
            .unwrap_or_default()
            .starts_with("child_chats cannot start chats in this turn")
    );
    assert_eq!(refuse("check_back", &json!({ "action": "list" })), None);
    assert_eq!(refuse("child_chats", &json!({ "action": "list" })), None);
}

/// ts: when AIDEN_SUBAGENT_BACKGROUND_ENABLED=0 rollback is active, omitted execution in a goal round stays foreground while explicit background/retry/resume/detach stay refused
#[test]
fn when_aiden_subagent_background_enabled_0_rollback_is_active_omitted_execution_in_a_goal_round_stays_foreground() {
    let round = chat_turn_audience_for(
        &ChatTurnAudienceOptions { goal_round: true, ..Default::default() },
        &Default::default(),
    );
    let refuse = first_turn_tool_refusal(Arc::new(RwLock::new(vec![
        chat_turn_tool_refusal(workspace(), round.clone()),
        chat_turn_args_tool_refusal_with_rules(round, default_turn_args_refusal_rules(false)),
    ])));
    assert_eq!(
        refuse("subagent", &json!({ "tasks": [{ "role": "scout", "label": "Read", "task": "Check repo" }] })),
        None
    );
    assert!(
        refuse(
            "subagent",
            &json!({ "execution": "background", "tasks": [{ "role": "scout", "label": "Bg", "task": "Check repo" }] })
        )
        .unwrap_or_default()
        .contains("cannot launch background helpers")
    );
    for action in ["retry", "resume", "detach"] {
        assert!(
            refuse("subagent", &json!({ "action": action, "runId": "run-1", "instruction": "go" })).is_some(),
            "{action}"
        );
    }
    let scheduled = chat_turn_audience_for(
        &ChatTurnAudienceOptions { scheduled_run: true, ..Default::default() },
        &Default::default(),
    );
    let refuse_sched = chat_turn_args_tool_refusal_with_rules(scheduled, default_turn_args_refusal_rules(false));
    for action in ["retry", "resume", "detach"] {
        assert!(
            refuse_sched("subagent", &json!({ "action": action, "runId": "run-1", "instruction": "go" }))
                .unwrap_or_default()
                .contains("cannot launch background helpers"),
            "{action}"
        );
    }
}
