//! Workspace terminal history persistence and control-sequence sanitization
//! (`main/services/terminal-history.ts`).
//!
//! port-of: main/services/terminal-history.test.ts

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, Weak};

/// Maximum lines retained in a terminal history file (`terminal-history.ts`).
pub const MAX_HISTORY_LINES: usize = 5_000;
/// Maximum characters retained in a terminal history file (`terminal-history.ts`).
pub const MAX_HISTORY_CHARS: usize = 200_000;

/// Computes `<userData>/terminal-history/<sha256(workspaceId)>.log` (`terminal-history.ts`).
pub fn history_file_path(user_data: &Path, workspace_id: &str) -> PathBuf {
    let hash = aiden_fs::sha256::sha256_hex(workspace_id.as_bytes());
    user_data.join("terminal-history").join(format!("{hash}.log"))
}

/// Output of [`sanitize_terminal_history_chunk`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SanitizedChunk {
    pub visible_text: String,
    pub pending_control_sequence: String,
}

/// Strips device-query and device-reply escape sequences from a chunk of PTY output,
/// carrying any incomplete escape sequence across chunk boundaries via `pending_control_sequence`.
///
/// Exact port of `sanitizeTerminalHistoryChunk` (`main/services/terminal-history.ts`):
/// - Strips CSI cursor-position reports (`…R`), device-status (`…n`), device-attributes (`…c`),
///   DECRQM/DECRPM (`…$p`/`…$y`), XTVERSION (`>q`), Kitty keyboard (`?u`).
/// - Strips DCS DECRQSS (`$q`) and XTGETTCAP (`+q`) queries and their replies (`[01]$r`/`[01]+r`).
/// - Strips OSC foreground/background/cursor color queries (`10;?`, `11;?`, `12;?`) and `rgb:` replies.
/// - Preserves benign sequences (SGR colors, cursor moves, DECSTR, etc.).
pub fn sanitize_terminal_history_chunk(pending_control_sequence: &str, data: &str) -> SanitizedChunk {
    let mut input_owned = String::with_capacity(pending_control_sequence.len() + data.len());
    input_owned.push_str(pending_control_sequence);
    input_owned.push_str(data);
    let chars: Vec<char> = input_owned.chars().collect();
    let mut visible_text = String::with_capacity(input_owned.len());
    let mut index = 0usize;

    while index < chars.len() {
        let ch = chars[index];
        let code = ch as u32;

        // ESC (0x1b) introduces a multi-byte escape sequence.
        if code == 0x1b {
            let Some(&next_ch) = chars.get(index + 1) else {
                let pending: String = chars[index..].iter().collect();
                return SanitizedChunk { visible_text, pending_control_sequence: pending };
            };
            let next_code = next_ch as u32;

            // CSI: ESC [ ... final-byte (0x40..=0x7e).
            if next_code == 0x5b {
                let mut cursor = index + 2;
                let mut finished = false;
                while cursor < chars.len() {
                    if is_csi_final_byte(chars[cursor] as u32) {
                        let body: String = chars[index + 2..cursor].iter().collect();
                        if !should_strip_csi_sequence(&body, chars[cursor]) {
                            for &c in &chars[index..=cursor] {
                                visible_text.push(c);
                            }
                        }
                        index = cursor + 1;
                        finished = true;
                        break;
                    }
                    cursor += 1;
                }
                if !finished {
                    let pending: String = chars[index..].iter().collect();
                    return SanitizedChunk { visible_text, pending_control_sequence: pending };
                }
                continue;
            }

            // String-terminated sequences: OSC (]), DCS (P), PM (^), APC (_).
            if matches!(next_code, 0x5d | 0x50 | 0x5e | 0x5f) {
                let Some(terminator_index) = find_string_terminator_index(&chars, index + 2) else {
                    let pending: String = chars[index..].iter().collect();
                    return SanitizedChunk { visible_text, pending_control_sequence: pending };
                };
                let raw_inner: String = chars[index + 2..terminator_index].iter().collect();
                let content = strip_string_terminator(&raw_inner);
                let strip = (next_code == 0x5d && should_strip_osc_sequence(content))
                    || (next_code == 0x50 && should_strip_dcs_sequence(content));
                if !strip {
                    for &c in &chars[index..terminator_index] {
                        visible_text.push(c);
                    }
                }
                index = terminator_index;
                continue;
            }

            // ESC + intermediate (0x20..=0x2f) + final (0x30..=0x7e).
            let Some(end_index) = find_escape_sequence_end_index(&chars, index + 1) else {
                let pending: String = chars[index..].iter().collect();
                return SanitizedChunk { visible_text, pending_control_sequence: pending };
            };
            for &c in &chars[index..end_index] {
                visible_text.push(c);
            }
            index = end_index;
            continue;
        }

        // C1 CSI (0x9b).
        if code == 0x9b {
            let mut cursor = index + 1;
            let mut finished = false;
            while cursor < chars.len() {
                if is_csi_final_byte(chars[cursor] as u32) {
                    let body: String = chars[index + 1..cursor].iter().collect();
                    if !should_strip_csi_sequence(&body, chars[cursor]) {
                        for &c in &chars[index..=cursor] {
                            visible_text.push(c);
                        }
                    }
                    index = cursor + 1;
                    finished = true;
                    break;
                }
                cursor += 1;
            }
            if !finished {
                let pending: String = chars[index..].iter().collect();
                return SanitizedChunk { visible_text, pending_control_sequence: pending };
            }
            continue;
        }

        // C1 OSC/DCS/PM/APC single-byte forms.
        if matches!(code, 0x9d | 0x90 | 0x9e | 0x9f) {
            let Some(terminator_index) = find_string_terminator_index(&chars, index + 1) else {
                let pending: String = chars[index..].iter().collect();
                return SanitizedChunk { visible_text, pending_control_sequence: pending };
            };
            let raw_inner: String = chars[index + 1..terminator_index].iter().collect();
            let content = strip_string_terminator(&raw_inner);
            let strip = (code == 0x9d && should_strip_osc_sequence(content))
                || (code == 0x90 && should_strip_dcs_sequence(content));
            if !strip {
                for &c in &chars[index..terminator_index] {
                    visible_text.push(c);
                }
            }
            index = terminator_index;
            continue;
        }

        visible_text.push(ch);
        index += 1;
    }

    SanitizedChunk { visible_text, pending_control_sequence: String::new() }
}

fn is_csi_final_byte(code: u32) -> bool {
    (0x40..=0x7e).contains(&code)
}

fn should_strip_csi_sequence(body: &str, final_byte: char) -> bool {
    if final_byte == 'n' {
        return true;
    }
    if final_byte == 'R' && body.chars().all(|c| c.is_ascii_digit() || c == ';' || c == '?') {
        return true;
    }
    if final_byte == 'c' && body.chars().all(|c| c.is_ascii_digit() || matches!(c, '>' | ';' | '?')) {
        return true;
    }
    if matches!(final_byte, 'p' | 'y')
        && let Some(prefix) = body.strip_suffix('$')
        && prefix.chars().all(|c| c.is_ascii_digit() || c == ';' || c == '?')
    {
        return true;
    }
    if final_byte == 'q'
        && let Some(rest) = body.strip_prefix('>')
        && rest.chars().all(|c| c.is_ascii_digit() || c == ';')
    {
        return true;
    }
    final_byte == 'u' && body.starts_with('?')
}

fn should_strip_dcs_sequence(content: &str) -> bool {
    let bytes = content.as_bytes();
    let rest = match bytes.first() {
        Some(b'0' | b'1') => &bytes[1..],
        _ => bytes,
    };
    matches!(rest.first(), Some(b'$' | b'+')) && matches!(rest.get(1), Some(b'q' | b'r'))
}

fn should_strip_osc_sequence(content: &str) -> bool {
    let rest =
        content.strip_prefix("10;").or_else(|| content.strip_prefix("11;")).or_else(|| content.strip_prefix("12;"));
    let Some(rest) = rest else { return false };
    rest.starts_with('?') || rest.starts_with("rgb:")
}

fn strip_string_terminator(value: &str) -> &str {
    if let Some(stripped) = value.strip_suffix("\x1b\\") {
        return stripped;
    }
    if let Some(stripped) = value.strip_suffix('\x07') {
        return stripped;
    }
    if let Some(stripped) = value.strip_suffix('\u{009c}') {
        return stripped;
    }
    value
}

/// Where the string that starts at `start` is over. As in the terminal itself a cancel or another
/// escape ends it too. Main waits for a terminator (terminal-history.ts:253), so after a string cut
/// off by Ctrl+C it saves nothing more.
fn find_string_terminator_index(chars: &[char], start: usize) -> Option<usize> {
    let mut i = start;
    while i < chars.len() {
        let code = chars[i] as u32;
        if matches!(code, 0x07 | 0x18 | 0x1a | 0x9c) {
            return Some(i + 1);
        }
        if code == 0x1b {
            return chars.get(i + 1).map(|next| if *next == '\\' { i + 2 } else { i });
        }
        i += 1;
    }
    None
}

fn find_escape_sequence_end_index(chars: &[char], start: usize) -> Option<usize> {
    let mut cursor = start;
    while cursor < chars.len() && (0x20..=0x2f).contains(&(chars[cursor] as u32)) {
        cursor += 1;
    }
    if cursor >= chars.len() {
        return None;
    }
    let code = chars[cursor] as u32;
    if (0x30..=0x7e).contains(&code) { Some(cursor + 1) } else { Some(start + 1) }
}

/// Keeps only the most recent `max_lines` lines (preserving a trailing newline if present)
/// and bounds the result to the trailing `max_chars` characters (`capHistory`).
pub fn cap_history(history: &str, max_lines: usize, max_chars: usize) -> String {
    if history.is_empty() || max_chars == 0 {
        return String::new();
    }
    let has_trailing_newline = history.ends_with('\n');
    let mut lines: Vec<&str> = history.split('\n').collect();
    if has_trailing_newline {
        lines.pop();
    }
    let with_trailing_newline = if lines.len() <= max_lines {
        history.to_owned()
    } else {
        let mut joined = lines[lines.len() - max_lines..].join("\n");
        if has_trailing_newline {
            joined.push('\n');
        }
        joined
    };
    let char_count = with_trailing_newline.chars().count();
    if char_count <= max_chars {
        with_trailing_newline
    } else {
        with_trailing_newline.chars().skip(char_count - max_chars).collect()
    }
}

/// Reads and caps saved terminal history from `path` for replay into a new tab.
/// Missing or unreadable files return an empty string.
pub fn read_history(path: &Path, max_lines: usize, max_chars: usize) -> String {
    let Ok(raw) = fs::read_to_string(path) else {
        return String::new();
    };
    let sanitized = sanitize_terminal_history_chunk("", &raw).visible_text;
    cap_history(&sanitized, max_lines, max_chars)
}

/// Appends terminal output to `<userData>/terminal-history/<sha256>.log`.
pub fn append_history(path: &Path, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(parent) = path.parent() {
        drop(fs::create_dir_all(parent));
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        drop(file.write_all(text.as_bytes()));
        drop(file.flush());
    }
}

/// A workspace's on-disk history log written as PTY output arrives. Appends are cheap; once the
/// text grows past twice the character cap it is rewritten capped (`capHistory`), as TS caps its
/// in-memory history once the uncapped tail doubles, so the log stays bounded on disk. A file that
/// another program emptied, replaced or removed is written again whole. The terminals of one
/// workspace share one file, and so what is known of it.
#[derive(Clone, Debug)]
pub struct HistoryLog(Arc<Mutex<Kept>>);

/// What one log file holds, as far as this process wrote it.
#[derive(Debug)]
struct Kept {
    path: PathBuf,
    /// The file's text, read before the first append.
    text: Option<String>,
    /// The file as the last write left it.
    file: Option<FileIdentity>,
    max_lines: usize,
    max_chars: usize,
}

/// Device, inode and size (`diskFileIdentity`).
type FileIdentity = (u64, u64, u64);

fn file_identity(path: &Path) -> Option<FileIdentity> {
    use std::os::unix::fs::MetadataExt as _;
    let file = fs::symlink_metadata(path).ok().filter(fs::Metadata::is_file)?;
    Some((file.dev(), file.ino(), file.size()))
}

type OpenLogs = HashMap<PathBuf, Weak<Mutex<Kept>>>;

/// The logs of this process that a terminal still writes to.
fn open_logs() -> MutexGuard<'static, OpenLogs> {
    static OPEN: LazyLock<Mutex<OpenLogs>> = LazyLock::new(Mutex::default);
    OPEN.lock().unwrap_or_else(PoisonError::into_inner)
}

impl HistoryLog {
    /// A log at `path` with the TS bounds (`MAX_HISTORY_LINES`, `MAX_HISTORY_CHARS`).
    pub fn open(path: PathBuf) -> Self {
        Self::with_bounds(path, MAX_HISTORY_LINES, MAX_HISTORY_CHARS)
    }

    /// A log at `path` with explicit bounds.
    pub fn with_bounds(path: PathBuf, max_lines: usize, max_chars: usize) -> Self {
        let mut open = open_logs();
        open.retain(|_, log| log.strong_count() > 0);
        if let Some(log) = open.get(&path).and_then(Weak::upgrade) {
            return Self(log);
        }
        let log = Arc::new(Mutex::new(Kept { path: path.clone(), text: None, file: None, max_lines, max_chars }));
        open.insert(path, Arc::downgrade(&log));
        Self(log)
    }

    /// Erases every workspace's scrollback in `folder` (`clearAll`, terminal-history.ts:527). An open
    /// log forgets its text together with its file: the terminal's next output starts a new one.
    pub fn clear_all(folder: &Path) {
        // Held to the end, so that no log opens on a file that is about to go.
        let open = open_logs();
        let mut live = Vec::new();
        for log in open.iter().filter(|(path, _)| path.parent() == Some(folder)).filter_map(|(_, log)| log.upgrade()) {
            let mut kept = log.lock().unwrap_or_else(PoisonError::into_inner);
            kept.text = Some(String::new());
            kept.file = None;
            drop(fs::remove_file(&kept.path));
            live.push(kept.path.clone());
        }
        for path in fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path()) {
            // What an open log wrote since is new output.
            if path.extension().is_some_and(|extension| extension == "log") && !live.contains(&path) {
                drop(fs::remove_file(path));
            }
        }
    }

    /// Appends sanitized text, capping the file when it outgrows twice the character bound.
    pub fn append(&self, text: &str) {
        if !text.is_empty() {
            self.0.lock().unwrap_or_else(PoisonError::into_inner).append(text);
        }
    }
}

impl Kept {
    fn append(&mut self, text: &str) {
        let known = self.text.get_or_insert_with(|| {
            self.file = file_identity(&self.path);
            fs::read(&self.path).map(|raw| String::from_utf8_lossy(&raw).into_owned()).unwrap_or_default()
        });
        known.push_str(text);
        let grown = known.len() > self.max_chars.saturating_mul(2);
        if grown {
            *known = cap_history(known, self.max_lines, self.max_chars);
        }
        if !grown && self.file.is_some() && file_identity(&self.path) == self.file {
            append_history(&self.path, text);
        } else {
            if let Some(parent) = self.path.parent() {
                drop(fs::create_dir_all(parent));
            }
            // Best effort, as TS: a terminal never fails on disk trouble.
            drop(fs::write(&self.path, known.as_bytes()));
        }
        self.file = file_identity(&self.path);
    }
}

/// The length of an incomplete UTF-8 sequence at the end of `bytes` (0 when it ends on a
/// character boundary), so a read that splits a character carries its head to the next read.
pub fn incomplete_utf8_tail(bytes: &[u8]) -> usize {
    for back in 1..=bytes.len().min(3) {
        let b = bytes[bytes.len() - back];
        if b & 0xC0 == 0x80 {
            continue;
        }
        let need = match b {
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => return 0,
        };
        return if need > back { back } else { 0 };
    }
    0
}

/// Strips `\r` and ANSI CSI/OSC escape sequences for plain-text history logs.
pub fn strip_ansi_for_history(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {}
            '\x1b' => match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\x07' {
                            break;
                        }
                        if next == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            },
            c if c.is_control() && c != '\n' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

struct WorkspaceHistoryState {
    history: String,
    pending_control_sequence: String,
    revision: u64,
    persisted_revision: u64,
    uncapped: bool,
}

/// Per-workspace bounded terminal history store (`TerminalHistoryStore`).
pub struct TerminalHistoryStore {
    logs_dir: PathBuf,
    max_lines: usize,
    max_chars: usize,
    pending: HashMap<String, WorkspaceHistoryState>,
}

impl TerminalHistoryStore {
    pub fn new(logs_dir: impl Into<PathBuf>) -> Self {
        Self {
            logs_dir: logs_dir.into(),
            max_lines: MAX_HISTORY_LINES,
            max_chars: MAX_HISTORY_CHARS,
            pending: HashMap::new(),
        }
    }

    pub fn with_bounds(logs_dir: impl Into<PathBuf>, max_lines: usize, max_chars: usize) -> Self {
        Self { logs_dir: logs_dir.into(), max_lines, max_chars, pending: HashMap::new() }
    }

    fn log_path(&self, workspace_id: &str) -> PathBuf {
        let hash = aiden_fs::sha256::sha256_hex(workspace_id.as_bytes());
        self.logs_dir.join(format!("{hash}.log"))
    }

    fn cap_state(state: &mut WorkspaceHistoryState, max_lines: usize, max_chars: usize) {
        if state.uncapped {
            state.history = cap_history(&state.history, max_lines, max_chars);
            state.uncapped = false;
        }
    }

    /// Reads the workspace's capped history (from memory if already loaded, else from disk).
    pub fn read(&mut self, workspace_id: &str) -> String {
        let max_lines = self.max_lines;
        let max_chars = self.max_chars;
        if let Some(state) = self.pending.get_mut(workspace_id) {
            Self::cap_state(state, max_lines, max_chars);
            return state.history.clone();
        }
        let path = self.log_path(workspace_id);
        let history = fs::read_to_string(&path).map(|raw| cap_history(&raw, max_lines, max_chars)).unwrap_or_default();
        self.pending.insert(
            workspace_id.to_owned(),
            WorkspaceHistoryState {
                history: history.clone(),
                pending_control_sequence: String::new(),
                revision: 0,
                persisted_revision: 0,
                uncapped: false,
            },
        );
        history
    }

    /// Appends a raw PTY output chunk, stripping device-query/reply control sequences.
    pub fn append(&mut self, workspace_id: &str, data: &str) {
        let max_lines = self.max_lines;
        let max_chars = self.max_chars;
        let state = self.pending.entry(workspace_id.to_owned()).or_insert_with(|| WorkspaceHistoryState {
            history: String::new(),
            pending_control_sequence: String::new(),
            revision: 0,
            persisted_revision: 0,
            uncapped: false,
        });
        let sanitized = sanitize_terminal_history_chunk(&state.pending_control_sequence, data);
        state.pending_control_sequence = sanitized.pending_control_sequence;
        if !sanitized.visible_text.is_empty() {
            state.history.push_str(&sanitized.visible_text);
            state.uncapped = true;
            if state.history.chars().count() > max_chars.saturating_mul(2) {
                Self::cap_state(state, max_lines, max_chars);
            }
            state.revision += 1;
        }
    }

    /// Persists any unwritten history for `workspace_id` to disk.
    pub fn flush(&mut self, workspace_id: &str) {
        let path = self.log_path(workspace_id);
        let max_lines = self.max_lines;
        let max_chars = self.max_chars;
        let Some(state) = self.pending.get_mut(workspace_id) else {
            return;
        };
        if state.persisted_revision >= state.revision {
            return;
        }
        Self::cap_state(state, max_lines, max_chars);
        let revision = state.revision;
        if let Some(parent) = path.parent() {
            drop(fs::create_dir_all(parent));
        }
        drop(fs::write(&path, &state.history));
        state.persisted_revision = state.persisted_revision.max(revision);
    }

    /// Persists all pending workspaces to disk.
    pub fn flush_all(&mut self) {
        let ids: Vec<String> = self.pending.keys().cloned().collect();
        for id in ids {
            self.flush(&id);
        }
    }

    /// Clears in-memory and on-disk history for `workspace_id`.
    pub fn clear(&mut self, workspace_id: &str) {
        self.pending.remove(workspace_id);
        drop(fs::remove_file(self.log_path(workspace_id)));
    }

    /// Clears in-memory and on-disk history for every workspace.
    pub fn clear_all(&mut self) {
        self.pending.clear();
        let Ok(entries) = fs::read_dir(&self.logs_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("log") {
                drop(fs::remove_file(path));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ts: TerminalHistoryStore appends small chunks incrementally and compacts once disk exceeds 2x maxChars
    /// rust-only (`capHistory` once the uncapped tail doubles): the on-disk log a live session
    /// appends to stays bounded, keeping the newest output.
    #[test]
    fn history_log_rewrites_itself_capped_once_it_outgrows_twice_the_bound() {
        let dir = std::env::temp_dir().join(format!("aiden-history-log-{}", std::process::id()));
        drop(fs::remove_dir_all(&dir));
        let path = dir.join("terminal-history").join("w.log");
        let log = HistoryLog::with_bounds(path.clone(), 1_000, 100);
        for i in 0..50 {
            log.append(&format!("line {i:03}\n"));
        }
        let on_disk = fs::read_to_string(&path).expect("log");
        assert!(on_disk.chars().count() <= 200, "log is bounded: {} chars", on_disk.chars().count());
        assert!(on_disk.ends_with("line 049\n"), "the newest output survives: {on_disk:?}");
        assert!(!on_disk.contains("line 000"), "the oldest output is dropped");
        drop(fs::remove_dir_all(&dir));
    }

    /// "Terminal history target changed externally." (terminal-history.ts:588): what another program did
    /// to the file does not cost the history, and two terminals of a workspace do not undo each other.
    #[test]
    fn a_log_that_another_program_emptied_is_written_again_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("w.log");
        fs::write(&path, "from before\n").unwrap();
        let (one, two) = (HistoryLog::open(path.clone()), HistoryLog::open(path.clone()));
        one.append("one\n");
        two.append("two\n");
        assert_eq!(fs::read_to_string(&path).unwrap(), "from before\none\ntwo\n");
        fs::write(&path, "").unwrap();
        one.append("three\n");
        assert_eq!(fs::read_to_string(&path).unwrap(), "from before\none\ntwo\nthree\n");
        fs::remove_file(&path).unwrap();
        two.append("four\n");
        assert_eq!(fs::read_to_string(&path).unwrap(), "from before\none\ntwo\nthree\nfour\n");
    }

    /// "clearAll removes every file and no later flush recreates cleared scrollback"
    /// (terminal-history.test.ts:168), for the logs the terminals write through.
    #[test]
    fn a_cleared_log_does_not_come_back_with_the_next_output() {
        let dir = tempfile::tempdir().unwrap();
        let (open, closed) = (dir.path().join("open.log"), dir.path().join("closed.log"));
        let elsewhere = tempfile::tempdir().unwrap();
        let other = HistoryLog::open(elsewhere.path().join("open.log"));
        other.append("kept\n");
        fs::write(&closed, "old\n").unwrap();
        let log = HistoryLog::open(open.clone());
        log.append("secret\n");
        HistoryLog::clear_all(dir.path());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        log.append("new\n");
        log.append("newer\n");
        assert_eq!(fs::read_to_string(&open).unwrap(), "new\nnewer\n");
        other.append("too\n");
        assert_eq!(fs::read_to_string(elsewhere.path().join("open.log")).unwrap(), "kept\ntoo\n");
    }

    /// rust-only: a character split across two PTY reads is carried, not replaced with U+FFFD.
    #[test]
    fn incomplete_utf8_tail_finds_a_split_character() {
        let text = "a界".as_bytes();
        assert_eq!(incomplete_utf8_tail(text), 0);
        assert_eq!(incomplete_utf8_tail(&text[..2]), 1);
        assert_eq!(incomplete_utf8_tail(&text[..3]), 2);
        assert_eq!(incomplete_utf8_tail("é".as_bytes()), 0);
        assert_eq!(incomplete_utf8_tail(&"😀".as_bytes()[..3]), 3);
        assert_eq!(incomplete_utf8_tail(b""), 0);
    }

    #[test]
    fn strip_ansi_cleans_escapes() {
        assert_eq!(strip_ansi_for_history("\x1b[32m585987\x1b[0m\r\n$ "), "585987\n$ ");
    }

    #[test]
    fn history_path_hashes_workspace() {
        let p = history_file_path(Path::new("/tmp/aiden"), "aiden-e2e-workspace");
        assert!(p.starts_with("/tmp/aiden/terminal-history"));
        assert_eq!(p.extension().and_then(|e| e.to_str()), Some("log"));
    }
}
