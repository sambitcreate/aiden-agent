//! F-E: a helper or workflow stage searches the web as its chat does (main's one `webSearchService`,
//! `subagent-web-proxy-main.ts`): with the same provider, only while Web Search is on and ready
//! (`llm-client.ts:2534`), and only after the card that shows the query was allowed. The search
//! service is a loopback one.

use aiden_e2e::AppHarness;
use aiden_json::Value;

use super::workflow_stages::run_stage;
use super::{MODES, Mode, call, launch, object, run_helper, scenario};
use crate::agent_flows::LoopbackServer;

const QUERY: &str = "helper query for the web";

pub(crate) fn search_service() -> LoopbackServer {
    LoopbackServer::start(|_target, _body| {
        let found = aiden_json::json!({
            "results": [{ "title": "Rust Book", "url": "https://doc.rust-lang.org/book/", "text": "What the search found." }]
        });
        let answer = aiden_json::json!({
            "jsonrpc": "2.0", "id": 1,
            "result": { "content": [{ "type": "text", "text": aiden_json::to_string(&found) }] }
        });
        (200, vec![("Content-Type", "application/json".to_owned())], aiden_json::to_string(&answer))
    })
}

/// Turns the chat's Web Search on with `provider`, and Exa's address to the loopback service.
pub(crate) fn turn_on(app: &mut AppHarness, service: &LoopbackServer, provider: &str, credential_mode: &str) {
    let endpoint = service.url("/mcp?tools=web_search_exa");
    app.h.update(|s, _| s.services.web_tools.set_for_tests(Some(endpoint.clone()), None));
    save_web_search(app, true, provider, credential_mode);
}

fn save_web_search(app: &AppHarness, enabled: bool, provider: &str, credential_mode: &str) {
    let settings = aiden_json::json!({
        "webSearch": {
            "version": 2,
            "enabled": enabled,
            "selection": {
                "mode": "automatic",
                "route": [{ "providerId": provider, "credentialMode": credential_mode }],
                "fallbackOn": ["transient", "quota", "network", "invalid-response", "unsupported"]
            },
            "providerConfig": {}
        }
    });
    app.state().services.stores.patch_settings(object(settings)).expect("Web Search is saved");
}

pub(crate) fn searches(service: &LoopbackServer) -> Vec<String> {
    service.requests().into_iter().map(|(_, body)| body).collect()
}

/// Whether any model request of this app offered `web_search`, declared or behind `load_tools`.
fn offered_web_search(app: &AppHarness) -> bool {
    app.provider.requests().iter().any(|request| {
        let tools = request.body.get("tools").and_then(Value::as_array);
        tools.into_iter().flatten().filter_map(|tool| tool.get("function")).any(|function| {
            let field = |key: &str| function.get(key).and_then(Value::as_str).unwrap_or_default();
            field("name") == "web_search"
                || (field("name") == "load_tools" && field("description").contains("- web_search:"))
        })
    })
}

fn web_only() -> Value {
    aiden_json::json!({ "workspaceRead": true, "workspaceWrite": false, "shell": false, "web": true, "mcp": [] })
}

fn search_call() -> Vec<aiden_e2e::ScriptedCall> {
    vec![call("web_search", aiden_json::json!({ "query": QUERY }))]
}

/// Sends the message whose helper (or workflow stage) searches once the lead has made its `first`
/// calls: the helper's script and the lead's.
fn start(
    app: &mut AppHarness,
    stage: bool,
    first: Vec<aiden_e2e::ScriptedCall>,
) -> [aiden_fake_provider::ToolScenarioHandle; 2] {
    let marker = "E2E helper that searches the web";
    let child = scenario(app, marker, search_call(), "Searched as asked.");
    let prompt = "Helper permissions: look it up.";
    let arguments = if stage {
        aiden_json::json!({
            "action": "run_pipeline",
            "pipeline": {
                "label": "One stage",
                "capabilities": { "workspaceRead": true, "web": true },
                "lanes": [{ "laneId": "lane-a", "label": "Lane A", "stages": [
                    { "key": "look", "role": "scout", "label": "Look it up", "task": marker }
                ] }]
            }
        })
    } else {
        aiden_json::json!({
            "execution": "foreground",
            "capabilities": web_only(),
            "tasks": [{ "role": "scout", "label": "Look it up", "task": marker }]
        })
    };
    let calls = first.into_iter().chain([call("subagent", arguments)]).collect();
    let lead = scenario(app, prompt, calls, "It is looked up.");
    app.send_with_button(prompt);
    [child, lead]
}

/// Starts a helper (or a workflow stage) that searches, and stops at its card.
fn ask(app: &mut AppHarness, stage: bool) -> aiden_fake_provider::ToolScenarioHandle {
    let [child, _] = start(app, stage, Vec::new());
    super::evidence::wait_for_helpers(app, "the search's card or the turn's end", |a| {
        a.button("Allow once").is_some() || a.has_text_containing("It is looked up.")
    });
    assert!(app.button("Allow once").is_some(), "no card: {}", super::evidence::what_happened(app));
    child
}

#[test]
fn a_helpers_web_search_is_sent_once_after_its_card_was_allowed() {
    for (mode, stage) in MODES.into_iter().map(|mode| (mode, true)).chain([(Mode::Ask, false)]) {
        let service = search_service();
        let mut app = launch(mode);
        turn_on(&mut app, &service, "exa", "anonymous");
        let child = ask(&mut app, stage);
        let card = super::screen(&app);
        assert!(card.contains(QUERY), "{mode:?}: the card shows the query: {card}");
        assert!(card.contains("Provider: Exa"), "{mode:?}: and where it goes: {card}");
        assert!(searches(&service).is_empty(), "{mode:?}: nothing is sent while the card waits");

        app.click_button("Allow once");
        app.wait_until("the turn ends", |a| a.has_text_containing("It is looked up."));
        let sent = searches(&service);
        assert_eq!(sent.len(), 1, "{mode:?}: {sent:?}");
        let body = aiden_json::parse(&sent[0]).expect("the search request is JSON");
        let query = body.get("params").and_then(|p| p.get("arguments")).and_then(|a| a.get("query"));
        assert_eq!(query.and_then(Value::as_str), Some(QUERY), "{mode:?}");
        let state = child.state();
        assert!(state.completed && state.error.is_none(), "{mode:?}: {state:?}");
        let told = aiden_json::to_string(&state.results[0].1);
        assert!(told.contains("What the search found."), "{mode:?}: {told}");
    }
}

#[test]
fn a_refused_web_search_of_a_helper_sends_nothing() {
    for stage in [false, true] {
        let service = search_service();
        let mut app = launch(Mode::Ask);
        turn_on(&mut app, &service, "exa", "anonymous");
        ask(&mut app, stage);
        app.click_button("Deny");
        app.wait_until("the turn ends", |a| a.has_text_containing("It is looked up."));
        assert_eq!(searches(&service), Vec::<String>::new());
    }
}

/// While the card waits the person turns Web Search off: the allowed query is not sent either.
#[test]
fn a_search_allowed_after_web_search_was_turned_off_sends_nothing() {
    let service = search_service();
    let mut app = launch(Mode::Ask);
    turn_on(&mut app, &service, "exa", "anonymous");
    let child = ask(&mut app, false);
    save_web_search(&app, false, "exa", "anonymous");
    app.click_button("Allow once");
    app.wait_until("the turn ends", |a| a.has_text_containing("It is looked up."));
    assert_eq!(searches(&service), Vec::<String>::new());
    let told = aiden_json::to_string(&child.state().results[0].1);
    assert!(told.contains("Web search is temporarily unavailable."), "{told}");
}

/// `subagentWebEnabled` is false while Web Search is off, or on with no provider that is ready. A
/// helper never falls back to a provider the person did not choose.
#[test]
fn a_helper_has_no_web_search_while_the_chat_has_none() {
    for (stage, provider) in [(false, None), (true, None), (false, Some("brave")), (true, Some("brave"))] {
        let service = search_service();
        let mut app = launch(Mode::Ask);
        match provider {
            // Chosen, but it has no key.
            Some(provider) => turn_on(&mut app, &service, provider, "api-key"),
            None => {
                let endpoint = service.url("/mcp?tools=web_search_exa");
                app.h.update(|s, _| s.services.web_tools.set_for_tests(Some(endpoint.clone()), None));
            }
        }
        let marker = "E2E helper that would search the web";
        let cards = if stage {
            scenario(&app, marker, Vec::new(), "Could not search.");
            run_stage(
                &mut app,
                aiden_json::json!({ "key": "look", "role": "scout", "label": "Look it up", "task": marker }),
                aiden_json::json!({ "workspaceRead": true, "web": true }),
            )
        } else {
            run_helper(&mut app, "scout", web_only(), Vec::new()).0
        };
        assert!(cards.is_empty(), "stage {stage}, {provider:?}: {cards:?}");
        assert!(!offered_web_search(&app), "stage {stage}, {provider:?}: nobody is offered a web search");
        assert!(searches(&service).is_empty());
    }
}

/// Gives the saved workspaces' file a second name, which no save of this app made: every read of it
/// is refused until the name is gone.
fn make_workspaces_unreadable(app: &AppHarness) -> std::path::PathBuf {
    let paths = &app.state().paths;
    let second_name = paths.home.join("config-second-name.json");
    std::fs::hard_link(paths.user_data.join("config.json"), &second_name).expect("a second name for the file");
    app.state().services.stores.local.load().expect_err("the workspaces cannot be read");
    second_name
}

/// While the workspace's saved record cannot be read, nobody knows what a helper may do: it does not
/// start, and the lead hears why. It must not start without the tools it was given.
#[test]
fn a_helper_does_not_start_without_its_tools_while_its_workspace_cannot_be_read() {
    for stage in [false, true] {
        let service = search_service();
        let mut app = launch(Mode::Ask);
        turn_on(&mut app, &service, "exa", "anonymous");
        let folder = app.state().workspaces[0].folder_path.clone().expect("the workspace's folder");
        let folder = std::path::PathBuf::from(folder);
        // The lead's own command runs until the workspaces cannot be read, and its helper comes after.
        let waits = "touch begun.txt; until [ -f go.txt ]; do sleep 0.05; done";
        let first =
            vec![call("run_command", aiden_json::json!({ "command": waits, "description": "Wait for a file" }))];
        let [child, lead] = start(&mut app, stage, first);
        while !folder.join("begun.txt").exists() {
            app.wait_until("the lead's command", |a| {
                folder.join("begun.txt").exists() || a.button("Allow once").is_some()
            });
            if app.button("Allow once").is_some() {
                app.click_button("Allow once");
                app.pump();
            }
        }
        let second_name = make_workspaces_unreadable(&app);
        std::fs::write(folder.join("go.txt"), "").expect("the command ends");
        // Each of the lead's own calls asks now, because nobody can read what it may do by itself.
        super::allow_until(&mut app, "It is looked up.");
        let results = lead.state().results;
        let told = aiden_json::to_string(&results.last().expect("the helper's result").1);
        assert!(told.contains("workspace could not be read"), "stage {stage}: {told}\nhelper: {:?}", child.state());
        assert_eq!(child.state(), aiden_fake_provider::ToolScenarioState::default(), "stage {stage}: it never ran");
        std::fs::remove_file(second_name).expect("the second name goes");
    }
}

/// A new chat says it in Aiden's words, one that is there in those of its store.
fn says_unreadable(alert: &str) -> bool {
    alert == "Aiden could not read its saved settings, so no answer was started. Try again."
        || alert.starts_with("Aiden storage must be a private directory or single-link file")
}

/// A turn whose workspace cannot be read says so and asks no model (`configStore.getWorkspace`
/// rejects), and the app keeps the workspaces it knows. The next one has every tool again.
#[test]
fn a_turn_does_not_start_without_its_tools_while_its_workspace_cannot_be_read() {
    let service = search_service();
    let mut app = launch(Mode::Ask);
    turn_on(&mut app, &service, "exa", "anonymous");
    app.send_with_button("Good morning.");
    app.wait_until("the first answer", |a| {
        a.has_text_containing(aiden_e2e::E2E_ASSISTANT_RESPONSE) && a.state().turns.live.is_empty()
    });

    let second_name = make_workspaces_unreadable(&app);
    app.h.update(|s, _| s.reload_workspaces());
    assert!(!app.state().workspaces.is_empty(), "the workspaces read before stay");
    // In a chat that is there, and as the first message of a new one.
    for new_chat in [false, true] {
        if new_chat {
            app.click_button("New Agent");
            app.pump();
            assert!(app.all("alert").is_empty(), "nothing was sent here yet");
        }
        app.send_with_button("Is anybody there?");
        app.wait_until("the app says why", |a| {
            a.all("alert").iter().filter_map(|alert| alert.name()).any(says_unreadable)
        });
    }
    let asked =
        |request: &aiden_fake_provider::CapturedRequest| aiden_json::to_string(&request.body).contains("anybody there");
    assert!(!app.provider.requests().iter().any(asked), "no model is asked with half of the tools");

    std::fs::remove_file(second_name).expect("the second name goes");
    ask(&mut app, false);
}
