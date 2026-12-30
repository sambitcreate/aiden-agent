//! port-of: renderer/components/environment-panel-focus.test.tsx
//!
//! The provider's cases over the running app: its own chats, its saved preferences file, and the
//! events its services emit.

use std::path::Path;

use aiden_browser::engine::{BrowserEngine, BrowserEngineError, EnginePageInfo, UserAction};
use aiden_browser::types::{BrowserSnapshot, BrowserTab};
use aiden_chats::NewChat;
use aiden_core::Platform;
use aiden_desktop::app::{AppEvent, UiEvent};
use aiden_desktop::environment_ui::{EnvironmentTab, ReviewSubtab};
use aiden_desktop::notifications::BannerPlace;
use aiden_desktop::subagents_ui::{ENVIRONMENT_SUBAGENTS_PANEL_KEY, SubagentsEvent};
use aiden_desktop::ui_state::RUST_UI_STATE_FILE;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_composer::COMPOSER_INPUT_KEY;
use aiden_shell::host::TopBarToolTab;
use aiden_shell_core::route::Route;
use serde_json::{Value, json};

const TAB: &str = "aiden-agent.environment.tab";
const TABS: &str = "aiden-agent.environment.open-tabs-v1";
const REVIEW: &str = "aiden-agent.environment.review-mode";

fn options() -> Options {
    Options::default().with_workspace("Returning Workspace").with_platform(Platform::MacOs)
}

fn launch(options: Options, chats: &[&str]) -> AppHarness {
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    seed_chats(&mut app, chats);
    app
}

type EngineResult<T> = Result<T, BrowserEngineError>;

/// The packaged engine is not beside a test binary; the panel only needs its pages to exist.
struct BlankPages;

fn blank() -> EnginePageInfo {
    EnginePageInfo {
        url: "about:blank".to_owned(),
        title: "Blank".to_owned(),
        can_go_back: false,
        can_go_forward: false,
    }
}

impl BrowserEngine for BlankPages {
    fn is_running(&self) -> bool {
        true
    }
    fn create_page(&self, _: UserAction, _: &str, _: &str, _: &str, _: Option<&str>) -> EngineResult<EnginePageInfo> {
        Ok(blank())
    }
    fn navigate(&self, _: &str, _: &str) -> EngineResult<EnginePageInfo> {
        Ok(blank())
    }
    fn reload(&self, _: &str, _: bool) -> EngineResult<EnginePageInfo> {
        Ok(blank())
    }
    fn go_back(&self, _: &str) -> EngineResult<EnginePageInfo> {
        Ok(blank())
    }
    fn go_forward(&self, _: &str) -> EngineResult<EnginePageInfo> {
        Ok(blank())
    }
    fn close_page(&self, _: &str) -> EngineResult<()> {
        Ok(())
    }
    fn snapshot(&self, _: &str, _: &BrowserTab, _: bool) -> EngineResult<BrowserSnapshot> {
        Err(BrowserEngineError::CommandFailed("blank pages only".to_owned()))
    }
    fn interact(&self, _: &str, _: &str, _: Value) -> EngineResult<Value> {
        Err(BrowserEngineError::CommandFailed("blank pages only".to_owned()))
    }
}

fn workspace(app: &AppHarness) -> String {
    app.state().active_browser_workspace_id()
}

fn seed_chats(app: &mut AppHarness, ids: &[&str]) {
    let workspace = workspace(app);
    for id in ids {
        app.state()
            .services
            .chats
            .create(NewChat {
                id: Some((*id).to_owned()),
                title: Some((*id).to_owned()),
                workspace_id: Some(workspace.clone()),
                ..Default::default()
            })
            .expect("chat");
    }
    app.h.update(|s, _| {
        s.reload_chats();
        s.sync();
    });
    app.pump();
}

/// `setActiveChat`: a chat, or the new chat on `/`.
fn open(app: &mut AppHarness, chat: Option<&str>) {
    let route = chat.map_or(Route::Home, |id| Route::Chat { chat_id: id.to_owned() });
    app.h.update(|s, _| s.navigate(route));
    app.pump();
}

fn show(app: &mut AppHarness, tab: EnvironmentTab) {
    app.h.update(|s, tx| s.open_environment_tab(tab, tx));
    app.pump();
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).expect("preferences")).expect("JSON")
}

fn ui_state(profile: &Path) -> Value {
    let path = profile.join(RUST_UI_STATE_FILE);
    if path.exists() { read_json(&path) } else { json!({}) }
}

/// A saved preference; `chat` names whose.
fn saved(app: &AppHarness, key: &str, chat: Option<&str>) -> Option<String> {
    let key = chat.map_or_else(|| key.to_owned(), |chat| format!("{key}.{}", owner(&workspace(app), chat)));
    ui_state(&app.paths().user_data).get(&key).and_then(Value::as_str).map(str::to_owned)
}

fn owner(workspace: &str, chat: &str) -> String {
    json!([workspace, chat]).to_string()
}

/// Closes the app, writes `entries` into its saved preferences, and starts it again.
fn relaunch_with(app: AppHarness, entries: Vec<(String, String)>) -> AppHarness {
    let path = app.paths().user_data.join(RUST_UI_STATE_FILE);
    app.relaunch_with(move |_| {
        let mut state = if path.exists() { read_json(&path) } else { json!({}) };
        let fields = state.as_object_mut().expect("object");
        fields.retain(|key, _| !key.starts_with("aiden-agent.environment."));
        fields.extend(entries.into_iter().map(|(key, value)| (key, Value::from(value))));
        std::fs::write(&path, state.to_string()).expect("preferences");
    })
}

fn tab(app: &AppHarness) -> EnvironmentTab {
    aiden_desktop::environment_ui::presented_environment_tab(app.state())
}

fn open_tabs(app: &AppHarness) -> Vec<EnvironmentTab> {
    app.state().environment_ui.open_tabs.clone()
}

/// ts: closing a subagent opened from a run chip puts focus back on that chip
#[test]
fn closing_a_subagent_returns_focus_to_its_chip() {
    let mut app = launch(options(), &[]);
    let child = app.provider.enqueue_streamed_reply("Read the logs").expect("child");
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Audit the logs.".to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: aiden_json::json!({
                    "execution": "foreground",
                    "tasks": [{ "role": "scout", "label": "Audit logs", "task": "Read the logs" }]
                })
                .as_object()
                .expect("object")
                .clone(),
            }],
            final_text: "Logs audited.".to_owned(),
        })
        .expect("scenario");
    app.send_with_button("Audit the logs.");
    child.push("Nothing unusual.");
    child.finish(false);
    app.wait_until("the reply", |a| a.has_text_containing("Logs audited."));
    // The person was typing; the chip is the place to come back to.
    app.h.focus(COMPOSER_INPUT_KEY);
    let chip = app.starting_with("button", "Open Audit logs").expect("the run's chip");
    app.click_starting("button", "Open Audit logs");
    app.wait_until("the Subagents panel", |a| a.h.by_key(ENVIRONMENT_SUBAGENTS_PANEL_KEY).is_some());
    assert_eq!(tab(&app), EnvironmentTab::Subagents);

    app.click_button("Close environment panel");
    assert!(!app.state().environment_ui.tools_open);
    assert_eq!(app.h.focused().as_deref(), Some(chip.key()));
}

/// ts: a background browser reveal restores its own chat without changing the foreground panel
#[test]
fn a_background_browser_reveal_waits_for_its_chat() {
    let mut app = launch(options(), &["first", "second"]);
    open(&mut app, Some("first"));
    show(&mut app, EnvironmentTab::Files);
    let workspace = workspace(&app);
    let browser = std::sync::Arc::clone(&app.state().services.browser);
    browser.set_engine_for_tests(std::sync::Arc::new(BlankPages));
    let page = browser
        .create_tab(UserAction::explicit(), &workspace, None, None, Some("second"), false)
        .expect("page")
        .state
        .tabs[0]
        .id
        .clone();
    browser.emit_show(&workspace, &page, Some("second".to_owned()));
    app.h.update(|s, tx| {
        s.browser_live_tick(tx);
    });
    app.pump();
    assert_eq!(tab(&app), EnvironmentTab::Files);
    assert_eq!(saved(&app, TABS, Some("second")).as_deref(), Some(r#"{"version":1,"tabs":["browser"]}"#));
    open(&mut app, Some("second"));
    assert_eq!(tab(&app), EnvironmentTab::Browser);
    open(&mut app, Some("first"));
    assert_eq!(tab(&app), EnvironmentTab::Files);
    assert!(app.state().environment_ui.tools_open);
}

/// ts: restoring a disabled Device tab falls back to the launcher without inventing a Changes tab
#[test]
fn a_disabled_device_tab_gives_way_to_the_launcher() {
    let app = launch(options().with_env("AIDEN_EXPERIMENTAL_DEVICES", "0"), &["saved-chat"]);
    let owner = owner(&workspace(&app), "saved-chat");
    let mut app = relaunch_with(
        app,
        vec![
            ("aiden-agent.environment.open".to_owned(), "1".to_owned()),
            (format!("{TAB}.{owner}"), "devices".to_owned()),
            (format!("{TABS}.{owner}"), json!({ "version": 1, "tabs": ["devices"] }).to_string()),
        ],
    );
    open(&mut app, Some("saved-chat"));
    assert!(!app.state().devices.devices_enabled());
    assert_eq!(tab(&app), EnvironmentTab::NewTab);
    assert!(app.h.by_key("environment-new-tab-panel").is_some());
    assert_eq!(saved(&app, TAB, Some("saved-chat")).as_deref(), Some("devices"));
}

/// ts: an upgraded installation migrates legacy unsuffixed Environment tabs once into the first chat
#[test]
fn legacy_tabs_move_into_the_first_chat_once() {
    let app = launch(options(), &["first"]);
    let mut app = relaunch_with(
        app,
        vec![
            ("aiden-agent.environment.open".to_owned(), "1".to_owned()),
            (TAB.to_owned(), "files".to_owned()),
            (TABS.to_owned(), json!({ "version": 1, "tabs": ["files", "context"] }).to_string()),
            (REVIEW.to_owned(), "compare".to_owned()),
        ],
    );
    // Launch goes straight to the workspace's latest chat.
    assert_eq!(app.state().open_chat_id(), Some("first"));
    assert_eq!(tab(&app), EnvironmentTab::Files);
    assert_eq!(open_tabs(&app), [EnvironmentTab::Files, EnvironmentTab::Context]);
    assert_eq!(app.state().environment_ui.review_subtab, ReviewSubtab::Compare);
    assert_eq!(saved(&app, TAB, Some("first")).as_deref(), Some("files"));
    assert_eq!(saved(&app, TABS, Some("first")).as_deref(), Some(r#"{"version":1,"tabs":["files","context"]}"#));
    for key in [TAB, TABS, REVIEW] {
        assert_eq!(saved(&app, key, None), None, "{key}");
    }

    // Later chats and the draft start on the launcher.
    seed_chats(&mut app, &["second"]);
    for chat in [Some("second"), None] {
        open(&mut app, chat);
        assert_eq!(tab(&app), EnvironmentTab::NewTab, "{chat:?}");
        assert_eq!(open_tabs(&app), [EnvironmentTab::NewTab], "{chat:?}");
        assert_eq!(app.state().environment_ui.review_subtab, ReviewSubtab::Changes, "{chat:?}");
    }
    for key in [TAB, TABS, REVIEW] {
        assert_eq!(saved(&app, key, None), None, "{key}");
    }

    open(&mut app, Some("first"));
    assert_eq!(tab(&app), EnvironmentTab::Files);
    assert_eq!(open_tabs(&app), [EnvironmentTab::Files, EnvironmentTab::Context]);
    assert_eq!(app.state().environment_ui.review_subtab, ReviewSubtab::Compare);
}

/// ts: leaving a chat for a non-chat surface never writes retired unsuffixed Environment tab keys
#[test]
fn a_page_that_is_not_a_chat_saves_no_tabs() {
    let mut app = launch(options(), &["chat-1"]);
    let retired = |app: &AppHarness| [TAB, TABS, REVIEW].iter().all(|key| saved(app, key, None).is_none());
    assert!(retired(&app));
    open(&mut app, Some("chat-1"));
    show(&mut app, EnvironmentTab::Files);
    app.h.update(|s, tx| {
        s.show_environment_tools(TopBarToolTab::Review, Some(ReviewSubtab::Compare), None, tx);
    });
    app.pump();
    assert!(retired(&app));

    app.h.update(|s, _| s.navigate(Route::NotFound { pathname: "/bots".to_owned() }));
    app.pump();
    assert!(retired(&app));

    open(&mut app, Some("chat-1"));
    assert_eq!(tab(&app), EnvironmentTab::Review);
    assert_eq!(open_tabs(&app), [EnvironmentTab::Files, EnvironmentTab::Review]);
    assert_eq!(app.state().environment_ui.review_subtab, ReviewSubtab::Compare);
    assert!(retired(&app));
}

/// Which of the two heavy views is mounted.
fn heavy_views(app: &AppHarness) -> (bool, bool) {
    (app.h.by_key("environment-browser-panel").is_some(), app.h.by_key("environment-devices-panel").is_some())
}

/// ts: Browser and Devices lazy loaders stay dormant for a returning workspace until explicitly activated
#[test]
fn browser_and_devices_stay_dormant_until_opened() {
    let mut app = launch(options().with_env("AIDEN_EXPERIMENTAL_DEVICES", "1"), &[]);
    assert!(app.state().devices.devices_enabled());
    assert!(!app.state().environment_ui.tools_open);
    assert_eq!(heavy_views(&app), (false, false));
    show(&mut app, EnvironmentTab::NewTab);
    assert!(app.state().environment_ui.tools_open);
    assert_eq!(tab(&app), EnvironmentTab::NewTab);
    assert_eq!(heavy_views(&app), (false, false));
    assert!(!app.state().services.browser.engine().is_running(), "no browser engine for a launcher");

    show(&mut app, EnvironmentTab::Browser);
    assert_eq!(heavy_views(&app), (true, false));
    show(&mut app, EnvironmentTab::Devices);
    assert_eq!(heavy_views(&app), (false, true));
}

/// ts: browser show and device reveal notifications activate dormant lazy loaders directly
#[test]
fn a_shown_page_and_a_revealed_device_open_their_views() {
    let mut app = launch(options().with_env("AIDEN_EXPERIMENTAL_DEVICES", "1"), &["chat-1"]);
    open(&mut app, Some("chat-1"));
    assert_eq!(heavy_views(&app), (false, false));
    let workspace = workspace(&app);
    let browser = std::sync::Arc::clone(&app.state().services.browser);
    browser.set_engine_for_tests(std::sync::Arc::new(BlankPages));
    let page = browser
        .create_tab(UserAction::explicit(), &workspace, None, None, Some("chat-1"), false)
        .expect("page")
        .state
        .tabs[0]
        .id
        .clone();
    browser.emit_show(&workspace, &page, None);
    app.h.update(|s, tx| {
        s.browser_live_tick(tx);
    });
    app.pump();
    assert_eq!(heavy_views(&app), (true, false));

    app.h.update(|s, tx| {
        s.devices.ui.workspace.set_auto_float(false);
        s.on_device_reveal("chat-1", Some(("local".to_owned(), "sim-1".to_owned())), tx);
    });
    app.pump();
    assert_eq!(heavy_views(&app), (false, true));
}

fn background_run(workspace: &str) -> SubagentsEvent {
    let snapshot = serde_json::from_value(json!({
        "version": 2, "runId": "run-bg-b", "groupId": "group-b", "generationId": "gen-b", "childId": "child-b",
        "chatId": "chat-b", "workspaceId": workspace, "depth": 1, "execution": "background", "context": "fresh",
        "authorityRevision": 1, "revision": 2, "role": "scout", "label": "Audit logs",
        "taskPreview": "Audit logs in background", "state": "needs_attention", "activity": "Waiting for approval",
        "startedAt": 1_000, "updatedAt": 2_000, "modelId": "gpt-test", "turns": 1, "tools": 1, "tokens": 100,
        "warnings": []
    }))
    .expect("snapshot");
    SubagentsEvent::Snapshot {
        chat_id: "chat-b".to_owned(),
        snapshot: aiden_subagents::wire::SubagentRunSnapshot::V2(snapshot),
    }
}

/// ts: cross-chat openSubagentForChat survives releaseSubagents, changedOwner, and async subagents:list hydration
#[test]
fn a_notified_run_opens_in_its_chat_once_it_is_known() {
    let mut app = launch(options(), &["chat-a", "chat-b", "chat-c", "chat-d"]);
    open(&mut app, Some("chat-a"));
    // The notification names a run of a chat that is not in front and has no saved runs read yet.
    let link = BannerPlace::Helper { chat_id: "chat-b".to_owned(), run_id: "run-bg-b".to_owned() };
    app.h.update(|s, tx| s.apply_event(UiEvent::App(AppEvent::BannerClicked(link)), tx));
    app.pump();
    assert_eq!(app.state().open_chat_id(), Some("chat-b"));
    assert!(app.state().environment_ui.tools_open);
    assert_eq!(tab(&app), EnvironmentTab::Subagents);
    assert!(!app.has_text_containing("Audit logs"));

    let run = background_run(&workspace(&app));
    app.h.update(|s, tx| s.apply_event(UiEvent::App(AppEvent::Subagents(run)), tx));
    app.pump();
    assert_eq!(app.state().subagents_ui.selected_run_id.as_deref(), Some("run-bg-b"));
    assert!(app.has_text_containing("Audit logs"), "the run's detail shows once it is known");

    // A link for a chat the person does not go to is dropped.
    app.h.update(|s, _| {
        s.subagents_ui.pending_link = Some(("chat-d".to_owned(), "run-bg-d".to_owned()));
        s.navigate(Route::Chat { chat_id: "chat-c".to_owned() });
    });
    app.pump();
    assert_eq!(app.state().subagents_ui.selected_run_id, None);
    open(&mut app, Some("chat-d"));
    assert_eq!(app.state().subagents_ui.selected_run_id, None);
}
