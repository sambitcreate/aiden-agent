//! Port of `renderer/shared/command-reading.ts`: plain-words explanation and conservative shell
//! command tags for `run_command` approval cards.

use std::collections::HashSet;
use std::sync::LazyLock;

use indexmap::IndexSet;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CommandTagTone {
    Calm,
    Risk,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandTag {
    pub label: String,
    pub tone: CommandTagTone,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandReading {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
    pub tags: Vec<CommandTag>,
}

pub mod limits {
    pub const EXPLANATION: usize = 400;
    pub const TAGS: usize = 8;
    pub const TAG_LABEL: usize = 80;
    pub const NAME: usize = 40;
    pub const COMMAND: usize = 16_000;
}

#[derive(Debug, Clone, Default)]
pub struct CommandReadingOptions<'a> {
    pub workspace_root: Option<&'a str>,
    pub home: Option<&'a str>,
}

fn is_hidden_char(c: char) -> bool {
    let cp = c as u32;
    matches!(
        cp,
        0x00..=0x08
            | 0x0b..=0x1f
            | 0x7f..=0x9f
            | 0x200b..=0x200f
            | 0x2028..=0x202e
            | 0x2060..=0x2069
            | 0xfeff
    )
}

fn clip(text: &str, max: usize) -> String {
    let points: Vec<char> = text.chars().collect();
    if points.len() <= max {
        text.to_owned()
    } else {
        let prefix: String = points[..max.saturating_sub(1)].iter().collect();
        format!("{}…", prefix.trim_end())
    }
}

/// The model's description as the card shows it: one trimmed line, bounded, or `None`.
#[must_use]
pub fn command_explanation(value: &Value) -> Option<String> {
    command_explanation_text(value.as_str()?)
}

/// [`command_explanation`] over a plain string: one trimmed line, bounded, or `None`.
#[must_use]
pub fn command_explanation_text(raw: &str) -> Option<String> {
    let mut line = String::with_capacity(raw.len());
    let mut in_space = false;
    for ch in raw.chars() {
        let mapped = if is_hidden_char(ch) { ' ' } else { ch };
        if mapped.is_whitespace() {
            if !in_space {
                line.push(' ');
            }
            in_space = true;
        } else {
            line.push(mapped);
            in_space = false;
        }
    }
    let trimmed = line.trim();
    if trimmed.is_empty() { None } else { Some(clip(trimmed, limits::EXPLANATION)) }
}

// ---------------------------------------------------------------------------
// A small, conservative reading of POSIX shell text
// ---------------------------------------------------------------------------

struct ParsedCommand {
    words: Vec<String>,
    piped_from: bool,
    writes: Vec<String>,
}

struct ParsedWrite {
    path: String,
    append: bool,
}

struct ParsedShell {
    commands: Vec<ParsedCommand>,
    writes: Vec<ParsedWrite>,
    substitutions: Vec<String>,
    complete: bool,
}

#[derive(Clone, Copy)]
enum PendingRedirect {
    Write { append: bool },
    Read,
    Heredoc,
}

struct Heredoc {
    delimiter: String,
    expands: bool,
    strip_tabs: bool,
}

fn is_operator_start(ch: char) -> bool {
    matches!(ch, ';' | '&' | '|' | '\n' | '(' | ')')
}

fn slice_chars(chars: &[char], start: usize, end: usize) -> String {
    chars[start..end].iter().collect()
}

fn find_char(chars: &[char], target: char, from: usize) -> Option<usize> {
    (from..chars.len()).find(|&i| chars[i] == target)
}

fn closing_paren(chars: &[char], start: usize) -> Option<usize> {
    let mut depth = 1usize;
    let mut index = start;
    while index < chars.len() {
        let ch = chars[index];
        if ch == '\\' {
            index += 2;
            continue;
        }
        if ch == '\'' {
            let end = find_char(chars, '\'', index + 1)?;
            index = end + 1;
            continue;
        }
        if ch == '"' {
            let mut end = index + 1;
            while end < chars.len() && chars[end] != '"' {
                end += if chars[end] == '\\' { 2 } else { 1 };
            }
            if end >= chars.len() {
                return None;
            }
            index = end + 1;
            continue;
        }
        if ch == '#'
            && (index == start
                || chars[index - 1].is_whitespace()
                || matches!(chars[index - 1], ';' | '&' | '|' | '(' | ')'))
        {
            let end = find_char(chars, '\n', index)?;
            index = end + 1;
            continue;
        }
        if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            depth -= 1;
            if depth == 0 {
                return Some(index);
            }
        }
        index += 1;
    }
    None
}

fn expanded_substitutions(text: &str, into: &mut Vec<String>) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch == '\\' {
            index += 2;
            continue;
        }
        if ch == '$' && chars.get(index + 1) == Some(&'(') {
            let Some(close) = closing_paren(&chars, index + 2) else {
                return false;
            };
            into.push(slice_chars(&chars, index + 2, close));
            index = close + 1;
            continue;
        }
        if ch == '`' {
            let Some(close) = find_char(&chars, '`', index + 1) else {
                return false;
            };
            into.push(slice_chars(&chars, index + 1, close));
            index = close + 1;
            continue;
        }
        index += 1;
    }
    true
}

fn parse_shell(text: &str) -> ParsedShell {
    let chars: Vec<char> = text.chars().collect();
    let mut parsed =
        ParsedShell { commands: Vec::new(), writes: Vec::new(), substitutions: Vec::new(), complete: true };
    let mut words: Vec<String> = Vec::new();
    let mut word: Option<String> = None;
    let mut piped_from = false;
    let mut pending_redirect: Option<PendingRedirect> = None;
    let mut heredocs: Vec<Heredoc> = Vec::new();
    let mut command_writes: Vec<String> = Vec::new();
    let mut word_quoted = false;

    let end_word = |word: &mut Option<String>,
                    word_quoted: &mut bool,
                    pending_redirect: &mut Option<PendingRedirect>,
                    parsed: &mut ParsedShell,
                    command_writes: &mut Vec<String>,
                    heredocs: &mut Vec<Heredoc>,
                    words: &mut Vec<String>| {
        let Some(value) = word.take() else {
            return;
        };
        let quoted = *word_quoted;
        *word_quoted = false;
        if let Some(redirect) = pending_redirect.take() {
            match redirect {
                PendingRedirect::Write { append } if !value.starts_with('&') => {
                    parsed.writes.push(ParsedWrite { path: value.clone(), append });
                    command_writes.push(value);
                }
                PendingRedirect::Heredoc => {
                    let strip_tabs = value.starts_with('-');
                    let delimiter = value.strip_prefix('-').unwrap_or(&value).to_owned();
                    heredocs.push(Heredoc { delimiter, expands: !quoted, strip_tabs });
                }
                _ => {}
            }
            return;
        }
        words.push(value);
    };

    let append = |word: &mut Option<String>, value: &str| {
        word.get_or_insert_with(String::new).push_str(value);
    };

    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        let next = chars.get(index + 1).copied();
        if ch == '\\' {
            if next == Some('\n') {
                index += 2;
            } else {
                word_quoted = true;
                if let Some(n) = next {
                    let mut buf = [0u8; 4];
                    append(&mut word, n.encode_utf8(&mut buf));
                }
                index += 2;
            }
            continue;
        }
        if ch == '\'' {
            let Some(end) = find_char(&chars, '\'', index + 1) else {
                parsed.complete = false;
                append(&mut word, &slice_chars(&chars, index + 1, chars.len()));
                break;
            };
            append(&mut word, &slice_chars(&chars, index + 1, end));
            word_quoted = true;
            index = end + 1;
            continue;
        }
        if ch == '"' {
            let mut end = index + 1;
            let mut value = String::new();
            while end < chars.len() && chars[end] != '"' {
                if chars[end] == '\\' && end + 1 < chars.len() {
                    if chars[end + 1] != '\n' {
                        value.push(chars[end + 1]);
                    }
                    end += 2;
                    continue;
                }
                if chars[end] == '$' && chars.get(end + 1) == Some(&'(') {
                    let Some(close) = closing_paren(&chars, end + 2) else {
                        parsed.complete = false;
                        end = chars.len();
                        break;
                    };
                    parsed.substitutions.push(slice_chars(&chars, end + 2, close));
                    value.push_str("$(…)");
                    end = close + 1;
                    continue;
                }
                if chars[end] == '`' {
                    let Some(close) = find_char(&chars, '`', end + 1) else {
                        parsed.complete = false;
                        end = chars.len();
                        break;
                    };
                    parsed.substitutions.push(slice_chars(&chars, end + 1, close));
                    value.push_str("`…`");
                    end = close + 1;
                    continue;
                }
                value.push(chars[end]);
                end += 1;
            }
            if end >= chars.len() {
                parsed.complete = false;
            }
            append(&mut word, &value);
            word_quoted = true;
            index = end + 1;
            continue;
        }
        if matches!(ch, '$' | '<' | '>') && next == Some('(') && (ch == '$' || word.is_none()) {
            let Some(close) = closing_paren(&chars, index + 2) else {
                parsed.complete = false;
                break;
            };
            parsed.substitutions.push(slice_chars(&chars, index + 2, close));
            append(&mut word, if ch == '$' { "$(…)" } else { "<(…)" });
            index = close + 1;
            continue;
        }
        if ch == '`' {
            let Some(close) = find_char(&chars, '`', index + 1) else {
                parsed.complete = false;
                break;
            };
            parsed.substitutions.push(slice_chars(&chars, index + 1, close));
            append(&mut word, "`…`");
            index = close + 1;
            continue;
        }
        if ch == '#' && word.is_none() {
            index = find_char(&chars, '\n', index).unwrap_or(chars.len());
            continue;
        }
        if matches!(ch, ' ' | '\t' | '\r') {
            end_word(
                &mut word,
                &mut word_quoted,
                &mut pending_redirect,
                &mut parsed,
                &mut command_writes,
                &mut heredocs,
                &mut words,
            );
            index += 1;
            continue;
        }
        if ch == '>' || ch == '<' || (ch == '&' && next == Some('>')) {
            if let Some(w) = &word
                && !w.is_empty()
                && w.chars().all(|c| c.is_ascii_digit())
            {
                word = None;
            }
            end_word(
                &mut word,
                &mut word_quoted,
                &mut pending_redirect,
                &mut parsed,
                &mut command_writes,
                &mut heredocs,
                &mut words,
            );
            if ch == '<' {
                if next == Some('<') && chars.get(index + 2) == Some(&'<') {
                    pending_redirect = Some(PendingRedirect::Read);
                    index += 3;
                } else if next == Some('<') {
                    pending_redirect = Some(PendingRedirect::Heredoc);
                    index += 2;
                } else {
                    pending_redirect = Some(PendingRedirect::Read);
                    index += if next == Some('&') { 2 } else { 1 };
                }
                continue;
            }
            let mut cursor = if ch == '&' { index + 2 } else { index + 1 };
            let mut append_mode = false;
            if chars.get(cursor) == Some(&'>') {
                append_mode = true;
                cursor += 1;
            } else if chars.get(cursor) == Some(&'|') {
                cursor += 1;
            }
            if chars.get(cursor) == Some(&'&') {
                cursor += 1;
                while cursor < chars.len() && (chars[cursor].is_ascii_digit() || chars[cursor] == '-') {
                    cursor += 1;
                }
                index = cursor;
                continue;
            }
            pending_redirect = Some(PendingRedirect::Write { append: append_mode });
            index = cursor;
            continue;
        }
        if is_operator_start(ch) {
            let mut end_cmd = |pipe_next: bool| {
                end_word(
                    &mut word,
                    &mut word_quoted,
                    &mut pending_redirect,
                    &mut parsed,
                    &mut command_writes,
                    &mut heredocs,
                    &mut words,
                );
                if !words.is_empty() || !command_writes.is_empty() {
                    parsed.commands.push(ParsedCommand {
                        words: std::mem::take(&mut words),
                        piped_from,
                        writes: std::mem::take(&mut command_writes),
                    });
                }
                piped_from = pipe_next;
            };
            if ch == '|' {
                if next == Some('|') {
                    end_cmd(false);
                    index += 2;
                } else {
                    end_cmd(true);
                    index += if next == Some('&') { 2 } else { 1 };
                }
                continue;
            }
            if ch == '&' && next == Some('&') {
                end_cmd(false);
                index += 2;
                continue;
            }
            end_cmd(false);
            if ch == '\n' && !heredocs.is_empty() {
                let mut cursor = index + 1;
                let drained: Vec<Heredoc> = std::mem::take(&mut heredocs);
                for hd in drained {
                    let mut found = false;
                    let mut body = Vec::new();
                    while cursor <= chars.len() {
                        let line_end = find_char(&chars, '\n', cursor);
                        let line = slice_chars(&chars, cursor, line_end.unwrap_or(chars.len()));
                        cursor = line_end.map_or(chars.len() + 1, |e| e + 1);
                        let check = if hd.strip_tabs { line.trim_start_matches('\t') } else { &line };
                        if check == hd.delimiter {
                            found = true;
                            break;
                        }
                        body.push(line);
                    }
                    if !found {
                        parsed.complete = false;
                    }
                    if hd.expands && !expanded_substitutions(&body.join("\n"), &mut parsed.substitutions) {
                        parsed.complete = false;
                    }
                }
                index = cursor;
                continue;
            }
            index += 1;
            continue;
        }
        let mut buf = [0u8; 4];
        append(&mut word, ch.encode_utf8(&mut buf));
        index += 1;
    }

    if !heredocs.is_empty() {
        parsed.complete = false;
    }
    end_word(
        &mut word,
        &mut word_quoted,
        &mut pending_redirect,
        &mut parsed,
        &mut command_writes,
        &mut heredocs,
        &mut words,
    );
    if !words.is_empty() || !command_writes.is_empty() {
        parsed.commands.push(ParsedCommand { words, piped_from, writes: command_writes });
    }
    parsed
}

// ---------------------------------------------------------------------------
// Reading the commands
// ---------------------------------------------------------------------------

fn is_shell(name: &str) -> bool {
    matches!(name, "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish")
}

fn is_interpreter(name: &str) -> bool {
    is_shell(name)
        || matches!(
            name,
            "python"
                | "python2"
                | "python3"
                | "node"
                | "nodejs"
                | "ruby"
                | "perl"
                | "php"
                | "deno"
                | "bun"
                | "tsx"
                | "ts-node"
                | "osascript"
        )
}

fn script_runner(name: &str) -> Option<&'static str> {
    match name {
        "python" | "python2" | "python3" => Some("Python"),
        "node" | "nodejs" | "tsx" | "ts-node" => Some("Node"),
        "ruby" => Some("Ruby"),
        "perl" => Some("Perl"),
        "php" => Some("PHP"),
        "deno" => Some("Deno"),
        "bun" => Some("Bun"),
        "sh" | "bash" | "zsh" | "dash" => Some("the shell"),
        _ => None,
    }
}

fn is_fetcher(name: &str) -> bool {
    matches!(name, "curl" | "wget")
}

fn is_network_command(name: &str) -> bool {
    matches!(
        name,
        "curl"
            | "wget"
            | "ssh"
            | "scp"
            | "sftp"
            | "ftp"
            | "nc"
            | "ncat"
            | "netcat"
            | "telnet"
            | "http"
            | "https"
            | "xh"
            | "ping"
            | "dig"
            | "nslookup"
            | "host"
            | "npx"
            | "bunx"
            | "pnpx"
            | "gh"
    )
}

fn is_network_subcommand(name: &str, sub: &str) -> bool {
    match name {
        "git" => matches!(sub, "push" | "pull" | "fetch" | "clone" | "ls-remote" | "submodule" | "remote"),
        "npm" => matches!(
            sub,
            "install"
                | "i"
                | "add"
                | "ci"
                | "publish"
                | "update"
                | "upgrade"
                | "exec"
                | "create"
                | "init"
                | "login"
                | "unpublish"
                | "dist-tag"
        ),
        "pnpm" => matches!(sub, "install" | "i" | "add" | "update" | "up" | "upgrade" | "publish" | "dlx" | "create"),
        "yarn" => matches!(sub, "install" | "add" | "upgrade" | "up" | "publish" | "dlx" | "create"),
        "bun" => matches!(sub, "install" | "i" | "add" | "update" | "upgrade" | "publish" | "create" | "x"),
        "pip" | "pip3" => matches!(sub, "install" | "download"),
        "uv" => matches!(sub, "add" | "sync" | "pip" | "tool" | "lock"),
        "pipx" => matches!(sub, "install" | "run" | "upgrade"),
        "poetry" => matches!(sub, "install" | "add" | "update" | "publish"),
        "brew" => matches!(sub, "install" | "upgrade" | "update" | "tap" | "reinstall" | "fetch"),
        "gem" => matches!(sub, "install" | "update" | "push"),
        "cargo" => matches!(sub, "install" | "add" | "update" | "publish" | "fetch"),
        "go" => matches!(sub, "get" | "install" | "mod"),
        "docker" => matches!(sub, "pull" | "push" | "login"),
        "apt" | "apt-get" => matches!(sub, "install" | "update" | "upgrade"),
        "softwareupdate" => matches!(sub, "--install" | "-i" | "--download" | "-d" | "--list" | "-l"),
        _ => false,
    }
}

fn is_deleter(name: &str) -> bool {
    matches!(name, "rm" | "rmdir" | "unlink" | "shred" | "srm" | "trash")
}

fn is_stopper(name: &str) -> bool {
    matches!(name, "kill" | "pkill" | "killall")
}

fn is_launchctl_stop(sub: &str) -> bool {
    matches!(sub, "unload" | "stop" | "remove" | "bootout" | "kill" | "disable")
}

fn is_power(name: &str) -> bool {
    matches!(name, "shutdown" | "reboot" | "halt" | "poweroff")
}

fn is_admin(name: &str) -> bool {
    matches!(name, "sudo" | "doas" | "su" | "pkexec")
}

fn is_permissions(name: &str) -> bool {
    matches!(name, "chmod" | "chown" | "chgrp" | "chflags")
}

const TEMP_ROOTS: &[&str] = &["/tmp", "/private/tmp", "/var/tmp", "/var/folders", "/private/var/folders"];

fn is_reserved_prefix(word: &str) -> bool {
    matches!(word, "!" | "{" | "}" | "if" | "then" | "else" | "elif" | "fi" | "do" | "done" | "while" | "until")
}

fn is_git_value_option(arg: &str) -> bool {
    matches!(arg, "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--exec-path" | "--config-env")
}

#[allow(clippy::expect_used, reason = "constant regex patterns")]
mod re {
    use super::*;

    pub static DEVICE_FILES: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^/dev/(null|zero|stdin|stdout|stderr|tty|u?random|fd/\d+)$").expect("valid"));
    pub static CODE_LOADING_VARS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:LD_PRELOAD|LD_LIBRARY_PATH|LD_AUDIT|DYLD_[A-Z_]+|GIT_SSH_COMMAND|GIT_SSH|GIT_EXTERNAL_DIFF|GIT_ASKPASS|SSH_ASKPASS|GIT_PAGER|PAGER|GIT_EDITOR|EDITOR|VISUAL|GIT_CONFIG_[A-Z_0-9]+|GIT_EXEC_PATH|BASH_ENV|ENV|PROMPT_COMMAND|ZDOTDIR|NODE_OPTIONS|NODE_PATH|PERL5OPT|PERL5LIB|PERLLIB|PYTHONSTARTUP|PYTHONPATH|PYTHONHOME|PYTHONUSERBASE|PYTHONINSPECT|RUBYOPT|RUBYLIB|GEM_PATH|GEM_HOME|JAVA_TOOL_OPTIONS|_JAVA_OPTIONS|JDK_JAVA_OPTIONS|CLASSPATH|GCONV_PATH|LUA_PATH|LUA_CPATH|LUA_INIT|NPM_CONFIG_[A-Z_]+|npm_config_[a-z_]+|MAKEFILES|MAKEFLAGS|GNUMAKEFLAGS)=").expect("valid")
    });
    pub static ENV_ASSIGN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*=").expect("valid"));
    pub static SUDO_VAL_OPT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-[ugCDhpRrTt]$").expect("valid"));
    pub static SHELL_C_OPT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-[a-z]*c[a-z]*$").expect("valid"));
    pub static SCRIPT_SKIP_OPT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-[a-zA-Z]*[cemr]$").expect("valid"));
    pub static HOME_VAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\$\{?HOME\}?(/|$)").expect("valid"));
    pub static HOME_VAR_PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\$\{?HOME\}?").expect("valid"));
    pub static URL_SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[a-z][a-z0-9+.-]*://").expect("valid"));
    pub static URL_PATH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^[a-z][a-z0-9+.-]*://[^/?#]*(/[^?#]*)?").expect("valid"));
    pub static CURL_SHORT_FLAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-[a-zA-Z]+$").expect("valid"));
    pub static CURL_INLINE_O: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-[a-zA-Z]*o.").expect("valid"));
    pub static WGET_SHORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-[a-zA-Z]").expect("valid"));
    pub static GIT_CONFIG_RUNS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:core\.(?:sshcommand|fsmonitor|pager|editor|hookspath|askpass|gitproxy)|pager\..+|sequence\.editor|diff\.external|.+\.(?:command|cmd|program|helper|textconv|clean|smudge|process))$").expect("valid")
    });
    pub static GIT_ATTACHED_OPT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^--(?:git-dir|work-tree|namespace|exec-path|config-env)=").expect("valid"));
    pub static RSYNC_REMOTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:[\w.-]+@)?[\w.-]+:").expect("valid"));
    pub static OSASCRIPT_ADMIN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)administrator privileges").expect("valid"));
    pub static OSASCRIPT_QUIT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\bto quit\b|\bquit app\b").expect("valid"));
    pub static INPLACE_I: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-[a-zA-Z]*i").expect("valid"));
}

fn base_name(path: &str) -> &str {
    path.split('/').rfind(|s| !s.is_empty()).unwrap_or(path)
}

fn shown_name(path: &str) -> String {
    let base = base_name(path);
    let cleaned: String = base.chars().filter(|&c| !is_hidden_char(c)).collect();
    let name = if cleaned.is_empty() { path } else { &cleaned };
    clip(name, limits::NAME)
}

fn strip_wrappers(
    words: &[String],
    seen: &mut HashSet<&'static str>,
    mut scripts: Option<&mut Vec<String>>,
) -> Vec<String> {
    let mut rest: Vec<String> = words.to_vec();
    loop {
        while !rest.is_empty() && (re::ENV_ASSIGN.is_match(&rest[0]) || is_reserved_prefix(&rest[0])) {
            if re::CODE_LOADING_VARS.is_match(&rest[0]) {
                seen.insert("unread");
            }
            rest.remove(0);
        }
        let name = base_name(rest.first().map_or("", String::as_str)).to_owned();
        if is_admin(&name) {
            seen.insert("admin");
            rest.remove(0);
            while rest.first().is_some_and(|w| w.starts_with('-')) {
                let drop = if re::SUDO_VAL_OPT.is_match(&rest[0]) { 2 } else { 1 };
                rest.drain(..drop.min(rest.len()));
            }
            continue;
        }
        if name == "env" {
            rest.remove(0);
            while rest.first().is_some_and(|w| w.starts_with('-')) {
                let option = rest[0].clone();
                let (split, consumed) = if option == "-S" || option == "--split-string" {
                    (rest.get(1).cloned(), 2usize)
                } else if let Some(val) = option.strip_prefix("--split-string=") {
                    (Some(val.to_owned()), 1usize)
                } else if option.starts_with("-S") && option.len() > 2 {
                    (Some(option[2..].to_owned()), 1usize)
                } else {
                    (None, 0usize)
                };
                if let Some(split) = split {
                    let after = &rest[consumed.min(rest.len())..];
                    let decoded = split.replace("\\_", " ");
                    if decoded.contains('\\') || decoded.contains('$') {
                        seen.insert("unread");
                    }
                    if let Some(scripts) = scripts.as_deref_mut() {
                        let mut parts = vec![decoded];
                        for w in after {
                            parts.push(format!("'{}'", w.replace('\'', "'\\''")));
                        }
                        scripts.push(parts.join(" "));
                    } else {
                        seen.insert("unread");
                    }
                    return Vec::new();
                }
                let drop = if option == "-u" || option == "-C" { 2 } else { 1 };
                rest.drain(..drop.min(rest.len()));
            }
            continue;
        }
        if matches!(
            name.as_str(),
            "nohup" | "time" | "command" | "exec" | "builtin" | "caffeinate" | "stdbuf" | "unbuffer" | "noglob"
        ) {
            rest.remove(0);
            while rest.first().is_some_and(|w| w.starts_with('-')) {
                rest.remove(0);
            }
            continue;
        }
        if matches!(name.as_str(), "nice" | "ionice") {
            rest.remove(0);
            while rest.first().is_some_and(|w| w.starts_with('-')) {
                let drop = if rest[0] == "-n" || rest[0] == "-c" { 2 } else { 1 };
                rest.drain(..drop.min(rest.len()));
            }
            continue;
        }
        if matches!(name.as_str(), "timeout" | "gtimeout") {
            rest.remove(0);
            while rest.first().is_some_and(|w| w.starts_with('-')) {
                let drop = if rest[0] == "-s" || rest[0] == "-k" { 2 } else { 1 };
                rest.drain(..drop.min(rest.len()));
            }
            if !rest.is_empty() {
                rest.remove(0);
            }
            continue;
        }
        if name == "xargs" {
            rest.remove(0);
            while rest.first().is_some_and(|w| w.starts_with('-')) {
                let drop = if matches!(rest[0].as_str(), "-n" | "-I" | "-i" | "-L" | "-P" | "-d" | "-s" | "-E" | "-a") {
                    2
                } else {
                    1
                };
                rest.drain(..drop.min(rest.len()));
            }
            continue;
        }
        return rest;
    }
}

fn shell_script(args: &[String]) -> Option<&str> {
    for (index, arg) in args.iter().enumerate() {
        if !arg.starts_with('-') || arg == "--" {
            return None;
        }
        if re::SHELL_C_OPT.is_match(arg) {
            return args.get(index + 1).map(String::as_str);
        }
    }
    None
}

fn script_file(args: &[String]) -> Option<&str> {
    for arg in args {
        if arg == "-" || re::SCRIPT_SKIP_OPT.is_match(arg) || arg == "--eval" || arg == "--print" {
            return None;
        }
        if arg.starts_with('-') {
            continue;
        }
        return (arg.contains('.') || arg.contains('/')).then_some(arg.as_str());
    }
    None
}

struct Reader<'a> {
    root: Option<&'a str>,
    home: Option<String>,
    found: HashSet<&'static str>,
    calm: IndexSet<String>,
    depth: usize,
    downloads: HashSet<String>,
}

fn climbs_out(path: &str) -> bool {
    let mut depth: isize = 0;
    for segment in path.split('/') {
        if segment == ".." {
            depth -= 1;
        } else if !segment.is_empty() && segment != "." {
            depth += 1;
        }
        if depth < 0 {
            return true;
        }
    }
    false
}

fn outside_project(word: &str, reader: &Reader<'_>) -> bool {
    let mut path = if word.starts_with('-')
        && let Some(eq) = word.find('=')
    {
        word[eq + 1..].to_owned()
    } else {
        word.to_owned()
    };
    if path.contains("://") {
        return false;
    }
    let mut from_home = false;
    if path == "~" || path.starts_with("~/") || path.starts_with('~') {
        let Some(home) = &reader.home else {
            return true;
        };
        if path == "~" {
            path = home.clone();
        } else if let Some(rest) = path.strip_prefix("~/") {
            path = format!("{home}/{rest}");
        }
        if path.starts_with('~') {
            return true;
        }
        from_home = true;
    } else if re::HOME_VAR.is_match(&path) {
        let Some(home) = &reader.home else {
            return true;
        };
        path = re::HOME_VAR_PREFIX.replace(&path, home.as_str()).into_owned();
        from_home = true;
    }
    if !path.starts_with('/') {
        return climbs_out(&path);
    }
    if re::DEVICE_FILES.is_match(&path) {
        return false;
    }
    if !from_home && TEMP_ROOTS.iter().any(|root| path == *root || path.starts_with(&format!("{root}/"))) {
        return false;
    }
    if let Some(root) = reader.root.map(|r| r.trim_end_matches('/'))
        && !root.is_empty()
        && (path == root || path.starts_with(&format!("{root}/")))
    {
        return climbs_out(&path[root.len()..]);
    }
    true
}

fn url_file_name(url: &str) -> Option<String> {
    let caps = re::URL_PATH.captures(url)?;
    let path = caps.get(1)?.as_str();
    let name = base_name(path);
    (!name.is_empty() && name != "/").then(|| name.to_owned())
}

fn is_wget_value_option(opt: char) -> bool {
    matches!(
        opt,
        'O' | 'o' | 'a' | 'P' | 't' | 'T' | 'w' | 'e' | 'i' | 'U' | 'Q' | 'D' | 'B' | 'l' | 'A' | 'R' | 'I' | 'X'
    )
}

fn fetched_files(name: &str, args: &[String]) -> Vec<String> {
    let mut files = Vec::new();
    let urls: Vec<&str> = args.iter().filter(|arg| re::URL_SCHEME.is_match(arg)).map(String::as_str).collect();
    let mut remote_name = false;
    let mut explicit = false;
    let mut index = 0usize;
    while index < args.len() {
        let arg = &args[index];
        if name == "curl" {
            if arg == "--output" || arg == "-o" {
                if let Some(next) = args.get(index + 1) {
                    files.push(next.clone());
                }
                index += 2;
                continue;
            }
            if let Some(val) = arg.strip_prefix("--output=") {
                files.push(val.to_owned());
            } else if arg == "--remote-name" || arg == "--remote-name-all" {
                remote_name = true;
            } else if re::CURL_SHORT_FLAGS.is_match(arg) {
                if arg.contains('O') {
                    remote_name = true;
                }
                if arg.ends_with('o')
                    && let Some(next) = args.get(index + 1)
                {
                    files.push(next.clone());
                    index += 2;
                    continue;
                }
            } else if !arg.starts_with("--")
                && re::CURL_INLINE_O.is_match(arg)
                && let Some(pos) = arg.find('o')
            {
                files.push(arg[pos + 1..].to_owned());
            }
        } else {
            if arg == "-O" || arg == "--output-document" {
                if let Some(next) = args.get(index + 1) {
                    files.push(next.clone());
                }
                explicit = true;
                index += 2;
                continue;
            }
            if let Some(val) = arg.strip_prefix("--output-document=") {
                files.push(val.to_owned());
                explicit = true;
            } else if re::WGET_SHORT.is_match(arg) {
                let chars: Vec<char> = arg.chars().collect();
                for at in 1..chars.len() {
                    let opt = chars[at];
                    if !is_wget_value_option(opt) {
                        continue;
                    }
                    let rest: String = chars[at + 1..].iter().collect();
                    let value = if rest.is_empty() {
                        index += 1;
                        args.get(index).cloned()
                    } else {
                        Some(rest)
                    };
                    if opt == 'O'
                        && let Some(val) = value
                    {
                        files.push(val);
                        explicit = true;
                    }
                    break;
                }
            }
        }
        index += 1;
    }
    if remote_name || (name == "wget" && !explicit) {
        for url in urls {
            if let Some(file) = url_file_name(url) {
                files.push(file);
            }
        }
    }
    files.into_iter().filter(|f| f != "-").collect()
}

fn git_config_runs_code(setting: &str) -> bool {
    let (key, value) = match setting.find('=') {
        Some(eq) => (setting[..eq].to_lowercase(), &setting[eq + 1..]),
        None => (setting.to_lowercase(), ""),
    };
    if key.starts_with("alias.") {
        return value.trim_start().starts_with('!');
    }
    re::GIT_CONFIG_RUNS.is_match(&key)
}

fn git_subcommand<'a>(args: &'a [String], found: &mut HashSet<&'static str>) -> Option<&'a str> {
    let mut index = 0usize;
    while index < args.len() {
        let arg = &args[index];
        if !arg.starts_with('-') {
            return Some(arg.as_str());
        }
        let mut value: Option<&str> = None;
        if is_git_value_option(arg) {
            value = args.get(index + 1).map(String::as_str);
            index += 1;
        } else if arg.starts_with("-c") && arg.len() > 2 {
            value = Some(&arg[2..]);
        } else if re::GIT_ATTACHED_OPT.is_match(arg) {
            if arg.starts_with("--config-env=") {
                found.insert("unread");
            }
            index += 1;
            continue;
        }
        if (arg == "-c" || (arg.starts_with("-c") && arg.len() > 2))
            && let Some(val) = value
            && git_config_runs_code(val)
        {
            found.insert("unread");
        }
        if arg == "--config-env" {
            found.insert("unread");
        }
        index += 1;
    }
    None
}

fn read_words(words: &[String], reader: &mut Reader<'_>) {
    let joined = words.iter().map(|w| format!("'{}'", w.replace('\'', "'\\''"))).collect::<Vec<_>>().join(" ");
    read_commands(&joined, reader);
}

fn read_commands(text: &str, reader: &mut Reader<'_>) {
    if reader.depth > 4 {
        reader.found.insert("unread");
        return;
    }
    let parsed = parse_shell(text);
    if !parsed.complete {
        reader.found.insert("unread");
    }
    reader.depth += 1;
    for substitution in &parsed.substitutions {
        read_commands(substitution, reader);
    }
    reader.depth -= 1;

    for write in &parsed.writes {
        if re::DEVICE_FILES.is_match(&write.path) {
            continue;
        }
        if outside_project(&write.path, reader) {
            reader.found.insert("outside");
        }
        let verb = if write.append { "Edits" } else { "Writes" };
        reader.calm.insert(format!("{verb} {}", shown_name(&write.path)));
    }

    let mut fetch_in_pipeline = false;
    let fetch_substitution = parsed.substitutions.iter().any(|body| {
        parse_shell(body).commands.iter().any(|cmd| {
            let mut dummy = HashSet::new();
            let stripped = strip_wrappers(&cmd.words, &mut dummy, None);
            stripped.first().is_some_and(|w| is_fetcher(base_name(w)))
        })
    });

    for cmd in &parsed.commands {
        if !cmd.piped_from {
            fetch_in_pipeline = false;
        }
        let mut wrapped = Vec::new();
        let words = strip_wrappers(&cmd.words, &mut reader.found, Some(&mut wrapped));
        reader.depth += 1;
        for script in &wrapped {
            read_commands(script, reader);
        }
        reader.depth -= 1;
        if words.is_empty() {
            continue;
        }
        let name = base_name(&words[0]);
        let args = &words[1..];

        if matches!(name, "export" | "declare" | "typeset" | "local" | "readonly")
            && args.iter().any(|arg| re::CODE_LOADING_VARS.is_match(arg))
        {
            reader.found.insert("unread");
        }

        let ran = if is_interpreter(name) {
            script_file(args).or_else(|| args.iter().find(|a| !a.starts_with('-')).map(String::as_str))
        } else if name == "source" || name == "." {
            args.first().map(String::as_str)
        } else if words[0].contains('/') {
            Some(words[0].as_str())
        } else {
            None
        };
        if let Some(ran) = ran
            && reader.downloads.contains(base_name(ran))
        {
            reader.found.insert("downloaded");
        }
        if is_fetcher(name) {
            for file in fetched_files(name, args) {
                reader.downloads.insert(base_name(&file).to_owned());
            }
            for file in &cmd.writes {
                reader.downloads.insert(base_name(file).to_owned());
            }
        }
        for arg in args {
            if outside_project(arg, reader) {
                reader.found.insert("outside");
            }
        }
        if words[0].starts_with('~') || words[0].starts_with("..") {
            reader.found.insert("outside");
        }
        if words[0].contains('$') || words[0].contains('`') {
            reader.found.insert(if fetch_substitution { "downloaded" } else { "unread" });
        }

        if is_interpreter(name)
            && ((cmd.piped_from && fetch_in_pipeline && script_file(args).is_none()) || fetch_substitution)
        {
            reader.found.insert("downloaded");
        }
        if is_fetcher(name) {
            fetch_in_pipeline = true;
        }

        if is_network_command(name) {
            reader.found.insert("internet");
        }
        let subcommand = if name == "git" {
            git_subcommand(args, &mut reader.found)
        } else {
            args.iter().find(|a| !a.starts_with('-')).map(String::as_str)
        };
        if let Some(sub) = subcommand
            && is_network_subcommand(name, sub)
        {
            reader.found.insert("internet");
        }
        if name == "softwareupdate" && args.iter().any(|arg| is_network_subcommand("softwareupdate", arg)) {
            reader.found.insert("internet");
        }
        if name == "yarn" && subcommand.is_none() {
            reader.found.insert("internet");
        }
        if matches!(name, "python" | "python3")
            && args.first().map(String::as_str) == Some("-m")
            && matches!(args.get(1).map(String::as_str), Some("pip" | "ensurepip"))
            && args.iter().any(|a| a == "install")
        {
            reader.found.insert("internet");
        }
        if name == "rsync" && args.iter().any(|arg| arg.starts_with("rsync://") || re::RSYNC_REMOTE.is_match(arg)) {
            reader.found.insert("internet");
        }
        if name == "rsync" && args.iter().any(|arg| arg.starts_with("--delete")) {
            reader.found.insert("deletes");
        }

        if is_deleter(name) {
            reader.found.insert("deletes");
        }
        if name == "git" && matches!(subcommand, Some("clean" | "rm")) {
            reader.found.insert("deletes");
        }
        if name == "find" {
            if args.iter().any(|a| a == "-delete") {
                reader.found.insert("deletes");
            }
            if let Some(exec) = args.iter().position(|a| matches!(a.as_str(), "-exec" | "-execdir" | "-ok")) {
                let end = args[exec + 1..].iter().position(|a| a == ";" || a == "+").map(|p| exec + 1 + p);
                let inner = match end {
                    Some(e) => &args[exec + 1..e],
                    None => &args[exec + 1..],
                };
                reader.depth += 1;
                read_words(inner, reader);
                reader.depth -= 1;
            }
        }
        if is_stopper(name) {
            reader.found.insert("stops");
        }
        if name == "launchctl"
            && let Some(sub) = subcommand
            && is_launchctl_stop(sub)
        {
            reader.found.insert("stops");
        }
        if is_power(name) {
            reader.found.insert("power");
        }
        if name == "osascript" {
            let script = args.join(" ");
            if re::OSASCRIPT_ADMIN.is_match(&script) {
                reader.found.insert("admin");
            }
            if re::OSASCRIPT_QUIT.is_match(&script) {
                reader.found.insert("stops");
            }
        }
        if is_permissions(name) {
            reader.calm.insert("Changes file permissions".to_owned());
        }

        if is_shell(name) || name == "eval" {
            let script = if name == "eval" {
                let slice = if args.first().map(String::as_str) == Some("--") { &args[1..] } else { args };
                Some(slice.join(" "))
            } else {
                shell_script(args).map(str::to_owned)
            };
            if let Some(script) = script {
                reader.depth += 1;
                read_commands(&script, reader);
                reader.depth -= 1;
            }
        }

        let operands: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
        if name == "mkdir" {
            for folder in &operands {
                reader.calm.insert(format!("Makes folder {}", shown_name(folder)));
            }
        }
        if name == "touch" {
            for file in &operands {
                reader.calm.insert(format!("Creates {}", shown_name(file)));
            }
        }
        if name == "mv" {
            reader.calm.insert("Moves or renames files".to_owned());
        }
        if matches!(name, "cp" | "ditto") {
            reader.calm.insert("Copies files".to_owned());
        }
        if matches!(name, "sed" | "gsed")
            && args
                .iter()
                .any(|arg| arg == "-i" || arg.starts_with("-i") || arg == "--in-place" || re::INPLACE_I.is_match(arg))
            && operands.len() >= 2
            && let Some(file) = operands.last()
        {
            reader.calm.insert(format!("Edits {}", shown_name(file)));
        }
        if name == "perl"
            && args.iter().any(|arg| re::INPLACE_I.is_match(arg))
            && operands.len() >= 2
            && let Some(file) = operands.last()
        {
            reader.calm.insert(format!("Edits {}", shown_name(file)));
        }
        if name == "tee" {
            let appending = args.iter().any(|a| a == "-a" || a == "--append");
            for file in &operands {
                if re::DEVICE_FILES.is_match(file) {
                    continue;
                }
                let verb = if appending { "Edits" } else { "Writes" };
                reader.calm.insert(format!("{verb} {}", shown_name(file)));
            }
        }
        if let Some(runner) = script_runner(name)
            && let Some(file) = script_file(args)
        {
            reader.calm.insert(format!("Runs {} with {runner}", shown_name(file)));
        }
    }
}

const RISK_LABELS: &[(&str, &str)] = &[
    ("unread", "Aiden can’t read all of this command"),
    ("downloaded", "Runs a script from the internet"),
    ("deletes", "Deletes files"),
    ("admin", "Needs admin rights"),
    ("outside", "Uses files outside this project"),
    ("internet", "Uses the internet"),
    ("stops", "Stops programs"),
    ("power", "Shuts down or restarts the computer"),
];

/// Aiden's own tags for a shell command: what it would do that the person should know, read from
/// the command text alone. Risky tags come first and are never dropped; calm ones fill what room
/// is left.
#[must_use]
pub fn command_tags(command: &str, options: CommandReadingOptions<'_>) -> Vec<CommandTag> {
    let mut reader = Reader {
        root: options.workspace_root,
        home: options.home.map(|h| h.trim_end_matches('/').to_owned()),
        found: HashSet::new(),
        calm: IndexSet::new(),
        depth: 0,
        downloads: HashSet::new(),
    };
    if command.chars().count() > limits::COMMAND {
        reader.found.insert("unread");
    } else {
        read_commands(command, &mut reader);
    }
    let mut tags: Vec<CommandTag> = RISK_LABELS
        .iter()
        .filter(|(key, _)| reader.found.contains(key))
        .map(|(_, label)| CommandTag { label: (*label).to_owned(), tone: CommandTagTone::Risk })
        .collect();
    let room = limits::TAGS.saturating_sub(tags.len());
    for label in reader.calm.into_iter().take(room) {
        tags.push(CommandTag { label: clip(&label, limits::TAG_LABEL), tone: CommandTagTone::Calm });
    }
    tags
}

/// The plain-words reading for one approval: the model's description and Aiden's tags.
#[must_use]
pub fn command_reading(
    command: &str,
    description: Option<&Value>,
    options: CommandReadingOptions<'_>,
) -> CommandReading {
    CommandReading { explanation: description.and_then(command_explanation), tags: command_tags(command, options) }
}

/// The reading for a tool call that needs approval, when the call runs a shell command
/// (`run_command`). Anything else has none.
#[must_use]
pub fn command_reading_for_call(
    tool_name: &str,
    args: &Value,
    options: CommandReadingOptions<'_>,
) -> Option<CommandReading> {
    if tool_name != "run_command" {
        return None;
    }
    let obj = args.as_object()?;
    let command = obj.get("command")?.as_str()?;
    if command.trim().is_empty() {
        return None;
    }
    Some(command_reading(command, obj.get("description"), options))
}

/// Validates a reading received over IPC or from a journal. Anything malformed is dropped, never
/// repaired.
#[must_use]
pub fn parse_command_reading(value: &Value) -> Option<CommandReading> {
    let record = value.as_object()?;
    if record.keys().any(|key| key != "explanation" && key != "tags") {
        return None;
    }
    let raw_tags = record.get("tags")?.as_array()?;
    if raw_tags.len() > limits::TAGS {
        return None;
    }
    let mut tags = Vec::with_capacity(raw_tags.len());
    for entry in raw_tags {
        let obj = entry.as_object()?;
        if obj.keys().any(|key| key != "label" && key != "tone") {
            return None;
        }
        let label = obj.get("label")?.as_str()?;
        if label.trim().is_empty() || label.chars().count() > limits::TAG_LABEL {
            return None;
        }
        let tone = match obj.get("tone")?.as_str()? {
            "calm" => CommandTagTone::Calm,
            "risk" => CommandTagTone::Risk,
            _ => return None,
        };
        tags.push(CommandTag { label: label.to_owned(), tone });
    }
    if let Some(raw_explanation) = record.get("explanation") {
        let explanation = command_explanation(raw_explanation)?;
        if raw_explanation.as_str() != Some(explanation.as_str()) {
            return None;
        }
        return Some(CommandReading { explanation: Some(explanation), tags });
    }
    Some(CommandReading { explanation: None, tags })
}
