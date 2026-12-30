//! port-of: main/services/scheduled-bot-routines.test.ts
//!
//! Replies that only look like `[SILENT]` (`main/services/scheduled-bot-routines.test.ts:1050`).

use super::*;

/// rust-only: v0.75.0 "marker-shaped silent lookalikes stay silent while genuine short reports surface"
#[test]
fn marker_shaped_silent_lookalikes_stay_silent_while_genuine_short_reports_surface() {
    let h = Harness::new(None, false, false);
    let task = filed_requests::routine(&h);
    let fire = |fire_time: i64, text: &str| {
        let reply = BotRoutineSubmissionOutcome::Completed { text: text.to_owned() };
        h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(reply));
        h.run(&task, None, Some(ScheduledRunTrigger::Automatic { fire_time, routine_timing: None })).result
    };
    let lookalikes = ["[silent]", "[[SILENT]]", "[NO_UPDATE]", "(no update)", "[[]]", "<!-- routine_no_update -->"];
    for (at, text) in (1..).zip(lookalikes) {
        assert_eq!(fire(at, text), "silent", "{text}");
    }
    assert_eq!(h.session.st.lock().unwrap().silenced.len(), lookalikes.len());
    assert!(h.notifications().is_empty());

    let visible = ["No reply.", "No updates today.", "Silent mode is on."];
    for (at, text) in (100..).zip(visible) {
        assert_eq!(fire(at, text), "success", "{text}");
    }
    assert_eq!(h.session.st.lock().unwrap().silenced.len(), lookalikes.len());
    assert_eq!(h.notifications().len(), visible.len());
}

/// ts: a [SILENT] reply is kept but produces no notification and is hidden from unread
#[test]
fn a_silent_reply_is_kept_but_produces_no_notification_and_is_hidden_from_unread() {
    let h = Harness::new(None, false, false);
    let r = h
        .routines
        .create(BotRoutineCreateInput {
            bot_id: "bot-scout".into(),
            name: "Inbox sweep".into(),
            schedule: BotRoutineSchedule::Weekdays { time: "07:30".into() },
            prompt: "Tell me about urgent mail.".into(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();
    let task = h.store.get(&r.id).unwrap();
    h.session
        .st
        .lock()
        .unwrap()
        .replies
        .push_back(ScriptReply::Immediate(BotRoutineSubmissionOutcome::Completed { text: "  [SILENT]\n".into() }));
    let run = h.run(&task, None, Some(ScheduledRunTrigger::Automatic { fire_time: 1, routine_timing: None }));
    assert_eq!(run.result, "silent");
    assert_eq!(h.session.st.lock().unwrap().silenced, vec![("bot-scout".into(), "sub-1".into())]);
    assert!(h.notifications().is_empty());
    assert_eq!(h.store.get(&r.id).unwrap().last_result.as_deref(), Some("silent"));

    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(BotRoutineSubmissionOutcome::Completed {
        text: "[SILENT] but one thing: rent is due".into(),
    }));
    let spoken = h.run(&task, None, Some(ScheduledRunTrigger::Automatic { fire_time: 2, routine_timing: None }));
    assert_eq!(spoken.result, "success");
    assert_eq!(h.session.st.lock().unwrap().silenced.len(), 1);
    assert_eq!(h.notifications().len(), 1);
}
