//! port-of: main/services/coding-tools.test.ts
//!
//! `edit_file`, `write_file`, `read_file` on a folder, `grep`'s options and long command output (main
//! has that in `bounded-shell-command.test.ts`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use aiden_approvals::coordinator::AbortSignal;
use aiden_core::SystemClock;
use aiden_json::{Value, json};
use aiden_tools::coding::shell_output::head_tail_shell_output;
use aiden_tools::coding::{CodingToolsOptions, RUN_COMMAND_DESCRIPTION_GUIDANCE, build_coding_tools};
use aiden_tools::seam::{ToolCall, ToolError, ToolSpec};

const PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

fn options() -> CodingToolsOptions {
    let mut options = CodingToolsOptions::new(vec![("PATH".to_owned(), PATH.to_owned())], Arc::new(SystemClock::new()));
    options.reads.pool = Some(aiden_tools::foreground::ForegroundReadOperations::new(64));
    options.search_slots = Some(Arc::new(aiden_tools::foreground::SearchSlots::new(64)));
    options
}

struct Folder {
    _dir: tempfile::TempDir,
    root: PathBuf,
    tools: Vec<ToolSpec>,
}

impl Folder {
    fn new() -> Self {
        Self::with(options())
    }

    fn with(options: CodingToolsOptions) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let tools = build_coding_tools(&root, options);
        Self { _dir: dir, root, tools }
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.root.join(name)).unwrap()
    }

    fn call(&self, name: &str, args: Value) -> Result<String, String> {
        run(tool(&self.tools, name), args, None).map_err(|error| error.message)
    }
}

fn tool<'a>(tools: &'a [ToolSpec], name: &str) -> &'a ToolSpec {
    tools.iter().find(|tool| tool.name == name).unwrap_or_else(|| panic!("{name} is built"))
}

fn run(tool: &ToolSpec, args: Value, signal: Option<&AbortSignal>) -> Result<String, ToolError> {
    tool.call(&ToolCall::new("call", args), signal).map(|result| result.first_text().unwrap().to_owned())
}

/// ts: edit_file supports atomic batched edits[], JSON-stringified edits, replace_all, fuzzy match, CRLF/BOM preservation, and bounded diff
#[test]
fn edit_file_takes_a_list_all_or_nothing_and_keeps_the_rest_of_the_file() {
    let folder = Folder::new();
    let initial = "\u{feff}# header \r\ndef alpha():\r\n    return “hello”  \r\n\r\ndef beta():\r\n    return 1\r\n\r\ndef gamma():\r\n    return 2\r\n";
    folder.write("crlf.py", initial);
    let failed = folder.call(
        "edit_file",
        json!({"path": "crlf.py", "edits": [
            {"old_string": "return 1", "new_string": "return 10"},
            {"old_string": "NONEXISTENT", "new_string": "nope"},
        ]}),
    );
    assert_eq!(failed.unwrap_err(), "edits[1].old_string not found in crlf.py.");
    assert_eq!(folder.read("crlf.py"), initial);

    let edits = json!([
        {"old_string": "return \"hello\"", "new_string": "return \"world\""},
        {"old_string": "def beta():\n    return 1", "new_string": "def beta():\n    x = 10\n    return x"},
    ]);
    let edits = Value::from(aiden_json::to_string(&edits).as_str());
    let text = folder.call("edit_file", json!({"path": "crlf.py", "edits": edits})).unwrap();
    assert!(text.starts_with("Edited crlf.py.\n@@ ") && text.lines().count() <= 22, "{text}");
    assert_eq!(
        folder.read("crlf.py"),
        "\u{feff}# header \r\ndef alpha():\r\n    return \"world\"\r\n\r\ndef beta():\r\n    x = 10\r\n    return x\r\n\r\ndef gamma():\r\n    return 2\r\n"
    );

    folder.write("multi.ts", "const a = foo;\nconst b = foo;\nconst c = foo;\n");
    let all = json!({"path": "multi.ts", "old_string": "foo", "new_string": "bar", "replace_all": true});
    folder.call("edit_file", all).unwrap();
    assert_eq!(folder.read("multi.ts"), "const a = bar;\nconst b = bar;\nconst c = bar;\n");

    for (before, old, new, after) in [
        ("a   \nfoo’s\n   ", "foo's", "bar's", "a   \nbar's\n   "),
        ("a   \r\nfoo’s\r\n   ", "foo's", "bar's", "a   \r\nbar's\r\n   "),
        ("ﬁle   \nhello — world\n  ", "hello - world", "hello + world", "ﬁle   \nhello + world\n  "),
    ] {
        folder.write("fuzzy.txt", before);
        folder.call("edit_file", json!({"path": "fuzzy.txt", "old_string": old, "new_string": new})).unwrap();
        assert_eq!(folder.read("fuzzy.txt"), after);
    }

    let alias = json!({"path": "multi.ts", "oldText": "const a = bar;", "newText": "const a = baz;"});
    folder.call("edit_file", alias).unwrap();
    assert_eq!(folder.read("multi.ts"), "const a = baz;\nconst b = bar;\nconst c = bar;\n");

    let commits = Arc::new(Mutex::new(0));
    let mut observed = options();
    let counted = Arc::clone(&commits);
    observed.before_write_commit = Some(Arc::new(move || *counted.lock().unwrap() += 1));
    let tools = build_coding_tools(&folder.root, observed);
    let same = json!({"path": "multi.ts", "old_string": "const a = baz;", "new_string": "const a = baz;"});
    let error = run(tool(&tools, "edit_file"), same, None).unwrap_err();
    assert_eq!(error.message, "No changes made to multi.ts; old_string and new_string produced identical content.");
    assert_eq!(*commits.lock().unwrap(), 0);
}

// rust-only: main rewrites the whole line in its folded form (coding-tool-edit.ts:184-251), which
// changes characters beside the match that nobody asked to change.
#[test]
fn a_tolerant_match_leaves_the_rest_of_its_line_alone() {
    let folder = Folder::new();
    let edit = |before: &str, old: &str, new: &str| {
        folder.write("a.md", before);
        folder.call("edit_file", json!({"path": "a.md", "old_string": old, "new_string": new})).unwrap();
        folder.read("a.md")
    };
    assert_eq!(edit("（½）“old” — ①\n", "\"old\"", "“new”"), "（½）“new” — ①\n");
    assert_eq!(edit("ﬁrst — one\r\nsecond ② “x”\r\n", "one\nsecond", "1\n2"), "ﬁrst — 1\r\n2 ② “x”\r\n");
    // A match that starts inside one folded character has no place in the original line.
    assert_eq!(edit("①②½ x’\n", "2 x'", "3 y'"), "121\u{2044}3 y'\n");
}

// rust-only: main folds blank text into the end of every line and joins the whole file.
#[test]
fn blank_text_only_matches_itself() {
    let folder = Folder::new();
    let before = "one\ntwo\n\nthree\n";
    folder.write("a.txt", before);
    for blank in ["  \n", "\t\n\n", "\n  ", "\u{a0}\n"] {
        let error = folder
            .call("edit_file", json!({"path": "a.txt", "old_string": blank, "new_string": "", "replace_all": true}))
            .unwrap_err();
        assert!(error.starts_with("old_string not found in a.txt."), "{blank:?}: {error}");
        assert_eq!(folder.read("a.txt"), before);
    }
    let exact = json!({"path": "a.txt", "old_string": "\n\n", "new_string": "\n", "replace_all": true});
    folder.call("edit_file", exact).unwrap();
    assert_eq!(folder.read("a.txt"), "one\ntwo\nthree\n");
}

// rust-only: which match is meant is never guessed, in either comparison.
#[test]
fn edit_file_refuses_a_text_it_finds_twice_and_arguments_it_cannot_read() {
    let folder = Folder::new();
    folder.write("a.txt", "x = 1\nx = 1\n‘y’\n‘y’\n");
    let attempt = |args: Value| folder.call("edit_file", args).unwrap_err();
    assert_eq!(
        attempt(json!({"path": "a.txt", "old_string": "x = 1", "new_string": "z"})),
        "old_string is not unique in a.txt (2 matches). Add more context or set replace_all."
    );
    assert_eq!(
        attempt(
            json!({"path": "a.txt", "edits": [{"old_string": "= 1\nx", "new_string": "q"}, {"old_string": "'y'", "new_string": "z"}]})
        ),
        "edits[1].old_string is not unique in a.txt (2 matches). Add more context or set replace_all."
    );
    for (args, message) in [
        (json!({"path": "a.txt"}), "edit_file requires old_string/new_string or a non-empty edits array."),
        (json!({"path": "a.txt", "edits": []}), "edit_file requires old_string/new_string or a non-empty edits array."),
        (json!({"path": "a.txt", "old_string": "x"}), "old_string and new_string must both be strings."),
        (json!({"path": "a.txt", "old_string": "", "new_string": "x"}), "old_string must not be empty."),
        (json!({"path": "a.txt", "edits": "[{"}), "edits must be an array of { old_string, new_string } objects."),
        (
            json!({"path": "a.txt", "edits": [{"old_string": "x", "new_string": "y"}, {"old_string": "z"}]}),
            "edits[1] must have string old_string and new_string.",
        ),
        (
            json!({"path": "a.txt", "old_string": "x", "new_string": "y", "edits": [{"old_string": "", "new_string": "y"}]}),
            "edits[1].old_string must not be empty.",
        ),
    ] {
        assert_eq!(attempt(args), message);
    }
    assert_eq!(folder.read("a.txt"), "x = 1\nx = 1\n‘y’\n‘y’\n");
}

// rust-only: the diff's shape (compactEditDiffSnippet, coding-tool-edit.ts:426-466).
#[test]
fn the_diff_shows_the_change_with_a_line_around_it_and_counts_what_it_cuts() {
    let folder = Folder::new();
    folder.write("a.txt", "one\ntwo\nthree\nfour\n");
    let text =
        folder.call("edit_file", json!({"path": "a.txt", "old_string": "three", "new_string": "3\n3b"})).unwrap();
    assert_eq!(text, "Edited a.txt.\n@@ -2,2 +2,3 @@\n two\n-three\n+3\n+3b\n four");

    let many: Vec<String> = (0..30).map(|i| format!("new {i}")).collect();
    let text =
        folder.call("edit_file", json!({"path": "a.txt", "old_string": "one", "new_string": many.join("\n")})).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 22);
    assert_eq!((lines[1], lines[2]), ("@@ -1,1 +1,30 @@", "-one"));
    assert_eq!((lines[20], lines[21]), ("+new 17", "… (12 more changed lines)"));
}

/// ts: parallel edit_file calls on the same file serialize cleanly without SHA-256 conflict and respect abort-while-queued
#[test]
fn edits_of_one_file_run_one_after_the_other_and_a_waiting_one_can_be_cancelled() {
    let folder = Folder::new();
    folder.write("shared.py", "alpha = 1\nbeta = 2\ngamma = 3\n");
    let edit = |tools: &[ToolSpec], old: &str, new: &str, signal: Option<&AbortSignal>| {
        run(tool(tools, "edit_file"), json!({"path": "shared.py", "old_string": old, "new_string": new}), signal)
    };
    std::thread::scope(|scope| {
        for (old, new) in [("alpha = 1", "alpha = 10"), ("beta = 2", "beta = 20"), ("gamma = 3", "gamma = 30")] {
            let tools = &folder.tools;
            scope.spawn(move || edit(tools, old, new, None).unwrap());
        }
    });
    assert_eq!(folder.read("shared.py"), "alpha = 10\nbeta = 20\ngamma = 30\n");

    let (entered, has_entered) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let released = Mutex::new(released);
    let mut holding = options();
    holding.before_write_commit = Some(Arc::new(move || {
        entered.send(()).unwrap();
        released.lock().unwrap().recv_timeout(Duration::from_secs(20)).unwrap();
    }));
    let holding = build_coding_tools(&folder.root, holding);
    let cancel = AbortSignal::new();
    std::thread::scope(|scope| {
        let first = scope.spawn(|| edit(&holding, "alpha = 10", "alpha = 11", None));
        has_entered.recv_timeout(Duration::from_secs(20)).unwrap();
        let cancelled = scope.spawn(|| edit(&folder.tools, "beta = 20", "beta = 999", Some(&cancel)));
        // Called after the cancelled one: it must still get its turn.
        let after = scope.spawn(|| edit(&folder.tools, "gamma = 30", "gamma = 31", None));
        cancel.abort();
        let error = cancelled.join().unwrap().unwrap_err();
        assert!(error.aborted);
        assert_eq!(error.message, "File mutation cancelled.");
        assert_eq!(folder.read("shared.py"), "alpha = 10\nbeta = 20\ngamma = 30\n");
        release.send(()).unwrap();
        first.join().unwrap().unwrap();
        after.join().unwrap().unwrap();
    });
    assert_eq!(folder.read("shared.py"), "alpha = 11\nbeta = 20\ngamma = 31\n");
}

// rust-only: a write waits for the edit before it, through another path to the same file.
#[test]
fn a_write_waits_for_an_edit_of_the_same_real_file() {
    let folder = Folder::new();
    folder.write("real/a.txt", "one\n");
    std::os::unix::fs::symlink("real", folder.root.join("link")).unwrap();
    let (entered, has_entered) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let released = Mutex::new(released);
    let mut holding = options();
    holding.before_write_commit = Some(Arc::new(move || {
        entered.send(()).unwrap();
        released.lock().unwrap().recv_timeout(Duration::from_secs(20)).unwrap();
    }));
    let holding = build_coding_tools(&folder.root, holding);
    std::thread::scope(|scope| {
        let edit = json!({"path": "real/a.txt", "old_string": "one", "new_string": "two"});
        let first = scope.spawn(|| run(tool(&holding, "edit_file"), edit, None));
        has_entered.recv_timeout(Duration::from_secs(20)).unwrap();
        let (done, is_done) = mpsc::channel();
        let tools = &folder.tools;
        scope.spawn(move || {
            let args = json!({"path": "link/a.txt", "content": "written\n"});
            done.send(run(tool(tools, "write_file"), args, None)).unwrap();
        });
        assert!(is_done.recv_timeout(Duration::from_millis(200)).is_err(), "the write did not wait");
        release.send(()).unwrap();
        first.join().unwrap().unwrap();
        is_done.recv_timeout(Duration::from_secs(20)).unwrap().unwrap();
    });
    assert_eq!(folder.read("real/a.txt"), "written\n");
}

/// ts: edit_file suppresses diff snippet for .env and read-fenced files
#[test]
fn an_edit_of_a_secret_file_answers_without_its_lines() {
    let folder = Folder::new();
    let edit = |tools: &[ToolSpec], path: &str, old: &str, new: &str| {
        run(tool(tools, "edit_file"), json!({"path": path, "old_string": old, "new_string": new}), None).unwrap()
    };
    folder.write(".env", "API_SECRET=super-secret-value\nPORT=3000\nOTHER_SECRET=another-secret\n");
    assert_eq!(edit(&folder.tools, ".env", "PORT=3000", "PORT=4000"), "Edited .env.");
    assert!(folder.read(".env").contains("PORT=4000"));
    folder.write("credentials.json", "{\"a\": 1}\n");
    assert_eq!(edit(&folder.tools, "credentials.json", "1", "2"), "Edited credentials.json.");
    // Private key text, before or after the edit, in a file of any name.
    let marker = ["-----BEGIN", "PRIVATE KEY-----"].join(" ");
    folder.write("notes.txt", "a\nb\n");
    assert_eq!(edit(&folder.tools, "notes.txt", "a", &marker), "Edited notes.txt.");
    assert_eq!(edit(&folder.tools, "notes.txt", "b", "c"), "Edited notes.txt.");

    let mut fenced = options();
    fenced.assert_read_path =
        Some(Arc::new(|path: &Path| if path.ends_with("fenced.txt") { Err("not yours".to_owned()) } else { Ok(()) }));
    let fenced = build_coding_tools(&folder.root, fenced);
    folder.write("fenced.txt", "hidden\nx\n");
    assert_eq!(edit(&fenced, "fenced.txt", "x", "y"), "Edited fenced.txt.");
}

/// ts: read_file supports offset/limit pagination, 2000-line cap, directory listing, and includeSearchTools false
#[test]
fn read_file_pages_through_a_file_and_lists_a_folder() {
    let folder = Folder::new();
    folder.write("sub/inner.txt", "ok\n");
    let lines: String = (1..=2_100).map(|i| format!("line-{i}\n")).collect();
    folder.write("many.txt", &lines);
    folder.write(".env", "SECRET=1\n");
    let read = |args: Value| folder.call("read_file", args);
    let page = read(json!({"path": "many.txt", "offset": 2001, "limit": 5})).unwrap();
    assert!(page.starts_with("2001\tline-2001\n2002\tline-2002\n2003\tline-2003\n2004\tline-2004\n2005\tline-2005\n"));
    assert!(page.contains("lines 2001-2005 of 2100; continue with offset=2006"), "{page}");
    let tail = read(json!({"path": "many.txt", "offset": 2099, "limit": 10})).unwrap();
    assert_eq!(tail, "2099\tline-2099\n2100\tline-2100");
    let error = read(json!({"path": "many.txt", "offset": 5000})).unwrap_err();
    assert!(error.contains("past the end of the file, which has 2100 lines"), "{error}");
    assert_eq!(read(json!({"path": "."})).unwrap(), ".env\nmany.txt\nsub/");
    assert!(read(json!({"path": ".env"})).unwrap_err().contains("Reading .env files is disabled"));

    fs::create_dir(folder.root.join("empty")).unwrap();
    assert_eq!(read(json!({"path": "empty"})).unwrap(), "[empty directory]");
    for index in 0..201 {
        folder.write(&format!("full/{index:03}"), "");
    }
    let full = read(json!({"path": "full"})).unwrap();
    let entries: Vec<&str> = full.lines().collect();
    assert_eq!((entries.len(), entries[199], entries[200]), (201, "199", "… [truncated at 200 entries]"));
    std::os::unix::fs::symlink("/", folder.root.join("out")).unwrap();
    assert!(read(json!({"path": "out"})).unwrap_err().contains("outside the workspace folder"));
}

/// ts: grep supports PCRE inline flags, ignore_case, glob filtering, and context lines
#[test]
fn grep_takes_flags_a_file_filter_and_context_lines() {
    let folder = Folder::new();
    folder.write(
        "src/config.ts",
        "line 1\nconst TIMEOUT_MS = 5000;\nline 3\nline 4\nline 5\nconst fallbackTimeout = 1000;\nline 7",
    );
    folder.write("README.md", "Default TIMEOUT is 5000ms.\n");
    let grep = |args: Value| folder.call("grep", args).unwrap();
    let readme = "README.md:1: Default TIMEOUT is 5000ms.";
    let code = "src/config.ts:2: const TIMEOUT_MS = 5000;\nsrc/config.ts:6: const fallbackTimeout = 1000;";
    assert_eq!(grep(json!({"pattern": "(?i)timeout"})), format!("{readme}\n{code}"));
    assert_eq!(grep(json!({"pattern": "timeout", "ignore_case": true, "glob": "*.ts"})), code);
    assert_eq!(grep(json!({"pattern": "timeout", "ignore_case": true, "glob": "*.{md,json}"})), readme);
    // Flags stack, and the case-sensitive default still holds.
    assert_eq!(grep(json!({"pattern": "(?s)(?im)^default.timeout"})), readme);
    assert_eq!(grep(json!({"pattern": "timeout"})), "[no matches]");
    assert_eq!(
        grep(json!({"pattern": "(?i)timeout", "glob": "src/**/*.ts", "context": 1})),
        "src/config.ts-1- line 1\nsrc/config.ts:2: const TIMEOUT_MS = 5000;\nsrc/config.ts-3- line 3\n--\nsrc/config.ts-5- line 5\nsrc/config.ts:6: const fallbackTimeout = 1000;\nsrc/config.ts-7- line 7"
    );
    folder.write("src/eof.ts", "first line\nfinal TIMEOUT\n");
    assert_eq!(
        grep(json!({"pattern": "final TIMEOUT", "glob": "{src,lib}/*.{ts,js}", "context": 1})),
        "src/eof.ts-1- first line\nsrc/eof.ts:2: final TIMEOUT"
    );
}

// rust-only: overlapping context is shown once, and the limit counts matches, not lines.
#[test]
fn context_lines_overlap_once_and_do_not_use_up_the_match_limit() {
    let folder = Folder::new();
    folder.write("a.txt", "0\nhit\n2\nhit\nhit\n5\n6\n7\n");
    let grep = |args: Value| folder.call("grep", args).unwrap();
    assert_eq!(
        grep(json!({"pattern": "hit", "context": 2})),
        "a.txt-1- 0\na.txt:2: hit\na.txt-3- 2\na.txt:4: hit\na.txt:5: hit\na.txt-6- 5\na.txt-7- 6"
    );
    let many: String = (0..201).map(|i| format!("hit {i}\nafter\n")).collect();
    folder.write("a.txt", &many);
    let text = grep(json!({"pattern": "hit", "context": 1}));
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.iter().filter(|line| line.contains(": hit")).count(), 200);
    assert_eq!(lines[lines.len() - 2..], ["a.txt-400- after", "… [truncated at 200 matches]"]);
}

// rust-only: which files a glob takes (compileParentGrepGlob, coding-tools.ts:2514-2615).
#[test]
fn a_grep_glob_matches_the_file_name_or_with_a_slash_the_path() {
    let folder = Folder::new();
    for name in ["a.ts", "a.tsx", "b/a.ts", "b/c/a.ts", "b/c/ab.md"] {
        folder.write(name, "x\n");
    }
    let files = |glob: &str| {
        let text = folder.call("grep", json!({"pattern": "x", "glob": glob})).unwrap();
        text.lines().map(|line| line.trim_end_matches(":1: x").to_owned()).collect::<Vec<_>>().join(" ")
    };
    assert_eq!(files("*.ts"), "a.ts b/a.ts b/c/a.ts");
    assert_eq!(files("a.ts?"), "a.tsx");
    assert_eq!(files("./b/*"), "b/a.ts");
    assert_eq!(files("**/a.ts"), "a.ts b/a.ts b/c/a.ts");
    assert_eq!(files("b/**"), "b/a.ts b/c/a.ts b/c/ab.md");
    assert_eq!(files("b\\**\\?b.*"), "b/c/ab.md");
    assert_eq!(files("  "), "a.ts a.tsx b/a.ts b/c/a.ts b/c/ab.md");
    assert_eq!(files("*.rs"), "[no matches]");
    let long = json!({"pattern": "x", "glob": "*".repeat(1_001)});
    assert_eq!(folder.call("grep", long).unwrap_err(), "Search pattern must be at most 1000 characters.");
}

/// ts: run_command guidance stays compact and includeRunCommandDescription false omits description from schema
#[test]
fn the_guidance_for_a_command_s_description_is_short_and_offered() {
    assert!(RUN_COMMAND_DESCRIPTION_GUIDANCE.len() <= 100, "{}", RUN_COMMAND_DESCRIPTION_GUIDANCE.len());
    let folder = Folder::new();
    let schema = aiden_json::to_string(&tool(&folder.tools, "run_command").parameters);
    assert!(schema.contains(RUN_COMMAND_DESCRIPTION_GUIDANCE), "{schema}");
    let undescribed = folder.call("run_command", json!({"command": "echo no"})).unwrap_err();
    assert!(undescribed.contains("description: missing"), "{undescribed}");

    let folder = Folder::with(CodingToolsOptions { include_run_command_description: false, ..options() });
    let schema = &tool(&folder.tools, "run_command").parameters;
    assert_eq!(schema.get("properties"), Some(&json!({"command": {"type": "string"}})));
    assert_eq!(schema.get("required"), Some(&json!(["command"])));
    assert_eq!(folder.call("run_command", json!({"command": "echo ok-no-desc"})).unwrap(), "ok-no-desc");
}

/// v0.75: read_file supports offset/limit pagination, 2000-line cap, directory listing, and includeSearchTools false
/// (its second half: the four tools, their size and where long output goes)
#[test]
fn four_tools_stay_small_and_long_output_is_saved_where_the_host_says() {
    let saved: Arc<Mutex<Vec<String>>> = Arc::default();
    let keep = Arc::clone(&saved);
    let four = CodingToolsOptions {
        include_search_tools: false,
        include_run_command_description: false,
        spill: Some(Arc::new(move |text| {
            keep.lock().unwrap().push(text.to_owned());
            Some(PathBuf::from("/private/spilled.log"))
        })),
        ..options()
    };
    let folder = Folder::with(four.clone());
    let names: Vec<&str> = folder.tools.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(names, ["read_file", "edit_file", "write_file", "run_command"]);
    let size = |tool: &ToolSpec| {
        let declared = json!({"name": tool.name, "description": tool.description, "parameters": tool.parameters});
        aiden_json::to_string(&declared).len()
    };
    assert!(size(&folder.tools[1]) <= 600, "{}", size(&folder.tools[1]));
    assert!(folder.tools.iter().map(size).sum::<usize>() <= 1_700);

    let command = json!({"command": "echo HEAD; seq 1 9000; echo TAIL"});
    let text = folder.call("run_command", command.clone()).unwrap();
    assert!(text.starts_with("HEAD\n1\n") && text.ends_with("\nTAIL"), "{text}");
    let notice = "omitted from the middle; full output saved to /private/spilled.log (outside workspace; inspect with run_command such as sed/rg, not read_file).]";
    assert!(text.contains(notice), "{text}");
    folder.call("run_command", json!({"command": "echo short"})).unwrap();
    let whole = format!("HEAD\n{}TAIL", (1..=9_000).map(|n| format!("{n}\n")).collect::<String>());
    assert_eq!(*saved.lock().unwrap(), [whole]);

    // Saving goes wrong: the command does not.
    let folder = Folder::with(CodingToolsOptions { spill: Some(Arc::new(|_| None)), ..four.clone() });
    assert!(folder.call("run_command", command.clone()).unwrap().contains("; no retained output available.]"));
    // What the chat keeps for `read_tool_output` needs no file beside it.
    let kept = CodingToolsOptions { output_sink: Some(Arc::new(|_| Ok("out_1".to_owned()))), ..four };
    let text = Folder::with(kept).call("run_command", command).unwrap();
    assert!(text.contains("read_tool_output handle=out_1") && !text.contains("spilled.log"), "{text}");
    assert_eq!(saved.lock().unwrap().len(), 1);
}

/// v0.75: formatHeadTailShellOutput keeps head and tail lines on boundaries with exact omitted math
#[test]
fn long_output_keeps_whole_lines_of_its_start_and_end() {
    let units = |text: &str| text.encode_utf16().count();
    let full: String = (1..=400).map(|i| format!("line-{i:04}-payload\n")).collect();
    let total = units(&full);
    let marker =
        |omitted: usize| format!("\n[Output truncated: {omitted} of {total} characters omitted from the middle.]\n");
    let out = head_tail_shell_output(&full, 3_000, &marker);
    assert!(units(&out) <= 3_000);
    let (head, rest) = out.split_once("\n[Output truncated: ").unwrap();
    let (omitted, rest) = rest.split_once(" of ").unwrap();
    let tail = rest.split_once("middle.]\n").unwrap().1;
    assert_eq!(omitted.parse::<usize>().unwrap(), total - units(head) - units(tail));
    assert!(head.starts_with("line-0001-payload\n") && head.ends_with("-payload\n"), "{head}");
    assert!(tail.starts_with("line-0") && tail.ends_with("line-0400-payload\n"), "{tail}");
    assert!(!out.contains("line-0150-payload"));

    let cut = |omitted: usize| format!("\n[cut {omitted}]\n");
    let emoji = head_tail_shell_output(&"😀".repeat(2_000), 400, &cut);
    assert!(units(&emoji) <= 400 && !emoji.contains('\u{fffd}'), "{emoji}");
    let trailing = head_tail_shell_output(&format!("HEAD\n{}\n\n", "E".repeat(5_000)), 500, &cut);
    assert!(units(&trailing) <= 500 && trailing.starts_with("HEAD\n"));
    assert!(trailing.ends_with(&format!("{}\n\n", "E".repeat(100))), "{trailing}");
    let leading = head_tail_shell_output(&format!("\n\n{}\nTAIL\n", "H".repeat(5_000)), 500, &cut);
    assert!(units(&leading) <= 500 && leading.starts_with("\n\nH") && leading.ends_with("TAIL\n"), "{leading}");

    let bare = |omitted: usize| format!("[{omitted}]");
    assert_eq!(head_tail_shell_output("", 100, &bare), "");
    assert_eq!(head_tail_shell_output("exact", 5, &bare), "exact");
    assert_eq!(head_tail_shell_output("anything", 0, &bare), "");
    assert_eq!(head_tail_shell_output(&"x".repeat(200), 5, &|_| "abcd😀efgh".to_owned()), "abcd");
}

// rust-only: what the model reads after a long command, and how many lines of it.
#[test]
fn a_long_command_keeps_forty_lines_of_the_start_and_a_hundred_and_sixty_of_the_end() {
    let folder = Folder::new();
    let command = json!({"command": "seq 1 9000; echo LAST; exit 3", "description": "Counts"});
    let text = folder.call("run_command", command).unwrap_err();
    let (head, tail) = text.split_once("\n[Output truncated: ").unwrap();
    assert!(head.starts_with("Command exited with error (code 3).\n1\n2\n"), "{head}");
    assert_eq!(head.lines().count(), 40);
    let (notice, tail) = tail.split_once("\n").unwrap();
    assert!(notice.ends_with("characters omitted from the middle; no retained output available.]"), "{notice}");
    assert_eq!(tail.lines().count(), 160);
    assert!(tail.ends_with("9000\nLAST"), "{tail}");
}
