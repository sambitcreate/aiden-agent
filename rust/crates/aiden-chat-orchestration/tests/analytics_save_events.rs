//! The connector save service reports `connector_added` (`mcp-server-save.ts`): once for a new
//! connector, never for an edit, a failed save or a declined launch.
//! port-of: main/services/analytics/analytics-save-events.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

use std::sync::{Arc, Mutex, PoisonError};

use aiden_analytics::report::set_analytics_reporter;
use aiden_chat_orchestration::mcp::McpManager;
use aiden_chat_orchestration::mcp::controls::{
    McpLaunchConfirm, McpPublish, McpSaveRequest, McpSettingsControls, MemoryMcpSecretStore,
};
use aiden_core::EnvSnapshot;
use aiden_json::{Object, Value};
use aiden_mcp::server::{McpServer, McpTransport};

struct Approve(bool);

impl McpLaunchConfirm for Approve {
    fn confirm(&self, _effective: &McpServer) -> bool {
        self.0
    }
}

fn connector(name: &str, transport: McpTransport) -> McpServer {
    McpServer {
        id: "my-own-server".to_owned(),
        name: name.to_owned(),
        transport,
        url: (transport == McpTransport::Http).then(|| "https://mcp.example.test".to_owned()),
        command: (transport == McpTransport::Stdio).then(|| "my-server".to_owned()),
        enabled: true,
        ..McpServer::default()
    }
}

/// A save service over an in-memory config (`connectorSave`), failing every save when asked.
struct Service {
    controls: McpSettingsControls,
    manager: Arc<McpManager>,
    publish: McpPublish,
    _dir: tempfile::TempDir,
}

fn connector_save(save_fails: bool) -> Service {
    let dir = tempfile::tempdir().unwrap();
    let config: Arc<Mutex<Vec<McpServer>>> = Arc::default();
    let loader = {
        let config = Arc::clone(&config);
        Arc::new(move || config.lock().unwrap_or_else(PoisonError::into_inner).clone())
    };
    let manager = Arc::new(McpManager::new(
        loader,
        dir.path().join("mcp-stdio-approvals.json"),
        EnvSnapshot::default(),
        Arc::new(aiden_core::SystemClock::default()),
    ));
    let publish: McpPublish = Arc::new(move |saved: &McpServer| {
        if save_fails {
            return Err("disk full".to_owned());
        }
        let mut servers = config.lock().unwrap_or_else(PoisonError::into_inner);
        servers.retain(|existing| existing.id != saved.id);
        servers.push(saved.clone());
        Ok(())
    });
    let controls = McpSettingsControls::new(
        Arc::clone(&manager),
        Arc::new(MemoryMcpSecretStore::new()),
        Arc::clone(&publish),
        Arc::new(Approve(true)),
    );
    Service { controls, manager, publish, _dir: dir }
}

fn capture() -> Arc<Mutex<Vec<(String, Object)>>> {
    let sent: Arc<Mutex<Vec<(String, Object)>>> = Arc::default();
    let sink = Arc::clone(&sent);
    set_analytics_reporter(
        Some(Arc::new(move |event: &str, props: Option<&Object>| {
            sink.lock().unwrap().push((event.to_owned(), props.cloned().unwrap_or_default()));
        })),
        None,
    );
    sent
}

const EDIT: McpSaveRequest = McpSaveRequest { approve_launch: false, from_editor: true };

/// ts: adding a connector counts once; editing it, a failed save or a declined launch counts nothing
#[test]
fn adding_a_connector_counts_once_editing_it_a_failed_save_or_a_declined_launch_counts_nothing() {
    let sent = capture();
    let service = connector_save(false);
    service.controls.save(&connector("Mine", McpTransport::Http), EDIT).unwrap();
    {
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "connector_added");
        assert_eq!(sent[0].1.get("preset_id"), Some(&Value::from("custom")));
        assert_eq!(sent[0].1.get("transport"), Some(&Value::from("http")));
        assert_eq!(sent[0].1.len(), 2);
    }

    service.controls.save(&connector("Renamed", McpTransport::Http), EDIT).unwrap();
    assert_eq!(sent.lock().unwrap().len(), 1);

    let failing = connector_save(true);
    let error = failing.controls.save(&connector("Mine", McpTransport::Http), EDIT).unwrap_err();
    assert!(error.contains("disk full"), "{error}");
    // `confirmMcpLaunch` answers no: the launch review is declined.
    let declined = connector_save(false);
    let error = declined
        .manager
        .save_configured_server(
            &MemoryMcpSecretStore::new(),
            &connector("Mine", McpTransport::Stdio),
            McpSaveRequest { approve_launch: true, from_editor: true },
            &Approve(false),
            &declined.publish,
        )
        .unwrap_err();
    assert!(error.contains("Launch review cancelled"), "{error}");
    assert_eq!(sent.lock().unwrap().len(), 1);
    set_analytics_reporter(None, None);
}
