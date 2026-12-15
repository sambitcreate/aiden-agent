//! Real production [`BotBrowserService`] adapter over `aiden-browser` (`BrowserToolPort`).
//!
//! Tracks live document ownership, per-tab person holds (with `bot_visible_browser_state`
//! redaction), live approval targets, `before_effect` revalidation, DOM field probes, and
//! Bot-deletion tab cleanup without any test-only stand-ins.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_browser::bot_workspaces::{browser_workspaces_of_bot, forget_bot_browser_workspace};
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
    close_tabs_hook: Option<CloseBotTabsHook>,
    workspaces: Mutex<HashMap<String, WorkspaceMeta>>,
}

impl AidenBrowserBotService {
    /// Create a production Bot browser service backed by `port_for_workspace`.
    pub fn new(port_for_workspace: WorkspaceBrowserPortFactory) -> Self {
        Self { port_for_workspace, close_tabs_hook: None, workspaces: Mutex::new(HashMap::new()) }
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
        let map = lock(&self.workspaces);
        let base = map
            .get(workspace_id)
            .and_then(|meta| meta.last_state.clone())
            .unwrap_or_else(|| empty_browser_state(workspace_id));
        Self::apply_holds(workspace_id, base, &map)
    }

    fn get_bot_state(&self, workspace_id: &str) -> BrowserState {
        bot_visible_browser_state(self.get_state(workspace_id))
    }

    async fn command(
        &self,
        workspace_id: &str,
        command: Value,
        context: BotBrowserCommandContext,
    ) -> Result<BrowserToolCommandResult, String> {
        if let Some(before_effect) = &context.before_effect {
            before_effect().map_err(|error| error.to_string())?;
        }
        let signal = context.signal.unwrap_or_default();
        if signal.is_aborted() {
            return Err(signal.reason().unwrap_or_else(|| "Aborted".to_owned()));
        }
        let port = (self.port_for_workspace)(workspace_id);
        let call_id = format!("bot-browser-{workspace_id}");
        let result = port.command(command, &signal, &call_id).await?;
        self.update_cached_state(workspace_id, result.state.clone());
        Ok(result)
    }

    fn get_approval_target(&self, workspace_id: &str, tab_id: Option<&str>) -> BrowserApprovalTarget {
        let state = self.get_state(workspace_id);
        let tab = Self::target_tab(&state, tab_id);
        BrowserApprovalTarget {
            workspace_id: workspace_id.to_owned(),
            tab_id: tab.map(|t| t.id.clone()).unwrap_or_default(),
            url: tab.map(|t| t.url.clone()).unwrap_or_default(),
            document_revision: tab.map(|t| format!("{}:{}", t.id, state.revision)).unwrap_or_default(),
            control_revision: state.revision,
        }
    }

    fn has_owner(&self, workspace_id: &str) -> bool {
        let map = lock(&self.workspaces);
        map.get(workspace_id).and_then(|meta| meta.owner.as_ref()).is_some_and(|owner| !(owner.is_destroyed)())
    }

    fn transfer_owner(&self, workspace_id: &str, owner: BotBrowserOwner) {
        let mut map = lock(&self.workspaces);
        map.entry(workspace_id.to_owned()).or_default().owner = Some(owner);
    }

    async fn probe_agent_target(
        &self,
        workspace_id: &str,
        tab_id: &str,
        target: BrowserProbeTarget,
    ) -> Result<Option<BrowserFieldProbe>, String> {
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
        if let Some(hook) = &self.close_tabs_hook {
            hook(bot_id, &workspaces);
        }
        forget_bot_browser_workspace(bot_id);
    }

    fn hold(&self, workspace_id: &str, tab_id: &str, hold_id: &str, reason: BrowserHoldReason, _show: bool) {
        let mut map = lock(&self.workspaces);
        map.entry(workspace_id.to_owned()).or_default().holds.insert(hold_id.to_owned(), (tab_id.to_owned(), reason));
    }

    fn release(&self, workspace_id: &str, hold_id: &str) {
        let mut map = lock(&self.workspaces);
        if let Some(meta) = map.get_mut(workspace_id) {
            meta.holds.remove(hold_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use aiden_browser::bot_workspaces::register_bot_browser_workspace;
    use aiden_browser::types::{BrowserAppearance, BrowserTab, BrowserViewport};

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
        register_bot_browser_workspace(ws, "bot-browser-test").unwrap();
        svc.close_bot_tabs("bot-browser-test");
        assert_eq!(*closed.lock().unwrap(), vec![ws.to_owned()]);
    }
}
