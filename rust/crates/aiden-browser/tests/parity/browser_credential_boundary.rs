//! port-of: main/services/browser/credential-boundary.test.ts

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use aiden_browser::credential_boundary::{
    BROWSER_COMMENT_SELECTOR_REFUSED, BROWSER_IMAGE_OMITTED_CHANGED, BROWSER_IMAGE_OMITTED_FRAME,
    BROWSER_IMAGE_OMITTED_UNREADABLE, BROWSER_IMAGE_OMITTED_ZOOM, BROWSER_QUOTED_ATTRIBUTE_SELECTOR_REFUSED,
    BROWSER_SENSITIVE_TYPING_REFUSED, BROWSER_STATE_SELECTOR_REFUSED, BROWSER_VALUE_SELECTOR_REFUSED,
    BROWSER_XPATH_SELECTOR_REFUSED, BoundaryViewport, CredentialBoundaryPort, MaskedSnapshotImage, RawBitmap,
    assert_boundary_selector, boundary_refusal_of, browser_key_inserts_text, mask_browser_snapshot_image,
    scrub_browser_snapshot,
};
use aiden_browser::credential_fields::{CdpDomNode, CdpPort, sensitive_field_reach};
use aiden_browser::policies::{CREDENTIAL_MASK_GRAY, CssRect};
use aiden_browser::types::{
    BrowserAppearance, BrowserBounds, BrowserElement, BrowserImage, BrowserSnapshot, BrowserTab, BrowserViewport,
    BrowserViewportMode,
};
use serde_json::{Value, json};

const PASSWORD: i64 = 11;
const NAME: i64 = 12;
const FRAME: i64 = 13;

/// A hook that moves the page right after a screenshot (the TS `afterCapture`).
type AfterCapture = Box<dyn FnMut(&mut PageState) + Send>;

/// The fake page's movable layout and what it recorded.
struct PageState {
    revision: String,
    viewport: BoundaryViewport,
    boxes: HashMap<i64, CssRect>,
    captures: usize,
    encoded: Vec<RawBitmap>,
    fail_cdp: bool,
    after_capture: Option<AfterCapture>,
}

#[derive(Clone)]
struct FakePage {
    state: Arc<Mutex<PageState>>,
    frame: bool,
}

fn element(backend_node_id: i64, node_name: &str, local_name: &str, attributes: &[&str]) -> CdpDomNode {
    CdpDomNode {
        backend_node_id,
        node_type: 1,
        node_name: node_name.to_owned(),
        local_name: Some(local_name.to_owned()),
        attributes: (!attributes.is_empty()).then(|| attributes.iter().map(|a| (*a).to_owned()).collect()),
        ..CdpDomNode::default()
    }
}

fn document(children: Vec<CdpDomNode>) -> CdpDomNode {
    CdpDomNode {
        backend_node_id: 1,
        node_type: 9,
        node_name: "#document".to_owned(),
        children: (!children.is_empty()).then_some(children),
        ..CdpDomNode::default()
    }
}

impl FakePage {
    /// A page with a password field and a name field, whose layout a test can move.
    fn new(frame: bool) -> Self {
        let boxes = HashMap::from([
            (PASSWORD, CssRect { x: 10.0, y: 10.0, width: 20.0, height: 10.0 }),
            (NAME, CssRect { x: 10.0, y: 40.0, width: 20.0, height: 10.0 }),
            (FRAME, CssRect { x: 0.0, y: 60.0, width: 50.0, height: 30.0 }),
        ]);
        Self {
            state: Arc::new(Mutex::new(PageState {
                revision: "1:1".to_owned(),
                viewport: BoundaryViewport { width: 100.0, height: 100.0, scale: 1.0, scroll_x: 0.0, scroll_y: 0.0 },
                boxes,
                captures: 0,
                encoded: Vec::new(),
                fail_cdp: false,
                after_capture: None,
            })),
            frame,
        }
    }

    fn tree(&self) -> CdpDomNode {
        let mut children = vec![
            element(PASSWORD, "INPUT", "input", &["type", "password"]),
            element(NAME, "INPUT", "input", &["autocomplete", "name"]),
        ];
        if self.frame {
            children.push(element(FRAME, "IFRAME", "iframe", &[]));
        }
        document(children)
    }

    fn with<R>(&self, f: impl FnOnce(&mut PageState) -> R) -> R {
        f(&mut self.state.lock().unwrap())
    }
}

#[async_trait::async_trait]
impl CdpPort for FakePage {
    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        if self.with(|page| page.fail_cdp) {
            return Err("Target closed".to_owned());
        }
        match method {
            "DOM.getDocument" => Ok(json!({ "root": self.tree() })),
            "DOM.getContentQuads" => {
                let id = params["backendNodeId"].as_i64().unwrap_or_default();
                let rect = self.with(|page| page.boxes.get(&id).copied());
                let Some(CssRect { x, y, width, height }) = rect else {
                    return Err("Could not compute content quads.".to_owned());
                };
                Ok(json!({ "quads": [[x, y, x + width, y, x + width, y + height, x, y + height]] }))
            }
            other => Err(format!("unexpected {other}")),
        }
    }
}

#[async_trait::async_trait]
impl CredentialBoundaryPort for FakePage {
    fn cdp(&self) -> &dyn CdpPort {
        self
    }

    async fn viewport(&self) -> Result<BoundaryViewport, String> {
        Ok(self.with(|page| page.viewport))
    }

    fn document_revision(&self) -> String {
        self.with(|page| page.revision.clone())
    }

    async fn capture(&self) -> Result<BrowserImage, String> {
        self.with(|page| {
            page.captures += 1;
            if let Some(mut after) = page.after_capture.take() {
                after(page);
                page.after_capture = Some(after);
            }
        });
        Ok(BrowserImage { data: "captured".to_owned(), mime_type: "image/png".to_owned(), width: 200, height: 200 })
    }

    /// A 2x capture of the 100×100 viewport, every pixel white.
    fn decode(&self, _image: &BrowserImage) -> Result<RawBitmap, String> {
        Ok(RawBitmap { width: 200, height: 200, data: vec![255; 200 * 200 * 4] })
    }

    fn encode(&self, bitmap: &RawBitmap) -> BrowserImage {
        self.with(|page| page.encoded.push(bitmap.clone()));
        BrowserImage {
            data: "masked".to_owned(),
            mime_type: "image/png".to_owned(),
            width: bitmap.width,
            height: bitmap.height,
        }
    }
}

fn is_gray(bitmap: &RawBitmap, x: usize, y: usize) -> bool {
    let at = (y * bitmap.width as usize + x) * 4;
    bitmap.data[at] == CREDENTIAL_MASK_GRAY && bitmap.data[at + 3] == 255
}

/// ts: the password field is painted over in the image and the name field is not
#[tokio::test]
async fn the_password_field_is_painted_over_in_the_image_and_the_name_field_is_not() {
    let page = FakePage::new(false);
    let MaskedSnapshotImage::Masked { image, sensitive, masked } = mask_browser_snapshot_image(&page).await else {
        panic!("expected an image");
    };
    assert_eq!(image.data, "masked");
    assert_eq!(masked, 1);
    assert_eq!(sensitive.into_iter().collect::<Vec<_>>(), [PASSWORD]);
    let bitmap = page.with(|p| p.encoded.first().cloned()).expect("an encoded bitmap");
    for y in 20..40 {
        for x in 20..60 {
            assert!(is_gray(&bitmap, x, y), "{x},{y}");
        }
    }
    assert!(!is_gray(&bitmap, 30, 90), "the name field stays visible");
}

/// ts: a field that moved during capture is covered along its whole path
#[tokio::test]
async fn a_field_that_moved_during_capture_is_covered_along_its_whole_path() {
    let page = FakePage::new(false);
    page.with(|p| {
        p.after_capture = Some(Box::new(|p: &mut PageState| {
            p.boxes.insert(PASSWORD, CssRect { x: 60.0, y: 10.0, width: 20.0, height: 10.0 });
        }));
    });
    let result = mask_browser_snapshot_image(&page).await;
    assert!(matches!(result, MaskedSnapshotImage::Masked { .. }));
    let bitmap = page.with(|p| p.encoded.first().cloned()).expect("an encoded bitmap");
    // Before (10..30), after (60..80) and the stretch between them, at 2x.
    for x in [25, 90, 140] {
        assert!(is_gray(&bitmap, x, 30), "x {x}");
    }
}

/// ts: a visible frame that can't be inspected drops the image before anything is captured
#[tokio::test]
async fn a_visible_frame_that_can_t_be_inspected_drops_the_image_before_anything_is_captured() {
    let page = FakePage::new(true);
    let result = mask_browser_snapshot_image(&page).await;
    assert_eq!(
        result,
        MaskedSnapshotImage::Omitted {
            omitted: BROWSER_IMAGE_OMITTED_FRAME.to_owned(),
            sensitive: HashSet::from([PASSWORD]),
        }
    );
    assert_eq!(page.with(|p| p.captures), 0);
}

/// ts: a frame that scrolled out of view no longer blocks the image
#[tokio::test]
async fn a_frame_that_scrolled_out_of_view_no_longer_blocks_the_image() {
    let page = FakePage::new(true);
    page.with(|p| p.boxes.insert(FRAME, CssRect { x: 0.0, y: 120.0, width: 50.0, height: 30.0 }));
    assert!(matches!(mask_browser_snapshot_image(&page).await, MaskedSnapshotImage::Masked { .. }));
}

fn omitted(result: &MaskedSnapshotImage) -> Option<&str> {
    match result {
        MaskedSnapshotImage::Omitted { omitted, .. } => Some(omitted),
        MaskedSnapshotImage::Masked { .. } => None,
    }
}

/// ts: navigation, scrolling or zoom during capture leaves the image out
#[tokio::test]
async fn navigation_scrolling_or_zoom_during_capture_leaves_the_image_out() {
    let navigated = FakePage::new(false);
    navigated.with(|p| p.after_capture = Some(Box::new(|p: &mut PageState| p.revision = "2:1".to_owned())));
    let navigated_result = mask_browser_snapshot_image(&navigated).await;
    assert_eq!(omitted(&navigated_result), Some(BROWSER_IMAGE_OMITTED_CHANGED));

    let scrolled = FakePage::new(false);
    scrolled.with(|p| p.after_capture = Some(Box::new(|p: &mut PageState| p.viewport.scroll_y = 30.0)));
    let scrolled_result = mask_browser_snapshot_image(&scrolled).await;
    assert_eq!(omitted(&scrolled_result), Some(BROWSER_IMAGE_OMITTED_CHANGED));

    let zoomed = FakePage::new(false);
    zoomed.with(|p| p.viewport.scale = 1.5);
    let zoomed_result = mask_browser_snapshot_image(&zoomed).await;
    assert_eq!(omitted(&zoomed_result), Some(BROWSER_IMAGE_OMITTED_ZOOM));
    assert_eq!(zoomed.with(|p| p.captures), 0);
}

/// ts: a page whose fields can't be read gets no image
#[tokio::test]
async fn a_page_whose_fields_can_t_be_read_gets_no_image() {
    let page = FakePage::new(false);
    page.with(|p| p.fail_cdp = true);
    let result = mask_browser_snapshot_image(&page).await;
    assert_eq!(omitted(&result), Some(BROWSER_IMAGE_OMITTED_UNREADABLE));
    assert_eq!(page.with(|p| p.captures), 0);
}

/// ts: a page without sensitive fields keeps its capture untouched
#[tokio::test]
async fn a_page_without_sensitive_fields_keeps_its_capture_untouched() {
    let page = FakePage::new(false);
    page.with(|p| p.boxes.remove(&PASSWORD));
    let MaskedSnapshotImage::Masked { image, .. } = mask_browser_snapshot_image(&page).await else {
        panic!("expected an image");
    };
    assert_eq!(image.data, "captured");
    assert_eq!(page.with(|p| p.encoded.len()), 0);
}

fn snapshot_element(
    ref_id: &str,
    tag: &str,
    text: &str,
    selector: &str,
    attributes: Option<&[(&str, &str)]>,
) -> BrowserElement {
    BrowserElement {
        ref_id: ref_id.to_owned(),
        tag: tag.to_owned(),
        role: None,
        text: text.to_owned(),
        selector: selector.to_owned(),
        bounds: BrowserBounds { x: 0.0, y: 0.0, width: 1.0, height: 1.0 },
        attributes: attributes
            .map(|pairs| pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect::<BTreeMap<_, _>>()),
        source: None,
    }
}

fn snapshot(text: &str, elements: Vec<BrowserElement>, accessibility_tree: Option<Value>) -> BrowserSnapshot {
    // TS passes `{} as BrowserTab`; the scrubber never reads the tab.
    let tab = BrowserTab {
        presentation_chat_id: None,
        selected_in_chat: None,
        id: String::new(),
        workspace_id: String::new(),
        profile_id: String::new(),
        url: String::new(),
        title: String::new(),
        favicon: None,
        loading: false,
        can_go_back: false,
        can_go_forward: false,
        error: None,
        crashed: false,
        audible: false,
        muted: false,
        viewport: BrowserViewport {
            mode: BrowserViewportMode::Fill,
            width: 1280,
            height: 720,
            device_name: None,
            ratio_locked: None,
        },
        appearance: BrowserAppearance::System,
        zoom: 1.0,
        recording: false,
        grabbing: None,
        agent_controlling: false,
        floating: false,
        picture_in_picture: None,
        visible: None,
        held_for_person: None,
    };
    let mut snapshot: BrowserSnapshot = serde_json::from_value(json!({
        "tab": serde_json::to_value(tab).unwrap(),
        "text": text,
        "elements": [],
        "diagnostics": [],
    }))
    .unwrap();
    snapshot.elements = elements;
    snapshot.accessibility_tree = accessibility_tree;
    snapshot
}

/// ts: scrubbing drops a sensitive field's value, value text and rendered text, and nothing else
#[test]
fn scrubbing_drops_a_sensitive_field_s_value_value_text_and_rendered_text_and_nothing_else() {
    let snapshot = snapshot(
        "Sign in",
        vec![
            snapshot_element(
                "1-0",
                "input",
                "Password",
                "#pw",
                Some(&[("type", "password"), ("placeholder", "Password")]),
            ),
            snapshot_element("1-1", "div", "482913", "#otp", Some(&[("autocomplete", "one-time-code")])),
            snapshot_element("1-2", "input", "Email", "#email", Some(&[("type", "email")])),
        ],
        Some(json!({
            "nodes": [
                { "nodeId": "1", "role": { "value": "RootWebArea" }, "childIds": ["2", "5", "7"] },
                { "nodeId": "2", "backendDOMNodeId": 40, "role": { "value": "textbox" }, "name": { "value": "Code" }, "value": { "type": "string", "value": "482913" }, "properties": [{ "name": "valuetext", "value": { "value": "482913" } }, { "name": "focused", "value": { "value": true } }], "childIds": ["3"] },
                { "nodeId": "3", "role": { "value": "generic" }, "childIds": ["4"] },
                { "nodeId": "4", "role": { "value": "StaticText" }, "name": { "value": "482913" } },
                { "nodeId": "5", "backendDOMNodeId": 41, "role": { "value": "textbox" }, "name": { "value": "Email" }, "value": { "type": "string", "value": "ada@example.com" }, "childIds": ["6"] },
                { "nodeId": "6", "role": { "value": "StaticText" }, "name": { "value": "ada@example.com" } },
                { "nodeId": "7", "role": { "value": "button" }, "name": { "value": "Continue" } },
            ],
        })),
    );
    let page = document(vec![
        element(40, "INPUT", "input", &["autocomplete", "one-time-code", "aria-label", "Code"]),
        element(41, "INPUT", "input", &["type", "email", "aria-label", "Email"]),
    ]);
    let scrubbed = scrub_browser_snapshot(&snapshot, &sensitive_field_reach(&page, HashSet::from([40])).unwrap());
    let serialized = serde_json::to_string(&scrubbed).unwrap();
    assert!(!serialized.contains("482913"));
    assert!(serialized.contains("ada@example.com"), "ordinary fields keep their values");
    let nodes = scrubbed.accessibility_tree.as_ref().unwrap()["nodes"].as_array().unwrap().clone();
    assert_eq!(nodes.iter().map(|n| n["nodeId"].as_str().unwrap()).collect::<Vec<_>>(), ["1", "2", "5", "6", "7"]);
    let code = nodes.iter().find(|n| n["nodeId"] == "2").unwrap();
    assert_eq!(code["name"], json!({ "value": "Code" }), "the field keeps its label");
    assert_eq!(
        code["properties"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect::<Vec<_>>(),
        ["focused"]
    );
    assert_eq!(scrubbed.elements.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(), ["Password", "", "Email"]);
}

/// ts: a sensitive field's locator never carries what it holds; other locators stay as they are
#[test]
fn a_sensitive_field_s_locator_never_carries_what_it_holds_other_locators_stay_as_they_are() {
    let snapshot = snapshot(
        "",
        vec![
            snapshot_element(
                "1-0",
                "textarea",
                "",
                "internal:text=\"4111111111111111\"i",
                Some(&[("autocomplete", "cc-number"), ("name", "card")]),
            ),
            snapshot_element("1-1", "input", "", "#pw", Some(&[("type", "password")])),
            snapshot_element("1-2", "button", "Pay 4111", "internal:role=button[name=\"Pay 4111\"i]", None),
        ],
        None,
    );
    let scrubbed =
        scrub_browser_snapshot(&snapshot, &sensitive_field_reach(&document(Vec::new()), HashSet::new()).unwrap());
    assert!(!serde_json::to_string(&scrubbed.elements[0]).unwrap().contains("4111"));
    assert!(!scrubbed.elements[0].selector.is_empty(), "the field can still be found");
    assert_eq!(scrubbed.elements[1].selector, "#pw");
    assert_eq!(scrubbed.elements[2].selector, snapshot.elements[2].selector, "a button keeps its name");
}

/// ts: only keys that put text into a field count as typing
#[test]
fn only_keys_that_put_text_into_a_field_count_as_typing() {
    let inserting: [(&str, &[&str]); 6] =
        [("a", &[]), ("7", &[]), ("Control+v", &[]), ("v", &["Meta"]), ("V", &["Control"]), ("Insert", &["Shift"])];
    for (key, modifiers) in inserting {
        assert!(browser_key_inserts_text(key, modifiers), "{key} {}", modifiers.join("+"));
    }
    let other: [(&str, &[&str]); 8] = [
        ("Enter", &[]),
        ("Tab", &[]),
        ("Backspace", &[]),
        ("ArrowDown", &[]),
        ("a", &["Shift"]),
        ("Control+a", &[]),
        ("c", &["Meta"]),
        ("Escape", &[]),
    ];
    for (key, modifiers) in other {
        assert!(!browser_key_inserts_text(key, modifiers), "{key} {}", modifiers.join("+"));
    }
}

fn refuses(selector: &str, message: &str) {
    assert_eq!(assert_boundary_selector(Some(selector)), Err(message.to_owned()), "{selector}");
}

/// ts: a Bot can't find a field by what is typed in it or its state, or use XPath
#[test]
fn a_bot_can_t_find_a_field_by_what_is_typed_in_it_or_its_state_or_use_xpath() {
    for selector in [
        "input[value^=\"a\"]",
        "input[ VALUE$='1']",
        "[*|value]",
        "internal:attr=[value=\"x\"]",
        "input[/**/value^='a']",
        "input[v\\61lue]",
    ] {
        refuses(selector, BROWSER_VALUE_SELECTOR_REFUSED);
    }
    for selector in [
        "xpath=//input[@value='hunter2']",
        "xpath=//textarea[starts-with(.,'4111')]",
        " *xpath = //form",
        "xpath:light=//form",
        "//form[contains(.,'4111')]",
        "(//textarea)[1]",
        "textarea >> ..",
        "form >> //textarea[starts-with(.,'4')]",
        "form >> internal:has=\"//textarea[starts-with(.,'4')]\"",
        "form >> internal:has=\" xpath=//textarea\"",
        "form >> internal:or = \"..//textarea\"",
    ] {
        refuses(selector, BROWSER_XPATH_SELECTOR_REFUSED);
    }
    for selector in [
        "select[autocomplete=cc-exp-month] option:nth-child(5):checked",
        "option:/**/checked",
        "option:CHECKED",
        "select:has(option:nth-child(5):checked)",
        "input:not(:placeholder-shown)",
        "form >> internal:has=\"option:nth-child(5):checked\"",
        "form >> internal:has-not=\"#csc:empty\"",
        ":is(#pw:valid)",
        "#pw:invalid",
        "#pw:user-valid",
        "#pw:user-invalid",
        "#year:in-range",
        "#year:out-of-range",
        "#pw:autofill",
        "#pw:-webkit-autofill",
        "#otp:blank",
        "input:indeterminate",
        "option:default",
        "#pw:dir(rtl)",
        "card-field:state(complete)",
    ] {
        refuses(selector, BROWSER_STATE_SELECTOR_REFUSED);
    }
    for selector in [
        "#exp option:not([title=\"/*\"]):nth-child(5)[/**/selected]",
        "input:not([title='/*'])[/**/value^='4111']",
        "option:not([title=\"/*\"]):/**/checked",
        "form /* note */ > button",
        "form >> internal:has=\"button /**/\"",
    ] {
        refuses(selector, BROWSER_COMMENT_SELECTOR_REFUSED);
    }
    for selector in [
        "internal:role=radio[\"checked\"=true]",
        "internal:role=radio[ 'selected' ]",
        "#visa >> internal:and=\"internal:role=radio['checked'=true]\"",
        "internal:attr=[\"value\"=/^hunt/]",
        "internal:testid=['value'=/^hunt/]",
        "#exp >> internal:attr=['selected']",
    ] {
        refuses(selector, BROWSER_QUOTED_ATTRIBUTE_SELECTOR_REFUSED);
    }
    for selector in [
        "role=textbox[name='Password']",
        "#password",
        "input[name=otp]",
        "text=Value proposition",
        "button.value-chip",
        "text=Open https://example.com/docs",
        "text=Signed in as sam@example.com",
        "a[href^='https://example.com']",
        "role=button[name=\"...\"]",
        "button:has-text(\"...more\")",
        "internal:role=button[name=\"...more\"i]",
        "a[href^=\"//cdn.example.com\"]",
        "text=\"//comment\"",
        "text=Loading...",
        "input:required",
        "input:optional",
        "input:read-write",
        "button:enabled",
        "input:focus",
        "li:nth-child(2)",
        "button:visible",
        "internal:role=checkbox[checked=true]",
        "internal:role=option[selected]",
        "text=Status: valid",
        "form:has(input:required)",
    ] {
        assert_eq!(assert_boundary_selector(Some(selector)), Ok(()), "{selector}");
    }
}

/// ts: a refusal thrown in the page reaches the Bot as its sentence alone; other errors pass through
#[test]
fn a_refusal_thrown_in_the_page_reaches_the_bot_as_its_sentence_alone_other_errors_pass_through() {
    let from_page =
        format!("Error: {BROWSER_SENSITIVE_TYPING_REFUSED}\n    at <anonymous>:1:1269\n    at <anonymous>:1:1908");
    assert_eq!(boundary_refusal_of(&from_page), BROWSER_SENSITIVE_TYPING_REFUSED);
    let other = "Error: Input not found\n    at <anonymous>:1:20";
    assert_eq!(boundary_refusal_of(other), other);
}
