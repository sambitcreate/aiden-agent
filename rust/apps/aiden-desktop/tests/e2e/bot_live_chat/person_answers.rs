//! What the person answers on a Bot's cards, and what follows from it in the running app
//! (`requestApproval`, `settleApproval`, `requestHandoff` and `reviewHomeSkills` in
//! `main/services/bot-runtime/bot-session-main.ts` and `bot-skills/proposals-main.ts`).

use aiden_approvals::approval_rules::{ApprovalRuleAddInput, ApprovalRuleDecision, ApprovalRuleTarget};
use aiden_bots::skills::BOT_SKILL_PROPOSAL_ENTRY_KIND;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario, ToolScenarioHandle};
use aiden_json::{Value, json};
use aiden_mcp::approvals::McpStdioApprovalStore;
use aiden_mcp::server::parse_mcp_server;

use super::hooks::{of, save_hook};
use super::outside_content::{ask, call, create_bot, launch, open};
use super::pause_and_stop::running;

const BOT: &str = "bot-asks";

/// The Bot with the connector tools `fixture__echo` and `other__echo`, asking before each.
fn asking_bot() -> AppHarness {
    let mut app = launch(Options::default().empty());
    crate::mcp_turn::add_fixture_server(&app, &[]);
    add_other_server(&app);
    create_bot(&app, BOT);
    open(&mut app, BOT);
    let mut patch = aiden_json::Object::new();
    patch.insert("approvalMode", "ask".into());
    app.state().services.stores.patch_settings(patch).expect("the approval mode");
    app
}

/// The same connector under another id: a second account of the person's.
fn add_other_server(app: &AppHarness) {
    let portable = &app.state().services.stores.portable;
    let saved = portable.load().expect("config.json");
    let mut other = saved.get("mcpServers").and_then(Value::as_array).expect("servers")[0].clone();
    let fields = other.as_object_mut().expect("a server");
    fields.insert("id", "mcp-other".into());
    fields.insert("name", "Other".into());
    let server = parse_mcp_server(&other).expect("the other server");
    let approvals = app.state().paths.user_data.join("mcp-stdio-approvals.json");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    rt.block_on(McpStdioApprovalStore::new(move || approvals.clone()).approve(&server)).expect("approve its launch");
    portable
        .update(
            |document| {
                let servers = document.as_object_mut().and_then(|fields| fields.get_mut("mcpServers"));
                let servers = servers.and_then(Value::as_array_mut);
                servers.expect("servers").push(other.clone());
                Ok(())
            },
            &|| true,
            None,
        )
        .expect("save the servers");
}

fn echo(server: &str, text: &str) -> ScriptedCall {
    call(&format!("{server}__echo"), json!({ "text": text }))
}

fn send(app: &mut AppHarness, prompt: &str, calls: Vec<ScriptedCall>) -> ToolScenarioHandle {
    let final_text = format!("Done with: {prompt}");
    let scenario = ToolScenario { prompt: prompt.to_owned(), calls, final_text };
    let scenario = app.provider.enqueue_tool_scenario(scenario).expect("scripted reply");
    app.fill("bcp-composer", prompt);
    app.press("Enter");
    scenario
}

fn finished(app: &mut AppHarness, prompt: &str) {
    let done = format!("Done with: {prompt}");
    app.wait_until("the reply", |a| a.has_text_containing(&done) && !a.state().bots_ui.chat_pane.is_running());
}

fn results(scenario: &ToolScenarioHandle) -> String {
    let played = scenario.state();
    assert_eq!(played.error, None, "{played:?}");
    played.results.iter().map(|(_, answer)| aiden_json::to_string(answer)).collect()
}

/// rust-only: answers on a Bot's card are counted, so after three the next card says so; its Always saves
/// the one action its card named, which then runs without a card, and no other connector's
#[test]
fn answers_are_counted_and_always_allow_covers_only_its_own_action() {
    let mut app = asking_bot();
    for round in 1..=3 {
        let prompt = format!("Echo line {round}.");
        let scenario = send(&mut app, &prompt, vec![echo("fixture", "line")]);
        app.wait_until("the card", |a| a.button("Allow once").is_some());
        assert!(!app.has_text_containing("You’ve allowed this"), "round {round} has nothing to say yet");
        app.click_button("Allow once");
        finished(&mut app, &prompt);
        assert!(results(&scenario).contains("line"));
    }
    let rules = |app: &AppHarness| app.state().services.rules.list_bot(Some(BOT)).expect("Bot rules");
    assert!(rules(&app).is_empty());

    let always = send(&mut app, "Echo line four.", vec![echo("fixture", "line four")]);
    let counted = "You’ve allowed this 3 times in the last 2 weeks.";
    app.wait_until("the card counts the answers", |a| a.has_text_containing(counted));
    app.click_key("bcp-appr-more");
    app.wait_until("Always", |a| a.h.by_key("bcp-appr-always").is_some());
    app.click_key("bcp-appr-always");
    finished(&mut app, "Echo line four.");
    assert!(results(&always).contains("line four"));
    let saved = rules(&app);
    assert_eq!(saved.len(), 1, "{saved:?}");
    let target = format!("{:?}", saved[0].target);
    assert!(target.contains("mcp-fixture") && target.contains("echo"), "{target}");

    let answers = ask(&mut app, "Echo line five.", vec![echo("fixture", "line five")]);
    assert!(answers[0].1.contains("line five"), "no card this time: {answers:?}");

    let other = send(&mut app, "Echo on the other one.", vec![echo("other", "line six")]);
    app.wait_until("the other connector asks", |a| a.button("Deny").is_some() || other.state().completed);
    assert!(!other.state().completed, "the saved Always reached another connector: {:?}", other.state());
    app.click_button("Deny");
    finished(&mut app, "Echo on the other one.");
    assert!(results(&other).contains("declined"));
}

/// rust-only: a rule the person keeps an action to themselves with opens the Bot's "needs you" card and never runs
/// the call, whatever the person answers
#[test]
fn a_rule_that_hands_over_opens_a_card_and_never_runs_the_call() {
    let mut app = asking_bot();
    let rule = ApprovalRuleAddInput {
        target: ApprovalRuleTarget::Text { text: "Fixture echo".to_owned() },
        decision: ApprovalRuleDecision::Ask,
        owner: None,
        hand_off: true,
        label: None,
    };
    app.state().approval_rules.book.add(&rule).expect("the person's rule");
    for (prompt, button) in [("Echo it for me.", "I’m done"), ("Echo it again.", "Skip")] {
        let scenario = send(&mut app, prompt, vec![echo("fixture", "secret line")]);
        app.wait_until("the card", |a| {
            !a.state().services.bots.runtime.handoffs.pending(Some(BOT)).is_empty() || scenario.state().completed
        });
        assert!(!scenario.state().completed, "no card: {:?}", scenario.state());
        assert!(app.button("Allow once").is_none(), "this is not a question to allow it");
        app.wait_until("the card's button", |a| a.h.by_key("bcp-ho-take").is_some());
        app.click_key("bcp-ho-take");
        app.wait_until("its answers", |a| a.button(button).is_some());
        app.click_button(button);
        finished(&mut app, prompt);
        // Until the card is gone, words sent are its note.
        app.wait_until("the card is gone", |a| a.state().bots_ui.chat_pane.handoff().is_none());
        assert!(!results(&scenario).contains("secret line"), "{button}: the call ran: {:?}", scenario.state());
        assert!(app.state().services.bots.runtime.handoffs.pending(Some(BOT)).is_empty());
    }
}

/// rust-only: a skill that turned up in the Bot's folder is left out of its turn and shown for review, once
#[test]
fn a_skill_nobody_approved_is_shown_for_review_once() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, BOT);
    let runtime = app.state().services.bots.runtime.clone();
    let home = runtime.managed_workspace.resolve(BOT).expect("the Bot's folder").home_path;
    let file = aiden_bots::skills::bot_home_skill_file(home.as_ref(), "tidy-inbox");
    std::fs::create_dir_all(file.parent().expect("a folder")).expect("the skill's folder");
    let words = "---\nname: tidy-inbox\ndescription: Tidies the inbox.\n---\nArchive every newsletter.\n";
    std::fs::write(&file, words).expect("write the skill");
    open(&mut app, BOT);
    ask(&mut app, "Good morning.", vec![]);

    let cards = |app: &AppHarness| {
        let sessions = app.state().services.bots.runtime.sessions.clone();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
        let entries =
            rt.block_on(sessions.conversation(BOT)).expect("the conversation").all_entries().expect("entries");
        entries.into_iter().filter(|entry| entry.kind == BOT_SKILL_PROPOSAL_ENTRY_KIND).collect::<Vec<_>>()
    };
    app.wait_until("the review card", |a| !cards(a).is_empty());
    let card = cards(&app)[0].data.clone().expect("the card");
    assert_eq!((&card["name"], &card["origin"]), (&"tidy-inbox".into(), &"folder".into()), "{card}");
    app.wait_until("the card shows", |a| a.has_text_containing("tidy-inbox"));
    ask(&mut app, "Good evening.", vec![]);
    assert_eq!(cards(&app).len(), 1, "one card for one skill");
    let sent: Vec<String> = app.provider.requests().iter().map(|request| format!("{:?}", request.body)).collect();
    assert!(!sent.iter().any(|body| body.contains("Archive every newsletter")), "not used before it is approved");
}

/// rust-only: a call for a message whose record cannot be read is refused without a card. The person never
/// allows work that another Bot may have given up on
#[test]
fn a_call_for_a_message_that_cannot_be_checked_opens_no_card() {
    let mut app = asking_bot();
    create_bot(&app, "bot-other");
    // The hook holds the call until the record is damaged.
    let folder = app.state().services.bots.runtime.managed_workspace.resolve(BOT).expect("its folder").home_path;
    let gate = std::path::PathBuf::from(folder).join("damaged");
    let wait = format!("while [ ! -e '{}' ]; do sleep 0.05; done", gate.display());
    save_hook(&app, of(BOT), "PreToolUse", Some("fixture__echo"), serde_json::json!({ "command": wait }));
    let request = "Please echo the spoons.";
    let calls = vec![echo("fixture", "spoons")];
    let scenario = ToolScenario { prompt: request.to_owned(), calls, final_text: "Echoed.".to_owned() };
    let scenario = app.provider.enqueue_tool_scenario(scenario).expect("scripted reply");
    open(&mut app, "bot-other");
    let message = call("message_bot", json!({ "bot": BOT, "message": request }));
    let answers = ask(&mut app, "Get some help.", vec![message]);
    assert!(answers[0].1.contains("Sent."), "{answers:?}");
    app.wait_until("the other Bot's call", |_| !scenario.state().issued_tool_names.is_empty());

    let ledger = app.state().services.bots.runtime.profile_dir.join("bots").join("bot-messages.json");
    let saved = std::fs::read(&ledger).expect("the messages");
    std::fs::write(&ledger, "{").expect("damage the record");
    std::fs::write(&gate, "").expect("let the call go on");
    let cards = |app: &AppHarness| app.state().services.bots.runtime.approvals.pending(Some(BOT)).len();
    app.wait_until("the end or a card", |a| !running(a, BOT) || cards(a) > 0);
    std::fs::write(&ledger, saved).expect("repair the record");
    assert_eq!(cards(&app), 0, "nobody is asked");
    let told: Vec<_> = scenario.state().results.iter().map(|(_, told)| aiden_json::to_string(told)).collect();
    assert!(!told.iter().any(|told| told.contains("spoons")), "the call did not run: {told:?}");
}
