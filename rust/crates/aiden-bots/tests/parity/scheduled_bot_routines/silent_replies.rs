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
