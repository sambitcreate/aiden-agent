//! port-of: main/services/scheduled-bot-routines.test.ts
//!
//! A routine runs in its own conversation and reports to the person's (#1204,
//! main/services/scheduled-bot-routines.ts of v0.75.0). Titles the TypeScript in this tree does not have yet
//! carry `rust-only`.

use pretty_assertions::assert_eq;

use super::filed_requests::routine;
use super::*;

fn reply(h: &Harness, text: &str) {
    let outcome = BotRoutineSubmissionOutcome::Completed { text: text.to_owned() };
    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(outcome));
}

fn manual(key: &str) -> Option<ScheduledRunTrigger> {
    Some(ScheduledRunTrigger::Manual { key: key.to_owned() })
}

fn reports(h: &Harness) -> Vec<(String, BotRoutineReport)> {
    h.session.st.lock().unwrap().reports.clone()
}

/// rust-only: v0.75.0 "non-silent routine appends a bounded routine_report notice and delivers, while [SILENT] appends nothing"
#[test]
fn a_run_with_something_to_say_reports_to_the_chat_before_it_is_delivered() {
    let h = Harness::new(None, false, false);
    let task = routine(&h);
    reply(&h, "[SILENT]");
    assert_eq!(h.run(&task, None, manual("silent-1")).result, "silent");
    assert!(reports(&h).is_empty() && h.notifications().is_empty());

    reply(&h, &"A".repeat(2_000));
    let run = h.run(&task, None, manual("verbose-1"));
    assert_eq!(run.result, "success");
    let report = BotRoutineReport {
        routine_id: task.id.clone(),
        routine_name: "Daily reminder".to_owned(),
        run_id: format!("routine:{}:manual-verbose-1", task.id),
        text: format!("{}…", "A".repeat(1_199)),
        truncated: true,
        unverified_tools: Vec::new(),
        at: run.finished_at,
    };
    assert_eq!(reports(&h), [("bot-chef".to_owned(), report)]);
    assert_eq!(h.session.st.lock().unwrap().steps, ["report", "delivery"]);

    reply(&h, "  Short.  ");
    h.run(&task, None, manual("short-1"));
    let (_, short) = reports(&h).pop().unwrap();
    assert_eq!((short.text.as_str(), short.truncated), ("Short.", false));
    let sends = h.session.st.lock().unwrap().sends.clone();
    assert!(sends.iter().all(|(_, sent)| sent.routine_id.as_deref() == Some(task.id.as_str())));
}

/// A chat that can't take the report does not cost the person the result.
#[test]
fn a_report_that_cannot_be_written_never_stops_the_delivery() {
    let h = Harness::new(None, false, false);
    let task = routine(&h);
    h.session.st.lock().unwrap().fail_next_report = true;
    reply(&h, "Two new messages.");
    assert_eq!(h.run(&task, None, manual("one")).result, "success");
    assert!(reports(&h).is_empty());
    assert_eq!(h.notifications(), [(task.id, "Two new messages.".to_owned())]);
}

/// A run that failed is not a report: the person hears of it as before.
#[test]
fn a_failed_run_reports_nothing_to_the_chat() {
    let h = Harness::new(None, false, false);
    let task = routine(&h);
    let failed = BotRoutineSubmissionOutcome::Failed { error: "No network.".to_owned(), reason: None, detail: None };
    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(failed));
    assert_eq!(h.run(&task, None, manual("one")).result, "error");
    assert!(reports(&h).is_empty());
    assert_eq!(h.notifications().len(), 1);
}

/// The app closed after the answer: the fire found again reports its answer, unless an earlier version ran
/// it in the chat, where the answer already is.
#[test]
fn a_fire_found_after_a_restart_reports_only_what_the_chat_does_not_have() {
    for in_chat in [false, true] {
        let h = Harness::new(None, false, false);
        let task = routine(&h);
        let request_id = format!("routine:{}:42", task.id);
        if in_chat {
            h.session.admit("bot-chef", "Check the inbox.", &request_id);
        } else {
            let own = (task.id.clone(), request_id.clone());
            h.session.st.lock().unwrap().own.insert(own, "sub-1".to_owned());
        }
        reply(&h, "Found again.");
        let fire = ScheduledRunTrigger::Automatic { fire_time: 42, routine_timing: None };
        let run = h.run(&task, Some(&request_id), Some(fire.clone()));
        assert_eq!((run.result.as_str(), run.output.as_str()), ("success", "Found again."));
        assert_eq!(h.session.st.lock().unwrap().sends.len(), usize::from(in_chat), "nothing is sent again");
        assert_eq!(reports(&h).len(), usize::from(!in_chat), "in the chat: {in_chat}");

        // It is recorded now. A crash before the report leaves it to the next start.
        h.session.st.lock().unwrap().reports.clear();
        h.run(&task, Some(&request_id), Some(fire));
        assert_eq!(reports(&h).len(), usize::from(!in_chat), "in the chat: {in_chat}");
    }
}
