//! `create_pdf_page`: a window onto one PDF that the app hands over as bytes, drawn by Chromium's
//! own PDF viewer.
//!
//! The bytes are answered from memory at an address no server has, so the viewer works as it does
//! for a PDF on the web, and nothing else can be loaded: every request but that one address and
//! the viewer's own parts is refused, the session has no way to the network, scripts inside the
//! PDF are off, and links, downloads, popups, dialogs and printing are refused.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use cef::rc::Rc as _;
use cef::{
    Browser, BrowserSettings, Callback, CefString, ContentSettingTypes, ContentSettingValues, Errorcode, Frame,
    ImplBrowser, ImplBrowserHost, ImplDictionaryValue, ImplFrame, ImplLoadHandler, ImplPreferenceManager, ImplRequest,
    ImplRequestContext, ImplRequestHandler, ImplResourceRequestHandler, LoadHandler, Request, RequestContext,
    RequestContextSettings, RequestHandler, ResourceHandler, ResourceRequestHandler, ReturnValue, TerminationStatus,
    TransitionType, WindowInfo, WindowOpenDisposition, WrapLoadHandler, WrapRequestHandler, WrapResourceRequestHandler,
    wrap_load_handler, wrap_request_handler, wrap_resource_request_handler,
};
use serde_json::{Value, json};

use super::design_page::{Body, BodyResourceHandler, NoDownloads, set_json_preference, set_preference_when_ready};
use super::{BASE_BG_COLOR, EngineManager, ManagedTab};
use crate::handlers::{
    SidecarTabClient, TabCdpObserver, TabDialogHandler, TabDisplayHandler, TabFindHandler, TabLifeSpanHandler,
    TabLoadHandler, TabMeta, TabPermissionHandler, TabRenderHandler, ViewRectState, emit_tab_update_pub,
};

/// `.invalid` never resolves (RFC 2606); the page's session has no network anyway.
const PDF_ORIGIN: &str = "https://pdf.aiden.invalid";
/// Chromium's PDF viewer: a part of Chromium, not an installed extension.
const VIEWER_ORIGINS: [&str; 2] = ["chrome-extension://mhjfbmdgcfjbbpaeojofohoefgiehjai/", "chrome://resources/"];

/// Whether a PDF's page may load `url`: the PDF itself, the viewer's parts, and what a page makes
/// for itself.
fn may_load(document: &str, url: &str) -> bool {
    let url = url.trim();
    let url = url.split('#').next().unwrap_or(url);
    url == document
        || VIEWER_ORIGINS.iter().any(|origin| url.starts_with(origin))
        || ["data:", "about:", "blob:"].iter().any(|scheme| url.starts_with(scheme))
}

/// What the viewer's toolbar loses: saving and printing are refused here, drawings have nowhere to
/// be kept, and there is no window to present in.
const TIDY_TOOLBAR: &str = "(() => {
    const css = '#downloads, #print, #annotate-controls, #presentButton { display: none !important; }';
    let tries = 200;
    const tidy = () => {
        const viewer = document.querySelector('pdf-viewer');
        const bar = viewer && viewer.shadowRoot && viewer.shadowRoot.querySelector('viewer-toolbar');
        if (bar && bar.shadowRoot) {
            const sheet = new CSSStyleSheet();
            sheet.replaceSync(css);
            bar.shadowRoot.adoptedStyleSheets = [...bar.shadowRoot.adoptedStyleSheets, sheet];
        } else if (tries-- > 0) {
            setTimeout(tidy, 25);
        }
    };
    tidy();
})()";

/// `name` as the last part of the PDF's address, which the viewer shows in its toolbar.
fn address_name(name: &str) -> String {
    let name = name.trim();
    if name.trim_matches('.').is_empty() {
        return "document.pdf".to_owned();
    }
    let mut out = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

// The tab's own handler, and the viewer's toolbar once it is there.
wrap_load_handler! {
    struct PdfLoadHandler {
        tab: LoadHandler,
    }

    impl LoadHandler {
        fn on_loading_state_change(
            &self,
            browser: Option<&mut Browser>,
            is_loading: ::std::os::raw::c_int,
            can_go_back: ::std::os::raw::c_int,
            can_go_forward: ::std::os::raw::c_int,
        ) {
            self.tab.on_loading_state_change(browser, is_loading, can_go_back, can_go_forward);
        }

        fn on_load_start(
            &self,
            browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            transition_type: TransitionType,
        ) {
            self.tab.on_load_start(browser, frame, transition_type);
        }

        fn on_load_end(
            &self,
            browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            http_status_code: ::std::os::raw::c_int,
        ) {
            if let Some(frame) = frame.as_deref()
                && CefString::from(&frame.url()).to_string().starts_with(VIEWER_ORIGINS[0])
            {
                frame.execute_java_script(Some(&CefString::from(TIDY_TOOLBAR)), None, 0);
            }
            self.tab.on_load_end(browser, frame, http_status_code);
        }

        fn on_load_error(
            &self,
            browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            error_code: Errorcode,
            error_text: Option<&CefString>,
            failed_url: Option<&CefString>,
        ) {
            self.tab.on_load_error(browser, frame, error_code, error_text, failed_url);
        }
    }
}

wrap_resource_request_handler! {
    struct PdfResourceRequestHandler {
        document: String,
        bytes: Arc<Vec<u8>>,
    }

    impl ResourceRequestHandler {
        fn on_before_resource_load(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _callback: Option<&mut Callback>,
        ) -> ReturnValue {
            let url = request.map(|r| CefString::from(&r.url()).to_string()).unwrap_or_default();
            if may_load(&self.document, &url) { ReturnValue::CONTINUE } else { ReturnValue::CANCEL }
        }

        fn resource_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
        ) -> Option<ResourceHandler> {
            let url = request.map(|r| CefString::from(&r.url()).to_string()).unwrap_or_default();
            if url.split('#').next() != Some(self.document.as_str()) {
                return None;
            }
            let headers = [("Content-Type", "application/pdf"), ("Cache-Control", "no-store")];
            let body = Body::ready(200, &headers, self.bytes.as_ref().clone());
            Some(BodyResourceHandler::new(Arc::new(Mutex::new(body)), None))
        }
    }
}

wrap_request_handler! {
    struct PdfRequestHandler {
        tab_id: String,
        document: String,
        bytes: Arc<Vec<u8>>,
        meta: Arc<Mutex<TabMeta>>,
        sink: crate::handlers::EventSink,
    }

    impl RequestHandler {
        fn resource_request_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _is_navigation: ::std::os::raw::c_int,
            _is_download: ::std::os::raw::c_int,
            _request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut ::std::os::raw::c_int>,
        ) -> Option<ResourceRequestHandler> {
            Some(PdfResourceRequestHandler::new(self.document.clone(), Arc::clone(&self.bytes)))
        }

        fn on_before_browse(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _user_gesture: ::std::os::raw::c_int,
            _is_redirect: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            let url = request.map(|r| CefString::from(&r.url()).to_string()).unwrap_or_default();
            i32::from(!may_load(&self.document, &url))
        }

        fn on_open_urlfrom_tab(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _target_url: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            _user_gesture: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            1
        }

        fn on_render_process_terminated(
            &self,
            _browser: Option<&mut Browser>,
            _status: TerminationStatus,
            _error_code: i32,
            _error_string: Option<&CefString>,
        ) {
            let mut meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            meta.loading = false;
            meta.crashed = true;
            meta.renderer_dead = true;
            meta.error = Some("page_crashed".to_owned());
            emit_tab_update_pub(&self.sink, &self.tab_id, &meta);
        }
    }
}

impl EngineManager {
    /// The PDFs' own in-memory session: no scripts in a PDF, no printing, and a proxy that is not
    /// there in front of every connection, loopback included.
    fn pdf_context(&mut self) -> Result<RequestContext, String> {
        if let Some(context) = &self.pdf_context {
            return Ok(context.clone());
        }
        let settings = RequestContextSettings { persist_session_cookies: 0, ..Default::default() };
        let context =
            cef::request_context_create_context(Some(&settings), None).ok_or("CEF failed to create the PDF session")?;
        let nowhere = json!({
            "mode": "fixed_servers",
            // Port 9 discards; nothing listens there.
            "server": "socks5://127.0.0.1:9",
            // Takes away Chromium's own rule that loopback never goes through a proxy.
            "bypass_list": "<-loopback>",
        });
        set_preference_when_ready(&context, "proxy", &nowhere.to_string())?;
        for (name, value) in [
            ("printing.enabled", "false"),
            // No connection to a host that a link in the PDF only names.
            ("net.network_prediction_options", "2"),
            ("dns_prefetching.enabled", "false"),
        ] {
            if context.has_preference(Some(&CefString::from(name))) == 1 {
                set_json_preference(&context, name, value)?;
            }
        }
        let origin = CefString::from(PDF_ORIGIN);
        context.set_content_setting(
            Some(&origin),
            Some(&origin),
            ContentSettingTypes::JAVASCRIPT,
            ContentSettingValues::BLOCK,
        );
        self.pdf_context = Some(context.clone());
        Ok(context)
    }

    /// `create_pdf_page`: `{tabId, name, data, width, height, scale}`, `data` being the PDF in base64.
    pub(super) fn cmd_create_pdf_page(&mut self, params: &Value) -> Result<Value, String> {
        let text = |key: &str| params.get(key).and_then(Value::as_str);
        let tab_id = text("tabId").ok_or("missing tabId")?.to_owned();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(text("data").ok_or("missing data")?)
            .map_err(|_| "The PDF is not base64.")?;
        if let Some(old) = self.tabs.remove(&tab_id) {
            old.host.close_browser(1);
        }
        let number = |key: &str, default: f64| params.get(key).and_then(Value::as_f64).unwrap_or(default);
        let width_pt = number("width", 1024.0).clamp(16.0, 4096.0) as f32;
        let height_pt = number("height", 720.0).clamp(16.0, 4096.0) as f32;
        let scale = number("scale", 1.0).clamp(1.0, 3.0) as f32;

        self.pdf_pages += 1;
        let document = format!("{PDF_ORIGIN}/{}/{}", self.pdf_pages, address_name(text("name").unwrap_or_default()));
        let view_state = Arc::new(Mutex::new(ViewRectState { width_pt, height_pt, scale }));
        let last_frame = Arc::new(Mutex::new(None));
        let stream_frames = Arc::new(AtomicBool::new(true));
        let meta = Arc::new(Mutex::new(TabMeta { url: document.clone(), expected_starts: 1, ..Default::default() }));
        let mut client = SidecarTabClient::new(
            TabRenderHandler::new(
                tab_id.clone(),
                Arc::clone(&view_state),
                Arc::clone(&last_frame),
                Arc::new(AtomicU64::new(self.lifecycle.first_frame(&tab_id))),
                Arc::clone(&stream_frames),
                self.sink.clone(),
            ),
            TabDisplayHandler::new(tab_id.clone(), Arc::clone(&meta), self.sink.clone()),
            PdfLoadHandler::new(TabLoadHandler::new(tab_id.clone(), Arc::clone(&meta), self.sink.clone())),
            PdfRequestHandler::new(
                tab_id.clone(),
                document.clone(),
                Arc::new(bytes),
                Arc::clone(&meta),
                self.sink.clone(),
            ),
            TabPermissionHandler::new(),
            TabDialogHandler::new(),
            TabLifeSpanHandler::new(tab_id.clone(), None),
            NoDownloads::new(),
            TabFindHandler::new(
                tab_id.clone(),
                Arc::new(AtomicU32::new(0)),
                Arc::new(AtomicU32::new(0)),
                self.sink.clone(),
            ),
            None,
        );
        let mut context = self.pdf_context()?;
        let mut window = WindowInfo::default().set_as_windowless(Default::default());
        window.shared_texture_enabled = 0;
        window.external_begin_frame_enabled = 0;
        let settings =
            BrowserSettings { windowless_frame_rate: 30, background_color: BASE_BG_COLOR, ..Default::default() };
        let extra = cef::dictionary_value_create().inspect(|d| {
            d.set_bool(Some(&CefString::from("aiden.print_gated")), 1);
        });
        let browser = cef::browser_host_create_browser_sync(
            Some(&window),
            Some(&mut client),
            Some(&CefString::from("")),
            Some(&settings),
            extra.clone().as_mut(),
            Some(&mut context),
        )
        .ok_or("CEF failed to create the PDF page")?;
        let host = browser.host().ok_or("CEF browser has no host")?;
        let replies = Arc::new(Mutex::new(HashMap::new()));
        let frames = crate::handlers::SharedFrameTracking::default();
        let mut observer = TabCdpObserver::new(Arc::clone(&replies), Arc::clone(&frames), None, None);
        let registration = host.add_dev_tools_message_observer(Some(&mut observer));
        host.was_resized();
        let frame = browser.main_frame().ok_or("CEF browser has no main frame")?;
        self.slot_sizes.insert(tab_id.clone(), (width_pt, height_pt));
        self.tabs.insert(
            tab_id,
            ManagedTab {
                browser,
                host,
                view_state,
                last_frame,
                meta,
                cdp_replies: replies,
                _stream_frames: stream_frames,
                _request_context: Some(context),
                _cdp_reg: registration,
                presented: true,
                profile_id: "aiden-pdf-pages".to_owned(),
                background_throttling: true,
                frames,
                runtime_sessions: HashSet::new(),
                hidden: false,
            },
        );
        frame.load_url(Some(&CefString::from(document.as_str())));
        Ok(json!({ "ok": true }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_viewer_shows_the_name_of_the_file_and_the_name_cannot_change_the_address() {
        assert_eq!(address_name("Plan 1.pdf"), "Plan%201.pdf");
        assert_eq!(address_name("../a?b#c.pdf"), "..%2Fa%3Fb%23c.pdf");
        assert_eq!(address_name("é.pdf"), "%C3%A9.pdf");
        for empty in ["", " ", ".", ".."] {
            assert_eq!(address_name(empty), "document.pdf");
        }
    }

    #[test]
    fn a_pdf_page_loads_its_pdf_and_the_viewer_and_nothing_else() {
        let document = format!("{PDF_ORIGIN}/7/document.pdf");
        for allowed in [
            document.as_str(),
            "https://pdf.aiden.invalid/7/document.pdf#page=3",
            "chrome-extension://mhjfbmdgcfjbbpaeojofohoefgiehjai/index.html",
            "chrome://resources/js/assert.js",
            "blob:null/1",
        ] {
            assert!(may_load(&document, allowed), "{allowed}");
        }
        for refused in [
            "https://pdf.aiden.invalid/8/document.pdf",
            "https://pdf.aiden.invalid/7/document.pdf?x=1",
            "https://example.org/",
            "http://127.0.0.1:80/",
            "file:///etc/passwd",
            "chrome://settings/",
            "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/index.html",
            "",
        ] {
            assert!(!may_load(&document, refused), "{refused}");
        }
    }
}
