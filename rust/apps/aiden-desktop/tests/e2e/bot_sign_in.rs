//! port-of: tests/e2e/bot-sign-in.spec.ts
//!
//! End-to-end tests for Bot rule-handoff tab reveal and Bot sign-in held-tab isolation:
//! mounted over the real desktop `AppHarness` + `App.services.browser` (`BrowserService`) +
//! `App.services.bots.runtime.browser_service` (`AidenBrowserBotService::with_live_browser`) +
//! `App.services.bots.runtime.handoffs` (`BotHandoffs`) + `create_bot_browser` +
//! `create_bot_browser_handoff_opener` + `open_bot_handoff` + `sign_in_candidate`.
//!
//! Zero external network calls and zero host windows: an in-process `BrowserEngine` intercepts
//! `https://accounts.example.com` with strict per-profile cookie jars (`bot:bot:ada` vs `default`),
//! matching `tests/e2e/bot-sign-in-native.ts`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolUpdates};
use aiden_bot_runtime::bot_browser_handoff::{BotBrowserHandoffDeps, create_bot_browser_handoff_opener};
use aiden_bot_runtime::bot_browser_tools::{
    BOT_BROWSER_HELD_TAB_TITLE, BotBrowserDeps, BotBrowserTurn, create_bot_browser,
};
use aiden_bot_runtime::bot_browser_types::{BotBrowserCommandContext, BotBrowserOwner, BotBrowserService};
use aiden_bot_runtime::bot_handoff_open::{BotHandoffOpenFrom, BotHandoffOpened, BotHandoffOpeners, open_bot_handoff};
use aiden_bot_runtime::bot_handoffs::{BotHandoffAnswerOutcome, BotHandoffRequest};
use aiden_bot_runtime::bot_sign_in_tool::{BotSignInDeps, sign_in_candidate};
use aiden_bot_runtime::contracts::{
    BotHandoffKind, BotHandoffOutcome, BotHandoffSource, BotHandoffTarget, HandoffOpenUrl, sign_in_done_text,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::tools::BotToolCall;
use aiden_browser::bot_workspaces::{bot_id_for_browser_workspace, register_bot_browser_workspace};
use aiden_browser::credential_boundary::BROWSER_HELD_TAB_REFUSED;
use aiden_browser::engine::{BrowserEngine, BrowserEngineError, EnginePageInfo, UserAction};
use aiden_browser::types::{BrowserHoldReason, BrowserSnapshot, BrowserTab};
use aiden_core::Platform;
use aiden_e2e::{AppHarness, Options};
use serde_json::{Value, json};
use url::Url;

const BOT: &str = "bot:ada";
const BOT_WORKSPACE: &str = "bot-home-ada";
const PERSON_WORKSPACE: &str = "person";
const SITE: &str = "accounts.example.com";
const ONE_TIME_CODE: &str = "held-callback-code";

#[derive(Clone)]
struct PageRecord {
    profile_id: String,
    url: String,
    title: String,
}

/// Deterministic zero-network `BrowserEngine` serving `https://accounts.example.com` with strict
/// per-profile cookie isolation (port of `bot-sign-in-native.ts`'s `serve()` protocol interceptor).
#[derive(Default)]
struct SignInAccountsEngine {
    pages: Mutex<HashMap<String, PageRecord>>,
    /// `profile_id -> (cookie_name -> cookie_value)`.
    cookies: Mutex<HashMap<String, BTreeMap<String, String>>>,
}

impl SignInAccountsEngine {
    fn visit(&self, tab_id: &str, profile_id: &str, raw_url: &str) -> EnginePageInfo {
        let normalized = Url::parse(raw_url).map(|u| u.to_string()).unwrap_or_else(|_| raw_url.to_owned());
        if let Ok(parsed) = Url::parse(&normalized)
            && parsed.host_str() == Some(SITE)
            && parsed.path() == "/callback"
        {
            self.cookies
                .lock()
                .unwrap()
                .entry(profile_id.to_owned())
                .or_default()
                .insert("sid".to_owned(), "person-session".to_owned());
        }
        let info = EnginePageInfo {
            url: normalized.clone(),
            title: "Example accounts".to_owned(),
            can_go_back: false,
            can_go_forward: false,
        };
        self.pages.lock().unwrap().insert(
            tab_id.to_owned(),
            PageRecord { profile_id: profile_id.to_owned(), url: normalized, title: info.title.clone() },
        );
        info
    }

    fn cookie_list(&self, profile_id: &str) -> Vec<String> {
        self.cookies
            .lock()
            .unwrap()
            .get(profile_id)
            .map(|jar| jar.iter().map(|(k, v)| format!("{k}={v}")).collect())
            .unwrap_or_default()
    }
}

impl BrowserEngine for SignInAccountsEngine {
    fn is_running(&self) -> bool {
        true
    }

    fn create_page(
        &self,
        _action: UserAction,
        workspace_id: &str,
        tab_id: &str,
        profile_id: &str,
        url: Option<&str>,
    ) -> Result<EnginePageInfo, BrowserEngineError> {
        let effective_profile = bot_id_for_browser_workspace(workspace_id)
            .map(|bot_id| format!("bot:{bot_id}"))
            .unwrap_or_else(|| profile_id.to_owned());
        let target = url.unwrap_or("about:blank");
        Ok(self.visit(tab_id, &effective_profile, target))
    }

    fn navigate(&self, tab_id: &str, url: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        let profile_id = self
            .pages
            .lock()
            .unwrap()
            .get(tab_id)
            .map(|p| p.profile_id.clone())
            .unwrap_or_else(|| "default".to_owned());
        Ok(self.visit(tab_id, &profile_id, url))
    }

    fn reload(&self, tab_id: &str, _ignore_cache: bool) -> Result<EnginePageInfo, BrowserEngineError> {
        let rec = self.pages.lock().unwrap().get(tab_id).cloned();
        match rec {
            Some(p) => Ok(EnginePageInfo { url: p.url, title: p.title, can_go_back: false, can_go_forward: false }),
            None => Err(BrowserEngineError::CommandFailed(format!("unknown tab {tab_id}"))),
        }
    }

    fn go_back(&self, tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        self.reload(tab_id, false)
    }

    fn go_forward(&self, tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        self.reload(tab_id, false)
    }

    fn close_page(&self, tab_id: &str) -> Result<(), BrowserEngineError> {
        self.pages.lock().unwrap().remove(tab_id);
        Ok(())
    }

    fn snapshot(
        &self,
        tab_id: &str,
        tab: &BrowserTab,
        _include_image: bool,
    ) -> Result<BrowserSnapshot, BrowserEngineError> {
        let rec = self.pages.lock().unwrap().get(tab_id).cloned();
        let (profile_id, url) =
            rec.map(|r| (r.profile_id, r.url)).unwrap_or_else(|| (tab.profile_id.clone(), tab.url.clone()));
        let text = match Url::parse(&url).ok().as_ref().map(|u| (u.host_str().unwrap_or(""), u.path())) {
            Some((SITE, "/")) => "Password".to_owned(),
            Some((SITE, "/callback")) => "Signed in".to_owned(),
            Some((SITE, "/whoami")) => {
                let cookies = self.cookie_list(&profile_id);
                if cookies.is_empty() { "cookie: none".to_owned() } else { format!("cookie: {}", cookies.join("; ")) }
            }
            _ => String::new(),
        };
        Ok(BrowserSnapshot {
            tab: tab.clone(),
            text,
            elements: Vec::new(),
            image: None,
            image_note: None,
            diagnostics: Vec::new(),
            accessibility_tree: None,
            console_entries: None,
            network_entries: None,
            action_timeline: None,
        })
    }

    fn interact(&self, _tab_id: &str, action: &str, params: Value) -> Result<Value, BrowserEngineError> {
        // A page with no secret fields: Aiden reads a Bot's page for them before the Bot sees it.
        if action == "cdp" && params.get("method").and_then(Value::as_str) == Some("DOM.getDocument") {
            return Ok(json!({ "root": { "backendNodeId": 1, "nodeType": 9, "nodeName": "#document" } }));
        }
        Ok(json!({ "ok": true }))
    }
}

fn text_of(result: &AgentToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|c| match c {
            aiden_pi_ai::types::Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

fn to_object(val: Value) -> aiden_json::Object {
    let converted = aiden_bot_runtime::tools::to_aiden(&val);
    converted.as_object().cloned().unwrap_or_default()
}

/// ts: Open reveals the bound browser tab for a rule handoff
#[test]
fn open_reveals_the_bound_browser_tab_for_a_rule_handoff() {
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.finish_lm_studio_onboarding();

    let engine = Arc::new(SignInAccountsEngine::default());
    app.h.update({
        let engine = Arc::clone(&engine);
        move |s, _| s.services.browser.set_engine_for_tests(engine)
    });
    register_bot_browser_workspace(BOT_WORKSPACE, BOT).expect("register bot browser workspace");

    let browser = Arc::clone(&app.state().services.browser);
    let bot_browser_service: Arc<dyn BotBrowserService> =
        Arc::clone(&app.state().services.bots.runtime.browser_service) as _;
    let handoffs = (*app.state().services.bots.runtime.handoffs).clone();
    let owner = BotBrowserOwner::new(1, "bot-sign-in-rule");
    bot_browser_service.transfer_owner(BOT_WORKSPACE, owner.clone());

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    rt.block_on(async {
        let opener = create_bot_browser_handoff_opener(BotBrowserHandoffDeps {
            service: {
                let svc = Arc::clone(&bot_browser_service);
                Arc::new(move || {
                    let svc = Arc::clone(&svc);
                    Box::pin(async move { Ok(svc) })
                })
            },
            handoffs: handoffs.clone(),
            workspace: Arc::new(|_| Box::pin(async { Ok(Some(BOT_WORKSPACE.to_owned())) })),
            has_browser_access: Arc::new(|_| Box::pin(async { true })),
            mint_owner: {
                let owner = owner.clone();
                Arc::new(move || Some(owner.clone()))
            },
            on_release_error: None,
        });

        let url = format!("https://{SITE}/whoami");
        let first_tab = bot_browser_service
            .command(
                BOT_WORKSPACE,
                json!({ "action": "create", "url": url, "show": true }),
                BotBrowserCommandContext { source: "user".to_owned(), ..Default::default() },
            )
            .await
            .expect("create first tab")
            .tab_id
            .expect("first tab id");
        let target_tab = bot_browser_service
            .command(
                BOT_WORKSPACE,
                json!({ "action": "create", "url": url, "show": false }),
                BotBrowserCommandContext { source: "user".to_owned(), ..Default::default() },
            )
            .await
            .expect("create target tab")
            .tab_id
            .expect("target tab id");
        // Ensure `first_tab` is the active tab before the rule handoff opener reveals `target_tab`.
        bot_browser_service
            .command(
                BOT_WORKSPACE,
                json!({ "action": "select", "tabId": first_tab }),
                BotBrowserCommandContext { source: "user".to_owned(), ..Default::default() },
            )
            .await
            .expect("select first tab");

        let selected_before = bot_browser_service.get_state(BOT_WORKSPACE).active_tab_id.clone();
        assert_eq!(selected_before.as_deref(), Some(first_tab.as_str()));
        assert_ne!(target_tab, first_tab);

        let target = bot_browser_service.get_approval_target(BOT_WORKSPACE, Some(&target_tab));
        let rule_answer = handoffs.request(BotHandoffRequest {
            bot_id: BOT.to_owned(),
            wait_id: "account-rule".to_owned(),
            tool_call_id: "account-call".to_owned(),
            kind: BotHandoffKind::Action,
            action: "Check the account".to_owned(),
            why: None,
            open: Some(HandoffOpenUrl { url: url.clone() }),
            origin: None,
            target: Some(BotHandoffTarget::Browser),
            source: BotHandoffSource::Rule,
            rule: None,
            browser_target: Some(target),
            signal: None,
        });

        let _ = browser.take_show_events();
        let opened =
            opener(BOT.to_owned(), "account-rule".to_owned(), Some(url), "handoff".to_owned(), Some(owner.clone()))
                .await
                .expect("open rule handoff");
        assert!(opened, "opener reveals the bound tab");

        let revealed: Vec<String> = browser
            .take_show_events()
            .into_iter()
            .filter(|event| event.workspace_id == BOT_WORKSPACE)
            .map(|event| event.tab_id)
            .collect();
        assert_eq!(revealed, vec![target_tab.clone()], "the opener shows the bound tab");

        let state_after = bot_browser_service.get_state(BOT_WORKSPACE);
        assert_eq!(state_after.active_tab_id.as_deref(), Some(target_tab.as_str()));
        let held = state_after.tabs.iter().find(|t| t.id == target_tab).expect("target tab");
        assert_eq!(held.held_for_person.as_ref().map(|h| h.reason), Some(BrowserHoldReason::Handoff));

        assert_eq!(
            handoffs.answer(BOT, "account-rule", &json!({ "outcome": "done" })),
            BotHandoffAnswerOutcome::Answered
        );
        let ans = rule_answer.await.expect("rule answer");
        assert_eq!(ans.outcome, BotHandoffOutcome::Done);
    });
}

/// ts: a Bot's sign-in opens in a held tab of its own browser that it can't read until the person is signed in
#[test]
fn a_bots_sign_in_opens_in_a_held_tab_of_its_own_browser_that_it_cant_read_until_the_person_is_signed_in() {
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.finish_lm_studio_onboarding();

    let engine = Arc::new(SignInAccountsEngine::default());
    app.h.update({
        let engine = Arc::clone(&engine);
        move |s, _| s.services.browser.set_engine_for_tests(engine)
    });
    register_bot_browser_workspace(BOT_WORKSPACE, BOT).expect("register bot browser workspace");

    let live_browser = Arc::clone(&app.state().services.browser);
    let bot_browser_service: Arc<dyn BotBrowserService> =
        Arc::clone(&app.state().services.bots.runtime.browser_service) as _;
    let handoffs = (*app.state().services.bots.runtime.handoffs).clone();
    let owner = BotBrowserOwner::new(2, "bot-sign-in-main");
    bot_browser_service.transfer_owner(PERSON_WORKSPACE, owner.clone());

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    rt.block_on(async {
        let bot_browser = create_bot_browser(BotBrowserDeps {
            service: {
                let svc = Arc::clone(&bot_browser_service);
                Arc::new(move || {
                    let svc = Arc::clone(&svc);
                    Box::pin(async move { Ok(svc) })
                })
            },
            mint_owner: {
                let owner = owner.clone();
                Arc::new(move || Some(owner.clone()))
            },
        });
        let candidates = bot_browser
            .candidates(
                BOT,
                BotBrowserTurn {
                    workspace_id: BOT_WORKSPACE.to_owned(),
                    chat_id: "chat-ada".to_owned(),
                    generation_id: "generation-1".to_owned(),
                    supports_images: false,
                    bot_name: "Ada".to_owned(),
                },
            )
            .await
            .expect("bot browser candidates");
        let tools: HashMap<String, Arc<dyn AgentTool>> =
            candidates.into_iter().map(|c| (c.tool.name().to_owned(), c.tool)).collect();

        let call_tool = |name: &str, params: Value| {
            let tool = Arc::clone(tools.get(name).unwrap_or_else(|| panic!("missing tool {name}")));
            async move {
                tool.execute("call-1", to_object(params), CancelSignal::new(), ToolUpdates::new())
                    .await
                    .map(|res| text_of(&res))
            }
        };

        // Initialize the Bot's browser gateway.
        let _ = call_tool("browser", json!({})).await.expect("browser gateway");

        let opener = create_bot_browser_handoff_opener(BotBrowserHandoffDeps {
            service: {
                let svc = Arc::clone(&bot_browser_service);
                Arc::new(move || {
                    let svc = Arc::clone(&svc);
                    Box::pin(async move { Ok(svc) })
                })
            },
            handoffs: handoffs.clone(),
            workspace: Arc::new(|_| Box::pin(async { Ok(Some(BOT_WORKSPACE.to_owned())) })),
            has_browser_access: Arc::new(|_| Box::pin(async { true })),
            mint_owner: {
                let owner = owner.clone();
                Arc::new(move || Some(owner.clone()))
            },
            on_release_error: None,
        });

        // 1. The Bot asks: the `sign_in` tool shows its card and waits.
        let sign_in = sign_in_candidate(
            BOT,
            &handoffs,
            BotSignInDeps {
                bot_name: Some(Arc::new(|_| Box::pin(async { Some("Ada".to_owned()) }))),
                ..Default::default()
            },
        );
        let memos: Arc<Mutex<HashMap<String, Value>>> = Arc::default();
        let memos_ref = Arc::clone(&memos);
        let bound_sign_in = (sign_in.bind.expect("bindable sign_in"))(BotToolCall {
            call_id: "call-sign-in".to_owned(),
            task_id: None,
            signal: BotSignal::new(),
            assert_run_active: None,
            run_request_ids: None,
            run_input_ids: None,
            read_memo: None,
            memo: Some(Arc::new(move |name, candidate| {
                let mut m = memos_ref.lock().unwrap();
                Ok(m.entry(name.to_owned()).or_insert(candidate).clone())
            })),
            append_entry: None,
            append_entry_once: None,
            entries: None,
            full_entries: None,
            show_output: None,
        });

        let sign_in_task = tokio::spawn(async move {
            bound_sign_in
                .execute(
                    "call-sign-in",
                    to_object(json!({
                        "site": format!("https://{SITE}/login?next=/settings"),
                        "why": "To read your project settings.",
                    })),
                    CancelSignal::new(),
                    ToolUpdates::new(),
                )
                .await
        });

        // Wait for the sign-in card to register in `BotHandoffs`.
        let card = loop {
            if let Some(c) = handoffs.pending(Some(BOT)).into_iter().next() {
                break c;
            }
            tokio::task::yield_now().await;
        };

        // The card names the site's origin, not the page the Bot asked for.
        assert_eq!(card.kind, BotHandoffKind::SignIn);
        assert_eq!(card.action, format!("Sign in to {SITE}"));
        assert_eq!(card.why.as_deref(), Some("To read your project settings."));
        assert_eq!(card.origin.as_deref(), Some(format!("https://{SITE}").as_str()));
        assert_eq!(card.open.as_ref().map(|o| o.url.as_str()), Some(format!("https://{SITE}").as_str()));
        assert_eq!(card.target, Some(BotHandoffTarget::Browser));

        // 2. The person presses Take control on the desktop.
        let elsewhere: Arc<Mutex<Vec<String>>> = Arc::default();
        let ext_elsewhere = Arc::clone(&elsewhere);
        let chat_elsewhere = Arc::clone(&elsewhere);
        let mut openers = BotHandoffOpeners::new(
            move |url| {
                let ext = Arc::clone(&ext_elsewhere);
                let url = url.to_owned();
                Box::pin(async move {
                    ext.lock().unwrap().push(format!("external {url}"));
                    Ok(())
                })
            },
            move |bot_id| {
                let chat = Arc::clone(&chat_elsewhere);
                let bot_id = bot_id.to_owned();
                Box::pin(async move {
                    chat.lock().unwrap().push(format!("chat {bot_id}"));
                    Ok(())
                })
            },
        );
        let opener_ref = Arc::clone(&opener);
        let owner_ref = owner.clone();
        openers.bot_browser = Some(Arc::new(move |bot_id, wait_id, url, hold| {
            opener_ref(
                bot_id.to_owned(),
                wait_id.to_owned(),
                url.map(str::to_owned),
                hold.to_owned(),
                Some(owner_ref.clone()),
            )
        }));

        let opened = open_bot_handoff(&card, BotHandoffOpenFrom::Desktop, &openers).await.expect("open sign-in");
        assert_eq!(opened, BotHandoffOpened::Browser);
        assert!(elsewhere.lock().unwrap().is_empty(), "sign-in opens nowhere else");

        let held_tab = bot_browser_service
            .get_state(BOT_WORKSPACE)
            .tabs
            .into_iter()
            .find(|t| t.held_for_person.is_some())
            .expect("held sign-in tab");
        assert_eq!(held_tab.held_for_person.as_ref().map(|h| h.reason), Some(BrowserHoldReason::SignIn));
        assert_eq!(bot_id_for_browser_workspace(BOT_WORKSPACE).as_deref(), Some(BOT));
        assert_eq!(held_tab.profile_id, format!("bot:{BOT}"));
        assert_eq!(held_tab.url, format!("https://{SITE}/"));

        // 3. While the person holds the tab, the Bot gets neither the page nor its address.
        let status_before: Value =
            serde_json::from_str(&call_tool("browser_status", json!({ "tabId": held_tab.id })).await.expect("status"))
                .expect("status json");
        assert_eq!(status_before.get("url").and_then(Value::as_str), Some(""));
        assert_eq!(status_before.get("title").and_then(Value::as_str), Some(BOT_BROWSER_HELD_TAB_TITLE));

        let snap_err = call_tool("browser_snapshot", json!({ "tabId": held_tab.id })).await.unwrap_err().0;
        assert_eq!(snap_err, BROWSER_HELD_TAB_REFUSED);
        let nav_err = call_tool("browser_navigate", json!({ "tabId": held_tab.id, "url": format!("https://{SITE}/whoami") }))
            .await
            .unwrap_err()
            .0;
        assert_eq!(nav_err, BROWSER_HELD_TAB_REFUSED);

        // The person completes sign-in on `/callback?code=...`.
        let callback_url = format!("https://{SITE}/callback?code={ONE_TIME_CODE}");
        bot_browser_service
            .command(
                BOT_WORKSPACE,
                json!({ "action": "navigate", "tabId": held_tab.id, "url": callback_url, "readiness": "load" }),
                BotBrowserCommandContext { source: "user".to_owned(), ..Default::default() },
            )
            .await
            .expect("person navigates callback");

        let status_after_callback: Value =
            serde_json::from_str(&call_tool("browser_status", json!({ "tabId": held_tab.id })).await.expect("status"))
                .expect("status json");
        assert_eq!(status_after_callback.get("url").and_then(Value::as_str), Some(""));
        assert_eq!(status_after_callback.get("title").and_then(Value::as_str), Some(BOT_BROWSER_HELD_TAB_TITLE));

        let gateway_while_held = call_tool("browser", json!({})).await.expect("gateway while held");
        assert!(!gateway_while_held.contains(SITE), "gateway must not leak held site: {gateway_while_held}");

        // The hold's watch reads each page the person opens; without that the tab stays closed.
        live_browser.observe_held_fields(BOT_WORKSPACE, &held_tab.id).expect("the signed-in page is read");

        // 4. I'm signed in: the Bot hears the plan's words, gets its tab back and is signed in there.
        assert_eq!(
            handoffs.answer(BOT, &card.wait_id, &json!({ "outcome": "done" })),
            BotHandoffAnswerOutcome::Answered
        );
        let answer_result = sign_in_task.await.expect("join").expect("sign_in tool result");
        let answer = text_of(&answer_result);
        assert_eq!(answer, sign_in_done_text(&format!("https://{SITE}"), None, BotHandoffTarget::Browser));

        // Wait for async hold release triggered by `handoffs.on_settled`.
        for _ in 0..50 {
            let released = bot_browser_service
                .get_state(BOT_WORKSPACE)
                .tabs
                .iter()
                .find(|t| t.id == held_tab.id)
                .is_some_and(|t| t.held_for_person.is_none());
            if released {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let released = bot_browser_service
            .get_state(BOT_WORKSPACE)
            .tabs
            .iter()
            .find(|t| t.id == held_tab.id)
            .is_some_and(|t| t.held_for_person.is_none());
        assert!(released, "held tab released after Done");

        let _ = call_tool("browser_navigate", json!({ "tabId": held_tab.id, "url": format!("https://{SITE}/whoami") }))
            .await
            .expect("bot navigates whoami");
        let bot_sees =
            call_tool("browser_snapshot", json!({ "tabId": held_tab.id })).await.expect("bot snapshot whoami");
        assert!(bot_sees.contains("cookie: sid=person-session"), "bot sees signed-in cookie: {bot_sees}");
        assert!(!bot_sees.contains("person-password"), "bot never sees password");
        assert_eq!(engine.cookie_list(&format!("bot:{BOT}")), vec!["sid=person-session".to_owned()]);
        assert_eq!(bot_browser_service.get_state(BOT_WORKSPACE).tabs.len(), 1, "sign-in opened exactly one tab");

        // 5. The person's own browser is not signed in by the Bot's sign-in.
        let person_tab = bot_browser_service
            .command(
                PERSON_WORKSPACE,
                json!({ "action": "create", "show": true }),
                BotBrowserCommandContext { source: "user".to_owned(), ..Default::default() },
            )
            .await
            .expect("create person tab")
            .tab_id
            .expect("person tab id");
        bot_browser_service
            .command(
                PERSON_WORKSPACE,
                json!({ "action": "navigate", "tabId": person_tab, "url": format!("https://{SITE}/whoami"), "readiness": "load" }),
                BotBrowserCommandContext { source: "user".to_owned(), ..Default::default() },
            )
            .await
            .expect("person navigates whoami");
        let person_snap = bot_browser_service
            .command(
                PERSON_WORKSPACE,
                json!({ "action": "snapshot", "tabId": person_tab }),
                BotBrowserCommandContext { source: "user".to_owned(), ..Default::default() },
            )
            .await
            .expect("person snapshot");
        let person_text = person_snap.snapshot.map(|s| s.text).unwrap_or_default();
        assert_eq!(person_text.trim(), "cookie: none");
        assert!(engine.cookie_list("default").is_empty(), "person's default profile has no Bot sign-in cookies");

        bot_browser.shutdown();
    });
}
