//! `renderer/lib/composer-mentions.ts`: `@` mention triggers, file/folder ranking, chip
//! management, and message formatting.

use serde::{Deserialize, Serialize};

/// Whether a workspace mention refers to a file or folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MentionKind {
    File,
    Directory,
}

/// A candidate file or folder returned by workspace search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MentionCandidate {
    /// Workspace-relative path (no trailing slash).
    pub path: String,
    /// Display name (basename).
    pub name: String,
    /// File vs directory.
    pub kind: MentionKind,
}

/// A selected `@` mention chip staged in the composer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerMention {
    /// Stable key/id.
    pub id: String,
    /// Workspace-relative path.
    pub path: String,
    /// Chip label.
    pub label: String,
    /// File vs directory.
    pub kind: MentionKind,
}

/// An active `@query` trigger immediately preceding the caret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionTrigger {
    /// Text typed after `@`.
    pub query: String,
    /// Byte offset of `@`.
    pub start: usize,
    /// Byte offset of caret.
    pub end: usize,
}

const MAX_QUERY_LENGTH: usize = 120;

/// `QUERY_CHARACTER`: `[\p{L}\p{N}\p{M}_\-./~+]`.
fn is_query_character(c: char) -> bool {
    static QUERY_CHARACTER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^[\p{L}\p{N}\p{M}_\-./~+]$").unwrap_or_else(|_| unreachable!("static pattern"))
    });
    let mut buf = [0_u8; 4];
    QUERY_CHARACTER.is_match(c.encode_utf8(&mut buf))
}

/// A Japanese keyboard commits the full-width `＠`.
fn is_at(c: char) -> bool {
    c == '@' || c == '＠'
}

/// After these an `@` starts a word: an opening bracket or quote.
fn is_opener(c: char) -> bool {
    matches!(c, '(' | '[' | '{' | '"' | '\'')
}

/// `findMentionTrigger`: the mention being typed at the caret (byte offset): an `@` at the
/// start, after whitespace or an opening bracket or quote, followed by path characters up to the
/// caret. An email address (`me@example.com`) never matches. `blocked` short-circuits it.
pub fn find_mention_trigger(value: &str, caret: usize, blocked: bool) -> Option<MentionTrigger> {
    if blocked || caret < 1 || caret > value.len() || !value.is_char_boundary(caret) {
        return None;
    }
    let before = &value[..caret];
    for (scanned, (index, c)) in before.char_indices().rev().enumerate() {
        if scanned > MAX_QUERY_LENGTH {
            return None;
        }
        if is_at(c) {
            if let Some(prev) = value[..index].chars().next_back()
                && !prev.is_whitespace()
                && !is_opener(prev)
            {
                return None;
            }
            let mut end = caret;
            for (offset, next) in value[caret..].char_indices() {
                if !is_query_character(next) {
                    break;
                }
                end = caret + offset + next.len_utf8();
            }
            let query_start = index + c.len_utf8();
            if value[query_start..end].chars().count() > MAX_QUERY_LENGTH {
                return None;
            }
            return Some(MentionTrigger { query: value[query_start..caret].to_owned(), start: index, end });
        }
        if !is_query_character(c) {
            return None;
        }
    }
    None
}

/// `removeMentionTrigger`: the draft with the typed `@query` taken out, and where the caret goes
/// ("see @co here" leaves "see here", not "see  here").
pub fn remove_mention_trigger(value: &str, trigger: &MentionTrigger) -> (String, usize) {
    let start = trigger.start.min(value.len());
    let end = trigger.end.clamp(start, value.len());
    let before = &value[..start];
    let mut after = &value[end..];
    if (before.is_empty() || before.chars().next_back().is_some_and(char::is_whitespace)) && after.starts_with(' ') {
        after = &after[1..];
    }
    (format!("{before}{after}"), before.len())
}

/// Scores and orders `candidates` against `query`, returning up to `limit` items.
pub fn rank_mention_candidates(candidates: &[MentionCandidate], query: &str, limit: usize) -> Vec<MentionCandidate> {
    if limit == 0 {
        return Vec::new();
    }
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return candidates.iter().take(limit).cloned().collect();
    }
    let mut scored: Vec<(i32, usize, &MentionCandidate)> = candidates
        .iter()
        .enumerate()
        .filter_map(|(index, c)| {
            let score = mention_score(c, &q)?;
            Some((score, index, c))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().take(limit).map(|(_, _, c)| c.clone()).collect()
}

fn mention_score(candidate: &MentionCandidate, q: &str) -> Option<i32> {
    let name = candidate.name.to_ascii_lowercase();
    let path = candidate.path.to_ascii_lowercase();
    if name == q {
        return Some(500);
    }
    if name.starts_with(q) {
        return Some(400 - (name.len() as i32 - q.len() as i32));
    }
    if path.starts_with(q) {
        return Some(320 - (path.len() as i32 - q.len() as i32));
    }
    if let Some(pos) = name.find(q) {
        return Some(250 - pos as i32);
    }
    if let Some(pos) = path.find(q) {
        return Some(180 - pos as i32);
    }
    if is_subsequence(q, &path) {
        return Some(80 - (path.len() as i32 - q.len() as i32).max(0));
    }
    None
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut chars = needle.chars();
    let Some(mut cur) = chars.next() else {
        return true;
    };
    for h in haystack.chars() {
        if h == cur {
            if let Some(next) = chars.next() {
                cur = next;
            } else {
                return true;
            }
        }
    }
    false
}

/// `addMention`: adds a pick at the end; a path already mentioned stays where it is.
pub fn add_mention(mentions: &[ComposerMention], candidate: &MentionCandidate) -> Vec<ComposerMention> {
    let mut next = mentions.to_vec();
    if next.iter().any(|m| m.path == candidate.path) {
        return next;
    }
    next.push(ComposerMention {
        id: format!("mention:{}", candidate.path),
        path: candidate.path.clone(),
        label: if candidate.kind == MentionKind::Directory {
            format!("{}/", candidate.name.trim_end_matches('/'))
        } else {
            candidate.name.clone()
        },
        kind: candidate.kind,
    });
    next
}

/// `formatMention`: `@path`, `@path/` for a folder, and `@"path"` when the path has whitespace or
/// a quote.
pub fn format_mention(mention: &ComposerMention) -> String {
    let path = match mention.kind {
        MentionKind::Directory => format!("{}/", mention.path.trim_end_matches('/')),
        MentionKind::File => mention.path.clone(),
    };
    if path.chars().any(|c| c.is_whitespace() || c == '"') {
        format!("@\"{}\"", path.replace('"', "\\\""))
    } else {
        format!("@{path}")
    }
}

/// Prepends formatted `@` mentions to `text` when non-empty.
pub fn message_with_mentions(text: &str, mentions: &[ComposerMention]) -> String {
    if mentions.is_empty() {
        return text.to_owned();
    }
    let prefix: String = mentions.iter().map(format_mention).collect::<Vec<_>>().join(" ");
    if text.is_empty() { prefix } else { format!("{prefix} {text}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_and_removes_mention_trigger() {
        let t = find_mention_trigger("look at @src/ma and fix", 15, false).expect("trigger");
        assert_eq!(t.query, "src/ma");
        assert_eq!(t.start, 8);
        assert_eq!(t.end, 15);
        let (cleaned, caret) = remove_mention_trigger("look at @src/ma and fix", &t);
        assert_eq!(cleaned, "look at and fix");
        assert_eq!(caret, 8);
    }

    #[test]
    fn blocks_mid_word_and_when_blocked() {
        assert_eq!(find_mention_trigger("foo@bar", 7, false), None);
        assert_eq!(find_mention_trigger("check @bar", 10, true), None);
        // After an opening bracket or quote an `@` starts a word; the full-width `＠` counts.
        assert_eq!(find_mention_trigger("(@src", 5, false).map(|t| t.start), Some(1));
        assert_eq!(find_mention_trigger("＠lib", "＠lib".len(), false).map(|t| t.query), Some("lib".to_owned()));
        // The token runs past a caret that sits mid-word.
        let mid = find_mention_trigger("see @co here", 7, false).expect("trigger");
        assert_eq!((mid.start, mid.end, mid.query.as_str()), (4, 7, "co"));
        let word = find_mention_trigger("see @cofe here", 7, false).expect("trigger");
        assert_eq!(word.end, 9);
        assert_eq!(remove_mention_trigger("see @co here", &mid), ("see here".to_owned(), 4));
    }

    #[test]
    fn quotes_paths_with_whitespace_or_quotes() {
        let spaced = ComposerMention {
            id: "m".into(),
            path: "My Docs/a\"b.md".into(),
            label: "a\"b.md".into(),
            kind: MentionKind::File,
        };
        assert_eq!(format_mention(&spaced), "@\"My Docs/a\\\"b.md\"");
    }

    #[test]
    fn ranks_and_formats_mentions() {
        let items = vec![
            MentionCandidate {
                path: "docs/readme.md".to_owned(),
                name: "readme.md".to_owned(),
                kind: MentionKind::File,
            },
            MentionCandidate { path: "src/main.rs".to_owned(), name: "main.rs".to_owned(), kind: MentionKind::File },
            MentionCandidate { path: "src".to_owned(), name: "src".to_owned(), kind: MentionKind::Directory },
        ];
        let ranked = rank_mention_candidates(&items, "main", 5);
        assert_eq!(ranked[0].path, "src/main.rs");

        let mut mentions = add_mention(&[], &ranked[0]);
        mentions = add_mention(&mentions, &items[2]);
        assert_eq!(message_with_mentions("explain", &mentions), "@src/main.rs @src/ explain");
    }
}
