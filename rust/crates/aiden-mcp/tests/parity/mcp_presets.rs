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
    for preset in available()
        .into_iter()
        .filter(|preset| preset.transport() == "http" && !preset.local && preset.self_hosted.is_none())
    {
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

/// ts: Umami Analytics supports Umami Cloud and self-hosted HTTPS or loopback endpoints
/// rust-only
#[tokio::test]
async fn umami_analytics_supports_umami_cloud_and_self_hosted_https_or_loopback_endpoints() {
    use aiden_mcp::catalog::ConnectorCatalogEntry;
    use aiden_mcp::credentials::{
        McpConnectionCredentialDependencies, mcp_preset_key_binding, resolve_mcp_connection_credentials,
    };

    struct UmamiCredDeps {
        expected_binding: String,
        secret: String,
    }

    #[async_trait::async_trait]
    impl McpConnectionCredentialDependencies for UmamiCredDeps {
        async fn is_launch_approved(&self, _server: &McpServer) -> bool {
            true
        }
        async fn is_mac_app_open(&self, _preset: &ConnectorCatalogEntry) -> bool {
            true
        }
        async fn resolve_field_secrets(&self, server: &McpServer) -> Result<McpServer, String> {
            Ok(server.clone())
        }
        async fn preset_key(&self, _server: &McpServer, binding: &str) -> Option<String> {
            (binding == self.expected_binding).then(|| self.secret.clone())
        }
        fn is_current(&self) -> bool {
            true
        }
        fn missing_key(&self, preset_name: &str) -> String {
            format!("{preset_name} missing key")
        }
        fn host(&self) -> McpPresetHost {
            host()
        }
    }

    let umami = get_mcp_preset("umami").expect("umami preset");
    assert_eq!(umami.transport(), "http");
    assert!(umami.self_hosted.is_some());

    let cloud = server_from_preset(&umami, None, &host()).unwrap();
    assert_eq!(cloud.id, "preset-umami");
    assert_eq!(cloud.name, "Umami Analytics");
    assert_eq!(cloud.transport, McpTransport::Http);
    assert_eq!(cloud.url.as_deref(), Some("https://cloud.umami.is/mcp"));
    assert!(!cloud.oauth);
    assert_eq!(cloud.preset_id.as_deref(), Some("umami"));
    assert!(cloud.enabled);

    // Bare self-hosted origin appends /mcp; explicit paths and base paths stay intact.
    assert_eq!(
        server_from_preset(&umami, Some("https://analytics.example.com"), &host()).unwrap().url.as_deref(),
        Some("https://analytics.example.com/mcp")
    );
    assert_eq!(
        server_from_preset(&umami, Some("https://analytics.example.com/"), &host()).unwrap().url.as_deref(),
        Some("https://analytics.example.com/mcp")
    );
    assert_eq!(
        server_from_preset(&umami, Some("https://analytics.example.com/umami/mcp"), &host()).unwrap().url.as_deref(),
        Some("https://analytics.example.com/umami/mcp")
    );
    assert_eq!(
        server_from_preset(&umami, Some("http://localhost:3000"), &host()).unwrap().url.as_deref(),
        Some("http://localhost:3000/mcp")
    );
    assert_eq!(
        server_from_preset(&umami, Some("http://127.0.0.1:3000/mcp"), &host()).unwrap().url.as_deref(),
        Some("http://127.0.0.1:3000/mcp")
    );
    assert_eq!(
        server_from_preset(&umami, Some("http://[::1]:3000/mcp"), &host()).unwrap().url.as_deref(),
        Some("http://[::1]:3000/mcp")
    );

    for rejected in [
        "http://analytics.example.com/mcp",
        "http://192.168.1.50:3000/mcp",
        "https://user:pass@analytics.example.com/mcp",
        "https://user:pass@analytics.example.com",
        "https://analytics.example.com/mcp#frag",
        "file:///etc/passwd",
    ] {
        let error = server_from_preset(&umami, Some(rejected), &host()).unwrap_err();
        assert!(error.contains("HTTPS server address"), "{rejected}: {error}");
    }
    assert!(
        assert_mcp_preset_server(&McpServer { oauth: true, ..cloud.clone() }, &host())
            .unwrap_err()
            .contains("invalid authentication mode")
    );

    // Stored keys inject `Authorization: Bearer ...` and stay bound to the exact URL.
    let self_hosted = server_from_preset(&umami, Some("https://analytics.example.com/mcp"), &host()).unwrap();
    let cloud_binding = mcp_preset_key_binding(&cloud);
    let self_hosted_binding = mcp_preset_key_binding(&self_hosted);
    assert_ne!(cloud_binding, self_hosted_binding);

    let cloud_deps = UmamiCredDeps { expected_binding: cloud_binding.clone(), secret: "api_cloud_secret".to_owned() };
    let resolved_cloud = resolve_mcp_connection_credentials(&cloud, &cloud_deps).await.unwrap();
    assert_eq!(resolved_cloud.headers.get("Authorization").map(String::as_str), Some("Bearer api_cloud_secret"));

    // Switching the URL without re-binding never lends the Cloud key to a self-hosted endpoint.
    let err = resolve_mcp_connection_credentials(&self_hosted, &cloud_deps).await.unwrap_err();
    assert!(err.contains("Umami Analytics missing key"), "{err}");

    // Pasting a self-hosted key with or without the Bearer prefix resolves cleanly.
    let self_deps =
        UmamiCredDeps { expected_binding: self_hosted_binding, secret: "Bearer umami_self_secret".to_owned() };
    let resolved_self_hosted = resolve_mcp_connection_credentials(&self_hosted, &self_deps).await.unwrap();
    assert_eq!(resolved_self_hosted.headers.get("Authorization").map(String::as_str), Some("Bearer umami_self_secret"));
}
