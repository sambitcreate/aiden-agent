//! Rust-only: Bot browser profile isolation, profile clearing, credential-boundary snapshots,
//! locator refusals, probes, and held-tab guards on [`aiden_browser::engine::BrowserService`].

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use aiden_browser::bot_workspaces::{
    bot_id_for_browser_workspace, forget_bot_browser_workspace, register_bot_browser_workspace,
};
use aiden_browser::core_helpers::BrowserActionSource;
use aiden_browser::credential_boundary::{
    BROWSER_BOT_GRAB_REFUSED, BROWSER_BOUNDARY_ACTION_REFUSED, BROWSER_HELD_FIELDS_UNAVAILABLE_TITLE,
    BROWSER_HELD_TAB_REFUSED, BROWSER_HELD_TAB_TITLE, BROWSER_IMAGE_MASKED_NOTE, BROWSER_PORT_BELONGS_TO_BOT,
    BROWSER_SENSITIVE_TYPING_REFUSED, BROWSER_STATE_SELECTOR_REFUSED, BROWSER_VALUE_SELECTOR_REFUSED,
    HELD_FIELDS_UNOBSERVED,
};
use aiden_browser::engine::{
    BROWSER_BELONGS_TO_BOT, BrowserEngine, BrowserEngineError, BrowserFieldProbe, BrowserProbeTarget, BrowserService,
    EnginePageInfo, UserAction,
};
use aiden_browser::types::{
    BrowserBounds, BrowserElement, BrowserHoldReason, BrowserImage, BrowserSnapshot, BrowserTab,
};
use base64::Engine as _;
use serde_json::{Value, json};

const RED: [u8; 3] = [255, 0, 0];
const MASK_GRAY: u8 = 0x8a;

fn attributes(pairs: &[(&str, &str)]) -> Option<BTreeMap<String, String>> {
    Some(pairs.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())).collect())
}

fn rect_quad(rect: (f64, f64, f64, f64)) -> Value {
    let (x, y, width, height) = rect;
    json!([[x, y, x + width, y, x + width, y + height, x, y + height]])
}

/// A deterministic Bot browser engine: it records profile operations, serves a credential
/// fixture DOM/AX tree and renders a real 800x600 PNG for pixel-masking checks.
struct BoundaryEngine {
    password_type: Mutex<String>,
    pages: Mutex<HashMap<String, (String, String)>>,
    created_profiles: Mutex<Vec<String>>,
    closed_tabs: Mutex<Vec<String>>,
    cleared_profiles: Mutex<Vec<String>>,
}

impl BoundaryEngine {
    fn new() -> Self {
        Self {
            password_type: Mutex::new("password".to_owned()),
            pages: Mutex::new(HashMap::new()),
            created_profiles: Mutex::new(Vec::new()),
            closed_tabs: Mutex::new(Vec::new()),
            cleared_profiles: Mutex::new(Vec::new()),
        }
    }

    fn set_password_type(&self, kind: &str) {
        *self.password_type.lock().unwrap() = kind.to_owned();
    }

    fn dom_tree(&self) -> Value {
        let password_type = self.password_type.lock().unwrap().clone();
        let element = |id: i64, tag: &str, attrs: Vec<&str>| {
            json!({
                "backendNodeId": id,
                "nodeType": 1,
                "nodeName": tag.to_ascii_uppercase(),
                "localName": tag,
                "attributes": attrs,
            })
        };
        json!({
            "root": {
                "backendNodeId": 1,
                "nodeType": 9,
                "nodeName": "#document",
                "children": [
                    element(2, "div", vec!["id", "control"]),
                    element(3, "input", vec!["type", &password_type, "aria-label", "Password"]),
                    element(4, "input", vec!["autocomplete", "one-time-code", "aria-label", "Code"]),
                    element(5, "input", vec!["autocomplete", "cc-number", "aria-label", "Card"]),
                    element(7, "button", vec!["id", "pay"]),
                ]
            }
        })
    }

    fn field_rect(node: i64) -> Option<(f64, f64, f64, f64)> {
        match node {
            3 => Some((20.0, 20.0, 240.0, 44.0)),
            4 => Some((20.0, 100.0, 240.0, 44.0)),
            5 => Some((20.0, 180.0, 240.0, 44.0)),
            2 => Some((20.0, 300.0, 240.0, 44.0)),
            _ => None,
        }
    }

    fn cdp_call(&self, method: &str, params: &Value) -> Result<Value, String> {
        match method {
            "DOM.getDocument" => Ok(self.dom_tree()),
            "DOM.getContentQuads" => {
                let id = params.get("backendNodeId").and_then(Value::as_i64).unwrap_or_default();
                let rect = Self::field_rect(id).ok_or_else(|| "Could not compute content quads.".to_owned())?;
                Ok(json!({ "quads": rect_quad(rect) }))
            }
            "Page.getFrameTree" => Ok(json!({ "frameTree": { "frame": { "id": "frame-1" } } })),
            "Page.createIsolatedWorld" => Ok(json!({ "executionContextId": 7 })),
            "DOM.resolveNode" => Ok(json!({ "object": { "objectId": "aiden-field-object" } })),
            "Runtime.callFunctionOn" | "Runtime.releaseObjectGroup" | "DOM.disable" => Ok(json!({})),
            other => Err(format!("unexpected CDP method {other}")),
        }
    }

    fn evaluate(&self, expression: &str) -> Result<Value, String> {
        if expression.contains("nth-child(5)[selected]") {
            return Err(format!("Error: {BROWSER_STATE_SELECTOR_REFUSED}\n at <anonymous>:1:1"));
        }
        if expression.contains("const raw=") {
            return Ok(json!({
                "tag": "input",
                "type": "password",
                "autocomplete": null,
                "role": "textbox",
                "accessibleName": "Password",
                "formActionHost": "example.com",
            }));
        }
        if expression.contains("if(__aidenSensitive(e))")
            || (expression.contains("__aidenFocused()") && expression.contains(BROWSER_SENSITIVE_TYPING_REFUSED))
        {
            return Err(format!("Error: {BROWSER_SENSITIVE_TYPING_REFUSED}\n at <anonymous>:1:1"));
        }
        if expression.contains("innerWidth") {
            return Ok(json!({ "width": 800.0, "height": 600.0, "scale": 1.0, "scrollX": 0.0, "scrollY": 0.0 }));
        }
        if expression.contains("Boolean(globalThis.__aidenPlaywright)") {
            return Ok(Value::Bool(true));
        }
        Ok(Value::Null)
    }

    fn screenshot_png(&self) -> String {
        let (width, height) = (800u32, 600u32);
        let mut image = image::RgbaImage::from_pixel(width, height, image::Rgba([255, 255, 255, 255]));
        for (x, y, w, h) in [(20u32, 20u32, 240u32, 44u32), (20, 100, 240, 44), (20, 180, 240, 44), (20, 300, 240, 44)]
        {
            for py in y..(y + h).min(height) {
                for px in x..(x + w).min(width) {
                    image.put_pixel(px, py, image::Rgba([RED[0], RED[1], RED[2], 255]));
                }
            }
        }
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image).write_to(&mut png, image::ImageFormat::Png).expect("encode png");
        base64::engine::general_purpose::STANDARD.encode(png.into_inner())
    }

    fn page_info(&self, tab_id: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        let pages = self.pages.lock().unwrap();
        let Some((url, title)) = pages.get(tab_id) else {
            return Err(BrowserEngineError::CommandFailed(format!("unknown tab {tab_id}")));
        };
        Ok(EnginePageInfo { url: url.clone(), title: title.clone(), can_go_back: false, can_go_forward: false })
    }
}

impl BrowserEngine for BoundaryEngine {
    fn is_running(&self) -> bool {
        true
    }

    fn create_page(
        &self,
        _action: UserAction,
        _workspace_id: &str,
        tab_id: &str,
        profile_id: &str,
        url: Option<&str>,
    ) -> Result<EnginePageInfo, BrowserEngineError> {
        self.created_profiles.lock().unwrap().push(profile_id.to_owned());
        let url = url.unwrap_or("about:blank").to_owned();
        self.pages.lock().unwrap().insert(tab_id.to_owned(), (profile_id.to_owned(), url.clone()));
        Ok(EnginePageInfo { url, title: "Fixture".to_owned(), can_go_back: false, can_go_forward: false })
    }

    fn navigate(&self, tab_id: &str, url: &str) -> Result<EnginePageInfo, BrowserEngineError> {
        let mut pages = self.pages.lock().unwrap();
        let entry =
            pages.get_mut(tab_id).ok_or_else(|| BrowserEngineError::CommandFailed(format!("unknown tab {tab_id}")))?;
        entry.1 = url.to_owned();
        Ok(EnginePageInfo {
            url: url.to_owned(),
            title: "Fixture".to_owned(),
            can_go_back: false,
            can_go_forward: false,
        })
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
        self.closed_tabs.lock().unwrap().push(tab_id.to_owned());
        self.pages.lock().unwrap().remove(tab_id);
        Ok(())
    }

    fn snapshot(
        &self,
        _tab_id: &str,
        tab: &BrowserTab,
        _include_image: bool,
    ) -> Result<BrowserSnapshot, BrowserEngineError> {
        let password_type = self.password_type.lock().unwrap().clone();
        let password_text = if password_type == "password" { "hunter2-secret" } else { "" };
        let bounds = |y: f64| BrowserBounds { x: 20.0, y, width: 240.0, height: 44.0 };
        Ok(BrowserSnapshot {
            tab: tab.clone(),
            text: "Password Code Card Pay".to_owned(),
            elements: vec![
                BrowserElement {
                    ref_id: "e1".to_owned(),
                    tag: "input".to_owned(),
                    role: Some("textbox".to_owned()),
                    text: password_text.to_owned(),
                    selector: "#secret".to_owned(),
                    bounds: bounds(20.0),
                    attributes: attributes(&[("type", &password_type), ("aria-label", "Password")]),
                    source: None,
                },
                BrowserElement {
                    ref_id: "e2".to_owned(),
                    tag: "input".to_owned(),
                    role: Some("textbox".to_owned()),
                    text: "481516".to_owned(),
                    selector: "input[autocomplete=\"one-time-code\"]".to_owned(),
                    bounds: bounds(100.0),
                    attributes: attributes(&[("autocomplete", "one-time-code"), ("aria-label", "Code")]),
                    source: None,
                },
                BrowserElement {
                    ref_id: "e3".to_owned(),
                    tag: "input".to_owned(),
                    role: Some("textbox".to_owned()),
                    text: "4242424242424242".to_owned(),
                    selector: "input[autocomplete=\"cc-number\"]".to_owned(),
                    bounds: bounds(180.0),
                    attributes: attributes(&[("autocomplete", "cc-number"), ("aria-label", "Card")]),
                    source: None,
                },
                BrowserElement {
                    ref_id: "e4".to_owned(),
                    tag: "button".to_owned(),
                    role: Some("button".to_owned()),
                    text: "Pay".to_owned(),
                    selector: "text=Pay".to_owned(),
                    bounds: bounds(300.0),
                    attributes: None,
                    source: None,
                },
            ],
            image: None,
            image_note: None,
            diagnostics: Vec::new(),
            accessibility_tree: Some(json!({
                "nodes": [
                    {
                        "nodeId": "1",
                        "backendDOMNodeId": 3,
                        "role": { "value": "textbox" },
                        "name": { "type": "computedString", "value": "Password" },
                        "value": { "type": "string", "value": "hunter2-secret" }
                    },
                    {
                        "nodeId": "2",
                        "backendDOMNodeId": 7,
                        "role": { "value": "button" },
                        "name": { "type": "computedString", "value": "Pay" }
                    }
                ]
            })),
            console_entries: None,
            network_entries: None,
            action_timeline: None,
        })
    }

    fn interact(&self, _tab_id: &str, action: &str, params: Value) -> Result<Value, BrowserEngineError> {
        match action {
            "evaluate" => {
                let expression = params.get("expression").and_then(Value::as_str).unwrap_or_default();
                self.evaluate(expression)
                    .map(|value| json!({ "value": value }))
                    .map_err(BrowserEngineError::CommandFailed)
            }
            "cdp" => {
                let method = params.get("method").and_then(Value::as_str).unwrap_or_default();
                let cdp_params = params.get("params").cloned().unwrap_or(Value::Null);
                self.cdp_call(method, &cdp_params).map_err(BrowserEngineError::CommandFailed)
            }
            _ => Ok(Value::Null),
        }
    }

    fn screenshot(&self, _tab_id: &str) -> Result<BrowserImage, BrowserEngineError> {
        Ok(BrowserImage { data: self.screenshot_png(), mime_type: "image/png".to_owned(), width: 800, height: 600 })
    }

    fn clear_profile_data(&self, profile_id: &str) -> Result<(), BrowserEngineError> {
        self.cleared_profiles.lock().unwrap().push(profile_id.to_owned());
        Ok(())
    }
}

fn decode_png(image: &BrowserImage) -> image::RgbaImage {
    let bytes = base64::engine::general_purpose::STANDARD.decode(image.data.as_bytes()).expect("base64");
    image::load_from_memory(&bytes).expect("png").to_rgba8()
}

fn pixel(image: &image::RgbaImage, x: u32, y: u32) -> [u8; 3] {
    let p = image.get_pixel(x, y);
    [p[0], p[1], p[2]]
}

fn masked_gray(rgb: [u8; 3]) -> bool {
    rgb.iter().all(|channel| (i32::from(*channel) - i32::from(MASK_GRAY)).abs() <= 6)
}

fn service_for(engine: &Arc<BoundaryEngine>) -> BrowserService {
    BrowserService::new(Arc::clone(engine) as Arc<dyn BrowserEngine>)
}

#[test]
fn bot_tabs_use_their_own_profile_and_person_workspaces_cannot_open_it() {
    let engine = Arc::new(BoundaryEngine::new());
    let service = service_for(&engine);
    let (ada_ws, grace_ws, person_ws) =
        ("ws-profile-ada-unique", "ws-profile-grace-unique", "ws-profile-person-unique");
    let (ada, grace) = ("bot:profile-ada", "bot:profile-grace");
    register_bot_browser_workspace(ada_ws, ada).expect("register ada");
    register_bot_browser_workspace(grace_ws, grace).expect("register grace");

    // The person's default profile is "default"; a Bot's tab ignores it and uses bot:<botId>.
    service.update_defaults(|defaults| defaults.profile_id = "default".to_owned());
    let ada_tab = service
        .create_tab(UserAction::explicit(), ada_ws, Some("https://example.com/ada"), None, None, true)
        .expect("ada tab");
    let ada_tab = ada_tab.tab_id.expect("tab id");
    let ada_profile = service.get_state(ada_ws).tabs[0].profile_id.clone();
    assert_eq!(ada_profile, "bot:bot:profile-ada");
    assert_eq!(engine.created_profiles.lock().unwrap().last().map(String::as_str), Some(ada_profile.as_str()));

    // A Bot workspace always keeps its own profile, even if another profile is named.
    let explicit = service
        .create_tab(UserAction::explicit(), ada_ws, Some("https://example.com/ada-2"), Some("default"), None, false)
        .expect("explicit tab")
        .tab_id
        .expect("tab id");
    assert_eq!(service.get_state(ada_ws).tabs[1].id, explicit);
    assert_eq!(service.get_state(ada_ws).tabs[1].profile_id, "bot:bot:profile-ada");
    assert_ne!(ada_tab, explicit);

    // Another Bot gets its own distinct profile.
    service
        .create_tab(UserAction::explicit(), grace_ws, Some("https://example.com/grace"), None, None, true)
        .expect("grace tab");
    let grace_profile = service.get_state(grace_ws).tabs[0].profile_id.clone();
    assert_eq!(grace_profile, "bot:bot:profile-grace");
    assert_ne!(grace_profile, ada_profile);

    // The person's workspace keeps the configured default and may not open a Bot profile.
    service
        .create_tab(UserAction::explicit(), person_ws, Some("https://example.com/person"), None, None, true)
        .expect("person tab");
    assert_eq!(service.get_state(person_ws).tabs[0].profile_id, "default");
    let refused = service
        .create_tab(
            UserAction::explicit(),
            person_ws,
            Some("https://example.com/person"),
            Some(&ada_profile),
            None,
            true,
        )
        .expect_err("a person workspace cannot open a Bot profile");
    assert_eq!(refused.to_string(), "This browser profile belongs to a Bot.");
    assert_eq!(service.get_state(person_ws).tabs.len(), 1);

    forget_bot_browser_workspace(ada);
    forget_bot_browser_workspace(grace);
}

#[test]
fn clear_bot_profile_closes_bot_tabs_and_clears_only_its_profile_data() {
    let engine = Arc::new(BoundaryEngine::new());
    let service = service_for(&engine);
    let (bot_ws, bot_ws2, person_ws) = ("ws-clear-bot-unique", "ws-clear-bot-2-unique", "ws-clear-person-unique");
    let bot = "bot:clear-profile";
    register_bot_browser_workspace(bot_ws, bot).expect("register bot workspace");
    register_bot_browser_workspace(bot_ws2, bot).expect("register second bot workspace");
    let bot_tab = service
        .create_tab(UserAction::explicit(), bot_ws, Some("https://example.com/sign-in"), None, None, true)
        .expect("bot tab")
        .tab_id
        .expect("tab id");
    let bot_tab2 = service
        .create_tab(UserAction::explicit(), bot_ws2, Some("https://example.com/other"), None, None, true)
        .expect("second bot tab")
        .tab_id
        .expect("tab id");
    let person_tab = service
        .create_tab(UserAction::explicit(), person_ws, Some("https://example.com/person"), None, None, true)
        .expect("person tab")
        .tab_id
        .expect("tab id");

    service.clear_bot_profile(bot).expect("clear bot profile");
    assert_eq!(engine.cleared_profiles.lock().unwrap().as_slice(), ["bot:bot:clear-profile"]);
    assert!(service.get_state(bot_ws).tabs.is_empty());
    assert!(service.get_state(bot_ws2).tabs.is_empty());
    let person_tabs = service.get_state(person_ws).tabs;
    assert_eq!(person_tabs.iter().map(|tab| tab.id.as_str()).collect::<Vec<_>>(), [person_tab.as_str()]);
    assert_eq!(person_tabs[0].profile_id, "default");
    let closed = engine.closed_tabs.lock().unwrap();
    assert!(closed.contains(&bot_tab) && closed.contains(&bot_tab2));
    assert!(!closed.contains(&person_tab));
    assert_eq!(bot_id_for_browser_workspace(bot_ws), None);
    assert_eq!(bot_id_for_browser_workspace(bot_ws2), None);
    // Idempotent after the workspace is forgotten.
    service.clear_bot_profile(bot).expect("clear again");
    assert_eq!(service.get_state(person_ws).tabs.len(), 1);
    forget_bot_browser_workspace(bot);
}

#[test]
fn boundary_snapshots_mask_pixels_scrub_values_and_remember_revealed_fields() {
    let engine = Arc::new(BoundaryEngine::new());
    let service = service_for(&engine);
    let (ws, bot) = ("ws-boundary-snapshot-unique", "bot:boundary-snapshot");
    register_bot_browser_workspace(ws, bot).expect("register bot workspace");
    let tab = service
        .create_tab(UserAction::explicit(), ws, Some("https://example.com/login"), None, None, true)
        .expect("bot tab")
        .tab_id
        .expect("tab id");

    let snapshot = service.snapshot_tab_with_boundary(ws, &tab, true).expect("masked boundary snapshot");
    assert_eq!(snapshot.image_note.as_deref(), Some(BROWSER_IMAGE_MASKED_NOTE));
    let image = decode_png(snapshot.image.as_ref().expect("masked image"));
    for (label, x, y) in [("password", 140, 42), ("otp", 140, 122), ("card", 140, 202)] {
        let rgb = pixel(&image, x, y);
        assert!(masked_gray(rgb), "{label} field is covered, got {rgb:?}");
    }
    assert_eq!(pixel(&image, 140, 322), RED, "the ordinary control block stays red");

    let json = serde_json::to_string(&snapshot).expect("snapshot json");
    for secret in ["hunter2-secret", "481516", "4242424242424242"] {
        assert!(!json.contains(secret), "snapshot leaked {secret}: {json}");
    }
    assert!(json.contains("Pay"), "ordinary button stays");
    assert_eq!(snapshot.elements[0].text, "Password");
    assert_eq!(snapshot.elements[3].text, "Pay");

    // A field the page turns into plain text stays remembered: the next snapshot still leaves
    // its value out of the accessibility tree and does not expose a screenshot value.
    engine.set_password_type("text");
    let after_show = service.snapshot_tab_with_boundary(ws, &tab, false).expect("remembered snapshot");
    let after_json = serde_json::to_string(&after_show).expect("snapshot json");
    assert!(!after_json.contains("hunter2-secret"), "revealed field leaked: {after_json}");
    assert!(
        after_show.accessibility_tree.as_ref().is_some_and(|tree| !tree.to_string().contains("hunter2-secret")),
        "accessibility tree still carries the revealed field's value"
    );
    forget_bot_browser_workspace(bot);
}

#[test]
fn bot_command_guards_and_probe_enforce_the_credential_boundary() {
    let engine = Arc::new(BoundaryEngine::new());
    let service = service_for(&engine);
    let (ws, person_ws, bot) = ("ws-boundary-guard-unique", "ws-boundary-person-unique", "bot:boundary-guard");
    register_bot_browser_workspace(ws, bot).expect("register bot workspace");
    let tab = service
        .create_tab(UserAction::explicit(), ws, Some("https://example.com/login"), None, None, true)
        .expect("bot tab")
        .tab_id
        .expect("tab id");

    // A person's workspace agent cannot drive a Bot's browser without the credential boundary.
    let error = service
        .check_bot_command(ws, &json!({ "action": "snapshot", "tabId": tab }), BrowserActionSource::Agent, false)
        .expect_err("agent without boundary is refused");
    assert_eq!(error, BROWSER_BELONGS_TO_BOT);
    assert_eq!(error, "This browser belongs to a Bot.");
    // A credential-boundary port only runs for a Bot's agent.
    assert_eq!(
        service
            .check_bot_command(ws, &json!({ "action": "snapshot", "tabId": tab }), BrowserActionSource::User, true)
            .expect_err("user cannot use the Bot port"),
        BROWSER_PORT_BELONGS_TO_BOT
    );
    assert_eq!(
        service
            .check_bot_command(
                person_ws,
                &json!({ "action": "snapshot", "tabId": tab }),
                BrowserActionSource::Agent,
                true
            )
            .expect_err("non-bot workspace cannot use the Bot port"),
        BROWSER_PORT_BELONGS_TO_BOT
    );
    // Refused actions and locators are caught before the page runs.
    assert_eq!(
        service
            .check_bot_command(
                ws,
                &json!({ "action": "evaluate", "tabId": tab, "expression": "document.cookie" }),
                BrowserActionSource::Agent,
                true
            )
            .expect_err("evaluate is refused"),
        BROWSER_BOUNDARY_ACTION_REFUSED
    );
    assert_eq!(
        service
            .check_bot_command(
                ws,
                &json!({ "action": "click", "tabId": tab, "selector": "input[value^='hunter']" }),
                BrowserActionSource::Agent,
                true
            )
            .expect_err("value selector is refused"),
        BROWSER_VALUE_SELECTOR_REFUSED
    );
    assert_eq!(
        service
            .check_bot_command(
                ws,
                &json!({ "action": "scroll", "tabId": tab, "locator": "#exp option:nth-child(5):checked" }),
                BrowserActionSource::Agent,
                true
            )
            .expect_err("state selector is refused"),
        BROWSER_STATE_SELECTOR_REFUSED
    );
    service
        .check_bot_command(ws, &json!({ "action": "snapshot", "tabId": tab }), BrowserActionSource::Agent, true)
        .expect("valid boundary command");
    service
        .check_bot_command(ws, &json!({ "action": "snapshot", "tabId": tab }), BrowserActionSource::User, false)
        .expect("the person may use the Bot's browser");
    assert_eq!(
        service
            .check_bot_command(ws, &json!({ "action": "grab", "tabId": tab }), BrowserActionSource::User, false)
            .expect_err("grab is refused in a Bot browser"),
        BROWSER_BOT_GRAB_REFUSED
    );

    // The approval probe reads field metadata, never values.
    let probe = service
        .probe_agent_target(
            ws,
            &tab,
            &BrowserProbeTarget { selector: Some("#secret".to_owned()), click: Some(true), ..Default::default() },
        )
        .expect("probe")
        .expect("field probe");
    assert_eq!(
        probe,
        BrowserFieldProbe {
            tag: Some("input".to_owned()),
            input_type: Some("password".to_owned()),
            autocomplete: None,
            role: Some("textbox".to_owned()),
            accessible_name: Some("Password".to_owned()),
            form_action_host: Some("example.com".to_owned()),
        }
    );
    // A state selector used by a Bot's probe is refused with the clean boundary sentence.
    assert_eq!(
        service
            .probe_agent_target(
                ws,
                &tab,
                &BrowserProbeTarget {
                    locator: Some("#exp option:nth-child(5)[selected]".to_owned()),
                    click: Some(true),
                    ..Default::default()
                },
            )
            .expect_err("state locator probe is refused"),
        BROWSER_STATE_SELECTOR_REFUSED
    );
    assert_eq!(
        service
            .probe_agent_target_value(ws, &tab, &json!({ "selector": "#secret" }))
            .expect("json probe")
            .and_then(|probe| probe.get("accessibleName").and_then(Value::as_str).map(str::to_owned)),
        Some("Password".to_owned())
    );
    // Bot page actions enforce the same locator and typing boundaries.
    let allow_all: aiden_browser::core_helpers::BrowserActionCheck = Arc::new(|| Ok(()));
    assert_eq!(
        service
            .run_bot_page_action(
                ws,
                &tab,
                "wait",
                json!({ "locator": "#exp option:nth-child(5)[selected]", "timeoutMs": 100 }),
                &allow_all,
                true,
            )
            .expect_err("state locator page action is refused"),
        BROWSER_STATE_SELECTOR_REFUSED
    );
    assert_eq!(
        service
            .run_bot_page_action(ws, &tab, "type", json!({ "text": "guess" }), &allow_all, true)
            .expect_err("typing into a secret field is refused"),
        BROWSER_SENSITIVE_TYPING_REFUSED
    );
    assert_eq!(
        service
            .run_bot_page_action(ws, &tab, "press", json!({ "key": "x" }), &allow_all, true)
            .expect_err("text-inserting key press is refused"),
        BROWSER_SENSITIVE_TYPING_REFUSED
    );
    // More than one target is ignored by the probe, as TS returns undefined here.
    assert_eq!(
        service
            .probe_agent_target(
                ws,
                &tab,
                &BrowserProbeTarget {
                    selector: Some("#secret".to_owned()),
                    locator: Some("text=Pay".to_owned()),
                    ..Default::default()
                },
            )
            .expect("ambiguous target probe"),
        None
    );
    // A stub field probe still knows the sensitive typing refusal sentence (the boundary's
    // in-page guard uses the same constant).
    assert!(BROWSER_SENSITIVE_TYPING_REFUSED.contains("password, one-time code or card"));
    forget_bot_browser_workspace(bot);
}

#[test]
fn held_tabs_are_redacted_and_refused_until_observed_and_released() {
    let engine = Arc::new(BoundaryEngine::new());
    let service = service_for(&engine);
    let (ws, bot) = ("ws-boundary-held-unique", "bot:boundary-held");
    register_bot_browser_workspace(ws, bot).expect("register bot workspace");
    let tab = service
        .create_tab(UserAction::explicit(), ws, Some("https://example.com/login"), None, None, true)
        .expect("bot tab")
        .tab_id
        .expect("tab id");

    service.hold(ws, &tab, "wait-1", BrowserHoldReason::SignIn, false).expect("hold tab");
    let person_state = service.get_state(ws);
    let person_tab = person_state.tabs.iter().find(|t| t.id == tab).expect("person tab");
    assert_eq!(person_tab.url, "https://example.com/login");
    assert_eq!(person_tab.held_for_person.map(|held| held.reason), Some(BrowserHoldReason::SignIn));

    let bot_state = service.get_bot_state(ws);
    let held_tab = bot_state.tabs.iter().find(|t| t.id == tab).expect("bot tab");
    assert_eq!(held_tab.url, "");
    assert_eq!(held_tab.title, BROWSER_HELD_TAB_TITLE);
    assert_eq!(held_tab.favicon, None);
    assert_eq!(held_tab.error, None);
    assert!(!held_tab.can_go_back && !held_tab.can_go_forward);

    // While the person uses the held tab the agent is refused, snapshots included; the person
    // may still read it.
    assert_eq!(
        service
            .check_bot_command(ws, &json!({ "action": "snapshot", "tabId": tab }), BrowserActionSource::Agent, true)
            .expect_err("held tab refuses the agent"),
        BROWSER_HELD_TAB_REFUSED
    );
    assert_eq!(
        service.snapshot_tab_with_boundary(ws, &tab, false).expect_err("held tab refuses bot snapshots").to_string(),
        BROWSER_HELD_TAB_REFUSED
    );
    service
        .check_bot_command(ws, &json!({ "action": "snapshot", "tabId": tab }), BrowserActionSource::User, false)
        .expect("the person may use the held tab");

    // The headed observation succeeded when the hold started, so releasing it reopens the tab.
    service.release(ws, "wait-1");
    let released = service.get_bot_state(ws);
    let released_tab = released.tabs.iter().find(|t| t.id == tab).expect("released tab");
    assert_eq!(released_tab.url, "https://example.com/login");
    assert_eq!(released_tab.held_for_person, None);
    assert_eq!(released_tab.title, "Fixture");
    service.snapshot_tab_with_boundary(ws, &tab, false).expect("released tab is readable");

    // A navigation while the tab is held, released without a completed observation, loses
    // coverage permanently (`HELD_FIELDS_UNOBSERVED`).
    service.hold(ws, &tab, "wait-2", BrowserHoldReason::Handoff, false).expect("hold tab again");
    service.navigate_tab(ws, &tab, "https://example.com/callback?code=held-code").expect("person navigates");
    service.release(ws, "wait-2");
    let lost = service.get_bot_state(ws);
    let lost_tab = lost.tabs.iter().find(|t| t.id == tab).expect("lost tab");
    assert_eq!(lost_tab.url, "");
    assert_eq!(lost_tab.title, BROWSER_HELD_FIELDS_UNAVAILABLE_TITLE);
    assert_eq!(lost_tab.favicon, None);
    assert_eq!(lost_tab.error, None);
    assert!(!lost_tab.can_go_back && !lost_tab.can_go_forward);
    assert_eq!(
        service
            .check_bot_command(ws, &json!({ "action": "snapshot", "tabId": tab }), BrowserActionSource::Agent, true)
            .expect_err("unobserved release stays closed"),
        HELD_FIELDS_UNOBSERVED
    );
    assert_eq!(
        service
            .snapshot_tab_with_boundary(ws, &tab, false)
            .expect_err("unobserved release refuses snapshots")
            .to_string(),
        HELD_FIELDS_UNOBSERVED
    );
    assert_eq!(
        service
            .probe_agent_target(
                ws,
                &tab,
                &BrowserProbeTarget { selector: Some("#secret".to_owned()), ..Default::default() }
            )
            .expect_err("unobserved release refuses probes"),
        HELD_FIELDS_UNOBSERVED
    );
    // Later navigation or reads cannot recover missing held-field history.
    service.navigate_tab(ws, &tab, "https://example.com/other").expect("later navigation");
    assert_eq!(
        service.snapshot_tab_with_boundary(ws, &tab, false).expect_err("still unreadable").to_string(),
        HELD_FIELDS_UNOBSERVED
    );

    // The person can close the uncertain tab; a fresh tab observes its held document after the
    // person's navigation and stays readable on release.
    let tab2 = service
        .create_tab(UserAction::explicit(), ws, Some("https://example.com/login"), None, None, true)
        .expect("fresh bot tab")
        .tab_id
        .expect("tab id");
    service.hold(ws, &tab2, "wait-3", BrowserHoldReason::SignIn, false).expect("hold fresh tab");
    service.navigate_tab(ws, &tab2, "https://example.com/login?held=1").expect("person navigates");
    service.observe_held_fields(ws, &tab2).expect("observe held document");
    service.release(ws, "wait-3");
    let recovered = service.get_bot_state(ws);
    let recovered_tab = recovered.tabs.iter().find(|t| t.id == tab2).expect("recovered tab");
    assert_eq!(recovered_tab.title, "Fixture");
    assert_eq!(recovered_tab.url, "https://example.com/login?held=1");
    service.snapshot_tab_with_boundary(ws, &tab2, false).expect("observed release is readable");

    // Only a Bot's tab can be held, and an empty hold id is invalid.
    let person_ws = "ws-boundary-held-person-unique";
    assert!(service.hold(person_ws, &tab2, "h", BrowserHoldReason::SignIn, false).is_err());
    assert!(service.hold(ws, &tab2, "", BrowserHoldReason::SignIn, false).is_err());
    forget_bot_browser_workspace(bot);
}
