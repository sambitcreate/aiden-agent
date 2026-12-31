//! port-of: tests/e2e/bot-browser.spec.ts
//!
//! Drives the real desktop `AppHarness` + `App.services.browser` (`BrowserService`) +
//! `App.services.bots.runtime.browser_service` (`AidenBrowserBotService::with_live_browser` and
//! the desktop credential-boundary port) + `App.services.bots.delete_bot` (`DesktopBots` ->
//! `BotApplicationService` -> `BrowserService::clear_bot_profile`) + `create_bot_browser`
//! (`BotBrowser` tools), with a deterministic in-process `BrowserEngine` fixture. The fixture only
//! stands in for Chromium's page/CDP/screenshot responses; profile selection, boundary snapshots,
//! typing/key refusals, locator/probe guards, holds, released-tab protection and delete clean-up
//! all run through the real desktop services and production `aiden-browser` boundary code.
//!
//! Zero external network calls, zero host windows, and no real macOS Keychain touches: the harness
//! profile uses its in-memory keyring and the fixture engine serves loopback pages in-process.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::ToolUpdates;
use aiden_bot_runtime::bot_browser_tools::{
    BOT_BROWSER_HELD_TAB_TITLE, BotBrowserDeps, BotBrowserTurn, create_bot_browser,
};
use aiden_bot_runtime::bot_browser_types::{
    BotBrowserCommandContext, BotBrowserOwner, BotBrowserService, BrowserProbeTarget,
};
use aiden_bots::browser::{
    bot_browser_partition, bot_browser_profile_id, bot_id_of_browser_profile, is_bot_browser_profile_id,
};
use aiden_bots::types::BotCreateInput;
use aiden_browser::credential_boundary::{
    BROWSER_BELONGS_TO_BOT, BROWSER_BOUNDARY_ACTION_REFUSED, BROWSER_COVERED_TARGET,
    BROWSER_HELD_FIELDS_UNAVAILABLE_TITLE, BROWSER_HELD_TAB_REFUSED, BROWSER_IMAGE_MASKED_NOTE,
    BROWSER_IMAGE_OMITTED_FRAME, BROWSER_SENSITIVE_TYPING_REFUSED, BROWSER_STATE_SELECTOR_REFUSED,
    BROWSER_VALUE_SELECTOR_REFUSED, BROWSER_XPATH_SELECTOR_REFUSED, HELD_FIELDS_UNOBSERVED,
};
use aiden_browser::credential_fields::CdpDomNode;
use aiden_browser::engine::{
    BrowserEngine, BrowserEngineError, EngineNavEvent, EnginePageInfo, EnginePageUpdate, UserAction,
};
use aiden_browser::policies::CssRect;
use aiden_browser::types::{
    BrowserBounds, BrowserElement, BrowserHoldReason, BrowserImage, BrowserSnapshot, BrowserTab,
};
use aiden_core::Platform;
use aiden_e2e::{AppHarness, Options};
use aiden_pi_ai::types::Content;
use base64::Engine as _;
use serde_json::{Value, json};

const BOT: &str = "bot:ada";
const BOT_WORKSPACE: &str = "bot-home-ada";
const PERSON_WORKSPACE: &str = "person";
const BOT_PROFILE: &str = "bot:bot:ada";
const ORIGIN: &str = "http://127.0.0.1:40127";
const RED: [u8; 3] = [255, 0, 0];

/* ───────────────────────── deterministic browser engine ───────────────────────── */

#[derive(Clone)]
struct EnginePage {
    profile_id: String,
    url: String,
    title: String,
    /// Set when the page's "show password" toggle turned the field into plain text.
    revealed: bool,
}

#[derive(Default)]
pub(crate) struct FixtureBrowserEngine {
    pages: Mutex<HashMap<String, EnginePage>>,
    /// `profile_id -> (cookie_name -> cookie_value)`.
    cookies: Mutex<HashMap<String, BTreeMap<String, String>>>,
    /// Whether the focused element is a password field (for press-x typing guards).
    focused_sensitive: Mutex<bool>,
    /// The presses, keys and words that reached a page, in order.
    effects: Mutex<Vec<String>>,
    /// Tells of each page it opens only as the real engine does ([`Self::reporting`]).
    reports: bool,
    updates: Mutex<HashMap<String, EnginePageUpdate>>,
    events: Mutex<HashMap<String, Vec<EngineNavEvent>>>,
    /// The page hides its elements: an action waits for its target.
    hides: AtomicBool,
    /// How often an action looked for its target.
    looks: AtomicUsize,
}

impl FixtureBrowserEngine {
    /// Like the shipped engine: a page that moves shows up in the ordered navigation events and in the
    /// latest update alone, and a navigation answers before it is over.
    pub(crate) fn reporting() -> Self {
        Self { reports: true, ..Self::default() }
    }

    /// The page goes somewhere by itself: a redirect, a link, a script.
    pub(crate) fn page_goes_to(&self, tab_id: &str, url: &str) {
        let profile_id = self.current_page(tab_id).profile_id;
        self.visit(tab_id, &profile_id, url);
    }

    /// The page's process goes away (`render-process-gone`).
    fn page_crashes(&self, tab_id: &str) {
        let params = json!({ "tabId": tab_id, "kind": "gone", "crashed": true });
        let gone = EngineNavEvent::from_params(&params).expect("a crash").1;
        self.events.lock().unwrap().entry(tab_id.to_owned()).or_default().push(gone);
    }

    pub(crate) fn hide_elements(&self, hidden: bool) {
        self.hides.store(hidden, Ordering::SeqCst);
    }

    pub(crate) fn looks(&self) -> usize {
        self.looks.load(Ordering::SeqCst)
    }

    fn report(&self, tab_id: &str, info: &EnginePageInfo) {
        let event = |kind: &str| {
            let params = json!({ "tabId": tab_id, "kind": kind, "url": info.url });
            EngineNavEvent::from_params(&params).expect("a navigation event").1
        };
        // The events last: whoever waits for the page to finish finds its update.
        let mut updates = self.updates.lock().unwrap();
        let count = updates.get(tab_id).map_or(1, |update| update.seq + 1);
        let update = EnginePageUpdate {
            info: info.clone(),
            loading: false,
            error: None,
            crashed: false,
            seq: count,
            navigation_sequence: count,
            committed_navigation: count,
            crashes: 0,
        };
        updates.insert(tab_id.to_owned(), update);
        let mut events = self.events.lock().unwrap();
        events.entry(tab_id.to_owned()).or_default().extend(["start", "commit", "finish", "stop"].map(event));
    }

    /// What reached a page since the last look.
    pub(crate) fn take_effects(&self) -> Vec<String> {
        std::mem::take(&mut *self.effects.lock().unwrap())
    }

    fn effect(&self, what: String) {
        self.effects.lock().unwrap().push(what);
    }

    fn visit(&self, tab_id: &str, profile_id: &str, raw_url: &str) -> EnginePageInfo {
        let parsed = url::Url::parse(raw_url).ok();
        if let Some(url) = &parsed
            && url.path() == "/sign-in"
            && let Some(who) = url.query_pairs().find(|(k, _)| k == "who").map(|(_, v)| v.to_string())
        {
            self.cookies.lock().unwrap().entry(profile_id.to_owned()).or_default().insert("sid".to_owned(), who);
        }
        let title = match parsed.as_ref().map(|u| u.path()) {
            Some("/callback") => "Signing in".to_owned(),
            _ => "Fixture".to_owned(),
        };
        let url = parsed.as_ref().map(|u| u.to_string()).unwrap_or_else(|| raw_url.to_owned());
        self.pages.lock().unwrap().insert(
            tab_id.to_owned(),
            EnginePage { profile_id: profile_id.to_owned(), url: url.clone(), title: title.clone(), revealed: false },
        );
        let info = EnginePageInfo { url, title, can_go_back: false, can_go_forward: false };
        if self.reports {
            self.report(tab_id, &info);
        }
        info
    }

    fn cookie_names(&self, profile_id: &str) -> Vec<String> {
        self.cookies
            .lock()
            .unwrap()
            .get(profile_id)
            .map(|jar| jar.iter().map(|(k, v)| format!("{k}={v}")).collect())
            .unwrap_or_default()
    }

    fn page_info(&self, tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        let pages = self.pages.lock().unwrap();
        let page =
            pages.get(tab_id).ok_or_else(|| BrowserEngineError::CommandFailed(format!("unknown tab {tab_id}")))?;
        Ok(EnginePageInfo {
            url: page.url.clone(),
            title: page.title.clone(),
            can_go_back: false,
            can_go_forward: false,
        })
    }

    fn current_page(&self, tab_id: &str) -> EnginePage {
        self.pages.lock().unwrap().get(tab_id).cloned().unwrap_or_else(|| EnginePage {
            profile_id: "default".to_owned(),
            url: "about:blank".to_owned(),
            title: "Fixture".to_owned(),
            revealed: false,
        })
    }

    /// The page's "show password" toggle turns the `<input type=password>` into `type=text`.
    fn show_fields(&self, tab_id: &str) {
        if let Some(page) = self.pages.lock().unwrap().get_mut(tab_id) {
            page.revealed = true;
        }
    }

    fn page_path(page: &EnginePage) -> String {
        url::Url::parse(&page.url).ok().map(|u| u.path().to_owned()).unwrap_or_default()
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> CssRect {
        CssRect { x, y, width, height }
    }

    fn boxes(page: &EnginePage) -> Vec<(i64, CssRect)> {
        match Self::page_path(page).as_str() {
            "/login" => vec![
                (CONTROL, Self::rect(20.0, 300.0, 240.0, 44.0)),
                (PASSWORD, Self::rect(20.0, 20.0, 240.0, 44.0)),
                (OTP, Self::rect(20.0, 100.0, 240.0, 44.0)),
                (CARD, Self::rect(20.0, 180.0, 240.0, 44.0)),
            ],
            "/reveal" => {
                vec![(PASSWORD, Self::rect(20.0, 20.0, 240.0, 44.0)), (CONTROL, Self::rect(20.0, 100.0, 240.0, 44.0))]
            }
            "/framed" => vec![(FRAME, Self::rect(0.0, 60.0, 300.0, 200.0))],
            _ => Vec::new(),
        }
    }

    fn dom_tree(page: &EnginePage) -> CdpDomNode {
        match Self::page_path(page).as_str() {
            "/login" => document(vec![
                element(CONTROL, "DIV", "div", &[("id", "control")]),
                element(
                    PASSWORD,
                    "INPUT",
                    "input",
                    &[("id", "password"), ("type", "password"), ("aria-label", "Password")],
                ),
                element(
                    OTP,
                    "INPUT",
                    "input",
                    &[("id", "otp"), ("autocomplete", "one-time-code"), ("aria-label", "Code")],
                ),
                element(
                    CARD,
                    "INPUT",
                    "input",
                    &[("id", "card"), ("autocomplete", "cc-number"), ("aria-label", "Card")],
                ),
                element(NOTE, "INPUT", "input", &[("id", "note"), ("aria-label", "Note")]),
                element(PAY, "BUTTON", "button", &[("id", "pay")]),
            ]),
            "/reveal" => document(vec![
                element(CONTROL, "DIV", "div", &[("id", "control")]),
                element(
                    PASSWORD,
                    "INPUT",
                    "input",
                    &[
                        ("id", "secret"),
                        ("type", if page.revealed { "text" } else { "password" }),
                        ("aria-label", "Password"),
                    ],
                ),
            ]),
            "/framed" => document(vec![element(FRAME, "IFRAME", "iframe", &[("title", "Pay")])]),
            _ => document(Vec::new()),
        }
    }

    fn cdp_call(&self, tab_id: &str, method: &str, params: &Value) -> Result<Value, String> {
        let page = self.current_page(tab_id);
        match method {
            "DOM.getDocument" => Ok(json!({ "root": Self::dom_tree(&page) })),
            "DOM.getContentQuads" => {
                let id = params.get("backendNodeId").and_then(Value::as_i64).unwrap_or_default();
                let rect = Self::boxes(&page)
                    .into_iter()
                    .find(|(node, _)| *node == id)
                    .map(|(_, rect)| rect)
                    .ok_or_else(|| "Could not compute content quads.".to_owned())?;
                let x2 = rect.x + rect.width;
                let y2 = rect.y + rect.height;
                Ok(json!({ "quads": [[rect.x, rect.y, x2, rect.y, x2, y2, rect.x, y2]] }))
            }
            "Page.getFrameTree" => Ok(json!({ "frameTree": { "frame": { "id": "frame-1" } } })),
            "Page.createIsolatedWorld" => Ok(json!({ "executionContextId": 7 })),
            "DOM.resolveNode" => Ok(json!({ "object": { "objectId": "aiden-field-object" } })),
            "Runtime.callFunctionOn" | "Runtime.releaseObjectGroup" | "DOM.disable" => Ok(json!({})),
            other => Err(format!("unexpected CDP method {other}")),
        }
    }

    /// Answers the isolated-world expressions the production boundary, page actions and probe emit.
    /// `#password`/`#secret` stand for Chromium's DOM/element hit testing; the production Rust code
    /// decides masking, scrubbing, selector refusal and typing/key guards.
    fn evaluate(&self, tab_id: &str, expression: &str) -> Result<Value, String> {
        let page = self.current_page(tab_id);
        let path = Self::page_path(&page);
        if expression.contains("Boolean(globalThis.__aidenPlaywright)") {
            return Ok(Value::Bool(true));
        }
        if expression.contains("innerWidth") {
            return Ok(json!({
                "width": 800.0,
                "height": 600.0,
                "scale": 1.0,
                "scrollX": 0.0,
                "scrollY": 0.0
            }));
        }
        if expression.contains("__aidenCursorElement") {
            return Ok(Value::Bool(false));
        }
        // `browserBoundaryLocatorExpression` refuses `[selected]`/`[checked]` attribute tests on a
        // card field inside the page; the fixture answers that page-side error here.
        if expression.contains("nth-child(5)[selected]") || expression.contains("nth-child(6)[selected]") {
            return Err(format!("Error: {BROWSER_STATE_SELECTOR_REFUSED}"));
        }
        if expression.contains("const raw=") {
            if expression.contains("\"#secret\"") || expression.contains("\"#password\"") {
                return Ok(json!({
                    "tag": "input",
                    "type": "password",
                    "role": "textbox",
                    "accessibleName": "Password",
                }));
            }
            if expression.contains("\"#note\"") {
                return Ok(json!({ "tag": "input", "type": "text", "role": "textbox", "accessibleName": "Note" }));
            }
            if expression.contains("Pay") {
                return Ok(json!({ "tag": "button", "role": "button", "accessibleName": "Pay" }));
            }
            return Ok(Value::Null);
        }
        if expression.contains("expectHitTarget") {
            self.looks.fetch_add(1, Ordering::SeqCst);
            if self.hides.load(Ordering::SeqCst) {
                return Err("Error: Element is hidden or disabled.".to_owned());
            }
            if path == "/covered" {
                return Err(format!("Error: {BROWSER_COVERED_TARGET}"));
            }
            let sensitive = expression.contains("\"#password\"") || expression.contains("\"#secret\"");
            if expression.contains("__aidenClickTarget=e") {
                *self.focused_sensitive.lock().unwrap() = sensitive;
            }
            let (x, y) = if expression.contains("\"#note\"") { (440.0, 42.0) } else { (140.0, 42.0) };
            return Ok(json!({ "x": x, "y": y }));
        }
        if expression.contains("setupHitTargetInterceptor") {
            return Ok(Value::Null);
        }
        if expression.contains("const guard=globalThis.__aidenClickGuard") {
            return Ok(json!("done"));
        }
        if expression.contains("if(__aidenSensitive(e))throw new Error") {
            let sensitive = expression.contains("\"#password\"") || expression.contains("\"#secret\"");
            if sensitive {
                return Err(format!("Error: {BROWSER_SENSITIVE_TYPING_REFUSED}"));
            }
            *self.focused_sensitive.lock().unwrap() = false;
            return Ok(Value::Null);
        }
        if expression.contains("const __target=null") {
            if *self.focused_sensitive.lock().unwrap() {
                return Err(format!("Error: {BROWSER_SENSITIVE_TYPING_REFUSED}"));
            }
            return Ok(Value::Bool(true));
        }
        if let Some(typed) = expression.strip_prefix("document.execCommand('insertText', false, ") {
            self.effect(format!("type {}", typed.trim_end_matches(')')));
            return Ok(Value::Null);
        }
        if expression.starts_with("(()=>{return ") {
            return Ok(Value::Bool(true));
        }
        Ok(Value::Null)
    }

    fn screenshot_image(&self, tab_id: &str) -> Result<BrowserImage, BrowserEngineError> {
        let page = self.current_page(tab_id);
        let (width, height) = (800u32, 600u32);
        let mut image = image::RgbaImage::from_pixel(width, height, image::Rgba([255, 255, 255, 255]));
        let framed = Self::page_path(&page) == "/framed";
        for (id, rect) in Self::boxes(&page) {
            if framed && id == FRAME {
                continue;
            }
            let x0 = rect.x.max(0.0) as u32;
            let y0 = rect.y.max(0.0) as u32;
            let x1 = ((rect.x + rect.width).min(f64::from(width))) as u32;
            let y1 = ((rect.y + rect.height).min(f64::from(height))) as u32;
            for y in y0..y1 {
                for x in x0..x1 {
                    image.put_pixel(x, y, image::Rgba([RED[0], RED[1], RED[2], 255]));
                }
            }
        }
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut png, image::ImageFormat::Png)
            .map_err(|error| BrowserEngineError::CommandFailed(error.to_string()))?;
        Ok(BrowserImage {
            data: base64::engine::general_purpose::STANDARD.encode(png.into_inner()),
            mime_type: "image/png".to_owned(),
            width,
            height,
        })
    }
}

impl BrowserEngine for FixtureBrowserEngine {
    fn is_running(&self) -> bool {
        true
    }

    fn reports_navigation_events(&self) -> bool {
        self.reports
    }

    fn take_navigation_events(&self, tab_id: &str) -> Vec<EngineNavEvent> {
        self.events.lock().unwrap().remove(tab_id).unwrap_or_default()
    }

    fn latest_page_update(&self, tab_id: &str) -> Option<EnginePageUpdate> {
        self.updates.lock().unwrap().get(tab_id).cloned()
    }

    fn create_page(
        &self,
        _action: UserAction,
        _workspace_id: &str,
        tab_id: &str,
        profile_id: &str,
        url: Option<&str>,
    ) -> Result<EnginePageInfo, BrowserEngineError> {
        Ok(self.visit(tab_id, profile_id, url.unwrap_or("about:blank")))
    }

    fn navigate(&self, tab_id: &str, url: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        let profile_id = self
            .pages
            .lock()
            .unwrap()
            .get(tab_id)
            .map(|p| p.profile_id.clone())
            .ok_or_else(|| BrowserEngineError::CommandFailed(format!("unknown tab {tab_id}")))?;
        Ok(self.visit(tab_id, &profile_id, url))
    }

    fn reload(&self, tab_id: &str, _ignore_cache: bool) -> Result<EnginePageInfo, BrowserEngineError> {
        self.page_info(tab_id)
    }

    fn go_back(&self, tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        self.page_info(tab_id)
    }

    fn go_forward(&self, tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        self.page_info(tab_id)
    }

    fn close_page(&self, tab_id: &str) -> Result<(), BrowserEngineError> {
        self.pages.lock().unwrap().remove(tab_id);
        Ok(())
    }

    fn snapshot(
        &self,
        tab_id: &str,
        tab: &BrowserTab,
        _include_image: bool,
    ) -> Result<BrowserSnapshot, BrowserEngineError> {
        let page = self.current_page(tab_id);
        let bounds = |y: f64| BrowserBounds { x: 20.0, y, width: 240.0, height: 44.0 };
        let (text, elements, accessibility_tree) = match Self::page_path(&page).as_str() {
            "/login" => (
                "Password Code Card Pay".to_owned(),
                vec![
                    snapshot_element(
                        "e1",
                        "input",
                        Some("textbox"),
                        "hunter2-secret",
                        "input[type=\"password\"]",
                        bounds(20.0),
                        &[("type", "password"), ("aria-label", "Password")],
                    ),
                    snapshot_element(
                        "e2",
                        "input",
                        Some("textbox"),
                        "481516",
                        "input[autocomplete=\"one-time-code\"]",
                        bounds(100.0),
                        &[("autocomplete", "one-time-code"), ("aria-label", "Code")],
                    ),
                    snapshot_element(
                        "e3",
                        "input",
                        Some("textbox"),
                        "4242424242424242",
                        "input[autocomplete=\"cc-number\"]",
                        bounds(180.0),
                        &[("autocomplete", "cc-number"), ("aria-label", "Card")],
                    ),
                    snapshot_element("e4", "button", Some("button"), "Pay", "text=Pay", bounds(300.0), &[]),
                ],
                Some(json!({
                    "nodes": [
                        {
                            "nodeId": "1",
                            "backendDOMNodeId": PASSWORD,
                            "role": { "value": "textbox" },
                            "name": { "type": "computedString", "value": "Password" },
                            "value": { "type": "string", "value": "hunter2-secret" }
                        },
                        {
                            "nodeId": "2",
                            "backendDOMNodeId": PAY,
                            "role": { "value": "button" },
                            "name": { "type": "computedString", "value": "Pay" }
                        }
                    ]
                })),
            ),
            "/reveal" => (
                "Password".to_owned(),
                vec![snapshot_element(
                    "e1",
                    "input",
                    Some("textbox"),
                    if page.revealed { "" } else { "open-sesame-77" },
                    "#secret",
                    bounds(20.0),
                    &[
                        ("id", "secret"),
                        ("type", if page.revealed { "text" } else { "password" }),
                        ("aria-label", "Password"),
                    ],
                )],
                Some(json!({
                    "nodes": [
                        {
                            "nodeId": "1",
                            "backendDOMNodeId": PASSWORD,
                            "role": { "value": "textbox" },
                            "name": { "type": "computedString", "value": "Password" },
                            "value": { "type": "string", "value": "open-sesame-77" }
                        }
                    ]
                })),
            ),
            "/framed" => ("Payment".to_owned(), Vec::new(), None),
            "/whoami" => {
                let cookies = self.cookie_names(&page.profile_id);
                let text = if cookies.is_empty() {
                    "cookie: none".to_owned()
                } else {
                    format!("cookie: {}", cookies.join("; "))
                };
                (text, Vec::new(), None)
            }
            _ => (String::new(), Vec::new(), None),
        };
        Ok(BrowserSnapshot {
            tab: tab.clone(),
            text,
            elements,
            image: None,
            image_note: None,
            diagnostics: Vec::new(),
            accessibility_tree,
            console_entries: None,
            network_entries: None,
            action_timeline: None,
        })
    }

    fn interact(&self, tab_id: &str, action: &str, params: Value) -> Result<Value, BrowserEngineError> {
        match action {
            "evaluate" => {
                let expression = params.get("expression").and_then(Value::as_str).unwrap_or_default();
                self.evaluate(tab_id, expression)
                    .map(|value| json!({ "value": value }))
                    .map_err(BrowserEngineError::CommandFailed)
            }
            "cdp" => {
                let method = params.get("method").and_then(Value::as_str).unwrap_or_default();
                let cdp_params = params.get("params").cloned().unwrap_or(Value::Null);
                self.cdp_call(tab_id, method, &cdp_params).map_err(BrowserEngineError::CommandFailed)
            }
            _ => Ok(json!({ "value": null })),
        }
    }

    fn send_mouse(
        &self,
        _tab_id: &str,
        kind: &str,
        x: f32,
        y: f32,
        _button: &str,
        _modifiers: u32,
        _click_count: i32,
    ) -> Result<(), BrowserEngineError> {
        if kind == "down" {
            self.effect(format!("click {x},{y}"));
        }
        Ok(())
    }

    fn send_key(
        &self,
        _tab_id: &str,
        kind: &str,
        key: &str,
        _text: Option<&str>,
        _modifiers: u32,
    ) -> Result<(), BrowserEngineError> {
        if kind == "down" {
            self.effect(format!("key {key}"));
        }
        Ok(())
    }

    fn screenshot(&self, tab_id: &str) -> Result<BrowserImage, BrowserEngineError> {
        self.screenshot_image(tab_id)
    }

    fn clear_profile_data(&self, profile_id: &str) -> Result<(), BrowserEngineError> {
        self.cookies.lock().unwrap().remove(profile_id);
        self.pages.lock().unwrap().retain(|_, page| page.profile_id != profile_id);
        Ok(())
    }
}

/* ───────────────────────── fixture page DOM and snapshot helpers ───────────────────────── */

const DOC: i64 = 1;
const CONTROL: i64 = 2;
const PASSWORD: i64 = 3;
const OTP: i64 = 4;
const CARD: i64 = 5;
const FRAME: i64 = 6;
const PAY: i64 = 7;
const NOTE: i64 = 8;

fn element(id: i64, node_name: &str, local_name: &str, attrs: &[(&str, &str)]) -> CdpDomNode {
    let flat: Vec<String> = attrs.iter().flat_map(|(k, v)| [(*k).to_owned(), (*v).to_owned()]).collect();
    CdpDomNode {
        backend_node_id: id,
        node_type: 1,
        node_name: node_name.to_owned(),
        local_name: Some(local_name.to_owned()),
        attributes: (!flat.is_empty()).then_some(flat),
        ..CdpDomNode::default()
    }
}

fn document(children: Vec<CdpDomNode>) -> CdpDomNode {
    CdpDomNode {
        backend_node_id: DOC,
        node_type: 9,
        node_name: "#document".to_owned(),
        children: Some(children),
        ..CdpDomNode::default()
    }
}

#[allow(clippy::too_many_arguments)]
fn snapshot_element(
    ref_id: &str,
    tag: &str,
    role: Option<&str>,
    text: &str,
    selector: &str,
    bounds: BrowserBounds,
    attrs: &[(&str, &str)],
) -> BrowserElement {
    let attributes = (!attrs.is_empty())
        .then(|| attrs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect::<BTreeMap<_, _>>());
    BrowserElement {
        ref_id: ref_id.to_owned(),
        tag: tag.to_owned(),
        role: role.map(str::to_owned),
        text: text.to_owned(),
        selector: selector.to_owned(),
        bounds,
        attributes,
        source: None,
    }
}

fn decode_png(image: &BrowserImage) -> image::RgbaImage {
    let bytes = base64::engine::general_purpose::STANDARD.decode(image.data.as_bytes()).expect("base64 PNG");
    image::load_from_memory(&bytes).expect("valid PNG").to_rgba8()
}

fn pixel(image: &image::RgbaImage, x: u32, y: u32) -> [u8; 3] {
    let p = image.get_pixel(x, y);
    [p[0], p[1], p[2]]
}

/// Close to the boundary's gray, never the field's red.
fn painted(rgb: [u8; 3]) -> bool {
    rgb.iter().all(|channel| (i32::from(*channel) - 0x8a).abs() <= 6)
}

/// Secrets found in snapshot strings, ignoring Chromium node ids and element refs.
fn leaked_in(secrets: &[&str], part: &Value) -> Vec<String> {
    fn strings(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::String(s) => out.push(s.clone()),
            Value::Array(items) => {
                for item in items {
                    strings(item, out);
                }
            }
            Value::Object(map) => {
                for (key, item) in map {
                    if matches!(key.as_str(), "nodeId" | "parentId" | "childIds" | "ref") {
                        continue;
                    }
                    strings(item, out);
                }
            }
            _ => {}
        }
    }
    let mut shown = Vec::new();
    strings(part, &mut shown);
    secrets.iter().filter(|secret| shown.iter().any(|text| text.contains(*secret))).map(|s| (*s).to_owned()).collect()
}

fn text_of(result: &aiden_agent_core::tool::AgentToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|c| match c {
            Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

/// rust-only: main's `crashTimer` runs whatever the window shows; here the window's own looks run it, so a
/// Bot's page that crashed asks for the next one, also when no browser was on screen since the start.
#[test]
fn a_bots_crashed_page_comes_back_while_no_browser_is_on_screen() {
    const HOME: &str = "bot-home-crashed";
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.finish_lm_studio_onboarding();
    let engine = Arc::new(FixtureBrowserEngine::reporting());
    let installed = Arc::clone(&engine);
    app.h.update(move |s, _| s.services.browser.set_engine_for_tests(installed));
    aiden_browser::bot_workspaces::register_bot_browser_workspace(HOME, "bot:crashed").expect("register");
    let browser = Arc::clone(&app.state().services.browser);
    let page = format!("{ORIGIN}/page");
    let opened = browser.create_tab(UserAction::explicit(), HOME, Some(&page), None, None, false).expect("a page");
    let tab_id = opened.tab_id.expect("a tab");
    let tab = || browser.get_state(HOME).tabs.into_iter().find(|tab| tab.id == tab_id).expect("the tab");
    app.pump();
    assert!(app.state().browser.strip_state.is_none(), "no browser is on screen");

    engine.page_crashes(&tab_id);
    let mut asked = String::new();
    app.h.update(|s, tx| {
        s.browser_live_tick(tx);
        asked = format!("{tx:?}");
    });
    assert!(tab().crashed);
    let wakes = asked.split_once("wakes: [").and_then(|(_, rest)| rest.split_once(']')).expect("the wakes").0;
    assert!(wakes.contains("300ms"), "the wakes asked for: {wakes:?}");
    app.wait_until("the page again", |_| !tab().crashed && tab().error.is_none());
    aiden_browser::bot_workspaces::forget_bot_browser_workspace("bot:crashed");
}

/* ───────────────────────── the ported test ───────────────────────── */

/// ts: a Bot's browser keeps its own sign-ins, masks secret fields, honours holds and is cleared on delete
#[test]
fn a_bots_browser_keeps_its_own_sign_ins_masks_secret_fields_honours_holds_and_is_cleared_on_delete() {
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.finish_lm_studio_onboarding();
    // Startup refuses a Bot without saved access, so this one is added once it is over.
    app.state().services.bots.runtime.app_service.initialize().expect("Bots start");
    app.state()
        .services
        .bots
        .runtime
        .bot_store
        .create_with_id(BOT, &BotCreateInput::new("Ada", "Browses the web."))
        .expect("create Ada");
    assert_eq!(app.state().services.bots.get_bot(BOT).expect("get Ada").map(|b| b.name), Some("Ada".to_owned()));
    app.h.update(|s, _| s.open_bot_route(BOT));
    app.pump();
    assert_eq!(app.state().bots_ui.active_bot_id.as_deref(), Some(BOT));

    // Production Bot browser profile naming.
    let expected_profile = bot_browser_profile_id(BOT).expect("bot profile id");
    assert_eq!(expected_profile, BOT_PROFILE);
    assert!(is_bot_browser_profile_id(&expected_profile));
    assert_eq!(bot_id_of_browser_profile(&expected_profile), Some(BOT));
    assert_eq!(bot_browser_partition(BOT).expect("bot partition"), "persist:aiden-bot-bot~3aada");
    assert_ne!(bot_browser_partition(BOT).expect("bot partition"), "persist:default");

    let engine = Arc::new(FixtureBrowserEngine::default());
    app.h.update({
        let engine = Arc::clone(&engine);
        move |s, _| s.services.browser.set_engine_for_tests(engine)
    });
    aiden_browser::bot_workspaces::register_bot_browser_workspace(BOT_WORKSPACE, BOT).expect("register Bot workspace");

    let browser = Arc::clone(&app.state().services.browser);
    let bot_service = Arc::clone(&app.state().services.bots.runtime.browser_service);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio");

    // 1. The Bot signs in to a site in its own browser; the person's browser stays signed out.
    // The Bot's profile is selected automatically, not injected into the person's defaults.
    browser.update_defaults(|d| d.profile_id = "default".to_owned());
    let bot_tab = browser
        .create_tab(UserAction::explicit(), BOT_WORKSPACE, Some(&format!("{ORIGIN}/sign-in?who=bot")), None, None, true)
        .expect("bot tab")
        .tab_id
        .expect("bot tab id");
    let person_tab = browser
        .create_tab(UserAction::explicit(), PERSON_WORKSPACE, Some(&format!("{ORIGIN}/whoami")), None, None, true)
        .expect("person tab")
        .tab_id
        .expect("person tab id");

    let bot_profile = browser.get_state(BOT_WORKSPACE).tabs[0].profile_id.clone();
    assert_eq!(bot_profile, BOT_PROFILE);
    assert_eq!(browser.get_state(PERSON_WORKSPACE).tabs[0].profile_id, "default");
    let refused_profile = browser
        .create_tab(
            UserAction::explicit(),
            PERSON_WORKSPACE,
            Some(&format!("{ORIGIN}/whoami")),
            Some(BOT_PROFILE),
            None,
            true,
        )
        .expect_err("a person workspace cannot open a Bot profile");
    assert_eq!(refused_profile.to_string(), "This browser profile belongs to a Bot.");
    let person_sees =
        browser.snapshot_tab(PERSON_WORKSPACE, &person_tab, false).expect("person snapshot").text.trim().to_owned();
    assert_eq!(person_sees, "cookie: none");
    browser
        .navigate_tab(PERSON_WORKSPACE, &person_tab, &format!("{ORIGIN}/sign-in?who=person"))
        .expect("person signs in");
    browser.navigate_tab(BOT_WORKSPACE, &bot_tab, &format!("{ORIGIN}/whoami")).expect("bot whoami");
    let bot_sees = browser.snapshot_tab(BOT_WORKSPACE, &bot_tab, false).expect("bot snapshot").text.trim().to_owned();
    assert_eq!(bot_sees, "cookie: sid=bot");
    assert_eq!(engine.cookie_names(&bot_profile), vec!["sid=bot".to_owned()]);
    assert_eq!(engine.cookie_names("default"), vec!["sid=person".to_owned()]);

    // 4. A held tab refuses the Bot, not the person, until release; held pages never reach the Bot.
    bot_service.hold(BOT_WORKSPACE, &bot_tab, "wait-1", BrowserHoldReason::SignIn, true);
    let held_tab = browser.get_state(BOT_WORKSPACE).tabs.into_iter().find(|t| t.id == bot_tab).expect("held tab");
    assert_eq!(held_tab.held_for_person.map(|h| h.reason), Some(BrowserHoldReason::SignIn));
    let bot_visible = bot_service.get_bot_state(BOT_WORKSPACE);
    let visible_tab = bot_visible.tabs.iter().find(|t| t.id == bot_tab).expect("visible held tab");
    assert_eq!(visible_tab.title, BOT_BROWSER_HELD_TAB_TITLE);
    assert_eq!(visible_tab.url, "");
    let held_refusal = rt
        .block_on(bot_service.command(
            BOT_WORKSPACE,
            json!({ "action": "snapshot", "tabId": bot_tab }),
            BotBrowserCommandContext {
                source: "agent".to_owned(),
                credential_boundary: true,
                supports_images: true,
                ..Default::default()
            },
        ))
        .expect_err("the Bot cannot read a held tab");
    assert_eq!(held_refusal, BROWSER_HELD_TAB_REFUSED);
    let person_uses = rt
        .block_on(bot_service.command(
            BOT_WORKSPACE,
            json!({ "action": "snapshot", "tabId": bot_tab }),
            BotBrowserCommandContext { source: "user".to_owned(), ..Default::default() },
        ))
        .expect("the person may still read the held tab");
    assert_eq!(person_uses.snapshot.expect("person snapshot").text.trim(), "cookie: sid=bot");

    // The person goes through a callback with a one-time code and logs in while holding the tab;
    // none of that reaches the Bot's visible state or gateway listing.
    browser
        .navigate_tab(BOT_WORKSPACE, &bot_tab, &format!("{ORIGIN}/callback?code=held-sign-in-code"))
        .expect("person callback");
    browser.navigate_tab(BOT_WORKSPACE, &bot_tab, &format!("{ORIGIN}/login")).expect("person login");
    let held_tabs_json = serde_json::to_string(&bot_service.get_bot_state(BOT_WORKSPACE).tabs).expect("held tabs JSON");
    assert!(!held_tabs_json.contains("held-sign-in-code"));
    assert!(!held_tabs_json.contains("/callback"));
    assert_eq!(bot_service.get_bot_state(BOT_WORKSPACE).tabs.iter().find(|t| t.id == bot_tab).unwrap().url, "");

    let owner = BotBrowserOwner::new(1, "bot-browser-e2e");
    let bot_browser = {
        let svc: Arc<dyn BotBrowserService> = Arc::clone(&bot_service) as Arc<dyn BotBrowserService>;
        let mint_owner = owner.clone();
        create_bot_browser(BotBrowserDeps {
            service: Arc::new(move || {
                let svc = Arc::clone(&svc);
                Box::pin(async move { Ok(svc) })
            }),
            mint_owner: Arc::new(move || Some(mint_owner.clone())),
        })
    };
    let candidates = rt
        .block_on(bot_browser.candidates(
            BOT,
            BotBrowserTurn {
                workspace_id: BOT_WORKSPACE.to_owned(),
                chat_id: "bot-native-chat".to_owned(),
                generation_id: "metadata-check".to_owned(),
                supports_images: true,
                bot_name: "Ada".to_owned(),
            },
        ))
        .expect("bot browser candidates");
    let tool_names: Vec<String> = candidates.iter().map(|c| c.tool.name().to_owned()).collect();
    for required in ["browser", "browser_status", "browser_snapshot", "browser_click", "browser_type", "browser_press"]
    {
        assert!(tool_names.iter().any(|n| n == required), "missing {required} in {tool_names:?}");
    }
    for omitted in ["browser_evaluate", "browser_recording_start", "browser_recording_stop"] {
        assert!(!tool_names.iter().any(|n| n == omitted), "{omitted} must be omitted for a Bot");
    }
    let gateway = candidates.iter().find(|c| c.tool.name() == "browser").expect("browser gateway tool");
    let listing = text_of(
        &rt.block_on(gateway.tool.execute(
            "held-gateway",
            aiden_json::Object::new(),
            CancelSignal::new(),
            ToolUpdates::new(),
        ))
        .expect("held gateway"),
    );
    assert!(listing.contains("This is your own web browser"), "gateway guidance listed");
    assert!(listing.contains("\"usedByThePerson\":true"), "held tab is marked used by the person");
    assert!(listing.contains(BOT_BROWSER_HELD_TAB_TITLE));
    assert!(!listing.contains("held-sign-in-code"));
    assert!(!listing.contains("/callback"));

    // The hold's watch reads each page the person opens; without that the tab stays closed.
    browser.observe_held_fields(BOT_WORKSPACE, &bot_tab).expect("the page the person left is read");
    bot_service.release(BOT_WORKSPACE, "wait-1");
    let released_tab =
        browser.get_state(BOT_WORKSPACE).tabs.into_iter().find(|t| t.id == bot_tab).expect("released tab");
    assert!(released_tab.held_for_person.is_none());
    let released_snapshot = rt
        .block_on(bot_service.command(
            BOT_WORKSPACE,
            json!({ "action": "snapshot", "tabId": bot_tab }),
            BotBrowserCommandContext {
                source: "agent".to_owned(),
                credential_boundary: true,
                supports_images: true,
                ..Default::default()
            },
        ))
        .expect("the Bot reads the released tab");
    let released_snapshot = released_snapshot.snapshot.expect("released snapshot");
    assert!(!serde_json::to_string(&released_snapshot).expect("snapshot JSON").contains("held-sign-in-code"));
    let released_listing = text_of(
        &rt.block_on(gateway.tool.execute(
            "released-gateway",
            aiden_json::Object::new(),
            CancelSignal::new(),
            ToolUpdates::new(),
        ))
        .expect("released gateway"),
    );
    assert!(!released_listing.contains("\"usedByThePerson\":true"));
    assert!(released_listing.contains("/login"));

    // 2. Secret fields are painted over in the image and left out of the text; an ordinary block stays red.
    // All of this now goes through the real `BrowserService` boundary snapshot.
    browser.navigate_tab(BOT_WORKSPACE, &bot_tab, &format!("{ORIGIN}/login")).expect("login page");
    let masked = browser.snapshot_bot_tab(BOT_WORKSPACE, &bot_tab, true).expect("masked login snapshot");
    assert_eq!(masked.image_note.as_deref(), Some(BROWSER_IMAGE_MASKED_NOTE));
    let login_bitmap = decode_png(masked.image.as_ref().expect("masked login image"));
    for (label, x, y) in [("password", 140, 42), ("otp", 140, 122), ("card", 140, 202)] {
        let rgb = pixel(&login_bitmap, x, y);
        assert!(painted(rgb), "{label} field is covered, got {rgb:?}");
    }
    assert_eq!(pixel(&login_bitmap, 140, 322), RED, "the ordinary control block stays red");
    let masked_json = serde_json::to_value(&masked).expect("masked snapshot JSON");
    let secrets = ["hunter2-secret", "481516", "4242424242424242"];
    assert_eq!(leaked_in(&secrets, &masked_json), Vec::<String>::new());
    assert!(masked.elements.iter().any(|e| e.tag == "button" && e.text == "Pay"), "ordinary Pay button stays");

    // Real Bot command refusals through `AidenBrowserBotService` and its credential-boundary port.
    let agent_context = || BotBrowserCommandContext {
        source: "agent".to_owned(),
        credential_boundary: true,
        supports_images: true,
        ..Default::default()
    };
    let agent_command = |command: Value| rt.block_on(bot_service.command(BOT_WORKSPACE, command, agent_context()));
    assert_eq!(
        agent_command(json!({
            "action": "evaluate",
            "tabId": bot_tab,
            "expression": "document.querySelector('#password').value"
        }))
        .unwrap_err(),
        BROWSER_BOUNDARY_ACTION_REFUSED
    );
    assert_eq!(
        agent_command(json!({ "action": "record_start", "tabId": bot_tab })).unwrap_err(),
        BROWSER_BOUNDARY_ACTION_REFUSED
    );
    assert_eq!(
        agent_command(json!({ "action": "open_file", "path": "/tmp/result.json" })).unwrap_err(),
        BROWSER_BOUNDARY_ACTION_REFUSED
    );
    assert_eq!(
        agent_command(json!({
            "action": "click",
            "tabId": bot_tab,
            "selector": "input[value^='hunter']"
        }))
        .unwrap_err(),
        BROWSER_VALUE_SELECTOR_REFUSED
    );
    let unbounded = rt
        .block_on(bot_service.command(
            BOT_WORKSPACE,
            json!({ "action": "snapshot", "tabId": bot_tab }),
            BotBrowserCommandContext { source: "agent".to_owned(), supports_images: true, ..Default::default() },
        ))
        .expect_err("an agent command without the boundary cannot read a Bot's browser");
    assert_eq!(unbounded, BROWSER_BELONGS_TO_BOT);

    // Typing, keys and locators are enforced in the real Bot page-action pipeline.
    assert_eq!(
        agent_command(json!({ "action": "type", "tabId": bot_tab, "selector": "#password", "text": "guess" }))
            .unwrap_err(),
        BROWSER_SENSITIVE_TYPING_REFUSED
    );
    agent_command(json!({ "action": "type", "tabId": bot_tab, "selector": "#note", "text": "fine" }))
        .expect("typing into an ordinary field runs");
    agent_command(json!({ "action": "click", "tabId": bot_tab, "selector": "#password" }))
        .expect("clicking the password field focuses it");
    assert_eq!(
        agent_command(json!({ "action": "press", "tabId": bot_tab, "key": "x" })).unwrap_err(),
        BROWSER_SENSITIVE_TYPING_REFUSED
    );
    agent_command(json!({ "action": "press", "tabId": bot_tab, "key": "Tab" }))
        .expect("a navigation key is not typing");
    assert_eq!(
        agent_command(json!({
            "action": "wait",
            "tabId": bot_tab,
            "locator": "xpath=//textarea[starts-with(.,'4111')]",
            "timeoutMs": 50
        }))
        .unwrap_err(),
        BROWSER_XPATH_SELECTOR_REFUSED
    );
    assert_eq!(
        agent_command(json!({
            "action": "wait",
            "tabId": bot_tab,
            "locator": "input[value^='hunter']",
            "timeoutMs": 50
        }))
        .unwrap_err(),
        BROWSER_VALUE_SELECTOR_REFUSED
    );
    assert_eq!(
        agent_command(json!({
            "action": "wait",
            "tabId": bot_tab,
            "locator": "#exp option:nth-child(5):checked",
            "timeoutMs": 50
        }))
        .unwrap_err(),
        BROWSER_STATE_SELECTOR_REFUSED
    );
    assert_eq!(
        agent_command(json!({
            "action": "wait",
            "tabId": bot_tab,
            "locator": "#exp option:nth-child(5)[selected]",
            "timeoutMs": 50
        }))
        .unwrap_err(),
        BROWSER_STATE_SELECTOR_REFUSED
    );
    agent_command(json!({
        "action": "wait",
        "tabId": bot_tab,
        "locator": "internal:role=checkbox[checked=true]",
        "timeoutMs": 100
    }))
    .expect("role state locators still work");

    // A card field over the Bot's target: the error says so without describing the field.
    browser.navigate_tab(BOT_WORKSPACE, &bot_tab, &format!("{ORIGIN}/covered")).expect("covered page");
    let covered = agent_command(json!({
        "action": "click",
        "tabId": bot_tab,
        "locator": "#float",
        "timeoutMs": 50
    }))
    .unwrap_err();
    assert!(covered.contains(BROWSER_COVERED_TARGET), "covered target refusal: {covered}");
    assert!(!covered.contains("4111") && !covered.contains("autocomplete") && !covered.contains("<input"));

    // 3. A visible cross-site frame cannot be checked for fields: no image, with a note.
    browser.navigate_tab(BOT_WORKSPACE, &bot_tab, &format!("{ORIGIN}/framed")).expect("framed page");
    let framed = browser.snapshot_bot_tab(BOT_WORKSPACE, &bot_tab, true).expect("framed snapshot");
    assert!(framed.image.is_none(), "a framed page has no screenshot");
    assert_eq!(framed.image_note.as_deref(), Some(BROWSER_IMAGE_OMITTED_FRAME));
    assert!(!serde_json::to_string(&framed).expect("framed JSON").contains("frame-secret"));

    // 5. A "show password" toggle doesn't uncover a remembered field: the real boundary snapshot
    // remembers it as a password field, then still masks and scrubs it once the page shows text.
    browser.navigate_tab(BOT_WORKSPACE, &bot_tab, &format!("{ORIGIN}/reveal")).expect("reveal page");
    browser.snapshot_bot_tab(BOT_WORKSPACE, &bot_tab, false).expect("initial reveal snapshot");
    engine.show_fields(&bot_tab);
    let revealed = browser.snapshot_bot_tab(BOT_WORKSPACE, &bot_tab, true).expect("revealed remembered snapshot");
    assert_eq!(revealed.image_note.as_deref(), Some(BROWSER_IMAGE_MASKED_NOTE));
    let revealed_bitmap = decode_png(revealed.image.as_ref().expect("revealed masked image"));
    assert!(painted(pixel(&revealed_bitmap, 140, 42)), "the shown field stays covered");
    assert_eq!(pixel(&revealed_bitmap, 140, 122), RED, "nothing else is covered");
    assert!(!serde_json::to_string(&revealed).expect("revealed JSON").contains("open-sesame-77"));
    let probe = rt
        .block_on(bot_service.probe_agent_target(
            BOT_WORKSPACE,
            &bot_tab,
            BrowserProbeTarget { selector: Some("#secret".to_owned()), ..Default::default() },
        ))
        .expect("probe revealed field")
        .expect("field probe");
    assert_eq!(probe.input_type.as_deref(), Some("password"), "approvals still read a password field");
    assert_eq!(
        agent_command(json!({ "action": "type", "tabId": bot_tab, "selector": "#secret", "text": "guess" }))
            .unwrap_err(),
        BROWSER_SENSITIVE_TYPING_REFUSED
    );
    // The approval probe refuses saved-card state selectors with the clean boundary sentence.
    assert_eq!(
        rt.block_on(bot_service.probe_agent_target(
            BOT_WORKSPACE,
            &bot_tab,
            BrowserProbeTarget {
                locator: Some("#exp option:nth-child(5)[selected]".to_owned()),
                click: Some(true),
                ..Default::default()
            },
        ))
        .unwrap_err(),
        BROWSER_STATE_SELECTOR_REFUSED
    );

    // A tab released before its held document was read stays closed to the Bot, even across a
    // later navigation; the person can close it.
    let unobserved_tab = browser
        .create_tab(UserAction::explicit(), BOT_WORKSPACE, Some(&format!("{ORIGIN}/reveal?fresh=1")), None, None, true)
        .expect("fresh Bot tab")
        .tab_id
        .expect("fresh Bot tab id");
    browser
        .hold(BOT_WORKSPACE, &unobserved_tab, "wait-release-race", BrowserHoldReason::SignIn, false)
        .expect("hold fresh tab");
    browser
        .navigate_tab(BOT_WORKSPACE, &unobserved_tab, &format!("{ORIGIN}/reveal?release-race=1"))
        .expect("person navigates while holding");
    browser.release(BOT_WORKSPACE, "wait-release-race");
    let person_view = browser.get_state(BOT_WORKSPACE);
    let person_tab_view = person_view.tabs.iter().find(|t| t.id == unobserved_tab).expect("person's tab");
    assert!(person_tab_view.url.contains("/reveal?release-race=1"), "the person still sees their page");
    assert_eq!(person_tab_view.title, "Fixture");
    assert!(person_tab_view.held_for_person.is_none());
    let lost_state = browser.get_bot_state(BOT_WORKSPACE);
    let lost_tab = lost_state.tabs.iter().find(|t| t.id == unobserved_tab).expect("lost tab");
    assert_eq!(lost_tab.url, "");
    assert_eq!(lost_tab.title, BROWSER_HELD_FIELDS_UNAVAILABLE_TITLE);
    let uncertain_listing = text_of(
        &rt.block_on(gateway.tool.execute(
            "uncertain-gateway",
            aiden_json::Object::new(),
            CancelSignal::new(),
            ToolUpdates::new(),
        ))
        .expect("gateway after an unobserved release"),
    );
    assert!(uncertain_listing.contains(BROWSER_HELD_FIELDS_UNAVAILABLE_TITLE));
    assert!(!uncertain_listing.contains("release-race=1"), "the Bot's listing hides the person's address");
    assert_eq!(
        browser.snapshot_bot_tab(BOT_WORKSPACE, &unobserved_tab, false).unwrap_err().to_string(),
        HELD_FIELDS_UNOBSERVED
    );
    assert_eq!(
        rt.block_on(bot_service.probe_agent_target(
            BOT_WORKSPACE,
            &unobserved_tab,
            BrowserProbeTarget { selector: Some("#secret".to_owned()), ..Default::default() },
        ))
        .unwrap_err(),
        HELD_FIELDS_UNOBSERVED
    );
    browser
        .navigate_tab(BOT_WORKSPACE, &unobserved_tab, &format!("{ORIGIN}/reveal?still-uncertain=1"))
        .expect("later navigation");
    assert_eq!(
        browser.snapshot_bot_tab(BOT_WORKSPACE, &unobserved_tab, false).unwrap_err().to_string(),
        HELD_FIELDS_UNOBSERVED
    );
    browser.close_tab(BOT_WORKSPACE, &unobserved_tab).expect("close uncertain tab");
    assert_eq!(
        engine.cookie_names(&bot_profile),
        vec!["sid=bot".to_owned()],
        "closing the uncertain tab keeps the Bot's sign-in"
    );

    // 6. Deleting the Bot through the real desktop Bot service clears its sign-ins and closes its
    // tabs; the person's stay.
    app.state().services.bots.delete_bot(BOT).expect("delete Ada through DesktopBots");
    assert_eq!(app.state().services.bots.get_bot(BOT).expect("get deleted Ada"), None);
    let cleared = (
        engine.cookie_names(&bot_profile),
        engine.cookie_names("default"),
        browser.get_state(BOT_WORKSPACE).tabs.len(),
        browser.get_state(PERSON_WORKSPACE).tabs.len(),
    );
    assert_eq!(
        cleared,
        (Vec::<String>::new(), vec!["sid=person".to_owned()], 0, 1),
        "Bot cookies/tabs are cleared and the person's stay"
    );
    assert_eq!(aiden_browser::bot_workspaces::bot_id_for_browser_workspace(BOT_WORKSPACE), None);
}
