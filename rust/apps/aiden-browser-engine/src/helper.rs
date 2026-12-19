//! CEF subprocess handler (`AidenHelperCefApp` + `AidenHelperRenderProcessHandler`).
//!
//! Runs inside sandboxed renderer, GPU, and utility subprocesses. Locks `window.print()` on
//! agent/snapshot browsers so pages cannot stall the offscreen engine with a native print dialog.

use cef::rc::Rc as _;
use cef::{
    App, Browser, CefString, DictionaryValue, Frame, ImplApp, ImplBrowser, ImplDictionaryValue,
    ImplRenderProcessHandler, ImplV8Context, RenderProcessHandler, SchemeRegistrar, V8Context, WrapApp,
    WrapRenderProcessHandler, wrap_app, wrap_render_process_handler,
};

static PRINT_GATED: std::sync::Mutex<Vec<i32>> = std::sync::Mutex::new(Vec::new());

const PRINT_LOCK_JS: &str = r#"(function(){
  var p = globalThis.print;
  if (typeof p !== "function") return;
  Object.defineProperty(globalThis, "print", {
    value: new Proxy(p, { apply: function() { return undefined; } }),
    writable: false, configurable: false, enumerable: true
  });
})();"#;

fn lock_print(browser: Option<&Browser>, context: Option<&V8Context>) {
    let (Some(browser), Some(ctx)) = (browser, context) else { return };
    if !PRINT_GATED.lock().unwrap_or_else(|e| e.into_inner()).contains(&browser.identifier()) || ctx.enter() == 0 {
        return;
    }
    let (mut retval, mut exception) = (None, None);
    let _ = ctx.eval(
        Some(&CefString::from(PRINT_LOCK_JS)),
        Some(&CefString::from("aiden-print-lock.js")),
        1,
        Some(&mut retval),
        Some(&mut exception),
    );
    let _ = ctx.exit();
}

wrap_render_process_handler! {
    struct AidenHelperRenderProcessHandler;

    impl RenderProcessHandler {
        fn on_browser_created(&self, browser: Option<&mut Browser>, extra_info: Option<&mut DictionaryValue>) {
            let gated = extra_info.is_some_and(|d| d.bool(Some(&CefString::from("aiden.print_gated"))) != 0);
            if let Some(b) = browser.as_deref().filter(|_| gated) {
                PRINT_GATED.lock().unwrap_or_else(|e| e.into_inner()).push(b.identifier());
            }
        }

        fn on_browser_destroyed(&self, browser: Option<&mut Browser>) {
            if let Some(b) = browser {
                let id = b.identifier();
                PRINT_GATED.lock().unwrap_or_else(|e| e.into_inner()).retain(|g| *g != id);
            }
        }

        fn on_context_created(
            &self,
            browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            context: Option<&mut V8Context>,
        ) {
            lock_print(browser.as_deref(), context.as_deref());
        }
    }
}

wrap_app! {
    pub struct AidenHelperCefApp;

    impl App {
        fn on_register_custom_schemes(&self, registrar: Option<&mut SchemeRegistrar>) {
            crate::design_scheme::register(registrar);
        }

        fn render_process_handler(&self) -> Option<RenderProcessHandler> {
            Some(AidenHelperRenderProcessHandler::new())
        }
    }
}

pub fn new_helper_app() -> App {
    AidenHelperCefApp::new()
}
