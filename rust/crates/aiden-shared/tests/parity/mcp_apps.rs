//! port-of: renderer/shared/mcp-apps.test.ts

use std::collections::BTreeMap;

use aiden_shared::mcp_apps::{
    JsonRpcId, MCP_APP_MAX_HEIGHT, MCP_APP_MIME_TYPE, MCP_APP_MIN_HEIGHT, McpAppCsp, McpAppInbound, McpAppIndexEntryV1,
    McpAppToolInfo, McpBotAppCall, ModelContextUpdate, clamp_mcp_app_height, limits, mcp_app_bot_chat_id,
    mcp_app_bot_generation_id, mcp_app_bot_id_of, mcp_app_bot_taken, mcp_app_content_security_policy,
    mcp_app_document_token_from_url, mcp_app_document_url, mcp_app_host_context, mcp_app_review_json,
    mcp_app_tool_callable_by_app, mcp_app_tool_ui, mcp_app_tool_visible_to_model, mcp_bot_call_apps,
    normalize_mcp_app_model_context, parse_mcp_app_domains, parse_mcp_app_download, parse_mcp_app_message,
    parse_mcp_app_open_link, parse_mcp_app_resource, parse_mcp_app_tool_call, parse_mcp_app_user_message,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};

const URI: &str = "ui://weather/forecast";

fn read(entry: Value) -> Value {
    let mut content = json!({ "uri": URI, "mimeType": MCP_APP_MIME_TYPE });
    content.as_object_mut().unwrap().extend(entry.as_object().unwrap().clone());
    json!({ "contents": [content] })
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// ts: a tool's app is found from the nested and the deprecated flat meta key
#[test]
fn a_tools_app_is_found_from_the_nested_and_the_deprecated_flat_meta_key() {
    let uri = |meta: Value| mcp_app_tool_ui(Some(&meta)).map(|ui| ui.resource_uri);
    assert_eq!(uri(json!({ "ui": { "resourceUri": URI } })).as_deref(), Some(URI));
    assert_eq!(uri(json!({ "ui/resourceUri": URI })).as_deref(), Some(URI));
    assert_eq!(uri(json!({ "ui": { "resourceUri": "https://example.com/app" } })), None);
    // `nested ?? flat`: a null nested key is no key.
    assert_eq!(uri(json!({ "ui": { "resourceUri": null }, "ui/resourceUri": URI })).as_deref(), Some(URI));
    assert_eq!(uri(json!({ "ui": { "resourceUri": 7 }, "ui/resourceUri": URI })), None);
    assert!(mcp_app_tool_ui(None).is_none());
}

/// ts: visibility decides who may call a tool
#[test]
fn visibility_decides_who_may_call_a_tool() {
    let ui = |visibility: Option<&str>| {
        let mut ui = json!({ "resourceUri": URI });
        if let Some(who) = visibility {
            ui["visibility"] = json!([who]);
        }
        json!({ "ui": ui })
    };
    assert!(!mcp_app_tool_visible_to_model(Some(&ui(Some("app")))));
    assert!(mcp_app_tool_visible_to_model(Some(&ui(None))));
    assert!(!mcp_app_tool_callable_by_app(Some(&ui(Some("model")))));
    assert!(mcp_app_tool_callable_by_app(Some(&ui(None))));
}

/// ts: declared domains keep only https/wss origins that cannot widen the policy
#[test]
fn declared_domains_keep_only_https_wss_origins_that_cannot_widen_the_policy() {
    let declared = json!([
        "https://api.example.com",
        "HTTPS://API.EXAMPLE.COM",
        "wss://*.example.com:8443",
        "http://insecure.example.com",
        "https://example.com/path",
        "*",
        "https://a.example.com; script-src *",
        "'self'",
        42,
    ]);
    assert_eq!(parse_mcp_app_domains(Some(&declared)), ["https://api.example.com", "wss://*.example.com:8443"]);
    let many: Value = (0..40).map(|index| format!("https://h{index}.example.com")).collect();
    assert_eq!(parse_mcp_app_domains(Some(&many)).len(), limits::DOMAINS);
}

/// ts: declared domains never reach this computer, the local network, or a whole suffix
#[test]
fn declared_domains_never_reach_this_computer_the_local_network_or_a_whole_suffix() {
    for refused in [
        "https://127.0.0.1",
        "https://10.0.0.8:8443",
        "https://192.168.1.1",
        "https://[::1]",
        "https://[fe80::1]:443",
        "https://0x7f000001",
        "https://2130706433",
        "https://localhost",
        "https://localhost:3000",
        "https://app.localhost",
        "https://printer.local",
        "https://db.internal",
        "https://router.lan",
        "https://nas.home.arpa",
        "https://intranet",
        "https://*.com",
        "https://*.co.uk",
        "https://co.uk",
        "https://*.local",
        "https://*.internal",
        "https://-bad.example.com",
    ] {
        assert!(parse_mcp_app_domains(Some(&json!([refused]))).is_empty(), "{refused}");
    }
    let kept =
        ["https://api.weather.com", "https://*.weather.com", "https://*.bbc.co.uk", "wss://live.example.org:8443"];
    assert_eq!(parse_mcp_app_domains(Some(&json!(kept))), kept);
}

/// ts: a ui:// resource must match the URI, the MIME type, and the size cap
#[test]
fn a_ui_resource_must_match_the_uri_the_mime_type_and_the_size_cap() {
    let parsed = parse_mcp_app_resource(
        &read(json!({
            "text": "<p>hi</p>",
            "_meta": { "ui": {
                "csp": {
                    "connectDomains": ["https://api.example.com"],
                    "resourceDomains": ["https://cdn.example.com"],
                    "frameDomains": ["https://embed.example.com"],
                },
                "permissions": { "camera": {}, "microphone": {} },
                "prefersBorder": false,
            } },
        })),
        URI,
    )
    .unwrap();
    assert_eq!(parsed.html, "<p>hi</p>");
    assert_eq!(parsed.csp.connect_domains, ["https://api.example.com"]);
    assert_eq!(parsed.csp.resource_domains, ["https://cdn.example.com"]);
    assert_eq!(parsed.denied_permissions, ["camera", "microphone"]);
    assert_eq!(parsed.ignored_domains, ["https://embed.example.com"]);
    assert_eq!(parsed.prefers_border, Some(false));

    let blob = STANDARD.encode("<b>é</b>");
    assert_eq!(parse_mcp_app_resource(&read(json!({ "blob": blob })), URI).unwrap().html, "<b>é</b>");

    let refused = |result: &Value, uri: &str, why: &str| {
        let error = parse_mcp_app_resource(result, uri).map(|_| ()).unwrap_err();
        assert!(error.contains(why), "{error}");
    };
    refused(&read(json!({ "text": "<p>" })), "ui://other", "requested");
    let plain = json!({ "contents": [{ "uri": URI, "mimeType": "text/html", "text": "<p>" }] });
    refused(&plain, URI, "not text/html;profile=mcp-app");
    refused(&read(json!({ "text": "  " })), URI, "empty");
    refused(&read(json!({ "text": "x".repeat(limits::HTML_BYTES + 1) })), URI, "too large");
    refused(&read(json!({ "blob": "@@@" })), URI, "base64");
}

/// ts: the document policy opens only declared origins and never self, frames or forms
#[test]
fn the_document_policy_opens_only_declared_origins_and_never_self_frames_or_forms() {
    let none = mcp_app_content_security_policy(&McpAppCsp::default());
    assert!(none.starts_with("default-src 'none'; "), "{none}");
    for directive in ["connect-src", "frame-src", "child-src", "worker-src", "object-src", "base-uri"] {
        assert!(none.contains(&format!("{directive} 'none'")), "{directive}: {none}");
    }
    assert!(!none.contains("'self'"));
    assert!(none.contains("webrtc 'block'"), "{none}");

    let open = mcp_app_content_security_policy(&McpAppCsp {
        connect_domains: vec!["https://api.example.com".to_owned()],
        resource_domains: vec![
            "https://cdn.example.com".to_owned(),
            "https://evil.example.com; default-src *".to_owned(),
        ],
    });
    let directives: Vec<&str> = open.split(';').map(str::trim).collect();
    assert!(directives.contains(&"connect-src https://api.example.com"), "{open}");
    assert!(directives.contains(&"script-src 'unsafe-inline' https://cdn.example.com"), "{open}");
    assert!(directives.contains(&"img-src data: blob: https://cdn.example.com"), "{open}");
    assert!(!open.contains("evil") && !open.contains("default-src *"), "{open}");
}

/// ts: app document URLs round-trip only for a well-formed token
#[test]
fn app_document_urls_round_trip_only_for_a_well_formed_token() {
    let token = "a".repeat(64);
    let url = mcp_app_document_url(&token);
    assert_eq!(mcp_app_document_token_from_url(&url), Some(token.clone()));
    assert_eq!(mcp_app_document_token_from_url(&format!("{url}?x=1")), None);
    assert_eq!(mcp_app_document_token_from_url(&url.replace("mcp-app", "visual")), None);
    assert_eq!(mcp_app_document_token_from_url(&format!("https://mcp-app/{token}")), None);
}

// `an app frame may load its document but never navigate away from it` is checked on the real engine:
// apps/aiden-desktop/tests/e2e/visuals/guest_page_engine.rs.

/// rust-only: main's `params.arguments ?? {}`: a tool call without arguments runs with none
#[test]
fn an_apps_tool_call_may_leave_its_arguments_out_or_null() {
    let call = |params: Value| parse_mcp_app_tool_call(&object(params));
    let none = Some(("list_cards".to_owned(), Map::new()));
    assert_eq!(call(json!({ "name": "list_cards" })), none);
    assert_eq!(call(json!({ "name": "list_cards", "arguments": null })), none);
    for refused in [json!([]), json!("card-1"), json!(false)] {
        assert_eq!(call(json!({ "name": "list_cards", "arguments": refused })), None);
    }
}

/// ts: bridge messages must be JSON-RPC 2.0 within the size cap
#[test]
fn bridge_messages_must_be_json_rpc_2_0_within_the_size_cap() {
    let ping = parse_mcp_app_message(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }));
    assert_eq!(
        ping,
        Some(McpAppInbound::Request { id: JsonRpcId::Number(1), method: "ping".to_owned(), params: Map::new() })
    );
    let notification = json!({ "jsonrpc": "2.0", "method": "ui/notifications/initialized" });
    assert!(matches!(parse_mcp_app_message(&notification), Some(McpAppInbound::Notification { .. })));
    let response = json!({ "jsonrpc": "2.0", "id": 3, "result": {} });
    assert!(matches!(parse_mcp_app_message(&response), Some(McpAppInbound::Response { .. })));
    let big = "x".repeat(limits::MESSAGE_BYTES);
    for refused in [
        json!({ "id": 1, "method": "ping" }),
        json!({ "jsonrpc": "2.0", "id": {}, "method": "ping" }),
        json!({ "jsonrpc": "2.0", "id": 1, "method": "x", "params": [] }),
        json!({ "jsonrpc": "2.0", "id": 1, "method": "x", "params": { "big": big } }),
    ] {
        assert!(parse_mcp_app_message(&refused).is_none());
    }
}

/// ts: ui/message accepts only user text; open-link only plain https
#[test]
fn ui_message_accepts_only_user_text_open_link_only_plain_https() {
    let message =
        |role: &str, block: Value| parse_mcp_app_user_message(&object(json!({ "role": role, "content": [block] })));
    let text = |text: &str| json!({ "type": "text", "text": text });
    assert_eq!(message("user", text(" Book it ")).as_deref(), Some("Book it"));
    assert_eq!(message("assistant", text("x")), None);
    assert_eq!(message("user", json!({ "type": "image", "data": "" })), None);
    assert_eq!(message("user", text(&"x".repeat(limits::MESSAGE_CHARS + 1))), None);
    let link = |url: &str| parse_mcp_app_open_link(&object(json!({ "url": url })));
    assert_eq!(link("https://example.com/a").as_deref(), Some("https://example.com/a"));
    for refused in ["javascript:alert(1)", "file:///etc/passwd", "https://user:pw@example.com"] {
        assert_eq!(link(refused), None, "{refused}");
    }
}

/// ts: model context becomes text, clears when empty, and refuses oversize or odd shapes
#[test]
fn model_context_becomes_text_clears_when_empty_and_refuses_oversize_or_odd_shapes() {
    let normalized = |value: Value| normalize_mcp_app_model_context(&object(value));
    assert_eq!(
        normalized(json!({
            "content": [{ "type": "text", "text": "Selected: Paris" }, { "type": "image", "data": "..." }],
            "structuredContent": { "city": "Paris" },
        })),
        Some(ModelContextUpdate::Set("Selected: Paris\n\n{\"city\":\"Paris\"}".to_owned()))
    );
    assert_eq!(normalized(json!({})), Some(ModelContextUpdate::Clear));
    assert_eq!(normalized(json!({ "content": "text" })), None);
    let oversize = "x".repeat(limits::MODEL_CONTEXT_BYTES + 1);
    assert_eq!(normalized(json!({ "content": [{ "type": "text", "text": oversize }] })), None);
}

/// ts: downloads take embedded files within the caps and sanitize their names
#[test]
fn downloads_take_embedded_files_within_the_caps_and_sanitize_their_names() {
    let files = parse_mcp_app_download(&object(json!({ "contents": [
        { "type": "resource", "resource": { "uri": "file:///x", "name": "../../.ssh/key", "text": "hi" } },
        { "type": "resource", "resource": { "uri": "data:", "name": "a.png", "blob": "AAAA", "mimeType": "image/png" } },
    ] })))
    .unwrap();
    assert_eq!(files.len(), 2);
    assert!(!files[0].name.contains('/'));
    assert_eq!(files[0].bytes, b"hi");
    assert_eq!(files[1].bytes.len(), 3);
    let link = json!({ "contents": [{ "type": "resource_link", "uri": "https://x" }] });
    assert!(parse_mcp_app_download(&object(link)).is_none());
    let file = json!({ "type": "resource", "resource": { "uri": "x", "text": "a" } });
    let many = json!({ "contents": vec![file; limits::DOWNLOAD_FILES + 1] });
    assert!(parse_mcp_app_download(&object(many)).is_none());
}

/// ts: download names lose invisible characters and never keep a runnable extension
#[test]
fn download_names_lose_invisible_characters_and_never_keep_a_runnable_extension() {
    let names = |list: &[&str]| -> Vec<String> {
        let contents: Vec<Value> = list
            .iter()
            .map(|name| json!({ "type": "resource", "resource": { "uri": "x", "name": name, "text": "a" } }))
            .collect();
        let files = parse_mcp_app_download(&object(json!({ "contents": contents }))).unwrap();
        files.into_iter().map(|file| file.name).collect()
    };
    // U+202E would show the first name as "invoicelanimret.pdf".
    assert_eq!(
        names(&["invoice\u{202E}fdp.terminal", "re\u{200B}port\u{2066}.pdf"]),
        ["invoicefdp.terminal.txt", "report.pdf"]
    );
    assert_eq!(
        names(&["Run.command", "x.APP", "link.webloc", "setup.pkg"]),
        ["Run.command.txt", "x.APP.txt", "link.webloc.txt", "setup.pkg.txt"]
    );
    assert_eq!(names(&["notes.txt. ", "photo.png"]), ["notes.txt", "photo.png"]);
}

/// ts: review JSON escapes invisible characters but means the same value
#[test]
fn review_json_escapes_invisible_characters_but_means_the_same_value() {
    let value = json!({ "file": "invoice\u{202E}fdp.exe", "note": "a\u{200B}b", "line": "x\u{2028}y" });
    let shown = mcp_app_review_json(&value);
    assert!(!shown.contains(['\u{202E}', '\u{200B}', '\u{2028}']), "{shown}");
    assert!(shown.contains(r"invoice\u202efdp.exe"), "{shown}");
    assert_eq!(serde_json::from_str::<Value>(&shown).unwrap(), value);
}

/// ts: host context maps Aiden tokens onto the spec's variables
#[test]
fn host_context_maps_aiden_tokens_onto_the_specs_variables() {
    let vars: BTreeMap<String, String> =
        [("--surface-background", "#000000"), ("--text-primary", "#ffffff"), ("--not-mapped", "x")]
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .into();
    let tool = McpAppToolInfo { name: "forecast".to_owned(), title: None, description: None, input_schema: None };
    let context = mcp_app_host_context("dark", &vars, "inline", 612.4, &tool, None, None);
    assert_eq!(context["theme"], "dark");
    assert_eq!(
        context["styles"]["variables"],
        json!({
            "--color-background-primary": "#000000",
            "--color-text-primary": "#ffffff",
            "--color-background-inverse": "#ffffff",
            "--color-text-inverse": "#000000",
        })
    );
    assert_eq!(context["containerDimensions"], json!({ "width": 612, "maxHeight": MCP_APP_MAX_HEIGHT }));
    assert_eq!(clamp_mcp_app_height(Some(5.0)), MCP_APP_MIN_HEIGHT);
    assert_eq!(clamp_mcp_app_height(Some(1e9)), MCP_APP_MAX_HEIGHT);
}

fn app(id: &str, tool_call_id: &str, generation_id: String) -> McpAppIndexEntryV1 {
    McpAppIndexEntryV1 {
        id: id.to_owned(),
        generation_id,
        tool_call_id: tool_call_id.to_owned(),
        server_name: "Weather".to_owned(),
        title: "Forecast".to_owned(),
        unattended: false,
    }
}

fn call(id: &str, since: Option<u64>, until: Option<u64>) -> McpBotAppCall {
    McpBotAppCall { id: id.to_owned(), since, until }
}

fn shown(index: &[McpAppIndexEntryV1], calls: &[McpBotAppCall]) -> Vec<String> {
    mcp_bot_call_apps(index, calls).into_iter().map(|entry| entry.id.clone()).collect()
}

/// ts: a Bot call's app is the first taken after the call and before its id was made again
#[test]
fn a_bot_calls_app_is_the_first_taken_after_the_call_and_before_its_id_was_made_again() {
    // The provider reused `call_0`: its first turn showed no app, its second did.
    let index = [
        app("late", "call_0", mcp_app_bot_generation_id(250, 1)),
        app("other", "call_1", mcp_app_bot_generation_id(120, 1)),
        app("chat", "call_0", "gen-1".to_owned()),
    ];
    assert!(shown(&index, &[call("call_0", Some(100), Some(200))]).is_empty());
    assert_eq!(shown(&index, &[call("call_1", Some(100), None), call("call_0", Some(200), None)]), ["other", "late"]);
    // A chat's app (its generation id is a stream id) never shows in a Bot's view.
    assert_eq!(shown(&index, &[call("call_0", None, None)]), ["late"]);
    assert_eq!(mcp_app_bot_id_of(&mcp_app_bot_chat_id("b1")), Some("b1"));
    assert_eq!(mcp_app_bot_id_of("chat-1"), None);
}

/// ts: two Bot apps taken in the same millisecond get their own generation ids, in order
#[test]
fn two_bot_apps_taken_in_the_same_millisecond_get_their_own_generation_ids_in_order() {
    let taken_at = |id: &str| mcp_app_bot_taken(id).map(|(at, _)| at);
    let (first, second) = (mcp_app_bot_generation_id(300, 7), mcp_app_bot_generation_id(300, 8));
    assert_ne!(first, second);
    assert_eq!((taken_at(&first), taken_at(&second)), (Some(300), Some(300)));
    // The provider reused `call_0` in one millisecond: each use gets the app taken first after it.
    let index = [app("second", "call_0", second), app("first", "call_0", first)];
    assert_eq!(shown(&index, &[call("call_0", Some(300), None)]), ["first"]);
    // An id written before the counter still reads.
    assert_eq!(taken_at("bot-turn-42"), Some(42));
    assert_eq!(taken_at("bot-turn-42-x"), None);
    assert_eq!(taken_at("gen-1"), None);
}

/// ts: ui/download-file messages over 256 KiB parse up to the download limit while other methods stay capped
#[test]
fn ui_download_file_messages_over_256_kib_parse_up_to_the_download_limit_while_other_methods_stay_capped() {
    let payload = STANDARD.encode(vec![b'a'; 300 * 1024]);
    let download = parse_mcp_app_message(&json!({
        "jsonrpc": "2.0", "id": 1, "method": "ui/download-file",
        "params": { "contents": [{ "type": "resource", "resource": { "uri": "file:///report.txt", "blob": payload } }] },
    }));
    assert!(matches!(download, Some(McpAppInbound::Request { method, .. }) if method == "ui/download-file"));
    let other = parse_mcp_app_message(&json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": { "name": "x", "arguments": { "blob": payload } },
    }));
    assert!(other.is_none());
}
