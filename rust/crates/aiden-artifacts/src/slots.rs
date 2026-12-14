//! Where a workspace artifact action may put page data, program by program
//! (`renderer/shared/workspace-artifact-slots.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

/// `SlotRule`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotRule {
    /// Any text (no leading `-` unless `dash`).
    Text,
    /// Whole number (`^\d+$`).
    Number,
    /// Git branch or tag ref.
    Ref,
    /// Git revision.
    Rev,
    /// Workspace-relative path.
    Path,
    /// GitHub number or branch-like name.
    Target,
}

impl SlotRule {
    fn describe(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Number => "a whole number",
            Self::Ref => "a branch or tag name",
            Self::Rev => "a revision",
            Self::Path => "a file in the workspace",
            Self::Target => "a number, branch or name",
        }
    }
}

/// `Slot`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    /// Value validation rule.
    pub rule: SlotRule,
    /// A value may start with `-`.
    pub dash: bool,
    /// Remote ref (`refs/…` refused).
    pub remote: bool,
    /// File joined after `REV:` in git.
    pub blob: bool,
    /// Revision that git would fall back to reading as files without `--`.
    pub ref_only: bool,
    /// `ref_only` revision that may also name a file in the workspace.
    pub file_too: bool,
    /// GitHub search query (`repo:`/`org:`/`user:`/`owner:` refused).
    pub search: bool,
    /// Stash name (`stash@{n}` or `n`).
    pub stash: bool,
}

impl Slot {
    const fn of(rule: SlotRule) -> Self {
        Self {
            rule,
            dash: false,
            remote: false,
            blob: false,
            ref_only: false,
            file_too: false,
            search: false,
            stash: false,
        }
    }

    fn describe(self) -> String {
        if self.stash {
            return "a stash name (stash@{n} or n) or a branch or tag name".to_owned();
        }
        if self.dash {
            format!("{}, which may start with -", self.rule.describe())
        } else {
            self.rule.describe().to_owned()
        }
    }
}

const T: Slot = Slot::of(SlotRule::Text);
const TD: Slot = Slot { dash: true, ..Slot::of(SlotRule::Text) };
const SEARCH: Slot = Slot { dash: true, search: true, ..Slot::of(SlotRule::Text) };
const N: Slot = Slot::of(SlotRule::Number);
const R: Slot = Slot::of(SlotRule::Ref);
const RR: Slot = Slot { remote: true, ..Slot::of(SlotRule::Ref) };
const STASH: Slot = Slot { stash: true, ..Slot::of(SlotRule::Ref) };
const V: Slot = Slot::of(SlotRule::Rev);
const VO: Slot = Slot { ref_only: true, ..Slot::of(SlotRule::Rev) };
const VF: Slot = Slot { ref_only: true, file_too: true, ..Slot::of(SlotRule::Rev) };
const P: Slot = Slot::of(SlotRule::Path);
const G: Slot = Slot::of(SlotRule::Target);

const READS_ANY_FILE: &str = "which reads a file from anywhere";
const WRITES_FILE: &str = "which names a file to write";
const RUNS_PROGRAM: &str = "which names a program to run";

#[derive(Debug, Clone)]
enum ValueEntry {
    Slot(Slot),
    Reason(&'static str),
    None,
}

#[derive(Debug, Clone, Copy)]
enum OperandKind {
    None,
    Always(Slot),
    Search,
    Uniq,
    Test,
    LogLike,
    Remote(&'static str),
    GitBranch,
    GitCheckout,
    GitPush,
    GitReset,
    GitTag,
    GitStashSub(&'static str),
    GitWorktreeAdd,
    GhOne,
    GhNone,
    GhRepository,
}

/// Specification for one command's options and operand slots.
#[derive(Debug, Clone)]
pub struct SlotSpec {
    /// Display name in refusals (`"git commit"`, `"gh pr list"`, `"grep"`).
    pub name: String,
    flags: String,
    long: Vec<&'static str>,
    values: Vec<(&'static str, ValueEntry)>,
    joined: Vec<(&'static str, &'static str)>,
    scores: &'static str,
    digits: bool,
    plain: bool,
    gh: bool,
    operand: OperandKind,
    operand_forms: Option<String>,
    verbs: Vec<(&'static str, SlotSpec)>,
    implicit_verb: Option<&'static str>,
    options_before_files: bool,
}

impl SlotSpec {
    fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            flags: String::new(),
            long: Vec::new(),
            values: Vec::new(),
            joined: Vec::new(),
            scores: "",
            digits: false,
            plain: false,
            gh: false,
            operand: OperandKind::None,
            operand_forms: None,
            verbs: Vec::new(),
            implicit_verb: None,
            options_before_files: false,
        }
    }

    fn eval_operand<'a>(
        &self,
        index: usize,
        after_dashes: bool,
        has: &dyn Fn(&[&str]) -> bool,
        near: &dyn Fn(isize) -> Option<&'a str>,
    ) -> Result<Slot, String> {
        match self.operand {
            OperandKind::None => Err(format!("as an argument to {}", self.name)),
            OperandKind::Always(slot) => Ok(slot),
            OperandKind::Search => Ok(if index > 0 || has(&["-e", "-f"]) { P } else { T }),
            OperandKind::Uniq => {
                if index == 0 {
                    Ok(P)
                } else {
                    Err("as the file uniq writes".to_owned())
                }
            }
            OperandKind::Test => {
                let prev = near(-1).unwrap_or("");
                let next = near(1).unwrap_or("");
                if TEST_FILE_OPERATORS.contains(&prev)
                    || TEST_FILE_PAIRS.contains(&prev)
                    || TEST_FILE_PAIRS.contains(&next)
                {
                    Ok(P)
                } else {
                    Ok(T)
                }
            }
            OperandKind::LogLike => Ok(if after_dashes { P } else { VF }),
            OperandKind::Remote(sub) => {
                if has(&["--multiple", "--all"]) {
                    Err(format!(
                        "as an operand of git {sub} with --multiple or --all, where every operand is a remote to connect to"
                    ))
                } else if index == 0 {
                    Err(format!("as the remote git {sub} connects to (write it literally, such as origin)"))
                } else {
                    Ok(RR)
                }
            }
            OperandKind::GitBranch => {
                if has(&["-l", "--list", "--merged", "--no-merged", "--contains", "--no-contains"])
                    && !has(BRANCH_CHANGES)
                {
                    Ok(T)
                } else if has(&["-v", "--verbose"]) && !has(BRANCH_CHANGES) {
                    Err("as a name after -v without --list, where git branch creates that branch (add --list to filter the listing by a pattern, or drop -v to create a branch)".to_owned())
                } else {
                    Ok(R)
                }
            }
            OperandKind::GitCheckout => Ok(if index == 0 && !after_dashes { VO } else { P }),
            OperandKind::GitPush => {
                if index == 0 {
                    Err("as the remote git push connects to (write it literally, such as origin)".to_owned())
                } else {
                    Ok(RR)
                }
            }
            OperandKind::GitReset => Ok(if index == 0 && !after_dashes { VF } else { P }),
            OperandKind::GitTag => {
                if has(&["-l", "--list", "-n", "--merged", "--no-merged", "--contains", "--no-contains"])
                    && !has(TAG_CHANGES)
                {
                    Ok(T)
                } else if index == 1 && !has(&["-d", "--delete"]) {
                    Ok(VO)
                } else {
                    Ok(R)
                }
            }
            OperandKind::GitStashSub(verb) => {
                if index == 0 {
                    Ok(STASH)
                } else {
                    Err(format!("as a second argument to git stash {verb}"))
                }
            }
            OperandKind::GitWorktreeAdd => {
                Err("as the path or commit git worktree add uses (write it literally; a {{param}} may follow -b or -B)"
                    .to_owned())
            }
            OperandKind::GhOne => {
                if index == 0 {
                    Ok(G)
                } else {
                    Err(format!("as a second argument to {}", self.name))
                }
            }
            OperandKind::GhNone => Err(format!("as an argument to {}, which takes none", self.name)),
            OperandKind::GhRepository => Err(format!(
                "as the repository or owner {} reads, which could name any repository or organisation (write it literally, or leave it out for this repository)",
                self.name
            )),
        }
    }
}

const TEST_FILE_OPERATORS: &[&str] =
    &["-e", "-f", "-d", "-r", "-w", "-x", "-s", "-L", "-h", "-b", "-c", "-p", "-S", "-g", "-u", "-k", "-O", "-G", "-N"];
const TEST_FILE_PAIRS: &[&str] = &["-nt", "-ot", "-ef"];

const BRANCH_CHANGES: &[&str] = &[
    "-d",
    "-D",
    "-m",
    "-M",
    "-c",
    "-C",
    "-f",
    "-t",
    "-u",
    "--delete",
    "--move",
    "--copy",
    "--force",
    "--track",
    "--no-track",
    "--set-upstream-to",
    "--unset-upstream",
];
const TAG_CHANGES: &[&str] =
    &["-a", "-d", "-f", "-m", "-F", "-u", "--annotate", "--delete", "--force", "--message", "--file", "--local-user"];

const RENAME_LONG: &[&str] = &["find-renames", "find-copies", "find-copies-harder", "break-rewrites"];
const RENAME_SCORES: &str = "MCB";

static SIMILARITY_SCORE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d*(?:\.\d*)?%?$").unwrap_or_else(|_| unreachable!()));
static BREAK_SCORE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d*(?:\.\d*)?%?(?:/\d*(?:\.\d*)?%?)?$").unwrap_or_else(|_| unreachable!()));
static NEGATIVE_DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-\d+$").unwrap_or_else(|_| unreachable!()));
static JQ_VARIABLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").unwrap_or_else(|_| unreachable!()));

fn long_score_check(name: &str) -> Option<Option<&'static Regex>> {
    match name {
        "--find-renames" | "--find-copies" => Some(Some(&SIMILARITY_SCORE)),
        "--break-rewrites" => Some(Some(&BREAK_SCORE)),
        "--find-copies-harder" => Some(None),
        _ => None,
    }
}

fn plain(name: &str) -> SlotSpec {
    let mut s = SlotSpec::new(name);
    s.plain = true;
    s.operand = OperandKind::Always(T);
    s.operand_forms = Some("text".to_owned());
    s
}

fn log_like(name: &str) -> SlotSpec {
    let mut long = vec![
        "oneline",
        "graph",
        "all",
        "decorate",
        "no-decorate",
        "stat",
        "shortstat",
        "numstat",
        "name-only",
        "name-status",
        "patch",
        "no-patch",
        "no-merges",
        "merges",
        "first-parent",
        "reverse",
        "follow",
        "abbrev-commit",
        "date-order",
        "topo-order",
        "author-date-order",
        "no-color",
        "raw",
        "full-history",
        "left-right",
        "cherry-pick",
        "cherry-mark",
        "regexp-ignore-case",
        "all-match",
        "invert-grep",
        "fixed-strings",
        "extended-regexp",
        "basic-regexp",
        "perl-regexp",
        "source",
        "tags",
        "branches",
        "remotes",
        "summary",
        "color",
    ];
    long.extend_from_slice(RENAME_LONG);
    let mut s = SlotSpec::new(name);
    s.flags = "pcmsuziEFP".to_owned();
    s.scores = RENAME_SCORES;
    s.long = long;
    s.values = vec![
        ("-n --max-count", ValueEntry::Slot(N)),
        ("--skip", ValueEntry::Slot(N)),
        ("--author", ValueEntry::Slot(T)),
        ("--committer", ValueEntry::Slot(T)),
        ("--grep", ValueEntry::Slot(T)),
        ("--since", ValueEntry::Slot(T)),
        ("--after", ValueEntry::Slot(T)),
        ("--until", ValueEntry::Slot(T)),
        ("--before", ValueEntry::Slot(T)),
        ("-S", ValueEntry::Slot(T)),
        ("-G", ValueEntry::Slot(T)),
        ("-L", ValueEntry::None),
        ("-O", ValueEntry::Reason(READS_ANY_FILE)),
        ("--format", ValueEntry::None),
        ("--pretty", ValueEntry::None),
        ("--date", ValueEntry::None),
        ("-U --unified", ValueEntry::None),
    ];
    s.joined = vec![
        ("--format", "a fixed --format=%h"),
        ("--pretty", "a fixed --pretty=oneline"),
        ("-U --unified", "a fixed -U5 or --unified=5"),
    ];
    s.digits = true;
    s.operand = OperandKind::LogLike;
    s.operand_forms = Some("revisions or files in the workspace, and files in the workspace after --".to_owned());
    s.options_before_files = true;
    s
}

fn fetch_values() -> Vec<(&'static str, ValueEntry)> {
    vec![
        ("--depth", ValueEntry::Slot(N)),
        ("--deepen", ValueEntry::Slot(N)),
        ("-j --jobs", ValueEntry::Slot(N)),
        ("--refmap", ValueEntry::Reason("which maps fetched refs onto local ones")),
        ("-o --server-option", ValueEntry::None),
        ("--shallow-since", ValueEntry::None),
        ("--shallow-exclude", ValueEntry::None),
        ("--negotiation-tip", ValueEntry::None),
        ("--filter", ValueEntry::None),
        ("--upload-pack", ValueEntry::Reason(RUNS_PROGRAM)),
    ]
}

fn reach_filters() -> Vec<(&'static str, ValueEntry)> {
    vec![
        ("--merged", ValueEntry::Slot(R)),
        ("--no-merged", ValueEntry::Slot(R)),
        ("--contains", ValueEntry::Slot(R)),
        ("--no-contains", ValueEntry::Slot(R)),
    ]
}

fn pick_values() -> Vec<(&'static str, ValueEntry)> {
    vec![
        ("-m --mainline", ValueEntry::Slot(N)),
        ("-X --strategy-option", ValueEntry::Reason(RUNS_PROGRAM)),
        ("--strategy", ValueEntry::Reason(RUNS_PROGRAM)),
    ]
}

static PROGRAM_SPECS: LazyLock<HashMap<&'static str, SlotSpec>> = LazyLock::new(|| {
    let mut m = HashMap::new();
    let files_forms = "files in the workspace".to_owned();
    let search_forms = "the pattern as text (when no -e or -f gives it), then files in the workspace".to_owned();

    let mut ls = SlotSpec::new("ls");
    ls.flags = "1aAlhrtSRdFGipcu".to_owned();
    ls.long = vec!["all", "almost-all", "human-readable", "recursive", "reverse"];
    ls.operand = OperandKind::Always(P);
    ls.operand_forms = Some(files_forms.clone());
    m.insert("ls", ls);

    let mut cat = SlotSpec::new("cat");
    cat.flags = "nbsvetuAET".to_owned();
    cat.operand = OperandKind::Always(P);
    cat.operand_forms = Some(files_forms.clone());
    m.insert("cat", cat);

    let mut head = SlotSpec::new("head");
    head.flags = "qv".to_owned();
    head.digits = true;
    head.values = vec![("-n --lines", ValueEntry::Slot(N)), ("-c --bytes", ValueEntry::Slot(N))];
    head.operand = OperandKind::Always(P);
    head.operand_forms = Some(files_forms.clone());
    m.insert("head", head);

    let mut tail = SlotSpec::new("tail");
    tail.flags = "fFqrv".to_owned();
    tail.digits = true;
    tail.values = vec![("-n --lines", ValueEntry::Slot(N)), ("-c --bytes", ValueEntry::Slot(N))];
    tail.operand = OperandKind::Always(P);
    tail.operand_forms = Some(files_forms.clone());
    m.insert("tail", tail);

    let mut wc = SlotSpec::new("wc");
    wc.flags = "lwcmL".to_owned();
    wc.long = vec!["lines", "words", "bytes", "chars", "max-line-length"];
    wc.operand = OperandKind::Always(P);
    wc.operand_forms = Some(files_forms.clone());
    m.insert("wc", wc);

    let mut grep = SlotSpec::new("grep");
    grep.flags = "rRnicLlwvFEGqhHosxzZbUaIP".to_owned();
    grep.long = vec![
        "recursive",
        "line-number",
        "ignore-case",
        "count",
        "files-with-matches",
        "files-without-match",
        "word-regexp",
        "invert-match",
        "fixed-strings",
        "extended-regexp",
        "basic-regexp",
        "quiet",
        "silent",
        "no-filename",
        "with-filename",
        "only-matching",
        "no-messages",
        "line-regexp",
        "null",
        "text",
        "color",
        "colour",
    ];
    grep.values = vec![
        ("-e --regexp", ValueEntry::Slot(TD)),
        ("-f --file", ValueEntry::Slot(P)),
        ("-m --max-count", ValueEntry::Slot(N)),
        ("-A --after-context", ValueEntry::Slot(N)),
        ("-B --before-context", ValueEntry::Slot(N)),
        ("-C", ValueEntry::Slot(N)),
        ("--context", ValueEntry::None),
        ("--include", ValueEntry::Slot(T)),
        ("--exclude", ValueEntry::Slot(T)),
        ("--exclude-dir", ValueEntry::Slot(T)),
    ];
    grep.joined = vec![("--context", "-C {{n}}, or a fixed --context=2")];
    grep.operand = OperandKind::Search;
    grep.operand_forms = Some(search_forms.clone());
    m.insert("grep", grep);

    let mut rg = SlotSpec::new("rg");
    rg.flags = "iSsnNlcvwxFUuHhLq0pzaPbo.I".to_owned();
    rg.long = vec![
        "json",
        "hidden",
        "no-ignore",
        "files",
        "count",
        "count-matches",
        "ignore-case",
        "smart-case",
        "case-sensitive",
        "fixed-strings",
        "line-number",
        "no-line-number",
        "files-with-matches",
        "files-without-match",
        "invert-match",
        "word-regexp",
        "line-regexp",
        "follow",
        "no-heading",
        "heading",
        "vimgrep",
        "only-matching",
        "multiline",
        "text",
        "unrestricted",
        "with-filename",
        "no-filename",
        "stats",
        "quiet",
        "trim",
        "column",
        "no-messages",
        "null",
        "pcre2",
        "search-zip",
        "byte-offset",
        "no-config",
    ];
    rg.values = vec![
        ("-e --regexp", ValueEntry::Slot(TD)),
        ("-f --file", ValueEntry::Slot(P)),
        ("-g --glob", ValueEntry::Slot(T)),
        ("--iglob", ValueEntry::Slot(T)),
        ("-t --type", ValueEntry::Slot(T)),
        ("-T --type-not", ValueEntry::Slot(T)),
        ("-m --max-count", ValueEntry::Slot(N)),
        ("-A --after-context", ValueEntry::Slot(N)),
        ("-B --before-context", ValueEntry::Slot(N)),
        ("-C --context", ValueEntry::Slot(N)),
        ("-d --max-depth", ValueEntry::Slot(N)),
        ("-M --max-columns", ValueEntry::Slot(N)),
        ("--color --colour", ValueEntry::None),
        ("--sort", ValueEntry::None),
        ("--sortr", ValueEntry::None),
    ];
    rg.operand = OperandKind::Search;
    rg.operand_forms = Some(search_forms);
    m.insert("rg", rg);

    let mut sort = SlotSpec::new("sort");
    sort.flags = "bdfgiMhnRrsucCmzV".to_owned();
    sort.values = vec![
        ("-k --key", ValueEntry::Slot(T)),
        ("-t --field-separator", ValueEntry::Slot(T)),
        ("-o --output", ValueEntry::Reason(WRITES_FILE)),
        ("-T --temporary-directory", ValueEntry::Reason(WRITES_FILE)),
        ("-S --buffer-size", ValueEntry::None),
    ];
    sort.operand = OperandKind::Always(P);
    sort.operand_forms = Some(files_forms.clone());
    m.insert("sort", sort);

    let mut uniq = SlotSpec::new("uniq");
    uniq.flags = "cdiu".to_owned();
    uniq.values = vec![
        ("-f --skip-fields", ValueEntry::Slot(N)),
        ("-s --skip-chars", ValueEntry::Slot(N)),
        ("-w --check-chars", ValueEntry::Slot(N)),
    ];
    uniq.operand = OperandKind::Uniq;
    uniq.operand_forms = Some("the one file it reads, in the workspace".to_owned());
    m.insert("uniq", uniq);

    let mut cut = SlotSpec::new("cut");
    cut.flags = "sn".to_owned();
    cut.long = vec!["complement", "only-delimited"];
    cut.values = vec![
        ("-f --fields", ValueEntry::Slot(T)),
        ("-b --bytes", ValueEntry::Slot(T)),
        ("-c --characters", ValueEntry::Slot(T)),
        ("-d --delimiter", ValueEntry::Slot(T)),
        ("--output-delimiter", ValueEntry::Slot(T)),
    ];
    cut.operand = OperandKind::Always(P);
    cut.operand_forms = Some(files_forms);
    m.insert("cut", cut);

    let mut tr = SlotSpec::new("tr");
    tr.flags = "cdsC".to_owned();
    tr.operand = OperandKind::Always(T);
    tr.operand_forms = Some("text".to_owned());
    m.insert("tr", tr);

    m.insert("echo", plain("echo"));
    m.insert("printf", plain("printf"));

    let mut test_cmd = SlotSpec::new("test");
    test_cmd.plain = true;
    test_cmd.operand = OperandKind::Test;
    test_cmd.operand_forms =
        Some("text, or a file in the workspace after -e, -f, -d and the other file tests".to_owned());
    m.insert("test", test_cmd);

    m.insert("true", plain("true"));
    m.insert("false", plain("false"));

    let mut date = SlotSpec::new("date");
    date.flags = "uRj".to_owned();
    date.values = vec![
        ("-d --date", ValueEntry::Slot(T)),
        ("-r --reference", ValueEntry::Reason(READS_ANY_FILE)),
        ("-f --file", ValueEntry::Reason(READS_ANY_FILE)),
    ];
    date.operand = OperandKind::Always(T);
    date.operand_forms = Some("text".to_owned());
    m.insert("date", date);

    let mut basename = SlotSpec::new("basename");
    basename.flags = "az".to_owned();
    basename.long = vec!["multiple", "zero"];
    basename.values = vec![("-s --suffix", ValueEntry::Slot(T))];
    basename.operand = OperandKind::Always(T);
    basename.operand_forms = Some("text".to_owned());
    m.insert("basename", basename);

    let mut dirname = SlotSpec::new("dirname");
    dirname.flags = "z".to_owned();
    dirname.long = vec!["zero"];
    dirname.operand = OperandKind::Always(T);
    dirname.operand_forms = Some("text".to_owned());
    m.insert("dirname", dirname);

    m
});

static GIT_SPECS: LazyLock<HashMap<&'static str, SlotSpec>> = LazyLock::new(|| {
    let mut m = HashMap::new();
    let files_forms = "files in the workspace".to_owned();

    let mut status = SlotSpec::new("git status");
    status.flags = "sbuvz".to_owned();
    status.long = vec![
        "short",
        "branch",
        "porcelain",
        "long",
        "ignored",
        "untracked-files",
        "ahead-behind",
        "no-ahead-behind",
        "renames",
        "no-renames",
        "show-stash",
    ];
    status.operand = OperandKind::Always(P);
    status.operand_forms = Some(files_forms.clone());
    m.insert("status", status);

    m.insert("log", log_like("git log"));
    m.insert("show", log_like("git show"));

    let mut diff = SlotSpec::new("git diff");
    diff.flags = "pusbwRaz".to_owned();
    diff.scores = RENAME_SCORES;
    diff.long = vec![
        "stat",
        "shortstat",
        "numstat",
        "name-only",
        "name-status",
        "cached",
        "staged",
        "patch",
        "no-patch",
        "no-color",
        "quiet",
        "exit-code",
        "ignore-all-space",
        "ignore-space-change",
        "text",
        "minimal",
        "histogram",
        "patience",
        "color",
        "word-diff",
        "merge-base",
    ];
    diff.long.extend_from_slice(RENAME_LONG);
    diff.values = vec![
        ("-O", ValueEntry::Reason(READS_ANY_FILE)),
        ("--output", ValueEntry::Reason(WRITES_FILE)),
        ("-U --unified", ValueEntry::None),
        ("--diff-filter", ValueEntry::None),
    ];
    diff.joined = vec![("-U --unified", "a fixed -U5 or --unified=5")];
    diff.operand = OperandKind::Always(P);
    diff.operand_forms = Some("revisions or files in the workspace".to_owned());
    m.insert("diff", diff);

    let mut branch = SlotSpec::new("git branch");
    branch.flags = "avrdDmMcClfqt".to_owned();
    branch.long = vec![
        "list",
        "all",
        "remotes",
        "verbose",
        "delete",
        "move",
        "copy",
        "force",
        "quiet",
        "show-current",
        "track",
        "no-track",
        "unset-upstream",
    ];
    branch.values = vec![("-u --set-upstream-to", ValueEntry::Slot(R))];
    branch.values.extend(reach_filters());
    branch.values.push(("--sort", ValueEntry::None));
    branch.operand = OperandKind::GitBranch;
    branch.operand_forms = Some("branch names, or a pattern (text) with --list, --merged or --contains".to_owned());
    m.insert("branch", branch);

    let mut switch = SlotSpec::new("git switch");
    switch.flags = "dfqmt".to_owned();
    switch.long =
        vec!["detach", "discard-changes", "force", "merge", "quiet", "track", "no-track", "guess", "no-guess"];
    switch.values = vec![
        ("-c --create", ValueEntry::Slot(R)),
        ("-C --force-create", ValueEntry::Slot(R)),
        ("--orphan", ValueEntry::Slot(R)),
    ];
    switch.operand = OperandKind::Always(R);
    switch.operand_forms = Some("branch or tag names".to_owned());
    m.insert("switch", switch);

    let mut checkout = SlotSpec::new("git checkout");
    checkout.flags = "qfmt".to_owned();
    checkout.long = vec!["quiet", "force", "merge", "detach", "track", "no-track", "ours", "theirs"];
    checkout.values = vec![("-b", ValueEntry::Slot(R)), ("-B", ValueEntry::Slot(R)), ("--orphan", ValueEntry::Slot(R))];
    checkout.operand = OperandKind::GitCheckout;
    checkout.operand_forms = Some("a branch or revision first, then files in the workspace".to_owned());
    m.insert("checkout", checkout);

    let mut fetch = SlotSpec::new("git fetch");
    fetch.flags = "qvpPtfanu46".to_owned();
    fetch.long = vec![
        "quiet",
        "verbose",
        "prune",
        "prune-tags",
        "tags",
        "no-tags",
        "force",
        "append",
        "all",
        "multiple",
        "dry-run",
        "atomic",
        "update-head-ok",
        "keep",
        "progress",
        "unshallow",
        "recurse-submodules",
        "no-recurse-submodules",
        "set-upstream",
        "ipv4",
        "ipv6",
        "write-fetch-head",
        "no-write-fetch-head",
    ];
    fetch.values = fetch_values();
    fetch.operand = OperandKind::Remote("fetch");
    fetch.operand_forms = Some("branch names after a literal remote (git fetch origin {{branch}})".to_owned());
    m.insert("fetch", fetch);

    let mut pull = SlotSpec::new("git pull");
    pull.flags = "qvrnf46".to_owned();
    pull.long = vec![
        "quiet",
        "verbose",
        "rebase",
        "no-rebase",
        "ff",
        "no-ff",
        "ff-only",
        "squash",
        "no-squash",
        "commit",
        "no-commit",
        "autostash",
        "no-autostash",
        "stat",
        "no-stat",
        "all",
        "prune",
        "tags",
        "no-tags",
        "force",
        "dry-run",
        "unshallow",
    ];
    pull.values = fetch_values()
        .into_iter()
        .map(|(k, v)| if k == "-j --jobs" { (k, ValueEntry::None) } else { (k, v) })
        .collect();
    pull.values.push(("-s --strategy", ValueEntry::Reason(RUNS_PROGRAM)));
    pull.values.push(("-X --strategy-option", ValueEntry::Reason(RUNS_PROGRAM)));
    pull.joined = vec![("-j --jobs", "a fixed -j4 or --jobs=4")];
    pull.operand = OperandKind::Remote("pull");
    pull.operand_forms = Some("branch names after a literal remote (git pull origin {{branch}})".to_owned());
    m.insert("pull", pull);

    let mut push = SlotSpec::new("git push");
    push.flags = "qvfnud46".to_owned();
    push.long = vec![
        "quiet",
        "verbose",
        "force",
        "force-with-lease",
        "dry-run",
        "set-upstream",
        "delete",
        "tags",
        "follow-tags",
        "no-verify",
        "atomic",
        "porcelain",
        "progress",
        "no-progress",
        "force-if-includes",
    ];
    push.values = vec![
        ("--repo", ValueEntry::Reason("which names the remote to connect to")),
        ("--receive-pack", ValueEntry::Reason(RUNS_PROGRAM)),
        ("--exec", ValueEntry::Reason(RUNS_PROGRAM)),
        ("-o --push-option", ValueEntry::None),
    ];
    push.operand = OperandKind::GitPush;
    push.operand_forms = Some("branch names after a literal remote (git push origin {{branch}})".to_owned());
    m.insert("push", push);

    let mut add = SlotSpec::new("git add");
    add.flags = "AnvfuN".to_owned();
    add.long = vec!["all", "update", "dry-run", "force", "verbose", "intent-to-add", "ignore-errors", "renormalize"];
    add.operand = OperandKind::Always(P);
    add.operand_forms = Some(files_forms.clone());
    m.insert("add", add);

    let mut restore = SlotSpec::new("git restore");
    restore.flags = "SWq".to_owned();
    restore.long = vec!["staged", "worktree", "quiet", "ours", "theirs", "merge", "ignore-unmerged"];
    restore.values = vec![("-s --source", ValueEntry::Slot(V))];
    restore.operand = OperandKind::Always(P);
    restore.operand_forms = Some(files_forms.clone());
    m.insert("restore", restore);

    let mut commit = SlotSpec::new("git commit");
    commit.flags = "aqvns".to_owned();
    commit.long = vec![
        "all",
        "amend",
        "no-edit",
        "allow-empty",
        "allow-empty-message",
        "quiet",
        "verbose",
        "no-verify",
        "signoff",
        "only",
        "include",
        "dry-run",
        "short",
        "porcelain",
        "no-status",
    ];
    commit.values = vec![
        ("-m --message", ValueEntry::Slot(TD)),
        ("-F --file", ValueEntry::Reason(READS_ANY_FILE)),
        ("-t --template", ValueEntry::Reason(READS_ANY_FILE)),
        ("-C --reuse-message", ValueEntry::None),
        ("-c --reedit-message", ValueEntry::None),
        ("--author", ValueEntry::None),
        ("--date", ValueEntry::None),
        ("--fixup", ValueEntry::None),
        ("--squash", ValueEntry::None),
        ("--trailer", ValueEntry::None),
        ("--cleanup", ValueEntry::None),
    ];
    commit.operand = OperandKind::Always(P);
    commit.operand_forms = Some(files_forms.clone());
    m.insert("commit", commit);

    let mut reset = SlotSpec::new("git reset");
    reset.flags = "q".to_owned();
    reset.long = vec!["soft", "mixed", "hard", "keep", "merge", "quiet"];
    reset.operand = OperandKind::GitReset;
    reset.operand_forms = Some("a commit first, then files in the workspace".to_owned());
    m.insert("reset", reset);

    let mut tag = SlotSpec::new("git tag");
    tag.flags = "adlfn".to_owned();
    tag.long = vec!["annotate", "delete", "list", "force"];
    tag.values = vec![
        ("-m --message", ValueEntry::Slot(TD)),
        ("-F --file", ValueEntry::Reason(READS_ANY_FILE)),
        ("-u --local-user", ValueEntry::None),
    ];
    tag.values.extend(reach_filters());
    tag.values.push(("--sort", ValueEntry::None));
    tag.operand = OperandKind::GitTag;
    tag.operand_forms = Some("a tag name, then the revision it points at; tag names with -d; or a pattern (text) with -l/--list, -n, --merged or --contains".to_owned());
    m.insert("tag", tag);

    let mut stash_push = SlotSpec::new("git stash push");
    stash_push.flags = "ukaqS".to_owned();
    stash_push.long = vec!["keep-index", "no-keep-index", "include-untracked", "all", "quiet", "staged"];
    stash_push.values =
        vec![("-m --message", ValueEntry::Slot(TD)), ("--pathspec-from-file", ValueEntry::Reason(READS_ANY_FILE))];
    stash_push.operand = OperandKind::Always(P);
    stash_push.operand_forms = Some(files_forms.clone());

    let mut stash = SlotSpec::new("git stash");
    stash.implicit_verb = Some("push");
    stash.verbs.push(("push", stash_push));
    for verb in ["show", "apply", "pop", "drop"] {
        let mut sub = SlotSpec::new(format!("git stash {verb}"));
        sub.flags = if verb == "show" { "qp" } else { "q" }.to_owned();
        sub.long = vec!["index", "quiet", "stat", "patch", "name-only", "include-untracked"];
        sub.operand = OperandKind::GitStashSub(verb);
        sub.operand_forms = Some("one stash name (stash@{n}, n, or a branch or tag name)".to_owned());
        stash.verbs.push((verb, sub));
    }
    let mut stash_branch = SlotSpec::new("git stash branch");
    stash_branch.operand = OperandKind::Always(R);
    stash_branch.operand_forms = Some("a branch name, then a stash name".to_owned());
    stash.verbs.push(("branch", stash_branch));
    stash.verbs.push(("list", SlotSpec::new("git stash list")));
    m.insert("stash", stash);

    let mut wt_add = SlotSpec::new("git worktree add");
    wt_add.flags = "fq".to_owned();
    wt_add.long = vec![
        "force",
        "detach",
        "checkout",
        "no-checkout",
        "lock",
        "quiet",
        "track",
        "no-track",
        "guess-remote",
        "orphan",
    ];
    wt_add.values = vec![("-b", ValueEntry::Slot(R)), ("-B", ValueEntry::Slot(R)), ("--reason", ValueEntry::None)];
    wt_add.operand = OperandKind::GitWorktreeAdd;

    let mut wt_remove = SlotSpec::new("git worktree remove");
    wt_remove.flags = "f".to_owned();
    wt_remove.long = vec!["force"];

    let mut worktree = SlotSpec::new("git worktree");
    worktree.verbs = vec![("list", SlotSpec::new("git worktree list")), ("add", wt_add), ("remove", wt_remove)];
    m.insert("worktree", worktree);

    let mut remote = SlotSpec::new("git remote");
    remote.flags = "v".to_owned();
    remote.long = vec!["verbose"];
    m.insert("remote", remote);

    let mut rev_parse = SlotSpec::new("git rev-parse");
    rev_parse.flags = "q".to_owned();
    rev_parse.long = vec![
        "verify",
        "quiet",
        "short",
        "abbrev-ref",
        "symbolic",
        "symbolic-full-name",
        "show-toplevel",
        "git-dir",
        "absolute-git-dir",
        "is-inside-work-tree",
        "is-bare-repository",
        "show-prefix",
        "show-cdup",
        "all",
        "branches",
        "tags",
        "remotes",
    ];
    rev_parse.operand = OperandKind::Always(T);
    rev_parse.operand_forms = Some("text".to_owned());
    m.insert("rev-parse", rev_parse);

    let mut merge = SlotSpec::new("git merge");
    merge.flags = "qvn".to_owned();
    merge.long = vec![
        "no-ff",
        "ff",
        "ff-only",
        "squash",
        "no-squash",
        "commit",
        "no-commit",
        "no-edit",
        "abort",
        "continue",
        "quit",
        "quiet",
        "verbose",
        "stat",
        "no-stat",
        "autostash",
        "no-autostash",
        "allow-unrelated-histories",
        "no-verify",
    ];
    merge.values = vec![
        ("-m --message", ValueEntry::Slot(TD)),
        ("-s --strategy", ValueEntry::Reason(RUNS_PROGRAM)),
        ("-X --strategy-option", ValueEntry::Reason(RUNS_PROGRAM)),
        ("-F --file", ValueEntry::Reason(READS_ANY_FILE)),
    ];
    merge.operand = OperandKind::Always(R);
    merge.operand_forms = Some("branch or tag names".to_owned());
    m.insert("merge", merge);

    let mut rebase = SlotSpec::new("git rebase");
    rebase.flags = "qv".to_owned();
    rebase.long = vec![
        "abort",
        "continue",
        "skip",
        "quit",
        "autostash",
        "no-autostash",
        "quiet",
        "verbose",
        "keep-empty",
        "root",
        "autosquash",
        "no-autosquash",
        "update-refs",
        "no-update-refs",
    ];
    rebase.values = vec![
        ("--onto", ValueEntry::Slot(R)),
        ("-x --exec", ValueEntry::Reason(RUNS_PROGRAM)),
        ("-s --strategy", ValueEntry::Reason(RUNS_PROGRAM)),
        ("-X --strategy-option", ValueEntry::Reason(RUNS_PROGRAM)),
    ];
    rebase.operand = OperandKind::Always(R);
    rebase.operand_forms = Some("branch or tag names".to_owned());
    m.insert("rebase", rebase);

    let mut cp = SlotSpec::new("git cherry-pick");
    cp.flags = "nsx".to_owned();
    cp.long = vec![
        "no-commit",
        "signoff",
        "abort",
        "continue",
        "skip",
        "quit",
        "ff",
        "allow-empty",
        "keep-redundant-commits",
    ];
    cp.values = pick_values();
    cp.operand = OperandKind::Always(VO);
    cp.operand_forms = Some("commits".to_owned());
    m.insert("cherry-pick", cp);

    let mut revert = SlotSpec::new("git revert");
    revert.flags = "ns".to_owned();
    revert.long = vec!["no-commit", "signoff", "abort", "continue", "skip", "quit", "no-edit"];
    revert.values = pick_values();
    revert.operand = OperandKind::Always(VO);
    revert.operand_forms = Some("commits".to_owned());
    m.insert("revert", revert);

    let mut git_grep = SlotSpec::new("git grep");
    git_grep.flags = "inwvlLcEFGPhHIoqzrapW".to_owned();
    git_grep.long = vec![
        "cached",
        "untracked",
        "ignore-case",
        "word-regexp",
        "invert-match",
        "files-with-matches",
        "files-without-match",
        "count",
        "extended-regexp",
        "fixed-strings",
        "basic-regexp",
        "perl-regexp",
        "line-number",
        "column",
        "full-name",
        "heading",
        "break",
        "show-function",
        "function-context",
        "only-matching",
        "quiet",
        "null",
        "text",
        "and",
        "or",
        "not",
        "all-match",
        "recurse-submodules",
        "exclude-standard",
        "no-exclude-standard",
        "recursive",
        "no-recursive",
    ];
    git_grep.values = vec![
        ("-e", ValueEntry::Slot(TD)),
        ("-f", ValueEntry::Slot(P)),
        ("-m --max-count", ValueEntry::Slot(N)),
        ("-A --after-context", ValueEntry::Slot(N)),
        ("-B --before-context", ValueEntry::Slot(N)),
        ("-C --context", ValueEntry::Slot(N)),
        ("--max-depth", ValueEntry::Slot(N)),
        ("--threads", ValueEntry::Slot(N)),
    ];
    git_grep.operand = OperandKind::Search;
    git_grep.operand_forms =
        Some("the pattern as text (when no -e or -f gives it), then files in the workspace".to_owned());
    m.insert("grep", git_grep);

    let mut blame = SlotSpec::new("git blame");
    blame.flags = "selwptfncbCM".to_owned();
    blame.long = vec![
        "porcelain",
        "line-porcelain",
        "incremental",
        "root",
        "show-stats",
        "show-name",
        "show-number",
        "show-email",
        "minimal",
    ];
    blame.values = vec![
        ("-L", ValueEntry::Slot(T)),
        ("--contents", ValueEntry::Reason(READS_ANY_FILE)),
        ("-S", ValueEntry::Reason(READS_ANY_FILE)),
        ("--ignore-revs-file", ValueEntry::Reason(READS_ANY_FILE)),
        ("--date", ValueEntry::None),
    ];
    blame.operand = OperandKind::Always(P);
    blame.operand_forms = Some("a revision or files in the workspace".to_owned());
    m.insert("blame", blame);

    let mut ls_files = SlotSpec::new("git ls-files");
    ls_files.flags = "cdmoisukztv".to_owned();
    ls_files.long = vec![
        "cached",
        "deleted",
        "modified",
        "others",
        "ignored",
        "stage",
        "unmerged",
        "killed",
        "directory",
        "no-empty-directory",
        "full-name",
        "error-unmatch",
        "exclude-standard",
        "eol",
        "recurse-submodules",
    ];
    ls_files.values = vec![
        ("-x --exclude", ValueEntry::Slot(T)),
        ("-X --exclude-from", ValueEntry::Reason(READS_ANY_FILE)),
        ("--exclude-per-directory", ValueEntry::Reason(READS_ANY_FILE)),
        ("--with-tree", ValueEntry::None),
        ("--format", ValueEntry::None),
    ];
    ls_files.operand = OperandKind::Always(P);
    ls_files.operand_forms = Some(files_forms);
    m.insert("ls-files", ls_files);

    m
});

fn gh_repo() -> Vec<(&'static str, ValueEntry)> {
    vec![("-R --repo", ValueEntry::Reason("which points the command at another repository"))]
}
fn gh_export() -> Vec<(&'static str, ValueEntry)> {
    vec![
        ("--json", ValueEntry::None),
        ("-q --jq", ValueEntry::Reason("which runs a jq program that can read the environment")),
        ("-t --template", ValueEntry::Reason("which runs a template that can read the environment")),
    ]
}
fn gh_body_file() -> Vec<(&'static str, ValueEntry)> {
    vec![("-F --body-file", ValueEntry::Reason("which reads a file from anywhere and posts it"))]
}
fn gh_searches() -> Vec<(&'static str, ValueEntry)> {
    vec![
        ("-S --search", ValueEntry::Slot(SEARCH)),
        ("-l --label", ValueEntry::Slot(TD)),
        ("-a --assignee", ValueEntry::Slot(TD)),
        ("-A --author", ValueEntry::Slot(TD)),
        ("-s --state", ValueEntry::Slot(T)),
        ("--app", ValueEntry::Slot(T)),
        ("-L --limit", ValueEntry::Slot(N)),
    ]
}
fn gh_comment_values() -> Vec<(&'static str, ValueEntry)> {
    let mut v = gh_repo();
    v.push(("-b --body", ValueEntry::Slot(TD)));
    v.extend(gh_body_file());
    v
}
fn gh_edit_values(extra: Vec<(&'static str, ValueEntry)>) -> Vec<(&'static str, ValueEntry)> {
    let mut v = gh_repo();
    v.push(("-t --title", ValueEntry::Slot(TD)));
    v.push(("-b --body", ValueEntry::Slot(TD)));
    v.extend(gh_body_file());
    v.extend([
        ("--add-label", ValueEntry::Slot(TD)),
        ("--remove-label", ValueEntry::Slot(TD)),
        ("--add-assignee", ValueEntry::Slot(TD)),
        ("--remove-assignee", ValueEntry::Slot(TD)),
        ("--add-project", ValueEntry::Slot(TD)),
        ("--remove-project", ValueEntry::Slot(TD)),
        ("-m --milestone", ValueEntry::Slot(TD)),
    ]);
    v.extend(extra);
    v
}
fn gh_create_values(extra: Vec<(&'static str, ValueEntry)>) -> Vec<(&'static str, ValueEntry)> {
    let mut v = gh_repo();
    v.extend([
        ("-t --title", ValueEntry::Slot(TD)),
        ("-b --body", ValueEntry::Slot(TD)),
        ("-l --label", ValueEntry::Slot(TD)),
        ("-a --assignee", ValueEntry::Slot(TD)),
        ("-m --milestone", ValueEntry::Slot(TD)),
        ("-p --project", ValueEntry::Slot(TD)),
    ]);
    v.extend(gh_body_file());
    v.push(("-T --template", ValueEntry::Reason("which reads a template file")));
    v.push(("--recover", ValueEntry::Reason("which reads a file from anywhere")));
    v.extend(extra);
    v
}

#[derive(Clone, Copy)]
enum GhOperands {
    One,
    None,
    Repository,
}

fn gh_spec(
    name: &str,
    flags: &str,
    long: &[&'static str],
    values: Vec<(&'static str, ValueEntry)>,
    operands: GhOperands,
) -> SlotSpec {
    let mut s = SlotSpec::new(name);
    s.gh = true;
    s.flags = flags.to_owned();
    s.long = long.to_vec();
    s.long.push("help");
    s.values = values;
    match operands {
        GhOperands::One => {
            s.operand = OperandKind::GhOne;
            s.operand_forms = Some("a number, branch or name".to_owned());
        }
        GhOperands::None => {
            s.operand = OperandKind::GhNone;
        }
        GhOperands::Repository => {
            s.operand = OperandKind::GhRepository;
        }
    }
    s
}

const COMMENT_LONG: &[&str] = &["web", "edit-last", "create-if-none", "delete-last", "yes"];

static GH_SPECS: LazyLock<HashMap<&'static str, SlotSpec>> = LazyLock::new(|| {
    let mut m = HashMap::new();
    let repo_export = || {
        let mut v = gh_repo();
        v.extend(gh_export());
        v
    };

    m.insert("pr view", gh_spec("gh pr view", "wc", &["web", "comments"], repo_export(), GhOperands::One));

    let mut pr_list_v = repo_export();
    pr_list_v.extend(gh_searches());
    pr_list_v.push(("-B --base", ValueEntry::Slot(R)));
    pr_list_v.push(("-H --head", ValueEntry::Slot(R)));
    m.insert("pr list", gh_spec("gh pr list", "wd", &["web", "draft"], pr_list_v, GhOperands::None));

    m.insert("pr status", gh_spec("gh pr status", "c", &["conflict-status"], repo_export(), GhOperands::None));

    let mut pr_diff_v = gh_repo();
    pr_diff_v.push(("--color", ValueEntry::None));
    m.insert("pr diff", gh_spec("gh pr diff", "w", &["name-only", "patch", "web"], pr_diff_v, GhOperands::One));

    let mut pr_checks_v = repo_export();
    pr_checks_v.push(("-i --interval", ValueEntry::Slot(N)));
    m.insert(
        "pr checks",
        gh_spec("gh pr checks", "w", &["watch", "fail-fast", "required", "web"], pr_checks_v, GhOperands::One),
    );

    let mut pr_co_v = gh_repo();
    pr_co_v.push(("-b --branch", ValueEntry::Slot(R)));
    m.insert(
        "pr checkout",
        gh_spec("gh pr checkout", "f", &["force", "detach", "recurse-submodules"], pr_co_v, GhOperands::One),
    );

    m.insert(
        "pr create",
        gh_spec(
            "gh pr create",
            "dfw",
            &["draft", "fill", "fill-first", "fill-verbose", "web", "no-maintainer-edit", "dry-run"],
            gh_create_values(vec![
                ("-r --reviewer", ValueEntry::Slot(TD)),
                ("-B --base", ValueEntry::Slot(R)),
                ("-H --head", ValueEntry::Slot(R)),
            ]),
            GhOperands::None,
        ),
    );
    m.insert(
        "pr edit",
        gh_spec(
            "gh pr edit",
            "",
            &[],
            gh_edit_values(vec![
                ("-B --base", ValueEntry::Slot(R)),
                ("--add-reviewer", ValueEntry::Slot(TD)),
                ("--remove-reviewer", ValueEntry::Slot(TD)),
            ]),
            GhOperands::One,
        ),
    );
    m.insert("pr ready", gh_spec("gh pr ready", "", &["undo"], gh_repo(), GhOperands::One));

    let mut pr_merge_v = gh_repo();
    pr_merge_v.push(("-t --subject", ValueEntry::Slot(TD)));
    pr_merge_v.push(("-b --body", ValueEntry::Slot(TD)));
    pr_merge_v.extend(gh_body_file());
    pr_merge_v.push(("--match-head-commit", ValueEntry::Slot(T)));
    pr_merge_v.push(("-A --author-email", ValueEntry::None));
    m.insert(
        "pr merge",
        gh_spec(
            "gh pr merge",
            "msrd",
            &["merge", "squash", "rebase", "delete-branch", "auto", "disable-auto", "admin"],
            pr_merge_v,
            GhOperands::One,
        ),
    );
    m.insert("pr comment", gh_spec("gh pr comment", "w", COMMENT_LONG, gh_comment_values(), GhOperands::One));
    m.insert(
        "pr review",
        gh_spec(
            "gh pr review",
            "arc",
            &["approve", "request-changes", "comment"],
            gh_comment_values(),
            GhOperands::One,
        ),
    );

    let mut pr_close_v = gh_repo();
    pr_close_v.push(("-c --comment", ValueEntry::Slot(TD)));
    m.insert("pr close", gh_spec("gh pr close", "d", &["delete-branch"], pr_close_v.clone(), GhOperands::One));
    m.insert("pr reopen", gh_spec("gh pr reopen", "", &[], pr_close_v, GhOperands::One));

    m.insert("issue view", gh_spec("gh issue view", "wc", &["web", "comments"], repo_export(), GhOperands::One));
    let mut issue_list_v = repo_export();
    issue_list_v.extend(gh_searches());
    issue_list_v.push(("--mention", ValueEntry::Slot(TD)));
    issue_list_v.push(("-m --milestone", ValueEntry::Slot(TD)));
    m.insert("issue list", gh_spec("gh issue list", "w", &["web"], issue_list_v, GhOperands::None));
    m.insert("issue status", gh_spec("gh issue status", "", &[], repo_export(), GhOperands::None));
    m.insert("issue create", gh_spec("gh issue create", "w", &["web"], gh_create_values(vec![]), GhOperands::None));
    m.insert(
        "issue edit",
        gh_spec("gh issue edit", "", &["remove-milestone"], gh_edit_values(vec![]), GhOperands::One),
    );
    m.insert("issue comment", gh_spec("gh issue comment", "w", COMMENT_LONG, gh_comment_values(), GhOperands::One));
    let mut issue_close_v = gh_repo();
    issue_close_v.push(("-c --comment", ValueEntry::Slot(TD)));
    issue_close_v.push(("-r --reason", ValueEntry::Slot(T)));
    m.insert("issue close", gh_spec("gh issue close", "", &[], issue_close_v, GhOperands::One));
    let mut issue_reopen_v = gh_repo();
    issue_reopen_v.push(("-c --comment", ValueEntry::Slot(TD)));
    m.insert("issue reopen", gh_spec("gh issue reopen", "", &[], issue_reopen_v, GhOperands::One));

    let mut run_view_v = repo_export();
    run_view_v.push(("-j --job", ValueEntry::Slot(N)));
    run_view_v.push(("-a --attempt", ValueEntry::Slot(N)));
    m.insert(
        "run view",
        gh_spec(
            "gh run view",
            "vw",
            &["verbose", "log", "log-failed", "exit-status", "web"],
            run_view_v,
            GhOperands::One,
        ),
    );
    let mut run_list_v = repo_export();
    run_list_v.extend([
        ("-L --limit", ValueEntry::Slot(N)),
        ("-b --branch", ValueEntry::Slot(R)),
        ("-w --workflow", ValueEntry::Slot(T)),
        ("-u --user", ValueEntry::Slot(T)),
        ("-s --status", ValueEntry::Slot(T)),
        ("-e --event", ValueEntry::Slot(T)),
        ("-c --commit", ValueEntry::Slot(T)),
        ("--created", ValueEntry::Slot(T)),
    ]);
    m.insert("run list", gh_spec("gh run list", "a", &["all"], run_list_v, GhOperands::None));
    let mut run_watch_v = gh_repo();
    run_watch_v.push(("-i --interval", ValueEntry::Slot(N)));
    m.insert("run watch", gh_spec("gh run watch", "", &["exit-status", "compact"], run_watch_v, GhOperands::One));
    let mut run_rerun_v = gh_repo();
    run_rerun_v.push(("-j --job", ValueEntry::Slot(N)));
    m.insert("run rerun", gh_spec("gh run rerun", "d", &["failed", "debug"], run_rerun_v, GhOperands::One));
    m.insert("run cancel", gh_spec("gh run cancel", "", &[], gh_repo(), GhOperands::One));

    let mut repo_view_v = gh_export();
    repo_view_v.push(("-b --branch", ValueEntry::Slot(R)));
    m.insert("repo view", gh_spec("gh repo view", "w", &["web"], repo_view_v, GhOperands::Repository));
    let mut repo_list_v = gh_export();
    repo_list_v.extend([
        ("-L --limit", ValueEntry::Slot(N)),
        ("-l --language", ValueEntry::Slot(T)),
        ("--topic", ValueEntry::Slot(T)),
        ("--visibility", ValueEntry::Slot(T)),
    ]);
    m.insert(
        "repo list",
        gh_spec(
            "gh repo list",
            "",
            &["fork", "source", "archived", "no-archived"],
            repo_list_v,
            GhOperands::Repository,
        ),
    );

    m.insert("release view", gh_spec("gh release view", "w", &["web"], repo_export(), GhOperands::One));
    let mut rel_list_v = repo_export();
    rel_list_v.push(("-L --limit", ValueEntry::Slot(N)));
    rel_list_v.push(("-O --order", ValueEntry::Slot(T)));
    m.insert(
        "release list",
        gh_spec("gh release list", "", &["exclude-drafts", "exclude-pre-releases"], rel_list_v, GhOperands::None),
    );

    let mut label_list_v = repo_export();
    label_list_v.extend([
        ("-S --search", ValueEntry::Slot(SEARCH)),
        ("-L --limit", ValueEntry::Slot(N)),
        ("--sort", ValueEntry::Slot(T)),
        ("--order", ValueEntry::Slot(T)),
    ]);
    m.insert("label list", gh_spec("gh label list", "w", &["web"], label_list_v, GhOperands::None));

    let mut wf_view_v = gh_repo();
    wf_view_v.push(("-r --ref", ValueEntry::Slot(R)));
    m.insert("workflow view", gh_spec("gh workflow view", "wy", &["web", "yaml"], wf_view_v, GhOperands::One));
    let mut wf_list_v = repo_export();
    wf_list_v.push(("-L --limit", ValueEntry::Slot(N)));
    m.insert("workflow list", gh_spec("gh workflow list", "a", &["all"], wf_list_v, GhOperands::None));

    let mut browse_v = gh_repo();
    browse_v.push(("-b --branch", ValueEntry::Slot(R)));
    m.insert(
        "browse",
        gh_spec(
            "gh browse",
            "cnprsw",
            &["commit", "no-browser", "projects", "releases", "settings", "wiki", "actions"],
            browse_v,
            GhOperands::One,
        ),
    );

    m.insert(
        "status",
        gh_spec(
            "gh status",
            "",
            &[],
            vec![("-e --exclude", ValueEntry::Slot(T)), ("-o --org", ValueEntry::Slot(T))],
            GhOperands::None,
        ),
    );

    m
});

/// `programSlotSpec`.
pub fn program_slot_spec(program: &str) -> Option<&'static SlotSpec> {
    PROGRAM_SPECS.get(program)
}

/// `gitSlotSpec`.
pub fn git_slot_spec(subcommand: &str) -> Option<&'static SlotSpec> {
    GIT_SPECS.get(subcommand)
}

/// `ghSlotSpec`.
pub fn gh_slot_spec(command: &str) -> Option<&'static SlotSpec> {
    GH_SPECS.get(command)
}

struct CompiledValue<'a> {
    entry: &'a ValueEntry,
    names: Vec<&'static str>,
    joined: Option<&'static str>,
}

fn values_of(spec: &SlotSpec) -> HashMap<&'static str, CompiledValue<'_>> {
    let mut map = HashMap::new();
    for (key, entry) in &spec.values {
        let names: Vec<&'static str> = key.split(' ').collect();
        let joined = spec.joined.iter().find(|(k, _)| k == key).map(|(_, v)| *v);
        for &name in &names {
            map.insert(name, CompiledValue { entry, names: names.clone(), joined });
        }
    }
    map
}

/// `joinedOnlyForm`.
pub fn joined_only_form(spec: &SlotSpec, option: &str) -> Option<&'static str> {
    values_of(spec).get(option).and_then(|v| v.joined)
}

#[derive(Clone)]
enum Position<'a> {
    Option,
    Value { option: String, entry: &'a ValueEntry },
    Operand { index: usize, after_dashes: bool },
}

fn walk<'a>(
    spec: &'a SlotSpec,
    args: &[Option<&str>],
    from: usize,
) -> Result<(HashMap<usize, Position<'a>>, HashSet<String>), String> {
    let values = values_of(spec);
    let mut positions: HashMap<usize, Position<'a>> = HashMap::new();
    let mut has: HashSet<String> = HashSet::new();
    let unknown = |option: &str| {
        format!(
            "to {} with {option}, an option Aiden does not check there (remove it; the rest of the command still works). {}",
            spec.name,
            checked_options(spec)
        )
    };
    let apart = |option: &str, joined: &str| {
        format!(
            "to {} with {option} apart from its value: {} takes {option}'s value only joined to it and reads the next word as an argument of its own. Write {joined}",
            spec.name, spec.name
        )
    };
    let takes_next = |index: usize| index + 1 < args.len();
    let lone_next = |index: usize| takes_next(index) && args[index + 1].is_none_or(|next| !next.starts_with('-'));
    let mut ended = false;
    let mut operand = 0usize;
    let mut index = from;
    while index < args.len() {
        let arg = args[index];
        if !ended && !spec.plain && arg == Some("--") {
            if spec.gh {
                return Err(format!("to {} with a literal --", spec.name));
            }
            ended = true;
            positions.insert(index, Position::Option);
            index += 1;
            continue;
        }
        let Some(arg_str) = arg else {
            positions.insert(index, Position::Operand { index: operand, after_dashes: ended });
            operand += 1;
            index += 1;
            continue;
        };
        if ended || spec.plain || arg_str == "-" || !arg_str.starts_with('-') {
            positions.insert(index, Position::Operand { index: operand, after_dashes: ended });
            operand += 1;
            index += 1;
            continue;
        }
        positions.insert(index, Position::Option);
        if spec.digits && NEGATIVE_DIGITS.is_match(arg_str) {
            index += 1;
            continue;
        }
        if arg_str.starts_with("--") {
            let equals = arg_str.find('=');
            let name = equals.map_or(arg_str, |eq| &arg_str[..eq]);
            if let Some(valued) = values.get(name) {
                for &spelling in &valued.names {
                    has.insert(spelling.to_owned());
                }
                if equals.is_none() {
                    if let Some(joined) = valued.joined {
                        if lone_next(index) {
                            return Err(apart(name, joined));
                        }
                    } else if takes_next(index) {
                        positions.insert(index + 1, Position::Value { option: name.to_owned(), entry: valued.entry });
                        index += 2;
                        continue;
                    }
                }
                index += 1;
                continue;
            }
            if spec.long.contains(&&name[2..]) {
                if let Some(eq) = equals
                    && let Some(score_re) = long_score_check(name)
                {
                    let val = &arg_str[eq + 1..];
                    if score_re.is_none_or(|re| !re.is_match(val)) {
                        return Err(unknown(arg_str));
                    }
                }
                has.insert(name.to_owned());
                index += 1;
                continue;
            }
            return Err(unknown(name));
        }
        let letters: Vec<char> = arg_str[1..].chars().collect();
        let mut advance = 1usize;
        for (at, &ch) in letters.iter().enumerate() {
            let name = format!("-{ch}");
            if let Some(valued) = values.get(name.as_str()) {
                for &spelling in &valued.names {
                    has.insert(spelling.to_owned());
                }
                if at == letters.len() - 1 {
                    if let Some(joined) = valued.joined {
                        if lone_next(index) {
                            return Err(apart(&name, joined));
                        }
                    } else if takes_next(index) {
                        positions.insert(index + 1, Position::Value { option: name, entry: valued.entry });
                        advance = 2;
                    }
                }
                break;
            }
            if spec.scores.contains(ch) {
                let score: String = letters[at + 1..].iter().collect();
                let re = if ch == 'B' { &*BREAK_SCORE } else { &*SIMILARITY_SCORE };
                if !re.is_match(&score) {
                    return Err(unknown(arg_str));
                }
                has.insert(name);
                break;
            }
            if !spec.flags.contains(ch) {
                return Err(unknown(&name));
            }
            has.insert(name);
        }
        index += advance;
    }
    Ok((positions, has))
}

/// Result of [`locate_slot`] / [`jq_slot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotLookup {
    /// Allowed slot (with optional `value_for` naming the option whose value it is).
    Slot {
        /// Slot rule.
        slot: Slot,
        /// Option name when this word is an option's value.
        value_for: Option<String>,
    },
    /// Refusal reason.
    Problem(String),
}

/// `locateSlot`.
pub fn locate_slot(spec: &SlotSpec, args: &[Option<&str>], from: usize, at: usize) -> SlotLookup {
    if !spec.verbs.is_empty() {
        let verb = args.get(from).copied().flatten();
        let verbs = spec.verbs.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(", ");
        if verb.is_none() && from < args.len() {
            return SlotLookup::Problem(format!("as the {} verb. Write the verb literally: {verbs}.", spec.name));
        }
        if let Some(v) = verb
            && let Some((_, sub)) = spec.verbs.iter().find(|(k, _)| *k == v)
        {
            return locate_slot(sub, args, from + 1, at);
        }
        if let Some(implicit) = spec.implicit_verb
            && verb.is_none_or(|v| v.starts_with('-'))
            && let Some((_, sub)) = spec.verbs.iter().find(|(k, _)| *k == implicit)
        {
            return locate_slot(sub, args, from, at);
        }
        return SlotLookup::Problem(format!(
            "to {} {}, a verb Aiden does not check. {} takes page data only after a literal verb: {verbs}.",
            spec.name,
            verb.unwrap_or(""),
            spec.name
        ));
    }
    match locate_in(spec, args, from, at) {
        SlotLookup::Problem(problem) => SlotLookup::Problem(format!("{problem}. {}", allowed_slot_forms(spec))),
        other => other,
    }
}

fn locate_in(spec: &SlotSpec, args: &[Option<&str>], from: usize, at: usize) -> SlotLookup {
    let (positions, has_set) = match walk(spec, args, from) {
        Ok(res) => res,
        Err(problem) => return SlotLookup::Problem(problem),
    };
    let Some(pos) = positions.get(&at) else {
        return SlotLookup::Problem(format!("as an option of {}", spec.name));
    };
    match pos {
        Position::Option => SlotLookup::Problem(format!("as an option of {}", spec.name)),
        Position::Value { option, entry } => match entry {
            ValueEntry::None => SlotLookup::Problem(format!("after {option}")),
            ValueEntry::Reason(reason) => SlotLookup::Problem(format!("after {option}, {reason}")),
            ValueEntry::Slot(slot) => SlotLookup::Slot { slot: *slot, value_for: Some(option.clone()) },
        },
        Position::Operand { index, after_dashes } => {
            let has = |names: &[&str]| names.iter().any(|n| has_set.contains(*n));
            let near = |offset: isize| -> Option<&str> {
                let target = at as isize + offset;
                if target < 0 || (target as usize) >= args.len() { None } else { args[target as usize] }
            };
            match spec.eval_operand(*index, *after_dashes, &has, &near) {
                Ok(slot) => SlotLookup::Slot { slot, value_for: None },
                Err(problem) => SlotLookup::Problem(problem),
            }
        }
    }
}

/// `OptionWords`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionWords {
    /// Index in `args`.
    pub index: usize,
    /// Number of words (1 or 2).
    pub words: usize,
}

fn option_words_after(positions: &HashMap<usize, Position<'_>>, args_len: usize, after: usize) -> Option<OptionWords> {
    let index = ((after + 1)..args_len).find(|later| matches!(positions.get(later), Some(Position::Option)))?;
    let words = if matches!(positions.get(&(index + 1)), Some(Position::Value { .. })) { 2 } else { 1 };
    Some(OptionWords { index, words })
}

/// `revisionsEnd`.
pub fn revisions_end(spec: &SlotSpec, args: &[Option<&str>], from: usize, last: usize) -> (usize, Option<OptionWords>) {
    if !spec.verbs.is_empty() {
        let verb = args.get(from).copied().flatten();
        if let Some(v) = verb
            && let Some((_, sub)) = spec.verbs.iter().find(|(k, _)| *k == v)
        {
            return revisions_end(sub, args, from + 1, last);
        }
        if let Some(implicit) = spec.implicit_verb
            && verb.is_none_or(|v| v.starts_with('-'))
            && let Some((_, sub)) = spec.verbs.iter().find(|(k, _)| *k == implicit)
        {
            return revisions_end(sub, args, from, last);
        }
        return (args.len(), None);
    }
    let Ok((positions, has_set)) = walk(spec, args, from) else {
        return (args.len(), None);
    };
    if matches!(spec.operand, OperandKind::None) {
        return (args.len(), None);
    }
    let has = |names: &[&str]| names.iter().any(|n| has_set.contains(*n));
    for index in (last + 1)..args.len() {
        let Some(Position::Operand { index: op_idx, after_dashes }) = positions.get(&index) else {
            continue;
        };
        let near = |offset: isize| -> Option<&str> {
            let target = index as isize + offset;
            if target < 0 || (target as usize) >= args.len() { None } else { args[target as usize] }
        };
        if let Ok(slot) = spec.eval_operand(*op_idx, *after_dashes, &has, &near)
            && slot.ref_only
        {
            continue;
        }
        let opt = option_words_after(&positions, args.len(), index);
        return (index, opt);
    }
    (args.len(), None)
}

/// `optionAfterFile`.
pub fn option_after_file(spec: &SlotSpec, args: &[Option<&str>], from: usize, first: usize) -> Option<OptionWords> {
    if !spec.verbs.is_empty() {
        let verb = args.get(from).copied().flatten();
        if let Some(v) = verb
            && let Some((_, sub)) = spec.verbs.iter().find(|(k, _)| *k == v)
        {
            return option_after_file(sub, args, from + 1, first);
        }
        if let Some(implicit) = spec.implicit_verb
            && verb.is_none_or(|v| v.starts_with('-'))
            && let Some((_, sub)) = spec.verbs.iter().find(|(k, _)| *k == implicit)
        {
            return option_after_file(sub, args, from, first);
        }
        return None;
    }
    if !spec.options_before_files {
        return None;
    }
    let Ok((positions, _)) = walk(spec, args, from) else {
        return None;
    };
    option_words_after(&positions, args.len(), first)
}

const JQ_FLAGS: &str = "nrjascCMSeRh";
const JQ_LONG: &[&str] = &[
    "null-input",
    "raw-output",
    "join-output",
    "ascii-output",
    "slurp",
    "compact-output",
    "color-output",
    "monochrome-output",
    "sort-keys",
    "exit-status",
    "raw-input",
    "seq",
    "stream",
    "tab",
    "raw-output0",
    "help",
];
const JQ_FILTER: &str = "as a jq filter or file";
const JQ_SLOT_FORMS: &str =
    "jq takes page data only as --arg NAME {{x}} or --argjson NAME {{x}}, read in the filter as $NAME.";

/// `jqSlot`.
pub fn jq_slot(args: &[Option<&str>], at: usize) -> SlotLookup {
    match jq_slot_in(args, at) {
        SlotLookup::Problem(problem) => SlotLookup::Problem(format!("{problem}. {JQ_SLOT_FORMS}")),
        other => other,
    }
}

fn jq_slot_in(args: &[Option<&str>], at: usize) -> SlotLookup {
    let mut slot = SlotLookup::Problem(JQ_FILTER.to_owned());
    let mut index = 0usize;
    while index < args.len() {
        let Some(arg) = args[index] else {
            index += 1;
            continue;
        };
        if arg == "-" || !arg.starts_with('-') {
            index += 1;
            continue;
        }
        if arg == "--arg" || arg == "--argjson" {
            let name = args.get(index + 1).copied().flatten();
            if name.is_none_or(|n| !JQ_VARIABLE.is_match(n)) {
                return SlotLookup::Problem(format!(
                    "as a jq {arg} name, or after one that is not a literal variable name"
                ));
            }
            if index + 2 == at {
                slot = SlotLookup::Slot { slot: TD, value_for: None };
            }
            index += 3;
            continue;
        }
        if arg == "--indent" {
            if index + 1 == at {
                slot = SlotLookup::Slot { slot: N, value_for: None };
            }
            index += 2;
            continue;
        }
        if let Some(long_name) = arg.strip_prefix("--") {
            if !JQ_LONG.contains(&long_name) {
                return SlotLookup::Problem(format!("to jq with {arg}, an option Aiden does not check there"));
            }
            index += 1;
            continue;
        }
        if let Some(ch) = arg[1..].chars().find(|&c| !JQ_FLAGS.contains(c)) {
            return SlotLookup::Problem(format!("to jq with -{ch}, an option Aiden does not check there"));
        }
        index += 1;
    }
    slot
}

const LISTED_OPTIONS: usize = 24;

fn checked_options(spec: &SlotSpec) -> String {
    let mut names: Vec<String> = Vec::new();
    for ch in spec.flags.chars() {
        names.push(format!("-{ch}"));
    }
    for ch in spec.scores.chars() {
        names.push(format!("-{ch}"));
    }
    for &long in &spec.long {
        names.push(format!("--{long}"));
    }
    for (key, _) in &spec.values {
        for spelling in key.split(' ') {
            names.push(spelling.to_owned());
        }
    }
    if names.is_empty() {
        return format!("{} takes no options here", spec.name);
    }
    let shown: Vec<&str> = names.iter().take(LISTED_OPTIONS).map(String::as_str).collect();
    if names.len() > LISTED_OPTIONS {
        format!("Options it checks: {} and {} more", shown.join(", "), names.len() - LISTED_OPTIONS)
    } else {
        format!("Options it checks: {}", shown.join(", "))
    }
}

fn allowed_slot_forms(spec: &SlotSpec) -> String {
    if !spec.verbs.is_empty() {
        let verbs = spec.verbs.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(", ");
        return format!("{} takes page data only after a literal verb ({verbs}).", spec.name);
    }
    let mut forms: Vec<String> = Vec::new();
    for (key, entry) in &spec.values {
        if let ValueEntry::Slot(slot) = entry {
            let joined = key.split(' ').collect::<Vec<_>>().join("/");
            forms.push(format!("{joined} {{{{x}}}} ({})", slot.describe()));
        }
    }
    if let Some(ref operand_forms) = spec.operand_forms {
        forms.push(format!("operands: {operand_forms}"));
    }
    if forms.is_empty() {
        format!("{} takes no page data.", spec.name)
    } else {
        format!("{} takes page data only as: {}.", spec.name, forms.join("; "))
    }
}
