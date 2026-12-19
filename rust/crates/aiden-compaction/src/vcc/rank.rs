//! `vendor/core/rank.ts`: which blocks the brief transcript keeps for its character budget.

use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;

use super::blocks::{Block, path_of, string_arg};
use super::brief::{compile_brief, heredoc_close};
use super::text::{Pattern, captures, is_match, js_len, pattern, trim};

const MAX_BLOCKS: usize = 80;
const RECENT_BLOCKS: usize = 16;
const MIN_CLOSING_ASSISTANT_CHARS: usize = 120;

/// The command of a tool call, when the call runs a shell.
fn command_of(block: &Block) -> Option<&str> {
    match block {
        Block::ToolCall { name, args, .. } if name.eq_ignore_ascii_case("bash") => string_arg(args, "command"),
        _ => None,
    }
}

/// `isTrivialOnlyBash(raw)`: only scaffolding, so no durable fact.
fn is_trivial(raw: &str) -> bool {
    static LINE: Pattern = LazyLock::new(|| {
        pattern(
            r"^(?:set\s+[-+]|cd(?:\s+\S+)?$|export\s+[A-Za-z0-9_]+=|(?:source|\.)\s+\S+|pwd$|true$|:$|#|ls(?:\s|$)|echo(?![A-Za-z0-9_])|clear$|sleep(?![A-Za-z0-9_]))",
        )
    });
    let lines: Vec<&str> = raw.split('\n').collect();
    let mut i = 0;
    while i < lines.len() {
        let line = trim(lines[i]);
        if !line.is_empty() && !is_match(&LINE, line) {
            return false;
        }
        i = heredoc_close(&lines, i).unwrap_or(i) + 1;
    }
    true
}

struct Score {
    points: i64,
    /// An edit or a test run: what led to it matters too.
    important: bool,
}

fn score(block: &Block, index: usize, total: usize, modified: &HashSet<&str>, read: &HashSet<&str>) -> Score {
    static TEST: Pattern = LazyLock::new(|| {
        pattern(
            r"(?i)(?<![A-Za-z0-9_])(?:bun|npm|pnpm|yarn|node|pytest|cargo|go|mvn|gradle)(?![A-Za-z0-9_])[^\n]*(?:test|spec|check|lint|build|tsc)",
        )
    });
    static WORKFLOW: Pattern = LazyLock::new(|| {
        pattern(
            r"(?i)(?:^|\s)(?:gh\s+(?:pr|issue)\s+[a-z-]+|git\s+(?:commit|push|merge|rebase|revert|cherry-pick|tag|reset|checkout|branch)(?![A-Za-z0-9_]))",
        )
    });
    let recency = if total <= 1 { 0.0 } else { (index as f64 / (total - 1) as f64 * 12.0 + 0.5).floor() };
    let mut out = Score { points: recency as i64, important: false };
    match block {
        Block::User { .. } => out.points += 18,
        Block::Assistant { .. } => out.points += 10,
        Block::ToolResult { text, .. } => out.points += if js_len(text) > 1_000 { -7 } else { 1 },
        Block::ToolCall { name, args, .. } => {
            let command = command_of(block);
            match name.to_lowercase().as_str() {
                "edit" | "write" | "multiedit" | "quick_edit" | "target_edit" | "apply_patch" => {
                    out.points += 34;
                    out.important = true;
                }
                _ if command.is_some_and(|command| is_match(&TEST, command)) => {
                    out.points += 26;
                    out.important = true;
                }
                "read" | "glob" | "grep" | "ls" | "find" | "semantic_query" | "semantic_grep" | "semantic_show" => {
                    out.points += 6;
                }
                _ => out.points += 12,
            }
            if let Some(command) = command {
                if is_match(&WORKFLOW, command) {
                    out.points += 14;
                }
                if is_trivial(command) {
                    out.points -= 16;
                }
            }
            if let Some(path) = path_of(args) {
                out.points += if modified.contains(path) { 18 } else { 0 } + if read.contains(path) { 6 } else { 0 };
            }
        }
    }
    out
}

fn boost_around_important(blocks: &[Block], scores: &mut [Score]) {
    let important: Vec<usize> = (0..scores.len()).filter(|&i| scores[i].important || scores[i].points >= 34).collect();
    for at in important {
        if let Some(i) = (at.saturating_sub(8)..at).rev().find(|&i| matches!(blocks[i], Block::User { .. })) {
            scores[i].points += 10;
        }
        if let Some(i) = (at.saturating_sub(4)..at).rev().find(|&i| matches!(blocks[i], Block::Assistant { .. })) {
            scores[i].points += 7;
        }
        let after = at + 1..blocks.len().min(at + 5);
        if let Some(i) = after.into_iter().find(|&i| matches!(blocks[i], Block::Assistant { .. })) {
            scores[i].points += 5;
        }
    }
}

fn boost_closing_assistants(blocks: &[Block], scores: &mut [Score]) {
    for (i, block) in blocks.iter().enumerate() {
        let Block::Assistant { text, .. } = block else { continue };
        if js_len(trim(text)) < MIN_CLOSING_ASSISTANT_CHARS {
            continue;
        }
        let next = blocks[i + 1..].iter().find(|next| !matches!(next, Block::ToolResult { .. }));
        if matches!(next, None | Some(Block::User { .. })) {
            scores[i].points += 14;
        }
    }
}

/// `dedupKey(block)`: repeated calls the brief keeps once.
fn dedup_key(block: &Block) -> Option<String> {
    static PR_POLL: Pattern =
        LazyLock::new(|| pattern(r"(?i)(?:^|\s)gh\s+pr\s+(?:view|checks)\s+([0-9]+)(?![A-Za-z0-9_])"));
    if let Some(command) = command_of(block).filter(|command| !command.is_empty()) {
        if let Some(number) = captures(&PR_POLL, command).and_then(|found| found.get(1)) {
            return Some(format!("gh-pr-poll:{}", number.as_str()));
        }
        let words = command.split_whitespace().collect::<Vec<_>>().join(" ");
        return (!words.is_empty()).then(|| format!("bash:{words}"));
    }
    match block {
        Block::ToolCall { name, args, .. } => path_of(args).map(|path| format!("tool:{}:{path}", name.to_lowercase())),
        _ => None,
    }
}

/// The blocks in score order with what each costs, ready for any budget.
pub(super) struct Ranking<'a> {
    blocks: &'a [Block],
    order: Vec<usize>,
    costs: Vec<usize>,
    keys: Vec<Option<String>>,
}

impl<'a> Ranking<'a> {
    pub(super) fn new(blocks: &'a [Block], modified: &[String], read: &[String]) -> Self {
        let modified: HashSet<&str> = modified.iter().map(String::as_str).collect();
        let read: HashSet<&str> = read.iter().map(String::as_str).collect();
        let mut scores: Vec<Score> =
            blocks.iter().enumerate().map(|(i, block)| score(block, i, blocks.len(), &modified, &read)).collect();
        boost_around_important(blocks, &mut scores);
        boost_closing_assistants(blocks, &mut scores);
        let mut order: Vec<usize> = (0..blocks.len()).collect();
        order.sort_by(|a, b| scores[*b].points.cmp(&scores[*a].points).then(b.cmp(a)));
        let costs = blocks
            .iter()
            .map(
                |block| {
                    if matches!(block, Block::ToolResult { .. }) { 0 } else { js_len(&compile_brief(&[block])) + 1 }
                },
            )
            .collect();
        Self { blocks, order, costs, keys: blocks.iter().map(dedup_key).collect() }
    }

    /// `selectRankedBriefBlocks(blocks, …)`: the newest blocks first, then the best by score,
    /// skipping what no longer fits `budget` characters.
    pub(super) fn select(&self, budget: usize) -> Vec<&'a Block> {
        let mut selected = BTreeSet::new();
        let mut keys: HashSet<&str> = HashSet::new();
        let mut used = 0;
        let usable = |i: usize| !matches!(self.blocks[i], Block::ToolResult { .. });
        for i in (self.blocks.len().saturating_sub(RECENT_BLOCKS)..self.blocks.len()).rev() {
            if usable(i) && used + self.costs[i] <= budget {
                selected.insert(i);
                used += self.costs[i];
                keys.extend(self.keys[i].as_deref());
            }
        }
        for &i in &self.order {
            if selected.len() >= MAX_BLOCKS {
                break;
            }
            let repeated = self.keys[i].as_deref().is_some_and(|key| keys.contains(key));
            if selected.contains(&i) || !usable(i) || repeated || used + self.costs[i] > budget {
                continue;
            }
            selected.insert(i);
            used += self.costs[i];
            keys.extend(self.keys[i].as_deref());
        }
        selected.into_iter().map(|i| &self.blocks[i]).collect()
    }
}
