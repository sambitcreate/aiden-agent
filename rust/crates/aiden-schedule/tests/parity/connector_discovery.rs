//! port-of: main/services/bot-routine-events/connector-discovery.test.ts
//!
//! Find sources for a task: what each open connector offers, and why another offers nothing.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use aiden_schedule::connector_discovery::{ConnectorDiscoveryError, DiscoveryScope, discover_task_connector_sources};
use aiden_schedule::connector_trigger::{BotConnectorWatchError, ConnectorWatchBinding, ConnectorWatchConnection};
use aiden_schedule::tool::{ToolMcpServer, ToolMcpServerDetails};
use aiden_schedule::trigger::ScheduledTaskConnectorSourceLabels;
use tokio::sync::Notify;

const EVERYTHING: DiscoveryScope = DiscoveryScope { mail: true, calendar: true };

fn server(id: &str, preset: &str) -> ToolMcpServerDetails {
    let mut details = ToolMcpServerDetails::new(ToolMcpServer {
        id: id.to_owned(),
        name: id.to_owned(),
        transport: "http".to_owned(),
        url: Some("http://127.0.0.1:9/mcp".to_owned()),
        command: None,
        enabled: true,
    });
    details.authority.preset_id = Some(preset.to_owned());
    details
}

fn binding(server_id: &str) -> ConnectorWatchBinding {
    ConnectorWatchBinding {
        adapter: "imcp-mail-v1".to_owned(),
        server_id: server_id.to_owned(),
        mailbox: None,
        account: None,
        account_id: None,
        calendar_id: None,
        connection: ConnectorWatchConnection {
            source_id: server_id.to_owned(),
            connection_fingerprint: String::new(),
            toolset_fingerprint: String::new(),
            exact_fingerprint: String::new(),
            tools: Vec::new(),
        },
        tools: Vec::new(),
        labels: ScheduledTaskConnectorSourceLabels {
            provider_label: "Provider".to_owned(),
            account_label: "Account".to_owned(),
            resource_label: "Resource".to_owned(),
        },
        contract: None,
    }
}

/// Servers that answer when told to.
struct Gated {
    gates: HashMap<&'static str, Notify>,
    in_flight: AtomicUsize,
    most: AtomicUsize,
    started: Mutex<Vec<String>>,
}

impl Gated {
    async fn answer(&self, id: &str) -> Result<Vec<ConnectorWatchBinding>, ConnectorDiscoveryError> {
        self.started.lock().unwrap().push(id.to_owned());
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(now, Ordering::SeqCst);
        self.gates[id].notified().await;
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        match id {
            "mail-2" => {
                Err(ConnectorDiscoveryError::Refused(BotConnectorWatchError("Mail 2 custom unavailable".to_owned())))
            }
            "comp-1" => Err(ConnectorDiscoveryError::Other),
            _ => Ok(vec![binding(id)]),
        }
    }
}

/// ts: discoverTaskConnectorSources overlaps 6 mail and Composio servers up to concurrency 4, preserves deterministic order, and isolates errors
#[tokio::test(start_paused = true)]
async fn six_servers_are_asked_four_at_a_time_in_order_and_one_failure_is_its_own() {
    // The order they are saved in is not the order they are asked in: Mail comes first.
    const SAVED: [&str; 6] = ["comp-1", "mail-1", "mail-2", "comp-2", "mail-3", "mail-4"];
    let servers = SAVED.map(|id| server(id, if id.starts_with("mail") { "imcp" } else { "composio" }));
    let gated = Gated {
        gates: SAVED.into_iter().map(|id| (id, Notify::new())).collect(),
        in_flight: AtomicUsize::new(0),
        most: AtomicUsize::new(0),
        started: Mutex::default(),
    };
    let ask = |server: &ToolMcpServerDetails| {
        let (gated, id) = (&gated, server.server.id.clone());
        async move { gated.answer(&id).await }
    };
    let settle = || tokio::time::sleep(Duration::from_millis(1));

    let steps = async {
        settle().await;
        assert_eq!(*gated.started.lock().unwrap(), ["mail-1", "mail-2", "mail-3", "mail-4"]);
        // Later ones are done before earlier ones.
        gated.gates["mail-4"].notify_one();
        gated.gates["mail-3"].notify_one();
        settle().await;
        assert_eq!(gated.started.lock().unwrap()[4..], ["comp-1", "comp-2"]);
        for id in ["comp-2", "comp-1", "mail-2", "mail-1"] {
            gated.gates[id].notify_one();
        }
    };
    let (found, ()) = tokio::join!(discover_task_connector_sources(&servers, EVERYTHING, ask, ask), steps);

    assert_eq!(gated.most.load(Ordering::SeqCst), 4);
    let offered: Vec<&str> = found.bindings.iter().map(|binding| binding.server_id.as_str()).collect();
    assert_eq!(offered, ["mail-1", "mail-3", "mail-4", "comp-2"]);
    assert_eq!(
        found.unavailable_reasons,
        [
            "Mail 2 custom unavailable",
            "Calendar sources are unavailable. Review Composio in Settings → Skills & Connectors → Connectors.",
        ]
    );
}

/// rust-only: main asks nobody who cannot answer (`selectDiscoveryServers`, connector-discovery.ts).
#[tokio::test]
async fn a_connector_that_cannot_be_searched_is_not_asked_and_the_answer_says_why() {
    let ask = |server: &ToolMcpServerDetails| {
        let found = vec![binding(&server.server.id)];
        async move { Ok(found) }
    };
    let mut off = server("off", "composio");
    off.server.enabled = false;
    let mut hidden = server("hidden", "imcp");
    hidden.authority.exposure = Some("hidden".to_owned());
    let unusable = [off, hidden, server("other", "notion")];
    let usable = [server("mail", "imcp"), server("calendar", "composio")];

    let connect = |apps: &str| format!("Connect {apps} in Settings → Skills & Connectors → Connectors first.");
    let not_here = "Calendar sources aren't available on this computer yet.".to_owned();
    let check =
        async |servers: &[ToolMcpServerDetails], scope: DiscoveryScope, offered: &[&str], reasons: &[String]| {
            let found = discover_task_connector_sources(servers, scope, ask, ask).await;
            let ids: Vec<&str> = found.bindings.iter().map(|binding| binding.server_id.as_str()).collect();
            assert_eq!((ids.as_slice(), found.unavailable_reasons.as_slice()), (offered, reasons), "{scope:?}");
        };
    let (no_mail, no_calendar) =
        (DiscoveryScope { mail: false, calendar: true }, DiscoveryScope { mail: true, calendar: false });
    check(&unusable, EVERYTHING, &[], &[connect("iMCP or Composio")]).await;
    check(&unusable, no_mail, &[], &[connect("Composio")]).await;
    check(&usable, EVERYTHING, &["mail", "calendar"], &[]).await;
    check(&usable, no_calendar, &["mail"], &[not_here]).await;
    check(&usable, no_mail, &["calendar"], &[]).await;
}
