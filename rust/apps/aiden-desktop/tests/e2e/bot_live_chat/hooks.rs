//! The person's hooks and approval mode in a Bot's turns, through the app's own chat, tools and
//! routine host. Main: `bot-extension.ts:1850-2130`, `bot-session-main.ts:509-516`, `:1322-1331`.

use std::path::{Path, PathBuf};

use aiden_bots::scheduled_routines::{
    BotRoutineCreateInput, BotRoutineRunNowInput, BotRoutineSchedule, ScheduledWakeUp,
};
use aiden_desktop::bots::routine_events::host_for_profile;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_hooks::{HookOrigin, HookProposalInput, HookScope};
use aiden_json::json;

use super::outside_content::{approve_peer, ask, call, create_bot, launch, open, saved_inputs};

const BOT: &str = "bot-hooked";

/// Saves a hook of the person's, as Settings does.
pub(super) fn save_hook(
    app: &AppHarness,
    scope: HookScope,
    event: &str,
    matcher: Option<&str>,
    handler: serde_json::Value,
) {
    let mut command = serde_json::json!({ "type": "command" });
    let fields = handler.as_object().expect("an object").clone();
    command.as_object_mut().expect("an object").extend(fields);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let saved = rt.block_on(app.state().hooks.save_hook(HookProposalInput {
        scope,
        event: event.to_owned(),
        matcher: matcher.map(str::to_owned),
        handler: Some(command),
        name: None,
        existing_id: None,
        delete: false,
        origin: HookOrigin::Owner,
    }));
    assert!(saved.is_ok_and(|hook| hook.is_some()), "the owner's hook saves");
}

pub(super) fn of(bot: &str) -> HookScope {
    HookScope::Bot { bot_id: bot.to_owned() }
}

fn refuses(reason: &str) -> serde_json::Value {
    serde_json::json!({ "command": format!("echo '{reason}' >&2; exit 2") })
}

pub(super) fn asks(reason: &str) -> serde_json::Value {
    let answer = serde_json::json!({ "hookSpecificOutput": {
        "hookEventName": "PreToolUse", "permissionDecision": "ask", "permissionDecisionReason": reason,
    } });
    serde_json::json!({ "command": format!("echo '{answer}'") })
}

fn remember(note: &str) -> ScriptedCall {
    call("bot_memory", json!({ "target": "user", "operations": [{ "action": "add", "content": note }] }))
}

fn notes(app: &AppHarness, bot: &str) -> Vec<String> {
    let memory = app.state().services.bots.runtime.memory.view(bot).expect("memory");
    memory.user.entries.iter().map(|entry| entry.text.clone()).collect()
}

pub(super) fn folder(app: &AppHarness, bot: &str) -> PathBuf {
    app.state().services.bots.runtime.managed_workspace.resolve(bot).expect("the Bot's folder").home_path.into()
}

fn read(path: &Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(path).expect("what the hook saved")).expect("JSON")
}

/// rust-only: a Bot's own hook blocks its call in the Bot's folder and no other Bot's; a hook for the
/// whole Mac blocks every Bot's
#[test]
fn a_bots_hook_blocks_only_its_own_calls_and_a_global_one_blocks_every_bots() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    create_bot(&app, "bot-free");
    let refuse = serde_json::json!({ "command": "cat > seen.json; echo 'not today' >&2; exit 2" });
    save_hook(&app, of(BOT), "PreToolUse", Some("bot_memory"), refuse);

    open(&mut app, BOT);
    let answers = ask(&mut app, "Remember that I cook.", vec![remember("Cooks.")]);
    assert!(answers[0].1.contains("Blocked by hook") && answers[0].1.contains("not today"), "{answers:?}");
    assert!(notes(&app, BOT).is_empty(), "the call did not run");
    let seen = read(&folder(&app, BOT).join("seen.json"));
    assert_eq!((&seen["session_id"], &seen["aiden_tool_name"]), (&BOT.into(), &"bot_memory".into()), "{seen}");

    open(&mut app, "bot-free");
    ask(&mut app, "Remember that I paint.", vec![remember("Paints.")]);
    assert_eq!(notes(&app, "bot-free"), ["Paints."], "another Bot's hook says nothing here");

    save_hook(&app, HookScope::Global, "PreToolUse", Some("bot_memory"), refuses("nobody remembers"));
    let answers = ask(&mut app, "Remember that I swim.", vec![remember("Swims.")]);
    assert!(answers[0].1.contains("nobody remembers"), "{answers:?}");
    assert_eq!(notes(&app, "bot-free"), ["Paints."]);
}

/// rust-only: a hook that asks shows the Bot's approval card with its words; the call runs only when the
/// person allows it
#[test]
fn a_hook_that_asks_shows_its_card_in_the_bots_chat() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    save_hook(&app, of(BOT), "PreToolUse", Some("bot_memory"), asks("Check this note"));
    open(&mut app, BOT);
    for (button, prompt, note, kept) in [
        ("Deny", "Remember that I cook.", "Cooks.", vec![]),
        ("Allow once", "Remember that I paint.", "Paints.", vec!["Paints."]),
    ] {
        let done = format!("Done with: {prompt}");
        let scenario = app
            .provider
            .enqueue_tool_scenario(ToolScenario {
                prompt: prompt.to_owned(),
                calls: vec![remember(note)],
                final_text: done.clone(),
            })
            .expect("scripted reply");
        app.fill("bcp-composer", prompt);
        app.press("Enter");
        app.wait_until("the hook's card", |a| a.has_text_containing("Check this note") && a.button(button).is_some());
        assert!(!notes(&app, BOT).contains(&note.to_owned()), "nothing runs while the card waits");
        app.click_button(button);
        app.wait_until("the reply", |a| a.has_text_containing(&done) && !a.state().bots_ui.chat_pane.is_running());
        assert_eq!(notes(&app, BOT), kept, "{button}: {:?}", scenario.state());
    }
}

/// rust-only: a hook that fails lets the call run, unless the person chose to block on failure
#[test]
fn a_failing_hook_blocks_only_when_it_must() {
    let mut app = launch(Options::default().empty());
    for (bot, fail_closed, kept) in [("bot-open", false, vec!["Cooks."]), ("bot-closed", true, vec![])] {
        create_bot(&app, bot);
        let broken = serde_json::json!({ "command": "exit 7", "failClosed": fail_closed });
        save_hook(&app, of(bot), "PreToolUse", Some("bot_memory"), broken);
        open(&mut app, bot);
        let answers = ask(&mut app, &format!("{bot}, remember that I cook."), vec![remember("Cooks.")]);
        assert_eq!(answers[0].1.contains("Blocked by hook"), fail_closed, "{answers:?}");
        assert_eq!(notes(&app, bot), kept);
    }
}

/// rust-only: once the Bot's folder is gone its turn stops and the next call is never asked for. That a
/// call whose hooks can't run is blocked is `bot_extension::hooks::a_folder_that_goes_missing...`
#[test]
fn a_turn_whose_folder_goes_missing_stops_and_saves_nothing() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    open(&mut app, BOT);
    let home = folder(&app, BOT);
    let gone = serde_json::json!({ "command": format!("mv '{0}' '{0}.gone'", home.display()) });
    save_hook(&app, of(BOT), "PreToolUse", Some("bot_recall"), gone);
    let recall = call("bot_recall", json!({ "query": "anything" }));
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Remember that I cook.".to_owned(),
            calls: vec![recall, remember("Cooks.")],
            final_text: "Done.".to_owned(),
        })
        .expect("scripted reply");
    app.fill("bcp-composer", "Remember that I cook.");
    app.press("Enter");
    app.wait_until("the turn to stop", |a| {
        a.has_text_containing("I got interrupted while working on this.") && !a.state().bots_ui.chat_pane.is_running()
    });
    assert!(!home.exists());
    assert_eq!(scenario.state().issued_tool_names.len(), 1, "{:?}", scenario.state());
    assert!(notes(&app, BOT).is_empty(), "the second call did not run");
}

/// rust-only: SessionStart, PostToolUse and Stop reach the Bot, and a Stop hook makes it go on once
#[test]
fn session_start_post_tool_use_and_stop_hooks_reach_the_bots_turn() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    save_hook(&app, of(BOT), "SessionStart", None, serde_json::json!({ "command": "echo 'The kitchen is closed.'" }));
    let flag = serde_json::json!({ "command": "cat > after.json; echo 'notes are reviewed weekly' >&2; exit 2" });
    save_hook(&app, of(BOT), "PostToolUse", Some("bot_memory"), flag);
    let once = "grep -q '\"stop_hook_active\":true' && exit 0; echo 'check the pantry' >&2; exit 2";
    save_hook(&app, of(BOT), "Stop", None, serde_json::json!({ "command": once }));
    let pantry = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "check the pantry".to_owned(),
            calls: Vec::new(),
            final_text: "The pantry is full.".to_owned(),
        })
        .expect("scripted reply");

    open(&mut app, BOT);
    let answers = ask(&mut app, "Remember that I cook.", vec![remember("Cooks.")]);
    assert_eq!(notes(&app, BOT), ["Cooks."]);
    assert!(answers[0].1.contains("notes are reviewed weekly"), "{answers:?}");
    assert_eq!(read(&folder(&app, BOT).join("after.json"))["hook_event_name"], "PostToolUse");
    app.wait_until("the Bot goes on", |a| {
        a.has_text_containing("The pantry is full.") && !a.state().bots_ui.chat_pane.is_running()
    });
    assert_eq!(pantry.state().error, None);
    let asked = app.provider.requests();
    assert!(asked.iter().any(|request| format!("{:?}", request.body).contains("The kitchen is closed.")));
    assert_eq!(saved_inputs(&app, BOT, "check the pantry").len(), 1, "once, then it may end");
}

/// rust-only: a SubagentStop hook hears about each helper a Bot ran
#[test]
fn a_subagent_stop_hook_hears_about_a_bots_helper() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    save_hook(
        &app,
        of(BOT),
        "SubagentStop",
        None,
        serde_json::json!({ "command": "cat > helper.tmp && mv helper.tmp helper.json" }),
    );
    open(&mut app, BOT);
    let task = json!({ "context": "fresh", "tasks": [{ "role": "scout", "label": "Look", "task": "Look around." }] });
    let answers = ask(&mut app, "Send a helper.", vec![call("subagent", task)]);
    let file = folder(&app, BOT).join("helper.json");
    app.wait_until("the hook ran", |_| file.exists());
    let heard = read(&file);
    assert_eq!((&heard["agent_type"], &heard["aiden_label"]), (&"scout".into(), &"Look".into()), "{heard}");
    let summary = heard["last_assistant_message"].as_str().expect("a summary");
    assert!(!summary.is_empty() && answers[0].1.contains(summary), "{summary}: {answers:?}");
}

/// Runs `bot`'s routine now and answers what its one call was told.
fn routine_turn(app: &mut AppHarness, bot: &str, prompt: &str, wake_up: bool) -> String {
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![call("bot_recall", json!({ "query": "anything" }))],
            final_text: "Done.".to_owned(),
        })
        .expect("scripted reply");
    let routines = host_for_profile(&app.state().paths.user_data).expect("the routine host");
    let routine = routines
        .routines()
        .create(BotRoutineCreateInput {
            bot_id: bot.to_owned(),
            name: "Digest".to_owned(),
            schedule: BotRoutineSchedule::Daily { time: "09:00".to_owned() },
            prompt: prompt.to_owned(),
            timezone: Some("UTC".to_owned()),
            source_proposal_id: None,
            wake_up: wake_up.then_some(ScheduledWakeUp { set_at: 1, generation: None }),
            enabled: Some(true),
        })
        .expect("create the routine");
    let run = BotRoutineRunNowInput { bot_id: bot.to_owned(), routine_id: routine.id, expected_updated_at: None };
    routines.routines().run_now(run).expect("run it now");
    app.wait_until("the routine's turn", |_| scenario.state().completed);
    let played = scenario.state();
    assert_eq!(played.error, None, "{played:?}");
    aiden_json::to_string(&played.results[0].1)
}

/// rust-only: turns nobody started run the hooks too. A hook that asks blocks a routine's and a peer's
/// call, as nobody can answer a card
#[test]
fn a_routines_a_wake_ups_and_a_peers_turn_run_the_hooks() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    create_bot(&app, "bot-sender");
    save_hook(&app, of(BOT), "PreToolUse", Some("bot_recall"), asks("Check this call"));
    for (prompt, wake_up) in [("Write the digest.", false), ("Look at the oven.", true)] {
        let told = routine_turn(&mut app, BOT, prompt, wake_up);
        assert!(told.contains("Blocked by hook") && told.contains("No one is here to approve it"), "{prompt}: {told}");
    }

    let pair = approve_peer(&app, "bot-sender", BOT);
    let words = "What did we cook last week?";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: words.to_owned(),
            calls: vec![call("bot_recall", json!({ "query": "cook" }))],
            final_text: "Done.".to_owned(),
        })
        .expect("scripted reply");
    open(&mut app, "bot-sender");
    let send = json!({ "action": "send", "peerId": pair, "kind": "request", "title": "Menu", "text": words });
    ask(&mut app, "Ask the other Bot.", vec![call("message_peer", send)]);
    app.wait_until("the peer's turn", |_| scenario.state().completed);
    let played = scenario.state();
    let told = aiden_json::to_string(&played.results[0].1);
    assert!(told.contains("No one is here to approve it"), "{played:?}");
}

/// rust-only: the person's approval mode reaches a Bot, with the rules on the Approvals page. Never ask
/// runs an app's action with no card, never a blocked one; Ask waits for
/// the person
#[test]
fn a_bot_follows_the_persons_approval_mode_and_rules() {
    let mut app = launch(Options::default().empty());
    crate::mcp_turn::add_fixture_server(&app, &[]);
    crate::mcp_turn::connect_as_a_save_does(&mut app, "mcp-fixture");
    create_bot(&app, BOT);
    open(&mut app, BOT);
    let echo = |text: &str| call("fixture__echo", json!({ "text": text }));
    let set_mode = |app: &AppHarness, mode: &str| {
        let mut patch = aiden_json::Object::new();
        patch.insert("approvalMode", mode.into());
        app.state().services.stores.patch_settings(patch).expect("the approval mode");
    };
    let denied = |app: &mut AppHarness, prompt: &str| {
        let done = format!("Done with: {prompt}");
        let scenario = app
            .provider
            .enqueue_tool_scenario(ToolScenario {
                prompt: prompt.to_owned(),
                calls: vec![echo("later")],
                final_text: done.clone(),
            })
            .expect("scripted reply");
        app.fill("bcp-composer", prompt);
        app.press("Enter");
        app.wait_until("the card", |a| a.button("Deny").is_some() || scenario.state().completed);
        assert!(!scenario.state().completed, "no card: {:?}", scenario.state());
        app.click_button("Deny");
        app.wait_until("the reply", |a| a.has_text_containing(&done) && !a.state().bots_ui.chat_pane.is_running());
        let played = scenario.state();
        assert!(format!("{:?}", played.results).contains("declined"), "{played:?}");
    };
    set_mode(&app, "ask");
    denied(&mut app, "Echo the first line.");

    set_mode(&app, "never");
    let answers = ask(&mut app, "Echo the second line.", vec![echo("second line")]);
    assert!(answers[0].1.contains("second line") && !answers[0].1.contains("declined"), "{answers:?}");

    let block = aiden_approvals::approval_rules::ApprovalRuleAddInput {
        target: aiden_approvals::approval_rules::ApprovalRuleTarget::Connector { server_id: "mcp-fixture".to_owned() },
        decision: aiden_approvals::approval_rules::ApprovalRuleDecision::Block,
        owner: None,
        hand_off: false,
        label: None,
    };
    app.state().approval_rules.book.add(&block).expect("the person's rule");
    let answers = ask(&mut app, "Echo the third line.", vec![echo("third line")]);
    assert!(answers[0].1.contains("rule"), "{answers:?}");
}

/// rust-only: a Bot reads the "When a Bot wants to..." rules that ask on Settings, Approvals beside its
/// own, from the next message on, and none about another Bot (`promptRules`, bot-session-main.ts:528-552)
#[test]
fn a_bots_prompt_names_the_persons_approval_rules() {
    use aiden_approvals::approval_rules::{
        ApprovalRuleAddInput, ApprovalRuleDecision, ApprovalRuleOwner, ApprovalRuleTarget,
    };
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    open(&mut app, BOT);
    ask(&mut app, "First.", vec![]);
    for (text, owner, decision, hand_off) in [
        ("post on social media", None, ApprovalRuleDecision::Ask, false),
        ("water the garden", None, ApprovalRuleDecision::Ask, true),
        ("feed the cat", Some("bot-other"), ApprovalRuleDecision::Ask, false),
        ("sell the car", None, ApprovalRuleDecision::Block, false),
    ] {
        let rule = ApprovalRuleAddInput {
            target: ApprovalRuleTarget::Text { text: text.to_owned() },
            decision,
            owner: owner.map(|bot| ApprovalRuleOwner::Bot { bot_id: bot.to_owned() }),
            hand_off,
            label: None,
        };
        app.state().approval_rules.book.add(&rule).expect("the person's rule");
    }
    let first = app.provider.requests().len();
    ask(&mut app, "Second.", vec![]);
    let sent: Vec<String> = app.provider.requests().iter().map(|request| format!("{:?}", request.body)).collect();
    let names = |sent: &[String], text: &str| sent.iter().any(|body| body.contains(text));
    let asks = "Ask the person first: Post on social media";
    assert!(names(&sent[first..], asks) && names(&sent[first..], "Hand off to the person: Water the garden"));
    assert!(!names(&sent, "Feed the cat") && !names(&sent, "Sell the car"));
    assert!(!names(&sent[..first], asks));
}
