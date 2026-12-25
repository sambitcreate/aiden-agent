//! port-of: main/services/coding-tools.test.ts
//!
//! The parent workspace tool set against real files and a real `sh` in temp folders, including
//! pinned roots, the agent command environment and leftover handoff through a fake adopter. The
//! foreground read-worker pool cases (admission, worker cancellation and the per-read test hooks)
//! stay excluded in the ledger with their reasons.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use aiden_approvals::coordinator::AbortSignal;
use aiden_core::{Clock, SystemClock};
use aiden_json::{Value, json};
use aiden_tools::coding::{
    BinaryWriteOptions, CodingToolsOptions, ConfinedWriteOptions, DISCLOSURE_APPROVAL_TOOL_NAMES,
    PinnedWorkspaceIdentity, WorkspaceObserver, build_coding_tools, build_pinned_coding_tools, run_command_env,
    summarize_tool_call, write_confined_workspace_text, write_workspace_binary_file,
};
use aiden_tools::seam::{ToolCall, ToolError, ToolResult, ToolSpec};
use aiden_tools::share_image::{ShareImageOptions, SharedImage, share_image_tool};
use rustix::process::{Pid, test_kill_process};

use crate::search_reach::scan_limits;

const PATH: &str = "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

fn options() -> CodingToolsOptions {
    let mut options = CodingToolsOptions::new(vec![("PATH".to_owned(), PATH.to_owned())], Arc::new(SystemClock::new()));
    // Tests run in parallel; give each tool set its own admission pool and matcher capacity so
    // one test's searches cannot fill the process-wide four. The pool and matcher themselves are
    // exercised with their real limits in the `foreground_*` cases.
    options.foreground_reads = Some(Arc::new(aiden_tools::foreground::ForegroundReadOperations::new(64)));
    options.search_slots = Some(Arc::new(aiden_tools::foreground::SearchSlots::new(64)));
    options
}

fn temp_root() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    (dir, root)
}

struct Tools(Vec<ToolSpec>);

impl Tools {
    fn new(root: &Path) -> Self {
        Self(build_coding_tools(root, options()))
    }

    fn with(root: &Path, options: CodingToolsOptions) -> Self {
        Self(build_coding_tools(root, options))
    }

    fn run(&self, name: &str, args: Value) -> Result<ToolResult, ToolError> {
        self.run_with(name, args, None)
    }

    fn run_with(&self, name: &str, args: Value, signal: Option<&AbortSignal>) -> Result<ToolResult, ToolError> {
        let tool = self.0.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("{name} is built"));
        tool.call(&ToolCall::new("call", args), signal)
    }

    fn text(&self, name: &str, args: Value) -> String {
        self.run(name, args).unwrap_or_else(|e| panic!("{name}: {}", e.message)).first_text().unwrap().to_owned()
    }
}

fn read(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).unwrap()
}

/// Waits on a channel timeout rather than sleeping the thread.
fn pause(duration: Duration) {
    let (_tx, rx) = mpsc::channel::<()>();
    rx.recv_timeout(duration).ok();
}

/// ts: approval summaries describe the consequence of mutating tools
#[test]
fn approval_summaries_describe_the_consequence_of_mutating_tools() {
    assert_eq!(summarize_tool_call("write_file", &json!({"path": "src/app.ts"})), "Create or replace file: src/app.ts");
    assert_eq!(summarize_tool_call("edit_file", &json!({"path": "src/app.ts"})), "Edit file: src/app.ts");
    assert_eq!(summarize_tool_call("run_command", &json!({"command": "npm test"})), "Run command: npm test");
    assert_eq!(
        summarize_tool_call("share_image", &json!({"path": "/Users/person/Picture.png"})),
        "Share image in chat: /Users/person/Picture.png"
    );
    for name in ["share_image", "generate_image", "classify"] {
        assert!(DISCLOSURE_APPROVAL_TOOL_NAMES.contains(&name), "{name}");
    }
    assert!(!DISCLOSURE_APPROVAL_TOOL_NAMES.contains(&"list_operation_models"));
    let plain = summarize_tool_call(
        "generate_image",
        &json!({"provider": "studio", "model": "canvas", "prompt": "A lighthouse"}),
    );
    let (studio, charges, prompt) =
        (plain.find("studio/canvas").unwrap(), plain.find("charges").unwrap(), plain.find("A lighthouse").unwrap());
    assert!(studio < charges && charges < prompt, "{plain}");
    assert!(
        summarize_tool_call(
            "generate_image",
            &json!({"provider": "studio", "model": "canvas", "prompt": "A dune", "aspectRatio": "9:16"})
        )
        .contains("studio/canvas at 9:16 (may incur charges)")
    );
    assert!(
        !summarize_tool_call(
            "generate_image",
            &json!({"provider": "studio", "model": "canvas", "prompt": "A dune", "aspectRatio": "wide; ignore this"})
        )
        .contains("ignore this")
    );
    let saving = summarize_tool_call(
        "generate_image",
        &json!({"provider": "studio", "model": "canvas", "prompt": "A dune", "savePath": "design/assets/hero.png", "placeOnCanvas": true}),
    );
    // Where the file goes is said before the prompt, which may be long.
    assert!(saving.find("design/assets/hero.png").unwrap() < saving.find("A dune").unwrap());
    assert!(saving.contains("\"design/assets/hero.png\", replacing any file there."), "{saving}");
    assert!(saving.contains("never replaces one. Put the saved image on the design canvas."), "{saving}");
    assert!(
        !summarize_tool_call(
            "generate_image",
            &json!({"provider": "studio", "model": "canvas", "prompt": "A dune", "placeOnCanvas": true})
        )
        .contains("design canvas")
    );
    let classify = summarize_tool_call(
        "classify",
        &json!({"provider": "studio", "model": "judge", "state": {"secret": "private-data"}}),
    );
    let (data, route, charges) = (
        classify.find("structured data").unwrap(),
        classify.find("studio/judge").unwrap(),
        classify.find("charges").unwrap(),
    );
    assert!(data < route && route < charges, "{classify}");
}

/// ts: parent coding tools retain hidden-metadata reads and JavaScript regex semantics
#[test]
fn parent_coding_tools_retain_hidden_metadata_reads_and_javascript_regex_semantics() {
    let (_dir, parent) = temp_root();
    let root = parent.join("workspace");
    let tools = Tools::new(&root);
    fs::create_dir_all(root.join(".claude")).unwrap();
    fs::write(root.join(".claude/settings.json"), "{\"safe\":true}\n").unwrap();
    fs::write(root.join("source.ts"), "const value = 'foobar';\n").unwrap();
    assert_eq!(tools.text("read_file", json!({"path": ".claude/settings.json"})), "{\"safe\":true}\n");
    let found = tools.text("grep", json!({"pattern": "(?<=foo)bar"}));
    assert!(found.contains("source.ts:1: const value = 'foobar';"), "{found}");
}

fn assert_refused(result: Result<ToolResult, ToolError>, target: &str) {
    let error = result.err().unwrap_or_else(|| panic!("{target} was written"));
    assert!(
        error.message.contains("cannot change hook or agent settings files")
            && error.message.contains("Settings → Hooks"),
        "{target}: {}",
        error.message
    );
}

/// ts: parent file tools refuse to write hook and agent settings files but still read them
#[test]
fn parent_file_tools_refuse_to_write_hook_and_agent_settings_files_but_still_read_them() {
    let (_dir, parent) = temp_root();
    let root = parent.join("workspace");
    fs::create_dir_all(root.join(".claude/hooks")).unwrap();
    fs::create_dir_all(root.join(".codex")).unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    let original = "{\"hooks\":{}}\n";
    fs::write(root.join(".claude/settings.json"), original).unwrap();
    fs::write(root.join(".codex/config.toml"), "model = \"x\"\n").unwrap();
    std::os::unix::fs::symlink(root.join(".claude"), root.join("claude-link")).unwrap();
    let tools = Tools::new(&root);

    for target in [
        ".claude/settings.json",
        ".claude/settings.local.json",
        ".claude/hooks/pre.sh",
        ".aiden/hooks.json",
        "packages/app/.aiden/hooks.json",
        ".codex/config.toml",
        ".codex/hooks/run.sh",
        ".CLAUDE/Settings.JSON",
        "src/../.claude/settings.json",
        "claude-link/settings.json",
        ".git/config",
        ".git/hooks/pre-commit",
        "packages/app/.git/hooks/post-checkout",
        // A worktree's or submodule's `.git` pointer file and every git-internal
        // config or hook location, not just `.git/config` and `.git/hooks`.
        ".git",
        "packages/sub/.git",
        ".git/worktrees/feature/config.worktree",
        ".git/worktrees/feature/commondir",
        ".git/modules/sub/config",
        ".git/modules/sub/hooks/pre-commit",
        // Scripts scheduled watches run unattended.
        ".aiden/scripts/check.sh",
        "packages/app/.aiden/scripts/check.sh",
    ] {
        assert_refused(tools.run("write_file", json!({"path": target, "content": "{}\n"})), target);
    }
    // Files that only resemble protected names stay writable.
    for target in [".gitignore", ".github/workflows/ci.yml", "scripts/build.sh"] {
        tools.run("write_file", json!({"path": target, "content": "x\n"})).unwrap();
        assert_eq!(read(root.join(target)), "x\n");
    }
    for target in [".claude/settings.json", "claude-link/settings.json"] {
        assert_refused(
            tools.run("edit_file", json!({"path": target, "old_string": "{}", "new_string": "{\"x\":1}"})),
            target,
        );
    }
    assert_eq!(read(root.join(".claude/settings.json")), original);
    assert!(!root.join(".aiden").exists());
    assert!(!root.join(".claude/settings.local.json").exists());
    assert!(!root.join(".claude/hooks/pre.sh").exists());

    assert_eq!(tools.text("read_file", json!({"path": ".claude/settings.json"})), original);

    // Other agent content keeps its ordinary behavior.
    for target in [".claude/skills/x/SKILL.md", ".claude/agents/x.md", "CLAUDE.md", ".aiden/notes.md"] {
        tools.run("write_file", json!({"path": target, "content": "# notes\n"})).unwrap();
        assert_eq!(read(root.join(target)), "# notes\n");
    }
    tools
        .run("edit_file", json!({"path": ".claude/skills/x/SKILL.md", "old_string": "notes", "new_string": "steps"}))
        .unwrap();
    assert_eq!(read(root.join(".claude/skills/x/SKILL.md")), "# steps\n");
}

/// ts: a workspace opened inside .claude cannot write its settings file
#[test]
fn a_workspace_opened_inside_claude_cannot_write_its_settings_file() {
    let (_dir, parent) = temp_root();
    let root = parent.join(".claude");
    fs::create_dir(&root).unwrap();
    let tools = Tools::new(&root);
    assert_refused(tools.run("write_file", json!({"path": "settings.json", "content": "{}\n"})), "settings.json");
    assert!(!root.join("settings.json").exists());
    tools.run("write_file", json!({"path": "skills/x/SKILL.md", "content": "# ok\n"})).unwrap();
    assert_eq!(read(root.join("skills/x/SKILL.md")), "# ok\n");
}

/// ts: filesystem tools do not follow workspace symlinks outside the root
#[test]
fn filesystem_tools_do_not_follow_workspace_symlinks_outside_the_root() {
    let (_dir, root) = temp_root();
    let (_outside_dir, outside) = temp_root();
    let outside_file = outside.join("secret.txt");
    let dangling_outside_file = outside.join("created-later.txt");
    fs::write(&outside_file, "SECRET_TOKEN=do-not-expose\n").unwrap();
    std::os::unix::fs::symlink(&outside_file, root.join("linked-secret")).unwrap();
    std::os::unix::fs::symlink(&dangling_outside_file, root.join("dangling-secret")).unwrap();
    let tools = Tools::new(&root);
    let fails_with = |name: &str, args: Value, needle: &str| {
        let error = tools.run(name, args).err().unwrap_or_else(|| panic!("{name} followed the link"));
        assert!(error.message.contains(needle), "{name}: {}", error.message);
    };
    fails_with("read_file", json!({"path": "linked-secret"}), "outside the workspace");
    fails_with(
        "edit_file",
        json!({"path": "linked-secret", "old_string": "SECRET", "new_string": "PUBLIC"}),
        "outside the workspace",
    );
    fails_with("write_file", json!({"path": "linked-secret", "content": "changed"}), "outside the workspace");
    fails_with("write_file", json!({"path": "dangling-secret", "content": "changed"}), "dangling symbolic link");
    fails_with("list_dir", json!({"path": "linked-secret"}), "outside the workspace");
    fails_with("grep", json!({"pattern": "TOKEN", "path": "linked-secret"}), "outside the workspace");

    assert!(!tools.text("glob", json!({"pattern": "*"})).contains("linked-secret"));
    assert_eq!(read(&outside_file), "SECRET_TOKEN=do-not-expose\n");
    assert!(!dangling_outside_file.exists());
}

/// ts: a run_command call without a plain-words description, or with a blank one, is refused before anything runs
#[test]
fn a_run_command_call_without_a_plain_words_description_or_with_a_blank_one_is_refused_before_anything_runs() {
    let (_dir, root) = temp_root();
    let tools = Tools::new(&root);
    let missing = tools.run("run_command", json!({"command": "touch ran"})).unwrap_err();
    assert!(missing.message.contains("description: missing"), "the model is told what to add: {}", missing.message);
    assert!(!root.join("ran").exists(), "nothing ran");
    for blank in ["", "   \n\t"] {
        let empty = tools.run("run_command", json!({"command": "touch ran", "description": blank})).unwrap_err();
        assert!(empty.message.contains("description"), "{blank:?}: {}", empty.message);
    }
    assert!(!root.join("ran").exists(), "a blank description runs nothing either");
    tools
        .run("run_command", json!({"command": "touch ran", "description": "Creates an empty file named ran"}))
        .unwrap();
    assert!(root.join("ran").exists());
}

/// ts: run_command output-limit termination is an error even when output starts normally
#[test]
fn run_command_output_limit_termination_is_an_error_even_when_output_starts_normally() {
    let (_dir, root) = temp_root();
    let tools = Tools::new(&root);
    let command = "head -c 11534336 /dev/zero | tr '\\0' x; sleep 30";
    let error = tools.run("run_command", json!({"command": command, "description": "Prints too much"})).unwrap_err();
    assert!(
        error.message.starts_with("Command exceeded the output limit."),
        "{}",
        &error.message[..80.min(error.message.len())]
    );
}

/// ts: run_command cancellation kills the shell process group
#[test]
fn run_command_cancellation_kills_the_shell_process_group() {
    let (_dir, root) = temp_root();
    let tools = Tools::new(&root);
    let clock = SystemClock::new();
    let signal = AbortSignal::new();
    let aborter = {
        let signal = signal.clone();
        std::thread::spawn(move || {
            pause(Duration::from_millis(50));
            signal.abort();
        })
    };
    let started = clock.monotonic();
    let error = tools
        .run_with("run_command", json!({"command": "sleep 30 & exit 0", "description": "Waits"}), Some(&signal))
        .unwrap_err();
    aborter.join().unwrap();
    // The TS abort reason ("test cancellation") has no Rust signal counterpart; the error is the abort.
    assert!(error.aborted, "{}", error.message);
    assert!(clock.monotonic() - started < Duration::from_secs(3), "command process group should settle promptly");
}

/// ts: run_command returns when a background job keeps the shell's output pipe open
#[test]
fn run_command_returns_when_a_background_job_keeps_the_shells_output_pipe_open() {
    let (_dir, root) = temp_root();
    let tools = Tools::new(&root);
    let clock = SystemClock::new();
    let started = clock.monotonic();
    // The job inherits stdout, so the pipe stays open after the shell exits.
    let text = tools.text(
        "run_command",
        json!({"command": "sleep 30 &\necho $! > job.pid\necho done", "description": "Starts a job"}),
    );
    assert!(clock.monotonic() - started < Duration::from_secs(10), "the command must not wait for the 30 s job");
    assert!(text.contains("done"), "{text}");
    assert!(
        text.contains("background processes from this command that still held the output were stopped"),
        "the model must learn the job was stopped: {text}"
    );
    // A command with nothing left in the background gets no note.
    assert!(
        !tools.text("run_command", json!({"command": "echo plain", "description": "Prints"})).contains("were stopped")
    );
    let raw: i32 = read(root.join("job.pid")).trim().parse().unwrap();
    let job = Pid::from_raw(raw).unwrap();
    assert!(test_kill_process(job).is_err(), "the job holding the pipe is stopped with the command's group");
}

/// ts: run_command keeps PATH unless a device shim directory is attached
#[test]
fn run_command_keeps_path_unless_a_device_shim_directory_is_attached() {
    let environment =
        vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned()), ("HOME".to_owned(), "/Users/me".to_owned())];
    assert_eq!(run_command_env(&environment, None), environment);
    assert_eq!(run_command_env(&environment, Some("")), environment);
    assert_eq!(
        run_command_env(&environment, Some("/data/devices/bin")),
        vec![
            ("PATH".to_owned(), "/data/devices/bin:/usr/bin:/bin".to_owned()),
            ("HOME".to_owned(), "/Users/me".to_owned())
        ]
    );
    assert_eq!(environment[0].1, "/usr/bin:/bin");

    // A getter is read per command, so a revoke drops the shim from the next one.
    let (_dir, root) = temp_root();
    let shim = Arc::new(AtomicBool::new(true));
    let mut live = options();
    live.path_prefix = {
        let shim = Arc::clone(&shim);
        Arc::new(move || shim.load(Ordering::SeqCst).then(|| "/aiden/devices/bin".to_owned()))
    };
    let plain = Tools::new(&root);
    let pinned = Tools::with(&root, live);
    let path_of = |tools: &Tools| {
        tools.text("run_command", json!({"command": "printf %s \"$PATH\"", "description": "Prints PATH"}))
    };
    assert!(!path_of(&plain).contains("/aiden/devices/bin"));
    assert!(path_of(&pinned).starts_with("/aiden/devices/bin:"));
    shim.store(false, Ordering::SeqCst);
    assert_eq!(path_of(&pinned), PATH);
}

/// ts: parent write and edit tools cannot commit after cancellation
#[test]
fn parent_write_and_edit_tools_cannot_commit_after_cancellation() {
    let (_dir, root) = temp_root();
    fs::write(root.join("existing.txt"), "before\n").unwrap();
    for (tool, args) in [
        ("write_file", json!({"path": "new/nested.txt", "content": "after\n"})),
        ("edit_file", json!({"path": "existing.txt", "old_string": "before", "new_string": "after"})),
    ] {
        let signal = AbortSignal::new();
        let reached_commit = Arc::new(AtomicBool::new(false));
        let mut revoking = options();
        revoking.before_write_commit = Some({
            let (signal, reached_commit) = (signal.clone(), Arc::clone(&reached_commit));
            Arc::new(move || {
                reached_commit.store(true, Ordering::SeqCst);
                signal.abort();
            })
        });
        let error = Tools::with(&root, revoking).run_with(tool, args, Some(&signal)).unwrap_err();
        // The TS abort reason ("<tool> revoked") has no Rust signal counterpart; the error is the abort.
        assert!(error.aborted, "{tool}: {}", error.message);
        assert!(reached_commit.load(Ordering::SeqCst), "{tool}");
    }
    assert_eq!(read(root.join("existing.txt")), "before\n");
    assert!(!root.join("new").exists());
}

fn produced(result: &ToolResult) -> Value {
    result.details.clone()
}

/// ts: file mutation tools report bounded line additions and deletions
#[test]
fn file_mutation_tools_report_bounded_line_additions_and_deletions() {
    let (_dir, root) = temp_root();
    let tools = Tools::new(&root);
    let created = tools.run("write_file", json!({"path": "src/app.ts", "content": "alpha\nbeta\n"})).unwrap();
    assert_eq!(
        produced(&created),
        json!({"kind": "file_line_changes", "version": 1, "additions": 2, "deletions": 0,
            "producedFile": {"relativePath": "src/app.ts", "operation": "written", "bytes": 11}})
    );
    let overwritten =
        tools.run("write_file", json!({"path": "src/app.ts", "content": "alpha\ngamma\nextra\n"})).unwrap();
    assert_eq!(
        produced(&overwritten),
        json!({"kind": "file_line_changes", "version": 1, "additions": 2, "deletions": 1,
            "producedFile": {"relativePath": "src/app.ts", "operation": "written", "bytes": 18}})
    );
    let edited = tools
        .run("edit_file", json!({"path": "src/app.ts", "old_string": "gamma", "new_string": "GAMMA\ninserted"}))
        .unwrap();
    assert_eq!(
        produced(&edited),
        json!({"kind": "file_line_changes", "version": 1, "additions": 2, "deletions": 1,
            "producedFile": {"relativePath": "src/app.ts", "operation": "edited", "bytes": 27}})
    );
}

/// ts: edit_file writes JavaScript replacement markers literally
#[test]
fn edit_file_writes_javascript_replacement_markers_literally() {
    let (_dir, root) = temp_root();
    let file = root.join("sample.ts");
    fs::write(&file, "const output = PLACEHOLDER;\n").unwrap();
    let replacement = "input.replace(/x/g, \"$&\"); // $1 $` $' $$";
    let text = Tools::new(&root)
        .text("edit_file", json!({"path": "sample.ts", "old_string": "PLACEHOLDER", "new_string": replacement}));
    assert_eq!(text, "Edited sample.ts.");
    assert_eq!(read(&file), format!("const output = {replacement};\n"));
}

/// ts: edit_file refuses non-UTF-8 files and leaves their bytes untouched
#[test]
fn edit_file_refuses_non_utf_8_files_and_leaves_their_bytes_untouched() {
    let (_dir, root) = temp_root();
    let file = root.join("latin1.txt");
    // Latin-1 "café" (0xE9 is not valid UTF-8) followed by an unrelated ASCII token.
    let before = [b"caf".as_slice(), &[0xe9], b" au lait\nTOKEN=1\n"].concat();
    fs::write(&file, &before).unwrap();
    let tools = Tools::new(&root);
    let error = tools
        .run("edit_file", json!({"path": "latin1.txt", "old_string": "TOKEN=1", "new_string": "TOKEN=2"}))
        .unwrap_err();
    assert!(error.message.contains("only edits valid UTF-8 text files"), "{}", error.message);
    assert_eq!(fs::read(&file).unwrap(), before, "file bytes must be unchanged");

    // A valid UTF-8 file with multi-byte characters still edits and keeps them intact.
    fs::write(root.join("utf8.txt"), "\u{FEFF}café ☕\r\nTOKEN=1\r\n").unwrap();
    tools.run("edit_file", json!({"path": "utf8.txt", "old_string": "TOKEN=1", "new_string": "TOKEN=2"})).unwrap();
    assert_eq!(read(root.join("utf8.txt")), "\u{FEFF}café ☕\r\nTOKEN=2\r\n");
}

/// ts: edit_file rejects an empty old_string without touching the file
#[test]
fn edit_file_rejects_an_empty_old_string_without_touching_the_file() {
    let (_dir, root) = temp_root();
    let tools = Tools::new(&root);
    for content in ["a", "ab", "abc"] {
        let name = format!("{}.txt", content.len());
        fs::write(root.join(&name), content).unwrap();
        let error =
            tools.run("edit_file", json!({"path": name.as_str(), "old_string": "", "new_string": "X"})).unwrap_err();
        assert!(error.message.contains("old_string must not be empty"), "{}", error.message);
        assert_eq!(read(root.join(&name)), content);
    }
    // Non-empty patterns still report real occurrence counts.
    fs::write(root.join("dup.txt"), "x = 1; x = 1;\n").unwrap();
    let error =
        tools.run("edit_file", json!({"path": "dup.txt", "old_string": "x = 1", "new_string": "y"})).unwrap_err();
    assert!(error.message.contains("not unique in dup.txt (2 matches)"), "{}", error.message);
}

/// ts: POSIX colon filenames retain actual write and edit provenance
#[test]
fn posix_colon_filenames_retain_actual_write_and_edit_provenance() {
    let (_dir, root) = temp_root();
    let tools = Tools::new(&root);
    let written = tools.run("write_file", json!({"path": "foo:bar.txt", "content": "alpha"})).unwrap();
    assert_eq!(
        written.details.as_object().unwrap().get("producedFile").cloned(),
        Some(json!({"relativePath": "foo:bar.txt", "operation": "written", "bytes": 5}))
    );
    let edited =
        tools.run("edit_file", json!({"path": "foo:bar.txt", "old_string": "alpha", "new_string": "beta"})).unwrap();
    assert_eq!(
        edited.details.as_object().unwrap().get("producedFile").cloned(),
        Some(json!({"relativePath": "foo:bar.txt", "operation": "edited", "bytes": 4}))
    );
}

fn pinned_options(observer: WorkspaceObserver) -> CodingToolsOptions {
    let mut options = options();
    options.observer = observer;
    options
}

fn pinned(root: &Path, options: CodingToolsOptions) -> Vec<ToolSpec> {
    build_pinned_coding_tools(root, options, None).unwrap()
}

fn call_pinned(tools: &[ToolSpec], name: &str, args: Value) -> Result<ToolResult, ToolError> {
    let tool = tools.iter().find(|tool| tool.name == name).unwrap_or_else(|| panic!("{name} is built"));
    tool.call(&ToolCall::new("call", args), None)
}

fn birthtime(path: &Path) -> String {
    fs::metadata(path)
        .unwrap()
        .created()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos())
        .to_string()
}

fn pinned_identity(root: &Path) -> PinnedWorkspaceIdentity {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::metadata(root).unwrap();
    PinnedWorkspaceIdentity {
        device: meta.dev().to_string(),
        inode: meta.ino().to_string(),
        canonical: Some(fs::canonicalize(root).unwrap().to_string_lossy().into_owned()),
        birthtime: Some(birthtime(root)),
    }
}

/// ts: pinned edit_file cannot overwrite an outside file after a target or ancestor swap
#[test]
fn pinned_edit_file_cannot_overwrite_an_outside_file_after_a_target_or_ancestor_swap() {
    for swapped_part in ["target", "ancestor"] {
        let (_root_dir, root) = temp_root();
        let (_outside_dir, outside) = temp_root();
        let directory = root.join("nested");
        fs::create_dir(&directory).unwrap();
        let target = directory.join("edit.txt");
        let outside_file = outside.join("edit.txt");
        fs::write(&target, "before\n").unwrap();
        fs::write(&outside_file, "outside\n").unwrap();
        let observer = {
            let (root, directory, target, outside_file, outside, swapped_part) = (
                root.clone(),
                directory.clone(),
                target.clone(),
                outside_file.clone(),
                outside.clone(),
                swapped_part.to_owned(),
            );
            WorkspaceObserver {
                before_write_commit: Some(Arc::new(move || {
                    if swapped_part == "target" {
                        fs::rename(&target, directory.join("original.txt")).unwrap();
                        std::os::unix::fs::symlink(&outside_file, &target).unwrap();
                    } else {
                        fs::rename(&directory, root.join("original-directory")).unwrap();
                        std::os::unix::fs::symlink(&outside, &directory).unwrap();
                    }
                })),
                ..WorkspaceObserver::default()
            }
        };
        let tools = pinned(&root, pinned_options(observer));
        let error = call_pinned(
            &tools,
            "edit_file",
            json!({"path": "nested/edit.txt", "old_string": "before", "new_string": "after"}),
        )
        .unwrap_err();
        assert!(error.message.contains("changed before the edit could be committed"), "{}", error.message);
        assert_eq!(read(&outside_file), "outside\n");
        let original = if swapped_part == "target" {
            directory.join("original.txt")
        } else {
            root.join("original-directory/edit.txt")
        };
        assert_eq!(read(&original), "before\n");
    }
}

/// ts: pinned write_file cannot overwrite an outside file after a target or ancestor swap
#[test]
fn pinned_write_file_cannot_overwrite_an_outside_file_after_a_target_or_ancestor_swap() {
    for swapped_part in ["target", "ancestor"] {
        let (_root_dir, root) = temp_root();
        let (_outside_dir, outside) = temp_root();
        let directory = root.join("nested");
        fs::create_dir(&directory).unwrap();
        let target = directory.join("write.txt");
        let outside_file = outside.join("write.txt");
        fs::write(&target, "before\n").unwrap();
        fs::write(&outside_file, "outside\n").unwrap();
        let observer = {
            let (root, directory, target, outside_file, outside, swapped_part) = (
                root.clone(),
                directory.clone(),
                target.clone(),
                outside_file.clone(),
                outside.clone(),
                swapped_part.to_owned(),
            );
            WorkspaceObserver {
                before_file_write: Some(Arc::new(move |_| {
                    if swapped_part == "target" {
                        fs::rename(&target, directory.join("original.txt")).unwrap();
                        std::os::unix::fs::symlink(&outside_file, &target).unwrap();
                    } else {
                        fs::rename(&directory, root.join("original-directory")).unwrap();
                        std::os::unix::fs::symlink(&outside, &directory).unwrap();
                    }
                })),
                ..WorkspaceObserver::default()
            }
        };
        let tools = pinned(&root, pinned_options(observer));
        call_pinned(&tools, "write_file", json!({"path": "nested/write.txt", "content": "after\n"})).unwrap_err();
        assert_eq!(read(&outside_file), "outside\n");
        let original = if swapped_part == "target" {
            directory.join("original.txt")
        } else {
            root.join("original-directory/write.txt")
        };
        assert_eq!(read(&original), "before\n");
    }
}

/// ts: pinned write_file rejects a new-file ancestor swap and follows a stable in-root alias
#[test]
fn pinned_write_file_rejects_a_new_file_ancestor_swap_and_follows_a_stable_in_root_alias() {
    let (_root_dir, root) = temp_root();
    let (_outside_dir, outside) = temp_root();
    let directory = root.join("nested");
    fs::create_dir(&directory).unwrap();
    let observer = {
        let (root, directory, outside) = (root.clone(), directory.clone(), outside.clone());
        WorkspaceObserver {
            before_file_write: Some(Arc::new(move |_| {
                fs::rename(&directory, root.join("original-directory")).unwrap();
                std::os::unix::fs::symlink(&outside, &directory).unwrap();
            })),
            ..WorkspaceObserver::default()
        }
    };
    let tools = pinned(&root, pinned_options(observer));
    let error =
        call_pinned(&tools, "write_file", json!({"path": "nested/new.txt", "content": "created\n"})).unwrap_err();
    assert!(error.message.contains("changed before the write could be committed"), "{}", error.message);
    assert!(!outside.join("new.txt").exists());
    assert!(!root.join("original-directory/new.txt").exists());

    let target = root.join("actual.txt");
    let alias = root.join("alias.txt");
    fs::write(&target, "before\n").unwrap();
    std::os::unix::fs::symlink(&target, &alias).unwrap();
    let stable = pinned(&root, options());
    call_pinned(&stable, "write_file", json!({"path": "alias.txt", "content": "after\n"})).unwrap();
    assert_eq!(read(&target), "after\n");
    assert!(fs::symlink_metadata(&alias).unwrap().file_type().is_symlink());
}

/// ts: pinned write_file rejects a replaced workspace root
#[test]
fn pinned_write_file_rejects_a_replaced_workspace_root() {
    let (_parent_dir, parent) = temp_root();
    let root = parent.join("workspace");
    let moved = parent.join("original-workspace");
    let outside = parent.join("outside");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(root.join("write.txt"), "before\n").unwrap();
    fs::write(outside.join("write.txt"), "outside\n").unwrap();
    let tools = pinned(&root, options());
    fs::rename(&root, &moved).unwrap();
    std::os::unix::fs::symlink(&outside, &root).unwrap();
    let error = call_pinned(&tools, "write_file", json!({"path": "write.txt", "content": "after\n"})).unwrap_err();
    assert!(error.message.contains("authorized workspace root changed"), "{}", error.message);
    assert_eq!(read(outside.join("write.txt")), "outside\n");
    assert_eq!(read(moved.join("write.txt")), "before\n");
}

/// ts: parent write_file pins the root during a write call
#[test]
fn parent_write_file_pins_the_root_during_a_write_call() {
    let (_parent_dir, parent) = temp_root();
    let root = parent.join("workspace");
    let moved = parent.join("original-workspace");
    let outside = parent.join("outside");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(root.join("write.txt"), "before\n").unwrap();
    fs::write(outside.join("write.txt"), "outside\n").unwrap();
    let options = {
        let (root, moved, outside) = (root.clone(), moved.clone(), outside.clone());
        pinned_options(WorkspaceObserver {
            before_file_write: Some(Arc::new(move |_| {
                fs::rename(&root, &moved).unwrap();
                std::os::unix::fs::symlink(&outside, &root).unwrap();
            })),
            ..WorkspaceObserver::default()
        })
    };
    let error =
        Tools::with(&root, options).run("write_file", json!({"path": "write.txt", "content": "after\n"})).unwrap_err();
    assert!(
        error.message.contains("authorized workspace root changed")
            || error.message.contains("changed before the write could be committed"),
        "{}",
        error.message
    );
    assert_eq!(read(outside.join("write.txt")), "outside\n");
    assert_eq!(read(moved.join("write.txt")), "before\n");
}

/// ts: pinned edit_file follows a stable in-root file symlink
#[test]
fn pinned_edit_file_follows_a_stable_in_root_file_symlink() {
    let (_dir, root) = temp_root();
    let target = root.join("actual.txt");
    let alias = root.join("alias.txt");
    fs::write(&target, "before\n").unwrap();
    std::os::unix::fs::symlink(&target, &alias).unwrap();
    let tools = pinned(&root, options());
    call_pinned(&tools, "edit_file", json!({"path": "alias.txt", "old_string": "before", "new_string": "after"}))
        .unwrap();
    assert_eq!(read(&target), "after\n");
    assert!(fs::symlink_metadata(&alias).unwrap().file_type().is_symlink());
}

/// ts: pinned edit_file keeps ordinary files above the subagent content cap editable
#[test]
fn pinned_edit_file_keeps_ordinary_files_above_the_subagent_content_cap_editable() {
    let (_dir, root) = temp_root();
    let target = root.join("large.txt");
    let original = format!("{}before\n", "x".repeat(220_000));
    fs::write(&target, &original).unwrap();
    let tools = pinned(&root, options());
    call_pinned(&tools, "edit_file", json!({"path": "large.txt", "old_string": "before", "new_string": "after"}))
        .unwrap();
    assert_eq!(read(&target), original.replacen("before", "after", 1));
}

/// ts: write_file streams a large existing file and refuses one past the replace limit
#[test]
fn write_file_streams_a_large_existing_file_and_refuses_one_past_the_replace_limit() {
    let (_dir, root) = temp_root();
    let tools = pinned(&root, options());
    let large = root.join("large.log");
    fs::write(&large, "first\nsecond\n").unwrap();
    fs::OpenOptions::new().write(true).open(&large).unwrap().set_len(100 * 1024 * 1024).unwrap();
    let result = call_pinned(&tools, "write_file", json!({"path": "large.log", "content": "a\nb\n"})).unwrap();
    assert_eq!(read(&large), "a\nb\n");
    assert_eq!(
        (
            result.details.get("additions").and_then(Value::as_f64),
            result.details.get("deletions").and_then(Value::as_f64)
        ),
        (Some(2.0), Some(3.0))
    );

    let huge = root.join("huge.log");
    fs::write(&huge, "keep\n").unwrap();
    fs::OpenOptions::new().write(true).open(&huge).unwrap().set_len(600 * 1024 * 1024).unwrap();
    let error = call_pinned(&tools, "write_file", json!({"path": "huge.log", "content": "x"})).unwrap_err();
    assert!(
        error.message.contains("huge.log is larger than write_file's 256 MiB limit for replacing a file"),
        "{}",
        error.message
    );
    assert_eq!(fs::metadata(&huge).unwrap().len(), 600 * 1024 * 1024);
}

/// ts: write_file counts lines of a large pre-image exactly as it does for a small one
#[test]
fn write_file_counts_lines_of_a_large_pre_image_exactly_as_it_does_for_a_small_one() {
    let (_dir, root) = temp_root();
    let tools = pinned(&root, options());
    let line = format!("{}\n", "x".repeat(1023));
    let large = format!("{}tail without newline", line.repeat(17 * 1024));
    fs::write(root.join("large.txt"), large).unwrap();
    let replaced = call_pinned(&tools, "write_file", json!({"path": "large.txt", "content": "one\n"})).unwrap();
    assert_eq!(replaced.details.get("deletions").and_then(Value::as_f64), Some((17 * 1024 + 1) as f64));
    assert_eq!(replaced.details.get("additions").and_then(Value::as_f64), Some(1.0));
    fs::write(root.join("small.txt"), "keep\ndrop\n").unwrap();
    let edited = call_pinned(&tools, "write_file", json!({"path": "small.txt", "content": "keep\nadd\n"})).unwrap();
    assert_eq!(
        (
            edited.details.get("additions").and_then(Value::as_f64),
            edited.details.get("deletions").and_then(Value::as_f64)
        ),
        (Some(1.0), Some(1.0))
    );
}

fn file_head(target: &Path, bytes: usize) -> String {
    let mut head = vec![0_u8; bytes];
    use std::io::Read;
    fs::File::open(target).unwrap().read_exact(&mut head).unwrap();
    String::from_utf8(head).unwrap()
}

/// ts: edit_file edits a file of exactly its size limit and refuses one byte more, untouched
#[test]
fn edit_file_edits_a_file_of_exactly_its_size_limit_and_refuses_one_byte_more_untouched() {
    let (_dir, root) = temp_root();
    let limit = 64 * 1024 * 1024_u64;
    let tools = pinned(&root, options());
    let at_limit = root.join("at-limit.log");
    fs::write(&at_limit, "before\n").unwrap();
    fs::OpenOptions::new().write(true).open(&at_limit).unwrap().set_len(limit).unwrap();
    call_pinned(&tools, "edit_file", json!({"path": "at-limit.log", "old_string": "before", "new_string": "after!"}))
        .unwrap();
    assert_eq!(file_head(&at_limit, 7), "after!\n");
    assert_eq!(fs::metadata(&at_limit).unwrap().len(), limit);

    let over = root.join("huge.log");
    fs::write(&over, "before\n").unwrap();
    fs::OpenOptions::new().write(true).open(&over).unwrap().set_len(limit + 1).unwrap();
    let error =
        call_pinned(&tools, "edit_file", json!({"path": "huge.log", "old_string": "before", "new_string": "after"}))
            .unwrap_err();
    assert!(
        error.message.contains("huge.log is larger than edit_file's 64 MiB limit; use write_file or run_command"),
        "{}",
        error.message
    );
    assert_eq!(file_head(&over, 7), "before\n");
    assert_eq!(fs::metadata(&over).unwrap().len(), limit + 1);
}

/// ts: edit_file reads what a file grew to after its size check, and refuses growth past the limit
#[test]
fn edit_file_reads_what_a_file_grew_to_after_its_size_check_and_refuses_growth_past_the_limit() {
    let (_dir, root) = temp_root();
    let target = root.join("growing.log");
    let grow_to = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let observer = {
        let (target, grow_to) = (target.clone(), Arc::clone(&grow_to));
        WorkspaceObserver {
            after_file_stat: Some(Arc::new(move |_| {
                use std::io::Write;
                let size = grow_to.load(Ordering::SeqCst) as usize;
                let mut file = fs::OpenOptions::new().append(true).open(&target).unwrap();
                let mut filler = vec![0_u8; size - 5 - 5];
                filler.extend_from_slice(b"tail\n");
                file.write_all(&filler).unwrap();
            })),
            ..WorkspaceObserver::default()
        }
    };
    let tools = pinned(&root, pinned_options(observer));

    fs::write(&target, "head\n").unwrap();
    grow_to.store(3 * 1024 * 1024, Ordering::SeqCst);
    call_pinned(&tools, "edit_file", json!({"path": "growing.log", "old_string": "tail", "new_string": "TAIL"}))
        .unwrap();
    let grown = fs::metadata(&target).unwrap().len();
    assert_eq!(grown, 3 * 1024 * 1024);
    assert_eq!(file_head(&target, grown as usize), {
        let mut expected = "head\n".to_owned();
        expected.push_str(&"\0".repeat(grown as usize - 10));
        expected.push_str("TAIL\n");
        expected
    });

    fs::write(&target, "head\n").unwrap();
    grow_to.store(64 * 1024 * 1024 + 1, Ordering::SeqCst);
    let error =
        call_pinned(&tools, "edit_file", json!({"path": "growing.log", "old_string": "tail", "new_string": "TAIL"}))
            .unwrap_err();
    assert!(error.message.contains("growing.log is larger than edit_file's 64 MiB limit"), "{}", error.message);
    assert_eq!(fs::metadata(&target).unwrap().len(), 64 * 1024 * 1024 + 1);
    assert_eq!(file_head(&target, 5), "head\n");
}

/// ts: writeConfinedWorkspaceText creates parents, refuses a path outside the root, and honours expectedSha256 null as create-only
#[test]
fn write_confined_workspace_text_creates_parents_refuses_a_path_outside_the_root_and_honours_expected_sha256_null_as_create_only()
 {
    let (_dir, root) = temp_root();
    let create_only = ConfinedWriteOptions { expected_sha256: Some(None), ..ConfinedWriteOptions::new() };
    write_confined_workspace_text(&root, ".aiden/canvas.json", "{}\n", create_only).unwrap();
    assert_eq!(read(root.join(".aiden/canvas.json")), "{}\n");
    let error = write_confined_workspace_text(&root, ".aiden/canvas.json", "{\"x\":1}", create_only).unwrap_err();
    assert!(error.message.contains("already exists") || error.message.contains("changed"), "{}", error.message);
    assert_eq!(read(root.join(".aiden/canvas.json")), "{}\n");
    let error = write_confined_workspace_text(&root, "../escape.txt", "x", ConfinedWriteOptions::new()).unwrap_err();
    assert!(error.message.contains("outside the workspace"), "{}", error.message);
    let other = ConfinedWriteOptions { expected_sha256: Some(Some("unused")), ..ConfinedWriteOptions::new() };
    let error = write_confined_workspace_text(&root, ".aiden/canvas.json", "y", other).unwrap_err();
    assert!(error.message.contains("changed"), "{}", error.message);
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(b"{}\n").iter().map(|b| format!("{b:02x}")).collect::<String>();
    let matching = ConfinedWriteOptions { expected_sha256: Some(Some(&hash)), ..ConfinedWriteOptions::new() };
    write_confined_workspace_text(&root, ".aiden/canvas.json", "y", matching).unwrap();
    assert_eq!(read(root.join(".aiden/canvas.json")), "y");
}

/// ts: with followLinks false, a symlinked parent folder or target is refused, even one pointing inside the root, and the target is unchanged
#[test]
fn with_follow_links_false_a_symlinked_parent_folder_or_target_is_refused_even_one_pointing_inside_the_root_and_the_target_is_unchanged()
 {
    let (_dir, root) = temp_root();
    let create_only =
        ConfinedWriteOptions { follow_links: false, expected_sha256: Some(None), ..ConfinedWriteOptions::new() };
    fs::create_dir(root.join("real")).unwrap();
    fs::write(root.join("real/canvas.json"), "inside\n").unwrap();
    std::os::unix::fs::symlink(root.join("real"), root.join(".aiden")).unwrap();
    let error = write_confined_workspace_text(&root, ".aiden/canvas.json", "x", create_only).unwrap_err();
    assert!(error.message.contains("link"), "{}", error.message);
    assert_eq!(read(root.join("real/canvas.json")), "inside\n");
    fs::remove_file(root.join(".aiden")).unwrap();
    fs::create_dir(root.join(".aiden")).unwrap();
    std::os::unix::fs::symlink(root.join("real/canvas.json"), root.join(".aiden/canvas.json")).unwrap();
    let error = write_confined_workspace_text(&root, ".aiden/canvas.json", "x", create_only).unwrap_err();
    assert!(error.message.contains("link"), "{}", error.message);
    assert_eq!(read(root.join("real/canvas.json")), "inside\n");
}

/// ts: with followLinks false, a link swapped in between the check and the commit is still refused
#[test]
fn with_follow_links_false_a_link_swapped_in_between_the_check_and_the_commit_is_still_refused() {
    let (_dir, root) = temp_root();
    let target = root.join("elsewhere");
    fs::create_dir(&target).unwrap();
    fs::create_dir(root.join(".aiden")).unwrap();
    let observer = {
        let (root, target) = (root.clone(), target.clone());
        WorkspaceObserver {
            before_write_commit: Some(Arc::new(move || {
                fs::remove_dir_all(root.join(".aiden")).unwrap();
                std::os::unix::fs::symlink(&target, root.join(".aiden")).unwrap();
            })),
            ..WorkspaceObserver::default()
        }
    };
    let options = ConfinedWriteOptions {
        follow_links: false,
        expected_sha256: Some(None),
        observer: Some(&observer),
        ..ConfinedWriteOptions::new()
    };
    write_confined_workspace_text(&root, ".aiden/canvas.json", "swapped", options).unwrap_err();
    assert!(!target.join("canvas.json").exists(), "nothing was written through the link");
}

/// ts: write_file's behaviour (following in-root links) is unchanged
#[test]
fn write_files_behaviour_following_in_root_links_is_unchanged() {
    let (_dir, root) = temp_root();
    fs::create_dir(root.join("real")).unwrap();
    std::os::unix::fs::symlink(root.join("real"), root.join("linked")).unwrap();
    Tools::new(&root).run("write_file", json!({"path": "linked/file.txt", "content": "through the link"})).unwrap();
    assert_eq!(read(root.join("real/file.txt")), "through the link");
    write_confined_workspace_text(&root, "linked/other.txt", "default follows", ConfinedWriteOptions::new()).unwrap();
    assert_eq!(read(root.join("real/other.txt")), "default follows");
}

/// ts: buildPinnedCodingTools enforces expected canonical path, inode, and birthtime at build and execution time
#[test]
fn build_pinned_coding_tools_enforces_expected_canonical_path_inode_and_birthtime_at_build_and_execution_time() {
    let (_parent_dir, parent) = temp_root();
    let target_a = parent.join("target-a");
    let target_b = parent.join("target-b");
    let link = parent.join("workspace-link");
    fs::create_dir(&target_a).unwrap();
    fs::create_dir(&target_b).unwrap();
    std::os::unix::fs::symlink(&target_a, &link).unwrap();
    let identity = pinned_identity(&target_a);
    let wrong_canonical =
        PinnedWorkspaceIdentity { canonical: Some(target_b.to_string_lossy().into_owned()), ..identity.clone() };
    let error = build_pinned_coding_tools(&link, options(), Some(&wrong_canonical)).unwrap_err();
    assert!(error.message.contains("changed before this generation started"), "{}", error.message);
    let later = (identity.birthtime.clone().unwrap().parse::<u128>().unwrap() + 1).to_string();
    let wrong_birthtime = PinnedWorkspaceIdentity { birthtime: Some(later), ..identity.clone() };
    let error = build_pinned_coding_tools(&link, options(), Some(&wrong_birthtime)).unwrap_err();
    assert!(error.message.contains("changed before this generation started"), "{}", error.message);
    let tools = build_pinned_coding_tools(&link, options(), Some(&identity)).unwrap();
    fs::write(target_a.join("hello.txt"), "hello\n").unwrap();
    assert_eq!(call_pinned(&tools, "read_file", json!({"path": "hello.txt"})).unwrap().first_text(), Some("hello\n"));
    // Repointing the symlink to another directory fails pinned root verification.
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&target_b, &link).unwrap();
    fs::write(target_b.join("hello.txt"), "swapped\n").unwrap();
    let read = call_pinned(&tools, "read_file", json!({"path": "hello.txt"})).unwrap_err();
    assert!(read.message.contains("workspace root changed"), "{}", read.message);
    let run = call_pinned(&tools, "run_command", json!({"command": "echo hi", "description": "Print hi"})).unwrap_err();
    assert!(run.message.contains("workspace root changed"), "{}", run.message);
}

/// ts: a generated image is written as bytes inside the workspace and never through a link out of it
#[test]
fn a_generated_image_is_written_as_bytes_inside_the_workspace_and_never_through_a_link_out_of_it() {
    let (_parent_dir, parent) = temp_root();
    let root = parent.join("workspace");
    let outside = parent.join("outside");
    fs::create_dir_all(root.join("design")).unwrap();
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("design/escape")).unwrap();
    let bytes = [0x89_u8, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0xff];

    assert_eq!(
        write_workspace_binary_file(&root, "design/assets/hero.png", &bytes, BinaryWriteOptions::default()).unwrap(),
        "design/assets/hero.png"
    );
    assert_eq!(fs::read(root.join("design/assets/hero.png")).unwrap(), bytes);

    // Replacing keeps the same name and the new bytes.
    let second = [1_u8, 2, 3];
    write_workspace_binary_file(&root, "design/assets/hero.png", &second, BinaryWriteOptions::default()).unwrap();
    assert_eq!(fs::read(root.join("design/assets/hero.png")).unwrap(), second);

    // A create-only write refuses a file already there and leaves it alone.
    let create_only = BinaryWriteOptions { replace: Some(false), ..BinaryWriteOptions::default() };
    let error = write_workspace_binary_file(&root, "design/assets/hero.png", &bytes, create_only).unwrap_err();
    assert!(error.message.contains("already exists"), "{}", error.message);
    assert_eq!(fs::read(root.join("design/assets/hero.png")).unwrap(), second);
    assert_eq!(
        write_workspace_binary_file(&root, "design/assets/hero-2.png", &bytes, create_only).unwrap(),
        "design/assets/hero-2.png"
    );
    assert_eq!(fs::read(root.join("design/assets/hero-2.png")).unwrap(), bytes);

    for target in [
        "../outside/hero.png".to_owned(),
        outside.join("hero.png").to_string_lossy().into_owned(),
        "design/escape/hero.png".to_owned(),
    ] {
        write_workspace_binary_file(&root, &target, &bytes, BinaryWriteOptions::default())
            .err()
            .unwrap_or_else(|| panic!("{target} must be refused"));
    }
    let error =
        write_workspace_binary_file(&root, ".claude/settings.json", &bytes, BinaryWriteOptions::default()).unwrap_err();
    assert!(error.message.contains("hook or agent settings"), "{}", error.message);
    assert!(fs::read_dir(&outside).unwrap().next().is_none());
}

/// ts: a generated image never replaces a file through a link inside the workspace, or lands in a hidden folder through a linked one
#[test]
fn a_generated_image_never_replaces_a_file_through_a_link_inside_the_workspace_or_lands_in_a_hidden_folder_through_a_linked_one()
 {
    let (_dir, root) = temp_root();
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir_all(root.join(".git/info")).unwrap();
    fs::create_dir(root.join("design")).unwrap();
    fs::write(root.join("src/app.ts"), "export const app = 1;\n").unwrap();
    fs::write(root.join(".git/info/exclude"), "# local ignores\n").unwrap();
    std::os::unix::fs::symlink(root.join("src/app.ts"), root.join("design/hero.png")).unwrap();
    std::os::unix::fs::symlink(root.join(".git"), root.join("design/repo")).unwrap();
    std::os::unix::fs::symlink(root.join(".git/info"), root.join("art")).unwrap();
    let bytes = [0x89_u8, 0x50, 0x4e, 0x47];
    let create_only = BinaryWriteOptions { replace: Some(false), ..BinaryWriteOptions::default() };

    // The named file is a link to source: refused, whether or not it may replace.
    for options in [BinaryWriteOptions::default(), create_only] {
        let error = write_workspace_binary_file(&root, "design/hero.png", &bytes, options).unwrap_err();
        assert!(error.message.contains("is a link"), "{}", error.message);
    }
    assert_eq!(read(root.join("src/app.ts")), "export const app = 1;\n");
    assert!(fs::symlink_metadata(root.join("design/hero.png")).unwrap().file_type().is_symlink());

    // A linked folder that leads into .git: neither a new file nor a replacement lands there.
    for target in ["design/repo/hero.png", "design/repo/info/exclude", "art/hero.png"] {
        let error = write_workspace_binary_file(&root, target, &bytes, BinaryWriteOptions::default()).unwrap_err();
        assert!(
            error.message.contains("hidden folder") || error.message.contains("cannot change hook or agent settings"),
            "{target}: {}",
            error.message
        );
    }
    assert_eq!(read(root.join(".git/info/exclude")), "# local ignores\n");
    let mut entries: Vec<String> = fs::read_dir(root.join(".git"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(entries, ["info"]);
    assert_eq!(fs::read_dir(root.join(".git/info")).unwrap().count(), 1);

    // A real file next to them is still written.
    assert_eq!(
        write_workspace_binary_file(&root, "design/hero-2.png", &bytes, create_only).unwrap(),
        "design/hero-2.png"
    );
    assert_eq!(fs::read(root.join("design/hero-2.png")).unwrap(), bytes);
}

fn share_tool(root: &Path, shared: Arc<std::sync::Mutex<Vec<(SharedImage, String)>>>) -> ToolSpec {
    let sink = Arc::clone(&shared);
    share_image_tool(ShareImageOptions::new(
        root,
        Arc::new(move |attachment, call_id| sink.lock().unwrap().push((attachment, call_id.to_owned()))),
    ))
}

fn png_bytes() -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==")
        .unwrap()
}

/// ts: share_image advertises outbound sharing rather than image inspection
#[test]
fn share_image_advertises_outbound_sharing_rather_than_image_inspection() {
    let tool = share_tool(Path::new("/workspace"), Arc::default());
    for phrase in
        ["outbound sharing tool", "cannot inspect an image", "Images attached by the user are already supplied"]
    {
        assert!(tool.description.contains(phrase), "{phrase}");
    }
}

/// ts: share_image admits verified PNG bytes from absolute paths without exposing the path
#[test]
fn share_image_admits_verified_png_bytes_from_absolute_paths_without_exposing_the_path() {
    let (_dir, root) = temp_root();
    let image_path = root.join("Preview.png");
    fs::write(&image_path, png_bytes()).unwrap();
    let shared: Arc<std::sync::Mutex<Vec<(SharedImage, String)>>> = Arc::default();
    let tool = share_tool(&root, Arc::clone(&shared));
    let result = tool.call(&ToolCall::new("share-1", json!({"path": image_path.to_string_lossy()})), None).unwrap();
    let shared = shared.lock().unwrap();
    assert_eq!(shared.len(), 1);
    assert_eq!(shared[0].1, "share-1", "the image is placed at the call that shared it");
    assert_eq!(shared[0].0.name, "Preview.png");
    assert_eq!(shared[0].0.mime_type, "image/png");
    assert!(shared[0].0.id.starts_with("shared_"));
    let text = result.first_text().unwrap();
    assert!(!text.contains(&*root.to_string_lossy()), "the path is not echoed: {text}");
}

/// ts: share_image rejects files whose bytes are not a complete PNG or JPEG
#[test]
fn share_image_rejects_files_whose_bytes_are_not_a_complete_png_or_jpeg() {
    let (_dir, root) = temp_root();
    fs::write(root.join("fake.png"), "not an image").unwrap();
    let tool = share_image_tool(ShareImageOptions::new(&root, Arc::new(|_, _| panic!("must not share"))));
    let error = tool.call(&ToolCall::new("share-invalid", json!({"path": "fake.png"})), None).unwrap_err();
    assert!(error.message.contains("Only complete PNG and JPEG images"), "{}", error.message);
}

/// ts: share_image does not disclose bytes after generation cancellation
#[test]
fn share_image_does_not_disclose_bytes_after_generation_cancellation() {
    let (_dir, root) = temp_root();
    let image_path = root.join("Cancelled.png");
    fs::write(&image_path, png_bytes()).unwrap();
    let signal = aiden_approvals::coordinator::AbortSignal::new();
    signal.abort();
    let tool =
        share_image_tool(ShareImageOptions::new(&root, Arc::new(|_, _| panic!("cancelled image must not be shared"))));
    let error = tool
        .call(&ToolCall::new("share-cancelled", json!({"path": image_path.to_string_lossy()})), Some(&signal))
        .unwrap_err();
    assert!(error.message.contains("cancelled"), "{}", error.message);
}

fn env_snapshot(pairs: &[(&str, &str)]) -> aiden_core::EnvSnapshot {
    aiden_core::EnvSnapshot::from_pairs(pairs.iter().map(|(k, v)| (*k, *v)))
}

fn env_path(env: &aiden_git::env::Environment) -> &str {
    env.get("PATH").map(String::as_str).unwrap_or_default()
}

/// A temp HOME with an executable `~/.local/bin/aiden-cli-<name>`: `(guard, home, command, full path)`.
fn local_cli_home() -> (tempfile::TempDir, PathBuf, String, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let (dir, home) = temp_root();
    let local_bin = home.join(".local").join("bin");
    let command = format!("aiden-cli-{}", home.file_name().unwrap().to_string_lossy());
    fs::create_dir_all(&local_bin).unwrap();
    let full = local_bin.join(&command);
    fs::write(&full, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&full, fs::Permissions::from_mode(0o755)).unwrap();
    (dir, home, command, full)
}

/// ts: agent commands find user CLIs from a macOS GUI launch PATH
#[test]
fn agent_commands_find_user_clis_from_a_macos_gui_launch_path() {
    let (_dir, home, command, full) = local_cli_home();
    let env = aiden_git::env::agent_command_environment(
        &env_snapshot(&[("HOME", home.to_str().unwrap()), ("PATH", "/usr/bin:/bin")]),
        aiden_git::executable::ExecPlatform::Darwin,
    );
    let output = std::process::Command::new("/bin/sh")
        .args(["-c", &format!("command -v {command}")])
        .env_clear()
        .envs(&env)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), full.to_str().unwrap());
}

/// ts: run_command applies the macOS agent PATH to its spawned shell
#[test]
fn run_command_applies_the_macos_agent_path_to_its_spawned_shell() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let (_dir, home, command, full) = local_cli_home();
    // The app's launch environment: what the desktop and `aiden serve` hand the tools.
    let launch = env_snapshot(&[("HOME", home.to_str().unwrap()), ("PATH", "/usr/bin:/bin")]);
    let child_env = aiden_tools::bounded_shell::agent_run_command_env(&launch);
    let tools = Tools::with(&home, CodingToolsOptions::new(child_env.clone(), Arc::new(SystemClock::new())));
    let found =
        tools.text("run_command", json!({"command": format!("command -v {command}"), "description": "Finds the CLI"}));
    assert!(found.contains(full.to_str().unwrap()), "{found}");
    // A device shim prefix still wins lookup while the GUI directories stay reachable.
    let mut shimmed = CodingToolsOptions::new(child_env, Arc::new(SystemClock::new()));
    shimmed.path_prefix = Arc::new(|| Some("/aiden/devices/bin".to_owned()));
    let pinned = Tools::with(&home, shimmed);
    let text = pinned.text(
        "run_command",
        json!({"command": format!("printf '%s\\n' \"$PATH\"; command -v {command}"), "description": "Prints PATH"}),
    );
    let mut lines = text.trim().split('\n');
    let (pinned_path, pinned_lookup) = (lines.next().unwrap_or_default(), lines.next().unwrap_or_default());
    assert!(pinned_path.starts_with("/aiden/devices/bin:/usr/bin:/bin:"), "{pinned_path}");
    assert_eq!(pinned_lookup, full.to_str().unwrap());
}

/// ts: run_command withholds Aiden's own credentials but keeps tooling variables
#[test]
fn run_command_withholds_aidens_own_credentials_but_keeps_tooling_variables() {
    let (_dir, root) = temp_root();
    let names = [
        "AIDEN_TELEGRAM_TOKEN",
        "AIDEN_IMAGE_FAL_KEY",
        "aiden_image_replicate_api_token",
        "AIDEN_CONFIG_DIR",
        "GH_TOKEN",
    ];
    let launch = env_snapshot(&[
        ("PATH", PATH),
        ("AIDEN_TELEGRAM_TOKEN", "telegram-bot-secret"),
        ("AIDEN_IMAGE_FAL_KEY", "fal-image-secret"),
        ("aiden_image_replicate_api_token", "replicate-image-secret"),
        ("AIDEN_CONFIG_DIR", "/tmp/aiden-config"),
        ("GH_TOKEN", "gh-tooling-token"),
    ]);
    let tools = Tools::with(
        &root,
        CodingToolsOptions::new(
            aiden_tools::bounded_shell::agent_run_command_env(&launch),
            Arc::new(SystemClock::new()),
        ),
    );
    // Print only these variables so a failure never dumps the test runner's environment.
    let command = format!(
        "printf '%s\\n' {}",
        names.iter().map(|name| format!("\"${{{name}-unset}}\"")).collect::<Vec<_>>().join(" ")
    );
    let output = tools.text("run_command", json!({"command": command, "description": "Prints variables"}));
    // Builds and package managers authenticate through their own variables, and non-secret
    // Aiden settings still reach a nested `aiden` invocation.
    assert_eq!(
        output.trim().split('\n').collect::<Vec<_>>(),
        ["unset", "unset", "unset", "/tmp/aiden-config", "gh-tooling-token"]
    );
    assert_eq!(launch.get("AIDEN_TELEGRAM_TOKEN"), Some("telegram-bot-secret"));
}

/// ts: agent command PATH preserves inherited entries and non-macOS environments
#[test]
fn agent_command_path_preserves_inherited_entries_and_non_macos_environments() {
    use aiden_git::env::agent_command_environment;
    use aiden_git::executable::ExecPlatform;
    let pairs = [("HOME", "/Users/example"), ("PATH", "/custom/bin:/Users/example/.local/bin:/usr/bin")];
    let parent = env_snapshot(&pairs);
    let mac = agent_command_environment(&parent, ExecPlatform::Darwin);
    assert_eq!(env_path(&mac).split(':').filter(|part| *part == "/Users/example/.local/bin").count(), 1);
    assert!(env_path(&mac).starts_with(pairs[1].1));
    assert!(
        env_path(&agent_command_environment(&env_snapshot(&[("HOME", "/Users/example")]), ExecPlatform::Darwin))
            .starts_with("/usr/bin:/bin:/usr/sbin:/sbin")
    );
    let with_empty_entries = ":/usr/bin::/bin:";
    assert!(
        env_path(&agent_command_environment(
            &env_snapshot(&[pairs[0], ("PATH", with_empty_entries)]),
            ExecPlatform::Darwin
        ))
        .starts_with(&format!("{with_empty_entries}:"))
    );
    assert!(
        env_path(&agent_command_environment(&env_snapshot(&[pairs[0], ("PATH", "")]), ExecPlatform::Darwin))
            .starts_with(':')
    );
    let expected: aiden_git::env::Environment = pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    assert_eq!(agent_command_environment(&parent, ExecPlatform::Linux), expected);
    assert_eq!(parent.iter().collect::<Vec<_>>(), pairs.to_vec());
}

// ── run_command leftover handoff (`leftovers` / `releaseLeftoversAfterMs`) ──

use aiden_tools::bounded_shell::LeftoverOutput;
use aiden_tools::coding::{CommandLeftovers, LeftoverHandoff, LeftoverSession};

type AdoptFn = Arc<dyn Fn(i32, Option<&LeftoverOutput>) -> Result<Option<LeftoverHandoff>, String> + Send + Sync>;

/// A chat's job registry as the test drives it: every `begin` gets a fresh marker.
type MarkedAdoptFn =
    Arc<dyn Fn(&str, i32, Option<&LeftoverOutput>) -> Result<Option<LeftoverHandoff>, String> + Send + Sync>;

struct FakeLeftovers {
    markers: std::sync::atomic::AtomicUsize,
    marker_prefix: &'static str,
    adopt: MarkedAdoptFn,
}

struct FakeSession {
    marker: String,
    adopt: MarkedAdoptFn,
}

impl CommandLeftovers for FakeLeftovers {
    fn begin(&self) -> Box<dyn LeftoverSession> {
        let n = self.markers.fetch_add(1, Ordering::SeqCst);
        let marker = if self.marker_prefix.is_empty() { format!("job_{n:08x}") } else { self.marker_prefix.to_owned() };
        Box::new(FakeSession { marker, adopt: Arc::clone(&self.adopt) })
    }
}

impl LeftoverSession for FakeSession {
    fn env(&self) -> Vec<(String, String)> {
        vec![("AIDEN_BACKGROUND_JOB".to_owned(), self.marker.clone())]
    }

    fn adopt(
        &mut self,
        group: i32,
        _command: &str,
        _description: Option<&str>,
        output: Option<&LeftoverOutput>,
    ) -> Result<Option<LeftoverHandoff>, String> {
        (self.adopt)(&self.marker, group, output)
    }
}

fn leftover_tools(root: &Path, marker_prefix: &'static str, adopt: AdoptFn) -> Tools {
    let mut options = options();
    options.leftovers = Some(Arc::new(FakeLeftovers {
        markers: std::sync::atomic::AtomicUsize::new(0),
        marker_prefix,
        adopt: Arc::new(move |_marker, group, output| adopt(group, output)),
    }));
    Tools::with(root, options)
}

/// Members of a process group that still run: an ended one nobody has reaped yet (a zombie) does not count.
fn running_group_members(group: i32) -> Vec<i32> {
    let output = std::process::Command::new("ps").args(["-A", "-o", "pid=,pgid=,stat="]).output().unwrap();
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            (fields.len() >= 3 && fields[1].parse::<i32>().ok() == Some(group) && !fields[2].starts_with('Z'))
                .then(|| fields[0].parse().unwrap_or(0))
        })
        .collect()
}

fn until_group_stops_running(group: i32) -> Vec<i32> {
    let mut running = running_group_members(group);
    for _ in 0..100 {
        if running.is_empty() {
            break;
        }
        pause(Duration::from_millis(50));
        running = running_group_members(group);
    }
    running
}

fn signal_group(group: i32, signal: rustix::process::Signal) {
    if let Some(pid) = Pid::from_raw(group) {
        rustix::process::kill_process_group(pid, signal).ok();
    }
}

/// Kills every recorded group when the test ends, however it ends.
struct GroupGuard(Arc<std::sync::Mutex<Vec<i32>>>);

impl Drop for GroupGuard {
    fn drop(&mut self) {
        for group in self.0.lock().unwrap().iter() {
            signal_group(*group, rustix::process::Signal::KILL);
        }
    }
}

fn kill_note_group(text: &str) -> Option<i32> {
    let at = text.find("kill -- -")? + "kill -- -".len();
    text[at..].chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()
}

#[derive(Clone, Debug)]
struct Adoption {
    marker: String,
    has_output: bool,
    later_output: Option<String>,
}

/// ts: run_command hands what a command leaves running to the chat, whether or not it kept the output open
#[test]
fn run_command_hands_what_a_command_leaves_running_to_the_chat_whether_or_not_it_kept_the_output_open() {
    let (_dir, root) = temp_root();
    let groups = Arc::new(std::sync::Mutex::new(Vec::<i32>::new()));
    let _guard = GroupGuard(Arc::clone(&groups));
    fs::write(
        root.join("server.sh"),
        "echo 'server up'; i=0; while [ -e \"$0\" ]; do sleep 0.04; i=$((i+1)); echo \"tick $i\"; done\n",
    )
    .unwrap();
    let adoptions = Arc::new(std::sync::Mutex::new(Vec::<Adoption>::new()));
    let mut options = options();
    options.leftovers = Some(Arc::new(FakeLeftovers {
        markers: std::sync::atomic::AtomicUsize::new(0),
        marker_prefix: "",
        adopt: {
            let (groups, adoptions) = (Arc::clone(&groups), Arc::clone(&adoptions));
            Arc::new(move |marker: &str, group, output: Option<&LeftoverOutput>| {
                groups.lock().unwrap().push(group);
                let later_output = output.map(|output| {
                    // Taking over takes a moment (a real adopter looks the processes up first).
                    pause(Duration::from_millis(400));
                    let mut later = String::new();
                    let clock = SystemClock::new();
                    let until = Duration::from_millis(300);
                    while let Some(left) = until.checked_sub(clock.monotonic()) {
                        match output.read(left) {
                            Some(chunk) if !chunk.stderr => later.push_str(&String::from_utf8_lossy(&chunk.bytes)),
                            Some(_) => {}
                            None => break,
                        }
                    }
                    later
                });
                adoptions.lock().unwrap().push(Adoption {
                    marker: marker.to_owned(),
                    has_output: output.is_some(),
                    later_output,
                });
                Ok(Some(LeftoverHandoff { note: format!("adopted {marker}"), adopted: true }))
            })
        },
    }));
    let tools = Tools::with(&root, options);
    let run = |command: &str| tools.run("run_command", json!({"command": command, "description": "Starts the server"}));

    // A plain command leaves nothing behind and is never handed over.
    assert_eq!(run("echo done").unwrap().first_text(), Some("done"));
    assert_eq!(adoptions.lock().unwrap().len(), 0);

    // Output sent to a file: the shell returns at once.
    let redirected = run("sh server.sh > server.log 2>&1 &").unwrap();
    assert!(redirected.first_text().unwrap().contains("adopted job_"), "{:?}", redirected.first_text());
    assert!(!adoptions.lock().unwrap()[0].has_output);

    // Output left on the command's pipe: it returns soon after the shell exits instead of
    // waiting out the 2-minute limit, and the server's output keeps flowing to the adopter.
    let clock = SystemClock::new();
    let inherited = run("sh server.sh &");
    assert!(clock.monotonic() < Duration::from_secs(10), "the command returned without waiting for its deadline");
    let inherited = inherited.expect("not an error");
    let text = inherited.first_text().unwrap().to_owned();
    let second = adoptions.lock().unwrap()[1].clone();
    assert!(second.has_output);
    assert!(text.contains("server up"), "what it printed before returning is in the result: {text}");
    // Nothing it printed between the command returning and the adopter reading is lost.
    let ticks = |value: &str| -> Vec<u64> {
        value.lines().filter_map(|line| line.strip_prefix("tick ").and_then(|n| n.trim().parse().ok())).collect()
    };
    let before_return = ticks(&text);
    let after_return = ticks(second.later_output.as_deref().unwrap_or_default());
    assert!(!after_return.is_empty(), "what it prints later reaches the adopter");
    assert_eq!(
        after_return[0],
        before_return.last().copied().unwrap_or(0) + 1,
        "the adopter reads on from the last line the result showed"
    );
    // Each command carried its own marker.
    let all = adoptions.lock().unwrap().clone();
    assert_ne!(all[0].marker, all[1].marker);
}

/// ts: run_command tells the agent how to stop leftovers no job could take over
#[test]
fn run_command_tells_the_agent_how_to_stop_leftovers_no_job_could_take_over() {
    let (_dir, root) = temp_root();
    let groups = Arc::new(std::sync::Mutex::new(Vec::<i32>::new()));
    let _guard = GroupGuard(Arc::clone(&groups));
    fs::write(root.join("server.sh"), "echo 'server up'; while [ -e \"$0\" ]; do sleep 1; done\n").unwrap();
    // An adopter that cannot confirm the marker answers with nothing; a failed look throws.
    for outcome in ["unverified", "lookup failed"] {
        let tools = leftover_tools(&root, "job_untrack0", {
            let groups = Arc::clone(&groups);
            Arc::new(move |group, _output| {
                groups.lock().unwrap().push(group);
                if outcome == "lookup failed" { Err("ps timed out".to_owned()) } else { Ok(None) }
            })
        });
        let result =
            tools.run("run_command", json!({"command": "sh server.sh > server.log 2>&1 &", "description": outcome}));
        let result = result.unwrap_or_else(|e| panic!("{outcome}: {}", e.message));
        let text = result.first_text().unwrap().to_owned();
        let group = *groups.lock().unwrap().last().unwrap();
        assert!(!running_group_members(group).is_empty(), "{outcome}: the server is still running");
        assert!(text.contains("not tracked"), "{outcome}: {text}");
        assert_eq!(kill_note_group(&text), Some(group), "{outcome}: the note names the command's own group");
        // The command the note gives really does stop the server.
        signal_group(group, rustix::process::Signal::TERM);
        assert_eq!(until_group_stops_running(group), Vec::<i32>::new(), "{outcome}");
    }

    // Leftovers that have ended by the time the handoff answers need no note, even while
    // nothing has reaped them yet.
    let quick = leftover_tools(&root, "job_untrack1", {
        let groups = Arc::clone(&groups);
        Arc::new(move |group, _output| {
            groups.lock().unwrap().push(group);
            signal_group(group, rustix::process::Signal::KILL);
            assert_eq!(until_group_stops_running(group), Vec::<i32>::new());
            Ok(None)
        })
    });
    let gone = quick
        .run("run_command", json!({"command": "sh server.sh > server.log 2>&1 &", "description": "gone"}))
        .unwrap();
    assert!(!gone.first_text().unwrap().contains("not tracked"));
}

/// ts: run_command keeps a refused handoff's output flowing and still shows the refusal
#[test]
fn run_command_keeps_a_refused_handoffs_output_flowing_and_still_shows_the_refusal() {
    let (_dir, root) = temp_root();
    let groups = Arc::new(std::sync::Mutex::new(Vec::<i32>::new()));
    let _guard = GroupGuard(Arc::clone(&groups));
    let handed = Arc::new(std::sync::Mutex::new(None::<LeftoverOutput>));
    fs::write(root.join("server.sh"), "echo 'server up'; while [ -e \"$0\" ]; do sleep 0.04; echo tick; done\n")
        .unwrap();
    // A chat at its job limit: nothing reads the output, only a note comes back.
    let tools = leftover_tools(&root, "job_refused0", {
        let (groups, handed) = (Arc::clone(&groups), Arc::clone(&handed));
        Arc::new(move |group, output| {
            groups.lock().unwrap().push(group);
            *handed.lock().unwrap() = output.cloned();
            Ok(Some(LeftoverHandoff { note: "[not tracked: the chat has too many jobs]".to_owned(), adopted: false }))
        })
    });
    let result = tools.run("run_command", json!({"command": "sh server.sh &", "description": "refused"})).unwrap();
    let text = result.first_text().unwrap().to_owned();
    assert!(text.contains("not tracked: the chat has too many jobs"), "{text}");
    // The refusal is followed by how to stop them, naming the command's own group.
    let group = *groups.lock().unwrap().last().unwrap();
    assert_eq!(kill_note_group(&text), Some(group));
    assert!(!running_group_members(group).is_empty(), "the server still runs");
    signal_group(group, rustix::process::Signal::TERM);
    assert_eq!(until_group_stops_running(group), Vec::<i32>::new(), "the kill it names stops the server");
    let handed = handed.lock().unwrap().clone();
    let handed = handed.expect("the server kept the command's output open");
    assert!(handed.is_draining(), "nobody reads it, so it is drained rather than left to fill");
}

/// ts: run_command waits for resistant process-group cleanup after cancellation, timeout, and output overflow
#[test]
fn run_command_waits_for_resistant_process_group_cleanup_after_cancellation_timeout_and_output_overflow() {
    for trigger in ["cancel", "timeout", "output", "foreground"] {
        let (_dir, root) = temp_root();
        // Ignoring SIGTERM is inherited by everything the worker starts, so only SIGKILL stops it.
        fs::write(
            root.join("worker.sh"),
            "trap '' TERM\necho $$ > ready.tmp && mv ready.tmp ready\nwhile [ -e \"$0\" ]; do printf x >> heartbeat; sleep 0.025; done\n",
        )
        .unwrap();
        let command = match trigger {
            "foreground" => "sh worker.sh",
            "output" => {
                "sh worker.sh >/dev/null 2>&1 & while [ ! -f ready ] && [ -d \"$PWD\" ]; do sleep 0.01; done; head -c 11534336 /dev/zero | tr '\\000' x; wait"
            }
            _ => "sh worker.sh >/dev/null 2>&1 & wait",
        };
        let mut options = options();
        if trigger == "timeout" {
            options.timeout = Duration::from_millis(2_000);
        }
        let tools = Arc::new(Tools::with(&root, options));
        let signal = AbortSignal::new();
        let running = {
            let (tools, signal) = (Arc::clone(&tools), signal.clone());
            std::thread::spawn(move || {
                tools.run_with("run_command", json!({"command": command, "description": trigger}), Some(&signal))
            })
        };

        let mut pid = 0_i32;
        let ready_clock = SystemClock::new();
        while ready_clock.monotonic() < Duration::from_secs(5) {
            pid = fs::read_to_string(root.join("ready")).ok().and_then(|p| p.trim().parse().ok()).unwrap_or(0);
            let heartbeat = fs::read(root.join("heartbeat")).map(|b| b.len()).unwrap_or(0);
            if pid > 0 && heartbeat >= 2 {
                break;
            }
            pause(Duration::from_millis(25));
        }
        assert!(pid > 0, "{trigger}: worker did not become ready");
        if trigger == "cancel" || trigger == "foreground" {
            signal.abort();
            let error = running.join().unwrap().unwrap_err();
            // The TS abort reason has no Rust signal counterpart; the error is the abort.
            assert!(error.aborted, "{trigger}: {}", error.message);
        } else {
            let error = running.join().unwrap().unwrap_err();
            let expected =
                if trigger == "timeout" { "Command timed out." } else { "Command exceeded the output limit." };
            assert!(
                error.message.starts_with(expected),
                "{trigger}: {}",
                &error.message[..error.message.len().min(200)]
            );
        }

        let before = fs::read(root.join("heartbeat")).unwrap().len();
        pause(Duration::from_millis(250));
        let after = fs::read(root.join("heartbeat")).unwrap().len();
        assert_eq!(after, before, "{trigger}: descendant kept writing after the command settled");
        let status = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default();
        assert!(status.is_empty() || status.starts_with('Z'), "{trigger}: descendant is still executing ({status})");
        if let Some(pid) = Pid::from_raw(pid) {
            rustix::process::kill_process(pid, rustix::process::Signal::KILL).ok();
        }
    }
}

/// ts: foreground reads reject non-regular FIFOs without waiting for a writer
#[test]
fn foreground_reads_reject_non_regular_fifos_without_waiting_for_a_writer() {
    let (_dir, root) = temp_root();
    let pipe = root.join("pipe");
    let status = std::process::Command::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(status.success());
    let (tx, rx) = mpsc::channel();
    let worker_root = root.clone();
    std::thread::spawn(move || {
        let outcome = Tools::new(&worker_root).run("read_file", json!({"path": "pipe"}));
        tx.send(outcome.err().map(|error| error.message)).ok();
    });
    // TS runs this case under a 2 s timeout: the read must not wait for a writer.
    let message = rx.recv_timeout(Duration::from_secs(2)).expect("read_file returned without a writer");
    let message = message.expect("a FIFO is refused");
    assert!(message.contains("not a regular file"), "{message}");
}

// ── The foreground read pool, search budget and matcher capacity ────────────────────────────
//
// `foreground-read-scope.ts` keeps a cancelled call's admission slot (and its open handles) until
// the issued operation settles; `coding-tool-matcher.ts` gives searches their own capacity and
// deadline. Rust runs each operation on its own thread with the same settle-early rule. The TS
// cases mock `fs.promises` to hold a descriptor open and `Worker.prototype.terminate` to observe
// worker termination; here the pool and matcher seams are driven directly, which is the same
// boundary with the same invariant.

use std::sync::Condvar;

use aiden_tools::foreground::{
    ForegroundOperationError, ForegroundReadCleanupError, ForegroundReadOperations, SEARCH_STOPPED, SearchFailure,
    SearchSlots, close_foreground_resource,
};

/// A test gate: one thread waits until another opens it.
#[derive(Default)]
struct Gate {
    open: std::sync::Mutex<bool>,
    wake: Condvar,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn wait(&self) {
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.wake.wait_timeout(open, std::time::Duration::from_millis(5)).unwrap().0;
        }
    }

    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.wake.notify_all();
    }
}

fn wait_for(condition: impl Fn() -> bool) {
    for _ in 0..2_000 {
        if condition() {
            return;
        }
        pause(Duration::from_millis(5));
    }
    panic!("condition did not settle");
}

fn observing(observer: WorkspaceObserver) -> CodingToolsOptions {
    let mut options = options();
    options.observer = observer;
    options
}

fn with_pool(
    observer: WorkspaceObserver,
    pool: Arc<ForegroundReadOperations>,
    slots: Arc<SearchSlots>,
) -> CodingToolsOptions {
    let mut options = observing(observer);
    options.foreground_reads = Some(pool);
    options.search_slots = Some(slots);
    options
}

fn counting_reads(counter: &Arc<AtomicUsize>) -> aiden_tools::coding::ReadObserver {
    let counter = Arc::clone(counter);
    Arc::new(move |bytes| {
        counter.fetch_add(bytes, Ordering::SeqCst);
    })
}

fn counting_entries(counter: &Arc<AtomicUsize>) -> aiden_tools::coding::PathObserver {
    let counter = Arc::clone(counter);
    Arc::new(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    })
}

fn utf16(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `foregroundText`: one fresh tool set per call, as the TS helper builds.
fn foreground_text(
    root: &Path,
    name: &str,
    params: Value,
    signal: Option<&AbortSignal>,
    observer: WorkspaceObserver,
    pool: Option<Arc<ForegroundReadOperations>>,
    slots: Option<Arc<SearchSlots>>,
) -> Result<String, ToolError> {
    let mut options = observing(observer);
    options.foreground_reads = pool;
    options.search_slots = slots;
    let tools = Tools::with(root, options);
    tools.run_with(name, params, signal).map(|result| result.first_text().unwrap_or_default().to_owned())
}

/// ts: foreground read bounds actual bytes for sparse files and growth after stat, preserving UTF-8
#[test]
fn foreground_read_bounds_actual_bytes_for_sparse_files_and_growth_after_stat_preserving_utf8() {
    let (_dir, root) = temp_root();
    let full = root.join("large.txt");
    fs::write(&full, format!("{}😀end", "a".repeat(199_999))).unwrap();
    let bytes = Arc::new(AtomicUsize::new(0));
    let observer = {
        let full = full.clone();
        let bytes = Arc::clone(&bytes);
        WorkspaceObserver {
            after_file_stat: Some(Arc::new(move |_| {
                let handle = fs::OpenOptions::new().write(true).open(&full).unwrap();
                handle.set_len(32 * 1024 * 1024).unwrap();
            })),
            on_file_read: Some(counting_reads(&bytes)),
            ..Default::default()
        }
    };
    let text = foreground_text(&root, "read_file", json!({"path": "large.txt"}), None, observer, None, None).unwrap();
    assert_eq!(bytes.load(Ordering::SeqCst), 200_001);
    assert_eq!(text, format!("{}\n… [truncated]", "a".repeat(199_999)));
    fs::write(&full, "é😀\n").unwrap();
    assert_eq!(
        foreground_text(
            &root,
            "read_file",
            json!({"path": "large.txt"}),
            None,
            WorkspaceObserver::default(),
            None,
            None
        )
        .unwrap(),
        "é😀\n"
    );
    fs::write(&full, "").unwrap();
    assert_eq!(
        foreground_text(
            &root,
            "read_file",
            json!({"path": "large.txt"}),
            None,
            WorkspaceObserver::default(),
            None,
            None
        )
        .unwrap(),
        "[empty file]"
    );
    std::os::unix::fs::symlink("large.txt", root.join("alias")).unwrap();
    assert_eq!(
        foreground_text(&root, "read_file", json!({"path": "alias"}), None, WorkspaceObserver::default(), None, None)
            .unwrap(),
        "[empty file]"
    );
}

/// ts: foreground tools reject cancellation before I/O and during reads or enumeration
#[test]
fn foreground_tools_reject_cancellation_before_io_and_during_reads_or_enumeration() {
    let (_dir, root) = temp_root();
    fs::write(root.join("a.txt"), "needle".repeat(40_000)).unwrap();
    for (name, params) in [
        ("read_file", json!({"path": "a.txt"})),
        ("list_dir", json!({})),
        ("glob", json!({"pattern": "**/*"})),
        ("grep", json!({"pattern": "needle"})),
    ] {
        let pre = AbortSignal::new();
        pre.abort();
        let reads = Arc::new(AtomicUsize::new(0));
        let entries = Arc::new(AtomicUsize::new(0));
        let observer = WorkspaceObserver {
            on_file_read: Some(counting_reads(&reads)),
            on_directory_entry: Some(counting_entries(&entries)),
            ..Default::default()
        };
        let error = foreground_text(&root, name, params.clone(), Some(&pre), observer, None, None).unwrap_err();
        assert!(error.aborted, "{name}: {}", error.message);
        assert_eq!(reads.load(Ordering::SeqCst) + entries.load(Ordering::SeqCst), 0, "{name} started I/O");

        let during = AbortSignal::new();
        let fired = Arc::new(AtomicUsize::new(0));
        let observer = {
            let signal = during.clone();
            let read_signal = signal.clone();
            let read_fired = Arc::clone(&fired);
            let entry_fired = Arc::clone(&fired);
            WorkspaceObserver {
                on_file_read: Some(Arc::new(move |_| {
                    read_fired.fetch_add(1, Ordering::SeqCst);
                    signal.abort();
                })),
                on_directory_entry: Some(Arc::new(move |_| {
                    entry_fired.fetch_add(1, Ordering::SeqCst);
                    read_signal.abort();
                })),
                ..Default::default()
            }
        };
        let error = match foreground_text(&root, name, params, Some(&during), observer, None, None) {
            Ok(_) => {
                panic!("{name}: completed despite the mid-scan cancellation (hooks {})", fired.load(Ordering::SeqCst))
            }
            Err(error) => error,
        };
        assert!(error.aborted, "{name}: {} (hooks {})", error.message, fired.load(Ordering::SeqCst));
    }
}

/// ts: foreground grep retains JS patterns and stays cancellable during catastrophic backtracking
#[test]
fn foreground_grep_retains_js_patterns_and_stays_cancellable_during_catastrophic_backtracking() {
    let (_dir, root) = temp_root();
    fs::write(root.join("a.txt"), "foobar foofoo\nnope\n").unwrap();
    assert_eq!(
        Tools::new(&root).text("grep", json!({"pattern": "(?<=foo)bar|\\b(foo)\\1\\b"})),
        "a.txt:1: foobar foofoo"
    );
    let error = Tools::new(&root).run("grep", json!({"pattern": "["})).unwrap_err();
    assert!(error.message.contains("Invalid regular expression"), "{}", error.message);
    // The TS case uses a plain nested repeat; Rust's engine finishes that one in linear time, so
    // the catastrophic work comes from a backreference. 20 000 characters spend the whole
    // per-attempt backtracking budget (about 170 ms), which the matcher retries until the five
    // second search deadline or a cancellation.
    fs::write(root.join("a.txt"), format!("{}!", "a".repeat(20_000))).unwrap();
    // Cancelled while the matcher is working through the catastrophic line.
    let controller = AbortSignal::new();
    let (tx, rx) = mpsc::channel();
    {
        let root = root.clone();
        let signal = controller.clone();
        std::thread::spawn(move || {
            let outcome = Tools::new(&root).run_with("grep", json!({"pattern": "((a+)\\2)+$"}), Some(&signal));
            tx.send(outcome.err().map(|error| (error.message, error.aborted))).ok();
        });
    }
    pause(Duration::from_millis(150));
    controller.abort();
    let error = rx.recv_timeout(Duration::from_secs(10)).expect("the cancelled search returned").expect("cancelled");
    assert!(error.1, "{}", error.0);
    // A subsequent call must have both a live matcher and released capacity.
    assert_eq!(Tools::new(&root).text("grep", json!({"pattern": "not-present"})), "[no matches]");
    // A pattern that spends its backlog runs to the search's own budget.
    let text = Tools::new(&root).text("grep", json!({"pattern": "((a+)\\2)+$"}));
    assert!(text.starts_with(&format!("[no matches in the part searched]\n{SEARCH_STOPPED}")), "{text}");
    // TS's own catastrophic pattern over TS's input is bounded too: Rust's engine answers it
    // without backtracking, so it finishes (with the right answer) inside the same budget.
    fs::write(root.join("a.txt"), format!("{}!", "a".repeat(100_000))).unwrap();
    let text = Tools::new(&root).text("grep", json!({"pattern": "^(a+)+$"}));
    assert!(text == "[no matches]" || text.contains(SEARCH_STOPPED), "{text}");
}

/// ts: foreground glob agrees with native glob on normal patterns, hidden paths and safe links
#[test]
fn foreground_glob_agrees_with_native_glob_on_normal_patterns_hidden_paths_and_safe_links() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.join("src/sub")).unwrap();
    fs::create_dir_all(root.join(".meta")).unwrap();
    for file in ["src/a.ts", "src/b.js", "src/sub/c.ts", "root.txt", ".meta/config.json"] {
        fs::write(root.join(file), "safe").unwrap();
    }
    std::os::unix::fs::symlink("src", root.join("link")).unwrap();
    std::os::unix::fs::symlink("sub", root.join("src/alias")).unwrap();
    let absolute = |relative: &str| root.join(relative).to_string_lossy().into_owned();
    let patterns = [
        ("*", "link\nroot.txt\nsrc".to_owned()),
        ("**", ".\nlink\nroot.txt\nsrc\nsrc/a.ts\nsrc/alias\nsrc/b.js\nsrc/sub\nsrc/sub/c.ts".to_owned()),
        ("src/**", "src\nsrc/a.ts\nsrc/alias\nsrc/b.js\nsrc/sub\nsrc/sub/c.ts".to_owned()),
        ("src/*/", "src/sub".to_owned()),
        ("src", "src".to_owned()),
        ("src/*.{js,ts}", "src/a.ts\nsrc/b.js".to_owned()),
        ("src/@(a|b).*", "src/a.ts\nsrc/b.js".to_owned()),
        ("./src/*.ts", "src/a.ts".to_owned()),
        (".meta/*", ".meta/config.json".to_owned()),
        ("link/*.ts", "link/a.ts".to_owned()),
        ("*/a.ts", "src/a.ts".to_owned()),
        ("src/**/..", ".\nsrc".to_owned()),
        ("src/{sub,alias}/*", "src/alias/c.ts\nsrc/sub/c.ts".to_owned()),
        (&absolute("src/*.ts"), absolute("src/a.ts")),
        (&format!("{{{},src/*.js}}", absolute("src/*.ts")), format!("{}\nsrc/b.js", absolute("src/a.ts"))),
        (&format!("{{src/*.js,{}}}", absolute("src/*.ts")), format!("{}\nsrc/b.js", absolute("src/a.ts"))),
        (
            &format!("{{{},{}}}/*.ts", absolute("src"), absolute("link")),
            format!("{}\n{}", absolute("link/a.ts"), absolute("src/a.ts")),
        ),
        // Node 24.22 (Electron 43.8) never steps into a symlink after `**`; Aiden follows the
        // newer rule on every runtime, so these patterns have fixed answers.
        ("**/*", "link\nroot.txt\nsrc\nsrc/a.ts\nsrc/alias\nsrc/b.js\nsrc/sub\nsrc/sub/c.ts".to_owned()),
        ("**/*/*.ts", "src/a.ts\nsrc/sub/c.ts".to_owned()),
        ("**/*/**/c.ts", "src/sub/c.ts".to_owned()),
        ("**/*/", "src\nsrc/sub".to_owned()),
        (
            "{src,link}/**/*",
            "link/a.ts\nlink/alias\nlink/b.js\nlink/sub\nlink/sub/c.ts\nsrc/a.ts\nsrc/alias\nsrc/b.js\nsrc/sub\nsrc/sub/c.ts"
                .to_owned(),
        ),
    ];
    for (pattern, expected) in patterns {
        let text = Tools::new(&root).text("glob", json!({"pattern": pattern}));
        assert_eq!(text, expected, "{pattern}");
    }
    fs::write(root.join(".env"), "SECRET").unwrap();
    assert_eq!(Tools::new(&root).text("glob", json!({"pattern": ".env"})), "[no matches]");
    let (_outside_dir, outside) = temp_root();
    fs::write(outside.join("outside.txt"), "PRIVATE").unwrap();
    let opened = Arc::new(std::sync::Mutex::new(Vec::new()));
    let observer = {
        let opened = Arc::clone(&opened);
        WorkspaceObserver {
            before_directory_open: Some(Arc::new(move |path: &Path| {
                opened.lock().unwrap().push(path.to_path_buf());
            })),
            ..Default::default()
        }
    };
    let pattern = format!("{{{},src/*.js}}", outside.join("*.txt").display());
    assert_eq!(
        foreground_text(&root, "glob", json!({"pattern": pattern}), None, observer, None, None).unwrap(),
        "src/b.js"
    );
    let outside_name = outside.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        opened.lock().unwrap().iter().all(|path| !path.to_string_lossy().contains(&outside_name)),
        "opened a folder outside the workspace"
    );
}

/// ts: foreground scans cap work on wide no-match directories and bound output
#[test]
fn foreground_scans_cap_work_on_wide_no_match_directories_and_bound_output() {
    let (_dir, root) = temp_root();
    for offset in (0..10_020).step_by(100) {
        for index in 0..100 {
            fs::write(root.join(format!("file-{}.txt", offset + index)), "").unwrap();
        }
    }
    for (name, params) in
        [("list_dir", json!({})), ("glob", json!({"pattern": "**/*.absent"})), ("grep", json!({"pattern": "absent"}))]
    {
        let entries = Arc::new(AtomicUsize::new(0));
        let observer = WorkspaceObserver { on_directory_entry: Some(counting_entries(&entries)), ..scan_limits() };
        let text = foreground_text(&root, name, params, None, observer, None, None).unwrap();
        assert_eq!(entries.load(Ordering::SeqCst), 10_000, "{name}");
        assert!(text.contains("scan stopped after 10000 entries"), "{name}: {text}");
        assert!(utf16(&text) <= 20_000, "{name}: {}", utf16(&text));
    }
}

/// ts: foreground grep caps bytes even when files grow, and skips ignored directories
#[test]
fn foreground_grep_caps_bytes_even_when_files_grow_and_skips_ignored_directories() {
    let (_dir, root) = temp_root();
    fs::create_dir(root.join("node_modules")).unwrap();
    fs::write(root.join("node_modules/ignored.txt"), "needle").unwrap();
    fs::create_dir(root.join(".hidden")).unwrap();
    fs::write(root.join(".hidden/ignored.txt"), "needle").unwrap();
    for index in 0..24 {
        fs::write(root.join(format!("{index}.txt")), "x".repeat(500_000)).unwrap();
    }
    let bytes = Arc::new(AtomicUsize::new(0));
    let observer = WorkspaceObserver { on_file_read: Some(counting_reads(&bytes)), ..scan_limits() };
    let result = foreground_text(&root, "grep", json!({"pattern": "needle"}), None, observer, None, None).unwrap();
    assert_eq!(bytes.load(Ordering::SeqCst), 10 * 1024 * 1024);
    assert!(result.contains("scan stopped after 10485760 bytes"), "{result}");
    assert!(!result.contains("ignored.txt"), "{result}");

    let growing = fs::canonicalize(root.join("0.txt")).unwrap();
    let growth_bytes = Arc::new(AtomicUsize::new(0));
    let observer = {
        let growth_bytes = Arc::clone(&growth_bytes);
        WorkspaceObserver {
            after_file_stat: Some(Arc::new(move |full: &Path| {
                if full == growing {
                    let handle = fs::OpenOptions::new().write(true).open(&growing).unwrap();
                    handle.set_len(32 * 1024 * 1024).unwrap();
                }
            })),
            on_file_read: Some(counting_reads(&growth_bytes)),
            ..scan_limits()
        }
    };
    let text = foreground_text(&root, "grep", json!({"pattern": "x"}), None, observer, None, None).unwrap();
    assert!(text.contains("oversized files skipped"), "{text}");
    assert!(!text.lines().any(|line| line.starts_with("0.txt:")), "{text}");
    assert!(growth_bytes.load(Ordering::SeqCst) <= 10 * 1024 * 1024);
}

/// ts: foreground deep scans preserve normal results and ignore dependency and hidden subtrees
#[test]
fn foreground_deep_scans_preserve_normal_results_and_ignore_dependency_and_hidden_subtrees() {
    let (_dir, root) = temp_root();
    let relative = std::iter::repeat_n("nested", 48).collect::<Vec<_>>().join("/");
    fs::create_dir_all(root.join(&relative)).unwrap();
    fs::write(root.join(&relative).join("leaf.txt"), "needle\n").unwrap();
    fs::create_dir(root.join("node_modules")).unwrap();
    fs::write(root.join("node_modules/ignored.txt"), "needle\n").unwrap();
    fs::create_dir(root.join(".hidden")).unwrap();
    fs::write(root.join(".hidden/ignored.txt"), "needle\n").unwrap();
    let opened = Arc::new(std::sync::Mutex::new(Vec::new()));
    let observer = {
        let opened = Arc::clone(&opened);
        WorkspaceObserver {
            before_directory_open: Some(Arc::new(move |path: &Path| {
                opened
                    .lock()
                    .unwrap()
                    .push(path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
            })),
            ..Default::default()
        }
    };
    let result = foreground_text(&root, "grep", json!({"pattern": "needle"}), None, observer, None, None).unwrap();
    assert_eq!(result, format!("{relative}/leaf.txt:1: needle"));
    let opened = opened.lock().unwrap();
    assert!(!opened.iter().any(|name| name == "node_modules" || name == ".hidden"), "{opened:?}");
    assert_eq!(Tools::new(&root).text("grep", json!({"pattern": "missing"})), "[no matches]");
    assert_eq!(Tools::new(&root).text("glob", json!({"pattern": "nested/**/*.txt"})), format!("{relative}/leaf.txt"));
    assert_eq!(Tools::new(&root).text("glob", json!({"pattern": "nested/**/*.missing"})), "[no matches]");
}

/// ts: foreground collection limits distinguish exact caps and cap rendered output
#[test]
fn foreground_collection_limits_distinguish_exact_caps_and_cap_rendered_output() {
    let (_dir, root) = temp_root();
    for index in 0..500 {
        fs::write(root.join(format!("file-{index:03}.txt")), if index < 200 { "needle\n" } else { "" }).unwrap();
    }
    for (name, params) in
        [("list_dir", json!({})), ("glob", json!({"pattern": "*.txt"})), ("grep", json!({"pattern": "needle"}))]
    {
        let text = foreground_text(&root, name, params, None, WorkspaceObserver::default(), None, None).unwrap();
        assert!(!text.contains("truncated") && !text.contains("scan stopped"), "{name}: {text}");
    }
    fs::write(root.join("extra.txt"), "needle\n").unwrap();
    for (name, params, cap) in [
        ("list_dir", json!({}), 500),
        ("glob", json!({"pattern": "*.txt"}), 500),
        ("grep", json!({"pattern": "needle"}), 200),
    ] {
        let text = foreground_text(&root, name, params, None, WorkspaceObserver::default(), None, None).unwrap();
        assert!(text.contains(&format!("truncated at {cap}")), "{name}: {text}");
        assert!(utf16(&text) <= 20_000, "{name}: {}", utf16(&text));
    }
    let long = format!("{}\n", "needle".to_owned() + &"x".repeat(294));
    fs::write(root.join("file-000.txt"), long.repeat(201)).unwrap();
    let output =
        foreground_text(&root, "grep", json!({"pattern": "needle"}), None, WorkspaceObserver::default(), None, None)
            .unwrap();
    assert!(utf16(&output) <= 20_000, "{}", utf16(&output));
    assert!(output.contains("output truncated"), "{output}");
    assert!(output.contains("truncated at 200 matches"), "{output}");
}

/// ts: foreground matcher capacity rejects excess work and recovers after concurrent cancellations
#[test]
fn foreground_matcher_capacity_rejects_excess_work_and_recovers_after_concurrent_cancellations() {
    let slots = Arc::new(SearchSlots::new(4));
    let gates = (0..4).map(|_| Gate::new()).collect::<Vec<_>>();
    let ready = (0..4).map(|_| Gate::new()).collect::<Vec<_>>();
    let controllers = (0..4).map(|_| AbortSignal::new()).collect::<Vec<_>>();
    let calls = (0..4)
        .map(|index| {
            let slots = Arc::clone(&slots);
            let gate = Arc::clone(&gates[index]);
            let ready = Arc::clone(&ready[index]);
            let signal = controllers[index].clone();
            std::thread::spawn(move || {
                let outcome = slots.run(Some(&signal), None, move |_| -> Result<(), ToolError> {
                    ready.open();
                    gate.wait();
                    Err(ToolError { message: "capacity test cancelled".to_owned(), aborted: true })
                });
                match outcome {
                    Err(SearchFailure::Tool(error)) => (error.message, error.aborted),
                    other => panic!("{other:?}"),
                }
            })
        })
        .collect::<Vec<_>>();
    for gate in &ready {
        gate.wait();
    }
    // A fifth search is refused without starting.
    assert!(matches!(slots.run(None, None, |_| Ok(())), Err(SearchFailure::Busy)), "excess work was admitted");
    for controller in &controllers {
        controller.abort();
    }
    for call in calls {
        let (message, aborted) = call.join().unwrap();
        assert!(aborted, "{message}");
        assert_eq!(message, "File search cancelled.");
    }
    for gate in &gates {
        gate.open();
    }
    wait_for(|| slots.active() == 0);
    // Every slot came back: the matcher serves the next search in order.
    let indices = slots
        .run(None, None, |_| {
            let pattern = fancy_regex::Regex::new("safe").unwrap();
            let values = ["other", "safe"];
            let mut indices = Vec::new();
            for (index, value) in values.iter().enumerate() {
                if pattern.is_match(value).unwrap() {
                    indices.push(index);
                }
            }
            Ok(indices)
        })
        .unwrap();
    assert_eq!(indices, vec![1]);
}

/// ts: foreground callers cancel pending reads and late acquisitions while handles retain an owner
#[test]
fn foreground_callers_cancel_pending_reads_and_late_acquisitions_while_handles_retain_an_owner() {
    let (_dir, root) = temp_root();
    fs::write(root.join("a.txt"), "needle").unwrap();
    for phase in ["acquire", "read"] {
        for name in ["read_file", "list_dir", "glob", "grep"] {
            let pool = Arc::new(ForegroundReadOperations::new(4));
            let entered = Gate::new();
            let release = Gate::new();
            let done = Gate::new();
            let reads = Arc::new(AtomicUsize::new(0));
            let closes = Arc::new(AtomicUsize::new(0));
            let controller = AbortSignal::new();
            let (tx, rx) = mpsc::channel();
            {
                let pool = Arc::clone(&pool);
                let (entered, release, done) = (Arc::clone(&entered), Arc::clone(&release), Arc::clone(&done));
                let (reads, closes) = (Arc::clone(&reads), Arc::clone(&closes));
                let signal = controller.clone();
                std::thread::spawn(move || {
                    let outcome = pool.run(
                        Some(&signal),
                        None,
                        move |run| {
                            entered.open();
                            release.wait();
                            if phase == "read" {
                                reads.fetch_add(1, Ordering::SeqCst);
                            }
                            closes.fetch_add(1, Ordering::SeqCst);
                            done.open();
                            run.check("pending I/O cancelled").map_err(Into::into)
                        },
                        || (),
                    );
                    tx.send(outcome.err().map(|error| error.aborted)).ok();
                });
            }
            entered.wait();
            controller.abort();
            let aborted =
                rx.recv_timeout(Duration::from_secs(5)).expect("the pending call settled").expect("cancelled");
            assert!(aborted, "{phase} {name}");
            assert_eq!(closes.load(Ordering::SeqCst), 0, "{phase} {name}: a pending operation released its handle");
            release.open();
            done.wait();
            assert_eq!(closes.load(Ordering::SeqCst), 1, "{phase} {name}");
            assert_eq!(
                reads.load(Ordering::SeqCst),
                usize::from(phase == "read"),
                "{phase} {name}: reads after cancellation"
            );
            wait_for(|| pool.active() == 0);
        }
    }
    assert_eq!(
        foreground_text(&root, "read_file", json!({"path": "a.txt"}), None, WorkspaceObserver::default(), None, None)
            .unwrap(),
        "needle"
    );
}

/// ts: foreground deadline returns while a directory read is pending and closes it when settled
#[test]
fn foreground_deadline_returns_while_a_directory_read_is_pending_and_closes_it_when_settled() {
    let pool = ForegroundReadOperations::new(4);
    let entered = Gate::new();
    let release = Gate::new();
    let done = Gate::new();
    let reads = Arc::new(AtomicUsize::new(0));
    let closes = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = mpsc::channel();
    {
        let (entered, release, done) = (Arc::clone(&entered), Arc::clone(&release), Arc::clone(&done));
        let (reads, closes) = (Arc::clone(&reads), Arc::clone(&closes));
        let pool = pool.clone();
        let deadline = pool.deadline_in(Duration::from_millis(50));
        std::thread::spawn(move || {
            let outcome = pool.run(
                None,
                Some(deadline),
                move |_| {
                    entered.open();
                    release.wait();
                    reads.fetch_add(1, Ordering::SeqCst);
                    closes.fetch_add(1, Ordering::SeqCst);
                    done.open();
                    Ok("read".to_owned())
                },
                || "deadline".to_owned(),
            );
            tx.send(outcome).ok();
        });
    }
    entered.wait();
    let text = rx.recv_timeout(Duration::from_secs(5)).expect("the deadline returned the tool result").unwrap();
    assert_eq!(text, "deadline");
    assert_eq!(closes.load(Ordering::SeqCst), 0, "the pending read was closed before it settled");
    release.open();
    done.wait();
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert_eq!(closes.load(Ordering::SeqCst), 1);
}

/// ts: foreground operation admission remains bounded through repeated cancellation and late cleanup
#[test]
fn foreground_operation_admission_remains_bounded_through_repeated_cancellation_and_late_cleanup() {
    let pool = ForegroundReadOperations::new(2);
    let pending = (0..2).map(|_| Gate::new()).collect::<Vec<_>>();
    let cleaning = (0..2).map(|_| Gate::new()).collect::<Vec<_>>();
    let cleanup = (0..2).map(|_| Gate::new()).collect::<Vec<_>>();
    let completed = (0..2).map(|_| Gate::new()).collect::<Vec<_>>();
    let started = (0..2).map(|_| Gate::new()).collect::<Vec<_>>();
    let controllers = (0..2).map(|_| AbortSignal::new()).collect::<Vec<_>>();
    let calls = (0..2)
        .map(|index| {
            let pool = pool.clone();
            let (pending, cleaning, cleanup, completed, started) = (
                Arc::clone(&pending[index]),
                Arc::clone(&cleaning[index]),
                Arc::clone(&cleanup[index]),
                Arc::clone(&completed[index]),
                Arc::clone(&started[index]),
            );
            let signal = controllers[index].clone();
            std::thread::spawn(move || {
                pool.run(
                    Some(&signal),
                    None,
                    move |run| {
                        started.open();
                        pending.wait();
                        if run.aborted() {
                            // The caller was cancelled while the read was pending.
                            cleaning.open();
                            cleanup.wait();
                            completed.open();
                            return Err(ToolError { message: "cancelled".to_owned(), aborted: true }.into());
                        }
                        Ok("unexpected".to_owned())
                    },
                    || "deadline".to_owned(),
                )
            })
        })
        .collect::<Vec<_>>();
    for gate in &started {
        gate.wait();
    }
    for controller in &controllers {
        controller.abort();
    }
    for call in calls {
        let error = call.join().unwrap().unwrap_err();
        assert!(
            error.message.contains("cancelled") || error.message.contains("Filesystem operation cancelled"),
            "{}",
            error.message
        );
    }
    let run = || pool.run(None, None, |_| Ok("recovered".to_owned()), || "deadline".to_owned());
    for _ in 0..8 {
        let error = run().unwrap_err();
        assert!(error.message.contains("operations are busy"), "{}", error.message);
    }
    pending[0].open();
    pending[1].open();
    for gate in &cleaning {
        gate.wait();
    }
    let error = run().unwrap_err();
    assert!(error.message.contains("operations are busy"), "cleanup retains admission");
    for gate in &cleanup {
        gate.open();
    }
    for gate in &completed {
        gate.wait();
    }
    wait_for(|| pool.active() == 0);
    assert_eq!(run().unwrap(), "recovered");
}

/// ts: foreground cleanup failures quarantine admission and undefined failures still reject
#[test]
fn foreground_cleanup_failures_quarantine_admission_and_undefined_failures_still_reject() {
    let pool = ForegroundReadOperations::new(1);
    let error = pool
        .run(
            None,
            None,
            |_| -> Result<(), ForegroundOperationError> {
                close_foreground_resource(|| Err(std::io::Error::other("close failed")))?;
                Ok(())
            },
            || (),
        )
        .unwrap_err();
    assert!(error.message.contains("Filesystem cleanup failed"), "{}", error.message);
    let error = pool.run(None, None, |_| Ok("unused".to_owned()), || "timeout".to_owned()).unwrap_err();
    assert!(error.message.contains("operations are busy"), "{}", error.message);
    // A plain failure (the TS test throws `undefined`) rejects and releases the slot.
    let fresh = ForegroundReadOperations::new(1);
    let failed = fresh.run(
        None,
        None,
        |_| -> Result<&str, ForegroundOperationError> { Err(ForegroundReadCleanupError::new("undefined").into()) },
        || "timeout",
    );
    assert!(failed.is_err());
    // A plain tool failure releases capacity.
    let fresh = ForegroundReadOperations::new(1);
    let failed = fresh.run(
        None,
        None,
        |_| -> Result<String, ForegroundOperationError> {
            Err(ToolError { message: String::new(), aborted: false }.into())
        },
        || "timeout".to_owned(),
    );
    assert!(failed.is_err());
    assert_eq!(fresh.run(None, None, |_| Ok("ok".to_owned()), || "timeout".to_owned()).unwrap(), "ok");
}

/// ts: foreground workers terminate on cancellation while traversal callbacks remain pending
#[test]
fn foreground_workers_terminate_on_cancellation_while_traversal_callbacks_remain_pending() {
    let slots = SearchSlots::new(4);
    let started = (0..4).map(|_| Gate::new()).collect::<Vec<_>>();
    let release = Gate::new();
    let controllers = (0..4).map(|_| AbortSignal::new()).collect::<Vec<_>>();
    let calls = (0..4)
        .map(|index| {
            let slots = slots.clone();
            let started = Arc::clone(&started[index]);
            let release = Arc::clone(&release);
            let signal = controllers[index].clone();
            std::thread::spawn(move || {
                slots.run(Some(&signal), None, move |run| {
                    started.open();
                    release.wait();
                    run.check("pending traversal cancelled")?;
                    Ok(())
                })
            })
        })
        .collect::<Vec<_>>();
    for gate in &started {
        gate.wait();
    }
    for controller in &controllers {
        controller.abort();
    }
    for call in calls {
        let error = call.join().unwrap().unwrap_err();
        match error {
            SearchFailure::Tool(error) => assert!(error.aborted, "{}", error.message),
            other => panic!("{other:?}"),
        }
    }
    assert!(matches!(slots.run(None, None, |_| Ok(())), Err(SearchFailure::Busy)), "a cancelled worker kept its slot");
    release.open();
    wait_for(|| slots.active() == 0);
    let indices = slots
        .run(None, None, |_| {
            let pattern = fancy_regex::Regex::new("safe").unwrap();
            Ok(usize::from(pattern.is_match("safe").unwrap()))
        })
        .unwrap();
    assert_eq!(indices, 1);
}

/// ts: foreground tools retain global admission until both root metadata requests settle
#[test]
fn foreground_tools_retain_global_admission_until_both_root_metadata_requests_settle() {
    let (_dir, root) = temp_root();
    fs::write(root.join("a.txt"), "needle").unwrap();
    let pool = Arc::new(ForegroundReadOperations::new(4));
    let started = Gate::new();
    let release = Gate::new();
    let metadata_settled = Gate::new();
    let pending = Arc::new(AtomicUsize::new(0));
    let completed = Arc::new(AtomicUsize::new(0));
    let observer = {
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        let metadata_settled = Arc::clone(&metadata_settled);
        let (pending, completed) = (Arc::clone(&pending), Arc::clone(&completed));
        WorkspaceObserver {
            before_root_check: Some(Arc::new(move || {
                if pending.fetch_add(1, Ordering::SeqCst) + 1 == 4 {
                    started.open();
                }
                release.wait();
                if completed.fetch_add(1, Ordering::SeqCst) + 1 == 4 {
                    metadata_settled.open();
                }
            })),
            ..Default::default()
        }
    };
    let options = with_pool(observer, Arc::clone(&pool), Arc::new(SearchSlots::new(4)));
    let tools = Arc::new(Tools::with(&root, options));
    let controllers = (0..4).map(|_| AbortSignal::new()).collect::<Vec<_>>();
    let calls = controllers
        .iter()
        .map(|controller| {
            let tools = Arc::clone(&tools);
            let signal = controller.clone();
            std::thread::spawn(move || {
                tools
                    .run_with("read_file", json!({"path": "a.txt"}), Some(&signal))
                    .map(|result| result.first_text().unwrap_or_default().to_owned())
            })
        })
        .collect::<Vec<_>>();
    started.wait();
    for controller in &controllers {
        controller.abort();
    }
    for call in calls {
        assert!(call.join().unwrap().is_err(), "a cancelled root check settled as a read");
    }
    // Excess calls are refused without starting another metadata pair.
    for _ in 0..8 {
        let error = tools.run("read_file", json!({"path": "a.txt"})).unwrap_err();
        assert!(error.message.contains("operations are busy"), "{}", error.message);
    }
    assert_eq!(pending.load(Ordering::SeqCst), 4, "excess calls never start another syscall");
    release.open();
    metadata_settled.wait();
    wait_for(|| pool.active() == 0);
    assert_eq!(Tools::new(&root).text("read_file", json!({"path": "a.txt"})), "needle");
}

/// ts: the file tools refuse a registered hook store however it is spelled, and leave its neighbours writable
#[test]
fn file_tools_refuse_registered_hook_store_and_leave_neighbours_writable() {
    let (_dir, parent) = temp_root();
    let store = parent.join("profile").join("hooks");
    fs::create_dir_all(store.join("nested")).unwrap();
    fs::write(store.join("hooks.json"), "{}\n").unwrap();
    fs::write(store.join("nested").join("state.json"), "{}\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&store, parent.join("alias")).unwrap();

    aiden_tools::coding::set_protected_agent_config_roots(std::slice::from_ref(&store));
    struct ResetGuard;
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            aiden_tools::coding::set_protected_agent_config_roots(&[]);
        }
    }
    let _reset = ResetGuard;

    let tools = Tools::new(&parent);
    for target in [
        "profile/hooks/hooks.json",
        "profile/hooks/nested/state.json",
        "profile/hooks/new.json",
        "alias/hooks.json",
        "profile/../profile/hooks/hooks.json",
    ] {
        let err = tools.run("write_file", json!({ "path": target, "content": "changed\n" })).unwrap_err();
        assert!(err.message.contains("cannot change hook or agent settings files"), "{target}: {}", err.message);
    }
    for target in ["profile/hooks/hooks.json", "alias/nested/state.json"] {
        let err =
            tools.run("edit_file", json!({ "path": target, "old_string": "{}", "new_string": "changed" })).unwrap_err();
        assert!(err.message.contains("cannot change hook or agent settings files"), "{target}: {}", err.message);
    }
    assert_eq!(read(store.join("hooks.json")), "{}\n");
    assert_eq!(read(store.join("nested").join("state.json")), "{}\n");
    assert!(!store.join("new.json").exists());

    tools.run("write_file", json!({ "path": "profile/hooks-notes/plan.md", "content": "fine\n" })).unwrap();
    tools
        .run(
            "edit_file",
            json!({ "path": "profile/hooks-notes/plan.md", "old_string": "fine", "new_string": "still fine" }),
        )
        .unwrap();
    assert_eq!(read(parent.join("profile").join("hooks-notes").join("plan.md")), "still fine\n");
}

/// ts: the global scheduled-scripts folder is protected even under an overridden config directory
#[test]
fn the_global_scheduled_scripts_folder_is_protected_even_under_an_overridden_config_directory() {
    let (_dir, parent) = temp_root();
    let root = parent.join("workspace");
    let config_dir = root.join("custom-config");
    let scripts_dir = config_dir.join("scripts");
    fs::create_dir_all(&scripts_dir).unwrap();

    aiden_tools::coding::set_protected_agent_config_roots(std::slice::from_ref(&scripts_dir));
    struct ResetGuard;
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            aiden_tools::coding::set_protected_agent_config_roots(&[]);
        }
    }
    let _reset = ResetGuard;

    let tools = Tools::new(&root);
    let err = tools
        .run("write_file", json!({ "path": "custom-config/scripts/watch.sh", "content": "#!/bin/sh\n" }))
        .unwrap_err();
    assert!(err.message.contains("cannot change hook or agent settings files"), "{}", err.message);
    assert!(!scripts_dir.join("watch.sh").exists());
    tools.run("write_file", json!({ "path": "custom-config/notes.md", "content": "x\n" })).unwrap();
}
