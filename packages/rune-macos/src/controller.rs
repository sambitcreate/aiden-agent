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
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

thread_local! { static ACTIVE: RefCell<Option<Controller>> = const { RefCell::new(None) }; }
#[path = "controller_desktop.rs"]
mod desktop;
#[path = "controller_history.rs"]
mod history;
#[path = "managed_question_fixture.rs"]
mod managed_question_fixture;
#[path = "managed_setup_fixture.rs"]
mod managed_setup_fixture;
#[path = "controller_onboarding.rs"]
mod onboarding;

pub fn verify_managed_setup_fixture(path: &str) -> Result<(), String> {
    managed_setup_fixture::run(path)
}
pub fn verify_managed_question_fixture(client: Client, workspace_id: String) -> Result<(), String> {
    managed_question_fixture::run(client, &workspace_id)
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Stream(String),
    Run(String),
}
// UI bindings are ephemeral. Durable response identity excludes these generations.
#[derive(Clone, Debug, PartialEq, Eq)]
enum QuestionSnapshot {
    Stream(remote::StreamQuestion),
    Run(remote::RunQuestionSnapshot),
}
impl QuestionSnapshot {
    fn prompt_id(&self) -> &str {
        match self {
            Self::Stream(q) => &q.prompt_id,
            Self::Run(q) => &q.question.prompt_id,
        }
    }
    fn questions(&self) -> &[remote::Question] {
        match self {
            Self::Stream(q) => &q.questions,
            Self::Run(q) => &q.question.questions,
        }
    }
    fn target(&self) -> Target {
        match self {
            Self::Stream(q) => Target::Stream(q.stream_id.clone()),
            Self::Run(q) => Target::Run(q.run_id.clone()),
        }
    }
    fn expires_at(&self) -> Option<String> {
        match self {
            Self::Stream(q) => Some(q.expires_at.clone()),
            Self::Run(q) => q.question.expires_at.clone(),
        }
    }
}
#[derive(Clone)]
struct QuestionBinding {
    token: String,
    epoch: u64,
    navigation: u64,
    chat: String,
    client: Client,
    snapshot: QuestionSnapshot,
}
impl QuestionBinding {
    fn durable_target(&self) -> idempotency::ResponseTarget<'_> {
        idempotency::ResponseTarget {
            chat_id: &self.chat,
            target: match &self.snapshot {
                QuestionSnapshot::Stream(q) => idempotency::ResponseTargetId::Stream(&q.stream_id),
                QuestionSnapshot::Run(q) => idempotency::ResponseTargetId::Run(&q.run_id),
            },
            interaction: idempotency::ResponseInteraction::Question(self.snapshot.prompt_id()),
        }
    }
}
#[derive(Clone)]
struct QuestionAttempt {
    token: String,
    binding: QuestionBinding,
    response: remote::QuestionResponse,
}
// Convert each typed intent explicitly, then apply the transport's shared grammar.
fn question_response(
    answers: Vec<QuestionAnswer>,
    cancelled: bool,
    questions: &[remote::Question],
) -> Result<remote::QuestionResponse, String> {
    if cancelled && !answers.is_empty() {
        return Err("A cancelled question cannot include answers.".into());
    }
    let answers = answers
        .into_iter()
        .map(|a| match a {
            QuestionAnswer::Option {
                question_index,
                answer,
            } => remote::QuestionAnswer::Option {
                question_index,
                answer,
            },
            QuestionAnswer::Multi {
                question_index,
                selected,
            } => remote::QuestionAnswer::Multi {
                question_index,
                selected,
            },
            QuestionAnswer::Custom {
                question_index,
                answer,
            } => remote::QuestionAnswer::Custom {
                question_index,
                answer,
            },
        })
        .collect();
    let response = remote::QuestionResponse { cancelled, answers };
    remote::parse_question_response(
        serde_json::to_value(response).map_err(|_| "Invalid question answer.")?,
        questions,
    )
    .map_err(|e| e.to_string())
}
fn perform_question(
    attempt: &QuestionAttempt,
    directory: Option<&std::path::Path>,
) -> Result<(), String> {
    let binding = &attempt.binding;
    let owner = binding.client.connection();
    let target = binding.durable_target();
    let intent = serde_json::to_value(&attempt.response).map_err(|_| "Invalid question answer.")?;
    let key = idempotency::retain_response_in(owner, &target, &intent, directory)
        .map_err(|e| e.to_string())?;
    // Only these typed methods validate a definite, matching host receipt. Every
    // transport, malformed-receipt and admission error retains the original guard.
    match &binding.snapshot {
        QuestionSnapshot::Stream(q) => {
            binding
                .client
                .respond_question(
                    &q.stream_id,
                    &binding.chat,
                    &q.prompt_id,
                    q,
                    &attempt.response,
                    &key,
                )
                .map_err(|e| e.to_string())?;
        }
        QuestionSnapshot::Run(q) => {
            binding
                .client
                .respond_run_question(&q.run_id, &q.question.prompt_id, q, &attempt.response, &key)
                .map_err(|e| e.to_string())?;
        }
    }
    idempotency::complete_response_in(owner, &target, &intent, &key, directory)
        .map_err(|e| e.to_string())
}
enum Update {
    LocalStarted(host::Host, Client, Vec<Workspace>, Vec<Provider>),
    LocalFailed(String),
    LocalStopped,
    LocalEvent(host::Event),
    LocalStatus(Value),
    LocalAction(String, Result<Value, String>),
    LocalCatalog(u64, Result<(Vec<Workspace>, Vec<Provider>), String>),
    SetupResult(u64, Result<Value, String>),
    Connected(Client, Vec<Workspace>, Vec<Provider>),
    Empty,
    Chats(Vec<Chat>),
    History(Chat),
    HistoryRefresh(u64, Target, bool, Result<Chat, String>),
    ObservationClosed(Result<(), String>),
    Created(Chat),
    Sent(remote::TurnReceipt, String),
    Wire(Target, String, Value),
    StreamClosed,
    QuestionRead(
        u64,
        Target,
        String,
        Result<Option<remote::StreamQuestion>, String>,
    ),
    QuestionRecovery(
        u64,
        QuestionBinding,
        Result<Option<idempotency::ResponseRecovery>, String>,
    ),
    QuestionResult(QuestionAttempt, Result<(), String>),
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
    local_catalog_generation: u64,
    local_status_generation: u64,
    cancel: Arc<AtomicBool>,
    target: Option<Target>,
    models: Vec<(String, String, String)>,
    // Verification injects an ephemeral ledger; product requests use the private profile.
    ledger_directory: Option<std::path::PathBuf>,
    create_intent: String,
    // Internal fixture switch; production still requires actual device grants.
    question_ui_enabled: bool,
    question_generation: u64,
    question: Option<QuestionBinding>,
    question_attempt: Option<String>,
    question_admission: bool,
    question_stopped: Option<Target>,
    question_focus_binding: Option<String>,
    history_generation: u64,
    history_baseline: HashSet<String>,
    run_ended: bool,
    live_reasoning: String,
    live_timeline: Option<Value>,
    terminal_message_id: Option<String>,
    setup: onboarding::SetupState,
    desktop: desktop::DesktopState,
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
            local_catalog_generation: 0,
            local_status_generation: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            target: None,
            models: vec![],
            ledger_directory: None,
            create_intent: String::new(),
            question_ui_enabled: true,
            question_generation: 0,
            question: None,
            question_attempt: None,
            question_admission: false,
            question_stopped: None,
            question_focus_binding: None,
            history_generation: 0,
            history_baseline: HashSet::new(),
            run_ended: false,
            live_reasoning: String::new(),
            live_timeline: None,
            terminal_message_id: None,
            setup: onboarding::SetupState::default(),
            desktop: desktop::DesktopState::default(),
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
        self.clear_workspace_metadata();
        self.desktop.creation = None;
        self.desktop.resume_navigation = None;
        self.reset_setup(s);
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
        self.reset_setup(s);
        self.desktop.creation = None;
        self.desktop.resume_navigation = None;
        self.clear_workspace_metadata();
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
    fn request_local_status(&mut self) {
        let Some(host) = self.local_host.clone() else {
            return;
        };
        self.local_status_generation += 1;
        let tag = format!("status|{}", self.local_status_generation);
        self.spawn(None, move || {
            Update::LocalAction(tag, host.request("status", serde_json::json!({})))
        });
    }
    fn refresh_local(&mut self) {
        self.request_local_status();
        self.local_catalog_generation += 1;
        let generation = self.local_catalog_generation;
        if let Some(client) = self.client.clone() {
            self.spawn(None, move || {
                Update::LocalCatalog(
                    generation,
                    match (client.workspaces(), client.models()) {
                        (Ok(workspaces), Ok(models)) => Ok((workspaces, models)),
                        _ => Err("Could not refresh Aiden. Try Refresh again.".into()),
                    },
                )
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
            .map(|w| self.workspace_row(s, w))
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
        if self.adopt_created_workspace(s) {
            return;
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
                self.clear_workspace_metadata();
                self.desktop.creation = None;
                self.desktop.resume_navigation = None;
                self.reset_setup(s);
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
                if self.setup_auth_event(s, &channel, &value) {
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
    fn clear_question(&mut self, s: &mut UiState) {
        self.question_generation += 1;
        self.question = None;
        self.question_attempt = None;
        self.question_admission = false;
        self.question_focus_binding = None;
        s.pending_question = None;
    }
    fn stop_question(&mut self, s: &mut UiState, target: &Target) {
        self.clear_question(s);
        self.question_stopped = Some(target.clone());
    }
    fn question_authorized(&self, target: &Target) -> bool {
        self.question_ui_enabled
            && self.client.as_ref().is_some_and(|c| {
                let grants = &c.connection().capabilities;
                grants.iter().any(|g| g == "questions:respond")
                    && (!matches!(target, Target::Run(_))
                        || grants.iter().any(|g| g == "runs:control"))
            })
    }
    fn owns_question(&self, s: &UiState, binding: &QuestionBinding) -> bool {
        self.question_authorized(&binding.snapshot.target())
            && binding.epoch == self.epoch
            && binding.navigation == self.navigation
            && s.selected_chat.as_deref() == Some(&binding.chat)
            && self.target.as_ref() == Some(&binding.snapshot.target())
            && self
                .question
                .as_ref()
                .is_some_and(|q| q.token == binding.token)
            && self.client.as_ref().is_some_and(|c| {
                let current = c.connection();
                let original = binding.client.connection();
                current.instance_id == original.instance_id
                    && current.device_id == original.device_id
                    && current.endpoint == original.endpoint
                    && current.server_spki_sha256 == original.server_spki_sha256
            })
            && s.pending_question
                .as_ref()
                .is_some_and(|q| q.prompt().binding == binding.token)
    }
    fn present_question(&mut self, s: &mut UiState, snapshot: QuestionSnapshot) {
        let target = snapshot.target();
        if !self.question_authorized(&target)
            || self.target.as_ref() != Some(&target)
            || self.question_stopped.as_ref() == Some(&target)
        {
            return;
        }
        let (Some(client), Some(chat)) = (self.client.clone(), s.selected_chat.clone()) else {
            return;
        };
        let binding = if let Some(current) = self
            .question
            .as_ref()
            .filter(|q| q.snapshot == snapshot && self.owns_question(s, q))
        {
            // A replay cannot clear a draft, active attempt or local uncertainty.
            if self.question_attempt.is_some() {
                return;
            }
            let binding = current.clone();
            if let Some(q) = &mut s.pending_question {
                if q.display == QuestionDisplayState::Ready {
                    q.display = QuestionDisplayState::Loading;
                }
            }
            binding
        } else {
            self.clear_question(s);
            let binding = QuestionBinding {
                token: key(),
                epoch: self.epoch,
                navigation: self.navigation,
                chat,
                client,
                snapshot,
            };
            let prompt = QuestionPrompt {
                binding: binding.token.clone(),
                prompt_id: binding.snapshot.prompt_id().into(),
                expires_at: binding.snapshot.expires_at(),
                questions: binding
                    .snapshot
                    .questions()
                    .iter()
                    .map(|q| QuestionSpec {
                        header: q.header.clone(),
                        question: q.question.clone(),
                        multi_select: q.multi_select,
                        options: q
                            .options
                            .iter()
                            .map(|o| QuestionOption {
                                label: o.label.clone(),
                                description: o.description.clone(),
                            })
                            .collect(),
                    })
                    .collect(),
            };
            if let Err(error) = s.set_pending_question(Some(prompt), QuestionDisplayState::Loading)
            {
                s.error = Some(error);
                return;
            }
            self.question = Some(binding.clone());
            s.error = None;
            binding
        };
        // Hydration never allocates a response key or enables a response before
        // checking the original authority/target's durable unresolved presence.
        self.question_admission = false;
        self.question_generation += 1;
        let generation = self.question_generation;
        let directory = self.ledger_directory.clone();
        self.spawn(Some(self.navigation), move || {
            let result = idempotency::unresolved_response_in(
                binding.client.connection(),
                &binding.durable_target(),
                directory.as_deref(),
            )
            .map_err(|e| e.to_string());
            Update::QuestionRecovery(generation, binding, result)
        });
    }
    fn focus_ready_question(&mut self, s: &UiState, tx: &mut Tx) -> bool {
        if !s.conversation_interactive() {
            // Visibility is ephemeral. Keep the Ready binding, answers and authority intact.
            self.question_focus_binding = None;
            return false;
        }
        let Some(binding) = self.question.as_ref() else {
            return false;
        };
        if !self.question_admission
            || !self.owns_question(s, binding)
            || !s
                .pending_question
                .as_ref()
                .is_some_and(|q| q.display == QuestionDisplayState::Ready)
            || self.question_focus_binding.as_deref() == Some(&binding.token)
        {
            return false;
        }
        // Poll cannot inspect Runtime focus through Tx::focused(). Resolve this
        // one-shot request against the committed tree, preserving a valid search,
        // sidebar or editor owner and recovering only absent/removed focus.
        tx.focus_if_unfocused("question-options");
        self.question_focus_binding = Some(binding.token.clone());
        true
    }
    fn read_question(&mut self, s: &UiState, target: Target) {
        if !self.question_authorized(&target) || self.question_stopped.as_ref() == Some(&target) {
            return;
        }
        let (Some(client), Some(chat), Target::Stream(stream)) =
            (self.client.clone(), s.selected_chat.clone(), target.clone())
        else {
            return;
        };
        self.question_generation += 1;
        let generation = self.question_generation;
        self.spawn(Some(self.navigation), move || {
            Update::QuestionRead(
                generation,
                target,
                chat.clone(),
                client
                    .stream_question(&stream, &chat)
                    .map_err(|e| e.to_string()),
            )
        });
    }
    fn submit_question(
        &mut self,
        s: &mut UiState,
        binding: String,
        prompt: String,
        cancelled: bool,
        answers: Vec<QuestionAnswer>,
    ) {
        let Some(current) = self.question.clone() else {
            return;
        };
        if current.token != binding
            || current.snapshot.prompt_id() != prompt
            || !self.owns_question(s, &current)
            || self.question_attempt.is_some()
            || !self.question_admission
        {
            return;
        }
        let response = match question_response(answers, cancelled, current.snapshot.questions()) {
            Ok(response) => response,
            Err(error) => {
                s.error = Some(error);
                return;
            }
        };
        let attempt = QuestionAttempt {
            token: key(),
            binding: current,
            response,
        };
        self.question_attempt = Some(attempt.token.clone());
        self.question_admission = false;
        if let Some(q) = &mut s.pending_question {
            q.display = QuestionDisplayState::Loading;
        }
        let directory = self.ledger_directory.clone();
        self.spawn(Some(self.navigation), move || {
            let result = perform_question(&attempt, directory.as_deref());
            Update::QuestionResult(attempt, result)
        });
    }
    fn question_wire(&mut self, s: &mut UiState, target: &Target, kind: &str, payload: &Value) {
        if !self.question_ui_enabled {
            return;
        }
        if matches!(kind, "done" | "cancelled" | "run.ended" | "error") {
            self.clear_question(s);
            self.question_stopped = Some(target.clone());
        } else if kind == "question_resolved" {
            // Invalidate in-flight reads even when no card has arrived yet.
            self.question_generation += 1;
            if self.question.as_ref().is_some_and(|q| {
                q.snapshot.target() == *target
                    && q.snapshot.prompt_id() == string(payload, "promptId")
            }) {
                self.clear_question(s);
            }
        } else if kind == "question_required" {
            if !self.question_authorized(target) {
                self.clear_question(s);
                return;
            }
            s.error = None;
            match target {
                Target::Stream(_) => self.read_question(s, target.clone()),
                Target::Run(run) => match remote::parse_run_question(payload.clone(), run) {
                    Ok(q) => self.present_question(s, QuestionSnapshot::Run(q)),
                    Err(e) => {
                        self.clear_question(s);
                        s.error = Some(e.to_string());
                    }
                },
            }
        } else if kind == "snapshot" && matches!(string(payload, "reason"), "gap" | "reset") {
            match target {
                Target::Stream(_) => self.read_question(s, target.clone()),
                Target::Run(run) => {
                    let pending = payload["questions"]
                        .as_array()
                        .filter(|items| items.len() <= 1);
                    match pending {
                        Some(items) if items.is_empty() => self.clear_question(s),
                        Some(items) => match remote::parse_run_question(items[0].clone(), run) {
                            Ok(q)
                                if payload["pendingQuestionIds"].as_array().is_some_and(
                                    |ids| {
                                        ids.iter()
                                            .any(|id| id.as_str() == Some(&q.question.prompt_id))
                                    },
                                ) =>
                            {
                                self.present_question(s, QuestionSnapshot::Run(q))
                            }
                            _ => self.clear_question(s),
                        },
                        None => self.clear_question(s),
                    }
                }
            }
        }
    }
    fn reset_stream(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.target = None;
        self.history_generation += 1;
        self.history_baseline.clear();
        self.run_ended = false;
        self.live_reasoning.clear();
        self.live_timeline = None;
        self.terminal_message_id = None;
    }
    fn navigate(&mut self, s: &mut UiState) {
        self.navigation += 1;
        self.reset_stream();
        self.clear_question(s);
        self.question_stopped = None;
        s.question_recaps.clear();
        s.busy = false;
        s.run_state_pending = false;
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
        if !s.workspaces.iter().any(|w| w.id == workspace) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.navigate(s);
        s.selected_workspace = Some(workspace.clone());
        self.remember_workspace(s, &workspace);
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
        s.run_state_pending = true;
        s.status = "Loading conversation…".into();
        self.spawn(Some(self.navigation), move || match client.chat(&chat) {
            Ok(chat) => Update::History(chat),
            Err(e) => Update::Error(e.to_string(), false),
        });
    }
    fn observe(&mut self, chat: String) -> bool {
        let Some(client) = self.client.clone() else {
            return false;
        };
        if !client
            .connection()
            .capabilities
            .iter()
            .any(|c| c == "runs:observe" || c == "runs:control")
        {
            return false;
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
                    Ok(()) => Update::ObservationClosed(Ok(())),
                    Err(e) => Update::ObservationClosed(Err(format!(
                        "{} Refresh to reconnect; no message was resent.",
                        e
                    ))),
                };
                report(&sender, &wake, epoch, Some(navigation), update);
            }
        });
        true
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
        self.history_baseline = s
            .messages
            .iter()
            .filter(|m| m.role == "assistant")
            .map(|m| m.id.clone())
            .collect();
        self.clear_question(s);
        self.question_stopped = None;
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
    fn start_provider_auth(&self, s: &mut UiState, provider_id: String, auth_type: String) {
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
        self.local_request(
            "auth.start",
            serde_json::json!({"flowId":flow_id,"providerId":provider_id,"authType":auth_type}),
        );
    }
    fn respond_provider_auth(&self, s: &mut UiState) {
        let (Some(flow), Some(prompt)) = (&s.auth_flow, &s.auth_prompt) else {
            return;
        };
        if s.auth_response.text.len() > 8192 {
            return;
        }
        self.local_request("auth.respond", serde_json::json!({"flowId":flow.flow_id,"providerId":flow.provider_id,"authType":flow.auth_type,"promptId":prompt.prompt_id,"value":s.auth_response.text}));
    }
    fn action(&mut self, s: &mut UiState, action: UiAction) {
        if s.onboarding.is_some()
            && matches!(
                action,
                UiAction::ConnectLocalProvider { .. }
                    | UiAction::RespondLocalAuth
                    | UiAction::CancelLocalAuth
                    | UiAction::OpenAuthUrl
                    | UiAction::Send
                    | UiAction::NewChat
                    | UiAction::Refresh
                    | UiAction::SelectChat(_)
                    | UiAction::SelectWorkspace(_)
                    | UiAction::SelectModel(_)
                    | UiAction::AddLocalWorkspace
                    | UiAction::SubmitQuestion { .. }
                    | UiAction::DecideApproval { .. }
                    | UiAction::Stop
            )
        {
            return;
        }
        match action {
            UiAction::Onboarding { binding, intent } => self.onboarding_action(s, binding, intent),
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
                self.clear_workspace_metadata();
                self.desktop.creation = None;
                self.desktop.resume_navigation = None;
                self.navigate(s);
                self.client = None;
                clear_host_context(s);
                clear_auth(s);
                s.connected = false;
                s.loading = false;
                self.reset_setup(s);
                s.host_mode = Some(mode);
                if mode == HostMode::Remote {
                    self.connect(s, true);
                }
            }
            UiAction::StartLocalHost => self.start_local(s),
            UiAction::StopLocalHost => self.stop_local(s),
            UiAction::RefreshLocalHost => self.refresh_local(),
            UiAction::AddLocalWorkspace => self.create_workspace(s),
            UiAction::ConnectLocalProvider {
                provider_id,
                auth_type,
            } => self.start_provider_auth(s, provider_id, auth_type),
            UiAction::RespondLocalAuth => self.respond_provider_auth(s),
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
                if self.run_ended && s.messages.iter().any(|m| m.id == "live-assistant") {
                    if let Some(target) = self.target.clone() {
                        s.loading = true;
                        self.refresh_history(s, target, true);
                        return;
                    }
                }
                if self.question_ui_enabled
                    && matches!(self.target, Some(Target::Stream(_)))
                    && self.question.is_some()
                {
                    self.read_question(s, self.target.clone().unwrap());
                    return;
                }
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
            UiAction::SelectWorkspace(id) => {
                self.desktop.resume_navigation = None;
                self.load_chats(s, id);
            }
            UiAction::SelectChat(id) => {
                self.desktop.resume_navigation = None;
                self.load_chat(s, id);
            }
            UiAction::NewChat => {
                self.desktop.resume_navigation = None;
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
            UiAction::SubmitQuestion {
                binding,
                prompt_id,
                cancelled,
                answers,
            } => self.submit_question(s, binding, prompt_id, cancelled, answers),
            UiAction::Stop => {
                let (Some(client), Some(target)) = (self.client.clone(), self.target.clone())
                else {
                    s.error = Some(
                        "Refresh this conversation to find the active run before stopping it."
                            .into(),
                    );
                    return;
                };
                self.stop_question(s, &target);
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
                self.desktop.restoring = s.desktop_mode;
                s.local_host.phase = LocalHostPhase::Ready;
                s.local_host.owned = true;
                s.local_host.status = "Aiden is running on this Mac".into();
                s.local_host.error = None;
                self.update(s, Update::Connected(client, workspaces, providers));
                self.request_local_status();
                self.read_setup(s);
            }
            Update::LocalFailed(message) => {
                self.clear_workspace_metadata();
                self.desktop.creation = None;
                self.desktop.resume_navigation = None;
                self.reset_setup(s);
                s.local_host.phase = LocalHostPhase::Failed;
                s.local_host.owned = false;
                s.local_host.error = Some(message);
                s.loading = false;
                s.connected = false;
            }
            Update::LocalStopped => {
                self.reset_setup(s);
                s.local_host.phase = LocalHostPhase::Stopped;
                s.local_host.owned = false;
                s.local_host.status = "Stopped. Your work is saved on this Mac.".into();
                s.local_host.operation = LocalOperation::Idle;
            }
            Update::LocalEvent(event) => self.local_event(s, event),
            Update::LocalStatus(value) => {
                self.adopt_private_workspace_paths(s, &value);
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
            Update::LocalCatalog(generation, result) => {
                if generation != self.local_catalog_generation {
                    return;
                }
                match result {
                    Ok((workspaces, providers)) => self.adopt_catalog(s, workspaces, providers),
                    Err(error) => s.local_host.error = Some(error),
                }
            }
            Update::SetupResult(generation, result) => self.adopt_setup(s, generation, result),
            Update::LocalAction(method, result) => {
                if self.setup_local_action(s, &method, &result) {
                    return;
                }
                let mut parts = method.split('|');
                let action = parts.next().unwrap_or("");
                let owner = parts.next();
                let prompt_id = parts.next();
                if action == "status"
                    && owner.and_then(|n| n.parse::<u64>().ok())
                        != Some(self.local_status_generation)
                {
                    return;
                }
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
                        if action == "workspace.add" {
                            self.desktop.creation = None;
                        }
                        if method.starts_with("auth.") {
                            clear_auth(s);
                        }
                        s.local_host.operation = LocalOperation::Idle;
                        s.local_host.error = Some(error);
                    }
                    Ok(value) => match action {
                        "status" => self.update(s, Update::LocalStatus(value)),
                        "workspace.add" => self.workspace_created(s, value),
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
                    .map(|w| self.workspace_row(s, w))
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
                self.open_initial_workspace(s);
            }
            Update::Empty => {
                s.saved_connection = false;
                s.loading = false;
                s.status = "Ready to connect".into();
            }
            Update::Forgot => {
                self.client = None;
                self.clear_workspace_metadata();
                let desktop_mode = s.desktop_mode;
                *s = UiState::default();
                s.set_action_waker(self.wake.clone());
                if desktop_mode {
                    s.desktop_mode = true;
                    s.host_mode = Some(HostMode::Local);
                    s.dispatch(UiAction::StartLocalHost);
                }
            }
            Update::Chats(chats) => {
                s.loading = false;
                s.chats = chats.iter().map(chat_row).collect();
                s.status = "Ready".into();
                if self.desktop.resume_navigation.take() == Some(self.navigation) {
                    if let Some(chat) = chats
                        .iter()
                        .find(|chat| Some(&chat.workspace_id) == s.selected_workspace.as_ref())
                    {
                        self.load_chat(s, chat.id.clone());
                    }
                }
            }
            Update::History(chat) => {
                s.loading = false;
                s.busy = false;
                if !self.history_matches(s, &chat) {
                    s.error = Some("The host returned a different conversation.".into());
                    s.run_state_pending = true;
                    return;
                }
                self.history_baseline = chat
                    .messages
                    .iter()
                    .filter(|m| m.role == "assistant")
                    .map(|m| m.id.clone())
                    .collect();
                apply_saved_history(s, &chat);
                s.status = "Ready".into();
                if let (Some(p), Some(m)) = (&chat.provider_id, &chat.model_id) {
                    let id = format!("{p}\0{m}");
                    if self.models.iter().any(|(key, _, _)| key == &id) {
                        s.selected_model = Some(id);
                    }
                }
                let id = chat.id.clone();
                s.selected_chat = Some(id.clone());
                s.run_state_pending = self.observe(id);
                if s.run_state_pending {
                    s.status = "Checking active work…".into();
                }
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
                if self.run_ended || self.target.as_ref().is_some_and(|owner| owner != &target) {
                    return;
                }
                if matches!(target, Target::Run(_))
                    && payload.get("chatId").is_some()
                    && payload["chatId"].as_str() != s.selected_chat.as_deref()
                {
                    return;
                }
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
                if self
                    .question
                    .as_ref()
                    .is_some_and(|q| q.snapshot.target() != target)
                {
                    self.clear_question(s);
                }
                self.target = Some(target.clone());
                s.run_state_pending = false;
                self.retain_checkpoint(&kind, &payload);
                apply_wire(s, &kind, &payload);
                self.question_wire(s, &target, &kind, &payload);
                if matches!(kind.as_str(), "done" | "cancelled" | "run.ended" | "error") {
                    self.run_ended = true;
                    self.refresh_history(s, target, true);
                } else if kind == "snapshot"
                    && matches!(string(&payload, "reason"), "gap" | "reset")
                {
                    self.refresh_history(s, target, false);
                }
            }
            Update::HistoryRefresh(generation, target, terminal, result) => {
                self.adopt_history(s, generation, target, terminal, result);
            }
            Update::ObservationClosed(result) => {
                self.observation_closed(s, result);
            }
            Update::QuestionRead(generation, target, chat, result) => {
                if generation != self.question_generation
                    || self.target.as_ref() != Some(&target)
                    || s.selected_chat.as_deref() != Some(&chat)
                    || !self.question_authorized(&target)
                {
                    return;
                }
                match result {
                    Ok(Some(q)) => self.present_question(s, QuestionSnapshot::Stream(q)),
                    Ok(None) => self.clear_question(s),
                    Err(error) => {
                        // A failed read supplies no authoritative replacement or
                        // settlement. Preserve the current binding and all drafts.
                        self.question_admission = false;
                        if let Some(q) = &mut s.pending_question {
                            q.display = QuestionDisplayState::Unknown;
                        }
                        s.error = Some(error);
                    }
                }
            }
            Update::QuestionRecovery(generation, binding, result) => {
                if generation != self.question_generation
                    || !self.owns_question(s, &binding)
                    || self.question_attempt.is_some()
                {
                    return;
                }
                let Some(question) = &mut s.pending_question else {
                    return;
                };
                match result {
                    Ok(None) if question.display != QuestionDisplayState::Unknown => {
                        question.display = QuestionDisplayState::Ready;
                        self.question_admission = true;
                        s.error = None;
                    }
                    Ok(None) => {} // A read cannot resolve an in-memory unknown attempt.
                    Ok(Some(recovery)) => {
                        question.display = QuestionDisplayState::Unknown;
                        self.question_admission = false;
                        s.error = Some(if recovery.original_device_matches {
                            "A previous response still has an unknown outcome. Refresh authoritative state; no answer was resent."
                        } else {
                            "A response from an earlier connection still has an unknown outcome. Return to its original connection and review authoritative state; no answer was resent."
                        }.into());
                    }
                    Err(error) => {
                        question.display = QuestionDisplayState::Unknown;
                        self.question_admission = false;
                        s.error = Some(format!(
                            "{error} Response recovery could not be checked; answering remains disabled."
                        ));
                    }
                }
            }
            Update::QuestionResult(attempt, result) => {
                if !self.owns_question(s, &attempt.binding)
                    || self.question_attempt.as_deref() != Some(&attempt.token)
                {
                    return;
                }
                match result {
                    Ok(()) => self.clear_question(s),
                    Err(error) => {
                        // Keep the attempt adopted and immutable. Refresh is read-only;
                        // this UI offers no automatic retry or changed-intent submission.
                        if let Some(q) = &mut s.pending_question {
                            q.display = QuestionDisplayState::Unknown;
                        }
                        s.error = Some(format!(
                            "{error} Refresh authoritative state; no answer was resent."
                        ));
                    }
                }
            }
            Update::StreamClosed => {
                if !self.run_ended {
                    s.run_state_pending = true;
                    s.error = Some("Live updates ended before settlement. Refresh to check active work; no message was resent.".into());
                }
            }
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
fn saved_question_rows(chat: &remote::Chat) -> Result<Vec<QuestionRecapRow>, String> {
    let mut rows = vec![];
    for message in &chat.messages {
        for remote::SettledQuestionRecap { id, recap } in remote::settled_question_recaps(message)?
        {
            let outcome = match recap.outcome {
                remote::RecapOutcome::Answered => QuestionRecapOutcome::Answered,
                remote::RecapOutcome::Dismissed => QuestionRecapOutcome::Dismissed,
                remote::RecapOutcome::Expired => QuestionRecapOutcome::Expired,
            };
            let mut items = vec![];
            for item in recap.items {
                let answer = match item.kind {
                    remote::RecapAnswerKind::Option => QuestionRecapAnswer::Option(
                        item.answers
                            .into_iter()
                            .next()
                            .ok_or("Missing saved option answer.")?,
                    ),
                    remote::RecapAnswerKind::Multi => QuestionRecapAnswer::Multi(item.answers),
                    remote::RecapAnswerKind::Custom => QuestionRecapAnswer::Custom(
                        item.answers
                            .into_iter()
                            .next()
                            .ok_or("Missing saved custom answer.")?,
                    ),
                    remote::RecapAnswerKind::Skipped => QuestionRecapAnswer::Skipped,
                };
                items.push(QuestionRecapItem {
                    question: item.question,
                    header: item.header,
                    answer,
                });
            }
            rows.push(QuestionRecapRow {
                id,
                after_message_id: message.id.clone(),
                recap: QuestionRecap { outcome, items },
            });
        }
    }
    Ok(rows)
}
fn apply_saved_history(s: &mut UiState, chat: &remote::Chat) {
    s.messages = chat.messages.iter().map(message_row).collect();
    if saved_question_rows(chat)
        .and_then(|rows| s.set_question_recaps(rows))
        .is_err()
    {
        // Never retain another snapshot's cards after a malformed replacement.
        s.question_recaps.clear();
        s.error = Some("Some saved question details could not be shown.".into());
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
                if let Some(text) = p.get("replyText").and_then(Value::as_str) {
                    if !text.is_empty() {
                        s.messages.push(MessageRow {
                            id: "live-assistant".into(),
                            role: "assistant".into(),
                            text: text.into(),
                            streaming: true,
                        });
                    }
                    s.error = None;
                } else if string(p, "reason") == "gap" {
                    s.error = Some("Some earlier live updates are unavailable. Refreshing saved history; new updates will continue.".into());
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
    s.question_recaps.clear();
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
pub fn question_ui_enabled() -> bool {
    ACTIVE.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|c| c.question_ui_enabled)
    })
}
pub fn setup(s: &mut UiState, wake: Waker) {
    s.set_action_waker(wake.clone());
    let mut controller = Controller::new(wake);
    controller.desktop.session_path = host::profile().ok().map(|p| p.join("desktop-session.json"));
    s.desktop_mode = true;
    s.host_mode = Some(HostMode::Local);
    ACTIVE.with(|slot| *slot.borrow_mut() = Some(controller));
    s.dispatch(UiAction::StartLocalHost);
}
pub fn poll(s: &mut UiState, _time: f64, tx: &mut Tx) -> bool {
    ACTIVE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(c) = slot.as_mut() else { return false };
        let mut changed = false;
        for action in std::mem::take(&mut s.pending_actions) {
            if let Some(url) = c.onboarding_open_url(s, &action) {
                if tx.open_url(&url).is_err() {
                    if let Some(p) = &mut s.onboarding {
                        p.snapshot.error = Some("Could not open the provider sign-in page.".into());
                    }
                }
                changed = true;
                continue;
            }
            if action == UiAction::OpenAuthUrl {
                if s.onboarding.is_some() {
                    continue;
                }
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
        changed |= c.focus_ready_question(s, tx);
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
        wake_receiver
            .try_recv()
            .expect("the initial committed visibility schedules one follow-up poll");
        assert!(
            wake_receiver.try_recv().is_err(),
            "one mount cannot schedule repeated wakeups"
        );
        rt.frame(0.0);
        assert!(
            wake_receiver.try_recv().is_err(),
            "the stable idle controller should not schedule busy polling"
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
        controller.question_ui_enabled = true;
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
            s.pending_question
                .as_ref()
                .is_some_and(|q| q.display == QuestionDisplayState::Ready)
        })?;
        let prompt = state
            .pending_question
            .as_ref()
            .ok_or("Question was not presented.")?
            .prompt()
            .clone();
        if prompt.questions[0].options[0].label != "Brief (Recommended)" {
            return Err("Question lost its raw recommended label.".into());
        }
        dispatch(
            &mut state,
            UiAction::SubmitQuestion {
                binding: prompt.binding,
                prompt_id: prompt.prompt_id,
                cancelled: false,
                answers: vec![QuestionAnswer::Option {
                    question_index: 0,
                    answer: "Brief (Recommended)".into(),
                }],
            },
        )?;
        pump(&mut state, &|s| {
            !s.busy
                && s.pending_question.is_none()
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
        let response_directory = ledger.join("responses");
        if std::fs::read_dir(response_directory)
            .map_err(|_| "Could not inspect response recovery storage.")?
            .any(|entry| {
                entry.is_err()
                    || entry.is_ok_and(|e| e.path().extension().is_some_and(|ext| ext == "json"))
            })
        {
            return Err("A definite question receipt was left unresolved.".into());
        }
        println!(
            "Verified coordinator dispatch wake, create/send adoption, incremental reply, approval and native raw-label question intent, definite receipt, active Stop, reordered acknowledgements and durable history."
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
    fn desktop_launch_queues_local_start_without_reading_remote_credentials_or_starting_a_turn() {
        let mut state = UiState::default();
        setup(&mut state, Arc::new(|| {}));
        ACTIVE.with(|slot| {
            let c = slot.borrow();
            let c = c.as_ref().unwrap();
            assert!(c.local_host.is_none());
            assert!(c.client.is_none());
        });
        assert_eq!(state.host_mode, Some(HostMode::Local));
        assert!(state.desktop_mode);
        assert_eq!(state.pending_actions, vec![UiAction::StartLocalHost]);
        assert!(state.messages.is_empty() && state.draft.text.is_empty());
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

#[cfg(test)]
mod question_controller_tests {
    use super::*;
    use serde_json::json;

    fn client(instance: &str, grants: &[&str]) -> Client {
        Client::new(
            remote::Connection {
                endpoint: "https://localhost:1/api/aiden/v1".into(),
                instance_id: instance.into(),
                device_id: "device_fixture".into(),
                display_name: "Fixture".into(),
                server_spki_sha256: "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
                trust: remote::Trust {
                    mode: "system".into(),
                    ca_certificate_der_base64: None,
                },
                capabilities: grants.iter().map(|s| s.to_string()).collect(),
            },
            "fixture-only-token".into(),
        )
        .unwrap()
    }
    fn snapshot(label: &str) -> QuestionSnapshot {
        QuestionSnapshot::Run(remote::parse_run_question(json!({
            "promptId":"question_fixture", "toolCallId":"call_fixture", "questions":[
                {"header":"Report","question":"Which report?","multiSelect":false,"options":[
                    {"label":label,"description":"A brief report"},{"label":"Full","description":"Full report"}]},
                {"header":"Include","question":"What should it include?","multiSelect":true,"options":[
                    {"label":"Costs","description":"Cost estimate"},{"label":"Risks","description":"Risk estimate"}]},
                {"header":"Other","question":"Any other details?","multiSelect":false,"options":[
                    {"label":"Yes","description":"Add details"},{"label":"No","description":"No details"}]}
            ]}), "run_fixture").unwrap())
    }
    fn ready() -> (Controller, UiState, TestStorage) {
        let mut c = Controller::new(Arc::new(|| {}));
        c.question_ui_enabled = true;
        let storage = TestStorage(directory());
        c.ledger_directory = Some(storage.0.clone());
        c.client = Some(client(
            "instance_fixture",
            &["questions:respond", "runs:control"],
        ));
        c.target = Some(Target::Run("run_fixture".into()));
        let mut s = UiState::default();
        s.selected_chat = Some("chat_fixture".into());
        present(&mut c, &mut s, snapshot("Brief (Recommended)"));
        (c, s, storage)
    }
    fn attempt(c: &mut Controller) -> QuestionAttempt {
        let a = QuestionAttempt {
            token: key(),
            binding: c.question.clone().unwrap(),
            response: remote::QuestionResponse {
                cancelled: false,
                answers: vec![],
            },
        };
        c.question_attempt = Some(a.token.clone());
        a
    }
    fn directory() -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("rune-question-test-{}", key()));
        std::fs::create_dir(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        path
    }
    struct TestStorage(std::path::PathBuf);
    impl Drop for TestStorage {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn present(c: &mut Controller, s: &mut UiState, snapshot: QuestionSnapshot) {
        c.present_question(s, snapshot);
        // New hydration blocks the card while its worker checks guard presence.
        // The baseline implementation returns Ready synchronously, which keeps
        // the RED oracle on the visible policy rather than a missing callback.
        while s
            .pending_question
            .as_ref()
            .is_some_and(|q| q.display == QuestionDisplayState::Loading)
            && c.question_attempt.is_none()
        {
            let envelope = c
                .receiver
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("Question hydration worker finished");
            c.receive(s, envelope);
        }
    }
    #[test]
    fn unresolved_guard_rehydrates_unknown_after_navigation_and_new_controller() {
        let (mut c, mut s, storage) = ready();
        let a = attempt(&mut c);
        let intent = serde_json::to_value(&a.response).unwrap();
        let owner = a.binding.client.clone();
        let request = idempotency::retain_response_in(
            owner.connection(),
            &a.binding.durable_target(),
            &intent,
            Some(&storage.0),
        )
        .unwrap();
        c.update(
            &mut s,
            Update::QuestionResult(a, Err("lost acknowledgement".into())),
        );
        c.navigate(&mut s); // Refresh uses this navigation fence before replaying run SSE.
        c.target = Some(Target::Run("run_fixture".into()));
        present(&mut c, &mut s, snapshot("Brief (Recommended)"));
        assert_eq!(
            s.pending_question.as_ref().unwrap().display,
            QuestionDisplayState::Unknown
        );
        let before = s.pending_actions.len();
        let prompt = s.pending_question.as_ref().unwrap().prompt().clone();
        s.dispatch(UiAction::SubmitQuestion {
            binding: prompt.binding,
            prompt_id: prompt.prompt_id,
            cancelled: true,
            answers: vec![],
        });
        assert_eq!(
            s.pending_actions.len(),
            before,
            "Refresh must not offer a second response intent"
        );
        let mut relaunched = Controller::new(Arc::new(|| {}));
        relaunched.question_ui_enabled = true;
        relaunched.client = Some(owner);
        relaunched.target = Some(Target::Run("run_fixture".into()));
        relaunched.ledger_directory = Some(storage.0.clone());
        let mut fresh = UiState::default();
        fresh.selected_chat = Some("chat_fixture".into());
        present(&mut relaunched, &mut fresh, snapshot("Brief (Recommended)"));
        assert_eq!(
            fresh.pending_question.as_ref().unwrap().display,
            QuestionDisplayState::Unknown
        );
        let original = c.question.as_ref().unwrap();
        assert_eq!(
            idempotency::retain_response_in(
                original.client.connection(),
                &original.durable_target(),
                &intent,
                Some(&storage.0)
            )
            .unwrap(),
            request
        );
    }
    #[test]
    fn hydration_query_error_cannot_enable_mutation() {
        let (mut c, mut s, storage) = ready();
        c.clear_question(&mut s);
        std::fs::write(storage.0.join("responses"), b"unsafe response location").unwrap();
        present(&mut c, &mut s, snapshot("Brief (Recommended)"));
        assert_eq!(
            s.pending_question.as_ref().unwrap().display,
            QuestionDisplayState::Unknown
        );
        assert!(s.error.is_some());
        let prompt = s.pending_question.as_ref().unwrap().prompt().clone();
        s.dispatch(UiAction::SubmitQuestion {
            binding: prompt.binding,
            prompt_id: prompt.prompt_id,
            cancelled: true,
            answers: vec![],
        });
        assert!(s.pending_actions.is_empty());
    }
    #[test]
    fn missing_guard_hydrates_ready_without_creating_recovery_storage() {
        let (c, s, storage) = ready();
        assert_eq!(
            s.pending_question.as_ref().unwrap().display,
            QuestionDisplayState::Ready
        );
        assert!(!storage.0.join("responses").exists());
        assert!(c.question_attempt.is_none());
    }
    #[test]
    fn stream_unknown_read_failure_keeps_binding_and_custom_draft() {
        let (mut c, mut s, _storage) = ready();
        c.clear_question(&mut s);
        c.target = Some(Target::Stream("stream_fixture".into()));
        let stream = remote::parse_stream_question(json!({"question":{
            "promptId":"question_fixture","streamId":"stream_fixture","chatId":"chat_fixture","toolCallId":"call_fixture",
            "expiresAt":"2026-11-06T12:00:00Z","questions":snapshot("Brief").questions()
        }}), "stream_fixture", "chat_fixture").unwrap().unwrap();
        present(&mut c, &mut s, QuestionSnapshot::Stream(stream));
        s.host_mode = Some(HostMode::Remote);
        s.connected = true;
        s.selected_workspace = Some("workspace_fixture".into());
        let mut rt = rune::Runtime::new(
            s,
            crate::ui::view,
            (1200.0, 800.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let (x, y) = rt
            .find("question-custom")
            .expect("Question custom answer editor");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.key(rune::KeyEvent {
            key: rune::Key::Text("Keep 日本語 draft".into()),
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        let answers = rt.state.pending_question.as_ref().unwrap().answers();
        assert!(
            matches!(&answers[0], QuestionAnswer::Custom{ answer, .. } if answer == "Keep 日本語 draft")
        );
        let a = attempt(&mut c);
        c.update(
            &mut rt.state,
            Update::QuestionResult(a.clone(), Err("lost acknowledgement".into())),
        );
        let generation = c.question_generation;
        c.update(
            &mut rt.state,
            Update::QuestionRead(
                generation,
                a.binding.snapshot.target(),
                "chat_fixture".into(),
                Err("temporary read failure".into()),
            ),
        );
        let current = rt
            .state
            .pending_question
            .as_ref()
            .expect("Unknown prompt and drafts survive a failed read");
        assert_eq!(current.prompt().binding, a.binding.token);
        assert_eq!(current.display, QuestionDisplayState::Unknown);
        assert_eq!(current.answers(), answers);
    }
    #[test]
    fn maps_raw_options_multi_unicode_custom_skips_and_cancellation() {
        let q = snapshot("Brief (Recommended)");
        let response = question_response(
            vec![
                QuestionAnswer::Option {
                    question_index: 0,
                    answer: "Brief (Recommended)".into(),
                },
                QuestionAnswer::Multi {
                    question_index: 1,
                    selected: vec!["Risks".into(), "Costs".into()],
                },
                QuestionAnswer::Custom {
                    question_index: 2,
                    answer: "  日本語 🦀\nline two  ".into(),
                },
            ],
            false,
            q.questions(),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(response).unwrap(),
            json!({"cancelled":false,"answers":[
            {"questionIndex":0,"kind":"option","answer":"Brief (Recommended)"},
            {"questionIndex":1,"kind":"multi","selected":["Risks","Costs"]},
            {"questionIndex":2,"kind":"custom","answer":"日本語 🦀\nline two"}]})
        );
        let skipped = question_response(
            vec![QuestionAnswer::Custom {
                question_index: 2,
                answer: "答え".into(),
            }],
            false,
            q.questions(),
        )
        .unwrap();
        assert_eq!(skipped.answers.len(), 1);
        assert_eq!(skipped.answers[0].question_index(), 2);
        assert_eq!(
            serde_json::to_value(question_response(vec![], true, q.questions()).unwrap()).unwrap(),
            json!({"cancelled":true,"answers":[]})
        );
        assert!(
            question_response(
                vec![QuestionAnswer::Option {
                    question_index: 0,
                    answer: "Brief".into()
                }],
                false,
                q.questions()
            )
            .is_err()
        );
        assert!(
            question_response(
                vec![QuestionAnswer::Custom {
                    question_index: 0,
                    answer: "text".into()
                }],
                true,
                q.questions()
            )
            .is_err()
        );
    }
    fn focus_runtime(c: Controller, mut s: UiState) -> rune::Runtime<UiState> {
        s.host_mode = Some(HostMode::Remote);
        s.connected = true;
        s.selected_workspace = Some("workspace_fixture".into());
        ACTIVE.with(|slot| *slot.borrow_mut() = Some(c));
        let mut rt = rune::Runtime::new(
            s,
            crate::ui::view,
            (1200.0, 800.0),
            rune::Env::new(false, 1.0),
        );
        rt.poll = Some(poll);
        rt.frame(0.0); // Mount the view and publish its presentation metadata.
        rt
    }
    struct ClearFocusController;
    impl Drop for ClearFocusController {
        fn drop(&mut self) {
            ACTIVE.with(|slot| {
                slot.borrow_mut().take();
            });
        }
    }
    fn focused_control(rt: &rune::Runtime<UiState>) -> Option<String> {
        let focused: Vec<_> = rt.elements().into_iter().filter(|e| e.focused).collect();
        assert!(focused.len() <= 1, "keyboard focus has one owner");
        let key = focused.into_iter().next().and_then(|e| e.key);
        let tree = rt.accessibility_tree();
        let ax = tree
            .nodes
            .iter()
            .find(|(id, _)| *id == tree.focus)
            .and_then(|(_, node)| node.author_id().map(str::to_owned));
        assert_eq!(ax, key, "keyboard and accessibility focus must agree");
        key
    }
    #[test]
    fn question_focus_cold_mount_does_not_select_or_submit() {
        let (mut c, mut s, _storage) = ready();
        present(&mut c, &mut s, snapshot("Brief"));
        let _clear = ClearFocusController;
        let mut rt = focus_runtime(c, s);
        rt.frame(0.0);
        assert_eq!(focused_control(&rt).as_deref(), Some("question-option-0"));
        assert!(
            rt.state
                .pending_question
                .as_ref()
                .unwrap()
                .answers()
                .is_empty()
        );
        assert!(rt.state.pending_actions.is_empty());
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(
            rt.state.pending_question.as_ref().unwrap().answers(),
            vec![QuestionAnswer::Option {
                question_index: 0,
                answer: "Brief".into()
            }]
        );
        assert!(
            rt.state.pending_actions.is_empty(),
            "choosing an option cannot submit the questionnaire"
        );
    }
    #[test]
    fn question_focus_waits_for_admission_and_refresh_preserves_search() {
        let (mut c, mut s, _storage) = ready();
        let starting_answers = s.pending_question.as_ref().unwrap().answers();
        c.question_admission = false;
        s.pending_question.as_mut().unwrap().display = QuestionDisplayState::Loading;
        let _clear = ClearFocusController;
        let mut rt = focus_runtime(c, s);
        rt.frame(0.0);
        assert_eq!(focused_control(&rt), None);
        ACTIVE.with(|slot| slot.borrow_mut().as_mut().unwrap().question_admission = true);
        rt.update(|s, _| {
            s.pending_question.as_mut().unwrap().display = QuestionDisplayState::Ready
        });
        rt.frame(0.0);
        assert_eq!(focused_control(&rt).as_deref(), Some("question-option-0"));
        let (x, y) = rt.find("chat-search").expect("native sidebar search");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        let focused_search = focused_control(&rt).expect("search has focus");
        assert_ne!(focused_search, "question-option-0");
        ACTIVE.with(|slot| {
            present(
                slot.borrow_mut().as_mut().unwrap(),
                &mut rt.state,
                snapshot("Brief (Recommended)"),
            )
        });
        rt.frame(0.0);
        assert_eq!(
            focused_control(&rt),
            Some(focused_search),
            "identical replay cannot steal search focus"
        );
        assert_eq!(
            rt.state.pending_question.as_ref().unwrap().answers(),
            starting_answers
        );
    }
    #[test]
    fn question_focus_replacement_recovers_from_removed_custom_editor() {
        let (c, s, _storage) = ready();
        let _clear = ClearFocusController;
        let mut rt = focus_runtime(c, s);
        rt.frame(0.0);
        let (x, y) = rt.find("question-custom").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        let old_focus = focused_control(&rt).unwrap();
        assert_ne!(old_focus, "question-option-0");
        ACTIVE.with(|slot| {
            present(
                slot.borrow_mut().as_mut().unwrap(),
                &mut rt.state,
                snapshot("A different question"),
            )
        });
        rt.frame(0.0);
        assert_eq!(focused_control(&rt).as_deref(), Some("question-option-0"));
        assert!(
            rt.state
                .pending_question
                .as_ref()
                .unwrap()
                .answers()
                .is_empty()
        );
        assert!(rt.state.pending_actions.is_empty());
    }
    fn visibility_runtime() -> (rune::Runtime<UiState>, TestStorage) {
        let (mut c, mut s, storage) = ready();
        let question = remote::parse_run_question(
            json!({
            "promptId":"visibility_question", "toolCallId":"visibility_call", "questions":[
                {"header":"Route","question":"Which route?","multiSelect":false,"options":[
                    {"label":"Safe (Recommended)","description":"Preserve data"},
                    {"label":"Fast","description":"Finish sooner"}]}
            ]}),
            "run_fixture",
        )
        .unwrap();
        present(&mut c, &mut s, QuestionSnapshot::Run(question));
        let mut rt = focus_runtime(c, s);
        rt.on_key = Some(crate::on_key);
        rt.frame(0.0);
        rt.frame(0.0);
        (rt, storage)
    }
    fn visibility_click(rt: &mut rune::Runtime<UiState>, key: &str) {
        rt.update(|_, tx| {
            tx.scroll_into_view(key);
            tx.settle();
        });
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.frame(0.0);
    }
    fn visibility_blank(rt: &mut rune::Runtime<UiState>) {
        rt.pointer_down(1190.0, 790.0);
        rt.pointer_up(1190.0, 790.0);
        rt.frame(0.0);
        assert_eq!(focused_control(rt), None, "blank window space clears focus");
    }
    fn assert_hidden_question_keys(rt: &mut rune::Runtime<UiState>) {
        assert!(rt.find("question-options").is_none());
        rt.poll = None; // Observe the actual window hook's intent before worker consumption.
        visibility_blank(rt);
        let before = rt.state.pending_question.as_ref().unwrap().answers();
        for (key, mods) in [
            (
                rune::Key::Enter,
                rune::Mods {
                    cmd: true,
                    ..Default::default()
                },
            ),
            (rune::Key::Escape, rune::Mods::default()),
            (rune::Key::Text("2".into()), rune::Mods::default()),
            (rune::Key::Enter, rune::Mods::default()),
        ] {
            rt.key(rune::KeyEvent { key, mods });
            rt.frame(0.0);
            assert!(
                rt.state.pending_actions.is_empty(),
                "a hidden question cannot publish an intent"
            );
            assert_eq!(
                rt.state.pending_question.as_ref().unwrap().answers(),
                before,
                "a hidden question cannot change its answers"
            );
            assert_eq!(
                rt.state.pending_question.as_ref().unwrap().display,
                QuestionDisplayState::Ready
            );
        }
        rt.poll = Some(poll);
    }
    fn show_visibility_local_chat(rt: &mut rune::Runtime<UiState>) {
        rt.update(|s, _| {
            s.host_mode = Some(HostMode::Local);
            s.local_host.phase = LocalHostPhase::Ready;
            s.workspaces = vec![crate::ui::WorkspaceRow {
                id: "workspace_fixture".into(),
                ..Default::default()
            }];
            s.models = vec![crate::ui::ModelRow {
                id: "model_fixture".into(),
                ..Default::default()
            }];
            s.selected_model = Some("model_fixture".into());
            assert!(s.show_local_conversations());
        });
        rt.frame(0.0);
    }
    #[test]
    fn question_visibility_host_settings_blocks_hidden_keys_and_refocuses_same_binding() {
        let _clear = ClearFocusController;
        let (mut rt, _storage) = visibility_runtime();
        show_visibility_local_chat(&mut rt);
        let before = rt.state.pending_question.as_ref().unwrap().answers();
        let binding = rt
            .state
            .pending_question
            .as_ref()
            .unwrap()
            .prompt()
            .binding
            .clone();
        visibility_click(&mut rt, "host-settings");
        assert_hidden_question_keys(&mut rt);
        visibility_click(&mut rt, "open-local-conversations");
        assert_eq!(
            rt.state.pending_question.as_ref().unwrap().prompt().binding,
            binding
        );
        assert_eq!(
            rt.state.pending_question.as_ref().unwrap().answers(),
            before
        );
        // The back button is removed, so the original Ready binding must recover focus.
        assert!(
            rt.find("question-options").is_some(),
            "returned conversation mounts the question"
        );
        assert_eq!(focused_control(&rt).as_deref(), Some("question-option-0"));
        assert!(rt.state.pending_actions.is_empty());
    }
    #[test]
    fn question_visibility_compact_navigation_blocks_keys_then_wide_resize_recovers() {
        let _clear = ClearFocusController;
        let (mut rt, _storage) = visibility_runtime();
        rt.set_viewport((680.0, 560.0), 1.0);
        rt.frame(0.0);
        visibility_click(&mut rt, "show-conversations");
        assert!(rt.find("close-conversations").is_some());
        // Clear focus through the actual blank compact navigation background.
        rt.poll = None;
        rt.pointer_down(670.0, 550.0);
        rt.pointer_up(670.0, 550.0);
        rt.frame(0.0);
        assert_eq!(focused_control(&rt), None);
        let before = rt.state.pending_question.as_ref().unwrap().answers();
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods {
                cmd: true,
                ..Default::default()
            },
        });
        rt.frame(0.0);
        assert!(
            rt.state.pending_actions.is_empty(),
            "compact navigation cannot answer its hidden question"
        );
        assert_eq!(
            rt.state.pending_question.as_ref().unwrap().answers(),
            before
        );
        rt.poll = Some(poll);
        rt.set_viewport((1200.0, 800.0), 1.0);
        rt.frame(0.0);
        rt.frame(0.0);
        assert!(rt.find("close-conversations").is_none());
        assert!(
            rt.find("question-options").is_some(),
            "wide layout shows chat even while the narrow flag remains set"
        );
        assert_eq!(focused_control(&rt).as_deref(), Some("question-option-0"));
        assert_eq!(
            rt.state.pending_question.as_ref().unwrap().answers(),
            before
        );
        rt.poll = None;
        visibility_blank(&mut rt);
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods {
                cmd: true,
                ..Default::default()
            },
        });
        rt.frame(0.0);
        assert!(
            matches!(rt.state.pending_actions.as_slice(), [UiAction::SubmitQuestion { answers, .. }] if answers == &before),
            "the visible window fallback preserves the recommended answer and explicit submit"
        );
    }
    #[test]
    fn question_visibility_ready_arriving_in_settings_defers_focus_until_conversation_returns() {
        let _clear = ClearFocusController;
        let (mut rt, _storage) = visibility_runtime();
        show_visibility_local_chat(&mut rt);
        visibility_click(&mut rt, "host-settings");
        ACTIVE.with(|slot| {
            present(
                slot.borrow_mut().as_mut().unwrap(),
                &mut rt.state,
                snapshot("New report"),
            )
        });
        rt.invalidate();
        rt.frame(0.0);
        rt.frame(0.0);
        assert!(rt.find("question-options").is_none());
        visibility_click(&mut rt, "open-local-conversations");
        assert_eq!(focused_control(&rt).as_deref(), Some("question-option-0"));
        assert!(
            rt.state
                .pending_question
                .as_ref()
                .unwrap()
                .answers()
                .is_empty()
        );
        assert!(rt.state.pending_actions.is_empty());
    }
    #[test]
    fn question_visibility_workspace_popover_owns_keys_and_focus() {
        let _clear = ClearFocusController;
        let (mut rt, _storage) = visibility_runtime();
        show_visibility_local_chat(&mut rt);
        visibility_click(&mut rt, "workspace-trigger");
        assert!(rt.find("workspace-content").is_some());
        let before = rt.state.pending_question.as_ref().unwrap().answers();
        rt.poll = None;
        rt.update(|_, tx| tx.blur());
        rt.frame(0.0);
        assert_ne!(focused_control(&rt).as_deref(), Some("question-option-0"));
        assert!(!rt.state.conversation_interactive());
        // Modal restoration normally supplies focus. Also exercise the real window
        // callback with Runtime's unfocused non-key transaction, so the fallback
        // remains safe if an overlay has temporarily lost its focus owner.
        rt.update(|s, tx| {
            assert!(tx.focused().is_none());
            assert!(!crate::on_key(
                s,
                &rune::KeyEvent {
                    key: rune::Key::Enter,
                    mods: rune::Mods {
                        cmd: true,
                        ..Default::default()
                    },
                },
                tx
            ));
        });
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods {
                cmd: true,
                ..Default::default()
            },
        });
        rt.frame(0.0);
        assert!(
            rt.state.pending_actions.is_empty(),
            "an unfocused popover cannot answer the question behind it"
        );
        assert_eq!(
            rt.state.pending_question.as_ref().unwrap().answers(),
            before
        );
        rt.poll = Some(poll);
        rt.frame(0.0);
        assert_ne!(focused_control(&rt).as_deref(), Some("question-option-0"));
        rt.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        rt.frame(0.0);
        assert!(rt.find("workspace-content").is_none());
        assert_eq!(
            focused_control(&rt).as_deref(),
            Some("workspace-trigger"),
            "closing a picker preserves its native focus return"
        );
        assert_eq!(
            rt.state.pending_question.as_ref().unwrap().answers(),
            before
        );
        assert!(rt.state.pending_actions.is_empty());
    }
    fn saved_recap_chat() -> remote::Chat {
        serde_json::from_value(json!({"id":"chat_fixture","workspaceId":"workspace_fixture","title":"Saved","revision":"1",
            "messages":[{"id":"message_fixture","role":"assistant","text":"Saved reply","timeline":{
                "version":3,"generationId":"generation_fixture","status":"completed","startedAt":0,"finishedAt":1,
                "steps":[{"id":"tool-1","order":0,"kind":"tool","toolCallId":"call-1","toolName":"ask_user_question",
                    "label":"Ask","status":"completed","startedAt":0,"updatedAt":1,"finishedAt":1,
                    "questionnaire":{"version":1,"outcome":"answered","items":[{
                        "question":"Choose a route.","header":"Route","kind":"option","answers":["Safe"]
                    }]}}]
            }}]})).unwrap()
    }
    #[test]
    fn saved_question_recaps_replace_replay_preserve_unknown_and_clear_on_navigation() {
        let (mut c, mut s, _storage) = ready();
        s.pending_question.as_mut().unwrap().display = QuestionDisplayState::Unknown;
        let answers = s.pending_question.as_ref().unwrap().answers();
        let mut chat = saved_recap_chat();
        let mut second = chat.messages[0].clone();
        second.id = "second_message".into();
        chat.messages.push(second);
        apply_saved_history(&mut s, &chat);
        apply_saved_history(&mut s, &chat);
        assert_eq!(s.question_recaps.len(), 2, "replay replaces, never appends");
        assert_ne!(s.question_recaps[0].id, s.question_recaps[1].id);
        assert_eq!(s.question_recaps[0].after_message_id, "message_fixture");
        assert_eq!(s.question_recaps[1].after_message_id, "second_message");
        assert_eq!(
            s.question_recaps[0].recap.items[0].answer,
            QuestionRecapAnswer::Option("Safe".into())
        );
        assert_eq!(
            s.pending_question.as_ref().unwrap().display,
            QuestionDisplayState::Unknown
        );
        assert_eq!(s.pending_question.as_ref().unwrap().answers(), answers);
        assert!(s.pending_actions.is_empty());
        chat.messages.pop();
        apply_saved_history(&mut s, &chat);
        assert_eq!(
            s.question_recaps.len(),
            1,
            "removed history drops its cards"
        );
        c.navigate(&mut s);
        assert!(s.question_recaps.is_empty());
        apply_saved_history(&mut s, &chat);
        clear_host_context(&mut s);
        assert!(
            s.question_recaps.is_empty(),
            "host replacement cannot retain another host's recaps"
        );
    }
    #[test]
    fn malformed_saved_question_replacement_keeps_text_and_discards_stale_cards() {
        let mut s = UiState::default();
        let mut chat = saved_recap_chat();
        apply_saved_history(&mut s, &chat);
        assert_eq!(s.question_recaps.len(), 1);
        chat.messages[0].timeline.as_mut().unwrap()["steps"][0]["status"] = json!("running");
        apply_saved_history(&mut s, &chat);
        assert!(s.question_recaps.is_empty());
        assert_eq!(s.messages.len(), 1);
        assert_eq!(s.messages[0].text, "Saved reply");
        assert_eq!(
            s.error.as_deref(),
            Some("Some saved question details could not be shown.")
        );
        assert!(s.pending_actions.is_empty());
    }
    #[test]
    fn internal_gate_and_actual_grants_fail_closed() {
        let (mut c, mut s, _storage) = ready();
        c.clear_question(&mut s);
        c.question_ui_enabled = false;
        present(&mut c, &mut s, snapshot("Brief"));
        assert!(s.pending_question.is_none());
        c.question_ui_enabled = true;
        for grants in [vec!["runs:control"], vec!["questions:respond"], vec![]] {
            c.client = Some(client("instance_fixture", &grants));
            present(&mut c, &mut s, snapshot("Brief"));
            assert!(s.pending_question.is_none());
        }
    }
    #[test]
    fn foreign_or_replaced_binding_and_late_ack_cannot_unlock_replacement() {
        let (mut c, mut s, _storage) = ready();
        let old = attempt(&mut c);
        c.submit_question(
            &mut s,
            "foreign".into(),
            "question_fixture".into(),
            true,
            vec![],
        );
        assert_eq!(c.question_attempt.as_deref(), Some(old.token.as_str()));
        present(&mut c, &mut s, snapshot("Brief (Recommended)"));
        assert_eq!(
            c.question.as_ref().unwrap().token,
            old.binding.token,
            "identical replay keeps draft ownership"
        );
        present(&mut c, &mut s, snapshot("Different"));
        let replacement = attempt(&mut c);
        s.pending_question.as_mut().unwrap().display = QuestionDisplayState::Loading;
        c.submit_question(
            &mut s,
            old.binding.token.clone(),
            "question_fixture".into(),
            true,
            vec![],
        );
        c.update(&mut s, Update::QuestionResult(old.clone(), Ok(())));
        c.update(
            &mut s,
            Update::QuestionResult(old, Err("lost acknowledgement".into())),
        );
        assert_eq!(
            c.question_attempt.as_deref(),
            Some(replacement.token.as_str())
        );
        assert_eq!(
            s.pending_question.as_ref().unwrap().display,
            QuestionDisplayState::Loading
        );
        assert!(s.error.is_none());
        // The per-attempt token also fences a superseded callback under the same UI binding.
        let newest = attempt(&mut c);
        c.update(&mut s, Update::QuestionResult(replacement, Ok(())));
        assert_eq!(c.question_attempt.as_deref(), Some(newest.token.as_str()));
        assert_eq!(
            s.pending_question.as_ref().unwrap().display,
            QuestionDisplayState::Loading
        );
    }
    #[test]
    fn http_receipt_first_then_sse_settlement_does_not_revive_or_claim_a_later_error() {
        let (mut c, mut s, _storage) = ready();
        let a = attempt(&mut c);
        c.update(&mut s, Update::QuestionResult(a.clone(), Ok(())));
        assert!(s.pending_question.is_none());
        c.question_wire(
            &mut s,
            &a.binding.snapshot.target(),
            "question_resolved",
            &json!({"promptId":"question_fixture"}),
        );
        c.update(&mut s, Update::QuestionResult(a, Err("stale error".into())));
        assert!(s.pending_question.is_none());
        assert!(s.error.is_none());
    }
    #[test]
    fn navigation_and_host_switch_reusing_ids_drop_old_results() {
        let (mut c, mut s, _storage) = ready();
        let old = attempt(&mut c);
        c.navigate(&mut s);
        c.target = Some(Target::Run("run_fixture".into()));
        present(&mut c, &mut s, snapshot("Brief (Recommended)"));
        let nav_binding = c.question.as_ref().unwrap().token.clone();
        assert!(!c.receive(
            &mut s,
            Envelope {
                epoch: old.binding.epoch,
                navigation: Some(old.binding.navigation),
                update: Update::QuestionResult(old, Ok(()))
            }
        ));
        assert_eq!(c.question.as_ref().unwrap().token, nav_binding);
        let old = attempt(&mut c);
        c.action(&mut s, UiAction::ChooseHostMode(HostMode::Local));
        c.client = Some(client("other_host", &["runs:control", "questions:respond"]));
        s.selected_chat = Some("chat_fixture".into());
        c.target = Some(Target::Run("run_fixture".into()));
        present(&mut c, &mut s, snapshot("Brief (Recommended)"));
        let fresh = c.question.as_ref().unwrap().token.clone();
        c.update(&mut s, Update::QuestionResult(old, Ok(())));
        assert_eq!(c.question.as_ref().unwrap().token, fresh);
    }
    #[test]
    fn authoritative_settlement_removes_presentation_but_unknown_receipt_survives_reopen() {
        let (mut c, mut s, _storage) = ready();
        let a = attempt(&mut c);
        let dir = directory();
        let intent = serde_json::to_value(&a.response).unwrap();
        let request = idempotency::retain_response_in(
            a.binding.client.connection(),
            &a.binding.durable_target(),
            &intent,
            Some(&dir),
        )
        .unwrap();
        c.question_wire(
            &mut s,
            &a.binding.snapshot.target(),
            "question_resolved",
            &json!({"promptId":"question_fixture","outcome":"answered"}),
        );
        c.update(
            &mut s,
            Update::QuestionResult(a.clone(), Err("connection lost".into())),
        );
        assert!(s.pending_question.is_none());
        assert!(s.error.is_none());
        drop(c);
        assert_eq!(
            idempotency::retain_response_in(
                a.binding.client.connection(),
                &a.binding.durable_target(),
                &intent,
                Some(&dir)
            )
            .unwrap(),
            request
        );
        assert!(
            idempotency::retain_response_in(
                a.binding.client.connection(),
                &a.binding.durable_target(),
                &json!({"cancelled":true,"answers":[]}),
                Some(&dir)
            )
            .is_err()
        );
        // A definite late receipt may retire the original guard after its UI is gone.
        idempotency::complete_response_in(
            a.binding.client.connection(),
            &a.binding.durable_target(),
            &intent,
            &request,
            Some(&dir),
        )
        .unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn stop_and_terminal_invalidate_reads_without_old_question_revival() {
        let (mut c, mut s, _storage) = ready();
        let a = attempt(&mut c);
        let generation = c.question_generation;
        c.stop_question(&mut s, &a.binding.snapshot.target());
        assert!(s.pending_question.is_none());
        c.update(
            &mut s,
            Update::QuestionResult(a.clone(), Err("lost receipt".into())),
        );
        c.question_wire(
            &mut s,
            &a.binding.snapshot.target(),
            "question_required",
            &serde_json::to_value(match &a.binding.snapshot {
                QuestionSnapshot::Run(q) => &q.question,
                _ => unreachable!(),
            })
            .unwrap(),
        );
        c.update(
            &mut s,
            Update::QuestionRead(
                generation,
                Target::Stream("old".into()),
                "chat_fixture".into(),
                Ok(None),
            ),
        );
        assert!(s.pending_question.is_none());
        assert!(s.error.is_none());
        c.question_wire(
            &mut s,
            &a.binding.snapshot.target(),
            "run.ended",
            &json!({"state":"cancelled"}),
        );
        c.update(&mut s, Update::QuestionResult(a, Ok(())));
        assert!(s.pending_question.is_none());
    }
    #[test]
    fn stale_get_cannot_restore_after_authoritative_settlement() {
        let (mut c, mut s, _storage) = ready();
        let stream = remote::parse_stream_question(json!({"question":{
            "promptId":"question_fixture","streamId":"stream_fixture","chatId":"chat_fixture","toolCallId":"call_fixture",
            "expiresAt":"2026-11-06T12:00:00Z","questions":snapshot("Brief").questions()
        }}), "stream_fixture", "chat_fixture").unwrap().unwrap();
        c.target = Some(Target::Stream("stream_fixture".into()));
        c.clear_question(&mut s);
        let generation = c.question_generation;
        c.question_wire(
            &mut s,
            &Target::Stream("stream_fixture".into()),
            "question_resolved",
            &json!({"promptId":"question_fixture"}),
        );
        c.update(
            &mut s,
            Update::QuestionRead(
                generation,
                Target::Stream("stream_fixture".into()),
                "chat_fixture".into(),
                Ok(Some(stream)),
            ),
        );
        assert!(s.pending_question.is_none());
    }
    #[test]
    fn malformed_and_lost_https_receipts_keep_original_guard_and_unknown_ui() {
        use base64::Engine;
        use sha2::{Digest, Sha256};
        use std::io::{Read, Write};
        for receipt in [
            Some(
                r#"{"runId":"run_fixture","promptId":"foreign","outcome":"answered","resolvedAt":"2026-11-06T12:00:00Z"}"#,
            ),
            None,
        ] {
            let certified = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
            let der = certified.cert.der().to_vec();
            let (_, certificate) = x509_parser::parse_x509_certificate(&der).unwrap();
            let pin = format!(
                "sha256/{}",
                base64::engine::general_purpose::STANDARD
                    .encode(Sha256::digest(certificate.tbs_certificate.subject_pki.raw))
            );
            let config = rustls::ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![rustls::pki_types::CertificateDer::from(der.clone())],
                rustls::pki_types::PrivatePkcs8KeyDer::from(certified.signing_key.serialize_der())
                    .into(),
            )
            .unwrap();
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let (mut c, mut s, _storage) = ready();
            let mut connection = c.client.as_ref().unwrap().connection().clone();
            connection.endpoint = format!(
                "https://localhost:{}/api/aiden/v1",
                listener.local_addr().unwrap().port()
            );
            connection.server_spki_sha256 = pin;
            connection.trust = remote::Trust {
                mode: "private-ca".into(),
                ca_certificate_der_base64: Some(
                    base64::engine::general_purpose::STANDARD.encode(der),
                ),
            };
            c.client = Some(Client::new(connection, "fixture-only-token".into()).unwrap());
            c.clear_question(&mut s);
            present(&mut c, &mut s, snapshot("Brief (Recommended)"));
            let binding = c.question.as_ref().unwrap().clone();
            let dir = directory();
            c.ledger_directory = Some(dir.clone());
            let (consumed, consumed_rx) = mpsc::channel();
            let (finished, finished_rx) = mpsc::channel();
            let server = std::thread::spawn(move || {
                let config = Arc::new(config);
                listener.set_nonblocking(true).unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                let socket = loop {
                    match listener.accept() {
                        Ok((socket, _)) => break socket,
                        Err(e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                && std::time::Instant::now() < deadline =>
                        {
                            std::thread::sleep(std::time::Duration::from_millis(5))
                        }
                        Err(e) => panic!("HTTPS fixture did not receive its request: {e}"),
                    }
                };
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let mut tls = rustls::StreamOwned::new(
                    rustls::ServerConnection::new(config.clone()).unwrap(),
                    socket,
                );
                let mut bytes = vec![];
                while !bytes.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    tls.read_exact(&mut byte).unwrap();
                    bytes.push(byte[0]);
                    assert!(bytes.len() < 32768);
                }
                let headers = String::from_utf8(bytes).unwrap();
                assert!(headers.starts_with(
                    "POST /api/aiden/v1/runs/run_fixture/questions/question_fixture/respond "
                ));
                let lower = headers.to_ascii_lowercase();
                let key = lower
                    .lines()
                    .find_map(|line| line.strip_prefix("idempotency-key: "))
                    .unwrap()
                    .trim()
                    .to_string();
                let length: usize = lower
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap();
                let mut body = vec![0; length];
                tls.read_exact(&mut body).unwrap();
                assert_eq!(
                    serde_json::from_slice::<Value>(&body).unwrap(),
                    json!({"cancelled":false,"answers":[]})
                );
                consumed.send(key).unwrap();
                if let Some(receipt) = receipt {
                    write!(tls, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", receipt.len(), receipt).unwrap();
                    tls.flush().unwrap();
                }
                drop(tls);
                for route in [
                    "/chats/chat_fixture",
                    "/chats/chat_fixture/runs/current/events",
                ] {
                    let socket = loop {
                        match listener.accept() {
                            Ok((socket, _)) => break socket,
                            Err(e)
                                if e.kind() == std::io::ErrorKind::WouldBlock
                                    && std::time::Instant::now() < deadline =>
                            {
                                std::thread::sleep(std::time::Duration::from_millis(5))
                            }
                            Err(e) => panic!("Refresh read was not received: {e}"),
                        }
                    };
                    socket.set_nonblocking(false).unwrap();
                    socket
                        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                        .unwrap();
                    let mut tls = rustls::StreamOwned::new(
                        rustls::ServerConnection::new(config.clone()).unwrap(),
                        socket,
                    );
                    let mut headers = vec![];
                    while !headers.ends_with(b"\r\n\r\n") {
                        let mut byte = [0];
                        tls.read_exact(&mut byte).unwrap();
                        headers.push(byte[0]);
                        assert!(headers.len() < 32768);
                    }
                    let headers = String::from_utf8(headers).unwrap();
                    assert!(
                        headers.starts_with(&format!(
                            "GET /api/aiden/v1{route}{} ",
                            if route.ends_with("/events") {
                                "?after=0"
                            } else {
                                ""
                            }
                        )),
                        "Refresh must only read the original host"
                    );
                    if route.ends_with("/events") {
                        let payload = match snapshot("Brief (Recommended)") {
                            QuestionSnapshot::Run(q) => serde_json::to_value(q.question).unwrap(),
                            _ => unreachable!(),
                        };
                        let event = json!({"protocolVersion":1,"streamId":"run_fixture","sequence":1,"type":"question_required","terminal":false,"payload":payload});
                        write!(tls, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {event}\n\n").unwrap();
                        tls.flush().unwrap();
                        finished_rx
                            .recv_timeout(std::time::Duration::from_secs(5))
                            .unwrap();
                    } else {
                        let chat = json!({"id":"chat_fixture","workspaceId":"workspace_fixture","title":"Fixture","revision":"1","messages":[]}).to_string();
                        write!(tls, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", chat.len(), chat).unwrap();
                        tls.flush().unwrap();
                    }
                }
                assert_eq!(
                    listener.accept().unwrap_err().kind(),
                    std::io::ErrorKind::WouldBlock,
                    "Refresh/replay of an unknown response must not POST again"
                );
            });
            s.dispatch(UiAction::SubmitQuestion {
                binding: binding.token,
                prompt_id: binding.snapshot.prompt_id().into(),
                cancelled: false,
                answers: vec![],
            });
            assert_eq!(
                s.pending_question.as_ref().unwrap().display,
                QuestionDisplayState::Loading
            );
            let action = s
                .pending_actions
                .pop()
                .expect("UI admitted its native response intent");
            c.action(&mut s, action);
            let envelope = c
                .receiver
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            let (a, result) = match envelope.update {
                Update::QuestionResult(a, result) => (a, result),
                _ => panic!("Expected this response attempt's result"),
            };
            assert!(result.is_err());
            let intent = serde_json::to_value(&a.response).unwrap();
            let original = consumed_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            c.update(&mut s, Update::QuestionResult(a.clone(), result));
            assert_eq!(
                s.pending_question.as_ref().unwrap().display,
                QuestionDisplayState::Unknown
            );
            assert_eq!(
                idempotency::retain_response_in(
                    a.binding.client.connection(),
                    &a.binding.durable_target(),
                    &intent,
                    Some(&dir)
                )
                .unwrap(),
                original
            );
            assert!(
                idempotency::retain_response_in(
                    a.binding.client.connection(),
                    &a.binding.durable_target(),
                    &json!({"cancelled":true,"answers":[]}),
                    Some(&dir)
                )
                .is_err()
            );
            let old_navigation = c.navigation;
            c.action(&mut s, UiAction::Refresh);
            assert!(c.navigation > old_navigation);
            while s
                .pending_question
                .as_ref()
                .is_none_or(|q| q.display == QuestionDisplayState::Loading)
            {
                let event = c
                    .receiver
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .expect("Refresh replays its authoritative pending run question");
                c.receive(&mut s, event);
            }
            let display = s.pending_question.as_ref().unwrap().display;
            let prompt = s.pending_question.as_ref().unwrap().prompt().clone();
            s.dispatch(UiAction::SubmitQuestion {
                binding: prompt.binding,
                prompt_id: prompt.prompt_id,
                cancelled: true,
                answers: vec![],
            });
            c.cancel.store(true, Ordering::Relaxed);
            finished.send(()).unwrap();
            server.join().unwrap();
            assert_eq!(
                display,
                QuestionDisplayState::Unknown,
                "Actual Refresh/run SSE replay retains durable attempt uncertainty"
            );
            assert!(
                s.pending_actions.is_empty(),
                "No second response intent is enabled"
            );
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
}
