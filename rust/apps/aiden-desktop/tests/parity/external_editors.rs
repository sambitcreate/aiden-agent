//! port-of: main/services/external-editors.test.ts
//!
//! Linux discovery also looks in the machine's fixed folders (`/usr/local/bin`, …), so the cases
//! that run it keep only what it found under their own temporary root.

use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use aiden_core::{Clock, EnvSnapshot, OpenRequest, Opener, Platform, RecordingOpener, SystemClock};
use aiden_desktop::core::external_editors::{
    ApplicationCandidate, EditorLaunch, EditorLauncher, LinuxFlatpakInstallation, LinuxTerminal, OpenFolderInEditor,
    ResolvedExternalEditor, SystemEditorLauncher, discover_external_editors, launch_application_bundle,
    linux_executable_search_paths, open_folder_in_external_editor, resolve_installed_editor_applications,
    resolve_installed_linux_editors,
};
use aiden_testkit::TempRoot;

const CURSOR_BUNDLE: &str = "com.todesktop.230313mzl4w4u92";

fn cursor() -> ResolvedExternalEditor {
    ResolvedExternalEditor {
        id: "cursor".to_owned(),
        label: "Cursor".to_owned(),
        app_path: PathBuf::from("/Applications/Cursor.app"),
        launch: EditorLaunch::Bundle { bundle_id: CURSOR_BUNDLE.to_owned() },
    }
}

/// Records each launch, and fails it with `error` when one is set.
#[derive(Default)]
struct Launches {
    seen: RefCell<Vec<(PathBuf, Vec<String>)>>,
    error: Option<&'static str>,
}

impl EditorLauncher for Launches {
    fn launch(&self, program: &Path, args: &[&OsStr], _cwd: Option<&Path>, _wait: bool) -> io::Result<()> {
        let args = args.iter().map(|arg| arg.to_string_lossy().into_owned()).collect();
        self.seen.borrow_mut().push((program.to_owned(), args));
        self.error.map_or(Ok(()), |error| Err(io::Error::other(error)))
    }
}

/// `shell.openPath` that found no handler.
struct NoHandler;
impl Opener for NoHandler {
    fn open(&self, _: OpenRequest) -> Result<(), String> {
        Err("no handler".to_owned())
    }
}

/// Opens `folder` on a Mac where `editors` are installed.
fn open(
    folder: &Path,
    id: &str,
    editors: &[ResolvedExternalEditor],
    opener: &dyn Opener,
    launcher: &dyn EditorLauncher,
) -> Result<(), String> {
    let editors = || editors.to_vec();
    open_folder_in_external_editor(
        folder,
        id,
        &OpenFolderInEditor { platform: Platform::MacOs, editors: &editors, opener, launcher },
    )
}

fn executable(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    mode(path, 0o755);
}

fn mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// What a Linux computer with this `PATH` discovers under `root`, plus its file manager.
fn discover(root: &Path, path: Option<&str>) -> Vec<ResolvedExternalEditor> {
    let home = root.join("home").to_string_lossy().into_owned();
    let mut env = vec![("HOME".to_owned(), home)];
    env.extend(path.map(|path| ("PATH".to_owned(), path.to_owned())));
    discover_external_editors(Platform::Linux, &EnvSnapshot::from_pairs(env))
        .into_iter()
        .filter(|editor| editor.launch == EditorLaunch::FileManager || editor.app_path.starts_with(root))
        .collect()
}

fn ids(editors: &[ResolvedExternalEditor]) -> Vec<&str> {
    editors.iter().map(|editor| editor.id.as_str()).collect()
}

/// Opens `folder` on that Linux computer with the real launcher.
fn open_on_linux(root: &Path, path: &str, folder: &Path, id: &str) -> Result<(), String> {
    let editors = || discover(root, Some(path));
    let opener = RecordingOpener::new();
    open_folder_in_external_editor(
        folder,
        id,
        &OpenFolderInEditor {
            platform: Platform::Linux,
            editors: &editors,
            opener: &opener,
            launcher: &SystemEditorLauncher,
        },
    )
}

/// A launcher that records itself and its arguments, one per line, in `marker`. It renames a
/// finished file into place, so a reader never sees a partial one.
fn recording_launcher(path: &Path, marker: &Path) {
    executable(
        path,
        &format!(
            "printf '%s\\n' '{}' \"$@\" > '{marker}.partial'\nmv '{marker}.partial' '{marker}'",
            path.display(),
            marker = marker.display()
        ),
    );
}

/// The lines a recording launcher wrote.
fn wait_for(marker: &Path) -> Vec<String> {
    let clock = SystemClock::new();
    let started = clock.monotonic();
    let (_open, pause) = std::sync::mpsc::channel::<()>();
    while !marker.exists() {
        assert!(clock.monotonic() - started < Duration::from_secs(20), "the launcher never ran");
        pause.recv_timeout(Duration::from_millis(10)).ok();
    }
    std::fs::read_to_string(marker).unwrap().lines().map(str::to_owned).collect()
}

/// ts: filters unknown apps and coalesces duplicate Antigravity bundles
#[test]
fn filters_unknown_apps_and_coalesces_duplicate_antigravity_bundles() {
    let candidate = |app_path: &str, bundle_id: &str| ApplicationCandidate {
        app_path: PathBuf::from(app_path),
        bundle_id: Some(bundle_id.to_owned()),
    };
    let resolved = resolve_installed_editor_applications(&[
        candidate("/Applications/Antigravity IDE.app", "com.google.antigravity-ide"),
        candidate("/Applications/Antigravity.app", "com.google.antigravity"),
        candidate("/Applications/Cursor.app", CURSOR_BUNDLE),
        candidate("/Applications/Devin.app", "com.exafunction.windsurf"),
        candidate("/Applications/Unknown.app", "example.unknown"),
    ]);
    let found: Vec<_> = resolved.iter().map(|e| (e.id.as_str(), e.app_path.to_str().unwrap())).collect();
    assert_eq!(found, [("cursor", "/Applications/Cursor.app"), ("antigravity", "/Applications/Antigravity.app")]);
}

/// ts: rejects an unknown editor ID before touching the workspace path
#[test]
fn rejects_an_unknown_editor_id_before_touching_the_workspace_path() {
    // The folder does not exist either, and that is not what the answer is about.
    let error =
        open(Path::new("/missing/workspace"), "not-a-real-editor", &[], &NoHandler, &Launches::default()).unwrap_err();
    assert_eq!(error, "Unknown editor: not-a-real-editor");
}

/// ts: rejects missing and non-directory workspace folders
#[test]
fn rejects_missing_and_non_directory_workspace_folders() {
    let root = TempRoot::new();
    let file = root.path().join("file.txt");
    std::fs::write(&file, "x").unwrap();
    let launches = Launches::default();
    let at = |folder: &Path| open(folder, "cursor", &[cursor()], &NoHandler, &launches).unwrap_err();
    assert!(at(&root.path().join("missing")).contains("Workspace folder is no longer available"));
    assert!(at(&file).contains("Workspace path is not a folder"));
    assert!(launches.seen.borrow().is_empty());
}

/// ts: launches with fixed open arguments and never interprets the folder as shell syntax
#[test]
fn launches_with_fixed_open_arguments_and_never_interprets_the_folder_as_shell_syntax() {
    let folder = "/tmp/workspace; touch should-not-exist";
    let launches = Launches::default();
    launch_application_bundle(CURSOR_BUNDLE, Path::new(folder), &launches).unwrap();
    let args = ["-b", CURSOR_BUNDLE, folder].map(str::to_owned).to_vec();
    assert_eq!(*launches.seen.borrow(), [(PathBuf::from("/usr/bin/open"), args)]);
}

/// ts: refreshes availability before launching the selected editor
#[test]
fn refreshes_availability_before_launching_the_selected_editor() {
    let root = TempRoot::new();
    let looked = RefCell::new(0);
    let editors = || {
        *looked.borrow_mut() += 1;
        vec![cursor()]
    };
    let launches = Launches::default();
    open_folder_in_external_editor(
        root.path(),
        "cursor",
        &OpenFolderInEditor { platform: Platform::MacOs, editors: &editors, opener: &NoHandler, launcher: &launches },
    )
    .unwrap();
    assert_eq!(*looked.borrow(), 1);
    let seen = launches.seen.borrow();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].1.last().map(String::as_str), root.path().to_str());
}

/// ts: Linux editor lookup includes distro, Snap, user, and Toolbox command locations
#[test]
fn linux_editor_lookup_includes_distro_snap_user_and_toolbox_command_locations() {
    assert_eq!(
        linux_executable_search_paths(Some("/custom/bin:/usr/bin"), Some(Path::new("/home/aiden"))),
        [
            "/custom/bin",
            "/usr/bin",
            "/usr/local/bin",
            "/snap/bin",
            "/home/aiden/.local/bin",
            "/home/aiden/.local/share/JetBrains/Toolbox/scripts",
        ]
        .map(PathBuf::from)
    );
}

/// ts: Linux editor lookup recognizes common Flatpak application IDs
#[test]
fn linux_editor_lookup_recognizes_common_flatpak_application_ids() {
    let flatpak = LinuxFlatpakInstallation {
        executable_path: PathBuf::from("/usr/bin/flatpak"),
        application_ids: HashSet::from(["com.visualstudio.code".to_owned()]),
    };
    assert_eq!(
        resolve_installed_linux_editors(&[], Some(&flatpak)),
        [ResolvedExternalEditor {
            id: "vscode".to_owned(),
            label: "VS Code".to_owned(),
            app_path: PathBuf::from("/usr/bin/flatpak"),
            launch: EditorLaunch::Flatpak {
                executable_path: PathBuf::from("/usr/bin/flatpak"),
                application_id: "com.visualstudio.code".to_owned(),
            },
        }]
    );
}

/// ts: rejects an editor that disappeared after discovery
#[test]
fn rejects_an_editor_that_disappeared_after_discovery() {
    let root = TempRoot::new();
    let error = open(root.path(), "vscode", &[], &NoHandler, &Launches::default()).unwrap_err();
    assert_eq!(error, "VS Code is no longer installed.");
}

/// ts: Linux discovers executable editor launchers and keeps the file manager last
#[test]
fn linux_discovers_executable_editor_launchers_and_keeps_the_file_manager_last() {
    let root = TempRoot::new();
    for name in ["cursor", "code", "code-insiders", "codium", "zed", "subl"] {
        executable(&root.path().join(name), "exit 0");
    }
    let editors = discover(root.path(), root.path().to_str());
    assert_eq!(ids(&editors), ["vscode", "vscode-insiders", "vscodium", "zed", "sublime-text", "file-manager"]);
    assert_eq!(editors.last().unwrap().label, "Files");
}

/// ts: Linux omits unavailable launchers, non-executable files, directories and relative PATH entries
#[test]
fn linux_omits_unavailable_launchers_non_executable_files_directories_and_relative_path_entries() {
    let root = TempRoot::new();
    std::fs::write(root.path().join("codium"), "not executable").unwrap();
    std::fs::create_dir(root.path().join("code")).unwrap();
    // A relative entry that does reach an executable from this process's own folder.
    let relative = TempRoot::new();
    executable(&relative.path().join("zed"), "exit 0");
    let up = "../".repeat(std::env::current_dir().unwrap().components().count());
    let entry = format!("{up}{}", relative.path().strip_prefix("/").unwrap().display());
    assert!(Path::new(&entry).join("zed").exists());

    let path = format!(":{entry}:{}", root.path().display());
    let all = resolve_installed_linux_editors(&linux_executable_search_paths(Some(&path), None), None);
    assert!(all.iter().all(|editor| editor.app_path.is_absolute()), "{all:?}");
    let editors = discover(root.path(), Some(&path));
    assert_eq!(editors, [ResolvedExternalEditor::file_manager(Platform::Linux)]);
}

/// ts: Linux launches a discovered editor with a single absolute workspace argument
#[test]
fn linux_launches_a_discovered_editor_with_a_single_absolute_workspace_argument() {
    let root = TempRoot::new();
    let path = root.path().to_str().unwrap();
    let marker = root.path().join("argv");
    let launcher = root.path().join("code");
    recording_launcher(&launcher, &marker);
    let workspace = root.path().join("--workspace ; $() ' spaces");
    std::fs::create_dir(&workspace).unwrap();

    open_on_linux(root.path(), path, &workspace, "vscode").unwrap();
    assert_eq!(wait_for(&marker), [launcher.to_str().unwrap(), workspace.to_str().unwrap()]);

    std::fs::remove_file(&launcher).unwrap();
    let error = open_on_linux(root.path(), path, &workspace, "vscode").unwrap_err();
    assert!(error.contains("no longer installed"), "{error}");
}

/// ts: executable launch failures are reported and leading-option paths become absolute
#[test]
fn executable_launch_failures_are_reported_and_leading_option_paths_become_absolute() {
    let missing =
        SystemEditorLauncher.launch(Path::new("/nonexistent/aiden-editor"), &[OsStr::new("/tmp")], None, false);
    assert_eq!(missing.unwrap_err().kind(), io::ErrorKind::NotFound);

    let editor = ResolvedExternalEditor {
        launch: EditorLaunch::Executable { executable_path: PathBuf::from("/usr/bin/cursor") },
        ..cursor()
    };
    let launches = Launches { error: Some("EACCES"), ..Launches::default() };
    // `tests` is a folder next to this crate's manifest, where cargo runs its tests.
    let error = open(Path::new("tests"), "cursor", &[editor], &NoHandler, &launches).unwrap_err();
    assert_eq!(error, "Could not open workspace in Cursor: EACCES");
    let absolute = std::env::current_dir().unwrap().join("tests").to_string_lossy().into_owned();
    assert_eq!(*launches.seen.borrow(), [(PathBuf::from("/usr/bin/cursor"), vec![absolute])]);
}

/// ts: file manager preserves shell.openPath and uses its returned platform label in errors
#[test]
fn file_manager_opens_the_folder_and_uses_its_platform_label_in_errors() {
    let root = TempRoot::new();
    for (platform, id, label) in [(Platform::MacOs, "finder", "Finder"), (Platform::Linux, "file-manager", "Files")] {
        let editors = [ResolvedExternalEditor::file_manager(platform)];
        let opener = RecordingOpener::new();
        let launches = Launches::default();
        open(root.path(), id, &editors, &opener, &launches).unwrap();
        assert_eq!(opener.requests(), [OpenRequest::Path(root.path().to_owned())]);
        assert!(launches.seen.borrow().is_empty(), "the file manager is not launched as an editor");
        let error = open(root.path(), id, &editors, &NoHandler, &launches).unwrap_err();
        assert_eq!(error, format!("Could not open workspace in {label}: no handler"));
    }
}

/// ts: Linux honors PATH precedence, follows launcher symlinks and skips unusable earlier entries
#[test]
fn linux_honors_path_precedence_follows_launcher_symlinks_and_skips_unusable_earlier_entries() {
    let root = TempRoot::new();
    let (first, second) = (root.path().join("first"), root.path().join("second"));
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    let target = root.path().join("editor executable");
    executable(&target, "exit 0");
    std::fs::write(first.join("code"), "no execution").unwrap();
    std::os::unix::fs::symlink(&target, second.join("code")).unwrap();
    let path = format!("{}:{}", first.display(), second.display());
    let editors = discover(root.path(), Some(&path));
    assert_eq!(ids(&editors), ["vscode", "file-manager"]);
    assert_eq!(editors[0].launch, EditorLaunch::Executable { executable_path: second.join("code") });
    // A denied or broken launcher disappears on the next look.
    mode(&target, 0o644);
    assert_eq!(ids(&discover(root.path(), Some(&path))), ["file-manager"]);
    assert_eq!(discover(root.path(), None).last().unwrap().label, "Files");
}

/// ts: Linux Zed aliases preserve PATH precedence, executable guards and literal workspace argv
#[test]
fn linux_zed_aliases_preserve_path_precedence_executable_guards_and_literal_workspace_argv() {
    let root = TempRoot::new();
    let (first, second) = (root.path().join("first"), root.path().join("second"));
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    let workspace = root.path().join("--project ; $() ' spaces");
    std::fs::create_dir(&workspace).unwrap();
    let marker = root.path().join("zed-argv");
    let path = format!("{}:{}", first.display(), second.display());
    let assert_launch = |expected: &Path| {
        drop(std::fs::remove_file(&marker));
        assert_eq!(ids(&discover(root.path(), Some(&path))), ["zed", "file-manager"]);
        open_on_linux(root.path(), &path, &workspace, "zed").unwrap();
        assert_eq!(wait_for(&marker), [expected.to_str().unwrap(), workspace.to_str().unwrap()]);
    };
    let alias = first.join("zeditor");
    recording_launcher(&alias, &marker);
    assert_launch(&alias); // A zeditor-only installation must be available.
    let later = second.join("zed");
    recording_launcher(&later, &marker);
    assert_launch(&alias); // An earlier PATH entry beats a preferred name in a later one.
    let preferred = first.join("zed");
    recording_launcher(&preferred, &marker);
    assert_launch(&preferred); // The tie-break in a single folder.
    mode(&preferred, 0o644);
    assert_launch(&alias);
    mode(&alias, 0o644);
    assert_launch(&later);
    std::fs::remove_file(&alias).unwrap();
    std::fs::create_dir(&alias).unwrap();
    assert_launch(&later); // An executable folder is not a launcher.
    std::fs::remove_file(&later).unwrap();
    assert_eq!(ids(&discover(root.path(), Some(&path))), ["file-manager"]);
    let error = open_on_linux(root.path(), &path, &workspace, "zed").unwrap_err();
    assert!(error.contains("no longer installed"), "{error}");
}

/// ts: Linux excludes Cursor until its launcher has a reliable editor-surface contract
#[test]
fn linux_excludes_cursor_until_its_launcher_has_a_reliable_editor_surface_contract() {
    let root = TempRoot::new();
    let path = root.path().to_str().unwrap();
    executable(&root.path().join("cursor"), "exit 0");
    assert_eq!(ids(&discover(root.path(), Some(path))), ["file-manager"]);
    let error = open_on_linux(root.path(), path, root.path(), "cursor").unwrap_err();
    assert_eq!(error, "Opening Cursor from Aiden is not supported on Linux.");
}

/// rust-only (a main v0.74 title): Linux discovers antigravity and t3-code executables while preserving order
#[test]
fn linux_discovers_antigravity_and_t3_code_executables_while_preserving_order() {
    let root = TempRoot::new();
    for name in ["antigravity", "t3-code"] {
        executable(&root.path().join(name), "exit 0");
    }
    let editors = resolve_installed_linux_editors(&[root.path().to_owned()], None);
    assert_eq!(ids(&editors), ["antigravity", "t3-code"]);
    assert_eq!(editors[1].launch, EditorLaunch::Executable { executable_path: root.path().join("t3-code") });
}

/// rust-only (a main v0.74 title): Linux terminal argv builders avoid shell interpolation for every supported terminal
#[test]
fn linux_terminal_argv_builders_avoid_shell_interpolation_for_every_supported_terminal() {
    let folder = "/tmp/ws ; $(touch pwn) 'quoted' --flag";
    let (dir, working) = (format!("--dir={folder}"), format!("--working-directory={folder}"));
    let cases: [(LinuxTerminal, Vec<&str>, &str); 6] = [
        (LinuxTerminal::Default, vec![&dir], "--"),
        (LinuxTerminal::Foot, vec!["--working-directory", folder], "--"),
        (LinuxTerminal::Ghostty, vec![&working], "-e"),
        (LinuxTerminal::Alacritty, vec!["--working-directory", folder], "-e"),
        (LinuxTerminal::Kitty, vec!["--directory", folder], "--"),
        (LinuxTerminal::WezTerm, vec!["start", "--cwd", folder], "--"),
    ];
    for (terminal, expected, separator) in cases {
        assert_eq!(terminal.arguments(Path::new(folder), &[]), expected, "{terminal:?}");
        let command = [OsStr::new("/usr/bin/nvim"), OsStr::new(folder)];
        let with_command: Vec<&str> = expected.into_iter().chain([separator, "/usr/bin/nvim", folder]).collect();
        assert_eq!(terminal.arguments(Path::new(folder), &command), with_command, "{terminal:?}");
    }
}

/// rust-only (a main v0.74 title): Linux discovers terminals and terminal-backed TUIs, preferring xdg-terminal-exec
#[test]
fn linux_discovers_terminals_and_terminal_programs_preferring_xdg_terminal_exec() {
    let root = TempRoot::new();
    let install = |names: &[&str]| {
        for name in names {
            executable(&root.path().join(name), "exit 0");
        }
        resolve_installed_linux_editors(&[root.path().to_owned()], None)
    };
    let program = |terminal, terminal_name: &str, name: &str| EditorLaunch::TerminalProgram {
        terminal,
        terminal_path: root.path().join(terminal_name),
        executable_path: root.path().join(name),
    };
    // Without a terminal, nvim and yazi are not offered.
    assert_eq!(install(&["nvim", "yazi"]), []);

    let without_xdg = install(&["alacritty", "ghostty"]);
    assert_eq!(ids(&without_xdg), ["nvim", "yazi", "ghostty", "alacritty"]);
    assert_eq!(without_xdg[0].launch, program(LinuxTerminal::Ghostty, "ghostty", "nvim"));

    let with_xdg = install(&["xdg-terminal-exec"]);
    assert_eq!(ids(&with_xdg), ["nvim", "yazi", "terminal", "ghostty", "alacritty"]);
    assert_eq!(with_xdg[0].launch, program(LinuxTerminal::Default, "xdg-terminal-exec", "nvim"));
    assert_eq!(with_xdg[1].launch, program(LinuxTerminal::Default, "xdg-terminal-exec", "yazi"));
    assert_eq!(
        with_xdg[2].launch,
        EditorLaunch::Terminal {
            terminal: LinuxTerminal::Default,
            executable_path: root.path().join("xdg-terminal-exec")
        }
    );
}

/// rust-only (a main v0.74 title): Linux launches terminal and terminal-tui targets with exact literal argv and cwd
#[test]
fn linux_launches_terminals_and_terminal_programs_with_exact_literal_argv_and_cwd() {
    let root = TempRoot::new();
    let path = root.path().to_str().unwrap();
    let marker = root.path().join("terminal-launch");
    let workspace = root.path().join("--ws ; $(echo no) 'quote'");
    std::fs::create_dir(&workspace).unwrap();
    let terminal = root.path().join("xdg-terminal-exec");
    let nvim = root.path().join("nvim");
    executable(
        &terminal,
        &format!("{{ pwd -P; printf '%s\\n' \"$@\"; }} > '{m}.partial'\nmv '{m}.partial' '{m}'", m = marker.display()),
    );
    executable(&nvim, "exit 0");
    let cwd = workspace.canonicalize().unwrap().to_string_lossy().into_owned();
    let dir = format!("--dir={}", workspace.display());

    open_on_linux(root.path(), path, &workspace, "terminal").unwrap();
    assert_eq!(wait_for(&marker), [cwd.as_str(), &dir]);

    std::fs::remove_file(&marker).unwrap();
    open_on_linux(root.path(), path, &workspace, "nvim").unwrap();
    assert_eq!(wait_for(&marker), [cwd.as_str(), &dir, "--", nvim.to_str().unwrap(), workspace.to_str().unwrap()]);

    // Without its terminal, nvim is gone rather than unsupported on Linux.
    std::fs::remove_file(&terminal).unwrap();
    let error = open_on_linux(root.path(), path, &workspace, "nvim").unwrap_err();
    assert_eq!(error, "Neovim is no longer installed.");
}
