//! rust-only: fires whose request Electron v0.75.0 sent in the routine's own conversation file.

use aiden_bots::routine_recovery::RoutineClaimCheck;
use aiden_bots::scheduled_routines::BotRoutineFiledRequest;

use super::*;

pub(super) fn routine(h: &Harness) -> ScheduledTask {
    let created = h.routines.create(BotRoutineCreateInput {
        bot_id: "bot-chef".into(),
        name: "Daily reminder".into(),
        schedule: BotRoutineSchedule::Daily { time: "09:00".into() },
        prompt: "Check the inbox.".into(),
        timezone: None,
        source_proposal_id: None,
        wake_up: None,
        enabled: None,
    });
    h.store.get(&created.unwrap().id).unwrap()
}

/// A fire that was claimed before the restart, and what the routine's file says about it.
fn claimed(h: &Harness, filed: BotRoutineFiled) -> (String, String) {
    let id = routine(h).id;
    let due = h.now.load(Ordering::SeqCst) - 1_000;
    h.store.update_runtime(&id, Some(Some(due)), None, None, None).unwrap();
    h.store.claim_routine_fire(&id, due, Some(due + 60_000)).unwrap();
    let request_id = format!("routine:{id}:{due}");
    h.session.st.lock().unwrap().filed.insert(request_id.clone(), Ok(filed));
    (id, request_id)
}

fn filed(outcome: BotRoutineSubmissionOutcome) -> BotRoutineFiled {
    BotRoutineFiled::Request(BotRoutineFiledRequest { outcome, no_update: false, claims: None })
}

fn completed(text: &str) -> BotRoutineSubmissionOutcome {
    BotRoutineSubmissionOutcome::Completed { text: text.to_owned() }
}

/// The run after the restart, and the messages it brought. Nothing was sent, and nothing is left to
/// recover on the next start.
fn recovered(h: &Harness, (id, request_id): &(String, String)) -> (ScheduledRun, Vec<String>) {
    h.scheduler.start();
    h.scheduler.retry_pending();
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 0);
    assert!(h.store.get(id).unwrap().pending_routine_fires.is_empty());
    let told = h.notifications().into_iter().map(|(_, body)| body).collect();
    (h.store.run_by_id(id, request_id).unwrap(), told)
}

#[test]
fn an_answer_in_the_routines_file_is_delivered_once_and_nothing_is_sent() {
    let h = Harness::new(None, false, false);
    let fire = claimed(&h, filed(completed("One urgent message.")));
    let (run, told) = recovered(&h, &fire);
    assert_eq!((run.result.as_str(), run.output.as_str()), ("success", "One urgent message."));
    assert_eq!(told, ["One urgent message."]);
}

#[test]
fn a_silent_answer_in_the_routines_file_stays_silent() {
    for (text, no_update) in [("[NO_UPDATE]", false), ("I looked, there is nothing.", true)] {
        let h = Harness::new(None, false, false);
        let fire = claimed(
            &h,
            BotRoutineFiled::Request(BotRoutineFiledRequest { outcome: completed(text), no_update, claims: None }),
        );
        let (run, told) = recovered(&h, &fire);
        assert_eq!(run.result, "silent", "{text}");
        assert!(told.is_empty());
        // Its submission is not one of the Bot's own conversation.
        assert!(h.session.st.lock().unwrap().silenced.is_empty());
    }
}

#[test]
fn a_run_that_was_cut_off_in_the_routines_file_is_reported_once_and_never_sent_again() {
    let h = Harness::new(None, false, false);
    let fire = claimed(&h, filed(BotRoutineSubmissionOutcome::Interrupted { settled: false }));
    let (run, told) = recovered(&h, &fire);
    assert_eq!(run.result, "error");
    assert_eq!(run.failure.unwrap().code, "retry_effect_unknown");
    assert!(told.len() == 1 && told[0].contains("was not run again"), "{told:?}");
}

#[test]
fn a_routine_file_that_cannot_be_read_stops_the_resend_and_is_reported() {
    let h = Harness::new(None, false, false);
    let fire = claimed(&h, BotRoutineFiled::Unreadable);
    let (run, told) = recovered(&h, &fire);
    assert_eq!(run.result, "error");
    assert!(told.len() == 1 && told[0].contains("could not read"), "{told:?}");
}

/// Nobody was sent a fire that comes up for the first time, so a damaged file says nothing about it.
#[test]
fn a_first_fire_is_sent_whatever_the_files_say() {
    let h = Harness::new(None, false, false);
    let id = routine(&h).id;
    let due = h.now.load(Ordering::SeqCst) - 1_000;
    h.store.update_runtime(&id, Some(Some(due)), None, None, None).unwrap();
    let request_id = format!("routine:{id}:{due}");
    h.session.st.lock().unwrap().filed.insert(request_id.clone(), Ok(BotRoutineFiled::Unreadable));
    let run = h.scheduler.trigger_job(&id).unwrap();
    assert_eq!((run.result.as_str(), run.id.as_str(), run.error), ("success", request_id.as_str(), None));
    let sent: Vec<_> = h.session.st.lock().unwrap().sends.iter().map(|(_, sent)| sent.request_id.clone()).collect();
    assert_eq!(sent, [request_id]);
    assert!(h.store.get(&id).unwrap().pending_routine_fires.is_empty());
}

#[test]
fn a_failure_or_a_stop_in_the_routines_file_ends_the_fire() {
    let h = Harness::new(None, false, false);
    let failed = BotRoutineSubmissionOutcome::Failed {
        error: "model_error".into(),
        reason: Some("model_error".into()),
        detail: Some("529 overloaded".into()),
    };
    let fire = claimed(&h, filed(failed));
    assert_eq!(recovered(&h, &fire).0.result, "error");

    let h = Harness::new(None, false, false);
    let fire = claimed(&h, filed(BotRoutineSubmissionOutcome::Interrupted { settled: true }));
    let (run, told) = recovered(&h, &fire);
    assert_eq!((run.result.as_str(), run.reason.as_deref()), ("skipped", Some("bot_paused")));
    assert!(told.is_empty());
}

#[test]
fn a_person_paused_bot_holds_a_fire_its_routines_file_has_until_resume() {
    let h = Harness::new(None, false, false);
    let fire = claimed(&h, filed(completed("One urgent message.")));
    let paused = BotSessionState::Paused { since: 1, by: "mac".into(), interrupted: None };
    h.session.st.lock().unwrap().states.insert("bot-chef".into(), paused);
    h.scheduler.start();
    assert_eq!(h.store.get(&fire.0).unwrap().pending_routine_fires.len(), 1);
    assert!(h.notifications().is_empty());

    h.session.st.lock().unwrap().states.insert("bot-chef".into(), BotSessionState::Idle);
    assert_eq!(recovered(&h, &fire).1, ["One urgent message."]);
}

/// The Bot's own conversation is asked first: only what it does not have is looked for in the files.
#[test]
fn a_request_in_the_main_conversation_does_not_need_the_files() {
    let h = Harness::new(None, false, false);
    let fire = claimed(&h, BotRoutineFiled::Unreadable);
    h.session.admit("bot-chef", "Check the inbox.", &fire.1);
    h.session.st.lock().unwrap().replies.push_back(ScriptReply::Immediate(completed("One urgent message.")));
    h.scheduler.start();
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
    assert_eq!(h.store.run_by_id(&fire.0, &fire.1).unwrap().output, "One urgent message.");
}

/// Another Aiden has the Bots, or this one is quitting: the next start looks again.
#[test]
fn files_that_cannot_be_asked_now_leave_the_fire_for_later() {
    let h = Harness::new(None, false, false);
    let fire = claimed(&h, filed(completed("One urgent message.")));
    let known = h.session.st.lock().unwrap().filed.insert(fire.1.clone(), Err("Aiden is quitting.".into())).unwrap();
    h.scheduler.start();
    assert_eq!(h.store.get(&fire.0).unwrap().pending_routine_fires.len(), 1);
    assert!(h.notifications().is_empty() && h.session.st.lock().unwrap().sends.is_empty());

    h.session.st.lock().unwrap().filed.insert(fire.1.clone(), known);
    assert_eq!(recovered(&h, &fire).1, ["One urgent message."]);
}

#[test]
fn an_answer_in_the_routines_file_that_claims_a_failed_step_worked_says_so() {
    for text in ["The tests passed.", "[NO_UPDATE]"] {
        let h = Harness::new(None, false, false);
        let claims = RoutineClaimCheck { step_ids: vec!["9".into()], tool_names: vec!["run_command".into()] };
        let request =
            BotRoutineFiledRequest { outcome: completed(text), no_update: false, claims: Some(claims.clone()) };
        let fire = claimed(&h, BotRoutineFiled::Request(request));
        let (run, told) = recovered(&h, &fire);
        assert_eq!(run.result, "success", "{text}");
        assert_eq!(told, [format!("{text}\n\nOne step didn't work: run_command. Check the chat.")]);
        assert_eq!(run.failure.unwrap().code, "unverified_success");
        assert_eq!(run.claim_check, Some(claims));
    }
}

/// A version that sent routines in the Bot's own conversation was closed in the middle of a catch-up.
#[test]
fn a_catch_up_that_was_cut_off_in_the_main_conversation_is_answered_and_not_sent_again() {
    let h = Harness::new(None, false, false);
    let task = routine(&h);
    let at = h.now.load(Ordering::SeqCst) - 60_000;
    let trigger =
        ScheduledRunTrigger::CatchUp { missed_run_id: "missed-1".into(), missed_at: at, routine_timing: None };
    let request_id = bot_routine_request_id(&task.id, &trigger);
    h.session.admit("bot-chef", "Anything new?", &request_id);
    let run = h.run(&task, None, Some(trigger.clone()));
    assert_eq!((run.result.as_str(), run.output.as_str()), ("success", "Done."));
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
    assert_eq!(h.notifications().len(), 1);
    // It is written down now, so asking once more does nothing.
    let again = h.run(&task, None, Some(trigger));
    assert_eq!(again.reason.as_deref(), Some("duplicate"));
    assert_eq!(h.session.st.lock().unwrap().sends.len(), 1);
    assert_eq!(h.notifications().len(), 1);
}
