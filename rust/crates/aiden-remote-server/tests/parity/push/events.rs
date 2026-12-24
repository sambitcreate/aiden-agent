//! port-of: main/services/push/push-events.test.ts

use aiden_bots::routine_notifications::BOT_ROUTINE_FAILED_PREVIEW;
use aiden_json::json;
use aiden_remote_crypto::PushPreview;
use aiden_remote_host::host_runs::{HostRunOrigin, HostRunPendingPrompt, HostRunState, HostRunSummary};
use aiden_remote_server::push::contract::PushAlertKind;
use aiden_remote_server::push::events::{
    AlertBot, PushEvent, event_for_bot_handoff, event_for_bot_issue, event_for_bot_routine, events_for_run_change,
    live_activity_update,
};

pub(super) fn summary() -> HostRunSummary {
    HostRunSummary {
        run_id: "run-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        origin: HostRunOrigin::Renderer,
        state: HostRunState::Working,
        started_at: "2026-12-01T12:00:00.000Z".to_owned(),
        updated_at: "2026-12-01T12:00:10.000Z".to_owned(),
        last_sequence: 1.0,
        pending_approval_ids: Vec::new(),
        pending_question_ids: Vec::new(),
    }
}

fn waiting(ids: &[&str]) -> HostRunSummary {
    HostRunSummary {
        state: HostRunState::NeedsApproval,
        pending_approval_ids: ids.iter().map(|id| (*id).to_owned()).collect(),
        ..summary()
    }
}

fn info<'a>(preview: &'a PushPreview, key: &str) -> Option<&'a str> {
    preview.user_info.as_ref().and_then(|info| info.get(key))
}

fn prompt(id: &str) -> Option<HostRunPendingPrompt> {
    let payload = match id {
        "ap-1" => json!({ "summary": "Allow Gmail: Send email?", "canAllow": true }),
        "ap-2" => json!({ "summary": "Blocked command", "canAllow": false }),
        "ap-3" => json!({ "summary": "Missing canAllow with omitted details", "detailsOmitted": true }),
        "ap-4" => json!({ "summary": "Host-only file diff", "canAllow": true, "details": { "kind": "file-diff" } }),
        _ => return None,
    };
    Some(HostRunPendingPrompt { r#type: "approval_required".to_owned(), payload: payload.as_object()?.clone() })
}

fn events(now: &HostRunSummary, before: Option<&HostRunSummary>) -> Vec<PushEvent> {
    events_for_run_change(now, before, "mac-1", "Inbox triage", &prompt)
}

/// ts: sends one push per prompt and per terminal state, with runID only on non-remote origins
#[test]
fn sends_one_push_per_prompt_and_per_terminal_state_with_run_id_only_on_non_remote_origins() {
    let first = waiting(&["ap-1"]);
    let sent = events(&first, None);
    let [event] = sent.as_slice() else { panic!("{sent:?}") };
    assert_eq!(event.kind, PushAlertKind::Approval);
    assert_eq!(event.preview.title, "Inbox triage");
    assert_eq!(event.preview.body, "Allow Gmail: Send email?");
    assert_eq!(event.preview.deep_link, "aiden-otg://chat?instance=mac-1&chat=chat-1");
    assert_eq!(info(&event.preview, "runID"), Some("run-1"));
    assert_eq!((&*event.redacted_preview.title, &*event.redacted_preview.body), ("Aiden", "Needs your approval"));
    assert_eq!(event.category, Some("aiden.run.approval"));
    assert_eq!(event.required_grants, ["chat:read", "runs:observe"]);
    assert_eq!(events(&first, Some(&first)), []);

    // A run a phone started is its own: no run id, and no observation grant.
    let second = HostRunSummary { origin: HostRunOrigin::Remote, ..waiting(&["ap-1", "ap-2"]) };
    let sent = events(&second, Some(&first));
    let [event] = sent.as_slice() else { panic!("{sent:?}") };
    assert_eq!(event.category, Some("aiden.run.approval.deny"));
    assert_eq!(info(&event.preview, "runID"), None);
    assert_eq!(event.required_grants, ["chat:read"]);

    // Without a clear yes, or with details a phone can't show, the phone may only deny.
    let sent = events(&waiting(&["ap-1", "ap-2", "ap-3", "ap-4"]), Some(&second));
    assert_eq!(sent.len(), 2);
    for event in &sent {
        assert_eq!(event.category, Some("aiden.run.approval.deny"));
        assert_eq!(info(&event.preview, "canAllow"), Some("false"));
    }

    let done = HostRunSummary { state: HostRunState::Done, ..summary() };
    let sent = events(&done, Some(&second));
    let [event] = sent.as_slice() else { panic!("{sent:?}") };
    assert_eq!((event.kind, &*event.redacted_preview.title), (PushAlertKind::Completed, "Aiden"));
    assert_eq!(events(&done, Some(&done)), []);
    let cancelled = HostRunSummary { state: HostRunState::Cancelled, ..summary() };
    assert_eq!(events(&cancelled, Some(&first)), []);
}

/// rust-only: a question can be answered from the alert only when it is the only one
#[test]
fn a_question_can_be_answered_from_the_alert_only_when_it_is_the_only_one() {
    let asking = HostRunSummary {
        state: HostRunState::NeedsInput,
        pending_question_ids: vec!["q-1".to_owned(), "q-2".to_owned()],
        ..summary()
    };
    let question = json!({ "question": "Ship it?" });
    let prompt = |id: &str| {
        let questions = vec![question.clone(); if id == "q-1" { 1 } else { 2 }];
        let payload = json!({ "questions": questions }).as_object()?.clone();
        Some(HostRunPendingPrompt { r#type: "question_required".to_owned(), payload })
    };
    let sent = events_for_run_change(&asking, None, "mac-1", "Release", &prompt);
    let categories: Vec<_> = sent.iter().map(|event| (event.preview.body.as_str(), event.category.unwrap())).collect();
    assert_eq!(categories, [("Ship it?", "aiden.run.question.reply"), ("Ship it?", "aiden.run.question")]);
}

/// ts: bot handoff keeps fixed copy, issues enforce bot:issues, failed routines use fixed preview, and bot deep links preserve colons
#[test]
fn bot_alerts_keep_fixed_copy_enforce_grants_and_preserve_colons_in_links() {
    let bot = AlertBot { id: "bot:cos", name: "Chief of Staff", instance_id: "mac-1" };
    let link = "aiden-otg://bot/bot:cos/chat?instance=mac-1";
    let handoff = event_for_bot_handoff(bot, "w-1");
    assert_eq!(handoff.kind, PushAlertKind::BotHandoff);
    assert_eq!((&*handoff.preview.body, &*handoff.preview.deep_link), ("A Bot needs you", link));
    assert_eq!((&*handoff.redacted_preview.title, &*handoff.redacted_preview.body), ("Aiden", "A Bot needs you"));
    assert_eq!(handoff.required_grants, ["bot:read", "chat:read", "bot:handoffs"]);

    let body = "Please reconnect Gmail sk-secret1234567890abcdef1234567890";
    let asking = event_for_bot_issue(bot, "iss-1", body, false, None);
    assert_eq!(asking.dedupe_key, "issue:iss-1");
    assert_eq!(asking.required_grants, ["bot:read", "chat:read", "bot:issues"]);
    assert!(!asking.preview.body.contains("sk-secret"), "{}", asking.preview.body);
    assert_eq!(asking.redacted_preview.title, "Aiden");
    let reminder = event_for_bot_issue(bot, "iss-1", "Reminder: Please reconnect Gmail", true, None);
    assert_eq!(reminder.dedupe_key, "issue-reminder:iss-1");
    let access = event_for_bot_issue(bot, "iss-2", "Allow Drive?", false, Some("bot:access-requests"));
    assert_eq!(access.required_grants, ["bot:read", "chat:read", "bot:issues", "bot:access-requests"]);

    let routine = |body: &str, failed| event_for_bot_routine(bot, "req-1", "Morning Roundup", body, failed);
    let finished = routine("3 urgent emails from leadership.", false);
    assert_eq!(finished.kind, PushAlertKind::ScheduledRun);
    assert_eq!((&*finished.preview.body, &*finished.preview.deep_link), ("3 urgent emails from leadership.", link));
    assert_eq!(
        (&*finished.redacted_preview.title, &*finished.redacted_preview.body),
        ("Aiden", "Scheduled task finished")
    );
    let failed = routine("Internal provider stack trace with secret details", true);
    assert_eq!(failed.preview.body, BOT_ROUTINE_FAILED_PREVIEW);
}

/// ts: liveActivityPushFor pushes wait transitions and terminal ends, but never progress inside working
#[test]
fn live_activities_hear_about_waits_and_ends_but_never_progress_inside_working() {
    let working = summary();
    let later = HostRunSummary { last_sequence: 2.0, ..summary() };
    assert_eq!(live_activity_update(&later, Some(&working), 1_795_327_600_000), None);

    let waits = [
        (waiting(&["ap-1"]), "needs_approval"),
        (
            HostRunSummary {
                state: HostRunState::NeedsInput,
                pending_question_ids: vec!["q-1".to_owned()],
                ..summary()
            },
            "needs_input",
        ),
    ];
    for (waiting, status) in &waits {
        let update = live_activity_update(waiting, Some(&later), 1_795_327_600_000).unwrap();
        assert!(!update.end);
        assert_eq!(update.content_state.status, *status);
        // Nothing here names a chat, a run or a prompt.
        let state = update.content_state.to_value();
        let keys: Vec<&str> = state.as_object().unwrap().keys().map(AsRef::as_ref).collect();
        assert_eq!(keys, ["v", "status", "started_at", "updated_at"]);
    }
    let resumed = live_activity_update(&later, Some(&waits[0].0), 1_795_327_610_000).unwrap();
    assert_eq!((resumed.end, resumed.content_state.status), (false, "working"));

    let done = HostRunSummary { state: HostRunState::Done, ..summary() };
    let update = live_activity_update(&done, Some(&later), 1_795_327_700_000).unwrap();
    assert!(update.end);
    assert_eq!(update.alert_kind, Some(PushAlertKind::Completed));
    assert_eq!(update.dismissal_date, Some(1_795_327_700 + 300));
}
