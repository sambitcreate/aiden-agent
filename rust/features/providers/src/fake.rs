//! `FakeProvidersHost`: an in-memory host for tests, goldens and the component sink. It records
//! every request the page sends and answers only when a test calls [`FakeProvidersHost::respond`],
//! the way the TS tests' mocked `window.aiden.providers` bridge does.

use aiden_core::Platform;
use aiden_json::Value;
use aiden_kernel::{AppEnv, AppFeedback};
use aiden_provider_prefs::types::Provider;

use crate::host::{
    CatalogStatus, ProvidersHost, ProvidersLoad, ProvidersReply, ProvidersRequest, ProvidersUi, RequestId,
};

/// A toast the page raised.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeToast {
    Info(String),
    Success(String),
    Error(String),
}

/// The fake host.
#[derive(Debug, Clone)]
pub struct FakeProvidersHost {
    pub ui: ProvidersUi,
    /// `None` while the query loads.
    pub providers: Option<Vec<Provider>>,
    pub load_failed: bool,
    pub hidden: Option<Value>,
    pub gemini_scope: Option<String>,
    pub catalog: CatalogStatus,
    pub apple_foundation_models: bool,
    pub chat_title_provider_id: Option<String>,
    pub now: i64,
    pub platform: Platform,
    pub viewport: (f32, f32),
    // Records.
    pub requests: Vec<(RequestId, ProvidersRequest)>,
    pub refetches: usize,
    pub toasts: Vec<FakeToast>,
    next_id: RequestId,
}

impl Default for FakeProvidersHost {
    fn default() -> Self {
        Self {
            ui: ProvidersUi::default(),
            providers: Some(Vec::new()),
            load_failed: false,
            hidden: None,
            gemini_scope: None,
            catalog: CatalogStatus { source: "bundled".into(), fetched_at: None },
            apple_foundation_models: false,
            chat_title_provider_id: None,
            now: 0,
            platform: Platform::MacOs,
            viewport: (1280.0, 900.0),
            requests: Vec::new(),
            refetches: 0,
            toasts: Vec::new(),
            next_id: 1,
        }
    }
}

impl FakeProvidersHost {
    /// A host with these providers.
    pub fn with_providers(providers: Vec<Provider>) -> Self {
        Self { providers: Some(providers), ..Self::default() }
    }

    /// The last request sent, if any.
    pub fn last_request(&self) -> Option<&(RequestId, ProvidersRequest)> {
        self.requests.last()
    }

    /// How many requests of one kind were sent.
    pub fn count(&self, matches: impl Fn(&ProvidersRequest) -> bool) -> usize {
        self.requests.iter().filter(|(_, r)| matches(r)).count()
    }

    /// Answers the last request with `reply` (the app's `deliver`).
    pub fn respond(&mut self, reply: ProvidersReply, tx: &mut rune::Tx) {
        if let Some((id, _)) = self.requests.last().cloned() {
            crate::deliver(self, id, reply, tx);
        }
    }
}

/// A test provider with the fields the TS fixtures set.
pub fn provider(id: &str, label: &str, base_url: &str, models: &[&str], needs_key: bool, has_key: bool) -> Provider {
    Provider {
        id: id.to_owned(),
        kind: "openai".to_owned(),
        label: label.to_owned(),
        base_url: base_url.to_owned(),
        models: models.iter().map(|m| (*m).to_owned()).collect(),
        needs_key,
        has_key,
        ..Provider::default()
    }
}

/// A Pi built-in provider.
pub fn builtin(id: &str, label: &str, models: &[&str], has_key: bool) -> Provider {
    Provider { is_builtin: Some(true), needs_key: true, ..provider(id, label, "", models, true, has_key) }
}

impl AppEnv for FakeProvidersHost {
    fn now_ms(&self) -> i64 {
        self.now
    }

    fn platform(&self) -> Platform {
        self.platform
    }

    fn reduced_motion(&self) -> bool {
        true
    }
}

impl AppFeedback for FakeProvidersHost {
    fn toast(&mut self, title: &str, _description: Option<&str>) {
        self.toasts.push(FakeToast::Info(title.to_owned()));
    }

    fn toast_success(&mut self, title: &str, _description: Option<&str>) {
        self.toasts.push(FakeToast::Success(title.to_owned()));
    }

    fn toast_error(&mut self, title: &str, _description: Option<&str>) {
        self.toasts.push(FakeToast::Error(title.to_owned()));
    }
}

impl ProvidersHost for FakeProvidersHost {
    fn providers_ui(&self) -> &ProvidersUi {
        &self.ui
    }

    fn providers_ui_mut(&mut self) -> &mut ProvidersUi {
        &mut self.ui
    }

    fn provider_list(&self) -> ProvidersLoad<'_> {
        if self.load_failed {
            return ProvidersLoad::Failed;
        }
        match &self.providers {
            Some(list) => ProvidersLoad::Ready(list),
            None => ProvidersLoad::Loading,
        }
    }

    fn refetch_providers(&mut self) {
        self.refetches += 1;
    }

    fn hidden_models(&self) -> Option<&Value> {
        self.hidden.as_ref()
    }

    fn gemini_usage_scope(&self) -> Option<&str> {
        self.gemini_scope.as_deref()
    }

    fn save_gemini_usage_scope(&mut self, scope: &str) -> Result<(), String> {
        self.gemini_scope = Some(scope.to_owned());
        Ok(())
    }

    fn catalog_status(&self) -> CatalogStatus {
        self.catalog.clone()
    }

    fn request(&mut self, request: ProvidersRequest) -> RequestId {
        let id = self.next_id;
        self.next_id += 1;
        self.requests.push((id, request));
        id
    }

    fn apple_foundation_models_supported(&self) -> bool {
        self.apple_foundation_models
    }

    fn chat_title_provider_id(&self) -> Option<&str> {
        self.chat_title_provider_id.as_deref()
    }

    fn set_chat_title_provider_id(&mut self, value: &str) {
        self.chat_title_provider_id = Some(value.to_owned());
    }

    fn viewport(&self) -> (f32, f32) {
        self.viewport
    }
}
