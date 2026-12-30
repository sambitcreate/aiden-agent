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

/// Starts a helper (or a workflow stage) that searches, and stops at its card.
fn ask(app: &mut AppHarness, stage: bool) -> aiden_fake_provider::ToolScenarioHandle {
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
    scenario(app, prompt, vec![call("subagent", arguments)], "It is looked up.");
    app.send_with_button(prompt);
    app.wait_until("the search's card or the turn's end", |a| {
        a.button("Allow once").is_some() || a.has_text_containing("It is looked up.")
    });
    assert!(app.button("Allow once").is_some(), "no card; the helper: {:?}", child.state());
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
