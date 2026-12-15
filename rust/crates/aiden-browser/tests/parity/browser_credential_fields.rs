//! port-of: main/services/browser/credential-fields.test.ts

use std::cell::Cell;
use std::collections::HashSet;

use aiden_browser::credential_fields::{
    CdpDomNode, SensitiveFieldMemory, autocomplete_field_tokens, is_sensitive_field, quads_bounds, scan_credential_tree,
};
use aiden_browser::policies::CssRect;
use serde_json::{Value, json};

thread_local! {
    static NEXT_ID: Cell<i64> = const { Cell::new(1) };
}

fn next_id() -> i64 {
    NEXT_ID.with(|id| {
        let value = id.get();
        id.set(value + 1);
        value
    })
}

/// `element(localName, attributes, children, extra)` as the CDP JSON the walker reads.
fn element(local_name: &str, attributes: &[(&str, &str)], children: Vec<Value>, extra: Value) -> Value {
    let mut node = json!({
        "backendNodeId": next_id(),
        "nodeType": 1,
        "nodeName": local_name.to_ascii_uppercase(),
        "localName": local_name,
        "attributes": attributes.iter().flat_map(|(k, v)| [*k, *v]).collect::<Vec<_>>(),
        "children": children,
    });
    if let Value::Object(extra) = extra {
        node.as_object_mut().unwrap().extend(extra);
    }
    node
}

fn document_node(children: Vec<Value>) -> Value {
    json!({ "backendNodeId": next_id(), "nodeType": 9, "nodeName": "#document", "children": children })
}

fn id(node: &Value) -> i64 {
    node["backendNodeId"].as_i64().unwrap()
}

fn sensitive(node: &Value) -> bool {
    let parsed: CdpDomNode = serde_json::from_value(node.clone()).unwrap();
    is_sensitive_field(parsed.local_name.as_deref().unwrap_or(&parsed.node_name), parsed.attributes.as_deref())
}

/// ts: password inputs and credential, one-time code and card autocomplete fields are sensitive
#[test]
fn password_inputs_and_credential_one_time_code_and_card_autocomplete_fields_are_sensitive() {
    let none = || json!({});
    let sensitive_nodes = [
        element("input", &[("type", "password")], vec![], none()),
        element("input", &[("type", " PassWord ")], vec![], none()),
        element("input", &[("type", "text"), ("autocomplete", "one-time-code")], vec![], none()),
        element("input", &[("autocomplete", "section-login current-password")], vec![], none()),
        element("input", &[("autocomplete", "new-password webauthn")], vec![], none()),
        element("input", &[("autocomplete", "billing cc-number")], vec![], none()),
        element("input", &[("autocomplete", "shipping cc-csc")], vec![], none()),
        element("select", &[("autocomplete", "cc-exp-month")], vec![], none()),
        element("div", &[("contenteditable", "true"), ("autocomplete", "one-time-code")], vec![], none()),
    ];
    for node in &sensitive_nodes {
        assert!(sensitive(node), "{}", node["attributes"]);
    }
    let ordinary = [
        element("input", &[("type", "text"), ("name", "password")], vec![], none()),
        element("input", &[("type", "email"), ("autocomplete", "username")], vec![], none()),
        element("input", &[("autocomplete", "shipping postal-code")], vec![], none()),
        element("input", &[("autocomplete", "section-cc tel")], vec![], none()),
        element("div", &[("type", "password")], vec![], none()),
        element("input", &[("type", "search"), ("aria-label", "Password manager search")], vec![], none()),
    ];
    for node in &ordinary {
        assert!(!sensitive(node), "{}", node["attributes"]);
    }
    assert_eq!(autocomplete_field_tokens(Some("section-a billing CC-Number")), ["cc-number"]);
}

/// ts: the walker finds fields in shadow roots and same-process frames, and reports unreadable frames
#[test]
fn the_walker_finds_fields_in_shadow_roots_and_same_process_frames_and_reports_unreadable_frames() {
    let none = || json!({});
    let shadow_password = element("input", &[("type", "password")], vec![], none());
    let framed = element("input", &[("autocomplete", "one-time-code")], vec![], none());
    let card = element("input", &[("autocomplete", "cc-number")], vec![], none());
    let templated = element("input", &[("type", "password")], vec![], none());
    let remote = element("iframe", &[("src", "https://pay.example/")], vec![], json!({ "frameId": "remote" }));
    let embed = element("embed", &[("type", "application/pdf")], vec![], none());
    let fragment = json!({
        "backendNodeId": next_id(), "nodeType": 11, "nodeName": "#document-fragment", "children": [shadow_password.clone()],
    });
    let host = element("login-form", &[], vec![], json!({ "shadowRoots": [fragment] }));
    let same_origin = element(
        "iframe",
        &[("src", "/frame")],
        vec![],
        json!({
            "frameId": "local",
            "contentDocument": document_node(vec![element("html", &[], vec![element("body", &[], vec![framed.clone()], none())], none())]),
        }),
    );
    let template = element("template", &[], vec![], json!({ "templateContent": document_node(vec![templated]) }));
    let root = document_node(vec![element(
        "html",
        &[],
        vec![element(
            "body",
            &[],
            vec![host, same_origin, card.clone(), template, remote.clone(), embed.clone()],
            none(),
        )],
        none(),
    )]);
    let root: CdpDomNode = serde_json::from_value(root).unwrap();
    let scan = scan_credential_tree(&root, &HashSet::new()).unwrap();
    assert_eq!(scan.sensitive, [id(&shadow_password), id(&framed), id(&card)]);
    assert_eq!(scan.opaque_frames, [id(&remote), id(&embed)]);
}

fn sorted(set: HashSet<i64>) -> Vec<i64> {
    let mut items: Vec<i64> = set.into_iter().collect();
    items.sort_unstable();
    items
}

/// ts: a tab remembers the fields it saw per renderer process, newest kept
#[test]
fn a_tab_remembers_the_fields_it_saw_per_renderer_process_newest_kept() {
    let mut memory = SensitiveFieldMemory::new();
    memory.remember(7, [41, 42]);
    assert_eq!(sorted(memory.of(7)), [41, 42]);
    assert_eq!(memory.of(8).len(), 0, "another process's node ids are other nodes");
    memory.remember(7, (0..10_000).map(|index| 1_000 + index));
    assert!(memory.of(7).contains(&10_999));
    assert!(!memory.of(7).contains(&41));
    assert!(memory.of(7).len() < 10_000);
    memory.remember(9, [5]);
    for process in 10..100 {
        memory.remember(process, [1]);
        memory.remember(9, [5]);
    }
    assert!(memory.of(9).contains(&5));
    assert_eq!(memory.of(10).len(), 0, "a process not seen for long is forgotten");
}

/// ts: quads become one bounding box; degenerate quads are none
#[test]
fn quads_become_one_bounding_box_degenerate_quads_are_none() {
    assert_eq!(
        quads_bounds(&[
            vec![10.0, 20.0, 110.0, 20.0, 110.0, 60.0, 10.0, 60.0],
            vec![0.0, 70.0, 50.0, 70.0, 50.0, 90.0, 0.0, 90.0]
        ]),
        Some(CssRect { x: 0.0, y: 20.0, width: 110.0, height: 70.0 })
    );
    assert_eq!(quads_bounds(&[vec![5.0; 8]]), None);
    assert_eq!(quads_bounds(&[]), None);
}

#[cfg(target_os = "macos")]
mod chromium_cases {
    use std::collections::{BTreeMap, HashSet};
    use std::sync::Arc;
    use std::time::Duration;

    use aiden_browser::credential_boundary::{
        BROWSER_BOUNDARY_AUTHOR_NAMED_ROLES, BROWSER_COMMENT_SELECTOR_REFUSED, BROWSER_LOCATOR_UNCHECKED_REFUSED,
        BROWSER_OPAQUE_TYPING_REFUSED, BROWSER_QUOTED_ATTRIBUTE_SELECTOR_REFUSED, BROWSER_RECALL_FIELD_FUNCTION,
        BROWSER_SENSITIVE_FIELD_SOURCE, BROWSER_SENSITIVE_TYPING_REFUSED, BROWSER_STATE_SELECTOR_REFUSED,
        BROWSER_VALUE_SELECTOR_REFUSED, BROWSER_XPATH_SELECTOR_REFUSED, assert_boundary_selector,
        browser_boundary_locator_expression, browser_boundary_selectors_expression, browser_typing_guard_source,
        scrub_browser_snapshot,
    };
    use aiden_browser::credential_fields::{
        CdpPort, SensitiveFieldMemory, scan_sensitive_field_reach, scan_sensitive_fields, sensitive_field_boxes,
        sensitive_field_ids,
    };
    use aiden_browser::engine::{BrowserEngine, SidecarBrowserEngine, UserAction};
    use aiden_browser::playwright_source::PLAYWRIGHT_INJECTED_SOURCE;
    use aiden_browser::policies::CssRect;
    use aiden_browser::types::{BrowserAppearance, BrowserSnapshot, BrowserTab, BrowserViewport, BrowserViewportMode};
    use serde_json::{Value, json};

    use crate::generative_ui_containment::{Reply, Site, bundled_browser_engine};

    const PLAYWRIGHT_OPTIONS: &str = r#"{"isUnderTest":false,"sdkLanguage":"javascript","testIdAttributeName":"data-testid","stableRafCount":1,"browserName":"chromium","shouldPrependErrorPrefix":false,"isUtilityWorld":true,"customEngines":[]}"#;

    struct SidecarCdp {
        engine: Arc<SidecarBrowserEngine>,
        tab_id: String,
    }

    #[async_trait::async_trait]
    impl CdpPort for SidecarCdp {
        async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            self.engine
                .interact(&self.tab_id, "cdp", json!({ "method": method, "params": params }))
                .map_err(|e| e.to_string())
        }
    }

    fn poll<T>(what: &str, mut read: impl FnMut() -> Option<T>) -> T {
        use aiden_core::Clock as _;
        let clock = aiden_core::SystemClock::new();
        let deadline = Duration::from_secs(15);
        loop {
            if let Some(value) = read() {
                return value;
            }
            assert!(clock.monotonic() < deadline, "timed out waiting for {what}");
            std::thread::park_timeout(Duration::from_millis(50));
        }
    }

    fn launch_tab(tab_id: &str, url: &str) -> (Arc<SidecarBrowserEngine>, SidecarCdp) {
        let engine = Arc::new(SidecarBrowserEngine::with_binary(bundled_browser_engine()).ephemeral());
        engine.create_page(UserAction::explicit(), "ws", tab_id, "default", Some(url)).expect("open tab");
        let cdp = SidecarCdp { engine: Arc::clone(&engine), tab_id: tab_id.to_owned() };
        (engine, cdp)
    }

    fn wait_loaded(engine: &SidecarBrowserEngine, tab_id: &str, marker_js: &str) {
        poll("page ready", || {
            engine
                .interact(tab_id, "evaluate", json!({ "expression": marker_js }))
                .ok()
                .and_then(|v| v["value"].as_bool())
                .filter(|b| *b)
        });
    }

    async fn eval_in_world(cdp: &SidecarCdp, context_id: i64, expression: &str) -> Value {
        cdp.call(
            "Runtime.evaluate",
            json!({ "expression": expression, "contextId": context_id, "returnByValue": true }),
        )
        .await
        .expect("Runtime.evaluate")
    }

    async fn eval_str_in_world(cdp: &SidecarCdp, context_id: i64, expression: &str) -> String {
        let res = eval_in_world(cdp, context_id, expression).await;
        if let Some(desc) = res.pointer("/exceptionDetails/exception/description").and_then(Value::as_str) {
            let msg = desc.split("\n    at ").next().unwrap_or(desc).trim_start_matches("Error: ");
            return format!("error: {msg}");
        }
        if let Some(text) = res.pointer("/exceptionDetails/text").and_then(Value::as_str) {
            return format!("error: {text}");
        }
        res.pointer("/result/value").and_then(Value::as_str).unwrap_or_default().to_owned()
    }

    struct BoundaryWorld<'a> {
        cdp: &'a SidecarCdp,
        context_id: i64,
    }

    impl<'a> BoundaryWorld<'a> {
        async fn create(cdp: &'a SidecarCdp) -> Self {
            let tree = cdp.call("Page.getFrameTree", json!({})).await.expect("getFrameTree");
            let frame_id = tree.pointer("/frameTree/frame/id").and_then(Value::as_str).expect("frameId").to_owned();
            let world = cdp
                .call("Page.createIsolatedWorld", json!({ "frameId": frame_id, "worldName": "aiden-boundary-test" }))
                .await
                .expect("createIsolatedWorld");
            let context_id = world["executionContextId"].as_i64().expect("executionContextId");
            let install = format!(
                "(()=>{{const module={{exports:{{}}}};{PLAYWRIGHT_INJECTED_SOURCE}\nglobalThis.__aidenPlaywright=new (module.exports.InjectedScript())(globalThis,{PLAYWRIGHT_OPTIONS});}})()"
            );
            let res = eval_in_world(cdp, context_id, &install).await;
            assert!(res.get("exceptionDetails").is_none(), "playwright install failed: {res}");
            Self { cdp, context_id }
        }

        async fn run(&self, expr: &str) -> String {
            eval_str_in_world(self.cdp, self.context_id, expr).await
        }

        fn element_id(expr: &str) -> String {
            format!("(()=>{{const e={expr};return e?(e.id||e.localName):'none';}})()")
        }

        async fn plain(&self, selector: &str) -> String {
            let sel = serde_json::to_string(selector).unwrap();
            self.run(&format!(
                "(()=>{{const p=globalThis.__aidenPlaywright;const list=p.querySelectorAll(p.parseSelector({sel}),document);return list.length?list.map((e)=>e.id||e.localName).join(','):'none';}})()"
            ))
            .await
        }

        async fn count(&self, selector: &str) -> i64 {
            let sel = serde_json::to_string(selector).unwrap();
            let res = eval_in_world(
                self.cdp,
                self.context_id,
                &format!("(()=>{{const p=globalThis.__aidenPlaywright;return p.querySelectorAll(p.parseSelector({sel}),document).length;}})()"),
            )
            .await;
            res.pointer("/result/value").and_then(Value::as_i64).unwrap_or(-1)
        }

        async fn bot(&self, selector: &str) -> String {
            if let Err(reason) = assert_boundary_selector(Some(selector)) {
                return format!("refused: {reason}");
            }
            self.run(&Self::element_id(&browser_boundary_locator_expression(selector))).await
        }
    }

    fn dummy_tab() -> BrowserTab {
        BrowserTab {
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
        }
    }

    /// ts: Chromium: boxes match where fields are drawn, hidden ones are skipped, and a cross-site frame is unreadable
    #[tokio::test]
    async fn chromium_boxes_match_where_fields_are_drawn_hidden_ones_are_skipped_and_a_cross_site_frame_is_unreadable()
    {
        let frame_html = r#"<body style="margin:0"><input id="inner" autocomplete="one-time-code" style="position:absolute;left:10px;top:20px;width:100px;height:30px;border:0;padding:0"></body>"#;
        let site = Site::listen(move |path, _| {
            if path.starts_with("/frame") {
                return Reply::html(frame_html);
            }
            Reply::html("placeholder")
        });
        let port = site.origin.rsplit(':').next().expect("port").to_owned();
        let main_site = Site::listen(move |path, _| {
            if path.starts_with("/frame") {
                return Reply::html(frame_html);
            }
            let cross = if path.contains("cross") {
                format!(
                    r#"<iframe src="http://localhost:{port}/frame" style="position:absolute;left:20px;top:420px;width:200px;height:100px;border:0"></iframe>"#
                )
            } else {
                String::new()
            };
            Reply::html(format!(
                r#"<body style="margin:0;height:3000px">
      <input id="pw" type="password" style="position:absolute;left:50px;top:300px;width:200px;height:40px;border:0;padding:0">
      <input id="card" autocomplete="cc-number" style="position:absolute;left:50px;top:360px;width:180px;height:30px;border:0;padding:0">
      <input id="gone" type="password" style="display:none">
      <input id="name" autocomplete="name" style="position:absolute;left:300px;top:300px;width:100px;height:30px">
      <iframe id="same" src="/frame" style="position:absolute;left:300px;top:100px;width:300px;height:150px;border:0"></iframe>
      <iframe src="http://localhost:{port}/frame" style="width:0;height:0;border:0"></iframe>
      {cross}
    </body>"#
            ))
        });

        let tab = "cred-boxes";
        let (engine, cdp) = launch_tab(tab, &format!("{}/", main_site.origin));
        engine.resize(tab, 800.0, 600.0, 2.0).expect("resize");
        wait_loaded(&engine, tab, "Boolean(document.getElementById('same')?.contentDocument?.getElementById('inner'))");
        engine.interact(tab, "evaluate", json!({ "expression": "window.scrollTo(0, 100); true" })).expect("scroll");
        poll("scroll applied", || {
            engine
                .interact(tab, "evaluate", json!({ "expression": "window.scrollY === 100" }))
                .ok()
                .and_then(|v| v["value"].as_bool())
                .filter(|b| *b)
        });

        let empty = HashSet::new();
        let result = sensitive_field_boxes(&cdp, 800.0, 600.0, &empty).await.expect("sensitive_field_boxes");
        assert_eq!(result.sensitive.len(), 4);
        assert_eq!(sensitive_field_ids(&cdp, &empty).await.expect("ids").len(), 4);
        let mut boxes: Vec<CssRect> = result.fields.iter().map(|f| f.box_rect).collect();
        boxes.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
        assert_eq!(
            boxes,
            vec![
                CssRect { x: 310.0, y: 20.0, width: 100.0, height: 30.0 },
                CssRect { x: 50.0, y: 200.0, width: 200.0, height: 40.0 },
                CssRect { x: 50.0, y: 260.0, width: 180.0, height: 30.0 },
            ]
        );
        assert_eq!(result.opaque_frames, 0);

        engine.navigate(tab, &format!("{}/?cross", main_site.origin)).expect("navigate cross");
        wait_loaded(
            &engine,
            tab,
            "document.querySelectorAll('iframe').length === 3 && Boolean(document.getElementById('same')?.contentDocument?.getElementById('inner'))",
        );
        let cross_site = sensitive_field_boxes(&cdp, 800.0, 600.0, &empty).await.expect("cross boxes");
        assert_eq!(cross_site.opaque_frames, 1);
        assert_eq!(cross_site.sensitive.len(), 4);
        engine.shutdown();
    }

    /// ts: Chromium: the in-page typing guard follows focus through shadow roots and frames
    #[tokio::test]
    async fn chromium_the_in_page_typing_guard_follows_focus_through_shadow_roots_and_frames() {
        let remote_site = Site::listen(|_, _| Reply::html(r#"<input id="remote">"#));
        let remote_port = remote_site.origin.rsplit(':').next().expect("port").to_owned();
        let cross_url = format!("http://localhost:{remote_port}/remote");
        let site = Site::listen(move |path, _| {
            if path.starts_with("/card") {
                return Reply::html(r#"<input id="card" autocomplete="billing cc-number"><input id="plain">"#);
            }
            Reply::html(format!(
                r#"<input id="pw" type="password"><input id="name" autocomplete="name"><div id="host"></div>
      <iframe id="same" src="/card"></iframe><iframe id="cross" src="http://localhost:{remote_port}/remote"></iframe>
      <script>document.getElementById("host").attachShadow({{ mode: "open" }}).innerHTML = '<input id="otp" autocomplete="one-time-code">';</script>"#
            ))
        });

        let tab = "cred-guard";
        let (engine, _cdp) = launch_tab(tab, &format!("{}/", site.origin));
        wait_loaded(
            &engine,
            tab,
            "Boolean(document.getElementById('same')?.contentDocument?.getElementById('card')) && Boolean(document.getElementById('host')?.shadowRoot?.getElementById('otp'))",
        );
        let cross_index = poll("cross frame loaded", || {
            let list = engine.interact(tab, "frames", json!({})).ok()?.get("frames")?.as_array()?.clone();
            list.into_iter().find(|f| f["url"] == cross_url)?.get("index")?.as_u64()
        });

        let guard = |element: &str| -> String {
            let expr = format!(
                "(()=>{{try{{{BROWSER_SENSITIVE_FIELD_SOURCE}{}return 'ok';}}catch(err){{return String(err.message||err);}}}})()",
                browser_typing_guard_source(element)
            );
            engine.interact(tab, "evaluate", json!({ "expression": expr })).expect("eval guard")["value"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        };

        engine.interact(tab, "evaluate", json!({ "expression": "document.getElementById('name').focus()" })).unwrap();
        assert_eq!(guard("null"), "ok");
        assert!(guard(r#"document.getElementById("pw")"#).contains(&BROWSER_SENSITIVE_TYPING_REFUSED[..30]));

        engine.interact(tab, "evaluate", json!({ "expression": "document.getElementById('pw').focus()" })).unwrap();
        assert!(guard("null").contains("password, one-time code or card"));

        engine
            .interact(
                tab,
                "evaluate",
                json!({ "expression": "document.getElementById('host').shadowRoot.getElementById('otp').focus()" }),
            )
            .unwrap();
        assert!(guard("null").contains("password, one-time code or card"));

        engine
            .interact(
                tab,
                "evaluate",
                json!({ "expression": "document.getElementById('same').contentDocument.getElementById('card').focus()" }),
            )
            .unwrap();
        assert!(guard("null").contains("password, one-time code or card"));

        engine
            .interact(
                tab,
                "evaluate",
                json!({ "expression": "document.getElementById('same').contentDocument.getElementById('plain').focus()" }),
            )
            .unwrap();
        assert_eq!(guard("null"), "ok");

        engine
            .interact(
                tab,
                "evaluate",
                json!({ "expression": "document.getElementById('remote').focus()", "frame": cross_index }),
            )
            .unwrap();
        assert!(guard("null").contains(BROWSER_OPAQUE_TYPING_REFUSED));
        engine.shutdown();
    }

    /// ts: Chromium: a password field the page turns into plain text stays sensitive once seen, and the typing guard still refuses it
    #[tokio::test]
    async fn chromium_a_password_field_the_page_turns_into_plain_text_stays_sensitive_once_seen_and_the_typing_guard_still_refuses_it()
     {
        let site = Site::listen(|_, _| {
            Reply::html(
                r#"<input id="pw" type="password" value="hunter2" aria-label="Password">
      <button id="show" onclick="const f=document.getElementById('pw');f.type=f.type==='password'?'text':'password'">Show</button>
      <input id="name" aria-label="Name">"#,
            )
        });
        let tab = "cred-recall";
        let (engine, cdp) = launch_tab(tab, &format!("{}/", site.origin));
        wait_loaded(&engine, tab, "Boolean(document.getElementById('show'))");

        let mut memory = SensitiveFieldMemory::new();
        let seen = scan_sensitive_fields(&cdp, &memory.of(1)).await.expect("scan");
        assert_eq!(seen.sensitive.len(), 1);
        memory.remember(1, seen.sensitive.iter().copied());

        engine.interact(tab, "evaluate", json!({ "expression": "document.getElementById('show').click()" })).unwrap();
        let ty = engine
            .interact(tab, "evaluate", json!({ "expression": "document.getElementById('pw').getAttribute('type')" }))
            .unwrap()["value"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(ty, "text");
        assert!(scan_sensitive_fields(&cdp, &HashSet::new()).await.unwrap().sensitive.is_empty());

        let recalled = scan_sensitive_fields(&cdp, &memory.of(1)).await.unwrap();
        assert_eq!(recalled.sensitive, seen.sensitive);
        assert_eq!(recalled.recalled, seen.sensitive);
        assert_eq!(sensitive_field_ids(&cdp, &memory.of(1)).await.unwrap(), seen.sensitive);
        let boxes = sensitive_field_boxes(&cdp, 1280.0, 720.0, &memory.of(1)).await.unwrap();
        let box_ids: Vec<i64> = boxes.fields.iter().map(|f| f.backend_node_id).collect();
        assert_eq!(box_ids, seen.sensitive);

        let guard = || -> String {
            let expr = format!(
                "(()=>{{try{{{BROWSER_SENSITIVE_FIELD_SOURCE}{}return 'ok';}}catch(err){{return String(err.message||err);}}}})()",
                browser_typing_guard_source(r#"document.getElementById("pw")"#)
            );
            engine.interact(tab, "evaluate", json!({ "expression": expr })).unwrap()["value"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        };
        assert_eq!(guard(), "ok");
        let resolved = cdp.call("DOM.resolveNode", json!({ "backendNodeId": recalled.recalled[0] })).await.unwrap();
        let object_id = resolved.pointer("/object/objectId").and_then(Value::as_str).expect("objectId");
        cdp.call(
            "Runtime.callFunctionOn",
            json!({ "objectId": object_id, "functionDeclaration": BROWSER_RECALL_FIELD_FUNCTION }),
        )
        .await
        .unwrap();
        assert!(guard().contains(BROWSER_SENSITIVE_TYPING_REFUSED));

        engine.interact(tab, "evaluate", json!({ "expression": "document.getElementById('name').focus()" })).unwrap();
        let name_guard =
            format!("(()=>{{{BROWSER_SENSITIVE_FIELD_SOURCE}{}return 'ok';}})()", browser_typing_guard_source("null"));
        assert_eq!(
            engine.interact(tab, "evaluate", json!({ "expression": name_guard })).unwrap()["value"],
            json!("ok")
        );
        engine.shutdown();
    }

    /// ts: Chromium: every selector that can tell a field's value or state apart is refused; ordinary locators still work
    #[tokio::test]
    async fn chromium_every_selector_that_can_tell_a_field_s_value_or_state_apart_is_refused_ordinary_locators_still_work()
     {
        let months: String = (1..=12).map(|m| format!("<option>{m:02}</option>")).collect();
        let site = Site::listen(move |path, _| {
            if path == "/state" {
                return Reply::html(format!(
                    r#"<form>
      <input id="pw" type="password" placeholder="Password" required minlength="4">
      <select id="exp" autocomplete="cc-exp-month">{months}</select>
      <input id="year" type="number" autocomplete="cc-exp-year" min="2024" max="2040">
      <div id="otp" contenteditable autocomplete="one-time-code"></div>
      <input id="name" autocomplete="cc-name" dir="auto"></form>"#
                ));
            }
            Reply::html(
                r#"<label>Password <input id="pw" name="pw" type="password" value="hunter2"></label><p>Signed in as sam@example.com</p>"#,
            )
        });
        let tab = "cred-selectors";
        let (engine, cdp) = launch_tab(tab, &format!("{}/", site.origin));
        wait_loaded(&engine, tab, "Boolean(document.getElementById('pw'))");
        let world = BoundaryWorld::create(&cdp).await;

        let reads = |prefix: &str| {
            vec![
                format!("xpath=//input[@*[starts-with(.,'{prefix}')]]"),
                format!("xpath=//input[attribute::*[starts-with(.,'{prefix}')]]"),
                format!("xpath=//input[@node()[starts-with(.,'{prefix}')]]"),
                format!("input[/**/value^='{prefix}']"),
                format!("input[/* any */ value^='{prefix}']"),
            ]
        };
        let right = reads("hunt");
        let wrong = reads("zzzz");
        for (i, selector) in right.iter().enumerate() {
            assert_eq!(world.count(selector).await, 1, "{selector}");
            assert_eq!(world.count(&wrong[i]).await, 0, "{}", wrong[i]);
            let err = assert_boundary_selector(Some(selector)).expect_err(selector);
            assert!(
                err == BROWSER_VALUE_SELECTOR_REFUSED || err == BROWSER_XPATH_SELECTOR_REFUSED,
                "unexpected err for {selector}: {err}"
            );
        }
        for selector in
            [r#"internal:role=textbox[name="Password"i]"#, "#pw", "input[name=pw]", "text=Signed in as sam@example.com"]
        {
            assert!(world.count(selector).await >= 1, "{selector}");
            assert_eq!(assert_boundary_selector(Some(selector)), Ok(()), "{selector}");
        }

        engine.navigate(tab, &format!("{}/state", site.origin)).expect("navigate state");
        wait_loaded(&engine, tab, "Boolean(document.getElementById('exp'))");
        let world = BoundaryWorld::create(&cdp).await;
        let states = [
            "#exp option:nth-child(5):checked",
            "#exp option:nth-child(5):/**/checked",
            "#exp:has(option:nth-child(5):checked)",
            r##"form >> internal:has="#exp option:nth-child(5):checked""##,
            "#pw:placeholder-shown",
            "#pw:not(:placeholder-shown)",
            "#pw:valid",
            "#pw:invalid",
            "#year:in-range",
            "#year:out-of-range",
            "#year:user-invalid",
            "#otp:empty",
            "#name:dir(rtl)",
        ];
        let steady = ["#pw:required", "#year:read-write", "#exp:enabled", "form:has(#pw:required)"];
        let mut before = Vec::new();
        for s in states.iter().chain(steady.iter()) {
            before.push(world.count(s).await);
        }
        // Trigger user-invalid by typing/blurring + setting values on each control.
        engine
            .interact(
                tab,
                "evaluate",
                json!({
                    "expression": r#"(()=>{
                        const pw=document.getElementById('pw'); pw.value='hunter2';
                        const exp=document.getElementById('exp'); exp.value='05';
                        const year=document.getElementById('year'); year.focus(); year.value='2050'; year.dispatchEvent(new Event('input',{bubbles:true})); year.dispatchEvent(new Event('change',{bubbles:true})); year.blur();
                        document.getElementById('otp').textContent='482913';
                        const name=document.getElementById('name'); name.value='שרה לוי';
                    })()"#
                }),
            )
            .unwrap();
        for (i, selector) in states.iter().enumerate() {
            let after = world.count(selector).await;
            if *selector != "#year:user-invalid" {
                assert_ne!(after, before[i], "{selector} tells what the field holds");
            }
            assert_eq!(assert_boundary_selector(Some(selector)), Err(BROWSER_STATE_SELECTOR_REFUSED.to_owned()));
        }
        for (i, selector) in steady.iter().enumerate() {
            assert_eq!(world.count(selector).await, before[states.len() + i], "{selector}");
            assert_eq!(assert_boundary_selector(Some(selector)), Ok(()), "{selector}");
        }
        engine.shutdown();
    }

    /// ts: Chromium: a Bot can't tell which option a page marked selected or which box it marked checked; role states still work
    #[tokio::test]
    async fn chromium_a_bot_can_t_tell_which_option_a_page_marked_selected_or_which_box_it_marked_checked_role_states_still_work()
     {
        let months: String = (0..12)
            .map(|i| {
                format!(r#"<option id="m{}"{}>{:02}</option>"#, i + 1, if i == 4 { " selected" } else { "" }, i + 1)
            })
            .collect();
        let html = format!(
            r#"<form>
      <select id="exp" autocomplete="cc-exp-month">{months}</select>
      <select id="lang"><option id="en" selected>English</option><option id="fr">French</option></select>
      <input id="pw" type="password" value="hunter2">
      <label><input id="visa" type="radio" name="kind" autocomplete="cc-type" checked> Visa</label>
      <label><input id="amex" type="radio" name="kind" autocomplete="cc-type"> Amex</label>
      <label><input id="keep" type="checkbox" checked> Keep me signed in</label>
      <input id="holder" placeholder="Card holder"><button id="pay" data-testid="pay">Pay</button></form>"#
        );
        let site = Site::listen(move |_, _| Reply::html(html.clone()));
        let tab = "cred-selected";
        let (engine, cdp) = launch_tab(tab, &format!("{}/", site.origin));
        wait_loaded(&engine, tab, "Boolean(document.getElementById('pay'))");
        let world = BoundaryWorld::create(&cdp).await;

        let reads = |month: usize| {
            vec![
                format!("#exp option:nth-child({month})[selected]"),
                format!("#exp option:nth-child({month})[ SELECTED ]"),
                format!("#exp option:nth-child({month})[/**/selected]"),
                format!("#exp:has(option:nth-child({month})[selected])"),
                format!(r##"form >> internal:has="#exp option:nth-child({month})[selected]""##),
            ]
        };
        let right = reads(5);
        let wrong = reads(6);
        for (i, selector) in right.iter().enumerate() {
            assert_ne!(world.plain(selector).await, "none", "{selector}");
            assert_eq!(world.plain(&wrong[i]).await, "none", "{}", wrong[i]);
            let in_page = world.run(&BoundaryWorld::element_id(&browser_boundary_locator_expression(selector))).await;
            assert_eq!(in_page, format!("error: {BROWSER_STATE_SELECTOR_REFUSED}"), "{selector}");
            let expected = if selector.contains("/*") {
                format!("refused: {BROWSER_COMMENT_SELECTOR_REFUSED}")
            } else {
                format!("error: {BROWSER_STATE_SELECTOR_REFUSED}")
            };
            assert_eq!(world.bot(selector).await, expected, "{selector}");
        }
        assert_eq!(world.plain(r##"#exp >> internal:attr=[selected=""s]"##).await, "m5");
        assert_eq!(
            world.bot(r##"#exp >> internal:attr=[selected=""s]"##).await,
            format!("error: {BROWSER_STATE_SELECTOR_REFUSED}")
        );
        assert_eq!(world.bot("#keep[checked]").await, format!("error: {BROWSER_STATE_SELECTOR_REFUSED}"));
        assert_eq!(
            world.bot(r#"internal:attr=[checked=""s]"#).await,
            format!("error: {BROWSER_STATE_SELECTOR_REFUSED}")
        );

        let engines = |month: usize, prefix: &str| {
            vec![
                (
                    format!(r##"#exp option:nth-child({month}) >> internal:and="internal:testid=[selected=/^$/]""##),
                    "",
                    BROWSER_STATE_SELECTOR_REFUSED,
                ),
                (
                    format!(r#"internal:testid=[value=/^{prefix}/]"#),
                    BROWSER_VALUE_SELECTOR_REFUSED,
                    BROWSER_VALUE_SELECTOR_REFUSED,
                ),
                (
                    format!(r##"#exp option:nth-child({month}) >> internal:and="internal:attr=['selected'=''s]""##),
                    BROWSER_QUOTED_ATTRIBUTE_SELECTOR_REFUSED,
                    BROWSER_QUOTED_ATTRIBUTE_SELECTOR_REFUSED,
                ),
                (
                    format!(r#"internal:attr=["value"=/^{prefix}/]"#),
                    BROWSER_QUOTED_ATTRIBUTE_SELECTOR_REFUSED,
                    BROWSER_QUOTED_ATTRIBUTE_SELECTOR_REFUSED,
                ),
                (
                    format!(
                        r##"#{} >> internal:and="internal:role=radio['checked'=true]""##,
                        if month == 5 { "visa" } else { "amex" }
                    ),
                    BROWSER_QUOTED_ATTRIBUTE_SELECTOR_REFUSED,
                    BROWSER_QUOTED_ATTRIBUTE_SELECTOR_REFUSED,
                ),
            ]
        };
        let wrong_engines = engines(6, "zzzz");
        for (i, (selector, main_refusal, page_refusal)) in engines(5, "hunt").iter().enumerate() {
            assert_ne!(world.plain(selector).await, "none", "{selector}");
            assert_eq!(world.plain(&wrong_engines[i].0).await, "none", "{}", wrong_engines[i].0);
            let in_page = world.run(&BoundaryWorld::element_id(&browser_boundary_locator_expression(selector))).await;
            assert_eq!(in_page, format!("error: {page_refusal}"), "{selector}");
            let expected = if main_refusal.is_empty() {
                format!("error: {page_refusal}")
            } else {
                format!("refused: {main_refusal}")
            };
            assert_eq!(world.bot(selector).await, expected, "{selector}");
        }
        assert_eq!(world.bot(r#"internal:testid=[data-testid="pay"s]"#).await, "pay");
        assert_eq!(world.bot(r#"internal:attr=[placeholder="Card holder"i]"#).await, "holder");

        let hidden = |month: usize, prefix: &str| {
            vec![
                format!(r##"#exp option:not([title="/*"]):nth-child({month})[/**/selected]"##),
                format!(r##"#exp option:not([title="/*"]):nth-child({month}):/**/checked"##),
                format!(r#"input:not([title="/*"])[/**/value^='{prefix}']"#),
            ]
        };
        let wrong_hidden = hidden(6, "zzzz");
        for (i, selector) in hidden(5, "hunt").iter().enumerate() {
            assert_ne!(world.plain(selector).await, "none", "{selector}");
            assert_eq!(world.plain(&wrong_hidden[i]).await, "none", "{}", wrong_hidden[i]);
            assert_eq!(world.bot(selector).await, format!("refused: {BROWSER_COMMENT_SELECTOR_REFUSED}"), "{selector}");
            let in_page = world.run(&BoundaryWorld::element_id(&browser_boundary_locator_expression(selector))).await;
            assert_eq!(in_page, format!("error: {BROWSER_COMMENT_SELECTOR_REFUSED}"), "{selector}");
        }

        assert_eq!(world.plain("internal:role=radio[checked=true]").await, "visa");
        assert_eq!(world.bot("internal:role=radio[checked=true]").await, "none");
        assert_eq!(world.bot(r#"internal:role=radio[name="Visa"]"#).await, "visa");
        assert_eq!(world.bot("internal:role=checkbox[checked=true]").await, "keep");
        assert_eq!(world.plain("internal:role=option[selected=true]").await, "m5,en");
        assert_eq!(world.bot("internal:role=option[selected=true]").await, "en");
        assert_eq!(world.bot("#lang option:nth-child(1)").await, "en");
        engine.shutdown();
    }

    /// ts: Chromium: a Bot's locator can't tell what a password, card or code field holds; ordinary locators find the same element
    #[tokio::test]
    async fn chromium_a_bot_s_locator_can_t_tell_what_a_password_card_or_code_field_holds_ordinary_locators_find_the_same_element()
     {
        let site = Site::listen(|_, _| {
            Reply::html(
                r#"<form id="checkout" aria-label="Checkout">
      <label>Card number <textarea id="card" name="card" autocomplete="cc-number">4111111111111111</textarea></label>
      <label id="code">Code <div id="otp" contenteditable autocomplete="one-time-code"><span>482913</span></div></label>
      <div id="host"></div>
      <table><tr><td id="pwlabel">Password</td><td><input id="pw" type="password"></td></tr>
        <tr><td>One-time code</td><td><input id="otp2" autocomplete="one-time-code"></td></tr>
        <tr><td>Card</td><td><input id="cc" autocomplete="cc-number"></td></tr></table>
      <label><input type="checkbox" id="remember"> Save <input id="cc2" autocomplete="cc-number"></label>
      <button id="help" type="button" aria-describedby="code">Help</button>
      <button id="pay">Pay</button></form>
      <div role="button" id="wrap" tabindex="0"><input id="cc3" autocomplete="cc-number"></div>
      <p id="account">Signed in as sam@example.com</p>
      <div role="dialog" id="billing" aria-labelledby="billing-title"><h2 id="billing-title">Billing</h2>
        <input id="cc4" autocomplete="cc-number"><button id="confirm" type="button">Confirm</button></div>
      <fieldset id="cardset"><legend>Card details</legend><input id="cc5" autocomplete="cc-number"></fieldset>
      <fieldset id="expset"><legend>Expiry <input id="exp" autocomplete="cc-exp"></legend></fieldset>
      <script>document.getElementById("host").attachShadow({ mode: "open" }).innerHTML = '<textarea id="csc" autocomplete="cc-csc">737</textarea>';</script>"#,
            )
        });
        let tab = "cred-locator";
        let (engine, cdp) = launch_tab(tab, &format!("{}/", site.origin));
        wait_loaded(&engine, tab, "Boolean(document.getElementById('host')?.shadowRoot?.getElementById('csc'))");

        engine
            .interact(
                tab,
                "evaluate",
                json!({
                    "expression": r#"(()=>{
                        for (const [id, val] of [["pw","hunter2xyz"],["otp2","550071"],["cc","4000123412341234"],["cc2","5555444433332222"],["cc3","6011000990139424"],["cc4","378282246310005"],["cc5","3530111333300000"],["exp","1229"]]) {
                            document.getElementById(id).value = val;
                        }
                    })()"#
                }),
            )
            .unwrap();
        let world = BoundaryWorld::create(&cdp).await;

        let reads = |prefix: &str| {
            vec![
                format!("xpath=//textarea[starts-with(.,'{prefix}')]"),
                format!("//form[contains(.,'{prefix}')]"),
                format!("text={prefix}"),
                format!("text=/{prefix}/"),
                format!(r#"internal:text="{prefix}"i"#),
                format!(r#"textarea:has-text("{prefix}")"#),
                format!(r#"form:has-text("{prefix}")"#),
                format!(r#"textarea:text-matches("^{prefix}")"#),
                format!(r#"form >> internal:has-text="{prefix}"i"#),
                format!(r#"form >> internal:has-not-text="{prefix}"i"#),
                format!("internal:label=/{prefix}/"),
                format!(r#"label:has-text("{prefix}")"#),
                format!(r#"textarea:not(:has-text("{prefix}"))"#),
                format!("#host >> text={prefix}"),
                format!("internal:role=cell[name=/^{prefix}/]"),
                format!("internal:role=row[name=/Password {prefix}/]"),
                format!("internal:role=checkbox[name=/Save {prefix}/]"),
                format!(r#"form >> internal:has="internal:role=cell[name=/^{prefix}/]""#),
                format!("internal:role=button[name=/^{prefix}/]"),
                format!("internal:role=button[description=/{prefix}/]"),
                format!("internal:role=group[name=/Expiry {prefix}/]"),
            ]
        };

        let mut told = HashSet::new();
        for (prefix, other) in [
            ("4111", "9999"),
            ("4829", "9999"),
            ("737", "999"),
            ("hunt", "zzzz"),
            ("5500", "9999"),
            ("4000", "9999"),
            ("5555", "9999"),
            ("6011", "9999"),
            ("1229", "9999"),
        ] {
            let right = reads(prefix);
            let wrong = reads(other);
            for (i, selector) in right.iter().enumerate() {
                let matched = world.plain(selector).await;
                let missed = world.plain(&wrong[i]).await;
                if matched == missed {
                    continue;
                }
                told.insert(i);
                assert_eq!(world.bot(selector).await, world.bot(&wrong[i]).await, "{selector} vs {}", wrong[i]);
            }
        }
        let mut told_sorted: Vec<usize> = told.into_iter().collect();
        told_sorted.sort_unstable();
        assert_eq!(told_sorted, (0..reads("").len()).collect::<Vec<_>>());

        let nested = r#"form >> internal:has="//textarea[starts-with(.,'4111')]""#;
        assert_eq!(world.plain(nested).await, "checkout");
        assert_eq!(
            world.run(&BoundaryWorld::element_id(&browser_boundary_locator_expression(nested))).await,
            format!("error: {BROWSER_XPATH_SELECTOR_REFUSED}")
        );

        let strict = world
            .run(r#"(()=>{const p=globalThis.__aidenPlaywright;p.querySelector(p.parseSelector("form textarea, #csc"),document,true);return "one";})()"#)
            .await;
        assert!(strict.contains("4111111111111111"), "{strict}");
        let two_fields = world.bot("form textarea, #csc").await;
        assert!(two_fields.contains("strict mode violation: this locator matches 2 elements"), "{two_fields}");
        assert!(!two_fields.contains("4111") && !two_fields.contains("737"), "{two_fields}");

        for (selector, id) in [
            (r#"internal:role=textbox[name="Card number"i]"#, "card"),
            (r#"internal:label="Card number"i"#, "card"),
            ("label:has-text('Card number') >> textarea", "card"),
            ("textarea[name=card]", "card"),
            ("text=Pay", "pay"),
            (r#"internal:role=button[name="Pay"i]"#, "pay"),
            (r#"form >> internal:has-text="Pay"i"#, "checkout"),
            ("text=Signed in as sam@example.com", "account"),
            (r#"internal:role=form[name="Checkout"i]"#, "checkout"),
            (r#"internal:role=cell[name="Password"i]"#, "pwlabel"),
            ("internal:role=checkbox", "remember"),
            (r#"internal:role=button[name="Help"i]"#, "help"),
            (r#"internal:role=dialog[name="Billing"i]"#, "billing"),
            (r#"internal:role=dialog[name="Billing"i] >> internal:role=button[name="Confirm"i]"#, "confirm"),
            (r#"internal:role=group[name="Card details"i]"#, "cardset"),
        ] {
            assert_eq!(world.plain(selector).await, id, "{selector}");
            assert_eq!(world.bot(selector).await, id, "{selector}");
        }

        world
            .run(r#"globalThis.__aidenPlaywright._engines.set("value",{queryAll:(root,body)=>[...root.querySelectorAll("input")].filter((e)=>e.value.startsWith(body))})"#)
            .await;
        assert_eq!(world.plain("value=hunt").await, "pw");
        assert_eq!(world.bot("value=hunt").await, format!("error: {BROWSER_LOCATOR_UNCHECKED_REFUSED}"));
        assert_eq!(world.bot("text=Pay").await, format!("error: {BROWSER_LOCATOR_UNCHECKED_REFUSED}"));
        world.run(r#"globalThis.__aidenPlaywright._engines.delete("value")"#).await;
        assert_eq!(world.bot("text=Pay").await, "pay");

        let listed = ["wrap", "remember", "card", "pay", "help", "pw", "cc"];
        let list_expr = format!("{}.map((id)=>document.getElementById(id))", serde_json::to_string(&listed).unwrap());
        let plain_gen = eval_in_world(
            world.cdp,
            world.context_id,
            &format!("{list_expr}.map((e)=>globalThis.__aidenPlaywright.generateSelectorSimple(e,{{}}))"),
        )
        .await;
        let plain_str = serde_json::to_string(&plain_gen["result"]["value"]).unwrap();
        assert!(
            ["4111", "4829", "737", "hunter2xyz", "550071", "4000123412341234", "5555444433332222", "6011000990139424"]
                .iter()
                .any(|v| plain_str.contains(v)),
            "plain generator should include a value: {plain_str}"
        );
        let bounded_val =
            eval_in_world(world.cdp, world.context_id, &browser_boundary_selectors_expression(&list_expr)).await;
        let bounded: Vec<String> = serde_json::from_value(bounded_val["result"]["value"].clone()).unwrap();
        let bounded_str = serde_json::to_string(&bounded).unwrap();
        for secret in
            ["4111", "4829", "737", "hunter2xyz", "550071", "4000123412341234", "5555444433332222", "6011000990139424"]
        {
            assert!(!bounded_str.contains(secret), "bounded leaked {secret}: {bounded_str}");
        }
        for (i, selector) in bounded.iter().enumerate() {
            assert_eq!(world.bot(selector).await, listed[i], "{selector} -> #{}", listed[i]);
        }
        engine.shutdown();
    }

    /// ts: Chromium: a Bot's role locators leave out only names that could read a field
    #[tokio::test]
    async fn chromium_a_bot_s_role_locators_leave_out_only_names_that_could_read_a_field() {
        let site = Site::listen(|_, _| {
            Reply::html(
                r#"<table><tr id="order"><td>Order 42</td><td id="lines"></td></tr></table>
      <script>const lines = document.getElementById("lines"); for (let i = 0; i < 25000; i += 1) lines.append(document.createElement("span"));</script>"#,
            )
        });
        let tab = "cred-roles";
        let (engine, cdp) = launch_tab(tab, &format!("{}/", site.origin));
        wait_loaded(&engine, tab, "document.getElementById('lines')?.children.length === 25000");
        let world = BoundaryWorld::create(&cdp).await;

        assert_eq!(world.plain("internal:role=row[name=/Order 42/]").await, "order");
        assert_eq!(world.bot("internal:role=row[name=/Order 42/]").await, "order");
        let roles_json = serde_json::to_string(BROWSER_BOUNDARY_AUTHOR_NAMED_ROLES).unwrap();
        let named_from_content = world
            .run(&format!(
                r#"(()=>{{const u=globalThis.__aidenPlaywright.utils;return {roles_json}.filter((role)=>{{const e=document.createElement("div");e.setAttribute("role",role);const field=document.createElement("input");field.value="4242";e.append("Text ",field);document.body.append(e);const seen=u.getAriaRole(e);const name=u.getElementAccessibleNameText(e,false);e.remove();return seen!==role||/Text|4242/.test(name);}}).join(",")||"none";}})()"#
            ))
            .await;
        assert_eq!(named_from_content, "none");
        engine.shutdown();
    }

    /// ts: Chromium: a Bot's snapshot names no element with what a field holds; names from elsewhere stay
    #[tokio::test]
    async fn chromium_a_bot_s_snapshot_names_no_element_with_what_a_field_holds_names_from_elsewhere_stay() {
        let site = Site::listen(|_, _| {
            Reply::html(
                r#"<form aria-label="Checkout"><div role="dialog" aria-labelledby="title"><h2 id="title">Payment</h2>
      <table><tr><td>Password</td><td><input id="pw" type="password"></td></tr>
        <tr><td>Code</td><td><input id="otp" autocomplete="one-time-code"></td></tr>
        <tr><td>Card</td><td><input id="cc" autocomplete="cc-number"></td></tr></table>
      <label><input type="checkbox"> Save <input id="saved" autocomplete="cc-number"></label>
      <fieldset><legend>Expiry <input id="exp" autocomplete="cc-exp"></legend></fieldset>
      <div role="button" tabindex="0" aria-owns="owned">Use card</div><input id="owned" autocomplete="cc-number">
      <div id="host"><input id="slotted" autocomplete="cc-csc"></div>
      <p id="hint">Code <span contenteditable autocomplete="one-time-code">482913</span></p><button aria-describedby="hint">Resend</button>
      <label>Card number <textarea autocomplete="cc-number">4111111111111111</textarea></label>
      <button>Pay</button></div></form>
      <script>document.getElementById("host").attachShadow({ mode: "open" }).innerHTML = "<table><tr><td>Security code <slot></slot></td></tr></table>";</script>"#,
            )
        });
        let tab = "cred-ax";
        let (engine, cdp) = launch_tab(tab, &format!("{}/", site.origin));
        wait_loaded(&engine, tab, "Boolean(document.getElementById('host')?.shadowRoot)");

        engine
            .interact(
                tab,
                "evaluate",
                json!({
                    "expression": r#"(()=>{
                        for (const [id, val] of [["pw","hunter2xyz"],["otp","550071"],["cc","4000123412341234"],["saved","5555444433332222"],["exp","1229"],["owned","4242424242424242"],["slotted","7373"]]) {
                            document.getElementById(id).value = val;
                        }
                    })()"#
                }),
            )
            .unwrap();

        let tree = cdp.call("Accessibility.getFullAXTree", json!({})).await.expect("getFullAXTree");
        let reach = scan_sensitive_field_reach(&cdp, &HashSet::new(), &[]).await.expect("reach");
        let snapshot: BrowserSnapshot = serde_json::from_value(json!({
            "tab": serde_json::to_value(dummy_tab()).unwrap(),
            "text": "",
            "elements": [],
            "diagnostics": [],
            "accessibilityTree": tree,
        }))
        .unwrap();
        let mut scrubbed = scrub_browser_snapshot(&snapshot, &reach);

        let format_names = |val: &Value| -> String {
            val["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|n| {
                    !n["ignored"].as_bool().unwrap_or(false)
                        && n.pointer("/role/value").and_then(Value::as_str) != Some("StaticText")
                        && n.pointer("/role/value").and_then(Value::as_str) != Some("InlineTextBox")
                })
                .map(|n| {
                    let role = n.pointer("/role/value").and_then(Value::as_str).unwrap_or("");
                    let name =
                        serde_json::to_string(n.pointer("/name/value").and_then(Value::as_str).unwrap_or("")).unwrap();
                    let desc = n
                        .pointer("/description/value")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(|s| format!(" described {}", serde_json::to_string(s).unwrap()))
                        .unwrap_or_default();
                    format!("{role} {name}{desc}")
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        let before = format_names(snapshot.accessibility_tree.as_ref().unwrap());
        let after = format_names(scrubbed.accessibility_tree.as_ref().unwrap());
        let bullets = "\u{2022}".repeat(10);
        for secret in [
            bullets.as_str(),
            "550071",
            "4000123412341234",
            "5555444433332222",
            "1229",
            "4242424242424242",
            "7373",
            "482913",
        ] {
            assert!(before.contains(secret), "Chromium should name an element with {secret}:\n{before}");
        }

        if let Some(first) =
            scrubbed.accessibility_tree.as_mut().and_then(|t| t["nodes"].as_array_mut()).and_then(|a| a.first_mut())
            && let Some(obj) = first.as_object_mut()
        {
            obj.insert("frameId".to_owned(), json!("opaque-1229-7373"));
        }

        fn strip_ids(val: &Value) -> Value {
            match val {
                Value::Array(arr) => Value::Array(arr.iter().map(strip_ids).collect()),
                Value::Object(map) => {
                    let filtered: BTreeMap<String, Value> = map
                        .iter()
                        .filter(|(k, _)| {
                            !matches!(k.as_str(), "nodeId" | "parentId" | "childIds" | "backendDOMNodeId" | "frameId")
                        })
                        .map(|(k, v)| (k.clone(), strip_ids(v)))
                        .collect();
                    serde_json::to_value(filtered).unwrap()
                }
                other => other.clone(),
            }
        }
        let content = serde_json::to_string(&strip_ids(scrubbed.accessibility_tree.as_ref().unwrap())).unwrap();
        for secret in [
            "hunter2xyz",
            "\u{2022}\u{2022}",
            "550071",
            "4000123412341234",
            "5555444433332222",
            "1229",
            "4242424242424242",
            "7373",
            "482913",
            "4111111111111111",
        ] {
            assert!(!content.contains(secret), "scrubbed tree leaked {secret}");
        }
        for name in [
            r#"form "Checkout""#,
            r#"dialog "Payment""#,
            r#"LayoutTableCell "Password""#,
            r#"button "Pay""#,
            r#"button "Resend""#,
        ] {
            assert!(after.contains(name), "{name} should stay:\n{after}");
        }
        assert!(
            after.contains(r#"textbox "Card number ""#) || after.contains(r#"textbox "Card number""#),
            "textbox Card number should stay:\n{after}"
        );
        engine.shutdown();
    }
}
