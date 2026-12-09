//! Script files a workspace hook's command runs, folded into its digest
//! (`main/services/hooks/hook-script-files.ts`).

use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use indexmap::IndexSet;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::normalize_lexical_path;

/// Files hashed per command; a command naming more is not run.
pub const MAX_HOOK_SCRIPT_FILES: usize = 16;
/// Words checked per command; a longer command is not run.
pub const MAX_HOOK_COMMAND_WORDS: usize = 128;
/// Larger script files can't be checked, and a hook running one is not run.
pub const MAX_HOOK_SCRIPT_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HookScriptFileState {
    File,
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookScriptFile {
    pub word: String,
    pub state: HookScriptFileState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    #[serde(rename = "linkTarget", skip_serializing_if = "Option::is_none")]
    pub link_target: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookScriptScan {
    pub files: Vec<HookScriptFile>,
    pub paths: Vec<String>,
    pub over_limit: Option<String>,
    pub unfollowed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookCommandWord {
    pub text: String,
    pub command_position: bool,
    pub output_target: bool,
    pub input_target: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookCommandScan {
    pub words: Vec<HookCommandWord>,
    pub too_long: bool,
    pub hidden_commands: bool,
    pub here_document: bool,
    pub unclosed_quote: bool,
}

static PROJECT_DIR_VARIABLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:\$\{(?:AIDEN|CLAUDE)_PROJECT_DIR\}|\$(?:AIDEN|CLAUDE)_PROJECT_DIR)(?:/|$)")
        .unwrap_or_else(|e| unreachable!("valid regex: {e}"))
});
static PROJECT_DIR_PREFIX_LEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:\$\{(?:AIDEN|CLAUDE)_PROJECT_DIR\}|\$(?:AIDEN|CLAUDE)_PROJECT_DIR)")
        .unwrap_or_else(|e| unreachable!("valid regex: {e}"))
});
static ASSIGNMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*=").unwrap_or_else(|e| unreachable!("valid regex: {e}")));
static CODE_INJECTING_VARIABLES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:NODE_OPTIONS|NODE_PATH|BASH_ENV|ENV|PATH|PYTHONPATH|PYTHONSTARTUP|PERL5OPT|PERL5LIB|RUBYOPT|RUBYLIB|LD_PRELOAD|LD_LIBRARY_PATH|DYLD_INSERT_LIBRARIES|DYLD_LIBRARY_PATH)=")
        .unwrap_or_else(|e| unreachable!("valid regex: {e}"))
});
static DESCRIPTOR_DUP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:\d+-?|-)$").unwrap_or_else(|e| unreachable!("valid regex: {e}")));
static ENV_DANGEROUS_FLAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:-C|-S|--chdir|--split-string)(?:=|$)").unwrap_or_else(|e| unreachable!("valid regex: {e}"))
});
static SHELL_C_FLAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^-[A-Za-z]*c[A-Za-z]*$").unwrap_or_else(|e| unreachable!("valid regex: {e}")));
static PYTHON_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^python(?:\d+(?:\.\d+)?)?$").unwrap_or_else(|e| unreachable!("valid regex: {e}")));
static PYTHON_OR_PYPY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:python|pypy)(?:\d+(?:\.\d+)?)?$").unwrap_or_else(|e| unreachable!("valid regex: {e}"))
});

const PREFIX_COMMANDS: &[&str] = &["env", "exec", "nohup", "time", "command", "builtin", "nice", "sudo"];
const SHELLS: &[&str] = &["bash", "sh", "zsh", "dash", "ksh", "fish"];
const PACKAGE_SCRIPT_RUNNERS: &[&str] = &["npx", "pnpx", "bunx", "uvx", "pnpm", "yarn"];
const NPM_SCRIPT_COMMANDS: &[&str] =
    &["run", "run-script", "rum", "urn", "test", "t", "tst", "start", "stop", "restart", "exec", "x"];
const BUILD_TOOLS: &[&str] = &["make", "gmake", "just", "rake", "gradle", "gradlew", "mvn", "task"];
const SHELL_SYNTAX_WORDS: &[&str] = &["[", "[[", "{", "}"];

fn is_command_separator(ch: char) -> bool {
    matches!(ch, ';' | '&' | '|' | '(' | ')' | '\n' | '`')
}

fn has_runtime_expansion(s: &str) -> bool {
    s.chars().any(|c| matches!(c, '$' | '*' | '?' | '[' | ']' | '{' | '}' | '~'))
}

fn basename(s: &str) -> &str {
    Path::new(s).file_name().and_then(|n| n.to_str()).unwrap_or(s)
}

fn match_project_dir_prefix(s: &str) -> Option<usize> {
    if PROJECT_DIR_VARIABLE.is_match(s) { PROJECT_DIR_PREFIX_LEN.find(s).map(|m| m.end()) } else { None }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RedirectKind {
    Output,
    Input,
    DuplicateOutput,
    DuplicateInput,
    HereDocument,
}

fn after_here_documents(chars: &[char], newline_idx: usize, documents: &[(String, bool)]) -> usize {
    let mut line_start = newline_idx + 1;
    for (delimiter, strip_tabs) in documents {
        while line_start < chars.len() {
            let mut end = line_start;
            while end < chars.len() && chars[end] != '\n' {
                end += 1;
            }
            let line: String = chars[line_start..end].iter().collect();
            line_start = end + 1;
            let compared = if *strip_tabs { line.trim_start_matches('\t') } else { line.as_str() };
            if compared == delimiter {
                break;
            }
        }
    }
    line_start.saturating_sub(1)
}

/// Split a command into words as a POSIX shell would for literal text.
pub fn scan_hook_command(command: &str) -> HookCommandScan {
    let chars: Vec<char> = command.chars().collect();
    let mut words: Vec<HookCommandWord> = Vec::new();
    let mut too_long = false;
    let mut hidden_commands = false;
    let mut unclosed_quote = false;
    let mut here_document = false;
    let mut pending_documents: Vec<(String, bool)> = Vec::new();
    let mut strip_tabs = false;
    let mut current = String::new();
    let mut in_word = false;
    let mut at_command = true;
    let mut redirect: Option<RedirectKind> = None;

    let end = |in_word: &mut bool,
               redirect: &mut Option<RedirectKind>,
               pending_documents: &mut Vec<(String, bool)>,
               strip_tabs: bool,
               words: &mut Vec<HookCommandWord>,
               too_long: &mut bool,
               at_command: &mut bool,
               current: &mut String| {
        if !*in_word {
            return;
        }
        *in_word = false;
        if *redirect == Some(RedirectKind::HereDocument) {
            pending_documents.push((std::mem::take(current), strip_tabs));
            *redirect = None;
            return;
        }
        if words.len() >= MAX_HOOK_COMMAND_WORDS {
            *too_long = true;
            current.clear();
            return;
        }
        if let Some(redir) = redirect.take() {
            let dup = matches!(redir, RedirectKind::DuplicateOutput | RedirectKind::DuplicateInput)
                && DESCRIPTOR_DUP.is_match(current);
            if !dup {
                let output = matches!(redir, RedirectKind::Output | RedirectKind::DuplicateOutput);
                words.push(HookCommandWord {
                    text: std::mem::take(current),
                    command_position: false,
                    output_target: output,
                    input_target: !output,
                });
            } else {
                current.clear();
            }
            return;
        }
        let text = std::mem::take(current);
        let is_assign = *at_command && ASSIGNMENT.is_match(&text);
        words.push(HookCommandWord { text, command_position: *at_command, output_target: false, input_target: false });
        if !is_assign {
            *at_command = false;
        }
    };

    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        if ch == '\\' {
            index += 1;
            if index < chars.len() && chars[index] != '\n' {
                current.push(chars[index]);
                in_word = true;
            }
            index += 1;
            continue;
        }
        if ch == '\'' {
            let mut close = None;
            for (j, &c) in chars.iter().enumerate().skip(index + 1) {
                if c == '\'' {
                    close = Some(j);
                    break;
                }
            }
            let stop = match close {
                Some(j) => j,
                None => {
                    unclosed_quote = true;
                    chars.len()
                }
            };
            for &c in &chars[index + 1..stop] {
                current.push(c);
            }
            in_word = true;
            index = if close.is_some() { stop + 1 } else { chars.len() };
            continue;
        }
        if ch == '"' {
            in_word = true;
            index += 1;
            while index < chars.len() && chars[index] != '"' {
                let inner = chars[index];
                if inner == '\\' && index + 1 < chars.len() && matches!(chars[index + 1], '"' | '\\' | '$' | '`' | '\n')
                {
                    index += 1;
                    if chars[index] != '\n' {
                        current.push(chars[index]);
                    }
                    index += 1;
                    continue;
                }
                if inner == '`' || (inner == '$' && index + 1 < chars.len() && chars[index + 1] == '(') {
                    hidden_commands = true;
                }
                current.push(inner);
                index += 1;
            }
            if index >= chars.len() {
                unclosed_quote = true;
            } else {
                index += 1;
            }
            continue;
        }
        if ch == '#' && !in_word {
            let mut nl = None;
            for (j, &c) in chars.iter().enumerate().skip(index) {
                if c == '\n' {
                    nl = Some(j);
                    break;
                }
            }
            match nl {
                None => break,
                Some(j) => {
                    index = j;
                    continue;
                }
            }
        }
        if ch == '$' && index + 1 < chars.len() && chars[index + 1] == '(' {
            end(
                &mut in_word,
                &mut redirect,
                &mut pending_documents,
                strip_tabs,
                &mut words,
                &mut too_long,
                &mut at_command,
                &mut current,
            );
            redirect = None;
            at_command = true;
            index += 2;
            continue;
        }
        if ch.is_whitespace() && ch != '\n' {
            end(
                &mut in_word,
                &mut redirect,
                &mut pending_documents,
                strip_tabs,
                &mut words,
                &mut too_long,
                &mut at_command,
                &mut current,
            );
            index += 1;
            continue;
        }
        if ch == '<' || ch == '>' || (ch == '&' && index + 1 < chars.len() && chars[index + 1] == '>') {
            end(
                &mut in_word,
                &mut redirect,
                &mut pending_documents,
                strip_tabs,
                &mut words,
                &mut too_long,
                &mut at_command,
                &mut current,
            );
            let start = index;
            while index + 1 < chars.len() && matches!(chars[index + 1], '<' | '>' | '&' | '|') {
                index += 1;
            }
            let operator: String = chars[start..=index].iter().collect();
            if operator == "<<" {
                strip_tabs = index + 1 < chars.len() && chars[index + 1] == '-';
                if strip_tabs {
                    index += 1;
                }
                here_document = true;
                redirect = Some(RedirectKind::HereDocument);
                index += 1;
                continue;
            }
            let writes_only = operator.contains('>') && !operator.contains('<');
            if operator.ends_with("<&") || operator.ends_with(">&") {
                redirect = Some(if writes_only { RedirectKind::DuplicateOutput } else { RedirectKind::DuplicateInput });
            } else {
                redirect = Some(if writes_only { RedirectKind::Output } else { RedirectKind::Input });
            }
            index += 1;
            continue;
        }
        if is_command_separator(ch) {
            end(
                &mut in_word,
                &mut redirect,
                &mut pending_documents,
                strip_tabs,
                &mut words,
                &mut too_long,
                &mut at_command,
                &mut current,
            );
            redirect = None;
            at_command = true;
            if ch == '\n' && !pending_documents.is_empty() {
                let docs = std::mem::take(&mut pending_documents);
                index = after_here_documents(&chars, index, &docs);
            }
            index += 1;
            continue;
        }
        current.push(ch);
        in_word = true;
        index += 1;
    }

    end(
        &mut in_word,
        &mut redirect,
        &mut pending_documents,
        strip_tabs,
        &mut words,
        &mut too_long,
        &mut at_command,
        &mut current,
    );

    HookCommandScan { words, too_long, hidden_commands, here_document, unclosed_quote }
}

fn inline_code_flags_for(name: &str) -> Option<&'static [&'static str]> {
    if name == "node" || name == "nodejs" {
        Some(&["-e", "--eval", "-p", "--print", "-r", "--require", "--import", "--loader", "--experimental-loader"])
    } else if PYTHON_OR_PYPY.is_match(name) {
        Some(&["-c"])
    } else if matches!(name, "ruby" | "perl" | "osascript" | "php") {
        Some(&["-e", "-E", "-r"])
    } else if matches!(name, "deno" | "bun") {
        Some(&["eval", "-e", "--eval", "-p", "--print"])
    } else {
        None
    }
}

/// Commands in `scan` that run code the scan can't follow to a file.
pub fn unfollowed_commands(scan: &HookCommandScan) -> Vec<String> {
    let mut found = IndexSet::new();
    if scan.hidden_commands {
        found.insert("command substitution in quotes".to_owned());
    }
    if scan.here_document {
        found.insert("here-document".to_owned());
    }
    let words = &scan.words;
    for word in words {
        if let Some(m) = CODE_INJECTING_VARIABLES.find(&word.text) {
            let var = m.as_str().trim_end_matches('=');
            found.insert(var.to_owned());
        }
    }
    for index in 0..words.len() {
        let word = &words[index];
        if !word.command_position {
            continue;
        }
        let mut program = word.text.as_str();
        let mut position = index;
        while PREFIX_COMMANDS.contains(&basename(program)) || ASSIGNMENT.is_match(program) {
            position += 1;
            while position < words.len()
                && (words[position].text.starts_with('-') || ASSIGNMENT.is_match(&words[position].text))
            {
                position += 1;
            }
            if basename(program) == "env"
                && let Some(flag) =
                    words[index..position.min(words.len())].iter().find(|w| ENV_DANGEROUS_FLAG.is_match(&w.text))
            {
                let f = flag.text.split('=').next().unwrap_or(&flag.text);
                found.insert(format!("env {f}"));
            }
            match words.get(position) {
                Some(next) if !next.command_position => program = next.text.as_str(),
                _ => break,
            }
        }
        let name = basename(program);
        let mut args_until_next: Vec<&str> = Vec::new();
        let mut at = position + 1;
        while at < words.len() && !words[at].command_position {
            args_until_next.push(words[at].text.as_str());
            at += 1;
        }
        let first_plain_at = args_until_next.iter().position(|a| !a.starts_with('-'));
        let first_plain = first_plain_at.map(|i| args_until_next[i]);
        let own_options = match first_plain_at {
            Some(i) => &args_until_next[..i],
            None => &args_until_next[..],
        };
        let inline_flag = inline_code_flags_for(name).and_then(|flags| {
            first_plain
                .filter(|fp| flags.contains(fp))
                .or_else(|| own_options.iter().map(|a| a.split('=').next().unwrap_or(a)).find(|a| flags.contains(a)))
        });
        if let Some(flag) = inline_flag {
            found.insert(format!("{name} {flag}"));
        } else if matches!(name, "cd" | "pushd" | "source" | ".") {
            found.insert(name.to_owned());
        } else if name == "eval" {
            found.insert("eval".to_owned());
        } else if SHELLS.contains(&name) && args_until_next.iter().any(|a| SHELL_C_FLAG.is_match(a)) {
            found.insert(format!("{name} -c"));
        } else if PACKAGE_SCRIPT_RUNNERS.contains(&name) {
            found.insert(name.to_owned());
        } else if name == "npm"
            && let Some(fp) = first_plain
            && NPM_SCRIPT_COMMANDS.contains(&fp)
        {
            found.insert(format!("npm {fp}"));
        } else if (name == "bun" || name == "deno")
            && let Some(fp) = first_plain
            && matches!(fp, "run" | "x" | "test" | "task")
        {
            found.insert(format!("{name} {fp}"));
        } else if matches!(name, "uv" | "poetry" | "cargo") && first_plain == Some("run") {
            found.insert(format!("{name} run"));
        } else if PYTHON_NAME.is_match(name) && args_until_next.contains(&"-m") {
            found.insert(format!("{name} -m"));
        } else if BUILD_TOOLS.contains(&name) || name == "git" {
            found.insert(name.to_owned());
        }
    }
    found.into_iter().collect()
}

/// Command words with quotes and escapes removed, plus the path after `=` in `--flag=./file`.
pub fn hook_command_words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut program = String::new();
    for word in scan_hook_command(command).words {
        if word.command_position && !ASSIGNMENT.is_match(&word.text) {
            program = basename(&word.text).to_owned();
        }
        if word.text.is_empty() || word.output_target {
            continue;
        }
        if program == "tee" && !word.command_position && !word.input_target {
            continue;
        }
        let text = word.text;
        let eq_rhs = text.find('=').filter(|&eq| eq > 0 && eq < text.len() - 1).map(|eq| text[eq + 1..].to_owned());
        words.push(text);
        if let Some(rhs) = eq_rhs {
            words.push(rhs);
        }
    }
    words
}

fn relative_path(from: &Path, to: &Path) -> Option<PathBuf> {
    let from_comps: Vec<Component<'_>> = from.components().collect();
    let to_comps: Vec<Component<'_>> = to.components().collect();
    let mut common = 0usize;
    while common < from_comps.len() && common < to_comps.len() && from_comps[common] == to_comps[common] {
        common += 1;
    }
    if common == 0 && from.is_absolute() != to.is_absolute() {
        return None;
    }
    let mut rel = PathBuf::new();
    for _ in common..from_comps.len() {
        rel.push("..");
    }
    for comp in &to_comps[common..] {
        rel.push(comp.as_os_str());
    }
    Some(rel)
}

fn inside(parent: &Path, candidate: &Path) -> bool {
    let Some(rel) = relative_path(parent, candidate) else {
        return false;
    };
    let s = rel.to_string_lossy();
    s.is_empty() || (!s.starts_with("../") && s != ".." && !rel.is_absolute())
}

fn runtime_built_paths(scan: &HookCommandScan) -> Vec<String> {
    let mut found = IndexSet::new();
    for word in &scan.words {
        let rest = match match_project_dir_prefix(&word.text) {
            Some(prefix_len) => &word.text[prefix_len..],
            None => word.text.as_str(),
        };
        if !has_runtime_expansion(rest) {
            continue;
        }
        let program = word.command_position
            && !SHELL_SYNTAX_WORDS.contains(&word.text.as_str())
            && !ASSIGNMENT.is_match(&word.text);
        if program || rest.contains('/') {
            found.insert(word.text.clone());
        }
    }
    found.into_iter().collect()
}

fn candidate_path(word: &str, cwd: &Path) -> Option<(PathBuf, bool)> {
    if word.starts_with('-') || word.contains("://") {
        return None;
    }
    if let Some(prefix_len) = match_project_dir_prefix(word) {
        let rest = &word[prefix_len..];
        if has_runtime_expansion(rest) {
            return None;
        }
        let rest_trimmed = rest.trim_start_matches('/');
        let joined = if rest_trimmed.is_empty() { cwd.to_path_buf() } else { cwd.join(rest_trimmed) };
        return Some((PathBuf::from(normalize_lexical_path(&joined.to_string_lossy())), true));
    }
    if has_runtime_expansion(word) {
        return None;
    }
    let explicit = word.starts_with("./") || word.starts_with("../");
    let full = if Path::new(word).is_absolute() {
        PathBuf::from(normalize_lexical_path(word))
    } else {
        PathBuf::from(normalize_lexical_path(&cwd.join(word).to_string_lossy()))
    };
    Some((full, explicit))
}

enum Hashed {
    File(String),
    TooLarge,
    Other,
}

fn hash_file_sync(file: &Path) -> Hashed {
    #[cfg(unix)]
    let open_res = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).custom_flags(libc_o_nonblock()).open(file)
    };
    #[cfg(not(unix))]
    let open_res = std::fs::File::open(file);

    let mut handle = match open_res {
        Ok(f) => f,
        Err(_) => return Hashed::Other,
    };
    let Ok(meta) = handle.metadata() else {
        return Hashed::Other;
    };
    if !meta.is_file() {
        return Hashed::Other;
    }
    if meta.len() > MAX_HOOK_SCRIPT_BYTES {
        return Hashed::TooLarge;
    }
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut total: u64 = 0;
    loop {
        match handle.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                total += n as u64;
                if total > MAX_HOOK_SCRIPT_BYTES {
                    return Hashed::TooLarge;
                }
                hasher.update(&buf[..n]);
            }
            Err(_) => return Hashed::Other,
        }
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        if write!(&mut hex, "{b:02x}").is_err() {}
    }
    Hashed::File(hex)
}

#[cfg(unix)]
fn libc_o_nonblock() -> i32 {
    rustix::fs::OFlags::NONBLOCK.bits() as i32
}

/// The in-workspace files `command` refers to, read from `cwd`.
pub async fn hook_script_files(command: &str, workspace_root: &str, cwd: &str) -> HookScriptScan {
    let command = command.to_owned();
    let workspace_root = workspace_root.to_owned();
    let cwd = cwd.to_owned();
    tokio::task::spawn_blocking(move || hook_script_files_sync(&command, &workspace_root, &cwd))
        .await
        .unwrap_or_default()
}

/// Synchronous implementation of [`hook_script_files`].
pub fn hook_script_files_sync(command: &str, workspace_root: &str, cwd: &str) -> HookScriptScan {
    let root_a = PathBuf::from(normalize_lexical_path(workspace_root));
    let root_b = PathBuf::from(normalize_lexical_path(cwd));
    let roots = [root_a, root_b];
    let command_scan = scan_hook_command(command);
    let mut unfollowed = unfollowed_commands(&command_scan);
    unfollowed.extend(runtime_built_paths(&command_scan));
    let mut scan = HookScriptScan { files: Vec::new(), paths: Vec::new(), over_limit: None, unfollowed };
    if command_scan.too_long {
        scan.over_limit = Some(format!("the command has more than {MAX_HOOK_COMMAND_WORDS} words"));
        return scan;
    }
    if command_scan.unclosed_quote {
        scan.over_limit = Some("a quote in the command never closes".to_owned());
        return scan;
    }

    let mut seen = IndexSet::new();
    let mut leaves_workspace = IndexSet::new();
    let mut folders = IndexSet::new();

    for word in hook_command_words(command) {
        if seen.contains(&word) {
            continue;
        }
        let Some((cand_file, explicit)) = candidate_path(&word, &roots[1]) else {
            continue;
        };
        if !roots.iter().any(|r| inside(r, &cand_file)) {
            if explicit {
                leaves_workspace.insert(word);
            }
            continue;
        }
        if roots.iter().any(|r| r == &cand_file) {
            folders.insert(word);
            continue;
        }

        let mut link_target: Option<String> = None;
        let mut exists = true;
        match std::fs::symlink_metadata(&cand_file) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    link_target = std::fs::read_link(&cand_file).ok().map(|p| p.to_string_lossy().into_owned());
                } else if !meta.is_file() {
                    if meta.is_dir() {
                        folders.insert(word);
                    }
                    continue;
                }
            }
            Err(_) => exists = false,
        }

        if !exists && !explicit {
            continue;
        }
        seen.insert(word.clone());
        if scan.files.len() >= MAX_HOOK_SCRIPT_FILES {
            scan.over_limit = Some(format!("the command names more than {MAX_HOOK_SCRIPT_FILES} files"));
            return scan;
        }
        if !exists {
            scan.files.push(HookScriptFile {
                word,
                state: HookScriptFileState::Missing,
                hash: None,
                link_target: None,
            });
            continue;
        }
        match hash_file_sync(&cand_file) {
            Hashed::TooLarge => {
                scan.over_limit = Some(format!("{word} is larger than {} MiB", MAX_HOOK_SCRIPT_BYTES / (1024 * 1024)));
                return scan;
            }
            Hashed::Other => {
                if link_target.is_none() {
                    seen.shift_remove(&word);
                    continue;
                }
                scan.files.push(HookScriptFile { word, state: HookScriptFileState::Missing, hash: None, link_target });
            }
            Hashed::File(hash) => {
                scan.files.push(HookScriptFile {
                    word,
                    state: HookScriptFileState::File,
                    hash: Some(hash),
                    link_target,
                });
                if let Some(root) = roots.iter().find(|r| inside(r, &cand_file))
                    && let Some(rel) = relative_path(root, &cand_file)
                {
                    scan.paths.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }

    scan.unfollowed.extend(leaves_workspace);
    scan.unfollowed.extend(folders);
    scan
}

/// The hook digest with its script files folded in; unchanged when it references none.
pub fn digest_with_script_files(base_digest: &str, files: &[HookScriptFile]) -> String {
    if files.is_empty() {
        return base_digest.to_owned();
    }
    let payload = serde_json::json!({
        "v": 1,
        "base": base_digest,
        "files": files,
    });
    let serialized = serde_json::to_string(&payload).unwrap_or_default();
    let digest = Sha256::digest(serialized.as_bytes());
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        if write!(&mut hex, "{b:02x}").is_err() {}
    }
    hex
}
