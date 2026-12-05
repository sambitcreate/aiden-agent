//! `renderer/shared/slash-commands.ts`: the curated slash command catalog (copied 1:1), its
//! limits, and the skill catalog and invocation parsers. The persisted skill provenance marker
//! and `SkillInvocationError` live in `aiden_shared::skill_provenance`.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use aiden_json::Value;
use aiden_json::guards::has_exact_keys;
pub use aiden_shared::skill_provenance::{
    SKILL_SOURCES, SkillInvocationError, SkillInvocationErrorCode, SkillProvenanceV1, normalize_safe_skill_text,
    parse_skill_provenance_v1, skill_provenance, skill_source,
};
use regex::Regex;

/// `SLASH_LIMITS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlashLimits {
    /// Longest query, in code points.
    pub query_characters: usize,
    /// Most skill catalog entries.
    pub catalog_entries: usize,
    /// Most results shown.
    pub visible_results: usize,
    /// Longest skill name.
    pub safe_name_characters: usize,
    /// Longest skill description.
    pub safe_description_characters: usize,
    /// Longest unavailable reason.
    pub unavailable_reason_characters: usize,
    /// Invocation id length.
    pub invocation_id_characters: usize,
    /// Largest skill instructions.
    pub instruction_bytes: usize,
    /// Largest formatted invocation.
    pub formatted_invocation_bytes: usize,
}

/// `SLASH_LIMITS`.
pub const SLASH_LIMITS: SlashLimits = SlashLimits {
    query_characters: 256,
    catalog_entries: 500,
    visible_results: 100,
    safe_name_characters: 80,
    safe_description_characters: 240,
    unavailable_reason_characters: 160,
    invocation_id_characters: 47,
    instruction_bytes: 256 * 1024,
    formatted_invocation_bytes: 1024 * 1024,
};

/// `SlashCommandIcon`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs, reason = "one variant per icon name")]
pub enum SlashCommandIcon {
    Access,
    Appearance,
    Assistant,
    Chat,
    Check,
    Copy,
    Clone,
    Design,
    Editor,
    Environment,
    Export,
    Fork,
    Goal,
    Hotkeys,
    Mcp,
    Model,
    New,
    Logout,
    Providers,
    PullRequest,
    Rename,
    Review,
    Settings,
    Sidebar,
    Skills,
    Session,
    Terminal,
    Worktree,
}

/// `{ kind: "chat" }` actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChatSlashAction {
    /// `copy-latest`.
    CopyLatest,
    /// `rename`.
    Rename,
}

/// `{ kind: "session" }` actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs, reason = "one variant per wire name")]
pub enum SessionSlashAction {
    Fork,
    Clone,
    Export,
    Compact,
    Details,
    Logout,
    Worktree,
}

/// `{ kind: "composer-instruction" }` instructions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ComposerInstruction {
    /// `visualize`.
    Visualize,
    /// `btw`.
    Btw,
}

/// `{ kind: "follow-through" }` actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FollowThroughAction {
    /// `until`.
    Until,
    /// `follow`.
    Follow,
}

/// `SlashCommandAction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SlashCommandAction {
    /// Run a keybinding command (`CommandId`).
    Command {
        /// The command id.
        command_id: &'static str,
    },
    /// Open a Settings section.
    Settings {
        /// The `SettingsSection`.
        section: &'static str,
    },
    /// A chat action.
    Chat(ChatSlashAction),
    /// Open an Environment destination.
    Environment {
        /// `"review"`.
        destination: &'static str,
    },
    /// Open a composer control.
    ComposerControl {
        /// `"access"`.
        control: &'static str,
    },
    /// A session action.
    Session {
        /// The action.
        action: SessionSlashAction,
        /// `CompactionEngine` override (`llm` or `vcc`).
        engine: Option<&'static str>,
    },
    /// A composer instruction.
    ComposerInstruction(ComposerInstruction),
    /// A follow-through.
    FollowThrough(FollowThroughAction),
    /// `/goal`.
    Goal,
    /// `/design`.
    DesignMode,
}

impl SlashCommandAction {
    /// The wire `kind`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Command { .. } => "command",
            Self::Settings { .. } => "settings",
            Self::Chat(_) => "chat",
            Self::Environment { .. } => "environment",
            Self::ComposerControl { .. } => "composer-control",
            Self::Session { .. } => "session",
            Self::ComposerInstruction(_) => "composer-instruction",
            Self::FollowThrough(_) => "follow-through",
            Self::Goal => "goal",
            Self::DesignMode => "design-mode",
        }
    }
}

/// `SlashCommandDefinition.behavior`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs, reason = "one variant per wire name")]
pub enum SlashCommandBehavior {
    Immediate,
    Picker,
    Argument,
    Navigation,
}

/// `SlashCommandAvailability`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs, reason = "one variant per wire name")]
pub enum SlashCommandAvailability {
    Always,
    ChatRequired,
    IdleChatNavigation,
    LatestAssistantResponse,
    IdleChatSession,
    AuthenticatedProvider,
    WorkspaceRequired,
    WorkspaceTerminal,
    WorkspaceEnvironment,
    WorkspaceWorktree,
    IdleWorkspace,
    WorkspaceChat,
    DesignChat,
    GoalChat,
}

/// `SlashCommandDefinition.argument`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs, reason = "one variant per wire name")]
pub enum SlashCommandArgument {
    None,
    OptionalTitle,
    OptionalBranch,
    OptionalPrompt,
    /// Nothing or the word "off", so picking it runs at once.
    OptionalOff,
}

/// `SlashCommandDefinition.draftPolicy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DraftPolicy {
    /// The draft stays.
    Preserve,
    /// The command cannot silently discard composer state.
    RequireEmpty,
}

/// `SlashCommandDefinition`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SlashCommandDefinition {
    /// Name typed after `/`.
    pub name: &'static str,
    /// Other names.
    pub aliases: &'static [&'static str],
    /// Palette title.
    pub title: &'static str,
    /// Palette description.
    pub description: &'static str,
    /// Extra search words.
    pub keywords: &'static [&'static str],
    /// Icon.
    pub icon: SlashCommandIcon,
    /// What it does.
    pub action: SlashCommandAction,
    /// How picking it behaves.
    pub behavior: SlashCommandBehavior,
    /// When it is offered.
    pub availability: SlashCommandAvailability,
    /// Its argument.
    pub argument: SlashCommandArgument,
    /// Whether the draft must be empty.
    pub draft_policy: DraftPolicy,
}

/// Commands the v0.1 Rust app wires end to end; the rest of the catalog is listed but runs
/// in later milestones.
pub const V0_1_ACTIVE_COMMANDS: [&str; 8] =
    ["new", "model", "settings", "hotkeys", "name", "copy", "delete", "compact"];

impl SlashCommandDefinition {
    /// Whether v0.1 runs this command.
    pub fn active_in_v0_1(&self) -> bool {
        V0_1_ACTIVE_COMMANDS.contains(&self.name)
    }
}

/// `SLASH_COMMANDS`, in palette order.
pub static SLASH_COMMANDS: [SlashCommandDefinition; 36] = [
    SlashCommandDefinition {
        name: "new",
        aliases: &[],
        title: "New chat",
        description: "Start a new chat in this workspace.",
        keywords: &["conversation", "compose"],
        icon: SlashCommandIcon::New,
        action: SlashCommandAction::Command { command_id: "chat.new" },
        behavior: SlashCommandBehavior::Immediate,
        availability: SlashCommandAvailability::IdleChatNavigation,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::RequireEmpty,
    },
    SlashCommandDefinition {
        name: "model",
        aliases: &["models"],
        title: "Choose model",
        description: "Open the current model selector.",
        keywords: &["provider", "llm"],
        icon: SlashCommandIcon::Model,
        action: SlashCommandAction::Command { command_id: "model.change" },
        behavior: SlashCommandBehavior::Picker,
        availability: SlashCommandAvailability::Always,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "settings",
        aliases: &[],
        title: "Open Settings",
        description: "Open Aiden settings.",
        keywords: &["preferences", "configure"],
        icon: SlashCommandIcon::Settings,
        action: SlashCommandAction::Command { command_id: "settings.open" },
        behavior: SlashCommandBehavior::Navigation,
        availability: SlashCommandAvailability::Always,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "hotkeys",
        aliases: &["shortcuts"],
        title: "Keyboard shortcuts",
        description: "Review and customize keyboard shortcuts.",
        keywords: &["keys", "bindings"],
        icon: SlashCommandIcon::Hotkeys,
        action: SlashCommandAction::Settings { section: "shortcut" },
        behavior: SlashCommandBehavior::Navigation,
        availability: SlashCommandAvailability::Always,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "name",
        aliases: &["rename"],
        title: "Rename chat",
        description: "Rename the current chat.",
        keywords: &["title"],
        icon: SlashCommandIcon::Rename,
        action: SlashCommandAction::Chat(ChatSlashAction::Rename),
        behavior: SlashCommandBehavior::Argument,
        availability: SlashCommandAvailability::ChatRequired,
        argument: SlashCommandArgument::OptionalTitle,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "copy",
        aliases: &[],
        title: "Copy latest response",
        description: "Copy the latest assistant response.",
        keywords: &["clipboard", "answer"],
        icon: SlashCommandIcon::Copy,
        action: SlashCommandAction::Chat(ChatSlashAction::CopyLatest),
        behavior: SlashCommandBehavior::Immediate,
        availability: SlashCommandAvailability::LatestAssistantResponse,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "fork",
        aliases: &[],
        title: "Fork from a turn",
        description: "Start a new chat from a completed turn.",
        keywords: &["branch", "conversation", "copy"],
        icon: SlashCommandIcon::Fork,
        action: SlashCommandAction::Session { action: SessionSlashAction::Fork, engine: None },
        behavior: SlashCommandBehavior::Picker,
        availability: SlashCommandAvailability::IdleChatSession,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::RequireEmpty,
    },
    SlashCommandDefinition {
        name: "clone",
        aliases: &[],
        title: "Clone chat",
        description: "Copy this visible conversation into a new chat.",
        keywords: &["duplicate", "conversation"],
        icon: SlashCommandIcon::Clone,
        action: SlashCommandAction::Session { action: SessionSlashAction::Clone, engine: None },
        behavior: SlashCommandBehavior::Immediate,
        availability: SlashCommandAvailability::IdleChatSession,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::RequireEmpty,
    },
    SlashCommandDefinition {
        name: "export",
        aliases: &[],
        title: "Export chat",
        description: "Save a versioned Aiden chat file.",
        keywords: &["download", "json", "backup"],
        icon: SlashCommandIcon::Export,
        action: SlashCommandAction::Session { action: SessionSlashAction::Export, engine: None },
        behavior: SlashCommandBehavior::Immediate,
        availability: SlashCommandAvailability::IdleChatSession,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "delete",
        aliases: &[],
        title: "Delete chat",
        description: "Delete this chat after you confirm.",
        keywords: &["remove", "trash", "conversation"],
        icon: SlashCommandIcon::Chat,
        action: SlashCommandAction::Command { command_id: "chat.delete" },
        behavior: SlashCommandBehavior::Immediate,
        availability: SlashCommandAvailability::ChatRequired,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "compact",
        aliases: &[],
        title: "Compact chat",
        description: "Compact this chat using the engine selected in Settings.",
        keywords: &["context", "summary", "tokens"],
        icon: SlashCommandIcon::Session,
        action: SlashCommandAction::Session { action: SessionSlashAction::Compact, engine: None },
        behavior: SlashCommandBehavior::Immediate,
        availability: SlashCommandAvailability::IdleChatSession,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "compact-LLM",
        aliases: &[],
        title: "Compact with LLM",
        description: "Use your chat model to summarize context once. Takes time and uses model tokens.",
        keywords: &["context", "summary", "tokens"],
        icon: SlashCommandIcon::Session,
        action: SlashCommandAction::Session { action: SessionSlashAction::Compact, engine: Some("llm") },
        behavior: SlashCommandBehavior::Immediate,
        availability: SlashCommandAvailability::IdleChatSession,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "compact-VCC",
        aliases: &[],
        title: "Compact with VCC",
        description: "Try experimental local pi-vcc compaction once. No summarization call.",
        keywords: &["context", "summary", "tokens"],
        icon: SlashCommandIcon::Session,
        action: SlashCommandAction::Session { action: SessionSlashAction::Compact, engine: Some("vcc") },
        behavior: SlashCommandBehavior::Immediate,
        availability: SlashCommandAvailability::IdleChatSession,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "session",
        aliases: &["details"],
        title: "Session details",
        description: "Review stored details for this Aiden chat.",
        keywords: &["info", "metadata", "summary"],
        icon: SlashCommandIcon::Session,
        action: SlashCommandAction::Session { action: SessionSlashAction::Details, engine: None },
        behavior: SlashCommandBehavior::Picker,
        availability: SlashCommandAvailability::ChatRequired,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "resume",
        aliases: &["chats"],
        title: "Search chats",
        description: "Open chat search and history.",
        keywords: &["history", "conversation"],
        icon: SlashCommandIcon::Chat,
        action: SlashCommandAction::Command { command_id: "chat.search" },
        behavior: SlashCommandBehavior::Picker,
        availability: SlashCommandAvailability::Always,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "login",
        aliases: &[],
        title: "Connect a provider",
        description: "Open provider connections.",
        keywords: &["sign in", "account", "oauth"],
        icon: SlashCommandIcon::Providers,
        action: SlashCommandAction::Settings { section: "providers" },
        behavior: SlashCommandBehavior::Navigation,
        availability: SlashCommandAvailability::Always,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "logout",
        aliases: &["signout"],
        title: "Sign out of a provider",
        description: "Choose an authenticated provider to disconnect.",
        keywords: &["account", "disconnect", "oauth"],
        icon: SlashCommandIcon::Logout,
        action: SlashCommandAction::Session { action: SessionSlashAction::Logout, engine: None },
        behavior: SlashCommandBehavior::Picker,
        availability: SlashCommandAvailability::AuthenticatedProvider,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "providers",
        aliases: &[],
        title: "Manage providers",
        description: "Review providers and model catalogs.",
        keywords: &["connections", "models"],
        icon: SlashCommandIcon::Providers,
        action: SlashCommandAction::Settings { section: "providers" },
        behavior: SlashCommandBehavior::Navigation,
        availability: SlashCommandAvailability::Always,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "assistant",
        aliases: &[],
        title: "Open Aiden",
        description: "Open the Aiden assistant dock.",
        keywords: &["companion", "dock"],
        icon: SlashCommandIcon::Assistant,
        action: SlashCommandAction::Command { command_id: "assistant.open" },
        behavior: SlashCommandBehavior::Immediate,
        availability: SlashCommandAvailability::Always,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "terminal",
        aliases: &[],
        title: "Toggle terminal",
        description: "Show or hide the workspace terminal.",
        keywords: &["shell", "console"],
        icon: SlashCommandIcon::Terminal,
        action: SlashCommandAction::Command { command_id: "terminal.toggle" },
        behavior: SlashCommandBehavior::Immediate,
        availability: SlashCommandAvailability::WorkspaceTerminal,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "environment",
        aliases: &[],
        title: "Toggle Environment",
        description: "Show or hide Review, Subagents, and Files.",
        keywords: &["review", "subagents", "files", "git"],
        icon: SlashCommandIcon::Environment,
        action: SlashCommandAction::Command { command_id: "environment.toggle" },
        behavior: SlashCommandBehavior::Immediate,
        availability: SlashCommandAvailability::WorkspaceEnvironment,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "quick-view",
        aliases: &[],
        title: "Toggle Quick View",
        description: "Show or hide the compact workspace summary.",
        keywords: &["summary", "preview", "status", "git"],
        icon: SlashCommandIcon::Environment,
        action: SlashCommandAction::Command { command_id: "quick-view.toggle" },
        behavior: SlashCommandBehavior::Immediate,
        availability: SlashCommandAvailability::WorkspaceEnvironment,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "review",
        aliases: &["code-review"],
        title: "Open code review",
        description: "Open the workspace Review destination.",
        keywords: &["diff", "changes", "git"],
        icon: SlashCommandIcon::Review,
        action: SlashCommandAction::Environment { destination: "review" },
        behavior: SlashCommandBehavior::Navigation,
        availability: SlashCommandAvailability::WorkspaceEnvironment,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "sidebar",
        aliases: &[],
        title: "Toggle sidebar",
        description: "Show or hide chat navigation.",
        keywords: &["navigation", "chats"],
        icon: SlashCommandIcon::Sidebar,
        action: SlashCommandAction::Command { command_id: "sidebar.toggle" },
        behavior: SlashCommandBehavior::Immediate,
        availability: SlashCommandAvailability::Always,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "editor",
        aliases: &[],
        title: "Open in editor",
        description: "Open this workspace in the preferred editor.",
        keywords: &["vscode", "cursor", "folder"],
        icon: SlashCommandIcon::Editor,
        action: SlashCommandAction::Command { command_id: "workspace.openPreferredEditor" },
        behavior: SlashCommandBehavior::Immediate,
        availability: SlashCommandAvailability::WorkspaceRequired,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "worktree",
        aliases: &[],
        title: "New isolated worktree",
        description: "Create an Aiden-managed Git worktree and workspace.",
        keywords: &["git", "branch", "workspace", "isolated"],
        icon: SlashCommandIcon::Worktree,
        action: SlashCommandAction::Session { action: SessionSlashAction::Worktree, engine: None },
        behavior: SlashCommandBehavior::Argument,
        availability: SlashCommandAvailability::WorkspaceWorktree,
        argument: SlashCommandArgument::OptionalBranch,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "access",
        aliases: &["permissions"],
        title: "Approvals",
        description: "Review how this workspace's chats ask before acting.",
        keywords: &["approvals", "auto", "ask", "never ask", "chat only", "access"],
        icon: SlashCommandIcon::Access,
        action: SlashCommandAction::ComposerControl { control: "access" },
        behavior: SlashCommandBehavior::Picker,
        availability: SlashCommandAvailability::WorkspaceRequired,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "connectors",
        aliases: &["mcp"],
        title: "Connectors",
        description: "Connect apps and tool servers, and check their status.",
        keywords: &["tools", "apps", "servers", "mcp", "integrations"],
        icon: SlashCommandIcon::Mcp,
        action: SlashCommandAction::Settings { section: "mcp" },
        behavior: SlashCommandBehavior::Navigation,
        availability: SlashCommandAvailability::Always,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "skills",
        aliases: &[],
        title: "Manage skills",
        description: "Open configured and discovered skills.",
        keywords: &["instructions", "workflows"],
        icon: SlashCommandIcon::Skills,
        action: SlashCommandAction::Settings { section: "skills" },
        behavior: SlashCommandBehavior::Navigation,
        availability: SlashCommandAvailability::Always,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "theme",
        aliases: &["appearance"],
        title: "Change appearance",
        description: "Open Aiden appearance choices.",
        keywords: &["light", "dark", "color"],
        icon: SlashCommandIcon::Appearance,
        action: SlashCommandAction::Command { command_id: "settings.search" },
        behavior: SlashCommandBehavior::Picker,
        availability: SlashCommandAvailability::Always,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "btw",
        aliases: &["side-question"],
        title: "Ask a side question",
        description: "Ask about this chat without adding a message to its history.",
        keywords: &["aside", "ephemeral", "question", "context"],
        icon: SlashCommandIcon::Chat,
        action: SlashCommandAction::ComposerInstruction(ComposerInstruction::Btw),
        behavior: SlashCommandBehavior::Argument,
        availability: SlashCommandAvailability::IdleChatSession,
        argument: SlashCommandArgument::OptionalPrompt,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "visualize",
        aliases: &["generative-ui", "generative_ui"],
        title: "Visualize",
        description: "Ask Aiden to draw an inline chart, diagram, or interactive explainer.",
        keywords: &["chart", "plotly", "artifact", "html", "diagram"],
        icon: SlashCommandIcon::Chat,
        action: SlashCommandAction::ComposerInstruction(ComposerInstruction::Visualize),
        behavior: SlashCommandBehavior::Argument,
        availability: SlashCommandAvailability::IdleChatSession,
        argument: SlashCommandArgument::OptionalPrompt,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "goal",
        aliases: &["keep-going"],
        title: "Keep going until done",
        description: "Aiden keeps working in new rounds until the goal is done, up to 50. Type /goal pause, resume or clear to change it.",
        keywords: &["goal", "loop", "keep going", "until done", "autonomous", "objective"],
        icon: SlashCommandIcon::Goal,
        action: SlashCommandAction::Goal,
        behavior: SlashCommandBehavior::Argument,
        availability: SlashCommandAvailability::GoalChat,
        argument: SlashCommandArgument::OptionalPrompt,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "until",
        aliases: &["done-when"],
        title: "Until a check passes",
        description: "Keep going until a check, such as your tests, passes: Aiden runs it after each answer and keeps fixing, 5 checks at most.",
        keywords: &["test", "check", "loop", "done when", "ci"],
        icon: SlashCommandIcon::Check,
        action: SlashCommandAction::FollowThrough(FollowThroughAction::Until),
        behavior: SlashCommandBehavior::Argument,
        availability: SlashCommandAvailability::WorkspaceChat,
        argument: SlashCommandArgument::OptionalPrompt,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "follow",
        aliases: &["watch"],
        title: "Follow this pull request",
        description: "Tell this chat about failed checks, merge conflicts and reviewers' comments until it is merged.",
        keywords: &["pull request", "pr", "checks", "ci", "github", "review"],
        icon: SlashCommandIcon::PullRequest,
        action: SlashCommandAction::FollowThrough(FollowThroughAction::Follow),
        behavior: SlashCommandBehavior::Immediate,
        availability: SlashCommandAvailability::WorkspaceChat,
        argument: SlashCommandArgument::None,
        draft_policy: DraftPolicy::Preserve,
    },
    SlashCommandDefinition {
        name: "design",
        aliases: &[],
        title: "Design mode",
        description: "Chat on the left, canvas on the right. Type /design off to leave.",
        keywords: &["canvas", "layout", "mockup", "ui"],
        icon: SlashCommandIcon::Design,
        action: SlashCommandAction::DesignMode,
        behavior: SlashCommandBehavior::Argument,
        availability: SlashCommandAvailability::DesignChat,
        argument: SlashCommandArgument::OptionalOff,
        draft_policy: DraftPolicy::Preserve,
    },
];

static OPAQUE_SKILL_INVOCATION_ID: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^sk1_[A-Za-z0-9_-]{43}$").ok());

/// `isOpaqueSkillInvocationId`.
pub fn is_opaque_skill_invocation_id(value: &str) -> bool {
    OPAQUE_SKILL_INVOCATION_ID.as_ref().is_some_and(|pattern| pattern.is_match(value))
}

/// `SkillInvocationV1`: an opaque, live reference to a skill for one turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillInvocationV1 {
    /// `sk1_` + 43 characters.
    pub invocation_id: String,
    /// Normalized display hint.
    pub display_name: String,
    /// One of [`SKILL_SOURCES`].
    pub source: &'static str,
}

impl SkillInvocationV1 {
    /// Wire JSON.
    pub fn to_value(&self) -> Value {
        aiden_json::json!({
            "version": 1,
            "invocationId": self.invocation_id.as_str(),
            "displayName": self.display_name.as_str(),
            "source": self.source,
        })
    }
}

/// `SkillCatalogEntry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillCatalogEntry {
    /// Opaque invocation id.
    pub invocation_id: String,
    /// Normalized name.
    pub name: String,
    /// Normalized description (may be empty).
    pub description: String,
    /// One of [`SKILL_SOURCES`].
    pub source: &'static str,
    /// It can run now.
    pub available: bool,
    /// Why not, when unavailable.
    pub unavailable_reason: Option<String>,
}

fn invalid(message: &str) -> SkillInvocationError {
    SkillInvocationError::new(SkillInvocationErrorCode::InvalidReference, message)
}

/// `parseSkillInvocationV1`: exactly `{version, invocationId, displayName, source}`.
pub fn parse_skill_invocation_v1(value: &Value) -> Result<SkillInvocationV1, SkillInvocationError> {
    let record = value.as_object().ok_or_else(|| invalid("Invalid skill invocation reference."))?;
    let source = skill_source(record.get("source"))
        .filter(|_| record.get("version").and_then(Value::as_f64) == Some(1.0))
        .ok_or_else(|| invalid("Invalid skill invocation reference."))?;
    if !has_exact_keys(record, ["displayName", "invocationId", "source", "version"], [] as [&str; 0]) {
        return Err(invalid("Invalid skill invocation fields."));
    }
    let invocation_id = record
        .get("invocationId")
        .and_then(Value::as_str)
        .filter(|id| is_opaque_skill_invocation_id(id))
        .ok_or_else(|| invalid("Invalid skill invocation ID."))?;
    Ok(SkillInvocationV1 {
        invocation_id: invocation_id.to_owned(),
        display_name: normalize_safe_skill_text(
            record.get("displayName").and_then(Value::as_str),
            "skill display name",
            SLASH_LIMITS.safe_name_characters,
            false,
        )?,
        source,
    })
}

/// `parseSkillCatalogEntry`.
pub fn parse_skill_catalog_entry(value: &Value) -> Result<SkillCatalogEntry, SkillInvocationError> {
    let record = value.as_object().ok_or_else(|| invalid("Invalid skill catalog entry."))?;
    let source = skill_source(record.get("source")).ok_or_else(|| invalid("Invalid skill catalog entry."))?;
    let available =
        record.get("available").and_then(Value::as_bool).ok_or_else(|| invalid("Invalid skill catalog entry."))?;
    let reason = record.get("unavailableReason");
    let mut expected = vec!["available", "description", "invocationId", "name", "source"];
    if reason.is_some() {
        expected.push("unavailableReason");
    }
    let invocation_id =
        record.get("invocationId").and_then(Value::as_str).filter(|id| is_opaque_skill_invocation_id(id));
    let invocation_id = match invocation_id {
        Some(id) if has_exact_keys(record, expected, [] as [&str; 0]) => id,
        _ => return Err(invalid("Invalid skill catalog fields.")),
    };
    if available && reason.is_some() {
        return Err(invalid("Available skills cannot have an unavailable reason."));
    }
    if !available && reason.is_none() {
        return Err(invalid("Unavailable skills require a reason."));
    }
    let text = |key: &str, label: &str, maximum: usize, allow_empty: bool| {
        normalize_safe_skill_text(record.get(key).and_then(Value::as_str), label, maximum, allow_empty)
    };
    Ok(SkillCatalogEntry {
        invocation_id: invocation_id.to_owned(),
        name: text("name", "skill name", SLASH_LIMITS.safe_name_characters, false)?,
        description: text("description", "skill description", SLASH_LIMITS.safe_description_characters, true)?,
        source,
        available,
        unavailable_reason: match reason {
            None => None,
            Some(_) => Some(text(
                "unavailableReason",
                "skill unavailable reason",
                SLASH_LIMITS.unavailable_reason_characters,
                false,
            )?),
        },
    })
}

/// `parseSkillCatalog`: bounded, every entry exact, invocation ids unique.
pub fn parse_skill_catalog(value: &Value) -> Result<Vec<SkillCatalogEntry>, SkillInvocationError> {
    let items = value
        .as_array()
        .filter(|items| items.len() <= SLASH_LIMITS.catalog_entries)
        .ok_or_else(|| invalid("Invalid skill catalog."))?;
    let entries = items.iter().map(parse_skill_catalog_entry).collect::<Result<Vec<_>, _>>()?;
    let unique: BTreeSet<&str> = entries.iter().map(|entry| entry.invocation_id.as_str()).collect();
    if unique.len() != entries.len() {
        return Err(invalid("Duplicate skill invocation ID."));
    }
    Ok(entries)
}
