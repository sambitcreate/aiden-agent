//! ACP tool-call activity tracking, diff line counts, and timeline projection
//! (`main/services/acp/activity.ts` and `main/services/acp/tool-updates.ts`).

use std::path::{Path, PathBuf};

use aiden_json::{Object as Map, Value, json};
use aiden_tools::coding::line_change_counts;
use indexmap::{IndexMap, IndexSet};
use sha2::{Digest, Sha256};

use crate::client_files::{AcpRoot, lexical_normalize, root_path};
use crate::protocol::{ContentBlock, ToolCallContent, ToolCallLocation, ToolCallStatus, ToolCallUpdate, ToolKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpActivityStatus {
    Pending,
    Running,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineChanges {
    pub additions: usize,
    pub deletions: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpToolActivity {
    pub id: String,
    pub kind: ToolKind,
    pub title: String,
    pub status: AcpActivityStatus,
    pub locations: Vec<String>,
    pub line_changes: Option<LineChanges>,
    pub created: bool,
    pub mcp: bool,
    pub subagent: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AcpTimelineStep {
    pub tool_name: String,
    pub args: Map,
}

const MAX_TITLE: usize = 240;
const MAX_LOCATIONS: usize = 16;
const MAX_DIFF_CHARS: usize = 2_000_000;
const MAX_TRACKED: usize = 512;
const MAX_RETAINED_DIFF_CHARS: usize = 8_000_000;
const MAX_PATH: usize = 4_096;

pub fn activity_status(status: Option<ToolCallStatus>) -> Option<AcpActivityStatus> {
    match status {
        Some(ToolCallStatus::Pending) => Some(AcpActivityStatus::Pending),
        Some(ToolCallStatus::InProgress) => Some(AcpActivityStatus::Running),
        Some(ToolCallStatus::Completed) => Some(AcpActivityStatus::Completed),
        Some(ToolCallStatus::Failed) => Some(AcpActivityStatus::Failed),
        None => None,
    }
}

fn clean_text(value: Option<&str>, limit: usize) -> String {
    let Some(s) = value else {
        return String::new();
    };
    let replaced: String = s
        .chars()
        .map(|c| {
            let code = c as u32;
            if code < 32 || code == 127 { ' ' } else { c }
        })
        .collect();
    let collapsed = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(limit).collect()
}

#[derive(Debug, Clone)]
struct CompactDiff {
    old_text: Option<String>,
    new_text: String,
}

fn diff_line_changes(diffs: &[CompactDiff]) -> Option<LineChanges> {
    let mut additions = 0usize;
    let mut deletions = 0usize;
    let mut found = false;
    for item in diffs {
        let before = item.old_text.as_deref().unwrap_or("");
        if before.len() + item.new_text.len() > MAX_DIFF_CHARS {
            continue;
        }
        let (add, del) = line_change_counts(before, &item.new_text);
        additions += add;
        deletions += del;
        found = true;
    }
    found.then_some(LineChanges { additions, deletions })
}

fn diff_creates_file(content: Option<&[ToolCallContent]>) -> bool {
    content.is_some_and(|items| items.iter().any(|item| matches!(item, ToolCallContent::Diff { old_text: None, .. })))
}

fn diff_paths(content: Option<&[ToolCallContent]>) -> Vec<&str> {
    content
        .map(|items| {
            items
                .iter()
                .filter_map(|item| match item {
                    ToolCallContent::Diff { path, .. } => Some(path.as_str()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn hex_digest(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        write!(&mut out, "{b:02x}").ok();
    }
    out
}

fn hash_text(hasher: &mut Sha256, value: &str) {
    hasher.update(format!("{}:", value.len()).as_bytes());
    hasher.update(value.as_bytes());
}

fn output_fingerprint(value: &Value) -> Option<String> {
    let json = serde_json::to_string(value).ok()?;
    let mut h = Sha256::new();
    h.update(json.as_bytes());
    Some(hex_digest(&h.finalize()))
}

fn text_fingerprint(content: &[ToolCallContent]) -> Option<String> {
    let mut hasher: Option<Sha256> = None;
    for item in content {
        if let ToolCallContent::Content { content: ContentBlock::Text { text } } = item {
            let h = hasher.get_or_insert_with(Sha256::new);
            hash_text(h, text);
        }
    }
    hasher.map(|h| hex_digest(&h.finalize()))
}

fn diff_fingerprint(diffs: &[CompactDiff]) -> String {
    let mut h = Sha256::new();
    for item in diffs {
        hash_text(&mut h, item.old_text.as_deref().unwrap_or(""));
        hash_text(&mut h, &item.new_text);
    }
    hex_digest(&h.finalize())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpToolCallState {
    pub tool_call_id: String,
    pub kind: Option<ToolKind>,
    pub status: Option<ToolCallStatus>,
    pub title: Option<String>,
    pub locations: Vec<ToolCallLocation>,
    pub mcp: bool,
    pub subagent: bool,
    pub created: bool,
    pub detail: Option<String>,
    pub text_output: Option<String>,
    pub raw_output: Option<String>,
}

#[derive(Debug, Clone)]
struct TrackedCall {
    state: AcpToolCallState,
    activity: Option<AcpToolActivity>,
    diffs: Option<Vec<CompactDiff>>,
    diff_chars: usize,
    parsed_fingerprint: Option<String>,
    line_changes: Option<LineChanges>,
}

#[derive(Debug, Default)]
pub struct AcpToolCallTracker {
    calls: IndexMap<String, TrackedCall>,
    retained_diff_chars: usize,
}

impl AcpToolCallTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn retained_diff_chars(&self) -> usize {
        self.retained_diff_chars
    }

    pub fn merge(&mut self, update: &ToolCallUpdate) -> AcpToolCallState {
        let id = update.tool_call_id.clone();
        let entry = self.calls.shift_remove(&id);
        let previous = entry.as_ref().map(|e| &e.state);

        let mut paths: IndexSet<String> = IndexSet::new();
        if let Some(prev) = previous {
            for loc in &prev.locations {
                paths.insert(loc.path.clone());
            }
        }
        if let Some(locs) = &update.locations {
            for loc in locs {
                if paths.len() < MAX_LOCATIONS && !loc.path.is_empty() && loc.path.len() <= MAX_PATH {
                    paths.insert(loc.path.clone());
                }
            }
        }
        for file in diff_paths(update.content.as_deref()) {
            if paths.len() < MAX_LOCATIONS && !file.is_empty() && file.len() <= MAX_PATH {
                paths.insert(file.to_owned());
            }
        }

        let cleaned_title = update.title.as_deref().map(|t| clean_text(Some(t), MAX_TITLE));
        let title = match cleaned_title {
            None => previous.and_then(|p| p.title.clone()),
            Some(t) if !t.is_empty() => Some(t),
            Some(_) => previous.and_then(|p| p.title.clone()),
        };

        let is_mcp_meta =
            update.meta.as_ref().and_then(|m| m.get("is_mcp_tool_call")).and_then(Value::as_bool) == Some(true);

        let next = AcpToolCallState {
            tool_call_id: id.clone(),
            title,
            kind: update.kind.or_else(|| previous.and_then(|p| p.kind)),
            status: update.status.or_else(|| previous.and_then(|p| p.status)),
            text_output: match update.content.as_deref() {
                None => previous.and_then(|p| p.text_output.clone()),
                Some(content) => text_fingerprint(content),
            },
            raw_output: match &update.raw_output {
                None => previous.and_then(|p| p.raw_output.clone()),
                Some(val) => output_fingerprint(val),
            },
            detail: match &update.detail {
                None => previous.and_then(|p| p.detail.clone()),
                Some(val) => output_fingerprint(val),
            },
            locations: paths.into_iter().map(|p| ToolCallLocation { path: p, line: None }).collect(),
            mcp: previous.is_some_and(|p| p.mcp) || is_mcp_meta,
            subagent: previous.is_some_and(|p| p.subagent),
            created: previous.is_some_and(|p| p.created) || diff_creates_file(update.content.as_deref()),
        };

        let incoming_diffs: Vec<&ToolCallContent> = update
            .content
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .filter(|item| matches!(item, ToolCallContent::Diff { .. }))
            .collect();

        let had_entry = entry.is_some();
        let mut tracked = match entry {
            Some(mut existing) => {
                existing.state = next.clone();
                existing
            }
            None => TrackedCall {
                state: next.clone(),
                activity: None,
                diffs: None,
                diff_chars: 0,
                parsed_fingerprint: None,
                line_changes: None,
            },
        };

        if !incoming_diffs.is_empty() {
            self.retained_diff_chars = self.retained_diff_chars.saturating_sub(tracked.diff_chars);
            let kept: Vec<CompactDiff> = incoming_diffs
                .into_iter()
                .filter_map(|item| match item {
                    ToolCallContent::Diff { old_text, new_text, .. } => {
                        let chars = old_text.as_deref().map_or(0, str::len) + new_text.len();
                        if chars > MAX_DIFF_CHARS {
                            None
                        } else {
                            Some(CompactDiff { old_text: old_text.clone(), new_text: new_text.clone() })
                        }
                    }
                    _ => None,
                })
                .collect();
            let total_chars: usize =
                kept.iter().map(|d| d.old_text.as_deref().map_or(0, str::len) + d.new_text.len()).sum();
            tracked.diffs = Some(kept);
            tracked.diff_chars = total_chars;
            self.retained_diff_chars += total_chars;
        }

        self.calls.insert(id, tracked);
        if !had_entry
            && self.calls.len() > MAX_TRACKED
            && let Some((_, removed)) = self.calls.shift_remove_index(0)
        {
            self.retained_diff_chars = self.retained_diff_chars.saturating_sub(removed.diff_chars);
        }

        if self.retained_diff_chars > MAX_RETAINED_DIFF_CHARS {
            let keys: Vec<String> = self.calls.keys().cloned().collect();
            for key in keys {
                if self.retained_diff_chars <= MAX_RETAINED_DIFF_CHARS {
                    break;
                }
                if let Some(candidate) = self.calls.get_mut(&key) {
                    Self::count_diffs_entry(candidate, false);
                    let released = candidate.diff_chars;
                    candidate.diff_chars = 0;
                    candidate.diffs = None;
                    candidate.parsed_fingerprint = None;
                    self.retained_diff_chars = self.retained_diff_chars.saturating_sub(released);
                }
            }
        }

        next
    }

    fn count_diffs_entry(entry: &mut TrackedCall, force: bool) {
        let Some(diffs) = &entry.diffs else {
            return;
        };
        let fp = diff_fingerprint(diffs);
        if force || entry.parsed_fingerprint.as_deref() != Some(fp.as_str()) {
            if let Some(lc) = diff_line_changes(diffs) {
                entry.line_changes = Some(lc);
            }
            entry.parsed_fingerprint = Some(fp);
        }
    }

    pub fn apply(&mut self, update: &ToolCallUpdate) -> AcpToolActivity {
        let state = self.merge(update);
        self.project(&state.tool_call_id).unwrap_or_else(|| AcpToolActivity {
            id: state.tool_call_id,
            kind: ToolKind::Other,
            title: String::new(),
            status: AcpActivityStatus::Pending,
            locations: Vec::new(),
            line_changes: None,
            created: false,
            mcp: false,
            subagent: false,
        })
    }

    pub fn project(&mut self, id: &str) -> Option<AcpToolActivity> {
        let entry = self.calls.get_mut(id)?;
        let is_completed = entry.state.status == Some(ToolCallStatus::Completed);
        let is_terminal = matches!(entry.state.status, Some(ToolCallStatus::Completed | ToolCallStatus::Failed));
        Self::count_diffs_entry(entry, is_completed);

        let previous = entry.activity.as_ref();
        let line_changes = entry.line_changes.or_else(|| previous.and_then(|p| p.line_changes));
        let cleaned = clean_text(entry.state.title.as_deref(), MAX_TITLE);
        let title = if !cleaned.is_empty() { cleaned } else { previous.map(|p| p.title.clone()).unwrap_or_default() };
        let next = AcpToolActivity {
            id: id.to_owned(),
            kind: entry.state.kind.unwrap_or(ToolKind::Other),
            title,
            status: activity_status(entry.state.status).unwrap_or(AcpActivityStatus::Pending),
            locations: entry.state.locations.iter().map(|l| l.path.clone()).collect(),
            line_changes,
            created: entry.state.created,
            mcp: entry.state.mcp,
            subagent: entry.state.subagent,
        };
        entry.activity = Some(next.clone());
        if is_terminal {
            let released = entry.diff_chars;
            entry.diff_chars = 0;
            entry.diffs = None;
            entry.parsed_fingerprint = None;
            self.retained_diff_chars = self.retained_diff_chars.saturating_sub(released);
        }
        Some(next)
    }

    pub fn mark(&mut self, id: &str, subagent: Option<bool>, mcp: Option<bool>) {
        if let Some(entry) = self.calls.get_mut(id) {
            if let Some(s) = subagent {
                entry.state.subagent = s;
                if let Some(act) = &mut entry.activity {
                    act.subagent = s;
                }
            }
            if let Some(m) = mcp {
                entry.state.mcp = m;
                if let Some(act) = &mut entry.activity {
                    act.mcp = m;
                }
            }
        }
    }

    pub fn get(&self, id: &str) -> Option<&AcpToolActivity> {
        self.calls.get(id).and_then(|e| e.activity.as_ref())
    }

    pub fn get_state(&self, id: &str) -> Option<&AcpToolCallState> {
        self.calls.get(id).map(|e| &e.state)
    }

    pub fn clear(&mut self) {
        self.calls.clear();
        self.retained_diff_chars = 0;
    }
}

/// `shouldReportToolUpdate` (`main/services/acp/tool-updates.ts`).
pub fn should_report_tool_update(
    previous: Option<&AcpToolCallState>,
    next: &AcpToolCallState,
    reported_status: Option<ToolCallStatus>,
    skipped: usize,
) -> bool {
    let Some(prev) = previous else {
        return true;
    };
    if matches!(reported_status, Some(ToolCallStatus::Completed | ToolCallStatus::Failed))
        || prev.status != next.status
        || prev.title != next.title
        || prev.detail != next.detail
        || prev.kind != next.kind
        || prev.mcp != next.mcp
        || prev.subagent != next.subagent
        || skipped + 1 >= 10
    {
        return true;
    }
    prev.text_output != next.text_output || prev.raw_output != next.raw_output
}

/// `canonicalDisplayPath`.
pub fn canonical_display_path(target: &str) -> Option<PathBuf> {
    if target.is_empty() || target.contains('\0') || !Path::new(target).is_absolute() {
        return None;
    }
    let normalized = lexical_normalize(Path::new(target));
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let mut current = normalized.as_path();
    loop {
        match std::fs::canonicalize(current) {
            Ok(mut resolved) => {
                for part in missing.into_iter().rev() {
                    resolved.push(part);
                }
                return Some(resolved);
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                match std::fs::symlink_metadata(current) {
                    Ok(_) => return None, // broken symlink
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return None,
                    Err(_) => {}
                }
                let parent = current.parent();
                match (parent, current.file_name()) {
                    (Some(p), Some(name)) if p != current => {
                        missing.push(name.to_os_string());
                        current = p;
                    }
                    _ => return Some(normalized),
                }
            }
            Err(_) => return None,
        }
    }
}

/// `relativeDisplayPath`.
pub fn relative_display_path(absolute: &str, roots: &[AcpRoot]) -> Option<String> {
    let target = canonical_display_path(absolute)?;
    for entry in roots {
        let raw_root = root_path(entry);
        let Some(root) = canonical_display_path(raw_root) else {
            continue;
        };
        let Ok(rel) = target.strip_prefix(&root) else {
            continue;
        };
        let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        if !parts.is_empty() && !parts[0].starts_with("..") {
            return Some(parts.join("/"));
        }
    }
    None
}

/// `timelineStepFor`.
pub fn timeline_step_for(activity: &AcpToolActivity, roots: &[AcpRoot]) -> Option<AcpTimelineStep> {
    let target = activity.locations.iter().find_map(|loc| relative_display_path(loc, roots));
    let mut with_path = Map::new();
    if let Some(p) = target {
        with_path.insert("path".to_owned(), Value::String(p.into()));
    }
    if activity.subagent {
        return Some(AcpTimelineStep { tool_name: "agent_subagents".to_owned(), args: Map::new() });
    }
    match activity.kind {
        ToolKind::Read => Some(AcpTimelineStep { tool_name: "read_file".to_owned(), args: with_path }),
        ToolKind::Edit => Some(AcpTimelineStep {
            tool_name: if activity.created { "write_file" } else { "edit_file" }.to_owned(),
            args: with_path,
        }),
        ToolKind::Delete => Some(AcpTimelineStep { tool_name: "delete_file".to_owned(), args: with_path }),
        ToolKind::Move => Some(AcpTimelineStep { tool_name: "move_file".to_owned(), args: with_path }),
        ToolKind::Search => Some(AcpTimelineStep { tool_name: "grep".to_owned(), args: with_path }),
        ToolKind::Execute => {
            let mut args = Map::new();
            args.insert("description".to_owned(), json!("a command"));
            Some(AcpTimelineStep { tool_name: "run_command".to_owned(), args })
        }
        ToolKind::Fetch => Some(AcpTimelineStep { tool_name: "web_fetch".to_owned(), args: Map::new() }),
        ToolKind::Think | ToolKind::SwitchMode => None,
        ToolKind::Other => Some(AcpTimelineStep { tool_name: "agent_tool".to_owned(), args: Map::new() }),
    }
}
