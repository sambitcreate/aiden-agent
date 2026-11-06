//! Main-thread coordinator. Network results carry connection and navigation ownership.
use crate::{
    credentials, host, idempotency,
    remote::{self, Chat, Client, Provider, Workspace},
    ui::*,
};
use rune::{Tx, Waker};
use serde_json::Value;
use std::{
    cell::RefCell,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

thread_local! { static ACTIVE: RefCell<Option<Controller>> = const { RefCell::new(None) }; }
#[derive(Clone)]
enum Target {
    Stream(String),
    Run(String),
}
enum Update {
    LocalStarted(host::Host, Client, Vec<Workspace>, Vec<Provider>),
    LocalFailed(String),
    LocalStopped,
    LocalEvent(host::Event),
    LocalStatus(Value),
    LocalAction(String, Result<Value, String>),
    LocalCatalog(Vec<Workspace>, Vec<Provider>),
    Connected(Client, Vec<Workspace>, Vec<Provider>),
    Empty,
    Chats(Vec<Chat>),
    History(Chat),
    SettledHistory(Chat),
    Created(Chat),
    Sent(remote::TurnReceipt, String),
    Wire(Target, String, Value),
    StreamClosed,
    Stopped,
    Approved(String),
    ApprovalDetails(Value),
    Forgot,
    Error(String, bool),
}
struct Envelope {
    epoch: u64,
    navigation: Option<u64>,
    update: Update,
}
struct Controller {
    sender: mpsc::SyncSender<Envelope>,
    receiver: mpsc::Receiver<Envelope>,
    wake: Waker,
    epoch: u64,
    navigation: u64,
    client: Option<Client>,
    local_host: Option<host::Host>,
    local_launch: Arc<host::Launch>,
    cancel: Arc<AtomicBool>,
    target: Option<Target>,
    models: Vec<(String, String, String)>,
    // Verification injects an ephemeral ledger; product requests use the private profile.
    ledger_directory: Option<std::path::PathBuf>,
    create_intent: String,
}
fn key() -> String {
    uuid::Uuid::new_v4().to_string()
}
fn report(
    sender: &mpsc::SyncSender<Envelope>,
    wake: &Waker,
    epoch: u64,
    navigation: Option<u64>,
    update: Update,
) {
    if sender
        .send(Envelope {
            epoch,
            navigation,
            update,
        })
        .is_ok()
    {
        wake();
    }
}
impl Controller {
    fn new(wake: Waker) -> Self {
        let (sender, receiver) = mpsc::sync_channel(128);
        Self {
            sender,
            receiver,
            wake,
            epoch: 1,
            navigation: 0,
            client: None,
            local_host: None,
            local_launch: Arc::new(host::Launch::default()),
            cancel: Arc::new(AtomicBool::new(false)),
            target: None,
            models: vec![],
            ledger_directory: None,
            create_intent: String::new(),
        }
    }
    fn spawn(&self, navigation: Option<u64>, f: impl FnOnce() -> Update + Send + 'static) {
        let (sender, wake, epoch) = (self.sender.clone(), self.wake.clone(), self.epoch);
        std::thread::spawn(move || report(&sender, &wake, epoch, navigation, f()));
    }
    fn start_local(&mut self, s: &mut UiState) {
        if s.host_mode != Some(HostMode::Local)
            || self.local_host.is_some()
            || matches!(
                s.local_host.phase,
                LocalHostPhase::Starting | LocalHostPhase::Stopping
            )
        {
            return;
        }
        self.epoch += 1;
        self.navigate(s);
        self.client = None;
        clear_host_context(s);
        clear_auth(s);
        s.connected = false;
        s.loading = false;
        s.local_host.phase = LocalHostPhase::Starting;
        s.local_host.status = "Starting Aiden on this Mac…".into();
        s.local_host.error = None;
        self.local_launch = Arc::new(host::Launch::default());
        let launch = self.local_launch.clone();
        let (sender, wake, epoch) = (self.sender.clone(), self.wake.clone(), self.epoch);
        self.spawn(None, move || {
            let started = host::Host::start(launch, move |event| {
                report(&sender, &wake, epoch, None, Update::LocalEvent(event))
            });
            let (host, ready) = match started {
                Ok(value) => value,
                Err(error) => return Update::LocalFailed(error),
            };
            let result = (|| -> Result<_, String> {
                let mut connection = ready.connection;
                let client = Client::new(connection.clone(), ready.credential.clone())
                    .map_err(|e| e.to_string())?;
                connection.capabilities = client.server().map_err(|e| e.to_string())?.capabilities;
                let client =
                    Client::new(connection, ready.credential).map_err(|e| e.to_string())?;
                let workspaces = client.workspaces().map_err(|e| e.to_string())?;
                let models = client.models().map_err(|e| e.to_string())?;
                Ok((client, workspaces, models))
            })();
            match result {
                Ok((client, workspaces, models)) => {
                    Update::LocalStarted(host, client, workspaces, models)
                }
                Err(error) => {
                    host.stop();
                    Update::LocalFailed(error)
                }
            }
        });
    }
    fn stop_local(&mut self, s: &mut UiState) {
        let Some(host) = self.local_host.take() else {
            return;
        };
        self.epoch += 1;
        self.navigate(s);
        self.client = None;
        s.connected = false;
        s.loading = false;
        s.local_host.phase = LocalHostPhase::Stopping;
        s.local_host.status = "Stopping local work…".into();
        clear_auth(s);
        self.spawn(None, move || {
            host.stop();
            Update::LocalStopped
        });
    }
    fn local_request(&self, method: &str, params: Value) {
        let Some(host) = self.local_host.clone() else {
            return;
        };
        let method = method.to_string();
        let tag = if method.starts_with("auth.") {
            format!(
                "{}|{}|{}",
                method,
                string(&params, "flowId"),
                string(&params, "promptId")
            )
        } else {
            method.clone()
        };
        self.spawn(None, move || {
            let result = host.request(&method, params);
            Update::LocalAction(tag, result)
        });
    }
    fn refresh_local(&self) {
        self.local_request("status", serde_json::json!({}));
        if let Some(client) = self.client.clone() {
            self.spawn(None, move || match (client.workspaces(), client.models()) {
                (Ok(workspaces), Ok(models)) => Update::LocalCatalog(workspaces, models),
                _ => Update::LocalAction(
                    "refresh".into(),
                    Err("Could not refresh the local server. Try again or restart it.".into()),
                ),
            });
        }
    }
    fn adopt_catalog(
        &mut self,
        s: &mut UiState,
        workspaces: Vec<Workspace>,
        providers: Vec<Provider>,
    ) {
        s.workspaces = workspaces
            .into_iter()
            .map(|w| WorkspaceRow {
                id: w.id,
                name: w.name,
                path: w.permission,
            })
            .collect();
        self.models.clear();
        s.models.clear();
        for p in providers {
            for m in p.models {
                if m.hidden {
                    continue;
                }
                let id = format!("{}\0{}", p.id, m.id);
                self.models.push((id.clone(), p.id.clone(), m.id));
                s.models.push(ModelRow {
                    id,
                    name: m.label,
                    provider: p.label.clone(),
                });
            }
        }
        if !s
            .models
            .iter()
            .any(|m| Some(&m.id) == s.selected_model.as_ref())
        {
            s.selected_model = s.models.first().map(|m| m.id.clone());
        }
        if !s
            .workspaces
            .iter()
            .any(|w| Some(&w.id) == s.selected_workspace.as_ref())
        {
            if let Some(w) = s.workspaces.first() {
                self.load_chats(s, w.id.clone());
            } else {
                self.navigate(s);
                s.selected_workspace = None;
                s.selected_chat = None;
                s.messages.clear();
                s.chats.clear();
                s.loading = false;
            }
        }
    }
    fn local_event(&mut self, s: &mut UiState, event: host::Event) {
        match event {
            host::Event::Exited => {
                if let Some(host) = self.local_host.take() {
                    std::thread::spawn(move || host.stop());
                }
                self.client = None;
                clear_host_context(s);
                clear_auth(s);
                self.navigate(s);
                s.connected = false;
                s.loading = false;
                clear_auth(s);
                s.local_host.phase = LocalHostPhase::Failed;
                s.local_host.owned = false;
                s.local_host.error = Some("The local Aiden server stopped. Start it again to continue; no message was resent.".into());
            }
            // Only the flow-tagged auth event may publish a URL. This compatibility event has no owner.
            host::Event::OpenUrl(_) => {}
            host::Event::Auth(channel, value) => {
                let Some(flow) = &s.auth_flow else {
                    return;
                };
                if value["flowId"].as_str() != Some(&flow.flow_id)
                    || value["providerId"].as_str() != Some(&flow.provider_id)
                {
                    return;
                }
                match channel.as_str() {
                    "providers:auth:prompt" => {
                        let options = value["options"]
                            .as_array()
                            .map(|a| {
                                a.iter()
                                    .filter_map(|o| {
                                        Some((
                                            o["id"].as_str()?.into(),
                                            o["label"].as_str()?.into(),
                                        ))
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        s.set_local_auth_prompt(Some(LocalAuthPrompt {
                            prompt_id: string(&value, "promptId").into(),
                            message: string(&value, "message").into(),
                            secret: value["type"] == "secret",
                            options,
                        }));
                    }
                    "providers:auth:event" => {
                        s.auth_note = match string(&value, "type") {
                            "device_code" => format!(
                                "Enter this code on the sign-in page: {}",
                                string(&value, "userCode")
                            ),
                            "auth_url" => string(&value, "instructions").into(),
                            _ => string(&value, "message").into(),
                        };
                        for name in ["url", "verificationUri"] {
                            if let Some(url) = value[name].as_str().filter(|u| safe_auth_url(u)) {
                                s.auth_url = Some(url.into());
                            }
                        }
                    }
                    "providers:auth:done" => {
                        clear_auth(s);
                        s.auth_note = if value["cancelled"] == true {
                            "Sign-in cancelled."
                        } else {
                            "Provider connected."
                        }
                        .into();
                        if let Some(warning) = value["warning"].as_str() {
                            s.auth_note = warning.into();
                        }
                        self.refresh_local();
                    }
                    "providers:auth:error" => {
                        clear_auth(s);
                        s.local_host.error = Some(string(&value, "message").to_string());
                    }
                    _ => {}
                }
            }
        }
    }
    fn reset_stream(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.target = None;
    }
    fn navigate(&mut self, s: &mut UiState) {
        self.navigation += 1;
        self.reset_stream();
        s.busy = false;
        s.approvals.clear();
        s.error = None;
    }
    fn connect(&mut self, s: &mut UiState, restore: bool) {
        self.epoch += 1;
        self.navigate(s);
        self.client = None;
        s.connected = false;
        s.saved_connection = restore;
        s.selected_workspace = None;
        s.selected_chat = None;
        s.selected_model = None;
        s.messages.clear();
        s.chats.clear();
        s.workspaces.clear();
        s.models.clear();
        s.loading = true;
        s.status = "Connecting securely…".into();
        let payload = s.pairing_payload.text.trim().to_string();
        let address = s.endpoint.text.trim().trim_end_matches('/').to_string();
        let code = s.pairing_code.text.clone();
        let name = s.display_name.text.trim().to_string();
        self.spawn(None, move || {
            let result = (|| -> Result<Update, String> {
                let (mut connection, token) = if restore {
                    match credentials::load()? {
                        Some(c) => c,
                        None => return Ok(Update::Empty),
                    }
                } else {
                    let input = if payload.is_empty() {
                        remote::PairInput::Manual {
                            endpoint: address,
                            code,
                        }
                    } else {
                        remote::PairInput::Payload(payload)
                    };
                    Client::pair(
                        input,
                        if name.is_empty() {
                            "Aiden Rune on Mac"
                        } else {
                            &name
                        },
                    )
                    .map_err(|e| e.to_string())?
                };
                let client =
                    Client::new(connection.clone(), token.clone()).map_err(|e| e.to_string())?;
                let server = client.server().map_err(|e| e.to_string())?;
                connection.capabilities = server.capabilities;
                let client =
                    Client::new(connection.clone(), token.clone()).map_err(|e| e.to_string())?;
                if !restore {
                    credentials::save(&connection, &token)?;
                }
                let workspaces = client.workspaces().map_err(|e| e.to_string())?;
                let models = client.models().map_err(|e| e.to_string())?;
                Ok(Update::Connected(client, workspaces, models))
            })();
            result.unwrap_or_else(|e| Update::Error(e, false))
        });
    }
    fn load_chats(&mut self, s: &mut UiState, workspace: String) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.navigate(s);
        s.selected_workspace = Some(workspace.clone());
        s.selected_chat = None;
        s.chats.clear();
        s.messages.clear();
        s.loading = true;
        s.status = "Loading conversations…".into();
        self.spawn(Some(self.navigation), move || {
            match client.chats(&workspace) {
                Ok(chats) => Update::Chats(chats),
                Err(e) => Update::Error(e.to_string(), false),
            }
        });
    }
    fn load_chat(&mut self, s: &mut UiState, chat: String) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.navigate(s);
        s.selected_chat = Some(chat.clone());
        s.messages.clear();
        s.loading = true;
        s.status = "Loading conversation…".into();
        self.spawn(Some(self.navigation), move || match client.chat(&chat) {
            Ok(chat) => Update::History(chat),
            Err(e) => Update::Error(e.to_string(), false),
        });
    }
    fn observe(&mut self, chat: String) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if !client
            .connection()
            .capabilities
            .iter()
            .any(|c| c == "runs:observe" || c == "runs:control")
        {
            return;
        }
        let (sender, wake, epoch, navigation, cancel) = (
            self.sender.clone(),
            self.wake.clone(),
            self.epoch,
            self.navigation,
            self.cancel.clone(),
        );
        std::thread::spawn(move || {
            let result = client.current_run_events_cancellable(&chat, &cancel, |e| {
                if cancel.load(Ordering::Relaxed) {
                    return false;
                }
                report(
                    &sender,
                    &wake,
                    epoch,
                    Some(navigation),
                    Update::Wire(Target::Run(e.run_id), e.type_, e.payload),
                );
                true
            });
            if !cancel.load(Ordering::Relaxed) {
                let update = match result {
                    Ok(()) => Update::StreamClosed,
                    Err(e) => Update::Error(
                        format!("{} Refresh to reconnect; no message was resent.", e),
                        true,
                    ),
                };
                report(&sender, &wake, epoch, Some(navigation), update);
            }
        });
    }
    fn send(&mut self, s: &mut UiState) {
        if !s.can_send() {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some(workspace) = s.selected_workspace.clone() else {
            return;
        };
        let Some((_, provider, model)) = self
            .models
            .iter()
            .find(|(id, _, _)| Some(id) == s.selected_model.as_ref())
            .cloned()
        else {
            return;
        };
        let text = s.draft.text.clone();
        let selected = s.selected_chat.clone();
        let create_intent = self.create_intent.clone();
        self.navigation += 1;
        self.reset_stream();
        s.loading = true;
        s.busy = true;
        s.error = None;
        s.status = "Sending…".into();
        let (sender, wake, epoch, navigation, cancel) = (
            self.sender.clone(),
            self.wake.clone(),
            self.epoch,
            self.navigation,
            self.cancel.clone(),
        );
        let ledger_directory = self.ledger_directory.clone();
        std::thread::spawn(move || {
            let result = (|| -> remote::Result<()> {
                let chat_id = match selected {
                    Some(id) => id,
                    None => {
                        let body = serde_json::json!({"workspace":workspace,"provider":provider,"model":model,"intent":create_intent});
                        let create_key = idempotency::retain_in(
                            client.connection(),
                            "create",
                            &body,
                            ledger_directory.as_deref(),
                        )?;
                        let chat = client.create_chat(
                            &workspace,
                            Some(&provider),
                            Some(&model),
                            &create_key,
                        )?;
                        idempotency::complete_in(
                            client.connection(),
                            "create",
                            &body,
                            &create_key,
                            ledger_directory.as_deref(),
                        )?;
                        let id = chat.id.clone();
                        report(
                            &sender,
                            &wake,
                            epoch,
                            Some(navigation),
                            Update::Created(chat),
                        );
                        id
                    }
                };
                let body = serde_json::json!({"chat":chat_id,"text":text,"provider":provider,"model":model});
                let send_key = idempotency::retain_in(
                    client.connection(),
                    "send",
                    &body,
                    ledger_directory.as_deref(),
                )?;
                let receipt = match client.start_turn(
                    &chat_id,
                    &text,
                    Some(&provider),
                    Some(&model),
                    &send_key,
                ) {
                    Ok(receipt) => receipt,
                    Err(error) => {
                        // This exact host rejection appended nothing and settles the key rejected.
                        // A later explicit send must get a fresh identity; uncertain failures retain it.
                        if error.status == Some(429) && error.code == "rate_limited" {
                            idempotency::complete_in(
                                client.connection(),
                                "send",
                                &body,
                                &send_key,
                                ledger_directory.as_deref(),
                            )?;
                        }
                        return Err(error);
                    }
                };
                idempotency::complete_in(
                    client.connection(),
                    "send",
                    &body,
                    &send_key,
                    ledger_directory.as_deref(),
                )?;
                let stream = receipt.stream_id.clone();
                report(
                    &sender,
                    &wake,
                    epoch,
                    Some(navigation),
                    Update::Sent(receipt, text),
                );
                client.stream_events_cancellable(&stream, 0, &cancel, |e| {
                    if cancel.load(Ordering::Relaxed) {
                        return false;
                    }
                    report(
                        &sender,
                        &wake,
                        epoch,
                        Some(navigation),
                        Update::Wire(Target::Stream(e.stream_id), e.type_, e.payload),
                    );
                    true
                })
            })();
            if !cancel.load(Ordering::Relaxed) {
                report(
                    &sender,
                    &wake,
                    epoch,
                    Some(navigation),
                    match result {
                        Ok(()) => Update::StreamClosed,
                        Err(e) => Update::Error(
                            format!(
                                "{} Check the conversation with Refresh before retrying. Your message may have reached the host.",
                                e
                            ),
                            true,
                        ),
                    },
                );
            }
        });
    }
    fn action(&mut self, s: &mut UiState, action: UiAction) {
        match action {
            UiAction::ChooseHostMode(mode) => {
                if matches!(
                    s.local_host.phase,
                    LocalHostPhase::Starting | LocalHostPhase::Stopping
                ) {
                    return;
                }
                if self.local_host.is_some() {
                    self.stop_local(s);
                    return;
                }
                self.epoch += 1;
                self.navigate(s);
                self.client = None;
                clear_host_context(s);
                clear_auth(s);
                s.connected = false;
                s.loading = false;
                s.host_mode = Some(mode);
                if mode == HostMode::Remote {
                    self.connect(s, true);
                }
            }
            UiAction::StartLocalHost => self.start_local(s),
            UiAction::StopLocalHost => self.stop_local(s),
            UiAction::RefreshLocalHost => self.refresh_local(),
            UiAction::AddLocalWorkspace => {
                if s.local_host.phase != LocalHostPhase::Ready
                    || s.local_host.operation != LocalOperation::Idle
                {
                    return;
                }
                let path = s.workspace_path.text.trim();
                if !std::path::Path::new(path).is_absolute() {
                    s.local_host.error = Some("Choose a folder using its full path.".into());
                    return;
                }
                s.local_host.operation = LocalOperation::AddingWorkspace;
                s.local_host.error = None;
                self.local_request("workspace.add", serde_json::json!({"path":path}));
            }
            UiAction::ConnectLocalProvider {
                provider_id,
                auth_type,
            } => {
                if s.auth_flow.is_some() || s.local_host.phase != LocalHostPhase::Ready {
                    return;
                }
                if !s.local_host.providers.iter().any(|p| {
                    p.id == provider_id
                        && ((auth_type == "api_key" && p.supports_api_key)
                            || (auth_type == "oauth" && p.supports_oauth))
                }) {
                    return;
                }
                clear_auth(s);
                s.local_host.error = None;
                s.local_host.operation = LocalOperation::Authenticating;
                let flow_id = key();
                s.auth_flow = Some(LocalAuthFlow {
                    flow_id: flow_id.clone(),
                    provider_id: provider_id.clone(),
                    auth_type: auth_type.clone(),
                });
                self.local_request("auth.start", serde_json::json!({"flowId":flow_id,"providerId":provider_id,"authType":auth_type}));
            }
            UiAction::RespondLocalAuth => {
                let (Some(flow), Some(prompt)) = (&s.auth_flow, &s.auth_prompt) else {
                    return;
                };
                if s.auth_response.text.len() > 8192 {
                    return;
                }
                self.local_request("auth.respond", serde_json::json!({"flowId":flow.flow_id,"providerId":flow.provider_id,"authType":flow.auth_type,"promptId":prompt.prompt_id,"value":s.auth_response.text}));
            }
            UiAction::CancelLocalAuth => {
                if let Some(flow) = &s.auth_flow {
                    self.local_request("auth.cancel", serde_json::json!({"flowId":flow.flow_id,"providerId":flow.provider_id,"authType":flow.auth_type}));
                }
                clear_auth(s);
            }
            UiAction::OpenAuthUrl => {} // Dispatched through Tx in poll, never opened from a worker.
            UiAction::Connect if !s.loading && s.host_mode == Some(HostMode::Remote) => {
                let restore = s.saved_connection
                    && s.pairing_code.text.trim().is_empty()
                    && s.pairing_payload.text.trim().is_empty();
                self.connect(s, restore);
            }
            UiAction::Disconnect => {
                if s.host_mode == Some(HostMode::Local) {
                    self.stop_local(s);
                    return;
                }
                self.epoch += 1;
                self.navigate(s);
                s.loading = true;
                self.spawn(None, || {
                    credentials::forget()
                        .map(|_| Update::Forgot)
                        .unwrap_or_else(|e| Update::Error(e, false))
                });
            }
            UiAction::Refresh if !s.loading => {
                if self.client.is_none() {
                    if s.host_mode == Some(HostMode::Local) {
                        s.error = Some("Start Aiden on this Mac to reconnect.".into());
                        return;
                    }
                    self.connect(s, true);
                } else if let Some(id) = s.selected_chat.clone() {
                    self.load_chat(s, id);
                } else if let Some(id) = s.selected_workspace.clone() {
                    self.load_chats(s, id);
                } else {
                    if s.host_mode == Some(HostMode::Local) {
                        self.refresh_local();
                    } else {
                        self.connect(s, true);
                    }
                }
            }
            UiAction::SelectWorkspace(id) => self.load_chats(s, id),
            UiAction::SelectChat(id) => self.load_chat(s, id),
            UiAction::NewChat => {
                // A deliberate New chat starts a separate create intent, including after an expired uncertainty.
                self.create_intent = key();
                self.navigate(s);
                s.selected_chat = None;
                s.messages.clear();
                s.loading = false;
                s.status = "Ready".into();
            }
            UiAction::SelectModel(id) => {
                if !s.busy && self.models.iter().any(|(key, _, _)| key == &id) {
                    s.selected_model = Some(id);
                }
            }
            UiAction::Send => self.send(s),
            UiAction::Stop => {
                let (Some(client), Some(target)) = (self.client.clone(), self.target.clone())
                else {
                    s.error = Some(
                        "Refresh this conversation to find the active run before stopping it."
                            .into(),
                    );
                    return;
                };
                let request = key();
                s.status = "Requesting stop…".into();
                self.spawn(Some(self.navigation), move || {
                    let result = match target {
                        Target::Stream(id) => client.cancel_stream(&id, &request),
                        Target::Run(id) => client.cancel_run(&id, &request),
                    };
                    result
                        .map(|_| Update::Stopped)
                        .unwrap_or_else(|e| Update::Error(e.to_string(), true))
                });
            }
            UiAction::DecideApproval { id, allow } => {
                if allow && !s.approvals.iter().any(|a| a.id == id && a.can_allow) {
                    return;
                }
                let (Some(client), Some(target)) = (self.client.clone(), self.target.clone())
                else {
                    return;
                };
                let request = key();
                self.spawn(Some(self.navigation), move || {
                    let decision = if allow { "allow" } else { "deny" };
                    let result = match target {
                        Target::Stream(_) => client.respond_approval(&id, decision, &request),
                        Target::Run(run) => {
                            client.respond_run_approval(&run, &id, decision, &request)
                        }
                    };
                    result
                        .map(|_| Update::Approved(id))
                        .unwrap_or_else(|e| Update::Error(e.to_string(), true))
                });
            }
            _ => {}
        }
    }
    fn receive(&mut self, s: &mut UiState, e: Envelope) -> bool {
        if e.epoch != self.epoch || e.navigation.is_some_and(|n| n != self.navigation) {
            if let Update::LocalStarted(host, ..) = e.update {
                std::thread::spawn(move || host.stop());
            }
            return false;
        }
        self.update(s, e.update);
        true
    }
    fn update(&mut self, s: &mut UiState, update: Update) {
        match update {
            Update::LocalStarted(host, client, workspaces, providers) => {
                if !host.is_alive() {
                    std::thread::spawn(move || host.stop());
                    self.update(
                        s,
                        Update::LocalFailed("The local server stopped during startup.".into()),
                    );
                    return;
                }
                self.local_host = Some(host);
                s.local_host.phase = LocalHostPhase::Ready;
                s.local_host.owned = true;
                s.local_host.status = "Aiden is running on this Mac".into();
                s.local_host.error = None;
                self.update(s, Update::Connected(client, workspaces, providers));
                self.local_request("status", serde_json::json!({}));
            }
            Update::LocalFailed(message) => {
                s.local_host.phase = LocalHostPhase::Failed;
                s.local_host.owned = false;
                s.local_host.error = Some(message);
                s.loading = false;
                s.connected = false;
            }
            Update::LocalStopped => {
                s.local_host.phase = LocalHostPhase::Stopped;
                s.local_host.owned = false;
                s.local_host.status = "Stopped. Your work is saved on this Mac.".into();
                s.local_host.operation = LocalOperation::Idle;
            }
            Update::LocalEvent(event) => self.local_event(s, event),
            Update::LocalStatus(value) => {
                s.local_host.providers = value["providers"]
                    .as_array()
                    .map(|providers| {
                        providers
                            .iter()
                            .filter_map(|p| {
                                let types = p["authTypes"].as_array()?;
                                Some(LocalProviderRow {
                                    id: p["id"].as_str()?.into(),
                                    label: p["name"].as_str()?.into(),
                                    configured: p["configured"] == true,
                                    supports_api_key: types.iter().any(|a| a == "api_key"),
                                    supports_oauth: types.iter().any(|a| a == "oauth"),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if !s
                    .local_host
                    .providers
                    .iter()
                    .any(|p| Some(&p.id) == s.selected_local_provider.as_ref())
                {
                    s.selected_local_provider =
                        s.local_host.providers.first().map(|p| p.id.clone());
                }
            }
            Update::LocalCatalog(workspaces, providers) => {
                self.adopt_catalog(s, workspaces, providers)
            }
            Update::LocalAction(method, result) => {
                let mut parts = method.split('|');
                let action = parts.next().unwrap_or("");
                let owner = parts.next();
                let prompt_id = parts.next();
                if action.starts_with("auth.")
                    && s.auth_flow.as_ref().map(|f| f.flow_id.as_str()) != owner
                {
                    return;
                }
                if action == "auth.respond"
                    && s.auth_prompt.as_ref().map(|p| p.prompt_id.as_str()) != prompt_id
                {
                    return;
                }
                match result {
                    Err(error) => {
                        if method.starts_with("auth.") {
                            clear_auth(s);
                        }
                        s.local_host.operation = LocalOperation::Idle;
                        s.local_host.error = Some(error);
                    }
                    Ok(value) => match action {
                        "status" => self.update(s, Update::LocalStatus(value)),
                        "workspace.add" => {
                            s.local_host.operation = LocalOperation::Idle;
                            self.refresh_local();
                        }
                        _ => {
                            if action == "auth.respond" {
                                if let Some(prompt_id) = prompt_id {
                                    if s.auth_prompt
                                        .as_ref()
                                        .is_some_and(|p| p.prompt_id == prompt_id)
                                    {
                                        s.set_local_auth_prompt(None);
                                    }
                                }
                            }
                        }
                    },
                }
            }
            Update::Connected(client, workspaces, providers) => {
                clear_host_context(s);
                s.saved_connection = s.host_mode != Some(HostMode::Local);
                s.loading = false;
                s.connected = true;
                s.host_name = client.connection().display_name.clone();
                s.endpoint
                    .replace_text(client.connection().endpoint.clone());
                s.pairing_payload.replace_text("");
                s.pairing_code.replace_text("");
                s.workspaces = workspaces
                    .into_iter()
                    .map(|w| WorkspaceRow {
                        id: w.id,
                        name: w.name,
                        path: w.permission,
                    })
                    .collect();
                self.models.clear();
                s.models.clear();
                for p in providers {
                    for m in p.models {
                        if m.hidden {
                            continue;
                        }
                        let id = format!("{}\0{}", p.id, m.id);
                        self.models.push((id.clone(), p.id.clone(), m.id));
                        s.models.push(ModelRow {
                            id,
                            name: m.label,
                            provider: p.label.clone(),
                        });
                    }
                }
                s.selected_model = s.models.first().map(|m| m.id.clone());
                self.client = Some(client);
                s.status = "Connected".into();
                s.error = None;
                if let Some(w) = s.workspaces.first() {
                    self.load_chats(s, w.id.clone());
                }
            }
            Update::Empty => {
                s.saved_connection = false;
                s.loading = false;
                s.status = "Ready to connect".into();
            }
            Update::Forgot => {
                self.client = None;
                *s = UiState::default();
                s.set_action_waker(self.wake.clone());
            }
            Update::Chats(chats) => {
                s.loading = false;
                s.chats = chats.iter().map(chat_row).collect();
                s.status = "Ready".into();
            }
            Update::History(chat) => {
                s.loading = false;
                s.busy = false;
                s.messages = chat.messages.iter().map(message_row).collect();
                s.status = "Ready".into();
                if let (Some(p), Some(m)) = (&chat.provider_id, &chat.model_id) {
                    let id = format!("{p}\0{m}");
                    if self.models.iter().any(|(key, _, _)| key == &id) {
                        s.selected_model = Some(id);
                    }
                }
                let id = chat.id.clone();
                s.selected_chat = Some(id.clone());
                self.observe(id);
            }
            Update::Created(chat) => {
                s.selected_chat = Some(chat.id.clone());
                s.chats.insert(0, chat_row(&chat));
            }
            Update::Sent(receipt, original) => {
                s.loading = false;
                s.busy = true;
                s.status = "Aiden is working…".into();
                if s.draft.text == original {
                    s.draft.replace_text("");
                }
                if !s.messages.iter().any(|m| m.id == receipt.message.id) {
                    s.messages.push(message_row(&receipt.message));
                }
                self.target = Some(Target::Stream(receipt.stream_id));
            }
            Update::Wire(target, kind, mut payload) => {
                if kind == "approval_required"
                    && matches!(target, Target::Run(_))
                    && payload.get("canAllow").is_none()
                {
                    // Generic desktop summaries can be decided here; richer approval detail stays on the host.
                    let control = self.client.as_ref().is_some_and(|c| {
                        c.connection()
                            .capabilities
                            .iter()
                            .any(|grant| grant == "runs:control")
                    });
                    payload["canAllow"] = Value::Bool(
                        control
                            && payload["detailsOmitted"] != true
                            && payload.get("details").is_none_or(Value::is_null),
                    );
                }
                if kind == "approval_required" {
                    if let (Some(client), Target::Stream(id)) =
                        (self.client.clone(), target.clone())
                    {
                        self.spawn(Some(self.navigation), move || {
                            client
                                .stream_approval(&id)
                                .map(Update::ApprovalDetails)
                                .unwrap_or_else(|e| Update::Error(e.to_string(), false))
                        });
                    }
                }
                self.target = Some(target);
                apply_wire(s, &kind, &payload);
                if matches!(kind.as_str(), "done" | "cancelled" | "run.ended" | "error") {
                    // Read durable history after host settlement. Do not start another observer here.
                    if let (Some(client), Some(id)) = (self.client.clone(), s.selected_chat.clone())
                    {
                        self.spawn(Some(self.navigation), move || {
                            client
                                .chat(&id)
                                .map(Update::SettledHistory)
                                .unwrap_or_else(|e| Update::Error(e.to_string(), false))
                        });
                    }
                }
            }
            Update::SettledHistory(chat) => {
                s.messages = chat.messages.iter().map(message_row).collect();
                if let Some(row) = s.chats.iter_mut().find(|c| c.id == chat.id) {
                    row.title = chat.title;
                }
            }
            Update::StreamClosed => {}
            Update::Stopped => {
                if s.busy {
                    s.status = "Stop requested; waiting for the host…".into();
                }
            }
            Update::ApprovalDetails(value) => {
                let a = &value["approval"];
                let id = string(a, "approvalId");
                if let Some(card) = s.approvals.iter_mut().find(|card| card.id == id) {
                    card.can_allow = a["canAllow"].as_bool() == Some(true);
                    card.tool = string(a, "toolName").to_string();
                    if let Some(summary) = a["summary"].as_str() {
                        card.description = summary.to_string();
                    }
                }
            }
            Update::Approved(id) => {
                let was_pending = s.approvals.iter().any(|a| a.id == id);
                s.approvals.retain(|a| a.id != id);
                if s.busy && was_pending {
                    s.status = "Decision sent to the host".into();
                }
            }
            Update::Error(message, uncertain) => {
                s.loading = false;
                s.error = Some(message);
                s.status = if uncertain {
                    "Connection needs attention"
                } else {
                    "Could not complete request"
                }
                .into();
                for a in &mut s.approvals {
                    a.busy = false;
                }
                // Keep the Stop control for a known active run. Refresh recovers host state.
                if self.target.is_none() {
                    s.busy = false;
                }
            }
        }
    }
}
fn chat_row(c: &Chat) -> ChatRow {
    ChatRow {
        id: c.id.clone(),
        title: if c.title.is_empty() {
            "New conversation".into()
        } else {
            c.title.clone()
        },
        subtitle: String::new(),
        running: false,
    }
}
fn message_row(m: &remote::Message) -> MessageRow {
    MessageRow {
        id: m.id.clone(),
        role: m.role.clone(),
        text: m.text.clone(),
        streaming: false,
    }
}
fn string<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}
pub(crate) fn apply_wire(s: &mut UiState, kind: &str, p: &Value) {
    match kind {
        "run.started" | "status" => {
            s.busy = true;
            s.status = match string(p, "state") {
                "waiting_for_approval" => "Waiting for your approval",
                _ => "Aiden is working…",
            }
            .into();
        }
        "text_delta" => {
            s.busy = true;
            let id = "live-assistant";
            if !s.messages.iter().any(|m| m.id == id) {
                s.messages.push(MessageRow {
                    id: id.into(),
                    role: "assistant".into(),
                    text: String::new(),
                    streaming: true,
                });
            }
            if let Some(m) = s.messages.iter_mut().find(|m| m.id == id) {
                if m.text.len() + string(p, "text").len() <= 2 * 1024 * 1024 {
                    m.text.push_str(string(p, "text"));
                } else {
                    s.error = Some(
                        "This reply is too large for the preview. Open it on your Aiden host."
                            .into(),
                    );
                }
            }
        }
        "reasoning_delta" => {
            s.busy = true;
            s.status = "Thinking…".into();
        }
        "tool_started" => {
            s.busy = true;
            s.status = format!("Using {}…", string(p, "name"));
        }
        "tool_finished" => {
            s.status = "Aiden is working…".into();
        }
        "approval_required" => {
            let id = string(p, "approvalId");
            if id.is_empty() {
                return;
            }
            s.busy = true;
            s.status = "Waiting for your approval".into();
            if !s.approvals.iter().any(|a| a.id == id) {
                s.approvals.push(ApprovalRow {
                    id: id.into(),
                    tool: "Tool approval".into(),
                    description: string(p, "summary").into(),
                    detail: None,
                    busy: false,
                    can_allow: p["canAllow"].as_bool() == Some(true)
                        && p["detailsOmitted"].as_bool() != Some(true),
                });
            }
        }
        "approval_resolved" => {
            let id = string(p, "approvalId");
            s.approvals.retain(|a| a.id != id);
        }
        "question_required" => {
            s.busy = true;
            s.status = "Aiden needs an answer".into();
            s.error = Some(
                "This run has a question. Answer it on your Aiden host, or stop the run here."
                    .into(),
            );
        }
        "snapshot" => {
            if matches!(string(p, "reason"), "gap" | "reset") {
                s.busy = matches!(
                    string(p, "state"),
                    "working"
                        | "needs_approval"
                        | "needs_input"
                        | "queued"
                        | "running"
                        | "waiting_for_approval"
                        | "reconciling"
                ) || string(p, "reason") == "reset";
                s.messages.retain(|m| m.id != "live-assistant");
                s.approvals.clear();
                if let Some(approvals) = p["approvals"].as_array() {
                    for a in approvals {
                        apply_wire(s, "approval_required", a);
                    }
                }
                s.status = "Reconnected to the run".into();
                if string(p, "reason") == "gap" {
                    s.error=Some("Some earlier live updates are no longer available. Saved history is shown; open the host for full live details.".into());
                }
                if p["pendingQuestionIds"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty())
                {
                    s.error = Some(
                        "This run needs an answer on your Aiden host. You can stop it here.".into(),
                    );
                }
            }
        }
        "done" | "cancelled" | "run.ended" => {
            s.busy = false;
            s.loading = false;
            s.approvals.clear();
            for m in &mut s.messages {
                m.streaming = false;
            }
            s.status = if kind == "cancelled" || string(p, "state") == "cancelled" {
                "Stopped"
            } else if string(p, "state") == "failed" {
                "Run failed"
            } else {
                "Ready"
            }
            .into();
            if string(p, "state") == "failed" && s.error.is_none() {
                s.error = Some(
                    "The host reported that this run failed. Review the saved conversation.".into(),
                );
            }
        }
        "error" => {
            s.busy = false;
            s.loading = false;
            s.approvals.clear();
            s.error = Some(string(p, "message").to_string());
            s.status = "Run failed".into();
        }
        _ => {}
    }
}
fn clear_auth(s: &mut UiState) {
    s.auth_flow = None;
    s.set_local_auth_prompt(None);
    s.auth_url = None;
    s.auth_note.clear();
    s.local_host.operation = LocalOperation::Idle;
}
fn clear_host_context(s: &mut UiState) {
    s.connected = false;
    s.saved_connection = false;
    s.selected_workspace = None;
    s.selected_chat = None;
    s.selected_model = None;
    s.host_name.clear();
    s.workspaces.clear();
    s.chats.clear();
    s.models.clear();
    s.messages.clear();
    s.approvals.clear();
    s.busy = false;
}
fn safe_auth_url(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|u| {
        u.scheme() == "https"
            && u.host_str().is_some()
            && u.username().is_empty()
            && u.password().is_none()
    })
}
pub fn shutdown() {
    ACTIVE.with(|slot| {
        if let Some(mut controller) = slot.borrow_mut().take() {
            controller.reset_stream();
            // Startup ownership is registered before waiting for readiness, so Quit also stops a starting host.
            controller.local_launch.cancel_and_stop();
            if let Some(host) = controller.local_host.take() {
                host.stop();
            }
        }
    });
}
pub fn setup(s: &mut UiState, wake: Waker) {
    s.set_action_waker(wake.clone());
    let controller = Controller::new(wake);
    ACTIVE.with(|slot| *slot.borrow_mut() = Some(controller));
}
pub fn poll(s: &mut UiState, _time: f64, tx: &mut Tx) -> bool {
    ACTIVE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(c) = slot.as_mut() else { return false };
        let mut changed = false;
        for action in std::mem::take(&mut s.pending_actions) {
            if action == UiAction::OpenAuthUrl {
                if s.auth_flow.is_some() {
                    if let Some(url) = s.auth_url.as_deref().filter(|u| safe_auth_url(u)) {
                        if tx.open_url(url).is_err() {
                            s.local_host.error =
                                Some("Could not open the provider sign-in page.".into());
                        }
                    }
                }
                changed = true;
                continue;
            }
            c.action(s, action);
            changed = true;
        }
        // Bound one frame's work; a busy stream must not starve input.
        for _ in 0..256 {
            match c.receiver.try_recv() {
                Ok(e) => {
                    if c.receive(s, e) {
                        changed = true;
                    }
                }
                Err(_) => break,
            }
        }
        if changed {
            (c.wake)();
        }
        changed
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_native_button_wakes_the_dormant_loop_and_the_next_poll_consumes_its_action() {
        let (wake_sender, wake_receiver) = mpsc::channel();
        let wake: Waker = Arc::new(move || {
            wake_sender.send(()).unwrap();
        });
        let mut state = UiState::default();
        state.set_action_waker(wake.clone());
        state.host_mode = Some(HostMode::Remote);
        state.connected = true;
        state.selected_workspace = Some("workspace".into());
        state.selected_chat = Some("existing-chat".into());
        state.messages.push(MessageRow {
            id: "saved-message".into(),
            role: "assistant".into(),
            text: "Saved history".into(),
            streaming: false,
        });
        ACTIVE.with(|slot| *slot.borrow_mut() = Some(Controller::new(wake)));
        struct ClearController;
        impl Drop for ClearController {
            fn drop(&mut self) {
                ACTIVE.with(|slot| {
                    slot.borrow_mut().take();
                });
            }
        }
        let _clear = ClearController;
        let mut rt = rune::Runtime::new(
            state,
            crate::ui::view,
            (1200.0, 800.0),
            rune::Env::new(false, 1.0),
        );
        rt.poll = Some(poll);
        rt.frame(0.0);
        assert!(
            wake_receiver.try_recv().is_err(),
            "the idle controller should not schedule busy polling"
        );
        let (x, y) = rt.find("new-chat").expect("native New chat button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        wake_receiver
            .try_recv()
            .expect("the action must wake a sleeping native event loop without another click");
        // The wake event, rather than any additional input, drives the controller's next poll.
        rt.frame(0.0);
        assert!(rt.state.pending_actions.is_empty());
        assert!(rt.state.messages.is_empty());
        assert!(rt.state.selected_chat.is_none());
        assert_eq!(rt.state.status, "Ready");
    }

    #[test]
    fn forgetting_a_connection_preserves_the_action_waker_for_the_next_connection() {
        let (sender, receiver) = mpsc::channel();
        let wake: Waker = Arc::new(move || {
            sender.send(()).unwrap();
        });
        let mut state = UiState::default();
        state.set_action_waker(wake.clone());
        state.saved_connection = true;
        let mut controller = Controller::new(wake);
        controller.update(&mut state, Update::Forgot);
        assert!(!state.saved_connection);
        state.dispatch(UiAction::Connect);
        receiver
            .try_recv()
            .expect("Connect after forgetting must still wake the native loop");
        assert_eq!(state.pending_actions, vec![UiAction::Connect]);
    }
    #[test]
    fn streaming_text_is_appended_and_completion_settles_ui() {
        let mut s = UiState::default();
        apply_wire(&mut s, "text_delta", &json!({"text":"Hello "}));
        apply_wire(&mut s, "text_delta", &json!({"text":"世界"}));
        assert_eq!(s.messages[0].text, "Hello 世界");
        assert!(s.busy);
        apply_wire(&mut s, "done", &json!({"messageId":"m"}));
        assert!(!s.busy);
        assert!(!s.messages[0].streaming);
    }
    #[test]
    fn duplicate_approval_has_one_card_and_host_resolution_removes_it() {
        let mut s = UiState::default();
        let p = json!({"approvalId":"a1","summary":"Read files?","canAllow":false});
        apply_wire(&mut s, "approval_required", &p);
        apply_wire(&mut s, "approval_required", &p);
        assert_eq!(s.approvals.len(), 1);
        assert!(!s.approvals[0].can_allow);
        apply_wire(&mut s, "approval_resolved", &p);
        assert!(s.approvals.is_empty());
    }
    #[test]
    fn old_connection_and_navigation_results_cannot_replace_current_state() {
        let mut s = UiState::default();
        let mut c = Controller::new(Arc::new(|| {}));
        c.epoch = 4;
        c.navigation = 7;
        for (epoch, nav) in [(3, 7), (4, 6)] {
            let e = Envelope {
                epoch,
                navigation: Some(nav),
                update: Update::Error("stale".into(), false),
            };
            assert!(!c.receive(&mut s, e));
        }
        assert!(s.error.is_none());
    }
}

/// Drive the real coordinator action queue and worker results against the ephemeral
/// HTTPS fixture. This entry point never restores or writes pairing credentials.
pub fn verify_fixture(client: Client) -> Result<(), String> {
    use std::time::{Duration, Instant};
    let ledger =
        std::env::temp_dir().join(format!("aiden-rune-controller-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&ledger)
        .map_err(|_| "Could not create isolated coordinator fixture storage.")?;
    let (wake_sender, wake_receiver) = mpsc::channel();
    let wake: Waker = Arc::new(move || {
        let _ = wake_sender.send(());
    });
    let mut state = UiState::default();
    state.host_mode = Some(HostMode::Remote);
    state.set_action_waker(wake.clone());
    let deadline = Instant::now() + Duration::from_secs(15);
    let result = (|| -> Result<(), String> {
        let workspaces = client.workspaces().map_err(|e| e.to_string())?;
        let providers = client.models().map_err(|e| e.to_string())?;
        if workspaces.is_empty() || providers.iter().all(|p| p.models.is_empty()) {
            return Err("Coordinator fixture needs a workspace and configured model.".into());
        }
        let mut controller = Controller::new(wake);
        controller.ledger_directory = Some(ledger.clone());
        controller.update(&mut state, Update::Connected(client, workspaces, providers));
        ACTIVE.with(|slot| *slot.borrow_mut() = Some(controller));

        let pump =
            |state: &mut UiState, predicate: &dyn Fn(&UiState) -> bool| -> Result<(), String> {
                while !predicate(state) || !state.pending_actions.is_empty() {
                    if let Some(error) = &state.error {
                        return Err(format!("Coordinator fixture failed: {error}"));
                    }
                    let remaining = deadline
                        .checked_duration_since(Instant::now())
                        .ok_or("Coordinator fixture exceeded its deadline.")?;
                    match wake_receiver.recv_timeout(remaining.min(Duration::from_millis(100))) {
                        Ok(()) => {
                            poll(state, 0.0, &mut Tx::default());
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(_) => return Err("Coordinator fixture wake channel closed.".into()),
                    }
                }
                Ok(())
            };
        let dispatch = |state: &mut UiState, action: UiAction| -> Result<(), String> {
            // Drain old notifications so the action itself must schedule the next poll.
            while wake_receiver.try_recv().is_ok() {}
            state.dispatch(action);
            if wake_receiver.try_recv().is_err() {
                return Err("Queued UI action did not wake the coordinator.".into());
            }
            poll(state, 0.0, &mut Tx::default());
            Ok(())
        };
        let settle_callbacks = |state: &mut UiState, expected: &str| -> Result<(), String> {
            let until = Instant::now() + Duration::from_millis(350);
            while Instant::now() < until {
                if wake_receiver
                    .recv_timeout(Duration::from_millis(20))
                    .is_ok()
                {
                    poll(state, 0.0, &mut Tx::default());
                }
                if state.status != expected {
                    return Err(
                        "A late mutation acknowledgement overwrote settled coordinator state."
                            .into(),
                    );
                }
                if let Some(e) = &state.error {
                    return Err(format!("Coordinator fixture failed after settlement: {e}"));
                }
            }
            Ok(())
        };
        pump(&mut state, &|s| !s.loading && !s.chats.is_empty())?;
        dispatch(&mut state, UiAction::NewChat)?;
        if state.selected_chat.is_some() {
            return Err("New chat did not clear the selected conversation.".into());
        }
        state.draft.replace_text("Verify the native coordinator.");
        dispatch(&mut state, UiAction::Send)?;
        pump(&mut state, &|s| {
            s.messages.iter().any(|m| m.streaming && !m.text.is_empty())
        })?;
        if !state.busy || state.selected_chat.is_none() {
            return Err("Coordinator did not adopt its created chat and active reply.".into());
        }
        pump(&mut state, &|s| {
            s.approvals
                .iter()
                .any(|a| a.can_allow && !a.tool.is_empty())
        })?;
        let approval = state
            .approvals
            .iter()
            .find(|a| a.can_allow)
            .ok_or("Approval did not hydrate its remote policy.")?
            .id
            .clone();
        dispatch(
            &mut state,
            UiAction::DecideApproval {
                id: approval,
                allow: true,
            },
        )?;
        pump(&mut state, &|s| {
            !s.busy
                && s.approvals.is_empty()
                && s.messages.iter().all(|m| m.id != "live-assistant")
                && s.messages
                    .iter()
                    .any(|m| m.role == "assistant" && m.text == "Hello from the fixture.")
        })?;
        settle_callbacks(&mut state, "Ready")?;
        state
            .draft
            .replace_text("Verify cancellation through the coordinator.");
        dispatch(&mut state, UiAction::Send)?;
        pump(&mut state, &|s| {
            s.busy
                && s.messages
                    .iter()
                    .any(|m| m.streaming && m.text == "This reply is still active.")
        })?;
        dispatch(&mut state, UiAction::Stop)?;
        pump(&mut state, &|s| {
            !s.busy && s.status == "Stopped" && s.messages.iter().all(|m| m.id != "live-assistant")
        })?;
        settle_callbacks(&mut state, "Stopped")?;
        if std::fs::read_dir(&ledger)
            .map_err(|_| "Could not inspect coordinator recovery storage.")?
            .any(|entry| {
                entry.is_err()
                    || entry.is_ok_and(|entry| {
                        entry.path().extension().is_some_and(|ext| ext == "json")
                    })
            })
        {
            return Err(
                "Acknowledged fixture requests were left uncertain in recovery storage.".into(),
            );
        }
        println!(
            "Verified coordinator dispatch wake, create/send adoption, incremental reply, approval hydration and decision, active Stop, reordered acknowledgements and durable history."
        );
        Ok(())
    })();
    ACTIVE.with(|slot| {
        if let Some(c) = slot.borrow_mut().take() {
            c.cancel.store(true, Ordering::Relaxed);
        }
    });
    let cleanup = std::fs::remove_dir_all(&ledger)
        .map_err(|_| "Could not remove isolated coordinator fixture storage.".to_string());
    result.and(cleanup)
}

#[cfg(test)]
mod acknowledgement_tests {
    use super::*;
    #[test]
    fn late_stop_and_approval_acknowledgements_preserve_terminal_status() {
        let mut c = Controller::new(Arc::new(|| {}));
        let mut state = UiState::default();
        state.status = "Stopped".into();
        c.update(&mut state, Update::Stopped);
        assert_eq!(state.status, "Stopped");
        state.status = "Ready".into();
        c.update(
            &mut state,
            Update::Approved("approval_already_resolved".into()),
        );
        assert_eq!(state.status, "Ready");
        assert!(state.approvals.is_empty());
        assert!(!state.busy);
    }
}

#[cfg(test)]
mod local_auth_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn stale_auth_events_and_acknowledgements_cannot_clear_a_new_flow_or_prompt() {
        let mut c = Controller::new(Arc::new(|| {}));
        let mut s = UiState::default();
        s.auth_flow = Some(LocalAuthFlow {
            flow_id: "current".into(),
            provider_id: "provider".into(),
            auth_type: "api_key".into(),
        });
        s.set_local_auth_prompt(Some(LocalAuthPrompt {
            prompt_id: "next".into(),
            message: "Current input".into(),
            secret: true,
            options: vec![],
        }));
        s.auth_response.replace_text("not-a-real-key");
        c.local_event(
            &mut s,
            host::Event::Auth(
                "providers:auth:done".into(),
                json!({"flowId":"old","providerId":"provider","cancelled":false}),
            ),
        );
        c.update(
            &mut s,
            Update::LocalAction("auth.start|old|".into(), Err("old failure".into())),
        );
        c.update(
            &mut s,
            Update::LocalAction("auth.respond|current|previous".into(), Ok(json!({}))),
        );
        c.update(
            &mut s,
            Update::LocalAction(
                "auth.respond|current|previous".into(),
                Err("late old prompt failure".into()),
            ),
        );
        c.local_event(
            &mut s,
            host::Event::OpenUrl("https://old-provider.example/sign-in".into()),
        );
        assert!(s.auth_url.is_none());
        assert_eq!(s.auth_flow.as_ref().unwrap().flow_id, "current");
        assert_eq!(s.auth_prompt.as_ref().unwrap().prompt_id, "next");
        assert_eq!(s.auth_response.text, "not-a-real-key");
        assert!(s.local_host.error.is_none());
        c.update(
            &mut s,
            Update::LocalAction("auth.respond|current|next".into(), Ok(json!({}))),
        );
        assert!(s.auth_prompt.is_none());
        assert!(s.auth_response.text.is_empty());
    }
    #[test]
    fn startup_waits_for_an_explicit_host_choice() {
        let mut state = UiState::default();
        setup(&mut state, Arc::new(|| {}));
        ACTIVE.with(|slot| {
            let c = slot.borrow();
            let c = c.as_ref().unwrap();
            assert!(c.local_host.is_none());
            assert!(c.client.is_none());
        });
        assert_eq!(state.host_mode, None);
        assert_eq!(state.local_host.phase, LocalHostPhase::Stopped);
        assert!(!state.loading);
        shutdown();
    }
    #[test]
    fn choosing_a_different_host_clears_host_owned_context_without_starting_it() {
        let mut c = Controller::new(Arc::new(|| {}));
        let mut s = UiState::default();
        s.host_mode = Some(HostMode::Remote);
        s.connected = true;
        s.selected_workspace = Some("old-workspace".into());
        s.selected_chat = Some("old-chat".into());
        s.selected_model = Some("old-model".into());
        s.messages.push(MessageRow {
            id: "old".into(),
            role: "assistant".into(),
            text: "Other host history".into(),
            streaming: false,
        });
        c.action(&mut s, UiAction::ChooseHostMode(HostMode::Local));
        assert_eq!(s.host_mode, Some(HostMode::Local));
        assert!(!s.connected);
        assert!(
            s.selected_workspace.is_none()
                && s.selected_chat.is_none()
                && s.selected_model.is_none()
        );
        assert!(s.messages.is_empty());
        assert!(c.local_host.is_none());
    }
    #[test]
    fn refreshing_an_empty_local_host_never_restores_a_remote_pairing() {
        let mut c = Controller::new(Arc::new(|| {}));
        let mut s = UiState::default();
        s.host_mode = Some(HostMode::Local);
        s.connected = true;
        c.client = Some(
            Client::new(
                remote::Connection {
                    endpoint: "https://127.0.0.1:1/api/aiden/v1".into(),
                    instance_id: "local-fixture".into(),
                    device_id: "device_fixture".into(),
                    display_name: "Local fixture".into(),
                    server_spki_sha256: "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
                        .into(),
                    trust: remote::Trust {
                        mode: "system".into(),
                        ca_certificate_der_base64: None,
                    },
                    capabilities: vec![],
                },
                "fixture-only-token".into(),
            )
            .unwrap(),
        );
        let epoch = c.epoch;
        c.action(&mut s, UiAction::Refresh);
        assert_eq!(c.epoch, epoch, "must not enter the pairing-restore path");
        assert!(!s.loading && !s.saved_connection);
        assert_eq!(
            c.client.as_ref().unwrap().connection().instance_id,
            "local-fixture"
        );
    }
}
