//! Design canvas pages: one windowless browser per live File, App or Component frame.
//!
//! The browser's main frame is a small host page the app wrote (`hostHtml`), served from memory
//! at `hostUrl`. It stands in for Aiden's own document and holds the one sandboxed `<iframe>` the
//! design canvas mounts. The app decides everything the page may do; this side only asks:
//!
//! - `design_net` (answered by `design_net_reply`): may this HTTP request leave the page? The
//!   request waits, and an unanswered or cancelled one never goes out.
//! - `design_headers` (answered by `design_headers_reply`): the response headers of a frame's
//!   document, to rewrite before Chromium sees them (`onHeadersReceived`).
//! - `design_fetch` (answered by `design_fetch_reply`): one `aiden-design:` response body.
//! - `design_event`: what Electron reports for the frame (`commit`, `finish`, `error`, `console`,
//!   `crashed`, `blocked`), what the host page relays from it (`relay`), and `host_error`.
//!
//! Anything that is not `http:` is decided here at once, with no way to widen it: a file page
//! stays on its own `aiden-design:` host; an app page may also use `data:`, `about:` and a
//! loopback `blob:`. Downloads, dialogs, popups and permission prompts are refused.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine as _;
use cef::rc::Rc as _;
use cef::{
    Browser, BrowserSettings, Callback, CefString, CefStringMultimap, DisplayHandler, DownloadHandler, Errorcode,
    Frame, ImplBrowser, ImplBrowserHost, ImplCallback, ImplDictionaryValue, ImplDisplayHandler, ImplDownloadHandler,
    ImplFrame, ImplLoadHandler, ImplPreferenceManager, ImplRequest, ImplRequestContext, ImplRequestContextHandler,
    ImplRequestHandler, ImplResourceHandler, ImplResourceRequestHandler, ImplResponse, ImplTask, ImplUrlrequest,
    ImplUrlrequestClient, LoadHandler, Request, RequestContext, RequestContextHandler, RequestContextSettings,
    RequestHandler, ResourceHandler, ResourceReadCallback, ResourceRequestHandler, ResourceType, Response, ReturnValue,
    Task, TerminationStatus, TransitionType, Urlrequest, UrlrequestClient, WindowInfo, WrapDisplayHandler,
    WrapDownloadHandler, WrapLoadHandler, WrapRequestContextHandler, WrapRequestHandler, WrapResourceHandler,
    WrapResourceRequestHandler, WrapTask, WrapUrlrequestClient, wrap_display_handler, wrap_download_handler,
    wrap_load_handler, wrap_request_context_handler, wrap_request_handler, wrap_resource_handler,
    wrap_resource_request_handler, wrap_task, wrap_urlrequest_client,
};
use serde_json::{Value, json};

use super::{BASE_BG_COLOR, EngineManager, ManagedTab};
use crate::handlers::{
    EventSink, SidecarTabClient, TabCdpObserver, TabDialogHandler, TabFindHandler, TabLifeSpanHandler, TabMeta,
    TabPermissionHandler, TabRenderHandler, ViewRectState,
};

/// The scheme a design canvas file page is served on.
const DESIGN_SCHEME: &str = "aiden-design";
/// Replaced in the bridge script with a value of its own for each document.
const NONCE_PLACEHOLDER: &str = "__AIDEN_BRIDGE_NONCE__";
/// `UR_FLAG_ALLOW_STORED_CREDENTIALS | UR_FLAG_NO_RETRY_ON_5XX | UR_FLAG_STOP_ON_REDIRECT`: the
/// session's cookies, the server's own errors, and a redirect the page has to ask about.
const DOCUMENT_REQUEST_FLAGS: i32 = (1 << 3) | (1 << 6) | (1 << 7);
/// `ERR_SOCKS_CONNECTION_FAILED` and `ERR_SOCKS_CONNECTION_HOST_UNREACHABLE`.
const SOCKS_FAILURES: [i32; 2] = [-120, -121];
/// `ERR_CONNECTION_REFUSED`.
const CONNECTION_REFUSED: i32 = -102;
/// Console text the app ever looks at (`console-message`) is short.
const CONSOLE_LIMIT: usize = 2_000;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// One answered `aiden-design:` (or host page) response.
#[derive(Default)]
pub(super) struct Body {
    status: i32,
    headers: Vec<(String, String)>,
    bytes: Vec<u8>,
    offset: usize,
    /// Where the server sent the request on to.
    redirect: Option<String>,
    /// Chromium's error, when there is no response at all.
    error: Option<Errorcode>,
}

impl Body {
    /// An answer that is complete already.
    pub(super) fn ready(status: i32, headers: &[(&str, &str)], bytes: Vec<u8>) -> Self {
        let headers = headers.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
        Self { status, headers, bytes, ..Self::default() }
    }
}

struct PendingFetch {
    callback: Callback,
    body: Arc<Mutex<Body>>,
}

/// A document Chromium's own loader fetched for the page, waiting for its rewritten headers.
struct PendingDocument {
    callback: Callback,
    body: Arc<Mutex<Body>>,
}

/// What every handler of one design page shares.
pub struct DesignShared {
    tab_id: String,
    /// A file page: `aiden-design:` only, pinned to the host of its first page.
    file_host: Option<String>,
    host_url: String,
    host_html: String,
    /// The console prefix the host page relays under; its secret never reaches the framed page.
    relay_prefix: String,
    bridge: Option<String>,
    sink: EventSink,
    next: AtomicU64,
    documents: AtomicU64,
    /// Bumped for every document the frame commits; names the bridge's nonce.
    document_nonce: Mutex<String>,
    /// The status the frame's current document request answered with.
    child_status: AtomicI32,
    nets: Mutex<HashMap<u64, Callback>>,
    fetches: Mutex<HashMap<u64, PendingFetch>>,
    /// Fetched documents whose headers the app is rewriting.
    rewrites: Mutex<HashMap<u64, PendingDocument>>,
    context: Mutex<Option<RequestContext>>,
    /// Requests already asked about: seeing one again means it was redirected.
    seen: Mutex<HashSet<u64>>,
    closed: AtomicBool,
}

impl DesignShared {
    fn event(&self, kind: &str, extra: Value) {
        let mut params = json!({ "tabId": self.tab_id, "kind": kind });
        if let (Some(target), Value::Object(fields)) = (params.as_object_mut(), extra) {
            target.extend(fields);
        }
        self.sink.emit("design_event", params);
    }

    /// Refuse everything still waiting for an answer.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        let nets: Vec<Callback> = lock(&self.nets).drain().map(|(_, c)| c).collect();
        for callback in nets {
            callback.cancel();
        }
        let fetches: Vec<PendingFetch> = lock(&self.fetches).drain().map(|(_, f)| f).collect();
        for fetch in fetches {
            fetch.callback.cancel();
        }
        let rewrites: Vec<PendingDocument> = lock(&self.rewrites).drain().map(|(_, d)| d).collect();
        for document in rewrites {
            document.callback.cancel();
        }
        *lock(&self.context) = None;
    }

    /// Run the app's bridge in the frame's current document, once its DOM is there.
    fn inject_bridge(&self, frame: &Frame) {
        let Some(bridge) = &self.bridge else { return };
        // S169: an error page is not bridged, the dev server's or Chromium's own (no status).
        if !(1..400).contains(&self.child_status.load(Ordering::Acquire)) {
            return;
        }
        let url = CefString::from(&frame.url()).to_string();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return;
        }
        let script = bridge.replace(NONCE_PLACEHOLDER, &lock(&self.document_nonce));
        let script = format!(
            "(()=>{{const run=()=>{{{script}\n}};if(document.readyState===\"loading\")document.addEventListener(\"DOMContentLoaded\",run,{{once:true}});else run();}})();"
        );
        frame.execute_java_script(Some(&CefString::from(script.as_str())), None, 0);
    }
}

/// Whether `frame` is the host page's own iframe (the canvas frame itself).
fn is_canvas_frame(frame: &Frame) -> bool {
    frame.is_main() == 0 && frame.parent().is_some_and(|p| p.is_main() == 1)
}

/// `frame` and its ancestors, outermost last.
fn frame_chain(frame: Option<&Frame>) -> Vec<Value> {
    let mut chain = Vec::new();
    let mut current = frame.cloned();
    while let Some(frame) = current {
        chain.push(json!({
            "id": CefString::from(&frame.identifier()).to_string(),
            "url": CefString::from(&frame.url()).to_string(),
            "main": frame.is_main() == 1,
        }));
        if chain.len() >= 64 {
            break;
        }
        current = frame.parent();
    }
    chain
}

/// The Electron `resourceType` of a request.
fn resource_type_name(kind: ResourceType) -> &'static str {
    match kind {
        ResourceType::MAIN_FRAME => "mainFrame",
        ResourceType::SUB_FRAME => "subFrame",
        ResourceType::STYLESHEET => "stylesheet",
        ResourceType::SCRIPT => "script",
        ResourceType::IMAGE | ResourceType::FAVICON => "image",
        ResourceType::FONT_RESOURCE => "font",
        ResourceType::OBJECT => "object",
        ResourceType::MEDIA => "media",
        ResourceType::XHR => "xhr",
        ResourceType::PING => "ping",
        ResourceType::CSP_REPORT => "cspReport",
        _ => "other",
    }
}

fn design_host(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    (parsed.scheme() == DESIGN_SCHEME).then(|| parsed.host_str().unwrap_or_default().to_ascii_lowercase())
}

/// `http:` on a loopback host (`isAppLoopback` without the port rule).
fn is_loopback_http(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else { return false };
    parsed.scheme() == "http"
        && match parsed.host() {
            Some(url::Host::Domain(host)) => host == "localhost" || host.ends_with(".localhost"),
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        }
}

#[derive(Debug, PartialEq, Eq)]
enum Navigation {
    Allow,
    Refuse,
    /// An HTTP navigation: the request stage asks the app.
    Ask,
}

/// What a navigation of any frame but the host page may do before it reaches the network.
fn navigation_rule(file_host: Option<&str>, url: &str) -> Navigation {
    let lower = url.trim().to_ascii_lowercase();
    if let Some(host) = file_host {
        return if design_host(url).as_deref() == Some(host) { Navigation::Allow } else { Navigation::Refuse };
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Navigation::Ask;
    }
    let local = lower == "about:blank"
        || lower == "about:srcdoc"
        || lower.starts_with("data:")
        || lower.strip_prefix("blob:").is_some_and(is_loopback_http);
    if local { Navigation::Allow } else { Navigation::Refuse }
}

#[derive(Debug, PartialEq, Eq)]
enum RequestRule {
    Allow,
    Refuse,
    Ask,
}

/// What a request may do: a file page reads its own scheme and inline data only.
fn request_rule(file_host: Option<&str>, url: &str) -> RequestRule {
    let lower = url.trim().to_ascii_lowercase();
    if lower.starts_with("data:") || lower.starts_with("blob:") || lower.starts_with("about:") {
        return RequestRule::Allow;
    }
    match file_host {
        Some(_) if design_host(url).is_some() => RequestRule::Allow,
        Some(_) => RequestRule::Refuse,
        None if lower.starts_with("http://") || lower.starts_with("https://") => RequestRule::Ask,
        // `ws:` never reaches this handler; anything else has no business on the network.
        None => RequestRule::Refuse,
    }
}

wrap_resource_handler! {
    pub(super) struct BodyResourceHandler {
        body: Arc<Mutex<Body>>,
        // `None`: the body is already there.
        ask: Option<Arc<DesignShared>>,
    }

    impl ResourceHandler {
        fn open(
            &self,
            request: Option<&mut Request>,
            handle_request: Option<&mut ::std::os::raw::c_int>,
            callback: Option<&mut Callback>,
        ) -> ::std::os::raw::c_int {
            let Some(shared) = &self.ask else {
                if let Some(handle) = handle_request {
                    *handle = 1;
                }
                return 1;
            };
            let (Some(request), Some(callback)) = (request, callback) else { return 0 };
            if let Some(handle) = handle_request {
                *handle = 0;
            }
            if shared.closed.load(Ordering::Acquire) {
                return 0;
            }
            let id = shared.next.fetch_add(1, Ordering::Relaxed);
            lock(&shared.fetches).insert(
                id,
                PendingFetch { callback: callback.clone(), body: Arc::clone(&self.body) },
            );
            shared.sink.emit(
                "design_fetch",
                json!({
                    "tabId": shared.tab_id,
                    "id": id,
                    "url": CefString::from(&request.url()).to_string(),
                    "method": CefString::from(&request.method()).to_string(),
                }),
            );
            1
        }

        fn response_headers(
            &self,
            response: Option<&mut Response>,
            response_length: Option<&mut i64>,
            redirect_url: Option<&mut CefString>,
        ) {
            let body = lock(&self.body);
            if let Some(length) = response_length {
                *length = i64::try_from(body.bytes.len()).unwrap_or(i64::MAX);
            }
            let Some(response) = response else { return };
            if let Some(error) = body.error {
                response.set_error(error);
                return;
            }
            if let (Some(target), Some(redirect)) = (redirect_url, &body.redirect) {
                *target = CefString::from(redirect.as_str());
            }
            response.set_status(body.status);
            for (name, value) in &body.headers {
                if name.eq_ignore_ascii_case("content-type") {
                    let mut parts = value.split(';');
                    response.set_mime_type(Some(&CefString::from(parts.next().unwrap_or_default().trim())));
                    if let Some(charset) = parts.find_map(|p| p.trim().strip_prefix("charset=").map(str::to_owned)) {
                        response.set_charset(Some(&CefString::from(charset.as_str())));
                    }
                }
                response.set_header_by_name(
                    Some(&CefString::from(name.as_str())),
                    Some(&CefString::from(value.as_str())),
                    1,
                );
            }
        }

        fn read(
            &self,
            data_out: *mut u8,
            bytes_to_read: ::std::os::raw::c_int,
            bytes_read: Option<&mut ::std::os::raw::c_int>,
            _callback: Option<&mut ResourceReadCallback>,
        ) -> ::std::os::raw::c_int {
            let mut body = lock(&self.body);
            let wanted = usize::try_from(bytes_to_read).unwrap_or(0);
            let count = wanted.min(body.bytes.len().saturating_sub(body.offset));
            if count > 0 && !data_out.is_null() {
                // SAFETY: CEF hands `read` a buffer of `bytes_to_read` bytes, and `count` is at
                // most that and at most what is left of the body.
                unsafe { std::ptr::copy_nonoverlapping(body.bytes.as_ptr().add(body.offset), data_out, count) };
                body.offset += count;
            }
            if let Some(read) = bytes_read {
                *read = ::std::os::raw::c_int::try_from(count).unwrap_or(0);
            }
            i32::from(count > 0)
        }
    }
}

wrap_urlrequest_client! {
    struct DocumentClient {
        shared: Arc<DesignShared>,
        callback: Callback,
        body: Arc<Mutex<Body>>,
    }

    impl UrlrequestClient {
        fn on_download_data(
            &self,
            _request: Option<&mut Urlrequest>,
            data: *const u8,
            data_length: usize,
        ) {
            if !data.is_null() {
                // SAFETY: CEF passes `data_length` readable bytes for the length of this call.
                lock(&self.body).bytes.extend_from_slice(unsafe { std::slice::from_raw_parts(data, data_length) });
            }
        }

        fn on_request_complete(&self, request: Option<&mut Urlrequest>) {
            if self.shared.closed.load(Ordering::Acquire) {
                return self.callback.cancel();
            }
            let response = request.as_deref().and_then(|r| r.response()).filter(|r| r.status() > 0);
            let Some(response) = response else {
                let error = request.map_or(Errorcode::FAILED, |r| r.request_error());
                lock(&self.body).error = Some(error);
                return self.callback.cont();
            };
            let status = response.status();
            let mut map = CefStringMultimap::new();
            response.header_map(Some(&mut map));
            // The body arrives decoded and whole, so what described its transfer goes.
            let headers: Vec<(String, String)> = map
                .into_iter()
                .filter(|(name, _)| {
                    !["content-encoding", "content-length", "transfer-encoding"]
                        .iter()
                        .any(|transfer| name.eq_ignore_ascii_case(transfer))
                })
                .flat_map(|(name, values)| values.into_iter().map(move |value| (name.clone(), value)))
                .collect();
            let url = CefString::from(&response.url()).to_string();
            let location = headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("location"));
            let redirect = location
                .filter(|_| matches!(status, 301 | 302 | 303 | 307 | 308))
                .and_then(|(_, to)| url::Url::parse(&url).ok()?.join(to).ok())
                .map(String::from);
            let redirected = redirect.is_some();
            {
                let mut body = lock(&self.body);
                body.status = status;
                body.headers.clone_from(&headers);
                body.redirect = redirect;
            }
            if redirected {
                return self.callback.cont();
            }
            let id = self.shared.next.fetch_add(1, Ordering::Relaxed);
            lock(&self.shared.rewrites).insert(
                id,
                PendingDocument { callback: self.callback.clone(), body: Arc::clone(&self.body) },
            );
            let headers: Vec<Value> = headers.iter().map(|(name, value)| json!([name, value])).collect();
            self.shared.sink.emit(
                "design_headers",
                json!({ "tabId": self.shared.tab_id, "id": id, "url": url, "status": status, "headers": headers }),
            );
        }
    }
}

wrap_task! {
    struct StartDocument {
        shared: Arc<DesignShared>,
        request: Request,
        callback: Callback,
        body: Arc<Mutex<Body>>,
        running: Arc<Mutex<Option<Urlrequest>>>,
    }

    impl Task {
        fn execute(&self) {
            let Some(mut context) = lock(&self.shared.context).clone() else { return self.callback.cancel() };
            let mut request = self.request.clone();
            let mut client =
                DocumentClient::new(Arc::clone(&self.shared), self.callback.clone(), Arc::clone(&self.body));
            match cef::urlrequest_create(Some(&mut request), Some(&mut client), Some(&mut context)) {
                Some(running) => *lock(&self.running) = Some(running),
                None => self.callback.cancel(),
            }
        }
    }
}

// An HTTP document of a frame, fetched by Chromium's own loader in the page's session and handed
// over with the headers the app rewrote. Chromium reads the framing rules and the CSP when the
// response arrives, so DevTools' `Fetch` rewrites come too late; a handler's response is read as
// new.
wrap_resource_handler! {
    struct DocumentResourceHandler {
        shared: Arc<DesignShared>,
        body: Arc<Mutex<Body>>,
        reader: ResourceHandler,
        running: Arc<Mutex<Option<Urlrequest>>>,
    }

    impl ResourceHandler {
        fn open(
            &self,
            request: Option<&mut Request>,
            handle_request: Option<&mut ::std::os::raw::c_int>,
            callback: Option<&mut Callback>,
        ) -> ::std::os::raw::c_int {
            if let Some(handle) = handle_request {
                *handle = 0;
            }
            let (Some(request), Some(callback)) = (request, callback) else { return 0 };
            let Some(copy) = cef::request_create() else { return 0 };
            let url = CefString::from(&request.url());
            let mut headers = CefStringMultimap::new();
            request.header_map(Some(&mut headers));
            let mut post = request.post_data();
            copy.set(Some(&url), Some(&CefString::from(&request.method())), post.as_mut(), Some(&mut headers));
            copy.set_referrer(Some(&CefString::from(&request.referrer_url())), request.referrer_policy());
            copy.set_first_party_for_cookies(Some(&url));
            copy.set_flags(DOCUMENT_REQUEST_FLAGS);
            let mut start = StartDocument::new(
                Arc::clone(&self.shared),
                copy,
                callback.clone(),
                Arc::clone(&self.body),
                Arc::clone(&self.running),
            );
            cef::post_task(cef::ThreadId::UI, Some(&mut start))
        }

        fn response_headers(
            &self,
            response: Option<&mut Response>,
            response_length: Option<&mut i64>,
            redirect_url: Option<&mut CefString>,
        ) {
            self.reader.response_headers(response, response_length, redirect_url);
        }

        fn read(
            &self,
            data_out: *mut u8,
            bytes_to_read: ::std::os::raw::c_int,
            bytes_read: Option<&mut ::std::os::raw::c_int>,
            callback: Option<&mut ResourceReadCallback>,
        ) -> ::std::os::raw::c_int {
            self.reader.read(data_out, bytes_to_read, bytes_read, callback)
        }

        fn cancel(&self) {
            if let Some(running) = lock(&self.running).take() {
                running.cancel();
            }
        }
    }
}

wrap_resource_request_handler! {
    struct DesignResourceRequestHandler {
        shared: Arc<DesignShared>,
        initiator: Option<String>,
        navigation: bool,
    }

    impl ResourceRequestHandler {
        fn on_before_resource_load(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            callback: Option<&mut Callback>,
        ) -> ReturnValue {
            let Some(request) = request else { return ReturnValue::CANCEL };
            let url = CefString::from(&request.url()).to_string();
            let main = frame.as_deref().is_some_and(|f| f.is_main() == 1);
            if main && request.resource_type() == ResourceType::MAIN_FRAME {
                return if url == self.shared.host_url { ReturnValue::CONTINUE } else { ReturnValue::CANCEL };
            }
            match request_rule(self.shared.file_host.as_deref(), &url) {
                RequestRule::Allow => return ReturnValue::CONTINUE,
                RequestRule::Refuse => {
                    // The host page asks for nothing but its own favicon.
                    if !main {
                        self.shared.event("blocked", json!({ "url": url, "frames": frame_chain(frame.as_deref()) }));
                    }
                    return ReturnValue::CANCEL;
                }
                RequestRule::Ask => {}
            }
            let Some(callback) = callback else { return ReturnValue::CANCEL };
            if self.shared.closed.load(Ordering::Acquire) {
                return ReturnValue::CANCEL;
            }
            let redirect = !lock(&self.shared.seen).insert(request.identifier());
            let id = self.shared.next.fetch_add(1, Ordering::Relaxed);
            lock(&self.shared.nets).insert(id, callback.clone());
            self.shared.sink.emit(
                "design_net",
                json!({
                    "tabId": self.shared.tab_id,
                    "id": id,
                    "url": url,
                    "resourceType": resource_type_name(request.resource_type()),
                    "initiator": self.initiator,
                    "frames": frame_chain(frame.as_deref()),
                    "navigation": self.navigation,
                    "redirect": redirect,
                }),
            );
            ReturnValue::CONTINUE_ASYNC
        }

        fn resource_handler(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
        ) -> Option<ResourceHandler> {
            let url = CefString::from(&request?.url()).to_string();
            if url == self.shared.host_url && frame.as_deref().is_some_and(|f| f.is_main() == 1) {
                let body = Body {
                    status: 200,
                    headers: vec![
                        ("Content-Type".to_owned(), "text/html; charset=utf-8".to_owned()),
                        ("Cache-Control".to_owned(), "no-store".to_owned()),
                    ],
                    bytes: self.shared.host_html.clone().into_bytes(),
                    ..Body::default()
                };
                return Some(BodyResourceHandler::new(Arc::new(Mutex::new(body)), None));
            }
            // Only a file page has a reader for the scheme; everywhere else it is refused above.
            if self.shared.file_host.is_some() {
                return design_host(&url)
                    .map(|_| BodyResourceHandler::new(Arc::default(), Some(Arc::clone(&self.shared))));
            }
            let document = self.navigation && (url.starts_with("http://") || url.starts_with("https://"));
            document.then(|| {
                let body = Arc::default();
                let reader = BodyResourceHandler::new(Arc::clone(&body), None);
                DocumentResourceHandler::new(Arc::clone(&self.shared), body, reader, Arc::default())
            })
        }

        fn on_resource_response(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            response: Option<&mut Response>,
        ) -> ::std::os::raw::c_int {
            if self.navigation
                && let (Some(frame), Some(response)) = (frame, response)
                && is_canvas_frame(frame)
            {
                self.shared.child_status.store(response.status(), Ordering::Release);
            }
            0
        }
    }
}

wrap_request_handler! {
    struct DesignRequestHandler {
        shared: Arc<DesignShared>,
        meta: Arc<Mutex<TabMeta>>,
    }

    impl RequestHandler {
        fn resource_request_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            is_navigation: ::std::os::raw::c_int,
            _is_download: ::std::os::raw::c_int,
            request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut ::std::os::raw::c_int>,
        ) -> Option<ResourceRequestHandler> {
            Some(DesignResourceRequestHandler::new(
                Arc::clone(&self.shared),
                request_initiator.map(CefString::to_string),
                is_navigation != 0,
            ))
        }

        fn on_before_browse(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _user_gesture: ::std::os::raw::c_int,
            _is_redirect: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            let url = request.map(|r| CefString::from(&r.url()).to_string()).unwrap_or_default();
            if frame.as_deref().is_some_and(|f| f.is_main() == 1) {
                return i32::from(url != self.shared.host_url);
            }
            if navigation_rule(self.shared.file_host.as_deref(), &url) == Navigation::Refuse {
                self.shared.event(
                    "blocked",
                    json!({ "url": url, "navigation": true, "frames": frame_chain(frame.as_deref()) }),
                );
                return 1;
            }
            0
        }

        fn on_render_process_terminated(
            &self,
            _browser: Option<&mut Browser>,
            _status: TerminationStatus,
            error_code: i32,
            _error_string: Option<&CefString>,
        ) {
            {
                let mut meta = lock(&self.meta);
                meta.crashed = true;
                meta.renderer_dead = true;
                meta.loading = false;
            }
            self.shared.event("crashed", json!({ "code": error_code }));
        }
    }
}

wrap_load_handler! {
    struct DesignLoadHandler {
        shared: Arc<DesignShared>,
    }

    impl LoadHandler {
        fn on_load_start(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _transition_type: TransitionType,
        ) {
            let Some(frame) = frame.filter(|f| is_canvas_frame(f)) else { return };
            let document = self.shared.documents.fetch_add(1, Ordering::Relaxed) + 1;
            *lock(&self.shared.document_nonce) =
                format!("{:x}-{document}", rand_seed(&self.shared.relay_prefix, document));
            self.shared.event(
                "commit",
                json!({
                    "url": CefString::from(&frame.url()).to_string(),
                    "status": self.shared.child_status.load(Ordering::Acquire),
                }),
            );
            self.shared.inject_bridge(frame);
        }

        fn on_load_end(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, http_status_code: i32) {
            let Some(frame) = frame.filter(|f| is_canvas_frame(f)) else { return };
            self.shared.child_status.store(http_status_code, Ordering::Release);
            // Again with the same nonce: the bridge installs itself once per document.
            self.shared.inject_bridge(frame);
            self.shared.event(
                "finish",
                json!({ "url": CefString::from(&frame.url()).to_string(), "status": http_status_code }),
            );
        }

        fn on_load_error(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            error_code: Errorcode,
            _error_text: Option<&CefString>,
            failed_url: Option<&CefString>,
        ) {
            let Some(frame) = frame else { return };
            let main = frame.is_main() == 1;
            if !main && !is_canvas_frame(frame) {
                return;
            }
            let code = *error_code.as_ref() as i32;
            self.shared.event(
                if main { "host_error" } else { "error" },
                json!({
                    // The gate only ever fails to connect to a server on this machine.
                    "code": if SOCKS_FAILURES.contains(&code) { CONNECTION_REFUSED } else { code },
                    "url": failed_url.map(CefString::to_string).unwrap_or_default(),
                }),
            );
        }
    }
}

/// A per-document value the page cannot guess: the host page's secret mixed with a counter.
fn rand_seed(secret: &str, document: u64) -> u64 {
    use std::hash::{BuildHasher as _, Hasher as _};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write(secret.as_bytes());
    hasher.write_u64(document);
    hasher.finish()
}

wrap_display_handler! {
    struct DesignDisplayHandler {
        shared: Arc<DesignShared>,
    }

    impl DisplayHandler {
        fn on_console_message(
            &self,
            _browser: Option<&mut Browser>,
            level: cef::LogSeverity,
            message: Option<&CefString>,
            source: Option<&CefString>,
            line: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            let message = message.map(CefString::to_string).unwrap_or_default();
            if let Some(record) = message.strip_prefix(&self.shared.relay_prefix)
                && source.is_some_and(|s| s.to_string() == self.shared.host_url)
            {
                if let Ok(record) = serde_json::from_str::<Value>(record) {
                    self.shared.event("relay", json!({ "record": record }));
                }
                return 1;
            }
            let text: String = message.chars().take(CONSOLE_LIMIT).collect();
            let failed = level == cef::LogSeverity::ERROR || level == cef::LogSeverity::FATAL;
            self.shared.event(
                "console",
                json!({
                    "message": text,
                    "level": if failed { "error" } else { "info" },
                    "line": line,
                    "source": source.map(|s| s.to_string().chars().take(CONSOLE_LIMIT).collect::<String>()),
                }),
            );
            1
        }
    }
}

wrap_download_handler! {
    pub(super) struct NoDownloads;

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

// Requests no page owns (a service worker's): loopback only, checked here because no frame
// exists to ask the app about.
wrap_resource_request_handler! {
    struct FramelessResourceRequestHandler {
        own_ports: Arc<Mutex<HashSet<u16>>>,
    }

    impl ResourceRequestHandler {
        fn on_before_resource_load(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _callback: Option<&mut Callback>,
        ) -> ReturnValue {
            let Some(request) = request else { return ReturnValue::CANCEL };
            let url = CefString::from(&request.url()).to_string();
            let own = url::Url::parse(&url)
                .ok()
                .and_then(|u| u.port_or_known_default())
                .is_some_and(|port| lock(&self.own_ports).contains(&port));
            if is_loopback_http(&url) && !own { ReturnValue::CONTINUE } else { ReturnValue::CANCEL }
        }
    }
}

wrap_request_context_handler! {
    struct DesignContextHandler {
        own_ports: Arc<Mutex<HashSet<u16>>>,
    }

    impl RequestContextHandler {
        fn resource_request_handler(
            &self,
            browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _is_navigation: ::std::os::raw::c_int,
            _is_download: ::std::os::raw::c_int,
            _request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut ::std::os::raw::c_int>,
        ) -> Option<ResourceRequestHandler> {
            browser.is_none().then(|| FramelessResourceRequestHandler::new(Arc::clone(&self.own_ports)))
        }
    }
}

/// The design pages' state the manager keeps beside its tabs.
#[derive(Default)]
pub struct DesignPages {
    shared: HashMap<String, Arc<DesignShared>>,
    /// Aiden's own loopback ports, for requests no page owns.
    own_ports: Arc<Mutex<HashSet<u16>>>,
    context: Option<RequestContext>,
}

impl DesignPages {
    /// Whether `tab_id` is a design frame.
    pub(super) fn owns(&self, tab_id: &str) -> bool {
        self.shared.contains_key(tab_id)
    }
}

/// [`set_json_preference`] on a session that has only just been made and may not take it yet.
pub(super) fn set_preference_when_ready(context: &RequestContext, name: &str, json: &str) -> Result<(), String> {
    let mut done = Err(format!("The session has no {name} setting."));
    for _ in 0..200 {
        done = set_json_preference(context, name, json);
        if done.is_ok() {
            break;
        }
        EngineManager::pump_once();
        std::thread::sleep(Duration::from_millis(10));
    }
    done
}

pub(super) fn set_json_preference(context: &RequestContext, name: &str, json: &str) -> Result<(), String> {
    let mut value = cef::parse_json(Some(&CefString::from(json)), cef::JsonParserOptions::default())
        .ok_or("The preference is not JSON.")?;
    // An empty default `CefString` is a null pointer, and CEF refuses the call without a place for
    // its message.
    let mut error = CefString::from("not set");
    if context.set_preference(Some(&CefString::from(name)), Some(&mut value), Some(&mut error)) == 1 {
        Ok(())
    } else {
        Err(format!("{name}: {error}"))
    }
}

impl EngineManager {
    /// The design pages' own in-memory session. Everything it connects to goes through
    /// [`crate::loopback_gate`], loopback included, so even traffic no request handler sees
    /// (a WebSocket) cannot leave the machine or reach Aiden's own ports.
    fn design_context(&mut self) -> Result<RequestContext, String> {
        if let Some(context) = &self.design.context {
            return Ok(context.clone());
        }
        let settings = RequestContextSettings { persist_session_cookies: 0, ..Default::default() };
        let mut handler = DesignContextHandler::new(Arc::clone(&self.design.own_ports));
        let context = cef::request_context_create_context(Some(&settings), Some(&mut handler))
            .ok_or("CEF failed to create the design page session")?;
        let gate = crate::loopback_gate::start(Arc::clone(&self.design.own_ports))
            .map_err(|error| format!("The design pages' network gate did not start: {error}"))?;
        let proxy = json!({
            "mode": "fixed_servers",
            "server": format!("socks5://127.0.0.1:{gate}"),
            // Takes away Chromium's own rule that loopback never goes through a proxy.
            "bypass_list": "<-loopback>",
        })
        .to_string();
        set_preference_when_ready(&context, "proxy", &proxy)?;
        // No speculative connections: Chromium otherwise connects to a host a page only tries to
        // navigate to, even though the navigation itself is refused.
        for (name, value) in [("net.network_prediction_options", "2"), ("dns_prefetching.enabled", "false")] {
            if context.has_preference(Some(&CefString::from(name))) == 1 {
                set_json_preference(&context, name, value)?;
            }
        }
        self.design.context = Some(context.clone());
        Ok(context)
    }

    /// `create_design_page`: see the module documentation. Returns as soon as the page loads;
    /// its progress arrives as `design_event`s.
    pub(super) fn cmd_create_design_page(&mut self, params: &Value) -> Result<Value, String> {
        let text = |key: &str| params.get(key).and_then(Value::as_str).map(str::to_owned);
        let tab_id = text("tabId").ok_or("missing tabId")?;
        let host_url = text("hostUrl").ok_or("missing hostUrl")?;
        let host_html = text("hostHtml").ok_or("missing hostHtml")?;
        let relay_prefix = text("relayPrefix").filter(|p| p.len() >= 32).ok_or("missing relayPrefix")?;
        let src = text("src").ok_or("missing src")?;
        let file_host = match params.get("kind").and_then(Value::as_str) {
            Some("file") => Some(design_host(&src).ok_or("A file page needs an aiden-design: address.")?),
            Some("app") => None,
            _ => return Err("missing kind".to_owned()),
        };
        self.set_design_own_ports(params);
        self.close_design_page(&tab_id);
        if let Some(old) = self.tabs.remove(&tab_id) {
            old.host.close_browser(1);
        }
        let number = |key: &str, default: f64| params.get(key).and_then(Value::as_f64).unwrap_or(default);
        let width_pt = number("width", 1024.0).clamp(16.0, 8192.0) as f32;
        let height_pt = number("height", 720.0).clamp(16.0, 8192.0) as f32;
        let scale = number("scale", 1.0).clamp(1.0, 3.0) as f32;
        let view_state = Arc::new(Mutex::new(ViewRectState { width_pt, height_pt, scale }));
        let last_frame = Arc::new(Mutex::new(None));
        let stream_frames = Arc::new(AtomicBool::new(true));
        let meta = Arc::new(Mutex::new(TabMeta { url: src.clone(), ..Default::default() }));
        let shared = Arc::new(DesignShared {
            tab_id: tab_id.clone(),
            file_host,
            host_url: host_url.clone(),
            host_html,
            relay_prefix,
            bridge: text("bridge"),
            sink: self.sink.clone(),
            next: AtomicU64::new(1),
            documents: AtomicU64::new(0),
            document_nonce: Mutex::default(),
            child_status: AtomicI32::new(0),
            nets: Mutex::default(),
            fetches: Mutex::default(),
            rewrites: Mutex::default(),
            context: Mutex::default(),
            seen: Mutex::default(),
            closed: AtomicBool::new(false),
        });
        let mut client = SidecarTabClient::new(
            TabRenderHandler::new(
                tab_id.clone(),
                Arc::clone(&view_state),
                Arc::clone(&last_frame),
                Arc::new(AtomicU64::new(0)),
                Arc::clone(&stream_frames),
                self.sink.clone(),
            ),
            DesignDisplayHandler::new(Arc::clone(&shared)),
            DesignLoadHandler::new(Arc::clone(&shared)),
            DesignRequestHandler::new(Arc::clone(&shared), Arc::clone(&meta)),
            TabPermissionHandler::new(),
            TabDialogHandler::new(),
            TabLifeSpanHandler::new(tab_id.clone(), None, None),
            NoDownloads::new(),
            TabFindHandler::new(
                tab_id.clone(),
                Arc::new(AtomicU32::new(0)),
                Arc::new(AtomicU32::new(0)),
                self.sink.clone(),
            ),
            None,
        );
        let mut context = self.design_context()?;
        // Chromium asks before a page that is not on this machine loads one that is, and the host
        // page came from memory, so it counts as neither. Only that page, only in this session.
        // The app's documents come through a handler too, so its origin needs the same.
        let host_origin = CefString::from(host_url.as_str());
        for origin in [host_origin.clone(), CefString::from(src.as_str())] {
            context.set_content_setting(
                Some(&origin),
                Some(&host_origin),
                cef::ContentSettingTypes::LOOPBACK_NETWORK,
                cef::ContentSettingValues::ALLOW,
            );
        }
        let mut window = WindowInfo::default().set_as_windowless(Default::default());
        window.shared_texture_enabled = 0;
        window.external_begin_frame_enabled = 0;
        let settings =
            BrowserSettings { windowless_frame_rate: 30, background_color: BASE_BG_COLOR, ..Default::default() };
        let extra = cef::dictionary_value_create().inspect(|d| {
            d.set_bool(Some(&CefString::from("aiden.print_gated")), 1);
        });
        *lock(&shared.context) = Some(context.clone());
        let browser = cef::browser_host_create_browser_sync(
            Some(&window),
            Some(&mut client),
            Some(&CefString::from("")),
            Some(&settings),
            extra.clone().as_mut(),
            Some(&mut context),
        )
        .ok_or("CEF failed to create the design page")?;
        let host = browser.host().ok_or("CEF browser has no host")?;
        let replies = Arc::new(Mutex::new(HashMap::new()));
        // Tracks the app's iframe too, for a script that is to run in it.
        let frames = crate::handlers::SharedFrameTracking::default();
        let mut observer = TabCdpObserver::new(Arc::clone(&replies), Arc::clone(&frames), None, None);
        let registration = host.add_dev_tools_message_observer(Some(&mut observer));
        host.was_resized();
        let managed = ManagedTab {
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
            profile_id: "aiden-design-pages".to_owned(),
            background_throttling: true,
            frames,
            runtime_sessions: HashSet::new(),
            hidden: false,
            popups: None,
        };
        let frame = managed.browser.main_frame().ok_or("CEF browser has no main frame")?;
        self.design.shared.insert(tab_id.clone(), shared);
        self.slot_sizes.insert(tab_id.clone(), (width_pt, height_pt));
        self.tabs.insert(tab_id, managed);
        frame.load_url(Some(&CefString::from(host_url.as_str())));
        Ok(json!({ "ok": true }))
    }

    fn set_design_own_ports(&self, params: &Value) {
        if let Some(ports) = params.get("ownPorts").and_then(Value::as_array) {
            *lock(&self.design.own_ports) =
                ports.iter().filter_map(Value::as_u64).filter_map(|p| u16::try_from(p).ok()).collect();
        }
    }

    /// A design page closed: nothing it asked for is answered any more.
    pub(super) fn close_design_page(&mut self, tab_id: &str) {
        if let Some(shared) = self.design.shared.remove(tab_id) {
            shared.close();
        }
    }

    /// The app's answers and posts. A page that closed meanwhile has nothing left to answer.
    pub(super) fn cmd_design_message(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        let done = || Ok(json!({ "ok": true }));
        if method == "design_own_ports" {
            self.set_design_own_ports(params);
            return done();
        }
        let tab_id = params.get("tabId").and_then(Value::as_str).ok_or("missing tabId")?;
        let Some(shared) = self.design.shared.get(tab_id) else { return done() };
        match method {
            "design_net_reply" => {
                let id = params.get("id").and_then(Value::as_u64).ok_or("missing id")?;
                let callback = lock(&shared.nets).remove(&id);
                if let Some(callback) = callback {
                    if params.get("allow").and_then(Value::as_bool) == Some(true) {
                        callback.cont();
                    } else {
                        callback.cancel();
                    }
                }
                done()
            }
            "design_fetch_reply" => {
                let id = params.get("id").and_then(Value::as_u64).ok_or("missing id")?;
                let fetch = lock(&shared.fetches).remove(&id);
                if let Some(fetch) = fetch {
                    let bytes = params
                        .get("bodyBase64")
                        .and_then(Value::as_str)
                        .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
                        .unwrap_or_default();
                    *lock(&fetch.body) = Body {
                        status: params.get("status").and_then(Value::as_i64).map_or(500, |s| s as i32),
                        headers: header_pairs(params.get("headers")),
                        bytes,
                        ..Body::default()
                    };
                    fetch.callback.cont();
                }
                done()
            }
            "design_headers_reply" => {
                let id = params.get("id").and_then(Value::as_u64).ok_or("missing id")?;
                let document = lock(&shared.rewrites).remove(&id);
                if let Some(document) = document {
                    if params.get("headers").is_some_and(Value::is_array) {
                        lock(&document.body).headers = header_pairs(params.get("headers"));
                    }
                    document.callback.cont();
                }
                done()
            }
            "design_post" => {
                let script = params.get("script").and_then(Value::as_str).ok_or("missing script")?;
                let Some(tab) = self.tabs.get(tab_id) else { return done() };
                // Keys reach an iframe only while the view around it has the focus as well.
                if let Some(focused) = params.get("focus").and_then(Value::as_bool) {
                    tab.host.set_focus(i32::from(focused));
                }
                if let Some(frame) = tab.browser.main_frame() {
                    frame.execute_java_script(Some(&CefString::from(script)), None, 0);
                }
                done()
            }
            other => Err(format!("Unknown sidecar method: {other}")),
        }
    }
}

fn header_pairs(value: Option<&Value>) -> Vec<(String, String)> {
    value
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|pair| Some((pair.get(0)?.as_str()?.to_owned(), pair.get(1)?.as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_page_stays_on_its_own_host() {
        let pin = Some("grant1");
        assert_eq!(navigation_rule(pin, "aiden-design://grant1/other.html"), Navigation::Allow);
        for url in ["aiden-design://grant2/x.html", "http://127.0.0.1:1/", "about:blank", "data:text/html,x"] {
            assert_eq!(navigation_rule(pin, url), Navigation::Refuse, "{url}");
        }
        assert_eq!(request_rule(pin, "aiden-design://grant1/a.css"), RequestRule::Allow);
        assert_eq!(request_rule(pin, "data:image/png;base64,AA"), RequestRule::Allow);
        assert_eq!(request_rule(pin, "http://127.0.0.1:4/a.css"), RequestRule::Refuse);
        assert_eq!(request_rule(pin, "https://example.com/a.css"), RequestRule::Refuse);
    }

    #[test]
    fn an_app_page_asks_about_http_and_reaches_no_other_scheme() {
        assert_eq!(navigation_rule(None, "http://localhost:5173/a"), Navigation::Ask);
        assert_eq!(navigation_rule(None, "https://example.com/"), Navigation::Ask);
        assert_eq!(navigation_rule(None, "blob:http://localhost:5173/id"), Navigation::Allow);
        for url in ["blob:https://example.com/id", "file:///etc/passwd", "mailto:a@b.c", "aiden-design://grant1/x"] {
            assert_eq!(navigation_rule(None, url), Navigation::Refuse, "{url}");
        }
        assert_eq!(request_rule(None, "aiden-design://grant1/x"), RequestRule::Refuse);
        assert_eq!(request_rule(None, "file:///etc/passwd"), RequestRule::Refuse);
        assert_eq!(request_rule(None, "http://localhost:5173/x.js"), RequestRule::Ask);
    }
}
