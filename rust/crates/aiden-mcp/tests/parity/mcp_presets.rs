//! port-of: main/services/mcp-presets.test.ts

use aiden_mcp::catalog::McpPresetAuth;
use aiden_mcp::presets::{
    McpPresetHost, assert_mcp_preset_server, get_mcp_preset, get_mcp_preset_for_server_id,
    mcp_oauth_client_name_for_server, mcp_presets, preset_secret_id, preset_server_id, server_from_preset,
};
use aiden_mcp::server::{McpServer, McpTransport};

fn host() -> McpPresetHost {
    McpPresetHost { platform: "darwin".to_owned(), homedir: "/Users/me".to_owned() }
}

fn available() -> Vec<aiden_mcp::catalog::ConnectorCatalogEntry> {
    mcp_presets().into_iter().filter(|preset| preset.is_available()).collect()
}

/// ts: every available HTTP preset builds a server record that main accepts
#[test]
fn every_available_http_preset_builds_a_server_record_that_main_accepts() {
    let available_http: Vec<_> = available().into_iter().filter(|preset| preset.transport() == "http").collect();
    assert!(available_http.len() >= 20);
    for preset in available_http {
        let server = server_from_preset(&preset, None, &host()).unwrap();
        assert_eq!(server.id, preset_server_id(&preset.id));
        assert_eq!(server.transport, McpTransport::Http);
        assert_eq!(server.url.as_deref(), preset.url.as_deref());
        assert_eq!(server.oauth, preset.auth == McpPresetAuth::OAuth, "{} OAuth flag", preset.id);
        assert_eq!(assert_mcp_preset_server(&server, &host()).unwrap().map(|entry| entry.id), Some(preset.id.clone()));
        assert_eq!(get_mcp_preset_for_server_id(&server.id).map(|entry| entry.id), Some(preset.id.clone()));
    }
}

/// ts: presetServerId and presetSecretId are deterministic
#[test]
fn preset_server_id_and_preset_secret_id_are_deterministic() {
    assert_eq!(preset_server_id("composio"), "preset-composio");
    assert_eq!(preset_secret_id("preset-composio"), "mcp:preset-composio");
    assert_eq!(get_mcp_preset_for_server_id("preset-notion").map(|preset| preset.id), Some("notion".to_owned()));
    assert_eq!(get_mcp_preset_for_server_id("notion"), None);
    assert_eq!(get_mcp_preset("nope"), None);
}

/// ts: hosted presets keep credentials on their exact catalog origin
#[test]
fn hosted_presets_keep_credentials_on_their_exact_catalog_origin() {
    for preset in available().into_iter().filter(|preset| preset.transport() == "http" && !preset.local) {
        let origin = url::Url::parse(preset.url.as_deref().unwrap()).unwrap().origin().ascii_serialization();
        // Provider-owned paths on the same origin are allowed.
        let session = format!("{origin}/mcp/session/abc");
        assert_eq!(server_from_preset(&preset, Some(&session), &host()).unwrap().url, Some(session));
        for elsewhere in [
            "https://attacker.invalid/mcp".to_owned(),
            format!("{}/mcp", origin.replace("https:", "http:")),
            format!("{origin}.evil.test/mcp"),
            format!("{}/mcp", origin.replace("https://", "https://user:pass@")),
        ] {
            let error = server_from_preset(&preset, Some(&elsewhere), &host()).unwrap_err();
            assert!(error.contains("official secure server"), "{} rejects {elsewhere}: {error}", preset.id);
        }
    }
    // A blank address falls back to the catalog default.
    let notion = get_mcp_preset("notion").unwrap();
    assert_eq!(server_from_preset(&notion, Some("   "), &host()).unwrap().url, notion.url);
}

/// ts: Figma Desktop connects without a credential and only to its loopback origin
#[test]
fn figma_desktop_connects_without_a_credential_and_only_to_its_loopback_origin() {
    let desktop = get_mcp_preset("figma-desktop").unwrap();
    assert_eq!(desktop.auth, McpPresetAuth::None);
    let server = server_from_preset(&desktop, None, &host()).unwrap();
    assert_eq!(server.id, "preset-figma-desktop");
    assert_eq!(server.name, "Figma Desktop");
    assert_eq!(server.transport, McpTransport::Http);
    assert_eq!(server.url.as_deref(), Some("http://127.0.0.1:3845/mcp"));
    assert_eq!(server.oauth, false);
    assert_eq!(server.preset_id.as_deref(), Some("figma-desktop"));
    assert!(server.enabled);
    for elsewhere in [
        "http://localhost:3845/mcp",
        "http://127.0.0.1:3846/mcp",
        "https://127.0.0.1:3845/mcp",
        "http://192.168.1.4:3845/mcp",
        "https://mcp.figma.com/mcp",
    ] {
        let error = server_from_preset(&desktop, Some(elsewhere), &host()).unwrap_err();
        assert!(error.contains("only connects to http://127.0.0.1:3845"), "{elsewhere}: {error}");
    }
    let mut oauth = server.clone();
    oauth.oauth = true;
    assert!(assert_mcp_preset_server(&oauth, &host()).unwrap_err().contains("invalid authentication mode"));
    let mut headers = server.clone();
    headers.headers.insert("Authorization".to_owned(), "Bearer x".to_owned());
    assert!(assert_mcp_preset_server(&headers, &host()).unwrap_err().contains("does not take headers"));
}

/// ts: iMCP runs only the server inside its app in an Applications folder, with nothing added, and only on a Mac
#[test]
fn imcp_runs_only_the_server_inside_its_app_in_an_applications_folder_with_nothing_added_and_only_on_a_mac() {
    let imcp = get_mcp_preset("imcp").unwrap();
    assert_eq!(imcp.transport(), "stdio");
    let mac = host();
    for command in [
        "/Applications/iMCP.app/Contents/MacOS/imcp-server",
        "/Users/me/Applications/iMCP.app/Contents/MacOS/imcp-server",
    ] {
        let server = server_from_preset(&imcp, Some(command), &mac).unwrap();
        assert_eq!(server.id, "preset-imcp");
        assert_eq!(server.name, "iMCP");
        assert_eq!(server.preset_id.as_deref(), Some("imcp"));
        assert!(server.enabled);
        assert_eq!(server.transport, McpTransport::Stdio);
        assert_eq!(server.command.as_deref(), Some(command));
        assert!(server.args.is_empty());
    }
    let valid = server_from_preset(&imcp, Some("/Applications/iMCP.app/Contents/MacOS/imcp-server"), &mac).unwrap();
    for command in [
        "",
        "imcp-server",
        "/Applications/iMCP.app/Contents/MacOS/iMCP",
        "/Applications/Other/iMCP.app/Contents/MacOS/imcp-server",
        "/Users/someone-else/Applications/iMCP.app/Contents/MacOS/imcp-server",
        "/Applications/iMCP.app/Contents/MacOS/../../../../bin/sh",
        "/tmp/imcp-server",
    ] {
        let error = assert_mcp_preset_server(&McpServer { command: Some(command.to_owned()), ..valid.clone() }, &mac)
            .unwrap_err();
        assert!(error.contains("only runs the server inside iMCP.app"), "{command}: {error}");
    }
    let mut with_args = valid.clone();
    with_args.args = vec!["--evil".to_owned()];
    assert!(assert_mcp_preset_server(&with_args, &mac).unwrap_err().contains("no arguments or environment"));
    let mut with_env = valid.clone();
    with_env.env.insert("NODE_OPTIONS".to_owned(), "--require x".to_owned());
    assert!(assert_mcp_preset_server(&with_env, &mac).unwrap_err().contains("no arguments or environment"));
    let mut remote = valid.clone();
    remote.transport = McpTransport::Http;
    remote.url = Some("https://example.com/mcp".to_owned());
    assert!(assert_mcp_preset_server(&remote, &mac).unwrap_err().contains("own app on this Mac"));
    let mut oauth = valid.clone();
    oauth.oauth = true;
    assert!(assert_mcp_preset_server(&oauth, &mac).unwrap_err().contains("own app on this Mac"));
    let mut headers = valid.clone();
    headers.headers.insert("Authorization".to_owned(), "x".to_owned());
    assert!(assert_mcp_preset_server(&headers, &mac).unwrap_err().contains("own app on this Mac"));
    let mut foreign_id = valid.clone();
    foreign_id.id = "preset-notion".to_owned();
    assert!(assert_mcp_preset_server(&foreign_id, &mac).unwrap_err().contains("invalid identity"));
    // A record carried to Linux never runs.
    assert!(
        assert_mcp_preset_server(
            &valid,
            &McpPresetHost { platform: "linux".to_owned(), homedir: "/Users/me".to_owned() }
        )
        .unwrap_err()
        .contains("works only on a Mac")
    );
}

/// ts: hosted Figma is refused with its reason wherever main validates a preset
#[test]
fn hosted_figma_is_refused_with_its_reason_wherever_main_validates_a_preset() {
    let figma = get_mcp_preset("figma").unwrap();
    assert!(!figma.is_available());
    let record = McpServer {
        id: "preset-figma".to_owned(),
        name: "Figma".to_owned(),
        transport: McpTransport::Http,
        url: Some("https://mcp.figma.com/mcp".to_owned()),
        oauth: true,
        preset_id: Some("figma".to_owned()),
        enabled: true,
        ..McpServer::default()
    };
    assert!(assert_mcp_preset_server(&record, &host()).unwrap_err().contains("only lets approved apps connect"));
    assert!(server_from_preset(&figma, None, &host()).unwrap_err().contains("Use Figma Desktop instead"));
}

/// ts: preset identity, transport and authentication mode are bound together
#[test]
fn preset_identity_transport_and_authentication_mode_are_bound_together() {
    let composio = get_mcp_preset("composio").unwrap();
    let valid = server_from_preset(&composio, Some("https://connect.composio.dev/mcp/session/abc"), &host()).unwrap();
    let custom = McpServer {
        id: "custom".to_owned(),
        name: "Custom".to_owned(),
        transport: McpTransport::Http,
        url: Some("https://example.com/mcp".to_owned()),
        enabled: true,
        ..McpServer::default()
    };
    assert_eq!(assert_mcp_preset_server(&custom, &host()).unwrap(), None);
    assert!(
        assert_mcp_preset_server(&McpServer { id: "preset-notion".to_owned(), ..valid.clone() }, &host())
            .unwrap_err()
            .contains("invalid identity")
    );
    assert!(
        assert_mcp_preset_server(&McpServer { preset_id: None, ..valid.clone() }, &host())
            .unwrap_err()
            .contains("invalid identity")
    );
    assert!(
        assert_mcp_preset_server(&McpServer { preset_id: Some("unknown".to_owned()), ..valid.clone() }, &host())
            .unwrap_err()
            .contains("invalid identity")
    );
    assert!(
        assert_mcp_preset_server(&McpServer { transport: McpTransport::Stdio, ..valid.clone() }, &host())
            .unwrap_err()
            .contains("own HTTP connection")
    );
    assert!(
        assert_mcp_preset_server(&McpServer { oauth: true, ..valid.clone() }, &host())
            .unwrap_err()
            .contains("invalid authentication mode")
    );
    let notion = server_from_preset(&get_mcp_preset("notion").unwrap(), None, &host()).unwrap();
    assert!(
        assert_mcp_preset_server(&McpServer { oauth: false, ..notion }, &host())
            .unwrap_err()
            .contains("invalid authentication mode")
    );
}

/// ts: every server registers as Aiden Agent and presets cannot carry a pre-registered client
#[test]
fn every_server_registers_as_aiden_agent_and_presets_cannot_carry_a_pre_registered_client() {
    for preset in mcp_presets() {
        let server =
            McpServer { id: preset_server_id(&preset.id), preset_id: Some(preset.id.clone()), ..McpServer::default() };
        assert_eq!(mcp_oauth_client_name_for_server(&server), "Aiden Agent");
    }
    assert_eq!(
        mcp_oauth_client_name_for_server(&McpServer { id: "custom".to_owned(), ..McpServer::default() }),
        "Aiden Agent"
    );
    let notion = server_from_preset(&get_mcp_preset("notion").unwrap(), None, &host()).unwrap();
    let error = assert_mcp_preset_server(&McpServer { oauth_client_id: Some("manual".to_owned()), ..notion }, &host())
        .unwrap_err();
    assert!(error.contains("OAuth"), "{error}");
}
