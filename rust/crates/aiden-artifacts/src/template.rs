//! Command language for workspace artifact actions that take page data
//! (`renderer/shared/workspace-artifact-template.ts`).

use std::collections::HashMap;
use std::sync::LazyLock;

use fancy_regex::Regex as FancyRegex;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::slots::{
    OptionWords, Slot, SlotLookup, SlotRule, gh_slot_spec, git_slot_spec, joined_only_form, jq_slot, locate_slot,
    option_after_file, program_slot_spec, revisions_end,
};

/// `WorkspaceArtifactRedirect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceArtifactRedirect {
    /// `2>&1`.
    #[serde(rename = "2>&1")]
    ErrToOut,
    /// `>/dev/null`.
    #[serde(rename = ">/dev/null")]
    OutToNull,
    /// `2>/dev/null`.
    #[serde(rename = "2>/dev/null")]
    ErrToNull,
}

/// `WorkspaceArtifactConnector`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceArtifactConnector {
    /// `;`.
    #[serde(rename = ";")]
    Semi,
    /// `&&`.
    #[serde(rename = "&&")]
    And,
    /// `||`.
    #[serde(rename = "||")]
    Or,
}

/// One command of a pipeline, as the host runs it (`WorkspaceArtifactArgvCommand`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceArtifactArgvCommand {
    /// Program and arguments.
    pub argv: Vec<String>,
    /// Redirections in written order.
    pub redirects: Vec<WorkspaceArtifactRedirect>,
    /// Indices into `argv` of arguments filled from a workspace-file slot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<usize>>,
    /// Environment overrides (e.g. `GIT_LITERAL_PATHSPECS=1`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<HashMap<String, String>>,
}

/// One step in an argv plan (`WorkspaceArtifactArgvStep`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceArtifactArgvStep {
    /// Connector following the previous step (`;` for the first).
    pub connector: WorkspaceArtifactConnector,
    /// Commands piped together.
    pub pipeline: Vec<WorkspaceArtifactArgvCommand>,
}

#[derive(Debug, Clone)]
enum TemplatePart {
    Text { text: String, at: Option<usize>, inserted_at: Option<usize> },
    Param { param: String, slot: Option<Slot> },
}

#[derive(Debug, Clone)]
struct TemplateWord {
    parts: Vec<TemplatePart>,
    quoted: bool,
    unless_files: Option<Vec<usize>>,
    start: usize,
    end: usize,
}

#[derive(Debug, Clone)]
struct TemplateCommand {
    words: Vec<TemplateWord>,
    redirects: Vec<WorkspaceArtifactRedirect>,
}

/// A parsed and checked template step.
#[derive(Debug, Clone)]
pub struct TemplateStep {
    connector: WorkspaceArtifactConnector,
    pipeline: Vec<TemplateCommand>,
}

/// Kind of problem reported by [`check_workspace_artifact_template`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateProblemKind {
    /// Outside the template grammar.
    Syntax,
    /// Placeholder in a disallowed syntactic position.
    Misplaced,
    /// Program or subcommand not in allowlist.
    Program,
    /// Program's table has no slot for page data there.
    Slot,
}

/// `WorkspaceArtifactTemplateProblem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceArtifactTemplateProblem {
    /// Problem category.
    pub kind: TemplateProblemKind,
    /// Human-readable reason.
    pub reason: String,
}

/// Regex matching `{{ param }}`.
pub static WORKSPACE_ARTIFACT_PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\{\s*([A-Za-z_][A-Za-z0-9_]*)\s*\}\}").unwrap_or_else(|_| unreachable!()));
static PLAIN_CHAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{L}\p{N}\p{M}_.,:@%+/=^~-]$").unwrap_or_else(|_| unreachable!()));
static PLAIN_PROGRAM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_][A-Za-z0-9_.+-]*$").unwrap_or_else(|_| unreachable!()));
static ASSIGNMENT_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*(?:\[[^\]]*\])?\+?=").unwrap_or_else(|_| unreachable!()));
static SAFE_GIT_CONFIG_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:user\.(?:name|email)|init\.defaultbranch|pull\.(?:rebase|ff)|push\.(?:default|autosetupremote)|fetch\.prune|color\.ui|branch\.[A-Za-z0-9._/-]+\.description)$")
        .unwrap_or_else(|_| unreachable!())
});
static JOINED_TEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.,:@%+/=^~-]*$").unwrap_or_else(|_| unreachable!()));
static TAIL_PLUS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(-n|--lines|-c|--bytes)=?\+$").unwrap_or_else(|_| unreachable!()));
static STAGE_PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^:[0-3]:").unwrap_or_else(|_| unreachable!()));
static STASH_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:stash@\{\d+\}|\d+)$").unwrap_or_else(|_| unreachable!()));
static SEARCH_QUALIFIER: LazyLock<FancyRegex> = LazyLock::new(|| {
    FancyRegex::new(r"(?i)(?<![\p{L}\p{N}_])(?:repo|org|user|owner):").unwrap_or_else(|_| unreachable!())
});

const ARGUMENT_TEXT_PROGRAMS: &[&str] = &[
    "ls", "cat", "head", "tail", "wc", "grep", "rg", "jq", "echo", "printf", "date", "basename", "dirname", "sort",
    "uniq", "cut", "tr",
];
const ARGUMENT_TEST_PROGRAMS: &[&str] = &["test", "true", "false"];
const ARGUMENT_GIT_SUBCOMMANDS: &[&str] = &[
    "status",
    "log",
    "show",
    "diff",
    "branch",
    "switch",
    "checkout",
    "fetch",
    "pull",
    "push",
    "add",
    "commit",
    "restore",
    "reset",
    "tag",
    "stash",
    "merge",
    "rebase",
    "cherry-pick",
    "revert",
    "worktree",
    "remote",
    "rev-parse",
    "grep",
    "blame",
    "ls-files",
    "config",
];
const ARGUMENT_GIT_GLOBAL_OPTIONS: &[&str] = &["--no-pager", "-P", "--no-optional-locks"];
const ARGUMENT_GH_VERBS: &[(&str, &[&str])] = &[
    (
        "pr",
        &[
            "view", "list", "status", "diff", "checks", "checkout", "create", "edit", "ready", "merge", "comment",
            "review", "close", "reopen",
        ],
    ),
    ("issue", &["view", "list", "status", "create", "edit", "comment", "close", "reopen"]),
    ("run", &["view", "list", "watch", "rerun", "cancel"]),
    ("repo", &["view", "list"]),
    ("release", &["view", "list"]),
    ("label", &["list"]),
    ("workflow", &["view", "list"]),
];
const ARGUMENT_GH_COMMANDS: &[&str] = &["browse", "status"];
const SHELL_KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "do", "done", "while", "until", "for", "in", "case", "esac", "function",
    "select", "time", "coproc",
];
const GIT_CONFIG_VERBS: &[&str] = &["get", "set", "unset", "list", "edit", "rename-section", "remove-section"];

/// `WORKSPACE_ARTIFACT_ARGUMENT_PROGRAMS`.
pub fn workspace_artifact_argument_programs() -> String {
    let git_subs = ARGUMENT_GIT_SUBCOMMANDS
        .iter()
        .copied()
        .filter(|&sub| sub != "worktree" && sub != "remote")
        .collect::<Vec<_>>()
        .join(", ");
    let gh_groups = ARGUMENT_GH_VERBS
        .iter()
        .map(|(group, verbs)| format!("gh {group} {}", verbs.join("/")))
        .collect::<Vec<_>>()
        .join(", ");
    let mut others = ARGUMENT_TEXT_PROGRAMS.to_vec();
    others.extend_from_slice(ARGUMENT_TEST_PROGRAMS);
    format!(
        "git {git_subs}, worktree list/add/remove or remote -v (with only --no-pager or --no-optional-locks before the subcommand); {gh_groups}, or gh {}; {}",
        ARGUMENT_GH_COMMANDS.join(" or "),
        others.join(", ")
    )
}

fn syntax(reason: impl Into<String>) -> Result<Vec<TemplateStep>, WorkspaceArtifactTemplateProblem> {
    Err(WorkspaceArtifactTemplateProblem { kind: TemplateProblemKind::Syntax, reason: reason.into() })
}

fn misplaced(reason: impl Into<String>) -> Result<Vec<TemplateStep>, WorkspaceArtifactTemplateProblem> {
    Err(WorkspaceArtifactTemplateProblem { kind: TemplateProblemKind::Misplaced, reason: reason.into() })
}

fn quoted_placeholder(text: &str, quotes: &str) -> Result<Vec<TemplateStep>, WorkspaceArtifactTemplateProblem> {
    let name = WORKSPACE_ARTIFACT_PLACEHOLDER.captures(text).and_then(|c| c.get(1)).map_or("param", |m| m.as_str());
    misplaced(format!(
        "{{{{{name}}}}} cannot sit inside {quotes} quotes. Leave the quotes off: each value is passed as exactly one argument, spaces and all (echo {{{{{name}}}}})."
    ))
}

fn placeholder_in(word: &TemplateWord) -> String {
    for part in &word.parts {
        if let TemplatePart::Param { param, .. } = part {
            return format!("{{{{{param}}}}}");
        }
    }
    "{{param}}".to_owned()
}

fn refused_character(ch: char) -> String {
    match ch {
        '$' => "$ (variables, $(…) and $((…)))".to_owned(),
        '`' => "backticks".to_owned(),
        '(' | ')' => "( ) subshells or (( )) arithmetic".to_owned(),
        '{' | '}' => "{ } command groups or brace expansion".to_owned(),
        '[' | ']' => "[ ], [[ ]] or a [glob]".to_owned(),
        '*' | '?' => format!("an unquoted {ch}, which a shell expands as a glob"),
        '<' | '>' => "a redirection other than 2>&1, >/dev/null or 2>/dev/null".to_owned(),
        '#' => "# comments".to_owned(),
        '!' => "!".to_owned(),
        '\\' => "a backslash outside quotes".to_owned(),
        '~' => "~ at the start of a word (the home folder)".to_owned(),
        _ => format!("the character {}", serde_json::to_string(&ch.to_string()).unwrap_or_default()),
    }
}

fn is_break(ch: Option<char>) -> bool {
    matches!(ch, None | Some(' ' | '\t' | '\n' | ';' | '|' | '&'))
}

fn last_text(word: &TemplateWord) -> &str {
    match word.parts.last() {
        Some(TemplatePart::Text { text, .. }) => text.as_str(),
        _ => "",
    }
}

fn literal(word: Option<&TemplateWord>) -> Option<String> {
    let word = word?;
    let mut text = String::new();
    for part in &word.parts {
        match part {
            TemplatePart::Text { text: t, .. } => text.push_str(t),
            TemplatePart::Param { .. } => return None,
        }
    }
    Some(text)
}

#[derive(Clone, Copy)]
enum Op {
    Pipe,
    Conn(WorkspaceArtifactConnector),
    Newline,
}

impl Op {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pipe => "|",
            Self::Conn(WorkspaceArtifactConnector::Semi) => ";",
            Self::Conn(WorkspaceArtifactConnector::And) => "&&",
            Self::Conn(WorkspaceArtifactConnector::Or) => "||",
            Self::Newline => "\n",
        }
    }
}

enum Token {
    Word(TemplateWord),
    Op(Op),
    Redirect(WorkspaceArtifactRedirect),
}

fn parse_template(template: &str) -> Result<Vec<TemplateStep>, WorkspaceArtifactTemplateProblem> {
    let mut tokens: Vec<Token> = Vec::new();
    let mut word: Option<TemplateWord> = None;

    let push_text = |word: &mut Option<TemplateWord>, text: &str, at: usize, quoted: bool| {
        let w = word.get_or_insert_with(|| TemplateWord {
            parts: Vec::new(),
            quoted: false,
            unless_files: None,
            start: at,
            end: at,
        });
        if let Some(TemplatePart::Text { text: last, at: last_at, .. }) = w.parts.last_mut() {
            last.push_str(text);
            if quoted {
                *last_at = None;
            }
        } else {
            w.parts.push(TemplatePart::Text { text: text.to_owned(), at: (!quoted).then_some(at), inserted_at: None });
        }
    };
    let end_word = |word: &mut Option<TemplateWord>, tokens: &mut Vec<Token>, at: usize| {
        if let Some(mut w) = word.take() {
            w.end = at;
            tokens.push(Token::Word(w));
        }
    };

    let bytes = template.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        let ch = template[index..].chars().next().unwrap_or('\0');
        let ch_len = ch.len_utf8();
        if ch == ' ' || ch == '\t' {
            end_word(&mut word, &mut tokens, index);
            index += ch_len;
            continue;
        }
        if ch == '\\' && bytes.get(index + 1) == Some(&b'\n') && word.is_none() {
            index += 2;
            continue;
        }
        if ch == '\n' || ch == ';' {
            end_word(&mut word, &mut tokens, index);
            tokens.push(Token::Op(if ch == '\n' { Op::Newline } else { Op::Conn(WorkspaceArtifactConnector::Semi) }));
            index += ch_len;
            continue;
        }
        if ch == '|' {
            end_word(&mut word, &mut tokens, index);
            if bytes.get(index + 1) == Some(&b'|') {
                tokens.push(Token::Op(Op::Conn(WorkspaceArtifactConnector::Or)));
                index += 2;
            } else {
                tokens.push(Token::Op(Op::Pipe));
                index += 1;
            }
            continue;
        }
        if ch == '&' {
            end_word(&mut word, &mut tokens, index);
            if bytes.get(index + 1) != Some(&b'&') {
                return syntax("a lone & (a background job, or |&)");
            }
            tokens.push(Token::Op(Op::Conn(WorkspaceArtifactConnector::And)));
            index += 2;
            continue;
        }
        if word.is_none() {
            let candidates = [
                ("2>/dev/null", WorkspaceArtifactRedirect::ErrToNull),
                (">/dev/null", WorkspaceArtifactRedirect::OutToNull),
                ("2>&1", WorkspaceArtifactRedirect::ErrToOut),
            ];
            let mut matched = None;
            for (text, kind) in candidates {
                if template[index..].starts_with(text) {
                    let after = template[index + text.len()..].chars().next();
                    if is_break(after) {
                        matched = Some((text.len(), kind));
                        break;
                    }
                }
            }
            if let Some((len, kind)) = matched {
                tokens.push(Token::Redirect(kind));
                index += len;
                continue;
            }
        }
        if ch == '{'
            && let Some(cap) = WORKSPACE_ARTIFACT_PLACEHOLDER.captures(&template[index..])
            && let Some(whole) = cap.get(0)
            && whole.start() == 0
        {
            let name = cap.get(1).map_or("", |m| m.as_str()).to_owned();
            let w = word.get_or_insert_with(|| TemplateWord {
                parts: Vec::new(),
                quoted: false,
                unless_files: None,
                start: index,
                end: index,
            });
            w.parts.push(TemplatePart::Param { param: name, slot: None });
            index += whole.end();
            continue;
        }
        if ch == '\'' {
            let Some(rel_close) = template[index + 1..].find('\'') else {
                return syntax("an unclosed ' quote");
            };
            let close = index + 1 + rel_close;
            let text = &template[index + 1..close];
            if WORKSPACE_ARTIFACT_PLACEHOLDER.is_match(text) {
                return quoted_placeholder(text, "single");
            }
            push_text(&mut word, text, index, true);
            if let Some(w) = word.as_mut() {
                w.quoted = true;
            }
            index = close + 1;
            continue;
        }
        if ch == '"' {
            let mut text = String::new();
            let mut at = index + 1;
            let mut closed = false;
            while at < bytes.len() {
                let inner = template[at..].chars().next().unwrap_or('\0');
                if inner == '"' {
                    closed = true;
                    break;
                }
                if inner == '$' {
                    return syntax("$ inside double quotes, which a shell expands");
                }
                if inner == '`' {
                    return syntax("backticks");
                }
                if inner == '\\' {
                    let next = template[at + 1..].chars().next();
                    if !matches!(next, Some('"' | '\\')) {
                        return syntax("a backslash inside double quotes other than \\\" or \\\\");
                    }
                    text.push(next.unwrap_or('\\'));
                    at += 2;
                } else {
                    text.push(inner);
                    at += inner.len_utf8();
                }
            }
            if !closed {
                return syntax("an unclosed \" quote");
            }
            if WORKSPACE_ARTIFACT_PLACEHOLDER.is_match(&text) {
                return quoted_placeholder(&text, "double");
            }
            push_text(&mut word, &text, index, true);
            if let Some(w) = word.as_mut() {
                w.quoted = true;
            }
            index = at + 1;
            continue;
        }
        let ch_str = &template[index..index + ch_len];
        let tilde_blocked = ch == '~'
            && word.as_ref().is_none_or(|w| {
                let last = last_text(w);
                last.ends_with('=') || last.ends_with(':')
            });
        if PLAIN_CHAR.is_match(ch_str) && !tilde_blocked {
            push_text(&mut word, ch_str, index, false);
            index += ch_len;
            continue;
        }
        return syntax(refused_character(ch));
    }
    end_word(&mut word, &mut tokens, bytes.len());

    let mut steps: Vec<TemplateStep> = Vec::new();
    let mut connector = WorkspaceArtifactConnector::Semi;
    let mut pipeline: Vec<TemplateCommand> = Vec::new();
    let mut current = TemplateCommand { words: Vec::new(), redirects: Vec::new() };
    let mut pending: Option<Op> = None;

    let finish_command = |current: &mut TemplateCommand, pipeline: &mut Vec<TemplateCommand>| {
        if current.words.is_empty() {
            return Err(WorkspaceArtifactTemplateProblem {
                kind: TemplateProblemKind::Syntax,
                reason: if !current.redirects.is_empty() {
                    "a redirection without a command".to_owned()
                } else {
                    "an empty command".to_owned()
                },
            });
        }
        pipeline.push(std::mem::replace(current, TemplateCommand { words: Vec::new(), redirects: Vec::new() }));
        Ok(())
    };

    for token in tokens {
        match token {
            Token::Word(w) => {
                current.words.push(w);
                pending = None;
            }
            Token::Redirect(r) => {
                current.redirects.push(r);
                pending = None;
            }
            Token::Op(Op::Newline) => {
                if matches!(
                    pending,
                    Some(Op::Pipe | Op::Conn(WorkspaceArtifactConnector::And | WorkspaceArtifactConnector::Or))
                ) || (current.words.is_empty() && current.redirects.is_empty() && pipeline.is_empty())
                {
                    continue;
                }
                finish_command(&mut current, &mut pipeline)?;
                steps.push(TemplateStep { connector, pipeline: std::mem::take(&mut pipeline) });
                connector = WorkspaceArtifactConnector::Semi;
                pending = None;
            }
            Token::Op(op) => {
                if current.words.is_empty() && current.redirects.is_empty() {
                    return syntax(format!("{} without a command before it", op.as_str()));
                }
                finish_command(&mut current, &mut pipeline)?;
                if let Op::Conn(next_conn) = op {
                    steps.push(TemplateStep { connector, pipeline: std::mem::take(&mut pipeline) });
                    connector = next_conn;
                }
                pending = Some(op);
            }
        }
    }
    if let Some(op @ (Op::Pipe | Op::Conn(WorkspaceArtifactConnector::And | WorkspaceArtifactConnector::Or))) = pending
    {
        return syntax(format!("{} at the end, with no command after it", op.as_str()));
    }
    if !current.words.is_empty() || !current.redirects.is_empty() {
        finish_command(&mut current, &mut pipeline)?;
    }
    if !pipeline.is_empty() {
        steps.push(TemplateStep { connector, pipeline });
    }
    if steps.is_empty() {
        return syntax("an empty command");
    }
    Ok(steps)
}

#[derive(Clone, Copy)]
enum OptVal {
    Attached,
    Next,
    None,
}

struct WrittenOption {
    short: Option<char>,
    long: Option<String>,
    value: OptVal,
}

fn read_options(word: &str, valued: &str) -> Vec<WrittenOption> {
    if word == "-" || word == "--" || !word.starts_with('-') {
        return Vec::new();
    }
    if let Some(rest) = word.strip_prefix("--") {
        let eq = rest.find('=');
        let long = eq.map_or(rest, |i| &rest[..i]).to_lowercase();
        let value = if eq.is_some() { OptVal::Attached } else { OptVal::Next };
        return vec![WrittenOption { short: None, long: Some(long), value }];
    }
    let letters: Vec<char> = word[1..].chars().collect();
    let mut out = Vec::new();
    for (i, &ch) in letters.iter().enumerate() {
        if i == letters.len() - 1 {
            out.push(WrittenOption { short: Some(ch), long: None, value: OptVal::Next });
        } else if valued.contains(ch) {
            out.push(WrittenOption { short: Some(ch), long: None, value: OptVal::Attached });
            break;
        } else {
            out.push(WrittenOption { short: Some(ch), long: None, value: OptVal::None });
        }
    }
    out
}

struct OptionSet<'a> {
    short: &'a str,
    long: &'a [&'a str],
}

fn is_one_of(opt: &WrittenOption, set: &OptionSet<'_>) -> bool {
    if let Some(ch) = opt.short {
        return set.short.contains(ch);
    }
    let name = opt.long.as_deref().unwrap_or("");
    !name.is_empty() && set.long.iter().any(|full| full.starts_with(name))
}

fn option_before(word: Option<&str>, valued: &str) -> Option<WrittenOption> {
    let w = word?;
    let mut opts = read_options(w, valued);
    let last = opts.pop()?;
    matches!(last.value, OptVal::Next).then_some(last)
}

fn writes_option(word: Option<&str>, valued: &str, set: &OptionSet<'_>) -> bool {
    word.is_some_and(|w| read_options(w, valued).iter().any(|opt| is_one_of(opt, set)))
}

fn git_config_key<'a>(after: &'a [Option<&'a str>]) -> Option<(Option<&'a str>, usize)> {
    const GIT_CONFIG_VALUED: OptionSet<'static> =
        OptionSet { short: "f", long: &["file", "blob", "type", "default", "comment", "value"] };
    let mut index = 0usize;
    while index < after.len() {
        let arg = after[index];
        if let Some(a) = arg
            && a.starts_with('-')
        {
            if option_before(Some(a), "f").is_some_and(|opt| is_one_of(&opt, &GIT_CONFIG_VALUED)) {
                index += 2;
                continue;
            }
            index += 1;
            continue;
        }
        if arg.is_none_or(|a| !GIT_CONFIG_VERBS.contains(&a)) {
            return Some((arg, index));
        }
        index += 1;
    }
    None
}

fn git_subcommand<'a>(args: &'a [Option<&'a str>]) -> (Option<&'a str>, usize) {
    let mut index = 0usize;
    while index < args.len() && args[index].is_some_and(|a| ARGUMENT_GIT_GLOBAL_OPTIONS.contains(&a)) {
        index += 1;
    }
    (args.get(index).copied().flatten(), index)
}

fn is_argument_program(program: &str) -> bool {
    program == "git"
        || program == "gh"
        || ARGUMENT_TEXT_PROGRAMS.contains(&program)
        || ARGUMENT_TEST_PROGRAMS.contains(&program)
}

fn command_problem(command: &TemplateCommand) -> Option<WorkspaceArtifactTemplateProblem> {
    let first = command.words.first()?;
    let rest = &command.words[1..];
    let misplaced_as = |word: &TemplateWord, what: &str, fix: &str| {
        let name = placeholder_in(word);
        WorkspaceArtifactTemplateProblem {
            kind: TemplateProblemKind::Misplaced,
            reason: format!("{name} cannot be {what}. {}", fix.replace("{{x}}", &name)),
        }
    };
    let program = match literal(Some(first)) {
        Some(p) => p,
        None => {
            return Some(misplaced_as(
                first,
                "the command itself",
                "Write the program literally; page data may only be its arguments, as in gh pr view {{x}}.",
            ));
        }
    };
    if first.quoted || !PLAIN_PROGRAM.is_match(&program) {
        if !first.quoted && ASSIGNMENT_WORD.is_match(&program) {
            return Some(WorkspaceArtifactTemplateProblem {
                kind: TemplateProblemKind::Syntax,
                reason:
                    "a NAME=value prefix, which a shell reads as a variable for the command (this runner has no shell)"
                        .to_owned(),
            });
        }
        return Some(WorkspaceArtifactTemplateProblem {
            kind: TemplateProblemKind::Program,
            reason: format!("{program}, a program name with quotes, a path or other characters"),
        });
    }
    if SHELL_KEYWORDS.contains(&program.as_str()) {
        return Some(WorkspaceArtifactTemplateProblem {
            kind: TemplateProblemKind::Syntax,
            reason: format!("{program}, a shell keyword (a command with {{{{params}}}} runs without a shell)"),
        });
    }
    if !is_argument_program(&program) {
        return Some(WorkspaceArtifactTemplateProblem { kind: TemplateProblemKind::Program, reason: program });
    }
    let owned_args: Vec<Option<String>> = rest.iter().map(|w| literal(Some(w))).collect();
    let args: Vec<Option<&str>> = owned_args.iter().map(|o| o.as_deref()).collect();
    let prog_err = |reason: String| WorkspaceArtifactTemplateProblem { kind: TemplateProblemKind::Program, reason };

    if program == "git" {
        let (sub, index) = git_subcommand(&args);
        if index >= args.len() {
            return Some(prog_err("git without a subcommand".to_owned()));
        }
        let Some(sub) = sub else {
            return Some(misplaced_as(
                &rest[index],
                "the git subcommand",
                "Write the subcommand literally, as in git show {{x}}.",
            ));
        };
        if sub.starts_with('-') {
            return Some(prog_err(format!("git {sub} before the subcommand")));
        }
        if !ARGUMENT_GIT_SUBCOMMANDS.contains(&sub) {
            return Some(prog_err(format!("git {sub}")));
        }
        let after = &args[index + 1..];
        if sub == "remote" && !after.iter().all(|a| matches!(a, Some("-v" | "--verbose"))) {
            return Some(prog_err("git remote other than git remote -v".to_owned()));
        }
        if sub == "worktree" {
            let first_after = after.first().copied().flatten();
            if !matches!(first_after, Some("list" | "add" | "remove")) {
                if first_after.is_none() && !after.is_empty() {
                    return Some(misplaced_as(
                        &rest[index + 1],
                        "the git worktree verb",
                        "Write list, add or remove literally, as in git worktree add -b {{x}} ../review.",
                    ));
                }
                return Some(prog_err(format!("git worktree {}", first_after.unwrap_or("")).trim().to_owned()));
            }
        }
        if after.iter().any(|&arg| writes_option(arg, "", &OptionSet { short: "", long: &["no-index"] })) {
            return Some(prog_err(format!("git {sub} --no-index, which reads files outside the repository")));
        }
        if sub == "config" {
            if after
                .iter()
                .any(|&arg| arg == Some("edit") || writes_option(arg, "f", &OptionSet { short: "e", long: &["edit"] }))
            {
                return Some(prog_err("git config edit, which opens an editor".to_owned()));
            }
            if let Some((Some(key), _)) = git_config_key(after)
                && !SAFE_GIT_CONFIG_KEY.is_match(key)
            {
                return Some(prog_err(format!("git config {key}")));
            }
        }
        return None;
    }

    if program == "gh" {
        let group = args.first().copied().flatten();
        let verb = args.get(1).copied().flatten();
        if group.is_none() && !rest.is_empty() {
            return Some(misplaced_as(
                &rest[0],
                "the gh command",
                "Write the command and its verb literally, as in gh pr view {{x}}.",
            ));
        }
        if let Some(g) = group
            && ARGUMENT_GH_COMMANDS.contains(&g)
        {
            return None;
        }
        let verbs = group.and_then(|g| ARGUMENT_GH_VERBS.iter().find(|(k, _)| *k == g).map(|(_, v)| *v));
        let (Some(g), Some(verbs)) = (group, verbs) else {
            return Some(prog_err(if group == Some("api") {
                "gh api, which can send any request".to_owned()
            } else {
                format!("gh {}", group.unwrap_or("")).trim().to_owned()
            }));
        };
        if verb.is_none() && rest.len() > 1 {
            return Some(misplaced_as(
                &rest[1],
                &format!("the gh {g} verb"),
                &format!("Write the verb literally, as in gh {g} {} {{{{x}}}}.", verbs[0]),
            ));
        }
        if verb.is_none_or(|v| !verbs.contains(&v)) {
            return Some(prog_err(format!("gh {g} {}", verb.unwrap_or("")).trim().to_owned()));
        }
        return None;
    }

    let starts = match program.as_str() {
        "sort" => Some(OptionSet { short: "", long: &["compress-program"] }),
        "rg" => Some(OptionSet { short: "", long: &["pre", "hostname-bin"] }),
        _ => None,
    };
    if let Some(set) = starts
        && let Some(Some(written)) = args.iter().find(|&&arg| writes_option(arg, "", &set))
    {
        return Some(prog_err(format!("{program} {written}, which runs a program")));
    }
    None
}

fn placeholder_slot(program: &str, args: &[Option<&str>], at: usize, word: &TemplateWord) -> SlotLookup {
    if program == "jq" {
        return jq_slot(args, at);
    }
    if program == "gh" {
        let group = args.first().copied().flatten().unwrap_or("");
        let verb = args.get(1).copied().flatten().unwrap_or("");
        let alone = ARGUMENT_GH_COMMANDS.contains(&group);
        let key = if alone { group.to_owned() } else { format!("{group} {verb}") };
        let Some(spec) = gh_slot_spec(&key) else {
            return SlotLookup::Problem(format!("to gh {key}"));
        };
        return locate_slot(spec, args, if alone { 1 } else { 2 }, at);
    }
    if program == "git" {
        let (sub_opt, sub_idx) = git_subcommand(args);
        let sub = sub_opt.unwrap_or("");
        if sub == "config" {
            let found = git_config_key(&args[sub_idx + 1..]);
            let value_pos = found.and_then(|(k, idx)| k.map(|_| idx + sub_idx + 2));
            if value_pos != Some(at) {
                return SlotLookup::Problem("as a git config key, option or option value. git config takes page data only as the value right after a key written literally (git config user.name {{name}}).".to_owned());
            }
            let key = found.and_then(|(k, _)| k).unwrap_or("");
            if !SAFE_GIT_CONFIG_KEY.is_match(key) {
                return SlotLookup::Problem(format!(
                    "as a value for git config {key}, which git may run or read as configuration."
                ));
            }
            return SlotLookup::Slot {
                slot: Slot {
                    rule: SlotRule::Text,
                    dash: false,
                    remote: false,
                    blob: false,
                    ref_only: false,
                    file_too: false,
                    search: false,
                    stash: false,
                },
                value_for: None,
            };
        }
        let Some(spec) = git_slot_spec(sub) else {
            return SlotLookup::Problem(format!("to git {sub}"));
        };
        let found = locate_slot(spec, args, sub_idx + 1, at);
        if matches!(found, SlotLookup::Slot { .. })
            && matches!(sub, "push" | "fetch" | "pull")
            && let Some(TemplatePart::Text { text, .. }) = word.parts.first()
            && text.starts_with(':')
        {
            return SlotLookup::Problem(format!("joined after :, where git {sub} deletes the branch it names"));
        }
        return found;
    }
    let Some(spec) = program_slot_spec(program) else {
        return SlotLookup::Problem(format!("to {program}"));
    };
    locate_slot(spec, args, 0, at)
}

fn joined_problem(word: &TemplateWord, program: &str, args: &[Option<&str>], at: usize) -> Option<String> {
    if word.parts.len() == 1 {
        return None;
    }
    let before = if at > 0 { args[at - 1] } else { None };
    let name = placeholder_in(word);
    if word.quoted {
        return Some(format!(
            "{name} cannot be joined to quoted text. Join it only to plain unquoted text, as in git show HEAD:{name}, or make it a word of its own."
        ));
    }
    if !word.parts.iter().all(|part| match part {
        TemplatePart::Text { text, .. } => JOINED_TEXT.is_match(text),
        TemplatePart::Param { .. } => true,
    }) {
        return Some(format!(
            "{name} cannot be part of a word with characters other than letters, digits and _ . , : @ % + / = ^ ~ -. Join it only to such plain text, as in git show HEAD:{name}."
        ));
    }
    if let Some(TemplatePart::Text { text: head, .. }) = word.parts.first() {
        if head == "-" {
            return Some(format!(
                "{name} cannot follow a bare -, where the program would read the value as options. The number needs its option as a separate word, for example -n {name}."
            ));
        }
        let plus =
            if program == "tail" { TAIL_PLUS.captures(head).and_then(|c| c.get(1)).map(|m| m.as_str()) } else { None };
        let tail_option = plus.or_else(|| {
            if program == "tail" && head == "+" && matches!(before, Some("-n" | "--lines" | "-c" | "--bytes")) {
                before
            } else {
                None
            }
        });
        if let Some(opt) = tail_option {
            let unit = if opt == "-n" || opt == "--lines" { "line" } else { "byte" };
            return Some(format!(
                "{name} cannot follow + there: use {opt} {name} (last N {unit}s); starting from {unit} N with page data is not supported."
            ));
        }
        if head.starts_with('-') {
            let option = head.split('=').next().unwrap_or(head.as_str());
            let spec = if program == "git" {
                git_subcommand(args).0.and_then(git_slot_spec)
            } else if program == "gh" {
                None
            } else {
                program_slot_spec(program)
            };
            let lone_owned: String;
            let lone = if option.starts_with('-') && !option.starts_with("--") && option.len() >= 2 {
                lone_owned = format!("-{}", option.chars().last().unwrap_or(' '));
                lone_owned.as_str()
            } else {
                option
            };
            if let Some(fixed) = spec.and_then(|s| joined_only_form(s, lone)) {
                return Some(format!(
                    "{name} cannot be joined to the option {lone}: page data cannot fill {lone}, which takes its value only joined to it. Write {}.",
                    fixed.replace("{{n}}", &name)
                ));
            }
            let mut apart: Vec<Option<&str>> = Vec::with_capacity(args.len() + 1);
            apart.extend_from_slice(&args[..at]);
            apart.push(Some(option));
            apart.push(None);
            apart.extend_from_slice(&args[at + 1..]);
            let alone = TemplateWord {
                parts: word.parts.iter().filter(|p| matches!(p, TemplatePart::Param { .. })).cloned().collect(),
                quoted: false,
                unless_files: None,
                start: word.start,
                end: word.end,
            };
            return match placeholder_slot(program, &apart, at + 1, &alone) {
                SlotLookup::Problem(problem) => Some(format!(
                    "{name} cannot be joined to the option {option}, and page data may not be passed {problem}"
                )),
                SlotLookup::Slot { value_for: None, .. } => Some(format!(
                    "{name} cannot be joined to the option {option}: page data cannot fill its value, and as a separate word {program} would read {name} as an argument of its own, not as {option}'s value. Write the option with a fixed value, or leave it out."
                )),
                SlotLookup::Slot { value_for: Some(_), .. } => Some(format!(
                    "{name} cannot be joined to the option {option}. Pass it as a separate word: {option} {name}."
                )),
            };
        }
        if head.starts_with('+') || head.starts_with('@') {
            let lead = head.chars().next().unwrap_or('+');
            return Some(format!(
                "{name} cannot follow {lead}, which programs read as a command or a file to load. Make it a word of its own."
            ));
        }
    }
    None
}

fn blob_start(text: &str, word_start: bool) -> usize {
    if word_start && let Some(m) = STAGE_PREFIX.find(text) {
        return m.end();
    }
    text.find(':').map_or(0, |i| i + 1)
}

fn read_blob_path(word: &mut TemplateWord, sub: &str) -> Option<String> {
    if matches!(sub, "push" | "fetch" | "pull") {
        return None;
    }
    let colon =
        word.parts.iter().position(|part| matches!(part, TemplatePart::Text { text, .. } if text.contains(':')))?;
    if !word.parts[colon + 1..].iter().any(|p| matches!(p, TemplatePart::Param { .. })) {
        return None;
    }
    let (head_param, head_rule) = word.parts.iter().find_map(|p| match p {
        TemplatePart::Param { param, slot } => Some((param.clone(), slot.map(|s| s.rule))),
        TemplatePart::Text { .. } => None,
    })?;
    if !matches!(head_rule, Some(SlotRule::Rev | SlotRule::Path)) {
        return None;
    }
    let (part_text, part_at) = match &word.parts[colon] {
        TemplatePart::Text { text, at, .. } => (text.clone(), *at),
        TemplatePart::Param { .. } => return None,
    };
    let Some(part_at) = part_at else {
        return Some(
            "write the REV: before a file placeholder without quotes or backslashes, as in git show HEAD:{{file}}"
                .to_owned(),
        );
    };
    if colon == 0
        && part_text == ":"
        && word.parts[1..].iter().any(|later| matches!(later, TemplatePart::Text { text, .. } if text.contains(':')))
    {
        let file_param = word
            .parts
            .iter()
            .rev()
            .find_map(|p| match p {
                TemplatePart::Param { param, .. } => Some(param.as_str()),
                TemplatePart::Text { .. } => None,
            })
            .unwrap_or("file");
        return Some(format!(
            "{{{{{head_param}}}}} as the index stage of :N:path, which git would read as part of the file name. Write the stage (0 to 3) literally, as in git show :0:{{{{{file_param}}}}}."
        ));
    }
    for (idx, later) in word.parts.iter_mut().enumerate() {
        if let TemplatePart::Param { slot, .. } = later {
            *slot = Some(if idx > colon {
                Slot {
                    rule: SlotRule::Path,
                    dash: false,
                    remote: false,
                    blob: true,
                    ref_only: false,
                    file_too: false,
                    search: false,
                    stash: false,
                }
            } else {
                Slot {
                    rule: SlotRule::Rev,
                    dash: false,
                    remote: false,
                    blob: false,
                    ref_only: false,
                    file_too: false,
                    search: false,
                    stash: false,
                }
            });
        }
    }
    let split = blob_start(&part_text, colon == 0);
    let rest = &part_text[split..];
    if rest.starts_with("./") {
        return None;
    }
    let mut inserted = vec![
        TemplatePart::Text { text: part_text[..split].to_owned(), at: Some(part_at), inserted_at: None },
        TemplatePart::Text { text: "./".to_owned(), at: None, inserted_at: Some(part_at + split) },
    ];
    if !rest.is_empty() {
        inserted.push(TemplatePart::Text { text: rest.to_owned(), at: Some(part_at + split), inserted_at: None });
    }
    word.parts.splice(colon..=colon, inserted);
    None
}

fn end_refs(command: &mut TemplateCommand, template: &str) -> Option<String> {
    let mut last: Option<usize> = None;
    for (idx, word) in command.words.iter().enumerate() {
        if word.parts.iter().any(|p| matches!(p, TemplatePart::Param { slot: Some(s), .. } if s.ref_only)) {
            last = Some(idx);
        }
    }
    let last = last?;
    if literal(command.words.first()).as_deref() != Some("git") {
        return None;
    }
    let owned_args: Vec<Option<String>> = command.words[1..].iter().map(|w| literal(Some(w))).collect();
    let args: Vec<Option<&str>> = owned_args.iter().map(|o| o.as_deref()).collect();
    let (sub_opt, sub_idx) = git_subcommand(&args);
    let sub = sub_opt?;
    let spec = git_slot_spec(sub)?;
    let (end_at, option_after) = revisions_end(spec, &args, sub_idx + 1, last - 1);
    let written = |word: &TemplateWord| &template[word.start..word.end];
    let option_str = |at: OptionWords| {
        command.words[at.index + 1..at.index + 1 + at.words].iter().map(written).collect::<Vec<_>>().join(" ")
    };
    if let Some(opt_after) = option_after {
        let name = written(&command.words[last]);
        let moved = option_str(opt_after);
        let noun = if opt_after.words > 1 { "file names" } else { "a file name" };
        return Some(format!(
            "{moved} is written after the files of git {sub}. Aiden adds -- before the files so git reads {name} only as a revision, and git would then read {moved} as {noun}. Write {moved} before {name}."
        ));
    }
    let at = command.words[end_at].end;
    let rev_indices: Vec<usize> = command
        .words
        .iter()
        .enumerate()
        .filter_map(|(i, w)| {
            w.parts.iter().any(|p| matches!(p, TemplatePart::Param { slot: Some(s), .. } if s.ref_only)).then_some(i)
        })
        .collect();
    let either = rev_indices.iter().all(|&i| {
        command.words[i].parts.iter().any(|p| matches!(p, TemplatePart::Param { slot: Some(s), .. } if s.file_too))
    });
    if either
        && let Some(&first_rev) = rev_indices.first()
        && let Some(after) = option_after_file(spec, &args, sub_idx + 1, first_rev - 1)
    {
        let value = written(&command.words[first_rev]);
        let moved = option_str(after);
        return Some(format!(
            "{moved} is written after {value}. git {sub} reads {value} as a file when it names one in the workspace, and reads no option after a file. Write {moved} before {value}."
        ));
    }
    command.words.insert(
        end_at + 1,
        TemplateWord {
            parts: vec![TemplatePart::Text { text: "--".to_owned(), at: None, inserted_at: Some(at) }],
            quoted: false,
            unless_files: either.then_some(rev_indices),
            start: at,
            end: at,
        },
    );
    None
}

/// `checkWorkspaceArtifactTemplate`.
pub fn check_workspace_artifact_template(
    template: &str,
) -> Result<Vec<TemplateStep>, WorkspaceArtifactTemplateProblem> {
    let mut steps = parse_template(template)?;
    for step in &mut steps {
        for command in &mut step.pipeline {
            if let Some(problem) = command_problem(command) {
                return Err(problem);
            }
            let program = literal(command.words.first()).unwrap_or_default();
            let owned_args: Vec<Option<String>> = command.words[1..].iter().map(|w| literal(Some(w))).collect();
            let args: Vec<Option<&str>> = owned_args.iter().map(|o| o.as_deref()).collect();
            let git_sub = if program == "git" { git_subcommand(&args).0.map(str::to_owned) } else { None };
            for at in 0..args.len() {
                if args[at].is_some() {
                    continue;
                }
                let word = &mut command.words[at + 1];
                if let Some(joined) = joined_problem(word, &program, &args, at) {
                    return Err(WorkspaceArtifactTemplateProblem {
                        kind: TemplateProblemKind::Misplaced,
                        reason: joined,
                    });
                }
                let slot = match placeholder_slot(&program, &args, at, word) {
                    SlotLookup::Slot { slot, .. } => slot,
                    SlotLookup::Problem(reason) => {
                        return Err(WorkspaceArtifactTemplateProblem { kind: TemplateProblemKind::Slot, reason });
                    }
                };
                for part in &mut word.parts {
                    if let TemplatePart::Param { slot: s, .. } = part {
                        *s = Some(slot);
                    }
                }
                if let Some(ref sub) = git_sub
                    && let Some(blob_err) = read_blob_path(word, sub)
                {
                    return Err(WorkspaceArtifactTemplateProblem { kind: TemplateProblemKind::Slot, reason: blob_err });
                }
            }
            if !args.contains(&Some("--"))
                && let Some(ended) = end_refs(command, template)
            {
                return Err(WorkspaceArtifactTemplateProblem { kind: TemplateProblemKind::Misplaced, reason: ended });
            }
        }
    }
    Ok(steps)
}

/// `workspaceArtifactTemplateHasParams`.
pub fn workspace_artifact_template_has_params(template: &str) -> bool {
    WORKSPACE_ARTIFACT_PLACEHOLDER.is_match(template)
}

const OUTSIDE_PATHS: &str = "no absolute path, drive letter (C:), home folder (~ or ~/…), or .. that leads out of it";

fn stays_inside(path: &str) -> bool {
    if path.starts_with('/') || path.starts_with('\\') {
        return false;
    }
    if path == "~" || path.starts_with("~/") || path.starts_with("~\\") {
        return false;
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    let mut depth: isize = 0;
    for segment in path.split(['/', '\\']) {
        if segment == ".." {
            depth -= 1;
        } else if !segment.is_empty() && segment != "." {
            depth += 1;
        }
        if depth < 0 {
            return false;
        }
    }
    true
}

fn git_file_fits(filled: &str) -> bool {
    !filled.is_empty() && !filled.starts_with('-') && !filled.contains(':') && stays_inside(filled)
}

fn filled_word(word: &TemplateWord, value: &dyn Fn(&str) -> String) -> String {
    let mut out = String::new();
    for part in &word.parts {
        match part {
            TemplatePart::Text { text, .. } => out.push_str(text),
            TemplatePart::Param { param, .. } => out.push_str(&value(param)),
        }
    }
    out
}

fn left_out(command: &TemplateCommand, word: &TemplateWord, value: &dyn Fn(&str) -> String) -> bool {
    let Some(ref indices) = word.unless_files else {
        return false;
    };
    indices.iter().all(|&idx| git_file_fits(&filled_word(&command.words[idx], value)))
}

fn ref_problem(text: &str, remote: bool) -> Option<&'static str> {
    if text.is_empty() {
        return Some("it is empty");
    }
    if text.starts_with('-') || text.starts_with('+') {
        return Some("no leading - or + (git reads them as an option or a forced push)");
    }
    if text.contains(':') {
        return Some("no : (git reads it as a mapping that renames or deletes a ref)");
    }
    if text.chars().any(|c| {
        let code = c as u32;
        code <= 0x20 || code == 0x7f || matches!(c, '*' | '?' | '[' | '\\' | '^' | '~')
    }) {
        return Some("no spaces, control characters or * ? [ \\ ^ ~ (globs and revision syntax)");
    }
    if text.contains("..") || text.contains("@{") || text == "@" {
        return Some("no .., @{ or a lone @ (revision syntax)");
    }
    if text.starts_with('/') || text.ends_with('/') || text.contains("//") {
        return Some("no leading, trailing or doubled /");
    }
    if text.split('/').any(|c| c.starts_with('.') || c.ends_with(".lock")) || text.ends_with('.') {
        return Some("no part that starts with . or ends with .lock, and no trailing . (git reads . as a path)");
    }
    if remote && text.starts_with("refs/") {
        return Some("no full refs/… name, which could name any ref on the other side; write the branch name alone");
    }
    None
}

fn rev_problem(text: &str) -> Option<&'static str> {
    if text.is_empty() {
        return Some("it is empty");
    }
    if text.starts_with('-') || text.starts_with('+') {
        return Some("no leading - or + (git reads them as an option)");
    }
    if text.contains(':') {
        return Some(
            "no : (git reads REV:path as a file from the repository root; write the file as its own value, as in git show HEAD:{{file}})",
        );
    }
    if text.chars().any(|c| {
        let code = c as u32;
        code <= 0x20 || code == 0x7f || matches!(c, '*' | '?' | '[' | '\\')
    }) {
        return Some("no spaces, control characters or * ? [ \\ (globs)");
    }
    if text.starts_with('.') || text.starts_with('/') {
        return Some("no leading . or / (git reads it as a path)");
    }
    None
}

fn blob_path(word: &TemplateWord, value: &dyn Fn(&str) -> String) -> String {
    let mut written = String::new();
    for part in &word.parts {
        match part {
            TemplatePart::Text { text, inserted_at, .. } => {
                if inserted_at.is_none() {
                    written.push_str(text);
                }
            }
            TemplatePart::Param { param, .. } => written.push_str(&value(param)),
        }
    }
    let word_start = matches!(word.parts.first(), Some(TemplatePart::Text { .. }));
    written[blob_start(&written, word_start)..].to_owned()
}

/// `workspaceArtifactValueProblem`.
pub fn workspace_artifact_value_problem(steps: &[TemplateStep], value: &dyn Fn(&str) -> String) -> Option<String> {
    for step in steps {
        for command in &step.pipeline {
            let git = literal(command.words.first()).as_deref() == Some("git");
            for word in &command.words {
                let params: Vec<(&str, Option<Slot>)> = word
                    .parts
                    .iter()
                    .filter_map(|p| match p {
                        TemplatePart::Param { param, slot } => Some((param.as_str(), *slot)),
                        TemplatePart::Text { .. } => None,
                    })
                    .collect();
                if params.is_empty() {
                    continue;
                }
                let name = params[0].0;
                let filled = filled_word(word, value);
                let slot = params[0].1.unwrap_or(Slot {
                    rule: SlotRule::Text,
                    dash: false,
                    remote: false,
                    blob: false,
                    ref_only: false,
                    file_too: false,
                    search: false,
                    stash: false,
                });
                if filled.starts_with('-') && !(word.parts.len() == 1 && slot.dash) {
                    return Some(format!(
                        "{name} cannot start with \"-\" there: the program would read it as an option. Pass such a value as an option's value (git commit -m {{{{msg}}}}, grep -e {{{{pattern}}}}, gh pr create --body {{{{body}}}}), or leave the \"-\" out."
                    ));
                }
                for &(param, part_slot) in &params {
                    let text = value(param);
                    let rule = part_slot.map_or(SlotRule::Text, |s| s.rule);
                    if rule == SlotRule::Number && (text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit())) {
                        return Some(format!("{param} must be a whole number there."));
                    }
                    if rule == SlotRule::Ref
                        && !(part_slot.is_some_and(|s| s.stash) && STASH_NAME.is_match(&filled))
                        && let Some(problem) = ref_problem(&text, part_slot.is_some_and(|s| s.remote))
                    {
                        let expected = if part_slot.is_some_and(|s| s.stash) {
                            "a stash name (stash@{n} or n) or a branch or tag name"
                        } else {
                            "a branch or tag name"
                        };
                        return Some(format!("{param} must be {expected} there: {problem}."));
                    }
                    if rule == SlotRule::Rev
                        && let Some(problem) = rev_problem(&text)
                    {
                        if part_slot.is_some_and(|s| s.file_too) {
                            if !git_file_fits(&filled) {
                                return Some(format!(
                                    "{param} must be a git revision or a file inside the workspace there: as a revision, {problem}; as a file, {OUTSIDE_PATHS}, and no :."
                                ));
                            }
                        } else {
                            return Some(format!("{param} must be a git revision there: {problem}."));
                        }
                    }
                    if rule == SlotRule::Path && git && text.contains(':') {
                        return Some(format!(
                            "{param} must name a file inside the workspace: no :, which git reads as pathspec magic (:/) or a file at a revision (HEAD:path), both of which reach past the workspace."
                        ));
                    }
                    if rule == SlotRule::Target
                        && (text.starts_with('-') || text.starts_with('+') || text.contains(':') || text.contains('@'))
                    {
                        return Some(format!(
                            "{param} must be a number or a branch-like name there: no leading - or +, and no :, @ or ://, which gh reads as another repository or a URL."
                        ));
                    }
                }
                if slot.search && SEARCH_QUALIFIER.is_match(&filled).unwrap_or(false) {
                    return Some(format!(
                        "{name} cannot hold a repo:, org:, user: or owner: qualifier there: it would search past this repository."
                    ));
                }
                if slot.rule == SlotRule::Path && !stays_inside(&filled) {
                    return Some(format!("{name} must name a file inside the workspace: {OUTSIDE_PATHS}."));
                }
                if let Some((blob_name, _)) = params.iter().find(|(_, s)| s.is_some_and(|s| s.blob))
                    && !stays_inside(&blob_path(word, value))
                {
                    return Some(format!("{blob_name} must name a file inside the workspace: {OUTSIDE_PATHS}."));
                }
            }
        }
    }
    None
}

/// `fillWorkspaceArtifactTemplate`.
pub fn fill_workspace_artifact_template(
    steps: &[TemplateStep],
    value: &dyn Fn(&str) -> String,
) -> Vec<WorkspaceArtifactArgvStep> {
    steps
        .iter()
        .map(|step| WorkspaceArtifactArgvStep {
            connector: step.connector,
            pipeline: step
                .pipeline
                .iter()
                .map(|command| {
                    let mut file_word_indices: Vec<usize> = Vec::new();
                    for word in &command.words {
                        if left_out(command, word, value)
                            && let Some(ref indices) = word.unless_files
                        {
                            file_word_indices.extend(indices.iter().copied());
                        }
                    }
                    let mut argv = Vec::new();
                    let mut paths = Vec::new();
                    for (orig_idx, word) in command.words.iter().enumerate() {
                        if left_out(command, word, value) {
                            continue;
                        }
                        let out_idx = argv.len();
                        let is_path = file_word_indices.contains(&orig_idx)
                            || word.parts.iter().any(|p| {
                                matches!(p, TemplatePart::Param { slot: Some(s), .. } if s.rule == SlotRule::Path && !s.blob)
                            });
                        if is_path {
                            paths.push(out_idx);
                        }
                        argv.push(filled_word(word, value));
                    }
                    let env = (literal(command.words.first()).as_deref() == Some("git")).then(|| {
                        let mut map = HashMap::new();
                        map.insert("GIT_LITERAL_PATHSPECS".to_owned(), "1".to_owned());
                        map
                    });
                    WorkspaceArtifactArgvCommand {
                        argv,
                        redirects: command.redirects.clone(),
                        paths: (!paths.is_empty()).then_some(paths),
                        env,
                    }
                })
                .collect(),
        })
        .collect()
}

/// `previewWorkspaceArtifactTemplate`.
pub fn preview_workspace_artifact_template(
    template: &str,
    steps: &[TemplateStep],
    value: &dyn Fn(&str) -> String,
    quote: &dyn Fn(&str) -> String,
) -> String {
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for cap in WORKSPACE_ARTIFACT_PLACEHOLDER.captures_iter(template) {
        if let (Some(whole), Some(name)) = (cap.get(0), cap.get(1)) {
            edits.push((whole.start(), whole.end(), quote(&value(name.as_str()))));
        }
    }
    for step in steps {
        for command in &step.pipeline {
            if let Some(first) = command.words.first()
                && literal(Some(first)).as_deref() == Some("git")
            {
                edits.push((first.start, first.start, "GIT_LITERAL_PATHSPECS=1 ".to_owned()));
            }
            for word in &command.words {
                if left_out(command, word, value) {
                    continue;
                }
                let added = word.parts.iter().all(|p| matches!(p, TemplatePart::Text { inserted_at: Some(_), .. }));
                for part in &word.parts {
                    if let TemplatePart::Text { text, inserted_at: Some(at), .. } = part {
                        let insertion = if added { format!(" {text}") } else { text.clone() };
                        edits.push((*at, *at, insertion));
                    }
                }
            }
        }
    }
    edits.sort_by_key(|(at, end, _)| (*at, end - at));
    let mut out = String::new();
    let mut from = 0usize;
    for (at, end, text) in edits {
        if at >= from {
            out.push_str(&template[from..at]);
            out.push_str(&text);
            from = end;
        }
    }
    out.push_str(&template[from..]);
    out
}
