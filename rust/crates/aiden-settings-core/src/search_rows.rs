//! The Settings rows search can jump to, page by page in sidebar order.
//!
//! `row_key` is the element key the page draws the row with; the desktop test that walks this
//! table opens every entry in the real app and fails when a key no longer mounts. Keyboard
//! shortcuts aren't listed: the feature crate adds them from the command registry.

use aiden_core::Platform;

use crate::section::SettingsSection as S;

/// One static row. [`crate::search::SettingsSearchIndex`] turns it into an entry for a host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsRow {
    pub section: S,
    pub row_key: &'static str,
    /// The row's label, as the page shows it.
    pub title: &'static str,
    /// The heading the row sits under.
    pub group: &'static str,
    pub description: &'static str,
    pub keywords: &'static [&'static str],
    /// The disclosure that hides the row while it is closed.
    pub collapsible_parent: Option<&'static str>,
    /// What the page shows in the row's place while its state hides the row.
    pub fallback_key: Option<&'static str>,
    /// The only platform that has the row.
    pub platform: Option<Platform>,
}

impl SettingsRow {
    const fn under(mut self, parent: &'static str) -> Self {
        self.collapsible_parent = Some(parent);
        self
    }

    const fn or(mut self, fallback: &'static str) -> Self {
        self.fallback_key = Some(fallback);
        self
    }

    const fn only(mut self, platform: Platform) -> Self {
        self.platform = Some(platform);
        self
    }
}

/// A row with a stable key on every platform, always drawn while its page is open.
#[must_use]
pub const fn settings_row(
    section: S,
    row_key: &'static str,
    title: &'static str,
    group: &'static str,
    description: &'static str,
    keywords: &'static [&'static str],
) -> SettingsRow {
    SettingsRow {
        section,
        row_key,
        title,
        group,
        description,
        keywords,
        collapsible_parent: None,
        fallback_key: None,
        platform: None,
    }
}

use settings_row as r;

const PROVIDERS_ADVANCED: &str = "providers-advanced";
const LIMITS_BUDGETS: &str = "limits-budgets";
const SUBAGENTS_ADVANCED: &str = "subagent-models-advanced";
const SCHEDULED_DEFAULTS: &str = "scheduled-new-task-defaults";
const CHAT_DETAILS: &str = "appearance-chat-details";
const QUICK_CHAT: &str = "quick-chat-settings";
const WINDOW: &str = "appearance-window";
const BOT_COMPUTERS_RUNNING: &str = "bot-computers-running-group";
const DIAGNOSTICS: &str = "about-diagnostics";
const REMOTE_COMPUTER: &str = "remote-computer-disclosure";
const REMOTE_CONNECTION: &str = "remote-connection-disclosure";
const REMOTE_WORKSPACE: &str = "remote-workspace-disclosure";
const SIM_TOOLS: &str = "sim-helper-tools-summary";
const TTS_DELIVERY_FOLD: &str = "tts-delivery-code-fold";
/// Holds these rows while Read aloud is off.
const TTS_OPTIONS_FOLD: &str = "tts-disabled-options-fold";
const VOICE_VOCABULARY_FOLD: &str = "dictation-vocabulary-group";
const LIVE_AUDIO_FOLD: &str = "live-audio-group";
const SUBAGENTS_ROLES: &str = "subagent-models-roles";
const SUBAGENTS_ALLOWED: &str = "subagent-models-allowed";
const VOICE_ENGINE_FOLD: &str = "local-voice-performance-fold";
const VOICE_CAPTURE_FOLD: &str = "dictation-capture-options-fold";
const LIVE_READINESS_FOLD: &str = "aiden-live-readiness";
const LIVE_LOOK_FOLD: &str = "live-voice-and-look";
const APPROVALS_ADVANCED: &str = "approvals-advanced";
const APPROVALS_TRUST: &str = "approval-rules-trust-links";
/// The Rules groups with nothing in them yet, whichever fold holds them.
const APPROVALS_RULES: &str = "approval-rules-empty-fold";

/// Every row of every ported page.
#[rustfmt::skip]
pub static SETTINGS_ROWS: &[SettingsRow] = &[
    // Providers
    r(S::Providers, "providers-connect", "Connect AI", "Your connections", "Connect an account, use an API key or run a model on this computer.", &["add provider", "api key", "sign in", "chatgpt", "claude", "gemini", "openrouter", "ollama", "lm studio", "local model"]),
    r(S::Providers, "providers-custom-endpoints", "Custom endpoints", "Advanced", "Add an OpenAI-compatible or Anthropic-compatible endpoint.", &["base url", "openai compatible", "proxy", "self-hosted"]).under(PROVIDERS_ADVANCED),
    r(S::Providers, "providers-foundation-models", "Apple Foundation Models", "Advanced", "Apple's on-device model, when this computer has one.", &["on-device", "apple intelligence", "local"]).under(PROVIDERS_ADVANCED).only(Platform::MacOs),
    r(S::Providers, "providers-chat-title", "Chat title generation", "Advanced", "Choose which model names new chats.", &["rename", "titles", "automatic"]).under(PROVIDERS_ADVANCED),
    r(S::Providers, "providers-model-catalog", "Model catalog", "Advanced", "Update the list of models and prices.", &["models.dev", "refresh", "update model catalogs"]).under(PROVIDERS_ADVANCED),
    // Agent Slider
    r(S::AgentSlider, "agent-slider-home-group", "Home stop", "Stops", "The stop new chats start at.", &["slider", "default", "effort", "model"]).or("agent-slider-absent"),
    r(S::AgentSlider, "agent-slider-add-stop", "Add stop", "Stops", "Give the composer's slider another model and effort.", &["slider", "effort", "model"]).or("agent-slider-absent"),
    r(S::AgentSlider, "agent-slider-templates", "Templates", "Agent Slider", "Start the slider from a ready-made ladder.", &["slider", "preset", "effort ladder", "local to cloud"]).or("agent-slider-absent"),
    // Context & Limits
    r(S::Limits, "limits-compaction-engine", "Automatic compaction engine", "Automatic compaction", "Choose how long chats are summarized to stay within the model's context.", &["compact", "compaction", "context window", "summarize", "vcc", "llm", "local", "off"]),
    r(S::Limits, "limits-cache-warming-row", "Warm caches during active chats", "Prompt cache", "Paid one-token requests keep a provider's prompt cache warm during long agent runs.", &["prompt cache", "keep warm", "cost"]).or("limits-prompt-cache"),
    r(S::Limits, "limits-cache-hour-row", "Keep chat caches for an hour", "Cache lifetime", "Ask the provider to keep a chat's prompt cache for an hour.", &["prompt cache", "ttl", "cost"]).or("limits-automatic-compaction"),
    r(S::Limits, "limits-budget-model-row", "Model", "Model compaction budgets", "Choose the provider and model a compaction budget applies to.", &["compact", "compaction budget", "override"]).under(LIMITS_BUDGETS),
    r(S::Limits, "limits-budget-reserved-row", "Reserved tokens", "Model compaction budgets", "Space kept for the compaction summary.", &["compact", "compaction budget"]).under(LIMITS_BUDGETS),
    r(S::Limits, "limits-budget-recent-row", "Recent tokens", "Model compaction budgets", "Recent conversation kept when a chat is compacted.", &["compact", "compaction budget"]).under(LIMITS_BUDGETS),
    r(S::Limits, "limits-usage-wait-row", "Wait for a limit to clear", "Usage limits", "Wait and send a reply again when a provider's rate or plan limit turns it away.", &["rate limit", "429", "retry", "weekly limit", "subscription"]),
    r(S::Limits, "limits-spending-chat-row", "Each chat", "Spending limits", "What one chat may spend, with the helpers it starts.", &["cost", "budget", "cap", "money"]).or("limits-spending"),
    r(S::Limits, "limits-spending-bot-month-row", "Each Bot, per month", "Spending limits", "What each Bot may spend in a month.", &["cost", "budget", "cap", "money"]).or("limits-spending"),
    r(S::Limits, "limits-spending-routine-run-row", "Each routine run", "Spending limits", "What one routine run may spend. Counts toward its Bot's month.", &["cost", "budget", "cap", "money"]).or("limits-spending"),
    r(S::Limits, "limits-spending-month-start-row", "A Bot\u{2019}s month starts on", "Spending limits", "The day each Bot's monthly spending starts over.", &["cost", "budget", "billing", "reset"]).or("limits-spending"),
    // Subagents
    r(S::SubagentModels, "subagent-default-model", "Default model", "Defaults", "Model used when a subagent role or custom agent does not pick its own.", &["helpers", "inherit"]),
    r(S::SubagentModels, "subagent-default-effort", "Default effort", "Defaults", "Reasoning effort used when a subagent role does not override it.", &["thinking", "reasoning"]),
    r(S::SubagentModels, "subagent-allow-costlier", "Allow costlier models", "Defaults", "Let the parent chat ask a subagent to use a more expensive model than the chat\u{2019}s own model.", &["cost", "expensive"]),
    r(S::SubagentModels, "subagent-role-scout", "Scout", "Roles", "Model and effort for the scout role.", &["role", "explore", "lock"]).under(SUBAGENTS_ROLES),
    r(S::SubagentModels, "subagent-role-planner", "Planner", "Roles", "Model and effort for the planner role.", &["role", "plan", "lock"]).under(SUBAGENTS_ROLES),
    r(S::SubagentModels, "subagent-role-reviewer", "Reviewer", "Roles", "Model and effort for the reviewer role.", &["role", "review", "lock"]).under(SUBAGENTS_ROLES),
    r(S::SubagentModels, "subagent-role-implementer", "Implementer", "Roles", "Model and effort for the implementer role.", &["role", "implement", "lock"]).under(SUBAGENTS_ROLES),
    r(S::SubagentModels, "subagent-strict-mode", "Strict mode", "Allowed models", "Fail closed when a subagent\u{2019}s resolved model is outside the allowed list.", &["scope", "glob", "allowed models"]).under(SUBAGENTS_ALLOWED),
    r(S::SubagentModels, "subagent-auto-resume", "Auto-resume interrupted workflows on reopen", "Advanced", "Resume workflows interrupted in the last 24 hours when Aiden opens again.", &["restart", "continue"]).under(SUBAGENTS_ADVANCED),
    r(S::SubagentModels, "subagent-verify-response", "Verify response model IDs", "Advanced", "Stop a subagent before any tool runs if the provider reports a different model than requested.", &["check", "model id"]).under(SUBAGENTS_ADVANCED),
    r(S::SubagentModels, "subagent-alias-key", "Response model aliases", "Advanced", "Accept a different response model ID for a requested model.", &["add alias", "requested model", "expected response"]).under(SUBAGENTS_ADVANCED),
    r(S::Subagents, "agent-row-builtin:scout", "Scout agent", "Built-in roles", "What the built-in scout does, with its memory and refinements.", &["role", "memory", "refinements"]),
    r(S::Subagents, "agent-row-builtin:planner", "Planner agent", "Built-in roles", "What the built-in planner does, with its memory and refinements.", &["role", "memory", "refinements"]),
    r(S::Subagents, "agent-row-builtin:reviewer", "Reviewer agent", "Built-in roles", "What the built-in reviewer does, with its memory and refinements.", &["role", "memory", "refinements"]),
    r(S::Subagents, "agent-row-builtin:implementer", "Implementer agent", "Built-in roles", "What the built-in implementer does, with its memory and refinements.", &["role", "memory", "refinements"]),
    r(S::SubagentWatchdog, "watchdog-lsp-prepass", "Workspace LSP pre-pass", "Deterministic verification", "Check TypeScript and JavaScript edits by implementers with the local language server.", &["diagnostics", "language server", "typescript"]),
    r(S::SubagentWatchdog, "watchdog-enable", "Enable second-model watchdog", "Second-model subagent watchdog", "A second model reviews what subagents do. Off by default.", &["verification", "review"]),
    r(S::SubagentWatchdog, "watchdog-model", "Watchdog model", "Second-model subagent watchdog", "Connected model used for watchdog reviews.", &["verification", "review"]).or("watchdog-enable"),
    r(S::SubagentWatchdog, "watchdog-effort", "Watchdog reasoning effort", "Second-model subagent watchdog", "Reasoning effort for watchdog checks.", &["thinking", "verification"]).or("watchdog-enable"),
    r(S::SubagentWatchdog, "watchdog-fail-closed", "Fail closed if watchdog is unavailable", "Second-model subagent watchdog", "Stop instead of falling back to local checks when the watchdog times out.", &["verification", "outage", "timeout"]).or("watchdog-enable"),
    // Skills, Connectors, Hooks
    r(S::Skills, "settings-skills-global-row", "Use skills globally", "Skills", "Allow configured and discovered skills in chats, Bots, and scheduled tasks.", &["instructions", "turn off skills"]),
    r(S::Skills, "settings-skills-new", "New skill", "Skills", "Write reusable instructions Aiden can load in chats.", &["add", "create", "instructions"]),
    r(S::Mcp, "mcp-add-custom", "Add custom connector", "Connectors", "Connect an MCP server by command or URL.", &["mcp", "server", "stdio", "http", "integration"]),
    r(S::Mcp, "mcp-directory-section", "Directory", "Connectors", "Browse connectors you can set up.", &["mcp", "github", "notion", "linear", "figma", "composio", "apps", "integrations"]),
    r(S::Hooks, "hooks-pause-row", "Pause all hooks", "Hooks", "Temporarily stop every hook from running.", &["disable", "turn off", "hooks.json"]).or("hooks-header"),
    r(S::Hooks, "hooks-add-open", "Add hook", "Hooks", "Run your own shell command before or after Aiden acts.", &["create", "shell command", "pretooluse", "posttooluse", "script"]),
    // Web Search
    r(S::Websearch, "settings-web-search-enabled", "Allow Web Search", "Web Search", "Search current information in chats you're present for.", &["internet", "browse", "online"]),
    r(S::Websearch, "settings-web-search-current-setup", "Current search setup", "Web Search", "The providers a search is sent to, and in what order.", &["provider", "route", "exa", "brave", "tavily", "api key"]),
    r(S::Websearch, "settings-web-search-routing-toggle", "Routing options", "Web Search", "Send searches automatically or always to one provider.", &["automatic", "fixed", "fallback", "route"]),
    r(S::Websearch, "web-pages-read-row", "Read web pages", "Web pages", "Let Aiden open the pages it finds.", &["fetch", "url", "internet"]),
    r(S::Websearch, "web-pages-extract-row", "Extract only the values asked for", "Web pages", "Pull just the requested values out of a page with a small model.", &["cloudflare", "workers ai", "extraction"]),
    r(S::Websearch, "settings-web-search-privacy", "Privacy and access", "Web Search", "Which Bots and schedules may search, and what is never sent.", &["grants", "bots", "schedules", "encrypted"]),
    // Image Generation
    r(S::ImageGeneration, "image-generation-providers-group", "Image providers", "Providers", "Add keys for the services that make images.", &["api key", "replicate", "fal", "openrouter"]),
    r(S::ImageGeneration, "image-generation-default-field", "Default image model", "Default model", "The model chats use to make images unless you ask for another.", &["flux", "nano banana", "seedream", "automatic"]),
    r(S::ImageGeneration, "image-generation-models-group", "Image models", "Models", "Choose which image models Aiden may use, or add one by ID.", &["add model", "enable", "custom model"]),
    // Memory
    r(S::Memory, "settings-memory-global-row", "Use memory", "Memory", "Let Aiden remember approved facts across chats.", &["remember", "recall", "facts", "turn off"]),
    r(S::Memory, "settings-memory-workspaces", "Memory in each workspace", "Workspaces", "Turn memory on or off for one workspace.", &["remember", "project"]),
    r(S::Memory, "settings-memory-workspace-row", "Saved memories", "Memories", "Read and delete what Aiden saved in a workspace.", &["forget", "delete memory", "facts"]).or("settings-memory-workspaces"),
    // Approvals
    r(S::Approvals, "approval-mode", "Approval mode", "When Aiden asks", "Choose whether Aiden asks first, decides with a model, or never asks.", &["ask", "auto", "never ask", "permissions", "stop asking me"]),
    r(S::Approvals, "approval-rules-group-allow", "Always allow", "Rules", "What Aiden may do without asking.", &["allow rule", "whitelist", "stop asking me", "commands"]).under(APPROVALS_RULES).or("approval-rules-section"),
    r(S::Approvals, "approval-rules-group-ask", "Always ask", "Rules", "What Aiden asks about every time.", &["ask rule", "confirm"]).under(APPROVALS_RULES).or("approval-rules-section"),
    r(S::Approvals, "approval-rules-group-block", "Blocked", "Rules", "What Aiden may never do, in every mode.", &["block rule", "deny", "forbid", "never"]).under(APPROVALS_RULES).or("approval-rules-section"),
    r(S::Approvals, "approval-rules-trust-hooks", "Hooks that decide", "Also decides what runs", "Commands you approved that can allow, ask or block before a tool runs.", &["pretooluse"]).under(APPROVALS_TRUST).or("approval-rules-section"),
    r(S::Approvals, "approval-rules-trust-folders", "Approved folders for paired devices", "Also decides what runs", "Folders paired phones and Macs may start work in.", &["workspace access"]).under(APPROVALS_TRUST).or("approval-rules-section"),
    r(S::Approvals, "approval-rules-trust-devices", "Paired devices", "Also decides what runs", "Phones and Macs that can answer approvals from afar.", &["remote", "phone"]).under(APPROVALS_TRUST).or("approval-rules-section"),
    r(S::Approvals, "approvals-model-field", "Approval model", "Advanced", "The model Auto asks before an action runs.", &["auto", "reviewer model"]).under(APPROVALS_ADVANCED),
    r(S::Approvals, "approvals-child-chats-field", "Chats can start other chats", "Advanced", "A chat can hand parts of a task to new chats in its workspace and follow them.", &["child chats", "started chats", "delegate"]).under(APPROVALS_ADVANCED),
    r(S::AppControls, "app-controls-policy-row", "Agent app actions", "Controls in chat", "What Aiden may change in the app when you ask it in a chat.", &["change settings from chat", "safe controls"]),
    r(S::AppControls, "app-controls-remote-row", "Paired-device chat controls", "Controls in chat", "Let paired devices use app controls in chats.", &["phone", "remote"]),
    // Scheduled tasks
    r(S::ScheduledTasks, "sched-enable-row", "Enable scheduled tasks", "Background execution", "Pause or resume every automatic task without deleting its schedule.", &["cron", "recurring", "automation", "pause"]),
    r(S::ScheduledTasks, "sched-mode-row", "Default task mode", "New task defaults", "Used when Aiden creates a new task.", &["new task", "script", "ask aiden"]).under(SCHEDULED_DEFAULTS),
    r(S::ScheduledTasks, "sched-permission-row", "Default permission", "New task defaults", "Read-only can inspect context. Full can edit files and run commands without asking.", &["read-only", "full", "access"]).under(SCHEDULED_DEFAULTS),
    r(S::ScheduledTasks, "sched-default-mcp-row", "Default connector access", "New task defaults", "Preselect every currently enabled connector for new Full Ask Aiden tasks.", &["mcp", "connectors"]).under(SCHEDULED_DEFAULTS),
    r(S::ScheduledTasks, "sched-notify-row", "Notifications", "New task defaults", "Notify after non-silent task runs.", &["notify", "alert"]).under(SCHEDULED_DEFAULTS),
    r(S::ScheduledTasks, "sched-timezone-row", "Default timezone", "New task defaults", "An IANA timezone such as America/New_York.", &["time zone", "utc", "clock"]).under(SCHEDULED_DEFAULTS),
    r(S::ScheduledTasks, "sched-scripts-row", "Script folders", "New task defaults", "Workspace scripts take precedence over global scripts with the same file name.", &[".aiden/scripts", "shell"]).under(SCHEDULED_DEFAULTS),
    r(S::ScheduledTasks, "sched-keep-awake-row", "Keep this computer awake while Aiden works", "While you're away", "Stops idle sleep while a chat answers or a build, test or check runs.", &["sleep", "caffeinate", "lid"]),
    r(S::ScheduledTasks, "sched-check-backs-row", "Let chats check back later", "While you're away", "Aiden can promise to look again later in a chat and post its note there.", &["check-back", "come back later", "remind"]),
    // Devices & Bots (Computer Use, Bot computers)
    r(S::ComputerUse, "computer-use-enable-field", "Enable Computer Use", "Computer Use", "Let Aiden see your screen and help with apps.", &["control my computer", "see my screen", "desktop", "beta"]),
    r(S::ComputerUse, "computer-use-access-field", "Allow access on your Mac", "Computer Use", "macOS asks you to allow Aiden Computer Use to see the screen and interact with apps.", &["accessibility", "screen recording", "permissions"]).or("computer-use-enable-field"),
    r(S::ComputerUse, "computer-use-always-allow-field", "Always allow in every chat", "Computer Use", "Skip the once-per-chat permission prompt.", &["stop asking me", "permission"]).or("computer-use-enable-field"),
    r(S::ComputerUse, "computer-use-reset-grants-field", "Reset chat permissions", "Computer Use", "Every chat asks again before Aiden uses your computer.", &["revoke", "permission"]).or("computer-use-enable-field"),
    r(S::BotComputers, "bot-computers-base-field", "Base computer", "Setup", "Every Bot computer starts as a copy of this base.", &["virtual machine", "vm", "sandbox", "set up", "download"]),
    r(S::BotComputers, "bot-computers-max-running-field", "Computers running at once", "Running", "How many Bot computers may run at the same time.", &["virtual machine", "vm", "sandbox", "memory", "limit"]).under(BOT_COMPUTERS_RUNNING).or("bot-computers-base-field"),
    r(S::BotComputers, "bot-computers-idle-stop-field", "Stop when idle", "Running", "An unused computer stops after this long, and starts again when its Bot needs it.", &["virtual machine", "vm", "sandbox", "timeout"]).under(BOT_COMPUTERS_RUNNING).or("bot-computers-base-field"),
    r(S::BotComputers, "bot-computers-disk-field", "Disk used", "Storage", "How much space Bot computers take.", &["virtual machine", "vm", "sandbox", "disk space"]).or("bot-computers-base-field"),
    r(S::BotComputers, "bot-computers-remove-field", "Remove everything", "Storage", "Delete the base computer and every Bot computer.", &["virtual machine", "vm", "sandbox", "delete", "uninstall"]).or("bot-computers-base-field"),
    // Bots (Devices & Bots → Bots tab)
    r(S::Bots, "bot-bubbles-allow-row", "Allow bubbles", "Bubbles", "Bot chats can shrink into floating heads you can open from anywhere.", &["chat heads", "floating"]),
    r(S::Bots, "bot-bubbles-float-over-apps-row", "Float over other apps", "Bubbles", "Heads stay on top of other apps. Off keeps them inside the Aiden window.", &["always on top", "chat heads"]).or("bot-bubbles-no-float-note"),
    r(S::Bots, "approvals-bot-messaging-field", "Bot messaging", "Messaging", "Bots can ask each other for help and bring the answer back to their chat.", &["bot to bot", "message each other", "peers"]),
    // Simulator
    r(S::Simulator, "sim-settings-permission-streaming", "Simulator streaming", "Permissions", "View and control iOS Simulators in the Environment panel.", &["ios", "iphone", "xcode", "device hub"]),
    r(S::Simulator, "sim-settings-permission-agent", "Agent access", "Permissions", "Aiden can open a simulator and tap, type, and install apps while you watch.", &["ios", "agent-device"]),
    r(S::Simulator, "sim-settings-permission-peer", "Share with paired Macs", "Permissions", "Paired Macs you granted simulator control can view and drive this Mac\u{2019}s simulators.", &["ios", "remote"]),
    r(S::Simulator, "sim-settings-permission-mobile", "Share with Aiden On The Go", "Permissions", "Your paired phones can watch, tap, and shut down this Mac\u{2019}s simulators.", &["iphone", "android", "remote"]),
    r(S::Simulator, "sim-settings-auto-float-field", "Auto-show floating device", "Floating device", "Show a simulator in a small player over the chat when Aiden opens one.", &["picture in picture", "player"]),
    r(S::Simulator, "sim-check-versions-field", "Check device tool versions", "Helper tools", "Read the helper versions installed and running on this Mac and your SSH hosts.", &["expo-device-hub", "agent-device", "npm"]).under(SIM_TOOLS),
    r(S::Simulator, "sim-prune-field", "Prune old versions", "Helper tools", "Delete helper versions Aiden no longer uses.", &["clean up", "disk"]).under(SIM_TOOLS),
    r(S::Simulator, "sim-remove-field", "Remove installed tools", "Helper tools", "Turn every simulator permission off, stop the helpers, and delete their files.", &["uninstall", "delete"]),
    r(S::Simulator, "ssh-hosts-intro", "Simulators on other Macs", "SSH hosts", "Reach a Mac you can already SSH into.", &["ssh", "remote", "add ssh host"]),
    // Voice & Speech
    r(S::Voice, "voice-provider-field", "Where should your voice be processed?", "Use your voice", "Transcribe on this computer or with a connected provider.", &["microphone", "transcription", "on-device", "whisper", "speech to text"]),
    r(S::Voice, "voice-language-field", "Language", "Use your voice", "The language you speak.", &["microphone", "translate"]),
    r(S::Voice, "local-models-field", "Models", "On-device engine", "Download, remove, and choose your on-device transcription model.", &["whisper", "parakeet", "speech to text", "download"]).or("voice-provider-field"),
    r(S::Voice, "local-preload-field", "Load in advance", "On-device engine", "Load the model when Aiden starts, so the first dictation starts instantly.", &["preload", "startup"]).under(VOICE_ENGINE_FOLD).or("voice-provider-field"),
    r(S::Voice, "local-idle-unload-field", "Free memory when idle", "On-device engine", "Unload the model after a while without dictation.", &["unload", "ram"]).under(VOICE_ENGINE_FOLD).or("voice-provider-field"),
    r(S::Voice, "local-trim-silence-field", "Trim silence", "On-device engine", "Skip silence and split long recordings so every model can transcribe them.", &["quiet", "vad"]).under(VOICE_ENGINE_FOLD).or("voice-provider-field"),
    r(S::Voice, "dictation-hotkey-field", "Dictation hotkey", "Dictation shortcut", "The shortcut that starts dictation from any app.", &["global shortcut", "keyboard"]),
    r(S::Voice, "accessibility-field", "Accessibility access", "Dictation shortcut", "Lets Aiden paste dictated text into the focused text field.", &["permission", "paste"]).only(Platform::MacOs),
    r(S::Voice, "shortcut-behavior-field", "Shortcut behavior", "Dictation shortcut", "Press to start and stop, or hold to talk.", &["push to talk", "hold", "toggle"]),
    r(S::Voice, "silence-stop", "Stop after silence", "Dictation shortcut", "End a dictation when you stop talking.", &["automatic", "quiet"]).under(VOICE_CAPTURE_FOLD),
    r(S::Voice, "cleanup", "Clean up transcript", "Dictation", "Fix punctuation and filler words after dictation.", &["polish", "um", "grammar"]),
    r(S::Voice, "sounds", "Play sounds", "Dictation", "Play a sound when dictation starts and stops.", &["audio cue", "chime", "mute"]).under(VOICE_CAPTURE_FOLD),
    r(S::Voice, "dictation-vocabulary", "Custom words", "Vocabulary", "Names and terms dictation should listen for.", &["dictionary", "spelling"]).under(VOICE_VOCABULARY_FOLD),
    r(S::Voice, "dictation-dictionary", "Replacements", "Vocabulary", "Rewrites words dictation gets wrong in every transcript.", &["dictionary", "autocorrect", "spelling"]).under(VOICE_VOCABULARY_FOLD),
    r(S::Voice, "history-retention-field", "Keep dictations", "Dictation history", "How long dictations stay on this device.", &["retention", "delete", "privacy"]),
    r(S::Voice, "history-audio-field", "Keep recordings", "Dictation history", "Keep the audio of dictations so you can retry them.", &["audio", "retention", "privacy"]),
    r(S::Voice, "history-open-field", "Dictation history", "Dictation history", "Copy, retry, play, star or delete recent dictations.", &["transcripts", "recent"]),
    r(S::Tts, "tts-field-enabled", "Read aloud", "Text to Speech", "Hear the latest response when you press the speaker.", &["speech", "listen", "tts"]),
    r(S::Tts, "tts-field-credential-source", "Google API key", "Text to Speech", "Reuse your saved Google key, or save one used only for speech.", &["gemini", "credentials"]).under(TTS_OPTIONS_FOLD),
    r(S::Tts, "tts-field-model", "Speech model", "Text to Speech", "Flash is quality-oriented; Flash-Lite is the lower-cost alternative.", &["gemini", "read aloud"]).under(TTS_OPTIONS_FOLD),
    r(S::Tts, "tts-field-voice", "Voice", "Text to Speech", "The Gemini voice that reads replies.", &["read aloud", "speaker", "preview sample"]).under(TTS_OPTIONS_FOLD),
    r(S::Tts, "tts-field-delivery-style", "Delivery style", "Text to Speech", "A short preset applied as the speech style instruction.", &["read aloud", "tone"]).under(TTS_DELIVERY_FOLD),
    r(S::Tts, "tts-field-delivery-note", "Optional delivery note", "Text to Speech", "Your own instruction for how speech is delivered.", &["read aloud", "tone", "style"]).under(TTS_DELIVERY_FOLD),
    r(S::Tts, "tts-field-inline-code", "Read inline code", "Text to Speech", "Speak short inline names, commands, and flags literally.", &["read aloud"]).under(TTS_DELIVERY_FOLD),
    r(S::Tts, "tts-field-fenced-code", "Read fenced code blocks", "Text to Speech", "Off by default; skipped blocks are announced next to the speaker action.", &["read aloud"]).under(TTS_DELIVERY_FOLD),
    r(S::Tts, "tts-field-audio-retention", "Audio retention", "Text to Speech", "Generated speech is kept in a bounded session cache.", &["clear generated audio", "delete", "privacy"]),
    r(S::GeminiLive, "aiden-live-enabled-row", "Aiden Live", "Aiden Live", "Turns voice and on-screen actions on or off.", &["voice assistant", "real-time", "beta"]),
    r(S::GeminiLive, "aiden-live-button-row", "Show Live in the send button", "Aiden Live", "When the message box is empty, the send button starts Live.", &["composer", "orb"]),
    r(S::GeminiLive, "aiden-live-model-row", "Google Live model", "Aiden Live", "The model Live talks with.", &["gemini", "provider"]).under(LIVE_READINESS_FOLD),
    r(S::GeminiLive, "aiden-live-microphone-row", "Microphone", "Aiden Live", "Used only while a Live session is open.", &["permission", "microphone not working", "audio"]).under(LIVE_READINESS_FOLD),
    r(S::GeminiLive, "aiden-live-screen-accessibility-row", "Screen and Accessibility", "Aiden Live", "What lets Live see and act on your screen.", &["permission", "computer use", "screen recording"]).under(LIVE_READINESS_FOLD).or("aiden-live-microphone-row"),
    r(S::GeminiLive, "live-audio-input-row", "Input device", "Audio", "The microphone Live listens to.", &["microphone", "headset"]).under(LIVE_AUDIO_FOLD),
    r(S::GeminiLive, "live-audio-output-row", "Output device", "Audio", "Where Live's voice plays.", &["speaker", "headphones", "sound"]).under(LIVE_AUDIO_FOLD),
    r(S::GeminiLive, "live-audio-check-row", "Check audio", "Audio", "Test the speaker and look for new devices.", &["test speaker", "refresh devices", "sound"]).under(LIVE_AUDIO_FOLD),
    r(S::GeminiLive, "live-voice-row", "Voice", "Voice and look", "How Live sounds.", &["speaker", "accent"]).under(LIVE_LOOK_FOLD),
    r(S::GeminiLive, "live-speed-row", "Speaking speed", "Voice and look", "How fast Live talks.", &["faster", "slower", "rate"]).under(LIVE_LOOK_FOLD),
    r(S::GeminiLive, "live-colors-row", "Ribbon colours", "Voice and look", "The colours of the moving ribbon while Live runs.", &["colors", "theme"]).under(LIVE_LOOK_FOLD),
    r(S::GeminiLive, "live-chat-access-row", "Let Live use the open chat", "Access", "Live can read and write in the chat you have open.", &["context", "privacy"]),
    r(S::GeminiLive, "live-voice-approval-row", "Answer approvals by voice", "Access", "Say a phrase to allow or deny what Aiden asks.", &["allow", "deny", "phrases"]),
    r(S::GeminiLive, "aiden-live-app-control-row", "Let Live move through Aiden", "Access", "Live can open chats, pages and settings for you.", &["navigate", "app control"]),
    r(S::GeminiLive, "aiden-live-scheduled-row", "Scheduled tasks in Live", "Access", "Create or review one-time and recurring work by voice.", &["cron", "review"]),
    r(S::GeminiLive, "aiden-live-shortcut-row", "Global shortcut", "Access", "The Aiden shortcut starts Live or shows its controls.", &["hotkey", "keyboard"]),
    // Connections
    r(S::RemoteAccess, "remote-step-1", "Connect your phone", "Set up", "Choose where you'll use Aiden, then connect a device.", &["pair", "iphone", "android", "qr code", "aiden on the go", "tailscale", "local network"]).or("remote-add-device-row"),
    r(S::RemoteAccess, "remote-enable-row", "Enable Aiden Remote Access", "This computer", "Let paired devices use Aiden on this computer.", &["phone", "turn off", "aiden on the go"]),
    r(S::RemoteAccess, "remote-accept-requests-row", "Accept connection requests", "This computer", "Let nearby devices ask to pair with this computer.", &["pairing", "phone"]).under(REMOTE_COMPUTER),
    r(S::RemoteAccess, "remote-computer-name-row", "Computer name", "This computer", "The name paired devices see.", &["rename", "display name"]).under(REMOTE_COMPUTER),
    r(S::RemoteAccess, "remote-connection-mode-row", "Connection method", "Connection", "Choose local Wi-Fi, Tailscale, or both.", &["local network", "away from home"]),
    r(S::RemoteAccess, "remote-technical-details-row", "Technical details", "Connection", "The private API port and address.", &["port", "ip address", "url"]).under(REMOTE_CONNECTION),
    r(S::RemoteAccess, "remote-approved-folders-row", "Approved folders", "Workspace access", "The only folders paired devices can explore.", &["add folder", "roots", "phone"]).under(REMOTE_WORKSPACE),
    r(S::PeerHosts, "peer-add-computer-field", "Add a computer", "Control other devices", "Pair another computer you control from here.", &["add device", "pairing", "mac", "remote"]),
    r(S::OtherApps, "aiden-mcp-enable-row", "Let apps use Aiden", "MCP server", "Let Claude Code, Codex or another MCP app read your chats and work in them.", &["mcp server", "localhost", "port"]),
    r(S::OtherApps, "aiden-mcp-add-app", "Add app", "Apps", "Make an access token for another app.", &["mcp", "claude code", "codex", "token"]),
    // Appearance
    r(S::Appearance, "appearance-mode", "Theme mode", "Theme", "Use the light or dark look, or follow the system.", &["dark mode", "light mode", "system", "night"]),
    r(S::Appearance, "appearance-theme", "Themes", "Theme", "Pick the colors Aiden uses.", &["color", "palette", "slate", "berry", "moss", "paper", "midnight", "monochrome", "custom"]),
    r(S::Appearance, "appearance-work-details-row", "Work details", "Chat", "Choose how much tool activity to show.", &["verbose", "thinking", "compact", "tools"]),
    r(S::Appearance, "appearance-collapse-row", "When to collapse work details", "Chat details", "Choose when to automatically collapse work previews.", &["compact", "fold", "expand"]).under(CHAT_DETAILS),
    r(S::Appearance, "appearance-tool-activity-row", "Show tool activity", "Chat details", "In Bot chats, show the steps a Bot takes while it works.", &["bot steps"]).under(CHAT_DETAILS),
    r(S::Appearance, "appearance-browser-link-opening-row", "Open chat links in", "Chat", "Choose where links you click open.", &["browser", "external", "system browser", "url"]),
    r(S::Appearance, "appearance-busy-send-row", "Send behavior while busy", "Chat", "What Enter does while a response runs.", &["queue", "steer", "enter key"]),
    r(S::Appearance, "appearance-context-usage-row", "Show context usage in composer", "Chat details", "Show the token meter beside your message.", &["tokens", "context window", "meter"]).under(CHAT_DETAILS),
    r(S::Appearance, "appearance-inline-visuals-row", "Inline visuals", "Chat", "Let Aiden draw charts, diagrams, and interactive explainers in the chat.", &["charts", "diagrams", "genui"]),
    r(S::Appearance, "quick-chat-default-mode-row", "Default chat mode", "Quick Chat", "Where new floating Quick Chats start.", &["temporary", "mini window"]).under(QUICK_CHAT),
    r(S::Appearance, "quick-chat-keep-open-on-blur-row", "Keep mini-modal open when clicking outside", "Quick Chat", "Keep the floating conversation pinned while you switch to other apps.", &["pin", "floating", "always on top"]).under(QUICK_CHAT),
    r(S::Appearance, "appearance-chat-width-section", "Chat width", "Chat width", "How wide messages and the composer can grow.", &["narrow", "wide", "full", "layout", "column"]),
    r(S::Appearance, "appearance-sidebar-section", "Sidebar", "Sidebar", "Choose how the sidebar lists chats.", &["by workspace", "recent only", "inbox", "organize"]),
    r(S::Appearance, "appearance-sidebar-badge-row", "Show Needs you count", "Sidebar", "Show how many chats need you on the app icon.", &["dock badge", "notification", "inbox"]).or("appearance-sidebar-section"),
    r(S::Appearance, "appearance-system-title-bar-row", "Use system title bar", "Window", "Show your desktop's own title bar and menu bar instead of Aiden's window buttons.", &["decorations", "frame", "gnome", "kde"]).under(WINDOW).only(Platform::Linux),
    // Notifications
    r(S::Notifications, "notifications-previews-row", "Message previews", "Privacy", "Show a single-line summary in notification banners.", &["notifications", "banners", "alerts", "screen share", "lock screen", "hide"]),
    r(S::Notifications, "notifications-banner-preview-row", "Banner preview", "Privacy", "See how banners appear right now.", &["notifications", "sample"]),
    // Experiments
    r(S::Experiments, "experiments-chat-bubbles-field", "Chat bubbles", "Experiments", "Try the experimental turn-card deck layout in chats.", &["experimental", "beta", "cards", "turn deck", "bubbles"]),
    // Storage
    r(S::Storage, "storage-measure", "Measure again", "Disk use", "Work out how much disk Aiden uses.", &["disk space", "refresh", "size"]),
    r(S::Storage, "storage-category-threads", "Chats", "Disk use", "Space your chats take, and a way to delete old ones.", &["disk space", "delete a chat", "history"]).or("storage-measure"),
    r(S::Storage, "storage-category-artifacts", "Artifacts and images", "Disk use", "Space taken by files and images Aiden made.", &["disk space", "pictures"]).or("storage-measure"),
    r(S::Storage, "storage-category-browser", "Browser data", "Disk use", "Space taken by the built-in browser.", &["clear cache", "cookies", "disk space"]).or("storage-measure"),
    r(S::Storage, "storage-category-worktrees", "Worktrees", "Disk use", "Remove worktrees nobody has used in a while.", &["git", "clean up", "unused", "disk space"]).or("storage-measure"),
    r(S::Storage, "storage-category-models", "Voice and helper models", "Disk use", "Space taken by downloaded models.", &["whisper", "disk space"]).or("storage-measure"),
    r(S::Storage, "storage-category-logs", "Logs and diagnostics", "Disk use", "Clear logs Aiden no longer needs.", &["clean up", "clear", "disk space"]).or("storage-measure"),
    // About
    r(S::About, "about-software-update", "Software update", "Application", "Check for a new version of Aiden.", &["version", "upgrade", "check for updates", "restart"]),
    r(S::About, "about-onboarding", "Onboarding", "Application", "Reopen setup without deleting anything.", &["welcome", "first run", "setup"]),
    r(S::About, "about-usage-data-field", "Share anonymous usage and crash data", "Usage data", "Send app launches, daily use and crash reports with a random install ID.", &["analytics", "telemetry", "privacy", "tracking"]),
    r(S::About, "about-usage-whats-sent", "What\u{2019}s sent", "Usage data", "See exactly what usage data contains.", &["analytics", "telemetry", "privacy"]),
    r(S::About, "about-diagnostics-evidence", "Local evidence", "Diagnostics", "Reveal or export the diagnostic journal kept on this device.", &["logs", "export", "support"]).under(DIAGNOSTICS),
    r(S::About, "about-diagnostics-crash-capture", "Crash capture", "Diagnostics", "Keep local memory dumps until Aiden restarts.", &["crash dump", "debug"]).under(DIAGNOSTICS),
    r(S::About, "about-diagnostics-delete-field", "Delete diagnostic data", "Diagnostics", "Remove journals, aggregates, and crash dumps only.", &["logs", "clear"]),
    r(S::About, "about-reset-field", "Reset profile, providers and preferences", "Reset", "Remove this profile\u{2019}s setup, keys and sign-ins, then restart. Chats and projects stay.", &["factory reset", "start over", "erase"]),
];
