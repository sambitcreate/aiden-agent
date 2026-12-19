//! Which profile files each Rust app may write (master plan 4.7).
//!
//! The desktop app and `aiden-server` share one userData folder with the Electron app, which
//! is never running at the same time (see [`crate::singleton`]). Every write in a Rust crate
//! that targets the profile goes through [`WriteAllowlist::check`]; anything not listed is
//! read-only for both apps (v0.2 adds the diagnostics log, tool-output spills, the background-job
//! ledger, the empty-chat migration marker, the image-sweep marker, chat triage, the shared
//! memory database, the desktop interrupted-reply waits, the desktop terminal history, the MCP credential-cleanup journal, the
//! encrypted MCP OAuth sessions, and the desktop's diagnostic health counters, reference salt and
//! crash-dump pruning; v0.3 adds the desktop's scheduled tasks, scheduled run history, Apps
//! using Aiden chat provenance, follow-through state, pull request links, schedule watch state,
//! hooks, dictation history and captures, voice models, managed worktrees and inline-visual
//! artifacts).

use std::path::{Component, Path};

/// A file or family of files in userData or the portable root that a Rust app may write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProfileFile {
    /// `chats/index.json`.
    ChatIndex,
    /// `chats/<id>.json`.
    ChatDocument,
    /// `chats/.chat-transaction.<id>.pending`.
    ChatTransactionMarker,
    /// `chats/images/<shard>/<sha256>`.
    ChatImage,
    /// `chats/images/.sweep-needed` (a deleted or cleared chat may have left unused images, v0.2).
    ChatImageSweepMarker,
    /// `chat-read-markers.json`.
    ChatReadMarkers,
    /// `chat-triage.json` (archive, snooze and wake; triage writes are v0.2).
    ChatTriage,
    /// `interrupted-waits.json` (approvals and questions a reply was waiting on, offered again
    /// after a restart; desktop turns write it in v0.2).
    InterruptedWaits,
    /// `settings.json`.
    Settings,
    /// Local `config.json` (workspaces).
    LocalConfig,
    /// `~/.aiden/config.json`.
    PortableConfig,
    /// `provider-keys.json`.
    ProviderKeys,
    /// `pi-provider-credentials.json`.
    PiProviderCredentials,
    /// `provider-model-cache.json`.
    ProviderModelCache,
    /// `pi-provider-models.json`.
    PiProviderModels,
    /// `models-dev-display-cache.json`.
    ModelsDevDisplayCache,
    /// `main-window-state.json`.
    MainWindowState,
    /// `usage.json`.
    Usage,
    /// `spending.json`.
    Spending,
    /// `tool-approval-rules.json`.
    ToolApprovalRules,
    /// `approval-rules.json` (the Settings → Approvals rules page's device-local rules, v0.2) and
    /// its `approval-rules.json.unreadable-<stamp>` set-aside copy. Only the desktop edits them.
    ApprovalRulesPage,
    /// `aiden-remote-v1.json`.
    RemoteState,
    /// `aiden-remote-operations-v1.json`.
    RemoteOperations,
    /// `aiden-remote-streams-v1.json` and `aiden-remote-streams-v1-live.json`.
    RemoteStreamJournal,
    /// The Remote TLS leaf certificate and key (renewal).
    RemoteTlsLeaf,
    /// `aiden-rust.lock`.
    RustLock,
    /// `rust-ui-state.json`.
    RustUiState,
    /// `rust-runs/…`.
    RustRuns,
    /// `logs/<name>.log` and its rotations `<name>.log.<n>` (diagnostics journal, v0.2).
    DiagnosticLog,
    /// `tool-output-spills.json` (retained oversized tool output, v0.2).
    ToolOutputSpills,
    /// `background-jobs/running.json` (follow-through process ledger, v0.2).
    BackgroundJobs,
    /// `empty-workspace-chats-migration-v1.json` (one-time startup migration marker, v0.2).
    EmptyChatMigration,
    /// `prompt-section-key` and numbered spares `prompt-section-key.<n>` (per-device nonce key for `AGENTS.md` prompt framing, v0.2).
    PromptSectionKey,
    /// `~/.aiden/memory/memory-v1.sqlite` and its `-wal` / `-shm` files (v0.2).
    MemoryDatabase,
    /// `terminal-history/<sha256(workspaceId)>.log` (sanitized workspace terminal output, v0.2;
    /// `main/services/terminal-history.ts`). Only the desktop app runs terminals.
    TerminalHistory,
    /// `pending-mcp-credential-cleanup.json` (the durable MCP credential-cleanup journal, v0.2;
    /// `main/services/mcp-credential-cleanup.ts`). Only the desktop app saves or removes connectors.
    PendingMcpCredentialCleanup,
    /// `mcp-oauth.json` (encrypted MCP OAuth sessions, v0.2; `main/services/mcp-oauth-store.ts`).
    /// Only the desktop app signs in to connectors.
    McpOAuthSessions,
    /// `web-search-existing-auth-bindings.json` (the Web Search existing-provider-auth binding,
    /// v0.2; `main/services/web-search-auth-reuse-main.ts`). Owner-only, holds no secret; only the
    /// desktop app's Settings → Web Search consents or revokes.
    WebSearchExistingAuthBindings,
    /// `logs/diagnostic-health.json` and its atomic-publish temporaries
    /// `diagnostic-health.json.<uuid>.tmp` (90-day closed-outcome counters, owner-only, v0.2;
    /// `main/services/diagnostic-health.ts`). Only the desktop app keeps the health store.
    DiagnosticHealth,
    /// `logs/diagnostic-ref-salt` (per-install 64-hex reference salt, 0600, v0.2;
    /// `main/services/diagnostic-ref-salt.ts`). Only the desktop app binds it to its journal.
    DiagnosticRefSalt,
    /// `Crashpad/**/<name>.dmp` (local crash dumps: chmod 0600, age/count pruning and Settings →
    /// About deletion only, never created or rewritten; `main/services/diagnostic-support.ts`).
    CrashDump,
    /// `analytics-pending-crash.json` (+ its `analytics-pending-crash.json.<pid>.tmp` publish
    /// temporary) and `analytics-run.marker`: the sanitized pending crash record and the
    /// clean-exit run marker (v0.3, `main/services/analytics/analytics-crash.ts`). Desktop only.
    AnalyticsCrashState,
    /// `schedules.json` (scheduled tasks; `main/services/schedule-store.ts` `DataStore`, v0.3,
    /// plan 4.7). NOTE R-sched-C: only the desktop app edits and runs schedules.
    ScheduledTasks,
    /// `schedule-runs.json` (scheduled run history; `main/services/schedule-store.ts`, v0.3,
    /// plan 4.7). Desktop only.
    ScheduledRuns,
    /// `aiden-mcp-chat-provenance.json` (which app using Aiden started a chat;
    /// `main/services/aiden-remote-service-main.ts` `MCP_PROVENANCE_FILE`, v0.3, plan 4.7).
    /// Desktop only: it hosts Settings → Connections → Apps using Aiden.
    McpChatProvenance,
    /// `follow-through/**` (`state.json` and its publish temporary: pull request follows,
    /// check-backs and goals; `main/services/follow-through/follow-through-main.ts`, v0.3).
    /// Desktop only.
    FollowThroughState,
    /// `chat-pull-requests/**` (pull requests linked to chats;
    /// `main/services/chat-pull-request-service-main.ts`, v0.3 GitHub). Desktop only.
    ChatPullRequests,
    /// `scheduled-task-check-state/**` (watch triggers' last-seen state;
    /// `main/services/scheduled-task-triggers-main.ts` `checkStateDir`, v0.3). Desktop only.
    ScheduledTaskCheckState,
    /// `scheduled-task-triggers.json` (trigger bookkeeping: fingerprints/revisions, seen event
    /// ids, the last run and today's count, a held event, running receipts, a watch's check
    /// state; `main/services/scheduled-task-triggers-store.ts` `SCHEDULED_TASK_TRIGGERS_FILE`,
    /// v0.3). Desktop only.
    ScheduledTaskTriggers,
    /// `hooks/**` (the hooks root: approvals and the per-hook trust records;
    /// `main/index.ts` hooks root, v0.3). Desktop only.
    Hooks,
    /// `dictation-history/**` (saved dictations and their recordings;
    /// `main/services/dictation-history.ts`, v0.3 voice). Desktop only.
    DictationHistory,
    /// `dictation-captures/**`: the recording being transcribed and the cue sounds. Rust-only
    /// (Electron records in the renderer); Electron never reads it. Desktop only, v0.3.
    DictationCaptures,
    /// `voice-models/**` (on-device speech models, downloaded only on an explicit user action;
    /// `main/services/local-speech-models.ts` `root`, v0.3). Desktop only.
    VoiceModels,
    /// `worktrees/**`, `worktree-snapshots/**` and `first-message-worktrees.json` (managed
    /// worktrees, deleted-worktree snapshots and the first-message worktree ledger;
    /// `main/services/storage-profile-inventory.ts` layout, v0.3). Desktop only.
    ManagedWorktrees,
    /// `generative-ui-artifacts.json` (staged inline-visual artifacts;
    /// `main/services/generative-ui-artifact-store.ts`, v0.3). Desktop only.
    GenerativeUiArtifacts,
    /// `paired-hosts.json` (paired-computer registry, encrypted; `peer-host-service-main.ts`; v0.4),
    /// and the plaintext `peer-hosts.json` an earlier Rust build wrote, which is imported and deleted.
    /// Desktop only.
    PeerHosts,
    /// `peer-pending-requests.json` (durable remote-chat mutation intents, encrypted;
    /// `peer-intent-store-main.ts`; v0.4), and the plaintext `peer-intents.json` an earlier Rust
    /// build wrote, which is imported and deleted. Desktop only.
    PeerIntents,
    /// `aiden-remote-pairing-requests-v1.json` ("Accept connection requests" toggle; v0.4). Desktop only.
    RemotePairingRequestSettings,
    /// `subagent-runs-v2/**` (v0.4 subagent V2 run store). Desktop only.
    SubagentRunsV2,
    /// Bots (v0.5): `bots.json`, `bots/**` (sessions, memory, rules, routines), `bot-service/**`
    /// (access policy, key, journal, managed folders, pauses; `BOT_SERVICE_DIRECTORY`),
    /// `bot-avatar-store/**` and the per-feature `bot-*.json` files. Desktop only.
    BotState,
    /// Telegram (v0.5): `telegram.json`, `telegram-runtime.json`, `telegram-threads.json`,
    /// `telegram-bot-bindings.json` and `telegram-bot-outbox/**`. Desktop only.
    TelegramState,
    /// Design Studio assets (v0.6): `studio-assets/**` (`assets-v1.sqlite` and its `-wal`/`-shm`
    /// sidecars plus stored asset files; `aiden-studio` store opened by the desktop design runtime).
    StudioAssets,
    /// Design canvas store (v0.6): `design-canvases/**` (`<workspaceId>.json`, the `.layout-v3`
    /// marker/pending pointer and corrupt copies) and its pre-v3 sibling backup folder
    /// `design-canvases-v2-backup/**`. Desktop only.
    DesignCanvases,
    /// Create Images (v0.7): `create-images/**` (`index.json`, `workflows/<id>.json`, the run
    /// ledger `runs-v1.sqlite` with its `-wal`/`-shm` sidecars, and the `.<name>.<uuid>.tmp`
    /// staging files). Desktop only.
    CreateImages,
    /// `image-generation-settings.json` (Settings → Image Generation: enabled, fetched and custom
    /// models; holds no key) and its `.image-generation-settings.json.<uuid>.tmp` publish
    /// temporary; `main/services/image-generation/settings-store.ts`, v0.7. Desktop only.
    ImageGenerationSettings,
    /// `app-control-operations.json`: the settings changes made from chat (v0.7). Desktop only.
    AppControlOperations,
    /// A workspace file changed by an approved tool call.
    WorkspaceFile,
}

/// What an app may do with a [`ProfileFile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteGrant {
    /// The app may write it.
    Allowed,
    /// Server only: an OAuth token refresh may rewrite the credential entry, nothing else.
    OAuthRefreshOnly,
    /// Server only: the pinned pi.dev model overlay refresh may rewrite it, nothing else.
    OverlayOnly,
    /// Only with a tool approval for that file.
    PerApproval,
    /// The app must not write it.
    Denied,
}

impl WriteGrant {
    /// Whether some write is possible (possibly narrowed).
    pub const fn is_writable(self) -> bool {
        !matches!(self, Self::Denied)
    }
}

/// Which Rust app is asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppRole {
    /// The Rune desktop app.
    Desktop,
    /// `aiden-server` (Remote host).
    Server,
}

/// The plan 4.7 table for one app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteAllowlist {
    role: AppRole,
}

impl WriteAllowlist {
    /// The desktop app's grants.
    pub const fn desktop() -> Self {
        Self { role: AppRole::Desktop }
    }

    /// `aiden-server`'s grants.
    pub const fn server() -> Self {
        Self { role: AppRole::Server }
    }

    /// The app this list is for.
    pub const fn role(self) -> AppRole {
        self.role
    }

    /// The grant for `file`.
    pub const fn grant(self, file: ProfileFile) -> WriteGrant {
        use ProfileFile as F;
        use WriteGrant::{Allowed, Denied, OAuthRefreshOnly, OverlayOnly, PerApproval};
        let desktop = matches!(self.role, AppRole::Desktop);
        match file {
            F::ChatIndex | F::ChatDocument | F::ChatTransactionMarker | F::ChatImage | F::ChatImageSweepMarker => {
                Allowed
            }
            // Both apps arm the snooze wake timer and write archive/snooze changes.
            F::ChatTriage => Allowed,
            F::InterruptedWaits => {
                if desktop {
                    Allowed
                } else {
                    Denied
                }
            }
            // The Remote host records read markers for paired devices (`POST /chats/{id}/read`);
            // the desktop keeps the same store.
            F::ChatReadMarkers => Allowed,
            F::Settings | F::LocalConfig | F::PortableConfig | F::MainWindowState => {
                if desktop {
                    Allowed
                } else {
                    Denied
                }
            }
            F::ProviderKeys | F::PiProviderCredentials => {
                if desktop {
                    Allowed
                } else {
                    OAuthRefreshOnly
                }
            }
            F::ProviderModelCache | F::PiProviderModels | F::ModelsDevDisplayCache => {
                if desktop {
                    Allowed
                } else {
                    OverlayOnly
                }
            }
            F::Usage | F::Spending | F::ToolApprovalRules | F::RustLock | F::RustRuns => Allowed,
            // v0.2 writers shared with Electron's formats: both apps run turns and tools.
            F::DiagnosticLog | F::ToolOutputSpills | F::BackgroundJobs | F::PromptSectionKey | F::MemoryDatabase => {
                Allowed
            }
            F::EmptyChatMigration | F::TerminalHistory => {
                if desktop {
                    Allowed
                } else {
                    Denied
                }
            }
            F::PendingMcpCredentialCleanup
            | F::McpOAuthSessions
            | F::ApprovalRulesPage
            | F::WebSearchExistingAuthBindings
            | F::DiagnosticHealth
            | F::DiagnosticRefSalt
            | F::CrashDump
            | F::AnalyticsCrashState
            // NOTE R-sched-C: v0.3 desktop-only scheduled tasks and Apps using Aiden (plan 4.7).
            | F::ScheduledTasks
            | F::ScheduledRuns
            | F::McpChatProvenance
            // v0.3 desktop-only stores (plan 4.7): check-backs and goals, pull requests,
            // schedule watches, hooks, dictation, voice models, managed worktrees, inline visuals.
            | F::FollowThroughState
            | F::ChatPullRequests
            | F::ScheduledTaskCheckState
            | F::ScheduledTaskTriggers
            | F::Hooks
            | F::DictationHistory
            | F::DictationCaptures
            | F::VoiceModels
            | F::ManagedWorktrees
            | F::GenerativeUiArtifacts
            // v0.4 desktop-only stores (plan 4.7): paired computers, durable peer intents,
            // pairing-request acceptance toggle, and subagent V2 runs.
            | F::PeerHosts
            | F::PeerIntents
            | F::RemotePairingRequestSettings
            | F::SubagentRunsV2
            // v0.5 desktop-only stores: Bots and Telegram.
            | F::BotState
            | F::TelegramState
            // v0.6 desktop-only stores: Design Studio assets and the design canvas store.
            | F::StudioAssets
            | F::DesignCanvases
            // v0.7 desktop-only stores: Create Images and the image-generation settings.
            | F::CreateImages
            | F::ImageGenerationSettings
            | F::AppControlOperations => {
                if desktop {
                    Allowed
                } else {
                    Denied
                }
            }
            // v0.2 desktop-hosted Remote (D16, §10): both desktop (when enabled) and server write Remote state.
            F::RemoteState | F::RemoteOperations | F::RemoteStreamJournal | F::RemoteTlsLeaf => Allowed,
            F::RustUiState => {
                if desktop {
                    Allowed
                } else {
                    Denied
                }
            }
            F::WorkspaceFile => PerApproval,
        }
    }

    /// The grant for a path, classified against the profile's folders. Paths outside both
    /// folders are workspace files ([`WriteGrant::PerApproval`]); unknown profile paths are
    /// [`WriteGrant::Denied`].
    pub fn check(self, path: &Path, user_data: &Path, config_dir: &Path) -> WriteGrant {
        match classify(path, user_data, config_dir) {
            Classified::Known(file) => self.grant(file),
            Classified::UnknownProfileFile => WriteGrant::Denied,
            Classified::Outside => self.grant(ProfileFile::WorkspaceFile),
        }
    }
}

/// Where a path falls relative to the profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Classified {
    /// A listed profile file.
    Known(ProfileFile),
    /// Inside userData or the portable root but not listed (read-only in v0.1).
    UnknownProfileFile,
    /// Outside both folders.
    Outside,
}

fn parts(path: &Path) -> Option<Vec<&str>> {
    path.components()
        .map(|c| match c {
            Component::Normal(p) => p.to_str(),
            _ => None,
        })
        .collect()
}

/// Classify `path` (absolute, already normalized) against userData and the portable root.
pub fn classify(path: &Path, user_data: &Path, config_dir: &Path) -> Classified {
    use ProfileFile as F;
    if let Ok(rest) = path.strip_prefix(config_dir) {
        return match parts(rest).as_deref() {
            Some(["config.json"]) => Classified::Known(F::PortableConfig),
            Some(["memory", "memory-v1.sqlite" | "memory-v1.sqlite-wal" | "memory-v1.sqlite-shm"]) => {
                Classified::Known(F::MemoryDatabase)
            }
            _ => Classified::UnknownProfileFile,
        };
    }
    let Ok(rest) = path.strip_prefix(user_data) else {
        return Classified::Outside;
    };
    let Some(parts) = parts(rest) else {
        return Classified::UnknownProfileFile;
    };
    let file = match parts.as_slice() {
        ["chats", "index.json"] => F::ChatIndex,
        ["chats", "images", shard, digest]
            if shard.len() == 2 && digest.len() == 64 && digest.starts_with(shard) && is_lower_hex(digest) =>
        {
            F::ChatImage
        }
        ["chats", "images", ".sweep-needed"] => F::ChatImageSweepMarker,
        ["chats", name] if name.starts_with(".chat-transaction.") && name.ends_with(".pending") => {
            F::ChatTransactionMarker
        }
        ["chats", name] if name.ends_with(".json") && !name.starts_with('.') => F::ChatDocument,
        ["chat-read-markers.json"] => F::ChatReadMarkers,
        ["chat-triage.json"] => F::ChatTriage,
        ["interrupted-waits.json"] => F::InterruptedWaits,
        ["settings.json"] => F::Settings,
        ["config.json"] => F::LocalConfig,
        ["provider-keys.json"] => F::ProviderKeys,
        ["pi-provider-credentials.json"] => F::PiProviderCredentials,
        ["provider-model-cache.json"] => F::ProviderModelCache,
        ["pi-provider-models.json"] => F::PiProviderModels,
        ["models-dev-display-cache.json"] => F::ModelsDevDisplayCache,
        ["main-window-state.json"] => F::MainWindowState,
        ["usage.json"] => F::Usage,
        ["spending.json"] => F::Spending,
        ["tool-approval-rules.json"] => F::ToolApprovalRules,
        ["approval-rules.json"] => F::ApprovalRulesPage,
        [name] if name.strip_prefix("approval-rules.json.unreadable-").is_some_and(|stamp| !stamp.is_empty()) => {
            F::ApprovalRulesPage
        }
        ["aiden-remote-v1.json"] => F::RemoteState,
        ["aiden-remote-operations-v1.json"] => F::RemoteOperations,
        ["aiden-remote-streams-v1.json" | "aiden-remote-streams-v1-live.json"] => F::RemoteStreamJournal,
        ["aiden-remote-tls" | "aiden-remote-identity", ..] => F::RemoteTlsLeaf,
        ["aiden-rust.lock"] => F::RustLock,
        ["rust-ui-state.json"] => F::RustUiState,
        ["rust-runs", _, ..] => F::RustRuns,
        ["logs", "diagnostic-health.json"] => F::DiagnosticHealth,
        ["logs", name] if is_diagnostic_health_temporary(name) => F::DiagnosticHealth,
        ["logs", "diagnostic-ref-salt"] => F::DiagnosticRefSalt,
        ["logs", name] if is_diagnostic_log_name(name) => F::DiagnosticLog,
        ["Crashpad", .., name] if name.ends_with(".dmp") && !name.starts_with('.') => F::CrashDump,
        ["analytics-pending-crash.json" | "analytics-run.marker"] => F::AnalyticsCrashState,
        [name] if is_pending_crash_temporary(name) => F::AnalyticsCrashState,
        ["tool-output-spills.json"] => F::ToolOutputSpills,
        ["background-jobs", "running.json"] => F::BackgroundJobs,
        ["empty-workspace-chats-migration-v1.json"] => F::EmptyChatMigration,
        ["terminal-history", name] if name.len() == 68 && name.ends_with(".log") && is_lower_hex(&name[..64]) => {
            F::TerminalHistory
        }
        ["pending-mcp-credential-cleanup.json"] => F::PendingMcpCredentialCleanup,
        ["mcp-oauth.json"] => F::McpOAuthSessions,
        ["web-search-existing-auth-bindings.json"] => F::WebSearchExistingAuthBindings,
        // NOTE R-sched-C: v0.3 rows (plan 4.7).
        ["schedules.json"] => F::ScheduledTasks,
        ["schedule-runs.json"] => F::ScheduledRuns,
        ["aiden-mcp-chat-provenance.json"] => F::McpChatProvenance,
        ["follow-through", _, ..] => F::FollowThroughState,
        ["chat-pull-requests", _, ..] => F::ChatPullRequests,
        ["scheduled-task-check-state", _, ..] => F::ScheduledTaskCheckState,
        ["scheduled-task-triggers.json"] => F::ScheduledTaskTriggers,
        ["hooks", _, ..] => F::Hooks,
        ["dictation-history", _, ..] => F::DictationHistory,
        ["dictation-captures", _, ..] => F::DictationCaptures,
        ["voice-models", _, ..] => F::VoiceModels,
        ["worktrees" | "worktree-snapshots", _, ..] | ["first-message-worktrees.json"] => F::ManagedWorktrees,
        ["generative-ui-artifacts.json"] => F::GenerativeUiArtifacts,
        ["paired-hosts.json" | "peer-hosts.json"] => F::PeerHosts,
        ["peer-pending-requests.json" | "peer-intents.json"] => F::PeerIntents,
        ["aiden-remote-pairing-requests-v1.json"] => F::RemotePairingRequestSettings,
        ["subagent-runs-v2", _, ..] => F::SubagentRunsV2,
        ["bots" | "bot-service" | "bot-avatar-store", _, ..]
        | [
            "bots.json"
            | "bot-bubbles.json"
            | "bot-chat-places.json"
            | "bot-connection-dismissals.json"
            | "bot-creation-keys.json"
            | "bot-folder-grants.json"
            | "bot-legacy-transcripts-wiped.json"
            | "bot-resume-journal.json"
            | "bot-run-meta.json",
        ] => F::BotState,
        ["telegram-bot-outbox", _, ..]
        | ["telegram.json" | "telegram-runtime.json" | "telegram-threads.json" | "telegram-bot-bindings.json"] => {
            F::TelegramState
        }
        ["studio-assets", _, ..] => F::StudioAssets,
        ["design-canvases", _, ..] | ["design-canvases-v2-backup", _, ..] => F::DesignCanvases,
        ["create-images", _, ..] => F::CreateImages,
        ["image-generation-settings.json"] => F::ImageGenerationSettings,
        ["app-control-operations.json"] => F::AppControlOperations,
        [name] if is_image_generation_settings_temporary(name) => F::ImageGenerationSettings,
        [name] if is_prompt_section_key_name(name) => F::PromptSectionKey,
        _ => return Classified::UnknownProfileFile,
    };
    Classified::Known(file)
}

/// `analytics-pending-crash.json.<pid>.tmp` (the pending crash record's atomic-publish temporary).
fn is_pending_crash_temporary(name: &str) -> bool {
    name.strip_prefix("analytics-pending-crash.json.")
        .and_then(|rest| rest.strip_suffix(".tmp"))
        .is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()))
}

/// `.image-generation-settings.json.<uuid>.tmp` (the settings store's atomic-publish temporary).
fn is_image_generation_settings_temporary(name: &str) -> bool {
    name.strip_prefix(".image-generation-settings.json.")
        .and_then(|rest| rest.strip_suffix(".tmp"))
        .is_some_and(|id| id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
}

/// `<name>.log` or a rotation `<name>.log.<n>` (the diagnostics journal rotates in place).
fn is_diagnostic_log_name(name: &str) -> bool {
    if name.starts_with('.') {
        return false;
    }
    if name.ends_with(".log") {
        return true;
    }
    match name.rsplit_once(".log.") {
        Some((stem, index)) => !stem.is_empty() && !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()),
        None => false,
    }
}

/// `diagnostic-health.json.<uuid>.tmp`: the health store's `create_new` publish temporary.
fn is_diagnostic_health_temporary(name: &str) -> bool {
    name.strip_prefix("diagnostic-health.json.").and_then(|rest| rest.strip_suffix(".tmp")).is_some_and(|uuid| {
        uuid.len() == 36 && uuid.bytes().all(|b| b == b'-' || b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// `prompt-section-key` or a numbered spare `prompt-section-key.<n>` (`main/services/prompt-section-secret.ts`).
fn is_prompt_section_key_name(name: &str) -> bool {
    if name == "prompt-section-key" {
        return true;
    }
    match name.strip_prefix("prompt-section-key.") {
        // `KEY_SLOTS = 8`: the key file, then spares `.1` through `.7`.
        Some(slot) => matches!(slot, "1" | "2" | "3" | "4" | "5" | "6" | "7"),
        None => false,
    }
}

fn is_lower_hex(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProfileFile as F;
    use WriteGrant::*;

    /// Plan 4.7, row by row: (file, desktop, server).
    const TABLE: &[(ProfileFile, WriteGrant, WriteGrant)] = &[
        (F::ChatIndex, Allowed, Allowed),
        (F::ChatDocument, Allowed, Allowed),
        (F::ChatTransactionMarker, Allowed, Allowed),
        (F::ChatImage, Allowed, Allowed),
        (F::ChatImageSweepMarker, Allowed, Allowed),
        (F::ChatReadMarkers, Allowed, Allowed),
        (F::ChatTriage, Allowed, Allowed),
        (F::InterruptedWaits, Allowed, Denied),
        (F::Settings, Allowed, Denied),
        (F::LocalConfig, Allowed, Denied),
        (F::PortableConfig, Allowed, Denied),
        (F::ProviderKeys, Allowed, OAuthRefreshOnly),
        (F::PiProviderCredentials, Allowed, OAuthRefreshOnly),
        (F::ProviderModelCache, Allowed, OverlayOnly),
        (F::PiProviderModels, Allowed, OverlayOnly),
        (F::ModelsDevDisplayCache, Allowed, OverlayOnly),
        (F::MainWindowState, Allowed, Denied),
        (F::Usage, Allowed, Allowed),
        (F::Spending, Allowed, Allowed),
        (F::ToolApprovalRules, Allowed, Allowed),
        (F::RemoteState, Allowed, Allowed),
        (F::RemoteOperations, Allowed, Allowed),
        (F::RemoteStreamJournal, Allowed, Allowed),
        (F::RemoteTlsLeaf, Allowed, Allowed),
        (F::RustLock, Allowed, Allowed),
        (F::RustUiState, Allowed, Denied),
        (F::RustRuns, Allowed, Allowed),
        (F::DiagnosticLog, Allowed, Allowed),
        (F::ToolOutputSpills, Allowed, Allowed),
        (F::BackgroundJobs, Allowed, Allowed),
        (F::EmptyChatMigration, Allowed, Denied),
        (F::PromptSectionKey, Allowed, Allowed),
        (F::MemoryDatabase, Allowed, Allowed),
        (F::TerminalHistory, Allowed, Denied),
        (F::PendingMcpCredentialCleanup, Allowed, Denied),
        (F::McpOAuthSessions, Allowed, Denied),
        (F::ApprovalRulesPage, Allowed, Denied),
        (F::WebSearchExistingAuthBindings, Allowed, Denied),
        (F::DiagnosticHealth, Allowed, Denied),
        (F::DiagnosticRefSalt, Allowed, Denied),
        (F::CrashDump, Allowed, Denied),
        (F::AnalyticsCrashState, Allowed, Denied),
        // Plan 4.7 v0.3 rows: `schedules.json`, `schedule-runs.json`, `aiden-mcp-chat-provenance.json`.
        (F::ScheduledTasks, Allowed, Denied),
        (F::ScheduledRuns, Allowed, Denied),
        (F::McpChatProvenance, Allowed, Denied),
        // Plan 4.7 v0.3 desktop-only stores.
        (F::FollowThroughState, Allowed, Denied),
        (F::ChatPullRequests, Allowed, Denied),
        (F::ScheduledTaskCheckState, Allowed, Denied),
        (F::ScheduledTaskTriggers, Allowed, Denied),
        (F::Hooks, Allowed, Denied),
        (F::DictationHistory, Allowed, Denied),
        (F::DictationCaptures, Allowed, Denied),
        (F::VoiceModels, Allowed, Denied),
        (F::ManagedWorktrees, Allowed, Denied),
        (F::GenerativeUiArtifacts, Allowed, Denied),
        // Plan 4.7 v0.5 desktop-only stores.
        (F::BotState, Allowed, Denied),
        (F::TelegramState, Allowed, Denied),
        // Plan 4.7 v0.6 desktop-only stores: Design Studio assets and design canvases.
        (F::StudioAssets, Allowed, Denied),
        (F::DesignCanvases, Allowed, Denied),
        // Plan 4.7 v0.7 desktop-only stores: Create Images and image-generation settings.
        (F::CreateImages, Allowed, Denied),
        (F::ImageGenerationSettings, Allowed, Denied),
        (F::AppControlOperations, Allowed, Denied),
        (F::WorkspaceFile, PerApproval, PerApproval),
    ];

    #[test]
    fn grants_match_the_plan_table() {
        for &(file, desktop, server) in TABLE {
            assert_eq!(WriteAllowlist::desktop().grant(file), desktop, "{file:?} desktop");
            assert_eq!(WriteAllowlist::server().grant(file), server, "{file:?} server");
        }
    }

    #[test]
    fn paths_classify_into_the_table() {
        let ud = Path::new("/u/Aiden Agent");
        let cfg = Path::new("/h/.aiden");
        let digest = format!("ab{}", "0".repeat(62));
        let cases = [
            (ud.join("chats/index.json"), Classified::Known(F::ChatIndex)),
            (ud.join("chats/c1.json"), Classified::Known(F::ChatDocument)),
            (ud.join("chats/.chat-transaction.c1.pending"), Classified::Known(F::ChatTransactionMarker)),
            (ud.join(format!("chats/images/ab/{digest}")), Classified::Known(F::ChatImage)),
            (ud.join("chats/images/.sweep-needed"), Classified::Known(F::ChatImageSweepMarker)),
            (ud.join("chats/images/ab/.sweep-needed"), Classified::UnknownProfileFile),
            (ud.join("chat-triage.json"), Classified::Known(F::ChatTriage)),
            (ud.join("interrupted-waits.json"), Classified::Known(F::InterruptedWaits)),
            (ud.join("interrupted-waits.json.bak"), Classified::UnknownProfileFile),
            (ud.join("settings.json"), Classified::Known(F::Settings)),
            (ud.join("config.json"), Classified::Known(F::LocalConfig)),
            (cfg.join("config.json"), Classified::Known(F::PortableConfig)),
            (cfg.join("README.md"), Classified::UnknownProfileFile),
            // Plan 4.7 v0.3: the desktop writes the TS schedule store's and MCP provenance files.
            (ud.join("schedules.json"), Classified::Known(F::ScheduledTasks)),
            (ud.join("schedule-runs.json"), Classified::Known(F::ScheduledRuns)),
            (ud.join("aiden-mcp-chat-provenance.json"), Classified::Known(F::McpChatProvenance)),
            (ud.join("schedules.json.bak"), Classified::UnknownProfileFile),
            (ud.join("bots.json"), Classified::Known(F::BotState)),
            (ud.join("bots/runtime.lock"), Classified::Known(F::BotState)),
            (ud.join("bot-service/bot-capabilities.json"), Classified::Known(F::BotState)),
            (ud.join("bot-run-meta.json"), Classified::Known(F::BotState)),
            (ud.join("bot-unknown.json"), Classified::UnknownProfileFile),
            (cfg.join("bots.json"), Classified::UnknownProfileFile),
            (ud.join("telegram.json"), Classified::Known(F::TelegramState)),
            (ud.join("telegram-bot-outbox/o1.json"), Classified::Known(F::TelegramState)),
            (ud.join("studio-assets/assets-v1.sqlite"), Classified::Known(F::StudioAssets)),
            (ud.join("studio-assets/assets-v1.sqlite-wal"), Classified::Known(F::StudioAssets)),
            (ud.join("studio-assets"), Classified::UnknownProfileFile),
            (cfg.join("studio-assets/assets-v1.sqlite"), Classified::UnknownProfileFile),
            (ud.join("design-canvases/.layout-v3"), Classified::Known(F::DesignCanvases)),
            (ud.join("design-canvases/ws-1.json"), Classified::Known(F::DesignCanvases)),
            (ud.join("design-canvases-v2-backup/ws-1.json"), Classified::Known(F::DesignCanvases)),
            (cfg.join("design-canvases/ws-1.json"), Classified::UnknownProfileFile),
            (ud.join("create-images/index.json"), Classified::Known(F::CreateImages)),
            (ud.join("create-images/workflows/wf-1.json"), Classified::Known(F::CreateImages)),
            (ud.join("create-images/runs-v1.sqlite-wal"), Classified::Known(F::CreateImages)),
            (
                ud.join("create-images/workflows/.wf-1.json.0b6f3c1e-5d2a-4c8e-9f10-123456789abc.tmp"),
                Classified::Known(F::CreateImages),
            ),
            (ud.join("create-images"), Classified::UnknownProfileFile),
            (cfg.join("create-images/index.json"), Classified::UnknownProfileFile),
            (ud.join("image-generation-settings.json"), Classified::Known(F::ImageGenerationSettings)),
            (
                ud.join(".image-generation-settings.json.0b6f3c1e-5d2a-4c8e-9f10-123456789abc.tmp"),
                Classified::Known(F::ImageGenerationSettings),
            ),
            (ud.join(".image-generation-settings.json.x.tmp"), Classified::UnknownProfileFile),
            (ud.join("image-generation-settings.json.bak"), Classified::UnknownProfileFile),
            (cfg.join("image-generation-settings.json"), Classified::UnknownProfileFile),
            (ud.join("app-control-operations.json"), Classified::Known(F::AppControlOperations)),
            (cfg.join("schedules.json"), Classified::UnknownProfileFile),
            (ud.join("SingletonLock"), Classified::UnknownProfileFile),
            (ud.join("rust-runs/r1/log.jsonl"), Classified::Known(F::RustRuns)),
            (ud.join("logs/aiden.log"), Classified::Known(F::DiagnosticLog)),
            (ud.join("logs/crash.dmp"), Classified::UnknownProfileFile),
            (ud.join("logs/aiden-dev.log.1"), Classified::Known(F::DiagnosticLog)),
            (ud.join("logs/aiden.log.x"), Classified::UnknownProfileFile),
            (ud.join("tool-output-spills.json"), Classified::Known(F::ToolOutputSpills)),
            (ud.join("background-jobs/running.json"), Classified::Known(F::BackgroundJobs)),
            (ud.join("empty-workspace-chats-migration-v1.json"), Classified::Known(F::EmptyChatMigration)),
            (ud.join("prompt-section-key"), Classified::Known(F::PromptSectionKey)),
            (ud.join("prompt-section-key.1"), Classified::Known(F::PromptSectionKey)),
            (ud.join("prompt-section-key.bad"), Classified::UnknownProfileFile),
            (ud.join("prompt-section-key.7"), Classified::Known(F::PromptSectionKey)),
            (ud.join("prompt-section-key.8"), Classified::UnknownProfileFile),
            (ud.join("prompt-section-key.01"), Classified::UnknownProfileFile),
            (cfg.join("memory/memory-v1.sqlite-wal"), Classified::Known(F::MemoryDatabase)),
            (ud.join("memory/memory-v1.sqlite"), Classified::UnknownProfileFile),
            (ud.join(format!("terminal-history/{}.log", "a".repeat(64))), Classified::Known(F::TerminalHistory)),
            (ud.join("terminal-history/notes.log"), Classified::UnknownProfileFile),
            (ud.join(format!("terminal-history/{}.txt", "a".repeat(64))), Classified::UnknownProfileFile),
            (ud.join("pending-mcp-credential-cleanup.json"), Classified::Known(F::PendingMcpCredentialCleanup)),
            (ud.join("pending-mcp-credential-cleanup.json.1"), Classified::UnknownProfileFile),
            (ud.join("mcp-oauth.json"), Classified::Known(F::McpOAuthSessions)),
            (ud.join("approval-rules.json"), Classified::Known(F::ApprovalRulesPage)),
            (ud.join("approval-rules.json.unreadable-1765000000000"), Classified::Known(F::ApprovalRulesPage)),
            (ud.join("approval-rules.json.unreadable-"), Classified::UnknownProfileFile),
            (ud.join("web-search-existing-auth-bindings.json"), Classified::Known(F::WebSearchExistingAuthBindings)),
            (cfg.join("web-search-existing-auth-bindings.json"), Classified::UnknownProfileFile),
            (ud.join("logs/diagnostic-health.json"), Classified::Known(F::DiagnosticHealth)),
            (
                ud.join("logs/diagnostic-health.json.0b6f3c1e-5d2a-4c8e-9f10-123456789abc.tmp"),
                Classified::Known(F::DiagnosticHealth),
            ),
            (ud.join("logs/diagnostic-health.json.tmp"), Classified::UnknownProfileFile),
            (ud.join("diagnostic-health.json"), Classified::UnknownProfileFile),
            (ud.join("logs/diagnostic-ref-salt"), Classified::Known(F::DiagnosticRefSalt)),
            (ud.join("diagnostic-ref-salt"), Classified::UnknownProfileFile),
            (ud.join("Crashpad/old.dmp"), Classified::Known(F::CrashDump)),
            (ud.join("Crashpad/completed/a.dmp"), Classified::Known(F::CrashDump)),
            (ud.join("Crashpad/settings.dat"), Classified::UnknownProfileFile),
            (ud.join("analytics-run.marker"), Classified::Known(F::AnalyticsCrashState)),
            (ud.join("analytics-pending-crash.json"), Classified::Known(F::AnalyticsCrashState)),
            (ud.join("analytics-pending-crash.json.4242.tmp"), Classified::Known(F::AnalyticsCrashState)),
            (ud.join("analytics-pending-crash.json.x.tmp"), Classified::UnknownProfileFile),
            (ud.join("logs/analytics-run.marker"), Classified::UnknownProfileFile),
            // Plan 4.7 v0.3 desktop-only stores: a file inside each folder, never the bare name.
            (ud.join("follow-through/state.json"), Classified::Known(F::FollowThroughState)),
            (ud.join("follow-through"), Classified::UnknownProfileFile),
            (ud.join("chat-pull-requests/c1.json"), Classified::Known(F::ChatPullRequests)),
            (ud.join("scheduled-task-check-state/t1.json"), Classified::Known(F::ScheduledTaskCheckState)),
            (ud.join("scheduled-task-triggers.json"), Classified::Known(F::ScheduledTaskTriggers)),
            (ud.join("scheduled-task-triggers.json.bak"), Classified::UnknownProfileFile),
            (cfg.join("scheduled-task-triggers.json"), Classified::UnknownProfileFile),
            (ud.join("hooks/approvals.json"), Classified::Known(F::Hooks)),
            (ud.join("hooks"), Classified::UnknownProfileFile),
            (ud.join("dictation-history/d1/audio.wav"), Classified::Known(F::DictationHistory)),
            (ud.join("dictation-captures/capture.wav"), Classified::Known(F::DictationCaptures)),
            (ud.join("voice-models/whisper/model.gguf"), Classified::Known(F::VoiceModels)),
            (ud.join("worktrees/aiden/fix/README.md"), Classified::Known(F::ManagedWorktrees)),
            (ud.join("worktree-snapshots/s1/manifest.json"), Classified::Known(F::ManagedWorktrees)),
            (ud.join("first-message-worktrees.json"), Classified::Known(F::ManagedWorktrees)),
            (ud.join("first-message-worktrees.json.bak"), Classified::UnknownProfileFile),
            (ud.join("generative-ui-artifacts.json"), Classified::Known(F::GenerativeUiArtifacts)),
            (cfg.join("hooks/approvals.json"), Classified::UnknownProfileFile),
            (Path::new("/work/src/main.rs").to_path_buf(), Classified::Outside),
        ];
        for (path, expected) in cases {
            assert_eq!(classify(&path, ud, cfg), expected, "{}", path.display());
        }
        assert_eq!(WriteAllowlist::server().check(&ud.join("settings.json"), ud, cfg), Denied);
        assert_eq!(WriteAllowlist::desktop().check(&ud.join("schedules.json"), ud, cfg), Allowed);
        assert_eq!(WriteAllowlist::server().check(&ud.join("schedules.json"), ud, cfg), Denied);
        assert_eq!(WriteAllowlist::desktop().check(&ud.join("follow-through/state.json"), ud, cfg), Allowed);
        assert_eq!(WriteAllowlist::server().check(&ud.join("worktrees/a/b.txt"), ud, cfg), Denied);
        assert_eq!(WriteAllowlist::desktop().check(&ud.join("SingletonLock"), ud, cfg), Denied);
        assert_eq!(WriteAllowlist::desktop().check(Path::new("/work/a"), ud, cfg), PerApproval);
    }
}
