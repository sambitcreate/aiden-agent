//! The windows a tab's page opens with a size of their own (`window.open(url, name, "width=…")`),
//! as `setWindowOpenHandler` and `did-create-window` in main/services/browser/service.ts have them.
//!
//! A sign-in runs in such a window and posts its result to the page that opened it, so the page has
//! to keep its `window.opener`: Chromium itself makes the window, in the tab's own session. It is the
//! engine's only window besides DevTools, and it can do no more than its tab. The same address rules,
//! guest identity, permissions and dialogs hold; it opens no window of its own and downloads nothing;
//! and it closes with its tab. An engine a test starts keeps it off the screen
//! (`mac_app::keep_windows_off_screen`).
//!
//! The host hears about each window: `popup_window {tabId, popupId, open}` when it opens and closes, and
//! its `nav` events under its own id.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cef::rc::Rc as _;
use cef::{
    Browser, BrowserHost, BrowserSettings, CefString, Client, ContextMenuHandler, ContextMenuParams, DictionaryValue,
    DisplayHandler, DownloadHandler, Frame, ImplBrowser, ImplBrowserHost, ImplClient, ImplContextMenuHandler,
    ImplDictionaryValue, ImplDisplayHandler, ImplDownloadHandler, ImplFrame, ImplKeyboardHandler, ImplLifeSpanHandler,
    ImplMenuModel, JsdialogHandler, KeyEvent, KeyEventType, KeyboardHandler, LifeSpanHandler, LoadHandler, MenuModel,
    PermissionHandler, Rect, Registration, RequestHandler, RuntimeStyle, WindowInfo, WindowOpenDisposition, WrapClient,
    WrapContextMenuHandler, WrapDisplayHandler, WrapDownloadHandler, WrapKeyboardHandler, WrapLifeSpanHandler,
    wrap_client, wrap_context_menu_handler, wrap_display_handler, wrap_download_handler, wrap_keyboard_handler,
    wrap_life_span_handler,
};
use serde_json::{Value, json};

use crate::engine::EngineManager;
use crate::handlers::{
    EventSink, GuestHeaders, SharedFrameTracking, TabCdpObserver, TabDialogHandler, TabLoadHandler, TabMeta,
    TabPermissionHandler, TabRequestHandler, google_sign_in_fetch_params, send_observer_message,
    sign_in_auto_attach_params, will_navigate_allowed,
};
use crate::keys::{cef_mods, menu_edit};
use crate::page_reach::PageReach;
use crate::preview_headers::PreviewGrants;
use crate::protocol::MOD_CMD;

/// `BROWSER_POPUP_WINDOW_TITLE`: the window's title for its lifetime, whatever its page is called.
pub const TITLE: &str = "Aiden Browser Popup";
/// `overrideBrowserWindowOptions`: every such window has this size, whatever the page asked for.
pub const SIZE: (i32, i32) = (640, 720);
/// How a window's id begins (`consumerId` in service.ts). No tab's id does.
pub const ID_PREFIX: &str = "browser-popup:";
/// How many windows one tab may have open. A sign-in needs one or two; a page that asks for more is
/// told no, as a browser's popup blocker does.
const MOST_PER_TAB: usize = 4;

/// What a tab's windows take over from the tab.
pub struct PopupSource {
    pub tab_id: String,
    pub workspace_id: String,
    pub grants: PreviewGrants,
    /// `Emulation.setUserAgentOverride` params of the guest identity.
    pub guest_override: Option<Value>,
    /// The identity Google's sign-in host sees.
    pub sign_in_user_agent: Option<String>,
    pub sink: EventSink,
    /// The tab closed: a window Chromium was still making for it closes at once.
    closed: AtomicBool,
}

impl PopupSource {
    pub fn new(
        tab_id: String,
        workspace_id: String,
        grants: PreviewGrants,
        guest_override: Option<Value>,
        sign_in_user_agent: Option<String>,
        sink: EventSink,
    ) -> Arc<Self> {
        let closed = AtomicBool::new(false);
        Arc::new(Self { tab_id, workspace_id, grants, guest_override, sign_in_user_agent, sink, closed })
    }
}

/// A DevTools command's replies by id.
type Replies = Arc<Mutex<HashMap<i32, Result<Value, String>>>>;

struct PopupWindow {
    id: String,
    source: Arc<PopupSource>,
    browser: Browser,
    replies: Replies,
    _devtools: Option<Registration>,
}

thread_local! {
    /// The windows Chromium has not destroyed yet. Only the engine's own thread uses CEF.
    static WINDOWS: RefCell<Vec<PopupWindow>> = const { RefCell::new(Vec::new()) };
}

/// Whether `window.open` with this result gets a window with an opener. A plain `target=_blank` or
/// `window.open(url)` asks for a tab and stays one.
///
/// main allows only `http(s)` here. A sign-in that opens an empty window first and sends it on once
/// it knows the address (Auth0's popup mode) gets no window there and fails; it works here.
pub fn opens_window(disposition: WindowOpenDisposition, url: &str) -> bool {
    let window = disposition == WindowOpenDisposition::NEW_POPUP || disposition == WindowOpenDisposition::NEW_WINDOW;
    window && (url.is_empty() || will_navigate_allowed(url))
}

/// Answers `OnBeforePopup` for a window [`opens_window`] allows. `false`: the tab has enough of them.
pub fn prepare(
    source: &Arc<PopupSource>,
    opener: Option<&Frame>,
    user_gesture: bool,
    window_info: Option<&mut WindowInfo>,
    client: Option<&mut Option<Client>>,
    settings: Option<&mut BrowserSettings>,
    extra_info: Option<&mut Option<DictionaryValue>>,
) -> bool {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let (Some(window_info), Some(client)) = (window_info, client) else { return false };
    if source.closed.load(Ordering::Acquire) || open_for(&source.tab_id) >= MOST_PER_TAB {
        return false;
    }
    let id = format!("{ID_PREFIX}{}", NEXT.fetch_add(1, Ordering::Relaxed));
    // Until it shows a page of its own the window has its opener's origin.
    let opener_origin = opener
        .and_then(|frame| url::Url::parse(&CefString::from(&frame.url()).to_string()).ok())
        .map(|url| url.origin().ascii_serialization());
    let meta = Arc::new(Mutex::new(TabMeta { inherited_origin: opener_origin, ..TabMeta::default() }));
    let sink = source.sink.clone();
    let guest_headers = source.guest_override.as_ref().and_then(GuestHeaders::from_override);
    *client = Some(PopupClient::new(
        TabLoadHandler::new(id.clone(), Arc::clone(&meta), sink.clone()),
        TabRequestHandler::new(
            id.clone(),
            PageReach::default(),
            Arc::clone(&meta),
            sink,
            source.workspace_id.clone(),
            Arc::clone(&source.grants),
            guest_headers,
        ),
        PopupLifeSpan::new(id, Arc::clone(source), user_gesture),
    ));
    *window_info = WindowInfo {
        window_name: CefString::from(TITLE),
        bounds: Rect { x: 0, y: 0, width: SIZE.0, height: SIZE.1 },
        // Shown once it has its place ([`PopupLifeSpan`]).
        hidden: 1,
        runtime_style: RuntimeStyle::ALLOY,
        ..Default::default()
    };
    if let Some(settings) = settings {
        *settings = BrowserSettings { background_color: 0xFFFF_FFFF, ..Default::default() };
    }
    if let Some(extra_info) = extra_info {
        *extra_info = cef::dictionary_value_create().inspect(|values| {
            values.set_bool(Some(&CefString::from("aiden.print_gated")), 1);
        });
    }
    true
}

/// How many windows `tab_id` has open.
pub fn open_for(tab_id: &str) -> usize {
    WINDOWS.with_borrow(|windows| windows.iter().filter(|window| window.source.tab_id == tab_id).count())
}

/// How many windows Chromium still has, of every tab.
pub fn count() -> usize {
    WINDOWS.with_borrow(Vec::len)
}

fn hosts(of: impl Fn(&PopupWindow) -> bool) -> Vec<BrowserHost> {
    WINDOWS.with_borrow(|windows| windows.iter().filter(|w| of(w)).filter_map(|w| w.browser.host()).collect())
}

/// `wc.once("destroyed", destroyPopup)`: the tab `source` belongs to is about to close.
pub fn close_with(source: &PopupSource) {
    source.closed.store(true, Ordering::Release);
    for host in hosts(|window| window.source.tab_id == source.tab_id) {
        host.close_browser(1);
    }
}

/// Closes every window.
pub fn close_all() {
    for host in hosts(|_| true) {
        host.close_browser(1);
    }
}

/// `close_popup {popupId}` and `stop_popup {popupId}`. A window that is gone needs neither.
pub fn command(method: &str, params: &Value) -> Result<Value, String> {
    let id = params.get("popupId").and_then(Value::as_str).ok_or("missing popupId")?;
    let window = WINDOWS.with_borrow(|windows| windows.iter().find(|w| w.id == id).map(|w| w.browser.clone()));
    match (method, window) {
        (_, None) => {}
        ("stop_popup", Some(browser)) => browser.stop_load(),
        (_, Some(browser)) => {
            if let Some(host) = browser.host() {
                host.close_browser(1);
            }
        }
    }
    Ok(json!({ "ok": true }))
}

/// Closes `source`'s windows and waits until they are gone: they are in the tab's session, and who asks
/// next may be about to erase that.
pub fn close_now(source: &PopupSource) {
    close_with(source);
    let deadline = Instant::now() + Duration::from_secs(1);
    while open_for(&source.tab_id) > 0 && Instant::now() < deadline {
        EngineManager::pump_once();
    }
}

/// `test_popups`, `test_popup_cdp` and `test_popup_key`: the windows, a DevTools command in one of them
/// (with `message_id`), and a key as the window server would send it.
pub fn test_hook(method: &str, params: &Value, message_id: i32) -> Result<Value, String> {
    match method {
        "test_popups" => Ok(list()),
        "test_popup_cdp" => call(params, message_id),
        #[cfg(target_os = "macos")]
        "test_popup_key" => post_key(params),
        other => Err(format!("Unknown test hook: {other}")),
    }
}

fn list() -> Value {
    WINDOWS.with_borrow(|windows| {
        windows
            .iter()
            .map(|window| {
                let url = window.browser.main_frame().map(|frame| CefString::from(&frame.url()).to_string());
                let mut seen = json!({ "popupId": window.id, "tabId": window.source.tab_id, "url": url });
                #[cfg(target_os = "macos")]
                if let (Some(host), Value::Object(seen)) = (window.browser.host(), &mut seen) {
                    seen.extend(crate::mac_app::popup_window_facts(host.window_handle()));
                }
                seen
            })
            .collect()
    })
}

fn call(params: &Value, message_id: i32) -> Result<Value, String> {
    let text = |name: &str| params.get(name).and_then(Value::as_str).ok_or(format!("missing {name}"));
    let (id, method) = (text("popupId")?, text("method")?);
    let host = hosts(|window| window.id == id).pop().ok_or("no such window")?;
    let message = json!({ "id": message_id, "method": method, "params": params.get("params").unwrap_or(&json!({})) });
    host.send_dev_tools_message(Some(message.to_string().as_bytes()));
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        EngineManager::pump_once();
        let reply = WINDOWS.with_borrow(|windows| {
            let window = windows.iter().find(|window| window.id == id)?;
            window.replies.lock().unwrap_or_else(|e| e.into_inner()).remove(&message_id)
        });
        if let Some(reply) = reply {
            return reply;
        }
    }
    Err(format!("{method} has no answer"))
}

#[cfg(target_os = "macos")]
fn post_key(params: &Value) -> Result<Value, String> {
    let id = params.get("popupId").and_then(Value::as_str).ok_or("missing popupId")?;
    let host = hosts(|window| window.id == id).pop().ok_or("no such window")?;
    crate::mac_app::post_key(host.window_handle(), params);
    Ok(json!({ "ok": true }))
}

wrap_life_span_handler! {
    struct PopupLifeSpan {
        id: String,
        source: Arc<PopupSource>,
        user_gesture: bool,
    }

    impl LifeSpanHandler {
        // `window.webContents.setWindowOpenHandler(() => ({ action: "deny" }))`.
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: ::std::os::raw::c_int,
            _target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            _user_gesture: ::std::os::raw::c_int,
            _popup_features: Option<&cef::PopupFeatures>,
            _window_info: Option<&mut WindowInfo>,
            _client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            1
        }

        fn on_after_created(&self, browser: Option<&mut Browser>) {
            let Some(browser) = browser else { return };
            let Some(host) = browser.host() else { return };
            let source = &self.source;
            let replies = Replies::default();
            let mut observer = TabCdpObserver::new(
                Arc::clone(&replies),
                SharedFrameTracking::default(),
                source.sign_in_user_agent.clone(),
                source.guest_override.clone(),
            );
            let devtools = host.add_dev_tools_message_observer(Some(&mut observer));
            // The window's page has not asked for anything yet: what a tab gets before its first
            // load, a window gets here.
            if let Some(guest_override) = &source.guest_override {
                send_observer_message(&host, None, "Emulation.setUserAgentOverride", guest_override.clone());
            }
            if source.sign_in_user_agent.is_some() {
                send_observer_message(&host, None, "Fetch.enable", google_sign_in_fetch_params());
            }
            if source.sign_in_user_agent.is_some() || source.guest_override.is_some() {
                send_observer_message(&host, None, "Target.setAutoAttach", sign_in_auto_attach_params());
            }
            let window = PopupWindow {
                id: self.id.clone(),
                source: Arc::clone(source),
                browser: browser.clone(),
                replies,
                _devtools: devtools,
            };
            WINDOWS.with_borrow_mut(|windows| windows.push(window));
            source.sink.emit("popup_window", json!({ "tabId": source.tab_id, "popupId": self.id, "open": true }));
            if source.closed.load(Ordering::Acquire) {
                host.close_browser(1);
                return;
            }
            #[cfg(target_os = "macos")]
            crate::mac_app::show_popup_window(host.window_handle(), TITLE, SIZE, self.user_gesture);
            // What is typed goes to its page, with no click first.
            host.set_focus(1);
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            let gone = WINDOWS.with_borrow_mut(|windows| {
                let at = windows.iter().position(|window| window.id == self.id)?;
                Some(windows.remove(at))
            });
            // Dropped here, where nothing borrows the list: it may call back into CEF.
            drop(gone);
            let source = &self.source;
            source.sink.emit("popup_window", json!({ "tabId": source.tab_id, "popupId": self.id, "open": false }));
        }
    }
}

// The window keeps its own title: nothing here takes over the page's (`keepBrowserPopupWindowTitle`).
wrap_display_handler! {
    struct PopupDisplayHandler;

    impl DisplayHandler {
        // What a sign-in page logs is not for the engine's log file.
        fn on_console_message(
            &self,
            _browser: Option<&mut Browser>,
            _level: cef::LogSeverity,
            _message: Option<&CefString>,
            _source: Option<&CefString>,
            _line: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            1
        }
    }
}

// `will-download` cancels what no tab asked for.
wrap_download_handler! {
    struct PopupDownloadHandler;

    impl DownloadHandler {
        fn can_download(
            &self,
            _browser: Option<&mut Browser>,
            _url: Option<&CefString>,
            _method: Option<&CefString>,
        ) -> ::std::os::raw::c_int {
            0
        }
    }
}

// CEF's own menu offers to show the page's source in another app.
wrap_context_menu_handler! {
    struct PopupContextMenuHandler;

    impl ContextMenuHandler {
        fn on_before_context_menu(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _params: Option<&mut ContextMenuParams>,
            model: Option<&mut MenuModel>,
        ) {
            if let Some(model) = model {
                model.clear();
            }
        }
    }
}

/// Whether `event` is a key going down, and which one, as [`menu_edit`] names it.
fn pressed(event: &KeyEvent) -> Option<String> {
    let key = u8::try_from(event.windows_key_code).ok().filter(u8::is_ascii_alphabetic)?;
    (event.type_ == KeyEventType::RAWKEYDOWN).then(|| char::from(key).to_string())
}

/// Command and W, and nothing else.
fn closes(key: &str, modifiers: u32) -> bool {
    key.eq_ignore_ascii_case("w") && modifiers & cef_mods(u8::MAX) == cef_mods(MOD_CMD)
}

// The shortcuts of an app's Edit and Window menus. This process has no menus, and a password that
// cannot be pasted ends a sign-in.
wrap_keyboard_handler! {
    struct PopupKeyboardHandler;

    impl KeyboardHandler {
        fn on_pre_key_event(
            &self,
            browser: Option<&mut Browser>,
            event: Option<&KeyEvent>,
            _os_event: *mut u8,
            _is_keyboard_shortcut: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            let (Some(browser), Some(event)) = (browser, event) else { return 0 };
            let Some(key) = pressed(event) else { return 0 };
            if closes(&key, event.modifiers) {
                if let Some(host) = browser.host() {
                    host.close_browser(0);
                }
                return 1;
            }
            let (Some(edit), Some(frame)) = (menu_edit(&key, event.modifiers), browser.focused_frame()) else {
                return 0;
            };
            edit.apply(&frame);
            1
        }
    }
}

wrap_client! {
    struct PopupClient {
        load: LoadHandler,
        request: RequestHandler,
        life_span: LifeSpanHandler,
    }

    impl Client {
        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(PopupDisplayHandler::new())
        }
        fn load_handler(&self) -> Option<LoadHandler> {
            Some(self.load.clone())
        }
        fn request_handler(&self) -> Option<RequestHandler> {
            Some(self.request.clone())
        }
        fn permission_handler(&self) -> Option<PermissionHandler> {
            Some(TabPermissionHandler::new())
        }
        fn jsdialog_handler(&self) -> Option<JsdialogHandler> {
            Some(TabDialogHandler::new())
        }
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(self.life_span.clone())
        }
        fn download_handler(&self) -> Option<DownloadHandler> {
            Some(PopupDownloadHandler::new())
        }
        fn keyboard_handler(&self) -> Option<KeyboardHandler> {
            Some(PopupKeyboardHandler::new())
        }
        fn context_menu_handler(&self) -> Option<ContextMenuHandler> {
            Some(PopupContextMenuHandler::new())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::MOD_SHIFT;

    #[test]
    fn only_a_window_with_a_web_address_keeps_its_opener() {
        use WindowOpenDisposition as D;
        for disposition in [D::NEW_POPUP, D::NEW_WINDOW] {
            for url in ["https://accounts.example.com/o/oauth2", "http://127.0.0.1:3000/", "about:blank", ""] {
                assert!(opens_window(disposition, url), "{disposition:?} {url}");
            }
            for url in
                ["file:///etc/passwd", "javascript:alert(1)", "https://user:pass@example.com/", "data:text/html,x"]
            {
                assert!(!opens_window(disposition, url), "{disposition:?} {url}");
            }
        }
        for disposition in [D::NEW_FOREGROUND_TAB, D::NEW_BACKGROUND_TAB, D::CURRENT_TAB] {
            assert!(!opens_window(disposition, "https://example.com/"), "{disposition:?} stays a tab");
        }
    }

    #[test]
    fn command_w_closes_the_window_and_letters_alone_are_text() {
        let key = |code: u8, bits: u8| KeyEvent {
            type_: KeyEventType::RAWKEYDOWN,
            windows_key_code: i32::from(code),
            modifiers: cef_mods(bits),
            ..KeyEvent::default()
        };
        assert_eq!(pressed(&key(b'V', MOD_CMD)).as_deref(), Some("V"));
        assert_eq!(pressed(&KeyEvent { type_: KeyEventType::KEYUP, ..key(b'V', MOD_CMD) }), None);
        assert!(closes("W", cef_mods(MOD_CMD)));
        assert!(!closes("W", 0) && !closes("W", cef_mods(MOD_CMD | MOD_SHIFT)) && !closes("V", cef_mods(MOD_CMD)));
    }
}
