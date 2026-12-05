//! port-of: main/services/coding-tools.test.ts
//!
//! The parent workspace tool set against real files and a real `sh` in temp folders. Subagent
//! tools, pinned roots, foreground workers, image tools and leftover handoff are v0.2.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use aiden_approvals::coordinator::AbortSignal;
use aiden_core::{Clock, SystemClock};
use aiden_json::{Value, json};
use aiden_tools::coding::{
    CodingToolsOptions, DISCLOSURE_APPROVAL_TOOL_NAMES, build_coding_tools, run_command_env, summarize_tool_call,
};
use aiden_tools::seam::{ToolCall, ToolError, ToolResult, ToolSpec};
use rustix::process::{Pid, test_kill_process};

const PATH: &str = "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

fn options() -> CodingToolsOptions {
    CodingToolsOptions::new(vec![("PATH".to_owned(), PATH.to_owned())], Arc::new(SystemClock::new()))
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
