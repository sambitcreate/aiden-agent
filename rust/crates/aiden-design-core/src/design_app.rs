//! Design mode's live apps: status, problem, consent, and log display helpers
//! (`renderer/shared/design-app.ts`).

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::page_text::page_text_str;
use aiden_shared::credential_text::{redact_multiline_credential_blocks, sanitize_credential_text};

/// Minimum supported Node.js major version.
pub const DESIGN_NODE_MIN_MAJOR: u32 = 22;

/// Known web frameworks detected by design mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FrameworkId {
    /// Next.js
    Next,
    /// React Router
    ReactRouter,
    /// Remix
    Remix,
    /// Remix 3
    Remix3,
    /// TanStack Start
    TanstackStart,
    /// Nuxt
    Nuxt,
    /// Angular
    Angular,
    /// Astro
    Astro,
    /// Gatsby
    Gatsby,
    /// Create React App
    CreateReactApp,
    /// TanStack Router
    TanstackRouter,
    /// Vite
    Vite,
}

/// Every framework detection knows, for the analytics enum.
pub const FRAMEWORK_IDS: [FrameworkId; 12] = [
    FrameworkId::Next,
    FrameworkId::ReactRouter,
    FrameworkId::Remix,
    FrameworkId::Remix3,
    FrameworkId::TanstackStart,
    FrameworkId::Nuxt,
    FrameworkId::Angular,
    FrameworkId::Astro,
    FrameworkId::Gatsby,
    FrameworkId::CreateReactApp,
    FrameworkId::TanstackRouter,
    FrameworkId::Vite,
];

/// Supported JS package managers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageManagerName {
    /// npm
    Npm,
    /// pnpm
    Pnpm,
    /// yarn
    Yarn,
    /// bun
    Bun,
}

impl PackageManagerName {
    /// Wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::Pnpm => "pnpm",
            Self::Yarn => "yarn",
            Self::Bun => "bun",
        }
    }
}

/// Lifecycle phase of a design app or component board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignAppPhase {
    /// Stopped.
    Stopped,
    /// Waiting for user consent.
    Consent,
    /// Installing dependencies.
    Installing,
    /// Dev server starting up.
    Starting,
    /// Running and reachable.
    Running,
    /// Process crashed.
    Crashed,
}

/// Toolchain problem preventing an app or scaffold from running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "problem", rename_all = "kebab-case")]
pub enum ToolchainProblem {
    /// Node.js >= 22 missing.
    NodeMissing,
    /// Node.js version older than required.
    NodeTooOld {
        /// Required version range.
        required: String,
        /// Found version string.
        found: String,
    },
    /// Required package manager missing.
    ManagerMissing {
        /// Package manager name.
        manager: PackageManagerName,
    },
    /// Conflicting lockfiles or mismatch with `packageManager`.
    ManagerConflict {
        /// Conflicting managers.
        conflict: Vec<PackageManagerName>,
        /// Optional `packageManager` field value.
        #[serde(skip_serializing_if = "Option::is_none")]
        field: Option<PackageManagerName>,
    },
    /// Unsupported manager (`deno`).
    UnsupportedManager {
        /// Always `"deno"`.
        manager: String,
    },
}

/// Why a workspace gets no design app scaffold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MockRefusal {
    /// Workspace already has a web app.
    HasWebApp,
    /// Dev script delegates to a workspace runner.
    WorkspaceRunner,
    /// Dev script runs an unknown framework.
    UnknownFramework,
    /// App has no dev/start/serve script.
    NoDevScript,
    /// Invalid `package.json`.
    InvalidPackageJson,
    /// Too many folders in workspace.
    Truncated,
    /// `.aiden/canvas.json` is from a newer Aiden.
    UnsupportedConfig,
    /// `design-app` through `design-app-9` all taken.
    NoFreeFolder,
    /// Workspace `workspaces` patterns include the design-app folder.
    InWorkspaces,
    /// Workspace directory is read-only.
    ReadOnly,
}

/// All `MockRefusal` variants.
pub const MOCK_REFUSALS: [MockRefusal; 10] = [
    MockRefusal::HasWebApp,
    MockRefusal::WorkspaceRunner,
    MockRefusal::UnknownFramework,
    MockRefusal::NoDevScript,
    MockRefusal::InvalidPackageJson,
    MockRefusal::Truncated,
    MockRefusal::UnsupportedConfig,
    MockRefusal::NoFreeFolder,
    MockRefusal::InWorkspaces,
    MockRefusal::ReadOnly,
];

/// Step at which scaffolding failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScaffoldFailureStep {
    /// Template unreadable.
    Template,
    /// Workspace changed during consent.
    Changed,
    /// Writing files failed.
    Write,
    /// Verification detected modification.
    Verify,
    /// Drafting DESIGN.md failed.
    DesignMd,
}

/// Problem on a design app or component board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "problem", rename_all = "kebab-case")]
pub enum DesignAppProblem {
    /// Feature unavailable.
    Unavailable,
    /// No workspace folder access.
    NoAccess,
    /// Workspace changed while starting.
    Interrupted,
    /// Only desktop window can start app.
    DesktopOnly,
    /// Failed to recover leftover processes from previous session.
    RecoveryFailed,
    /// Node.js missing.
    NodeMissing,
    /// Node.js too old.
    NodeTooOld {
        /// Required version.
        required: String,
        /// Found version.
        found: String,
    },
    /// Package manager missing.
    ManagerMissing {
        /// Package manager name.
        manager: PackageManagerName,
    },
    /// Conflicting package managers / lockfiles.
    ManagerConflict {
        /// Conflicting managers.
        conflict: Vec<PackageManagerName>,
        /// Optional `packageManager` field.
        #[serde(skip_serializing_if = "Option::is_none")]
        field: Option<PackageManagerName>,
    },
    /// Unsupported package manager (`deno`).
    UnsupportedManager {
        /// Always `"deno"`.
        manager: String,
    },
    /// Launch config file unreadable.
    LaunchFileUnreadable {
        /// Relative file path.
        file: String,
    },
    /// Dev script exceeds 4000 characters.
    ScriptTooLong,
    /// User declined consent.
    ConsentDeclined,
    /// Consent timed out unanswered.
    ConsentUnanswered,
    /// No desktop window to display consent card.
    ConsentUnavailable,
    /// Could not save choice in `.aiden/canvas.json`.
    ChoiceNotSaved,
    /// Already running 8 apps.
    JobLimit,
    /// Lockfile lives outside workspace.
    InstallOutsideWorkspace,
    /// Dependency installation failed.
    InstallFailed {
        /// Process exit code, if any.
        #[serde(rename = "exitCode")]
        exit_code: Option<i32>,
        /// Untrusted output tail.
        tail: String,
    },
    /// Dependency installation timed out.
    InstallTimeout,
    /// Dev server did not start listening in time.
    NotReady {
        /// Output tail.
        tail: String,
    },
    /// Dev server bound beyond loopback.
    Exposed,
    /// Could not verify loopback binding.
    ExposureUnknown,
    /// Folder is not a supported web app.
    NotWeb,
    /// Target server is not loopback-bound.
    AttachNotLoopback,
    /// Target server is unreachable.
    AttachUnreachable,
    /// Target server does not belong to workspace apps.
    AttachNotInApp,
    /// Server already running or connected.
    AlreadyRunning {
        /// True when Aiden started the server itself.
        #[serde(skip_serializing_if = "Option::is_none")]
        started: Option<bool>,
    },
    /// Configured attach URL is invalid.
    AttachUrlInvalid,
    /// Scaffold refused.
    ScaffoldRefused {
        /// Refusal reason.
        why: MockRefusal,
        /// Optional target folder.
        #[serde(skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
    },
    /// Scaffold failed at a specific step.
    ScaffoldFailed {
        /// Step where scaffold stopped.
        step: ScaffoldFailureStep,
    },
    /// App is not a React app (component board).
    NotReact,
    /// App dependencies not installed.
    NotInstalled {
        /// Optional `"open-repo-root"` hint.
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
    /// Vite config altered loopback/cache safety.
    BoardConfigRefused {
        /// Optional detail.
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Failed to load app's Vite config.
    BoardConfigLoadFailed {
        /// Optional detail.
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Vite version unsupported for component board.
    BoardViteUnsupported {
        /// Found Vite version.
        #[serde(skip_serializing_if = "Option::is_none")]
        found: Option<String>,
    },
    /// React version unsupported for component board.
    BoardReactUnsupported {
        /// Found React version.
        #[serde(skip_serializing_if = "Option::is_none")]
        found: Option<String>,
    },
    /// Duplicate React resolution in setup file.
    BoardSetupDuplicateReact,
    /// Framework not supported for component board.
    NotSupported {
        /// Optional detected framework.
        #[serde(skip_serializing_if = "Option::is_none")]
        framework: Option<FrameworkId>,
    },
}

/// Source of a design app server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignAppSource {
    /// Started and managed by Aiden.
    Started,
    /// Attached to a server the person started.
    Attached,
}

/// Status of one design app server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignAppStatus {
    /// Workspace id.
    pub workspace_id: String,
    /// App root (`.` or POSIX relative path).
    pub app_root: String,
    /// Started vs attached.
    pub source: DesignAppSource,
    /// Configured URL for an attached app.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Detected framework id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub framework: Option<FrameworkId>,
    /// Human-readable framework label.
    pub framework_label: String,
    /// Package manager.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manager: Option<PackageManagerName>,
    /// Script name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// Current lifecycle phase.
    pub phase: DesignAppPhase,
    /// Epoch ms when phase changed.
    pub since: u64,
    /// Loopback origin while running.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// Port while running.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Who started it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_by: Option<String>,
    /// Exit code if crashed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<Option<i32>>,
    /// Signal if crashed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    /// Output tail if crashed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tail: Option<String>,
    /// Problem if stopped/crashed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<DesignAppProblem>,
    /// True if this is a scaffolded design app.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mock: Option<bool>,
    /// Status revision counter.
    pub revision: u64,
}

/// Candidate app for "Choose apps…".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignAppCandidate {
    /// App root.
    pub app_root: String,
    /// Framework id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub framework: Option<FrameworkId>,
    /// Framework label.
    pub framework_label: String,
    /// Script name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// Package name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Scaffolded design app marker.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mock: Option<bool>,
}

/// Target classification for a workspace snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DesignAppsTarget {
    /// Single web app.
    Single,
    /// Multiple candidates to choose from.
    Choose,
    /// Non-web React app.
    ReactNonweb,
    /// No web app found.
    None,
    /// Feature unavailable.
    Unavailable,
}

/// Snapshot of a workspace's design apps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignAppsSnapshot {
    /// Workspace id.
    pub workspace_id: String,
    /// Target mode.
    pub target: DesignAppsTarget,
    /// Known app statuses.
    pub apps: Vec<DesignAppStatus>,
    /// Web app candidates.
    pub candidates: Vec<DesignAppCandidate>,
    /// Chosen roots in `.aiden/canvas.json`.
    pub chosen: Vec<String>,
}

/// Consent & scaffold copy constants.
pub const DESIGN_APP_SCAFFOLD_NETWORK: &str = "Downloads these from the npm registry with your npm settings.";
/// Scaffold install-scripts notice.
pub const DESIGN_APP_SCAFFOLD_NO_SCRIPTS: &str = "The packages' install scripts don't run.";
/// Standard launch consent scope sentence.
pub const DESIGN_APP_CONSENT_SCOPE: &str = "This approves the commands above. The dev server then runs this app's own code, and approving doesn't cover what that code does.";
/// App-Vite component board consent scope sentence.
pub const DESIGN_APP_BOARD_CONSENT_SCOPE: &str = "This approves the command above. The component board then runs this app's own Vite config and component code, and approving doesn't cover what that code does.";
/// Bundled-Vite component board consent scope sentence (no install).
pub const DESIGN_APP_BOARD_BUNDLED_CONSENT_SCOPE: &str = "This approves the command above. The component board then runs Aiden's bundled Vite with this app's component code, setup file and tsconfig paths, and approving doesn't cover what that code does.";
/// Bundled-Vite component board consent scope sentence (with install).
pub const DESIGN_APP_BOARD_BUNDLED_INSTALL_CONSENT_SCOPE: &str = "This approves the install and command above. The component board then runs Aiden's bundled Vite with this app's component code, setup file and tsconfig paths, and approving doesn't cover what that code does.";
/// Install scripts warning note.
pub const DESIGN_APP_INSTALL_NOTE: &str = "Installing runs your dependencies' install scripts.";
/// Choice persistence note.
pub const DESIGN_APP_SAVES_CHOICE: &str = "Allow also saves this choice in .aiden/canvas.json.";
/// Attach consent scope sentence.
pub const DESIGN_APP_ATTACH_SCOPE: &str = "Aiden will show this server's pages in design mode. It never starts, stops or restarts it, and approving doesn't cover what the server does.";

/// Whether a chat may run its workspace's apps: only an attended desktop chat with no `botId` and no `owner`.
pub fn chat_runs_design_apps(has_chat: bool, bot_id: Option<&str>, has_owner: bool) -> bool {
    has_chat && bot_id.is_none_or(str::is_empty) && !has_owner
}

/// One fixed sentence per mock refusal, saying what to fix.
pub fn mock_refusal_message(why: MockRefusal, folder: Option<&str>) -> String {
    let folder = folder.unwrap_or("design-app");
    match why {
        MockRefusal::HasWebApp => {
            "This workspace already has a web app, so design mode runs that instead of adding a design app.".to_owned()
        }
        MockRefusal::WorkspaceRunner => {
            "This workspace's dev script hands off to a workspace runner. Name the app in .aiden/canvas.json, or start it yourself and use Connect running server….".to_owned()
        }
        MockRefusal::UnknownFramework => {
            "This workspace has a dev script, but design mode can't tell which web framework it runs. Name the app in .aiden/canvas.json, or start it yourself and use Connect running server….".to_owned()
        }
        MockRefusal::NoDevScript => {
            "This workspace's app has no dev, start or serve script. Add one to its package.json, then try again.".to_owned()
        }
        MockRefusal::InvalidPackageJson => {
            "A package.json in this workspace can't be read as JSON. Fix it, then try again.".to_owned()
        }
        MockRefusal::Truncated => {
            "This workspace has too many folders for design mode to check them all, so it won't add a design app. Name the app in .aiden/canvas.json instead.".to_owned()
        }
        MockRefusal::UnsupportedConfig => {
            ".aiden/canvas.json is from a newer Aiden, so design mode can't add a design app to it.".to_owned()
        }
        MockRefusal::NoFreeFolder => {
            "design-app and design-app-2 through design-app-9 are all taken by other folders. Rename one, then try again.".to_owned()
        }
        MockRefusal::InWorkspaces => {
            format!("This workspace's workspaces patterns would include {folder}, so its install would join yours. Add \"!{folder}\" to them, then try again.")
        }
        MockRefusal::ReadOnly => {
            "Aiden can only read this workspace's folder, so it can't add a design app. Give it write access, then try again.".to_owned()
        }
    }
}

/// Hint classification for a failed design-app `npm ci`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallFailureHint {
    /// Network / DNS / timeout error.
    Network,
    /// Registry auth error (`E401`, `E403`, `ENEEDAUTH`).
    Auth,
    /// Any other failure.
    Other,
}

static AUTH_HINT_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\b(?:E401|E403|ENEEDAUTH)\b").ok());
static NET_HINT_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\b(?:ENOTFOUND|EAI_AGAIN|ETIMEDOUT|ECONNRESET|ECONNREFUSED|ENETUNREACH)\b").ok());
static NET_REQ_HINT_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\bnetwork request to \S+ failed\b").ok());

/// Which fixed hint a design app's failed install gets, read from npm's untrusted output.
pub fn install_failure_hint(tail: &str) -> InstallFailureHint {
    if AUTH_HINT_RE.as_ref().is_some_and(|r| r.is_match(tail)) {
        return InstallFailureHint::Auth;
    }
    if NET_HINT_RE.as_ref().is_some_and(|r| r.is_match(tail))
        || NET_REQ_HINT_RE.as_ref().is_some_and(|r| r.is_match(tail))
    {
        return InstallFailureHint::Network;
    }
    InstallFailureHint::Other
}

fn install_hint_text(hint: InstallFailureHint) -> &'static str {
    match hint {
        InstallFailureHint::Network => {
            "The design app's install needs the npm registry. Check your network or proxy, then Retry."
        }
        InstallFailureHint::Auth => {
            "The npm registry refused the download. Check your npm sign-in or registry settings, then Retry."
        }
        InstallFailureHint::Other => "Show logs has npm's output.",
    }
}

fn list_names(names: &[String]) -> String {
    match names.len() {
        0 => String::new(),
        1 => names[0].clone(),
        _ => format!("{} and {}", names[..names.len() - 1].join(", "), names[names.len() - 1]),
    }
}

/// One fixed sentence per toolchain problem.
pub fn toolchain_problem_message(problem: &ToolchainProblem) -> String {
    match problem {
        ToolchainProblem::NodeMissing => {
            format!(
                "Node.js {DESIGN_NODE_MIN_MAJOR} or newer wasn't found. Install it from nodejs.org or Homebrew, then try again."
            )
        }
        ToolchainProblem::NodeTooOld { required, found } => {
            format!(
                "Node.js {found} is older than this app's Vite requires ({required}). Update Node.js, then try again."
            )
        }
        ToolchainProblem::ManagerMissing { manager } => {
            let m = manager.as_str();
            format!("This app uses {m}, which wasn't found. Install {m}, then try again.")
        }
        ToolchainProblem::ManagerConflict { conflict, field } => {
            if let Some(field_mgr) = field {
                let locked: Vec<String> =
                    conflict.iter().filter(|m| *m != field_mgr).map(|m| format!("{}'s", m.as_str())).collect();
                let several = locked.len() > 1;
                format!(
                    "packageManager says {}, but the {} {}. Delete the other {} or change packageManager.",
                    field_mgr.as_str(),
                    if several { "lockfiles are" } else { "lockfile is" },
                    list_names(&locked),
                    if several { "lockfiles" } else { "lockfile" }
                )
            } else {
                let names: Vec<String> = conflict.iter().map(|m| m.as_str().to_owned()).collect();
                let several = conflict.len() > 2;
                format!(
                    "This app has lockfiles for {}. Delete the {} you don't use, or set packageManager in package.json.",
                    list_names(&names),
                    if several { "ones" } else { "one" }
                )
            }
        }
        ToolchainProblem::UnsupportedManager { .. } => {
            "This app uses Deno, which design mode can't run yet.".to_owned()
        }
    }
}

/// A fixed sentence per problem. For a design app (`mock == true`), adds a fixed hint on install errors.
pub fn design_app_problem_message(problem: &DesignAppProblem, mock: bool) -> String {
    let base = problem_sentence(problem);
    if !mock {
        return base;
    }
    match problem {
        DesignAppProblem::InstallFailed { tail, .. } => {
            format!("{base} {}", install_hint_text(install_failure_hint(tail)))
        }
        DesignAppProblem::InstallTimeout => format!("{base} {}", install_hint_text(InstallFailureHint::Network)),
        _ => base,
    }
}

fn problem_sentence(problem: &DesignAppProblem) -> String {
    match problem {
        DesignAppProblem::Unavailable => "Live apps are not available.".to_owned(),
        DesignAppProblem::NoAccess => "Aiden can't use this workspace's folder now, so it can't run the app.".to_owned(),
        DesignAppProblem::Interrupted => "The workspace changed while the app was starting. Start it again.".to_owned(),
        DesignAppProblem::DesktopOnly => "Only an Aiden window on this computer can start the app.".to_owned(),
        DesignAppProblem::RecoveryFailed => "Aiden couldn't clean up the processes its last session left, so it can't start apps now. Quit and reopen Aiden, then try again.".to_owned(),
        DesignAppProblem::NodeMissing => toolchain_problem_message(&ToolchainProblem::NodeMissing),
        DesignAppProblem::NodeTooOld { required, found } => {
            toolchain_problem_message(&ToolchainProblem::NodeTooOld { required: required.clone(), found: found.clone() })
        }
        DesignAppProblem::ManagerMissing { manager } => {
            toolchain_problem_message(&ToolchainProblem::ManagerMissing { manager: *manager })
        }
        DesignAppProblem::ManagerConflict { conflict, field } => {
            toolchain_problem_message(&ToolchainProblem::ManagerConflict { conflict: conflict.clone(), field: *field })
        }
        DesignAppProblem::UnsupportedManager { manager } => {
            toolchain_problem_message(&ToolchainProblem::UnsupportedManager { manager: manager.clone() })
        }
        DesignAppProblem::LaunchFileUnreadable { file } => {
            format!("Aiden can't read {file} safely (it's a link, a special file or too large), so it won't start the app.")
        }
        DesignAppProblem::ScriptTooLong => "The app's dev script is longer than 4,000 characters, so Aiden won't run it.".to_owned(),
        DesignAppProblem::ConsentDeclined => "The app wasn't started: running it wasn't approved.".to_owned(),
        DesignAppProblem::ConsentUnanswered => "Nobody answered the run-app card in time, so the app didn't start.".to_owned(),
        DesignAppProblem::ConsentUnavailable => "There was no Aiden window to ask in, so the app didn't start.".to_owned(),
        DesignAppProblem::ChoiceNotSaved => "Aiden couldn't save your choice in .aiden/canvas.json (it may be a link, unreadable, or from a newer Aiden), so it didn't start the app.".to_owned(),
        DesignAppProblem::JobLimit => "Design mode already runs 8 apps. Stop one, then try again.".to_owned(),
        DesignAppProblem::InstallOutsideWorkspace => "This app's lockfile is in a parent folder, and Aiden never installs there. Install the dependencies in the parent repo, then start the app again.".to_owned(),
        DesignAppProblem::InstallFailed { exit_code, .. } => match exit_code {
            None => "Installing the app's dependencies failed.".to_owned(),
            Some(code) => format!("Installing the app's dependencies failed (exit code {code})."),
        },
        DesignAppProblem::InstallTimeout => "Installing the app's dependencies took longer than 15 minutes, so Aiden stopped it.".to_owned(),
        DesignAppProblem::NotReady { .. } => "The app's dev server didn't start listening in time, so Aiden stopped it.".to_owned(),
        DesignAppProblem::Exposed => "The app's dev server listened beyond this computer, not only on 127.0.0.1, so Aiden stopped it. Remove --host from its dev script, or make the server listen on process.env.PORT at process.env.HOST.".to_owned(),
        DesignAppProblem::ExposureUnknown => "Aiden couldn't confirm the app's dev server listens only on 127.0.0.1, so it stopped it.".to_owned(),
        DesignAppProblem::NotWeb => "That folder isn't a web app design mode can run.".to_owned(),
        DesignAppProblem::AttachNotLoopback => "Design mode connects only to a server that listens on this computer alone. Restart it bound to 127.0.0.1 (for example with --host 127.0.0.1 or --hostname 127.0.0.1), then connect again.".to_owned(),
        DesignAppProblem::AttachUnreachable => "Design mode couldn't find a server of yours listening on that port.".to_owned(),
        DesignAppProblem::AttachNotInApp => "That server doesn't belong to this workspace's apps.".to_owned(),
        DesignAppProblem::AlreadyRunning { started } => {
            if *started == Some(true) {
                "Aiden already runs this app. Stop it first, then connect.".to_owned()
            } else {
                "Design mode is already connected to a server for this app, and Aiden never restarts or replaces a server it didn't start. Disconnect it first.".to_owned()
            }
        }
        DesignAppProblem::AttachUrlInvalid => "The url for this app in .aiden/canvas.json can't be connected. Use http://127.0.0.1:<port>, http://localhost:<port> or http://[::1]:<port>, with no path.".to_owned(),
        DesignAppProblem::ScaffoldRefused { why, folder } => mock_refusal_message(*why, folder.as_deref()),
        DesignAppProblem::ScaffoldFailed { step } => match step {
            ScaffoldFailureStep::Template => "Aiden couldn't read its design app template, so nothing was written. Reinstall Aiden, then try again.".to_owned(),
            ScaffoldFailureStep::Changed => "The workspace changed while Aiden was asking, so nothing was written. Try again.".to_owned(),
            ScaffoldFailureStep::Write => "Aiden couldn't finish writing the design app and left what it wrote in its folder. Delete that folder, then try again.".to_owned(),
            ScaffoldFailureStep::Verify => "A design app file changed while Aiden was writing it, so Aiden didn't start it. Start it again to review it.".to_owned(),
            ScaffoldFailureStep::DesignMd => "Aiden couldn't draft the design app's DESIGN.md, so nothing was written. Try again.".to_owned(),
        },
        DesignAppProblem::NotReact => "Component cards require a React app.".to_owned(),
        DesignAppProblem::NotInstalled { hint } => {
            if hint.as_deref() == Some("open-repo-root") {
                "Dependencies live in a parent folder outside this workspace. Open the repo root as the workspace, then try again.".to_owned()
            } else {
                "Install this app's dependencies first (or start the app), then start the component board.".to_owned()
            }
        }
        DesignAppProblem::BoardConfigRefused { .. } => "Aiden refused to start the component board because a Vite plugin altered the loopback or cache safety settings.".to_owned(),
        DesignAppProblem::BoardConfigLoadFailed { .. } => "Aiden couldn't load this app's Vite config. Fix any syntax or import error in vite.config, then try again.".to_owned(),
        DesignAppProblem::BoardViteUnsupported { found } => match found {
            Some(v) if !v.is_empty() => format!("Component cards support Vite 5 through 8 (found Vite {v})."),
            _ => "Component cards support Vite 5 through 8.".to_owned(),
        },
        DesignAppProblem::BoardReactUnsupported { found } => match found {
            Some(v) if !v.is_empty() => format!("Component cards require React 18 or newer (found React {v})."),
            _ => "Component cards require React 18 or newer.".to_owned(),
        },
        DesignAppProblem::BoardSetupDuplicateReact => "The workspace-root .aiden/canvas/setup file resolves a different copy of React than this app. Add a setup file inside the app's own .aiden/canvas/ folder instead.".to_owned(),
        DesignAppProblem::NotSupported { .. } => "Component cards currently support Vite-family React apps (with vite.config.*) and Next.js React apps.".to_owned(),
    }
}

static HIDDEN_CHARS_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"[\p{Cc}\p{Cf}\p{Zl}\p{Zp}\p{Variation_Selector}\p{Default_Ignorable_Code_Point}\u{115F}\u{1160}\u{3164}\u{FFA0}]").ok()
});

/// Script text, app roots and package names as the card shows them: verbatim, hidden characters as `\u{…}`.
pub fn consent_display_text(text: &str) -> String {
    let Some(re) = HIDDEN_CHARS_RE.as_ref() else {
        return text.to_owned();
    };
    re.replace_all(text, |caps: &regex::Captures<'_>| {
        let m = caps.get(0).map_or("", |m| m.as_str());
        if m == "\n" {
            "\n".to_owned()
        } else {
            let code = m.chars().next().map_or(0, |c| c as u32);
            format!("\\u{{{code:X}}}")
        }
    })
    .into_owned()
}

/// An app root or folder as the UI shows it: `.` becomes `"workspace folder"`, else escaped.
pub fn design_app_root_text(root: &str) -> String {
    if root == "." { "workspace folder".to_owned() } else { consent_display_text(root) }
}

/// Paths show in monospace; the workspace folder's name is words.
pub fn design_app_root_class(root: &str) -> Option<&'static str> {
    if root == "." { None } else { Some("font-mono") }
}

// ---- 2c: the logs drawer's text (D4) ----

/// What one log chunk leaves for the next: an unfinished sequence, the line's length so far, and its dropped characters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogCarry {
    /// Unfinished escape sequence or trailing `\r`.
    pub pending: String,
    /// Current line character count (code points, capped at `LOG_LINE_MAX`).
    pub column: usize,
    /// Characters dropped past `LOG_LINE_MAX` on the current line.
    pub dropped: usize,
}

const LOG_LINE_MAX: usize = 4096;
const LOG_PENDING_MAX: usize = 4096;
const ESC_BYTE: u8 = 0x1b;

fn log_escape_hidden(text: &str) -> String {
    let Some(re) = HIDDEN_CHARS_RE.as_ref() else {
        return text.to_owned();
    };
    re.replace_all(text, |caps: &regex::Captures<'_>| {
        let m = caps.get(0).map_or("", |m| m.as_str());
        if m == "\n" || m == "\t" {
            m.to_owned()
        } else {
            let code = m.chars().next().map_or(0, |c| c as u32);
            format!("\\u{{{code:X}}}")
        }
    })
    .into_owned()
}

enum EscapeEnd {
    Index(usize),
    Incomplete,
    Lone,
}

/// Compute end byte offset of an ANSI escape sequence starting at `at` (which is an ESC byte).
/// Note: limits match JS UTF-16 code-unit length `LOG_PENDING_MAX`.
fn escape_end(text: &str, at: usize) -> EscapeEnd {
    // Walk by UTF-16 units for the 4096-unit pending budget while tracking byte offsets.
    let bytes = text.as_bytes();
    // Compute byte offset corresponding to `at + LOG_PENDING_MAX` UTF-16 code units.
    let mut u16_count = 0usize;
    let mut limit_byte = bytes.len();
    let mut exceeded = false;
    for (rel, ch) in text[at..].char_indices() {
        if u16_count == LOG_PENDING_MAX {
            limit_byte = at + rel;
            exceeded = true;
            break;
        }
        u16_count += ch.len_utf16();
        if u16_count > LOG_PENDING_MAX {
            limit_byte = at + rel;
            exceeded = true;
            break;
        }
    }
    let unfinished = || if exceeded { EscapeEnd::Lone } else { EscapeEnd::Incomplete };
    let end = limit_byte;
    let Some(&introducer) = bytes.get(at + 1) else {
        return EscapeEnd::Incomplete;
    };
    if introducer == b'[' {
        let mut index = at + 2;
        while index < end && (0x30..=0x3f).contains(&bytes[index]) {
            index += 1;
        }
        while index < end && (0x20..=0x2f).contains(&bytes[index]) {
            index += 1;
        }
        if index >= end {
            return unfinished();
        }
        let final_b = bytes[index];
        return if (0x40..=0x7e).contains(&final_b) { EscapeEnd::Index(index + 1) } else { EscapeEnd::Index(index) };
    }
    if matches!(introducer, b']' | b'P' | b'X' | b'^' | b'_') {
        let mut index = at + 2;
        while index < end {
            let b = bytes[index];
            if matches!(b, 0x07 | 0x18 | 0x1a) {
                return EscapeEnd::Index(index + 1);
            }
            if b == b'\n' || b == b'\r' {
                return EscapeEnd::Lone;
            }
            if b == ESC_BYTE {
                if index + 1 >= bytes.len() {
                    return unfinished();
                }
                if bytes[index + 1] == b'\\' {
                    return EscapeEnd::Index(index + 2);
                }
            }
            let step = text[index..].chars().next().map_or(1, char::len_utf8);
            index += step;
        }
        return unfinished();
    }
    let mut index = at + 1;
    while index < end && (0x20..=0x2f).contains(&bytes[index]) {
        index += 1;
    }
    if index >= end {
        return unfinished();
    }
    let final_b = bytes[index];
    if (0x30..=0x7e).contains(&final_b) { EscapeEnd::Index(index + 1) } else { EscapeEnd::Lone }
}

/// One chunk of a dev server's output as the logs drawer shows it.
pub fn log_display_chunk(text: &str, carry: &LogCarry) -> (String, LogCarry) {
    let input = format!("{}{text}", carry.pending);
    let bytes = input.as_bytes();
    let mut column = carry.column;
    let mut dropped = carry.dropped;
    let mut pending = String::new();
    let mut out = String::new();
    let mut run = String::new();

    let flush_run = |out: &mut String, run: &mut String| {
        if !run.is_empty() {
            out.push_str(run);
            run.clear();
        }
    };
    let newline = |out: &mut String, run: &mut String, column: &mut usize, dropped: &mut usize| {
        flush_run(out, run);
        if *dropped > 0 {
            out.push_str(&format!(" [{dropped} more characters]"));
        }
        out.push('\n');
        *column = 0;
        *dropped = 0;
    };
    let emit = |ch: char, run: &mut String, column: &mut usize, dropped: &mut usize| {
        if *column < LOG_LINE_MAX {
            run.push(ch);
            *column += 1;
        } else {
            *dropped += 1;
        }
    };

    let mut index = 0usize;
    while index < bytes.len() {
        let b = bytes[index];
        if b == ESC_BYTE {
            match escape_end(&input, index) {
                EscapeEnd::Incomplete => {
                    pending = input[index..].to_owned();
                    break;
                }
                EscapeEnd::Lone => {
                    emit('\u{001b}', &mut run, &mut column, &mut dropped);
                    index += 1;
                }
                EscapeEnd::Index(end) => {
                    index = end;
                }
            }
            continue;
        }
        if b == b'\r' {
            if index + 1 >= bytes.len() {
                pending = "\r".to_owned();
                break;
            }
            if bytes[index + 1] == b'\n' {
                index += 1;
            }
            newline(&mut out, &mut run, &mut column, &mut dropped);
            index += 1;
            continue;
        }
        if b == b'\n' {
            newline(&mut out, &mut run, &mut column, &mut dropped);
            index += 1;
            continue;
        }
        let Some(ch) = input[index..].chars().next() else {
            break;
        };
        emit(ch, &mut run, &mut column, &mut dropped);
        index += ch.len_utf8();
    }
    flush_run(&mut out, &mut run);
    (log_escape_hidden(&out), LogCarry { pending, column, dropped })
}

/// One-off log text: `log_display_chunk` from an empty carry, with anything left unfinished shown escaped.
pub fn log_display_text(text: &str) -> String {
    let (shown, carry) = log_display_chunk(text, &LogCarry::default());
    let rest = if carry.pending == "\r" { "\n".to_owned() } else { log_escape_hidden(&carry.pending) };
    let drop_suffix = if carry.dropped > 0 { format!(" [{} more characters]", carry.dropped) } else { String::new() };
    format!("{shown}{drop_suffix}{rest}")
}

// ---- 4b: a crashed server's last lines ----

/// Limits for `last_log_lines`.
pub struct DesignAppLogLines;

impl DesignAppLogLines {
    /// Max kept lines.
    pub const LINES: usize = 20;
    /// Max UTF-8 bytes per line.
    pub const LINE_BYTES: usize = 4096;
    /// Max total UTF-8 bytes across all lines.
    pub const TOTAL_BYTES: usize = 16_384;
}

/// At most `max_bytes` UTF-8 bytes of `value`, cut on a code-point boundary.
pub fn clip_utf8_bytes(value: &str, max_bytes: usize) -> &str {
    if value.len() <= max_bytes {
        return value;
    }
    let mut end = 0usize;
    for (idx, ch) in value.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    &value[..end]
}

const KEY_BLOCK_KINDS: &str =
    "(?:[A-Z0-9 ]*PRIVATE KEY|OPENSSH PRIVATE KEY|SSH2 ENCRYPTED PRIVATE KEY|PGP PRIVATE KEY BLOCK)";

static KEY_BLOCK_BEGIN: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(&format!("-----BEGIN {KEY_BLOCK_KINDS}-----")).ok());
static KEY_BLOCK_END: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(&format!("-----END {KEY_BLOCK_KINDS}-----")).ok());
static KEY_BODY_LINE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9+/]{40,}={0,2}$").ok());
static PUTTY_MAC_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?m)^Private-MAC:.*$").ok());
static PUTTY_HEADER_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"PuTTY-User-Key-File-[123]:").ok());

fn redact_key_remnants(text: &str) -> String {
    let mut out = text.to_owned();
    if let Some(end_m) = KEY_BLOCK_END.as_ref().and_then(|r| r.find(&out))
        && !KEY_BLOCK_BEGIN.as_ref().is_some_and(|r| r.is_match(&out[..end_m.start()]))
    {
        out = format!("\n[REDACTED PRIVATE KEY]{}", &out[end_m.end()..]);
    }
    if let Some(mac_m) = PUTTY_MAC_RE.as_ref().and_then(|r| r.find(&out))
        && !PUTTY_HEADER_RE.as_ref().is_some_and(|r| r.is_match(&out[..mac_m.start()]))
    {
        out = format!("\n[REDACTED PRIVATE KEY]{}", &out[mac_m.end()..]);
    }
    let lines: Vec<&str> = out.split('\n').collect();
    let mut kept: Vec<&str> = Vec::with_capacity(lines.len());
    let mut index = 0usize;
    while index < lines.len() {
        let mut run = index;
        while run < lines.len()
            && KEY_BODY_LINE.as_ref().is_some_and(|r| r.is_match(aiden_shared::js::trim(lines[run])))
        {
            run += 1;
        }
        if run - index >= 2 {
            kept.push("[REDACTED KEY MATERIAL]");
            index = run;
        } else {
            kept.push(lines[index]);
            index += 1;
        }
    }
    kept.join("\n")
}

/// The last lines of a dev server's output, cleaned, redacted, and byte-bounded.
pub fn last_log_lines(text: &str, from_middle: bool) -> Vec<String> {
    let shown = redact_key_remnants(&redact_multiline_credential_blocks(&log_display_text(text)));
    let mut split: Vec<&str> = shown.split('\n').collect();
    if from_middle && split.len() > 1 {
        split.remove(0);
    }
    let non_blank: Vec<&str> = split.into_iter().filter(|l| !aiden_shared::js::trim(l).is_empty()).collect();
    let start = non_blank.len().saturating_sub(DesignAppLogLines::LINES);
    let mut lines: Vec<String> = non_blank[start..]
        .iter()
        .map(|line| {
            let cleaned = page_text_str(line, 8192);
            let sanitized = sanitize_credential_text(&cleaned);
            clip_utf8_bytes(&sanitized, DesignAppLogLines::LINE_BYTES).to_owned()
        })
        .filter(|l| !l.is_empty())
        .collect();
    let mut total: usize = lines.iter().map(String::len).sum();
    while total > DesignAppLogLines::TOTAL_BYTES && !lines.is_empty() {
        total -= lines.remove(0).len();
    }
    lines
}

// ---- 2c: the status chip, Retry, announcements and the browser listing ----

/// Tone of the design app status chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignAppTone {
    /// Neutral / stopped.
    Neutral,
    /// Running healthy.
    Running,
    /// Busy (installing / starting / waiting for approval).
    Busy,
    /// Problem / crashed.
    Problem,
}

impl DesignAppTone {
    fn rank(self) -> u8 {
        match self {
            Self::Neutral => 0,
            Self::Running => 1,
            Self::Busy => 2,
            Self::Problem => 3,
        }
    }
}

/// Status chip representation for the canvas toolbar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignAppChip {
    /// Chip label.
    pub label: String,
    /// Visual tone.
    pub tone: DesignAppTone,
    /// Apps shown in menu.
    pub apps: Vec<DesignAppStatus>,
    /// Whether menu offers `Choose apps…`.
    pub choose: bool,
    /// Whether menu offers only `Connect running server…`.
    pub connect_only: bool,
}

/// One app's chip label.
pub fn design_app_label(status: &DesignAppStatus) -> String {
    match status.phase {
        DesignAppPhase::Running => match status.port {
            Some(port) => format!("{} · :{port}", status.framework_label),
            None => status.framework_label.clone(),
        },
        DesignAppPhase::Installing => "Installing…".to_owned(),
        DesignAppPhase::Starting => "Starting…".to_owned(),
        DesignAppPhase::Consent => "Waiting for approval".to_owned(),
        DesignAppPhase::Crashed => "Crashed".to_owned(),
        DesignAppPhase::Stopped => {
            if status.problem.is_some() {
                "Not running".to_owned()
            } else if status.source == DesignAppSource::Attached {
                if status.url.is_some() { "Connect".to_owned() } else { "Connect again".to_owned() }
            } else {
                "Start".to_owned()
            }
        }
    }
}

/// One app's chip tone.
pub fn design_app_tone(status: &DesignAppStatus) -> DesignAppTone {
    match status.phase {
        DesignAppPhase::Running => DesignAppTone::Running,
        DesignAppPhase::Installing | DesignAppPhase::Starting | DesignAppPhase::Consent => DesignAppTone::Busy,
        DesignAppPhase::Crashed => DesignAppTone::Problem,
        DesignAppPhase::Stopped => {
            if status.problem.is_some() {
                DesignAppTone::Problem
            } else {
                DesignAppTone::Neutral
            }
        }
    }
}

/// The chip for a workspace's snapshot, or `None` when it's hidden.
pub fn design_app_chip(snapshot: &DesignAppsSnapshot) -> Option<DesignAppChip> {
    if snapshot.target == DesignAppsTarget::Unavailable {
        return None;
    }
    let apps = snapshot.apps.clone();
    let choose = snapshot.candidates.len() > 1;
    if apps.is_empty() {
        return if snapshot.target == DesignAppsTarget::Choose {
            Some(DesignAppChip {
                label: "Choose apps…".to_owned(),
                tone: DesignAppTone::Neutral,
                apps,
                choose: true,
                connect_only: false,
            })
        } else {
            Some(DesignAppChip {
                label: "Connect".to_owned(),
                tone: DesignAppTone::Neutral,
                apps,
                choose: false,
                connect_only: true,
            })
        };
    }
    if apps.len() == 1 {
        let label = design_app_label(&apps[0]);
        let tone = design_app_tone(&apps[0]);
        return Some(DesignAppChip { label, tone, apps, choose, connect_only: false });
    }
    let tone = apps.iter().map(design_app_tone).max_by_key(|t| t.rank()).unwrap_or(DesignAppTone::Neutral);
    Some(DesignAppChip { label: format!("{} apps", apps.len()), tone, apps, choose, connect_only: false })
}

/// Whether the chip's menu offers Retry.
pub fn design_app_retryable(status: &DesignAppStatus) -> bool {
    if status.source != DesignAppSource::Started {
        return false;
    }
    if status.phase == DesignAppPhase::Crashed {
        return true;
    }
    if status.phase != DesignAppPhase::Stopped {
        return false;
    }
    matches!(
        status.problem,
        Some(
            DesignAppProblem::InstallFailed { .. }
                | DesignAppProblem::InstallTimeout
                | DesignAppProblem::NodeMissing
                | DesignAppProblem::ManagerMissing { .. }
                | DesignAppProblem::ManagerConflict { .. }
                | DesignAppProblem::UnsupportedManager { .. }
                | DesignAppProblem::NotReady { .. }
                | DesignAppProblem::ExposureUnknown
                | DesignAppProblem::RecoveryFailed
                | DesignAppProblem::ChoiceNotSaved
        )
    )
}

/// The two transitions the chip announces: a crash and a disconnect.
pub fn design_app_announcement(previous: Option<&DesignAppStatus>, next: &DesignAppStatus) -> Option<String> {
    let prev = previous?;
    if prev.phase != DesignAppPhase::Running {
        return None;
    }
    if next.phase == DesignAppPhase::Crashed {
        return Some(format!("{} crashed.", next.framework_label));
    }
    if prev.source == DesignAppSource::Attached
        && next.source == DesignAppSource::Attached
        && next.phase == DesignAppPhase::Stopped
        && next.problem.is_some()
        && let Some(ref origin) = prev.origin
    {
        let host = origin.strip_prefix("http://").unwrap_or(origin);
        return Some(format!("Disconnected from your server at {host}."));
    }
    None
}

/// One entry for the browser panel's Local servers list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignBrowserServer {
    /// Loopback root URL ending with `/`.
    pub url: String,
    /// Display label.
    pub label: String,
}

/// Running design apps for the browser panel's Local servers.
pub fn design_browser_servers(snapshot: &DesignAppsSnapshot) -> Vec<DesignBrowserServer> {
    snapshot
        .apps
        .iter()
        .filter(|s| s.phase == DesignAppPhase::Running)
        .filter_map(|s| {
            let origin = s.origin.as_deref()?;
            Some(DesignBrowserServer {
                url: format!("{origin}/"),
                label: format!("{} · {} · design mode", s.framework_label, consent_display_text(&s.app_root)),
            })
        })
        .collect()
}

/// A piece of script text as the consent card shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsentScriptPart {
    /// Literal text run.
    Text(String),
    /// Line break marker.
    Break,
    /// Collapsed whitespace/blank-line count badge.
    Gap(String),
}

const BLANK_LINE_RUN: usize = 3;
const SPACE_RUN: usize = 8;

static SPACE_RUN_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(&format!(r"\p{{Zs}}{{{SPACE_RUN},}}")).ok());
static BLANK_LINE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\p{Zs}*$").ok());

/// Script text for the consent card: escapes hidden characters, marks line breaks, and collapses
/// long runs of blank lines (>= 3) or spaces (>= 8).
pub fn consent_script_parts(text: &str) -> Vec<ConsentScriptPart> {
    let spaced = |line: &str| -> Vec<ConsentScriptPart> {
        let mut parts = Vec::new();
        let mut at = 0usize;
        if let Some(re) = SPACE_RUN_RE.as_ref() {
            for m in re.find_iter(line) {
                if m.start() > at {
                    parts.push(ConsentScriptPart::Text(line[at..m.start()].to_owned()));
                }
                let count = m.as_str().chars().count();
                parts.push(ConsentScriptPart::Gap(format!("[{count} spaces]")));
                at = m.end();
            }
        }
        if at < line.len() {
            parts.push(ConsentScriptPart::Text(line[at..].to_owned()));
        }
        parts
    };

    let mut lines: Vec<Vec<ConsentScriptPart>> = Vec::new();
    let mut blank: Vec<String> = Vec::new();
    let flush = |blank: &mut Vec<String>, lines: &mut Vec<Vec<ConsentScriptPart>>| {
        if blank.len() >= BLANK_LINE_RUN {
            lines.push(vec![ConsentScriptPart::Gap(format!("[{} blank lines]", blank.len()))]);
        } else {
            for line in blank.iter() {
                lines.push(spaced(line));
            }
        }
        blank.clear();
    };

    let display = consent_display_text(text);
    for line in display.split('\n') {
        if BLANK_LINE_RE.as_ref().is_some_and(|r| r.is_match(line)) {
            blank.push(line.to_owned());
        } else {
            flush(&mut blank, &mut lines);
            lines.push(spaced(line));
        }
    }
    flush(&mut blank, &mut lines);

    let mut out = Vec::new();
    for (index, line) in lines.into_iter().enumerate() {
        if index > 0 {
            out.push(ConsentScriptPart::Break);
        }
        out.extend(line);
    }
    out
}
