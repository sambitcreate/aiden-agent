//! `main/handlers/mcp-provider-auth.ts`: the two IPC actions that grant a provider credential.
//! Both require the live, trusted Settings document; ordinary config saves and imports never
//! grant credentials.

use std::collections::HashMap;
use std::sync::Arc;

use aiden_json::{Object, Value};
use aiden_mcp::presets::{McpPresetHost, assert_mcp_preset_server};
use aiden_mcp::server::McpServer;

use crate::provider_auth::mcp_provider_grant_binding;

/// A renderer document an action may act for.
pub trait DocumentOwner: Send + Sync {
    /// `isDestroyed()`.
    fn is_destroyed(&self) -> bool;
}

/// What `mcp:providerAuth` needs from the app.
pub trait McpProviderAuthHost: Send + Sync {
    /// The owner of `event`, or an error for an untrusted document.
    fn owner(&self, event: &str) -> Result<Arc<dyn DocumentOwner>, String>;

    /// The platform preset records are validated against.
    fn preset_host(&self) -> McpPresetHost;

    /// Publish the device-local approval.
    fn publish(&self, server: &McpServer, allowed: bool, is_current: &dyn Fn() -> bool) -> Result<(), String>;
}

/// What `providers:setConnectorKeySharing` needs from the app.
pub trait ProviderKeySharingHost: Send + Sync {
    /// The owner of `event`, or an error for an untrusted document.
    fn owner(&self, event: &str) -> Result<Arc<dyn DocumentOwner>, String>;

    /// Record or forget one provider's opt-in (main refuses anything but a saved API key).
    fn set(&self, provider_id: &str, allowed: bool, is_current: &dyn Fn() -> bool) -> Result<(), String>;
}

type Handler = Arc<dyn Fn(&str, &[Value]) -> Result<Value, String> + Send + Sync>;

/// The channel → handler map an IPC layer fills and invokes.
#[derive(Default)]
pub struct HandlerRegistry {
    handlers: HashMap<String, Handler>,
}

impl std::fmt::Debug for HandlerRegistry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("HandlerRegistry").field("channels", &self.handlers.keys().collect::<Vec<_>>()).finish()
    }
}

impl HandlerRegistry {
    /// A registry with no handlers.
    pub fn new() -> Self {
        Self::default()
    }

    /// `handle(channel, handler)`.
    pub fn register<F>(&mut self, channel: &str, handler: F)
    where
        F: Fn(&str, &[Value]) -> Result<Value, String> + Send + Sync + 'static,
    {
        self.handlers.insert(channel.to_owned(), Arc::new(handler));
    }

    /// Invoke `channel` for `event` with `args`.
    pub fn call(&self, channel: &str, event: &str, args: &[Value]) -> Result<Value, String> {
        let Some(handler) = self.handlers.get(channel) else {
            return Err(format!("No handler registered for {channel}."));
        };
        handler(event, args)
    }

    /// Whether `channel` has a handler.
    pub fn has(&self, channel: &str) -> bool {
        self.handlers.contains_key(channel)
    }
}

fn authorized(allowed: bool) -> Value {
    let mut object = Object::new();
    object.insert("authorized".to_owned(), Value::Bool(allowed));
    Value::Object(object)
}

fn connector_key_sharing(allowed: bool) -> Value {
    let mut object = Object::new();
    object.insert("connectorKeySharing".to_owned(), Value::Bool(allowed));
    Value::Object(object)
}

/// `registerMcpProviderAuthHandler`: a separate active-document action.
pub fn register_mcp_provider_auth_handler(host: Arc<dyn McpProviderAuthHost>, registry: &mut HandlerRegistry) {
    registry.register("mcp:providerAuth", move |event: &str, args: &[Value]| {
        let owner = host.owner(event)?;
        let is_current = || !owner.is_destroyed();
        if !is_current() {
            return Err("MCP credential approval requires the active application document.".to_owned());
        }
        let allowed = match args.get(1).and_then(Value::as_bool) {
            Some(allowed) => allowed,
            None => return Err("Choose whether to allow the provider credential.".to_owned()),
        };
        let Some(value) = args.first() else {
            return Err("This MCP server record is invalid.".to_owned());
        };
        let server = McpServer::from_value(value);
        let preset_host = host.preset_host();
        assert_mcp_preset_server(&server, &preset_host)?;
        mcp_provider_grant_binding(&server)?;
        host.publish(&server, allowed, &is_current)?;
        if !is_current() {
            return Err("MCP credential approval requires the active application document.".to_owned());
        }
        Ok(authorized(allowed))
    });
}

/// `registerProviderKeySharingHandler`: Settings → Providers' "Let custom connectors use this key".
pub fn register_provider_key_sharing_handler(host: Arc<dyn ProviderKeySharingHost>, registry: &mut HandlerRegistry) {
    registry.register("providers:setConnectorKeySharing", move |event: &str, args: &[Value]| {
        let owner = host.owner(event)?;
        let is_current = || !owner.is_destroyed();
        let provider_id = match args.first().and_then(Value::as_str) {
            Some(provider_id) if !provider_id.is_empty() && provider_id.chars().count() <= 200 => provider_id,
            _ => return Err("Choose a provider.".to_owned()),
        };
        let allowed = match args.get(1).and_then(Value::as_bool) {
            Some(allowed) => allowed,
            None => return Err("Choose whether custom connectors may use this key.".to_owned()),
        };
        host.set(provider_id, allowed, &is_current)?;
        Ok(connector_key_sharing(allowed))
    });
}
