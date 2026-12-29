//! Real production [`BotBrowserService`] adapter over `aiden-browser` (`BrowserToolPort`).
//!
//! A host must attach the running browser with [`AidenBrowserBotService::with_live_browser`]: state,
//! approval targets, holds and tab clean-up then come from the pages themselves. Without it the
//! adapter only knows the last state a command returned, which is not enough to re-check an
//! approval against.
//!
//! Tracks live document ownership, per-tab person holds (with `bot_visible_browser_state`
//! redaction), live approval targets, `before_effect` revalidation, DOM field probes, and
//! Bot-deletion tab cleanup without any test-only stand-ins.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_browser::bot_workspaces::{
    bot_id_for_browser_workspace, browser_workspaces_of_bot, forget_bot_browser_workspace,
};
use aiden_browser::core_helpers::{BrowserActionCheck, BrowserActionSource};
use aiden_browser::credential_boundary::BROWSER_HELD_TAB_REFUSED;
use aiden_browser::engine::BrowserService;
use aiden_browser::policies::BrowserApprovalTarget;
use aiden_browser::tools::{BrowserAbortSignal, BrowserToolCommandResult, BrowserToolPort};
use aiden_browser::types::{
    BrowserAgentAccessOverride, BrowserDefaults, BrowserHeldForPerson, BrowserHoldReason, BrowserState, BrowserTab,
};
use async_trait::async_trait;
use serde_json::{Value, json};

use crate::bot_browser_tools::bot_visible_browser_state;
use crate::bot_browser_types::{
    BotBrowserCommandContext, BotBrowserOwner, BotBrowserService, BrowserFieldProbe, BrowserProbeTarget,
};

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `runCommand`'s cases that run before the held-tab check: they do not read or drive a tab.
const TABLESS_ACTIONS: [&str; 5] = ["state", "create", "open_file", "open_link", "presentation_intent"];

/// Factory returning the underlying `aiden-browser` [`BrowserToolPort`] for a workspace id.
pub type WorkspaceBrowserPortFactory = Arc<dyn Fn(&str) -> Arc<dyn BrowserToolPort> + Send + Sync>;

/// Optional callback invoked when closing all tabs belonging to a deleted Bot.
pub type CloseBotTabsHook = Arc<dyn Fn(&str, &[String]) + Send + Sync>;

#[derive(Default)]
struct WorkspaceMeta {
    owner: Option<BotBrowserOwner>,
    /// `hold_id -> (tab_id, reason)`.
    holds: HashMap<String, (String, BrowserHoldReason)>,
    last_state: Option<BrowserState>,
}

fn empty_browser_state(workspace_id: &str) -> BrowserState {
    BrowserState {
        workspace_id: workspace_id.to_owned(),
        revision: 0,
        tabs: Vec::new(),
        active_tab_id: None,
        selected_tab_id_by_chat: None,
        profiles: Vec::new(),
        defaults: BrowserDefaults::default(),
        agent_access_override: BrowserAgentAccessOverride::Inherit,
        agent_access_allowed: true,
        history: Vec::new(),
        servers: Vec::new(),
    }
}

/// Production [`BotBrowserService`] backed by `aiden-browser`'s [`BrowserToolPort`].
pub struct AidenBrowserBotService {
    port_for_workspace: WorkspaceBrowserPortFactory,
    person_port: Option<WorkspaceBrowserPortFactory>,
    close_tabs_hook: Option<CloseBotTabsHook>,
    live: Option<Arc<BrowserService>>,
    missing_targets: AtomicU64,
    workspaces: Mutex<HashMap<String, WorkspaceMeta>>,
}

impl AidenBrowserBotService {
    /// Create a production Bot browser service backed by `port_for_workspace`.
    pub fn new(port_for_workspace: WorkspaceBrowserPortFactory) -> Self {
        Self {
            port_for_workspace,
            person_port: None,
            close_tabs_hook: None,
            live: None,
            missing_targets: AtomicU64::new(0),
            workspaces: Mutex::new(HashMap::new()),
        }
    }

    /// Read state, approval targets and holds from the running browser, not from the last result.
    pub fn with_live_browser(mut self, browser: Arc<BrowserService>) -> Self {
        self.live = Some(browser);
        self
    }

    /// The port the person's own commands (`source: "user"`) run through. The Bot's port refuses a
    /// tab the person holds; theirs doesn't.
    pub fn with_person_port(mut self, port: WorkspaceBrowserPortFactory) -> Self {
        self.person_port = Some(port);
        self
    }

    /// A target no approval can match, not even another missing one.
    fn missing_target(&self, workspace_id: &str) -> BrowserApprovalTarget {
        BrowserApprovalTarget {
            workspace_id: workspace_id.to_owned(),
            tab_id: String::new(),
            url: String::new(),
            document_revision: format!("missing:{}", self.missing_targets.fetch_add(1, Ordering::Relaxed)),
            control_revision: 0,
        }
    }

    /// Whether the person holds the tab `command` would read or drive.
    fn targets_held_tab(&self, workspace_id: &str, command: &Value) -> bool {
        if command.get("action").and_then(Value::as_str).is_some_and(|action| TABLESS_ACTIONS.contains(&action)) {
            return false;
        }
        let state = self.get_state(workspace_id);
        Self::target_tab(&state, command.get("tabId").and_then(Value::as_str))
            .is_some_and(|tab| tab.held_for_person.is_some())
    }

    /// Attach a callback invoked when [`BotBrowserService::close_bot_tabs`] closes a Bot's workspaces.
    pub fn with_close_tabs_hook(mut self, hook: CloseBotTabsHook) -> Self {
        self.close_tabs_hook = Some(hook);
        self
    }

    /// Update the cached [`BrowserState`] for `workspace_id` (for synchronous `get_state` /
    /// `get_approval_target` reads between async commands).
    pub fn update_cached_state(&self, workspace_id: &str, state: BrowserState) {
        let mut map = lock(&self.workspaces);
        map.entry(workspace_id.to_owned()).or_default().last_state = Some(state);
    }

    fn apply_holds(workspace_id: &str, mut state: BrowserState, map: &HashMap<String, WorkspaceMeta>) -> BrowserState {
        let Some(meta) = map.get(workspace_id) else {
            return state;
        };
        if meta.holds.is_empty() {
            return state;
        }
        for tab in &mut state.tabs {
            if let Some((_, reason)) = meta.holds.values().find(|(tab_id, _)| tab_id == &tab.id) {
                tab.held_for_person = Some(BrowserHeldForPerson { reason: *reason });
            }
        }
        state
    }

    fn target_tab<'a>(state: &'a BrowserState, tab_id: Option<&str>) -> Option<&'a BrowserTab> {
        if let Some(id) = tab_id {
            state.tabs.iter().find(|tab| tab.id == id)
        } else if let Some(active) = state.active_tab_id.as_deref() {
            state.tabs.iter().find(|tab| tab.id == active)
        } else {
            state.tabs.first()
        }
    }
}

#[async_trait]
impl BotBrowserService for AidenBrowserBotService {
    fn get_state(&self, workspace_id: &str) -> BrowserState {
        if let Some(live) = &self.live {
            live.fold_pages(workspace_id);
            return live.get_state(workspace_id);
        }
        let map = lock(&self.workspaces);
        let base = map
            .get(workspace_id)
            .and_then(|meta| meta.last_state.clone())
            .unwrap_or_else(|| empty_browser_state(workspace_id));
        Self::apply_holds(workspace_id, base, &map)
    }

    fn get_bot_state(&self, workspace_id: &str) -> BrowserState {
        if let Some(live) = &self.live {
            live.fold_pages(workspace_id);
            return live.get_bot_state(workspace_id);
        }
        bot_visible_browser_state(self.get_state(workspace_id))
    }

    async fn command(
        &self,
        workspace_id: &str,
        command: Value,
        context: BotBrowserCommandContext,
    ) -> Result<BrowserToolCommandResult, String> {
        // While the person uses a held tab the agent can't read or drive it, snapshots included.
        if context.source != "user" && self.targets_held_tab(workspace_id, &command) {
            return Err(BROWSER_HELD_TAB_REFUSED.to_owned());
        }
        if let Some(live) = &self.live {
            // A Bot's browser runs an agent's command only behind the credential boundary.
            let source = if context.source == "user" { BrowserActionSource::User } else { BrowserActionSource::Agent };
            live.check_bot_command(workspace_id, &command, source, context.credential_boundary)?;
        }
        let signal = context.signal.unwrap_or_default();
        if signal.is_aborted() {
            return Err(signal.reason().unwrap_or_else(|| "Aborted".to_owned()));
        }
        let port = match &self.person_port {
            Some(person) if context.source == "user" => person(workspace_id),
            _ => (self.port_for_workspace)(workspace_id),
        };
        let call_id = format!("bot-browser-{workspace_id}");
        let result = match context.before_effect {
            // The port asks again right before the page changes: an action may wait for its turn and
            // for its target, and the page may move meanwhile.
            Some(before_effect) => {
                let check: BrowserActionCheck = Arc::new(move || before_effect().map_err(|error| error.to_string()));
                check()?;
                port.allowed_command(command, &signal, &call_id, check).await?
            }
            None => port.command(command, &signal, &call_id).await?,
        };
        self.update_cached_state(workspace_id, result.state.clone());
        Ok(result)
    }

    fn get_approval_target(&self, workspace_id: &str, tab_id: Option<&str>) -> BrowserApprovalTarget {
        if let Some(live) = &self.live {
            // `getApprovalTarget` throws without a live window, tab or selection.
            return self
                .has_owner(workspace_id)
                .then(|| live.approval_target(workspace_id, tab_id, None).ok())
                .flatten()
                .unwrap_or_else(|| self.missing_target(workspace_id));
        }
        let state = self.get_state(workspace_id);
        let Some(tab) = Self::target_tab(&state, tab_id) else {
            return self.missing_target(workspace_id);
        };
        BrowserApprovalTarget {
            workspace_id: workspace_id.to_owned(),
            tab_id: tab.id.clone(),
            url: tab.url.clone(),
            document_revision: format!("{}:{}", tab.id, state.revision),
            control_revision: state.revision,
        }
    }

    fn has_owner(&self, workspace_id: &str) -> bool {
        let map = lock(&self.workspaces);
        map.get(workspace_id).and_then(|meta| meta.owner.as_ref()).is_some_and(|owner| !(owner.is_destroyed)())
    }

    fn transfer_owner(&self, workspace_id: &str, owner: BotBrowserOwner) {
        // Only a Bot's browser moves between windows, and only to one that is still open.
        if bot_id_for_browser_workspace(workspace_id).is_none() || (owner.is_destroyed)() {
            return;
        }
        let mut map = lock(&self.workspaces);
        map.entry(workspace_id.to_owned()).or_default().owner = Some(owner);
    }

    async fn probe_agent_target(
        &self,
        workspace_id: &str,
        tab_id: &str,
        target: BrowserProbeTarget,
    ) -> Result<Option<BrowserFieldProbe>, String> {
        if let Some(live) = &self.live {
            let (live, workspace, tab) = (Arc::clone(live), workspace_id.to_owned(), tab_id.to_owned());
            let target = serde_json::to_value(&target).map_err(|error| error.to_string())?;
            let probe = tokio::task::spawn_blocking(move || live.probe_agent_target_value(&workspace, &tab, &target))
                .await
                .map_err(|error| error.to_string())??;
            return probe.map(serde_json::from_value).transpose().map_err(|error| error.to_string());
        }
        let port = (self.port_for_workspace)(workspace_id);
        let cmd = json!({
            "action": "probe_agent_target",
            "tabId": tab_id,
            "target": target,
        });
        let signal = BrowserAbortSignal::new();
        let res = port.command(cmd, &signal, "bot-browser-probe").await?;
        let Some(raw) = res.value else {
            return Ok(None);
        };
        if raw.is_null() {
            return Ok(None);
        }
        serde_json::from_value(raw).map(Some).map_err(|error| error.to_string())
    }

    fn close_bot_tabs(&self, bot_id: &str) {
        let workspaces = browser_workspaces_of_bot(bot_id);
        {
            let mut map = lock(&self.workspaces);
            for ws in &workspaces {
                map.remove(ws);
            }
        }
        if let Some(live) = &self.live {
            live.close_bot_tabs(bot_id);
        }
        if let Some(hook) = &self.close_tabs_hook {
            hook(bot_id, &workspaces);
        }
        forget_bot_browser_workspace(bot_id);
    }

    fn hold(&self, workspace_id: &str, tab_id: &str, hold_id: &str, reason: BrowserHoldReason, show: bool) {
        if hold_id.is_empty() || bot_id_for_browser_workspace(workspace_id).is_none() {
            return;
        }
        {
            let mut map = lock(&self.workspaces);
            let holds = &mut map.entry(workspace_id.to_owned()).or_default().holds;
            // A tab has one hold: the newest replaces the one before it.
            holds.retain(|_, (held, _)| held != tab_id);
            holds.insert(hold_id.to_owned(), (tab_id.to_owned(), reason));
        }
        let Some(live) = &self.live else { return };
        // The watch reads every page the person opens, so nothing they typed is readable after.
        if let Err(error) = live.hold_and_watch(workspace_id, tab_id, hold_id, reason, show) {
            eprintln!("[bots] A browser tab could not be held for the person: {error}");
        }
    }

    fn release(&self, workspace_id: &str, hold_id: &str) {
        let released = lock(&self.workspaces).get_mut(workspace_id).and_then(|meta| meta.holds.remove(hold_id));
        if let (Some(_), Some(live)) = (released, &self.live) {
            live.release(workspace_id, hold_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    use aiden_browser::bot_workspaces::register_bot_browser_workspace;
    use aiden_browser::engine::{BrowserEngine, BrowserEngineError, EnginePageInfo, UserAction};
    use aiden_browser::types::{BrowserAppearance, BrowserSnapshot, BrowserTab, BrowserViewport};

    use super::*;
    use crate::bot_browser_tools::BOT_BROWSER_HELD_TAB_TITLE;
    use crate::error::BotError;

    struct FakePort {
        state: Mutex<BrowserState>,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl BrowserToolPort for FakePort {
        async fn get_state(&self) -> Result<BrowserState, String> {
            Ok(self.state.lock().unwrap().clone())
        }

        async fn command(
            &self,
            command: Value,
            _signal: &BrowserAbortSignal,
            _call_id: &str,
        ) -> Result<BrowserToolCommandResult, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let st = self.state.lock().unwrap().clone();
            if command.get("action").and_then(Value::as_str) == Some("probe_agent_target") {
                return Ok(BrowserToolCommandResult {
                    state: st,
                    tab_id: Some("tab-1".to_owned()),
                    value: Some(json!({ "tag": "input", "type": "password" })),
                    snapshot: None,
                    recording: None,
                });
            }
            Ok(BrowserToolCommandResult::state(st))
        }
    }

    fn sample_state(ws: &str) -> BrowserState {
        let mut state = empty_browser_state(ws);
        state.revision = 7;
        state.active_tab_id = Some("tab-1".to_owned());
        state.tabs.push(BrowserTab {
            presentation_chat_id: None,
            selected_in_chat: None,
            id: "tab-1".to_owned(),
            workspace_id: ws.to_owned(),
            profile_id: "default".to_owned(),
            url: "https://example.com/secret".to_owned(),
            title: "Secret Page".to_owned(),
            favicon: Some("data:image/png;base64,AA==".to_owned()),
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            error: None,
            crashed: false,
            audible: false,
            muted: false,
            viewport: BrowserViewport::default(),
            appearance: BrowserAppearance::System,
            zoom: 1.0,
            recording: false,
            grabbing: None,
            agent_controlling: false,
            floating: false,
            picture_in_picture: None,
            visible: Some(true),
            held_for_person: None,
        });
        state
    }

    #[tokio::test]
    async fn production_browser_service_handles_holds_owner_before_effect_probe_and_close() {
        let ws = "bot-ws-test-1";
        let port = Arc::new(FakePort { state: Mutex::new(sample_state(ws)), calls: AtomicUsize::new(0) });
        let port_c = Arc::clone(&port);
        let closed = Arc::new(Mutex::new(Vec::<String>::new()));
        let closed_c = Arc::clone(&closed);
        let svc = AidenBrowserBotService::new(Arc::new(move |_| Arc::clone(&port_c) as Arc<dyn BrowserToolPort>))
            .with_close_tabs_hook(Arc::new(move |_bot, wss| {
                closed_c.lock().unwrap().extend(wss.iter().cloned());
            }));
        svc.update_cached_state(ws, sample_state(ws));
        // Only a Bot's workspace can be owned or held.
        svc.hold(ws, "tab-1", "hold-0", BrowserHoldReason::SignIn, true);
        assert_eq!(svc.get_bot_state(ws).tabs[0].title, "Secret Page");
        register_bot_browser_workspace(ws, "bot-browser-test").unwrap();

        // Ownership respects is_destroyed.
        assert!(!svc.has_owner(ws));
        let destroyed = Arc::new(AtomicBool::new(false));
        let destroyed_c = Arc::clone(&destroyed);
        svc.transfer_owner(
            ws,
            BotBrowserOwner {
                id: 1,
                document_id: "doc-1".to_owned(),
                is_destroyed: Arc::new(move || destroyed_c.load(Ordering::SeqCst)),
            },
        );
        assert!(svc.has_owner(ws));
        destroyed.store(true, Ordering::SeqCst);
        assert!(!svc.has_owner(ws));

        // Hold redacts URL/title in get_bot_state and releases cleanly.
        svc.hold(ws, "tab-1", "hold-1", BrowserHoldReason::SignIn, true);
        let bot_state = svc.get_bot_state(ws);
        assert_eq!(bot_state.tabs[0].title, BOT_BROWSER_HELD_TAB_TITLE);
        assert_eq!(bot_state.tabs[0].url, "");
        // The Bot cannot read the held tab, named or not; nothing reaches the browser.
        for command in [json!({ "action": "snapshot", "tabId": "tab-1" }), json!({ "action": "snapshot" })] {
            let context = BotBrowserCommandContext { source: "agent".to_owned(), ..Default::default() };
            assert_eq!(svc.command(ws, command, context).await.unwrap_err(), BROWSER_HELD_TAB_REFUSED);
        }
        assert_eq!(port.calls.load(Ordering::SeqCst), 0);
        svc.release(ws, "hold-1");
        assert_eq!(svc.get_bot_state(ws).tabs[0].title, "Secret Page");

        // Approval target reflects live tab and revision.
        let target = svc.get_approval_target(ws, None);
        assert_eq!(target.tab_id, "tab-1");
        assert_eq!(target.url, "https://example.com/secret");
        assert_eq!(target.control_revision, 7);

        // before_effect refusal blocks port.command.
        let err = svc
            .command(
                ws,
                json!({ "action": "click" }),
                BotBrowserCommandContext {
                    before_effect: Some(Arc::new(|| Err(BotError::new("revalidation failed")))),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(err.contains("revalidation failed"));
        assert_eq!(port.calls.load(Ordering::SeqCst), 0);

        // probe_agent_target parses BrowserFieldProbe.
        let probe = svc.probe_agent_target(ws, "tab-1", BrowserProbeTarget::default()).await.unwrap().unwrap();
        assert_eq!(probe.tag.as_deref(), Some("input"));
        assert_eq!(probe.input_type.as_deref(), Some("password"));

        // close_bot_tabs cleans up registered workspace.
        svc.close_bot_tabs("bot-browser-test");
        assert_eq!(*closed.lock().unwrap(), vec![ws.to_owned()]);
    }

    /// A page that opens instantly; nothing is launched.
    struct InstantEngine;

    fn page(url: &str) -> EnginePageInfo {
        EnginePageInfo { url: url.to_owned(), title: "Page".to_owned(), can_go_back: false, can_go_forward: false }
    }

    impl BrowserEngine for InstantEngine {
        fn is_running(&self) -> bool {
            true
        }
        fn create_page(
            &self,
            _: UserAction,
            _: &str,
            _: &str,
            _: &str,
            url: Option<&str>,
        ) -> Result<EnginePageInfo, BrowserEngineError> {
            Ok(page(url.unwrap_or("about:blank")))
        }
        fn navigate(&self, _: &str, url: &str) -> Result<EnginePageInfo, BrowserEngineError> {
            Ok(page(url))
        }
        fn reload(&self, _: &str, _: bool) -> Result<EnginePageInfo, BrowserEngineError> {
            Ok(page("about:blank"))
        }
        fn go_back(&self, _: &str) -> Result<EnginePageInfo, BrowserEngineError> {
            Ok(page("about:blank"))
        }
        fn go_forward(&self, _: &str) -> Result<EnginePageInfo, BrowserEngineError> {
            Ok(page("about:blank"))
        }
        fn close_page(&self, _: &str) -> Result<(), BrowserEngineError> {
            Ok(())
        }
        fn snapshot(&self, _: &str, _: &BrowserTab, _: bool) -> Result<BrowserSnapshot, BrowserEngineError> {
            Err(BrowserEngineError::CommandFailed("unused".to_owned()))
        }
        fn interact(&self, _: &str, _: &str, _: Value) -> Result<Value, BrowserEngineError> {
            Ok(Value::Null)
        }
    }

    #[test]
    fn live_browser_holds_approvals_and_cleanup_follow_the_real_tab() {
        let ws = "bot-ws-live";
        register_bot_browser_workspace(ws, "bot-live").unwrap();
        let live = Arc::new(BrowserService::new(Arc::new(InstantEngine)));
        let opened = live
            .create_tab(UserAction::explicit(), ws, Some("https://example.com/a"), None, None, true)
            .expect("the tab opens");
        let tab = opened.tab_id.expect("a tab id");
        let port = Arc::new(FakePort { state: Mutex::new(sample_state(ws)), calls: AtomicUsize::new(0) });
        let svc = AidenBrowserBotService::new(Arc::new(move |_| Arc::clone(&port) as Arc<dyn BrowserToolPort>))
            .with_live_browser(Arc::clone(&live));

        // No window owns the browser: nothing can be approved, and two misses never match.
        assert_ne!(svc.get_approval_target(ws, Some(&tab)), svc.get_approval_target(ws, Some(&tab)));
        svc.transfer_owner(ws, BotBrowserOwner::new(1, "doc-1"));
        let approved = svc.get_approval_target(ws, Some(&tab));
        assert_eq!(approved.url, "https://example.com/a");
        assert_eq!(approved, svc.get_approval_target(ws, Some(&tab)));

        // The page moves without a Bot command: the approval is stale.
        live.navigate_tab(ws, &tab, "https://example.com/b").expect("navigates");
        let moved = svc.get_approval_target(ws, Some(&tab));
        assert_eq!(moved.url, "https://example.com/b");
        assert_ne!(moved.document_revision, approved.document_revision);

        // A hold reaches the real tab; holding and releasing both stop what was approved.
        svc.hold(ws, &tab, "first", BrowserHoldReason::SignIn, false);
        svc.hold(ws, &tab, "second", BrowserHoldReason::Takeover, false);
        assert!(live.is_tab_held_for_person(ws, &tab));
        svc.release(ws, "first");
        assert!(live.is_tab_held_for_person(ws, &tab), "a replaced hold frees nothing");
        let held = svc.get_approval_target(ws, Some(&tab)).control_revision;
        assert!(held > moved.control_revision);
        svc.release(ws, "second");
        assert!(!live.is_tab_held_for_person(ws, &tab));
        assert!(svc.get_approval_target(ws, Some(&tab)).control_revision > held);

        svc.close_bot_tabs("bot-live");
        assert!(live.get_state(ws).tabs.is_empty());
        assert!(!svc.has_owner(ws));
    }

    #[tokio::test]
    async fn the_running_browser_refuses_what_the_credential_boundary_refuses() {
        let ws = "bot-ws-boundary";
        register_bot_browser_workspace(ws, "bot-boundary").unwrap();
        let live = Arc::new(BrowserService::new(Arc::new(InstantEngine)));
        let opened = live
            .create_tab(UserAction::explicit(), ws, Some("https://example.com/a"), None, None, true)
            .expect("the tab opens");
        let tab = opened.tab_id.expect("a tab id");
        let port = Arc::new(FakePort { state: Mutex::new(sample_state(ws)), calls: AtomicUsize::new(0) });
        let port_c = Arc::clone(&port);
        let svc = AidenBrowserBotService::new(Arc::new(move |_| Arc::clone(&port_c) as Arc<dyn BrowserToolPort>))
            .with_live_browser(Arc::clone(&live));
        let agent = |credential_boundary| BotBrowserCommandContext {
            source: "agent".to_owned(),
            credential_boundary,
            ..Default::default()
        };

        // No boundary, no Bot browser; with it, page scripts are refused.
        let snapshot = json!({ "action": "snapshot", "tabId": tab });
        let refused = svc.command(ws, snapshot.clone(), agent(false)).await.unwrap_err();
        assert_eq!(refused, aiden_browser::engine::BROWSER_BELONGS_TO_BOT);
        let script = json!({ "action": "evaluate", "tabId": tab, "expression": "1" });
        let refused = svc.command(ws, script, agent(true)).await.unwrap_err();
        assert_eq!(refused, aiden_browser::engine::BROWSER_BOUNDARY_ACTION_REFUSED);
        assert_eq!(port.calls.load(Ordering::SeqCst), 0, "nothing refused reaches the page");
        svc.command(ws, snapshot.clone(), agent(true)).await.expect("a boundary snapshot runs");

        // This engine answers no field scan, so a tab the person used stays closed afterwards.
        svc.hold(ws, &tab, "sign-in", BrowserHoldReason::SignIn, false);
        svc.release(ws, "sign-in");
        assert!(!live.is_tab_held_for_person(ws, &tab));
        let refused = svc.command(ws, snapshot, agent(true)).await.unwrap_err();
        assert_eq!(refused, aiden_browser::engine::HELD_FIELDS_UNOBSERVED);
        let state = svc.get_bot_state(ws);
        assert_eq!(state.tabs[0].title, aiden_browser::engine::BROWSER_HELD_FIELDS_UNAVAILABLE_TITLE);
        assert_eq!(state.tabs[0].url, "");
        svc.probe_agent_target(ws, &tab, BrowserProbeTarget::default()).await.unwrap_err();
        svc.close_bot_tabs("bot-boundary");
    }
}
