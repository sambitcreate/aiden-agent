//! Cookie management over CEF's `CefCookieManager` (list, set, delete, clear).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cef::rc::Rc as _;
use cef::{
    Basetime, CefString, CompletionCallback, Cookie, CookieManager, CookiePriority, CookieSameSite, CookieVisitor,
    DeleteCookiesCallback, ImplCompletionCallback, ImplCookieManager, ImplCookieVisitor, ImplDeleteCookiesCallback,
    ImplRequestContext, ImplSetCookieCallback, RequestContext, SetCookieCallback, WrapCompletionCallback,
    WrapCookieVisitor, WrapDeleteCookiesCallback, WrapSetCookieCallback, wrap_completion_callback, wrap_cookie_visitor,
    wrap_delete_cookies_callback, wrap_set_cookie_callback,
};

use crate::protocol::WireCookie;

const WINDOWS_EPOCH_OFFSET_SECS: f64 = 11_644_473_600.0;

fn pump_until<F: Fn() -> bool>(done: F, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while !done() && Instant::now() < deadline {
        cef::do_message_loop_work();
        #[cfg(target_os = "macos")]
        crate::mac_app::pump_run_loop(0.004);
        #[cfg(not(target_os = "macos"))]
        std::thread::sleep(Duration::from_millis(4));
    }
}

fn cookie_manager(ctx: Option<&RequestContext>) -> Option<CookieManager> {
    if let Some(c) = ctx {
        c.cookie_manager(None)
    } else {
        cef::request_context_get_global_context().and_then(|g| g.cookie_manager(None))
    }
}

wrap_cookie_visitor! {
    struct CollectCookiesVisitor {
        out: Arc<Mutex<Vec<WireCookie>>>,
        done: Arc<std::sync::atomic::AtomicBool>,
    }

    impl CookieVisitor {
        fn visit(
            &self,
            cookie: Option<&Cookie>,
            count: ::std::os::raw::c_int,
            total: ::std::os::raw::c_int,
            _delete_cookie: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            if let Some(c) = cookie {
                let expires = if c.has_expires != 0 {
                    let secs = (c.expires.val as f64) / 1_000_000.0 - WINDOWS_EPOCH_OFFSET_SECS;
                    if secs.is_finite() { Some(secs) } else { None }
                } else {
                    None
                };
                self.out.lock().unwrap_or_else(|e| e.into_inner()).push(WireCookie {
                    name: c.name.to_string(),
                    value: c.value.to_string(),
                    domain: c.domain.to_string(),
                    path: c.path.to_string(),
                    secure: c.secure != 0,
                    http_only: c.httponly != 0,
                    expires,
                    url: None,
                    same_site: None,
                });
            }
            if count + 1 >= total {
                self.done.store(true, std::sync::atomic::Ordering::Release);
            }
            1
        }
    }
}

impl Drop for CollectCookiesVisitor {
    fn drop(&mut self) {
        self.done.store(true, std::sync::atomic::Ordering::Release);
    }
}

wrap_set_cookie_callback! {
    struct SetDoneCallback {
        done: Arc<std::sync::atomic::AtomicBool>,
        ok: Arc<std::sync::atomic::AtomicBool>,
    }

    impl SetCookieCallback {
        fn on_complete(&self, success: ::std::os::raw::c_int) {
            self.ok.store(success != 0, std::sync::atomic::Ordering::Release);
            self.done.store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

wrap_delete_cookies_callback! {
    struct DeleteDoneCallback {
        done: Arc<std::sync::atomic::AtomicBool>,
    }

    impl DeleteCookiesCallback {
        fn on_complete(&self, _num_deleted: ::std::os::raw::c_int) {
            self.done.store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

/// Waits until `ctx` can hold cookies: a new on-disk profile is read in after its context is made.
pub fn ready(ctx: &RequestContext) -> Result<(), String> {
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    drop(ctx.cookie_manager(Some(&mut CompletionDone::new(Arc::clone(&done)))));
    pump_until(|| done.load(std::sync::atomic::Ordering::Acquire), Duration::from_secs(5));
    let opened = done.load(std::sync::atomic::Ordering::Acquire);
    opened.then_some(()).ok_or_else(|| "The browser profile could not be opened.".to_owned())
}

pub fn list_cookies(ctx: Option<&RequestContext>, url: Option<&str>) -> Vec<WireCookie> {
    let Some(mgr) = cookie_manager(ctx) else { return Vec::new() };
    let out = Arc::new(Mutex::new(Vec::new()));
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut visitor = CollectCookiesVisitor::new(Arc::clone(&out), Arc::clone(&done));
    let started = match url {
        Some(u) if !u.is_empty() => mgr.visit_url_cookies(Some(&CefString::from(u)), 1, Some(&mut visitor)) != 0,
        _ => mgr.visit_all_cookies(Some(&mut visitor)) != 0,
    };
    if started {
        pump_until(|| done.load(std::sync::atomic::Ordering::Acquire), Duration::from_secs(3));
    }
    out.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn set_cookie(ctx: Option<&RequestContext>, cookie: &WireCookie) -> bool {
    let Some(mgr) = cookie_manager(ctx) else { return false };
    let bare = cookie.domain.trim_start_matches('.');
    let path = if cookie.path.starts_with('/') { cookie.path.as_str() } else { "/" };
    let url = match cookie.url.as_deref().filter(|u| !u.is_empty()) {
        // An imported cookie names its URL; an empty domain keeps it host-only.
        Some(url) => url.to_owned(),
        None if bare.is_empty() => return false,
        None => format!("{}://{bare}{path}", if cookie.secure { "https" } else { "http" }),
    };
    let same_site = match cookie.same_site.as_deref() {
        Some("no_restriction") => cef::sys::cef_cookie_same_site_t::CEF_COOKIE_SAME_SITE_NO_RESTRICTION,
        Some("strict") => cef::sys::cef_cookie_same_site_t::CEF_COOKIE_SAME_SITE_STRICT_MODE,
        Some("unspecified") => cef::sys::cef_cookie_same_site_t::CEF_COOKIE_SAME_SITE_UNSPECIFIED,
        _ => cef::sys::cef_cookie_same_site_t::CEF_COOKIE_SAME_SITE_LAX_MODE,
    };
    let cef_cookie = Cookie {
        name: CefString::from(cookie.name.as_str()),
        value: CefString::from(cookie.value.as_str()),
        domain: CefString::from(cookie.domain.as_str()),
        path: CefString::from(path),
        secure: i32::from(cookie.secure),
        httponly: i32::from(cookie.http_only),
        has_expires: i32::from(cookie.expires.is_some()),
        expires: Basetime { val: cookie.expires.map_or(0, |s| ((s + WINDOWS_EPOCH_OFFSET_SECS) * 1_000_000.0) as i64) },
        same_site: CookieSameSite::from(same_site),
        priority: CookiePriority::from(cef::sys::cef_cookie_priority_t::CEF_COOKIE_PRIORITY_MEDIUM),
        ..Default::default()
    };
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ok = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut cb = SetDoneCallback::new(Arc::clone(&done), Arc::clone(&ok));
    if mgr.set_cookie(Some(&CefString::from(url.as_str())), Some(&cef_cookie), Some(&mut cb)) == 0 {
        return false;
    }
    pump_until(|| done.load(std::sync::atomic::Ordering::Acquire), Duration::from_secs(3));
    let _ = mgr.flush_store(None);
    ok.load(std::sync::atomic::Ordering::Acquire)
}

pub fn delete_cookies(ctx: Option<&RequestContext>, url: &str, name: &str) {
    let Some(mgr) = cookie_manager(ctx) else { return };
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut cb = DeleteDoneCallback::new(Arc::clone(&done));
    let url_s = (!url.is_empty()).then(|| CefString::from(url));
    let name_s = (!name.is_empty()).then(|| CefString::from(name));
    if mgr.delete_cookies(url_s.as_ref(), name_s.as_ref(), Some(&mut cb)) != 0 {
        pump_until(|| done.load(std::sync::atomic::Ordering::Acquire), Duration::from_secs(3));
        let _ = mgr.flush_store(None);
    }
}

wrap_completion_callback! {
    struct CompletionDone {
        done: Arc<std::sync::atomic::AtomicBool>,
    }

    impl CompletionCallback {
        fn on_complete(&self) {
            self.done.store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

/// Starts writing the cookies of the app's own store and of `contexts` to disk. Each answer turns true
/// once its store is written.
pub fn flush_all<'a>(contexts: impl Iterator<Item = &'a RequestContext>) -> Vec<Arc<std::sync::atomic::AtomicBool>> {
    let managers = std::iter::once(None).chain(contexts.map(Some)).filter_map(cookie_manager);
    let flush = |manager: CookieManager| {
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let started = manager.flush_store(Some(&mut CompletionDone::new(Arc::clone(&done)))) != 0;
        started.then_some(done)
    };
    managers.filter_map(flush).collect()
}

/// Run one `CefRequestContext` call that reports completion, and pump until it does.
fn complete(start: impl FnOnce(&mut CompletionCallback), what: &str) -> Result<(), String> {
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut cb = CompletionDone::new(Arc::clone(&done));
    start(&mut cb);
    pump_until(|| done.load(std::sync::atomic::Ordering::Acquire), Duration::from_secs(5));
    if done.load(std::sync::atomic::Ordering::Acquire) { Ok(()) } else { Err(format!("Clearing {what} timed out.")) }
}

/// `session.clearAuthCache()`: HTTP Basic/NTLM credentials of a request context.
pub fn clear_auth_cache(ctx: &RequestContext) -> Result<(), String> {
    complete(|cb| ctx.clear_http_auth_credentials(Some(cb)), "the private session's sign-ins")
}

/// The connection half of `session.clearCache()`: pooled sockets and their cached TLS state.
pub fn close_connections(ctx: &RequestContext) -> Result<(), String> {
    complete(|cb| ctx.close_all_connections(Some(cb)), "the private session's connections")?;
    complete(|cb| ctx.clear_certificate_exceptions(Some(cb)), "the private session's certificate exceptions")
}
