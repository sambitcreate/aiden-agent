//! Incremental transcript sanitization cache and prefix-preserving offset lookup
//! (`main/services/subagents/subagent-transcript-recorder.ts`, origin/main `#1106`).
//!
//! Avoids O(N^2) full-transcript regex sanitization on every streaming delta by committing a safe
//! sanitized prefix once a paragraph (`\n\n`) or line (`\n`) boundary leaves an overlap window of
//! at least 512 non-whitespace characters and 2 non-empty lines, while failing back to full
//! sanitization whenever multiline secret risk (`-----BEGIN`, `PRIVATE KEY`, etc.) is present.

use std::collections::HashMap;

use crate::safe_text::sanitize_subagent_text;

const INCREMENTAL_SANITIZE_MIN_CHARS: usize = 2_048;
const INCREMENTAL_SANITIZE_OVERLAP_MIN_CHARS: usize = 512;
const INCREMENTAL_SANITIZE_OVERLAP_TARGET_CHARS: usize = 1_024;
const INCREMENTAL_SANITIZE_RETRY_STEP_CHARS: usize = 1_024;

#[derive(Debug, Clone)]
struct SanitizeSplit {
    base_end: usize,
    overlap_start: usize,
    commit_end: usize,
}

#[derive(Debug, Clone)]
struct CachedPrefix {
    base_raw: String,
    base_sanitized: String,
    separator: String,
    overlap_raw: String,
    overlap_sanitized: String,
}

/// Per-message incremental sanitization cache and raw-offset -> visible-char-offset map.
#[derive(Debug, Clone, Default)]
pub(crate) struct IncrementalSanitizeCache {
    prefix: Option<CachedPrefix>,
    retry_at_len: usize,
    pub(crate) offsets: HashMap<usize, usize>,
}

fn has_multiline_sanitize_risk(text: &str) -> bool {
    text.contains("-----BEGIN")
        || text.contains("-----END")
        || text.contains("PRIVATE KEY")
        || text.contains("Authorization:")
}

/// Byte length of the longest UTF-8-aligned common prefix of `left` and `right`.
pub(crate) fn common_prefix_len(left: &str, right: &str) -> usize {
    let mut last_char_end = 0usize;
    for (idx, (a, b)) in left.bytes().zip(right.bytes()).enumerate() {
        if a != b {
            break;
        }
        let next = idx + 1;
        if left.is_char_boundary(next) && right.is_char_boundary(next) {
            last_char_end = next;
        }
    }
    last_char_end
}

fn trim_trailing_ws_idx(text: &str, end: usize) -> usize {
    text[..end].trim_end().len()
}

fn skip_leading_ws_idx(text: &str, start: usize, limit: usize) -> usize {
    let slice = &text[start..limit];
    start + (slice.len() - slice.trim_start().len())
}

fn find_safe_split_with_delimiter(text: &str, delimiter: &str) -> Option<SanitizeSplit> {
    let min_commit = INCREMENTAL_SANITIZE_MIN_CHARS;
    if text.len() < min_commit + INCREMENTAL_SANITIZE_OVERLAP_MIN_CHARS {
        return None;
    }
    let mut max_commit = text.len() - INCREMENTAL_SANITIZE_OVERLAP_MIN_CHARS;
    while max_commit > 0 && !text.is_char_boundary(max_commit) {
        max_commit -= 1;
    }
    if max_commit < min_commit + delimiter.len() {
        return None;
    }
    let commit_boundary = text[..max_commit].rfind(delimiter)?;
    if commit_boundary < min_commit {
        return None;
    }
    let commit_end = trim_trailing_ws_idx(text, commit_boundary);
    if commit_end < min_commit {
        return None;
    }

    let search_before = commit_end.saturating_sub(INCREMENTAL_SANITIZE_OVERLAP_TARGET_CHARS);
    let mut search_lim = search_before;
    while search_lim > 0 && !text.is_char_boundary(search_lim) {
        search_lim -= 1;
    }
    let mut base_boundary = text[..search_lim].rfind(delimiter);
    if base_boundary.is_none() {
        let mut min_lim = commit_end.saturating_sub(INCREMENTAL_SANITIZE_OVERLAP_MIN_CHARS);
        while min_lim > 0 && !text.is_char_boundary(min_lim) {
            min_lim -= 1;
        }
        base_boundary = text[..min_lim].rfind(delimiter);
    }

    while let Some(b) = base_boundary {
        let base_end = trim_trailing_ws_idx(text, b);
        if base_end == 0 {
            break;
        }
        let overlap_start = skip_leading_ws_idx(text, b + delimiter.len(), commit_end);
        if overlap_start < commit_end {
            let overlap = &text[overlap_start..commit_end];
            let non_ws = overlap.chars().filter(|c| !c.is_whitespace()).count();
            let non_empty_lines = overlap.split('\n').filter(|line| !line.trim().is_empty()).count();
            if non_ws >= INCREMENTAL_SANITIZE_OVERLAP_MIN_CHARS && non_empty_lines >= 2 {
                return Some(SanitizeSplit { base_end, overlap_start, commit_end });
            }
        }
        base_boundary = if base_end > 0 { text[..base_end].rfind(delimiter) } else { None };
    }
    None
}

fn find_safe_sanitize_split(text: &str) -> Option<SanitizeSplit> {
    find_safe_split_with_delimiter(text, "\n\n").or_else(|| find_safe_split_with_delimiter(text, "\n"))
}

fn matches_cache(cache: &CachedPrefix, visible: &str) -> bool {
    let overlap_start = cache.base_raw.len() + cache.separator.len();
    let commit_end = overlap_start + cache.overlap_raw.len();
    visible.len() >= commit_end
        && visible.starts_with(&cache.base_raw)
        && visible[cache.base_raw.len()..].starts_with(&cache.separator)
        && visible[overlap_start..].starts_with(&cache.overlap_raw)
}

impl IncrementalSanitizeCache {
    /// Invalidates cached offsets past `prefix_len` and resets cache retry threshold when the
    /// raw message prefix changed (e.g. a reconciled final text differs from streamed deltas).
    pub(crate) fn on_raw_prefix_changed(&mut self, old_raw: &str, new_raw: &str) {
        if !new_raw.starts_with(old_raw) {
            let prefix_len = common_prefix_len(old_raw, new_raw);
            self.offsets.retain(|&offset, _| offset <= prefix_len);
            self.retry_at_len = 0;
            if let Some(cache) = &self.prefix {
                let commit_end = cache.base_raw.len() + cache.separator.len() + cache.overlap_raw.len();
                if prefix_len < commit_end {
                    self.prefix = None;
                }
            }
        }
    }

    /// Sanitizes `visible` using the committed prefix cache when safe; otherwise performs a full
    /// `sanitize_subagent_text(visible)` pass and attempts to establish/advance the cache split.
    pub(crate) fn sanitize(&mut self, visible: &str) -> String {
        if visible.is_empty() {
            return String::new();
        }
        if has_multiline_sanitize_risk(visible) {
            self.prefix = None;
            return sanitize_subagent_text(visible);
        }

        if let Some(cache) = &self.prefix
            && matches_cache(cache, visible)
        {
            let tail_start = cache.base_raw.len() + cache.separator.len();
            let combined_tail = &visible[tail_start..];
            if !has_multiline_sanitize_risk(combined_tail) {
                let sanitized_tail = sanitize_subagent_text(combined_tail);
                if sanitized_tail.starts_with(&cache.overlap_sanitized) {
                    let mut out = String::with_capacity(
                        cache.base_sanitized.len() + cache.separator.len() + sanitized_tail.len(),
                    );
                    out.push_str(&cache.base_sanitized);
                    out.push_str(&cache.separator);
                    out.push_str(&sanitized_tail);

                    // Advance the committed prefix when the tail grows well past the threshold so
                    // per-delta work stays O(1) even on very long transcripts.
                    if combined_tail.len() >= INCREMENTAL_SANITIZE_MIN_CHARS + INCREMENTAL_SANITIZE_OVERLAP_TARGET_CHARS
                        && let Some(split) = find_safe_sanitize_split(visible)
                    {
                        self.try_update_prefix(visible, split);
                    }
                    return out;
                }
            }
            // Overlap sanitization changed (e.g. a token bridged the boundary): fail closed to full scan.
            self.prefix = None;
        }

        let full = sanitize_subagent_text(visible);
        if visible.len() >= self.retry_at_len {
            if let Some(split) = find_safe_sanitize_split(visible) {
                if !self.try_update_prefix(visible, split) {
                    self.retry_at_len = visible.len() + INCREMENTAL_SANITIZE_RETRY_STEP_CHARS;
                }
            } else {
                self.retry_at_len = visible.len() + INCREMENTAL_SANITIZE_RETRY_STEP_CHARS;
            }
        }
        full
    }

    fn try_update_prefix(&mut self, visible: &str, split: SanitizeSplit) -> bool {
        let base_raw = &visible[..split.base_end];
        let separator = &visible[split.base_end..split.overlap_start];
        let overlap_raw = &visible[split.overlap_start..split.commit_end];
        if has_multiline_sanitize_risk(base_raw) || has_multiline_sanitize_risk(overlap_raw) {
            return false;
        }
        let base_sanitized = sanitize_subagent_text(base_raw);
        let overlap_sanitized = sanitize_subagent_text(overlap_raw);
        let joined_raw = &visible[..split.commit_end];
        let joined_sanitized = sanitize_subagent_text(joined_raw);
        let expected = format!("{base_sanitized}{separator}{overlap_sanitized}");
        if joined_sanitized != expected {
            return false;
        }
        self.prefix = Some(CachedPrefix {
            base_raw: base_raw.to_owned(),
            base_sanitized,
            separator: separator.to_owned(),
            overlap_raw: overlap_raw.to_owned(),
            overlap_sanitized,
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The place where a long text may be split lies anywhere, also right behind a letter of several bytes.
    #[test]
    fn a_long_text_of_letters_outside_ascii_is_split_between_them() {
        for shift in 0..4 {
            let paragraph = "日本語の報告です é ü.\n次の行。\n\n".repeat(100);
            let text = format!("{}{paragraph}{}", "a".repeat(shift), "日".repeat(400));
            let mut cache = IncrementalSanitizeCache::default();
            assert_eq!(cache.sanitize(&text), sanitize_subagent_text(&text));
            assert!(cache.prefix.is_some());
        }
    }
}
