use super::*;
use crate::link_routing::BrowserLinkOpening;
use crate::types::BrowserAgentAccess;

/// An engine whose pages commit whatever the history step names, so the service's tab
/// bookkeeping can be checked without a renderer.
struct ScriptedEngine;

fn page(url: &str, back: bool, forward: bool) -> EnginePageInfo {
    EnginePageInfo { url: url.to_owned(), title: String::new(), can_go_back: back, can_go_forward: forward }
}

impl BrowserEngine for ScriptedEngine {
    fn is_running(&self) -> bool {
        true
    }
    fn create_page(
        &self,
        _action: UserAction,
        _workspace_id: &str,
        _tab_id: &str,
        _profile_id: &str,
        url: Option<&str>,
    ) -> Result<EnginePageInfo, BrowserEngineError> {
        Ok(page(url.unwrap_or("about:blank"), false, false))
    }
    fn navigate(&self, _tab_id: &str, url: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        Ok(page(url, true, false))
    }
    fn reload(&self, _tab_id: &str, ignore_cache: bool) -> Result<EnginePageInfo, BrowserEngineError> {
        Ok(page(if ignore_cache { "http://127.0.0.1/hard" } else { "http://127.0.0.1/soft" }, true, false))
    }
    fn go_back(&self, _tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        Ok(page("http://127.0.0.1/a", false, true))
    }
    fn go_forward(&self, _tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        Err(BrowserEngineError::CommandFailed("no forward entry".to_owned()))
    }
    fn close_page(&self, _tab_id: &str) -> Result<(), BrowserEngineError> {
        Ok(())
    }
    fn snapshot(
        &self,
        _tab_id: &str,
        _tab: &BrowserTab,
        _include_image: bool,
    ) -> Result<BrowserSnapshot, BrowserEngineError> {
        Err(BrowserEngineError::CommandFailed("unused".to_owned()))
    }
    fn interact(
        &self,
        _tab_id: &str,
        _action: &str,
        _params: serde_json::Value,
    ) -> Result<serde_json::Value, BrowserEngineError> {
        Ok(serde_json::Value::Null)
    }
}

#[test]
fn a_relative_engine_path_is_spawned_absolute_so_cef_finds_its_framework() {
    // `Cargo.toml` exists relative to the crate dir that `cargo test` runs from.
    let relative = PathBuf::from("Cargo.toml");
    assert!(relative.is_file());
    let engine = SidecarBrowserEngine::with_binary(relative);
    let path = engine.binary_path().expect("path");
    assert!(path.is_absolute(), "{}", path.display());
    assert!(path.ends_with("Cargo.toml"));
}

#[test]
fn preferences_persist_in_state_json_and_reload_on_the_next_launch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("browser").join("state.json");
    let service = BrowserService::with_storage(Arc::new(ScriptedEngine), path.clone());
    assert_eq!(service.defaults().link_opening, BrowserLinkOpening::Ask);
    service.update_defaults(|d| {
        d.link_opening = BrowserLinkOpening::External;
        d.agent_access = BrowserAgentAccess::Off;
    });
    let profile = service.create_profile("Work").unwrap();
    service.set_agent_access("ws-1", BrowserAgentAccessOverride::Allow);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    let reopened = BrowserService::with_storage(Arc::new(ScriptedEngine), path.clone());
    assert_eq!(reopened.defaults().link_opening, BrowserLinkOpening::External);
    assert_eq!(reopened.defaults().agent_access, BrowserAgentAccess::Off);
    let state = reopened.get_state("ws-1");
    assert!(state.profiles.iter().any(|p| p.id == profile.id && p.name == "Work"));
    assert_eq!(state.agent_access_override, BrowserAgentAccessOverride::Allow);
    assert!(state.agent_access_allowed);
    // A new custom profile after a relaunch never reuses a saved id.
    assert_ne!(reopened.create_profile("Home").unwrap().id, profile.id);

    std::fs::write(&path, "{not json").unwrap();
    let corrupt = BrowserService::with_storage(Arc::new(ScriptedEngine), path);
    assert_eq!(corrupt.defaults(), BrowserDefaults::default());
}

#[test]
fn back_forward_and_reload_commit_the_engine_page_or_surface_its_error() {
    let service = BrowserService::new(Arc::new(ScriptedEngine));
    let created =
        service.create_tab(UserAction::explicit(), "ws", Some("http://127.0.0.1/b"), None, None, true).unwrap();
    let tab_id = created.tab_id.unwrap();
    let back = service.history_tab("ws", &tab_id, BrowserHistoryStep::Back).unwrap();
    let tab = back.state.tabs.iter().find(|t| t.id == tab_id).unwrap();
    assert_eq!((tab.url.as_str(), tab.can_go_back, tab.can_go_forward), ("http://127.0.0.1/a", false, true));
    let hard = service.history_tab("ws", &tab_id, BrowserHistoryStep::Reload { ignore_cache: true }).unwrap();
    assert_eq!(hard.state.tabs[0].url, "http://127.0.0.1/hard");
    assert!(hard.state.revision > back.state.revision);
    let err = service.history_tab("ws", &tab_id, BrowserHistoryStep::Forward).unwrap_err();
    assert_eq!(err, BrowserEngineError::CommandFailed("no forward entry".to_owned()));
    assert_eq!(service.get_state("ws").tabs[0].url, "http://127.0.0.1/hard");
}

#[test]
fn a_sidecar_with_no_binary_reports_unavailable_without_starting() {
    let engine = SidecarBrowserEngine {
        binary_path: None,
        next_id: AtomicU64::new(1),
        process: Arc::default(),
        closed: AtomicBool::new(false),
        frames: Arc::new(Mutex::new(HashMap::new())),
        find_states: Arc::new(Mutex::new(HashMap::new())),
        page_updates: Arc::new(Mutex::new(HashMap::new())),
        favicons: Arc::new(Mutex::new(HashMap::new())),
        popups: Arc::new(Mutex::new(Vec::new())),
        popup_windows: Arc::default(),
        guest_events: Arc::new(Mutex::new(HashMap::new())),
        design_handler: Arc::default(),
        nav_events: Arc::new(Mutex::new(HashMap::new())),
        profile_dir: None,
        ephemeral: false,
        engine_args: Vec::new(),
        preview_grants: Mutex::new(None),
        rpc_timeout: RPC_TIMEOUT,
        generation: AtomicU64::new(0),
        os_keychain: false,
    };
    assert!(matches!(engine.availability(), Err(BrowserEngineError::SidecarUnavailable(_))));
    assert!(!engine.is_running());
    let service = BrowserService::new(Arc::new(engine));
    let err = service.create_tab(UserAction::explicit(), "ws", Some("https://example.com"), None, None, true);
    assert!(matches!(err, Err(BrowserEngineError::SidecarUnavailable(_))));
    assert!(service.get_state("ws").tabs.is_empty(), "no tab is invented when the engine cannot start");
}
