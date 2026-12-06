//! Which profile files each Rust app may write (master plan 4.7).
//!
//! The desktop app and `aiden-server` share one userData folder with the Electron app, which
//! is never running at the same time (see [`crate::singleton`]). Every write in a Rust crate
//! that targets the profile goes through [`WriteAllowlist::check`]; anything not listed is
//! read-only for both apps (v0.2 adds the diagnostics log, tool-output spills, the background-job
//! ledger, the empty-chat migration marker, the image-sweep marker, chat triage, the shared
//! memory database, the desktop terminal history, the MCP credential-cleanup journal and the
//! encrypted MCP OAuth sessions).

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
            F::PendingMcpCredentialCleanup | F::McpOAuthSessions => {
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
        ["aiden-remote-v1.json"] => F::RemoteState,
        ["aiden-remote-operations-v1.json"] => F::RemoteOperations,
        ["aiden-remote-streams-v1.json" | "aiden-remote-streams-v1-live.json"] => F::RemoteStreamJournal,
        ["aiden-remote-tls" | "aiden-remote-identity", ..] => F::RemoteTlsLeaf,
        ["aiden-rust.lock"] => F::RustLock,
        ["rust-ui-state.json"] => F::RustUiState,
        ["rust-runs", _, ..] => F::RustRuns,
        ["logs", name] if is_diagnostic_log_name(name) => F::DiagnosticLog,
        ["tool-output-spills.json"] => F::ToolOutputSpills,
        ["background-jobs", "running.json"] => F::BackgroundJobs,
        ["empty-workspace-chats-migration-v1.json"] => F::EmptyChatMigration,
        ["terminal-history", name] if name.len() == 68 && name.ends_with(".log") && is_lower_hex(&name[..64]) => {
            F::TerminalHistory
        }
        ["pending-mcp-credential-cleanup.json"] => F::PendingMcpCredentialCleanup,
        ["mcp-oauth.json"] => F::McpOAuthSessions,
        [name] if is_prompt_section_key_name(name) => F::PromptSectionKey,
        _ => return Classified::UnknownProfileFile,
    };
    Classified::Known(file)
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
            (ud.join("settings.json"), Classified::Known(F::Settings)),
            (ud.join("config.json"), Classified::Known(F::LocalConfig)),
            (cfg.join("config.json"), Classified::Known(F::PortableConfig)),
            (cfg.join("README.md"), Classified::UnknownProfileFile),
            (ud.join("schedules.json"), Classified::UnknownProfileFile),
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
            (Path::new("/work/src/main.rs").to_path_buf(), Classified::Outside),
        ];
        for (path, expected) in cases {
            assert_eq!(classify(&path, ud, cfg), expected, "{}", path.display());
        }
        assert_eq!(WriteAllowlist::server().check(&ud.join("settings.json"), ud, cfg), Denied);
        assert_eq!(WriteAllowlist::desktop().check(&ud.join("schedules.json"), ud, cfg), Denied);
        assert_eq!(WriteAllowlist::desktop().check(Path::new("/work/a"), ud, cfg), PerApproval);
    }
}
