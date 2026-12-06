//! Test seams with production semantics: an in-memory transport pair (the shape of
//! `createInMemoryTransportPair`), a fixture JSON-RPC server, and a scripted requester. The app
//! never uses these; parity tests do.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Object, Value};
use tokio::sync::mpsc;

use crate::rpc::{
    CallOptions, LATEST_PROTOCOL_VERSION, McpClient, McpError, McpFuture, McpRequester, Transport, TransportListener,
};

enum Inbound {
    Message(Value),
    Closed,
}

struct TransportState {
    peer: std::sync::Weak<InMemoryTransport>,
    listener: Option<Arc<dyn TransportListener>>,
    sender: Option<mpsc::UnboundedSender<Inbound>>,
}

/// One endpoint of an in-memory transport pair.
pub struct InMemoryTransport {
    state: Mutex<TransportState>,
    receiver: Mutex<Option<mpsc::UnboundedReceiver<Inbound>>>,
    closed: AtomicBool,
}

impl std::fmt::Debug for InMemoryTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("InMemoryTransport").finish_non_exhaustive()
    }
}

impl InMemoryTransport {
    fn new() -> Arc<Self> {
        let (sender, receiver) = mpsc::unbounded_channel();
        Arc::new(Self {
            state: Mutex::new(TransportState { peer: std::sync::Weak::new(), listener: None, sender: Some(sender) }),
            receiver: Mutex::new(Some(receiver)),
            closed: AtomicBool::new(false),
        })
    }

    fn deliver(&self, inbound: Inbound) {
        let sender = self.state.lock().unwrap_or_else(PoisonError::into_inner).sender.clone();
        if let Some(sender) = sender {
            sender.send(inbound).ok();
        }
    }

    /// A transport peer that accepts messages and never answers (`silentPeer`).
    pub fn silent() -> Arc<Self> {
        Self::new()
    }
}

/// `createInMemoryTransportPair()`.
pub fn in_memory_transport_pair() -> (Arc<InMemoryTransport>, Arc<InMemoryTransport>) {
    let client = InMemoryTransport::new();
    let server = InMemoryTransport::new();
    client.state.lock().unwrap_or_else(PoisonError::into_inner).peer = Arc::downgrade(&server);
    server.state.lock().unwrap_or_else(PoisonError::into_inner).peer = Arc::downgrade(&client);
    (client, server)
}

impl Transport for InMemoryTransport {
    fn start(&self) -> McpFuture<'_, Result<(), McpError>> {
        Box::pin(async move {
            let receiver = self.receiver.lock().unwrap_or_else(PoisonError::into_inner).take();
            let listener = self.state.lock().unwrap_or_else(PoisonError::into_inner).listener.clone();
            if let (Some(mut receiver), Some(listener)) = (receiver, listener) {
                tokio::spawn(async move {
                    while let Some(inbound) = receiver.recv().await {
                        match inbound {
                            Inbound::Message(message) => listener.message(message),
                            Inbound::Closed => {
                                listener.closed();
                                break;
                            }
                        }
                    }
                });
            }
            Ok(())
        })
    }

    fn send(&self, message: Value) -> McpFuture<'_, Result<(), McpError>> {
        Box::pin(async move {
            if self.closed.load(Ordering::SeqCst) {
                return Err(McpError::closed());
            }
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(peer) = state.peer.upgrade() else {
                return Err(McpError::closed());
            };
            drop(state);
            peer.deliver(Inbound::Message(message));
            Ok(())
        })
    }

    fn close(&self) -> McpFuture<'_, Result<(), McpError>> {
        Box::pin(async move {
            if self.closed.swap(true, Ordering::SeqCst) {
                return Ok(());
            }
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let peer = state.peer.upgrade();
            let listener = state.listener.clone();
            drop(state);
            if let Some(peer) = peer {
                peer.deliver(Inbound::Closed);
            }
            if let Some(listener) = listener {
                listener.closed();
            }
            Ok(())
        })
    }

    fn set_listener(&self, listener: Arc<dyn TransportListener>) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).listener = Some(listener);
    }
}

/// A JSON-RPC reply a fixture server computes.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerReply {
    /// A successful result.
    Result(Value),
    /// A JSON-RPC error.
    Error {
        /// The code.
        code: i64,
        /// The message.
        message: String,
    },
}

/// The request handler a [`FixtureServer`] runs for every non-`initialize` request.
pub type Responder = Arc<dyn Fn(String, Option<Value>) -> McpFuture<'static, Option<ServerReply>> + Send + Sync>;

/// A wire-level MCP server over an in-memory transport: answers `initialize` from its declared
/// capabilities and delegates everything else to `respond`.
pub struct FixtureServer {
    transport: Arc<InMemoryTransport>,
    capabilities: Value,
}

struct FixtureListener {
    transport: Arc<InMemoryTransport>,
    capabilities: Value,
    server_info: Value,
    respond: Responder,
}

impl TransportListener for FixtureListener {
    fn message(&self, message: Value) {
        let Some(method) = message.get("method").and_then(Value::as_str).map(str::to_owned) else {
            return;
        };
        let id = message.get("id").and_then(Value::as_i64);
        let params = message.get("params").cloned();
        if method == "initialize" {
            let mut result = Object::new();
            let requested = params
                .as_ref()
                .and_then(|params| params.get("protocolVersion"))
                .and_then(Value::as_str)
                .unwrap_or(LATEST_PROTOCOL_VERSION)
                .to_owned();
            result.insert("protocolVersion", Value::from(requested));
            result.insert("capabilities", self.capabilities.clone());
            result.insert("serverInfo", self.server_info.clone());
            if let Some(id) = id {
                let transport = self.transport.clone();
                let result = Value::Object(result);
                tokio::spawn(async move {
                    transport.send(response(id, Some(ServerReply::Result(result)))).await.ok();
                });
            }
            return;
        }
        if method == "notifications/initialized" || id.is_none() {
            return;
        }
        let respond = self.respond.clone();
        let transport = self.transport.clone();
        if let Some(id) = id {
            tokio::spawn(async move {
                let reply = respond(method, params).await;
                transport.send(response(id, reply)).await.ok();
            });
        }
    }

    fn error(&self, _error: McpError) {}

    fn closed(&self) {}
}

fn response(id: i64, reply: Option<ServerReply>) -> Value {
    let mut message = Object::new();
    message.insert("jsonrpc", Value::from("2.0"));
    message.insert("id", Value::from(id));
    match reply {
        Some(ServerReply::Result(result)) => {
            message.insert("result", result);
        }
        Some(ServerReply::Error { code, message: text }) => {
            let mut error = Object::new();
            error.insert("code", Value::from(code));
            error.insert("message", Value::from(text));
            message.insert("error", Value::Object(error));
        }
        None => {}
    }
    Value::Object(message)
}

impl FixtureServer {
    /// Serve `transport`; `capabilities` is what `initialize` advertises.
    pub fn start(transport: Arc<InMemoryTransport>, capabilities: Value, respond: Responder) -> Self {
        let mut server_info = Object::new();
        server_info.insert("name", Value::from("fixture"));
        server_info.insert("version", Value::from("1"));
        transport.set_listener(Arc::new(FixtureListener {
            transport: transport.clone(),
            capabilities: capabilities.clone(),
            server_info: Value::Object(server_info),
            respond,
        }));
        {
            let transport = transport.clone();
            tokio::spawn(async move {
                crate::rpc::Transport::start(transport.as_ref()).await.ok();
            });
        }
        Self { transport, capabilities }
    }

    /// The capabilities this server advertised.
    pub fn capabilities(&self) -> &Value {
        &self.capabilities
    }

    /// Send a server-initiated notification (`sendToolListChanged`).
    pub async fn notify(&self, method: &str, params: Option<Value>) {
        let mut message = Object::new();
        message.insert("jsonrpc", Value::from("2.0"));
        message.insert("method", Value::from(method));
        if let Some(params) = params {
            message.insert("params", params);
        }
        self.transport.send(Value::Object(message)).await.ok();
    }

    /// Close the server side, which closes the client side too.
    pub async fn close(&self) {
        self.transport.close().await.ok();
    }
}

/// Connect a client to a fresh in-memory fixture server.
pub async fn connected_fixture(
    capabilities: Value,
    respond: impl Fn(String, Option<Value>) -> McpFuture<'static, Option<ServerReply>> + Send + Sync + 'static,
) -> (Arc<McpClient>, FixtureServer) {
    let (client_side, server_side) = in_memory_transport_pair();
    let server = FixtureServer::start(server_side, capabilities, Arc::new(respond));
    let client = Arc::new(McpClient::new("fixture-test", "1"));
    if client.connect(client_side).await.is_err() {
        panic!("fixture client failed to connect");
    }
    (client, server)
}

/// A scripted request handler.
pub type ScriptedHandler =
    Arc<dyn Fn(String, Option<Value>) -> McpFuture<'static, Result<Value, McpError>> + Send + Sync>;

/// A scripted [`McpRequester`] for inventory/discovery policy tests.
#[derive(Clone)]
pub struct ScriptedRequester {
    handler: ScriptedHandler,
}

impl ScriptedRequester {
    /// Answer every method through `handler`.
    pub fn new(
        handler: impl Fn(String, Option<Value>) -> McpFuture<'static, Result<Value, McpError>> + Send + Sync + 'static,
    ) -> Self {
        Self { handler: Arc::new(handler) }
    }

    /// A requester whose every call fails with `error`.
    pub fn failing(error: McpError) -> Self {
        Self::new(move |_, _| {
            let error = error.clone();
            Box::pin(async move { Err(error) })
        })
    }
}

impl McpRequester for ScriptedRequester {
    fn request<'a>(
        &'a self,
        method: &'a str,
        params: Option<Value>,
        _options: CallOptions,
    ) -> McpFuture<'a, Result<Value, McpError>> {
        let handler = self.handler.clone();
        let method = method.to_owned();
        Box::pin(async move { handler(method, params).await })
    }
}

/// A tools capability object, as `{ tools: {} }`.
pub fn tools_capability() -> Value {
    let mut capabilities = Object::new();
    capabilities.insert("tools", Value::Object(Object::new()));
    Value::Object(capabilities)
}

/// A tools capability that announces `notifications/tools/list_changed`.
pub fn tools_capability_with_list_changed() -> Value {
    let mut tools = Object::new();
    tools.insert("listChanged", Value::Bool(true));
    let mut capabilities = Object::new();
    capabilities.insert("tools", Value::Object(tools));
    Value::Object(capabilities)
}
