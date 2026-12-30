//! port-of: main/services/coding-tools.test.ts
//!
//! Search reach and line ranges (origin/main #1244), for the parent and the subagent tools.
//! The titles are the ones in main's `main/services/coding-tools.test.ts`; that file is older on
//! this branch, so they are not `/// ts:` lines yet.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_approvals::coordinator::AbortSignal;
use aiden_core::{Clock, SystemClock};
use aiden_json::{Value, json};
use aiden_tools::coding::literals::{LiteralPrefilter, required_literals};
use aiden_tools::coding::{CodingToolsOptions, WorkspaceObserver, build_coding_tools};
use aiden_tools::foreground::{ForegroundReadOperations, SearchSlots};
use aiden_tools::seam::{ToolCall, ToolError, ToolSpec};
use aiden_tools::subagent_coding::{SubagentCodingObserver, SubagentToolName, build_subagent_coding_tools};
use tempfile::TempDir;

const READ_AND_GREP: &[SubagentToolName] = &[SubagentToolName::ReadFile, SubagentToolName::Grep];
/// A backreference makes Rust's engine backtrack; it answers TS's `^(a+)+$` in linear time.
const CATASTROPHIC: &str = "^((a+)\\2)+$";

/// Search bounds small enough for a test to reach.
pub(crate) fn scan_limits() -> WorkspaceObserver {
    WorkspaceObserver { max_search_entries: Some(10_000), max_grep_bytes: Some(10 * 1024 * 1024), ..Default::default() }
}

fn temp_root() -> (TempDir, PathBuf) {
    let dir = TempDir::new().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    (dir, root)
}

fn parent(root: &Path, observer: WorkspaceObserver) -> Vec<ToolSpec> {
    let mut options = CodingToolsOptions::new(Vec::new(), Arc::new(SystemClock::new()));
    options.observer = observer;
    // Its own capacity: a search another test holds up must not refuse this one.
    options.reads.pool = Some(ForegroundReadOperations::default());
    options.search_slots = Some(Arc::new(SearchSlots::default()));
    build_coding_tools(root, options)
}

fn subagent(root: &Path) -> Vec<ToolSpec> {
    build_subagent_coding_tools(
        root,
        READ_AND_GREP,
        SubagentCodingObserver::default(),
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap()
}

fn both(root: &Path) -> [Vec<ToolSpec>; 2] {
    [parent(root, WorkspaceObserver::default()), subagent(root)]
}

fn call(tools: &[ToolSpec], name: &str, args: Value) -> Result<String, ToolError> {
    let tool = tools.iter().find(|tool| tool.name == name).unwrap();
    tool.call(&ToolCall::new("call", args), None).map(|result| result.first_text().unwrap_or_default().to_owned())
}

/// main: required literals are only claimed when every match must contain one
#[test]
fn required_literals_are_only_claimed_when_every_match_must_contain_one() {
    let cases: &[(&str, &[&str])] = &[
        ("truncateMiddle", &["truncateMiddle"]),
        ("\\bfoo\\b.*barbaz", &["barbaz"]),
        ("export (async )?function (run|stop)Prepass", &["function "]),
        ("(alpha|beta)+Z", &["alpha", "beta"]),
        ("readChat|write(?:Chat|Note)", &["readChat", "write"]),
        ("colou?r", &["colo"]),
        ("ab*", &["a"]),
        ("abc{2,3}", &["ab"]),
        ("import \\{ a \\}", &["import { a }"]),
        ("(?<=foo)bar", &["bar"]),
        ("ab+?c", &["ab"]),
    ];
    for (pattern, expected) in cases {
        let expected: Vec<String> = expected.iter().map(|literal| (*literal).to_owned()).collect();
        assert_eq!(required_literals(pattern), Some(expected), "{pattern}");
    }
    let unclear = [
        "x*",
        "(?!foo)",
        "(needle)?",
        "(needle){0}",
        "foo|",
        "\\w+",
        "(?i)foo",
        "\\x41bc",
        "\\u0041bc",
        "\\Qa.b\\E",
        "(a)\\1bcd",
        "[]a]bcd",
        "[^]a]bcd",
        "[[:alpha:]]bcd",
        "foo)",
        "foo\\",
        // Rust reads these differently from JavaScript and RE2.
        "\\b{start}",
        "[a[b]c]",
        "a+{0}",
        "(ab)+*",
        "\\<",
    ];
    for pattern in unclear {
        assert_eq!(required_literals(pattern), None, "{pattern}");
    }
}

/// main: the literal prefilter never drops a line either search dialect matches
#[test]
fn the_literal_prefilter_never_drops_a_line_either_search_dialect_matches() {
    // Deterministic pseudo-random patterns over a tiny alphabet, so matches are common.
    struct Random(u32);
    impl Random {
        fn next(&mut self, limit: usize) -> usize {
            self.0 = self.0.wrapping_mul(1_103_515_245).wrapping_add(12_345) & 0x7fff_ffff;
            (self.0 >> 8) as usize % limit
        }
        fn pick(&mut self, items: &[&'static str]) -> &'static str {
            items[self.next(items.len())]
        }
        fn pattern(&mut self, depth: usize) -> String {
            const ATOMS: &[&str] = &[
                "a", "b", "c", "é", ".", "[ab]", "[^c]", "\\w", "\\b", "\\.", "^", "$", "{", " ", "\\<", "\\>",
                "[a[b]]",
            ];
            const REPEATS: &[&str] =
                &["", "", "", "*", "+", "?", "{0,2}", "{2}", "+?", "*?", "+*", "+{0}", "++", "{2}?"];
            const GROUPS: &[&str] = &["(", "(?:", "(?=", "(?!", "(?<=", "(?<n>", "(?i:"];
            let mut out = String::new();
            for _ in 0..=self.next(4) {
                if depth > 0 && self.next(4) == 0 {
                    let (open, inner, repeat) = (self.pick(GROUPS), self.pattern(depth - 1), self.pick(REPEATS));
                    out.push_str(&format!("{open}{inner}){repeat}"));
                } else {
                    let atom = self.pick(ATOMS);
                    out.push_str(atom);
                    if !matches!(atom, "^" | "$" | "\\b" | "{" | "\\<" | "\\>") {
                        out.push_str(self.pick(REPEATS));
                    }
                }
            }
            if self.next(5) == 0 {
                out.push('|');
                out.push_str(&self.pattern(0));
            }
            out
        }
    }
    let mut random = Random(20_261_222);
    let (mut matched, mut filtered) = (0, 0);
    for _ in 0..4_000 {
        let pattern = random.pattern(2);
        let parent = fancy_regex::Regex::new(&pattern).ok();
        let child = regex::Regex::new(&pattern).ok();
        let prefilter = LiteralPrefilter::new(&pattern);
        for _ in 0..6 {
            let length = random.next(8);
            let line: String = (0..length).map(|_| random.pick(&["a", "b", "c", "é", ".", "{", " "])).collect();
            let kept = prefilter.may_match(line.as_bytes());
            filtered += usize::from(!kept);
            let matches = [
                parent.as_ref().is_some_and(|re| re.is_match(&line).unwrap_or(false)),
                child.as_ref().is_some_and(|re| re.is_match(&line)),
            ];
            for _ in matches.into_iter().filter(|matches| *matches) {
                matched += 1;
                assert!(kept, "{pattern} matches {line:?} but was filtered out");
            }
        }
    }
    assert!(matched > 1_000 && filtered > 1_000, "{matched} matched, {filtered} filtered");
}

/// main: grep reaches matches behind many megabytes and inside files over 512 KB
#[test]
fn grep_reaches_matches_behind_many_megabytes_and_inside_files_over_512_kb() {
    let (_dir, root) = temp_root();
    let filler = format!("{}\n", "x".repeat(99)).repeat(10_000);
    for index in 0..14 {
        fs::write(root.join(format!("a-{index:02}.txt")), &filler).unwrap();
    }
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/z.ts"), format!("{filler}const needle = 1;\n")).unwrap();
    for tools in both(&root) {
        for pattern in ["needle", "[n]eedl[e]"] {
            let text = call(&tools, "grep", json!({"pattern": pattern})).unwrap();
            assert_eq!(text, "src/z.ts:10001: const needle = 1;", "{pattern}");
        }
    }
}

/// main: a grep that stops early keeps its matches and names what it did not finish
#[test]
fn a_grep_that_stops_early_keeps_its_matches_and_names_what_it_did_not_finish() {
    let (_dir, root) = temp_root();
    for folder in ["early", "middle", "zeta"] {
        fs::create_dir(root.join(folder)).unwrap();
    }
    fs::write(root.join("early/a.txt"), "aa\n").unwrap();
    fs::write(root.join("middle/slow.txt"), format!("{}!\n", "a".repeat(20_000))).unwrap();
    fs::write(root.join("zeta/b.txt"), "aa\n").unwrap();
    assert_eq!(
        call(&parent(&root, WorkspaceObserver::default()), "grep", json!({"pattern": CATASTROPHIC})).unwrap(),
        "early/a.txt:1: aa\n… [search stopped after 4500 ms]\n… [not fully searched: middle/, zeta/; set path to search one]"
    );
    let capped = WorkspaceObserver { max_search_entries: Some(5), ..Default::default() };
    assert_eq!(
        call(&parent(&root, capped), "grep", json!({"pattern": "absent"})).unwrap(),
        "[no matches in the part searched]\n… [scan stopped after 5 entries]\n… [not fully searched: zeta/; set path to search one]"
    );
    let observer = SubagentCodingObserver { max_search_entries: Some(5), ..Default::default() };
    let tools = build_subagent_coding_tools(
        &root,
        &[SubagentToolName::Grep],
        observer,
        aiden_tools::foreground::ReadScope::default(),
    )
    .unwrap();
    assert_eq!(
        call(&tools, "grep", json!({"pattern": "aa$"})).unwrap(),
        "early/a.txt:1: aa\n… [truncated after 5 entries]\n… [not fully searched: zeta/; set path to search one]"
    );
}

/// rust-only: a folder that was only partly listed is named itself, never the entries that came first
#[test]
fn a_grep_names_a_partly_listed_folder_and_not_what_it_listed() {
    let (_dir, root) = temp_root();
    for folder in ["zeta/x", "zeta/y", "zeta/z"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    let grep = |max_search_entries: usize| {
        let max_search_entries = Some(max_search_entries);
        let observer = SubagentCodingObserver { max_search_entries, ..Default::default() };
        let tools = build_subagent_coding_tools(
            &root,
            &[SubagentToolName::Grep],
            observer,
            aiden_tools::foreground::ReadScope::default(),
        )
        .unwrap();
        let ran = parent(&root, WorkspaceObserver { max_search_entries, ..Default::default() });
        [ran, tools].map(|tools| call(&tools, "grep", json!({"pattern": "absent"})).unwrap())
    };
    for (text, stopped) in grep(3).iter().zip(["scan stopped", "truncated"]) {
        let named = "… [not fully searched: zeta/; set path to search one]";
        assert_eq!(*text, format!("[no matches in the part searched]\n… [{stopped} after 3 entries]\n{named}"));
    }
    // The folder the search began in would not narrow the next one.
    fs::create_dir(root.join("alpha")).unwrap();
    for (text, stopped) in grep(1).iter().zip(["scan stopped", "truncated"]) {
        let named = "… [set path to a subdirectory to search the rest]";
        assert_eq!(*text, format!("[no matches in the part searched]\n… [{stopped} after 1 entries]\n{named}"));
    }
}

/// rust-only: with its bytes spent a grep stops at the next path, whatever that path is
#[test]
fn a_grep_that_read_all_it_may_looks_at_nothing_more() {
    let (_dir, root) = temp_root();
    fs::write(root.join("a.txt"), "123456789").unwrap();
    fs::write(root.join("b.txt"), vec![b'x'; 3 * 1024 * 1024]).unwrap();
    let observer = WorkspaceObserver { max_grep_bytes: Some(10), ..Default::default() };
    assert_eq!(
        call(&parent(&root, observer), "grep", json!({"pattern": "absent"})).unwrap(),
        "[no matches in the part searched]\n… [scan stopped after 10 bytes]\n… [not fully searched: b.txt; set path to search one]"
    );
}

/// main: a grep cut off inside a folder keeps the hits it already had there
#[test]
fn a_grep_cut_off_inside_a_folder_keeps_the_hits_it_already_had_there() {
    let (_dir, root) = temp_root();
    fs::write(root.join("a.txt"), "aa\n").unwrap();
    fs::write(root.join("slow.txt"), format!("{}!\n", "a".repeat(20_000))).unwrap();
    fs::create_dir(root.join("zeta")).unwrap();
    fs::write(root.join("zeta/b.txt"), "aa\n").unwrap();
    assert_eq!(
        call(&parent(&root, WorkspaceObserver::default()), "grep", json!({"pattern": CATASTROPHIC})).unwrap(),
        "a.txt:1: aa\n… [search stopped after 4500 ms]\n… [not fully searched: slow.txt, zeta/; set path to search one]"
    );
}

/// A filesystem call that never returns must not cost the hits found before it.
#[test]
fn a_grep_stuck_in_one_filesystem_call_still_answers_with_what_it_found() {
    let (_dir, root) = temp_root();
    fs::write(root.join("a.txt"), "needle\n").unwrap();
    fs::write(root.join("stuck.txt"), "needle\n").unwrap();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let observer = WorkspaceObserver {
        before_entry_access: Some(Arc::new(move |path: &Path| {
            if path.ends_with("stuck.txt") {
                held.lock().unwrap().recv().ok();
            }
        })),
        ..Default::default()
    };
    assert_eq!(
        call(&parent(&root, observer), "grep", json!({"pattern": "needle"})).unwrap(),
        "a.txt:1: needle\n… [search stopped after 4500 ms]\n… [not fully searched: stuck.txt; set path to search one]"
    );
    drop(release);
}

/// main: grep takes one file as its path and does not report a line after the final newline
#[test]
fn grep_takes_one_file_as_its_path_and_does_not_report_a_line_after_the_final_newline() {
    let (_dir, root) = temp_root();
    fs::write(root.join("a.txt"), "one\n\nneedle\n").unwrap();
    fs::write(root.join("b.txt"), "needle\n").unwrap();
    fs::write(root.join("credentials.json"), "needle\n").unwrap();
    for tools in both(&root) {
        assert_eq!(call(&tools, "grep", json!({"pattern": "needle", "path": "a.txt"})).unwrap(), "a.txt:3: needle");
        assert_eq!(call(&tools, "grep", json!({"pattern": "^$", "path": "a.txt"})).unwrap(), "a.txt:2: ");
    }
    let refused = call(&subagent(&root), "grep", json!({"pattern": "needle", "path": "credentials.json"}));
    assert!(refused.unwrap_err().message.contains("credential files is disabled"));
}

/// main: subagent grep can be cancelled while it is matching
#[test]
fn subagent_grep_can_be_cancelled_while_it_is_matching() {
    let (_dir, root) = temp_root();
    for index in 0..40 {
        fs::write(root.join(format!("dense-{index}.txt")), "ab\n".repeat(690_000)).unwrap();
    }
    let signal = AbortSignal::new();
    let aborter = signal.clone();
    let clock = SystemClock::new();
    let tools = subagent(&root);
    let grep = tools.iter().find(|tool| tool.name == "grep").unwrap();
    let cancel = std::thread::spawn(move || {
        std::thread::park_timeout(std::time::Duration::from_millis(50));
        aborter.abort();
    });
    let error = grep.call(&ToolCall::new("call", json!({"pattern": "\\d"})), Some(&signal)).unwrap_err();
    assert!(error.aborted, "{}", error.message);
    assert!(clock.monotonic().as_millis() < 2_000);
    cancel.join().unwrap();
}

/// main: read_file returns numbered line ranges and says how to continue
#[test]
fn read_file_returns_numbered_line_ranges_and_says_how_to_continue() {
    let (_dir, root) = temp_root();
    fs::write(root.join("small.txt"), "one\ntwo\nthree\nfour\n").unwrap();
    fs::write(root.join("bare.txt"), "one\r\ntwo").unwrap();
    fs::write(root.join("empty.txt"), "").unwrap();
    let lines: Vec<String> = (1..=30_000).map(|line| format!("line {line} é")).collect();
    fs::write(root.join("large.txt"), format!("{}\n", lines.join("\n"))).unwrap();
    fs::write(root.join("wide.txt"), format!("{}\nafter\n", "é".repeat(150_000))).unwrap();
    for tools in both(&root) {
        let read = |args: Value| call(&tools, "read_file", args);
        assert_eq!(
            read(json!({"path": "small.txt", "offset": 2, "limit": 2})).unwrap(),
            "2\ttwo\n3\tthree\n… [lines 2-3 of 4; continue with offset=4]"
        );
        assert_eq!(read(json!({"path": "small.txt", "offset": 4})).unwrap(), "4\tfour");
        assert_eq!(read(json!({"path": "small.txt", "limit": 99})).unwrap(), "1\tone\n2\ttwo\n3\tthree\n4\tfour");
        assert_eq!(read(json!({"path": "bare.txt", "offset": 1})).unwrap(), "1\tone\r\n2\ttwo");
        assert_eq!(read(json!({"path": "empty.txt", "offset": 1})).unwrap(), "[empty file]");
        let past = read(json!({"path": "small.txt", "offset": 5})).unwrap_err();
        assert_eq!(past.message, "offset 5 is past the end of the file, which has 4 lines.");
        assert!(read(json!({"path": "small.txt", "offset": 0})).is_err());

        // Following the notes from a whole-file read reproduces the entire file.
        let mut collected: Vec<String> = Vec::new();
        let mut text = read(json!({"path": "large.txt"})).unwrap();
        let mut numbered = false;
        loop {
            assert!(text.len() <= 200_200, "{}", text.len());
            let (body, note) = text.rsplit_once('\n').unwrap();
            let next = note.split_once("continue with offset=").map(|(_, rest)| rest.trim_end_matches(']'));
            let body = if next.is_some() { body } else { text.as_str() };
            collected.extend(body.split('\n').map(|line| {
                let text = if numbered { line.split_once('\t').unwrap().1 } else { line };
                text.to_owned()
            }));
            let Some(offset) = next.map(|offset| offset.parse::<usize>().unwrap()) else { break };
            assert_eq!(offset, collected.len() + 1);
            text = read(json!({"path": "large.txt", "offset": offset})).unwrap();
            numbered = true;
        }
        assert_eq!(collected, lines);

        let wide = read(json!({"path": "wide.txt", "offset": 1})).unwrap();
        let (line, note) = wide.split_once('\n').unwrap();
        assert!(line.strip_prefix("1\t").unwrap().chars().all(|c| c == 'é'));
        assert_eq!(note, "… [line 1 is cut short; lines 1-1 of 2; continue with offset=2]");
        assert_eq!(read(json!({"path": "wide.txt", "offset": 2})).unwrap(), "2\tafter");
    }
}

/// main: a line range cannot step around the private key check for subagents
#[test]
fn a_line_range_cannot_step_around_the_private_key_check_for_subagents() {
    let (_dir, root) = temp_root();
    let marker = ["PRIVATE", "KEY"].join(" ");
    let key = format!("-----BEGIN OPENSSH {marker}-----\nKEY_BODY\n-----END OPENSSH {marker}-----\nafter\n");
    fs::write(root.join("notes.txt"), key).unwrap();
    for offset in [2, 4] {
        let error = call(&subagent(&root), "read_file", json!({"path": "notes.txt", "offset": offset, "limit": 1}));
        assert!(error.unwrap_err().message.contains("credential files is disabled"));
    }
    let hits = call(&subagent(&root), "grep", json!({"pattern": "KEY_BODY"})).unwrap();
    assert!(hits.starts_with("[no matches]\n… [search incomplete:"), "{hits}");
}

/// main: edit_file explains a failed match that includes read_file line numbers
#[test]
fn edit_file_explains_a_failed_match_that_includes_read_file_line_numbers() {
    let (_dir, root) = temp_root();
    fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
    let tools = parent(&root, WorkspaceObserver::default());
    let attempt = |old: &str| {
        call(&tools, "edit_file", json!({"path": "a.txt", "old_string": old, "new_string": "x"})).unwrap_err().message
    };
    assert_eq!(attempt("1\tone\n2\ttwo"), "old_string not found in a.txt. Leave out the line numbers read_file adds.");
    assert_eq!(attempt("missing"), "old_string not found in a.txt.");
}

/// rust-only: a cancellation while the operation runs always wins over its result, as in main, where
/// the abort listener settles the caller at once (foreground-read-scope.ts:40-63)
#[test]
fn a_read_cancelled_while_it_runs_never_returns_its_result() {
    for round in 0..500 {
        // Its own pool: the caller can settle before the ended thread gives its slot back.
        let pool = ForegroundReadOperations::new(1);
        let signal = AbortSignal::new();
        let caller = signal.clone();
        let outcome = pool.run(
            Some(&signal),
            None,
            move |run| {
                caller.abort();
                assert!(run.aborted(), "the operation sees the cancellation at once");
                Ok(round)
            },
            || Ok(-1),
        );
        assert!(outcome.expect_err("cancelled").aborted, "round {round}");
        assert_eq!(signal.listener_count(), 0);
    }
}
