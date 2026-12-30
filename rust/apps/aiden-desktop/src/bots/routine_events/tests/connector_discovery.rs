//! port-of: main/services/bot-routine-events/connector-discovery.test.ts

use super::*;

/// ts: discoverBotConnectorSources overlaps 6 servers up to concurrency 4, preserves assertActive checks, deterministic order, and isolates errors
///
/// Four Mail servers that only
/// go on once all four are asked. One fails, the first is the last to answer, and the order stays.
#[tokio::test]
async fn slow_connector_servers_are_asked_together_and_listed_in_their_order() {
    const IDS: [&str; 5] = ["mail-0", "mail-1", "mail-2", "mail-3", "mail-4"];
    // Each server has one mailbox, named after the server.
    let mocks = IDS.map(|id| {
        spawn_mock_mcp(
            synthetic_mail_tools(),
            Arc::new(move |name, _args| match name {
                "mail_mailboxes_list" => serde_json::json!({
                    "@context": "https://schema.org",
                    "@type": "ItemList",
                    "itemListElement": [{
                        "@id": "mailbox-one",
                        "name": id,
                        "account": { "@id": "account-one", "email": "owner@example.test" }
                    }]
                }),
                _ => serde_json::json!({}),
            }),
        )
    });
    let fixture = fixture();
    let fingerprint = "a".repeat(64);
    let capability = full_capability_store_for(
        &fixture.profile_dir.join("capability-test"),
        &fixture.bot_id,
        &IDS,
        &fingerprint,
        &synthetic_mail_remote_tools(),
    );
    let mut deps = simple_deps(
        &fixture,
        TestSession::new() as Arc<dyn DesktopRoutineSessionPort>,
        capability,
        Arc::default(),
        Arc::default(),
    );
    let servers = IDS.map(|id| McpServer {
        id: id.to_owned(),
        name: id.to_owned(),
        preset_id: Some("imcp".to_owned()),
        transport: McpTransport::Http,
        url: Some(mocks[0].url.clone()),
        enabled: true,
        ..Default::default()
    });
    deps.configured_servers = Arc::new(move || servers.to_vec());
    deps.existing_connector = Arc::new(|id: &str| IDS.contains(&id));
    deps.mail_available = true;
    let open: HashMap<String, DesktopWithConnectorClient> = std::iter::zip(IDS, &mocks)
        .map(|(id, mock)| (id.to_owned(), loopback_client_opener(mock.url.clone(), fingerprint.clone())))
        .collect();
    let together = Arc::new(tokio::sync::Barrier::new(4));
    let last_answer = Arc::new(tokio::sync::Notify::new());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&asked);
    deps.with_client = Arc::new(move |server, signal, foreground, action| {
        let (open, together, last_answer) =
            (Arc::clone(&open[&server.id]), Arc::clone(&together), Arc::clone(&last_answer));
        seen.lock().unwrap().push(server.id.clone());
        Box::pin(async move {
            let id = server.id.clone();
            if id != "mail-4" {
                together.wait().await;
            }
            match id.as_str() {
                "mail-0" => last_answer.notified().await,
                "mail-2" => return Err(BotConnectorWatchError::unavailable("Down for now.")),
                _ => {}
            }
            let answer = open(server, signal, foreground, action).await;
            if id == "mail-4" {
                last_answer.notify_one();
            }
            answer
        })
    });
    let host = DesktopBotEventRoutinesHost::new(deps).expect("host");
    let found = host.discover_connector_sources(&fixture.bot_id);
    let sources = tokio::time::timeout(Duration::from_secs(20), found).await.expect("asked together").unwrap();
    let mailboxes: Vec<&str> = sources.choices.iter().map(|choice| choice.resource_label.as_str()).collect();
    assert_eq!(mailboxes, ["mail-0", "mail-1", "mail-3", "mail-4"]);
    assert_eq!(sources.unavailable_reasons[0], "Down for now.");
    assert_eq!(*asked.lock().unwrap(), IDS);
    host.shutdown();
}
