//! `deletingProfiles` (main/services/browser/service.ts:872-885, 591-605, 3636-3645): while a profile's
//! data is erased, nothing opens or changes that profile. The engine here holds the erase until the
//! test lets it end.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use aiden_browser::bot_workspaces::{forget_bot_browser_workspace, register_bot_browser_workspace};
use aiden_browser::engine::{
    BrowserEngine, BrowserEngineError, BrowserService, BrowsingData, EnginePageInfo, UserAction,
};
use aiden_browser::types::{BrowserSnapshot, BrowserTab};
use serde_json::{Value, json};

const PAGE: &str = "https://example.com/";

type Held = (mpsc::Sender<()>, mpsc::Receiver<Result<(), String>>);

/// Records what it is asked for; an erase, and a page of `slow_page`, wait for the test.
#[derive(Default)]
struct HoldingEngine {
    asked: Mutex<Vec<String>>,
    erase: Mutex<Option<Held>>,
    slow_page: AtomicBool,
    page: Mutex<Option<Held>>,
}

impl HoldingEngine {
    fn note(&self, what: String) {
        self.asked.lock().unwrap().push(what);
    }
    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
    /// Holds the next request at `gate`: the first receiver says it arrived, the sender ends it.
    fn hold(gate: &Mutex<Option<Held>>) -> (mpsc::Receiver<()>, mpsc::Sender<Result<(), String>>) {
        let ((arrived, came), (end, ended)) = (mpsc::channel(), mpsc::channel());
        *gate.lock().unwrap() = Some((arrived, ended));
        (came, end)
    }
    fn wait_at(gate: &Mutex<Option<Held>>) -> Result<(), BrowserEngineError> {
        let Some((arrived, ended)) = gate.lock().unwrap().take() else { return Ok(()) };
        arrived.send(()).expect("the test waits");
        ended.recv().expect("the test answers").map_err(BrowserEngineError::CommandFailed)
    }
}

fn page(url: &str) -> EnginePageInfo {
    EnginePageInfo { url: url.to_owned(), title: String::new(), can_go_back: false, can_go_forward: false }
}

impl BrowserEngine for HoldingEngine {
    fn is_running(&self) -> bool {
        true
    }
    fn create_page(
        &self,
        _action: UserAction,
        _workspace_id: &str,
        _tab_id: &str,
        profile_id: &str,
        url: Option<&str>,
    ) -> Result<EnginePageInfo, BrowserEngineError> {
        self.note(format!("open {profile_id}"));
        if self.slow_page.load(Ordering::SeqCst) {
            Self::wait_at(&self.page)?;
        }
        Ok(page(url.unwrap_or_default()))
    }
    fn navigate(&self, _tab_id: &str, _url: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        Ok(page(PAGE))
    }
    fn reload(&self, _tab_id: &str, _ignore_cache: bool) -> Result<EnginePageInfo, BrowserEngineError> {
        Ok(page(PAGE))
    }
    fn go_back(&self, _tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        Ok(page(PAGE))
    }
    fn go_forward(&self, _tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        Ok(page(PAGE))
    }
    fn close_page(&self, tab_id: &str) -> Result<(), BrowserEngineError> {
        self.note(format!("close {tab_id}"));
        Ok(())
    }
    fn snapshot(&self, _: &str, _: &BrowserTab, _: bool) -> Result<BrowserSnapshot, BrowserEngineError> {
        Err(BrowserEngineError::CommandFailed("unused".to_owned()))
    }
    fn interact(&self, _tab_id: &str, _action: &str, _params: Value) -> Result<Value, BrowserEngineError> {
        Ok(Value::Null)
    }
    fn import_cookies(&self, profile_id: &str, cookies: Vec<Value>) -> Result<usize, BrowserEngineError> {
        self.note(format!("import {profile_id}"));
        Ok(cookies.len())
    }
    fn clear_browsing_data(&self, profile_id: &str, _data: BrowsingData) -> Result<(), BrowserEngineError> {
        self.note(format!("clear {profile_id}"));
        Ok(())
    }
    fn clear_profile_data(&self, profile_id: &str) -> Result<(), BrowserEngineError> {
        self.note(format!("erase {profile_id}"));
        Self::wait_at(&self.erase)
    }
}

fn service() -> (Arc<HoldingEngine>, Arc<BrowserService>) {
    let engine = Arc::new(HoldingEngine::default());
    let service = Arc::new(BrowserService::new(Arc::clone(&engine) as Arc<dyn BrowserEngine>));
    (engine, service)
}

fn open(service: &BrowserService, workspace: &str, profile: Option<&str>) -> Result<String, String> {
    service
        .create_tab(UserAction::explicit(), workspace, Some(PAGE), profile, None, true)
        .map(|opened| opened.tab_id.expect("tab id"))
        .map_err(|error| error.to_string())
}

#[test]
fn nothing_opens_or_changes_a_profile_while_it_is_deleted() {
    const REFUSED: &str = "This browser profile is being deleted.";
    let (engine, service) = service();
    let profile = service.create_profile("Work").expect("profile").id;
    let tab = open(&service, "ws", Some(&profile)).expect("a tab of the profile");

    let (erasing, end) = HoldingEngine::hold(&engine.erase);
    let deletion = {
        let (service, profile) = (Arc::clone(&service), profile.clone());
        std::thread::spawn(move || service.delete_profile("ws", &profile))
    };
    erasing.recv().expect("the erase began");
    assert_eq!(engine.asked(), [format!("open {profile}"), format!("close {tab}"), format!("erase {profile}")]);
    assert_eq!(open(&service, "ws", Some(&profile)), Err(REFUSED.to_owned()));
    assert_eq!(service.import_cookies(&profile, vec![json!({})]), Err(REFUSED.to_owned()));
    for data in [BrowsingData::Sites, BrowsingData::Cache] {
        assert_eq!(service.clear_browsing_data(&profile, data), Err(REFUSED.to_owned()));
    }
    assert_eq!(service.rename_profile(&profile, "Other"), Err(REFUSED.to_owned()));
    assert_eq!(service.delete_profile("ws", &profile).err().as_deref(), Some(REFUSED));
    assert_eq!(engine.asked().len(), 3, "the engine was asked for nothing more");
    open(&service, "ws", Some("default")).expect("another profile opens meanwhile");

    end.send(Err("The disk is full.".to_owned())).expect("the erase waits");
    let failed = deletion.join().expect("deletion");
    assert!(failed.is_err_and(|error| error.contains("The disk is full.")));
    open(&service, "ws", Some(&profile)).expect("a profile that could not be deleted opens again");
    service.delete_profile("ws", &profile).expect("and can be deleted");
}

/// The page was asked for before the deletion and arrives after it.
#[test]
fn a_page_that_opens_across_the_deletion_of_its_profile_is_closed_again() {
    let (engine, service) = service();
    let profile = service.create_profile("Work").expect("profile").id;
    engine.slow_page.store(true, Ordering::SeqCst);
    let (opening, end) = HoldingEngine::hold(&engine.page);
    let late = {
        let (service, profile) = (Arc::clone(&service), profile.clone());
        std::thread::spawn(move || open(&service, "ws", Some(&profile)))
    };
    opening.recv().expect("the page opens");
    service.delete_profile("ws", &profile).expect("delete");
    end.send(Ok(())).expect("the page waits");
    assert_eq!(late.join().expect("open"), Err("Browser profile not found.".to_owned()));
    assert!(service.get_state("ws").tabs.is_empty());
    let asked = engine.asked();
    let [.., erased, closed, erased_again] = asked.as_slice() else { panic!("{asked:?}") };
    assert!(closed.starts_with("close tab-"), "{asked:?}");
    // The page may have kept a cookie after the first erase.
    assert_eq!([erased, erased_again], [&format!("erase {profile}"); 2]);
}

#[test]
fn a_bots_browser_opens_nothing_while_it_is_deleted() {
    let (engine, service) = service();
    let (workspace, bot) = ("ws-deleting-bot-unique", "bot:deleting");
    register_bot_browser_workspace(workspace, bot).expect("register");
    open(&service, workspace, None).expect("the Bot's tab");
    let (erasing, end) = HoldingEngine::hold(&engine.erase);
    let deletion = {
        let service = Arc::clone(&service);
        std::thread::spawn(move || service.clear_bot_profile(bot))
    };
    erasing.recv().expect("the erase began");
    assert_eq!(open(&service, workspace, None), Err("This Bot's browser is being deleted.".to_owned()));
    end.send(Err("The disk is full.".to_owned())).expect("the erase waits");
    assert!(deletion.join().expect("deletion").is_err());
    open(&service, workspace, None).expect("a Bot that could not be deleted browses again");
    service.clear_bot_profile(bot).expect("clear");
    forget_bot_browser_workspace(bot);
}
