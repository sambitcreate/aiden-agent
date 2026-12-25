//! External editor discovery and workspace launch (`main/services/external-editors.ts`,
//! `renderer/lib/editor-preference.ts`).

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_core::{EnvSnapshot, OpenRequest, Opener, Platform};
use aiden_shell::top_bar_presence::{Editor, EditorAccess};

/// Preference key persisted in `rust-ui-state.json` (`PREFERRED_EDITOR_STORAGE_KEY`).
pub const PREFERRED_EDITOR_STORAGE_KEY: &str = "aiden-agent.preferredEditorId";

const FINDER_APP_PATH: &str = "/System/Library/CoreServices/Finder.app";
const APPLICATION_ROOTS: &[&str] = &["/Applications", "/System/Applications", "/System/Applications/Utilities"];

/// Static metadata for a supported external editor (`ExternalEditorDefinition`).
#[derive(Debug, Clone, Copy)]
pub struct ExternalEditorDefinition {
    pub id: &'static str,
    pub label: &'static str,
    pub bundle_ids: &'static [&'static str],
    pub application_names: &'static [&'static str],
    pub linux_executables: &'static [&'static str],
    pub linux_flatpaks: &'static [&'static str],
    pub priority: u32,
}

/// A Linux terminal, or a program that runs in one: found only on `PATH` ([`LinuxTerminal`],
/// [`TERMINAL_PROGRAMS`]), never as a macOS app or a Flatpak.
const fn terminal_program(id: &'static str, label: &'static str, priority: u32) -> ExternalEditorDefinition {
    ExternalEditorDefinition {
        id,
        label,
        bundle_ids: &[],
        application_names: &[],
        linux_executables: &[],
        linux_flatpaks: &[],
        priority,
    }
}

/// `LINUX_TERMINAL_TUI_EXECUTABLES`: editors that run inside the preferred terminal.
const TERMINAL_PROGRAMS: &[&str] = &["nvim", "yazi"];

/// A Linux terminal (`LinuxTerminalId`), in the order Aiden prefers them (`LINUX_TERMINAL_ORDER`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxTerminal {
    /// The desktop's own choice, through `xdg-terminal-exec`.
    Default,
    Foot,
    Ghostty,
    Alacritty,
    Kitty,
    WezTerm,
}

impl LinuxTerminal {
    const ALL: [Self; 6] = [Self::Default, Self::Foot, Self::Ghostty, Self::Alacritty, Self::Kitty, Self::WezTerm];

    /// Its editor id.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Default => "terminal",
            Self::Foot => "foot",
            Self::Ghostty => "ghostty",
            Self::Alacritty => "alacritty",
            Self::Kitty => "kitty",
            Self::WezTerm => "wezterm",
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|terminal| terminal.id() == id)
    }

    const fn executable(self) -> &'static str {
        match self {
            Self::Default => "xdg-terminal-exec",
            other => other.id(),
        }
    }

    /// `buildLinuxTerminalArguments`: opens the terminal in `folder`, running `command` if any.
    #[must_use]
    pub fn arguments(self, folder: &Path, command: &[&OsStr]) -> Vec<OsString> {
        let (mut arguments, separator) = match self {
            Self::Default => (vec![joined("--dir=", folder)], "--"),
            Self::Foot => (vec!["--working-directory".into(), folder.into()], "--"),
            Self::Ghostty => (vec![joined("--working-directory=", folder)], "-e"),
            Self::Alacritty => (vec!["--working-directory".into(), folder.into()], "-e"),
            Self::Kitty => (vec!["--directory".into(), folder.into()], "--"),
            Self::WezTerm => (vec!["start".into(), "--cwd".into(), folder.into()], "--"),
        };
        if !command.is_empty() {
            arguments.push(separator.into());
            arguments.extend(command.iter().map(OsString::from));
        }
        arguments
    }
}

fn joined(option: &str, folder: &Path) -> OsString {
    let mut argument = OsString::from(option);
    argument.push(folder);
    argument
}

/// Ordered editor catalog (`EXTERNAL_EDITOR_DEFINITIONS`).
pub const EXTERNAL_EDITOR_DEFINITIONS: &[ExternalEditorDefinition] = &[
    ExternalEditorDefinition {
        id: "cursor",
        label: "Cursor",
        bundle_ids: &["com.todesktop.230313mzl4w4u92"],
        application_names: &["Cursor"],
        linux_executables: &[],
        linux_flatpaks: &[],
        priority: 10,
    },
    ExternalEditorDefinition {
        id: "vscode",
        label: "VS Code",
        bundle_ids: &["com.microsoft.VSCode"],
        application_names: &["Visual Studio Code"],
        linux_executables: &["code"],
        linux_flatpaks: &["com.visualstudio.code"],
        priority: 20,
    },
    ExternalEditorDefinition {
        id: "vscode-insiders",
        label: "VS Code Insiders",
        bundle_ids: &["com.microsoft.VSCodeInsiders"],
        application_names: &["Visual Studio Code - Insiders"],
        linux_executables: &["code-insiders"],
        linux_flatpaks: &["com.visualstudio.code.insiders"],
        priority: 21,
    },
    ExternalEditorDefinition {
        id: "vscodium",
        label: "VSCodium",
        bundle_ids: &["com.vscodium"],
        application_names: &["VSCodium"],
        linux_executables: &["codium"],
        linux_flatpaks: &["com.vscodium.codium"],
        priority: 22,
    },
    ExternalEditorDefinition {
        id: "zed",
        label: "Zed",
        bundle_ids: &["dev.zed.Zed"],
        application_names: &["Zed"],
        linux_executables: &["zed", "zeditor"],
        linux_flatpaks: &["dev.zed.Zed"],
        priority: 30,
    },
    ExternalEditorDefinition {
        id: "antigravity",
        label: "Antigravity",
        bundle_ids: &["com.google.antigravity", "com.google.antigravity-ide"],
        application_names: &["Antigravity", "Antigravity IDE"],
        linux_executables: &["antigravity"],
        linux_flatpaks: &[],
        priority: 40,
    },
    ExternalEditorDefinition {
        id: "windsurf",
        label: "Windsurf",
        bundle_ids: &[],
        application_names: &["Windsurf"],
        linux_executables: &["windsurf"],
        linux_flatpaks: &[],
        priority: 41,
    },
    ExternalEditorDefinition {
        id: "kiro",
        label: "Kiro",
        bundle_ids: &["dev.kiro.desktop", "com.kiro.app"],
        application_names: &["Kiro"],
        linux_executables: &["kiro"],
        linux_flatpaks: &[],
        priority: 42,
    },
    ExternalEditorDefinition {
        id: "trae",
        label: "Trae",
        bundle_ids: &["com.trae.app"],
        application_names: &["Trae"],
        linux_executables: &["trae"],
        linux_flatpaks: &[],
        priority: 43,
    },
    ExternalEditorDefinition {
        id: "xcode",
        label: "Xcode",
        bundle_ids: &["com.apple.dt.Xcode"],
        application_names: &["Xcode"],
        linux_executables: &[],
        linux_flatpaks: &[],
        priority: 50,
    },
    ExternalEditorDefinition {
        id: "android-studio",
        label: "Android Studio",
        bundle_ids: &["com.google.android.studio"],
        application_names: &["Android Studio"],
        linux_executables: &["studio", "android-studio"],
        linux_flatpaks: &["com.google.AndroidStudio"],
        priority: 51,
    },
    ExternalEditorDefinition {
        id: "intellij-idea",
        label: "IntelliJ IDEA",
        bundle_ids: &["com.jetbrains.intellij", "com.jetbrains.intellij.ce"],
        application_names: &["IntelliJ IDEA", "IntelliJ IDEA CE"],
        linux_executables: &["idea", "idea.sh"],
        linux_flatpaks: &["com.jetbrains.IntelliJ-IDEA-Community", "com.jetbrains.IntelliJ-IDEA-Ultimate"],
        priority: 60,
    },
    ExternalEditorDefinition {
        id: "aqua",
        label: "Aqua",
        bundle_ids: &["com.jetbrains.aqua"],
        application_names: &["Aqua"],
        linux_executables: &[],
        linux_flatpaks: &[],
        priority: 61,
    },
    ExternalEditorDefinition {
        id: "clion",
        label: "CLion",
        bundle_ids: &["com.jetbrains.CLion"],
        application_names: &["CLion"],
        linux_executables: &["clion", "clion.sh"],
        linux_flatpaks: &["com.jetbrains.CLion"],
        priority: 62,
    },
    ExternalEditorDefinition {
        id: "datagrip",
        label: "DataGrip",
        bundle_ids: &["com.jetbrains.datagrip"],
        application_names: &["DataGrip"],
        linux_executables: &["datagrip", "datagrip.sh"],
        linux_flatpaks: &["com.jetbrains.DataGrip"],
        priority: 63,
    },
    ExternalEditorDefinition {
        id: "dataspell",
        label: "DataSpell",
        bundle_ids: &["com.jetbrains.dataspell"],
        application_names: &["DataSpell"],
        linux_executables: &["dataspell", "dataspell.sh"],
        linux_flatpaks: &[],
        priority: 64,
    },
    ExternalEditorDefinition {
        id: "goland",
        label: "GoLand",
        bundle_ids: &["com.jetbrains.goland"],
        application_names: &["GoLand"],
        linux_executables: &["goland", "goland.sh"],
        linux_flatpaks: &[],
        priority: 65,
    },
    ExternalEditorDefinition {
        id: "phpstorm",
        label: "PhpStorm",
        bundle_ids: &["com.jetbrains.PhpStorm"],
        application_names: &["PhpStorm"],
        linux_executables: &["phpstorm", "phpstorm.sh"],
        linux_flatpaks: &["com.jetbrains.PhpStorm"],
        priority: 66,
    },
    ExternalEditorDefinition {
        id: "pycharm",
        label: "PyCharm",
        bundle_ids: &["com.jetbrains.pycharm", "com.jetbrains.pycharm.ce"],
        application_names: &["PyCharm", "PyCharm CE"],
        linux_executables: &["pycharm", "pycharm.sh"],
        linux_flatpaks: &["com.jetbrains.PyCharm-Community", "com.jetbrains.PyCharm-Professional"],
        priority: 67,
    },
    ExternalEditorDefinition {
        id: "rider",
        label: "Rider",
        bundle_ids: &["com.jetbrains.rider"],
        application_names: &["Rider"],
        linux_executables: &["rider", "rider.sh"],
        linux_flatpaks: &["com.jetbrains.Rider"],
        priority: 68,
    },
    ExternalEditorDefinition {
        id: "rubymine",
        label: "RubyMine",
        bundle_ids: &["com.jetbrains.rubymine"],
        application_names: &["RubyMine"],
        linux_executables: &["rubymine", "rubymine.sh"],
        linux_flatpaks: &["com.jetbrains.RubyMine"],
        priority: 69,
    },
    ExternalEditorDefinition {
        id: "rustrover",
        label: "RustRover",
        bundle_ids: &["com.jetbrains.rustrover"],
        application_names: &["RustRover"],
        linux_executables: &["rustrover", "rustrover.sh"],
        linux_flatpaks: &[],
        priority: 70,
    },
    ExternalEditorDefinition {
        id: "webstorm",
        label: "WebStorm",
        bundle_ids: &["com.jetbrains.WebStorm"],
        application_names: &["WebStorm"],
        linux_executables: &["webstorm", "webstorm.sh"],
        linux_flatpaks: &["com.jetbrains.WebStorm"],
        priority: 71,
    },
    ExternalEditorDefinition {
        id: "sublime-text",
        label: "Sublime Text",
        bundle_ids: &["com.sublimetext.4", "com.sublimetext.3"],
        application_names: &["Sublime Text"],
        linux_executables: &["subl", "sublime_text"],
        linux_flatpaks: &["com.sublimetext.three"],
        priority: 80,
    },
    ExternalEditorDefinition {
        id: "nova",
        label: "Nova",
        bundle_ids: &["com.panic.Nova"],
        application_names: &["Nova"],
        linux_executables: &[],
        linux_flatpaks: &[],
        priority: 81,
    },
    ExternalEditorDefinition {
        id: "bbedit",
        label: "BBEdit",
        bundle_ids: &["com.barebones.bbedit"],
        application_names: &["BBEdit"],
        linux_executables: &[],
        linux_flatpaks: &[],
        priority: 82,
    },
    ExternalEditorDefinition {
        id: "textmate",
        label: "TextMate",
        bundle_ids: &["com.macromates.TextMate"],
        application_names: &["TextMate"],
        linux_executables: &[],
        linux_flatpaks: &[],
        priority: 83,
    },
    ExternalEditorDefinition {
        id: "opencode",
        label: "OpenCode",
        bundle_ids: &["ai.opencode.desktop"],
        application_names: &["OpenCode"],
        linux_executables: &["opencode"],
        linux_flatpaks: &[],
        priority: 90,
    },
    ExternalEditorDefinition {
        id: "t3-code",
        label: "T3 Code",
        bundle_ids: &["com.t3tools.t3code"],
        application_names: &["T3 Code", "T3 Code (Alpha)"],
        linux_executables: &["t3-code", "t3code"],
        linux_flatpaks: &[],
        priority: 91,
    },
    terminal_program("nvim", "Neovim", 95),
    terminal_program("yazi", "Yazi", 96),
    terminal_program("terminal", "Terminal", 100),
    terminal_program("foot", "Foot", 101),
    terminal_program("ghostty", "Ghostty", 102),
    terminal_program("alacritty", "Alacritty", 103),
    terminal_program("kitty", "Kitty", 104),
    terminal_program("wezterm", "WezTerm", 105),
    ExternalEditorDefinition {
        id: "finder",
        label: "Finder",
        bundle_ids: &["com.apple.finder"],
        application_names: &["Finder"],
        linux_executables: &[],
        linux_flatpaks: &[],
        priority: u32::MAX,
    },
    ExternalEditorDefinition {
        id: "file-manager",
        label: "Files",
        bundle_ids: &[],
        application_names: &[],
        linux_executables: &[],
        linux_flatpaks: &[],
        priority: u32::MAX,
    },
];

/// A discovered `.app` bundle candidate on macOS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationCandidate {
    pub app_path: PathBuf,
    pub bundle_id: Option<String>,
}

/// Discovered Linux Flatpak apps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxFlatpakInstallation {
    pub executable_path: PathBuf,
    pub application_ids: HashSet<String>,
}

/// How an external editor launches a workspace folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorLaunch {
    Bundle {
        bundle_id: String,
    },
    Executable {
        executable_path: PathBuf,
    },
    Flatpak {
        executable_path: PathBuf,
        application_id: String,
    },
    /// A terminal, opened in the folder.
    Terminal {
        terminal: LinuxTerminal,
        executable_path: PathBuf,
    },
    /// A program run in a terminal, on the folder.
    TerminalProgram {
        terminal: LinuxTerminal,
        terminal_path: PathBuf,
        executable_path: PathBuf,
    },
    FileManager,
}

/// A resolved installed external editor (`ResolvedExternalEditor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedExternalEditor {
    pub id: String,
    pub label: String,
    pub app_path: PathBuf,
    pub launch: EditorLaunch,
}

impl ResolvedExternalEditor {
    /// Synthetic file-manager entry matching the current OS.
    pub fn file_manager(platform: Platform) -> Self {
        match platform {
            Platform::MacOs => Self {
                id: "finder".to_owned(),
                label: "Finder".to_owned(),
                app_path: PathBuf::from(FINDER_APP_PATH),
                launch: EditorLaunch::FileManager,
            },
            Platform::Linux | Platform::Other => Self {
                id: "file-manager".to_owned(),
                label: "Files".to_owned(),
                app_path: PathBuf::new(),
                launch: EditorLaunch::FileManager,
            },
        }
    }
}

/// Current desktop state for the Open-in-editor top-bar picker.
#[derive(Debug, Clone, Default)]
pub struct ExternalEditorsState {
    pub editors: Vec<ResolvedExternalEditor>,
    pub preferred_id: Option<String>,
    pub discovered: bool,
    pub discovering: bool,
    /// Tests run under `AppHarness` seed/discover via memory and record opens instead of launching.
    pub record_only: bool,
    pub opened: Vec<(String, PathBuf)>,
}

impl ExternalEditorsState {
    /// Projects into the shell crate's [`EditorAccess`] view model.
    pub fn to_access(
        &self,
        workspace_id: Option<String>,
        folder_path: Option<String>,
        shortcut: Option<String>,
    ) -> EditorAccess {
        EditorAccess {
            workspace_id,
            folder_path,
            editors: self.editors.iter().map(|e| Editor::new(&e.id, &e.label)).collect(),
            preferred: resolve_preferred_editor_id(&self.editors, self.preferred_id.as_deref()),
            shortcut,
        }
    }
}

/// `resolvePreferredEditorId`: stored editor if still present, else first available.
pub fn resolve_preferred_editor_id(editors: &[ResolvedExternalEditor], stored: Option<&str>) -> Option<String> {
    if let Some(id) = stored.filter(|id| editors.iter().any(|e| e.id == *id)) {
        return Some(id.to_owned());
    }
    editors.first().map(|e| e.id.clone())
}

fn normalize(value: Option<&str>) -> String {
    value.map(|v| v.trim().to_ascii_lowercase()).unwrap_or_default()
}

fn app_name_of(app_path: &Path) -> String {
    let base = app_path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    base.strip_suffix(".app").or_else(|| base.strip_suffix(".APP")).unwrap_or(base).to_owned()
}

fn candidate_rank(def: &ExternalEditorDefinition, candidate: &ApplicationCandidate) -> Option<usize> {
    let bundle_id = normalize(candidate.bundle_id.as_deref());
    if !bundle_id.is_empty()
        && let Some(idx) = def.bundle_ids.iter().position(|b| b.to_ascii_lowercase() == bundle_id)
    {
        return Some(idx);
    }
    let name = app_name_of(&candidate.app_path).trim().to_ascii_lowercase();
    def.application_names.iter().position(|n| n.to_ascii_lowercase() == name).map(|idx| def.bundle_ids.len() + idx)
}

/// Filters and ranks macOS application candidates (`resolveInstalledEditorApplications`).
pub fn resolve_installed_editor_applications(candidates: &[ApplicationCandidate]) -> Vec<ResolvedExternalEditor> {
    let mut unique = Vec::new();
    let mut seen = HashSet::new();
    for c in candidates {
        if seen.insert(c.app_path.clone()) {
            unique.push(c);
        }
    }

    let mut resolved = Vec::new();
    for def in EXTERNAL_EDITOR_DEFINITIONS {
        if def.id == "finder" || def.id == "file-manager" {
            continue;
        }
        let mut matches: Vec<(&ApplicationCandidate, usize)> =
            unique.iter().filter_map(|&c| candidate_rank(def, c).map(|r| (c, r))).collect();
        matches.sort_by(|(lc, lr), (rc, rr)| lr.cmp(rr).then_with(|| lc.app_path.cmp(&rc.app_path)));
        let Some((selected, _)) = matches.first() else { continue };
        let Some(bundle_id) = selected.bundle_id.as_deref().filter(|b| !b.is_empty()) else { continue };
        resolved.push((
            def.priority,
            ResolvedExternalEditor {
                id: def.id.to_owned(),
                label: def.label.to_owned(),
                app_path: selected.app_path.clone(),
                launch: EditorLaunch::Bundle { bundle_id: bundle_id.to_owned() },
            },
        ));
    }
    resolved.sort_by_key(|(priority, _)| *priority);
    resolved.into_iter().map(|(_, editor)| editor).collect()
}

/// Search roots for Linux editor binaries (`linuxExecutableSearchPaths`).
pub fn linux_executable_search_paths(path_env: Option<&str>, home: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut push = |p: PathBuf| {
        if !p.as_os_str().is_empty() && !out.contains(&p) {
            out.push(p);
        }
    };
    if let Some(raw) = path_env {
        for part in std::env::split_paths(raw) {
            push(part);
        }
    }
    for fixed in ["/usr/local/bin", "/usr/bin", "/snap/bin"] {
        push(PathBuf::from(fixed));
    }
    if let Some(home) = home {
        push(home.join(".local/bin"));
        push(home.join(".local/share/JetBrains/Toolbox/scripts"));
    }
    out
}

/// Resolves installed Linux executables & Flatpak apps (`resolveInstalledLinuxEditors`).
pub fn resolve_installed_linux_editors(
    search_paths: &[PathBuf],
    flatpak: Option<&LinuxFlatpakInstallation>,
) -> Vec<ResolvedExternalEditor> {
    let terminal_path = |terminal: LinuxTerminal| find_linux_executable(&[terminal.executable()], search_paths);
    let preferred_terminal = LinuxTerminal::ALL.into_iter().find_map(|t| terminal_path(t).map(|path| (t, path)));
    let mut resolved = Vec::new();
    for def in EXTERNAL_EDITOR_DEFINITIONS {
        let found = if TERMINAL_PROGRAMS.contains(&def.id) {
            preferred_terminal.as_ref().and_then(|(terminal, terminal_path)| {
                let path = find_linux_executable(&[def.id], search_paths)?;
                let launch = EditorLaunch::TerminalProgram {
                    terminal: *terminal,
                    terminal_path: terminal_path.clone(),
                    executable_path: path.clone(),
                };
                Some((path, launch))
            })
        } else if let Some(terminal) = LinuxTerminal::from_id(def.id) {
            terminal_path(terminal)
                .map(|path| (path.clone(), EditorLaunch::Terminal { terminal, executable_path: path }))
        } else {
            find_linux_executable(def.linux_executables, search_paths)
                .map(|path| (path.clone(), EditorLaunch::Executable { executable_path: path }))
                .or_else(|| {
                    let flatpak = flatpak?;
                    let id = def.linux_flatpaks.iter().find(|id| flatpak.application_ids.contains(**id))?;
                    let launch = EditorLaunch::Flatpak {
                        executable_path: flatpak.executable_path.clone(),
                        application_id: (*id).to_owned(),
                    };
                    Some((flatpak.executable_path.clone(), launch))
                })
        };
        if let Some((app_path, launch)) = found {
            resolved.push(ResolvedExternalEditor {
                id: def.id.to_owned(),
                label: def.label.to_owned(),
                app_path,
                launch,
            });
        }
    }
    resolved
}

/// `findLinuxExecutable`: the first directory holding any of `names` wins. Relative directories are
/// skipped, so a workspace can never supply its own launcher.
fn find_linux_executable(names: &[&str], search_paths: &[PathBuf]) -> Option<PathBuf> {
    search_paths
        .iter()
        .filter(|root| root.is_absolute())
        .flat_map(|root| names.iter().map(move |name| root.join(name)))
        .find(|candidate| is_executable_file(candidate))
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else { return false };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn escape_spotlight(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn spotlight_query() -> String {
    let mut clauses = Vec::new();
    for def in EXTERNAL_EDITOR_DEFINITIONS {
        if def.id == "finder" || def.id == "file-manager" {
            continue;
        }
        for b in def.bundle_ids {
            clauses.push(format!("kMDItemCFBundleIdentifier == \"{}\"cd", escape_spotlight(b)));
        }
        for name in def.application_names {
            clauses.push(format!("kMDItemFSName == \"{}\"cd", escape_spotlight(&format!("{name}.app"))));
        }
    }
    format!("kMDItemContentType == \"com.apple.application-bundle\" && ({})", clauses.join(" || "))
}

fn read_bundle_identifier(app_path: &Path) -> Option<String> {
    let output = Command::new("/usr/bin/mdls")
        .args(["-raw", "-name", "kMDItemCFBundleIdentifier"])
        .arg(app_path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().trim_matches('"').to_owned();
    (!text.is_empty() && text != "(null)").then_some(text)
}

fn discover_macos_editors(home: Option<&Path>) -> Vec<ResolvedExternalEditor> {
    let mut paths: Vec<PathBuf> = Vec::new();
    if let Ok(output) = Command::new("/usr/bin/mdfind").arg(spotlight_query()).output()
        && output.status.success()
    {
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                paths.push(PathBuf::from(trimmed));
            }
        }
    }
    let mut roots: Vec<PathBuf> = APPLICATION_ROOTS.iter().map(PathBuf::from).collect();
    if let Some(home) = home {
        roots.push(home.join("Applications"));
    }
    for def in EXTERNAL_EDITOR_DEFINITIONS {
        if def.id == "finder" || def.id == "file-manager" {
            continue;
        }
        for name in def.application_names {
            for root in &roots {
                paths.push(root.join(format!("{name}.app")));
            }
        }
    }
    let mut unique = HashSet::new();
    let candidates: Vec<ApplicationCandidate> = paths
        .into_iter()
        .filter(|p| unique.insert(p.clone()))
        .filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("app")) && p.is_dir())
        .map(|app_path| {
            let bundle_id = read_bundle_identifier(&app_path);
            ApplicationCandidate { app_path, bundle_id }
        })
        .collect();
    resolve_installed_editor_applications(&candidates)
}

fn discover_linux_editors(env: &EnvSnapshot) -> Vec<ResolvedExternalEditor> {
    let home = aiden_profile::home_dir(env);
    let search_paths = linux_executable_search_paths(env.get("PATH"), home.as_deref());
    let flatpak = search_paths
        .iter()
        .filter(|root| root.is_absolute())
        .map(|root| root.join("flatpak"))
        .find(|p| is_executable_file(p))
        .and_then(|executable_path| {
            let output =
                Command::new(&executable_path).args(["list", "--app", "--columns=application"]).output().ok()?;
            output.status.success().then(|| LinuxFlatpakInstallation {
                executable_path,
                application_ids: String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .map(|l| l.trim().to_owned())
                    .filter(|l| !l.is_empty())
                    .collect(),
            })
        });
    resolve_installed_linux_editors(&search_paths, flatpak.as_ref())
}

/// Discovers installed editors plus the platform file manager (`discoverExternalEditors`).
pub fn discover_external_editors(platform: Platform, env: &EnvSnapshot) -> Vec<ResolvedExternalEditor> {
    let mut editors = match platform {
        Platform::MacOs => discover_macos_editors(aiden_profile::home_dir(env).as_deref()),
        Platform::Linux => discover_linux_editors(env),
        Platform::Other => Vec::new(),
    };
    editors.push(ResolvedExternalEditor::file_manager(platform));
    editors
}

/// Starts an installed editor's own program or app bundle on a folder (`launchApplication`).
pub trait EditorLauncher {
    /// Runs `program` with exactly `args`, never through a shell. A bundle launch (`wait`) reports
    /// the launcher's own failure; an editor started directly may live until it is closed, so only
    /// its start is checked. `cwd` is the folder the program starts in, or Aiden's own.
    fn launch(&self, program: &Path, args: &[&OsStr], cwd: Option<&Path>, wait: bool) -> std::io::Result<()>;
}

/// The real launcher: child processes with no standard streams.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemEditorLauncher;

impl EditorLauncher for SystemEditorLauncher {
    fn launch(&self, program: &Path, args: &[&OsStr], cwd: Option<&Path>, wait: bool) -> std::io::Result<()> {
        let mut command = Command::new(program);
        command.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        #[cfg(unix)]
        {
            // `detached: true`: the editor outlives Aiden and its signals.
            use std::os::unix::process::CommandExt as _;
            command.process_group(0);
        }
        let mut child = command.spawn_locked()?;
        if !wait {
            // Reaped when the editor closes, so it never stays behind as a zombie.
            std::thread::spawn(move || child.wait());
            return Ok(());
        }
        let status = child.wait()?;
        if status.success() { Ok(()) } else { Err(std::io::Error::other(format!("the launcher ended with {status}"))) }
    }
}

/// `launchApplicationBundle`: `/usr/bin/open -b <bundle id> <folder>`.
pub fn launch_application_bundle(
    bundle_id: &str,
    folder_path: &Path,
    launcher: &dyn EditorLauncher,
) -> std::io::Result<()> {
    launcher.launch(
        Path::new("/usr/bin/open"),
        &[OsStr::new("-b"), OsStr::new(bundle_id), folder_path.as_os_str()],
        None,
        true,
    )
}

/// What [`open_folder_in_external_editor`] reaches outside this module.
pub struct OpenFolderInEditor<'a> {
    /// The computer's platform (an editor may have no supported launcher on Linux).
    pub platform: Platform,
    /// A fresh discovery: an editor may have gone since the menu was drawn.
    pub editors: &'a dyn Fn() -> Vec<ResolvedExternalEditor>,
    /// Opens a folder in the platform file manager.
    pub opener: &'a dyn Opener,
    /// Starts an editor.
    pub launcher: &'a dyn EditorLauncher,
}

/// `openFolderInExternalEditor`: checks the editor id and the folder, looks for the editor again,
/// then opens the folder in it.
pub fn open_folder_in_external_editor(
    folder_path: &Path,
    editor_id: &str,
    deps: &OpenFolderInEditor<'_>,
) -> Result<(), String> {
    let definition = EXTERNAL_EDITOR_DEFINITIONS
        .iter()
        .find(|definition| definition.id == editor_id)
        .ok_or_else(|| format!("Unknown editor: {editor_id}"))?;
    // An absolute path can never be read as one of the editor's options.
    let folder = std::path::absolute(folder_path)
        .map_err(|_| format!("Workspace folder is no longer available: {}", folder_path.display()))?;
    let meta = std::fs::metadata(&folder)
        .map_err(|_| format!("Workspace folder is no longer available: {}", folder.display()))?;
    if !meta.is_dir() {
        return Err(format!("Workspace path is not a folder: {}", folder.display()));
    }
    let Some(editor) = (deps.editors)().into_iter().find(|editor| editor.id == editor_id) else {
        let supported = matches!(editor_id, "finder" | "file-manager")
            || !definition.linux_executables.is_empty()
            || !definition.linux_flatpaks.is_empty()
            || TERMINAL_PROGRAMS.contains(&editor_id)
            || LinuxTerminal::from_id(editor_id).is_some();
        return Err(if deps.platform == Platform::Linux && !supported {
            format!("Opening {} from Aiden is not supported on Linux.", definition.label)
        } else {
            format!("{} is no longer installed.", definition.label)
        });
    };
    let in_terminal = |program: &Path, arguments: Vec<OsString>| {
        let arguments: Vec<&OsStr> = arguments.iter().map(OsString::as_os_str).collect();
        deps.launcher.launch(program, &arguments, Some(&folder), false)
    };
    let failed = |error: &dyn std::fmt::Display| format!("Could not open workspace in {}: {error}", editor.label);
    match &editor.launch {
        EditorLaunch::FileManager => deps.opener.open(OpenRequest::Path(folder)).map_err(|error| failed(&error)),
        EditorLaunch::Bundle { bundle_id } => {
            launch_application_bundle(bundle_id, &folder, deps.launcher).map_err(|error| failed(&error))
        }
        EditorLaunch::Executable { executable_path } => {
            deps.launcher.launch(executable_path, &[folder.as_os_str()], None, false).map_err(|error| failed(&error))
        }
        EditorLaunch::Flatpak { executable_path, application_id } => deps
            .launcher
            .launch(executable_path, &[OsStr::new("run"), OsStr::new(application_id), folder.as_os_str()], None, false)
            .map_err(|error| failed(&error)),
        EditorLaunch::Terminal { terminal, executable_path } => {
            in_terminal(executable_path, terminal.arguments(&folder, &[])).map_err(|error| failed(&error))
        }
        EditorLaunch::TerminalProgram { terminal, terminal_path, executable_path } => {
            in_terminal(terminal_path, terminal.arguments(&folder, &[executable_path.as_os_str(), folder.as_os_str()]))
                .map_err(|error| failed(&error))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_installed_macos_editors_by_priority_and_prefers_stored_id() {
        let candidates = vec![
            ApplicationCandidate {
                app_path: PathBuf::from("/Applications/Visual Studio Code.app"),
                bundle_id: Some("com.microsoft.VSCode".to_owned()),
            },
            ApplicationCandidate {
                app_path: PathBuf::from("/Applications/Cursor.app"),
                bundle_id: Some("com.todesktop.230313mzl4w4u92".to_owned()),
            },
        ];
        let editors = resolve_installed_editor_applications(&candidates);
        let ids: Vec<&str> = editors.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["cursor", "vscode"]);
        assert_eq!(resolve_preferred_editor_id(&editors, Some("vscode")).as_deref(), Some("vscode"));
        assert_eq!(resolve_preferred_editor_id(&editors, Some("missing")).as_deref(), Some("cursor"));
    }

    #[test]
    fn resolves_linux_flatpak_editors_when_no_binary_on_path() {
        let fp = LinuxFlatpakInstallation {
            executable_path: PathBuf::from("/usr/bin/flatpak"),
            application_ids: ["dev.zed.Zed".to_owned()].into_iter().collect(),
        };
        let editors = resolve_installed_linux_editors(&[], Some(&fp));
        assert_eq!(editors.len(), 1);
        assert_eq!(editors[0].id, "zed");
    }
}
