//! Runtime contribution snapshots, prompt ordering (cache-stable before volatile memory),
//! and durable section patch detection (`main/services/pi-agent-runtime-harness.ts`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{
    AfterToolCallContext, AfterToolCallResult, AgentError, AgentEvent, AgentMessage, AgentTool, AgentToolResult,
    BeforeToolCallContext, BeforeToolCallResult, CancelSignal, CompletedTurn, ToolFailure, ToolUpdates, TurnAction,
};
use aiden_json::{Object, Value};
use async_trait::async_trait;

use crate::ports::{
    ProviderPayloadContext, ProviderRequestContext, ProviderRequestOptions, ProviderRequestPatch,
    ProviderResponseContext, RuntimeExtension,
};
use crate::session::ContextEntryProjectors;

/// A skill resource contributed to a runtime snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillResource {
    /// Skill name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Markdown content.
    pub content: String,
    /// Absolute path to `SKILL.md`.
    pub file_path: String,
    /// When true, omitted from the model prompt listing.
    pub disable_model_invocation: bool,
}

/// A prompt template resource contributed to a runtime snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptTemplateResource {
    /// Template name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Template text.
    pub content: String,
}

/// Resources snapshotted with a runtime.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeResourceSnapshot {
    /// Skills.
    pub skills: Vec<SkillResource>,
    /// Prompt templates.
    pub prompt_templates: Vec<PromptTemplateResource>,
}

/// One extension's prompt, tool, and resource contribution to a runtime snapshot.
#[derive(Clone)]
pub struct ExtensionContribution {
    /// Stable id (`^[a-z][a-z0-9._-]{0,63}$`).
    pub id: String,
    /// Cache-stable system prompt contribution.
    pub system_prompt: Option<String>,
    /// Volatile per-turn prompt data appended after every cache-stable prompt/skill block.
    pub volatile_system_prompt: Option<String>,
    /// Tools contributed by this extension.
    pub tools: Vec<Arc<dyn AgentTool>>,
    /// Resources contributed by this extension.
    pub resources: RuntimeResourceSnapshot,
}

impl ExtensionContribution {
    /// A minimal contribution with an id.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            system_prompt: None,
            volatile_system_prompt: None,
            tools: Vec::new(),
            resources: RuntimeResourceSnapshot::default(),
        }
    }
}

/// `PiRuntimeContributionSnapshot`.
#[derive(Clone)]
pub struct RuntimeContributionSnapshot {
    /// Monotonic revision.
    pub revision: u64,
    /// Contributions.
    pub contributions: Vec<ExtensionContribution>,
    /// Snapshotted extensions (when resolved from `RuntimeExtension`s).
    pub extensions: Vec<Arc<dyn RuntimeExtension>>,
    /// Composed system prompt (base -> extension prompts -> skills -> volatile tail).
    pub system_prompt: String,
    /// Composed tools.
    pub tools: Vec<Arc<dyn AgentTool>>,
    /// Composed resources.
    pub resources: RuntimeResourceSnapshot,
}

fn escape_xml(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

/// `formatSkillsForSystemPrompt`: identical to `@aiden/pi-legacy-harness`.
pub fn format_skills_for_system_prompt(skills: &[SkillResource]) -> String {
    let visible: Vec<&SkillResource> = skills.iter().filter(|s| !s.disable_model_invocation).collect();
    if visible.is_empty() {
        return String::new();
    }
    let mut lines = vec![
        "The following skills provide specialized instructions for specific tasks.".to_owned(),
        "Read the full skill file when the task matches its description.".to_owned(),
        "When a skill file references a relative path, resolve it against the skill directory (parent of SKILL.md / dirname of the path) and use that absolute path in tool commands.".to_owned(),
        String::new(),
        "<available_skills>".to_owned(),
    ];
    for skill in visible {
        lines.push("  <skill>".to_owned());
        lines.push(format!("    <name>{}</name>", escape_xml(&skill.name)));
        lines.push(format!("    <description>{}</description>", escape_xml(&skill.description)));
        lines.push(format!("    <location>{}</location>", escape_xml(&skill.file_path)));
        lines.push("  </skill>".to_owned());
    }
    lines.push("</available_skills>".to_owned());
    lines.join("\n")
}

/// The skills listing extensions contribute to the composed system prompt.
pub fn extension_skills_prompt(contributions: &[ExtensionContribution]) -> String {
    let skills: Vec<SkillResource> = contributions.iter().flat_map(|c| c.resources.skills.clone()).collect();
    format_skills_for_system_prompt(&skills)
}

/// The frozen-state tail extensions append to the composed system prompt, after every
/// cache-stable part. Empty when no extension has one.
pub fn extension_volatile_system_prompt(contributions: &[ExtensionContribution]) -> String {
    contributions
        .iter()
        .filter_map(|c| c.volatile_system_prompt.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// `composeSystemPrompt`: base -> static contributions -> skills -> volatile memory tail.
pub fn compose_system_prompt(base_prompt: &str, contributions: &[ExtensionContribution]) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !base_prompt.is_empty() {
        parts.push(base_prompt.to_owned());
    }
    for c in contributions {
        if let Some(prompt) = c.system_prompt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(prompt.to_owned());
        }
    }
    let skills = extension_skills_prompt(contributions);
    if !skills.is_empty() {
        parts.push(skills);
    }
    let volatile = extension_volatile_system_prompt(contributions);
    if !volatile.is_empty() {
        parts.push(volatile);
    }
    parts.join("\n\n")
}

fn is_valid_extension_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    bytes[0].is_ascii_lowercase()
        && bytes[1..].iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

fn validate_contributions(contributions: &[ExtensionContribution]) -> Result<(), AgentError> {
    let mut ids = BTreeSet::new();
    for c in contributions {
        let id = c.id.trim();
        if !is_valid_extension_id(id) || !ids.insert(id.to_owned()) {
            return Err(AgentError::new("Pi runtime extension identities must be unique and non-empty."));
        }
    }
    Ok(())
}

/// `resolvePiAgentRuntimeContributionSnapshot`.
pub fn resolve_runtime_contribution_snapshot(
    base_prompt: &str,
    base_tools: &[Arc<dyn AgentTool>],
    base_resources: &RuntimeResourceSnapshot,
    contributions: &[ExtensionContribution],
    revision: u64,
) -> Result<RuntimeContributionSnapshot, AgentError> {
    validate_contributions(contributions)?;
    let mut tools = Vec::with_capacity(base_tools.len());
    let mut tool_names = BTreeSet::new();
    for tool in base_tools.iter().chain(contributions.iter().flat_map(|c| c.tools.iter())) {
        let name = tool.name();
        if name.is_empty() || !tool_names.insert(name.to_owned()) {
            let label = if name.is_empty() { "<empty>" } else { name };
            return Err(AgentError::new(format!("Pi runtime tool name is missing or duplicated: {label}.")));
        }
        tools.push(tool.clone());
    }
    let mut skills = base_resources.skills.clone();
    let mut prompt_templates = base_resources.prompt_templates.clone();
    for c in contributions {
        skills.extend(c.resources.skills.iter().cloned());
        prompt_templates.extend(c.resources.prompt_templates.iter().cloned());
    }
    let mut skill_names = BTreeSet::new();
    for skill in &skills {
        if skill.name.trim().is_empty() || !skill_names.insert(skill.name.clone()) {
            return Err(AgentError::new(format!("Pi runtime skill name is missing or duplicated: {}.", skill.name)));
        }
    }
    let mut template_names = BTreeSet::new();
    for template in &prompt_templates {
        if template.name.trim().is_empty() || !template_names.insert(template.name.clone()) {
            return Err(AgentError::new(format!(
                "Pi runtime prompt template name is missing or duplicated: {}.",
                template.name
            )));
        }
    }
    let system_prompt = compose_system_prompt(base_prompt, contributions);
    Ok(RuntimeContributionSnapshot {
        revision,
        contributions: contributions.to_vec(),
        extensions: Vec::new(),
        system_prompt,
        tools: tools.into_iter().map(snapshot_tool).collect(),
        resources: RuntimeResourceSnapshot { skills, prompt_templates },
    })
}

/// Captures a tool's name, label, description, and parameters at snapshot time so later mutation
/// of the underlying tool object cannot change the snapshot.
struct SnapshottedTool {
    inner: Arc<dyn AgentTool>,
    name: String,
    label: String,
    description: String,
    parameters: Value,
}

/// Freezes a tool's metadata into a snapshot wrapper.
pub fn snapshot_tool(tool: Arc<dyn AgentTool>) -> Arc<dyn AgentTool> {
    Arc::new(SnapshottedTool {
        name: tool.name().to_owned(),
        label: tool.label().to_owned(),
        description: tool.description().to_owned(),
        parameters: tool.parameters().clone(),
        inner: tool,
    })
}

#[async_trait]
impl AgentTool for SnapshottedTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn label(&self) -> &str {
        &self.label
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
    fn prepare_arguments(&self, arguments: &Object) -> Option<Object> {
        self.inner.prepare_arguments(arguments)
    }
    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        self.inner.execute(tool_call_id, arguments, signal, updates).await
    }
}

/// Captures an extension's static metadata, tools, resources, and entry projectors at registration
/// or snapshot time so later mutation of the extension cannot affect an operation snapshot.
struct SnapshottedExtension {
    inner: Arc<dyn RuntimeExtension>,
    id: String,
    system_prompt: Option<String>,
    volatile_system_prompt: Option<String>,
    tools: Vec<Arc<dyn AgentTool>>,
    resources: RuntimeResourceSnapshot,
    entry_projectors: ContextEntryProjectors,
    has_transform_context: bool,
    has_before_provider_request: bool,
    has_before_provider_payload: bool,
    has_after_provider_response: bool,
    observes_runtime_events: bool,
    observes_events: bool,
}

/// Freezes an extension's metadata, tools, resources, and entry projectors into a snapshot.
pub fn snapshot_extension(extension: Arc<dyn RuntimeExtension>) -> Arc<dyn RuntimeExtension> {
    Arc::new(snapshotted(extension))
}

/// The same extension without its cache-stable prompt, for a turn that gives its guidance another way
/// (`load_tools` answers with it). Its tools, hooks and volatile text stay.
pub fn without_system_prompt(extension: Arc<dyn RuntimeExtension>) -> Arc<dyn RuntimeExtension> {
    Arc::new(SnapshottedExtension { system_prompt: None, ..snapshotted(extension) })
}

fn snapshotted(extension: Arc<dyn RuntimeExtension>) -> SnapshottedExtension {
    let tools = extension.tools().into_iter().map(snapshot_tool).collect();
    SnapshottedExtension {
        id: extension.id().to_owned(),
        system_prompt: extension.system_prompt(),
        volatile_system_prompt: extension.volatile_system_prompt(),
        tools,
        resources: extension.resources(),
        entry_projectors: extension.entry_projectors(),
        has_transform_context: extension.has_transform_context(),
        has_before_provider_request: extension.has_before_provider_request(),
        has_before_provider_payload: extension.has_before_provider_payload(),
        has_after_provider_response: extension.has_after_provider_response(),
        observes_runtime_events: extension.observes_runtime_events(),
        observes_events: extension.observes_events(),
        inner: extension,
    }
}

#[async_trait]
impl RuntimeExtension for SnapshottedExtension {
    fn id(&self) -> &str {
        &self.id
    }
    fn system_prompt(&self) -> Option<String> {
        self.system_prompt.clone()
    }
    fn volatile_system_prompt(&self) -> Option<String> {
        self.volatile_system_prompt.clone()
    }
    async fn turn_note(&self) -> Option<String> {
        self.inner.turn_note().await
    }
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        self.tools.clone()
    }
    fn resources(&self) -> RuntimeResourceSnapshot {
        self.resources.clone()
    }
    fn entry_projectors(&self) -> ContextEntryProjectors {
        self.entry_projectors.clone()
    }
    fn has_transform_context(&self) -> bool {
        self.has_transform_context
    }
    async fn transform_context(
        &self,
        messages: Vec<AgentMessage>,
        signal: &CancelSignal,
    ) -> Result<Vec<AgentMessage>, AgentError> {
        self.inner.transform_context(messages, signal).await
    }
    async fn finish_turn(&self, turn: &CompletedTurn) -> Result<Option<TurnAction>, AgentError> {
        self.inner.finish_turn(turn).await
    }
    async fn before_tool_call(
        &self,
        call: BeforeToolCallContext<'_>,
    ) -> Result<Option<BeforeToolCallResult>, AgentError> {
        self.inner.before_tool_call(call).await
    }
    async fn after_tool_call(&self, call: AfterToolCallContext<'_>) -> Result<Option<AfterToolCallResult>, AgentError> {
        self.inner.after_tool_call(call).await
    }
    fn has_before_provider_request(&self) -> bool {
        self.has_before_provider_request
    }
    async fn before_provider_request(
        &self,
        context: ProviderRequestContext,
        signal: &CancelSignal,
    ) -> Result<Option<ProviderRequestPatch>, AgentError> {
        self.inner.before_provider_request(context, signal).await
    }
    fn has_before_provider_payload(&self) -> bool {
        self.has_before_provider_payload
    }
    async fn before_provider_payload(
        &self,
        context: ProviderPayloadContext,
        signal: &CancelSignal,
    ) -> Result<Option<Value>, AgentError> {
        self.inner.before_provider_payload(context, signal).await
    }
    fn has_after_provider_response(&self) -> bool {
        self.has_after_provider_response
    }
    async fn after_provider_response(
        &self,
        context: ProviderResponseContext,
        signal: CancelSignal,
    ) -> Result<(), AgentError> {
        self.inner.after_provider_response(context, signal).await
    }
    fn observes_runtime_events(&self) -> bool {
        self.observes_runtime_events
    }
    async fn on_runtime_event(
        &self,
        event: aiden_generation_core::runtime_events::PiRuntimeEventEnvelope,
        signal: CancelSignal,
    ) -> Result<(), AgentError> {
        self.inner.on_runtime_event(event, signal).await
    }
    fn observes_events(&self) -> bool {
        self.observes_events
    }
    async fn on_event(&self, event: AgentEvent, signal: CancelSignal) -> Result<(), AgentError> {
        self.inner.on_event(event, signal).await
    }
}

/// Converts a [`RuntimeExtension`] into an [`ExtensionContribution`].
pub fn extension_contribution(extension: &dyn RuntimeExtension) -> ExtensionContribution {
    ExtensionContribution {
        id: extension.id().to_owned(),
        system_prompt: extension.system_prompt(),
        volatile_system_prompt: extension.volatile_system_prompt(),
        tools: extension.tools(),
        resources: extension.resources(),
    }
}

/// `resolvePiAgentRuntimeContributionSnapshot` for [`RuntimeExtension`]s.
pub fn resolve_extension_contribution_snapshot(
    base_prompt: &str,
    base_tools: &[Arc<dyn AgentTool>],
    base_resources: &RuntimeResourceSnapshot,
    extensions: &[Arc<dyn RuntimeExtension>],
    revision: u64,
) -> Result<RuntimeContributionSnapshot, AgentError> {
    let snapshotted: Vec<Arc<dyn RuntimeExtension>> = extensions.iter().cloned().map(snapshot_extension).collect();
    let contributions: Vec<ExtensionContribution> =
        snapshotted.iter().map(|ext| extension_contribution(ext.as_ref())).collect();
    let mut snapshot =
        resolve_runtime_contribution_snapshot(base_prompt, base_tools, base_resources, &contributions, revision)?;
    snapshot.extensions = snapshotted;
    Ok(snapshot)
}

/// `applyCustomModelToolPolicy`: returns a new snapshot with all base and extension tools removed
/// when `tool_call == Some(false)`, leaving the input snapshot untouched.
pub fn apply_custom_model_tool_policy(
    snapshot: &RuntimeContributionSnapshot,
    tool_call: Option<bool>,
) -> RuntimeContributionSnapshot {
    let mut next = snapshot.clone();
    if tool_call == Some(false) {
        next.tools = Vec::new();
    }
    next
}

/// The contributions of a turn whose model has Tool calling off: every extension still runs, no tool is
/// declared, and the prompt leaves out what the extensions say about the tools they bring.
pub fn contributions_without_tools(
    base_prompt: &str,
    extensions: &[Arc<dyn RuntimeExtension>],
) -> Result<RuntimeContributionSnapshot, AgentError> {
    let snapshotted: Vec<Arc<dyn RuntimeExtension>> = extensions.iter().cloned().map(snapshot_extension).collect();
    let silent: Vec<_> = snapshotted.iter().filter(|extension| extension.tools().is_empty()).cloned().collect();
    let resources = RuntimeResourceSnapshot::default();
    let snapshot = resolve_extension_contribution_snapshot(base_prompt, &[], &resources, &silent, 0)?;
    let mut snapshot = apply_custom_model_tool_policy(&snapshot, Some(false));
    snapshot.extensions = snapshotted;
    Ok(snapshot)
}

/// Disposer handle returned by [`PiAgentRuntimeExtensionRegistry::register`] and
/// [`PiAgentRuntimeExtensionRegistry::replace`]. Calling `dispose()` removes the extension only if
/// it is still the exact registration (a stale disposer after `replace` is a no-op).
pub struct RegistryDisposer {
    state: Arc<Mutex<RegistryState>>,
    id: String,
    token: u64,
}

impl RegistryDisposer {
    /// Removes the registered extension if it has not already been replaced or disposed.
    pub fn dispose(&self) {
        let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(pos) = guard.entries.iter().position(|e| e.id == self.id && e.token == self.token) {
            guard.entries.remove(pos);
            guard.revision += 1;
        }
    }
}

struct RegistryEntry {
    id: String,
    token: u64,
    extension: Arc<dyn RuntimeExtension>,
}

#[derive(Default)]
struct RegistryState {
    entries: Vec<RegistryEntry>,
    revision: u64,
    next_token: u64,
}

/// `PiAgentRuntimeExtensionRegistry`: host-owned registry of trusted runtime extensions.
#[derive(Clone, Default)]
pub struct PiAgentRuntimeExtensionRegistry {
    state: Arc<Mutex<RegistryState>>,
}

impl PiAgentRuntimeExtensionRegistry {
    /// Creates an empty registry at revision 0.
    pub fn new() -> Self {
        Self::default()
    }

    fn validate_entries(entries: &[&Arc<dyn RuntimeExtension>]) -> Result<(), AgentError> {
        let mut ids = BTreeSet::new();
        for ext in entries {
            let id = ext.id().trim();
            if !is_valid_extension_id(id) || !ids.insert(id.to_owned()) {
                return Err(AgentError::new("Pi runtime extension identities must be unique and non-empty."));
            }
        }
        Ok(())
    }

    /// Registers a new extension snapshot. Rejects invalid or duplicate ids.
    pub fn register(&self, extension: Arc<dyn RuntimeExtension>) -> Result<RegistryDisposer, AgentError> {
        let registered = snapshot_extension(extension);
        let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut check: Vec<&Arc<dyn RuntimeExtension>> = guard.entries.iter().map(|e| &e.extension).collect();
        check.push(&registered);
        Self::validate_entries(&check)?;
        guard.next_token += 1;
        let token = guard.next_token;
        let id = registered.id().to_owned();
        guard.entries.push(RegistryEntry { id: id.clone(), token, extension: registered });
        guard.revision += 1;
        Ok(RegistryDisposer { state: self.state.clone(), id, token })
    }

    /// Atomically replaces an existing extension with the same id (or registers it if absent).
    /// Stale disposers from earlier registrations cannot remove the replacement.
    pub fn replace(&self, extension: Arc<dyn RuntimeExtension>) -> Result<RegistryDisposer, AgentError> {
        let registered = snapshot_extension(extension);
        let id = registered.id().to_owned();
        let mut guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut check: Vec<&Arc<dyn RuntimeExtension>> =
            guard.entries.iter().filter(|e| e.id != id).map(|e| &e.extension).collect();
        check.push(&registered);
        Self::validate_entries(&check)?;
        guard.next_token += 1;
        let token = guard.next_token;
        if let Some(existing) = guard.entries.iter_mut().find(|e| e.id == id) {
            existing.token = token;
            existing.extension = registered;
        } else {
            guard.entries.push(RegistryEntry { id: id.clone(), token, extension: registered });
        }
        guard.revision += 1;
        Ok(RegistryDisposer { state: self.state.clone(), id, token })
    }

    /// Returns an immutable snapshot of all registered extensions.
    pub fn snapshot(&self) -> Vec<Arc<dyn RuntimeExtension>> {
        let guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.entries.iter().map(|e| snapshot_extension(e.extension.clone())).collect()
    }

    /// Returns `(revision, extensions)`.
    pub fn snapshot_with_revision(&self) -> (u64, Vec<Arc<dyn RuntimeExtension>>) {
        let guard = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let extensions = guard.entries.iter().map(|e| snapshot_extension(e.extension.clone())).collect();
        (guard.revision, extensions)
    }
}

/// Validates and composes custom entry projectors from `extensions`, rejecting empty, duplicate,
/// or reserved `aiden.*` custom entry types.
pub fn compose_entry_projectors(
    extensions: &[Arc<dyn RuntimeExtension>],
) -> Result<ContextEntryProjectors, AgentError> {
    let mut projectors = ContextEntryProjectors::new();
    for ext in extensions {
        for (custom_type, projector) in ext.entry_projectors() {
            if custom_type.trim().is_empty()
                || custom_type.starts_with("aiden.")
                || projectors.contains_key(&custom_type)
            {
                let label = if custom_type.is_empty() { "<empty>" } else { &custom_type };
                return Err(AgentError::new(format!(
                    "Pi runtime custom entry projector is reserved, missing, or duplicated: {label}."
                )));
            }
            projectors.insert(custom_type, projector);
        }
    }
    Ok(projectors)
}

const PRIVATE_PROVIDER_HEADERS: &[&str] = &[
    "authorization",
    "authentication-info",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-authentication-info",
    "set-cookie",
    "cookie",
    "api-key",
    "x-api-key",
    "x-auth-token",
    "x-goog-api-key",
    "x-goog-user-project",
    "ocp-apim-subscription-key",
    "cf-access-client-id",
    "cf-access-client-secret",
    "cf-aig-authorization",
];

/// Returns true when `name` is a private/auth provider header that extensions cannot set or see.
pub fn is_private_provider_header(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    PRIVATE_PROVIDER_HEADERS.contains(&lower.as_str()) || lower.starts_with("x-amz-")
}

/// Filters HTTP response headers to the public allowlist visible to `afterProviderResponse`.
pub fn public_provider_response_headers(headers: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    headers
        .iter()
        .filter(|(name, _)| {
            let lower = name.to_ascii_lowercase();
            matches!(
                lower.as_str(),
                "content-length"
                    | "content-type"
                    | "date"
                    | "request-id"
                    | "retry-after"
                    | "server-timing"
                    | "traceparent"
                    | "x-correlation-id"
                    | "x-request-id"
            ) || lower.starts_with("ratelimit-")
                || lower.starts_with("x-ratelimit-")
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn is_valid_header_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 128 {
        return false;
    }
    name.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
            )
    })
}

/// `applyProviderRequestPatch`: validates and merges an extension's provider request patch.
pub fn apply_provider_request_patch(
    options: &ProviderRequestOptions,
    patch: &ProviderRequestPatch,
) -> Result<ProviderRequestOptions, AgentError> {
    if let Some(transport) = &patch.transport
        && !matches!(transport.as_str(), "sse" | "websocket" | "websocket-cached" | "auto")
    {
        return Err(AgentError::new("Pi provider request patch transport is invalid."));
    }
    if let Some(retention) = &patch.cache_retention
        && !matches!(retention.as_str(), "none" | "short" | "long")
    {
        return Err(AgentError::new("Pi provider request patch cache retention is invalid."));
    }
    for (name, value) in [
        ("timeoutMs", patch.timeout_ms),
        ("maxRetries", patch.max_retries),
        ("maxRetryDelayMs", patch.max_retry_delay_ms),
    ] {
        if let Some(v) = value
            && (!v.is_finite() || v < 0.0)
        {
            return Err(AgentError::new(format!(
                "Pi provider request patch {name} must be a finite non-negative number."
            )));
        }
    }
    let mut next = options.clone();
    if let Some(t) = &patch.transport {
        next.transport = Some(t.clone());
    }
    if let Some(r) = &patch.cache_retention {
        next.cache_retention = Some(r.clone());
    }
    if let Some(v) = patch.timeout_ms {
        next.timeout_ms = Some(v);
    }
    if let Some(v) = patch.max_retries {
        next.max_retries = Some(v);
    }
    if let Some(v) = patch.max_retry_delay_ms {
        next.max_retry_delay_ms = Some(v);
    }
    if let Some(header_patch) = &patch.headers {
        match header_patch {
            None => next.headers = None,
            Some(map) => {
                let mut merged = next.headers.clone().unwrap_or_default();
                for (name, val) in map {
                    if !is_valid_header_name(name) {
                        return Err(AgentError::new("Pi provider request patch header name is invalid."));
                    }
                    if let Some(s) = val
                        && (s.contains('\r') || s.contains('\n'))
                    {
                        return Err(AgentError::new("Pi provider request patch header value is invalid."));
                    }
                    if is_private_provider_header(name) {
                        return Err(AgentError::new(
                            "Pi provider request patch cannot replace host authentication headers.",
                        ));
                    }
                    match val {
                        None => {
                            merged.remove(name);
                        }
                        Some(s) => {
                            merged.insert(name.clone(), s.clone());
                        }
                    }
                }
                next.headers = Some(merged);
            }
        }
    }
    if let Some(meta_patch) = &patch.metadata {
        match meta_patch {
            None => next.metadata = None,
            Some(map) => {
                let mut merged = next.metadata.clone().unwrap_or_default();
                for (name, val) in map {
                    match val {
                        None => {
                            merged.remove(name);
                        }
                        Some(v) => {
                            merged.insert(name.clone(), v.clone());
                        }
                    }
                }
                next.metadata = Some(merged);
            }
        }
    }
    Ok(next)
}

fn durable_sections_fingerprint(message: &AgentMessage, keys: &[String]) -> Option<String> {
    let AgentMessage::System(system) = message else {
        return None;
    };
    let sections: &Object = system.sections.as_ref()?;
    if !keys.iter().any(|key| sections.contains_key(key)) {
        return None;
    }
    let fp = aiden_json::json!([system.timestamp, Value::Object(sections.clone())]);
    Some(aiden_json::to_string(&fp))
}

/// `newDurableSectionMessages`: system messages in `next` that carry one of `keys` as a section
/// and were not already in `previous`.
pub fn new_durable_section_messages(
    previous: &[AgentMessage],
    next: &[AgentMessage],
    keys: &[String],
) -> Vec<AgentMessage> {
    if keys.is_empty() {
        return Vec::new();
    }
    let mut seen: BTreeSet<String> = previous.iter().filter_map(|m| durable_sections_fingerprint(m, keys)).collect();
    let mut added = Vec::new();
    for message in next {
        let Some(key) = durable_sections_fingerprint(message, keys) else {
            continue;
        };
        if seen.insert(key) {
            added.push(message.clone());
        }
    }
    added
}
