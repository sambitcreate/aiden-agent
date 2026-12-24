//! rust-only: after **Fix with Aiden** the Bot's suggestion changes the routine the person named
//! (DECISIONS.md item 31a). In main it can only add a second one.

use super::*;
use aiden_bots::routine_proposals::read_stored_card;
use aiden_bots::scheduled_routines::{BotRoutine, BotRoutineUpdateInput};

/// The Bot's failing routine, and the request to fix it as the app saves it.
fn failing(f: &Fixture) -> BotRoutine {
    let routine = add_routine(f, BOT, "Morning brief");
    say(f, "aiden.person-input", json!({ "routineRepair": { "routineId": routine.id } }));
    routine
}

fn add_routine(f: &Fixture, bot: &str, name: &str) -> BotRoutine {
    f.routines
        .create(BotRoutineCreateInput {
            bot_id: bot.to_owned(),
            name: name.to_owned(),
            schedule: BotRoutineSchedule::Daily { time: "08:00".to_owned() },
            prompt: "Read the old feed.".to_owned(),
            timezone: Some("Asia/Tokyo".to_owned()),
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap()
}

/// A new input in the conversation, which starts a turn.
fn say(f: &Fixture, kind: &str, data: Value) {
    f.appended.lock().unwrap().push((kind.to_owned(), data));
}

fn now(f: &Fixture, bot: &str) -> Vec<(String, String, String, String)> {
    f.routines.list(bot).into_iter().map(|r| (r.id, r.prompt, r.label, r.timezone)).collect()
}

fn answer(f: &Fixture, id: &Value) -> Result<(String, Option<String>), String> {
    f.try_respond(id.as_str().unwrap(), "accept", None)
}

/// Whether Electron v0.74 shows this conversation entry (`proposalOf`,
/// main/services/bot-runtime/live-projection.ts:340-356), always as a routine to add.
fn electron_offers_to_add(stored: &Value) -> bool {
    let words = ["proposalId", "name", "prompt", "label"].iter().all(|key| stored[*key].is_string());
    words && (stored["trigger"].is_object() != (stored["schedule"].is_object() && stored["timezone"].is_string()))
}

/// The last card shown, and its status now.
fn last_card(f: &Fixture) -> (Value, String) {
    let entries = f.appended.lock().unwrap();
    let card = entries.iter().rfind(|(kind, _)| kind == BOT_ROUTINE_PROPOSAL_ENTRY_KIND).unwrap().1.clone();
    drop(entries);
    assert_eq!(electron_offers_to_add(&card), card.get("change").is_none(), "{card}");
    let card = read_stored_card(&card).unwrap();
    (card, f.statuses().pop().unwrap())
}

#[tokio::test]
async fn a_repair_card_shows_both_versions_and_changes_that_routine_once_accepted() {
    let f = Fixture::new(true);
    let routine = failing(&f);
    let before = now(&f, BOT);
    // The ids and names the Bot gives never pick the routine.
    let named = json!({ "action": "propose", "id": routine.id, "prompt": "Read the new feed." });
    assert_eq!(f.call(named).await.unwrap_err(), "Invalid routine request.");
    let proposed = f.call(json!({ "action": "propose", "prompt": "Read the new feed." })).await.unwrap();
    assert!(proposed["message"].as_str().unwrap().contains("changes the routine"), "{proposed}");

    let (card, _) = last_card(&f);
    let schedule = json!({ "kind": "daily", "time": "08:00" });
    assert_eq!(
        card["change"],
        json!({
            "routineId": routine.id, "name": "Morning brief", "prompt": "Read the old feed.", "schedule": schedule,
            "timezone": "Asia/Tokyo", "label": "Every day at 8:00 AM · Japan Standard Time",
        })
    );
    // What the Bot left out stays, its timezone too.
    assert_eq!(
        [&card["name"], &card["prompt"], &card["schedule"], &card["timezone"]],
        [&json!("Morning brief"), &json!("Read the new feed."), &schedule, &json!("Asia/Tokyo")]
    );
    assert_eq!(now(&f, BOT), before, "nothing changes before the answer");
    let again = f.call(json!({ "action": "propose", "prompt": "Another fix." })).await.unwrap();
    assert_eq!(again["code"], "too_many_pending", "one card for one routine: {again}");

    let accepted = answer(&f, &proposed["proposalId"]).unwrap();
    assert_eq!(accepted, ("accepted".to_owned(), Some(routine.id.clone())));
    let after = ("Read the new feed.".to_owned(), "Every day at 8:00 AM".to_owned(), "Asia/Tokyo".to_owned());
    assert_eq!(now(&f, BOT), [(routine.id, after.0, after.1, after.2)]);
    assert_eq!(last_card(&f).1, "accepted");
}

#[tokio::test]
async fn a_repair_card_never_overwrites_a_routine_that_changed_or_went_away() {
    let f = Fixture::new(false);
    let routine = failing(&f);
    let edit = |expected_updated_at, prompt: &str| BotRoutineUpdateInput {
        bot_id: BOT.to_owned(),
        id: routine.id.clone(),
        expected_updated_at,
        name: None,
        schedule: None,
        prompt: Some(prompt.to_owned()),
        timezone: None,
        enabled: None,
    };
    let fix = json!({ "action": "propose", "prompt": "Read the new feed." });
    let stale = f.call(fix.clone()).await.unwrap()["proposalId"].clone();
    let edited = f.routines.update(edit(routine.updated_at, "The person's own words.")).unwrap();
    let refused = answer(&f, &stale).unwrap_err();
    assert!(refused.contains("“Morning brief” changed after this suggestion was made"), "{refused}");
    assert_eq!(f.routines.list(BOT)[0].prompt, "The person's own words.");
    assert_eq!(f.statuses(), ["dismissed"], "it stops waiting");
    // It never counts as the person turning a suggestion down.
    assert_eq!(f.call(json!({ "action": "list" })).await.unwrap()["recentDecisions"], json!([]));

    // Revising the next card reads the routine again, so its old version is the current one.
    let card = f.call(fix.clone()).await.unwrap()["proposalId"].clone();
    f.routines.update(edit(edited.updated_at, "Edited once more.")).unwrap();
    let revise = json!({ "action": "revise", "proposalId": card, "schedule": { "kind": "daily", "time": "07:30" } });
    let revised = f.call(revise).await.unwrap()["proposalId"].clone();
    let shown = last_card(&f).0;
    assert_eq!(
        (&shown["change"]["prompt"], &shown["prompt"]),
        (&json!("Edited once more."), &json!("Read the new feed."))
    );
    assert_eq!(shown["timezone"], "UTC", "a new time is in the person's timezone");
    // Pausing it doesn't change what the card shows, and a fix doesn't turn it back on.
    f.routines.pause(BOT, &routine.id).unwrap();
    answer(&f, &revised).unwrap();
    let fixed = f.routines.list(BOT).remove(0);
    assert_eq!(
        (fixed.prompt.as_str(), fixed.label.as_str(), fixed.enabled),
        ("Read the new feed.", "Every day at 7:30 AM", false)
    );

    let gone = f.call(json!({ "action": "propose", "prompt": "Third fix." })).await.unwrap()["proposalId"].clone();
    let current = f.routines.list(BOT)[0].updated_at;
    f.routines
        .delete(aiden_bots::scheduled_routines::BotRoutineDeleteInput {
            bot_id: BOT.to_owned(),
            id: routine.id.clone(),
            expected_updated_at: Some(current),
        })
        .unwrap();
    assert!(answer(&f, &gone).unwrap_err().contains("no longer exists"));
    assert!(f.routines.list(BOT).is_empty(), "a routine the person removed never comes back");
}

#[tokio::test]
async fn only_the_apps_own_mark_ties_a_suggestion_to_a_routine() {
    let f = Fixture::new(true);
    let routine = failing(&f);
    // Another Bot's routine is never this Bot's to change, whatever the mark says.
    let foreign = add_routine(&f, "bot-b", "Foreign");
    let foreign_before = now(&f, "bot-b");
    say(&f, "aiden.person-input", json!({ "routineRepair": { "routineId": foreign.id } }));
    let proposed = f.call(daily_plan("propose")).await.unwrap();
    assert_eq!(last_card(&f).0.get("change"), None);
    answer(&f, &proposed["proposalId"]).unwrap();
    assert_eq!(now(&f, "bot-b"), foreign_before);

    // After the repair's own turn, only a suggestion with that routine's name is about it.
    say(&f, "aiden.person-input", json!({ "routineRepair": { "routineId": routine.id } }));
    say(&f, "pi.user", json!({}));
    f.call(daily_plan("propose")).await.unwrap();
    assert_eq!(last_card(&f).0.get("change"), None);
    let mut by_name = daily_plan("propose");
    by_name["name"] = json!("morning  Brief");
    f.call(by_name).await.unwrap();
    assert_eq!(last_card(&f).0["change"]["routineId"], json!(routine.id));

    // A change needs one, and a schedule stays a schedule.
    say(&f, "aiden.person-input", json!({ "routineRepair": { "routineId": routine.id } }));
    for fields in [json!({}), json!({ "trigger": { "kind": "webhook" } })] {
        let mut propose = fields;
        propose["action"] = json!("propose");
        assert_eq!(f.call(propose).await.unwrap()["code"], "invalid");
    }
}

#[tokio::test]
async fn an_accepted_change_that_was_cut_short_is_finished_not_repeated() {
    let mut f = Fixture::new(false);
    let routine = failing(&f);
    let card =
        f.call(json!({ "action": "propose", "prompt": "Read the new feed." })).await.unwrap()["proposalId"].clone();
    f.accept_cut_short(card.as_str().unwrap());
    assert_eq!(f.routines.list(BOT)[0].prompt, "Read the new feed.");
    f.restart();
    // Not now can't take back what already happened.
    let settled = f.respond(card.as_str().unwrap(), "dismiss");
    assert_eq!(settled, ("accepted".to_owned(), Some(routine.id)));
}

#[tokio::test]
async fn a_phone_cannot_answer_a_card_it_was_never_shown() {
    let f = Fixture::new(false);
    failing(&f);
    let card =
        f.call(json!({ "action": "propose", "prompt": "Read the new feed." })).await.unwrap()["proposalId"].clone();
    let input = |decision: &str| BotRoutineProposalRespondInput {
        bot_id: BOT.to_owned(),
        proposal_id: card.as_str().unwrap().to_owned(),
        decision: decision.to_owned(),
        reason: None,
        settled_by: None,
    };
    for decision in ["accept", "dismiss"] {
        assert!(f.proposals.respond_remotely(input(decision)).unwrap_err().contains("no longer available"));
    }
    assert_eq!(f.statuses(), ["pending"]);
    assert_eq!(f.routines.list(BOT)[0].prompt, "Read the old feed.");
}

/// A change the Bot suggests by the routine's name in a turn it was not asked to fix anything in.
fn later_change(requested: bool) -> Value {
    json!({ "action": "propose", "name": "Morning brief", "prompt": "Another fix.", "requested": requested })
}

/// Main's rules for a Bot's own idea (main/services/bot-routine-proposals.ts:333-334, 746-754, 786):
/// the button asks for one card, not for every later one.
#[tokio::test]
async fn after_the_repairs_own_turn_a_change_follows_the_rules_for_suggestions() {
    let (_dir, budget) = budget();
    let f = Fixture::with_budget(false, Some(budget.clone()));
    failing(&f);
    offered(&budget, &["routine", "issue", "issue"]);
    let fix = json!({ "action": "propose", "prompt": "Read the new feed." });
    let card = f.call(fix.clone()).await.unwrap()["proposalId"].clone();
    assert!(card.is_string(), "the fix the person asked for always shows");
    assert_eq!(f.respond(card.as_str().unwrap(), "dismiss").0, "dismissed");
    let declined = f.call(json!({ "action": "list" })).await.unwrap()["recentDecisions"].clone();
    assert_eq!((&declined[0]["name"], &declined[0]["status"]), (&json!("Morning brief"), &json!("dismissed")));
    // Asking for the fix again in the same turn is not held back.
    let again = f.call(fix).await.unwrap()["proposalId"].clone();
    f.respond(again.as_str().unwrap(), "dismiss");

    // A routine event starts the next turn; the Bot can't claim that the person asked.
    say(&f, "pi.user", json!({}));
    f.controls.owner_asked.store(false, Ordering::SeqCst);
    assert_eq!(f.call(later_change(true)).await.unwrap()["code"], "declined_before");
    // In the person's own turn it is only a claim that gets past their Not now, and past the limit.
    f.controls.owner_asked.store(true, Ordering::SeqCst);
    assert_eq!(f.call(later_change(false)).await.unwrap()["code"], "declined_before");
    assert!(f.call(later_change(true)).await.unwrap()["proposalId"].is_string());
}

#[tokio::test]
async fn a_later_change_waits_for_the_daily_limit_and_for_a_week_without_suggestions() {
    let (_dir, budget) = budget();
    let f = Fixture::with_budget(false, Some(budget.clone()));
    failing(&f);
    say(&f, "pi.user", json!({}));
    offered(&budget, &["routine", "issue", "issue"]);
    assert_eq!(f.call(later_change(false)).await.unwrap()["code"], "suggestion_limit");

    let f = Fixture::new(false);
    failing(&f);
    say(&f, "pi.user", json!({}));
    for name in ["One", "Two", "Three"] {
        f.decline(name, None);
    }
    // Asking never gets past the week without suggestions.
    assert_eq!(f.call(later_change(true)).await.unwrap()["code"], "cooling_off");
}

/// Electron counts every answered card that the host did not settle toward its week without
/// suggestions (`proposalBackoff`, main/services/bot-routine-proposals.ts:130-157), and keeps the
/// fields it does not know.
#[tokio::test]
async fn turning_a_change_down_leaves_electrons_own_count_alone() {
    let f = Fixture::new(false);
    failing(&f);
    for _ in 0..3 {
        let card = f.call(json!({ "action": "propose", "prompt": "Read the new feed." })).await.unwrap();
        f.respond(card["proposalId"].as_str().unwrap(), "dismiss");
    }
    let file = bot_session_directory(f.root.path(), BOT).unwrap().join(BOT_ROUTINE_PROPOSALS_FILE);
    let saved: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    let records = saved["proposals"].as_array().unwrap();
    assert_eq!(records.len(), 3);
    assert!(records.iter().all(|record| record["status"] == "dismissed" && record["settledBy"] == "host"), "{saved}");
    // Nor does it hold back the Bot's other suggestions here.
    assert!(f.propose("Weekly meal plan", false).is_ok());
}
