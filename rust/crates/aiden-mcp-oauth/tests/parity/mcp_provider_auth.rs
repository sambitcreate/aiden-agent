//! port-of: main/handlers/mcp-provider-auth.test.ts

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::Value;
use aiden_mcp::presets::McpPresetHost;
use aiden_mcp::server::McpServer;
use aiden_mcp_oauth::handlers::{
    DocumentOwner, HandlerRegistry, McpProviderAuthHost, ProviderKeySharingHost, register_mcp_provider_auth_handler,
    register_provider_key_sharing_handler,
};
use aiden_mcp_oauth::provider_auth::mcp_provider_grant_binding;

use crate::support::value;

fn server() -> McpServer {
    McpServer {
        id: "docs".to_owned(),
        name: "Docs".to_owned(),
        transport: aiden_mcp::server::McpTransport::Http,
        url: Some("https://tools.test/mcp".to_owned()),
        enabled: true,
        auth_provider: Some("openai".to_owned()),
        ..McpServer::default()
    }
}

struct LiveOwner(Arc<AtomicBool>);

impl DocumentOwner for LiveOwner {
    fn is_destroyed(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

fn preset_host() -> McpPresetHost {
    McpPresetHost { platform: "darwin".to_owned(), homedir: "/Users/test".to_owned() }
}

struct ConsentHost {
    destroyed: Arc<AtomicBool>,
    grant: Arc<Mutex<Option<String>>>,
}

impl McpProviderAuthHost for ConsentHost {
    fn owner(&self, event: &str) -> Result<Arc<dyn DocumentOwner>, String> {
        if event != "settings" {
            return Err("Untrusted document".to_owned());
        }
        Ok(Arc::new(LiveOwner(Arc::clone(&self.destroyed))))
    }

    fn preset_host(&self) -> McpPresetHost {
        preset_host()
    }

    fn publish(&self, server: &McpServer, allowed: bool, is_current: &dyn Fn() -> bool) -> Result<(), String> {
        assert_eq!(is_current(), true);
        *self.grant.lock().unwrap_or_else(PoisonError::into_inner) =
            allowed.then(|| mcp_provider_grant_binding(server).unwrap());
        Ok(())
    }
}

struct SharingHost {
    destroyed: Arc<AtomicBool>,
    allowed: Arc<Mutex<Vec<String>>>,
}

impl ProviderKeySharingHost for SharingHost {
    fn owner(&self, event: &str) -> Result<Arc<dyn DocumentOwner>, String> {
        if event != "settings" {
            return Err("Untrusted document".to_owned());
        }
        Ok(Arc::new(LiveOwner(Arc::clone(&self.destroyed))))
    }

    fn set(&self, provider_id: &str, allowed: bool, is_current: &dyn Fn() -> bool) -> Result<(), String> {
        assert_eq!(is_current(), true);
        if allowed && provider_id == "anthropic" {
            return Err("Sign-in and subscription credentials are never shared with connectors.".to_owned());
        }
        let mut allowed_ids = self.allowed.lock().unwrap_or_else(PoisonError::into_inner);
        if allowed {
            allowed_ids.push(provider_id.to_owned());
        } else {
            allowed_ids.retain(|id| id != provider_id);
        }
        Ok(())
    }
}

fn invoked(result: Result<Value, String>) -> Value {
    result.unwrap()
}

/// ts: provider consent IPC requires a live trusted document and returns only approval status
#[test]
fn provider_consent_ipc_requires_a_live_trusted_document_and_returns_only_approval_status() {
    let destroyed = Arc::new(AtomicBool::new(false));
    let grant = Arc::new(Mutex::new(None));
    let host = Arc::new(ConsentHost { destroyed: Arc::clone(&destroyed), grant: Arc::clone(&grant) });
    let mut registry = HandlerRegistry::new();
    register_mcp_provider_auth_handler(host, &mut registry);
    let server = server().to_value();
    let call = |event: &str, server: &Value, allowed: Value| {
        registry.call("mcp:providerAuth", event, &[server.clone(), allowed])
    };
    assert!(call("foreign", &server, value("true")).unwrap_err().contains("Untrusted"));
    assert!(call("settings", &server, value("\"true\"")).unwrap_err().contains("Choose whether"));
    let mut with_headers = server.clone();
    if let Some(object) = with_headers.as_object_mut()
        && let Some(headers) = object.get_mut("headers").and_then(Value::as_object_mut)
    {
        headers.insert("Authorization".to_owned(), value("\"secret\""));
    } else if let Some(object) = with_headers.as_object_mut() {
        let mut headers = aiden_json::Object::new();
        headers.insert("Authorization".to_owned(), value("\"secret\""));
        object.insert("headers".to_owned(), Value::Object(headers));
    }
    assert!(call("settings", &with_headers, value("true")).unwrap_err().contains("without OAuth"));
    assert_eq!(*grant.lock().unwrap_or_else(PoisonError::into_inner), None);
    assert_eq!(invoked(call("settings", &server, value("true"))), value("{\"authorized\":true}"));
    assert!(grant.lock().unwrap_or_else(PoisonError::into_inner).is_some());
    assert_eq!(invoked(call("settings", &server, value("false"))), value("{\"authorized\":false}"));
    assert_eq!(*grant.lock().unwrap_or_else(PoisonError::into_inner), None);
    destroyed.store(true, Ordering::SeqCst);
    assert!(call("settings", &server, value("true")).unwrap_err().contains("active application"));
    assert_eq!(*grant.lock().unwrap_or_else(PoisonError::into_inner), None);
}

/// ts: connector key sharing is set only from the live document, and main's refusal reaches the caller
#[test]
fn connector_key_sharing_is_set_only_from_the_live_document_and_main_s_refusal_reaches_the_caller() {
    let destroyed = Arc::new(AtomicBool::new(false));
    let allowed = Arc::new(Mutex::new(Vec::new()));
    let host = Arc::new(SharingHost { destroyed: Arc::clone(&destroyed), allowed: Arc::clone(&allowed) });
    let mut registry = HandlerRegistry::new();
    register_provider_key_sharing_handler(host, &mut registry);
    let call = |event: &str, provider: Value, allowed: Value| {
        registry.call("providers:setConnectorKeySharing", event, &[provider, allowed])
    };
    assert_eq!(invoked(call("settings", value("\"openai\""), value("true"))), value("{\"connectorKeySharing\":true}"));
    assert_eq!(*allowed.lock().unwrap_or_else(PoisonError::into_inner), ["openai"]);
    assert!(call("settings", value("\"anthropic\""), value("true")).unwrap_err().contains("never shared"));
    assert!(call("settings", value("\"openai\""), value("\"yes\"")).unwrap_err().contains("Choose whether"));
    assert!(call("settings", value("\"\""), value("true")).unwrap_err().contains("Choose a provider"));
    assert!(call("foreign", value("\"groq\""), value("true")).unwrap_err().contains("Untrusted"));
    assert_eq!(
        invoked(call("settings", value("\"openai\""), value("false"))),
        value("{\"connectorKeySharing\":false}")
    );
    assert_eq!(allowed.lock().unwrap_or_else(PoisonError::into_inner).len(), 0);
}
