//! `main/services/skills-discovery.ts` and `claude-plugin-skill-roots.ts`: Agent Skills on disk.
//!
//! Each skill is a folder containing a `SKILL.md` with YAML frontmatter (name, description) and a
//! Markdown body used as the instructions. Global roots are `~/.agents`, `~/.claude`, `~/.aiden`
//! and enabled installed Claude plugins; workspace roots are the same under the workspace folder.
//! Workspace skills win over global skills of the same name.
//!
//! Discovery is a security boundary: every root keeps one identity from open to read, symbolic
//! links never contribute bytes, and per-source candidate, traversal and byte budgets bound a
//! hostile folder. Invalid files are skipped alone; malformed frontmatter never hides a neighbor.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use aiden_fs::read::{FileIdentity, open_no_follow, read_regular_file};
use aiden_json::Value;
use aiden_shared::js;
use async_trait::async_trait;
use icu_normalizer::ComposingNormalizerBorrowed;

use crate::core::{DiscoveredSkill, INSTRUCTION_BYTES, SAFE_NAME_CHARACTERS, SkillSource};

/// `SKILL_DISCOVERY_LIMITS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkillDiscoveryLimits {
    /// Candidates per source.
    pub candidates_per_source: usize,
    /// Directory entries traversed per source.
    pub traversed_entries_per_source: usize,
    /// Aggregate instruction bytes per source.
    pub aggregate_bytes_per_source: usize,
    /// Relative path depth.
    pub relative_depth: usize,
}

/// `SKILL_DISCOVERY_LIMITS`.
pub const SKILL_DISCOVERY_LIMITS: SkillDiscoveryLimits = SkillDiscoveryLimits {
    candidates_per_source: 1_000,
    traversed_entries_per_source: 4_000,
    aggregate_bytes_per_source: 16 * 1024 * 1024,
    relative_depth: 12,
};

/// `AIDEN_DIR_NAME`.
pub const AIDEN_DIR_NAME: &str = ".aiden";

/// `PLUGIN_DISCOVERY_LIMITS.metadataBytes`.
pub const PLUGIN_DISCOVERY_METADATA_BYTES: u64 = 1024 * 1024;
const PLUGIN_DISCOVERY_PLUGINS: usize = 128;
const PLUGIN_DISCOVERY_PATHS: usize = 16;

/// `Frontmatter`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillFrontmatter {
    /// `modelInvocable` (`disable-model-invocation` inverted).
    pub model_invocable: Option<bool>,
    /// `userInvocable`.
    pub user_invocable: Option<bool>,
    /// Authored name.
    pub name: Option<String>,
    /// Authored description.
    pub description: Option<String>,
}

/// `parseSkillMd`'s result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSkillMd {
    /// Top-level metadata.
    pub frontmatter: SkillFrontmatter,
    /// The markdown body, trimmed.
    pub body: String,
}

/// Deterministic filesystem-race seam used only by focused discovery tests.
#[async_trait]
pub trait SkillDiscoveryTestHooks: Send + Sync {
    /// Runs after the root's directory identity is read and before its realpath is trusted.
    async fn before_skill_root_realpath(&self, _root: &Path) {}

    /// Runs after containment checks and before the bound file is opened.
    async fn before_skill_file_open(&self, _skill_md: &Path) {}

    /// Whether this is the no-op hook set (`Object.keys(testHooks).length === 0`).
    fn is_empty(&self) -> bool {
        false
    }
}

/// No hooks.
pub struct NoSkillDiscoveryHooks;

#[async_trait]
impl SkillDiscoveryTestHooks for NoSkillDiscoveryHooks {
    fn is_empty(&self) -> bool {
        true
    }
}

/// `parseSkillMd`: read only top-level string/boolean metadata from the YAML syntax tree.
pub fn parse_skill_md(input: &str) -> Option<ParsedSkillMd> {
    let raw = input.strip_prefix('\u{feff}').unwrap_or(input);
    let Some(rest) = strip_opening(raw) else {
        return Some(ParsedSkillMd { frontmatter: SkillFrontmatter::default(), body: js::trim(raw).to_owned() });
    };
    let closing = find_closing(rest)?;
    let metadata = &rest[..closing.start];
    let body = js::trim(&rest[closing.end..]).to_owned();
    let entries = parse_frontmatter_map(metadata).ok()?;
    let mut frontmatter = SkillFrontmatter::default();
    for (key, node) in &entries {
        match key.as_str() {
            "name" => match node {
                YamlNode::Str(value) => frontmatter.name = Some(value.clone()),
                _ => return None,
            },
            "description" => match node {
                YamlNode::Str(value) => frontmatter.description = Some(collapse_description(value)),
                _ => return None,
            },
            "disable-model-invocation" => match node {
                YamlNode::Bool(value) => frontmatter.model_invocable = Some(!value),
                _ => return None,
            },
            "user-invocable" => match node {
                YamlNode::Bool(value) => frontmatter.user_invocable = Some(*value),
                _ => return None,
            },
            _ => {}
        }
    }
    Some(ParsedSkillMd { frontmatter, body })
}

/// `description.replace(/[\r\n\t]+/g, " ").trim()`.
fn collapse_description(value: &str) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for c in value.chars() {
        if c == '\r' || c == '\n' || c == '\t' {
            pending_space = true;
        } else {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(c);
        }
    }
    js::trim(&out).to_owned()
}

/// `/^---[\t ]*\r?\n/`.
fn strip_opening(raw: &str) -> Option<&str> {
    let rest = raw.strip_prefix("---")?;
    let rest = rest.trim_start_matches(['\t', ' ']);
    rest.strip_prefix("\r\n").or_else(|| rest.strip_prefix('\n'))
}

struct Closing {
    start: usize,
    end: usize,
}

/// `/^---[\t ]*(?:\r?\n|$)/m`: the first line that is exactly `---` plus optional tabs/spaces.
fn find_closing(rest: &str) -> Option<Closing> {
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        let without_newline = line.strip_suffix('\n').unwrap_or(line);
        let without_cr = without_newline.strip_suffix('\r').unwrap_or(without_newline);
        if without_cr.trim_end_matches(['\t', ' ']) == "---" {
            return Some(Closing { start: offset, end: offset + line.len() });
        }
        offset += line.len();
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum YamlNode {
    Str(String),
    Bool(bool),
    Other,
}

/// Parse the top-level mapping. `Err(())` is a YAML error: skip this file alone.
fn parse_frontmatter_map(text: &str) -> Result<Vec<(String, YamlNode)>, ()> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut entries: Vec<(String, YamlNode)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut index = 0;
    let mut explicit_key: Option<String> = None;
    while index < lines.len() {
        let line = lines[index].strip_suffix('\r').unwrap_or(lines[index]);
        index += 1;
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        if let Some(rest) = line.strip_prefix(": ") {
            let Some(key) = explicit_key.take() else { return Err(()) };
            let value = parse_inline_value(rest)?;
            if !seen.insert(key.clone()) {
                return Err(());
            }
            entries.push((key, value));
            continue;
        }
        if line == ":" {
            return Err(());
        }
        if line == "-" || line.starts_with("- ") {
            return Err(());
        }
        if let Some(rest) = line.strip_prefix("? ") {
            let rest = rest.trim();
            if rest.starts_with('"') || rest.starts_with('\'') {
                let (key, after) =
                    if rest.starts_with('"') { parse_double_quoted(rest)? } else { parse_single_quoted(rest)? };
                if !after.trim().is_empty() {
                    return Err(());
                }
                explicit_key = Some(key);
                continue;
            }
            if rest.is_empty() || rest.starts_with(['[', '{', '*', '!', '&']) || rest.contains(':') {
                return Err(());
            }
            explicit_key = Some(rest.to_owned());
            continue;
        }
        if line == "?" {
            return Err(());
        }
        let (key, rest) = parse_key(line)?;
        let trimmed = rest.trim_start();
        if let Some(indicator) = trimmed.strip_prefix(['|', '>']) {
            let value = read_block_scalar(indicator, trimmed.starts_with('>'), &lines, &mut index)?;
            if !seen.insert(key.clone()) {
                return Err(());
            }
            entries.push((key, YamlNode::Str(value)));
            continue;
        }
        let rest = strip_anchor(rest);
        let value = if rest.trim().is_empty() {
            read_block_value(&lines, &mut index);
            YamlNode::Other
        } else {
            parse_inline_value(rest)?
        };
        if !seen.insert(key.clone()) {
            return Err(());
        }
        entries.push((key, value));
    }
    if explicit_key.is_some() { Err(()) } else { Ok(entries) }
}

fn strip_key_anchor(line: &str) -> &str {
    let line = line.trim_start();
    let Some(after) = line.strip_prefix('&') else { return line };
    match after.find(char::is_whitespace) {
        Some(end) => line[end + 2..].trim_start(),
        None => "",
    }
}

fn strip_anchor(rest: &str) -> &str {
    let trimmed = rest.trim_start();
    let Some(after) = trimmed.strip_prefix('&') else { return trimmed };
    match after.find(char::is_whitespace) {
        Some(end) => trimmed[end + 2..].trim_start(),
        None => "",
    }
}

fn parse_key(line: &str) -> Result<(String, &str), ()> {
    let line = strip_key_anchor(line);
    if line.starts_with('"') {
        let (key, rest) = parse_double_quoted(line)?;
        let rest = rest.strip_prefix(':').ok_or(())?;
        return Ok((key, rest));
    }
    if line.starts_with('\'') {
        let (key, rest) = parse_single_quoted(line)?;
        let rest = rest.strip_prefix(':').ok_or(())?;
        return Ok((key, rest));
    }
    if line.starts_with(['[', '{', '*', '!', '?', '-']) {
        return Err(());
    }
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b':' && (index + 1 == bytes.len() || bytes[index + 1].is_ascii_whitespace()) {
            let key = line[..index].trim();
            if key.is_empty() {
                return Err(());
            }
            return Ok((key.to_owned(), &line[index + 1..]));
        }
        index += 1;
    }
    Err(())
}

fn read_block_scalar(indicator: &str, folded: bool, lines: &[&str], index: &mut usize) -> Result<String, ()> {
    let mut rest = indicator;
    let mut chomp = ' ';
    if let Some(next) = rest.chars().next()
        && matches!(next, '-' | '+')
    {
        chomp = next;
        rest = &rest[1..];
    }
    let rest = rest.trim_end_matches(['\t', ' ']);
    if !rest.is_empty() && !rest.starts_with('#') {
        return Err(());
    }
    let mut collected: Vec<(usize, String)> = Vec::new();
    let mut consumed = *index;
    while consumed < lines.len() {
        let line = lines[consumed].strip_suffix('\r').unwrap_or(lines[consumed]);
        if line.trim().is_empty() {
            collected.push((usize::MAX, String::new()));
            consumed += 1;
            continue;
        }
        let indent = line.len() - line.trim_start_matches(' ').len();
        if indent == 0 {
            break;
        }
        collected.push((indent, line.to_owned()));
        consumed += 1;
    }
    *index = consumed;
    let Some(indent) = collected.iter().filter(|(indent, _)| *indent != usize::MAX).map(|(indent, _)| *indent).min()
    else {
        return Ok(String::new());
    };
    let mut value = String::new();
    let mut previous_had_text = false;
    for (line_indent, line) in &collected {
        if *line_indent == usize::MAX || line.trim().is_empty() {
            value.push('\n');
            previous_had_text = false;
            continue;
        }
        let text = &line[indent.min(*line_indent)..];
        if previous_had_text {
            value.push(if folded { ' ' } else { '\n' });
        }
        value.push_str(text);
        previous_had_text = true;
    }
    match chomp {
        '-' => {
            while value.ends_with('\n') {
                value.pop();
            }
        }
        '+' => value.push('\n'),
        _ => {
            while value.ends_with('\n') {
                value.pop();
            }
            value.push('\n');
        }
    }
    Ok(value)
}

fn read_block_value(lines: &[&str], index: &mut usize) {
    // Nested block content never carries skill identity: skip every indented (or blank) line.
    let mut consumed = *index;
    while consumed < lines.len() {
        let line = lines[consumed].strip_suffix('\r').unwrap_or(lines[consumed]);
        if line.trim().is_empty() || line.starts_with(' ') || line.starts_with('\t') {
            consumed += 1;
            continue;
        }
        break;
    }
    *index = consumed;
}

fn parse_inline_value(rest: &str) -> Result<YamlNode, ()> {
    let rest = rest.trim_start();
    if rest.starts_with('*') {
        return Ok(YamlNode::Other);
    }
    if rest.starts_with('!') {
        return Err(());
    }
    if rest.starts_with('[') || rest.starts_with('{') {
        validate_flow(rest)?;
        return Ok(YamlNode::Other);
    }
    // These cannot begin plain text on the line of its key.
    if rest.starts_with([']', '}', ','])
        || rest.strip_prefix(['-', '?', ':']).is_some_and(|after| after.starts_with([' ', '\t']))
    {
        return Err(());
    }
    if rest.starts_with('"') {
        let (value, after) = parse_double_quoted(rest)?;
        if !is_comment(after) {
            return Err(());
        }
        return Ok(YamlNode::Str(value));
    }
    if rest.starts_with('\'') {
        let (value, after) = parse_single_quoted(rest)?;
        if !is_comment(after) {
            return Err(());
        }
        return Ok(YamlNode::Str(value));
    }
    let plain = strip_plain_comment(rest).trim();
    if plain.is_empty() || matches!(plain, "~" | "null" | "Null" | "NULL") {
        return Ok(YamlNode::Other);
    }
    match plain {
        "true" | "True" | "TRUE" => return Ok(YamlNode::Bool(true)),
        "false" | "False" | "FALSE" => return Ok(YamlNode::Bool(false)),
        _ => {}
    }
    if is_yaml_number(plain) {
        return Ok(YamlNode::Other);
    }
    Ok(YamlNode::Str(plain.to_owned()))
}

fn is_comment(after: &str) -> bool {
    let rest = after.trim_start();
    rest.is_empty() || rest.starts_with('#')
}

fn strip_plain_comment(value: &str) -> &str {
    let bytes = value.as_bytes();
    let mut index = 1;
    while index < bytes.len() {
        if bytes[index] == b'#' && bytes[index - 1].is_ascii_whitespace() {
            return &value[..index];
        }
        index += 1;
    }
    value
}

/// Plain scalars that YAML 1.2 core resolves to a number. Dates (`2026-01-01`) and base-60 numbers
/// (`12:30`) are text there, and so are descriptions like `3D: make models` and `2-step helper`.
fn is_yaml_number(value: &str) -> bool {
    let digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    if let Some(octal) = value.strip_prefix("0o") {
        return !octal.is_empty() && octal.bytes().all(|byte| matches!(byte, b'0'..=b'7'));
    }
    if let Some(hex) = value.strip_prefix("0x") {
        return !hex.is_empty() && hex.bytes().all(|byte| byte.is_ascii_hexdigit());
    }
    if matches!(value, ".nan" | ".NaN" | ".NAN") {
        return true;
    }
    let unsigned = value.strip_prefix(['-', '+']).unwrap_or(value);
    if matches!(unsigned, ".inf" | ".Inf" | ".INF") {
        return true;
    }
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent.strip_prefix(['-', '+']).unwrap_or(exponent))),
        None => (unsigned, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    digits(whole)
        && digits(fraction)
        && !(whole.is_empty() && fraction.is_empty())
        && exponent.is_none_or(|exponent| !exponent.is_empty() && digits(exponent))
}

fn parse_double_quoted(value: &str) -> Result<(String, &str), ()> {
    let mut out = String::new();
    let mut chars = value.char_indices();
    chars.next();
    while let Some((index, c)) = chars.next() {
        match c {
            '"' => return Ok((out, &value[index + 1..])),
            '\\' => {
                let Some((_, escaped)) = chars.next() else { return Err(()) };
                match escaped {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    '/' => out.push('/'),
                    '0' => out.push('\0'),
                    other => out.push(other),
                }
            }
            c => out.push(c),
        }
    }
    Err(())
}

fn parse_single_quoted(value: &str) -> Result<(String, &str), ()> {
    let mut out = String::new();
    let mut chars = value.char_indices();
    chars.next();
    while let Some((index, c)) = chars.next() {
        if c == '\'' {
            let mut clone = chars.clone();
            if let Some((_, '\'')) = clone.next() {
                chars = clone;
                out.push('\'');
                continue;
            }
            return Ok((out, &value[index + 1..]));
        }
        out.push(c);
    }
    Err(())
}

fn validate_flow(value: &str) -> Result<(), ()> {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for c in value.chars() {
        if let Some(active) = quote {
            if escaped {
                escaped = false;
                continue;
            }
            if c == '\\' && active == '"' {
                escaped = true;
                continue;
            }
            if c == active {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '[' | '{' => depth += 1,
            ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(());
                }
                if depth < 0 {
                    return Err(());
                }
            }
            '#' if depth == 0 => break,
            _ => {}
        }
    }
    if depth == 0 { Ok(()) } else { Err(()) }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Search {
    base: String,
    max_depth: usize,
    base_skill: bool,
}

fn search(base: &str, max_depth: usize, base_skill: bool) -> Search {
    Search { base: base.to_owned(), max_depth, base_skill }
}

fn agents_searches() -> Vec<Search> {
    vec![search("", 1, false), search("skills", SKILL_DISCOVERY_LIMITS.relative_depth, false)]
}

fn claude_searches() -> Vec<Search> {
    vec![search("skills", SKILL_DISCOVERY_LIMITS.relative_depth, false)]
}

fn aiden_searches() -> Vec<Search> {
    vec![
        search("skill", SKILL_DISCOVERY_LIMITS.relative_depth, false),
        search("skills", SKILL_DISCOVERY_LIMITS.relative_depth, false),
    ]
}

#[derive(Debug, Clone)]
struct ScanConfig {
    root: PathBuf,
    searches: Vec<Search>,
    source: SkillSource,
    priority: u32,
    namespace: Option<String>,
}

#[derive(Debug, Clone, Copy, Default)]
struct DiscoveryBudget {
    candidates: usize,
    traversed_entries: usize,
    aggregate_bytes: usize,
}

impl DiscoveryBudget {
    fn exhausted(&self) -> bool {
        self.candidates >= SKILL_DISCOVERY_LIMITS.candidates_per_source
            || self.traversed_entries >= SKILL_DISCOVERY_LIMITS.traversed_entries_per_source
            || self.aggregate_bytes >= SKILL_DISCOVERY_LIMITS.aggregate_bytes_per_source
    }
}

fn dir_exists(path: &Path) -> bool {
    std::fs::metadata(path).map(|metadata| metadata.is_dir()).unwrap_or(false)
}

fn identity(metadata: &std::fs::Metadata) -> FileIdentity {
    use std::os::unix::fs::MetadataExt as _;
    FileIdentity { device: metadata.dev(), inode: metadata.ino() }
}

/// `isPathInside` with component comparison (no `/root-evil` prefix aliasing).
fn path_inside(root: &Path, candidate: &Path) -> Option<PathBuf> {
    candidate.strip_prefix(root).ok().map(Path::to_path_buf)
}

fn display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn assert_no_symlink_segments(root: &Path, candidate: &Path) -> Result<(), String> {
    let Some(relative) = path_inside(root, candidate) else {
        return Err("Invalid skill path.".to_owned());
    };
    if relative.as_os_str().is_empty() {
        return Err("Invalid skill path.".to_owned());
    }
    let mut current = root.to_path_buf();
    for segment in relative.components() {
        current.push(segment);
        let metadata = std::fs::symlink_metadata(&current).map_err(|error| error.to_string())?;
        if metadata.file_type().is_symlink() {
            return Err("Skill paths cannot contain symbolic links.".to_owned());
        }
    }
    Ok(())
}

struct ReadFile {
    text: String,
    bytes_read: usize,
}

enum ReadFailure {
    Skip,
    Limit(usize),
}

async fn read_bounded_skill_file(
    skill_root: &Path,
    skill_md: &Path,
    aggregate_remaining: usize,
    hooks: &dyn SkillDiscoveryTestHooks,
    expected_root: FileIdentity,
) -> Result<ReadFile, ReadFailure> {
    let real_root = std::fs::canonicalize(skill_root).map_err(|_| ReadFailure::Skip)?;
    let root_file = open_no_follow(&real_root).map_err(|_| ReadFailure::Skip)?;
    let root_identity = identity(&root_file.metadata().map_err(|_| ReadFailure::Skip)?);
    if root_identity != expected_root {
        return Err(ReadFailure::Skip);
    }
    assert_no_symlink_segments(&real_root, skill_md).map_err(|_| ReadFailure::Skip)?;
    let real_skill_md = std::fs::canonicalize(skill_md).map_err(|_| ReadFailure::Skip)?;
    if path_inside(&real_root, &real_skill_md).is_none() {
        return Err(ReadFailure::Skip);
    }
    hooks.before_skill_file_open(skill_md).await;
    let file = open_no_follow(&real_skill_md).map_err(|_| ReadFailure::Skip)?;
    let stat = file.metadata().map_err(|_| ReadFailure::Skip)?;
    if !stat.is_file() {
        return Err(ReadFailure::Skip);
    }
    // Bind containment to the descriptors whose bytes are accepted.
    let verified_root = std::fs::canonicalize(&real_root).map_err(|_| ReadFailure::Skip)?;
    let verified_root_stat = std::fs::metadata(&verified_root).map_err(|_| ReadFailure::Skip)?;
    if verified_root != real_root || identity(&verified_root_stat) != root_identity {
        return Err(ReadFailure::Skip);
    }
    assert_no_symlink_segments(&real_root, skill_md).map_err(|_| ReadFailure::Skip)?;
    let verified_skill_md = std::fs::canonicalize(skill_md).map_err(|_| ReadFailure::Skip)?;
    if path_inside(&real_root, &verified_skill_md).is_none() {
        return Err(ReadFailure::Skip);
    }
    let verified_skill_stat = std::fs::metadata(&verified_skill_md).map_err(|_| ReadFailure::Skip)?;
    if identity(&verified_skill_stat) != identity(&stat) {
        return Err(ReadFailure::Skip);
    }
    if stat.len() > INSTRUCTION_BYTES as u64 {
        return Err(ReadFailure::Skip);
    }
    if stat.len() > aggregate_remaining as u64 {
        return Err(ReadFailure::Limit(aggregate_remaining));
    }
    let read_limit = INSTRUCTION_BYTES.min(aggregate_remaining);
    use std::io::Read as _;
    let mut buffer = Vec::new();
    file.take(read_limit as u64 + 1).read_to_end(&mut buffer).map_err(|_| ReadFailure::Skip)?;
    if buffer.len() > read_limit {
        return Err(ReadFailure::Limit(buffer.len()));
    }
    Ok(ReadFile { text: String::from_utf8_lossy(&buffer).into_owned(), bytes_read: buffer.len() })
}

fn join_relative(base: &str, name: &str) -> String {
    if base.is_empty() || base == "." { name.to_owned() } else { format!("{base}/{name}") }
}

/// `boundedSkillPaths`: BFS over one search base, sorted entries, no symlinks.
fn bounded_skill_paths(config: &ScanConfig, budget: &mut DiscoveryBudget) -> Vec<String> {
    let mut found = Vec::new();
    for search in &config.searches {
        if budget.exhausted() {
            break;
        }
        let base = if search.base.is_empty() { config.root.clone() } else { config.root.join(&search.base) };
        let Ok(base_stat) = std::fs::symlink_metadata(&base) else { continue };
        if !base_stat.is_dir() || base_stat.file_type().is_symlink() {
            continue;
        }
        let mut queue: std::collections::VecDeque<(PathBuf, String, usize)> = std::collections::VecDeque::new();
        queue.push_back((base, search.base.clone(), 0));
        while let Some((current, relative, depth)) = queue.pop_front() {
            if budget.exhausted() {
                break;
            }
            let mut entries: Vec<(String, bool, bool)> = Vec::new();
            let Ok(directory) = std::fs::read_dir(&current) else { continue };
            for entry in directory.flatten() {
                budget.traversed_entries += 1;
                if budget.traversed_entries > SKILL_DISCOVERY_LIMITS.traversed_entries_per_source {
                    break;
                }
                let Ok(file_type) = entry.file_type() else { continue };
                if file_type.is_symlink() {
                    continue;
                }
                entries.push((
                    entry.file_name().to_string_lossy().into_owned(),
                    file_type.is_dir(),
                    file_type.is_file(),
                ));
            }
            entries.sort_by(|left, right| left.0.cmp(&right.0));
            for (name, is_directory, is_file) in entries {
                let child_relative = join_relative(&relative, &name);
                if is_file && name == "SKILL.md" && (depth >= 1 || search.base_skill) {
                    found.push(child_relative);
                } else if is_directory && depth < search.max_depth {
                    queue.push_back((current.join(&name), child_relative, depth + 1));
                }
            }
        }
    }
    found
}

async fn scan_patterns(
    config: &ScanConfig,
    budget: &mut DiscoveryBudget,
    hooks: &dyn SkillDiscoveryTestHooks,
) -> Vec<DiscoveredSkill> {
    if !dir_exists(&config.root) {
        return Vec::new();
    }
    let Ok(root_stat) = std::fs::symlink_metadata(&config.root) else { return Vec::new() };
    if !root_stat.is_dir() || root_stat.file_type().is_symlink() {
        return Vec::new();
    }
    let root_identity = identity(&root_stat);
    hooks.before_skill_root_realpath(&config.root).await;
    let Ok(real_root) = std::fs::canonicalize(&config.root) else { return Vec::new() };
    let Ok(resolved_root_stat) = std::fs::metadata(&real_root) else { return Vec::new() };
    if !resolved_root_stat.is_dir() || identity(&resolved_root_stat) != root_identity {
        return Vec::new();
    }
    let stable = ScanConfig { root: real_root.clone(), ..config.clone() };

    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    let mut skills = Vec::new();
    for relative in bounded_skill_paths(&stable, budget) {
        if budget.exhausted() {
            break;
        }
        if relative.split('/').count() > SKILL_DISCOVERY_LIMITS.relative_depth {
            continue;
        }
        let skill_md = real_root.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
        if !seen_paths.insert(skill_md.clone()) {
            continue;
        }
        let remaining = SKILL_DISCOVERY_LIMITS.aggregate_bytes_per_source.saturating_sub(budget.aggregate_bytes);
        let raw = match read_bounded_skill_file(&real_root, &skill_md, remaining, hooks, root_identity).await {
            Ok(read) => {
                budget.aggregate_bytes += read.bytes_read;
                read.text
            }
            Err(ReadFailure::Limit(attempted)) => {
                budget.aggregate_bytes = SKILL_DISCOVERY_LIMITS
                    .aggregate_bytes_per_source
                    .min(budget.aggregate_bytes.saturating_add(attempted));
                continue;
            }
            Err(ReadFailure::Skip) => continue,
        };
        let Some(parsed) = parse_skill_md(&raw) else { continue };
        let entry_name = skill_md
            .parent()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let plain_name = js::trim(parsed.frontmatter.name.as_deref().unwrap_or(&entry_name)).to_owned();
        let name = match &config.namespace {
            Some(namespace) => format!("{namespace}:{plain_name}"),
            None => plain_name.clone(),
        };
        let instructions = if !parsed.body.is_empty() {
            parsed.body.clone()
        } else {
            parsed.frontmatter.description.clone().unwrap_or_default()
        };
        if plain_name.is_empty() || instructions.is_empty() {
            continue;
        }
        if config.namespace.is_some()
            && ComposingNormalizerBorrowed::new_nfkc().normalize(&name).chars().count() > SAFE_NAME_CHARACTERS
        {
            continue;
        }
        let namespace = config.namespace.as_ref().map(|namespace| format!("{namespace}:")).unwrap_or_default();
        skills.push(DiscoveredSkill {
            id: format!("{}:{:02}:{}{}", config.source.as_str(), config.priority, namespace, display(&skill_md)),
            name,
            description: js::trim(parsed.frontmatter.description.as_deref().unwrap_or("")).to_owned(),
            instructions,
            model_invocable: Some(parsed.frontmatter.model_invocable.unwrap_or(true)),
            user_invocable: Some(parsed.frontmatter.user_invocable.unwrap_or(true)),
            source: config.source,
            path: display(&skill_md),
        });
        budget.candidates += 1;
        if budget.exhausted() {
            break;
        }
    }
    skills
}

async fn scan_scoped_roots(
    mut roots: Vec<ScanConfig>,
    source: SkillSource,
    hooks: &dyn SkillDiscoveryTestHooks,
) -> Vec<DiscoveredSkill> {
    if roots.is_empty() {
        return Vec::new();
    }
    roots.sort_by(|left, right| left.priority.cmp(&right.priority).then_with(|| left.root.cmp(&right.root)));
    // Independent source budgets prevent a hostile workspace from starving global skills.
    let mut budget = DiscoveryBudget::default();
    let mut results = Vec::new();
    for config in &roots {
        if config.source != source || budget.exhausted() {
            continue;
        }
        results.extend(scan_patterns(config, &mut budget, hooks).await);
    }
    results
}

fn global_roots(home: &Path, aiden_dir: &Path, plugins: &[ScanConfig]) -> Vec<ScanConfig> {
    let mut roots = vec![
        ScanConfig {
            root: home.join(".agents"),
            searches: agents_searches(),
            source: SkillSource::Global,
            priority: 20,
            namespace: None,
        },
        ScanConfig {
            root: home.join(".claude"),
            searches: claude_searches(),
            source: SkillSource::Global,
            priority: 10,
            namespace: None,
        },
        ScanConfig {
            root: aiden_dir.to_path_buf(),
            searches: aiden_searches(),
            source: SkillSource::Global,
            priority: 0,
            namespace: None,
        },
    ];
    roots.extend(plugins.iter().cloned());
    roots
}

fn workspace_roots(workspace_root: &Path, plugins: &[ScanConfig]) -> Vec<ScanConfig> {
    let mut roots = vec![
        ScanConfig {
            root: workspace_root.join(".agents"),
            searches: agents_searches(),
            source: SkillSource::Workspace,
            priority: 20,
            namespace: None,
        },
        ScanConfig {
            root: workspace_root.join(".claude"),
            searches: claude_searches(),
            source: SkillSource::Workspace,
            priority: 10,
            namespace: None,
        },
        ScanConfig {
            root: workspace_root.join(AIDEN_DIR_NAME),
            searches: aiden_searches(),
            source: SkillSource::Workspace,
            priority: 0,
            namespace: None,
        },
    ];
    roots.extend(plugins.iter().cloned());
    roots
}

type CandidateCache = Mutex<HashMap<String, (f64, Vec<DiscoveredSkill>)>>;

static GLOBAL_CANDIDATES_CACHE: LazyLock<CandidateCache> = LazyLock::new(|| Mutex::new(HashMap::new()));
static DISCOVERY_CACHE: LazyLock<CandidateCache> = LazyLock::new(|| Mutex::new(HashMap::new()));

const GLOBAL_CANDIDATES_CACHE_LIMIT: usize = 10;
const DISCOVERY_CACHE_TTL_MS: f64 = 5_000.0;
const DISCOVERY_CACHE_LIMIT: usize = 50;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `invalidateSkillDiscoveryCache`.
pub fn invalidate_skill_discovery_cache() {
    lock(&DISCOVERY_CACHE).clear();
    lock(&GLOBAL_CANDIDATES_CACHE).clear();
}

async fn scan_all_skill_candidates(
    workspace_root: Option<&Path>,
    home: &Path,
    aiden: &Path,
    hooks: &dyn SkillDiscoveryTestHooks,
    use_cached_globals: bool,
    now_ms: f64,
) -> Vec<DiscoveredSkill> {
    let plugin_configs = plugin_scan_configs(home, workspace_root).await;
    let workspace_plugins: Vec<ScanConfig> =
        plugin_configs.iter().filter(|config| config.source == SkillSource::Workspace).cloned().collect();
    let global_plugins: Vec<ScanConfig> =
        plugin_configs.iter().filter(|config| config.source == SkillSource::Global).cloned().collect();
    let use_cache = use_cached_globals && hooks.is_empty();
    let workspace_scan = async {
        match workspace_root {
            Some(root) => {
                scan_scoped_roots(workspace_roots(root, &workspace_plugins), SkillSource::Workspace, hooks).await
            }
            None => Vec::new(),
        }
    };
    let global_scan = async {
        if use_cache {
            let key = format!(
                "{}\u{1f}{}\u{1f}{}",
                display(home),
                display(aiden),
                global_plugins
                    .iter()
                    .map(|config| format!(
                        "{}:{}:{}",
                        config.source.as_str(),
                        display(&config.root),
                        config.namespace.clone().unwrap_or_default()
                    ))
                    .collect::<Vec<_>>()
                    .join("|")
            );
            let now = now_ms;
            if let Some((expires, result)) = lock(&GLOBAL_CANDIDATES_CACHE).get(&key).cloned()
                && expires > now
            {
                return result;
            }
            {
                let mut cache = lock(&GLOBAL_CANDIDATES_CACHE);
                if cache.len() >= GLOBAL_CANDIDATES_CACHE_LIMIT
                    && let Some(oldest) = cache.keys().next().cloned()
                {
                    cache.remove(&oldest);
                }
            }
            let result =
                scan_scoped_roots(global_roots(home, aiden, &global_plugins), SkillSource::Global, hooks).await;
            lock(&GLOBAL_CANDIDATES_CACHE).insert(key, (now + DISCOVERY_CACHE_TTL_MS, result.clone()));
            return result;
        }
        scan_scoped_roots(global_roots(home, aiden, &global_plugins), SkillSource::Global, hooks).await
    };
    let (workspace_skills, global_skills) = tokio::join!(workspace_scan, global_scan);
    let mut all = workspace_skills;
    all.extend(global_skills);
    all
}

/// Uncached candidates for the authoritative registry, including collisions.
pub async fn discover_skill_candidates(
    workspace_root: Option<&Path>,
    home: &Path,
    hooks: &dyn SkillDiscoveryTestHooks,
) -> Vec<DiscoveredSkill> {
    let aiden = home.join(AIDEN_DIR_NAME);
    scan_all_skill_candidates(workspace_root, home, &aiden, hooks, false, 0.0).await
}

/// [`discover_skill_candidates`] with the profile's Aiden config dir (`aidenConfigDir()`: the
/// `AIDEN_CONFIG_DIR` override or `<home>/.aiden`) as the global `.aiden` root. TS uses it whenever
/// no home is injected, so redirecting the config directory moves global skill discovery with it.
pub async fn discover_skill_candidates_in(
    workspace_root: Option<&Path>,
    home: &Path,
    aiden_dir: &Path,
    hooks: &dyn SkillDiscoveryTestHooks,
) -> Vec<DiscoveredSkill> {
    scan_all_skill_candidates(workspace_root, home, aiden_dir, hooks, false, 0.0).await
}

/// [`discover_skill_candidates_with_cached_globals`] with the profile's Aiden config dir.
pub async fn discover_skill_candidates_with_cached_globals_in(
    workspace_root: Option<&Path>,
    home: &Path,
    aiden_dir: &Path,
    now_ms: f64,
) -> Vec<DiscoveredSkill> {
    scan_all_skill_candidates(workspace_root, home, aiden_dir, &NoSkillDiscoveryHooks, true, now_ms).await
}

/// Discovery reusing a short-TTL cache for global roots while scanning `workspace_root` fresh.
pub async fn discover_skill_candidates_with_cached_globals(
    workspace_root: Option<&Path>,
    home: &Path,
    now_ms: f64,
) -> Vec<DiscoveredSkill> {
    let aiden = home.join(AIDEN_DIR_NAME);
    scan_all_skill_candidates(workspace_root, home, &aiden, &NoSkillDiscoveryHooks, true, now_ms).await
}

/// `discoverSkills`: both prompt and tools discover once per generation, so results are cached.
pub async fn discover_skills(workspace_root: Option<&Path>, home: &Path, now: f64) -> Vec<DiscoveredSkill> {
    let aiden = home.join(AIDEN_DIR_NAME);
    let key = format!("{}\n{}\n{}", display(home), display(&aiden), workspace_root.map(display).unwrap_or_default());
    if let Some((expires, result)) = lock(&DISCOVERY_CACHE).get(&key).cloned()
        && expires > now
    {
        return result;
    }
    let candidates = scan_all_skill_candidates(workspace_root, home, &aiden, &NoSkillDiscoveryHooks, false, now).await;
    let mut by_name: HashMap<String, DiscoveredSkill> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for skill in candidates {
        let identity = ComposingNormalizerBorrowed::new_nfkc().normalize(&skill.name).to_lowercase();
        if by_name.contains_key(&identity) {
            continue;
        }
        order.push(identity.clone());
        by_name.insert(identity, skill);
    }
    let result: Vec<DiscoveredSkill> = order.into_iter().filter_map(|identity| by_name.remove(&identity)).collect();
    {
        let mut cache = lock(&DISCOVERY_CACHE);
        if cache.len() >= DISCOVERY_CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(key, (now + DISCOVERY_CACHE_TTL_MS, result.clone()));
    }
    result
}

// ---------------------------------------------------------------------------------------------
// Claude plugin roots (`claude-plugin-skill-roots.ts`)
// ---------------------------------------------------------------------------------------------

fn read_json(file: &Path) -> Option<aiden_json::Object> {
    let bytes = read_regular_file(file, Some(PLUGIN_DISCOVERY_METADATA_BYTES), None).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let value: Value = aiden_json::parse(&text).ok()?;
    value.as_object().cloned()
}

fn canonical_path(file: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(file).ok()
}

/// One installed Claude plugin's skill root (`PluginSkillRoot`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSkillRoot {
    /// Install path.
    pub root: PathBuf,
    /// Namespace prefix.
    pub namespace: String,
    /// Where the plugin's skills count.
    pub scope: SkillSource,
    /// Searches.
    pub searches: Vec<PluginSearch>,
}

/// One plugin search base (`{base, maxDepth, baseSkill?}`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSearch {
    /// Relative base.
    pub base: String,
    /// Maximum depth.
    pub max_depth: usize,
    /// Whether the base itself may be a skill.
    pub base_skill: bool,
}

/// `claudePluginSkillRoots`: local installed-plugin metadata only; never installs or fetches.
pub async fn claude_plugin_skill_roots(home: &Path, workspace_root: Option<&Path>) -> Vec<PluginSkillRoot> {
    let config = home.join(".claude");
    let workspace_real = workspace_root.and_then(canonical_path);
    let home_real = canonical_path(home);
    let project_settings_root = match workspace_root {
        Some(root) if !(workspace_real.is_some() && workspace_real == home_real) => Some(root.to_path_buf()),
        _ => None,
    };
    let Some(inventory) = read_json(&config.join("plugins").join("installed_plugins.json")) else {
        return Vec::new();
    };
    let Some(plugins) = inventory.get("plugins").and_then(Value::as_object) else { return Vec::new() };
    let mut enabled: HashMap<String, (Value, bool)> = HashMap::new();
    let mut settings_files: Vec<(PathBuf, bool)> = vec![(config.join("settings.json"), false)];
    if let Some(root) = project_settings_root {
        settings_files.push((root.join(".claude").join("settings.json"), true));
        settings_files.push((root.join(".claude").join("settings.local.json"), true));
    }
    for (file, workspace) in settings_files {
        let Some(settings) = read_json(&file) else { continue };
        let Some(settings) = settings.get("enabledPlugins").and_then(Value::as_object) else { continue };
        for (name, value) in settings {
            enabled.insert(name.clone(), (value.clone(), workspace));
        }
    }
    let mut roots = Vec::new();
    for (key, installs) in plugins.iter().take(PLUGIN_DISCOVERY_PLUGINS) {
        let Some((value, from_workspace)) = enabled.get(key) else { continue };
        if value.as_bool() != Some(true) {
            continue;
        }
        let Some(installs) = installs.as_array() else { continue };
        let mut install: Option<&aiden_json::Object> = None;
        for candidate in installs.iter().take(PLUGIN_DISCOVERY_PLUGINS) {
            let Some(candidate) = candidate.as_object() else { continue };
            let Some(install_path) = candidate.get("installPath").and_then(Value::as_str) else { continue };
            if !Path::new(install_path).is_absolute() {
                continue;
            }
            let scope = candidate.get("scope").and_then(Value::as_str);
            let matched = match scope {
                Some("user") | Some("managed") => true,
                Some("project") | Some("local") => {
                    workspace_real.is_some()
                        && candidate
                            .get("projectPath")
                            .and_then(Value::as_str)
                            .is_some_and(|project| canonical_path(Path::new(project)) == workspace_real)
                }
                _ => false,
            };
            if matched {
                install = Some(candidate);
                break;
            }
        }
        let Some(install) = install else { continue };
        let Some(install_path) = install.get("installPath").and_then(Value::as_str) else { continue };
        let root = PathBuf::from(install_path);
        let manifest = read_json(&root.join(".claude-plugin").join("plugin.json"));
        let namespace = manifest
            .as_ref()
            .and_then(|manifest| manifest.get("name"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| key.split('@').next().map(str::to_owned))
            .unwrap_or_default();
        if !plugin_namespace_is_safe(&namespace) {
            continue;
        }
        let mut custom: Vec<String> = Vec::new();
        if let Some(manifest) = &manifest {
            match manifest.get("skills") {
                Some(Value::String(single)) => custom.push(single.as_str().to_owned()),
                Some(Value::Array(list)) => {
                    custom.extend(list.iter().filter_map(Value::as_str).map(str::to_owned));
                }
                _ => {}
            }
        }
        // The standard collection holds `<name>/SKILL.md` skills, never one of its own.
        let mut searches = vec![PluginSearch {
            base: "skills".to_owned(),
            max_depth: SKILL_DISCOVERY_LIMITS.relative_depth,
            base_skill: false,
        }];
        custom.truncate(PLUGIN_DISCOVERY_PATHS);
        for candidate in custom {
            if candidate.is_empty() || Path::new(&candidate).is_absolute() || candidate.contains('\\') {
                continue;
            }
            let resolved = root.join(&candidate);
            let Some(relative) = path_inside(&root, &resolved) else { continue };
            let relative = relative.to_string_lossy().replace('\\', "/");
            let relative = relative.trim_end_matches('/').to_owned();
            if relative.is_empty() {
                searches.push(PluginSearch {
                    base: String::new(),
                    max_depth: SKILL_DISCOVERY_LIMITS.relative_depth,
                    base_skill: true,
                });
                continue;
            }
            let file = candidate.ends_with("SKILL.md");
            let base = if file {
                Path::new(&relative).parent().map(|parent| parent.to_string_lossy().into_owned()).unwrap_or_default()
            } else {
                relative
            };
            searches.push(PluginSearch {
                base,
                max_depth: if file { 0 } else { SKILL_DISCOVERY_LIMITS.relative_depth },
                base_skill: true,
            });
        }
        searches.push(PluginSearch { base: String::new(), max_depth: 0, base_skill: true });
        let scope = if *from_workspace
            || matches!(install.get("scope").and_then(Value::as_str), Some("project") | Some("local"))
        {
            SkillSource::Workspace
        } else {
            SkillSource::Global
        };
        roots.push(PluginSkillRoot { root, namespace, scope, searches });
    }
    roots
}

fn plugin_namespace_is_safe(namespace: &str) -> bool {
    let bytes = namespace.as_bytes();
    if bytes.is_empty() || bytes.len() > 40 || !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes.iter().all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_' || *byte == b'-')
}

async fn plugin_scan_configs(home: &Path, workspace_root: Option<&Path>) -> Vec<ScanConfig> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut configs: Vec<ScanConfig> = Vec::new();
    for plugin in claude_plugin_skill_roots(home, workspace_root).await {
        let key = format!("{}:{}:{}", plugin.scope.as_str(), plugin.namespace, display(&plugin.root));
        if !seen.insert(key) {
            continue;
        }
        configs.push(ScanConfig {
            root: plugin.root,
            searches: plugin
                .searches
                .iter()
                .map(|search| Search {
                    base: search.base.clone(),
                    max_depth: search.max_depth,
                    base_skill: search.base_skill,
                })
                .collect(),
            source: plugin.scope,
            priority: 30,
            namespace: Some(plugin.namespace),
        });
    }
    configs.sort_by(|left, right| {
        (left.source != SkillSource::Workspace)
            .cmp(&(right.source != SkillSource::Workspace))
            .then_with(|| js::locale_compare(&display(&left.root), &display(&right.root)))
            .then_with(|| {
                js::locale_compare(left.namespace.as_deref().unwrap_or(""), right.namespace.as_deref().unwrap_or(""))
            })
    });
    configs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_reads_only_top_level_strings() {
        let parsed = parse_skill_md("---\nname: review\ndescription: >\n  One\n  two.\n---\nBody").unwrap();
        assert_eq!(parsed.frontmatter.name.as_deref(), Some("review"));
        assert_eq!(parsed.frontmatter.description.as_deref(), Some("One two."));
        assert_eq!(parsed.body, "Body");
        assert!(parse_skill_md("---\nname: [broken\n---\nBody").is_none());
        assert!(parse_skill_md("---\nname: 42\n---\nBody").is_none());
        assert_eq!(parse_skill_md("no frontmatter").unwrap().body, "no frontmatter");
    }
}
