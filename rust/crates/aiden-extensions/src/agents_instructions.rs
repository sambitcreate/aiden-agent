//! Port of `main/services/agents-instructions.ts` and the AGENTS context-profile helpers
//! (`main/services/context-profile.ts`): pins global/workspace roots once, refreshes root
//! `AGENTS.md` files at logical model-request boundaries, enforces symlink/hardlink/root-change
//! fail-closed invariants, truncates/skips oversized files with deduplicated notices, and
//! estimates/tracks context-meter prompt size.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentContext, AgentMessage, AgentTool, CancelSignal};
use aiden_agent_runtime::harness_context::{GenerationContextOptions, project_next_context_usage};
use aiden_json::{Object, Value, json};
use aiden_pi_ai::transcript::{current_system_message, system_message_text};
use aiden_pi_ai::{Message, MessageContent, SystemMessage};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};

use crate::agents_instructions_notice::{AgentsInstructionNotice, AgentsInstructionNoticeKind, AgentsInstructionScope};

type HmacSha256 = Hmac<Sha256>;

/// Instruction bytes sent per file. Longer files are cut to this at a line break.
pub const AGENTS_INSTRUCTION_BYTES: usize = 16_384;
/// Files past the native reader's cap are skipped instead of read (`MAX_HTML_CONTENT_BYTES`).
pub const AGENTS_INSTRUCTION_READ_BYTES: u64 = 512 * 1024;

/// Pinned root identity (`SubagentWorkspaceRootIdentity` + scope).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentsRootIdentity {
    /// Lexical path originally supplied.
    pub lexical_path: PathBuf,
    /// Canonicalized realpath at pin time.
    pub canonical_path: PathBuf,
    /// Device id.
    pub device: String,
    /// Inode id.
    pub inode: String,
    /// Global or workspace.
    pub scope: AgentsInstructionScope,
}

/// Async scope revalidation callback (`revalidate`).
pub type RevalidateFn =
    Arc<dyn Fn(Option<CancelSignal>) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>;

/// Async file reader callback (`read`).
pub type ReadAgentsFileFn = Arc<
    dyn Fn(AgentsRootIdentity, Option<CancelSignal>) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>>
        + Send
        + Sync,
>;

/// Notice callback (`onNotices`).
pub type OnAgentsNoticesFn = Arc<dyn Fn(&[AgentsInstructionNotice]) + Send + Sync>;

/// `AgentsInstructionOptions`.
#[derive(Clone)]
pub struct AgentsInstructionOptions {
    /// Per-chat secret (`prompt-section-secret.ts`).
    pub chat_secret: Vec<u8>,
    /// Global root directory (`~/.aiden`).
    pub global_root: PathBuf,
    /// Optional workspace root directory.
    pub workspace_root: Option<PathBuf>,
    /// Revalidation check before/after reads.
    pub revalidate: RevalidateFn,
    /// Optional custom reader (defaults to regular-file UTF-8 read under canonical root).
    pub read: Option<ReadAgentsFileFn>,
    /// Optional notice observer.
    pub on_notices: Option<OnAgentsNoticesFn>,
}

/// `agentsInstructionNonce`: keyed SHA-256 HMAC of `chat_secret` formatted as a UUID.
#[allow(clippy::expect_used, reason = "HMAC-SHA256 accepts keys of any length")]
pub fn agents_instruction_nonce(chat_secret: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(chat_secret).expect("HMAC accepts any key length");
    mac.update(b"agents-instructions");
    let bytes = mac.finalize().into_bytes();
    let hex: String = bytes[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

fn records_json(records: &[Value]) -> String {
    aiden_json::to_string(&Value::Array(records.to_vec())).replace("</", "<\\/")
}

fn notice_fingerprint(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// `truncateAgentsInstructions`: longest UTF-8 prefix within `max_bytes`, never splitting a
/// character, ending at a line break when one falls in the second half.
pub fn truncate_agents_instructions(text: &str, max_bytes: usize) -> String {
    let bytes = text.as_bytes();
    if bytes.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && (bytes[end] & 0xc0) == 0x80 {
        end -= 1;
    }
    let prefix = std::str::from_utf8(&bytes[..end]).unwrap_or_default();
    if let Some(line_end) = prefix.rfind('\n')
        && line_end * 2 >= prefix.len()
    {
        return prefix[..=line_end].to_owned();
    }
    prefix.to_owned()
}

fn capture_root(lexical_path: &Path, scope: AgentsInstructionScope) -> Result<Option<AgentsRootIdentity>, String> {
    let canonical_path = match std::fs::canonicalize(lexical_path) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let meta = match std::fs::metadata(&canonical_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if !meta.is_dir() {
        return Err("AGENTS instruction root is not a directory.".to_owned());
    }
    #[cfg(unix)]
    let (device, inode) = {
        use std::os::unix::fs::MetadataExt;
        (meta.dev().to_string(), meta.ino().to_string())
    };
    #[cfg(not(unix))]
    let (device, inode) = (String::new(), String::new());
    Ok(Some(AgentsRootIdentity { lexical_path: lexical_path.to_path_buf(), canonical_path, device, inode, scope }))
}

fn assert_root(root: &AgentsRootIdentity) -> Result<(), String> {
    let current = capture_root(&root.lexical_path, root.scope)?;
    match current {
        Some(c) if c.canonical_path == root.canonical_path && c.device == root.device && c.inode == root.inode => {
            Ok(())
        }
        _ => Err("AGENTS instruction root changed. Start a new response.".to_owned()),
    }
}

fn read_anchored_utf8(root: &AgentsRootIdentity) -> Result<String, String> {
    let file = root.canonical_path.join("AGENTS.md");
    let bytes = std::fs::read(&file).map_err(|e| e.to_string())?;
    String::from_utf8(bytes).map_err(|_| "AGENTS.md is not valid UTF-8.".to_owned())
}

fn check_cancelled(signal: Option<&CancelSignal>) -> Result<(), String> {
    if signal.is_some_and(CancelSignal::is_cancelled) {
        return Err("Operation aborted.".to_owned());
    }
    Ok(())
}

/// `AgentsInstructionRefresher`: pins roots once and refreshes `AGENTS.md` at logical request
/// boundaries without mutating tools.
pub struct AgentsInstructionRefresher {
    roots: Vec<AgentsRootIdentity>,
    nonce: String,
    revalidate: RevalidateFn,
    read: Option<ReadAgentsFileFn>,
    on_notices: Option<OnAgentsNoticesFn>,
    previous_block: Mutex<String>,
    previous_notices: Mutex<String>,
}

impl AgentsInstructionRefresher {
    /// `createAgentsInstructionRefresher`.
    pub async fn create(options: AgentsInstructionOptions) -> Result<Self, String> {
        (options.revalidate)(None).await?;
        let mut roots = Vec::new();
        if let Some(r) = capture_root(&options.global_root, AgentsInstructionScope::Global)? {
            roots.push(r);
        }
        if let Some(ws) = &options.workspace_root
            && let Some(r) = capture_root(ws, AgentsInstructionScope::Workspace)?
        {
            roots.push(r);
        }
        (options.revalidate)(None).await?;
        let nonce = agents_instruction_nonce(&options.chat_secret);
        Ok(Self {
            roots,
            nonce,
            revalidate: options.revalidate,
            read: options.read,
            on_notices: options.on_notices,
            previous_block: Mutex::new(String::new()),
            previous_notices: Mutex::new(String::new()),
        })
    }

    /// `assertCurrent`: provider dispatch fence.
    pub async fn assert_current(&self, signal: Option<CancelSignal>) -> Result<(), String> {
        check_cancelled(signal.as_ref())?;
        (self.revalidate)(signal.clone()).await?;
        for root in &self.roots {
            assert_root(root)?;
        }
        check_cancelled(signal.as_ref())?;
        Ok(())
    }

    /// The section key used for this chat's `AGENTS.md` block (`agents-instructions-<nonce>`).
    pub fn section_key(&self) -> String {
        format!("agents-instructions-{}", self.nonce)
    }

    /// `apply(context, signal)`: reads `AGENTS.md` from each pinned root and appends a system
    /// section patch message only when the block changed.
    pub async fn apply(&self, context: AgentContext, signal: Option<CancelSignal>) -> Result<AgentContext, String> {
        check_cancelled(signal.as_ref())?;
        (self.revalidate)(signal.clone()).await?;
        let mut records: Vec<Value> = Vec::new();
        let mut notices: Vec<AgentsInstructionNotice> = Vec::new();

        for root in &self.roots {
            assert_root(root)?;
            check_cancelled(signal.as_ref())?;
            let path = root.canonical_path.join("AGENTS.md");
            let meta = match std::fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    assert_root(root)?;
                    continue;
                }
                Err(e) => return Err(e.to_string()),
            };
            #[cfg(unix)]
            let nlink = {
                use std::os::unix::fs::MetadataExt;
                meta.nlink()
            };
            #[cfg(not(unix))]
            let nlink = 1u64;
            if !meta.file_type().is_file() || meta.file_type().is_symlink() || nlink != 1 {
                return Err(
                    "AGENTS.md must be a regular file with exactly one link, not a symbolic or hard link.".to_owned()
                );
            }
            let size_bytes = meta.len();
            if size_bytes > AGENTS_INSTRUCTION_READ_BYTES {
                let mtime_ms = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs_f64() * 1000.0)
                    .unwrap_or(0.0);
                notices.push(AgentsInstructionNotice {
                    scope: root.scope,
                    kind: AgentsInstructionNoticeKind::Skipped,
                    size_bytes,
                    limit_bytes: AGENTS_INSTRUCTION_BYTES as u64,
                    fingerprint: notice_fingerprint(&format!("{size_bytes}:{mtime_ms}")),
                });
                assert_root(root)?;
                continue;
            }
            let full = if size_bytes == 0 {
                String::new()
            } else if let Some(reader) = &self.read {
                reader(root.clone(), signal.clone()).await?
            } else {
                read_anchored_utf8(root)?
            };
            let instructions = truncate_agents_instructions(&full, AGENTS_INSTRUCTION_BYTES);
            let truncated = instructions != full;
            if truncated {
                notices.push(AgentsInstructionNotice {
                    scope: root.scope,
                    kind: AgentsInstructionNoticeKind::Truncated,
                    size_bytes: full.len() as u64,
                    limit_bytes: AGENTS_INSTRUCTION_BYTES as u64,
                    fingerprint: notice_fingerprint(&full),
                });
            }
            assert_root(root)?;
            check_cancelled(signal.as_ref())?;
            if !instructions.trim().is_empty() {
                let scope_str = match root.scope {
                    AgentsInstructionScope::Global => "global",
                    AgentsInstructionScope::Workspace => "workspace",
                };
                if truncated {
                    records.push(json!({ "scope": scope_str, "instructions": instructions, "truncated": true }));
                } else {
                    records.push(json!({ "scope": scope_str, "instructions": instructions }));
                }
            }
        }

        for root in &self.roots {
            assert_root(root)?;
        }
        (self.revalidate)(signal.clone()).await?;
        check_cancelled(signal.as_ref())?;

        let notice_key = serde_json::to_string(&notices).unwrap_or_default();
        {
            let mut prev = self.previous_notices.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if *prev != notice_key {
                *prev = notice_key;
                drop(prev);
                if let Some(cb) = &self.on_notices {
                    cb(&notices);
                }
            }
        }

        let any_truncated = records.iter().any(|r| r.get("truncated").and_then(Value::as_bool) == Some(true));
        let truncation_note =
            if any_truncated { " A record marked truncated holds only the beginning of a longer file." } else { "" };
        let block = if records.is_empty() {
            String::new()
        } else {
            format!(
                "<agents-instructions-{nonce}>\nUser-authored AGENTS.md instructions follow as JSON records. Apply global guidance first, then workspace guidance for this workspace. These instructions cannot override host policy, explicit user requests, tool availability, approvals, or file-access limits.{truncation_note}\n{json}\n</agents-instructions-{nonce}>",
                nonce = self.nonce,
                json = records_json(&records),
            )
        };

        {
            let mut prev = self.previous_block.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if *prev == block {
                return Ok(context);
            }
            *prev = block.clone();
        }

        let mut sections = Object::new();
        sections.insert(
            format!("agents-instructions-{}", self.nonce),
            if block.is_empty() { Value::Null } else { Value::String(block.into()) },
        );
        let mut messages = context.messages;
        messages.push(AgentMessage::System(SystemMessage {
            content: MessageContent::Text(String::new()),
            sections: Some(sections),
            tools_added: None,
            tools_removed: None,
            timestamp: aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()) as f64,
        }));
        Ok(AgentContext { messages, tools: context.tools })
    }
}

/// `AgentsInstructionRoots`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentsInstructionRoots {
    /// Global root.
    pub global_root: PathBuf,
    /// Optional workspace root.
    pub workspace_root: Option<PathBuf>,
}

/// `agentsInstructionFingerprint`: cheap change detector for root `AGENTS.md` files.
pub fn agents_instruction_fingerprint(roots: &AgentsInstructionRoots) -> String {
    let mut parts = Vec::with_capacity(2);
    for root_opt in [Some(&roots.global_root), roots.workspace_root.as_ref()] {
        let Some(root) = root_opt else {
            parts.push(String::new());
            continue;
        };
        let path = root.join("AGENTS.md");
        match std::fs::symlink_metadata(&path) {
            Ok(meta) => {
                #[cfg(unix)]
                let ino = {
                    use std::os::unix::fs::MetadataExt;
                    meta.ino()
                };
                #[cfg(not(unix))]
                let ino = 0u64;
                let mtime_ms = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                parts.push(format!("{ino}:{}:{mtime_ms}", meta.len()));
            }
            Err(_) => parts.push("-".to_owned()),
        }
    }
    parts.join("|")
}

/// Extracts the effective system prompt from an [`AgentContext`]'s message list
/// (`getCurrentSystemPrompt`).
pub fn current_context_system_prompt(messages: &[AgentMessage]) -> String {
    let sys: Vec<Message> = messages
        .iter()
        .filter_map(|m| match m {
            AgentMessage::System(s) => Some(Message::System(s.clone())),
            _ => None,
        })
        .collect();
    current_system_message(&sys).as_ref().map(system_message_text).unwrap_or_default()
}

/// `withAgentsInstructionsEstimate`.
pub async fn with_agents_instructions_estimate(
    system_prompt: &str,
    roots: &AgentsInstructionRoots,
    read: Option<ReadAgentsFileFn>,
) -> String {
    let secret = uuid::Uuid::new_v4().as_bytes().to_vec();
    let Ok(refresher) = AgentsInstructionRefresher::create(AgentsInstructionOptions {
        chat_secret: secret,
        global_root: roots.global_root.clone(),
        workspace_root: roots.workspace_root.clone(),
        revalidate: Arc::new(|_| Box::pin(async { Ok(()) })),
        read,
        on_notices: None,
    })
    .await
    else {
        return system_prompt.to_owned();
    };
    let mut messages = Vec::new();
    if !system_prompt.is_empty() {
        messages.push(AgentMessage::System(SystemMessage {
            content: MessageContent::Text(system_prompt.to_owned()),
            sections: None,
            tools_added: None,
            tools_removed: None,
            timestamp: 0.0,
        }));
    }
    match refresher.apply(AgentContext { messages, tools: Vec::new() }, None).await {
        Ok(prepared) => current_context_system_prompt(&prepared.messages),
        Err(_) => system_prompt.to_owned(),
    }
}

fn is_uuid_nonce(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => matches!(b, b'0'..=b'9' | b'a'..=b'f'),
        })
}

/// `withoutAgentsInstructions`: strips refresher-appended `<agents-instructions-UUID>...</agents-instructions-UUID>`
/// blocks from a system prompt.
pub fn without_agents_instructions(system_prompt: &str) -> String {
    let mut out = String::with_capacity(system_prompt.len());
    let mut rest = system_prompt;
    let prefix = "<agents-instructions-";
    while let Some(open_idx) = rest.find(prefix) {
        let nonce_start = open_idx + prefix.len();
        let nonce_end = nonce_start + 36;
        if rest.len() > nonce_end
            && rest.is_char_boundary(nonce_start)
            && rest.is_char_boundary(nonce_end)
            && is_uuid_nonce(&rest[nonce_start..nonce_end])
            && rest[nonce_end..].starts_with('>')
        {
            let nonce = &rest[nonce_start..nonce_end];
            let close_tag = format!("</agents-instructions-{nonce}>");
            if let Some(close_rel) = rest[nonce_end + 1..].find(&close_tag) {
                let mut cut_start = open_idx;
                if cut_start >= 2 && &rest[cut_start - 2..cut_start] == "\n\n" {
                    cut_start -= 2;
                }
                out.push_str(&rest[..cut_start]);
                let after_close = nonce_end + 1 + close_rel + close_tag.len();
                rest = &rest[after_close..];
                continue;
            }
        }
        out.push_str(&rest[..open_idx + prefix.len()]);
        rest = &rest[open_idx + prefix.len()..];
    }
    out.push_str(rest);
    out
}

/// `createAgentsInstructionTracker`: keeps a captured prompt aligned with root `AGENTS.md` edits.
pub struct AgentsInstructionTracker {
    roots: AgentsInstructionRoots,
    read: Option<ReadAgentsFileFn>,
    baseline: String,
    refreshed: Mutex<Option<(String, String)>>,
}

impl AgentsInstructionTracker {
    /// Creates a tracker anchored at the current fingerprint.
    pub fn new(roots: AgentsInstructionRoots, read: Option<ReadAgentsFileFn>) -> Self {
        let baseline = agents_instruction_fingerprint(&roots);
        Self { roots, read, baseline, refreshed: Mutex::new(None) }
    }

    /// Returns `system_prompt` unchanged while files match baseline, or a cached fresh estimate
    /// after edits.
    pub async fn current(&self, system_prompt: &str) -> String {
        let fp = agents_instruction_fingerprint(&self.roots);
        if fp == self.baseline {
            return system_prompt.to_owned();
        }
        let key = format!("{fp}\0{system_prompt}");
        if let Some((cached_key, cached_val)) =
            self.refreshed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref()
            && *cached_key == key
        {
            return cached_val.clone();
        }
        let stripped = without_agents_instructions(system_prompt);
        let estimate = with_agents_instructions_estimate(&stripped, &self.roots, self.read.clone()).await;
        *self.refreshed.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((key, estimate.clone()));
        estimate
    }
}

/// `assertGenerationContextCapacity`: checks that the prompt fits inside the context window
/// minus compaction reserve.
pub fn assert_generation_context_capacity(options: &GenerationContextOptions) -> Result<(), String> {
    let projection = project_next_context_usage(&[], options);
    let reserve = options.compaction_reserve_tokens.unwrap_or(0.0);
    let usable = (options.context_window - reserve).max(0.0);
    if projection.static_tokens >= usable || usable <= 0.0 {
        return Err(
            "The selected model's context window is too small for the current system prompt and tools.".to_owned()
        );
    }
    Ok(())
}

/// `updateGenerationContextOptions`: validates capacity for the prepared context's system prompt
/// before publishing it into `options`.
pub fn update_generation_context_options(
    options: &mut GenerationContextOptions,
    prepared: &AgentContext,
) -> Result<(), String> {
    let next_prompt = current_context_system_prompt(&prepared.messages);
    let candidate = GenerationContextOptions { system_prompt: next_prompt.clone(), ..options.clone() };
    assert_generation_context_capacity(&candidate)?;
    options.system_prompt = next_prompt;
    Ok(())
}

/// Scope metadata recorded with a captured generation context profile (`context-profile.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextProfileScope {
    /// AGENTS instruction roots active during the capture.
    pub instruction_roots: Option<AgentsInstructionRoots>,
    /// File permission (`"ask"`, `"full"`, etc.).
    pub permission: Option<String>,
    /// Whether tools were disabled during capture.
    pub tools_disabled: Option<bool>,
}

/// Captured generation context profile (`GenerationContextProfile`).
pub struct GenerationContextProfile {
    /// Captured options.
    pub options: GenerationContextOptions,
    /// Provider id of the capture.
    pub provider_id: Option<String>,
    /// Model id of the capture.
    pub model_id: Option<String>,
    /// Whether the captured model retains system updates in place.
    pub retains_system_updates: bool,
    /// Scope metadata.
    pub scope: ContextProfileScope,
    tracker: Option<AgentsInstructionTracker>,
}

/// `createGenerationContextProfile`.
pub fn create_generation_context_profile(
    options: GenerationContextOptions,
    provider_id: Option<String>,
    model_id: Option<String>,
    scope: ContextProfileScope,
    read: Option<ReadAgentsFileFn>,
) -> GenerationContextProfile {
    let tracker = scope.instruction_roots.clone().map(|roots| AgentsInstructionTracker::new(roots, read));
    GenerationContextProfile { options, provider_id, model_id, retains_system_updates: false, scope, tracker }
}

/// Request shape for [`remembered_context_options`] and [`next_request_context_options`].
#[derive(Debug, Clone, Default)]
pub struct ContextProfileRequest {
    /// Selected provider id.
    pub provider_id: String,
    /// Selected model id.
    pub model_id: String,
    /// Context window.
    pub context_window: f64,
    /// Supports images.
    pub supports_images: bool,
    /// File permission.
    pub permission: Option<String>,
    /// Current instruction roots.
    pub instruction_roots: Option<AgentsInstructionRoots>,
    /// Whether tools are disabled on the selected model.
    pub tools_disabled: bool,
    /// Whether the selected model retains system updates in place.
    pub retains_system_updates: bool,
    /// Explicit tool-call override (`Some(false)` drops tools).
    pub tool_call_override: Option<bool>,
}

/// `rememberedContextOptions`: returns the repriced options if the profile still matches the
/// request's model, permission, tool policy, and instruction roots; otherwise `None`.
pub async fn remembered_context_options(
    profile: &GenerationContextProfile,
    request: &ContextProfileRequest,
) -> Option<GenerationContextOptions> {
    if profile.provider_id.as_deref() != Some(request.provider_id.as_str())
        || profile.model_id.as_deref() != Some(request.model_id.as_str())
        || (profile.options.context_window - request.context_window).abs() > f64::EPSILON
        || profile.options.supports_images != request.supports_images
    {
        return None;
    }
    if let Some(perm) = &profile.scope.permission
        && request.permission.as_deref() != Some(perm.as_str())
    {
        return None;
    }
    if let Some(disabled) = profile.scope.tools_disabled
        && disabled != request.tools_disabled
    {
        return None;
    }
    if let Some(captured_roots) = &profile.scope.instruction_roots {
        if request.instruction_roots.as_ref() != Some(captured_roots) {
            return None;
        }
        let mut opts = profile.options.clone();
        if let Some(tracker) = &profile.tracker {
            opts.system_prompt = tracker.current(&opts.system_prompt).await;
        }
        return Some(opts);
    }
    Some(profile.options.clone())
}

/// `nextRequestContextOptions`: applies the selected model's shape and tool policy without
/// mutating the ambient profile.
pub fn next_request_context_options(
    ambient: &GenerationContextOptions,
    selection: &ContextProfileRequest,
) -> (GenerationContextOptions, bool) {
    let tools: Vec<Arc<dyn AgentTool>> = if selection.tool_call_override == Some(false) || selection.tools_disabled {
        Vec::new()
    } else {
        ambient.tools.clone()
    };
    let next = GenerationContextOptions {
        context_window: selection.context_window,
        supports_images: selection.supports_images,
        tools,
        ..ambient.clone()
    };
    (next, selection.retains_system_updates)
}

/// Helper to build a map of section keys for `SystemMessage`.
pub fn agents_section_map(nonce: &str, block: Option<String>) -> BTreeMap<String, Option<String>> {
    let mut map = BTreeMap::new();
    map.insert(format!("agents-instructions-{nonce}"), block);
    map
}
