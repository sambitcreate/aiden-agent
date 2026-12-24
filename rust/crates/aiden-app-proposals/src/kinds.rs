//! `renderer/shared/app-proposals.ts`: what a card is, on disk, in a message and on screen.

use aiden_core::{utf16_len, utf16_prefix};
use aiden_json::{Value, json};
use serde::{Deserialize, Serialize};

/// Limits desktop, iOS and Android share.
pub mod wire {
    /// Secret fields per card.
    pub const MAX_SECRET_FIELDS: usize = 8;
    /// Characters in a secret field's key.
    pub const MAX_SECRET_KEY_LENGTH: usize = 64;
    /// Characters in one submitted secret.
    pub const MAX_SECRET_VALUE_CHARS: usize = 16_384;
    /// Characters in all submitted secrets together.
    pub const MAX_TOTAL_SECRET_CHARS: usize = 24_576;
}

/// Characters of a card's title.
pub const MAX_TITLE_CHARS: usize = 200;
/// Characters of a card's summary, and of its plain-text fallback.
pub const MAX_SUMMARY_CHARS: usize = 600;
/// Cards one reply may carry.
pub const MAX_PROPOSALS_PER_MESSAGE: usize = 8;

macro_rules! proposal_kinds {
    ($($variant:ident = $wire:literal: $doc:literal,)+) => {
        /// `AppProposalKind`.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        pub enum ProposalKind {
            $(#[doc = $doc] #[serde(rename = $wire)] $variant,)+
        }

        impl ProposalKind {
            /// Every kind, in `APP_PROPOSAL_KINDS` order.
            pub const ALL: &'static [ProposalKind] = &[$(ProposalKind::$variant,)+];

            /// The stored and wire spelling.
            pub fn as_str(self) -> &'static str {
                match self { $(ProposalKind::$variant => $wire,)+ }
            }

            /// `isAppProposalKind`.
            pub fn parse(text: &str) -> Option<Self> {
                match text { $($wire => Some(ProposalKind::$variant),)+ _ => None }
            }
        }
    };
}

proposal_kinds! {
    McpSave = "mcp.save": "Add or change an MCP server.",
    McpRemove = "mcp.remove": "Remove an MCP server.",
    McpEnable = "mcp.enable": "Turn an MCP server on or off.",
    ProviderSave = "provider.save": "Add or change a model provider.",
    ProviderRemove = "provider.remove": "Remove a model provider.",
    ProviderSettings = "provider.settings": "Change provider order, visibility or defaults.",
    WorkspaceAdd = "workspace.add": "Add a folder as a workspace.",
    WorkspaceRemove = "workspace.remove": "Remove a workspace from Aiden.",
    WorkspaceWorktreeCreate = "workspace.worktree_create": "Create a worktree workspace.",
    WorkspaceWorktreeRemove = "workspace.worktree_remove": "Remove a worktree workspace.",
    WorkspaceToggleMcp = "workspace.toggle_mcp": "Turn an MCP server on or off in one workspace.",
    BotCreate = "bot.create": "Create a Bot.",
    BotMcpGrant = "bot.mcp_grant": "Let a Bot use an MCP server.",
    SkillPropose = "skill.propose": "Save a skill.",
    AgentPropose = "agent.propose": "Save a helper agent, workflow or watchdog guidance.",
    HookPropose = "hook.propose": "Save a workspace hook.",
    SystemSpending = "system.spending": "Change spending limits.",
    SystemShortcut = "system.shortcut": "Change a keyboard shortcut.",
    SystemWebSearch = "system.web_search": "Change web search.",
    SystemUpdateRestart = "system.update_restart": "Restart to install an update.",
}

/// `AppProposalStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProposalStatus {
    /// Waiting for an answer.
    Pending,
    /// Applied once.
    Approved,
    /// Refused.
    Declined,
    /// Withdrawn.
    Cancelled,
    /// Could not be applied.
    Failed,
}

/// A masked field on the card. The value typed in it is never stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretField {
    /// The key its commit handler reads.
    pub key: String,
    /// The field's label.
    pub label: String,
    /// Help under the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Whether approving needs it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    /// Placeholder text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
}

impl SecretField {
    /// A field that must be filled in.
    pub fn required(key: &str, label: &str) -> Self {
        Self { required: Some(true), ..Self::optional(key, label) }
    }

    /// A field that may stay empty.
    pub fn optional(key: &str, label: &str) -> Self {
        Self { key: key.to_owned(), label: label.to_owned(), description: None, required: None, placeholder: None }
    }
}

/// One narrower way to approve a card, with its own digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeOption {
    /// Its id.
    pub id: String,
    /// Its label.
    pub label: String,
    /// Help for the option.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The digest that approves exactly this scope.
    pub digest: String,
}

/// One labelled fact on the card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetailRow {
    /// Its label.
    pub label: String,
    /// Its value.
    pub value: String,
    /// Code font.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monospace: Option<bool>,
    /// The whole text in a scrolling block instead of one line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multiline: Option<bool>,
}

impl DetailRow {
    /// A plain row.
    pub fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self { label: label.into(), value: value.into(), monospace: None, multiline: None }
    }

    /// A row in the code font.
    pub fn mono(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self { monospace: Some(true), ..Self::new(label, value) }
    }

    /// A scrolling block of code.
    pub fn block(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self { multiline: Some(true), ..Self::mono(label, value) }
    }
}

/// `AppProposalRef`: what a message keeps of a card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalRef {
    /// Always 1.
    pub version: u8,
    /// The card's id.
    pub id: String,
    /// Its kind.
    pub kind: ProposalKind,
    /// Its title.
    pub title: String,
    /// Its summary.
    pub summary: String,
    /// What a client that cannot draw the card shows instead.
    pub fallback: String,
}

/// `AppProposalView`: the card as a window or paired phone sees it, without its payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalView {
    /// Always 1.
    pub version: u8,
    /// The card's id.
    pub id: String,
    /// The chat that owns it.
    pub chat_id: String,
    /// That chat's workspace when the card was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Its kind.
    pub kind: ProposalKind,
    /// Where it got to.
    pub status: ProposalStatus,
    /// Its title.
    pub title: String,
    /// Its summary.
    pub summary: String,
    /// Its facts.
    pub details: Vec<DetailRow>,
    /// Things to notice before approving.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// The digest that approves the default scope.
    pub digest: String,
    /// Narrower scopes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope_options: Vec<ScopeOption>,
    /// The scope selected first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_scope_id: Option<String>,
    /// Masked fields.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secret_fields: Vec<SecretField>,
    /// The MCP server whose sign-in the settled card offers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_server_id: Option<String>,
    /// The approve button's label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approve_label: Option<String>,
    /// Creation time.
    pub created_at: i64,
    /// Answer time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<i64>,
    /// One line about what happened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome_message: Option<String>,
    /// Whether a paired phone may approve it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_supported: Option<bool>,
}

impl ProposalView {
    /// A pending card with no facts yet.
    pub fn new(id: &str, kind: ProposalKind, title: &str, summary: &str) -> Self {
        Self {
            version: 1,
            id: id.to_owned(),
            chat_id: String::new(),
            workspace_id: None,
            kind,
            status: ProposalStatus::Pending,
            title: title.to_owned(),
            summary: summary.to_owned(),
            details: Vec::new(),
            warnings: Vec::new(),
            digest: String::new(),
            scope_options: Vec::new(),
            default_scope_id: None,
            secret_fields: Vec::new(),
            oauth_server_id: None,
            approve_label: None,
            created_at: 0,
            settled_at: None,
            outcome_message: None,
            remote_supported: None,
        }
    }

    /// `toProposalRef`.
    pub fn reference(&self) -> ProposalRef {
        ProposalRef {
            version: 1,
            id: self.id.clone(),
            kind: self.kind,
            title: utf16_prefix(&self.title, MAX_TITLE_CHARS).to_owned(),
            summary: utf16_prefix(&self.summary, MAX_SUMMARY_CHARS).to_owned(),
            fallback: utf16_prefix(&format!("{} — {}", self.title, self.summary), MAX_SUMMARY_CHARS).to_owned(),
        }
    }
}

impl ProposalRef {
    /// The reference as a message stores it.
    pub fn to_value(&self) -> Value {
        json!({
            "version": self.version,
            "id": self.id.as_str(),
            "kind": self.kind.as_str(),
            "title": self.title.as_str(),
            "summary": self.summary.as_str(),
            "fallback": self.fallback.as_str(),
        })
    }
}

/// `parseAppProposalRefs`: 1–8 distinct, well-formed references, or none at all.
pub fn parse_proposal_refs(value: &Value) -> Option<Vec<ProposalRef>> {
    let items = value.as_array().filter(|items| (1..=MAX_PROPOSALS_PER_MESSAGE).contains(&items.len()))?;
    let mut refs: Vec<ProposalRef> = Vec::with_capacity(items.len());
    for item in items {
        let text = |name: &str| item.get(name).and_then(Value::as_str);
        let id = text("id").filter(|id| {
            (1..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        })?;
        let title = text("title").filter(|t| (1..=MAX_TITLE_CHARS).contains(&utf16_len(t)))?;
        let summary = text("summary").filter(|t| utf16_len(t) <= MAX_SUMMARY_CHARS)?;
        let fallback = text("fallback").filter(|t| utf16_len(t) <= MAX_SUMMARY_CHARS)?;
        if item.get("version").and_then(Value::as_f64) != Some(1.0) || refs.iter().any(|known| known.id == id) {
            return None;
        }
        refs.push(ProposalRef {
            version: 1,
            id: id.to_owned(),
            kind: ProposalKind::parse(text("kind")?)?,
            title: title.to_owned(),
            summary: summary.to_owned(),
            fallback: fallback.to_owned(),
        });
    }
    Some(refs)
}
