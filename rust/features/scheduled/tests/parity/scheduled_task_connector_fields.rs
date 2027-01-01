//! port-of: renderer/components/scheduled-task-connector-fields.test.tsx
//!
//! `ConnectorTriggerFields` renders inside the editor's "When should it run?" set; Select options
//! are the rows of a list box, `option`.

use aiden_feature_scheduled::editor::{ConnectorSourceChoice, ConnectorSourceList, EditorAction};
use aiden_feature_scheduled::host::ScheduledViewHost as _;
use aiden_feature_scheduled::task_view::{connector_trigger_ready, new_connector_trigger};
use aiden_rune_test::Harness;
use aiden_schedule::trigger::{ConnectorWatchCondition, ScheduledTaskConnectorSourceLabels, ScheduledTaskTrigger};
use aiden_schedule::types::{ScheduledTaskInput, ScheduledTaskMode};
use pretty_assertions::assert_eq;

use crate::support::{MockView, click_named, has_text, mount_editor};

fn sources() -> ConnectorSourceList {
    ConnectorSourceList {
        choices: vec![
            ConnectorSourceChoice {
                id: "4c9f5a3e-1d2b-4f6a-9b8c-7d6e5f4a3b2c".to_owned(),
                template_id: "mail_messages".to_owned(),
                provider_label: "iMCP Mail".to_owned(),
                account_label: "me@example.test".to_owned(),
                resource_label: "Inbox".to_owned(),
                available: true,
            },
            ConnectorSourceChoice {
                id: "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d".to_owned(),
                template_id: "calendar_upcoming".to_owned(),
                provider_label: "Composio Calendar".to_owned(),
                account_label: "Work".to_owned(),
                resource_label: "Team".to_owned(),
                available: true,
            },
        ],
        unavailable_reasons: vec!["Composio isn't connected yet.".to_owned()],
    }
}

/// The editor on an Ask Aiden task that watches a connected app; `saved` is the task's stored trigger.
fn mount(trigger: ScheduledTaskTrigger, saved: Option<ScheduledTaskTrigger>) -> Harness<MockView> {
    let initial = ScheduledTaskInput {
        name: "Mail watch".to_owned(),
        mode: Some(ScheduledTaskMode::Llm),
        prompt: Some("Tell me.".to_owned()),
        timezone: Some("UTC".to_owned()),
        trigger: Some(Some(trigger)),
        ..ScheduledTaskInput::default()
    };
    let mut h = mount_editor(initial, |host| host.sources = Some(Ok(sources())));
    h.update(|s, _| {
        if let Some(ed) = s.state.editor.as_mut() {
            ed.initial.trigger = saved.map(Some);
        }
    });
    h.settle();
    h
}

fn latest(h: &Harness<MockView>) -> ScheduledTaskTrigger {
    h.state().state.editor.as_ref().and_then(|ed| ed.effective().trigger.flatten()).expect("a trigger")
}

fn saved_trigger(h: &Harness<MockView>) -> Option<ScheduledTaskTrigger> {
    h.state().state.editor.as_ref().and_then(|ed| ed.initial.trigger.clone().flatten())
}

/// ts: nothing is listed until Find sources; a picked mailbox becomes the task's choice and it can be saved
#[test]
fn nothing_is_listed_until_find_sources_a_picked_mailbox_becomes_the_tasks_choice_and_it_can_be_saved() {
    let mut h = mount(new_connector_trigger("email"), None);
    assert_eq!(h.state().sources_calls, 0, "opening the editor lists nothing");
    assert!(has_text(&h, "Not chosen yet."));
    assert!(!connector_trigger_ready(&latest(&h), None), "a new task can't be saved without a source");

    click_named(&mut h, "button", "Find sources");
    click_named(&mut h, "combobox", "Connected source");
    assert!(
        !h.all_by_role("option").iter().any(|n| n.name().is_some_and(|name| name.contains("Composio Calendar"))),
        "only mailboxes are offered for mail"
    );
    click_named(&mut h, "option", "iMCP Mail · me@example.test · Inbox");
    assert_eq!(h.state().sources_calls, 1);
    assert!(has_text(&h, "Composio isn't connected yet."));
    let ScheduledTaskTrigger::Connector { source_choice_id, source, .. } = latest(&h) else {
        panic!("a connector trigger");
    };
    assert_eq!(source_choice_id.as_deref(), Some("4c9f5a3e-1d2b-4f6a-9b8c-7d6e5f4a3b2c"));
    assert_eq!(source.resource_label, "Inbox");
    assert!(connector_trigger_ready(&latest(&h), None));
}

/// `ConnectorFields` keeps what Find sources answers (renderer/components/scheduled-task-editor.tsx:905):
/// an answer for an editor that was closed meanwhile does not land in the next one.
#[test]
fn an_answer_for_a_closed_editor_does_not_land_in_the_next_one() {
    let mut h = mount(new_connector_trigger("email"), None);
    let list = sources();
    h.update(|s, _| s.sources = None);
    click_named(&mut h, "button", "Find sources");
    let other = mount(new_connector_trigger("email"), None).state().state.editor.clone();
    h.update(|s, _| s.state.editor = other);
    click_named(&mut h, "button", "Find sources");
    let runs = h.state().source_runs.clone();
    h.update(|s, _| {
        s.scheduled_editor_action(EditorAction::SourcesFound {
            run: runs[0],
            result: Err("Mail is closed.".to_owned()),
        });
    });
    h.settle();
    assert!(!has_text(&h, "Mail is closed."));
    assert!(h.by_role("button", "Stop finding").is_some(), "its own run goes on");
    h.update(|s, _| s.scheduled_editor_action(EditorAction::SourcesFound { run: runs[1], result: Ok(list) }));
    h.settle();
    assert!(h.by_role("button", "Find sources").is_some());
    assert!(h.by_role("combobox", "Connected source").is_some());
}

/// rust-only: a connector that does not answer can be left. Main waits for it with "Finding…".
#[test]
fn find_sources_can_be_stopped_and_started_again() {
    let mut h = mount(new_connector_trigger("email"), None);
    let list = sources();
    h.update(|s, _| s.sources = None);
    click_named(&mut h, "button", "Find sources");
    click_named(&mut h, "button", "Stop finding");
    assert_eq!(h.state().source_stops, 1);
    let run = h.state().source_runs[0];
    h.update(|s, _| s.scheduled_editor_action(EditorAction::SourcesFound { run, result: Ok(list.clone()) }));
    h.settle();
    assert!(h.by_role("combobox", "Connected source").is_none(), "a late answer is dropped");
    click_named(&mut h, "button", "Find sources");
    let run = h.state().source_runs[1];
    h.update(|s, _| s.scheduled_editor_action(EditorAction::SourcesFound { run, result: Ok(list) }));
    h.settle();
    assert!(h.by_role("combobox", "Connected source").is_some());
}

/// ts: an edit keeps the saved source until the watch switches between mail and calendar
#[test]
fn an_edit_keeps_the_saved_source_until_the_watch_switches_between_mail_and_calendar() {
    let mut saved = new_connector_trigger("email");
    if let ScheduledTaskTrigger::Connector { source, .. } = &mut saved {
        *source = ScheduledTaskConnectorSourceLabels {
            provider_label: "iMCP Mail".to_owned(),
            account_label: "me@example.test".to_owned(),
            resource_label: "Inbox".to_owned(),
        };
    }
    let mut h = mount(saved.clone(), Some(saved.clone()));
    assert!(h.elements().iter().any(|e| e.text.as_deref() == Some("iMCP Mail · me@example.test · Inbox")
        || e.label.as_deref().is_some_and(|l| l.contains("iMCP Mail · me@example.test · Inbox"))));
    assert!(h.by_role("button", "Find a different source").is_some());
    assert!(connector_trigger_ready(&latest(&h), saved_trigger(&h).as_ref()));

    h.focus("sched-editor-sender");
    h.type_text("billing@");
    h.settle();
    let ScheduledTaskTrigger::Connector { condition, .. } = latest(&h) else {
        panic!("a connector trigger");
    };
    assert_eq!(
        condition,
        ConnectorWatchCondition::Email { unread_only: false, sender: Some("billing@".to_owned()), subject: None }
    );
    assert!(connector_trigger_ready(&latest(&h), saved_trigger(&h).as_ref()), "changing a filter keeps the source");

    click_named(&mut h, "combobox", "What the task watches");
    click_named(&mut h, "option", "Upcoming calendar events");
    let ScheduledTaskTrigger::Connector { condition, .. } = latest(&h) else {
        panic!("a connector trigger");
    };
    assert!(matches!(condition, ConnectorWatchCondition::Calendar { .. }));
    assert!(!connector_trigger_ready(&latest(&h), saved_trigger(&h).as_ref()), "a calendar needs its own source");
    assert!(has_text(&h, "Not chosen yet."));
}

/// ts: a calendar watch needs a look-ahead window between 15 minutes and a day
#[test]
fn a_calendar_watch_needs_a_look_ahead_window_between_15_minutes_and_a_day() {
    let mut calendar = new_connector_trigger("calendar");
    if let ScheduledTaskTrigger::Connector { source_choice_id, .. } = &mut calendar {
        *source_choice_id = Some("0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d".to_owned());
    }
    assert!(connector_trigger_ready(&calendar, None));
    let with_look_ahead = |minutes: u32| {
        let mut t = calendar.clone();
        if let ScheduledTaskTrigger::Connector {
            condition: ConnectorWatchCondition::Calendar { look_ahead_minutes, .. },
            ..
        } = &mut t
        {
            *look_ahead_minutes = minutes;
        }
        t
    };
    assert!(!connector_trigger_ready(&with_look_ahead(5), None));
    assert!(!connector_trigger_ready(&with_look_ahead(2_000), None));
}
